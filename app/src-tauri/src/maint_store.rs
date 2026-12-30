//! Maintenance database (`maintenance.sqlite` in the app data folder): installations as an address book (name,
//! CAN socket endpoint, pack bus endpoints, the master's BMS serial number), the last master read per
//! installation, and packs that may hang in their bootloader after an interrupted flash, per pack bus endpoint.
//! A file of its own, so a pending bootloader record never depends on the recording.
//!
//! Installations own their data: boards per place (installation, pack address) identified by String 2, a place's cell
//! type, groups and pairs, diagnosis, notification and device settings, parameter snapshots, a log index, the state of
//! installation imports, archived installations, the old site keys moved into installations of their own, and a log of
//! every move.
//!
//! SCHEMA is the base layout with the one-time copies of earlier versions below (by table presence); everything
//! after it are migrations counted in `user_version`, each after a copy `maintenance.sqlite.bak-<n>` (`migrate.rs`).
//! Tables of earlier versions stay in old files and are no longer read.

use crate::history::{LastWrite, SnapshotKind};
use openbms_proto::SerialValue;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

mod transfer;
pub use transfer::{BmsRecordData, ImportRow, InstallationData, Into as ImportInto, ImportPlan};

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS installations(id TEXT PRIMARY KEY, name TEXT NOT NULL, control TEXT, created INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS installation_endpoints(endpoint TEXT PRIMARY KEY, installation TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS installation_links(installation TEXT NOT NULL, endpoint TEXT NOT NULL, PRIMARY KEY(installation, endpoint));
CREATE TABLE IF NOT EXISTS master_serial(installation TEXT PRIMARY KEY, serial TEXT NOT NULL, at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS master_read(installation TEXT PRIMARY KEY, data TEXT NOT NULL, marker_on INTEGER NOT NULL, at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS bootloader_pending(id INTEGER PRIMARY KEY, endpoint TEXT NOT NULL, pack INTEGER NOT NULL,
  release TEXT NOT NULL, since INTEGER NOT NULL, cleared INTEGER, how TEXT);
";

/// Migrations after SCHEMA, in order. The SQL is frozen as it was written: later changes are new steps.
const MIGRATIONS: &[crate::migrate::Step] = &[installation_data, moved_data, board_currency, notification_settings, pack_port_first, device_settings, pending_serial, board_provenance, patch_proof, hard_stop_seen, snapshot_patch, wiring_settings, bms_records, mqtt_settings, pack_settings, firmware_evidence, flash_outcome, occupancy_start];

/// 1: the tables of installations that own their data.
fn installation_data(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(
        "ALTER TABLE installations ADD COLUMN archived INTEGER NOT NULL DEFAULT 0;
         -- one row per board (BMS) seen at a place; another real String 2 there adds a row
         CREATE TABLE boards(id INTEGER PRIMARY KEY, installation TEXT NOT NULL, address INTEGER NOT NULL, bms_serial TEXT NOT NULL,
           battery_serial TEXT, first_seen INTEGER NOT NULL, last_seen INTEGER NOT NULL);
         CREATE INDEX boards_place ON boards(installation, address, id);
         -- earlier String 2 values of a board the app itself rewrote (0xA5)
         CREATE TABLE serial_alias(id INTEGER PRIMARY KEY, board INTEGER NOT NULL, serial TEXT NOT NULL, at INTEGER NOT NULL);
         CREATE INDEX serial_alias_board ON serial_alias(board);
         -- JSON settings: per place (cells stay when a board is swapped) and per installation
         CREATE TABLE place(installation TEXT NOT NULL, address INTEGER NOT NULL, cell_type TEXT NOT NULL, PRIMARY KEY(installation, address)) WITHOUT ROWID;
         CREATE TABLE layout(installation TEXT PRIMARY KEY, groups TEXT, pairs TEXT);
         CREATE TABLE diagnosis(installation TEXT PRIMARY KEY, data TEXT NOT NULL);
         -- bms_serial: the board's String 2 at the time, NULL if unclear
         CREATE TABLE param_snapshots(id INTEGER PRIMARY KEY, installation TEXT NOT NULL, address INTEGER NOT NULL, bms_serial TEXT,
           at INTEGER NOT NULL, kind TEXT NOT NULL, block BLOB NOT NULL);
         CREATE INDEX param_snapshots_place ON param_snapshots(installation, address, id);
         -- files per installation (firmware logs); installation NULL: a file from before, never assigned by guessing
         CREATE TABLE logs(id INTEGER PRIMARY KEY, installation TEXT, address INTEGER, at INTEGER NOT NULL, kind TEXT NOT NULL,
           result TEXT, file TEXT NOT NULL UNIQUE);
         CREATE INDEX logs_installation ON logs(installation, at);
         -- an installation import by its export id: completed only when both databases and all files are done
         CREATE TABLE import_status(export_id TEXT PRIMARY KEY, installation TEXT NOT NULL, started INTEGER NOT NULL,
           completed INTEGER, state TEXT);",
    )
}

/// 2: what the move of the old data needs: the old site keys done, the log of moves and merges, the image of a
/// flash log and the last connect of an installation.
fn moved_data(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(
        "ALTER TABLE installations ADD COLUMN last_connect INTEGER;
         -- the endpoint text an installation was moved in from (\"übernommen\"); NULL for one made by the user
         ALTER TABLE installations ADD COLUMN legacy TEXT;
         -- every old site key (endpoint text of the recording and the browser settings) moved once, and where to
         CREATE TABLE legacy_sources(source TEXT PRIMARY KEY, installation TEXT NOT NULL, at INTEGER NOT NULL);
         -- moves of data between installations (old data, merges): what moved, and what of the source was not taken
         CREATE TABLE moves(id INTEGER PRIMARY KEY, at INTEGER NOT NULL, kind TEXT NOT NULL, source TEXT NOT NULL, target TEXT NOT NULL,
           detail TEXT NOT NULL);
         ALTER TABLE logs ADD COLUMN release TEXT;",
    )
}

/// 3: since when a board counts as the current one at its place, in this computer's time: set by a live read here
/// (or by an import into a place without a board). Imported boards of a place that has one get NULL, so another
/// computer's clock never decides which board is current. Existing rows: their last sighting (all local so far).
fn board_currency(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(
        "ALTER TABLE boards ADD COLUMN current_at INTEGER;
         UPDATE boards SET current_at = last_seen;",
    )
}

/// 4: the notification settings of an installation (JSON, `notify.rs`).
fn notification_settings(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch("CREATE TABLE notifications(installation TEXT PRIMARY KEY, data TEXT NOT NULL);")
}

/// 5: the RS485-1/2 port becomes the first endpoint that is not the CAN socket, of any kind (`pack_port`). Before, it
/// was the first serial one, and a connect could append a second CAN socket gateway (`tcp:`) in front of it; such a list
/// gets its first serial endpoint (not the CAN socket) moved to the front, so the port the app used stays the port.
fn pack_port_first(db: &Connection) -> rusqlite::Result<()> {
    let mut stmt = db.prepare("SELECT id, control FROM installations")?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
    for (id, control) in rows {
        let ctl = control.and_then(|c| serde_json::from_str::<ControlEndpoint>(&c).ok()).map(|c| c.key());
        let mut links = db.prepare("SELECT endpoint FROM installation_links WHERE installation = ?1 ORDER BY rowid")?;
        let eps = links.query_map([&id], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
        let serial = eps.iter().position(|k| k.starts_with("serial:") && Some(k) != ctl.as_ref());
        let tcp = eps.iter().position(|k| k.starts_with("tcp:"));
        let (Some(serial), Some(tcp)) = (serial, tcp) else { continue };
        if tcp > serial {
            continue;
        }
        let mut order = eps.clone();
        let first = order.remove(serial);
        order.insert(0, first);
        db.execute("DELETE FROM installation_links WHERE installation = ?1", [&id])?;
        for ep in &order {
            db.execute("INSERT INTO installation_links(installation, endpoint) VALUES (?1, ?2)", params![id, ep])?;
        }
    }
    Ok(())
}

/// 6: the devices of an installation (JSON: definitions and assignments with their revisions, `balancer.rs`).
fn device_settings(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch("CREATE TABLE devices(installation TEXT PRIMARY KEY, data TEXT NOT NULL);")
}

/// 7: the flash target's String 2 when its pending record was written (NULL: not read or no real serial), so only an
/// answer of that same board clears the record by itself.
fn pending_serial(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch("ALTER TABLE bootloader_pending ADD COLUMN bms_serial TEXT;")
}

/// 8: whether a board's String 2 was recorded from raw bytes that stand for it alone (`serial::canonical`; 1/0, NULL:
/// recorded before this was known), and since when a board is no longer at its place (`gone`, the user's or a read's
/// verdict; NULL: there as far as known). The CAN socket writes only for a board recorded canonically.
fn board_provenance(db: &Connection) -> rusqlite::Result<()> {
    // idempotent: a column already there is kept as it is
    let mut stmt = db.prepare("SELECT name FROM pragma_table_info('boards')")?;
    let have = stmt.query_map([], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
    for (column, sql) in [("serial_canonical", "ALTER TABLE boards ADD COLUMN serial_canonical INTEGER"), ("gone", "ALTER TABLE boards ADD COLUMN gone INTEGER")] {
        if !have.iter().any(|c| c == column) {
            db.execute_batch(sql)?;
        }
    }
    Ok(())
}

/// 9: the version proof of a pack (`patch_proof`: this board at this place runs a patch with the patch functions; set
/// after the app flashed a listed patched image there, or by the user's confirmation, always bound to the board's String
/// 2), and the DIP slave count a master halted by the app must report again after its release (`maint_expected`, per
/// installation and master board).
fn patch_proof(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS patch_proof(installation TEXT NOT NULL, address INTEGER NOT NULL, bms_serial TEXT NOT NULL, release TEXT NOT NULL,
             source TEXT NOT NULL, at INTEGER NOT NULL, PRIMARY KEY(installation, address)) WITHOUT ROWID;
         CREATE TABLE IF NOT EXISTS maint_expected(installation TEXT PRIMARY KEY, master_board INTEGER, slaves INTEGER NOT NULL, at INTEGER NOT NULL);",
    )
}

/// 10: a hard stop the pack's own behaviour showed (`hard_stop_seen`): waiting for intermittent recharge with its charge
/// MOSFET off (observed 1; nothing else is recorded), per place, bound to the board then current (its row, and its
/// String 2 when recorded canonically).
fn hard_stop_seen(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS hard_stop_seen(installation TEXT NOT NULL, address INTEGER NOT NULL, board INTEGER, bms_serial TEXT,
             observed INTEGER NOT NULL, at INTEGER NOT NULL, PRIMARY KEY(installation, address)) WITHOUT ROWID;",
    )
}

/// 11: the patch a read was taken under (`profile::PackPatch` as JSON: the proof this connection had for the board then),
/// so a stored read shows its release bits like the column did; NULL: no proof then, or a read from before.
fn snapshot_patch(db: &Connection) -> rusqlite::Result<()> {
    let mut stmt = db.prepare("SELECT name FROM pragma_table_info('param_snapshots')")?;
    let have = stmt.query_map([], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
    if !have.iter().any(|c| c == "patch") {
        db.execute_batch("ALTER TABLE param_snapshots ADD COLUMN patch TEXT;")?;
    }
    Ok(())
}

/// 12: how the packs of an installation reach their inverter (JSON, `wiring.rs`): which RS485 bus the inverter polls.
fn wiring_settings(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch("CREATE TABLE wiring(installation TEXT PRIMARY KEY, data TEXT NOT NULL);")
}

/// 13: the archive of the packs' own history (0x4B): the record bytes without the last flag, per installation, place
/// and the String 2 checked for that read; `read_at` the host time of the read that first kept it.
fn bms_records(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(
        "CREATE TABLE bms_records(id INTEGER PRIMARY KEY, installation TEXT NOT NULL, address INTEGER NOT NULL, bms_serial TEXT,
           record BLOB NOT NULL, read_at INTEGER NOT NULL);
         CREATE INDEX bms_records_place ON bms_records(installation, address, id);",
    )
}

/// 14: the installation's Home Assistant (MQTT) broker (JSON: host, port, user, tls, base; never a password, which
/// stays in the app data's `mqtt.json`, `mqtt_source.rs`).
fn mqtt_settings(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch("CREATE TABLE mqtt(installation TEXT PRIMARY KEY, data TEXT NOT NULL);")
}

/// 15: which packs a direct RS485 connection of the installation polls (JSON: {"mode":"search"},
/// {"mode":"count","n":1..=16} or {"mode":"address","k":0..=DIP_MAX}; `valid_packs`).
fn pack_settings(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch("CREATE TABLE packs(installation TEXT PRIMARY KEY, data TEXT NOT NULL);")
}

/// 16: the firmware a board was seen running (`firmware_seen`, one row per installation, place and board row): the
/// 0x51 OEM numbers, the CAN protocol's catalog code and the 64/03 identity's numbers, each with its own time and
/// order, never a text of the answer; and `image_at`, when the board's image may have changed last (a flash or a
/// recovery of it began): nothing observed before it counts again. And the owner of a pending bootloader record (`installation`):
/// set when an installation-bound flash writes it; NULL for every earlier row and for bench and recovery attempts,
/// which stay global safety state that no installation's reader sees.
fn firmware_evidence(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS firmware_seen(id INTEGER PRIMARY KEY, installation TEXT NOT NULL, address INTEGER NOT NULL, board INTEGER NOT NULL,
           oem_major INTEGER, oem_minor INTEGER, oem_at INTEGER, oem_seq INTEGER, oem_source TEXT, can_code INTEGER, can_at INTEGER, can_seq INTEGER,
           ext_state TEXT, ext_format INTEGER, base_major INTEGER, base_minor INTEGER, base_rev INTEGER, patch_major INTEGER, patch_minor INTEGER,
           patch_rev INTEGER, build_id TEXT, image_flags INTEGER, read_caps INTEGER, ext_at INTEGER, ext_seq INTEGER, ext_source TEXT, image_at INTEGER);
         CREATE UNIQUE INDEX IF NOT EXISTS firmware_seen_place ON firmware_seen(installation, address, board);",
    )?;
    let mut stmt = db.prepare("SELECT name FROM pragma_table_info('bootloader_pending')")?;
    let have = stmt.query_map([], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
    if !have.iter().any(|c| c == "installation") {
        db.execute_batch("ALTER TABLE bootloader_pending ADD COLUMN installation TEXT;")?;
    }
    Ok(())
}

/// 17: what came of an installation-bound flash (`flash_outcome`, keyed by its log row): the erase stage reached
/// (`erase_sent`: the flash got to W F E or later), the whole flash returned success (`transfer_ok`: transfer, restart and
/// its first read),
/// the post-flash check (identity, board, verdict, changed parameter indices and switch bits, charge, SOC/full/cycle
/// deltas, proof), the series it belonged to and the stop it caused, and a later recheck apart. Only typed values and
/// numbers; it goes with its log (delete, merge, emptying). Nothing is made up for an earlier log.
fn flash_outcome(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS flash_outcome(log INTEGER PRIMARY KEY, installation TEXT NOT NULL, address INTEGER NOT NULL, log_at INTEGER NOT NULL,
           attempt INTEGER NOT NULL, run INTEGER, run_stop TEXT, erase_sent INTEGER NOT NULL, transfer_ok INTEGER NOT NULL, stage TEXT, pending INTEGER NOT NULL,
           identity TEXT NOT NULL, board TEXT NOT NULL, verdict TEXT, params TEXT, switches TEXT, charge INTEGER, soc_delta INTEGER, full_delta INTEGER,
           cycles_delta INTEGER, proof TEXT, recheck_at INTEGER, recheck_verdict TEXT, recheck_verdict_at INTEGER, recheck_identity TEXT, recheck_identity_at INTEGER, recheck_params TEXT, recheck_switches TEXT,
           recheck_charge INTEGER);
         CREATE INDEX IF NOT EXISTS flash_outcome_place ON flash_outcome(installation, address, log_at);",
    )
}

/// 18: when a board's current stay at its place began (`occupied_since`): set when it takes the place (new, or back
/// after another board), never moved by a reconfirmation (`current_at` is). NULL for every board from before: unknown,
/// so a reading of that place cannot be given to it by time alone. Added only where the table lacks it.
fn occupancy_start(db: &Connection) -> rusqlite::Result<()> {
    let has: bool = db.query_row("SELECT EXISTS(SELECT 1 FROM pragma_table_info('boards') WHERE name = 'occupied_since')", [], |r| r.get(0))?;
    if !has {
        db.execute_batch("ALTER TABLE boards ADD COLUMN occupied_since INTEGER;")?;
    }
    Ok(())
}

/// A pack selection as the UI stores it: search, a count 1..=16 (addresses 0..n-1) or one address 0..=DIP_MAX.
pub fn valid_packs(text: &str) -> bool {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(text) else { return false };
    let num = |k: &str| v.get(k).and_then(|x| x.as_u64());
    match v.get("mode").and_then(|m| m.as_str()) {
        Some("search") => v.as_object().is_some_and(|o| o.len() == 1),
        Some("count") => v.as_object().is_some_and(|o| o.len() == 2) && num("n").is_some_and(|n| (1..=16).contains(&n)),
        Some("address") => v.as_object().is_some_and(|o| o.len() == 2) && num("k").is_some_and(|k| k <= openbms_proto::address::DIP_MAX as u64),
        _ => false,
    }
}

fn mark_version(db: &Connection, n: usize) -> rusqlite::Result<()> {
    db.pragma_update(None, "user_version", n as i64)
}

/// A display name: required (not blank) and not used by another installation (case-insensitive), so the picker
/// never shows two equal entries. Returns the trimmed name or a refusal key.
pub fn valid_name<'a>(name: &str, others: impl IntoIterator<Item = &'a str>) -> Result<String, String> {
    let n = name.trim();
    if n.is_empty() {
        return Err("name-required".into());
    }
    if others.into_iter().any(|o| o.trim().to_lowercase() == n.to_lowercase()) {
        return Err("name-taken".into());
    }
    Ok(n.to_string())
}

static NEXT_ID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Whether a site key is an installation id (`new_id`), also of one deleted since: never an old endpoint text.
pub fn looks_like_id(key: &str) -> bool {
    // `inst-<time>-<pid>-<n>` now; versions before 2026-10-13 made `inst-<time>-<pid>`
    let parts: Vec<&str> = key.split('-').collect();
    (3..=4).contains(&parts.len()) && parts[0] == "inst" && parts[1..].iter().all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_hexdigit()))
}

fn new_id(now: i64) -> String {
    let n = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!("inst-{now:x}-{:x}-{n:x}", std::process::id())
}

/// Physical endpoint, independent of the bus setting: `tcp:host:port` (lower case) or `serial:<path>`.
pub fn endpoint_key(tcp: bool, s: &str) -> String {
    if tcp { format!("tcp:{}", s.trim().to_ascii_lowercase()) } else { format!("serial:{}", s.trim()) }
}

/// Accepts `tcp:<addr>` / `serial:<path>` (prefix in any case) and returns the canonical key.
pub fn normalize_key(s: &str) -> Result<String, String> {
    let s = s.trim();
    let (prefix, rest) = s.split_once(':').ok_or("bad endpoint")?;
    if rest.trim().is_empty() {
        return Err("bad endpoint".into());
    }
    match prefix.to_ascii_lowercase().as_str() {
        "tcp" => Ok(endpoint_key(true, rest)),
        "serial" => Ok(endpoint_key(false, rest)),
        _ => Err("bad endpoint".into()),
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum ControlEndpoint {
    Serial { path: String },
    Tcp { addr: String },
}

impl ControlEndpoint {
    pub fn key(&self) -> String {
        match self {
            ControlEndpoint::Serial { path } => endpoint_key(false, path),
            ControlEndpoint::Tcp { addr } => endpoint_key(true, addr),
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Installation {
    pub id: String,
    pub name: String,
    /// pack bus endpoints in stored order (the first one that is not the CAN socket is the RS485-1/2 port,
    /// `pack_port`); an endpoint may belong to several installations
    pub endpoints: Vec<String>,
    pub control: Option<ControlEndpoint>,
    /// the master's BMS serial number (0xA4 at address 0), stored at the first flash; set only by the store
    #[serde(default)]
    pub master_serial: Option<String>,
    /// kept with all its data, never preselected; set only by the store
    #[serde(default)]
    pub archived: bool,
    /// moved in from the old data of this endpoint text („übernommen“); set only by the store
    #[serde(default)]
    pub legacy: Option<String>,
    /// the last connect with this installation; set only by the store
    #[serde(default)]
    pub last_connect: Option<i64>,
}

/// A board (BMS) at a place, identified by its String 2 (BMS serial number).
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct Board {
    pub id: i64,
    pub bms_serial: String,
    pub battery_serial: Option<String>,
    pub first_seen: i64,
    pub last_seen: i64,
    /// earlier String 2 values the app itself wrote over, oldest first
    pub aliases: Vec<String>,
}

/// A place's current board as the CAN socket's identity check sees it (`Store::current_refs`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoardRef {
    pub address: u8,
    pub id: i64,
    pub bms_serial: String,
    pub aliases: Vec<String>,
    /// recorded from canonical raw bytes; None: before that was known
    pub canonical: Option<bool>,
    pub current_at: Option<i64>,
}

/// What a serial number read says about the board at a place.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BoardSeen {
    /// the first board identified at this place
    New,
    /// the newest board at this place (also under a String 2 the app wrote over)
    Same,
    /// another real String 2 than the newest board's: a new board row, the previous serial for the notice
    Other { previous: String },
    /// String 2 empty, the placeholder or not read: nothing is claimed
    Unclear,
}

/// A place a serial number is known at (`Store::serial_places`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SerialPlace {
    pub installation: String,
    pub address: u8,
    pub name: String,
    pub archived: bool,
}

/// Only a real String 2 identifies a board: not empty, not the placeholder, read completely.
pub fn real(v: &SerialValue) -> Option<&str> {
    match v {
        SerialValue::Set { value, truncated: false } => Some(value),
        _ => None,
    }
}

/// A hard stop seen at a place (`note_hard_stop`: waiting for recharge with the charge MOSFET off), first at `at`.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct HardStopSeen {
    pub address: u8,
    pub at: i64,
}

/// A pack's version proof (`set_patch_proof`).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct PatchProof {
    pub address: u8,
    pub bms_serial: String,
    pub release: String,
    pub source: String,
    pub at: i64,
}

/// What the post-flash comparison found (`flash_check::Comparison`), in typed values: the board's String 2 ("same",
/// "changed", "unchecked"), the verdict, the indices of the parameters that changed (≤ 87), the switch bytes that changed
/// (group, before, after; ≤ 8) and whether the charge differs; None where not compared.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OutcomeCheck {
    pub identity: Option<&'static str>,
    pub board: &'static str,
    pub verdict: Option<&'static str>,
    pub params: Option<Vec<usize>>,
    pub switches: Option<Vec<(usize, u8, u8)>>,
    pub charge: Option<bool>,
}

/// The changed parameter indices and switch bytes as stored: bounded arrays of numbers (≤ 87 indices, ≤ 8 bytes).
fn check_json(c: &OutcomeCheck) -> (Option<String>, Option<String>) {
    let params = c.params.as_ref().map(|p| serde_json::json!(p.iter().filter(|i| **i < 87).take(87).collect::<Vec<_>>()).to_string());
    let switches = c.switches.as_ref().map(|s| {
        serde_json::json!(s.iter().filter(|(g, _, _)| *g < 8).take(8).map(|(g, b, a)| serde_json::json!({ "group": g, "before": b, "after": a })).collect::<Vec<_>>()).to_string()
    });
    (params, switches)
}

/// What came of one installation-bound flash (`flash_outcome`, step 17). Erase sent (`written`), transfer finished
/// (`ok`) and verified (`identity` "match") are kept apart. `run`/`run_stop`: the series it belonged to and, on the
/// pack that stopped it, why ("unclean", "failed", "pending", "mismatch"). Deltas after − before: SOC in 0.1 points,
/// full capacity in 0.01 Ah, cycles.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FlashOutcome {
    pub log: i64,
    pub installation: String,
    pub address: u8,
    pub attempt: u64,
    pub run: Option<u64>,
    pub run_stop: Option<&'static str>,
    pub erase_sent: bool,
    pub transfer_ok: bool,
    pub stage: Option<&'static str>,
    pub pending: bool,
    pub identity: &'static str,
    pub check: OutcomeCheck,
    pub soc_delta: Option<i64>,
    pub full_delta: Option<i64>,
    pub cycles_delta: Option<i64>,
    pub proof: &'static str,
}

