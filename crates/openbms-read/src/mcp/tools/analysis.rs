//! The health report and the cell analysis: the app's own computations (`query::health`, `query::cell_analysis`,
//! `query::balancer`), paged and with neutral device labels.

use super::Out;
use crate::error::{Code, Fail, Res};
use crate::mcp::ctx::{pack_arg, packs_arg, range, str_arg, Ctx};
use crate::mcp::cursor::{filter_hash, Cursor};
use crate::mcp::out;
use crate::query::health::{self, Pair};
use serde_json::{json, Value};

const DAY_MS: i64 = 86_400_000;
/// The UI's slice count of the cell heat map and the balancer timeline.
const SLICES: usize = 240;

/// Every float rounded to `digits`.
fn rounded(v: Value, digits: i32) -> Value {
    match v {
        Value::Number(n) if n.is_f64() => out::f(n.as_f64(), digits),
        Value::Array(a) => Value::Array(a.into_iter().map(|x| rounded(x, digits)).collect()),
        Value::Object(o) => Value::Object(o.into_iter().map(|(k, x)| (k, rounded(x, digits))).collect()),
        x => x,
    }
}

pub fn health_report(ctx: &Ctx, args: &Value) -> Res<Out> {
    let id = str_arg(args, "installation")?;
    let (from, to) = range(args, Some(30))?;
    if to - from > 366 * DAY_MS {
        return Err(Fail::arg("from"));
    }
    let asked = packs_arg(args, "packs")?;
    let asked_pairs: Option<Vec<Pair>> = match args.get("pairs") {
        None | Some(Value::Null) => None,
        Some(Value::Array(a)) if a.len() <= 8 => Some(
            a.iter()
                .map(|p| {
                    let n = |k: &str| p.get(k).and_then(Value::as_u64).filter(|x| *x <= 15).map(|x| x as u8);
                    n("plus").zip(n("minus")).map(|(plus, minus)| Pair { plus, minus }).ok_or(Fail::arg("pairs"))
                })
                .collect::<Res<_>>()?,
        ),
        _ => return Err(Fail::arg("pairs")),
    };
    // the store first: scope and the stored pairs
    let (inst, stored_pairs) = {
        let m = ctx.maint()?;
        let inst = ctx.resolve(&m, id)?;
        let pairs = crate::store::layout(&m.conn, &inst.id)?.1;
        (inst, pairs)
    };
    let pairs_from = if asked_pairs.is_some() { "asked" } else if stored_pairs.is_empty() { "none_stored" } else { "stored" };
    let pairs = asked_pairs.unwrap_or(stored_pairs);
    let filter = filter_hash(args, &["from", "to", "packs", "pairs"]);
    let resume = Cursor::resume(super::cursor_arg(args)?, "health_report", &inst.id, ctx.policy.scope_tag(), filter)?;
    let h = ctx.history()?;
    let Some((from, to)) = health::site_span(&h.conn, &inst.id, from, to).map_err(|e| h.fail_of(&e))? else {
        return Ok(Out { value: json!({ "packs": [], "pairs": [], "cursor": null, "note": "no recording in the period" }), insts: vec![inst.id] });
    };
    let packs = match asked {
        Some(p) => p,
        None => crate::query::series::site_packs(&h.conn, &inst.id).map_err(|e| h.fail_of(&e))?,
    };
    let all_days = health::local_days(from, to);
    let (day0, pack0) = resume.as_ref().map_or((0usize, 0usize), |c| (c.key[0] as usize, c.key[1] as usize));
    if all_days.len() < 2 || day0 + 1 >= all_days.len() {
        return Ok(Out { value: json!({ "packs": [], "pairs": [], "cursor": null }), insts: vec![inst.id] });
    }
    // one page: ≤ 60 days × ≤ 4 packs; pairs with the first pack chunk of each day window
    let day_end = (day0 + 60).min(all_days.len() - 1);
    let days = &all_days[day0..=day_end];
    let page: Vec<u8> = packs.iter().skip(pack0).take(4).copied().collect();
    let page_pairs: &[Pair] = if pack0 == 0 { &pairs } else { &[] };
    let r = health::report_packs(&h.conn, &inst.id, days, page_pairs, Some(&page)).map_err(|e| h.fail_of(&e))?;
    let mut out_packs = vec![];
    for p in &r.packs {
        // the cycle figures of the whole requested period, not just this page
        let points = health::cycle_points(&h.conn, &inst.id, p.pack, &all_days).map_err(|e| h.fail_of(&e))?;
        let c = health::cycle_rate(&points);
        let days: Vec<Value> = p
            .days
            .iter()
            .map(|d| {
                json!({ "day_t": out::t(d.day), "day_t_ms": d.day, "rows": d.rows,
                    "spread_p50_mv": d.spread_p50, "spread_p95_mv": d.spread_p95, "spread_source": if d.spread_raw { "raw" } else { "minute_max" },
                    "rest_p50_mv": d.rest_p50, "rest_p95_mv": d.rest_p95, "rest_minutes": d.rest_minutes, "cycles": d.cycles, "temp_max_c": out::f(d.temp_max, 1),
                    "balancing_cells_or": out::cells_of(d.bal_mask),
                    "balancing_rows_pct": d.bal_rows.zip(d.bal_n).filter(|(_, n)| *n > 0).map(|(r, n)| out::f(Some(100.0 * r as f64 / n as f64), 1)) })
            })
            .collect();
        out_packs.push(json!({ "pack": p.pack, "days": days, "period": { "cycles_per_30d": out::f(c.rate, 2), "cycles_gained": c.gained, "cycle_resets": c.resets, "span_days": c.span_ms.map(|s| out::f(Some(s as f64 / DAY_MS as f64), 1)) } }));
    }
    // per day across the packs of this page: the warmest pack and the spread of the packs' maxima
    let mut per_day = vec![];
    for (k, d) in days.iter().take(days.len() - 1).enumerate() {
        let temps: Vec<(u8, f64)> = r.packs.iter().filter_map(|p| p.days.iter().find(|x| x.day == *d).and_then(|x| x.temp_max).map(|t| (p.pack, t))).collect();
        if temps.len() < 2 {
            continue;
        }
        let warm = temps.iter().cloned().fold((0u8, f64::MIN), |a, b| if b.1 > a.1 { b } else { a });
        let cold = temps.iter().map(|t| t.1).fold(f64::MAX, f64::min);
        per_day.push(json!({ "day_t": out::t(days[k]), "warmest_pack": warm.0, "pack_temp_max_spread_c": out::f(Some(warm.1 - cold), 1), "compared_packs": temps.len() }));
    }
    let pairs_out: Vec<Value> = r
        .pairs
        .iter()
        .map(|p| {
            json!({ "plus": p.plus, "minus": p.minus, "days": p.days.iter().map(|d| json!({ "day_t": out::t(d.day), "share_pct": out::f(d.share, 1), "samples": d.samples, "minutes": d.minutes, "equalizing": d.equalizing, "marked": d.marked })).collect::<Vec<_>>() })
        })
        .collect();
    let next_key = if pack0 + 4 < packs.len() { Some((day0, pack0 + 4)) } else if day_end + 1 < all_days.len() { Some((day_end, 0)) } else { None };
    let next = next_key.map(|(d, p)| Cursor { tool: "health_report".into(), inst: inst.id.clone(), scope: ctx.policy.scope_tag(), filter, key: vec![d as i64, p as i64], hwm: 0 }.encode());
    let value = json!({
        "from_t": out::t(from), "to_t": out::t(to), "day_bounds_t_ms": days, "packs": out_packs, "days": per_day, "pairs": pairs_out, "pairs_from": pairs_from,
        "spread_from_t": out::t_opt(r.spread_from), "raw_from_t": out::t_opt(r.raw_from), "cursor": next, "time_zone": out::time_zone(),
        "rules": { "rest_below_a": 2, "raw_rest_needs_previous_row_at_rest": true, "pair_min_a_per_pack": 20, "pair_match_s": 3, "pair_marked_outside_pct": 5, "pair_marked_min_minutes": 30,
            "spread_source": "raw: percentiles of single answers; minute_max: of the minutes' largest spread (no raw row that day)" },
    });
    if out::cost(&value).0 > out::MAX_BYTES {
        return Err(Fail::new(Code::RangeTooLarge, 90));
    }
    Ok(Out { value, insts: vec![inst.id] })
}

