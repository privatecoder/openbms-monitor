//! Narrow read queries on `maintenance.sqlite`. Nothing of the app's `Store` is reused, and every query selects only
//! allowed columns, so names, endpoints, links, `control`, `legacy`, the master serial, MQTT, wiring, diagnosis,
//! notifications and file names can never be fetched by accident (`QUERIES` is checked against a column allow list).
//! Every query binds the installation as a parameter, also for direct ids.

use crate::error::{OrFail, Res};
use crate::query::health::Pair;
use rusqlite::{params, Connection, OptionalExtension};

/// Every SQL text of this module, for the column allow-list test.
pub const QUERIES: &[&str] = &[Q_INSTALLATIONS, Q_BOARDS, Q_ALIAS, Q_CELL_TYPES, Q_LAYOUT, Q_DEVICES, Q_SNAPSHOTS, Q_SNAPSHOT, Q_SNAPSHOT_PLACE, Q_SNAPSHOT_PLACES, Q_SHOWN_OF, Q_SHOWN_ANY, Q_DECISIVE, Q_STORED_READ, Q_ARCHIVE, Q_ARCHIVE_STATS, Q_LOGS, Q_COUNTS, Q_LAST_LOG];

const Q_INSTALLATIONS: &str = "SELECT id, created, archived FROM installations ORDER BY created, rowid LIMIT ?1";
const Q_BOARDS: &str = "SELECT id, address, bms_serial, battery_serial, first_seen, last_seen, gone FROM boards WHERE installation = ?1
  ORDER BY address, current_at IS NULL, current_at DESC, id DESC LIMIT ?2";
const Q_ALIAS: &str = "SELECT EXISTS(SELECT 1 FROM serial_alias WHERE board = ?1 AND board IN (SELECT id FROM boards WHERE installation = ?2) AND serial = ?3)";

/// Bounds of the lists read whole (far above any real installation): beyond them a tool answers `range_too_large`
/// instead of reading on.
pub const MAX_INSTALLATIONS: usize = 1000;
pub const MAX_BOARDS: usize = 500;
/// Stored JSON is bounded in SQL before it is copied or decoded: an assignment is a few bytes, the devices setting a
/// few KiB.
pub const MAX_CELL_TYPE: i64 = 4096;
pub const MAX_DEVICES: i64 = 1024 * 1024;
const Q_CELL_TYPES: &str = "SELECT address, cell_type FROM place WHERE installation = ?1 AND length(cell_type) <= ?2 ORDER BY address";
const Q_LAYOUT: &str = "SELECT groups, pairs FROM layout WHERE installation = ?1";
const Q_DEVICES: &str = "SELECT length(data) <= ?2, CASE WHEN length(data) <= ?2 THEN data END FROM devices WHERE installation = ?1";
const Q_SNAPSHOTS: &str = "SELECT id, address, bms_serial, at, kind FROM param_snapshots WHERE installation = ?1 AND (?2 IS NULL OR address = ?2)
  AND (at < ?3 OR (at = ?3 AND id < ?4)) AND id <= ?5 ORDER BY at DESC, id DESC LIMIT ?6";
const Q_SNAPSHOT: &str = "SELECT id, address, bms_serial, at, kind, block FROM param_snapshots WHERE id = ?1 AND installation = ?2";
const Q_SNAPSHOT_PLACE: &str = "SELECT id, address, bms_serial, at, kind, block FROM param_snapshots WHERE installation = ?1 AND address = ?2
  ORDER BY at DESC, id DESC LIMIT 5000";
const Q_SNAPSHOT_PLACES: &str = "SELECT DISTINCT address FROM param_snapshots WHERE installation = ?1 ORDER BY address";
/// The newest read or written block of a board (its String 2 or an alias), whatever else the place holds.
const Q_SHOWN_OF: &str = "SELECT id, address, bms_serial, at, kind, block FROM param_snapshots WHERE installation = ?1 AND address = ?2
  AND kind IN ('read', 'written') AND (bms_serial = ?3 OR bms_serial IN (SELECT serial FROM serial_alias WHERE board = ?4)) ORDER BY at DESC, id DESC LIMIT 1";
const Q_SHOWN_ANY: &str = "SELECT id, address, bms_serial, at, kind, block FROM param_snapshots WHERE installation = ?1 AND address = ?2
  AND kind IN ('read', 'written') ORDER BY at DESC, id DESC LIMIT 1";
/// The newest write or refusal of the same board before a block: what decides the unconfirmed-switch rule.
const Q_DECISIVE: &str = "SELECT id, address, bms_serial, at, kind, block FROM param_snapshots WHERE installation = ?1 AND address = ?2
  AND bms_serial IS ?3 AND kind IN ('written', 'refused') AND (at < ?4 OR (at = ?4 AND id < ?5)) ORDER BY at DESC, id DESC LIMIT 1";
