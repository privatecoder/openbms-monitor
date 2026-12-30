//! The health report and the cell analysis: the app's own computations (`query::health`, `query::cell_analysis`,
//! `query::balancer`), paged and with neutral device labels.

use super::Out;
use crate::error::{Code, Fail, OrFail, Res};
use crate::mcp::ctx::{pack_arg, packs_arg, range, str_arg, Ctx};
use crate::mcp::cursor::{filter_hash, Cursor, DayPage};
use crate::mcp::out;
use crate::query::health::{self, Pair};
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};

const DAY_MS: i64 = 86_400_000;
/// The UI's slice count of the cell heat map and the balancer timeline.
const SLICES: usize = 240;
const MAX_SPAN: i64 = 366 * DAY_MS;
/// The day windows of a page, largest first.
const WINDOWS: [usize; 6] = [60, 30, 15, 7, 3, 1];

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
    // page one resolves the period (moving defaults: the last 30 days up to now); a continuation uses its pinned one
    let continued = super::cursor_arg(args)?.is_some();
    let (from, to) = if continued { (0, 1) } else { range(args, Some(30))? };
    crate::mcp::cursor::day_bounds(from, to)?;
    if to - from > MAX_SPAN {
        return Err(Fail::arg("from"));
    }
    let explicit = crate::mcp::ctx::explicit(args)?;
    let asked = packs_arg(args, "packs")?;
    let with_slots = crate::mcp::ctx::opt_bool(args, "temp_slots", false)?;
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
    let pairs_from = if asked_pairs.is_some() {
        "asked"
    } else if stored_pairs.is_empty() {
        "none_stored"
    } else {
        "stored"
    };
    let pairs = asked_pairs.unwrap_or(stored_pairs);
    let filter = filter_hash(args, &["from", "to", "packs", "pairs", "temp_slots"]);
    let resume = Cursor::resume(super::cursor_arg(args)?, "health_report", &inst.id, ctx.policy.scope_tag(), filter, 4..=20)?;
    let h = ctx.history()?;
    // the period (clamped to the recording) and the packs are resolved once and pinned in the cursor
    let pinned = match &resume {
        Some(c) => DayPage::of(c, health::local_days, MAX_SPAN, &explicit, true)?,
        None => {
            let Some((from, to)) = health::site_span(&h.conn, &inst.id, from, to).map_err(|e| h.fail_of(&e))? else {
                return Ok(Out {
                    value: json!({ "packs": [], "pairs": [], "cursor": null, "note": "no recording in the period" }),
                    insts: vec![inst.id], live: false
                });
            };
            let packs = match asked {
                Some(p) => p,
                None => crate::query::series::site_packs(&h.conn, &inst.id).map_err(|e| h.fail_of(&e))?,
            };
            DayPage {
                from,
                to,
                day: health::local_days(from, to).first().copied().unwrap_or(from),
                pack_off: 0,
                packs,
            }
        }
    };
    let (from, to) = (pinned.from, pinned.to);
    let all_days = health::local_days(from, to);
    let Some(day0) = all_days.iter().position(|d| *d == pinned.day).filter(|d| d + 1 < all_days.len()) else {
        return Ok(Out {
            value: json!({ "packs": [], "pairs": [], "cursor": null }),
            insts: vec![inst.id], live: false
        });
    };
    let page: Vec<u8> = pinned.packs.iter().skip(pinned.pack_off).take(4).copied().collect();
    // the UI's verdict per pack (`report.ts` `packRows`) over the whole selected cohort and period, on the first page
    let assessment = if pinned.pack_off == 0 && day0 == 0 {
        ctx.deadline.check()?;
        let r = health::report_packs(&h.conn, &inst.id, &all_days, &[], Some(&pinned.packs)).map_err(|e| h.fail_of(&e))?;
        ctx.deadline.check()?;
        json!(crate::derive::report::pack_rows(&r.packs).iter().map(|x| json!({ "pack": x.pack, "rest_p50_mv": x.rest_p50, "rest_p95_mv": x.rest_p95, "load_p95_mv": x.load_p95,
            "rest_trend": x.rest_trend.map(|t| json!({ "dir": t.dir, "change_mv": out::f(Some(t.change), 1) })), "cycles": x.cycles, "cycles_per_30d": out::f(x.rate, 2),
            "temp_max_c": out::f(x.temp_max, 1), "flags": x.flags, "unrated": x.unrated, "rate_short": x.rate_short })).collect::<Vec<_>>())
    } else {
        Value::Null
    };
    // the pairs with the first pack group
    let page_pairs: &[Pair] = if pinned.pack_off == 0 { &pairs } else { &[] };
    // one page: ≤ 60 days × ≤ 4 packs, fewer days when it would not fit
    for window in WINDOWS {
        ctx.deadline.check()?;
        let day_end = (day0 + window).min(all_days.len() - 1);
        let days = &all_days[day0..=day_end];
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
                    let mut v = json!({ "day_t": out::t(d.day), "day_t_ms": d.day, "rows": d.rows,
                    "spread_p50_mv": d.spread_p50, "spread_p95_mv": d.spread_p95, "spread_source": if d.spread_raw { "raw" } else { "minute_max" },
                    "rest_p50_mv": d.rest_p50, "rest_p95_mv": d.rest_p95, "rest_minutes": d.rest_minutes, "cycles": d.cycles, "temp_max_c": out::f(d.temp_max, 1),
                    "rest_rows": d.rest_rows, "bal_rows": d.bal_rows, "bal_n": d.bal_n, "balancing_cells_or": out::cells_of(d.bal_mask),
                    "balancing_rows_pct": d.bal_rows.zip(d.bal_n).filter(|(_, n)| *n > 0).map(|(r, n)| out::f(Some(100.0 * r as f64 / n as f64), 1)) });
                    // the warmest cell per quarter hour since local midnight (92, 96 or 100 by the day's length)
                    if with_slots {
                        v["temp_slots"] = json!(d.temp_slots.iter().map(|x| out::f(*x, 1)).collect::<Vec<_>>());
                    }
                    v
                })
                .collect();
            out_packs.push(json!({ "pack": p.pack, "days": days, "period": { "cycles_per_30d": out::f(c.rate, 2), "cycles_gained": c.gained, "cycle_resets": c.resets, "span_days": c.span_ms.map(|s| out::f(Some(s as f64 / DAY_MS as f64), 1)) } }));
        }
        // per day across the packs of this page: the warmest pack and the spread of the packs' maxima
        let mut per_day = vec![];
        for (k, d) in days.iter().take(days.len() - 1).enumerate() {
            let temps: Vec<(u8, f64)> = r
                .packs
                .iter()
                .filter_map(|p| p.days.iter().find(|x| x.day == *d).and_then(|x| x.temp_max).map(|t| (p.pack, t)))
                .collect();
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
        // the next days of these packs, then the next packs from the first day
        let next = if day_end + 1 < all_days.len() {
            Some(DayPage {
                day: all_days[day_end],
                ..pinned.clone()
            })
        } else if pinned.pack_off + 4 < pinned.packs.len() {
            Some(DayPage {
                day: all_days[0],
                pack_off: pinned.pack_off + 4,
                ..pinned.clone()
            })
        } else {
            None
        };
        let next = next.map(|n| {
            Cursor {
                tool: "health_report".into(),
                inst: inst.id.clone(),
                scope: ctx.policy.scope_tag(),
                filter,
                key: n.key(),
                hwm: 0,
            }
            .encode()
        });
        let value = json!({
            "from_t": out::t(from), "to_t": out::t(to), "day_bounds_t_ms": days, "packs": out_packs, "assessment": assessment, "days": per_day, "pairs": pairs_out, "pairs_from": pairs_from,
            "spread_from_t": out::t_opt(r.spread_from), "raw_from_t": out::t_opt(r.raw_from), "cursor": next, "time_zone": out::time_zone(),
            "rules": { "assessment": "each pack against the median of the others over the whole period and the packs asked (history/report.ts); on the first page", "rest_below_a": 2, "raw_rest_needs_previous_row_at_rest": true, "pair_min_a_per_pack": 20, "pair_match_s": 3, "pair_marked_outside_pct": 5, "pair_marked_min_minutes": 30,
                "spread_source": "raw: percentiles of single answers; minute_max: of the minutes' largest spread (no raw row that day)" },
        });
        let (bytes, numbers) = out::cost(&value);
        if bytes <= out::MAX_BYTES && numbers <= out::MAX_NUMBERS {
            return Ok(Out { value, insts: vec![inst.id], live: false });
        }
    }
    Err(Fail::new(Code::RangeTooLarge, 90))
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
            return Ok(Out { value, insts: vec![inst.id], live: false });
        }
    }
    Err(Fail::new(Code::RangeTooLarge, 93))
}

