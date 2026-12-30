//! Cached on-demand diagnostics: what the user's own reads of a pack gave (full detection, live SOC snapshot, CCL step,
//! access routes, memory diagnosis, calibration, stored SOC, clock), copied into the live cache by the app's commands
//! and formatted here. Nothing here can ask a pack anything: a section is only ever what a command already read.
//!
//! Statuses (D2): `ok`; `not_read` (nothing read on this link and board); `unsupported` with a `reason` (the capability
//! is absent, the bus cannot carry it, the feed carries no such read, or the CCL step at a slave address); `read_failed`
//! with a `fail` word; `stale` (a write that may have applied without a read-back, a Group0 write since, or inputs that
//! changed since). Age alone never makes a section stale.

use crate::live::{FailKind, Generation, Obs, PackMeta};
use crate::mcp::out;
use openbms_proto::ExtInfo;
use serde_json::{json, Value};
use std::time::Instant;

/// One diagnostic section of a pack (the `section` of a `pack` request and of `pack_diagnostics`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Section {
    FullDetection,
    SocSnapshot,
    /// the master's CCL decrease step (address 0 only)
    CclStep,
    Access,
    Memory,
    Calibration,
    SocStore,
    Clock,
    /// the decoded parameter block of the feed (`not_read` until the feed carries it)
    Parameters,
}

impl Section {
    pub const ALL: [Section; 9] = [
        Section::FullDetection, Section::SocSnapshot, Section::CclStep, Section::Access, Section::Memory, Section::Calibration, Section::SocStore, Section::Clock,
        Section::Parameters,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Section::FullDetection => "full_detection",
            Section::SocSnapshot => "soc_snapshot",
            Section::CclStep => "ccl_step",
            Section::Access => "access",
            Section::Memory => "memory",
            Section::Calibration => "calibration",
            Section::SocStore => "soc_store",
            Section::Clock => "clock",
            Section::Parameters => "parameters",
        }
    }

    pub fn parse(s: &str) -> Option<Section> {
        Section::ALL.into_iter().find(|x| x.as_str() == s)
    }

    pub fn names() -> Vec<&'static str> {
        Section::ALL.iter().map(|s| s.as_str()).collect()
    }

    fn help_id(self) -> Option<&'static str> {
        match self {
            Section::FullDetection => Some("topic.fullDetect"),
            Section::SocSnapshot => Some("topic.fullDetectLive"),
            Section::CclStep => Some("topic.cclStep"),
            Section::Access => Some("topic.access"),
            Section::Memory => Some("topic.memoryDiagnosis"),
            Section::Calibration | Section::SocStore => Some("topic.remoteDiagnosis"),
            Section::Parameters => Some("topic.switches"),
            Section::Clock => None,
        }
    }

    /// Build-keyed: an identity of another build, other capabilities or another state at the address ends it. The clock
    /// (0x4D) is the OEM's and stays.
    pub fn build_keyed(self) -> bool {
        self != Section::Clock
    }

    /// What the add-on's feed v1 carries: the CCL step and (later) the parameter block; nothing else.
    fn on_feed(self) -> bool {
        matches!(self, Section::CclStep | Section::Parameters)
    }
}

/// Why a section is `unsupported` (a fixed word).
pub mod reason {
    /// the pack's own 64/03 does not announce it (or no supported EXT identity)
    pub const CAPABILITY: &str = "capability";
    /// the connection's bus does not carry this read
    pub const BUS: &str = "bus";
    /// the add-on's feed v1 carries no such read
    pub const FEED_V1: &str = "feed_v1";
    /// the CCL step acts only at the master (address 0)
    pub const MASTER_ONLY: &str = "master_only";
}

/// Why a section is `stale` (a fixed word).
pub mod stale {
    /// a write that may have applied, and its read-back failed
    pub const WRITE_UNVERIFIED: &str = "write_unverified";
    /// Group0 was written since the read
    pub const GROUP0_WRITE: &str = "group0_write";
    /// an input of the decisions changed since (groups, marker, proof, roster, gates)
    pub const INPUTS_CHANGED: &str = "inputs_changed";
    /// a newer lightweight read of the same board shows another evaluated mode than the detail
    pub const NEWER_SNAPSHOT: &str = "newer_snapshot";
}

/// The 64/0A read of a pack, as the full detection command had it (no serial).
#[derive(Clone, Debug, PartialEq)]
pub struct FullDetection {
    /// "uart0" | "uart1"
    pub channel: &'static str,
    pub policy: openbms_proto::full_detect::Policy,
    pub limits: Option<openbms_proto::full_detect::Limits>,
    pub group0: Option<u8>,
    pub violations: Vec<openbms_proto::full_detect::Violation>,
}

/// The setting and limits of a snapshot session with detail, with their own time.
#[derive(Clone, Debug, PartialEq)]
pub struct Detail {
    pub policy: Option<openbms_proto::full_detect::Policy>,
    pub limits: Option<openbms_proto::full_detect::Limits>,
    pub at_ms: i64,
}

