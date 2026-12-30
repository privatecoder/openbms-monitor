//! The board identity of a pack on the CAN socket (String 1 and String 2 over the binary service of a patched pack) and
//! what depends on it: reading parameters with a snapshot, the serial numbers of the sidebar, and writing parameters.
//!
//! A write goes out only to a strictly known target (design r5/r7): its fresh String 2 is canonical (`serial::canonical`),
//! equal to the String 2 read with the edited column, the current board of this address recorded from canonical raw
//! bytes, and the current board of no other address. Identity check, fresh read, write, acknowledgement and read-back run
//! in one port session (one `with_link`) under the pack's reservation with host polling held; what the store must know
//! is read before, what it keeps is written after. A pack without String 2 (0x81) reads but never writes or stores here.
//! The release bits of Group0 follow `profile::Group0`: kept as the pack has them unless the pack's patch is proven.

use crate::bank::{self, Here, Other, Why};
use crate::bms_memory::{uart1_error, uart1_pending, uart1_refusal, uart1_sent, write_checked, ParamIo, ParamWrite, Sent};
use crate::history::{now_ms, SnapshotKind};
use crate::maint_store::{BoardRef, SerialPlace};
use crate::{for_link, for_link_checked, link_now, with_conn, with_link, AppState, Link};
use openbms_proto::{serial, uart1, Parameters, SerialValue, Values};
use openbms_transport::{Bus, Connection};
use serde::Serialize;

/// The exchanges with one pack over the binary service; the connection, or a script in tests.
pub(crate) trait Dev {
    fn serial(&mut self, address: u8, cmd: u8) -> openbms_transport::Result<Vec<u8>>;
    fn params(&mut self, address: u8) -> openbms_transport::Result<Parameters>;
    fn write(&mut self, address: u8, block: &[u8]) -> openbms_transport::Result<()>;
    /// the master's battery serial over Modbus
    fn master(&mut self) -> openbms_transport::Result<SerialValue>;
}

/// Record a session's decoded 64/03 even if a later check refuses the operation. The caller publishes
/// it after the port is released and the board observations have been applied.
pub(crate) struct IdSpy<'d, D> {
    pub dev: &'d mut D,
    pub info: Option<openbms_proto::ExtInfo>,
}

impl<'d, D> IdSpy<'d, D> {
    pub fn new(dev: &'d mut D) -> Self {
        Self { dev, info: None }
    }

    pub fn record<R>(dev: &'d mut D, decoded: &mut Option<openbms_proto::ExtInfo>, session: impl FnOnce(&mut Self) -> R) -> R {
        let mut spy = Self::new(dev);
        let r = session(&mut spy);
        *decoded = spy.info;
        r
    }
}

impl<D: Dev> Dev for IdSpy<'_, D> {
    fn serial(&mut self, address: u8, cmd: u8) -> openbms_transport::Result<Vec<u8>> {
        self.dev.serial(address, cmd)
    }
    fn params(&mut self, address: u8) -> openbms_transport::Result<Parameters> {
        self.dev.params(address)
    }
    fn write(&mut self, address: u8, block: &[u8]) -> openbms_transport::Result<()> {
        self.dev.write(address, block)
    }
    fn master(&mut self) -> openbms_transport::Result<SerialValue> {
        self.dev.master()
    }
}

pub(crate) struct Conn<'c> {
    pub c: &'c mut Connection,
    pub bus: Bus,
}

impl Dev for Conn<'_> {
    fn serial(&mut self, address: u8, cmd: u8) -> openbms_transport::Result<Vec<u8>> {
        self.c.uart1_serial(self.bus, address, cmd)
    }
    fn params(&mut self, address: u8) -> openbms_transport::Result<Parameters> {
        self.c.uart1_parameters(self.bus, address)
    }
    fn write(&mut self, address: u8, block: &[u8]) -> openbms_transport::Result<()> {
        self.c.uart1_write(self.bus, address, block)
    }
    fn master(&mut self) -> openbms_transport::Result<SerialValue> {
        self.c.master_battery_serial()
    }
}

/// A broken link, as opposed to an answer that did not come or came as an error code.
/// A broken link, or nothing sent at all (the bus rule refused): never a pack's answer, so never read as one.
fn broken(e: &openbms_transport::Error) -> bool {
    matches!(e, openbms_transport::Error::Io(_) | openbms_transport::Error::Serial(_) | openbms_transport::Error::Closed | openbms_transport::Error::Refused(_))
}

/// String 2, then String 1 of one pack as far as it offers them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Serials {
    pub bms: SerialValue,
    pub battery: SerialValue,
    /// String 2 as a board identity (`serial::canonical`)
    pub canonical: Option<String>,
}

/// String 2 first: 0x81 (1.2, not offered) gives Unavailable and String 1 is not asked; a timeout gives NoAnswer for both
/// (no second wait). A failed String 1 leaves a valid String 2 as it is. Err only for a broken link.
pub(crate) fn read_serials(dev: &mut impl Dev, address: u8) -> Result<Serials, String> {
    let raw = match dev.serial(address, uart1::CMD_STRING2) {
        Ok(raw) => raw,
        Err(e) if broken(&e) => return Err(crate::error_text(e)),
        Err(openbms_transport::Error::Proto(openbms_proto::Error::Uart1(0x81))) => {
            return Ok(Serials { bms: SerialValue::Unavailable, battery: SerialValue::Unavailable, canonical: None });
        }
        Err(_) => return Ok(Serials { bms: SerialValue::NoAnswer, battery: SerialValue::NoAnswer, canonical: None }),
    };
    let bms = serial::parse_ascii_serial(&raw).unwrap_or(SerialValue::NoAnswer);
    let battery = match dev.serial(address, uart1::CMD_STRING1) {
        Ok(b) => serial::parse_ascii_serial(&b).unwrap_or(SerialValue::NoAnswer),
        Err(e) if broken(&e) => return Err(crate::error_text(e)),
        Err(_) => SerialValue::NoAnswer,
    };
    Ok(Serials { bms, battery, canonical: serial::canonical(&raw) })
}

/// A parameter read for the UI: the block and, over the CAN socket, the String 2 read with it when it is a board
/// identity (the column carries it; a write must find the same).
#[derive(Serialize, Debug)]
pub struct ParamRead {
    #[serde(flatten)]
    pub parameters: Parameters,
    pub bms_serial: Option<String>,
    /// what proves the pack's patch version (`profile::pack_patch`); None: not proven
    pub patch: Option<crate::profile::PackPatch>,
}

