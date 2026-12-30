//! The data root and read-only database opening.
//!
//! `open` opens a database file `SQLITE_OPEN_READ_ONLY` (the pager refuses every write to the main file), starts one
//! deferred read transaction whose first read is the layout check (layout and data come from one snapshot), and only
//! then sets `query_only`. Every connection carries the call's absolute deadline (busy timeout capped by it, a
//! progress handler, an interrupt handle for cancellation).
//!
//! What a read-only open can create: on `history.sqlite` (WAL) SQLite itself may create `history.sqlite-wal` and
//! `history.sqlite-shm` when the app removed them on a clean exit, and writes the shared-memory index. That is the only
//! file change this process can cause; `maintenance.sqlite` uses the rollback journal and gets no side files.

use crate::error::{Code, Fail, OrFail, Res};
use crate::schema;
use rusqlite::{Connection, InterruptHandle, OpenFlags, OptionalExtension};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Maintenance reads hold a SHARED lock that makes the app's next commit wait: never longer than this.
pub const MAINT_BUDGET: Duration = Duration::from_secs(2);
const BUSY_CAP: Duration = Duration::from_secs(2);

/// The app's data folder, resolved once at start.
#[derive(Clone, Debug)]
pub struct DataRoot {
    path: PathBuf,
    #[cfg(unix)]
    dev: u64,
}

impl DataRoot {
    /// `<data dir>/<identifier>`; None when it does not exist or is not a folder owned by this user.
    pub fn resolve() -> Option<Self> {
        Self::at(&dirs::data_dir()?.join(schema::IDENTIFIER))
    }

    /// A given folder (tests, and `--data-dir` in test builds), checked like the real one.
    pub fn at(path: &Path) -> Option<Self> {
        let path = path.canonicalize().ok()?;
        let meta = std::fs::symlink_metadata(&path).ok()?;
        if !meta.is_dir() {
            return None;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            // SAFETY: geteuid has no preconditions
            if meta.uid() != unsafe { libc::geteuid() } {
                return None;
            }
            Some(DataRoot { dev: meta.dev(), path })
        }
        #[cfg(not(unix))]
        Some(DataRoot { path })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// A file of the allow list below the root, if it exists as a regular file (no symlink, same volume).
    pub fn file(&self, name: &'static str) -> Option<PathBuf> {
        debug_assert!([schema::HISTORY_FILE, schema::MAINT_FILE, schema::USER_CELLS_FILE, schema::POLICY_FILE].contains(&name));
        let p = self.path.join(name);
        self.regular(&p).then_some(p)
    }

    fn regular(&self, p: &Path) -> bool {
        let Ok(meta) = std::fs::symlink_metadata(p) else { return false };
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            meta.file_type().is_file() && meta.dev() == self.dev
        }
        #[cfg(not(unix))]
        {
            meta.file_type().is_file()
        }
    }

    /// A small allow-listed file read whole (policy, user cells); None when missing, not regular or over `max` bytes.
    pub fn read_small(&self, name: &'static str, max: u64) -> Option<Vec<u8>> {
        self.read_limited(name, max)?.ok()
    }

    /// Keep a size refusal distinct from an absent or unreadable file.
    pub(crate) fn read_limited(&self, name: &'static str, max: u64) -> Option<Res<Vec<u8>>> {
        let p = self.file(name)?;
        let f = std::fs::File::open(&p).ok()?;
        let meta = f.metadata().ok()?;
        // checked again on the open handle: the name may have been swapped since
        if !meta.is_file() || !self.regular(&p) {
            return None;
        }
        let too_large = || Fail::new(Code::RangeTooLarge, 146);
        if meta.len() > max {
            return Some(Err(too_large()));
        }
        use std::io::Read;
        let mut out = vec![];
        f.take(max + 1).read_to_end(&mut out).ok()?;
        Some((out.len() as u64 <= max).then_some(out).ok_or_else(too_large))
    }
}

/// When a call must be done, and whether its client cancelled it.
#[derive(Clone, Debug)]
pub struct Deadline {
    pub at: Instant,
    pub cancelled: Arc<AtomicBool>,
}

