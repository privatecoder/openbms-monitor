//! What the installation store holds: installations, places and boards, parameter snapshots, the packs' archive and
//! the firmware log index. Maintenance is read first in one short transaction and closed before the recording opens.

use super::Out;
use crate::catalog;
use crate::cells;
use crate::error::{Code, Fail, OrFail, Res};
use crate::mcp::ctx::{opt_bool, opt_pack, opt_u64, pack_arg, str_arg, Ctx};
use crate::mcp::cursor::{filter_hash, Cursor};
use crate::mcp::out::{self, Budget};
use crate::sanitize;
use crate::store::{self, Inst};
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};
use std::collections::BTreeSet;

/// Labelled groups (`Group <n>`, pack membership) and pairs of an installation.
fn layout_json(m: &crate::db::ReadTxn, inst: &str) -> Res<(Value, Value)> {
    let (groups, pairs) = store::layout(&m.conn, inst)?;
    let groups: Vec<Value> = groups.into_iter().enumerate().map(|(i, packs)| json!({ "label": sanitize::group_label(i + 1), "packs": packs })).collect();
    let pairs: Vec<Value> = pairs.into_iter().map(|p| json!({ "plus": p.plus, "minus": p.minus })).collect();
    Ok((json!(groups), json!(pairs)))
}

pub fn list_installations(ctx: &Ctx, args: &Value) -> Res<Out> {
    let archived = opt_bool(args, "include_archived", false)?;
    let bundled = cells::bundled_ids();
    let user = cells::user(ctx.root.as_ref())?;
    // the store first, closed before the recording opens
    let mut items = vec![];
    {
        let m = ctx.maint()?;
        // Charge the maintenance portion before retaining it. Recording fields can only add to it.
        let mut budget = Budget::new(256);
        for i in ctx.in_scope(&m)?.into_iter().filter(|i| archived || !i.archived) {
            m.deadline.check()?;
            let types: Value = store::cell_types(&m.conn, &i.id)?.into_iter().map(|(a, t)| (a.to_string(), json!(cells::type_label(&t, &bundled, &user)))).collect::<serde_json::Map<_, _>>().into();
            let (groups, pairs) = layout_json(&m, &i.id)?;
            let item = json!({
                "id": i.id, "label": sanitize::installation_label(i.n), "archived": i.archived,
                "cell_types": types, "groups": groups, "pairs": pairs,
            });
            if !budget.take(&item) {
                return Err(Fail::new(Code::RangeTooLarge, 79));
            }
            items.push((i.id, item));
        }
    }
    let history = match ctx.history() {
        Ok(h) => Some(h),
        Err(f) if matches!(f.code, Code::NoRecording) => None,
        Err(f) => return Err(f),
    };
    let mut out = vec![];
    let mut ids = vec![];
    let mut budget = Budget::new(256);
    for (id, mut item) in items {
        let (packs, first, last) = match &history {
            Some(h) => {
                let packs = crate::query::series::site_packs(&h.conn, &id).map_err(|e| h.fail_of(&e))?;
                let (f, l): (Option<i64>, Option<i64>) = h.conn.query_row("SELECT MIN(first), MAX(last) FROM sessions WHERE site = ?1", [&id], |r| Ok((r.get(0)?, r.get(1)?))).or_fail()?;
                (packs, f, l)
            }
            None => (vec![], None, None),
        };
        ids.push(id);
        item["packs"] = json!(packs);
        item["recording_first_t"] = out::t_opt(first);
        item["recording_last_t"] = out::t_opt(last);
        // charged per item: stop as soon as the answer cannot fit (no paging for this list)
        if !budget.take(&item) {
            return Err(Fail::new(Code::RangeTooLarge, 79));
        }
        out.push(item);
        ctx.deadline.check()?;
    }
    Ok(Out { value: json!({ "installations": out, "snapshots": "independent" }), insts: ids, live: false })
}

