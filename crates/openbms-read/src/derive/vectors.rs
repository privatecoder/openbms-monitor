//! The shared vectors of the mirrored rules. A change of a rule fails `the_mcp_vectors_are_current` until the file is
//! written again: `UPDATE_MCP_VECTORS=1 cargo test -p openbms-read the_mcp_vectors_are_current`.

use serde_json::{json, Value};

/// `calibration.ts` `protocolOf`: the six wire strings, other cases and padding, and what the UI rejects (7 MUST, 8…20,
/// embellished or unknown text).
fn can_protocols() -> Value {
    let mut inputs: Vec<String> = crate::catalog::CAN_PROTOCOLS.iter().flat_map(|p| [p.2.to_string(), p.2.to_lowercase(), p.2.to_uppercase(), format!("  {}\t\n", p.2)]).collect();
    inputs.extend(["CAN:MUST", "CAN:Victron v2", "CAN:Victron_", "xCAN:Victron", "CAN: Victron", "CAN:Victron\u{0}", "", "   ", "Victron"].map(String::from));
    inputs.extend((7..=20).map(|n| format!("CAN:{n}")));
    let cases: Vec<Value> = inputs
        .iter()
        .map(|t| {
            let out = crate::catalog::can_protocol(t).map(|(code, label)| json!({ "code": code, "label": label }));
            json!({ "text": t, "protocol": out })
        })
        .collect();
    json!(cases)
}

/// `access.ts` `hardStopChoice` over every Group0 with the flag bytes of the builds (default on, off, and others).
fn hard_stop_choices() -> Value {
    let flags = [0x00u8, 0x01, 0x80, 0x81, 0xFE, 0xFF, 0x3A];
    let cases: Vec<Value> = flags
        .iter()
        .flat_map(|f| (0u16..=255).map(move |g| (g as u8, *f)))
        .map(|(g, f)| {
            let c = openbms_proto::access::hard_stop_choice(g, f);
            json!([g, f, c.enabled, c.inherited])
        })
        .collect();
    json!(cases)
}

/// `remoteDiag.ts` `socView`: the boot choice, both classes, the capability bit and a full capacity of 0 or not; the
/// input as the UI receives it (`SocStoreRead`), the output as stored SOC and delta in percentage points.
fn soc_views() -> Value {
    use openbms_proto::remote::SocRecord;
    let rec = |remaining: f64, full: f64| SocRecord { remaining_ah: remaining, full_ah: full, charged_kwh: 1.0, discharged_kwh: 2.0, cycles: 3, soc_reference: 4.0, soc_decrease: 5.0 };
    let mut cases = vec![];
    for boot in ["primary", "backup", "fallback", "unknown"] {
        for c0 in ["valid", "invalid", "erased", "unknown"] {
            for c1 in ["valid", "invalid"] {
                for records in [true, false] {
                    for full in [0.0, 280.0] {
                        let store = openbms_proto::SocStore {
                            class: [c0, c1], compare: "unknown", crc_ok: [true, true], boot, live_p58_ah: 280.0, live_p59_ah: 140.0, live_charged_kwh: 0.0,
                            live_discharged_kwh: 0.0, live_remaining_ah: 140.0, live_full_ah: 280.0, live_soc: 47.5, raw: [String::new(), String::new()],
                            records: [(c0 == "valid").then(|| rec(126.0, full)), (c1 == "valid").then(|| rec(70.0, full))],
                        };
                        let s = crate::diag::SocStore { store, records, energy: false, checkpoint: false };
                        let (record, stored, delta) = crate::diag::soc_view(&s);
                        let records_json: Vec<Value> = s.store.records.iter().map(|r| r.as_ref().map_or(Value::Null, |r| json!({ "remaining_ah": r.remaining_ah, "full_ah": r.full_ah }))).collect();
                        cases.push(json!({
                            "read": { "store": { "boot": boot, "class": [c0, c1], "records": records_json, "live_soc": s.store.live_soc }, "records": records },
                            "record": record.is_some(), "stored": stored, "delta": delta,
                        }));
                    }
                }
            }
        }
    }
    json!(cases)
}

