//! In-process checks of paging, high-water marks, the daily integration's edge cases, the maintenance budget against a
//! waiting writer, and a snapshot that stays consistent while the app writes.

use super::{analysis, inst, rec};
use crate::db::{DataRoot, Deadline};
use crate::error::Code;
use crate::mcp::ctx::Ctx;
use crate::policy::Policy;
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::time::{Duration, Instant};

const POLICY: &str = "{\"version\":1,\"enabled\":true,\"scope\":\"all\",\"full_serials\":false,\"sql\":true}";

fn ctx(dir: &std::path::Path, secs: u64) -> Ctx {
    Ctx { root: DataRoot::at(dir), policy: Policy { enabled: true, sql: true, ..Policy::default() }, deadline: Deadline::after(Duration::from_secs(secs)), shown: Default::default(), live: None, interrupts: Default::default(), overran: Default::default() }
}

fn t(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms).unwrap().to_rfc3339()
}

#[test]
fn long_snapshot_references_round_trip_only_in_their_owner_and_scope() {
    let dir = crate::fixture::temp_dir("tools-refs");
    crate::fixture::rich(&dir, POLICY);
    let owner = format!("inst-{}-123", "a".repeat(90));
    let db = Connection::open(dir.join("maintenance.sqlite")).unwrap();
    db.execute("UPDATE installations SET id=?1 WHERE id='inst-a'", [&owner]).unwrap();
    db.execute("UPDATE param_snapshots SET installation=?1 WHERE installation='inst-a'", [&owner]).unwrap();
    let mut c = ctx(&dir, 10);
    let list = inst::parameter_snapshots(&c, &json!({"installation":owner})).unwrap().value;
    let id = &list["snapshots"][0]["id"];
    assert!(id.as_str().unwrap().len() > 256);
    let detail = json!({"installation":owner, "id":id});
    assert_eq!(inst::parameter_snapshot(&c, &detail).unwrap().value["snapshot"]["id"], *id);
    assert_eq!(inst::parameter_snapshot(&c, &json!({"installation":"inst-b", "id":id})).err().unwrap().code, Code::NotFound);
    c.policy.scope = crate::policy::Scope::Only { installations: [owner].into() };
    assert_eq!(inst::parameter_snapshot(&c, &detail).err().unwrap().code, Code::NotFound);
}

#[test]
fn reject_unresumable_dates_on_the_first_page() {
    let dir = crate::fixture::temp_dir("tools-day-bounds");
    crate::fixture::rich(&dir, POLICY);
    let c = ctx(&dir, 10);
    for (from, to) in [(-86_400_000, 0), (7_258_118_400_000, 7_258_204_800_000)] {
        let args = json!({ "installation":"inst-a", "from": t(from), "to": t(to), "packs":[0,1,2,3,4] });
        for f in [rec::daily_summary, analysis::health_report] {
            assert_eq!(f(&c, &args).err().unwrap().code, Code::InvalidArgument);
        }
    }
}

#[test]
fn oversize_first_layout_stops_before_querying_the_second() {
    let dir = crate::fixture::temp_dir("tools-layout-size");
    crate::fixture::rich(&dir, POLICY);
    let m = Connection::open(dir.join("maintenance.sqlite")).unwrap();
    // The projected number count alone overflows. A second query would hit an invalid column type.
    let groups = json!([{"name":"test", "packs":vec![1; crate::mcp::out::MAX_NUMBERS + 1]}]);
    m.execute("UPDATE layout SET groups=?1 WHERE installation='inst-a'", [groups.to_string()]).unwrap();
    m.execute("INSERT INTO layout VALUES('inst-b', zeroblob(4), NULL)", []).unwrap();
    let err = inst::list_installations(&ctx(&dir, 10), &json!({})).err().unwrap();
    assert_eq!(err.code, Code::RangeTooLarge);
}

#[test]
fn events_with_tied_start_times_page_without_loss_or_repeat() {
    let dir = crate::fixture::temp_dir("tools-tied");
    let base = crate::fixture::rich(&dir, POLICY);
    {
        let h = Connection::open(dir.join("history.sqlite")).unwrap();
        for i in 0..25 {
            h.execute("INSERT INTO events(session, pack, key, severity, start, end) VALUES(1, ?1, 'alarm.ev1.b1', 'warning', ?2, NULL)", params![i % 2, base + 5_000]).unwrap();
        }
    }
    let c = ctx(&dir, 10);
    let mut args = json!({ "installation": "inst-a", "from": t(base - 1000), "to": t(base + 7_200_000), "limit": 7 });
    let (mut seen, mut pages) = (vec![], 0);
    loop {
        let v = rec::events(&c, &args).unwrap().value;
        seen.extend(v["events"].as_array().unwrap().iter().map(|e| (e["start_t_ms"].as_i64().unwrap(), e["pack"].as_i64().unwrap(), e["key"].clone())));
        pages += 1;
        // a new event between pages is beyond the high-water mark of this query
        if pages == 1 {
            let h = Connection::open(dir.join("history.sqlite")).unwrap();
            h.execute("INSERT INTO events(session, pack, key, severity, start, end) VALUES(1, 0, 'alarm.ev1.b2', 'warning', ?1, NULL)", [base + 5_000]).unwrap();
        }
        match v["cursor"].as_str() {
            Some(cur) => args["cursor"] = json!(cur),
            None => break,
        }
    }
    assert_eq!(seen.len(), 27, "2 fixture events + 25 tied ones, the late one not");
    assert!(pages >= 4);
    assert!(seen.windows(2).all(|w| w[0].0 <= w[1].0));
}

#[test]
fn a_growing_archive_ends_at_the_first_pages_high_water_mark() {
    let dir = crate::fixture::temp_dir("tools-archive");
    crate::fixture::rich(&dir, POLICY);
    let c = ctx(&dir, 10);
    let mut args = json!({ "installation": "inst-a", "pack": 0, "limit": 1 });
    let first = inst::bms_history(&c, &args).unwrap().value;
    assert_eq!(first["records"].as_array().unwrap().len(), 1);
    {
        let m = Connection::open(dir.join("maintenance.sqlite")).unwrap();
        m.execute("INSERT INTO bms_records(installation, address, record, read_at) VALUES('inst-a', 0, ?1, 9)", [crate::fixture::archive_record(Some((2026, 4, 1)))]).unwrap();
    }
    args["cursor"] = first["cursor"].clone();
    let second = inst::bms_history(&c, &args).unwrap().value;
    assert_eq!(second["records"].as_array().unwrap().len(), 1);
    assert!(second["cursor"].is_null(), "the record added meanwhile waits for a new query");
}

#[test]
fn a_cursor_after_the_scope_narrowed_is_refused() {
    let dir = crate::fixture::temp_dir("tools-narrow");
    crate::fixture::rich(&dir, POLICY);
    let c = ctx(&dir, 10);
    let first = inst::parameter_snapshots(&c, &json!({ "installation": "inst-a", "limit": 1 })).unwrap().value;
    let mut narrowed = ctx(&dir, 10);
    narrowed.policy.scope = crate::policy::Scope::Only { installations: ["inst-a".to_string()].into() };
    let e = inst::parameter_snapshots(&narrowed, &json!({ "installation": "inst-a", "limit": 1, "cursor": first["cursor"] })).err().unwrap();
    assert_eq!(e.code, Code::UnknownInstallation);
}

/// One pack with rows 10 s apart: a gap (not integrated), a session boundary (not bridged), and a local day.
#[test]
fn the_daily_integration_skips_gaps_and_session_boundaries() {
    let dir = crate::fixture::temp_dir("tools-daily");
    let base = crate::fixture::rich(&dir, POLICY);
    let day0 = base - 3 * 86_400_000;
    {
        let h = Connection::open(dir.join("history.sqlite")).unwrap();
        h.execute("INSERT INTO sessions(id, site, bus, source, first, last) VALUES(3, 'inst-a', 'can', '', ?1, ?2)", [day0, day0 + 100_000_000]).unwrap();
        // the rows lie inside their sessions
        h.execute("UPDATE sessions SET first = ?1 WHERE id = 1", [day0]).unwrap();
        let row = |t: i64, session: i64| {
            h.execute(
                "INSERT INTO pack(site, pack, t, session, n, current, spread_lo, spread_hi, i_lo, i_hi) VALUES(1, 5, ?1, ?2, 1, 36000, 1, 1, 36000, 36000)",
                params![t, session],
            )
            .unwrap();
        };
        // 100 s at 36 A = 1 Ah, then a 10 min gap, then 100 s more in another session
        for i in 0..=10 {
            row(day0 + i * 10_000, 3);
        }
        for i in 0..=10 {
            row(day0 + 700_000 + i * 10_000, 1);
        }
    }
    let c = ctx(&dir, 10);
    let v = rec::daily_summary(&c, &json!({ "installation": "inst-a", "packs": [5], "from": t(day0 - 3_600_000), "to": t(day0 + 3_600_000) })).unwrap().value;
    let charged: f64 = v["days"].as_array().unwrap().iter().filter_map(|d| d["ah_charged"].as_f64()).sum();
    assert!((charged - 2.0).abs() < 0.01, "two runs of 1 Ah, nothing across the gap or the boundary: {charged}");
    for d in v["days"].as_array().unwrap() {
        let hours = d["day_hours"].as_f64().unwrap();
        assert!((23.0..=25.0).contains(&hours), "a local day is 23, 24 or 25 h");
    }
}

/// A maintenance read never holds its SHARED lock beyond the 2 s budget, so the app's next commit waits at most that.
#[test]
fn the_maintenance_budget_bounds_a_waiting_commit() {
    let dir = crate::fixture::temp_dir("tools-lock");
    crate::fixture::rich(&dir, POLICY);
    let path = dir.join("maintenance.sqlite");
    // a writer holds the RESERVED lock and wants to commit while our read holds SHARED
    let c = ctx(&dir, 60);
    let m = c.maint().unwrap();
    let _: i64 = m.conn.query_row("SELECT COUNT(*) FROM installations", [], |r| r.get(0)).unwrap();
    let writer = std::thread::spawn(move || {
        let w = Connection::open(&path).unwrap();
        w.busy_timeout(Duration::from_secs(5)).unwrap();
        let started = Instant::now();
        w.execute("UPDATE installations SET created = created", []).unwrap();
        started.elapsed()
    });
    // the reader's deadline is the budget: it gives up (here: drops) within it
    std::thread::sleep(Duration::from_millis(300));
    assert!(m.deadline.remaining() <= crate::db::MAINT_BUDGET);
    drop(m);
    let waited = writer.join().unwrap();
    assert!(waited < Duration::from_secs(3), "{waited:?}");
}

/// Compaction-like writes of the app while a long report runs: the report reads one snapshot (WAL), never a mix.
#[test]
fn a_report_reads_one_snapshot_while_the_app_writes() {
    let dir = crate::fixture::temp_dir("tools-snapshot");
    let base = crate::fixture::rich(&dir, POLICY);
    let c = ctx(&dir, 60);
    let h = c.history().unwrap();
    let count = |h: &Connection| -> i64 { h.query_row("SELECT COUNT(*) FROM pack", [], |r| r.get(0)).unwrap() };
    let before = count(&h.conn);
    let path = dir.join("history.sqlite");
    std::thread::spawn(move || {
        let w = Connection::open(&path).unwrap();
        w.execute_batch("PRAGMA journal_mode = WAL;").unwrap();
        w.execute("DELETE FROM pack WHERE t < ?1", [base + 3_600_000]).unwrap();
    })
    .join()
    .unwrap();
    assert_eq!(count(&h.conn), before, "the open transaction keeps its snapshot");
    drop(h);
    assert!(count(&c.history().unwrap().conn) < before, "a new call sees the change");
}

/// The hard heap limit holds against a large GROUP BY: the call fails with a code, the process stays.
#[test]
fn a_query_over_the_memory_limit_answers_with_a_code() {
    // Only the child changes SQLite's process-wide limit. No other test opens SQLite there.
    const CHILD: &str = "OPENBMS_HEAP_TEST_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", concat!(module_path!(), "::a_query_over_the_memory_limit_answers_with_a_code").split_once("::").unwrap().1])
            .env(CHILD, "1").status().unwrap();
        assert!(status.success());
        return;
    }
    let dir = crate::fixture::temp_dir("tools-heap");
    crate::fixture::rich(&dir, POLICY);
    // a small limit for this test process only, restored afterwards
    // SAFETY: the isolated child runs only this test.
    let old = unsafe { rusqlite::ffi::sqlite3_hard_heap_limit64(48 * 1024 * 1024) };
    let c = ctx(&dir, 30);
    let r = crate::sql::query_tool(
        &c,
        &json!({ "installation": "inst-a", "sql": "WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM n WHERE x < 3000000) SELECT x, count(*) FROM n GROUP BY x ORDER BY x DESC", "max_rows": 1 }),
    );
    unsafe { rusqlite::ffi::sqlite3_hard_heap_limit64(old) };
    let code = r.err().map(|f| f.code);
    assert_eq!(code, Some(Code::RangeTooLarge));
}