/// One end of a recording, each by its own seek on the primary key (a combined MIN/MAX walks the whole range).
pub const Q_PACK_FIRST: &str = "SELECT t FROM pack WHERE site = ?1 AND pack = ?2 ORDER BY t ASC LIMIT 1";
pub const Q_PACK_LAST: &str = "SELECT t FROM pack WHERE site = ?1 AND pack = ?2 ORDER BY t DESC LIMIT 1";
pub const Q_SYSTEM_FIRST: &str = "SELECT t FROM system WHERE site = ?1 ORDER BY t ASC LIMIT 1";
pub const Q_SYSTEM_LAST: &str = "SELECT t FROM system WHERE site = ?1 ORDER BY t DESC LIMIT 1";

fn edge(h: &crate::db::ReadTxn, sql: &str, p: impl rusqlite::Params) -> Res<Option<i64>> {
    h.conn.query_row(sql, p, |r| r.get(0)).optional().or_fail()
}

/// The settings JSON is a few KiB; a larger one is not decoded.
const MAX_SETTINGS: i64 = 64 * 1024;

/// What the recording does for this installation (`history.meta` key `settings`, numbers only): enabled, its effective
/// target (every pack, a list or none; the master's values by its own choice or the global one) and the retention; and
/// the extremes of what it holds per pack and of the master, by the primary key only.
fn recording(h: &crate::db::ReadTxn, inst: &str) -> Res<Value> {
    let raw: Option<String> = h.conn.query_row("SELECT CASE WHEN length(CAST(value AS BLOB)) <= ?1 THEN value END FROM meta WHERE key = 'settings'", [MAX_SETTINGS], |r| r.get(0)).optional().or_fail()?.flatten();
    let s: Value = raw.and_then(|r| serde_json::from_str(&r).ok()).unwrap_or_default();
    // this installation's own target only: never the keys of the others
    let target = s["targets"].get(inst);
    let packs = match target.map(|t| &t["packs"]) {
        Some(Value::Array(a)) => json!(a.iter().filter_map(|p| p.as_u64().filter(|p| *p <= 15)).collect::<Vec<_>>()),
        _ => json!("all"),
    };
    let system = target.and_then(|t| t["system"].as_bool()).or(s["system"].as_bool()).unwrap_or(true);
    let sid: Option<i64> = h.conn.query_row("SELECT id FROM sites WHERE site = ?1", [inst], |r| r.get(0)).optional().or_fail()?;
    let mut extrema_packs = vec![];
    let mut extrema_system = Value::Null;
    if let Some(sid) = sid {
        for p in crate::query::series::site_packs(&h.conn, inst).map_err(|e| h.fail_of(&e))? {
            let (first, last) = (edge(h, Q_PACK_FIRST, params![sid, p])?, edge(h, Q_PACK_LAST, params![sid, p])?);
            if first.is_some() {
                extrema_packs.push(json!({ "pack": p, "first_t": out::t_opt(first), "last_t": out::t_opt(last) }));
            }
        }
        let (first, last) = (edge(h, Q_SYSTEM_FIRST, params![sid])?, edge(h, Q_SYSTEM_LAST, params![sid])?);
        if first.is_some() {
            extrema_system = json!({ "first_t": out::t_opt(first), "last_t": out::t_opt(last) });
        }
    }
    Ok(json!({
        "enabled": s["enabled"].as_bool().unwrap_or(false), "packs": packs, "system": system, "interval_s": s["interval_s"].as_u64(),
        "keep_full_days": s["keep_full_days"].as_u64(), "keep_minutes_days": s["keep_minutes_days"].as_u64(),
        "extrema": { "packs": extrema_packs, "system": extrema_system },
    }))
}

// Snapshot references use the cursor envelope under a distinct tool name. Global row numbers
// never leave the process, and a reference cannot be moved to another owner or scope.
fn snapshot_ref(ctx: &Ctx, inst: &str, id: i64) -> String {
    Cursor { tool: "parameter_snapshot".into(), inst: inst.into(), scope: ctx.policy.scope_tag(), filter: 0, key: vec![id], hwm: 0 }.encode()
}

