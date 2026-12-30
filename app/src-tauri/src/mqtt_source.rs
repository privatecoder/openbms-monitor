//! The "Home Assistant (MQTT)" source: the Seplos BMS add-on's OpenBMS feed read from an MQTT broker instead of the
//! RS485 bus (`docs/exchange/openbms-feed-v1.md`, decoding in `feed.rs`).

use crate::feed::{self, Accept, FeedMeta, SourceState};
use crate::{bank, control, history, link_now, maint, new_link, notifications, profile, AppState, Connected, Link, PackUpdate, SourceKind, SystemUpdate};
use openbms_transport::Bus;
use rumqttc::{Client, Connection, Event, MqttOptions, Packet, QoS, Transport};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tauri::{Emitter, State};
use openbms_proto::ccl::CclStep;
use openbms_proto::params::Parameters;
use openbms_proto::{DeviceInfo, SerialValue};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use tauri::{AppHandle, Manager};

/// The broker and the add-on's topic prefix (`mqtt_topic`, default `seplos`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MqttSettings {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub password: String,
    pub tls: bool,
    pub base: String,
}

fn settings_path(app: &AppHandle) -> Result<PathBuf, String> {
    let dir = app.path().app_data_dir().map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir.join("mqtt.json"))
}

/// The broker an installation keeps (`maint_store` table `mqtt`): everything but the password.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrokerConfig {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub tls: bool,
    pub base: String,
}

impl BrokerConfig {
    pub fn of(s: &MqttSettings) -> Self {
        Self { host: s.host.clone(), port: s.port, user: s.user.clone(), tls: s.tls, base: s.base.clone() }
    }
    fn with_password(self, password: String) -> MqttSettings {
        MqttSettings { host: self.host, port: self.port, user: self.user, password, tls: self.tls, base: self.base }
    }
}

/// An installation's password, bound to the broker it was given for: after a change of host, port, TLS or user it is
/// never sent (a password of broker A must not go to broker B). The topic prefix is no part of the binding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Bound {
    host: String,
    port: u16,
    tls: bool,
    user: String,
    password: String,
}

impl Bound {
    fn fits(&self, c: &BrokerConfig) -> bool {
        (self.host.as_str(), self.port, self.tls, self.user.as_str()) == (c.host.as_str(), c.port, c.tls, c.user.as_str())
    }
}

/// `mqtt.json` in the app data: each installation's password. Never in an installation export. "View only" settings are
/// transient: a `view_only` entry (or the flat `MqttSettings` of earlier versions) is read only to be cleared.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Passwords {
    version: u32,
    view_only: Option<MqttSettings>,
    #[serde(default)]
    installations: std::collections::BTreeMap<String, Bound>,
}

/// One read-modify-write of `mqtt.json` at a time.
static FILE: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn read_passwords(path: &Path) -> Result<Passwords, String> {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Passwords { version: 2, ..Default::default() }),
        Err(e) => return Err(e.to_string()),
    };
    if let Ok(p) = serde_json::from_slice::<Passwords>(&bytes) {
        if p.version >= 2 {
            return Ok(p);
        }
    }
    match serde_json::from_slice::<MqttSettings>(&bytes) {
        Ok(old) => Ok(Passwords { version: 2, view_only: Some(old), installations: Default::default() }),
        // a damaged file is never overwritten silently
        Err(e) => Err(format!("mqtt.json is not readable: {e}")),
    }
}

/// The settings to show: an installation's broker (from its store row) with its password if bound to that broker;
/// none for "view only", whose legacy entry is cleared.
pub(crate) fn load_from(path: &Path, installation: Option<(&str, Option<BrokerConfig>)>) -> Option<MqttSettings> {
    let file = read_passwords(path).ok();
    match installation {
        // „Nur ansehen“ keeps nothing: a broker an earlier build kept for it (with its password) is dropped, not offered
        None => {
            if file.is_some_and(|f| f.view_only.is_some()) {
                let _ = forget_view_only(path);
            }
            None
        }
        Some((id, config)) => {
            let config = config?;
            let password = file.and_then(|f| f.installations.get(id).filter(|b| b.fits(&config)).map(|b| b.password.clone())).unwrap_or_default();
            Some(config.with_password(password))
        }
    }
}

/// Keep `s` as `installation`'s password bound to its broker; „Nur ansehen“ keeps nothing (an earlier one goes).
pub(crate) fn save_to(path: &Path, installation: Option<&str>, s: &MqttSettings) -> Result<(), String> {
    let _lock = FILE.lock().map_err(|e| e.to_string())?;
    let mut file = read_passwords(path)?;
    file.version = 2;
    match installation {
        None => file.view_only = None,
        Some(id) => {
            file.installations.insert(id.to_owned(), Bound { host: s.host.clone(), port: s.port, tls: s.tls, user: s.user.clone(), password: s.password.clone() });
        }
    }
    write_file(path, &file)
}

/// The "view only" broker of an earlier build goes from the file (a file that cannot be read stays as it is).
fn forget_view_only(path: &Path) -> Result<(), String> {
    let _lock = FILE.lock().map_err(|e| e.to_string())?;
    let mut file = read_passwords(path)?;
    if file.view_only.take().is_some() {
        file.version = 2;
        write_file(path, &file)?;
    }
    Ok(())
}

/// An installation is gone: its password too.
pub(crate) fn forget_in(path: &Path, installation: &str) -> Result<(), String> {
    let _lock = FILE.lock().map_err(|e| e.to_string())?;
    let mut file = read_passwords(path)?;
    if file.installations.remove(installation).is_some() {
        write_file(path, &file)?;
    }
    Ok(())
}

/// Written readable by the user only: the file holds broker passwords.
fn write_file(path: &Path, file: &Passwords) -> Result<(), String> {
    let text = serde_json::to_vec_pretty(file).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("json.tmp");
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp).map_err(|e| e.to_string())?;
        f.write_all(&text).map_err(|e| e.to_string())?;
        f.sync_all().map_err(|e| e.to_string())?;
    }
    #[cfg(not(unix))]
    std::fs::write(&tmp, &text).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, path).map_err(|e| e.to_string())
}

/// The broker of `installation` (its stored row, its password if bound to that broker); none for "view only".
#[tauri::command]
pub fn load_mqtt_settings(app: AppHandle, state: State<'_, AppState>, installation: Option<String>) -> Option<MqttSettings> {
    let path = settings_path(&app).ok()?;
    match installation {
        None => load_from(&path, None),
        Some(id) => {
            let config = maint::with_store(&state, |s| s.mqtt(&id)).ok().flatten().and_then(|t| serde_json::from_str::<BrokerConfig>(&t).ok());
            load_from(&path, Some((&id, config)))
        }
    }
}

/// Keep the broker: for `installation` in its store row (no password) and its password locally; "view only" keeps
/// nothing (a legacy entry is cleared).
#[tauri::command]
pub fn save_mqtt_settings(app: AppHandle, state: State<'_, AppState>, installation: Option<String>, settings: MqttSettings) -> Result<(), String> {
    if settings.host.trim().is_empty() || settings.port == 0 || settings.base.is_empty() || settings.base.contains(['+', '#']) {
        return Err("invalid broker settings".into());
    }
    let path = settings_path(&app)?;
    match &installation {
        None => save_to(&path, None, &settings),
        Some(id) => {
            let store_text = |e: maint::MaintError| serde_json::to_string(&e).unwrap_or_default();
            let old = maint::with_store(&state, |s| {
                s.installation(id)?;
                s.mqtt(id)
            })
            .map_err(store_text)?;
            save_both(&path, id, &settings, old, |data| maint::with_store(&state, |s| s.set_mqtt(id, data)).map_err(store_text))
        }
    }
}

/// The installation's broker in its store row (`set`) and its password in `mqtt.json` as one change: a password file
/// that cannot be read is found before the row changes, and a failed password write puts the row (`old`) back.
pub(crate) fn save_both(path: &Path, id: &str, settings: &MqttSettings, old: Option<String>, mut set: impl FnMut(Option<&str>) -> Result<(), String>) -> Result<(), String> {
    read_passwords(path)?;
    let config = serde_json::to_string(&BrokerConfig::of(settings)).map_err(|e| e.to_string())?;
    set(Some(&config))?;
    if let Err(e) = save_to(path, Some(id), settings) {
        let _ = set(old.as_deref());
        return Err(e);
    }
    Ok(())
}

/// An installation was deleted: drop its password (a failure only leaves an unused entry).
pub(crate) fn forget(app: &AppHandle, installation: &str) {
    if let Ok(path) = settings_path(app) {
        let _ = forget_in(&path, installation);
    }
}

// ---- the source's state and what a message makes of it (pure) ------------------------------------------------------

/// What the UI shows of the feed (event "feed").
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct FeedView {
    /// Set when emitting the event, after the new boot has started its recorder session.
    pub gen: u64,
    /// "waiting" (no measurement of this boot yet), "live", "off" (switched off in the add-on), "offline" (the add-on
    /// reports itself gone), "broker" (the connection to the broker failed; the client reconnects), "denied" (the broker
    /// refused the feed subscription)
    pub state: &'static str,
    /// the broker connection's error while state is "broker"
    pub link_error: Option<String>,
    pub boot: Option<String>,
    /// the add-on restarted: live samples and hysteresis start over
    pub boot_changed: bool,
    /// the add-on's clock minus the Monitor's at the latest message (ms)
    pub skew_ms: Option<i64>,
    /// whether the version the messages showed is supported (None: none showed one yet); for the live cache only
    #[serde(skip)]
    pub version_supported: Option<bool>,
    /// "feed version 2 not supported" and the like
    pub version_error: Option<String>,
    /// the bus the add-on polls (its meta): "uart1" the CAN socket, with the master's values; "uart0" RS485-1/2
    pub bus: Option<String>,
    pub packs: Vec<MetaPackView>,
}

/// Identity and parameters of one pack as the add-on last read them.
#[derive(Debug, Clone, Serialize, PartialEq, Default)]
pub struct MetaPackView {
    pub address: u8,
    pub device: Option<DeviceInfo>,
    pub battery_serial: Option<SerialValue>,
    pub bms_serial: Option<SerialValue>,
    pub parameters: Option<Parameters>,
    /// when the parameters were read (add-on clock, ms)
    pub parameters_at: Option<i64>,
    /// the read-capability mask of the board's EMU1101-EXT identity (64/03) as the add-on read it; None: none known
    pub read_caps: Option<u16>,
    /// the master's CCL decrease step as the add-on last confirmed it, shown read-only; None: no confirmed value
    pub ccl: Option<CclStep>,
    /// when the add-on read `ccl` (add-on clock, ms)
    pub ccl_at: Option<i64>,
}

/// What a 0x51 answer gives the live cache: the OEM numbers and the CAN code (`ai_live::device_of`).
type DeviceSeen = (Option<(u8, u8)>, Option<Option<u8>>);

