//! Narrow read queries on `maintenance.sqlite`. Nothing of the app's `Store` is reused, and every query selects only
//! allowed columns, so names, endpoints, links, `control`, `legacy`, the master serial, MQTT and file names can never be
//! fetched by accident (`QUERIES` is checked against a column allow list). The JSON settings (diagnosis, devices,
//! notifications, pack selection, wiring) are read only into their strict parsers (`stored.rs`).
//! Every query binds the installation as a parameter, also for direct ids.

use crate::error::{OrFail, Res};
use crate::query::health::Pair;
use rusqlite::{params, Connection, OptionalExtension};

/// Every SQL text of this module, for the column allow-list test.
pub const QUERIES: &[&str] = &[
    Q_INSTALLATIONS, Q_BOARDS, Q_ALIAS, Q_CELL_TYPES, Q_LAYOUT, Q_DEVICES, Q_SNAPSHOTS, Q_SNAPSHOT, Q_SNAPSHOT_PLACE, Q_SNAPSHOT_PLACE_BEFORE, Q_SNAPSHOT_PLACES, Q_SHOWN_OF, Q_SHOWN_ANY, Q_DECISIVE,
    Q_STORED_READ, Q_ARCHIVE, Q_ARCHIVE_STATS, Q_LOGS, Q_COUNTS, Q_LAST_LOG, Q_MASTER_READ, Q_PATCH_PROOF, Q_HARD_STOP, Q_EXPECTED, Q_FIRMWARE_SEEN, Q_SNAPSHOT_PATCH, Q_PENDING,
    Q_DIAGNOSIS, Q_LATEST_LOGS, Q_OUTCOME, Q_NOTIFICATIONS, Q_PACKS, Q_WIRING, Q_BOARD_ID, Q_MASTER_SERIAL, Q_LAST_CONNECT,
];

const Q_INSTALLATIONS: &str = "SELECT id, created, archived FROM installations ORDER BY created, rowid LIMIT ?1";
const Q_BOARDS: &str = "SELECT id, address, bms_serial, battery_serial, first_seen, last_seen, gone, current_at, serial_canonical,
    (SELECT COUNT(*) FROM serial_alias s WHERE s.board = boards.id), occupied_since FROM boards WHERE installation = ?1
  ORDER BY address, current_at IS NULL, current_at DESC, id DESC LIMIT ?2";
/// The one board of a place a String 2 names (its own or an alias): how many there are, and the lowest id.
const Q_BOARD_ID: &str = "SELECT COUNT(DISTINCT b.id), MIN(b.id) FROM boards b WHERE b.installation = ?1 AND b.address = ?2
  AND (b.bms_serial = ?3 OR EXISTS(SELECT 1 FROM serial_alias s WHERE s.board = b.id AND s.serial = ?3))";
/// When the master's serial was kept, and which board of the master's place it names: compared inside SQL, never read.
const Q_MASTER_SERIAL: &str = "SELECT m.at,
    (SELECT COUNT(DISTINCT b.id) FROM boards b WHERE b.installation = m.installation AND b.address = 0
       AND (b.bms_serial = m.serial OR EXISTS(SELECT 1 FROM serial_alias s WHERE s.board = b.id AND s.serial = m.serial))),
    (SELECT MIN(b.id) FROM boards b WHERE b.installation = m.installation AND b.address = 0
       AND (b.bms_serial = m.serial OR EXISTS(SELECT 1 FROM serial_alias s WHERE s.board = b.id AND s.serial = m.serial)))
  FROM master_serial m WHERE m.installation = ?1";
const Q_LAST_CONNECT: &str = "SELECT last_connect FROM installations WHERE id = ?1";
const Q_ALIAS: &str = "SELECT EXISTS(SELECT 1 FROM serial_alias WHERE board = ?1 AND board IN (SELECT id FROM boards WHERE installation = ?2) AND serial = ?3)";

/// Bounds of the lists read whole (far above any real installation): beyond them a tool answers `range_too_large`
/// instead of reading on.
pub const MAX_INSTALLATIONS: usize = 1000;
pub const MAX_BOARDS: usize = 500;
/// Stored JSON is bounded in SQL before it is copied or decoded: an assignment is a few bytes, the devices setting a
/// few KiB. Bounds count bytes (`length(CAST(x AS BLOB))`): `length` of a text counts characters up to a NUL.
pub const MAX_CELL_TYPE: i64 = 4096;
pub const MAX_DEVICES: i64 = 1024 * 1024;
/// The diagnosis setting: offsets and at most a few dozen measurements, far below this.
pub const MAX_DIAGNOSIS: i64 = 1024 * 1024;
const Q_CELL_TYPES: &str = "SELECT address, cell_type FROM place WHERE installation = ?1 AND length(CAST(cell_type AS BLOB)) <= ?2 ORDER BY address";
const Q_LAYOUT: &str = "SELECT groups, pairs FROM layout WHERE installation = ?1";
const Q_DIAGNOSIS: &str = "SELECT length(CAST(data AS BLOB)) <= ?2, CASE WHEN length(CAST(data AS BLOB)) <= ?2 THEN data END FROM diagnosis WHERE installation = ?1";
/// The notification settings: three numbers, a few dozen bytes.
pub const MAX_SETTING: i64 = 4096;
const Q_NOTIFICATIONS: &str = "SELECT length(CAST(data AS BLOB)) <= ?2, CASE WHEN length(CAST(data AS BLOB)) <= ?2 THEN data END FROM notifications WHERE installation = ?1";
const Q_PACKS: &str = "SELECT length(CAST(data AS BLOB)) <= ?2, CASE WHEN length(CAST(data AS BLOB)) <= ?2 THEN data END FROM packs WHERE installation = ?1";
const Q_WIRING: &str = "SELECT length(CAST(data AS BLOB)) <= ?2, CASE WHEN length(CAST(data AS BLOB)) <= ?2 THEN data END FROM wiring WHERE installation = ?1";
const Q_DEVICES: &str = "SELECT length(CAST(data AS BLOB)) <= ?2, CASE WHEN length(CAST(data AS BLOB)) <= ?2 THEN data END FROM devices WHERE installation = ?1";
const Q_SNAPSHOTS: &str = "SELECT id, address, bms_serial, at, kind FROM param_snapshots WHERE installation = ?1 AND (?2 IS NULL OR address = ?2)
  AND (at < ?3 OR (at = ?3 AND id < ?4)) AND id <= ?5 ORDER BY at DESC, id DESC LIMIT ?6";
const Q_SNAPSHOT: &str = "SELECT id, address, bms_serial, at, kind, block FROM param_snapshots WHERE id = ?1 AND installation = ?2";
const Q_SNAPSHOT_PLACE: &str = "SELECT id, address, bms_serial, at, kind, block FROM param_snapshots WHERE installation = ?1 AND address = ?2
  ORDER BY at DESC, id DESC LIMIT 5000";
const Q_SNAPSHOT_PLACE_BEFORE: &str = "SELECT id, address, bms_serial, at, kind, block FROM param_snapshots WHERE installation = ?1 AND address = ?2
  AND (at < ?3 OR (at = ?3 AND id < ?4)) ORDER BY at DESC, id DESC LIMIT 1000";
const Q_SNAPSHOT_PLACES: &str = "SELECT DISTINCT address FROM param_snapshots WHERE installation = ?1 ORDER BY address";
/// The newest read or written block of a board (its String 2 or an alias), whatever else the place holds.
const Q_SHOWN_OF: &str = "SELECT id, address, bms_serial, at, kind, block FROM param_snapshots WHERE installation = ?1 AND address = ?2
  AND kind IN ('read', 'written') AND (bms_serial = ?3 OR bms_serial IN (SELECT serial FROM serial_alias WHERE board = ?4)) ORDER BY at DESC, id DESC LIMIT 1";
const Q_LIMITS_BLOCK: &str = "SELECT id, address, bms_serial, at, kind, block FROM param_snapshots WHERE installation = ?1 AND address = ?2
  AND kind IN ('read', 'written') AND bms_serial = ?3 AND length(block) <= ?4 ORDER BY at DESC, id DESC LIMIT 1";
/// A board's earlier serials (bounded like the boards).
const Q_BOARD_ALIASES: &str = "SELECT DISTINCT serial FROM serial_alias WHERE board = ?1 LIMIT ?2";
/// A parameter block is 169 bytes; a larger stored one is never decoded.
const MAX_BLOCK: i64 = 1024;
const Q_SHOWN_ANY: &str = "SELECT id, address, bms_serial, at, kind, block FROM param_snapshots WHERE installation = ?1 AND address = ?2
  AND kind IN ('read', 'written') ORDER BY at DESC, id DESC LIMIT 1";
/// The newest write or refusal of the same board before a block: what decides the unconfirmed-switch rule.
const Q_DECISIVE: &str = "SELECT id, address, bms_serial, at, kind, block FROM param_snapshots WHERE installation = ?1 AND address = ?2
  AND bms_serial IS ?3 AND kind IN ('written', 'refused') AND (at < ?4 OR (at = ?4 AND id < ?5)) ORDER BY at DESC, id DESC LIMIT 1";
/// The newest read of the same board before a refusal (the stored state then).
const Q_STORED_READ: &str = "SELECT id, address, bms_serial, at, kind, block FROM param_snapshots WHERE installation = ?1 AND address = ?2
  AND bms_serial IS ?3 AND kind = 'read' AND (at < ?4 OR (at = ?4 AND id < ?5)) ORDER BY at DESC, id DESC LIMIT 1";
const Q_ARCHIVE: &str = "SELECT id, record, read_at, bms_serial FROM bms_records WHERE installation = ?1 AND address = ?2 AND id > ?3 AND id <= ?4 ORDER BY id LIMIT ?5";
const Q_ARCHIVE_STATS: &str = "SELECT COUNT(*), MAX(read_at), MAX(id) FROM bms_records WHERE installation = ?1 AND address = ?2";
const Q_LOGS: &str = "SELECT id, address, at, kind, release, result FROM logs WHERE installation = ?1 AND (at < ?2 OR (at = ?2 AND id < ?3)) AND id <= ?4
  ORDER BY at DESC, id DESC LIMIT ?5";
