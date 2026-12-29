//! CID2 0x64 INFO 0A/0B: the per-pack full detection of EMU1101-EXT Full 1.6.8 (read-capability bit 6,
//! `maint::CAP_FULL_DETECT`). A persistent EXT setting of each pack, outside the 87 OEM parameters, the Function bits,
//! XML/TOML and every replication: OEM (the original logic), Monitor (the extra conditions are only observed) or
//! Active (the extended detection may start the recharge wait at SOC ≥ 99.0 % without a SOC correction). Each pack
//! keeps its own setting; the master's does not reach its slaves.
//!
//! Read: INFO `0A`. Set: INFO `0B mode code spread` (code = (threshold mV − 3000) / 10, 51–59 = 3510–3590 mV; spread
//! 0 = no extra check, 1–100 mV; OEM `0B 00 00 00`). Both answer RTN 00 with `01 mode code spread effective`;
//! effective 0 OEM, 1 Monitor, 2 Active, 3 suspended Active (stored Active, live parameters do not fit). A refusal is
//! RTN 04 (over the CAN socket with Group0 bit 0 off, checked before the setting is decoded, so also for OEM), 05 (an
//! invalid setting, or Monitor/Active the live parameters do not allow) or 08 (persistence failed, the old value
//! stays), each without INFO. OEM is always accepted by the value check, also with incompatible parameters.

use crate::error::{Error, Result};
use crate::frame::encode_request;
use serde::{Deserialize, Serialize};

const CID2: u8 = 0x64;
const READ: u8 = 0x0A;
const SET: u8 = 0x0B;
const FORMAT: u8 = 0x01;

pub const MIN_MV: u16 = 3510;
pub const MAX_MV: u16 = 3590;
pub const STEP_MV: u16 = 10;
pub const SPREAD_MAX: u8 = 100;
pub const LEN: usize = 5;
const CODE_MIN: u8 = 51;
const CODE_MAX: u8 = 59;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Oem,
    Monitor,
    Active,
}

impl Mode {
    fn byte(self) -> u8 {
        match self {
            Self::Oem => 0,
            Self::Monitor => 1,
            Self::Active => 2,
        }
    }
}

/// What the firmware actually applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Effective {
    Oem,
    Monitor,
    Active,
    /// stored Active, the live parameters do not fit: no extra wait and no EXT qualification, and the OEM's final timed
    /// 100 % correction stays suppressed
    Suspended,
}

/// A valid setting; OEM carries 0/0.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Setting {
    pub mode: Mode,
    /// per cell, mV (0 for OEM)
    pub threshold_mv: u16,
    /// the extra cell-spread check, mV; 0 = off
    pub spread_mv: u8,
}

impl Setting {
    pub const OEM: Setting = Setting { mode: Mode::Oem, threshold_mv: 0, spread_mv: 0 };

    /// OEM only with 0/0; Monitor and Active 3510..=3590 mV in 10 mV steps and spread 0..=100. Never rounded or clamped.
    pub fn new(mode: Mode, threshold_mv: u16, spread_mv: u8) -> Result<Self> {
        let ok = match mode {
            Mode::Oem => threshold_mv == 0 && spread_mv == 0,
            _ => (MIN_MV..=MAX_MV).contains(&threshold_mv) && threshold_mv.is_multiple_of(STEP_MV) && spread_mv <= SPREAD_MAX,
        };
        if !ok {
            return Err(Error::Layout("full detection: OEM 0/0, or 3510..=3590 mV in 10 mV steps with spread 0..=100"));
        }
        Ok(Self { mode, threshold_mv, spread_mv })
    }

    /// (threshold − 3000) / 10; 0 for OEM
    pub fn code(&self) -> u8 {
        if self.mode == Mode::Oem { 0 } else { ((self.threshold_mv - 3000) / 10) as u8 }
    }

