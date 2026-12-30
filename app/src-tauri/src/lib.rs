use openbms_proto::{DeviceInfo, SerialNumbers, SerialValue, Status, SystemValues, Telemetry};
use openbms_transport::{list_serial_ports, Bus, Connection, Endpoint};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager, State};

use openbms_read::query::{balancer, cell_analysis, health};
mod ai_access;
mod ai_live;
mod feed;
mod mqtt_source;
mod bench;
mod marker;
mod bank;
mod bms_memory;
mod bundle;
mod capture;
mod ccl;
mod full_detect;
mod control;
mod diagnosis;
mod installation_bundle;
mod firmware;
mod flash_check;
mod history;
mod installations;
mod maint;
mod maint_store;
mod migrate;
mod notifications;
mod notify;
mod power;
mod profile;
mod uart1_id;
mod port;
mod wiring;
#[cfg(test)]
mod sim_vectors;
mod storage;
mod updater;
use history::{Format, Settings, SharedHistory};

/// Where the monitor's data comes from: its own RS485 connection, or the Seplos BMS add-on's feed over MQTT (read-only).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum SourceKind {
    Bus,
    Mqtt,
}

/// The refusal of anything that talks to a BMS while the data come over MQTT (`maint.ts` / `errorText`).
pub(crate) const MQTT_SOURCE: &str = r#"{"kind":"mqtt-source"}"#;

/// Err while the source is the add-on's feed: the RS485 bus belongs to the add-on then, nothing may open a port or send
/// a request. Checked before anything stops the monitor or opens a port.
pub(crate) fn bms_io_allowed(state: &AppState) -> Result<(), String> {
    match state.source.lock().map(|s| *s) {
        Ok(Some(SourceKind::Mqtt)) => Err(MQTT_SOURCE.into()),
        _ => Ok(()),
    }
}

#[derive(Default)]
struct AppState {
    /// the source of the current connection (None: not connected)
    source: Mutex<Option<SourceKind>>,
    /// the running MQTT source (`mqtt_source.rs`)
    mqtt: Mutex<Option<mqtt_source::Running>>,
    /// held while the MQTT worker applies one message's effect and while a source is stopped: once `stop` returned, no
    /// effect of the old source reaches link, recording or UI
    feed_gate: Mutex<()>,
    /// pairs of packs in parallel (plus, minus) of the current installation: polled one after the other (`poll_order`)
    poll_pairs: Arc<Mutex<Vec<(u8, u8)>>>,
    conn: Arc<Mutex<Option<Connection>>>,
    bus: Mutex<Option<Bus>>,
    /// Run flag of the current polling thread; each start gets a fresh one, so an old thread cannot stop a new one.
    polling: Mutex<Arc<AtomicBool>>,
    history: SharedHistory,
    /// Set while a firmware update runs; the monitor must not touch the bus then.
    flashing: Arc<AtomicBool>,
    /// Exclusive reservation while opening or using the pack bus for firmware operations.
    port_busy: Arc<AtomicBool>,
    /// Endpoint key and bus of the main connection; a control exchange on that endpoint runs through it.
    main: Mutex<Option<(String, Bus)>>,
    /// Maintenance database (installations, master reads, pending bootloader records); None if it could not be opened.
    maint: Arc<Mutex<Option<maint_store::Store>>>,
    /// The maintenance operation that holds the port now ("live", "scan", "halt", "release", "flash").
    maint_action: Mutex<Option<&'static str>>,
    /// For events from code that has no `AppHandle` (progress, a dead main connection); set once at start-up.
    app: std::sync::OnceLock<AppHandle>,
    /// Set while a BMS history read runs; polling pauses meanwhile.
    memory_busy: Arc<AtomicBool>,
    /// Writes over the CAN socket's parameter service now (`PollPause`): host polling pauses meanwhile.
    params_pause: Arc<AtomicUsize>,
    /// Asks the running history read to stop after the current frame.
    memory_cancel: Arc<AtomicBool>,
    /// Asks the running pack search on the pack bus to stop before the next address (`maint_scan_cancel`).
    scan_cancel: Arc<AtomicBool>,
    /// „Abbrechen“ while connecting: the check, the pack search after it and the other-bus probe stop before the next
    /// address (`connect_cancel`); cleared by the next connect and by disconnect.
    connect_cancel: Arc<AtomicBool>,
    /// Counted up by every disconnect: a connect that started before it publishes nothing (or takes it down again).
    connect_epoch: std::sync::atomic::AtomicU64,
    /// The installation of the monitor connection (None: „Nur ansehen“ or not connected).
    link: Arc<Mutex<Link>>,
    /// The connection itself (the link generation it was set up with; 0: none). An add-on restart starts a new link
    /// generation on the same broker connection (`mqtt_source.rs`, `NewBoot`) but keeps this one, so the UI can tell
    /// „still the connection I opened“ from „another one“.
    connection: std::sync::atomic::AtomicU64,
    /// Reserved packs and installations under a structural operation; see `control.rs`.
    ops: control::Ops,
    /// The unconfirmed packs of the connection (right bank before writing); see `bank.rs`.
    bank: Mutex<bank::BankState>,
    /// Notifications from the poll answers (`notify.rs`) and their wording from the UI.
    notify: Mutex<notify::Notifier>,
    notify_texts: Mutex<notify::Texts>,
    /// The live values the MCP server may copy (`ai_live.rs`), written where `pack` and `system` are emitted.
    ai_live: Arc<ai_live::Cache>,
}

/// The installation a connection belongs to. `gen` counts connects and disconnects: an answer that arrives after one is
/// never stored under another connection's installation.
#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub(crate) struct Link {
    pub gen: u64,
    pub installation: Option<String>,
}

pub(crate) fn link_now(state: &AppState) -> Link {
    state.link.lock().map(|l| l.clone()).unwrap_or_default()
}

/// A new connection or none: what comes after belongs to it.
pub(crate) fn new_link(state: &AppState, installation: Option<String>) {
    if let Ok(mut l) = state.link.lock() {
        l.gen += 1;
        l.installation = installation;
        // the live values of the link before are gone, also for the MCP server
        state.ai_live.begin(l.gen, l.installation.clone(), None);
    }
}

/// Publish the verdict on identity and roster changes. Lock order is bank, then cache.
pub(crate) fn ai_live_refresh(state: &AppState, gen: u64) {
    bank::refresh_live(state, gen);
}

/// The live cache's writes of link `gen` (`ai_live.rs`), with the installation's label looked up once per link.
pub(crate) fn ai_live_label(state: &AppState, gen: u64) {
    if let Some((inst, rev)) = state.ai_live.needs_label(gen) {
        // the label number: creation order, as the reader numbers them
        let label = maint::with_store(state, |s| s.installations()).ok().and_then(|all| all.iter().position(|i| i.id == inst)).map(|i| i + 1);
        state.ai_live.begin_label(gen, rev, label);
    }
}

/// Store something for the installation of the connection an answer came on (`before`, taken before the exchange):
/// only while that connection is still the current one, and not while a pack of another installation is unconfirmed
/// on it (`bank.rs`). A failure is logged; it must not fail the exchange.
pub(crate) fn for_link<T>(state: &AppState, before: &Link, what: &str, f: impl FnOnce(&maint_store::Store, &str) -> Result<T, String>) -> Option<T> {
    if bank::foreign(state, before.gen) {
        return None;
    }
    for_link_checked(state, before, what, f)
}

/// `for_link` also on a connection with a foreign pack: for a pack whose identity the caller has just checked (the
/// app's own serial write to a known board).
pub(crate) fn for_link_checked<T>(state: &AppState, before: &Link, what: &str, f: impl FnOnce(&maint_store::Store, &str) -> Result<T, String>) -> Option<T> {
    let inst = before.installation.as_deref()?;
    if link_now(state).gen != before.gen {
        return None;
    }
    match maint::with_store(state, |s| f(s, inst)) {
        Ok(v) => Some(v),
        Err(e) => {
            eprintln!("{what}: {e:?}");
            None
        }
    }
}

#[derive(Deserialize, Clone)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub(crate) enum EndpointArg {
    Serial { path: String, bus: BusArg },
    // The baud rate of a TCP gateway is configured on the gateway itself.
    Tcp { addr: String, bus: BusArg },
}

impl EndpointArg {
    pub fn key(&self) -> String {
        match self {
            EndpointArg::Serial { path, .. } => maint_store::endpoint_key(false, path),
            EndpointArg::Tcp { addr, .. } => maint_store::endpoint_key(true, addr),
        }
    }
}

#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "lowercase")]
enum BusArg {
    Pack,
    Can,
}

impl From<BusArg> for Bus {
    fn from(b: BusArg) -> Self {
        match b {
            BusArg::Pack => Bus::PackBus,
            BusArg::Can => Bus::CanSocketBus,
        }
    }
}

/// Snapshot of one pack, sent to the UI as event "pack".
#[derive(Serialize, Clone, Debug)]
struct PackUpdate {
    address: u8,
    telemetry: Option<Telemetry>,
    status: Option<Status>,
    error: Option<String>,
    /// when the telemetry was read (ms since the epoch); null when it failed
    read_at: Option<i64>,
    /// over the add-on's feed: when the add-on sent the answer (its clock, for the live pair window)
    #[serde(skip_serializing_if = "Option::is_none")]
    sent_at: Option<i64>,
}

/// System values of the master, sent as event "system".
#[derive(Serialize, Clone, Debug)]
struct SystemUpdate {
    values: Option<SystemValues>,
    error: Option<String>,
}

type Shared = Arc<Mutex<Option<Connection>>>;

pub(crate) fn lock(m: &Mutex<Option<Connection>>) -> Result<std::sync::MutexGuard<'_, Option<Connection>>, String> {
    m.lock().map_err(|e| e.to_string())
}

pub(crate) const FLASHING: &str = "a firmware update is running";

/// The refusal of `connect` while another operation holds the port, as JSON for the UI (`portBusy` in maint.ts):
/// `{"kind":"busy","action":…}` names the running maintenance action, "flash" for a firmware update, or null
/// (e.g. "check pack"); the UI says so and connects once the port is free.
fn port_busy_error(action: Option<&str>) -> String {
    serde_json::json!({ "kind": "busy", "action": action }).to_string()
}

/// What holds the port now, for `port_busy_error`.
pub(crate) fn current_action(state: &AppState) -> Option<&'static str> {
    let maint = state.maint_action.lock().ok().and_then(|a| *a);
    maint.or_else(|| state.flashing.load(Ordering::SeqCst).then_some("flash"))
}

pub(crate) struct PortSlot(Arc<AtomicBool>);

impl Drop for PortSlot {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
        // a bus rule change given meanwhile takes effect now (`wiring::settle`)
        wiring::settle();
    }
}

/// Host polling holds while a parameter write runs over the CAN socket (fresh read, write, acknowledgement and read-back
/// with no poll frame between them; at most four frames of 3 s). A count, since writes of two packs may overlap; dropped
/// also when the write ends with an error.
pub(crate) struct PollPause(Arc<AtomicUsize>);

impl PollPause {
    pub fn hold(count: &Arc<AtomicUsize>) -> Self {
        count.fetch_add(1, Ordering::SeqCst);
        PollPause(count.clone())
    }
}