const Q_COUNTS: &str = "SELECT (SELECT COUNT(*) FROM param_snapshots WHERE installation = ?1), (SELECT COUNT(*) FROM logs WHERE installation = ?1),
  (SELECT COUNT(*) FROM bms_records WHERE installation = ?1), (SELECT MAX(id) FROM param_snapshots WHERE installation = ?1),
  (SELECT MAX(id) FROM logs WHERE installation = ?1)";
const Q_LAST_LOG: &str = "SELECT id, address, at, kind, release, result FROM logs WHERE installation = ?1 AND address = ?2 ORDER BY at DESC, id DESC LIMIT 1";

/// The firmware evidence of an installation: bounded before it is copied or decoded. `master_read.data` and
/// `param_snapshots.patch` are JSON the app wrote; everything is parsed strictly below, text never passes.
pub const MAX_MASTER_READ: i64 = 16 * 1024;
pub const MAX_PATCH: i64 = 4 * 1024;
pub const MAX_FIRMWARE_ROWS: usize = 500;
const Q_MASTER_READ: &str = "SELECT length(CAST(data AS BLOB)) <= ?2, CASE WHEN length(CAST(data AS BLOB)) <= ?2 THEN data END, marker_on, at FROM master_read WHERE installation = ?1";
const Q_PATCH_PROOF: &str = "SELECT address, bms_serial, release, source, at FROM patch_proof WHERE installation = ?1 ORDER BY address";
const Q_HARD_STOP: &str = "SELECT address, board, bms_serial, at FROM hard_stop_seen WHERE installation = ?1 AND observed = 1 ORDER BY address";
const Q_EXPECTED: &str = "SELECT master_board, slaves, at FROM maint_expected WHERE installation = ?1";
const Q_FIRMWARE_SEEN: &str = "SELECT address, board, oem_major, oem_minor, oem_at, oem_source, can_code, can_at, ext_state, ext_format, base_major, base_minor, base_rev,
  patch_major, patch_minor, patch_rev, build_id, image_flags, read_caps, ext_at, ext_source, image_at FROM firmware_seen WHERE installation = ?1 ORDER BY address, board LIMIT ?2";
const Q_SNAPSHOT_PATCH: &str = "SELECT length(CAST(patch AS BLOB)) <= ?3, CASE WHEN length(CAST(patch AS BLOB)) <= ?3 THEN patch END FROM param_snapshots WHERE id = ?1 AND installation = ?2";
/// Only records an installation-bound flash wrote for this installation (step 16), still open, and applicable: without a
/// String 2, or with one that is a board (or an alias of one) of this installation at that address; of those the
/// newest per address. Never the endpoint.
const Q_PENDING: &str = "SELECT pack, release, since, bms_serial FROM (
    SELECT pack, release, since, bms_serial, ROW_NUMBER() OVER (PARTITION BY pack ORDER BY id DESC) AS newest FROM bootloader_pending p
    WHERE installation = ?1 AND cleared IS NULL AND (how IS NULL OR how IN ('flashed', 'preflight', 'answered', 'confirmed'))
      AND (bms_serial IS NULL
        OR EXISTS (SELECT 1 FROM boards b WHERE b.installation = ?1 AND b.address = p.pack AND b.bms_serial = p.bms_serial)
        OR EXISTS (SELECT 1 FROM serial_alias s JOIN boards b ON b.id = s.board WHERE b.installation = ?1 AND b.address = p.pack AND s.serial = p.bms_serial)))
  WHERE newest = 1 ORDER BY pack LIMIT 64";

/// An installation as the reader knows it: no name, ever. `n` numbers all installations by creation order, so a label
/// stays the same whatever the scope.
#[derive(Clone, Debug, PartialEq)]
pub struct Inst {
    pub id: String,
    pub created: i64,
    pub archived: bool,
    pub n: usize,
}

pub fn installations(c: &Connection) -> Res<Vec<Inst>> {
    let mut st = c.prepare_cached(Q_INSTALLATIONS).or_fail()?;
    let rows = st.query_map([MAX_INSTALLATIONS as i64 + 1], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, bool>(2)?))).or_fail()?;
    let mut out = vec![];
    for (i, row) in rows.enumerate() {
        if i == MAX_INSTALLATIONS {
            return Err(crate::error::Fail::new(crate::error::Code::RangeTooLarge, 77));
        }
        let (id, created, archived) = row.or_fail()?;
        out.push(Inst { id, created, archived, n: i + 1 });
    }
    Ok(out)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Board {
    pub id: i64,
    pub address: u8,
    pub bms_serial: String,
    pub battery_serial: Option<String>,
    pub first_seen: i64,
    pub last_seen: i64,
    pub gone: bool,
    /// the place's current board (made current last and not marked gone)
    pub current: bool,
    /// when it was made or confirmed current last (`current_at` advances on reconfirmation)
    pub current_at: Option<i64>,
    /// its String 2 was recorded from canonical raw bytes; None: before that was known
    pub canonical: Option<bool>,
    pub aliases: i64,
    /// when its current stay at the place began (not moved by a reconfirmation); None: not known (before it was kept)
    pub occupied_since: Option<i64>,
}

/// The boards of an installation, per place newest first; the first of a place is current unless marked gone.
pub fn boards(c: &Connection, inst: &str) -> Res<Vec<Board>> {
    let mut st = c.prepare_cached(Q_BOARDS).or_fail()?;
    let rows: Vec<Board> = st
        .query_map(params![inst, MAX_BOARDS as i64 + 1], |r| {
            Ok(Board {
                id: r.get(0)?,
                address: r.get(1)?,
                bms_serial: r.get(2)?,
                battery_serial: r.get(3)?,
                first_seen: r.get(4)?,
                last_seen: r.get(5)?,
                gone: r.get::<_, Option<i64>>(6)?.is_some(),
                current: false,
                current_at: r.get(7)?,
                canonical: r.get::<_, Option<i64>>(8)?.map(|c| c != 0),
                aliases: r.get(9)?,
                occupied_since: r.get(10)?,
            })
        })
        .or_fail()?
        .collect::<rusqlite::Result<_>>()
        .or_fail()?;
    if rows.len() > MAX_BOARDS {
        return Err(crate::error::Fail::new(crate::error::Code::RangeTooLarge, 78));
    }
    let mut last: Option<u8> = None;
    Ok(rows.into_iter().map(|mut b| {
        b.current = last != Some(b.address) && !b.gone;
        last = Some(b.address);
        b
    }).collect())
}

/// Check the actual serial against every alias without loading the board's alias history.
pub fn board_of(c: &Connection, inst: &str, serial: Option<&str>, current: Option<&Board>) -> Res<&'static str> {
    let (Some(s), Some(b)) = (serial, current) else { return Ok("unclear") };
    let matches = b.bms_serial == s || c.prepare_cached(Q_ALIAS).or_fail()?.query_row(params![b.id, inst, s], |r| r.get::<_, bool>(0)).or_fail()?;
    Ok(if matches { "current" } else { "previous" })
}

/// The one board of the place `address` a String 2 names (its own serial or an alias); None: none, or several share
/// it (unclear).
pub fn board_id_of(c: &Connection, inst: &str, address: u8, serial: Option<&str>) -> Res<Option<i64>> {
    let Some(s) = serial else { return Ok(None) };
    let (n, id): (i64, Option<i64>) = c.prepare_cached(Q_BOARD_ID).or_fail()?.query_row(params![inst, address, s], |r| Ok((r.get(0)?, r.get(1)?))).or_fail()?;
    Ok(id.filter(|_| n == 1))
}

/// Which board of the place `address` a stored item was read from, both public fields from one unique id: "current" /
/// "previous" with its reference, or "unclear" and none (no serial, none or several boards with it).
pub fn attribution(c: &Connection, inst: &str, address: u8, serial: Option<&str>, boards: &[Board]) -> Res<(&'static str, Option<String>)> {
    let id = board_id_of(c, inst, address, serial)?;
    let current = boards.iter().find(|b| b.address == address && b.current).map(|b| b.id);
    Ok(match id {
        Some(i) if Some(i) == current => ("current", board_ref(boards, id)),
        Some(_) => ("previous", board_ref(boards, id)),
        None => ("unclear", None),
    })
}

/// The neutral reference of a board: `b<n>` by the order its rows were made in the installation.
pub fn board_ref(boards: &[Board], id: Option<i64>) -> Option<String> {
    let id = id?;
    let mut ids: Vec<i64> = boards.iter().map(|b| b.id).collect();
    ids.sort_unstable();
    ids.iter().position(|x| *x == id).map(|n| format!("b{}", n + 1))
}

