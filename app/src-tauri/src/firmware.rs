//! Firmware update from the app: a guarded wrapper around `openbms-flash`. The app's image policy is
//! the vendor allowlist; other images only after an explicit opt-in and their own confirmation phrase.
//! The flash runs on its own thread and reports progress as events.

use crate::{flash_check, maint, reveal, stop_monitor_and_tell, AppState};
use openbms_flash::maint::policy::{self, Master};
use openbms_flash::maint::{bus, SystemClock};
use openbms_flash::{ehex, known, session, session::Progress, Lang};
use openbms_proto::DeviceInfo;
use openbms_transport::Connection;
use serde::Serialize;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter, Manager, State};

#[derive(Serialize, Clone)]
pub struct ImageInfo {
    release: String,
    device: String,
    bytes: usize,
    blocks: usize,
    sha256: String,
    /// "original" | "maintenance" | "custom" (see `known::ImageKind`)
    kind: &'static str,
    /// not in the vendor allowlist (accepted only with custom firmware allowed)
    custom: bool,
    /// a listed patched build with power and clock over the CAN socket (lock Group0 bit 3, taken over unchanged)
    power_rtc: bool,
    /// a listed patched build with the stored pack cutoff (Group0 bit 4 extended off, bit 5 the lock, taken over unchanged)
    pack_cutoff: bool,
    /// a listed patched build whose Group0 bit 3 at 1 allows power and clock (image flag bit 3: every EMU1101-EXT)
    positive: bool,
    /// a listed patched build: its OEM base ("16.06.13"), which its name no longer carries; the 0x51 answer after the
    /// flash is checked against it
    base: Option<String>,
}

#[derive(Serialize, Clone)]
pub struct ProgressEvent {
    /// the run it belongs to (`FlashStarted::attempt`)
    attempt: u64,
    stage: &'static str,
    block: Option<usize>,
    total: Option<usize>,
}

#[derive(Serialize, Clone)]
struct FirmwareDone {
    /// the run it ends (`FlashStarted::attempt`): the UI takes each end once, for the run it started
    attempt: u64,
    ok: bool,
    error: Option<String>,
    stage: Option<&'static str>,
    /// true once W F E was sent: an error may have left the board without an application
    written: bool,
    before: Option<DeviceInfo>,
    after: Option<DeviceInfo>,
    log: String,
    /// the pack may hang in its bootloader: its record stays (`bootloader-pending`)
    pending: bool,
    /// a log write error after the confirmed erase: the flash went on, the log is incomplete
    log_error: Option<String>,
    /// the target before and once back (`flash_check`), only after a finished flash
    comparison: Option<crate::flash_check::Comparison>,
    /// a recovery (`firmware_recovery_start`): the DIP address the restarted application answered at; None for a flash,
    /// and for a recovery whose application did not show (transfer confirmed, application unchecked)
    recovered_at: Option<u8>,
    /// true for the result of a recovery
    recovery: bool,
    /// the board reported another identity than the image written (the version it reports, or "?" for a format the app
    /// does not decode): the transfer finished, but it does not run what was chosen
    mismatch: Option<String>,
    /// the identity check of the image flashed on its own: "match" (identity and version fit), "mismatch", "unchecked"
    /// (no identity where one was expected, or no finished flash)
    identity: &'static str,
    evidence: ImageEvidence,
}

/// Every flash and recovery gets its own number: its progress and end events carry it.
static ATTEMPTS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
fn next_attempt() -> u64 {
    ATTEMPTS.fetch_add(1, Ordering::SeqCst) + 1
}

impl ImageResult {
    fn key(&self) -> &'static str {
        match self {
            ImageResult::Match => "match",
            ImageResult::Unchecked => "unchecked",
            ImageResult::Mismatch(_) => "mismatch",
        }
    }
}

#[derive(Serialize, Clone, Debug)]
struct ImageEvidence {
    ambiguous: bool,
    error: Option<String>,
    /// what became of the version proof this attempt owes (`proof_state`)
    proof: &'static str,
}

impl Default for ImageEvidence {
    fn default() -> Self {
        Self { ambiguous: false, error: None, proof: "none" }
    }
}

/// The version proof of one attempt: "none" (nothing to store: an image without the patch functions, or a board with
/// no stored place), "stored", "failed" (the database refused) or "absent" (owed but not stored: no confirmed
/// identity, no serial read back, the bootloader record still open, or several places share the serial). Only a new
/// flash or a confirmation stores one; a read-only re-read never does.
pub fn proof_state(required: bool, stored: bool, failed: bool) -> &'static str {
    match (required, stored, failed) {
        (false, _, _) => "none",
        (true, true, _) => "stored",
        (true, false, true) => "failed",
        (true, false, false) => "absent",
    }
}

fn store_error(error: maint::MaintError) -> String {
    match error {
        maint::MaintError::Store { message } => message,
        other => format!("{other:?}"),
    }
}

/// What `firmware_start` checked before it began: the right-bank check ("match" | "stored" | "unchecked" |
/// "none" without an installation).
#[derive(Serialize, Clone)]
pub struct FlashStarted {
    /// this run's number, carried by its progress and end events
    attempt: u64,
    bank: &'static str,
    /// address 0: "checked" (a fresh control channel read decided C'), "unchecked" (no fresh read; the marker last seen
    /// was not on, the flash goes on with that hint), "latent" (the current image has no 0x64 and the marker was last
    /// seen on: the patched image starts with it); None for another address
    #[serde(skip_serializing_if = "Option::is_none")]
    marker: Option<&'static str>,
}

/// What a flash of the master needs from its marker (C'), for the installation whatever pack bus endpoint is used: a fresh
/// read of the installation's control channel (`fresh`: None without a control channel or when the read failed) decides
/// only with a valid marker state; a patched master without one (lost or foreign `02`), an unknown patch or no read falls
/// back to the marker last reliably seen (on refuses), else the flash goes on "unchecked". A master without 0x64 runs a
/// firmware that ignores the marker: nothing to release. Err: the refusal key; Ok: "checked" or "unchecked".
pub fn master_marker_check(address: u8, image: known::ImageKind, fresh: Option<&Master>, last_on: bool) -> Result<Option<&'static str>, &'static str> {
    use openbms_proto::MarkerWord;
    if address != 0 {
        return Ok(None);
    }
    let marker = fresh.and_then(|m| if m.caps().is_some() { m.marker() } else { None });
    match (fresh, marker) {
        (Some(m), Some(MarkerWord::On)) if policy::release_first(m, image) => Err("release-master-first"),
        (Some(_), Some(MarkerWord::On | MarkerWord::Off)) => Ok(Some("checked")),
        // the current image ignores the marker: a marker kept on is latent. A patched image would start with it (no slave
        // polling): said explicitly; another image without 0x64 goes on unchecked
        (Some(Master::No0x64), _) if last_on && image == known::ImageKind::Maintenance => Ok(Some("latent")),
        (Some(Master::No0x64), _) => Ok(Some("unchecked")),
        _ if image != known::ImageKind::Maintenance && last_on => Err("release-master-first-unread"),
        // a maintenance image may go on, but the result says the marker was last seen on (it would start halted)
        _ if last_on => Ok(Some("unchecked-on")),
        _ => Ok(Some("unchecked")),
    }
}

/// The master as after a confirmed release: its marker word off (the slave count it polls then is not known here).
fn released(m: &Master) -> Master {
    match *m {
        Master::Patched { patch, state: Some(s) } => Master::Patched { patch, state: Some(openbms_proto::MaintState { marker_word: u32::MAX, ..s }) },
        other => other,
    }
}

/// The installation master's marker decided over RS485-1/2 (`bench_marker`'s result `m`): its own trusted status wins;
/// where it shows none (`unchecked`: silence, an error RTN, an original or an older build all look alike there), a
/// marker last seen on still refuses an image without the maintenance functions, as without any read.
pub fn u0_marker(m: &'static str, last_on: bool, image: known::ImageKind) -> Result<&'static str, &'static str> {
    if m == "unchecked" && last_on && image != known::ImageKind::Maintenance {
        return Err("release-master-first-unread");
    }
    Ok(if m == "unchecked" && last_on { "unchecked-on" } else { m })
}

fn lang(code: &str) -> Lang {
    if code.starts_with("de") { Lang::De } else { Lang::En }
}

/// An error of the flash crate as the UI words it: `{"kind":"flash","code":…}` with its values (`fw.err.<code>` in
/// `i18n.ts`), never the crate's English text. A refusal of the bus rule stays the application's own
/// `{"kind":"bus-refused"}`.
pub(crate) fn flash_error(e: &openbms_flash::Error) -> String {
    if let openbms_flash::Error::Refused(_) = e {
        return e.text(Lang::En);
    }
    let (code, params) = e.code();
    let mut m = serde_json::Map::new();
    m.insert("kind".into(), "flash".into());
    m.insert("code".into(), code.into());
    for (k, v) in params {
        m.insert(k.into(), v.into());
    }
    serde_json::Value::Object(m).to_string()
}

/// The phrase differs for custom images, so consent to one kind never covers the other.
pub fn confirmation_ok(address: u8, custom: bool, typed: &str) -> bool {
    let phrase = if custom { format!("FLASH CUSTOM {address}") } else { format!("FLASH {address}") };
    typed.trim() == phrase
}

/// The phrase of a flash series (several packs, one confirmation): it names the count, the confirmed list is kept by
/// `series_begin` and every pack's start must name exactly that list. Custom images again have their own phrase.
pub fn series_phrase(count: usize, custom: bool) -> String {
    if custom { format!("FLASH CUSTOM {count} PACKS") } else { format!("FLASH {count} PACKS") }
}

pub fn series_confirmation_ok(count: usize, custom: bool, typed: &str) -> bool {
    typed.trim() == series_phrase(count, custom)
}

/// The order of a series: the slaves by address, the master (address 0) last, so the bus stays quiet for every slave.
/// None: fewer than two packs, an address twice or one that is no DIP address.
pub fn series_order(addresses: &[u8]) -> Option<Vec<u8>> {
    let mut order = addresses.to_vec();
    order.sort_by_key(|a| (*a == 0, *a));
    order.dedup();
    (order.len() == addresses.len() && order.len() >= 2 && order.iter().all(|a| openbms_proto::address::is_dip(*a))).then_some(order)
}

/// A confirmed flash series: one installation's pack bus, one image, the packs in their order, and its own run id. Each
/// pack is admitted only in turn and only after the one before finished cleanly (`SeriesSlot::after`); a refusal, a
/// failure, a pending record or a missing or deviating after-check ends it. Ended by the UI as well (done, cancelled,
/// link changed), always by its run id.
#[derive(Debug, Clone, PartialEq)]
pub struct Series {
    run: u64,
    installation: String,
    key: String,
    sha256: String,
    custom: bool,
    order: Vec<u8>,
    /// All answering boards in the confirmed scan, including boards outside the selected list.
    serials: Vec<(u8, Option<String>)>,
    /// the index in `order` of the next pack
    next: usize,
    /// the pack admitted now (from its admission, through its checks and flash, to its end)
    running: Option<u8>,
}

/// What a series pack's start names: its run and the list as confirmed.
#[derive(serde::Deserialize, Debug, Clone)]
pub struct SeriesStart {
    pub run: u64,
    pub listed: Vec<u8>,
}

/// What `firmware_series_begin` returns: the run id every later call names, and the order.
#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct SeriesBegun {
    pub run: u64,
    pub order: Vec<u8>,
}

/// The one series slot. Every change names the run it belongs to: a late end, a drop guard or a completion of an
/// earlier run never touches a newer one. Admission and marking the pack as running are one step. A single flash or a
/// recovery enters here too (`admit_single`): it and a series exclude each other under this one lock.
#[derive(Debug, Default)]
pub struct SeriesSlot {
    current: Option<Series>,
    last_run: u64,
    scan_id: u64,
    discovery: Option<SeriesDiscovery>,
    /// a single flash or a recovery is admitted (from its series check to its end)
    single: bool,
}

#[derive(Debug)]
struct SeriesDiscovery {
    installation: String,
    key: String,
    serials: Vec<(u8, Option<String>)>,
}

impl SeriesSlot {
    pub const fn new() -> Self {
        Self { current: None, last_run: 0, scan_id: 0, discovery: None, single: false }
    }

    fn start_scan(&mut self) -> u64 {
        self.discovery = None;
        self.scan_id += 1;
        self.scan_id
    }

    fn complete_scan(&mut self, installation: &str, key: &str, serials: Vec<(u8, Option<String>)>) {
        self.discovery = Some(SeriesDiscovery { installation: installation.into(), key: key.into(), serials });
    }