#[test]
fn a_whole_year_of_one_pack_pages_in_health_report_and_daily_summary() {
    let dir = crate::fixture::temp_dir("tools-year");
    let base = crate::fixture::rich(&dir, POLICY);
    // the recording spans the year (the report is clamped to it)
    Connection::open(dir.join("history.sqlite")).unwrap().execute("UPDATE sessions SET first = ?1 WHERE id = 1", [base - 361 * 86_400_000]).unwrap();
    let c = ctx(&dir, 60);
    let args = json!({ "installation": "inst-a", "packs": [0], "from": t(base - 360 * 86_400_000), "to": t(base + 3_600_000) });
    for tool in [analysis::health_report as super::Run, rec::daily_summary] {
        let mut a: Value = args.clone();
        let mut pages = 0;
        loop {
            let v = tool(&c, &a).unwrap().value;
            pages += 1;
            match v["cursor"].as_str() {
                Some(cur) => a["cursor"] = json!(cur),
                None => break,
            }
            assert!(pages < 30);
        }
        assert!(pages >= 6, "a year in pages of at most 60 (report) or 31 (daily) days");
    }
}

#[test]
fn forged_cursors_are_field_errors_never_panics() {
    use crate::mcp::cursor::Cursor;
    let dir = crate::fixture::temp_dir("tools-forged");
    let base = crate::fixture::rich(&dir, POLICY);
    let c = ctx(&dir, 10);
    let scope = c.policy.scope_tag();
    let forge = |tool: &str, args: &Value, keys: &[&str], key: Vec<i64>| {
        Cursor { tool: tool.into(), inst: "inst-a".into(), scope, filter: crate::mcp::cursor::filter_hash(args, keys), key, hwm: 5 }.encode()
    };
    let range = json!({ "installation": "inst-a", "from": t(base - 86_400_000), "to": t(base + 3_600_000) });
    type Case<'a> = (super::Run, &'a str, Value, Vec<&'a str>, Vec<i64>);
    let cases: Vec<Case> = vec![
        (inst::firmware_logs, "firmware_logs", json!({ "installation": "inst-a" }), vec![], vec![]),
        (inst::parameter_snapshots, "parameter_snapshots", json!({ "installation": "inst-a" }), vec!["address"], vec![1, -4]),
        (analysis::health_report, "health_report", range.clone(), vec!["from", "to", "packs", "pairs", "temp_slots"], vec![-1, 0, 0, 0]),
        (rec::daily_summary, "daily_summary", range.clone(), vec!["from", "to", "packs"], vec![base, base + 1000, 7, 99, 0]),
        (rec::events, "events", range.clone(), vec!["from", "to", "packs", "severity"], vec![1]),
    ];
    for (run, tool, mut args, keys, key) in cases {
        let filter_args = args.clone();
        args["cursor"] = json!(forge(tool, &filter_args, &keys, key));
        let e = run(&c, &args).err().unwrap_or_else(|| panic!("{tool} accepted a forged cursor"));
        assert_eq!((e.code, e.field), (Code::InvalidArgument, Some("cursor")), "{tool}");
    }
    // a history key before `from` does not widen the range
    let args = json!({ "installation": "inst-a", "pack": 1, "from": t(base + 1_800_000), "to": t(base + 3_600_000) });
    let mut a = args.clone();
    a["cursor"] = json!(forge("history_rows", &args, &["pack", "from", "to"], vec![0]));
    assert_eq!(rec::history_rows(&c, &a).err().unwrap().field, Some("cursor"));
}

/// A board history beyond the bound is not read whole: the overview answers range_too_large.
#[test]
fn a_huge_board_history_stops_early() {
    let dir = crate::fixture::temp_dir("tools-boards");
    crate::fixture::rich(&dir, POLICY);
    {
        let m = Connection::open(dir.join("maintenance.sqlite")).unwrap();
        let tx = m.unchecked_transaction().unwrap();
        for i in 0..(crate::store::MAX_BOARDS as i64 + 5) {
            tx.execute("INSERT INTO boards(installation, address, bms_serial, first_seen, last_seen) VALUES('inst-a', 3, ?1, 1, 1)", [format!("SYN{i:09}")]).unwrap();
        }
        tx.commit().unwrap();
    }
    let c = ctx(&dir, 10);
    assert_eq!(inst::installation_overview(&c, &json!({ "installation": "inst-a" })).err().map(|e| e.code), Some(Code::RangeTooLarge));
}

/// A single model with a long derating table comes back complete; a full listing stops before the cap and says so.
#[test]
fn datasheets_are_complete_or_left_out() {
    let dir = crate::fixture::temp_dir("tools-sheets");
    crate::fixture::rich(&dir, POLICY);
    let c = ctx(&dir, 10);
    let long = crate::cells::bundled().into_iter().max_by_key(|m| m["charge_derating"]["points"].as_array().map_or(0, |p| p.len())).unwrap();
    let id = long["id"].as_str().unwrap();
    let v = super::meta::cell_datasheet(&c, &json!({ "id": id })).unwrap().value;
    let pts = v["models"][0]["charge_derating"]["points"].as_array().unwrap();
    assert_eq!(pts.len(), long["charge_derating"]["points"].as_array().unwrap().len());
    assert_eq!(v["truncated"], false);
    let all = super::meta::cell_datasheet(&c, &json!({})).unwrap().value;
    assert!(crate::mcp::out::cost(&all).0 <= crate::mcp::out::MAX_BYTES);
    assert_eq!(all["truncated"], json!(all["models"].as_array().unwrap().len() < all["total"].as_u64().unwrap() as usize));
}

/// Day continuations: the moving default end is resolved on page one only, and pinned fields must agree with the
/// explicit arguments and lie in bounds.
#[test]
fn day_cursors_keep_the_request_and_refuse_other_pins() {
    use crate::mcp::cursor::{filter_hash, Cursor};
    let dir = crate::fixture::temp_dir("tools-daypins");
    let base = crate::fixture::rich(&dir, POLICY);
    let c = ctx(&dir, 30);
    let scope = c.policy.scope_tag();
    let seal = |tool: &str, args: &Value, keys: &[&str], key: Vec<i64>| Cursor { tool: tool.into(), inst: "inst-a".into(), scope, filter: filter_hash(args, keys), key, hwm: 0 }.encode();
    // health: an explicit start that has meanwhile moved beyond 366 days before now; its continuation still works
    let from = base - 367 * 86_400_000;
    let args = json!({ "installation": "inst-a", "from": t(from), "packs": [0] });
    let pinned_to = from + 300 * 86_400_000;
    let day = crate::query::health::local_days(from, pinned_to)[1];
    let mut a = args.clone();
    a["cursor"] = json!(seal("health_report", &args, &["from", "to", "packs", "pairs", "temp_slots"], vec![from, pinned_to, day, 0, 0]));
    assert!(analysis::health_report(&c, &a).is_ok());
    // daily: pins that disagree with the explicit arguments, are out of order or overflow
    let args = json!({ "installation": "inst-a", "from": t(base - 86_400_000), "to": t(base), "packs": [0, 1] });
    let d0 = crate::query::health::local_days(base - 86_400_000, base)[0];
    for key in [
        vec![base - 86_400_000 + 1, base, d0, 0, 0, 1],
        vec![base - 86_400_000, base, d0, 0, 1, 0],
        vec![base - 86_400_000, base, d0, 0, 0],
        vec![i64::MIN, i64::MAX, d0, 0, 0, 1],
    ] {
        let mut a = args.clone();
        a["cursor"] = json!(seal("daily_summary", &args, &["from", "to", "packs"], key.clone()));
        assert_eq!(rec::daily_summary(&c, &a).err().map(|e| e.field), Some(Some("cursor")), "{key:?}");
    }
}

#[test]
fn a_chart_of_sixteen_packs_and_every_metric_fits_on_a_coarser_grid() {
    let dir = crate::fixture::temp_dir("tools-series16");
    let base = crate::fixture::rich(&dir, POLICY);
    {
        let h = Connection::open(dir.join("history.sqlite")).unwrap();
        let tx = h.unchecked_transaction().unwrap();
        for pack in 2..16i64 {
            for i in 0..600i64 {
                tx.execute(
                    "INSERT INTO pack(site, pack, t, session, n, current, soc, voltage, cell_max, cell_min, temp_max, temp_min) VALUES(1, ?1, ?2, 1, 1, 12345, 512, 5321, 3312, 3301, 215, 199)",
                    params![pack, base + i * 10_000 + pack],
                )
                .unwrap();
            }
        }
        tx.commit().unwrap();
    }
    let c = ctx(&dir, 10);
    let all = ["cell_range_mv", "cell_min_v", "cell_max_v", "current_a", "soc_pct", "voltage_v", "temp_max_c", "temp_min_c"];
    let v = rec::history_series(&c, &json!({ "installation": "inst-a", "packs": (0..16).collect::<Vec<_>>(), "metrics": all, "from": t(base), "to": t(base + 6_000_000), "max_points": 2000 }))
        .unwrap()
        .value;
    assert!(crate::mcp::out::cost(&v).0 <= crate::mcp::out::MAX_BYTES);
    assert!(v["points"].as_u64().unwrap() >= 4);
    let dup = rec::history_series(&c, &json!({ "installation": "inst-a", "metrics": ["soc_pct", "soc_pct"], "from": t(base), "to": t(base + 1000) }));
    assert_eq!(dup.err().unwrap().field, Some("metrics"));
}

/// The pages of a period add up to one integration over all of it: an interval across a page boundary counts once.
#[test]
fn daily_pages_add_up_across_their_boundaries() {
    let dir = crate::fixture::temp_dir("tools-daily-pages");
    let base = crate::fixture::rich(&dir, POLICY);
    let day0 = base - 40 * 86_400_000;
    let n = 40 * 1440i64;
    {
        let h = Connection::open(dir.join("history.sqlite")).unwrap();
        h.execute("INSERT INTO sessions(id, site, bus, source, first, last) VALUES(4, 'inst-a', 'can', '', ?1, ?2)", [day0, base]).unwrap();
        let tx = h.unchecked_transaction().unwrap();
        // 10 A every minute for 40 days on pack 6
        for i in 0..n {
            tx.execute("INSERT INTO pack(site, pack, t, session, n, current, spread_lo, spread_hi, i_lo, i_hi) VALUES(1, 6, ?1, 4, 1, 10000, 1, 1, 10000, 10000)", [day0 + 30_000 + i * 60_000]).unwrap();
        }
        tx.commit().unwrap();
    }
    let c = ctx(&dir, 60);
    let mut a = json!({ "installation": "inst-a", "packs": [6], "from": t(day0), "to": t(day0 + n * 60_000) });
    let (mut total, mut pages) = (0.0, 0);
    loop {
        let v = rec::daily_summary(&c, &a).unwrap().value;
        total += v["days"].as_array().unwrap().iter().filter_map(|d| d["ah_charged"].as_f64()).sum::<f64>();
        pages += 1;
        match v["cursor"].as_str() {
            Some(cur) => a["cursor"] = json!(cur),
            None => break,
        }
    }
    assert!(pages >= 2);
    // from the first row (30 s in) to the last: 10 A over the span, each day rounded to 0.01 Ah
    let span_h = ((n - 1) * 60_000) as f64 / 3_600_000.0;
    assert!((total - 10.0 * span_h).abs() < 0.3, "{total} vs {}", 10.0 * span_h);
}

/// An imported older block gets a new id but keeps its time: the newest by time is shown, as in the app.
#[test]
fn the_newest_block_is_the_newest_by_time() {
    let dir = crate::fixture::temp_dir("tools-snaporder");
    crate::fixture::rich(&dir, POLICY);
    {
        let m = Connection::open(dir.join("maintenance.sqlite")).unwrap();
        m.execute("INSERT INTO param_snapshots(installation, address, bms_serial, at, kind, block) VALUES('inst-a', 1, 'SYN4', 1, 'read', ?1)", [crate::fixture::param_block(1, [0; 8])]).unwrap();
    }
    let c = ctx(&dir, 10);
    let o = inst::installation_overview(&c, &json!({ "installation": "inst-a" })).unwrap().value;
    let p1 = o["places"].as_array().unwrap().iter().find(|p| p["address"] == 1).unwrap();
    let id = &p1["newest_parameter_snapshot"]["id"];
    assert!(id.is_string());
    let detail = inst::parameter_snapshot(&c, &json!({ "installation": "inst-a", "id": id })).unwrap().value;
    assert_eq!(detail["snapshot"]["t_ms"], p1["newest_parameter_snapshot"]["t_ms"]);
    assert_ne!(detail["snapshot"]["t_ms"], 1);
}