/// When the master's serial was kept, and its board at the master's place: "current", "previous" (another board
/// there), "unclear" (none or several); None: none kept.
pub fn master_serial(c: &Connection, inst: &str, boards: &[Board]) -> Res<Option<(i64, &'static str, Option<String>)>> {
    let row: Option<(i64, i64, Option<i64>)> = c.query_row(Q_MASTER_SERIAL, [inst], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional().or_fail()?;
    Ok(row.map(|(at, n, id)| {
        let id = id.filter(|_| n == 1);
        let current = boards.iter().find(|b| b.address == 0 && b.current).map(|b| b.id);
        let board = match id {
            Some(i) if Some(i) == current => "current",
            Some(_) => "previous",
            None => "unclear",
        };
        (at, board, board_ref(boards, id))
    }))
}

pub fn last_connect(c: &Connection, inst: &str) -> Res<Option<i64>> {
    Ok(c.query_row(Q_LAST_CONNECT, [inst], |r| r.get(0)).optional().or_fail()?.flatten())
}

/// The last write at a block's place as the app shows it (`Store::last_write` without an expected board): the newest
/// written block of the current board (or of an unclear one), and the newest read before it, cleared by a refusal
/// before (older than) it; another board's blocks do not count.
pub fn last_write(c: &Connection, inst: &str, address: u8, current: Option<&Board>, check: &dyn Fn() -> Res<()>) -> Res<Option<(Snap, Option<Snap>)>> {
    // the whole history newest first, in bounded batches (never a cut list), until the scan is decided
    let mut st = c.prepare_cached(Q_SNAPSHOT_PLACE_BEFORE).or_fail()?;
    let (mut before, mut written, mut previous): ((i64, i64), Option<Snap>, Option<Snap>) = ((i64::MAX, i64::MAX), None, None);
    loop {
        check()?;
        let batch: Vec<Snap> = st.query_map(params![inst, address, before.0, before.1], snap_row).or_fail()?.collect::<rusqlite::Result<_>>().or_fail()?;
        let Some(last) = batch.last() else { break };
        before = (last.at, last.id);
        for s in batch {
            if !matches!(board_of(c, inst, s.bms_serial.as_deref(), current)?, "current" | "unclear") {
                continue;
            }
            match (&written, s.kind.as_str()) {
                (None, "written") => written = Some(s),
                (None, _) => {}
                (Some(_), "read") if previous.is_none() => previous = Some(s),
                (Some(_), "refused") => previous = None,
                (Some(w), "written") => return Ok(Some((w.clone(), previous))),
                _ => {}
            }
        }
    }
    Ok(written.map(|w| (w, previous)))
}

/// The cell model id of each place: the app stores an assignment (`{"cell": <id>, "parallel": n}`, `packCheck.ts`);
/// an unreadable one is left out.
pub fn cell_types(c: &Connection, inst: &str) -> Res<Vec<(u8, String)>> {
    Ok(cell_assignments(c, inst)?.into_iter().map(|(a, id, _)| (a, id)).collect())
}

/// Each place's assignment: model id and cells in parallel (`packCheck.ts` `parseAssignments`: a number ≥ 1).
pub fn cell_assignments(c: &Connection, inst: &str) -> Res<Vec<(u8, String, f64)>> {
    let mut st = c.prepare_cached(Q_CELL_TYPES).or_fail()?;
    // an oversized assignment is left out like an unreadable one
    let rows: Vec<(u8, String)> = st.query_map(params![inst, MAX_CELL_TYPE], |r| Ok((r.get(0)?, r.get(1)?))).or_fail()?.collect::<rusqlite::Result<_>>().or_fail()?;
    Ok(rows.into_iter().filter_map(|(a, t)| assignment_of(&t).map(|(id, n)| (a, id, n))).collect())
}

#[cfg(test)]
fn cell_of(stored: &str) -> Option<String> {
    assignment_of(stored).map(|x| x.0)
}

fn assignment_of(stored: &str) -> Option<(String, f64)> {
    let v: serde_json::Value = serde_json::from_str(stored).ok()?;
    let parallel = v["parallel"].as_f64().filter(|p| p.is_finite() && *p >= 1.0)?;
    v["cell"].as_str().filter(|id| !id.is_empty() && id.len() <= 200).map(|id| (id.to_string(), parallel))
}

/// The block `cell_limits` takes for a place: the newest read or written one of its current board (its String 2 or an
/// alias), bounded in SQL.
/// The newest whose serial names this board alone (an alias another board of the place also has names none): the
/// board's serials are resolved first, then each one's newest block taken, so no number of ambiguous blocks hides it.
pub fn limits_block(c: &Connection, inst: &str, board: &Board) -> Res<Option<Snap>> {
    let mut serials: Vec<String> = vec![board.bms_serial.clone()];
    let mut st = c.prepare_cached(Q_BOARD_ALIASES).or_fail()?;
    serials.extend(st.query_map(params![board.id, MAX_BOARDS as i64], |r| r.get::<_, String>(0)).or_fail()?.collect::<rusqlite::Result<Vec<_>>>().or_fail()?);
    let mut best: Option<Snap> = None;
    for serial in serials {
        if board_id_of(c, inst, board.address, Some(&serial))? != Some(board.id) {
            continue;
        }
        let s = c.query_row(Q_LIMITS_BLOCK, params![inst, board.address, serial, MAX_BLOCK], snap_row).optional().or_fail()?;
        if let Some(s) = s.filter(|s| best.as_ref().is_none_or(|b| (s.at, s.id) > (b.at, b.id))) {
            best = Some(s);
        }
    }
    Ok(best)
}

/// Groups (pack membership only, names dropped) and pairs, read leniently like `groups.ts` / `pairs.ts`.
pub fn layout(c: &Connection, inst: &str) -> Res<(Vec<Vec<u8>>, Vec<Pair>)> {
    let mut st = c.prepare_cached(Q_LAYOUT).or_fail()?;
    let mut rows = st.query([inst]).or_fail()?;
    let Some(row) = rows.next().or_fail()? else { return Ok((vec![], vec![])) };
    // Bound the borrowed source before copying or parsing nested arrays, even if projection
    // would drop most of its text. The projected output has its own smaller budget.
    let text = |index| match row.get_ref(index).or_fail()? {
        rusqlite::types::ValueRef::Null => Ok(&[][..]),
        rusqlite::types::ValueRef::Text(s) => Ok(s),
        _ => Err(crate::error::Fail::new(crate::error::Code::Internal, 87)),
    };
    let (groups, pairs) = (text(0)?, text(1)?);
    if groups.len() + pairs.len() > 2 * crate::mcp::out::MAX_BYTES {
        return Err(crate::error::Fail::new(crate::error::Code::RangeTooLarge, 85));
    }
    Ok(parse_layout(groups, pairs))
}

/// The stored groups and pairs texts as `layout` reads them (also the app's copy for the live cache).
pub fn parse_layout(groups: &[u8], pairs: &[u8]) -> (Vec<Vec<u8>>, Vec<Pair>) {
    let parse = |t: &[u8]| serde_json::from_slice::<serde_json::Value>(t).unwrap_or_default();
    let groups = parse(groups)
        .as_array()
        .map(|a| {
            a.iter()
                .filter(|g| g["name"].is_string())
                .filter_map(|g| g["packs"].as_array()?.iter().map(|p| p.as_u64().and_then(|p| u8::try_from(p).ok())).collect::<Option<Vec<u8>>>())
                .collect()
        })
        .unwrap_or_default();
    let pairs = parse(pairs)
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|p| Some(Pair { plus: u8::try_from(p["plus"].as_u64()?).ok()?, minus: u8::try_from(p["minus"].as_u64()?).ok()? }))
                .collect()
        })
        .unwrap_or_default();
    (groups, pairs)
}

/// The stored devices setting (JSON; its names and ids are replaced before anything is returned).
pub fn devices(c: &Connection, inst: &str) -> Res<serde_json::Value> {
    Ok(devices_text(c, inst)?.and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default())
}

/// The devices setting's text (bounded), for its strict parser and the revision of a cursor over it.
pub fn devices_text(c: &Connection, inst: &str) -> Res<Option<String>> {
    let row: Option<(bool, Option<String>)> = c.query_row(Q_DEVICES, params![inst, MAX_DEVICES], |r| Ok((r.get(0)?, r.get(1)?))).optional().or_fail()?;
    match row {
        Some((false, _)) => Err(crate::error::Fail::new(crate::error::Code::RangeTooLarge, 88)),
        Some((true, t)) => Ok(t),
        None => Ok(None),
    }
}

/// The stored diagnosis setting as its text (bounded in SQL; `range_too_large` beyond), None: none stored. The text
/// never leaves the reader: `stored::diagnosis` takes numbers only, and its hash seals a cursor.
pub fn diagnosis(c: &Connection, inst: &str) -> Res<Option<String>> {
    let row: Option<(bool, Option<String>)> = c.query_row(Q_DIAGNOSIS, params![inst, MAX_DIAGNOSIS], |r| Ok((r.get(0)?, r.get(1)?))).optional().or_fail()?;
    match row {
        Some((false, _)) => Err(crate::error::Fail::new(crate::error::Code::RangeTooLarge, 142)),
        Some((true, t)) => Ok(t),
        None => Ok(None),
    }
}

/// A small JSON setting's text: Ok(None) none stored, Err(()) beyond its bound (not read), else the text.
fn small_setting(c: &Connection, sql: &str, inst: &str) -> Res<Result<Option<String>, ()>> {
    let row: Option<(bool, Option<String>)> = c.query_row(sql, params![inst, MAX_SETTING], |r| Ok((r.get(0)?, r.get(1)?))).optional().or_fail()?;
    Ok(match row {
        Some((false, _)) => Err(()),
        Some((true, t)) => Ok(t),
        None => Ok(None),
    })
}

/// The pack selection's and the wiring's text (≤ `MAX_SETTING`, for `stored::pack_selection` / `stored::inverter`).
pub fn packs_text(c: &Connection, inst: &str) -> Res<Result<Option<String>, ()>> {
    small_setting(c, Q_PACKS, inst)
}
pub fn wiring_text(c: &Connection, inst: &str) -> Res<Result<Option<String>, ()>> {
    small_setting(c, Q_WIRING, inst)
}