    /// A new series replaces an idle one; while a pack of the current one is admitted or flashing, or a single flash or
    /// recovery is admitted, it is refused.
    pub fn begin(&mut self, installation: &str, key: &str, sha256: &str, custom: bool, order: Vec<u8>, scan_id: u64) -> Result<u64, &'static str> {
        if self.current.as_ref().is_some_and(|s| s.running.is_some()) {
            return Err("series-busy");
        }
        if self.single {
            return Err("flash-admitted");
        }
        let scan = self.discovery.as_ref().filter(|s| scan_id == self.scan_id && s.installation == installation && s.key == key
            && order.iter().all(|a| s.serials.iter().any(|(b, _)| b == a))).ok_or("series-needs-scan")?;
        self.last_run += 1;
        self.current = Some(Series { run: self.last_run, installation: installation.into(), key: key.into(), sha256: sha256.into(), custom, order,
            serials: scan.serials.clone(), next: 0, running: None });
        Ok(self.last_run)
    }

    /// A series is open: a single flash or a recovery waits for its end.
    #[cfg(test)]
    pub fn open(&self) -> bool {
        self.current.is_some()
    }

    /// A series of `installation` is open (confirmed, not ended).
    pub fn open_for(&self, installation: &str) -> bool {
        self.current.as_ref().is_some_and(|s| s.installation == installation)
    }

    /// Admits a single flash or a recovery, in one step with the check: no series open, no other single one admitted.
    /// Released by `end_single` (the `SingleAdmitted` guard, at its end or refusal).
    pub fn admit_single(&mut self) -> Result<(), &'static str> {
        if self.current.is_some() {
            return Err("series-open");
        }
        if self.single {
            return Err("flash-admitted");
        }
        self.single = true;
        Ok(())
    }

    pub fn end_single(&mut self) {
        self.single = false;
    }

    /// Ends a series none of whose packs is admitted or flashing (one left open by a view that went away); no run id
    /// needed. Pending records and markers are not touched.
    pub fn end_idle(&mut self) -> Result<(), &'static str> {
        match &self.current {
            Some(s) if s.running.is_some() => Err("series-busy"),
            _ => {
                self.current = None;
                Ok(())
            }
        }
    }

    /// Admits `address` of run `run` and marks it running, in one step: the same installation, port and image, exactly
    /// the confirmed list (`listed`, in any order) and `address` the next pack in turn while none is admitted.
    #[allow(clippy::too_many_arguments)] // each argument is one bound value of the grant
    pub fn admit(&mut self, run: u64, installation: Option<&str>, key: &str, sha256: &str, custom: bool, listed: &[u8], address: u8) -> bool {
        let Some(s) = self.current.as_mut().filter(|s| s.run == run) else { return false };
        let ok = installation == Some(s.installation.as_str())
            && key == s.key
            && sha256 == s.sha256
            && custom == s.custom
            && series_order(listed).as_deref() == Some(s.order.as_slice())
            && s.running.is_none()
            && s.order.get(s.next) == Some(&address);
        if ok {
            s.running = Some(address);
        }
        ok
    }

    /// The flash of `address` of run `run` returned (or its start was refused, `clean` false): the series goes on only
    /// after a clean end of exactly the pack admitted in turn; anything else ends it, as does its last pack. Another
    /// run is not touched. True: the series goes on.
    pub fn after(&mut self, run: u64, address: u8, clean: bool) -> bool {
        let Some(s) = self.current.as_mut().filter(|s| s.run == run) else { return false };
        let in_turn = s.running == Some(address) && s.order.get(s.next) == Some(&address);
        let unique = s.serials.iter().find(|(a, _)| *a == address).and_then(|(_, sn)| sn.as_ref())
            .is_some_and(|sn| s.serials.iter().filter(|(_, other)| other.as_ref() == Some(sn)).count() == 1);
        if clean && in_turn && unique && s.next + 1 < s.order.len() {
            s.running = None;
            s.next += 1;
            return true;
        }
        self.current = None;
        false
    }

    fn target_matches(&self, run: u64, address: u8, serial: Option<&str>) -> bool {
        self.current.as_ref().filter(|s| s.run == run && s.running == Some(address))
            .and_then(|s| s.serials.iter().find(|(a, _)| *a == address)).is_some_and(|(_, sn)| sn.as_deref() == serial)
    }

    /// `after` with its reason: the series goes on, is done (its last pack ended cleanly) or stopped.
    pub fn step(&mut self, run: u64, address: u8, clean: bool) -> SeriesStep {
        let last = self.current.as_ref().filter(|s| s.run == run).is_some_and(|s| s.running == Some(address) && s.next + 1 == s.order.len() && s.order.get(s.next) == Some(&address));
        if self.after(run, address, clean) {
            SeriesStep::GoesOn
        } else if clean && last {
            SeriesStep::Done
        } else {
            SeriesStep::Stopped
        }
    }

    /// Ends run `run` (a later one stays).
    pub fn end(&mut self, run: u64) {
        if self.current.as_ref().is_some_and(|s| s.run == run) {
            self.current = None;
        }
    }
}

/// What a series pack's end meant for its series.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SeriesStep {
    GoesOn,
    Done,
    Stopped,
}

/// Why a series stopped at this pack (its outcome's `run_stop`): None when it goes on or ended with its last pack.
fn run_stop(step: SeriesStep, done: &FirmwareDone) -> Option<&'static str> {
    if step != SeriesStep::Stopped {
        return None;
    }
    Some(if !done.ok {
        if done.pending { "pending" } else { "failed" }
    } else if done.pending {
        "pending"
    } else if done.mismatch.is_some() {
        "mismatch"
    } else {
        "unclean"
    })
}

/// The outcome of a finished flash for its log (step 17): only for an installation-bound flash with a log row.
fn outcome_of(installation: Option<&str>, log: Option<i64>, address: u8, run: Option<(u64, SeriesStep)>, done: &FirmwareDone) -> Option<crate::maint_store::FlashOutcome> {
    let (installation, log) = (installation?, log?);
    let c = done.comparison.as_ref();
    let charges = c.and_then(|c| c.before.charge.as_ref().zip(c.after.charge.as_ref()));
    Some(crate::maint_store::FlashOutcome {
        log,
        installation: installation.into(),
        address,
        attempt: done.attempt,
        run: run.map(|r| r.0),
        run_stop: run.and_then(|(_, step)| run_stop(step, done)),
        erase_sent: done.written,
        transfer_ok: done.ok,
        stage: done.stage,
        pending: done.pending,
        identity: done.identity,
        check: outcome_check(c, None),
        soc_delta: charges.map(|(b, a)| ((a.soc - b.soc) * 10.0).round() as i64),
        full_delta: charges.map(|(b, a)| ((a.full_ah - b.full_ah) * 100.0).round() as i64),
        cycles_delta: charges.map(|(b, a)| a.cycles as i64 - b.cycles as i64),
        proof: done.evidence.proof,
    })
}

/// A comparison (and the identity check of a recheck) in the typed values the outcome keeps.
fn outcome_check(c: Option<&flash_check::Comparison>, identity: Option<&'static str>) -> crate::maint_store::OutcomeCheck {
    crate::maint_store::OutcomeCheck {
        identity,
        board: c.map_or("unchecked", |c| c.identity),
        verdict: c.map(|c| c.verdict),
        params: c.and_then(|c| c.params.as_ref()).map(|p| p.iter().map(|x| x.index).collect()),
        switches: c.and_then(|c| c.switches.as_ref()).map(|s| s.iter().map(|x| (x.group, x.before, x.after)).collect()),
        charge: c.and_then(|c| c.charge),
    }
}

/// The series confirmed now (at most one; the flash slot keeps flashes one at a time anyway).
static SERIES: std::sync::Mutex<SeriesSlot> = std::sync::Mutex::new(SeriesSlot::new());

fn series_lock() -> std::sync::MutexGuard<'static, SeriesSlot> {
    SERIES.lock().unwrap_or_else(|e| e.into_inner())
}

/// A series of this installation is confirmed and not ended: its master is not released meanwhile (the bus would stop
/// being quiet and the series fail at its next pack).
pub(crate) fn series_open_for(installation: &str) -> bool {
    series_lock().open_for(installation)
}

// Called under the pack scan's bus reservation, which serializes the start and completion of discoveries.
pub(crate) fn start_series_scan() -> u64 {
    series_lock().start_scan()
}

pub(crate) fn complete_series_scan(installation: &str, key: &str, serials: Vec<(u8, Option<String>)>) {
    series_lock().complete_scan(installation, key, serials);
}

/// Ends its run unless disarmed: every refusal of a series pack's start (any early return) ends that series.
struct SeriesEnds(Option<u64>);

impl Drop for SeriesEnds {
    fn drop(&mut self) {
        if let Some(run) = self.0 {
            series_lock().end(run);
        }
    }
}

/// A single flash or a recovery, admitted against the series slot (`SeriesSlot::admit_single`): released when dropped.
struct SingleAdmitted;

impl Drop for SingleAdmitted {
    fn drop(&mut self) {
        series_lock().end_single();
    }
}

/// A single flash or a recovery: refused while a series is open or another is admitted, else admitted until its end.
fn admit_single() -> Result<SingleAdmitted, maint::MaintError> {
    series_lock().admit_single().map(|()| SingleAdmitted).map_err(maint::refused)
}

/// Ends a series left open with none of its packs admitted (`SeriesSlot::end_idle`): the way out when a view went away
/// without ending its series.
#[tauri::command]
pub fn firmware_series_end_idle() -> Result<(), String> {
    series_lock().end_idle().map_err(|k| serde_json::to_string(&maint::refused(k)).unwrap_or_default())
}

/// Whether the identity a board reports over RS485-1/2 after a flash is the image flashed: a listed EMU1101-EXT build
/// (`build`: its build ID, and whether it answers 64/03 there at all) only by that build ID (another build on the same
/// OEM base is not it; silence proves nothing, except for a build that never answers there), an original image by no
/// identity, an unknown custom image by anything.
/// `other`: an explicit identity in a format the app does not decode (not silence): never the image of a listed build or
/// an original.
pub fn image_answered(kind: &str, build: Option<(&str, bool)>, after: Option<&openbms_proto::ExtInfo>, other: bool) -> bool {
    match build {
        Some((b, uart0)) => after.map_or(!uart0 && !other, |i| i.build_id_hex() == b),
        None if kind == "original" => after.is_none() && !other,
        None => true,
    }
}

#[derive(Debug, PartialEq)]
enum ImageResult {
    Match,
    Unchecked,
    Mismatch(String),
}

/// Evaluate the actual selected image for both normal flashes and recovery.
fn image_result(info: &ImageInfo, reported: Option<&str>, found: &crate::marker::Found) -> ImageResult {
    let build = known::patch_by_code(&info.sha256).map(|b| (b.build_id, b.info().uart0));
    let other = found.info.is_none() && found.kind == "unknown-patch";
    let answered = image_answered(info.kind, build, found.info.as_ref(), other);
    if !answered {
        if let Some(i) = found.info {
            return ImageResult::Mismatch(format!("{} ({})", i.version(), i.build_id_hex()));
        }
        if other {
            return ImageResult::Mismatch("?".into());
        }
    }
    // A missing 0x51 leaves the version open, but cannot undo a contradiction from 64/03.
    let Some(reported) = reported else { return ImageResult::Unchecked };
    if info.kind != "custom" && !version_fits(reported, info) {
        return ImageResult::Mismatch(reported.to_owned());
    }
    if answered { ImageResult::Match } else { ImageResult::Unchecked }
}

/// A pack of a series answered cleanly with the new image: the flash finished, no pending record, the after-check
/// compared everything and found nothing changed, and the version it reports fits the image (an unknown custom image
/// has no known version: its answer is taken; a listed EMU1101-EXT build counts as custom but has its base).
pub fn series_clean(ok: bool, pending: bool, verdict: Option<&str>, after: Option<&str>, info: &ImageInfo) -> bool {
    ok && !pending && verdict == Some("same") && after.is_some_and(|v| info.kind == "custom" || version_fits(v, info))
}

/// The installation log's result of a finished run, by the UI's rule (`flashOutcome`): "ok" only when everything was
/// checked and fits; "unverified" (transferred, a check outstanding: no full answer after the restart, the proof not
/// stored, a recovery without a comparison), "differs", "pending", "failed".
fn log_result(done: &FirmwareDone, info: &ImageInfo) -> &'static str {
    if done.ok && done.evidence.error.is_some() {
        return "unverified";
    }
    if done.pending {
        return "pending";
    }
    if !done.ok {
        return "failed";
    }
    if done.mismatch.is_some() {
        return "differs";
    }
    if done.recovery {
        return "unverified";
    }
    match (done.comparison.as_ref().map(|c| c.verdict), done.after.as_ref()) {
        (Some("differs"), _) => "differs",
        (Some("same"), Some(a)) if info.kind == "custom" || version_fits(&a.firmware_version, info) => if proof_kept(&done.evidence) { "ok" } else { "unverified" },
        (Some("same"), Some(_)) => "differs",
        _ => "unverified",
    }
}

/// The attempt's proof is in order: stored, or none owed.
fn proof_kept(e: &ImageEvidence) -> bool {
    matches!(e.proof, "none" | "stored")
}

/// 0x51 reports major.minor ("16.06"): it fits "16.06.13", not "16.06.1x" of another minor. An EMU1101-EXT name carries
/// no OEM base: the listed build's base stands for it.
fn version_fits(reported: &str, info: &ImageInfo) -> bool {
    let reference = if info.kind == "maintenance" { info.base.as_deref() } else { Some(info.release.as_str()) };
    reference.is_some_and(|r| r == reported || r.starts_with(&format!("{reported}.")) || r.starts_with(&format!("{reported} ")))
}

/// Starts a flash series: the image checked again, the typed phrase for exactly `addresses` (their count, the custom
/// phrase for a custom image), no flash running and no pending bootloader record anywhere. Keeps the confirmed list for
/// the installation's port and returns the order (slaves by address, the master last). Each pack is then started with
/// `firmware_start` and `series` = this list, with every check of a single flash.
#[tauri::command]
#[allow(clippy::too_many_arguments)] // each argument is one value from the UI
pub async fn firmware_series_begin(state: State<'_, AppState>, port: String, installation: String, addresses: Vec<u8>, scan_id: u64, path: String, allow_custom: bool, expected_sha256: String, confirmation: String, lang: String) -> Result<SeriesBegun, String> {
    let l = self::lang(&lang);
    let to_text = |e: maint::MaintError| serde_json::to_string(&e).unwrap_or_default();
    let order = series_order(&addresses).ok_or_else(|| to_text(maint::refused("series-not-confirmed")))?;
    let (_, info) = read_image(&path, allow_custom, l)?;
    confirmed_image(&info, &expected_sha256, l)?;
    if !series_confirmation_ok(addresses.len(), info.custom, &confirmation) {
        return Err(flash_error(&openbms_flash::Error::Cancelled));
    }
    if state.flashing.load(Ordering::SeqCst) {
        return Err(l.pick("Ein Firmware-Update läuft bereits", "a firmware update is already running").into());
    }
    let key = maint::pack_key(&port).map_err(to_text)?;
    maint::installation(&state, &installation).map_err(to_text)?;
    series_pending(&state).map_err(to_text)?;
    let run = series_lock().begin(&installation, &key, &info.sha256, info.custom, order.clone(), scan_id).map_err(|k| to_text(maint::refused(k)))?;
    maint::event(&state, Some(&installation), &format!("flash series {run} confirmed order={order:?} release={} custom={}", info.release, info.custom));
    Ok(SeriesBegun { run, order })
}

