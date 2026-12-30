//! Export and import of one installation as a ZIP (plan: docs/superpowers/plans/2026-10-15-installation-zip.md).
//! Export: `installation.json`, the logs, optionally the recording (values and events), the manifest last; written to
//! `<file>.part` and renamed when complete. Import: unpack and check (`inspect`), the user picks where it goes, then
//! `apply` in three resumable steps (store, recording, log files) bound to the export id.

use crate::bundle::{self, Manifest, Writer, BMS_HISTORY, EVENTS, INSTALLATION, MANIFEST, RECORDING};
use crate::history::{self, History};
use crate::maint_store::{BmsRecordData, ImportInto, ImportRow, InstallationData, ImportPlan, Store};
use std::io::{BufRead, Write};
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

type Shared<T> = Arc<Mutex<T>>;

fn store_do<T>(store: &Shared<Option<Store>>, f: impl FnOnce(&Store) -> Result<T, String>) -> Result<T, String> {
    let g = store.lock().map_err(|e| e.to_string())?;
    f(g.as_ref().ok_or("maintenance database not open")?)
}

fn with_suffix(p: &Path, suffix: &str) -> PathBuf {
    let mut s = p.as_os_str().to_owned();
    s.push(suffix);
    PathBuf::from(s)
}

/// An export id nobody else produces: time, process and a counter, hashed.
fn new_export_id(now: i64) -> String {
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let h = bundle::sha256_hex(format!("{now}-{nanos}-{}-{n}", std::process::id()).as_bytes());
    format!("exp-{now:x}-{}", &h[..16])
}

#[derive(Serialize, Debug)]
pub struct Exported {
    pub path: String,
    pub export_id: String,
    pub logs: usize,
    pub logs_missing: usize,
    pub recording: bool,
    /// archived history records in `bms-history.jsonl`
    pub bms_records: usize,
    pub bytes: u64,
    /// the recording as exported: rows and span, read in the same snapshot as the export itself
    pub recorded_rows: i64,
    pub recorded_from: Option<i64>,
    pub recorded_to: Option<i64>,
}

/// Write the bundle of `inst` to `out`. `history_db`: the recording file (None or `with_recording` false: none).
pub fn export(store: &Shared<Option<Store>>, history_db: Option<&Path>, logs_dir: &Path, inst: &str, out: &Path, with_recording: bool, now: i64) -> Result<Exported, String> {
    let mut data = store_do(store, |s| s.export_data(inst))?;
    for l in &mut data.logs {
        l.missing = !bundle::safe_name(&l.file) || !logs_dir.join(&l.file).is_file();
    }
    let part = with_suffix(out, ".part");
    let (rec, ev, bms) = (with_suffix(out, ".rec.part"), with_suffix(out, ".ev.part"), with_suffix(out, ".bms.part"));
    for p in [&part, &rec, &ev, &bms] {
        bundle::no_symlink(p)?;
    }
    let result = (|| {
        let mut w = Writer::create(&part)?;
        w.add(INSTALLATION, &serde_json::to_vec_pretty(&data).map_err(|e| e.to_string())?[..])?;
        let mut logs = 0;
        for l in data.logs.iter().filter(|l| !l.missing) {
            w.add(&format!("logs/{}", l.file), std::fs::File::open(logs_dir.join(&l.file)).map_err(|e| e.to_string())?)?;
            logs += 1;
        }
        // the archived history, streamed line by line into its own entry (it grows with every read)
        let bms_records = {
            let mut f = std::io::BufWriter::new(std::fs::File::create(&bms).map_err(|e| e.to_string())?);
            let n = store_do(store, |s| {
                s.export_bms_records(inst, |r| {
                    serde_json::to_writer(&mut f, &r).map_err(|e| e.to_string())?;
                    f.write_all(b"\n").map_err(|e| e.to_string())
                })
            })?;
            f.flush().map_err(|e| e.to_string())?;
            n
        };
        if bms_records > 0 {
            w.add(BMS_HISTORY, std::fs::File::open(&bms).map_err(|e| e.to_string())?)?;
        }
        let mut recording = false;
        let mut summary = (0, None, None);
        if let (true, Some(db)) = (with_recording, history_db) {
            let reader = history::reader(db)?;
            // one read snapshot: the rows and span named in the result are exactly what the export takes, also while
            // the recording goes on
            reader.execute_batch("BEGIN").map_err(|e| e.to_string())?;
            summary = history::site_summary(&reader, inst)?;
            let packs = history::site_packs(&reader, inst)?;
            history::export(&reader, inst, i64::MIN, i64::MAX, &packs, true, history::Format::Jsonl, &rec)?;
            history::export_events(&reader, inst, &ev)?;
            reader.execute_batch("COMMIT").map_err(|e| e.to_string())?;
            w.add(RECORDING, std::fs::File::open(&rec).map_err(|e| e.to_string())?)?;
            w.add(EVENTS, std::fs::File::open(&ev).map_err(|e| e.to_string())?)?;
            recording = true;
        }
        let export_id = new_export_id(now);
        w.finish(&format!("openbms-monitor {}", env!("CARGO_PKG_VERSION")), &export_id, now, inst)?;
        Ok::<_, String>((export_id, logs, recording, bms_records, summary))
    })();
    let _ = std::fs::remove_file(&rec);
    let _ = std::fs::remove_file(&ev);
    let _ = std::fs::remove_file(&bms);
    match result {
        Ok((export_id, logs, recording, bms_records, (recorded_rows, recorded_from, recorded_to))) => {
            std::fs::rename(&part, out).map_err(|e| e.to_string())?;
            let bytes = std::fs::metadata(out).map(|m| m.len()).unwrap_or(0);
            Ok(Exported { path: out.display().to_string(), export_id, logs, logs_missing: data.logs.iter().filter(|l| l.missing).count(), recording, bms_records, bytes, recorded_rows, recorded_from, recorded_to })
        }
        Err(err) => {
            let _ = std::fs::remove_file(&part);
            Err(err)
        }
    }
}

