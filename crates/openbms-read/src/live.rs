//! Live values: what the running app has in memory, shared by the app (producer and endpoint, `ai_live.rs`) and the
//! MCP side (consumer). The producer keeps one `Generation` per link; the endpoint copies it under a short lock and
//! turns it into a sanitized, scoped `snapshot` here, so the raw endpoint never carries more than the MCP result.
//! Nothing here can cause a bus request: it only formats what the poll thread already received.

use crate::error::{Code, Fail, Res};
use crate::mcp::out;
use crate::policy::Policy;
use openbms_proto::{Status, SystemValues, Telemetry};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

pub const PROTOCOL: u32 = 2;
/// The one line a client of protocol 1 sends. The app answers it with its version alone (`legacy_answer`), which that
/// client's decoder maps to `restart_required`.
pub const LEGACY_REQUEST: &str = "{\"v\":1,\"get\":\"snapshot\"}";
pub const MAX_REQUEST: usize = 1024;
pub const MAX_RESPONSE: usize = 256 * 1024;
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// A request of protocol 2: the snapshot, or one diagnostic section of one pack address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    Snapshot,
    Pack { address: u8, section: crate::diag::Section },
}

/// What a request line is: the legacy line, a valid request, or nothing the app answers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Line {
    Legacy,
    Request(Request),
    Invalid,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Wire {
    v: u32,
    get: String,
    #[serde(default)]
    address: Option<u8>,
    #[serde(default)]
    section: Option<String>,
}

impl Request {
    /// The line the client sends (without its newline).
    pub fn line(&self) -> String {
        match self {
            Request::Snapshot => json!({ "v": PROTOCOL, "get": "snapshot" }).to_string(),
            Request::Pack { address, section } => json!({ "v": PROTOCOL, "get": "pack", "address": address, "section": section.as_str() }).to_string(),
        }
    }

    /// The strict grammar: at most `MAX_REQUEST` bytes, no unknown or repeated field, `v` 2, a snapshot without address
    /// or section, a pack with an address 0..=15 and a known section. The legacy line only byte for byte.
    pub fn classify(line: &[u8]) -> Line {
        if line == LEGACY_REQUEST.as_bytes() {
            return Line::Legacy;
        }
        if line.len() > MAX_REQUEST {
            return Line::Invalid;
        }
        // a JSON object only (a struct also takes a positional array), and a key either absent or with a value: an
        // explicit null is no absent field
        match serde_json::from_slice::<Value>(line) {
            Ok(Value::Object(o)) if o.values().all(|v| !v.is_null()) => {}
            _ => return Line::Invalid,
        }
        // the struct for the fields themselves: an unknown or repeated one is refused there
        let Ok(w) = serde_json::from_slice::<Wire>(line) else { return Line::Invalid };
        if w.v != PROTOCOL {
            return Line::Invalid;
        }
        match (w.get.as_str(), w.address, w.section.as_deref()) {
            ("snapshot", None, None) => Line::Request(Request::Snapshot),
            ("pack", Some(address), Some(s)) if address <= 15 => match crate::diag::Section::parse(s) {
                Some(section) => Line::Request(Request::Pack { address, section }),
                None => Line::Invalid,
            },
            _ => Line::Invalid,
        }
    }
}

/// The app's answer to the legacy line: its version and protocol, no data.
pub fn legacy_answer() -> String {
    json!({ "app_version": APP_VERSION, "protocol": PROTOCOL }).to_string()
}

/// The UI's freshness rule (`freshness.ts`): two polling rounds, never below 5 s; 30 s without a learned interval.
const STALE_MIN: Duration = Duration::from_secs(5);
const STALE_FALLBACK: Duration = Duration::from_secs(30);

pub fn stale_after(interval: Option<Duration>) -> Duration {
    interval.map_or(STALE_FALLBACK, |i| (2 * i).max(STALE_MIN))
}

/// One kind of answer (telemetry, status or system values): the last good value, when it came, and the last attempt.
#[derive(Clone, Debug)]
pub struct Part<T> {
    pub value: Option<T>,
    pub received: Option<Instant>,
    pub attempted: Option<Instant>,
    pub ok: bool,
}

impl<T> Default for Part<T> {
    fn default() -> Self {
        Part { value: None, received: None, attempted: None, ok: false }
    }
}

impl<T> Part<T> {
    /// A new attempt: a value on success, the old value kept on failure.
    pub fn attempt(&mut self, at: Instant, value: Option<T>) {
        self.attempted = Some(at);
        self.ok = value.is_some();
        if let Some(v) = value {
            self.value = Some(v);
            self.received = Some(at);
        }
    }

    pub fn fresh(&self, now: Instant, interval: Option<Duration>) -> bool {
        self.ok && self.value.is_some() && self.received.is_some_and(|r| now.saturating_duration_since(r) <= stale_after(interval))
    }

    fn age_s(&self, now: Instant) -> Option<u64> {
        self.received.map(|r| now.saturating_duration_since(r).as_secs())
    }
}

#[derive(Clone, Debug, Default)]
pub struct PackState {
    pub telemetry: Part<Telemetry>,
    pub status: Part<Status>,
    /// smoothed time between two telemetry answers
    pub interval: Option<Duration>,
    /// MQTT: when the source sent it (its clock, ms), kept apart from the local receipt time
    pub source_time: Option<i64>,
}

impl PackState {
    /// The learned interval from a new successful telemetry receipt, smoothed exactly like the UI's (`store.ts`
    /// `smoothInterval`: 70 % of the old interval, 30 % of the new gap).
    pub fn learn(&mut self, at: Instant) {
        if let Some(prev) = self.telemetry.received {
            let d = at.saturating_duration_since(prev).as_secs_f64() * 1000.0;
            let ms = match self.interval {
                Some(i) => i.as_secs_f64() * 1000.0 * 0.7 + d * 0.3,
                None => d,
            };
            self.interval = Some(Duration::from_secs_f64(ms / 1000.0));
        }
    }
}

/// What a link's bank check says about its packs: confirmed, unconfirmed (reads not finished or no board confirmed),
/// foreign (a pack of another installation), unverifiable (CAN socket or feed: the BMS serial is not visible).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bank {
    Confirmed,
    Unconfirmed,
    Foreign,
    Unverifiable,
}

impl Bank {
    pub fn as_str(self) -> &'static str {
        match self {
            Bank::Confirmed => "confirmed",
            Bank::Unconfirmed => "unconfirmed",
            Bank::Foreign => "foreign",
            Bank::Unverifiable => "unverifiable",
        }
    }
}

/// One link's live state. `token` counts every transition; a write carries the producer's link generation and is
/// applied only while it equals `link`.
#[derive(Clone, Debug)]
pub struct Generation {
    pub token: u64,
    pub link: u64,
    pub installation: Option<String>,
    /// its label number (`Installation <n>`), set by the producer from the store once per link (`labelled`)
    pub label: Option<usize>,
    pub labelled: bool,
    /// the polling set's token: answers of a replaced poller (same link) carry another one and are dropped
    pub poll: u64,
    /// counts every change of the packs the bank verdict is about (polling set, a feed's new pack): a verdict computed
    /// for an older set is not published
    pub rev: u64,
    /// rs485 / can / mqtt; None until the first answer says
    pub source_kind: Option<&'static str>,
    pub bank: Bank,
    pub roster: Vec<u8>,
    pub packs: BTreeMap<u8, PackState>,
    pub system: Part<SystemValues>,
    /// what was observed about each address apart from its answers (`PackMeta`): never adds an entry to `packs`, so
    /// `connected`, the roster's coverage and freshness stay the answers' alone
    pub meta: BTreeMap<u8, PackMeta>,
    /// the counter of this generation's tickets (`Ticket::seq`)
    pub seq: u64,
    /// the recorder as it last reported (`Recording`); shown only for this link and installation
    pub recording: Option<Recording>,
    /// the boards (address, token) the app read 0x51 of once on this link (`ai_live::Cache::claim_oem_read`)
    pub oem_asked: std::collections::BTreeSet<(u8, u64)>,
    /// Verified serial renames on this link map new tokens to the board's original 0x51 reservation key.
    pub oem_aliases: BTreeMap<(u8, u64), u64>,
    /// the master's profile and marker as this link read them (address 0 only)
    pub master: MasterLive,
    /// the open bootloader records of this link's installation as the store last gave them (installation, records);
    /// shown only for that installation
    pub pending: Option<(String, Vec<PendingLive>)>,
    /// whether notifications can fire for this link (`NotifyLive`)
    pub notify: NotifyLive,
    /// the Home Assistant feed's health on this link (`FeedLive`); None for a direct connection
    pub feed: Option<FeedLive>,
    /// the answer times the poll thread measured on this link (`LinkTiming`); None before its first round
    pub timing: Option<LinkTiming>,
    /// per address what the bank decided about the board answering there (`BoardLive`)
    pub boards: BTreeMap<u8, BoardLive>,
    /// the groups and pairs of this link's installation as the store holds them now (`Layout`)
    pub layout: Option<Layout>,
    /// the live pair check's memory (`PairLive`)
    pub pairs: PairLive,
}

/// The live pair check's memory (`livePairs.ts`): the time-stamped answers of each pack within the window, the source's
/// clock and the last result (its hysteresis). Fed by every pack answer; gone with the link.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PairLive {
    pub samples: BTreeMap<u8, Vec<crate::derive::pairs::Sample>>,
    /// the source's newest read time (ms) and when it arrived here
    pub clock: Option<(i64, Instant)>,
    pub last: Vec<crate::derive::pairs::Check>,
    /// when `last` was computed, on the source's clock
    pub last_at: Option<i64>,
}

/// An installation's groups (pack membership only, names never) and pairs, copied at the link's begin and on every
/// layout write for it; shown only for that installation.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Layout {
    pub installation: String,
    pub groups: Vec<Vec<u8>>,
    /// (plus, minus)
    pub pairs: Vec<(u8, u8)>,
}

/// What this link's bank check decided about the board at an address, without its serial: "known" (a board of this
/// installation here), "unconfirmed" (with why: "new", "moved", "foreign", "legacy", "earlier"), "unchecked" (no serial
/// to compare), "failed"; and its String 2 as this link read it ("real", "none") and whether from canonical bytes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BoardLive {
    pub verdict: &'static str,
    pub why: Option<&'static str>,
    pub serial_state: &'static str,
    pub canonical: Option<bool>,
}

/// A connection's answer times per request class, as the UI's link timing shows them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LinkTiming {
    /// a network gateway: the budgets learn from the answers
    pub adaptive: bool,
    pub classes: Vec<TimingClass>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TimingClass {
    /// "ascii" | "modbus" | "binary"
    pub class: &'static str,
    pub samples: usize,
    pub p90_ms: Option<u64>,
    pub max_ms: Option<u64>,
    pub budget_ms: u64,
}

fn timing(g: &Generation) -> Value {
    g.timing.as_ref().map_or(Value::Null, |t| {
        json!({ "adaptive": t.adaptive, "classes": t.classes.iter().map(|c| json!({ "class": c.class, "samples": c.samples, "p90_ms": c.p90_ms, "max_ms": c.max_ms, "budget_ms": c.budget_ms })).collect::<Vec<_>>() })
    })
}

/// The feed's health as the app's feed view had it, typed: its state, the bus the add-on polls, its clock offset,
/// whether its version is supported and whether this link began with a boot change, and per pack what its metadata
/// carries (also for a pack without answers). Never a text of the broker or the add-on.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FeedLive {
    /// "waiting" | "live" | "off" | "offline" | "broker" | "denied"
    pub state: &'static str,
    /// when the state took its value (a repeated view leaves it)
    pub since: Option<Instant>,
    /// "can" | "rs485" | "unknown"; None: not given
    pub bus: Option<&'static str>,
    pub skew_ms: Option<i64>,
    /// None until a message showed its version
    pub version_supported: Option<bool>,
    pub boot_changed: bool,
    pub packs: Vec<FeedPack>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct FeedPack {
    pub address: u8,
    pub device_known: bool,
    pub identity_known: bool,
    pub serials_known: bool,
    pub ccl_known: bool,
    /// the add-on's time of its parameter read (its clock)
    pub params_source_t_ms: Option<i64>,
}

/// The feed's health; null for a direct connection.
fn feed(g: &Generation, now: Instant) -> Value {
    let Some(f) = &g.feed else { return Value::Null };
    json!({ "state": f.state, "state_age_s": f.since.map(|s| out::f(Some(now.saturating_duration_since(s).as_secs_f64()), 1)), "bus": f.bus, "skew_ms": f.skew_ms,
        "version_supported": f.version_supported, "boot_changed": f.boot_changed,
        "packs": f.packs.iter().map(|p| json!({ "address": p.address, "device_known": p.device_known, "identity_known": p.identity_known, "serials_known": p.serials_known,
            "ccl_known": p.ccl_known, "params_source_t_ms": p.params_source_t_ms, "covered": covered(g, p.address) })).collect::<Vec<_>>(), "help_id": "topic.mqtt" })
}

/// What `notify_status` tells the settings, for this link: the installation's switch as the connection uses it (None:
/// not given yet), and why its answers cannot notify (the CAN socket's master not matched, on RS485-1/2 no pack
/// confirmed yet), from the same bank rules.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NotifyLive {
    pub enabled: Option<bool>,
    /// None until the bank published its part for this link
    pub can_unchecked: Option<bool>,
    pub none_confirmed: Option<bool>,
}

/// Whether notifications fire for this link now; null without an installation.
fn notify(g: &Generation) -> Value {
    if g.installation.is_none() {
        return Value::Null;
    }
    let n = &g.notify;
    json!({ "enabled": n.enabled, "can_unchecked": n.can_unchecked, "none_confirmed": n.none_confirmed,
        // unknown until both the switch and the bank's part are known
        "eligible": match (n.enabled, n.can_unchecked, n.none_confirmed) {
            (Some(e), Some(c), Some(none)) => json!(e && !c && !none),
            _ => Value::Null,
        }, "help_id": "topic.notifications" })
}