fn referenced(ctx: &Ctx, db: &rusqlite::Connection, owner: &str, token: &str) -> Res<store::Snap> {
    let missing = || Fail::new(Code::NotFound, 71);
    let c = Cursor::resume(Some(token), "parameter_snapshot", owner, ctx.policy.scope_tag(), 0, 1..=1).ok().flatten().ok_or_else(missing)?;
    store::snapshot(db, owner, c.key[0])?.ok_or_else(missing)
}

pub fn installation_overview(ctx: &Ctx, args: &Value) -> Res<Out> {
    let id = str_arg(args, "installation")?;
    let bundled = cells::bundled_ids();
    let user = cells::user(ctx.root.as_ref())?;
    let (inst, places, counts, notifications, connection, extra) = {
        let m = ctx.maint()?;
        let inst = ctx.resolve(&m, id)?;
        let boards = store::boards(&m.conn, &inst.id)?;
        let types = store::cell_assignments(&m.conn, &inst.id)?;
        // a devices setting beyond its bound names no device here (`device_history` answers range_too_large for it)
        let devices = match store::devices(&m.conn, &inst.id) {
            Ok(v) => crate::stored::devices(&v),
            Err(f) if f.code == Code::RangeTooLarge => Default::default(),
            Err(f) => return Err(f),
        };
        let latest: Vec<store::Snap> = store::latest_per_place(&m.conn, &inst.id, &boards)?.into_iter().map(|x| x.0).collect();
        let mut addresses: BTreeSet<u8> =
            boards.iter().map(|b| b.address).chain(types.iter().map(|t| t.0)).chain(latest.iter().map(|s| s.address)).chain(devices.assignments.iter().map(|a| a.pack)).collect();
        let c = store::counts(&m.conn, &inst.id)?;
        let mut places = vec![];
        let mut budget = Budget::new(1024);
        for a in std::mem::take(&mut addresses) {
            let bs: Vec<Value> = boards
                .iter()
                .filter(|b| b.address == a)
                .map(|b| {
                    json!({ "board_ref": store::board_ref(&boards, Some(b.id)), "bms_serial": ctx.serial(&b.bms_serial), "battery_serial": b.battery_serial.as_deref().map(|s| ctx.serial(s)),
                        "current": b.current, "gone": b.gone, "first_seen_t": out::t(b.first_seen), "last_seen_t": out::t(b.last_seen),
                        "last_confirmed_t": out::t_opt(b.current_at), "last_confirmed_t_ms": b.current_at, "serial_canonical": b.canonical, "alias_count": b.aliases })
                })
                .collect();
            let snap = latest.iter().find(|s| s.address == a).map(|s| json!({ "id": snapshot_ref(ctx, &inst.id, s.id), "t": out::t(s.at), "t_ms": s.at, "kind": catalog::known(Some(&s.kind), catalog::SNAPSHOT_KINDS) }));
            let log = store::last_log(&m.conn, &inst.id, a)?.map(|l| {
                json!({ "kind": catalog::known(Some(&l.kind), catalog::LOG_KINDS), "release": catalog::release(l.release.as_deref()), "result": catalog::known(l.result.as_deref(), catalog::LOG_RESULTS), "t": out::t(l.at) })
            });
            let assigned = types.iter().find(|t| t.0 == a);
            let cell_type = assigned.map(|t| cells::type_label(&t.1, &bundled, &user));
            let device = devices.now(a).map(|n| json!({ "device": super::context::device_ref(n), "label": sanitize::device_label(n) }));
            let place = json!({ "address": a, "boards": bs, "cell_type": cell_type, "parallel": assigned.map(|t| t.2), "device": device, "newest_parameter_snapshot": snap, "last_firmware_log": log });
            if !budget.take(&place) {
                return Err(Fail::new(Code::RangeTooLarge, 84));
            }
            places.push(place);
            m.deadline.check()?;
        }
        // the switch and thresholds as the app reads them; null when the stored text is beyond its bound
        let notifications = match store::notifications_text(&m.conn, &inst.id)? {
            Ok(t) => {
                let n = crate::stored::notifications(t.as_deref());
                json!({ "stored": t.is_some(), "enabled": n.enabled, "spread_mv": n.spread_mv, "lost_minutes": n.lost_minutes, "help_id": "topic.notifications" })
            }
            Err(()) => Value::Null,
        };
        // how a direct connection of it polls, and where its inverter is connected (words and numbers only)
        let selection = store::packs_text(&m.conn, &inst.id)?.ok().flatten().and_then(|t| crate::stored::pack_selection(&t)).map(|p| match p {
            crate::stored::PackSelection::Search => json!({ "mode": "search" }),
            crate::stored::PackSelection::Count(n) => json!({ "mode": "count", "n": n }),
            crate::stored::PackSelection::Address(a) => json!({ "mode": "address", "address": a }),
        });
        let inverter = store::wiring_text(&m.conn, &inst.id)?.ok().flatten().and_then(|t| crate::stored::inverter(&t));
        let connection = json!({ "pack_selection": selection, "inverter": inverter, "help_id": "topic.wiring" });
        // the master serial's time and board, and the last connect: no serial
        let master = store::master_serial(&m.conn, &inst.id, &boards)?.map(|(at, board, r)| json!({ "t": out::t(at), "t_ms": at, "board": board, "board_ref": r }));
        let last_connect = store::last_connect(&m.conn, &inst.id)?;
        let extra = json!({ "master_serial": master, "last_connect_t": out::t_opt(last_connect), "last_connect_t_ms": last_connect });
        (inst, places, json!({ "parameter_snapshots": c.snapshots, "firmware_logs": c.logs, "archive_records": c.records }), notifications, connection, extra)
    };
    let recording = match ctx.history() {
        Ok(h) => recording(&h, &inst.id)?,
        Err(f) if f.code == Code::NoRecording => Value::Null,
        Err(f) => return Err(f),
    };
    let mut value = json!({ "id": inst.id, "label": sanitize::installation_label(inst.n), "archived": inst.archived, "places": places, "counts": counts, "recording": recording,
        "notifications": notifications, "connection": connection, "snapshots": "independent" });
    if let (Value::Object(v), Value::Object(e)) = (&mut value, extra) {
        v.extend(e);
    }
    Ok(Out { value, insts: vec![inst.id], live: false })
}

