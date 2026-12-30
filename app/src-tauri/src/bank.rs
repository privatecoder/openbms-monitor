//! Right bank before writing (design `docs/superpowers/specs/2026-10-15-bank-identity.md`, r2).
//!
//! A board is known by its BMS serial (String 2, 0xA4). `identity` tells for a pack at an address of the connection's
//! installation whether its board is known there, not confirmed yet (new, moved, another installation's), unchecked
//! (no serial to compare) or whether the check failed. Nothing is recorded for an unconfirmed board until the user
//! confirms it (`bank_confirm`); every write reads 0xA4 of its target first (`check_target`) and refuses an unconfirmed
//! board or a failed check.
//!
//! Per connection (link generation) `BankState` keeps the unconfirmed packs. While one of them belongs to another
//! installation (foreign), the connection stores nothing under its installation: `for_link` refuses, the recorder is
//! held, `maint::read_master` keeps no marker state.
//!
//! Data read before the identity is known: on RS485-1/2 the recorder starts held and the endpoint is not linked to the
//! installation yet. `BankState::verdict` decides: a foreign pack holds; a known pack records; only unconfirmed packs
//! (a bank never seen, a new installation) hold until „Übernehmen“; packs without a serial record; a failed read decides
//! nothing, but once the UI's reads of the connection ended (`bank_reads_done`, also with no pack) it records. The first
//! `Record` links the endpoint. Rows polled while held are dropped, not kept pending (simpler, and a few seconds of
//! history are worth less than a wrong installation's); the rows recorded before a later foreign find stay. A parameter
//! read checks 0xA4 first and keeps a snapshot only of a known or unchecked board. On the CAN socket recording and the
//! link run from the start; a pack's BMS serial is read there only where its firmware offers it (EMU1101-EXT, `strict`),
//! and without it a master battery serial of another installation is only a hint (`can_hint`).

use crate::maint_store::{real, SerialPlace, Store};
use crate::notify::Check;
use crate::{link_now, with_link, AppState, Link, FLASHING, LINK_CHANGED};
use openbms_proto::SerialValue;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use tauri::{Emitter, State};

#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Why {
    /// the serial is unknown to every installation
    New,
    /// a board of this installation at another address (DIP changed)
    Moved,
    /// a board or the master serial of another installation, archived ones included
    Foreign,
    /// CAN socket: the board here, recorded before the raw bytes of its serial were checked; confirmed once, the CAN
    /// socket writes to it
    Legacy,
    /// CAN socket: an earlier board of this place, not its current one
    Earlier,
}

/// The other installation of a foreign board.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct Other {
    pub id: String,
    pub name: String,
    pub archived: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Identity {
    Known,
    Unconfirmed { why: Why, other: Option<Other> },
    /// a valid answer without a serial to compare (empty, the placeholder, not offered): writes go ahead with a note
    Unchecked,
    /// no answer or an invalid one: writes are refused
    Failed,
}

/// The identity of a real serial at `address` of installation `inst`, from every place it is known at.
pub fn classify(inst: &str, address: u8, places: &[SerialPlace]) -> Identity {
    if places.iter().any(|p| p.installation == inst && p.address == address) {
        // also when it is known elsewhere too (a copy of the installation imported): copies must not block
        return Identity::Known;
    }
    if places.iter().any(|p| p.installation == inst) {
        return Identity::Unconfirmed { why: Why::Moved, other: None };
    }
    match places.first() {
        Some(p) => Identity::Unconfirmed { why: Why::Foreign, other: Some(Other { id: p.installation.clone(), name: p.name.clone(), archived: p.archived }) },
        None => Identity::Unconfirmed { why: Why::New, other: None },
    }
}

/// The identity of a pack read with BMS serial `read` at `address`, against installation `inst`.
pub fn identity(store: &Store, inst: &str, address: u8, read: &SerialValue) -> Result<Identity, String> {
    match read {
        SerialValue::NoAnswer => Ok(Identity::Failed),
        v => match real(v) {
            Some(s) => Ok(classify(inst, address, &store.serial_places(s)?)),
            None => Ok(Identity::Unchecked),
        },
    }
}

/// CAN socket: what a fresh canonical String 2 (`serial`) says about the board at `address`, strictly
/// (design r5/r7), from the installation's current boards (`refs`, read before the exchange).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Strict {
    pub here: Here,
    /// other places whose current board carries the same serial: a move not cleared yet, or a duplicate
    pub elsewhere: Vec<crate::maint_store::BoardRef>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Here {
    /// the current board here, recorded from canonical raw bytes
    Known,
    /// the current board here, recorded before its raw bytes were checked (`Why::Legacy`)
    Legacy,
    /// not the current board here
    Other,
}

pub fn strict(serial: &str, address: u8, refs: &[crate::maint_store::BoardRef]) -> Strict {
    let here = match refs.iter().find(|r| r.address == address) {
        Some(r) if r.bms_serial == serial => if r.canonical == Some(true) { Here::Known } else { Here::Legacy },
        _ => Here::Other,
    };
    Strict { here, elsewhere: refs.iter().filter(|r| r.address != address && r.bms_serial == serial).cloned().collect() }
}

/// Why a board that is not the current one here is unconfirmed, for „Übernehmen“: from every place its serial is known
/// at (`classify`); known at this address but not current is an earlier board of the place.
pub fn other_why(inst: &str, address: u8, places: &[SerialPlace]) -> (Why, Option<Other>) {
    match classify(inst, address, places) {
        Identity::Unconfirmed { why, other } => (why, other),
        _ => (Why::Earlier, None),
    }
}

/// CAN socket bus: the master's battery serial (Modbus, maybe only its first 22 characters) names another installation
/// only when exactly one installation carries it, that one is not `inst`, and it carries it at address 0. A serial in
/// several installations, or one of `inst`'s own boards, gives no hint. Only a hint, nothing is held.
pub fn can_hint_of(inst: &str, places: &[SerialPlace]) -> Option<Other> {
    let first = places.first()?;
    if places.iter().any(|p| p.installation != first.installation) || first.installation == inst {
        return None;
    }
    places.iter().find(|p| p.address == 0).map(|p| Other { id: p.installation.clone(), name: p.name.clone(), archived: p.archived })
}

pub fn can_hint(store: &Store, inst: &str, battery: &SerialValue) -> Result<Option<Other>, String> {
    let SerialValue::Set { value, truncated } = battery else { return Ok(None) };
    Ok(can_hint_of(inst, &store.battery_places(value, *truncated)?))
}

/// What the UI gets about a pack's identity (serial read, write refusal, "bank-unconfirmed" event).
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct IdentityView {
    /// "known" | "unconfirmed" | "unchecked" | "failed"
    pub kind: &'static str,
    pub address: u8,
    pub serial: Option<String>,
    pub why: Option<Why>,
    pub installation: Option<Other>,
    /// CAN socket bus: a hint only, nothing to confirm
    pub hint: bool,
}

impl IdentityView {
    pub fn of(id: &Identity, address: u8, read: &SerialValue) -> Self {
        let serial = match read {
            SerialValue::Set { value, .. } => Some(value.clone()),
            _ => None,
        };
        let (kind, why, installation) = match id {
            Identity::Known => ("known", None, None),
            Identity::Unconfirmed { why, other } => ("unconfirmed", Some(*why), other.clone()),
            Identity::Unchecked => ("unchecked", None, None),
            Identity::Failed => ("failed", None, None),
        };
        Self { kind, address, serial, why, installation, hint: false }
    }
}

/// An unconfirmed pack of the current connection, with what `board_seen` records once it is confirmed.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Held {
    bms: SerialValue,
    battery: SerialValue,
    why: Why,
}

/// What the connection has learned about a pack.
#[derive(Clone, Debug)]
enum Seen {
    Known,
    Unchecked,
    Failed,
    Unconfirmed(Held),
}

impl Seen {
    fn of(id: &Identity, bms: &SerialValue, battery: &SerialValue) -> Self {
        match id {
            Identity::Known => Seen::Known,
            Identity::Unchecked => Seen::Unchecked,
            Identity::Failed => Seen::Failed,
            Identity::Unconfirmed { why, .. } => Seen::Unconfirmed(Held { bms: bms.clone(), battery: battery.clone(), why: *why }),
        }
    }
}

/// The endpoint of a connection on RS485-1/2, linked to its installation only once the bank is decided.
pub(crate) struct PendingLink {
    pub key: String,
    pub control: crate::maint_store::ControlEndpoint,
}

/// What the connection may do with the installation: record (and link its endpoint), or wait because a pack of another
/// installation is open (`Foreign`), because every pack decided so far is unconfirmed (`Confirm`), or because no read
/// has decided anything yet (`Pending`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Verdict {
    Record,
    Foreign,
    Confirm,
    Pending,
}

/// What one connection (link generation) has learned about its packs. Only `begin` starts a generation; notes and
/// queries about another one change and find nothing.
#[derive(Default)]
pub(crate) struct BankState {
    gen: u64,
    packs: BTreeMap<u8, Seen>,
    /// the UI's serial reads of this connection have ended (`bank_reads_done`)
    reads_done: bool,
    /// RS485-1/2: the recorder and the endpoint link follow the verdict; the CAN socket records from the start
    pack_bus: bool,
    link: Option<PendingLink>,
    /// CAN socket: the master's battery serial read after connecting equals the installation's (`notify.rs`); None:
    /// not read yet
    can_master: Option<bool>,
    /// CAN socket: the master's battery serial was read and differs from the stored one (not merely unknown)
    can_conflict: bool,
    /// unconfirmed packs whose String 2 came as canonical raw bytes: „Übernehmen“ records them with that provenance
    canonical: BTreeMap<u8, bool>,
    /// per pack the String 2 its last decided note was about (None: none read then): the live board state names a
    /// verdict only while it is about the board read last there
    classified: BTreeMap<u8, Option<String>>,
    /// A failed observation of an undecided board is live only. It cannot release an earlier hold.
    failed: BTreeSet<u8>,
    /// CAN socket: the firmware profile found on this connection's endpoint (`profile.rs`); None: not determined
    profile: Option<crate::profile::Profile>,
    /// CAN socket: per pack whether String 2 came over the binary service (true), was refused with 0x81 (false);
    /// missing: not asked or no answer
    uart1: BTreeMap<u8, bool>,
    /// CAN socket: what each pack's own addressed 64/03 showed on this connection (missing: not asked yet)
    live: BTreeMap<u8, openbms_flash::maint::policy::PackFinding>,
    /// per pack the real String 2 its last parameter read showed on this connection: another one means another board,
    /// whose live finding is not the one kept
    boards_read: BTreeMap<u8, String>,
}

impl BankState {
    fn current(&self, gen: u64) -> Option<&Self> {
        (self.gen == gen).then_some(self)
    }

    fn invalidate(&mut self, address: u8) {
        self.classified.remove(&address);
        self.failed.remove(&address);
        self.canonical.remove(&address);
    }

    fn foreign(&self) -> bool {
        self.packs.values().any(|s| matches!(s, Seen::Unconfirmed(h) if h.why == Why::Foreign))
    }

    fn verdict(&self) -> Verdict {
        if self.foreign() {
            return Verdict::Foreign;
        }
        let has = |f: fn(&Seen) -> bool| self.packs.values().any(f);
        if has(|s| matches!(s, Seen::Known)) {
            Verdict::Record
        } else if has(|s| matches!(s, Seen::Unconfirmed(_))) {
            // no known pack at all (an adapter moved to a bank never seen, a new installation): wait for „Übernehmen“
            Verdict::Confirm
        } else if has(|s| matches!(s, Seen::Unchecked)) || self.reads_done {
            // nothing to compare, or every read failed: as before this check existed
            Verdict::Record
        } else {
            Verdict::Pending
        }
    }

