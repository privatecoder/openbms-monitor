//! „Speicherdiagnose“: the pack's own memory diagnosis (0x64/04, image flag bit 5) over RS485-1/2 or
//! the CAN socket, at any pack's own address. It reads the stored parameter and SOC copies straight from flash and
//! changes nothing, so it needs no installation and no release.

use crate::ai_live::{Diag, Section};
use crate::bms_memory::on_bus;
use openbms_read::diag::reason;
use crate::control::PackAction;
use crate::{with_link, AppState};
use openbms_proto::access::Action;
use openbms_proto::maint::{CAP_CALIBRATION, CAP_ENERGY, CAP_SOC_STORE};
use openbms_proto::{CalPage, CalibrationPage, MemoryDiagnosis, SocStore};
use serde::Serialize;
use tauri::State;

/// The image flags and read capabilities of a pack's own 0x64/03.
#[derive(Serialize)]
pub struct ImageBits {
    pub flags: u8,
    /// the read-capability mask of the EXT05 identity (0: none)
    pub read_caps: u16,
}

/// The image flags and read capabilities of the pack at `address` from its own 0x64/03 on the current link, for the
/// functions that depend on them (hard stop choice, diagnosis, the reads of the read-capability bits) on either bus.
/// None: not offered (a build the app does not support, or a definite refusal: the original firmware answers 0x64/03
/// with an RTN); an error: no (valid) answer, so the caller can tell „not offered“ from „worth asking again“.
#[tauri::command]
pub async fn pack_image_flags(state: State<'_, AppState>, address: u8) -> Result<Option<ImageBits>, String> {
    let PackAction { guard: _guard, link, .. } = PackAction::read(&state, address, "identity")?;
    let info = with_link(&state.conn, &state.flashing, &state.link, &link, |c| offered(c.maint_info(address)))?;
    Ok(info.as_ref().and_then(supported_bits))
}

/// A refusal (RTN) is an answer: the identity is not offered. Silence, a broken frame or a link error stays an error.
fn offered(r: openbms_transport::Result<openbms_proto::ExtInfo>) -> openbms_transport::Result<Option<openbms_proto::ExtInfo>> {
    match r {
        Ok(i) => Ok(Some(i)),
        Err(openbms_transport::Error::Proto(openbms_proto::Error::Rtn(_))) => Ok(None),
        Err(e) => Err(e),
    }
}

fn supported_bits(info: &openbms_proto::ExtInfo) -> Option<ImageBits> {
    info.supported().then(|| ImageBits { flags: info.image_flags(), read_caps: info.read_caps })
}

#[tauri::command]
pub async fn pack_diagnosis(state: State<'_, AppState>, address: u8) -> Result<MemoryDiagnosis, String> {
    let PackAction { guard: _guard, link, bus } = PackAction::read(&state, address, "diagnosis")?;
    // the live cache's ticket before the read; the failure kept as its kind, captured before it becomes a text
    let t = state.ai_live.ticket(link.gen, None, address);
    on_bus(Action::ReadDiagnosis, bus).inspect_err(|_| state.ai_live.unsupported(t, Section::Memory, reason::BUS))?;
    let r = with_link(&state.conn, &state.flashing, &state.link, &link, |c| Ok(c.memory_diagnosis(address)))?;
    keep(&state, t, Section::Memory, r.as_ref().map(|m| Diag::Memory(*m)));
    r.map_err(crate::error_text)
}

/// A read's value or its typed failure for the live cache (a link error read nothing and changes nothing).
fn keep(state: &AppState, t: Option<crate::ai_live::Ticket>, section: Section, r: Result<Diag, &openbms_transport::Error>) {
    let Some(t) = t else { return };
    let value = match r {
        Ok(d) => Ok(d),
        Err(e) => match crate::ai_live::fail_kind(e) {
            Some(k) => Err(k),
            None => return,
        },
    };
    state.ai_live.diag(section, crate::ai_live::obs(t, value, None, None, crate::ai_live::ObsSource::Read));
}

/// The pack's own fresh 0x64/03 for a read behind a capability bit: the identity it decoded (supported or not), None
/// for RTN 04 (the original firmware: no such command, so no such read), or the read's own failure (silence, a broken
/// answer, another refusal), which says nothing about the capability.
pub(crate) fn identity_of(c: &mut openbms_transport::Connection, address: u8) -> openbms_transport::Result<Option<openbms_proto::ExtInfo>> {
    identity_from(c.maint_info(address))
}

