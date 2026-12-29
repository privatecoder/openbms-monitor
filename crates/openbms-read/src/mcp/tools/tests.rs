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
    Ctx { root: DataRoot::at(dir), policy: Policy { enabled: true, sql: true, ..Policy::default() }, deadline: Deadline::after(Duration::from_secs(secs)), shown: Default::default(), live: None }
}

fn t(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms).unwrap().to_rfc3339()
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
    let dir = crate::fixture::temp_dir("tools-heap");
    crate::fixture::rich(&dir, POLICY);
    // a small limit for this test process only, restored afterwards
    // SAFETY: SQLite's global setter; other tests in this process only open small databases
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