/// `diag/store.ts` `parseDiag` as far as the reader keeps it: per pack the inner and both outer offsets (V, an older
/// plain number is the busbar's), and how many snapshots stay (those with a reference point and references).
fn diag_parses() -> Value {
    let inputs = [
        json!(null),
        json!("text"),
        json!({}),
        json!({ "offsets": { "0": { "inner": 0.01, "outer": 0.02 }, "3": { "inner": -0.02, "outer": { "bus": 0.03, "switch": 0.04 }, "at": 5 }, "4": { "inner": 0.0 } } }),
        json!({ "offsets": { "1": { "inner": 0.01, "outer": { "switch": 0.05 } } }, "snapshots": [
            { "at": 1, "point": "bus", "refs": { "bus": 53.0, "perPair": {} }, "rows": { "1": { "current": 5, "inner": 2.0 } } },
            { "at": 2, "refs": {}, "rows": {} }, { "at": 3, "point": "switch", "rows": {} }, { "at": 4, "point": "", "refs": {} },
            { "at": 5, "point": "switch", "refs": { "perPair": { "1": 52.9 } }, "rows": {} } ] }),
        json!({ "snapshots": "none" }),
    ];
    let cases: Vec<Value> = inputs
        .iter()
        .map(|v| {
            let d = crate::stored::diagnosis(v);
            let offsets: serde_json::Map<String, Value> = d.offsets.iter().map(|o| (o.pack.to_string(), json!([o.inner_v, o.bus_v, o.switch_v]))).collect();
            json!({ "input": v, "offsets": offsets, "snapshots": d.snapshots.len() })
        })
        .collect();
    json!(cases)
}

/// `devices.ts` `parseDevices` and `assignedNow`: how many devices there are (an unsupported kind before a valid one is
/// none) and which one each pack has now (its number in the list, or null).
fn device_parses() -> Value {
    let inputs = [
        json!(null),
        json!({ "defs": [{ "id": "o", "kind": "other", "revs": [{ "from": 1 }] }, { "id": "b", "kind": "active-balancer", "revs": [{ "from": 1 }] }],
            "assign": { "1": [{ "from": 1, "device": "o" }], "2": [{ "from": 1, "device": "b" }] } }),
        json!({ "defs": [{ "id": "a", "kind": "active-balancer", "revs": [], "to": 50 }, { "kind": "active-balancer" }, { "id": "c", "kind": "active-balancer", "revs": [{ "from": 1 }] }],
            "assign": { "3": [{ "from": 1, "device": "a" }], "4": [{ "from": 1, "device": "c" }, { "from": 9, "device": null }], "5": [{ "from": 2, "device": "c" }, { "from": 2, "device": "a" }] } }),
    ];
    let cases: Vec<Value> = inputs
        .iter()
        .map(|v| {
            let h = crate::stored::devices(v);
            let now: Vec<Value> = (0..16u8).map(|p| json!(h.now(p))).collect();
            json!({ "input": v, "devices": h.devices.len(), "now": now })
        })
        .collect();
    json!(cases)
}

/// A telemetry for the bank and pair vectors.
fn tm(address: u8, v: f64, i: f64, idle: Option<i16>, full: f64, remain: f64, cells: &[f64]) -> openbms_proto::Telemetry {
    let mut t = crate::mcp::size::worst_telemetry(address);
    t.pack_voltage = v;
    t.current = i;
    t.idle_current_ma = idle;
    t.full_capacity_ah = full;
    t.remaining_capacity_ah = remain;
    t.cell_voltages = cells.to_vec();
    t
}

fn nan_null(x: f64) -> Value {
    if x.is_finite() { json!(x) } else { Value::Null }
}

