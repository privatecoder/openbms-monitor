//! What runs `notify.rs` in the app: the connection's begin and end, the poll thread's answers and rounds, a ticker for
//! the lost connection, the wording from the UI, and the OS notification (`tauri-plugin-notification`; the OS asks for
//! permission on first use, a click brings the window to the front).

use crate::notify::{self, Note, Reading, Settings, Texts};
use crate::{bank, history::now_ms, link_now, maint, AppState};
use openbms_proto::{Status, Telemetry};
use serde::Serialize;
use std::time::Duration;
use tauri::{AppHandle, Manager, State};
use tauri_plugin_notification::NotificationExt;

/// A new connection (generation `gen`): its installation's name and settings.
/// The settings are read under the engine's lock (engine, then store, as `settings_changed`), so a change made while
/// the connect runs is never undone by a value read before it.
pub(crate) fn begin(state: &AppState, gen: u64, installation: Option<&str>) {
    if let Ok(mut n) = state.notify.lock() {
        let (name, settings) = installation
            .and_then(|id| maint::with_store(state, |s| Ok((s.installation(id)?.name, Settings::parse(s.notifications(id)?.as_deref())))).ok())
            .unwrap_or_default();
        if let Some(i) = installation {
            state.ai_live.notify_enabled(Some(gen), i, settings.enabled);
        }
        n.begin(gen, installation.map(Into::into), name, settings);
    }
}

/// The connection ended; `lost`: the link died and the UI reconnects (the lost watch goes on).
pub(crate) fn end(state: &AppState, lost: bool) {
    if let Ok(mut n) = state.notify.lock() {
        n.end(lost);
    }
}

/// A change of `installation`'s settings: what is stored when it is applied goes to the engine and the live state, both
/// under the engine's lock, so changes applied in another order than they were stored still end with the last one
/// (`text`: what the caller stored, used only when the store cannot be read).
pub(crate) fn settings_changed(state: &AppState, installation: &str, text: Option<&str>) {
    let Ok(mut n) = state.notify.lock() else { return };
    let settings = match maint::with_store(state, |s| s.notifications(installation)) {
        Ok(stored) => Settings::parse(stored.as_deref()),
        Err(_) => Settings::parse(text),
    };
    state.ai_live.notify_enabled(None, installation, settings.enabled);
    n.set_settings(installation, settings);
}

/// The stored settings of `installation` changed by a merge or an import: the connection uses them from now on.
pub(crate) fn reload(state: &AppState, installation: &str) {
    if let Ok(text) = maint::with_store(state, |s| s.notifications(installation)) {
        settings_changed(state, installation, text.as_deref());
    }
}

/// One poll of `address` on connection `gen`, as fresh as it came.
pub(crate) fn answer(state: &AppState, gen: u64, address: u8, t: Option<&Telemetry>, s: Option<&Status>) {
    let check = bank::notify_check(state, gen, address);
    let reading = Reading::of(t, s);
    if let Ok(mut n) = state.notify.lock() {
        n.answer(gen, address, now_ms(), check, reading.as_ref());
    }
}

/// The end of a polling round: what fired goes out.
pub(crate) fn round_end(app: &AppHandle, state: &AppState) {
    let Ok((notes, name)) = state.notify.lock().map(|mut n| (n.flush(now_ms()), n.name().to_string())) else { return };
    send(app, state, &notes, &name);
}

fn send(app: &AppHandle, state: &AppState, notes: &[Note], name: &str) {
    if notes.is_empty() {
        return;
    }
    let texts = state.notify_texts.lock().map(|t| t.clone()).unwrap_or_default();
    for note in notes {
        let (title, body) = notify::render(note, &texts, name);
        if let Err(e) = show(app, &title, &body) {
            eprintln!("notification: {e}");
        }
    }
}

fn show(app: &AppHandle, title: &str, body: &str) -> Result<(), String> {
    app.notification().builder().title(title).body(body).show().map_err(|e| e.to_string())
}

/// At start-up: a click on a notification brings the window to the front; every 15 s the lost connection is checked
/// (the poll thread ends with a dead link, so it cannot).
pub(crate) fn start(app: &AppHandle) {
    let front = app.clone();
    let _ = app.notification().on_action(move |_| {
        if let Some(w) = front.get_webview_window("main") {
            let _ = w.unminimize();
            let _ = w.show();
            let _ = w.set_focus();
        }
    });
    let app = app.clone();
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_secs(15));
        let state = app.state::<AppState>();
        let now = now_ms();
        let paused = crate::polling_paused(&state);
        let lost = state.notify.lock().ok().and_then(|mut n| {
            if paused {
                n.touch(now);
            }
            n.tick(now).map(|note| (note, n.name().to_string()))
        });
        if let Some((note, name)) = lost {
            send(&app, &state, &[note], &name);
        }
    });
}