impl Drop for PollPause {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Polling pauses on purpose (a BMS history read, a parameter write over the CAN socket): its skipped rounds are no
/// missing answers and no lost connection.
pub(crate) fn polling_paused(state: &AppState) -> bool {
    state.memory_busy.load(Ordering::SeqCst) || state.params_pause.load(Ordering::SeqCst) > 0
}

/// One poll exchange; None once a parameter write over the CAN socket holds polling. Checked under the connection lock,
/// so no poll frame starts between that write's frames.
/// One exchange of the polling thread of link `gen`: under the connection lock, and refused once another link is
/// current, so a poll never reaches the connection that replaced its own.
fn poll_exchange<T>(conn: &Shared, flashing: &AtomicBool, hold: &AtomicUsize, links: &Mutex<Link>, gen: u64, f: impl FnOnce(&mut Connection) -> openbms_transport::Result<T>) -> Option<Result<T, String>> {
    if flashing.load(Ordering::SeqCst) {
        return Some(Err(FLASHING.into()));
    }
    let mut guard = match lock(conn) {
        Ok(g) => g,
        Err(e) => return Some(Err(e)),
    };
    if links.lock().map(|l| l.gen).ok() != Some(gen) {
        return Some(Err(LINK_CHANGED.into()));
    }
    if hold.load(Ordering::SeqCst) > 0 {
        return None;
    }
    Some(guard.as_mut().ok_or_else(|| "not connected".to_string()).and_then(|c| f(c).map_err(error_text)))
}

fn reserve_port(flag: &Arc<AtomicBool>) -> Option<PortSlot> {
    flag.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .ok()
        .map(|_| PortSlot(flag.clone()))
}

/// Longer than one live status (listen plus master read) and one pack scan (`timing::PORT_WAIT`): a user action
/// pressed during a scan waits for it instead of failing with "busy".
pub(crate) const PORT_WAIT: Duration = openbms_transport::timing::PORT_WAIT;

/// A transport error for the UI: a refusal of the bus rule as JSON (`{"kind":"bus-refused","reason":…}`, decoded by
/// `errors.ts`), any other as its text.
pub(crate) fn error_text(e: openbms_transport::Error) -> String {
    match e {
        openbms_transport::Error::Refused(reason) => refused_error(&reason),
        e => e.to_string(),
    }
}

/// Run one exchange on the monitor connection; refused during a flash, which owns the bus.
fn with_conn<T>(conn: &Shared, flashing: &AtomicBool, f: impl FnOnce(&mut Connection) -> openbms_transport::Result<T>) -> Result<T, String> {
    if flashing.load(Ordering::SeqCst) {
        return Err(FLASHING.into());
    }
    let mut guard = lock(conn)?;
    let c = guard.as_mut().ok_or("not connected")?;
    f(c).map_err(error_text)
}

/// The order of one poll round: the packs that answered last time first, in address order with the partner of a pair
/// right after its first pack (so the two answers lie about one exchange apart), then the silent ones starting at
/// `turn` (`may_ask` ends a round once its silent waits used up their budget). A silent partner is not pulled forward.
fn poll_order(addresses: &[u8], silent: &std::collections::BTreeSet<u8>, turn: usize, pairs: &[(u8, u8)]) -> (Vec<u8>, Vec<u8>) {
    let (quiet, live): (Vec<u8>, Vec<u8>) = addresses.iter().partition(|a| silent.contains(a));
    let n = quiet.len().max(1);
    let quiet = (0..quiet.len()).map(|i| quiet[(turn + i) % n]).collect();
    let partner = |a: u8| pairs.iter().find_map(|&(p, m)| if p == a { Some(m) } else if m == a { Some(p) } else { None });
    let mut ordered = Vec::with_capacity(live.len());
    for &a in &live {
        if ordered.contains(&a) {
            continue;
        }
        ordered.push(a);
        if let Some(b) = partner(a).filter(|b| live.contains(b) && !ordered.contains(b)) {
            ordered.push(b);
        }
    }
    (ordered, quiet)
}

/// The pairs of the current installation for the poll order; set by the UI whenever they change.
#[tauri::command]
fn set_poll_pairs(state: State<AppState>, pairs: Vec<(u8, u8)>) -> Result<(), String> {
    *state.poll_pairs.lock().map_err(|e| e.to_string())? = pairs;
    Ok(())
}

/// Whether a poll round asks its next pack: until the round's silent waits reach `timing::ROUND_SILENT_BUDGET`; one
/// pack that was silent before (`quiet`) is always asked, so a pack that comes back is seen however long the answers
/// of the others take.
fn may_ask(waited_silent: Duration, quiet: bool, quiet_asked: usize) -> bool {
    waited_silent < openbms_transport::timing::ROUND_SILENT_BUDGET || (quiet && quiet_asked == 0)
}

/// The text of `openbms_transport::Error::Timeout`: the pack stayed silent (not a broken link, not a refusal).
fn silent(e: &str) -> bool {
    e.starts_with("no answer within")
}

/// The answer times learnt on the monitor connection (`timing::Latency`), for the diagnosis: None without a connection,
/// or while an exchange holds it (the UI keeps the last view).
/// `busy`: an exchange holds the connection now (the UI keeps its last view of the same `gen`); None: not connected.
#[derive(Serialize)]
struct LinkTiming {
    gen: u64,
    busy: bool,
    adaptive: bool,
    classes: Vec<openbms_transport::timing::ClassView>,
}

/// The link the backend holds now: its generation and source (None: no link). A failed manual reconnect asks this, so a
/// broker feed that kept running is not shown as disconnected (the MQTT source holds no monitor connection).
#[derive(Serialize)]
struct LinkState {
    gen: u64,
    source: SourceKind,
    /// the connection (`AppState::connection`): the same after an add-on restart, another after a new connect
    connection: u64,
    installation: Option<String>,
}

#[tauri::command]
fn link_state(state: State<'_, AppState>) -> Option<LinkState> {
    link_state_of(&state)
}

fn link_state_of(state: &AppState) -> Option<LinkState> {
    let source = state.source.lock().ok().and_then(|s| *s)?;
    let link = link_now(state);
    Some(LinkState { gen: link.gen, source, connection: state.connection.load(Ordering::SeqCst), installation: link.installation })
}

/// A connection is set up (bus or broker) at link generation `gen`, or none any more (0).
pub(crate) fn set_connection(state: &AppState, gen: u64) {
    state.connection.store(gen, Ordering::SeqCst);
}

#[tauri::command]
fn link_timing(state: State<'_, AppState>) -> Option<LinkTiming> {
    let gen = link_now(&state).gen;
    let guard = match state.conn.try_lock() {
        Ok(g) => g,
        Err(std::sync::TryLockError::WouldBlock) => return Some(LinkTiming { gen, busy: true, adaptive: false, classes: Vec::new() }),
        Err(_) => return None,
    };
    let l = guard.as_ref()?.latency();
    Some(LinkTiming { gen, busy: false, adaptive: l.adaptive(), classes: l.view(openbms_transport::timing::normal_floor) })
}

/// The refusal of a step whose connection changed since its action began, as JSON for the UI (`errorText`).
pub(crate) const LINK_CHANGED: &str = r#"{"kind":"link-changed"}"#;

/// One exchange of an action of several steps: refused once the connection changed since the action began (`at`). The
/// check runs under the connection lock, and a reconnect counts up the generation before it puts in a new connection,
/// so no step can reach another bank's pack.
pub(crate) fn with_link<T>(conn: &Shared, flashing: &AtomicBool, links: &Mutex<Link>, at: &Link, f: impl FnOnce(&mut Connection) -> openbms_transport::Result<T>) -> Result<T, String> {
    if flashing.load(Ordering::SeqCst) {
        return Err(FLASHING.into());
    }
    let mut guard = lock(conn)?;
    if links.lock().map(|l| l.gen).ok() != Some(at.gen) {
        return Err(LINK_CHANGED.into());
    }
    let c = guard.as_mut().ok_or("not connected")?;
    f(c).map_err(error_text)
}

/// macOS ports that are never an RS485 adapter (debug console, Bluetooth, Wi-Fi debug); left out of every port list.
fn rs485_candidate(port: &str) -> bool {
    let name = port.rsplit('/').next().unwrap_or(port);
    let name = name.strip_prefix("cu.").or_else(|| name.strip_prefix("tty.")).unwrap_or(name);
    !["debug-console", "Bluetooth-Incoming-Port", "wlan-debug"].contains(&name)
}

#[tauri::command]
fn list_ports() -> Vec<String> {
    list_serial_ports().into_iter().filter(|p| rs485_candidate(p)).collect()
}

/// What `connect` did with the installation: its endpoint was linked to it just now.
#[derive(Serialize)]
struct Connected {
    /// RS485-1/2: always false here, the endpoint is linked once the bank is decided (event "bank-linked")
    linked: bool,
    /// the connection's generation, for `bank_reads_done`
    gen: u64,
    /// the first pack address that answered the check (Modbus answer of the master on the CAN socket: 0)
    answered: u8,
    /// the check was answered by the master's system values (CAN socket), not by a pack at `answered`
    system: bool,
    /// the firmware profile read on this endpoint (`profile.rs`); the UI configures itself from it
    profile: profile::ProfileView,
    source: SourceKind,
}

/// Ask once whether anything answers: on the CAN socket the master's Modbus values first, then 0x51 of 0..=15
/// (the addresses to be polled first), stop at the first answer. Read-only.
fn check_link(conn: &mut Connection, bus: Bus, first: &[u8], cancel: &AtomicBool) -> Result<(u8, bool), openbms_transport::Probe> {
    if bus == Bus::CanSocketBus && conn.system_values().is_ok() {
        return Ok((0, true));
    }
    let p = conn.probe(openbms_transport::probe_order(first).into_iter().take_while(|_| !cancel.load(Ordering::SeqCst)));
    p.answered.map(|a| (a, false)).ok_or(p)
}

/// The error of a connect whose check found no pack: JSON, so the UI can explain it.
const CONNECT_CANCELLED: &str = r#"{"kind":"cancelled"}"#;

fn no_answer_error(p: &openbms_transport::Probe) -> String {
    match &p.refused {
        Some(k) => refused_error(k),
        None => serde_json::json!({ "kind": "no-answer", "noise": p.noise, "intra": p.intra, "busy": p.busy }).to_string(),
    }
}

/// Whether an error text is a refusal of the bus rule (`refused_error`).
pub(crate) fn is_bus_refusal(e: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(e).is_ok_and(|v| v["kind"] == "bus-refused")
}

/// The bus rule sends nothing on this bus (`wiring.rs`): its key for the UI.
pub(crate) fn refused_error(key: &str) -> String {
    serde_json::json!({ "kind": "bus-refused", "reason": key }).to_string()
}

/// Open the monitor connection for an installation (None: „Nur ansehen“, nothing is stored). The endpoint is linked to
/// the installation after the port opened and before the first recorded row; recorder and stores use the installation
/// for this whole connection.
#[tauri::command]
async fn connect(state: State<'_, AppState>, endpoint: EndpointArg, installation: Option<String>, addresses: Option<Vec<u8>>) -> Result<Connected, String> {
    // not while an action runs on a pack: it would continue on the new connection ("pack": the UI waits and retries)
    let _port_slot = control::reserve_bus(&state)
        .ok_or_else(|| port_busy_error(current_action(&state).or(control::any_pack_action(&state.ops).map(|_| "pack"))))?;
    if state.flashing.load(Ordering::SeqCst) {
        return Err(FLASHING.into());
    }
    // a merge, delete, export or import of this installation runs to its end first
    let ids: Vec<&str> = installation.as_deref().into_iter().collect();
    let _inst = control::reserve_installations(&state.ops, &ids, "connect").map_err(|e| serde_json::to_string(&e).unwrap_or_default())?;
    if let Some(id) = &installation {
        maint::with_store(&state, |s| s.installation(id)).map_err(|e| serde_json::to_string(&e).unwrap_or_default())?;
    }
    if let Ok(p) = state.polling.lock() {
        p.store(false, Ordering::SeqCst);
    }
    state.connect_cancel.store(false, Ordering::SeqCst);
    let epoch = state.connect_epoch.load(Ordering::SeqCst);
    let key = endpoint.key();
    let (ep, bus, control) = match endpoint {
        EndpointArg::Serial { path, bus } => (port::serial(path.clone(), Bus::from(bus)), Bus::from(bus), maint_store::ControlEndpoint::Serial { path }),
        EndpointArg::Tcp { addr, bus } => (Endpoint::Tcp { addr: addr.clone() }, Bus::from(bus), maint_store::ControlEndpoint::Tcp { addr }),
    };
    // close the previous link first: a serial port can be open only once, so reconnecting to the same port would fail with "busy"
    lock(&state.conn)?.take();
    // the bus is ours and the previous link gone: the rule of exactly this installation, before the first request. Not
    // earlier: a connect refused before this point (installation busy or gone) leaves a running link and its bound rule
    // as they are.
    let bound = wiring::bind(&state, installation.as_deref());
    // an MQTT source ends here too (its session at the add-on's clock, below)
    mqtt_source::stop(&state);
    *state.source.lock().map_err(|e| e.to_string())? = None;
    // the old connection is gone; control exchanges must not route through it, nothing more is stored for it
    *state.main.lock().map_err(|e| e.to_string())? = None;
    new_link(&state, None);
    set_connection(&state, 0);
    if let Ok(mut h) = state.history.lock() {
        h.disconnected();
    }
    let mut conn = port::open(&ep, bus).map_err(|e| e.to_string())?;
    // nothing answers (wrong port, bus or baud rate, pack off or in the bootloader): the port is closed again,
    // nothing is linked or recorded
    let checked = check_link(&mut conn, bus, &addresses.unwrap_or_default(), &state.connect_cancel);
    // „Abbrechen“: the port is closed again, nothing is linked or recorded
    if state.connect_cancel.swap(false, Ordering::SeqCst) {
        return Err(CONNECT_CANCELLED.into());
    }
    let (answered, system) = checked.map_err(|p| no_answer_error(&p))?;
    // the firmware profile on exactly this endpoint, while the port is ours alone (CAN socket: 0x64; RS485-1/2 has none)
    let read = (bus == Bus::CanSocketBus).then(|| profile::detect(&mut conn));
    let found = profile::of(&key, bus, read);
    {
        // opening can take seconds; a flash started meanwhile has already dropped the monitor and owns the bus
        let mut slot = lock(&state.conn)?;
        if state.flashing.load(Ordering::SeqCst) {
            return Err(FLASHING.into());
        }
        // „Trennen“ meanwhile: this connection is not set up
        if state.connect_epoch.load(Ordering::SeqCst) != epoch {
            return Err(CONNECT_CANCELLED.into());
        }
        *slot = Some(conn);
    }
    *state.bus.lock().map_err(|e| e.to_string())? = Some(bus);
    *state.main.lock().map_err(|e| e.to_string())? = Some((key.clone(), bus));
    let can = bus == Bus::CanSocketBus;
    // the CAN socket shows no String 2: linked now, and only into an empty CAN socket. RS485-1/2: only once a serial
    // read decided the bank (`bank.rs`), so a foreign bank never gets this endpoint linked to the installation, and
    // only as its first RS485-1/2 port (`link_plan`); replacing a stored port is the user's „Speichern“
    let linked = match &installation {
        Some(id) if can => maint::with_store(&state, |s| s.link_connection(id, &key, control.clone(), can, history::now_ms())).map_err(|e| serde_json::to_string(&e).unwrap_or_default())?,
        _ => false,
    };
    new_link(&state, installation.clone());
    // the connection is set up: its rule stays bound until it ends
    bound.keep();
    let gen = link_now(&state).gen;
    let pending = (!can && installation.is_some()).then(|| bank::PendingLink { key: key.clone(), control });
    bank::begin(&state, gen, !can, pending);
    // the open bootloader records of this installation, from the link's begin on
    maint::live_pending(&state);
    maint::live_layout(&state);
    bank::set_profile(&state, gen, found.clone());
    // the master's profile was read while this connection was set up, before anything else happened on its link
    if can {
        if let Some(t) = state.ai_live.ticket(gen, None, 0) {
            state.ai_live.identity(&t, ai_live::master_seen(&found.master), ai_live::ObsSource::MasterProfile, std::time::Instant::now(), ai_live::wall_ms());
            profile::master_live(&state.ai_live, &t, &found, true);
        }
    }
    notifications::begin(&state, gen, installation.as_deref());
    if let (Some(id), Ok(mut h)) = (&installation, state.history.lock()) {
        h.connected_on(id, if can { "can" } else { "pack" }, gen);
        // RS485-1/2: nothing is recorded until a serial read shows no pack of another installation (`bank.rs`)
        h.hold_for((!can).then_some("pending"));
    }
    // „Trennen“ came after the connection was set: it ends again
    if state.connect_epoch.load(Ordering::SeqCst) != epoch {
        stop_monitor(&state)?;
        return Err(CONNECT_CANCELLED.into());
    }
    *state.source.lock().map_err(|e| e.to_string())? = Some(SourceKind::Bus);
    set_connection(&state, gen);
    Ok(Connected { linked, answered, system, gen, profile: profile::view(gen, &found), source: SourceKind::Bus })
}

/// What answered at the other bus's baud rate on a USB port whose connect check found nothing.
#[derive(Serialize)]
struct OtherBus {
    answered: Option<u8>,
    noise: bool,
    intra: bool,
    /// the bus never got quiet there: addresses were not asked
    busy: bool,
    /// the answer at 9600 baud came from RS485-1/2 (it knows 0x47): old firmware 16.04.06 `_9600`, not the CAN socket
    pack_at_9600: bool,
}

/// Open the USB port at the other bus's baud rate, ask like `connect` does, close it again. Read-only.
#[tauri::command]
async fn probe_other_bus(state: State<'_, AppState>, path: String, bus: BusArg, addresses: Option<Vec<u8>>) -> Result<OtherBus, String> {
    // the add-on owns the bus while the source is its feed
    bms_io_allowed(&state)?;
    let _port_slot = control::reserve_bus(&state).ok_or_else(|| port_busy_error(current_action(&state).or(control::any_pack_action(&state.ops).map(|_| "pack"))))?;
    if state.flashing.load(Ordering::SeqCst) {
        return Err(FLASHING.into());
    }
    let other = match Bus::from(bus) {
        Bus::PackBus => Bus::CanSocketBus,
        Bus::CanSocketBus => Bus::PackBus,
    };
    // another baud rate on the same cable is no other physical bus: a bus the rule keeps silent is never tried under
    // the other name
    for b in [Bus::from(bus), other] {
        wiring::permit(b).map_err(|k| refused_error(&k))?;
    }
    let mut conn = port::open(&port::serial(path, other), other).map_err(|e| e.to_string())?;
    let checked = check_link(&mut conn, other, &addresses.unwrap_or_default(), &state.connect_cancel);
    if state.connect_cancel.swap(false, Ordering::SeqCst) {
        return Err(CONNECT_CANCELLED.into());
    }
    Ok(match checked {
        Ok((a, _)) => OtherBus { answered: Some(a), noise: false, intra: false, busy: false, pack_at_9600: other == Bus::CanSocketBus && conn.answers_parameters(a) },
        Err(p) if p.refused.is_some() => return Err(no_answer_error(&p)),
        Err(p) => OtherBus { answered: None, noise: p.noise, intra: p.intra, busy: p.busy, pack_at_9600: false },
    })
}

/// „Abbrechen“ while connecting (`connect_cancel` in `AppState`).
#[tauri::command]
async fn connect_cancel(state: State<'_, AppState>) -> Result<(), String> {
    state.connect_cancel.store(true, Ordering::SeqCst);
    Ok(())
}

/// Stop polling and drop the monitor's connection (also before a firmware update takes the port).
fn stop_monitor(state: &AppState) -> Result<(), String> {
    stop_monitor_as(state, false)
}

/// `lost`: the UI drops a dead link and reconnects; notifications keep watching for the lost connection.
fn stop_monitor_as(state: &AppState, lost: bool) -> Result<(), String> {
    notifications::end(state, lost);
    if let Ok(p) = state.polling.lock() {
        p.store(false, Ordering::SeqCst);
    }
    mqtt_source::stop(state);
    *lock(&state.conn)? = None;
    if let Ok(mut m) = state.main.lock() {
        *m = None;
    }
    new_link(state, None);
    set_connection(state, 0);
    wiring::unbind();
    if let Ok(mut h) = state.history.lock() {
        h.disconnected();
    }
    if let Ok(mut s) = state.source.lock() {
        *s = None;
    }
    Ok(())
}

/// `stop_monitor` for a maintenance step that needs the pack port: the UI is told ("monitor-stopped"), so it
/// shows "not connected" instead of waiting for its data timeout and counting a lost connection.
pub(crate) fn stop_monitor_and_tell(state: &AppState, app: &AppHandle) -> Result<(), String> {
    bms_io_allowed(state)?;
    stop_monitor(state)?;
    let _ = app.emit("monitor-stopped", ());
    Ok(())
}

/// Async, so the window never waits: a running pack action (a restart watch up to 15 s) ends first, a history read is
/// asked to stop. After 20 s the monitor stops anyway; the action's next step then finds the connection changed.
/// `lost`: the UI drops a dead link to reconnect, not closed by the user.
#[tauri::command]
async fn disconnect(state: State<'_, AppState>, lost: Option<bool>) -> Result<(), String> {
    let _pending = control::begin_disconnect(&state.ops);
    state.memory_cancel.store(true, Ordering::SeqCst);
    state.connect_cancel.store(false, Ordering::SeqCst);
    state.connect_epoch.fetch_add(1, Ordering::SeqCst);
    let ops = state.ops.clone();
    // waiting blocks: off the async runtime
    tauri::async_runtime::spawn_blocking(move || control::wait_packs_idle(&ops, openbms_transport::timing::DISCONNECT_WAIT)).await.map_err(|e| e.to_string())?;
    stop_monitor_as(&state, lost.unwrap_or(false))
}

/// The link a step of the UI belongs to: the one it began on (`gen`), else the one current now. Every exchange of the
/// step is bound to it (`with_link`).
fn step_link(at: Link, gen: Option<u64>) -> Result<Link, String> {
    // Validate and return the very same snapshot, even if a reconnect races dispatch.
    if gen.is_some_and(|g| g != at.gen) { return Err(LINK_CHANGED.into()); }
    Ok(at)
}

#[tauri::command]
async fn scan(state: State<'_, AppState>, addresses: Option<Vec<u8>>, connecting: Option<bool>, gen: Option<u64>) -> Result<Vec<(u8, DeviceInfo)>, String> {
    // every address is asked on the link the search began on: a reconnect between two addresses refuses the rest
    let at = step_link(link_now(&state), gen)?;
    // without addresses every DIP address 0..=15 is asked; with a fixed pack count only those
    let addresses = addresses.unwrap_or_else(|| openbms_proto::address::DIP.collect());
    // only the search of a connect stops on its „Abbrechen“ (not e.g. the calibration's device query)
    let cancel = state.connect_cancel.clone();
    let connecting = connecting.unwrap_or(false);
    // one address per hold of the connection: the polling started right after connecting goes on between them instead of
    // waiting up to some 15 s for the whole query (twelve silent addresses at up to 1.2 s each)
    let mut found = Vec::new();
    for a in addresses {
        if connecting && cancel.load(Ordering::SeqCst) {
            break;
        }
        // a bus that never got quiet fails the whole query: an address not asked is no missing pack
        // the live cache's ticket comes before the exchange: an answer of a board replaced meanwhile is not kept
        let answer = state.ai_live.observed(at.gen, a, || with_link(&state.conn, &state.flashing, &state.link, &at, |c| c.scan([a])), |cache, t, r| {
            for (_, info) in r.iter().flatten().filter(|(addr, _)| *addr == a) {
                let (oem, can) = ai_live::device_of(info);
                cache.device(t, oem, can, ai_live::ObsSource::Scan, std::time::Instant::now(), ai_live::wall_ms());
            }
        });
        found.extend(answer?);
        // stored at once where the board is bound (no later refresh needed)
        maint::firmware_flush(&state, at.gen);
    }
    // a search that ended on another connection is not that connection's answer
    step_link(link_now(&state), Some(at.gen))?;
    Ok(found)
}

/// Read the master's system values once and send them like a polling round would (CAN socket bus only).
/// Used right after connecting, before the slower pack search.
#[tauri::command]
async fn system_once(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    if *state.bus.lock().map_err(|e| e.to_string())? != Some(Bus::CanSocketBus) {
        return Err("system values exist only on the CAN socket bus".into());
    }
    let before = link_now(&state);
    let r = with_conn(&state.conn, &state.flashing, |c| c.system_values());
    let ok = r.is_ok();
    // an answer of a connection replaced meanwhile is not shown
    if link_now(&state).gen != before.gen {
        return Err("the connection changed".into());
    }
    let update = SystemUpdate { values: r.as_ref().ok().cloned(), error: r.err() };
    ai_live_label(&state, before.gen);
    state.ai_live.system(before.gen, None, "can", update.values.as_ref(), std::time::Instant::now());
    let _ = app.emit("system", update);
    if ok { Ok(()) } else { Err("no system values".into()) }
}

#[tauri::command]
async fn telemetry(state: State<'_, AppState>, address: u8) -> Result<Telemetry, String> {
    with_conn(&state.conn, &state.flashing, |c| c.telemetry(address))
}

/// A serial number read and what it says about the board at that place of the connection's installation (None:
/// „Nur ansehen“, or not stored), and its identity against the installation (None: „Nur ansehen“).
#[derive(Serialize)]
struct SerialRead {
    #[serde(flatten)]
    serials: SerialNumbers,
    board: Option<maint_store::BoardSeen>,
    identity: Option<bank::IdentityView>,
    /// CAN socket: String 2 came over the binary service (true), refused with 0x81 (false); None: not asked or no answer
    #[serde(skip_serializing_if = "Option::is_none")]
    uart1: Option<bool>,
}

/// Battery and BMS serial number of one pack, as far as the connected bus shows them (RS485-1/2: both; CAN socket
/// bus: String 1/2 of every pack over the binary service when the connection's master offers it, or for this pack when
/// the user asks (`binary`); else the master's battery serial number only). The read is classified first (`bank.rs`):
/// only a board known at this place is recorded as seen there; an unconfirmed one waits for `bank_confirm`.
#[tauri::command]
async fn serial_numbers(state: State<'_, AppState>, address: u8, binary: Option<bool>) -> Result<SerialRead, String> {
    // read and `board_seen` together: between the 0xA5 of a serial write and its `board_written` a read would take
    // the new String 2 for another board
    let control::PackAction { guard: _guard, link: before, bus } = control::PackAction::read(&state, address, "serial_read")?;
    // CAN socket: String 1/2 over the binary service when the connection's profile offers it, or asked for this pack
    if bus == Bus::CanSocketBus && (binary == Some(true) || uart1_serials_offered(&state, &before, address)) {
        let (serials, identity) = uart1_id::serial_numbers(&state, &before, bus, address)?;
        if let (0, Some(inst)) = (address, before.installation.as_deref()) {
            can_master_check(&state, before.gen, inst, &serials.battery);
        }
        return Ok(SerialRead { serials, board: None, identity, uart1: bank::uart1_of(&state, before.gen, address) });
    }
    let (serials, canonical) = with_conn(&state.conn, &state.flashing, |c| match bus {
        Bus::PackBus => c.serial_numbers_pack_bus_canonical(address),
        Bus::CanSocketBus => c.serial_numbers(bus, address).map(|s| (s, false)),
    })?;
    if bus == Bus::PackBus {
        profile::observe_board(&state, &before, address, bank::String2::of(&serials.bms));
    }
    let Some(inst) = before.installation.clone() else { return Ok(SerialRead { serials, board: None, identity: None, uart1: None }) };
    if link_now(&state).gen != before.gen {
        return Err(LINK_CHANGED.into());
    }
    if bus == Bus::CanSocketBus {
        // no String 2 here: the master's battery serial of another installation is a hint only, nothing is held
        let other = if address == 0 { maint::with_store(&state, |s| bank::can_hint(s, &inst, &serials.battery)).ok().flatten() } else { None };
        if address == 0 {
            can_master_check(&state, before.gen, &inst, &serials.battery);
        }
        let identity = other.map(|o| bank::IdentityView {
            kind: "unconfirmed", address, serial: None, why: Some(bank::Why::Foreign), installation: Some(o), hint: true,
        });
        return Ok(SerialRead { serials, board: None, identity, uart1: None });
    }
    let id = maint::with_store(&state, |s| bank::identity(s, &inst, address, &serials.bms)).unwrap_or(bank::Identity::Failed);
    bank::after_read_canonical(&state, &before, address, &id, &serials.bms, &serials.battery, canonical);
    let board = match id {
        bank::Identity::Known | bank::Identity::Unchecked => {
            for_link(&state, &before, "board", |s, inst| s.board_seen_canonical(inst, address, &serials.bms, &serials.battery, canonical, history::now_ms()))
        }
        _ => None,
    };
    let view = bank::IdentityView::of(&id, address, &serials.bms);
    // a read outside the sidebar (Parameters → Serial numbers) puts the pack on the sidebar line as well
    if view.kind == "unconfirmed" {
        if let Some(app) = state.app.get() {
            let _ = app.emit("bank-unconfirmed", &view);
        }
    }
    Ok(SerialRead { serials, board, identity: Some(view), uart1: None })
}

/// All parameters and function switches of one pack (0x47). RS485-1/2 knows this command (there the master of a
/// multi-pack bank does not answer); on the CAN socket only a patched pack, over its binary service. `patch`: what proves
/// the pack's patch version (the release bits of Group0 are named only then).
#[tauri::command]
async fn parameters(state: State<'_, AppState>, address: u8) -> Result<uart1_id::ParamRead, String> {
    read_parameters(&state, address)
}

/// The read under the pack's reservation: a write of the same pack keeps it until its own `written` snapshot and
/// read-back, so a read in between cannot store the new block as `read` before it (the write's previous state would
/// then be the written block). The connection and its bus are taken under the reservation, and every frame goes to
/// exactly that link: over the CAN socket the binary service with String 2/1 in the same port session
/// (`uart1_id::read`; only a valid binary answer shows the pack has the service), else 0x47 over RS485-1/2.
fn read_parameters(state: &AppState, address: u8) -> Result<uart1_id::ParamRead, String> {
    let _guard = control::reserve_pack_wait(state, address, "read")?;
    let link = link_now(state);
    let bus = bms_memory::bus_of(state, &link)?;
    let channel = bms_memory::on_bus(openbms_proto::access::Action::ReadParameters, bus)?;
    // the live cache's ticket before the read: its Group0/Group7 belong to the board at the address then
    let t = state.ai_live.ticket(link.gen, None, address);
    let r = match channel {
        openbms_proto::access::Channel::Uart1 => uart1_id::read(state, &link, bus, address, t),
        _ => read_parameters_ascii(state, &link, address, t),
    };
    if let (Some(t), Ok(p)) = (t, &r) {
        state.ai_live.groups(&t, p.parameters.function_switches[0], Some(p.parameters.function_switches[7]), ai_live::ObsSource::Read);
    }
    r
}

fn read_parameters_ascii(state: &AppState, before: &Link, address: u8, t: Option<ai_live::Ticket>) -> Result<uart1_id::ParamRead, String> {
    // the board first (one 0xA4): the values always go to the UI, a snapshot only for a known board or one without a
    // serial; „Nur ansehen“ stores nothing anyway
    let checked = if before.installation.is_some() { bank::check(state, before, address) } else { Err(String::new()) };
    let p = with_link(&state.conn, &state.flashing, &state.link, before, |c| c.parameters(address))?;
    // a version proof counts for the board whose String 2 the check read just now
    let serial = checked.as_ref().ok().and_then(|(_, read)| maint_store::real(read).map(String::from));
    // the pack's own 64/03 at its address (asked again where this connection has no finding yet), so EMU1101-EXT is
    // proven on RS485-1/2 for this very read, the master too
    profile::reask_in(state, before, address, t);
    let patch = profile::pack_patch(state, before, address, serial.as_deref());
    if bank::snapshot_allowed(&checked) {
        let id = bms_memory::snapshot_seen(state, before, address, history::SnapshotKind::Read, &p.block, serial.as_deref());
        bms_memory::snapshot_patch(state, before, id, patch.as_ref());
    }
    Ok(uart1_id::ParamRead { parameters: p, bms_serial: None, patch })
}

/// Whether String 1/2 of `address` are read over the binary service on the CAN socket connection `link` without being
/// asked, decided per target pack (`profile::binary_serials`): the master by its profile; another pack by its own 64/03
/// (asked once per connection here, in the background reads after connecting), a stored proof for the place, or an A4
/// that already came.
fn uart1_serials_offered(state: &AppState, link: &Link, address: u8) -> bool {
    let master = bank::profile(state, link.gen).and_then(|p| p.caps()).is_some_and(|c| c.uart1_identity);
    let live = profile::live_or_probe(state, link, address);
    let stored = link.installation.as_deref().is_some_and(|inst| maint::with_store(state, |s| s.patch_proof(inst, address)).ok().flatten().is_some());
    profile::binary_serials(master, address, live.as_ref(), stored, bank::uart1_of(state, link.gen, address) == Some(true))
}

/// Notifications on the CAN socket run only with the installation's own master: compare its battery serial with the one
/// stored for address 0. No answer decides nothing (the poll thread asks again).
pub(crate) fn can_master_check(state: &AppState, gen: u64, inst: &str, battery: &SerialValue) {
    if *battery == SerialValue::NoAnswer {
        return;
    }
    let stored = maint::with_store(state, |s| Ok(s.current_board(inst, 0)?.and_then(|b| b.battery_serial))).ok().flatten();
    let matches = notify::master_matches(stored.as_deref(), battery);
    bank::can_master_read(state, gen, matches);
    // a positive conflict only: a usable serial that differs from the stored one, or one that identifies another
    // installation's master; no serial stored or no usable answer is missing evidence (unverifiable)
    let differs = stored.is_some() && maint_store::real(battery).is_some() && !matches;
    let other = maint::with_store(state, |s| bank::can_hint(s, inst, battery)).ok().flatten().is_some();
    bank::can_master_conflict(state, gen, differs || other);
}

/// Poll the given packs in a loop and emit "pack" (and on the CAN socket bus "system") events.
#[tauri::command]
fn start_polling(app: AppHandle, state: State<AppState>, addresses: Vec<u8>, interval_ms: u64, gen: Option<u64>) -> Result<(), String> {
    if state.flashing.load(Ordering::SeqCst) {
        return Err(FLASHING.into());
    }
    let gen = step_link(link_now(&state), gen)?.gen;
    let bus = state.bus.lock().map_err(|e| e.to_string())?.ok_or("not connected")?;
    let running = register_poll(&state, gen)?;
    let poll = state.ai_live.roster(gen, &addresses);
    ai_live_refresh(&state, gen);
    std::thread::sleep(Duration::from_millis(50));
    let conn = state.conn.clone();
    let flashing = state.flashing.clone();
    let rec = state.history.clone();
    let paused = state.memory_busy.clone();
    let hold = state.params_pause.clone();
    let (ops, links) = (state.ops.clone(), state.link.clone());
    let poll_pairs = state.poll_pairs.clone();
    // answers of a connection replaced meanwhile are neither recorded nor shown; its exchanges are refused
    let current = { let links = links.clone(); move || links.lock().map(|l| l.gen == gen).unwrap_or(false) };
    std::thread::spawn(move || {
        let state = app.state::<AppState>();
        // CAN socket: the master's battery serial until it answers (the UI reads it once after connecting), every
        // 1, 2, 4 … 32 rounds
        let (mut round, mut master_at, mut master_every) = (0u32, 0u32, 1u32);
        // packs whose last 0x42 stayed silent, and where the next round goes on with them
        let (mut silent_packs, mut turn) = (std::collections::BTreeSet::<u8>::new(), 0usize);
        while running.load(Ordering::SeqCst) {
            // a BMS history read or a parameter write over the CAN socket has the bus to itself
            if paused.load(Ordering::SeqCst) || hold.load(Ordering::SeqCst) > 0 {
                std::thread::sleep(Duration::from_millis(200));
                continue;
            }
            let started = std::time::Instant::now();
            if bus == Bus::CanSocketBus {
                let Some(r) = poll_exchange(&conn, &flashing, &hold, &links, gen, |c| c.system_values()) else { continue };
                if !current() {
                    break;
                }
                let update = SystemUpdate { values: r.as_ref().ok().cloned(), error: r.err() };
                if let (Ok(mut rec), Ok(v)) = (rec.lock(), serde_json::to_value(&update)) {
                    rec.system(history::now_ms(), &v);
                }
                ai_live_label(&state, gen);
                state.ai_live.system(gen, Some(poll), "can", update.values.as_ref(), std::time::Instant::now());
                let _ = app.emit("system", update);
                round += 1;
                let inst = link_now(&state).installation.filter(|_| round >= master_at && control::pack_action(&ops, 0).is_none() && bank::can_master_unread(&state, gen));
                if let Some(inst) = inst {
                    let r = poll_exchange(&conn, &flashing, &hold, &links, gen, |c| c.serial_numbers(bus, 0));
                    if !current() {
                        break;
                    }
                    match r {
                        // held by a parameter write: asked again in a later round, no back-off
                        None => {}
                        Some(Ok(s)) if s.battery != SerialValue::NoAnswer => can_master_check(&state, gen, &inst, &s.battery),
                        _ => {
                            master_at = round + master_every;
                            master_every = (master_every * 2).min(32);
                        }
                    }
                }
            }
            let pairs = poll_pairs.lock().map(|p| p.clone()).unwrap_or_default();
            let (live_first, quiet) = poll_order(&addresses, &silent_packs, turn, &pairs);
            let (mut quiet_asked, mut waited_silent) = (0usize, Duration::ZERO);
            for (i, &address) in live_first.iter().chain(quiet.iter()).enumerate() {
                if !running.load(Ordering::SeqCst) || paused.load(Ordering::SeqCst) || hold.load(Ordering::SeqCst) > 0 {
                    break;
                }
                // the round's silent waits are used up: the rest waits for the next round, counted as nothing (packs
                // that answered last time come first then, the silent ones go on in turns)
                let is_quiet = i >= live_first.len();
                if !may_ask(waited_silent, is_quiet, quiet_asked) {
                    break;
                }
                if is_quiet {
                    quiet_asked += 1;
                }
                // a restarting pack is watched by its own action; asking it now would only wait for timeouts
                if control::pack_action(&ops, address) == Some("restart") {
                    continue;
                }
                // the time of the exchange itself, measured under the connection lock: waiting for another holder of
                // the port (a device query, a serial read) is no silence of this pack
                let mut took = Duration::ZERO;
                // the moment of the telemetry answer, for pairing two packs' readings (not the later status read)
                let mut read_at = 0i64;
                // the live cache's ticket before the exchange: a hard-stop sighting of this answer is kept only while the
                // board is still the one asked
                let sighting = state.ai_live.ticket(gen, Some(poll), address);
                // held by a parameter write meanwhile: the rest of the round is skipped, no pack counts as silent
                let Some(telemetry) = poll_exchange(&conn, &flashing, &hold, &links, gen, |c| {
                    let asked = std::time::Instant::now();
                    let r = c.telemetry(address);
                    took = asked.elapsed();
                    read_at = history::now_ms();
                    r
                }) else { break };
                // a pack silent to 0x42 (through its longer wait over a gateway) is not asked 0x44 in this round, and
                // counts as silent for the order of the next round (`poll_order`)
                let mute = telemetry.as_ref().is_err_and(|e| silent(e));
                if mute { silent_packs.insert(address); waited_silent += took; } else { silent_packs.remove(&address); }
                // the link works: the UI counts it now, not only after the status read that follows (`timing::CONN_LOST`)
                if telemetry.is_ok() {
                    let _ = app.emit("answer", ());
                }
                let status = if mute { Err(telemetry.as_ref().unwrap_err().clone()) }
                    else { let Some(s) = poll_exchange(&conn, &flashing, &hold, &links, gen, |c| c.status(address)) else { break }; s };
                let error = telemetry.as_ref().err().or(status.as_ref().err()).cloned();
                // A dead link (gateway closed the socket, broken pipe) does not heal by retrying: drop it and
                // stop polling. The UI reconnects on the "link-lost" event (or after its data timeout).
                if error.as_deref().is_some_and(|e| e == "not connected" || e.starts_with("I/O") || e.starts_with("connection closed")) {
                    if running.load(Ordering::SeqCst) {
                        if let Ok(mut c) = conn.lock() {
                            *c = None;
                        }
                        // tell the UI right away instead of letting it wait for its data timeout
                        let _ = app.emit("link-lost", error.clone().unwrap_or_default());
                    }
                    running.store(false, Ordering::SeqCst);
                    break;
                }
                if !current() {
                    running.store(false, Ordering::SeqCst);
                    break;
                }
                // notifications from this fresh answer, never from the UI's merged state
                notifications::answer(&state, gen, address, telemetry.as_ref().ok(), status.as_ref().ok());
                // the hard stop as the pack's own behaviour shows it (waiting for recharge, charge MOSFET off)
                if let Ok(st) = status.as_ref() {
                    profile::observe_hard_stop(&state, &Link { gen, installation: link_now(&state).installation }, address, st);
                    // the live cache keeps the sighting of this link apart (never a decision of its own)
                    if let Some(t) = sighting.filter(|_| profile::hard_stop_observation(st)) {
                        state.ai_live.hard_stop_seen(&t, ai_live::wall_ms());
                    }
                }
                let read_at = telemetry.is_ok().then_some(read_at);
                let update = PackUpdate { address, telemetry: telemetry.ok(), status: status.ok(), error, read_at, sent_at: None };
                if let (Ok(mut rec), Ok(v)) = (rec.lock(), serde_json::to_value(&update)) {
                    rec.pack(history::now_ms(), address, &v);
                }
                ai_live_label(&state, gen);
                state.ai_live.pack(gen, Some(poll), ai_live::kind_of(bus), address, update.telemetry.as_ref(), update.status.as_ref(), update.read_at, None, std::time::Instant::now());
                let answered = update.telemetry.is_some();
                let _ = app.emit("pack", update);
                // once per board on this connection, after it was bound: 0x51 for the OEM version kept in
                // `firmware_seen` (one more request per pack and connection, inside this cycle; never for the MCP side)
                if answered && oem_read(&state.ai_live, gen, poll, address, |go| {
                    poll_exchange(&conn, &flashing, &hold, &links, gen, |c| Ok(probe_device(address, oem_go(go, &running, &paused, &hold), || c.scan([address]))))
                }) {
                    maint::firmware_flush(&state, gen);
                }
            }
            turn = turn.wrapping_add(quiet_asked);
            if running.load(Ordering::SeqCst) && current() {
                // this round's answer times for the MCP server (from memory; the cache drops another link's)
                // never waits for the connection: an action holding it now just leaves this round's times out
                if let Some(t) = conn.try_lock().ok().and_then(|g| g.as_ref().map(|c| ai_live::timing_of(c.latency()))) {
                    state.ai_live.timing(gen, poll, t);
                }
                notifications::round_end(&app, &state);
            }
            let wait = Duration::from_millis(interval_ms).saturating_sub(started.elapsed());
            std::thread::sleep(wait.max(Duration::from_millis(100)));
        }
    });
    Ok(())
}

/// The poll loop's one 0x51 of a bound board (`ai_live::Cache::oem_read`): `exchange` runs it through `poll_exchange`
/// with the check `go` under the connection lock; held (None) or not sent leaves the board for a later round.
fn oem_read(cache: &ai_live::Cache, gen: u64, poll: u64, address: u8, exchange: impl FnOnce(&dyn Fn() -> bool) -> Option<Result<Option<Option<DeviceInfo>>, String>>) -> bool {
    cache.oem_read(gen, poll, address, |go| match exchange(go) {
        Some(Ok(Some(info))) => ai_live::Sent::Sent(info),
        _ => ai_live::Sent::NotSent,
    })
}

/// Whether the claimed 0x51 may go out now, checked under the connection lock: the claim still holds, the poll loop
/// still runs, and no history read or parameter write has the bus.
fn oem_go(go: &dyn Fn() -> bool, running: &AtomicBool, paused: &AtomicBool, hold: &AtomicUsize) -> bool {
    go() && running.load(Ordering::SeqCst) && !paused.load(Ordering::SeqCst) && hold.load(Ordering::SeqCst) == 0
}

/// The 0x51 of one address on the bounded probe path (`scan`): it leaves the polling's answer history and waits alone.
/// A held or refused bus sent nothing. An empty successful scan did send, even on timeout.
fn probe_device(address: u8, go: bool, scan: impl FnOnce() -> openbms_transport::Result<Vec<(u8, DeviceInfo)>>) -> Option<Option<DeviceInfo>> {
    if !go {
        return None;
    }
    // For a single valid address scan only propagates pre-send BusBusy and Refused.
    let found = scan().ok()?;
    Some(found.into_iter().find(|(a, _)| *a == address).map(|(_, d)| d))
}

/// The polling of link `gen` replaces the running one, checked under the connection lock: a reconnect counts up the
/// generation before it puts in its connection, so a poll asked for an old link never starts on the new one.
fn register_poll(state: &AppState, gen: u64) -> Result<Arc<AtomicBool>, String> {
    let _conn = lock(&state.conn)?;
    if link_now(state).gen != gen {
        return Err(LINK_CHANGED.into());
    }
    let running = Arc::new(AtomicBool::new(true));
    // stop the previous thread and install the new flag
    let mut current = state.polling.lock().map_err(|e| e.to_string())?;
    current.store(false, Ordering::SeqCst);
    *current = running.clone();
    Ok(running)
}

#[tauri::command]
fn stop_polling(state: State<AppState>) {
    if let Ok(p) = state.polling.lock() {
        p.store(false, Ordering::SeqCst);
    }
}

/// User cell entries (own and overridden models) as one JSON array in the app data directory.
fn user_cells_path(app: &AppHandle) -> Result<std::path::PathBuf, String> {
    let dir = app.path().app_data_dir().map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir.join("cells.user.json"))
}