/// Ends the flash series `run` (done, cancelled, the link or installation changed): no further pack of it is admitted.
/// A later series is not touched.
#[tauri::command]
pub fn firmware_series_end(run: u64) {
    series_lock().end(run);
}

/// A series refuses with any pending bootloader record, on any endpoint (also of a picked pack: finishing that one is a
/// single flash).
fn series_pending(state: &AppState) -> Result<(), maint::MaintError> {
    series_pending_refusal(&maint::with_store(state, |s| s.all_pending())?)
}

pub fn series_pending_refusal(pending: &[crate::maint_store::Pending]) -> Result<(), maint::MaintError> {
    match pending.first() {
        Some(p) => Err(maint::MaintError::BootloaderPending { pack: p.pack, endpoint: p.endpoint.clone() }),
        None => Ok(()),
    }
}

/// Clears the flash flag on drop, so even a panic in the flash thread cannot leave the app locked.
pub struct FlashSlot(Arc<AtomicBool>);

impl Drop for FlashSlot {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
        // a bus rule change given during the flash takes effect now (`wiring::settle`)
        crate::wiring::settle();
    }
}

/// Claim the single flash slot; false if a flash is already running.
pub fn try_begin(flag: &AtomicBool) -> bool {
    flag.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_ok()
}

fn stage_name(p: Progress) -> &'static str {
    match p {
        Progress::Preflight => "preflight",
        Progress::Bootloader => "bootloader",
        Progress::Erase => "erase",
        Progress::Block { .. } => "block",
        Progress::Finalize => "finalize",
        Progress::AppRestart => "app_restart",
        Progress::PostCheck => "post_check",
    }
}

pub fn progress_event(attempt: u64, p: Progress) -> ProgressEvent {
    let (block, total) = match p {
        Progress::Block { index, total } => (Some(index), Some(total)),
        _ => (None, None),
    };
    ProgressEvent { attempt, stage: stage_name(p), block, total }
}

/// Whether the flash had already reached W F E (from then on the old application is gone).
pub fn written(last: Option<Progress>) -> bool {
    !matches!(last, None | Some(Progress::Preflight) | Some(Progress::Bootloader))
}

/// `YYYYMMDD-HHMMSSZ` in UTC (civil-from-days, H. Hinnant), without a date crate.
pub fn utc_stamp(unix_s: u64) -> String {
    let days = (unix_s / 86_400) as i64;
    let secs = unix_s % 86_400;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}{m:02}{d:02}-{:02}{:02}{:02}Z", secs / 3600, secs / 60 % 60, secs % 60)
}

/// `<UTC>_<installation>_pack<addr>_<what>.log`; without an installation (a check on a port of none) the name of
/// earlier versions, `<UTC>_pack<addr>_<what>.log`.
pub fn log_name(unix_s: u64, installation: Option<&str>, address: u8, what: &str) -> String {
    let clean = |s: &str| -> String { s.chars().map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' { c } else { '_' }).collect() };
    match installation {
        Some(i) => format!("{}_{}_pack{address}_{}.log", utc_stamp(unix_s), clean(i), clean(what)),
        None => format!("{}_pack{address}_{}.log", utc_stamp(unix_s), clean(what)),
    }
}

/// The name an image is flashed under without „Eigene Firmware zulassen“: an allowlisted vendor release or a listed
/// EMU1101-EXT build, both by the checksum of the decoded application (`known.rs`); None for anything else.
fn listed_name(code_sha256: &str) -> Option<&'static str> {
    known::RELEASES.iter().find(|r| r.code_sha256 == code_sha256).map(|r| r.name).or_else(|| known::patch_by_code(code_sha256).map(|b| b.name))
}

/// Parse and authorize an image: allowlisted vendor releases and listed EMU1101-EXT builds, or any image that passes the
/// strict format and header checks when custom firmware is allowed.
pub fn image_info(bytes: &[u8], allow_custom: bool) -> openbms_flash::Result<(ehex::Image, ImageInfo)> {
    let image = ehex::parse(bytes)?;
    let blocks = session::dry_run(&image)?.len() - 3;
    let info = image_info_of(&image.code_sha256, &image.header.device, image.code.len(), blocks, allow_custom)?;
    Ok((image, info))
}

/// `image_info` once the file is parsed: the classification by the code hash (also the browser simulator's image
/// vectors, `sim_vectors.rs`, since a synthetic file cannot carry a listed hash).
pub(crate) fn image_info_of(code_sha256: &str, device: &str, bytes: usize, blocks: usize, allow_custom: bool) -> openbms_flash::Result<ImageInfo> {
    let release = match listed_name(code_sha256) {
        Some(name) => Some(name),
        None if allow_custom => None,
        None => return Err(known::identify_code(code_sha256).err().unwrap_or_else(|| openbms_flash::Error::Image(openbms_flash::ImageError::UnknownCode(code_sha256.to_string())))),
    };
    let (kind, known_build) = known::kind_of_hash(code_sha256);
    let kind = match kind {
        known::ImageKind::Original => "original",
        known::ImageKind::Maintenance => "maintenance",
        known::ImageKind::Custom => "custom",
    };
    let build = known::patch_by_code(code_sha256);
    Ok(ImageInfo {
        release: release.or(known_build).unwrap_or("custom").into(),
        kind,
        custom: release.is_none(),
        device: device.into(),
        bytes,
        blocks,
        sha256: code_sha256.into(),
        power_rtc: build.is_some_and(|b| b.power_rtc()),
        pack_cutoff: build.is_some_and(|b| b.pack_cutoff()),
        positive: build.is_some_and(|b| b.info().positive()),
        base: build.map(|b| b.info().base_text()),
    })
}

fn confirmed_image(info: &ImageInfo, expected_sha256: &str, l: Lang) -> Result<(), String> {
    if info.sha256 != expected_sha256 {
        return Err(l.pick(
            "Firmware-Datei wurde seit der Prüfung geändert; bitte erneut auswählen",
            "firmware image changed since validation; choose it again",
        ).into());
    }
    Ok(())
}

pub(crate) fn read_image(path: &str, allow_custom: bool, l: Lang) -> Result<(ehex::Image, ImageInfo), String> {
    if !path.to_ascii_lowercase().ends_with(".ehex") {
        return Err(l.pick("Erwartet wird eine .ehex-Datei", "expected a .ehex file").into());
    }
    let bytes = std::fs::read(path).map_err(|e| format!("{path}: {e}"))?;
    image_info(&bytes, allow_custom).map_err(|e| flash_error(&e))
}

pub fn logs_dir(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(app.path().app_data_dir().map_err(|e| e.to_string())?.join("firmware-logs"))
}

/// A new log file, indexed for its installation (`logs`); the index row's id for its result.
fn new_log(app: &AppHandle, state: &AppState, installation: Option<&str>, address: u8, kind: &str, release: Option<&str>) -> Result<(File, PathBuf, Option<i64>), String> {
    let dir = logs_dir(app)?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    let name = log_name(now, installation, address, release.unwrap_or(kind));
    let path = dir.join(&name);
    let file = OpenOptions::new().write(true).create_new(true).open(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let id = installation.and_then(|i| {
        maint::with_store(state, |s| s.add_log(Some(i), Some(address), kind, release, &name, crate::history::now_ms()))
            .map_err(|e| eprintln!("log index: {e:?}"))
            .ok()
    });
    Ok((file, path, id))
}

/// The pack bus port by its endpoint key (`maint::pack_key`): USB at the pack bus's baud rate or a network gateway.
fn open_port(key: &str) -> Result<Connection, String> {
    let ep = maint::pack_endpoint(key).map_err(|e| serde_json::to_string(&e).unwrap_or_default())?;
    crate::port::open(&ep, openbms_transport::Bus::PackBus).map_err(|e| flash_error(&openbms_flash::Error::from(e)))
}

#[tauri::command]
pub async fn firmware_check_image(path: String, allow_custom: bool, lang: String) -> Result<ImageInfo, String> {
    read_image(&path, allow_custom, self::lang(&lang)).map(|(_, info)| info)
}

/// Before flashing an image with the patch functions: the target's Group0 now, from a fresh 0x47 on the pack bus (the
/// flash takes over the release bits as they are). Stops the monitor like the other pack bus steps; reads only while the
/// bus is quiet (a polling master would collide). None: not readable now (the UI shows the last snapshot with its age).
#[tauri::command]
pub async fn firmware_group0(app: AppHandle, state: State<'_, AppState>, port: String, address: u8) -> Result<Option<u8>, String> {
    if state.flashing.load(Ordering::SeqCst) {
        return Err(FLASHING_TEXT.into());
    }
    let _port_slot = crate::control::reserve_bus_wait(&state).ok_or("the port is busy with another operation")?;
    let key = maint::pack_key(&port).map_err(|e| serde_json::to_string(&e).unwrap_or_default())?;
    let mut link = maint::open_pack_for(&state, &app, &key).map_err(|e| serde_json::to_string(&e).unwrap_or_default())?;
    let quiet = bus::listen(&mut link, &SystemClock::new(), maint::LISTEN).map(|t| t.quiet()).unwrap_or(false);
    Ok(if quiet { link.parameters(address).ok().map(|p| p.function_switches[0]) } else { None })
}

const FLASHING_TEXT: &str = "a firmware update is running";

/// The state each finished flash of an installation started from (its side and the raw values before) and the image
/// it wrote, for the post-flash check: a later read compares against exactly this attempt, not against whatever was
/// stored since or an earlier attempt at the same address. Kept for this app run only; a new flash at the address
/// drops the old one before it starts, the end of the check drops all of its port.
#[derive(Clone)]
struct Pinned {
    installation: String,
    key: String,
    address: u8,
    attempt: u64,
    /// the attempt's log row: a recheck is kept with its outcome (`put_recheck`)
    log_id: Option<i64>,
    side: flash_check::Side,
    state: session::PackState,
    image: ImageInfo,
}
static PINNED: std::sync::Mutex<Vec<Pinned>> = std::sync::Mutex::new(Vec::new());

fn pin(p: Pinned) {
    if let Ok(mut all) = PINNED.lock() {
        all.retain(|x| !(x.installation == p.installation && x.key == p.key && x.address == p.address));
        all.push(p);
    }
}

fn unpin(installation: &str, key: &str, address: Option<u8>) {
    if let Ok(mut all) = PINNED.lock() {
        all.retain(|x| !(x.installation == installation && x.key == key && address.is_none_or(|a| a == x.address)));
    }
}

fn pinned(installation: &str, key: &str, address: u8, attempt: u64) -> Option<Pinned> {
    PINNED.lock().ok()?.iter().find(|x| x.installation == installation && x.key == key && x.address == address && x.attempt == attempt).cloned()
}

/// What the post-flash check read at one address. `bus`: "quiet" (read), "traffic" (not quiet: nothing asked),
/// "monitor" (the monitor holds this adapter or polls the pack bus: nothing opened, nothing stopped), "error" (the
/// listen failed, `error`). With a pinned `attempt`: the comparison of the stored data against the state that flash
/// started from, and the identity check of the image it wrote run again (`identity`, `mismatch` as in the flash's own
/// result); both None without one.
#[derive(Serialize)]
pub struct Recheck {
    bus: &'static str,
    error: Option<String>,
    info: Option<DeviceInfo>,
    name: Option<String>,
    comparison: Option<flash_check::Comparison>,
    identity: Option<&'static str>,
    mismatch: Option<String>,
}

impl Recheck {
    fn nothing(bus: &'static str, error: Option<String>) -> Self {
        Self { bus, error, info: None, name: None, comparison: None, identity: None, mismatch: None }
    }
}

/// The post-flash check's read of one pack over the installation's RS485-1/2 port, only while the bus is quiet: the
/// same reads as a flash's before and after (0x51, String 2, the identity 64/03 where the build shows it, 0x47, 0x42),
/// compared with the state pinned for `attempt`. Reads only. Under the bus reservation: the port must still be the
/// installation's, and a monitor that holds it is never stopped (the check comes before reconnecting).
#[tauri::command]
pub async fn firmware_recheck(app: AppHandle, state: State<'_, AppState>, installation: String, port: String, address: u8, attempt: Option<u64>) -> Result<Recheck, String> {
    if state.flashing.load(Ordering::SeqCst) {
        return Err(FLASHING_TEXT.into());
    }
    let to_text = |e: maint::MaintError| serde_json::to_string(&e).unwrap_or_default();
    let _port_slot = crate::control::reserve_bus_wait(&state).ok_or("the port is busy with another operation")?;
    let key = maint::pack_key(&port).map_err(to_text)?;
    let inst = maint::installation(&state, &installation).map_err(to_text)?;
    if let Some(reason) = recheck_port(crate::maint_store::pack_port(&inst).and_then(|p| maint::pack_key(p).ok()).as_deref(), &key) {
        return Err(to_text(maint::refused(reason)));
    }
    let main = state.main.lock().map_err(|e| e.to_string())?.clone();
    if maint::must_stop_monitor(main.as_ref(), &key) {
        return Ok(Recheck::nothing("monitor", None));
    }
    let mut link = maint::open_pack_for(&state, &app, &key).map_err(to_text)?;
    match bus::listen(&mut link, &SystemClock::new(), maint::LISTEN) {
        Ok(t) if t.quiet() => {}
        Ok(_) => return Ok(Recheck::nothing("traffic", None)),
        Err(e) => return Ok(Recheck::nothing("error", Some(e.to_string()))),
    }
    let info = link.device_info(address).ok();
    let serial = maint::string2(&mut link, address);
    let found = crate::bench::rs485_marker(&mut link, address);
    let now = session::PackState { parameters: link.parameters(address).ok(), telemetry: link.telemetry(address).ok() };
    let name = now.parameters.as_ref().map(|p| p.device_name.clone());
    let was = attempt.and_then(|a| pinned(&installation, &key, address, a));
    let checked = was.as_ref().map(|w| image_result(&w.image, info.as_ref().map(|i| i.firmware_version.as_str()), &found));
    let after = flash_check::Side::new(serial, Some(&found), None, &now);
    let log = was.as_ref().and_then(|w| w.log_id.map(|l| (l, w.attempt)));
    let comparison = was.map(|w| flash_check::compare(w.side, after, &w.state, &now));
    // kept with that attempt's outcome only (its log, installation, address and attempt); a failure loses only this
    if let (Some((log, attempt)), Some(c)) = (log, comparison.as_ref()) {
        let check = outcome_check(Some(c), checked.as_ref().map(ImageResult::key));
        if let Err(e) = maint::with_store(&state, |s| s.put_recheck(log, &installation, address, attempt, &check, crate::history::now_ms())) {
            maint::event(&state, Some(&installation), &format!("post-flash check not kept: {e:?}"));
        }
    }
    maint::event(&state, Some(&installation), &format!("post-flash check address={address} compare={} identity={}", comparison.as_ref().map_or("-", |c| c.verdict), checked.as_ref().map_or("-", ImageResult::key)));
    let mismatch = match &checked {
        Some(ImageResult::Mismatch(m)) => Some(m.clone()),
        _ => None,
    };
    Ok(Recheck { bus: "quiet", error: None, info, name, comparison, identity: checked.as_ref().map(ImageResult::key), mismatch })
}

/// The post-flash check reads only on the installation's own RS485-1/2 port: none set up any more ("no-port"), or another
/// one since the check began ("port-changed": end the check and search again).
pub fn recheck_port(now: Option<&str>, check: &str) -> Option<&'static str> {
    match now {
        None => Some("no-port"),
        Some(p) if p != check => Some("port-changed"),
        Some(_) => None,
    }
}