fn identity_from(r: openbms_transport::Result<openbms_proto::ExtInfo>) -> openbms_transport::Result<Option<openbms_proto::ExtInfo>> {
    match r {
        Ok(i) => Ok(Some(i)),
        Err(openbms_transport::Error::Proto(openbms_proto::Error::Rtn(0x04))) => Ok(None),
        Err(e) => Err(e),
    }
}

/// A decoded identity that offers capability `bit`: a supported build with that bit.
fn offers(i: &openbms_proto::ExtInfo, bit: u8) -> bool {
    i.supported() && i.cap(bit)
}

/// Why a read behind a capability bit gave nothing: the capability is absent, the identity read failed, the read itself
/// failed; with the identity decoded, where one was.
pub(crate) enum CapRead {
    NoCap(Option<openbms_proto::ExtInfo>),
    Identity(openbms_transport::Error),
    Read(openbms_transport::Error, openbms_proto::ExtInfo),
}

impl CapRead {
    /// The UI's text, as before: no capability shown also for a failed identity read.
    fn text(&self) -> String {
        match self {
            CapRead::NoCap(_) | CapRead::Identity(_) => NO_CAP.into(),
            CapRead::Read(e, _) => e.to_string(),
        }
    }

    /// `keep`, with the identity the read decoded handed on first: another build ends what was read under the cached
    /// one, also when this read refuses or fails.
    fn keep_with(&self, state: &AppState, link: &crate::Link, t: Option<crate::ai_live::Ticket>, section: Section) {
        if let CapRead::NoCap(Some(i)) | CapRead::Read(_, i) = self {
            crate::profile::session_identity(state, link, t, i);
        }
        self.keep(state, t, section)
    }

    /// The live cache's: a failed identity read or read by its kind, only an absent capability as `unsupported`.
    fn keep(&self, state: &AppState, t: Option<crate::ai_live::Ticket>, section: Section) {
        match self {
            CapRead::NoCap(_) => state.ai_live.unsupported(t, section, reason::CAPABILITY),
            CapRead::Identity(e) | CapRead::Read(e, _) => keep(state, t, section, Err(e)),
        }
    }
}

const NO_CAP: &str = "no-cap: the pack did not report this read in its identity (EMU1101-EXT Light 1.5.4 / Full 1.6.4 or later)";

/// One page of `pack_calibration`: its value, or why it is missing (the others are still shown).
#[derive(Serialize)]
pub struct CalPageRead {
    pub page: CalPage,
    pub value: Option<CalibrationPage>,
    pub error: Option<String>,
}

/// „Kalibrierung lesen“: the active calibration and both stored copies (0x64/05, read-capability bit 1), three reads in
/// a row under one pack reservation. Changes nothing; needs no installation.
#[tauri::command]
pub async fn pack_calibration(state: State<'_, AppState>, address: u8) -> Result<Vec<CalPageRead>, String> {
    let PackAction { guard: _guard, link, bus } = PackAction::read(&state, address, "cal_read")?;
    let t = state.ai_live.ticket(link.gen, None, address);
    on_bus(Action::ReadCalibration, bus).inspect_err(|_| state.ai_live.unsupported(t, Section::Calibration, reason::BUS))?;
    let pages = with_link(&state.conn, &state.flashing, &state.link, &link, |c| {
        Ok(match identity_of(c, address) {
            Err(e) => Err(CapRead::Identity(e)),
            Ok(Some(i)) if offers(&i, CAP_CALIBRATION) => Ok((i, [CalPage::Active, CalPage::Primary, CalPage::Backup].map(|page| (page, c.calibration_page(address, page))))),
            Ok(i) => Err(CapRead::NoCap(i)),
        })
    })?;
    let (info, pages) = match pages {
        Ok(p) => p,
        Err(f) => {
            f.keep_with(&state, &link, t, Section::Calibration);
            return Err(f.text());
        }
    };
    // the session's own identity first: a build other than the cached one ends what was read under that one
    crate::profile::session_identity(&state, &link, t, &info);
    if let Some(t) = t {
        state.ai_live.diag(Section::Calibration, crate::ai_live::obs(t, Ok(calibration_diag(&pages)), Some(info), None, crate::ai_live::ObsSource::Read));
    }
    Ok(pages
        .into_iter()
        .map(|(page, r)| match r {
            Ok(v) => CalPageRead { page, value: Some(v), error: None },
            Err(e) => CalPageRead { page, value: None, error: Some(e.to_string()) },
        })
        .collect())
}