/// The live SOC snapshot (64/09); `detail` from the last session that asked it (kept over lighter reads).
#[derive(Clone, Debug, PartialEq)]
pub struct Snapshot {
    pub snapshot: openbms_proto::SocSnapshot,
    pub detail: Option<Detail>,
}

/// The access routes of the connection's channel as the app decided them, with the inputs it had.
#[derive(Clone, Debug, PartialEq)]
pub struct Access {
    /// "uart0" | "uart1"; None without a connection
    pub channel: Option<&'static str>,
    pub decisions: Vec<openbms_proto::access::Decision>,
    pub group0_known: bool,
    pub group7_known: bool,
    /// "live" (this connection's own identity), "stored" (a stored proof of the board), "none"
    pub proof: &'static str,
    /// the facts the decisions were made from (the identity among them): checked against the identity the cache
    /// observed for the address
    pub facts: openbms_proto::access::Facts,
}

/// The three 0x64/05 pages, each its value (without the raw bytes) or its own failure.
#[derive(Clone, Debug, PartialEq)]
pub struct Calibration {
    pub pages: [Result<openbms_proto::CalibrationPage, FailKind>; 3],
}

/// The 0x64/06 read (raw records dropped) and the capability bits that vouch for its parts.
#[derive(Clone, Debug, PartialEq)]
pub struct SocStore {
    pub store: openbms_proto::SocStore,
    pub records: bool,
    pub energy: bool,
    pub checkpoint: bool,
}

/// The BMS clock (0x4D) as read, or as read back after a set.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Clock {
    pub time: openbms_proto::BmsTime,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Diag {
    FullDetection(FullDetection),
    SocSnapshot(Snapshot),
    CclStep(openbms_proto::CclStep),
    Access(Access),
    Memory(openbms_proto::MemoryDiagnosis),
    Calibration(Calibration),
    SocStore(SocStore),
    Clock(Clock),
    /// the feed's decoded parameter block (its device name dropped at ingestion)
    Parameters(crate::params_view::View),
}

/// One section's observation: the value or its failure, the build it was read under, why it is unsupported or stale.
#[derive(Clone, Debug, PartialEq)]
pub struct DiagObs {
    pub obs: Obs<Diag>,
    pub build: Option<ExtInfo>,
    pub reason: Option<&'static str>,
    /// every cause that makes the value stale, apart (`stale::*`): clearing one leaves the others
    pub stale: Vec<&'static str>,
    /// the oldest ticket of a field the value kept from an earlier read (a snapshot's detail, the limits and Group0 kept
    /// over a setting's read-back): its provenance counts for the row's board check
    pub since: Option<crate::live::Ticket>,
}

impl DiagObs {
    pub fn status(&self) -> &'static str {
        match &self.obs.value {
            Err(FailKind::Unsupported) => "unsupported",
            Err(_) => "read_failed",
            Ok(_) if !self.stale.is_empty() => "stale",
            Ok(_) => "ok",
        }
    }

    /// Add a stale cause (each once).
    pub fn add_stale(&mut self, why: &'static str) {
        if !self.stale.contains(&why) {
            self.stale.push(why);
        }
    }
}

/// The status of `section` at `address` without its values (the availability summary of `live_state`).
pub fn status(g: &Generation, meta: Option<&PackMeta>, address: u8, section: Section) -> &'static str {
    if fixed_unsupported(g, address, section).is_some() {
        return "unsupported";
    }
    meta.and_then(|m| m.diag.get(&section)).map_or("not_read", DiagObs::status)
}

/// A section the link cannot have: the feed carries no such read, the CCL step lives at the master only.
fn fixed_unsupported(g: &Generation, address: u8, section: Section) -> Option<&'static str> {
    if section == Section::CclStep && address != 0 {
        return Some(reason::MASTER_ONLY);
    }
    if g.source_kind == Some("mqtt") && !section.on_feed() {
        return Some(reason::FEED_V1);
    }
    None
}

/// The body of a section answer: status, its fail/reason/stale word, times, the build it was read under and the values.
pub fn answer(g: &Generation, meta: Option<&PackMeta>, address: u8, section: Section, now: Instant) -> Value {
    let mut v = json!({ "status": "not_read", "help_id": section.help_id() });
    if let Some(r) = fixed_unsupported(g, address, section) {
        v["status"] = json!("unsupported");
        v["reason"] = json!(r);
        return v;
    }
    let Some(d) = meta.and_then(|m| m.diag.get(&section)) else { return v };
    v["status"] = json!(d.status());
    v["age_s"] = json!(d.obs.age_s(now));
    v["t"] = out::t(d.obs.at_ms);
    v["t_ms"] = json!(d.obs.at_ms);
    v["source"] = json!(d.obs.source.as_str());
    match &d.obs.value {
        Err(FailKind::Unsupported) => v["reason"] = json!(d.reason.unwrap_or(reason::CAPABILITY)),
        Err(k) => v["fail"] = json!(k.as_str()),
        Ok(x) => {
            if !d.stale.is_empty() {
                v["stale_reasons"] = json!(d.stale);
            }
            let mut refs = crate::catalog::BuildRefs::default();
            if let Some(i) = d.build.as_ref() {
                match crate::catalog::listed(i.format, i.base, i.patch, &i.build_id_hex()) {
                    Some(b) => v["release"] = json!(b.name),
                    None => v["build_ref"] = json!(refs.of(i)),
                }
            }
            if let Diag::SocSnapshot(Snapshot { detail: Some(det), .. }) = x {
                v["detail_t_ms"] = json!(det.at_ms);
            }
            v["values"] = values(x, g, address, d.obs.at_ms, now);
        }
    }
    v
}

