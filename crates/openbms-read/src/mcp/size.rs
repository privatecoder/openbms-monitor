//! The size and number harness (test only): worst-case inputs per tool, measured by the real accounting of `out.rs` on
//! the whole result, against the caps a client gets (80 KiB and 20 000 numbers per result, 256 KiB per live transport
//! response). Every task that adds fields extends the worst case here.

use crate::catalog::ExtSeen;
use crate::live::{Bank, BoardRev, Firmware, Generation, Obs, ObsSource, PackMeta, PackState, Ticket};
use crate::mcp::out;
use openbms_proto::status::LimitState;
use openbms_proto::{Status, SystemValues, Telemetry};
use serde_json::Value;
use std::time::Instant;

/// A 16-cell pack with 8 temperatures and every reserved field.
pub fn worst_telemetry(address: u8) -> Telemetry {
    Telemetry {
        address,
        cell_voltages: (0..16).map(|i| 3.123 + i as f64 * 0.001).collect(),
        cell_temperatures: (0..8).map(|i| -12.3 + i as f64).collect(),
        ambient_temperature: -10.1,
        power_temperature: 45.6,
        current: -123.45,
        pack_voltage: 53.123,
        remaining_capacity_ah: 123.45,
        full_capacity_ah: 280.12,
        soc: 45.6,
        rated_capacity_ah: 280.0,
        cycles: 65_535,
        soh: 99.9,
        port_voltage: 53.111,
        current_offset_ma: Some(-32_768),
        idle_current_ma: Some(-32_768),
        energy_charged_kwh: Some(650.0),
        energy_discharged_kwh: Some(6_499.9),
    }
}

/// Every alarm bit set, every limit not normal, every switch on, every cell balancing.
pub fn worst_status(address: u8) -> Status {
    let events = [0xFF; 8];
    Status {
        address,
        cell_limits: (0..16).map(|i| if i % 2 == 0 { LimitState::AboveLimit } else { LimitState::Other(0x80 + i as u8) }).collect(),
        cell_temperature_limits: (0..8).map(|i| if i % 2 == 0 { LimitState::BelowLimit } else { LimitState::Other(0xF0 + i as u8) }).collect(),
        ambient_temperature_limit: LimitState::Other(0xFE),
        power_temperature_limit: LimitState::AboveLimit,
        current_limit: LimitState::Other(0x10),
        pack_voltage_limit: LimitState::BelowLimit,
        events,
        switch_state: 0x0F,
        balancing: 0xFFFF,
        system_status: 0x33,
        alarms: openbms_proto::status::active_alarms(&events),
    }
}

pub fn worst_system() -> SystemValues {
    SystemValues {
        state: 0x33,
        charge_allowed: true,
        discharge_allowed: true,
        alarm_word_current_voltage: 0xFFFF,
        alarm_word_temperature_misc: 0xFFFF,
        pack_communication_fault: true,
        voltage: 53.12,
        current: -321.45,
        soc: 100,
        highest_cell_temperature: 45.6,
        highest_cell_temperature_pack: Some(15),
        lowest_cell_temperature: -12.3,
        lowest_cell_temperature_pack: Some(14),
        highest_cell_voltage: 3.456,
        highest_cell_voltage_pack: Some(13),
        lowest_cell_voltage: 3.012,
        lowest_cell_voltage_pack: Some(12),
        charge_voltage_limit: 56.8,
        charge_current_limit: 1600.0,
        discharge_current_limit: 1600.0,
        discharge_voltage_limit: 44.8,
        total_capacity_ah: 65_535,
    }
}