    /// What a pack showed. A failed read does not replace what an earlier read decided; a write's check (battery not
    /// read) keeps String 1 of the serial read.
    fn note(&mut self, address: u8, seen: Seen) {
        let seen = match (seen, self.packs.get(&address)) {
            (Seen::Failed, Some(old)) => old.clone(),
            (Seen::Unconfirmed(mut h), Some(Seen::Unconfirmed(old))) if h.battery == SerialValue::NoAnswer => {
                h.battery = old.battery.clone();
                Seen::Unconfirmed(h)
            }
            (s, _) => s,
        };
        self.packs.insert(address, seen);
    }
}

/// A new connection: on RS485-1/2 the recorder waits and `link` is linked once the bank is decided.
pub(crate) fn begin(state: &AppState, gen: u64, pack_bus: bool, link: Option<PendingLink>) {
    if let Ok(mut b) = state.bank.lock() {
        *b = BankState { gen, pack_bus, link, ..Default::default() };
    }
    crate::ai_live_refresh(state, gen);
}

/// What a pack showed on connection `gen`; ignored for any other than the one `begin` started.
#[cfg(test)]
fn note(state: &AppState, gen: u64, address: u8, seen: Seen) {
    note_canonical(state, gen, address, seen, None, None);
}

/// The board token of a String 2 in the live cache (`ai_live::Cache::bound`): the serial itself stays with the bank.
pub(crate) fn board_token(serial: &str) -> u64 {
    openbms_read::policy::fnv(serial.as_bytes())
}

/// `note`, and whether the raw String 2 behind it was canonical (None: leaves what was noted); `read`: the real String 2
/// this very read showed (None: none, or a note that is no read).
fn note_canonical(state: &AppState, gen: u64, address: u8, seen: Seen, canonical: Option<bool>, read: Option<&str>) {
    let failed = matches!(seen, Seen::Failed);
    let known = matches!(seen, Seen::Known);
    let mut bound = false;
    if let Ok(mut b) = state.bank.lock() {
        if b.gen == gen {
            // A delayed classification must not change the newer board's verdict, provenance or binding.
            if read.is_some_and(|s| b.boards_read.get(&address).is_some_and(|last| last != s)) {
                return;
            }
            b.note(address, seen);
            if !failed {
                let read_last = b.boards_read.get(&address).cloned();
                b.classified.insert(address, read_last);
                b.failed.remove(&address);
            } else if !classified_now(&b, address) {
                b.failed.insert(address);
            }
            // a failed read keeps what was decided and changes nothing else, not the provenance either
            if let Some(c) = canonical.filter(|_| !failed) {
                b.canonical.insert(address, c);
            }
            // the live observations follow under the bank lock (bank, then cache): a positive Known of this very read
            // binds them, only while the read's serial is still the board the bank saw last at the address (and on the
            // CAN socket from canonical bytes); every other decided note unbinds; a failed read does neither
            let serial = read.filter(|r| known && b.boards_read.get(&address).map(String::as_str) == Some(*r) && (b.pack_bus || b.canonical.get(&address) == Some(&true)));
            match serial {
                Some(s) => bound = state.ai_live.bound(gen, address, board_token(s)),
                None if !failed => state.ai_live.unbound(gen, address),
                None => {}
            }
        }
    }
    // what was observed on a bound board is stored now (no store lock is held where a pack is noted)
    if bound {
        crate::maint::firmware_flush(state, gen);
    }
    // every identity transition updates the live verdict at once, not only with the next answer
    crate::ai_live_refresh(state, gen);
}

/// The firmware profile of connection `gen` (`profile.rs`); None: not determined or another connection.
pub(crate) fn profile(state: &AppState, gen: u64) -> Option<crate::profile::Profile> {
    state.bank.lock().ok().and_then(|b| b.current(gen).and_then(|b| b.profile.clone()))
}

pub(crate) fn set_profile(state: &AppState, gen: u64, p: crate::profile::Profile) {
    if let Ok(mut b) = state.bank.lock() {
        if b.gen == gen {
            b.profile = Some(p);
        }
    }
}

/// What String 2 over the binary service showed for `address` on connection `gen` (None: no answer, nothing noted).
pub(crate) fn set_uart1(state: &AppState, gen: u64, address: u8, offered: Option<bool>) {
    if let (Ok(mut b), Some(v)) = (state.bank.lock(), offered) {
        if b.gen == gen {
            b.uart1.insert(address, v);
        }
    }
}

/// The live finding of a pack's own 64/03 on connection `gen` (None: not asked on it).
pub(crate) fn live(state: &AppState, gen: u64, address: u8) -> Option<openbms_flash::maint::policy::PackFinding> {
    state.bank.lock().ok().and_then(|b| b.current(gen).and_then(|b| b.live.get(&address).copied()))
}

/// Keep a live finding for connection `gen`; false when that is no longer the current one (nothing kept).
pub(crate) fn set_live(state: &AppState, gen: u64, address: u8, finding: openbms_flash::maint::policy::PackFinding) -> bool {
    match state.bank.lock() {
        Ok(mut b) if b.gen == gen => {
            b.live.insert(address, finding);
            true
        }
        _ => false,
    }
}

/// What a serial read showed of String 2: a real serial, an answer without one (empty, placeholder, not canonical on
/// the CAN socket), or no answer (which decides nothing).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum String2<'a> {
    Real(&'a str),
    Blank,
    NoAnswer,
}

impl<'a> String2<'a> {
    /// A read of String 2 as `SerialValue`: a real serial; no answer or a command the bus does not carry decides
    /// nothing; empty, the placeholder or a truncated value is an answer without a real one.
    pub(crate) fn of(v: &'a SerialValue) -> Self {
        match v {
            SerialValue::NoAnswer | SerialValue::Unavailable => String2::NoAnswer,
            v => real(v).map_or(String2::Blank, String2::Real),
        }
    }
    /// An answer whose canonical String 2 is `canonical` (None: answered, but none real or canonical).
    pub(crate) fn answered(canonical: Option<&'a str>) -> Self {
        canonical.map_or(String2::Blank, String2::Real)
    }
}

/// `String2` owned, carried out of a port session (success or refusal) to the read site that reports it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum String2Read {
    Real(String),
    Blank,
    #[default]
    NoAnswer,
}

impl String2Read {
    pub(crate) fn as_read(&self) -> String2<'_> {
        match self {
            String2Read::Real(s) => String2::Real(s),
            String2Read::Blank => String2::Blank,
            String2Read::NoAnswer => String2::NoAnswer,
        }
    }
    pub(crate) fn real(&self) -> Option<String> {
        match self {
            String2Read::Real(s) => Some(s.clone()),
            _ => None,
        }
    }
    /// A binary String 2 answer (`uart1_serial`): canonical bytes, an answer without them, or none (also 0x81).
    pub(crate) fn of_uart1(r: &openbms_transport::Result<Vec<u8>>) -> Self {
        match r {
            Ok(raw) => openbms_proto::serial::canonical(raw).map_or(String2Read::Blank, String2Read::Real),
            Err(_) => String2Read::NoAnswer,
        }
    }
    /// One RS485 reply gives both the observation and the stricter serial accepted for a write.
    pub(crate) fn ascii_check(r: openbms_transport::Result<(SerialValue, bool)>) -> (Self, Option<String>) {
        let seen = Self::of_ascii(&r);
        let checked = match r {
            Ok((SerialValue::Set { value, truncated: false }, true)) => Some(value),
            _ => None,
        };
        (seen, checked)
    }
    /// An ASCII String 2 answer (`bms_serial_canonical`), as every RS485-1/2 serial read reads it (`String2::of`;
    /// whether the session may use it for a check is its own, stricter question).
    pub(crate) fn of_ascii(r: &openbms_transport::Result<(SerialValue, bool)>) -> Self {
        match r {
            Ok((v, _)) => match String2::of(v) {
                String2::Real(s) => String2Read::Real(s.to_string()),
                String2::Blank => String2Read::Blank,
                String2::NoAnswer => String2Read::NoAnswer,
            },
            Err(_) => String2Read::NoAnswer,
        }
    }
}

/// A second String 2 check inside a write session can see a swap even when the write refuses.
/// Apply it after releasing the port, without starting another exchange.
pub(crate) fn observe_write<T>(state: &AppState, link: &Link, address: u8, session: impl FnOnce(&mut String2Read) -> T) -> T {
    let mut seen = String2Read::NoAnswer;
    let result = session(&mut seen);
    board_read(state, link.gen, address, seen.as_read());
    result
}

/// A real String 2 binds subsequent findings at this address. A finding made before the first serial, or for a
/// different serial, cannot describe the newly identified board. The CAN master's profile follows the same rule.
/// An answer without a real String 2 after a real one is another board too (`forget_board`): whatever answers now
/// starts unbound, and the board returning needs a new binding, also with the serial seen before.
pub(crate) fn board_read(state: &AppState, gen: u64, address: u8, serial: String2) -> bool {
    let s = match serial {
        String2::Real(s) => s,
        String2::Blank => {
            if state.bank.lock().is_ok_and(|b| b.gen == gen && b.boards_read.contains_key(&address)) {
                forget_board(state, gen, address);
            }
            return false;
        }
        String2::NoAnswer => return false,
    };
    let Ok(mut b) = state.bank.lock() else { return false };
    if b.gen != gen {
        return false;
    }
    let previous = b.boards_read.insert(address, s.to_string());
    if previous.as_deref() == Some(s) {
        // the same board: the cache learns its token again if a flash start or the polling set had dropped it
        state.ai_live.board_known(gen, address, board_token(s));
        return false;
    }
    // the live cache follows (lock order bank, then cache): the first real String 2 keeps what was seen before it
    // unbound, another one ends the old board's observations
    b.invalidate(address);
    publish_live(state, &b, gen, Some(crate::ai_live::BoardChange { address, first: previous.is_none(), token: Some(board_token(s)) }));
    let had_live = b.live.remove(&address).is_some();
    let reset = b.profile.as_ref()
        .filter(|p| address == 0 && p.bus == openbms_transport::Bus::CanSocketBus && !matches!(p.master, openbms_flash::maint::policy::Master::Unknown))
        .map(|p| crate::profile::of(&p.endpoint, p.bus, None));
    if let Some(p) = &reset {
        b.profile = Some(p.clone());
    }
    drop(b);
    // A failed probe can leave the replacement unidentified. Remove the previous board's flags from the UI as well.
    if let Some(app) = state.app.get() {
        if had_live {
            let unknown = openbms_flash::maint::policy::PackFinding::Undecided;
            let _ = app.emit("pack-probe", crate::profile::probe_view(gen, address, &unknown));
        }
        if let Some(p) = &reset {
            let _ = app.emit("firmware-profile", crate::profile::view(gen, p));
        }
    }
    previous.is_some() || had_live || reset.is_some()
}