/// A blank section answer in place of `v`'s body (an address a restricted scope does not cover): like one never read.
pub fn blank(v: &mut Value, section: Section) {
    let Some(o) = v.as_object_mut() else { return };
    const KEEP: [&str; 13] = ["app_version", "protocol", "generation", "source_kind", "bank", "time_zone", "live", "installation", "installation_label", "address", "section", "covered", "help_id"];
    o.retain(|k, _| KEEP.contains(&k.as_str()));
    o.insert("status".into(), json!("not_read"));
    o.insert("help_id".into(), json!(section.help_id()));
}

fn values(d: &Diag, g: &Generation, address: u8, at_ms: i64, now: Instant) -> Value {
    match d {
        Diag::FullDetection(f) => full_detection(f),
        Diag::SocSnapshot(s) => snapshot(s, at_ms, crate::live::wall_ms()),
        Diag::CclStep(c) => json!({ "down_a": c.down, "up_a": c.up, "min_a": c.min, "max_a": c.max }),
        Diag::Access(a) => access(a),
        Diag::Memory(m) => json!({ "params": m.params, "params_compare": m.params_compare, "soc": m.soc, "soc_compare": m.soc_compare, "lock": m.lock, "cache_flags": m.cache }),
        Diag::Calibration(c) => calibration(c),
        Diag::SocStore(s) => soc_store(s, g, address, now),
        Diag::Clock(c) => clock(c, at_ms, &chrono::Local),
        Diag::Parameters(p) => json!({ "parameters": crate::params_view::parameters(p, None), "switches": crate::params_view::switches(p, None), "note": crate::params_view::NOTE }),
    }
}

fn serde<T: serde::Serialize>(x: &T) -> Value {
    serde_json::to_value(x).unwrap_or(Value::Null)
}

fn policy(p: &openbms_proto::full_detect::Policy) -> Value {
    json!({ "mode": serde(&p.setting.mode), "threshold_mv": p.setting.threshold_mv, "spread_mv": p.setting.spread_mv, "effective": serde(&p.effective) })
}

fn limits(l: &openbms_proto::full_detect::Limits) -> Value {
    json!({ "cells": l.cells, "p80_pct": l.p80, "p2_mv": l.p2_mv, "p3_mv": l.p3_mv, "p4_mv": l.p4_mv, "p14_v": out::f(Some(f64::from(l.p14_cv) / 100.0), 2) })
}

fn full_detection(f: &FullDetection) -> Value {
    json!({ "channel": f.channel, "setting": policy(&f.policy), "limits": f.limits.as_ref().map(limits), "group0": f.group0,
        "violations": f.violations.iter().map(serde).collect::<Vec<_>>() })
}

