//! „EXT — Vollerkennung“: the live SOC snapshot (64/09, capability bit 5: Light 1.5.7, Full 1.6.8) and the per-pack full
//! detection setting (64/0A/0B, capability bit 6: Full 1.6.8; `openbms_proto::{soc_snapshot, full_detect}`). Every pack
//! is read and written at its own address, for itself: the master's setting does not reach its slaves, nothing is
//! replicated, and nothing here belongs to the 87 OEM parameters, a parameter file, a multi-pack write or a restore.
//!
//! Reads ask the pack's own fresh 64/03 first (supported and the capability bit; a version alone never counts), then
//! the answer. The write is an explicit user action, modelled on the CCL step (`ccl.rs`) with the pack's address: the
//! String 2 its value was read with must still be the installation's current board there and answer now, its fresh
//! 64/03 must show bit 6 and the same build ID; over the CAN socket the strict identity (`uart1_id::identity`) and a
//! fresh binary 0x47 with Group0 bit 0 at 1 (the firmware checks it before the setting, so also for OEM), over RS485-1/2
//! the right-bank check (`bank::check_target`). Monitor and Active are checked against the limits of that fresh 0x47
//! (`full_detect::check`, the firmware's own rules); OEM bypasses them. Then 64/0B goes out once and a separate 64/0A
//! reads it back. A refusal (RTN 04/05/08) is named; silence or any other answer leaves the outcome open and is never
//! repeated. Nothing here runs on connect, reconnect, a pack change, a view load (a read only) or a role change.

use crate::ai_live::{Diag, Section};
use crate::bms_memory::{on_bus, uart1_error, uart1_refusal};
use openbms_read::diag::reason;
use crate::control::PackAction;
use crate::uart1_id::{identity, Conn, Dev, Expected, Facts, IdSpy, Session};
use crate::{with_link, AppState, Link};
use openbms_proto::access::{self, Action, Channel, Reason, State};
use openbms_proto::full_detect::{self, Limits, Mode, Policy, Setting, Violation};
use openbms_proto::maint::{CAP_FULL_DETECT, CAP_SOC_SNAPSHOT};
use openbms_proto::{uart1, ExtInfo, Parameters, SocSnapshot};
use openbms_transport::{Bus, Connection, SwitchFailure};
use serde::{Deserialize, Serialize};

/// The ASCII exchanges of one pack on one channel; the connection, or a script in tests.
pub(crate) trait FdIo {
    fn channel(&self) -> Channel;
    fn ext_info(&mut self, address: u8) -> openbms_transport::Result<ExtInfo>;
    fn snapshot(&mut self, address: u8, policy: bool) -> openbms_transport::Result<SocSnapshot>;
    fn policy_read(&mut self, address: u8) -> openbms_transport::Result<Policy>;
    fn policy_set(&mut self, address: u8, s: &Setting) -> Result<Policy, SwitchFailure>;
    /// The board observation and the strictly checkable serial from one String 2 read.
    fn board_seen(&mut self, address: u8) -> (crate::bank::String2Read, Option<String>);
    /// a fresh 0x47 of the pack (binary on the CAN socket, ASCII on RS485-1/2)
    fn limits_read(&mut self, address: u8) -> openbms_transport::Result<Parameters>;
}

impl FdIo for Conn<'_> {
    fn channel(&self) -> Channel {
        Channel::Uart1
    }
    fn ext_info(&mut self, address: u8) -> openbms_transport::Result<ExtInfo> {
        self.c.maint_info(address)
    }
    fn snapshot(&mut self, address: u8, policy: bool) -> openbms_transport::Result<SocSnapshot> {
        self.c.soc_snapshot(address, policy)
    }
    fn policy_read(&mut self, address: u8) -> openbms_transport::Result<Policy> {
        self.c.full_detect(address)
    }
    fn policy_set(&mut self, address: u8, s: &Setting) -> Result<Policy, SwitchFailure> {
        self.c.set_full_detect(address, s)
    }
    fn board_seen(&mut self, address: u8) -> (crate::bank::String2Read, Option<String>) {
        let seen = crate::bank::String2Read::of_uart1(&self.serial(address, uart1::CMD_STRING2));
        let serial = seen.real();
        (seen, serial)
    }
    fn limits_read(&mut self, address: u8) -> openbms_transport::Result<Parameters> {
        self.params(address)
    }
}

impl<D: FdIo> FdIo for IdSpy<'_, D> {
    fn channel(&self) -> Channel {
        self.dev.channel()
    }
    fn ext_info(&mut self, address: u8) -> openbms_transport::Result<ExtInfo> {
        let r = self.dev.ext_info(address);
        if let Ok(i) = &r {
            self.info = Some(*i);
        }
        r
    }
    fn snapshot(&mut self, address: u8, policy: bool) -> openbms_transport::Result<SocSnapshot> {
        self.dev.snapshot(address, policy)
    }
    fn policy_read(&mut self, address: u8) -> openbms_transport::Result<Policy> {
        self.dev.policy_read(address)
    }
    fn policy_set(&mut self, address: u8, s: &Setting) -> Result<Policy, SwitchFailure> {
        self.dev.policy_set(address, s)
    }
    fn board_seen(&mut self, address: u8) -> (crate::bank::String2Read, Option<String>) {
        self.dev.board_seen(address)
    }
    fn limits_read(&mut self, address: u8) -> openbms_transport::Result<Parameters> {
        self.dev.limits_read(address)
    }
}

/// The RS485-1/2 side: the same ASCII frames at the pack's own address.
pub(crate) struct Ascii<'c> {
    pub c: &'c mut Connection,
}

impl FdIo for Ascii<'_> {
    fn channel(&self) -> Channel {
        Channel::Uart0
    }
    fn ext_info(&mut self, address: u8) -> openbms_transport::Result<ExtInfo> {
        self.c.maint_info(address)
    }
    fn snapshot(&mut self, address: u8, policy: bool) -> openbms_transport::Result<SocSnapshot> {
        self.c.soc_snapshot(address, policy)
    }
    fn policy_read(&mut self, address: u8) -> openbms_transport::Result<Policy> {
        self.c.full_detect(address)
    }
    fn policy_set(&mut self, address: u8, s: &Setting) -> Result<Policy, SwitchFailure> {
        self.c.set_full_detect(address, s)
    }
    fn board_seen(&mut self, address: u8) -> (crate::bank::String2Read, Option<String>) {
        crate::bank::String2Read::ascii_check(self.c.bms_serial_canonical(address))
    }
    fn limits_read(&mut self, address: u8) -> openbms_transport::Result<Parameters> {
        self.c.parameters(address)
    }
}

/// The identity a value was read under: a write checks the same build again.
#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct PackIdentity {
    pub version: String,
    pub build_id: String,
    pub read_caps: u16,
    pub flags: u8,
    /// the identity itself, for the live cache's section (`ai_live`): the build a value was read under
    #[serde(skip)]
    pub info: ExtInfo,
}

impl PackIdentity {
    fn of(i: &ExtInfo) -> Self {
        Self { version: i.version(), build_id: i.build_id_hex(), read_caps: i.read_caps, flags: i.image_flags(), info: *i }
    }
}

/// A live snapshot of one pack, with what it was read under (link generation, address, time) and, on an explicit
/// refresh, the pack's setting and the limits its fresh 0x47 gave (P65 for the target pack voltage).
#[derive(Serialize, Debug, PartialEq)]
pub struct SnapshotRead {
    pub address: u8,
    pub gen: u64,
    pub at_ms: i64,
    pub identity: PackIdentity,
    pub snapshot: SocSnapshot,
    pub policy: Option<Policy>,
    pub limits: Option<Limits>,
    /// when the setting and limits were read (None: not asked this time)
    pub detail_at_ms: Option<i64>,
}

/// A confirmed read of one pack's setting, with its String 2 and the fresh limits and Group0 of the same session (None:
/// not readable then; the UI shows the check as open).
#[derive(Serialize, Debug, PartialEq)]
pub struct FdRead {
    pub address: u8,
    pub gen: u64,
    pub channel: Channel,
    pub identity: PackIdentity,
    pub policy: Policy,
    pub serial: Option<String>,
    pub limits: Option<Limits>,
    pub group0: Option<u8>,
    /// the firmware's conditions the stored setting fails under these limits (empty: none, or not known)
    pub violations: Vec<Violation>,
}

/// A saved setting: the separate read-back after the acknowledged set.
#[derive(Serialize, Debug, PartialEq)]
pub struct FdSaved {
    pub address: u8,
    pub gen: u64,
    pub policy: Policy,
    pub serial: String,
}

/// The setting as the UI sent it: OEM with threshold and spread 0 (or null/absent), Monitor/Active integers only.
#[derive(Deserialize, Debug)]
pub struct SettingIn {
    pub mode: serde_json::Value,
    #[serde(default)]
    pub threshold_mv: serde_json::Value,
    #[serde(default)]
    pub spread_mv: serde_json::Value,
}

/// The value as the UI sent it, nothing rounded: a fraction, a Boolean, a text or out of range is refused before
/// anything else happens.
pub(crate) fn setting_of(v: &SettingIn) -> Result<Setting, String> {
    let bad = || uart1_refusal("fd-bad-value");
    let mode: Mode = serde_json::from_value(v.mode.clone()).map_err(|_| bad())?;
    let int = |x: &serde_json::Value, oem: bool| -> Result<u64, String> {
        match x {
            serde_json::Value::Null if oem => Ok(0),
            x => x.as_u64().ok_or_else(bad),
        }
    };
    let oem = mode == Mode::Oem;
    let mv = u16::try_from(int(&v.threshold_mv, oem)?).map_err(|_| bad())?;
    let spread = u8::try_from(int(&v.spread_mv, oem)?).map_err(|_| bad())?;
    Setting::new(mode, mv, spread).map_err(|_| bad())
}

