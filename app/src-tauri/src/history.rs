//! History database (SQLite, `history.sqlite` in the app data folder).
//!
//! Recording is off by default; once switched on it writes while the app is connected. Values are stored
//! as scaled integers (mA, ‰, mV, 0.1 °C), cells and temperatures of a pack as small blobs. Rows older than
//! `keep_full_days` are merged into one row per minute (`n` = answers merged); minute rows older than
//! `keep_full_days + keep_minutes_days` are deleted (0 = kept forever). Alarms are stored as events with
//! start and end. Old JSON Lines recordings can be imported; any span can be exported as JSON Lines or CSV.
//!
//! Parameter snapshots of earlier versions live in their own table (`param_snapshots`, hex per site); they are moved
//! to the installation's store in `maintenance.sqlite` once and then deleted here.
//!
//! Values are keyed per site (`sites`, the text of `sessions.site`): rows of two installations never share a key, and
//! compaction never merges them. Changes to an existing file are migrations (`migrate.rs`, counted in `meta.migration`)
//! that keep every row; `user_version` stays 1 so a build from before a migration does not move the file aside
//! (its writes fail on the new key columns instead). A file with another `user_version` is moved aside
//! (`history.sqlite.v<old>-<time>`) and a new one is created.

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{BufRead, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

// the read side lives in the reader crate (shared with the MCP server); re-exported for the app's commands
pub use openbms_read::query::series::{series, site_packs, unblob_u16, Series};
use openbms_read::query::series::{pack_list, unblob_i16, Acc, IN_SITE};

const SCHEMA_VERSION: i32 = openbms_read::schema::HISTORY_USER_VERSION;
const DAY_MS: i64 = 86_400_000;
const MINUTE_MS: i64 = 60_000;
/// Source id of the master's system values in the interval bookkeeping.
const SYSTEM: u8 = 255;

const SCHEMA: &str = "
CREATE TABLE meta(key TEXT PRIMARY KEY, value TEXT NOT NULL);
-- one row per connection (or import); first/last: time span of its data
CREATE TABLE sessions(id INTEGER PRIMARY KEY, site TEXT NOT NULL, bus TEXT NOT NULL, source TEXT NOT NULL,
  first INTEGER, last INTEGER);
CREATE TABLE site_packs(site TEXT NOT NULL, pack INTEGER NOT NULL, PRIMARY KEY(site, pack)) WITHOUT ROWID;
-- the site of the value rows as a small number (sessions.site as text would be repeated in every row and index)
CREATE TABLE sites(id INTEGER PRIMARY KEY, site TEXT NOT NULL UNIQUE);
CREATE TABLE pack(site INTEGER NOT NULL, pack INTEGER NOT NULL, t INTEGER NOT NULL, session INTEGER NOT NULL, n INTEGER NOT NULL,
  current INTEGER, soc INTEGER, voltage INTEGER, remaining INTEGER, cycles INTEGER,
  cell_max INTEGER, cell_min INTEGER, temp_max INTEGER, temp_min INTEGER, ambient INTEGER, mosfet INTEGER,
  cells BLOB, temps BLOB,
  -- per minute row: min/max of the rows' cell spread (cell_max - cell_min, mV) and current; a raw row has its own twice
  spread_lo INTEGER, spread_hi INTEGER, i_lo INTEGER, i_hi INTEGER,
  -- the BMS's balancing bits (bit n = cell n+1), NULL without a parsed status; per minute row the OR of its rows,
  -- bal_rows of them with a bit set out of bal_n with a status (a raw row: 0/1 of 1)
  balancing INTEGER, bal_rows INTEGER, bal_n INTEGER,
  -- step 5 (see `pack_state_columns`): resolution, switch and operating-state counts, port voltage, last values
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
";

/// Migrations of an existing file, in order; a new file gets SCHEMA and counts them as done. The SQL is frozen
/// as it was written: later changes are new steps.
const MIGRATIONS: &[crate::migrate::Step] = &[site_keys, pack_spread, pack_balancing, pack_filter_per_site, pack_state_columns];

/// 1: `pack` and `system` keyed per site (from their session), so compaction no longer merges two installations'
/// rows of the same minute. Rows whose session is gone were in no site's view; they keep the empty site.
fn site_keys(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(
        "CREATE TABLE sites(id INTEGER PRIMARY KEY, site TEXT NOT NULL UNIQUE);
         INSERT INTO sites(site) SELECT DISTINCT site FROM sessions ORDER BY site;
         INSERT OR IGNORE INTO sites(site) SELECT '' WHERE EXISTS(SELECT 1 FROM pack WHERE session NOT IN (SELECT id FROM sessions))
           OR EXISTS(SELECT 1 FROM system WHERE session NOT IN (SELECT id FROM sessions));
         -- keyed, so the lookup per row is not a scan
         CREATE TEMP TABLE session_site(session INTEGER PRIMARY KEY, site INTEGER NOT NULL);
         INSERT INTO session_site SELECT x.id, s.id FROM sessions x JOIN sites s ON s.site = x.site;
         CREATE TABLE pack_new(site INTEGER NOT NULL, pack INTEGER NOT NULL, t INTEGER NOT NULL, session INTEGER NOT NULL, n INTEGER NOT NULL,
           current INTEGER, soc INTEGER, voltage INTEGER, remaining INTEGER, cycles INTEGER,
           cell_max INTEGER, cell_min INTEGER, temp_max INTEGER, temp_min INTEGER, ambient INTEGER, mosfet INTEGER,
           cells BLOB, temps BLOB, PRIMARY KEY(site, pack, t)) WITHOUT ROWID;
         INSERT INTO pack_new SELECT COALESCE((SELECT site FROM session_site WHERE session = p.session), (SELECT id FROM sites WHERE site = '')),
           pack, t, session, n, current, soc, voltage, remaining, cycles, cell_max, cell_min, temp_max, temp_min, ambient, mosfet, cells, temps FROM pack p;
         DROP TABLE pack;
         ALTER TABLE pack_new RENAME TO pack;
         CREATE INDEX pack_t ON pack(t);
         CREATE TABLE system_new(site INTEGER NOT NULL, t INTEGER NOT NULL, session INTEGER NOT NULL, n INTEGER NOT NULL,
           current INTEGER, soc INTEGER, voltage INTEGER, ccl INTEGER, dcl INTEGER, cvl INTEGER,
           cell_max INTEGER, cell_min INTEGER, PRIMARY KEY(site, t)) WITHOUT ROWID;
         INSERT INTO system_new SELECT COALESCE((SELECT site FROM session_site WHERE session = y.session), (SELECT id FROM sites WHERE site = '')),
           t, session, n, current, soc, voltage, ccl, dcl, cvl, cell_max, cell_min FROM system y;
         DROP TABLE system;
         ALTER TABLE system_new RENAME TO system;
         CREATE INDEX system_t ON system(t);
         DROP TABLE temp.session_site;",
    )
}

/// 2: spread and current range per row, so the health report can tell rest from load in minute rows. A row with
/// n = 1 off the minute is one answer and gets its own values; minute rows stay NULL (their spread is not recoverable),
/// also imported ones, which were always stored with n = 1 on the minute.
fn pack_spread(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(
        "ALTER TABLE pack ADD COLUMN spread_lo INTEGER;
         ALTER TABLE pack ADD COLUMN spread_hi INTEGER;
         ALTER TABLE pack ADD COLUMN i_lo INTEGER;
         ALTER TABLE pack ADD COLUMN i_hi INTEGER;
         UPDATE pack SET spread_lo = cell_max - cell_min, spread_hi = cell_max - cell_min, i_lo = current, i_hi = current WHERE n = 1 AND t % 60000 <> 0;",
    )
}

/// 3: the BMS's balancing bits per row (see SCHEMA). Rows from before stay NULL: nothing says whether they balanced.
fn pack_balancing(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(
        "ALTER TABLE pack ADD COLUMN balancing INTEGER;
         ALTER TABLE pack ADD COLUMN bal_rows INTEGER;
         ALTER TABLE pack ADD COLUMN bal_n INTEGER;",
    )
}

/// 4: an earlier build's one pack list for every installation (`settings.packs`) goes to each installation that has
/// recorded (`sites`) and has no choice of its own, so the upgrade never widens what one of them records; installations
/// without a recording so far record every pack. The move is kept as `moved` (shown until dismissed) and the old key
/// goes, so a repeat changes nothing. Plain JSON, not `Settings`, so the step stays as it is when the type changes.
fn pack_filter_per_site(db: &Connection) -> rusqlite::Result<()> {
    let Some(raw) = db.query_row("SELECT value FROM meta WHERE key = 'settings'", [], |r| r.get::<_, String>(0)).optional()? else { return Ok(()) };
    // a value this step cannot read is left exactly as it is (the app then starts from defaults, as before)
    let Ok(Value::Object(mut s)) = serde_json::from_str::<Value>(&raw) else { return Ok(()) };
    let Some(old) = s.remove("packs") else { return Ok(()) };
    let packs: Vec<u64> = old.as_array().map(|a| a.iter().filter_map(Value::as_u64).filter(|p| *p <= u8::MAX as u64).collect()).unwrap_or_default();
    if !packs.is_empty() {
        let sites: Vec<String> = db.prepare("SELECT site FROM sites WHERE site <> '' ORDER BY site")?.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        let targets = s.entry("targets").or_insert_with(|| json!({}));
        if !targets.is_object() {
            *targets = json!({});
        }
        let t = targets.as_object_mut().expect("an object");
        let mut moved = vec![];
        for site in sites {
            if !t.contains_key(&site) {
                t.insert(site.clone(), json!({ "packs": packs }));
                moved.push(site);
            }
        }
        s.insert("moved".into(), json!({ "packs": packs, "sites": moved }));
    }
    db.execute("UPDATE meta SET value = ?1 WHERE key = 'settings'", [Value::Object(s).to_string()])?;
    Ok(())
}

/// 5: per row the resolution and what the status, the telemetry and the master's values add (every count per row,
/// summed by compaction; rows from before stay NULL = unknown):
/// - pack `res`: 0 one answer, 1 a minute row (NULL: unknown, readers fall back to the row's contents);
/// - `sw_n` rows with a parsed status, of them `sw_dis`, `sw_chg`, `sw_lim`, `sw_heat` with that switch on (wire bits
///   0 discharge MOSFET, 1 charge MOSFET, 2 current limiter, 3 heater); `st_n` and `st_dis`, `st_chg`, `st_standby`,
///   `st_off` the same for the operating state's bits (0x01, 0x02, 0x10, 0x20);
/// - `port_sum` the sum of the output voltages (10 mV) of `port_n` answers with one (exact through reaggregation);
/// - `full_last` (10 mAh), `soh_last` (0.1 %), `e_chg_last`, `e_dis_last` (0.1 kWh): the last valid value in the row,
///   each with its own time (`full_t`, `soh_t`, `e_chg_t`, `e_dis_t`), so a later merge never moves it backwards;
/// - system `res` as above, `dvl_sum` the sum (10 mV) over `dvl_n`, `sf_n` rows with the master's flags, of them
///   `sf_chg_ok` charge allowed, `sf_dis_ok` discharge allowed, `sf_fault` a pack communication fault.
///
/// Each column only where the table lacks it, so a repeat changes nothing.
fn pack_state_columns(db: &Connection) -> rusqlite::Result<()> {
    const PACK: [&str; 21] = [
        "res", "sw_n", "sw_dis", "sw_chg", "sw_lim", "sw_heat", "st_n", "st_dis", "st_chg", "st_standby", "st_off", "port_sum", "port_n", "full_last", "soh_last", "e_chg_last", "e_dis_last",
        "full_t", "soh_t", "e_chg_t", "e_dis_t",
    ];
    const SYSTEM: [&str; 7] = ["res", "dvl_sum", "dvl_n", "sf_n", "sf_chg_ok", "sf_dis_ok", "sf_fault"];
    for (table, cols) in [("pack", &PACK[..]), ("system", &SYSTEM[..])] {
        for col in cols {
            let has: bool = db.query_row("SELECT EXISTS(SELECT 1 FROM pragma_table_info(?1) WHERE name = ?2)", [table, col], |r| r.get(0))?;
            if !has {
                db.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {col} INTEGER;"))?;
            }
        }
    }
    Ok(())
}

fn mark_migration(db: &Connection, n: usize) -> rusqlite::Result<()> {
    db.execute("INSERT OR REPLACE INTO meta(key, value) VALUES('migration', ?1)", [n.to_string()]).map(|_| ())
}

/// Additive, outside SCHEMA: an existing database gets it without a version bump.
const SNAPSHOTS: &str = "
CREATE TABLE IF NOT EXISTS param_snapshots(id INTEGER PRIMARY KEY, site TEXT NOT NULL, pack INTEGER NOT NULL,
  t INTEGER NOT NULL, kind TEXT NOT NULL, block TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS param_snapshots_pack ON param_snapshots(site, pack, id);
";

/// What a parameter snapshot records.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SnapshotKind {
    Read,
    Written,
    Refused,
}

impl SnapshotKind {
    pub fn as_str(self) -> &'static str {
        match self {
            SnapshotKind::Read => "read",
            SnapshotKind::Written => "written",
            SnapshotKind::Refused => "refused",
        }
    }
}

/// A parameter block of an earlier version: pack, time, kind, block.
pub type OldSnapshot = (u8, i64, String, Vec<u8>);

/// What `merge_site` did: rows moved per table and the ones a row of the target at the same pack and time kept out.
#[derive(Serialize, Deserialize, Default, Debug, PartialEq, Eq, Clone)]
pub struct SiteMerge {
    pub pack: u64,
    pub pack_dropped: u64,
    pub system: u64,
    pub system_dropped: u64,
}

/// The last write of a pack and the block it replaced (the read right before it).
#[derive(Debug, Default, PartialEq)]
pub struct LastWrite {
    pub at: Option<i64>,
    pub previous: Option<Vec<u8>>,
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    (0..s.len()).step_by(2).map(|i| s.get(i..i + 2).and_then(|h| u8::from_str_radix(h, 16).ok())).collect()
}

pub fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Settings {
    /// Record while connected. Off by default.
    pub enabled: bool,
    /// What to record, per installation id; one without an entry records every polled pack and the master's values
    /// as `system` says.
    pub targets: BTreeMap<String, Target>,
    /// The master's Modbus system values (CAN socket bus only) for an installation without its own choice
    /// (`Target::system`).
    pub system: bool,
    /// Minimum seconds between two rows of the same pack (0 = every poll).
    pub interval_s: u64,
    /// Days every answer is kept; older ones are merged into minute values.
    pub keep_full_days: u32,
    /// Days minute values are kept after that; 0 = forever.
    pub keep_minutes_days: u32,
    /// Migration 4's move of an earlier build's one pack list to the installations that recorded under it, shown in
    /// the recording until dismissed: the list and the installations that got it.
    pub moved: Option<MovedTargets>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct MovedTargets {
    pub packs: Vec<u8>,
    pub sites: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { enabled: false, targets: BTreeMap::new(), system: true, interval_s: 0, keep_full_days: 30, keep_minutes_days: 0, moved: None }
    }
}

/// The packs to record of one installation: None = every polled pack, also ones found later; a list = only these
/// (empty: none, only the master's values). `system`: the master's values for this installation (None: the global
/// `Settings::system`), kept with the packs so „only the master“ of one bank never switches another one.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct Target {
    pub packs: Option<Vec<u8>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub system: Option<bool>,
}

impl Settings {
    /// Whether a pack of installation `site` is recorded.
    pub fn records(&self, site: &str, address: u8) -> bool {
        self.targets.get(site).and_then(|t| t.packs.as_ref()).is_none_or(|list| list.contains(&address))
    }

    /// Whether the master's values of installation `site` are recorded.
    pub fn records_system(&self, site: &str) -> bool {
        self.targets.get(site).and_then(|t| t.system).unwrap_or(self.system)
    }

}

#[derive(Serialize, Clone, Default)]
pub struct Status {
    pub settings: Settings,
    /// recording right now (enabled and connected)
    pub active: bool,
    pub path: Option<String>,
    pub bytes: u64,
    /// rows written since the app started
    pub rows: u64,
    /// the time of the latest row written on the current (or last) connection, pack or master, and that
    /// connection's installation: never another installation's save
    pub last_row: Option<i64>,
    pub last_site: Option<String>,
    /// the first row written on that connection (the post-flash check names it, also after leaving the view)
    pub first_row: Option<i64>,
    /// Generation of the active recorder connection. A disconnected status retains rows for display only.
    pub recorder_gen: Option<u64>,
    /// the packs with a row written on that connection, and whether a master row was
    pub saved_packs: Vec<u8>,
    pub saved_system: bool,
    /// the database is being prepared (a migration of a big file takes a while); recording starts after it
    pub preparing: bool,
    /// connected, but waiting until the bank is decided (`bank.rs`): nothing is recorded meanwhile
    pub held: bool,
    /// why: "pending" (no read decided yet), "confirm" (only boards this installation does not know yet), "foreign"
    pub held_reason: Option<&'static str>,
    pub error: Option<String>,
}

/// The recording side: one write connection, used by the polling thread.
#[derive(Default)]
pub struct History {
    db: Option<Connection>,
    path: Option<PathBuf>,
    settings: Settings,
    /// site and bus of the current connection, if any
    link: Option<(String, String)>,
    /// the session rows go to and its site's key in `sites`
    session: Option<(i64, i64)>,
    /// the connection's bank is not decided yet, or a pack of another installation is unconfirmed: nothing is
    /// recorded (see `bank.rs`)
    held: bool,
    held_reason: Option<&'static str>,
    /// paused while a backup and a clear run (`storage.rs`): rows meanwhile are dropped, so nothing unsaved is deleted
    paused: bool,
    /// the file is being created or migrated (`prepare`), not open yet
    preparing: bool,
    last: HashMap<u8, i64>,
    open_events: OpenEvents,
    /// per pack, the time of its latest status answer in this session: a feed session (`mqtt_source.rs`) ends its open
    /// events there, on the add-on's clock, not at the Monitor's
    last_status: HashMap<u8, i64>,
    last_maintain: i64,
    rows: u64,
    last_row: Option<i64>,
    first_row: Option<i64>,
    recorder_gen: Option<u64>,
    /// what the current (or last) connection saved: its site, packs and whether master values
    saved: Option<(String, std::collections::BTreeSet<u8>, bool)>,
    error: Option<String>,
    /// the live cache the MCP server copies from (`ai_live.rs`): told the recorder's state on every change
    live: Option<Arc<crate::ai_live::Cache>>,
}

pub type SharedHistory = Arc<Mutex<History>>;

/// Alarms currently active per pack: alarm id (help id, e.g. alarm.ev2.b1) → event row id.
type OpenEvents = HashMap<u8, HashMap<String, i64>>;

/// Open (or create) a database at `path` with the current schema.
fn open_db(path: &Path) -> Result<Connection, String> {
    let e = |e: rusqlite::Error| format!("{}: {e}", path.display());
    if path.exists() {
        let version: i32 = Connection::open(path).and_then(|c| c.pragma_query_value(None, "user_version", |r| r.get(0))).map_err(e)?;
        if version != SCHEMA_VERSION {
            // not a history file of this layout family (migrations keep the version): keep it aside
            let aside = path.with_extension(format!("sqlite.v{version}-{}", now_ms()));
            std::fs::rename(path, &aside).map_err(|err| format!("{}: {err}", path.display()))?;
            for ext in ["sqlite-wal", "sqlite-shm"] {
                let _ = std::fs::remove_file(path.with_extension(ext));
            }
        }
    }
    let fresh = !path.exists();
    let c = Connection::open(path).map_err(e)?;
    c.busy_timeout(std::time::Duration::from_secs(5)).map_err(e)?;
    if fresh {
        // auto_vacuum must be set before the first table
        c.execute_batch("PRAGMA auto_vacuum = INCREMENTAL;").map_err(e)?;
        // all of it or nothing: a half-created file would later count as an old one
        let tx = c.unchecked_transaction().map_err(e)?;
        tx.execute_batch(SCHEMA).map_err(e)?;
        tx.pragma_update(None, "user_version", SCHEMA_VERSION).map_err(e)?;
        mark_migration(&tx, MIGRATIONS.len()).map_err(e)?;
        tx.commit().map_err(e)?;
    } else {
        // before anything reads or compacts the file
        let done: Option<String> = c.query_row("SELECT value FROM meta WHERE key = 'migration'", [], |r| r.get(0)).optional().map_err(e)?;
        crate::migrate::run(&c, Some(path), done.and_then(|d| d.parse().ok()).unwrap_or(0), MIGRATIONS, mark_migration)?;
    }
    c.execute_batch(SNAPSHOTS).map_err(e)?;
    c.pragma_update(None, "journal_mode", "WAL").map_err(e)?;
    c.pragma_update(None, "synchronous", "NORMAL").map_err(e)?;
    Ok(c)
}

/// A read connection for queries and exports, so they do not block the recording.
pub fn reader(path: &Path) -> Result<Connection, String> {
    let c = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    c.busy_timeout(std::time::Duration::from_secs(5)).map_err(|e| e.to_string())?;
    Ok(c)
}

impl History {
    /// `prepare` and `attach` in one go (the app runs them apart).
    #[cfg(test)]
    pub fn open(&mut self, path: &Path) -> Result<(), String> {
        let db = Self::prepare(path)?;
        self.attach(db, path)
    }

