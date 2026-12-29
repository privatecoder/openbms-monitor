//! CID2 0x64 INFO 09: the live SOC snapshot of EMU1101-EXT Light 1.5.7 and Full 1.6.8 (read-capability bit 5,
//! `maint::CAP_SOC_SNAPSHOT`). Read only, at the pack's own address over RS485-1/2 or the CAN socket; no permission.
//!
//! The answer is RTN 00 with 32 bytes, format 1, words big-endian. It is read from live memory while the firmware keeps
//! running: no atomic sample, no device time. Offsets 24–31 carry the Full line's own qualification (independent
//! counters, extra wait, last candidate, blocker and evaluated mode); Light writes zeros there, which never count as a
//! running Full function. Unknown codes in 28–31 are kept raw (shown as unknown, nothing concluded from them).

use crate::error::{Error, Result};
use crate::frame::encode_request;
use serde::Serialize;

const CID2: u8 = 0x64;
const READ: u8 = 0x09;
pub const LEN: usize = 32;
pub const FORMAT: u8 = 1;

/// Saturation of the independent voltage counter (30 min of passes) and of the low-current counter.
pub const VOLTAGE_PASSES: u16 = 1801;
pub const LOW_CURRENT_PASSES: u16 = 31;
/// The native gates: the validity dwell (≥ 30), the native voltage counter (> 1800), the native low-current counter (> 30).
pub const NATIVE_VALIDITY: u8 = 30;

/// Offsets 24–31 of a Full pack (capability bit 6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ExtState {
    /// independent voltage counter (passes while pack ≥ N × threshold), saturates at 1801
    pub high: u16,
    /// independent low-current counter, saturates at 31
    pub low: u16,
    /// raw byte 28: 0 no, 1 the extra wait is active
    pub extra_wait: u8,
    /// raw byte 29 (`Candidate::of`)
    pub candidate: u8,
    /// raw byte 30 (`Blocker::of`)
    pub blocker: u8,
    /// raw byte 31 (`EvaluatedMode::of`)
    pub mode: u8,
}

/// The last decision point (byte 29); not a confirmation of a Q change or a lasting wait.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Candidate {
    None,
    /// the final Q correction admitted (SOC 95.0–98.9 %)
    FinalCorrection,
    /// the extra wait at SOC ≥ 99.0 %, before the recharge gates
    ExtraWait,
    Unknown(u8),
}

impl Candidate {
    pub fn of(b: u8) -> Self {
        match b {
            0 => Self::None,
            1 => Self::FinalCorrection,
            2 => Self::ExtraWait,
            n => Self::Unknown(n),
        }
    }
}

/// The last blocker (byte 30).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Blocker {
    /// none (a candidate was admitted) or inactive
    None,
    /// inputs or limits (measurements, events incl. raw Event6 bit 7, parameters, suspended)
    Inputs,
    /// the cell spread exceeds the configured maximum
    Spread,
    Discharge,
    /// native recharge waiting or the extra wait
    Waiting,
    /// the independent voltage counter has not reached 1801
    VoltageDwell,
    /// the independent low-current counter has not reached 31
    CurrentDwell,
    /// both EXT dwells mature; the native gates or the SOC decide
    NativeGates,
    Unknown(u8),
}

impl Blocker {
    pub fn of(b: u8) -> Self {
        match b {
            0 => Self::None,
            1 => Self::Inputs,
            2 => Self::Spread,
            3 => Self::Discharge,
            4 => Self::Waiting,
            5 => Self::VoltageDwell,
            6 => Self::CurrentDwell,
            7 => Self::NativeGates,
            n => Self::Unknown(n),
        }
    }
}

/// The mode of the last evaluation (byte 31); can lag a setting just saved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EvaluatedMode {
    Oem,
    Monitor,
    Active,
    Suspended,
    Unknown(u8),
}

