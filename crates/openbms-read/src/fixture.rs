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
  balancing INTEGER, bal_rows INTEGER, bal_n INTEGER, PRIMARY KEY(site, pack, t)) WITHOUT ROWID;
CREATE INDEX pack_t ON pack(t);
CREATE TABLE system(site INTEGER NOT NULL, t INTEGER NOT NULL, session INTEGER NOT NULL, n INTEGER NOT NULL,
  current INTEGER, soc INTEGER, voltage INTEGER, ccl INTEGER, dcl INTEGER, cvl INTEGER,
  cell_max INTEGER, cell_min INTEGER, PRIMARY KEY(site, t)) WITHOUT ROWID;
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
  battery_serial TEXT, first_seen INTEGER NOT NULL, last_seen INTEGER NOT NULL, current_at INTEGER, serial_canonical INTEGER, gone INTEGER);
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

/// A fresh, empty temp folder for one test.
pub fn temp_dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("openbms-read-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}
