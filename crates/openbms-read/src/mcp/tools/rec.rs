//! The recording: latest rows, chart series, single rows, events and the daily throughput. Raw and minute rows are
//! told apart everywhere by `RAW_SQL` (the row's contents, as the health report and the cell analysis do).

use super::Out;
use crate::catalog;
use crate::db::ReadTxn;
use crate::error::{Code, Fail, OrFail, Res};
use crate::mcp::ctx::{opt_bool, opt_pack, opt_str, opt_u64, pack_arg, packs_arg, range, str_arg, Ctx};
use crate::mcp::cursor::{filter_hash, Cursor, DayPage};
use crate::mcp::out::{self, Budget};
use crate::query::cell_analysis::RAW_SQL;
use crate::query::series::{unblob_i16, unblob_u16};
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Map, Value};

const DAY_MS: i64 = 86_400_000;

/// The installation (in scope) read from the store, then the store closed: what every recording tool starts with.
fn installation(ctx: &Ctx, args: &Value) -> Res<crate::store::Inst> {
    let id = str_arg(args, "installation")?;
    let m = ctx.maint()?;
    ctx.resolve(&m, id)
}

fn site_id(h: &ReadTxn, site: &str) -> Res<Option<i64>> {
    h.conn.query_row("SELECT id FROM sites WHERE site = ?1", [site], |r| r.get(0)).optional().or_fail()
}

/// The requested packs, or every pack of the installation's recording (at most 16).
fn packs_of(h: &ReadTxn, site: &str, asked: Option<Vec<u8>>) -> Res<Vec<u8>> {
    match asked {
        Some(p) => Ok(p),
        None => crate::query::series::site_packs(&h.conn, site).map_err(|e| h.fail_of(&e)),
    }
}

/// A pack row's resolution: its stored one where it has one (history step 5), else by its contents (`RAW_SQL`); a
/// non-raw row from before the range columns is uncertain.
fn resolution(raw: bool, spread_lo: Option<i64>, res: Option<i64>) -> &'static str {
    match (raw, res, spread_lo) {
        (true, _, _) => "raw",
        (false, Some(_), _) | (false, None, Some(_)) => "minute",
        (false, None, None) => "uncertain",
    }
}

/// The step 5 columns of a pack row, selected after a query's own (in this order).
const STATE_COLS: &str = "res, sw_n, sw_dis, sw_chg, sw_lim, sw_heat, st_n, st_dis, st_chg, st_standby, st_off, port_sum, port_n, full_last, soh_last, e_chg_last, e_dis_last";
/// The same of a system row.
const SYS_STATE_COLS: &str = "res, dvl_sum, dvl_n, sf_n, sf_chg_ok, sf_dis_ok, sf_fault";

/// The mean of a sum (10 mV) over its count, in V; null without answers.
fn mean_10mv(sum: Option<i64>, n: Option<i64>) -> Value {
    match (sum, n) {
        (Some(s), Some(n)) if n > 0 => out::f(Some(s as f64 / n as f64 / 100.0), 3),
        _ => Value::Null,
    }
}

/// A share in % of `n` rows; null when nothing was counted (rows from before the counts, or none with a status).
fn pct(count: Option<i64>, n: Option<i64>) -> Value {
    match (count, n) {
        (Some(c), Some(n)) if n > 0 => out::f(Some(100.0 * c as f64 / n as f64), 1),
        _ => Value::Null,
    }
}

/// The step 5 fields of a pack row from STATE_COLS at `at`: switch and state shares with their row counts, the mean
/// output voltage, the last values in the row.
fn pack_state(r: &rusqlite::Row, at: usize) -> Res<Map<String, Value>> {
    let g = |i: usize| r.get::<_, Option<i64>>(at + i).or_fail();
    // a row from before the step has none of them: nothing is added (not a list of nulls)
    if (0..17).map(g).collect::<Res<Vec<_>>>()?.iter().all(Option::is_none) {
        return Ok(Map::new());
    }
    let (sw_n, st_n) = (g(1)?, g(6)?);
    let v = json!({
        "switch_rows": sw_n, "mos_discharge_on_pct": pct(g(2)?, sw_n), "mos_charge_on_pct": pct(g(3)?, sw_n), "limiter_on_pct": pct(g(4)?, sw_n), "heater_on_pct": pct(g(5)?, sw_n),
        "state_rows": st_n, "state_discharging_pct": pct(g(7)?, st_n), "state_charging_pct": pct(g(8)?, st_n), "state_standby_pct": pct(g(9)?, st_n), "state_off_pct": pct(g(10)?, st_n),
        "port_voltage_v": mean_10mv(g(11)?, g(12)?), "full_ah_last": out::ah_10mah(g(13)?), "soh_pct_last": out::pct_permille(g(14)?),
        "energy_charged_kwh_last": out::c_dc(g(15)?), "energy_discharged_kwh_last": out::c_dc(g(16)?),
    });
    Ok(v.as_object().cloned().unwrap_or_default())
}

/// The step 5 fields of a system row from SYS_STATE_COLS at `at`: DVL, the shares of the master's flags.
fn system_state(r: &rusqlite::Row, at: usize) -> Res<Map<String, Value>> {
    let g = |i: usize| r.get::<_, Option<i64>>(at + i).or_fail();
    if (0..7).map(g).collect::<Res<Vec<_>>>()?.iter().all(Option::is_none) {
        return Ok(Map::new());
    }
    let n = g(3)?;
    let v = json!({ "dvl_v": mean_10mv(g(1)?, g(2)?), "flag_rows": n, "charge_allowed_pct": pct(g(4)?, n), "discharge_allowed_pct": pct(g(5)?, n), "comm_fault_pct": pct(g(6)?, n) });
    Ok(v.as_object().cloned().unwrap_or_default())
}

/// A system row's resolution: its stored one, else more than one sample is a minute row and one may be either.
fn system_resolution(n: i64, res: Option<i64>) -> &'static str {
    match res {
        Some(0) => "raw",
        Some(_) => "minute",
        None if n > 1 => "minute",
        None => "raw_or_minute",
    }
}

pub fn latest_values(ctx: &Ctx, args: &Value) -> Res<Out> {
    let inst = installation(ctx, args)?;
    let asked = packs_arg(args, "packs")?;
    let h = ctx.history()?;
    let now = chrono::Utc::now().timestamp_millis();
    let packs = packs_of(&h, &inst.id, asked)?;
    let sid = site_id(&h, &inst.id)?;
    let mut out_packs = vec![];
    let sql = format!(
        "SELECT t, current, soc, voltage, cell_min, cell_max, spread_hi, temp_min, temp_max, ambient, mosfet, cycles, remaining, balancing, {RAW_SQL}, spread_lo, {STATE_COLS}
         FROM pack WHERE site = ?1 AND pack = ?2 ORDER BY t DESC LIMIT 1"
    );
    for p in &packs {
        let Some(sid) = sid else { break };
        let row = h
            .conn
            .query_row(&sql, params![sid, p], |r| {
                let g = |i: usize| r.get::<_, Option<i64>>(i);
                let t: i64 = r.get(0)?;
                let raw: bool = r.get(14)?;
                Ok((json!({ "pack": p, "t": out::t(t), "t_ms": t, "age_s": (now - t) / 1000, "minute": !raw, "resolution": resolution(raw, g(15)?, g(16)?),
                    "current_a": out::a(g(1)?), "soc_pct": out::pct_permille(g(2)?), "voltage_v": out::v_10mv(g(3)?),
                    "cell_min_v": out::v_mv(g(4)?), "cell_max_v": out::v_mv(g(5)?), "spread_hi_mv": out::int(g(6)?),
                    "temp_min_c": out::c_dc(g(7)?), "temp_max_c": out::c_dc(g(8)?), "ambient_c": out::c_dc(g(9)?), "mosfet_c": out::c_dc(g(10)?),
                    "cycles": out::int(g(11)?), "remaining_ah": out::ah_10mah(g(12)?), "balancing_cells": out::cells_of(g(13)?) }), pack_state(r, 16)))
            })
            .optional()
            .or_fail()?;
        if let Some((mut r, state)) = row {
            if let Value::Object(o) = &mut r {
                o.extend(state?);
            }
            out_packs.push(r);
        }
    }
    let system = match sid {
        Some(sid) => h
            .conn
            .query_row(&format!("SELECT t, current, soc, voltage, ccl, dcl, cvl, cell_max, cell_min, {SYS_STATE_COLS} FROM system WHERE site = ?1 ORDER BY t DESC LIMIT 1"), [sid], |r| {
                let g = |i: usize| r.get::<_, Option<i64>>(i);
                let t: i64 = r.get(0)?;
                Ok((json!({ "t": out::t(t), "t_ms": t, "age_s": (now - t) / 1000, "current_a": out::a(g(1)?), "soc_pct": out::pct_permille(g(2)?), "voltage_v": out::v_10mv(g(3)?),
                    "ccl_a": out::a(g(4)?), "dcl_a": out::a(g(5)?), "cvl_v": out::v_10mv(g(6)?), "cell_max_v": out::v_mv(g(7)?), "cell_min_v": out::v_mv(g(8)?) }), system_state(r, 9)))
            })
            .optional()
            .or_fail()?
            .map(|(mut v, state)| -> Res<Value> {
                if let Value::Object(o) = &mut v {
                    o.extend(state?);
                }
                Ok(v)
            })
            .transpose()?,
        None => None,
    };
    Ok(Out { value: json!({ "source": "recording", "packs": out_packs, "system": system, "time_zone": out::time_zone() }), insts: vec![inst.id], live: false })
}