/// The snapshot field for field with units; the native validity gate is decidable only from a low byte ≥ 30 (below,
/// the 16-bit counter may have wrapped: `indeterminate`); the EXT tail is the last evaluation (it can lag a setting).
fn snapshot(s: &Snapshot, at_ms: i64, now_ms: i64) -> Value {
    use openbms_proto::soc_snapshot::{Blocker, Candidate, EvaluatedMode, NATIVE_VALIDITY};
    let n = &s.snapshot;
    let ext = n.ext.map(|e| {
        let candidate = match Candidate::of(e.candidate) {
            Candidate::None => json!("none"),
            Candidate::FinalCorrection => json!("final_correction"),
            Candidate::ExtraWait => json!("extra_wait"),
            Candidate::Unknown(c) => json!({ "unknown": c }),
        };
        let blocker = match Blocker::of(e.blocker) {
            Blocker::None => json!("none"),
            Blocker::Inputs => json!("inputs"),
            Blocker::Spread => json!("spread"),
            Blocker::Discharge => json!("discharge"),
            Blocker::Waiting => json!("waiting"),
            Blocker::VoltageDwell => json!("voltage_dwell"),
            Blocker::CurrentDwell => json!("current_dwell"),
            Blocker::NativeGates => json!("native_gates"),
            Blocker::Unknown(c) => json!({ "unknown": c }),
        };
        json!({ "voltage_passes": e.high, "voltage_passes_of": openbms_proto::soc_snapshot::VOLTAGE_PASSES, "low_current_passes": e.low,
            "low_current_passes_of": openbms_proto::soc_snapshot::LOW_CURRENT_PASSES, "extra_wait": e.extra_wait == 1,
            "last_candidate": candidate, "last_blocker": blocker, "last_evaluated_mode": mode_word(EvaluatedMode::of(e.mode)) })
    });
    json!({
        "soc_pct": out::f(Some(f64::from(n.soc_tenths) / 10.0), 1), "soc_rounded_pct": n.soc_rounded,
        "current_a": out::f(Some(f64::from(n.current_ca) / 100.0), 2), "voltage_v": out::f(Some(f64::from(n.pack_cv) / 100.0), 2),
        "cell_max_mv": n.cell_max_mv, "cell_min_mv": n.cell_min_mv, "spread_mv": n.spread_mv(),
        "native_target_v": out::f(Some(f64::from(n.native_target_cv) / 100.0), 2), "native_full": n.native_full(), "recharge_waiting": n.waiting(),
        "limiter_feedback": n.limiter_feedback(), "charge_latch": n.status & 0x80 != 0, "discharging": n.status & 0x01 != 0,
        "status_raw": n.status, "native_flags_raw": n.native_flags, "event6_raw": n.event6_raw, "event1_raw": n.event1, "event2_raw": n.event2,
        "native_validity_low_byte": n.native_validity,
        "native_validity_gate": if n.native_validity >= NATIVE_VALIDITY { "passed" } else { "indeterminate" },
        "native_voltage_passes": n.native_high, "native_voltage_gate": n.native_high > 1800,
        "native_low_current_passes": n.native_low, "native_low_current_gate": n.native_low > 30,
        "ext": ext, "ext_unexpected": n.ext_unexpected,
        "detail": s.detail.as_ref().map(|d| json!({ "setting": d.policy.as_ref().map(policy), "limits": d.limits.as_ref().map(limits), "t_ms": d.at_ms })),
        "statements": statements(s, at_ms, now_ms),
    })
}

/// Why the pack is (not yet) taken as full, as the pack view says it (`fullDetectLive.ts` `whyNotFull`): the setting and
/// cell count only from a detail of at most five minutes; an outdated snapshot (over 30 s) makes no statement about the
/// values now. Keys of the UI's texts (`fdl.why.*`).
fn statements(s: &Snapshot, at_ms: i64, now_ms: i64) -> Vec<&'static str> {
    use crate::derive::full_detect as fd;
    let detail = s.detail.as_ref().filter(|d| now_ms - d.at_ms <= fd::DETAIL_STALE_MS);
    let old = now_ms - at_ms > fd::SNAPSHOT_STALE_MS;
    fd::why_not_full(&s.snapshot, detail.and_then(|d| d.policy.as_ref()), detail.and_then(|d| d.limits.map(|l| u32::from(l.cells))))
        .into_iter()
        .map(|w| w.0)
        .filter(|k| !old || !fd::NOW_KEYS.contains(k))
        .collect()
}

fn mode_word(m: openbms_proto::soc_snapshot::EvaluatedMode) -> Value {
    use openbms_proto::soc_snapshot::EvaluatedMode as M;
    match m {
        M::Oem => json!("oem"),
        M::Monitor => json!("monitor"),
        M::Active => json!("active"),
        M::Suspended => json!("suspended"),
        M::Unknown(c) => json!({ "unknown": c }),
    }
}

/// Whether a snapshot's evaluated mode contradicts a setting's effective mode (an unknown code proves nothing).
pub fn contradicts(s: &openbms_proto::SocSnapshot, p: &openbms_proto::full_detect::Policy) -> bool {
    use openbms_proto::full_detect::Effective as E;
    use openbms_proto::soc_snapshot::EvaluatedMode as M;
    let Some(e) = s.ext else { return false };
    !matches!((M::of(e.mode), p.effective), (M::Unknown(_), _) | (M::Oem, E::Oem) | (M::Monitor, E::Monitor) | (M::Active, E::Active) | (M::Suspended, E::Suspended))
}

/// The routes of the connection's channel; the other channels only counted (it stays within 32 KiB without paging).
fn access(a: &Access) -> Value {
    use openbms_proto::access::State;
    let mine: Vec<Value> = a
        .decisions
        .iter()
        .filter(|d| a.channel.is_some_and(|c| serde(&d.route.channel) == json!(c)))
        .map(|d| json!({ "action": serde(&d.route.action), "wire": d.route.wire, "state": serde(&d.state), "reasons": d.reasons.iter().map(serde).collect::<Vec<_>>() }))
        .collect();
    let (mut ready, mut blocked, mut unknown, mut not_implemented) = (0, 0, 0, 0);
    for d in a.decisions.iter().filter(|d| !a.channel.is_some_and(|c| serde(&d.route.channel) == json!(c))) {
        match d.state {
            State::Ready => ready += 1,
            State::Blocked => blocked += 1,
            State::Unknown => unknown += 1,
            State::NotImplemented => not_implemented += 1,
        }
    }
    json!({ "channel": a.channel, "routes": mine, "other_channels": { "ready": ready, "blocked": blocked, "unknown": unknown, "not_implemented": not_implemented },
        "inputs": { "group0_known": a.group0_known, "group7_known": a.group7_known, "proof": a.proof } })
}