#[tauri::command]
fn load_user_cells(app: AppHandle) -> Result<serde_json::Value, String> {
    let path = user_cells_path(&app)?;
    if !path.exists() {
        return Ok(serde_json::Value::Array(vec![]));
    }
    let text = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
    serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))
}

#[tauri::command]
fn save_user_cells(app: AppHandle, cells: serde_json::Value) -> Result<(), String> {
    if !cells.is_array() {
        return Err("expected an array of cells".into());
    }
    // one write at a time, each through its own temporary file, renamed into place, so neither a
    // crash nor two overlapping saves can leave a half-written or mixed database
    static WRITE: Mutex<()> = Mutex::new(());
    let _guard = WRITE.lock().map_err(|e| e.to_string())?;
    let path = user_cells_path(&app)?;
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let tmp = path.with_extension(format!("json.{}.{nanos}.tmp", std::process::id()));
    let text = serde_json::to_string_pretty(&cells).map_err(|e| e.to_string())?;
    if let Err(e) = std::fs::write(&tmp, text).and_then(|_| std::fs::rename(&tmp, &path)) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("{}: {e}", path.display()));
    }
    Ok(())
}

fn recordings_dir(app: &AppHandle) -> Result<std::path::PathBuf, String> {
    Ok(app.path().app_data_dir().map_err(|e| e.to_string())?.join("recordings"))
}