/// An error JSON of the setting (`uart1.fd-*` in the UI), with what a read after the attempt found (`now`) and the
/// conditions that failed.
pub(crate) fn refusal(error: &str, now: Option<&Policy>, violations: &[Violation]) -> String {
    serde_json::json!({ "kind": "uart1", "error": error, "now": now, "violations": violations }).to_string()
}

fn silent(channel: Channel) -> String {
    uart1_refusal(if channel == Channel::Uart0 { "fd-silent" } else { "fd-no-answer" })
}

/// A read that did not give a value: silence, a malformed answer, a refusal; never a stand-in.
/// After a valid identity the pack did answer on this bus: a missing answer now is no sign of a polling master.
fn read_error(_channel: Channel, e: openbms_transport::Error) -> String {
    use openbms_transport::Error as E;
    match e {
        E::Timeout(_) | E::Incomplete => uart1_refusal("fd-no-answer"),
        E::Proto(openbms_proto::Error::Rtn(code)) => serde_json::json!({ "kind": "uart1", "error": "fd-read-refused", "code": code }).to_string(),
        E::Proto(_) => uart1_refusal("fd-malformed"),
        e => crate::error_text(e),
    }
}

/// The pack's own fresh 64/03 announces `bit`: a supported build with that capability.
fn announces(dev: &mut impl FdIo, address: u8, bit: u8) -> Result<ExtInfo, String> {
    match dev.ext_info(address) {
        Ok(i) if i.supported() && i.cap(bit) => Ok(i),
        // a valid identity without the bit, or one the app does not support
        Ok(_) => Err(uart1_refusal("fd-no-cap")),
        // a refusal of 64/03 (the original answers RTN 04): no EXT identity to go by
        Err(openbms_transport::Error::Proto(openbms_proto::Error::Rtn(code))) => Err(serde_json::json!({ "kind": "uart1", "error": "fd-id-refused", "code": code }).to_string()),
        // an answer that is no identity the app decodes (another format, a mask it does not know)
        Err(openbms_transport::Error::Proto(_)) => Err(uart1_refusal("fd-id-unknown")),
        // no answer at all: on RS485-1/2 a polling master is one possible cause
        Err(openbms_transport::Error::Timeout(_) | openbms_transport::Error::Incomplete) => Err(silent(dev.channel())),
        Err(e) => Err(crate::error_text(e)),
    }
}

/// A fresh 0x47 of exactly this pack: a block of another address says nothing about it.
fn fresh_params(dev: &mut impl FdIo, address: u8) -> Result<Parameters, String> {
    let p = dev.limits_read(address).map_err(uart1_error)?;
    if p.address != address {
        return Err(format!("the pack at address {address} answered with address {}", p.address));
    }
    Ok(p)
}

/// The snapshot's session: fresh 64/03 (bit 5), 64/09; with `detail` (on open and on an explicit refresh) and bit 6 also
/// 64/0A and a fresh 0x47 for the limits (failures there leave them out, the snapshot stays).
/// What one snapshot session gave: the identity, the 09 answer with the time it arrived, and with `detail` the setting
/// and limits with the time their reads ended (`detail_at_ms`; None without `detail`).
pub(crate) struct SnapshotSession {
    pub identity: PackIdentity,
    pub snapshot: SocSnapshot,
    pub at_ms: i64,
    /// the same arrival on the monotonic clock (the live cache's age)
    pub at: std::time::Instant,
    pub policy: Option<Policy>,
    pub limits: Option<Limits>,
    pub detail_at_ms: Option<i64>,
}

pub(crate) fn snapshot_session(dev: &mut impl FdIo, address: u8, detail: bool) -> Result<SnapshotSession, String> {
    let info = announces(dev, address, CAP_SOC_SNAPSHOT)?;
    let policy_bit = info.cap(CAP_FULL_DETECT);
    let snapshot = dev.snapshot(address, policy_bit).map_err(|e| read_error(dev.channel(), e))?;
    // the sample's time is its own arrival, not after the optional reads below
    let (at_ms, at) = (now_ms(), std::time::Instant::now());
    let (policy, limits, detail_at_ms) = if detail {
        // a pack without bit 6 has no setting: never one of another pack or build
        let policy = if policy_bit { dev.policy_read(address).ok() } else { None };
        let limits = fresh_params(dev, address).ok().and_then(|p| Limits::of(&p));
        (policy, limits, Some(now_ms()))
    } else {
        (None, None, None)
    };
    Ok(SnapshotSession { identity: PackIdentity::of(&info), snapshot, at_ms, at, policy, limits, detail_at_ms })
}

/// The read's session: fresh 64/03 (bit 6), the pack's String 2, 64/0A, a fresh 0x47 (limits and Group0).
#[cfg(test)]
pub(crate) fn read_session(dev: &mut impl FdIo, address: u8, gen: u64) -> Result<FdRead, String> {
    read_session_seen(dev, address, gen, &mut Default::default())
}

/// `read_session`, and what String 2 showed of the board in `seen`, also when the session is refused after it.
pub(crate) fn read_session_seen(dev: &mut impl FdIo, address: u8, gen: u64, seen: &mut crate::bank::String2Read) -> Result<FdRead, String> {
    let info = announces(dev, address, CAP_FULL_DETECT)?;
    let (observed, serial) = dev.board_seen(address);
    *seen = observed;
    let policy = dev.policy_read(address).map_err(|e| read_error(dev.channel(), e))?;
    let fresh = fresh_params(dev, address).ok();
    let limits = fresh.as_ref().and_then(Limits::of);
    let group0 = fresh.as_ref().map(|p| p.function_switches[0]);
    let violations = limits.map(|l| full_detect::check(&policy.setting, &l)).unwrap_or_default();
    Ok(FdRead { address, gen, channel: dev.channel(), identity: PackIdentity::of(&info), policy, serial, limits, group0, violations })
}

/// The access facts of the pack from its fresh identity and switches.
fn facts_of(info: &ExtInfo, group0: Option<u8>, address: u8) -> access::Facts {
    access::Facts {
        patch: access::Patch::Version(info.patch), flags: Some(info.image_flags()), caps: Some(info.read_caps), group0, group7: None, address,
        installation: true, marker: None, base: None, slaves: None,
    }
}

/// Why the catalog does not let the write go over `channel` for `fw` (like `ccl::not_ready`): the capability
/// (`fd-no-cap`), Group0 bit 0 known off on the CAN socket (`write-locked`), another condition (`not-ready`); None: ready
/// or only the bit not read yet (the session reads it fresh).
pub(crate) fn not_ready(channel: Channel, fw: &access::Facts) -> Option<String> {
    let Some(route) = access::routes(Action::WriteFullDetect).find(|r| r.channel == channel && r.implemented) else {
        return Some(uart1_refusal("not-ready"));
    };
    let d = access::decide(route, fw);
    if d.state == State::Ready {
        return None;
    }
    if d.reasons.iter().any(|r| matches!(r, Reason::Firmware { .. })) {
        return Some(uart1_refusal("fd-no-cap"));
    }
    if d.reasons.iter().any(|r| matches!(r, Reason::Bit { group: 0, bit: access::G0_WRITE, known: Some(_), .. })) {
        return Some(uart1_refusal("write-locked"));
    }
    if d.state == State::Unknown && d.reasons.iter().all(|r| matches!(r, Reason::Bit { known: None, .. })) {
        return None;
    }
    Some(uart1_refusal("not-ready"))
}

/// The pack still runs the build the value was read under.
fn same_build(info: &ExtInfo, build_id: &str) -> Result<(), String> {
    if info.build_id_hex() == build_id { Ok(()) } else { Err(uart1_refusal("fd-build-changed")) }
}

/// Monitor and Active against the limits of the fresh 0x47; OEM bypasses them (the firmware does too).
fn check_limits(s: &Setting, fresh: Option<&Parameters>) -> Result<(), String> {
    if s.mode == Mode::Oem {
        return Ok(());
    }
    let limits = fresh.and_then(Limits::of).ok_or_else(|| uart1_refusal("fd-no-limits"))?;
    let v = full_detect::check(s, &limits);
    if v.is_empty() { Ok(()) } else { Err(refusal("fd-invalid", None, &v)) }
}

/// The CAN socket write's port session: identity of the expected board at `address`, fresh 64/03 with bit 6 and the
/// same build, fresh binary 0x47 with Group0 bit 0 (also for OEM), the limits for Monitor/Active, one 64/0B, then a
/// separate 64/0A. Every refusal before the 64/0B sends nothing that changes the pack.
#[allow(clippy::too_many_arguments)]
pub(crate) fn write_session<D: FdIo + Dev>(dev: &mut D, inst: &str, address: u8, expected: &str, build_id: &str, facts: &Facts, s: &Setting) -> Session<Policy> {
    let id = identity(dev, inst, address, Expected::Board(expected), facts);
    let mut out = Session { gone: id.gone, unconfirmed: id.unconfirmed, seen: id.seen, others: id.others, ..Default::default() };
    let serial = match id.serial {
        Ok(s) => s,
        Err(e) => {
            out.result = Some(Err(e));
            return out;
        }
    };
    out.serial = Some(serial);
    out.result = Some(save_uart1(dev, address, build_id, s));
    out
}