fn coefficients(c: &openbms_proto::remote::Coefficients) -> Value {
    json!({ "cells": c.cells, "voltage": c.voltage, "current_gain_a": c.current_gain[0], "current_gain_b": c.current_gain[1], "zero_a": c.zero[0], "zero_b": c.zero[1] })
}

fn coeffs_of(p: &Result<openbms_proto::CalibrationPage, FailKind>) -> Option<&openbms_proto::remote::Coefficients> {
    match p.as_ref().ok()? {
        openbms_proto::CalibrationPage::Active(a) => Some(&a.coefficients),
        openbms_proto::CalibrationPage::Stored(s) => s.coefficients.as_ref(),
    }
}

/// The fields of a stored copy that differ from the active calibration (current gain B is set by the firmware itself,
/// so it is compared between the two copies only, like `remoteDiag.ts`).
fn differs(stored: &openbms_proto::remote::Coefficients, active: &openbms_proto::remote::Coefficients) -> Vec<String> {
    let mut out: Vec<String> = (0..stored.cells.len().max(active.cells.len())).filter(|i| stored.cells.get(*i) != active.cells.get(*i)).map(|i| format!("cell_{}", i + 1)).collect();
    for (k, a, b) in [("voltage_1", stored.voltage[0] as i64, active.voltage[0] as i64), ("voltage_2", stored.voltage[1] as i64, active.voltage[1] as i64),
        ("current_gain_a", stored.current_gain[0] as i64, active.current_gain[0] as i64), ("zero_a", stored.zero[0] as i64, active.zero[0] as i64), ("zero_b", stored.zero[1] as i64, active.zero[1] as i64)]
    {
        if a != b {
            out.push(k.into());
        }
    }
    out
}

fn calibration(c: &Calibration) -> Value {
    let page = |p: &Result<openbms_proto::CalibrationPage, FailKind>| match p {
        Err(k) => json!({ "status": if *k == FailKind::Unsupported { "unsupported" } else { "read_failed" }, "fail": k.as_str() }),
        Ok(openbms_proto::CalibrationPage::Active(a)) => json!({ "status": "ok", "invalid_bits": a.invalid_bits, "cell_count": a.cell_count, "coefficients": coefficients(&a.coefficients),
            "reference": a.reference, "raw_sample": a.raw_sample, "current_ma": a.current_ma }),
        Ok(openbms_proto::CalibrationPage::Stored(s)) => json!({ "status": "ok", "class": s.class, "crc_ok": s.crc_ok, "declared_len": s.declared_len,
            "coefficients": s.coefficients.as_ref().map(coefficients), "invalid_bits": s.invalid_bits }),
    };
    let active = coeffs_of(&c.pages[0]);
    let diff = |i: usize| match (coeffs_of(&c.pages[i]), active) {
        (Some(s), Some(a)) => json!(differs(s, a)),
        _ => Value::Null,
    };
    let gain_b = match (coeffs_of(&c.pages[1]), coeffs_of(&c.pages[2])) {
        (Some(p), Some(b)) => json!(p.current_gain[1] != b.current_gain[1]),
        _ => Value::Null,
    };
    json!({ "active": page(&c.pages[0]), "primary": page(&c.pages[1]), "backup": page(&c.pages[2]),
        "differs": { "primary": diff(1), "backup": diff(2), "current_gain_b_copies": gain_b } })
}

/// `remoteDiag.ts` `socView`: the boot-selected copy only when the build vouches for the records, it is strictly valid
/// and its full capacity is above 0; stored − live SOC in percentage points from the same reply. A valid other copy is
/// never taken in its place.
pub fn soc_view(s: &SocStore) -> (Option<&openbms_proto::remote::SocRecord>, Option<f64>, Option<f64>) {
    let st = &s.store;
    let i = match st.boot {
        "primary" => Some(0),
        "backup" => Some(1),
        _ => None,
    };
    let record = i.filter(|i| s.records && st.class[*i] == "valid").and_then(|i| st.records[i].as_ref());
    let stored = record.filter(|r| r.full_ah > 0.0).map(|r| r.remaining_ah / r.full_ah * 100.0);
    (record, stored, stored.map(|x| x - st.live_soc))
}

