//! The recording: latest rows, chart series, single rows, events and the daily throughput. Raw and minute rows are
//! told apart everywhere by `RAW_SQL` (the row's contents, as the health report and the cell analysis do).

use super::Out;
use crate::catalog;
use crate::db::ReadTxn;
use crate::error::{Code, Fail, OrFail, Res};
use crate::mcp::ctx::{opt_bool, opt_pack, opt_str, opt_u64, pack_arg, packs_arg, range, str_arg, Ctx};
use crate::mcp::cursor::{filter_hash, Cursor};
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

fn resolution(raw: bool, spread_lo: Option<i64>) -> &'static str {
    match (raw, spread_lo) {
        (true, _) => "raw",
        (false, None) => "uncertain",
        (false, Some(_)) => "minute",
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
        "SELECT t, current, soc, voltage, cell_min, cell_max, spread_hi, temp_min, temp_max, ambient, mosfet, cycles, remaining, balancing, {RAW_SQL}, spread_lo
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
                Ok(json!({ "pack": p, "t": out::t(t), "t_ms": t, "age_s": (now - t) / 1000, "minute": !raw, "resolution": resolution(raw, g(15)?),
                    "current_a": out::a(g(1)?), "soc_pct": out::pct_permille(g(2)?), "voltage_v": out::v_10mv(g(3)?),
                    "cell_min_v": out::v_mv(g(4)?), "cell_max_v": out::v_mv(g(5)?), "spread_hi_mv": out::int(g(6)?),
                    "temp_min_c": out::c_dc(g(7)?), "temp_max_c": out::c_dc(g(8)?), "ambient_c": out::c_dc(g(9)?), "mosfet_c": out::c_dc(g(10)?),
                    "cycles": out::int(g(11)?), "remaining_ah": out::ah_10mah(g(12)?), "balancing_cells": out::cells_of(g(13)?) }))
            })
            .optional()
            .or_fail()?;
        if let Some(r) = row {
            out_packs.push(r);
        }
    }
    let system = match sid {
        Some(sid) => h
            .conn
            .query_row("SELECT t, current, soc, voltage, ccl, dcl, cvl FROM system WHERE site = ?1 ORDER BY t DESC LIMIT 1", [sid], |r| {
                let g = |i: usize| r.get::<_, Option<i64>>(i);
                let t: i64 = r.get(0)?;
                Ok(json!({ "t": out::t(t), "t_ms": t, "age_s": (now - t) / 1000, "current_a": out::a(g(1)?), "soc_pct": out::pct_permille(g(2)?), "voltage_v": out::v_10mv(g(3)?),
                    "ccl_a": out::a(g(4)?), "dcl_a": out::a(g(5)?), "cvl_v": out::v_10mv(g(6)?) }))
            })
            .optional()
            .or_fail()?,
        None => None,
    };
    Ok(Out { value: json!({ "source": "recording", "packs": out_packs, "system": system, "time_zone": out::time_zone() }), insts: vec![inst.id] })
}

const METRICS: &[&str] = &["cell_range_mv", "cell_min_v", "cell_max_v", "current_a", "soc_pct", "voltage_v", "temp_max_c", "temp_min_c"];
const DEFAULT_METRICS: &[&str] = &["cell_range_mv", "cell_min_v", "cell_max_v", "current_a", "soc_pct"];