fn history_path(state: &State<AppState>) -> Result<std::path::PathBuf, String> {
    state.history.lock().map_err(|e| e.to_string())?.path().ok_or_else(|| "history database not open".into())
}

#[tauri::command]
fn history_status(state: State<AppState>) -> Result<history::Status, String> {
    Ok(state.history.lock().map_err(|e| e.to_string())?.status())
}

#[tauri::command]
fn history_settings(state: State<AppState>, settings: Settings) -> Result<history::Status, String> {
    state.history.lock().map_err(|e| e.to_string())?.set_settings(settings)
}

/// Installations in the database with their time span and packs.
#[tauri::command]
async fn history_sites(state: State<'_, AppState>) -> Result<Vec<history::SiteSpan>, String> {
    let path = history_path(&state)?;
    tauri::async_runtime::spawn_blocking(move || history::sites(&history::reader(&path)?)).await.map_err(|e| e.to_string())?
}

/// Chart data for a span: packs and master on a common grid, the cells of one pack, the alarms.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn history_series(
    state: State<'_, AppState>,
    site: String,
    from: i64,
    to: i64,
    packs: Vec<u8>,
    cells_pack: Option<u8>,
    max_points: usize,
) -> Result<history::Series, String> {
    let path = history_path(&state)?;
    tauri::async_runtime::spawn_blocking(move || history::series(&history::reader(&path)?, &site, from, to, &packs, cells_pack, max_points, true))
        .await
        .map_err(|e| e.to_string())?
}