#[test]
fn sessions_tell_live_from_imported_by_the_writers_without_any_file_name() {
    let dir = crate::fixture::temp_dir("tools-sessions");
    let base = crate::fixture::rich(&dir, POLICY);
    let h = Connection::open(dir.join("history.sqlite")).unwrap();
    // an import file literally named "live", one with an empty name, a live RS485 session, an unknown combination
    h.execute_batch(&format!(
        "INSERT INTO sessions(id, site, bus, source, first, last) VALUES (10, 'inst-a', '', 'live', {b}, {b}), (11, 'inst-a', '', '', {b1}, {b1}),
           (12, 'inst-a', 'pack', 'live', {b2}, NULL), (13, 'inst-a', 'can', 'Private name.jsonl', {b3}, {b3}), (14, 'inst-a', 'pack', 'live', NULL, NULL);",
        b = base + 1, b1 = base + 2, b2 = base + 3, b3 = base + 4
    ))
    .unwrap();
    let mut c = ctx(&dir, 10);
    let args = json!({ "installation": "inst-a", "from": t(base - 2 * 86_400_000), "to": t(base + 86_400_000), "limit": 2 });
    let p1 = rec::recording_sessions(&c, &args).unwrap().value;
    assert_eq!(p1["sessions_total"], 5, "the session without rows is not counted");
    assert!(p1["last_event_t"].is_string());
    let mut all = p1["sessions"].as_array().unwrap().clone();
    // a session written after the first page stays out (the high-water mark)
    h.execute(&format!("INSERT INTO sessions(id, site, bus, source, first, last) VALUES (20, 'inst-a', 'mqtt', 'live', {}, {})", base + 2, base + 2), []).unwrap();
    let mut a = args.clone();
    let mut cursor = p1["cursor"].clone();
    while cursor.is_string() {
        a["cursor"] = cursor;
        let p = rec::recording_sessions(&c, &a).unwrap().value;
        assert!(p.get("sessions_total").is_none(), "counted on the first page only");
        all.extend(p["sessions"].as_array().unwrap().iter().cloned());
        cursor = p["cursor"].clone();
    }
    let kinds: Vec<(Value, Value)> = all.iter().map(|s| (s["bus"].clone(), s["source"].clone())).collect();
    assert_eq!(kinds, vec![(json!("unknown"), json!("unknown")), (Value::Null, json!("import")), (Value::Null, json!("import")), (json!("rs485"), json!("live")), (json!("can"), json!("unknown"))]);
    assert!(!serde_json::to_string(&all).unwrap().contains("Private"));
    // a cursor is not taken over by a narrowed scope
    a["cursor"] = p1["cursor"].clone();
    c.policy.scope = crate::policy::Scope::Only { installations: ["inst-a".to_string()].into() };
    assert_eq!(rec::recording_sessions(&c, &a).err().unwrap().code, Code::UnknownInstallation, "the scope narrowed: refused like an unknown installation");
}

#[test]
fn system_rows_page_through_at_most_two_days() {
    let dir = crate::fixture::temp_dir("tools-system-rows");
    let base = crate::fixture::rich(&dir, POLICY);
    let c = ctx(&dir, 10);
    let mut args = json!({ "installation": "inst-a", "from": t(base), "to": t(base + 7_200_000), "limit": 300 });
    let p1 = rec::system_rows(&c, &args).unwrap().value;
    let rows = p1["rows"].as_array().unwrap();
    assert_eq!((rows.len(), rows[0]["ccl_a"].as_f64(), rows[0]["cell_max_v"].as_f64(), rows[0]["resolution"].as_str()), (300, Some(100.0), Some(3.31), Some("raw_or_minute")));
    args["cursor"] = p1["cursor"].clone();
    let p2 = rec::system_rows(&c, &args).unwrap().value;
    assert!(p2["rows"][0]["t_ms"].as_i64() > rows[299]["t_ms"].as_i64());
    assert_eq!(rec::system_rows(&c, &json!({ "installation": "inst-a", "from": t(base), "to": t(base + 3 * 86_400_000) })).err().unwrap().code, Code::InvalidArgument);
}

#[test]
fn the_new_series_are_reduced_like_the_rows_and_the_defaults_stay() {
    let dir = crate::fixture::temp_dir("tools-series");
    let base = crate::fixture::rich(&dir, POLICY);
    let c = ctx(&dir, 10);
    let range = json!({ "installation": "inst-a", "from": t(base), "to": t(base + 7_000_000) });
    // the defaults are unchanged: five pack metrics, the six master series
    let mut d = range.clone();
    d["system"] = json!(true);
    let v = rec::history_series(&c, &d).unwrap().value;
    let keys = |x: &Value| x.as_object().unwrap().keys().cloned().collect::<Vec<_>>();
    assert_eq!(keys(&v["packs"]["0"]), vec!["cell_max_v", "cell_min_v", "cell_range_mv", "current_a", "soc_pct"]);
    assert_eq!(keys(&v["system"]), vec!["ccl_a", "current_a", "cvl_v", "dcl_a", "soc_pct", "voltage_v"]);
    // the new ones, as the rows hold them (remaining 140.00 Ah, ambient 20.0 °C, power stage 25.0 °C, 120 cycles)
    let mut n = range.clone();
    n["metrics"] = json!(["remaining_ah", "ambient_c", "mosfet_c", "cycles"]);
    n["system_metrics"] = json!(["cell_max_v", "cell_min_v"]);
    let v = rec::history_series(&c, &n).unwrap().value;
    let first = |k: &str| v["packs"]["0"][k].as_array().unwrap().iter().find(|x| !x.is_null()).cloned().unwrap();
    assert_eq!((first("remaining_ah"), first("ambient_c"), first("mosfet_c"), first("cycles")), (json!(140.0), json!(20.0), json!(25.0), json!(120.0)));
    assert_eq!(keys(&v["system"]).len(), 8, "the six defaults and the two asked for");
    assert_eq!(v["system"]["cell_max_v"].as_array().unwrap().iter().find(|x| !x.is_null()), Some(&json!(3.31)));
    assert_eq!(rec::history_series(&c, &json!({ "installation": "inst-a", "from": t(base), "to": t(base + 1), "system_metrics": ["soc_pct"] })).err().unwrap().code, Code::InvalidArgument);
    // every series at once: the grid gets coarser, the caps hold
    let mut all = range.clone();
    all["metrics"] = json!(rec::METRICS);
    all["system_metrics"] = json!(rec::SYSTEM_METRICS);
    all["cells_pack"] = json!(1);
    all["max_points"] = json!(2000);
    let v = rec::history_series(&c, &all).unwrap().value;
    crate::mcp::size::assert_fits("history_series", &v);
    // the latest master row has its cell extremes
    let l = rec::latest_values(&c, &json!({ "installation": "inst-a" })).unwrap().value;
    assert_eq!((l["system"]["cell_max_v"].as_f64(), l["system"]["cell_min_v"].as_f64()), (Some(3.31), Some(3.3)));
}

#[test]
fn the_overview_gives_this_installations_recording_target_and_span() {
    let dir = crate::fixture::temp_dir("tools-recording");
    crate::fixture::rich(&dir, POLICY);
    let h = Connection::open(dir.join("history.sqlite")).unwrap();
    let c = ctx(&dir, 10);
    let o = inst::installation_overview(&c, &json!({ "installation": "inst-a" })).unwrap().value;
    let r = &o["recording"];
    assert_eq!((r["enabled"].as_bool(), r["packs"].as_str(), r["system"].as_bool(), r["keep_full_days"].as_u64()), (Some(true), Some("all"), Some(true), Some(7)));
    assert_eq!(r["extrema"]["packs"].as_array().unwrap().iter().map(|p| p["pack"].as_u64().unwrap()).collect::<Vec<_>>(), vec![0, 1]);
    assert!(r["extrema"]["system"]["first_t"].is_string());
    assert!(!o.to_string().contains("Private target"), "another key's target never");
    // no packs, only the master's values
    h.execute("UPDATE meta SET value = '{\"enabled\":true,\"system\":false,\"targets\":{\"inst-a\":{\"packs\":[],\"system\":true}}}' WHERE key = 'settings'", []).unwrap();
    let r = inst::installation_overview(&c, &json!({ "installation": "inst-a" })).unwrap().value["recording"].clone();
    assert_eq!((r["packs"].clone(), r["system"].as_bool()), (json!([]), Some(true)));
}

/// The span of a long recording is two seeks per pack, never a walk over its rows.
#[test]
fn the_recordings_span_costs_two_seeks_whatever_its_length() {
    let dir = crate::fixture::temp_dir("tools-span-seek");
    crate::fixture::rich(&dir, POLICY);
    let h = Connection::open(dir.join("history.sqlite")).unwrap();
    let tx = h.unchecked_transaction().unwrap();
    for i in 0..30_000i64 {
        tx.execute("INSERT INTO pack(site, pack, t, session, n) VALUES (1, 0, ?1, 1, 1)", [-1_000_000 - i]).unwrap();
    }
    tx.commit().unwrap();
    for sql in [inst::Q_PACK_FIRST, inst::Q_PACK_LAST] {
        let mut st = h.prepare(sql).unwrap();
        let t: i64 = st.query_row(params![1, 0], |r| r.get(0)).unwrap();
        assert!(t == -1_000_000 - 29_999 || t > 0, "{t}");
        assert!(st.get_status(rusqlite::StatementStatus::VmStep) < 100, "{sql}");
    }
    for sql in [inst::Q_SYSTEM_FIRST, inst::Q_SYSTEM_LAST] {
        let mut st = h.prepare(sql).unwrap();
        st.query_row([1], |r| r.get::<_, i64>(0)).unwrap();
        assert!(st.get_status(rusqlite::StatementStatus::VmStep) < 100, "{sql}");
    }
    let o = inst::installation_overview(&ctx(&dir, 10), &json!({ "installation": "inst-a" })).unwrap().value;
    assert_eq!(o["recording"]["extrema"]["packs"][0]["first_t"], crate::mcp::out::t(-1_000_000 - 29_999));
}

#[test]
fn a_snapshot_names_the_patch_it_was_read_under() {
    let dir = crate::fixture::temp_dir("tools-read-under");
    crate::fixture::rich(&dir, POLICY);
    let m = Connection::open(dir.join("maintenance.sqlite")).unwrap();
    let c = ctx(&dir, 10);
    // the fixture's patch text is not in the writer's shape: nothing of it
    let list = inst::parameter_snapshots(&c, &json!({ "installation": "inst-a" })).unwrap().value;
    assert!(list["snapshots"].as_array().unwrap().iter().all(|s| s["read_under"].is_null()));
    let ok = json!({ "source": "master", "role": "master", "release": "EMU1101-EXT Full 1.6.8", "caps": { "version": [1, 6], "flags": 254, "read_caps": 127 }, "at": 5 });
    let old = json!({ "source": "flash", "role": "pack", "release": "EMU1101-EXT Light 1.5.4", "caps": { "version": [1, 5] } });
    m.execute("UPDATE param_snapshots SET patch = ?1 WHERE address = 0", [ok.to_string()]).unwrap();
    m.execute("UPDATE param_snapshots SET patch = ?1 WHERE address = 1", [old.to_string()]).unwrap();
    let list = inst::parameter_snapshots(&c, &json!({ "installation": "inst-a" })).unwrap().value;
    let items = list["snapshots"].as_array().unwrap();
    let zero = items.iter().find(|s| s["address"] == 0).unwrap();
    assert_eq!(zero["read_under"]["release"], "EMU1101-EXT Full 1.6.8");
    assert_eq!(zero["read_under"]["image_flags"], 254);
    let one = items.iter().find(|s| s["address"] == 1).unwrap();
    assert_eq!((one["read_under"]["patch_version"].as_str(), one["read_under"]["image_flags"].is_null()), (Some("1.5"), true), "an old proof without flags");
    let cmp = inst::parameter_snapshot(&c, &json!({ "installation": "inst-a", "id": zero["id"], "compare_to": one["id"] })).unwrap().value;
    assert_eq!((cmp["snapshot"]["read_under"]["source"].as_str(), cmp["compare_to"]["read_under"]["source"].as_str()), (Some("master"), Some("flash")));
}