/// 0x47 over the CAN socket under the pack's reservation, then String 2 and 1 in the same port session (not after a
/// failed 0x47: an older image would only wait twice more). Kept as a snapshot only for a strictly known board, with
/// exactly that String 2; a board that is not yet one the CAN socket may write to is noted for „Übernehmen“.
/// The caller holds the pack's reservation; `link` and `bus` are the connection taken under it.
pub(crate) fn read(state: &AppState, link: &Link, bus: Bus, address: u8, t: Option<crate::ai_live::Ticket>) -> Result<ParamRead, String> {
    let link = link.clone();
    let (parameters, serials) = with_link(&state.conn, &state.flashing, &state.link, &link, |c| {
        let mut d = Conn { c, bus };
        let p = match d.params(address) {
            Ok(p) => p,
            Err(e) => return Ok(Err(uart1_error(e))),
        };
        Ok(Ok((p, read_serials(&mut d, address).ok())))
    })??;
    bank::set_uart1(state, link.gen, address, serials.as_ref().and_then(|s| offered(&s.bms)));
    let bms_serial = serials.as_ref().and_then(|s| s.canonical.clone());
    // a slave's own 64/03 first (asked again where this connection has no finding yet), so the proof it gives counts
    // for this very read and the read kept with it
    // another board than at the last read here: its finding is dropped; at the master also the profile, so the
    // identity is asked again for this read (a replaced master never keeps its predecessor's flags)
    bank::board_read(state, link.gen, address, string2(serials.as_ref()));
    crate::profile::reask_in(state, &link, address, t);
    let patch = crate::profile::pack_patch(state, &link, address, bms_serial.as_deref());
    if let (Some(s), Some(serial)) = (&serials, &bms_serial) {
        let facts = link.installation.as_deref().and_then(|inst| crate::maint::with_store(state, |st| Ok((st.current_refs(inst)?, st.serial_places(serial)?))).ok());
        if let (Some(inst), Some((refs, places))) = (link.installation.as_deref(), facts) {
            match verdict(inst, address, serial, &refs, &places) {
                Verdict::Known => {
                    bank::uart1_known(state, &link, address, serial);
                    // this board is checked just now: kept also while another pack of the connection is foreign
                    let now = now_ms();
                    let id = for_link_checked(state, &link, "parameter snapshot", |st, inst| st.add_param_snapshot_serial(inst, address, serial, SnapshotKind::Read, &parameters.block, now));
                    crate::bms_memory::snapshot_patch(state, &link, id, patch.as_ref());
                    for_link_checked(state, &link, "board", |st, inst| st.board_seen_canonical(inst, address, &s.bms, &s.battery, true, now));
                }
                Verdict::Unconfirmed(why, other) => {
                    bank::uart1_unconfirmed(state, &link, address, serial, &s.battery, why, other);
                }
                Verdict::Elsewhere => {}
            }
        }
    }
    Ok(ParamRead { parameters, bms_serial, patch })
}

/// What a String 2 read says about the binary service: a frame came (true), 0x81 (false), nothing (None).
fn offered(bms: &SerialValue) -> Option<bool> {
    match bms {
        SerialValue::NoAnswer => None,
        SerialValue::Unavailable => Some(false),
        _ => Some(true),
    }
}

/// What a canonical String 2 means for reading and showing (no device left to ask): known (snapshots), not yet one
/// to write to (with its reason for „Übernehmen“), or also current at another address (a write sorts that out).
#[derive(Debug, PartialEq, Eq)]
enum Verdict {
    Known,
    Unconfirmed(Why, Option<Other>),
    Elsewhere,
}

fn verdict(inst: &str, address: u8, serial: &str, refs: &[BoardRef], places: &[SerialPlace]) -> Verdict {
    let s = bank::strict(serial, address, refs);
    match s.here {
        Here::Legacy => Verdict::Unconfirmed(Why::Legacy, None),
        Here::Other => {
            let (why, other) = bank::other_why(inst, address, places);
            Verdict::Unconfirmed(why, other)
        }
        Here::Known if s.elsewhere.is_empty() => Verdict::Known,
        Here::Known => Verdict::Elsewhere,
    }
}

/// What a serial read over the binary service showed of String 2 (`bank::String2`): no read or no answer decides
/// nothing; an answer without canonical bytes is a board without a usable serial.
fn string2(s: Option<&Serials>) -> bank::String2<'_> {
    match s {
        Some(s) if !matches!(s.bms, openbms_proto::SerialValue::NoAnswer | openbms_proto::SerialValue::Unavailable) => bank::String2::answered(s.canonical.as_deref()),
        _ => bank::String2::NoAnswer,
    }
}

/// The String 2 of a strictly known board at `address` over the CAN socket, read now (the parameter read's rule for a
/// kept snapshot): None for any other answer. A board not yet confirmed is noted for „Übernehmen“ as on every read.
pub(crate) fn known_serial(state: &AppState, link: &Link, bus: Bus, address: u8) -> Option<String> {
    let inst = link.installation.as_deref()?;
    let s = with_link(&state.conn, &state.flashing, &state.link, link, |c| Ok(read_serials(&mut Conn { c, bus }, address))).ok()?.ok()?;
    bank::set_uart1(state, link.gen, address, offered(&s.bms));
    // an answer without a canonical String 2 is another board too, before the early return
    crate::profile::observe_board(state, link, address, string2(Some(&s)));
    let serial = s.canonical.clone()?;
    let (refs, places) = crate::maint::with_store(state, |st| Ok((st.current_refs(inst)?, st.serial_places(&serial)?))).ok()?;
    match verdict(inst, address, &serial, &refs, &places) {
        Verdict::Known => {
            bank::uart1_known(state, link, address, &serial);
            Some(serial)
        }
        Verdict::Unconfirmed(why, other) => {
            bank::uart1_unconfirmed(state, link, address, &serial, &s.battery, why, other);
            None
        }
        Verdict::Elsewhere => None,
    }
}

