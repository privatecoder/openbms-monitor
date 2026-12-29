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

pub const PROTOCOL: u32 = 1;
pub const REQUEST: &str = "{\"v\":1,\"get\":\"snapshot\"}";
pub const MAX_REQUEST: usize = 1024;
pub const MAX_RESPONSE: usize = 256 * 1024;
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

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
}

impl Default for Generation {
    fn default() -> Self {
        Generation { token: 0, link: 0, installation: None, label: None, labelled: false, poll: 0, rev: 0, source_kind: None, bank: Bank::Unconfirmed, roster: vec![], packs: BTreeMap::new(), system: Part::default() }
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
    })
}

fn system_values(s: &SystemValues) -> Value {
    json!({ "current_a": f(s.current, 2), "soc_pct": s.soc, "voltage_v": f(s.voltage, 3), "ccl_a": f(s.charge_current_limit, 2), "dcl_a": f(s.discharge_current_limit, 2),
        "cvl_v": f(s.charge_voltage_limit, 3), "dvl_v": f(s.discharge_voltage_limit, 3), "charge_allowed": s.charge_allowed, "discharge_allowed": s.discharge_allowed,
        "cell_max_v": f(s.highest_cell_voltage, 3), "cell_min_v": f(s.lowest_cell_voltage, 3), "temp_max_c": f(s.highest_cell_temperature, 1), "temp_min_c": f(s.lowest_cell_temperature, 1) })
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

pub fn snapshot(g: &Generation, policy: &Policy, now: Instant) -> Value {
    if !allowed(g.installation.as_deref(), g.bank.as_str(), policy) {
        return hidden();
    }
    let mut head = json!({ "app_version": APP_VERSION, "protocol": PROTOCOL, "generation": g.token, "source_kind": g.source_kind.map(crate::sanitize::source_kind),
        "bank": g.bank.as_str(), "time_zone": out::time_zone() });
    head["live"] = json!("ok");
    head["installation"] = json!(g.installation);
    head["installation_label"] = json!(g.installation.as_ref().and(g.label).map(crate::sanitize::installation_label));
    head["connected"] = json!(!g.roster.is_empty() || !g.packs.is_empty() || g.system.attempted.is_some());
    head["roster"] = json!(g.roster);
    let mut packs = vec![];
    // without a roster (a feed), every pack seen counts
    let mut all_fresh = !g.roster.is_empty() || !g.packs.is_empty();
    for a in g.roster.iter().chain(g.packs.keys().filter(|k| !g.roster.contains(k))) {
        let p = g.packs.get(a).cloned().unwrap_or_default();
        let (tf, sf) = (p.telemetry.fresh(now, p.interval), p.status.fresh(now, p.interval));
        if (g.roster.is_empty() || g.roster.contains(a)) && !tf {
            all_fresh = false;
        }
        let answered = p.telemetry.received.is_some();
        let mut v = json!({ "address": a, "state": if answered { "answered" } else { "waiting" }, "answered_once": answered,
            "telemetry_fresh": tf, "telemetry_age_s": p.telemetry.age_s(now), "status_fresh": sf, "status_age_s": p.status.age_s(now),
            "interval_s": p.interval.map(|i| out::f(Some(i.as_secs_f64()), 1)), "values": p.telemetry.value.as_ref().map(telemetry_values),
            "protection_state_known": sf });
        if sf {
            let alarms: Vec<&str> = p.status.value.as_ref().map(|s| s.alarms.iter().map(|x| crate::catalog::alarm_key(&x.id)).collect()).unwrap_or_default();
            v["alarms"] = json!(alarms);
            v["alarm_coverage"] = json!("known");
            v["balancing_cells"] = out::cells_of(p.status.value.as_ref().map(|s| s.balancing as i64));
        } else {
            v["alarms"] = Value::Null;
            v["alarm_coverage"] = json!("unknown");
        }
        if g.source_kind == Some("mqtt") {
            v["source_time"] = out::t_opt(p.source_time);
            v["source_time_note"] = json!("the source's clock; ages are local receipt times");
        }
        packs.push(v);
    }
    head["packs"] = json!(packs);
    head["all_fresh_for_comparison"] = json!(all_fresh);
    head["system"] = match &g.system.value {
        Some(s) => {
            let fresh = g.system.ok && g.system.received.is_some_and(|r| now.saturating_duration_since(r) <= STALE_FALLBACK);
            json!({ "fresh": fresh, "age_s": g.system.age_s(now), "values": system_values(s) })
        }
        None => Value::Null,
    };
    head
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
        s.write_all(format!("{REQUEST}\n").as_bytes()).map_err(|_| not_running())?;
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
        answer(&buf)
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
                f.write_all(format!("{REQUEST}\n").as_bytes())?;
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
        answer(&buf)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (dir, deadline);
        Err(Fail::new(Code::AppNotRunning, 107))
    }
}

/// The endpoint's answer checked: an error word, or a snapshot of this protocol and app version.
fn answer(buf: &[u8]) -> Res<Value> {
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
    Ok(v)
}

#[cfg(test)]
mod tests {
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
}