#[derive(Debug)]
#[allow(clippy::large_enum_variant)] // short-lived, one per feed message; boxing buys nothing here
pub enum Effect {
    /// a pack answer: the UI update, and the row for the recorder (`read_at` = 0x42 time, `t` = status time)
    Pack { ui: PackUpdate, record_t: i64, record: Value },
    System { ui: SystemUpdate, t: i64 },
    Feed(FeedView),
    /// the add-on restarted: a new link, bank check, notifications and recording session
    NewBoot,
    /// the battery serial of address 0, for the installation's master check
    MasterSerial(SerialValue),
    /// what the add-on read of a pack's firmware (0x51 numbers and CAN code, its 64/03), for the live cache; queued
    /// after the boot's `NewBoot`, so it lands in the resulting generation; `t`: the add-on's time of the read
    /// each part with the add-on's own time of that read
    Firmware { address: u8, device: Option<(DeviceSeen, i64)>, identity: Option<(openbms_read::catalog::ExtSeen, i64)> },
    /// the master's CCL step as the add-on read it (with its time), or None: withdrawn in this boot; for the live cache,
    /// after the boot's `NewBoot`
    Ccl(Option<(CclStep, i64)>),
    /// a newer parameter block of a pack (from its meta or a sample), projected here (device name dropped) with the
    /// add-on's time of the read: only the projection reaches the live cache
    Params { address: u8, view: openbms_read::params_view::View, t: i64 },
    RoundEnd,
}

/// The feed view as the live cache keeps it (`openbms_read::live::FeedLive`): typed values only, no broker or version
/// text, the add-on's parameter time as its own.
pub fn feed_live(v: &FeedView) -> openbms_read::live::FeedLive {
    let known = |s: &Option<SerialValue>| matches!(s, Some(SerialValue::Set { .. }));
    openbms_read::live::FeedLive {
        state: v.state,
        since: None,
        bus: v.bus.as_deref().map(|b| match b {
            "uart1" => "can",
            "uart0" => "rs485",
            _ => "unknown",
        }),
        skew_ms: v.skew_ms,
        version_supported: v.version_supported,
        boot_changed: v.boot_changed,
        packs: v
            .packs
            .iter()
            .map(|p| openbms_read::live::FeedPack {
                address: p.address,
                device_known: p.device.is_some(),
                identity_known: p.read_caps.is_some(),
                serials_known: known(&p.bms_serial) || known(&p.battery_serial),
                ccl_known: p.ccl.is_some(),
                params_source_t_ms: p.parameters.as_ref().and(p.parameters_at),
            })
            .collect(),
    }
}

/// The feed's projected parameter block of `address` into the live section `parameters` of link `link`, with the
/// add-on's time of the read; never stored.
pub fn feed_params(cache: &crate::ai_live::Cache, link: u64, address: u8, view: openbms_read::params_view::View, t: i64) -> bool {
    let Some(tk) = cache.ticket(link, None, address) else { return false };
    let mut o = crate::ai_live::obs(tk, Ok(crate::ai_live::Diag::Parameters(view)), None, None, crate::ai_live::ObsSource::Feed);
    o.obs.at_ms = t;
    cache.diag(crate::ai_live::Section::Parameters, o)
}

/// How often the feed state goes to the UI while nothing about it changes (for the clock offset).
const FEED_EVERY_MS: i64 = 10_000;

#[derive(Default)]
pub struct Feeder {
    base: String,
    source: SourceState,
    on: bool,
    available: bool,
    measured: bool,
    master_sent: bool,
    version_error: Option<String>,
    link_error: Option<String>,
    /// the broker refused the feed subscription (ACL of the account)
    denied: bool,
    /// the feed version the add-on's messages showed: supported or not; None: none showed one yet
    version_ok: Option<bool>,
    bus: Option<String>,
    packs: BTreeMap<u8, MetaPackView>,
    /// per pack the add-on's time of the device info and of the identity last handed to the live cache in this boot:
    /// a repeated or older part is not handed on again (its age stays the first receipt's)
    firmware_t: BTreeMap<u8, (Option<i64>, Option<i64>)>,
    /// the add-on's time of the master's CCL step last handed to the live cache in this boot (a repeat is not handed on)
    ccl_t: Option<i64>,
    /// the master's identity last handed to the live cache in this boot: only another one resets `ccl_t`
    ccl_identity: Option<openbms_read::catalog::ExtSeen>,
    skew: Option<i64>,
    sent_view: Option<FeedView>,
    sent_at_mono: i64,
}

impl Feeder {
    pub fn new(base: &str) -> Self {
        Self { base: base.trim_end_matches('/').to_owned(), available: true, ..Default::default() }
    }

    pub fn topics(&self) -> [String; 2] {
        [format!("{}/openbms/v1/#", self.base), format!("{}/availability", self.base)]
    }

    /// Both subscriptions in one request, so the broker's answer lists them in this order (`subscribed`).
    pub fn filters(&self) -> Vec<rumqttc::SubscribeFilter> {
        self.topics().into_iter().map(|t| rumqttc::SubscribeFilter::new(t, QoS::AtMostOnce)).collect()
    }

    fn view(&self, boot_changed: bool) -> FeedView {
        let state = if self.denied {
            "denied"
        } else if self.link_error.is_some() {
            "broker"
        } else if !self.available {
            "offline"
        } else if self.source.boot().is_some() && !self.on {
            "off"
        } else if self.measured {
            "live"
        } else {
            "waiting"
        };
        FeedView {
            gen: 0,
            state,
            boot: self.source.boot().map(str::to_owned),
            boot_changed,
            skew_ms: self.skew,
            version_supported: self.version_ok,
            version_error: self.version_error.clone(),
            link_error: self.link_error.clone(),
            bus: self.bus.clone(),
            packs: self.packs.values().cloned().collect(),
        }
    }

    /// The feed view when it changed (or every `FEED_EVERY_MS` for the clock offset, or on a boot change).
    fn feed_effect(&mut self, out: &mut Vec<Effect>, boot_changed: bool, mono_ms: i64, force: bool) {
        let v = self.view(boot_changed);
        let same = self.sent_view.as_ref().is_some_and(|s| FeedView { skew_ms: v.skew_ms, ..s.clone() } == v);
        if !force && !boot_changed && same && mono_ms - self.sent_at_mono < FEED_EVERY_MS {
            return;
        }
        self.sent_view = Some(FeedView { boot_changed: false, ..v.clone() });
        self.sent_at_mono = mono_ms;
        out.push(Effect::Feed(v));
    }

    fn params(&mut self, address: u8, part: &feed::Part<Vec<u8>>, out: &mut Vec<Effect>) -> bool {
        let Ok(block) = &part.value else { return false };
        // a block that does not parse, or names another pack, is no block of this one: nothing changes (a corrected
        // block of the same time is taken)
        let Some(p) = Parameters::parse(block).ok().filter(|p| p.address == address) else { return false };
        let entry = self.packs.entry(address).or_insert_with(|| MetaPackView { address, ..Default::default() });
        if entry.parameters_at.is_some_and(|t| t >= part.t) {
            return false;
        }
        // the projection only (no device name) goes on to the live cache
        out.push(Effect::Params { address, view: openbms_read::params_view::View::of(&p), t: part.t });
        entry.parameters = Some(p);
        entry.parameters_at = Some(part.t);
        true
    }

    fn meta(&mut self, m: &FeedMeta, out: &mut Vec<Effect>) -> bool {
        let changed = self.source.meta(m);
        if changed {
            out.push(Effect::NewBoot);
            self.packs.clear();
            // the order of the new boot's reads starts again (its clock may have restarted)
            self.firmware_t.clear();
            self.ccl_t = None;
            self.ccl_identity = None;
            self.measured = false;
            // the offset belongs to the boot's clock: known again with this boot's first pack message (a retained meta
            // carries no usable time)
            self.skew = None;
            self.master_sent = false;
        }
        self.on = m.on;
        self.bus = m.bus.clone();
        for p in &m.packs {
            let entry = self.packs.entry(p.address).or_insert_with(|| MetaPackView { address: p.address, ..Default::default() });
            if let Some(d) = p.device.as_ref().and_then(|d| d.value.clone().ok()) {
                entry.device = Some(d);
            }
            if let Some(v) = p.battery_serial.as_ref().and_then(|d| d.value.clone().ok()) {
                entry.battery_serial = Some(v);
            }
            if let Some(v) = p.bms_serial.as_ref().and_then(|d| d.value.clone().ok()) {
                entry.bms_serial = Some(v);
            }
            if let Some(caps) = p.identity.as_ref().and_then(|d| d.value.as_ref().ok()).map(|i| i.read_caps) {
                entry.read_caps = Some(caps);
            }
            // unlike the identity caches: a meta without a confirmed step means the add-on has none (stale, refused)
            match p.ccl.as_ref().and_then(|c| c.value.clone().ok().map(|v| (v, c.t))) {
                Some((v, t)) => (entry.ccl, entry.ccl_at) = (Some(v), Some(t)),
                None => (entry.ccl, entry.ccl_at) = (None, None),
            }
            let ccl_now = entry.ccl.zip(entry.ccl_at);
            // the block goes on after this message's identity (an identity of another build ends a block read before)
            let mut params = vec![];
            if let Some(part) = &p.params {
                self.params(p.address, part, &mut params);
            }
            let last = self.firmware_t.entry(p.address).or_default();
            let newer = |t: i64, before: &mut Option<i64>| {
                let n = before.is_none_or(|b| t > b);
                if n {
                    *before = Some(t);
                }
                n
            };
            let device = p.device.as_ref().and_then(|d| d.value.as_ref().ok().map(|v| (crate::ai_live::device_of(v), d.t))).filter(|d| newer(d.1, &mut last.0));
            let identity = p.identity.as_ref().and_then(|d| d.value.as_ref().ok().map(|i| (crate::ai_live::info_seen(i), d.t))).filter(|i| newer(i.1, &mut last.1));
            // A first identity can follow a step. Only replacing an existing identity drops the step in the cache.
            let changed_identity = p.address == 0 && identity.as_ref().is_some_and(|(s, _)| self.ccl_identity.replace(*s).is_some_and(|old| old != *s));
            if device.is_some() || identity.is_some() {
                out.push(Effect::Firmware { address: p.address, device, identity });
            }
            out.extend(params);
            // the master's step for the live cache, after the message's identity (another identity ends the step read
            // under the old one, so this message's step is handed on again): a newer reading, or its withdrawal; a repeat
            // under the same identity keeps its first receipt
            if p.address == 0 {
                match (ccl_now, self.ccl_t) {
                    (Some((v, t)), last) if changed_identity || last.is_none_or(|l| t > l) => {
                        self.ccl_t = Some(t);
                        out.push(Effect::Ccl(Some((v, t))));
                    }
                    (None, Some(_)) => {
                        self.ccl_t = None;
                        out.push(Effect::Ccl(None));
                    }
                    _ => {}
                }
            }
        }
        if !self.master_sent {
            if let Some(serial) = self.packs.get(&0).and_then(|p| p.battery_serial.clone()) {
                self.master_sent = true;
                out.push(Effect::MasterSerial(serial));
            }
        }
        changed
    }