/// Per address of connection `gen`, the String 2 its serial read showed where the pack is known here (on the CAN socket
/// only from canonical raw bytes): what a live observation may be stored under (`maint::firmware_flush`). Handed to `f`
/// while the bank lock is held (bank, then cache: `f` may copy the cache), so serials and cache state are one picture.
pub(crate) fn with_bound_serials<T>(state: &AppState, gen: u64, f: impl FnOnce(&BTreeMap<u8, String>) -> T) -> T {
    let b = state.bank.lock();
    let serials: BTreeMap<u8, String> = match b.as_ref().ok().and_then(|b| b.current(gen)) {
        Some(b) => b
            .boards_read
            .iter()
            .filter(|(a, _)| matches!(b.packs.get(a), Some(Seen::Known)) && (b.pack_bus || b.canonical.get(a) == Some(&true)))
            .map(|(a, s)| (*a, s.clone()))
            .collect(),
        None => BTreeMap::new(),
    };
    f(&serials)
}

pub(crate) fn board_matches(state: &AppState, gen: u64, address: u8, serial: &str) -> bool {
    state.bank.lock().is_ok_and(|b| b.current(gen).and_then(|b| b.boards_read.get(&address)).is_some_and(|s| s == serial))
}

/// A board without a serial of its own answers at `address`: the serial last read there and the finding bound to it no
/// longer describe what answers now, so both go; the next real serial read there starts ownerless and gets its own proof
/// (`board_read`), also when it is the serial seen before.
pub(crate) fn forget_board(state: &AppState, gen: u64, address: u8) {
    if let Ok(mut b) = state.bank.lock() {
        if b.gen == gen {
            b.boards_read.remove(&address);
            b.live.remove(&address);
            // the same serial returning later is not this decision again
            b.invalidate(address);
            publish_live(state, &b, gen, Some(crate::ai_live::BoardChange { address, first: false, token: None }));
        }
    }
}

/// A flash of the pack begins: its live finding of this connection no longer holds.
pub(crate) fn clear_live(state: &AppState, gen: u64, address: u8) {
    if let Ok(mut b) = state.bank.lock() {
        if b.gen == gen {
            b.live.remove(&address);
            // the image changes: what is known of the board goes, until a serial read names it again
            state.ai_live.board_changed(gen, address, false, None);
        }
    }
}

pub(crate) fn lives(state: &AppState, gen: u64) -> Vec<(u8, openbms_flash::maint::policy::PackFinding)> {
    state.bank.lock().ok().and_then(|b| b.current(gen).map(|b| b.live.iter().map(|(a, f)| (*a, *f)).collect())).unwrap_or_default()
}

pub(crate) fn uart1_of(state: &AppState, gen: u64, address: u8) -> Option<bool> {
    state.bank.lock().ok().and_then(|b| b.current(gen).and_then(|b| b.uart1.get(&address).copied()))
}

/// A pack of another installation is unconfirmed on connection `gen`: nothing is stored for it.
pub(crate) fn foreign(state: &AppState, gen: u64) -> bool {
    state.bank.lock().map(|b| b.current(gen).is_some_and(|b| b.foreign())).unwrap_or(true)
}

/// What the live snapshot for the MCP server says about connection `gen`'s bank, for the packs it polls (`packs`: the
/// polling set, or the packs a feed sent). On RS485-1/2: foreign while a pack of another installation is open;
/// confirmed only once the UI's identity reads ended and every one of these packs is a board known here; else
/// unconfirmed. On the CAN socket and a feed (no BMS serial visible): unverifiable, foreign only on a positive conflict
/// (the master's battery serial differs from the one stored), never for missing evidence.
/// The bank's decision at `address` is about the board read last there (its String 2, or none read).
fn classified_now(b: &BankState, address: u8) -> bool {
    b.classified.get(&address).is_some_and(|c| c.as_ref() == b.boards_read.get(&address))
}

fn verdict_of(b: &BankState, gen: u64, packs: &[u8]) -> openbms_read::live::Bank {
    use openbms_read::live::Bank;
    match b.current(gen) {
        None => Bank::Unconfirmed,
        // a pack of another installation, on either bus (on the CAN socket identified by its String 2 over the binary
        // service), or a master serial of another installation / a stored one that differs
        Some(b) if b.foreign() || (!b.pack_bus && b.can_conflict) => Bank::Foreign,
        Some(b) if b.pack_bus => {
            // every pack known, each by a decision about the board read last there (a swap needs its own)
            if b.reads_done && !packs.is_empty() && packs.iter().all(|a| matches!(b.packs.get(a), Some(Seen::Known)) && classified_now(b, *a)) {
                Bank::Confirmed
            } else {
                Bank::Unconfirmed
            }
        }
        Some(_) => Bank::Unverifiable,
    }
}

/// Compute and publish the live verdict of connection `gen` while holding the bank lock (bank → cache, the cache never
/// takes the bank lock): two refreshes cannot publish out of order, and a verdict for an older set of packs is dropped.
pub(crate) fn refresh_live(state: &AppState, gen: u64) {
    let Ok(b) = state.bank.lock() else { return };
    publish_live(state, &b, gen, None);
}

/// Bank → cache. A snapshot only takes the cache lock, so the change and its verdict share one write.
fn publish_live(state: &AppState, b: &BankState, gen: u64, change: Option<crate::ai_live::BoardChange>) {
    let Some((packs, rev)) = state.ai_live.packs_of(gen) else { return };
    let v = verdict_of(b, gen, &packs);
    // with the notification status as the settings show it (`notify_status`, the same rules) and the board states
    state.ai_live.bank_publish(gen, rev, change, v, (unchecked_can(b, gen), confirmed_none(b, gen)), board_states(b, gen));
}

/// What the bank decided about each board of connection `gen`, without its serial (`openbms_read::live::BoardLive`).
fn board_states(b: &BankState, gen: u64) -> BTreeMap<u8, openbms_read::live::BoardLive> {
    let Some(b) = b.current(gen) else { return BTreeMap::new() };
    b.packs
        .iter()
        .filter_map(|(a, seen)| {
            if b.failed.contains(a) {
                Some((a, &Seen::Failed))
            } else {
                classified_now(b, *a).then_some((a, seen))
            }
        })
        .map(|(a, seen)| {
            let (verdict, why) = match seen {
                Seen::Known => ("known", None),
                Seen::Unchecked => ("unchecked", None),
                Seen::Failed => ("failed", None),
                Seen::Unconfirmed(h) => ("unconfirmed", Some(match h.why {
                    Why::New => "new",
                    Why::Moved => "moved",
                    Why::Foreign => "foreign",
                    Why::Legacy => "legacy",
                    Why::Earlier => "earlier",
                })),
            };
            let serial_state = if b.boards_read.contains_key(a) { "real" } else { "none" };
            (*a, openbms_read::live::BoardLive { verdict, why, serial_state, canonical: b.canonical.get(a).copied() })
        })
        .collect()
}

/// The CAN socket's master battery serial differs from the one stored for the installation (a positive conflict).
pub(crate) fn can_master_conflict(state: &AppState, gen: u64, conflict: bool) {
    if let Ok(mut b) = state.bank.lock() {
        if b.gen == gen && !b.pack_bus {
            b.can_conflict = conflict;
        }
    }
    crate::ai_live_refresh(state, gen);
}

/// The pack at `address` is unconfirmed on connection `gen`.
pub(crate) fn unconfirmed(state: &AppState, gen: u64, address: u8) -> bool {
    state.bank.lock().map(|b| b.current(gen).is_some_and(|b| matches!(b.packs.get(&address), Some(Seen::Unconfirmed(_))))).unwrap_or(true)
}

/// Whether answers of `address` on connection `gen` may raise a notification: on RS485-1/2 only a pack whose board is
/// known here, and none while a pack of another installation is open (an unconfirmed board forgets what was notified
/// for its place); on the CAN socket (no per-pack check) every pack once the master's battery serial matched the
/// installation's.
pub(crate) fn notify_check(state: &AppState, gen: u64, address: u8) -> Check {
    let Ok(b) = state.bank.lock() else { return Check::Waiting };
    match b.current(gen) {
        Some(b) if b.pack_bus => match b.packs.get(&address) {
            Some(Seen::Unconfirmed(_)) => Check::Unconfirmed,
            Some(Seen::Known) if classified_now(b, address) && !b.foreign() => Check::Confirmed,
            _ => Check::Waiting,
        },
        Some(b) if b.can_master == Some(true) => Check::Confirmed,
        _ => Check::Waiting,
    }
}

/// The master's battery serial read on the CAN socket connection `gen` matched the installation's or not.
pub(crate) fn can_master_read(state: &AppState, gen: u64, matched: bool) {
    if let Ok(mut b) = state.bank.lock() {
        if b.gen == gen && !b.pack_bus {
            b.can_master = Some(matched);
        }
    }
    crate::ai_live_refresh(state, gen);
}

/// Connection `gen` is on the CAN socket and its master's battery serial has not been read yet (the poll thread asks).
pub(crate) fn can_master_unread(state: &AppState, gen: u64) -> bool {
    state.bank.lock().is_ok_and(|b| b.current(gen).is_some_and(|b| !b.pack_bus && b.can_master.is_none()))
}

/// Connection `gen` is on the CAN socket and its master has not matched (yet): notifications are off for it.
pub(crate) fn can_unchecked(state: &AppState, gen: u64) -> bool {
    state.bank.lock().is_ok_and(|b| unchecked_can(&b, gen))
}

fn unchecked_can(b: &BankState, gen: u64) -> bool {
    b.current(gen).is_some_and(|b| !b.pack_bus && b.can_master != Some(true))
}

/// Connection `gen` is on RS485-1/2 and no pack is confirmed for notifications (yet).
pub(crate) fn none_confirmed(state: &AppState, gen: u64) -> bool {
    state.bank.lock().is_ok_and(|b| confirmed_none(&b, gen))
}

fn confirmed_none(b: &BankState, gen: u64) -> bool {
    b.current(gen).is_some_and(|b| b.pack_bus && (b.foreign() || !b.packs.iter().any(|(a, s)| matches!(s, Seen::Known) && classified_now(b, *a))))
}

/// Apply the verdict of `link`'s connection: the recorder waits unless it may record; the first `Record` links the
/// endpoint to the installation (event "bank-linked" with its name). Never while another connection is current.
fn settle(state: &AppState, link: &Link) {
    let (v, pending) = {
        let Ok(mut b) = state.bank.lock() else { return };
        if b.gen != link.gen || !b.pack_bus {
            return;
        }
        let v = b.verdict();
        (v, if v == Verdict::Record { b.link.take() } else { None })
    };
    if link_now(state).gen != link.gen {
        return;
    }
    if let Ok(mut h) = state.history.lock() {
        h.hold_for(match v {
            Verdict::Record => None,
            Verdict::Foreign => Some("foreign"),
            Verdict::Confirm => Some("confirm"),
            Verdict::Pending => Some("pending"),
        });
    }
    if let (Some(p), Some(inst)) = (pending, link.installation.as_deref()) {
        match crate::maint::with_store(state, |s| {
            let linked = s.link_connection(inst, &p.key, p.control.clone(), false, crate::history::now_ms())?;
            Ok((linked, s.installation(inst)?.name))
        }) {
            Ok((true, name)) => {
                if let Some(app) = state.app.get() {
                    let _ = app.emit("bank-linked", name);
                }
            }
            Ok(_) => {}
            Err(e) => {
                // kept for the next settle (the next read, check or confirmation)
                eprintln!("link: {e:?}");
                if let Ok(mut b) = state.bank.lock() {
                    if b.gen == link.gen && b.link.is_none() {
                        b.link = Some(p);
                    }
                }
            }
        }
    }
}

/// A serial read of the monitor (`serial_numbers`) classified; the recorder and the endpoint link follow. Without the
/// raw bytes' provenance (`after_read_canonical` has it).
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn after_read(state: &AppState, link: &Link, address: u8, id: &Identity, bms: &SerialValue, battery: &SerialValue) {
    after_read_canonical(state, link, address, id, bms, battery, false);
}