/// 16 answering packs with fresh telemetry and status, and fresh system values.
pub fn worst_generation(now: Instant) -> Generation {
    let mut g = Generation {
        token: u64::MAX / 2,
        link: 1,
        installation: Some("inst-worst-case-0000000000000000".into()),
        label: Some(999),
        labelled: true,
        source_kind: Some("rs485"),
        bank: Bank::Confirmed,
        roster: (0..16).collect(),
        ..Default::default()
    };
    for a in 0..16u8 {
        let mut p = PackState::default();
        p.telemetry.attempt(now, Some(worst_telemetry(a)));
        p.status.attempt(now, Some(worst_status(a)));
        p.interval = Some(std::time::Duration::from_millis(1234));
        g.packs.insert(a, p);
        // every firmware observation, each of an unlisted build (the longest view, with its own reference)
        let t = Ticket { link: 1, poll: None, address: a, board_rev: 7, seq: 1 };
        let mut id = [0x45, 0x58, 0x54, 0x05, 0x10, 0x06, 0x0D, 0x01, 0x06, 0x63, 0, 0, 0, 0, 0, 0, 0, 0, 0xFE, 0x00, 0x7F];
        id[10] = a;
        let info = openbms_proto::ExtInfo::parse(&id).unwrap();
        let mut m = PackMeta { board: BoardRev { rev: 7, bound: Some(7), changed: false, token: None }, ..Default::default() };
        m.firmware = Firmware {
            oem: Some(Obs::new((255, 99), t, ObsSource::MasterProfile, now, i64::MAX / 4)),
            can: Some(Obs::new(Some(1), t, ObsSource::MasterProfile, now, i64::MAX / 4)),
            ext: Some(Obs::new(ExtSeen::Proven(info), t, ObsSource::MasterProfile, now, i64::MAX / 4)),
        };
        m.diag = worst_diags(now, a, info);
        m.groups = Some(Obs::new(crate::live::Groups { group0: 0xFF, group7: Some(0xFF), build: Some(info), stale: true }, t, ObsSource::ReadBack, now, i64::MAX / 4));
        m.hard_stop_seen = Some(Obs::new((), t, ObsSource::Poll, now, i64::MAX / 4));
        g.meta.insert(a, m);
    }
    let t0 = Ticket { link: 1, poll: None, address: 0, board_rev: 7, seq: 2 };
    g.master.profile = Some(Obs::new(
        crate::live::MasterProfile { kind: "unknown_patch", info: g.meta[&0].firmware.ext.as_ref().and_then(|o| o.value.as_ref().ok()).and_then(|s| s.info().copied()), gates: Some(crate::live::Gates { write: Some(true), start: Some(false), power: Some(true) }), gates_stale: true },
        t0, ObsSource::MasterProfile, now, i64::MAX / 4,
    ));
    g.master.marker = Some(Obs::new(crate::live::MarkerFacts { marker: Some("foreign"), slaves: Some(255), polling: Some("unverified") }, t0, ObsSource::MarkerSet, now, i64::MAX / 4));
    g.system.attempt(now, Some(worst_system()));
    // the recorder of this link and installation with a full target
    g.pending = Some(("inst-worst-case-0000000000000000".into(), (0..16).map(|address| crate::live::PendingLive { address, release: "EMU1101-EXT Full 1.6.8", since: 1_700_000_000_000 }).collect()));
    g.feed = Some(crate::live::FeedLive { state: "waiting", since: Some(now), bus: Some("unknown"), skew_ms: Some(i64::MIN / 2), version_supported: Some(true), boot_changed: true,
        packs: (0..16).map(|address| crate::live::FeedPack { address, device_known: true, identity_known: true, serials_known: true, ccl_known: true, params_source_t_ms: Some(i64::MAX / 2) }).collect() });
    g.timing = Some(crate::live::LinkTiming { adaptive: true, classes: ["ascii", "modbus", "binary"].map(|class| crate::live::TimingClass { class, samples: usize::MAX, p90_ms: Some(u64::MAX), max_ms: Some(u64::MAX), budget_ms: u64::MAX }).to_vec() });
    g.boards = (0..16).map(|a| (a, crate::live::BoardLive { verdict: "unconfirmed", why: Some("foreign"), serial_state: "real", canonical: Some(true) })).collect();
    // one group per pack (the most group totals) and eight pairs
    g.layout = Some(crate::live::Layout { installation: "inst-worst-case-0000000000000000".into(), groups: (0..16).map(|a| vec![a]).collect(), pairs: (0..8).map(|k| (2 * k, 2 * k + 1)).collect() });
    // every pair with paired answers and every note of its check
    g.pairs.clock = Some((1_000_000, now));
    for a in 0..16u8 {
        g.pairs.samples.insert(a, (0..crate::derive::pairs::MAX_SAMPLES as i64).map(|k| crate::derive::pairs::Sample { t: 1_000_000 - k * 400, i: -123.456_789, u: 53.123_456 }).collect());
    }
    g.pairs.last = (0..8)
        .map(|k| crate::derive::pairs::Check { plus: 2 * k, minus: 2 * k + 1, total: -246.913_578, share: 0.123_456_789, judged: true, low_total: true, weak: Some(2 * k + 1), opposite: true,
            equalizing: Some((2 * k + 1, [12.345_678, 98.765_432])), gap: Some(-0.123_456_789), gap_high: true })
        .collect();
    g.recording = Some(crate::live::Recording {
        enabled: true, active: false, held: true, held_reason: Some("foreign"), link: Some(1), site: g.installation.clone(), packs: Some((0..16).collect()), system: true,
        interval_s: 300, first_row: Some(i64::MAX / 4), last_row: Some(i64::MAX / 4), saved_packs: (0..16).collect(), saved_system: true,
    });
    g
}