    /// The broker connection failed (the client reconnects with its next poll): named until a message arrives again.
    pub fn link_lost(&mut self, error: &str, mono_ms: i64) -> Vec<Effect> {
        let mut out = Vec::new();
        self.link_error = Some(error.to_owned());
        // after the gap only new measurements count as live again
        self.measured = false;
        self.feed_effect(&mut out, false, mono_ms, false);
        out
    }

    /// The broker accepted the connection again (CONNACK): the broker error ends; what the add-on does shows with its
    /// next message (broker reachable is not add-on reachable).
    pub fn reconnected(&mut self, mono_ms: i64) -> Vec<Effect> {
        let mut out = Vec::new();
        if self.link_error.take().is_some() {
            self.feed_effect(&mut out, false, mono_ms, true);
        }
        out
    }

    /// The broker's answer to the subscriptions, in `topics()` order: a refused feed subscription is named (nothing would
    /// ever arrive); a refused availability alone changes nothing.
    pub fn subscribed(&mut self, granted: &[bool], mono_ms: i64) -> Vec<Effect> {
        let mut out = Vec::new();
        let denied = granted.first() == Some(&false);
        // the add-on's availability cannot be read: an old "offline" says nothing any more
        if granted.get(1) == Some(&false) {
            self.available = true;
        }
        if denied != self.denied {
            self.denied = denied;
            self.feed_effect(&mut out, false, mono_ms, true);
        }
        out
    }

    /// One MQTT message: what it makes happen. `local_ms`: the Monitor's wall clock, `mono_ms`: its monotonic clock.
    pub fn handle(&mut self, topic: &str, payload: &[u8], local_ms: i64, mono_ms: i64) -> Vec<Effect> {
        let mut out = Vec::new();
        // a message arrived: the broker connection works again (the changed view goes out below)
        self.link_error = None;
        let rest = topic.strip_prefix(&self.base).unwrap_or(topic);
        if rest == "/availability" {
            self.available = payload != b"offline";
            self.feed_effect(&mut out, false, mono_ms, false);
            return out;
        }
        let Some(kind) = rest.strip_prefix("/openbms/v1/") else { return out };
        let Ok(v) = serde_json::from_slice::<Value>(payload) else { return out };
        if kind == "meta" {
            // only the feed's own meta establishes its version (a pack or another subtopic decides nothing)
            if let Some(n) = v["v"].as_u64() {
                self.version_ok = Some(n == feed::VERSION);
            }
            match feed::decode_meta(&v) {
                Ok(m) => {
                    self.version_error = None;
                    let changed = self.meta(&m, &mut out);
                    self.feed_effect(&mut out, changed, mono_ms, true);
                }
                Err(e) => {
                    self.version_error = Some(e);
                    self.feed_effect(&mut out, false, mono_ms, false);
                }
            }
            return out;
        }
        if let Some(address) = kind.strip_prefix("pack/") {
            let Ok(p) = feed::decode_pack(&v) else { return out };
            if address.parse::<u8>().ok() != Some(p.address) || self.source.accept(&p.boot, p.seq) != Accept::Yes {
                return out;
            }
            self.skew = Some(p.sent_at - local_ms);
            // live with the first measurement that decoded, not with a failure report
            self.measured |= p.telemetry.as_ref().is_some_and(|x| x.value.is_ok());
            let telemetry = p.telemetry.as_ref().and_then(|x| x.value.clone().ok());
            let status = p.status.as_ref().and_then(|x| x.value.clone().ok());
            let error = [p.telemetry.as_ref(), None].into_iter().flatten().find_map(|x| x.value.as_ref().err().cloned())
                .or_else(|| p.status.as_ref().and_then(|x| x.value.as_ref().err().cloned()))
                .or_else(|| p.status.is_none().then(|| "no status read".to_string()));
            let read_at = p.telemetry.as_ref().filter(|x| x.value.is_ok()).map(|x| x.t);
            let ui = PackUpdate { address: p.address, telemetry, status, error, read_at, sent_at: Some(p.sent_at) };
            let record_t = p.status.as_ref().map(|x| x.t).or(read_at).unwrap_or(p.sent_at);
            let record = serde_json::to_value(&ui).unwrap_or(Value::Null);
            let mut params = vec![];
            let new_params = p.params.as_ref().is_some_and(|part| self.params(p.address, part, &mut params));
            out.push(Effect::Pack { ui, record_t, record });
            out.extend(params);
            out.push(Effect::RoundEnd);
            self.feed_effect(&mut out, false, mono_ms, new_params);
            return out;
        }
        if kind == "system" {
            let Ok(sys) = feed::decode_system(&v) else { return out };
            if self.source.accept(&sys.boot, sys.seq) != Accept::Yes {
                return out;
            }
            let Some(part) = sys.values else { return out };
            let ui = SystemUpdate { values: part.value.as_ref().ok().cloned(), error: part.value.err() };
            let first = ui.values.is_some() && !self.measured;
            out.push(Effect::System { ui, t: part.t });
            if first {
                self.measured = true;
                self.feed_effect(&mut out, false, mono_ms, true);
            }
        }
        out
    }
}

// ---- the running source ---------------------------------------------------------------------------------------------

/// The MQTT client of the current source and the flag that ends its thread.
pub struct Running {
    stop: Arc<AtomicBool>,
    client: Client,
}

/// End the running MQTT source, if any; true when there was one (its recording session ends at the add-on's clock).
pub(crate) fn stop(state: &AppState) -> bool {
    let running = state.mqtt.lock().ok().and_then(|mut m| m.take());
    let Some(r) = running else { return false };
    // waits for an effect being applied; the worker checks the flag under the same gate before each one
    let _gate = state.feed_gate.lock();
    r.stop.store(true, Ordering::SeqCst);
    let _ = r.client.disconnect();
    true
}

/// How long the broker gets to accept the connection.
const CONNACK_WAIT: Duration = Duration::from_secs(10);

/// The client options: the retained meta carries every pack's identity and parameter block, far above rumqttc's
/// default 10 KB limit (a larger message would end the connection again and again).
fn broker_options(s: &MqttSettings) -> MqttOptions {
    let id = format!("openbms-monitor-{:08x}", rand_id());
    let mut o = MqttOptions::new(id, s.host.clone(), s.port);
    o.set_keep_alive(Duration::from_secs(30));
    o.set_max_packet_size(MAX_PACKET, MAX_PACKET);
    if !s.user.is_empty() {
        o.set_credentials(s.user.clone(), s.password.clone());
    }
    o
}

/// The largest message taken from the broker (and sent: only subscriptions).
const MAX_PACKET: usize = 1024 * 1024;

/// Connect to the broker and wait for its acceptance; the broker's refusal (wrong password, unknown host) as text.
fn open_broker(s: &MqttSettings) -> Result<(Client, Connection), String> {
    let mut o = broker_options(s);
    o.set_clean_session(true);
    if s.tls {
        use rustls_platform_verifier::ConfigVerifierExt;
        let _ = rustls::crypto::ring::default_provider().install_default();
        let cfg = rustls::ClientConfig::with_platform_verifier().map_err(|e| e.to_string())?;
        o.set_transport(Transport::tls_with_config(rumqttc::TlsConfiguration::Rustls(Arc::new(cfg))));
    }
    let (client, mut conn) = Client::new(o, 64);
    let start = Instant::now();
    while start.elapsed() < CONNACK_WAIT {
        match conn.recv_timeout(Duration::from_millis(500)) {
            Ok(Ok(Event::Incoming(Packet::ConnAck(_)))) => return Ok((client, conn)),
            Ok(Ok(_)) | Err(_) => {}
            Ok(Err(e)) => return Err(e.to_string()),
        }
    }
    Err("the broker did not answer within 10 s".into())
}

fn rand_id() -> u32 {
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0);
    t ^ std::process::id()
}

/// The handover to the MQTT source, after the broker accepted: the old source ends, a new link (gen), bank check and
/// notifications as on the CAN socket, a recording session "mqtt". Returns the new gen.
pub(crate) fn take_over(state: &AppState, installation: Option<&str>) -> u64 {
    if let Ok(p) = state.polling.lock() {
        p.store(false, Ordering::SeqCst);
    }
    stop(state);
    if let Ok(mut c) = state.conn.lock() {
        c.take();
    }
    if let Ok(mut m) = state.main.lock() {
        *m = None;
    }
    if let Ok(mut h) = state.history.lock() {
        h.disconnected();
    }
    // no RS485 connection any more: its bound bus rule ends (`wiring.rs`)
    crate::wiring::unbind();
    new_link(state, installation.map(str::to_owned));
    let gen = link_now(state).gen;
    bank::begin(state, gen, false, None);
    crate::maint::live_pending(state);
    crate::maint::live_layout(state);
    // the feed from its first message on, before any sample: what it carries and what not (`feed_v1`)
    state.ai_live.source(gen, "mqtt");
    notifications::begin(state, gen, installation);
    if let (Some(id), Ok(mut h)) = (installation, state.history.lock()) {
        h.connected_on(id, "mqtt", gen);
    }
    if let Ok(mut s) = state.source.lock() {
        *s = Some(SourceKind::Mqtt);
    }
    // the broker connection: an add-on restart later moves the link generation, never this
    crate::set_connection(state, gen);
    gen
}

/// The broker first, then the handover: a refused broker leaves the current source, link and recording as they are.
pub(crate) fn connect_with<B>(state: &AppState, installation: Option<&str>, open: impl FnOnce() -> Result<B, String>) -> Result<(B, u64), String> {
    let broker = open()?;
    Ok((broker, take_over(state, installation)))
}

/// Connect to the add-on's feed (read-only; nothing is sent to any BMS).
#[tauri::command]
pub async fn connect_mqtt(app: AppHandle, state: State<'_, AppState>, settings: MqttSettings, installation: Option<String>) -> Result<Connected, String> {
    let _port_slot = control::reserve_bus(&state).ok_or_else(|| crate::port_busy_error(crate::current_action(&state)))?;
    if state.flashing.load(Ordering::SeqCst) {
        return Err(crate::FLASHING.into());
    }
    let ids: Vec<&str> = installation.as_deref().into_iter().collect();
    let _inst = control::reserve_installations(&state.ops, &ids, "connect").map_err(|e| serde_json::to_string(&e).unwrap_or_default())?;
    if let Some(id) = &installation {
        maint::with_store(&state, |s| s.installation(id)).map_err(|e| serde_json::to_string(&e).unwrap_or_default())?;
    }
    let s = settings.clone();
    let opened = tauri::async_runtime::spawn_blocking(move || open_broker(&s)).await.map_err(|e| e.to_string())?;
    let ((client, conn), gen) = connect_with(&state, installation.as_deref(), || opened)?;
    let feeder = Feeder::new(&settings.base);
    client.subscribe_many(feeder.filters()).map_err(|e| e.to_string())?;
    let stop_flag = Arc::new(AtomicBool::new(false));
    *state.mqtt.lock().map_err(|e| e.to_string())? = Some(Running { stop: stop_flag.clone(), client: client.clone() });
    let key = format!("mqtt:{}:{}", settings.host, settings.port);
    let profile = profile::of(&key, Bus::CanSocketBus, None);
    let thread_app = app.clone();
    std::thread::spawn(move || run(thread_app, client, conn, feeder, stop_flag, gen, installation));
    Ok(Connected { linked: false, answered: 0, system: false, gen, profile: profile::view(gen, &profile), source: SourceKind::Mqtt })
}