/// `after_read`, with the provenance of the raw String 2 (`serial::canonical`) for „Übernehmen“.
pub(crate) fn after_read_canonical(state: &AppState, link: &Link, address: u8, id: &Identity, bms: &SerialValue, battery: &SerialValue, canonical: bool) {
    note_canonical(state, link.gen, address, Seen::of(id, bms, battery), Some(canonical), real(bms));
    settle(state, link);
}

/// CAN socket: a pack whose fresh canonical String 2 `serial` is the installation's current board at this place
/// (strictly known).
pub(crate) fn uart1_known(state: &AppState, link: &Link, address: u8, serial: &str) {
    note_canonical(state, link.gen, address, Seen::Known, Some(true), Some(serial));
}

/// Whether something about the board at `address` may be kept from connection `gen`'s poll answers (a hard-stop
/// sighting): on RS485-1/2 unless the pack is unconfirmed; on the CAN socket only once the bank is positively this
/// installation's (the master's battery serial matched) and the pack there is neither unconfirmed nor foreign. Original
/// firmware shows no per-pack serial there: a slave board swapped at an address cannot be told apart (residual risk).
pub(crate) fn board_storable(state: &AppState, gen: u64, address: u8) -> bool {
    state.bank.lock().is_ok_and(|b| {
        b.current(gen).is_some_and(|b| {
            if b.pack_bus {
                !matches!(b.packs.get(&address), Some(Seen::Unconfirmed(_)))
            } else {
                b.can_master == Some(true) && !b.foreign() && !matches!(b.packs.get(&address), Some(Seen::Unconfirmed(_)))
            }
        })
    })
}

/// CAN socket: a pack whose fresh canonical String 2 is not (yet) one the CAN socket may write to (a new, moved or
/// foreign board, an earlier one of this place, or the board here recorded before its raw bytes were checked). Noted as
/// unconfirmed with that serial, so „Übernehmen“ records it (provenance included); the sidebar line comes with the event.
pub(crate) fn uart1_unconfirmed(state: &AppState, link: &Link, address: u8, serial: &str, battery: &SerialValue, why: Why, other: Option<Other>) -> IdentityView {
    let bms = SerialValue::Set { value: serial.into(), truncated: false };
    let id = Identity::Unconfirmed { why, other };
    note_canonical(state, link.gen, address, Seen::of(&id, &bms, battery), Some(true), Some(serial));
    let view = IdentityView::of(&id, address, &bms);
    if let Some(app) = state.app.get() {
        let _ = app.emit("bank-unconfirmed", &view);
    }
    view
}

/// The UI's serial reads of connection `gen` have ended (also when it found no pack or every read failed): a bank
/// where nothing could be decided records as before.
#[tauri::command]
pub async fn bank_reads_done(state: State<'_, AppState>, gen: u64) -> Result<(), String> {
    reads_done(&state, gen);
    Ok(())
}

fn reads_done(state: &AppState, gen: u64) {
    let link = link_now(state);
    if link.gen != gen {
        return;
    }
    if let Ok(mut b) = state.bank.lock() {
        if b.gen != gen {
            return;
        }
        b.reads_done = true;
    }
    settle(state, &link);
    crate::ai_live_refresh(state, gen);
}

/// The refusal of a write to a pack that is not confirmed, or whose check failed, as JSON for the UI (`bankRefusal`
/// in control.ts): `{"kind":"bank","state":"unconfirmed"|"failed","address":…,…}`.
pub fn refusal(v: &IdentityView, error: Option<&str>) -> String {
    let mut j = serde_json::json!({ "kind": "bank", "state": v.kind, "address": v.address });
    if v.kind == "unconfirmed" {
        j["why"] = serde_json::json!(v.why);
        j["serial"] = serde_json::json!(v.serial);
        j["installation"] = serde_json::json!(v.installation);
    }
    if let Some(e) = error {
        j["error"] = serde_json::json!(e);
    }
    j.to_string()
}

/// `code`: "no-answer" | "connection" | "store" | "no-installation" (the UI words it).
fn failed(address: u8, code: &str) -> String {
    refusal(&IdentityView::of(&Identity::Failed, address, &SerialValue::NoAnswer), Some(code))
}

/// What the check before a write found: `unchecked` (no serial to compare, the UI says so) and the String 2 read.
pub(crate) struct Checked {
    pub unchecked: bool,
    pub read: SerialValue,
}

/// Read 0xA4 of `address` on `link`'s connection and classify it; what it decides is noted for the connection (an
/// unconfirmed pack also reaches the sidebar). Errors: a changed connection or a flash as they are, else a bank
/// refusal of state "failed".
pub(crate) fn check(state: &AppState, link: &Link, address: u8) -> Result<(Identity, SerialValue), String> {
    let inst = link.installation.as_deref().ok_or_else(|| failed(address, "no-installation"))?;
    let (read, canonical) = match with_link(&state.conn, &state.flashing, &state.link, link, |c| c.bms_serial_canonical(address)) {
        Ok(v) => v,
        // the connection changed, a flash took it, or the bus rule sent nothing: that error, not a bank refusal
        Err(e) if e == LINK_CHANGED || e == FLASHING || crate::is_bus_refusal(&e) => return Err(e),
        Err(e) => {
            eprintln!("bank check {address}: {e}");
            return Err(failed(address, "connection"));
        }
    };
    crate::profile::observe_board(state, link, address, String2::of(&read));
    let id = crate::maint::with_store(state, |s| identity(s, inst, address, &read)).map_err(|e| {
        eprintln!("bank check {address}: {e:?}");
        failed(address, "store")
    })?;
    if id != Identity::Failed {
        note_canonical(state, link.gen, address, Seen::of(&id, &read, &SerialValue::NoAnswer), Some(canonical), real(&read));
        settle(state, link);
    }
    if matches!(id, Identity::Unconfirmed { .. }) {
        if let Some(app) = state.app.get() {
            let _ = app.emit("bank-unconfirmed", &IdentityView::of(&id, address, &read));
        }
    }
    Ok((id, read))
}

/// A parameter read keeps its snapshot only for a pack whose board is known or has no serial to compare.
pub(crate) fn snapshot_allowed(checked: &Result<(Identity, SerialValue), String>) -> bool {
    matches!(checked, Ok((Identity::Known | Identity::Unchecked, _)))
}

/// The first step of every write, inside its pack reservation and on its connection: read 0xA4 of the target and
/// classify it. Known and unchecked go on; unconfirmed and a failed check refuse, nothing is written.
pub(crate) fn check_target(state: &AppState, link: &Link, address: u8) -> Result<Checked, String> {
    let (id, read) = check(state, link, address)?;
    match id {
        Identity::Known => Ok(Checked { unchecked: false, read }),
        Identity::Unchecked => Ok(Checked { unchecked: true, read }),
        Identity::Failed => Err(failed(address, "no-answer")),
        Identity::Unconfirmed { .. } => Err(refusal(&IdentityView::of(&id, address, &read), None)),
    }
}

/// A write's result and whether its target could not be checked (no serial), for the note in the UI.
#[derive(Serialize, Debug)]
pub struct Written<T> {
    pub value: T,
    pub unchecked: bool,
}

/// „Übernehmen“: the listed unconfirmed packs of the current connection belong to `installation`. Each is recorded as
/// seen there (`board_seen`: a new board, a moved one at its new place; another installation keeps its history), and
/// leaves the unconfirmed set. Returns the addresses recorded.
#[tauri::command]
pub async fn bank_confirm(state: State<'_, AppState>, installation: String, addresses: Vec<u8>) -> Result<Vec<u8>, String> {
    confirm(&state, &installation, &addresses)
}

fn confirm(state: &AppState, installation: &str, addresses: &[u8]) -> Result<Vec<u8>, String> {
    let link = link_now(state);
    if link.installation.as_deref() != Some(installation) {
        return Err("the connection belongs to another installation than the one chosen; connect again".into());
    }
    let held = pending_confirmations(state, link.gen, addresses)?;
    if held.is_empty() {
        return Ok(vec![]);
    }
    confirm_held(state, &link, installation, &held)
}

fn pending_confirmations(state: &AppState, gen: u64, addresses: &[u8]) -> Result<Vec<(u8, Held, bool)>, String> {
    let b = state.bank.lock().map_err(|e| e.to_string())?;
    let Some(b) = b.current(gen) else { return Ok(vec![]) };
    Ok(addresses.iter().filter_map(|a| match b.packs.get(a) {
        Some(Seen::Unconfirmed(h)) if classified_now(b, *a) => Some((*a, h.clone(), b.canonical.get(a).copied().unwrap_or(false))),
        _ => None,
    }).collect())
}