/// A pack of this link's installation that may hang in its bootloader: a record an installation-bound flash wrote
/// (step 16), still open and applicable to a board of this installation there; its release from the catalog only.
#[derive(Clone, Debug, PartialEq)]
pub struct PendingLive {
    pub address: u8,
    pub release: &'static str,
    pub since: i64,
}

/// The open bootloader records of this link's installation; null until the store gave them for it.
fn pending(g: &Generation) -> Value {
    match &g.pending {
        Some((inst, list)) if g.installation.as_ref() == Some(inst) => {
            json!(list.iter().map(|p| json!({ "address": p.address, "release": p.release, "since_t": out::t(p.since), "since_t_ms": p.since })).collect::<Vec<_>>())
        }
        _ => Value::Null,
    }
}

/// What this link read of the master (address 0): its profile (identity kind, release gates) and its marker, each with
/// its own ticket and time.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MasterLive {
    pub profile: Option<Obs<MasterProfile>>,
    pub marker: Option<Obs<MarkerFacts>>,
}

/// The master's profile as the app decided it: "patched" | "unknown_patch" | "no_0x64" | "unknown", its identity, the
/// release bits of its Group0 (each only where the build has it) and whether a write since left them open.
#[derive(Clone, Debug, PartialEq)]
pub struct MasterProfile {
    pub kind: &'static str,
    pub info: Option<openbms_proto::ExtInfo>,
    pub gates: Option<Gates>,
    pub gates_stale: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Gates {
    pub write: Option<bool>,
    pub start: Option<bool>,
    pub power: Option<bool>,
}

/// The master's marker as a 64/02 at address 0 showed it: "off" | "on" | "foreign", the slave count it works with, and
/// after a release what it says about the polling ("unverified" | "no-slaves").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MarkerFacts {
    pub marker: Option<&'static str>,
    pub slaves: Option<u8>,
    pub polling: Option<&'static str>,
}

/// Group0/Group7 of this link's last parameter read of an address (or a write's read-back), with the build it was read
/// under; `stale`: a group write since then left them open.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Groups {
    pub group0: u8,
    pub group7: Option<u8>,
    pub build: Option<openbms_proto::ExtInfo>,
    pub stale: bool,
}

pub fn wall_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

/// The recorder's state, as `history.rs` reports it on every row written and on every change of target, hold,
/// start, stop and connection.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Recording {
    pub enabled: bool,
    pub active: bool,
    pub held: bool,
    /// "pending" | "confirm" | "foreign"
    pub held_reason: Option<&'static str>,
    /// the link generation it records for (None: no connection)
    pub link: Option<u64>,
    /// the installation of that connection
    pub site: Option<String>,
    /// this installation's target: None every pack, a list only those (empty: none); the master's values
    pub packs: Option<Vec<u8>>,
    pub system: bool,
    pub interval_s: u64,
    pub first_row: Option<i64>,
    pub last_row: Option<i64>,
    pub saved_packs: Vec<u8>,
    pub saved_system: bool,
}

/// The recorder of this link and installation, else null (another installation's, or none connected).
fn recording(g: &Generation) -> Value {
    let Some(r) = g.recording.as_ref().filter(|r| r.link == Some(g.link) && g.installation.is_some() && r.site == g.installation) else { return Value::Null };
    json!({
        "enabled": r.enabled, "active": r.active, "held": r.held, "held_reason": crate::catalog::known(r.held_reason, &["pending", "confirm", "foreign"]),
        "packs": r.packs.as_ref().map_or(json!("all"), |p| json!(p)), "system": r.system, "interval_s": r.interval_s,
        "first_row_t": out::t_opt(r.first_row), "last_row_t": out::t_opt(r.last_row), "saved_packs": r.saved_packs, "saved_system": r.saved_system,
    })
}

impl Default for Generation {
    fn default() -> Self {
        Generation { token: 0, link: 0, installation: None, label: None, labelled: false, poll: 0, rev: 0, source_kind: None, bank: Bank::Unconfirmed, roster: vec![], packs: BTreeMap::new(), system: Part::default(), meta: BTreeMap::new(), seq: 0, recording: None, oem_asked: Default::default(), oem_aliases: Default::default(), master: Default::default(), pending: None, notify: Default::default(), feed: None, timing: None, boards: BTreeMap::new(), layout: None, pairs: PairLive::default() }
    }
}

/// Taken *before* the exchange an observation comes from: the link, the polling set (where the producer has one), the
/// address, its board revision then and an order number. An observation is accepted only while link, poll and board
/// revision are still the cache's, and only when it is newer than the one it replaces (D1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ticket {
    pub link: u64,
    pub poll: Option<u64>,
    pub address: u8,
    pub board_rev: u64,
    pub seq: u64,
}

/// Why an observation has no value: a fixed word, never a text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailKind {
    Silent,
    Refused,
    Malformed,
    Unsupported,
    WriteUnverified,
}

impl FailKind {
    pub fn as_str(self) -> &'static str {
        match self {
            FailKind::Silent => "silent",
            FailKind::Refused => "refused",
            FailKind::Malformed => "malformed",
            FailKind::Unsupported => "unsupported",
            FailKind::WriteUnverified => "write_unverified",
        }
    }
}

/// Where an observation came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObsSource {
    /// the pack search (0x51)
    Scan,
    /// the read-back after a flash
    Flash,
    /// the Home Assistant feed
    Feed,
    /// a pack's own 64/03
    PackProbe,
    /// the CAN socket master's profile read
    MasterProfile,
    /// the CAN protocol's read-back after setting it (0xA6)
    Setting,
    /// a read the user started (a diagnostic, the parameters, the access view)
    Read,
    /// the read-back of a write the user started
    ReadBack,
    /// a marker read at the master
    MarkerRead,
    /// the state after a marker set or clear at the master
    MarkerSet,
    /// the poll thread's own answer
    Poll,
}

impl ObsSource {
    pub fn as_str(self) -> &'static str {
        match self {
            ObsSource::Scan => "scan",
            ObsSource::Flash => "flash",
            ObsSource::Feed => "feed",
            ObsSource::PackProbe => "pack_probe",
            ObsSource::MasterProfile => "master_profile",
            ObsSource::Setting => "setting",
            ObsSource::Read => "read",
            ObsSource::ReadBack => "read_back",
            ObsSource::MarkerRead => "marker_read",
            ObsSource::MarkerSet => "marker_set",
            ObsSource::Poll => "poll",
        }
    }
}

/// One observation: its value (or why there is none), the ticket it was taken under, when it came (local and wall
/// clock), its source, and the seq the store acknowledged for it (`stored_seq`; None: not stored).
#[derive(Clone, Debug, PartialEq)]
pub struct Obs<T> {
    pub value: Result<T, FailKind>,
    pub ticket: Ticket,
    pub at: Instant,
    pub at_ms: i64,
    pub source: ObsSource,
    pub stored_seq: Option<u64>,
}

impl<T> Obs<T> {
    pub fn new(value: T, ticket: Ticket, source: ObsSource, at: Instant, at_ms: i64) -> Self {
        Obs { value: Ok(value), ticket, at, at_ms, source, stored_seq: None }
    }
    pub fn age_s(&self, now: Instant) -> u64 {
        now.saturating_duration_since(self.at).as_secs()
    }
}

/// An address's firmware as observed on this link: the 0x51 OEM version (major, minor), its CAN protocol code (None:
/// a text the catalog does not offer), and the 64/03 identity.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Firmware {
    pub oem: Option<Obs<(u8, u8)>>,
    pub can: Option<Obs<Option<u8>>>,
    pub ext: Option<Obs<crate::catalog::ExtSeen>>,
}

/// The board revision of an address on this link and the revision this link's own serial read bound (D6): an
/// observation with an older ticket is live only (`board_checked: false`) and never stored. `changed`: the board
/// changed on this link (another, blank or unreadable String 2, a flash, the address left the polling set) and no
/// serial read bound the new one yet; under a restricted scope nothing of the address is shown meanwhile.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BoardRev {
    pub rev: u64,
    pub bound: Option<u64>,
    pub changed: bool,
    /// a token of the String 2 the bank saw last at the address (`bank::board_token`; never the serial itself)
    pub token: Option<u64>,
}

impl BoardRev {
    /// Made on the board this link's serial read bound.
    pub fn checked(&self, t: &Ticket) -> bool {
        self.bound.is_some_and(|b| t.board_rev >= b && t.board_rev == self.rev)
    }
}

/// What was observed about an address. Kept as long as the link (also after the address left the polling set), so
/// its board revision only grows.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PackMeta {
    pub board: BoardRev,
    pub firmware: Firmware,
    /// the user's diagnostic reads of the address on this board (`diag.rs`)
    pub diag: BTreeMap<crate::diag::Section, crate::diag::DiagObs>,
    pub groups: Option<Obs<Groups>>,
    /// when the poll thread last saw the hard-stop behaviour in a fresh status (wall clock, ms)
    pub hard_stop_seen: Option<Obs<()>>,
    /// per diagnostic slot (a section, or the groups as None) the order number below which a result is refused: set
    /// where the slot was invalidated, dropped or marked, so a result begun before can never land, also in an empty slot
    pub fences: BTreeMap<Option<crate::diag::Section>, u64>,
    /// the board revision the first real String 2 at the address gave (a diagnostic read begun before still counts)
    pub first_rev: Option<u64>,
    /// a real String 2 (or a board change after one) was seen at the address on this link: kept over roster changes,
    /// so only the very first identification counts as first
    pub identified: bool,
}

impl PackMeta {
    /// Everything observed about the old board goes; the revision stays with the caller.
    pub fn clear_board(&mut self) {
        self.firmware = Default::default();
        self.diag.clear();
        self.groups = None;
        self.hard_stop_seen = None;
    }

    fn any(&self) -> bool {
        let fw = &self.firmware;
        fw.oem.is_some() || fw.can.is_some() || fw.ext.is_some() || !self.diag.is_empty() || self.groups.is_some() || self.hard_stop_seen.is_some()
    }
}

/// One slot of a firmware observation the store keeps (`firmware_seen`), acknowledged on its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slot {
    Oem,
    Can,
    Ext,
}

impl Generation {
    /// One pack answer with telemetry for the pair check (`livePairs.ts` `addAnswer`, then `checkPairs` as the dashboard
    /// runs it): `read_at` the telemetry's read time (ms), `sent_at` a feed's send time (its clock), `now` the arrival.
    pub fn pair_answer(&mut self, address: u8, telemetry: &Telemetry, read_at: i64, sent_at: Option<i64>, now: Instant) {
        use crate::derive::pairs::{self, Sample};
        // the source's "now": a feed's send time, else the read time
        let clock = sent_at.unwrap_or(read_at);
        if self.pairs.clock.is_none_or(|(c, _)| clock >= c) {
            self.pairs.clock = Some((clock, now));
        }
        // Replay the old window before pruning it or adding a sample that was absent at those expiries.
        self.advance_pairs(now);
        let list = self.pairs.samples.entry(address).or_default();
        list.retain(|x| read_at - x.t <= pairs::WINDOW_MS);
        list.push(Sample { t: read_at, i: telemetry.effective_current(), u: telemetry.port_voltage });
        if list.len() > pairs::MAX_SAMPLES {
            list.remove(0);
        }
        self.advance_pairs(now);
    }

    /// Commit the window under the current membership. Call before and after a membership edit
    /// so newly added pairs start at the edit time and retained pairs keep their hysteresis.
    pub fn advance_pairs(&mut self, now: Instant) {
        self.pairs.last = self.pair_checks(now);
        self.pairs.last_at = self.window_now(now);
    }

    /// The check over the answers in the window as of `now`, with the last result as its hysteresis stepped through
    /// every change of the window since it was computed (an answer leaving it), as the dashboard re-checks whenever the
    /// means change; on a copy, so a read never changes the cache.
    fn pair_checks(&self, now: Instant) -> Vec<crate::derive::pairs::Check> {
        use crate::derive::pairs;
        let Some(wnow) = self.window_now(now) else { return vec![] };
        let valid = self.valid_pairs();
        let soc = |a: u8| self.packs.get(&a).filter(|p| p.telemetry.fresh(now, p.interval)).and_then(|p| p.telemetry.value.as_ref()).map(|t| t.soc);
        let mut steps: Vec<i64> = valid
            .iter()
            .flat_map(|(p, m)| [p, m])
            .flat_map(|a| self.pairs.samples.get(a).into_iter().flatten())
            .map(|x| x.t + pairs::WINDOW_MS + 1)
            .filter(|e| self.pairs.last_at.is_some_and(|l| *e > l) && *e < wnow)
            .collect();
        steps.sort_unstable();
        steps.dedup();
        steps.push(wnow);
        let mut last = self.pairs.last.clone();
        for at in steps {
            let means = self.pair_means_at(at);
            last = pairs::check_pairs(&valid, |a| means.get(&a).map(|m| m.0), &last, soc, |a| means.get(&a).map(|m| m.1));
        }
        last
    }

    /// "Now" on the source's clock (`windowNow`): its newest read time plus the local time since it arrived.
    fn window_now(&self, now: Instant) -> Option<i64> {
        let (read, at) = self.pairs.clock?;
        Some(read + i64::try_from(now.saturating_duration_since(at).as_millis()).unwrap_or(i64::MAX / 2))
    }

    /// A pack whose answers no longer belong to this pair check (it left the polling set, its board changed): its
    /// answers and every result of a pair with it go.
    pub fn forget_pair_member(&mut self, address: u8) {
        self.pairs.samples.remove(&address);
        self.pairs.last.retain(|c| c.plus != address && c.minus != address);
    }

    /// The layout's pairs of packs this link lists (`validPairs`).
    fn valid_pairs(&self) -> Vec<(u8, u8)> {
        layout_of(self).map_or(vec![], |l| crate::derive::pairs::valid_pairs(&l.pairs, &listed(self)))
    }