impl Deadline {
    pub fn after(d: Duration) -> Self {
        Deadline { at: Instant::now() + d, cancelled: Arc::new(AtomicBool::new(false)) }
    }
    pub fn remaining(&self) -> Duration {
        self.at.saturating_duration_since(Instant::now())
    }
    /// The first reason to stop, if any.
    pub fn check(&self) -> Res<()> {
        if self.cancelled.load(Ordering::Relaxed) {
            return Err(Fail::new(Code::Cancelled, 0));
        }
        if Instant::now() >= self.at {
            return Err(Fail::new(Code::Deadline, 0));
        }
        Ok(())
    }
    /// A shorter deadline inside this one (e.g. the maintenance budget).
    pub fn within(&self, d: Duration) -> Self {
        Deadline { at: self.at.min(Instant::now() + d), cancelled: self.cancelled.clone() }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DbFile {
    History,
    Maintenance,
}

/// One open read transaction. Dropping it ends the transaction and closes the connection.
pub struct ReadTxn {
    pub conn: Connection,
    pub deadline: Deadline,
    /// set when the transaction is closed after its deadline (a maintenance read held its lock too long, even if no
    /// statement ran at that moment): the call's result is then discarded
    pub overran: Option<Arc<AtomicBool>>,
}

impl Drop for ReadTxn {
    fn drop(&mut self) {
        if let Some(f) = &self.overran {
            if Instant::now() > self.deadline.at {
                f.store(true, Ordering::SeqCst);
            }
        }
    }
}

impl ReadTxn {
    pub fn interrupt_handle(&self) -> InterruptHandle {
        self.conn.get_interrupt_handle()
    }
    /// Map an error of a query function (text, from the shared query modules) to a code: interruption by the
    /// deadline or cancellation first, then memory; the text itself never leaves the process.
    pub fn fail_of(&self, text: &str) -> Fail {
        if let Err(f) = self.deadline.check() {
            return f;
        }
        if text.contains("out of memory") || text.contains("too big") {
            return Fail::new(Code::RangeTooLarge, 10);
        }
        if text.contains("interrupted") {
            return Fail::new(Code::Deadline, 11);
        }
        if text.contains("locked") || text.contains("busy") {
            return Fail::new(Code::Busy, 12);
        }
        Fail::new(Code::Internal, 13)
    }
}

/// Open `file` read-only below `root` for one call: flags, busy cap, memory limits, a transaction with the layout check
/// as its first read, then `query_only`. `setup` runs trusted SQL (e.g. temp views) before `query_only`.
pub fn open(root: Option<&DataRoot>, file: DbFile, deadline: &Deadline, setup: impl FnOnce(&Connection) -> rusqlite::Result<()>) -> Res<ReadTxn> {
    deadline.check()?;
    let missing = || Fail::new(if file == DbFile::History { Code::NoRecording } else { Code::NoData }, 20);
    let root = root.ok_or(Fail::new(Code::NoData, 21))?;
    let name = if file == DbFile::History { schema::HISTORY_FILE } else { schema::MAINT_FILE };
    let path = root.file(name).ok_or_else(missing)?;
    let conn = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX).or_fail()?;
    // the opened name must still be the regular file checked above
    if root.file(name).is_none() {
        return Err(missing());
    }
    conn.busy_timeout(deadline.remaining().min(BUSY_CAP)).or_fail()?;
    conn.execute_batch("PRAGMA temp_store = MEMORY; PRAGMA cache_size = -8192;").or_fail()?;
    let (at, cancelled) = (deadline.at, deadline.cancelled.clone());
    conn.progress_handler(1000, Some(move || cancelled.load(Ordering::Relaxed) || Instant::now() >= at)).or_fail()?;
    conn.execute_batch("BEGIN DEFERRED").or_fail()?;
    match file {
        DbFile::History => check_history(&conn)?,
        DbFile::Maintenance => check_maintenance(&conn)?,
    }
    setup(&conn).or_fail()?;
    conn.execute_batch("PRAGMA query_only = ON").or_fail()?;
    Ok(ReadTxn { conn, deadline: deadline.clone(), overran: None })
}

/// `user_version` 1 and `meta.migration` equal to the reader's count.
fn check_history(c: &Connection) -> Res<()> {
    let v: i64 = c.query_row("PRAGMA user_version", [], |r| r.get(0)).or_fail()?;
    if v != schema::HISTORY_USER_VERSION as i64 {
        return Err(Fail::new(Code::LayoutUnknown, 30));
    }
    let has_meta: bool = c.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'meta')", [], |r| r.get(0)).or_fail()?;
    if !has_meta {
        return Err(Fail::new(Code::LayoutUnknown, 31));
    }
    let done: Option<String> = c.query_row("SELECT value FROM meta WHERE key = 'migration'", [], |r| r.get(0)).optional().or_fail()?;
    let Some(done) = done.and_then(|d| d.parse::<usize>().ok()) else { return Err(Fail::new(Code::LayoutUnknown, 32)) };
    compare(done as i64, schema::HISTORY_MIGRATIONS as i64)
}

fn check_maintenance(c: &Connection) -> Res<()> {
    let v: i64 = c.query_row("PRAGMA user_version", [], |r| r.get(0)).or_fail()?;
    let has: bool = c.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'installations')", [], |r| r.get(0)).or_fail()?;
    if !has {
        return Err(Fail::new(Code::LayoutUnknown, 33));
    }
    compare(v, schema::MAINT_USER_VERSION)
}