#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct Named {
    pub id: String,
    pub name: String,
}

/// What the import dialog shows before anything is written.
#[derive(Serialize, Debug)]
pub struct Preview {
    pub export_id: String,
    pub installation: String,
    pub name: String,
    pub created: i64,
    pub master_serial: Option<String>,
    /// archived at the exporting computer: it comes in archived
    pub archived: bool,
    pub places: usize,
    pub boards: usize,
    pub snapshots: usize,
    /// archived history records in the bundle
    pub bms_records: usize,
    pub logs: usize,
    pub recording_bytes: Option<u64>,
    /// the export's id exists here: its name, and whether the stored master serial differs
    pub same: Option<Named>,
    pub master_differs: bool,
    /// other installations here with the export's master serial (merge offered)
    pub master_matches: Vec<Named>,
    /// this export id was imported before (completed) or is unfinished (target)
    pub completed: Option<i64>,
    pub open_into: Option<Named>,
}

fn read_data(dir: &Path) -> Result<InstallationData, String> {
    serde_json::from_slice(&std::fs::read(dir.join(INSTALLATION)).map_err(|e| e.to_string())?).map_err(|e| format!("bundle-manifest: {e}"))
}

/// The rows of `bms-history.jsonl` (none without the entry), each checked (`BmsRecordData::checked`): one bad row
/// refuses them all, before anything is written.
fn read_bms(dir: &Path, m: &Manifest) -> Result<Vec<(BmsRecordData, Vec<u8>)>, String> {
    if !m.files.contains_key(BMS_HISTORY) {
        return Ok(vec![]);
    }
    let f = std::io::BufReader::new(std::fs::File::open(dir.join(BMS_HISTORY)).map_err(|e| e.to_string())?);
    let mut rows = vec![];
    for (n, line) in f.lines().enumerate() {
        let line = line.map_err(|e| e.to_string())?;
        if line.trim().is_empty() {
            continue;
        }
        let r: BmsRecordData = serde_json::from_str(&line).map_err(|e| format!("bundle-manifest: {BMS_HISTORY} line {}: {e}", n + 1))?;
        let raw = r.checked().map_err(|e| format!("bundle-manifest: {BMS_HISTORY} line {}: {e}", n + 1))?;
        rows.push((r, raw));
    }
    Ok(rows)
}

fn manifest_sha(dir: &Path) -> Result<String, String> {
    bundle::file_sha256(&dir.join(MANIFEST))
}

/// Unpack `zip` below `imports` (a folder per export id) and describe it. An unfinished import of the same export
/// keeps its folder (it is checked again); another file under a known export id → `import-conflict`.
pub fn inspect(store: &Shared<Option<Store>>, imports: &Path, zip: &Path) -> Result<Preview, String> {
    std::fs::create_dir_all(imports).map_err(|e| e.to_string())?;
    bundle::no_symlink(imports)?;
    clean_stale(store, imports)?;
    let tmp = imports.join(format!("tmp-{}", new_export_id(history::now_ms())));
    let unpacked = bundle::unpack_checked(zip, &tmp, bundle::LIMITS);
    let m: Manifest = match unpacked {
        Ok(m) => m,
        Err(err) => {
            let _ = std::fs::remove_dir_all(&tmp);
            return Err(err);
        }
    };
    let dir = bundle::unpack_dir(imports, &m.export_id)?;
    let sha = manifest_sha(&tmp)?;
    let row = store_do(store, |s| s.import_row(&m.export_id))?;
    if let Some(r) = &row {
        if r.state.manifest_sha256 != sha && !r.state.manifest_sha256.is_empty() {
            let _ = std::fs::remove_dir_all(&tmp);
            return Err("import-conflict".into());
        }
    }
    if dir.exists() {
        bundle::no_symlink(&dir)?;
        std::fs::remove_dir_all(&dir).map_err(|e| e.to_string())?;
    }
    std::fs::rename(&tmp, &dir).map_err(|e| e.to_string())?;
    let data = match read_data(&dir) {
        Ok(d) => d,
        Err(err) => {
            let _ = std::fs::remove_dir_all(&dir);
            return Err(err);
        }
    };
    // checked here already, so a bad archive row is refused before the dialog offers the import
    let bms = match read_bms(&dir, &m) {
        Ok(b) => b,
        Err(err) => {
            let _ = std::fs::remove_dir_all(&dir);
            return Err(err);
        }
    };
    // imported before: nothing to keep unpacked
    if row.as_ref().is_some_and(|r| r.completed.is_some()) {
        let _ = std::fs::remove_dir_all(&dir);
    }
    store_do(store, |s| {
        let same = s.installation(&data.id).ok();
        let master_differs = matches!((&same.as_ref().and_then(|i| i.master_serial.clone()), &data.master_serial), (Some(a), Some(b)) if a != b);
        let master_matches = match &data.master_serial {
            Some(m) => s.installations()?.into_iter().filter(|i| i.id != data.id && i.master_serial.as_deref() == Some(m)).map(|i| Named { id: i.id, name: i.name }).collect(),
            None => vec![],
        };
        let open_into = row
            .as_ref()
            .filter(|r| r.completed.is_none() && r.state.maint)
            .map(|r| Named { id: r.installation.clone(), name: s.installation(&r.installation).map(|i| i.name).unwrap_or_default() });
        let places: std::collections::BTreeSet<u8> = data.boards.iter().map(|b| b.address).chain(data.settings.cell_types.keys().copied()).chain(data.snapshots.iter().map(|x| x.address))
            .chain(bms.iter().map(|(r, _)| r.address)).collect();
        Ok(Preview {
            export_id: m.export_id.clone(),
            installation: data.id.clone(),
            name: data.name.clone(),
            created: m.created,
            master_serial: data.master_serial.clone(),
            archived: data.archived,
            places: places.len(),
            boards: data.boards.len(),
            snapshots: data.snapshots.len(),
            bms_records: bms.len(),
            logs: data.logs.iter().filter(|l| !l.missing).count(),
            recording_bytes: m.files.get(RECORDING).map(|f| f.size + m.files.get(EVENTS).map_or(0, |e| e.size)),
            same: same.map(|i| Named { id: i.id, name: i.name }),
            master_differs,
            master_matches,
            completed: row.as_ref().and_then(|r| r.completed),
            open_into,
        })
    })
}