    /// Create or migrate the file. A migration of a big file takes a while, so this runs without holding the
    /// recorder (see `set_preparing`); `attach` then puts the connection to use.
    pub fn prepare(path: &Path) -> Result<Connection, String> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        open_db(path)
    }

    pub fn set_preparing(&mut self, on: bool) {
        self.preparing = on;
    }

    /// Writes to a pack wait while this is true: their snapshots (the state before) would be lost.
    pub fn preparing(&self) -> bool {
        self.preparing
    }

    /// Opening failed: the recording stays off and the status shows why.
    pub fn failed(&mut self, error: String) {
        self.preparing = false;
        self.error = Some(error);
    }

    pub fn attach(&mut self, db: Connection, path: &Path) -> Result<(), String> {
        self.preparing = false;
        self.settings = db
            .query_row("SELECT value FROM meta WHERE key = 'settings'", [], |r| r.get::<_, String>(0))
            .optional()
            .map_err(|e| e.to_string())?
            .and_then(|s| serde_json::from_str::<Settings>(&s).ok())
            .unwrap_or_default();
        // events left open by a crash end where their session's data ends, never before they began
        db.execute("UPDATE events SET end = MAX(start, COALESCE((SELECT last FROM sessions WHERE id = events.session), start)) WHERE end IS NULL", [])
            .map_err(|e| e.to_string())?;
        self.db = Some(db);
        self.path = Some(path.to_path_buf());
        self.maintain(now_ms());
        self.publish();
        Ok(())
    }

    pub fn path(&self) -> Option<PathBuf> {
        self.path.clone()
    }

    /// Tell the live cache from now on (`ai_live.rs`).
    pub fn set_live(&mut self, cache: Arc<crate::ai_live::Cache>) {
        self.live = Some(cache);
        self.publish();
    }

    /// The recorder's state for the live cache: on every row written and on every change of target, hold, start, stop
    /// and connection, so the MCP side never shows an older one.
    fn publish(&self) {
        let Some(cache) = &self.live else { return };
        let site = self.saved.as_ref().map(|s| s.0.clone());
        let target = site.as_deref().and_then(|s| self.settings.targets.get(s));
        let on = self.settings.enabled && self.link.is_some();
        cache.recording(openbms_read::live::Recording {
            enabled: self.settings.enabled,
            active: on && self.db.is_some() && !self.held && !self.paused,
            held: on && self.held,
            held_reason: if on && self.held { self.held_reason } else { None },
            link: self.recorder_gen,
            packs: target.and_then(|t| t.packs.clone()),
            system: site.as_deref().is_some_and(|s| self.settings.records_system(s)),
            site,
            interval_s: self.settings.interval_s,
            first_row: self.first_row,
            last_row: self.last_row,
            saved_packs: self.saved.as_ref().map_or(vec![], |s| s.1.iter().copied().collect()),
            saved_system: self.saved.as_ref().is_some_and(|s| s.2),
        });
    }

    pub fn status(&self) -> Status {
        let bytes = self.path.as_ref().map_or(0, |p| {
            ["sqlite", "sqlite-wal"].iter().map(|ext| std::fs::metadata(p.with_extension(ext)).map_or(0, |m| m.len())).sum()
        });
        Status {
            settings: self.settings.clone(),
            active: self.settings.enabled && self.link.is_some() && self.db.is_some() && !self.held && !self.paused,
            path: self.path.as_ref().map(|p| p.display().to_string()),
            bytes,
            rows: self.rows,
            last_row: self.last_row,
            first_row: self.first_row,
            recorder_gen: self.recorder_gen,
            last_site: self.saved.as_ref().map(|s| s.0.clone()),
            saved_packs: self.saved.as_ref().map_or(vec![], |s| s.1.iter().copied().collect()),
            saved_system: self.saved.as_ref().is_some_and(|s| s.2),
            preparing: self.preparing,
            held: self.settings.enabled && self.link.is_some() && self.held,
            held_reason: if self.settings.enabled && self.link.is_some() && self.held { self.held_reason } else { None },
            error: self.error.clone(),
        }
    }

    pub fn set_settings(&mut self, s: Settings) -> Result<Status, String> {
        let db = self.db.as_ref().ok_or("history database not open")?;
        db.execute("INSERT OR REPLACE INTO meta(key, value) VALUES('settings', ?1)", [serde_json::to_string(&s).map_err(|e| e.to_string())?])
            .map_err(|e| e.to_string())?;
        let retention = s.keep_full_days != self.settings.keep_full_days || s.keep_minutes_days != self.settings.keep_minutes_days;
        if !s.enabled {
            self.end_session(now_ms());
        }
        self.settings = s;
        if retention {
            self.maintain(now_ms());
        }
        self.publish();
        Ok(self.status())
    }

    #[cfg(test)]
    pub fn connected(&mut self, site: &str, bus: &str) {
        self.connected_on(site, bus, 1);
    }

    /// A connection is up: rows from now on belong to a new session (created with its first row).
    pub fn connected_on(&mut self, site: &str, bus: &str, gen: u64) {
        self.end_session(now_ms());
        self.link = Some((site.to_string(), bus.to_string()));
        self.recorder_gen = Some(gen);
        // the last save shown is this connection's (none yet)
        self.last_row = None;
        self.first_row = None;
        self.saved = Some((site.to_string(), Default::default(), false));
        self.held = false;
        self.held_reason = None;
        self.publish();
    }

    pub fn disconnected(&mut self) {
        self.end_session(now_ms());
        self.link = None;
        self.recorder_gen = None;
        self.held = false;
        self.held_reason = None;
        self.publish();
    }

    #[cfg(test)]
    pub fn is_held(&self) -> bool {
        self.held
    }

    /// Pause recording for a backup and clear (`storage.rs`), independent of the bank's hold: a new connection does not
    /// resume it. Pausing ends the running session.
    pub fn pause(&mut self, on: bool) {
        if on && !self.paused {
            self.end_session(now_ms());
        }
        self.paused = on;
        self.publish();
    }

    /// `hold` with its reason for the UI (None: record).
    pub fn hold_for(&mut self, reason: Option<&'static str>) {
        self.hold(reason.is_some());
        self.held_reason = reason;
        self.publish();
    }

    /// Hold (or resume) recording for the current connection. Rows that arrive while held are dropped, not kept for
    /// later; holding ends the running session, resuming starts a new one with the next row.
    pub fn hold(&mut self, on: bool) {
        if on && !self.held {
            self.end_session(now_ms());
        }
        self.held = on;
        self.publish();
    }

    /// End the running session: its open events end at `t`, or for a session whose times come from another clock (the
    /// add-on's feed, bus "mqtt") at each pack's latest status answer, never before they began.
    fn end_session(&mut self, t: i64) {
        let feed = self.link.as_ref().is_some_and(|l| l.1 == "mqtt");
        let last = std::mem::take(&mut self.last_status);
        let fallback = last.values().copied().max();
        if let (Some(db), Some(_)) = (self.db.as_ref(), self.session) {
            close_events(db, &mut self.open_events, |p| if feed { last.get(&p).copied().or(fallback).unwrap_or(t) } else { t });
        }
        self.open_events.clear();
        self.last_status.clear();
        self.session = None;
        self.last.clear();
    }

    /// The session rows go to and its site key, if recording; created with the first row.
    fn session(&mut self) -> Option<(i64, i64)> {
        if !self.settings.enabled || self.held || self.paused {
            return None;
        }
        if self.session.is_none() {
            let (site, bus) = self.link.clone()?;
            let db = self.db.as_ref()?;
            let r = site_id(db, &site).and_then(|id| {
                db.execute("INSERT INTO sessions(site, bus, source) VALUES(?1, ?2, 'live')", params![site, bus])?;
                Ok((db.last_insert_rowid(), id))
            });
            match r {
                Ok(s) => self.session = Some(s),
                Err(e) => self.error = Some(e.to_string()),
            }
        }
        self.session
    }

    /// A pack answer (PackUpdate as JSON) received at `t`. Events are tracked on every answer at `t` (after the status
    /// read), values per the interval at the telemetry's own read time (`read_at`, else `t`).
    pub fn pack(&mut self, t: i64, address: u8, update: &Value) {
        let (event_t, t) = (t, update["read_at"].as_i64().unwrap_or(t));
        if self.link.as_ref().is_some_and(|l| !self.settings.records(&l.0, address)) {
            return;
        }
        let Some((session, site_key)) = self.session() else { return };
        let due = self.due(address, t);
        let site = self.link.as_ref().map(|l| l.0.clone()).unwrap_or_default();
        let Some(db) = self.db.as_ref() else { return };
        let r = (|| -> rusqlite::Result<bool> {
            // every status answer extends the session to its time (an open event's end after a crash)
            track_events(db, &mut self.open_events, session, event_t, address, update, None)?;
            if update["status"].is_object() {
                self.last_status.insert(address, event_t);
                db.prepare_cached("UPDATE sessions SET last = MAX(COALESCE(last, ?2), ?2) WHERE id = ?1")?.execute(params![session, event_t])?;
            }
            if !due {
                return Ok(false);
            }
            let wrote = insert_pack(db, site_key, session, t, address, update, false)?;
            if wrote {
                touch(db, session, &site, address, t)?;
            }
            Ok(wrote)
        })();
        if matches!(r, Ok(true)) {
            if let Some(s) = self.saved.as_mut() {
                s.1.insert(address);
            }
        }
        self.after_write(r, t);
    }

    /// The master's system values (SystemUpdate as JSON).
    pub fn system(&mut self, t: i64, update: &Value) {
        if !self.link.as_ref().is_some_and(|l| self.settings.records_system(&l.0)) {
            return;
        }
        let Some((session, site_key)) = self.session() else { return };
        if !self.due(SYSTEM, t) {
            return;
        }
        let Some(db) = self.db.as_ref() else { return };
        let r = insert_system(db, site_key, session, t, update, false).and_then(|wrote| {
            if wrote {
                db.execute("UPDATE sessions SET first = COALESCE(first, ?2), last = ?2 WHERE id = ?1", params![session, t])?;
            }
            Ok(wrote)
        });
        if matches!(r, Ok(true)) {
            if let Some(s) = self.saved.as_mut() {
                s.2 = true;
            }
        }
        self.after_write(r, t);
    }

    fn after_write(&mut self, r: rusqlite::Result<bool>, t: i64) {
        match r {
            Ok(true) => {
                self.rows += 1;
                self.last_row = Some(self.last_row.map_or(t, |l| l.max(t)));
                self.first_row.get_or_insert(t);
                self.error = None;
                self.publish();
            }
            Ok(false) => {}
            Err(e) => self.error = Some(e.to_string()),
        }
        if t - self.last_maintain > 3_600_000 {
            self.maintain(t);
        }
    }

    fn due(&mut self, source: u8, t: i64) -> bool {
        let interval = self.settings.interval_s as i64 * 1000;
        match self.last.get(&source) {
            Some(&last) if interval > 0 && t - last < interval => false,
            _ => {
                self.last.insert(source, t);
                true
            }
        }
    }

    /// Merge old rows into minute values and delete what is past the retention.
    pub fn maintain(&mut self, now: i64) {
        self.last_maintain = now;
        let Some(db) = self.db.as_ref() else { return };
        if let Err(e) = maintain(db, &self.settings, now) {
            self.error = Some(format!("maintenance: {e}"));
        }
    }

    /// Delete all data of one installation, or everything (site None). The deletes run in one transaction, so a
    /// failure (e.g. a full disk) leaves the recording as it was; checkpoint and VACUUM follow on their own: they only
    /// give the space back, and a failure there loses nothing (the next clear or start tries again).
    pub fn clear(&mut self, site: Option<&str>) -> Result<Cleared, String> {
        self.end_session(now_ms());
        let db = self.db.as_ref().ok_or("history database not open")?;
        clear_then_compact(db, site, |db| db.execute_batch("PRAGMA wal_checkpoint(TRUNCATE); VACUUM;"))
    }

    /// An installation goes for good: its recording (`clear`) and its pack list.
    pub fn delete_site(&mut self, site: &str) -> Result<Cleared, String> {
        let done = self.clear(Some(site))?;
        let db = self.db.as_ref().ok_or("history database not open")?;
        db.execute("DELETE FROM site_packs WHERE site = ?1", [site]).map_err(e2s)?;
        Ok(done)
    }

    /// Give a site's recording, pack list and parameter snapshots another key (e.g. an installation id) in one
    /// transaction. The new key must be unused: merging two sites is `merge_site`.
    #[cfg(test)]
    pub fn rename_site(&mut self, old: &str, new: &str) -> Result<(), String> {
        self.end_session(now_ms());
        let db = self.db.as_ref().ok_or("history database not open")?;
        let used: bool = db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sites WHERE site = ?1) OR EXISTS(SELECT 1 FROM sessions WHERE site = ?1)
                   OR EXISTS(SELECT 1 FROM site_packs WHERE site = ?1) OR EXISTS(SELECT 1 FROM param_snapshots WHERE site = ?1)",
                [new],
                |r| r.get(0),
            )
            .map_err(e2s)?;
        if used {
            return Err("site-taken".into());
        }
        let tx = db.unchecked_transaction().map_err(e2s)?;
        for table in ["sites", "sessions", "site_packs", "param_snapshots"] {
            tx.execute(&format!("UPDATE {table} SET site = ?2 WHERE site = ?1"), params![old, new]).map_err(e2s)?;
        }
        tx.commit().map_err(e2s)?;
        if let Some(link) = self.link.as_mut().filter(|l| l.0 == old) {
            link.0 = new.to_string();
        }
        Ok(())
    }

    /// Merge the recording of site `old` into `new` (an installation id) in one transaction. An unused `new` simply
    /// takes the key; else rows are re-keyed and a row of `new` at the same pack and time wins (INSERT OR IGNORE):
    /// the losers are counted, never dropped without a count.
    pub fn merge_site(&mut self, old: &str, new: &str) -> Result<SiteMerge, String> {
        if old == new {
            return Ok(SiteMerge::default());
        }
        self.end_session(now_ms());
        let db = self.db.as_ref().ok_or("history database not open")?;
        let tx = db.unchecked_transaction().map_err(e2s)?;
        let old_id: Option<i64> = tx.query_row("SELECT id FROM sites WHERE site = ?1", [old], |r| r.get(0)).optional().map_err(e2s)?;
        let count = |table: &str, id: i64| -> Result<u64, String> {
            tx.query_row(&format!("SELECT COUNT(*) FROM {table} WHERE site = ?1"), [id], |r| r.get::<_, i64>(0)).map(|n| n as u64).map_err(e2s)
        };
        let mut m = SiteMerge::default();
        if let Some(o) = old_id {
            m.pack = count("pack", o)?;
            m.system = count("system", o)?;
        }
        let used: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sites WHERE site = ?1) OR EXISTS(SELECT 1 FROM sessions WHERE site = ?1)
                   OR EXISTS(SELECT 1 FROM site_packs WHERE site = ?1) OR EXISTS(SELECT 1 FROM param_snapshots WHERE site = ?1)",
                [new],
                |r| r.get(0),
            )
            .map_err(e2s)?;
        if !used {
            for table in ["sites", "sessions", "site_packs", "param_snapshots"] {
                tx.execute(&format!("UPDATE {table} SET site = ?2 WHERE site = ?1"), params![old, new]).map_err(e2s)?;
            }
        } else {
            let new_id = site_id(&tx, new).map_err(e2s)?;
            if let Some(o) = old_id {
                let pack = tx
                    .execute(
                        "INSERT OR IGNORE INTO pack(site, pack, t, session, n, current, soc, voltage, remaining, cycles, cell_max, cell_min, temp_max, temp_min,
                           ambient, mosfet, cells, temps, spread_lo, spread_hi, i_lo, i_hi, balancing, bal_rows, bal_n,
                           res, sw_n, sw_dis, sw_chg, sw_lim, sw_heat, st_n, st_dis, st_chg, st_standby, st_off, port_sum, port_n, full_last, soh_last, e_chg_last, e_dis_last, full_t, soh_t, e_chg_t, e_dis_t)
                         SELECT ?2, pack, t, session, n, current, soc,
                           voltage, remaining, cycles, cell_max, cell_min, temp_max, temp_min, ambient, mosfet, cells, temps, spread_lo, spread_hi, i_lo, i_hi,
                           balancing, bal_rows, bal_n,
                           res, sw_n, sw_dis, sw_chg, sw_lim, sw_heat, st_n, st_dis, st_chg, st_standby, st_off, port_sum, port_n, full_last, soh_last, e_chg_last, e_dis_last, full_t, soh_t, e_chg_t, e_dis_t
                         FROM pack WHERE site = ?1",
                        [o, new_id],
                    )
                    .map_err(e2s)? as u64;
                let system = tx
                    .execute(
                        "INSERT OR IGNORE INTO system(site, t, session, n, current, soc, voltage, ccl, dcl, cvl, cell_max, cell_min, res, dvl_sum, dvl_n, sf_n, sf_chg_ok, sf_dis_ok, sf_fault)
                         SELECT ?2, t, session, n, current, soc, voltage, ccl, dcl, cvl, cell_max, cell_min, res, dvl_sum, dvl_n, sf_n, sf_chg_ok, sf_dis_ok, sf_fault
                         FROM system WHERE site = ?1",
                        [o, new_id],
                    )
                    .map_err(e2s)? as u64;
                (m.pack_dropped, m.system_dropped) = (m.pack - pack, m.system - system);
                for sql in ["DELETE FROM pack WHERE site = ?1", "DELETE FROM system WHERE site = ?1", "DELETE FROM sites WHERE id = ?1"] {
                    tx.execute(sql, [o]).map_err(e2s)?;
                }
            }
            tx.execute("UPDATE sessions SET site = ?2 WHERE site = ?1", params![old, new]).map_err(e2s)?;
            tx.execute("INSERT OR IGNORE INTO site_packs(site, pack) SELECT ?2, pack FROM site_packs WHERE site = ?1", params![old, new]).map_err(e2s)?;
            tx.execute("DELETE FROM site_packs WHERE site = ?1", [old]).map_err(e2s)?;
            tx.execute("UPDATE param_snapshots SET site = ?2 WHERE site = ?1", params![old, new]).map_err(e2s)?;
        }
        // the import markers go with the rows (both ways): deleting `new` frees them for a restore of the same bundle
        tx.execute("UPDATE meta SET value = ?2 WHERE key LIKE 'import:%' AND value = ?1", params![old, new]).map_err(e2s)?;
        // the counts with the move itself, so a repeat after an interruption still reports what moved
        if m != SiteMerge::default() {
            let prev = merge_record(&tx, old, new).map_err(e2s)?.unwrap_or_default();
            let sum = SiteMerge { pack: prev.pack + m.pack, pack_dropped: prev.pack_dropped + m.pack_dropped, system: prev.system + m.system, system_dropped: prev.system_dropped + m.system_dropped };
            tx.execute("INSERT OR REPLACE INTO meta(key, value) VALUES(?1, ?2)", params![merge_key(old, new), serde_json::to_string(&sum).unwrap_or_default()]).map_err(e2s)?;
        }
        tx.commit().map_err(e2s)?;
        if let Some(link) = self.link.as_mut().filter(|l| l.0 == old) {
            link.0 = new.to_string();
        }
        Ok(m)
    }

    /// What every merge of `old` into `new` moved so far (kept with the moves).
    pub fn merged(&self, old: &str, new: &str) -> Result<SiteMerge, String> {
        let db = self.db.as_ref().ok_or("history database not open")?;
        Ok(merge_record(db, old, new).map_err(e2s)?.unwrap_or_default())
    }

    /// Whether the file is open (not being prepared, not failed).
    pub fn ready(&self) -> bool {
        self.db.is_some() && !self.preparing
    }

    /// Every site key in the file (sessions, pack lists, value rows, parameter blocks of earlier versions).
    pub fn site_keys(&self) -> Result<Vec<String>, String> {
        let db = self.db.as_ref().ok_or("history database not open")?;
        let mut st = db
            .prepare("SELECT site FROM sessions UNION SELECT site FROM site_packs UNION SELECT site FROM sites UNION SELECT site FROM param_snapshots ORDER BY 1")
            .map_err(e2s)?;
        let rows = st.query_map([], |r| r.get(0)).map_err(e2s)?.collect::<rusqlite::Result<Vec<String>>>();
        rows.map_err(e2s)
    }

    /// The parameter blocks earlier versions kept here for a site: (pack, time, kind, block), oldest first.
    /// Unreadable blocks are skipped and counted (second value).
    pub fn old_snapshots(&self, site: &str) -> Result<(Vec<OldSnapshot>, usize), String> {
        let db = self.db.as_ref().ok_or("history database not open")?;
        let mut st = db.prepare("SELECT pack, t, kind, block FROM param_snapshots WHERE site = ?1 ORDER BY t, id").map_err(e2s)?;
        let rows = st
            .query_map([site], |r| Ok((r.get::<_, u8>(0)?, r.get::<_, i64>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?)))
            .map_err(e2s)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(e2s)?;
        let total = rows.len();
        let good: Vec<OldSnapshot> = rows.into_iter().filter_map(|(p, t, k, b)| Some((p, t, k, unhex(&b)?))).collect();
        let skipped = total - good.len();
        Ok((good, skipped))
    }

    /// After their move to the installation: the parameter blocks of a site are no longer kept here.
    pub fn drop_old_snapshots(&self, site: &str) -> Result<(), String> {
        let db = self.db.as_ref().ok_or("history database not open")?;
        db.execute("DELETE FROM param_snapshots WHERE site = ?1", [site]).map_err(e2s)?;
        Ok(())
    }

    /// The installation (site) the recorder writes to now, if connected.
    #[cfg(test)]
    pub fn site(&self) -> Option<&str> {
        self.link.as_ref().map(|l| l.0.as_str())
    }

    /// The recording of an installation bundle, once per export id (see `import_bundle`).
    pub fn import_bundle(&mut self, values: Option<&Path>, events: Option<&Path>, site: &str, export_id: &str) -> Result<ImportStats, String> {
        let db = self.db.as_mut().ok_or("history database not open")?;
        import_bundle(db, values, events, site, export_id)
    }

    /// Import a JSON Lines recording (the format of earlier versions and of the export) as its own session.
    pub fn import(&mut self, file: &Path, site: &str) -> Result<ImportStats, String> {
        let db = self.db.as_mut().ok_or("history database not open")?;
        import(db, file, site)
    }
}

fn e2s(e: rusqlite::Error) -> String {
    e.to_string()
}

/// What a clear did: the rows are gone in any case; `compacted` false means the file did not shrink (e.g. a full
/// disk), the space is reused by later rows and the next clear or start tries again.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct Cleared {
    pub compacted: bool,
}

/// The deletes, then giving the space back (`compact`). Only the deletes decide: once they are committed the recording
/// is gone, so a failing compaction is said in the result, not reported as a failed delete.
fn clear_then_compact(db: &Connection, site: Option<&str>, compact: impl FnOnce(&Connection) -> rusqlite::Result<()>) -> Result<Cleared, String> {
    clear_rows(db, site).map_err(e2s)?;
    let compacted = match compact(db) {
        Ok(()) => true,
        Err(e) => {
            eprintln!("history: space not given back after the delete: {e}");
            false
        }
    };
    Ok(Cleared { compacted })
}

/// The deletes of `History::clear` in one transaction.
fn clear_rows(db: &Connection, site: Option<&str>) -> rusqlite::Result<()> {
    let tx = db.unchecked_transaction()?;
    match site {
        Some(s) => {
            for table in ["pack", "system"] {
                tx.execute(&format!("DELETE FROM {table} WHERE site = (SELECT id FROM sites WHERE site = ?1)"), [s])?;
            }
            tx.execute("DELETE FROM events WHERE session IN (SELECT id FROM sessions WHERE site = ?1)", [s])?;
            // the pack list (`site_packs`) and the parameter states stay: only the recorded values go
            for table in ["sessions", "sites"] {
                tx.execute(&format!("DELETE FROM {table} WHERE site = ?1"), [s])?;
            }
            // a deleted installation's bundles can be imported again (a restore)
            tx.execute("DELETE FROM meta WHERE key LIKE 'import:%' AND value = ?1", [s])?;
        }
        None => tx.execute_batch(
            "DELETE FROM pack; DELETE FROM system; DELETE FROM events; DELETE FROM sessions; DELETE FROM sites; DELETE FROM meta WHERE key LIKE 'import:%';",
        )?,
    }
    tx.commit()
}

// ---------------------------------------------------------------------------------------------
// writing

fn scaled(v: &Value, factor: f64) -> Option<i64> {
    v.as_f64().map(|x| (x * factor).round() as i64)
}

fn blob_u16(vals: &[i64]) -> Vec<u8> {
    vals.iter().flat_map(|&v| (v.clamp(0, u16::MAX as i64) as u16).to_le_bytes()).collect()
}
fn blob_i16(vals: &[i64]) -> Vec<u8> {
    vals.iter().flat_map(|&v| (v.clamp(i16::MIN as i64, i16::MAX as i64) as i16).to_le_bytes()).collect()
}
/// One pack row from a PackUpdate; false if the answer carries no telemetry.
/// `keep_existing`: an import never overwrites what is already there (same pack and time).
fn insert_pack(db: &Connection, site: i64, session: i64, t: i64, address: u8, update: &Value, keep_existing: bool) -> rusqlite::Result<bool> {
    let tm = &update["telemetry"];
    if !tm.is_object() {
        return Ok(false);
    }
    // cell positions are kept: a list with an entry that is no number stores no cells at all (NULL), never a shorter
    // list whose cells would move up one place
    let cells: Option<Vec<i64>> = tm["cell_voltages"].as_array().and_then(|a| a.iter().map(|v| scaled(v, 1000.0)).collect());
    let temps: Vec<i64> = tm["cell_temperatures"].as_array().map_or(vec![], |a| a.iter().filter_map(|v| scaled(v, 10.0)).collect());
    // like the live view: the 1 mA idle current where the regular value reads 0
    let current = match scaled(&tm["current"], 1000.0) {
        Some(0) | None => tm["idle_current_ma"].as_i64().or(Some(0)),
        c => c,
    };
    let (own_max, own_min) = (cells.iter().flatten().max().copied(), cells.iter().flatten().min().copied());
    // an exported row carries its ranges (null for a minute row from before they were kept); a minute row of an
    // export without them has none: its averaged cells would understate the spread. Older exports lack `samples`
    // too, so an imported row on the minute counts as a minute row.
    let merged = tm["samples"].as_i64().is_some_and(|n| n > 1) || (keep_existing && t % MINUTE_MS == 0);
    // a minute row's extremes come with its export (the minute's highest and lowest cell), not from its averaged cells
    let (cell_max, cell_min) = if merged { (scaled(&tm["cell_max"], 1000.0).or(own_max), scaled(&tm["cell_min"], 1000.0).or(own_min)) } else { (own_max, own_min) };
    // the answers a row stands for: an export carries them (`samples`), so an imported minute row stays a minute row
    // and a single answer stays one, whatever its time; a live answer is one
    let n = tm["samples"].as_i64().filter(|&n| n >= 1).unwrap_or(1);
    let range = |key: &str, scale: f64, own: Option<i64>| match tm.get(key) {
        Some(v) => scaled(v, scale),
        None if merged => None,
        None => own,
    };
    let spread = cell_max.zip(cell_min).map(|(a, b)| a - b);
    // the balancing bits: an export carries them with the values, a live answer in its status; NULL without a parsed
    // status (0 would say „none balanced“)
    let balancing = match tm.get("balancing") {
        Some(v) => v.as_i64(),
        None => update["status"]["balancing"].as_i64(),
    };
    // the counts of a minute row come with its export; bits from a status are one answer's
    let bal = |key: &str, own: Option<i64>| match tm.get(key) {
        Some(v) => v.as_i64(),
        None if merged && tm.get("balancing").is_some() => None,
        None => own,
    };
    let v = PackState::of(tm, &update["status"], t, merged, keep_existing).values();
    let changed = db
        .prepare_cached(&format!(
            "INSERT OR {} INTO pack(pack, t, session, n, current, soc, voltage, remaining, cycles, cell_max, cell_min,
               temp_max, temp_min, ambient, mosfet, cells, temps, site, spread_lo, spread_hi, i_lo, i_hi, balancing, bal_rows, bal_n,
               res, sw_n, sw_dis, sw_chg, sw_lim, sw_heat, st_n, st_dis, st_chg, st_standby, st_off, port_sum, port_n, full_last, soh_last, e_chg_last, e_dis_last, full_t, soh_t, e_chg_t, e_dis_t)
               VALUES(?1, ?2, ?3, ?25, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24,
               ?26, ?27, ?28, ?29, ?30, ?31, ?32, ?33, ?34, ?35, ?36, ?37, ?38, ?39, ?40, ?41, ?42, ?43, ?44, ?45, ?46)",
            if keep_existing { "IGNORE" } else { "REPLACE" }
        ))?
        .execute(params![
        address,
        t,
        session,
        current,
        scaled(&tm["soc"], 10.0),
        scaled(&tm["pack_voltage"], 100.0),
        scaled(&tm["remaining_capacity_ah"], 100.0),
        tm["cycles"].as_i64(),
        cell_max,
        cell_min,
        // an export carries the minute's extremes; else the sensors' own
        scaled(&tm["temp_max"], 10.0).or(temps.iter().max().copied()),
        scaled(&tm["temp_min"], 10.0).or(temps.iter().min().copied()),
        scaled(&tm["ambient_temperature"], 10.0),
        scaled(&tm["power_temperature"], 10.0),
        cells.as_deref().map(blob_u16),
        blob_i16(&temps),
        site,
        range("spread_lo_mv", 1.0, spread),
        range("spread_hi_mv", 1.0, spread),
        range("current_lo", 1000.0, current),
        range("current_hi", 1000.0, current),
        balancing,
        bal("balancing_rows", balancing.map(|b| i64::from(b != 0))),
        bal("balancing_n", balancing.map(|_| 1)),
        n,
        v[0],
        v[1],
        v[2],
        v[3],
        v[4],
        v[5],
        v[6],
        v[7],
        v[8],
        v[9],
        v[10],
        v[11],
        v[12],
        v[13],
        v[14],
        v[15],
        v[16],
        v[17],
        v[18],
        v[19],
        v[20],
    ])?;
    Ok(changed > 0)
}

/// The step 5 columns of a pack row (see `pack_state_columns`).
struct PackState {
    res: Option<i64>,
    sw: (Option<i64>, [Option<i64>; 4]),
    st: (Option<i64>, [Option<i64>; 4]),
    port: (Option<i64>, Option<i64>),
    last: [Option<i64>; 4],
    last_t: [Option<i64>; 4],
}

impl PackState {
    /// From a row's telemetry (`tm`) and status: an export carries its counts (`switches`, `states`, `port_n`, `res`) and
    /// they are taken as they are; a live answer is one row with its status's bits (none without a status: count 0); an
    /// import without them (an older export) leaves them unknown. `merged`: the row stands for several answers.
    fn of(tm: &Value, status: &Value, t: i64, merged: bool, import: bool) -> PackState {
        let counts = |key: &str, names: [&str; 4], bits: [i64; 4], field: &str| -> (Option<i64>, [Option<i64>; 4]) {
            match tm.get(key) {
                Some(v) if v.is_object() => (v["n"].as_i64(), names.map(|k| v[k].as_i64())),
                _ => match status.get(field).and_then(Value::as_i64) {
                    Some(x) => (Some(1), bits.map(|b| Some(i64::from(x & b != 0)))),
                    None if import => (None, [None; 4]),
                    None => (Some(0), [None; 4]),
                },
            }
        };
        // an export carries the exact sum; an answer its own voltage
        let port = match tm.get("port_sum") {
            Some(v) => v.as_i64(),
            None => scaled(&tm["port_voltage"], 100.0),
        };
        let port_n = match tm.get("port_n") {
            Some(v) => v.as_i64(),
            None if port.is_some() => Some(1),
            None if import => None,
            None => Some(0),
        };
        let last = [scaled(&tm["full_capacity_ah"], 100.0), scaled(&tm["soh"], 10.0), scaled(&tm["energy_charged_kwh"], 10.0), scaled(&tm["energy_discharged_kwh"], 10.0)];
        // each last value's own time: an export carries them, an answer's is its own
        let times = tm.get("last_t").and_then(Value::as_array);
        let last_t: [Option<i64>; 4] = std::array::from_fn(|i| match times {
            Some(a) => a.get(i).and_then(Value::as_i64).filter(|_| last[i].is_some()),
            None => last[i].map(|_| t),
        });
        PackState {
            // an import without it (an older export) leaves it unknown: the readers' contents rule decides
            res: match tm.get("res") {
                Some(v) => v.as_i64(),
                None if import => None,
                None => Some(i64::from(merged)),
            },
            sw: counts("switches", ["dis", "chg", "lim", "heat"], [0x01, 0x02, 0x04, 0x08], "switch_state"),
            st: counts("states", ["dis", "chg", "standby", "off"], [0x01, 0x02, 0x10, 0x20], "system_status"),
            port: (port, port_n),
            last,
            last_t,
        }
    }