fn save_uart1<D: FdIo + Dev>(dev: &mut D, address: u8, build_id: &str, s: &Setting) -> Result<Policy, String> {
    let info = announces(dev, address, CAP_FULL_DETECT)?;
    same_build(&info, build_id)?;
    // the 0x47 carries Group0: without it nothing is sent, whatever the mode
    let fresh = Dev::params(dev, address).map_err(uart1_error)?;
    if fresh.address != address {
        return Err(format!("the pack at address {address} answered with address {}", fresh.address));
    }
    if let Some(e) = not_ready(Channel::Uart1, &facts_of(&info, Some(fresh.function_switches[0]), address)) {
        return Err(e);
    }
    check_limits(s, Some(&fresh))?;
    set_and_read(dev, address, s)
}

#[cfg(test)]
pub(crate) fn write_session_uart0(dev: &mut impl FdIo, address: u8, expected: &str, build_id: &str, s: &Setting) -> Result<Policy, String> {
    write_session_uart0_seen(dev, address, expected, build_id, s, &mut Default::default())
}

/// The RS485-1/2 write's port session (after the right-bank check): fresh 64/03 with bit 6 and the same build, the
/// pack's fresh String 2 is the expected board, the limits of a fresh ASCII 0x47 for Monitor/Active (OEM needs none),
/// one 64/0B, then a separate 64/0A. No release bit on this way.
fn write_session_uart0_seen(dev: &mut impl FdIo, address: u8, expected: &str, build_id: &str, s: &Setting, seen: &mut crate::bank::String2Read) -> Result<Policy, String> {
    let info = announces(dev, address, CAP_FULL_DETECT)?;
    same_build(&info, build_id)?;
    let (observed, serial) = dev.board_seen(address);
    *seen = observed;
    match serial {
        Some(b) if b == expected => {}
        _ => return Err(uart1_refusal("board-changed")),
    }
    if let Some(e) = not_ready(Channel::Uart0, &facts_of(&info, None, address)) {
        return Err(e);
    }
    if s.mode != Mode::Oem {
        let fresh = fresh_params(dev, address).map_err(|_| uart1_refusal("fd-no-limits"))?;
        check_limits(s, Some(&fresh))?;
    }
    set_and_read(dev, address, s)
}

/// One 64/0B, never repeated, then one separate 64/0A.
fn set_and_read(dev: &mut impl FdIo, address: u8, s: &Setting) -> Result<Policy, String> {
    match dev.policy_set(address, s) {
        // acknowledged with the setting: confirmed only by the separate read
        Ok(_) => match dev.policy_read(address) {
            Ok(back) if back.setting == *s => Ok(back),
            Ok(back) => Err(refusal("fd-readback-differs", Some(&back), &[])),
            Err(_) => Err(refusal("fd-readback-failed", None, &[])),
        },
        Err(f) if !f.sent => Err(crate::error_text(f.error)),
        Err(f) => {
            let unclear = f.unclear();
            let key = match f.error {
                openbms_transport::Error::Proto(openbms_proto::Error::Rtn(rtn)) if !unclear => match full_detect::Refusal::of_rtn(rtn) {
                    Some(full_detect::Refusal::Denied) => "fd-denied",
                    Some(full_detect::Refusal::Invalid) => "fd-invalid-fw",
                    Some(full_detect::Refusal::Persistence) => "fd-persist",
                    None => "fd-unknown",
                },
                _ => "fd-unknown",
            };
            // what the pack holds now, read once (never a second set); nothing when that read fails
            Err(refusal(key, dev.policy_read(address).ok().as_ref(), &[]))
        }
    }
}

/// The installation's current board at `address`, which `expected` (the String 2 the shown value was read with) must
/// be: a value read from another board is never written.
fn expected_board(state: &AppState, inst: &str, address: u8, expected: &str) -> Result<String, String> {
    let stored = crate::maint::with_store(state, |s| Ok(s.current_board(inst, address)?.map(|b| b.bms_serial))).map_err(|e| format!("{e:?}"))?;
    let stored = stored.ok_or_else(|| uart1_refusal("no-board"))?;
    if stored != expected {
        return Err(uart1_refusal("board-changed"));
    }
    Ok(stored)
}

/// One write of the setting at `address` over `channel` (`on_bus`); the caller holds that pack's reservation.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run(state: &AppState, link: &Link, channel: Channel, address: u8, s: &Setting, expected: &str, build_id: &str, decoded: &mut Option<ExtInfo>) -> Result<Policy, String> {
    let inst = link.installation.as_deref().ok_or("view only: writing to a pack needs a connection with an installation")?;
    if channel == Channel::Uart0 {
        let stored = expected_board(state, inst, address, expected)?;
        // the right-bank check of every RS485-1/2 write: a polling master stays silent and nothing goes out
        let checked = crate::bank::check_target(state, link, address)?;
        if checked.unchecked {
            return Err(uart1_refusal("unchecked"));
        }
        return crate::bank::observe_write(state, link, address, |seen| {
            with_link(&state.conn, &state.flashing, &state.link, link, |c| {
                Ok(IdSpy::record(&mut Ascii { c }, decoded, |d| write_session_uart0_seen(d, address, &stored, build_id, s, seen)))
            })?
        });
    }
    // what this connection proved for exactly this pack (the master's profile, a slave's own 64/03): a known lack of the
    // capability or of the release refuses here; the session asks both fresh again
    if let Some(p) = crate::profile::pack_patch(state, link, address, None) {
        if let Some(e) = not_ready(Channel::Uart1, &crate::profile::access_facts(Some(&p), None, None, address)) {
            return Err(e);
        }
    }
    let stored = expected_board(state, inst, address, expected)?;
    let (inst, facts) = crate::uart1_id::prepare(state, link, address, Expected::Board(&stored))?;
    let session = crate::uart1_id::run_session(state, link, address, |c| {
        IdSpy::record(&mut Conn { c, bus: Bus::CanSocketBus }, decoded, |d| write_session(d, &inst, address, &stored, build_id, &facts, s))
    })?;
    session.result.unwrap_or_else(|| Err("no result".into()))
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// The live SOC snapshot of the pack at `address` (read only, no installation needed). `detail`: also the setting and
/// the limits (on open and on an explicit refresh; the periodic refresh asks only 64/03 and 64/09).
#[tauri::command]
pub async fn soc_snapshot_read(state: tauri::State<'_, AppState>, address: u8, detail: bool, gen: u64) -> Result<SnapshotRead, String> {
    snapshot_command(&state, address, detail, gen)
}

/// A read asked on connection `gen`: refused when the reservation came only after another connection took over (no
/// frame on a link the request was not made for).
fn same_link(link: &Link, gen: u64) -> Result<(), String> {
    if link.gen == gen { Ok(()) } else { Err(crate::LINK_CHANGED.into()) }
}

fn snapshot_command(state: &AppState, address: u8, detail: bool, gen: u64) -> Result<SnapshotRead, String> {
    // over the add-on's feed the add-on owns the bus; feed v1 carries no snapshot
    crate::bms_io_allowed(state)?;
    let PackAction { guard: _guard, link, bus } = PackAction::read(state, address, "fd_snapshot")?;
    same_link(&link, gen)?;
    // the live cache's ticket before the session: a board changed meanwhile drops what it read
    let t = state.ai_live.ticket(link.gen, None, address);
    let channel = on_bus(Action::ReadSocSnapshot, bus).inspect_err(|_| state.ai_live.unsupported(t, Section::SocSnapshot, reason::BUS))?;
    // the 64/03 the session decoded, kept also when it refuses afterwards or the snapshot read fails
    let mut decoded = None;
    let s = with_link(&state.conn, &state.flashing, &state.link, &link, |c| {
        Ok(if channel == Channel::Uart0 {
            IdSpy::record(&mut Ascii { c }, &mut decoded, |d| snapshot_session(d, address, detail))
        } else {
            IdSpy::record(&mut Conn { c, bus: Bus::CanSocketBus }, &mut decoded, |d| snapshot_session(d, address, detail))
        })
    })?;
    if let Some(i) = decoded {
        crate::profile::session_identity(state, &link, t, &i);
    }
    state.ai_live.capture_at(t, Section::SocSnapshot, &s, snapshot_diag);
    let s = s?;
    Ok(SnapshotRead { address, gen: link.gen, at_ms: s.at_ms, identity: s.identity, snapshot: s.snapshot, policy: s.policy, limits: s.limits, detail_at_ms: s.detail_at_ms })
}

/// „Lesen“: the pack's setting as stored now, with its fresh limits. Needs no installation and no release bit.
#[tauri::command]
pub async fn full_detect_read(state: tauri::State<'_, AppState>, address: u8, gen: u64) -> Result<FdRead, String> {
    read_command(&state, address, gen)
}

fn read_command(state: &AppState, address: u8, gen: u64) -> Result<FdRead, String> {
    crate::bms_io_allowed(state)?;
    let PackAction { guard: _guard, link, bus } = PackAction::read(state, address, "fd_read")?;
    same_link(&link, gen)?;
    let t = state.ai_live.ticket(link.gen, None, address);
    let channel = on_bus(Action::ReadFullDetect, bus).inspect_err(|_| state.ai_live.unsupported(t, Section::FullDetection, reason::BUS))?;
    let mut seen = crate::bank::String2Read::NoAnswer;
    let mut decoded = None;
    let read = with_link(&state.conn, &state.flashing, &state.link, &link, |c| {
        Ok(if channel == Channel::Uart0 {
            IdSpy::record(&mut Ascii { c }, &mut decoded, |d| read_session_seen(d, address, link.gen, &mut seen))
        } else {
            IdSpy::record(&mut Conn { c, bus: Bus::CanSocketBus }, &mut decoded, |d| read_session_seen(d, address, link.gen, &mut seen))
        })
    });
    let read = read?;
    if read.is_ok() {
        crate::profile::observe_board(state, &link, address, seen.as_read());
    } else {
        crate::bank::board_read(state, link.gen, address, seen.as_read());
    }
    // the session's decoded 64/03 first, also when the session then refused (no capability) or failed
    if let Some(i) = decoded {
        crate::profile::session_identity(state, &link, t, &i);
    }
    state.ai_live.capture(t, Section::FullDetection, &read, read_diag);
    read
}