/// Unpacked folders that belong to no unfinished import (a cancelled preview, a crash before the store step):
/// removed, so they do not pile up in the app data.
fn clean_stale(store: &Shared<Option<Store>>, imports: &Path) -> Result<(), String> {
    let open: std::collections::HashSet<String> = store_do(store, |s| s.open_imports())?.into_iter().map(|r| r.export_id).collect();
    for entry in std::fs::read_dir(imports).map_err(|e| e.to_string())?.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !open.contains(&name) {
            let p = entry.path();
            // a link is removed as a link, never followed
            let _ = if entry.file_type().is_ok_and(|t| t.is_dir()) { std::fs::remove_dir_all(&p) } else { std::fs::remove_file(&p) };
        }
    }
    Ok(())
}

/// The preview was closed without importing: its unpacked folder goes (unless an unfinished import needs it).
pub fn discard(store: &Shared<Option<Store>>, imports: &Path, export_id: &str) -> Result<(), String> {
    if store_do(store, |s| s.import_row(export_id))?.is_some_and(|r| r.completed.is_none()) {
        return Ok(());
    }
    let _ = std::fs::remove_dir_all(bundle::unpack_dir(imports, export_id)?);
    Ok(())
}

/// Give up an unfinished import (it cannot complete, e.g. its folder is gone): the target is free again; what the
/// store step added stays.
pub fn abandon(store: &Shared<Option<Store>>, imports: &Path, export_id: &str) -> Result<(), String> {
    store_do(store, |s| s.abandon_import(export_id))?;
    let _ = std::fs::remove_dir_all(bundle::unpack_dir(imports, export_id)?);
    Ok(())
}

#[derive(Serialize, Debug)]
pub struct Applied {
    pub target: String,
    pub target_name: String,
    pub report: serde_json::Value,
    pub recording_rows: u64,
    pub recording_events: u64,
    pub logs_copied: usize,
    /// archived history records new here
    pub bms_records_added: usize,
    /// imported before: nothing done now
    pub already: bool,
}

/// Write an inspected import (folder `imports/<export_id>`): store, recording, log files, each step once; then the
/// import counts as completed and its folder goes. A resume uses the stored target, `into` is ignored then.
pub fn apply(store: &Shared<Option<Store>>, history: &Shared<History>, imports: &Path, logs_dir: &Path, export_id: &str, into: &ImportInto, access: (&crate::ai_access::Held, &crate::ai_live::Cache)) -> Result<Applied, String> {
    if let Some(r) = store_do(store, |s| s.import_row(export_id))? {
        if r.completed.is_some() {
            if let Ok(dir) = bundle::unpack_dir(imports, export_id) {
                let _ = std::fs::remove_dir_all(dir);
            }
            let target_name = store_do(store, |s| Ok(s.installation(&r.installation).map(|i| i.name).unwrap_or_default()))?;
            return Ok(Applied { target: r.installation, target_name, report: r.state.report, recording_rows: 0, recording_events: 0, logs_copied: 0, bms_records_added: 0, already: true });
        }
    }
    let dir = bundle::unpack_dir(imports, export_id)?;
    let m = bundle::recheck(&dir)?;
    // only a recording needs the history database
    let has_recording = m.files.contains_key(RECORDING) || m.files.contains_key(EVENTS);
    if has_recording && !history.lock().map_err(|e| e.to_string())?.ready() {
        return Err("history-preparing".into());
    }
    if m.export_id != export_id {
        return Err("import-conflict".into());
    }
    let sha = manifest_sha(&dir)?;
    let data = read_data(&dir)?;
    // every archive row checked before the first write (store step, import status)
    let bms = read_bms(&dir, &m)?;
    let bundle_hash: BTreeMap<String, String> = m.files.iter().filter_map(|(n, f)| Some((n.strip_prefix("logs/")?.to_string(), f.sha256.clone()))).collect();
    let disk = |n: &str| -> Option<String> {
        let p = logs_dir.join(n);
        if bundle::safe_name(n) && p.is_file() { bundle::file_sha256(&p).ok() } else { None }
    };
    let now = history::now_ms();
    let (policy, cache) = access;
    let before_create = |id: &str| policy.revoke(id).map_err(|_| "ai-access-unsaved".to_string());
    let plan = ImportPlan { before_create: &before_create, bundle_hash: &bundle_hash, disk: &disk };
    let mut state = store_do(store, |s| s.import_maint(&data, export_id, &sha, into, &plan, now))?;
    // The store is committed. A later recording or log failure leaves a resumable installation.
    policy.positions_changed(cache);
    // the connected installation's live groups and pairs follow the committed settings, whatever fails later
    crate::maint::live_layout_with(store, cache);
    let (mut rows, mut events) = (0, 0);
    if !state.recording {
        let values = m.files.contains_key(RECORDING).then(|| dir.join(RECORDING));
        let ev = m.files.contains_key(EVENTS).then(|| dir.join(EVENTS));
        if values.is_some() || ev.is_some() {
            let st = history.lock().map_err(|e| e.to_string())?.import_bundle(values.as_deref(), ev.as_deref(), &state.target, export_id)?;
            (rows, events) = (st.rows, st.events);
        }
        state.recording = true;
        store_do(store, |s| s.set_import_state(export_id, &state))?;
    }
    let mut bms_added = 0;
    if !state.bms_history {
        bms_added = store_do(store, |s| s.import_bms_step(export_id, &mut state, &bms))?;
    }
    let mut copied = 0;
    if !state.logs {
        std::fs::create_dir_all(logs_dir).map_err(|e| e.to_string())?;
        for (src, dst) in &state.log_names {
            if !bundle::safe_name(src) || !bundle::safe_name(dst) {
                return Err(format!("bundle-entry: logs/{src}"));
            }
            let target = logs_dir.join(dst);
            // copied before an interruption: the same content is there already
            if disk(dst).as_deref() == bundle_hash.get(src).map(String::as_str) {
                continue;
            }
            let part = with_suffix(&target, ".part");
            bundle::no_symlink(&part)?;
            bundle::no_symlink(&target)?;
            std::fs::copy(dir.join("logs").join(src), &part).map_err(|e| e.to_string())?;
            std::fs::rename(&part, &target).map_err(|e| e.to_string())?;
            copied += 1;
        }
        state.logs = true;
        store_do(store, |s| s.set_import_state(export_id, &state))?;
    }
    store_do(store, |s| s.complete_import(export_id, history::now_ms()))?;
    let _ = std::fs::remove_dir_all(&dir);
    let target_name = store_do(store, |s| Ok(s.installation(&state.target).map(|i| i.name).unwrap_or_default()))?;
    Ok(Applied { target: state.target, target_name, report: state.report, recording_rows: rows, recording_events: events, logs_copied: copied, bms_records_added: bms_added, already: false })
}