    /// Per pack of a valid pair its mean current and output voltage over the pair's paired answers in the window, as of
    /// `now` on the source's clock (`windowNow`).
    fn pair_means(&self, now: Instant) -> BTreeMap<u8, (f64, f64, usize)> {
        self.window_now(now).map_or_else(BTreeMap::new, |w| self.pair_means_at(w))
    }

    /// The same at `wnow` on the source's clock.
    fn pair_means_at(&self, wnow: i64) -> BTreeMap<u8, (f64, f64, usize)> {
        use crate::derive::pairs;
        let none = vec![];
        let mut out = BTreeMap::new();
        for (p, m) in self.valid_pairs() {
            if let Some(x) = pairs::paired_means(self.pairs.samples.get(&p).unwrap_or(&none), self.pairs.samples.get(&m).unwrap_or(&none), wnow, pairs::WINDOW_MS) {
                out.insert(p, (x.a, x.ua, x.n));
                out.insert(m, (x.b, x.ub, x.n));
            }
        }
        out
    }

    /// Whether an observation under `t` may still be applied: same link, same polling set (if it had one), same board.
    pub fn accepts(&self, t: &Ticket) -> bool {
        t.link == self.link && t.poll.is_none_or(|p| p == self.poll) && self.meta.get(&t.address).map_or(0, |m| m.board.rev) == t.board_rev
    }
}

fn f(v: f64, digits: i32) -> Value {
    out::f(Some(v), digits)
}

fn telemetry_values(t: &Telemetry) -> Value {
    let max = t.cell_voltages.iter().cloned().fold(f64::NAN, f64::max);
    let min = t.cell_voltages.iter().cloned().fold(f64::NAN, f64::min);
    json!({
        "current_a": f(t.effective_current(), 2), "soc_pct": f(t.soc, 1), "voltage_v": f(t.pack_voltage, 3), "remaining_ah": f(t.remaining_capacity_ah, 2),
        "full_ah": f(t.full_capacity_ah, 2), "rated_ah": f(t.rated_capacity_ah, 2), "soh_pct": f(t.soh, 1), "cycles": t.cycles,
        "cell_min_v": out::f(min.is_finite().then_some(min), 3), "cell_max_v": out::f(max.is_finite().then_some(max), 3),
        "spread_mv": out::mv_f((max - min).is_finite().then_some((max - min) * 1000.0)),
        "cells_v": t.cell_voltages.iter().map(|v| f(*v, 3)).collect::<Vec<_>>(), "temps_c": t.cell_temperatures.iter().map(|v| f(*v, 1)).collect::<Vec<_>>(),
        "ambient_c": f(t.ambient_temperature, 1), "mosfet_c": f(t.power_temperature, 1),
        "port_voltage_v": f(t.port_voltage, 3), "reported_current_a": f(t.current, 2),
        "idle_current_ma": t.idle_current_ma, "current_offset_ma": t.current_offset_ma,
        "energy_charged_kwh": out::f(t.energy_charged_kwh, 1), "energy_charged_saturated": t.energy_charged_kwh.map(saturated),
        "energy_discharged_kwh": out::f(t.energy_discharged_kwh, 1), "energy_discharged_saturated": t.energy_discharged_kwh.map(saturated),
    })
}

/// The firmware sends 650.0 kWh once the counter reaches 6500 kWh (`telemetry.rs`): such a reading is ambiguous.
fn saturated(kwh: f64) -> bool {
    (kwh - 650.0).abs() < 0.05
}

/// The operating state of a status (0x44 system status) or the master's state word, as the UI reads it (`api.ts`
/// `packState`): off before charging before discharging before standby.
pub fn operating_state(bits: u16) -> &'static str {
    if bits & 0x20 != 0 {
        "off"
    } else if bits & 0x02 != 0 {
        "charging"
    } else if bits & 0x01 != 0 {
        "discharging"
    } else if bits & 0x10 != 0 {
        "standby"
    } else {
        "unknown"
    }
}

/// What a fresh status adds: operating state, switches, limits that are not normal (unknown codes apart), the event
/// bytes as sent and the alarms with severity and help id.
fn status_values(s: &openbms_proto::Status) -> Value {
    use openbms_proto::status::LimitState;
    let (mut active, mut unknown) = (vec![], vec![]);
    let mut add = |field: &str, index: Option<usize>, l: &LimitState| {
        let mut v = json!({ "field": field });
        if let Some(i) = index {
            v["index"] = json!(i + 1);
        }
        match l {
            LimitState::Normal => {}
            LimitState::BelowLimit | LimitState::AboveLimit => {
                v["state"] = json!(if *l == LimitState::BelowLimit { "below" } else { "above" });
                active.push(v);
            }
            LimitState::Other(code) => {
                v["code"] = json!(code);
                unknown.push(v);
            }
        }
    };
    s.cell_limits.iter().enumerate().for_each(|(i, l)| add("cell", Some(i), l));
    s.cell_temperature_limits.iter().enumerate().for_each(|(i, l)| add("cell_temperature", Some(i), l));
    add("ambient", None, &s.ambient_temperature_limit);
    add("power", None, &s.power_temperature_limit);
    add("current", None, &s.current_limit);
    add("pack_voltage", None, &s.pack_voltage_limit);
    // by severity, each key once: a known key is its own help id (16 packs with every bit set still fit)
    let mut alarms = serde_json::Map::new();
    for a in &s.alarms {
        let sev = serde_json::to_value(a.severity).ok().and_then(|v| v.as_str().map(|s| crate::catalog::known(Some(s), crate::catalog::SEVERITIES))).unwrap_or("unknown");
        let list = alarms.entry(sev).or_insert_with(|| json!([]));
        if let Value::Array(l) = list {
            l.push(json!(crate::catalog::alarm_key(&a.id)));
        }
    }
    json!({
        "operating_state": operating_state(u16::from(s.system_status)),
        // wire bit 0 is the discharge MOSFET, bit 1 the charge MOSFET (the accessors), then limiter and heater
        "switches": { "discharge_mosfet": s.discharge_mosfet_on(), "charge_mosfet": s.charge_mosfet_on(), "current_limiter": s.current_limiter_on(), "heater": s.heater_on() },
        "limits": { "not_normal": active, "unknown": unknown },
        "event_bytes": s.events,
        "alarms": alarms,
    })
}

fn system_values(s: &SystemValues) -> Value {
    json!({ "current_a": f(s.current, 2), "soc_pct": s.soc, "voltage_v": f(s.voltage, 3), "ccl_a": f(s.charge_current_limit, 2), "dcl_a": f(s.discharge_current_limit, 2),
        "cvl_v": f(s.charge_voltage_limit, 3), "dvl_v": f(s.discharge_voltage_limit, 3), "charge_allowed": s.charge_allowed, "discharge_allowed": s.discharge_allowed,
        "cell_max_v": f(s.highest_cell_voltage, 3), "cell_min_v": f(s.lowest_cell_voltage, 3), "temp_max_c": f(s.highest_cell_temperature, 1), "temp_min_c": f(s.lowest_cell_temperature, 1),
        "state": operating_state(s.state), "alarm_words": [s.alarm_word_current_voltage, s.alarm_word_temperature_misc], "pack_communication_fault": s.pack_communication_fault,
        "total_capacity_ah": s.total_capacity_ah,
        "extreme_packs": { "cell_max_v": s.highest_cell_voltage_pack, "cell_min_v": s.lowest_cell_voltage_pack, "temp_max_c": s.highest_cell_temperature_pack, "temp_min_c": s.lowest_cell_temperature_pack } })
}

/// The snapshot as the endpoint sends it: sanitized and scoped. Under a restricted scope nothing is shown for „Nur ansehen“, an installation out of scope, or a bank that is
/// not confirmed or unverifiable.
/// The visibility rule of a live link under a policy: „Nur ansehen“ only under the full scope; an installation only
/// while in scope and, under a restricted scope, with a confirmed or unverifiable bank. The app applies it when it
/// builds the snapshot; the MCP side applies it again to what it received, under the policy of admission and of
/// publication (`visible`).
pub fn allowed(installation: Option<&str>, bank: &str, policy: &Policy) -> bool {
    match installation {
        None => !policy.scope.restricted(),
        Some(i) => policy.scope.allows(i) && (!policy.scope.restricted() || bank == "confirmed" || bank == "unverifiable"),
    }
}

/// What a hidden link answers: nothing about it (no source, bank or generation).
pub fn hidden() -> Value {
    json!({ "app_version": APP_VERSION, "protocol": PROTOCOL, "live": "out_of_scope", "time_zone": out::time_zone() })
}

/// A received snapshot passes `policy`: hidden ones stay hidden, visible ones must satisfy the rule here too.
pub fn visible(v: &Value, policy: &Policy) -> bool {
    v["live"] == "ok" && allowed(v["installation"].as_str(), v["bank"].as_str().unwrap_or(""), policy)
}

/// Under a restricted scope only addresses the bank verdict covers, and none whose board changed without a new
/// binding, are shown (`covered`); applied when the app builds the snapshot and again to a received one, under the
/// policy of admission and of publication.
pub fn narrow(v: &mut Value, policy: &Policy) {
    if !policy.scope.restricted() {
        return;
    }
    // the bank's totals without what this share may not see (built by the app beside the full ones)
    if let Some(r) = v.as_object_mut().and_then(|o| o.remove(RESTRICTED_SUMMARY)) {
        v["all_fresh_for_comparison"] = r["all_fresh"].clone();
        v["bank_summary"] = r;
    }
    // a section answer of an address the verdict does not cover answers like one never read
    if let Some(s) = v.get("section").and_then(Value::as_str).and_then(crate::diag::Section::parse) {
        if v["covered"] != true {
            crate::diag::blank(v, s);
        }
        return;
    }
    if v.get("master").is_some_and(|m| m.is_object() && m["covered"] != true) {
        v["master"] = Value::Null;
    }
    // a board whose address the verdict does not cover (or whose board changed without a new binding) says nothing
    if let Some(list) = v.get_mut("packs").and_then(Value::as_array_mut) {
        for p in list.iter_mut() {
            if p.get("board").is_some_and(|b| b.is_object() && b["covered"] != true) {
                p["board"] = Value::Null;
            }
        }
    }
    if let Some(list) = v.get_mut("feed").and_then(|f| f.get_mut("packs")).and_then(Value::as_array_mut) {
        list.retain(|p| p["covered"] == true);
    }
    if let Some(list) = v.get_mut("firmware").and_then(Value::as_array_mut) {
        list.retain(|e| e["covered"] == true);
        // the neutral references of unlisted builds numbered again by first appearance among what is left, equal ones
        // equal: a hidden entry leaves no trace in them
        let mut seen: Vec<String> = vec![];
        for e in list.iter_mut() {
            if let Some(r) = e.get_mut("ext").and_then(|x| x.get_mut("build_ref")).filter(|r| r.is_string()) {
                let old = r.as_str().unwrap_or_default().to_string();
                let n = match seen.iter().position(|s| *s == old) {
                    Some(n) => n,
                    None => {
                        seen.push(old);
                        seen.len() - 1
                    }
                };
                *r = json!(format!("unlisted-{}", n + 1));
            }
        }
    }
}

/// What leaves the server: the restricted form of the bank summary is kept until publication (a share restricted between
/// admission and publication takes it), then dropped.
pub fn published(v: &mut Value) {
    if let Some(o) = v.as_object_mut() {
        o.remove(RESTRICTED_SUMMARY);
    }
}

/// The full live header every visible answer carries, snapshot or section.
fn header(g: &Generation) -> Value {
    let mut head = json!({ "app_version": APP_VERSION, "protocol": PROTOCOL, "generation": g.token, "source_kind": g.source_kind.map(crate::sanitize::source_kind),
        "bank": g.bank.as_str(), "time_zone": out::time_zone() });
    head["live"] = json!("ok");
    head["installation"] = json!(g.installation);
    head["installation_label"] = json!(g.installation.as_ref().and(g.label).map(crate::sanitize::installation_label));
    head
}

/// The answer to `{"get":"pack"}`: the header and one section of one address. The scope is applied before anything of
/// the address is looked up: a hidden link answers `hidden()` whatever was asked, and under a restricted scope an address
/// the bank verdict does not cover (or whose board changed without a new binding) answers like one never read.
pub fn section(g: &Generation, policy: &Policy, now: Instant, address: u8, section: crate::diag::Section) -> Value {
    if !allowed(g.installation.as_deref(), g.bank.as_str(), policy) {
        return hidden();
    }
    let mut v = header(g);
    v["address"] = json!(address);
    v["section"] = json!(section.as_str());
    let covered = covered(g, address);
    v["covered"] = json!(covered);
    // the same form a full-scope answer narrowed at publication gets (`narrow` → `blank`), also for a section the link
    // could never have
    if policy.scope.restricted() && !covered {
        crate::diag::blank(&mut v, section);
        return v;
    }
    let body = crate::diag::answer(g, g.meta.get(&address), address, section, now);
    if let (Value::Object(o), Value::Object(b)) = (&mut v, body) {
        o.extend(b);
    }
    v
}

/// The bank verdict covers the address (the polling set, or a feed's packs seen) and its board did not change without a
/// new binding.
fn covered(g: &Generation, address: u8) -> bool {
    let in_verdict = if g.roster.is_empty() { g.packs.contains_key(&address) } else { g.roster.contains(&address) };
    in_verdict && !g.meta.get(&address).is_some_and(|m| m.board.changed)
}