pub const METRICS: &[&str] = &[
    "cell_range_mv", "cell_min_v", "cell_max_v", "current_a", "soc_pct", "voltage_v", "temp_max_c", "temp_min_c", "remaining_ah", "ambient_c", "mosfet_c", "cycles",
    // history step 5: none for rows from before
    "mos_charge_on_pct", "mos_discharge_on_pct", "limiter_on_pct", "heater_on_pct", "state_charging_pct", "state_discharging_pct", "state_standby_pct", "state_off_pct",
    "port_voltage_v", "full_ah_last", "soh_pct_last", "energy_charged_kwh_last", "energy_discharged_kwh_last",
];
/// The pack metrics from the step 5 columns (`state_series`).
const STATE_METRICS: &[&str] = &[
    "mos_charge_on_pct", "mos_discharge_on_pct", "limiter_on_pct", "heater_on_pct", "state_charging_pct", "state_discharging_pct", "state_standby_pct", "state_off_pct",
    "port_voltage_v", "full_ah_last", "soh_pct_last", "energy_charged_kwh_last", "energy_discharged_kwh_last",
];
/// The master's series beyond the six of `system` (current, SOC, voltage, CCL, DCL, CVL), which always come with it.
pub const SYSTEM_METRICS: &[&str] = &["ccl_a", "dcl_a", "cvl_v", "cell_max_v", "cell_min_v", "dvl_v", "charge_allowed_pct", "discharge_allowed_pct", "comm_fault_pct"];
const SYSTEM_DEFAULTS: usize = 6;
const DEFAULT_METRICS: &[&str] = &["cell_range_mv", "cell_min_v", "cell_max_v", "current_a", "soc_pct"];

pub fn history_series(ctx: &Ctx, args: &Value) -> Res<Out> {
    let inst = installation(ctx, args)?;
    let (from, to) = range(args, None)?;
    let asked = packs_arg(args, "packs")?;
    let metrics: Vec<&str> = match args.get("metrics") {
        None | Some(Value::Null) => DEFAULT_METRICS.to_vec(),
        Some(Value::Array(a)) if !a.is_empty() && a.len() <= METRICS.len() => {
            let m: Vec<&str> = a.iter().map(|m| m.as_str().and_then(|m| METRICS.iter().find(|x| **x == m).copied()).ok_or(Fail::arg("metrics"))).collect::<Res<_>>()?;
            // each metric once
            if (1..m.len()).any(|k| m[..k].contains(&m[k])) {
                return Err(Fail::arg("metrics"));
            }
            m
        }
        _ => return Err(Fail::arg("metrics")),
    };
    let system_extra: Vec<&str> = match args.get("system_metrics") {
        None | Some(Value::Null) => vec![],
        Some(Value::Array(a)) if a.len() <= SYSTEM_METRICS.len() => {
            let m: Vec<&str> = a.iter().map(|m| m.as_str().and_then(|m| SYSTEM_METRICS.iter().find(|x| **x == m).copied()).ok_or(Fail::arg("system_metrics"))).collect::<Res<_>>()?;
            if (1..m.len()).any(|k| m[..k].contains(&m[k])) {
                return Err(Fail::arg("system_metrics"));
            }
            m
        }
        _ => return Err(Fail::arg("system_metrics")),
    };
    // asking for master metrics asks for the master; the defaults always come with it
    let system = opt_bool(args, "system", false)? || !system_extra.is_empty();
    let cells_pack = opt_pack(args, "cells_pack")?;
    let asked_points = opt_u64(args, "max_points", 120, 2000)? as usize;
    let h = ctx.history()?;
    let packs = packs_of(&h, &inst.id, asked)?;
    let cell_count: usize = match cells_pack {
        Some(p) => h
            .conn
            .query_row("SELECT IFNULL(MAX(length(cells)), 0) / 2 FROM pack WHERE site = (SELECT id FROM sites WHERE site = ?1) AND pack = ?2 AND t >= ?3 AND t <= ?4", params![inst.id, p, from, to], |r| r.get::<_, i64>(0))
            .or_fail()?
            .clamp(0, 64) as usize,
        None => 0,
    };
    // the series and the time axis; the grid gets coarser until both caps hold, never the series fewer
    let extra = system_extra.iter().filter(|m| !["ccl_a", "dcl_a", "cvl_v"].contains(m)).count();
    let n_series = packs.len() * metrics.len() + if system { SYSTEM_DEFAULTS + extra } else { 0 } + cell_count + 1;
    let mut points = asked_points.min((out::MAX_NUMBERS / n_series).saturating_sub(1)).max(1);
    let raw_from: Option<i64> = h
        .conn
        .query_row(
            &format!("SELECT MIN(t) FROM pack WHERE site = (SELECT id FROM sites WHERE site = ?1) AND pack IN ({}) AND t >= ?2 AND t <= ?3 AND {RAW_SQL}", crate::query::series::pack_list(&packs)),
            params![inst.id, from, to],
            |r| r.get(0),
        )
        .or_fail()?;
    loop {
        ctx.deadline.check()?;
        let value = series_value(&h, &inst.id, from, to, &packs, &metrics, system.then_some(&system_extra[..]), cells_pack, points, raw_from)?;
        let (bytes, numbers) = out::cost(&value);
        if bytes <= out::MAX_BYTES && numbers <= out::MAX_NUMBERS {
            return Ok(Out { value, insts: vec![inst.id], live: false });
        }
        if points <= 4 {
            return Err(Fail::new(Code::RangeTooLarge, 80));
        }
        points /= 2;
    }
}