fn soc_store(s: &SocStore, g: &Generation, address: u8, now: Instant) -> Value {
    let st = &s.store;
    let (record, stored, delta) = soc_view(s);
    let rec = |r: &openbms_proto::remote::SocRecord| {
        json!({ "remaining_ah": out::f(Some(r.remaining_ah), 2), "full_ah": out::f(Some(r.full_ah), 2), "cycles": r.cycles, "soc_reference_pct": out::f(Some(r.soc_reference), 1),
            "soc_decrease_pct": out::f(Some(r.soc_decrease), 1),
            "charged_kwh": s.energy.then(|| out::f(Some(r.charged_kwh), 1)), "discharged_kwh": s.energy.then(|| out::f(Some(r.discharged_kwh), 1)) })
    };
    // the stored copy against the poll's telemetry, timed apart, only while that telemetry is fresh
    let vs = g.packs.get(&address).filter(|p| p.telemetry.fresh(now, p.interval)).and_then(|p| {
        let t = p.telemetry.value.as_ref()?;
        let r = record?;
        let at = p.telemetry.received?;
        let t_ms = crate::live::wall_ms() - now.saturating_duration_since(at).as_millis() as i64;
        Some(json!({ "remaining_ah_delta": out::f(Some(r.remaining_ah - t.remaining_capacity_ah), 2), "telemetry_t_ms": t_ms }))
    });
    json!({
        "boot": st.boot, "class": st.class, "compare": st.compare, "crc_ok": st.crc_ok, "records_vouched": s.records, "checkpoint_before_restart": s.checkpoint,
        "boot_record": record.map(rec), "stored_soc_pct": out::f(stored, 1), "live_soc_pct": out::f(Some(st.live_soc), 1), "stored_minus_live_pp": out::f(delta, 1),
        "live_remaining_ah": out::f(Some(st.live_remaining_ah), 2), "live_full_ah": out::f(Some(st.live_full_ah), 2),
        "live_p58_ah": out::f(Some(st.live_p58_ah), 2), "live_p59_ah": out::f(Some(st.live_p59_ah), 2),
        // the full-width counters only with their own capability bit
        "energy": s.energy.then(|| json!({ "charged_kwh": out::f(Some(st.live_charged_kwh), 1), "discharged_kwh": out::f(Some(st.live_discharged_kwh), 1) })),
        "vs_telemetry": vs,
    })
}

