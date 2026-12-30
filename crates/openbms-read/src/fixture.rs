//! Test-only fixture builder: empty files in the current layouts of `history.sqlite` and `maintenance.sqlite`, as the
//! app's writers create them. The app crate checks in a test that these layouts match its writers column for column
//! (`fixture_layouts_match_the_writers`), so the reader tests run against what the app really writes.

use rusqlite::{Connection, OpenFlags};
use std::path::Path;

/// `history.sqlite` as `history.rs` creates it (SCHEMA plus the additive snapshot table).
pub const HISTORY_SCHEMA: &str = "
CREATE TABLE meta(key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE sessions(id INTEGER PRIMARY KEY, site TEXT NOT NULL, bus TEXT NOT NULL, source TEXT NOT NULL,
  first INTEGER, last INTEGER);
CREATE TABLE site_packs(site TEXT NOT NULL, pack INTEGER NOT NULL, PRIMARY KEY(site, pack)) WITHOUT ROWID;
CREATE TABLE sites(id INTEGER PRIMARY KEY, site TEXT NOT NULL UNIQUE);
CREATE TABLE pack(site INTEGER NOT NULL, pack INTEGER NOT NULL, t INTEGER NOT NULL, session INTEGER NOT NULL, n INTEGER NOT NULL,
  current INTEGER, soc INTEGER, voltage INTEGER, remaining INTEGER, cycles INTEGER,
  cell_max INTEGER, cell_min INTEGER, temp_max INTEGER, temp_min INTEGER, ambient INTEGER, mosfet INTEGER,
  cells BLOB, temps BLOB,
  spread_lo INTEGER, spread_hi INTEGER, i_lo INTEGER, i_hi INTEGER,
  balancing INTEGER, bal_rows INTEGER, bal_n INTEGER,
  res INTEGER, sw_n INTEGER, sw_dis INTEGER, sw_chg INTEGER, sw_lim INTEGER, sw_heat INTEGER,
  st_n INTEGER, st_dis INTEGER, st_chg INTEGER, st_standby INTEGER, st_off INTEGER, port_sum INTEGER, port_n INTEGER,
  full_last INTEGER, soh_last INTEGER, e_chg_last INTEGER, e_dis_last INTEGER, full_t INTEGER, soh_t INTEGER, e_chg_t INTEGER, e_dis_t INTEGER,
  PRIMARY KEY(site, pack, t)) WITHOUT ROWID;
CREATE INDEX pack_t ON pack(t);
CREATE TABLE system(site INTEGER NOT NULL, t INTEGER NOT NULL, session INTEGER NOT NULL, n INTEGER NOT NULL,
  current INTEGER, soc INTEGER, voltage INTEGER, ccl INTEGER, dcl INTEGER, cvl INTEGER,
  cell_max INTEGER, cell_min INTEGER,
  res INTEGER, dvl_sum INTEGER, dvl_n INTEGER, sf_n INTEGER, sf_chg_ok INTEGER, sf_dis_ok INTEGER, sf_fault INTEGER, PRIMARY KEY(site, t)) WITHOUT ROWID;
CREATE INDEX system_t ON system(t);
CREATE TABLE events(id INTEGER PRIMARY KEY, session INTEGER NOT NULL, pack INTEGER NOT NULL, key TEXT NOT NULL,
  severity TEXT NOT NULL, start INTEGER NOT NULL, end INTEGER);
CREATE INDEX events_start ON events(start);
CREATE TABLE IF NOT EXISTS param_snapshots(id INTEGER PRIMARY KEY, site TEXT NOT NULL, pack INTEGER NOT NULL,
  t INTEGER NOT NULL, kind TEXT NOT NULL, block TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS param_snapshots_pack ON param_snapshots(site, pack, id);
";

/// The tables of `maintenance.sqlite` the reader touches or must never touch, in their current layout.
pub const MAINT_SCHEMA: &str = "
CREATE TABLE installations(id TEXT PRIMARY KEY, name TEXT NOT NULL, control TEXT, created INTEGER NOT NULL,
  archived INTEGER NOT NULL DEFAULT 0, last_connect INTEGER, legacy TEXT);
CREATE TABLE installation_endpoints(endpoint TEXT PRIMARY KEY, installation TEXT NOT NULL);
CREATE TABLE installation_links(installation TEXT NOT NULL, endpoint TEXT NOT NULL, PRIMARY KEY(installation, endpoint));
CREATE TABLE master_serial(installation TEXT PRIMARY KEY, serial TEXT NOT NULL, at INTEGER NOT NULL);
CREATE TABLE boards(id INTEGER PRIMARY KEY, installation TEXT NOT NULL, address INTEGER NOT NULL, bms_serial TEXT NOT NULL,
  battery_serial TEXT, first_seen INTEGER NOT NULL, last_seen INTEGER NOT NULL, current_at INTEGER, serial_canonical INTEGER, gone INTEGER, occupied_since INTEGER);
CREATE TABLE serial_alias(id INTEGER PRIMARY KEY, board INTEGER NOT NULL, serial TEXT NOT NULL, at INTEGER NOT NULL);
CREATE TABLE place(installation TEXT NOT NULL, address INTEGER NOT NULL, cell_type TEXT NOT NULL, PRIMARY KEY(installation, address)) WITHOUT ROWID;
CREATE TABLE layout(installation TEXT PRIMARY KEY, groups TEXT, pairs TEXT);
CREATE TABLE diagnosis(installation TEXT PRIMARY KEY, data TEXT NOT NULL);
CREATE TABLE param_snapshots(id INTEGER PRIMARY KEY, installation TEXT NOT NULL, address INTEGER NOT NULL, bms_serial TEXT,
  at INTEGER NOT NULL, kind TEXT NOT NULL, block BLOB NOT NULL, patch TEXT);
CREATE TABLE logs(id INTEGER PRIMARY KEY, installation TEXT, address INTEGER, at INTEGER NOT NULL, kind TEXT NOT NULL,
  result TEXT, file TEXT NOT NULL UNIQUE, release TEXT);
CREATE TABLE notifications(installation TEXT PRIMARY KEY, data TEXT NOT NULL);
CREATE TABLE devices(installation TEXT PRIMARY KEY, data TEXT NOT NULL);
CREATE TABLE wiring(installation TEXT PRIMARY KEY, data TEXT NOT NULL);
CREATE TABLE bms_records(id INTEGER PRIMARY KEY, installation TEXT NOT NULL, address INTEGER NOT NULL, bms_serial TEXT,
  record BLOB NOT NULL, read_at INTEGER NOT NULL);
CREATE TABLE mqtt(installation TEXT PRIMARY KEY, data TEXT NOT NULL);
CREATE TABLE packs(installation TEXT PRIMARY KEY, data TEXT NOT NULL);
CREATE TABLE master_read(installation TEXT PRIMARY KEY, data TEXT NOT NULL, marker_on INTEGER NOT NULL, at INTEGER NOT NULL);
CREATE TABLE bootloader_pending(id INTEGER PRIMARY KEY, endpoint TEXT NOT NULL, pack INTEGER NOT NULL,
  release TEXT NOT NULL, since INTEGER NOT NULL, cleared INTEGER, how TEXT, bms_serial TEXT, installation TEXT);
CREATE TABLE patch_proof(installation TEXT NOT NULL, address INTEGER NOT NULL, bms_serial TEXT NOT NULL, release TEXT NOT NULL,
  source TEXT NOT NULL, at INTEGER NOT NULL, PRIMARY KEY(installation, address)) WITHOUT ROWID;
CREATE TABLE maint_expected(installation TEXT PRIMARY KEY, master_board INTEGER, slaves INTEGER NOT NULL, at INTEGER NOT NULL);
CREATE TABLE hard_stop_seen(installation TEXT NOT NULL, address INTEGER NOT NULL, board INTEGER, bms_serial TEXT,
  observed INTEGER NOT NULL, at INTEGER NOT NULL, PRIMARY KEY(installation, address)) WITHOUT ROWID;
CREATE TABLE firmware_seen(id INTEGER PRIMARY KEY, installation TEXT NOT NULL, address INTEGER NOT NULL, board INTEGER NOT NULL,
  oem_major INTEGER, oem_minor INTEGER, oem_at INTEGER, oem_seq INTEGER, oem_source TEXT, can_code INTEGER, can_at INTEGER, can_seq INTEGER,
  ext_state TEXT, ext_format INTEGER, base_major INTEGER, base_minor INTEGER, base_rev INTEGER, patch_major INTEGER, patch_minor INTEGER,
  patch_rev INTEGER, build_id TEXT, image_flags INTEGER, read_caps INTEGER, ext_at INTEGER, ext_seq INTEGER, ext_source TEXT, image_at INTEGER);
CREATE UNIQUE INDEX firmware_seen_place ON firmware_seen(installation, address, board);
CREATE TABLE flash_outcome(log INTEGER PRIMARY KEY, installation TEXT NOT NULL, address INTEGER NOT NULL, log_at INTEGER NOT NULL,
  attempt INTEGER NOT NULL, run INTEGER, run_stop TEXT, erase_sent INTEGER NOT NULL, transfer_ok INTEGER NOT NULL, stage TEXT, pending INTEGER NOT NULL,
  identity TEXT NOT NULL, board TEXT NOT NULL, verdict TEXT, params TEXT, switches TEXT, charge INTEGER, soc_delta INTEGER, full_delta INTEGER,
  cycles_delta INTEGER, proof TEXT, recheck_at INTEGER, recheck_verdict TEXT, recheck_verdict_at INTEGER, recheck_identity TEXT, recheck_identity_at INTEGER, recheck_params TEXT, recheck_switches TEXT,
  recheck_charge INTEGER);
CREATE INDEX flash_outcome_place ON flash_outcome(installation, address, log_at);
";

/// A fresh `history.sqlite` at `path` (folder created), in WAL mode like the app's.
pub fn history(path: &Path) -> Connection {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).unwrap();
    }
    let c = Connection::open(path).unwrap();
    c.execute_batch("PRAGMA auto_vacuum = INCREMENTAL;").unwrap();
    c.execute_batch(HISTORY_SCHEMA).unwrap();
    c.pragma_update(None, "user_version", crate::schema::HISTORY_USER_VERSION).unwrap();
    c.execute("INSERT INTO meta(key, value) VALUES('migration', ?1)", [crate::schema::HISTORY_MIGRATIONS.to_string()]).unwrap();
    c.pragma_update(None, "journal_mode", "WAL").unwrap();
    c
}

