//! Stored context of an installation beyond the recording: the resistance diagnosis, the devices' revisions and
//! assignments, notification settings, the connection's pack selection and wiring, post-flash outcomes. Each is parsed
//! strictly (`stored.rs`): numbers and fixed words, never a name or note.

use super::Out;
use crate::error::{Code, Fail, Res};
use crate::mcp::ctx::{opt_pack, opt_u64, str_arg, Ctx};
use crate::mcp::cursor::{filter_hash, Cursor};
use crate::mcp::out::{self, Budget};
use crate::stored::{self, DiagRefs};
use serde_json::{json, Value};

/// The revision of a stored JSON setting: a cursor over it holds this, and a page after the setting changed answers
/// `data_changed` (its positions no longer name the same entries).
fn revision(text: Option<&str>) -> i64 {
    crate::policy::fnv(text.unwrap_or("").as_bytes()) as i64
}

fn mv(v: Option<f64>) -> Value {
    out::mv_f(v.map(|x| x * 1000.0))
}

fn refs_json(r: &DiagRefs) -> Value {
    json!({ "bus_v": out::f(r.bus_v, 3), "per_pair": r.per_pair.iter().map(|(plus, v)| json!({ "plus": plus, "v": out::f(Some(*v), 3) })).collect::<Vec<_>>() })
}

/// The saved resistance diagnosis: the zero offsets (first page) and the measurements newest first, paged by (time,
/// position in the stored list) under the revision of the setting.
pub fn diagnosis_history(ctx: &Ctx, args: &Value) -> Res<Out> {
    let id = str_arg(args, "installation")?;
    let pack = opt_pack(args, "pack")?;
    let limit = opt_u64(args, "limit", 20, 30)? as usize;
    let m = ctx.maint()?;
    let inst = ctx.resolve(&m, id)?;
    let filter = filter_hash(args, &["pack"]);
    let resume = Cursor::resume(super::cursor_arg(args)?, "diagnosis_history", &inst.id, ctx.policy.scope_tag(), filter, 3..=3)?;
    let text = crate::store::diagnosis(&m.conn, &inst.id)?;
    drop(m);
    let rev = revision(text.as_deref());
    if resume.as_ref().is_some_and(|c| c.key[2] != rev) {
        return Err(Fail::new(Code::DataChanged, 143));
    }
    let d = text.as_deref().and_then(|t| serde_json::from_str::<Value>(t).ok()).map(|v| stored::diagnosis(&v)).unwrap_or_default();
    let wanted = |p: u8| pack.is_none_or(|x| x == p);
    let zero = match (&resume, text.is_some()) {
        (None, true) => json!({
            "t": out::t_opt(d.zero_at), "t_ms": d.zero_at, "refs": d.zero_refs.as_ref().map(refs_json),
            "offsets": d.offsets.iter().filter(|o| wanted(o.pack)).map(|o| {
                let at = o.at.or(d.zero_at);
                json!({ "pack": o.pack, "inner_mv": mv(o.inner_v), "outer_bus_mv": mv(o.bus_v), "outer_switch_mv": mv(o.switch_v), "t": out::t_opt(at), "t_ms": at, "own_time": o.at.is_some() })
            }).collect::<Vec<_>>(),
        }),
        _ => Value::Null,
    };
    // after the last (time, position) returned; positions are unique, times may tie
    let after = resume.as_ref().map(|c| (c.key[0], c.key[1]));
    let mut items = vec![];
    let mut next = None;
    let mut budget = Budget::new(4096 + out::cost(&zero).0);
    let todo: Vec<&stored::DiagSnapshot> = d.snapshots.iter().filter(|s| s.rows.iter().any(|r| wanted(r.pack))).filter(|s| after.is_none_or(|(_, p)| s.position as i64 > p)).collect();
    for (i, s) in todo.iter().enumerate() {
        ctx.deadline.check()?;
        let rows: Vec<Value> = s.rows.iter().filter(|r| wanted(r.pack)).map(|r| {
            json!({ "pack": r.pack, "current_a": out::f(r.current_a, 2), "inner_mohm": out::f(r.inner_mohm, 2), "outer_mohm": out::f(r.outer_mohm, 2),
                "resolution_mohm": out::f(r.current_a.and_then(stored::resolution_mohm), 2),
                "below_min_current": r.current_a.is_none_or(|i| i.abs() < stored::MIN_CURRENT_A) })
        }).collect();
        let item = json!({ "t": out::t(s.at), "t_ms": s.at, "point": s.point, "refs": refs_json(&s.refs), "rows": rows });
        if i == limit || !budget.take(&item) {
            if i == 0 {
                return Err(Fail::new(Code::RangeTooLarge, 144));
            }
            let p = todo[i - 1];
            next = Some(Cursor { tool: "diagnosis_history".into(), inst: inst.id.clone(), scope: ctx.policy.scope_tag(), filter, key: vec![p.at, p.position as i64, rev], hwm: 0 }.encode());
            break;
        }
        items.push(item);
    }
    Ok(Out::of(json!({ "zero": zero, "snapshots": items, "cursor": next, "min_current_a": stored::MIN_CURRENT_A, "help_id": "topic.diagnosis" }), vec![inst.id]))
}

/// The device of number `n` as it leaves the process.
pub fn device_ref(n: usize) -> Value {
    json!(format!("d{n}"))
}

