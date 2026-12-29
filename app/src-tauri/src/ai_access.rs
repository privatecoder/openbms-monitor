//! The "AI access (MCP)" section: the consent file `ai-access.json` (written only here, atomically: temp file in the
//! same folder, fsync, rename), the label → name mapping the user needs to tell the LLM which installation is which,
//! the executable for the client snippet, and the self-check (`--mcp --check`, the client's exact path).
//!
//! Grants follow installations: a deleted or merged-away installation loses its grant before its rows go (a failed write
//! refuses the delete), a merge never carries one over, and an import clears any grant of the id it creates. All of it
//! runs under one lock (`hold`): a save checks the existing installations and writes the file without a delete or import
//! in between, and every change is a read-modify-write of the file under that lock.

use crate::{maint, AppState};
use openbms_read::policy::{self, Policy, Scope};
use serde::Serialize;
use std::path::{Path, PathBuf};
use tauri::{AppHandle, Manager};

fn data_dir(app: &AppHandle) -> Result<PathBuf, String> {
    app.path().app_data_dir().map_err(|e| e.to_string())
}

/// The policy now (off when the file is missing or invalid).
pub fn current(dir: &Path) -> Policy {
    policy::current(openbms_read::db::DataRoot::at(dir).as_ref())
}

static LIFECYCLE: std::sync::Mutex<()> = std::sync::Mutex::new(());
pub(crate) const LOCK_FILE: &str = "ai-access.lock";

/// The policy lock, held across a save (check + write) and across an installation's delete, merge or import: the
/// thread lock of this app and an exclusive lock on `ai-access.lock` in the data folder, so a second app running at
/// the same time waits as well.
pub struct Held {
    _thread: std::sync::MutexGuard<'static, ()>,
    file: std::fs::File,
    dir: PathBuf,
}

pub fn hold_dir(dir: &Path) -> Result<Held, String> {
    let thread = LIFECYCLE.lock().unwrap_or_else(|e| e.into_inner());
    let file = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(dir.join(LOCK_FILE)).map_err(|e| e.to_string())?;
    file.lock().map_err(|e| e.to_string())?;
    Ok(Held { _thread: thread, file, dir: dir.to_owned() })
}

/// `hold_dir` for a command: no lock, no change (fail closed).
pub fn hold(app: Option<&AppHandle>) -> Result<Held, maint::MaintError> {
    let dir = app.ok_or_else(|| maint::refused("ai-access-unsaved")).and_then(|a| data_dir(a).map_err(|_| maint::refused("ai-access-unsaved")))?;
    hold_dir(&dir).map_err(|_| maint::refused("ai-access-unsaved"))
}

/// Write the policy atomically (under the lock); the folder must exist (the app created it at start).
pub fn write(_held: &Held, dir: &Path, p: &Policy) -> Result<(), String> {
    use std::io::Write;
    let path = dir.join(openbms_read::schema::POLICY_FILE);
    let tmp = dir.join(format!("{}.{}.tmp", openbms_read::schema::POLICY_FILE, std::process::id()));
    let mut f = std::fs::File::create(&tmp).map_err(|e| e.to_string())?;
    f.write_all(p.to_json().as_bytes()).map_err(|e| e.to_string())?;
    f.sync_all().map_err(|e| e.to_string())?;
    drop(f);
    std::fs::rename(&tmp, &path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        e.to_string()
    })
}

/// What the user may store: grants only for installations that exist, SQL only under the unrestricted scope.
pub fn normalized(mut p: Policy, existing: &[String]) -> Policy {
    p.version = policy::VERSION;
    if let Scope::Only { installations } = &mut p.scope {
        installations.retain(|i| existing.contains(i));
        p.sql = false;
    }
    p
}

/// The installation goes (deleted, merged into another) or comes back by import: no grant for its id. Read and written
/// under the lock. A file that cannot be read blocks the change.
pub fn revoke(held: &Held, dir: &Path, installation: &str) -> Result<(), String> {
    // an existing file that cannot be read is no proof that there is no grant: refuse
    let p = policy::for_change(dir).map_err(|_| "policy unreadable".to_string())?;
    let without = p.without(installation);
    if without != p {
        write(held, dir, &without)?;
    }
    Ok(())
}

impl Held {
    pub fn revoke(&self, id: &str) -> Result<(), maint::MaintError> {
        revoke(self, &self.dir, id).map_err(|_| maint::refused("ai-access-unsaved"))
    }