/// A fresh `maintenance.sqlite` at `path` (rollback journal, like the app's).
pub fn maintenance(path: &Path) -> Connection {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).unwrap();
    }
    let c = Connection::open(path).unwrap();
    c.execute_batch(MAINT_SCHEMA).unwrap();
    c.pragma_update(None, "user_version", crate::schema::MAINT_USER_VERSION).unwrap();
    c
}

/// A plain read-only connection (what the app's `history::reader` gives).
pub fn reader(path: &Path) -> rusqlite::Result<Connection> {
    Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)
}

/// Strings of the rich fixture that must never appear in any output (stdout or stderr), success or failure.
pub const PRIVATE: &[&str] = &[
    "gw.example",
    "Private Group",
    "Private Device",
    "private-device-id",
    "Private diagnosis",
    "Private notification",
    "private-user",
    "private-log",
    "private-source",
    "Private bus",
    "Private event",
    "Private severity",
    "Private release",
    "Private result",
    "Private Name",
    "Private target",
    "Private Maker",
    "Private note",
    "user-private-model",
    "Private wiring",
    "Private patch",
    "PRIVNAME",
    "dummy-secret-pw",
    "SYN123456789",
    "BATT98765432",
    "MASTERSERIAL12",
    "SYN4",
    "S03",
    "broker.example",
    "someone",
    "1122334455667788",
];