/// The devices' settings revisions and the packs' assignments in time (`devices.data`), paged over one list
/// (revisions, then assignments) under the revision of the setting; the devices and their end on the first page.
pub fn device_history(ctx: &Ctx, args: &Value) -> Res<Out> {
    let id = str_arg(args, "installation")?;
    let limit = opt_u64(args, "limit", 50, 100)? as usize;
    let m = ctx.maint()?;
    let inst = ctx.resolve(&m, id)?;
    let resume = Cursor::resume(super::cursor_arg(args)?, "device_history", &inst.id, ctx.policy.scope_tag(), 0, 2..=2)?;
    let text = crate::store::devices_text(&m.conn, &inst.id)?;
    drop(m);
    let rev = revision(text.as_deref());
    if resume.as_ref().is_some_and(|c| c.key[1] != rev) {
        return Err(Fail::new(Code::DataChanged, 145));
    }
    let h = text.as_deref().and_then(|t| serde_json::from_str::<Value>(t).ok()).map(|v| stored::devices(&v)).unwrap_or_default();
    // one list under one budget and cursor: the definitions, their revisions, the assignments
    let entries = h.devices.iter().enumerate().map(|(i, end)| {
        ("device", json!({ "device": device_ref(i + 1), "label": crate::sanitize::device_label(i + 1), "deleted_t": out::t_opt(*end), "deleted_t_ms": end }))
    }).chain(h.revisions.iter().map(|r| {
        ("revision", json!({ "device": device_ref(r.device), "from_t": out::t(r.from), "from_t_ms": r.from, "to_t": out::t_opt(r.to), "to_t_ms": r.to,
            "start_mv": out::mv_f(r.start_mv), "stop_mv": out::mv_f(r.stop_mv), "stop_cell_mv": out::mv_f(r.stop_cell_mv), "trigger_mv": out::mv_f(Some(r.trigger_mv)),
            "max_a": out::f(r.max_a, 2), "condition": r.condition }))
    })).chain(h.assignments.iter().map(|a| {
        ("assignment", json!({ "pack": a.pack, "from_t": out::t(a.from), "from_t_ms": a.from, "to_t": out::t_opt(a.to), "to_t_ms": a.to, "device": a.device.map(device_ref) }))
    }));
    let start = resume.as_ref().map_or(0, |c| c.key[0].max(0) as usize);
    let (mut devices, mut revisions, mut assignments, mut next) = (vec![], vec![], vec![], None);
    let mut budget = Budget::new(2048);
    for (i, (kind, item)) in entries.enumerate().skip(start) {
        ctx.deadline.check()?;
        if i - start == limit || !budget.take(&item) {
            if i == start {
                return Err(Fail::new(Code::RangeTooLarge, 146));
            }
            next = Some(Cursor { tool: "device_history".into(), inst: inst.id.clone(), scope: ctx.policy.scope_tag(), filter: 0, key: vec![i as i64, rev], hwm: 0 }.encode());
            break;
        }
        match kind {
            "device" => devices.push(item),
            "revision" => revisions.push(item),
            _ => assignments.push(item),
        }
    }
    Ok(Out::of(json!({ "devices": devices, "revisions": revisions, "assignments": assignments, "cursor": next, "help_id": "topic.balancers" }), vec![inst.id]))
}

fn check_json(c: &crate::store::OutcomeCheck) -> Value {
    json!({ "verdict": c.verdict, "changed_parameters": c.params, "changed_switches": c.switches.as_ref().map(|s| s.iter().map(|(g, b, a)| json!({ "group": g, "before": b, "after": a })).collect::<Vec<_>>()),
        "charge_differs": c.charge })
}

/// One kept outcome as it leaves the process (`firmware_logs` items and `post_flash_check`).
pub fn outcome_json(o: &crate::store::Outcome) -> Value {
    let mut v = check_json(&o.check);
    // the last re-read apart from what the re-reads settled, each kept result with its own time
    let recheck = o.recheck_at.map(|at| {
        let mut comparison = check_json(&o.recheck);
        comparison["t"] = out::t_opt(o.recheck_verdict_at);
        comparison["t_ms"] = json!(o.recheck_verdict_at);
        json!({ "last_read_t": out::t(at), "last_read_t_ms": at, "comparison": o.recheck.verdict.map(|_| comparison),
            "identity": o.recheck.identity.map(|i| json!({ "value": i, "t": out::t_opt(o.recheck_identity_at), "t_ms": o.recheck_identity_at })) })
    });
    let extra = json!({
        "erase_stage_reached": o.erase_sent, "flash_ok": o.transfer_ok, "stage": o.stage, "bootloader_pending": o.pending, "identity": o.identity, "board": o.board,
        "soc_delta_pct": o.soc_delta.map(|d| d as f64 / 10.0), "full_delta_ah": out::ah_10mah(o.full_delta), "cycles_delta": o.cycles_delta, "proof": o.proof,
        "series": o.run.map(|run| json!({ "run": run, "stopped_here": o.run_stop })), "recheck": recheck,
    });
    if let (Value::Object(v), Value::Object(e)) = (&mut v, extra) {
        v.extend(e);
    }
    v
}