pub fn snapshot(g: &Generation, policy: &Policy, now: Instant) -> Value {
    if !allowed(g.installation.as_deref(), g.bank.as_str(), policy) {
        return hidden();
    }
    let mut head = header(g);
    head["connected"] = json!(!g.roster.is_empty() || !g.packs.is_empty() || g.system.attempted.is_some());
    head["roster"] = json!(g.roster);
    let mut packs = vec![];
    for a in g.roster.iter().chain(g.packs.keys().filter(|k| !g.roster.contains(k))) {
        let p = g.packs.get(a).cloned().unwrap_or_default();
        let (tf, sf) = (p.telemetry.fresh(now, p.interval), p.status.fresh(now, p.interval));
        let answered = p.telemetry.received.is_some();
        let mut v = json!({ "address": a, "state": if answered { "answered" } else { "waiting" }, "answered_once": answered,
            "telemetry_fresh": tf, "telemetry_age_s": p.telemetry.age_s(now), "status_fresh": sf, "status_age_s": p.status.age_s(now),
            "interval_s": p.interval.map(|i| out::f(Some(i.as_secs_f64()), 1)), "values": p.telemetry.value.as_ref().map(telemetry_values),
            "protection_state_known": sf,
            "board": g.boards.get(a).map(|b| json!({ "verdict": b.verdict, "why": b.why, "serial_state": b.serial_state, "canonical": b.canonical, "covered": covered(g, *a) })) });
        match p.status.value.as_ref().filter(|_| sf) {
            Some(s) => {
                if let (Value::Object(o), Value::Object(add)) = (&mut v, status_values(s)) {
                    o.extend(add);
                }
                v["alarm_coverage"] = json!("known");
                v["status_coverage"] = json!("known");
                v["balancing_cells"] = out::cells_of(Some(s.balancing as i64));
            }
            None => {
                // missing or stale: nothing of the status, not even an old value
                v["alarms"] = Value::Null;
                v["alarm_coverage"] = json!("unknown");
                v["status_coverage"] = json!("unknown");
            }
        }
        if g.source_kind == Some("mqtt") {
            v["source_time"] = out::t_opt(p.source_time);
            v["source_time_note"] = json!("the source's clock; ages are local receipt times");
        }
        packs.push(v);
    }
    head["packs"] = json!(packs);
    head["firmware"] = firmware(g, now);
    head["master"] = master(g, now);
    head["feed"] = feed(g, now);
    // the bank's totals as this share may see them: a restricted one without the master's evidence where its address is
    // not covered and without the feed's packs the bank check does not cover; a full reply carries the restricted form
    // too, so narrowing it at publication gives what the app would have built (`narrow`)
    let restricted_view = SummaryView { master: covered(g, 0), announced: false };
    let restricted = policy.scope.restricted();
    head["bank_summary"] = bank_summary(g, now, if restricted { restricted_view } else { SummaryView { master: true, announced: true } });
    narrow(&mut head, policy);
    if !restricted {
        head[RESTRICTED_SUMMARY] = bank_summary(g, now, restricted_view);
    }
    head["recording"] = recording(g);
    head["pending_bootloader"] = pending(g);
    head["notifications"] = notify(g);
    head["link_timing"] = timing(g);
    // from the same packs as the bank summary (a feed's announced ones too; under a restricted share its own form's)
    head["all_fresh_for_comparison"] = head["bank_summary"]["all_fresh"].clone();
    head["pairs"] = live_pairs(g, now);
    head["system"] = match &g.system.value {
        Some(s) => {
            let fresh = g.system.ok && g.system.received.is_some_and(|r| now.saturating_duration_since(r) <= STALE_FALLBACK);
            json!({ "fresh": fresh, "age_s": g.system.age_s(now), "values": system_values(s) })
        }
        None => Value::Null,
    };
    head
}

/// The packs a comparison counts: the polling set, then the packs seen outside it (a feed has no set).
fn listed(g: &Generation) -> Vec<u8> {
    g.roster.iter().copied().chain(g.packs.keys().copied().filter(|k| !g.roster.contains(k))).collect()
}

/// The master's system values while fresh (`freshness.ts` `freshSystem`).
fn fresh_system(g: &Generation, now: Instant) -> Option<&SystemValues> {
    g.system.value.as_ref().filter(|_| g.system.ok && g.system.received.is_some_and(|r| now.saturating_duration_since(r) <= STALE_FALLBACK))
}

/// The fresh telemetry by address, of the listed packs.
fn fresh_packs(g: &Generation, now: Instant) -> Vec<(u8, &Telemetry)> {
    listed(g).into_iter().filter_map(|a| g.packs.get(&a).filter(|p| p.telemetry.fresh(now, p.interval)).and_then(|p| p.telemetry.value.as_ref()).map(|t| (a, t))).collect()
}

/// The layout of this link's installation, if the link carries it.
fn layout_of(g: &Generation) -> Option<&Layout> {
    g.layout.as_ref().filter(|l| g.installation.as_deref() == Some(l.installation.as_str()))
}

fn finite(x: f64, digits: i32) -> Value {
    out::f(x.is_finite().then_some(x), digits)
}

/// The bank summary of a restricted share, carried beside the full one until publication (`narrow`).
const RESTRICTED_SUMMARY: &str = "bank_summary_restricted";

/// What a bank summary may use: the master's evidence (its marker and slave count), and the packs only a feed's
/// metadata names (no values, so the bank check does not cover them).
#[derive(Clone, Copy)]
struct SummaryView {
    master: bool,
    announced: bool,
}

/// The dashboard's bank totals (`bankTotals.ts`): from the master's fresh values or the sum of the fresh packs, which
/// packs are fresh, old or silent, what the master's values cover (its profile), whether the fresh packs are its bank
/// (by its exact roster, else the 3 % capacity heuristic) and the totals per group of the layout.
fn bank_summary(g: &Generation, now: Instant, view: SummaryView) -> Value {
    use crate::derive::bank;
    let mut list = listed(g);
    // a feed's metadata names every pack of the bank (`store.ts`), also one that sent no values yet
    let announced: Vec<u8> = match (&g.feed, view.announced) {
        (Some(f), true) => f.packs.iter().map(|p| p.address).filter(|a| !list.contains(a)).collect(),
        _ => vec![],
    };
    list.extend(&announced);
    let fresh = fresh_packs(g, now);
    let s = fresh_system(g, now);
    let live: Vec<&Telemetry> = fresh.iter().map(|(_, t)| *t).collect();
    let t = bank::bank_totals(&live, list.len(), s);
    let (mut stale, mut missing) = (vec![], vec![]);
    for a in list.iter().filter(|a| !fresh.iter().any(|(b, _)| b == *a)) {
        if g.packs.get(a).is_some_and(|p| p.telemetry.received.is_some()) {
            stale.push(*a);
        } else {
            missing.push(*a);
        }
    }
    let profile = g.master.marker.as_ref().filter(|_| view.master).and_then(|m| m.value.as_ref().ok()).map(|m| (m.slaves, m.marker));
    let source = match t.source {
        bank::Source::Master => json!({ "kind": "master" }),
        bank::Source::Sum { fresh, of } => json!({ "kind": "sum", "fresh": fresh, "of": of }),
        bank::Source::None => json!({ "kind": "none" }),
    };
    let coverage = match t.source {
        bank::Source::Master => bank::master_scope(profile, &list).map_or(Value::Null, |c| json!({ "kind": c.kind, "count": c.count, "of": c.of })),
        _ => Value::Null,
    };
    let expected = profile.and_then(|(slaves, _)| slaves).map(|n| usize::from(n) + 1);
    let comparable = match s {
        Some(s) => json!({ "covers": bank::covers_bank(&fresh, &list, s, expected), "method": if expected.is_some() { "roster" } else { "capacity_3pct" } }),
        None => json!({ "covers": null, "method": null }),
    };
    let groups: Vec<Value> = match layout_of(g).filter(|l| !l.groups.is_empty()) {
        None => vec![],
        Some(l) => {
            // `groups.ts` `arrange`: present packs, each in its first group; the rest in one more
            let mut used: Vec<u8> = vec![];
            let mut out: Vec<(String, Vec<u8>)> = vec![];
            for (i, members) in l.groups.iter().enumerate() {
                let packs: Vec<u8> = members.iter().copied().filter(|a| list.contains(a)).fold(vec![], |mut v, a| {
                    if !used.contains(&a) {
                        used.push(a);
                        v.push(a);
                    }
                    v
                });
                if !packs.is_empty() {
                    out.push((crate::sanitize::group_label(i + 1), packs));
                }
            }
            let rest: Vec<u8> = list.iter().copied().filter(|a| !used.contains(a)).collect();
            if !rest.is_empty() {
                out.push(("unassigned".into(), rest));
            }
            out.into_iter()
                .map(|(label, packs)| {
                    let live: Vec<&Telemetry> = fresh.iter().filter(|(a, _)| packs.contains(a)).map(|(_, t)| *t).collect();
                    let gt = bank::group_totals(&live);
                    json!({ "label": label, "packs": packs, "fresh": live.len(), "soc_pct": finite(gt.soc, 1), "current_a": finite(gt.current, 2),
                        "power_kw": finite(gt.power / 1000.0, 2), "spread_mv": gt.spread_mv.map(|x| out::f(Some(x), 0)) })
                })
                .collect()
        }
    };
    // every pack of the comparison answered fresh (the snapshot's `all_fresh_for_comparison`)
    let all_fresh = !list.is_empty() && stale.is_empty() && missing.is_empty();
    json!({ "source": source, "fresh": fresh.iter().map(|(a, _)| a).collect::<Vec<_>>(), "stale": stale, "missing": missing, "announced": announced, "all_fresh": all_fresh,
        "voltage_v": finite(t.voltage, 2), "current_a": finite(t.current, 2), "power_kw": finite((t.voltage * t.current).abs() / 1000.0, 2), "soc_pct": finite(t.soc, 1),
        "full_ah": finite(t.full_ah, 1), "remaining_ah": finite(t.remain_ah, 1), "state": bank::bank_state(s, t.current, !fresh.is_empty()),
        "master_coverage": coverage, "comparable": comparable, "groups": groups })
}

/// The dashboard's live pair check (`pairs.ts`): the last result of each pair of the layout whose packs still have paired
/// answers in the window (a result whose answers left it is not shown).
fn live_pairs(g: &Generation, now: Instant) -> Value {
    // every figure from the answers in the window now (the stored last result only as the hysteresis), so an answer
    // leaving the window or a pair just added shows at once
    let means = g.pair_means(now);
    let out: Vec<Value> = g
        .pair_checks(now)
        .iter()
        .filter(|c| means.contains_key(&c.plus))
        .map(|c| {
            json!({ "plus": c.plus, "minus": c.minus, "samples": means.get(&c.plus).map(|m| m.2), "total_a": out::f(Some(c.total), 2), "share_pct": out::f(Some(c.share * 100.0), 1),
                "judged": c.judged, "opposite": c.opposite, "weak": c.weak, "low_total": c.low_total,
                "equalizing": c.equalizing.map(|(pack, soc)| json!({ "pack": pack, "soc_pct": [out::f(Some(soc[0]), 1), out::f(Some(soc[1]), 1)] })),
                "gap_mv": c.gap.map(|x| out::mv_f(Some(x * 1000.0))), "gap_high": c.gap_high })
        })
        .collect();
    json!(out)
}

/// What was observed of each address's firmware on this link (D4): the OEM version, the CAN protocol by catalog code
/// and label, the EXT identity with the catalog's expectation apart; `board_checked` only while every observation shown
/// was made on the board this link's serial read bound; `covered` while the bank verdict covers the address (the
/// polling set, or the packs seen of a feed) and its board did not change without a new binding.
fn firmware(g: &Generation, now: Instant) -> Value {
    let mut refs = crate::catalog::BuildRefs::default();
    let mut out = vec![];
    for (a, m) in &g.meta {
        let fw = &m.firmware;
        if !m.any() {
            continue;
        }
        let oem = fw.oem.as_ref().and_then(|o| {
            let (major, minor) = o.value.as_ref().ok()?;
            Some(json!({ "version": crate::catalog::oem_text(*major, *minor), "age_s": o.age_s(now), "t_ms": o.at_ms, "source": o.source.as_str() }))
        });
        let can = fw.can.as_ref().and_then(|o| {
            let code = o.value.as_ref().ok()?;
            Some(match code.and_then(|c| crate::catalog::can_label(c).map(|l| (c, l))) {
                Some((c, l)) => json!({ "code": c, "label": l, "age_s": o.age_s(now) }),
                None => json!({ "code": null, "label": "unknown", "age_s": o.age_s(now) }),
            })
        });
        let ext = fw.ext.as_ref().and_then(|o| {
            let seen = o.value.as_ref().ok()?;
            let mut v = crate::catalog::ext_view(seen, &mut refs);
            v["age_s"] = json!(o.age_s(now));
            v["t_ms"] = json!(o.at_ms);
            v["source"] = json!(o.source.as_str());
            Some(v)
        });
        let tickets = [fw.oem.as_ref().map(|o| o.ticket), fw.can.as_ref().map(|o| o.ticket), fw.ext.as_ref().map(|o| o.ticket)];
        // every observation shown was made on the board this link bound, and it is still bound (a row of diagnostics
        // alone checks theirs)
        let extra = m.diag.values().flat_map(|d| std::iter::once(d.obs.ticket).chain(d.since)).chain(m.groups.as_ref().map(|o| o.ticket)).chain(m.hard_stop_seen.as_ref().map(|o| o.ticket));
        let checked = m.board.bound == Some(m.board.rev) && tickets.iter().flatten().copied().chain(extra).all(|t| m.board.checked(&t));
        let diagnostics: serde_json::Map<String, Value> = crate::diag::Section::ALL.iter().map(|s| (s.as_str().to_string(), json!(crate::diag::status(g, Some(m), *a, *s)))).collect();
        out.push(json!({ "address": a, "oem": oem, "can_protocol": can, "ext": ext, "board_checked": checked, "covered": covered(g, *a),
            "diagnostics": diagnostics, "hard_stop": hard_stop(m) }));
    }
    json!(out)
}