/// The three pages for the live cache: each its value without the raw record bytes, or its own failure kind (a link
/// error there counts as silence: nothing came).
fn calibration_diag(pages: &[(CalPage, openbms_transport::Result<CalibrationPage>); 3]) -> Diag {
    let one = |r: &openbms_transport::Result<CalibrationPage>| match r {
        Ok(CalibrationPage::Stored(s)) => Ok(CalibrationPage::Stored(openbms_proto::remote::StoredCalibration { raw: String::new(), ..s.clone() })),
        Ok(p) => Ok(p.clone()),
        Err(e) => Err(crate::ai_live::fail_kind(e).unwrap_or(crate::ai_live::FailKind::Silent)),
    };
    Diag::Calibration(openbms_read::diag::Calibration { pages: [one(&pages[0].1), one(&pages[1].1), one(&pages[2].1)] })
}

/// What 0x64/06 gave, with the bits that say which part of it the build vouches for, and whether a planned restart
/// first saves the SOC (image flag bit 6): then the stored state shown here is not the one a restart starts from.
#[derive(Serialize)]
pub struct SocStoreRead {
    pub store: SocStore,
    /// read-capability bit 2: the stored records
    pub records: bool,
    /// read-capability bit 3: the live energy counters
    pub energy: bool,
    pub checkpoint: bool,
}

fn soc_store_read(c: &mut openbms_transport::Connection, address: u8) -> Result<SocStoreRead, String> {
    soc_store_typed(c, address).map(|(s, _)| s).map_err(|e| e.text())
}

/// `soc_store_read` with its failure typed, and the identity it was read under.
fn soc_store_typed(c: &mut openbms_transport::Connection, address: u8) -> Result<(SocStoreRead, openbms_proto::ExtInfo), CapRead> {
    let info = identity_of(c, address).map_err(CapRead::Identity)?.ok_or(CapRead::NoCap(None))?;
    let caps = info.read_caps;
    if !info.supported() || caps & ((1 << CAP_SOC_STORE) | (1 << CAP_ENERGY)) == 0 {
        return Err(CapRead::NoCap(Some(info)));
    }
    let store = c.soc_store(address).map_err(|e| CapRead::Read(e, info))?;
    Ok((SocStoreRead { store, records: caps & (1 << CAP_SOC_STORE) != 0, energy: caps & (1 << CAP_ENERGY) != 0, checkpoint: info.checkpoint() }, info))
}

/// „Gespeicherter Stand“: the stored capacity records against the live values, and the full-width energy counters
/// (0x64/06). Changes nothing; needs no installation.
#[tauri::command]
pub async fn pack_soc_store(state: State<'_, AppState>, address: u8) -> Result<SocStoreRead, String> {
    let PackAction { guard: _guard, link, bus } = PackAction::read(&state, address, "soc_store")?;
    let t = state.ai_live.ticket(link.gen, None, address);
    on_bus(Action::ReadSocStore, bus).inspect_err(|_| state.ai_live.unsupported(t, Section::SocStore, reason::BUS))?;
    let r = with_link(&state.conn, &state.flashing, &state.link, &link, |c| Ok(soc_store_typed(c, address)))?;
    match &r {
        Err(f) => f.keep_with(&state, &link, t, Section::SocStore),
        Ok((s, info)) => {
            crate::profile::session_identity(&state, &link, t, info);
            if let Some(t) = t {
                state.ai_live.diag(Section::SocStore, crate::ai_live::obs(t, Ok(soc_store_diag(s)), Some(*info), None, crate::ai_live::ObsSource::Read));
            }
        }
    }
    r.map(|(s, _)| s).map_err(|e| e.text())
}

/// The stored state for the live cache, without the raw records.
fn soc_store_diag(s: &SocStoreRead) -> Diag {
    let store = openbms_proto::SocStore { raw: [String::new(), String::new()], ..s.store.clone() };
    Diag::SocStore(openbms_read::diag::SocStore { store, records: s.records, energy: s.energy, checkpoint: s.checkpoint })
}

/// The same read on the flash target (port and address of the firmware view, not the monitor's connection), while the
/// bus is quiet, like `firmware::firmware_group0`. None: not readable now (no capability, a polling master, no answer);
/// only information next to the flash, never a condition for it.
#[tauri::command]
pub async fn firmware_soc_store(app: tauri::AppHandle, state: State<'_, AppState>, port: String, address: u8) -> Result<Option<SocStoreRead>, String> {
    if state.flashing.load(std::sync::atomic::Ordering::SeqCst) {
        return Err("a firmware update is running".into());
    }
    let _port_slot = crate::control::reserve_bus_wait(&state).ok_or("the port is busy with another operation")?;
    let key = crate::maint::pack_key(&port).map_err(|e| serde_json::to_string(&e).unwrap_or_default())?;
    let mut link = crate::maint::open_pack_for(&state, &app, &key).map_err(|e| serde_json::to_string(&e).unwrap_or_default())?;
    let quiet = openbms_flash::maint::bus::listen(&mut link, &openbms_flash::maint::SystemClock::new(), crate::maint::LISTEN).map(|t| t.quiet()).unwrap_or(false);
    Ok(if quiet { soc_store_read(&mut link, address).ok() } else { None })
}