#[allow(clippy::too_many_arguments)]
fn series_value(h: &ReadTxn, site: &str, from: i64, to: i64, packs: &[u8], metrics: &[&str], system: Option<&[&str]>, cells_pack: Option<u8>, points: usize, raw_from: Option<i64>) -> Res<Value> {
    let extra = metrics.iter().any(|m| ["remaining_ah", "ambient_c", "mosfet_c", "cycles"].contains(m));
    let s = crate::query::series::series_with(&h.conn, site, from, to, packs, cells_pack, points, false, extra).map_err(|e| h.fail_of(&e))?;
    let wants_state = metrics.iter().any(|m| STATE_METRICS.contains(m)) || system.is_some_and(|x| x.iter().any(|m| m.starts_with("dvl") || m.ends_with("_pct")));
    let (states, sys_states) = if wants_state { state_series(h, site, packs, s.from, s.to, s.step, s.x.len())? } else { Default::default() };
    let mut by_pack = Map::new();
    for (p, c) in &s.packs {
        let mut m = Map::new();
        for metric in metrics {
            if STATE_METRICS.contains(metric) {
                let col = states.get(p).and_then(|x| x.get(*metric)).cloned().unwrap_or_else(|| Value::Array(vec![Value::Null; s.x.len()]));
                m.insert(metric.to_string(), col);
                continue;
            }
            let col: Vec<Value> = match *metric {
                "cell_range_mv" => c.cell_max.iter().zip(&c.cell_min).map(|(a, b)| out::mv_f(a.zip(*b).map(|(a, b)| (a - b) * 1000.0))).collect(),
                "cell_min_v" => c.cell_min.iter().map(|v| out::f(*v, 3)).collect(),
                "cell_max_v" => c.cell_max.iter().map(|v| out::f(*v, 3)).collect(),
                "current_a" => c.current.iter().map(|v| out::f(*v, 2)).collect(),
                "soc_pct" => c.soc.iter().map(|v| out::f(*v, 1)).collect(),
                "voltage_v" => c.voltage.iter().map(|v| out::f(*v, 3)).collect(),
                "temp_max_c" => c.temp_max.iter().map(|v| out::f(*v, 1)).collect(),
                "temp_min_c" => c.temp_min.iter().map(|v| out::f(*v, 1)).collect(),
                "remaining_ah" => c.remaining.iter().map(|v| out::f(*v, 2)).collect(),
                "ambient_c" => c.ambient.iter().map(|v| out::f(*v, 1)).collect(),
                "mosfet_c" => c.mosfet.iter().map(|v| out::f(*v, 1)).collect(),
                _ => c.cycles.iter().map(|v| out::f(*v, 0)).collect(),
            };
            m.insert(metric.to_string(), Value::Array(col));
        }
        by_pack.insert(p.to_string(), Value::Object(m));
    }
    // a pack with no row of its own in the range can still have a last value there (a minute row begun before it)
    let nulls = || Value::Array(vec![Value::Null; s.x.len()]);
    for (p, st) in states.iter().filter(|(p, _)| !s.packs.contains_key(p)) {
        let m: Map<String, Value> = metrics.iter().map(|metric| (metric.to_string(), if STATE_METRICS.contains(metric) { st.get(*metric).cloned().unwrap_or_else(nulls) } else { nulls() })).collect();
        if m.values().any(|c| c.as_array().is_some_and(|a| a.iter().any(|x| !x.is_null()))) {
            by_pack.insert(p.to_string(), Value::Object(m));
        }
    }
    let sys = match system {
        Some(extra) => s.system.as_ref().map(|c| {
            let mut v = json!({ "current_a": c.current.iter().map(|v| out::f(*v, 2)).collect::<Vec<_>>(), "soc_pct": c.soc.iter().map(|v| out::f(*v, 1)).collect::<Vec<_>>(),
                "voltage_v": c.voltage.iter().map(|v| out::f(*v, 3)).collect::<Vec<_>>(), "ccl_a": c.ccl.iter().map(|v| out::f(*v, 2)).collect::<Vec<_>>(),
                "dcl_a": c.dcl.iter().map(|v| out::f(*v, 2)).collect::<Vec<_>>(), "cvl_v": c.cvl.iter().map(|v| out::f(*v, 3)).collect::<Vec<_>>() });
            if extra.contains(&"cell_max_v") {
                v["cell_max_v"] = json!(c.cell_max.iter().map(|v| out::f(*v, 3)).collect::<Vec<_>>());
            }
            if extra.contains(&"cell_min_v") {
                v["cell_min_v"] = json!(c.cell_min.iter().map(|v| out::f(*v, 3)).collect::<Vec<_>>());
            }
            for m in extra.iter().filter(|m| m.starts_with("dvl") || m.ends_with("_pct")) {
                v[*m] = sys_states.get(*m).cloned().unwrap_or_else(|| Value::Array(vec![Value::Null; s.x.len()]));
            }
            v
        }),
        None => None,
    };
    let cells: Vec<Value> = s.cells.iter().map(|c| Value::Array(c.iter().map(|v| out::f(*v, 3)).collect())).collect();
    Ok(json!({
        "from_t": out::t(s.from), "to_t": out::t(s.to), "step_s": out::f(Some(s.step / 1000.0), 1), "points": s.x.len(), "x_t_ms": s.x, "packs": by_pack, "system": sys,
        "cells_pack": cells_pack, "cells_v": cells, "raw_from_t": out::t_opt(raw_from), "time_zone": out::time_zone(),
        "reductions": { "cell_range_mv": "bucket max of cell maxima minus min of cell minima (not simultaneous)", "cell_min_v": "min", "cell_max_v": "max", "current_a": "mean", "soc_pct": "mean", "voltage_v": "mean", "temp_max_c": "max", "temp_min_c": "min",
            "remaining_ah": "mean", "ambient_c": "max", "mosfet_c": "max", "cycles": "max",
            "*_pct": "rows with the switch or state on, of the rows with a status in the bucket", "port_voltage_v": "mean weighted by answers", "*_last": "last value in the bucket",
            "system": { "ccl_a": "min", "dcl_a": "min", "cvl_v": "min", "cell_max_v": "max", "cell_min_v": "min", "dvl_v": "mean weighted by answers", "*_pct": "rows with the flag, of the rows with the flags" } },
        "gaps": "empty buckets are null; nothing is carried forward",
    }))
}