pub fn cell_analysis(ctx: &Ctx, args: &Value) -> Res<Out> {
    let id = str_arg(args, "installation")?;
    let pack = pack_arg(args, "pack")?;
    let (from, to) = range(args, None)?;
    if to - from > 31 * DAY_MS {
        return Err(Fail::arg("to"));
    }
    let (inst, devices) = {
        let m = ctx.maint()?;
        let inst = ctx.resolve(&m, id)?;
        let d = crate::query::balancer::Devices::parse(&crate::store::devices(&m.conn, &inst.id)?);
        (inst, crate::sanitize::devices(&d))
    };
    let h = ctx.history()?;
    // the UI's slices; coarser only when the answer would not fit
    for slices in [SLICES, SLICES / 4, 0] {
        let a = crate::query::cell_analysis::analyse(&h.conn, &inst.id, pack, from, to, &devices, slices).map_err(|e| h.fail_of(&e))?;
        let tl = crate::query::balancer::timeline(&h.conn, &inst.id, pack, from, to, &devices, slices).map_err(|e| h.fail_of(&e))?;
        let mut analysis = rounded(serde_json::to_value(&a).map_err(|_| Fail::new(Code::Internal, 91))?, 2);
        analysis["from_t"] = out::t(a.from);
        analysis["to_t"] = out::t(a.to);
        let timeline = rounded(serde_json::to_value(&tl).map_err(|_| Fail::new(Code::Internal, 92))?, 2);
        let value = json!({ "pack": pack, "slices": slices, "analysis": analysis, "balancing": timeline, "time_zone": out::time_zone(),
            "units": "deviations in mV from the row median; r_mohm in milliohm; slice and total times in ms" });
        let (bytes, numbers) = out::cost(&value);
        if bytes <= out::MAX_BYTES && numbers <= out::MAX_NUMBERS {
            return Ok(Out { value, insts: vec![inst.id] });
        }
    }
    Err(Fail::new(Code::RangeTooLarge, 93))
}