/// „Nachkontrolle beenden“: the states pinned for that installation's port go; a later read compares with nothing.
#[tauri::command]
pub async fn firmware_post_end(installation: String, port: String) -> Result<(), String> {
    let key = maint::pack_key(&port).map_err(|e| serde_json::to_string(&e).unwrap_or_default())?;
    unpin(&installation, &key, None);
    Ok(())
}

/// Validates everything again, then the kept checks before the restart (design: simple flash flow): no other pack
/// pending in its bootloader, on any endpoint (`maint::pending_refusal`). With an `installation` (the pack bus panel, on
/// its own RS485-1/2 port) a patched master with its marker on is released before a non-maintenance image (C'), the
/// master's serial number matches (right bank) and the target's String 2 is the board stored for its address (when both
/// are known). Without one („Platine flashen“) the board is known by its String 2 alone: the proof and hard-stop sighting
/// of every place where it is the current board end, and the board's marker is checked over RS485-1/2 where its build
/// shows it there (image flag bit 4) and cleared before an image without the maintenance functions; the board must be
/// the one the search showed (`expected`, its String 2). Quiet bus and the target's
/// 0x51/0x47 are the flash's own preflight. Flashes on its own thread and returns at once. Refusals reach the UI as a JSON
/// string of `MaintError`. `series`: a pack of a confirmed flash series (`firmware_series_begin`), the list as confirmed;
/// the series phrase confirms it, every check stays, and any refusal ends the series.
#[tauri::command]
#[allow(clippy::too_many_arguments)] // each argument is one value from the UI
pub async fn firmware_start(app: AppHandle, state: State<'_, AppState>, port: String, address: u8, path: String, allow_custom: bool, expected_sha256: String, confirmation: String, lang: String, installation: Option<String>, expected: Option<String>, series: Option<SeriesStart>) -> Result<FlashStarted, String> {
    let l = self::lang(&lang);
    if !openbms_proto::address::is_dip(address) {
        return Err(flash_error(&openbms_flash::Error::Address(address)));
    }
    // Re-read the file and bind the confirmation to the exact code hash shown in the UI.
    // a series pack's refusal, wherever it returns, ends the series
    let mut ends = SeriesEnds(series.as_ref().map(|s| s.run));
    let (image, info) = read_image(&path, allow_custom, l)?;
    confirmed_image(&info, &expected_sha256, l)?;
    let confirmed = match &series {
        Some(sr) => series_confirmation_ok(sr.listed.len(), info.custom, &confirmation),
        None => confirmation_ok(address, info.custom, &confirmation),
    };
    if !confirmed {
        return Err(flash_error(&openbms_flash::Error::Cancelled));
    }
    let to_text = |e: maint::MaintError| serde_json::to_string(&e).unwrap_or_default();
    let port_slot = crate::control::reserve_bus_wait(&state)
        .ok_or_else(|| l.pick("Der Port wird bereits verwendet", "the port is busy with another operation").to_string())?;
    let _action = maint::begin_action(&state, "flash");
    // the endpoint key as the UI formed it: the pending record below is written and checked under this one key
    let key = maint::pack_key(&port).map_err(to_text)?;
    // a series pack: admitted and marked running in one step, no other begin or start can come between
    if let Some(sr) = &series {
        if !series_lock().admit(sr.run, installation.as_deref(), &key, &info.sha256, info.custom, &sr.listed, address) {
            return Err(to_text(maint::refused("series-not-confirmed")));
        }
        // a series never passes a pending record, not even of its own pack
        series_pending(&state).map_err(to_text)?;
    }
    // a single flash: admitted against the series in one step, until its end
    let single = if series.is_none() { Some(admit_single().map_err(to_text)?) } else { None };
    maint::pending_check(&state.maint, &key, address).map_err(to_text)?;
    let inst = installation.as_deref().map(|id| maint::installation(&state, id)).transpose().map_err(to_text)?;
    let kind = maint_kind(info.kind);
    // C' belongs to the installation's master. Its own trusted RS485-1/2 status on the port being flashed decides first
    // (the CAN socket's adapter may reach another bank); else a read over the CAN socket, else the marker last seen
    // (`u0_marker`). Decided once the port is open.
    let mut master_pending = None;
    if let (Some(owner), 0) = (&inst, address) {
        // not kept yet: the CAN socket's adapter may reach another bank (`can_decides` below)
        let fresh = if owner.control.is_some() { maint::read_master_unkept(&state, owner).ok() } else { None };
        let last_on = maint::with_store(&state, |s| s.marker_last_on(&owner.id)).map_err(to_text)?;
        master_pending = Some((last_on, fresh));
    }
    let marker: Option<&'static str> = None;
    if !try_begin(&state.flashing) {
        return Err(l.pick("Ein Firmware-Update läuft bereits", "a firmware update is already running").into());
    }
    let slot = FlashSlot(state.flashing.clone());
    // the pack's live 64/03 finding of this connection no longer holds once its flash begins (the stored proof ends with
    // the pending record below); the next CAN connect confirms or replaces the provisional proof
    crate::bank::clear_live(&state, crate::link_now(&state).gen, address);
    // the UI is told, so it shows "not connected" instead of counting a lost connection
    stop_monitor_and_tell(&state, &app)?;
    let mut link = open_port(&key)?;
    // `found_before`: the identity the board shows over RS485-1/2 before (image flag bit 4), for the comparison and
    // the bench marker; read on a quiet bus only
    let (bank, target, marker, found_before) = match &inst {
        Some(i) => {
            // traffic refuses at once: no 0xA4 checks skipped for a bus that is quiet only by the preflight
            quiet_first(&bus::listen(&mut link, &SystemClock::new(), maint::LISTEN).map_err(|e| flash_error(&e))?).map_err(|e| flash_error(&e))?;
            let bank = match maint::check_bank(&state.maint, i, &mut link).map_err(to_text)? {
                maint::Bank::Mismatch(serial) => return Err(to_text(maint::MaintError::OtherBank { serial })),
                maint::Bank::Match => "match",
                maint::Bank::Stored(_) => "stored",
                maint::Bank::Unchecked => "unchecked",
            };
            // another board than the one stored for its address is not flashed. Its String 2 goes with the pending
            // record: only that board's answer clears it.
            let (target, canonical) = maint::check_target_board(&state.maint, i, address, &mut link).map_err(to_text)?;
            let board = target.as_deref().filter(|_| canonical);
            if series.as_ref().is_some_and(|sr| !series_lock().target_matches(sr.run, address, board)) {
                return Err(to_text(maint::refused("series-target-changed")));
            }
            // a pending pack only as the same board, before anything is changed on it (a refused flash clears no marker)
            let pending_now = maint::with_store(&state, |s| s.all_pending()).map_err(to_text)?;
            maint::pending_same_board(&pending_now, &key, address, target.as_deref()).map_err(to_text)?;
            let found = crate::bench::rs485_marker(&mut link, address);
            let marker = match master_pending {
                Some((last_on, fresh)) => {
                    let u0_decides = found.trusted && matches!(found.state.map(|s| s.marker()), Some(openbms_proto::MarkerWord::On | openbms_proto::MarkerWord::Off));
                    let can = fresh.as_ref().filter(|_| !u0_decides).and_then(|o| o.for_board(board, || {
                        let (battery, canonical) = link.serial_canonical(0, openbms_proto::serial::Which::Battery).ok()?;
                        crate::maint_store::real(&battery).filter(|_| canonical).map(String::from)
                    })).filter(|m| matches!(m, Master::No0x64)
                        || (m.caps().is_some() && matches!(m.marker(), Some(openbms_proto::MarkerWord::On | openbms_proto::MarkerWord::Off))));
                    if u0_decides {
                        // seen on: kept before anything is sent, so a failed clear still protects the next attempt
                        maint::keep_master_read(&state, &i.id, &found.master).map_err(to_text)?;
                        let m = match crate::bench::bench_marker(&mut link, &found, address, kind) {
                            Ok(m) => m,
                            Err(e) => {
                                // cleared, but the master polls its slaves again: the flash is refused, the marker is off
                                if matches!(&e, maint::MaintError::Refused { reason } if reason == "bench-dip-on") {
                                    let _ = maint::keep_master_released(&state, &i.id, &released(&found.master));
                                    // the count a halt kept belongs to that halt, not to a later one
                                    let _ = maint::with_store(&state, |s| s.clear_expected_slaves(&i.id));
                                }
                                return Err(to_text(e));
                            }
                        };
                        if m == "released" {
                            maint::event(&state, Some(&i.id), &format!("flash: marker of pack {address} cleared over RS485-1/2"));
                            maint::keep_master_released(&state, &i.id, &released(&found.master)).map_err(to_text)?;
                            // as after a release from the panel: the count the halt kept is used up
                            maint::with_store(&state, |s| s.clear_expected_slaves(&i.id)).map_err(to_text)?;
                        }
                        Some(m)
                    } else if let Some(m) = can {
                        maint::keep_master_read(&state, &i.id, m).map_err(to_text)?;
                        master_marker_check(address, kind, Some(m), last_on).map_err(|k| to_text(maint::refused(k)))?
                    } else {
                        // nothing trusted on either side (a foreign word counts as nothing): the marker last seen decides
                        Some(u0_marker("unchecked", last_on, kind).map_err(|k| to_text(maint::refused(k)))?)
                    }
                }
                None => marker,
            };
            (bank, target, marker, found)
        }
        None => {
            // the board shown at the search, before anything changes on it
            let target = maint::string2(&mut link, address);
            crate::bench::chosen_board(expected.as_deref(), target.as_deref()).map_err(to_text)?;
            let pending_now = maint::with_store(&state, |s| s.all_pending()).map_err(to_text)?;
            maint::pending_same_board(&pending_now, &key, address, target.as_deref()).map_err(to_text)?;
            let found = crate::bench::rs485_marker(&mut link, address);
            let m = crate::bench::bench_marker(&mut link, &found, address, kind).map_err(to_text)?;
            if m == "released" {
                maint::event(&state, None, &format!("bench flash: marker of pack {address} cleared over RS485-1/2"));
            }
            let marker = Some(m);
            ("none", target, marker, found)
        }
    };
    let (mut log, log_path, log_id) = new_log(&app, &state, installation.as_deref(), address, "flash", Some(&info.release))?;
    writeln!(log, "CONFIRMED target={address} code_sha256={} release={} custom={} source=app bank={bank} string2={}", info.sha256, info.release, info.custom, target.as_deref().unwrap_or("-")).map_err(|e| e.to_string())?;
    // written before the restart, so a crash or power loss leaves it behind; in the same transaction the version proof
    // and the hard-stop observation of its places end (also for a flash that breaks off): all or nothing, so a failed
    // step leaves no pending record. Only a finished flash of an image with the patch functions sets the proof again,
    // for the String 2 read back.
    let (pending, places) = maint::with_store(&state, |s| {
        let places = match (&inst, target.as_deref()) {
            (Some(i), _) => vec![(i.id.clone(), address)],
            (None, Some(serial)) => crate::bench::places_of(s, serial)?,
            (None, None) => vec![],
        };
        let now = crate::history::now_ms();
        // the image evidence of its places ends here, what they were seen running included (`replace_image_evidence`)
        let pending = s.add_pending_with(&key, address, &info.release, target.as_deref(), installation.as_deref(), now, |s| s.replace_image_evidence(&places, None, now).map(|_| ()))?;
        Ok((pending, places))
    }).map_err(to_text)?;
    maint::live_pending(&state);
    maint::event(&state, installation.as_deref(), &format!("flash start address={address} release={} custom={} bank={bank} marker={} places={} log={}", info.release, info.custom, marker.unwrap_or("-"), places.len(), log_path.display()));
    let patch_image = known::patch_image(&info.sha256);
    // the bit-3 direction of the image flashed (None: no patch functions)
    let positive_after = known::patch_by_code(&info.sha256)
        .filter(|b| b.caps().is_some())
        .map(|b| openbms_proto::access::positive_build(openbms_proto::access::Patch::Version(b.patch), Some(b.flags)));
    let store = state.maint.clone();
    let stored = target.clone();
    let attempt = next_attempt();
    // a state pinned by an earlier attempt at this address never stands for this one (also when this one breaks off)
    if let Some(i) = installation.as_deref() {
        unpin(i, &key, Some(address));
    }
    // a series pack: its end decides whether the next one may start
    let in_series = series.as_ref().map(|sr| (sr.run, info.clone()));
    // started: from here the flash's own end decides
    ends.0 = None;
    std::thread::spawn(move || {
        let mut last = None;
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            session::flash_with_progress(&mut link, address, &image, &mut log, session::Options::default(), &mut |p| {
                last = Some(p);
                let _ = app.emit("firmware-progress", progress_event(attempt, p));
            })
        }));
        // a panic inside the flash counts as a failure at the last reported stage
        let ok = matches!(result, Ok(Ok(_)));
        // before the port is closed: a failed flash asks the pack for 0x51/0x47 on this link
        let pending_after = maint::pending_after_flash(address, stored.as_deref(), ok, last, &mut link);
        // after a finished flash: the board's String 2 and identity again, for the proof and the comparison
        let mut comparison = None;
        // the identity it reports afterwards is the image flashed (a listed build by its build ID, an original none)
        let mut answered = false;
        let mut mismatch: Option<String> = None;
        let mut identity = "unchecked";
        let mut evidence = ImageEvidence { ambiguous: places.len() > 1, ..Default::default() };
        let mut stored_proof = false;
        let mut board = None;
        // what the board reports after the flash: its String 2 (an after-only serial too), 0x51 and its 64/03 if it answered
        let mut readback = None;
        if let Ok(Ok(r)) = &result {
            let serial_after = if in_series.is_some() { maint::canonical_string2(&mut link, address) } else { maint::string2(&mut link, address) };
            let found_after = crate::bench::rs485_marker(&mut link, address);
            let checked = image_result(&info, Some(&r.after.firmware_version), &found_after);
            answered = checked == ImageResult::Match;
            identity = checked.key();
            if let ImageResult::Mismatch(reported) = checked {
                mismatch = Some(reported);
            }
            let _ = writeln!(log, "IDENTITY after={} expected={} answered={answered}", found_after.info.map(|i| format!("{} {}", i.version(), i.build_id_hex())).unwrap_or_else(|| "-".into()), known::patch_by_code(&info.sha256).map_or("-", |b| b.build_id));
            board = proof_serial(stored.as_deref(), serial_after.clone());
            readback = serial_after.clone().map(|s| (s, crate::ai_live::device_of(&r.after), found_after.info.map(|i| crate::ai_live::info_seen(&i))));
            let before = flash_check::Side::new(stored.clone(), Some(&found_before), None, &r.state_before);
            // the post-flash check compares later reads against this state (`firmware_recheck`)
            if let Some(i) = installation.as_deref() {
                pin(Pinned { installation: i.into(), key: key.clone(), address, attempt, log_id, side: before.clone(), state: r.state_before.clone(), image: info.clone() });
            }
            let after = flash_check::Side::new(serial_after, Some(&found_after), positive_after, &r.state_after);
            let mut c = flash_check::compare(before, after, &r.state_before, &r.state_after);
            // another identity than the image flashed is a difference; none where one was expected leaves it open
            if !answered && c.verdict != "differs" {
                c.verdict = if mismatch.is_some() { "differs" } else { "incomplete" };
            }
            let _ = writeln!(log, "{}", flash_check::summary(&c));
            comparison = Some(c);
        }
        let mut kept = true;
        if let maint::AfterFlash::Clear(how) = pending_after {
            let update = maint::with_store_arc(&store, |s| s.atomic(|s| {
                let now = crate::history::now_ms();
                s.clear_pending(pending, how, now)?;
                let Some(serial) = board.as_deref() else { return Ok((false, false)) };
                let current = match &installation {
                    Some(_) => places.clone(),
                    None => crate::bench::places_of(s, serial)?,
                };
                let proof = patch_image.filter(|_| answered && !evidence.ambiguous).map(|r| (serial, r));
                let stored = s.replace_image_evidence(&current, proof, now)?;
                Ok((current.len() > 1, stored))
            }));
            match update {
                Ok((ambiguous, stored)) => { evidence.ambiguous |= ambiguous; stored_proof = stored; kept = false; }
                Err(e) => evidence.error = Some(store_error(e)),
            }
        }
        // the firmware it was seen running (D6): only for an installation-bound flash (one owner) and only when the
        // String 2 read back is the place's current board; OEM always, EXT only when it answered (the start removed the
        // old row, so nothing of the image before comes back). A failure only loses this evidence.
        if let (Some(inst), Some((serial, (oem, can), ext))) = (installation.as_deref(), &readback) {
            let kept = maint::with_store_arc(&store, |s| s.atomic(|s| {
                let Some(board) = s.firmware_board(inst, address, serial)? else { return Ok(()) };
                let now = crate::history::now_ms();
                s.put_firmware_oem(inst, address, board, *oem, *can, now, 0, "flash")?;
                if let Some(seen) = ext {
                    s.put_firmware_ext(inst, address, board, seen, now, 0, "flash")?;
                }
                Ok(())
            }));
            if let Err(e) = kept {
                let _ = writeln!(log, "FIRMWARE-SEEN not kept: {e:?}");
            }
        }
        // owed by an image with the patch functions, for its place (a bench board known nowhere has none)
        evidence.proof = proof_state(patch_image.is_some() && (installation.is_some() || !places.is_empty()), stored_proof, evidence.error.is_some());
        let pending = kept;
        drop(link);
        let log = log_path.display().to_string();
        let done = match result {
            Ok(Ok(r)) => FirmwareDone { attempt, ok: true, error: None, stage: None, written: true, before: Some(r.before), after: Some(r.after), log, pending, log_error: r.log_error, comparison, recovered_at: None, recovery: false, mismatch, identity, evidence },
            Ok(Err(e)) => FirmwareDone { attempt, ok: false, error: Some(flash_error(&e)), stage: last.map(stage_name), written: written(last), before: None, after: None, log, pending, log_error: None, comparison: None, recovered_at: None, recovery: false, mismatch: None, identity, evidence },
            Err(_) => FirmwareDone { attempt, ok: false, error: Some(l.pick("Interner Fehler", "internal error").into()), stage: last.map(stage_name), written: written(last), before: None, after: None, log, pending, log_error: None, comparison: None, recovered_at: None, recovery: false, mismatch: None, identity, evidence },
        };
        let state = app.state::<AppState>();
        // the records changed (cleared, or kept open): the live list follows
        maint::live_pending(&state);
        maint::event(&state, installation.as_deref(), &format!("flash done address={address} ok={} stage={:?} error={:?} log_error={:?} compare={} mismatch={:?} evidence={:?}", done.ok, done.stage, done.error, done.log_error, done.comparison.as_ref().map_or("-", |c| c.verdict), done.mismatch, done.evidence));
        // the series' decision first, so the outcome can name a stop; the flash slot is still held, nothing starts meanwhile
        let step = in_series.as_ref().map(|(run, info)| {
            let clean = answered && done.evidence.error.is_none() && proof_kept(&done.evidence) && series_clean(done.ok, done.pending, done.comparison.as_ref().map(|c| c.verdict), done.after.as_ref().map(|a| a.firmware_version.as_str()), info);
            let step = series_lock().step(*run, address, clean);
            maint::event(&state, installation.as_deref(), &format!("flash series {run} pack={address} clean={clean} goes_on={}", step == SeriesStep::GoesOn));
            (*run, step)
        });
        if let Some(id) = log_id {
            let result = log_result(&done, &info);
            // the log's result does not depend on its outcome: a failure to keep that is only logged
            let outcome = outcome_of(installation.as_deref(), log_id, address, step, &done);
            match maint::with_store_arc(&store, |s| s.finish_log(id, result, outcome.as_ref())) {
                Ok(None) => {}
                Ok(Some(err)) => maint::event(&state, installation.as_deref(), &format!("flash outcome not kept: {err}")),
                Err(err) => maint::event(&state, installation.as_deref(), &format!("flash log result not kept: {err:?}")),
            }
        }
        drop(single);
        drop(slot);
        drop(port_slot);
        let _ = app.emit("firmware-done", done);
    });
    Ok(FlashStarted { attempt, bank, marker })
}