    /// res, sw_n, sw_dis, sw_chg, sw_lim, sw_heat, st_n, st_dis, st_chg, st_standby, st_off, port_sum, port_n, full_last,
    /// soh_last, e_chg_last, e_dis_last, full_t, soh_t, e_chg_t, e_dis_t
    fn values(&self) -> [Option<i64>; 21] {
        let (sw, st, l, lt) = (self.sw.1, self.st.1, self.last, self.last_t);
        [
            self.res, self.sw.0, sw[0], sw[1], sw[2], sw[3], self.st.0, st[0], st[1], st[2], st[3], self.port.0, self.port.1, l[0], l[1], l[2], l[3], lt[0], lt[1], lt[2], lt[3],
        ]
    }
}

fn insert_system(db: &Connection, site: i64, session: i64, t: i64, update: &Value, keep_existing: bool) -> rusqlite::Result<bool> {
    let v = &update["values"];
    if !v.is_object() {
        return Ok(false);
    }
    // step 5: an export carries its counts (`res`, `dvl_n`, `flags`); a live answer is one row (without the flags: count
    // 0); an import without them (an older export) leaves them unknown
    let res = match v.get("res") {
        Some(x) => x.as_i64(),
        None if keep_existing => None,
        None => Some(0),
    };
    let dvl = match v.get("dvl_sum") {
        Some(x) => x.as_i64(),
        None => scaled(&v["discharge_voltage_limit"], 100.0),
    };
    let dvl_n = match v.get("dvl_n") {
        Some(x) => x.as_i64(),
        None if dvl.is_some() => Some(1),
        None if keep_existing => None,
        None => Some(0),
    };
    let flag = |k: &str| v[k].as_bool().map(i64::from);
    let (sf_n, sf) = match v.get("flags") {
        Some(f) if f.is_object() => (f["n"].as_i64(), [f["chg_ok"].as_i64(), f["dis_ok"].as_i64(), f["fault"].as_i64()]),
        _ if v["charge_allowed"].is_boolean() => (Some(1), [flag("charge_allowed"), flag("discharge_allowed"), flag("pack_communication_fault")]),
        _ if keep_existing => (None, [None; 3]),
        _ => (Some(0), [None; 3]),
    };
    let changed = db
        .prepare_cached(&format!(
            "INSERT OR {} INTO system(t, session, n, current, soc, voltage, ccl, dcl, cvl, cell_max, cell_min, site, res, dvl_sum, dvl_n, sf_n, sf_chg_ok, sf_dis_ok, sf_fault)
             VALUES(?1, ?2, ?19, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)",
            if keep_existing { "IGNORE" } else { "REPLACE" }
        ))?
        .execute(params![
        t,
        session,
        scaled(&v["current"], 1000.0),
        scaled(&v["soc"], 10.0),
        scaled(&v["voltage"], 100.0),
        scaled(&v["charge_current_limit"], 1000.0),
        scaled(&v["discharge_current_limit"], 1000.0),
        scaled(&v["charge_voltage_limit"], 100.0),
        scaled(&v["highest_cell_voltage"], 1000.0),
        scaled(&v["lowest_cell_voltage"], 1000.0),
        site,
        res,
        dvl,
        dvl_n,
        sf_n,
        sf[0],
        sf[1],
        sf[2],
        v["samples"].as_i64().filter(|n| *n >= 1).unwrap_or(1),
    ])?;
    Ok(changed > 0)
}

/// The key of a site in `sites`, added on first use.
fn site_id(db: &Connection, site: &str) -> rusqlite::Result<i64> {
    db.prepare_cached("INSERT OR IGNORE INTO sites(site) VALUES(?1)")?.execute([site])?;
    db.prepare_cached("SELECT id FROM sites WHERE site = ?1")?.query_row([site], |r| r.get(0))
}

/// Extend the session's time span and remember which packs the installation has.
fn touch(db: &Connection, session: i64, site: &str, address: u8, t: i64) -> rusqlite::Result<()> {
    db.prepare_cached("UPDATE sessions SET first = COALESCE(first, ?2), last = MAX(COALESCE(last, ?2), ?2) WHERE id = ?1")?.execute(params![session, t])?;
    db.prepare_cached("INSERT OR IGNORE INTO site_packs(site, pack) VALUES(?1, ?2)")?.execute(params![site, address])?;
    Ok(())
}

/// Open an event for each new alarm of the pack, close the ones that are gone. `import`: the site of an import, whose
/// events are matched by (site, pack, key, start): a known one is not added again, it is followed under its negated id
/// and gets a later end when the alarm is seen to go or is still on at the end of the file (never an earlier one).
/// Returns how many events were added.
fn track_events(db: &Connection, open: &mut OpenEvents, session: i64, t: i64, address: u8, update: &Value, import: Option<&str>) -> rusqlite::Result<u64> {
    let Some(alarms) = update["status"]["alarms"].as_array() else { return Ok(0) };
    let now: HashMap<String, String> = alarms
        .iter()
        .filter_map(|a| Some((a["id"].as_str().or(a["key"].as_str())?.to_string(), a["severity"].as_str().unwrap_or("").to_string())))
        .collect();
    let mine = open.entry(address).or_default();
    let gone: Vec<String> = mine.keys().filter(|k| !now.contains_key(*k)).cloned().collect();
    for k in gone {
        match mine.remove(&k) {
            Some(id) if id > 0 => {
                db.prepare_cached("UPDATE events SET end = ?2 WHERE id = ?1")?.execute(params![id, t])?;
            }
            // a known event of an import: only a later end than the one it has
            Some(id) if id < 0 => extend_known(db, -id, t, true)?,
            _ => {}
        }
    }
    let mut added = 0;
    for (k, sev) in now {
        if let std::collections::hash_map::Entry::Vacant(e) = mine.entry(k) {
            if let Some(site) = import {
                if let Some((id, _)) = known_event(db, site, address as i64, e.key(), t)? {
                    e.insert(-id);
                    continue;
                }
            }
            db.prepare_cached("INSERT INTO events(session, pack, key, severity, start) VALUES(?1, ?2, ?3, ?4, ?5)")?
                .execute(params![session, address, e.key(), sev, t])?;
            e.insert(db.last_insert_rowid());
            added += 1;
        }
    }
    Ok(added)
}

/// Whether an imported event line names a pack address the protocol has (an integer 0..=15).
fn valid_event_pack(v: &Value) -> bool {
    v["pack"].as_u64().is_some_and(|a| a <= MAX_PACK_ADDRESS)
}

