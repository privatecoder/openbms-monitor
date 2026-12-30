//! `fullDetectLive.ts` `whyNotFull`: why a pack is (not yet) taken as full, as far as its live SOC snapshot (64/09) and,
//! when read fresh for the same board, its setting and cell count say. Keys only (the UI's `fdl.why.*`), with the
//! numbers some of them name.

use openbms_proto::full_detect::{Effective, Mode, Policy};
use openbms_proto::SocSnapshot;
use serde_json::{json, Value};

pub const VOLTAGE_PASSES: u32 = 1801;
pub const LOW_PASSES: u32 = 31;
/// A snapshot older than this is outdated: no statement about the values now (`SNAPSHOT_STALE_MS`).
pub const SNAPSHOT_STALE_MS: i64 = 30_000;
/// The setting and limits of a session count this long (`fullDetectCtl.ts` `DETAIL_STALE_MS`).
pub const DETAIL_STALE_MS: i64 = 5 * 60_000;
const HIGH_CA: i16 = 300;
const LATCH_CA: i16 = 280;
/// Statements about the values measured now (`FullDetectLive.tsx` `NOW_KEYS`).
pub const NOW_KEYS: [&str; 3] = ["fdl.why.voltageLow", "fdl.why.currentHigh", "fdl.why.currentHighLatch"];

fn mode_of(e: Effective) -> u8 {
    match e {
        Effective::Oem => 0,
        Effective::Monitor => 1,
        Effective::Active => 2,
        Effective::Suspended => 3,
    }
}

/// `lagging`: the evaluation predates the setting read (another evaluated mode than the setting's effective one).
pub fn lagging(s: &SocSnapshot, p: Option<&Policy>) -> bool {
    match (s.ext, p) {
        (Some(e), Some(p)) => e.mode != mode_of(p.effective),
        _ => false,
    }
}

/// `whyNotFull(s, p, cells)`: (key, params) in the UI's order.
pub fn why_not_full(s: &SocSnapshot, p: Option<&Policy>, cells: Option<u32>) -> Vec<(&'static str, Option<Value>)> {
    let mut out: Vec<(&'static str, Option<Value>)> = vec![];
    let e = s.ext;
    if s.limiter_feedback() {
        out.push((if e.is_some() { "fdl.why.event6" } else { "fdl.why.event6Light" }, None));
    }
    if s.waiting() {
        out.push(("fdl.why.waitingNative", None));
    }
    let skips = s.soc_tenths >= 990 && !s.native_full() && !s.waiting();
    let Some(e) = e else {
        if skips {
            out.push(("fdl.why.oemSkips", None));
        }
        if s.soc_tenths >= 1000 && !s.waiting() {
            out.push(("fdl.why.notProof", None));
        }
        return out;
    };
    let unknown = |what: &str, n: u8| ("fdl.why.unknown", Some(json!({ "what": what, "n": n })));
    if e.mode > 3 {
        out.push(unknown("mode", e.mode));
        return out;
    }
    if lagging(s, p) {
        out.push(("fdl.why.lag", None));
        return out;
    }
    let setting = p.map(|p| p.setting);
    if e.mode == 0 {
        out.push((if setting.is_some_and(|x| x.mode == Mode::Monitor) { "fdl.why.monitorInactive" } else { "fdl.why.evalOem" }, None));
        if skips {
            out.push(("fdl.why.oemSkips", None));
        }
        return out;
    }
    if e.mode == 3 {
        out.push(("fdl.why.suspended", None));
        return out;
    }
    if e.extra_wait == 1 {
        out.push(("fdl.why.waitingExtra", None));
    } else if e.extra_wait > 1 {
        out.push(unknown("wait", e.extra_wait));
    }
    match e.candidate {
        0 => {}
        1 => out.push(("fdl.why.candFinal", None)),
        2 => out.push(("fdl.why.candWait", None)),
        n => out.push(unknown("candidate", n)),
    }
    let ext_setting = setting.filter(|x| x.mode != Mode::Oem);
    match e.blocker {
        0 => {}
        1 => out.push(("fdl.why.inputs", None)),
        2 => {
            out.push(("fdl.why.spreadNoMax", None));
            if let Some(x) = ext_setting {
                out.push(("fdl.why.spreadLimit", Some(json!({ "max": x.spread_mv }))));
            }
        }
        3 => out.push(("fdl.why.discharge", None)),
        4 => out.push(("fdl.why.blockWaiting", None)),
        5 => {
            out.push(("fdl.why.voltageHold", Some(json!({ "n": e.high, "of": VOLTAGE_PASSES }))));
            let target = cells.zip(ext_setting).map(|(n, x)| n * (u32::from(x.threshold_mv) / 10));
            if let Some(target) = target.filter(|t| u32::from(s.pack_cv) < *t) {
                out.push(("fdl.why.voltageLow", Some(json!({ "pack": s.pack_cv, "target": target }))));
            }
        }
        6 => {
            out.push(("fdl.why.currentHold", Some(json!({ "n": e.low, "of": LOW_PASSES }))));
            let latch = s.status & 0x80 != 0;
            if s.current_ca >= HIGH_CA {
                out.push(("fdl.why.currentHigh", Some(json!({ "current": s.current_ca }))));
            } else if latch && s.current_ca >= LATCH_CA {
                out.push(("fdl.why.currentHighLatch", Some(json!({ "current": s.current_ca }))));
            }
        }
        7 => out.push(("fdl.why.nativeGates", None)),
        n => out.push(unknown("blocker", n)),
    }
    if s.soc_tenths >= 1000 && !s.waiting() && e.extra_wait != 1 {
        out.push(("fdl.why.notProof", None));
    }
    out
}