pub fn history_series(ctx: &Ctx, args: &Value) -> Res<Out> {
    let inst = installation(ctx, args)?;
    let (from, to) = range(args, None)?;
    let asked = packs_arg(args, "packs")?;
    let metrics: Vec<&str> = match args.get("metrics") {
        None | Some(Value::Null) => DEFAULT_METRICS.to_vec(),
        Some(Value::Array(a)) => a.iter().map(|m| m.as_str().and_then(|m| METRICS.iter().find(|x| **x == m).copied()).ok_or(Fail::arg("metrics"))).collect::<Res<_>>()?,
        _ => return Err(Fail::arg("metrics")),
    };
    let system = opt_bool(args, "system", false)?;
    let cells_pack = opt_pack(args, "cells_pack")?;
    let max_points = opt_u64(args, "max_points", 120, 2000)? as usize;
    let h = ctx.history()?;
    let packs = packs_of(&h, &inst.id, asked)?;
    // points × series within the value cap: the grid gets coarser, never the series fewer
    let cell_count: usize = match cells_pack {
        Some(p) => h
            .conn
            .query_row("SELECT IFNULL(MAX(length(cells)), 0) / 2 FROM pack WHERE site = (SELECT id FROM sites WHERE site = ?1) AND pack = ?2 AND t >= ?3 AND t <= ?4", params![inst.id, p, from, to], |r| r.get::<_, i64>(0))
            .or_fail()? as usize,
        None => 0,
    };
    let n_series = (packs.len() * metrics.len() + if system { 6 } else { 0 } + cell_count).max(1);
    let max_points = max_points.min(out::MAX_NUMBERS / n_series - 1).max(1);
    let s = crate::query::series::series(&h.conn, &inst.id, from, to, &packs, cells_pack, max_points, false).map_err(|e| h.fail_of(&e))?;
    let raw_from: Option<i64> = h
        .conn
        .query_row(
            &format!("SELECT MIN(t) FROM pack WHERE site = (SELECT id FROM sites WHERE site = ?1) AND pack IN ({}) AND t >= ?2 AND t <= ?3 AND {RAW_SQL}", crate::query::series::pack_list(&packs)),
            params![inst.id, from, to],
            |r| r.get(0),
        )
        .or_fail()?;
    let mut by_pack = Map::new();
    for (p, c) in &s.packs {
        let mut m = Map::new();
        for metric in &metrics {
            let col: Vec<Value> = match *metric {
                "cell_range_mv" => c.cell_max.iter().zip(&c.cell_min).map(|(a, b)| out::mv_f(a.zip(*b).map(|(a, b)| (a - b) * 1000.0))).collect(),
                "cell_min_v" => c.cell_min.iter().map(|v| out::f(*v, 3)).collect(),
                "cell_max_v" => c.cell_max.iter().map(|v| out::f(*v, 3)).collect(),
                "current_a" => c.current.iter().map(|v| out::f(*v, 2)).collect(),
                "soc_pct" => c.soc.iter().map(|v| out::f(*v, 1)).collect(),
                "voltage_v" => c.voltage.iter().map(|v| out::f(*v, 3)).collect(),
                "temp_max_c" => c.temp_max.iter().map(|v| out::f(*v, 1)).collect(),
                _ => c.temp_min.iter().map(|v| out::f(*v, 1)).collect(),
            };
            m.insert(metric.to_string(), Value::Array(col));
        }
        by_pack.insert(p.to_string(), Value::Object(m));
    }
    let sys = if system {
        s.system.as_ref().map(|c| {
            json!({ "current_a": c.current.iter().map(|v| out::f(*v, 2)).collect::<Vec<_>>(), "soc_pct": c.soc.iter().map(|v| out::f(*v, 1)).collect::<Vec<_>>(),
                "voltage_v": c.voltage.iter().map(|v| out::f(*v, 3)).collect::<Vec<_>>(), "ccl_a": c.ccl.iter().map(|v| out::f(*v, 2)).collect::<Vec<_>>(),
                "dcl_a": c.dcl.iter().map(|v| out::f(*v, 2)).collect::<Vec<_>>(), "cvl_v": c.cvl.iter().map(|v| out::f(*v, 3)).collect::<Vec<_>>() })
        })
    } else {
        None
    };
    let cells: Vec<Value> = s.cells.iter().map(|c| Value::Array(c.iter().map(|v| out::f(*v, 3)).collect())).collect();
    let value = json!({
        "from_t": out::t(s.from), "to_t": out::t(s.to), "step_s": out::f(Some(s.step / 1000.0), 1), "x_t_ms": s.x, "packs": by_pack, "system": sys,
        "cells_pack": cells_pack, "cells_v": cells, "raw_from_t": out::t_opt(raw_from), "time_zone": out::time_zone(),
        "reductions": { "cell_range_mv": "bucket max of cell maxima minus min of cell minima (not simultaneous)", "cell_min_v": "min", "cell_max_v": "max", "current_a": "mean", "soc_pct": "mean", "voltage_v": "mean", "temp_max_c": "max", "temp_min_c": "min" },
        "gaps": "empty buckets are null; nothing is carried forward",
    });
    if out::cost(&value).0 > out::MAX_BYTES {
        return Err(Fail::new(Code::RangeTooLarge, 80));
    }
    Ok(Out { value, insts: vec![inst.id] })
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
    let resume = Cursor::resume(super::cursor_arg(args)?, "history_rows", &inst.id, ctx.policy.scope_tag(), filter)?;
    let h = ctx.history()?;
    let Some(sid) = site_id(&h, &inst.id)? else { return Ok(Out { value: json!({ "rows": [], "cursor": null }), insts: vec![inst.id] }) };
    let hwm = match &resume {
        Some(c) => c.hwm,
        None => h.conn.query_row("SELECT IFNULL(MAX(t), 0) FROM pack WHERE site = ?1 AND pack = ?2 AND t >= ?3 AND t <= ?4", params![sid, pack, from, to], |r| r.get(0)).or_fail()?,
    };
    let after = resume.as_ref().map_or(from - 1, |c| c.key[0]);
    let mut st = h
        .conn
        .prepare(&format!(
            "SELECT t, n, current, soc, voltage, remaining, cycles, cell_min, cell_max, spread_lo, spread_hi, i_lo, i_hi, temp_min, temp_max, ambient, mosfet,
                    cells, temps, balancing, bal_rows, bal_n, {RAW_SQL}
             FROM pack WHERE site = ?1 AND pack = ?2 AND t > ?3 AND t <= ?4 AND t <= ?5 ORDER BY t LIMIT ?6"
        ))
        .or_fail()?;
    let mut rows = st.query(params![sid, pack, after, to, hwm, limit as i64 + 1]).or_fail()?;
    let mut budget = Budget::new(1024);
    let (mut items, mut next, mut last) = (vec![], None, after);
    while let Some(r) = rows.next().or_fail()? {
        let g = |i: usize| r.get::<_, Option<i64>>(i).or_fail();
        let t: i64 = r.get(0).or_fail()?;
        let raw: bool = r.get(22).or_fail()?;
        let cells = r.get::<_, Option<Vec<u8>>>(17).or_fail()?.map(|b| unblob_u16(&b));
        let temps = r.get::<_, Option<Vec<u8>>>(18).or_fail()?.map(|b| unblob_i16(&b));
        let item = json!({
            "t": out::t(t), "t_ms": t, "n": g(1)?, "resolution": resolution(raw, g(9)?),
            "current_a": out::a(g(2)?), "soc_pct": out::pct_permille(g(3)?), "voltage_v": out::v_10mv(g(4)?), "remaining_ah": out::ah_10mah(g(5)?), "cycles": g(6)?,
            "cell_min_v": out::v_mv(g(7)?), "cell_max_v": out::v_mv(g(8)?), "spread_lo_mv": g(9)?, "spread_hi_mv": g(10)?, "i_lo_a": out::a(g(11)?), "i_hi_a": out::a(g(12)?),
            "temp_min_c": out::c_dc(g(13)?), "temp_max_c": out::c_dc(g(14)?), "ambient_c": out::c_dc(g(15)?), "mosfet_c": out::c_dc(g(16)?),
            "cells_mv": cells, "temps_c": temps.map(|t| t.iter().map(|v| out::c_dc(Some(*v))).collect::<Vec<_>>()),
            "balancing_cells": out::cells_of(g(19)?), "balancing_rows": g(20)?, "status_rows": g(21)?,
        });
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
    Ok(Out { value: json!({ "pack": pack, "rows": items, "cursor": next, "time_zone": out::time_zone() }), insts: vec![inst.id] })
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
    let resume = Cursor::resume(super::cursor_arg(args)?, "events", &inst.id, ctx.policy.scope_tag(), filter)?;
    let h = ctx.history()?;
    let in_packs = packs.as_ref().map_or(String::new(), |p| format!("AND pack IN ({})", crate::query::series::pack_list(p)));
    let hwm = match &resume {
        Some(c) => c.hwm,
        None => h.conn.query_row("SELECT IFNULL(MAX(id), 0) FROM events", [], |r| r.get(0)).or_fail()?,
    };
    let (after_start, after_id) = resume.as_ref().map_or((i64::MIN, i64::MIN), |c| (c.key[0], c.key[1]));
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
    Ok(Out { value: json!({ "events": items, "cursor": next, "time_zone": out::time_zone() }), insts: vec![inst.id] })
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

/// Daily throughput of one pack over local days `days` (boundaries), within [from, to].
fn pack_days(h: &ReadTxn, sid: i64, pack: u8, days: &[i64], from: i64, to: i64) -> Res<Vec<DayFlow>> {
    let (lo, hi) = (days[0].max(from), days[days.len() - 1].min(to));
    let mut flows: Vec<DayFlow> = (0..days.len() - 1).map(|_| DayFlow::default()).collect();
    let sql = format!("SELECT t, session, current, soc, remaining, cycles, {RAW_SQL} FROM pack WHERE site = ?1 AND pack = ?2 AND t >= ?3 AND t < ?4 ORDER BY t");
    // first pass: each session's median interval between raw rows
    let mut gaps: std::collections::HashMap<i64, Vec<i64>> = Default::default();
    {
        let mut st = h.conn.prepare_cached(&sql).or_fail()?;
        let mut rows = st.query(params![sid, pack, lo, hi]).or_fail()?;
        let mut prev: Option<(i64, i64)> = None;
        while let Some(r) = rows.next().or_fail()? {
            let (t, session, raw): (i64, i64, bool) = (r.get(0).or_fail()?, r.get(1).or_fail()?, r.get(6).or_fail()?);
            if !raw {
                prev = None;
                continue;
            }
            if let Some((pt, ps)) = prev {
                if ps == session {
                    gaps.entry(session).or_default().push(t - pt);
                }
            }
            prev = Some((t, session));
        }
    }
    let medians: std::collections::HashMap<i64, i64> = gaps.into_iter().filter_map(|(s, mut g)| median(&mut g).map(|m| (s, m))).collect();
    let mut st = h.conn.prepare_cached(&sql).or_fail()?;
    let mut rows = st.query(params![sid, pack, lo, hi]).or_fail()?;
    let mut prev: Option<(i64, i64, f64)> = None;
    let day_of = |t: i64| days.windows(2).position(|w| t >= w[0] && t < w[1]);
    while let Some(r) = rows.next().or_fail()? {
        h.deadline.check()?;
        let t: i64 = r.get(0).or_fail()?;
        let session: i64 = r.get(1).or_fail()?;
        let current: Option<i64> = r.get(2).or_fail()?;
        let (soc, remaining, cycles): (Option<i64>, Option<i64>, Option<i64>) = (r.get(3).or_fail()?, r.get(4).or_fail()?, r.get(5).or_fail()?);
        let raw: bool = r.get(6).or_fail()?;
        let Some(d) = day_of(t) else { continue };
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
            prev = None;
            continue;
        }
        let Some(i1) = current.map(|c| c as f64) else {
            prev = None;
            continue;
        };
        if let Some((t0, s0, i0)) = prev {
            let limit = medians.get(&session).map_or(0, |m| 3 * m);
            if s0 == session && t - t0 <= limit {
                // an interval crossing midnight is split at the boundary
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
        prev = Some((t, session, i1));
    }
    Ok(flows)
}

pub fn daily_summary(ctx: &Ctx, args: &Value) -> Res<Out> {
    let inst = installation(ctx, args)?;
    let (from, to) = range(args, None)?;
    if to - from > 400 * DAY_MS {
        return Err(Fail::arg("to"));
    }
    let asked = packs_arg(args, "packs")?;
    let filter = filter_hash(args, &["from", "to", "packs"]);
    let resume = Cursor::resume(super::cursor_arg(args)?, "daily_summary", &inst.id, ctx.policy.scope_tag(), filter)?;
    let h = ctx.history()?;
    let packs = packs_of(&h, &inst.id, asked)?;
    let all_days = crate::query::health::local_days(from, to);
    let (day0, pack0) = resume.as_ref().map_or((0usize, 0usize), |c| (c.key[0] as usize, c.key[1] as usize));
    let Some(sid) = site_id(&h, &inst.id)? else { return Ok(Out { value: json!({ "days": [], "cursor": null }), insts: vec![inst.id] }) };
    if all_days.len() < 2 || day0 + 1 >= all_days.len() {
        return Ok(Out { value: json!({ "days": [], "cursor": null }), insts: vec![inst.id] });
    }
    // one page: ≤ 31 days × ≤ 4 packs
    let day_end = (day0 + 31).min(all_days.len() - 1);
    let days = &all_days[day0..=day_end];
    let page_packs: Vec<u8> = packs.iter().skip(pack0).take(4).copied().collect();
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
            }));
        }
    }
    let next_key = if pack0 + 4 < packs.len() { Some((day0, pack0 + 4)) } else if day_end + 1 < all_days.len() { Some((day_end, 0)) } else { None };
    let next = next_key.map(|(d, p)| Cursor { tool: "daily_summary".into(), inst: inst.id.clone(), scope: ctx.policy.scope_tag(), filter, key: vec![d as i64, p as i64], hwm: 0 }.encode());
    let value = json!({ "days": items, "cursor": next, "time_zone": out::time_zone(),
        "method": "ah_charged/ah_discharged: signed current of consecutive raw rows of one session integrated linearly (split at zero crossings and day boundaries); intervals longer than 3x the session's median interval are not counted. ah_net_minute_est: minute rows, mean current x 60 s, net only (estimate)." });
    if out::cost(&value).0 > out::MAX_BYTES {
        return Err(Fail::new(Code::RangeTooLarge, 83));
    }
    Ok(Out { value, insts: vec![inst.id] })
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