/// A pack that may sit in its bootloader after an interrupted flash: no other address on this pack bus endpoint
/// is flashed until it answers again or the user confirms it is disconnected or repaired.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct Pending {
    pub id: i64,
    pub endpoint: String,
    pub pack: u8,
    pub release: String,
    pub since: i64,
    /// String 2 of the target when the record was written, if read: only an answer of that board clears it by itself
    pub bms_serial: Option<String>,
}

/// A stored master read (the `MasterView` JSON) of an image without 0x64: a marker kept on is latent there.
pub fn marker_latent(data: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(data).is_ok_and(|v| v["kind"] == "no-0x64")
}

/// An installation whose last master read showed the marker on, for the banner.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct MarkerOn {
    pub installation: String,
    pub name: String,
    pub at: i64,
    /// the last read came from an image without 0x64: the marker word stays in flash, but cannot be checked under it
    pub latent: bool,
}

pub struct Store {
    db: Connection,
}

/// (installation, endpoint) of the one-owner table of earlier versions in stored order, without the installation's
/// own CAN socket key.
fn migrated_pack_endpoints(db: &Connection) -> Result<Vec<(String, String)>, String> {
    let mut stmt = db
        .prepare("SELECT e.installation, e.endpoint, i.control FROM installation_endpoints e LEFT JOIN installations i ON i.id = e.installation ORDER BY e.rowid")
        .map_err(e)?;
    let rows = stmt
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, Option<String>>(2)?)))
        .map_err(e)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(e)?;
    Ok(rows
        .into_iter()
        .filter(|(_, ep, control)| {
            let key = control.as_deref().and_then(|c| serde_json::from_str::<ControlEndpoint>(c).ok()).map(|c| c.key());
            key.as_deref() != Some(ep.as_str())
        })
        .map(|(i, ep, _)| (i, ep))
        .collect())
}

fn e(err: rusqlite::Error) -> String {
    err.to_string()
}

impl Store {
    pub fn open(path: &Path) -> Result<Self, String> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|err| err.to_string())?;
        }
        let db = Connection::open(path).map_err(|err| format!("{}: {err}", path.display()))?;
        db.busy_timeout(std::time::Duration::from_secs(5)).map_err(e)?;
        Self::init(db, path)
    }

    fn init(db: Connection, path: &Path) -> Result<Self, String> {
        let has = |name: &str| -> Result<bool, String> {
            Ok(db.query_row("SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1", [name], |r| r.get::<_, i64>(0)).map_err(e)? > 0)
        };
        let fresh = !has("installations")?;
        let (had_links, had_pending, had_read) = (has("installation_links")?, has("bootloader_pending")?, has("master_read")?);
        let (old_blocks, old_state) = (has("flash_blocks")?, has("master_state")?);
        // the new tables and the copies of earlier versions' open state: all of it or nothing
        let tx = db.unchecked_transaction().map_err(e)?;
        db.execute_batch(SCHEMA).map_err(e)?;
        let mut pack_eps: Vec<(String, String)> = Vec::new();
        if !had_links || !had_pending {
            pack_eps = migrated_pack_endpoints(&db)?;
        }
        if !had_links {
            // the endpoints of the one-owner table, in their order; the installation's own CAN socket key is not a
            // pack bus endpoint
            for (inst, ep) in &pack_eps {
                db.execute("INSERT OR IGNORE INTO installation_links(installation, endpoint) VALUES (?1, ?2)", params![inst, ep]).map_err(e)?;
            }
        }
        if !had_pending && old_blocks {
            // an unclear or interrupted update stays visible: one record per serial pack bus endpoint of its installation
            let mut stmt = db
                .prepare("SELECT installation, pack, since FROM flash_blocks WHERE cleared IS NULL AND reason IN ('update-interrupted', 'bootloader-unclear', 'update-unclear') ORDER BY id")
                .map_err(e)?;
            let blocks = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, u8>(1)?, r.get::<_, i64>(2)?))).map_err(e)?.collect::<rusqlite::Result<Vec<_>>>().map_err(e)?;
            for (inst, pack, since) in blocks {
                for (_, ep) in pack_eps.iter().filter(|(i, ep)| *i == inst && ep.starts_with("serial:")) {
                    db.execute("INSERT INTO bootloader_pending(endpoint, pack, release, since) VALUES (?1, ?2, '', ?3)", params![ep, pack, since]).map_err(e)?;
                }
            }
        }
        if !had_read && old_state {
            // a set marker stays in the banner until a read shows it off
            db.execute(
                "INSERT OR IGNORE INTO master_read(installation, data, marker_on, at) SELECT installation, '{}', 1, at FROM master_state
                 WHERE json_extract(state, '$.state') IN ('patched-on', 'marker-unexplained')",
                [],
            )
            .map_err(e)?;
        }
        tx.commit().map_err(e)?;
        let done: i64 = db.pragma_query_value(None, "user_version", |r| r.get(0)).map_err(e)?;
        // a file created just now has nothing to keep
        crate::migrate::run(&db, (!fresh).then_some(path), done.max(0) as usize, MIGRATIONS, mark_version)?;
        Ok(Self { db })
    }

    /// Run `f` in one transaction: every row it writes is stored, or (on an error) none.
    pub fn atomic<T>(&self, f: impl FnOnce(&Self) -> Result<T, String>) -> Result<T, String> {
        let tx = self.db.unchecked_transaction().map_err(e)?;
        let r = f(self)?;
        tx.commit().map_err(e)?;
        Ok(r)
    }

    pub fn installation(&self, id: &str) -> Result<Installation, String> {
        type Row = (String, Option<String>, bool, Option<String>, Option<i64>);
        let (name, control, archived, legacy, last_connect): Row = self
            .db
            .query_row("SELECT name, control, archived, legacy, last_connect FROM installations WHERE id = ?1", [id], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })
            .optional()
            .map_err(e)?
            .ok_or("unknown-installation")?;
        let mut stmt = self.db.prepare("SELECT endpoint FROM installation_links WHERE installation = ?1 ORDER BY rowid").map_err(e)?;
        let endpoints = stmt.query_map([id], |r| r.get(0)).map_err(e)?.collect::<rusqlite::Result<Vec<String>>>().map_err(e)?;
        let control = control.map(|c| serde_json::from_str(&c)).transpose().map_err(|err| err.to_string())?;
        let master_serial = self.db.query_row("SELECT serial FROM master_serial WHERE installation = ?1", [id], |r| r.get(0)).optional().map_err(e)?;
        Ok(Installation { id: id.into(), name, endpoints, control, master_serial, archived, legacy, last_connect })
    }

    pub fn installations(&self) -> Result<Vec<Installation>, String> {
        let mut stmt = self.db.prepare("SELECT id FROM installations ORDER BY created, rowid").map_err(e)?;
        let ids = stmt.query_map([], |r| r.get::<_, String>(0)).map_err(e)?.collect::<rusqlite::Result<Vec<_>>>().map_err(e)?;
        ids.iter().map(|id| self.installation(id)).collect()
    }

    /// Every installation that lists the endpoint, or has it as its CAN socket. `active_only`: without archived ones
    /// (they are never preselected).
    pub fn installations_of(&self, endpoint: &str, active_only: bool) -> Result<Vec<Installation>, String> {
        Ok(self
            .installations()?
            .into_iter()
            .filter(|i| !(active_only && i.archived))
            .filter(|i| i.endpoints.iter().any(|k| k == endpoint) || i.control.as_ref().is_some_and(|c| c.key() == endpoint))
            .collect())
    }

    /// Archive (or bring back) an installation; everything it owns stays.
    /// Per installation: its firmware logs and BMS archive records (`storage.rs`: which ones a backup takes).
    pub fn data_counts(&self) -> Result<Vec<(String, u64, u64)>, String> {
        let mut st = self
            .db
            .prepare(
                "SELECT i.id, (SELECT COUNT(*) FROM logs l WHERE l.installation = i.id), (SELECT COUNT(*) FROM bms_records b WHERE b.installation = i.id)
                 FROM installations i",
            )
            .map_err(|e| e.to_string())?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get::<_, i64>(1)?.max(0) as u64, r.get::<_, i64>(2)?.max(0) as u64))).map_err(|e| e.to_string())?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(|e| e.to_string())
    }

    /// Emptying the data folder (`storage.rs`), the database part in one transaction: the collected data (with the flash
    /// outcomes of the logs) goes, the
    /// installations, their boards, places, layout, wiring, notifications, devices, the BMS archive and every pack's
    /// safety state stay; open imports stay.
    pub fn empty_data(&self) -> Result<(), String> {
        let tx = self.db.unchecked_transaction().map_err(|e| e.to_string())?;
        tx.execute_batch(
            "DELETE FROM param_snapshots;
             DELETE FROM flash_outcome;
             DELETE FROM logs;
             DELETE FROM import_status WHERE completed IS NOT NULL;
             DELETE FROM legacy_sources;
             DELETE FROM moves;",
        )
        .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())
    }

    /// Forget the completed imports of an installation (all with None), so its backups can be restored again after
    /// its recording was cleared. Open (resumable) imports stay.
    pub fn forget_completed_imports(&self, installation: Option<&str>) -> Result<(), String> {
        match installation {
            Some(i) => self.db.execute("DELETE FROM import_status WHERE completed IS NOT NULL AND installation = ?1", [i]),
            None => self.db.execute("DELETE FROM import_status WHERE completed IS NOT NULL", []),
        }
        .map(|_| ())
        .map_err(|e| e.to_string())
    }

    pub fn set_archived(&self, id: &str, archived: bool) -> Result<(), String> {
        self.installation(id)?;
        self.db.execute("UPDATE installations SET archived = ?2 WHERE id = ?1", params![id, archived]).map_err(e)?;
        Ok(())
    }

    /// Name, CAN socket and endpoints. Endpoints are shared freely between installations; a port with open work on
    /// it is not replaced (`port_change_allowed`).
    pub fn save_installation(&self, i: &Installation) -> Result<(), String> {
        self.atomic(|s| {
            s.port_change_allowed(i)?;
            s.save_rows(i)
        })
    }

    /// Refused while a port to be changed is still needed: removing the CAN socket while the master's marker is set
    /// ("maintenance-open": only a read over a CAN socket clears it; another address is allowed, so a gateway that moved
    /// can still release the master), the RS485-1/2 port or a dropped endpoint while a pack there may hang in its
    /// bootloader ("pending-on-port": its record and resume are kept by that key).
    fn port_change_allowed(&self, i: &Installation) -> Result<(), String> {
        let old = self.installation(&i.id)?;
        if old.control.is_some() && i.control.is_none() && self.marker_last_on(&i.id)? {
            return Err("maintenance-open".into());
        }
        let endpoints = i.endpoints.iter().map(|k| normalize_key(k)).collect::<Result<Vec<_>, _>>()?;
        let new = Installation { endpoints, ..i.clone() };
        let (old_pack, new_pack) = (pack_port(&old), pack_port(&new));
        for ep in &old.endpoints {
            let moved = Some(ep.as_str()) == old_pack && new_pack != old_pack;
            if (moved || !new.endpoints.contains(ep)) && !self.pending_on(ep)?.is_empty() {
                return Err("pending-on-port".into());
            }
        }
        Ok(())
    }

    fn save_rows(&self, i: &Installation) -> Result<(), String> {
        let old = self.installation(&i.id)?;
        let mut endpoints: Vec<String> = Vec::new();
        for ep in &i.endpoints {
            let k = normalize_key(ep)?;
            if !endpoints.contains(&k) {
                endpoints.push(k);
            }
        }
        let others: Vec<String> = self.installations()?.into_iter().filter(|o| o.id != i.id).map(|o| o.name).collect();
        let name = if i.name.trim() == old.name.trim() { old.name } else { valid_name(&i.name, others.iter().map(String::as_str))? };
        let control = i.control.as_ref().map(serde_json::to_string).transpose().map_err(|err| err.to_string())?;
        self.db.execute("UPDATE installations SET name = ?2, control = ?3 WHERE id = ?1", params![i.id, name, control]).map_err(e)?;
        self.db.execute("DELETE FROM installation_links WHERE installation = ?1", [&i.id]).map_err(e)?;
        for ep in &endpoints {
            self.db.execute("INSERT INTO installation_links(installation, endpoint) VALUES (?1, ?2)", params![i.id, ep]).map_err(e)?;
        }
        Ok(())
    }

    /// A new installation with its name, CAN socket and endpoints, in one transaction.
    pub fn create_installation(&self, name: &str, control: Option<ControlEndpoint>, endpoints: Vec<String>) -> Result<Installation, String> {
        self.atomic(|s| {
            let names: Vec<String> = s.installations()?.into_iter().map(|i| i.name).collect();
            let name = valid_name(name, names.iter().map(String::as_str))?;
            let now = crate::history::now_ms();
            let id = new_id(now);
            s.db.execute("INSERT INTO installations(id, name, control, created) VALUES (?1, ?2, NULL, ?3)", params![id, name, now]).map_err(e)?;
            s.save_rows(&Installation { id: id.clone(), name, endpoints, control, master_serial: None, archived: false, legacy: None, last_connect: None })?;
            s.installation(&id)
        })
    }

    /// Delete an installation with its endpoints, stored serial number, master read, boards, settings and snapshots;
    /// log files and their index rows stay. Refused ("installation-busy") while it has open work: the last master
    /// read showed the marker on, or a pack on one of its endpoints may hang in its bootloader.
    pub fn delete_installation(&self, id: &str) -> Result<(), String> {
        self.atomic(|s| {
            s.may_delete(id)?;
            for sql in [
                "DELETE FROM installation_links WHERE installation = ?1",
                "DELETE FROM master_serial WHERE installation = ?1",
                "DELETE FROM master_read WHERE installation = ?1",
                "DELETE FROM serial_alias WHERE board IN (SELECT id FROM boards WHERE installation = ?1)",
                "DELETE FROM boards WHERE installation = ?1",
                "DELETE FROM place WHERE installation = ?1",
                "DELETE FROM layout WHERE installation = ?1",
                "DELETE FROM diagnosis WHERE installation = ?1",
                "DELETE FROM notifications WHERE installation = ?1",
                "DELETE FROM devices WHERE installation = ?1",
                "DELETE FROM wiring WHERE installation = ?1",
                "DELETE FROM mqtt WHERE installation = ?1",
                "DELETE FROM packs WHERE installation = ?1",
                "DELETE FROM param_snapshots WHERE installation = ?1",
                "DELETE FROM bms_records WHERE installation = ?1",
                "DELETE FROM patch_proof WHERE installation = ?1",
                "DELETE FROM maint_expected WHERE installation = ?1",
                "DELETE FROM hard_stop_seen WHERE installation = ?1",
                "DELETE FROM firmware_seen WHERE installation = ?1",
                // a pending record stays as global safety state, but no installation owns it any more
                "UPDATE bootloader_pending SET installation = NULL WHERE installation = ?1",
                // its completed imports (an open one refused the delete): the same files can restore it later
                "DELETE FROM import_status WHERE installation = ?1",
                // the files stay; without their installation they are listed as „ohne Anlage“, and what came of them goes
                "DELETE FROM flash_outcome WHERE installation = ?1",
                "UPDATE logs SET installation = NULL WHERE installation = ?1",
                "DELETE FROM installations WHERE id = ?1",
            ] {
                s.db.execute(sql, [id]).map_err(e)?;
            }
            Ok(())
        })
    }

    /// Refused ("installation-busy") while the installation has open work (see `delete_installation`).
    pub fn may_delete(&self, id: &str) -> Result<(), String> {
        let inst = self.installation(id)?;
        let mut pending = false;
        for ep in &inst.endpoints {
            pending |= !self.pending_on(ep)?.is_empty();
        }
        if pending || self.marker_last_on(id)? || self.import_open_for(id)? {
            return Err("installation-busy".into());
        }
        Ok(())
    }

    pub fn set_master_serial(&self, inst: &str, serial: &str, now: i64) -> Result<(), String> {
        self.installation(inst)?;
        self.db.execute("INSERT OR REPLACE INTO master_serial(installation, serial, at) VALUES (?1, ?2, ?3)", params![inst, serial, now]).map_err(e)?;
        Ok(())
    }

    /// The last master read worth keeping (JSON for the UI) and whether it showed the marker on.
    pub fn set_master_read(&self, inst: &str, data: &str, marker_on: bool, now: i64) -> Result<(), String> {
        self.db.execute("INSERT OR REPLACE INTO master_read(installation, data, marker_on, at) VALUES (?1, ?2, ?3, ?4)", params![inst, data, marker_on, now]).map_err(e)?;
        Ok(())
    }

    /// A master read without a valid marker state: the shown data and time follow, the stored marker stays (off when
    /// none was stored).
    pub fn set_master_read_keep_marker(&self, inst: &str, data: &str, now: i64) -> Result<(), String> {
        self.db
            .execute(
                "INSERT INTO master_read(installation, data, marker_on, at) VALUES (?1, ?2, 0, ?3)
                 ON CONFLICT(installation) DO UPDATE SET data = excluded.data, at = excluded.at",
                params![inst, data, now],
            )
            .map_err(e)?;
        Ok(())
    }

    #[cfg(test)]
    pub fn master_read(&self, inst: &str) -> Result<Option<(String, i64)>, String> {
        self.db.query_row("SELECT data, at FROM master_read WHERE installation = ?1", [inst], |r| Ok((r.get(0)?, r.get(1)?))).optional().map_err(e)
    }

    /// „Latenten Marker verwerfen“: a marker kept on whose last read came from an image without 0x64 is cleared. Only
    /// that case: a marker read on under a patched image is never discarded by hand. Returns whether one was cleared.
    pub fn discard_latent_marker(&self, inst: &str) -> Result<bool, String> {
        let row: Option<(String, bool)> = self.db
            .query_row("SELECT data, marker_on FROM master_read WHERE installation = ?1", [inst], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()
            .map_err(e)?;
        match row {
            Some((data, true)) if marker_latent(&data) => {
                self.db.execute("UPDATE master_read SET marker_on = 0 WHERE installation = ?1", [inst]).map_err(e)?;
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// The last master read worth keeping showed the marker on.
    pub fn marker_last_on(&self, inst: &str) -> Result<bool, String> {
        Ok(self.db.query_row("SELECT marker_on FROM master_read WHERE installation = ?1", [inst], |r| r.get::<_, bool>(0)).optional().map_err(e)?.unwrap_or(false))
    }

    /// Installations whose last read showed the marker on (banner), oldest first.
    pub fn markers_on(&self) -> Result<Vec<MarkerOn>, String> {
        let mut stmt = self
            .db
            .prepare("SELECT m.installation, i.name, m.at, m.data FROM master_read m JOIN installations i ON i.id = m.installation WHERE m.marker_on = 1 ORDER BY m.at")
            .map_err(e)?;
        let rows = stmt
            .query_map([], |r| Ok(MarkerOn { installation: r.get(0)?, name: r.get(1)?, at: r.get(2)?, latent: marker_latent(&r.get::<_, String>(3)?) }))
            .map_err(e)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(e)
    }

    /// „Dieses Pack hat die Patch-Funktionen“ for the board with String 2 `serial` at this place (`source`: "flash" or
    /// "user"); replaces an earlier proof of the place.
    pub fn set_patch_proof(&self, inst: &str, address: u8, serial: &str, release: &str, source: &str, now: i64) -> Result<(), String> {
        self.installation(inst)?;
        self.db
            .execute(
                "INSERT OR REPLACE INTO patch_proof(installation, address, bms_serial, release, source, at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![inst, address, serial, release, source, now],
            )
            .map_err(e)?;
        Ok(())
    }

    /// The place's proof is gone (a flash with another image began there, or the user took it back).
    pub fn clear_patch_proof(&self, inst: &str, address: u8) -> Result<(), String> {
        self.db.execute("DELETE FROM patch_proof WHERE installation = ?1 AND address = ?2", params![inst, address]).map_err(e)?;
        Ok(())
    }

    pub fn patch_proof(&self, inst: &str, address: u8) -> Result<Option<PatchProof>, String> {
        self.db
            .query_row(
                "SELECT address, bms_serial, release, source, at FROM patch_proof WHERE installation = ?1 AND address = ?2",
                params![inst, address],
                |r| Ok(PatchProof { address: r.get(0)?, bms_serial: r.get(1)?, release: r.get(2)?, source: r.get(3)?, at: r.get(4)? }),
            )
            .optional()
            .map_err(e)
    }

    /// A hard stop seen at the place for its current board (waiting for recharge with the charge MOSFET off). Positive
    /// only: kept from the first sighting until a flash of the pack or another board there; nothing ever records „not
    /// seen“ (the firmware closes the MOSFET again after its own discharge over 10 A while still waiting). Returns whether
    /// it was new.
    pub fn note_hard_stop(&self, inst: &str, address: u8, now: i64) -> Result<bool, String> {
        let board = self.current_refs(inst)?.into_iter().find(|b| b.address == address);
        let (id, serial) = match &board {
            Some(b) => (Some(b.id), (b.canonical == Some(true)).then(|| b.bms_serial.clone())),
            None => (None, None),
        };
        let kept: Option<Option<i64>> = self.db
            .query_row("SELECT board FROM hard_stop_seen WHERE installation = ?1 AND address = ?2 AND observed = 1", params![inst, address], |r| r.get(0))
            .optional()
            .map_err(e)?;
        if kept == Some(id) {
            return Ok(false);
        }
        self.db
            .execute(
                "INSERT OR REPLACE INTO hard_stop_seen(installation, address, board, bms_serial, observed, at) VALUES (?1, ?2, ?3, ?4, 1, ?5)",
                params![inst, address, id, serial, now],
            )
            .map_err(e)?;
        Ok(true)
    }

    /// The place's hard-stop observation ends (an app flash of that pack begins: only the new image's behaviour counts).
    pub fn clear_hard_stop(&self, inst: &str, address: u8) -> Result<(), String> {
        self.db.execute("DELETE FROM hard_stop_seen WHERE installation = ?1 AND address = ?2", params![inst, address]).map_err(e)?;
        Ok(())
    }

    /// A flash invalidates both kinds of evidence. An unambiguous board that answered with the
    /// expected build can receive a new proof. The caller owns the surrounding transaction. Returns whether a proof was
    /// stored (only for exactly one place).
    pub fn replace_image_evidence(&self, places: &[(String, u8)], proof: Option<(&str, &str)>, now: i64) -> Result<bool, String> {
        for (inst, address) in places {
            self.clear_patch_proof(inst, *address)?;
            self.clear_hard_stop(inst, *address)?;
        }
        // with them what the boards were seen running (also in a recovery, and for every place of an ambiguous serial)
        self.forget_firmware(places, now)?;
        if let ([(inst, address)], Some((serial, release))) = (places, proof) {
            self.set_patch_proof(inst, *address, serial, release, "flash", now)?;
            return Ok(true);
        }
        Ok(false)
    }

    /// The connection itself, for other modules' tests.
    #[cfg(test)]
    pub(crate) fn raw(&self) -> &Connection {
        &self.db
    }

    /// The current board row of the place when `serial` is its String 2 or one of its aliases (None: another board, or
    /// none current): what a firmware observation is stored under.
    pub fn firmware_board(&self, inst: &str, address: u8, serial: &str) -> Result<Option<i64>, String> {
        let Some(b) = self.current_board(inst, address)? else { return Ok(None) };
        let alias = || self.db.query_row("SELECT EXISTS(SELECT 1 FROM serial_alias WHERE board = ?1 AND serial = ?2)", params![b.id, serial], |r| r.get::<_, bool>(0)).map_err(e);
        Ok(if b.bms_serial == serial || alias()? { Some(b.id) } else { None })
    }

    /// The OEM half of what a board was seen running: the numbers of 0x51 and the CAN protocol's code (`can`: None
    /// leaves the stored code, `Some(None)` a text the catalog does not offer). Only a newer observation replaces one
    /// (by its time, then its order on the link).
    #[allow(clippy::too_many_arguments)]
    pub fn put_firmware_oem(&self, inst: &str, address: u8, board: i64, oem: Option<(u8, u8)>, can: Option<Option<u8>>, at: i64, seq: u64, source: &str) -> Result<(), String> {
        self.db.execute("INSERT OR IGNORE INTO firmware_seen(installation, address, board) VALUES (?1, ?2, ?3)", params![inst, address, board]).map_err(e)?;
        if let Some((major, minor)) = oem {
            self.db
                .execute(
                    "UPDATE firmware_seen SET oem_major = ?4, oem_minor = ?5, oem_at = ?6, oem_seq = ?7, oem_source = ?8 WHERE installation = ?1 AND address = ?2 AND board = ?3
                       AND (image_at IS NULL OR ?6 >= image_at) AND (oem_at IS NULL OR ?6 > oem_at OR (?6 = oem_at AND ?7 > oem_seq))",
                    params![inst, address, board, major, minor, at, seq as i64, source],
                )
                .map_err(e)?;
        }
        if let Some(code) = can {
            self.db
                .execute(
                    "UPDATE firmware_seen SET can_code = ?4, can_at = ?5, can_seq = ?6 WHERE installation = ?1 AND address = ?2 AND board = ?3
                       AND (image_at IS NULL OR ?5 >= image_at) AND (can_at IS NULL OR ?5 > can_at OR (?5 = can_at AND ?6 > can_seq))",
                    params![inst, address, board, code, at, seq as i64],
                )
                .map_err(e)?;
        }
        Ok(())
    }

    /// The EXT half: a proven or negative 64/03 with its numbers (none for a negative without), never an undecided one.
    #[allow(clippy::too_many_arguments)]
    pub fn put_firmware_ext(&self, inst: &str, address: u8, board: i64, seen: &openbms_read::catalog::ExtSeen, at: i64, seq: u64, source: &str) -> Result<(), String> {
        if matches!(seen, openbms_read::catalog::ExtSeen::Undecided) {
            return Ok(());
        }
        let i = seen.info();
        let fmt5 = i.is_some_and(|i| i.format == 5);
        self.db.execute("INSERT OR IGNORE INTO firmware_seen(installation, address, board) VALUES (?1, ?2, ?3)", params![inst, address, board]).map_err(e)?;
        self.db
            .execute(
                "UPDATE firmware_seen SET ext_state = ?4, ext_format = ?5, base_major = ?6, base_minor = ?7, base_rev = ?8, patch_major = ?9, patch_minor = ?10,
                   patch_rev = ?11, build_id = ?12, image_flags = ?13, read_caps = ?14, ext_at = ?15, ext_seq = ?16, ext_source = ?17
                 WHERE installation = ?1 AND address = ?2 AND board = ?3 AND (image_at IS NULL OR ?15 >= image_at)
                   AND (ext_at IS NULL OR ?15 > ext_at OR (?15 = ext_at AND ?16 > ext_seq))",
                params![
                    inst, address, board, seen.state(), i.map(|i| i.format), i.map(|i| i.base[0]), i.map(|i| i.base[1]),
                    i.map(|i| i.base[2]).filter(|r| *r != openbms_proto::ExtInfo::REVISION_UNKNOWN), i.map(|i| i.patch[0]), i.map(|i| i.patch[1]),
                    i.filter(|_| fmt5).map(|i| i.patch_rev), i.map(|i| i.build_id_hex()), i.map(|i| i.image_flags()), i.filter(|_| fmt5).map(|i| i.read_caps),
                    at, seq as i64, source
                ],
            )
            .map_err(e)?;
        Ok(())
    }

    /// The image of these places' current boards may change now (a flash or a recovery begins, or ends without a
    /// clear owner): what they were seen running no longer holds, neither an old EXT nor an old negative may come back
    /// through one slot, and nothing observed before `now` counts again (`image_at`, also for a stored parameter read's
    /// patch). Rows of earlier boards stay.
    pub fn forget_firmware(&self, places: &[(String, u8)], now: i64) -> Result<(), String> {
        for (inst, address) in places {
            if let Some(b) = self.current_board(inst, *address)? {
                self.db.execute("INSERT OR IGNORE INTO firmware_seen(installation, address, board) VALUES (?1, ?2, ?3)", params![inst, address, b.id]).map_err(e)?;
                self.db
                    .execute(
                        "UPDATE firmware_seen SET oem_major = NULL, oem_minor = NULL, oem_at = NULL, oem_seq = NULL, oem_source = NULL, can_code = NULL, can_at = NULL,
                           can_seq = NULL, ext_state = NULL, ext_format = NULL, base_major = NULL, base_minor = NULL, base_rev = NULL, patch_major = NULL,
                           patch_minor = NULL, patch_rev = NULL, build_id = NULL, image_flags = NULL, read_caps = NULL, ext_at = NULL, ext_seq = NULL,
                           ext_source = NULL, image_at = MAX(?4, COALESCE(image_at, ?4)) WHERE installation = ?1 AND address = ?2 AND board = ?3",
                        params![inst, address, b.id, now],
                    )
                    .map_err(e)?;
            }
        }
        Ok(())
    }

    /// The hard-stop observations of the installation that hold for the board now current at their place (the same
    /// board row, or the same canonical String 2).
    pub fn hard_stops(&self, inst: &str) -> Result<Vec<HardStopSeen>, String> {
        let refs = self.current_refs(inst)?;
        let mut stmt = self.db.prepare("SELECT address, board, bms_serial, at FROM hard_stop_seen WHERE installation = ?1 AND observed = 1 ORDER BY address").map_err(e)?;
        let rows = stmt
            .query_map([inst], |r| Ok((r.get::<_, u8>(0)?, r.get::<_, Option<i64>>(1)?, r.get::<_, Option<String>>(2)?, r.get::<_, i64>(3)?)))
            .map_err(e)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(e)?;
        Ok(rows
            .into_iter()
            .filter(|(address, board, serial, _)| {
                let current = refs.iter().find(|b| b.address == *address);
                match current {
                    Some(c) => *board == Some(c.id) || serial.as_deref() == Some(c.bms_serial.as_str()),
                    None => board.is_none(),
                }
            })
            .map(|(address, _, _, at)| HardStopSeen { address, at })
            .collect())
    }

    /// The DIP slave count read right before the app halted the installation's master (`master_board`: its board row).
    pub fn set_expected_slaves(&self, inst: &str, master_board: Option<i64>, slaves: u8, now: i64) -> Result<(), String> {
        self.db
            .execute("INSERT OR REPLACE INTO maint_expected(installation, master_board, slaves, at) VALUES (?1, ?2, ?3, ?4)", params![inst, master_board, slaves, now])
            .map_err(e)?;
        Ok(())
    }

    /// The stored count, only for the same master board (None on both sides counts as the same).
    pub fn expected_slaves(&self, inst: &str, master_board: Option<i64>) -> Result<Option<u8>, String> {
        let row: Option<(Option<i64>, u8)> =
            self.db.query_row("SELECT master_board, slaves FROM maint_expected WHERE installation = ?1", [inst], |r| Ok((r.get(0)?, r.get(1)?))).optional().map_err(e)?;
        Ok(row.filter(|(b, _)| *b == master_board).map(|(_, n)| n))
    }

    pub fn clear_expected_slaves(&self, inst: &str) -> Result<(), String> {
        self.db.execute("DELETE FROM maint_expected WHERE installation = ?1", [inst]).map_err(e)?;
        Ok(())
    }

    /// Written before the restart into the bootloader, so a crash or power loss leaves it behind. `bms_serial`: the
    /// target's String 2, if read as a real serial.
    /// `add_pending` and `then` (the flash start's other store step) in one transaction: a failure of either leaves no row.
    /// `installation`: the owner of an installation-bound flash (None: a bench flash, which stays unowned).
    #[allow(clippy::too_many_arguments)]
    pub fn add_pending_with(&self, endpoint: &str, pack: u8, release: &str, bms_serial: Option<&str>, installation: Option<&str>, now: i64, then: impl FnOnce(&Self) -> Result<(), String>) -> Result<i64, String> {
        self.atomic(|s| {
            let id = s.add_pending_of(endpoint, pack, release, bms_serial, installation, now)?;
            then(s)?;
            Ok(id)
        })
    }

    /// An unowned record (recovery, bench): global safety state, invisible to every installation's reader.
    pub fn add_pending(&self, endpoint: &str, pack: u8, release: &str, bms_serial: Option<&str>, now: i64) -> Result<i64, String> {
        self.add_pending_of(endpoint, pack, release, bms_serial, None, now)
    }

    fn add_pending_of(&self, endpoint: &str, pack: u8, release: &str, bms_serial: Option<&str>, installation: Option<&str>, now: i64) -> Result<i64, String> {
        self.db
            .execute(
                "INSERT INTO bootloader_pending(endpoint, pack, release, since, bms_serial, installation) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![endpoint, pack, release, now, bms_serial, installation],
            )
            .map_err(e)?;
        Ok(self.db.last_insert_rowid())
    }

    /// `how`: "flashed", "preflight" (failed before the restart), "answered" (the pack answered 0x51 again) or
    /// "confirmed" (the user: disconnected or repaired).
    pub fn clear_pending(&self, id: i64, how: &str, now: i64) -> Result<(), String> {
        self.db.execute("UPDATE bootloader_pending SET cleared = ?2, how = ?3 WHERE id = ?1 AND cleared IS NULL", params![id, now, how]).map_err(e)?;
        Ok(())
    }

    /// Settle the recovery record together with the returning board's proofs and matching
    /// pending records. A shared serial identifies candidates for invalidation only.
    /// Returns (several places share the serial, a proof was stored, the board has a place at all).
    pub fn finish_recovery(&self, record: i64, key: &str, board: Option<(u8, &str, Option<&str>)>, how: &str, now: i64) -> Result<(bool, bool, bool), String> {
        self.atomic(|s| {
            let mut ambiguous = false;
            let mut stored = false;
            let mut placed = false;
            if let Some((address, serial, release)) = board {
                let places = crate::bench::places_of(s, serial)?;
                ambiguous = places.len() > 1;
                placed = !places.is_empty();
                stored = s.replace_image_evidence(&places, release.map(|r| (serial, r)), now)?;
                if !ambiguous {
                    for p in s.pending_on(key)?.iter().filter(|p| crate::maint::recovery_clears(p, key, address, Some(serial))) {
                        s.clear_pending(p.id, "recovered", now)?;
                    }
                }
            }
            s.clear_pending(record, how, now)?;
            Ok((ambiguous, stored, placed))
        })
    }

    /// Clear the records of packs on the endpoint that answered 0x51 (`answered`: address and the String 2 read now, if
    /// real), only where the record stored a String 2 and the answer is that board: a pack of another bank at the same
    /// address (a cable moved) never clears it. Returns the packs cleared.
    pub fn clear_answered(&self, endpoint: &str, answered: &[(u8, Option<String>)], now: i64) -> Result<Vec<u8>, String> {
        let mut cleared = Vec::new();
        for p in self.pending_on(endpoint)? {
            let same = answered.iter().any(|(a, serial)| *a == p.pack && serial.is_some() && *serial == p.bms_serial);
            if same {
                self.clear_pending(p.id, "answered", now)?;
                cleared.push(p.pack);
            }
        }
        Ok(cleared)
    }

    fn pending_where(&self, filter: &str, arg: Option<&str>) -> Result<Vec<Pending>, String> {
        let sql = format!("SELECT id, endpoint, pack, release, since, bms_serial FROM bootloader_pending WHERE cleared IS NULL {filter} ORDER BY id");
        let mut stmt = self.db.prepare(&sql).map_err(e)?;
        let map = |r: &rusqlite::Row| Ok(Pending { id: r.get(0)?, endpoint: r.get(1)?, pack: r.get(2)?, release: r.get(3)?, since: r.get(4)?, bms_serial: r.get(5)? });
        let params: Vec<&str> = arg.into_iter().collect();
        let rows = stmt.query_map(rusqlite::params_from_iter(params), map).map_err(e)?.collect::<rusqlite::Result<Vec<_>>>();
        rows.map_err(e)
    }

    /// The open bootloader records an installation owns (step 16) that apply to it, the newest per address: none with
    /// another board's String 2 than a board (or alias) of this installation at that address (as the MCP reader's
    /// `Q_PENDING`). Never an endpoint.
    pub fn owned_pending(&self, inst: &str) -> Result<Vec<openbms_read::live::PendingLive>, String> {
        let mut stmt = self
            .db
            .prepare(
                "SELECT pack, release, since FROM (
                   SELECT pack, release, since, ROW_NUMBER() OVER (PARTITION BY pack ORDER BY id DESC) AS newest FROM bootloader_pending p
                   WHERE installation = ?1 AND cleared IS NULL AND pack BETWEEN 0 AND 15 AND (how IS NULL OR how IN ('flashed', 'preflight', 'answered', 'confirmed'))
                     AND (bms_serial IS NULL
                       OR EXISTS (SELECT 1 FROM boards b WHERE b.installation = ?1 AND b.address = p.pack AND b.bms_serial = p.bms_serial)
                       OR EXISTS (SELECT 1 FROM serial_alias s JOIN boards b ON b.id = s.board WHERE b.installation = ?1 AND b.address = p.pack AND s.serial = p.bms_serial)))
                 WHERE newest = 1 ORDER BY pack LIMIT 16",
            )
            .map_err(e)?;
        let rows = stmt.query_map([inst], |r| Ok((r.get::<_, u8>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?))).map_err(e)?.collect::<rusqlite::Result<Vec<_>>>().map_err(e)?;
        Ok(rows.into_iter().map(|(address, release, since)| openbms_read::live::PendingLive { address, release: openbms_read::catalog::release(Some(&release)), since }).collect())
    }

    pub fn pending_on(&self, endpoint: &str) -> Result<Vec<Pending>, String> {
        self.pending_where("AND endpoint = ?1", Some(endpoint))
    }

    pub fn all_pending(&self) -> Result<Vec<Pending>, String> {
        self.pending_where("", None)
    }
}

/// The installation's RS485-1/2 port: the first endpoint in stored order that is not its CAN socket, of any kind
/// (twin of the frontend's `packPortOf`). None: not set up.
pub fn pack_port(inst: &Installation) -> Option<&str> {
    let ctl = inst.control.as_ref().map(ControlEndpoint::key);
    inst.endpoints.iter().map(String::as_str).find(|k| Some(*k) != ctl.as_deref())
}

/// How the endpoint of a connection becomes part of the installation chosen for it (`connect`, `bank::settle`).
#[derive(Debug, PartialEq, Eq)]
pub enum LinkPlan {
    /// already known (its CAN socket or a listed endpoint), or nothing stored: the installation has a port of that bus
    /// and only the user replaces it (the sidebar offers „Speichern“)
    Known,
    /// on the CAN socket bus of an installation without a CAN socket: it becomes its CAN socket
    Control,
    /// RS485-1/2 of an installation without an RS485-1/2 port: it becomes that port
    Link,
}

pub fn link_plan(inst: &Installation, key: &str, can_bus: bool) -> LinkPlan {
    if inst.control.as_ref().is_some_and(|c| c.key() == key) || inst.endpoints.iter().any(|k| k == key) {
        return LinkPlan::Known;
    }
    // the CAN socket's adapter set up as RS485-1/2 counts as a stored pack port
    let can_adapter = inst.control.as_ref().is_some_and(|c| inst.endpoints.contains(&c.key()));
    match can_bus {
        // a CAN socket connection never becomes a pack bus endpoint
        true if inst.control.is_none() => LinkPlan::Control,
        false if pack_port(inst).is_none() && !can_adapter => LinkPlan::Link,
        _ => LinkPlan::Known,
    }
}

/// Settings an installation owns as JSON texts: cell type per address, groups, pairs, diagnosis, notifications, devices.
#[derive(Default, Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct Settings {
    #[serde(default)]
    pub cell_types: BTreeMap<u8, String>,
    #[serde(default)]
    pub groups: Option<String>,
    #[serde(default)]
    pub pairs: Option<String>,
    #[serde(default)]
    pub diagnosis: Option<String>,
    /// absent in exports of earlier versions
    #[serde(default)]
    pub notifications: Option<String>,
    /// absent in exports of earlier versions
    #[serde(default)]
    pub devices: Option<String>,
    /// absent in exports of earlier versions
    #[serde(default)]
    pub wiring: Option<String>,
    /// the Home Assistant (MQTT) broker, without password; absent in exports of earlier versions
    #[serde(default)]
    pub mqtt: Option<String>,
    /// which packs a direct RS485 connection polls (`valid_packs`); absent in exports of earlier versions
    #[serde(default)]
    pub packs: Option<String>,
}

/// A stored parameter block and which board it belongs to: "current" (the newest board at the place), "previous"
/// (another board, swapped since) or "unclear" (no board identified when it was kept, or none since).
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct StoredSnapshot {
    pub id: i64,
    pub address: u8,
    pub bms_serial: Option<String>,
    pub at: i64,
    pub kind: String,
    pub board: &'static str,
    #[serde(skip)]
    pub block: Vec<u8>,
    /// A read after a refused write whose switches differ from the stored ones at the refusal: they may be live in
    /// RAM only (a restart brings back the stored ones). Set by `latest_snapshots` only.
    pub switches_unconfirmed: bool,
    /// the patch the read was taken under (JSON of `profile::PackPatch`), None: none proven then
    #[serde(skip)]
    pub patch: Option<String>,
}

/// `read` (newest first, `older` after it, same board only): it follows a refused write with no write in between, it
/// shows the refused block's switches, and they differ from the read right before the refusal (the stored state then;
/// unknown counts as differing). Once a restart brought back the stored switches, or they changed otherwise, no flag.
/// The rule itself lives in the reader crate, so the MCP server marks the same blocks.
fn switches_unconfirmed(read: &StoredSnapshot, older: &[StoredSnapshot]) -> bool {
    let snap = |x: &StoredSnapshot| openbms_read::store::Snap { id: x.id, address: x.address, bms_serial: x.bms_serial.clone(), at: x.at, kind: x.kind.clone(), block: x.block.clone() };
    openbms_read::store::switches_unconfirmed(&snap(read), &older.iter().map(snap).collect::<Vec<_>>())
}

/// A firmware log in the index.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct LogEntry {
    pub id: i64,
    pub address: Option<u8>,
    pub at: i64,
    pub kind: String,
    pub release: Option<String>,
    pub result: Option<String>,
    pub file: String,
}