/// The serial numbers of a pack on the CAN socket whose master reports String 1/2, and what they say
/// against the installation: a known board is recorded as seen (String 1 included), one that is not yet confirmed is
/// noted for „Übernehmen“. Returns the values and the identity view (None: „Nur ansehen“, or nothing to say).
pub(crate) fn serial_numbers(state: &AppState, link: &Link, bus: Bus, address: u8) -> Result<(openbms_proto::SerialNumbers, Option<bank::IdentityView>), String> {
    let mut s = with_conn(&state.conn, &state.flashing, |c| Ok(read_serials(&mut Conn { c, bus }, address)))??;
    bank::set_uart1(state, link.gen, address, offered(&s.bms));
    // the board seen at this address on this connection (`bank::board_read`): another one later drops this one's
    // firmware finding; at the master also its profile
    crate::profile::observe_board(state, link, address, string2(Some(&s)));
    // the master's String 1 as before when the binary one is missing
    if address == 0 && !matches!(s.battery, SerialValue::Set { .. }) {
        if let Ok(b) = with_conn(&state.conn, &state.flashing, |c| c.master_battery_serial()) {
            s.battery = b;
        }
    }
    let values = openbms_proto::SerialNumbers { battery: s.battery.clone(), bms: s.bms.clone() };
    let Some(inst) = link.installation.as_deref() else { return Ok((values, None)) };
    let view = match (&s.canonical, &s.bms) {
        (Some(serial), _) => {
            let facts = crate::maint::with_store(state, |st| Ok((st.current_refs(inst)?, st.serial_places(serial)?))).map_err(|e| format!("{e:?}"))?;
            let v = verdict(inst, address, serial, &facts.0, &facts.1);
            if v == Verdict::Known {
                bank::uart1_known(state, link, address, serial);
            }
            match v {
                Verdict::Unconfirmed(why, other) => Some(bank::uart1_unconfirmed(state, link, address, serial, &s.battery, why, other)),
                Verdict::Known | Verdict::Elsewhere => {
                    let now = now_ms();
                    for_link(state, link, "board", |st, inst| st.board_seen_canonical(inst, address, &s.bms, &s.battery, true, now));
                    Some(bank::IdentityView::of(&bank::Identity::Known, address, &s.bms))
                }
            }
        }
        (None, SerialValue::NoAnswer) => Some(bank::IdentityView::of(&bank::Identity::Failed, address, &s.bms)),
        (None, SerialValue::Unavailable) => None,
        // empty, the placeholder or bytes that are no identity: nothing to compare, nothing recorded
        (None, v) => Some(bank::IdentityView::of(&bank::Identity::Unchecked, address, v)),
    };
    Ok((values, view))
}

/// What the store must know for a write, read before its port session.
pub(crate) struct Facts {
    pub refs: Vec<BoardRef>,
    /// the master's battery serial stored for the installation
    pub master: Option<String>,
    /// every place the expected String 2 is known at
    pub places: Vec<SerialPlace>,
    /// the release bits of Group0 (`profile::group0_rule` for the expected board)
    pub group0: crate::profile::Group0,
}

/// What a write's port session came to, and what the store keeps of it afterwards (`T`: the parameter write's outcome,
/// or that of a power or clock command).
#[derive(Debug)]
pub(crate) struct Session<T = ParamWrite> {
    pub result: Option<Result<T, String>>,
    /// the checked String 2 the snapshots carry
    pub serial: Option<String>,
    pub snaps: Vec<(SnapshotKind, Vec<u8>)>,
    /// earlier current boards of the same serial at other addresses, shown to be gone there (another canonical String 2)
    pub gone: Vec<BoardRef>,
    /// the target is not (yet) one to write to: noted for „Übernehmen“
    pub unconfirmed: Option<(String, Why, Option<Other>)>,
    /// what the target's String 2 read showed of the board, refused or not (`keep` reports it first)
    pub seen: bank::String2Read,
    /// String 2 replies from the other places checked for a duplicate.
    pub others: Vec<(u8, bank::String2Read)>,
}

impl<T> Default for Session<T> {
    fn default() -> Self {
        Session { result: None, serial: None, snaps: vec![], gone: vec![], unconfirmed: None, others: vec![], seen: bank::String2Read::NoAnswer }
    }
}

/// The exchanges of `write_checked` inside the port session; snapshots are collected, the store gets them after.
struct SessionIo<'d, D: Dev> {
    dev: &'d mut D,
    address: u8,
    snaps: Vec<(SnapshotKind, Vec<u8>)>,
}

impl<D: Dev> ParamIo for SessionIo<'_, D> {
    fn read(&mut self, keep: bool) -> Result<Parameters, String> {
        let p = self.dev.params(self.address).map_err(uart1_error)?;
        if keep {
            self.snaps.push((SnapshotKind::Read, p.block.clone()));
        }
        Ok(p)
    }
    fn send(&mut self, block: &[u8]) -> Result<Sent, String> {
        Ok(uart1_sent(self.dev.write(self.address, block)))
    }
    fn snapshot(&mut self, kind: SnapshotKind, block: &[u8]) {
        self.snaps.push((kind, block.to_vec()));
    }
    fn uart1(&self) -> bool {
        true
    }
}

/// The refusal of a place that still has the same board recorded: `address`, its board row and when it became current,
/// for the explicit „Eintrag an Adresse … als nicht mehr vorhanden markieren“ (`bank_mark_gone`).
fn elsewhere(r: &BoardRef) -> String {
    serde_json::json!({ "kind": "uart1", "error": "elsewhere", "address": r.address, "board": r.id, "at": r.current_at }).to_string()
}

/// What the target's fresh String 2 must equal: the String 2 read with the edited column (a parameter write; None: the
/// column carries none), or the installation's current board at the address (power and clock, `power.rs`).
#[derive(Clone, Copy, Debug)]
pub(crate) enum Expected<'a> {
    Column(Option<&'a str>),
    Board(&'a str),
}

impl<'a> Expected<'a> {
    fn serial(self) -> Option<&'a str> {
        match self { Self::Column(s) => s, Self::Board(s) => Some(s) }
    }

    fn check(self, serial: &str) -> Result<(), String> {
        if self.serial() == Some(serial) {
            return Ok(());
        }
        Err(uart1_refusal(match self { Self::Column(_) => "changed", Self::Board(_) => "board-changed" }))
    }
}

/// The target's checkable String 2 (or the refusal), and what the same read showed of the board (`bank::String2Read`),
/// refused or not.
fn target_seen(dev: &mut impl Dev, address: u8) -> (Result<String, String>, bank::String2Read) {
    let r = dev.serial(address, uart1::CMD_STRING2);
    let seen = bank::String2Read::of_uart1(&r);
    let serial = match r {
        Ok(raw) => serial::canonical(&raw).ok_or_else(|| uart1_refusal("unchecked")),
        Err(openbms_transport::Error::Proto(openbms_proto::Error::Uart1(0x81))) => Err(uart1_refusal("no-identity")),
        Err(e) if broken(&e) => Err(crate::error_text(e)),
        Err(_) => Err(uart1_refusal("no-answer")),
    };
    (serial, seen)
}