/// The notification settings' text (≤ `MAX_SETTING`, for `stored::notifications`).
pub fn notifications_text(c: &Connection, inst: &str) -> Res<Result<Option<String>, ()>> {
    small_setting(c, Q_NOTIFICATIONS, inst)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Snap {
    pub id: i64,
    pub address: u8,
    pub bms_serial: Option<String>,
    pub at: i64,
    pub kind: String,
    pub block: Vec<u8>,
}

/// Snapshots newest first (by time, then id, as the app orders them), before (`at`, `id`) and at or below the
/// high-water mark `hwm` (an id).
pub fn snapshots(c: &Connection, inst: &str, address: Option<u8>, before: (i64, i64), hwm: i64, limit: usize) -> Res<Vec<Snap>> {
    let mut st = c.prepare_cached(Q_SNAPSHOTS).or_fail()?;
    let rows = st
        .query_map(params![inst, address, before.0, before.1, hwm, limit as i64], |r| {
            Ok(Snap { id: r.get(0)?, address: r.get(1)?, bms_serial: r.get(2)?, at: r.get(3)?, kind: r.get(4)?, block: vec![] })
        })
        .or_fail()?
        .collect::<rusqlite::Result<_>>()
        .or_fail()?;
    Ok(rows)
}

pub fn snapshot(c: &Connection, inst: &str, id: i64) -> Res<Option<Snap>> {
    c.query_row(Q_SNAPSHOT, params![id, inst], snap_row).optional().or_fail()
}

/// The blocks of a place, newest first (bounded), for the unconfirmed-switch rule.
pub fn place_snapshots(c: &Connection, inst: &str, address: u8) -> Res<Vec<Snap>> {
    let mut st = c.prepare_cached(Q_SNAPSHOT_PLACE).or_fail()?;
    let rows = st.query_map(params![inst, address], snap_row).or_fail()?.collect::<rusqlite::Result<_>>().or_fail()?;
    Ok(rows)
}

/// The block the app shows for each place (`maint_store::latest_snapshots`): the newest read or written block of the
/// current board, else the newest at all, with the unconfirmed-switch flag. Each by a direct query over the whole
/// history, never a cut list.
pub fn latest_per_place(c: &Connection, inst: &str, boards: &[Board]) -> Res<Vec<(Snap, bool)>> {
    let mut st = c.prepare_cached(Q_SNAPSHOT_PLACES).or_fail()?;
    let addresses: Vec<u8> = st.query_map([inst], |r| r.get(0)).or_fail()?.collect::<rusqlite::Result<_>>().or_fail()?;
    let mut out = vec![];
    for a in addresses {
        let current = boards.iter().find(|b| b.address == a && b.current);
        let own = match current {
            Some(b) => c.query_row(Q_SHOWN_OF, params![inst, a, b.bms_serial, b.id], snap_row).optional().or_fail()?,
            None => None,
        };
        let shown = match own {
            Some(s) => Some(s),
            None => c.query_row(Q_SHOWN_ANY, params![inst, a], snap_row).optional().or_fail()?,
        };
        if let Some(s) = shown {
            let flag = unconfirmed(c, inst, &s)?;
            out.push((s, flag));
        }
    }
    Ok(out)
}

/// The unconfirmed-switch rule (`switches_unconfirmed`) on the whole history of the block's board: the newest write or
/// refusal before it decides; after a refusal, the read right before that refusal is the stored state.
pub fn unconfirmed(c: &Connection, inst: &str, read: &Snap) -> Res<bool> {
    if read.kind != "read" {
        return Ok(false);
    }
    let Some(d) = c.query_row(Q_DECISIVE, params![inst, read.address, read.bms_serial, read.at, read.id], snap_row).optional().or_fail()? else { return Ok(false) };
    if d.kind != "refused" || switches_of(&d.block) != switches_of(&read.block) {
        return Ok(false);
    }
    let stored = c.query_row(Q_STORED_READ, params![inst, read.address, read.bms_serial, d.at, d.id], snap_row).optional().or_fail()?;
    Ok(stored.is_none_or(|y| switches_of(&y.block) != switches_of(&read.block)))
}

fn snap_row(r: &rusqlite::Row) -> rusqlite::Result<Snap> {
    Ok(Snap { id: r.get(0)?, address: r.get(1)?, bms_serial: r.get(2)?, at: r.get(3)?, kind: r.get(4)?, block: r.get(5)? })
}

/// The function switches of a parameter block (bytes 151..159), None for a block too short.
fn switches_of(block: &[u8]) -> Option<&[u8]> {
    block.get(151..159)
}

/// The app's rule (`maint_store::switches_unconfirmed`): a read (newest first, `older` after it, same board only) that
/// follows a refused write with no write in between, shows the refused block's switches, and differs from the read right
/// before the refusal. Its switches may be live in RAM only.
pub fn switches_unconfirmed(read: &Snap, older: &[Snap]) -> bool {
    if read.kind != "read" {
        return false;
    }
    let mut same = older.iter().filter(|x| x.bms_serial == read.bms_serial);
    while let Some(x) = same.next() {
        match x.kind.as_str() {
            "written" => return false,
            "refused" => {
                if switches_of(&x.block) != switches_of(&read.block) {
                    return false;
                }
                let stored = same.find(|y| y.kind == "read");
                return stored.is_none_or(|y| switches_of(&y.block) != switches_of(&read.block));
            }
            _ => {}
        }
    }
    false
}

/// Records of the packs' own history archive, oldest first, after `after` and at or below `hwm`.
pub type ArchiveRow = (i64, Vec<u8>, i64, Option<String>);

/// Records of the packs' own history archive, oldest first, with the String 2 checked for their read.
pub fn archive(c: &Connection, inst: &str, pack: u8, after: i64, hwm: i64, limit: usize) -> Res<Vec<ArchiveRow>> {
    let mut st = c.prepare_cached(Q_ARCHIVE).or_fail()?;
    let rows = st.query_map(params![inst, pack, after, hwm, limit as i64], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).or_fail()?.collect::<rusqlite::Result<_>>().or_fail()?;
    Ok(rows)
}

/// Count, newest read time and highest id of a pack's archive.
pub fn archive_stats(c: &Connection, inst: &str, pack: u8) -> Res<(i64, Option<i64>, Option<i64>)> {
    c.query_row(Q_ARCHIVE_STATS, params![inst, pack], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).or_fail()
}

#[derive(Clone, Debug, PartialEq)]
pub struct Log {
    pub id: i64,
    pub address: Option<u8>,
    pub at: i64,
    pub kind: String,
    pub release: Option<String>,
    pub result: Option<String>,
}

fn log_row(r: &rusqlite::Row) -> rusqlite::Result<Log> {
    Ok(Log { id: r.get(0)?, address: r.get(1)?, at: r.get(2)?, kind: r.get(3)?, release: r.get(4)?, result: r.get(5)? })
}

/// Firmware logs newest first, before (`at`, `id`) and at or below `hwm`.
pub fn logs(c: &Connection, inst: &str, before: (i64, i64), hwm: i64, limit: usize) -> Res<Vec<Log>> {
    let mut st = c.prepare_cached(Q_LOGS).or_fail()?;
    let rows = st.query_map(params![inst, before.0, before.1, hwm, limit as i64], log_row).or_fail()?.collect::<rusqlite::Result<_>>().or_fail()?;
    Ok(rows)
}

pub fn last_log(c: &Connection, inst: &str, address: u8) -> Res<Option<Log>> {
    c.query_row(Q_LAST_LOG, params![inst, address], log_row).optional().or_fail()
}

/// Snapshots, logs and archive records of an installation, and the highest snapshot and log ids (high-water marks).
pub struct Counts {
    pub snapshots: i64,
    pub logs: i64,
    pub records: i64,
    pub max_snapshot: Option<i64>,
    pub max_log: Option<i64>,
}

pub fn counts(c: &Connection, inst: &str) -> Res<Counts> {
    c.query_row(Q_COUNTS, [inst], |r| Ok(Counts { snapshots: r.get(0)?, logs: r.get(1)?, records: r.get(2)?, max_snapshot: r.get(3)?, max_log: r.get(4)? })).or_fail()
}

/// The master as last read by the app (`master_read`, written from `maint::MasterView`), parsed strictly: enums from
/// their lists, numbers in their formats, the build only by the full tuple; everything else is dropped.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct MasterRead {
    pub kind: &'static str,
    /// the catalog's name of the build (by tuple), else None
    pub release: Option<&'static str>,
    /// the patch version as numbers (format 5: three, TEMP format 3: two)
    pub patch: Option<Vec<u8>>,
    pub base: Option<[Option<u8>; 3]>,
    pub marker: Option<&'static str>,
    pub slaves: Option<u8>,
    pub polling: Option<&'static str>,
    /// the marker last seen on, kept apart from what the read showed
    pub marker_retained: bool,
    pub at: i64,
}

fn numbers(s: &str, parts: std::ops::RangeInclusive<usize>) -> Option<Vec<u8>> {
    let v: Vec<&str> = s.split('.').collect();
    if !parts.contains(&v.len()) || v.iter().any(|p| p.is_empty() || p.len() > 3 || !p.bytes().all(|c| c.is_ascii_digit())) {
        return None;
    }
    v.iter().map(|p| p.parse().ok()).collect()
}

