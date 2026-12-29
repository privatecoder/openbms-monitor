//! Narrow read queries on `maintenance.sqlite`. Nothing of the app's `Store` is reused, and every query selects only
//! allowed columns, so names, endpoints, links, `control`, `legacy`, the master serial, MQTT, wiring, diagnosis,
//! notifications and file names can never be fetched by accident (`QUERIES` is checked against a column allow list).
//! Every query binds the installation as a parameter, also for direct ids.

use crate::error::{OrFail, Res};
use crate::query::health::Pair;
use rusqlite::{params, Connection, OptionalExtension};

/// Every SQL text of this module, for the column allow-list test.
pub const QUERIES: &[&str] = &[Q_INSTALLATIONS, Q_BOARDS, Q_ALIASES, Q_CELL_TYPES, Q_LAYOUT, Q_DEVICES, Q_SNAPSHOTS, Q_SNAPSHOT, Q_SNAPSHOT_PLACE, Q_SNAPSHOT_OLDER, Q_SNAPSHOT_PLACES, Q_ARCHIVE, Q_ARCHIVE_STATS, Q_LOGS, Q_COUNTS, Q_LAST_LOG];

const Q_INSTALLATIONS: &str = "SELECT id, created, archived FROM installations ORDER BY created, rowid LIMIT ?1";
const Q_BOARDS: &str = "SELECT id, address, bms_serial, battery_serial, first_seen, last_seen, gone FROM boards WHERE installation = ?1
  ORDER BY address, current_at IS NULL, current_at DESC, id DESC LIMIT ?2";
const Q_ALIASES: &str = "SELECT serial FROM serial_alias WHERE board = ?1 AND board IN (SELECT id FROM boards WHERE installation = ?2) ORDER BY id LIMIT ?3";

/// Bounds of the lists read whole (far above any real installation): beyond them a tool answers `range_too_large`
/// instead of reading on.
pub const MAX_INSTALLATIONS: usize = 1000;
pub const MAX_BOARDS: usize = 500;
pub const MAX_ALIASES: usize = 32;
const Q_CELL_TYPES: &str = "SELECT address, cell_type FROM place WHERE installation = ?1 ORDER BY address";
const Q_LAYOUT: &str = "SELECT groups, pairs FROM layout WHERE installation = ?1";
const Q_DEVICES: &str = "SELECT data FROM devices WHERE installation = ?1";
const Q_SNAPSHOTS: &str = "SELECT id, address, bms_serial, at, kind FROM param_snapshots WHERE installation = ?1 AND (?2 IS NULL OR address = ?2)
  AND (at < ?3 OR (at = ?3 AND id < ?4)) AND id <= ?5 ORDER BY at DESC, id DESC LIMIT ?6";
const Q_SNAPSHOT: &str = "SELECT id, address, bms_serial, at, kind, block FROM param_snapshots WHERE id = ?1 AND installation = ?2";
const Q_SNAPSHOT_PLACE: &str = "SELECT id, address, bms_serial, at, kind, block FROM param_snapshots WHERE installation = ?1 AND address = ?2
  ORDER BY at DESC, id DESC LIMIT 5000";
const Q_SNAPSHOT_OLDER: &str = "SELECT id, address, bms_serial, at, kind, block FROM param_snapshots WHERE installation = ?1 AND address = ?2
  AND (at < ?3 OR (at = ?3 AND id < ?4)) ORDER BY at DESC, id DESC LIMIT 5000";
const Q_SNAPSHOT_PLACES: &str = "SELECT DISTINCT address FROM param_snapshots WHERE installation = ?1 ORDER BY address";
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
    pub aliases: Vec<String>,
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
                aliases: vec![],
                current: false,
            })
        })
        .or_fail()?
        .collect::<rusqlite::Result<_>>()
        .or_fail()?;
    if rows.len() > MAX_BOARDS {
        return Err(crate::error::Fail::new(crate::error::Code::RangeTooLarge, 78));
    }
    let mut alias = c.prepare_cached(Q_ALIASES).or_fail()?;
    let mut last: Option<u8> = None;
    rows.into_iter()
        .map(|mut b| {
            b.current = last != Some(b.address) && !b.gone;
            last = Some(b.address);
            b.aliases = alias.query_map(params![b.id, inst, MAX_ALIASES as i64], |r| r.get(0)).or_fail()?.collect::<rusqlite::Result<_>>().or_fail()?;
            Ok(b)
        })
        .collect()
}