/// One place of an installation for the installations view.
#[derive(Serialize, Clone, Debug)]
pub struct PlaceView {
    pub address: u8,
    /// newest first: the first is the board the place's data belongs to, the others are earlier boards
    pub boards: Vec<Board>,
    pub cell_type: Option<String>,
    pub snapshot: Option<StoredSnapshot>,
    pub flash: Option<LogEntry>,
}

/// One archived row: the String 2 it was kept for, the record bytes, the first read (host ms).
pub type ArchivedRow = (Option<String>, Vec<u8>, i64);

/// One place with archived history (`bms_archive_packs`).
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct ArchivePack {
    pub address: u8,
    pub count: i64,
    pub newest_read_at: i64,
    /// the String 2 values kept (null: a pack without a serial to compare)
    pub serials: Vec<Option<String>>,
}

/// What an installation owns in this database (the delete list and the overview).
#[derive(Serialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub boards: i64,
    pub places: i64,
    pub snapshots: i64,
    /// archived records of the packs' own history
    pub bms_records: i64,
    pub logs: i64,
    pub layout: bool,
    pub diagnosis: bool,
}

#[derive(Serialize, Clone, Debug)]
pub struct Overview {
    pub places: Vec<PlaceView>,
    pub counts: Counts,
}

/// Whether a stored block was kept for this board: by its String 2 at the time (also one the app wrote over); a block
/// kept before any board was identified there is unclear.
fn board_of(serial: Option<&str>, current: Option<&Board>) -> &'static str {
    match (serial, current) {
        (None, _) | (_, None) => "unclear",
        (Some(s), Some(b)) if b.bms_serial == s || b.aliases.iter().any(|a| a == s) => "current",
        _ => "previous",
    }
}

/// What an installation owns per place.
impl Store {
    /// The boards seen at a place, newest first.
    pub fn boards(&self, inst: &str, address: u8) -> Result<Vec<Board>, String> {
        let mut stmt = self
            .db
            .prepare(
                "SELECT id, bms_serial, battery_serial, first_seen, last_seen FROM boards WHERE installation = ?1 AND address = ?2
                 ORDER BY current_at IS NULL, current_at DESC, id DESC",
            )
            .map_err(e)?;
        let rows = stmt
            .query_map(params![inst, address], |r| {
                Ok(Board { id: r.get(0)?, bms_serial: r.get(1)?, battery_serial: r.get(2)?, first_seen: r.get(3)?, last_seen: r.get(4)?, aliases: vec![] })
            })
            .map_err(e)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(e)?;
        let mut alias = self.db.prepare("SELECT serial FROM serial_alias WHERE board = ?1 ORDER BY id").map_err(e)?;
        rows.into_iter()
            .map(|b| Ok(Board { aliases: alias.query_map([b.id], |r| r.get(0)).map_err(e)?.collect::<rusqlite::Result<_>>().map_err(e)?, ..b }))
            .collect()
    }

    /// The current board at a place (made current last, in this computer's time): the one the place's data belongs to
    /// until another String 2 is read there. None also when that board was marked no longer there (`board_gone`).
    pub fn current_board(&self, inst: &str, address: u8) -> Result<Option<Board>, String> {
        let Some(b) = self.boards(inst, address)?.into_iter().next() else { return Ok(None) };
        let gone: Option<i64> = self.db.query_row("SELECT gone FROM boards WHERE id = ?1", [b.id], |r| r.get(0)).map_err(e)?;
        Ok(gone.is_none().then_some(b))
    }

    /// The current boards of every place of an installation, with what the CAN socket's identity check needs.
    pub fn current_refs(&self, inst: &str) -> Result<Vec<BoardRef>, String> {
        let mut stmt = self.db.prepare("SELECT DISTINCT address FROM boards WHERE installation = ?1 ORDER BY address").map_err(e)?;
        let addresses = stmt.query_map([inst], |r| r.get::<_, u8>(0)).map_err(e)?.collect::<rusqlite::Result<Vec<_>>>().map_err(e)?;
        let mut out = vec![];
        for address in addresses {
            let Some(b) = self.current_board(inst, address)? else { continue };
            let (canonical, current_at): (Option<bool>, Option<i64>) =
                self.db.query_row("SELECT serial_canonical, current_at FROM boards WHERE id = ?1", [b.id], |r| Ok((r.get(0)?, r.get(1)?))).map_err(e)?;
            out.push(BoardRef { address, id: b.id, bms_serial: b.bms_serial, aliases: b.aliases, canonical, current_at });
        }
        Ok(out)
    }

    /// A successful serial number read at a place (String 2 and String 1 as read). A new board row gets no provenance
    /// (`board_seen_canonical` gives it).
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn board_seen(&self, inst: &str, address: u8, bms: &SerialValue, battery: &SerialValue, now: i64) -> Result<BoardSeen, String> {
        self.installation(inst)?;
        self.atomic(|s| s.seen_rows(inst, address, bms, battery, None, now))
    }

    /// `board_seen` from a read whose raw String 2 was (`canonical`) or was not canonical: kept for a new board row
    /// only. An existing row keeps its provenance; only an explicit confirmation raises it (`confirm_canonical`).
    pub fn board_seen_canonical(&self, inst: &str, address: u8, bms: &SerialValue, battery: &SerialValue, canonical: bool, now: i64) -> Result<BoardSeen, String> {
        self.installation(inst)?;
        self.atomic(|s| s.seen_rows(inst, address, bms, battery, Some(canonical), now))
    }

    /// The user confirmed the board at a place from a fresh canonical String 2 (`serial`): its row stands for it from
    /// now on. Returns whether the current board carried `serial`.
    pub fn confirm_canonical(&self, inst: &str, address: u8, serial: &str) -> Result<bool, String> {
        let Some(b) = self.current_board(inst, address)? else { return Ok(false) };
        if b.bms_serial != serial {
            return Ok(false);
        }
        self.db.execute("UPDATE boards SET serial_canonical = 1 WHERE id = ?1", [b.id]).map_err(e)?;
        Ok(true)
    }

    /// The board `id` at a place is no longer there: only while it is still the current one with the same `current_at`
    /// as checked, so a board taken over there meanwhile is never marked. Its history stays. Returns whether marked.
    pub fn board_gone(&self, inst: &str, address: u8, id: i64, current_at: Option<i64>, now: i64) -> Result<bool, String> {
        self.atomic(|s| {
            if s.current_board(inst, address)?.map(|b| b.id) != Some(id) {
                return Ok(false);
            }
            let n = s.db
                .execute("UPDATE boards SET gone = ?2 WHERE id = ?1 AND current_at IS ?3 AND gone IS NULL", params![id, now, current_at])
                .map_err(e)?;
            Ok(n == 1)
        })
    }