/// Overlapping intervals of one key count once in the duration, each in the count; an open one runs to the end of the
/// range; pages go by pack and keep their filters.
#[test]
fn the_events_summary_unites_overlapping_intervals_per_pack_and_key() {
    let dir = crate::fixture::temp_dir("tools-ev-summary");
    let base = crate::fixture::rich(&dir, POLICY);
    {
        let h = Connection::open(dir.join("history.sqlite")).unwrap();
        h.execute_batch("DELETE FROM events;").unwrap();
        for (pack, key, sev, start, end) in [
            (0, "alarm.ev1.b1", "warning", base, Some(base + 600_000)),
            (0, "alarm.ev1.b1", "warning", base + 300_000, Some(base + 900_000)),
            // begins before the range: only its part inside counts
            (0, "alarm.ev1.b1", "warning", base - 600_000, Some(base + 60_000)),
            (0, "alarm.ev1.b2", "protection", base + 1_000_000, None),
            (1, "alarm.ev1.b1", "warning", base + 100_000, Some(base + 200_000)),
            (1, "Private event key", "Private severity", base, Some(base + 1000)),
        ] {
            h.execute("INSERT INTO events(session, pack, key, severity, start, end) VALUES(1, ?1, ?2, ?3, ?4, ?5)", params![pack, key, sev, start, end]).unwrap();
        }
    }
    let c = ctx(&dir, 10);
    let to = base + 3_600_000;
    let args = json!({ "installation": "inst-a", "from": t(base), "to": t(to) });
    let v = rec::events_summary(&c, &args).unwrap().value;
    let p0 = &v["packs"][0];
    assert_eq!(p0["pack"], 0);
    let b1 = p0["keys"].as_array().unwrap().iter().find(|k| k["key"] == "alarm.ev1.b1").unwrap();
    assert_eq!((b1["count"].as_u64(), b1["duration_s"].as_i64(), b1["open_at_end"].as_bool()), (Some(3), Some(900), Some(false)), "the union, clipped to the range");
    let b2 = p0["keys"].as_array().unwrap().iter().find(|k| k["key"] == "alarm.ev1.b2").unwrap();
    assert_eq!((b2["count"].as_u64(), b2["duration_s"].as_i64(), b2["open_at_end"].as_bool(), b2["severity"].as_str()), (Some(1), Some((to - base - 1_000_000) / 1000), Some(true), Some("protection")));
    assert!(b2["help_id"].is_string());
    let unknown = v["packs"][1]["keys"].as_array().unwrap().iter().find(|k| k["key"] == "unknown").unwrap();
    assert_eq!((unknown["severity"].as_str(), unknown["help_id"].is_null()), (Some("unknown"), true));
    assert!(!v.to_string().contains("Private"));
    // by severity, a page per pack, the filters bound to the cursor
    let mut a = json!({ "installation": "inst-a", "from": t(base), "to": t(to), "severity": "warning", "limit": 1 });
    let p1 = rec::events_summary(&c, &a).unwrap().value;
    assert_eq!((p1["packs"].as_array().unwrap().len(), p1["packs"][0]["keys"].as_array().unwrap().len()), (1, 1));
    a["cursor"] = p1["cursor"].clone();
    let p2 = rec::events_summary(&c, &a).unwrap().value;
    assert_eq!((p2["packs"][0]["pack"].as_u64(), p2["cursor"].is_null()), (Some(1), true));
    a["severity"] = json!("fault");
    assert_eq!(rec::events_summary(&c, &a).err().unwrap().code, Code::InvalidArgument);
    // at most 31 days
    let long = json!({ "installation": "inst-a", "from": t(base - 32 * 86_400_000), "to": t(base) });
    assert_eq!(rec::events_summary(&c, &long).err().unwrap().field, Some("to"));
}

/// The page limit is reached before the next pack is read: its size never fails the page before it.
#[test]
fn the_events_summary_stops_at_its_page_before_reading_the_next_pack() {
    let dir = crate::fixture::temp_dir("tools-ev-cap");
    let base = crate::fixture::rich(&dir, POLICY);
    {
        let h = Connection::open(dir.join("history.sqlite")).unwrap();
        let tx = h.unchecked_transaction().unwrap();
        tx.execute_batch("DELETE FROM events;").unwrap();
        tx.execute("INSERT INTO events(session, pack, key, severity, start, end) VALUES (1, 0, 'alarm.ev1.b1', 'warning', ?1, ?2)", params![base, base + 1000]).unwrap();
        for i in 0..100_001i64 {
            tx.execute("INSERT INTO events(session, pack, key, severity, start, end) VALUES (1, 1, 'alarm.ev1.b1', 'warning', ?1, ?2)", params![base + i, base + i + 1]).unwrap();
        }
        tx.commit().unwrap();
    }
    let c = ctx(&dir, 30);
    let mut args = json!({ "installation": "inst-a", "from": t(base), "to": t(base + 3_600_000), "limit": 1 });
    let v = rec::events_summary(&c, &args).unwrap().value;
    assert_eq!((v["packs"][0]["pack"].as_u64(), v["cursor"].is_string()), (Some(0), true));
    args["cursor"] = v["cursor"].clone();
    assert_eq!(rec::events_summary(&c, &args).err().unwrap().code, Code::RangeTooLarge, "the cap applies on pack 1's own page");
}

/// An open event lasts only as far as its session was recorded (or now), never to a future end of the range; it is
/// still open at the end.
#[test]
fn an_open_event_lasts_only_as_far_as_its_session() {
    let dir = crate::fixture::temp_dir("tools-ev-open");
    let base = crate::fixture::rich(&dir, POLICY);
    let session_end = base + 7_200_000;
    {
        let h = Connection::open(dir.join("history.sqlite")).unwrap();
        h.execute_batch("DELETE FROM events;").unwrap();
        h.execute("INSERT INTO events(session, pack, key, severity, start, end) VALUES (1, 0, 'alarm.ev1.b2', 'protection', ?1, NULL)", [base]).unwrap();
    }
    let c = ctx(&dir, 10);
    // the range reaches ten days after the session ended
    let v = rec::events_summary(&c, &json!({ "installation": "inst-a", "from": t(base), "to": t(base + 10 * 86_400_000) })).unwrap().value;
    let k = &v["packs"][0]["keys"][0];
    assert_eq!((k["duration_s"].as_i64(), k["open_at_end"].as_bool()), (Some((session_end - base) / 1000), Some(false)), "its session never reached the end");
}

/// An open event of a session that stopped recording ends where the session did, in finding the packs, choosing the
/// events and summing them: a range wholly after it sees nothing, and before a later interval of the same key it takes
/// nothing away; it is not open at the end of a range its session never reached.
#[test]
fn an_open_event_of_a_dead_session_has_one_end_everywhere() {
    let dir = crate::fixture::temp_dir("tools-ev-dead");
    let base = crate::fixture::rich(&dir, POLICY);
    let session_end = base + 7_200_000;
    {
        let h = Connection::open(dir.join("history.sqlite")).unwrap();
        h.execute_batch("DELETE FROM events;").unwrap();
        h.execute("INSERT INTO events(session, pack, key, severity, start, end) VALUES (1, 0, 'alarm.ev1.b2', 'protection', ?1, NULL)", [base]).unwrap();
    }
    let c = ctx(&dir, 10);
    let after = json!({ "installation": "inst-a", "from": t(session_end + 3_600_000), "to": t(session_end + 7_200_000) });
    let v = rec::events_summary(&c, &after).unwrap().value;
    assert_eq!(v["packs"], json!([]), "a range after the session's end: {v}");
    {
        let h = Connection::open(dir.join("history.sqlite")).unwrap();
        h.execute("INSERT INTO events(session, pack, key, severity, start, end) VALUES (2, 0, 'alarm.ev1.b2', 'protection', ?1, ?2)", params![session_end + 4_000_000, session_end + 4_600_000]).unwrap();
        h.execute("UPDATE sessions SET site = 'inst-a', last = ?1 WHERE id = 2", [session_end + 9_000_000]).unwrap();
    }
    let v = rec::events_summary(&c, &after).unwrap().value;
    let k = &v["packs"][0]["keys"][0];
    assert_eq!((k["count"].as_u64(), k["duration_s"].as_i64()), (Some(1), Some(600)), "the dead session's event takes nothing away: {v}");
    // a range reaching past the session's end: counted to it, not open at the range's end
    let over = json!({ "installation": "inst-a", "from": t(base), "to": t(session_end + 600_000) });
    let k = rec::events_summary(&c, &over).unwrap().value["packs"][0]["keys"][0].clone();
    assert_eq!((k["duration_s"].as_i64(), k["open_at_end"].as_bool(), k["open_when_last_seen"].as_bool()), (Some((session_end - base) / 1000), Some(false), Some(true)));
}