/// The health report of an installation over a period (local days), with the pairs as stored for it. On a reader
/// connection: the recorder's lock is held only to look up the file.
#[tauri::command]
async fn health_report(state: State<'_, AppState>, site: String, from: i64, to: i64, pairs: Vec<health::Pair>) -> Result<health::Report, String> {
    let path = history_path(&state)?;
    tauri::async_runtime::spawn_blocking(move || {
        let db = history::reader(&path)?;
        let Some((from, to)) = health::site_span(&db, &site, from, to)? else { return Ok(health::Report { from, to, ..Default::default() }) };
        health::report(&db, &site, &health::local_days(from, to), &pairs)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Both balancing lanes of a pack in `slices` equal parts of the span: when its external balancer worked (computed from
/// the cells with the settings valid at the time, `balancer.rs`) and when its BMS balanced (reported bits). `devices`:
/// the installation's device setting as the UI holds it. On a reader connection, like the health report.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn balancer_timeline(state: State<'_, AppState>, site: String, pack: u8, from: i64, to: i64, devices: serde_json::Value, slices: usize) -> Result<balancer::Timeline, String> {
    let path = history_path(&state)?;
    tauri::async_runtime::spawn_blocking(move || balancer::timeline(&history::reader(&path)?, &site, pack, from, to, &balancer::Devices::parse(&devices), slices))
        .await
        .map_err(|e| e.to_string())?
}

/// The cell analysis of a pack over [from, to] from its raw rows (`cell_analysis.rs`): deviations per situation,
/// resistance from load steps, a class per cell, and `slices` heatmap columns. `devices`: the installation's device
/// setting as the UI holds it (rows where an external balancer is computed active are left out). On a reader
/// connection, like the health report.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn cell_analysis(state: State<'_, AppState>, site: String, pack: u8, from: i64, to: i64, devices: serde_json::Value, slices: usize) -> Result<cell_analysis::Analysis, String> {
    let path = history_path(&state)?;
    tauri::async_runtime::spawn_blocking(move || cell_analysis::analyse(&history::reader(&path)?, &site, pack, from, to, &balancer::Devices::parse(&devices), slices))
        .await
        .map_err(|e| e.to_string())?
}

/// Export a span to a file the user picked (JSON Lines or CSV): the chosen packs (none: no pack rows) and, with
/// `system`, the master.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn history_export(
    state: State<'_, AppState>,
    site: String,
    from: i64,
    to: i64,
    packs: Vec<u8>,
    system: bool,
    format: Format,
    path: String,
) -> Result<history::ExportStats, String> {
    let db = history_path(&state)?;
    tauri::async_runtime::spawn_blocking(move || history::export(&history::reader(&db)?, &site, from, to, &packs, system, format, std::path::Path::new(&path)))
        .await
        .map_err(|e| e.to_string())?
}

/// Import a JSON Lines recording (earlier versions, exports) for an installation.
#[tauri::command]
async fn history_import(state: State<'_, AppState>, path: String, site: String) -> Result<history::ImportStats, String> {
    let h = state.history.clone();
    tauri::async_runtime::spawn_blocking(move || h.lock().map_err(|e| e.to_string())?.import(std::path::Path::new(&path), &site))
        .await
        .map_err(|e| e.to_string())?
}

/// Folders the file dialogs start in: old recordings (to import) and exports.
#[tauri::command]
fn history_dirs(app: AppHandle) -> Result<(String, String), String> {
    let exports = app.path().app_data_dir().map_err(|e| e.to_string())?.join("exports");
    std::fs::create_dir_all(&exports).map_err(|e| e.to_string())?;
    Ok((recordings_dir(&app)?.display().to_string(), exports.display().to_string()))
}

fn parameters_dir(app: &AppHandle) -> Result<std::path::PathBuf, String> {
    Ok(app.path().app_data_dir().map_err(|e| e.to_string())?.join("parameters"))
}

/// Save a parameter file (TOML, built by the UI) and return its path.
#[tauri::command]
fn save_parameters(app: AppHandle, name: String, content: String) -> Result<String, String> {
    let dir = parameters_dir(&app)?;
    write_new(&dir, &name, &content).map(|p| p.display().to_string())
}

/// Write `content` to a new file `name` in `dir`, never over an existing one: on a collision the name gets a suffix
/// (`x_2.toml`, `x_3.toml`, …). Created exclusively, so a second export cannot truncate the first.
fn write_new(dir: &std::path::Path, name: &str, content: &str) -> Result<std::path::PathBuf, String> {
    use std::io::Write;
    // the name comes from the UI: keep it a plain file name
    if name.is_empty() || name.contains(['/', '\\', ':']) || name.starts_with('.') {
        return Err(format!("invalid file name: {name}"));
    }
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let (stem, ext) = match name.rfind('.') { Some(i) => (&name[..i], &name[i..]), None => (name, "") };
    for n in 1..1000 {
        let path = dir.join(if n == 1 { name.to_string() } else { format!("{stem}_{n}{ext}") });
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut f) => {
                return f.write_all(content.as_bytes()).map(|_| path.clone()).map_err(|e| format!("{}: {e}", path.display()));
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("{}: {e}", path.display())),
        }
    }
    Err(format!("no free file name for {name}"))
}