/// The phrase a recovery is confirmed with (no pack address: the bootloader has none).
pub fn recovery_confirmation_ok(custom: bool, typed: &str) -> bool {
    typed.trim() == if custom { "RECOVER CUSTOM" } else { "RECOVER" }
}

/// Recovery, step 1: whether a bootloader already answers on the RS485-1/2 port `port` (`maint::pack_key`): one R F L,
/// no reset, no write. Ok: its packet size (256).
#[tauri::command]
pub async fn firmware_recovery_probe(app: AppHandle, state: State<'_, AppState>, port: String, lang: String) -> Result<u16, String> {
    let l = self::lang(&lang);
    if state.flashing.load(Ordering::SeqCst) {
        return Err(l.pick("Ein Firmware-Update läuft bereits", "a firmware update is already running").into());
    }
    let to_text = |e: maint::MaintError| serde_json::to_string(&e).unwrap_or_default();
    let _port_slot = crate::control::reserve_bus_wait(&state)
        .ok_or_else(|| l.pick("Der Port wird bereits verwendet", "the port is busy with another operation").to_string())?;
    let key = maint::pack_key(&port).map_err(to_text)?;
    stop_monitor_and_tell(&state, &app)?;
    let mut link = open_port(&key)?;
    tauri::async_runtime::spawn_blocking(move || session::probe_bootloader(&mut link, &mut std::io::sink(), session::Options::default()))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| flash_error(&e))
}

/// Recovery, step 2: flash a board whose bootloader already answers (it has no application to restart), over the
/// RS485-1/2 port `port`. The operator has confirmed that exactly one board is on the line: the bootloader has no pack
/// address. The same image checks and progress/done events as a flash; afterwards the application is looked for at
/// every DIP address, and a pending record of that board at that address is cleared.
#[allow(clippy::too_many_arguments)] // each argument is one value from the UI
#[tauri::command]
pub async fn firmware_recovery_start(app: AppHandle, state: State<'_, AppState>, port: String, path: String, allow_custom: bool, expected_sha256: String, confirmation: String, lang: String) -> Result<u64, String> {
    let l = self::lang(&lang);
    let (image, info) = read_image(&path, allow_custom, l)?;
    confirmed_image(&info, &expected_sha256, l)?;
    if !recovery_confirmation_ok(info.custom, &confirmation) {
        return Err(flash_error(&openbms_flash::Error::Cancelled));
    }
    let to_text = |e: maint::MaintError| serde_json::to_string(&e).unwrap_or_default();
    let port_slot = crate::control::reserve_bus_wait(&state)
        .ok_or_else(|| l.pick("Der Port wird bereits verwendet", "the port is busy with another operation").to_string())?;
    let _action = maint::begin_action(&state, "flash");
    let key = maint::pack_key(&port).map_err(to_text)?;
    // a recovery: admitted against the series in one step, until its end
    let single = admit_single().map_err(to_text)?;
    if !try_begin(&state.flashing) {
        return Err(l.pick("Ein Firmware-Update läuft bereits", "a firmware update is already running").into());
    }
    let slot = FlashSlot(state.flashing.clone());
    stop_monitor_and_tell(&state, &app)?;
    let mut link = open_port(&key)?;
    let (mut log, log_path, log_id) = new_log(&app, &state, None, 0, "recovery", Some(&info.release))?;
    writeln!(log, "CONFIRMED recovery code_sha256={} release={} custom={} source=app one_board_confirmed=true", info.sha256, info.release, info.custom).map_err(|e| e.to_string())?;
    // written before anything is sent, so a crash or a break after W F E leaves it: every normal flash is refused until
    // it is settled (a recovery itself is not)
    let record = maint::with_store(&state, |s| s.add_pending(&key, maint::RECOVERY_PACK, &info.release, None, crate::history::now_ms())).map_err(to_text)?;
    maint::live_pending(&state);
    maint::event(&state, None, &format!("recovery start release={} custom={} log={}", info.release, info.custom, log_path.display()));
    let store = state.maint.clone();
    let attempt = next_attempt();
    std::thread::spawn(move || {
        let mut last = None;
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            session::recover_with_progress(&mut link, &image, &mut log, session::Options::default(), &mut |p| {
                last = Some(p);
                let _ = app.emit("firmware-progress", progress_event(attempt, p));
            })
        }));
        let mut rec_mismatch = None;
        let mut identity = "unchecked";
        let mut board = None;
        if let Ok(Ok(r)) = &result {
            if let Some((address, app_info)) = &r.found {
                let serial = maint::string2(&mut link, *address);
                let found = crate::bench::rs485_marker(&mut link, *address);
                let checked = image_result(&info, Some(&app_info.firmware_version), &found);
                identity = checked.key();
                let release = match checked {
                    ImageResult::Match => known::patch_image(&info.sha256),
                    ImageResult::Unchecked => None,
                    ImageResult::Mismatch(reported) => {
                        rec_mismatch = Some(reported);
                        None
                    }
                };
                board = serial.map(|s| (*address, s, release));
            }
        }
        let ok = matches!(result, Ok(Ok(_)));
        let mut evidence = ImageEvidence::default();
        let mut kept = true;
        let (mut stored, mut placed) = (false, board.is_none());
        if let Some(how) = maint::recovery_record_after(ok, last) {
            let board = board.as_ref().map(|(address, serial, release)| (*address, serial.as_str(), *release));
            match maint::with_store_arc(&store, |s| s.finish_recovery(record, &key, board, how, crate::history::now_ms())) {
                Ok((ambiguous, s, p)) => {
                    evidence.ambiguous = ambiguous;
                    (stored, placed) = (s, p || placed);
                    kept = false;
                }
                Err(e) => evidence.error = Some(store_error(e)),
            }
        }
        // a recovered board with a stored place owes the proof of a patched image; one with no serial read back too
        evidence.proof = proof_state(known::patch_image(&info.sha256).is_some() && ok && placed, stored, evidence.error.is_some());
        drop(link);
        let log = log_path.display().to_string();
        let done = match result {
            Ok(Ok(r)) => FirmwareDone { attempt, ok: true, error: None, stage: None, written: true, before: None, after: r.found.as_ref().map(|(_, i)| i.clone()), log, pending: kept, log_error: r.log_error, comparison: None, recovered_at: r.found.map(|(a, _)| a), recovery: true, mismatch: rec_mismatch, identity, evidence },
            Ok(Err(e)) => FirmwareDone { attempt, ok: false, error: Some(flash_error(&e)), stage: last.map(stage_name), written: written(last), before: None, after: None, log, pending: kept, log_error: None, comparison: None, recovered_at: None, recovery: true, mismatch: None, identity, evidence },
            Err(_) => FirmwareDone { attempt, ok: false, error: Some(l.pick("Interner Fehler", "internal error").into()), stage: last.map(stage_name), written: written(last), before: None, after: None, log, pending: kept, log_error: None, comparison: None, recovered_at: None, recovery: true, mismatch: None, identity, evidence },
        };
        let state = app.state::<AppState>();
        maint::live_pending(&state);
        maint::event(&state, None, &format!("recovery done ok={} found={:?} stage={:?} error={:?} mismatch={:?} evidence={:?}", done.ok, done.recovered_at, done.stage, done.error, done.mismatch, done.evidence));
        if let Some(id) = log_id {
            let _ = maint::with_store_arc(&store, |s| s.set_log_result(id, log_result(&done, &info)));
        }
        drop(single);
        drop(slot);
        drop(port_slot);
        let _ = app.emit("firmware-done", done);
    });
    Ok(attempt)
}