    /// The lock file's modification time invalidates positional labels in other GUI processes.
    /// Always drop the local label immediately, even when the shared timestamp cannot be set.
    pub fn positions_changed(&self, cache: &crate::ai_live::Cache) {
        if self.file.set_modified(std::time::SystemTime::now()).is_err() {
            eprintln!("ai access: could not signal a change of installation positions");
        }
        cache.relabel();
        cache.sync_labels(&self.dir);
    }
}

#[derive(Serialize, Debug, PartialEq)]
pub struct Label {
    pub label: String,
    pub id: String,
    pub name: String,
    pub archived: bool,
}

/// Why no client snippet can be offered (macOS: a translocated or mounted app moves on the next start).
pub fn snippet_refusal(exe: &Path) -> Option<&'static str> {
    let s = exe.to_string_lossy();
    (cfg!(target_os = "macos") && (s.contains("/AppTranslocation/") || s.starts_with("/Volumes/"))).then_some("move-to-applications")
}

#[derive(Serialize)]
pub struct AccessView {
    policy: Policy,
    labels: Vec<Label>,
    /// the installation data could not be read: only switching off (or narrowing) can be saved now
    labels_unavailable: bool,
    executable: Option<String>,
    executable_refused: Option<&'static str>,
}

fn view(app: &AppHandle, state: &AppState) -> Result<AccessView, maint::MaintError> {
    let dir = data_dir(app).map_err(maint::store_err)?;
    // the policy shows without the store too, so access can always be switched off
    let insts = maint::with_store(state, |s| s.installations()).ok();
    let labels = insts
        .iter()
        .flatten()
        .enumerate()
        .map(|(i, x)| Label { label: openbms_read::sanitize::installation_label(i + 1), id: x.id.clone(), name: x.name.clone(), archived: x.archived })
        .collect();
    let exe = std::env::current_exe().ok();
    let refused = exe.as_deref().and_then(snippet_refusal);
    Ok(AccessView { policy: current(&dir), labels, labels_unavailable: insts.is_none(), executable: exe.filter(|_| refused.is_none()).map(|e| e.display().to_string()), executable_refused: refused })
}

/// What may be saved without the installation list: only a policy that widens nothing (access off, or the same or a
/// narrower scope with no new switch on).
pub fn narrows(new: &Policy, old: &Policy) -> bool {
    !new.enabled || (old.enabled && old.scope.covers(&new.scope) && (!new.full_serials || old.full_serials) && (!new.sql || old.sql))
}

// Policy operations and installation lifecycle commands may wait for the other GUI's file lock.
// Keep both that wait and listener shutdown off the async runtime threads.
pub(crate) async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T, maint::MaintError> + Send + 'static) -> Result<T, maint::MaintError> {
    tauri::async_runtime::spawn_blocking(f).await.map_err(|e| maint::store_err(e.to_string()))?
}

#[tauri::command]
pub async fn ai_access(app: AppHandle) -> Result<AccessView, maint::MaintError> {
    blocking(move || view(&app, &app.state::<AppState>())).await
}

/// A stale form may only turn access off. Keep the current scope and switches in that case,
/// so a later enable cannot silently restore a revoked installation.
fn checked_edit(_held: &Held, dir: &Path, expected: &Policy, next: Policy) -> Result<Policy, maint::MaintError> {
    let old = policy::for_change(dir).map_err(|_| maint::refused("ai-access-unsaved"))?;
    if &old == expected {
        return Ok(next);
    }
    if expected.enabled && !next.enabled {
        return Ok(Policy { enabled: false, ..old });
    }
    Err(maint::refused("ai-access-changed"))
}

#[tauri::command]
pub async fn set_ai_access(app: AppHandle, expected: Policy, policy: Policy) -> Result<AccessView, maint::MaintError> {
    blocking(move || {
        let state = app.state::<AppState>();
        let dir = data_dir(&app).map_err(maint::store_err)?;
        {
            let held = hold_dir(&dir).map_err(maint::store_err)?;
            let policy = checked_edit(&held, &dir, &expected, policy)?;
            let next = match maint::with_store(&state, |s| s.installations()) {
                Ok(list) => normalized(policy, &list.into_iter().map(|i| i.id).collect::<Vec<_>>()),
                Err(_) if !policy.enabled || narrows(&policy, &expected) => policy,
                Err(e) => return Err(e),
            };
            write(&held, &dir, &next).map_err(maint::store_err)?;
        }
        policy_changed(&app);
        view(&app, &state)
    }).await
}