pub fn parameter_snapshots(ctx: &Ctx, args: &Value) -> Res<Out> {
    let id = str_arg(args, "installation")?;
    let address = opt_pack(args, "address")?;
    let limit = opt_u64(args, "limit", 20, 100)? as usize;
    let m = ctx.maint()?;
    let inst = ctx.resolve(&m, id)?;
    let filter = filter_hash(args, &["address"]);
    let resume = Cursor::resume(super::cursor_arg(args)?, "parameter_snapshots", &inst.id, ctx.policy.scope_tag(), filter, 2..=2)?;
    let hwm = match &resume {
        Some(c) => c.hwm,
        None => store::counts(&m.conn, &inst.id)?.max_snapshot.unwrap_or(0),
    };
    let before = match &resume {
        Some(c) if c.key[1] >= 0 => (c.key[0], c.key[1]),
        Some(_) => return Err(Fail::arg("cursor")),
        None => (i64::MAX, i64::MAX),
    };
    let rows = store::snapshots(&m.conn, &inst.id, address, before, hwm, limit + 1)?;
    let boards = store::boards(&m.conn, &inst.id)?;
    // the block the app shows for each place carries the unconfirmed-switch flag
    let shown: Vec<(i64, bool)> = store::latest_per_place(&m.conn, &inst.id, &boards)?.into_iter().map(|(s, f)| (s.id, f)).collect();
    let mut items = vec![];
    let mut next = None;
    let mut budget = Budget::new(2304);
    for (i, s) in rows.iter().enumerate() {
        m.deadline.check()?;
        let attribution = store::attribution(&m.conn, &inst.id, s.address, s.bms_serial.as_deref(), &boards)?;
        let unconfirmed = shown.iter().find(|x| x.0 == s.id).map(|x| x.1);
        let item = json!({ "id": snapshot_ref(ctx, &inst.id, s.id), "address": s.address, "t": out::t(s.at), "t_ms": s.at, "kind": catalog::known(Some(&s.kind), catalog::SNAPSHOT_KINDS),
            "board": attribution.0, "board_ref": attribution.1, "switches_unconfirmed": unconfirmed,
            "read_under": read_under(store::snapshot_patch(&m.conn, &inst.id, s.id)?) });
        if i == limit || !budget.take(&item) {
            if i == 0 {
                return Err(Fail::new(Code::RangeTooLarge, 86));
            }
            next = Some(Cursor { tool: "parameter_snapshots".into(), inst: inst.id.clone(), scope: ctx.policy.scope_tag(), filter, key: vec![rows[i - 1].at, rows[i - 1].id], hwm }.encode());
            break;
        }
        items.push(item);
    }
    Ok(Out { value: json!({ "snapshots": items, "cursor": next }), insts: vec![inst.id], live: false })
}