/// What the identity check found: the target's checked String 2, or the refusal (nothing went to the target); either
/// way the places shown to be gone on the way and an unconfirmed target for „Übernehmen“.
#[derive(Debug)]
pub(crate) struct IdCheck {
    pub serial: Result<String, String>,
    /// what the target's String 2 read showed of the board (also before a refusal)
    pub seen: bank::String2Read,
    /// String 2 replies from the other places checked for a duplicate.
    pub others: Vec<(u8, bank::String2Read)>,
    pub gone: Vec<BoardRef>,
    pub unconfirmed: Option<(String, Why, Option<Other>)>,
}

/// The strict identity of a target before anything that changes it (design r5/r7): the master behind the CAN socket is
/// the installation's, the fresh String 2 is canonical and the expected one, the current board of this address, and of
/// no other address (other places that list it are asked). Only device I/O and comparisons; `facts` came from the store.
pub(crate) fn identity(dev: &mut impl Dev, inst: &str, address: u8, expected: Expected, facts: &Facts) -> IdCheck {
    let mut out = IdCheck { serial: Err(String::new()), others: vec![], seen: bank::String2Read::NoAnswer, gone: vec![], unconfirmed: None };
    let refuse = |mut out: IdCheck, e: String| {
        out.serial = Err(e);
        out
    };
    match dev.master() {
        Ok(read) if crate::bms_memory::master_blocks(facts.master.as_deref(), &read) => return refuse(out, uart1_refusal("other-master")),
        Err(e) if broken(&e) => return refuse(out, crate::error_text(e)),
        _ => {}
    }
    let (serial, seen) = target_seen(dev, address);
    out.seen = seen;
    let serial = match serial {
        Ok(serial) => serial,
        Err(e) => return refuse(out, e),
    };
    // (b): the board the edited column was read from, or the one the installation has here
    if let Err(e) = expected.check(&serial) {
        return refuse(out, e);
    }
    let s = bank::strict(&serial, address, &facts.refs);
    match s.here {
        Here::Known => {}
        Here::Legacy | Here::Other => {
            let (why, other) = if s.here == Here::Legacy { (Why::Legacy, None) } else { bank::other_why(inst, address, &facts.places) };
            let bms = SerialValue::Set { value: serial.clone(), truncated: false };
            let view = bank::IdentityView::of(&bank::Identity::Unconfirmed { why, other: other.clone() }, address, &bms);
            out.unconfirmed = Some((serial, why, other));
            return refuse(out, bank::refusal(&view, None));
        }
    }
    // (d): another place lists the same board as current; only another canonical String 2 there clears it
    for r in &s.elsewhere {
        let reply = dev.serial(r.address, uart1::CMD_STRING2);
        out.others.push((r.address, bank::String2Read::of_uart1(&reply)));
        match reply {
            Ok(other) => match serial::canonical(&other) {
                Some(o) if o == serial => return refuse(out, serde_json::json!({ "kind": "uart1", "error": "duplicate", "address": r.address }).to_string()),
                Some(_) => out.gone.push(r.clone()),
                None => return refuse(out, elsewhere(r)),
            },
            Err(e) if broken(&e) => return refuse(out, crate::error_text(e)),
            // 0x81 or no answer: not checkable, the user decides
            Err(_) => return refuse(out, elsewhere(r)),
        }
    }
    out.serial = Ok(serial);
    out
}

/// The port session of a write: the strict identity (`identity`, against the column's String 2), then fresh read,
/// write, acknowledgement and read-back (`write_checked`). Only device I/O and comparisons; `facts` came from the store
/// before.
#[allow(clippy::too_many_arguments)]
pub(crate) fn write_session(dev: &mut impl Dev, inst: &str, address: u8, expected: Option<&str>, facts: &Facts, base: Values, edited: Values, restore: bool) -> Session {
    let id = identity(dev, inst, address, Expected::Column(expected), facts);
    let mut out = Session { gone: id.gone, unconfirmed: id.unconfirmed, seen: id.seen, others: id.others, ..Default::default() };
    let serial = match id.serial {
        Ok(s) => s,
        Err(e) => {
            out.result = Some(Err(e));
            return out;
        }
    };
    let mut io = SessionIo { dev, address, snaps: vec![] };
    out.result = Some(write_checked(&mut io, address, base, edited, restore, facts.group0));
    out.snaps = io.snaps;
    out.serial = Some(serial);
    out
}

/// What every strict write over the CAN socket starts from (parameters, power and clock): the link's installation, no
/// open interrupted update at the address (`uart1_pending`), and the store's facts for the identity check of the board
/// `expected` there. Which String 2 is expected, the checks before it and the Group0 rule stay with the caller.
pub(crate) fn prepare(state: &AppState, link: &Link, address: u8, expected: Expected<'_>) -> Result<(String, Facts), String> {
    let inst = link.installation.clone().ok_or("view only: writing to a pack needs a connection with an installation")?;
    uart1_pending(state, link, address)?;
    // A write may be the first action to see a real String 2. Bind the firmware before deriving any write rules.
    // The strict session still checks its target again immediately before the write.
    if expected.serial().is_some_and(|s| !bank::board_matches(state, link.gen, address, s)) {
        let (serial, seen) = with_link(&state.conn, &state.flashing, &state.link, link, |c| Ok(target_seen(&mut Conn { c, bus: Bus::CanSocketBus }, address)))?;
        // what the read showed of the board, before a refusal too
        bank::board_read(state, link.gen, address, seen.as_read());
        let serial = serial?;
        expected.check(&serial)?;
        crate::profile::reask_identity(state, link, address);
    }
    let facts = crate::maint::with_store(state, |s| {
        Ok(Facts {
            refs: s.current_refs(&inst)?,
            master: s.current_board(&inst, 0)?.and_then(|b| b.battery_serial),
            places: match expected.serial() {
                Some(e) => s.serial_places(e)?,
                None => vec![],
            },
            group0: crate::profile::group0_rule(true, None),
        })
    })
    .map_err(|e| format!("{e:?}"))?;
    Ok((inst, facts))
}

/// The port session of a strict CAN socket write (`prepare` first): host polling held, on exactly `link`, then what the
/// store keeps of it (boards shown gone, the target's snapshots).
pub(crate) fn run_session<T>(state: &AppState, link: &Link, address: u8, f: impl FnOnce(&mut openbms_transport::Connection) -> Session<T>) -> Result<Session<T>, String> {
    let session = {
        let _pause = crate::PollPause::hold(&state.params_pause);
        with_link(&state.conn, &state.flashing, &state.link, link, |c| Ok(f(c)))?
    };
    keep(state, link, address, &session);
    Ok(session)
}