/// The String 2 a version proof after a finished patched flash is bound to: the one read back, and only if it is the
/// board read before the flash (when that was read).
pub fn proof_serial(before: Option<&str>, after: Option<String>) -> Option<String> {
    after.filter(|a| before.is_none_or(|b| b == a))
}

/// The first listen of a flash with checks: any traffic refuses, before any 0xA4.
pub fn quiet_first(t: &bus::Traffic) -> openbms_flash::Result<()> {
    if t.quiet() { Ok(()) } else { Err(openbms_flash::Error::BusBusy(t.bytes)) }
}

fn maint_kind(kind: &str) -> known::ImageKind {
    match kind {
        "original" => known::ImageKind::Original,
        "maintenance" => known::ImageKind::Maintenance,
        _ => known::ImageKind::Custom,
    }
}

/// Show a firmware log (or the log folder) in the file manager.
#[tauri::command]
pub fn reveal_firmware_logs(app: AppHandle, path: Option<String>) -> Result<(), String> {
    reveal(&logs_dir(&app)?, path)
}

/// The private rules the browser simulator mirrors, for its vectors (`sim_vectors.rs`).
#[cfg(test)]
pub(crate) mod sim_rules {
    use super::*;

    pub fn version_fits(reported: &str, info: &ImageInfo) -> bool {
        super::version_fits(reported, info)
    }

    /// The key and, for a mismatch, what the board reports.
    pub fn image_result(info: &ImageInfo, reported: Option<&str>, found: &crate::marker::Found) -> (&'static str, Option<String>) {
        match super::image_result(info, reported, found) {
            ImageResult::Mismatch(s) => ("mismatch", Some(s)),
            r => (r.key(), None),
        }
    }

    /// `log_result` of a run with these outcomes (everything else as after a plain flash).
    #[allow(clippy::too_many_arguments)]
    pub fn log_result(ok: bool, pending: bool, evidence_error: Option<&str>, proof: &'static str, mismatch: Option<&str>, recovery: bool, verdict: Option<&'static str>, after: Option<&str>, info: &ImageInfo) -> &'static str {
        let comparison = verdict.map(|verdict| crate::flash_check::Comparison {
            before: Default::default(), after: Default::default(), identity: "same", params: Some(vec![]), switches: Some(vec![]), charge: Some(false), verdict,
        });
        let done = FirmwareDone {
            attempt: 1, ok, error: None, stage: None, written: true, before: None,
            after: after.map(|v| DeviceInfo { device_name: "SIM".into(), firmware_version: v.into(), can_protocol: String::new() }),
            log: String::new(), pending, log_error: None, comparison, recovered_at: None, recovery, mismatch: mismatch.map(String::from), identity: "match",
            evidence: ImageEvidence { ambiguous: false, error: evidence_error.map(String::from), proof },
        };
        super::log_result(&done, info)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    #[test]
    fn confirmation_requires_exact_phrase() {
        assert!(confirmation_ok(3, false, "FLASH 3"));
        assert!(confirmation_ok(3, false, "  FLASH 3 "));
        assert!(!confirmation_ok(3, false, "FLASH 4"));
        assert!(!confirmation_ok(3, false, "flash 3"));
        assert!(!confirmation_ok(3, false, "FLASH 3 now"));
        assert!(!confirmation_ok(3, false, ""));
    }

    #[test]
    fn custom_image_needs_its_own_phrase() {
        assert!(confirmation_ok(3, true, "FLASH CUSTOM 3"));
        assert!(!confirmation_ok(3, true, "FLASH 3"));
        assert!(!confirmation_ok(3, false, "FLASH CUSTOM 3"));
        assert!(!confirmation_ok(3, true, "FLASH CUSTOM 4"));
    }

    #[test]
    fn log_name_is_a_plain_file_name() {
        // 2026-01-02 03:04:05 UTC
        let name = log_name(1_767_323_045, None, 7, "16.06.05 SP80");
        assert_eq!(name, "20260102-030405Z_pack7_16.06.05_SP80.log");
        assert!(!name.contains(['/', '\\', ':', ' ']));
        // with its installation, whose id cannot leave the folder either
        assert_eq!(log_name(1_767_323_045, Some("inst-1a/../x"), 0, "inspect"), "20260102-030405Z_inst-1a_.._x_pack0_inspect.log");
    }

    #[test]
    fn utc_stamp_handles_leap_day() {
        // 2024-02-29 23:59:59 UTC
        assert_eq!(utc_stamp(1_709_251_199), "20240229-235959Z");
    }

    #[test]
    fn the_master_marker_is_checked_for_the_installation_whatever_endpoint() {
        use openbms_flash::maint::policy::Patch;
        use openbms_proto::{ExtInfo, MaintState};
        let info = ExtInfo { format: 5, base: [16, 6, 13], patch: [1, 5], build_id: [0x89, 0xD8, 0x5C, 0x61, 0xB4, 0x0E, 0x03, 0xDA], hard_stop: None, power_rtc: false, pack_cutoff: false , reserved_flags: 0, read_caps: 0, patch_rev: 4, uart0: false };
        let with = |word: u32| Master::Patched { patch: Patch::recognise(info).unwrap(), state: Some(MaintState { marker_word: word, effective_slaves: 0 }) };
        let (on, off) = (with(0), with(u32::MAX));
        let (orig, maint) = (known::ImageKind::Original, known::ImageKind::Maintenance);
        // a patched master without a valid state (lost or foreign 02): the marker last seen counts
        let none = Master::Patched { patch: Patch::recognise(info).unwrap(), state: None };
        let foreign = with(0x1234_5678);
        for m in [&none, &foreign] {
            assert_eq!(master_marker_check(0, orig, Some(m), true), Err("release-master-first-unread"));
            assert_eq!(master_marker_check(0, orig, Some(m), false), Ok(Some("unchecked")));
        }
        assert_eq!(master_marker_check(0, orig, Some(&Master::UnknownPatch(None)), true), Err("release-master-first-unread"));
        // fresh read: the marker decides
        assert_eq!(master_marker_check(0, orig, Some(&on), false), Err("release-master-first"));
        assert_eq!(master_marker_check(0, maint, Some(&on), true), Ok(Some("checked")));
        assert_eq!(master_marker_check(0, orig, Some(&off), true), Ok(Some("checked")));
        // no control channel or no answer: the marker last seen on refuses, else the flash goes on marked unchecked
        for fresh in [None, Some(&Master::Unknown)] {
            assert_eq!(master_marker_check(0, orig, fresh, true), Err("release-master-first-unread"));
            assert_eq!(master_marker_check(0, known::ImageKind::Custom, fresh, true), Err("release-master-first-unread"));
            assert_eq!(master_marker_check(0, orig, fresh, false), Ok(Some("unchecked")));
            assert_eq!(master_marker_check(0, maint, fresh, true), Ok(Some("unchecked-on")));
        }
        // RTN 04 with a marker kept on: latent; a patched image says so, original to original goes on unchecked
        assert_eq!(master_marker_check(0, maint, Some(&Master::No0x64), true), Ok(Some("latent")));
        assert_eq!(master_marker_check(0, orig, Some(&Master::No0x64), true), Ok(Some("unchecked")));
        assert_eq!(master_marker_check(0, orig, Some(&Master::No0x64), false), Ok(Some("unchecked")));
        // without a CAN read the master's own RS485-1/2 status decides, in both directions of a stale history
        assert_eq!(u0_marker("checked", true, orig), Ok("checked"));
        assert_eq!(u0_marker("released", false, orig), Ok("released"));
        // nothing shown there (silence looks like an original): a marker last seen on refuses an image without
        // maintenance functions, whatever the master is
        assert_eq!(u0_marker("unchecked", true, orig), Err("release-master-first-unread"));
        assert_eq!(u0_marker("unchecked", true, known::ImageKind::Custom), Err("release-master-first-unread"));
        assert_eq!(u0_marker("unchecked", true, maint), Ok("unchecked-on"), "the result says it was last seen on");
        assert_eq!(u0_marker("unchecked", false, orig), Ok("unchecked"));
        // another address: no marker question
        assert_eq!(master_marker_check(3, orig, Some(&on), true), Ok(None));
    }

    #[test]
    fn a_proof_after_a_patched_flash_needs_the_same_board_read_back() {
        assert_eq!(proof_serial(Some("SYN-3"), Some("SYN-3".into())).as_deref(), Some("SYN-3"));
        assert_eq!(proof_serial(None, Some("SYN-3".into())).as_deref(), Some("SYN-3"));
        assert_eq!(proof_serial(Some("SYN-3"), Some("SYN-B".into())), None);
        assert_eq!(proof_serial(Some("SYN-3"), None), None);
        // only images with the patch functions set it
        assert_eq!(known::patch_image("20e26bf8a0a0cd9d9b21c9018fc2c5b4e2325cf510f0c01b48c72da1c684265d"), Some("EMU1101-EXT Full 1.6.5"));
        assert_eq!(known::patch_image(known::RELEASES[5].code_sha256), None);
    }

    #[test]
    fn traffic_in_the_first_listen_refuses_the_flash() {
        let mut t = bus::Traffic::default();
        assert!(quiet_first(&t).is_ok());
        t.bytes = 7;
        assert!(matches!(quiet_first(&t), Err(openbms_flash::Error::BusBusy(7))));
    }

    #[test]
    fn try_begin_allows_only_one_flash() {
        let flag = AtomicBool::new(false);
        assert!(try_begin(&flag));
        assert!(!try_begin(&flag));
        flag.store(false, Ordering::SeqCst);
        assert!(try_begin(&flag));
    }