impl EvaluatedMode {
    pub fn of(b: u8) -> Self {
        match b {
            0 => Self::Oem,
            1 => Self::Monitor,
            2 => Self::Active,
            3 => Self::Suspended,
            n => Self::Unknown(n),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct SocSnapshot {
    /// byte 1, raw: bit 0 discharge status, bit 7 the charge latch (≥ 3.00 A, clears below 2.80 A)
    pub status: u8,
    /// byte 2, the native flags: bit 1 native full, bits 2/3 capacity learning
    pub native_flags: u8,
    /// byte 3, raw Event6 (the OEM 0x44 masks bit 7): bit 1 recharge waiting, bit 7 limiter feedback (GPIO14)
    pub event6_raw: u8,
    pub event1: u8,
    pub event2: u8,
    /// internal SOC, 0.1 %
    pub soc_tenths: u16,
    /// signed pack current, 0.01 A (charging positive)
    pub current_ca: i16,
    /// pack voltage, 0.01 V
    pub pack_cv: u16,
    pub cell_max_mv: u16,
    pub cell_min_mv: u16,
    /// the native full-detection threshold of the pack, 0.01 V
    pub native_target_cv: u16,
    /// the rounded SOC % (the one P80 compares)
    pub soc_rounded: u8,
    /// the low byte of the native validity counter (the gate compares the whole word with 30)
    pub native_validity: u8,
    /// native low-current and voltage counters
    pub native_low: u16,
    pub native_high: u16,
    /// offsets 24–31; None for a pack without capability bit 6 (Light: zeros, never a running Full function)
    pub ext: Option<ExtState>,
    /// a pack without bit 6 sent non-zero bytes at 24–31 (kept out of `ext`)
    pub ext_unexpected: bool,
}

impl SocSnapshot {
    pub fn native_full(&self) -> bool {
        self.native_flags & 0x02 != 0
    }

    pub fn waiting(&self) -> bool {
        self.event6_raw & 0x02 != 0
    }

    pub fn limiter_feedback(&self) -> bool {
        self.event6_raw & 0x80 != 0
    }

    /// Highest minus lowest cell; None when they are implausible (lowest above highest).
    pub fn spread_mv(&self) -> Option<u16> {
        self.cell_max_mv.checked_sub(self.cell_min_mv)
    }
}

fn check_address(address: u8) -> Result<()> {
    if address > 21 {
        return Err(Error::Layout("0x64 address must be 0..=21"));
    }
    Ok(())
}

/// Read the snapshot of the pack at `address` (changes nothing).
pub fn request(address: u8) -> Result<Vec<u8>> {
    check_address(address)?;
    encode_request(address, CID2, &[READ])
}

/// Exactly format 1 with 32 bytes. `policy`: the pack's capability bit 6 (only then are 24–31 its own state).
pub fn parse(info: &[u8], policy: bool) -> Result<SocSnapshot> {
    if info.len() != LEN || info[0] != FORMAT {
        return Err(Error::Layout("0x64/09 answer is not format 01 with 32 bytes"));
    }
    let w = |i: usize| u16::from_be_bytes([info[i], info[i + 1]]);
    let tail = &info[24..32];
    let ext = policy.then(|| ExtState { high: w(24), low: w(26), extra_wait: info[28], candidate: info[29], blocker: info[30], mode: info[31] });
    Ok(SocSnapshot {
        status: info[1], native_flags: info[2], event6_raw: info[3], event1: info[4], event2: info[5],
        soc_tenths: w(6), current_ca: w(8) as i16, pack_cv: w(10), cell_max_mv: w(12), cell_min_mv: w(14),
        native_target_cv: w(16), soc_rounded: info[18], native_validity: info[19], native_low: w(20), native_high: w(22),
        ext, ext_unexpected: !policy && tail.iter().any(|&b| b != 0),
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::frame;

    pub(crate) fn hex(s: &str) -> Vec<u8> {
        (0..s.len() / 2).map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap()).collect()
    }

    /// The firmware project's reference snapshot (Light shape): status 16, SOC 98.9 %, −1.00 A, 56.80 V, cells
    /// 3550/3550, native threshold 56.00 V, rounded 99, validity 31, native low 30, native high 1800.
    pub(crate) const LIGHT: &str = "01100000000003DDFF9C16300DDE0DDE15E0631F001E07080000000000000000";
    /// Synthetic, decode only (not a state the firmware produces): every field non-zero.
    const FULL: &str = "01820282000003E8FF06163A0DE90DDD15E0641F000C07090598001801020602";

    #[test]
    fn the_request_is_info_09_at_the_pack_address() {
        assert_eq!(request(0).unwrap(), b"~20004664E00209FD2A\r");
        assert_eq!(request(1).unwrap(), b"~20014664E00209FD29\r");
        assert_eq!(request(11).unwrap(), b"~200B4664E00209FD18\r");
        assert!(request(22).is_err());
    }

    #[test]
    fn the_reference_vector_decodes_through_its_frame() {
        let raw = b"~20004600C04001100000000003DDFF9C16300DDE0DDE15E0631F001E07080000000000000000F044\r";
        assert_eq!(raw.len(), 82);
        let f = frame::parse(raw).unwrap();
        assert_eq!((f.address, f.rtn, &raw[9..13]), (0, 0, &b"C040"[..]));
        assert_eq!(f.info, hex(LIGHT));
        let s = parse(&f.info, false).unwrap();
        assert_eq!((s.status, s.soc_tenths, s.current_ca, s.pack_cv, s.cell_max_mv, s.cell_min_mv), (16, 989, -100, 5680, 3550, 3550));
        assert_eq!((s.native_target_cv, s.soc_rounded, s.native_validity, s.native_low, s.native_high), (5600, 99, 31, 30, 1800));
        assert_eq!((s.ext, s.ext_unexpected, s.native_full(), s.waiting(), s.limiter_feedback(), s.spread_mv()), (None, false, false, false, false, Some(0)));
    }

    #[test]
    fn the_full_tail_is_decoded_only_with_bit_6() {
        let s = parse(&hex(FULL), true).unwrap();
        assert_eq!((s.status, s.native_full(), s.waiting(), s.limiter_feedback()), (0x82, true, true, true));
        assert_eq!((s.soc_tenths, s.current_ca, s.pack_cv, s.cell_max_mv, s.cell_min_mv, s.spread_mv()), (1000, -250, 5690, 3561, 3549, Some(12)));
        assert_eq!((s.native_target_cv, s.soc_rounded, s.native_validity, s.native_low, s.native_high), (5600, 100, 31, 12, 1801));
        assert_eq!(s.ext, Some(ExtState { high: 1432, low: 24, extra_wait: 1, candidate: 2, blocker: 6, mode: 2 }));
        let e = s.ext.unwrap();
        assert_eq!((Candidate::of(e.candidate), Blocker::of(e.blocker), EvaluatedMode::of(e.mode)), (Candidate::ExtraWait, Blocker::CurrentDwell, EvaluatedMode::Active));
        // the same bytes from a pack without bit 6: the tail is not its state, only noted
        let l = parse(&hex(FULL), false).unwrap();
        assert_eq!((l.ext, l.ext_unexpected), (None, true));
        let mut light = hex(LIGHT);
        light[24] = 1;
        assert!(parse(&light, false).unwrap().ext_unexpected);
    }

    #[test]
    fn the_current_is_signed() {
        for (word, ca) in [([0x00, 0xFA], 250i16), ([0xFF, 0x06], -250), ([0x7F, 0xFF], i16::MAX), ([0x80, 0x00], i16::MIN), ([0, 0], 0)] {
            let mut v = hex(LIGHT);
            v[8..10].copy_from_slice(&word);
            assert_eq!(parse(&v, false).unwrap().current_ca, ca);
        }
    }

    #[test]
    fn every_code_maps_and_unknown_ones_stay_raw() {
        let c: Vec<_> = (0..=3).map(Candidate::of).collect();
        assert_eq!(c, [Candidate::None, Candidate::FinalCorrection, Candidate::ExtraWait, Candidate::Unknown(3)]);
        let b: Vec<_> = (0..=8).map(Blocker::of).collect();
        assert_eq!(b, [Blocker::None, Blocker::Inputs, Blocker::Spread, Blocker::Discharge, Blocker::Waiting, Blocker::VoltageDwell, Blocker::CurrentDwell, Blocker::NativeGates, Blocker::Unknown(8)]);
        let m: Vec<_> = (0..=4).map(EvaluatedMode::of).collect();
        assert_eq!(m, [EvaluatedMode::Oem, EvaluatedMode::Monitor, EvaluatedMode::Active, EvaluatedMode::Suspended, EvaluatedMode::Unknown(4)]);
        // an answer with unknown codes still decodes (the reference client rejects it; the app shows them as unknown)
        let mut v = hex(FULL);
        v[28..32].copy_from_slice(&[2, 3, 8, 4]);
        let e = parse(&v, true).unwrap().ext.unwrap();
        assert_eq!((e.extra_wait, e.candidate, e.blocker, e.mode), (2, 3, 8, 4));
    }

    #[test]
    fn only_format_1_with_32_bytes_is_a_snapshot() {
        let good = hex(LIGHT);
        assert!(parse(&good[..31], false).is_err());
        assert!(parse(&[good.clone(), vec![0]].concat(), false).is_err());
        for format in [0u8, 2] {
            let mut f = good.clone();
            f[0] = format;
            assert!(parse(&f, true).is_err(), "{format}");
        }
    }

    #[test]
    fn soc_full_flag_and_waiting_are_independent() {
        for (tenths, word) in [(989u16, [0x03, 0xDD]), (990, [0x03, 0xDE]), (999, [0x03, 0xE7]), (1000, [0x03, 0xE8])] {
            let mut v = hex(LIGHT);
            v[6..8].copy_from_slice(&word);
            assert_eq!(parse(&v, false).unwrap().soc_tenths, tenths);
        }
        // native full at 98.9 %, not at 100 %
        let mut v = hex(LIGHT);
        v[2] = 0x02;
        assert!(parse(&v, false).unwrap().native_full());
        let mut v = hex(LIGHT);
        v[6..8].copy_from_slice(&[0x03, 0xE8]);
        assert!(!parse(&v, false).unwrap().native_full());
        // waiting without the native full flag
        let mut v = hex(LIGHT);
        v[3] = 0x02;
        let s = parse(&v, false).unwrap();
        assert!(s.waiting() && !s.native_full() && !s.limiter_feedback());
        // raw Event6 bit 7 alone
        v[3] = 0x80;
        let s = parse(&v, false).unwrap();
        assert!(s.limiter_feedback() && !s.waiting());
        // implausible extremes give no spread
        let mut v = hex(LIGHT);
        v[12..14].copy_from_slice(&[0x0D, 0xDD]);
        assert_eq!(parse(&v, false).unwrap().spread_mv(), None);
    }
}