/// What the live cache keeps of a snapshot session: the snapshot at its own arrival, with its detail (and the detail's
/// own time) only where the session asked it.
fn snapshot_diag(s: &SnapshotSession) -> (Diag, Option<ExtInfo>, Option<(std::time::Instant, i64)>) {
    let detail = s.detail_at_ms.map(|at_ms| openbms_read::diag::Detail { policy: s.policy, limits: s.limits, at_ms });
    (Diag::SocSnapshot(openbms_read::diag::Snapshot { snapshot: s.snapshot, detail }), Some(s.identity.info), Some((s.at, s.at_ms)))
}

/// What the live cache keeps of a read: the setting, limits, Group0 and violations; never the String 2.
fn read_diag(r: &FdRead) -> (Diag, Option<ExtInfo>) {
    let channel = if r.channel == Channel::Uart0 { "uart0" } else { "uart1" };
    (Diag::FullDetection(openbms_read::diag::FullDetection { channel, policy: r.policy, limits: r.limits, group0: r.group0, violations: r.violations.clone() }), Some(r.identity.info))
}

/// „Speichern“: one explicit set of the pack's setting, read back separately. `expected`, `build_id` and `gen` are those
/// of the read the shown value came from.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn full_detect_write(state: tauri::State<'_, AppState>, installation: Option<String>, address: u8, setting: SettingIn, expected: String, build_id: String, gen: u64) -> Result<FdSaved, String> {
    write_command(&state, installation.as_deref(), address, &setting, &expected, &build_id, gen)
}

/// The body of `full_detect_write`. Never over the add-on's feed (MQTT).
fn write_command(state: &AppState, installation: Option<&str>, address: u8, setting: &SettingIn, expected: &str, build_id: &str, gen: u64) -> Result<FdSaved, String> {
    crate::bms_io_allowed(state)?;
    let s = setting_of(setting)?;
    // a value read on an earlier connection is never written (asked before and after the reservation)
    if crate::link_now(state).gen != gen {
        return Err(uart1_refusal("fd-stale"));
    }
    let PackAction { guard: _guard, link, bus } = PackAction::write(state, installation, address, "fd_write")?;
    if link.gen != gen {
        return Err(uart1_refusal("fd-stale"));
    }
    let channel = on_bus(Action::WriteFullDetect, bus)?;
    let t = state.ai_live.ticket(link.gen, None, address);
    let r = crate::profile::with_session_identity(state, &link, t, |decoded| run(state, &link, channel, address, &s, expected, build_id, decoded));
    written(state, t, if channel == Channel::Uart0 { "uart0" } else { "uart1" }, &r);
    let policy = r?;
    Ok(FdSaved { address, gen: link.gen, policy, serial: expected.to_string() })
}

/// The live cache after a write under `t`: a verified read-back updates the setting (its violations against the limits
/// read before); a set that may have applied without a read-back leaves the section stale.
fn written(state: &AppState, t: Option<crate::ai_live::Ticket>, channel: &'static str, r: &Result<Policy, String>) {
    let Some(t) = t else { return };
    let (now, now_ms) = (std::time::Instant::now(), crate::ai_live::wall_ms());
    match r {
        Ok(p) => {
            let p = *p;
            state.ai_live.diag_written(&t, Section::FullDetection, |d| {
                if let Diag::FullDetection(f) = d {
                    f.policy = p;
                    f.violations = f.limits.map(|l| full_detect::check(&p.setting, &l)).unwrap_or_default();
                }
            }, || Some(Diag::FullDetection(openbms_read::diag::FullDetection { channel, policy: p, limits: None, group0: None, violations: vec![] })), now, now_ms);
        }
        Err(e) if crate::ai_live::unverified(e, &["fd-readback-failed", "fd-readback-differs", "fd-unknown"]) => {
            state.ai_live.diag_unverified(&t, Section::FullDetection);
        }
        Err(_) => {}
    }
}

#[cfg(test)]
mod tests {
    use openbms_proto::SerialValue;
    use super::*;
    use crate::uart1_id::tests::{block, board, facts, raw, with_group0, Bank};
    use openbms_proto::full_detect::Effective;
    use openbms_transport::Error as E;
    use std::time::Duration;