/// The hard stop of an address as far as this link knows it (T2.6): a build that fixes it gives it by its image flag,
/// without Group0; a configurable build only with a Group0 this link read under the same build (else `unknown`); the
/// poll's own sighting of the behaviour apart.
fn hard_stop(m: &PackMeta) -> Value {
    let observed = m.hard_stop_seen.as_ref().map(|o| o.at_ms);
    let info = match m.firmware.ext.as_ref().and_then(|o| o.value.as_ref().ok()) {
        Some(crate::catalog::ExtSeen::Proven(i)) => Some(*i),
        _ => None,
    };
    let Some(i) = info else {
        return json!({ "fixed_by_build": null, "configurable": null, "build_default": null, "choice": null, "group0_t_ms": null, "effective": "unknown", "observed_on_link_t_ms": observed });
    };
    if let Some(fixed) = i.hard_stop {
        return json!({ "fixed_by_build": true, "configurable": false, "build_default": fixed, "choice": null, "group0_t_ms": null, "effective": fixed, "observed_on_link_t_ms": observed });
    }
    let groups = m.groups.as_ref().and_then(|o| o.value.as_ref().ok().map(|g| (g, o))).filter(|(g, _)| g.build == Some(i) && !g.stale && i.hard_stop_configurable());
    let (choice, effective, t) = match groups {
        Some((gr, o)) => {
            let c = openbms_proto::access::hard_stop_choice(gr.group0, i.image_flags());
            (json!({ "enabled": c.enabled, "inherited": c.inherited }), json!(c.enabled), json!(o.at_ms))
        }
        None => (Value::Null, json!("unknown"), Value::Null),
    };
    json!({ "fixed_by_build": false, "configurable": i.hard_stop_configurable(), "build_default": i.hard_stop_default(), "choice": choice, "group0_t_ms": t,
        "effective": effective, "observed_on_link_t_ms": observed })
}

/// The master as this link read it (address 0): the profile (kind, release, gates), the marker apart with its own age and
/// source, and the CCL step's summary (never the default substituted). Null when nothing was read.
fn master(g: &Generation, now: Instant) -> Value {
    let ml = &g.master;
    let ccl = g.meta.get(&0).and_then(|m| m.diag.get(&crate::diag::Section::CclStep));
    if ml.profile.is_none() && ml.marker.is_none() && ccl.is_none() {
        return Value::Null;
    }
    let mut v = json!({ "covered": covered(g, 0), "marker_retained": false });
    if let Some(p) = ml.profile.as_ref() {
        if let Ok(x) = p.value.as_ref() {
            let release = x.info.and_then(|i| crate::catalog::listed(i.format, i.base, i.patch, &i.build_id_hex())).map(|b| b.name);
            v["kind"] = json!(x.kind);
            v["release"] = json!(release);
            v["gates"] = x.gates.map_or(Value::Null, |g| json!({ "write": g.write, "start": g.start, "power": g.power }));
            v["gates_stale"] = json!(x.gates_stale);
            v["profile_age_s"] = json!(p.age_s(now));
        }
    }
    if let Some(m) = ml.marker.as_ref() {
        match m.value.as_ref() {
            Ok(x) => {
                v["marker"] = json!(x.marker);
                v["slaves"] = json!(x.slaves);
                v["polling"] = json!(x.polling);
            }
            // a set or clear whose outcome nothing read: the marker is open, never the one from before
            Err(_) => {
                v["marker"] = Value::Null;
                v["marker_open"] = json!(true);
            }
        }
        v["marker_age_s"] = json!(m.age_s(now));
        v["marker_source"] = json!(m.source.as_str());
    }
    v["ccl"] = match ccl {
        None => json!({ "status": "not_read", "down_a": null, "age_s": null }),
        Some(d) => {
            let down = match &d.obs.value {
                Ok(crate::diag::Diag::CclStep(c)) => json!(c.down),
                _ => Value::Null,
            };
            json!({ "status": d.status(), "down_a": down, "age_s": d.obs.age_s(now) })
        }
    };
    v
}

/// The endpoint's directory: per user and private (macOS: the per-user temp folder from `confstr`).
pub fn endpoint_dir() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        let mut buf = vec![0u8; 1024];
        // SAFETY: the buffer is valid for its length; confstr writes a NUL-terminated string into it
        let n = unsafe { libc::confstr(libc::_CS_DARWIN_USER_TEMP_DIR, buf.as_mut_ptr() as *mut libc::c_char, buf.len()) };
        if n == 0 || n > buf.len() {
            return None;
        }
        buf.truncate(n - 1);
        let base = PathBuf::from(String::from_utf8(buf).ok()?);
        Some(base.join("openbms-ai"))
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        // SAFETY: geteuid has no preconditions
        let uid = unsafe { libc::geteuid() };
        Some(std::env::temp_dir().join(format!("openbms-ai-{uid}")))
    }
    #[cfg(not(unix))]
    {
        None
    }
}

pub const SOCKET: &str = "live.sock";
pub const LOCK: &str = "owner.lock";

/// The directory is this user's and private (mode 0700), and no symlink.
#[cfg(unix)]
pub fn dir_ok(dir: &std::path::Path) -> bool {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let Ok(m) = std::fs::symlink_metadata(dir) else { return false };
    // SAFETY: geteuid has no preconditions
    m.is_dir() && m.uid() == unsafe { libc::geteuid() } && m.permissions().mode() & 0o777 == 0o700
}

/// Connect to the Unix socket at `path` within `limit`: non-blocking, so a listener with a full backlog cannot hold the
/// call past its deadline.
#[cfg(unix)]
pub fn connect_within(path: &std::path::Path, limit: Duration) -> std::io::Result<std::os::unix::net::UnixStream> {
    use std::os::fd::FromRawFd;
    use std::os::unix::ffi::OsStrExt;
    let bytes = path.as_os_str().as_bytes();
    // SAFETY: a zeroed sockaddr_un is valid; the path is copied with room for its NUL
    let mut addr: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    if bytes.len() >= addr.sun_path.len() {
        return Err(std::io::Error::from(std::io::ErrorKind::InvalidInput));
    }
    addr.sun_family = libc::AF_UNIX as libc::sa_family_t;
    for (d, b) in addr.sun_path.iter_mut().zip(bytes) {
        *d = *b as libc::c_char;
    }
    // SAFETY: plain socket calls on a descriptor owned here; it is closed on every error path or handed to UnixStream
    unsafe {
        let fd = libc::socket(libc::AF_UNIX, libc::SOCK_STREAM, 0);
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        let fail = |fd| {
            let e = std::io::Error::last_os_error();
            libc::close(fd);
            Err(e)
        };
        let flags = libc::fcntl(fd, libc::F_GETFL);
        if flags < 0 || libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) < 0 {
            return fail(fd);
        }
        let len = std::mem::size_of::<libc::sockaddr_un>() as libc::socklen_t;
        if libc::connect(fd, &addr as *const libc::sockaddr_un as *const libc::sockaddr, len) < 0 {
            let e = std::io::Error::last_os_error();
            if e.raw_os_error() != Some(libc::EINPROGRESS) && e.raw_os_error() != Some(libc::EAGAIN) {
                libc::close(fd);
                return Err(e);
            }
            let mut p = libc::pollfd { fd, events: libc::POLLOUT, revents: 0 };
            let ms = limit.as_millis().min(i32::MAX as u128) as libc::c_int;
            if libc::poll(&mut p, 1, ms) != 1 {
                libc::close(fd);
                return Err(std::io::Error::from(std::io::ErrorKind::TimedOut));
            }
            let mut err: libc::c_int = 0;
            let mut l = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
            if libc::getsockopt(fd, libc::SOL_SOCKET, libc::SO_ERROR, &mut err as *mut libc::c_int as *mut libc::c_void, &mut l) < 0 || err != 0 {
                libc::close(fd);
                return Err(std::io::Error::from_raw_os_error(err));
            }
        }
        if libc::fcntl(fd, libc::F_SETFL, flags) < 0 {
            return fail(fd);
        }
        Ok(std::os::unix::net::UnixStream::from_raw_fd(fd))
    }
}

/// The peer of a connected socket runs as this user.
#[cfg(unix)]
pub fn peer_is_me(fd: std::os::fd::RawFd) -> bool {
    let (mut uid, mut gid): (libc::uid_t, libc::gid_t) = (0, 0);
    // SAFETY: fd is a connected Unix socket owned by the caller; uid and gid are valid out pointers
    let r = unsafe { libc::getpeereid(fd, &mut uid, &mut gid) };
    // SAFETY: geteuid has no preconditions
    r == 0 && uid == unsafe { libc::geteuid() }
}

/// A simultaneous client may occupy the only pending pipe while the next instance is
/// being created. Retry busy opens only, sharing the exchange's absolute deadline.
#[cfg(any(windows, test))]
fn open_pipe<T>(deadline: &crate::db::Deadline, mut open: impl FnMut() -> Res<T>) -> Res<T> {
    loop {
        deadline.check()?;
        match open() {
            Err(e) if e.code == Code::Busy => std::thread::sleep(deadline.remaining().min(Duration::from_millis(10))),
            r => return r,
        }
    }
}

/// Ask the running app for its snapshot (the consumer side of `live_state`). `dir` overrides the endpoint folder (tests).
pub fn fetch(dir: Option<PathBuf>, deadline: &crate::db::Deadline) -> Res<Value> {
    fetch_request(dir, deadline, Request::Snapshot)
}

/// Ask the running app for one request of protocol 2. An app that closes without a byte after this valid request
/// speaks another protocol (an app of protocol 1 closes on any line but its own): `restart_required`.
pub fn fetch_request(dir: Option<PathBuf>, deadline: &crate::db::Deadline, req: Request) -> Res<Value> {
    let line = format!("{}\n", req.line());
    #[cfg(unix)]
    {
        use std::io::{Read, Write};
        use std::os::fd::AsRawFd;
        let not_running = || Fail::new(Code::AppNotRunning, 100);
        let dir = dir.or_else(endpoint_dir).ok_or_else(not_running)?;
        if !dir_ok(&dir) {
            return Err(not_running());
        }
        let mut s = connect_within(&dir.join(SOCKET), deadline.remaining()).map_err(|_| not_running())?;
        if !peer_is_me(s.as_raw_fd()) {
            return Err(Fail::new(Code::AppNotRunning, 101));
        }
        // one absolute end for the whole exchange, not a timeout per read
        let left = || {
            let l = deadline.remaining();
            if l.is_zero() { Err(Fail::new(Code::Deadline, 102)) } else { Ok(l) }
        };
        s.set_write_timeout(Some(left()?)).map_err(|_| not_running())?;
        s.write_all(line.as_bytes()).map_err(|_| not_running())?;
        let mut buf = vec![];
        let mut chunk = [0u8; 8192];
        loop {
            // macOS refuses a new timeout once the peer has closed: the read then sees the end anyway
            let _ = s.set_read_timeout(Some(left()?));
            match s.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
                Err(_) => return Err(Fail::new(Code::Deadline, 102)),
            }
            if buf.len() > MAX_RESPONSE {
                return Err(Fail::new(Code::Internal, 103));
            }
        }
        answer(&buf, req)
    }
    #[cfg(windows)]
    {
        use std::io::{Read, Write};
        let _ = dir;
        let mut f = open_pipe(deadline, crate::live_win::connect)?;
        // pipe I/O has no timeouts: the exchange runs on its own thread; past the deadline its I/O is cancelled until
        // it ends, so nothing keeps the pipe after this returns
        let (tx, rx) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let r = (|| -> std::io::Result<Vec<u8>> {
                f.write_all(line.as_bytes())?;
                let mut buf = vec![];
                f.take(MAX_RESPONSE as u64 + 1).read_to_end(&mut buf)?;
                Ok(buf)
            })();
            let _ = tx.send(r);
        });
        let buf = match rx.recv_timeout(deadline.remaining()) {
            Ok(Ok(b)) => b,
            Ok(Err(_)) => return Err(Fail::new(Code::AppNotRunning, 108)),
            Err(_) => {
                crate::live_win::cancel_and_join(worker);
                return Err(Fail::new(Code::Deadline, 102));
            }
        };
        if buf.len() > MAX_RESPONSE {
            return Err(Fail::new(Code::Internal, 103));
        }
        answer(&buf, req)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (dir, deadline, line);
        Err(Fail::new(Code::AppNotRunning, 107))
    }
}