#[cfg(test)]
mod tests {
    use super::offered;
    use openbms_transport::Error;

    #[test]
    fn a_refusal_is_not_offered_and_silence_stays_an_error() {
        assert!(matches!(offered(Err(Error::Proto(openbms_proto::Error::Rtn(0x04)))), Ok(None)));
        assert!(offered(Err(Error::Timeout(std::time::Duration::from_millis(500)))).is_err());
        assert!(offered(Err(Error::Incomplete)).is_err());
    }

    /// Round 2, C9: only RTN 04 (no such command) means no identity; another RTN is a refusal of the read.
    #[test]
    fn r2_an_rtn_other_than_04_is_a_refusal() {
        use super::identity_from;
        assert!(matches!(identity_from(Err(Error::Proto(openbms_proto::Error::Rtn(0x04)))), Ok(None)));
        let e = identity_from(Err(Error::Proto(openbms_proto::Error::Rtn(0x05)))).unwrap_err();
        assert_eq!(crate::ai_live::fail_kind(&e), Some(crate::ai_live::FailKind::Refused));
    }

    /// Round 2, C2: the identity a capability read decoded reaches the cache also when the read is refused for the
    /// missing capability or fails later.
    #[test]
    fn r2_a_refused_or_failed_capability_read_still_hands_on_its_identity() {
        use super::{CapRead, Section};
        let state = crate::AppState::default();
        crate::new_link(&state, Some("a".into()));
        let link = crate::link_now(&state);
        state.ai_live.roster(link.gen, &[1]);
        let light = openbms_proto::ExtInfo::parse(&(0..42).step_by(2).map(|i| u8::from_str_radix(&"4558540510060D010507B0B2891622F8DB393A002F"[i..i + 2], 16).unwrap()).collect::<Vec<_>>()).unwrap();
        CapRead::NoCap(Some(light)).keep_with(&state, &link, state.ai_live.ticket(link.gen, None, 1), Section::Calibration);
        assert_eq!(state.ai_live.copy().meta[&1].firmware.ext.as_ref().map(|o| o.value), Some(Ok(crate::ai_live::info_seen(&light))));
    }

    /// A failed 64/03 inside a calibration or stored-SOC read is that failure, never an absent capability (C9/A3); only
    /// a refusal or a decoded identity the app does not support is.
    #[test]
    fn a_failed_identity_read_is_no_missing_capability() {
        use super::{identity_from, CapRead, Section};
        let state = crate::AppState::default();
        crate::new_link(&state, Some("a".into()));
        let gen = crate::link_now(&state).gen;
        state.ai_live.roster(gen, &[1]);
        let all = openbms_read::policy::Policy { enabled: true, ..Default::default() };
        let get = |s: Section| openbms_read::live::section(&state.ai_live.copy(), &all, std::time::Instant::now(), 1, s);
        for (e, fail) in [(Error::Timeout(std::time::Duration::from_millis(5)), "silent"), (Error::Proto(openbms_proto::Error::Layout("x")), "malformed")] {
            let id = identity_from(Err(e));
            let Err(e) = id else { panic!("an error stays one") };
            CapRead::Identity(e).keep(&state, state.ai_live.ticket(gen, None, 1), Section::Calibration);
            let v = get(Section::Calibration);
            assert_eq!((v["status"].as_str(), v["fail"].as_str()), (Some("read_failed"), Some(fail)));
            assert_eq!(CapRead::Identity(Error::Incomplete).text(), super::NO_CAP, "the UI's text as before");
        }
        assert!(matches!(identity_from(Err(Error::Proto(openbms_proto::Error::Rtn(4)))), Ok(None)));
        CapRead::NoCap(None).keep(&state, state.ai_live.ticket(gen, None, 1), Section::SocStore);
        let v = get(Section::SocStore);
        assert_eq!((v["status"].as_str(), v["reason"].as_str()), (Some("unsupported"), Some("capability")));
    }
}