/// The wording in the UI's language (at start and after a change of language).
#[tauri::command]
pub fn notify_texts(state: State<AppState>, texts: Texts) {
    if let Ok(mut t) = state.notify_texts.lock() {
        *t = texts;
    }
}

/// „Test-Mitteilung senden“.
#[tauri::command]
pub fn notify_test(app: AppHandle, state: State<AppState>, installation: Option<String>) -> Result<(), String> {
    let name = installation.and_then(|id| maint::with_store(&state, |s| Ok(s.installation(&id)?.name)).ok()).unwrap_or_default();
    let texts = state.notify_texts.lock().map(|t| t.clone()).unwrap_or_default();
    let title = texts.title.replace("{{name}}", &name);
    show(&app, &title, &texts.test)
}

/// For the settings: the installation of the connection and why notifications are off for it: CAN socket with the
/// master not matched (`can_no_serial`: no battery serial stored for address 0 to compare with), RS485-1/2 with no pack
/// confirmed yet.
#[derive(Serialize)]
pub struct NotifyStatus {
    installation: Option<String>,
    can_unchecked: bool,
    can_no_serial: bool,
    none_confirmed: bool,
}

#[tauri::command]
pub fn notify_status(state: State<AppState>) -> NotifyStatus {
    let link = link_now(&state);
    let Some(inst) = link.installation.clone() else {
        return NotifyStatus { installation: None, can_unchecked: false, can_no_serial: false, none_confirmed: false };
    };
    let can_unchecked = bank::can_unchecked(&state, link.gen);
    let can_no_serial = can_unchecked
        && maint::with_store(&state, |s| Ok(s.current_board(&inst, 0)?.and_then(|b| b.battery_serial))).is_ok_and(|b| b.is_none());
    NotifyStatus { installation: Some(inst), can_unchecked, can_no_serial, none_confirmed: bank::none_confirmed(&state, link.gen) }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A change applies what is stored when it is applied, to the engine and the live state alike: a late call with an
    /// older text never wins over a newer one.
    #[test]
    fn a_settings_change_applies_what_is_stored_now() {
        let dir = std::env::temp_dir().join(format!("openbms-notify-order-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let store = crate::maint_store::Store::open(&dir.join("maintenance.sqlite")).unwrap();
        let a = store.create_installation("A", None, vec![]).unwrap().id;
        let state = AppState::default();
        *state.maint.lock().unwrap() = Some(store);
        crate::new_link(&state, Some(a.clone()));
        let gen = link_now(&state).gen;
        begin(&state, gen, Some(&a));
        // B is stored last; A's call arrives late
        maint::with_store(&state, |s| s.set_notifications(&a, Some("{\"enabled\":true}"))).unwrap();
        settings_changed(&state, &a, Some("{\"enabled\":false}"));
        assert_eq!(state.ai_live.copy().notify.enabled, Some(true));
        assert!(state.notify.lock().unwrap().settings().enabled);
    }

    /// A connect's begin applies the settings stored when it holds the engine, not ones read before: a change made
    /// meanwhile is not undone.
    #[test]
    fn a_begin_applies_what_is_stored_when_it_holds_the_engine() {
        let dir = std::env::temp_dir().join(format!("openbms-notify-begin-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let store = crate::maint_store::Store::open(&dir.join("maintenance.sqlite")).unwrap();
        let a = store.create_installation("A", None, vec![]).unwrap().id;
        store.set_notifications(&a, Some("{\"enabled\":false}")).unwrap();
        let state = AppState::default();
        *state.maint.lock().unwrap() = Some(store);
        crate::new_link(&state, Some(a.clone()));
        let gen = link_now(&state).gen;
        std::thread::scope(|s| {
            // a settings change holds the engine while the connect's begin starts
            let engine = state.notify.lock().unwrap();
            let begun = s.spawn(|| begin(&state, gen, Some(&a)));
            std::thread::sleep(std::time::Duration::from_millis(200));
            maint::with_store(&state, |st| st.set_notifications(&a, Some("{\"enabled\":true}"))).unwrap();
            state.ai_live.notify_enabled(None, &a, true);
            drop(engine);
            begun.join().unwrap();
        });
        assert_eq!(state.ai_live.copy().notify.enabled, Some(true));
        assert!(state.notify.lock().unwrap().settings().enabled);
    }
}