    fn seen_rows(&self, inst: &str, address: u8, bms: &SerialValue, battery: &SerialValue, canonical: Option<bool>, now: i64) -> Result<BoardSeen, String> {
        let Some(serial) = real(bms) else { return Ok(BoardSeen::Unclear) };
        // String 1 is changeable and only informational: kept as last read; not read leaves it as it was
        let battery = match battery {
            SerialValue::Set { value, .. } => Some(Some(value.as_str())),
            SerialValue::Empty | SerialValue::Placeholder { .. } => Some(None),
            SerialValue::Unavailable | SerialValue::NoAnswer => None,
        };
        match self.current_board(inst, address)? {
            Some(b) if b.bms_serial == serial || b.aliases.iter().any(|a| a == serial) => {
                // a String 2 the app wrote over came back (e.g. rewritten by another tool): still this board
                if b.bms_serial != serial {
                    self.rename_board(&b, serial, now)?;
                }
                self.db.execute("UPDATE boards SET last_seen = ?2, current_at = ?2, gone = NULL WHERE id = ?1", params![b.id, now]).map_err(e)?;
                if let Some(bat) = battery {
                    self.db.execute("UPDATE boards SET battery_serial = ?2 WHERE id = ?1", params![b.id, bat]).map_err(e)?;
                }
                Ok(BoardSeen::Same)
            }
            previous => {
                // a board known at this place before (an earlier one, or one imported from another computer) becomes
                // current again; else a new row
                let known = self.boards(inst, address)?.into_iter().find(|b| b.bms_serial == serial || b.aliases.iter().any(|a| a == serial));
                match known {
                    Some(b) => {
                        if b.bms_serial != serial {
                            self.rename_board(&b, serial, now)?;
                        }
                        // it takes the place again: a new stay begins
                        self.db.execute("UPDATE boards SET last_seen = ?2, current_at = ?2, occupied_since = ?2, gone = NULL WHERE id = ?1", params![b.id, now]).map_err(e)?;
                        if let Some(bat) = battery {
                            self.db.execute("UPDATE boards SET battery_serial = ?2 WHERE id = ?1", params![b.id, bat]).map_err(e)?;
                        }
                    }
                    None => {
                        self.db
                            .execute(
                                "INSERT INTO boards(installation, address, bms_serial, battery_serial, first_seen, last_seen, current_at, serial_canonical, occupied_since) VALUES (?1, ?2, ?3, ?4, ?5, ?5, ?5, ?6, ?5)",
                                params![inst, address, serial, battery.flatten(), now, canonical],
                            )
                            .map_err(e)?;
                    }
                }
                Ok(previous.map_or(BoardSeen::New, |b| BoardSeen::Other { previous: b.bms_serial }))
            }
        }
    }

    fn rename_board(&self, b: &Board, serial: &str, now: i64) -> Result<(), String> {
        self.db.execute("INSERT INTO serial_alias(board, serial, at) VALUES (?1, ?2, ?3)", params![b.id, b.bms_serial, now]).map_err(e)?;
        self.db.execute("UPDATE boards SET bms_serial = ?2, last_seen = ?3 WHERE id = ?1", params![b.id, serial, now]).map_err(e)?;
        Ok(())
    }

    /// The app's own String 2 write (0xA5) the BMS accepted. `before`: String 2 read right before the write;
    /// `after`: read back after it. Only when `before` was a real serial is it the same board for sure: it is recorded
    /// (a board swap shows there) and keeps its row under the new serial, the old one as an alias. Otherwise the
    /// read-back value counts like any read. A read-back that is not a real serial (empty, the placeholder, not
    /// read) changes nothing: that board can no longer be told apart.
    pub fn board_written(&self, inst: &str, address: u8, before: &SerialValue, after: &SerialValue, now: i64) -> Result<(), String> {
        self.installation(inst)?;
        let Some(after_serial) = real(after) else { return Ok(()) };
        self.atomic(|s| {
            if real(before).is_none() {
                return s.seen_rows(inst, address, after, &SerialValue::NoAnswer, None, now).map(|_| ());
            }
            s.seen_rows(inst, address, before, &SerialValue::NoAnswer, None, now)?;
            // the newest board now carries `before`
            match s.current_board(inst, address)? {
                Some(b) if b.bms_serial != after_serial => s.rename_board(&b, after_serial, now),
                _ => Ok(()),
            }
        })
    }

    /// `board_written`, and the board's provenance from the raw read-back (`after_canonical`): a new String 2 stands for
    /// the board only when its raw bytes were canonical.
    pub fn board_written_canonical(&self, inst: &str, address: u8, before: &SerialValue, after: &SerialValue, after_canonical: bool, now: i64) -> Result<(), String> {
        self.board_written(inst, address, before, after, now)?;
        let Some(serial) = real(after) else { return Ok(()) };
        if let Some(b) = self.current_board(inst, address)?.filter(|b| b.bms_serial == serial) {
            self.db.execute("UPDATE boards SET serial_canonical = ?2 WHERE id = ?1", params![b.id, after_canonical]).map_err(e)?;
        }
        Ok(())
    }

    /// The app's own String 1 write (0xA3) read back on a board known at this place (`bms`: its String 2 read right
    /// before the write): the board keeps the new battery serial (empty or the placeholder clear it; not read changes
    /// nothing). Returns whether a board at the place carried `bms`.
    pub fn battery_written(&self, inst: &str, address: u8, bms: &SerialValue, battery: &SerialValue, now: i64) -> Result<bool, String> {
        let Some(serial) = real(bms) else { return Ok(false) };
        let value = match battery {
            SerialValue::Set { value, .. } => Some(value.as_str()),
            SerialValue::Empty | SerialValue::Placeholder { .. } => None,
            SerialValue::Unavailable | SerialValue::NoAnswer => return Ok(false),
        };
        self.atomic(|s| {
            let Some(b) = s.boards(inst, address)?.into_iter().find(|b| b.bms_serial == serial || b.aliases.iter().any(|a| a == serial)) else { return Ok(false) };
            s.db.execute("UPDATE boards SET battery_serial = ?2, last_seen = ?3 WHERE id = ?1", params![b.id, value, now]).map_err(e)?;
            Ok(true)
        })
    }

    /// The endpoint of a connection with this installation (`link_plan`) and its last connect. Returns whether the
    /// endpoint was linked just now.
    pub fn link_connection(&self, inst: &str, key: &str, control: ControlEndpoint, can_bus: bool, now: i64) -> Result<bool, String> {
        self.atomic(|s| {
            let i = s.installation(inst)?;
            let plan = link_plan(&i, key, can_bus);
            match plan {
                LinkPlan::Known => {}
                LinkPlan::Control => {
                    let c = serde_json::to_string(&control).map_err(|err| err.to_string())?;
                    s.db.execute("UPDATE installations SET control = ?2 WHERE id = ?1", params![inst, c]).map_err(e)?;
                }
                LinkPlan::Link => {
                    s.db.execute("INSERT OR IGNORE INTO installation_links(installation, endpoint) VALUES (?1, ?2)", params![inst, key]).map_err(e)?;
                }
            }
            s.db.execute("UPDATE installations SET last_connect = ?2 WHERE id = ?1", params![inst, now]).map_err(e)?;
            Ok(plan != LinkPlan::Known)
        })
    }

    pub fn rename(&self, inst: &str, name: &str) -> Result<Installation, String> {
        let i = self.installation(inst)?;
        self.save_installation(&Installation { name: name.into(), ..i })?;
        self.installation(inst)
    }

    /// Every place a BMS serial (String 2) is known at, over all installations, archived ones included: boards (also
    /// under a serial the app wrote over) and, at address 0, the stored master serial. Active installations first.
    pub fn serial_places(&self, serial: &str) -> Result<Vec<SerialPlace>, String> {
        self.places(
            "SELECT installation, address FROM boards WHERE bms_serial = ?1
             UNION SELECT b.installation, b.address FROM serial_alias a JOIN boards b ON b.id = a.board WHERE a.serial = ?1
             UNION SELECT installation, 0 FROM master_serial WHERE serial = ?1",
            serial,
        )
    }

    /// Every place a battery serial (String 1) is stored at, over all installations; `prefix`: only the first characters
    /// were readable (Modbus on the CAN socket), a stored value that starts with them counts.
    pub fn battery_places(&self, battery: &str, prefix: bool) -> Result<Vec<SerialPlace>, String> {
        let sql = if prefix {
            "SELECT installation, address FROM boards WHERE battery_serial IS NOT NULL AND substr(battery_serial, 1, length(?1)) = ?1"
        } else {
            "SELECT installation, address FROM boards WHERE battery_serial = ?1"
        };
        self.places(sql, battery)
    }

    fn places(&self, select: &str, value: &str) -> Result<Vec<SerialPlace>, String> {
        let sql = format!(
            "SELECT DISTINCT p.installation, p.address, i.name, i.archived, i.created, i.rowid FROM ({select}) p JOIN installations i ON i.id = p.installation
             ORDER BY i.archived, i.created, i.rowid, p.address"
        );
        let mut stmt = self.db.prepare(&sql).map_err(e)?;
        let rows = stmt
            .query_map([value], |r| Ok(SerialPlace { installation: r.get(0)?, address: r.get(1)?, name: r.get(2)?, archived: r.get(3)? }))
            .map_err(e)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(e)?;
        Ok(rows)
    }

    /// Keep the records of one history read of a place, for the String 2 checked for that read (None: a pack without a
    /// serial to compare), in one transaction. A record already kept for the same place and serial is not kept twice.
    /// Returns how many were new.
    pub fn add_bms_records(&self, inst: &str, address: u8, serial: Option<&str>, records: &[&[u8]], now: i64) -> Result<usize, String> {
        self.atomic(|s| {
            let mut n = 0;
            for r in records {
                n += s
                    .db
                    .execute(
                        "INSERT INTO bms_records(installation, address, bms_serial, record, read_at) SELECT ?1, ?2, ?3, ?4, ?5
                         WHERE NOT EXISTS(SELECT 1 FROM bms_records WHERE installation = ?1 AND address = ?2 AND bms_serial IS ?3 AND record = ?4)",
                        params![inst, address, serial, r, now],
                    )
                    .map_err(e)?;
            }
            Ok(n)
        })
    }

    /// The places with archived history: address, count, the serials kept and the newest read.
    pub fn bms_archive_packs(&self, inst: &str) -> Result<Vec<ArchivePack>, String> {
        let mut stmt = self
            .db
            .prepare("SELECT address, COUNT(*), MAX(read_at), json_group_array(DISTINCT bms_serial) FROM bms_records WHERE installation = ?1 GROUP BY address ORDER BY address")
            .map_err(e)?;
        let rows = stmt
            .query_map([inst], |r| Ok((r.get::<_, u8>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?, r.get::<_, String>(3)?)))
            .map_err(e)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(e)?;
        Ok(rows
            .into_iter()
            .map(|(address, count, newest_read_at, serials)| ArchivePack { address, count, newest_read_at, serials: serde_json::from_str(&serials).unwrap_or_default() })
            .collect())
    }

    /// The archived records of one place in the order kept: (serial, record bytes, read_at).
    pub fn bms_archive(&self, inst: &str, address: u8) -> Result<Vec<ArchivedRow>, String> {
        let mut stmt = self.db.prepare("SELECT bms_serial, record, read_at FROM bms_records WHERE installation = ?1 AND address = ?2 ORDER BY id").map_err(e)?;
        let rows = stmt.query_map(params![inst, address], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(e)?.collect::<rusqlite::Result<Vec<_>>>().map_err(e);
        rows
    }

    /// Keep a parameter block of a place with exactly this String 2 (the CAN socket's checked identity of the block).
    /// A kept block with the String 2 read with it (None: the board showed none of its own, e.g. the factory placeholder):
    /// never the serial of the board registered there before, which may be another one.
    pub fn add_param_snapshot_seen(&self, inst: &str, address: u8, serial: Option<&str>, kind: SnapshotKind, block: &[u8], now: i64) -> Result<i64, String> {
        self.db
            .execute(
                "INSERT INTO param_snapshots(installation, address, bms_serial, at, kind, block) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![inst, address, serial, now, kind.as_str(), block],
            )
            .map_err(e)?;
        Ok(self.db.last_insert_rowid())
    }

    pub fn add_param_snapshot_serial(&self, inst: &str, address: u8, serial: &str, kind: SnapshotKind, block: &[u8], now: i64) -> Result<i64, String> {
        self.db
            .execute(
                "INSERT INTO param_snapshots(installation, address, bms_serial, at, kind, block) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![inst, address, serial, now, kind.as_str(), block],
            )
            .map_err(e)?;
        Ok(self.db.last_insert_rowid())
    }

    /// The patch a kept read was taken under (`snapshot_patch`).
    pub fn set_snapshot_patch(&self, id: i64, patch: &str) -> Result<(), String> {
        self.db.execute("UPDATE param_snapshots SET patch = ?2 WHERE id = ?1", params![id, patch]).map_err(e)?;
        Ok(())
    }

    /// Keep a parameter block of a place with the String 2 of its newest board (None: no board identified yet).
    /// A kept block under the board registered at the place (the tests' shorthand; the app passes the serial it read).
    #[cfg(test)]
    pub fn add_param_snapshot(&self, inst: &str, address: u8, kind: SnapshotKind, block: &[u8], now: i64) -> Result<i64, String> {
        let serial = self.current_board(inst, address)?.map(|b| b.bms_serial);
        self.db
            .execute(
                "INSERT INTO param_snapshots(installation, address, bms_serial, at, kind, block) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![inst, address, serial, now, kind.as_str(), block],
            )
            .map_err(e)?;
        Ok(self.db.last_insert_rowid())
    }

    /// The cell type of a place (JSON), None removes it.
    pub fn set_cell_type(&self, inst: &str, address: u8, cell_type: Option<&str>) -> Result<(), String> {
        match cell_type {
            Some(c) => self.db.execute("INSERT OR REPLACE INTO place(installation, address, cell_type) VALUES (?1, ?2, ?3)", params![inst, address, c]),
            None => self.db.execute("DELETE FROM place WHERE installation = ?1 AND address = ?2", params![inst, address]),
        }
        .map_err(e)?;
        Ok(())
    }

    /// Address → cell type (JSON) of every place that has one.
    pub fn cell_types(&self, inst: &str) -> Result<Vec<(u8, String)>, String> {
        let mut stmt = self.db.prepare("SELECT address, cell_type FROM place WHERE installation = ?1 ORDER BY address").map_err(e)?;
        let rows = stmt.query_map([inst], |r| Ok((r.get(0)?, r.get(1)?))).map_err(e)?.collect::<rusqlite::Result<Vec<_>>>();
        rows.map_err(e)
    }

    pub fn layout(&self, inst: &str) -> Result<(Option<String>, Option<String>), String> {
        let r = self.db.query_row("SELECT groups, pairs FROM layout WHERE installation = ?1", [inst], |r| Ok((r.get(0)?, r.get(1)?))).optional().map_err(e)?;
        Ok(r.unwrap_or((None, None)))
    }

    /// Groups (JSON) alone; None removes them.
    pub fn set_groups(&self, inst: &str, groups: Option<&str>) -> Result<(), String> {
        self.db
            .execute("INSERT INTO layout(installation, groups) VALUES (?1, ?2) ON CONFLICT(installation) DO UPDATE SET groups = excluded.groups", params![inst, groups])
            .map_err(e)?;
        Ok(())
    }

    /// Pairs (JSON) alone; None removes them.
    pub fn set_pairs(&self, inst: &str, pairs: Option<&str>) -> Result<(), String> {
        self.db
            .execute("INSERT INTO layout(installation, pairs) VALUES (?1, ?2) ON CONFLICT(installation) DO UPDATE SET pairs = excluded.pairs", params![inst, pairs])
            .map_err(e)?;
        Ok(())
    }

    /// The cell types of some places at once (None removes one); the other places keep theirs.
    pub fn change_cell_types(&self, inst: &str, changes: &BTreeMap<u8, Option<String>>) -> Result<(), String> {
        self.atomic(|s| {
            for (a, c) in changes {
                s.set_cell_type(inst, *a, c.as_deref())?;
            }
            Ok(())
        })
    }

    /// Everything of the installation's settings.
    pub fn settings(&self, inst: &str) -> Result<Settings, String> {
        let (groups, pairs) = self.layout(inst)?;
        Ok(Settings { cell_types: self.cell_types(inst)?.into_iter().collect(), groups, pairs, diagnosis: self.diagnosis(inst)?, notifications: self.notifications(inst)?,
            devices: self.devices(inst)?, wiring: self.wiring(inst)?, mqtt: self.mqtt(inst)?, packs: self.packs(inst)?,
        })
    }

    /// Add settings without overwriting: what the installation has already stays; what of `add` was not taken comes
    /// back (for the log of the move).
    fn add_settings(&self, inst: &str, add: &Settings) -> Result<Settings, String> {
        let have = self.settings(inst)?;
        let mut kept = Settings::default();
        for (a, c) in &add.cell_types {
            match have.cell_types.get(a) {
                Some(h) if h != c => {
                    kept.cell_types.insert(*a, c.clone());
                }
                Some(_) => {}
                None => self.set_cell_type(inst, *a, Some(c))?,
            }
        }
        // None: taken (or nothing to take); Some: the source's value, not taken
        fn pick(mine: &Option<String>, theirs: &Option<String>) -> (bool, Option<String>) {
            match (mine, theirs) {
                (None, Some(_)) => (true, None),
                (Some(m), Some(t)) if m != t => (false, Some(t.clone())),
                _ => (false, None),
            }
        }
        let (take, k) = pick(&have.groups, &add.groups);
        if take {
            self.set_groups(inst, add.groups.as_deref())?;
        }
        kept.groups = k;
        let (take, k) = pick(&have.pairs, &add.pairs);
        if take {
            self.set_pairs(inst, add.pairs.as_deref())?;
        }
        kept.pairs = k;
        let (take, k) = pick(&have.diagnosis, &add.diagnosis);
        if let (true, Some(d)) = (take, &add.diagnosis) {
            self.set_diagnosis(inst, d)?;
        }
        kept.diagnosis = k;
        let (take, k) = pick(&have.notifications, &add.notifications);
        if take {
            self.set_notifications(inst, add.notifications.as_deref())?;
        }
        kept.notifications = k;
        let (take, k) = pick(&have.wiring, &add.wiring);
        if take {
            self.set_wiring(inst, add.wiring.as_deref())?;
        }
        kept.wiring = k;
        let (take, k) = pick(&have.mqtt, &add.mqtt);
        if take {
            self.set_mqtt(inst, add.mqtt.as_deref())?;
        }
        kept.mqtt = k;
        // an export's value only when it is well-formed; a malformed one is neither taken nor named
        let theirs = add.packs.clone().filter(|t| valid_packs(t));
        let (take, k) = pick(&have.packs, &theirs);
        if take {
            self.set_packs(inst, theirs.as_deref())?;
        }
        kept.packs = k;
        // devices by content, as `devices_conflict` sees them: a stored but empty value takes the source's
        match (devices_content(&have.devices), devices_content(&add.devices)) {
            (None, Some(_)) => self.set_devices(inst, add.devices.as_deref())?,
            (Some(m), Some(t)) if m != t => kept.devices = add.devices.clone(),
            _ => {}
        }
        Ok(kept)
    }

    fn log_move(&self, kind: &str, source: &str, target: &str, detail: &serde_json::Value, now: i64) -> Result<(), String> {
        self.db
            .execute("INSERT INTO moves(at, kind, source, target, detail) VALUES (?1, ?2, ?3, ?4, ?5)", params![now, kind, source, target, detail.to_string()])
            .map_err(e)?;
        Ok(())
    }

    /// The installation an old site key (endpoint text) moves into: created on first use, named after the endpoint and
    /// marked „übernommen“; never linked to the endpoint (the same adapter may have served two banks). None: moved
    /// before and that installation is gone (deleted).
    pub fn legacy_installation(&self, source: &str, now: i64) -> Result<Option<String>, String> {
        self.atomic(|s| {
            let done: Option<String> = s.db.query_row("SELECT installation FROM legacy_sources WHERE source = ?1", [source], |r| r.get(0)).optional().map_err(e)?;
            if let Some(id) = done {
                return Ok(s.installation(&id).is_ok().then_some(id));
            }
            let names: Vec<String> = s.installations()?.into_iter().map(|i| i.name).collect();
            let base = if source.trim().is_empty() { "–".to_string() } else { source.trim().to_string() };
            let name = (1..)
                .map(|n| if n == 1 { base.clone() } else { format!("{base} ({n})") })
                .find(|n| valid_name(n, names.iter().map(String::as_str)).is_ok())
                .unwrap_or(base);
            let id = new_id(now);
            s.db.execute("INSERT INTO installations(id, name, control, created, legacy) VALUES (?1, ?2, NULL, ?3, ?4)", params![id, name, now, source]).map_err(e)?;
            s.db.execute("INSERT INTO legacy_sources(source, installation, at) VALUES (?1, ?2, ?3)", params![source, id, now]).map_err(e)?;
            Ok(Some(id))
        })
    }

    /// The settings of an old site key into its installation (adds, never overwrites), with the log of the move.
    pub fn finish_legacy(&self, source: &str, inst: &str, settings: &Settings, history: serde_json::Value, snapshots: serde_json::Value, now: i64) -> Result<(), String> {
        self.atomic(|s| {
            let kept = s.add_settings(inst, settings)?;
            let detail = serde_json::json!({ "history": history, "snapshots": snapshots, "settings": settings, "not_taken": kept });
            s.log_move("legacy", source, inst, &detail, now)
        })
    }

    /// Parameter blocks of the old recording (board unclear), each once: a repeated move adds nothing.
    pub fn import_snapshots(&self, inst: &str, rows: &[crate::history::OldSnapshot]) -> Result<usize, String> {
        self.atomic(|s| {
            let mut n = 0;
            for (address, at, kind, block) in rows {
                n += s
                    .db
                    .execute(
                        "INSERT INTO param_snapshots(installation, address, bms_serial, at, kind, block) SELECT ?1, ?2, NULL, ?3, ?4, ?5
                         WHERE NOT EXISTS(SELECT 1 FROM param_snapshots WHERE installation = ?1 AND address = ?2 AND at = ?3 AND kind = ?4 AND block = ?5)",
                        params![inst, address, at, kind, block],
                    )
                    .map_err(e)?;
            }
            Ok(n)
        })
    }

    /// Whether both installations have devices and they differ. A merge then stops: the recording would move into the
    /// target and be computed with the target's balancers and assignments, the source's would be lost.
    pub fn devices_differ(&self, a: &str, b: &str) -> Result<bool, String> {
        Ok(devices_conflict(&self.settings(a)?.devices, &self.settings(b)?.devices))
    }

    /// Merge `source` into `target`: everything it owns moves over; settings add, never overwrite (the target's win,
    /// the source's values are kept in the log of the move); then `source` is gone. `history`: what the merge of the
    /// recording did, for the log.
    pub fn merge(&self, source: &str, target: &str, history: serde_json::Value, now: i64) -> Result<serde_json::Value, String> {
        if source == target {
            return Err("merge-self".into());
        }
        self.atomic(|s| {
            let (src, dst) = (s.installation(source)?, s.installation(target)?);
            // an unfinished import resumes into its stored target: neither side may change under it
            if s.import_open_for(source)? || s.import_open_for(target)? {
                return Err("installation-busy".into());
            }
            if s.devices_differ(source, target)? {
                return Err("merge-devices-differ".into());
            }
            let kept = s.add_settings(target, &s.settings(source)?)?;
            let mut moved = serde_json::Map::new();
            // A recording merged from the other installation can be newer than the winning
            // board's local start. Neither timeline proves who owned a shared place.
            s.db.execute(
                "UPDATE boards SET occupied_since = NULL WHERE installation IN (?1, ?2)
                 AND address IN (SELECT address FROM boards WHERE installation = ?1 INTERSECT SELECT address FROM boards WHERE installation = ?2)",
                params![source, target],
            ).map_err(e)?;
            // the outcomes of the source's flashes move with their logs
            for table in ["boards", "param_snapshots", "logs", "flash_outcome", "import_status"] {
                let n = s.db.execute(&format!("UPDATE {table} SET installation = ?2 WHERE installation = ?1"), params![source, target]).map_err(e)?;
                moved.insert(table.into(), n.into());
            }
            // archived history: a record both sides kept once (the same pack read under both) stays one row
            let n = s
                .db
                .execute(
                    "INSERT INTO bms_records(installation, address, bms_serial, record, read_at) SELECT ?2, address, bms_serial, record, read_at FROM bms_records r
                     WHERE installation = ?1 AND NOT EXISTS(SELECT 1 FROM bms_records WHERE installation = ?2 AND address = r.address AND bms_serial IS r.bms_serial AND record = r.record)
                     ORDER BY id",
                    params![source, target],
                )
                .map_err(e)?;
            s.db.execute("DELETE FROM bms_records WHERE installation = ?1", [source]).map_err(e)?;
            moved.insert("bms_records".into(), n.into());
            s.db.execute("UPDATE legacy_sources SET installation = ?2 WHERE installation = ?1", params![source, target]).map_err(e)?;
            // a pending record's owner moves with the source's endpoints
            s.db.execute("UPDATE bootloader_pending SET installation = ?2 WHERE installation = ?1", params![source, target]).map_err(e)?;
            for ep in &src.endpoints {
                s.db.execute("INSERT OR IGNORE INTO installation_links(installation, endpoint) VALUES (?1, ?2)", params![target, ep]).map_err(e)?;
            }
            if dst.control.is_none() && src.control.is_some() {
                s.db.execute("UPDATE installations SET control = (SELECT control FROM installations WHERE id = ?1) WHERE id = ?2", params![source, target]).map_err(e)?;
            }
            let master_not_taken = match (&dst.master_serial, &src.master_serial) {
                (None, Some(_)) => {
                    s.db.execute("UPDATE master_serial SET installation = ?2 WHERE installation = ?1", params![source, target]).map_err(e)?;
                    None
                }
                (Some(d), Some(m)) if d != m => Some(m.clone()),
                _ => None,
            };
            // the newer master read counts (a marker seen on stays in the banner)
            s.db.execute(
                "INSERT OR REPLACE INTO master_read(installation, data, marker_on, at) SELECT ?2, data, marker_on, at FROM master_read m WHERE installation = ?1
                 AND NOT EXISTS(SELECT 1 FROM master_read WHERE installation = ?2 AND at >= m.at)",
                params![source, target],
            )
            .map_err(e)?;
            s.db.execute(
                "UPDATE installations SET last_connect = (SELECT MAX(last_connect) FROM installations WHERE id IN (?1, ?2)) WHERE id = ?2",
                params![source, target],
            )
            .map_err(e)?;
            for sql in [
                "DELETE FROM installation_links WHERE installation = ?1",
                "DELETE FROM master_serial WHERE installation = ?1",
                "DELETE FROM master_read WHERE installation = ?1",
                "DELETE FROM place WHERE installation = ?1",
                "DELETE FROM layout WHERE installation = ?1",
                "DELETE FROM diagnosis WHERE installation = ?1",
                "DELETE FROM notifications WHERE installation = ?1",
                "DELETE FROM devices WHERE installation = ?1",
                "DELETE FROM wiring WHERE installation = ?1",
                "DELETE FROM mqtt WHERE installation = ?1",
                "DELETE FROM packs WHERE installation = ?1",
                // a version proof and a halted master's slave count belong to the source's places and master: not taken
                "DELETE FROM patch_proof WHERE installation = ?1",
                "DELETE FROM maint_expected WHERE installation = ?1",
                "DELETE FROM hard_stop_seen WHERE installation = ?1",
                // the firmware seen belongs to the source's boards and places: not taken
                "DELETE FROM firmware_seen WHERE installation = ?1",
                "DELETE FROM installations WHERE id = ?1",
            ] {
                s.db.execute(sql, [source]).map_err(e)?;
            }
            let detail = serde_json::json!({ "source_name": src.name, "moved": moved, "history": history, "not_taken": kept, "master_serial_not_taken": master_not_taken });
            s.log_move("merge", source, target, &detail, now)?;
            Ok(detail)
        })
    }

    /// The newest block (read or written) of every place: of the current board if there is one, else the newest at all.
    pub fn latest_snapshots(&self, inst: &str) -> Result<Vec<StoredSnapshot>, String> {
        let mut stmt = self.db.prepare("SELECT DISTINCT address FROM param_snapshots WHERE installation = ?1 ORDER BY address").map_err(e)?;
        let addresses = stmt.query_map([inst], |r| r.get::<_, u8>(0)).map_err(e)?.collect::<rusqlite::Result<Vec<_>>>().map_err(e)?;
        let mut out = vec![];
        for a in addresses {
            let all = self.snapshots_at(inst, a, "")?;
            let shown = |x: &StoredSnapshot| x.kind == "read" || x.kind == "written";
            let Some(i) = all.iter().position(|x| shown(x) && x.board == "current").or(all.iter().position(shown)) else { continue };
            let mut x = all[i].clone();
            x.switches_unconfirmed = x.kind == "read" && switches_unconfirmed(&x, &all[i + 1..]);
            out.push(x);
        }
        Ok(out)
    }

    /// The blocks of a place, newest first, each with its board.
    fn snapshots_at(&self, inst: &str, address: u8, filter: &str) -> Result<Vec<StoredSnapshot>, String> {
        let board = self.current_board(inst, address)?;
        let sql = format!("SELECT id, bms_serial, at, kind, block, patch FROM param_snapshots WHERE installation = ?1 AND address = ?2 {filter} ORDER BY at DESC, id DESC");
        let mut stmt = self.db.prepare(&sql).map_err(e)?;
        let rows = stmt
            .query_map(params![inst, address], |r| {
                let serial: Option<String> = r.get(1)?;
                Ok(StoredSnapshot { id: r.get(0)?, address, board: board_of(serial.as_deref(), board.as_ref()), bms_serial: serial, at: r.get(2)?, kind: r.get(3)?, block: r.get(4)?, switches_unconfirmed: false, patch: r.get(5)? })
            })
            .map_err(e)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(e)
    }

    /// The last write at a place and the block it replaced (the read right before it), for „Vorherigen Stand“. Blocks
    /// of an earlier board at the place do not count.
    /// A CAN column identifies its board explicitly. Until it matches the stored board, no history belongs to it.
    pub fn last_write(&self, inst: &str, address: u8, expected: Option<&str>) -> Result<LastWrite, String> {
        if let Some(serial) = expected {
            if self.current_board(inst, address)?.is_none_or(|b| b.bms_serial != serial) {
                return Ok(LastWrite::default());
            }
        }
        let rows: Vec<StoredSnapshot> = self.snapshots_at(inst, address, "")?.into_iter()
            .filter(|x| x.board == "current" || (expected.is_none() && x.board == "unclear")).collect();
        let Some(w) = rows.iter().position(|x| x.kind == "written") else { return Ok(LastWrite::default()) };
        // the newest read before the write that no refused write follows: after RTN 06 a read shows the refused
        // block's switches live in RAM, not the stored state
        let mut previous = None;
        for x in &rows[w + 1..] {
            match x.kind.as_str() {
                "read" if previous.is_none() => previous = Some(x.block.clone()),
                "refused" => previous = None,
                "written" => break,
                _ => {}
            }
        }
        Ok(LastWrite { at: Some(rows[w].at), previous })
    }

    /// A new firmware log of an installation (None: no installation known) in the index.
    pub fn add_log(&self, inst: Option<&str>, address: Option<u8>, kind: &str, release: Option<&str>, file: &str, now: i64) -> Result<i64, String> {
        self.db
            .execute("INSERT INTO logs(installation, address, at, kind, release, file) VALUES (?1, ?2, ?3, ?4, ?5, ?6)", params![inst, address, now, kind, release, file])
            .map_err(e)?;
        Ok(self.db.last_insert_rowid())
    }

    /// What came of an installation-bound flash (step 17), for its own log row only: the row must be this
    /// installation's log at this address; its time is taken from it. True: kept.
    pub fn put_outcome(&self, o: &FlashOutcome) -> Result<bool, String> {
        let (params, switches) = check_json(&o.check);
        let n = self
            .db
            .execute(
                "INSERT OR REPLACE INTO flash_outcome(log, installation, address, log_at, attempt, run, run_stop, erase_sent, transfer_ok, stage, pending, identity, board,
                   verdict, params, switches, charge, soc_delta, full_delta, cycles_delta, proof)
                 SELECT id, installation, address, at, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20 FROM logs
                 WHERE id = ?1 AND installation = ?2 AND address = ?3",
                params![
                    o.log, o.installation, o.address, o.attempt as i64, o.run.map(|r| r as i64), o.run_stop, o.erase_sent, o.transfer_ok, o.stage, o.pending, o.identity,
                    o.check.board, o.check.verdict, params, switches, o.check.charge, o.soc_delta, o.full_delta, o.cycles_delta, o.proof
                ],
            )
            .map_err(e)?;
        Ok(n == 1)
    }