/// Every section at its largest: every violation, the snapshot with an unknown tail and its detail, the CCL step, the
/// access routes with nothing known, every calibration page with its coefficients, the stored SOC with energy, the
/// clock. Each read under the address's own unlisted build.
pub fn worst_diags(now: Instant, address: u8, info: openbms_proto::ExtInfo) -> std::collections::BTreeMap<crate::diag::Section, crate::diag::DiagObs> {
    use crate::diag::*;
    use openbms_proto::full_detect::{Effective, Limits, Mode, Policy, Setting, Violation};
    let t = Ticket { link: 1, poll: None, address, board_rev: 7, seq: 3 };
    let policy = Policy { setting: Setting { mode: Mode::Active, threshold_mv: 3590, spread_mv: 100 }, effective: Effective::Suspended };
    let limits = Limits { cells: 16, p80: 99, p2_mv: 65_535, p3_mv: 65_535, p4_mv: 65_535, p14_cv: 65_535 };
    let violations = vec![
        Violation::Cells { n: 255 }, Violation::P80 { v: 255 }, Violation::NotBelowP4 { mv: 65_535, p4: 65_535 }, Violation::NotAboveP3 { mv: 65_535, p3: 65_535 },
        Violation::NotAboveP2 { mv: 65_535, p2: 65_535 }, Violation::NotBelowP14 { pack_cv: u32::MAX, p14: 65_535 }, Violation::NotBelowCvl { pack_cv: u32::MAX, cvl_dv: 65_535 },
    ];
    let snap = openbms_proto::SocSnapshot {
        status: 0xFF, native_flags: 0xFF, event6_raw: 0xFF, event1: 0xFF, event2: 0xFF, soc_tenths: 65_535, current_ca: i16::MIN, pack_cv: 65_535, cell_max_mv: 65_535, cell_min_mv: 0,
        native_target_cv: 65_535, soc_rounded: 255, native_validity: 255, native_low: 65_535, native_high: 65_535,
        ext: Some(openbms_proto::soc_snapshot::ExtState { high: 65_535, low: 65_535, extra_wait: 255, candidate: 255, blocker: 255, mode: 255 }), ext_unexpected: true,
    };
    let facts = openbms_proto::access::Facts { patch: openbms_proto::access::Patch::Unknown, flags: None, caps: None, group0: None, group7: None, address, installation: false, marker: None, base: None, slaves: None };
    let coeffs = openbms_proto::remote::Coefficients { cells: vec![65_535; 16], voltage: [65_535; 2], current_gain: [65_535, 1], zero: [i32::MIN; 2] };
    let stored = |page| Ok(openbms_proto::CalibrationPage::Stored(openbms_proto::remote::StoredCalibration { page, class: "valid", crc_ok: true, declared_len: 255, raw: String::new(), coefficients: Some(openbms_proto::remote::Coefficients { current_gain: [1, 2], ..coeffs.clone() }), invalid_bits: Some(255) }));
    let active = Ok(openbms_proto::CalibrationPage::Active(openbms_proto::remote::ActiveCalibration { invalid_bits: 255, cell_count: 255, coefficients: coeffs.clone(), reference: [65_535; 2], raw_sample: [i32::MIN; 2], current_ma: [i32::MIN; 2] }));
    let rec = openbms_proto::remote::SocRecord { remaining_ah: 65_535.12, full_ah: 65_535.12, charged_kwh: 4_294_967.29, discharged_kwh: 4_294_967.29, cycles: 65_535, soc_reference: 100.0, soc_decrease: 100.0 };
    let store = openbms_proto::SocStore {
        class: ["valid", "valid"], compare: "not-comparable", crc_ok: [true, true], boot: "primary", live_p58_ah: 65_535.12, live_p59_ah: 65_535.12, live_charged_kwh: 4_294_967.29,
        live_discharged_kwh: 4_294_967.29, live_remaining_ah: 65_535.12, live_full_ah: 65_535.12, live_soc: 100.0, raw: [String::new(), String::new()], records: [Some(rec.clone()), Some(rec)],
    };
    let detail = Detail { policy: Some(policy), limits: Some(limits), at_ms: i64::MAX / 4 };
    let all = [
        (Section::FullDetection, Diag::FullDetection(FullDetection { channel: "uart1", policy, limits: Some(limits), group0: Some(255), violations })),
        (Section::SocSnapshot, Diag::SocSnapshot(Snapshot { snapshot: snap, detail: Some(detail) })),
        (Section::CclStep, Diag::CclStep(openbms_proto::CclStep { down: 255, up: 255, min: 255, max: 255 })),
        (Section::Access, Diag::Access(Access { channel: Some("uart1"), decisions: openbms_proto::access::view(&facts), group0_known: false, group7_known: false, proof: "stored", facts })),
        (Section::Memory, Diag::Memory(openbms_proto::MemoryDiagnosis { params: ["unknown", "unknown"], params_compare: "not-comparable", soc: ["unknown", "unknown"], soc_compare: "not-comparable", lock: [None, None], cache: 255 })),
        (Section::Calibration, Diag::Calibration(Calibration { pages: [active, stored(openbms_proto::CalPage::Primary), stored(openbms_proto::CalPage::Backup)] })),
        (Section::SocStore, Diag::SocStore(SocStore { store, records: true, energy: true, checkpoint: true })),
        (Section::Clock, Diag::Clock(Clock { time: openbms_proto::BmsTime { year: 2099, month: 12, day: 31, hour: 23, minute: 59, second: 59 } })),
        (Section::Parameters, Diag::Parameters(crate::params_view::View::of(&openbms_proto::Parameters::parse(&crate::fixture::param_block(address, [0xFF; 8])).unwrap()))),
    ];
    all.into_iter()
        .map(|(s, d)| (s, DiagObs { obs: Obs::new(d, t, ObsSource::ReadBack, now, i64::MAX / 4), build: Some(info), reason: None, stale: vec![stale::INPUTS_CHANGED], since: None }))
        .collect()
}