/// A pack's part of the bank: allowed charge and discharge, the session of its row, the row on the current board.
type BankPart = (Option<f64>, Option<f64>, Option<i64>, bool);
/// The latest row: time, session, coldest and warmest cell (0.1 °C), SOC (0.1 %).
type LimitsRow = (i64, i64, Option<i64>, Option<i64>, Option<i64>);

/// One place's inputs for the cell limits.
struct LimitsPlace {
    pack: u8,
    model: Option<(String, f64, Option<crate::derive::cells::Cell>)>,
    snapshot: Option<crate::store::Snap>,
    /// from when a row is the current board's (the start of its current stay); None: no row can be given to it
    board_since: Option<i64>,
}

/// The datasheet against each pack (`cells/packCheck.ts`, `paramCheck.ts`): the charge and discharge current the cells
/// allow at the latest recorded temperature extremes and SOC, the parameters of the newest read or written block of the
/// current board that leave the datasheet; the bank's sum only when every pack has inputs of its current board from one
/// recording session.
pub fn cell_limits(ctx: &Ctx, args: &Value) -> Res<Out> {
    use crate::derive::cells as dc;
    let id = str_arg(args, "installation")?;
    let asked = crate::mcp::ctx::opt_pack(args, "pack")?;
    let bundled = crate::cells::bundled();
    let bundled_ids = crate::cells::bundled_ids();
    let user = crate::cells::user(ctx.root.as_ref())?;
    // the user's saved model first: one with a bundled id replaces it (`cells/store.ts`)
    let model_of = |id: &str| user.iter().chain(bundled.iter()).find(|c| c["id"].as_str() == Some(id)).map(dc::cell_of);
    let (inst, places, expected) = {
        let m = ctx.maint()?;
        let inst = ctx.resolve(&m, id)?;
        let boards = crate::store::boards(&m.conn, &inst.id)?;
        let assigned = crate::store::cell_assignments(&m.conn, &inst.id)?;
        // the bank: every place with a cell type or a current board, and every recorded pack (a recording filtered to
        // some packs is not the bank)
        let mut packs: std::collections::BTreeSet<u8> = assigned.iter().map(|a| a.0).chain(boards.iter().filter(|b| b.current).map(|b| b.address)).collect();
        // the master's own count of its packs where it was kept: the bank is exactly 0..=slaves
        let master_board = boards.iter().find(|b| b.address == 0 && b.current).map(|b| b.id);
        let expected = crate::store::expected_slaves(&m.conn, &inst.id, master_board)?;
        drop(m);
        let h = ctx.history()?;
        packs.extend(crate::query::series::site_packs(&h.conn, &inst.id).map_err(|e| h.fail_of(&e))?);
        drop(h);
        let m = ctx.maint()?;
        let mut places = vec![];
        for a in packs.into_iter().filter(|a| asked.is_none_or(|p| p == *a)) {
            m.deadline.check()?;
            let current = boards.iter().find(|b| b.address == a && b.current);
            let snapshot = match current {
                Some(b) => crate::store::limits_block(&m.conn, &inst.id, b)?,
                None => None,
            };
            let model = assigned.iter().find(|x| x.0 == a).map(|(_, id, n)| (crate::cells::type_label(id, &bundled_ids, &user), *n, model_of(id)));
            // a row is this board's from the start of its current stay (a reconfirmation does not move it); not known
            // (a board from before it was kept) only where no other board was ever at the place, else unclear
            let alone = !boards.iter().any(|o| o.address == a && Some(o.id) != current.map(|b| b.id));
            let since = current.and_then(|b| b.occupied_since.or(alone.then_some(b.first_seen)));
            places.push(LimitsPlace { pack: a, model, snapshot, board_since: since });
        }
        (inst, places, expected)
    };
    let h = ctx.history()?;
    let sid: Option<i64> = h.conn.query_row("SELECT id FROM sites WHERE site = ?1", [&inst.id], |r| r.get(0)).optional().or_fail()?;
    let mut out_packs = vec![];
    // per pack: (allowed charge, allowed discharge, session of its row, row on the current board)
    let mut bank: Vec<BankPart> = vec![];
    let (mut with_type, mut with_snap, mut with_row) = (0, 0, 0);
    for p in &places {
        ctx.deadline.check()?;
        let row: Option<LimitsRow> = match sid {
            Some(sid) => h
                .conn
                .query_row("SELECT t, session, temp_min, temp_max, soc FROM pack WHERE site = ?1 AND pack = ?2 ORDER BY t DESC LIMIT 1", params![sid, p.pack], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))
                .optional()
                .or_fail()?,
            None => None,
        };
        let on_board = row.as_ref().is_some_and(|r| p.board_since.is_some_and(|s| r.0 >= s));
        let temps: Vec<f64> = row.as_ref().map_or(vec![], |r| [r.2, r.3].into_iter().flatten().map(|x| x as f64 / 10.0).collect());
        let soc = row.as_ref().and_then(|r| r.4).map(|x| x as f64 / 10.0);
        let cell = p.model.as_ref().and_then(|m| m.2.as_ref().map(|c| (c, m.1)));
        let (charge, discharge) = match cell {
            Some((c, n)) => (dc::allowed_charge_a(c, n, &temps, soc), dc::allowed_discharge_a(c, n, &temps)),
            None => (None, None),
        };
        let parameters = match (cell, p.snapshot.as_ref()) {
            (Some((c, n)), Some(s)) => openbms_proto::Parameters::parse(&s.block).ok().map(|block| {
                let mut values = vec![f64::NAN; block.parameters.iter().map(|x| x.index + 1).max().unwrap_or(0)];
                for x in &block.parameters {
                    values[x.index] = x.value;
                }
                let series = values.get(dc::SERIES).map_or(0.0, |s| (s + 0.5).floor());
                let limits = dc::param_limits(c, n, series);
                let findings: Vec<Value> = dc::param_findings(c, n, &values)
                    .into_iter()
                    .filter_map(|(i, level)| {
                        let x = block.parameters.iter().find(|x| x.index == i)?;
                        let (_, kind, limit) = limits.iter().find(|l| l.0 == i)?;
                        Some(json!({ "index": i, "key": x.key, "value": out::f(Some(x.value), 4), "unit": x.unit, "kind": kind.as_str(), "limit": out::f(Some(*limit), 4), "level": level }))
                    })
                    .collect();
                json!({ "checked": limits.len(), "findings": findings })
            }),
            _ => None,
        };
        with_type += usize::from(p.model.is_some());
        with_snap += usize::from(p.snapshot.is_some());
        with_row += usize::from(row.is_some());
        bank.push((charge, discharge, row.as_ref().map(|r| r.1), on_board));
        out_packs.push(json!({
            "pack": p.pack, "cell_type": p.model.as_ref().map(|m| m.0.clone()), "parallel": p.model.as_ref().map(|m| m.1), "model_known": p.model.as_ref().is_some_and(|m| m.2.is_some()),
            "snapshot": p.snapshot.as_ref().map(|s| json!({ "t": out::t(s.at), "t_ms": s.at, "kind": crate::catalog::known(Some(&s.kind), crate::catalog::SNAPSHOT_KINDS), "board": "current" })),
            "row": row.as_ref().map(|r| json!({ "t": out::t(r.0), "t_ms": r.0, "temp_min_c": out::c_dc(r.2), "temp_max_c": out::c_dc(r.3), "soc_pct": out::pct_permille(r.4),
                "board": if on_board { "current" } else { "unclear" } })),
            "allowed_charge_a": out::f(charge, 1), "allowed_discharge_a": out::f(discharge, 1),
            "standard_charge_a": out::f(cell.and_then(|(c, n)| dc::standard_charge_a(c, n)), 1),
            "charge_range_c": cell.and_then(|(c, _)| dc::effective_charge_range(c).or(c.charge_min_c.zip(c.charge_max_c))).map(|r| json!([r.0, r.1])),
            "parameters": parameters,
        }));
    }
    let sessions: std::collections::BTreeSet<Option<i64>> = bank.iter().map(|b| b.2).collect();
    let reason = if asked.is_some() {
        Some("one_pack")
    } else if expected.is_some_and(|n| places.iter().map(|p| p.pack).ne(0..=n)) {
        // not exactly the packs the master counts
        Some("not_the_bank")
    } else if places.is_empty() || places.iter().any(|p| p.model.is_none()) {
        Some("no_cell_type")
    } else if bank.iter().any(|b| b.0.is_none() || b.1.is_none() || b.2.is_none()) {
        Some("missing_inputs")
    } else if bank.iter().any(|b| !b.3) {
        Some("board_unclear")
    } else if sessions.len() > 1 || sessions.iter().any(|s| s.is_some_and(|s| s <= 0)) {
        // a negative session: a row of no single recording (an older export, a minute across a reconnect)
        Some("mixed_sessions")
    } else {
        None
    };
    let headroom = match (reason, sessions.into_iter().next().flatten(), sid) {
        (None, Some(session), Some(sid)) => {
            let master = h
                .conn
                .query_row("SELECT t, ccl, dcl FROM system WHERE site = ?1 AND session = ?2 ORDER BY t DESC LIMIT 1", params![sid, session], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Option<i64>>(1)?, r.get::<_, Option<i64>>(2)?)))
                .optional()
                .or_fail()?;
            json!({ "allowed_charge_a": out::f(Some(bank.iter().filter_map(|b| b.0).sum()), 1), "allowed_discharge_a": out::f(Some(bank.iter().filter_map(|b| b.1).sum()), 1),
                "master": master.map(|(t, ccl, dcl)| json!({ "ccl_a": out::a(ccl), "dcl_a": out::a(dcl), "t_ms": t })) })
        }
        _ => Value::Null,
    };
    let value = json!({ "packs": out_packs, "headroom": headroom, "reason": reason,
        "coverage": { "packs": places.len(), "with_cell_type": with_type, "with_snapshot": with_snap, "with_row": with_row }, "time_zone": out::time_zone(),
        "rules": "allowed currents at the latest row's coldest and warmest cell and its SOC (cells/packCheck.ts); parameters of the newest read or written block of the current board against the datasheet (cells/paramCheck.ts)" });
    Ok(Out { value, insts: vec![inst.id], live: false })
}