/// The rich fixture's installation ids and its masked serials as they must appear.
pub const INST_A: &str = "inst-a";
pub const INST_B: &str = "inst-b";
pub const INST_C: &str = "inst-c";

/// A parameter block (0x47 layout) with the given switches and a private device name.
pub fn param_block(address: u8, switches: [u8; 8]) -> Vec<u8> {
    let mut b = vec![0u8; 169];
    b[0] = address;
    b[1] = 0x3C;
    b[122] = 0x1B;
    b[150] = 0x08;
    for i in 0..60 {
        b[2 + 2 * i..4 + 2 * i].copy_from_slice(&(1000u16 + i as u16).to_be_bytes());
    }
    b[151..159].copy_from_slice(&switches);
    b[159..169].copy_from_slice(b"PRIVNAME01");
    b
}

/// A stored archive record (the 0x4B answer without the last flag); `clock` None: an unset board clock.
pub fn archive_record(clock: Option<(u16, u8, u8)>) -> Vec<u8> {
    let mut rec = [0u8; 94];
    let (y, m, d) = clock.unwrap_or((0, 0, 0));
    rec[1..6].copy_from_slice(&[m, d, 7, 5, 30]);
    rec[6] = 0x02;
    rec[8] = 0x01;
    let mut put = |off: usize, v: u16| rec[off..off + 2].copy_from_slice(&v.to_be_bytes());
    for c in 0..16 {
        put(24 + 2 * c, 3300 + c as u16);
    }
    for t in 0..4 {
        put(56 + 2 * t, 2981);
    }
    put(64, 2931);
    put(66, 3031);
    put(68, (-1234i16) as u16);
    put(70, 5281);
    put(72, 14000);
    put(74, 28000);
    put(76, 500);
    put(78, 28000);
    put(80, 123);
    put(82, 1000);
    put(84, 5290);
    let mut raw = vec![0x01];
    raw.extend(y.to_be_bytes());
    raw.extend(&rec[1..]);
    raw
}