    const FULL_168: &str = "4558540510060D010608DFEC541BB319D039FE007F";
    const FULL_167: &str = "4558540510060D010607F445666C205184A8FE001F";
    const LIGHT_157: &str = "4558540510060D010507B0B2891622F8DB393A002F";
    const BUILD_168: &str = "dfec541bb319d039";
    /// The firmware project's reference snapshot (Light shape).
    const SNAPSHOT: &str = "01100000000003DDFF9C16300DDE0DDE15E0631F001E07080000000000000000";

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len() / 2).map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap()).collect()
    }

    fn info(h: &str) -> ExtInfo {
        ExtInfo::parse(&hex(h)).unwrap()
    }

    fn pol(h: &str) -> Policy {
        full_detect::parse(&hex(h)).unwrap()
    }

    fn set(mode: Mode, mv: u16, spread: u8) -> Setting {
        Setting::new(mode, mv, spread).unwrap()
    }

    /// A block with the full-detection limits: P2 3000, P3 3100, P4 3650, P14 `p14` cV, 16S, P80 96.
    fn limits_block(address: u8, g0: u8, p14: u16) -> Parameters {
        let mut p = with_group0(&block(address, 3600), g0);
        for (i, raw) in [(2usize, 3000u16), (3, 3100), (4, 3650), (14, p14), (65, 16), (80, 96)] {
            p.parameters[i].raw = raw;
        }
        p
    }

    /// One bank behind one channel: per address its 64/03, the answers to 64/0A (in order) and to 64/0B, its 0x47, and
    /// what went out, with the address.
    struct Script {
        bank: Bank,
        infos: std::collections::HashMap<u8, ExtInfo>,
        reads: Vec<openbms_transport::Result<Policy>>,
        set: Option<Result<Policy, SwitchFailure>>,
        params: std::collections::HashMap<u8, Parameters>,
        sent: Vec<String>,
        channel: Channel,
        /// 64/03 answers nothing (timeout) or something undecodable
        silent: bool,
        malformed: bool,
    }

    impl Dev for Script {
        fn serial(&mut self, address: u8, cmd: u8) -> openbms_transport::Result<Vec<u8>> {
            self.bank.serial(address, cmd)
        }
        fn params(&mut self, address: u8) -> openbms_transport::Result<Parameters> {
            self.sent.push(format!("47@{address}"));
            self.params.get(&address).cloned().ok_or(E::Timeout(Duration::from_millis(1)))
        }
        fn write(&mut self, address: u8, block: &[u8]) -> openbms_transport::Result<()> {
            self.bank.write(address, block)
        }
        fn master(&mut self) -> openbms_transport::Result<SerialValue> {
            self.bank.master()
        }
    }

    impl FdIo for Script {
        fn channel(&self) -> Channel {
            self.channel
        }
        fn ext_info(&mut self, address: u8) -> openbms_transport::Result<ExtInfo> {
            self.sent.push(format!("64/03@{address}"));
            if self.silent {
                return Err(E::Timeout(Duration::from_millis(1)));
            }
            if self.malformed {
                return Err(E::Proto(openbms_proto::Error::Layout("x")));
            }
            self.infos.get(&address).copied().ok_or(E::Proto(openbms_proto::Error::Rtn(4)))
        }
        fn snapshot(&mut self, address: u8, policy: bool) -> openbms_transport::Result<SocSnapshot> {
            self.sent.push(format!("64/09@{address}"));
            Ok(openbms_proto::soc_snapshot::parse(&hex(SNAPSHOT), policy)?)
        }
        fn policy_read(&mut self, address: u8) -> openbms_transport::Result<Policy> {
            self.sent.push(format!("64/0A@{address}"));
            if self.reads.is_empty() { Err(E::Timeout(Duration::from_millis(1))) } else { self.reads.remove(0) }
        }
        fn policy_set(&mut self, address: u8, s: &Setting) -> Result<Policy, SwitchFailure> {
            self.sent.push(format!("64/0B@{address} {:02X}{:02X}{:02X}", s.info()[1], s.info()[2], s.info()[3]));
            self.set.take().expect("one set")
        }
        fn board_seen(&mut self, address: u8) -> (crate::bank::String2Read, Option<String>) {
            if self.channel == Channel::Uart1 {
                let seen = crate::bank::String2Read::of_uart1(&self.bank.serial(address, uart1::CMD_STRING2));
                let serial = seen.real();
                return (seen, serial);
            }
            self.sent.push(format!("A4@{address}"));
            let reply = self.bank.strings2.get(&address).and_then(Option::as_ref)
                .ok_or(E::Timeout(Duration::from_millis(1)))
                .and_then(|raw| openbms_proto::serial::parse_ascii_serial_canonical(raw).map_err(E::Proto));
            crate::bank::String2Read::ascii_check(reply)
        }
        fn limits_read(&mut self, address: u8) -> openbms_transport::Result<Parameters> {
            Dev::params(self, address)
        }
    }

    /// The requirement's mixed bank behind the CAN socket: 00 and 01 Full 1.6.8, 02 Light 1.5.7, 03 Full 1.6.7, 04 an
    /// original (no 64/03); boards "SYN-0" … "SYN-4"; Group0 `g0` everywhere; P14 57.60 V.
    fn bank(g0: u8, set: Result<Policy, SwitchFailure>, reads: Vec<openbms_transport::Result<Policy>>) -> Script {
        let mut b = Bank::default();
        for a in 0..5 {
            b.strings2.insert(a, Some(raw(&format!("SYN-{a}"))));
        }
        let infos = [(0, info(FULL_168)), (1, info(FULL_168)), (2, info(LIGHT_157)), (3, info(FULL_167))].into_iter().collect();
        let params = (0..5).map(|a| (a, limits_block(a, g0, 5760))).collect();
        Script { bank: b, infos, reads, set: Some(set), params, sent: vec![], channel: Channel::Uart1, silent: false, malformed: false }
    }

    fn uart0(set: Result<Policy, SwitchFailure>, reads: Vec<openbms_transport::Result<Policy>>) -> Script {
        Script { channel: Channel::Uart0, ..bank(0xFF, set, reads) }
    }

    fn save_at(d: &mut Script, address: u8, s: &Setting) -> Session<Policy> {
        let refs = (0..5).map(|a| board(a, &format!("SYN-{a}"), Some(true))).collect();
        write_session(d, "A", address, &format!("SYN-{address}"), BUILD_168, &facts(refs), s)
    }

    fn err_of(r: &Result<Policy, String>) -> serde_json::Value {
        serde_json::from_str(r.as_ref().unwrap_err()).unwrap()
    }

    fn err(s: &Session<Policy>) -> serde_json::Value {
        err_of(s.result.as_ref().unwrap())
    }

    fn sets(d: &Script) -> usize {
        d.sent.iter().filter(|s| s.starts_with("64/0B")).count()
    }

    #[test]
    fn a_refused_full_detection_write_reports_the_second_serial_check() {
        use crate::bank;
        for (reply, current) in [(Some(raw("")), None), (Some(raw("SYN-B")), Some("SYN-B")), (Some(raw(" SYN-1")), Some("SYN-1")), (None, Some("SYN-1"))] {
            let state = AppState::default();
            crate::new_link(&state, None);
            let link = crate::link_now(&state);
            bank::begin(&state, link.gen, true, None);
            bank::board_read(&state, link.gen, 1, bank::String2::Real("SYN-1"));
            bank::uart1_known(&state, &link, 1, "SYN-1");
            let before = state.ai_live.copy().meta[&1].board.rev;
            let mut dev = uart0(Ok(pol("0100000000")), vec![]);
            dev.bank.strings2.insert(1, reply);
            let result = bank::observe_write(&state, &link, 1, |seen| write_session_uart0_seen(&mut dev, 1, "SYN-1", BUILD_168, &Setting::OEM, seen));
            assert_eq!(result, Err(uart1_refusal("board-changed")));
            assert_eq!(dev.sent, ["64/03@1", "A4@1"]);
            let after = state.ai_live.copy();
            let board = &after.meta[&1].board;
            assert_eq!(board.token, current.map(bank::board_token));
            assert_eq!(board.bound, (current == Some("SYN-1")).then_some(before));
            assert_eq!(board.rev == before, current == Some("SYN-1"));
        }
    }

    #[test]
    fn the_setting_is_taken_as_sent_never_rounded() {
        use serde_json::json;
        let of = |v: serde_json::Value| setting_of(&serde_json::from_value::<SettingIn>(v).unwrap());
        assert_eq!(of(json!({ "mode": "oem", "threshold_mv": 0, "spread_mv": 0 })), Ok(Setting::OEM));
        assert_eq!(of(json!({ "mode": "oem" })), Ok(Setting::OEM));
        assert_eq!(of(json!({ "mode": "oem", "threshold_mv": null, "spread_mv": null })), Ok(Setting::OEM));
        assert_eq!(of(json!({ "mode": "monitor", "threshold_mv": 3550, "spread_mv": 30 })), Ok(set(Mode::Monitor, 3550, 30)));
        assert_eq!(of(json!({ "mode": "active", "threshold_mv": 3510, "spread_mv": 0 })), Ok(set(Mode::Active, 3510, 0)));
        assert_eq!(of(json!({ "mode": "active", "threshold_mv": 3590, "spread_mv": 100 })), Ok(set(Mode::Active, 3590, 100)));
        for bad in [
            json!({ "mode": "active", "threshold_mv": "3550", "spread_mv": 0 }), json!({ "mode": "active", "threshold_mv": 3550.5, "spread_mv": 0 }),
            json!({ "mode": "active", "threshold_mv": true, "spread_mv": 0 }), json!({ "mode": "active", "threshold_mv": null, "spread_mv": 0 }),
            json!({ "mode": "active", "threshold_mv": 3600, "spread_mv": 0 }), json!({ "mode": "active", "threshold_mv": 3500, "spread_mv": 0 }),
            json!({ "mode": "active", "threshold_mv": 3555, "spread_mv": 0 }), json!({ "mode": "monitor", "threshold_mv": 3550, "spread_mv": 101 }),
            json!({ "mode": "monitor", "threshold_mv": 3550, "spread_mv": -1 }), json!({ "mode": "suspended", "threshold_mv": 3550, "spread_mv": 0 }),
            json!({ "mode": "oem", "threshold_mv": 3550, "spread_mv": 0 }), json!({ "mode": 2, "threshold_mv": 3550, "spread_mv": 0 }),
            json!({ "mode": "active", "threshold_mv": 69086, "spread_mv": 0 }),
        ] {
            assert_eq!(of(bad.clone()), Err(uart1_refusal("fd-bad-value")), "{bad}");
        }
    }

    #[test]
    fn a_save_goes_out_once_to_its_own_pack_after_identity_build_and_bit_0_then_reads_back() {
        // a slave of the mixed bank: frames only to address 1, nothing to the master or another pack
        let s = set(Mode::Active, 3550, 30);
        let mut d = bank(0x01, Ok(pol("0102371E02")), vec![Ok(pol("0102371E02"))]);
        let r = save_at(&mut d, 1, &s);
        assert_eq!(r.result, Some(Ok(pol("0102371E02"))));
        assert_eq!(d.sent, ["64/03@1", "47@1", "64/0B@1 02371E", "64/0A@1"]);
        assert!(d.bank.asked.iter().all(|(a, _)| *a == 1), "{:?}", d.bank.asked);
        assert!(d.bank.written.is_empty(), "no parameter block goes out");
        // the master's write reaches no slave
        let mut d = bank(0x01, Ok(pol("0101371E01")), vec![Ok(pol("0101371E01"))]);
        save_at(&mut d, 0, &set(Mode::Monitor, 3550, 30)).result.unwrap().unwrap();
        assert!(d.sent.iter().all(|s| s.ends_with("@0") || s.starts_with("64/0B@0")), "{:?}", d.sent);
        // a suspended acknowledgement is the firmware's word: saved, effective suspended
        let mut d = bank(0x01, Ok(pol("0102371E03")), vec![Ok(pol("0102371E03"))]);
        assert_eq!(save_at(&mut d, 1, &s).result.unwrap().unwrap().effective, Effective::Suspended);
    }

    #[test]
    fn nothing_is_set_without_bit_0_the_capability_the_build_or_the_board() {
        let s = set(Mode::Active, 3550, 30);
        // Group0 bit 0 off: refused, also for OEM (the firmware checks the gate before the setting)
        for mode in [s, Setting::OEM] {
            let mut d = bank(0xFE, Ok(pol("0100000000")), vec![]);
            assert_eq!(err(&save_at(&mut d, 1, &mode))["error"], "write-locked");
            assert_eq!(sets(&d), 0);
        }
        // Light 1.5.7 (002F), Full 1.6.7 (001F), an original (no identity): no capability, only the 64/03 went out
        for a in [2u8, 3, 4] {
            let mut d = bank(0xFF, Ok(pol("0100000000")), vec![]);
            let refs = (0..5).map(|x| board(x, &format!("SYN-{x}"), Some(true))).collect();
            let r = write_session(&mut d, "A", a, &format!("SYN-{a}"), BUILD_168, &facts(refs), &s);
            // an original refuses 64/03 (RTN 04): told apart from a valid identity without the bit
            assert_eq!(err(&r)["error"], if a == 4 { "fd-id-refused" } else { "fd-no-cap" }, "{a}");
            assert_eq!(d.sent, [format!("64/03@{a}")]);
        }
        // the build changed since the read
        let mut d = bank(0xFF, Ok(pol("0100000000")), vec![]);
        let refs = (0..5).map(|x| board(x, &format!("SYN-{x}"), Some(true))).collect();
        assert_eq!(err(&write_session(&mut d, "A", 1, "SYN-1", "0000000000000000", &facts(refs), &s))["error"], "fd-build-changed");
        assert_eq!(sets(&d), 0);
        // another board at the address than the one the value was read with
        let mut d = bank(0xFF, Ok(pol("0100000000")), vec![]);
        d.bank.strings2.insert(1, Some(raw("SYN-OTHER")));
        assert_eq!(err(&save_at(&mut d, 1, &s))["error"], "board-changed");
        assert!(d.sent.is_empty());
        // a 0x47 of another address says nothing about this pack's bit 0
        let mut d = bank(0xFF, Ok(pol("0100000000")), vec![]);
        d.params.insert(1, limits_block(2, 0xFF, 5760));
        assert!(save_at(&mut d, 1, &s).result.unwrap().unwrap_err().contains("answered with address 2"));
        assert_eq!(sets(&d), 0);
        // no 0x47 over the CAN socket: Group0 not known, nothing sent (reported as no answer, not as invalid)
        let mut d = bank(0xFF, Ok(pol("0100000000")), vec![]);
        d.params.remove(&1);
        assert_eq!(err(&save_at(&mut d, 1, &Setting::OEM))["error"], "no-answer");
        assert_eq!(sets(&d), 0);
    }

    #[test]
    fn monitor_and_active_need_fitting_limits_oem_never() {
        // P14 56.84 V: 16 × 3.550 V = 56.80 V is not below the rounded CVL 56.80 V
        let mut d = bank(0xFF, Ok(pol("0100000000")), vec![Ok(pol("0100000000"))]);
        d.params.insert(1, limits_block(1, 0xFF, 5684));
        let e = err(&save_at(&mut d, 1, &set(Mode::Active, 3550, 30)));
        assert_eq!(e["error"], "fd-invalid");
        assert_eq!(e["violations"], serde_json::json!([{ "id": "not-below-cvl", "pack_cv": 5680, "cvl_dv": 568 }]));
        assert_eq!(sets(&d), 0);
        // Monitor is refused the same way (the firmware refuses it too)
        let mut d = bank(0xFF, Ok(pol("0100000000")), vec![]);
        d.params.insert(1, limits_block(1, 0xFF, 5684));
        assert_eq!(err(&save_at(&mut d, 1, &set(Mode::Monitor, 3550, 30)))["error"], "fd-invalid");
        // OEM under the same limits: sent once and read back
        let mut d = bank(0xFF, Ok(pol("0100000000")), vec![Ok(pol("0100000000"))]);
        d.params.insert(1, limits_block(1, 0xFF, 5684));
        assert_eq!(save_at(&mut d, 1, &Setting::OEM).result, Some(Ok(pol("0100000000"))));
        assert_eq!(sets(&d), 1);
    }

    #[test]
    fn refusals_are_named_and_followed_by_one_read_never_a_second_set() {
        let s = set(Mode::Active, 3550, 30);
        for (rtn, key) in [(0x04, "fd-denied"), (0x05, "fd-invalid-fw"), (0x08, "fd-persist")] {
            let mut d = bank(0xFF, Err(SwitchFailure { sent: true, error: E::Proto(openbms_proto::Error::Rtn(rtn)) }), vec![Ok(pol("0100000000"))]);
            let e = err(&save_at(&mut d, 1, &s));
            assert_eq!((e["error"].as_str(), e["now"]["setting"]["mode"].as_str()), (Some(key), Some("oem")), "{rtn:02X}");
            assert_eq!(sets(&d), 1);
            assert_eq!(d.sent.iter().filter(|x| x.starts_with("64/0A")).count(), 1);
        }
        // silence, a malformed answer, a broken link after sending: open, one read, never a second set
        for error in [E::Timeout(Duration::from_millis(1)), E::Incomplete, E::Proto(openbms_proto::Error::Layout("x")), E::Closed] {
            let mut d = bank(0xFF, Err(SwitchFailure { sent: true, error }), vec![Ok(pol("0102371E02"))]);
            let e = err(&save_at(&mut d, 1, &s));
            assert_eq!((e["error"].as_str(), e["now"]["effective"].as_str()), (Some("fd-unknown"), Some("active")));
            assert_eq!(sets(&d), 1, "never repeated");
        }
        let mut d = bank(0xFF, Err(SwitchFailure { sent: true, error: E::Timeout(Duration::from_millis(1)) }), vec![]);
        assert!(err(&save_at(&mut d, 1, &s))["now"].is_null());
        // never left: nothing sent, no read-back
        let mut d = bank(0xFF, Err(SwitchFailure { sent: false, error: E::Closed }), vec![]);
        assert_eq!(save_at(&mut d, 1, &s).result.unwrap().unwrap_err(), E::Closed.to_string());
        assert!(!d.sent.iter().any(|x| x.starts_with("64/0A")));
    }

    #[test]
    fn the_read_back_must_show_the_setting() {
        let s = set(Mode::Active, 3550, 30);
        let mut d = bank(0xFF, Ok(pol("0102371E02")), vec![Ok(pol("0101371E01"))]);
        let e = err(&save_at(&mut d, 1, &s));
        assert_eq!((e["error"].as_str(), e["now"]["setting"]["mode"].as_str()), (Some("fd-readback-differs"), Some("monitor")));
        let mut d = bank(0xFF, Ok(pol("0102371E02")), vec![]);
        assert_eq!(err(&save_at(&mut d, 1, &s))["error"], "fd-readback-failed");
    }

    #[test]
    fn over_rs485_no_release_bit_and_oem_needs_no_limits() {
        let s = set(Mode::Active, 3520, 20);
        let mut d = uart0(Ok(pol("0102341402")), vec![Ok(pol("0102340002"))]);
        // a readback of another spread: differs
        assert_eq!(err_of(&write_session_uart0(&mut d, 1, "SYN-1", BUILD_168, &s))["error"], "fd-readback-differs");
        let mut d = uart0(Ok(pol("0102341402")), vec![Ok(pol("0102341402"))]);
        assert_eq!(write_session_uart0(&mut d, 1, "SYN-1", BUILD_168, &s), Ok(pol("0102341402")));
        assert_eq!(d.sent, ["64/03@1", "A4@1", "47@1", "64/0B@1 023414", "64/0A@1"]);
        // Group0 bit 0 off changes nothing on RS485-1/2
        let mut d = uart0(Ok(pol("0102341402")), vec![Ok(pol("0102341402"))]);
        d.params.insert(1, limits_block(1, 0x00, 5760));
        assert!(write_session_uart0(&mut d, 1, "SYN-1", BUILD_168, &s).is_ok());
        // OEM with an unanswered 0x47: sent once and read back (no 0x47 asked at all)
        let mut d = uart0(Ok(pol("0100000000")), vec![Ok(pol("0100000000"))]);
        d.params.clear();
        assert_eq!(write_session_uart0(&mut d, 1, "SYN-1", BUILD_168, &Setting::OEM), Ok(pol("0100000000")));
        assert_eq!(d.sent, ["64/03@1", "A4@1", "64/0B@1 000000", "64/0A@1"]);
        // Monitor with an unanswered 0x47: no limits, nothing sent
        let mut d = uart0(Ok(pol("0100000000")), vec![]);
        d.params.clear();
        assert_eq!(err_of(&write_session_uart0(&mut d, 1, "SYN-1", BUILD_168, &set(Mode::Monitor, 3550, 30)))["error"], "fd-no-limits");
        assert_eq!(sets(&d), 0);
        // a pack without an identity answer gets nothing that changes it
        let mut silent = Script { infos: Default::default(), ..uart0(Ok(pol("0100000000")), vec![]) };
        // 64/03 refused (RTN 04 in this script): no EXT identity, nothing written
        assert_eq!(err_of(&write_session_uart0(&mut silent, 0, "SYN-0", BUILD_168, &Setting::OEM))["error"], "fd-id-refused");
        assert_eq!(sets(&silent), 0);
        // another board at the address
        let mut d = uart0(Ok(pol("0100000000")), vec![]);
        d.bank.strings2.insert(1, Some(raw("SYN-OTHER")));
        assert_eq!(write_session_uart0(&mut d, 1, "SYN-1", BUILD_168, &Setting::OEM), Err(uart1_refusal("board-changed")));
        assert_eq!(sets(&d), 0);
    }

    /// The live cache gets what the user's reads gave, under a ticket taken before the session: a UART1 read with its
    /// build (never its String 2), a set without a read-back as stale, a verified read-back, a refusal by its word; an
    /// old link and another build drop what no longer holds; a lighter snapshot keeps the detail of an earlier one.
    #[test]
    fn the_live_cache_follows_the_users_reads_and_writes() {
        let state = AppState::default();
        crate::new_link(&state, Some("a".into()));
        let gen = crate::link_now(&state).gen;
        let c = &state.ai_live;
        c.roster(gen, &[1]);
        let all = openbms_read::policy::Policy { enabled: true, ..Default::default() };
        let get = |s: Section| openbms_read::live::section(&c.copy(), &all, std::time::Instant::now(), 1, s);
        // the pack's own 64/03 seen before
        let t0 = c.ticket(gen, None, 1).unwrap();
        c.identity(&t0, openbms_read::catalog::ExtSeen::Proven(info(FULL_168)), crate::ai_live::ObsSource::PackProbe, std::time::Instant::now(), 0);
        // a UART1 read
        let mut d = bank(0x00, Ok(pol("0100000000")), vec![Ok(pol("0101371E01"))]);
        let t = c.ticket(gen, None, 1);
        let r = read_session(&mut d, 1, gen);
        c.capture(t, Section::FullDetection, &r, read_diag);
        let v = get(Section::FullDetection);
        assert_eq!((v["status"].as_str(), v["values"]["channel"].as_str(), v["release"].as_str()), (Some("ok"), Some("uart1"), Some("EMU1101-EXT Full 1.6.8")));
        assert_eq!(v["values"]["setting"]["mode"], "monitor");
        assert!(!v.to_string().contains("SYN-1"), "no serial: {v}");
        // a set that may have applied without its read-back: stale, the value kept
        let t = c.ticket(gen, None, 1);
        written(&state, t, "uart1", &Err(refusal("fd-readback-failed", None, &[])));
        let v = get(Section::FullDetection);
        assert_eq!((v["status"].as_str(), v["stale_reasons"][0].as_str(), v["values"]["setting"]["mode"].as_str()), (Some("stale"), Some("write_unverified"), Some("monitor")));
        // a definite refusal changed nothing; a verified read-back updates the setting only
        let t = c.ticket(gen, None, 1);
        written(&state, t, "uart1", &Err(refusal("fd-denied", None, &[])));
        assert_eq!(get(Section::FullDetection)["status"], "stale");
        let t = c.ticket(gen, None, 1);
        written(&state, t, "uart1", &Ok(pol("0102371E02")));
        let v = get(Section::FullDetection);
        assert_eq!((v["status"].as_str(), v["values"]["setting"]["mode"].as_str(), v["source"].as_str(), v["values"]["limits"]["cells"].as_u64()), (Some("ok"), Some("active"), Some("read_back"), Some(16)));
        // a refusal of the read by its word, never its text
        let t = c.ticket(gen, None, 1);
        let mut d = bank(0x00, Ok(pol("0100000000")), vec![Err(E::Proto(openbms_proto::Error::Rtn(4)))]);
        c.capture(t, Section::FullDetection, &read_session(&mut d, 1, gen), read_diag);
        let v = get(Section::FullDetection);
        assert_eq!((v["status"].as_str(), v["fail"].as_str(), v.get("values").is_none()), (Some("read_failed"), Some("refused"), true));
        // the snapshot with detail, then a lighter one whose evaluated mode contradicts the detail's setting
        let mut d = bank(0x00, Ok(pol("0100000000")), vec![Ok(pol("0102371E02"))]);
        let t = c.ticket(gen, None, 1);
        c.capture_at(t, Section::SocSnapshot, &snapshot_session(&mut d, 1, true), snapshot_diag);
        let v = get(Section::SocSnapshot);
        assert_eq!((v["status"].as_str(), v["detail_t_ms"].is_i64()), (Some("ok"), true));
        let t = c.ticket(gen, None, 1);
        c.capture_at(t, Section::SocSnapshot, &snapshot_session(&mut d, 1, false), snapshot_diag);
        let v = get(Section::SocSnapshot);
        assert_eq!(v["values"]["detail"]["setting"]["mode"], "active", "the detail kept");
        assert_eq!((v["status"].as_str(), v["stale_reasons"][0].as_str()), (Some("stale"), Some("newer_snapshot")), "the reference snapshot's mode is OEM");
        // another build at the address: both sections go
        let t = c.ticket(gen, None, 1).unwrap();
        c.identity(&t, openbms_read::catalog::ExtSeen::Proven(info(FULL_167)), crate::ai_live::ObsSource::PackProbe, std::time::Instant::now(), 0);
        assert_eq!((get(Section::FullDetection)["status"].as_str(), get(Section::SocSnapshot)["status"].as_str()), (Some("not_read"), Some("not_read")));
        // a read whose ticket is of the link before
        let old = c.ticket(gen, None, 1);
        crate::new_link(&state, Some("a".into()));
        let mut d = bank(0x00, Ok(pol("0100000000")), vec![Ok(pol("0101371E01"))]);
        c.capture(old, Section::FullDetection, &read_session(&mut d, 1, gen), read_diag);
        assert!(c.copy().meta.is_empty());
    }

    /// The session's own 64/03 reaches the cache before its result (C2), and the snapshot keeps its own arrival time,
    /// apart from the detail read after it (C13): a lighter snapshot under another build never carries the detail of
    /// the build before.
    #[test]
    fn a_snapshot_under_another_build_drops_the_detail_of_the_first() {
        let state = AppState::default();
        crate::new_link(&state, Some("a".into()));
        let link = crate::link_now(&state);
        let c = &state.ai_live;
        c.roster(link.gen, &[1]);
        let all = openbms_read::policy::Policy { enabled: true, ..Default::default() };
        let get = || openbms_read::live::section(&c.copy(), &all, std::time::Instant::now(), 1, Section::SocSnapshot);
        let session = |d: &mut Script, detail: bool| {
            let t = c.ticket(link.gen, None, 1);
            let s = snapshot_session(d, 1, detail);
            if let Ok(s) = &s {
                crate::profile::session_identity(&state, &link, t, &s.identity.info);
            }
            c.capture_at(t, Section::SocSnapshot, &s, snapshot_diag);
            s
        };
        let mut d = bank(0x00, Ok(pol("0100000000")), vec![Ok(pol("0102371E02"))]);
        let s = session(&mut d, true).unwrap();
        let v = get();
        assert_eq!((v["release"].as_str(), v["t_ms"].as_i64(), v["detail_t_ms"].as_i64()), (Some("EMU1101-EXT Full 1.6.8"), Some(s.at_ms), s.detail_at_ms));
        assert_eq!(c.copy().meta[&1].firmware.ext.as_ref().map(|o| o.source), Some(crate::ai_live::ObsSource::PackProbe), "the session's identity");
        // the same address now answers as Light 1.5.7, without an explicit probe in between
        d.infos.insert(1, info(LIGHT_157));
        session(&mut d, false).unwrap();
        let v = get();
        assert_eq!((v["release"].as_str(), v["values"]["detail"].is_null(), v["status"].as_str()), (Some("EMU1101-EXT Light 1.5.7"), true, Some("ok")));
    }

    #[test]
    fn r3_refused_write_invalidates_the_previous_build() {
        let state = AppState::default();
        crate::new_link(&state, None);
        let link = crate::link_now(&state);
        let c = &state.ai_live;
        c.roster(link.gen, &[1]);
        let old = c.ticket(link.gen, None, 1);
        crate::profile::session_identity(&state, &link, old, &info(FULL_168));
        written(&state, old, "uart0", &Ok(pol("0100000000")));
        let mut dev = uart0(Ok(pol("0100000000")), vec![]);
        dev.infos.insert(1, info(LIGHT_157));
        let t = c.ticket(link.gen, None, 1);
        let result = crate::profile::with_session_identity(&state, &link, t, |decoded| {
            IdSpy::record(&mut dev, decoded, |d| write_session_uart0(d, 1, "SYN-1", BUILD_168, &Setting::OEM))
        });
        assert!(result.is_err());
        written(&state, t, "uart0", &result);
        assert!(!c.copy().meta[&1].diag.contains_key(&Section::FullDetection));
        assert_eq!(dev.sent, ["64/03@1"]);
    }

    /// Round 2, C2: the 64/03 a session decoded reaches the cache also when the session then refuses (no capability) or
    /// fails (no snapshot): the sections read under the build before go.
    #[test]
    fn r2_the_sessions_identity_counts_also_when_it_fails() {
        let state = AppState::default();
        crate::new_link(&state, Some("a".into()));
        let link = crate::link_now(&state);
        let c = &state.ai_live;
        c.roster(link.gen, &[1]);
        let t = c.ticket(link.gen, None, 1).unwrap();
        c.identity(&t, openbms_read::catalog::ExtSeen::Proven(info(FULL_168)), crate::ai_live::ObsSource::PackProbe, std::time::Instant::now(), 0);
        let mut d = bank(0x00, Ok(pol("0100000000")), vec![Ok(pol("0101371E01"))]);
        let t = c.ticket(link.gen, None, 1);
        c.capture(t, Section::FullDetection, &read_session(&mut d, 1, link.gen), read_diag);
        // the pack now answers as Light 1.5.7, without the full detection capability
        d.infos.insert(1, info(LIGHT_157));
        let t = c.ticket(link.gen, None, 1);
        let mut spy = IdSpy::new(&mut d);
        let r = read_session(&mut spy, 1, link.gen);
        let seen = spy.info;
        assert!(r.is_err());
        if let Some(i) = seen {
            crate::profile::session_identity(&state, &link, t, &i);
        }
        c.capture(t, Section::FullDetection, &r, read_diag);
        let v = openbms_read::live::section(&c.copy(), &openbms_read::policy::Policy { enabled: true, ..Default::default() }, std::time::Instant::now(), 1, Section::FullDetection);
        assert_eq!((v["status"].as_str(), v["reason"].as_str()), (Some("unsupported"), Some("capability")));
        assert_eq!(c.copy().meta[&1].firmware.ext.as_ref().map(|o| o.value), Some(Ok(openbms_read::catalog::ExtSeen::Proven(info(LIGHT_157)))));
    }

    #[test]
    fn reads_ask_each_pack_by_its_own_capability() {
        // the mixed bank: the setting only from a Full 1.6.8
        let mut d = bank(0x00, Ok(pol("0100000000")), vec![Ok(pol("0101371E01"))]);
        let r = read_session(&mut d, 0, 7).unwrap();
        assert_eq!((r.address, r.gen, r.policy, r.serial.as_deref(), r.group0), (0, 7, pol("0101371E01"), Some("SYN-0"), Some(0x00)));
        assert_eq!((r.identity.version.as_str(), r.limits.map(|l| l.p14_cv), r.violations.len()), ("EMU1101-EXT Full 1.6.8", Some(5760), 0));
        assert_eq!(d.sent, ["64/03@0", "64/0A@0", "47@0"]);
        for a in [2u8, 3, 4] {
            let mut d = bank(0x00, Ok(pol("0100000000")), vec![Ok(pol("0100000000"))]);
            let e = read_session(&mut d, a, 7).unwrap_err();
            assert!(e.contains(if a == 4 { "fd-id-refused" } else { "fd-no-cap" }), "{a}: {e}");
            assert_eq!(d.sent, [format!("64/03@{a}")]);
        }
        // a stored setting the limits no longer allow names the conditions (the firmware reports effective suspended)
        let mut d = bank(0x00, Ok(pol("0100000000")), vec![Ok(pol("0102371E03"))]);
        d.params.insert(1, limits_block(1, 0, 5684));
        let r = read_session(&mut d, 1, 7).unwrap();
        assert_eq!((r.policy.effective, r.violations.len()), (Effective::Suspended, 1));
        // without a 0x47 the limits stay open, the setting is still shown
        let mut d = bank(0x00, Ok(pol("0100000000")), vec![Ok(pol("0100000000"))]);
        d.params.clear();
        let r = read_session(&mut d, 1, 7).unwrap();
        assert_eq!((r.limits, r.group0), (None, None));
        // silence, a malformed answer, a refusal: an error, never a stand-in
        for (e, key) in [(E::Timeout(Duration::from_millis(1)), "fd-no-answer"), (E::Proto(openbms_proto::Error::Layout("x")), "fd-malformed"), (E::Proto(openbms_proto::Error::Rtn(4)), "fd-read-refused")] {
            let mut d = bank(0x00, Ok(pol("0100000000")), vec![Err(e)]);
            assert_eq!(err_of(&read_session(&mut d, 1, 7).map(|r| r.policy))["error"], key);
        }
    }

    #[test]
    fn the_snapshot_follows_bit_5_and_reads_the_tail_only_with_bit_6() {
        // Light 1.5.7: the snapshot, its tail not taken as Full state, no 64/0A even on an explicit refresh
        let mut d = bank(0x00, Ok(pol("0100000000")), vec![]);
        let r = snapshot_session(&mut d, 2, true).unwrap();
        assert_eq!((r.identity.read_caps, r.snapshot.ext, r.policy, r.limits.map(|l| l.cells)), (0x002F, None, None, Some(16)));
        assert!(r.detail_at_ms.is_some_and(|t| t >= r.at_ms), "the sample's time is taken before the detail reads");
        assert_eq!(d.sent, ["64/03@2", "64/09@2", "47@2"]);
        // Full 1.6.8: periodic refresh only 64/03 and 64/09; the explicit one also 64/0A and 0x47
        let mut d = bank(0x00, Ok(pol("0100000000")), vec![Ok(pol("0102371E02"))]);
        let r = snapshot_session(&mut d, 1, false).unwrap();
        assert_eq!((r.snapshot.ext.is_some(), r.policy, r.detail_at_ms), (true, None, None));
        assert_eq!(d.sent, ["64/03@1", "64/09@1"]);
        assert_eq!(snapshot_session(&mut d, 1, true).unwrap().policy, Some(pol("0102371E02")));
        // Full 1.6.7 and an original: no snapshot, nothing but the 64/03
        for a in [3u8, 4] {
            let mut d = bank(0x00, Ok(pol("0100000000")), vec![]);
            let e = snapshot_session(&mut d, a, true).err().unwrap();
            assert!(e.contains(if a == 3 { "fd-no-cap" } else { "fd-id-refused" }), "{e}");
            assert_eq!(d.sent, [format!("64/03@{a}")]);
        }
    }

    #[test]
    fn silence_malformed_identities_and_late_timeouts_are_told_apart() {
        // RS485-1/2: no identity answer at all (a polling master is one possible cause)
        let mut d = uart0(Ok(pol("0100000000")), vec![]);
        d.infos.clear();
        d.silent = true;
        assert_eq!(snapshot_session(&mut d, 1, false).err().unwrap(), uart1_refusal("fd-silent"));
        assert_eq!(read_session(&mut d, 1, 7).unwrap_err(), uart1_refusal("fd-silent"));
        // an identity the app does not decode is not a missing capability
        let mut d = uart0(Ok(pol("0100000000")), vec![]);
        d.malformed = true;
        assert_eq!(read_session(&mut d, 1, 7).unwrap_err(), uart1_refusal("fd-id-unknown"));
        // a valid identity, then no answer to 64/0A: no answer, not a polling master
        let mut d = uart0(Ok(pol("0100000000")), vec![]);
        assert_eq!(read_session(&mut d, 1, 7).unwrap_err(), uart1_refusal("fd-no-answer"));
    }

    #[test]
    fn a_read_asked_on_another_connection_sends_nothing() {
        let state = AppState::default();
        crate::new_link(&state, Some("A".into()));
        let old = crate::link_now(&state).gen;
        crate::new_link(&state, Some("A".into()));
        let now = crate::link_now(&state).gen;
        crate::bank::begin(&state, now, false, None);
        // a profile on the new link, so the reservation and its bus succeed: the order reservation → same_link → I/O
        crate::bank::set_profile(&state, now, crate::profile::of("demo", Bus::CanSocketBus, None));
        assert!(crate::bms_memory::bus_of(&state, &crate::link_now(&state)).is_ok());
        // the request was made on the old link: refused exactly there, before any frame (no connection exists to send on)
        assert_eq!(read_command(&state, 1, old).unwrap_err(), crate::LINK_CHANGED);
        assert_eq!(snapshot_command(&state, 1, true, old).unwrap_err(), crate::LINK_CHANGED);
        assert!(crate::control::pack_action(&state.ops, 1).is_none(), "the reservation is released");
        let l = crate::link_now(&state);
        assert_eq!(same_link(&l, old), Err(crate::LINK_CHANGED.into()));
        assert_eq!(same_link(&l, l.gen), Ok(()));
    }

    #[test]
    fn the_profile_check_before_the_session() {
        let f = |caps: Option<u16>, g0: Option<u8>| access::Facts { caps, group0: g0, ..facts_of(&info(FULL_168), None, 2) };
        assert_eq!(not_ready(Channel::Uart1, &f(Some(0x7F), None)), None, "bit 0 not read yet: the session reads it");
        assert_eq!(not_ready(Channel::Uart1, &f(Some(0x7F), Some(0xFE))), Some(uart1_refusal("write-locked")));
        assert_eq!(not_ready(Channel::Uart1, &f(Some(0x2F), None)), Some(uart1_refusal("fd-no-cap")));
        assert_eq!(not_ready(Channel::Uart1, &f(None, None)), Some(uart1_refusal("fd-no-cap")));
        assert_eq!(not_ready(Channel::Uart0, &f(Some(0x7F), Some(0xFE))), None);
    }

    #[test]
    fn a_stale_read_or_another_link_writes_nothing() {
        use serde_json::json;
        let state = AppState::default();
        crate::new_link(&state, Some("A".into()));
        let link = crate::link_now(&state);
        crate::bank::begin(&state, link.gen, false, None);
        let s: SettingIn = serde_json::from_value(json!({ "mode": "oem" })).unwrap();
        // a value read on an earlier connection
        assert_eq!(write_command(&state, Some("A"), 1, &s, "SYN-1", BUILD_168, link.gen - 1).unwrap_err(), uart1_refusal("fd-stale"));
        assert!(crate::control::pack_action(&state.ops, 1).is_none(), "no reservation left behind");
        // the link changes between the reservation and the exchange: with_link refuses, no frame goes out
        crate::new_link(&state, Some("A".into()));
        let r = with_link(&state.conn, &state.flashing, &state.link, &link, |_c| -> openbms_transport::Result<()> { panic!("no frame on an old link") });
        assert_eq!(r.unwrap_err(), crate::LINK_CHANGED);
        // „Nur ansehen“ writes nothing
        let view = Link { installation: None, ..crate::link_now(&state) };
        assert!(run(&state, &view, Channel::Uart1, 1, &Setting::OEM, "SYN-1", BUILD_168, &mut None).unwrap_err().contains("view only"));
    }

    #[test]
    fn never_over_the_feed() {
        use serde_json::json;
        let state = AppState::default();
        *state.source.lock().unwrap() = Some(crate::SourceKind::Mqtt);
        crate::new_link(&state, Some("inst-a".into()));
        let s: SettingIn = serde_json::from_value(json!({ "mode": "oem" })).unwrap();
        assert_eq!(write_command(&state, Some("inst-a"), 1, &s, "SYN-1", BUILD_168, 1).unwrap_err(), crate::MQTT_SOURCE);
        assert_eq!(read_command(&state, 1, 1).unwrap_err(), crate::MQTT_SOURCE);
        assert_eq!(snapshot_command(&state, 1, true, 1).unwrap_err(), crate::MQTT_SOURCE);
        assert!(crate::control::pack_action(&state.ops, 1).is_none());
    }

    #[test]
    fn a_write_reservation_is_per_pack() {
        let state = AppState::default();
        crate::new_link(&state, Some("A".into()));
        let _held = crate::control::reserve_pack(&state, 1, "fd_write").unwrap();
        // another pack is free, the same one busy
        assert!(crate::control::reserve_pack(&state, 2, "fd_read").is_ok());
        let busy = crate::control::reserve_pack(&state, 1, "fd_read").map(|_| ()).unwrap_err();
        assert!(busy.contains("pack-busy") && busy.contains("fd_write"), "{busy}");
    }

    #[test]
    fn only_the_explicit_save_sets_it() {
        // no connect, reconnect, pack change, role change, restore, parameter or multi-pack path reaches the set
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|e| e == "rs") && path.file_name().unwrap() != "full_detect.rs" {
                let src = std::fs::read_to_string(&path).unwrap();
                for call in ["set_full_detect", "policy_set(", "full_detect::run(", "full_detect::write_session", "full_detect_write("] {
                    assert!(!src.contains(call), "{} calls {call}", path.display());
                }
            }
        }
    }
}