    #[test]
    fn flash_slot_clears_flag_on_drop_and_panic() {
        let flag = Arc::new(AtomicBool::new(true));
        drop(FlashSlot(flag.clone()));
        assert!(!flag.load(Ordering::SeqCst));
        flag.store(true, Ordering::SeqCst);
        let slot = FlashSlot(flag.clone());
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let _slot = slot;
            panic!("boom");
        }));
        assert!(r.is_err());
        assert!(!flag.load(Ordering::SeqCst));
    }

    #[test]
    fn a_series_phrase_names_the_count_and_never_stands_for_a_single_flash() {
        assert!(series_confirmation_ok(3, false, " FLASH 3 PACKS "));
        assert!(!series_confirmation_ok(4, false, "FLASH 3 PACKS"));
        assert!(!series_confirmation_ok(3, false, "flash 3 packs"));
        assert!(!series_confirmation_ok(3, false, "FLASH 3"));
        // a custom image: its own phrase, either way round
        assert!(series_confirmation_ok(3, true, "FLASH CUSTOM 3 PACKS"));
        assert!(!series_confirmation_ok(3, true, "FLASH 3 PACKS"));
        assert!(!series_confirmation_ok(3, false, "FLASH CUSTOM 3 PACKS"));
        // the single flash stays as it was
        assert!(!confirmation_ok(3, false, "FLASH 3 PACKS"));
        assert!(confirmation_ok(3, false, "FLASH 3"));
    }

    #[test]
    fn a_series_flashes_the_slaves_by_address_and_the_master_last() {
        assert_eq!(series_order(&[0, 3, 1]), Some(vec![1, 3, 0]));
        assert_eq!(series_order(&[2, 1]), Some(vec![1, 2]));
        assert_eq!(series_order(&[0, 15, 14, 7]), Some(vec![7, 14, 15, 0]));
        // one pack is a single flash; an address twice or no DIP address is no list
        assert_eq!(series_order(&[1]), None);
        assert_eq!(series_order(&[1, 1, 2]), None);
        assert_eq!(series_order(&[1, 16]), None);
    }

    const SHA: &str = "aaaa";
    #[test]
    fn a_series_binds_the_completed_discovery_and_stops_after_a_shared_serial() {
        let mut slot = SeriesSlot::new();
        let id = slot.start_scan();
        let begin = |slot: &mut SeriesSlot, id, key: &str, order| slot.begin("inst-1", key, SHA, false, order, id);
        assert_eq!(begin(&mut slot, id, "serial:/dev/p", vec![1, 2]), Err("series-needs-scan"));
        slot.complete_scan("inst-1", "serial:/dev/p", vec![(1, Some("SYN-C".into())), (2, Some("SYN-B".into())), (3, Some("SYN-C".into()))]);
        assert_eq!(begin(&mut slot, id, "serial:/dev/q", vec![1, 2]), Err("series-needs-scan"));
        assert_eq!(begin(&mut slot, id, "serial:/dev/p", vec![1, 4]), Err("series-needs-scan"));
        let run = begin(&mut slot, id, "serial:/dev/p", vec![1, 2]).unwrap();
        assert!(admit(&mut slot, run, &[1, 2], 1));
        assert!(!slot.target_matches(run, 1, Some("SYN-B")));
        assert!(!slot.target_matches(run, 1, None));
        assert!(slot.target_matches(run, 1, Some("SYN-C")));
        assert!(!slot.after(run, 1, true));
        assert!(!admit(&mut slot, run, &[1, 2], 2));
        slot.start_scan();
        assert_eq!(begin(&mut slot, id, "serial:/dev/p", vec![1, 2]), Err("series-needs-scan"));
        slot.complete_scan("inst-1", "serial:/dev/p", vec![(1, None), (2, Some("SYN-B".into()))]);
        let next_scan = slot.scan_id;
        let run = begin(&mut slot, next_scan, "serial:/dev/p", vec![1, 2]).unwrap();
        assert!(admit(&mut slot, run, &[1, 2], 1));
        assert!(slot.target_matches(run, 1, None));
        assert!(!slot.after(run, 1, true));
    }
    fn discovered_slot() -> SeriesSlot {
        let mut slot = SeriesSlot::new();
        slot.start_scan();
        slot.complete_scan("inst-1", "serial:/dev/p", (0..=4).map(|a| (a, Some(format!("SYN-{a}")))).collect());
        slot
    }
    fn slot_with(order: &[u8]) -> (SeriesSlot, u64) {
        let mut slot = discovered_slot();
        let run = slot.begin("inst-1", "serial:/dev/p", SHA, false, series_order(order).unwrap(), slot.scan_id).unwrap();
        (slot, run)
    }
    fn admit(slot: &mut SeriesSlot, run: u64, listed: &[u8], a: u8) -> bool {
        slot.admit(run, Some("inst-1"), "serial:/dev/p", SHA, false, listed, a)
    }

    fn done(ok: bool, written: bool, stage: Option<&'static str>, pending: bool, comparison: Option<crate::flash_check::Comparison>, mismatch: Option<&str>) -> FirmwareDone {
        FirmwareDone {
            attempt: 9, ok, error: (!ok).then(|| "x".into()), stage, written, before: None, after: None, log: String::new(), pending, log_error: None, comparison, recovered_at: None,
            recovery: false, mismatch: mismatch.map(String::from), identity: if ok && mismatch.is_none() { "match" } else if mismatch.is_some() { "mismatch" } else { "unchecked" },
            evidence: ImageEvidence { ambiguous: false, error: None, proof: "stored" },
        }
    }

    fn comparison() -> crate::flash_check::Comparison {
        use crate::flash_check::{Charge, ParamChange, Side, SwitchChange};
        let side = |soc: f64, full: f64, cycles: u16| Side { serial: Some("SYN-A".into()), charge: Some(Charge { soc, remaining_ah: 1.0, full_ah: full, cycles }), ..Default::default() };
        crate::flash_check::Comparison {
            before: side(79.1, 280.0, 7), after: side(26.8, 279.5, 7), identity: "same",
            params: Some(vec![ParamChange { index: 10, key: "k", unit: "V", before: 35.0, after: 34.0 }]),
            switches: Some(vec![SwitchChange { group: 0, before: 0x18, after: 0x38 }]), charge: Some(true), verdict: "differs",
        }
    }

    /// Erase sent, transfer finished and verified are three facts; a failed flash keeps the stage it broke off at and
    /// claims no board or comparison.
    #[test]
    fn the_outcome_tells_erase_transfer_and_verification_apart() {
        let failed = outcome_of(Some("inst-1"), Some(4), 2, None, &done(false, true, Some("block"), true, None, None)).unwrap();
        assert_eq!((failed.erase_sent, failed.transfer_ok, failed.stage, failed.pending, failed.identity), (true, false, Some("block"), true, "unchecked"));
        assert_eq!((failed.check.board, failed.check.verdict, failed.check.params.clone(), failed.soc_delta), ("unchecked", None, None, None));
        let before_erase = outcome_of(Some("inst-1"), Some(4), 2, None, &done(false, false, Some("bootloader"), false, None, None)).unwrap();
        assert!(!before_erase.erase_sent);
        let ok = outcome_of(Some("inst-1"), Some(5), 2, None, &done(true, true, None, false, Some(comparison()), None)).unwrap();
        assert_eq!((ok.log, ok.installation.as_str(), ok.address, ok.attempt, ok.identity, ok.proof), (5, "inst-1", 2, 9, "match", "stored"));
        assert_eq!((ok.check.board, ok.check.verdict, ok.check.params.clone(), ok.check.switches.clone(), ok.check.charge), ("same", Some("differs"), Some(vec![10]), Some(vec![(0, 0x18, 0x38)]), Some(true)));
        assert_eq!((ok.soc_delta, ok.full_delta, ok.cycles_delta), (Some(-523), Some(-50), Some(0)), "0.1 points, 0.01 Ah, cycles");
    }

    /// A bench flash or one without a log row keeps nothing.
    #[test]
    fn a_bench_flash_keeps_no_outcome() {
        let d = done(true, true, None, false, Some(comparison()), None);
        assert!(outcome_of(None, Some(4), 2, None, &d).is_none());
        assert!(outcome_of(Some("inst-1"), None, 2, None, &d).is_none());
    }

    /// The pack that stopped a series names why; one that went on, or the clean last one, names nothing.
    #[test]
    fn a_series_stop_names_its_cause() {
        let (mut slot, run) = slot_with(&[1, 2, 0]);
        assert!(admit(&mut slot, run, &[1, 2, 0], 1));
        assert_eq!(slot.step(run, 1, true), SeriesStep::GoesOn);
        assert!(admit(&mut slot, run, &[1, 2, 0], 2));
        assert_eq!(slot.step(run, 2, false), SeriesStep::Stopped);
        let (mut slot, run) = slot_with(&[1, 0]);
        assert!(admit(&mut slot, run, &[1, 0], 1));
        assert_eq!(slot.step(run, 1, true), SeriesStep::GoesOn);
        assert!(admit(&mut slot, run, &[1, 0], 0));
        assert_eq!(slot.step(run, 0, true), SeriesStep::Done, "the clean last pack");
        let ok = done(true, true, None, false, Some(comparison()), None);
        assert_eq!(run_stop(SeriesStep::GoesOn, &ok), None);
        assert_eq!(run_stop(SeriesStep::Done, &ok), None);
        assert_eq!(run_stop(SeriesStep::Stopped, &ok), Some("unclean"));
        assert_eq!(run_stop(SeriesStep::Stopped, &done(false, true, Some("erase"), false, None, None)), Some("failed"));
        assert_eq!(run_stop(SeriesStep::Stopped, &done(false, true, Some("erase"), true, None, None)), Some("pending"));
        assert_eq!(run_stop(SeriesStep::Stopped, &done(true, true, None, false, Some(comparison()), Some("16.05"))), Some("mismatch"));
        let o = outcome_of(Some("inst-1"), Some(4), 2, Some((run, SeriesStep::Stopped)), &ok).unwrap();
        assert_eq!((o.run, o.run_stop), (Some(run), Some("unclean")));
    }

    #[test]
    fn a_series_admits_exactly_the_confirmed_list_in_turn() {
        // out of turn, another list of the same count, another count: refused without changing anything
        let (mut slot, run) = slot_with(&[0, 2, 1]);
        for (listed, a) in [(&[0u8, 2, 1][..], 2), (&[0, 2, 1], 0), (&[0, 3, 1], 1), (&[2, 1], 1), (&[0, 2, 1, 3], 1)] {
            assert!(!admit(&mut slot, run, listed, a), "{listed:?} {a}");
        }
        // another installation, port, image, kind or run
        assert!(!slot.admit(run, Some("inst-2"), "serial:/dev/p", SHA, false, &[0, 1, 2], 1));
        assert!(!slot.admit(run, None, "serial:/dev/p", SHA, false, &[0, 1, 2], 1));
        assert!(!slot.admit(run, Some("inst-1"), "serial:/dev/q", SHA, false, &[0, 1, 2], 1));
        assert!(!slot.admit(run, Some("inst-1"), "serial:/dev/p", "bbbb", false, &[0, 1, 2], 1));
        assert!(!slot.admit(run, Some("inst-1"), "serial:/dev/p", SHA, true, &[0, 1, 2], 1));
        assert!(!admit(&mut slot, run + 1, &[0, 1, 2], 1));
        // the list as confirmed, in any order; admitted means running: nothing else meanwhile
        assert!(admit(&mut slot, run, &[1, 2, 0], 1));
        assert!(!admit(&mut slot, run, &[0, 1, 2], 1));
        assert!(!admit(&mut slot, run, &[0, 1, 2], 2));
        assert!(slot.after(run, 1, true));
        assert!(admit(&mut slot, run, &[0, 1, 2], 2));
        assert!(slot.after(run, 2, true));
        assert!(admit(&mut slot, run, &[0, 1, 2], 0));
        // done after the last pack
        assert!(!slot.after(run, 0, true));
        assert!(!slot.open());
    }

    #[test]
    fn a_begin_cannot_replace_a_series_whose_pack_is_admitted() {
        let (mut slot, a) = slot_with(&[1, 2, 0]);
        // A's pack 1 admitted, its pre-checks running: a second begin is refused, A is kept
        assert!(admit(&mut slot, a, &[1, 2, 0], 1));
        assert_eq!(slot.begin("inst-1", "serial:/dev/p", SHA, false, vec![3, 4, 0], slot.scan_id), Err("series-busy"));
        assert!(slot.after(a, 1, true));
        assert!(admit(&mut slot, a, &[1, 2, 0], 2));
        // an idle series is replaced by a new one; the old run's starts and completion touch nothing of the new one
        let (mut slot, a) = slot_with(&[1, 2, 0]);
        let b = slot.begin("inst-1", "serial:/dev/p", SHA, false, vec![3, 4, 0], slot.scan_id).unwrap();
        assert_ne!(a, b);
        assert!(!admit(&mut slot, a, &[1, 2, 0], 1));
        assert!(!slot.after(a, 1, true));
        assert!(admit(&mut slot, b, &[3, 4, 0], 3));
        assert!(!admit(&mut slot, b, &[3, 4, 0], 4));
        assert!(slot.after(b, 3, true));
        assert!(admit(&mut slot, b, &[3, 4, 0], 4));
    }

    #[test]
    fn a_late_end_or_drop_of_an_old_run_leaves_the_new_one() {
        let (mut slot, a) = slot_with(&[1, 2]);
        let b = slot.begin("inst-1", "serial:/dev/p", SHA, false, vec![3, 4], slot.scan_id).unwrap();
        // `firmware_series_end` and the drop guard both end by run id
        slot.end(a);
        assert!(slot.open());
        assert!(admit(&mut slot, b, &[3, 4], 3));
        slot.end(b);
        assert!(!slot.open());
    }

    #[test]
    fn the_end_of_a_pack_not_admitted_in_turn_ends_the_series() {
        let (mut slot, run) = slot_with(&[1, 2, 0]);
        // nothing admitted: a completion for pack 1 ends it (it was never checked)
        assert!(!slot.after(run, 1, true));
        assert!(!slot.open());
        let (mut slot, run) = slot_with(&[1, 2, 0]);
        assert!(admit(&mut slot, run, &[1, 2, 0], 1));
        assert!(!slot.after(run, 2, true));
        assert!(!slot.open());
        // a failure ends it
        let (mut slot, run) = slot_with(&[1, 2, 0]);
        assert!(admit(&mut slot, run, &[1, 2, 0], 1));
        assert!(!slot.after(run, 1, false));
        assert!(!slot.open());
    }

    #[test]
    fn a_single_flash_waits_while_a_series_is_open_and_the_series_goes_on() {
        let (mut slot, run) = slot_with(&[1, 2]);
        assert!(admit(&mut slot, run, &[1, 2], 1));
        assert!(slot.after(run, 1, true));
        // between two packs the series is open: a single flash or recovery is refused (`series_open_refusal`), and
        // that refused foreign action changes nothing: the series goes on with pack 2
        assert!(slot.open());
        assert!(admit(&mut slot, run, &[1, 2], 2));
        assert!(!slot.after(run, 2, true));
        assert!(!slot.open());
    }

    #[test]
    fn a_begin_cannot_slip_in_while_a_single_flash_or_recovery_is_admitted() {
        let mut slot = discovered_slot();
        // the single flash (or recovery) passed its series check and is admitted, its flashing mark not yet set: the
        // check and the admission are one step, so a begin now is refused
        slot.admit_single().unwrap();
        assert_eq!(slot.begin("inst-1", "serial:/dev/p", SHA, false, vec![1, 2], slot.scan_id), Err("flash-admitted"));
        // a second single one waits too
        assert_eq!(slot.admit_single(), Err("flash-admitted"));
        // its end (or refusal) frees the slot
        slot.end_single();
        let run = slot.begin("inst-1", "serial:/dev/p", SHA, false, vec![1, 2], slot.scan_id).unwrap();
        // and the other way round: with the series open no single flash or recovery is admitted
        assert_eq!(slot.admit_single(), Err("series-open"));
        assert!(admit(&mut slot, run, &[1, 2], 1));
        assert_eq!(slot.admit_single(), Err("series-open"));
        // the release of its master waits for the series' end; another installation is not held
        assert!(slot.open_for("inst-1"));
        assert!(!slot.open_for("inst-2"));
    }

    #[test]
    fn an_idle_series_can_be_ended_without_its_run_but_not_while_a_pack_is_admitted() {
        let (mut slot, run) = slot_with(&[1, 2]);
        assert!(admit(&mut slot, run, &[1, 2], 1));
        assert_eq!(slot.end_idle(), Err("series-busy"));
        assert!(slot.after(run, 1, true));
        // left idle (the view went away): ended, a single flash is admitted again
        assert_eq!(slot.end_idle(), Ok(()));
        assert!(!slot.open());
        assert_eq!(slot.admit_single(), Ok(()));
        // nothing open: ending is a no-op
        slot.end_single();
        assert_eq!(slot.end_idle(), Ok(()));
    }

    #[test]
    fn a_pending_record_anywhere_refuses_a_series() {
        use crate::maint_store::Pending;
        assert!(series_pending_refusal(&[]).is_ok());
        let p = Pending { id: 1, endpoint: "serial:/dev/q".into(), pack: 2, release: "16.06.13".into(), since: 0, bms_serial: Some("SYN-2".into()) };
        assert!(matches!(series_pending_refusal(&[p]), Err(maint::MaintError::BootloaderPending { pack: 2, .. })));
    }

    #[test]
    fn a_series_pack_is_clean_only_with_a_full_after_check_and_the_new_version() {
        let info = |kind: &'static str, release: &str, base: Option<&str>, custom: bool| ImageInfo {
            release: release.into(), device: "EMU1101".into(), bytes: 0, blocks: 0, sha256: String::new(), kind, custom,
            power_rtc: false, pack_cutoff: false, positive: false, base: base.map(Into::into),
        };
        let orig = info("original", "16.06.13", None, false);
        assert!(series_clean(true, false, Some("same"), Some("16.06"), &orig));
        assert!(!series_clean(true, false, Some("same"), Some("16.05"), &orig));
        assert!(!series_clean(true, false, Some("incomplete"), Some("16.06"), &orig));
        assert!(!series_clean(true, false, Some("differs"), Some("16.06"), &orig));
        assert!(!series_clean(true, false, None, Some("16.06"), &orig));
        assert!(!series_clean(true, true, Some("same"), Some("16.06"), &orig));
        assert!(!series_clean(false, false, Some("same"), Some("16.06"), &orig));
        assert!(!series_clean(true, false, Some("same"), None, &orig));
        // "16.06" does not fit another minor's release text
        assert!(!series_clean(true, false, Some("same"), Some("16.0"), &orig));
        // EMU1101-EXT: its OEM base stands for it
        // (accepted only with custom firmware allowed, yet its version is checked)
        let ext = info("maintenance", "EMU1101-EXT Full 1.6.5", Some("16.06.13"), true);
        assert!(series_clean(true, false, Some("same"), Some("16.06"), &ext));
        assert!(!series_clean(true, false, Some("same"), Some("16.05"), &ext));
        // a custom image has no version to compare: its answer counts
        assert!(series_clean(true, false, Some("same"), Some("99.01"), &info("custom", "custom", None, true)));
        // the identity afterwards: a listed build only by its own build ID (Light 1.5.6 is not Full 1.6.7 on the same base)
        let full = known::PATCH_BUILDS.iter().find(|b| b.name == "EMU1101-EXT Full 1.6.7").unwrap();
        let light = known::PATCH_BUILDS.iter().find(|b| b.name == "EMU1101-EXT Light 1.5.6").unwrap();
        let reported = |b: &known::PatchBuild| b.info();
        let id = |b: &known::PatchBuild| Some((b.build_id, b.info().uart0));
        assert!(image_answered("maintenance", id(full), Some(&reported(full)), false));
        assert!(!image_answered("maintenance", id(full), Some(&reported(light)), false));
        assert!(!image_answered("maintenance", id(full), None, false), "silence proves no build");
        // TEMP(maint-1.6): that build never answers 64/03 on RS485-1/2, so silence does not hold it back
        let temp = known::PATCH_BUILDS.iter().find(|b| b.name == "16.06.13 MAINT 1.6").unwrap();
        assert!(image_answered("maintenance", id(temp), None, false));
        // an explicit identity of an unknown format is not silence: neither that build nor an original
        assert!(!image_answered("maintenance", id(temp), None, true));
        assert!(!image_answered("original", None, None, true));
        assert!(image_answered("original", None, None, false));
        assert!(!image_answered("original", None, Some(&reported(full)), false), "an original answers no EXT identity");
        assert!(image_answered("custom", None, Some(&reported(light)), false));
        // the new pair: Light 1.5.7 is not Full 1.6.8, and neither is taken for its predecessor
        let full8 = known::PATCH_BUILDS.iter().find(|b| b.name == "EMU1101-EXT Full 1.6.8").unwrap();
        let light7 = known::PATCH_BUILDS.iter().find(|b| b.name == "EMU1101-EXT Light 1.5.7").unwrap();
        assert!(image_answered("maintenance", id(full8), Some(&reported(full8)), false));
        assert!(!image_answered("maintenance", id(full8), Some(&reported(light7)), false));
        assert!(!image_answered("maintenance", id(full8), Some(&reported(full)), false));
        assert!(!image_answered("maintenance", id(light7), Some(&reported(light)), false));
        let silent = crate::marker::of_master(&Master::Unknown);
        let found = crate::marker::Found { info: Some(full.info()), ..silent };
        assert_eq!(image_result(&orig, Some("16.06"), &found), ImageResult::Mismatch(format!("{} ({})", full.name, full.build_id)));
        assert_eq!(image_result(&orig, Some("16.05"), &silent), ImageResult::Mismatch("16.05".into()));
        assert_eq!(image_result(&orig, Some("16.06"), &silent), ImageResult::Match);
    }

    #[test]
    fn wrong_build_is_conclusive_even_without_device_info() {
        let build = |name| known::PATCH_BUILDS.iter().find(|b| b.name == name).unwrap();
        let full = build("EMU1101-EXT Full 1.6.8");
        let light = build("EMU1101-EXT Light 1.5.7");
        let image = ImageInfo { release: full.name.into(), device: "EMU1101".into(), bytes: 0, blocks: 0, sha256: full.code_sha256.into(), kind: "maintenance", custom: false, power_rtc: true, pack_cutoff: true, positive: true, base: Some("16.06.13".into()) };
        let found = |b: &known::PatchBuild| crate::marker::Found { info: Some(b.info()), ..crate::marker::of_master(&Master::Unknown) };
        assert_eq!(image_result(&image, None, &found(light)), ImageResult::Mismatch(format!("{} ({})", light.name, light.build_id)));
        assert_eq!(image_result(&image, None, &found(full)), ImageResult::Unchecked);
        assert_eq!(image_result(&image, Some("16.06"), &found(full)), ImageResult::Match);
    }

    #[test]
    fn the_post_flash_check_compares_with_the_state_of_its_own_flash() {
        let image = ImageInfo { release: "16.06.13".into(), device: "EMU1101".into(), bytes: 0, blocks: 0, sha256: String::new(), kind: "original", custom: false, power_rtc: false, pack_cutoff: false, positive: false, base: None };
        let p = |attempt: u64, s: &str| Pinned { installation: "inst-pin".into(), key: "serial:/dev/pin".into(), address: 3, attempt, log_id: None, side: flash_check::Side { serial: Some(s.into()), ..Default::default() }, state: Default::default(), image: image.clone() };
        pin(p(1, "SYN-1"));
        pin(p(2, "SYN-2"));
        // the latest flash at that place replaces the earlier one; a read for the earlier attempt compares with nothing
        assert_eq!(pinned("inst-pin", "serial:/dev/pin", 3, 2).map(|w| w.side.serial), Some(Some("SYN-2".into())));
        assert!(pinned("inst-pin", "serial:/dev/pin", 3, 1).is_none());
        // another installation, port or address has none
        assert!(pinned("inst-other", "serial:/dev/pin", 3, 2).is_none());
        assert!(pinned("inst-pin", "serial:/dev/other", 3, 2).is_none());
        assert!(pinned("inst-pin", "serial:/dev/pin", 4, 2).is_none());
        // a new flash there drops it before it starts (a failed one leaves no older baseline behind), the end of the
        // check drops every one of its port
        unpin("inst-pin", "serial:/dev/pin", Some(3));
        assert!(pinned("inst-pin", "serial:/dev/pin", 3, 2).is_none());
        pin(Pinned { address: 5, ..p(3, "SYN-3") });
        unpin("inst-pin", "serial:/dev/pin", None);
        assert!(pinned("inst-pin", "serial:/dev/pin", 5, 3).is_none());
    }

    #[test]
    fn the_log_says_ok_only_for_a_verified_run() {
        let orig = ImageInfo { release: "16.06.13".into(), device: "EMU1101".into(), bytes: 0, blocks: 0, sha256: String::new(), kind: "original", custom: false, power_rtc: false, pack_cutoff: false, positive: false, base: None };
        let dev = |v: &str| DeviceInfo { device_name: "SYN".into(), firmware_version: v.into(), can_protocol: String::new() };
        let cmp = |verdict: &'static str| flash_check::Comparison { before: Default::default(), after: Default::default(), identity: "same", params: Some(vec![]), switches: Some(vec![]), charge: Some(false), verdict };
        let done = |verdict: Option<&'static str>, after: &str| FirmwareDone { attempt: 1, ok: true, error: None, stage: None, written: true, before: None, after: Some(dev(after)), log: String::new(), pending: false, log_error: None,
            comparison: verdict.map(cmp), recovered_at: None, recovery: false, mismatch: None, identity: "match", evidence: ImageEvidence::default() };
        assert_eq!(log_result(&done(Some("same"), "16.06"), &orig), "ok");
        assert_eq!(log_result(&done(Some("incomplete"), "16.06"), &orig), "unverified");
        assert_eq!(log_result(&done(None, "16.06"), &orig), "unverified");
        assert_eq!(log_result(&done(Some("differs"), "16.06"), &orig), "differs");
        assert_eq!(log_result(&done(Some("same"), "16.05"), &orig), "differs");
        assert_eq!(log_result(&FirmwareDone { mismatch: Some("?".into()), ..done(Some("same"), "16.06") }, &orig), "differs");
        assert_eq!(log_result(&FirmwareDone { evidence: ImageEvidence { ambiguous: false, error: Some("x".into()), proof: "failed" }, ..done(Some("same"), "16.06") }, &orig), "unverified");
        // A changed String 2 prevents storing proof and is itself a conclusive difference.
        let mut changed = done(Some("differs"), "16.06");
        changed.comparison.as_mut().unwrap().identity = "changed";
        changed.evidence.proof = "absent";
        assert_eq!(log_result(&changed, &orig), "differs");
        // an owed proof that was not stored never reads as ok
        assert_eq!(log_result(&FirmwareDone { evidence: ImageEvidence { proof: "absent", ..Default::default() }, ..done(Some("same"), "16.06") }, &orig), "unverified");
        assert_eq!(log_result(&FirmwareDone { evidence: ImageEvidence { proof: "stored", ..Default::default() }, ..done(Some("same"), "16.06") }, &orig), "ok");
        assert_eq!(log_result(&FirmwareDone { recovery: true, recovered_at: Some(2), ..done(None, "16.06") }, &orig), "unverified");
        assert_eq!(log_result(&FirmwareDone { ok: false, pending: true, ..done(None, "16.06") }, &orig), "pending");
        assert_eq!(log_result(&FirmwareDone { ok: false, ..done(None, "16.06") }, &orig), "failed");
    }

    #[test]
    fn each_attempt_says_what_became_of_its_proof() {
        assert_eq!(proof_state(false, false, false), "none");
        assert_eq!(proof_state(true, true, false), "stored");
        assert_eq!(proof_state(true, false, true), "failed");
        // a patched image whose identity was missing on the first check: owed, not stored
        assert_eq!(proof_state(true, false, false), "absent");
    }

    #[test]
    fn a_recheck_on_another_port_says_so() {
        assert_eq!(recheck_port(None, "serial:/dev/a"), Some("no-port"));
        assert_eq!(recheck_port(Some("serial:/dev/b"), "serial:/dev/a"), Some("port-changed"));
        assert_eq!(recheck_port(Some("serial:/dev/a"), "serial:/dev/a"), None);
    }

    #[test]
    fn a_recovery_is_confirmed_with_its_own_phrase_only() {
        assert!(recovery_confirmation_ok(false, " RECOVER "));
        assert!(!recovery_confirmation_ok(false, "FLASH 0"));
        assert!(!recovery_confirmation_ok(true, "RECOVER"));
        assert!(recovery_confirmation_ok(true, "RECOVER CUSTOM"));
    }

    #[test]
        fn progress_events_name_the_stage() {
        let e = progress_event(7, Progress::Block { index: 4, total: 209 });
        assert_eq!((e.attempt, e.stage, e.block, e.total), (7, "block", Some(4), Some(209)));
        assert_eq!(progress_event(7, Progress::AppRestart).stage, "app_restart");
        assert!(written(Some(Progress::Erase)));
        assert!(!written(Some(Progress::Bootloader)));
        assert!(!written(None));
    }

    #[test]
    fn image_info_rejects_unknown_code_hash() {
        // structurally valid image (same builder as crates/openbms-flash/tests/protocol.rs), hash not allowlisted
        fn record(kind: u8, data: &[u8], header: bool) -> String {
            let mut b = vec![data.len() as u8, 0, 0, kind];
            b.extend_from_slice(data);
            let sum = if header { 0xaa } else { 0u8.wrapping_sub(b.iter().fold(0u8, |s, x| s.wrapping_add(*x))) };
            b.push(sum);
            format!(":{}", b.iter().map(|x| format!("{x:02X}")).collect::<String>())
        }
        let mut lines = Vec::new();
        for text in ["SWM181RCT6_64_M0", "EMU1101_10D_HW16", "RS485Y19200N9600"] {
            lines.push(record(0, text.as_bytes(), true));
        }
        for _ in 3..16 {
            lines.push(record(0, &[0x55; 16], true));
        }
        let mut code = [0u8; 16];
        code[0..4].copy_from_slice(&0x2000_1000u32.to_le_bytes());
        code[4..8].copy_from_slice(&0x0000_00c1u32.to_le_bytes());
        lines.push(record(0, &code, false));
        lines.push(record(5, &[0, 0, 0, 0xc1], false));
        lines.push(record(1, &[], false));
        let bytes = lines.join("\n").into_bytes();
        let err = image_info(&bytes, false).err().unwrap();
        assert!(err.to_string().contains("unknown or unsupported"));
        // a listed EMU1101-EXT build needs no custom consent, an unlisted image does
        let full = known::PATCH_BUILDS.iter().find(|b| b.name == "EMU1101-EXT Full 1.6.7").unwrap();
        assert_eq!(listed_name(full.code_sha256), Some("EMU1101-EXT Full 1.6.7"));
        for name in ["EMU1101-EXT Light 1.5.7", "EMU1101-EXT Full 1.6.8"] {
            let b = known::PATCH_BUILDS.iter().find(|b| b.name == name).unwrap();
            assert_eq!(listed_name(b.code_sha256), Some(name));
        }
        assert_eq!(listed_name(known::RELEASES[0].code_sha256), Some(known::RELEASES[0].name));
        assert_eq!(listed_name(&"0".repeat(64)), None);
        // with custom firmware allowed, the same image passes the format checks and is marked
        let (_, info) = image_info(&bytes, true).unwrap();
        assert!(info.custom);
        assert_eq!(info.release, "custom");
        assert_eq!(info.kind, "custom");
        assert_eq!(info.device, "EMU1101_10D_HW16");
        assert!(confirmed_image(&info, &info.sha256, Lang::En).is_ok());
        assert!(confirmed_image(&info, &"0".repeat(64), Lang::En).is_err());
    }
}