/// A data folder with both databases, the policy, user cells and an MQTT secret file, private text in every text
/// field, an installation named after an endpoint text (and its import copy), serials of 3, 4 and 12 characters.
/// Recording: packs 0 and 1 of `inst-a`, raw rows every 10 s over the last two hours (pack 1 balancing cell 2, a
/// current reversal), minute rows a day before, master values, two events (one with an unknown key).
pub fn rich(dir: &Path, policy: &str) -> i64 {
    std::fs::create_dir_all(dir).unwrap();
    let now = chrono::Utc::now().timestamp_millis();
    let base = (now - 2 * 3_600_000) / 60_000 * 60_000;
    let m = maintenance(&dir.join("maintenance.sqlite"));
    m.execute_batch(&format!(
        "INSERT INTO installations(id, name, control, created, archived, legacy) VALUES
           ('inst-a', 'gw.example:4196', '{{\"kind\":\"tcp\",\"host\":\"gw.example\"}}', 10, 0, 'gw.example:4196'),
           ('inst-b', 'gw.example:4196 (Import 2)', NULL, 20, 0, NULL),
           ('inst-c', 'Private Name C', NULL, 30, 1, NULL);
         INSERT INTO installation_links VALUES('inst-a', 'tcp:gw.example:4196');
         INSERT INTO installation_endpoints VALUES('tcp:gw.example:4196', 'inst-a');
         INSERT INTO master_serial VALUES('inst-a', 'MASTERSERIAL12', 1);
         INSERT INTO boards(id, installation, address, bms_serial, battery_serial, first_seen, last_seen, current_at) VALUES
           (1, 'inst-a', 0, 'SYN123456789', 'BATT98765432', 1, {now}, 1), (2, 'inst-a', 1, 'SYN4', NULL, 1, {now}, 1), (3, 'inst-a', 2, 'S03', NULL, 1, {now}, 1);
         INSERT INTO place VALUES('inst-a', 0, '{{\"cell\":\"eve-lf280k-rev-b-2021\",\"parallel\":1}}'), ('inst-a', 1, '{{\"cell\":\"user-private-model\",\"parallel\":2}}');
         INSERT INTO layout VALUES('inst-a', '[{{\"name\":\"Private Group Name\",\"packs\":[0,1]}}]', '[{{\"plus\":0,\"minus\":1}}]');
         INSERT INTO diagnosis VALUES('inst-a', '{{\"note\":\"Private diagnosis text\",\"offsets\":{{\"0\":{{\"inner\":0.01,\"outer\":0.02,\"label\":\"Private Name\"}}}},\"zeroAt\":1,\"snapshots\":[{{\"at\":2,\"point\":\"bus\",\"refs\":{{\"bus\":53.1,\"perPair\":{{}}}},\"rows\":{{\"0\":{{\"current\":10,\"inner\":2.5,\"outer\":1.5}}}},\"note\":\"Private diagnosis note\"}}]}}');
         INSERT INTO notifications VALUES('inst-a', '{{\"text\":\"Private notification text\"}}');
         INSERT INTO devices VALUES('inst-a', '{{\"defs\":[{{\"id\":\"private-device-id\",\"name\":\"Private Device Name\",\"kind\":\"active-balancer\",\"revs\":[{{\"from\":0,\"trigger_mv\":10,\"when\":\"always\"}}]}}],\"assign\":{{\"1\":[{{\"from\":0,\"device\":\"private-device-id\"}}]}}}}');
         INSERT INTO wiring VALUES('inst-a', '{{\"secret\":\"Private wiring\"}}');
         INSERT INTO mqtt VALUES('inst-a', '{{\"host\":\"broker.example\",\"user\":\"private-user\"}}');
         INSERT INTO packs VALUES('inst-a', '{{\"mode\":\"search\"}}');
         INSERT INTO logs(installation, address, at, kind, result, file, release) VALUES
           ('inst-a', 0, {base}, 'flash', 'ok', '/Users/someone/private-log-file.log', '16.06.13'),
           ('inst-a', 1, {base1}, 'flash', 'Private result', '/Users/someone/private-log-2.log', 'Private release');"
        ,
        base1 = base + 1000
    ))
    .unwrap();
    for (i, (addr, kind, sw)) in [(0u8, "read", [0u8; 8]), (0, "refused", [1, 0, 0, 0, 0, 0, 0, 0]), (0, "read", [1, 0, 0, 0, 0, 0, 0, 0]), (1, "read", [0xF8, 1, 0, 0, 0, 0, 0, 0])].into_iter().enumerate() {
        let serial = if addr == 0 { "SYN123456789" } else { "SYN4" };
        m.execute(
            "INSERT INTO param_snapshots(installation, address, bms_serial, at, kind, block, patch) VALUES('inst-a', ?1, ?2, ?3, ?4, ?5, '{\"secret\":\"Private patch\"}')",
            rusqlite::params![addr, serial, base + i as i64 * 1000, kind, param_block(addr, sw)],
        )
        .unwrap();
    }
    // firmware evidence: the master read (with private text the parser drops), a proof, a hard stop, what the boards were
    // seen running (one unlisted build), an owned pending record and an unowned one on the same gateway
    m.execute_batch(&format!(
        "INSERT INTO master_read VALUES('inst-a', '{{\"kind\":\"patched\",\"version\":\"Private Name\",\"patch\":\"1.6.8\",\"base\":\"16.06.13\",\"build_id\":\"dfec541bb319d039\",\"listed\":\"Private release\",\"marker\":\"off\",\"slaves\":2}}', 0, {base});
         INSERT INTO patch_proof VALUES('inst-a', 0, 'SYN123456789', 'EMU1101-EXT Full 1.6.8', 'flash', {base});
         INSERT INTO hard_stop_seen VALUES('inst-a', 0, 1, 'SYN123456789', 1, {base});
         INSERT INTO firmware_seen(installation, address, board, oem_major, oem_minor, oem_at, oem_seq, oem_source, can_code, can_at, ext_state, ext_format, base_major, base_minor,
           base_rev, patch_major, patch_minor, patch_rev, build_id, image_flags, read_caps, ext_at, ext_seq, ext_source) VALUES
           ('inst-a', 0, 1, 16, 6, {base}, 1, 'scan', 3, {base}, 'proven', 5, 16, 6, 13, 1, 6, 8, 'dfec541bb319d039', 254, 127, {base}, 2, 'pack_probe'),
           ('inst-a', 1, 2, 16, 6, {base}, 1, 'scan', NULL, NULL, 'proven', 5, 16, 6, 13, 1, 6, 9, '1122334455667788', 254, 127, {base}, 2, 'Private source'),
           ('inst-a', 1, 77, 16, 5, 1, 1, 'scan', NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL);
         INSERT INTO bootloader_pending(endpoint, pack, release, since, bms_serial, installation) VALUES
           ('tcp:gw.example:4196', 2, '16.06.13', {base}, 'S03', 'inst-a'), ('tcp:gw.example:4196', 3, 'Private release', {base}, NULL, NULL);
         INSERT INTO flash_outcome(log, installation, address, log_at, attempt, run, run_stop, erase_sent, transfer_ok, stage, pending, identity, board, verdict, params, switches, proof)
           SELECT id, installation, address, at, 1, NULL, NULL, 1, 1, NULL, 0, 'match', 'same', 'same', '[]', '[]', 'Private result' FROM logs WHERE installation = 'inst-a' AND address = 0;"
    ))
    .unwrap();
    for (clock, at) in [(Some((2026u16, 3u8, 9u8)), base), (None, base + 1)] {
        m.execute("INSERT INTO bms_records(installation, address, bms_serial, record, read_at) VALUES('inst-a', 0, 'SYN123456789', ?1, ?2)", rusqlite::params![archive_record(clock), at]).unwrap();
    }
    drop(m);

    let h = history(&dir.join("history.sqlite"));
    h.execute_batch(&format!(
        "INSERT INTO meta(key, value) VALUES('settings', '{{\"enabled\":true,\"keep_full_days\":7,\"keep_minutes_days\":0,\"interval_s\":0,\"targets\":{{\"Private target\":{{}}}}}}');
         INSERT INTO sites(id, site) VALUES(1, 'inst-a'), (2, 'gw.example:4196');
         INSERT INTO sessions(id, site, bus, source, first, last) VALUES(1, 'inst-a', 'Private bus text', 'private-source.jsonl', {m0}, {end}), (2, 'gw.example:4196', 'can', '', 0, 1);
         INSERT INTO site_packs VALUES('inst-a', 0), ('inst-a', 1);
         INSERT INTO events(session, pack, key, severity, start, end) VALUES(1, 0, 'alarm.ev1.b0', 'fault', {base}, {e1}), (1, 1, 'Private event key', 'Private severity', {e1}, NULL);",
        m0 = base - 86_400_000,
        end = base + 7_200_000,
        e1 = base + 600_000,
    ))
    .unwrap();
    let tx = h.unchecked_transaction().unwrap();
    for i in 0..720i64 {
        let t = base + i * 10_000;
        for pack in [0u8, 1] {
            // charge for the first hour, then discharge
            let current: i64 = if i < 360 { 20_000 } else { -15_000 };
            let top = 3300 + (i % 7) + if pack == 1 { 8 } else { 0 };
            let cells: Vec<u8> = [3300i64, top].iter().flat_map(|c| (*c as u16).to_le_bytes()).collect();
            let temps: Vec<u8> = [215i16, -12].iter().flat_map(|c| c.to_le_bytes()).collect();
            let spread = top - 3300;
            let bal = if pack == 1 { 0b10 } else { 0 };
            tx.execute(
                "INSERT INTO pack(site, pack, t, session, n, current, soc, voltage, remaining, cycles, cell_max, cell_min, temp_max, temp_min, ambient, mosfet, cells, temps,
                   spread_lo, spread_hi, i_lo, i_hi, balancing, bal_rows, bal_n)
                 VALUES(1, ?1, ?2, 1, 1, ?3, ?4, 5320, 14000, 120, ?5, 3300, 215, -12, 200, 250, ?6, ?7, ?8, ?8, ?3, ?3, ?9, ?10, 1)",
                rusqlite::params![pack, t + pack as i64 * 300, current, 500 + i / 10, top, cells, temps, spread, bal, (bal != 0) as i64],
            )
            .unwrap();
        }
        tx.execute("INSERT INTO system(site, t, session, n, current, soc, voltage, ccl, dcl, cvl, cell_max, cell_min) VALUES(1, ?1, 1, 1, 40000, 520, 5320, 100000, 150000, 5600, 3310, 3300)", [t + 500]).unwrap();
    }
    // minute rows a day before: means and ranges, n = 6
    for i in 0..60i64 {
        let t = base - 86_400_000 + i * 60_000;
        tx.execute(
            "INSERT INTO pack(site, pack, t, session, n, current, soc, voltage, remaining, cycles, cell_max, cell_min, spread_lo, spread_hi, i_lo, i_hi, balancing, bal_rows, bal_n)
             VALUES(1, 0, ?1, 1, 6, -5000, 480, 5300, 13000, 119, 3305, 3299, 4, 6, -6000, -4000, 0, 0, 6)",
            [t],
        )
        .unwrap();
    }
    tx.commit().unwrap();
    drop(h);

    std::fs::write(dir.join("mqtt.json"), "{\"inst-a\":{\"password\":\"dummy-secret-pw\"}}").unwrap();
    // a model the app would load (its schema), private text in every text field
    let user = serde_json::json!([{ "schema_version": 1, "id": "user-private-model", "entry_version": 1, "updated": "2026-01-01", "manufacturer": "Private Maker",
        "model": "Private Maker model", "chemistry": "LFP", "datasheet": { "title": "Private note title", "source_type": "manufacturer_pdf", "url": "https://example.com/private-note.pdf" },
        "capacity": { "nominal_ah": 100 }, "notes": "Private note" }]);
    std::fs::write(dir.join("cells.user.json"), user.to_string()).unwrap();
    std::fs::write(dir.join("ai-access.json"), policy).unwrap();
    base
}

/// A fresh, empty temp folder for one test.
pub fn temp_dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("openbms-read-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}