    /// A later post-flash check of the same attempt (`log`, `installation`, `address` and `attempt` must all match).
    /// True: kept.
    pub fn put_recheck(&self, log: i64, inst: &str, address: u8, attempt: u64, r: &OutcomeCheck, now: i64) -> Result<bool, String> {
        let (params, switches) = check_json(r);
        // a comparison replaces the kept one when it decides ("same", "differs") or the kept one does not (`postReread`);
        // the identity check when it is conclusive or none is kept
        let n = self
            .db
            .execute(
                "UPDATE flash_outcome SET recheck_at = ?5,
                   recheck_identity = CASE WHEN ?6 IN ('match', 'mismatch') OR recheck_identity IS NULL THEN ?6 ELSE recheck_identity END,
                   recheck_identity_at = CASE WHEN ?6 IN ('match', 'mismatch') OR recheck_identity IS NULL THEN ?5 ELSE recheck_identity_at END,
                   recheck_verdict_at = CASE WHEN ?7 IN ('same', 'differs') OR recheck_verdict IS NULL OR recheck_verdict NOT IN ('same', 'differs') THEN ?5 ELSE recheck_verdict_at END,
                   recheck_params = CASE WHEN ?7 IN ('same', 'differs') OR recheck_verdict IS NULL OR recheck_verdict NOT IN ('same', 'differs') THEN ?8 ELSE recheck_params END,
                   recheck_switches = CASE WHEN ?7 IN ('same', 'differs') OR recheck_verdict IS NULL OR recheck_verdict NOT IN ('same', 'differs') THEN ?9 ELSE recheck_switches END,
                   recheck_charge = CASE WHEN ?7 IN ('same', 'differs') OR recheck_verdict IS NULL OR recheck_verdict NOT IN ('same', 'differs') THEN ?10 ELSE recheck_charge END,
                   recheck_verdict = CASE WHEN ?7 IN ('same', 'differs') OR recheck_verdict IS NULL OR recheck_verdict NOT IN ('same', 'differs') THEN ?7 ELSE recheck_verdict END
                 WHERE log = ?1 AND installation = ?2 AND address = ?3 AND attempt = ?4
                   AND EXISTS(SELECT 1 FROM logs WHERE id = ?1 AND installation = ?2 AND address = ?3 AND at = flash_outcome.log_at)",
                params![log, inst, address, attempt as i64, now, r.identity, r.verdict, params, switches, r.charge],
            )
            .map_err(e)?;
        Ok(n == 1)
    }

    /// The log's result, then its outcome: the result is kept whatever becomes of the outcome (its error is returned
    /// apart and only logged by the caller).
    pub fn finish_log(&self, id: i64, result: &str, outcome: Option<&FlashOutcome>) -> Result<Option<String>, String> {
        self.set_log_result(id, result)?;
        Ok(match outcome.map(|o| self.put_outcome(o)) {
            Some(Err(err)) => Some(err),
            Some(Ok(false)) => Some("flash outcome: no such log".into()),
            _ => None,
        })
    }

    pub fn set_log_result(&self, id: i64, result: &str) -> Result<(), String> {
        self.db.execute("UPDATE logs SET result = ?2 WHERE id = ?1", params![id, result]).map_err(e)?;
        Ok(())
    }

    /// The file names in the index that belong to an installation (the others are listed „ohne Anlage“).
    pub fn assigned_logs(&self) -> Result<std::collections::HashSet<String>, String> {
        let mut stmt = self.db.prepare("SELECT file FROM logs WHERE installation IS NOT NULL").map_err(e)?;
        let rows = stmt.query_map([], |r| r.get(0)).map_err(e)?.collect::<rusqlite::Result<_>>();
        rows.map_err(e)
    }

    fn logs_of(&self, inst: &str) -> Result<Vec<LogEntry>, String> {
        let mut stmt = self.db.prepare("SELECT id, address, at, kind, release, result, file FROM logs WHERE installation = ?1 ORDER BY at DESC, id DESC").map_err(e)?;
        let rows = stmt
            .query_map([inst], |r| Ok(LogEntry { id: r.get(0)?, address: r.get(1)?, at: r.get(2)?, kind: r.get(3)?, release: r.get(4)?, result: r.get(5)?, file: r.get(6)? }))
            .map_err(e)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(e)
    }