/// The receive loop: each message through `Feeder::handle`, its effects applied here. Ends on stop, on a new link
/// (another connection, disconnect) or when the app closes.
fn run(app: AppHandle, client: Client, mut conn: Connection, mut feeder: Feeder, stop_flag: Arc<AtomicBool>, mut gen: u64, installation: Option<String>) {
    let state = app.state::<AppState>();
    let start = Instant::now();
    while !stop_flag.load(Ordering::SeqCst) && link_now(&state).gen == gen {
        match conn.recv_timeout(Duration::from_millis(500)) {
            Ok(Ok(Event::Incoming(Packet::Publish(p)))) => {
                let mono = start.elapsed().as_millis() as i64;
                for e in feeder.handle(&p.topic, &p.payload, history::now_ms(), mono) {
                    if !apply_gated(&app, &state, &stop_flag, e, &mut gen, installation.as_deref()) {
                        return;
                    }
                }
            }
            // a reconnect starts a clean session: subscribe again
            Ok(Ok(Event::Incoming(Packet::ConnAck(_)))) => {
                let _ = client.subscribe_many(feeder.filters());
                let mono = start.elapsed().as_millis() as i64;
                for e in feeder.reconnected(mono) {
                    if !apply_gated(&app, &state, &stop_flag, e, &mut gen, installation.as_deref()) {
                        return;
                    }
                }
            }
            Ok(Ok(Event::Incoming(Packet::SubAck(ack)))) => {
                let granted: Vec<bool> = ack.return_codes.iter().map(|c| !matches!(c, rumqttc::SubscribeReasonCode::Failure)).collect();
                let mono = start.elapsed().as_millis() as i64;
                for e in feeder.subscribed(&granted, mono) {
                    if !apply_gated(&app, &state, &stop_flag, e, &mut gen, installation.as_deref()) {
                        return;
                    }
                }
            }
            Ok(Ok(_)) | Err(_) => {}
            // the broker is gone for now: rumqttc reconnects with the next poll
            Ok(Err(err)) => {
                let mono = start.elapsed().as_millis() as i64;
                for e in feeder.link_lost(&err.to_string(), mono) {
                    if !apply_gated(&app, &state, &stop_flag, e, &mut gen, installation.as_deref()) {
                        return;
                    }
                }
                std::thread::sleep(Duration::from_secs(1));
            }
        }
    }
}

/// Apply one effect while this source is still the current one, checked and done under `feed_gate`; false: it is not.
fn apply_gated(app: &AppHandle, state: &AppState, stop_flag: &AtomicBool, e: Effect, gen: &mut u64, installation: Option<&str>) -> bool {
    let _gate = state.feed_gate.lock();
    if !current(state, stop_flag, *gen) {
        return false;
    }
    apply(app, state, e, gen, installation);
    true
}

/// This source is still the one: not stopped, and no other connection took the link since.
fn current(state: &AppState, stop_flag: &AtomicBool, gen: u64) -> bool {
    !stop_flag.load(Ordering::SeqCst) && link_now(state).gen == gen
}

/// The add-on restarted: like a reconnect, before any answer of the new boot: a new link generation, bank check,
/// notifications and recording session. The broker connection stays the same (`AppState::connection`).
fn new_boot(state: &AppState, installation: Option<&str>) -> u64 {
    if let Ok(mut h) = state.history.lock() {
        h.disconnected();
    }
    new_link(state, installation.map(str::to_owned));
    let gen = link_now(state).gen;
    bank::begin(state, gen, false, None);
    crate::maint::live_pending(state);
    crate::maint::live_layout(state);
    // the feed from its first message on, before any sample: what it carries and what not (`feed_v1`)
    state.ai_live.source(gen, "mqtt");
    notifications::begin(state, gen, installation);
    if let (Some(id), Ok(mut h)) = (installation, state.history.lock()) {
        h.connected_on(id, "mqtt", gen);
    }
    gen
}