/// The newest read of the same board before a refusal (the stored state then).
const Q_STORED_READ: &str = "SELECT id, address, bms_serial, at, kind, block FROM param_snapshots WHERE installation = ?1 AND address = ?2
  AND bms_serial IS ?3 AND kind = 'read' AND (at < ?4 OR (at = ?4 AND id < ?5)) ORDER BY at DESC, id DESC LIMIT 1";
const Q_ARCHIVE: &str = "SELECT id, record, read_at FROM bms_records WHERE installation = ?1 AND address = ?2 AND id > ?3 AND id <= ?4 ORDER BY id LIMIT ?5";
const Q_ARCHIVE_STATS: &str = "SELECT COUNT(*), MAX(read_at), MAX(id) FROM bms_records WHERE installation = ?1 AND address = ?2";
const Q_LOGS: &str = "SELECT id, address, at, kind, release, result FROM logs WHERE installation = ?1 AND (at < ?2 OR (at = ?2 AND id < ?3)) AND id <= ?4
  ORDER BY at DESC, id DESC LIMIT ?5";
const Q_COUNTS: &str = "SELECT (SELECT COUNT(*) FROM param_snapshots WHERE installation = ?1), (SELECT COUNT(*) FROM logs WHERE installation = ?1),
  (SELECT COUNT(*) FROM bms_records WHERE installation = ?1), (SELECT MAX(id) FROM param_snapshots WHERE installation = ?1),
  (SELECT MAX(id) FROM logs WHERE installation = ?1)";
const Q_LAST_LOG: &str = "SELECT id, address, at, kind, release, result FROM logs WHERE installation = ?1 AND address = ?2 ORDER BY at DESC, id DESC LIMIT 1";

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

/// The cell model id of each place: the app stores an assignment (`{"cell": <id>, "parallel": n}`, `packCheck.ts`);
/// an unreadable one is left out.
pub fn cell_types(c: &Connection, inst: &str) -> Res<Vec<(u8, String)>> {
    let mut st = c.prepare_cached(Q_CELL_TYPES).or_fail()?;
    // an oversized assignment is left out like an unreadable one
    let rows: Vec<(u8, String)> = st.query_map(params![inst, MAX_CELL_TYPE], |r| Ok((r.get(0)?, r.get(1)?))).or_fail()?.collect::<rusqlite::Result<_>>().or_fail()?;
    Ok(rows.into_iter().filter_map(|(a, t)| cell_of(&t).map(|id| (a, id))).collect())
}

fn cell_of(stored: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(stored).ok()?;
    let ok = v["parallel"].as_u64().is_some_and(|p| p >= 1);
    v["cell"].as_str().filter(|_| ok).filter(|id| !id.is_empty() && id.len() <= 200).map(str::to_string)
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
    Ok((groups, pairs))
}

/// The stored devices setting (JSON; its names and ids are replaced before anything is returned).
pub fn devices(c: &Connection, inst: &str) -> Res<serde_json::Value> {
    let row: Option<(bool, Option<String>)> = c.query_row(Q_DEVICES, params![inst, MAX_DEVICES], |r| Ok((r.get(0)?, r.get(1)?))).optional().or_fail()?;
    match row {
        Some((false, _)) => Err(crate::error::Fail::new(crate::error::Code::RangeTooLarge, 88)),
        Some((true, t)) => Ok(t.and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()),
        None => Ok(serde_json::Value::Null),
    }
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
pub fn archive(c: &Connection, inst: &str, pack: u8, after: i64, hwm: i64, limit: usize) -> Res<Vec<(i64, Vec<u8>, i64)>> {
    let mut st = c.prepare_cached(Q_ARCHIVE).or_fail()?;
    let rows = st.query_map(params![inst, pack, after, hwm, limit as i64], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).or_fail()?.collect::<rusqlite::Result<_>>().or_fail()?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture;
    use std::collections::BTreeSet;

    /// The only tables and columns any query may name. Everything else (names, endpoints, links, control, legacy,
    /// master serial, MQTT, wiring, diagnosis, notifications, file names, pack selection) must never appear.
    const ALLOWED: &[(&str, &[&str])] = &[
        ("installations", &["id", "created", "archived"]),
        ("boards", &["id", "installation", "address", "bms_serial", "battery_serial", "first_seen", "last_seen", "gone", "current_at"]),
        ("serial_alias", &["serial", "board", "id"]),
        ("place", &["installation", "address", "cell_type"]),
        ("layout", &["installation", "groups", "pairs"]),
        ("devices", &["installation", "data"]),
        ("param_snapshots", &["id", "installation", "address", "bms_serial", "at", "kind", "block"]),
        ("bms_records", &["id", "installation", "address", "record", "read_at"]),
        ("logs", &["id", "installation", "address", "at", "kind", "release", "result"]),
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
        for never in ["name", "control", "legacy", "file", "endpoint", "serial_canonical"] {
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
        let board = Board { id: 1, address: 0, bms_serial: "S".into(), battery_serial: None, first_seen: 0, last_seen: 0, gone: false, current: true };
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