    /// Per place: boards, cell type, newest parameter block, last flash; and what the installation owns here.
    pub fn overview(&self, inst: &str) -> Result<Overview, String> {
        self.installation(inst)?;
        let count = |sql: &str| -> Result<i64, String> { self.db.query_row(sql, [inst], |r| r.get(0)).map_err(e) };
        let (groups, pairs) = self.layout(inst)?;
        let counts = Counts {
            boards: count("SELECT COUNT(*) FROM boards WHERE installation = ?1")?,
            places: count("SELECT COUNT(*) FROM place WHERE installation = ?1")?,
            snapshots: count("SELECT COUNT(*) FROM param_snapshots WHERE installation = ?1")?,
            bms_records: count("SELECT COUNT(*) FROM bms_records WHERE installation = ?1")?,
            logs: count("SELECT COUNT(*) FROM logs WHERE installation = ?1")?,
            layout: groups.is_some() || pairs.is_some(),
            diagnosis: self.diagnosis(inst)?.is_some(),
        };
        let mut stmt = self
            .db
            .prepare(
                "SELECT address FROM boards WHERE installation = ?1 UNION SELECT address FROM place WHERE installation = ?1
                 UNION SELECT address FROM param_snapshots WHERE installation = ?1 UNION SELECT address FROM bms_records WHERE installation = ?1
                 UNION SELECT address FROM logs WHERE installation = ?1 AND address IS NOT NULL
                 ORDER BY 1",
            )
            .map_err(e)?;
        let addresses = stmt.query_map([inst], |r| r.get::<_, u8>(0)).map_err(e)?.collect::<rusqlite::Result<Vec<_>>>().map_err(e)?;
        let cells: BTreeMap<u8, String> = self.cell_types(inst)?.into_iter().collect();
        let snaps = self.latest_snapshots(inst)?;
        let logs = self.logs_of(inst)?;
        let places = addresses
            .into_iter()
            .map(|a| {
                Ok(PlaceView {
                    address: a,
                    boards: self.boards(inst, a)?,
                    cell_type: cells.get(&a).cloned(),
                    snapshot: snaps.iter().find(|x| x.address == a).cloned(),
                    flash: logs.iter().find(|l| l.address == Some(a) && l.kind == "flash").cloned(),
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        Ok(Overview { places, counts })
    }

    /// Diagnosis settings (JSON).
    pub fn set_diagnosis(&self, inst: &str, data: &str) -> Result<(), String> {
        self.db.execute("INSERT OR REPLACE INTO diagnosis(installation, data) VALUES (?1, ?2)", params![inst, data]).map_err(e)?;
        Ok(())
    }

    pub fn clear_diagnosis(&self, inst: &str) -> Result<(), String> {
        self.db.execute("DELETE FROM diagnosis WHERE installation = ?1", [inst]).map_err(e)?;
        Ok(())
    }

    pub fn diagnosis(&self, inst: &str) -> Result<Option<String>, String> {
        self.db.query_row("SELECT data FROM diagnosis WHERE installation = ?1", [inst], |r| r.get(0)).optional().map_err(e)
    }

    /// Notification settings (JSON); None removes them.
    pub fn set_notifications(&self, inst: &str, data: Option<&str>) -> Result<(), String> {
        match data {
            Some(d) => self.db.execute("INSERT OR REPLACE INTO notifications(installation, data) VALUES (?1, ?2)", params![inst, d]),
            None => self.db.execute("DELETE FROM notifications WHERE installation = ?1", [inst]),
        }
        .map_err(e)?;
        Ok(())
    }

    pub fn notifications(&self, inst: &str) -> Result<Option<String>, String> {
        self.db.query_row("SELECT data FROM notifications WHERE installation = ?1", [inst], |r| r.get(0)).optional().map_err(e)
    }

    /// Device settings (JSON); None removes them.
    pub fn set_devices(&self, inst: &str, data: Option<&str>) -> Result<(), String> {
        match data {
            Some(d) => self.db.execute("INSERT OR REPLACE INTO devices(installation, data) VALUES (?1, ?2)", params![inst, d]),
            None => self.db.execute("DELETE FROM devices WHERE installation = ?1", [inst]),
        }
        .map_err(e)?;
        Ok(())
    }

    pub fn set_wiring(&self, inst: &str, data: Option<&str>) -> Result<(), String> {
        match data {
            Some(d) => self.db.execute("INSERT OR REPLACE INTO wiring(installation, data) VALUES (?1, ?2)", params![inst, d]),
            None => self.db.execute("DELETE FROM wiring WHERE installation = ?1", [inst]),
        }
        .map(|_| ())
        .map_err(e)
    }

    pub fn set_mqtt(&self, inst: &str, data: Option<&str>) -> Result<(), String> {
        match data {
            Some(d) => self.db.execute("INSERT OR REPLACE INTO mqtt(installation, data) VALUES (?1, ?2)", params![inst, d]),
            None => self.db.execute("DELETE FROM mqtt WHERE installation = ?1", [inst]),
        }
        .map(|_| ())
        .map_err(e)
    }

    /// Refuses a malformed selection (`valid_packs`).
    pub fn set_packs(&self, inst: &str, data: Option<&str>) -> Result<(), String> {
        match data {
            Some(d) if !valid_packs(d) => return Err(format!("invalid pack selection {d}")),
            Some(d) => self.db.execute("INSERT OR REPLACE INTO packs(installation, data) VALUES (?1, ?2)", params![inst, d]),
            None => self.db.execute("DELETE FROM packs WHERE installation = ?1", [inst]),
        }
        .map(|_| ())
        .map_err(e)
    }

    /// The pack selection an earlier version remembered, stored only if the installation has none yet (one statement,
    /// so a value saved meanwhile is never replaced). The selection in force comes back.
    pub fn init_packs(&self, inst: &str, data: &str) -> Result<Option<String>, String> {
        if !valid_packs(data) {
            return Err(format!("invalid pack selection {data}"));
        }
        self.db.execute("INSERT OR IGNORE INTO packs(installation, data) VALUES (?1, ?2)", params![inst, data]).map_err(e)?;
        self.packs(inst)
    }

    pub fn packs(&self, inst: &str) -> Result<Option<String>, String> {
        self.db.query_row("SELECT data FROM packs WHERE installation = ?1", [inst], |r| r.get(0)).optional().map_err(e)
    }

    pub fn mqtt(&self, inst: &str) -> Result<Option<String>, String> {
        self.db.query_row("SELECT data FROM mqtt WHERE installation = ?1", [inst], |r| r.get(0)).optional().map_err(e)
    }

    pub fn wiring(&self, inst: &str) -> Result<Option<String>, String> {
        self.db.query_row("SELECT data FROM wiring WHERE installation = ?1", [inst], |r| r.get(0)).optional().map_err(e)
    }

    pub fn devices(&self, inst: &str) -> Result<Option<String>, String> {
        self.db.query_row("SELECT data FROM devices WHERE installation = ?1", [inst], |r| r.get(0)).optional().map_err(e)
    }
}

/// A `devices` setting with content: definitions or assignments. None, an unreadable or an empty one (no
/// definitions, no assignments) is None: the one definition of empty for the conflict check and for taking settings.
fn devices_content(x: &Option<String>) -> Option<serde_json::Value> {
    x.as_deref().and_then(|t| serde_json::from_str::<serde_json::Value>(t).ok()).filter(|v| {
        let defs = v["defs"].as_array().is_some_and(|d| !d.is_empty());
        let assign = v["assign"].as_object().is_some_and(|m| m.values().any(|l| l.as_array().is_some_and(|l| !l.is_empty())));
        defs || assign
    })
}

/// Two `devices` settings that cannot both hold after a merge: both have content (`devices_content`) and they differ.
pub fn devices_conflict(a: &Option<String>, b: &Option<String>) -> bool {
    matches!((devices_content(a), devices_content(b)), (Some(x), Some(y)) if x != y)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn temp(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("openbms-maint-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("maintenance.sqlite")
    }

    #[test]
    fn the_reader_crate_knows_this_layout() {
        assert_eq!(openbms_read::schema::MAINT_USER_VERSION, MIGRATIONS.len() as i64);
    }

    /// The reader reads the cell model of a place as the app stores it (an assignment as JSON, `installations.rs`).
    #[test]
    fn the_reader_reads_the_stored_cell_assignment() {
        let s = Store::open(&temp("reader-cells")).unwrap();
        let i = s.create_installation("A", None, vec![]).unwrap();
        s.set_cell_type(&i.id, 1, Some(&serde_json::json!({ "cell": "model-a", "parallel": 2 }).to_string())).unwrap();
        assert_eq!(openbms_read::store::cell_types(&s.db, &i.id).unwrap(), vec![(1, "model-a".to_string())]);
    }

    /// Every table of the reader crate's fixture exists here with the same columns, so its tests read the real layout.
    #[test]
    fn the_reader_fixture_matches_the_writer() {
        let path = temp("fixture-layout");
        drop(Store::open(&path).unwrap());
        let fx = temp("fixture-layout-reader");
        drop(openbms_read::fixture::maintenance(&fx));
        let (real, ours) = (crate::migrate::layout_of(&path), crate::migrate::layout_of(&fx));
        for (table, cols) in &ours {
            assert_eq!(real.get(table), Some(cols), "table {table}");
        }
    }

    #[test]
    fn recovery_retires_all_ambiguous_image_evidence_atomically() {
        let s = Store::open(&temp("recovery-evidence")).unwrap();
        let serial = "SYN-SHARED";
        let value = SerialValue::Set { value: serial.into(), truncated: false };
        let (a, b) = (s.create_installation("A", None, vec![]).unwrap(), s.create_installation("B", None, vec![]).unwrap());
        // what each board was seen running: a proven identity at A, a negative at B
        let seen = |inst: &str| s.db.query_row("SELECT ext_state, oem_major, image_at FROM firmware_seen WHERE installation = ?1 AND address = 2", [inst], |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, Option<i64>>(1)?, r.get::<_, Option<i64>>(2)?))).unwrap();
        for (inst, state) in [(&a.id, "proven"), (&b.id, "negative")] {
            s.board_seen(inst, 2, &value, &SerialValue::NoAnswer, 1).unwrap();
            s.set_patch_proof(inst, 2, serial, "old", "flash", 1).unwrap();
            s.note_hard_stop(inst, 2, 1).unwrap();
            let board = s.firmware_board(inst, 2, serial).unwrap().unwrap();
            let ext = if state == "proven" { openbms_read::catalog::ExtSeen::Proven(openbms_proto::ExtInfo::parse(&[0x45, 0x58, 0x54, 0x05, 0x10, 0x06, 0x0D, 0x01, 0x06, 0x08, 0xDF, 0xEC, 0x54, 0x1B, 0xB3, 0x19, 0xD0, 0x39, 0xFE, 0x00, 0x7F]).unwrap()) } else { openbms_read::catalog::ExtSeen::Negative(None) };
            s.put_firmware_ext(inst, 2, board, &ext, 1, 1, "pack_probe").unwrap();
            s.put_firmware_oem(inst, 2, board, Some((16, 6)), None, 1, 1, "scan").unwrap();
        }
        let key = "serial:/dev/example";
        let record = s.add_pending(key, crate::maint::RECOVERY_PACK, "new", None, 2).unwrap();
        s.db.execute_batch("CREATE TRIGGER fail_evidence BEFORE DELETE ON hard_stop_seen BEGIN SELECT RAISE(ABORT, 'evidence write failed'); END;").unwrap();
        let finish = || s.finish_recovery(record, key, Some((2, serial, Some("new"))), "recovered", 3);
        assert!(finish().unwrap_err().contains("evidence write failed"));
        assert!(s.patch_proof(&a.id, 2).unwrap().is_some());
        assert_eq!(seen(&a.id), (Some("proven".into()), Some(16), None), "rolled back with the rest");
        assert_eq!(s.all_pending().unwrap().len(), 1);
        s.db.execute_batch("DROP TRIGGER fail_evidence").unwrap();
        assert_eq!(finish().unwrap(), (true, false, true), "both places must be reported as ambiguous, no proof stored");
        for inst in [&a.id, &b.id] {
            assert!(s.patch_proof(inst, 2).unwrap().is_none());
            assert!(s.hard_stops(inst).unwrap().is_empty());
            // neither the old proven nor the old negative identity survives the recovery
            assert_eq!(seen(inst), (None, None, Some(3)));
        }
        let unowned: i64 = s.db.query_row("SELECT COUNT(*) FROM bootloader_pending WHERE installation IS NOT NULL", [], |r| r.get(0)).unwrap();
        assert_eq!(unowned, 0, "a recovery record stays unowned");
        // one owner: the replacement proof carries the boundary's own time (the reader counts it, inclusive)
        let c = s.create_installation("C", None, vec![]).unwrap();
        let one = SerialValue::Set { value: "SYN-ONE".into(), truncated: false };
        s.board_seen(&c.id, 4, &one, &SerialValue::NoAnswer, 1).unwrap();
        assert!(s.replace_image_evidence(&[(c.id.clone(), 4)], Some(("SYN-ONE", "EMU1101-EXT Full 1.6.8")), 9).unwrap());
        let image_at: i64 = s.db.query_row("SELECT image_at FROM firmware_seen WHERE installation = ?1 AND address = 4", [&c.id], |r| r.get(0)).unwrap();
        assert_eq!((image_at, s.patch_proof(&c.id, 4).unwrap().unwrap().at), (9, 9));
        assert!(s.all_pending().unwrap().is_empty());
    }

    #[test]
    fn recovery_replaces_the_identified_boards_proof_and_settles_its_pending_record() {
        let s = Store::open(&temp("recovery-proof")).unwrap();
        let inst = s.create_installation("A", None, vec![]).unwrap();
        let serial = "SYN-ONE";
        let key = "serial:/dev/example";
        s.board_seen(&inst.id, 3, &SerialValue::Set { value: serial.into(), truncated: false }, &SerialValue::NoAnswer, 1).unwrap();
        for release in [Some("verified build"), None] {
            s.set_patch_proof(&inst.id, 3, serial, "old", "user", 1).unwrap();
            s.note_hard_stop(&inst.id, 3, 1).unwrap();
            s.add_pending(key, 3, "old", Some(serial), 2).unwrap();
            let record = s.add_pending(key, crate::maint::RECOVERY_PACK, "new", None, 2).unwrap();
            assert_eq!(s.finish_recovery(record, key, Some((3, serial, release)), "recovered", 3).unwrap(), (false, release.is_some(), true));
            assert_eq!(s.patch_proof(&inst.id, 3).unwrap().map(|p| p.release), release.map(String::from));
            assert!(s.hard_stops(&inst.id).unwrap().is_empty());
            assert!(s.all_pending().unwrap().is_empty());
        }
    }

    #[test]
    fn board_provenance_gone_and_checked_snapshots() {
        let s = Store::open(&temp("provenance")).unwrap();
        let a = s.create_installation("A", None, vec![]).unwrap();
        let set = |v: &str| SerialValue::Set { value: v.into(), truncated: false };
        let none = SerialValue::NoAnswer;
        let canon = |s: &Store, adr: u8| s.current_refs(&a.id).unwrap().into_iter().find(|r| r.address == adr).and_then(|r| r.canonical);
        // a new row takes the read's provenance; without it (import, older code) it stays unknown
        s.board_seen_canonical(&a.id, 1, &set("SYN-1"), &none, true, 10).unwrap();
        s.board_seen(&a.id, 2, &set("SYN-2"), &none, 10).unwrap();
        s.board_seen_canonical(&a.id, 3, &set("SYN-3"), &none, false, 10).unwrap();
        assert_eq!((canon(&s, 1), canon(&s, 2), canon(&s, 3)), (Some(true), None, Some(false)));
        // an existing row is never raised by a read, only by a confirmation of its current serial
        s.board_seen_canonical(&a.id, 2, &set("SYN-2"), &none, true, 11).unwrap();
        assert_eq!(canon(&s, 2), None);
        assert!(!s.confirm_canonical(&a.id, 2, "SYN-X").unwrap());
        assert!(s.confirm_canonical(&a.id, 2, "SYN-2").unwrap());
        assert_eq!(canon(&s, 2), Some(true));
        // a rename by the app takes the provenance of its raw read-back
        s.board_written_canonical(&a.id, 1, &set("SYN-1"), &set("SYN-1B"), false, 12).unwrap();
        assert_eq!((s.current_board(&a.id, 1).unwrap().unwrap().bms_serial.as_str(), canon(&s, 1)), ("SYN-1B", Some(false)));
        // gone: only the checked row with its time; the place has no current board then, a new read brings one back
        let r = s.current_refs(&a.id).unwrap().into_iter().find(|r| r.address == 3).unwrap();
        assert!(!s.board_gone(&a.id, 3, r.id, Some(9), 20).unwrap(), "another time: taken over meanwhile");
        assert!(s.board_gone(&a.id, 3, r.id, r.current_at, 20).unwrap());
        assert!(s.current_board(&a.id, 3).unwrap().is_none());
        assert!(!s.board_gone(&a.id, 3, r.id, r.current_at, 21).unwrap(), "once");
        assert_eq!(s.boards(&a.id, 3).unwrap().len(), 1, "its history stays");
        s.board_seen(&a.id, 3, &set("SYN-3"), &none, 30).unwrap();
        assert_eq!(s.current_board(&a.id, 3).unwrap().map(|b| b.bms_serial), Some("SYN-3".into()));
        // a snapshot with the checked serial, not the place's newest board
        s.add_param_snapshot_serial(&a.id, 1, "SYN-CHECKED", SnapshotKind::Read, &[1, 2], 40).unwrap();
        let serial: Option<String> = s.db.query_row("SELECT bms_serial FROM param_snapshots ORDER BY id DESC LIMIT 1", [], |r| r.get(0)).unwrap();
        assert_eq!(serial.as_deref(), Some("SYN-CHECKED"));
    }

    #[test]
    fn endpoint_keys_name_the_physical_endpoint() {
        assert_eq!(endpoint_key(true, " Gateway.local:4196 "), "tcp:gateway.local:4196");
        assert_eq!(endpoint_key(false, "/dev/cu.usbserial-X"), "serial:/dev/cu.usbserial-X");
        assert_eq!(normalize_key("TCP: GW:4196 ").unwrap(), "tcp:gw:4196");
        assert_eq!(normalize_key("Serial:/dev/X").unwrap(), "serial:/dev/X");
        assert_eq!(normalize_key("nonsense"), Err("bad endpoint".to_string()));
        assert_eq!(normalize_key("tcp:"), Err("bad endpoint".to_string()));
    }

    #[test]
    fn endpoints_are_shared_between_installations() {
        let s = Store::open(&temp("shared")).unwrap();
        let a = s.create_installation("A", Some(ControlEndpoint::Tcp { addr: "GW:4196".into() }), vec!["serial:/dev/p".into()]).unwrap();
        let b = s.create_installation("B", Some(ControlEndpoint::Tcp { addr: "gw:4196".into() }), vec!["serial:/dev/p".into(), "SERIAL:/dev/p".into()]).unwrap();
        assert_eq!(b.endpoints, vec!["serial:/dev/p".to_string()]);
        let ids = |k: &str| s.installations_of(k, false).unwrap().into_iter().map(|i| i.id).collect::<Vec<_>>();
        assert_eq!(ids("serial:/dev/p"), vec![a.id.clone(), b.id.clone()]);
        assert_eq!(ids("tcp:gw:4196"), vec![a.id.clone(), b.id.clone()]);
        // removing it from one leaves the other
        let mut a2 = a.clone();
        a2.endpoints = vec!["serial:/dev/q".into(), "serial:/dev/p".into()];
        s.save_installation(&a2).unwrap();
        assert_eq!(s.installation(&a.id).unwrap().endpoints, vec!["serial:/dev/q".to_string(), "serial:/dev/p".to_string()]);
        a2.endpoints.clear();
        s.save_installation(&a2).unwrap();
        assert_eq!(ids("serial:/dev/p"), vec![b.id.clone()]);
    }

    #[test]
    fn the_mqtt_broker_belongs_to_the_installation_and_merges_like_the_other_settings() {
        let s = Store::open(&temp("mqtt")).unwrap();
        let a = s.create_installation("A", None, vec![]).unwrap();
        let b = s.create_installation("B", None, vec![]).unwrap();
        let broker = r#"{"host":"broker.example","port":1883,"user":"u","tls":false,"base":"seplos"}"#;
        s.set_mqtt(&a.id, Some(broker)).unwrap();
        assert_eq!(s.settings(&a.id).unwrap().mqtt.as_deref(), Some(broker));
        assert_eq!(s.mqtt(&b.id).unwrap(), None);
        // a target without a broker takes the source's; one with its own keeps it and names the source's
        let kept = s.add_settings(&b.id, &s.settings(&a.id).unwrap()).unwrap();
        assert_eq!((s.mqtt(&b.id).unwrap().as_deref(), kept.mqtt), (Some(broker), None));
        let other = r#"{"host":"other.example","port":1883,"user":"","tls":true,"base":"seplos"}"#;
        let kept = s.add_settings(&b.id, &Settings { mqtt: Some(other.into()), ..Settings::default() }).unwrap();
        assert_eq!((s.mqtt(&b.id).unwrap().as_deref(), kept.mqtt.as_deref()), (Some(broker), Some(other)));
        s.delete_installation(&a.id).unwrap();
        assert_eq!(s.mqtt(&a.id).unwrap(), None);
    }

    #[test]
    fn the_pack_selection_belongs_to_the_installation_and_only_well_formed() {
        let s = Store::open(&temp("packs")).unwrap();
        let a = s.create_installation("A", None, vec![]).unwrap();
        let b = s.create_installation("B", None, vec![]).unwrap();
        for ok in [r#"{"mode":"search"}"#, r#"{"mode":"count","n":1}"#, r#"{"mode":"count","n":16}"#, r#"{"mode":"address","k":0}"#, r#"{"mode":"address","k":15}"#] {
            assert!(valid_packs(ok), "{ok}");
        }
        for bad in [r#"{"mode":"count","n":0}"#, r#"{"mode":"count","n":17}"#, r#"{"mode":"address","k":16}"#, r#"{"mode":"address","k":-1}"#,
            r#"{"mode":"search","n":3}"#, r#"{"mode":"all"}"#, "12", "x"] {
            assert!(!valid_packs(bad), "{bad}");
            assert!(s.set_packs(&a.id, Some(bad)).is_err(), "{bad}");
        }
        let twelve = r#"{"mode":"count","n":12}"#;
        s.set_packs(&a.id, Some(twelve)).unwrap();
        assert_eq!(s.settings(&a.id).unwrap().packs.as_deref(), Some(twelve));
        // merge like the other settings; a malformed export value is dropped
        let kept = s.add_settings(&b.id, &Settings { packs: Some("{\"mode\":\"count\",\"n\":99}".into()), ..Settings::default() }).unwrap();
        assert_eq!((s.packs(&b.id).unwrap(), kept.packs), (None, None));
        let kept = s.add_settings(&b.id, &s.settings(&a.id).unwrap()).unwrap();
        assert_eq!((s.packs(&b.id).unwrap().as_deref(), kept.packs), (Some(twelve), None));
        let other = r#"{"mode":"address","k":7}"#;
        let kept = s.add_settings(&b.id, &Settings { packs: Some(other.into()), ..Settings::default() }).unwrap();
        assert_eq!((s.packs(&b.id).unwrap().as_deref(), kept.packs.as_deref()), (Some(twelve), Some(other)));
        // the one-time move of an old selection never replaces a stored one
        assert_eq!(s.init_packs(&b.id, r#"{"mode":"count","n":2}"#).unwrap().as_deref(), Some(twelve));
        let c = s.create_installation("C", None, vec![]).unwrap();
        assert_eq!(s.init_packs(&c.id, r#"{"mode":"count","n":2}"#).unwrap().as_deref(), Some(r#"{"mode":"count","n":2}"#));
        assert!(s.init_packs(&c.id, "12").is_err());
        s.delete_installation(&a.id).unwrap();
        assert_eq!(s.packs(&a.id).unwrap(), None);
    }

    #[test]
    fn names_are_required_and_unique() {
        assert_eq!(valid_name("  Lab  ", ["Bank"]), Ok("Lab".to_string()));
        assert_eq!(valid_name("   ", []), Err("name-required".to_string()));
        assert_eq!(valid_name("bank ", ["Bank"]), Err("name-taken".to_string()));
        let s = Store::open(&temp("names")).unwrap();
        let a = s.create_installation("Bank A", None, vec![]).unwrap();
        assert_eq!(s.create_installation(" bank a", None, vec![]).err(), Some("name-taken".to_string()));
        assert_eq!(s.installations().unwrap().len(), 1, "a refused create leaves no row");
        let b = s.create_installation("B", None, vec![]).unwrap();
        let mut b2 = b.clone();
        b2.name = "BANK A".into();
        assert_eq!(s.save_installation(&b2), Err("name-taken".to_string()));
        assert!(s.save_installation(&Installation { id: "nope".into(), ..a }).is_err());
    }

    #[test]
    fn master_serial_and_read_belong_to_the_installation_and_go_with_it() {
        let s = Store::open(&temp("serial")).unwrap();
        let a = s.create_installation("A", None, vec!["serial:/dev/p".into()]).unwrap();
        s.set_master_serial(&a.id, "SN-1", 1).unwrap();
        assert_eq!(s.installation(&a.id).unwrap().master_serial.as_deref(), Some("SN-1"));
        // saving the address book never touches the stored serial
        s.save_installation(&Installation { master_serial: None, ..s.installation(&a.id).unwrap() }).unwrap();
        assert_eq!(s.installation(&a.id).unwrap().master_serial.as_deref(), Some("SN-1"));
        s.set_master_read(&a.id, "{}", true, 2).unwrap();
        assert_eq!(s.markers_on().unwrap(), vec![MarkerOn { installation: a.id.clone(), name: "A".into(), at: 2, latent: false }]);
        s.set_master_read(&a.id, "{}", false, 3).unwrap();
        assert!(s.markers_on().unwrap().is_empty());
        let p = s.add_pending("serial:/dev/p", 3, "16.06.13", None, 4).unwrap();
        // open work: a pack on its endpoint may hang in its bootloader, or the marker was on
        assert_eq!(s.delete_installation(&a.id), Err("installation-busy".to_string()));
        s.clear_pending(p, "confirmed", 5).unwrap();
        s.set_master_read(&a.id, "{}", true, 6).unwrap();
        assert_eq!(s.delete_installation(&a.id), Err("installation-busy".to_string()));
        s.set_master_read(&a.id, "{}", false, 7).unwrap();
        let p = s.add_pending("serial:/dev/other", 3, "16.06.13", None, 8).unwrap();
        s.delete_installation(&a.id).unwrap();
        assert!(s.installations().unwrap().is_empty());
        assert_eq!(s.master_read(&a.id).unwrap(), None);
        assert!(s.set_master_serial(&a.id, "SN-2", 5).is_err());
        // the pending record belongs to the endpoint
        assert_eq!(s.all_pending().unwrap().iter().map(|x| x.id).collect::<Vec<_>>(), vec![p]);
    }

    #[test]
    fn pending_survives_reopen_and_clears_by_answer_or_confirmation() {
        let path = temp("pending");
        let (p3, p5) = {
            let s = Store::open(&path).unwrap();
            (s.add_pending("serial:/dev/p", 3, "16.06.13", Some("SYN-3"), 1).unwrap(), s.add_pending("serial:/dev/p", 5, "16.06.13", None, 2).unwrap())
        };
        let s = Store::open(&path).unwrap();
        assert_eq!(s.pending_on("serial:/dev/p").unwrap().iter().map(|p| p.pack).collect::<Vec<_>>(), vec![3, 5]);
        assert!(s.pending_on("serial:/dev/q").unwrap().is_empty());
        let ans = |a: u8, serial: Option<&str>| (a, serial.map(String::from));
        // the same address answers with another board (a cable moved), or without a readable serial: kept
        assert!(s.clear_answered("serial:/dev/p", &[ans(3, Some("SYN-OTHER")), ans(5, None)], 3).unwrap().is_empty());
        assert!(s.clear_answered("serial:/dev/p", &[ans(3, None)], 3).unwrap().is_empty());
        // a record without a stored serial is never cleared by an answer, only by the user
        assert!(s.clear_answered("serial:/dev/p", &[ans(5, Some("SYN-5"))], 3).unwrap().is_empty());
        assert_eq!(s.pending_on("serial:/dev/p").unwrap()[0].bms_serial.as_deref(), Some("SYN-3"));
        assert_eq!(s.clear_answered("serial:/dev/p", &[ans(0, Some("SYN-0")), ans(3, Some("SYN-3"))], 3).unwrap(), vec![3]);
        assert_eq!(s.pending_on("serial:/dev/p").unwrap().iter().map(|p| p.id).collect::<Vec<_>>(), vec![p5]);
        s.clear_pending(p5, "confirmed", 4).unwrap();
        assert!(s.all_pending().unwrap().is_empty());
        let how: String = s.db.query_row("SELECT how FROM bootloader_pending WHERE id = ?1", [p3], |r| r.get(0)).unwrap();
        assert_eq!(how, "answered");
    }

    fn version(s: &Store) -> i64 {
        s.db.pragma_query_value(None, "user_version", |r| r.get(0)).unwrap()
    }

    #[test]
    fn a_hard_stop_observation_is_set_cleared_and_bound_to_the_board() {
        let s = Store::open(&temp("hard-stop")).unwrap();
        let a = s.create_installation("A", None, vec![]).unwrap();
        // no board recorded: bound to the place alone; the first sighting's time stays
        assert!(s.note_hard_stop(&a.id, 2, 10).unwrap());
        assert!(!s.note_hard_stop(&a.id, 2, 11).unwrap());
        assert_eq!(s.hard_stops(&a.id).unwrap(), vec![HardStopSeen { address: 2, at: 10 }]);
        // a board recorded there later: the old sighting belongs to no board, not shown for it
        s.board_seen(&a.id, 2, &SerialValue::Set { value: "SYN-2".into(), truncated: false }, &SerialValue::NoAnswer, 13).unwrap();
        assert!(s.hard_stops(&a.id).unwrap().is_empty());
        assert!(s.note_hard_stop(&a.id, 2, 14).unwrap());
        assert_eq!(s.hard_stops(&a.id).unwrap(), vec![HardStopSeen { address: 2, at: 14 }]);
        // a flash of the pack ends it
        s.clear_hard_stop(&a.id, 2).unwrap();
        assert!(s.hard_stops(&a.id).unwrap().is_empty());
        s.note_hard_stop(&a.id, 2, 15).unwrap();
        s.delete_installation(&a.id).unwrap();
        assert!(s.hard_stops(&a.id).unwrap().is_empty());
    }

    #[test]
    fn a_file_of_the_base_layout_is_migrated_once_with_a_copy() {
        let path = temp("migrate");
        {
            let db = Connection::open(&path).unwrap();
            db.execute_batch(SCHEMA).unwrap();
            db.execute_batch(
                "INSERT INTO installations VALUES ('a', 'A', NULL, 1);
                 INSERT INTO installation_links VALUES ('a', 'serial:/dev/p');
                 INSERT INTO master_serial VALUES ('a', 'SN-1', 2);
                 INSERT INTO bootloader_pending(endpoint, pack, release, since) VALUES ('serial:/dev/p', 3, '16.06.13', 3);",
            )
            .unwrap();
        }
        let s = Store::open(&path).unwrap();
        assert_eq!(version(&s), MIGRATIONS.len() as i64);
        let a = s.installation("a").unwrap();
        assert_eq!((a.endpoints.clone(), a.master_serial.as_deref(), a.archived), (vec!["serial:/dev/p".to_string()], Some("SN-1"), false));
        assert_eq!(s.all_pending().unwrap().iter().map(|p| p.pack).collect::<Vec<_>>(), vec![3]);
        // a copy before each step; the first holds the file as it was
        // (`backups` sorts by name: bak-10 comes after bak-1)
        let mut expected = (1..=MIGRATIONS.len()).map(|n| format!("maintenance.sqlite.bak-{n}")).collect::<Vec<_>>();
        expected.sort();
        assert_eq!(crate::migrate::backups(&path), expected);
        let bak = Connection::open(path.with_file_name("maintenance.sqlite.bak-1")).unwrap();
        assert!(bak.prepare("SELECT archived FROM installations").is_err());
        assert_eq!(bak.query_row("SELECT COUNT(*) FROM bootloader_pending", [], |r| r.get::<_, i64>(0)).unwrap(), 1);
        drop(s);
        let s = Store::open(&path).unwrap();
        assert_eq!(crate::migrate::backups(&path).len(), MIGRATIONS.len(), "nothing left to migrate");
        assert_eq!(s.all_pending().unwrap().len(), 1);
    }

    /// A file at version 15: step 16 runs once after its copy, keeps every pending row unowned, gives the same layout
    /// as a fresh file, runs again without change, and a second open does nothing.
    #[test]
    fn step_16_firmware_evidence() {
        let path = temp("step16");
        {
            let s = Store::open(&path).unwrap();
            s.add_pending("serial:/dev/p", 3, "16.06.13", Some("SYN-3"), 2).unwrap();
            // back to the layout of version 15
            s.db.execute_batch("DROP TABLE firmware_seen; DROP TABLE flash_outcome; ALTER TABLE bootloader_pending DROP COLUMN installation; PRAGMA user_version = 15;").unwrap();
        }
        for f in crate::migrate::backups(&path) {
            std::fs::remove_file(path.with_file_name(f)).unwrap();
        }
        let s = Store::open(&path).unwrap();
        assert_eq!(version(&s), MIGRATIONS.len() as i64);
        assert_eq!(crate::migrate::backups(&path), vec!["maintenance.sqlite.bak-16".to_string(), "maintenance.sqlite.bak-17".to_string(), "maintenance.sqlite.bak-18".to_string()]);
        let rows: Vec<(u8, Option<String>)> = s.db.prepare("SELECT pack, installation FROM bootloader_pending").unwrap().query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().map(Result::unwrap).collect();
        assert_eq!(rows, vec![(3, None)], "every row kept, a legacy record unowned");
        firmware_evidence(&s.db).unwrap();
        drop(s);
        let fresh = temp("step16-fresh");
        drop(Store::open(&fresh).unwrap());
        assert_eq!(crate::migrate::layout_of(&path), crate::migrate::layout_of(&fresh));
        let s = Store::open(&path).unwrap();
        assert_eq!((version(&s), crate::migrate::backups(&path).len()), (MIGRATIONS.len() as i64, 3), "a second open runs nothing");
    }

    /// A step that fails leaves the file as it was: no column, the version unchanged.
    #[test]
    fn a_failing_step_16_rolls_back() {
        let path = temp("step16-fail");
        {
            let s = Store::open(&path).unwrap();
            // a table of that name in another layout: the unique index cannot be made
            s.db.execute_batch("DROP TABLE firmware_seen; CREATE TABLE firmware_seen(x INTEGER); ALTER TABLE bootloader_pending DROP COLUMN installation; PRAGMA user_version = 15;").unwrap();
        }
        assert!(Store::open(&path).is_err());
        let db = Connection::open(&path).unwrap();
        assert_eq!(db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0)).unwrap(), 15);
        assert!(db.prepare("SELECT installation FROM bootloader_pending").is_err());
    }

    /// A file at version 16 with logs: step 17 runs once after its copy, keeps every row, gives the same layout as a
    /// fresh file, runs again without change, and a second open does nothing.
    #[test]
    fn step_17_flash_outcome() {
        let path = temp("step17");
        {
            let s = Store::open(&path).unwrap();
            let a = s.create_installation("A", None, vec![]).unwrap();
            s.add_log(Some(&a.id), Some(1), "flash", Some("16.06.13"), "a.log", 5).unwrap();
            s.db.execute_batch("DROP TABLE IF EXISTS flash_outcome; PRAGMA user_version = 16;").unwrap();
        }
        for f in crate::migrate::backups(&path) {
            std::fs::remove_file(path.with_file_name(f)).unwrap();
        }
        let s = Store::open(&path).unwrap();
        assert_eq!(version(&s), 18);
        assert_eq!(crate::migrate::backups(&path), vec!["maintenance.sqlite.bak-17".to_string(), "maintenance.sqlite.bak-18".to_string()]);
        assert_eq!(s.db.query_row("SELECT COUNT(*) FROM logs", [], |r| r.get::<_, i64>(0)).unwrap(), 1, "every row kept");
        assert_eq!(s.db.query_row("SELECT COUNT(*) FROM flash_outcome", [], |r| r.get::<_, i64>(0)).unwrap(), 0, "no outcome is made up for an old log");
        flash_outcome(&s.db).unwrap();
        drop(s);
        let fresh = temp("step17-fresh");
        drop(Store::open(&fresh).unwrap());
        assert_eq!(crate::migrate::layout_of(&path), crate::migrate::layout_of(&fresh));
        let s = Store::open(&path).unwrap();
        assert_eq!((version(&s), crate::migrate::backups(&path).len()), (18, 2), "a second open runs nothing");
    }

    /// A file at version 17: step 18 adds when a board's current stay at its place began (unknown for every board from
    /// before), the same layout as a fresh file, idempotent; a second open does nothing.
    #[test]
    fn step_18_occupancy_start() {
        let path = temp("step18");
        {
            let s = Store::open(&path).unwrap();
            let a = s.create_installation("A", None, vec![]).unwrap();
            s.board_seen(&a.id, 1, &SerialValue::Set { value: "SYN-1".into(), truncated: false }, &SerialValue::NoAnswer, 10).unwrap();
            s.db.execute_batch("ALTER TABLE boards DROP COLUMN occupied_since; PRAGMA user_version = 17;").unwrap();
        }
        for f in crate::migrate::backups(&path) {
            std::fs::remove_file(path.with_file_name(f)).unwrap();
        }
        let s = Store::open(&path).unwrap();
        assert_eq!(version(&s), 18);
        assert_eq!(crate::migrate::backups(&path), vec!["maintenance.sqlite.bak-18".to_string()]);
        assert_eq!(s.db.query_row("SELECT occupied_since FROM boards", [], |r| r.get::<_, Option<i64>>(0)).unwrap(), None, "unknown for a board from before");
        occupancy_start(&s.db).unwrap();
        drop(s);
        let fresh = temp("step18-fresh");
        drop(Store::open(&fresh).unwrap());
        assert_eq!(crate::migrate::layout_of(&path), crate::migrate::layout_of(&fresh));
        let s = Store::open(&path).unwrap();
        assert_eq!((version(&s), crate::migrate::backups(&path).len()), (18, 1), "a second open runs nothing");
    }

    /// The start of a board's stay moves when it becomes current at its place (new, or back after another board), never
    /// on a reconfirmation (review B).
    #[test]
    fn a_boards_stay_begins_when_it_takes_the_place_not_when_reconfirmed() {
        let s = Store::open(&temp("occupancy")).unwrap();
        let a = s.create_installation("A", None, vec![]).unwrap();
        let seen = |serial: &str, at: i64| {
            s.board_seen(&a.id, 1, &SerialValue::Set { value: serial.into(), truncated: false }, &SerialValue::NoAnswer, at).unwrap();
        };
        let since = |serial: &str| s.db.query_row("SELECT occupied_since FROM boards WHERE bms_serial = ?1", [serial], |r| r.get::<_, Option<i64>>(0)).unwrap();
        seen("SYN-A", 10);
        seen("SYN-A", 15);
        assert_eq!(since("SYN-A"), Some(10), "a reconfirmation keeps the start");
        seen("SYN-B", 20);
        assert_eq!(since("SYN-B"), Some(20));
        seen("SYN-A", 30);
        assert_eq!(since("SYN-A"), Some(30), "back after another board: a new stay");
    }

    #[test]
    fn a_failing_step_17_rolls_back() {
        let path = temp("step17-fail");
        {
            let s = Store::open(&path).unwrap();
            // a table of that name in another layout: its index cannot be made
            s.db.execute_batch("DROP TABLE IF EXISTS flash_outcome; CREATE TABLE flash_outcome(x INTEGER); PRAGMA user_version = 16;").unwrap();
        }
        assert!(Store::open(&path).is_err());
        let db = Connection::open(&path).unwrap();
        assert_eq!(db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0)).unwrap(), 16);
        assert!(db.prepare("SELECT log FROM flash_outcome").is_err());
    }

    fn outcome_row(s: &Store, log: i64, inst: &str) {
        s.db.execute(
            "INSERT INTO flash_outcome(log, installation, address, log_at, attempt, erase_sent, transfer_ok, pending, identity, board) VALUES (?1, ?2, 1, 5, 1, 1, 1, 0, 'match', 'same')",
            params![log, inst],
        )
        .unwrap();
    }

    fn outcomes(s: &Store) -> Vec<(i64, String)> {
        s.db.prepare("SELECT log, installation FROM flash_outcome ORDER BY log").unwrap().query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().map(Result::unwrap).collect()
    }

    /// An outcome lives and goes with its log: deleted with the installation (whose logs are detached), moved by a
    /// merge, deleted when the data folder is emptied, so a log row id used again never finds an old outcome.
    #[test]
    fn a_flash_outcome_follows_its_log() {
        let s = Store::open(&temp("outcome-life")).unwrap();
        let a = s.create_installation("A", None, vec![]).unwrap();
        let b = s.create_installation("B", None, vec![]).unwrap();
        let c = s.create_installation("C", None, vec![]).unwrap();
        let la = s.add_log(Some(&a.id), Some(1), "flash", None, "a.log", 5).unwrap();
        let lb = s.add_log(Some(&b.id), Some(1), "flash", None, "b.log", 5).unwrap();
        let lc = s.add_log(Some(&c.id), Some(1), "flash", None, "c.log", 5).unwrap();
        for (l, i) in [(la, &a.id), (lb, &b.id), (lc, &c.id)] {
            outcome_row(&s, l, i);
        }
        s.delete_installation(&a.id).unwrap();
        let detached: Option<String> = s.db.query_row("SELECT installation FROM logs WHERE id = ?1", [la], |r| r.get(0)).unwrap();
        assert_eq!(detached, None, "the log stays, detached");
        assert_eq!(outcomes(&s), vec![(lb, b.id.clone()), (lc, c.id.clone())], "its outcome is gone");
        s.merge(&b.id, &c.id, serde_json::json!({}), 6).unwrap();
        assert_eq!(outcomes(&s), vec![(lb, c.id.clone()), (lc, c.id.clone())], "moved with the logs");
        s.empty_data().unwrap();
        assert!(outcomes(&s).is_empty());
        let reused = s.add_log(Some(&c.id), Some(1), "flash", None, "d.log", 7).unwrap();
        assert!(reused <= lc, "the row id is used again");
        assert!(outcomes(&s).is_empty(), "and finds no outcome");
    }

    fn an_outcome(log: i64, inst: &str, address: u8) -> FlashOutcome {
        FlashOutcome {
            log, installation: inst.into(), address, attempt: 7, run: Some(3), run_stop: Some("unclean"), erase_sent: true, transfer_ok: true, stage: None, pending: false, identity: "match",
            check: OutcomeCheck { identity: None, board: "same", verdict: Some("differs"), params: Some(vec![10, 86]), switches: Some(vec![(0, 0x18, 0x38)]), charge: Some(false) },
            soc_delta: Some(-523), full_delta: Some(0), cycles_delta: Some(0), proof: "stored",
        }
    }

    /// An outcome is kept for its own log only (installation, address), with the log's time; a recheck only for the same
    /// attempt, and a partial recheck never replaces a decided one.
    #[test]
    #[allow(clippy::type_complexity)] // one row of the table, column by column
    fn an_outcome_is_kept_for_its_own_log_and_a_recheck_for_its_attempt() {
        let s = Store::open(&temp("outcome-put")).unwrap();
        let a = s.create_installation("A", None, vec![]).unwrap();
        let b = s.create_installation("B", None, vec![]).unwrap();
        let log = s.add_log(Some(&a.id), Some(2), "flash", None, "a.log", 55).unwrap();
        assert!(!s.put_outcome(&an_outcome(log, &b.id, 2)).unwrap(), "another installation's log");
        assert!(!s.put_outcome(&an_outcome(log, &a.id, 3)).unwrap(), "another address");
        assert!(s.put_outcome(&an_outcome(log, &a.id, 2)).unwrap());
        let row: (i64, i64, Option<i64>, Option<String>, String, Option<String>, Option<String>, Option<i64>) = s.db.query_row(
            "SELECT log_at, attempt, run, run_stop, identity, params, switches, soc_delta FROM flash_outcome WHERE log = ?1", [log],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?))).unwrap();
        assert_eq!(row, (55, 7, Some(3), Some("unclean".into()), "match".into(), Some("[10,86]".into()), Some("[{\"after\":56,\"before\":24,\"group\":0}]".into()), Some(-523)));
        let decided = OutcomeCheck { identity: Some("match"), board: "same", verdict: Some("same"), params: Some(vec![]), switches: Some(vec![]), charge: Some(false) };
        assert!(!s.put_recheck(log, &a.id, 2, 8, &decided, 60).unwrap(), "another attempt");
        assert!(!s.put_recheck(log, &b.id, 2, 7, &decided, 60).unwrap(), "another installation");
        assert!(s.put_recheck(log, &a.id, 2, 7, &decided, 60).unwrap());
        // a later partial read keeps the decided one; its identity check only when conclusive
        let partial = OutcomeCheck { identity: Some("unchecked"), board: "unchecked", verdict: Some("incomplete"), params: None, switches: None, charge: None };
        assert!(s.put_recheck(log, &a.id, 2, 7, &partial, 70).unwrap());
        let row = |s: &Store| -> (i64, Option<String>, Option<i64>, Option<String>, Option<i64>, Option<String>, Option<i64>) { s.db.query_row(
            "SELECT recheck_at, recheck_verdict, recheck_verdict_at, recheck_identity, recheck_identity_at, recheck_params, recheck_charge FROM flash_outcome WHERE log = ?1", [log],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?))).unwrap() };
        // each kept result with its own time; the last read's time apart
        assert_eq!(row(&s), (70, Some("same".into()), Some(60), Some("match".into()), Some(60), Some("[]".into()), Some(0)));
        // a conclusive identity with a partial comparison: the identity's time moves, the comparison's stays
        let mismatch = OutcomeCheck { identity: Some("mismatch"), board: "unchecked", verdict: Some("incomplete"), params: None, switches: None, charge: None };
        assert!(s.put_recheck(log, &a.id, 2, 7, &mismatch, 80).unwrap());
        assert_eq!(row(&s), (80, Some("same".into()), Some(60), Some("mismatch".into()), Some(80), Some("[]".into()), Some(0)));
    }

    /// The log's result does not depend on its outcome: one that cannot be kept leaves the result in place.
    #[test]
    fn the_log_result_stays_when_the_outcome_cannot_be_kept() {
        let s = Store::open(&temp("outcome-fail")).unwrap();
        let a = s.create_installation("A", None, vec![]).unwrap();
        let log = s.add_log(Some(&a.id), Some(2), "flash", None, "a.log", 55).unwrap();
        s.db.execute_batch("DROP TABLE flash_outcome;").unwrap();
        let err = s.finish_log(log, "ok", Some(&an_outcome(log, &a.id, 2))).unwrap();
        assert!(err.is_some(), "the outcome's error is told apart");
        let result: Option<String> = s.db.query_row("SELECT result FROM logs WHERE id = ?1", [log], |r| r.get(0)).unwrap();
        assert_eq!(result.as_deref(), Some("ok"));
    }

    /// What the live state lists: the installation's own open records that apply, the newest per address; never an
    /// unowned (bench, recovery, legacy) one, one of another board, or a cleared one.
    #[test]
    fn the_owned_pending_records_are_the_installations_applicable_ones() {
        let s = Store::open(&temp("owned-pending")).unwrap();
        let a = s.create_installation("A", None, vec![]).unwrap();
        let b = s.create_installation("B", None, vec![]).unwrap();
        let set = |v: &str| SerialValue::Set { value: v.into(), truncated: false };
        s.board_seen(&a.id, 3, &set("SYN-3"), &SerialValue::NoAnswer, 1).unwrap();
        s.add_pending_with("serial:/dev/p", 3, "16.06.12", Some("SYN-3"), Some(&a.id), 2, |_| Ok(())).unwrap();
        let newest = s.add_pending_with("serial:/dev/p", 3, "16.06.13", None, Some(&a.id), 3, |_| Ok(())).unwrap();
        s.add_pending_with("serial:/dev/p", 4, "16.06.13", Some("SYN-OTHER"), Some(&a.id), 2, |_| Ok(())).unwrap();
        s.add_pending_with("serial:/dev/p", 5, "16.06.13", None, Some(&b.id), 2, |_| Ok(())).unwrap();
        s.add_pending_with("serial:/dev/p", 6, "16.06.13", None, None, 2, |_| Ok(())).unwrap();
        s.add_pending("serial:/dev/p", crate::maint::RECOVERY_PACK, "new", None, 2).unwrap();
        let list = s.owned_pending(&a.id).unwrap();
        assert_eq!(list.iter().map(|p| (p.address, p.release, p.since)).collect::<Vec<_>>(), vec![(3, "16.06.13", 3)]);
        s.clear_pending(newest, "confirmed", 4).unwrap();
        assert_eq!(s.owned_pending(&a.id).unwrap().iter().map(|p| p.since).collect::<Vec<_>>(), vec![2], "the older open one of that board");
    }

    #[test]
    fn a_pending_records_owner_follows_delete_and_merge_and_bench_stays_unowned() {
        let s = Store::open(&temp("pending-owner")).unwrap();
        let a = s.create_installation("A", None, vec![]).unwrap();
        let b = s.create_installation("B", None, vec![]).unwrap();
        let owner = |s: &Store, id: i64| s.db.query_row("SELECT installation FROM bootloader_pending WHERE id = ?1", [id], |r| r.get::<_, Option<String>>(0)).unwrap();
        let bound = s.add_pending_with("serial:/dev/p", 3, "16.06.13", Some("SYN-3"), Some(&a.id), 2, |_| Ok(())).unwrap();
        let bench = s.add_pending_with("serial:/dev/q", 4, "16.06.13", None, None, 2, |_| Ok(())).unwrap();
        let recovery = s.add_pending("serial:/dev/q", crate::maint::RECOVERY_PACK, "new", None, 2).unwrap();
        assert_eq!((owner(&s, bound), owner(&s, bench), owner(&s, recovery)), (Some(a.id.clone()), None, None));
        s.clear_pending(bound, "flashed", 3).unwrap();
        s.merge(&a.id, &b.id, serde_json::Value::Null, 4).unwrap();
        assert_eq!(owner(&s, bound), Some(b.id.clone()), "the owner moves to the target");
        s.delete_installation(&b.id).unwrap();
        assert_eq!(owner(&s, bound), None, "the record stays, owned by nobody");
        assert_eq!(s.db.query_row("SELECT COUNT(*) FROM bootloader_pending", [], |r| r.get::<_, i64>(0)).unwrap(), 3);
    }

    #[test]
    fn a_new_file_has_every_table_and_no_copy() {
        let path = temp("fresh");
        let s = Store::open(&path).unwrap();
        assert_eq!(version(&s), MIGRATIONS.len() as i64);
        assert!(crate::migrate::backups(&path).is_empty());
        let a = s.create_installation("A", None, vec![]).unwrap();
        s.set_cell_type(&a.id, 1, Some("{\"id\":\"x\"}")).unwrap();
        s.set_cell_type(&a.id, 2, Some("{}")).unwrap();
        s.set_cell_type(&a.id, 2, None).unwrap();
        assert_eq!(s.cell_types(&a.id).unwrap(), vec![(1, "{\"id\":\"x\"}".to_string())]);
        // a change of some places leaves the others
        s.change_cell_types(&a.id, &BTreeMap::from([(3, Some("{}".to_string())), (1, None)])).unwrap();
        s.change_cell_types(&a.id, &BTreeMap::from([(4, Some("{}".to_string()))])).unwrap();
        assert_eq!(s.cell_types(&a.id).unwrap().iter().map(|x| x.0).collect::<Vec<_>>(), vec![3, 4]);
        s.change_cell_types(&a.id, &BTreeMap::from([(3, None), (4, None)])).unwrap();
        s.set_cell_type(&a.id, 1, Some("{\"id\":\"x\"}")).unwrap();
        assert_eq!(s.layout(&a.id).unwrap(), (None, None));
        s.set_groups(&a.id, Some("[]")).unwrap();
        s.set_pairs(&a.id, Some("[1]")).unwrap();
        s.set_groups(&a.id, Some("[2]")).unwrap();
        assert_eq!(s.layout(&a.id).unwrap(), (Some("[2]".into()), Some("[1]".into())), "one does not touch the other");
        s.set_diagnosis(&a.id, "{}").unwrap();
        assert_eq!(s.diagnosis(&a.id).unwrap().as_deref(), Some("{}"));
        s.set_notifications(&a.id, Some(r#"{"enabled":true}"#)).unwrap();
        assert_eq!(s.settings(&a.id).unwrap().notifications.as_deref(), Some(r#"{"enabled":true}"#));
        s.set_notifications(&a.id, None).unwrap();
        assert_eq!(s.notifications(&a.id).unwrap(), None);
        s.set_devices(&a.id, Some(r#"{"defs":[]}"#)).unwrap();
        assert_eq!(s.settings(&a.id).unwrap().devices.as_deref(), Some(r#"{"defs":[]}"#));
        s.set_devices(&a.id, None).unwrap();
        assert_eq!(s.devices(&a.id).unwrap(), None);
        drop(s);
        Store::open(&path).unwrap();
        assert!(crate::migrate::backups(&path).is_empty());
    }

    #[test]
    fn archived_installations_can_be_left_out_of_the_endpoint_lookup() {
        let s = Store::open(&temp("archived")).unwrap();
        let a = s.create_installation("A", Some(ControlEndpoint::Tcp { addr: "gw:4196".into() }), vec![]).unwrap();
        let b = s.create_installation("B", Some(ControlEndpoint::Tcp { addr: "gw:4196".into() }), vec![]).unwrap();
        s.set_archived(&a.id, true).unwrap();
        let ids = |active: bool| s.installations_of("tcp:gw:4196", active).unwrap().into_iter().map(|i| i.id).collect::<Vec<_>>();
        assert_eq!(ids(true), vec![b.id.clone()]);
        assert_eq!(ids(false), vec![a.id.clone(), b.id.clone()]);
        // saving the address book keeps the flag
        s.save_installation(&Installation { archived: false, ..s.installation(&a.id).unwrap() }).unwrap();
        assert!(s.installation(&a.id).unwrap().archived);
        s.set_archived(&a.id, false).unwrap();
        assert_eq!(ids(true).len(), 2);
        assert!(s.set_archived("nope", true).is_err());
    }

    fn set(v: &str) -> SerialValue {
        SerialValue::Set { value: v.into(), truncated: false }
    }

    fn serials(s: &Store, inst: &str, address: u8) -> Vec<(String, Vec<String>)> {
        s.boards(inst, address).unwrap().into_iter().map(|b| (b.bms_serial, b.aliases)).collect()
    }

    #[test]
    fn only_a_real_string_2_identifies_a_board() {
        let s = Store::open(&temp("boards")).unwrap();
        let a = s.create_installation("A", None, vec![]).unwrap();
        let none = SerialValue::NoAnswer;
        for unclear in [SerialValue::Empty, SerialValue::Placeholder { value: "EMU110110S-XXXX-20000101-00001".into() }, SerialValue::NoAnswer, SerialValue::Unavailable,
            SerialValue::Set { value: "SYN-CUT".into(), truncated: true }]
        {
            assert_eq!(s.board_seen(&a.id, 7, &unclear, &set("BAT-1"), 1).unwrap(), BoardSeen::Unclear);
        }
        assert!(s.boards(&a.id, 7).unwrap().is_empty());
        assert_eq!(s.board_seen(&a.id, 7, &set("SYN-A"), &set("BAT-1"), 10).unwrap(), BoardSeen::New);
        assert_eq!(s.board_seen(&a.id, 7, &set("SYN-A"), &none, 20).unwrap(), BoardSeen::Same);
        let b = s.current_board(&a.id, 7).unwrap().unwrap();
        assert_eq!((b.first_seen, b.last_seen, b.battery_serial.as_deref()), (10, 20, Some("BAT-1")), "String 1 not read: kept");
        s.board_seen(&a.id, 7, &set("SYN-A"), &SerialValue::Empty, 25).unwrap();
        assert_eq!(s.current_board(&a.id, 7).unwrap().unwrap().battery_serial, None, "read as empty");
        // an unreadable String 2 claims nothing, not even last_seen
        s.board_seen(&a.id, 7, &SerialValue::Empty, &set("BAT-2"), 30).unwrap();
        assert_eq!(s.current_board(&a.id, 7).unwrap().unwrap().last_seen, 25);
        // another real serial at the place: a new board row
        assert_eq!(s.board_seen(&a.id, 7, &set("SYN-B"), &none, 40).unwrap(), BoardSeen::Other { previous: "SYN-A".into() });
        assert_eq!(serials(&s, &a.id, 7), vec![("SYN-B".into(), vec![]), ("SYN-A".into(), vec![])]);
        // places are apart: the same serial at another address is a board there
        assert_eq!(s.board_seen(&a.id, 8, &set("SYN-B"), &none, 41).unwrap(), BoardSeen::New);
        assert!(s.board_seen("nope", 7, &set("SYN-B"), &none, 42).is_err());
    }

    #[test]
    fn the_apps_own_string_2_write_renames_the_board() {
        let s = Store::open(&temp("rename")).unwrap();
        let a = s.create_installation("A", None, vec![]).unwrap();
        let none = SerialValue::NoAnswer;
        s.board_seen(&a.id, 2, &set("SYN-A"), &none, 10).unwrap();
        s.board_written(&a.id, 2, &set("SYN-A"), &set("SYN-A2"), 20).unwrap();
        assert_eq!(serials(&s, &a.id, 2), vec![("SYN-A2".into(), vec!["SYN-A".into()])], "no board swap");
        let b = s.current_board(&a.id, 2).unwrap().unwrap();
        assert_eq!((b.first_seen, b.last_seen), (10, 20));
        assert_eq!(s.board_seen(&a.id, 2, &set("SYN-A2"), &none, 30).unwrap(), BoardSeen::Same);
        // the old serial written back by another tool: still this board
        assert_eq!(s.board_seen(&a.id, 2, &set("SYN-A"), &none, 40).unwrap(), BoardSeen::Same);
        assert_eq!(serials(&s, &a.id, 2), vec![("SYN-A".into(), vec!["SYN-A".into(), "SYN-A2".into()])]);
        // read back as empty or the placeholder: the board can no longer be told apart, nothing changes
        s.board_written(&a.id, 2, &set("SYN-A"), &SerialValue::Empty, 50).unwrap();
        s.board_written(&a.id, 2, &set("SYN-A"), &SerialValue::Placeholder { value: "EMU110110S-XXXX".into() }, 50).unwrap();
        assert_eq!(s.current_board(&a.id, 2).unwrap().unwrap().last_seen, 40);
        // String 2 before the write not read: not sure it is the same board, the new serial counts like a read
        s.board_written(&a.id, 2, &none, &set("SYN-Z"), 55).unwrap();
        assert_eq!(serials(&s, &a.id, 2).len(), 2);
        assert_eq!(serials(&s, &a.id, 2)[0], ("SYN-Z".into(), vec![]));
        // read before the write shows another board: that one is recorded and renamed, the others stay
        s.board_written(&a.id, 2, &set("SYN-B"), &set("SYN-B2"), 60).unwrap();
        assert_eq!(serials(&s, &a.id, 2)[0], ("SYN-B2".into(), vec!["SYN-B".into()]));
        assert_eq!(s.boards(&a.id, 2).unwrap().len(), 3);
        // a place without a board (placeholder before): the read-back serial identifies it from now on
        s.board_written(&a.id, 5, &SerialValue::Placeholder { value: "EMU110110S-XXXX".into() }, &set("SYN-C"), 70).unwrap();
        assert_eq!(serials(&s, &a.id, 5), vec![("SYN-C".into(), vec![])]);
    }

    #[test]
    fn the_apps_own_string_1_write_follows_on_the_known_board() {
        let s = Store::open(&temp("battery-written")).unwrap();
        let a = s.create_installation("A", None, vec![]).unwrap();
        s.board_seen(&a.id, 0, &set("SYN-M"), &set("BANK-A"), 10).unwrap();
        assert!(s.battery_written(&a.id, 0, &set("SYN-M"), &set("BANK-A-NEU"), 20).unwrap());
        let b = s.current_board(&a.id, 0).unwrap().unwrap();
        assert_eq!((b.battery_serial.as_deref(), b.last_seen), (Some("BANK-A-NEU"), 20));
        // read back as the placeholder: cleared; not read: kept
        assert!(s.battery_written(&a.id, 0, &set("SYN-M"), &SerialValue::Placeholder { value: "EMU110110S-XXXX".into() }, 30).unwrap());
        assert_eq!(s.current_board(&a.id, 0).unwrap().unwrap().battery_serial, None);
        s.battery_written(&a.id, 0, &set("SYN-M"), &set("BANK-B"), 40).unwrap();
        assert!(!s.battery_written(&a.id, 0, &set("SYN-M"), &SerialValue::NoAnswer, 50).unwrap());
        assert_eq!(s.current_board(&a.id, 0).unwrap().unwrap().battery_serial.as_deref(), Some("BANK-B"));
        // another board, or no real String 2: nothing is claimed
        assert!(!s.battery_written(&a.id, 0, &set("SYN-X"), &set("BANK-X"), 60).unwrap());
        assert!(!s.battery_written(&a.id, 0, &SerialValue::Empty, &set("BANK-X"), 60).unwrap());
        assert_eq!(s.current_board(&a.id, 0).unwrap().unwrap().battery_serial.as_deref(), Some("BANK-B"));
    }

    #[test]
    fn snapshots_carry_the_board_and_go_with_the_installation() {
        let s = Store::open(&temp("snap")).unwrap();
        let a = s.create_installation("A", None, vec![]).unwrap();
        s.add_param_snapshot(&a.id, 1, SnapshotKind::Read, &[1, 2], 5).unwrap();
        s.board_seen(&a.id, 1, &set("SYN-A"), &SerialValue::NoAnswer, 6).unwrap();
        s.add_param_snapshot(&a.id, 1, SnapshotKind::Written, &[3], 7).unwrap();
        let rows: Vec<(Option<String>, String, Vec<u8>)> = s
            .db
            .prepare("SELECT bms_serial, kind, block FROM param_snapshots ORDER BY id")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(rows, vec![(None, "read".into(), vec![1, 2]), (Some("SYN-A".into()), "written".into(), vec![3])]);
        // a read whose board showed no serial of its own (a replacement with the placeholder) does not take SYN-A's
        s.add_param_snapshot_seen(&a.id, 1, None, SnapshotKind::Read, &[4], 7).unwrap();
        s.add_param_snapshot_seen(&a.id, 1, Some("SYN-A"), SnapshotKind::Read, &[5], 7).unwrap();
        let seen: Vec<Option<String>> = s.db.prepare("SELECT bms_serial FROM param_snapshots WHERE block IN (x'04', x'05') ORDER BY id").unwrap()
            .query_map([], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap();
        assert_eq!(seen, vec![None, Some("SYN-A".into())]);
        s.board_written(&a.id, 1, &set("SYN-A"), &set("SYN-A2"), 8).unwrap();
        s.set_cell_type(&a.id, 1, Some("{}")).unwrap();
        let b = s.create_installation("B", None, vec![]).unwrap();
        s.board_seen(&b.id, 1, &set("SYN-X"), &SerialValue::NoAnswer, 9).unwrap();
        s.delete_installation(&a.id).unwrap();
        for table in ["boards", "serial_alias", "param_snapshots", "place"] {
            let n: i64 = s.db.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0)).unwrap();
            assert_eq!(n, i64::from(table == "boards"), "{table}");
        }
    }

    #[test]
    fn a_connection_links_its_endpoint_to_the_chosen_installation() {
        let s = Store::open(&temp("link")).unwrap();
        let a = s.create_installation("A", None, vec![]).unwrap();
        let gw = ControlEndpoint::Tcp { addr: "GW:4196".into() };
        // CAN socket bus of an installation without one: its CAN socket
        assert!(s.link_connection(&a.id, "tcp:gw:4196", gw.clone(), true, 5).unwrap());
        let i = s.installation(&a.id).unwrap();
        assert_eq!((i.control.clone(), i.endpoints.len(), i.last_connect), (Some(gw.clone()), 0, Some(5)));
        assert!(!s.link_connection(&a.id, "tcp:gw:4196", gw, true, 6).unwrap(), "known");
        // the first pack bus port is listed; another CAN socket (USB or network) never goes into the pack endpoints
        assert!(s.link_connection(&a.id, "serial:/dev/p", ControlEndpoint::Serial { path: "/dev/p".into() }, false, 7).unwrap());
        assert!(!s.link_connection(&a.id, "serial:/dev/c", ControlEndpoint::Serial { path: "/dev/c".into() }, true, 8).unwrap());
        assert!(!s.link_connection(&a.id, "tcp:gw2:4196", ControlEndpoint::Tcp { addr: "gw2:4196".into() }, true, 9).unwrap());
        // a stored RS485-1/2 port is not replaced by another one at connect
        assert!(!s.link_connection(&a.id, "tcp:gw3:4196", ControlEndpoint::Tcp { addr: "gw3:4196".into() }, false, 10).unwrap());
        // nor is the CAN socket's adapter set up as RS485-1/2
        let usb = ControlEndpoint::Serial { path: "/dev/cu.test-can".into() };
        let b = s.create_installation("B", Some(usb), vec!["serial:/dev/cu.test-can".into()]).unwrap();
        assert!(!s.link_connection(&b.id, "serial:/dev/cu.test", ControlEndpoint::Serial { path: "/dev/cu.test".into() }, false, 11).unwrap());
        assert_eq!(s.installation(&b.id).unwrap().endpoints, vec!["serial:/dev/cu.test-can".to_string()]);
        let i = s.installation(&a.id).unwrap();
        assert_eq!((i.endpoints.clone(), i.control.clone(), i.last_connect), (vec!["serial:/dev/p".to_string()], Some(ControlEndpoint::Tcp { addr: "GW:4196".into() }), Some(10)));
        assert!(s.link_connection("nope", "tcp:x:1", ControlEndpoint::Tcp { addr: "x:1".into() }, true, 9).is_err());
    }

    #[test]
    fn the_rs485_port_is_the_first_endpoint_that_is_not_the_can_socket() {
        let inst = |control: Option<ControlEndpoint>, eps: &[&str]| Installation {
            id: "i".into(), name: "I".into(), endpoints: eps.iter().map(|k| k.to_string()).collect(), control, master_serial: None, archived: false, legacy: None, last_connect: None,
        };
        let can = Some(ControlEndpoint::Serial { path: "/dev/cu.test-can".into() });
        // of any kind, in stored order: a network gateway before a USB port wins
        assert_eq!(pack_port(&inst(can.clone(), &["serial:/dev/cu.test-can", "tcp:192.0.2.7:4196", "serial:/dev/cu.test-a"])), Some("tcp:192.0.2.7:4196"));
        assert_eq!(pack_port(&inst(can.clone(), &["serial:/dev/cu.test-a", "tcp:192.0.2.7:4196"])), Some("serial:/dev/cu.test-a"));
        assert_eq!(pack_port(&inst(can, &["serial:/dev/cu.test-can"])), None);
        assert_eq!(pack_port(&inst(None, &[])), None);
    }

    #[test]
    fn a_can_gateway_appended_before_the_pack_port_moves_behind_it_once() {
        let path = temp("pack-first");
        drop(Store::open(&path).unwrap());
        {
            // a list of an earlier version: a second CAN gateway linked in front of the USB pack port
            let db = Connection::open(&path).unwrap();
            db.execute_batch(
                "INSERT INTO installations(id, name, control, created) VALUES ('a', 'A', '{\"kind\":\"tcp\",\"addr\":\"192.0.2.50:4196\"}', 1);
                 INSERT INTO installation_links VALUES ('a', 'tcp:gw.example:4196'), ('a', 'serial:/dev/cu.test');
                 INSERT INTO installations(id, name, control, created) VALUES ('b', 'B', '{\"kind\":\"serial\",\"path\":\"/dev/cu.can\"}', 2);
                 INSERT INTO installation_links VALUES ('b', 'tcp:192.0.2.51:4196'), ('b', 'serial:/dev/cu.can');
                 INSERT INTO installations(id, name, control, created) VALUES ('c', 'C', NULL, 3);
                 INSERT INTO installation_links VALUES ('c', 'serial:/dev/cu.p'), ('c', 'tcp:192.0.2.52:4196');
                 -- of later migrations
                 DROP TABLE devices;
                 DROP TABLE wiring;
                 DROP TABLE bms_records;
                 DROP TABLE mqtt;
                 DROP TABLE packs;
                 ALTER TABLE bootloader_pending DROP COLUMN bms_serial;",
            )
            .unwrap();
            db.pragma_update(None, "user_version", 4).unwrap();
        }
        let s = Store::open(&path).unwrap();
        let a = s.installation("a").unwrap();
        assert_eq!((pack_port(&a), a.endpoints.clone()), (Some("serial:/dev/cu.test"), vec!["serial:/dev/cu.test".to_string(), "tcp:gw.example:4196".to_string()]));
        // only a serial endpoint that is not the CAN socket moves; a list already in order stays
        assert_eq!(s.installation("b").unwrap().endpoints, vec!["tcp:192.0.2.51:4196".to_string(), "serial:/dev/cu.can".to_string()]);
        assert_eq!(s.installation("c").unwrap().endpoints, vec!["serial:/dev/cu.p".to_string(), "tcp:192.0.2.52:4196".to_string()]);
        assert!(crate::migrate::backups(&path).contains(&"maintenance.sqlite.bak-5".to_string()));
    }

    #[test]
    fn a_port_with_open_work_is_not_replaced() {
        let s = Store::open(&temp("ports-in-use")).unwrap();
        let can = ControlEndpoint::Tcp { addr: "192.0.2.10:4196".into() };
        let a = s.create_installation("A", Some(can.clone()), vec!["tcp:192.0.2.11:4196".into(), "serial:/dev/cu.test".into()]).unwrap();
        // the marker is set: the CAN socket may move (a gateway with a new address releases the master), not go
        s.set_master_read(&a.id, "{}", true, 1).unwrap();
        assert_eq!(s.save_installation(&Installation { control: None, ..a.clone() }), Err("maintenance-open".to_string()));
        let other_can = Installation { control: Some(ControlEndpoint::Tcp { addr: "192.0.2.12:4196".into() }), ..a.clone() };
        s.save_installation(&other_can).unwrap();
        s.save_installation(&a).unwrap();
        s.set_master_read(&a.id, "{}", false, 2).unwrap();
        s.save_installation(&Installation { control: None, ..a.clone() }).unwrap();
        s.save_installation(&a).unwrap();
        // an interrupted update on the RS485-1/2 port: neither replaced, nor moved back, nor dropped
        s.add_pending("tcp:192.0.2.11:4196", 3, "16.06.13", None, 3).unwrap();
        for eps in [vec!["serial:/dev/cu.test"], vec!["serial:/dev/cu.test", "tcp:192.0.2.11:4196"], vec![]] {
            let i = Installation { endpoints: eps.iter().map(|k| k.to_string()).collect(), ..a.clone() };
            assert_eq!(s.save_installation(&i), Err("pending-on-port".to_string()), "{eps:?}");
        }
        // the same port (written in another case) and other endpoints stay free; the CAN socket too
        let i = Installation { endpoints: vec!["TCP:192.0.2.11:4196".into()], control: Some(ControlEndpoint::Tcp { addr: "192.0.2.12:4196".into() }), ..a.clone() };
        s.save_installation(&i).unwrap();
        assert_eq!(s.installation(&a.id).unwrap().endpoints, vec!["tcp:192.0.2.11:4196".to_string()]);
    }

    #[test]
    fn a_write_confirmed_after_a_lost_answer_keeps_the_read_before_as_previous() {
        let s = Store::open(&temp("lost-answer")).unwrap();
        let a = s.create_installation("A", None, vec![]).unwrap();
        // the fresh read before the send, then (`AfterLost::snapshot`) only the block sent; the comparison read is none
        s.add_param_snapshot(&a.id, 2, SnapshotKind::Read, &[60], 10).unwrap();
        s.add_param_snapshot(&a.id, 2, crate::bms_memory::AfterLost::Written.snapshot().unwrap(), &[50], 11).unwrap();
        assert_eq!(s.last_write(&a.id, 2, None).unwrap(), LastWrite { at: Some(11), previous: Some(vec![60]) });
    }

    #[test]
    fn the_previous_state_of_a_write_belongs_to_the_board() {
        let s = Store::open(&temp("lastwrite")).unwrap();
        let a = s.create_installation("A", None, vec![]).unwrap();
        let snap = |at: i64, kind: SnapshotKind, b: u8| s.add_param_snapshot(&a.id, 3, kind, &[b], at).unwrap();
        assert_eq!(s.last_write(&a.id, 3, None).unwrap(), LastWrite::default());
        snap(10, SnapshotKind::Read, 1);
        snap(11, SnapshotKind::Read, 2);
        snap(13, SnapshotKind::Refused, 3);
        snap(14, SnapshotKind::Written, 4);
        assert_eq!(s.last_write(&a.id, 3, None).unwrap(), LastWrite { at: Some(14), previous: Some(vec![2]) }, "the read before the refused write");
        // refused, read (switches live), written: the read before the refusal
        snap(17, SnapshotKind::Read, 6);
        snap(18, SnapshotKind::Refused, 7);
        snap(19, SnapshotKind::Read, 8);
        snap(20, SnapshotKind::Written, 9);
        assert_eq!(s.last_write(&a.id, 3, None).unwrap(), LastWrite { at: Some(20), previous: Some(vec![6]) });
        // blocks moved in later (older time, higher id) sort by time
        s.import_snapshots(&a.id, &[(3, 5, "written".into(), vec![0])]).unwrap();
        assert_eq!(s.last_write(&a.id, 3, None).unwrap().at, Some(20));
        // another board at the place: the earlier board's write is no previous state of this one
        s.board_seen(&a.id, 3, &set("SYN-A"), &SerialValue::NoAnswer, 30).unwrap();
        snap(31, SnapshotKind::Written, 10);
        assert_eq!(s.last_write(&a.id, 3, Some("SYN-A")).unwrap().at, Some(31));
        assert_eq!(s.last_write(&a.id, 3, Some("SYN-B")).unwrap(), LastWrite::default());
        s.board_seen(&a.id, 3, &set("SYN-B"), &SerialValue::NoAnswer, 40).unwrap();
        assert_eq!(s.last_write(&a.id, 3, Some("SYN-B")).unwrap(), LastWrite::default());
        assert_eq!(s.last_write(&a.id, 3, None).unwrap().at, Some(20), "unclear blocks count, the other board's do not");
        let latest = s.latest_snapshots(&a.id).unwrap();
        assert_eq!(latest.iter().map(|x| (x.at, x.board)).collect::<Vec<_>>(), vec![(31, "previous")], "no block of the current board: the newest");
        snap(41, SnapshotKind::Read, 11);
        assert_eq!(s.latest_snapshots(&a.id).unwrap().iter().map(|x| (x.at, x.board)).collect::<Vec<_>>(), vec![(41, "current")]);
    }

    #[test]
    fn a_read_after_a_refused_write_marks_switches_that_may_be_live_only() {
        let s = Store::open(&temp("unconfirmed")).unwrap();
        let a = s.create_installation("A", None, vec![]).unwrap();
        let block = |sw: u8| { let mut b = vec![0; 169]; b[151] = sw; b };
        let snap = |at: i64, kind: SnapshotKind, sw: u8| s.add_param_snapshot(&a.id, 2, kind, &block(sw), at).unwrap();
        let flag = || s.latest_snapshots(&a.id).unwrap()[0].switches_unconfirmed;
        snap(10, SnapshotKind::Read, 1);
        assert!(!flag());
        // the write's fresh read (stored), refused, then a read with the refused switches live
        snap(11, SnapshotKind::Read, 1);
        snap(12, SnapshotKind::Refused, 5);
        snap(13, SnapshotKind::Read, 5);
        assert!(flag());
        // after a restart the stored switches are back
        snap(14, SnapshotKind::Read, 1);
        assert!(!flag());
        // switches neither refused nor stored (changed by another tool): no flag either
        snap(141, SnapshotKind::Read, 9);
        assert!(!flag());
        // a successful write in between clears it
        snap(15, SnapshotKind::Refused, 6);
        snap(16, SnapshotKind::Written, 7);
        snap(17, SnapshotKind::Read, 7);
        assert!(!flag());
    }

    #[test]
    fn a_merge_adds_and_keeps_what_the_target_has() {
        let s = Store::open(&temp("merge")).unwrap();
        let src = s.legacy_installation("gw:4196", 1).unwrap().unwrap();
        assert_eq!(s.legacy_installation("gw:4196", 2).unwrap(), Some(src.clone()), "once per old key");
        let dst = s.create_installation("Bank", Some(ControlEndpoint::Tcp { addr: "gw:4196".into() }), vec![]).unwrap();
        s.set_cell_type(&src, 1, Some("{\"cell\":\"a\"}")).unwrap();
        s.set_cell_type(&src, 2, Some("{\"cell\":\"b\"}")).unwrap();
        s.set_cell_type(&dst.id, 2, Some("{\"cell\":\"c\"}")).unwrap();
        s.set_groups(&src, Some("[1]")).unwrap();
        s.set_pairs(&dst.id, Some("[2]")).unwrap();
        s.set_pairs(&src, Some("[3]")).unwrap();
        s.set_notifications(&src, Some(r#"{"enabled":true}"#)).unwrap();
        s.set_devices(&src, Some(r#"{"defs":[1]}"#)).unwrap();
        s.set_devices(&dst.id, Some(r#"{"defs":[2]}"#)).unwrap();
        // devices on both sides that differ: refused, nothing moved
        assert_eq!(s.merge(&src, &dst.id, Value::Null, 7), Err("merge-devices-differ".into()));
        assert!(s.installation(&src).is_ok());
        assert_eq!(s.settings(&dst.id).unwrap().pairs.as_deref(), Some("[2]"));
        // the same devices on both sides (written differently): merged
        s.set_devices(&src, Some(r#"{ "defs": [ 2 ] }"#)).unwrap();
        s.add_param_snapshot(&src, 1, SnapshotKind::Read, &[1], 5).unwrap();
        s.add_log(Some(&src), Some(1), "flash", Some("16.06.13"), "f.log", 6).unwrap();
        assert_eq!(s.merge(&src, &src, Value::Null, 7), Err("merge-self".into()));
        let d = s.merge(&src, &dst.id, serde_json::json!({ "pack": 3 }), 7).unwrap();
        assert_eq!(d["not_taken"]["cell_types"]["2"], "{\"cell\":\"b\"}");
        assert_eq!(d["not_taken"]["pairs"], "[3]");
        let set = s.settings(&dst.id).unwrap();
        assert_eq!((set.cell_types.len(), set.groups.as_deref(), set.pairs.as_deref()), (2, Some("[1]"), Some("[2]")));
        assert_eq!(set.notifications.as_deref(), Some(r#"{"enabled":true}"#), "taken: the target had none");
        let n: i64 = s.db.query_row("SELECT COUNT(*) FROM notifications", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 1, "the source's row is gone");
        assert_eq!(set.devices.as_deref(), Some(r#"{"defs":[2]}"#), "the target's own stay");
        assert_eq!(s.db.query_row("SELECT COUNT(*) FROM devices", [], |r| r.get::<_, i64>(0)).unwrap(), 1);
        let o = s.overview(&dst.id).unwrap();
        assert_eq!((o.counts.snapshots, o.counts.logs), (1, 1));
        assert_eq!(o.places[0].flash.as_ref().map(|l| l.release.as_deref()), Some(Some("16.06.13")));
        assert!(s.installation(&src).is_err());
        assert_eq!(s.legacy_installation("gw:4196", 8).unwrap(), Some(dst.id.clone()), "the old key now leads to the target");
        let n: i64 = s.db.query_row("SELECT COUNT(*) FROM moves WHERE kind = 'merge'", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 1);
        // deleting keeps the log files, without their installation
        s.delete_installation(&dst.id).unwrap();
        assert!(s.assigned_logs().unwrap().is_empty());
        assert_eq!(s.db.query_row("SELECT COUNT(*) FROM notifications", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
        assert_eq!(s.db.query_row("SELECT COUNT(*) FROM devices", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
        assert_eq!(s.legacy_installation("gw:4196", 9).unwrap(), None, "moved before, installation gone");
    }

    #[test]
    fn an_empty_devices_value_takes_the_sources_devices() {
        let s = Store::open(&temp("devices-empty")).unwrap();
        let src = s.create_installation("A", None, vec![]).unwrap();
        let dst = s.create_installation("B", None, vec![]).unwrap();
        let theirs = r#"{"defs":[{"id":"d1","name":"N","kind":"active-balancer","revs":[{"from":0,"trigger_mv":5}]}],"assign":{"1":[{"from":0,"device":"d1"}]}}"#;
        s.set_devices(&src.id, Some(theirs)).unwrap();
        // stored, but without definitions or assignments: no conflict, and the source's are taken
        s.set_devices(&dst.id, Some(r#"{"defs":[],"assign":{}}"#)).unwrap();
        let d = s.merge(&src.id, &dst.id, Value::Null, 7).unwrap();
        assert_eq!(s.settings(&dst.id).unwrap().devices.as_deref(), Some(theirs));
        assert!(d["not_taken"]["devices"].is_null());
    }

    #[test]
    fn devices_conflict_only_when_both_have_some_that_differ() {
        let d = |t: &str| Some(t.to_string());
        assert!(devices_conflict(&d(r#"{"defs":[{"id":"a"}],"assign":{}}"#), &d(r#"{"defs":[{"id":"b"}],"assign":{}}"#)));
        assert!(devices_conflict(&d(r#"{"defs":[],"assign":{"1":[{"from":0,"device":"a"}]}}"#), &d(r#"{"defs":[{"id":"b"}]}"#)));
        assert!(!devices_conflict(&d(r#"{"defs":[{"id":"a"}],"assign":{}}"#), &d(r#"{"assign":{},"defs":[{"id":"a"}]}"#)), "equal");
        assert!(!devices_conflict(&d(r#"{"defs":[{"id":"a"}]}"#), &None), "one side only");
        assert!(!devices_conflict(&d(r#"{"defs":[{"id":"a"}]}"#), &d(r#"{"defs":[],"assign":{"2":[]}}"#)), "empty");
        assert!(!devices_conflict(&d(r#"{"defs":[{"id":"a"}]}"#), &d("not json")), "unreadable");
    }

    #[test]
    fn an_existing_database_keeps_its_installations_and_copies_the_endpoints_once() {
        let path = temp("legacy");
        {
            let db = Connection::open(&path).unwrap();
            db.execute_batch(
                "CREATE TABLE installations(id TEXT PRIMARY KEY, name TEXT NOT NULL, control TEXT, created INTEGER NOT NULL);
                 CREATE TABLE installation_endpoints(endpoint TEXT PRIMARY KEY, installation TEXT NOT NULL);
                 CREATE TABLE master_state(installation TEXT PRIMARY KEY, state TEXT NOT NULL, at INTEGER NOT NULL);
                 CREATE TABLE flash_blocks(id INTEGER PRIMARY KEY, installation TEXT NOT NULL, pack INTEGER NOT NULL, reason TEXT NOT NULL,
                   expect TEXT, since INTEGER NOT NULL, cleared INTEGER, how TEXT);
                 INSERT INTO installations VALUES ('old', 'Old', '{\"kind\":\"tcp\",\"addr\":\"gw:4196\"}', 1);
                 INSERT INTO installations VALUES ('one', 'One', '{\"kind\":\"serial\",\"path\":\"/dev/c\"}', 2);
                 INSERT INTO installation_endpoints VALUES ('serial:/dev/p', 'old');
                 INSERT INTO installation_endpoints VALUES ('tcp:gw:4196', 'old');
                 INSERT INTO installation_endpoints VALUES ('serial:/dev/c', 'one');
                 INSERT INTO flash_blocks(installation, pack, reason, since) VALUES ('old', 3, 'update-unclear', 1);
                 INSERT INTO flash_blocks(installation, pack, reason, since) VALUES ('old', 4, 'master-unclear', 2);
                 INSERT INTO flash_blocks(installation, pack, reason, since, cleared) VALUES ('old', 5, 'bootloader-unclear', 3, 4);
                 INSERT INTO master_state VALUES ('old', '{\"state\":\"patched-on\"}', 7);
                 INSERT INTO master_state VALUES ('one', '{\"state\":\"no-0x64\"}', 8);",
            )
            .unwrap();
        }
        let s = Store::open(&path).unwrap();
        let old = s.installation("old").unwrap();
        assert_eq!((old.name.as_str(), old.endpoints.clone()), ("Old", vec!["serial:/dev/p".to_string()]));
        assert_eq!(old.control, Some(ControlEndpoint::Tcp { addr: "gw:4196".into() }));
        // the CAN socket key of an installation is no pack bus link
        assert!(s.installation("one").unwrap().endpoints.is_empty());
        // the open unclear update stays visible on the serial pack bus endpoint; master-unclear and cleared ones do not
        assert_eq!(s.all_pending().unwrap().iter().map(|p| (p.endpoint.as_str(), p.pack, p.since)).collect::<Vec<_>>(), vec![("serial:/dev/p", 3, 1)]);
        // a set marker stays in the banner
        assert_eq!(s.markers_on().unwrap().iter().map(|m| (m.installation.as_str(), m.at)).collect::<Vec<_>>(), vec![("old", 7)]);
        assert!(s.marker_last_on("old").unwrap() && !s.marker_last_on("one").unwrap());
        // the copy runs once: endpoints removed later are not copied back at the next start
        // (without the check of a port in use: the copied record stays open on purpose)
        s.atomic(|s| s.save_rows(&Installation { endpoints: vec![], ..old })).unwrap();
        drop(s);
        let s = Store::open(&path).unwrap();
        assert!(s.installation("old").unwrap().endpoints.is_empty());
        assert_eq!(s.all_pending().unwrap().len(), 1, "the copies run once");
        // the old tables stay, unread
        let n: i64 = s.db.query_row("SELECT COUNT(*) FROM flash_blocks", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 3);
    }

    #[test]
    fn a_kept_read_keeps_the_patch_it_was_taken_under() {
        let s = Store::open(&temp("snapshot-patch")).unwrap();
        let a = s.create_installation("A", None, vec![]).unwrap();
        let id = s.add_param_snapshot(&a.id, 1, SnapshotKind::Read, &[1, 2], 5).unwrap();
        s.set_snapshot_patch(id, r#"{"release":"16.06.13 MAINT 1.6"}"#).unwrap();
        s.add_param_snapshot(&a.id, 2, SnapshotKind::Read, &[3], 6).unwrap();
        let rows = s.latest_snapshots(&a.id).unwrap();
        assert_eq!(rows[0].patch.as_deref(), Some(r#"{"release":"16.06.13 MAINT 1.6"}"#));
        assert_eq!(rows[1].patch, None, "no proof then: nothing kept");
    }
}