/// `bankTotals.ts`: `bankTotals`, `masterScope`, `coversBank`, `groupTotals`, `bankState` over fresh packs with and
/// without the master's values, an idle current, zero capacities, a halted master, a partial and an exact roster.
fn bank_cases() -> Value {
    use crate::derive::bank;
    let packs = [
        tm(0, 53.1, -20.5, None, 280.0, 140.0, &[3.30, 3.32, 3.31]),
        tm(1, 53.3, 0.0, Some(-250), 280.0, 150.0, &[3.29, 3.35]),
        tm(2, 52.9, 12.25, Some(9), 275.0, 100.0, &[3.28]),
        tm(3, 53.0, 0.0, None, 0.0, 0.0, &[]),
    ];
    let mut sys = crate::mcp::size::worst_system();
    sys.voltage = 53.2;
    sys.current = -8.4;
    sys.soc = 47;
    sys.state = 0x01;
    let mut sys_cap = sys.clone();
    sys_cap.total_capacity_ah = 835;
    let mut sys_zero = sys.clone();
    sys_zero.total_capacity_ah = 0;
    let sets: Vec<(Vec<usize>, Vec<u8>)> = vec![(vec![], vec![0, 1]), (vec![0], vec![0, 1, 2]), (vec![0, 1, 2], vec![0, 1, 2]), (vec![3], vec![3]), (vec![0, 1, 2, 3], vec![0, 1, 2, 3]), (vec![1, 2], vec![1, 2])];
    let mut totals = vec![];
    let mut groups = vec![];
    for (fresh, listed) in &sets {
        let live: Vec<&openbms_proto::Telemetry> = fresh.iter().map(|i| &packs[*i]).collect();
        let with_addr: Vec<(u8, &openbms_proto::Telemetry)> = live.iter().map(|t| (t.address, *t)).collect();
        for s in [None, Some(&sys), Some(&sys_cap), Some(&sys_zero)] {
            let t = bank::bank_totals(&live, listed.len(), s);
            let source = match t.source {
                bank::Source::Master => json!({ "kind": "master" }),
                bank::Source::Sum { fresh, of } => json!({ "kind": "sum", "fresh": fresh, "of": of }),
                bank::Source::None => json!({ "kind": "none" }),
            };
            let covers: Vec<Value> = [None, Some(1), Some(2), Some(3), Some(4)].iter().map(|e| s.map_or(Value::Null, |s| json!(bank::covers_bank(&with_addr, listed, s, *e)))).collect();
            totals.push(json!({ "fresh": live, "listed": listed, "system": s,
                "totals": { "voltage": nan_null(t.voltage), "current": nan_null(t.current), "soc": nan_null(t.soc), "fullAh": t.full_ah, "remainAh": t.remain_ah, "source": source },
                "covers": covers, "state": bank::bank_state(s, t.current, !live.is_empty()) }));
        }
        let g = bank::group_totals(&live);
        groups.push(json!({ "fresh": live, "soc": nan_null(g.soc), "current": g.current, "power": g.power, "spread": g.spread_mv }));
    }
    let mut scopes = vec![];
    for profile in [None, Some((None, None)), Some((Some(2), Some("off"))), Some((Some(1), None)), Some((None, Some("on"))), Some((Some(3), Some("foreign"))), Some((Some(0), Some("off")))] {
        for monitored in [vec![], vec![0, 1, 2], vec![0, 1, 2, 3, 4], vec![5]] {
            let s = bank::master_scope(profile, &monitored);
            scopes.push(json!({ "profile": profile.map(|(slaves, marker)| json!({ "slaves": slaves, "marker": marker })), "monitored": monitored,
                "scope": s.map(|s| json!({ "kind": s.kind, "count": s.count, "of": s.of })) }));
        }
    }
    json!({ "totals": totals, "groups": groups, "scopes": scopes })
}

#[test]
fn the_mcp_vectors_are_current() {
    let resolutions: Vec<Value> = [3.0f64, -3.0, 0.5, 10.0, -123.4, 400.0].iter().map(|i| json!([i, crate::stored::resolution_mohm(*i)])).collect();
    let value = json!({
        "comment": "generated by crates/openbms-read/src/derive/vectors.rs; do not edit: UPDATE_MCP_VECTORS=1 cargo test -p openbms-read the_mcp_vectors_are_current",
        "can_protocol": can_protocols(),
        // `api.ts` `packState` over every status byte (combined bits included)
        "pack_state": (0u16..=255).map(|b| json!([b, crate::live::operating_state(b)])).collect::<Vec<_>>(),
        // `access.ts` `hardStopChoice`: [group0, flags, enabled, inherited]
        "hard_stop_choice": hard_stop_choices(),
        "soc_view": soc_views(),
        // `diag/calc.ts` `resolutionMilliohm`: [current, mΩ]
        "diag_resolution": resolutions,
        "diag_parse": diag_parses(),
        "devices": device_parses(),
        "bank": bank_cases(),
    });
    let text = format!("{}\n", serde_json::to_string(&value).unwrap());
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../app/src/generated/mcp.vectors.json");
    if std::env::var_os("UPDATE_MCP_VECTORS").is_some() {
        std::fs::write(&path, &text).unwrap();
    }
    let now = std::fs::read_to_string(&path).unwrap_or_default();
    assert!(now == text, "app/src/generated/mcp.vectors.json is stale: UPDATE_MCP_VECTORS=1 cargo test -p openbms-read the_mcp_vectors_are_current");
}