/// Per bucket of the series' grid (`from`, `step`, `n` buckets): the step 5 metrics of each pack and of the master.
/// Shares are summed counts over summed row counts, the port voltage and DVL weighted by their counts, a last value the
/// one of the bucket's latest row with it; null where nothing was counted.
type StateCols = (std::collections::BTreeMap<u8, Map<String, Value>>, Map<String, Value>);
fn state_series(h: &ReadTxn, site: &str, packs: &[u8], from: i64, to: i64, step: f64, n: usize) -> Res<StateCols> {
    let bucket = |t: i64| (t >= from).then(|| (((t - from) as f64 / step) as usize).min(n.saturating_sub(1)));
    let mut out: std::collections::BTreeMap<u8, Map<String, Value>> = Default::default();
    // the requested end, as the series' own rows (the grid's last bucket may reach past it)
    let mut st = h
        .conn
        .prepare(&format!(
            "SELECT pack, t, {STATE_COLS}, full_t, soh_t, e_chg_t, e_dis_t FROM pack WHERE site = (SELECT id FROM sites WHERE site = ?1) AND pack IN ({}) AND t >= ?2 AND t <= ?3 ORDER BY t",
            crate::query::series::pack_list(packs)
        ))
        .or_fail()?;
    // from the minute before: a minute row begun before the start may hold a last value from after it
    let mut rows = st.query(params![site, from - 60_000, to]).or_fail()?;
    // per pack and bucket: [sw_n, 4 switches, st_n, 4 states], port (sum, n), 4 last values with their times
    type Acc = ([i64; 10], [bool; 10], (f64, i64), [Option<(i64, i64)>; 4]);
    let mut acc: std::collections::BTreeMap<u8, Vec<Acc>> = Default::default();
    while let Some(r) = rows.next().or_fail()? {
        h.deadline.check()?;
        let p: u8 = r.get(0).or_fail()?;
        let t: i64 = r.get(1).or_fail()?;
        let g = |i: usize| r.get::<_, Option<i64>>(2 + i).or_fail();
        let list = acc.entry(p).or_insert_with(|| vec![([0; 10], [false; 10], (0.0, 0), [None; 4]); n]);
        // a last value in the bucket of its own time, the latest by that time (each value its own bucket: no one row
        // of buckets to iterate)
        #[allow(clippy::needless_range_loop)]
        for k in 0..4 {
            let (Some(x), at) = (g(13 + k)?, g(17 + k)?.unwrap_or(t)) else { continue };
            if at < from || at > to {
                continue;
            }
            if let Some(b) = bucket(at) {
                let slot = &mut list[b].3[k];
                if slot.is_none_or(|(prev, _)| at >= prev) {
                    *slot = Some((at, x));
                }
            }
        }
        // counts and sums by the row's own time, within the range
        if t < from {
            continue;
        }
        let Some(b) = bucket(t) else { continue };
        let a = &mut list[b];
        for k in 0..10 {
            if let Some(x) = g(1 + k)? {
                a.0[k] += x;
                a.1[k] = true;
            }
        }
        if let (Some(v), Some(c)) = (g(11)?, g(12)?.filter(|c| *c > 0)) {
            a.2 .0 += v as f64;
            a.2 .1 += c;
        }
    }
    let share = |a: &Acc, k: usize, total: usize| if a.1[total] && a.0[total] > 0 && a.1[k] { out::f(Some(100.0 * a.0[k] as f64 / a.0[total] as f64), 1) } else { Value::Null };
    for (p, list) in acc {
        let mut m = Map::new();
        let col = |f: &dyn Fn(&Acc) -> Value| Value::Array(list.iter().map(f).collect());
        m.insert("mos_discharge_on_pct".into(), col(&|a| share(a, 1, 0)));
        m.insert("mos_charge_on_pct".into(), col(&|a| share(a, 2, 0)));
        m.insert("limiter_on_pct".into(), col(&|a| share(a, 3, 0)));
        m.insert("heater_on_pct".into(), col(&|a| share(a, 4, 0)));
        m.insert("state_discharging_pct".into(), col(&|a| share(a, 6, 5)));
        m.insert("state_charging_pct".into(), col(&|a| share(a, 7, 5)));
        m.insert("state_standby_pct".into(), col(&|a| share(a, 8, 5)));
        m.insert("state_off_pct".into(), col(&|a| share(a, 9, 5)));
        m.insert("port_voltage_v".into(), col(&|a| if a.2 .1 > 0 { out::f(Some(a.2 .0 / a.2 .1 as f64 / 100.0), 3) } else { Value::Null }));
        m.insert("full_ah_last".into(), col(&|a| out::ah_10mah(a.3[0].map(|x| x.1))));
        m.insert("soh_pct_last".into(), col(&|a| out::pct_permille(a.3[1].map(|x| x.1))));
        m.insert("energy_charged_kwh_last".into(), col(&|a| out::c_dc(a.3[2].map(|x| x.1))));
        m.insert("energy_discharged_kwh_last".into(), col(&|a| out::c_dc(a.3[3].map(|x| x.1))));
        out.insert(p, m);
    }
    // the master: DVL (sum, n), flag rows and the three flags
    type SysAcc = ((f64, i64), [Option<i64>; 4]);
    let mut sys: Vec<SysAcc> = vec![((0.0, 0), [None; 4]); n];
    let mut st = h
        .conn
        .prepare(&format!("SELECT t, {SYS_STATE_COLS} FROM system WHERE site = (SELECT id FROM sites WHERE site = ?1) AND t >= ?2 AND t <= ?3"))
        .or_fail()?;
    let mut rows = st.query(params![site, from, to]).or_fail()?;
    while let Some(r) = rows.next().or_fail()? {
        let Some(b) = bucket(r.get(0).or_fail()?) else { continue };
        let g = |i: usize| r.get::<_, Option<i64>>(1 + i).or_fail();
        let a = &mut sys[b];
        if let (Some(v), Some(c)) = (g(1)?, g(2)?.filter(|c| *c > 0)) {
            a.0 .0 += v as f64;
            a.0 .1 += c;
        }
        for (k, slot) in a.1.iter_mut().enumerate() {
            if let Some(x) = g(3 + k)? {
                *slot = Some(slot.unwrap_or(0) + x);
            }
        }
    }
    let mut m = Map::new();
    m.insert("dvl_v".into(), Value::Array(sys.iter().map(|a| if a.0 .1 > 0 { out::f(Some(a.0 .0 / a.0 .1 as f64 / 100.0), 3) } else { Value::Null }).collect()));
    for (k, name) in [(1, "charge_allowed_pct"), (2, "discharge_allowed_pct"), (3, "comm_fault_pct")] {
        m.insert(name.into(), Value::Array(sys.iter().map(|a| pct(a.1[k], a.1[0])).collect()));
    }
    Ok((out, m))
}

pub fn history_rows(ctx: &Ctx, args: &Value) -> Res<Out> {
    let inst = installation(ctx, args)?;
    let pack = pack_arg(args, "pack")?;
    let (from, to) = range(args, None)?;
    if to - from > 2 * DAY_MS {
        return Err(Fail::arg("to"));
    }
    let limit = opt_u64(args, "limit", 100, 300)? as usize;
    let filter = filter_hash(args, &["pack", "from", "to"]);
    let resume = Cursor::resume(super::cursor_arg(args)?, "history_rows", &inst.id, ctx.policy.scope_tag(), filter, 1..=1)?;
    let h = ctx.history()?;
    let Some(sid) = site_id(&h, &inst.id)? else { return Ok(Out { value: json!({ "rows": [], "cursor": null }), insts: vec![inst.id], live: false }) };
    let hwm = match &resume {
        Some(c) => c.hwm,
        None => h.conn.query_row("SELECT IFNULL(MAX(t), 0) FROM pack WHERE site = ?1 AND pack = ?2 AND t >= ?3 AND t <= ?4", params![sid, pack, from, to], |r| r.get(0)).or_fail()?,
    };
    // a continuation stays inside the requested range whatever its key says
    let after = match &resume {
        Some(c) if (from - 1..=to).contains(&c.key[0]) => c.key[0],
        Some(_) => return Err(Fail::arg("cursor")),
        None => from - 1,
    };
    let mut st = h
        .conn
        .prepare(&format!(
            "SELECT t, n, current, soc, voltage, remaining, cycles, cell_min, cell_max, spread_lo, spread_hi, i_lo, i_hi, temp_min, temp_max, ambient, mosfet,
                    cells, temps, balancing, bal_rows, bal_n, {RAW_SQL}, {STATE_COLS}
             FROM pack WHERE site = ?1 AND pack = ?2 AND t > ?3 AND t >= ?7 AND t <= ?4 AND t <= ?5 ORDER BY t LIMIT ?6"
        ))
        .or_fail()?;
    let mut rows = st.query(params![sid, pack, after, to, hwm, limit as i64 + 1, from]).or_fail()?;
    let mut budget = Budget::new(1024);
    let (mut items, mut next, mut last) = (vec![], None, after);
    while let Some(r) = rows.next().or_fail()? {
        let g = |i: usize| r.get::<_, Option<i64>>(i).or_fail();
        let t: i64 = r.get(0).or_fail()?;
        let raw: bool = r.get(22).or_fail()?;
        let cells = r.get::<_, Option<Vec<u8>>>(17).or_fail()?.map(|b| unblob_u16(&b));
        let temps = r.get::<_, Option<Vec<u8>>>(18).or_fail()?.map(|b| unblob_i16(&b));
        let mut item = json!({
            "t": out::t(t), "t_ms": t, "n": g(1)?, "resolution": resolution(raw, g(9)?, g(23)?),
            "current_a": out::a(g(2)?), "soc_pct": out::pct_permille(g(3)?), "voltage_v": out::v_10mv(g(4)?), "remaining_ah": out::ah_10mah(g(5)?), "cycles": g(6)?,
            "cell_min_v": out::v_mv(g(7)?), "cell_max_v": out::v_mv(g(8)?), "spread_lo_mv": g(9)?, "spread_hi_mv": g(10)?, "i_lo_a": out::a(g(11)?), "i_hi_a": out::a(g(12)?),
            "temp_min_c": out::c_dc(g(13)?), "temp_max_c": out::c_dc(g(14)?), "ambient_c": out::c_dc(g(15)?), "mosfet_c": out::c_dc(g(16)?),
            "cells_mv": cells, "temps_c": temps.map(|t| t.iter().map(|v| out::c_dc(Some(*v))).collect::<Vec<_>>()),
            "balancing_cells": out::cells_of(g(19)?), "balancing_rows": g(20)?, "status_rows": g(21)?,
        });
        if let Value::Object(o) = &mut item {
            o.extend(pack_state(r, 23)?);
        }
        if items.len() == limit || !budget.take(&item) {
            if items.is_empty() {
                return Err(Fail::new(Code::RangeTooLarge, 81));
            }
            next = Some(Cursor { tool: "history_rows".into(), inst: inst.id.clone(), scope: ctx.policy.scope_tag(), filter, key: vec![last], hwm }.encode());
            break;
        }
        last = t;
        items.push(item);
    }
    Ok(Out { value: json!({ "pack": pack, "rows": items, "cursor": next, "time_zone": out::time_zone() }), insts: vec![inst.id], live: false })
}