/// The latest log of each place (≤ 16) with what came of it: kept only for installation-bound flashes since step 17,
/// so `outcome: null` is unknown, never a success. An open bootloader record of the place is named apart.
pub fn post_flash_check(ctx: &Ctx, args: &Value) -> Res<Out> {
    let id = str_arg(args, "installation")?;
    let m = ctx.maint()?;
    let inst = ctx.resolve(&m, id)?;
    let pending: Vec<u8> = crate::store::pending(&m.conn, &inst.id)?.into_iter().map(|p| p.pack).collect();
    let mut places = vec![];
    for l in crate::store::latest_logs(&m.conn, &inst.id)? {
        m.deadline.check()?;
        let outcome = crate::store::outcome(&m.conn, &inst.id, &l)?;
        let address = l.address.unwrap_or_default();
        places.push(json!({
            "address": address,
            "log": { "t": out::t(l.at), "t_ms": l.at, "kind": crate::catalog::known(Some(&l.kind), crate::catalog::LOG_KINDS), "release": crate::catalog::release(l.release.as_deref()),
                "result": crate::catalog::known(l.result.as_deref(), crate::catalog::LOG_RESULTS) },
            "outcome": outcome.as_ref().map(outcome_json),
            "bootloader_pending_now": pending.contains(&address),
        }));
    }
    Ok(Out::of(json!({ "places": places, "help_id": "topic.firmware" }), vec![inst.id]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{DataRoot, Deadline};
    use crate::error::Code;
    use crate::policy::Policy;
    use rusqlite::Connection;
    use std::time::Duration;

    pub(crate) const POLICY: &str = "{\"version\":1,\"enabled\":true,\"scope\":\"all\",\"full_serials\":false,\"sql\":true}";

    pub(crate) fn ctx(dir: &std::path::Path) -> Ctx {
        Ctx {
            root: DataRoot::at(dir),
            policy: Policy { enabled: true, sql: true, ..Policy::default() },
            deadline: Deadline::after(Duration::from_secs(10)),
            shown: Default::default(),
            live: None,
            interrupts: Default::default(),
            overran: Default::default(),
        }
    }

    pub(crate) fn fixture(name: &str) -> (std::path::PathBuf, Connection) {
        let dir = crate::fixture::temp_dir(name);
        crate::fixture::rich(&dir, POLICY);
        let m = Connection::open(dir.join("maintenance.sqlite")).unwrap();
        (dir, m)
    }

    fn set_diag(m: &Connection, v: &Value) {
        m.execute("UPDATE diagnosis SET data = ?1 WHERE installation = 'inst-a'", [v.to_string()]).unwrap();
    }

    fn sample() -> Value {
        json!({
            "offsets": { "0": { "inner": 0.01, "outer": 0.02 }, "1": { "inner": -0.01, "outer": { "bus": 0.03, "switch": 0.04 }, "at": 1000 } },
            "zeroAt": 2000, "zeroRefs": { "bus": 53.2, "perPair": { "0": 53.1 } }, "note": "Private diagnosis text",
            "snapshots": [
                { "at": 5000, "point": "bus", "refs": { "bus": 53.2, "perPair": {} }, "rows": { "0": { "current": 10, "outer": 1.5, "inner": 2.5 }, "1": { "current": -4, "inner": 3.0 } } },
                { "at": 5000, "point": "switch", "refs": { "perPair": { "0": 53.0 } }, "rows": { "0": { "current": 20, "inner": 1.0 } }, "name": "Private Name" },
                { "at": 4500, "refs": {} },
                { "at": 3000, "point": "bus", "refs": { "bus": 52 }, "rows": { "1": { "current": 2 } } },
            ],
        })
    }

    #[test]
    fn diagnosis_offsets_in_millivolts_with_legacy_outer_and_their_times() {
        let (dir, m) = fixture("ctx-diag-offsets");
        set_diag(&m, &sample());
        let v = diagnosis_history(&ctx(&dir), &json!({ "installation": "inst-a" })).unwrap().value;
        let o = &v["zero"]["offsets"];
        assert_eq!((o[0]["pack"].as_u64(), o[0]["inner_mv"].as_i64(), o[0]["outer_bus_mv"].as_i64(), o[0]["outer_switch_mv"].is_null()), (Some(0), Some(10), Some(20), true), "a legacy number is the busbar's");
        assert_eq!(o[0]["t_ms"], 2000, "an offset without its own time is the zeroing's");
        assert_eq!((o[1]["inner_mv"].as_i64(), o[1]["outer_switch_mv"].as_i64(), o[1]["t_ms"].as_i64()), (Some(-10), Some(40), Some(1000)));
        assert_eq!(v["zero"]["refs"]["bus_v"], 53.2);
        assert_eq!(v["zero"]["refs"]["per_pair"], json!([{ "plus": 0, "v": 53.1 }]));
        let s = v["snapshots"].as_array().unwrap();
        assert_eq!(s.len(), 3, "the snapshot without a reference point is left out");
        let r = &s[0]["rows"];
        assert_eq!((r[0]["current_a"].as_f64(), r[0]["outer_mohm"].as_f64(), r[0]["inner_mohm"].as_f64(), r[0]["resolution_mohm"].as_f64()), (Some(10.0), Some(1.5), Some(2.5), Some(2.0)));
        assert_eq!((r[1]["inner_mohm"].as_f64(), r[1]["outer_mohm"].is_null(), r[1]["resolution_mohm"].as_f64()), (Some(3.0), true, Some(5.0)), "inner without outer stays");
        assert_eq!(s[2]["rows"][0]["below_min_current"], true);
        assert_eq!(v["help_id"], "topic.diagnosis");
        // one pack only
        let v = diagnosis_history(&ctx(&dir), &json!({ "installation": "inst-a", "pack": 1 })).unwrap().value;
        assert_eq!((v["zero"]["offsets"].as_array().unwrap().len(), v["snapshots"].as_array().unwrap().len()), (1, 2));
        let text = v.to_string();
        assert!(!text.contains("Private"), "{text}");
    }

    #[test]
    fn diagnosis_pages_keep_ties_apart_and_refuse_a_change_between_pages() {
        let (dir, m) = fixture("ctx-diag-pages");
        set_diag(&m, &sample());
        let c = ctx(&dir);
        let mut args = json!({ "installation": "inst-a", "limit": 1 });
        let mut seen = vec![];
        loop {
            let v = diagnosis_history(&c, &args).unwrap().value;
            seen.extend(v["snapshots"].as_array().unwrap().iter().map(|s| (s["t_ms"].as_i64().unwrap(), s["point"].as_str().unwrap().to_string())));
            match v["cursor"].as_str() {
                Some(cur) => args["cursor"] = json!(cur),
                None => break,
            }
        }
        assert_eq!(seen, vec![(5000, "bus".into()), (5000, "switch".into()), (3000, "bus".into())], "two at the same time, neither lost nor repeated");
        // the stored data changes between pages: start again
        let first = diagnosis_history(&c, &json!({ "installation": "inst-a", "limit": 1 })).unwrap().value;
        let mut changed = sample();
        changed["snapshots"].as_array_mut().unwrap().insert(0, json!({ "at": 6000, "point": "bus", "refs": {}, "rows": {} }));
        set_diag(&m, &changed);
        let err = diagnosis_history(&c, &json!({ "installation": "inst-a", "limit": 1, "cursor": first["cursor"] })).err().unwrap();
        assert_eq!(err.code, Code::DataChanged);
        // a cursor of another filter is refused
        set_diag(&m, &sample());
        let first = diagnosis_history(&c, &json!({ "installation": "inst-a", "limit": 1 })).unwrap().value;
        assert_eq!(diagnosis_history(&c, &json!({ "installation": "inst-a", "pack": 1, "cursor": first["cursor"] })).err().unwrap().code, Code::InvalidArgument);
    }

    #[test]
    fn diagnosis_beyond_its_bound_or_malformed_or_missing() {
        let (dir, m) = fixture("ctx-diag-bound");
        // the rich fixture's private notes and names stay inside
        let v = diagnosis_history(&ctx(&dir), &json!({ "installation": "inst-a" })).unwrap().value;
        assert_eq!((v["snapshots"].as_array().unwrap().len(), v.to_string().contains("Private")), (1, false));
        m.execute("UPDATE diagnosis SET data = '{' WHERE installation = 'inst-a'", []).unwrap();
        assert_eq!(diagnosis_history(&ctx(&dir), &json!({ "installation": "inst-a" })).unwrap().value["snapshots"], json!([]));
        m.execute("UPDATE diagnosis SET data = '{\"x\":\"' || replace(hex(zeroblob(?1)), '00', 'x') || '\"}' WHERE installation = 'inst-a'", [crate::store::MAX_DIAGNOSIS]).unwrap();
        assert_eq!(diagnosis_history(&ctx(&dir), &json!({ "installation": "inst-a" })).err().unwrap().code, Code::RangeTooLarge);
        // none stored, and another installation out of scope
        let v = diagnosis_history(&ctx(&dir), &json!({ "installation": "inst-b" })).unwrap().value;
        assert_eq!((v["zero"].is_null(), v["snapshots"].as_array().unwrap().len()), (true, 0));
        let mut c = ctx(&dir);
        c.policy.scope = crate::policy::Scope::Only { installations: ["inst-b".to_string()].into() };
        assert_eq!(diagnosis_history(&c, &json!({ "installation": "inst-a" })).err().unwrap().code, Code::UnknownInstallation);
    }

    /// Thirty stored measurements of sixteen packs (the most the app keeps) page within the caps.
    #[test]
    fn the_worst_diagnosis_fits() {
        let (dir, m) = fixture("ctx-diag-worst");
        let rows: serde_json::Map<String, Value> = (0..16).map(|a| (a.to_string(), json!({ "current": -123.456789, "outer": 12.3456789, "inner": 23.456789 }))).collect();
        let per_pair: serde_json::Map<String, Value> = (0..16).map(|a| (a.to_string(), json!(53.123456))).collect();
        let snaps: Vec<Value> = (0..30).map(|i| json!({ "at": 1_700_000_000_000i64 + i, "point": "switch", "refs": { "bus": 53.1, "perPair": per_pair }, "rows": rows })).collect();
        let offsets: serde_json::Map<String, Value> = (0..16).map(|a| (a.to_string(), json!({ "inner": 0.0123, "outer": { "bus": 0.01, "switch": 0.02 }, "at": 5 }))).collect();
        set_diag(&m, &json!({ "offsets": offsets, "zeroAt": 1, "zeroRefs": { "bus": 53.0, "perPair": per_pair }, "snapshots": snaps }));
        let v = diagnosis_history(&ctx(&dir), &json!({ "installation": "inst-a", "limit": 30 })).unwrap().value;
        assert_eq!(v["snapshots"].as_array().unwrap().len(), 30);
        crate::mcp::size::assert_fits("diagnosis_history", &v);
    }

    fn set_devices(m: &Connection, v: &Value) {
        m.execute("UPDATE devices SET data = ?1 WHERE installation = 'inst-a'", [v.to_string()]).unwrap();
    }

    fn devices() -> Value {
        json!({
            "defs": [
                { "id": "private-device-id", "name": "Private Device Name", "kind": "active-balancer", "profile": null, "to": null, "revs": [
                    { "from": 100, "start_mv": 3400, "stop_cell_mv": 3380, "trigger_mv": 10, "stop_mv": 4, "when": "charging", "max_a": 4.5 },
                    { "from": 300, "trigger_mv": 8, "when": "Private when" },
                    // the same time as the one before: the later one counts (`last` in devices.ts)
                    { "from": 300, "trigger_mv": 6, "when": "not-discharging" },
                    { "from": 200, "trigger_mv": 9 } ] },
                { "id": "private-gone", "name": "Private Device Two", "kind": "active-balancer", "to": 500, "revs": [ { "from": 150, "trigger_mv": 5 }, { "from": 600, "trigger_mv": 7 } ] },
            ],
            "assign": {
                "1": [ { "from": 100, "device": "private-device-id" }, { "from": 400, "device": null }, { "from": 450, "device": "private-device-id" } ],
                "2": [ { "from": 160, "device": "private-gone" } ],
                "3": [ { "from": 170, "device": "unknown-id" } ],
                "x": [ { "from": 1, "device": "private-device-id" } ],
            },
        })
    }

    #[test]
    fn devices_have_revisions_in_time_and_assignments_with_their_gaps_and_no_names() {
        let (dir, m) = fixture("ctx-devices");
        set_devices(&m, &devices());
        let v = device_history(&ctx(&dir), &json!({ "installation": "inst-a" })).unwrap().value;
        let text = v.to_string();
        assert!(!text.contains("Private") && !text.contains("private"), "{text}");
        let devs: Vec<Value> = v["devices"].as_array().unwrap().iter().map(|d| json!([d["device"], d["label"], d["deleted_t_ms"]])).collect();
        assert_eq!(devs, vec![json!(["d1", "Device 1", null]), json!(["d2", "Device 2", 500])]);
        let revs: Vec<(String, i64, Value, i64)> = v["revisions"].as_array().unwrap().iter().map(|r| (r["device"].as_str().unwrap().into(), r["from_t_ms"].as_i64().unwrap(), r["to_t_ms"].clone(), r["trigger_mv"].as_i64().unwrap())).collect();
        assert_eq!(revs, vec![
            ("d1".into(), 100, json!(200), 10), ("d1".into(), 200, json!(300), 9), ("d1".into(), 300, Value::Null, 6),
            // a deleted device's revisions end with it; one after its end never applied
            ("d2".into(), 150, json!(500), 5),
        ]);
        let r0 = &v["revisions"][0];
        assert_eq!((r0["start_mv"].as_i64(), r0["stop_cell_mv"].as_i64(), r0["stop_mv"].as_i64(), r0["max_a"].as_f64(), r0["condition"].as_str()), (Some(3400), Some(3380), Some(4), Some(4.5), Some("charging")));
        assert_eq!((v["revisions"][1]["condition"].as_str(), v["revisions"][1]["max_a"].is_null()), (Some("always"), true));
        let a: Vec<(i64, i64, Value, Value)> = v["assignments"].as_array().unwrap().iter().map(|x| (x["pack"].as_i64().unwrap(), x["from_t_ms"].as_i64().unwrap(), x["to_t_ms"].clone(), x["device"].clone())).collect();
        assert_eq!(a, vec![
            (1, 100, json!(400), json!("d1")), (1, 400, json!(450), Value::Null), (1, 450, Value::Null, json!("d1")),
            // the deleted device's assignment ends with it, unassigned after
            (2, 160, json!(500), json!("d2")), (2, 500, Value::Null, Value::Null),
            (3, 170, Value::Null, Value::Null),
        ]);
        assert_eq!(v["help_id"], "topic.balancers");
        // the overview names the device assigned now
        let o = super::super::inst::installation_overview(&ctx(&dir), &json!({ "installation": "inst-a" })).unwrap().value;
        let dev: Vec<(u64, Value)> = o["places"].as_array().unwrap().iter().map(|p| (p["address"].as_u64().unwrap(), p["device"].clone())).collect();
        assert_eq!(dev[1], (1, json!({ "device": "d1", "label": "Device 1" })));
        assert_eq!(dev[2], (2, Value::Null), "a deleted device is no device now");
    }

    #[test]
    fn device_pages_end_when_the_setting_changes() {
        let (dir, m) = fixture("ctx-devices-pages");
        set_devices(&m, &devices());
        let c = ctx(&dir);
        let mut args = json!({ "installation": "inst-a", "limit": 2 });
        let (mut n, mut pages) = (0, 0);
        loop {
            let v = device_history(&c, &args).unwrap().value;
            n += v["devices"].as_array().unwrap().len() + v["revisions"].as_array().unwrap().len() + v["assignments"].as_array().unwrap().len();
            pages += 1;
            match v["cursor"].as_str() {
                Some(cur) => args["cursor"] = json!(cur),
                None => break,
            }
        }
        assert_eq!((n, pages), (12, 6), "two devices, four revisions, six assignments");
        let first = device_history(&c, &json!({ "installation": "inst-a", "limit": 2 })).unwrap().value;
        let mut d = devices();
        d["defs"][0]["revs"].as_array_mut().unwrap().push(json!({ "from": 900, "trigger_mv": 3 }));
        set_devices(&m, &d);
        assert_eq!(device_history(&c, &json!({ "installation": "inst-a", "limit": 2, "cursor": first["cursor"] })).err().unwrap().code, Code::DataChanged);
    }

    fn add_outcome(m: &Connection, log: i64, inst: &str, address: u8, log_at: i64, params: &str, switches: &str) {
        m.execute(
            "INSERT OR REPLACE INTO flash_outcome(log, installation, address, log_at, attempt, run, run_stop, erase_sent, transfer_ok, stage, pending, identity, board, verdict, params, switches,
               charge, soc_delta, full_delta, cycles_delta, proof, recheck_at, recheck_verdict, recheck_verdict_at, recheck_identity, recheck_identity_at, recheck_params, recheck_switches, recheck_charge)
             VALUES (?1, ?2, ?3, ?4, 3, 11, 'unclean', 1, 1, NULL, 0, 'match', 'same', 'differs', ?5, ?6, 1, -523, -50, 0, 'stored', ?4 + 5, 'same', ?4 + 4, 'match', ?4 + 3, '[]', '[]', 0)",
            rusqlite::params![log, inst, address, log_at, params, switches],
        )
        .unwrap();
    }

    fn log_of(m: &Connection, address: u8) -> (i64, i64) {
        m.query_row("SELECT id, at FROM logs WHERE installation = 'inst-a' AND address = ?1 ORDER BY at DESC, id DESC LIMIT 1", [address], |r| Ok((r.get(0)?, r.get(1)?))).unwrap()
    }

    #[test]
    fn the_post_flash_check_is_the_latest_log_per_place_with_its_outcome() {
        let (dir, m) = fixture("ctx-post-flash");
        let (l0, at0) = log_of(&m, 0);
        add_outcome(&m, l0, "inst-a", 0, at0, "[10,86]", "[{\"group\":0,\"before\":24,\"after\":56}]");
        let (l1, at1) = log_of(&m, 1);
        add_outcome(&m, l1, "inst-a", 1, at1, "[10]", "[]");
        // a later attempt at place 1 without an outcome: its outcome is unknown, never the earlier one's
        m.execute("INSERT INTO logs(installation, address, at, kind, result, file, release) VALUES ('inst-a', 1, ?1, 'flash', 'failed', 'later.log', '16.06.13')", [at1 + 10]).unwrap();
        let v = post_flash_check(&ctx(&dir), &json!({ "installation": "inst-a" })).unwrap().value;
        let p = v["places"].as_array().unwrap();
        assert_eq!(p.iter().map(|x| x["address"].as_u64().unwrap()).collect::<Vec<_>>(), vec![0, 1]);
        let o = &p[0]["outcome"];
        // the flash's own signals by what they are: the erase stage reached, the whole flash returned success
        assert_eq!((o["erase_stage_reached"].as_bool(), o["flash_ok"].as_bool(), o["identity"].as_str(), o["board"].as_str(), o["verdict"].as_str()), (Some(true), Some(true), Some("match"), Some("same"), Some("differs")));
        assert!(o.get("erase_sent").is_none() && o.get("transfer_ok").is_none());
        assert_eq!((o["changed_parameters"].clone(), o["changed_switches"].clone()), (json!([10, 86]), json!([{ "group": 0, "before": 24, "after": 56 }])));
        assert_eq!((o["soc_delta_pct"].as_f64(), o["full_delta_ah"].as_f64(), o["cycles_delta"].as_i64(), o["proof"].as_str()), (Some(-52.3), Some(-0.5), Some(0), Some("stored")));
        assert_eq!((o["series"]["run"].as_u64(), o["series"]["stopped_here"].as_str()), (Some(11), Some("unclean")));
        // each kept result with its own time, the last read apart
        let r = &o["recheck"];
        assert_eq!((r["comparison"]["verdict"].as_str(), r["comparison"]["t_ms"].as_i64(), r["identity"]["value"].as_str(), r["identity"]["t_ms"].as_i64(), r["last_read_t_ms"].as_i64()),
            (Some("same"), Some(at0 + 4), Some("match"), Some(at0 + 3), Some(at0 + 5)));
        assert_eq!((p[1]["log"]["result"].as_str(), p[1]["outcome"].is_null()), (Some("failed"), true));
        // firmware_logs carries the outcome where there is one
        let logs = super::super::inst::firmware_logs(&ctx(&dir), &json!({ "installation": "inst-a" })).unwrap().value;
        let with: Vec<(u64, bool)> = logs["logs"].as_array().unwrap().iter().map(|l| (l["address"].as_u64().unwrap(), l["outcome"].is_object())).collect();
        assert_eq!(with, vec![(1, false), (1, true), (0, true)]);
    }

    #[test]
    fn an_outcome_of_another_installation_or_malformed_arrays_never_pass() {
        let (dir, m) = fixture("ctx-post-flash-other");
        let (l0, at0) = log_of(&m, 0);
        // the row names another installation (or another time): not this log's
        m.execute("DELETE FROM flash_outcome", []).unwrap();
        add_outcome(&m, l0, "inst-b", 0, at0, "[1]", "[]");
        let v = post_flash_check(&ctx(&dir), &json!({ "installation": "inst-a" })).unwrap().value;
        assert!(v["places"][0]["outcome"].is_null());
        m.execute("DELETE FROM flash_outcome", []).unwrap();
        add_outcome(&m, l0, "inst-a", 0, at0 + 1, "[1]", "[]");
        assert!(post_flash_check(&ctx(&dir), &json!({ "installation": "inst-a" })).unwrap().value["places"][0]["outcome"].is_null());
        m.execute("DELETE FROM flash_outcome", []).unwrap();
        add_outcome(&m, l0, "inst-a", 0, at0, "[1, 99, \"Private Name\"]", "[{\"group\":9,\"before\":1,\"after\":2}]");
        m.execute("UPDATE flash_outcome SET identity = 'Private Name', stage = 'Private stage'", []).unwrap();
        let o = post_flash_check(&ctx(&dir), &json!({ "installation": "inst-a" })).unwrap().value["places"][0]["outcome"].clone();
        assert_eq!((o["changed_parameters"].clone(), o["changed_switches"].clone(), o["identity"].as_str(), o["stage"].as_str()), (Value::Null, Value::Null, Some("unknown"), Some("unknown")));
        assert!(!o.to_string().contains("Private"));
        let mut c = ctx(&dir);
        c.policy.scope = crate::policy::Scope::Only { installations: ["inst-b".to_string()].into() };
        assert_eq!(post_flash_check(&c, &json!({ "installation": "inst-a" })).err().unwrap().code, Code::UnknownInstallation);
    }

    /// A hundred logs, each with the largest outcome (87 parameters, 8 switch bytes, a recheck of the same): a page of
    /// firmware_logs stops within the caps and continues; the post-flash check of 16 such places fits.
    #[test]
    fn the_worst_outcomes_fit() {
        let (dir, m) = fixture("ctx-outcome-worst");
        let params = json!((0..87).collect::<Vec<_>>()).to_string();
        let switches = json!((0..8).map(|g| json!({ "group": g, "before": 255, "after": 254 })).collect::<Vec<_>>()).to_string();
        m.execute_batch("DELETE FROM logs; DELETE FROM flash_outcome;").unwrap();
        for i in 0..100i64 {
            m.execute("INSERT INTO logs(installation, address, at, kind, result, file, release) VALUES ('inst-a', ?1, ?2, 'flash', 'differs', ?3, 'EMU1101-EXT Full 1.6.8')", rusqlite::params![i % 16, 1_700_000_000_000i64 + i, format!("w{i}.log")]).unwrap();
            let id = m.last_insert_rowid();
            add_outcome(&m, id, "inst-a", (i % 16) as u8, 1_700_000_000_000i64 + i, &params, &switches);
            m.execute("UPDATE flash_outcome SET recheck_params = params, recheck_switches = switches, recheck_verdict = 'differs' WHERE log = ?1", [id]).unwrap();
        }
        let c = ctx(&dir);
        let mut args = json!({ "installation": "inst-a", "limit": 100 });
        let mut n = 0;
        loop {
            let v = super::super::inst::firmware_logs(&c, &args).unwrap().value;
            crate::mcp::size::assert_fits("firmware_logs", &v);
            n += v["logs"].as_array().unwrap().len();
            match v["cursor"].as_str() {
                Some(cur) => args["cursor"] = json!(cur),
                None => break,
            }
        }
        assert_eq!(n, 100);
        let v = post_flash_check(&c, &json!({ "installation": "inst-a" })).unwrap().value;
        assert_eq!(v["places"].as_array().unwrap().len(), 16);
        assert_eq!(v["places"][0]["outcome"]["recheck"]["comparison"]["changed_parameters"].as_array().unwrap().len(), 87);
        crate::mcp::size::assert_fits("post_flash_check", &v);
    }

    /// The overview gives the notification settings as numbers only, read like the app (≤ 4 KiB, else none).
    #[test]
    fn the_overview_gives_the_notification_settings_as_numbers() {
        let (dir, m) = fixture("ctx-notify");
        let o = |dir: &std::path::Path| super::super::inst::installation_overview(&ctx(dir), &json!({ "installation": "inst-a" })).unwrap().value["notifications"].clone();
        assert_eq!(o(&dir), json!({ "stored": true, "enabled": false, "spread_mv": 50, "lost_minutes": 5, "help_id": "topic.notifications" }), "a stored text without the switch is off");
        m.execute("UPDATE notifications SET data = '{\"enabled\":true,\"spread_mv\":30,\"lost_minutes\":2,\"note\":\"Private note\"}' WHERE installation = 'inst-a'", []).unwrap();
        assert_eq!((o(&dir)["enabled"].as_bool(), o(&dir)["spread_mv"].as_u64(), o(&dir)["lost_minutes"].as_u64()), (Some(true), Some(30), Some(2)));
        m.execute("UPDATE notifications SET data = '{\"enabled\":true,\"x\":\"' || replace(hex(zeroblob(4096)), '00', 'x') || '\"}' WHERE installation = 'inst-a'", []).unwrap();
        assert!(o(&dir).is_null(), "beyond its bound: not read");
        m.execute("DELETE FROM notifications", []).unwrap();
        assert_eq!((o(&dir)["stored"].as_bool(), o(&dir)["enabled"].as_bool()), (Some(false), Some(false)));
    }

    /// The overview gives the stored pack selection and the inverter's bus as words and numbers only.
    #[test]
    fn the_overview_gives_the_connection_setting() {
        let (dir, m) = fixture("ctx-connection");
        let o = |dir: &std::path::Path| super::super::inst::installation_overview(&ctx(dir), &json!({ "installation": "inst-a" })).unwrap().value["connection"].clone();
        assert_eq!(o(&dir), json!({ "pack_selection": { "mode": "search" }, "inverter": null, "help_id": "topic.wiring" }), "a private wiring text is no setting");
        m.execute_batch("UPDATE packs SET data = '{\"mode\":\"count\",\"n\":3}'; UPDATE wiring SET data = '{\"inverter\":\"uart1-each\"}';").unwrap();
        assert_eq!((o(&dir)["pack_selection"].clone(), o(&dir)["inverter"].as_str()), (json!({ "mode": "count", "n": 3 }), Some("uart1")));
        m.execute_batch("UPDATE packs SET data = '{\"mode\":\"address\",\"k\":7}';").unwrap();
        assert_eq!(o(&dir)["pack_selection"], json!({ "mode": "address", "address": 7 }));
        m.execute("UPDATE packs SET data = '{\"mode\":\"search\",\"x\":\"' || replace(hex(zeroblob(4096)), '00', 'x') || '\"}'", []).unwrap();
        assert!(o(&dir)["pack_selection"].is_null(), "beyond its bound");
        assert!(!o(&dir).to_string().contains("Private"));
    }

    fn overview(dir: &std::path::Path) -> Value {
        super::super::inst::installation_overview(&ctx(dir), &json!({ "installation": "inst-a" })).unwrap().value
    }

    /// Boards carry a neutral reference, when they were last confirmed, whether their serial was recorded canonically
    /// and how many aliases they have; the master serial's time and board, and the last connect, without any serial.
    #[test]
    fn boards_carry_their_attribution_without_serials() {
        let (dir, m) = fixture("ctx-boards");
        m.execute_batch(
            "UPDATE boards SET serial_canonical = 1, current_at = 1700000000000 WHERE id = 1;
             INSERT INTO serial_alias(board, serial, at) VALUES (1, 'SYNOLD000001', 2), (1, 'SYNOLD000002', 3);
             UPDATE installations SET last_connect = 1700000005000 WHERE id = 'inst-a';
             UPDATE master_serial SET serial = 'SYN123456789', at = 1700000001000 WHERE installation = 'inst-a';",
        )
        .unwrap();
        let o = overview(&dir);
        let b = &o["places"][0]["boards"][0];
        assert_eq!((b["board_ref"].as_str(), b["last_confirmed_t_ms"].as_i64(), b["serial_canonical"].as_bool(), b["alias_count"].as_u64()), (Some("b1"), Some(1_700_000_000_000), Some(true), Some(2)));
        assert_eq!(o["places"][1]["boards"][0]["serial_canonical"], Value::Null, "recorded before that was known");
        assert_eq!((o["master_serial"]["board"].as_str(), o["master_serial"]["t_ms"].as_i64()), (Some("current"), Some(1_700_000_001_000)));
        assert_eq!(o["last_connect_t_ms"], 1_700_000_005_000i64);
        m.execute("UPDATE master_serial SET serial = 'SYN-SOMEWHERE-ELSE'", []).unwrap();
        assert_eq!(overview(&dir)["master_serial"]["board"], "unclear", "a serial of no board at the master's place");
        let text = overview(&dir).to_string();
        assert!(!text.contains("SYNOLD") && !text.contains("MASTERSERIAL") && !text.contains("SOMEWHERE"));
    }

    /// Two boards whose serials end alike are told apart by the full serial; an alias names its board; an alias two
    /// boards share is unclear.
    #[test]
    fn history_is_attributed_to_a_unique_board_across_aliases() {
        let (dir, m) = fixture("ctx-board-history");
        m.execute_batch(
            "INSERT INTO boards(id, installation, address, bms_serial, first_seen, last_seen, current_at) VALUES (9, 'inst-a', 0, 'OTHER0006789', 0, 0, 0);
             INSERT INTO serial_alias(board, serial, at) VALUES (1, 'ALIAS-ONE', 1), (1, 'ALIAS-BOTH', 1), (9, 'ALIAS-BOTH', 1);
             DELETE FROM param_snapshots;",
        )
        .unwrap();
        let block = crate::fixture::param_block(0, [0; 8]);
        for (i, serial) in ["SYN123456789", "OTHER0006789", "ALIAS-ONE", "ALIAS-BOTH"].iter().enumerate() {
            m.execute("INSERT INTO param_snapshots(installation, address, bms_serial, at, kind, block) VALUES ('inst-a', 0, ?1, ?2, 'read', ?3)", rusqlite::params![serial, 100 - i as i64, block]).unwrap();
        }
        let v = super::super::inst::parameter_snapshots(&ctx(&dir), &json!({ "installation": "inst-a" })).unwrap().value;
        let got: Vec<(Value, Value)> = v["snapshots"].as_array().unwrap().iter().map(|s| (s["board"].clone(), s["board_ref"].clone())).collect();
        assert_eq!(got, vec![(json!("current"), json!("b1")), (json!("previous"), json!("b4")), (json!("current"), json!("b1")), (json!("unclear"), Value::Null)], "a shared alias names no board");
        // the archive: each record with its board and its raw event bytes
        m.execute("UPDATE bms_records SET bms_serial = 'OTHER0006789' WHERE read_at = (SELECT MAX(read_at) FROM bms_records)", []).unwrap();
        let a = super::super::inst::bms_history(&ctx(&dir), &json!({ "installation": "inst-a", "pack": 0 })).unwrap().value;
        let r = a["records"].as_array().unwrap();
        assert_eq!((r[0]["board"].as_str(), r[0]["board_ref"].as_str(), r[1]["board"].as_str(), r[1]["board_ref"].as_str()), (Some("current"), Some("b1"), Some("previous"), Some("b4")));
        assert_eq!(r[0]["event_raw"].as_array().map(Vec::len), Some(8));
        assert!(!a.to_string().contains("OTHER") && !v.to_string().contains("ALIAS"));
        // the same in the archive: a shared alias and a serial of no board are unclear in both fields
        for serial in ["ALIAS-BOTH", "SYN-NOWHERE"] {
            m.execute("UPDATE bms_records SET bms_serial = ?1 WHERE read_at = (SELECT MAX(read_at) FROM bms_records)", [serial]).unwrap();
            let a = super::super::inst::bms_history(&ctx(&dir), &json!({ "installation": "inst-a", "pack": 0 })).unwrap().value;
            assert_eq!((a["records"][1]["board"].as_str(), a["records"][1]["board_ref"].is_null()), (Some("unclear"), true), "{serial}");
        }
    }

    /// The last write of the snapshot's place as the app shows it: the newest written block of the current (or an
    /// unclear) board, and the read before it that no refusal follows.
    #[test]
    fn a_snapshot_names_the_last_write_of_its_place() {
        let (dir, m) = fixture("ctx-last-write");
        m.execute("DELETE FROM param_snapshots", []).unwrap();
        let block = crate::fixture::param_block(0, [0; 8]);
        for (at, kind, serial) in [(10, "read", "SYN123456789"), (20, "refused", "SYN123456789"), (30, "read", "SYN123456789"), (40, "written", "SYN123456789"), (50, "written", "OTHER0006789"), (60, "read", "SYN123456789")] {
            m.execute("INSERT INTO param_snapshots(installation, address, bms_serial, at, kind, block) VALUES ('inst-a', 0, ?1, ?2, ?3, ?4)", rusqlite::params![serial, at, kind, block]).unwrap();
        }
        let list = super::super::inst::parameter_snapshots(&ctx(&dir), &json!({ "installation": "inst-a", "address": 0 })).unwrap().value;
        let newest = &list["snapshots"][0]["id"];
        let v = super::super::inst::parameter_snapshot(&ctx(&dir), &json!({ "installation": "inst-a", "id": newest })).unwrap().value;
        let w = &v["last_write"];
        // another board's write does not count; a read after a refusal shows RAM, the read before the refusal is the state
        assert_eq!((w["t_ms"].as_i64(), w["previous"]["t_ms"].as_i64()), (Some(40), Some(10)));
        assert!(w["previous"]["id"].is_string());
        // a refusal older than the only read before the write: no previous state
        m.execute("UPDATE param_snapshots SET kind = 'refused' WHERE at = 10", []).unwrap();
        m.execute("UPDATE param_snapshots SET at = 35 WHERE at = 20", []).unwrap();
        let v = super::super::inst::parameter_snapshot(&ctx(&dir), &json!({ "installation": "inst-a", "id": newest })).unwrap().value;
        assert_eq!((v["last_write"]["t_ms"].as_i64(), v["last_write"]["previous"].is_null()), (Some(40), true));
    }

    /// The last write is found beyond any row bound, as the app finds it on the whole history.
    #[test]
    fn the_last_write_is_found_across_five_thousand_reads() {
        let (dir, m) = fixture("ctx-last-write-long");
        m.execute("DELETE FROM param_snapshots", []).unwrap();
        let block = crate::fixture::param_block(0, [0; 8]);
        let tx = m.unchecked_transaction().unwrap();
        tx.execute("INSERT INTO param_snapshots(installation, address, bms_serial, at, kind, block) VALUES ('inst-a', 0, 'SYN123456789', 5, 'read', ?1)", [&block]).unwrap();
        tx.execute("INSERT INTO param_snapshots(installation, address, bms_serial, at, kind, block) VALUES ('inst-a', 0, 'SYN123456789', 10, 'written', ?1)", [&block]).unwrap();
        for i in 0..5001i64 {
            tx.execute("INSERT INTO param_snapshots(installation, address, bms_serial, at, kind, block) VALUES ('inst-a', 0, 'SYN123456789', ?1, 'read', ?2)", rusqlite::params![100 + i, block]).unwrap();
        }
        tx.commit().unwrap();
        let list = super::super::inst::parameter_snapshots(&ctx(&dir), &json!({ "installation": "inst-a", "address": 0, "limit": 1 })).unwrap().value;
        let v = super::super::inst::parameter_snapshot(&ctx(&dir), &json!({ "installation": "inst-a", "id": list["snapshots"][0]["id"] })).unwrap().value;
        assert_eq!((v["last_write"]["t_ms"].as_i64(), v["last_write"]["previous"]["t_ms"].as_i64()), (Some(10), Some(5)));
    }

    /// 1 500 short definitions fit the setting's bound: every one of them is reached through small pages.
    #[test]
    fn device_history_pages_through_many_definitions() {
        let (dir, m) = fixture("ctx-devices-many");
        let defs: Vec<Value> = (0..1500).map(|i| json!({ "id": format!("x{i}"), "kind": "active-balancer", "revs": [{ "from": i, "trigger_mv": 5 }] })).collect();
        set_devices(&m, &json!({ "defs": defs, "assign": {} }));
        let c = ctx(&dir);
        let mut args = json!({ "installation": "inst-a", "limit": 100 });
        let (mut devices, mut revisions) = (0, 0);
        loop {
            let v = device_history(&c, &args).unwrap().value;
            crate::mcp::size::assert_fits("device_history", &v);
            devices += v["devices"].as_array().unwrap().len();
            revisions += v["revisions"].as_array().unwrap().len();
            match v["cursor"].as_str() {
                Some(cur) => args["cursor"] = json!(cur),
                None => break,
            }
        }
        assert_eq!((devices, revisions), (1500, 1500));
    }

    /// A definition of a kind the app does not know is no device: neither numbered nor assigned (`parseDevices`).
    #[test]
    fn an_unsupported_device_kind_is_no_device() {
        let (dir, m) = fixture("ctx-devices-kind");
        set_devices(&m, &json!({ "defs": [{ "id": "other", "kind": "Private kind", "revs": [{ "from": 1 }] }, { "id": "bal", "kind": "active-balancer", "revs": [{ "from": 1 }] }],
            "assign": { "1": [{ "from": 1, "device": "other" }], "2": [{ "from": 1, "device": "bal" }] } }));
        let v = device_history(&ctx(&dir), &json!({ "installation": "inst-a" })).unwrap().value;
        assert_eq!(v["devices"].as_array().unwrap().len(), 1);
        assert_eq!((v["revisions"][0]["device"].as_str(), v["assignments"][0]["pack"].as_u64(), v["assignments"][0]["device"].clone()), (Some("d1"), Some(1), Value::Null));
        let o = overview(&dir);
        assert_eq!((o["places"][1]["device"].clone(), o["places"][2]["device"]["label"].as_str()), (Value::Null, Some("Device 1")));
    }

    /// The overview does not fail on a devices setting beyond its bound: no device is named.
    #[test]
    fn the_overview_survives_an_oversized_devices_setting() {
        let (dir, m) = fixture("ctx-devices-huge");
        m.execute("UPDATE devices SET data = '[' || replace(hex(zeroblob(?1)), '00', 'x') || ']' WHERE installation = 'inst-a'", [crate::store::MAX_DEVICES]).unwrap();
        let o = overview(&dir);
        assert!(o["places"][1]["device"].is_null());
    }
}