/// The live endpoint serves while access is on; called at start and after every policy change.
pub fn policy_changed(app: &AppHandle) {
    let Ok(data) = data_dir(app) else { return };
    crate::ai_live::serve_while(app.state::<AppState>().ai_live.clone(), data);
}

/// The check: run this executable with `--mcp --check` (real MCP framing to itself) and hand over its codes.
#[tauri::command]
pub async fn ai_access_check(app: AppHandle) -> Result<serde_json::Value, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    tauri::async_runtime::spawn_blocking(move || {
        use std::io::Read;
        // A listener that exited between saves gets another chance before this probe.
        policy_changed(&app);
        let mut child = std::process::Command::new(exe)
            .args(["--mcp", "--check"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(|e| e.to_string())?;
        let mut stdout = child.stdout.take().ok_or("check-failed")?;
        // the check bounds itself (about 25 s); this bounds the wait for it
        let reader = std::thread::spawn(move || {
            let mut out = vec![];
            let _ = stdout.read_to_end(&mut out);
            out
        });
        openbms_read::mcp::check::reap(&mut child, std::time::Duration::from_secs(40));
        let out = reader.join().unwrap_or_default();
        serde_json::from_slice(&out).map_err(|_| "check-failed".to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("openbms-ai-access-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn only(ids: &[&str]) -> Scope {
        Scope::Only { installations: ids.iter().map(|s| s.to_string()).collect() }
    }

    #[test]
    fn the_file_is_replaced_atomically_and_read_back() {
        let d = dir("write");
        assert_eq!(current(&d), Policy::default(), "missing = off");
        let p = Policy { enabled: true, ..Policy::default() };
        write(&hold_dir(&d).unwrap(), &d, &p).unwrap();
        assert_eq!(current(&d), p);
        let names: Vec<String> = std::fs::read_dir(&d).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).filter(|n| n != LOCK_FILE).collect();
        assert_eq!(names, vec!["ai-access.json".to_string()], "no temp file left");
    }

    #[test]
    fn a_deleted_installation_loses_its_grant_and_is_not_granted_again() {
        let d = dir("revoke");
        let h = hold_dir(&d).unwrap();
        write(&h, &d, &Policy { enabled: true, scope: only(&["a", "b"]), ..Policy::default() }).unwrap();
        revoke(&h, &d, "a").unwrap();
        assert_eq!(current(&d).scope, only(&["b"]));
        // an import that re-creates "a" changes nothing about the grants
        assert!(!current(&d).scope.allows("a"));
        // the unrestricted scope has no grant to remove
        write(&h, &d, &Policy { enabled: true, ..Policy::default() }).unwrap();
        revoke(&h, &d, "a").unwrap();
        assert_eq!(current(&d).scope, Scope::all());
    }

    #[test]
    fn stored_grants_are_for_existing_installations_and_sql_needs_the_full_scope() {
        let p = normalized(Policy { enabled: true, sql: true, scope: only(&["a", "gone"]), ..Policy::default() }, &["a".to_string()]);
        assert_eq!(p.scope, only(&["a"]));
        assert!(!p.sql);
        let p = normalized(Policy { enabled: true, sql: true, ..Policy::default() }, &[]);
        assert!(p.sql);
    }

    #[test]
    fn without_the_store_only_switching_off_or_narrowing_is_saved() {
        let on = Policy { enabled: true, ..Policy::default() };
        assert!(narrows(&Policy::default(), &on), "off always");
        assert!(narrows(&Policy { scope: only(&["a"]), ..on.clone() }, &on), "narrower");
        assert!(!narrows(&on, &Policy::default()), "switching on needs the store");
        assert!(!narrows(&Policy { full_serials: true, ..on.clone() }, &on));
        assert!(!narrows(&on, &Policy { scope: only(&["a"]), ..on.clone() }), "wider");
    }

    /// A failed write refuses the revoke (the caller then refuses its delete): the grant is never left behind silently.
    #[cfg(unix)]
    #[test]
    fn a_revoke_that_cannot_be_written_fails() {
        use std::os::unix::fs::PermissionsExt;
        let d = dir("revoke-fails");
        let h = hold_dir(&d).unwrap();
        write(&h, &d, &Policy { enabled: true, scope: only(&["a"]), ..Policy::default() }).unwrap();
        std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o500)).unwrap();
        let r = revoke(&h, &d, "a");
        std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(r.is_err());
        assert!(current(&d).scope.allows("a"), "unchanged, and the delete is refused");
    }

    /// An existing policy that cannot be read is never taken for "no grant": the revoke (and so the delete) is refused.
    #[test]
    fn an_unreadable_policy_refuses_the_revoke() {
        let d = dir("revoke-unreadable");
        std::fs::write(d.join("ai-access.json"), "{\"version\":2}").unwrap();
        let h = hold_dir(&d).unwrap();
        assert!(revoke(&h, &d, "a").is_err(), "a newer layout");
        std::fs::write(d.join("ai-access.json"), "{ broken").unwrap();
        assert!(revoke(&h, &d, "a").is_err(), "unparsable");
        std::fs::remove_file(d.join("ai-access.json")).unwrap();
        assert!(revoke(&h, &d, "a").is_ok(), "no file: nothing to remove");
    }

    #[test]
    fn blocking_policy_job_runs_off_the_command_thread() {
        let command = std::thread::current().id();
        let worker = tauri::async_runtime::block_on(blocking(|| Ok(std::thread::current().id()))).unwrap();
        assert_ne!(command, worker);
    }

    #[test]
    fn stale_form_cannot_restore_revoked_grants_or_undo_disable() {
        let d = dir("stale");
        let held = hold_dir(&d).unwrap();
        let form = Policy { enabled: true, scope: only(&["a"]), ..Policy::default() };
        write(&held, &d, &form).unwrap();
        revoke(&held, &d, "a").unwrap();
        let edit = Policy { full_serials: true, ..form.clone() };
        assert!(checked_edit(&held, &d, &form, edit.clone()).is_err());
        let off = checked_edit(&held, &d, &form, Policy { enabled: false, ..form.clone() }).unwrap();
        assert!(!off.enabled && !off.scope.allows("a"));
        write(&held, &d, &off).unwrap();
        assert!(checked_edit(&held, &d, &form, edit).is_err());
        assert_eq!(current(&d), off);
    }

    #[test]
    fn a_second_writer_waits_for_the_lock_file() {
        let d = dir("two-writers");
        let other = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(d.join(LOCK_FILE)).unwrap();
        other.lock().unwrap();
        let d2 = d.clone();
        let t = std::thread::spawn(move || {
            let started = std::time::Instant::now();
            let h = hold_dir(&d2).unwrap();
            drop(h);
            started.elapsed()
        });
        std::thread::sleep(std::time::Duration::from_millis(300));
        other.unlock().unwrap();
        assert!(t.join().unwrap() >= std::time::Duration::from_millis(250));
    }

    #[test]
    fn a_translocated_app_gets_no_snippet() {
        if cfg!(target_os = "macos") {
            assert_eq!(snippet_refusal(Path::new("/private/var/folders/x/AppTranslocation/y/OpenBMS Monitor.app/Contents/MacOS/openbms-monitor")), Some("move-to-applications"));
            assert_eq!(snippet_refusal(Path::new("/Volumes/OpenBMS Monitor/OpenBMS Monitor.app/Contents/MacOS/openbms-monitor")), Some("move-to-applications"));
        }
        assert_eq!(snippet_refusal(Path::new("/Applications/OpenBMS Monitor.app/Contents/MacOS/openbms-monitor")), None);
    }

    /// The reader's copy of the release names equals what the flash crate knows.
    #[test]
    fn the_readers_release_names_are_the_flash_crates() {
        let mut known: Vec<&str> = openbms_flash::known::RELEASES.iter().map(|r| r.name).chain(openbms_flash::known::PATCH_BUILDS.iter().map(|b| b.name)).collect();
        let mut copy = openbms_read::catalog::RELEASES.to_vec();
        known.sort();
        copy.sort();
        assert_eq!(copy, known);
    }

    /// The reader's build catalog equals the flash crate's listed builds field for field, in order.
    #[test]
    fn the_readers_builds_are_the_flash_crates() {
        let ours: Vec<_> = openbms_read::catalog::BUILDS.iter().map(|b| (b.name, b.format, b.base, b.patch, b.patch_rev, b.build_id, b.flags, b.read_caps)).collect();
        let theirs: Vec<_> = openbms_flash::known::PATCH_BUILDS.iter().map(|b| (b.name, b.ext_format, b.base, b.patch, b.patch_rev, b.build_id, b.flags, b.read_caps)).collect();
        assert_eq!(ours, theirs);
        // the tuple match is the flash crate's
        for b in openbms_flash::known::PATCH_BUILDS {
            assert_eq!(openbms_read::catalog::listed(b.ext_format, b.base, b.patch, b.build_id).map(|x| x.name), Some(b.name));
        }
    }
}