/// One block decoded; `compare_to` another (both owners in scope).
pub fn parameter_snapshot(ctx: &Ctx, args: &Value) -> Res<Out> {
    let id = crate::mcp::ctx::opt_str(args, "id")?.ok_or(Fail::arg("id"))?;
    let inst_id = str_arg(args, "installation")?;
    let compare = crate::mcp::ctx::opt_str(args, "compare_to")?;
    let compare_inst = crate::mcp::ctx::opt_str(args, "compare_installation")?.unwrap_or(inst_id);
    let m = ctx.maint()?;
    // both owners first: an excluded one is refused before anything about its blocks is looked at
    let inst = ctx.resolve(&m, inst_id)?;
    let other_inst = compare.map(|_| ctx.resolve(&m, compare_inst)).transpose()?;
    let snap = referenced(ctx, &m.conn, &inst.id, id)?;
    let mut insts = vec![inst.id.clone()];
    let other = match (compare, &other_inst) {
        (Some(cid), Some(o)) => {
            insts.push(o.id.clone());
            Some(referenced(ctx, &m.conn, &o.id, cid)?)
        }
        _ => None,
    };
    // the rule on the requested block's own predecessors at its place
    let unconfirmed = store::unconfirmed(&m.conn, &inst.id, &snap)?;
    let under = read_under(store::snapshot_patch(&m.conn, &inst.id, snap.id)?);
    let other_under = match (&other, &other_inst) {
        (Some(o), Some(oi)) => read_under(store::snapshot_patch(&m.conn, &oi.id, o.id)?),
        _ => Value::Null,
    };
    // the last write at the block's place, apart from the unconfirmed-switch rule
    let boards = store::boards(&m.conn, &inst.id)?;
    let current = boards.iter().find(|b| b.address == snap.address && b.current);
    let last_write = store::last_write(&m.conn, &inst.id, snap.address, current, &|| m.deadline.check())?.map(|(w, prev)| {
        json!({ "id": snapshot_ref(ctx, &inst.id, w.id), "t": out::t(w.at), "t_ms": w.at,
            "previous": prev.map(|p| json!({ "id": snapshot_ref(ctx, &inst.id, p.id), "t": out::t(p.at), "t_ms": p.at })) })
    });
    drop(m);
    let p = openbms_proto::Parameters::parse(&snap.block).map_err(|_| Fail::new(Code::LayoutUnknown, 73))?;
    let q = match &other {
        Some(o) => Some(openbms_proto::Parameters::parse(&o.block).map_err(|_| Fail::new(Code::LayoutUnknown, 74))?),
        None => None,
    };
    let (view, before) = (crate::params_view::View::of(&p), q.as_ref().map(crate::params_view::View::of));
    let params = crate::params_view::parameters(&view, before.as_ref());
    let switches = crate::params_view::switches(&view, before.as_ref());
    let head = |s: &store::Snap, token: &str, under: &Value| json!({ "id": token, "address": s.address, "t": out::t(s.at), "t_ms": s.at, "kind": catalog::known(Some(&s.kind), catalog::SNAPSHOT_KINDS), "read_under": under });
    Ok(Out {
        value: json!({ "snapshot": head(&snap, id, &under), "compare_to": other.as_ref().zip(compare).map(|(s, token)| head(s, token, &other_under)), "switches_unconfirmed": unconfirmed,
            "last_write": last_write, "parameters": params, "switches": switches,
            "note": crate::params_view::NOTE }),
        insts,
        live: false,
    })
}