/// A known event's id and the session that actually owns it.
fn known_event(db: &Connection, site: &str, pack: i64, key: &str, start: i64) -> rusqlite::Result<Option<(i64, i64)>> {
    db.prepare_cached("SELECT e.id, e.session FROM events e JOIN sessions s ON s.id = e.session WHERE s.site = ?1 AND e.pack = ?2 AND e.key = ?3 AND e.start = ?4")?
        .query_row(params![site, pack, key, start], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()
}

/// A known event of an import gets the later end `t` (never an earlier one; `open_too`: also one without an end), and
/// its session's span grows to cover it, so the history index reaches the confirmed end.
fn extend_known(db: &Connection, id: i64, t: i64, open_too: bool) -> rusqlite::Result<()> {
    let sql = if open_too { "UPDATE events SET end = ?2 WHERE id = ?1 AND (end IS NULL OR end < ?2)" } else { "UPDATE events SET end = ?2 WHERE id = ?1 AND end IS NOT NULL AND end < ?2" };
    if db.prepare_cached(sql)?.execute(params![id, t])? > 0 {
        db.prepare_cached("UPDATE sessions SET last = MAX(COALESCE(last, ?2), ?2) WHERE id = (SELECT session FROM events WHERE id = ?1)")?.execute(params![id, t])?;
    }
    Ok(())
}

/// Close the events still open, each at `at(pack)`: live the time of the end, on import the pack's last status line
/// (a later line of another pack says nothing about this one).
fn close_events(db: &Connection, open: &mut OpenEvents, at: impl Fn(u8) -> i64) {
    for (pack, m) in open.drain() {
        let t = at(pack);
        for (_, id) in m {
            if id > 0 {
                let _ = db.execute("UPDATE events SET end = MAX(start, ?2) WHERE id = ?1", params![id, t]);
            } else if id < 0 {
                // a known event of an import still on at the pack's last status: its end at least that time, like a
                // new one (an open one stays open, nothing is shortened)
                let _ = extend_known(db, -id, t, false);
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// retention

/// The highest pack address (DIP 0..=15); an imported line with another is skipped.
const MAX_PACK_ADDRESS: u64 = openbms_proto::address::DIP_MAX as u64;

fn maintain(db: &Connection, s: &Settings, now: i64) -> rusqlite::Result<()> {
    let cutoff = (now - s.keep_full_days as i64 * DAY_MS).div_euclid(MINUTE_MS) * MINUTE_MS;
    // one day at a time, minute-aligned, so each transaction stays small and minutes are never split;
    // the cursor moves on, since a minute with a single answer stays a row with n = 1
    let mut cursor = i64::MIN;
    loop {
        let first: Option<i64> = db.query_row(
            "SELECT MIN(t) FROM (SELECT MIN(t) AS t FROM pack WHERE n = 1 AND t >= ?2 AND t < ?1
               UNION ALL SELECT MIN(t) FROM system WHERE n = 1 AND t >= ?2 AND t < ?1)",
            [cutoff, cursor],
            |r| r.get(0),
        )?;
        let Some(first) = first else { break };
        let from = first.div_euclid(MINUTE_MS) * MINUTE_MS;
        let to = (from + DAY_MS).min(cutoff);
        cursor = to;
        let tx = db.unchecked_transaction()?;
        compact_packs(&tx, from, to)?;
        compact_system(&tx, from, to)?;
        tx.commit()?;
    }
    if s.keep_minutes_days > 0 {
        let limit = now - (s.keep_full_days as i64 + s.keep_minutes_days as i64) * DAY_MS;
        db.execute("DELETE FROM pack WHERE t < ?1", [limit])?;
        db.execute("DELETE FROM system WHERE t < ?1", [limit])?;
        db.execute("DELETE FROM events WHERE COALESCE(end, start) < ?1", [limit])?;
        db.execute("DELETE FROM sessions WHERE last < ?1", [limit])?;
        db.execute("UPDATE sessions SET first = ?1 WHERE first < ?1", [limit])?;
    }
    db.execute_batch("PRAGMA incremental_vacuum;")?;
    Ok(())
}

/// Extremes of a range column over a minute's rows; unknown as soon as one row lacks it (a minute row from before the
/// ranges were kept), so a partial range never passes for the whole minute.
#[derive(Default)]
struct Range {
    lo: Option<i64>,
    hi: Option<i64>,
    unknown: bool,
}
impl Range {
    fn add(&mut self, lo: Option<i64>, hi: Option<i64>) {
        match lo.zip(hi) {
            Some((lo, hi)) => {
                self.lo = Some(self.lo.map_or(lo, |x| x.min(lo)));
                self.hi = Some(self.hi.map_or(hi, |x| x.max(hi)));
            }
            None => self.unknown = true,
        }
    }
    fn get(&self) -> (Option<i64>, Option<i64>) {
        if self.unknown { (None, None) } else { (self.lo, self.hi) }
    }
}

struct PackAcc {
    session: i64,
    n: i64,
    /// current, soc, voltage, remaining, (unused), ambient, mosfet
    cols: [Acc; 7],
    /// the last cycle count of the minute (time, value): a counter cleared within the minute reads as cleared
    cycles: Option<(i64, i64)>,
    spread: Range,
    current: Range,
    /// OR of the balancing bits, rows with a bit set, rows with a status; rows without one count neither way
    balancing: Option<i64>,
    bal_rows: Option<i64>,
    bal_n: Option<i64>,
    cell_max: Acc,
    cell_min: Acc,
    temp_max: Acc,
    temp_min: Acc,
    cells: Vec<Acc>,
    temps: Vec<Acc>,
    /// step 5: the switch and state counts summed (unknown ones count neither way), the port voltage weighted by its
    /// count, the last valid value of each `*_last` column by time
    counts: [Option<i64>; 10],
    port_sum: Option<i64>,
    port_n: Option<i64>,
    last: [Option<(i64, i64)>; 4],
    /// the rows merged and the first one's resolution: a lone row keeps its own (one answer stays one)
    rows: usize,
    res: Option<i64>,
}

/// Add `v` to an optional sum: unknown stays unknown only while every part is.
fn add_count(sum: &mut Option<i64>, v: Option<i64>) {
    if let Some(v) = v {
        *sum = Some(sum.unwrap_or(0) + v);
    }
}

/// Keep the value of the latest time (a later row of the same time wins).
fn keep_last(slot: &mut Option<(i64, i64)>, t: i64, v: Option<i64>) {
    if let Some(v) = v {
        if slot.is_none_or(|(at, _)| t >= at) {
            *slot = Some((t, v));
        }
    }
}

/// One row per site, pack and minute.
fn compact_packs(tx: &Connection, from: i64, to: i64) -> rusqlite::Result<()> {
    let mut groups: BTreeMap<(i64, u8, i64), PackAcc> = BTreeMap::new();
    {
        let mut st = tx.prepare(
            "SELECT site, pack, t, session, n, current, soc, voltage, remaining, cycles, ambient, mosfet, cell_max, cell_min,
               temp_max, temp_min, cells, temps, spread_lo, spread_hi, i_lo, i_hi, balancing, bal_rows, bal_n,
               sw_n, sw_dis, sw_chg, sw_lim, sw_heat, st_n, st_dis, st_chg, st_standby, st_off, port_sum, port_n, full_last, soh_last, e_chg_last, e_dis_last, res,
               full_t, soh_t, e_chg_t, e_dis_t
             FROM pack WHERE t >= ?1 AND t < ?2",
        )?;
        let mut rows = st.query([from, to])?;
        while let Some(r) = rows.next()? {
            let t: i64 = r.get(2)?;
            let key = (r.get::<_, i64>(0)?, r.get::<_, u8>(1)?, t.div_euclid(MINUTE_MS) * MINUTE_MS);
            let w: i64 = r.get(4)?;
            let g = groups.entry(key).or_insert_with(|| PackAcc {
                session: r.get(3).unwrap_or(0),
                n: 0,
                cols: Default::default(),
                cycles: None,
                spread: Range::default(),
                current: Range::default(),
                balancing: None,
                bal_rows: None,
                bal_n: None,
                cell_max: Acc::default(),
                cell_min: Acc::default(),
                temp_max: Acc::default(),
                temp_min: Acc::default(),
                cells: vec![],
                temps: vec![],
                counts: [None; 10],
                port_sum: None,
                port_n: None,
                last: [None; 4],
                rows: 0,
                res: r.get(41).unwrap_or(None),
            });
            g.n += w;
            g.rows += 1;
            if g.session != r.get::<_, i64>(3)? {
                g.session = -(MIXED_BASE + key.2.div_euclid(MINUTE_MS));
            }
            for (i, sum) in g.counts.iter_mut().enumerate() {
                add_count(sum, r.get(25 + i)?);
            }
            add_count(&mut g.port_sum, r.get(35)?);
            add_count(&mut g.port_n, r.get(36)?);
            for (i, slot) in g.last.iter_mut().enumerate() {
                // by the value's own time (a row from before it was kept: the row's)
                let at: Option<i64> = r.get(42 + i)?;
                keep_last(slot, at.unwrap_or(t), r.get(37 + i)?);
            }
            for (i, col) in [5, 6, 7, 8, 9, 10, 11].into_iter().enumerate() {
                g.cols[i].add(r.get(col)?, w);
            }
            if let Some(c) = r.get::<_, Option<i64>>(9)? {
                if g.cycles.is_none_or(|(at, _)| t >= at) {
                    g.cycles = Some((t, c));
                }
            }
            g.spread.add(r.get(18)?, r.get(19)?);
            g.current.add(r.get(20)?, r.get(21)?);
            if let Some(b) = r.get::<_, Option<i64>>(22)? {
                g.balancing = Some(g.balancing.unwrap_or(0) | b);
            }
            for (sum, col) in [(&mut g.bal_rows, 23), (&mut g.bal_n, 24)] {
                if let Some(v) = r.get::<_, Option<i64>>(col)? {
                    *sum = Some(sum.unwrap_or(0) + v);
                }
            }
            g.cell_max.add(r.get(12)?, w);
            g.cell_min.add(r.get(13)?, w);
            g.temp_max.add(r.get(14)?, w);
            g.temp_min.add(r.get(15)?, w);
            for (list, blob) in [(&mut g.cells, unblob_u16(&r.get::<_, Vec<u8>>(16).unwrap_or_default())), (&mut g.temps, unblob_i16(&r.get::<_, Vec<u8>>(17).unwrap_or_default()))] {
                if list.len() < blob.len() {
                    list.resize(blob.len(), Acc::default());
                }
                for (a, v) in list.iter_mut().zip(blob) {
                    a.add(Some(v), w);
                }
            }
        }
    }
    tx.execute("DELETE FROM pack WHERE t >= ?1 AND t < ?2", [from, to])?;
    let mut ins = tx.prepare(
        "INSERT INTO pack(pack, t, session, n, current, soc, voltage, remaining, cycles, ambient, mosfet, cell_max, cell_min,
           temp_max, temp_min, cells, temps, site, spread_lo, spread_hi, i_lo, i_hi, balancing, bal_rows, bal_n,
           res, sw_n, sw_dis, sw_chg, sw_lim, sw_heat, st_n, st_dis, st_chg, st_standby, st_off, port_sum, port_n, full_last, soh_last, e_chg_last, e_dis_last, full_t, soh_t, e_chg_t, e_dis_t)
           VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25,
           ?42, ?26, ?27, ?28, ?29, ?30, ?31, ?32, ?33, ?34, ?35, ?36, ?37, ?38, ?39, ?40, ?41, ?43, ?44, ?45, ?46)",
    )?;
    for ((site, pack, t), g) in groups {
        let m = |i: usize| g.cols[i].mean();
        let cells: Vec<i64> = g.cells.iter().filter_map(Acc::mean).collect();
        let temps: Vec<i64> = g.temps.iter().filter_map(Acc::mean).collect();
        let (spread, current) = (g.spread.get(), g.current.get());
        ins.execute(params![
            pack, t, g.session, g.n, m(0), m(1), m(2), m(3), g.cycles.map(|c| c.1), m(5), m(6),
            g.cell_max.max, g.cell_min.min, g.temp_max.max, g.temp_min.min, blob_u16(&cells), blob_i16(&temps), site,
            spread.0, spread.1, current.0, current.1, g.balancing, g.bal_rows, g.bal_n,
            g.counts[0], g.counts[1], g.counts[2], g.counts[3], g.counts[4], g.counts[5], g.counts[6], g.counts[7], g.counts[8], g.counts[9],
            g.port_sum, g.port_n, g.last[0].map(|x| x.1), g.last[1].map(|x| x.1), g.last[2].map(|x| x.1), g.last[3].map(|x| x.1),
            if g.rows == 1 { g.res } else { Some(1) },
            g.last[0].map(|x| x.0), g.last[1].map(|x| x.0), g.last[2].map(|x| x.0), g.last[3].map(|x| x.0)
        ])?;
    }
    Ok(())
}

/// One row per site and minute.
fn compact_system(tx: &Connection, from: i64, to: i64) -> rusqlite::Result<()> {
    /// session, n, the eight value columns; step 5: the DVL sum, its count, the flag counts, the rows merged and the
    /// first one's resolution (a lone row keeps its own)
    type SysAcc = (i64, i64, Vec<Acc>, Option<i64>, Option<i64>, [Option<i64>; 4], usize, Option<i64>);
    let mut groups: BTreeMap<(i64, i64), SysAcc> = BTreeMap::new();
    {
        let mut st = tx.prepare(
            "SELECT site, t, session, n, current, soc, voltage, ccl, dcl, cvl, cell_max, cell_min, dvl_sum, dvl_n, sf_n, sf_chg_ok, sf_dis_ok, sf_fault, res FROM system WHERE t >= ?1 AND t < ?2",
        )?;
        let mut rows = st.query([from, to])?;
        while let Some(r) = rows.next()? {
            let t: i64 = r.get(1)?;
            let w: i64 = r.get(3)?;
            let key = (r.get::<_, i64>(0)?, t.div_euclid(MINUTE_MS) * MINUTE_MS);
            let g = groups.entry(key).or_insert_with(|| (r.get(2).unwrap_or(0), 0, vec![Acc::default(); 8], None, None, [None; 4], 0, r.get(18).unwrap_or(None)));
            g.1 += w;
            g.6 += 1;
            if g.0 != r.get::<_, i64>(2)? {
                g.0 = -(MIXED_BASE + key.1.div_euclid(MINUTE_MS));
            }
            for (i, acc) in g.2.iter_mut().enumerate() {
                acc.add(r.get(4 + i)?, w);
            }
            add_count(&mut g.3, r.get(12)?);
            add_count(&mut g.4, r.get(13)?);
            for (i, sum) in g.5.iter_mut().enumerate() {
                add_count(sum, r.get(14 + i)?);
            }
        }
    }
    tx.execute("DELETE FROM system WHERE t >= ?1 AND t < ?2", [from, to])?;
    let mut ins = tx.prepare(
        "INSERT INTO system(site, t, session, n, current, soc, voltage, ccl, dcl, cvl, cell_max, cell_min, res, dvl_sum, dvl_n, sf_n, sf_chg_ok, sf_dis_ok, sf_fault)
         VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?19, ?13, ?14, ?15, ?16, ?17, ?18)",
    )?;
    for ((site, t), (session, n, a, dvl, dvl_n, sf, rows, res)) in groups {
        let res = if rows == 1 { res } else { Some(1) };
        // limits: the lowest in the minute (the stricter one), extremes as extremes
        ins.execute(params![site, t, session, n, a[0].mean(), a[1].mean(), a[2].mean(), a[3].min, a[4].min, a[5].min, a[6].max, a[7].min, dvl, dvl_n, sf[0], sf[1], sf[2], sf[3], res])?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// reading

#[derive(Serialize)]
pub struct SiteSpan {
    pub site: String,
    pub from: Option<i64>,
    pub to: Option<i64>,
    pub packs: Vec<u8>,
    pub has_system: bool,
}

fn merge_key(old: &str, new: &str) -> String {
    format!("merge:{old}\u{1f}{new}")
}

fn merge_record(db: &Connection, old: &str, new: &str) -> rusqlite::Result<Option<SiteMerge>> {
    let v: Option<String> = db.query_row("SELECT value FROM meta WHERE key = ?1", [merge_key(old, new)], |r| r.get(0)).optional()?;
    Ok(v.and_then(|v| serde_json::from_str(&v).ok()))
}

/// Rows of one site (packs and master) and their time span.
pub fn site_summary(db: &Connection, site: &str) -> Result<(i64, Option<i64>, Option<i64>), String> {
    let rows: i64 = db
        .query_row(
            "SELECT (SELECT COUNT(*) FROM pack WHERE site = (SELECT id FROM sites WHERE site = ?1)) + (SELECT COUNT(*) FROM system WHERE site = (SELECT id FROM sites WHERE site = ?1))",
            [site],
            |r| r.get(0),
        )
        .map_err(e2s)?;
    let (from, to) = db.query_row("SELECT MIN(first), MAX(last) FROM sessions WHERE site = ?1", [site], |r| Ok((r.get(0)?, r.get(1)?))).map_err(e2s)?;
    Ok((rows, from, to))
}

/// Emptying the data folder (`storage.rs`), before the recorder opens the file: every recorded value, the pack lists
/// and the old parameter blocks go, the settings (retention, packs to record) stay; then the file shrinks.
pub fn empty_file(path: &Path) -> Result<(), String> {
    if !path.exists() {
        return Ok(());
    }
    let db = Connection::open(path).map_err(e2s)?;
    let tx = db.unchecked_transaction().map_err(e2s)?;
    tx.execute_batch(
        "DELETE FROM pack; DELETE FROM system; DELETE FROM events; DELETE FROM sessions; DELETE FROM sites; DELETE FROM site_packs;
         DELETE FROM meta WHERE key LIKE 'import:%';",
    )
    .map_err(e2s)?;
    let snapshots: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name = 'param_snapshots')", [], |r| r.get(0)).map_err(e2s)?;
    if snapshots {
        tx.execute("DELETE FROM param_snapshots", []).map_err(e2s)?;
    }
    tx.commit().map_err(e2s)?;
    db.execute_batch("PRAGMA wal_checkpoint(TRUNCATE); VACUUM;").map_err(e2s)
}

/// Per installation key in the recording: its value rows and its events (an installation with events only still has
/// a recording to back up).
pub fn recording_counts(db: &Connection) -> Result<Vec<(String, u64, u64)>, String> {
    let mut st = db.prepare("SELECT DISTINCT site FROM sessions UNION SELECT site FROM sites").map_err(e2s)?;
    let sites: Vec<String> = st.query_map([], |r| r.get(0)).map_err(e2s)?.collect::<Result<_, _>>().map_err(e2s)?;
    sites
        .into_iter()
        .map(|site| {
            let (rows, _, _) = site_summary(db, &site)?;
            let events: i64 = db
                .query_row("SELECT COUNT(*) FROM events WHERE session IN (SELECT id FROM sessions WHERE site = ?1)", [&site], |r| r.get(0))
                .map_err(e2s)?;
            Ok((site, rows.max(0) as u64, events.max(0) as u64))
        })
        .collect()
}

/// Space inside the file that deleted rows left (free pages): given back to the disk only by a VACUUM.
pub fn reclaimable(db: &Connection) -> Result<u64, String> {
    let pages: i64 = db.query_row("PRAGMA freelist_count", [], |r| r.get(0)).map_err(e2s)?;
    let size: i64 = db.query_row("PRAGMA page_size", [], |r| r.get(0)).map_err(e2s)?;
    Ok((pages.max(0) * size.max(0)) as u64)
}

/// Installations in the database with their time span and packs, most recent first.
pub fn sites(db: &Connection) -> Result<Vec<SiteSpan>, String> {
    let mut st = db.prepare("SELECT site, MIN(first), MAX(last) FROM sessions WHERE first IS NOT NULL GROUP BY site ORDER BY MAX(last) DESC").map_err(e2s)?;
    let spans: Vec<(String, Option<i64>, Option<i64>)> = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(e2s)?.collect::<Result<_, _>>().map_err(e2s)?;
    spans
        .into_iter()
        .map(|(site, from, to)| {
            let packs = db
                .prepare("SELECT pack FROM site_packs WHERE site = ?1 ORDER BY pack")
                .and_then(|mut s| s.query_map([&site], |r| r.get(0))?.collect::<Result<Vec<u8>, _>>())
                .map_err(e2s)?;
            let has_system = db
                .query_row("SELECT EXISTS(SELECT 1 FROM system WHERE site = (SELECT id FROM sites WHERE site = ?1))", [&site], |r| r.get(0))
                .map_err(e2s)?;
            Ok(SiteSpan { site, from, to, packs, has_system })
        })
        .collect()
}

// ---------------------------------------------------------------------------------------------
// export and import

#[derive(Deserialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    Jsonl,
    Csv,
}

#[derive(Serialize, Default, Debug)]
pub struct ExportStats {
    pub rows: u64,
    pub files: Vec<String>,
}

/// UTC time as ISO 8601 with milliseconds (no time zone database needed).
pub fn iso(ms: i64) -> String {
    let s = ms.div_euclid(1000);
    let (days, rem) = (s.div_euclid(86_400), s.rem_euclid(86_400));
    // civil date from days since 1970-01-01 (Howard Hinnant's algorithm)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{:03}Z", rem / 3600, rem % 3600 / 60, rem % 60, ms.rem_euclid(1000))
}

fn f(v: Option<i64>, scale: f64) -> Value {
    v.map_or(Value::Null, |v| json!(v as f64 / scale))
}

/// A count column (at `at`) and the four after it as `{n, <names>}`; null when the count is unknown.
fn counts(r: &rusqlite::Row, at: usize, names: [&str; 4]) -> rusqlite::Result<Value> {
    let Some(n) = r.get::<_, Option<i64>>(at)? else { return Ok(Value::Null) };
    let mut v = json!({ "n": n });
    for (i, k) in names.iter().enumerate() {
        v[*k] = json!(r.get::<_, Option<i64>>(at + 1 + i)?);
    }
    Ok(v)
}

/// The CSV files of an export: the packs' file (`None` without packs) and the master's (`None` without its rows).
/// Without packs the master's rows go into the chosen file itself; with both, the master's file is `<stem>_master.csv`
/// next to it. The save dialog asked only about the chosen file, so a companion that already exists is never
/// overwritten: then both get a fresh name (`<stem>-2.csv` + `<stem>-2_master.csv`, …) where neither exists.
pub fn csv_targets(out: &Path, packs: bool, master: bool) -> (Option<PathBuf>, Option<PathBuf>) {
    if !packs {
        return (None, master.then(|| out.to_path_buf()));
    }
    if !master {
        return (Some(out.to_path_buf()), None);
    }
    let stem = out.file_stem().map_or("export".into(), |s| s.to_string_lossy().into_owned());
    let ext = out.extension().map_or("csv".into(), |s| s.to_string_lossy().into_owned());
    let companion = |stem: &str| out.with_file_name(format!("{stem}_master.{ext}"));
    if !companion(&stem).exists() {
        return (Some(out.to_path_buf()), Some(companion(&stem)));
    }
    let mut n = 2;
    loop {
        let s = format!("{stem}-{n}");
        let main = out.with_file_name(format!("{s}.{ext}"));
        if !main.exists() && !companion(&s).exists() {
            return (Some(main), Some(companion(&s)));
        }
        n += 1;
    }
}

/// Write a span as JSON Lines (the recording format, readable by earlier versions and by import) or CSV
/// (one file for the packs, one for the master if it has values, see `csv_targets`). `packs` empty: no pack rows;
/// `system`: the master's rows too.
#[allow(clippy::too_many_arguments)]
pub fn export(db: &Connection, site: &str, from: i64, to: i64, packs: &[u8], system: bool, format: Format, out: &Path) -> Result<ExportStats, String> {
    let mut stats = ExportStats::default();
    let in_site = IN_SITE;
    let pack_list = pack_list(packs);
    let io = |e: std::io::Error| format!("{}: {e}", out.display());
    let mut ps = db
        .prepare(&format!(
            "SELECT t, pack, current, soc, voltage, remaining, cycles, ambient, mosfet, cells, temps, n, spread_lo, spread_hi, i_lo, i_hi,
               balancing, bal_rows, bal_n, cell_max, cell_min, res, sw_n, sw_dis, sw_chg, sw_lim, sw_heat, st_n, st_dis, st_chg, st_standby, st_off,
               port_sum, port_n, full_last, soh_last, e_chg_last, e_dis_last, temp_max, temp_min, full_t, soh_t, e_chg_t, e_dis_t, session FROM pack
             WHERE {in_site} AND pack IN ({pack_list}) AND t >= ?2 AND t <= ?3 ORDER BY t, pack"
        ))
        .map_err(e2s)?;
    let mut ss = db
        .prepare(&format!(
            "SELECT t, current, soc, voltage, ccl, dcl, cvl, cell_max, cell_min, res, dvl_sum, dvl_n, sf_n, sf_chg_ok, sf_dis_ok, sf_fault, n, session FROM system
             WHERE {in_site} AND ?4 AND t >= ?2 AND t <= ?3 ORDER BY t"
        ))
        .map_err(e2s)?;

    let pack_json = |r: &rusqlite::Row| -> rusqlite::Result<(i64, Value)> {
        let t: i64 = r.get(0)?;
        let a: u8 = r.get(1)?;
        let cells: Vec<f64> = unblob_u16(&r.get::<_, Option<Vec<u8>>>(9)?.unwrap_or_default()).into_iter().map(|v| v as f64 / 1000.0).collect();
        let temps: Vec<f64> = unblob_i16(&r.get::<_, Option<Vec<u8>>>(10)?.unwrap_or_default()).into_iter().map(|v| v as f64 / 10.0).collect();
        let tm = json!({
            "address": a, "cell_voltages": cells, "cell_temperatures": temps,
            "current": f(r.get(2)?, 1000.0), "soc": f(r.get(3)?, 10.0), "pack_voltage": f(r.get(4)?, 100.0),
            "remaining_capacity_ah": f(r.get(5)?, 100.0), "cycles": r.get::<_, Option<i64>>(6)?,
            "ambient_temperature": f(r.get(7)?, 10.0), "power_temperature": f(r.get(8)?, 10.0),
            "samples": r.get::<_, i64>(11)?,
            // the ranges of a minute row (see SCHEMA); import takes them as they are
            "spread_lo_mv": r.get::<_, Option<i64>>(12)?, "spread_hi_mv": r.get::<_, Option<i64>>(13)?,
            "current_lo": f(r.get(14)?, 1000.0), "current_hi": f(r.get(15)?, 1000.0),
            // the BMS's balancing bits as stored (null: no status); import takes them as they are
            "balancing": r.get::<_, Option<i64>>(16)?, "balancing_rows": r.get::<_, Option<i64>>(17)?, "balancing_n": r.get::<_, Option<i64>>(18)?,
            // the extremes as stored: a minute row's are the minute's, not those of its averaged cells
            "cell_max": f(r.get(19)?, 1000.0), "cell_min": f(r.get(20)?, 1000.0),
            // step 5 as stored (null: unknown), so an import keeps a minute row's counts and last values
            "res": r.get::<_, Option<i64>>(21)?,
            "switches": counts(r, 22, ["dis", "chg", "lim", "heat"])?, "states": counts(r, 27, ["dis", "chg", "standby", "off"])?,
            "port_sum": r.get::<_, Option<i64>>(32)?, "port_n": r.get::<_, Option<i64>>(33)?,
            "last_t": [r.get::<_, Option<i64>>(40)?, r.get::<_, Option<i64>>(41)?, r.get::<_, Option<i64>>(42)?, r.get::<_, Option<i64>>(43)?],
            "full_capacity_ah": f(r.get(34)?, 100.0), "soh": f(r.get(35)?, 10.0), "energy_charged_kwh": f(r.get(36)?, 10.0), "energy_discharged_kwh": f(r.get(37)?, 10.0),
            // the extremes as stored: a minute row's coldest and warmest sensor, not those of its averaged sensors
            "temp_max": f(r.get(38)?, 10.0), "temp_min": f(r.get(39)?, 10.0),
        });
        // A legacy file shares a transfer key with its events. Only its values carry the
        // unknown-origin mark, which prevents bank comparisons across recordings.
        let session: i64 = r.get(44)?;
        Ok((t, json!({ "t": t, "session": session.unsigned_abs(), "session_unknown": session <= 0, "pack": { "address": a, "telemetry": tm, "status": null, "error": null } })))
    };
    let sys_json = |r: &rusqlite::Row| -> rusqlite::Result<(i64, Value)> {
        let t: i64 = r.get(0)?;
        let v = json!({
            "current": f(r.get(1)?, 1000.0), "soc": f(r.get(2)?, 10.0), "voltage": f(r.get(3)?, 100.0),
            "charge_current_limit": f(r.get(4)?, 1000.0), "discharge_current_limit": f(r.get(5)?, 1000.0),
            "charge_voltage_limit": f(r.get(6)?, 100.0), "highest_cell_voltage": f(r.get(7)?, 1000.0), "lowest_cell_voltage": f(r.get(8)?, 1000.0),
            // the answers a row stands for, so an imported minute row weighs as it did
            "samples": r.get::<_, i64>(16)?,
            "res": r.get::<_, Option<i64>>(9)?, "dvl_sum": r.get::<_, Option<i64>>(10)?, "dvl_n": r.get::<_, Option<i64>>(11)?,
            "flags": match r.get::<_, Option<i64>>(12)? {
                Some(n) => json!({ "n": n, "chg_ok": r.get::<_, Option<i64>>(13)?, "dis_ok": r.get::<_, Option<i64>>(14)?, "fault": r.get::<_, Option<i64>>(15)? }),
                None => Value::Null,
            },
        });
        let session: i64 = r.get(17)?;
        Ok((t, json!({ "t": t, "session": session.unsigned_abs(), "session_unknown": session <= 0, "system": { "values": v, "error": null } })))
    };

    match format {
        Format::Jsonl => {
            let mut w = BufWriter::new(std::fs::File::create(out).map_err(io)?);
            writeln!(w, "{}", json!({ "t": from, "start": { "packs": packs, "system": system, "interval_s": 0, "bus": "", "site": site, "export": true } })).map_err(io)?;
            let mut pr = ps.query(params![site, from, to]).map_err(e2s)?;
            let mut sr = ss.query(params![site, from, to, system]).map_err(e2s)?;
            let mut p = pr.next().map_err(e2s)?.map(pack_json).transpose().map_err(e2s)?;
            let mut s = sr.next().map_err(e2s)?.map(sys_json).transpose().map_err(e2s)?;
            // merge both, in time order
            loop {
                let take_pack = match (&p, &s) {
                    (Some((tp, _)), Some((ts, _))) => tp <= ts,
                    (Some(_), None) => true,
                    (None, Some(_)) => false,
                    (None, None) => break,
                };
                if take_pack {
                    writeln!(w, "{}", p.take().unwrap().1).map_err(io)?;
                    p = pr.next().map_err(e2s)?.map(pack_json).transpose().map_err(e2s)?;
                } else {
                    writeln!(w, "{}", s.take().unwrap().1).map_err(io)?;
                    s = sr.next().map_err(e2s)?.map(sys_json).transpose().map_err(e2s)?;
                }
                stats.rows += 1;
            }
            // the events of these packs that touch the span, one line each ({"t": start, "event": {…}} as in a bundle's
            // events.jsonl), so an import brings them back
            let mut es = db
                .prepare(&format!(
                    "SELECT e.pack, e.key, e.severity, e.start, e.end, e.session, s.first, s.last FROM events e JOIN sessions s ON s.id = e.session
                     WHERE s.site = ?1 AND e.pack IN ({pack_list}) AND e.start <= ?3 AND (e.end IS NULL OR e.end >= ?2) ORDER BY e.start, e.id"
                ))
                .map_err(e2s)?;
            let mut er = es.query(params![site, from, to]).map_err(e2s)?;
            while let Some(r) = er.next().map_err(e2s)? {
                let start: i64 = r.get(3).map_err(e2s)?;
                let ev = json!({ "pack": r.get::<_, i64>(0).map_err(e2s)?, "key": r.get::<_, String>(1).map_err(e2s)?, "severity": r.get::<_, String>(2).map_err(e2s)?,
                    "start": start, "end": r.get::<_, Option<i64>>(4).map_err(e2s)?,
                    // its session (the rows' key) and that session's recorded span, so an open event keeps its duration
                    "session": r.get::<_, i64>(5).map_err(e2s)?, "session_first": r.get::<_, Option<i64>>(6).map_err(e2s)?, "session_last": r.get::<_, Option<i64>>(7).map_err(e2s)? });
                writeln!(w, "{}", json!({ "t": start, "event": ev })).map_err(io)?;
            }
            w.flush().map_err(io)?;
            stats.files.push(out.display().to_string());
        }
        Format::Csv => {
            // the column counts first (one aggregate over the blobs), then every row straight into the file: a month of
            // answers never sits in memory
            let (ncells, ntemps): (i64, i64) = db
                .query_row(
                    &format!("SELECT IFNULL(MAX(length(cells)), 0) / 2, IFNULL(MAX(length(temps)), 0) / 2 FROM pack WHERE {in_site} AND pack IN ({pack_list}) AND t >= ?2 AND t <= ?3"),
                    params![site, from, to],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .map_err(e2s)?;
            let (ncells, ntemps) = (ncells as usize, ntemps as usize);
            let mut sr = ss.query(params![site, from, to, system]).map_err(e2s)?;
            let mut first = sr.next().map_err(e2s)?.map(sys_json).transpose().map_err(e2s)?;
            // both destinations are settled before either is written
            let (pack_out, master_out) = csv_targets(out, !packs.is_empty(), first.is_some());
            // a fresh name is created exclusively; the chosen file was confirmed in the save dialog
            let create = |p: &Path| {
                let res = if p == out { std::fs::File::create(p) } else { std::fs::OpenOptions::new().write(true).create_new(true).open(p) };
                res.map(BufWriter::new).map_err(|e| format!("{}: {e}", p.display()))
            };
            // plain numbers (50, not 50.0), empty for missing values
            let cell = |v: &Value| match (v.as_i64(), v.as_f64()) {
                (Some(i), _) => i.to_string(),
                (None, Some(x)) => x.to_string(),
                _ => String::new(),
            };
            if let Some(pack_out) = pack_out {
                let mut w = create(&pack_out)?;
                let mut head = "time_utc,pack,samples,current_a,soc_pct,voltage_v,remaining_ah,cycles,ambient_c,mosfet_c".to_string();
                (1..=ncells).for_each(|i| head += &format!(",cell_{i}_v"));
                (1..=ntemps).for_each(|i| head += &format!(",temp_{i}_c"));
                writeln!(w, "{head}").map_err(io)?;
                let mut pr = ps.query(params![site, from, to]).map_err(e2s)?;
                while let Some(r) = pr.next().map_err(e2s)? {
                    let (t, v) = pack_json(r).map_err(e2s)?;
                    let tm = &v["pack"]["telemetry"];
                    let mut line = format!("{},{},{}", iso(t), tm["address"], tm["samples"]);
                    for k in ["current", "soc", "pack_voltage", "remaining_capacity_ah", "cycles", "ambient_temperature", "power_temperature"] {
                        line += &format!(",{}", cell(&tm[k]));
                    }
                    for (key, count) in [("cell_voltages", ncells), ("cell_temperatures", ntemps)] {
                        let a = tm[key].as_array();
                        for i in 0..count {
                            line += &format!(",{}", a.and_then(|a| a.get(i)).map_or(String::new(), cell));
                        }
                    }
                    writeln!(w, "{line}").map_err(io)?;
                    stats.rows += 1;
                }
                w.flush().map_err(io)?;
                stats.files.push(pack_out.display().to_string());
            }

            // the master's file only if it has values, streamed the same way
            if let Some(path) = master_out {
                let mut w = create(&path)?;
                let keys = ["current", "soc", "voltage", "charge_current_limit", "discharge_current_limit", "charge_voltage_limit", "highest_cell_voltage", "lowest_cell_voltage"];
                writeln!(w, "time_utc,current_a,soc_pct,voltage_v,charge_limit_a,discharge_limit_a,charge_voltage_v,highest_cell_v,lowest_cell_v").map_err(io)?;
                while let Some((t, v)) = first.take() {
                    let vals = &v["system"]["values"];
                    let line: Vec<String> = keys.iter().map(|k| cell(&vals[*k])).collect();
                    writeln!(w, "{},{}", iso(t), line.join(",")).map_err(io)?;
                    stats.rows += 1;
                    first = sr.next().map_err(e2s)?.map(sys_json).transpose().map_err(e2s)?;
                }
                w.flush().map_err(io)?;
                stats.files.push(path.display().to_string());
            }
        }
    }
    Ok(stats)
}

#[derive(Serialize, Default, Debug)]
pub struct ImportStats {
    pub rows: u64,
    pub events: u64,
    pub skipped: u64,
    pub from: Option<i64>,
    pub to: Option<i64>,
}

fn import(db: &mut Connection, file: &Path, site: &str) -> Result<ImportStats, String> {
    let tx = db.transaction().map_err(e2s)?;
    let stats = import_into(&tx, Some(file), None, site)?;
    tx.commit().map_err(e2s)?;
    Ok(stats)
}

/// The recording of an installation bundle (values, events) under its export id: in one transaction with a marker
/// `meta('import:<export_id>')`, so a second call (after a crash before the import status was saved) adds nothing.
/// Events are matched by (site, pack, key, start); a known one gets a missing or later end.
pub fn import_bundle(db: &mut Connection, values: Option<&Path>, events: Option<&Path>, site: &str, export_id: &str) -> Result<ImportStats, String> {
    let key = format!("import:{export_id}");
    let tx = db.transaction().map_err(e2s)?;
    let done: Option<String> = tx.query_row("SELECT value FROM meta WHERE key = ?1", [&key], |r| r.get(0)).optional().map_err(e2s)?;
    if done.is_some() {
        return Ok(ImportStats::default());
    }
    let stats = import_into(&tx, values, events, site)?;
    // the value is the site: deleting or merging the installation's recording takes the marker along
    tx.execute("INSERT INTO meta(key, value) VALUES(?1, ?2)", params![key, site]).map_err(e2s)?;
    tx.commit().map_err(e2s)?;
    Ok(stats)
}

/// Write all events of a site as JSON Lines (pack, key, severity, start, end).
pub fn export_events(db: &Connection, site: &str, out: &Path) -> Result<u64, String> {
    let io = |e: std::io::Error| format!("{}: {e}", out.display());
    let mut w = std::io::BufWriter::new(std::fs::File::create(out).map_err(io)?);
    let mut stmt = db
        .prepare("SELECT e.pack, e.key, e.severity, e.start, e.end, e.session, s.first, s.last FROM events e JOIN sessions s ON s.id = e.session WHERE s.site = ?1 ORDER BY e.start, e.id")
        .map_err(e2s)?;
    let mut rows = stmt.query([site]).map_err(e2s)?;
    let mut n = 0;
    while let Some(r) = rows.next().map_err(e2s)? {
        let v = json!({ "pack": r.get::<_, i64>(0).map_err(e2s)?, "key": r.get::<_, String>(1).map_err(e2s)?, "severity": r.get::<_, String>(2).map_err(e2s)?,
            "start": r.get::<_, i64>(3).map_err(e2s)?, "end": r.get::<_, Option<i64>>(4).map_err(e2s)?,
            "session": r.get::<_, i64>(5).map_err(e2s)?, "session_first": r.get::<_, Option<i64>>(6).map_err(e2s)?, "session_last": r.get::<_, Option<i64>>(7).map_err(e2s)? });
        writeln!(w, "{v}").map_err(io)?;
        n += 1;
    }
    w.flush().map_err(io)?;
    Ok(n)
}

/// Rows of no single recording: an older export's (this import alone) and a minute compacted across sessions. Stored as
/// negative session values, each import and each such minute its own, so nothing joins them to another recording and
/// `cell_limits` never takes them for one moment of the bank.
const MIXED_BASE: i64 = 1 << 40;

/// Export key to local session. Spans are indexed separately by actual owner, since a
/// repeated alarm can belong to a session that was already here before this import.
struct ImportSessions {
    wrapper: i64,
    site: String,
    source: String,
    bus: String,
    map: HashMap<u64, i64>,
    spans: HashMap<i64, (i64, i64)>,
}

impl ImportSessions {
    fn mapped(&mut self, tx: &rusqlite::Transaction, key: Option<i64>) -> Result<i64, String> {
        let Some(key) = key else { return Ok(self.wrapper) };
        // Earlier exports put the unknown-origin mark in the sign of the value row's key.
        let entry = self.map.entry(key.unsigned_abs());
        Ok(match entry {
            std::collections::hash_map::Entry::Occupied(e) => *e.get(),
            std::collections::hash_map::Entry::Vacant(e) => {
                tx.execute("INSERT INTO sessions(site, bus, source) VALUES(?1, ?2, ?3)", params![self.site, self.bus, self.source]).map_err(e2s)?;
                *e.insert(tx.last_insert_rowid())
            }
        })
    }

    fn row(&mut self, tx: &rusqlite::Transaction, v: &Value) -> Result<i64, String> {
        let key = v["session"].as_i64();
        let id = self.mapped(tx, key)?;
        Ok(if key.is_none_or(|k| k <= 0) || v["session_unknown"] == true { -id } else { id })
    }

    fn note(&mut self, owner: i64, first: i64, last: i64) {
        let span = self.spans.entry(owner).or_insert((first, last));
        span.0 = span.0.min(first);
        span.1 = span.1.max(last);
    }

    /// Validate and deduplicate before creating a mapping. A duplicate with a later
    /// horizon extends its original session even when the alarm is still open.
    fn event(&mut self, tx: &rusqlite::Transaction, v: &Value, packs: &mut HashSet<u8>) -> Result<bool, String> {
        let (Some(pack), Some(key), Some(sev), Some(start)) = (v["pack"].as_i64(), v["key"].as_str(), v["severity"].as_str(), v["start"].as_i64()) else { return Ok(false) };
        let end = v["end"].as_i64();
        let (owner, added) = match known_event(tx, &self.site, pack, key, start).map_err(e2s)? {
            Some((id, owner)) => {
                if let Some(t) = end {
                    extend_known(tx, id, t, true).map_err(e2s)?;
                }
                (owner, false)
            }
            None => {
                let owner = self.mapped(tx, v["session"].as_i64())?;
                tx.execute("INSERT INTO events(session, pack, key, severity, start, end) VALUES(?1, ?2, ?3, ?4, ?5, ?6)", params![owner, pack, key, sev, start, end]).map_err(e2s)?;
                (owner, true)
            }
        };
        // Status-only sessions may have a last status but no first telemetry.
        let first = v["session_first"].as_i64().unwrap_or(start).min(start);
        let last = v["session_last"].as_i64().unwrap_or(start).max(end.unwrap_or(start)).max(start);
        self.note(owner, first, last);
        packs.insert(pack as u8);
        Ok(added)
    }
}

fn import_into(tx: &rusqlite::Transaction, file: Option<&Path>, events: Option<&Path>, site: &str) -> Result<ImportStats, String> {
    let name = file.and_then(|f| f.file_name()).map_or(String::new(), |n| n.to_string_lossy().into_owned());
    let site_key = site_id(tx, site).map_err(e2s)?;
    tx.execute("INSERT INTO sessions(site, bus, source) VALUES(?1, '', ?2)", params![site, name]).map_err(e2s)?;
    let session = tx.last_insert_rowid();
    let mut stats = ImportStats::default();
    let mut open = OpenEvents::new();
    let mut seen_packs = HashSet::new();
    let event_mark: i64 = tx.query_row("SELECT COALESCE(MAX(id), 0) FROM events", [], |r| r.get(0)).map_err(e2s)?;
    let mut last_t = 0;
    // per pack the time of its last line with a status (the end of what the file says about its alarms)
    let mut last_status: HashMap<u8, i64> = HashMap::new();
    // events added from status lines, `event` lines and the events file: a session with any of them is kept
    let mut events_added = 0;
    // the export's sessions (its own keys) each get one of their own here, with their spans kept as rows and events
    // arrive (never read back from the recording); rows without a key (an older export) belong to this import alone
    let mut sessions = ImportSessions { wrapper: session, site: site.to_string(), source: name.clone(), bus: String::new(), map: HashMap::new(), spans: HashMap::new() };
    let lines: Box<dyn Iterator<Item = std::io::Result<String>>> = match file {
        Some(f) => Box::new(std::io::BufReader::new(std::fs::File::open(f).map_err(|e| format!("{}: {e}", f.display()))?).lines()),
        None => Box::new(std::iter::empty()),
    };
    let io = |e: std::io::Error| format!("{name}: {e}");
    for line in lines {
        let line = line.map_err(io)?;
        if line.trim().is_empty() {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(&line) else {
            stats.skipped += 1;
            continue;
        };
        let Some(t) = v["t"].as_i64() else {
            stats.skipped += 1;
            continue;
        };
        let wrote = if let Some(bus) = v["start"]["bus"].as_str() {
            tx.execute("UPDATE sessions SET bus = ?2 WHERE id = ?1", params![session, bus]).map_err(e2s)?;
            sessions.bus = bus.to_string();
            false
        } else if v["pack"].is_object() {
            // a pack address the protocol has (0..=15), else the line is skipped, never taken for pack 0
            let Some(a) = v["pack"]["address"].as_u64().filter(|&a| a <= MAX_PACK_ADDRESS).map(|a| a as u8) else {
                stats.skipped += 1;
                continue;
            };
            if v["pack"]["status"]["alarms"].is_array() {
                last_status.entry(a).and_modify(|x| *x = (*x).max(t)).or_insert(t);
            }
            events_added += track_events(tx, &mut open, session, t, a, &v["pack"], Some(site)).map_err(e2s)?;
            let s = sessions.row(tx, &v)?;
            let w = insert_pack(tx, site_key, s, t, a, &v["pack"], true).map_err(e2s)?;
            if w {
                sessions.note(s.abs(), t, t);
                seen_packs.insert(a);
            }
            w
        } else if v["system"].is_object() {
            let s = sessions.row(tx, &v)?;
            let w = insert_system(tx, site_key, s, t, &v["system"], true).map_err(e2s)?;
            if w {
                sessions.note(s.abs(), t, t);
            }
            w
        } else if v["event"].is_object() {
            // the same address check as for pack lines
            if !valid_event_pack(&v["event"]) {
                stats.skipped += 1;
                continue;
            }
            events_added += u64::from(sessions.event(tx, &v["event"], &mut seen_packs)?);
            false
        } else {
            stats.skipped += 1;
            false
        };
        if wrote {
            stats.rows += 1;
            stats.from = Some(stats.from.map_or(t, |f| f.min(t)));
            stats.to = Some(stats.to.map_or(t, |x| x.max(t)));
        }
        last_t = last_t.max(t);
    }
    close_events(tx, &mut open, |pack| last_status.get(&pack).copied().unwrap_or(last_t));
    if let Some(ev) = events {
        let io = |e: std::io::Error| format!("{}: {e}", ev.display());
        for line in std::io::BufReader::new(std::fs::File::open(ev).map_err(io)?).lines() {
            let line = line.map_err(io)?;
            let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
            if !valid_event_pack(&v) {
                stats.skipped += 1;
                continue;
            }
            events_added += u64::from(sessions.event(tx, &v, &mut seen_packs)?);
        }
    }
    // Status lines can create events without any value rows. Inspect only this transaction's
    // new events, once, after close_events has set the final end times.
    let mut st = tx.prepare("SELECT pack, start, COALESCE(end, start) FROM events WHERE id > ?1 AND session = ?2").map_err(e2s)?;
    let mut rows = st.query(params![event_mark, session]).map_err(e2s)?;
    while let Some(r) = rows.next().map_err(e2s)? {
        seen_packs.insert(r.get(0).map_err(e2s)?);
        sessions.note(session, r.get(1).map_err(e2s)?, r.get(2).map_err(e2s)?);
    }
    for id in sessions.map.values().copied().chain([session]) {
        if !sessions.spans.contains_key(&id) {
            tx.execute("DELETE FROM sessions WHERE id = ?1", [id]).map_err(e2s)?;
        }
    }
    for (id, (first, last)) in sessions.spans {
        tx.execute("UPDATE sessions SET first = MIN(COALESCE(first, ?2), ?2), last = MAX(COALESCE(last, ?3), ?3) WHERE id = ?1", params![id, first, last]).map_err(e2s)?;
    }
    for a in seen_packs {
        tx.execute("INSERT OR IGNORE INTO site_packs(site, pack) VALUES(?1, ?2)", params![site, a]).map_err(e2s)?;
    }
    stats.events = events_added;
    Ok(stats)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pack_update(address: u8, current: f64, cells: &[f64], alarms: &[&str]) -> Value {
        json!({
            "address": address,
            "telemetry": { "address": address, "cell_voltages": cells, "cell_temperatures": [20.0, 22.5], "ambient_temperature": 25.0,
              "power_temperature": 26.0, "current": current, "pack_voltage": 53.2, "remaining_capacity_ah": 140.0, "soc": 50.0,
              "cycles": 78, "idle_current_ma": 120 },
            "status": { "alarms": alarms.iter().map(|k| json!({ "id": k, "key": k, "severity": "warning" })).collect::<Vec<_>>() },
            "error": null
        })
    }
    fn system_update(current: f64) -> Value {
        json!({ "values": { "current": current, "soc": 50.0, "voltage": 53.2, "charge_current_limit": 150.0, "discharge_current_limit": 200.0,
          "charge_voltage_limit": 56.0, "highest_cell_voltage": 3.34, "lowest_cell_voltage": 3.30 }, "error": null })
    }

    fn temp_db(name: &str) -> (PathBuf, History) {
        let dir = std::env::temp_dir().join(format!("openbms-history-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("history.sqlite");
        let mut h = History::default();
        h.open(&path).unwrap();
        (path, h)
    }

    /// A parameter block of an earlier version, as it kept them (hex per site).
    fn old_snapshot(path: &Path, site: &str, pack: u8, t: i64, kind: &str, block: &str) {
        Connection::open(path).unwrap().execute("INSERT INTO param_snapshots(site, pack, t, kind, block) VALUES(?1, ?2, ?3, ?4, ?5)", params![site, pack, t, kind, block]).unwrap();
    }

    #[test]
    fn a_bundle_recording_is_imported_once_and_completes_open_events() {
        let (path, mut h) = temp_db("bundle");
        let dir = path.parent().unwrap();
        let values = dir.join("v.jsonl");
        std::fs::write(&values, format!("{}\n", json!({ "t": 1000, "pack": pack_update(1, 1.0, &[3.3, 3.31], &[]) }))).unwrap();
        let open = dir.join("e1.jsonl");
        std::fs::write(&open, "{\"pack\":1,\"key\":\"alarm.x\",\"severity\":\"alarm\",\"start\":900,\"end\":null}\n").unwrap();
        let st = h.import_bundle(Some(&values), Some(&open), "inst-a", "exp-1").unwrap();
        assert_eq!((st.rows, st.events), (1, 1));
        // the same export again (crash before the import status was saved): nothing
        let st = h.import_bundle(Some(&values), Some(&open), "inst-a", "exp-1").unwrap();
        assert_eq!((st.rows, st.events), (0, 0));
        // a later export where the event has ended: the end is filled in, no second event
        let closed = dir.join("e2.jsonl");
        std::fs::write(&closed, "{\"pack\":1,\"key\":\"alarm.x\",\"severity\":\"alarm\",\"start\":900,\"end\":1500}\n").unwrap();
        let st = h.import_bundle(Some(&values), Some(&closed), "inst-a", "exp-2").unwrap();
        assert_eq!(st.events, 0);
        let db = Connection::open(&path).unwrap();
        let ends: Vec<Option<i64>> = db.prepare("SELECT end FROM events").unwrap().query_map([], |r| r.get(0)).unwrap().collect::<rusqlite::Result<_>>().unwrap();
        assert_eq!(ends, vec![Some(1500)]);
        // and the events go out again
        let out = dir.join("out.jsonl");
        assert_eq!(export_events(&db, "inst-a", &out).unwrap(), 1);
        assert_eq!(site_packs(&db, "inst-a").unwrap(), vec![1]);
    }

    #[test]
    fn a_bundle_merged_into_another_installation_and_deleted_can_be_restored() {
        let (path, mut h) = temp_db("bundle-merge");
        let values = path.parent().unwrap().join("v.jsonl");
        std::fs::write(&values, format!("{}\n", json!({ "t": 1000, "pack": pack_update(1, 1.0, &[3.3, 3.31], &[]) }))).unwrap();
        assert_eq!(h.import_bundle(Some(&values), None, "inst-a", "exp-1").unwrap().rows, 1);
        // into an installation that already has a recording: the import marker moves with the rows
        h.set_settings(Settings { enabled: true, ..Settings::default() }).unwrap();
        h.connected("inst-b", "can");
        h.pack(5000, 2, &pack_update(2, 1.0, &[3.3], &[]));
        h.merge_site("inst-a", "inst-b").unwrap();
        h.clear(Some("inst-b")).unwrap();
        // the same bundle again (a restore): its rows come back
        assert_eq!(h.import_bundle(Some(&values), None, "inst-a", "exp-1").unwrap().rows, 1);
    }

    #[test]
    fn a_row_keeps_the_telemetry_read_time_and_an_event_the_status_time() {
        let (path, mut h) = temp_db("read-at");
        h.set_settings(Settings { enabled: true, ..Settings::default() }).unwrap();
        h.connected("inst-a", "can");
        let mut u = pack_update(1, 1.0, &[3.3], &["cell_low"]);
        u["read_at"] = json!(4000);
        h.pack(9000, 1, &u);
        let db = reader(&path).unwrap();
        let row: i64 = db.query_row("SELECT t FROM pack", [], |r| r.get(0)).unwrap();
        let start: i64 = db.query_row("SELECT start FROM events", [], |r| r.get(0)).unwrap();
        assert_eq!((row, start), (4000, 9000));
        drop(db);
        // the app ends without disconnecting: reopened, the open event ends at the session's end, not before it began
        drop(h);
        let mut again = History::default();
        again.open(&path).unwrap();
        let end: i64 = reader(&path).unwrap().query_row("SELECT end FROM events", [], |r| r.get(0)).unwrap();
        assert!(end >= 9000, "end {end}");
        // the same alarm still on at 19 s (read 14 s), then a crash: it ends at 19 s; gone at 29 s: the session reaches it
        let mut u2 = pack_update(1, 1.0, &[3.3], &["cell_low"]);
        u2["read_at"] = json!(14000);
        again.connected("inst-a", "can");
        again.pack(19000, 1, &u2);
        drop(again);
        let mut third = History::default();
        third.open(&path).unwrap();
        let ends: Vec<i64> = reader(&path).unwrap().prepare("SELECT end FROM events ORDER BY id").unwrap().query_map([], |r| r.get(0)).unwrap().map(|r| r.unwrap()).collect();
        assert_eq!(ends.last(), Some(&19000));
        let mut u3 = pack_update(1, 1.0, &[3.3], &[]);
        u3["read_at"] = json!(24000);
        third.connected("inst-a", "can");
        third.pack(29000, 1, &pack_update(1, 1.0, &[3.3], &["cell_low"]));
        third.pack(39000, 1, &u3);
        let last: i64 = reader(&path).unwrap().query_row("SELECT MAX(last) FROM sessions", [], |r| r.get(0)).unwrap();
        assert_eq!(last, 39000);
    }

    #[test]
    fn a_feed_session_ends_its_events_at_the_source_time() {
        // the add-on's clock 120 s behind and 120 s ahead of the Monitor's: the end is the last status time, however the
        // session ends (disconnect, recording off, pause for a backup)
        for skew in [-120_000i64, 120_000] {
            for how in ["disconnect", "off", "pause"] {
                let (path, mut h) = temp_db(&format!("source-end-{skew}-{how}"));
                h.set_settings(Settings { enabled: true, ..Settings::default() }).unwrap();
                h.connected("inst-a", "mqtt");
                let base = now_ms() + skew;
                let mut u = pack_update(1, 1.0, &[3.3], &["cell_low"]);
                u["read_at"] = json!(base);
                h.pack(base + 500, 1, &u);
                u["read_at"] = json!(base + 10_000);
                h.pack(base + 10_500, 1, &u);
                match how {
                    "disconnect" => h.disconnected(),
                    "off" => { h.set_settings(Settings { enabled: false, ..Settings::default() }).unwrap(); }
                    _ => h.pause(true),
                }
                let (start, end): (i64, i64) = reader(&path).unwrap().query_row("SELECT start, end FROM events", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
                assert_eq!((start, end), (base + 500, base + 10_500), "skew {skew}, {how}");
            }
        }
    }

    #[test]
    fn clearing_an_installation_deletes_all_of_it_or_nothing() {
        let (path, mut h) = temp_db("clear-atomic");
        h.set_settings(Settings { enabled: true, ..Settings::default() }).unwrap();
        h.connected("inst-a", "can");
        h.pack(1000, 1, &pack_update(1, 1.0, &[3.3], &["cell_low"]));
        h.system(1000, &system_update(1.0));
        let count = |table: &str| -> i64 { reader(&path).unwrap().query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0)).unwrap() };
        // a delete that fails late (here a trigger on sessions, in practice a full disk): pack rows are still there
        Connection::open(&path).unwrap().execute_batch("CREATE TRIGGER no_delete BEFORE DELETE ON sessions BEGIN SELECT RAISE(ABORT, 'disk full'); END;").unwrap();
        assert!(h.clear(Some("inst-a")).is_err());
        assert_eq!((count("pack"), count("system"), count("events")), (1, 1, 1));
        Connection::open(&path).unwrap().execute_batch("DROP TRIGGER no_delete;").unwrap();
        h.clear(Some("inst-a")).unwrap();
        assert_eq!((count("pack"), count("system"), count("events"), count("sessions")), (0, 0, 0, 0));
    }

    /// The live cache gets the recorder's state on every change: shown only for its own link and installation.
    #[test]
    fn the_live_recording_state_follows_the_recorder() {
        let (_path, mut h) = temp_db("live-recording");
        let cache = Arc::new(crate::ai_live::Cache::default());
        h.set_live(cache.clone());
        let policy = openbms_read::policy::Policy { enabled: true, ..Default::default() };
        let rec = |c: &crate::ai_live::Cache| openbms_read::live::snapshot(&c.copy(), &policy, std::time::Instant::now())["recording"].clone();
        let targets = BTreeMap::from([("inst-c".to_string(), Target { packs: Some(vec![]), system: Some(true) })]);
        h.set_settings(Settings { enabled: true, targets, ..Settings::default() }).unwrap();
        // the master only: no pack, its values
        cache.begin(3, Some("inst-c".into()), None);
        h.connected_on("inst-c", "can", 3);
        let r = rec(&cache);
        assert_eq!((r["packs"].clone(), r["system"].as_bool(), r["active"].as_bool()), (json!([]), Some(true), Some(true)));
        h.system(1500, &system_update(1.0));
        let r = rec(&cache);
        assert_eq!((r["saved_system"].as_bool(), r["saved_packs"].clone(), r["last_row_t"].is_string()), (Some(true), json!([]), true));
        // held, then released
        h.hold_for(Some("confirm"));
        assert_eq!((rec(&cache)["held"].as_bool(), rec(&cache)["held_reason"].as_str()), (Some(true), Some("confirm")));
        h.hold_for(None);
        assert_eq!((rec(&cache)["held"].as_bool(), rec(&cache)["active"].as_bool()), (Some(false), Some(true)));
        // another installation's recorder is not this link's
        h.connected_on("inst-b", "can", 3);
        assert_eq!(rec(&cache), Value::Null);
        h.connected_on("inst-c", "can", 3);
        assert_eq!(rec(&cache)["packs"], json!([]));
        // disconnecting clears it
        h.disconnected();
        assert_eq!(rec(&cache), Value::Null);
    }

    #[test]
    fn the_recording_target_belongs_to_its_installation() {
        let (path, mut h) = temp_db("targets");
        // A records only pack 1; B has no entry (every pack); C records no pack, only the master
        let targets = BTreeMap::from([
            ("inst-a".to_string(), Target { packs: Some(vec![1]), system: None }),
            ("inst-c".to_string(), Target { packs: Some(vec![]), system: None }),
        ]);
        h.set_settings(Settings { enabled: true, targets, ..Settings::default() }).unwrap();
        let count = |site: &str| -> i64 {
            reader(&path).unwrap().query_row("SELECT COUNT(*) FROM pack WHERE site = (SELECT id FROM sites WHERE site = ?1)", [site], |r| r.get(0)).unwrap_or(0)
        };
        for (site, t0) in [("inst-a", 0), ("inst-b", 10_000), ("inst-c", 20_000)] {
            h.connected(site, "can");
            h.pack(t0 + 1000, 1, &pack_update(1, 1.0, &[3.3], &[]));
            h.pack(t0 + 1000, 2, &pack_update(2, 1.0, &[3.3], &[]));
            h.system(t0 + 1500, &system_update(1.0));
            h.disconnected();
        }
        assert_eq!((count("inst-a"), count("inst-b"), count("inst-c")), (1, 2, 0));
        assert_eq!(h.status().last_row, Some(21_500));
        assert_eq!(h.status().last_site.as_deref(), Some("inst-c"));
    }

    #[test]
    fn the_master_values_belong_to_the_installation_too() {
        let (path, mut h) = temp_db("targets-system");
        // A: only the master; B: master values off; C: no choice of its own (the global default, on)
        let targets = BTreeMap::from([
            ("inst-a".to_string(), Target { packs: Some(vec![]), system: Some(true) }),
            ("inst-b".to_string(), Target { packs: None, system: Some(false) }),
        ]);
        h.set_settings(Settings { enabled: true, targets, ..Settings::default() }).unwrap();
        let count = |site: &str| -> i64 {
            reader(&path).unwrap().query_row("SELECT COUNT(*) FROM system WHERE site = (SELECT id FROM sites WHERE site = ?1)", [site], |r| r.get(0)).unwrap_or(0)
        };
        for (site, t0) in [("inst-a", 0), ("inst-b", 10_000), ("inst-c", 20_000)] {
            h.connected(site, "can");
            h.system(t0 + 1500, &system_update(1.0));
            h.disconnected();
        }
        assert_eq!((count("inst-a"), count("inst-b"), count("inst-c")), (1, 0, 1));
    }

    #[test]
    fn an_earlier_global_pack_list_moves_to_the_installations_that_recorded() {
        let (path, mut h) = temp_db("legacy-targets");
        h.set_settings(Settings { enabled: true, ..Settings::default() }).unwrap();
        for site in ["inst-a", "inst-b"] {
            h.connected(site, "can");
            h.pack(1000, 2, &pack_update(2, 1.0, &[3.3], &[]));
            h.disconnected();
        }
        // the settings as an earlier build kept them: one list (pack 2) for every installation, before migration 4
        let old = r#"{"enabled":true,"packs":[2],"system":true,"interval_s":0,"keep_full_days":30,"keep_minutes_days":0}"#;
        drop(h);
        {
            let c = Connection::open(&path).unwrap();
            c.execute("UPDATE meta SET value = ?1 WHERE key = 'settings'", [old]).unwrap();
            c.execute("UPDATE meta SET value = '3' WHERE key = 'migration'", []).unwrap();
        }
        let mut h = History::default();
        h.open(&path).unwrap();
        // a numbered step with its copy of the file as it was
        let backup = crate::migrate::backup_path(&path, 4);
        let kept: String = Connection::open(&backup).unwrap().query_row("SELECT value FROM meta WHERE key = 'settings'", [], |r| r.get(0)).unwrap();
        assert_eq!(kept, old);
        let s = h.status().settings;
        assert!(!s.records("inst-a", 1) && s.records("inst-a", 2) && !s.records("inst-b", 1));
        // an installation added later is its own: every pack
        assert!(s.records("inst-new", 1));
        assert_eq!(s.moved, Some(MovedTargets { packs: vec![2], sites: vec!["inst-a".into(), "inst-b".into()] }));
        // an unrelated save (the settings as the UI hands them back) and a restart keep the moved lists
        let back: Settings = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        h.set_settings(Settings { interval_s: 10, ..back }).unwrap();
        let mut h = History::default();
        h.open(&path).unwrap();
        let s = h.status().settings;
        assert!(!s.records("inst-a", 1) && s.records("inst-a", 2) && s.interval_s == 10);
        assert_eq!(s.moved.map(|m| m.packs), Some(vec![2]));
        // the step again (after an interruption) changes nothing
        drop(h);
        let c = Connection::open(&path).unwrap();
        let get = |c: &Connection| c.query_row("SELECT value FROM meta WHERE key = 'settings'", [], |r| r.get::<_, String>(0)).unwrap();
        let before = get(&c);
        pack_filter_per_site(&c).unwrap();
        assert_eq!(get(&c), before);
    }

    #[test]
    fn the_last_save_shown_is_the_current_connections() {
        let (_path, mut h) = temp_db("last-save");
        h.set_settings(Settings { enabled: true, ..Settings::default() }).unwrap();
        h.connected("inst-a", "can");
        h.pack(1000, 1, &pack_update(1, 1.0, &[3.3], &[]));
        assert_eq!((h.status().last_row, h.status().saved_packs), (Some(1000), vec![1]));
        // the first row of the connection stays its first, whatever comes later
        h.pack(13_000, 1, &pack_update(1, 1.0, &[3.3], &[]));
        assert_eq!((h.status().first_row, h.status().last_row), (Some(1000), Some(13_000)));
        h.disconnected();
        assert_eq!(h.status().recorder_gen, None);
        h.connected_on("inst-a", "can", 3);
        assert_eq!((h.status().first_row, h.status().recorder_gen), (None, Some(3)));
        // B connected, no answer yet: nothing of A's is shown as B's
        h.connected("inst-b", "can");
        let s = h.status();
        assert_eq!((s.last_row, s.first_row, s.last_site.as_deref(), s.saved_packs.len(), s.saved_system), (None, None, Some("inst-b"), 0, false));
    }

    #[test]
    fn clearing_keeps_the_pack_list_and_the_parameter_states() {
        let (path, mut h) = temp_db("clear-keeps");
        let targets = BTreeMap::from([("inst-a".to_string(), Target { packs: Some(vec![1]), system: None })]);
        h.set_settings(Settings { enabled: true, targets, ..Settings::default() }).unwrap();
        h.connected("inst-a", "can");
        h.pack(1000, 1, &pack_update(1, 1.0, &[3.3], &["cell_low"]));
        let db = Connection::open(&path).unwrap();
        db.execute("INSERT OR IGNORE INTO site_packs(site, pack) VALUES('inst-a', 1)", []).unwrap();
        db.execute("INSERT INTO param_snapshots(site, pack, t, kind, block) VALUES('inst-a', 1, 5, 'read', 'x')", []).unwrap();
        let count = |sql: &str| -> i64 { db.query_row(sql, [], |r| r.get(0)).unwrap() };
        let packs = count("SELECT COUNT(*) FROM site_packs WHERE site = 'inst-a'");
        assert!(h.clear(Some("inst-a")).unwrap().compacted);
        assert_eq!(count("SELECT COUNT(*) FROM site_packs WHERE site = 'inst-a'"), packs);
        assert_eq!(count("SELECT COUNT(*) FROM param_snapshots"), 1);
        assert_eq!((count("SELECT COUNT(*) FROM pack"), count("SELECT COUNT(*) FROM events")), (0, 0));
        assert!(h.clear(None).unwrap().compacted);
        assert_eq!(count("SELECT COUNT(*) FROM site_packs"), packs);
    }

    #[test]
    fn an_installation_with_events_only_counts_as_recorded() {
        let (path, mut h) = temp_db("events-only");
        h.set_settings(Settings { enabled: true, ..Settings::default() }).unwrap();
        h.connected("inst-e", "can");
        h.pack(1000, 1, &json!({ "address": 1, "status": { "alarms": [{ "id": "cell_low", "key": "cell_low", "severity": "warning" }] } }));
        let counts = recording_counts(&reader(&path).unwrap()).unwrap();
        let (_, rows, events) = counts.iter().find(|(s, _, _)| s == "inst-e").cloned().unwrap();
        assert_eq!(rows, 0);
        assert!(events > 0);
    }

    #[test]
    fn a_paused_recording_drops_rows_and_a_new_connection_does_not_resume_it() {
        let (path, mut h) = temp_db("paused");
        h.set_settings(Settings { enabled: true, ..Settings::default() }).unwrap();
        h.connected("inst-p", "can");
        h.pause(true);
        h.pack(1000, 1, &pack_update(1, 1.0, &[3.3], &[]));
        h.connected("inst-p", "can");
        h.pack(2000, 1, &pack_update(1, 1.0, &[3.3], &[]));
        let n: i64 = reader(&path).unwrap().query_row("SELECT COUNT(*) FROM pack", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 0);
        h.pause(false);
        h.pack(3000, 1, &pack_update(1, 1.0, &[3.3], &[]));
        let n: i64 = reader(&path).unwrap().query_row("SELECT COUNT(*) FROM pack", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 1);
    }

    #[test]
    fn a_failing_compaction_does_not_fail_the_delete_and_a_repeat_works() {
        let (path, mut h) = temp_db("clear-compact");
        h.set_settings(Settings { enabled: true, ..Settings::default() }).unwrap();
        h.connected("inst-a", "can");
        h.pack(1000, 1, &pack_update(1, 1.0, &[3.3], &[]));
        h.end_session(2000);
        let db = Connection::open(&path).unwrap();
        // the deletes went through, giving the space back fails (a full disk): the delete counts as done
        assert!(clear_then_compact(&db, Some("inst-a"), |_| Err(rusqlite::Error::InvalidQuery)).is_ok());
        let n: i64 = db.query_row("SELECT COUNT(*) FROM pack", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 0);
        // deleting again (the installation row could not be removed the first time) is fine
        h.clear(Some("inst-a")).unwrap();
        h.clear(Some("inst-a")).unwrap();
    }

    #[test]
    fn old_parameter_blocks_are_handed_over_once() {
        let (path, h) = temp_db("snapshots");
        old_snapshot(&path, "gw-a:4196", 3, 20, "written", "04");
        old_snapshot(&path, "gw-a:4196", 3, 10, "read", "01AB");
        old_snapshot(&path, "gw-b:4196", 4, 12, "read", "09");
        assert_eq!(h.old_snapshots("gw-a:4196").unwrap(), (vec![(3, 10, "read".into(), vec![0x01, 0xAB]), (3, 20, "written".into(), vec![0x04])], 0));
        assert_eq!(h.site_keys().unwrap(), vec!["gw-a:4196".to_string(), "gw-b:4196".to_string()]);
        h.drop_old_snapshots("gw-a:4196").unwrap();
        assert!(h.old_snapshots("gw-a:4196").unwrap().0.is_empty());
        assert_eq!(h.old_snapshots("gw-b:4196").unwrap().0.len(), 1);
        old_snapshot(&path, "gw-c", 1, 1, "read", "0");
        old_snapshot(&path, "gw-c", 1, 2, "read", "01");
        assert_eq!(h.old_snapshots("gw-c").unwrap(), (vec![(1, 2, "read".into(), vec![1])], 1), "a damaged block is skipped and counted");
        assert_eq!(unhex("0aFF"), Some(vec![0x0A, 0xFF]));
    }

    #[test]
    fn merging_a_site_keeps_the_targets_rows_and_counts_the_others() {
        let (path, mut h) = temp_db("merge");
        h.set_settings(Settings { enabled: true, ..Settings::default() }).unwrap();
        h.connected("gw-old", "can");
        for t in [1000, 2000, 3000] {
            h.pack(t, 1, &pack_update(1, 1.0, &[3.3], &[]));
        }
        h.system(1000, &system_update(1.0));
        h.connected("inst-x", "can");
        h.pack(2000, 1, &pack_update(1, 9.0, &[3.3], &[]));
        h.pack(2000, 2, &pack_update(2, 9.0, &[3.3], &[]));
        h.system(1000, &system_update(9.0));
        // recording goes on under the old key while it is merged: its next rows follow the new key
        h.connected("gw-old", "can");
        let m = h.merge_site("gw-old", "inst-x").unwrap();
        assert_eq!(m, SiteMerge { pack: 3, pack_dropped: 1, system: 1, system_dropped: 1 });
        assert_eq!(h.site(), Some("inst-x"));
        h.pack(4000, 1, &pack_update(1, 5.0, &[3.3], &[]));
        let rows: Vec<(String, u8, i64)> = reader(&path)
            .unwrap()
            .prepare("SELECT s.site, p.pack, p.current FROM pack p JOIN sites s ON s.id = p.site ORDER BY p.t, p.pack")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        // pack 1 at 2000: the target's row (9 A) wins
        assert_eq!(rows, vec![("inst-x".into(), 1, 1000), ("inst-x".into(), 1, 9000), ("inst-x".into(), 2, 9000), ("inst-x".into(), 1, 1000), ("inst-x".into(), 1, 5000)]);
        let s = sites(&reader(&path).unwrap()).unwrap();
        assert_eq!(s.iter().map(|x| (x.site.as_str(), x.packs.clone())).collect::<Vec<_>>(), vec![("inst-x", vec![1, 2])]);
        // into an unused key: renamed, nothing dropped; again: nothing left to move
        assert_eq!(h.merge_site("inst-x", "inst-y").unwrap(), SiteMerge { pack: 5, pack_dropped: 0, system: 1, system_dropped: 0 });
        assert_eq!(h.merge_site("inst-x", "inst-y").unwrap(), SiteMerge::default());
        // a repeat moves nothing, the record keeps what the first one moved
        assert_eq!(h.merged("gw-old", "inst-x").unwrap(), SiteMerge { pack: 3, pack_dropped: 1, system: 1, system_dropped: 1 });
        assert_eq!(h.site_keys().unwrap(), vec!["inst-y".to_string()]);
    }

    #[test]
    fn records_only_when_enabled_and_connected() {
        let (path, mut h) = temp_db("enable");
        h.connected("gw:4196", "can");
        h.pack(1_000, 0, &pack_update(0, 10.0, &[3.3, 3.31], &[]));
        assert_eq!(h.status().rows, 0, "off by default");
        h.set_settings(Settings { enabled: true, ..Settings::default() }).unwrap();
        h.pack(2_000, 0, &pack_update(0, 10.0, &[3.3, 3.31], &[]));
        h.system(2_100, &system_update(40.0));
        h.disconnected();
        h.pack(3_000, 0, &pack_update(0, 10.0, &[3.3, 3.31], &[]));
        assert_eq!(h.status().rows, 2);
        let s = sites(&reader(&path).unwrap()).unwrap();
        assert_eq!((s[0].site.as_str(), s[0].from, s[0].to, s[0].packs.clone(), s[0].has_system), ("gw:4196", Some(2_000), Some(2_100), vec![0], true));
        // settings survive a restart
        let mut h2 = History::default();
        h2.open(&path).unwrap();
        assert!(h2.status().settings.enabled);
    }

    #[test]
    fn a_held_connection_records_nothing_and_drops_what_came_meanwhile() {
        let (path, mut h) = temp_db("held");
        h.set_settings(Settings { enabled: true, ..Settings::default() }).unwrap();
        h.connected("inst-a", "pack");
        h.hold(true);
        h.pack(1_000, 0, &pack_update(0, 10.0, &[3.3, 3.31], &["cell_high"]));
        assert!(!h.status().active);
        h.hold(false);
        h.pack(2_000, 0, &pack_update(0, 10.0, &[3.3, 3.31], &[]));
        h.hold(true);
        h.pack(9_000, 0, &pack_update(0, 10.0, &[3.3, 3.31], &[]));
        assert_eq!(h.status().rows, 1);
        let s = sites(&reader(&path).unwrap()).unwrap();
        assert_eq!((s[0].from, s[0].to), (Some(2_000), Some(2_000)));
        h.hold_for(Some("confirm"));
        assert_eq!((h.status().held, h.status().held_reason), (true, Some("confirm")));
        // a new connection starts unheld
        h.connected("inst-a", "can");
        assert!(h.status().active);
    }

    #[test]
    fn buckets_bridges_and_events() {
        let (path, mut h) = temp_db("series");
        h.set_settings(Settings { enabled: true, ..Settings::default() }).unwrap();
        h.connected("gw", "can");
        // pack 0 every 10 s for 10 min, one alarm between 100 s and 200 s; pack 1 silent between 200 and 400 s
        for i in 0..60 {
            let t = i * 10_000;
            let alarms: &[&str] = if (10..20).contains(&i) { &["cell_high"] } else { &[] };
            h.pack(t, 0, &pack_update(0, 20.0 + i as f64, &[3.3, 3.32], alarms));
            if !(20..40).contains(&i) {
                h.pack(t + 500, 1, &pack_update(1, 0.0, &[3.31, 3.31], &[]));
            }
        }
        let s = series(&reader(&path).unwrap(), "gw", 0, 600_000, &[0, 1], Some(0), 60, true).unwrap();
        assert_eq!(s.x.len(), 40); // step 15 s (1.5 × 10 s)
        let p0 = &s.packs[&0];
        assert!(p0.current.iter().all(Option::is_some));
        assert_eq!(p0.delta[0], Some(20.0));
        assert_eq!(p0.cell_max[0], Some(3.32));
        // pack 1: idle current 120 mA where the regular value is 0; a 200 s hole stays a hole
        let p1 = &s.packs[&1];
        assert_eq!(p1.current[0], Some(0.12));
        assert!(p1.current[20].is_none());
        assert_eq!(s.cells.len(), 2);
        assert_eq!(s.events.len(), 1);
        assert_eq!((s.events[0].start, s.events[0].end), (100_000, Some(200_000)));
    }

    #[test]
    fn merges_old_rows_into_minutes_and_deletes_past_retention() {
        let (path, mut h) = temp_db("retention");
        h.set_settings(Settings { enabled: true, keep_full_days: 1, keep_minutes_days: 0, ..Settings::default() }).unwrap();
        h.connected("gw", "can");
        let base = 10 * DAY_MS;
        for i in 0..12 {
            // 2 minutes of answers every 10 s, current rising
            h.pack(base + i * 10_000, 3, &pack_update(3, i as f64, &[3.30, 3.30 + i as f64 / 1000.0], &[]));
            h.system(base + i * 10_000, &system_update(i as f64));
        }
        h.maintain(base + 2 * DAY_MS);
        let db = reader(&path).unwrap();
        let rows: Vec<(i64, i64, i64, i64)> = db
            .prepare("SELECT t, n, current, cell_max FROM pack ORDER BY t")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        // minute 1: answers 0..5 (0 A reads as the 120 mA idle current: mean 2.52 A), minute 2: 6..11 (8.5 A); maxima kept
        assert_eq!(rows, vec![(base, 6, 2520, 3305), (base + MINUTE_MS, 6, 8500, 3311)]);
        let n_sys: i64 = db.query_row("SELECT COUNT(*) FROM system", [], |r| r.get(0)).unwrap();
        assert_eq!(n_sys, 2);
        // running again changes nothing
        h.maintain(base + 2 * DAY_MS);
        let n: i64 = reader(&path).unwrap().query_row("SELECT SUM(n) FROM pack", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 12);
        // minute values kept 1 day more, then gone
        h.set_settings(Settings { enabled: true, keep_full_days: 1, keep_minutes_days: 1, ..Settings::default() }).unwrap();
        h.maintain(base + 3 * DAY_MS);
        let n: i64 = reader(&path).unwrap().query_row("SELECT COUNT(*) FROM pack", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 0);
    }

    #[test]
    fn export_and_import_round_trip() {
        let (path, mut h) = temp_db("export");
        h.set_settings(Settings { enabled: true, ..Settings::default() }).unwrap();
        h.connected("gw", "can");
        for i in 0..5 {
            h.pack(i * 1000, 2, &pack_update(2, -12.5, &[3.25, 3.26, 3.27], if i == 2 { &["cell_low"] } else { &[] }));
            h.system(i * 1000 + 300, &system_update(-12.5));
        }
        let db = reader(&path).unwrap();
        let dir = path.parent().unwrap();
        let out = dir.join("export.jsonl");
        let st = export(&db, "gw", 0, 10_000, &[2], true, Format::Jsonl, &out).unwrap();
        assert_eq!(st.rows, 10);
        let csv = dir.join("export.csv");
        let st = export(&db, "gw", 0, 10_000, &[2], true, Format::Csv, &csv).unwrap();
        assert_eq!(st.files.len(), 2);
        let text = std::fs::read_to_string(&csv).unwrap();
        assert!(text.starts_with("time_utc,pack,samples,current_a"));
        assert!(text.lines().nth(1).unwrap().starts_with("1970-01-01T00:00:00.000Z,2,1,-12.5,50,53.2,140,78,25,26,3.25,3.26,3.27,20,22.5"));

        let a = series(&db, "gw", 0, 5000, &[2], Some(2), 100, true).unwrap();
        // importing what is already there adds nothing
        assert_eq!(h.import(&out, "gw").unwrap().rows, 0);
        h.clear(None).unwrap();
        let im = h.import(&out, "gw").unwrap();
        assert_eq!((im.rows, im.from, im.to), (10, Some(0), Some(4300)));
        let b = series(&db, "gw", 0, 5000, &[2], Some(2), 100, true).unwrap();
        assert_eq!(serde_json::to_value(&a.packs).unwrap(), serde_json::to_value(&b.packs).unwrap());
        assert_eq!(serde_json::to_value(&a.cells).unwrap(), serde_json::to_value(&b.cells).unwrap());
        assert_eq!(b.system.unwrap().ccl[0], Some(150.0));
    }

    #[test]
    fn the_csv_export_streams_the_same_text() {
        let (path, mut h) = temp_db("csv-stream");
        h.set_settings(Settings { enabled: true, ..Settings::default() }).unwrap();
        h.connected("gw", "can");
        // a row with two cells, one with three, one without cells; the master once
        h.pack(1000, 2, &pack_update(2, -12.5, &[3.25, 3.26], &[]));
        h.pack(2000, 2, &pack_update(2, 1.0, &[3.25, 3.26, 3.27], &[]));
        let mut none = pack_update(2, 0.0, &[], &[]);
        none["telemetry"]["cell_temperatures"] = json!([]);
        h.pack(3000, 2, &none);
        h.system(1500, &system_update(-12.5));
        let csv = path.parent().unwrap().join("s.csv");
        let st = export(&reader(&path).unwrap(), "gw", 0, 10_000, &[2], true, Format::Csv, &csv).unwrap();
        assert_eq!(st.rows, 4);
        // the text of the version that collected all rows first, unchanged
        assert_eq!(std::fs::read_to_string(&csv).unwrap(), "time_utc,pack,samples,current_a,soc_pct,voltage_v,remaining_ah,cycles,ambient_c,mosfet_c,cell_1_v,cell_2_v,cell_3_v,temp_1_c,temp_2_c
1970-01-01T00:00:01.000Z,2,1,-12.5,50,53.2,140,78,25,26,3.25,3.26,,20,22.5
1970-01-01T00:00:02.000Z,2,1,1,50,53.2,140,78,25,26,3.25,3.26,3.27,20,22.5
1970-01-01T00:00:03.000Z,2,1,0.12,50,53.2,140,78,25,26,,,,,
");
        assert_eq!(std::fs::read_to_string(csv.with_file_name("s_master.csv")).unwrap(), "time_utc,current_a,soc_pct,voltage_v,charge_limit_a,discharge_limit_a,charge_voltage_v,highest_cell_v,lowest_cell_v
1970-01-01T00:00:01.500Z,-12.5,50,53.2,150,200,56,3.34,3.3
");
    }

    #[test]
    fn an_empty_pack_choice_exports_no_pack_and_the_master_only_when_asked() {
        let (path, mut h) = temp_db("csv-scope");
        h.set_settings(Settings { enabled: true, ..Settings::default() }).unwrap();
        h.connected("gw", "can");
        h.pack(1000, 0, &pack_update(0, 1.0, &[3.25], &[]));
        h.system(1500, &system_update(-12.5));
        let db = reader(&path).unwrap();
        let dir = path.parent().unwrap();
        // no packs, no master: nothing at all (never pack 00)
        let st = export(&db, "gw", 0, 10_000, &[], false, Format::Csv, &dir.join("none.csv")).unwrap();
        assert_eq!((st.rows, st.files.len()), (0, 0));
        assert!(!dir.join("none.csv").exists());
        let st = export(&db, "gw", 0, 10_000, &[], false, Format::Jsonl, &dir.join("none.jsonl")).unwrap();
        assert_eq!(st.rows, 0);
        // the master alone goes into the chosen file
        let st = export(&db, "gw", 0, 10_000, &[], true, Format::Csv, &dir.join("sys.csv")).unwrap();
        assert_eq!((st.rows, st.files.clone()), (1, vec![dir.join("sys.csv").display().to_string()]));
        assert!(std::fs::read_to_string(dir.join("sys.csv")).unwrap().starts_with("time_utc,current_a"));
        // the series without packs has no pack 00 either
        assert!(series(&db, "gw", 0, 10_000, &[], None, 100, true).unwrap().packs.is_empty());
    }

    #[test]
    fn an_existing_master_file_is_never_overwritten() {
        let (path, mut h) = temp_db("csv-pair");
        h.set_settings(Settings { enabled: true, ..Settings::default() }).unwrap();
        h.connected("gw", "can");
        h.pack(1000, 2, &pack_update(2, 1.0, &[3.25], &[]));
        h.system(1500, &system_update(-12.5));
        let dir = path.parent().unwrap();
        std::fs::write(dir.join("x_master.csv"), "earlier").unwrap();
        std::fs::write(dir.join("x-2.csv"), "earlier").unwrap();
        let st = export(&reader(&path).unwrap(), "gw", 0, 10_000, &[2], true, Format::Csv, &dir.join("x.csv")).unwrap();
        // both destinations checked before writing: a fresh pair where neither exists
        assert_eq!(st.files, vec![dir.join("x-3.csv").display().to_string(), dir.join("x-3_master.csv").display().to_string()]);
        assert_eq!(std::fs::read_to_string(dir.join("x_master.csv")).unwrap(), "earlier");
        assert_eq!(std::fs::read_to_string(dir.join("x-2.csv")).unwrap(), "earlier");
        assert!(!dir.join("x.csv").exists());
    }

    #[test]
    fn a_jsonl_export_brings_back_events_and_minute_extremes() {
        let (path, mut h) = temp_db("jsonl-events");
        h.set_settings(Settings { enabled: true, keep_full_days: 1, keep_minutes_days: 0, ..Settings::default() }).unwrap();
        h.connected("gw", "can");
        let base = 10 * DAY_MS;
        // cell 1 goes 3.0 → 3.4 V within one minute, cell 2 stays 3.2 V; an alarm from the second to the fourth answer
        for (i, c1) in [3.0, 3.1, 3.4, 3.2, 3.0].into_iter().enumerate() {
            h.pack(base + i as i64 * 10_000, 2, &pack_update(2, 1.0, &[c1, 3.2], if (1..4).contains(&i) { &["cell_high"] } else { &[] }));
        }
        h.pack(base + 60_000, 2, &pack_update(2, 1.0, &[3.2, 3.2], &[]));
        h.maintain(base + 2 * DAY_MS);
        let rows = |p: &Path| -> Vec<(i64, i64, i64)> {
            reader(p).unwrap().prepare("SELECT n, cell_max, cell_min FROM pack ORDER BY t").unwrap().query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap().collect::<Result<_, _>>().unwrap()
        };
        let events = |p: &Path| -> Vec<(String, i64, Option<i64>)> {
            reader(p).unwrap().prepare("SELECT key, start, end FROM events ORDER BY start").unwrap().query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap().collect::<Result<_, _>>().unwrap()
        };
        let before = (rows(&path), events(&path));
        assert_eq!(before.0[0], (5, 3400, 3000), "the minute keeps the extremes of its answers");
        assert_eq!(before.1, vec![("cell_high".to_string(), base + 10_000, Some(base + 40_000))]);
        let out = path.parent().unwrap().join("ev.jsonl");
        export(&reader(&path).unwrap(), "gw", 0, base + DAY_MS, &[2], true, Format::Jsonl, &out).unwrap();
        h.clear(None).unwrap();
        let st = h.import(&out, "gw").unwrap();
        assert_eq!((st.rows, st.events), (2, 1));
        assert_eq!((rows(&path), events(&path)), before);
        // the same file twice more: no second event
        assert_eq!(h.import(&out, "gw").unwrap().events, 0);
        assert_eq!(events(&path).len(), 1);
    }

    #[test]
    fn a_jsonl_import_skips_bad_addresses_and_keeps_its_events_once() {
        let (path, mut h) = temp_db("jsonl-import");
        let file = path.parent().unwrap().join("old.jsonl");
        let mut bad = vec![];
        for a in [json!(256), json!(-1), json!(2.5), Value::Null] {
            let mut u = pack_update(0, 1.0, &[3.3], &[]);
            u["address"] = a;
            bad.push(json!({ "t": 1_000, "pack": u }));
        }
        // an old recording: status lines with an alarm and no telemetry, and one measurement
        let status = |t: i64, alarms: &[&str]| json!({ "t": t, "pack": { "address": 3, "telemetry": null, "status": { "alarms": alarms.iter().map(|k| json!({ "id": k, "severity": "alarm" })).collect::<Vec<_>>() }, "error": null } });
        let mut lines = bad;
        lines.extend([status(2_000, &["cell_high"]), status(3_000, &["cell_high"]), status(4_000, &[])]);
        std::fs::write(&file, lines.iter().map(|l| format!("{l}\n")).collect::<String>()).unwrap();
        let st = h.import(&file, "gw").unwrap();
        assert_eq!((st.rows, st.skipped, st.events), (0, 4, 1));
        let count = |sql: &str| -> i64 { reader(&path).unwrap().query_row(sql, [], |r| r.get(0)).unwrap() };
        assert_eq!(count("SELECT COUNT(*) FROM pack"), 0, "no line taken for pack 0");
        // the session with the imported event stays, so the event is found through it
        assert_eq!(count("SELECT COUNT(*) FROM events e JOIN sessions s ON s.id = e.session WHERE s.site = 'gw' AND e.end = 4000"), 1);
        // importing it twice more: the event once
        h.import(&file, "gw").unwrap();
        h.import(&file, "gw").unwrap();
        assert_eq!(count("SELECT COUNT(*) FROM events"), 1);
    }

    #[test]
    fn a_status_only_import_is_listed_and_a_later_file_extends_a_known_alarm() {
        let (path, mut h) = temp_db("jsonl-status");
        let dir = path.parent().unwrap();
        let status = |t: i64, alarms: &[&str]| json!({ "t": t, "pack": { "address": 3, "telemetry": null, "status": { "alarms": alarms.iter().map(|k| json!({ "id": k, "severity": "alarm" })).collect::<Vec<_>>() }, "error": null } });
        let write = |name: &str, lines: &[Value]| { let f = dir.join(name); std::fs::write(&f, lines.iter().map(|l| format!("{l}\n")).collect::<String>()).unwrap(); f };
        // the first part: alarm from 10:00, the file ends at 10:02 with it still on
        let m = 60_000;
        let first = write("p1.jsonl", &[status(600 * m, &["cell_high"]), status(602 * m, &["cell_high"])]);
        assert_eq!(h.import(&first, "inst-a").unwrap().events, 1);
        // listed in the history index: a span and the pack, though there was no measurement
        let s = sites(&reader(&path).unwrap()).unwrap();
        assert_eq!(s.iter().map(|x| (x.site.as_str(), x.packs.clone(), x.from, x.to)).collect::<Vec<_>>(), vec![("inst-a", vec![3], Some(600 * m), Some(602 * m))]);
        // the fuller file: on until 10:05, gone at 10:06 — the known alarm gets the later end, no second one
        let full = write("p2.jsonl", &[status(600 * m, &["cell_high"]), status(605 * m, &["cell_high"]), status(606 * m, &[])]);
        assert_eq!(h.import(&full, "inst-a").unwrap().events, 0);
        let ends: Vec<(i64, Option<i64>)> = reader(&path).unwrap().prepare("SELECT start, end FROM events").unwrap().query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().collect::<Result<_, _>>().unwrap();
        assert_eq!(ends, vec![(600 * m, Some(606 * m))]);
        // the history index reaches the confirmed end too
        assert_eq!(sites(&reader(&path).unwrap()).unwrap()[0].to, Some(606 * m));
        // an older part again never shortens it
        h.import(&first, "inst-a").unwrap();
        let end: Option<i64> = reader(&path).unwrap().query_row("SELECT end FROM events", [], |r| r.get(0)).unwrap();
        assert_eq!(end, Some(606 * m));
        // a file whose last line still shows it on, after the stored end: the end moves to that last time
        let later = write("p3.jsonl", &[status(600 * m, &["cell_high"]), status(610 * m, &["cell_high"])]);
        assert_eq!(h.import(&later, "inst-a").unwrap().events, 0);
        let end: Option<i64> = reader(&path).unwrap().query_row("SELECT end FROM events", [], |r| r.get(0)).unwrap();
        assert_eq!(end, Some(610 * m));
    }

    #[test]
    fn a_later_line_of_another_pack_does_not_extend_an_alarm() {
        let (path, mut h) = temp_db("jsonl-per-pack");
        let dir = path.parent().unwrap();
        let m = 60_000;
        let status = |t: i64, pack: u8, alarms: &[&str]| json!({ "t": t, "pack": { "address": pack, "telemetry": null, "status": { "alarms": alarms.iter().map(|k| json!({ "id": k, "severity": "alarm" })).collect::<Vec<_>>() }, "error": null } });
        let write = |name: &str, lines: &[Value]| { let f = dir.join(name); std::fs::write(&f, lines.iter().map(|l| format!("{l}\n")).collect::<String>()).unwrap(); f };
        // known: pack 03's alarm 10:00–10:06
        let known = write("k.jsonl", &[status(600 * m, 3, &["cell_high"]), status(606 * m, 3, &[])]);
        h.import(&known, "inst-a").unwrap();
        // a part with pack 03 only at 10:00 (alarm on), then pack 04 at 10:30: pack 03's alarm keeps 10:06
        let part = write("p.jsonl", &[status(600 * m, 3, &["cell_high"]), status(630 * m, 4, &[])]);
        h.import(&part, "inst-a").unwrap();
        let end: Option<i64> = reader(&path).unwrap().query_row("SELECT end FROM events WHERE pack = 3", [], |r| r.get(0)).unwrap();
        assert_eq!(end, Some(606 * m));
        // a new alarm still on at the end of a file closes at its pack's last status, not at another pack's later line
        let new = write("n.jsonl", &[status(700 * m, 5, &["cell_low"]), status(702 * m, 5, &["cell_low"]), status(730 * m, 6, &[])]);
        h.import(&new, "inst-a").unwrap();
        let end: Option<i64> = reader(&path).unwrap().query_row("SELECT end FROM events WHERE pack = 5", [], |r| r.get(0)).unwrap();
        assert_eq!(end, Some(702 * m));
    }

    #[test]
    fn an_event_line_with_a_bad_pack_address_is_skipped() {
        let (path, mut h) = temp_db("jsonl-event-addr");
        let f = path.parent().unwrap().join("ev.jsonl");
        let ev = |pack: Value| json!({ "t": 1000, "event": { "pack": pack, "key": "cell_high", "severity": "warning", "start": 1000, "end": 2000 } });
        std::fs::write(&f, [ev(json!(256)), ev(json!(-1)), ev(json!(1.5)), ev(json!(4))].iter().map(|l| format!("{l}\n")).collect::<String>()).unwrap();
        let st = h.import(&f, "inst-a").unwrap();
        assert_eq!((st.events, st.skipped), (1, 3));
        let packs: Vec<i64> = reader(&path).unwrap().prepare("SELECT pack FROM events").unwrap().query_map([], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap();
        assert_eq!(packs, vec![4]);
    }

    /// The layout before per-site keys, as earlier versions created it.
    const SCHEMA_BEFORE_SITE_KEYS: &str = "
    CREATE TABLE meta(key TEXT PRIMARY KEY, value TEXT NOT NULL);
    CREATE TABLE sessions(id INTEGER PRIMARY KEY, site TEXT NOT NULL, bus TEXT NOT NULL, source TEXT NOT NULL, first INTEGER, last INTEGER);
    CREATE TABLE site_packs(site TEXT NOT NULL, pack INTEGER NOT NULL, PRIMARY KEY(site, pack)) WITHOUT ROWID;
    CREATE TABLE pack(pack INTEGER NOT NULL, t INTEGER NOT NULL, session INTEGER NOT NULL, n INTEGER NOT NULL,
      current INTEGER, soc INTEGER, voltage INTEGER, remaining INTEGER, cycles INTEGER,
      cell_max INTEGER, cell_min INTEGER, temp_max INTEGER, temp_min INTEGER, ambient INTEGER, mosfet INTEGER,
      cells BLOB, temps BLOB, PRIMARY KEY(pack, t)) WITHOUT ROWID;
    CREATE INDEX pack_t ON pack(t);
    CREATE TABLE system(t INTEGER PRIMARY KEY, session INTEGER NOT NULL, n INTEGER NOT NULL,
      current INTEGER, soc INTEGER, voltage INTEGER, ccl INTEGER, dcl INTEGER, cvl INTEGER,
      cell_max INTEGER, cell_min INTEGER) WITHOUT ROWID;
    CREATE TABLE events(id INTEGER PRIMARY KEY, session INTEGER NOT NULL, pack INTEGER NOT NULL, key TEXT NOT NULL,
      severity TEXT NOT NULL, start INTEGER NOT NULL, end INTEGER);
    CREATE INDEX events_start ON events(start);
    PRAGMA user_version = 1;
    ";

    /// An old-layout file: sites A and B answered in the same minute (pack 3 and the master), one row has lost its session.
    fn old_db(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("openbms-history-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("history.sqlite");
        let db = Connection::open(&path).unwrap();
        db.execute_batch(SCHEMA_BEFORE_SITE_KEYS).unwrap();
        db.pragma_update(None, "journal_mode", "WAL").unwrap();
        let b = 10 * DAY_MS;
        db.execute_batch(&format!(
            "INSERT INTO sessions VALUES(1, 'site-a', 'can', 'live', {b}, {b} + 30000), (2, 'site-b', 'can', 'live', {b}, {b} + 20000);
             INSERT INTO site_packs VALUES('site-a', 3), ('site-b', 3);
             INSERT INTO pack(pack, t, session, n, current, cell_max) VALUES(3, {b} + 10000, 1, 1, 1000, 3300), (3, {b} + 20000, 2, 1, 9000, 3400),
               (3, {b} + 30000, 1, 1, 3000, 3310), (4, {b} + 40000, 99, 1, 7, 3000);
             INSERT INTO system(t, session, n, current, ccl) VALUES({b} + 10000, 1, 1, 2000, 100000), ({b} + 20000, 2, 1, 8000, 50000);
             INSERT INTO events(session, pack, key, severity, start, end) VALUES(2, 3, 'cell_high', 'warning', {b} + 20000, {b} + 20000);"
        ))
        .unwrap();
        path
    }

    fn pack_rows(path: &Path) -> Vec<(String, u8, i64, i64)> {
        reader(path)
            .unwrap()
            .prepare("SELECT s.site, p.pack, p.n, p.current FROM pack p JOIN sites s ON s.id = p.site ORDER BY s.site, p.pack")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }

    #[test]
    fn an_old_file_is_migrated_and_compacted_per_site() {
        let path = old_db("migrate");
        let mut h = History::default();
        // opening migrates first, then compacts (the rows are older than the default 30 days)
        h.open(&path).unwrap();
        assert_eq!(
            pack_rows(&path),
            vec![("".into(), 4, 1, 7), ("site-a".into(), 3, 2, 2000), ("site-b".into(), 3, 1, 9000)],
            "both sites keep their own minute; the row without a session is kept"
        );
        let db = reader(&path).unwrap();
        let sys: Vec<(i64, i64)> = db.prepare("SELECT current, ccl FROM system ORDER BY current").unwrap().query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().collect::<Result<_, _>>().unwrap();
        assert_eq!(sys, vec![(2000, 100000), (8000, 50000)]);
        let s = series(&db, "site-b", 10 * DAY_MS, 10 * DAY_MS + MINUTE_MS, &[3], None, 10, true).unwrap();
        assert_eq!(s.packs[&3].current.iter().flatten().copied().collect::<Vec<_>>(), vec![9.0]);
        assert_eq!(s.events.len(), 1);
        let version: i32 = db.pragma_query_value(None, "user_version", |r| r.get(0)).unwrap();
        assert_eq!(version, 1, "a build from before the migration must not move the file aside");
        // and its writes (without a site) fail instead of landing under a wrong key
        assert!(Connection::open(&path).unwrap().execute("INSERT INTO pack(pack, t, session, n) VALUES(1, 1, 1, 1)", []).is_err());
        // the copy holds the file as it was
        assert_eq!(crate::migrate::backups(&path), vec!["history.sqlite.bak-1".to_string(), "history.sqlite.bak-2".to_string(), "history.sqlite.bak-3".to_string(), "history.sqlite.bak-4".to_string(), "history.sqlite.bak-5".to_string()]);
        let bak = Connection::open(path.with_file_name("history.sqlite.bak-1")).unwrap();
        let n: i64 = bak.query_row("SELECT COUNT(*) FROM pack", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 4);
        assert!(bak.prepare("SELECT site FROM pack").is_err(), "old layout");
        // new rows of both sites in one minute stay apart, too
        h.set_settings(Settings { enabled: true, keep_full_days: 1, ..Settings::default() }).unwrap();
        for (site, current) in [("site-a", 1.0), ("site-b", 5.0)] {
            h.connected(site, "can");
            h.pack(20 * DAY_MS + 1000, 3, &pack_update(3, current, &[3.3], &[]));
            h.system(20 * DAY_MS + 1000, &system_update(current));
        }
        h.maintain(30 * DAY_MS);
        drop(h);
        // opening again: nothing to migrate, no new copy, nothing lost
        let mut h = History::default();
        h.open(&path).unwrap();
        assert_eq!(crate::migrate::backups(&path).len(), MIGRATIONS.len());
        assert_eq!(pack_rows(&path).len(), 5);
        let n: i64 = reader(&path).unwrap().query_row("SELECT COUNT(*) FROM system WHERE t >= ?1", [20 * DAY_MS], |r| r.get(0)).unwrap();
        assert_eq!(n, 2);
        let done: String = reader(&path).unwrap().query_row("SELECT value FROM meta WHERE key = 'migration'", [], |r| r.get(0)).unwrap();
        assert_eq!(done, MIGRATIONS.len().to_string());
    }

    /// spread_lo, spread_hi, i_lo, i_hi
    type Ranges = (Option<i64>, Option<i64>, Option<i64>, Option<i64>);

    /// Two leading integer columns and the four range columns of each row of `sql`.
    fn range_rows(db: &Connection, sql: &str) -> Vec<(i64, Option<i64>, Ranges)> {
        db.prepare(sql)
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, (r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?))))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }

    #[test]
    fn old_minute_rows_get_no_spread_and_stay_out_of_the_report() {
        let path = old_db("spread");
        let b = 10 * DAY_MS;
        // a minute row compacted by an earlier version (n = 6), an imported minute row (always stored with n = 1 on the
        // minute) and a single answer of the next day
        Connection::open(&path)
            .unwrap()
            .execute_batch(&format!(
                "INSERT INTO pack(pack, t, session, n, current, cell_max, cell_min, cycles) VALUES(3, {b} + 120000, 1, 6, 500, 3350, 3300, 40);
                 INSERT INTO pack(pack, t, session, n, current, cell_max, cell_min, cycles) VALUES(3, {b} + 180000, 1, 1, 200, 3310, 3305, 40);
                 INSERT INTO pack(pack, t, session, n, current, cell_max, cell_min, cycles) VALUES(3, {b} + {DAY_MS} + 1500, 1, 1, -400, 3320, 3308, 41);
                 UPDATE sessions SET last = {b} + {DAY_MS} + 1500 WHERE id = 1;"
            ))
            .unwrap();
        let mut h = History::default();
        h.open(&path).unwrap();
        let db = reader(&path).unwrap();
        let ranges = range_rows(&db, "SELECT n, cycles, spread_lo, spread_hi, i_lo, i_hi FROM pack WHERE pack = 3 AND site = (SELECT id FROM sites WHERE site = 'site-a') ORDER BY t");
        // site-a's two answers of the old file (compacted on open into one minute; without cell_min no spread), the old
        // minute row, the imported one (no ranges from minute averages), the single answer (compacted on open as well, on its own)
        assert_eq!(ranges, vec![
            (2, None, (None, None, Some(1000), Some(3000))),
            (6, Some(40), (None, None, None, None)),
            (1, Some(40), (None, None, None, None)),
            (1, Some(41), (Some(12), Some(12), Some(-400), Some(-400))),
        ]);
        let r = crate::health::report(&db, "site-a", &[b, b + DAY_MS, b + 2 * DAY_MS], &[]).unwrap();
        let days = &r.packs[0].days;
        // day 1: no spread, but the old row's cycles count
        assert_eq!((days[0].rows, days[0].spread_p95, days[0].cycles), (3, None, Some(40)));
        // day 2: the single answer is raw by its contents (one answer, equal ranges) although on the minute; at rest, but
        // the row before it was not known at rest, so it counts for the spread only
        assert_eq!((days[1].spread_p50, days[1].spread_raw, days[1].rest_p50, days[1].cycles), (Some(12), true, None, Some(41)));
        assert_eq!(r.spread_from, Some(b + DAY_MS));
    }

    #[test]
    fn compaction_keeps_the_ranges_and_the_last_cycle_count() {
        let (path, mut h) = temp_db("ranges");
        h.set_settings(Settings { enabled: true, keep_full_days: 1, ..Settings::default() }).unwrap();
        h.connected("gw", "can");
        let base = 10 * DAY_MS;
        // one minute: currents -30..+20 A, spreads 5..25 mV, the counter cleared in the middle
        for (i, (current, top, cycles)) in [(-30.0, 3.325, 120), (5.0, 3.305, 121), (20.0, 3.310, 0), (1.0, 3.315, 0)].into_iter().enumerate() {
            let mut u = pack_update(4, current, &[3.30, top], &[]);
            u["telemetry"]["cycles"] = json!(cycles);
            h.pack(base + i as i64 * 10_000, 4, &u);
        }
        // the next minute holds a row of an earlier version's compaction: its ranges are unknown, so the minute's are too
        h.pack(base + MINUTE_MS + 5_000, 4, &pack_update(4, 1.0, &[3.30, 3.31], &[]));
        Connection::open(&path)
            .unwrap()
            .execute("INSERT INTO pack(site, pack, t, session, n, current) SELECT site, 4, ?1, session, 3, 0 FROM pack LIMIT 1", [base + MINUTE_MS])
            .unwrap();
        h.maintain(base + 3 * DAY_MS);
        let rows = range_rows(&reader(&path).unwrap(), "SELECT n, cycles, spread_lo, spread_hi, i_lo, i_hi FROM pack ORDER BY t");
        assert_eq!(rows, vec![(4, Some(0), (Some(5), Some(25), Some(-30_000), Some(20_000))), (4, Some(78), (None, None, None, None))]);
    }

    #[test]
    fn an_export_carries_the_ranges_and_an_old_one_is_tolerated() {
        let (path, mut h) = temp_db("ranges-export");
        h.set_settings(Settings { enabled: true, keep_full_days: 1, ..Settings::default() }).unwrap();
        h.connected("gw", "can");
        for i in 0..3 {
            h.pack(i * 10_000 + 1, 2, &pack_update(2, -10.0 * i as f64, &[3.30, 3.30 + 0.01 * i as f64], &[]));
        }
        h.maintain(3 * DAY_MS);
        let dir = path.parent().unwrap();
        let out = dir.join("ranges.jsonl");
        export(&reader(&path).unwrap(), "gw", 0, DAY_MS, &[2], true, Format::Jsonl, &out).unwrap();
        // an earlier version's export of a minute row (samples, no ranges), an even older one (no samples either, on the
        // minute) and a single answer
        let old = dir.join("old.jsonl");
        let mut minute = pack_update(2, 1.0, &[3.30, 3.32], &[]);
        minute["telemetry"]["samples"] = json!(6);
        let lines = [json!({ "t": 5 * MINUTE_MS, "pack": minute }), json!({ "t": 6 * MINUTE_MS + 1, "pack": pack_update(2, 1.0, &[3.30, 3.32], &[]) }),
            json!({ "t": 7 * MINUTE_MS, "pack": pack_update(2, 1.0, &[3.30, 3.32], &[]) })];
        std::fs::write(&old, lines.iter().map(|l| format!("{l}\n")).collect::<String>()).unwrap();
        h.clear(None).unwrap();
        h.import(&out, "gw").unwrap();
        h.import(&old, "gw").unwrap();
        let rows = range_rows(&reader(&path).unwrap(), "SELECT t, n, spread_lo, spread_hi, i_lo, i_hi FROM pack ORDER BY t");
        assert_eq!(rows, vec![
            // idle current 120 mA where the value reads 0; the answers of a minute row are kept (`samples`)
            (0, Some(3), (Some(0), Some(20), Some(-20_000), Some(120))),
            (5 * MINUTE_MS, Some(6), (None, None, None, None)),
            (6 * MINUTE_MS + 1, Some(1), (Some(20), Some(20), Some(1000), Some(1000))),
            (7 * MINUTE_MS, Some(1), (None, None, None, None)),
        ]);
    }

    #[test]
    fn an_imported_row_with_a_cell_that_is_no_number_keeps_no_cells() {
        let (path, mut h) = temp_db("cell-positions");
        let dir = path.parent().unwrap();
        let file = dir.join("gap.jsonl");
        let mut gap = pack_update(3, 1.0, &[3.30, 3.31, 3.32], &[]);
        gap["telemetry"]["cell_voltages"] = json!([3.30, null, 3.32]);
        let mut text = gap.clone();
        text["telemetry"]["cell_voltages"] = json!([3.30, "x", 3.32]);
        let lines = [json!({ "t": 1_001, "pack": pack_update(3, 1.0, &[3.30, 3.31, 3.32], &[]) }), json!({ "t": 2_001, "pack": gap }), json!({ "t": 3_001, "pack": text })];
        std::fs::write(&file, lines.iter().map(|l| format!("{l}\n")).collect::<String>()).unwrap();
        assert_eq!(h.import(&file, "gw").unwrap().rows, 3);
        type CellRow = (i64, Option<Vec<u8>>, Option<i64>, Option<i64>);
        let rows: Vec<CellRow> = reader(&path)
            .unwrap()
            .prepare("SELECT t, cells, cell_max, spread_hi FROM pack ORDER BY t")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(rows[0], (1_001, Some(blob_u16(&[3300, 3310, 3320])), Some(3320), Some(20)));
        // never shortened to two cells (cell 3 would read as cell 2): no cells, no extremes and no spread
        assert_eq!(rows[1..], [(2_001, None, None, None), (3_001, None, None, None)]);
    }

    /// t, n, balancing, bal_rows, bal_n
    type BalRow = (i64, i64, Option<i64>, Option<i64>, Option<i64>);

    fn bal_rows(path: &Path, site: &str) -> Vec<BalRow> {
        reader(path)
            .unwrap()
            .prepare("SELECT t, n, balancing, bal_rows, bal_n FROM pack WHERE site = (SELECT id FROM sites WHERE site = ?1) ORDER BY t")
            .unwrap()
            .query_map([site], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }

    #[test]
    fn balancing_bits_are_kept_ored_per_minute_and_go_through_merge_and_export() {
        let (path, mut h) = temp_db("balancing");
        h.set_settings(Settings { enabled: true, keep_full_days: 1, ..Settings::default() }).unwrap();
        h.connected("gw", "can");
        let base = 10 * DAY_MS;
        // one minute: cells 3 and 7, none, no status (NULL), cell 1; then a single answer with none (on its minute after
        // compaction)
        let with = |bits: Option<i64>| {
            let mut u = pack_update(5, 2.0, &[3.30, 3.31], &[]);
            match bits {
                Some(b) => u["status"]["balancing"] = json!(b),
                None => u["status"] = Value::Null,
            }
            u
        };
        for (i, bits) in [Some(0b100_0100), Some(0), None, Some(0b1)].into_iter().enumerate() {
            h.pack(base + i as i64 * 10_000, 5, &with(bits));
        }
        h.pack(base + 2 * MINUTE_MS + 1, 5, &with(Some(0)));
        assert_eq!(bal_rows(&path, "gw")[2], (base + 20_000, 1, None, None, None), "no status: NULL, not 0");
        h.maintain(base + 2 * DAY_MS);
        let compacted = vec![(base, 4, Some(0b100_0101), Some(2), Some(3)), (base + 2 * MINUTE_MS, 1, Some(0), Some(0), Some(1))];
        assert_eq!(bal_rows(&path, "gw"), compacted);
        // compacting again changes nothing
        h.maintain(base + 2 * DAY_MS);
        assert_eq!(bal_rows(&path, "gw"), compacted);
        // a merge into a used key keeps them
        h.connected("inst-b", "can");
        h.pack(base + 3 * MINUTE_MS, 5, &with(Some(0b10)));
        h.merge_site("gw", "inst-b").unwrap();
        let merged = bal_rows(&path, "inst-b");
        assert_eq!(merged[..2], compacted[..]);
        assert_eq!(merged[2], (base + 3 * MINUTE_MS, 1, Some(0b10), Some(1), Some(1)));
        // export and import: the same values, the minute row's counts and its number of answers included
        let out = path.parent().unwrap().join("balancing.jsonl");
        export(&reader(&path).unwrap(), "inst-b", 0, i64::MAX, &[5], true, Format::Jsonl, &out).unwrap();
        h.clear(None).unwrap();
        h.import(&out, "inst-c").unwrap();
        assert_eq!(bal_rows(&path, "inst-c"), merged);
    }

    #[test]
    fn the_reader_crate_knows_this_layout() {
        assert_eq!(openbms_read::schema::HISTORY_MIGRATIONS, MIGRATIONS.len());
        assert_eq!(openbms_read::schema::HISTORY_USER_VERSION, SCHEMA_VERSION);
    }

    /// The reader crate's fixture builder creates what this writer creates, column for column, so its tests read the
    /// real layout.
    #[test]
    fn the_reader_fixture_matches_the_writer() {
        let (path, h) = temp_db("fixture-layout");
        drop(h);
        let fx = std::env::temp_dir().join(format!("openbms-fixture-layout-{}", std::process::id())).join("history.sqlite");
        let _ = std::fs::remove_dir_all(fx.parent().unwrap());
        drop(openbms_read::fixture::history(&fx));
        assert_eq!(crate::migrate::layout_of(&path), crate::migrate::layout_of(&fx));
    }

    #[test]
    fn the_timeline_splits_both_lanes_over_the_span() {
        let dir = std::env::temp_dir().join(format!("openbms-balancer-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut h = crate::history::History::default();
        h.open(&dir.join("history.sqlite")).unwrap();
        h.set_settings(crate::history::Settings { enabled: true, ..Default::default() }).unwrap();
        h.connected("inst", "can");
        // 10 answers 10 s apart: spread 12 mV for the first five (cells 1 and 2 balancing), then 2 mV; the last without status
        for i in 0..10 {
            let top = if i < 5 { 3.312 } else { 3.302 };
            let status = match i {
                0..5 => serde_json::json!({ "alarms": [], "balancing": 0b11 }),
                9 => serde_json::Value::Null,
                _ => serde_json::json!({ "alarms": [], "balancing": 0 }),
            };
            h.pack(1_000_000 + i * 10_000, 2, &serde_json::json!({ "address": 2, "telemetry": { "cell_voltages": [3.300, top], "current": 0.0 }, "status": status }));
        }
        let db = crate::history::reader(&dir.join("history.sqlite")).unwrap();
        let devices = crate::balancer::Devices::parse(&serde_json::json!({
            "defs": [{ "id": "a", "name": "Balancer A", "kind": "active-balancer", "profile": null, "revs": [{ "from": 0, "trigger_mv": 10, "when": "always" }] }],
            "assign": { "2": [{ "from": 1_020_000, "device": "a" }] },
        }));
        let tl = crate::balancer::timeline(&db, "inst", 2, 1_000_000, 1_100_000, &devices, 10).unwrap();
        // before the assignment at 1 020 000 nothing is computed; the last row covers one poll period
        assert_eq!((tl.total.unassigned, tl.total.active, tl.total.inactive, tl.total.unknown), (20_000, 30_000, 50_000, 0));
        assert_eq!((tl.total.bal, tl.total.idle, tl.total.no_status, tl.total.cells), (50_000, 40_000, 10_000, 2));
        assert_eq!(tl.slices.len(), 10);
        assert_eq!((tl.slices[0].unassigned, tl.slices[2].active, tl.slices[5].inactive), (10_000, 10_000, 10_000));
        assert_eq!(tl.devices, vec!["Balancer A".to_string()]);
        assert_eq!((tl.first_assigned, tl.measured), (Some(1_020_000), false));
        assert_eq!(tl.slices.iter().map(|s| s.active + s.inactive + s.unassigned).sum::<i64>(), 100_000);
    }

    /// The layout after step 4 (as released), for files from before step 5.
    const SCHEMA_V4: &str = "
    CREATE TABLE meta(key TEXT PRIMARY KEY, value TEXT NOT NULL);
    CREATE TABLE sessions(id INTEGER PRIMARY KEY, site TEXT NOT NULL, bus TEXT NOT NULL, source TEXT NOT NULL, first INTEGER, last INTEGER);
    CREATE TABLE site_packs(site TEXT NOT NULL, pack INTEGER NOT NULL, PRIMARY KEY(site, pack)) WITHOUT ROWID;
    CREATE TABLE sites(id INTEGER PRIMARY KEY, site TEXT NOT NULL UNIQUE);
    CREATE TABLE pack(site INTEGER NOT NULL, pack INTEGER NOT NULL, t INTEGER NOT NULL, session INTEGER NOT NULL, n INTEGER NOT NULL,
      current INTEGER, soc INTEGER, voltage INTEGER, remaining INTEGER, cycles INTEGER,
      cell_max INTEGER, cell_min INTEGER, temp_max INTEGER, temp_min INTEGER, ambient INTEGER, mosfet INTEGER,
      cells BLOB, temps BLOB, spread_lo INTEGER, spread_hi INTEGER, i_lo INTEGER, i_hi INTEGER,
      balancing INTEGER, bal_rows INTEGER, bal_n INTEGER, PRIMARY KEY(site, pack, t)) WITHOUT ROWID;
    CREATE INDEX pack_t ON pack(t);
    CREATE TABLE system(site INTEGER NOT NULL, t INTEGER NOT NULL, session INTEGER NOT NULL, n INTEGER NOT NULL,
      current INTEGER, soc INTEGER, voltage INTEGER, ccl INTEGER, dcl INTEGER, cvl INTEGER,
      cell_max INTEGER, cell_min INTEGER, PRIMARY KEY(site, t)) WITHOUT ROWID;
    CREATE INDEX system_t ON system(t);
    CREATE TABLE events(id INTEGER PRIMARY KEY, session INTEGER NOT NULL, pack INTEGER NOT NULL, key TEXT NOT NULL,
      severity TEXT NOT NULL, start INTEGER NOT NULL, end INTEGER);
    CREATE INDEX events_start ON events(start);
    PRAGMA user_version = 1;
    INSERT INTO meta(key, value) VALUES('migration', '4');
    ";

    /// A file after step 4 with recent rows (not compacted on open): two pack rows, one master row.
    fn v4_db(name: &str) -> (PathBuf, i64) {
        let dir = std::env::temp_dir().join(format!("openbms-history-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("history.sqlite");
        let db = Connection::open(&path).unwrap();
        db.execute_batch(SCHEMA_V4).unwrap();
        db.pragma_update(None, "journal_mode", "WAL").unwrap();
        let b = now_ms() / MINUTE_MS * MINUTE_MS - 3_600_000;
        db.execute_batch(&format!(
            "INSERT INTO sites VALUES(1, 'inst-a');
             INSERT INTO sessions VALUES(1, 'inst-a', 'can', 'live', {b}, {b} + 20000);
             INSERT INTO site_packs VALUES('inst-a', 3);
             INSERT INTO pack(site, pack, t, session, n, current, soc) VALUES(1, 3, {b} + 1000, 1, 1, 1000, 500), (1, 3, {b} + 20000, 1, 1, 2000, 501);
             INSERT INTO system(site, t, session, n, current, dcl) VALUES(1, {b} + 1500, 1, 1, 3000, 90000);"
        ))
        .unwrap();
        (path, b)
    }

    const PACK_NEW: [&str; 17] = ["res", "sw_n", "sw_dis", "sw_chg", "sw_lim", "sw_heat", "st_n", "st_dis", "st_chg", "st_standby", "st_off", "port_sum", "port_n", "full_last", "soh_last", "e_chg_last", "e_dis_last"];
    const SYSTEM_NEW: [&str; 7] = ["res", "dvl_sum", "dvl_n", "sf_n", "sf_chg_ok", "sf_dis_ok", "sf_fault"];

    /// The step 5 columns of every pack row (by time), in `PACK_NEW` order.
    fn state_rows(path: &Path, site: &str) -> Vec<(i64, Vec<Option<i64>>)> {
        reader(path)
            .unwrap()
            .prepare(&format!("SELECT t, {} FROM pack WHERE site = (SELECT id FROM sites WHERE site = ?1) ORDER BY t", PACK_NEW.join(", ")))
            .unwrap()
            .query_map([site], |r| Ok((r.get(0)?, (1..=PACK_NEW.len()).map(|i| r.get(i)).collect::<rusqlite::Result<Vec<Option<i64>>>>()?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }

    /// The step 5 columns of every system row (by time), in `SYSTEM_NEW` order.
    fn system_state_rows(path: &Path, site: &str) -> Vec<(i64, Vec<Option<i64>>)> {
        reader(path)
            .unwrap()
            .prepare(&format!("SELECT t, {} FROM system WHERE site = (SELECT id FROM sites WHERE site = ?1) ORDER BY t", SYSTEM_NEW.join(", ")))
            .unwrap()
            .query_map([site], |r| Ok((r.get(0)?, (1..=SYSTEM_NEW.len()).map(|i| r.get(i)).collect::<rusqlite::Result<Vec<Option<i64>>>>()?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }

    /// A pack answer with switches, operating state and the telemetry's port voltage, full capacity, SOH and energy.
    fn state_update(switches: Option<u8>, state: u8, port: f64, full: f64, soh: f64, energy: Option<(f64, f64)>) -> Value {
        let mut u = pack_update(6, -5.0, &[3.30, 3.31], &[]);
        match switches {
            Some(s) => {
                u["status"]["switch_state"] = json!(s);
                u["status"]["system_status"] = json!(state);
            }
            None => u["status"] = Value::Null,
        }
        let tm = &mut u["telemetry"];
        tm["port_voltage"] = json!(port);
        tm["full_capacity_ah"] = json!(full);
        tm["soh"] = json!(soh);
        tm["energy_charged_kwh"] = json!(energy.map(|e| e.0));
        tm["energy_discharged_kwh"] = json!(energy.map(|e| e.1));
        u
    }

    fn system_state(dvl: Option<f64>, flags: Option<(bool, bool, bool)>) -> Value {
        let mut u = system_update(-5.0);
        if let Some(d) = dvl {
            u["values"]["discharge_voltage_limit"] = json!(d);
        }
        if let Some((c, d, f)) = flags {
            u["values"]["charge_allowed"] = json!(c);
            u["values"]["discharge_allowed"] = json!(d);
            u["values"]["pack_communication_fault"] = json!(f);
        }
        u
    }

    /// Compaction sums the counts (an old row's unknown ones count neither way), weights the port voltage and DVL by
    /// their counts, keeps the last valid value by time (not a mean), marks the row a minute row and gives the same again
    /// when a late answer joins an already compacted minute; a merge into a used key and an export/import keep it all.
    #[test]
    fn compaction_sums_the_state_counts_and_keeps_the_last_values() {
        let (path, mut h) = temp_db("state-compaction");
        h.set_settings(Settings { enabled: true, keep_full_days: 1, ..Settings::default() }).unwrap();
        h.connected("gw", "can");
        let base = 10 * DAY_MS;
        // one minute: discharge+charge on / charging; charge only / standby; no status; charge+heater / charging
        h.pack(base + 1_000, 6, &state_update(Some(0b0011), 0x02, 53.00, 280.0, 99.0, Some((10.0, 9.0))));
        h.pack(base + 11_000, 6, &state_update(Some(0b0010), 0x10, 53.10, 279.0, 98.5, Some((10.5, 9.0))));
        h.pack(base + 21_000, 6, &state_update(None, 0, 53.40, 278.0, 98.0, None));
        h.pack(base + 31_000, 6, &state_update(Some(0b1010), 0x02, 53.20, 0.0, 98.0, None));
        // a row of an earlier version in the same minute: none of its state is known
        Connection::open(&path).unwrap().execute("INSERT INTO pack(site, pack, t, session, n, current) SELECT site, 6, ?1, session, 1, 0 FROM pack LIMIT 1", [base + 41_000]).unwrap();
        h.system(base + 2_000, &system_state(Some(44.8), Some((true, true, false))));
        h.system(base + 12_000, &system_state(Some(45.0), Some((false, true, true))));
        h.system(base + 22_000, &system_state(None, None));
        h.maintain(base + 3 * DAY_MS);
        // port: (5300 + 5310 + 5340 + 5320) / 4; full: the last answer's 0 Ah is a value, the energies the last non-null
        let want = vec![(base, vec![Some(1), Some(3), Some(1), Some(3), Some(0), Some(1), Some(3), Some(0), Some(2), Some(1), Some(0), Some(21270), Some(4), Some(0), Some(980), Some(105), Some(90)])];
        assert_eq!(state_rows(&path, "gw"), want);
        let sys = vec![(base, vec![Some(1), Some(8980), Some(2), Some(2), Some(1), Some(2), Some(1)])];
        assert_eq!(system_state_rows(&path, "gw"), sys);
        // compacting again changes nothing; a late answer of that minute joins the counts and the weighted mean
        h.maintain(base + 3 * DAY_MS);
        assert_eq!(state_rows(&path, "gw"), want);
        // a lone answer compacted on its own stays one answer (its time on the minute), as the readers took it before
        h.pack(base + 9 * MINUTE_MS + 1, 7, &state_update(Some(0), 0x10, 53.0, 280.0, 99.0, None));
        h.maintain(base + 3 * DAY_MS);
        let lone = state_rows(&path, "gw").into_iter().find(|r| r.0 == base + 9 * MINUTE_MS).unwrap();
        assert_eq!(lone.1[..2], [Some(0), Some(1)]);
        Connection::open(&path).unwrap().execute("DELETE FROM pack WHERE pack = 7", []).unwrap();
        h.pack(base + 59_000, 6, &state_update(Some(0b0001), 0x01, 54.00, 281.0, 97.0, Some((11.0, 9.5))));
        h.maintain(base + 3 * DAY_MS);
        let late = vec![(base, vec![Some(1), Some(4), Some(2), Some(3), Some(0), Some(1), Some(4), Some(1), Some(2), Some(1), Some(0), Some(26670), Some(5), Some(28100), Some(970), Some(110), Some(95)])];
        assert_eq!(state_rows(&path, "gw"), late);
        // a merge into a used key keeps them
        h.connected("inst-b", "can");
        h.pack(base + 3 * MINUTE_MS + 1, 6, &state_update(Some(0), 0x20, 52.0, 280.0, 99.0, None));
        h.merge_site("gw", "inst-b").unwrap();
        let merged = state_rows(&path, "inst-b");
        assert_eq!(merged[0], late[0]);
        assert_eq!(merged[1].1[10], Some(1), "off");
        assert_eq!(system_state_rows(&path, "inst-b"), sys);
        // export and import: the same rows
        let out = path.parent().unwrap().join("state-compacted.jsonl");
        export(&reader(&path).unwrap(), "inst-b", 0, i64::MAX, &[6], true, Format::Jsonl, &out).unwrap();
        h.import(&out, "inst-c").unwrap();
        assert_eq!(state_rows(&path, "inst-c"), merged);
        assert_eq!(system_state_rows(&path, "inst-c"), sys);
    }

    /// Rows keep which of them were recorded in one session: an export names each row's session and the import gives
    /// each its own; rows without (an older export) and a minute of two sessions are of no single recording (negative),
    /// so nothing takes them for one moment of the bank (review C5, F).
    #[test]
    fn sessions_stay_apart_through_export_import_and_compaction() {
        let (path, mut h) = temp_db("sessions");
        h.set_settings(Settings { enabled: true, keep_full_days: 1, ..Settings::default() }).unwrap();
        let base = 10 * DAY_MS;
        h.connected("gw", "can");
        h.pack(base + 1_000, 1, &pack_update(1, 1.0, &[3.3], &[]));
        h.pack(base + 2 * MINUTE_MS + 1_000, 2, &pack_update(2, 1.0, &[3.3], &[]));
        // a reconnect within the minute: pack 2 answers in both sessions
        h.connected("gw", "pack");
        h.pack(base + 2 * MINUTE_MS + 30_000, 2, &pack_update(2, 1.0, &[3.3], &[]));
        h.pack(base + 5 * MINUTE_MS + 1_000, 1, &pack_update(1, 1.0, &[3.3], &[]));
        let sessions = |site: &str| -> Vec<(u8, i64, i64)> {
            reader(&path)
                .unwrap()
                .prepare("SELECT pack, t, session FROM pack WHERE site = (SELECT id FROM sites WHERE site = ?1) ORDER BY t")
                .unwrap()
                .query_map([site], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap()
        };
        let live = sessions("gw");
        assert_ne!(live[0].2, live[3].2);
        let out = path.parent().unwrap().join("sessions.jsonl");
        export(&reader(&path).unwrap(), "gw", 0, i64::MAX, &[1, 2], true, Format::Jsonl, &out).unwrap();
        h.import(&out, "inst-copy").unwrap();
        let copy = sessions("inst-copy");
        let same = |a: &[(u8, i64, i64)]| (a[0].2 == a[1].2, a[1].2 == a[2].2, a[0].2 == a[3].2);
        assert_eq!(same(&copy), same(&live), "the same sessions apart as in the source");
        assert!(copy.iter().all(|r| r.2 != 0));
        // the minute of the reconnect compacted: no known session
        h.maintain(base + 3 * DAY_MS);
        let compacted = sessions("gw");
        assert!(compacted.iter().find(|r| r.0 == 2).is_some_and(|r| r.2 < 0), "no single recording");
        assert!(compacted.iter().filter(|r| r.0 == 1).all(|r| r.2 > 0));
        // an older export names no session
        let old = path.parent().unwrap().join("old-sessions.jsonl");
        std::fs::write(&old, format!("{}\n", json!({ "t": 7_001, "pack": pack_update(3, 1.0, &[3.3], &[]) }))).unwrap();
        h.import(&old, "inst-old").unwrap();
        assert!(sessions("inst-old").iter().all(|r| r.2 < 0));
    }

    /// An event goes through JSONL and the installation ZIP's events file with its session and that session's recorded
    /// span: an alarm open at the end keeps the duration its recording had, and another session never extends it
    /// (review E).
    #[test]
    fn events_keep_their_session_and_its_span_through_both_formats() {
        let (path, mut h) = temp_db("event-sessions");
        h.set_settings(Settings { enabled: true, ..Settings::default() }).unwrap();
        h.connected("gw", "can");
        for k in 0..8i64 {
            h.pack(k * 10_000, 1, &pack_update(1, 1.0, &[3.3], &[]));
        }
        h.connected("gw", "pack");
        h.pack(1_000_000, 1, &pack_update(1, 1.0, &[3.3], &[]));
        let db = Connection::open(&path).unwrap();
        let first: i64 = db.query_row("SELECT MIN(id) FROM sessions", [], |r| r.get(0)).unwrap();
        db.execute("INSERT INTO events(session, pack, key, severity, start, end) VALUES(?1, 1, 'alarm.ev1.b0', 'warning', 10000, NULL)", [first]).unwrap();
        let dir = path.parent().unwrap();
        let (jsonl, ev) = (dir.join("ev.jsonl"), dir.join("ev-events.jsonl"));
        export(&reader(&path).unwrap(), "gw", 0, i64::MAX, &[1], true, Format::Jsonl, &jsonl).unwrap();
        export_events(&reader(&path).unwrap(), "gw", &ev).unwrap();
        let span_of_alarm = |site: &str| -> (i64, i64, i64) {
            reader(&path)
                .unwrap()
                .query_row(
                    "SELECT s.last, (SELECT COUNT(*) FROM pack p WHERE p.session = s.id), (SELECT COUNT(*) FROM events x WHERE x.session = s.id) FROM events e JOIN sessions s ON s.id = e.session WHERE s.site = ?1",
                    [site],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .unwrap()
        };
        assert_eq!(span_of_alarm("gw"), (70_000, 8, 1));
        h.import(&jsonl, "inst-jsonl").unwrap();
        assert_eq!(span_of_alarm("inst-jsonl"), (70_000, 8, 1), "the alarm in the session of its readings, its span as recorded");
        h.import_bundle(Some(&jsonl), Some(&ev), "inst-zip", "exp-ev").unwrap();
        assert_eq!(span_of_alarm("inst-zip"), (70_000, 8, 1));
    }

    /// Rows of an older export (no session named) are no recording of their own, but each file stays apart: two files
    /// are never one continuous recording, nor two minutes compacted across reconnects (review F).
    #[test]
    fn each_older_export_and_each_mixed_minute_stays_apart() {
        let (path, mut h) = temp_db("legacy-apart");
        let dir = path.parent().unwrap();
        for (name, ts) in [("old-1.jsonl", [0i64, 10_000]), ("old-2.jsonl", [20_000, 30_000])] {
            let f = dir.join(name);
            std::fs::write(&f, ts.iter().map(|t| format!("{}\n", json!({ "t": t, "pack": pack_update(1, 36.0, &[3.3], &[]) }))).collect::<String>()).unwrap();
            h.import(&f, "inst-a").unwrap();
        }
        let sessions: Vec<i64> = reader(&path).unwrap().prepare("SELECT session FROM pack ORDER BY t").unwrap().query_map([], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap();
        assert!(sessions.iter().all(|s| *s < 0), "no recording of its own: {sessions:?}");
        assert_eq!((sessions[0] == sessions[1], sessions[2] == sessions[3], sessions[1] == sessions[2]), (true, true, false), "each file apart");
        // two minutes compacted across reconnects: neither one recording nor the same as the other
        h.set_settings(Settings { enabled: true, keep_full_days: 1, ..Settings::default() }).unwrap();
        let base = 10 * DAY_MS;
        for m in 0..2i64 {
            h.connected("gw", "can");
            h.pack(base + m * MINUTE_MS + 1_000, 2, &pack_update(2, 1.0, &[3.3], &[]));
            h.connected("gw", "pack");
            h.pack(base + m * MINUTE_MS + 30_000, 2, &pack_update(2, 1.0, &[3.3], &[]));
        }
        h.maintain(base + 3 * DAY_MS);
        let mixed: Vec<i64> = reader(&path).unwrap().prepare("SELECT session FROM pack WHERE pack = 2 ORDER BY t").unwrap().query_map([], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap();
        assert!(mixed.iter().all(|s| *s < 0) && mixed[0] != mixed[1] && !sessions.contains(&mixed[0]), "{mixed:?}");
    }

    /// An import keeps its sessions' spans as it writes: the work does not grow with the rest of the recording (review H).
    #[test]
    fn an_import_does_not_scan_the_whole_recording_per_session() {
        let steps = |rows: i64| -> u64 {
            let (path, mut h) = temp_db(&format!("import-scan-{rows}"));
            {
                let db = Connection::open(&path).unwrap();
                let tx = db.unchecked_transaction().unwrap();
                tx.execute("INSERT INTO sites(id, site) VALUES(9, 'other')", []).unwrap();
                for t in 0..rows {
                    tx.execute("INSERT INTO events(session, pack, start, key, severity) VALUES(77, 1, ?1, 'cell_high', 'alarm')", [t]).unwrap();
                    tx.execute("INSERT INTO pack(site, pack, t, session, n) VALUES(9, 1, ?1, 77, 1)", [t]).unwrap();
                }
                tx.commit().unwrap();
            }
            let f = path.parent().unwrap().join("scan.jsonl");
            let lines: String = (0..20i64).map(|k| format!("{}\n", json!({ "t": 5_000_000 + k, "session": k, "pack": pack_update(1, 1.0, &[3.3], &[]) }))).collect();
            std::fs::write(&f, lines).unwrap();
            let counter = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
            let c2 = counter.clone();
            h.db.as_ref().unwrap().progress_handler(100, Some(move || { c2.fetch_add(1, std::sync::atomic::Ordering::Relaxed); false })).unwrap();
            h.import(&f, "inst-a").unwrap();
            counter.load(std::sync::atomic::Ordering::Relaxed)
        };
        let (small, big) = (steps(10), steps(50_000));
        assert!(big < small * 3 + 50, "{small} vs {big}");
    }

    #[test]
    fn status_only_event_horizon() {
        let (path, mut h) = temp_db("status-horizon");
        let file = path.parent().unwrap().join("event.jsonl");
        let ev = json!({"session":1,"pack":3,"key":"cell_high","severity":"alarm","start":10000,"session_first":null,"session_last":70000});
        std::fs::write(&file, json!({"t":10000,"event":ev}).to_string()).unwrap();
        h.import(&file, "a").unwrap();
        std::fs::write(&file, ev.to_string()).unwrap();
        h.import_bundle(None, Some(&file), "b", "status").unwrap();
        let db = reader(&path).unwrap();
        assert_eq!(db.query_row("SELECT COUNT(*) FROM sessions WHERE first=10000 AND last=70000", [], |r| r.get::<_, i64>(0)).unwrap(), 2);
    }

    #[test]
    fn duplicate_event_extends_its_owner_only() {
        let (path, mut h) = temp_db("duplicate-horizon");
        let file = path.parent().unwrap().join("events.jsonl");
        for (last, end) in [(30000, None), (30000, None), (70000, None), (80000, Some(80000))] {
            let ev = json!({"session":1,"pack":3,"key":"cell_high","severity":"alarm","start":10000,"end":end,"session_first":10000,"session_last":last});
            let bad = json!({"t":10000,"event":{"session":2,"pack":3}});
            std::fs::write(&file, format!("{}\n{bad}\n",json!({"t":10000,"event":ev}))).unwrap();
            h.import(&file, "a").unwrap();
            let db = reader(&path).unwrap();
            let result: (i64, i64) = db.query_row("SELECT (SELECT COUNT(*) FROM sessions),s.last FROM events e JOIN sessions s ON s.id=e.session", [], |r| Ok((r.get(0)?,r.get(1)?))).unwrap();
            assert_eq!(result, (1, last));
        }
    }

    #[test]
    fn legacy_values_and_events_share_a_transfer_key() {
        let (path, mut h) = temp_db("legacy-key");
        let file = path.parent().unwrap().join("old.jsonl");
        let row = json!({"t":10000,"pack":pack_update(1, 1.0, &[3.3], &["cell_high"])});
        std::fs::write(&file, row.to_string()).unwrap();
        h.import(&file, "a").unwrap();
        let out = path.parent().unwrap().join("new.jsonl");
        let db = reader(&path).unwrap();
        export(&db, "a", 0, i64::MAX, &[1], true, Format::Jsonl, &out).unwrap();
        h.import(&out, "b").unwrap();
        let stats: (i64, bool) = db.query_row("SELECT (SELECT COUNT(*) FROM sessions WHERE site='b'),p.session=-e.session FROM pack p JOIN sites s ON p.site=s.id JOIN sessions x ON x.site=s.site JOIN events e ON e.session=x.id WHERE s.site='b'", [], |r| Ok((r.get(0)?,r.get(1)?))).unwrap();
        assert_eq!(stats, (1,true));
    }

    /// Reaggregation never moves a last value backwards (each keeps its own time, also through an export) and keeps the
    /// port voltage and DVL as exact sums, so two passes give what one gives (review C11).
    #[test]
    fn recompaction_keeps_the_last_values_times_and_exact_sums() {
        let (path, mut h) = temp_db("last-times");
        h.set_settings(Settings { enabled: true, keep_full_days: 1, ..Settings::default() }).unwrap();
        h.connected("gw", "can");
        let base = 10 * DAY_MS;
        h.pack(base + 10_000, 6, &state_update(Some(0), 0x10, 53.00, 280.0, 99.0, Some((10.0, 9.0))));
        h.pack(base + 50_000, 6, &state_update(Some(0), 0x10, 53.01, 281.0, 98.0, Some((11.0, 9.5))));
        h.system(base + 10_000, &system_state(Some(53.00), None));
        h.system(base + 50_000, &system_state(Some(53.01), None));
        h.maintain(base + 3 * DAY_MS);
        // an answer from between them arrives late (an import of another copy): it must not win
        h.pack(base + 20_000, 6, &state_update(Some(0), 0x10, 53.00, 279.0, 97.0, Some((10.5, 9.2))));
        h.system(base + 20_000, &system_state(Some(53.00), None));
        h.maintain(base + 3 * DAY_MS);
        let db = reader(&path).unwrap();
        let p: (i64, i64, i64, i64, i64, i64, i64) = db
            .query_row("SELECT port_sum, port_n, full_last, full_t, soh_last, e_chg_last, e_chg_t FROM pack WHERE pack = 6", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)))
            .unwrap();
        assert_eq!(p, (15_901, 3, 28_100, base + 50_000, 980, 110, base + 50_000));
        let y: (i64, i64) = db.query_row("SELECT dvl_sum, dvl_n FROM system", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        assert_eq!(y, (15_901, 3));
        // through an export and back the same
        let out = path.parent().unwrap().join("last-times.jsonl");
        export(&db, "gw", 0, i64::MAX, &[6], true, Format::Jsonl, &out).unwrap();
        h.import(&out, "inst-copy").unwrap();
        assert_eq!(state_rows(&path, "inst-copy"), state_rows(&path, "gw"));
        assert_eq!(system_state_rows(&path, "inst-copy"), system_state_rows(&path, "gw"));
    }

    /// A compacted minute goes through an export and back as it was: the master's sample count (it weighs the row in
    /// a later compaction) and the minute's coldest and warmest sensor, not those of its averaged sensors (review C7,
    /// C12).
    #[test]
    fn an_export_keeps_the_masters_samples_and_the_temperature_extremes() {
        let (path, mut h) = temp_db("extremes-export");
        h.set_settings(Settings { enabled: true, keep_full_days: 1, ..Settings::default() }).unwrap();
        h.connected("gw", "can");
        let base = 10 * DAY_MS;
        for (i, temp) in [-2.0, 22.0].into_iter().enumerate() {
            let mut u = pack_update(2, 1.0, &[3.30, 3.31], &[]);
            u["telemetry"]["cell_temperatures"] = json!([temp]);
            h.pack(base + i as i64 * 10_000, 2, &u);
        }
        for i in 0..3 {
            h.system(base + 1_000 + i * 10_000, &system_update(3.0 * i as f64));
        }
        h.maintain(base + 3 * DAY_MS);
        let row = |path: &Path, site: &str| -> (i64, Option<i64>, Option<i64>, i64, Option<i64>) {
            reader(path)
                .unwrap()
                .query_row(
                    "SELECT p.n, p.temp_min, p.temp_max, y.n, y.current FROM pack p JOIN system y ON y.site = p.site WHERE p.site = (SELECT id FROM sites WHERE site = ?1)",
                    [site],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
                )
                .unwrap()
        };
        let before = row(&path, "gw");
        assert_eq!(before, (2, Some(-20), Some(220), 3, Some(3000)));
        let out = path.parent().unwrap().join("extremes.jsonl");
        export(&reader(&path).unwrap(), "gw", 0, i64::MAX, &[2], true, Format::Jsonl, &out).unwrap();
        h.import(&out, "inst-copy").unwrap();
        assert_eq!(row(&path, "inst-copy"), before);
        // one more answer of that minute: the imported row weighs three samples
        h.connected("inst-copy", "can");
        h.system(base + 50_000, &system_update(7.0));
        h.maintain(base + 3 * DAY_MS);
        let r = row(&path, "inst-copy");
        assert_eq!((r.3, r.4), (4, Some(4000)));
    }

    /// Both ingestion paths write the step 5 columns: a live answer is one raw row with its switches, states and values
    /// (no status: counts 0, bits NULL); an imported minute row of an older export (one sample on the minute) is a
    /// minute row whose counts are unknown; the master's flags and DVL likewise, an exported row's counts kept.
    #[test]
    fn the_writers_fill_the_state_columns() {
        let (path, mut h) = temp_db("state-writers");
        h.set_settings(Settings { enabled: true, ..Settings::default() }).unwrap();
        h.connected("gw", "can");
        h.pack(1_001, 6, &state_update(Some(0b0101), 0x11, 53.217, 280.5, 99.5, Some((1234.5, 1200.0))));
        h.pack(2_001, 6, &state_update(None, 0, 53.2, 280.0, 99.0, None));
        h.system(1_500, &system_state(Some(44.8), Some((true, false, true))));
        h.system(2_500, &system_state(None, None));
        assert_eq!(state_rows(&path, "gw"), vec![
            (1_001, vec![Some(0), Some(1), Some(1), Some(0), Some(1), Some(0), Some(1), Some(1), Some(0), Some(1), Some(0), Some(5322), Some(1), Some(28050), Some(995), Some(12345), Some(12000)]),
            (2_001, vec![Some(0), Some(0), None, None, None, None, Some(0), None, None, None, None, Some(5320), Some(1), Some(28000), Some(990), None, None]),
        ]);
        assert_eq!(system_state_rows(&path, "gw"), vec![
            (1_500, vec![Some(0), Some(4480), Some(1), Some(1), Some(1), Some(0), Some(1)]),
            (2_500, vec![Some(0), None, Some(0), Some(0), None, None, None]),
        ]);
        // an older export: a minute row with one sample on the minute, a raw row; no counts in either
        let dir = path.parent().unwrap();
        let old = dir.join("old-state.jsonl");
        let mut minute = pack_update(6, 1.0, &[3.30, 3.32], &[]);
        minute["status"] = Value::Null;
        let mut raw = minute.clone();
        raw["telemetry"]["samples"] = json!(1);
        let lines = [json!({ "t": 5 * MINUTE_MS, "pack": minute }), json!({ "t": 6 * MINUTE_MS + 1, "pack": raw }), json!({ "t": 7 * MINUTE_MS, "system": system_update(2.0) })];
        std::fs::write(&old, lines.iter().map(|l| format!("{l}\n")).collect::<String>()).unwrap();
        h.import(&old, "inst-old").unwrap();
        // nothing of step 5 is known of an older export's rows, their resolution neither: the readers' contents rule
        // decides, as for the source's own rows from before the update (review M1 / C10)
        let unknown = vec![None; PACK_NEW.len()];
        assert_eq!(state_rows(&path, "inst-old"), vec![(5 * MINUTE_MS, unknown.clone()), (6 * MINUTE_MS + 1, unknown)]);
        assert_eq!(system_state_rows(&path, "inst-old"), vec![(7 * MINUTE_MS, vec![None; SYSTEM_NEW.len()])]);
        // the export just before step 5: a single answer on the full minute (one sample, equal ranges) stays raw
        let mut single = pack_update(6, 1.0, &[3.30, 3.32], &[]);
        single["status"] = Value::Null;
        for (k, v) in [("samples", json!(1)), ("spread_lo_mv", json!(20)), ("spread_hi_mv", json!(20)), ("current_lo", json!(1.0)), ("current_hi", json!(1.0)), ("balancing_n", json!(1))] {
            single["telemetry"][k] = v;
        }
        let one = dir.join("old-single.jsonl");
        std::fs::write(&one, format!("{}
", json!({ "t": 8 * MINUTE_MS, "pack": single }))).unwrap();
        h.import(&one, "inst-one").unwrap();
        let raw: bool = reader(&path).unwrap().query_row(&format!("SELECT {} FROM pack WHERE site = (SELECT id FROM sites WHERE site = 'inst-one')", openbms_read::query::cell_analysis::RAW_SQL), [], |r| r.get(0)).unwrap();
        assert!(raw, "one answer by its contents");
        // an export carries the counts and the import keeps them as they are
        let out = dir.join("state.jsonl");
        export(&reader(&path).unwrap(), "gw", 0, 10_000, &[6], true, Format::Jsonl, &out).unwrap();
        h.import(&out, "inst-copy").unwrap();
        assert_eq!(state_rows(&path, "inst-copy"), state_rows(&path, "gw"));
        assert_eq!(system_state_rows(&path, "inst-copy"), system_state_rows(&path, "gw"));
    }

    /// Step 5 adds the state columns to `pack` and `system` (the fresh layout has the same), keeps every row with the new
    /// columns NULL, copies the file first, counts in `meta.migration` with `user_version` 1, runs once and is safe to
    /// repeat.
    #[test]
    fn step_5_adds_the_state_columns_and_keeps_every_row() {
        let (path, b) = v4_db("step5");
        let mut h = History::default();
        h.open(&path).unwrap();
        let (fresh, hf) = temp_db("step5-fresh");
        drop(hf);
        assert_eq!(crate::migrate::layout_of(&path), crate::migrate::layout_of(&fresh));
        assert_eq!(crate::migrate::backups(&path), vec!["history.sqlite.bak-5".to_string()]);
        let db = reader(&path).unwrap();
        let rows: Vec<(i64, i64, Option<i64>, Option<i64>)> =
            db.prepare("SELECT t, current, res, sw_n FROM pack ORDER BY t").unwrap().query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).unwrap().collect::<Result<_, _>>().unwrap();
        assert_eq!(rows, vec![(b + 1000, 1000, None, None), (b + 20000, 2000, None, None)]);
        let sys: (i64, Option<i64>, Option<i64>) = db.query_row("SELECT dcl, res, sf_n FROM system", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap();
        assert_eq!(sys, (90000, None, None));
        let done: String = db.query_row("SELECT value FROM meta WHERE key = 'migration'", [], |r| r.get(0)).unwrap();
        let version: i32 = db.pragma_query_value(None, "user_version", |r| r.get(0)).unwrap();
        assert_eq!((done, version), ("5".to_string(), 1));
        // the copy is the file as it was
        let bak = Connection::open(path.with_file_name("history.sqlite.bak-5")).unwrap();
        assert!(bak.prepare("SELECT res FROM pack").is_err());
        // a second open at version 5: nothing to do, no copy; the step itself repeated changes nothing
        drop(h);
        let mut h = History::default();
        h.open(&path).unwrap();
        assert_eq!(crate::migrate::backups(&path).len(), 1);
        let c = Connection::open(&path).unwrap();
        MIGRATIONS[4](&c).unwrap();
        assert_eq!(crate::migrate::layout_of(&path), crate::migrate::layout_of(&fresh));
        for col in PACK_NEW {
            assert!(c.prepare(&format!("SELECT {col} FROM pack")).is_ok(), "{col}");
        }
        for col in SYSTEM_NEW {
            assert!(c.prepare(&format!("SELECT {col} FROM system")).is_ok(), "{col}");
        }
    }

    /// A step 5 that fails half-way leaves the file as it was (one transaction) and is tried again on the next open.
    #[test]
    fn a_failing_step_5_changes_nothing() {
        let (path, _) = v4_db("step5-fail");
        // `system` taken by a view: its columns cannot be added after the pack columns were
        Connection::open(&path).unwrap().execute_batch("ALTER TABLE system RENAME TO system_kept; CREATE VIEW system AS SELECT * FROM system_kept;").unwrap();
        assert!(History::prepare(&path).is_err());
        let c = Connection::open(&path).unwrap();
        assert!(c.prepare("SELECT res FROM pack").is_err(), "rolled back");
        let done: String = c.query_row("SELECT value FROM meta WHERE key = 'migration'", [], |r| r.get(0)).unwrap();
        assert_eq!(done, "4");
        assert_eq!(c.query_row("SELECT COUNT(*) FROM pack", [], |r| r.get::<_, i64>(0)).unwrap(), 2);
        // repaired, the next open runs it
        c.execute_batch("DROP VIEW system; ALTER TABLE system_kept RENAME TO system;").unwrap();
        drop(c);
        assert!(History::prepare(&path).is_ok());
    }

    #[test]
    fn a_fresh_file_needs_no_migration() {
        let (path, mut h) = temp_db("fresh");
        assert!(crate::migrate::backups(&path).is_empty());
        let done: String = reader(&path).unwrap().query_row("SELECT value FROM meta WHERE key = 'migration'", [], |r| r.get(0)).unwrap();
        assert_eq!(done, MIGRATIONS.len().to_string());
        h.set_settings(Settings { enabled: true, ..Settings::default() }).unwrap();
        h.connected("gw", "pack");
        h.pack(1000, 1, &pack_update(1, 2.0, &[3.3], &[]));
        drop(h);
        let mut h = History::default();
        h.open(&path).unwrap();
        assert!(crate::migrate::backups(&path).is_empty());
        assert_eq!(pack_rows(&path), vec![("gw".into(), 1, 1, 2000)]);
    }

    #[test]
    fn a_site_gets_a_new_key_only_if_it_is_unused() {
        let (path, mut h) = temp_db("rename");
        h.set_settings(Settings { enabled: true, ..Settings::default() }).unwrap();
        for site in ["gw-a", "gw-b"] {
            h.connected(site, "pack");
            h.pack(1000, 1, &pack_update(1, 2.0, &[3.3], &[]));
            old_snapshot(&path, site, 1, 1000, "written", "01");
        }
        assert_eq!(h.rename_site("gw-a", "gw-b"), Err("site-taken".to_string()));
        h.rename_site("gw-a", "inst-1").unwrap();
        // the connection's site follows: its next rows go to the new key
        h.connected("gw-b", "pack");
        h.rename_site("gw-b", "inst-2").unwrap();
        h.pack(2000, 1, &pack_update(1, 2.0, &[3.3], &[]));
        assert_eq!(h.old_snapshots("inst-1").unwrap().0.len(), 1);
        let names: Vec<String> = sites(&reader(&path).unwrap()).unwrap().into_iter().map(|s| s.site).collect();
        assert_eq!(names, vec!["inst-2".to_string(), "inst-1".to_string()]);
        assert_eq!(pack_rows(&path).iter().map(|r| r.0.as_str()).collect::<Vec<_>>(), vec!["inst-1", "inst-2", "inst-2"]);
    }

    #[test]
    fn iso_times() {
        assert_eq!(iso(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(iso(1_791_641_683_466), "2026-10-10T14:14:43.466Z");
    }
}

/// Manual check with a real recording: `OPENBMS_IMPORT=/path/file.jsonl cargo test --release -- --ignored real_import --nocapture`
#[cfg(test)]
mod real {
    use super::*;

    #[test]
    #[ignore]
    fn real_import() {
        let Ok(file) = std::env::var("OPENBMS_IMPORT") else { return };
        let dir = std::env::temp_dir().join(format!("openbms-real-{}", std::process::id()));
        let path = dir.join("history.sqlite");
        let mut h = History::default();
        h.open(&path).unwrap();
        let t0 = std::time::Instant::now();
        let st = h.import(Path::new(&file), "real").unwrap();
        println!("import: {st:?} in {:?}, {} bytes", t0.elapsed(), std::fs::metadata(&path).unwrap().len() + std::fs::metadata(path.with_extension("sqlite-wal")).map_or(0, |m| m.len()));
        let db = reader(&path).unwrap();
        let s = &sites(&db).unwrap()[0];
        let t0 = std::time::Instant::now();
        let r = series(&db, "real", s.from.unwrap(), s.to.unwrap(), &s.packs, Some(1), 1500, true).unwrap();
        println!("series: {} buckets of {:.1} s, {} packs, {} events in {:?}", r.x.len(), r.step / 1000.0, r.packs.len(), r.events.len(), t0.elapsed());
        // everything older than now becomes minute values
        h.set_settings(Settings { keep_full_days: 0, ..Settings::default() }).unwrap();
        let n: i64 = db.query_row("SELECT COUNT(*) FROM pack", [], |r| r.get(0)).unwrap();
        println!("after merging into minutes: {n} pack rows");
    }
}
