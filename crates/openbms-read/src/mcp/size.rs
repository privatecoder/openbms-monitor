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
        g.meta.insert(a, m);
    }
    g.system.attempt(now, Some(worst_system()));
    // the recorder of this link and installation with a full target
    g.recording = Some(crate::live::Recording {
        enabled: true, active: false, held: true, held_reason: Some("foreign"), link: Some(1), site: g.installation.clone(), packs: Some((0..16).collect()), system: true,
        interval_s: 300, first_row: Some(i64::MAX / 4), last_row: Some(i64::MAX / 4), saved_packs: (0..16).collect(), saved_system: true,
    });
    g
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
    let (bytes, _) = assert_fits("live_state", &v);
    assert!(bytes <= crate::live::MAX_RESPONSE);
}