/// Which board a stored block belongs to (as the app's `board_of`): current, previous or unclear.
pub fn board_of(serial: Option<&str>, current: Option<&Board>) -> &'static str {
    match (serial, current) {
        (None, _) | (_, None) => "unclear",
        (Some(s), Some(b)) if b.bms_serial == s || b.aliases.iter().any(|a| a == s) => "current",
        _ => "previous",
    }
}

/// The cell model id of each place: the app stores an assignment (`{"cell": <id>, "parallel": n}`, `packCheck.ts`);
/// an unreadable one is left out.
pub fn cell_types(c: &Connection, inst: &str) -> Res<Vec<(u8, String)>> {
    let mut st = c.prepare_cached(Q_CELL_TYPES).or_fail()?;
    let rows: Vec<(u8, String)> = st.query_map([inst], |r| Ok((r.get(0)?, r.get(1)?))).or_fail()?.collect::<rusqlite::Result<_>>().or_fail()?;
    Ok(rows.into_iter().filter_map(|(a, t)| cell_of(&t).map(|id| (a, id))).collect())
}

fn cell_of(stored: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(stored).ok()?;
    let ok = v["parallel"].as_u64().is_some_and(|p| p >= 1);
    v["cell"].as_str().filter(|_| ok).filter(|id| !id.is_empty() && id.len() <= 200).map(str::to_string)
}

/// Groups (pack membership only, names dropped) and pairs, read leniently like `groups.ts` / `pairs.ts`.
pub fn layout(c: &Connection, inst: &str) -> Res<(Vec<Vec<u8>>, Vec<Pair>)> {
    let row: Option<(Option<String>, Option<String>)> = c.query_row(Q_LAYOUT, [inst], |r| Ok((r.get(0)?, r.get(1)?))).optional().or_fail()?;
    let (groups, pairs) = row.unwrap_or_default();
    let parse = |t: Option<String>| t.and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok()).unwrap_or_default();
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
    let t: Option<String> = c.query_row(Q_DEVICES, [inst], |r| r.get(0)).optional().or_fail()?;
    Ok(t.and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default())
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

/// The blocks of a place older than (`at`, `id`), newest first: the history the unconfirmed-switch rule looks at.
pub fn older_snapshots(c: &Connection, inst: &str, address: u8, at: i64, id: i64) -> Res<Vec<Snap>> {
    let mut st = c.prepare_cached(Q_SNAPSHOT_OLDER).or_fail()?;
    let rows = st.query_map(params![inst, address, at, id], snap_row).or_fail()?.collect::<rusqlite::Result<_>>().or_fail()?;
    Ok(rows)
}

/// The block the app shows for each place (`maint_store::latest_snapshots`): the newest read or written block of the
/// current board, else the newest at all, with the unconfirmed-switch flag.
pub fn latest_per_place(c: &Connection, inst: &str, boards: &[Board]) -> Res<Vec<(Snap, bool)>> {
    let mut st = c.prepare_cached(Q_SNAPSHOT_PLACES).or_fail()?;
    let addresses: Vec<u8> = st.query_map([inst], |r| r.get(0)).or_fail()?.collect::<rusqlite::Result<_>>().or_fail()?;
    let mut out = vec![];
    for a in addresses {
        let all = place_snapshots(c, inst, a)?;
        let current = boards.iter().find(|b| b.address == a && b.current);
        let shown = |x: &Snap| x.kind == "read" || x.kind == "written";
        let Some(i) = all.iter().position(|x| shown(x) && board_of(x.bms_serial.as_deref(), current) == "current").or(all.iter().position(shown)) else { continue };
        let flag = switches_unconfirmed(&all[i], &all[i + 1..]);
        out.push((all[i].clone(), flag));
    }
    Ok(out)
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
        assert_eq!(board_of(Some("ALIAS02"), cur), "current");
        assert_eq!(board_of(Some("OLDSERIAL01"), cur), "previous");
        assert_eq!(board_of(None, cur), "unclear");
        assert!(boards(&db, "i-b").unwrap().is_empty(), "bound to the installation");
    }

    #[test]
    fn groups_lose_their_names_and_bad_entries_are_skipped() {
        let (groups, pairs) = layout(&store("store-layout"), "i-a").unwrap();
        assert_eq!(groups, vec![vec![0, 1]]);
        assert_eq!(pairs.iter().map(|p| (p.plus, p.minus)).collect::<Vec<_>>(), vec![(0, 1)]);
        assert_eq!(layout(&store("store-layout2"), "i-b").unwrap().0, Vec::<Vec<u8>>::new());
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