/// Show a file (or the folder itself) in the file manager. Only paths inside `dir`, so the UI cannot open
/// arbitrary files.
fn reveal(dir: &std::path::Path, path: Option<String>) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let target = match path.map(std::path::PathBuf::from) {
        // inside `dir` by its components, not only by its text (`dir/../x` starts with `dir` too)
        Some(p) if p.starts_with(dir) && !p.components().any(|c| c == std::path::Component::ParentDir) && p.exists() => p,
        _ => dir.to_path_buf(),
    };
    #[cfg(target_os = "macos")]
    let r = std::process::Command::new("open").arg("-R").arg(&target).spawn();
    #[cfg(target_os = "windows")]
    let r = std::process::Command::new("explorer").arg(format!("/select,{}", target.display())).spawn();
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let r = std::process::Command::new("xdg-open").arg(if target.is_dir() { &target } else { dir }).spawn();
    r.map(|_| ()).map_err(|e| e.to_string())
}

/// Show the history database (or the app data folder) in the file manager.
#[tauri::command]
fn reveal_history(app: AppHandle, path: Option<String>) -> Result<(), String> {
    reveal(&app.path().app_data_dir().map_err(|e| e.to_string())?, path)
}

/// Show a saved parameter export (or the parameters folder) in the file manager.
#[tauri::command]
fn reveal_parameters(app: AppHandle, path: Option<String>) -> Result<(), String> {
    reveal(&parameters_dir(&app)?, path)
}

/// Version and data folder for the About view.
#[derive(Serialize)]
struct AppInfo {
    version: String,
    data_dir: String,
}

#[tauri::command]
fn app_info(app: AppHandle) -> Result<AppInfo, String> {
    Ok(AppInfo {
        version: app.package_info().version.to_string(),
        data_dir: app.path().app_data_dir().map_err(|e| e.to_string())?.display().to_string(),
    })
}