/// The patch a block was read under, as the app kept it with the read (`read_under`); Group0 bits 3..7 stay raw.
fn read_under(r: Option<store::ReadUnder>) -> Value {
    r.map_or(Value::Null, |r| {
        json!({ "source": r.source, "role": r.role, "release": r.release, "patch_version": format!("{}.{}", r.patch_version[0], r.patch_version[1]),
            "image_flags": r.image_flags, "read_caps": r.read_caps, "t": out::t_opt(r.at) })
    })
}

pub fn bms_history(ctx: &Ctx, args: &Value) -> Res<Out> {
    let id = str_arg(args, "installation")?;
    let pack = pack_arg(args, "pack")?;
    let limit = opt_u64(args, "limit", 100, 500)? as usize;
    let m = ctx.maint()?;
    let inst = ctx.resolve(&m, id)?;
    let filter = filter_hash(args, &["pack"]);
    let resume = Cursor::resume(super::cursor_arg(args)?, "bms_history", &inst.id, ctx.policy.scope_tag(), filter, 1..=1)?;
    let (count, newest, max_id) = store::archive_stats(&m.conn, &inst.id, pack)?;
    let hwm = resume.as_ref().map_or(max_id.unwrap_or(0), |c| c.hwm);
    let after = resume.as_ref().and_then(|c| c.key.first().copied()).unwrap_or(0);
    let rows = store::archive(&m.conn, &inst.id, pack, after, hwm, limit + 1)?;
    // each record's board by the String 2 checked for its read (the serial stays here)
    let boards = store::boards(&m.conn, &inst.id)?;
    let mut attributed = vec![];
    for (_, _, _, serial) in &rows {
        attributed.push(store::attribution(&m.conn, &inst.id, pack, serial.as_deref(), &boards)?);
    }
    drop(m);
    let mut budget = Budget::new(2048);
    let mut items = vec![];
    let mut next = None;
    let mut last = after;
    for (i, (rid, raw, read_at, _)) in rows.iter().enumerate() {
        let item = match openbms_proto::memory::record_from_raw(raw) {
            Ok(r) => {
                let t = &r.time;
                let valid = (2000..=2099).contains(&t.year) && (1..=12).contains(&t.month) && (1..=31).contains(&t.day) && t.hour < 24 && t.minute < 60 && t.second < 60;
                json!({ "read_t": out::t(*read_at),
                    "clock": { "y": t.year, "m": t.month, "d": t.day, "h": t.hour, "mi": t.minute, "s": t.second }, "clock_valid": valid,
                    "events": r.alarms.iter().map(|a| catalog::alarm_key(&a.id)).collect::<Vec<_>>(), "event_raw": r.events,
                    "board": attributed[i].0, "board_ref": attributed[i].1,
                    "system_status": r.system_status,
                    "current_a": out::f(Some(r.current), 2), "voltage_v": out::f(Some(r.pack_voltage), 3), "soc_pct": out::f(Some(r.soc), 1), "soh_pct": out::f(Some(r.soh), 1),
                    "remaining_ah": out::f(Some(r.remaining_capacity_ah), 2), "full_ah": out::f(Some(r.full_capacity_ah), 2), "rated_ah": out::f(Some(r.rated_capacity_ah), 2),
                    "cycles": r.cycles, "cells_v": r.cell_voltages.iter().map(|v| out::f(Some(*v), 3)).collect::<Vec<_>>(),
                    "temps_c": r.cell_temperatures.iter().map(|v| out::f(Some(*v), 1)).collect::<Vec<_>>(),
                    "ambient_c": out::f(Some(r.ambient_temperature), 1), "mosfet_c": out::f(Some(r.power_temperature), 1), "port_voltage_v": out::f(Some(r.port_voltage), 3) })
            }
            Err(_) => json!({ "read_t": out::t(*read_at), "undecodable": true, "board": attributed[i].0, "board_ref": attributed[i].1 }),
        };
        if i == limit || !budget.take(&item) {
            if items.is_empty() {
                return Err(Fail::new(Code::RangeTooLarge, 75));
            }
            next = Some(Cursor { tool: "bms_history".into(), inst: inst.id.clone(), scope: ctx.policy.scope_tag(), filter, key: vec![last], hwm }.encode());
            break;
        }
        last = *rid;
        items.push(item);
    }
    Ok(Out { value: json!({ "pack": pack, "count": count, "newest_read_t": out::t_opt(newest), "records": items, "cursor": next }), insts: vec![inst.id], live: false })
}