/// The master's stored rows over at most 2 days, oldest first. A row with more than one sample is a minute row; one
/// sample may be either (this layout does not tell).
pub fn system_rows(ctx: &Ctx, args: &Value) -> Res<Out> {
    let inst = installation(ctx, args)?;
    let (from, to) = range(args, None)?;
    if to - from > 2 * DAY_MS {
        return Err(Fail::arg("to"));
    }
    let limit = opt_u64(args, "limit", 100, 300)? as usize;
    let filter = filter_hash(args, &["from", "to"]);
    let resume = Cursor::resume(super::cursor_arg(args)?, "system_rows", &inst.id, ctx.policy.scope_tag(), filter, 1..=1)?;
    let h = ctx.history()?;
    let Some(sid) = site_id(&h, &inst.id)? else { return Ok(Out { value: json!({ "rows": [], "cursor": null }), insts: vec![inst.id], live: false }) };
    let hwm = match &resume {
        Some(c) => c.hwm,
        None => h.conn.query_row("SELECT IFNULL(MAX(t), 0) FROM system WHERE site = ?1 AND t >= ?2 AND t <= ?3", params![sid, from, to], |r| r.get(0)).or_fail()?,
    };
    let after = match &resume {
        Some(c) if (from - 1..=to).contains(&c.key[0]) => c.key[0],
        Some(_) => return Err(Fail::arg("cursor")),
        None => from - 1,
    };
    let mut st = h
        .conn
        .prepare(&format!("SELECT t, n, current, soc, voltage, ccl, dcl, cvl, cell_max, cell_min, {SYS_STATE_COLS} FROM system WHERE site = ?1 AND t > ?2 AND t >= ?6 AND t <= ?3 AND t <= ?4 ORDER BY t LIMIT ?5"))
        .or_fail()?;
    let mut rows = st.query(params![sid, after, to, hwm, limit as i64 + 1, from]).or_fail()?;
    let mut budget = Budget::new(1024);
    let (mut items, mut next, mut last) = (vec![], None, after);
    while let Some(r) = rows.next().or_fail()? {
        let g = |i: usize| r.get::<_, Option<i64>>(i).or_fail();
        let t: i64 = r.get(0).or_fail()?;
        let n: i64 = r.get(1).or_fail()?;
        let mut item = json!({ "t": out::t(t), "t_ms": t, "n": n, "resolution": system_resolution(n, g(10)?),
            "current_a": out::a(g(2)?), "soc_pct": out::pct_permille(g(3)?), "voltage_v": out::v_10mv(g(4)?), "ccl_a": out::a(g(5)?), "dcl_a": out::a(g(6)?), "cvl_v": out::v_10mv(g(7)?),
            "cell_max_v": out::v_mv(g(8)?), "cell_min_v": out::v_mv(g(9)?) });
        if let Value::Object(o) = &mut item {
            o.extend(system_state(r, 10)?);
        }
        if items.len() == limit || !budget.take(&item) {
            if items.is_empty() {
                return Err(Fail::new(Code::RangeTooLarge, 143));
            }
            next = Some(Cursor { tool: "system_rows".into(), inst: inst.id.clone(), scope: ctx.policy.scope_tag(), filter, key: vec![last], hwm }.encode());
            break;
        }
        last = t;
        items.push(item);
    }
    Ok(Out { value: json!({ "rows": items, "cursor": next, "time_zone": out::time_zone() }), insts: vec![inst.id], live: false })
}

/// The bus a session was recorded on, as the only words that leave: the pack bus, the CAN socket, the feed; empty (an
/// import) is none.
fn session_bus(bus: &str) -> Value {
    match bus {
        "pack" => json!("rs485"),
        "can" => json!("can"),
        "mqtt" => json!("mqtt"),
        "" => Value::Null,
        _ => json!("unknown"),
    }
}

/// Recording sessions overlapping [from, to], oldest first: their span, bus and whether recorded live or imported
/// (classified in SQL by the writers' combinations, so no file name is read). The first page also counts them and
/// gives the newest event start.
pub fn recording_sessions(ctx: &Ctx, args: &Value) -> Res<Out> {
    let inst = installation(ctx, args)?;
    let (from, to) = range(args, None)?;
    let limit = opt_u64(args, "limit", 100, 100)? as usize;
    let filter = filter_hash(args, &["from", "to"]);
    let resume = Cursor::resume(super::cursor_arg(args)?, "recording_sessions", &inst.id, ctx.policy.scope_tag(), filter, 2..=2)?;
    let h = ctx.history()?;
    const SPAN: &str = "site = ?1 AND first IS NOT NULL AND first <= ?3 AND COALESCE(last, first) >= ?2";
    let hwm: i64 = match &resume {
        Some(c) => c.hwm,
        None => h.conn.query_row(&format!("SELECT IFNULL(MAX(id), 0) FROM sessions WHERE {SPAN}"), params![inst.id, from, to], |r| r.get(0)).or_fail()?,
    };
    let after = resume.as_ref().map_or((i64::MIN, i64::MIN), |c| (c.key[0], c.key[1]));
    let mut st = h
        .conn
        .prepare(&format!(
            "SELECT id, first, last, bus, CASE WHEN bus = '' THEN 'import' WHEN source = 'live' THEN 'live' ELSE 'unknown' END FROM sessions
             WHERE {SPAN} AND id <= ?4 AND (first > ?5 OR (first = ?5 AND id > ?6)) ORDER BY first, id LIMIT ?7"
        ))
        .or_fail()?;
    let mut rows = st.query(params![inst.id, from, to, hwm, after.0, after.1, limit as i64 + 1]).or_fail()?;
    let (mut items, mut next, mut last) = (vec![], None, after);
    while let Some(r) = rows.next().or_fail()? {
        let (id, first, end, bus, source): (i64, i64, Option<i64>, String, String) = (r.get(0).or_fail()?, r.get(1).or_fail()?, r.get(2).or_fail()?, r.get(3).or_fail()?, r.get(4).or_fail()?);
        if items.len() == limit {
            next = Some(Cursor { tool: "recording_sessions".into(), inst: inst.id.clone(), scope: ctx.policy.scope_tag(), filter, key: vec![last.0, last.1], hwm }.encode());
            break;
        }
        last = (first, id);
        items.push(json!({ "first_t": out::t(first), "last_t": out::t_opt(end), "bus": session_bus(&bus), "source": catalog::known(Some(&source), &["live", "import"]) }));
    }
    let mut v = json!({ "sessions": items, "cursor": next, "time_zone": out::time_zone() });
    if resume.is_none() {
        let total: i64 = h.conn.query_row(&format!("SELECT COUNT(*) FROM sessions WHERE {SPAN} AND id <= ?4"), params![inst.id, from, to, hwm], |r| r.get(0)).or_fail()?;
        let last_event: Option<i64> = h
            .conn
            .query_row("SELECT MAX(start) FROM events WHERE session IN (SELECT id FROM sessions WHERE site = ?1) AND start >= ?2 AND start <= ?3", params![inst.id, from, to], |r| r.get(0))
            .or_fail()?;
        v["sessions_total"] = json!(total);
        v["last_event_t"] = out::t_opt(last_event);
    }
    Ok(Out { value: v, insts: vec![inst.id], live: false })
}