    pub fn info(&self) -> [u8; 4] {
        [SET, self.mode.byte(), self.code(), self.spread_mv]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Policy {
    pub setting: Setting,
    pub effective: Effective,
}

fn check_address(address: u8) -> Result<()> {
    if address > 21 {
        return Err(Error::Layout("0x64 address must be 0..=21"));
    }
    Ok(())
}

/// Read the setting of the pack at `address` (changes nothing).
pub fn read_request(address: u8) -> Result<Vec<u8>> {
    check_address(address)?;
    encode_request(address, CID2, &[READ])
}

/// Set and persist `s` at `address`.
pub fn set_request(address: u8, s: &Setting) -> Result<Vec<u8>> {
    check_address(address)?;
    let s = Setting::new(s.mode, s.threshold_mv, s.spread_mv)?;
    encode_request(address, CID2, &s.info())
}

/// Exactly the reference shape: five bytes, format 01, mode 0–2, code 51–59 and spread ≤ 100 for Monitor/Active, 0/0 for
/// OEM, effective OEM or the mode itself (Active: Active or suspended).
pub fn parse(info: &[u8]) -> Result<Policy> {
    let bad = Error::Layout("0x64/0A answer is not 01 mode code spread effective");
    let [FORMAT, mode, code, spread, effective] = *info else { return Err(bad) };
    let mode = match mode {
        0 => Mode::Oem,
        1 => Mode::Monitor,
        2 => Mode::Active,
        _ => return Err(bad),
    };
    let effective = match (mode, effective) {
        (_, 0) if mode != Mode::Active => Effective::Oem,
        (Mode::Monitor, 1) => Effective::Monitor,
        (Mode::Active, 2) => Effective::Active,
        (Mode::Active, 3) => Effective::Suspended,
        _ => return Err(bad),
    };
    let setting = match mode {
        Mode::Oem if code == 0 && spread == 0 => Setting::OEM,
        Mode::Monitor | Mode::Active if (CODE_MIN..=CODE_MAX).contains(&code) && spread <= SPREAD_MAX => {
            Setting { mode, threshold_mv: 3000 + 10 * u16::from(code), spread_mv: spread }
        }
        _ => return Err(bad),
    };
    Ok(Policy { setting, effective })
}

/// `parse` of a set's answer: mode, threshold and spread must be the ones sent.
pub fn parse_set(info: &[u8], sent: &Setting) -> Result<Policy> {
    let p = parse(info)?;
    if p.setting != *sent {
        return Err(Error::Layout("0x64/0B answer reports another setting than the one sent"));
    }
    Ok(p)
}

/// A definite refusal: RTN 04, 05 or 08 with empty INFO.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Refusal {
    /// RTN 04: a write over the CAN socket with Group0 bit 0 off
    Denied,
    /// RTN 05: an invalid setting, or one the live parameters do not allow
    Invalid,
    /// RTN 08: storing or verifying failed; the old setting stays
    Persistence,
}

impl Refusal {
    pub fn of_rtn(rtn: u8) -> Option<Self> {
        match rtn {
            0x04 => Some(Self::Denied),
            0x05 => Some(Self::Invalid),
            0x08 => Some(Self::Persistence),
            _ => None,
        }
    }
}

/// The live parameters the firmware checks, raw: P65 cells, P80 %, P2/P3/P4 mV, P14 cV.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Limits {
    pub cells: u8,
    pub p80: u8,
    pub p2_mv: u16,
    pub p3_mv: u16,
    pub p4_mv: u16,
    pub p14_cv: u16,
}

pub const P2: usize = 2;
pub const P3: usize = 3;
pub const P4: usize = 4;
pub const P14: usize = 14;
pub const P65: usize = 65;
pub const P80: usize = 80;

