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
}