pub fn events(ctx: &Ctx, args: &Value) -> Res<Out> {
    let inst = installation(ctx, args)?;
    let (from, to) = range(args, None)?;
    let packs = packs_arg(args, "packs")?;
    let severity = opt_str(args, "severity")?;
    if severity.is_some_and(|s| !catalog::SEVERITIES.contains(&s)) {
        return Err(Fail::arg("severity"));
    }
    let lang = catalog::lang(opt_str(args, "lang")?);
    let limit = opt_u64(args, "limit", 200, 1000)? as usize;
    let filter = filter_hash(args, &["from", "to", "packs", "severity"]);
    let resume = Cursor::resume(super::cursor_arg(args)?, "events", &inst.id, ctx.policy.scope_tag(), filter, 2..=2)?;
    let h = ctx.history()?;
    let in_packs = packs.as_ref().map_or(String::new(), |p| format!("AND pack IN ({})", crate::query::series::pack_list(p)));
    // the high-water mark of this very query (site, period, packs, severity): nothing about other installations
    let hwm = match &resume {
        Some(c) => c.hwm,
        None => h
            .conn
            .query_row(
                &format!(
                    "SELECT IFNULL(MAX(id), 0) FROM events WHERE session IN (SELECT id FROM sessions WHERE site = ?1) AND start <= ?3 AND COALESCE(end, ?3) >= ?2 {in_packs}
                       AND (?4 IS NULL OR severity = ?4)"
                ),
                params![inst.id, from, to, severity],
                |r| r.get(0),
            )
            .or_fail()?,
    };
    let (after_start, after_id) = match &resume {
        Some(c) if c.key[0] <= to && c.key[1] >= 0 => (c.key[0], c.key[1]),
        Some(_) => return Err(Fail::arg("cursor")),
        None => (i64::MIN, i64::MIN),
    };
    let sql = format!(
        "SELECT id, pack, key, severity, start, end FROM events WHERE session IN (SELECT id FROM sessions WHERE site = ?1)
           AND start <= ?3 AND COALESCE(end, ?3) >= ?2 AND id <= ?4 AND (start > ?5 OR (start = ?5 AND id > ?6)) {in_packs}
           AND (?7 IS NULL OR severity = ?7)
         ORDER BY start, id LIMIT ?8"
    );
    let mut st = h.conn.prepare(&sql).or_fail()?;
    let mut rows = st.query(params![inst.id, from, to, hwm, after_start, after_id, severity, limit as i64 + 1]).or_fail()?;
    let mut budget = Budget::new(1024);
    let (mut items, mut next, mut last) = (vec![], None, (after_start, after_id));
    while let Some(r) = rows.next().or_fail()? {
        let (id, pack, key, sev, start, end): (i64, i64, String, String, i64, Option<i64>) =
            (r.get(0).or_fail()?, r.get(1).or_fail()?, r.get(2).or_fail()?, r.get(3).or_fail()?, r.get(4).or_fail()?, r.get(5).or_fail()?);
        let k = catalog::alarm_key(&key);
        let known = k != "unknown";
        let item = json!({ "pack": pack, "key": k, "severity": catalog::known(Some(&sev), catalog::SEVERITIES), "start_t": out::t(start), "start_t_ms": start,
            "end_t": out::t_opt(end), "duration_s": end.map(|e| (e - start) / 1000), "help_id": known.then_some(k), "title": if known { catalog::title(lang, k) } else { None } });
        if items.len() == limit || !budget.take(&item) {
            if items.is_empty() {
                return Err(Fail::new(Code::RangeTooLarge, 82));
            }
            next = Some(Cursor { tool: "events".into(), inst: inst.id.clone(), scope: ctx.policy.scope_tag(), filter, key: vec![last.0, last.1], hwm }.encode());
            break;
        }
        last = (start, id);
        items.push(item);
    }
    Ok(Out { value: json!({ "events": items, "cursor": next, "time_zone": out::time_zone() }), insts: vec![inst.id], live: false })
}

/// (key, severity) → intervals clipped to the range (start, end, still open at its end), in start order.
type Intervals = std::collections::BTreeMap<(&'static str, &'static str), Vec<(i64, i64, bool, bool)>>;

/// Events of one pack read for a summary: far above a month of any real bank; beyond it the range is too large.
const MAX_SUMMARY_EVENTS: usize = 100_000;

/// Per pack and key over at most 31 days: how many intervals overlap the range, their union's duration inside it (so
/// overlapping intervals never count twice) and whether one is still open at its end. Pages go by pack; the cursor holds
/// the period, the packs and the severity, and the high-water mark of the first page.
pub fn events_summary(ctx: &Ctx, args: &Value) -> Res<Out> {
    let inst = installation(ctx, args)?;
    let (from, to) = range(args, None)?;
    if to - from > 31 * DAY_MS {
        return Err(Fail::arg("to"));
    }
    let asked = packs_arg(args, "packs")?;
    let severity = opt_str(args, "severity")?;
    if severity.is_some_and(|s| !catalog::SEVERITIES.contains(&s)) {
        return Err(Fail::arg("severity"));
    }
    let lang = catalog::lang(opt_str(args, "lang")?);
    let limit = opt_u64(args, "limit", 16, 16)? as usize;
    let filter = filter_hash(args, &["from", "to", "packs", "severity"]);
    let resume = Cursor::resume(super::cursor_arg(args)?, "events_summary", &inst.id, ctx.policy.scope_tag(), filter, 1..=1)?;
    let h = ctx.history()?;
    // one end for every step (finding the packs, choosing the events, summing them): an open event lasts as far as its
    // session was recorded, never past now
    let now = chrono::Utc::now().timestamp_millis();
    let end = format!("COALESCE(end, MIN(COALESCE((SELECT last FROM sessions s WHERE s.id = events.session), {now}), {now}))");
    // A source clock ahead of the recording horizon can invert an interval. Exclude it even from pack discovery.
    let sessions = format!("session IN (SELECT id FROM sessions WHERE site = ?1) AND start <= ?3 AND {end} > ?2 AND {end} >= start AND (?4 IS NULL OR severity = ?4)");
    let hwm: i64 = match &resume {
        Some(c) => c.hwm,
        None => h.conn.query_row(&format!("SELECT IFNULL(MAX(id), 0) FROM events WHERE {sessions}"), params![inst.id, from, to, severity], |r| r.get(0)).or_fail()?,
    };
    // the packs with events up to the high-water mark (the same on every page), or the ones asked
    let packs: Vec<u8> = match asked {
        Some(p) => p,
        None => {
            let mut st = h.conn.prepare(&format!("SELECT DISTINCT pack FROM events WHERE {sessions} AND id <= ?5 AND pack BETWEEN 0 AND 15 ORDER BY pack")).or_fail()?;
            let rows = st.query_map(params![inst.id, from, to, severity, hwm], |r| r.get::<_, u8>(0)).or_fail()?;
            rows.collect::<rusqlite::Result<_>>().or_fail()?
        }
    };
    let after = match &resume {
        Some(c) if (0..=15).contains(&c.key[0]) => Some(c.key[0] as u8),
        Some(_) => return Err(Fail::arg("cursor")),
        None => None,
    };
    let todo: Vec<u8> = packs.into_iter().filter(|p| after.is_none_or(|a| *p > a)).collect();
    let mut st = h.conn.prepare(&format!("SELECT key, severity, start, end, {end} FROM events WHERE {sessions} AND id <= ?5 AND pack = ?6 ORDER BY start, id LIMIT ?7")).or_fail()?;
    let mut budget = Budget::new(1024);
    let (mut items, mut next): (Vec<Value>, Option<String>) = (vec![], None);
    for (i, pack) in todo.iter().enumerate() {
        ctx.deadline.check()?;
        // the page ends before the next pack is read: its size never fails this page
        if i == limit {
            next = Some(Cursor { tool: "events_summary".into(), inst: inst.id.clone(), scope: ctx.policy.scope_tag(), filter, key: vec![todo[i - 1] as i64], hwm }.encode());
            break;
        }
        let mut per: Intervals = Default::default();
        let mut rows = st.query(params![inst.id, from, to, severity, hwm, pack, MAX_SUMMARY_EVENTS as i64 + 1]).or_fail()?;
        let mut n = 0;
        while let Some(r) = rows.next().or_fail()? {
            n += 1;
            if n > MAX_SUMMARY_EVENTS {
                return Err(Fail::new(Code::RangeTooLarge, 147));
            }
            let (key, sev, start, end, until): (String, String, i64, Option<i64>, i64) = (r.get(0).or_fail()?, r.get(1).or_fail()?, r.get(2).or_fail()?, r.get(3).or_fail()?, r.get(4).or_fail()?);
            // open at the range's end only when it reaches it (closed after it, or open and recorded up to it)
            let at_end = until >= to && end.is_none_or(|e| e > to);
            per.entry((catalog::alarm_key(&key), catalog::known(Some(&sev), catalog::SEVERITIES))).or_default().push((start.max(from), until.min(to), at_end, end.is_none()));
        }
        let keys: Vec<Value> = per
            .into_iter()
            .map(|((k, sev), iv)| {
                let (mut total, mut cur): (i64, Option<(i64, i64)>) = (0, None);
                for (s, e, _, _) in &iv {
                    cur = match cur {
                        Some((cs, ce)) if *s <= ce => Some((cs, ce.max(*e))),
                        Some((cs, ce)) => {
                            total += ce - cs;
                            Some((*s, *e))
                        }
                        None => Some((*s, *e)),
                    };
                }
                total += cur.map_or(0, |(s, e)| (e - s).max(0));
                let known = k != "unknown";
                json!({ "key": k, "severity": sev, "count": iv.len(), "duration_s": total / 1000, "open_at_end": iv.iter().any(|x| x.2), "open_when_last_seen": iv.iter().any(|x| x.3),
                    "help_id": known.then_some(k), "title": if known { catalog::title(lang, k) } else { None } })
            })
            .collect();
        let item = json!({ "pack": pack, "keys": keys });
        if !budget.take(&item) {
            if i == 0 {
                return Err(Fail::new(Code::RangeTooLarge, 148));
            }
            next = Some(Cursor { tool: "events_summary".into(), inst: inst.id.clone(), scope: ctx.policy.scope_tag(), filter, key: vec![todo[i - 1] as i64], hwm }.encode());
            break;
        }
        items.push(item);
    }
    Ok(Out::of(json!({ "from_t": out::t(from), "to_t": out::t(to), "packs": items, "cursor": next, "time_zone": out::time_zone() }), vec![inst.id]))
}