/// A parameter write over the CAN socket (`write_parameters`): an open interrupted update of this address refuses it;
/// the store's facts first, then the port session with polling held, then what the store keeps.
#[allow(clippy::too_many_arguments)]
pub(crate) fn write(state: &AppState, link: &Link, bus: Bus, address: u8, expected: Option<&str>, base: Values, edited: Values, restore: bool, hard_stop: bool) -> Result<bank::Written<ParamWrite>, String> {
    let (inst, facts) = prepare(state, link, address, Expected::Column(expected))?;
    // a pack whose own 64/03 on this link shows a build the app does not support (an older patch): its binary service
    // may still answer, but its rules are not the app's; written over RS485-1/2 only
    if crate::profile::unsupported_here(state, link, address) {
        return Err(uart1_refusal("unsupported"));
    }
    // the proof is bound to the expected String 2; the session writes only when the fresh one equals it
    let patch = crate::profile::pack_patch(state, link, address, expected);
    let facts = Facts { group0: crate::profile::write_group0(true, patch.as_ref(), hard_stop)?, ..facts };
    let session = run_session(state, link, address, |c| write_session(&mut Conn { c, bus }, &inst, address, expected, &facts, base, edited, restore))?;
    match session.result {
        Some(r) => r.map(|value| bank::Written { value, unchecked: false }).map_err(|e| with_gen(e, link.gen)),
        None => Err("no result".into()),
    }
}

/// An `elsewhere` refusal names the link generation its finding came from: „nicht mehr vorhanden“ applies only there.
fn with_gen(e: String, gen: u64) -> String {
    match serde_json::from_str::<serde_json::Value>(&e) {
        Ok(mut v) if v["kind"] == "uart1" && v["error"] == "elsewhere" => {
            v["gen"] = serde_json::json!(gen);
            v.to_string()
        }
        _ => e,
    }
}

/// After the port session: the places shown to be gone (only the rows checked, with their time), the snapshots with the
/// checked String 2, and an unconfirmed target for „Übernehmen“.
pub(crate) fn keep<T>(state: &AppState, link: &Link, address: u8, session: &Session<T>) {
    // what the session's String 2 read showed of the board first (a blank or another board ends the one bound)
    bank::board_read(state, link.gen, address, session.seen.as_read());
    for (other, seen) in &session.others {
        bank::board_read(state, link.gen, *other, seen.as_read());
    }
    let now = now_ms();
    for g in &session.gone {
        for_link(state, link, "board gone", |s, inst| s.board_gone(inst, g.address, g.id, g.current_at, now));
    }
    // the target was checked strictly in this session: its snapshots are kept also while another pack of the
    // connection is foreign (bound to the installation and the link generation)
    if let Some(serial) = &session.serial {
        for (kind, block) in &session.snaps {
            for_link_checked(state, link, "parameter snapshot", |s, inst| s.add_param_snapshot_serial(inst, address, serial, *kind, block, now));
        }
    }
    if let Some((serial, why, other)) = &session.unconfirmed {
        bank::uart1_unconfirmed(state, link, address, serial, &SerialValue::NoAnswer, *why, other.clone());
    }
}

/// „Eintrag an Adresse … als nicht mehr vorhanden markieren“, after the user confirmed it: the board row `board` at
/// `address` that a write found still listed (its String 2 not checkable there) is no longer current. Only that row
/// with that time, so a board taken over there meanwhile stays.
#[tauri::command]
pub async fn bank_mark_gone(state: tauri::State<'_, AppState>, installation: String, address: u8, board: i64, at: Option<i64>, gen: u64) -> Result<bool, String> {
    mark_gone(&state, &installation, address, board, at, gen)
}