/// Unfinished imports with their target's name (the installations view offers „Fortsetzen“).
pub fn open_imports(store: &Shared<Option<Store>>) -> Result<Vec<(ImportRow, String)>, String> {
    store_do(store, |s| {
        s.open_imports()?.into_iter().map(|r| Ok((r.clone(), s.installation(&r.installation).map(|i| i.name).unwrap_or_default()))).collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use openbms_proto::SerialValue;

    struct Env {
        dir: PathBuf,
        store: Shared<Option<Store>>,
        history: Shared<History>,
        logs: PathBuf,
        imports: PathBuf,
    }

    fn env(tag: &str) -> Env {
        let dir = std::env::temp_dir().join(format!("openbms-ib-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("logs")).unwrap();
        let store = Arc::new(Mutex::new(Some(Store::open(&dir.join("maintenance.sqlite")).unwrap())));
        let mut h = History::default();
        h.open(&dir.join("history.sqlite")).unwrap();
        Env { logs: dir.join("logs"), imports: dir.join("imports"), store, history: Arc::new(Mutex::new(h)), dir }
    }

    fn apply(store: &Shared<Option<Store>>, history: &Shared<History>, imports: &Path, logs_dir: &Path, export_id: &str, into: &ImportInto) -> Result<Applied, String> {
        let lock = crate::ai_access::hold_dir(imports.parent().unwrap()).unwrap();
        super::apply(store, history, imports, logs_dir, export_id, into, (&lock, &Default::default()))
    }

    fn seeded(e: &Env) -> String {
        let id = store_do(&e.store, |s| {
            let i = s.create_installation("Bank", None, vec!["serial:/dev/x".into()])?;
            s.board_seen(&i.id, 0, &SerialValue::Set { value: "SYN-1".into(), truncated: false }, &SerialValue::NoAnswer, 10)?;
            s.set_master_serial(&i.id, "SYN-1", 10)?;
            s.add_log(Some(&i.id), Some(0), "flash", None, "f_pack0.log", 20)?;
            s.add_log(Some(&i.id), Some(0), "flash", None, "gone_pack0.log", 21)?;
            Ok(i.id)
        })
        .unwrap();
        std::fs::write(e.logs.join("f_pack0.log"), b"flash log").unwrap();
        id
    }

    #[test]
    fn actual_import_target_loses_its_grant_before_insert_and_labels_change_before_log_failure() {
        use openbms_read::policy::{Policy, Scope};
        let a = env("grant-source");
        let id = seeded(&a);
        let zip = a.dir.join("out.zip");
        export(&a.store, None, &a.logs, &id, &zip, false, 1000).unwrap();
        let b = env("grant-target");
        let p = inspect(&b.store, &b.imports, &zip).unwrap();
        let lock = crate::ai_access::hold_dir(&b.dir).unwrap();
        let cache = crate::ai_live::Cache::default();
        cache.begin(1, Some("other".into()), Some(1));
        let blocked = b.dir.join("file-not-log-dir");
        std::fs::write(&blocked, b"").unwrap();
        let import = || super::apply(&b.store, &b.history, &b.imports, &blocked, &p.export_id, &ImportInto::New { copy: false }, (&lock, &cache));
        std::fs::write(b.dir.join(openbms_read::schema::POLICY_FILE), b"invalid").unwrap();
        assert_eq!(import().unwrap_err(), "ai-access-unsaved");
        assert!(store_do(&b.store, |s| s.installation(&id)).is_err());
        let policy = Policy { enabled: true, scope: Scope::Only { installations: [id.clone()].into() }, ..Policy::default() };
        crate::ai_access::write(&lock, &b.dir, &policy).unwrap();
        assert!(import().is_err());
        assert!(store_do(&b.store, |s| s.installation(&id)).is_ok());
        assert!(!crate::ai_access::current(&b.dir).scope.allows(&id));
        assert_eq!(cache.copy().label, None);
    }

    /// The settings an import brings are committed before its recording and logs: the connected installation's live
    /// layout follows them at once, also when a later step fails and the import is left to resume (review C13).
    #[test]
    fn a_committed_import_refreshes_the_live_layout_before_a_later_failure() {
        let a = env("layout-source");
        let id = seeded(&a);
        store_do(&a.store, |s| s.set_groups(&id, Some(r#"[{"name":"Tower","packs":[0]}]"#))).unwrap();
        let zip = a.dir.join("out.zip");
        export(&a.store, None, &a.logs, &id, &zip, false, 1000).unwrap();
        let b = env("layout-target");
        let p = inspect(&b.store, &b.imports, &zip).unwrap();
        let lock = crate::ai_access::hold_dir(&b.dir).unwrap();
        let cache = crate::ai_live::Cache::default();
        cache.begin(1, Some(id.clone()), Some(1));
        let blocked = b.dir.join("file-not-log-dir");
        std::fs::write(&blocked, b"").unwrap();
        assert!(super::apply(&b.store, &b.history, &b.imports, &blocked, &p.export_id, &ImportInto::New { copy: false }, (&lock, &cache)).is_err());
        assert_eq!(cache.copy().layout.map(|l| l.groups), Some(vec![vec![0]]));
    }

    #[test]
    fn export_inspect_apply_and_again() {
        let a = env("a");
        let id = seeded(&a);
        let zip = a.dir.join("out.zip");
        let ex = export(&a.store, None, &a.logs, &id, &zip, false, 1000).unwrap();
        assert_eq!((ex.logs, ex.logs_missing, ex.recording), (1, 1, false));
        assert!(!with_suffix(&zip, ".part").exists());

        let b = env("b");
        let p = inspect(&b.store, &b.imports, &zip).unwrap();
        assert_eq!((p.name.as_str(), p.boards, p.logs, p.same.is_none()), ("Bank", 1, 1, true));
        let r = apply(&b.store, &b.history, &b.imports, &b.logs, &p.export_id, &ImportInto::New { copy: false }).unwrap();
        assert_eq!((r.target.as_str(), r.logs_copied, r.already), (id.as_str(), 1, false));
        assert_eq!(std::fs::read(b.logs.join("f_pack0.log")).unwrap(), b"flash log");
        assert!(!b.imports.join(&p.export_id).exists());
        // imported endpoints are information only
        assert!(store_do(&b.store, |s| s.installation(&id)).unwrap().endpoints.is_empty());
        // the same file again: said, nothing done
        let p2 = inspect(&b.store, &b.imports, &zip).unwrap();
        assert!(p2.completed.is_some());
        assert!(apply(&b.store, &b.history, &b.imports, &b.logs, &p2.export_id, &ImportInto::Same).unwrap().already);
    }

    /// Synthetic record bytes of a history record (format 01, year 2026, `minute` set, the rest zero).
    fn rec(minute: u8) -> Vec<u8> {
        let mut r = vec![0x01, 0x07, 0xEA, 3, 9, 7, minute, 0];
        r.resize(openbms_proto::memory::RECORD_LEN, 0);
        r
    }

    #[test]
    fn the_archive_is_kept_once_per_board_and_follows_merge_and_delete() {
        let a = env("ar");
        let id = seeded(&a);
        let (r1, r2) = (rec(1), rec(2));
        store_do(&a.store, |s| {
            assert_eq!(s.add_bms_records(&id, 3, Some("SYN-3"), &[&r1, &r2], 100)?, 2);
            // the same records read again (also after the last flag changed): nothing new
            assert_eq!(s.add_bms_records(&id, 3, Some("SYN-3"), &[&r1, &r2], 200)?, 0);
            // another board at the place, and a pack without a serial: kept apart, and once each
            assert_eq!(s.add_bms_records(&id, 3, Some("SYN-4"), &[&r1], 300)?, 1);
            assert_eq!(s.add_bms_records(&id, 3, None, &[&r1], 300)?, 1);
            assert_eq!(s.add_bms_records(&id, 3, None, &[&r1], 400)?, 0);
            let packs = s.bms_archive_packs(&id)?;
            assert_eq!((packs.len(), packs[0].address, packs[0].count, packs[0].newest_read_at), (1, 3, 4, 300));
            assert_eq!(packs[0].serials.len(), 3);
            assert_eq!(s.bms_archive(&id, 3)?.first().map(|r| r.2), Some(100), "read_at of the first read stays");
            assert_eq!(s.overview(&id)?.counts.bms_records, 4);
            // merged: a record both kept stays one row
            let other = s.create_installation("Other", None, vec![])?.id;
            s.add_bms_records(&other, 3, Some("SYN-3"), &[&r1, &rec(5)], 500)?;
            s.merge(&other, &id, serde_json::Value::Null, 600)?;
            assert_eq!(s.bms_archive(&id, 3)?.len(), 5);
            s.delete_installation(&id)?;
            assert!(s.bms_archive(&id, 3)?.is_empty());
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn the_archive_travels_in_its_own_entry() {
        let a = env("ab");
        let id = seeded(&a);
        store_do(&a.store, |s| s.add_bms_records(&id, 2, Some("SYN-2"), &[&rec(1), &rec(2)], 100).map(|_| ())).unwrap();
        let zip = a.dir.join("out.zip");
        let ex = export(&a.store, None, &a.logs, &id, &zip, false, 1000).unwrap();
        assert_eq!(ex.bms_records, 2);
        let b = env("bb");
        let p = inspect(&b.store, &b.imports, &zip).unwrap();
        assert_eq!(p.bms_records, 2);
        let r = apply(&b.store, &b.history, &b.imports, &b.logs, &p.export_id, &ImportInto::New { copy: false }).unwrap();
        assert_eq!((r.bms_records_added, r.report["bms_records_added"].as_u64()), (2, Some(2)));
        assert_eq!(store_do(&b.store, |s| s.bms_archive(&id, 2)).unwrap().len(), 2);
        // back into the first computer: nothing new
        let zip2 = b.dir.join("back.zip");
        export(&b.store, None, &b.logs, &id, &zip2, false, 2000).unwrap();
        let p = inspect(&a.store, &a.imports, &zip2).unwrap();
        assert_eq!(apply(&a.store, &a.history, &a.imports, &a.logs, &p.export_id, &ImportInto::Same).unwrap().bms_records_added, 0);
        // without archived history there is no entry
        let c = env("cb");
        let idc = seeded(&c);
        let zip3 = c.dir.join("none.zip");
        assert_eq!(export(&c.store, None, &c.logs, &idc, &zip3, false, 3000).unwrap().bms_records, 0);
        let names: Vec<String> = { let mut z = zip::ZipArchive::new(std::fs::File::open(&zip3).unwrap()).unwrap(); (0..z.len()).map(|i| z.by_index(i).unwrap().name().to_string()).collect() };
        assert!(!names.contains(&BMS_HISTORY.to_string()));
    }

    #[test]
    fn a_bad_archive_row_refuses_the_import_before_anything_is_written() {
        let a = env("ba");
        let id = seeded(&a);
        let data = store_do(&a.store, |s| s.export_data(&id)).unwrap();
        let mut bad = rec(1);
        bad[0] = 0x02;
        let hexs = |b: &[u8]| b.iter().map(|x| format!("{x:02x}")).collect::<String>();
        let lines = format!("{}\n{}\n",
            serde_json::to_string(&BmsRecordData { address: 1, bms_serial: None, record: hexs(&rec(1)), read_at: 1 }).unwrap(),
            serde_json::to_string(&BmsRecordData { address: 1, bms_serial: None, record: hexs(&bad), read_at: 1 }).unwrap());
        let zip = a.dir.join("bad.zip");
        let mut w = Writer::create(&zip).unwrap();
        w.add(INSTALLATION, &serde_json::to_vec_pretty(&data).unwrap()[..]).unwrap();
        w.add(BMS_HISTORY, lines.as_bytes()).unwrap();
        w.finish("test", "exp-bad-0001", 1, &id).unwrap();
        let b = env("bab");
        assert!(inspect(&b.store, &b.imports, &zip).unwrap_err().starts_with("bundle-manifest"));
        assert!(store_do(&b.store, |s| s.installations()).unwrap().is_empty());
        // an address beyond the bus is refused as well
        assert!(BmsRecordData { address: 22, bms_serial: None, record: hexs(&rec(1)), read_at: 1 }.checked().is_err());
        // a host time no date can show is refused too (the BMS clock inside the record may be anything)
        assert!(BmsRecordData { address: 1, bms_serial: None, record: hexs(&rec(1)), read_at: i64::MAX }.checked().is_err());
        assert!(BmsRecordData { address: 1, bms_serial: None, record: hexs(&rec(1)), read_at: -1 }.checked().is_err());
    }

    #[test]
    fn a_resumed_import_keeps_its_target_and_copies_once() {
        let a = env("ra");
        let id = seeded(&a);
        let zip = a.dir.join("out.zip");
        export(&a.store, None, &a.logs, &id, &zip, false, 1000).unwrap();
        let b = env("rb");
        let p = inspect(&b.store, &b.imports, &zip).unwrap();
        // the store step done, then the app stopped
        let dir = b.imports.join(&p.export_id);
        let data = read_data(&dir).unwrap();
        let m = bundle::recheck(&dir).unwrap();
        let bh: BTreeMap<String, String> = m.files.iter().filter_map(|(n, f)| Some((n.strip_prefix("logs/")?.to_string(), f.sha256.clone()))).collect();
        store_do(&b.store, |s| s.import_maint(&data, &p.export_id, &manifest_sha(&dir).unwrap(), &ImportInto::New { copy: false }, &ImportPlan { before_create: &|_| Ok(()), bundle_hash: &bh, disk: &|_| None }, 5))
            .unwrap();
        assert_eq!(open_imports(&b.store).unwrap().len(), 1);
        // resumed with another choice: the stored target wins
        let r = apply(&b.store, &b.history, &b.imports, &b.logs, &p.export_id, &ImportInto::New { copy: true }).unwrap();
        assert_eq!(r.target, id);
        assert!(open_imports(&b.store).unwrap().is_empty());
        assert_eq!(store_do(&b.store, |s| s.installations()).unwrap().len(), 1);
    }

    #[test]
    fn a_deleted_installation_can_be_restored_from_its_file() {
        let a = env("da");
        let id = seeded(&a);
        let zip = a.dir.join("out.zip");
        export(&a.store, None, &a.logs, &id, &zip, false, 1000).unwrap();
        let p = inspect(&a.store, &a.imports, &zip).unwrap();
        apply(&a.store, &a.history, &a.imports, &a.logs, &p.export_id, &ImportInto::Same).unwrap();
        a.history.lock().unwrap().clear(Some(&id)).unwrap();
        store_do(&a.store, |s| s.delete_installation(&id)).unwrap();
        let p = inspect(&a.store, &a.imports, &zip).unwrap();
        assert!(p.completed.is_none());
        let r = apply(&a.store, &a.history, &a.imports, &a.logs, &p.export_id, &ImportInto::New { copy: false }).unwrap();
        assert_eq!((r.target.as_str(), r.target_name.as_str(), r.already), (id.as_str(), "Bank", false));
    }

    #[test]
    fn an_import_that_cannot_complete_can_be_given_up() {
        let a = env("ga");
        let id = seeded(&a);
        let zip = a.dir.join("out.zip");
        export(&a.store, None, &a.logs, &id, &zip, false, 1000).unwrap();
        let b = env("gb");
        let p = inspect(&b.store, &b.imports, &zip).unwrap();
        let dir = b.imports.join(&p.export_id);
        let data = read_data(&dir).unwrap();
        store_do(&b.store, |s| s.import_maint(&data, &p.export_id, &manifest_sha(&dir).unwrap(), &ImportInto::New { copy: false }, &ImportPlan { before_create: &|_| Ok(()), bundle_hash: &BTreeMap::from([("f_pack0.log".to_string(), "x".to_string())]), disk: &|_| None }, 5)).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(apply(&b.store, &b.history, &b.imports, &b.logs, &p.export_id, &ImportInto::Same).unwrap_err().starts_with("bundle-missing"));
        assert_eq!(store_do(&b.store, |s| s.delete_installation(&id)).unwrap_err(), "installation-busy");
        abandon(&b.store, &b.imports, &p.export_id).unwrap();
        store_do(&b.store, |s| s.delete_installation(&id)).unwrap();
    }

    #[test]
    fn previews_leave_no_unpacked_copies_behind() {
        let a = env("ca");
        let id = seeded(&a);
        let zip = a.dir.join("out.zip");
        export(&a.store, None, &a.logs, &id, &zip, false, 1000).unwrap();
        let b = env("cb");
        let p = inspect(&b.store, &b.imports, &zip).unwrap();
        discard(&b.store, &b.imports, &p.export_id).unwrap();
        assert_eq!(std::fs::read_dir(&b.imports).unwrap().count(), 0);
        // a crash after a preview: the next preview cleans up
        std::fs::create_dir_all(b.imports.join("exp-stale")).unwrap();
        let p = inspect(&b.store, &b.imports, &zip).unwrap();
        let left: Vec<String> = std::fs::read_dir(&b.imports).unwrap().filter_map(|e| e.ok()?.file_name().into_string().ok()).collect();
        assert_eq!(left, vec![p.export_id.clone()]);
        apply(&b.store, &b.history, &b.imports, &b.logs, &p.export_id, &ImportInto::New { copy: false }).unwrap();
        // already imported: the preview keeps nothing
        inspect(&b.store, &b.imports, &zip).unwrap();
        assert_eq!(std::fs::read_dir(&b.imports).unwrap().count(), 0);
    }

    #[test]
    fn a_log_name_taken_here_gets_another_name() {
        let a = env("la");
        let id = seeded(&a);
        let zip = a.dir.join("out.zip");
        export(&a.store, None, &a.logs, &id, &zip, false, 1000).unwrap();
        let b = env("lb");
        std::fs::write(b.logs.join("f_pack0.log"), b"another bank's log").unwrap();
        let p = inspect(&b.store, &b.imports, &zip).unwrap();
        apply(&b.store, &b.history, &b.imports, &b.logs, &p.export_id, &ImportInto::New { copy: false }).unwrap();
        assert_eq!(std::fs::read(b.logs.join("f_pack0.log")).unwrap(), b"another bank's log");
        let renamed: Vec<String> = std::fs::read_dir(&b.logs).unwrap().filter_map(|e| e.ok()?.file_name().into_string().ok()).filter(|n| n.contains("-imp-")).collect();
        assert_eq!(renamed.len(), 1);
        assert_eq!(std::fs::read(b.logs.join(&renamed[0])).unwrap(), b"flash log");
    }

    #[test]
    fn the_recording_goes_along_when_asked() {
        let a = env("hra");
        let id = seeded(&a);
        let hp = a.dir.join("history.sqlite");
        {
            let db = rusqlite::Connection::open(&hp).unwrap();
            db.execute("INSERT INTO sessions(site, bus, source) VALUES(?1, 'can', 'live')", [&id]).unwrap();
            let s = db.last_insert_rowid();
            db.execute("INSERT INTO events(session, pack, key, severity, start, end) VALUES(?1, 0, 'alarm.x', 'alarm', 5, NULL)", [s]).unwrap();
        }
        let zip = a.dir.join("out.zip");
        assert!(export(&a.store, Some(&hp), &a.logs, &id, &zip, true, 1000).unwrap().recording);
        let b = env("hrb");
        let p = inspect(&b.store, &b.imports, &zip).unwrap();
        assert!(p.recording_bytes.is_some());
        let r = apply(&b.store, &b.history, &b.imports, &b.logs, &p.export_id, &ImportInto::New { copy: false }).unwrap();
        assert_eq!(r.recording_events, 1);
    }

    #[test]
    fn a_backup_restores_again_after_the_recording_was_cleared() {
        let a = env("rca");
        let id = seeded(&a);
        {
            let mut h = a.history.lock().unwrap();
            h.set_settings(history::Settings { enabled: true, ..Default::default() }).unwrap();
            h.connected(&id, "can");
            for i in 0..3 {
                h.pack(1000 + i * 1000, 0, &serde_json::json!({ "address": 0, "telemetry": { "cell_voltages": [3.30], "current": 1.0 } }));
            }
        }
        let zip = a.dir.join("out.zip");
        let ex = export(&a.store, Some(&a.dir.join("history.sqlite")), &a.logs, &id, &zip, true, 5000).unwrap();
        // the result names the rows and span the export itself read
        assert!(ex.recording);
        assert_eq!((ex.recorded_rows, ex.recorded_from, ex.recorded_to), (3, Some(1000), Some(3000)));
        let b = env("rcb");
        let p = inspect(&b.store, &b.imports, &zip).unwrap();
        let first = apply(&b.store, &b.history, &b.imports, &b.logs, &p.export_id, &ImportInto::New { copy: false }).unwrap();
        assert!(first.recording_rows > 0);
        // the user clears the recording, then restores the same backup
        b.history.lock().unwrap().clear(Some(&id)).unwrap();
        store_do(&b.store, |s| s.forget_completed_imports(Some(&id))).unwrap();
        let p2 = inspect(&b.store, &b.imports, &zip).unwrap();
        let again = apply(&b.store, &b.history, &b.imports, &b.logs, &p2.export_id, &ImportInto::Same).unwrap();
        assert!(!again.already);
        assert_eq!(again.recording_rows, first.recording_rows);
    }

    #[test]
    fn the_balancing_bits_go_through_the_zip() {
        let a = env("bza");
        let id = seeded(&a);
        {
            let mut h = a.history.lock().unwrap();
            h.set_settings(history::Settings { enabled: true, ..Default::default() }).unwrap();
            h.connected(&id, "can");
            let answer = |bits: Option<u32>| {
                serde_json::json!({ "address": 0, "telemetry": { "cell_voltages": [3.30, 3.31], "current": 2.0 },
                  "status": bits.map(|b| serde_json::json!({ "alarms": [], "balancing": b })) })
            };
            for (i, bits) in [Some(0b100_0100), Some(0), None].into_iter().enumerate() {
                h.pack(1000 + i as i64 * 1000, 0, &answer(bits));
            }
        }
        let zip = a.dir.join("out.zip");
        assert!(export(&a.store, Some(&a.dir.join("history.sqlite")), &a.logs, &id, &zip, true, 5000).unwrap().recording);
        let b = env("bzb");
        let p = inspect(&b.store, &b.imports, &zip).unwrap();
        apply(&b.store, &b.history, &b.imports, &b.logs, &p.export_id, &ImportInto::New { copy: false }).unwrap();
        let db = history::reader(&b.dir.join("history.sqlite")).unwrap();
        type BalRow = (i64, Option<i64>, Option<i64>, Option<i64>);
        let rows: Vec<BalRow> = db
            .prepare("SELECT t, balancing, bal_rows, bal_n FROM pack ORDER BY t")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(rows, vec![(1000, Some(0b100_0100), Some(1), Some(1)), (2000, Some(0), Some(0), Some(1)), (3000, None, None, None)]);
    }

    /// The step 5 columns of every pack and master row: resolution, counts, port voltage, last values, DVL and flags.
    fn state_columns(path: &std::path::Path) -> Vec<Vec<Option<i64>>> {
        let db = history::reader(path).unwrap();
        let mut out: Vec<Vec<Option<i64>>> = db
            .prepare("SELECT t, res, sw_n, sw_dis, sw_chg, sw_lim, sw_heat, st_n, st_dis, st_chg, st_standby, st_off, port_sum, port_n, full_last, soh_last, e_chg_last, e_dis_last, full_t, soh_t, e_chg_t, e_dis_t FROM pack ORDER BY t")
            .unwrap()
            .query_map([], |r| (0..22).map(|i| r.get(i)).collect::<rusqlite::Result<Vec<Option<i64>>>>())
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        out.extend(
            db.prepare("SELECT t, res, dvl_sum, dvl_n, sf_n, sf_chg_ok, sf_dis_ok, sf_fault FROM system ORDER BY t")
                .unwrap()
                .query_map([], |r| (0..8).map(|i| r.get(i)).collect::<rusqlite::Result<Vec<Option<i64>>>>())
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap(),
        );
        out
    }

    #[test]
    fn the_state_columns_go_through_the_zip() {
        let a = env("sza");
        let id = seeded(&a);
        {
            let mut h = a.history.lock().unwrap();
            h.set_settings(history::Settings { enabled: true, ..Default::default() }).unwrap();
            h.connected(&id, "can");
            h.pack(1000, 0, &serde_json::json!({ "address": 0, "telemetry": { "cell_voltages": [3.30], "current": 2.0, "port_voltage": 53.1, "full_capacity_ah": 280.0, "soh": 99.0,
                "energy_charged_kwh": 12.3, "energy_discharged_kwh": null }, "status": { "alarms": [], "switch_state": 3, "system_status": 2 } }));
            h.pack(2000, 0, &serde_json::json!({ "address": 0, "telemetry": { "cell_voltages": [3.30], "current": 2.0 }, "status": null }));
            h.system(1500, &serde_json::json!({ "values": { "current": 2.0, "discharge_voltage_limit": 44.8, "charge_allowed": true, "discharge_allowed": false, "pack_communication_fault": false } }));
        }
        let before = state_columns(&a.dir.join("history.sqlite"));
        assert_eq!(before[0][1..4], [Some(0), Some(1), Some(1)]);
        let zip = a.dir.join("out.zip");
        assert!(export(&a.store, Some(&a.dir.join("history.sqlite")), &a.logs, &id, &zip, true, 5000).unwrap().recording);
        let b = env("szb");
        let p = inspect(&b.store, &b.imports, &zip).unwrap();
        apply(&b.store, &b.history, &b.imports, &b.logs, &p.export_id, &ImportInto::New { copy: false }).unwrap();
        assert_eq!(state_columns(&b.dir.join("history.sqlite")), before);
    }
}