/// One day's throughput of one pack while it is collected.
#[derive(Default)]
struct DayFlow {
    charged_mas: f64,
    discharged_mas: f64,
    raw_ms: i64,
    minute_net_mas: f64,
    minute_ms: i64,
    remaining_max: Option<i64>,
    soc_max: Option<i64>,
    soc_min: Option<i64>,
    soc_from_minutes: bool,
    cycles_end: Option<i64>,
    /// the day's last valid full capacity (10 mAh) and SOH (0.1 %) with their times (history step 5)
    full_end: Option<(i64, i64)>,
    soh_end: Option<(i64, i64)>,
}

/// Charge (mA·ms, split by sign) of the linear current between (t0, i0) and (t1, i1), clipped to [lo, hi].
fn integrate(t0: i64, i0: f64, t1: i64, i1: f64, lo: i64, hi: i64) -> (f64, f64, i64) {
    let (a, b) = (t0.max(lo), t1.min(hi));
    if b <= a || t1 <= t0 {
        return (0.0, 0.0, 0);
    }
    let at = |t: i64| i0 + (i1 - i0) * (t - t0) as f64 / (t1 - t0) as f64;
    let (ia, ib) = (at(a), at(b));
    let area = |x0: f64, y0: f64, x1: f64, y1: f64| (x1 - x0) * (y0 + y1) / 2.0;
    let (mut pos, mut neg) = (0.0, 0.0);
    let mut add = |v: f64| if v >= 0.0 { pos += v } else { neg -= v };
    if ia * ib < 0.0 {
        // the sign changes inside: split at the linear zero crossing
        let z = a as f64 + (b - a) as f64 * ia.abs() / (ia.abs() + ib.abs());
        add(area(a as f64, ia, z, 0.0));
        add(area(z, 0.0, b as f64, ib));
    } else {
        add(area(a as f64, ia, b as f64, ib));
    }
    (pos, neg, b - a)
}

fn median(v: &mut [i64]) -> Option<i64> {
    if v.is_empty() {
        return None;
    }
    v.sort_unstable();
    Some(v[v.len() / 2])
}

/// Each session's median interval between raw rows, from its first answers (at most 10 000): the same threshold
/// whichever page asks.
fn session_median(h: &ReadTxn, sid: i64, pack: u8, session: i64) -> Res<Option<i64>> {
    let first: Option<i64> = h.conn.query_row("SELECT first FROM sessions WHERE id = ?1", [session], |r| r.get(0)).optional().or_fail()?.flatten();
    let mut st = h
        .conn
        .prepare_cached(&format!("SELECT t FROM pack WHERE site = ?1 AND pack = ?2 AND t >= ?3 AND session = ?4 AND {RAW_SQL} ORDER BY t LIMIT 10001"))
        .or_fail()?;
    let ts: Vec<i64> = st.query_map(params![sid, pack, first.unwrap_or(i64::MIN), session], |r| r.get(0)).or_fail()?.collect::<rusqlite::Result<_>>().or_fail()?;
    let mut gaps: Vec<i64> = ts.windows(2).map(|w| w[1] - w[0]).collect();
    Ok(median(&mut gaps))
}

/// Daily throughput of one pack over local days `days` (boundaries), within [from, to]. The row before the page and
/// the row after it are read too, so an interval across a page boundary is counted once, on its own side.
fn pack_days(h: &ReadTxn, sid: i64, pack: u8, days: &[i64], from: i64, to: i64) -> Res<Vec<DayFlow>> {
    let (lo, hi) = (days[0].max(from), days[days.len() - 1].min(to));
    let mut flows: Vec<DayFlow> = (0..days.len() - 1).map(|_| DayFlow::default()).collect();
    let before: Option<i64> = h.conn.query_row("SELECT MAX(t) FROM pack WHERE site = ?1 AND pack = ?2 AND t < ?3", params![sid, pack, lo], |r| r.get(0)).or_fail()?;
    let after: Option<i64> = h.conn.query_row("SELECT MIN(t) FROM pack WHERE site = ?1 AND pack = ?2 AND t >= ?3", params![sid, pack, hi], |r| r.get(0)).or_fail()?;
    let sql = format!("SELECT t, session, current, soc, remaining, cycles, {RAW_SQL}, full_last, soh_last, full_t, soh_t FROM pack WHERE site = ?1 AND pack = ?2 AND t >= ?3 AND t <= ?4 ORDER BY t");
    let mut medians: std::collections::HashMap<i64, Option<i64>> = Default::default();
    let mut st = h.conn.prepare_cached(&sql).or_fail()?;
    // also the minute before the start: a minute row begun then may hold a last value from after it
    let mut rows = st.query(params![sid, pack, before.unwrap_or(lo).min(lo - 60_000), after.unwrap_or(hi)]).or_fail()?;
    let mut prev: Option<(i64, i64, f64)> = None;
    let day_of = |t: i64| days.windows(2).position(|w| t >= w[0] && t < w[1] && t >= from && t < to);
    while let Some(r) = rows.next().or_fail()? {
        h.deadline.check()?;
        let t: i64 = r.get(0).or_fail()?;
        let session: i64 = r.get(1).or_fail()?;
        let current: Option<i64> = r.get(2).or_fail()?;
        let (soc, remaining, cycles): (Option<i64>, Option<i64>, Option<i64>) = (r.get(3).or_fail()?, r.get(4).or_fail()?, r.get(5).or_fail()?);
        let raw: bool = r.get(6).or_fail()?;
        // the last values at their own times (a minute row's may lie in the next day or past the range): the day and the
        // range by that time, the latest by that time
        let (full, soh): (Option<i64>, Option<i64>) = (r.get(7).or_fail()?, r.get(8).or_fail()?);
        let (full_t, soh_t): (Option<i64>, Option<i64>) = (r.get(9).or_fail()?, r.get(10).or_fail()?);
        for (value, at, slot) in [(full, full_t, 0), (soh, soh_t, 1)] {
            let (Some(x), at) = (value, at.unwrap_or(t)) else { continue };
            if let Some(d) = day_of(at) {
                let end = if slot == 0 { &mut flows[d].full_end } else { &mut flows[d].soh_end };
                if end.is_none_or(|(prev, _)| at >= prev) {
                    *end = Some((at, x));
                }
            }
        }
        if let Some(d) = day_of(t) {
            let f = &mut flows[d];
            f.remaining_max = f.remaining_max.max(remaining);
            if let Some(s) = soc {
                f.soc_max = Some(f.soc_max.map_or(s, |m| m.max(s)));
                f.soc_min = Some(f.soc_min.map_or(s, |m| m.min(s)));
                f.soc_from_minutes |= !raw;
            }
            if cycles.is_some() {
                f.cycles_end = cycles;
            }
            if !raw {
                if let Some(c) = current {
                    f.minute_net_mas += c as f64 * 60_000.0;
                    f.minute_ms += 60_000;
                }
            }
        }
        if !raw {
            prev = None;
            continue;
        }
        let Some(i1) = current.map(|c| c as f64) else {
            prev = None;
            continue;
        };
        if let Some((t0, s0, i0)) = prev {
            if s0 == session {
                let median = match medians.get(&session) {
                    Some(m) => *m,
                    None => {
                        let m = session_median(h, sid, pack, session)?;
                        medians.insert(session, m);
                        m
                    }
                };
                if median.is_some_and(|m| t - t0 <= 3 * m) {
                    // split at the day boundaries and clipped to the page and the requested range
                    for (k, w) in days.windows(2).enumerate() {
                        if w[1] <= t0 || w[0] >= t {
                            continue;
                        }
                        let (pos, neg, ms) = integrate(t0, i0, t, i1, w[0].max(from), w[1].min(to));
                        flows[k].charged_mas += pos;
                        flows[k].discharged_mas += neg;
                        flows[k].raw_ms += ms;
                    }
                }
            }
        }
        prev = Some((t, session, i1));
    }
    Ok(flows)
}