/// The BMS clock and its drift against the host's clock at the read: only for a valid clock whose local time maps to
/// exactly one instant in the host zone (a DST fold is `ambiguous`, a DST gap `nonexistent`).
pub fn clock<Tz: chrono::TimeZone>(c: &Clock, at_ms: i64, tz: &Tz) -> Value {
    let t = c.time;
    let mut v = json!({ "year": t.year, "month": t.month, "day": t.day, "hour": t.hour, "minute": t.minute, "second": t.second, "valid": t.is_valid(),
        "drift_s": null, "drift": null });
    if !t.is_valid() {
        v["drift"] = json!("invalid_clock");
        return v;
    }
    let Some(local) = chrono::NaiveDate::from_ymd_opt(t.year.into(), t.month.into(), t.day.into()).and_then(|d| d.and_hms_opt(t.hour.into(), t.minute.into(), t.second.into())) else {
        v["drift"] = json!("invalid_clock");
        return v;
    };
    match tz.from_local_datetime(&local) {
        chrono::LocalResult::Single(i) => {
            v["drift_s"] = json!((i.timestamp_millis() - at_ms).div_euclid(1000));
            v["drift"] = json!("known");
        }
        chrono::LocalResult::Ambiguous(..) => v["drift"] = json!("ambiguous"),
        chrono::LocalResult::None => v["drift"] = json!("nonexistent"),
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_section_has_a_unique_name() {
        let n = Section::names();
        let set: std::collections::BTreeSet<_> = n.iter().collect();
        assert_eq!(set.len(), Section::ALL.len());
        for s in Section::ALL {
            assert_eq!(Section::parse(s.as_str()), Some(s));
        }
        assert_eq!(Section::parse("Access"), None);
    }

    fn coeffs(cell: u16, gain_b: u16) -> openbms_proto::remote::Coefficients {
        openbms_proto::remote::Coefficients { cells: vec![cell; 16], voltage: [100, 101], current_gain: [200, gain_b], zero: [5, 6] }
    }

    fn stored(page: openbms_proto::CalPage, c: openbms_proto::remote::Coefficients) -> openbms_proto::CalibrationPage {
        openbms_proto::CalibrationPage::Stored(openbms_proto::remote::StoredCalibration { page, class: "valid", crc_ok: true, declared_len: 53, raw: String::new(), coefficients: Some(c), invalid_bits: Some(0) })
    }

    /// Both stored copies are compared with the active page (gain B between the copies only); a failing page gives its
    /// own failure and null for its list; no raw bytes.
    #[test]
    fn calibration_pages_each_with_their_own_outcome() {
        use openbms_proto::CalPage;
        let active = openbms_proto::CalibrationPage::Active(openbms_proto::remote::ActiveCalibration {
            invalid_bits: 0, cell_count: 16, coefficients: coeffs(1000, 300), reference: [1, 2], raw_sample: [3, 4], current_ma: [5, 6],
        });
        let mut other = coeffs(1000, 301);
        other.cells[2] = 999;
        other.zero[1] = 7;
        let c = Calibration { pages: [Ok(active.clone()), Ok(stored(CalPage::Primary, coeffs(1000, 300))), Ok(stored(CalPage::Backup, other))] };
        let v = calibration(&c);
        assert_eq!(v["differs"], json!({ "primary": [], "backup": ["cell_3", "zero_b"], "current_gain_b_copies": true }));
        let failing = Calibration { pages: [Ok(active), Err(FailKind::Silent), Ok(stored(CalPage::Backup, coeffs(1000, 300)))] };
        let v = calibration(&failing);
        assert_eq!((v["primary"]["status"].as_str(), v["primary"]["fail"].as_str()), (Some("read_failed"), Some("silent")));
        assert_eq!(v["differs"], json!({ "primary": null, "backup": [], "current_gain_b_copies": null }));
        assert!(!v.to_string().contains("\"raw\""), "{v}");
    }

    /// A zone with one hour forward (01:00 → 02:00 on day 1) and one hour back (02:00 → 01:00 on day 2), UTC+1 / UTC+2.
    #[derive(Clone, Copy)]
    struct Dst;

    impl chrono::TimeZone for Dst {
        type Offset = chrono::FixedOffset;
        fn from_offset(_: &chrono::FixedOffset) -> Self {
            Dst
        }
        fn offset_from_local_date(&self, _: &chrono::NaiveDate) -> chrono::LocalResult<chrono::FixedOffset> {
            chrono::LocalResult::Single(chrono::FixedOffset::east_opt(3600).unwrap())
        }
        fn offset_from_local_datetime(&self, l: &chrono::NaiveDateTime) -> chrono::LocalResult<chrono::FixedOffset> {
            use chrono::{Datelike, Timelike};
            let (one, two) = (chrono::FixedOffset::east_opt(3600).unwrap(), chrono::FixedOffset::east_opt(7200).unwrap());
            match (l.day(), l.hour()) {
                (1, 1) => chrono::LocalResult::None,
                (1, 2..) | (2, 0) => chrono::LocalResult::Single(two),
                (2, 1) => chrono::LocalResult::Ambiguous(two, one),
                (1, 0) => chrono::LocalResult::Single(one),
                _ => chrono::LocalResult::Single(one),
            }
        }
        fn offset_from_utc_date(&self, _: &chrono::NaiveDate) -> chrono::FixedOffset {
            chrono::FixedOffset::east_opt(3600).unwrap()
        }
        fn offset_from_utc_datetime(&self, _: &chrono::NaiveDateTime) -> chrono::FixedOffset {
            chrono::FixedOffset::east_opt(3600).unwrap()
        }
    }

    #[test]
    fn the_clock_drift_only_for_one_instant() {
        let at = |h: u8, d: u8| Clock { time: openbms_proto::BmsTime { year: 2030, month: 3, day: d, hour: h, minute: 30, second: 0 } };
        // 2030-03-03 05:30 at UTC+1 is 04:30 UTC
        let utc = chrono::NaiveDate::from_ymd_opt(2030, 3, 3).unwrap().and_hms_opt(4, 30, 0).unwrap().and_utc().timestamp_millis();
        let v = clock(&at(5, 3), utc - 10_000, &Dst);
        assert_eq!((v["drift_s"].as_i64(), v["drift"].as_str()), (Some(10), Some("known")));
        assert_eq!((clock(&at(1, 1), utc, &Dst)["drift"].as_str(), clock(&at(1, 1), utc, &Dst)["drift_s"].is_null()), (Some("nonexistent"), true));
        assert_eq!(clock(&at(1, 2), utc, &Dst)["drift"], "ambiguous");
        let unset = Clock { time: openbms_proto::BmsTime { year: 2000, month: 1, day: 1, hour: 0, minute: 0, second: 0 } };
        let v = clock(&unset, utc, &Dst);
        assert_eq!((v["valid"].as_bool(), v["drift"].as_str(), v["drift_s"].is_null()), (Some(false), Some("invalid_clock"), true));
    }

    fn store(boot: &'static str, classes: [&'static str; 2], energy: bool, records: bool) -> SocStore {
        let rec = |r: f64| openbms_proto::remote::SocRecord { remaining_ah: r, full_ah: 200.0, charged_kwh: 9.0, discharged_kwh: 8.0, cycles: 3, soc_reference: 1.0, soc_decrease: 2.0 };
        SocStore {
            store: openbms_proto::SocStore {
                class: classes, compare: "different", crc_ok: [true, true], boot, live_p58_ah: 200.0, live_p59_ah: 90.0, live_charged_kwh: 7000.5, live_discharged_kwh: 6900.0,
                live_remaining_ah: 90.0, live_full_ah: 200.0, live_soc: 45.0, raw: [String::new(), String::new()], records: [Some(rec(100.0)), Some(rec(60.0))],
            },
            records, energy, checkpoint: false,
        }
    }

    /// The boot's copy only when vouched and valid, the delta from the same reply's live SOC; the other copy never; the
    /// full-width counters only with their own bit; against telemetry only while it is fresh.
    #[test]
    fn the_stored_soc_follows_the_boot_choice() {
        let mut g = Generation::default();
        let now = Instant::now();
        let v = soc_store(&store("backup", ["valid", "valid"], false, true), &g, 1, now);
        assert_eq!((v["stored_soc_pct"].as_f64(), v["stored_minus_live_pp"].as_f64()), (Some(30.0), Some(-15.0)));
        assert_eq!((v["energy"].is_null(), v["boot_record"]["charged_kwh"].is_null(), v["vs_telemetry"].is_null()), (true, true, true));
        let v = soc_store(&store("primary", ["invalid", "valid"], true, true), &g, 1, now);
        assert_eq!((v["stored_soc_pct"].is_null(), v["boot_record"].is_null()), (true, true), "the valid backup is not taken in its place");
        assert_eq!(v["energy"]["charged_kwh"], 7000.5);
        let v = soc_store(&store("primary", ["valid", "valid"], true, false), &g, 1, now);
        assert!(v["stored_soc_pct"].is_null(), "records not vouched");
        let mut p = crate::live::PackState::default();
        p.telemetry.attempt(now, Some(crate::live::tests::telemetry(1.0)));
        g.packs.insert(1, p);
        let v = soc_store(&store("primary", ["valid", "valid"], false, true), &g, 1, now);
        assert_eq!(v["vs_telemetry"]["remaining_ah_delta"], 0.0);
        assert!(v["vs_telemetry"]["telemetry_t_ms"].is_i64());
    }

    /// The snapshot says why the pack is (not yet) full (`whyNotFull`): with the setting and cell count of a fresh
    /// detail; an outdated snapshot makes no statement about the values now, an old detail is not used.
    #[test]
    fn the_snapshot_names_why_the_pack_is_not_full() {
        use openbms_proto::full_detect::{Effective, Limits, Mode, Policy, Setting};
        let snap = openbms_proto::SocSnapshot {
            status: 0x80, native_flags: 0, event6_raw: 0, event1: 0, event2: 0, soc_tenths: 985, current_ca: 350, pack_cv: 5600, cell_max_mv: 3500, cell_min_mv: 3480,
            native_target_cv: 5680, soc_rounded: 99, native_validity: 40, native_low: 0, native_high: 0,
            ext: Some(openbms_proto::soc_snapshot::ExtState { high: 100, low: 3, extra_wait: 0, candidate: 0, blocker: 5, mode: 2 }), ext_unexpected: false,
        };
        let policy = Policy { setting: Setting { mode: Mode::Active, threshold_mv: 3550, spread_mv: 30 }, effective: Effective::Active };
        let limits = Limits { cells: 16, p80: 99, p2_mv: 3600, p3_mv: 3400, p4_mv: 3650, p14_cv: 5840 };
        let now = crate::live::wall_ms();
        let with = |at: i64, detail_at: Option<i64>| {
            let s = Snapshot { snapshot: snap, detail: detail_at.map(|d| Detail { policy: Some(policy), limits: Some(limits), at_ms: d }) };
            snapshot(&s, at, now)["statements"].clone()
        };
        assert_eq!(with(now - 1_000, Some(now - 2_000)), json!(["fdl.why.voltageHold", "fdl.why.voltageLow"]), "below 16 × 3.55 V");
        assert_eq!(with(now - 40_000, Some(now - 41_000)), json!(["fdl.why.voltageHold"]), "an outdated snapshot says nothing about now");
        assert_eq!(with(now - 1_000, Some(now - 400_000)), json!(["fdl.why.voltageHold"]), "an old detail is not used");
        assert_eq!(with(now - 1_000, None), json!(["fdl.why.voltageHold"]));
    }

    /// Only the connection's channel is listed; the reasons keep the serde names the app emits.
    #[test]
    fn access_lists_the_channels_routes_and_counts_the_others() {
        use openbms_proto::access::{self, Channel, Patch};
        let facts = access::Facts { patch: Patch::Version([1, 6]), flags: Some(0xFE), caps: Some(0x7F), group0: None, group7: None, address: 0, installation: false, marker: None, base: None, slaves: None };
        let a = Access { channel: Some("uart1"), decisions: access::view(&facts), group0_known: false, group7_known: false, proof: "live", facts };
        let v = access(&a);
        let routes = v["routes"].as_array().unwrap();
        assert_eq!(routes.len(), access::view(&facts).iter().filter(|d| d.route.channel == Channel::Uart1).count());
        let others = &v["other_channels"];
        let counted: u64 = ["ready", "blocked", "unknown", "not_implemented"].iter().map(|k| others[*k].as_u64().unwrap()).sum();
        assert_eq!(counted as usize + routes.len(), access::view(&facts).len());
        let text = v.to_string();
        for id in ["view-only", "bit"] {
            assert!(text.contains(&format!("\"id\":\"{id}\"")), "{id}");
        }
        assert!(crate::mcp::out::cost(&v).0 < 32 * 1024);
    }
}