fn compare(have: i64, want: i64) -> Res<()> {
    match have.cmp(&want) {
        std::cmp::Ordering::Equal => Ok(()),
        std::cmp::Ordering::Less => Err(Fail::new(Code::LayoutOlder, 34)),
        std::cmp::Ordering::Greater => Err(Fail::new(Code::LayoutNewer, 35)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture;

    fn root(name: &str) -> DataRoot {
        DataRoot::at(&fixture::temp_dir(name)).unwrap()
    }
    fn dl() -> Deadline {
        Deadline::after(Duration::from_secs(5))
    }

    #[test]
    fn missing_files_and_root_map_to_their_codes() {
        let r = root("db-missing");
        assert_eq!(open(Some(&r), DbFile::History, &dl(), |_| Ok(())).err().unwrap().code, Code::NoRecording);
        assert_eq!(open(Some(&r), DbFile::Maintenance, &dl(), |_| Ok(())).err().unwrap().code, Code::NoData);
        assert_eq!(open(None, DbFile::History, &dl(), |_| Ok(())).err().unwrap().code, Code::NoData);
    }

    #[test]
    fn the_layout_is_checked_inside_the_transaction() {
        let r = root("db-layout");
        let p = r.path().join("history.sqlite");
        let c = fixture::history(&p);
        assert!(open(Some(&r), DbFile::History, &dl(), |_| Ok(())).is_ok());
        for (value, code) in [("4", Code::LayoutOlder), ("6", Code::LayoutNewer), ("x", Code::LayoutUnknown)] {
            c.execute("UPDATE meta SET value = ?1 WHERE key = 'migration'", [value]).unwrap();
            assert_eq!(open(Some(&r), DbFile::History, &dl(), |_| Ok(())).err().unwrap().code, code, "migration {value}");
        }
        c.execute("UPDATE meta SET value = '5' WHERE key = 'migration'", []).unwrap();
        c.pragma_update(None, "user_version", 2).unwrap();
        assert_eq!(open(Some(&r), DbFile::History, &dl(), |_| Ok(())).err().unwrap().code, Code::LayoutUnknown);
        c.pragma_update(None, "user_version", 1).unwrap();
        c.execute_batch("DROP TABLE meta").unwrap();
        assert_eq!(open(Some(&r), DbFile::History, &dl(), |_| Ok(())).err().unwrap().code, Code::LayoutUnknown);

        let m = fixture::maintenance(&r.path().join("maintenance.sqlite"));
        assert!(open(Some(&r), DbFile::Maintenance, &dl(), |_| Ok(())).is_ok());
        let n = crate::schema::MAINT_USER_VERSION;
        for (v, code) in [(n - 1, Code::LayoutOlder), (n + 1, Code::LayoutNewer)] {
            m.pragma_update(None, "user_version", v).unwrap();
            assert_eq!(open(Some(&r), DbFile::Maintenance, &dl(), |_| Ok(())).err().unwrap().code, code);
        }
    }

    #[test]
    fn the_main_file_is_never_written_and_query_only_is_set() {
        let r = root("db-readonly");
        let p = r.path().join("history.sqlite");
        drop(fixture::history(&p));
        let before = std::fs::read(&p).unwrap();
        let t = open(Some(&r), DbFile::History, &dl(), |_| Ok(())).unwrap();
        for sql in ["INSERT INTO meta(key, value) VALUES('x', 'y')", "VACUUM", "PRAGMA wal_checkpoint(TRUNCATE)", "PRAGMA journal_mode = DELETE", "CREATE TABLE x(a)"] {
            let _ = t.conn.execute_batch(sql);
        }
        drop(t);
        assert_eq!(std::fs::read(&p).unwrap(), before);
    }

    /// READ_ONLY alone already refuses every write to the main file; `query_only` alone would not be enough: it lets
    /// ATTACH and the checkpoint pragma through. So READ_ONLY is the guarantee and query_only an extra.
    #[test]
    fn read_only_is_the_guarantee_not_query_only() {
        let r = root("db-flags");
        let p = r.path().join("history.sqlite");
        drop(fixture::history(&p));
        let ro = Connection::open_with_flags(&p, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        for sql in ["INSERT INTO meta(key, value) VALUES('x', 'y')", "VACUUM", "CREATE TABLE x(a)", "PRAGMA user_version = 9"] {
            assert!(ro.execute_batch(sql).is_err(), "{sql}");
        }
        let qo = Connection::open(&p).unwrap();
        qo.execute_batch("PRAGMA query_only = ON").unwrap();
        assert!(qo.execute_batch("INSERT INTO meta(key, value) VALUES('x', 'y')").is_err());
        let other = r.path().join("other.sqlite");
        assert!(qo.execute_batch(&format!("ATTACH '{}' AS o", other.display())).is_ok(), "query_only permits ATTACH");
        assert!(qo.query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |_| Ok(())).is_ok(), "query_only permits a checkpoint");
    }

    #[test]
    fn the_wal_side_files_are_the_only_ones_created() {
        let r = root("db-sidefiles");
        let p = r.path().join("history.sqlite");
        drop(fixture::history(&p));
        // the app closed cleanly: no side files
        let _ = std::fs::remove_file(r.path().join("history.sqlite-wal"));
        let _ = std::fs::remove_file(r.path().join("history.sqlite-shm"));
        let m = r.path().join("maintenance.sqlite");
        drop(fixture::maintenance(&m));
        let list = || {
            let mut v: Vec<String> = std::fs::read_dir(r.path()).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
            v.sort();
            v
        };
        let before = list();
        drop(open(Some(&r), DbFile::Maintenance, &dl(), |_| Ok(())).unwrap());
        assert_eq!(list(), before, "the rollback-journal file gets no side files");
        let t = open(Some(&r), DbFile::History, &dl(), |_| Ok(())).unwrap();
        let _: i64 = t.conn.query_row("SELECT COUNT(*) FROM pack", [], |r| r.get(0)).unwrap();
        drop(t);
        let extra: Vec<String> = list().into_iter().filter(|f| !before.contains(f)).collect();
        assert!(extra.iter().all(|f| f == "history.sqlite-wal" || f == "history.sqlite-shm"), "{extra:?}");
    }

    #[test]
    fn a_hot_journal_needs_the_app() {
        let r = root("db-hot");
        let m = r.path().join("maintenance.sqlite");
        {
            let c = fixture::maintenance(&m);
            c.execute_batch("PRAGMA journal_mode = DELETE").unwrap();
        }
        // a rollback journal left by a crash in the middle of a write: a read-only connection cannot roll it back
        let writer = Connection::open(&m).unwrap();
        writer.execute_batch("PRAGMA cache_size = 1; BEGIN; INSERT INTO installations(id, name, created) VALUES('x', 'y', 1);").unwrap();
        for i in 0..200 {
            writer.execute("INSERT INTO logs(at, kind, file) VALUES(?1, 'flash', ?2)", rusqlite::params![i, format!("f{i}{}", "x".repeat(500))]).unwrap();
        }
        let journal = r.path().join("maintenance.sqlite-journal");
        assert!(journal.exists());
        let copy = fixture::temp_dir("db-hot-copy");
        std::fs::copy(&m, copy.join("maintenance.sqlite")).unwrap();
        std::fs::copy(&journal, copy.join("maintenance.sqlite-journal")).unwrap();
        drop(writer);
        let r2 = DataRoot::at(&copy).unwrap();
        let before = std::fs::read(copy.join("maintenance.sqlite")).unwrap();
        let got = open(Some(&r2), DbFile::Maintenance, &dl(), |_| Ok(())).err().unwrap().code;
        assert!(matches!(got, Code::NeedsAppStart | Code::Busy), "{got:?}");
        assert_eq!(std::fs::read(copy.join("maintenance.sqlite")).unwrap(), before, "untouched");
        assert!(copy.join("maintenance.sqlite-journal").exists());
    }

    #[test]
    fn the_deadline_interrupts_a_long_query() {
        let r = root("db-deadline");
        drop(fixture::history(&r.path().join("history.sqlite")));
        let d = Deadline::after(Duration::from_millis(200));
        let t = open(Some(&r), DbFile::History, &d, |_| Ok(())).unwrap();
        let started = Instant::now();
        let e = t.conn.query_row("WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM n) SELECT COUNT(*) FROM n", [], |r| r.get::<_, i64>(0)).unwrap_err();
        assert!(started.elapsed() < Duration::from_secs(3));
        assert_eq!(crate::error::sqlite(&e).code, Code::Deadline);
        // a cancellation stops it too
        let d = Deadline::after(Duration::from_secs(30));
        let t = open(Some(&r), DbFile::History, &d, |_| Ok(())).unwrap();
        d.cancelled.store(true, Ordering::Relaxed);
        assert!(t.conn.query_row("WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM n) SELECT COUNT(*) FROM n", [], |r| r.get::<_, i64>(0)).is_err());
        assert_eq!(t.deadline.check().unwrap_err().code, Code::Cancelled);
    }

    #[test]
    #[cfg(unix)]
    fn a_symlinked_file_is_not_opened() {
        let r = root("db-symlink");
        let elsewhere = fixture::temp_dir("db-symlink-target");
        drop(fixture::history(&elsewhere.join("history.sqlite")));
        {
            std::os::unix::fs::symlink(elsewhere.join("history.sqlite"), r.path().join("history.sqlite")).unwrap();
            assert_eq!(open(Some(&r), DbFile::History, &dl(), |_| Ok(())).err().unwrap().code, Code::NoRecording);
        }
    }
}