/// The day windows a page tries, largest first: a page that would not fit gets fewer days.
const DAILY_WINDOWS: &[usize] = &[31, 15, 7, 3, 1];
const MAX_DAILY_SPAN: i64 = 400 * DAY_MS;

pub fn daily_summary(ctx: &Ctx, args: &Value) -> Res<Out> {
    let inst = installation(ctx, args)?;
    let (from, to) = range(args, None)?;
    crate::mcp::cursor::day_bounds(from, to)?;
    if to - from > MAX_DAILY_SPAN {
        return Err(Fail::arg("to"));
    }
    let asked = packs_arg(args, "packs")?;
    let explicit = crate::mcp::ctx::explicit(args)?;
    let filter = filter_hash(args, &["from", "to", "packs"]);
    let resume = Cursor::resume(super::cursor_arg(args)?, "daily_summary", &inst.id, ctx.policy.scope_tag(), filter, 4..=20)?;
    let h = ctx.history()?;
    let page = match &resume {
        Some(c) => DayPage::of(c, crate::query::health::local_days, MAX_DAILY_SPAN, &explicit, false)?,
        None => {
            let days = crate::query::health::local_days(from, to);
            DayPage { from, to, day: days.first().copied().unwrap_or(from), pack_off: 0, packs: packs_of(&h, &inst.id, asked)? }
        }
    };
    let (from, to) = (page.from, page.to);
    let all_days = crate::query::health::local_days(from, to);
    let empty = || Ok(Out { value: json!({ "days": [], "cursor": null }), insts: vec![inst.id.clone()], live: false });
    let Some(sid) = site_id(&h, &inst.id)? else { return empty() };
    let Some(day0) = all_days.iter().position(|d| *d == page.day).filter(|d| d + 1 < all_days.len()) else { return empty() };
    let page_packs: Vec<u8> = page.packs.iter().skip(page.pack_off).take(4).copied().collect();
    for window in DAILY_WINDOWS {
        let day_end = (day0 + window).min(all_days.len() - 1);
        let days = &all_days[day0..=day_end];
        let mut items = vec![];
        for p in &page_packs {
            let flows = pack_days(&h, sid, *p, days, from, to)?;
            for (k, f) in flows.iter().enumerate() {
                let (d0, d1) = (days[k], days[k + 1]);
                let span = (d1.min(to) - d0.max(from)).max(1) as f64;
                let ah = |mas: f64| out::f(Some(mas / 3_600_000.0 / 1000.0), 2);
                let has_raw = f.raw_ms > 0;
                items.push(json!({
                    "pack": p, "day_t": out::t(d0), "day_start_t_ms": d0, "day_end_t_ms": d1, "day_hours": out::f(Some((d1 - d0) as f64 / 3_600_000.0), 1),
                    "ah_charged": if has_raw { ah(f.charged_mas) } else { Value::Null }, "ah_discharged": if has_raw { ah(f.discharged_mas) } else { Value::Null },
                    "ah_net_minute_est": if f.minute_ms > 0 { ah(f.minute_net_mas) } else { Value::Null },
                    "coverage_raw_pct": out::f(Some(100.0 * f.raw_ms as f64 / span), 1), "coverage_minute_pct": out::f(Some((100.0 * f.minute_ms as f64 / span).min(100.0)), 1),
                    "remaining_ah_max": out::ah_10mah(f.remaining_max), "soc_max_pct": out::pct_permille(f.soc_max), "soc_min_pct": out::pct_permille(f.soc_min),
                    "soc_of_minute_means": f.soc_from_minutes, "cycles_end": f.cycles_end,
                    "full_ah_end": out::ah_10mah(f.full_end.map(|x| x.1)), "full_ah_end_t_ms": f.full_end.map(|x| x.0),
                    "soh_end_pct": out::pct_permille(f.soh_end.map(|x| x.1)), "soh_end_t_ms": f.soh_end.map(|x| x.0),
                }));
            }
        }
        // the next page: the next days of these packs, then the next packs from the first day (a page's day window
        // may shrink to fit, so days run inside a pack group)
        let next = if day_end + 1 < all_days.len() {
            Some(DayPage { day: all_days[day_end], ..page.clone() })
        } else if page.pack_off + 4 < page.packs.len() {
            Some(DayPage { day: all_days[0], pack_off: page.pack_off + 4, ..page.clone() })
        } else {
            None
        };
        let next = next.map(|n| Cursor { tool: "daily_summary".into(), inst: inst.id.clone(), scope: ctx.policy.scope_tag(), filter, key: n.key(), hwm: 0 }.encode());
        let value = json!({ "days": items, "cursor": next, "time_zone": out::time_zone(),
            "method": "ah_charged/ah_discharged: signed current of consecutive raw rows of one session integrated linearly (split at zero crossings and day boundaries); intervals longer than 3x the session's median interval are not counted. ah_net_minute_est: minute rows, mean current x 60 s, net only (estimate)." });
        let (bytes, numbers) = out::cost(&value);
        if bytes <= out::MAX_BYTES && numbers <= out::MAX_NUMBERS {
            return Ok(Out { value, insts: vec![inst.id], live: false });
        }
    }
    Err(Fail::new(Code::RangeTooLarge, 83))
}

#[cfg(test)]
mod tests {
    use super::integrate;

    #[test]
    fn a_sign_change_splits_at_the_zero_crossing() {
        // +10 A to -10 A over 10 s: 25 A·s each way
        let (pos, neg, ms) = integrate(0, 10_000.0, 10_000, -10_000.0, 0, 10_000);
        assert_eq!((pos.round(), neg.round(), ms), (25_000_000.0, 25_000_000.0, 10_000));
        // clipped to the second half: only discharge
        let (pos, neg, _) = integrate(0, 10_000.0, 10_000, -10_000.0, 5_000, 10_000);
        assert_eq!((pos, neg.round()), (0.0, 25_000_000.0));
    }
}