impl Limits {
    /// From a fresh 0x47 block (raw values; P65 and P80 are one byte each).
    pub fn of(p: &crate::Parameters) -> Option<Self> {
        let raw = |i: usize| p.parameters.get(i).map(|x| x.raw);
        Some(Self {
            cells: u8::try_from(raw(P65)?).ok()?,
            p80: u8::try_from(raw(P80)?).ok()?,
            p2_mv: raw(P2)?,
            p3_mv: raw(P3)?,
            p4_mv: raw(P4)?,
            p14_cv: raw(P14)?,
        })
    }
}

/// One failed firmware condition, with the numbers it compared.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "id", rename_all = "kebab-case")]
pub enum Violation {
    /// N must be 7..=16
    Cells { n: u8 },
    /// P80 must be 70..=99
    P80 { v: u8 },
    /// the threshold must be below P4 (cell overvoltage protection)
    NotBelowP4 { mv: u16, p4: u16 },
    /// above P3 (cell low-voltage warning recovery)
    NotAboveP3 { mv: u16, p3: u16 },
    /// above P2 (cell low-voltage warning)
    NotAboveP2 { mv: u16, p2: u16 },
    /// N × threshold strictly below P14 (pack overvoltage protection), both in cV
    NotBelowP14 { pack_cv: u32, p14: u16 },
    /// N × threshold strictly below the local rounded CVL (`local_cvl_dv`, dV)
    NotBelowCvl { pack_cv: u32, cvl_dv: u16 },
}

/// The local rounded CVL the firmware derives from P14: floor(((P14 cV + 5) & 0xFFFF) / 10), in dV (P14 65531..65535
/// wrap to 0).
pub fn local_cvl_dv(p14_cv: u16) -> u16 {
    (((u32::from(p14_cv) + 5) & 0xFFFF) / 10) as u16
}

/// N × threshold, cV (threshold in mV, a multiple of 10).
pub fn pack_cv(cells: u8, threshold_mv: u16) -> u32 {
    u32::from(cells) * u32::from(threshold_mv / 10)
}

/// Every failed condition for Monitor or Active (empty: the firmware's checks pass). OEM: always empty (OEM bypasses
/// the limits; over the CAN socket the write gate still applies).
pub fn check(s: &Setting, l: &Limits) -> Vec<Violation> {
    let mut v = vec![];
    if s.mode == Mode::Oem {
        return v;
    }
    let mv = s.threshold_mv;
    if !(7..=16).contains(&l.cells) {
        v.push(Violation::Cells { n: l.cells });
    }
    if !(70..=99).contains(&l.p80) {
        v.push(Violation::P80 { v: l.p80 });
    }
    if mv >= l.p4_mv {
        v.push(Violation::NotBelowP4 { mv, p4: l.p4_mv });
    }
    if mv <= l.p3_mv {
        v.push(Violation::NotAboveP3 { mv, p3: l.p3_mv });
    }
    if mv <= l.p2_mv {
        v.push(Violation::NotAboveP2 { mv, p2: l.p2_mv });
    }
    let pack = pack_cv(l.cells, mv);
    if pack >= u32::from(l.p14_cv) {
        v.push(Violation::NotBelowP14 { pack_cv: pack, p14: l.p14_cv });
    }
    let cvl = local_cvl_dv(l.p14_cv);
    if pack >= 10 * u32::from(cvl) {
        v.push(Violation::NotBelowCvl { pack_cv: pack, cvl_dv: cvl });
    }
    v
}