fn confirm_held(state: &AppState, link: &Link, installation: &str, held: &[(u8, Held, bool)]) -> Result<Vec<u8>, String> {
    let now = crate::history::now_ms();
    let mut done = vec![];
    let mut bound = false;
    // Wait for the store without the bank lock. Then keep the decision stable through the per-pack
    // transaction and its promotion (store → bank → cache). Flush only after releasing both locks.
    let r = crate::maint::with_store(state, |s| {
        for (a, h, canonical) in held {
            let Some(serial) = real(&h.bms) else { continue };
            let mut b = state.bank.lock().map_err(|e| e.to_string())?;
            if b.gen != link.gen || link_now(state) != *link
                || !classified_now(&b, *a)
                || !matches!(b.packs.get(a), Some(Seen::Unconfirmed(current)) if current == h)
                || b.canonical.get(a).copied().unwrap_or(false) != *canonical
                || b.boards_read.get(a).map(String::as_str) != Some(serial)
            {
                continue;
            }
            s.board_seen_canonical(installation, *a, &h.bms, &h.battery, *canonical, now)?;
            if *canonical {
                s.confirm_canonical(installation, *a, serial)?;
            }
            b.note(*a, Seen::Known);
            if b.pack_bus || *canonical {
                bound |= state.ai_live.bound(link.gen, *a, board_token(serial));
            }
            done.push(*a);
        }
        Ok(())
    });
    if bound {
        crate::maint::firmware_flush(state, link.gen);
    }
    settle(state, link);
    crate::ai_live_refresh(state, link.gen);
    r.map_err(|e| format!("{e:?}"))?;
    Ok(done)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("openbms-bank-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("maintenance.sqlite")
    }

    fn set(v: &str) -> SerialValue {
        SerialValue::Set { value: v.into(), truncated: false }
    }

    const NONE: SerialValue = SerialValue::NoAnswer;

    fn unconf(why: Why, other: Option<&str>) -> Identity {
        Identity::Unconfirmed { why, other: other.map(|n| Other { id: String::new(), name: n.into(), archived: false }) }
    }

    /// The identity with the other installation's id blanked, so tests compare names.
    fn id(s: &Store, inst: &str, address: u8, read: &SerialValue) -> Identity {
        match identity(s, inst, address, read).unwrap() {
            Identity::Unconfirmed { why, other } => Identity::Unconfirmed { why, other: other.map(|o| Other { id: String::new(), ..o }) },
            i => i,
        }
    }

    fn board_ref(address: u8, serial: &str, canonical: Option<bool>) -> crate::maint_store::BoardRef {
        crate::maint_store::BoardRef { address, id: i64::from(address) + 100, bms_serial: serial.into(), aliases: vec![], canonical, current_at: Some(1) }
    }

    #[test]
    fn the_can_socket_writes_only_to_the_current_canonically_recorded_board() {
        let refs = [board_ref(1, "SYN-1", Some(true)), board_ref(2, "SYN-2", None), board_ref(3, "SYN-3", Some(false)), board_ref(4, "SYN-1", Some(true))];
        let s = strict("SYN-1", 1, &refs);
        assert_eq!(s.here, Here::Known);
        // (d): the same serial is the current board at address 4 too
        assert_eq!(s.elsewhere.iter().map(|r| r.address).collect::<Vec<_>>(), [4]);
        assert_eq!(strict("SYN-2", 2, &refs), Strict { here: Here::Legacy, elsewhere: vec![] }, "recorded before provenance");
        assert_eq!(strict("SYN-3", 3, &refs).here, Here::Legacy, "recorded from raw bytes that were not canonical");
        assert_eq!(strict("SYN-9", 1, &refs).here, Here::Other, "another board here");
        assert_eq!(strict("SYN-2", 5, &refs), Strict { here: Here::Other, elsewhere: vec![refs[1].clone()] }, "moved");
    }

    #[test]
    fn why_a_board_that_is_not_current_here_is_unconfirmed() {
        let s = Store::open(&temp("why")).unwrap();
        let a = s.create_installation("A", None, vec![]).unwrap().id;
        s.board_seen(&a, 2, &set("SYN-OLD"), &NONE, 1).unwrap();
        s.board_seen(&a, 2, &set("SYN-NOW"), &NONE, 2).unwrap();
        assert_eq!(other_why(&a, 2, &s.serial_places("SYN-OLD").unwrap()), (Why::Earlier, None));
        assert_eq!(other_why(&a, 3, &s.serial_places("SYN-NOW").unwrap()), (Why::Moved, None));
        assert_eq!(other_why(&a, 3, &s.serial_places("SYN-NEW").unwrap()), (Why::New, None));
    }

    #[test]
    fn a_stale_confirmation_preserves_the_new_verdict_binding_and_store() {
        use openbms_read::policy::{Policy, Scope};
        let store = Store::open(&temp("stale-confirm")).unwrap();
        let inst = store.create_installation("A", None, vec![]).unwrap().id;
        store.board_seen(&inst, 2, &set("SYN-B"), &NONE, 1).unwrap();
        let state = state_with(store, &inst);
        let link = link_now(&state);
        begin(&state, link.gen, true, None);
        state.ai_live.roster(link.gen, &[2]);
        reads_done(&state, link.gen);
        let policy = Policy { enabled: true, scope: Scope::Only { installations: [inst.clone()].into() }, ..Default::default() };
        for (serial, decision, visible) in [("SYN-B", Identity::Known, true), ("SYN-C", unconf(Why::Foreign, None), false)] {
            board_read(&state, link.gen, 2, String2::Real("SYN-A"));
            after_read_canonical(&state, &link, 2, &unconf(Why::New, None), &set("SYN-A"), &NONE, true);
            let held = pending_confirmations(&state, link.gen, &[2]).unwrap();
            assert_eq!(held.len(), 1);
            board_read(&state, link.gen, 2, String2::Real(serial));
            after_read(&state, &link, 2, &decision, &set(serial), &NONE);
            assert!(confirm_held(&state, &link, &inst, &held).unwrap().is_empty());
            let g = state.ai_live.copy();
            assert_eq!(g.meta[&2].board.bound.is_some(), visible);
            assert_eq!(foreign(&state, link.gen), !visible);
            assert_eq!(openbms_read::live::snapshot(&g, &policy, std::time::Instant::now())["live"], if visible { "ok" } else { "out_of_scope" });
            assert_eq!(crate::maint::with_store(&state, |s| s.current_board(&inst, 2)).unwrap().unwrap().bms_serial, "SYN-B");
        }
    }

    #[test]
    fn confirming_a_canonical_read_records_its_provenance_also_for_an_old_row() {
        let s = Store::open(&temp("confirm-canonical")).unwrap();
        let a = s.create_installation("A", None, vec![]).unwrap().id;
        // recorded before provenance was known
        s.board_seen(&a, 1, &set("SYN-A1"), &NONE, 1).unwrap();
        let state = AppState::default();
        *state.maint.lock().unwrap() = Some(s);
        crate::new_link(&state, Some(a.clone()));
        let link = link_now(&state);
        begin(&state, link.gen, false, None);
        for (address, serial) in [(1, "SYN-A1"), (5, "SYN-N5"), (6, "SYN-N6")] {
            board_read(&state, link.gen, address, String2::Real(serial));
        }
        let v = uart1_unconfirmed(&state, &link, 1, "SYN-A1", &set("BAT-1"), Why::Legacy, None);
        assert_eq!((v.kind, v.why), ("unconfirmed", Some(Why::Legacy)));
        assert!(unconfirmed(&state, link.gen, 1));
        // a new board read canonically on the CAN socket, and one from RS485-1/2 without canonical bytes
        uart1_unconfirmed(&state, &link, 5, "SYN-N5", &NONE, Why::New, None);
        after_read(&state, &link, 6, &Identity::Unconfirmed { why: Why::New, other: None }, &set("SYN-N6"), &NONE);
        assert_eq!(confirm(&state, &a, &[1, 5, 6]).unwrap(), vec![1, 5, 6]);
        let refs = crate::maint::with_store(&state, |s| s.current_refs(&a)).unwrap();
        let canon = |adr: u8| refs.iter().find(|r| r.address == adr).and_then(|r| r.canonical);
        assert_eq!((canon(1), canon(5), canon(6)), (Some(true), Some(true), Some(false)));
        assert_eq!(strict("SYN-A1", 1, &refs).here, Here::Known);
        assert!(!unconfirmed(&state, link.gen, 1));
    }

    #[test]
    fn every_case_of_a_pack_against_the_installation() {
        let s = Store::open(&temp("cases")).unwrap();
        let a = s.create_installation("A", None, vec![]).unwrap().id;
        let b = s.create_installation("B", None, vec![]).unwrap().id;
        s.board_seen(&a, 2, &set("SYN-A2"), &NONE, 1).unwrap();
        s.board_seen(&b, 4, &set("SYN-B4"), &NONE, 1).unwrap();
        // known at its place, also an earlier board there and a serial the app wrote over
        assert_eq!(id(&s, &a, 2, &set("SYN-A2")), Identity::Known);
        s.board_seen(&a, 2, &set("SYN-A2X"), &NONE, 2).unwrap();
        assert_eq!(id(&s, &a, 2, &set("SYN-A2")), Identity::Known, "an earlier board at the place");
        s.board_written(&a, 2, &set("SYN-A2X"), &set("SYN-A2Y"), 3).unwrap();
        assert_eq!(id(&s, &a, 2, &set("SYN-A2X")), Identity::Known, "an alias");
        // new: unknown to every installation
        assert_eq!(id(&s, &a, 3, &set("SYN-NEW")), unconf(Why::New, None));
        // moved: a board of A at another address
        assert_eq!(id(&s, &a, 5, &set("SYN-A2Y")), unconf(Why::Moved, None));
        // foreign: a board of B
        assert_eq!(id(&s, &a, 4, &set("SYN-B4")), unconf(Why::Foreign, Some("B")));
        // placeholder, empty, not offered, cut: unchecked; silence: failed
        for v in [SerialValue::Placeholder { value: "EMU110110S-XXXX".into() }, SerialValue::Empty, SerialValue::Unavailable, SerialValue::Set { value: "SYN-A2Y".into(), truncated: true }] {
            assert_eq!(id(&s, &a, 2, &v), Identity::Unchecked, "{v:?}");
        }
        assert_eq!(id(&s, &a, 2, &NONE), Identity::Failed);
    }

    #[test]
    fn the_master_serial_identifies_address_0() {
        let s = Store::open(&temp("master")).unwrap();
        let a = s.create_installation("A", None, vec![]).unwrap().id;
        let b = s.create_installation("B", None, vec![]).unwrap().id;
        s.set_master_serial(&a, "SYN-MA", 1).unwrap();
        s.set_master_serial(&b, "SYN-MB", 1).unwrap();
        assert_eq!(id(&s, &a, 0, &set("SYN-MA")), Identity::Known);
        // another installation's master, without any board row there: foreign, never „new“
        assert_eq!(id(&s, &a, 0, &set("SYN-MB")), unconf(Why::Foreign, Some("B")));
        // A's master at another address: moved
        assert_eq!(id(&s, &a, 3, &set("SYN-MA")), unconf(Why::Moved, None));
    }

    #[test]
    fn archived_installations_count_and_copies_do_not_block() {
        let s = Store::open(&temp("archived")).unwrap();
        let a = s.create_installation("A", None, vec![]).unwrap().id;
        let old = s.create_installation("Old", None, vec![]).unwrap().id;
        s.board_seen(&old, 1, &set("SYN-O1"), &NONE, 1).unwrap();
        s.set_archived(&old, true).unwrap();
        let o = identity(&s, &a, 1, &set("SYN-O1")).unwrap();
        assert_eq!(o, Identity::Unconfirmed { why: Why::Foreign, other: Some(Other { id: old.clone(), name: "Old".into(), archived: true }) });
        // a board known at the place in A and also elsewhere (an imported copy): known
        s.board_seen(&a, 1, &set("SYN-O1"), &NONE, 2).unwrap();
        assert_eq!(id(&s, &a, 1, &set("SYN-O1")), Identity::Known);
        // a board of A at another address and of another installation: moved (this installation first)
        assert_eq!(id(&s, &a, 6, &set("SYN-O1")), unconf(Why::Moved, None));
    }

    #[test]
    fn active_installations_are_named_before_archived_ones() {
        let s = Store::open(&temp("order")).unwrap();
        let a = s.create_installation("A", None, vec![]).unwrap().id;
        let x = s.create_installation("X", None, vec![]).unwrap().id;
        let y = s.create_installation("Y", None, vec![]).unwrap().id;
        s.board_seen(&x, 1, &set("SYN-1"), &NONE, 1).unwrap();
        s.board_seen(&y, 1, &set("SYN-1"), &NONE, 1).unwrap();
        s.set_archived(&x, true).unwrap();
        assert_eq!(id(&s, &a, 1, &set("SYN-1")), unconf(Why::Foreign, Some("Y")));
    }

    #[test]
    fn the_can_hint_compares_the_masters_battery_serial() {
        let s = Store::open(&temp("can")).unwrap();
        let a = s.create_installation("A", None, vec![]).unwrap().id;
        let b = s.create_installation("B", None, vec![]).unwrap().id;
        s.board_seen(&b, 0, &set("SYN-B0"), &set("BAT-B0-0123456789-ABCDEFGH"), 1).unwrap();
        let cut = SerialValue::Set { value: "BAT-B0-0123456789-ABCD".into(), truncated: true };
        assert_eq!(can_hint(&s, &a, &cut).unwrap().map(|o| o.name), Some("B".into()));
        assert_eq!(can_hint(&s, &b, &cut).unwrap(), None, "its own master");
        assert_eq!(can_hint(&s, &a, &SerialValue::Set { value: "BAT-OTHER".into(), truncated: true }).unwrap(), None);
        assert_eq!(can_hint(&s, &a, &SerialValue::Unavailable).unwrap(), None);
        // A has the same battery serial at its master too: no hint
        s.board_seen(&a, 0, &set("SYN-A0"), &set("BAT-B0-0123456789-ABCDEFGH"), 1).unwrap();
        assert_eq!(can_hint(&s, &a, &cut).unwrap(), None);
    }

    fn place(inst: &str, address: u8) -> SerialPlace {
        SerialPlace { installation: inst.into(), address, name: inst.to_uppercase(), archived: false }
    }

    #[test]
    fn the_can_hint_names_only_one_other_installation_with_it_at_its_master() {
        assert_eq!(can_hint_of("a", &[place("b", 0)]).map(|o| o.name), Some("B".into()));
        assert_eq!(can_hint_of("a", &[]), None);
        // in more than one installation (a copy, a reused text): no hint
        assert_eq!(can_hint_of("a", &[place("b", 0), place("c", 0)]), None);
        assert_eq!(can_hint_of("a", &[place("a", 5), place("b", 0)]), None, "one of A's own boards carries it");
        // the other installation has it only at a slave: not its master, no hint
        assert_eq!(can_hint_of("a", &[place("b", 3)]), None);
        assert_eq!(can_hint_of("a", &[place("a", 0)]), None);
    }

    fn held(why: Why, battery: SerialValue) -> Seen {
        Seen::Unconfirmed(Held { bms: set("SYN-X"), battery, why })
    }

    #[test]
    fn the_verdict_records_only_once_the_bank_is_decided() {
        let mut b = BankState { pack_bus: true, ..Default::default() };
        assert_eq!(b.verdict(), Verdict::Pending);
        // a silent master decides nothing, and a later failed read does not undo a decision
        b.note(0, Seen::Failed);
        assert_eq!(b.verdict(), Verdict::Pending);
        // only unconfirmed packs (a bank never seen, a new installation): wait for the confirmation, also after the reads
        b.note(1, held(Why::New, SerialValue::NoAnswer));
        b.reads_done = true;
        assert_eq!(b.verdict(), Verdict::Confirm);
        b.note(2, Seen::Known);
        assert_eq!(b.verdict(), Verdict::Record);
        b.note(2, Seen::Failed);
        assert_eq!(b.verdict(), Verdict::Record);
        b.note(3, held(Why::Foreign, SerialValue::NoAnswer));
        assert_eq!(b.verdict(), Verdict::Foreign);
        // packs without a serial: nothing to compare, recorded as before
        let mut c = BankState::default();
        c.note(4, Seen::Unchecked);
        assert_eq!(c.verdict(), Verdict::Record);
        // every read failed, or no pack found at all: recorded once the reads ended
        let d = BankState { reads_done: true, ..Default::default() };
        assert_eq!(d.verdict(), Verdict::Record);
    }

    #[test]
    fn a_writes_check_keeps_string_1_of_the_serial_read() {
        let mut b = BankState::default();
        b.note(0, held(Why::Foreign, set("BAT-0")));
        b.note(0, held(Why::Foreign, SerialValue::NoAnswer));
        assert!(matches!(b.packs.get(&0), Some(Seen::Unconfirmed(h)) if h.battery == set("BAT-0")));
        // a fresh read of String 1 replaces it
        b.note(0, held(Why::Foreign, SerialValue::Empty));
        assert!(matches!(b.packs.get(&0), Some(Seen::Unconfirmed(h)) if h.battery == SerialValue::Empty));
    }

    #[test]
    fn a_parameter_read_keeps_a_snapshot_only_of_a_known_or_unchecked_board() {
        assert!(snapshot_allowed(&Ok((Identity::Known, NONE))));
        assert!(snapshot_allowed(&Ok((Identity::Unchecked, SerialValue::Empty))));
        assert!(!snapshot_allowed(&Ok((Identity::Unconfirmed { why: Why::New, other: None }, set("SYN-N")))));
        assert!(!snapshot_allowed(&Ok((Identity::Failed, NONE))));
        assert!(!snapshot_allowed(&Err(failed(1, "connection"))));
    }

    #[test]
    fn queries_about_another_connection_change_nothing() {
        let state = AppState::default();
        crate::new_link(&state, Some("a".into()));
        let gen = link_now(&state).gen;
        begin(&state, gen, true, None);
        note(&state, gen, 2, held(Why::Foreign, NONE));
        // a note for another connection neither lands nor resets this one
        note(&state, gen + 1, 3, held(Why::Foreign, NONE));
        assert!(!unconfirmed(&state, gen + 1, 3) && !unconfirmed(&state, gen, 3));
        assert!(!foreign(&state, gen + 1) && !unconfirmed(&state, gen - 1, 2));
        assert!(foreign(&state, gen) && unconfirmed(&state, gen, 2), "still there");
    }

    #[test]
    fn the_recorder_and_the_endpoint_link_wait_for_the_bank() {
        let s = Store::open(&temp("settle")).unwrap();
        let a = s.create_installation("A", None, vec![]).unwrap().id;
        let b = s.create_installation("B", None, vec![]).unwrap().id;
        s.board_seen(&a, 1, &set("SYN-A1"), &NONE, 1).unwrap();
        s.board_seen(&b, 0, &set("SYN-B0"), &NONE, 1).unwrap();
        let state = state_with(s, &a);
        let pending = || Some(PendingLink { key: "tcp:gw-a:4196".into(), control: crate::maint_store::ControlEndpoint::Tcp { addr: "gw-a:4196".into() } });
        let start = |state: &AppState| {
            crate::new_link(state, Some(a.clone()));
            let link = link_now(state);
            begin(state, link.gen, true, pending());
            state.history.lock().unwrap().connected(&a, "pack");
            state.history.lock().unwrap().hold(true);
            link
        };
        let endpoints = |state: &AppState| crate::maint::with_store(state, |s| s.installation(&a)).unwrap().endpoints;
        let held = |state: &AppState| state.history.lock().unwrap().is_held();
        // a silent master at 00 releases nothing; the foreign pack after it holds and never links
        let link = start(&state);
        after_read(&state, &link, 0, &Identity::Failed, &NONE, &NONE);
        assert!(held(&state));
        let id = crate::maint::with_store(&state, |s| identity(s, &a, 0, &set("SYN-B0"))).unwrap();
        after_read(&state, &link, 0, &id, &set("SYN-B0"), &NONE);
        reads_done(&state, link.gen);
        assert!(held(&state) && endpoints(&state).is_empty());
        // reconnected: a known pack records and links
        let link = start(&state);
        after_read(&state, &link, 1, &Identity::Known, &set("SYN-A1"), &NONE);
        assert!(!held(&state));
        assert_eq!(endpoints(&state), vec!["tcp:gw-a:4196".to_string()]);
        // no pack decided anything (none found, every read failed): recorded once the reads ended
        let link = start(&state);
        after_read(&state, &link, 0, &Identity::Failed, &NONE, &NONE);
        assert!(held(&state));
        reads_done(&state, link.gen - 1);
        assert!(held(&state), "the end of another connection's reads");
        reads_done(&state, link.gen);
        assert!(!held(&state));
        // only new boards: held until „Übernehmen“
        let link = start(&state);
        board_read(&state, link.gen, 5, String2::Real("SYN-N5"));
        after_read(&state, &link, 5, &Identity::Unconfirmed { why: Why::New, other: None }, &set("SYN-N5"), &NONE);
        reads_done(&state, link.gen);
        assert!(held(&state));
        confirm(&state, &a, &[5]).unwrap();
        assert!(!held(&state));
    }

    #[test]
    fn notifications_count_only_known_packs_or_the_installations_can_master() {
        let state = AppState::default();
        crate::new_link(&state, Some("a".into()));
        let gen = link_now(&state).gen;
        begin(&state, gen, true, None);
        note(&state, gen, 1, Seen::Known);
        note(&state, gen, 2, Seen::Unchecked);
        note(&state, gen, 3, held(Why::New, NONE));
        let check = |a| notify_check(&state, gen, a);
        assert_eq!((check(1), check(2), check(3), check(4)), (Check::Confirmed, Check::Waiting, Check::Unconfirmed, Check::Waiting));
        assert_eq!(notify_check(&state, gen + 1, 1), Check::Waiting, "another connection");
        assert!(!none_confirmed(&state, gen));
        // a pack of another installation open: none counts, the others keep what was notified
        note(&state, gen, 5, held(Why::Foreign, NONE));
        assert_eq!((notify_check(&state, gen, 1), notify_check(&state, gen, 5)), (Check::Waiting, Check::Unconfirmed));
        assert!(none_confirmed(&state, gen));
        // CAN socket: all or nothing, by the master's battery serial
        begin(&state, gen, false, None);
        assert!(notify_check(&state, gen, 0) == Check::Waiting && can_unchecked(&state, gen) && can_master_unread(&state, gen));
        assert!(!none_confirmed(&state, gen), "RS485-1/2 only");
        can_master_read(&state, gen + 1, true);
        assert_eq!(notify_check(&state, gen, 0), Check::Waiting, "a read of another connection");
        can_master_read(&state, gen, true);
        assert_eq!((notify_check(&state, gen, 0), notify_check(&state, gen, 7)), (Check::Confirmed, Check::Confirmed));
        assert!(!can_unchecked(&state, gen) && !can_master_unread(&state, gen));
        can_master_read(&state, gen, false);
        assert!(notify_check(&state, gen, 0) == Check::Waiting && !can_master_unread(&state, gen), "answered: not asked again");
    }

    struct NotifyFlags {
        can_unchecked: bool,
        none_confirmed: bool,
    }

    /// Another real String 2 at an address ends the verdict about the board before: until a classification of the new
    /// board, the live state names none; and under a restricted scope an address whose board changed shows none.
    #[test]
    fn a_replacement_board_inherits_no_verdict() {
        let state = AppState::default();
        crate::new_link(&state, Some("a".into()));
        let gen = link_now(&state).gen;
        begin(&state, gen, true, None);
        state.ai_live.roster(gen, &[1]);
        board_read(&state, gen, 1, String2::Real("SYN-ONE"));
        note(&state, gen, 1, Seen::Known);
        let all = openbms_read::policy::Policy { enabled: true, ..Default::default() };
        let board = |p: &openbms_read::policy::Policy| openbms_read::live::snapshot(&state.ai_live.copy(), p, std::time::Instant::now())["packs"][0]["board"].clone();
        assert_eq!(board(&all)["verdict"], "known");
        // a full-detection read sees another board; nothing classified it yet
        board_read(&state, gen, 1, String2::Real("SYN-TWO"));
        crate::ai_live_refresh(&state, gen);
        assert!(board(&all).is_null(), "{}", board(&all));
        note(&state, gen, 1, held(Why::New, NONE));
        assert_eq!(board(&all)["verdict"], "unconfirmed");
        // a board changed without a new binding is not shown under a restricted scope, also once narrowed after the copy
        let only = openbms_read::policy::Policy { enabled: true, scope: openbms_read::policy::Scope::Only { installations: ["a".into()].into() }, ..Default::default() };
        let mut v = openbms_read::live::snapshot(&state.ai_live.copy(), &all, std::time::Instant::now());
        openbms_read::live::narrow(&mut v, &only);
        assert!(v["packs"][0]["board"].is_null());
    }

    #[test]
    fn simulator_bank_transitions_match_the_app() {
        let cases: Vec<serde_json::Value> = serde_json::from_str(include_str!("../../src/sim/bank-transitions.json")).unwrap();
        for case in cases {
            let state = AppState::default();
            crate::new_link(&state, Some("a".into()));
            let link = link_now(&state);
            begin(&state, link.gen, true, None);
            for step in case["steps"].as_array().unwrap() {
                match step.as_str().unwrap() {
                    "swap" => { board_read(&state, link.gen, 2, String2::Real("SYN-B")); }
                    "blank" => { board_read(&state, link.gen, 2, String2::Blank); }
                    "return" => { board_read(&state, link.gen, 2, String2::Real("SYN-A")); }
                    "failed" => after_read(&state, &link, 2, &Identity::Failed, &NONE, &NONE),
                    decision => {
                        let id = match decision {
                            "known" => Identity::Known,
                            "foreign" => unconf(Why::Foreign, None),
                            "new" => unconf(Why::New, None),
                            _ => panic!("unknown decision"),
                        };
                        board_read(&state, link.gen, 2, String2::Real("SYN-A"));
                        after_read_canonical(&state, &link, 2, &id, &set("SYN-A"), &NONE, true);
                    }
                }
            }
            reads_done(&state, link.gen);
            let verdict = state.bank.lock().unwrap().verdict();
            assert_eq!(case["held"], serde_json::json!((verdict != Verdict::Record).then_some(verdict)), "{case}");
            assert_eq!(case["none_confirmed"], none_confirmed(&state, link.gen), "{case}");
            assert_eq!(case["confirmable"], !pending_confirmations(&state, link.gen, &[2]).unwrap().is_empty(), "{case}");
        }
    }

    #[test]
    fn failed_observation_preserves_the_hold_after_a_swap() {
        for (why, verdict) in [(Why::Foreign, Verdict::Foreign), (Why::New, Verdict::Confirm)] {
            let state = AppState::default();
            crate::new_link(&state, Some("a".into()));
            let link = link_now(&state);
            begin(&state, link.gen, true, None);
            state.ai_live.roster(link.gen, &[2]);
            board_read(&state, link.gen, 2, String2::Real("SYN-A"));
            after_read_canonical(&state, &link, 2, &unconf(why, None), &set("SYN-A"), &NONE, true);
            reads_done(&state, link.gen);
            board_read(&state, link.gen, 2, String2::Real("SYN-B"));
            after_read(&state, &link, 2, &Identity::Failed, &NONE, &NONE);
            assert_eq!(state.bank.lock().unwrap().verdict(), verdict);
            assert!(unconfirmed(&state, link.gen, 2));
            assert_eq!(notify_check(&state, link.gen, 2), Check::Unconfirmed);
            assert_eq!(state.ai_live.copy().boards[&2].verdict, "failed");
            assert!(pending_confirmations(&state, link.gen, &[2]).unwrap().is_empty());
            after_read(&state, &link, 2, &Identity::Known, &set("SYN-B"), &NONE);
            assert_eq!(state.bank.lock().unwrap().verdict(), Verdict::Record);
        }
    }

    #[test]
    fn failed_observation_has_no_previous_canonical_flag() {
        let state = AppState::default();
        crate::new_link(&state, Some("a".into()));
        let link = link_now(&state);
        begin(&state, link.gen, true, None);
        board_read(&state, link.gen, 2, String2::Real("SYN-A"));
        after_read_canonical(&state, &link, 2, &Identity::Known, &set("SYN-A"), &NONE, true);
        board_read(&state, link.gen, 2, String2::Real("SYN-B"));
        after_read(&state, &link, 2, &Identity::Failed, &NONE, &NONE);
        assert_eq!(state.ai_live.copy().boards[&2].canonical, None);
        assert_eq!(notify_check(&state, link.gen, 2), Check::Waiting);
        assert!(none_confirmed(&state, link.gen));
    }

    #[test]
    fn stale_confirmation_after_blank_requires_fresh_classification() {
        let s = Store::open(&temp("returning-board")).unwrap();
        let inst = s.create_installation("A", None, vec![]).unwrap().id;
        let state = state_with(s, &inst);
        let link = link_now(&state);
        begin(&state, link.gen, true, None);
        state.ai_live.roster(link.gen, &[2]);
        reads_done(&state, link.gen);
        let classify = || after_read_canonical(&state, &link, 2, &unconf(Why::New, None), &set("SYN-A"), &NONE, true);
        board_read(&state, link.gen, 2, String2::Real("SYN-A"));
        classify();
        let held = pending_confirmations(&state, link.gen, &[2]).unwrap();
        assert_eq!(held.len(), 1);
        board_read(&state, link.gen, 2, String2::Blank);
        board_read(&state, link.gen, 2, String2::Real("SYN-A"));
        assert!(confirm_held(&state, &link, &inst, &held).unwrap().is_empty());
        assert!(confirm(&state, &inst, &[2]).unwrap().is_empty());
        assert!(crate::maint::with_store(&state, |s| s.current_board(&inst, 2)).unwrap().is_none());
        classify();
        assert_eq!(confirm(&state, &inst, &[2]).unwrap(), vec![2]);
        assert_eq!(state.ai_live.copy().bank, openbms_read::live::Bank::Confirmed);
    }

    /// A confirmed bank whose pack is swapped (another String 2 seen, nothing classified) is no longer confirmed, at once:
    /// a restricted share sees nothing of it until the new board is classified; after a blank read the same serial
    /// returning is not the old classification either.
    #[test]
    fn a_swap_ends_the_confirmation_until_the_board_is_classified() {
        let state = AppState::default();
        crate::new_link(&state, Some("a".into()));
        let gen = link_now(&state).gen;
        begin(&state, gen, true, None);
        state.ai_live.roster(gen, &[1]);
        board_read(&state, gen, 1, String2::Real("SYN-ONE"));
        note(&state, gen, 1, Seen::Known);
        reads_done(&state, gen);
        let only = openbms_read::policy::Policy { enabled: true, scope: openbms_read::policy::Scope::Only { installations: ["a".into()].into() }, ..Default::default() };
        let live = |state: &AppState| openbms_read::live::snapshot(&state.ai_live.copy(), &only, std::time::Instant::now())["live"].clone();
        assert_eq!(live(&state), "ok", "confirmed");
        // full detection sees another board: no refresh in between, the confirmation is gone with the change
        board_read(&state, gen, 1, String2::Real("SYN-TWO"));
        assert_eq!(state.ai_live.copy().bank, openbms_read::live::Bank::Unconfirmed);
        assert_eq!(live(&state), "out_of_scope");
        note(&state, gen, 1, Seen::Known);
        assert_eq!(live(&state), "ok", "classified again");
        // a blank read, then the same serial again: it needs its own classification
        board_read(&state, gen, 1, String2::Blank);
        board_read(&state, gen, 1, String2::Real("SYN-TWO"));
        assert_eq!(live(&state), "out_of_scope");
        let all = openbms_read::policy::Policy { enabled: true, ..Default::default() };
        assert!(openbms_read::live::snapshot(&state.ai_live.copy(), &all, std::time::Instant::now())["packs"][0]["board"].is_null());
        note(&state, gen, 1, Seen::Known);
        assert_eq!(live(&state), "ok");
    }

    /// A first serial read that failed is a verdict about the board there (`failed`); a failed repeat keeps the decision
    /// about the same board.
    #[test]
    fn a_first_failed_read_is_named_and_a_failed_repeat_keeps_the_decision() {
        let state = AppState::default();
        crate::new_link(&state, Some("a".into()));
        let gen = link_now(&state).gen;
        begin(&state, gen, true, None);
        state.ai_live.roster(gen, &[1, 2]);
        note(&state, gen, 1, Seen::Failed);
        board_read(&state, gen, 2, String2::Real("SYN-TWO"));
        note(&state, gen, 2, Seen::Known);
        note(&state, gen, 2, Seen::Failed);
        let all = openbms_read::policy::Policy { enabled: true, ..Default::default() };
        let v = openbms_read::live::snapshot(&state.ai_live.copy(), &all, std::time::Instant::now());
        let board = |a: u64| v["packs"].as_array().unwrap().iter().find(|p| p["address"] == a).unwrap()["board"]["verdict"].clone();
        assert_eq!((board(1), board(2)), (serde_json::json!("failed"), serde_json::json!("known")));
    }

    /// Each answering pack's board in the live state: the bank's verdict and why, and the String 2 state, no serial.
    #[test]
    fn the_live_board_state_is_the_banks_verdict_without_the_serial() {
        let state = AppState::default();
        crate::new_link(&state, Some("a".into()));
        let gen = link_now(&state).gen;
        begin(&state, gen, true, None);
        state.ai_live.roster(gen, &[1, 2, 3]);
        board_read(&state, gen, 1, String2::Real("SYN-PRIVATE-1"));
        note(&state, gen, 1, Seen::Known);
        board_read(&state, gen, 2, String2::Real("SYN-PRIVATE-2"));
        note(&state, gen, 2, held(Why::Foreign, NONE));
        note(&state, gen, 3, Seen::Unchecked);
        let all = openbms_read::policy::Policy { enabled: true, ..Default::default() };
        let v = openbms_read::live::snapshot(&state.ai_live.copy(), &all, std::time::Instant::now());
        let board = |a: u64| v["packs"].as_array().unwrap().iter().find(|p| p["address"] == a).unwrap()["board"].clone();
        assert_eq!((board(1)["verdict"].as_str(), board(1)["serial_state"].as_str()), (Some("known"), Some("real")));
        assert_eq!((board(2)["verdict"].as_str(), board(2)["why"].as_str()), (Some("unconfirmed"), Some("foreign")));
        assert_eq!((board(3)["verdict"].as_str(), board(3)["serial_state"].as_str()), (Some("unchecked"), Some("none")));
        assert!(!v.to_string().contains("SYN-PRIVATE"));
    }

    /// The live notification status follows the same rules as `notify_status` (`can_unchecked`, `none_confirmed`).
    #[test]
    fn the_live_notification_status_is_the_settings_one() {
        let state = AppState::default();
        crate::new_link(&state, Some("a".into()));
        let gen = link_now(&state).gen;
        let live = |state: &AppState| {
            let n = state.ai_live.copy().notify;
            openbms_read::live::NotifyLive { can_unchecked: n.can_unchecked, none_confirmed: n.none_confirmed, ..Default::default() }
        };
        let live = |state: &AppState| { let n = live(state); NotifyFlags { can_unchecked: n.can_unchecked.unwrap_or(true), none_confirmed: n.none_confirmed.unwrap_or(true) } };
        begin(&state, gen, true, None);
        state.ai_live.roster(gen, &[1, 2]);
        note(&state, gen, 1, held(Why::New, NONE));
        crate::ai_live_refresh(&state, gen);
        assert_eq!((live(&state).can_unchecked, live(&state).none_confirmed), (can_unchecked(&state, gen), none_confirmed(&state, gen)));
        assert!(live(&state).none_confirmed);
        note(&state, gen, 2, Seen::Known);
        crate::ai_live_refresh(&state, gen);
        assert_eq!((live(&state).can_unchecked, live(&state).none_confirmed), (false, false));
        begin(&state, gen, false, None);
        crate::ai_live_refresh(&state, gen);
        assert_eq!((live(&state).can_unchecked, live(&state).none_confirmed), (true, false));
        can_master_read(&state, gen, true);
        assert_eq!(live(&state).can_unchecked, can_unchecked(&state, gen));
        assert!(!live(&state).can_unchecked);
    }

    /// The live verdict for the MCP server: confirmed only after the identity reads of the whole polling set, foreign at
    /// once when a pack of another installation turns up (without another sample), and on the CAN socket foreign only on
    /// a positive conflict.
    #[test]
    fn the_live_verdict_follows_every_identity_transition() {
        use openbms_read::live::Bank;
        let state = AppState::default();
        crate::new_link(&state, Some("a".into()));
        let gen = link_now(&state).gen;
        begin(&state, gen, true, None);
        state.ai_live.roster(gen, &[1, 2]);
        crate::ai_live_refresh(&state, gen);
        let bank = || state.ai_live.copy().bank;
        note(&state, gen, 1, Seen::Known);
        assert_eq!(bank(), Bank::Unconfirmed, "pack 2 not identified, reads not done");
        note(&state, gen, 2, Seen::Known);
        assert_eq!(bank(), Bank::Unconfirmed, "the reads have not ended");
        state.bank.lock().unwrap().reads_done = true;
        crate::ai_live_refresh(&state, gen);
        assert_eq!(bank(), Bank::Confirmed);
        let foreign = Seen::of(&Identity::Unconfirmed { why: Why::Foreign, other: None }, &set("SYN-X"), &NONE);
        note(&state, gen, 2, foreign);
        assert_eq!(bank(), Bank::Foreign, "immediately, no answer needed");
        // CAN socket: missing evidence stays unverifiable, a stored serial that differs is foreign
        begin(&state, gen, false, None);
        can_master_read(&state, gen, false);
        assert_eq!(bank(), Bank::Unverifiable);
        can_master_conflict(&state, gen, true);
        assert_eq!(bank(), Bank::Foreign);
    }

    /// CAN socket: a slave of another installation (identified over the binary service), a master serial of another
    /// installation and a usable serial that differs are foreign; an unusable answer against a stored serial is not.
    #[test]
    fn the_can_socket_verdict_counts_positive_conflicts_only() {
        use openbms_read::live::Bank;
        let s = Store::open(&temp("can-verdict")).unwrap();
        let a = s.create_installation("A", None, vec![]).unwrap().id;
        let b = s.create_installation("B", None, vec![]).unwrap().id;
        s.board_seen(&b, 0, &set("SYN-B0"), &set("BAT-B0-0123456789-ABCDEFGH"), 1).unwrap();
        let state = AppState::default();
        *state.maint.lock().unwrap() = Some(s);
        crate::new_link(&state, Some(a.clone()));
        let gen = link_now(&state).gen;
        begin(&state, gen, false, None);
        state.ai_live.roster(gen, &[0, 1]);
        crate::ai_live_refresh(&state, gen);
        let bank = || state.ai_live.copy().bank;
        assert_eq!(bank(), Bank::Unverifiable);
        // B's master serial behind A's CAN socket (A has none stored): foreign
        crate::can_master_check(&state, gen, &a, &set("BAT-B0-0123456789-ABCDEFGH"));
        assert_eq!(bank(), Bank::Foreign);
        // A has a stored serial now; a truncated answer proves nothing
        crate::maint::with_store(&state, |s| s.board_seen(&a, 0, &set("SYN-A0"), &set("BAT-A0-0000000000-AAAAAAAA"), 2)).unwrap();
        crate::can_master_check(&state, gen, &a, &SerialValue::Set { value: "BAT-X".into(), truncated: true });
        assert_eq!(bank(), Bank::Unverifiable);
        crate::can_master_check(&state, gen, &a, &set("BAT-Z9-9999999999-ZZZZZZZZ"));
        assert_eq!(bank(), Bank::Foreign, "a usable serial that differs");
        // a foreign slave identified on the CAN socket
        crate::can_master_check(&state, gen, &a, &set("BAT-A0-0000000000-AAAAAAAA"));
        assert_eq!(bank(), Bank::Unverifiable);
        note(&state, gen, 1, Seen::of(&Identity::Unconfirmed { why: Why::Foreign, other: None }, &set("SYN-B1"), &NONE));
        assert_eq!(bank(), Bank::Foreign);
    }

    /// A verdict computed for an older set of packs is not published, even when it finishes last.
    #[test]
    fn an_older_verdict_never_overwrites_a_newer_one() {
        use openbms_read::live::Bank;
        let state = AppState::default();
        crate::new_link(&state, Some("a".into()));
        let gen = link_now(&state).gen;
        begin(&state, gen, true, None);
        state.ai_live.roster(gen, &[1]);
        note(&state, gen, 1, Seen::Known);
        state.bank.lock().unwrap().reads_done = true;
        // a refresh reads its packs and revision …
        let (_, old_rev) = state.ai_live.packs_of(gen).unwrap();
        // … meanwhile a new polling set and a foreign find
        state.ai_live.roster(gen, &[1, 2]);
        note(&state, gen, 2, Seen::of(&Identity::Unconfirmed { why: Why::Foreign, other: None }, &set("SYN-X"), &NONE));
        assert_eq!(state.ai_live.copy().bank, Bank::Foreign);
        // … and the old refresh publishes last
        state.ai_live.set_bank(gen, old_rev, Bank::Confirmed);
        assert_eq!(state.ai_live.copy().bank, Bank::Foreign, "dropped");
    }

    #[test]
    fn refusals_are_json_for_the_ui() {
        let v = IdentityView::of(&Identity::Unconfirmed { why: Why::Foreign, other: Some(Other { id: "b".into(), name: "B".into(), archived: false }) }, 2, &set("SYN-2"));
        let j: serde_json::Value = serde_json::from_str(&refusal(&v, None)).unwrap();
        assert_eq!(j, serde_json::json!({ "kind": "bank", "state": "unconfirmed", "address": 2, "why": "foreign", "serial": "SYN-2",
            "installation": { "id": "b", "name": "B", "archived": false } }));
        let j: serde_json::Value = serde_json::from_str(&failed(3, "no-answer")).unwrap();
        assert_eq!(j, serde_json::json!({ "kind": "bank", "state": "failed", "address": 3, "error": "no-answer" }));
    }

    #[test]
    fn a_write_whose_check_cannot_read_is_refused() {
        let state = AppState::default();
        crate::new_link(&state, Some("a".into()));
        let e = check_target(&state, &link_now(&state), 2).err().unwrap();
        let j: serde_json::Value = serde_json::from_str(&e).unwrap();
        assert_eq!((j["kind"].as_str(), j["state"].as_str(), j["address"].as_u64()), (Some("bank"), Some("failed"), Some(2)));
        // a connection changed since the action began keeps its own error
        let old = link_now(&state);
        crate::new_link(&state, Some("a".into()));
        assert_eq!(check_target(&state, &old, 2).err().unwrap(), LINK_CHANGED);
    }

    #[test]
    fn a_decided_bank_links_its_port_only_where_none_is_stored() {
        let s = Store::open(&temp("settle-stored")).unwrap();
        let can = crate::maint_store::ControlEndpoint::Tcp { addr: "192.0.2.10:4196".into() };
        let a = s.create_installation("A", Some(can), vec!["serial:/dev/cu.test".into()]).unwrap().id;
        s.board_seen(&a, 1, &set("SYN-A1"), &NONE, 1).unwrap();
        let state = AppState::default();
        *state.maint.lock().unwrap() = Some(s);
        crate::new_link(&state, Some(a.clone()));
        let link = link_now(&state);
        // RS485-1/2 over another gateway: the bank is decided, the stored USB port stays (the UI offers „Speichern“)
        begin(&state, link.gen, true, Some(PendingLink { key: "tcp:192.0.2.11:4196".into(), control: crate::maint_store::ControlEndpoint::Tcp { addr: "192.0.2.11:4196".into() } }));
        after_read(&state, &link, 1, &Identity::Known, &set("SYN-A1"), &NONE);
        let i = crate::maint::with_store(&state, |s| s.installation(&a)).unwrap();
        assert_eq!(i.endpoints, vec!["serial:/dev/cu.test".to_string()]);
        assert!(i.last_connect.is_some(), "the connect itself is noted");
    }

    #[test]
    fn a_link_that_could_not_be_stored_is_tried_again() {
        let s = Store::open(&temp("relink")).unwrap();
        let a = s.create_installation("A", None, vec![]).unwrap().id;
        s.board_seen(&a, 1, &set("SYN-A1"), &NONE, 1).unwrap();
        // no store at first: the link fails and stays pending
        let state = AppState::default();
        crate::new_link(&state, Some(a.clone()));
        let link = link_now(&state);
        begin(&state, link.gen, true, Some(PendingLink { key: "tcp:gw:4196".into(), control: crate::maint_store::ControlEndpoint::Tcp { addr: "gw:4196".into() } }));
        after_read(&state, &link, 1, &Identity::Known, &set("SYN-A1"), &NONE);
        assert!(state.bank.lock().unwrap().link.is_some());
        *state.maint.lock().unwrap() = Some(s);
        after_read(&state, &link, 1, &Identity::Known, &set("SYN-A1"), &NONE);
        assert!(state.bank.lock().unwrap().link.is_none());
        assert_eq!(crate::maint::with_store(&state, |s| s.installation(&a)).unwrap().endpoints, vec!["tcp:gw:4196".to_string()]);
    }

    fn state_with(store: Store, inst: &str) -> AppState {
        let state = AppState::default();
        *state.maint.lock().unwrap() = Some(store);
        crate::new_link(&state, Some(inst.into()));
        begin(&state, link_now(&state).gen, false, None);
        state
    }

    #[test]
    fn a_foreign_pack_holds_the_connection_until_confirmed_or_reconnected() {
        let s = Store::open(&temp("held")).unwrap();
        let a = s.create_installation("A", None, vec![]).unwrap().id;
        let b = s.create_installation("B", None, vec![]).unwrap().id;
        s.board_seen(&b, 2, &set("SYN-B2"), &NONE, 1).unwrap();
        let state = state_with(s, &a);
        let link = link_now(&state);
        let foreign_id = crate::maint::with_store(&state, |s| identity(s, &a, 2, &set("SYN-B2"))).unwrap();
        after_read(&state, &link, 2, &foreign_id, &set("SYN-B2"), &set("BAT-2"));
        after_read(&state, &link, 3, &Identity::Unconfirmed { why: Why::New, other: None }, &set("SYN-N3"), &NONE);
        assert!(foreign(&state, link.gen) && unconfirmed(&state, link.gen, 3));
        // nothing is stored under A while foreign
        assert_eq!(crate::for_link(&state, &link, "test", |_, _| Ok(1)), None);
        // a reconnect starts clean
        crate::new_link(&state, Some(a.clone()));
        begin(&state, link_now(&state).gen, false, None);
        assert!(!foreign(&state, link_now(&state).gen));
        // confirming on the old connection is refused
        assert!(confirm(&state, &b, &[2]).is_err());
        let link = link_now(&state);
        board_read(&state, link.gen, 2, String2::Real("SYN-B2"));
        board_read(&state, link.gen, 3, String2::Real("SYN-N3"));
        after_read(&state, &link, 2, &foreign_id, &set("SYN-B2"), &set("BAT-2"));
        after_read(&state, &link, 3, &Identity::Unconfirmed { why: Why::New, other: None }, &set("SYN-N3"), &NONE);
        // confirming one pack keeps the other unconfirmed, the foreign state ends with the foreign pack
        assert_eq!(confirm(&state, &a, &[2, 9]).unwrap(), vec![2]);
        assert!(!foreign(&state, link.gen) && unconfirmed(&state, link.gen, 3));
        assert_eq!(crate::for_link(&state, &link, "test", |_, _| Ok(1)), Some(1));
        crate::maint::with_store(&state, |s| {
            assert_eq!(identity(s, &a, 2, &set("SYN-B2"))?, Identity::Known);
            // B keeps its history
            assert_eq!(s.current_board(&b, 2)?.map(|x| x.bms_serial), Some("SYN-B2".into()));
            assert_eq!(s.current_board(&a, 2)?.and_then(|x| x.battery_serial), Some("BAT-2".into()));
            Ok(())
        })
        .unwrap();
        assert_eq!(confirm(&state, &a, &[3]).unwrap(), vec![3]);
        assert!(!unconfirmed(&state, link.gen, 3));
    }
}