/// `master_read` of the installation, bounded in SQL and parsed strictly.
pub fn master_read(c: &Connection, inst: &str) -> Res<Option<MasterRead>> {
    let row: Option<(bool, Option<String>, bool, i64)> = c.query_row(Q_MASTER_READ, params![inst, MAX_MASTER_READ], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).optional().or_fail()?;
    let Some((fits, data, marker_on, at)) = row else { return Ok(None) };
    let v: serde_json::Value = if fits { data.and_then(|d| serde_json::from_str(&d).ok()).unwrap_or_default() } else { serde_json::Value::Null };
    let s = |k: &str| v.get(k).and_then(|x| x.as_str());
    let pick = |k: &str, list: &[&'static str]| s(k).and_then(|x| list.iter().find(|l| **l == x).copied());
    let patch = s("patch").and_then(|p| numbers(p, 2..=3));
    let base = s("base").and_then(|b| {
        let (head, rev) = b.rsplit_once('.')?;
        let ab = numbers(head, 2..=2)?;
        let rev = if rev == "?" { None } else { Some(numbers(rev, 1..=1)?[0]) };
        Some([Some(ab[0]), Some(ab[1]), rev])
    });
    let build = s("build_id").filter(|b| b.len() == 16 && b.bytes().all(|c| c.is_ascii_hexdigit()));
    let release = match (&patch, &base, build) {
        (Some(p), Some([Some(a), Some(b), Some(r)]), Some(id)) => {
            let format = if p.len() == 3 { 5 } else { 3 };
            // the one matcher of every view (`catalog::listed`, the flash crate's tuple); the reported revision is kept apart
            crate::catalog::listed(format, [*a, *b, *r], [p[0], p[1]], id).map(|x| x.name)
        }
        _ => None,
    };
    Ok(Some(MasterRead {
        kind: pick("kind", &["patched", "unknown-patch", "no-0x64", "unknown"]).unwrap_or("unknown"),
        release,
        patch,
        base,
        marker: pick("marker", &["off", "on", "foreign"]),
        slaves: v.get("slaves").and_then(|x| x.as_u64()).and_then(|n| u8::try_from(n).ok()),
        polling: pick("polling", &["unverified", "no-slaves"]),
        marker_retained: marker_on,
        at,
    }))
}

/// A stored version proof of a place (bound to the board's String 2).
#[derive(Clone, Debug, PartialEq)]
pub struct Proof {
    pub address: u8,
    pub bms_serial: String,
    pub release: &'static str,
    /// "flash" or "user"
    pub source: &'static str,
    pub at: i64,
}

pub fn proofs(c: &Connection, inst: &str) -> Res<Vec<Proof>> {
    let mut st = c.prepare_cached(Q_PATCH_PROOF).or_fail()?;
    let rows = st
        .query_map([inst], |r| Ok((r.get::<_, u8>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?, r.get::<_, i64>(4)?)))
        .or_fail()?
        .collect::<rusqlite::Result<Vec<_>>>()
        .or_fail()?;
    Ok(rows
        .into_iter()
        .map(|(address, bms_serial, release, source, at)| {
            // a user's confirmation names no build: the lowest supported one stands for it
            let release = if source == "user" { "ext_min_1.5.4" } else { crate::catalog::release(Some(&release)) };
            Proof { address, bms_serial, release, source: crate::catalog::known(Some(&source), &["flash", "user"]), at }
        })
        .collect())
}

/// A hard stop the pack's own behaviour showed (positive only), bound to the board then current.
#[derive(Clone, Debug, PartialEq)]
pub struct HardStop {
    pub address: u8,
    pub board: Option<i64>,
    pub bms_serial: Option<String>,
    pub at: i64,
}

pub fn hard_stops(c: &Connection, inst: &str) -> Res<Vec<HardStop>> {
    let mut st = c.prepare_cached(Q_HARD_STOP).or_fail()?;
    let rows = st.query_map([inst], |r| Ok(HardStop { address: r.get(0)?, board: r.get(1)?, bms_serial: r.get(2)?, at: r.get(3)? })).or_fail()?.collect::<rusqlite::Result<_>>().or_fail()?;
    Ok(rows)
}

/// The slave count a halted master must report again, only for the master board now current (`expected_slaves`).
pub fn expected_slaves(c: &Connection, inst: &str, master_board: Option<i64>) -> Res<Option<u8>> {
    let row: Option<(Option<i64>, u8)> = c.query_row(Q_EXPECTED, [inst], |r| Ok((r.get(0)?, r.get(1)?))).optional().or_fail()?;
    Ok(row.filter(|(b, _)| *b == master_board).map(|(_, n)| n))
}

/// What a board was seen running (`firmware_seen`), its two halves as stored; the build ID is kept here and leaves only
/// through a listed tuple.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Seen {
    pub address: u8,
    pub board: i64,
    pub oem: Option<(u8, u8)>,
    pub oem_at: Option<i64>,
    pub oem_source: &'static str,
    pub can_code: Option<u8>,
    pub can_at: Option<i64>,
    /// "proven" | "negative"; None: no EXT half
    pub ext_state: Option<&'static str>,
    pub ext: Option<ExtNumbers>,
    pub ext_at: Option<i64>,
    pub ext_source: &'static str,
    /// when the board's image may have changed last (a flash or recovery began): nothing read before counts
    pub image_at: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct ExtNumbers {
    pub format: u8,
    pub base: [Option<u8>; 3],
    pub patch: [u8; 2],
    pub patch_rev: Option<u8>,
    pub build_id: Option<String>,
    pub image_flags: Option<u8>,
    pub read_caps: Option<u16>,
}

pub const SEEN_SOURCES: &[&str] = &["scan", "flash", "pack_probe", "master_profile", "setting"];

pub fn firmware_seen(c: &Connection, inst: &str) -> Res<Vec<Seen>> {
    let mut st = c.prepare_cached(Q_FIRMWARE_SEEN).or_fail()?;
    let rows: Vec<Seen> = st
        .query_map(params![inst, MAX_FIRMWARE_ROWS as i64 + 1], |r| {
            let u8_ = |i: usize| r.get::<_, Option<i64>>(i).map(|v| v.and_then(|v| u8::try_from(v).ok()));
            let txt = |i: usize| r.get::<_, Option<String>>(i);
            let oem = u8_(2)?.zip(u8_(3)?);
            let state = txt(8)?.and_then(|s| ["proven", "negative"].into_iter().find(|k| *k == s));
            let ext = match (state, u8_(9)?, u8_(10)?, u8_(11)?, u8_(13)?, u8_(14)?) {
                (Some(_), Some(format), Some(a), Some(b), Some(pa), Some(pb)) => Some(ExtNumbers {
                    format,
                    base: [Some(a), Some(b), u8_(12)?],
                    patch: [pa, pb],
                    patch_rev: u8_(15)?,
                    build_id: txt(16)?.filter(|b| b.len() == 16 && b.bytes().all(|c| c.is_ascii_hexdigit())),
                    image_flags: u8_(17)?,
                    read_caps: r.get::<_, Option<i64>>(18)?.and_then(|v| u16::try_from(v).ok()),
                }),
                _ => None,
            };
            Ok(Seen {
                address: r.get(0)?,
                board: r.get(1)?,
                oem,
                oem_at: r.get(4)?,
                oem_source: crate::catalog::known(txt(5)?.as_deref(), SEEN_SOURCES),
                can_code: u8_(6)?.filter(|c| (1..=6).contains(c)),
                can_at: r.get(7)?,
                ext_state: state,
                ext,
                ext_at: r.get(19)?,
                ext_source: crate::catalog::known(txt(20)?.as_deref(), SEEN_SOURCES),
                image_at: r.get(21)?,
            })
        })
        .or_fail()?
        .collect::<rusqlite::Result<_>>()
        .or_fail()?;
    if rows.len() > MAX_FIRMWARE_ROWS {
        return Err(crate::error::Fail::new(crate::error::Code::RangeTooLarge, 140));
    }
    Ok(rows)
}

/// The patch a stored read was taken under (`profile::PackPatch` as JSON), parsed strictly; None: none recorded, or not
/// in the writer's shape.
#[derive(Clone, Debug, PartialEq)]
pub struct ReadUnder {
    /// "master" | "live" | "flash" | "user"
    pub source: &'static str,
    /// "master" | "pack"
    pub role: &'static str,
    pub release: &'static str,
    pub patch_version: [u8; 2],
    pub image_flags: Option<u8>,
    pub read_caps: Option<u16>,
    pub at: Option<i64>,
}

pub fn snapshot_patch(c: &Connection, inst: &str, id: i64) -> Res<Option<ReadUnder>> {
    let row: Option<(Option<bool>, Option<String>)> = c.query_row(Q_SNAPSHOT_PATCH, params![id, inst, MAX_PATCH], |r| Ok((r.get(0)?, r.get(1)?))).optional().or_fail()?;
    let Some((Some(true), Some(text))) = row else { return Ok(None) };
    Ok(read_under(&text))
}

pub fn read_under(text: &str) -> Option<ReadUnder> {
    let v: serde_json::Value = serde_json::from_str(text).ok()?;
    let pick = |k: &str, list: &[&'static str]| v.get(k)?.as_str().and_then(|x| list.iter().find(|l| **l == x).copied());
    let source = pick("source", &["master", "live", "flash", "user"])?;
    let role = pick("role", &["master", "pack"])?;
    let caps = v.get("caps")?;
    let version = caps.get("version")?.as_array().filter(|a| a.len() == 2)?;
    let n = |x: &serde_json::Value| x.as_u64().and_then(|n| u8::try_from(n).ok());
    let release = v.get("release").and_then(|r| r.as_str());
    Some(ReadUnder {
        source,
        role,
        release: if source == "user" { "ext_min_1.5.4" } else { crate::catalog::release(release) },
        patch_version: [n(&version[0])?, n(&version[1])?],
        image_flags: caps.get("flags").and_then(n),
        read_caps: caps.get("read_caps").and_then(|x| x.as_u64()).and_then(|x| u16::try_from(x).ok()),
        at: v.get("at").and_then(|x| x.as_i64()),
    })
}

/// The newest log of each place of an installation (any result, also one without an outcome).
const Q_LATEST_LOGS: &str = "SELECT id, address, at, kind, release, result FROM (
    SELECT id, address, at, kind, release, result, ROW_NUMBER() OVER (PARTITION BY address ORDER BY at DESC, id DESC) AS newest FROM logs
    WHERE installation = ?1 AND address BETWEEN 0 AND 15) WHERE newest = 1 ORDER BY address LIMIT 16";
/// The outcome of exactly this log: the same row, installation, place and time; its arrays bounded.
pub const MAX_OUTCOME_ARRAY: i64 = 4096;
const Q_OUTCOME: &str = "SELECT o.attempt, o.run, o.run_stop, o.erase_sent, o.transfer_ok, o.stage, o.pending, o.identity, o.board, o.verdict,
    CASE WHEN length(CAST(o.params AS BLOB)) <= ?5 THEN o.params END, CASE WHEN length(CAST(o.switches AS BLOB)) <= ?5 THEN o.switches END,
    o.charge, o.soc_delta, o.full_delta, o.cycles_delta, o.proof, o.recheck_at, o.recheck_verdict, o.recheck_identity,
    CASE WHEN length(CAST(o.recheck_params AS BLOB)) <= ?5 THEN o.recheck_params END, CASE WHEN length(CAST(o.recheck_switches AS BLOB)) <= ?5 THEN o.recheck_switches END,
    o.recheck_charge, o.recheck_verdict_at, o.recheck_identity_at
  FROM flash_outcome o JOIN logs l ON l.id = o.log AND l.installation = o.installation AND l.address = o.address AND l.at = o.log_at
  WHERE o.log = ?1 AND o.installation = ?2 AND o.address = ?3 AND o.log_at = ?4";

pub fn latest_logs(c: &Connection, inst: &str) -> Res<Vec<Log>> {
    let mut st = c.prepare_cached(Q_LATEST_LOGS).or_fail()?;
    let rows = st.query_map([inst], log_row).or_fail()?.collect::<rusqlite::Result<_>>().or_fail()?;
    Ok(rows)
}

/// What a post-flash comparison found, as kept: typed words from their lists (`unknown` otherwise), arrays only of
/// the writer's shape (else None).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct OutcomeCheck {
    pub identity: Option<&'static str>,
    pub verdict: Option<&'static str>,
    pub params: Option<Vec<u8>>,
    pub switches: Option<Vec<(u8, u8, u8)>>,
    pub charge: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Outcome {
    pub attempt: i64,
    pub run: Option<i64>,
    pub run_stop: Option<&'static str>,
    pub erase_sent: bool,
    pub transfer_ok: bool,
    pub stage: Option<&'static str>,
    pub pending: bool,
    pub identity: &'static str,
    pub board: &'static str,
    pub check: OutcomeCheck,
    pub soc_delta: Option<i64>,
    pub full_delta: Option<i64>,
    pub cycles_delta: Option<i64>,
    pub proof: &'static str,
    /// the last re-read of this attempt, whatever it showed
    pub recheck_at: Option<i64>,
    pub recheck: OutcomeCheck,
    /// when the kept comparison and the kept identity check of the re-reads were read (each its own)
    pub recheck_verdict_at: Option<i64>,
    pub recheck_identity_at: Option<i64>,
}

pub const OUTCOME_IDENTITIES: &[&str] = &["match", "mismatch", "unchecked"];
pub const OUTCOME_BOARDS: &[&str] = &["same", "changed", "unchecked"];
pub const OUTCOME_VERDICTS: &[&str] = &["same", "differs", "incomplete"];
pub const OUTCOME_STAGES: &[&str] = &["preflight", "bootloader", "erase", "block", "finalize", "app_restart", "post_check"];
pub const OUTCOME_STOPS: &[&str] = &["unclean", "failed", "pending", "mismatch"];
pub const OUTCOME_PROOFS: &[&str] = &["none", "stored", "failed", "absent"];

/// Changed parameter indices: an array of at most 87 indices below 87, else None.
fn indices(t: Option<String>) -> Option<Vec<u8>> {
    let v: Vec<serde_json::Value> = serde_json::from_str(&t?).ok()?;
    if v.len() > 87 {
        return None;
    }
    v.iter().map(|x| x.as_u64().filter(|i| *i < 87).map(|i| i as u8)).collect()
}

/// Changed switch bytes: at most 8 `{group 0..7, before, after}`, else None.
fn switch_bytes(t: Option<String>) -> Option<Vec<(u8, u8, u8)>> {
    let v: Vec<serde_json::Value> = serde_json::from_str(&t?).ok()?;
    if v.len() > 8 {
        return None;
    }
    let byte = |x: &serde_json::Value| x.as_u64().and_then(|b| u8::try_from(b).ok());
    v.iter().map(|x| Some((byte(&x["group"]).filter(|g| *g < 8)?, byte(&x["before"])?, byte(&x["after"])?))).collect()
}

/// The outcome of this very log (row, installation, place, time), parsed strictly; None: none kept for it.
pub fn outcome(c: &Connection, inst: &str, log: &Log) -> Res<Option<Outcome>> {
    let Some(address) = log.address else { return Ok(None) };
    let word = |w: Option<String>, list: &[&'static str]| crate::catalog::known(w.as_deref(), list);
    let opt_word = |w: Option<String>, list: &[&'static str]| w.map(|w| crate::catalog::known(Some(&w), list));
    c.query_row(Q_OUTCOME, params![log.id, inst, address, log.at, MAX_OUTCOME_ARRAY], |r| {
        Ok(Outcome {
            attempt: r.get(0)?,
            run: r.get(1)?,
            run_stop: opt_word(r.get(2)?, OUTCOME_STOPS),
            erase_sent: r.get(3)?,
            transfer_ok: r.get(4)?,
            stage: opt_word(r.get(5)?, OUTCOME_STAGES),
            pending: r.get(6)?,
            identity: word(r.get(7)?, OUTCOME_IDENTITIES),
            board: word(r.get(8)?, OUTCOME_BOARDS),
            check: OutcomeCheck { identity: None, verdict: opt_word(r.get(9)?, OUTCOME_VERDICTS), params: indices(r.get(10)?), switches: switch_bytes(r.get(11)?), charge: r.get(12)? },
            soc_delta: r.get(13)?,
            full_delta: r.get(14)?,
            cycles_delta: r.get(15)?,
            proof: word(r.get(16)?, OUTCOME_PROOFS),
            recheck_at: r.get(17)?,
            recheck: OutcomeCheck {
                verdict: opt_word(r.get(18)?, OUTCOME_VERDICTS),
                identity: opt_word(r.get(19)?, OUTCOME_IDENTITIES),
                params: indices(r.get(20)?),
                switches: switch_bytes(r.get(21)?),
                charge: r.get(22)?,
            },
            recheck_verdict_at: r.get(23)?,
            recheck_identity_at: r.get(24)?,
        })
    })
    .optional()
    .or_fail()
}

/// An open bootloader record of this installation (installation-bound flashes only).
#[derive(Clone, Debug, PartialEq)]
pub struct Pending {
    pub pack: u8,
    pub release: &'static str,
    pub since: i64,
    /// the String 2 it was written for (None: none read then)
    pub bms_serial: Option<String>,
}

/// The installation's open pending records that apply: without a String 2, or with one that is a board (or an alias)
/// of this installation at that address; a contradiction hides the record.
pub fn pending(c: &Connection, inst: &str) -> Res<Vec<Pending>> {
    let mut st = c.prepare_cached(Q_PENDING).or_fail()?;
    let rows = st
        .query_map([inst], |r| Ok(Pending { pack: r.get(0)?, release: crate::catalog::release(Some(&r.get::<_, String>(1)?)), since: r.get(2)?, bms_serial: r.get(3)? }))
        .or_fail()?
        .collect::<rusqlite::Result<Vec<_>>>()
        .or_fail()?;
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture;
    use std::collections::BTreeSet;

    /// The only tables and columns any query may name. Everything else (names, endpoints, links, control, legacy,
    /// master serial, MQTT, file names) must never appear; JSON settings only for their strict parsers.
    const ALLOWED: &[(&str, &[&str])] = &[
        ("installations", &["id", "created", "archived", "last_connect"]),
        ("boards", &["id", "installation", "address", "bms_serial", "battery_serial", "first_seen", "last_seen", "gone", "current_at", "serial_canonical", "occupied_since"]),
        // compared inside SQL only (`Q_MASTER_SERIAL`): the serial itself is never selected
        ("master_serial", &["installation", "serial", "at"]),
        ("serial_alias", &["serial", "board", "id"]),
        ("place", &["installation", "address", "cell_type"]),
        ("layout", &["installation", "groups", "pairs"]),
        ("devices", &["installation", "data"]),
        ("diagnosis", &["installation", "data"]),
        ("notifications", &["installation", "data"]),
        ("packs", &["installation", "data"]),
        ("wiring", &["installation", "data"]),
        ("param_snapshots", &["id", "installation", "address", "bms_serial", "at", "kind", "block"]),
        ("bms_records", &["id", "installation", "address", "record", "read_at", "bms_serial"]),
        ("logs", &["id", "installation", "address", "at", "kind", "release", "result"]),
        ("master_read", &["installation", "data", "marker_on", "at"]),
        ("patch_proof", &["installation", "address", "bms_serial", "release", "source", "at"]),
        ("hard_stop_seen", &["installation", "address", "board", "bms_serial", "observed", "at"]),
        ("maint_expected", &["installation", "master_board", "slaves", "at"]),
        ("param_snapshots", &["patch"]),
        ("bootloader_pending", &["installation", "pack", "release", "since", "cleared", "how", "bms_serial"]),
        (
            "flash_outcome",
            &["log", "installation", "address", "log_at", "attempt", "run", "run_stop", "erase_sent", "transfer_ok", "stage", "pending", "identity", "board", "verdict", "params",
              "switches", "charge", "soc_delta", "full_delta", "cycles_delta", "proof", "recheck_at", "recheck_verdict", "recheck_identity", "recheck_params", "recheck_switches",
              "recheck_charge", "recheck_verdict_at", "recheck_identity_at"],
        ),
        (
            "firmware_seen",
            &["installation", "address", "board", "oem_major", "oem_minor", "oem_at", "oem_source", "can_code", "can_at", "ext_state", "ext_format", "base_major", "base_minor",
              "base_rev", "patch_major", "patch_minor", "patch_rev", "build_id", "image_flags", "read_caps", "ext_at", "ext_source", "image_at"],
        ),
    ];

    fn tokens(sql: &str) -> Vec<String> {
        sql.split(|c: char| !(c.is_alphanumeric() || c == '_')).filter(|t| !t.is_empty()).map(|t| t.to_lowercase()).collect()
    }

    #[test]
    fn no_query_names_a_prohibited_table_or_column() {
        let db = fixture::maintenance(&fixture::temp_dir("store-cols").join("maintenance.sqlite"));
        let tables: Vec<String> = db.prepare("SELECT name FROM sqlite_master WHERE type = 'table'").unwrap().query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect();
        let mut columns = BTreeSet::new();
        for t in &tables {
            let cols: Vec<String> = db.prepare(&format!("SELECT name FROM pragma_table_info('{t}')")).unwrap().query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect();
            columns.extend(cols);
        }
        let allowed_tables: BTreeSet<&str> = ALLOWED.iter().map(|a| a.0).collect();
        let allowed_cols: BTreeSet<&str> = ALLOWED.iter().flat_map(|a| a.1.iter().copied()).collect();
        for q in QUERIES {
            for t in tokens(q) {
                if tables.contains(&t) {
                    assert!(allowed_tables.contains(t.as_str()), "table {t} in {q}");
                } else if columns.contains(&t) {
                    assert!(allowed_cols.contains(t.as_str()), "column {t} in {q}");
                }
            }
            // every query works on the real layout
            db.prepare(q).unwrap();
        }
        // a pending record's endpoint and the installation's links are never read, by any query
        for q in QUERIES {
            assert!(!tokens(q).contains(&"installation_links".to_string()), "{q}");
        }
        for never in ["name", "control", "legacy", "file", "endpoint"] {
            assert!(QUERIES.iter().all(|q| !tokens(q).contains(&never.to_string())), "{never}");
        }
    }

    fn store(name: &str) -> Connection {
        let db = fixture::maintenance(&fixture::temp_dir(name).join("maintenance.sqlite"));
        db.execute_batch(
            "
             INSERT INTO installations(id, name, created, archived, legacy) VALUES('i-b', 'gw.example:4196', 20, 0, 'gw.example:4196'), ('i-a', 'Private name', 10, 1, NULL);
             INSERT INTO boards(id, installation, address, bms_serial, first_seen, last_seen, current_at, gone) VALUES
               (1, 'i-a', 0, 'OLDSERIAL01', 1, 2, 1, NULL), (2, 'i-a', 0, 'NEWSERIAL02', 3, 4, 3, NULL), (3, 'i-a', 1, 'GONE', 1, 1, 1, 5);
             INSERT INTO serial_alias(board, serial, at) VALUES(2, 'ALIAS02', 3);
             INSERT INTO layout(installation, groups, pairs) VALUES('i-a', '[{\"name\":\"Secret tower\",\"packs\":[0,1]},{\"name\":5,\"packs\":[2]}]', '[{\"plus\":0,\"minus\":1},{\"plus\":\"x\"}]');",
        )
        .unwrap();
        db
    }

    #[test]
    fn installations_are_numbered_by_creation_and_carry_no_name() {
        let db = store("store-inst");
        let all = installations(&db).unwrap();
        assert_eq!(all, vec![Inst { id: "i-a".into(), created: 10, archived: true, n: 1 }, Inst { id: "i-b".into(), created: 20, archived: false, n: 2 }]);
    }

    #[test]
    fn the_current_board_and_the_block_owner() {
        let db = store("store-boards");
        let b = boards(&db, "i-a").unwrap();
        let current: Vec<(u8, &str)> = b.iter().filter(|b| b.current).map(|b| (b.address, b.bms_serial.as_str())).collect();
        assert_eq!(current, vec![(0, "NEWSERIAL02")], "the newest current board; a gone board is not current");
        let cur = b.iter().find(|b| b.current);
        assert_eq!(board_of(&db, "i-a", Some("ALIAS02"), cur).unwrap(), "current");
        assert_eq!(board_of(&db, "i-a", Some("OLDSERIAL01"), cur).unwrap(), "previous");
        assert_eq!(board_of(&db, "i-a", None, cur).unwrap(), "unclear");
        assert!(boards(&db, "i-b").unwrap().is_empty(), "bound to the installation");
    }

    #[test]
    fn current_board_includes_aliases_beyond_32() {
        let db = store("store-long-alias");
        for i in 2..=33 {
            db.execute("INSERT INTO serial_alias(board, serial, at) VALUES(2, ?1, ?2)", params![format!("alias{i}"), i]).unwrap();
        }
        let boards = boards(&db, "i-a").unwrap();
        let cur = boards.iter().find(|b| b.current);
        for s in ["alias32", "alias33"] {
            assert_eq!(board_of(&db, "i-a", Some(s), cur).unwrap(), "current");
            assert_eq!(board_of(&db, "i-b", Some(s), cur).unwrap(), "previous");
        }
    }

    #[test]
    fn groups_lose_their_names_and_bad_entries_are_skipped() {
        let (groups, pairs) = layout(&store("store-layout"), "i-a").unwrap();
        assert_eq!(groups, vec![vec![0, 1]]);
        assert_eq!(pairs.iter().map(|p| (p.plus, p.minus)).collect::<Vec<_>>(), vec![(0, 1)]);
        assert_eq!(layout(&store("store-layout2"), "i-b").unwrap().0, Vec::<Vec<u8>>::new());
    }

    /// Stored JSON beyond its bound is refused (or left out) before it is copied or decoded.
    #[test]
    fn oversized_stored_json_is_bounded_in_sql() {
        let db = store("store-oversized");
        let big = |n: i64| format!("replace(hex(zeroblob({n})), '00', 'x')");
        db.execute_batch(&format!(
            "INSERT INTO devices(installation, data) VALUES('i-a', '[' || {} || ']');
             INSERT INTO place(installation, address, cell_type) VALUES('i-a', 0, '{{\"cell\":\"' || {} || '\",\"parallel\":1}}'), ('i-a', 1, '{{\"cell\":\"m\",\"parallel\":1}}');
             UPDATE layout SET groups = '[' || {} || ']' WHERE installation = 'i-a';",
            big(MAX_DEVICES), big(MAX_CELL_TYPE), big(2 * crate::mcp::out::MAX_BYTES as i64)
        ))
        .unwrap();
        assert_eq!(devices(&db, "i-a").unwrap_err().code, crate::error::Code::RangeTooLarge);
        assert_eq!(devices(&db, "i-b").unwrap(), serde_json::Value::Null);
        assert_eq!(cell_types(&db, "i-a").unwrap(), vec![(1, "m".to_string())], "the oversized assignment is left out");
        assert_eq!(layout(&db, "i-a").unwrap_err().code, crate::error::Code::RangeTooLarge);
        // malformed but small: lenient, as before
        db.execute("UPDATE devices SET data = '{' WHERE installation = 'i-a'", []).unwrap();
        assert_eq!(devices(&db, "i-a").unwrap(), serde_json::Value::Null);
    }

    #[test]
    fn a_pending_record_is_shown_only_to_its_owner_and_only_while_it_applies() {
        let db = store("store-pending");
        db.execute_batch(
            "INSERT INTO boards(id, installation, address, bms_serial, first_seen, last_seen, current_at) VALUES (10, 'i-b', 3, 'SYN-B3', 1, 2, 1);
             INSERT INTO serial_alias(board, serial, at) VALUES (10, 'ALIAS-B3', 2);
             INSERT INTO bootloader_pending(endpoint, pack, release, since, cleared, how, bms_serial, installation) VALUES
               ('tcp:gw.example:4196', 3, '16.06.13', 5, NULL, NULL, 'SYN-B3', 'i-b'),
               ('tcp:gw.example:4196', 4, 'Private release', 6, NULL, NULL, NULL, 'i-b'),
               ('tcp:gw.example:4196', 5, '16.06.13', 7, NULL, NULL, 'SYN-OTHER', 'i-b'),
               ('tcp:gw.example:4196', 6, '16.06.13', 8, 9, 'flashed', NULL, 'i-b'),
               ('tcp:gw.example:4196', 7, '16.06.13', 8, NULL, NULL, 'ALIAS-B3', 'i-b'),
               ('tcp:gw.example:4196', 3, '16.06.13', 5, NULL, NULL, 'SYN-B3', 'i-a'),
               ('tcp:gw.example:4196', 8, '16.06.13', 5, NULL, NULL, NULL, NULL);",
        )
        .unwrap();
        let b = pending(&db, "i-b").unwrap();
        // the board's own record, one without a serial (its release unknown to the catalog), never a contradicting
        // serial, never a cleared one, an alias only at its own address
        assert_eq!(b.iter().map(|p| (p.pack, p.release)).collect::<Vec<_>>(), vec![(3, "16.06.13"), (4, "unknown")]);
        // A's record on the shared gateway: its serial is no board of A there, so even A does not see it; never B
        assert!(pending(&db, "i-a").unwrap().is_empty());
        // a bench or legacy record (no owner) belongs to nobody
        assert!(pending(&db, "i-c").unwrap().is_empty());
    }

    /// Bounds count bytes: a value with an early NUL or many multibyte characters is as long as its bytes.
    #[test]
    fn bounds_count_bytes_not_characters() {
        let db = store("store-bytes");
        // `{}` then a NUL and a long tail: `length()` of the text says 2
        db.execute("INSERT INTO master_read(installation, data, marker_on, at) VALUES ('i-a', '{}' || char(0) || ?1, 0, 5)", [format!("{{\"kind\":\"patched\"{}", " ".repeat(MAX_MASTER_READ as usize))]).unwrap();
        assert_eq!(db.query_row("SELECT length(data) FROM master_read", [], |r| r.get::<_, i64>(0)).unwrap(), 2);
        assert_eq!(master_read(&db, "i-a").unwrap().unwrap().kind, "unknown", "not decoded");
        // 4 KiB of characters, 12 KiB of bytes
        let wide = format!("{{\"cell\":\"{}\",\"parallel\":1}}", "€".repeat(MAX_CELL_TYPE as usize / 2));
        db.execute("INSERT INTO place(installation, address, cell_type) VALUES ('i-a', 5, ?1)", [wide]).unwrap();
        assert!(cell_types(&db, "i-a").unwrap().is_empty());
        db.execute("INSERT INTO devices(installation, data) VALUES ('i-a', '[]' || char(0) || ?1)", [" ".repeat(MAX_DEVICES as usize)]).unwrap();
        assert_eq!(devices(&db, "i-a").unwrap_err().code, crate::error::Code::RangeTooLarge);
    }

    /// Eligibility comes before the limit: many older contradicting records never hide a later valid one, and the
    /// newest applicable open record of an address is the one shown.
    #[test]
    fn the_newest_applicable_pending_record_of_an_address() {
        let db = store("store-pending-newest");
        db.execute("INSERT INTO boards(id, installation, address, bms_serial, first_seen, last_seen, current_at) VALUES (10, 'i-b', 3, 'SYN-B3', 1, 2, 1)", []).unwrap();
        for i in 0..80 {
            db.execute("INSERT INTO bootloader_pending(endpoint, pack, release, since, bms_serial, installation) VALUES ('x', 1, '16.06.13', ?1, 'SYN-OTHER', 'i-b')", [i]).unwrap();
        }
        db.execute_batch(
            "INSERT INTO bootloader_pending(endpoint, pack, release, since, bms_serial, installation) VALUES ('x', 3, '16.06.12', 100, 'SYN-B3', 'i-b'), ('x', 3, '16.06.13', 200, NULL, 'i-b');",
        )
        .unwrap();
        let p = pending(&db, "i-b").unwrap();
        assert_eq!(p.iter().map(|p| (p.pack, p.release, p.since)).collect::<Vec<_>>(), vec![(3, "16.06.13", 200)]);
    }

    #[test]
    fn the_master_read_is_parsed_strictly_and_bounded() {
        let db = store("store-master");
        let data = serde_json::json!({ "kind": "patched", "version": "Private name 1.6.8", "patch": "1.6.8", "base": "16.06.13", "build_id": "dfec541bb319d039",
            "listed": "Private listed", "marker": "on", "marker_word": "00000000", "slaves": 3, "polling": "unverified", "extra": "Private note" });
        db.execute("INSERT INTO master_read(installation, data, marker_on, at) VALUES ('i-a', ?1, 1, 5)", [data.to_string()]).unwrap();
        let m = master_read(&db, "i-a").unwrap().unwrap();
        assert_eq!((m.kind, m.release, m.marker, m.slaves, m.polling, m.marker_retained), ("patched", Some("EMU1101-EXT Full 1.6.8"), Some("on"), Some(3), Some("unverified"), true));
        assert_eq!((m.patch.clone(), m.base), (Some(vec![1, 6, 8]), Some([Some(16), Some(6), Some(13)])));
        assert!(!format!("{m:?}").contains("Private"));
        // the same ID with another patch is not listed; an unknown revision and foreign words drop out
        let odd = serde_json::json!({ "kind": "Private kind", "patch": "1.6.9", "base": "16.06.?", "build_id": "dfec541bb319d039", "marker": "weird", "slaves": 999 });
        db.execute("UPDATE master_read SET data = ?1, marker_on = 0 WHERE installation = 'i-a'", [odd.to_string()]).unwrap();
        let m = master_read(&db, "i-a").unwrap().unwrap();
        assert_eq!((m.kind, m.release, m.base, m.marker, m.slaves, m.marker_retained), ("unknown", None, Some([Some(16), Some(6), None]), None, None, false));
        // malformed and oversized: nothing of it, the row's time and retained marker only
        for bad in ["{".to_string(), format!("{{\"kind\":\"patched\",\"x\":\"{}\"}}", "x".repeat(MAX_MASTER_READ as usize))] {
            db.execute("UPDATE master_read SET data = ?1 WHERE installation = 'i-a'", [bad]).unwrap();
            assert_eq!(master_read(&db, "i-a").unwrap().unwrap(), MasterRead { kind: "unknown", at: 5, ..Default::default() });
        }
        assert!(master_read(&db, "i-b").unwrap().is_none());
    }

    #[test]
    fn the_patch_of_a_snapshot_is_parsed_strictly_and_bounded() {
        let db = store("store-patch");
        let ok = serde_json::json!({ "source": "live", "role": "pack", "release": "EMU1101-EXT Light 1.5.7", "caps": { "version": [1, 5], "flags": 58, "read_caps": 47 }, "at": 3 });
        let old = serde_json::json!({ "source": "user", "role": "pack", "release": "Private release", "caps": { "version": [1, 5] } });
        db.execute_batch(&format!(
            "INSERT INTO param_snapshots(id, installation, address, at, kind, block, patch) VALUES (1, 'i-a', 0, 1, 'read', x'00', '{ok}'), (2, 'i-a', 0, 2, 'read', x'00', '{old}'),
               (3, 'i-a', 0, 3, 'read', x'00', NULL), (4, 'i-a', 0, 4, 'read', x'00', '{{\"source\":\"live\",\"x\":\"' || replace(hex(zeroblob({})), '00', 'x') || '\"}}'),
               (5, 'i-a', 0, 5, 'read', x'00', '{{\"source\":\"other\",\"role\":\"pack\",\"caps\":{{\"version\":[1,5]}}}}');",
            MAX_PATCH
        ))
        .unwrap();
        let r = snapshot_patch(&db, "i-a", 1).unwrap().unwrap();
        assert_eq!((r.source, r.release, r.patch_version, r.image_flags, r.read_caps, r.at), ("live", "EMU1101-EXT Light 1.5.7", [1, 5], Some(58), Some(47), Some(3)));
        let r = snapshot_patch(&db, "i-a", 2).unwrap().unwrap();
        assert_eq!((r.release, r.image_flags), ("ext_min_1.5.4", None), "an old proof without flags; a user's proof names no build");
        for id in [3, 4, 5] {
            assert!(snapshot_patch(&db, "i-a", id).unwrap().is_none(), "{id}");
        }
        assert!(snapshot_patch(&db, "i-b", 1).unwrap().is_none(), "bound to the installation");
    }

    #[test]
    fn firmware_seen_rows_keep_the_numbers_and_drop_foreign_words() {
        let db = store("store-seen");
        db.execute_batch(
            "INSERT INTO firmware_seen(installation, address, board, oem_major, oem_minor, oem_at, oem_source, can_code, can_at, ext_state, ext_format, base_major, base_minor,
               base_rev, patch_major, patch_minor, patch_rev, build_id, image_flags, read_caps, ext_at, ext_source) VALUES
               ('i-a', 0, 2, 16, 6, 10, 'scan', 3, 10, 'proven', 5, 16, 6, 13, 1, 6, 8, 'dfec541bb319d039', 254, 127, 11, 'pack_probe'),
               ('i-a', 1, 3, NULL, NULL, NULL, NULL, 9, 4, 'Private state', 5, 16, 6, 13, 1, 6, 8, 'Private patch', 254, 127, 11, 'Private source');",
        )
        .unwrap();
        let s = firmware_seen(&db, "i-a").unwrap();
        assert_eq!((s[0].oem, s[0].can_code, s[0].ext_state, s[0].ext.as_ref().map(|e| e.patch_rev)), (Some((16, 6)), Some(3), Some("proven"), Some(Some(8))));
        assert_eq!((s[1].oem, s[1].can_code, s[1].ext_state, s[1].ext.is_none(), s[1].ext_source), (None, None, None, true, "unknown"));
        assert!(firmware_seen(&db, "i-b").unwrap().is_empty());
    }

    #[test]
    fn a_direct_id_of_another_installation_is_not_found() {
        let db = store("store-direct");
        db.execute("INSERT INTO param_snapshots(id, installation, address, at, kind, block) VALUES(7, 'i-a', 0, 1, 'read', x'00')", []).unwrap();
        assert!(snapshot(&db, "i-a", 7).unwrap().is_some());
        assert!(snapshot(&db, "i-b", 7).unwrap().is_none());
    }

    #[test]
    fn a_cell_type_is_the_apps_assignment() {
        assert_eq!(cell_of("{\"cell\":\"model-a\",\"parallel\":2}"), Some("model-a".into()));
        assert_eq!(cell_of("model-a"), None);
        assert_eq!(cell_of("{\"cell\":\"model-a\",\"parallel\":0}"), None);
    }

    /// The query form of the rule gives what the app's rule gives on the full history, also when the refusal lies
    /// more than 5 000 blocks back.
    #[test]
    fn the_rule_by_query_equals_the_rule_on_the_whole_history() {
        let path = fixture::temp_dir("store-rule").join("maintenance.sqlite");
        let db = fixture::maintenance(&path);
        let block = |s: u8| {
            let mut b = vec![0u8; 170];
            b[151] = s;
            b
        };
        let add = |at: i64, kind: &str, serial: &str, sw: u8| {
            db.execute("INSERT INTO param_snapshots(installation, address, bms_serial, at, kind, block) VALUES('i', 0, ?1, ?2, ?3, ?4)", params![serial, at, kind, block(sw)]).unwrap();
        };
        add(1, "read", "S", 0);
        add(2, "refused", "S", 1);
        let tx = db.unchecked_transaction().unwrap();
        for i in 0..5001 {
            tx.execute("INSERT INTO param_snapshots(installation, address, bms_serial, at, kind, block) VALUES('i', 0, 'S', ?1, 'read', ?2)", params![3 + i, block(1)]).unwrap();
        }
        // another board's newer blocks at the same place do not hide this board's
        tx.execute("INSERT INTO param_snapshots(installation, address, bms_serial, at, kind, block) VALUES('i', 0, 'OTHER', 999999, 'read', ?1)", params![block(0)]).unwrap();
        tx.commit().unwrap();
        let newest: Snap = db.query_row("SELECT id, address, bms_serial, at, kind, block FROM param_snapshots WHERE bms_serial = 'S' ORDER BY at DESC LIMIT 1", [], snap_row).unwrap();
        let all: Vec<Snap> = db.prepare("SELECT id, address, bms_serial, at, kind, block FROM param_snapshots ORDER BY at DESC, id DESC").unwrap().query_map([], snap_row).unwrap().map(Result::unwrap).collect();
        let i = all.iter().position(|x| x.id == newest.id).unwrap();
        assert!(switches_unconfirmed(&all[i], &all[i + 1..]), "the full-history rule");
        assert!(unconfirmed(&db, "i", &newest).unwrap(), "the query rule agrees beyond 5 000 rows");
        let board = Board { id: 1, address: 0, bms_serial: "S".into(), battery_serial: None, first_seen: 0, last_seen: 0, gone: false, current: true, current_at: None, canonical: None, aliases: 0, occupied_since: None };
        let shown = latest_per_place(&db, "i", &[board]).unwrap();
        assert_eq!((shown[0].0.id, shown[0].1), (newest.id, true), "the current board's newest, not the other board's");
    }

    #[test]
    fn unconfirmed_switches_follow_the_apps_rule() {
        let block = |s: u8| {
            let mut b = vec![0u8; 170];
            b[151] = s;
            b
        };
        let snap = |id: i64, kind: &str, s: u8| Snap { id, address: 0, bms_serial: Some("S".into()), at: id, kind: kind.into(), block: block(s) };
        // read 1 (stored 0) -> refused write of 1 -> read shows 1: may be RAM only
        let older = [snap(3, "refused", 1), snap(2, "read", 0)];
        assert!(switches_unconfirmed(&snap(4, "read", 1), &older));
        // a write in between settles it
        assert!(!switches_unconfirmed(&snap(4, "read", 1), &[snap(3, "written", 1), snap(2, "refused", 1)]));
        // the read shows the stored state again
        assert!(!switches_unconfirmed(&snap(4, "read", 0), &older));
    }
}