/// The caps a result must hold: bytes and numbers through `out::cost`, as `run::publish` measures them.
pub fn assert_fits(name: &str, v: &Value) -> (usize, usize) {
    let (bytes, numbers) = out::cost(v);
    assert!(bytes <= out::MAX_BYTES, "{name}: {bytes} bytes > {}", out::MAX_BYTES);
    assert!(numbers <= out::MAX_NUMBERS, "{name}: {numbers} numbers > {}", out::MAX_NUMBERS);
    (bytes, numbers)
}

#[test]
fn the_worst_live_snapshot_fits_the_result_and_the_transport() {
    let now = Instant::now();
    let g = worst_generation(now);
    let policy = crate::policy::Policy { enabled: true, ..Default::default() };
    let v = crate::live::snapshot(&g, &policy, now);
    assert_eq!((v["packs"].as_array().unwrap().len(), v["firmware"].as_array().unwrap().len()), (16, 16));
    assert!(v["recording"].is_object());
    assert_eq!(v["pending_bootloader"].as_array().map(Vec::len), Some(16));
    assert_eq!(v["feed"]["packs"].as_array().map(Vec::len), Some(16));
    assert!(v["master"].is_object() && v["firmware"][0]["diagnostics"]["access"] == "stale");
    assert_eq!((v["pairs"].as_array().map(Vec::len), v["bank_summary"]["groups"].as_array().map(Vec::len)), (Some(8), Some(16)));
    let (bytes, _) = assert_fits("live_state", &v);
    assert!(bytes <= crate::live::MAX_RESPONSE);
}

/// Every section at its worst fits the result, the transport and its own cap (16 KiB; the access routes 32 KiB).
#[test]
fn every_worst_section_fits_its_cap() {
    let now = Instant::now();
    let g = worst_generation(now);
    let policy = crate::policy::Policy { enabled: true, ..Default::default() };
    for s in crate::diag::Section::ALL {
        let v = crate::live::section(&g, &policy, now, 0, s);
        let (bytes, _) = assert_fits(s.as_str(), &v);
        let cap = if matches!(s, crate::diag::Section::Access | crate::diag::Section::Parameters) { 32 * 1024 } else { 16 * 1024 };
        assert!(bytes <= cap, "{}: {bytes} bytes > {cap}", s.as_str());
        assert!(v.to_string().len() <= crate::live::MAX_RESPONSE);
        assert_eq!(v["status"], "stale", "{}", s.as_str());
    }
}