/// The fixed web pages of the About view; the UI names one, never passes a URL.
fn link_url(which: &str) -> Option<&'static str> {
    Some(match which {
        "repo" => "https://github.com/privatecoder/openbms-monitor",
        "releases" => "https://github.com/privatecoder/openbms-monitor/releases",
        "changelog" => "https://github.com/privatecoder/openbms-monitor/blob/main/CHANGELOG.md",
        "issues" => "https://github.com/privatecoder/openbms-monitor/issues",
        "license" => "https://github.com/privatecoder/openbms-monitor/blob/main/LICENSE",
        "docs" => "https://github.com/privatecoder/seplos-emu1101-docs",
        _ => return None,
    })
}

/// Open one of the About view's pages in the default browser.
#[tauri::command]
fn open_link(which: String) -> Result<(), String> {
    let url = link_url(&which).ok_or_else(|| format!("unknown link: {which}"))?;
    #[cfg(target_os = "macos")]
    let r = std::process::Command::new("open").arg(url).spawn();
    #[cfg(target_os = "windows")]
    let r = std::process::Command::new("explorer").arg(url).spawn();
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let r = std::process::Command::new("xdg-open").arg(url).spawn();
    r.map(|_| ()).map_err(|e| e.to_string())
}

/// The standard macOS menu, except Quit: the predefined item sends `terminate:`, which ends the app without
/// an ExitRequested event, so a flash could be cut off. Our own item goes through `app.exit`, which can be refused.
#[cfg(target_os = "macos")]
fn macos_menu(app: &AppHandle) -> tauri::Result<tauri::menu::Menu<tauri::Wry>> {
    use tauri::menu::{AboutMetadata, Menu, MenuItem, PredefinedMenuItem as P, Submenu};
    let info = app.package_info();
    let about = AboutMetadata { name: Some(info.name.clone()), version: Some(info.version.to_string()), ..Default::default() };
    let quit = MenuItem::with_id(app, QUIT_ID, format!("Quit {}", info.name), true, Some("CmdOrCtrl+Q"))?;
    let app_menu = Submenu::with_items(app, info.name.clone(), true, &[
        &P::about(app, None, Some(about))?, &P::separator(app)?, &P::services(app, None)?, &P::separator(app)?,
        &P::hide(app, None)?, &P::hide_others(app, None)?, &P::show_all(app, None)?, &P::separator(app)?, &quit,
    ])?;
    let file = Submenu::with_items(app, "File", true, &[&P::close_window(app, None)?])?;
    let edit = Submenu::with_items(app, "Edit", true, &[
        &P::undo(app, None)?, &P::redo(app, None)?, &P::separator(app)?,
        &P::cut(app, None)?, &P::copy(app, None)?, &P::paste(app, None)?, &P::select_all(app, None)?,
    ])?;
    let view = Submenu::with_items(app, "View", true, &[&P::fullscreen(app, None)?])?;
    let window = Submenu::with_items(app, "Window", true, &[
        &P::minimize(app, None)?, &P::maximize(app, None)?, &P::separator(app)?, &P::close_window(app, None)?,
    ])?;
    Menu::with_items(app, &[&app_menu, &file, &edit, &view, &window])
}

#[cfg(target_os = "macos")]
const QUIT_ID: &str = "openbms-quit";

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let builder = tauri::Builder::default();
    #[cfg(target_os = "macos")]
    let builder = builder.menu(macos_menu).on_menu_event(|app, event| {
        if event.id() == QUIT_ID {
            if app.state::<AppState>().flashing.load(Ordering::SeqCst) {
                let _ = app.emit("firmware-busy", ());
            } else {
                app.exit(0);
            }
        }
    });
    builder
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(AppState::default())
        .manage(updater::Pending::default())
        .setup(|app| {
            let dir = app.path().app_data_dir()?;
            // an emptying asked for in the last run (`storage.rs`): before any database is open
            let empty_job = storage::apply_pending_empty(&dir);
            let path = dir.join("history.sqlite");
            let state = app.state::<AppState>();
            // every request of the app passes the bus rule (`wiring.rs`)
            wiring::install(&state);
            let _ = state.app.set(app.handle().clone());
            notifications::start(app.handle());
            // migrating a big file takes a while: off the setup thread, so the window opens meanwhile; the
            // recorder starts once the file is ready, the status says so until then
            if let Ok(mut h) = state.history.lock() {
                h.set_preparing(true);
                h.set_live(state.ai_live.clone());
            }
            let history = state.history.clone();
            std::thread::spawn(move || {
                let db = history::History::prepare(&path);
                let Ok(mut h) = history.lock() else { return };
                if let Err(e) = db.and_then(|db| h.attach(db, &path)) {
                    eprintln!("history: {e}");
                    h.failed(e);
                }
            });
            match maint_store::Store::open(&dir.join("maintenance.sqlite")) {
                Ok(s) => {
                    storage::finish_pending_empty(&s, &dir, empty_job);
                    if let Ok(mut m) = state.maint.lock() {
                        *m = Some(s);
                    }
                }
                Err(e) => eprintln!("maintenance: {e}"),
            }
            // the MCP server's live endpoint, while AI access is on
            let handle = app.handle().clone();
            tauri::async_runtime::spawn_blocking(move || ai_access::policy_changed(&handle));
            Ok(())
        })
        .on_window_event(|window, event| {
            // closing during a flash would cut it off and can leave the board without an application
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                if window.app_handle().state::<AppState>().flashing.load(Ordering::SeqCst) {
                    api.prevent_close();
                    let _ = window.emit("firmware-busy", ());
                }
            }
        })
        .invoke_handler(tauri::generate_handler![diagnosis::pack_diagnosis, diagnosis::pack_image_flags, diagnosis::pack_calibration, diagnosis::pack_soc_store, diagnosis::firmware_soc_store, ccl::ccl_step_read, ccl::ccl_step_write, list_ports, connect, connect_cancel, probe_other_bus, disconnect, scan, system_once, telemetry, serial_numbers, start_polling, stop_polling, set_poll_pairs, load_user_cells, save_user_cells, history_status, history_settings, history_sites, history_series, health_report, balancer_timeline, cell_analysis, history_export, history_import, history_dirs, storage::storage_overview, storage::storage_clear, storage::storage_delete_backups, storage::storage_empty, storage::storage_empty_retry, storage::storage_empty_drop, reveal_history, app_info, open_link, updater::update_check, updater::update_install, parameters, save_parameters, reveal_parameters, bms_memory::bms_clock, bms_memory::set_bms_clock, bms_memory::pack_live, bms_memory::pack_full_capacity, bms_memory::bms_calibrate, bms_memory::set_can_protocol, bms_memory::write_parameters, bms_memory::param_history, bms_memory::set_serial, bms_memory::write_name, uart1_id::bank_mark_gone, bms_memory::bms_history, bms_memory::bms_history_cancel, bms_memory::bms_archive_packs, bms_memory::bms_archive, bms_memory::save_bms_history, bank::bank_confirm, bank::bank_reads_done, control::pack_restart, control::pack_on_off, control::pack_heater, control::pack_clear_history, control::pack_set_remaining, control::pack_set_learned_full, marker::marker_read, marker::marker_set, firmware::firmware_check_image, bench::bench_scan, firmware::firmware_start, firmware::firmware_series_begin, firmware::firmware_series_end, firmware::firmware_series_end_idle, firmware::firmware_recovery_probe, firmware::firmware_recovery_start, firmware::firmware_group0, firmware::firmware_recheck, firmware::firmware_post_end, firmware::reveal_firmware_logs, maint::maint_installations, maint::maint_installations_of, maint::maint_save_installation, maint::maint_create_installation, installations::installations_migrate, installations::installation_settings, installations::set_installation_setting, installations::installation_packs_init, installations::set_installation_cell_types, installations::installation_overview, installations::installation_merge, installations::installation_archive, installations::installation_rename, installations::installation_delete, installations::installation_snapshots, installations::logs_unassigned, installations::installation_export, installations::installation_import_inspect, installations::installation_import_apply, installations::installation_imports_open, installations::installation_import_discard, installations::installation_import_abandon, maint::maint_adopt_master_serial, maint::maint_alerts, maint::maint_clear_pending, maint::maint_discard_latent_marker, maint::maint_live, maint::maint_scan_packs, maint::maint_scan_cancel, maint::maint_halt, maint::maint_release, maint::maint_expected_slaves, profile::firmware_profile, profile::firmware_profile_check, profile::hard_stops, profile::pack_probe, profile::pack_probes, profile::access_view, profile::patch_proof_confirm, profile::patch_proof_revoke, capture::capture_start, capture::capture_stop, capture::capture_clear, capture::capture_status, link_timing, link_state, capture::capture_export, notifications::notify_texts, notifications::notify_test, notifications::notify_status, wiring::set_wiring, mqtt_source::connect_mqtt, mqtt_source::load_mqtt_settings, mqtt_source::save_mqtt_settings, full_detect::soc_snapshot_read, full_detect::full_detect_read, full_detect::full_detect_write, ai_access::ai_access, ai_access::set_ai_access, ai_access::ai_access_check])
        .build(tauri::generate_context!())
        .expect("error while running OpenBMS Monitor")
        .run(|app, event| {
            // app.exit (our Quit menu item) and closing the last window end up here. macOS Dock -> Quit and
            // logout send `terminate:` straight to NSApplication; tao has no hook for that, so it cannot be refused.
            if let tauri::RunEvent::ExitRequested { api, .. } = event {
                if app.state::<AppState>().flashing.load(Ordering::SeqCst) {
                    api.prevent_exit();
                    let _ = app.emit("firmware-busy", ());
                }
            }
        });
}

#[cfg(test)]
mod oem_read_tests {
    use super::*;

    #[test]
    fn a_busy_or_refused_probe_releases_the_claim_but_a_silent_probe_consumes_it() {
        use openbms_transport::Error;
        for error in [Error::BusBusy(std::time::Duration::from_secs(1)), Error::Refused("bus-polled".into())] {
            let cache = ai_live::Cache::default();
            cache.begin(1, Some("a".into()), Some(1));
            let poll = cache.roster(1, &[2]);
            cache.board_changed(1, 2, true, Some(5));
            assert!(cache.bound(1, 2, 5));
            assert!(!oem_read(&cache, 1, poll, 2, |go| Some(Ok(probe_device(2, go(), || Err(error))))));
            let writes = std::cell::Cell::new(0);
            let dispatch = |go: &dyn Fn() -> bool| Some(Ok(probe_device(2, go(), || {
                writes.set(writes.get() + 1);
                Ok(vec![])
            })));
            assert!(oem_read(&cache, 1, poll, 2, dispatch));
            assert!(!oem_read(&cache, 1, poll, 2, dispatch));
            assert_eq!(writes.get(), 1);
        }
    }