#[test]
fn summary_rejects_an_inverted_interval_before_counting_or_joining() {
    let dir = crate::fixture::temp_dir("tools-ev-skew");
    let base = crate::fixture::rich(&dir, POLICY);
    let h = Connection::open(dir.join("history.sqlite")).unwrap();
    // A delayed system row can leave the recording horizon behind the alarm's source time.
    h.execute_batch("DELETE FROM events;").unwrap();
    h.execute("UPDATE sessions SET last = ?1 WHERE id = 1", [base + 600_000]).unwrap();
    h.execute("INSERT INTO events(session, pack, key, severity, start, end) VALUES
        (1, 0, 'alarm.ev1.b2', 'protection', ?1, NULL),
        (1, 1, 'alarm.ev1.b2', 'protection', ?1, NULL),
        (1, 0, 'alarm.ev1.b2', 'protection', ?2, ?3)", params![base + 660_000, base + 780_000, base + 810_000]).unwrap();
    let v = rec::events_summary(&ctx(&dir, 10), &json!({ "installation": "inst-a", "from": t(base), "to": t(base + 900_000) })).unwrap().value;
    let k = &v["packs"][0]["keys"][0];
    assert_eq!((k["count"].as_u64(), k["duration_s"].as_i64()), (Some(1), Some(30)));
    assert_eq!(v["packs"].as_array().unwrap().len(), 1);
}

#[test]
fn summary_boundaries_and_last_observation_are_explicit() {
    let dir = crate::fixture::temp_dir("tools-ev-edges");
    crate::fixture::rich(&dir, POLICY);
    let h = Connection::open(dir.join("history.sqlite")).unwrap();
    let to = chrono::Utc::now().timestamp_millis();
    let from = to - 60_000;
    h.execute_batch("DELETE FROM events;").unwrap();
    h.execute("UPDATE sessions SET last = ?1 WHERE id = 1", [to - 2_000]).unwrap();
    h.execute("INSERT INTO events(session, pack, key, severity, start, end) VALUES
        (1, 0, 'alarm.ev1.b2', 'protection', ?1 - 1000, ?1),
        (1, 1, 'alarm.ev1.b2', 'protection', ?1, NULL),
        (1, 2, 'alarm.ev1.b2', 'protection', ?2, ?2 + 1000),
        (1, 3, 'alarm.ev1.b2', 'protection', ?1, ?2)", params![from, to]).unwrap();
    let v = rec::events_summary(&ctx(&dir, 10), &json!({ "installation": "inst-a", "from": t(from), "to": t(to) })).unwrap().value;
    let rows: Vec<_> = v["packs"].as_array().unwrap().iter().map(|p| {
        let k = &p["keys"][0];
        json!([p["pack"], k["duration_s"], k["open_at_end"], k["open_when_last_seen"]])
    }).collect();
    assert_eq!(json!(rows), json!([[1, 58, false, true], [2, 0, true, false], [3, 60, false, false]]));
    let guide = include_str!("../guide.md");
    assert!(guide.contains("ending exactly at `from`") && guide.contains("starting exactly at `to`"));
}

#[test]
fn summary_guide_explains_active_at_last_observation() {
    let guide = include_str!("../guide.md");
    assert!(guide.contains("`open_when_last_seen` means the alarm was still active at the last observation"));
}

pub(crate) mod firmware_state {
    use super::*;
    use crate::mcp::tools::firmware;

    fn run(dir: &std::path::Path) -> Value {
        firmware::firmware_state(&ctx(dir, 10), &json!({ "installation": "inst-a" })).unwrap().value
    }

    fn fixture(name: &str) -> (std::path::PathBuf, Connection) {
        let dir = crate::fixture::temp_dir(name);
        crate::fixture::rich(&dir, POLICY);
        let m = Connection::open(dir.join("maintenance.sqlite")).unwrap();
        (dir, m)
    }

    #[test]
    fn evidence_of_a_board_with_the_same_suffix_is_another_boards() {
        let (dir, m) = fixture("fw-suffix");
        // the proof names a board whose serial ends like the current one's
        m.execute("UPDATE patch_proof SET bms_serial = 'OTHER0006789' WHERE address = 0", []).unwrap();
        m.execute("UPDATE firmware_seen SET ext_state = NULL, oem_major = NULL WHERE address = 0", []).unwrap();
        m.execute("UPDATE param_snapshots SET patch = NULL", []).unwrap();
        let p = &run(&dir)["places"][0];
        assert_eq!((p["proof"]["board"].as_str(), p["summary"]["basis"].as_str()), (Some("previous"), Some("none")));
        assert_eq!(p["proof"]["release"], "EMU1101-EXT Full 1.6.8");
    }

    #[test]
    fn a_mismatched_tuple_is_not_listed() {
        let (dir, m) = fixture("fw-tuple");
        // the listed ID with another base
        m.execute("UPDATE firmware_seen SET base_minor = 5 WHERE address = 0", []).unwrap();
        let p = &run(&dir)["places"][0];
        assert_eq!((p["observed"]["ext"]["release"].is_null(), p["observed"]["ext"]["build_id"].is_null(), p["observed"]["ext"]["build_ref"].as_str()), (true, true, Some("unlisted-1")));
        assert_eq!(p["summary"]["release"], Value::Null);
        assert!(p["conflicts"].as_array().unwrap().iter().any(|c| c == "observed_vs_proof"));
    }

    #[test]
    fn a_changed_board_moves_its_evidence_to_the_earlier_ones() {
        let (dir, m) = fixture("fw-changed");
        let fw = run(&dir);
        let p = &fw["places"][1];
        assert_eq!(p["earlier_boards"].as_array().unwrap().len(), 1);
        assert_eq!((p["earlier_boards"][0]["board"].as_str(), p["earlier_boards"][0]["oem"]["version"].as_str()), (Some("unclear"), Some("16.05")));
        assert_eq!(p["earlier_boards_more"], false);
        for i in 0..6 {
            m.execute("INSERT INTO firmware_seen(installation, address, board, oem_major, oem_minor, oem_at) VALUES ('inst-a', 1, ?1, 16, 6, ?2)", params![100 + i, i]).unwrap();
        }
        let p = &run(&dir)["places"][1];
        assert_eq!((p["earlier_boards"].as_array().unwrap().len(), p["earlier_boards_more"].as_bool()), (4, Some(true)));
    }

    #[test]
    fn a_log_never_becomes_the_running_firmware() {
        let (dir, m) = fixture("fw-log");
        m.execute_batch(
            "DELETE FROM firmware_seen WHERE address = 0; DELETE FROM patch_proof; UPDATE param_snapshots SET patch = NULL;
             INSERT INTO logs(installation, address, at, kind, result, file, release) VALUES ('inst-a', 0, 9999999999999, 'flash', 'failed', 'x.log', 'EMU1101-EXT Full 1.6.8'),
               ('inst-a', 2, 9999999999999, 'flash', 'ok', 'y.log', 'EMU1101-EXT Full 1.6.8');",
        )
        .unwrap();
        let fw = run(&dir);
        let p = &fw["places"][0];
        assert_eq!((p["flash_logs"]["last_result"].as_str(), p["summary"]["release"].is_null(), p["summary"]["basis"].as_str()), (Some("failed"), true, Some("none")));
        // a successful transfer is no running firmware either
        assert_eq!(fw["places"][2]["summary"]["basis"], "none");
    }

    #[test]
    fn a_later_flash_without_an_ext_read_back_and_a_negative_without_numbers() {
        let (dir, m) = fixture("fw-negative");
        // after a flash only the OEM half came back: the old EXT is gone; the stored proof stands until something else
        m.execute("UPDATE firmware_seen SET ext_state = NULL, ext_format = NULL WHERE address = 0", []).unwrap();
        m.execute("UPDATE param_snapshots SET patch = NULL", []).unwrap();
        let p = &run(&dir)["places"][0];
        assert_eq!((p["observed"]["ext"].is_null(), p["summary"]["basis"].as_str(), p["summary"]["oem_version"].as_str()), (true, Some("proof"), Some("16.06")));
        // a negative without numbers overrides the proof
        m.execute("UPDATE firmware_seen SET ext_state = 'negative', ext_at = 5 WHERE address = 0", []).unwrap();
        let p = &run(&dir)["places"][0];
        assert_eq!(p["observed"]["ext"]["state"], "negative");
        assert!(p["observed"]["ext"].get("patch_major").is_none());
        assert_eq!((p["summary"]["basis"].as_str(), p["summary"]["release"].is_null()), (Some("observed"), true));
        assert!(p["conflicts"].as_array().unwrap().iter().any(|c| c == "observed_vs_proof"));
    }

    /// A board read under EXT, then flashed with only the OEM half read back: the read's patch stays shown, marked as
    /// from before the image changed, and no longer makes the summary; a proof from after the flash does.
    #[test]
    fn a_read_from_before_a_flash_never_makes_the_summary() {
        let (dir, m) = fixture("fw-before-flash");
        let patch = json!({ "source": "master", "role": "master", "release": "EMU1101-EXT Full 1.6.8", "caps": { "version": [1, 6], "flags": 254, "read_caps": 127 } });
        m.execute("UPDATE param_snapshots SET patch = ?1 WHERE address = 0", [patch.to_string()]).unwrap();
        let read_at: i64 = m.query_row("SELECT MAX(at) FROM param_snapshots WHERE address = 0 AND kind IN ('read', 'written')", [], |r| r.get(0)).unwrap();
        // the flash began after the read: the row holds only the OEM read-back and the boundary
        m.execute("DELETE FROM patch_proof", []).unwrap();
        m.execute(
            "UPDATE firmware_seen SET ext_state = NULL, ext_format = NULL, can_code = NULL, can_at = NULL, oem_at = ?1, image_at = ?2 WHERE address = 0",
            params![read_at + 2000, read_at + 1000],
        )
        .unwrap();
        let p = &run(&dir)["places"][0];
        assert_eq!((p["summary"]["basis"].as_str(), p["summary"]["release"].is_null(), p["summary"]["oem_version"].as_str()), (Some("observed"), true, Some("16.06")));
        assert_eq!((p["parameter_read"]["before_image_change"].as_bool(), p["parameter_read"]["t"].is_string()), (Some(true), true));
        assert!(p["conflicts"].as_array().unwrap().iter().any(|c| c == "parameter_read_before_flash"));
        // a proof set after the flash counts
        m.execute("INSERT INTO patch_proof VALUES('inst-a', 0, 'SYN123456789', 'EMU1101-EXT Full 1.6.8', 'flash', ?1)", [read_at + 3000]).unwrap();
        let p = &run(&dir)["places"][0];
        assert_eq!((p["summary"]["basis"].as_str(), p["summary"]["release"].as_str()), (Some("proof"), Some("EMU1101-EXT Full 1.6.8")));
        // the read's time is the snapshot's own
        assert_eq!(p["parameter_read"]["t"], crate::mcp::out::t(read_at));
    }

    /// A file from before step 16 (no image boundary): an EXT read at 10, then a successful OEM flash logged at 20. The
    /// log is the boundary: the read no longer makes the summary, before and after an OEM-only observation.
    #[test]
    fn an_upgraded_history_takes_a_later_flash_log_as_the_boundary() {
        let (dir, m) = fixture("fw-upgraded");
        let patch = json!({ "source": "live", "role": "pack", "release": "EMU1101-EXT Full 1.6.8", "caps": { "version": [1, 6], "flags": 254, "read_caps": 127 } });
        m.execute_batch("DELETE FROM firmware_seen; DELETE FROM patch_proof; DELETE FROM logs; DELETE FROM param_snapshots WHERE address <> 0;").unwrap();
        m.execute("UPDATE param_snapshots SET at = 10 + id, patch = ?1 WHERE address = 0", [patch.to_string()]).unwrap();
        m.execute("INSERT INTO logs(installation, address, at, kind, result, file, release) VALUES ('inst-a', 0, 1000, 'flash', 'ok', 'x.log', '16.06.13')", []).unwrap();
        let check = |dir: &std::path::Path| {
            let p = run(dir)["places"][0].clone();
            assert_ne!(p["summary"]["basis"], "parameter_read", "{p}");
            assert_eq!(p["parameter_read"]["before_image_change"], true);
            assert!(p["conflicts"].as_array().unwrap().iter().any(|c| c == "parameter_read_before_flash"));
        };
        check(&dir);
        // a scan after the upgrade fills only the OEM half, without a boundary
        m.execute("INSERT INTO firmware_seen(installation, address, board, oem_major, oem_minor, oem_at, oem_seq, oem_source) VALUES ('inst-a', 0, 1, 16, 6, 2000, 1, 'scan')", []).unwrap();
        check(&dir);
    }

    /// The proof a flash or recovery writes has the boundary's own time (`replace_image_evidence`): it counts.
    #[test]
    fn the_proof_written_with_the_boundary_counts() {
        let (dir, m) = fixture("fw-proof-boundary");
        m.execute_batch(
            "DELETE FROM logs; UPDATE param_snapshots SET patch = NULL;
             UPDATE firmware_seen SET oem_major = NULL, oem_minor = NULL, oem_at = NULL, can_code = NULL, can_at = NULL, ext_state = NULL, ext_format = NULL, image_at = 5000000 WHERE address = 0;
             UPDATE patch_proof SET at = 5000000 WHERE address = 0;",
        )
        .unwrap();
        let p = &run(&dir)["places"][0];
        assert_eq!((p["summary"]["basis"].as_str(), p["summary"]["release"].as_str(), p["proof"]["before_image_change"].as_bool()), (Some("proof"), Some("EMU1101-EXT Full 1.6.8"), Some(false)));
        m.execute("UPDATE patch_proof SET at = 4999999 WHERE address = 0", []).unwrap();
        let p = &run(&dir)["places"][0];
        assert_eq!((p["summary"]["basis"].as_str(), p["proof"]["before_image_change"].as_bool()), (Some("none"), Some(true)));
    }

    /// The same identity with only another reported revision is listed alike live, stored and in the master read (the
    /// flash crate's tuple), and the revision is reported apart.
    #[test]
    fn a_revision_only_difference_is_listed_alike_everywhere() {
        let (dir, m) = fixture("fw-revision");
        m.execute("UPDATE firmware_seen SET patch_rev = 9 WHERE address = 0", []).unwrap();
        m.execute("UPDATE master_read SET data = json_set(data, '$.patch', '1.6.9') WHERE installation = 'inst-a'", []).unwrap();
        let v = run(&dir);
        let e = &v["places"][0]["observed"]["ext"];
        assert_eq!((e["release"].as_str(), e["patch_rev"].as_u64()), (Some("EMU1101-EXT Full 1.6.8"), Some(9)));
        assert_eq!(v["master"]["release"], "EMU1101-EXT Full 1.6.8");
        let live = crate::catalog::ext_view(&crate::catalog::ExtSeen::Proven(openbms_proto::ExtInfo::parse(&[0x45, 0x58, 0x54, 0x05, 0x10, 0x06, 0x0D, 0x01, 0x06, 0x09, 0xDF, 0xEC, 0x54, 0x1B, 0xB3, 0x19, 0xD0, 0x39, 0xFE, 0x00, 0x7F]).unwrap()), &mut Default::default());
        assert_eq!((live["release"].as_str(), live["patch_rev"].as_u64()), (Some("EMU1101-EXT Full 1.6.8"), Some(9)));
    }

    #[test]
    fn the_result_names_its_installation_for_the_check_before_publishing() {
        let (dir, _m) = fixture("fw-scope");
        let out = firmware::firmware_state(&ctx(&dir, 10), &json!({ "installation": "inst-a" })).unwrap();
        assert_eq!(out.insts, vec!["inst-a".to_string()]);
        let mut c = ctx(&dir, 10);
        c.policy.scope = crate::policy::Scope::Only { installations: ["inst-b".to_string()].into() };
        assert_eq!(firmware::firmware_state(&c, &json!({ "installation": "inst-a" })).err().unwrap().code, Code::UnknownInstallation);
    }

    /// 16 places, each with every kind of evidence: a parameter read with its patch on the current board, a proof,
    /// a hard stop, an open record, a log, a listed (even places) or an unlisted build, four earlier boards of unlisted
    /// builds and more; long serials. Returns the data folder (policy `policy`).
    pub(crate) fn worst(name: &str, policy: &str) -> std::path::PathBuf {
        let dir = crate::fixture::temp_dir(name);
        crate::fixture::rich(&dir, policy);
        let m = Connection::open(dir.join("maintenance.sqlite")).unwrap();
        let tx = m.unchecked_transaction().unwrap();
        tx.execute_batch("DELETE FROM param_snapshots;").unwrap();
        let patch = json!({ "source": "master", "role": "pack", "release": "EMU1101-EXT Full 1.6.8", "caps": { "version": [1, 6], "flags": 254, "read_caps": 127 }, "at": 2 }).to_string();
        tx.execute_batch("DELETE FROM boards; DELETE FROM firmware_seen; DELETE FROM patch_proof; DELETE FROM bootloader_pending; DELETE FROM hard_stop_seen;").unwrap();
        for a in 0..16i64 {
            let serial = format!("SYN-WORST-{a:02}-0000");
            tx.execute("INSERT INTO boards(id, installation, address, bms_serial, first_seen, last_seen, current_at) VALUES (?1, 'inst-a', ?2, ?3, 1, 2, 1)", params![1000 + a, a, serial]).unwrap();
            tx.execute("INSERT INTO patch_proof VALUES('inst-a', ?1, ?2, 'EMU1101-EXT Full 1.6.8', 'flash', 3)", params![a, serial]).unwrap();
            tx.execute("INSERT INTO hard_stop_seen VALUES('inst-a', ?1, ?2, ?3, 1, 4)", params![a, 1000 + a, serial]).unwrap();
            tx.execute("INSERT INTO bootloader_pending(endpoint, pack, release, since, bms_serial, installation) VALUES('x', ?1, 'EMU1101-EXT Full 1.6.8', 5, ?2, 'inst-a')", params![a, serial]).unwrap();
            tx.execute("INSERT INTO logs(installation, address, at, kind, result, file, release) VALUES ('inst-a', ?1, 6, 'flash', 'ok', ?2, 'EMU1101-EXT Full 1.6.8')", params![a, format!("w{a}.log")]).unwrap();
            tx.execute("INSERT INTO param_snapshots(installation, address, bms_serial, at, kind, block, patch) VALUES ('inst-a', ?1, ?2, 7, 'read', ?3, ?4)", params![a, serial, crate::fixture::param_block(a as u8, [0xFF; 8]), patch]).unwrap();
            for (k, board) in [1000 + a, 2000 + a, 3000 + a, 4000 + a, 5000 + a, 6000 + a].into_iter().enumerate() {
                tx.execute(
                    "INSERT INTO firmware_seen(installation, address, board, oem_major, oem_minor, oem_at, oem_source, can_code, can_at, ext_state, ext_format, base_major, base_minor,
                       base_rev, patch_major, patch_minor, patch_rev, build_id, image_flags, read_caps, ext_at, ext_source)
                     VALUES ('inst-a', ?1, ?2, 255, 99, ?3, 'master_profile', 1, ?3, 'proven', 5, 255, 255, 254, 255, 255, 255, ?4, 255, 127, ?3, 'master_profile')",
                    params![a, board, 9_999_999_999_999i64 - k as i64, format!("{:016x}", board * 7919)],
                )
                .unwrap();
            }
            if a % 2 == 0 {
                // the current board runs a listed build
                tx.execute("UPDATE firmware_seen SET base_major = 16, base_minor = 6, base_rev = 13, patch_major = 1, patch_minor = 6, patch_rev = 8, build_id = 'dfec541bb319d039', image_flags = 254 WHERE board = ?1", [1000 + a]).unwrap();
            }
        }
        tx.commit().unwrap();
        dir
    }

    #[test]
    fn the_worst_case_fits() {
        let dir = worst("fw-size", POLICY);
        let v = run(&dir);
        assert_eq!(v["places"].as_array().unwrap().len(), 16);
        let p = &v["places"][0];
        assert_eq!((p["parameter_read"]["release"].as_str(), p["observed"]["ext"]["release"].as_str()), (Some("EMU1101-EXT Full 1.6.8"), Some("EMU1101-EXT Full 1.6.8")));
        assert!(v["places"][1]["observed"]["ext"]["build_ref"].is_string());
        assert_eq!(v["places"][15]["earlier_boards"].as_array().unwrap().len(), 4);
        crate::mcp::size::assert_fits("firmware_state", &v);
    }
}

/// The report's extras: rest and balancing row counts per day, the quarter-hour maxima on request (bound into the
/// cursor), and the UI's verdict per pack (trend, flags, comparisons that could not be made) over the whole selected
/// cohort on the first page only.
#[test]
fn the_health_report_gives_counts_slots_and_the_cohorts_verdict() {
    let dir = crate::fixture::temp_dir("tools-health-extras");
    let base = crate::fixture::rich(&dir, POLICY);
    let c = ctx(&dir, 30);
    let args = json!({ "installation": "inst-a", "from": t(base - 2 * 86_400_000), "to": t(base + 7_200_000) });
    let v = analysis::health_report(&c, &args).unwrap().value;
    let day = v["packs"][1]["days"].as_array().unwrap().iter().find(|d| d["rows"].as_u64() > Some(100)).unwrap().clone();
    assert!(day["rest_rows"].is_u64() && day["bal_n"].as_u64() > Some(0) && day["bal_rows"] == day["bal_n"], "{day}");
    assert!(day.get("temp_slots").is_none(), "only on request");
    // the cohort's verdict: both packs, as packRows gives it for the whole period
    let a = v["assessment"].as_array().unwrap();
    assert_eq!(a.iter().map(|x| x["pack"].clone()).collect::<Vec<_>>(), vec![json!(0), json!(1)]);
    let h = Connection::open(dir.join("history.sqlite")).unwrap();
    let all = crate::query::health::local_days(base - 2 * 86_400_000, base + 7_200_000 + 1);
    let r = crate::query::health::report_packs(&h, "inst-a", &all, &[], Some(&[0, 1])).unwrap();
    let want = crate::derive::report::pack_rows(&r.packs);
    assert_eq!(a[1]["unrated"], json!(want[1].unrated));
    assert_eq!(a[0]["temp_max_c"], json!(want[0].temp_max));
    // the slots on request, bound into the cursor: a continuation without them is refused
    let mut s = args.clone();
    s["temp_slots"] = json!(true);
    s["packs"] = json!([0]);
    let v = analysis::health_report(&c, &s).unwrap().value;
    let slots = v["packs"][0]["days"].as_array().unwrap().iter().find(|d| d["rows"].as_u64() > Some(100)).unwrap()["temp_slots"].clone();
    assert!(slots.as_array().is_some_and(|x| x.len() >= 92 && x.iter().any(|y| y.as_f64() == Some(21.5))), "{slots}");
    let mut long = s.clone();
    long["from"] = json!(t(base - 200 * 86_400_000));
    Connection::open(dir.join("history.sqlite")).unwrap().execute("UPDATE sessions SET first = ?1 WHERE id = 1", [base - 201 * 86_400_000]).unwrap();
    let first = analysis::health_report(&c, &long).unwrap().value;
    crate::mcp::size::assert_fits("health_report", &first);
    let cur = first["cursor"].as_str().unwrap().to_string();
    let mut next = long.clone();
    next["cursor"] = json!(cur);
    let page2 = analysis::health_report(&c, &next).unwrap().value;
    assert_eq!(page2["assessment"], Value::Null, "the verdict on the first page only");
    next["temp_slots"] = json!(false);
    assert_eq!(analysis::health_report(&c, &next).err().map(|e| e.field), Some(Some("cursor")));
}

/// The step 5 columns reach the tools: shares of the switches and states (null where nothing was counted), the port
/// voltage, last values, the master's DVL and flags; rows from before have none; the stored resolution decides.
#[test]
fn the_state_columns_are_exposed() {
    let dir = crate::fixture::temp_dir("tools-state-columns");
    let base = crate::fixture::rich(&dir, POLICY);
    let h = Connection::open(dir.join("history.sqlite")).unwrap();
    // pack 0's last two hours: 4 status rows, charge MOSFET on in 3, discharge in 1; charging 2, standby 2; port 53.10 V
    h.execute(
        "UPDATE pack SET res = 0, sw_n = 4, sw_dis = 1, sw_chg = 3, sw_lim = 0, sw_heat = 0, st_n = 4, st_dis = 0, st_chg = 2, st_standby = 2, st_off = 0,
           port_sum = 5310, port_n = 1, full_last = 28050, soh_last = 995, e_chg_last = 12345, e_dis_last = NULL WHERE pack = 0 AND t >= ?1",
        [base],
    )
    .unwrap();
    h.execute("UPDATE system SET res = 0, dvl_sum = 4480, dvl_n = 1, sf_n = 1, sf_chg_ok = 1, sf_dis_ok = 0, sf_fault = 0 WHERE t >= ?1", [base]).unwrap();
    let c = ctx(&dir, 10);
    let lv = rec::latest_values(&c, &json!({ "installation": "inst-a" })).unwrap().value;
    let p0 = &lv["packs"][0];
    assert_eq!((p0["mos_charge_on_pct"].clone(), p0["mos_discharge_on_pct"].clone(), p0["state_charging_pct"].clone(), p0["state_standby_pct"].clone()), (json!(75.0), json!(25.0), json!(50.0), json!(50.0)));
    assert_eq!((p0["port_voltage_v"].clone(), p0["full_ah_last"].clone(), p0["soh_pct_last"].clone(), p0["energy_charged_kwh_last"].clone(), p0["energy_discharged_kwh_last"].clone()),
        (json!(53.1), json!(280.5), json!(99.5), json!(1234.5), Value::Null));
    assert_eq!(lv["packs"][1]["mos_charge_on_pct"], Value::Null, "rows from before have none");
    assert_eq!((lv["system"]["dvl_v"].clone(), lv["system"]["charge_allowed_pct"].clone(), lv["system"]["discharge_allowed_pct"].clone()), (json!(44.8), json!(100.0), json!(0.0)));
    let range = json!({ "installation": "inst-a", "from": t(base), "to": t(base + 600_000) });
    let mut a = range.clone();
    a["pack"] = json!(0);
    let rows = rec::history_rows(&c, &a).unwrap().value;
    assert_eq!((rows["rows"][0]["mos_charge_on_pct"].clone(), rows["rows"][0]["switch_rows"].clone(), rows["rows"][0]["resolution"].clone()), (json!(75.0), json!(4), json!("raw")));
    let sys = rec::system_rows(&c, &range).unwrap().value;
    assert_eq!((sys["rows"][0]["dvl_v"].clone(), sys["rows"][0]["comm_fault_pct"].clone(), sys["rows"][0]["resolution"].clone()), (json!(44.8), json!(0.0), json!("raw")));
    let mut s = range.clone();
    s["packs"] = json!([0]);
    s["metrics"] = json!(["mos_charge_on_pct", "state_standby_pct", "port_voltage_v", "full_ah_last", "soh_pct_last", "energy_charged_kwh_last", "limiter_on_pct", "heater_on_pct",
        "mos_discharge_on_pct", "state_charging_pct", "state_discharging_pct", "state_off_pct", "energy_discharged_kwh_last"]);
    s["system_metrics"] = json!(["dvl_v", "charge_allowed_pct", "discharge_allowed_pct", "comm_fault_pct"]);
    s["max_points"] = json!(10);
    let v = rec::history_series(&c, &s).unwrap().value;
    let m = &v["packs"]["0"];
    assert!(m["mos_charge_on_pct"].as_array().unwrap().iter().any(|x| x == &json!(75.0)), "{m}");
    assert!(m["full_ah_last"].as_array().unwrap().iter().any(|x| x == &json!(280.5)));
    assert!(v["system"]["dvl_v"].as_array().unwrap().iter().any(|x| x == &json!(44.8)));
    assert!(v["system"]["charge_allowed_pct"].as_array().unwrap().iter().any(|x| x == &json!(100.0)));
    let d = rec::daily_summary(&c, &json!({ "installation": "inst-a", "from": t(base - 86_400_000), "to": t(base + 7_200_000), "packs": [0] })).unwrap().value;
    let day = d["days"].as_array().unwrap().iter().rev().find(|x| !x["full_ah_end"].is_null()).unwrap().clone();
    assert_eq!((day["full_ah_end"].clone(), day["soh_end_pct"].clone()), (json!(280.5), json!(99.5)));
    assert!(day["full_ah_end_t_ms"].as_i64().is_some_and(|x| x >= base));
}

/// A place with a current board is part of the bank whether it is recorded or assigned a cell type or not: a
/// recording filtered to some packs never gets the whole bank's headroom beside the master's limits (review C4).
#[test]
fn cell_limits_count_every_current_board_for_the_bank() {
    let dir = crate::fixture::temp_dir("tools-cell-cohort");
    crate::fixture::rich(&dir, POLICY);
    let m = Connection::open(dir.join("maintenance.sqlite")).unwrap();
    m.execute("DELETE FROM place WHERE installation = 'inst-a' AND address = 1", []).unwrap();
    m.execute("DELETE FROM boards WHERE installation = 'inst-a' AND address = 2", []).unwrap();
    let h = Connection::open(dir.join("history.sqlite")).unwrap();
    h.execute_batch("DELETE FROM pack WHERE pack = 1; DELETE FROM site_packs WHERE pack = 1;").unwrap();
    let v = analysis::cell_limits(&ctx(&dir, 10), &json!({ "installation": "inst-a" })).unwrap().value;
    assert_eq!(v["packs"].as_array().unwrap().iter().map(|p| p["pack"].clone()).collect::<Vec<_>>(), vec![json!(0), json!(1)], "pack 1's current board counts");
    assert_eq!((v["headroom"].clone(), v["reason"].clone()), (Value::Null, json!("no_cell_type")));
    // the master counts three packs (itself and two slaves): two places are not its bank
    m.execute("INSERT INTO maint_expected VALUES('inst-a', 1, 2, 1)", []).unwrap();
    let v = analysis::cell_limits(&ctx(&dir, 10), &json!({ "installation": "inst-a" })).unwrap().value;
    assert_eq!(v["reason"], json!("not_the_bank"));
}

/// The inputs are the current board's only: a row recorded while another board was seen at the place since this one
/// first appeared is unclear, and a block only when its serial names this board alone (an alias another board of the
/// place also has is not enough) (review C3).
#[test]
fn cell_limits_attribute_rows_and_blocks_to_the_current_board_only() {
    let dir = crate::fixture::temp_dir("tools-cell-board");
    let base = crate::fixture::rich(&dir, POLICY);
    let m = Connection::open(dir.join("maintenance.sqlite")).unwrap();
    let c = ctx(&dir, 10);
    let v = analysis::cell_limits(&c, &json!({ "installation": "inst-a" })).unwrap().value;
    assert_eq!(v["packs"][0]["row"]["board"], "current");
    // another board was at place 0 until after its latest row (board 1 came back since, without a row of its own)
    m.execute("INSERT INTO boards(id, installation, address, bms_serial, first_seen, last_seen, current_at) VALUES(9, 'inst-a', 0, 'OTHER0000009', 2, ?1, 0)", [base + 7_300_000]).unwrap();
    let v = analysis::cell_limits(&c, &json!({ "installation": "inst-a" })).unwrap().value;
    assert_eq!(v["packs"][0]["row"]["board"], "unclear");
    // place 1: an earlier board whose serial is also an alias of the current one; its newer block is not the current's
    m.execute("INSERT INTO boards(id, installation, address, bms_serial, first_seen, last_seen, current_at) VALUES(10, 'inst-a', 1, 'OLDA', 1, 1, 0)", []).unwrap();
    m.execute("INSERT INTO serial_alias(board, serial, at) VALUES(2, 'OLDA', 1)", []).unwrap();
    m.execute("INSERT INTO param_snapshots(installation, address, bms_serial, at, kind, block) VALUES('inst-a', 1, 'OLDA', ?1, 'read', ?2)", params![base + 9_000, crate::fixture::param_block(1, [0; 8])]).unwrap();
    let v = analysis::cell_limits(&c, &json!({ "installation": "inst-a", "pack": 1 })).unwrap().value;
    assert_eq!(v["packs"][0]["snapshot"]["t_ms"], json!(base + 3_000), "the older block of this board alone");
    m.execute("DELETE FROM param_snapshots WHERE installation = 'inst-a' AND address = 1 AND bms_serial = 'SYN4'", []).unwrap();
    let v = analysis::cell_limits(&c, &json!({ "installation": "inst-a", "pack": 1 })).unwrap().value;
    assert_eq!(v["packs"][0]["snapshot"], Value::Null, "only an ambiguous block: none");
}

/// The current board's block is found behind any number of newer ambiguous ones (no cut list) (review B).
#[test]
fn cell_limits_find_the_boards_block_behind_many_ambiguous_ones() {
    let dir = crate::fixture::temp_dir("tools-cell-many");
    let base = crate::fixture::rich(&dir, POLICY);
    let m = Connection::open(dir.join("maintenance.sqlite")).unwrap();
    m.execute("INSERT INTO boards(id, installation, address, bms_serial, first_seen, last_seen, current_at) VALUES(10, 'inst-a', 1, 'OLDA', 1, 1, 0)", []).unwrap();
    m.execute("INSERT INTO serial_alias(board, serial, at) VALUES(2, 'OLDA', 1)", []).unwrap();
    let tx = m.unchecked_transaction().unwrap();
    for k in 0..1_200i64 {
        tx.execute("INSERT INTO param_snapshots(installation, address, bms_serial, at, kind, block) VALUES('inst-a', 1, 'OLDA', ?1, 'read', ?2)", params![base + 10_000 + k, crate::fixture::param_block(1, [0; 8])]).unwrap();
    }
    tx.commit().unwrap();
    let v = analysis::cell_limits(&ctx(&dir, 10), &json!({ "installation": "inst-a", "pack": 1 })).unwrap().value;
    assert_eq!(v["packs"][0]["snapshot"]["t_ms"], json!(base + 3_000));
}

/// A row is the current board's from the start of its current stay (kept apart from reconfirmations): another board's
/// readings before that board came back are not taken for it, a reconfirmed board keeps its older rows, and where the
/// start is unknown and another board was ever at the place the row is unclear (review B).
#[test]
fn cell_limits_take_rows_from_the_current_stay_only() {
    let dir = crate::fixture::temp_dir("tools-cell-stay");
    let base = crate::fixture::rich(&dir, POLICY);
    let m = Connection::open(dir.join("maintenance.sqlite")).unwrap();
    let c = ctx(&dir, 10);
    let row_board = || analysis::cell_limits(&c, &json!({ "installation": "inst-a", "pack": 0 })).unwrap().value["packs"][0]["row"]["board"].clone();
    let last_row = base + 719 * 10_000;
    // B was read once early, recorded later; A came back after B's last row without a row of its own
    m.execute("INSERT INTO boards(id, installation, address, bms_serial, first_seen, last_seen, current_at, occupied_since) VALUES(9, 'inst-a', 0, 'OTHER0000009', ?1, ?1, 0, ?1)", [base - 1000]).unwrap();
    m.execute("UPDATE boards SET occupied_since = ?1, current_at = ?1 WHERE id = 1", [last_row + 5_000]).unwrap();
    assert_eq!(row_board(), "unclear", "B's reading is not A's");
    // a routine reconfirmation of A since: its stay began before the row
    m.execute("UPDATE boards SET occupied_since = ?1, current_at = ?2 WHERE id = 1", params![base - 500, last_row + 9_000]).unwrap();
    assert_eq!(row_board(), "current");
    // the start not known (a board from before the update) with another board at the place: unclear
    m.execute("UPDATE boards SET occupied_since = NULL WHERE id = 1", []).unwrap();
    assert_eq!(row_board(), "unclear");
    m.execute("DELETE FROM boards WHERE id = 9", []).unwrap();
    assert_eq!(row_board(), "current", "the only board ever at the place");
}

/// A saved model with a bundled one's id replaces it, as in the app's database (`cells/store.ts`); a user file the app
/// would refuse as a whole (a duplicate id, a band from above its end) is ignored as there (review C2).
#[test]
fn cell_limits_take_the_users_override_of_a_bundled_model() {
    let dir = crate::fixture::temp_dir("tools-cell-override");
    crate::fixture::rich(&dir, POLICY);
    let mut bundled = crate::cells::bundled().into_iter().find(|x| x["id"] == "eve-lf280k-rev-b-2021").unwrap();
    bundled["current"]["max_continuous_discharge_a"] = json!(100);
    let user = |cells: Value| std::fs::write(dir.join("cells.user.json"), cells.to_string()).unwrap();
    let c = ctx(&dir, 10);
    let discharge = || analysis::cell_limits(&c, &json!({ "installation": "inst-a", "pack": 0 })).unwrap().value["packs"][0]["allowed_discharge_a"].clone();
    assert_eq!(discharge(), json!(280.0));
    user(json!([bundled]));
    assert_eq!(discharge(), json!(100.0), "the override counts");
    let v = analysis::cell_limits(&c, &json!({ "installation": "inst-a", "pack": 0 })).unwrap().value;
    assert_eq!(v["packs"][0]["cell_type"], "eve-lf280k-rev-b-2021", "the public id stays its label");
    user(json!([bundled, bundled]));
    assert_eq!(discharge(), json!(280.0), "a file the app refuses counts for nothing");
    let mut band = bundled.clone();
    band["charge_derating"] = json!({ "basis": "C", "points": [{ "temp_min_c": 40, "temp_max_c": 10, "value": 0.5 }] });
    user(json!([band]));
    assert_eq!(discharge(), json!(280.0));
    // the app's schema refuses the whole file: a missing required field, or a valid override beside a broken entry
    let mut missing = bundled.clone();
    missing.as_object_mut().unwrap().remove("manufacturer");
    user(json!([missing]));
    assert_eq!(discharge(), json!(280.0), "a required field missing");
    let mut sibling = bundled.clone();
    sibling["id"] = json!("own-model");
    sibling["capacity"]["nominal_ah"] = json!("100");
    user(json!([bundled, sibling]));
    assert_eq!(discharge(), json!(280.0), "a broken sibling refuses the override too");
    let private = crate::cells::user(crate::db::DataRoot::at(&crate::fixture::temp_dir("tools-cell-override-private")).as_ref());
    assert!(private.unwrap().is_empty());
    let mut own = bundled.clone();
    own["id"] = json!("user-private-model");
    user(json!([bundled, own, sibling]));
    let v = analysis::cell_limits(&c, &json!({ "installation": "inst-a" })).unwrap().value;
    assert_eq!(v["packs"][1]["cell_type"], "unknown", "the label from the same refused file: no user model");
    user(json!([bundled, own]));
    let v = analysis::cell_limits(&c, &json!({ "installation": "inst-a" })).unwrap().value;
    assert_eq!(v["packs"][1]["cell_type"], "User model 2");
    user(json!([]));
    assert_eq!(discharge(), json!(280.0), "removed: the bundled one again");
}

/// A row of no known session (an older export, a minute across a reconnect) is never taken for one moment of the bank
/// (review C5).
#[test]
fn cell_limits_take_no_row_of_unknown_session_for_the_bank() {
    let dir = crate::fixture::temp_dir("tools-cell-session0");
    crate::fixture::rich(&dir, POLICY);
    let m = Connection::open(dir.join("maintenance.sqlite")).unwrap();
    m.execute("UPDATE place SET cell_type = '{\"cell\":\"eve-lf280k-rev-b-2021\",\"parallel\":2}' WHERE installation = 'inst-a' AND address = 1", []).unwrap();
    m.execute("DELETE FROM boards WHERE installation = 'inst-a' AND address = 2", []).unwrap();
    let c = ctx(&dir, 10);
    assert_eq!(analysis::cell_limits(&c, &json!({ "installation": "inst-a" })).unwrap().value["reason"], Value::Null);
    let h = Connection::open(dir.join("history.sqlite")).unwrap();
    // both latest rows of the same older-export import (no single recording, stored negative)
    h.execute("UPDATE pack SET session = -5 WHERE pack = 1 AND t = (SELECT MAX(t) FROM pack WHERE pack = 1)", []).unwrap();
    h.execute("UPDATE pack SET session = -5 WHERE pack = 0 AND t = (SELECT MAX(t) FROM pack WHERE pack = 0)", []).unwrap();
    let v = analysis::cell_limits(&c, &json!({ "installation": "inst-a" })).unwrap().value;
    assert_eq!((v["headroom"].clone(), v["reason"].clone()), (Value::Null, json!("mixed_sessions")));
}

/// A last value counts at its own time, not its row's: a minute row's value from after the end is not the day's or
/// the bucket's, one from after the start is (its row begins before it), and the latest by that time wins over a row
/// stored later (review G).
#[test]
fn last_values_count_at_their_own_time() {
    let dir = crate::fixture::temp_dir("tools-last-times");
    let base = crate::fixture::rich(&dir, POLICY);
    let h = Connection::open(dir.join("history.sqlite")).unwrap();
    let m0 = base - 3 * 3_600_000;
    // a minute row (its value from +50 s) and a late single answer of +20 s in the same minute
    h.execute_batch(&format!(
        "INSERT INTO pack(site, pack, t, session, n, current, res, full_last, full_t, soh_last, soh_t) VALUES(1, 5, {m0}, 1, 4, 0, 1, 28100, {m0} + 50000, 970, {m0} + 50000);
         INSERT INTO pack(site, pack, t, session, n, current, res, full_last, full_t, soh_last, soh_t) VALUES(1, 5, {m0} + 20000, 1, 1, 0, 0, 27900, {m0} + 20000, 990, {m0} + 20000);
         INSERT OR IGNORE INTO site_packs VALUES('inst-a', 5);"
    ))
    .unwrap();
    let c = ctx(&dir, 10);
    let day = |from: i64, to: i64| {
        let v = rec::daily_summary(&c, &json!({ "installation": "inst-a", "from": t(from), "to": t(to), "packs": [5] })).unwrap().value;
        let d = v["days"].as_array().unwrap().iter().find(|d| !d["full_ah_end"].is_null()).cloned().unwrap_or(Value::Null);
        (d["full_ah_end"].clone(), d["full_ah_end_t_ms"].clone())
    };
    assert_eq!(day(m0 - 3_600_000, m0 + 3_600_000), (json!(281.0), json!(m0 + 50_000)), "the latest by its own time");
    assert_eq!(day(m0 - 3_600_000, m0 + 30_000), (json!(279.0), json!(m0 + 20_000)), "a value after the end is not the day's");
    assert_eq!(day(m0 + 30_000, m0 + 3_600_000), (json!(281.0), json!(m0 + 50_000)), "its row began before the start");
    let series = |from: i64, to: i64| {
        let v = rec::history_series(&c, &json!({ "installation": "inst-a", "from": t(from), "to": t(to), "packs": [5], "metrics": ["full_ah_last"], "max_points": 2 })).unwrap().value;
        v["packs"]["5"]["full_ah_last"].as_array().unwrap_or_else(|| panic!("{v}")).iter().filter(|x| !x.is_null()).cloned().collect::<Vec<_>>()
    };
    assert_eq!(series(m0 - 600_000, m0 + 60_000), vec![json!(281.0)], "the latest by its own time in its bucket");
    assert_eq!(series(m0, m0 + 60_000), vec![json!(279.0), json!(281.0)], "each in the bucket of its own time");
    assert_eq!(series(m0 + 30_000, m0 + 60_000), vec![json!(281.0)]);
    assert_eq!(series(m0, m0 + 30_000), vec![json!(279.0)]);
}

/// The step 5 series end at the requested end: a row after `to` (in the grid's unused tail) never enters a bucket.
#[test]
fn state_series_stop_at_the_requested_end() {
    let dir = crate::fixture::temp_dir("tools-state-end");
    crate::fixture::rich(&dir, POLICY);
    let h = Connection::open(dir.join("history.sqlite")).unwrap();
    let b = 1_000_000_000_000i64;
    h.execute_batch(&format!(
        "INSERT INTO sessions(id, site, bus, source, first, last) VALUES(7, 'inst-a', 'can', '', {b}, {b} + 12000);
         INSERT INTO pack(site, pack, t, session, n, current, res, sw_n, sw_chg, full_last) VALUES
           (1, 5, {b}, 7, 1, 0, 0, 1, 0, 100), (1, 5, {b} + 8000, 7, 1, 0, 0, 1, 0, 200), (1, 5, {b} + 12000, 7, 1, 0, 0, 1, 1, 999);
         INSERT INTO system(site, t, session, n, current, res, sf_n, sf_chg_ok) VALUES(1, {b}, 7, 1, 0, 0, 1, 0), (1, {b} + 12000, 7, 1, 0, 0, 1, 1);"
    ))
    .unwrap();
    let c = ctx(&dir, 10);
    let args = json!({ "installation": "inst-a", "from": t(b), "to": t(b + 10_000), "packs": [5], "metrics": ["mos_charge_on_pct", "full_ah_last"], "system_metrics": ["charge_allowed_pct"] });
    let v = rec::history_series(&c, &args).unwrap().value;
    let m = &v["packs"]["5"];
    assert!(m["mos_charge_on_pct"].as_array().unwrap().iter().all(|x| x != &json!(100.0) && x != &json!(50.0)), "{m}");
    assert!(m["full_ah_last"].as_array().unwrap().iter().all(|x| x != &json!(9.99)), "{m}");
    assert!(v["system"]["charge_allowed_pct"].as_array().unwrap().iter().all(|x| x != &json!(100.0) && x != &json!(50.0)), "{}", v["system"]);
}

/// The cell limits of each place: the newest read or written block of the current board (a refusal and another
/// board's newer block left out), the latest row's temperature extremes and SOC with their own times, the datasheet
/// port's results; the bank's headroom only when every pack has inputs of its current board from one session.
#[test]
fn cell_limits_take_current_board_inputs_and_sum_only_comparable_packs() {
    let dir = crate::fixture::temp_dir("tools-cell-limits");
    let base = crate::fixture::rich(&dir, POLICY);
    let m = Connection::open(dir.join("maintenance.sqlite")).unwrap();
    m.execute("INSERT INTO param_snapshots(installation, address, bms_serial, at, kind, block) VALUES('inst-a', 0, 'OTHERBOARD99', ?1, 'read', ?2)", params![base + 9_000, crate::fixture::param_block(0, [0; 8])]).unwrap();
    // a bank of the two recorded packs (the fixture's third board answers nowhere here)
    m.execute("DELETE FROM boards WHERE installation = 'inst-a' AND address = 2", []).unwrap();
    let c = ctx(&dir, 10);
    let v = analysis::cell_limits(&c, &json!({ "installation": "inst-a" })).unwrap().value;
    let p0 = &v["packs"][0];
    assert_eq!((p0["pack"].clone(), p0["cell_type"].clone(), p0["parallel"].clone()), (json!(0), json!("eve-lf280k-rev-b-2021"), json!(1.0)));
    assert_eq!((p0["snapshot"]["t_ms"].clone(), p0["snapshot"]["kind"].clone()), (json!(base + 2_000), json!("read")), "the newest read of the current board");
    let row_t = p0["row"]["t_ms"].as_i64().unwrap();
    assert!(row_t > base + 2_000, "the row has its own time");
    assert_eq!((p0["row"]["temp_min_c"].clone(), p0["row"]["temp_max_c"].clone(), p0["row"]["board"].clone()), (json!(-1.2), json!(21.5), json!("current")));
    // below the charge range: no charging; the discharge range holds
    assert_eq!((p0["allowed_charge_a"].clone(), p0["allowed_discharge_a"].clone()), (json!(0.0), json!(280.0)));
    let cell = crate::derive::cells::cell_of(crate::cells::bundled().iter().find(|x| x["id"] == "eve-lf280k-rev-b-2021").unwrap());
    let block = openbms_proto::Parameters::parse(&crate::fixture::param_block(0, [1, 0, 0, 0, 0, 0, 0, 0])).unwrap();
    let values: Vec<f64> = block.parameters.iter().map(|x| x.value).collect();
    let want: Vec<Value> = crate::derive::cells::param_findings(&cell, 1.0, &values).iter().map(|(i, l)| json!([i, l])).collect();
    let got: Vec<Value> = p0["parameters"]["findings"].as_array().unwrap().iter().map(|f| json!([f["index"], f["level"]])).collect();
    assert!(!want.is_empty());
    assert_eq!(got, want);
    assert_eq!(v["packs"][1]["cell_type"], "User model 1");
    assert_eq!(v["packs"][1]["allowed_charge_a"], Value::Null, "the user model gives no basis");
    assert_eq!((v["headroom"].clone(), v["reason"].clone()), (Value::Null, json!("missing_inputs")));
    assert_eq!(v["coverage"], json!({ "packs": 2, "with_cell_type": 2, "with_snapshot": 2, "with_row": 2 }));
    // the overview keeps the type's label and gives the cells in parallel beside it
    let o = inst::installation_overview(&c, &json!({ "installation": "inst-a" })).unwrap().value;
    assert_eq!((o["places"][1]["cell_type"].clone(), o["places"][1]["parallel"].clone()), (json!("User model 1"), json!(2.0)));
    // both on the bundled model: the bank's sum, and the master's limits of the same session beside it
    m.execute("UPDATE place SET cell_type = '{\"cell\":\"eve-lf280k-rev-b-2021\",\"parallel\":2}' WHERE installation = 'inst-a' AND address = 1", []).unwrap();
    let v = analysis::cell_limits(&c, &json!({ "installation": "inst-a" })).unwrap().value;
    assert_eq!(v["headroom"], json!({ "allowed_charge_a": 0.0, "allowed_discharge_a": 840.0, "master": { "ccl_a": 100.0, "dcl_a": 150.0, "t_ms": base + 719 * 10_000 + 500 } }));
    // one pack's newest row from another session: not one moment of the bank
    let h = Connection::open(dir.join("history.sqlite")).unwrap();
    h.execute("INSERT INTO sessions(id, site, bus, source, first, last) VALUES(3, 'inst-a', 'rs485', '', ?1, ?1)", [base + 7_300_000]).unwrap();
    h.execute("INSERT INTO pack(site, pack, t, session, n, soc, temp_max, temp_min) VALUES(1, 1, ?1, 3, 1, 500, 250, 240)", [base + 7_300_000]).unwrap();
    let v = analysis::cell_limits(&c, &json!({ "installation": "inst-a" })).unwrap().value;
    assert_eq!((v["headroom"].clone(), v["reason"].clone()), (Value::Null, json!("mixed_sessions")));
    // 16 places, each with a block whose every checked parameter leaves the datasheet: the answer fits
    for a in 0..16u8 {
        m.execute("INSERT OR REPLACE INTO place VALUES('inst-a', ?1, '{\"cell\":\"eve-mb56-v1-1-rev-d-628ah\",\"parallel\":3}')", [a]).unwrap();
        m.execute("INSERT OR IGNORE INTO boards(id, installation, address, bms_serial, first_seen, last_seen) VALUES(?1, 'inst-a', ?2, ?3, 1, 1)", params![100 + a as i64, a, format!("WORST{a:07}")]).unwrap();
        let mut block = crate::fixture::param_block(a, [0; 8]);
        for i in 0..60 {
            block[2 + 2 * i..4 + 2 * i].copy_from_slice(&u16::MAX.to_be_bytes());
        }
        let serial: String = m.query_row("SELECT bms_serial FROM boards WHERE installation = 'inst-a' AND address = ?1 ORDER BY id LIMIT 1", [a], |r| r.get(0)).unwrap();
        m.execute("INSERT INTO param_snapshots(installation, address, bms_serial, at, kind, block) VALUES('inst-a', ?1, ?2, ?3, 'written', ?4)", params![a, serial, base + 20_000, block]).unwrap();
    }
    let v = analysis::cell_limits(&c, &json!({ "installation": "inst-a" })).unwrap().value;
    assert_eq!(v["packs"].as_array().unwrap().len(), 16);
    assert!(v["packs"][15]["parameters"]["findings"].as_array().unwrap().len() >= 7, "{}", v["packs"][15]);
    crate::mcp::size::assert_fits("cell_limits", &v);
    // one pack asked: its limits, no bank figure
    let v = analysis::cell_limits(&c, &json!({ "installation": "inst-a", "pack": 1 })).unwrap().value;
    assert_eq!((v["packs"].as_array().unwrap().len(), v["reason"].clone()), (1, json!("one_pack")));
    assert_eq!(v["packs"][0]["row"]["temp_max_c"], json!(25.0));
}

#[test]
fn invalid_uri_sibling_refuses_override() {
    let dir = crate::fixture::temp_dir("tools-cell-uri");
    crate::fixture::rich(&dir, POLICY);
    let mut model = crate::cells::bundled().into_iter().find(|x| x["id"] == "eve-lf280k-rev-b-2021").unwrap();
    model["current"]["max_continuous_discharge_a"] = json!(100);
    let mut sibling = model.clone();
    sibling["id"] = json!("sibling");
    sibling["datasheet"]["url"] = json!("https://example.org/a#b#c");
    std::fs::write(dir.join("cells.user.json"), json!([model, sibling]).to_string()).unwrap();
    let v = analysis::cell_limits(&ctx(&dir, 10), &json!({"installation":"inst-a", "pack":0})).unwrap().value;
    assert_eq!(v["packs"][0]["allowed_discharge_a"], 280.0);
}

#[test]
fn large_cell_file_is_distinct_from_invalid() {
    let dir = crate::fixture::temp_dir("tools-cell-large");
    crate::fixture::rich(&dir, POLICY);
    std::fs::write(dir.join("cells.user.json"), format!("[]{}", " ".repeat(4 * 1024 * 1024))).unwrap();
    let result = analysis::cell_limits(&ctx(&dir, 10), &json!({"installation":"inst-a"}));
    assert_eq!(result.err().map(|e| e.code), Some(Code::RangeTooLarge));
}

#[test]
fn limits_include_every_alias() {
    let dir = crate::fixture::temp_dir("tools-all-aliases");
    let base = crate::fixture::rich(&dir, POLICY);
    let m = Connection::open(dir.join("maintenance.sqlite")).unwrap();
    let tx = m.unchecked_transaction().unwrap();
    for k in 0..550 {
        let serial = format!("SYN-{k:04}");
        tx.execute("INSERT INTO serial_alias(board, serial, at) VALUES(2, ?1, ?2)", params![serial, k]).unwrap();
        tx.execute("INSERT INTO param_snapshots(installation, address, bms_serial, at, kind, block) VALUES('inst-a', 1, ?1, ?2, 'read', ?3)", params![serial, base + 10_000 + k, crate::fixture::param_block(1, [0; 8])]).unwrap();
    }
    tx.commit().unwrap();
    let v = analysis::cell_limits(&ctx(&dir, 10), &json!({"installation":"inst-a", "pack":1})).unwrap().value;
    assert_eq!(v["packs"][0]["snapshot"]["t_ms"], base + 10_549);
}