/// `gen`: the connection the finding came from; after a reconnect the place may answer again, so it is asked anew.
fn mark_gone(state: &AppState, installation: &str, address: u8, board: i64, at: Option<i64>, gen: u64) -> Result<bool, String> {
    let link = link_now(state);
    if link.installation.as_deref() != Some(installation) {
        return Err("the connection belongs to another installation than the one chosen; connect again".into());
    }
    if link.gen != gen {
        return Err(crate::LINK_CHANGED.into());
    }
    crate::maint::with_store(state, |s| s.board_gone(installation, address, board, at, now_ms())).map_err(|e| format!("{e:?}"))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::collections::HashMap;

    /// What the CAN socket's serial read tells the bank about the board, before any early return: an answer without
    /// canonical bytes is a board without a usable serial; no answer or a command not offered decides nothing.
    #[test]
    fn a_noncanonical_answer_is_a_board_without_a_serial() {
        let s = |bms: SerialValue, canonical: Option<&str>| Serials { bms, battery: SerialValue::NoAnswer, canonical: canonical.map(String::from) };
        let set = SerialValue::Set { value: " SYN-A".into(), truncated: false };
        assert_eq!(string2(Some(&s(set.clone(), None))), bank::String2::Blank);
        assert_eq!(string2(Some(&s(SerialValue::Empty, None))), bank::String2::Blank);
        assert_eq!(string2(Some(&s(set, Some("SYN-A")))), bank::String2::Real("SYN-A"));
        assert_eq!(string2(Some(&s(SerialValue::NoAnswer, None))), bank::String2::NoAnswer);
        assert_eq!(string2(Some(&s(SerialValue::Unavailable, None))), bank::String2::NoAnswer);
        assert_eq!(string2(None), bank::String2::NoAnswer);
    }

    pub(crate) fn raw(text: &str) -> Vec<u8> {
        let mut v = text.as_bytes().to_vec();
        v.resize(serial::LEN, b' ');
        v
    }

    /// A bank as the binary service shows it: String 2/1 per address (None: 0x81, missing: no answer), the block, the
    /// write's answer and the read-back, and what was asked.
    #[derive(Default)]
    pub(crate) struct Bank {
        pub strings2: HashMap<u8, Option<Vec<u8>>>,
        pub strings1: HashMap<u8, Vec<u8>>,
        pub reads: Vec<openbms_transport::Result<Parameters>>,
        pub write: Option<openbms_transport::Result<()>>,
        pub master: Option<SerialValue>,
        pub asked: Vec<(u8, u8)>,
        pub written: Vec<Vec<u8>>,
    }

    impl Dev for Bank {
        fn serial(&mut self, address: u8, cmd: u8) -> openbms_transport::Result<Vec<u8>> {
            self.asked.push((address, cmd));
            let table = if cmd == uart1::CMD_STRING2 { self.strings2.get(&address).cloned() } else { self.strings1.get(&address).cloned().map(Some) };
            match table {
                Some(Some(r)) => Ok(r),
                Some(None) => Err(openbms_transport::Error::Proto(openbms_proto::Error::Uart1(0x81))),
                None => Err(openbms_transport::Error::Timeout(std::time::Duration::from_millis(800))),
            }
        }
        fn params(&mut self, address: u8) -> openbms_transport::Result<Parameters> {
            self.asked.push((address, uart1::CMD_READ));
            self.reads.remove(0)
        }
        fn write(&mut self, address: u8, block: &[u8]) -> openbms_transport::Result<()> {
            self.asked.push((address, uart1::CMD_WRITE));
            self.written.push(block.to_vec());
            self.write.take().expect("one write")
        }
        fn master(&mut self) -> openbms_transport::Result<SerialValue> {
            Ok(self.master.clone().unwrap_or(SerialValue::Unavailable))
        }
    }

    pub(crate) fn block(address: u8, p0: u16) -> Parameters {
        let mut b = vec![address, 0x3C];
        b.extend(p0.to_be_bytes());
        for i in 1..60u16 {
            b.extend((3000 + i).to_be_bytes());
        }
        b.push(0x1B);
        b.extend(60..87u8);
        b.push(0x08);
        b.extend([0u8; 8]);
        b.extend(b"SYN       ");
        Parameters::parse(&b).unwrap()
    }

    fn edit(p: &Parameters, p0: u16) -> (Values, Values) {
        let base = p.values();
        let mut edited = base.clone();
        edited.raws[0] = p0;
        (base, edited)
    }

    pub(crate) fn board(address: u8, serial: &str, canonical: Option<bool>) -> BoardRef {
        BoardRef { address, id: 100 + i64::from(address), bms_serial: serial.into(), aliases: vec![], canonical, current_at: Some(5) }
    }

    pub(crate) fn facts(refs: Vec<BoardRef>) -> Facts {
        Facts { refs, master: None, places: vec![], group0: crate::profile::group0_rule(true, None) }
    }

    /// Address 1 holds "SYN-1", canonical, current; it answers String 2 and the read, takes the write, reads back.
    fn good(readback: u16) -> Bank {
        let mut b = Bank::default();
        b.strings2.insert(1, Some(raw("SYN-1")));
        b.reads = vec![Ok(block(1, 3600)), Ok(block(1, readback))];
        b.write = Some(Ok(()));
        b
    }

    /// The strict check reports what its String 2 read showed of the board, also when it refuses: a blank target, and
    /// another real board than the expected one.
    #[test]
    fn the_strict_check_reports_the_board_it_saw_when_it_refuses() {
        let f = facts(vec![board(1, "SYN-1", Some(true))]);
        let mut b = good(3600);
        b.strings2.insert(1, Some(vec![b' '; 30]));
        let id = identity(&mut b, "A", 1, Expected::Board("SYN-1"), &f);
        assert!(id.serial.is_err());
        assert_eq!(id.seen, bank::String2Read::Blank);
        let mut b = good(3600);
        b.strings2.insert(1, Some(raw("SYN-X")));
        let id = identity(&mut b, "A", 1, Expected::Board("SYN-1"), &f);
        assert!(id.serial.is_err());
        assert_eq!(id.seen, bank::String2Read::Real("SYN-X".into()));
        let s = write_session(&mut b, "A", 1, Some("SYN-1"), &f, Parameters::parse(&block(1, 3600).block).unwrap().values(), Parameters::parse(&block(1, 3600).block).unwrap().values(), false);
        assert_eq!(s.seen, bank::String2Read::Real("SYN-X".into()), "carried into the session for `keep`");
    }

    #[test]
    fn a_refused_session_invalidates_the_board_without_starting_an_identity_probe() {
        let state = AppState::default();
        crate::new_link(&state, None);
        let link = crate::link_now(&state);
        bank::begin(&state, link.gen, false, None);
        bank::set_profile(&state, link.gen, crate::profile::of("test", Bus::CanSocketBus, None));
        let f = facts(vec![board(1, "SYN-1", Some(true)), board(4, "SYN-1", Some(true))]);
        for address in [1, 4] {
            bank::board_read(&state, link.gen, address, bank::String2::Real("SYN-1"));
            bank::uart1_known(&state, &link, address, "SYN-1");
            let mut dev = good(3600);
            dev.strings2.insert(address, Some(raw(if address == 1 { "SYN-X" } else { "" })));
            let (base, edited) = edit(&block(1, 3600), 3650);
            let session = write_session(&mut dev, "A", 1, Some("SYN-1"), &f, base, edited, false);
            assert!(matches!(session.result, Some(Err(_))));
            assert!(dev.written.is_empty());
            let before = state.ai_live.copy();
            assert!(before.meta[&address].board.bound.is_some());
            keep(&state, &link, 1, &session);
            let after = state.ai_live.copy();
            assert_eq!(after.meta[&address].board.bound, None);
            // probe_pack_on takes a ticket before touching the connection, even if it cannot open it.
            assert_eq!(after.seq, before.seq, "no follow-up probe");
        }
    }

    fn kinds(s: &Session) -> Vec<SnapshotKind> {
        s.snaps.iter().map(|(k, _)| *k).collect()
    }

    fn err(s: &Session) -> serde_json::Value {
        serde_json::from_str(s.result.as_ref().unwrap().as_ref().unwrap_err()).unwrap()
    }

    #[test]
    fn a_strictly_known_target_is_written_in_one_session_with_snapshots_after_the_matching_read_back() {
        let mut dev = good(3650);
        let (base, edited) = edit(&block(1, 3600), 3650);
        let s = write_session(&mut dev, "A", 1, Some("SYN-1"), &facts(vec![board(1, "SYN-1", Some(true))]), base, edited, false);
        assert!(matches!(s.result, Some(Ok(ParamWrite::Written { read_back: Some(_), unanswered: false, .. }))));
        // master, String 2, fresh read, write, read-back: in this order, nothing else
        assert_eq!(dev.asked, [(1, uart1::CMD_STRING2), (1, uart1::CMD_READ), (1, uart1::CMD_WRITE), (1, uart1::CMD_READ)]);
        assert_eq!(kinds(&s), [SnapshotKind::Read, SnapshotKind::Written, SnapshotKind::Read]);
        assert_eq!(s.serial.as_deref(), Some("SYN-1"));
    }

    #[test]
    fn another_read_back_keeps_what_was_read_and_no_written() {
        let mut dev = good(3640);
        let (base, edited) = edit(&block(1, 3600), 3650);
        let s = write_session(&mut dev, "A", 1, Some("SYN-1"), &facts(vec![board(1, "SYN-1", Some(true))]), base, edited, false);
        assert!(matches!(s.result, Some(Ok(ParamWrite::UnclearRead { .. }))));
        assert_eq!(kinds(&s), [SnapshotKind::Read, SnapshotKind::Read]);
    }

    #[test]
    fn e2_keeps_a_refused_snapshot_and_no_live_switches() {
        let mut dev = good(3600);
        dev.write = Some(Err(openbms_transport::Error::Proto(openbms_proto::Error::Uart1(0xE2))));
        dev.reads.pop();
        let (base, edited) = edit(&block(1, 3600), 3650);
        let s = write_session(&mut dev, "A", 1, Some("SYN-1"), &facts(vec![board(1, "SYN-1", Some(true))]), base, edited, false);
        assert!(matches!(s.result, Some(Ok(ParamWrite::Refused { switches_live: false, .. }))));
        assert_eq!(kinds(&s), [SnapshotKind::Read, SnapshotKind::Refused]);
    }

    pub(crate) fn with_group0(p: &Parameters, g0: u8) -> Parameters {
        let mut b = p.block.clone();
        b[crate::profile::GROUP0] = g0;
        Parameters::parse(&b).unwrap()
    }

    #[test]
    fn without_proof_the_release_bits_go_out_as_the_pack_has_them() {
        let fresh = with_group0(&block(1, 3600), 0xFA);
        let mut dev = good(3650);
        dev.reads = vec![Ok(fresh.clone()), Ok(with_group0(&block(1, 3650), 0xFA))];
        let (base, mut edited) = edit(&fresh, 3650);
        edited.switches[0] = 0xFF;
        let s = write_session(&mut dev, "A", 1, Some("SYN-1"), &facts(vec![board(1, "SYN-1", Some(true))]), base, edited, false);
        assert!(matches!(s.result, Some(Ok(ParamWrite::Written { .. }))), "{:?}", s.result);
        assert_eq!(dev.written[0][crate::profile::GROUP0], 0xFA);
    }

    #[test]
    fn with_proof_a_locked_pack_is_refused_before_the_write_and_e3_is_a_refusal() {
        let gated = Facts { group0: openbms_proto::access::group0_plan(openbms_proto::access::Channel::Uart1, Some(openbms_proto::access::Proof { write_gate: true, start_gate: true, power: openbms_proto::access::Tri::Unknown, cutoff: openbms_proto::access::Tri::No })), ..facts(vec![board(1, "SYN-1", Some(true))]) };
        let fresh = with_group0(&block(1, 3600), 0xFE);
        let mut dev = good(3650);
        dev.reads = vec![Ok(fresh.clone())];
        let (base, edited) = edit(&fresh, 3650);
        let s = write_session(&mut dev, "A", 1, Some("SYN-1"), &gated, base, edited, false);
        assert_eq!(err(&s)["error"], "write-locked");
        assert!(dev.written.is_empty());
        // the pack locked itself between read and write: E3, nothing taken, no retry
        let mut dev = good(3650);
        dev.write = Some(Err(openbms_transport::Error::Proto(openbms_proto::Error::Uart1(0xE3))));
        dev.reads.pop();
        let fresh_ok = with_group0(&block(1, 3600), 0xFF);
        let (base, edited) = edit(&fresh_ok, 3650);
        dev.reads = vec![Ok(fresh_ok)];
        let s = write_session(&mut dev, "A", 1, Some("SYN-1"), &gated, base, edited, false);
        assert!(matches!(s.result, Some(Ok(ParamWrite::Refused { refusal: openbms_proto::Refusal::Locked, switches_live: false, .. }))), "{:?}", s.result);
        assert_eq!(dev.written.len(), 1);
        assert_eq!(kinds(&s), [SnapshotKind::Read, SnapshotKind::Refused]);
    }

    #[test]
    fn every_identity_refusal_comes_before_anything_is_written() {
        let known = || facts(vec![board(1, "SYN-1", Some(true))]);
        let (base, edited) = edit(&block(1, 3600), 3650);
        let run = |dev: &mut Bank, f: &Facts, expected: Option<&str>| write_session(dev, "A", 1, expected, f, base.clone(), edited.clone(), false);
        // 1.2: no String 2
        let mut d = good(3650);
        d.strings2.insert(1, None);
        assert_eq!(err(&run(&mut d, &known(), Some("SYN-1")))["error"], "no-identity");
        // no answer
        let mut d = good(3650);
        d.strings2.remove(&1);
        assert_eq!(err(&run(&mut d, &known(), Some("SYN-1")))["error"], "no-answer");
        // not canonical: leading padding, the placeholder, empty
        for r in [raw(" SYN-1"), raw("EMU110110S-XXXX-1"), raw("")] {
            let mut d = good(3650);
            d.strings2.insert(1, Some(r));
            assert_eq!(err(&run(&mut d, &known(), Some("SYN-1")))["error"], "unchecked");
        }
        // another board than the one the column was read from, or a column read without identity
        let mut d = good(3650);
        assert_eq!(err(&run(&mut d, &known(), Some("SYN-OTHER")))["error"], "changed");
        let mut d = good(3650);
        assert_eq!(err(&run(&mut d, &known(), None))["error"], "changed");
        // recorded before provenance: one confirmation first, noted for „Übernehmen“
        let mut d = good(3650);
        let s = run(&mut d, &facts(vec![board(1, "SYN-1", None)]), Some("SYN-1"));
        assert_eq!((err(&s)["kind"].as_str(), err(&s)["why"].as_str()), (Some("bank"), Some("legacy")));
        assert_eq!(s.unconfirmed.as_ref().map(|u| u.1), Some(Why::Legacy));
        // not the current board here (new)
        let mut d = good(3650);
        let s = run(&mut d, &facts(vec![board(1, "SYN-OLD", Some(true))]), Some("SYN-1"));
        assert_eq!(err(&s)["why"], "new");
        // the master behind the CAN socket is another bank's
        let mut d = good(3650);
        d.master = Some(SerialValue::Set { value: "BAT-B".into(), truncated: false });
        let f = Facts { master: Some("BAT-A".into()), ..known() };
        assert_eq!(err(&run(&mut d, &f, Some("SYN-1")))["error"], "other-master");
        // none of these wrote anything
        assert!(d.written.is_empty());
    }

    #[test]
    fn a_board_listed_at_another_address_too() {
        let (base, edited) = edit(&block(1, 3600), 3650);
        let refs = || facts(vec![board(1, "SYN-1", Some(true)), board(4, "SYN-1", Some(true))]);
        let run = |dev: &mut Bank| write_session(dev, "A", 1, Some("SYN-1"), &refs(), base.clone(), edited.clone(), false);
        // the old place shows another canonical board now: the old entry is gone, the write goes on
        let mut d = good(3650);
        d.strings2.insert(4, Some(raw("SYN-4")));
        let s = run(&mut d);
        assert!(matches!(s.result, Some(Ok(ParamWrite::Written { .. }))));
        assert_eq!(s.gone.iter().map(|g| (g.address, g.id)).collect::<Vec<_>>(), [(4, 104)]);
        // the same board answers there too: a real duplicate
        let mut d = good(3650);
        d.strings2.insert(4, Some(raw("SYN-1")));
        let s = run(&mut d);
        assert_eq!((err(&s)["error"].as_str(), err(&s)["address"].as_u64()), (Some("duplicate"), Some(4)));
        assert!(d.written.is_empty() && s.gone.is_empty());
        // 0x81 or silence there: not checkable, the user marks the entry gone explicitly
        for r in [Some(None), None] {
            let mut d = good(3650);
            if let Some(r) = r {
                d.strings2.insert(4, r);
            }
            let s = run(&mut d);
            let e = err(&s);
            assert_eq!((e["error"].as_str(), e["address"].as_u64(), e["board"].as_i64(), e["at"].as_i64()), (Some("elsewhere"), Some(4), Some(104), Some(5)));
            assert!(d.written.is_empty() && s.gone.is_empty());
        }
    }

    #[test]
    fn a_lost_acknowledgement_is_read_back_never_refused() {
        let mut dev = good(3650);
        dev.write = Some(Err(openbms_transport::Error::Incomplete));
        let (base, edited) = edit(&block(1, 3600), 3650);
        let s = write_session(&mut dev, "A", 1, Some("SYN-1"), &facts(vec![board(1, "SYN-1", Some(true))]), base, edited, false);
        assert!(matches!(s.result, Some(Ok(ParamWrite::Written { unanswered: true, .. }))));
        assert_eq!(kinds(&s), [SnapshotKind::Read, SnapshotKind::Written]);
    }

    #[test]
    fn serials_ask_string_1_only_after_a_string_2() {
        let mut d = Bank::default();
        d.strings2.insert(1, Some(raw("SYN-1")));
        d.strings1.insert(1, raw("BAT-1"));
        d.strings2.insert(2, None);
        let s = read_serials(&mut d, 1).unwrap();
        assert_eq!((s.canonical.as_deref(), &s.battery), (Some("SYN-1"), &SerialValue::Set { value: "BAT-1".into(), truncated: false }));
        // 1.2: 0x81, String 1 is not asked
        d.asked.clear();
        assert_eq!(read_serials(&mut d, 2).unwrap(), Serials { bms: SerialValue::Unavailable, battery: SerialValue::Unavailable, canonical: None });
        assert_eq!(d.asked, [(2, uart1::CMD_STRING2)]);
        // silence: no second wait
        d.asked.clear();
        assert_eq!(read_serials(&mut d, 3).unwrap().bms, SerialValue::NoAnswer);
        assert_eq!(d.asked.len(), 1);
        // String 1 missing: String 2 stays
        let mut d = Bank::default();
        d.strings2.insert(5, Some(raw("SYN-5")));
        let s = read_serials(&mut d, 5).unwrap();
        assert_eq!((s.canonical.as_deref(), s.battery), (Some("SYN-5"), SerialValue::NoAnswer));
    }

    #[test]
    fn reading_keeps_snapshots_only_for_a_strictly_known_board() {
        let refs = vec![board(1, "SYN-1", Some(true)), board(2, "SYN-2", None), board(3, "SYN-3", Some(true)), board(4, "SYN-3", Some(true))];
        assert_eq!(verdict("A", 1, "SYN-1", &refs, &[]), Verdict::Known);
        assert_eq!(verdict("A", 2, "SYN-2", &refs, &[]), Verdict::Unconfirmed(Why::Legacy, None));
        assert_eq!(verdict("A", 3, "SYN-3", &refs, &[]), Verdict::Elsewhere);
        assert_eq!(verdict("A", 5, "SYN-5", &refs, &[]), Verdict::Unconfirmed(Why::New, None));
    }

    #[test]
    fn a_foreign_other_pack_does_not_drop_the_checked_targets_snapshots() {
        let dir = std::env::temp_dir().join(format!("openbms-uart1-keep-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let st = crate::maint_store::Store::open(&dir.join("maintenance.sqlite")).unwrap();
        let a = st.create_installation("A", None, vec![]).unwrap().id;
        let state = AppState::default();
        *state.maint.lock().unwrap() = Some(st);
        crate::new_link(&state, Some(a.clone()));
        let link = link_now(&state);
        bank::begin(&state, link.gen, false, None);
        // pack 2 of the connection belongs to another installation
        let set = |v: &str| SerialValue::Set { value: v.into(), truncated: false };
        bank::after_read(&state, &link, 2, &bank::Identity::Unconfirmed { why: Why::Foreign, other: None }, &set("SYN-B2"), &SerialValue::NoAnswer);
        assert!(bank::foreign(&state, link.gen));
        let session: Session = Session { result: None, serial: Some("SYN-1".into()), snaps: vec![(SnapshotKind::Read, block(1, 3600).block)], ..Default::default() };
        keep(&state, &link, 1, &session);
        let rows = crate::maint::with_store(&state, |s| s.latest_snapshots(&a)).unwrap();
        assert_eq!(rows.iter().map(|r| r.address).collect::<Vec<_>>(), [1]);
        // a session of a connection replaced meanwhile keeps nothing
        crate::new_link(&state, Some(a.clone()));
        keep(&state, &link, 3, &Session::<ParamWrite> { serial: Some("SYN-3".into()), snaps: vec![(SnapshotKind::Read, block(3, 3600).block)], ..Default::default() });
        assert_eq!(crate::maint::with_store(&state, |s| s.latest_snapshots(&a)).unwrap().len(), 1);
    }

    #[test]
    fn marking_gone_needs_the_connections_installation_and_generation() {
        let state = AppState::default();
        crate::new_link(&state, Some("a".into()));
        let gen = link_now(&state).gen;
        assert!(mark_gone(&state, "b", 4, 1, None, gen).unwrap_err().contains("another installation"));
        // a finding of an earlier connection of the same installation
        crate::new_link(&state, Some("a".into()));
        assert_eq!(mark_gone(&state, "a", 4, 1, None, gen).unwrap_err(), crate::LINK_CHANGED);
        // the refusal names its generation; others pass unchanged
        let e: serde_json::Value = serde_json::from_str(&with_gen(elsewhere(&board(4, "SYN-1", Some(true))), 7)).unwrap();
        assert_eq!((e["error"].as_str(), e["gen"].as_u64()), (Some("elsewhere"), Some(7)));
        assert_eq!(with_gen(uart1_refusal("changed"), 7), uart1_refusal("changed"));
    }
}