    /// The poll loop's dispatch with a fake exchange: the poll loop stopped, a history read or a parameter write took
    /// the bus after 0x44, or the bus was held (`poll_exchange` gives None): nothing is sent and the board is asked in
    /// a later round; once sent, never again on this link.
    #[test]
    fn the_poll_loops_oem_read_sends_only_while_its_claim_and_the_bus_allow() {
        let cache = ai_live::Cache::default();
        cache.begin(1, Some("a".into()), Some(1));
        let poll = cache.roster(1, &[2]);
        cache.board_changed(1, 2, true, Some(5));
        cache.bound(1, 2, 5);
        let (running, paused, hold) = (AtomicBool::new(true), AtomicBool::new(false), AtomicUsize::new(0));
        let requests = std::cell::Cell::new(0);
        let info = DeviceInfo { device_name: "x".into(), firmware_version: "16.06".into(), can_protocol: "CAN:Victron".into() };
        let exchange = |go: &dyn Fn() -> bool| {
            let send = oem_go(go, &running, &paused, &hold);
            if send {
                requests.set(requests.get() + 1);
            }
            Some(Ok(send.then(|| Some(info.clone()))))
        };
        for (flag, set) in [(&running, false), (&paused, true)] {
            flag.store(set, Ordering::SeqCst);
            assert!(!oem_read(&cache, 1, poll, 2, exchange));
            flag.store(!set, Ordering::SeqCst);
        }
        hold.store(1, Ordering::SeqCst);
        assert!(!oem_read(&cache, 1, poll, 2, exchange));
        hold.store(0, Ordering::SeqCst);
        // held before the connection lock: `poll_exchange` gave None
        assert!(!oem_read(&cache, 1, poll, 2, |_| None));
        assert_eq!(requests.get(), 0);
        assert!(oem_read(&cache, 1, poll, 2, exchange));
        assert!(!oem_read(&cache, 1, poll, 2, exchange));
        assert_eq!(requests.get(), 1);
        assert_eq!(cache.copy().meta[&2].firmware.oem.as_ref().map(|o| o.source), Some(ai_live::ObsSource::Scan));
    }
}

#[cfg(test)]
mod port_reservation_tests {
    use super::*;

    #[test]
    fn dispatch_checks_and_returns_one_link_snapshot() {
        let state = AppState::default();
        new_link(&state, Some("A".into()));
        let snapshot = link_now(&state);
        let gen = snapshot.gen;
        new_link(&state, Some("B".into()));
        let checked = step_link(snapshot, Some(gen)).unwrap();
        assert_eq!((checked.gen, checked.installation.as_deref()), (gen, Some("A")));
        assert_eq!(register_poll(&state, checked.gen).unwrap_err(), LINK_CHANGED);
        assert_eq!(step_link(link_now(&state), Some(gen)).unwrap_err(), LINK_CHANGED);
    }

    #[test]
    fn a_search_and_a_poll_stay_on_the_link_they_began_on() {
        let state = AppState::default();
        new_link(&state, Some("inst-a".into()));
        let at = step_link(link_now(&state), None).unwrap();
        // the first address: the same link reaches the connection (none in a test)
        assert_eq!(with_link(&state.conn, &state.flashing, &state.link, &at, |_| Ok(())).unwrap_err(), "not connected");
        // a disconnect and reconnect between two addresses: the rest of the search is refused, never sent
        new_link(&state, None);
        new_link(&state, Some("inst-a".into()));
        assert_eq!(with_link(&state.conn, &state.flashing, &state.link, &at, |_| Ok(())).unwrap_err(), LINK_CHANGED);
        assert_eq!(step_link(link_now(&state), Some(at.gen)).unwrap_err(), LINK_CHANGED);
        // a poll asked for the old link: not registered, the running flag stays
        let flag = state.polling.lock().unwrap().clone();
        assert_eq!(register_poll(&state, at.gen).unwrap_err(), LINK_CHANGED);
        assert!(Arc::ptr_eq(&flag, &state.polling.lock().unwrap()));
        // the poll thread of the old link sends nothing on the new one
        let hold = AtomicUsize::new(0);
        assert_eq!(poll_exchange(&state.conn, &state.flashing, &hold, &state.link, at.gen, |_| Ok(())), Some(Err(LINK_CHANGED.to_string())));
        let now = link_now(&state).gen;
        assert!(register_poll(&state, now).is_ok());
        assert_eq!(poll_exchange(&state.conn, &state.flashing, &hold, &state.link, now, |_| Ok(())), Some(Err("not connected".to_string())));
    }

    #[test]
    fn a_second_parameter_export_of_the_same_name_gets_its_own_file() {
        let dir = std::env::temp_dir().join(format!("openbms-param-export-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let a = write_new(&dir, "Parameter_pack00.toml", "first").unwrap();
        let b = write_new(&dir, "Parameter_pack00.toml", "second").unwrap();
        let c = write_new(&dir, "Parameter_pack00.toml", "third").unwrap();
        assert_eq!(a.file_name().unwrap(), "Parameter_pack00.toml");
        assert_eq!(b.file_name().unwrap(), "Parameter_pack00_2.toml");
        assert_eq!(c.file_name().unwrap(), "Parameter_pack00_3.toml");
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "first");
        assert_eq!(std::fs::read_to_string(&b).unwrap(), "second");
        assert!(write_new(&dir, "../x.toml", "").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_poll_round_asks_the_answering_packs_first_and_the_silent_ones_in_turns() {
        let silent: std::collections::BTreeSet<u8> = [2, 3, 5].into();
        assert_eq!(poll_order(&[0, 1, 2, 3, 4, 5], &silent, 0, &[]), (vec![0, 1, 4], vec![2, 3, 5]));
        assert_eq!(poll_order(&[0, 1, 2, 3, 4, 5], &silent, 2, &[]), (vec![0, 1, 4], vec![5, 2, 3]));
        assert_eq!(poll_order(&[0, 1], &Default::default(), 7, &[]), (vec![0, 1], vec![]));
        // a pair's partner follows its first pack; a silent partner stays with the silent ones
        let none = Default::default();
        assert_eq!(poll_order(&[0, 1, 2, 3, 4, 5], &none, 0, &[(5, 0), (2, 4)]).0, vec![0, 5, 1, 2, 4, 3]);
        let silent5 = [5].into_iter().collect();
        assert_eq!(poll_order(&[0, 1, 2, 3, 4, 5], &silent5, 0, &[(5, 0)]), (vec![0, 1, 2, 3, 4], vec![5]));
    }

    #[test]
    fn a_round_ends_after_its_silent_waits_but_always_tries_one_silent_pack() {
        let budget = openbms_transport::timing::ROUND_SILENT_BUDGET;
        // packs that fall silent during the round: their waits end it
        assert!(may_ask(budget - Duration::from_millis(1), false, 0));
        assert!(!may_ask(budget, false, 0));
        // long answers of the others cost no budget, and one silent pack is tried anyway
        assert!(may_ask(budget, true, 0));
        assert!(!may_ask(budget, true, 1));
        assert!(may_ask(Duration::ZERO, true, 5));
    }

    #[test]
    fn only_a_timeout_counts_as_a_silent_pack() {
        assert!(silent(&openbms_transport::Error::Timeout(Duration::from_millis(1500)).to_string()));
        assert!(!silent(&openbms_transport::Error::Closed.to_string()));
        assert!(!silent(&openbms_transport::Error::Proto(openbms_proto::Error::Rtn(2)).to_string()));
    }

    #[test]
    fn system_ports_are_not_offered() {
        for p in ["/dev/cu.debug-console", "/dev/tty.debug-console", "/dev/cu.Bluetooth-Incoming-Port", "/dev/tty.Bluetooth-Incoming-Port", "/dev/cu.wlan-debug", "/dev/tty.wlan-debug"] {
            assert!(!rs485_candidate(p), "{p}");
        }
        for p in ["/dev/cu.test", "/dev/tty.usbserial-test", "COM3", "/dev/ttyUSB0", "/dev/cu.debug-console-2"] {
            assert!(rs485_candidate(p), "{p}");
        }
    }

    #[test]
    fn only_one_operation_can_reserve_the_port_until_its_guard_drops() {
        let busy = Arc::new(AtomicBool::new(false));
        let slot = reserve_port(&busy).expect("first operation owns the port");
        assert!(reserve_port(&busy).is_none());
        drop(slot);
        assert!(reserve_port(&busy).is_some());
    }

    #[test]
    fn a_parameter_read_waits_for_a_write_of_the_same_pack() {
        let state = AppState::default();
        let write = control::reserve_pack(&state, 2, "params").unwrap();
        let e = read_parameters(&state, 2).unwrap_err();
        assert!(e.contains("pack-busy") && e.contains("params"), "{e}");
        // another pack is not held up (it fails here only for the missing connection)
        assert_eq!(read_parameters(&state, 3).unwrap_err(), "not connected");
        drop(write);
        assert_eq!(read_parameters(&state, 2).unwrap_err(), "not connected");
        // the bus is the link's own, never the global one: without a profile for the link nothing is read
        *state.bus.lock().unwrap() = Some(Bus::CanSocketBus);
        assert_eq!(read_parameters(&state, 2).unwrap_err(), "not connected");
    }

    #[test]
    fn the_poll_pause_holds_until_every_write_ends_also_on_an_error() {
        let state = AppState::default();
        let failing = |state: &AppState| -> Result<(), String> {
            let _pause = PollPause::hold(&state.params_pause);
            assert!(polling_paused(state));
            Err("timeout".into())
        };
        assert!(failing(&state).is_err());
        assert!(!polling_paused(&state));
        let a = PollPause::hold(&state.params_pause);
        let b = PollPause::hold(&state.params_pause);
        drop(a);
        assert!(polling_paused(&state), "the other write still runs");
        // a poll exchange is skipped while held, not failed
        assert!(poll_exchange(&state.conn, &state.flashing, &state.params_pause, &state.link, link_now(&state).gen, |_| Ok(())).is_none());
        drop(b);
        assert!(!polling_paused(&state));
        assert_eq!(poll_exchange(&state.conn, &state.flashing, &state.params_pause, &state.link, link_now(&state).gen, |_| Ok(())), Some(Err("not connected".to_string())));
        // a history read pauses as before
        state.memory_busy.store(true, Ordering::SeqCst);
        assert!(polling_paused(&state));
    }

    #[test]
    fn no_step_runs_on_a_connection_changed_since_the_action_began() {
        let state = AppState::default();
        let at = link_now(&state);
        let step = |at: &Link| with_link(&state.conn, &state.flashing, &state.link, at, |_| Ok(()));
        assert_eq!(step(&at).unwrap_err(), "not connected");
        new_link(&state, Some("other".into()));
        assert_eq!(step(&at).unwrap_err(), LINK_CHANGED);
        assert_eq!(step(&link_now(&state)).unwrap_err(), "not connected");
    }

    #[test]
    fn a_busy_port_names_the_running_action() {
        let state = AppState::default();
        assert_eq!(current_action(&state), None);
        let v: serde_json::Value = serde_json::from_str(&port_busy_error(current_action(&state))).unwrap();
        assert_eq!(v, serde_json::json!({ "kind": "busy", "action": null }));
        *state.maint_action.lock().unwrap() = Some("scan");
        assert_eq!(current_action(&state), Some("scan"));
        let v: serde_json::Value = serde_json::from_str(&port_busy_error(current_action(&state))).unwrap();
        assert_eq!(v, serde_json::json!({ "kind": "busy", "action": "scan" }));
        *state.maint_action.lock().unwrap() = None;
        state.flashing.store(true, Ordering::SeqCst);
        assert_eq!(current_action(&state), Some("flash"));
    }
}
