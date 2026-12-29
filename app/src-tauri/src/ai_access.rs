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
use tauri::{AppHandle, Manager, State};

fn data_dir(app: &AppHandle) -> Result<PathBuf, String> {
    app.path().app_data_dir().map_err(|e| e.to_string())
}

/// The policy now (off when the file is missing or invalid).
pub fn current(dir: &Path) -> Policy {
    policy::current(openbms_read::db::DataRoot::at(dir).as_ref())
}

static LIFECYCLE: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// The policy lock, held across a save (check + write) and across an installation's delete, merge or import.
pub struct Held(#[allow(dead_code)] std::sync::MutexGuard<'static, ()>);

pub fn hold() -> Held {
    Held(LIFECYCLE.lock().unwrap_or_else(|e| e.into_inner()))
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
/// under the lock; a file that cannot be read stays off (nothing to remove).
pub fn revoke(held: &Held, dir: &Path, installation: &str) -> Result<(), String> {
    let p = current(dir);
    let without = p.without(installation);
    if without != p {
        write(held, dir, &without)?;
    }
    Ok(())
}

/// `revoke` before an installation's rows change: on failure the caller refuses its operation (fail closed).
pub fn revoke_in(held: &Held, app: Option<&AppHandle>, installation: &str) -> Result<(), maint::MaintError> {
    let dir = app.ok_or_else(|| maint::refused("ai-access-unsaved")).and_then(|a| data_dir(a).map_err(|_| maint::refused("ai-access-unsaved")))?;
    revoke(held, &dir, installation).map_err(|e| {
        eprintln!("ai access: grant not removed: {e}");
        maint::refused("ai-access-unsaved")
    })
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

#[tauri::command]
pub async fn ai_access(app: AppHandle, state: State<'_, AppState>) -> Result<AccessView, maint::MaintError> {
    view(&app, &state)
}

#[tauri::command]
pub async fn set_ai_access(app: AppHandle, state: State<'_, AppState>, policy: Policy) -> Result<AccessView, maint::MaintError> {
    let dir = data_dir(&app).map_err(maint::store_err)?;
    {
        // the check of the existing installations and the write without a delete or import in between
        let held = hold();
        let next = match maint::with_store(&state, |s| s.installations()) {
            Ok(list) => normalized(policy, &list.into_iter().map(|i| i.id).collect::<Vec<_>>()),
            // without the store: switching off and narrowing only (never a grant that might name a deleted id)
            Err(_) if narrows(&policy, &current(&dir)) => Policy { version: openbms_read::policy::VERSION, ..policy },
            Err(e) => return Err(e),
        };
        write(&held, &dir, &next).map_err(maint::store_err)?;
    }
    policy_changed(&app);
    view(&app, &state)
}

/// The live endpoint serves while access is on; called at start and after every policy change.
pub fn policy_changed(app: &AppHandle) {
    let Ok(data) = data_dir(app) else { return };
    let on = current(&data).enabled;
    crate::ai_live::serve_while(on, app.state::<AppState>().ai_live.clone(), data);
}

/// The check: run this executable with `--mcp --check` (real MCP framing to itself) and hand over its codes.
#[tauri::command]
pub async fn ai_access_check() -> Result<serde_json::Value, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    tauri::async_runtime::spawn_blocking(move || {
        use std::io::Read;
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
        write(&hold(), &d, &p).unwrap();
        assert_eq!(current(&d), p);
        let names: Vec<String> = std::fs::read_dir(&d).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        assert_eq!(names, vec!["ai-access.json".to_string()], "no temp file left");
    }

    #[test]
    fn a_deleted_installation_loses_its_grant_and_is_not_granted_again() {
        let d = dir("revoke");
        let h = hold();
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
        let h = hold();
        write(&h, &d, &Policy { enabled: true, scope: only(&["a"]), ..Policy::default() }).unwrap();
        std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o500)).unwrap();
        let r = revoke(&h, &d, "a");
        std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(r.is_err());
        assert!(current(&d).scope.allows("a"), "unchanged, and the delete is refused");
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
}