fn apply(app: &AppHandle, state: &AppState, e: Effect, gen: &mut u64, installation: Option<&str>) {
    match e {
        Effect::Pack { ui, record_t, record } => {
            if ui.telemetry.is_some() {
                let _ = app.emit("answer", ());
            }
            notifications::answer(state, *gen, ui.address, ui.telemetry.as_ref(), ui.status.as_ref());
            if let Some(st) = ui.status.as_ref() {
                profile::observe_hard_stop(state, &Link { gen: *gen, installation: installation.map(str::to_owned) }, ui.address, st);
            }
            if let Ok(mut rec) = state.history.lock() {
                rec.pack(record_t, ui.address, &record);
            }
            crate::ai_live_label(state, *gen);
            let new_pack = state.ai_live.packs_of(*gen).is_some_and(|p| !p.0.contains(&ui.address));
            state.ai_live.pack(*gen, None, "mqtt", ui.address, ui.telemetry.as_ref(), ui.status.as_ref(), ui.read_at, ui.sent_at, std::time::Instant::now());
            // a feed has no polling set: a pack seen for the first time joins the verdict's packs
            if new_pack {
                crate::ai_live_refresh(state, *gen);
            }
            let _ = app.emit("pack", ui);
        }
        Effect::System { ui, t } => {
            if let (Ok(mut rec), Ok(v)) = (state.history.lock(), serde_json::to_value(&ui)) {
                rec.system(t, &v);
            }
            crate::ai_live_label(state, *gen);
            state.ai_live.system(*gen, None, "mqtt", ui.values.as_ref(), std::time::Instant::now());
            let _ = app.emit("system", ui);
        }
        Effect::Feed(v) => {
            // its health for the MCP server, typed, in the generation a boot of the same message started
            state.ai_live.feed(*gen, feed_live(&v), std::time::Instant::now());
            let _ = app.emit("feed", FeedView { gen: *gen, ..v });
        }
        Effect::NewBoot => *gen = new_boot(state, installation),
        Effect::Firmware { address, device, identity } => {
            // never stored (feed observations are live only); the generation is the one `NewBoot` started; each part
            // keeps its own source time
            if let Some(tk) = state.ai_live.ticket(*gen, None, address) {
                let now = std::time::Instant::now();
                if let Some(((oem, can), t)) = device {
                    state.ai_live.device(&tk, oem, can, crate::ai_live::ObsSource::Feed, now, t);
                }
                if let Some((seen, t)) = identity {
                    state.ai_live.identity(&tk, seen, crate::ai_live::ObsSource::Feed, now, t);
                }
            }
        }
        Effect::Ccl(step) => match step {
            // never stored; the add-on's time of the read is the observation's, receipt only its local age
            Some((s, t)) => {
                if let Some(tk) = state.ai_live.ticket(*gen, None, 0) {
                    let mut o = crate::ai_live::obs(tk, Ok(crate::ai_live::Diag::CclStep(s)), None, None, crate::ai_live::ObsSource::Feed);
                    o.obs.at_ms = t;
                    state.ai_live.diag(crate::ai_live::Section::CclStep, o);
                }
            }
            None => state.ai_live.withdraw(*gen, 0, crate::ai_live::Section::CclStep),
        },
        Effect::Params { address, view, t } => {
            feed_params(&state.ai_live, *gen, address, view, t);
        }
        Effect::MasterSerial(serial) => {
            if let Some(inst) = installation {
                crate::can_master_check(state, *gen, inst, &serial);
            }
        }
        Effect::RoundEnd => notifications::round_end(app, state),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> MqttSettings {
        MqttSettings { host: "broker.local".into(), port: 1883, user: "u".into(), password: "p".into(), tls: false, base: "seplos".into() }
    }

    #[test]
    fn passwords_per_installation_bound_to_their_broker_and_mode_0600() {
        let dir = std::env::temp_dir().join(format!("openbms-mqtt-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("mqtt.json");
        assert_eq!(load_from(&path, None), None);
        // an earlier flat file was the "view only" connection, never an installation's: it is not offered and goes
        std::fs::write(&path, serde_json::to_vec(&sample()).unwrap()).unwrap();
        assert_eq!(load_from(&path, Some(("a", Some(BrokerConfig::of(&sample()))))).unwrap().password, "");
        assert_eq!(load_from(&path, None), None);
        assert!(read_passwords(&path).unwrap().view_only.is_none(), "the old view-only broker and its password are gone");
        save_to(&path, Some("a"), &sample()).unwrap();
        assert_eq!(load_from(&path, Some(("a", Some(BrokerConfig::of(&sample()))))), Some(sample()));
        // „Nur ansehen“ keeps nothing
        save_to(&path, None, &sample()).unwrap();
        assert_eq!(load_from(&path, None), None);
        // another broker (or user) under the same installation never gets the password
        let moved = BrokerConfig { host: "other.example".into(), ..BrokerConfig::of(&sample()) };
        assert_eq!(load_from(&path, Some(("a", Some(moved)))).unwrap().password, "");
        // a new topic prefix keeps it
        let base = BrokerConfig { base: "bank2".into(), ..BrokerConfig::of(&sample()) };
        assert_eq!(load_from(&path, Some(("a", Some(base)))).unwrap().password, "p");
        assert_eq!(load_from(&path, Some(("a", None))), None, "no broker stored for it");
        forget_in(&path, "a").unwrap();
        assert_eq!(load_from(&path, Some(("a", Some(BrokerConfig::of(&sample()))))).unwrap().password, "");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }
        // a damaged file is refused, not overwritten
        std::fs::write(&path, b"{not json").unwrap();
        assert!(save_to(&path, None, &sample()).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_failed_password_write_keeps_the_stored_broker() {
        let dir = std::env::temp_dir().join(format!("openbms-mqtt-both-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("mqtt.json");
        let row = std::cell::RefCell::new(Some("A".to_string()));
        let set = |d: Option<&str>| { *row.borrow_mut() = d.map(str::to_owned); Ok(()) };
        // a damaged password file: refused before the row changes
        std::fs::write(&path, b"{not json").unwrap();
        assert!(save_both(&path, "a", &sample(), Some("A".into()), set).is_err());
        assert_eq!(row.borrow().as_deref(), Some("A"));
        // a good file: both change
        std::fs::remove_file(&path).unwrap();
        save_both(&path, "a", &sample(), Some("A".into()), |d| { *row.borrow_mut() = d.map(str::to_owned); Ok(()) }).unwrap();
        assert!(row.borrow().as_deref().is_some_and(|r| r.contains("broker.local")));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    // ---- Feeder ----

    use serde_json::json;

    fn hex(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    fn telemetry_info() -> Vec<u8> {
        let mut i = vec![0x00, 0x00, 16];
        i.extend(std::iter::repeat_n([0x0D, 0x05], 16).flatten());
        i.push(6);
        i.extend(std::iter::repeat_n([0x0B, 0x27], 6).flatten());
        i.extend([0x00, 0x00, 0x14, 0xD6, 0x56, 0x9A, 0x0A, 0x6D, 0x60, 0x03, 0x17, 0x6D, 0x60, 0x00, 0x07, 0x03, 0xE8, 0x14, 0xD9]);
        i.extend(std::iter::repeat_n(0u8, 8));
        i
    }

    fn status_info() -> Vec<u8> {
        let mut i = vec![0x00, 0x00, 16];
        i.extend(std::iter::repeat_n(0u8, 16));
        i.push(6);
        i.extend(std::iter::repeat_n(0u8, 8));
        i.push(20);
        i.extend(std::iter::repeat_n(0u8, 20));
        i
    }

    fn meta(boot: &str, on: bool, packs: Value) -> Vec<u8> {
        serde_json::to_vec(&json!({"v": 1, "on": on, "auto_off": null, "boot": boot, "sent_at": 1, "bus": "uart1", "addon": "x", "packs": packs, "sets": []})).unwrap()
    }

    fn pack_msg(boot: &str, seq: u64, addr: u8, t42: i64, t44: i64) -> Vec<u8> {
        serde_json::to_vec(&json!({"v": 1, "boot": boot, "seq": seq, "sent_at": t44 + 10, "addr": addr,
            "r42": {"t": t42, "hex": hex(&telemetry_info())}, "r44": {"t": t44, "hex": hex(&status_info())}})).unwrap()
    }

    fn feeds(e: &[Effect]) -> Vec<&FeedView> {
        e.iter().filter_map(|x| if let Effect::Feed(v) = x { Some(v) } else { None }).collect()
    }

    #[test]
    fn pack_message_records_source_times() {
        let mut f = Feeder::new("seplos");
        f.handle("seplos/openbms/v1/meta", &meta("b1", true, json!([])), 0, 0);
        let e = f.handle("seplos/openbms/v1/pack/0", &pack_msg("b1", 1, 0, 4_000, 9_000), 500_000, 10);
        let Effect::Pack { ui, record_t, record } = &e[0] else { panic!("{e:?}") };
        assert_eq!((ui.read_at, *record_t, record["read_at"].as_i64()), (Some(4_000), 9_000, Some(4_000)));
        assert!(ui.telemetry.is_some() && ui.status.is_some() && ui.error.is_none());
        assert!(e.iter().any(|x| matches!(x, Effect::RoundEnd)));
        assert_eq!(feeds(&e)[0].state, "live");
        assert_eq!(feeds(&e)[0].skew_ms, Some(9_010 - 500_000));
    }

    #[test]
    fn duplicate_and_other_boot_ignored() {
        let mut f = Feeder::new("seplos");
        assert!(f.handle("seplos/openbms/v1/pack/0", &pack_msg("b1", 1, 0, 1, 2), 0, 0).is_empty(), "no meta yet");
        f.handle("seplos/openbms/v1/meta", &meta("b1", true, json!([])), 0, 0);
        assert!(!f.handle("seplos/openbms/v1/pack/0", &pack_msg("b1", 1, 0, 1, 2), 0, 0).is_empty());
        assert!(f.handle("seplos/openbms/v1/pack/0", &pack_msg("b1", 1, 0, 1, 2), 0, 0).is_empty());
        assert!(f.handle("seplos/openbms/v1/pack/1", &pack_msg("b0", 9, 1, 1, 2), 0, 0).is_empty());
        assert!(f.handle("seplos/openbms/v1/pack/1", &pack_msg("b1", 2, 0, 1, 2), 0, 0).is_empty(), "topic and addr differ");
    }

    #[test]
    fn boot_change_starts_new_session() {
        let mut f = Feeder::new("seplos");
        let first = f.handle("seplos/openbms/v1/meta", &meta("b1", true, json!([])), 0, 0);
        assert!(!first.iter().any(|x| matches!(x, Effect::NewBoot)));
        f.handle("seplos/openbms/v1/pack/0", &pack_msg("b1", 7, 0, 1, 2), 0, 0);
        let e = f.handle("seplos/openbms/v1/meta", &meta("b2", true, json!([])), 0, 0);
        assert!(matches!(e[0], Effect::NewBoot));
        let v = feeds(&e)[0];
        assert!(v.boot_changed && v.state == "waiting");
        assert!(!f.handle("seplos/openbms/v1/pack/0", &pack_msg("b2", 1, 0, 1, 2), 0, 0).is_empty());
    }

    #[test]
    fn the_feed_names_the_bus_the_add_on_polls() {
        let mut f = Feeder::new("seplos");
        let e = f.handle("seplos/openbms/v1/meta", &meta("b1", true, json!([])), 0, 0);
        assert_eq!(feeds(&e)[0].bus.as_deref(), Some("uart1"));
    }

    #[test]
    fn availability_offline_sets_feed_offline() {
        let mut f = Feeder::new("seplos");
        f.handle("seplos/openbms/v1/meta", &meta("b1", true, json!([])), 0, 0);
        let e = f.handle("seplos/availability", b"offline", 0, 1);
        assert_eq!(feeds(&e)[0].state, "offline");
        let e = f.handle("seplos/availability", b"online", 0, 2);
        assert_eq!(feeds(&e)[0].state, "waiting");
    }

    #[test]
    fn meta_on_without_packs_is_waiting_and_off_is_off() {
        let mut f = Feeder::new("seplos");
        assert_eq!(feeds(&f.handle("seplos/openbms/v1/meta", &meta("b1", true, json!([])), 0, 0))[0].state, "waiting");
        assert_eq!(feeds(&f.handle("seplos/openbms/v1/meta", &meta("b1", false, json!([])), 0, 0))[0].state, "off");
    }

    #[test]
    fn master_serial_from_meta_once_per_boot() {
        let mut serial = b"BAT-1".to_vec();
        serial.resize(30, 0);
        let packs = json!([{"addr": 0, "a2": {"t": 1, "hex": hex(&serial)}}]);
        let mut f = Feeder::new("seplos");
        let e = f.handle("seplos/openbms/v1/meta", &meta("b1", true, packs.clone()), 0, 0);
        assert!(e.iter().any(|x| matches!(x, Effect::MasterSerial(SerialValue::Set { .. }))));
        let e = f.handle("seplos/openbms/v1/meta", &meta("b1", true, packs.clone()), 0, 0);
        assert!(!e.iter().any(|x| matches!(x, Effect::MasterSerial(_))));
        let e = f.handle("seplos/openbms/v1/meta", &meta("b2", true, packs), 0, 0);
        assert!(e.iter().any(|x| matches!(x, Effect::MasterSerial(_))), "checked again for a new boot");
    }

    fn ext_identity(caps: u16) -> String {
        let mut b = b"EXT\x05".to_vec();
        b.extend([16, 6, 13, 1, 6, 7, 0xA8, 0x67, 0x6B, 0x52, 0xBA, 0xE2, 0x81, 0xFF, 0xFE]);
        b.extend(caps.to_be_bytes());
        hex(&b)
    }

    fn master_view(e: &[Effect]) -> MetaPackView {
        feeds(e)[0].packs.iter().find(|p| p.address == 0).cloned().unwrap()
    }

    fn params_hex(address: u8) -> String {
        hex(&openbms_read::fixture::param_block(address, [0; 8]))
    }

    fn last_feed(e: &[Effect]) -> openbms_read::live::FeedLive {
        feed_live(feeds(e).last().unwrap())
    }

    /// The health names every pack its metadata carries, also one without answers, by what is known of it; a broker
    /// error is a state, never its text.
    #[test]
    fn the_feed_health_lists_its_packs_and_carries_no_text() {
        let mut serial = b"BAT-1".to_vec();
        serial.resize(30, 0);
        let packs = json!([{"addr": 0, "a2": {"t": 3, "hex": hex(&serial)}, "maint": {"t": 4, "hex": ext_identity(0x001F)}, "ccl": {"t": 5, "hex": "010a010114"}, "r47": {"t": 6, "hex": params_hex(0)}},
            {"addr": 2}]);
        let mut f = Feeder::new("seplos");
        let h = last_feed(&f.handle("seplos/openbms/v1/meta", &meta("b1", true, packs), 0, 0));
        assert_eq!((h.state, h.bus, h.version_supported), ("waiting", Some("can"), Some(true)));
        assert_eq!(h.packs.iter().map(|p| (p.address, p.device_known, p.identity_known, p.serials_known, p.ccl_known, p.params_source_t_ms)).collect::<Vec<_>>(),
            vec![(0, false, true, true, true, Some(6)), (2, false, false, false, false, None)]);
        let h = last_feed(&f.link_lost("connection refused by broker.example: Private reason", 1));
        assert_eq!(h.state, "broker");
        let bad = serde_json::to_vec(&json!({"v": 9, "boot": "b1"})).unwrap();
        let h = last_feed(&f.handle("seplos/openbms/v1/meta", &bad, 0, 2));
        assert_eq!(h.version_supported, Some(false));
        assert!(!format!("{h:?}").contains("broker.example") && !format!("{h:?}").contains("Private"));
    }

    /// Applies the effects the live cache takes from a feed message, as `apply` does (identity, parameters).
    fn apply_live(c: &crate::ai_live::Cache, e: &[Effect]) {
        for x in e {
            match x {
                Effect::Firmware { address, identity: Some((seen, t)), .. } => {
                    let tk = c.ticket(1, None, *address).unwrap();
                    c.identity(&tk, *seen, crate::ai_live::ObsSource::Feed, std::time::Instant::now(), *t);
                }
                Effect::Params { address, view, t } => {
                    feed_params(c, 1, *address, view.clone(), *t);
                }
                _ => {}
            }
        }
    }

    /// A message with a new identity and a fresh block: the identity first, then the block, so the block survives;
    /// a replay changes nothing, and a later sample-only block replaces it.
    #[test]
    fn a_same_boot_identity_keeps_the_block_of_its_own_message() {
        let mut f = Feeder::new("seplos");
        let c = crate::ai_live::Cache::default();
        c.begin(1, Some("a".into()), None);
        c.source(1, "mqtt");
        let status = |c: &crate::ai_live::Cache| {
            let all = openbms_read::policy::Policy { enabled: true, ..Default::default() };
            openbms_read::live::section(&c.copy(), &all, std::time::Instant::now(), 1, crate::ai_live::Section::Parameters)["status"].clone()
        };
        let first = json!([{"addr": 1, "maint": {"t": 1, "hex": ext_identity(0x001F)}}]);
        apply_live(&c, &f.handle("seplos/openbms/v1/meta", &meta("b1", true, first), 0, 0));
        let second = json!([{"addr": 1, "maint": {"t": 2, "hex": ext_identity(0x003F)}, "r47": {"t": 3, "hex": params_hex(1)}}]);
        let e = f.handle("seplos/openbms/v1/meta", &meta("b1", true, second.clone()), 0, 1);
        apply_live(&c, &e);
        assert_eq!(status(&c), "ok", "the block read with the new identity stays");
        apply_live(&c, &f.handle("seplos/openbms/v1/meta", &meta("b1", true, second), 0, 2));
        assert_eq!(status(&c), "ok", "a replay");
        let mut msg: Value = serde_json::from_slice(&pack_msg("b1", 1, 1, 4_000, 9_000)).unwrap();
        msg["r47"] = json!({"t": 8_000, "hex": params_hex(1)});
        apply_live(&c, &f.handle("seplos/openbms/v1/pack/1", &serde_json::to_vec(&msg).unwrap(), 9_000, 3));
        let all = openbms_read::policy::Policy { enabled: true, ..Default::default() };
        assert_eq!(openbms_read::live::section(&c.copy(), &all, std::time::Instant::now(), 1, crate::ai_live::Section::Parameters)["t_ms"], 8_000);
    }

    /// A block whose own address is another pack's is no block of this pack, in the meta and in a sample; it advances
    /// nothing, so a corrected block of the same time is taken.
    #[test]
    fn a_block_of_another_address_is_refused_and_a_corrected_one_taken() {
        let mut f = Feeder::new("seplos");
        let params = |e: &[Effect]| e.iter().filter_map(|x| if let Effect::Params { address, t, .. } = x { Some((*address, *t)) } else { None }).collect::<Vec<_>>();
        let wrong = json!([{"addr": 1, "r47": {"t": 6, "hex": params_hex(2)}}]);
        assert!(params(&f.handle("seplos/openbms/v1/meta", &meta("b1", true, wrong), 0, 0)).is_empty());
        let right = json!([{"addr": 1, "r47": {"t": 6, "hex": params_hex(1)}}]);
        assert_eq!(params(&f.handle("seplos/openbms/v1/meta", &meta("b1", true, right), 0, 1)), vec![(1, 6)], "the same time, corrected");
        let sample = |hexed: String, seq: u64| {
            let mut msg: Value = serde_json::from_slice(&pack_msg("b1", seq, 1, 4_000, 9_000)).unwrap();
            msg["r47"] = json!({"t": 8_000, "hex": hexed});
            serde_json::to_vec(&msg).unwrap()
        };
        assert!(params(&f.handle("seplos/openbms/v1/pack/1", &sample(params_hex(2), 1), 9_000, 2)).is_empty());
        assert_eq!(params(&f.handle("seplos/openbms/v1/pack/1", &sample(params_hex(1), 2), 9_000, 3)), vec![(1, 8_000)]);
    }

    /// The version is supported only from a message that shows one: unknown before, true for v1 whatever else is
    /// missing, false for another version.
    #[test]
    fn the_feed_version_needs_evidence() {
        let mut f = Feeder::new("seplos");
        assert_eq!(last_feed(&f.link_lost("broker gone", 0)).version_supported, None);
        let no_boot = serde_json::to_vec(&json!({"v": 1, "on": true, "packs": []})).unwrap();
        assert_eq!(last_feed(&f.handle("seplos/openbms/v1/meta", &no_boot, 0, 1)).version_supported, Some(true));
        let v9 = serde_json::to_vec(&json!({"v": 9, "boot": "b1"})).unwrap();
        assert_eq!(last_feed(&f.handle("seplos/openbms/v1/meta", &v9, 0, 2)).version_supported, Some(false));
    }

    /// Only the feed's own meta establishes the version: a pack message of another version (or of an old boot, or under
    /// another subtopic) changes nothing; an unsupported meta says so in its own batch.
    #[test]
    fn only_the_feeds_meta_establishes_its_version() {
        let mut f = Feeder::new("seplos");
        assert_eq!(last_feed(&f.handle("seplos/openbms/v1/meta", &meta("b1", true, json!([])), 0, 0)).version_supported, Some(true));
        let v9_pack = serde_json::to_vec(&json!({"v": 9, "boot": "b1", "seq": 5, "addr": 0})).unwrap();
        f.handle("seplos/openbms/v1/pack/0", &v9_pack, 0, 1);
        f.handle("seplos/openbms/v1/other", &serde_json::to_vec(&json!({"v": 9})).unwrap(), 0, 2);
        assert_eq!(last_feed(&f.handle("seplos/availability", b"offline", 0, 3)).version_supported, Some(true), "a pack of another version decides nothing");
        let v9 = serde_json::to_vec(&json!({"v": 9, "boot": "b2"})).unwrap();
        assert_eq!(last_feed(&f.handle("seplos/openbms/v1/meta", &v9, 0, 4)).version_supported, Some(false), "in the same batch");
        f.handle("seplos/openbms/v1/pack/0", &pack_msg("b0", 1, 0, 1, 2), 0, 5);
        assert_eq!(last_feed(&f.handle("seplos/availability", b"online", 0, 6)).version_supported, Some(false), "a rejected v1 pack decides nothing");
    }

    /// A new block from the meta or a sample becomes a `Params` effect with its projection; a repeat does not.
    #[test]
    fn feed_parameters_are_projected_at_ingestion() {
        let mut f = Feeder::new("seplos");
        let params = |e: &[Effect]| e.iter().filter_map(|x| if let Effect::Params { address, view, t } = x { Some((*address, view.parameters.len(), *t)) } else { None }).collect::<Vec<_>>();
        let packs = json!([{"addr": 1, "r47": {"t": 6, "hex": params_hex(1)}}]);
        assert_eq!(params(&f.handle("seplos/openbms/v1/meta", &meta("b1", true, packs.clone()), 0, 0)), vec![(1, 87, 6)]);
        assert!(params(&f.handle("seplos/openbms/v1/meta", &meta("b1", true, packs), 0, 1)).is_empty(), "a repeat");
        let mut msg: Value = serde_json::from_slice(&pack_msg("b1", 1, 1, 4_000, 9_000)).unwrap();
        msg["r47"] = json!({"t": 8_000, "hex": params_hex(1)});
        assert_eq!(params(&f.handle("seplos/openbms/v1/pack/1", &serde_json::to_vec(&msg).unwrap(), 9_000, 2)), vec![(1, 87, 8_000)], "from a sample");
    }

    /// The section holds the projection only: the device name never reaches the endpoint's answer; a boot clears it.
    #[test]
    fn the_feed_parameter_section_carries_no_name_and_a_boot_clears_it() {
        let c = crate::ai_live::Cache::default();
        c.begin(1, Some("a".into()), None);
        c.source(1, "mqtt");
        let block = openbms_proto::Parameters::parse(&openbms_read::fixture::param_block(1, [0xF8, 1, 0, 0, 0, 0, 0, 0])).unwrap();
        assert!(block.device_name.contains("PRIVNAME"));
        assert!(feed_params(&c, 1, 1, openbms_read::params_view::View::of(&block), 8_000));
        let all = openbms_read::policy::Policy { enabled: true, ..Default::default() };
        let v = openbms_read::live::section(&c.copy(), &all, std::time::Instant::now(), 1, crate::ai_live::Section::Parameters);
        assert_eq!((v["status"].as_str(), v["t_ms"].as_i64()), (Some("ok"), Some(8_000)));
        assert_eq!(v["values"]["parameters"].as_array().map(Vec::len), Some(87));
        let g0: Vec<&Value> = v["values"]["switches"].as_array().unwrap().iter().filter(|s| s["group"] == 0 && s["bit"].as_u64().unwrap() >= 3).collect();
        assert!(g0.iter().all(|s| s["meaning"] == "firmware_dependent"));
        assert!(!v.to_string().contains("PRIVNAME"));
        c.begin(2, Some("a".into()), None);
        c.source(2, "mqtt");
        let v = openbms_read::live::section(&c.copy(), &all, std::time::Instant::now(), 1, crate::ai_live::Section::Parameters);
        assert_eq!(v["status"], "not_read", "a boot (a new link) clears it");
    }

    /// A parameter block that only a sample carries moves the health's parameter time.
    #[test]
    fn a_sample_only_parameter_change_reaches_the_feed_health() {
        let mut f = Feeder::new("seplos");
        f.handle("seplos/openbms/v1/meta", &meta("b1", true, json!([{"addr": 1}])), 0, 0);
        let mut msg: Value = serde_json::from_slice(&pack_msg("b1", 1, 1, 4_000, 9_000)).unwrap();
        msg["r47"] = json!({"t": 8_000, "hex": params_hex(1)});
        let e = f.handle("seplos/openbms/v1/pack/1", &serde_json::to_vec(&msg).unwrap(), 9_000, 1);
        assert_eq!(last_feed(&e).packs.iter().find(|p| p.address == 1).unwrap().params_source_t_ms, Some(8_000));
    }

    /// A boot and its first values in one message land together in the generation the boot started; a repeated view
    /// keeps the state's age.
    #[test]
    fn a_boot_and_its_first_values_land_together_in_the_feed_health() {
        let mut f = Feeder::new("seplos");
        f.handle("seplos/openbms/v1/meta", &meta("b1", true, json!([])), 0, 0);
        let e = f.handle("seplos/openbms/v1/meta", &meta("b2", true, json!([{"addr": 0, "maint": {"t": 4, "hex": ext_identity(0x001F)}}])), 0, 1);
        let c = crate::ai_live::Cache::default();
        let mut link = 1;
        c.begin(link, Some("a".into()), None);
        let start = std::time::Instant::now();
        for x in &e {
            match x {
                Effect::NewBoot => {
                    link += 1;
                    c.begin(link, Some("a".into()), None);
                }
                Effect::Feed(v) => c.feed(link, feed_live(v), start),
                _ => {}
            }
        }
        let g = c.copy();
        let h = g.feed.clone().unwrap();
        assert_eq!((g.link, h.boot_changed, h.packs.len()), (2, true, 1));
        // the next view of the same state: its time stays; the boot change is this link's
        let later = start + std::time::Duration::from_secs(30);
        c.feed(link, feed_live(&FeedView { boot_changed: false, ..feeds(&e)[0].clone() }), later);
        c.feed(link - 1, openbms_read::live::FeedLive { state: "off", ..Default::default() }, later);
        let h = c.copy().feed.unwrap();
        assert_eq!((h.since, h.boot_changed, h.state), (Some(start), true, "waiting"), "another link's view is dropped");
        let all = openbms_read::policy::Policy { enabled: true, ..Default::default() };
        let v = openbms_read::live::snapshot(&c.copy(), &all, later);
        assert_eq!((v["feed"]["state"].as_str(), v["feed"]["state_age_s"].as_f64()), (Some("waiting"), Some(30.0)));
    }

    /// The identity of a new boot's meta comes after its `NewBoot`, so it lands in the generation that boot started;
    /// applying both leaves it in the cache under the new link.
    #[test]
    fn a_feed_identity_after_a_boot_lands_in_the_new_generation() {
        let mut f = Feeder::new("seplos");
        let packs = json!([{"addr": 0, "maint": {"t": 7, "hex": ext_identity(0x001F)}}]);
        // the first boot belongs to the connection; the add-on restarts
        let e = f.handle("seplos/openbms/v1/meta", &meta("b1", true, packs.clone()), 0, 0);
        assert!(e.iter().any(|x| matches!(x, Effect::Firmware { .. })));
        let e = f.handle("seplos/openbms/v1/meta", &meta("b2", true, packs), 0, 0);
        let boot = e.iter().position(|x| matches!(x, Effect::NewBoot)).unwrap();
        let fw = e.iter().position(|x| matches!(x, Effect::Firmware { .. })).unwrap();
        assert!(boot < fw);
        let Effect::Firmware { address, identity, .. } = &e[fw] else { unreachable!() };
        let (identity, t) = (*identity).unwrap();
        assert_eq!((*address, identity.state(), t), (0, "proven", 7), "a supported version, listed or not");
        // as `apply` does: the boot's new link first, then the effect on it
        let state = AppState::default();
        crate::new_link(&state, None);
        let old = crate::link_now(&state).gen;
        crate::new_link(&state, None);
        let gen = crate::link_now(&state).gen;
        let tk = state.ai_live.ticket(gen, None, 0).unwrap();
        state.ai_live.identity(&tk, identity, crate::ai_live::ObsSource::Feed, std::time::Instant::now(), t);
        assert!(state.ai_live.ticket(old, None, 0).is_none());
        let g = state.ai_live.copy();
        assert_eq!((g.link, g.meta[&0].firmware.ext.as_ref().map(|o| o.source)), (gen, Some(crate::ai_live::ObsSource::Feed)));
    }

    /// Each part keeps its own time; a repeated or older part is not handed on again within a boot; a new boot (its
    /// clock may have restarted) starts the order again.
    #[test]
    fn feed_firmware_parts_keep_their_times_and_order_per_boot() {
        let mut f = Feeder::new("seplos");
        let device = |t: i64| {
            let mut b = b"PRIVNAME01".to_vec();
            b.extend([16, 6]);
            let mut can = b"CAN:Victron".to_vec();
            can.resize(20, 0);
            b.extend(can);
            json!({"t": t, "hex": hex(&b)})
        };
        let packs = |dt: i64, it: i64| json!([{"addr": 1, "r51": device(dt), "maint": {"t": it, "hex": ext_identity(0x000F)}}]);
        let fw = |e: &[Effect]| e.iter().find_map(|x| if let Effect::Firmware { device, identity, .. } = x { Some((device.map(|d| d.1), identity.map(|i| i.1))) } else { None });
        let e = f.handle("seplos/openbms/v1/meta", &meta("b1", true, packs(10, 90)), 0, 0);
        assert_eq!(fw(&e), Some((Some(10), Some(90))), "each part with its own time");
        let e = f.handle("seplos/openbms/v1/meta", &meta("b1", true, packs(10, 90)), 0, 1);
        assert_eq!(fw(&e), None, "a repeated meta hands nothing on again");
        let e = f.handle("seplos/openbms/v1/meta", &meta("b1", true, packs(5, 95)), 0, 2);
        assert_eq!(fw(&e), Some((None, Some(95))), "an older device info is not taken over a newer one");
        let e = f.handle("seplos/openbms/v1/meta", &meta("b2", true, packs(1, 1)), 0, 3);
        assert_eq!(fw(&e), Some((Some(1), Some(1))), "a restarted add-on's clock starts again");
    }

    /// The live cache gets the master's step with the add-on's time, once per reading; a withdrawal in the same boot
    /// clears it; a slave's step is never the master's.
    #[test]
    fn the_masters_feed_step_reaches_the_live_cache_once_and_is_withdrawn() {
        let mut f = Feeder::new("seplos");
        let with = |ccl: Value| json!([{"addr": 0, "maint": {"t": 1, "hex": ext_identity(0x001F)}, "ccl": ccl},
            {"addr": 1, "maint": {"t": 1, "hex": ext_identity(0x001F)}, "ccl": {"t": 7_000, "hex": "0105010114"}}]);
        let ccl = |e: &[Effect]| e.iter().filter_map(|x| if let Effect::Ccl(s) = x { Some(s.map(|(c, t)| (c.down, t))) } else { None }).collect::<Vec<_>>();
        let e = f.handle("seplos/openbms/v1/meta", &meta("b1", true, with(json!({"t": 5_000, "hex": "010a010114"}))), 0, 0);
        assert_eq!(ccl(&e), vec![Some((10, 5_000))], "the master's only");
        let e = f.handle("seplos/openbms/v1/meta", &meta("b1", true, with(json!({"t": 5_000, "hex": "010a010114"}))), 0, 1);
        assert!(ccl(&e).is_empty(), "a repeat keeps its first receipt");
        let e = f.handle("seplos/openbms/v1/meta", &meta("b1", true, with(Value::Null)), 0, 2);
        assert_eq!(ccl(&e), vec![None]);
        let e = f.handle("seplos/openbms/v1/meta", &meta("b1", true, with(Value::Null)), 0, 3);
        assert!(ccl(&e).is_empty());
    }

    /// A message with a new identity and the master's step hands the identity on first, then the step again (C6): the
    /// identity ends the step read under the old build, and the step of this message lands after it.
    #[test]
    fn a_new_identity_comes_before_the_step_of_the_same_message() {
        let mut f = Feeder::new("seplos");
        let with = |it: i64, caps: u16| json!([{"addr": 0, "maint": {"t": it, "hex": ext_identity(caps)}, "ccl": {"t": 5_000, "hex": "010a010114"}}]);
        let kinds = |e: &[Effect]| e.iter().filter_map(|x| match x { Effect::Firmware { .. } => Some("fw"), Effect::Ccl(_) => Some("ccl"), _ => None }).collect::<Vec<_>>();
        assert_eq!(kinds(&f.handle("seplos/openbms/v1/meta", &meta("b1", true, with(1, 0x001F)), 0, 0)), ["fw", "ccl"]);
        assert!(kinds(&f.handle("seplos/openbms/v1/meta", &meta("b1", true, with(1, 0x001F)), 0, 1)).is_empty(), "a repeat");
        let e = f.handle("seplos/openbms/v1/meta", &meta("b1", true, with(2, 0x003F)), 0, 2);
        assert_eq!(kinds(&e), ["fw", "ccl"], "the same step again, after the new identity");
        // in the cache, in that order: the step survives the identity of its own message
        let c = crate::ai_live::Cache::default();
        c.begin(1, Some("a".into()), None);
        c.roster(1, &[0]);
        for x in &e {
            match x {
                Effect::Firmware { identity: Some((seen, t)), .. } => {
                    let tk = c.ticket(1, None, 0).unwrap();
                    c.identity(&tk, *seen, crate::ai_live::ObsSource::Feed, std::time::Instant::now(), *t);
                }
                Effect::Ccl(Some((s, _))) => {
                    let tk = c.ticket(1, None, 0).unwrap();
                    assert!(c.diag(crate::ai_live::Section::CclStep, crate::ai_live::obs(tk, Ok(crate::ai_live::Diag::CclStep(*s)), None, None, crate::ai_live::ObsSource::Feed)));
                }
                _ => {}
            }
        }
        assert!(c.copy().meta[&0].diag.contains_key(&crate::ai_live::Section::CclStep));
    }

    #[test]
    fn r3_first_identity_preserves_step_receipt_and_withdrawal() {
        let step = json!({"t": 5_000, "hex": "010a010114"});
        for withdraw in [true, false] {
            let mut f = Feeder::new("seplos");
            let first = json!([{"addr": 0, "ccl": step}]);
            let next = if withdraw { Value::Null } else { step.clone() };
            let second = json!([{"addr": 0, "maint": {"t": 2, "hex": ext_identity(0x001F)}, "ccl": next}]);
            let feed = |f: &mut Feeder, packs| f.handle("seplos/openbms/v1/meta", &meta("b1", true, packs), 0, 0);
            let mut current = None;
            let mut receipts = 0;
            for batch in [first, second] {
                for effect in feed(&mut f, batch) {
                    if let Effect::Ccl(value) = effect {
                        receipts += usize::from(value.is_some());
                        current = value;
                    }
                }
            }
            assert_eq!(current.is_none(), withdraw);
            assert_eq!(receipts, 1);
        }
    }

    /// Round 2, C6/N4: only another identity resets the step's dedup. Same identity bytes re-read later: a withdrawal is
    /// still handed on, a repeated step is not (its age stays the first receipt's).
    #[test]
    fn r2_a_reread_identity_keeps_withdrawal_and_dedup() {
        let mut f = Feeder::new("seplos");
        let with = |it: i64, ccl: Value| json!([{"addr": 0, "maint": {"t": it, "hex": ext_identity(0x001F)}, "ccl": ccl}]);
        let ccl = |e: &[Effect]| e.iter().filter_map(|x| if let Effect::Ccl(s) = x { Some(s.map(|(c, _)| c.down)) } else { None }).collect::<Vec<_>>();
        let step = json!({"t": 5_000, "hex": "010a010114"});
        assert_eq!(ccl(&f.handle("seplos/openbms/v1/meta", &meta("b1", true, with(1, step.clone())), 0, 0)), vec![Some(10)]);
        assert!(ccl(&f.handle("seplos/openbms/v1/meta", &meta("b1", true, with(2, step)), 0, 1)).is_empty(), "the same reading under the same identity");
        assert_eq!(ccl(&f.handle("seplos/openbms/v1/meta", &meta("b1", true, with(3, Value::Null)), 0, 2)), vec![None], "withdrawn");
    }

    #[test]
    fn ccl_step_from_meta_and_cleared_by_null() {
        let mut f = Feeder::new("seplos");
        let with = |ccl: Value| json!([{"addr": 0, "maint": {"t": 1, "hex": ext_identity(0x001F)}, "ccl": ccl},
            {"addr": 1, "maint": {"t": 1, "hex": ext_identity(0x000F)}, "ccl": null}]);
        let e = f.handle("seplos/openbms/v1/meta", &meta("b1", true, with(json!({"t": 5_000, "hex": "010a010114"}))), 0, 0);
        let m = master_view(&e);
        assert_eq!((m.read_caps, m.ccl, m.ccl_at), (Some(0x001F), Some(CclStep { down: 10, up: 1, min: 1, max: 20 }), Some(5_000)));
        let slave = feeds(&e)[0].packs.iter().find(|p| p.address == 1).cloned().unwrap();
        assert_eq!((slave.read_caps, slave.ccl), (Some(0x000F), None));
        // a newer read
        let e = f.handle("seplos/openbms/v1/meta", &meta("b1", true, with(json!({"t": 9_000, "hex": "0103010114"}))), 0, 1);
        assert_eq!((master_view(&e).ccl.map(|c| c.down), master_view(&e).ccl_at), (Some(3), Some(9_000)));
        // the add-on has no confirmed value any more: gone, unlike the serials and the device info
        let e = f.handle("seplos/openbms/v1/meta", &meta("b1", true, with(Value::Null)), 0, 2);
        let m = master_view(&e);
        assert_eq!((m.ccl, m.ccl_at, m.read_caps), (None, None, Some(0x001F)));
        // a part that does not decode is no confirmed value either
        f.handle("seplos/openbms/v1/meta", &meta("b1", true, with(json!({"t": 9_500, "hex": "010a010114"}))), 0, 3);
        let e = f.handle("seplos/openbms/v1/meta", &meta("b1", true, with(json!({"t": 9_600, "hex": "0115010114"}))), 0, 4);
        assert_eq!(master_view(&e).ccl, None);
        // a pack the meta leaves out entirely has no step either
        f.handle("seplos/openbms/v1/meta", &meta("b1", true, with(json!({"t": 9_700, "hex": "010a010114"}))), 0, 5);
        let e = f.handle("seplos/openbms/v1/meta", &meta("b1", true, json!([{"addr": 0}])), 0, 6);
        assert_eq!((master_view(&e).ccl, master_view(&e).read_caps), (None, Some(0x001F)));
    }

    #[test]
    fn a_boot_change_forgets_the_clock_offset() {
        let mut f = Feeder::new("seplos");
        f.handle("seplos/openbms/v1/meta", &meta("b1", true, json!([])), 0, 0);
        let e = f.handle("seplos/openbms/v1/pack/0", &pack_msg("b1", 1, 0, 4_000, 9_000), 500_000, 10);
        assert!(feeds(&e)[0].skew_ms.is_some());
        let e = f.handle("seplos/openbms/v1/meta", &meta("b2", true, json!([])), 600_000, 20);
        assert_eq!((feeds(&e)[0].skew_ms, feeds(&e)[0].state), (None, "waiting"));
        // a meta of the same boot sets none either: its receipt time says nothing about the add-on's clock
        let e = f.handle("seplos/openbms/v1/meta", &meta("b2", true, json!([])), 700_000, 30);
        assert_eq!(feeds(&e)[0].skew_ms, None);
        let e = f.handle("seplos/openbms/v1/pack/0", &pack_msg("b2", 1, 0, 4_000, 9_000), 800_000, 40);
        assert_eq!(feeds(&e)[0].skew_ms, Some(9_010 - 800_000));
    }

    #[test]
    fn read_caps_keep_the_last_good_identity() {
        let mut f = Feeder::new("seplos");
        f.handle("seplos/openbms/v1/meta", &meta("b1", true, json!([{"addr": 0, "maint": {"t": 1, "hex": ext_identity(0x001F)}}])), 0, 0);
        let e = f.handle("seplos/openbms/v1/meta", &meta("b1", true, json!([{"addr": 0, "maint": {"t": 2, "hex": "455854"}}])), 0, 1);
        assert_eq!(master_view(&e).read_caps, Some(0x001F));
        let e = f.handle("seplos/openbms/v1/meta", &meta("b2", true, json!([{"addr": 0, "maint": null}])), 0, 2);
        assert_eq!(master_view(&e).read_caps, None, "a new boot starts over");
    }

    #[test]
    fn wrong_version_shows_an_error() {
        let mut f = Feeder::new("seplos");
        let mut m: Value = serde_json::from_slice(&meta("b1", true, json!([]))).unwrap();
        m["v"] = json!(2);
        let e = f.handle("seplos/openbms/v1/meta", &serde_json::to_vec(&m).unwrap(), 0, 0);
        assert_eq!(feeds(&e)[0].version_error.as_deref(), Some("feed version 2 not supported"));
    }

    #[test]
    fn system_message_uses_r1000_time() {
        let mut f = Feeder::new("seplos");
        f.handle("seplos/openbms/v1/meta", &meta("b1", true, json!([])), 0, 0);
        let regs: Vec<u8> = (0..21u16).flat_map(|r| r.to_be_bytes()).collect();
        let msg = serde_json::to_vec(&json!({"v": 1, "boot": "b1", "seq": 2, "sent_at": 9, "r1000": {"t": 7, "hex": hex(&regs)}})).unwrap();
        let e = f.handle("seplos/openbms/v1/system", &msg, 0, 0);
        let Effect::System { ui, t } = &e[0] else { panic!() };
        assert_eq!(*t, 7);
        assert!(ui.values.is_some());
    }

    // ---- source switch and guard ----

    #[test]
    fn auth_refusal_keeps_the_current_source() {
        let state = AppState::default();
        *state.source.lock().unwrap() = Some(SourceKind::Bus);
        new_link(&state, Some("inst-a".into()));
        let gen = link_now(&state).gen;
        let r = connect_with(&state, Some("inst-a"), || Err::<(), _>("Connection refused, return code: `BadUserNamePassword`".to_string()));
        assert!(r.unwrap_err().contains("BadUserNamePassword"));
        assert_eq!(*state.source.lock().unwrap(), Some(SourceKind::Bus));
        assert_eq!(link_now(&state).gen, gen);
    }

    #[test]
    fn an_add_on_restart_keeps_the_connection_a_failed_reconnect_finds() {
        let state = AppState::default();
        let (_, first) = connect_with(&state, Some("inst-a"), || Ok(())).unwrap();
        let opened = crate::link_state_of(&state).unwrap();
        assert_eq!((opened.gen, opened.connection), (first, first));
        // the add-on publishes a new boot: a new link generation on the same broker connection
        let boot = new_boot(&state, Some("inst-a"));
        assert!(boot > first);
        // a manual reconnect that fails at the broker leaves the running feed as it is
        assert!(connect_with(&state, Some("inst-a"), || Err::<(), _>("refused".to_string())).is_err());
        let now = crate::link_state_of(&state).unwrap();
        assert_eq!((now.gen, now.connection, now.source, now.installation.as_deref()), (boot, first, SourceKind::Mqtt, Some("inst-a")));
    }

    #[test]
    fn a_broker_that_accepts_takes_over() {
        let state = AppState::default();
        *state.source.lock().unwrap() = Some(SourceKind::Bus);
        let before = link_now(&state).gen;
        let (_, gen) = connect_with(&state, None, || Ok(())).unwrap();
        assert!(gen > before);
        assert_eq!(*state.source.lock().unwrap(), Some(SourceKind::Mqtt));
    }

    #[test]
    fn the_guard_refuses_bms_io_while_the_source_is_mqtt() {
        let state = AppState::default();
        assert!(crate::bms_io_allowed(&state).is_ok());
        *state.source.lock().unwrap() = Some(SourceKind::Mqtt);
        assert_eq!(crate::bms_io_allowed(&state).unwrap_err(), crate::MQTT_SOURCE);
        *state.source.lock().unwrap() = Some(SourceKind::Bus);
        assert!(crate::bms_io_allowed(&state).is_ok());
    }

    #[test]
    fn only_a_decoded_measurement_makes_the_feed_live() {
        let mut f = Feeder::new("seplos");
        f.handle("seplos/openbms/v1/meta", &meta("b1", true, json!([])), 0, 0);
        let failed = serde_json::to_vec(&json!({"v": 1, "boot": "b1", "seq": 1, "sent_at": 5, "addr": 0, "r42": {"t": 4, "err": "failed"}})).unwrap();
        let e = f.handle("seplos/openbms/v1/pack/0", &failed, 0, 20_000);
        assert!(feeds(&e).iter().all(|v| v.state == "waiting"), "{e:?}");
        assert!(matches!(e[0], Effect::Pack { .. }), "the failure still reaches the UI");
        let e = f.handle("seplos/openbms/v1/pack/0", &pack_msg("b1", 2, 0, 1, 2), 0, 40_000);
        assert_eq!(feeds(&e)[0].state, "live");
    }

    #[test]
    fn after_stop_no_effect_of_the_old_source_applies() {
        let state = AppState::default();
        let (_, gen) = connect_with(&state, None, || Ok(())).unwrap();
        let (client, _conn) = Client::new(MqttOptions::new("t", "127.0.0.1", 1), 1);
        let flag = Arc::new(AtomicBool::new(false));
        *state.mqtt.lock().unwrap() = Some(Running { stop: flag.clone(), client });
        assert!(current(&state, &flag, gen));
        // a new connection: stop first (under the gate), then the new link
        assert!(stop(&state));
        new_link(&state, Some("inst-b".into()));
        assert!(!current(&state, &flag, gen));
        assert!(!current(&state, &flag, link_now(&state).gen), "stopped stays stopped");
    }

    #[test]
    fn a_broker_error_is_named_and_cleared_by_the_next_message() {
        let mut f = Feeder::new("seplos");
        f.handle("seplos/openbms/v1/meta", &meta("b1", true, json!([])), 0, 0);
        let e = f.link_lost("payload size limit exceeded", 1);
        let v = feeds(&e)[0];
        assert_eq!((v.state, v.link_error.as_deref()), ("broker", Some("payload size limit exceeded")));
        let e = f.handle("seplos/openbms/v1/pack/0", &pack_msg("b1", 1, 0, 1, 2), 0, 2);
        let v = feeds(&e)[0];
        assert_eq!((v.state, v.link_error.as_deref()), ("live", None));
    }

    #[test]
    fn the_broker_takes_a_meta_far_above_10_kb() {
        let o = broker_options(&MqttSettings { host: "h".into(), port: 1883, user: String::new(), password: String::new(), tls: false, base: "seplos".into() });
        assert!(o.max_packet_size() >= 1024 * 1024);
    }

    #[test]
    fn a_reconnect_without_messages_clears_the_broker_error() {
        let mut f = Feeder::new("seplos");
        f.handle("seplos/openbms/v1/meta", &meta("b1", true, json!([])), 0, 0);
        f.link_lost("connection reset", 1);
        let e = f.reconnected(2);
        assert_eq!((feeds(&e)[0].state, feeds(&e)[0].link_error.as_deref()), ("waiting", None));
    }

    #[test]
    fn a_reconnect_after_measurements_waits_for_new_ones() {
        let mut f = Feeder::new("seplos");
        f.handle("seplos/openbms/v1/meta", &meta("b1", true, json!([])), 0, 0);
        f.handle("seplos/openbms/v1/pack/0", &pack_msg("b1", 1, 0, 1, 2), 0, 1);
        f.link_lost("connection reset", 2);
        assert_eq!(feeds(&f.reconnected(3))[0].state, "waiting");
    }

    #[test]
    fn a_refused_feed_subscription_is_named() {
        let mut f = Feeder::new("seplos");
        let e = f.subscribed(&[false, true], 1);
        assert_eq!(feeds(&e)[0].state, "denied");
        // only the availability refused: measurements still count
        let mut f = Feeder::new("seplos");
        assert!(f.subscribed(&[true, false], 1).is_empty());
    }

    #[test]
    fn a_refused_availability_drops_an_old_offline() {
        let mut f = Feeder::new("seplos");
        f.handle("seplos/openbms/v1/meta", &meta("b1", true, json!([])), 0, 0);
        f.handle("seplos/availability", b"offline", 0, 1);
        f.subscribed(&[true, false], 2);
        let e = f.handle("seplos/openbms/v1/pack/0", &pack_msg("b1", 1, 0, 1, 2), 0, 3);
        assert_eq!(feeds(&e)[0].state, "live");
    }
}