/// The endpoint's answer checked: an error word, or an answer of this protocol and app version; a visible section answer
/// must name the address and section asked for.
fn answer(buf: &[u8], req: Request) -> Res<Value> {
    if buf.is_empty() {
        return Err(Fail::new(Code::RestartRequired, 110));
    }
    let v: Value = serde_json::from_slice(buf).map_err(|_| Fail::new(Code::Internal, 104))?;
    if let Some(code) = v.get("error").and_then(Value::as_str) {
        let code = match code {
            "not_enabled" => Code::NotEnabled,
            "busy" => Code::Busy,
            _ => Code::AppNotRunning,
        };
        return Err(Fail::new(code, 105));
    }
    if v["protocol"] != json!(PROTOCOL) || v["app_version"] != json!(APP_VERSION) {
        return Err(Fail::new(Code::RestartRequired, 106));
    }
    if let Request::Pack { address, section } = req {
        if v["live"] == "ok" && (v["address"] != json!(address) || v["section"] != json!(section.as_str())) {
            return Err(Fail::new(Code::Internal, 111));
        }
    }
    Ok(v)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::policy::Scope;

    pub(crate) fn telemetry(current: f64) -> Telemetry {
        Telemetry {
            address: 1,
            cell_voltages: vec![3.30, 3.31],
            cell_temperatures: vec![20.0],
            ambient_temperature: 21.0,
            power_temperature: 22.0,
            current,
            pack_voltage: 53.2,
            remaining_capacity_ah: 100.0,
            full_capacity_ah: 200.0,
            soc: 50.0,
            rated_capacity_ah: 200.0,
            cycles: 10,
            soh: 100.0,
            port_voltage: 53.2,
            current_offset_ma: None,
            idle_current_ma: None,
            energy_charged_kwh: None,
            energy_discharged_kwh: None,
        }
    }

    fn gen_with(inst: Option<&str>, bank: Bank) -> Generation {
        Generation { token: 3, link: 7, installation: inst.map(str::to_string), label: Some(1), labelled: true, source_kind: Some("rs485"), bank, roster: vec![1, 2], ..Default::default() }
    }

    #[test]
    fn a_silent_address_waits_and_a_status_failure_leaves_alarms_unknown() {
        let now = Instant::now();
        let mut g = gen_with(Some("a"), Bank::Confirmed);
        let mut p = PackState::default();
        p.telemetry.attempt(now, Some(telemetry(5.0)));
        p.status.attempt(now, None);
        g.packs.insert(1, p);
        let s = snapshot(&g, &Policy { enabled: true, ..Policy::default() }, now);
        let packs = s["packs"].as_array().unwrap();
        assert_eq!(packs[0]["telemetry_fresh"], true);
        assert_eq!(packs[0]["alarm_coverage"], "unknown");
        assert_eq!(packs[0]["alarms"], Value::Null);
        assert_eq!(packs[1]["state"], "waiting");
        assert_eq!(s["all_fresh_for_comparison"], false, "pack 2 never answered");
        assert_eq!(s["installation_label"], "Installation 1");
    }

    /// The bank's totals over the fresh packs: partial coverage is said (fresh of listed, the silent and the old ones
    /// named), the groups follow the layout the link carries, and the master's values qualify their coverage.
    #[test]
    fn the_bank_summary_sums_the_fresh_packs_and_names_the_rest() {
        let now = Instant::now();
        let mut g = gen_with(Some("a"), Bank::Confirmed);
        g.roster = vec![0, 1, 2, 3];
        for (a, i, at) in [(0u8, -10.0, now), (1, -6.0, now), (2, 4.0, now - Duration::from_secs(120))] {
            let mut p = PackState::default();
            let mut t = telemetry(i);
            t.address = a;
            p.telemetry.attempt(at, Some(t));
            g.packs.insert(a, p);
        }
        g.layout = Some(Layout { installation: "a".into(), groups: vec![vec![9], vec![1, 2], vec![0]], pairs: vec![] });
        let s = snapshot(&g, &Policy { enabled: true, ..Policy::default() }, now);
        let b = &s["bank_summary"];
        assert_eq!(b["source"], json!({ "kind": "sum", "fresh": 2, "of": 4 }));
        assert_eq!((b["fresh"].clone(), b["stale"].clone(), b["missing"].clone()), (json!([0, 1]), json!([2]), json!([3])));
        assert_eq!((b["current_a"].clone(), b["voltage_v"].clone(), b["soc_pct"].clone()), (json!(-16.0), json!(53.2), json!(50.0)));
        assert_eq!(b["state"], "discharging");
        assert_eq!(b["master_coverage"], Value::Null);
        assert_eq!(b["comparable"], json!({ "covers": null, "method": null }));
        // stored groups by their own number; an empty group is left out, the packs of none in one more
        let groups = b["groups"].as_array().unwrap();
        assert_eq!(groups.iter().map(|g| (g["label"].clone(), g["packs"].clone(), g["fresh"].clone())).collect::<Vec<_>>(),
            vec![(json!("Group 2"), json!([1, 2]), json!(1)), (json!("Group 3"), json!([0]), json!(1)), (json!("unassigned"), json!([3]), json!(0))]);
        assert_eq!(groups[0]["current_a"], json!(-6.0));
        // the master's fresh values: its own totals, its coverage by profile, the comparison by its exact roster
        g.system.attempt(now, Some(crate::mcp::size::worst_system()));
        g.master.marker = Some(Obs::new(MarkerFacts { marker: Some("off"), slaves: Some(3), polling: None }, Ticket { link: 7, poll: None, address: 0, board_rev: 0, seq: 1 }, ObsSource::MarkerRead, now, 0));
        let s = snapshot(&g, &Policy { enabled: true, ..Policy::default() }, now);
        let b = &s["bank_summary"];
        assert_eq!(b["source"], json!({ "kind": "master" }));
        assert_eq!(b["master_coverage"], json!({ "kind": "whole", "count": 4, "of": 4 }));
        assert_eq!(b["comparable"], json!({ "covers": false, "method": "roster" }));
        // a halted master describes only itself
        g.master.marker = Some(Obs::new(MarkerFacts { marker: Some("on"), slaves: Some(3), polling: None }, Ticket { link: 7, poll: None, address: 0, board_rev: 0, seq: 2 }, ObsSource::MarkerRead, now, 0));
        assert_eq!(snapshot(&g, &Policy { enabled: true, ..Policy::default() }, now)["bank_summary"]["master_coverage"], json!({ "kind": "master", "count": 1, "of": 1 }));
        // a layout of another installation is not this link's
        g.layout = Some(Layout { installation: "b".into(), groups: vec![vec![0, 1, 2, 3]], pairs: vec![] });
        assert_eq!(snapshot(&g, &Policy { enabled: true, ..Policy::default() }, now)["bank_summary"]["groups"], json!([]));
    }

    /// Every field of a pair comes from the answers in the window now: when an answer leaves it, the figures follow
    /// without a new arrival, and a pair added to the layout gets its figures from the answers already there (review
    /// C8).
    #[test]
    fn the_pair_figures_are_the_windows_now() {
        let t0 = Instant::now();
        let mut g = gen_with(Some("a"), Bank::Confirmed);
        g.roster = vec![1, 2];
        g.layout = Some(Layout { installation: "a".into(), groups: vec![], pairs: vec![] });
        for (k, minus) in [0.0, 40.0, 40.0, 40.0].into_iter().enumerate() {
            let ms = k as i64 * 10_000;
            for (a, i) in [(1u8, -40.0), (2, -minus)] {
                let mut t = telemetry(i);
                t.address = a;
                let at = t0 + Duration::from_millis(ms as u64);
                g.packs.entry(a).or_default().telemetry.attempt(at, Some(t.clone()));
                g.pair_answer(a, &t, 1_000_000 + ms, None, at);
            }
        }
        // added after the answers: figures at once
        g.layout = Some(Layout { installation: "a".into(), groups: vec![], pairs: vec![(1, 2)] });
        let s = snapshot(&g, &Policy { enabled: true, ..Policy::default() }, t0 + Duration::from_millis(30_000));
        assert_eq!((s["pairs"][0]["samples"].clone(), s["pairs"][0]["total_a"].clone()), (json!(4), json!(-70.0)));
        // the first answers left the window: three samples, and the figures are theirs
        let s = snapshot(&g, &Policy { enabled: true, ..Policy::default() }, t0 + Duration::from_millis(61_000));
        assert_eq!((s["pairs"][0]["samples"].clone(), s["pairs"][0]["total_a"].clone(), s["pairs"][0]["share_pct"].clone()), (json!(3), json!(-80.0), json!(100.0)));
    }

    /// The hysteresis steps where the window changes, also without an arrival or a read: the weak note set when an
    /// answer left the window at 60 s is kept at 71 s (72.5 % < 75 %), whether something read at 61 s or not (review C).
    #[test]
    fn the_pair_hysteresis_steps_at_each_expiry() {
        let t0 = Instant::now();
        let mut g = gen_with(Some("a"), Bank::Confirmed);
        g.roster = vec![1, 2];
        g.layout = Some(Layout { installation: "a".into(), groups: vec![], pairs: vec![(1, 2)] });
        for (k, minus) in [40.0, 16.0, 29.0, 29.0, 29.0].into_iter().enumerate() {
            let ms = k as i64 * 10_000;
            for (a, i) in [(1u8, -40.0), (2, -minus)] {
                let mut t = telemetry(i);
                t.address = a;
                let at = t0 + Duration::from_millis(ms as u64);
                g.packs.entry(a).or_default().telemetry.attempt(at, Some(t.clone()));
                g.pair_answer(a, &t, 1_000_000 + ms, None, at);
            }
        }
        let p = Policy { enabled: true, ..Policy::default() };
        assert_eq!(snapshot(&g, &p, t0 + Duration::from_millis(40_000))["pairs"][0]["weak"], Value::Null);
        assert_eq!(snapshot(&g, &p, t0 + Duration::from_millis(61_000))["pairs"][0]["weak"], json!(2));
        let s = snapshot(&g, &p, t0 + Duration::from_millis(71_000));
        assert_eq!((s["pairs"][0]["share_pct"].clone(), s["pairs"][0]["weak"].clone()), (json!(72.5), json!(2)));
    }

    #[test]
    fn arrival_after_two_expiries() {
        let t0 = Instant::now();
        let mut g = gen_with(Some("a"), Bank::Confirmed);
        g.roster = vec![1, 2];
        g.layout = Some(Layout { installation: "a".into(), groups: vec![], pairs: vec![(1, 2)] });
        for (k, minus) in [40.0, 16.0, 29.0, 29.0, 29.0].into_iter().enumerate() {
            let ms = k as i64 * 10_000;
            for (a, i) in [(1u8, -40.0), (2, -minus)] {
                let mut t = telemetry(i);
                t.address = a;
                let at = t0 + Duration::from_millis(ms as u64);
                g.packs.entry(a).or_default().telemetry.attempt(at, Some(t.clone()));
                g.pair_answer(a, &t, 1_000_000 + ms, None, at);
            }
        }
        g.pair_answer(1, &telemetry(-40.0), 1_071_000, None, t0 + Duration::from_secs(71));
        assert_eq!(g.pairs.last[0].weak, Some(2));
    }

    /// Under a restricted share the bank summary says nothing a hidden master's marker or slave count would give away:
    /// built so by the app, and the same after narrowing a full reply at publication (review C1).
    #[test]
    fn a_hidden_master_leaves_no_trace_in_the_bank_summary() {
        let now = Instant::now();
        let restricted = Policy { enabled: true, scope: Scope::Only { installations: ["a".into()].into() }, ..Policy::default() };
        let gen = |marker: Option<&'static str>, slaves: Option<u8>| {
            let mut g = gen_with(Some("a"), Bank::Unverifiable);
            g.roster = vec![1];
            let mut p = PackState::default();
            p.telemetry.attempt(now, Some(telemetry(-3.0)));
            g.packs.insert(1, p);
            g.system.attempt(now, Some(crate::mcp::size::worst_system()));
            g.master.marker = Some(Obs::new(MarkerFacts { marker, slaves, polling: None }, Ticket { link: 7, poll: None, address: 0, board_rev: 0, seq: 1 }, ObsSource::MarkerRead, now, 0));
            g
        };
        let (on, off) = (gen(Some("on"), Some(0)), gen(Some("off"), Some(2)));
        let a = snapshot(&on, &restricted, now)["bank_summary"].clone();
        let b = snapshot(&off, &restricted, now)["bank_summary"].clone();
        assert_eq!(a["master_coverage"], Value::Null);
        assert_eq!(a, b, "the hidden marker changes nothing");
        // a full reply narrowed at publication gives the same
        let mut full = snapshot(&off, &Policy { enabled: true, ..Policy::default() }, now);
        assert_eq!(full["bank_summary"]["master_coverage"]["kind"], "whole");
        narrow(&mut full, &restricted);
        assert_eq!(full["bank_summary"], b);
        assert!(full.get("bank_summary_restricted").is_none());
        let mut unrestricted = snapshot(&off, &Policy { enabled: true, ..Policy::default() }, now);
        narrow(&mut unrestricted, &Policy { enabled: true, ..Policy::default() });
        assert!(unrestricted.get("bank_summary_restricted").is_some(), "kept for a publication under a narrower share");
        published(&mut unrestricted);
        assert!(unrestricted.get("bank_summary_restricted").is_none(), "never published");
    }

    /// A pack the feed's metadata names but which sent no values counts as missing, as on the dashboard; under a
    /// restricted share (the bank check does not cover it) it is not part of the summary (review C9).
    #[test]
    fn a_feed_pack_without_values_is_missing_from_the_bank() {
        let now = Instant::now();
        let mut g = gen_with(Some("a"), Bank::Confirmed);
        g.roster = vec![];
        g.source_kind = Some("mqtt");
        let mut p = PackState::default();
        p.telemetry.attempt(now, Some(telemetry(-3.0)));
        g.packs.insert(0, p);
        g.layout = Some(Layout { installation: "a".into(), groups: vec![vec![2]], pairs: vec![] });
        g.feed = Some(FeedLive { state: "live", packs: [0u8, 2].iter().map(|a| FeedPack { address: *a, ..Default::default() }).collect(), ..Default::default() });
        let full = snapshot(&g, &Policy { enabled: true, ..Policy::default() }, now);
        assert_eq!(full["all_fresh_for_comparison"], false, "the announced pack sent nothing (review D)");
        let b = full["bank_summary"].clone();
        assert_eq!((b["source"].clone(), b["missing"].clone(), b["announced"].clone()), (json!({ "kind": "sum", "fresh": 1, "of": 2 }), json!([2]), json!([2])));
        assert_eq!(b["groups"][0]["packs"], json!([2]));
        let restricted = Policy { enabled: true, scope: Scope::Only { installations: ["a".into()].into() }, ..Policy::default() };
        let rs = snapshot(&g, &restricted, now);
        assert_eq!(rs["all_fresh_for_comparison"], true);
        let r = rs["bank_summary"].clone();
        assert_eq!((r["source"].clone(), r["missing"].clone()), (json!({ "kind": "sum", "fresh": 1, "of": 1 }), json!([])));
        // a full reply narrowed at publication gives the same
        let mut narrowed = full.clone();
        narrow(&mut narrowed, &restricted);
        assert_eq!((narrowed["all_fresh_for_comparison"].clone(), narrowed["bank_summary"].clone()), (json!(true), r));
    }

    /// The live pair check: time-paired answers only (a delayed answer of the partner is left out), the hysteresis of the
    /// last result carried, a pair taken out of the layout gone, and a pack gone silent leaves its pair once its answers
    /// left the window.
    #[test]
    fn the_live_pairs_pair_answers_in_time_and_keep_their_hysteresis() {
        let t0 = Instant::now();
        let mut g = gen_with(Some("a"), Bank::Confirmed);
        g.roster = vec![1, 2, 3, 4];
        g.layout = Some(Layout { installation: "a".into(), groups: vec![], pairs: vec![(1, 2), (3, 4)] });
        let answer = |g: &mut Generation, a: u8, i: f64, u: f64, ms: i64| {
            let mut t = telemetry(i);
            t.address = a;
            t.port_voltage = u;
            let at = t0 + Duration::from_millis(ms as u64);
            g.packs.entry(a).or_default().telemetry.attempt(at, Some(t.clone()));
            g.pair_answer(a, &t, 1_000_000 + ms, None, at);
        };
        // pair 1/2 under load with pack 2 weak; pair 3/4 even; pack 4 answers 5 s late at first (not paired)
        for k in 0..4i64 {
            let ms = k * 5_000;
            answer(&mut g, 1, -40.0, 53.30, ms);
            answer(&mut g, 2, -25.0, 53.10, ms + 500);
            answer(&mut g, 3, -30.0, 53.20, ms + 1_000);
            answer(&mut g, 4, -30.0, 53.21, ms + if k == 0 { 6_000 } else { 1_500 });
        }
        let now = t0 + Duration::from_millis(15_000 + 1_500);
        let s = snapshot(&g, &Policy { enabled: true, ..Policy::default() }, now);
        let pairs = s["pairs"].as_array().unwrap();
        assert_eq!(pairs.len(), 2);
        assert_eq!((pairs[0]["plus"].clone(), pairs[0]["weak"].clone(), pairs[0]["judged"].clone(), pairs[0]["samples"].clone()), (json!(1), json!(2), json!(true), json!(4)));
        assert_eq!(pairs[0]["gap_mv"], json!(200));
        assert_eq!(pairs[0]["gap_high"], json!(true));
        assert_eq!(pairs[1]["samples"], json!(3), "the late answer of pack 4 paired with none");
        // hysteresis: a share of 0.72 keeps the weak note (cleared only above 0.75), a fresh pair would not get it
        for k in 4..16i64 {
            let ms = k * 5_000;
            answer(&mut g, 1, -40.0, 53.30, ms);
            answer(&mut g, 2, -28.8, 53.25, ms + 500);
            answer(&mut g, 3, -30.0, 53.20, ms + 1_000);
            answer(&mut g, 4, -30.0, 53.21, ms + 1_500);
        }
        let now = t0 + Duration::from_millis(75_000 + 1_500);
        let s = snapshot(&g, &Policy { enabled: true, ..Policy::default() }, now);
        assert_eq!(s["pairs"][0]["weak"], json!(2));
        assert_eq!(s["pairs"][0]["share_pct"], json!(72.0));
        // the layout loses pair 1/2: it is gone at once; pack 4 goes silent: its pair leaves once its answers are old
        g.layout = Some(Layout { installation: "a".into(), groups: vec![], pairs: vec![(3, 4)] });
        let s = snapshot(&g, &Policy { enabled: true, ..Policy::default() }, t0 + Duration::from_millis(80_000));
        assert_eq!(s["pairs"].as_array().unwrap().iter().map(|p| p["plus"].clone()).collect::<Vec<_>>(), vec![json!(3)]);
        for k in 16..30i64 {
            answer(&mut g, 3, -30.0, 53.20, k * 5_000 + 1_000);
        }
        let s = snapshot(&g, &Policy { enabled: true, ..Policy::default() }, t0 + Duration::from_millis(146_000));
        assert_eq!(s["pairs"], json!([]));
    }

    /// The UI's vectors: gaps of 10 s then 2 s give 7.6 s, so stale after 15.2 s.
    #[test]
    fn the_interval_is_smoothed_like_the_ui() {
        let t0 = Instant::now();
        let mut p = PackState::default();
        for (k, at) in [0u64, 10_000, 12_000].into_iter().enumerate() {
            let at = t0 + Duration::from_millis(at);
            if k > 0 {
                p.learn(at);
            }
            p.telemetry.attempt(at, Some(telemetry(0.0)));
        }
        let ms = p.interval.unwrap().as_secs_f64() * 1000.0;
        assert!((ms - 7_600.0).abs() < 1.0, "{ms}");
        assert_eq!(stale_after(p.interval), Duration::from_secs_f64(15.2));
        assert!(!p.telemetry.fresh(t0 + Duration::from_millis(12_000 + 15_600), p.interval));
    }

    /// A listener that never accepts and whose backlog is full: the connect gives up within its limit.
    #[test]
    fn concurrent_pipe_open_retries_only_busy_until_the_call_deadline() {
        let d = crate::db::Deadline::after(Duration::from_secs(2));
        let mut busy = true;
        let result = open_pipe(&d, || if std::mem::take(&mut busy) { Err(Fail::new(Code::Busy, 109)) } else { Ok(7) });
        assert_eq!(result.unwrap(), 7);
        let short = crate::db::Deadline::after(Duration::from_millis(2));
        assert_eq!(open_pipe::<()>(&short, || Err(Fail::new(Code::Busy, 109))).unwrap_err().code, Code::Deadline);
        assert_eq!(open_pipe::<()>(&d, || Err(Fail::new(Code::AppNotRunning, 100))).unwrap_err().code, Code::AppNotRunning);
    }

    #[cfg(unix)]
    #[test]
    fn a_connect_is_bounded() {
        let dir = crate::fixture::temp_dir("live-connect");
        let path = dir.join("s.sock");
        let _l = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let mut held = vec![];
        let t0 = Instant::now();
        for _ in 0..512 {
            match connect_within(&path, Duration::from_millis(100)) {
                Ok(s) => held.push(s),
                Err(_) => break,
            }
        }
        assert!(t0.elapsed() < Duration::from_secs(60));
        assert!(connect_within(&dir.join("none.sock"), Duration::from_millis(100)).is_err());
    }

    #[test]
    fn a_paused_poll_lets_freshness_expire() {
        let then = Instant::now();
        let mut g = gen_with(Some("a"), Bank::Confirmed);
        g.roster = vec![1];
        let mut p = PackState::default();
        p.telemetry.attempt(then, Some(telemetry(0.0)));
        p.interval = Some(Duration::from_secs(2));
        g.packs.insert(1, p);
        let policy = Policy { enabled: true, ..Policy::default() };
        assert_eq!(snapshot(&g, &policy, then)["packs"][0]["telemetry_fresh"], true);
        assert_eq!(snapshot(&g, &policy, then + Duration::from_secs(6))["packs"][0]["telemetry_fresh"], false, "5 s minimum, 2 × 2 s");
    }

    #[test]
    fn restricted_scope_suppresses_view_only_foreign_and_excluded_links() {
        let now = Instant::now();
        let only_a = Policy { enabled: true, scope: Scope::Only { installations: ["a".to_string()].into() }, ..Policy::default() };
        let all = Policy { enabled: true, ..Policy::default() };
        assert_eq!(snapshot(&gen_with(None, Bank::Unconfirmed), &all, now)["live"], "ok", "Nur ansehen under the full scope");
        assert_eq!(snapshot(&gen_with(None, Bank::Unconfirmed), &only_a, now)["live"], "out_of_scope");
        assert_eq!(snapshot(&gen_with(Some("b"), Bank::Confirmed), &only_a, now)["live"], "out_of_scope");
        assert_eq!(snapshot(&gen_with(Some("a"), Bank::Foreign), &only_a, now)["live"], "out_of_scope");
        assert_eq!(snapshot(&gen_with(Some("a"), Bank::Unconfirmed), &only_a, now)["live"], "out_of_scope");
        assert_eq!(snapshot(&gen_with(Some("a"), Bank::Unverifiable), &only_a, now)["live"], "ok");
        let hidden = snapshot(&gen_with(Some("b"), Bank::Confirmed), &only_a, now);
        assert!(hidden.get("packs").is_none() && hidden.get("installation").is_none());
        // nothing about the hidden link: no source, bank or generation
        assert!(hidden.get("bank").is_none() && hidden.get("source_kind").is_none() && hidden.get("generation").is_none());
        // the MCP side applies the same rule to what it received
        let shown = snapshot(&gen_with(None, Bank::Unconfirmed), &all, now);
        assert!(visible(&shown, &all) && !visible(&shown, &only_a), "view-only received under a wider policy");
        let foreign = snapshot(&gen_with(Some("a"), Bank::Foreign), &all, now);
        assert!(visible(&foreign, &all) && !visible(&foreign, &only_a));
    }

    fn status(limits: Vec<openbms_proto::status::LimitState>, switches: u8) -> Status {
        use openbms_proto::status::LimitState;
        let events = [0, 0x02, 0, 0, 0, 0, 0, 0];
        Status {
            address: 1, cell_limits: limits, cell_temperature_limits: vec![LimitState::Normal], ambient_temperature_limit: LimitState::Normal, power_temperature_limit: LimitState::AboveLimit,
            current_limit: LimitState::Normal, pack_voltage_limit: LimitState::Normal, events, switch_state: switches, balancing: 0b10, system_status: 0x02,
            alarms: openbms_proto::status::active_alarms(&events),
        }
    }

    #[test]
    fn a_stale_status_with_fresh_telemetry_shows_no_status_fields() {
        let t0 = Instant::now();
        let mut g = gen_with(Some("a"), Bank::Confirmed);
        let mut p = PackState::default();
        p.status.attempt(t0, Some(status(vec![], 0x03)));
        p.telemetry.attempt(t0 + Duration::from_secs(40), Some(telemetry(1.0)));
        g.packs.insert(1, p);
        let s = snapshot(&g, &Policy { enabled: true, ..Policy::default() }, t0 + Duration::from_secs(40));
        let pack = &s["packs"][0];
        assert_eq!((pack["telemetry_fresh"].as_bool(), pack["status_fresh"].as_bool()), (Some(true), Some(false)));
        assert_eq!(pack["status_coverage"], "unknown");
        for k in ["operating_state", "switches", "limits", "event_bytes", "balancing_cells"] {
            assert!(pack.get(k).is_none(), "{k}");
        }
        assert_eq!(pack["alarms"], Value::Null);
    }

    #[test]
    fn limits_switches_and_alarms_of_a_fresh_status() {
        use openbms_proto::status::LimitState;
        let now = Instant::now();
        let mut g = gen_with(Some("a"), Bank::Confirmed);
        let mut p = PackState::default();
        p.telemetry.attempt(now, Some(telemetry(1.0)));
        // the charge MOSFET (wire bit 1) off, discharge on; cell 2 above, cell 3 an unknown code
        p.status.attempt(now, Some(status(vec![LimitState::Normal, LimitState::AboveLimit, LimitState::Other(0x07)], 0x01)));
        g.packs.insert(1, p);
        let pack = &snapshot(&g, &Policy { enabled: true, ..Policy::default() }, now)["packs"][0];
        assert_eq!(pack["status_coverage"], "known");
        assert_eq!(pack["operating_state"], "charging");
        assert_eq!(pack["switches"], json!({ "discharge_mosfet": true, "charge_mosfet": false, "current_limiter": false, "heater": false }));
        assert_eq!(pack["limits"]["not_normal"], json!([{ "field": "cell", "index": 2, "state": "above" }, { "field": "power", "state": "above" }]));
        assert_eq!(pack["limits"]["unknown"], json!([{ "field": "cell", "index": 3, "code": 7 }]), "apart from normal and from not-normal");
        assert_eq!(pack["event_bytes"], json!([0, 2, 0, 0, 0, 0, 0, 0]));
        let keys: Vec<&str> = pack["alarms"].as_object().unwrap().values().flat_map(|l| l.as_array().unwrap().iter().map(|k| k.as_str().unwrap())).collect();
        assert_eq!(keys, vec!["alarm.ev2.b1"], "grouped by severity");
        assert_eq!(pack["balancing_cells"], json!([2]));
    }

    #[test]
    fn a_saturated_energy_counter_is_marked() {
        let now = Instant::now();
        let mut g = gen_with(Some("a"), Bank::Confirmed);
        let mut t = telemetry(0.0);
        t.energy_charged_kwh = Some(650.0);
        t.energy_discharged_kwh = Some(123.4);
        t.idle_current_ma = Some(-12);
        let mut p = PackState::default();
        p.telemetry.attempt(now, Some(t));
        g.packs.insert(1, p);
        let v = &snapshot(&g, &Policy { enabled: true, ..Policy::default() }, now)["packs"][0]["values"];
        assert_eq!((v["energy_charged_saturated"].as_bool(), v["energy_discharged_saturated"].as_bool()), (Some(true), Some(false)));
        assert_eq!(v["idle_current_ma"], -12);
        assert_eq!(v["current_a"], -0.01, "the effective current while idle");
        assert_eq!(v["reported_current_a"], 0.0, "the raw one");
        assert_eq!(v["port_voltage_v"], 53.2);
    }

    fn info(hex: &str) -> openbms_proto::ExtInfo {
        let b: Vec<u8> = (0..hex.len() / 2).map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).unwrap()).collect();
        openbms_proto::ExtInfo::parse(&b).unwrap()
    }

    /// A bank with every kind of finding: listed, unlisted, negative with numbers, negative without, and OEM only.
    #[test]
    fn the_firmware_list_of_a_mixed_bank() {
        use crate::catalog::ExtSeen;
        let now = Instant::now();
        let mut g = gen_with(Some("a"), Bank::Confirmed);
        let t = |address, board_rev| Ticket { link: 7, poll: None, address, board_rev, seq: 1 };
        let ext = |address, seen| {
            let mut m = PackMeta::default();
            m.firmware.ext = Some(Obs::new(seen, t(address, 0), ObsSource::PackProbe, now, 5));
            m
        };
        g.meta.insert(0, ext(0, ExtSeen::Proven(info("4558540510060D010608DFEC541BB319D039FE007F"))));
        // an unlisted build: its ID never leaves
        g.meta.insert(1, ext(1, ExtSeen::Proven(info("4558540510060D0106091122334455667788FE007F"))));
        g.meta.insert(2, ext(2, ExtSeen::Negative(Some(info("4558540510060D0104091122334455667788FE000F")))));
        g.meta.insert(3, ext(3, ExtSeen::Negative(None)));
        let mut m = PackMeta { board: BoardRev { rev: 1, bound: Some(1), changed: false, token: None }, ..Default::default() };
        m.firmware.oem = Some(Obs::new((16, 6), t(4, 1), ObsSource::Scan, now, 9));
        m.firmware.can = Some(Obs::new(None, t(4, 1), ObsSource::Scan, now, 9));
        g.meta.insert(4, m);
        let s = snapshot(&g, &Policy { enabled: true, ..Policy::default() }, now);
        let fw = s["firmware"].as_array().unwrap();
        assert_eq!(fw.len(), 5);
        assert_eq!((fw[0]["ext"]["release"].as_str(), fw[0]["ext"]["state"].as_str(), fw[0]["board_checked"].as_bool()), (Some("EMU1101-EXT Full 1.6.8"), Some("proven"), Some(false)));
        assert_eq!((fw[1]["ext"]["build_id"].is_null(), fw[1]["ext"]["build_ref"].as_str()), (true, Some("unlisted-1")));
        assert_eq!((fw[2]["ext"]["state"].as_str(), fw[2]["ext"]["patch_minor"].as_u64(), fw[2]["ext"]["build_ref"].as_str()), (Some("negative"), Some(4), Some("unlisted-2")));
        assert_eq!(fw[3]["ext"], json!({ "state": "negative", "age_s": 0, "t_ms": 5, "source": "pack_probe" }));
        assert_eq!(fw[4]["oem"], json!({ "version": "16.06", "age_s": 0, "t_ms": 9, "source": "scan" }));
        assert_eq!(fw[4]["can_protocol"], json!({ "code": null, "label": "unknown", "age_s": 0 }));
        assert_eq!((fw[4]["ext"].is_null(), fw[4]["board_checked"].as_bool()), (true, Some(true)));
        let text = s.to_string();
        assert!(!text.contains("1122334455667788") && !text.contains("CAN:"), "{text}");
        // metadata adds no answering pack
        assert_eq!(s["packs"].as_array().unwrap().len(), 2);
    }

    /// A hidden lower address with another unlisted build changes nothing of the restricted body: references are
    /// numbered among what is left, also when a full-scope body is narrowed before publication.
    #[test]
    fn hidden_entries_leave_no_trace_in_the_build_references() {
        use crate::catalog::ExtSeen;
        let now = Instant::now();
        let only_a = Policy { enabled: true, scope: crate::policy::Scope::Only { installations: ["a".to_string()].into() }, ..Policy::default() };
        let all = Policy { enabled: true, ..Policy::default() };
        let body = |hidden: bool| {
            let mut g = gen_with(Some("a"), Bank::Confirmed);
            g.roster = vec![1];
            let mut put = |a: u8, hex: &str| {
                let mut m = PackMeta::default();
                m.firmware.ext = Some(Obs::new(ExtSeen::Proven(info(hex)), Ticket { link: 7, poll: None, address: a, board_rev: 0, seq: 1 }, ObsSource::PackProbe, now, 5));
                g.meta.insert(a, m);
            };
            if hidden {
                put(0, "4558540510060D0106091122334455667799FE007F");
            }
            put(1, "4558540510060D0106091122334455667788FE007F");
            let mut full = snapshot(&g, &all, now);
            narrow(&mut full, &only_a);
            (snapshot(&g, &only_a, now)["firmware"].clone(), full["firmware"].clone())
        };
        let (with, with_narrowed) = body(true);
        let (without, _) = body(false);
        assert_eq!(with, without);
        assert_eq!(with_narrowed, without);
        assert_eq!(with[0]["ext"]["build_ref"], "unlisted-1");
    }

    #[test]
    fn a_feed_keeps_the_source_clock_apart_from_the_age() {
        let now = Instant::now();
        let mut g = gen_with(Some("a"), Bank::Unverifiable);
        g.source_kind = Some("mqtt");
        let mut p = PackState::default();
        p.telemetry.attempt(now, Some(telemetry(1.0)));
        // the source's clock is an hour behind: the age stays the local receipt's
        p.source_time = Some(chrono::Utc::now().timestamp_millis() - 3_600_000);
        g.packs.insert(1, p);
        let s = snapshot(&g, &Policy { enabled: true, ..Policy::default() }, now);
        assert_eq!(s["packs"][0]["telemetry_age_s"], 0);
        assert!(s["packs"][0]["source_time"].is_string());
    }

    /// A row of diagnostics alone is board-checked only with a current binding and every observation made on it (C12).
    #[test]
    fn a_diagnostic_only_row_needs_the_binding() {
        use crate::diag::{Diag, DiagObs, Section};
        let now = Instant::now();
        let all = Policy { enabled: true, ..Policy::default() };
        let mut g = gen_with(Some("a"), Bank::Confirmed);
        let clock = |rev| {
            let t = Ticket { link: 7, poll: None, address: 1, board_rev: rev, seq: 1 };
            let d = Diag::Clock(crate::diag::Clock { time: openbms_proto::BmsTime { year: 2030, month: 1, day: 1, hour: 1, minute: 1, second: 1 } });
            DiagObs { obs: Obs::new(d, t, ObsSource::Read, now, 1), build: None, reason: None, stale: vec![], since: None }
        };
        let mut m = PackMeta::default();
        m.diag.insert(Section::Clock, clock(0));
        g.meta.insert(1, m.clone());
        assert_eq!(snapshot(&g, &all, now)["firmware"][0]["board_checked"], false, "unbound");
        // the serial read binds the board at revision 1: the read from before it is still not checked
        m.board = BoardRev { rev: 1, bound: Some(1), changed: false, token: Some(3) };
        g.meta.insert(1, m.clone());
        assert_eq!(snapshot(&g, &all, now)["firmware"][0]["board_checked"], false);
        m.diag.insert(Section::Clock, clock(1));
        g.meta.insert(1, m);
        assert_eq!(snapshot(&g, &all, now)["firmware"][0]["board_checked"], true);
    }

    #[test]
    fn the_request_grammar_is_strict() {
        use crate::diag::Section;
        let ok = |l: &str| Request::classify(l.as_bytes());
        assert_eq!(ok(LEGACY_REQUEST), Line::Legacy);
        assert_eq!(ok(&Request::Snapshot.line()), Line::Request(Request::Snapshot));
        let pack = Request::Pack { address: 15, section: Section::Clock };
        assert_eq!(ok(&pack.line()), Line::Request(pack));
        for bad in [
            "{\"v\":1,\"get\":\"snapshot\"} ",
            "{ \"v\":1,\"get\":\"snapshot\"}",
            "{\"v\":3,\"get\":\"snapshot\"}",
            "{\"v\":2,\"get\":\"snapshot\",\"address\":1}",
            "{\"v\":2,\"get\":\"snapshot\",\"extra\":1}",
            "{\"v\":2,\"get\":\"pack\",\"address\":16,\"section\":\"clock\"}",
            "{\"v\":2,\"get\":\"pack\",\"address\":1}",
            "{\"v\":2,\"get\":\"pack\",\"address\":1,\"section\":\"Clock\"}",
            "{\"v\":2,\"get\":\"pack\",\"address\":-1,\"section\":\"clock\"}",
            "{\"v\":2,\"get\":\"pack\",\"address\":1.5,\"section\":\"clock\"}",
            "{\"v\":2,\"v\":2,\"get\":\"snapshot\"}",
            "{\"v\":2,\"get\":\"events\"}",
            "{\"v\":2,\"get\":\"snapshot\"}x",
            "",
            // a positional array and explicit nulls are no request
            "[2,\"pack\",1,\"clock\"]",
            "[2,\"snapshot\"]",
            "{\"v\":2,\"get\":\"snapshot\",\"address\":null}",
            "{\"v\":2,\"get\":\"snapshot\",\"section\":null}",
            "{\"v\":2,\"get\":\"pack\",\"address\":1,\"section\":\"clock\",\"extra\":null}",
            "null",
        ] {
            assert_eq!(ok(bad), Line::Invalid, "{bad}");
        }
        let long = format!("{{\"v\":2,\"get\":\"snapshot\"{}}}", " ".repeat(MAX_REQUEST));
        assert_eq!(ok(&long), Line::Invalid);
    }

    /// The decoder of protocol 1 as shipped (`answer` before protocol 2): an app answering the legacy line with its
    /// version alone is a restart, never "app not running".
    #[test]
    fn the_shipped_decoder_reads_the_legacy_answer_as_restart_required() {
        let v1 = |buf: &[u8]| -> Res<Value> {
            let v: Value = serde_json::from_slice(buf).map_err(|_| Fail::new(Code::Internal, 104))?;
            if let Some(code) = v.get("error").and_then(Value::as_str) {
                return Err(Fail::new(if code == "busy" { Code::Busy } else if code == "not_enabled" { Code::NotEnabled } else { Code::AppNotRunning }, 105));
            }
            if v["protocol"] != json!(1) {
                return Err(Fail::new(Code::RestartRequired, 106));
            }
            Ok(v)
        };
        assert_eq!(v1(legacy_answer().as_bytes()).unwrap_err().code, Code::RestartRequired);
        let v: Value = serde_json::from_str(&legacy_answer()).unwrap();
        assert_eq!(v.as_object().unwrap().len(), 2, "no data: {v}");
    }

    /// A section answer must name what was asked; a hidden one passes as it is; an empty reply is another protocol.
    #[test]
    fn the_reader_checks_the_section_answer() {
        use crate::diag::Section;
        let req = Request::Pack { address: 3, section: Section::Memory };
        let g = gen_with(Some("a"), Bank::Confirmed);
        let all = Policy { enabled: true, ..Policy::default() };
        let good = section(&g, &all, Instant::now(), 3, Section::Memory).to_string();
        assert_eq!(answer(good.as_bytes(), req).unwrap()["status"], "not_read");
        let other = section(&g, &all, Instant::now(), 4, Section::Memory).to_string();
        assert_eq!(answer(other.as_bytes(), req).unwrap_err().code, Code::Internal);
        let wrong = section(&g, &all, Instant::now(), 3, Section::Clock).to_string();
        assert_eq!(answer(wrong.as_bytes(), req).unwrap_err().code, Code::Internal);
        assert_eq!(answer(hidden().to_string().as_bytes(), req).unwrap()["live"], "out_of_scope");
        assert_eq!(answer(b"", req).unwrap_err().code, Code::RestartRequired);
    }

    /// An app of protocol 1 closes the connection on the new line without a byte: the new client says restart_required.
    #[cfg(unix)]
    #[test]
    fn a_new_client_against_an_old_app_says_restart_required() {
        use std::io::Read;
        use std::os::unix::fs::PermissionsExt;
        let dir = crate::fixture::temp_dir("live-old-app");
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        let l = std::os::unix::net::UnixListener::bind(dir.join(SOCKET)).unwrap();
        let t = std::thread::spawn(move || {
            for _ in 0..2 {
                let (mut c, _) = l.accept().unwrap();
                let mut line = vec![0u8; 256];
                let n = c.read(&mut line).unwrap();
                // the old handler: only its own line gets an answer
                assert_ne!(&line[..n], format!("{LEGACY_REQUEST}\n").as_bytes());
                drop(c);
            }
        });
        let d = crate::db::Deadline::after(Duration::from_secs(2));
        assert_eq!(fetch(Some(dir.clone()), &d).unwrap_err().code, Code::RestartRequired);
        let req = Request::Pack { address: 0, section: crate::diag::Section::CclStep };
        assert_eq!(fetch_request(Some(dir), &d, req).unwrap_err().code, Code::RestartRequired);
        t.join().unwrap();
    }

    /// The scope comes before any lookup: a hidden link answers the same body whatever address or section was asked,
    /// and an address a restricted scope does not cover answers like one never read.
    #[test]
    fn a_hidden_or_uncovered_section_gives_nothing_away() {
        use crate::diag::{Diag, DiagObs, Section};
        let now = Instant::now();
        let only_a = Policy { enabled: true, scope: Scope::Only { installations: ["a".to_string()].into() }, ..Policy::default() };
        let all = Policy { enabled: true, ..Policy::default() };
        let mut g = gen_with(Some("b"), Bank::Confirmed);
        let mut m = PackMeta::default();
        let t = Ticket { link: 7, poll: None, address: 9, board_rev: 0, seq: 1 };
        let clock = Diag::Clock(crate::diag::Clock { time: openbms_proto::BmsTime { year: 2030, month: 1, day: 2, hour: 3, minute: 4, second: 5 } });
        m.diag.insert(Section::Clock, DiagObs { obs: Obs::new(clock, t, ObsSource::Read, now, 1), build: None, reason: None, stale: vec![], since: None });
        g.meta.insert(9, m);
        for a in [0, 9] {
            for s in Section::ALL {
                assert_eq!(section(&g, &only_a, now, a, s), hidden());
            }
        }
        // installation a, but address 9 is outside the polling set
        g.installation = Some("a".into());
        let restricted = section(&g, &only_a, now, 9, Section::Clock);
        let never = section(&gen_with(Some("a"), Bank::Confirmed), &only_a, now, 9, Section::Clock);
        assert_eq!(restricted, never);
        assert_eq!(restricted["status"], "not_read");
        let full = section(&g, &all, now, 9, Section::Clock);
        assert_eq!(full["status"], "ok");
        // a full-scope answer narrowed before publication
        let mut narrowed = full.clone();
        narrow(&mut narrowed, &only_a);
        assert_eq!(narrowed, never);
        // the CCL step at an uncovered slave address: the app's restricted answer and a full one narrowed later agree
        let slave = section(&g, &only_a, now, 9, Section::CclStep);
        let mut later = section(&g, &all, now, 9, Section::CclStep);
        assert_eq!(later["reason"], "master_only");
        narrow(&mut later, &only_a);
        assert_eq!(slave, later);
        assert_eq!(slave["status"], "not_read");
        // every section of a link that read nothing: not_read (the CCL step at a slave: unsupported)
        for s in Section::ALL {
            let v = section(&gen_with(Some("a"), Bank::Confirmed), &all, now, 1, s);
            assert_eq!((v["status"].as_str(), v["address"].as_u64(), v["section"].as_str()), (Some(if s == Section::CclStep { "unsupported" } else { "not_read" }), Some(1), Some(s.as_str())));
            for k in ["app_version", "protocol", "live", "generation", "installation", "installation_label", "bank"] {
                assert!(v.get(k).is_some(), "{k}");
            }
        }
    }
}