pub fn firmware_logs(ctx: &Ctx, args: &Value) -> Res<Out> {
    let id = str_arg(args, "installation")?;
    let limit = opt_u64(args, "limit", 20, 100)? as usize;
    let m = ctx.maint()?;
    let inst: Inst = ctx.resolve(&m, id)?;
    let resume = Cursor::resume(super::cursor_arg(args)?, "firmware_logs", &inst.id, ctx.policy.scope_tag(), 0, 2..=2)?;
    let hwm = match &resume {
        Some(c) => c.hwm,
        None => store::counts(&m.conn, &inst.id)?.max_log.unwrap_or(0),
    };
    let before = resume.as_ref().map_or((i64::MAX, i64::MAX), |c| (c.key[0], c.key[1]));
    let rows = store::logs(&m.conn, &inst.id, before, hwm, limit + 1)?;
    let mut items = vec![];
    let mut next = None;
    // an outcome makes an item large: the page also ends where the next one would not fit
    let mut budget = Budget::new(1024);
    for (i, l) in rows.iter().enumerate() {
        m.deadline.check()?;
        let item = if i < limit {
            let outcome = store::outcome(&m.conn, &inst.id, l)?;
            Some(json!({ "address": l.address, "t": out::t(l.at), "t_ms": l.at, "kind": catalog::known(Some(&l.kind), catalog::LOG_KINDS),
                "release": catalog::release(l.release.as_deref()), "result": catalog::known(l.result.as_deref(), catalog::LOG_RESULTS),
                "outcome": outcome.as_ref().map(super::context::outcome_json) }))
        } else {
            None
        };
        match item {
            Some(item) if budget.take(&item) => items.push(item),
            _ => {
                if i == 0 {
                    return Err(Fail::new(Code::RangeTooLarge, 149));
                }
                let p = &rows[i - 1];
                next = Some(Cursor { tool: "firmware_logs".into(), inst: inst.id.clone(), scope: ctx.policy.scope_tag(), filter: 0, key: vec![p.at, p.id], hwm }.encode());
                break;
            }
        }
    }
    Ok(Out { value: json!({ "logs": items, "cursor": next }), insts: vec![inst.id], live: false })
}