/// What the firmware would report as effective for a stored setting under `l`: Monitor → OEM and Active → suspended
/// when `check` fails.
pub fn effective_for(s: &Setting, l: &Limits) -> Effective {
    let fits = check(s, l).is_empty();
    match s.mode {
        Mode::Oem => Effective::Oem,
        Mode::Monitor if fits => Effective::Monitor,
        Mode::Monitor => Effective::Oem,
        Mode::Active if fits => Effective::Active,
        Mode::Active => Effective::Suspended,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame;
    use crate::soc_snapshot::tests::hex;

    fn s(mode: Mode, mv: u16, spread: u8) -> Setting {
        Setting::new(mode, mv, spread).unwrap()
    }

    /// The firmware tests' base: P2 3000, P3 3100, P4 3650, P14 57.60 V, 16S, P80 96.
    const BASE: Limits = Limits { cells: 16, p80: 96, p2_mv: 3000, p3_mv: 3100, p4_mv: 3650, p14_cv: 5760 };

    #[test]
    fn the_frames_match_the_reference_client() {
        assert_eq!(read_request(0).unwrap(), b"~20004664E0020AFD22\r");
        assert_eq!(read_request(1).unwrap(), b"~20014664E0020AFD21\r");
        assert_eq!(read_request(11).unwrap(), b"~200B4664E0020AFD10\r");
        for (addr, set, frame) in [
            (0, Setting::OEM, "~2000466480080B000000FC08\r"),
            (0, s(Mode::Monitor, 3550, 30), "~2000466480080B01371EFBE7\r"),
            (0, s(Mode::Active, 3550, 30), "~2000466480080B02371EFBE6\r"),
            (0, s(Mode::Active, 3520, 0), "~2000466480080B023400FBFF\r"),
            (1, s(Mode::Active, 3510, 100), "~2001466480080B023364FBF5\r"),
            (11, s(Mode::Monitor, 3590, 1), "~200B466480080B013B01FBDF\r"),
        ] {
            let f = set_request(addr, &set).unwrap();
            assert_eq!(String::from_utf8(f.clone()).unwrap(), frame);
            assert_eq!((&f[9..13], f.len()), (&b"8008"[..], 26));
        }
        assert!(read_request(22).is_err() && set_request(22, &Setting::OEM).is_err());
        // a setting built around `new` still sends nothing invalid
        assert!(set_request(0, &Setting { mode: Mode::Active, threshold_mv: 3600, spread_mv: 0 }).is_err());
    }

    #[test]
    fn only_valid_settings_exist() {
        for mv in (MIN_MV..=MAX_MV).step_by(10) {
            assert_eq!(s(Mode::Active, mv, 0).code(), ((mv - 3000) / 10) as u8);
        }
        for spread in [0, 1, 30, 100] {
            assert!(Setting::new(Mode::Monitor, 3550, spread).is_ok());
        }
        for (mode, mv, spread) in [
            (Mode::Monitor, 3500, 0), (Mode::Monitor, 3600, 0), (Mode::Active, 3555, 0), (Mode::Active, 3515, 0), (Mode::Monitor, 0, 0),
            (Mode::Active, 3550, 101), (Mode::Oem, 3550, 0), (Mode::Oem, 0, 30),
        ] {
            assert!(Setting::new(mode, mv, spread).is_err(), "{mode:?} {mv} {spread}");
        }
        assert_eq!(Setting::new(Mode::Oem, 0, 0).unwrap(), Setting::OEM);
        assert_eq!(Setting::OEM.info(), [0x0B, 0, 0, 0]);
        assert_eq!(s(Mode::Monitor, 3550, 30).info(), [0x0B, 1, 0x37, 0x1E]);
    }

    #[test]
    fn only_the_reference_shape_is_a_policy() {
        let p = |h: &str| parse(&hex(h)).unwrap();
        assert_eq!(p("0102371E02"), Policy { setting: s(Mode::Active, 3550, 30), effective: Effective::Active });
        assert_eq!(p("0102371E03"), Policy { setting: s(Mode::Active, 3550, 30), effective: Effective::Suspended });
        assert_eq!(p("0101371E01"), Policy { setting: s(Mode::Monitor, 3550, 30), effective: Effective::Monitor });
        assert_eq!(p("0101371E00"), Policy { setting: s(Mode::Monitor, 3550, 30), effective: Effective::Oem });
        assert_eq!(p("0100000000"), Policy { setting: Setting::OEM, effective: Effective::Oem });
        assert_eq!(p("0102340002"), Policy { setting: s(Mode::Active, 3520, 0), effective: Effective::Active });
        for bad in ["0100000001", "0101371E02", "0102371E00", "0103371E03", "0101320000", "0101371E65", "0100370000", "01023C0002", "0101371E03"] {
            assert!(parse(&hex(bad)).is_err(), "{bad}");
        }
        assert!(parse(&hex("0102371E")).is_err() && parse(&hex("0102371E0200")).is_err() && parse(&hex("0202371E02")).is_err());
        // a late CCL step answer [01, 01, 01, 01, 14] cannot pass as a policy
        assert!(parse(&[1, 1, 1, 1, 20]).is_err());
        // a set's answer must echo what was sent; the effective state is the firmware's
        let sent = s(Mode::Active, 3550, 30);
        assert_eq!(parse_set(&hex("0102371E02"), &sent).unwrap().effective, Effective::Active);
        assert_eq!(parse_set(&hex("0102371E03"), &sent).unwrap().effective, Effective::Suspended);
        assert!(parse_set(&hex("0101371E01"), &sent).is_err() && parse_set(&hex("0102381E02"), &sent).is_err());
        // through a frame: LENGTH 600A, 28 frame bytes
        let reply = b"~20014600600A0102371E02FB97\r";
        let f = frame::parse(reply).unwrap();
        assert_eq!((f.address, f.rtn, reply.len(), parse(&f.info).unwrap().effective), (1, 0, 28, Effective::Active));
        for (raw, rtn) in [(&b"~200146040000FDAF\r"[..], 4), (b"~200146050000FDAE\r", 5), (b"~200146080000FDAB\r", 8)] {
            let f = frame::parse(raw).unwrap();
            assert_eq!((f.rtn, f.info.len()), (rtn, 0));
        }
    }

    #[test]
    fn the_refusals_are_rtn_04_05_and_08() {
        assert_eq!(Refusal::of_rtn(4), Some(Refusal::Denied));
        assert_eq!(Refusal::of_rtn(5), Some(Refusal::Invalid));
        assert_eq!(Refusal::of_rtn(8), Some(Refusal::Persistence));
        for n in [0, 2, 6] {
            assert_eq!(Refusal::of_rtn(n), None);
        }
    }

    #[test]
    fn the_thresholds_at_16s_and_57_60_v_fit() {
        for (mv, cv) in [(3510, 5616), (3520, 5632), (3550, 5680), (3570, 5712), (3590, 5744)] {
            assert_eq!(pack_cv(16, mv), cv);
            assert!(check(&s(Mode::Active, mv, 30), &BASE).is_empty(), "{mv}");
            assert_eq!(effective_for(&s(Mode::Active, mv, 30), &BASE), Effective::Active);
        }
        // 3600 mV would be 57.60 V = P14: not a setting at all
        assert!(Setting::new(Mode::Active, 3600, 0).is_err());
        // 7, 8, 15 and 16 cells
        for n in [7, 8, 15, 16] {
            assert!(check(&s(Mode::Monitor, 3550, 0), &Limits { cells: n, ..BASE }).is_empty(), "{n}");
        }
    }

    #[test]
    fn every_firmware_bad_case_names_its_condition() {
        let a = s(Mode::Active, 3550, 30);
        let m = s(Mode::Monitor, 3550, 30);
        for (l, want) in [
            (Limits { p4_mv: 3550, ..BASE }, Violation::NotBelowP4 { mv: 3550, p4: 3550 }),
            (Limits { p2_mv: 3550, p3_mv: 3560, ..BASE }, Violation::NotAboveP2 { mv: 3550, p2: 3550 }),
            (Limits { p3_mv: 3550, ..BASE }, Violation::NotAboveP3 { mv: 3550, p3: 3550 }),
            (Limits { p14_cv: 5680, ..BASE }, Violation::NotBelowP14 { pack_cv: 5680, p14: 5680 }),
            (Limits { p14_cv: 5684, ..BASE }, Violation::NotBelowCvl { pack_cv: 5680, cvl_dv: 568 }),
            (Limits { p14_cv: 65531, ..BASE }, Violation::NotBelowCvl { pack_cv: 5680, cvl_dv: 0 }),
            (Limits { p14_cv: 65535, ..BASE }, Violation::NotBelowCvl { pack_cv: 5680, cvl_dv: 0 }),
            (Limits { cells: 6, ..BASE }, Violation::Cells { n: 6 }),
            (Limits { cells: 17, p14_cv: 65000, ..BASE }, Violation::Cells { n: 17 }),
            (Limits { p80: 69, ..BASE }, Violation::P80 { v: 69 }),
            (Limits { p80: 100, ..BASE }, Violation::P80 { v: 100 }),
        ] {
            assert!(check(&a, &l).contains(&want), "{l:?}: {:?}", check(&a, &l));
            assert_eq!(effective_for(&a, &l), Effective::Suspended, "{l:?}");
            assert_eq!(effective_for(&m, &l), Effective::Oem, "{l:?}");
            // OEM bypasses every limit
            assert!(check(&Setting::OEM, &l).is_empty());
            assert_eq!(effective_for(&Setting::OEM, &l), Effective::Oem);
        }
        // P14 56.85 V: the rounded CVL is 56.90 V, so 56.80 V fits
        assert!(check(&a, &Limits { p14_cv: 5685, ..BASE }).is_empty());
        // the firmware tests' P2 case (P2 3550, P3 still 3100) fails only the P2 condition
        assert_eq!(check(&a, &Limits { p2_mv: 3550, ..BASE }), [Violation::NotAboveP2 { mv: 3550, p2: 3550 }]);
    }

    #[test]
    fn the_local_cvl_rounds_and_wraps_like_the_firmware() {
        for (p14, cvl) in [(5760, 576), (5684, 568), (5685, 569), (5675, 568), (5674, 567), (65530, 6553), (65531, 0), (65535, 0), (0, 0)] {
            assert_eq!(local_cvl_dv(p14), cvl, "{p14}");
        }
    }

    #[test]
    fn the_limits_come_from_their_parameters() {
        let keys = crate::params::DEFINITIONS;
        assert_eq!(
            [keys[P2].0, keys[P3].0, keys[P4].0, keys[P14].0, keys[P65].0, keys[P80].0],
            ["cell_low_voltage_alarm", "cell_low_voltage_recovery", "cell_overvoltage_protection", "pack_overvoltage_protection", "cells_in_series", "intermittent_recharge_below"]
        );
    }

    #[test]
    fn the_oem_block_has_no_room_for_it() {
        // the 87 parameters and the A1 frames stay as they were; nothing of 64/0B rides in a parameter write
        assert_eq!(crate::params::DEFINITIONS.len(), 87);
        let mut b = vec![0u8, 0x3C];
        b.extend([0u8; 120]);
        b.push(0x1B);
        b.extend([0u8; 27]);
        b.push(0x08);
        b.extend([0u8; 8]);
        b.extend(b"SYN       ");
        let ascii = crate::params::write_request(0, &b).unwrap();
        assert!(!ascii.windows(4).any(|w| w == b"4664"));
    }

    /// The shared vectors for the frontend (`fullDetect.test.ts`) and the reference cross-check: settings with their
    /// frames, the CVL table, limit cases with their violations and effective states, policy and snapshot answers.
    #[test]
    fn the_shared_vectors_are_current() {
        use serde_json::json;
        let mut settings = vec![];
        for (mode, mv, spread) in [
            (Mode::Oem, 0, 0), (Mode::Monitor, 3510, 0), (Mode::Monitor, 3550, 30), (Mode::Active, 3550, 30), (Mode::Active, 3520, 0),
            (Mode::Active, 3510, 100), (Mode::Monitor, 3590, 1), (Mode::Monitor, 3500, 0), (Mode::Monitor, 3600, 0), (Mode::Active, 3555, 0),
            (Mode::Active, 3550, 101), (Mode::Oem, 3550, 0),
        ] {
            let ok = Setting::new(mode, mv, spread);
            let frames: Vec<_> = [0u8, 1, 11].iter().map(|&a| ok.as_ref().ok().map(|x| String::from_utf8(set_request(a, x).unwrap()).unwrap().trim_end().to_string())).collect();
            settings.push(json!({ "mode": mode, "threshold_mv": mv, "spread_mv": spread, "ok": ok.is_ok(), "frames": frames }));
        }
        let cvl: Vec<_> = [0u16, 5674, 5675, 5684, 5685, 5760, 65530, 65531, 65535].iter().map(|&p| json!([p, local_cvl_dv(p)])).collect();
        let mut limits = vec![];
        let cases = [
            BASE, Limits { p4_mv: 3550, ..BASE }, Limits { p2_mv: 3550, ..BASE }, Limits { p3_mv: 3550, ..BASE }, Limits { p14_cv: 5680, ..BASE },
            Limits { p14_cv: 5684, ..BASE }, Limits { p14_cv: 5685, ..BASE }, Limits { p14_cv: 65531, ..BASE }, Limits { cells: 6, ..BASE },
            Limits { cells: 17, ..BASE }, Limits { p80: 69, ..BASE }, Limits { p80: 100, ..BASE }, Limits { cells: 7, p14_cv: 2500, ..BASE },
            Limits { cells: 15, p14_cv: 5400, ..BASE }, Limits { p4_mv: 3500, p14_cv: 5600, cells: 16, ..BASE },
        ];
        for l in cases {
            for set in [Setting::OEM, s(Mode::Monitor, 3550, 30), s(Mode::Active, 3550, 30), s(Mode::Active, 3510, 0), s(Mode::Active, 3590, 100)] {
                limits.push(json!({ "setting": set, "limits": l, "violations": check(&set, &l), "effective": effective_for(&set, &l) }));
            }
        }
        let replies: Vec<_> = [
            "0102371E02", "0102371E03", "0101371E01", "0101371E00", "0100000000", "0102340002", "0100000001", "0101371E02", "0102371E00", "0103371E03",
            "0101320000", "0101371E65", "0100370000", "0101010114", "0102371E", "0202371E02",
        ]
        .iter()
        .map(|h| json!({ "hex": h, "policy": parse(&hex(h)).ok() }))
        .collect();
        // firmware-consistent synthetic states (status, flags, Event6, SOC, current cA, pack cV, max, min, rounded,
        // native low, native high, EXT high, EXT low, extra, candidate, blocker, mode)
        type Snap = (u8, u8, u8, u16, i16, u16, u16, u16, u8, u16, u16, u16, u16, u8, u8, u8, u8);
        let enc = |v: Snap| {
            let (status, flags, ev6, soc, cur, pack, max, min, rounded, nlow, nhigh, high, low, extra, cand, block, mode) = v;
            let mut b = vec![1, status, flags, ev6, 0, 0];
            for w in [soc, cur as u16, pack, max, min, 5600] {
                b.extend(w.to_be_bytes());
            }
            b.extend([rounded, 31]);
            for w in [nlow, nhigh, high, low] {
                b.extend(w.to_be_bytes());
            }
            b.extend([extra, cand, block, mode]);
            b.iter().map(|x| format!("{x:02X}")).collect::<String>()
        };
        let mut snaps: Vec<(String, bool)> = vec![(crate::soc_snapshot::tests::LIGHT.to_string(), false)];
        for (v, policy) in [
            // Active: voltage held, the low-current dwell still running at +2.50 A
            ((0, 0, 0, 999, 250, 5690, 3559, 3551, 100, 24, 1801, 1801, 24, 0, 0, 6, 2), true),
            // Active: charging too strongly (+40.00 A, the latch set)
            ((0x80, 0, 0, 995, 4000, 5700, 3565, 3555, 100, 0, 900, 900, 0, 0, 0, 6, 2), true),
            // Monitor: the voltage dwell running
            ((0, 0, 0, 990, 150, 5685, 3556, 3551, 99, 31, 600, 600, 31, 0, 0, 5, 1), true),
            // Monitor: native waiting, the full flag clear
            ((0, 0, 0x02, 999, 0, 5620, 3515, 3510, 100, 31, 1801, 1801, 31, 0, 0, 4, 1), true),
            // Active: raw Event6 bit 7 keeps the counters at zero
            ((0, 0, 0x80, 990, 100, 5685, 3556, 3551, 99, 31, 1801, 0, 0, 0, 0, 1, 2), true),
            // suspended Active
            ((0, 0, 0, 990, 100, 5685, 3556, 3551, 99, 31, 1801, 0, 0, 0, 0, 1, 3), true),
            // Active: the extra-wait candidate admitted, extra wait on
            ((0, 0, 0, 999, 50, 5690, 3559, 3551, 100, 31, 1801, 1801, 31, 1, 2, 0, 2), true),
            // Active: the final correction candidate at 98.5 %
            ((0, 0, 0, 985, 50, 5690, 3559, 3551, 99, 31, 1801, 1801, 31, 0, 1, 0, 2), true),
            // Active: spread above the limit
            ((0, 0, 0, 990, 50, 5690, 3600, 3540, 99, 31, 1801, 0, 0, 0, 0, 2, 2), true),
            // Active: discharging
            ((0x01, 0, 0, 990, -500, 5600, 3502, 3498, 99, 0, 0, 0, 0, 0, 0, 3, 2), true),
            // Active: both EXT dwells mature, the native side decides
            ((0, 0, 0, 990, 50, 5690, 3559, 3551, 99, 31, 1801, 1801, 31, 0, 0, 7, 2), true),
            // Monitor stored, effective OEM (or not evaluated yet): the tail zero
            ((0, 0x02, 0, 1000, 50, 5690, 3559, 3551, 100, 31, 1801, 0, 0, 0, 0, 0, 0), true),
            // unknown codes, kept raw
            ((0, 0, 0, 990, 50, 5690, 3559, 3551, 99, 31, 1801, 1801, 31, 2, 3, 8, 4), true),
        ] {
            snaps.push((enc(v), policy));
        }
        let wrong_format = format!("02{}", &crate::soc_snapshot::tests::LIGHT[2..]);
        snaps.push((wrong_format, true));
        snaps.push((crate::soc_snapshot::tests::LIGHT[..62].to_string(), false));
        let snapshots: Vec<_> = snaps.iter().map(|(h, policy)| json!({ "hex": h, "policy": policy, "snapshot": crate::soc_snapshot::parse(&hex(h), *policy).ok() })).collect();
        let text_of = |f: Vec<u8>| String::from_utf8(f).unwrap().trim_end().to_string();
        let reads: Vec<_> = [0u8, 1, 11].iter().map(|&a| text_of(read_request(a).unwrap())).collect();
        let snapshot_reads: Vec<_> = [0u8, 1, 11].iter().map(|&a| text_of(crate::soc_snapshot::request(a).unwrap())).collect();
        let vectors = json!({
            "comment": "generated by openbms-proto full_detect::tests::the_shared_vectors_are_current; do not edit",
            "reads": reads,
            "snapshot_reads": snapshot_reads,
            "settings": settings, "cvl": cvl, "limits": limits, "replies": replies, "snapshots": snapshots,
        });
        let text = format!("{}\n", serde_json::to_string(&vectors).unwrap());
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../app/src/generated/fulldetect.vectors.json");
        if std::env::var_os("UPDATE_ACCESS").is_some() {
            std::fs::write(&path, &text).unwrap();
        }
        let now = std::fs::read_to_string(&path).unwrap_or_default();
        assert!(now == text, "app/src/generated/fulldetect.vectors.json is stale: UPDATE_ACCESS=1 cargo test -p openbms-proto");
    }
}
