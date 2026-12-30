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

/// A pair check result in the UI's shape (`PairCheck`; keys the UI leaves undefined left out).
fn check_json(c: &crate::derive::pairs::Check) -> Value {
    let mut v = json!({ "pair": { "plus": c.plus, "minus": c.minus }, "total": c.total, "share": c.share, "judged": c.judged, "lowTotal": c.low_total, "gapHigh": c.gap_high });
    if c.opposite {
        v["opposite"] = json!(true);
    }
    if let Some(w) = c.weak {
        v["weak"] = json!(w);
    }
    if let Some((pack, soc)) = c.equalizing {
        v["equalizing"] = json!({ "pack": pack, "soc": soc });
    }
    if let Some(g) = c.gap {
        v["gap"] = json!(g);
    }
    v
}

/// `pairs.ts`: `pairedMeans` with delayed, duplicate and old answers; `validPairs`; `checkPairs` over sequences whose
/// results feed the next step (hysteresis of the weak note, the low total and the gap), against each other, idle.
fn pair_cases() -> Value {
    use crate::derive::pairs::{self, Sample};
    let s = |t: i64, i: f64, u: f64| Sample { t, i, u };
    let sample_json = |x: &[Sample]| json!(x.iter().map(|s| json!({ "t": s.t, "i": s.i, "u": s.u })).collect::<Vec<_>>());
    let mean_sets: Vec<(Vec<Sample>, Vec<Sample>, i64)> = vec![
        (vec![s(0, -10.0, 53.1), s(5_000, -11.0, 53.2), s(10_000, -12.0, 53.3)], vec![s(500, -9.0, 53.0), s(5_400, -8.0, 53.1), s(10_100, -7.0, 53.0)], 12_000),
        // a partner 5 s late at first: not paired
        (vec![s(0, -10.0, 53.1), s(5_000, -11.0, 53.2), s(10_000, -12.0, 53.3), s(15_000, -12.5, 53.3)], vec![s(6_000, -9.0, 53.0), s(6_500, -8.0, 53.1), s(11_500, -7.0, 53.0), s(16_500, -6.5, 53.0)], 16_500),
        // two partners equally close to one answer: the first listed wins, each answer used once
        (vec![s(1_000, 30.0, 54.0), s(2_000, 31.0, 54.1), s(9_000, 32.0, 54.2)], vec![s(1_500, 20.0, 53.9), s(1_500, 21.0, 53.8), s(9_000, 22.0, 54.0)], 9_000),
        // answers older than the window left out
        (vec![s(0, 5.0, 53.0), s(30_000, 5.0, 53.0), s(61_000, 6.0, 53.1), s(70_000, 6.0, 53.1)], vec![s(0, 4.0, 53.0), s(30_100, 4.0, 53.0), s(61_200, 4.5, 53.0), s(70_300, 4.5, 53.0)], 91_000),
        // too few pairs
        (vec![s(0, 1.0, 53.0), s(5_000, 1.0, 53.0)], vec![s(0, 1.0, 53.0), s(5_000, 1.0, 53.0)], 6_000),
        (vec![], vec![s(0, 1.0, 53.0)], 0),
        (vec![s(0, 1.0, 53.0), s(3_000, 2.0, 53.0), s(6_000, 3.0, 53.0)], vec![s(3_000, 1.5, 53.0), s(3_000, 2.5, 53.0), s(6_001, 3.5, 53.0)], 6_001),
    ];
    let means: Vec<Value> = mean_sets
        .iter()
        .map(|(p, m, now)| {
            let out = pairs::paired_means(p, m, *now, pairs::WINDOW_MS).map(|x| json!({ "a": x.a, "b": x.b, "ua": x.ua, "ub": x.ub, "n": x.n }));
            json!({ "plus": sample_json(p), "minus": sample_json(m), "now": now, "out": out })
        })
        .collect();
    type Pairs = Vec<(u8, u8)>;
    let valid_sets: Vec<(Pairs, Vec<u8>)> =
        vec![(vec![(0, 1), (2, 3)], vec![0, 1, 2]), (vec![(0, 1), (1, 2), (3, 3), (4, 5)], vec![0, 1, 2, 3, 4, 5]), (vec![(5, 4), (0, 1)], vec![1, 0, 4, 5]), (vec![], vec![0])];
    let pj = |p: &[(u8, u8)]| json!(p.iter().map(|(a, b)| json!({ "plus": a, "minus": b })).collect::<Vec<_>>());
    let valid: Vec<Value> = valid_sets.iter().map(|(p, present)| json!({ "pairs": pj(p), "present": present, "out": pj(&pairs::valid_pairs(p, present)) })).collect();
    // sequences: each step's input; the previous step's result is the next one's `prev`
    type Step = (Pairs, Vec<(u8, f64)>, Vec<(u8, f64)>, Vec<(u8, f64)>);
    let seqs: Vec<Vec<Step>> = vec![
        // weak pack 1 under load, then 0.72 (kept by the hysteresis), then 0.8 (cleared); the gap high, then 0.09 (kept), 0.07 (cleared)
        vec![
            (vec![(0, 1), (2, 3)], vec![(0, -40.0), (1, -25.0), (2, -30.0), (3, -31.0)], vec![(0, 60.0), (1, 70.0), (2, 50.0), (3, 50.0)], vec![(0, 53.3), (1, 53.15), (2, 53.2), (3, 53.21)]),
            (vec![(0, 1), (2, 3)], vec![(0, -40.0), (1, -28.8), (2, -30.0), (3, -31.0)], vec![(0, 60.0), (1, 70.0)], vec![(0, 53.3), (1, 53.21)]),
            (vec![(0, 1), (2, 3)], vec![(0, -40.0), (1, -32.0), (2, -30.0), (3, -31.0)], vec![], vec![(0, 53.3), (1, 53.23)]),
        ],
        // a low total among three pairs, kept between 0.85 and 0.9 of the median, a new partner starts fresh
        vec![
            (vec![(0, 1), (2, 3), (4, 5)], vec![(0, 30.0), (1, 30.0), (2, 30.0), (3, 30.0), (4, 25.0), (5, 25.0)], vec![], vec![]),
            (vec![(0, 1), (2, 3), (4, 5)], vec![(0, 30.0), (1, 30.0), (2, 30.0), (3, 30.0), (4, 26.5), (5, 26.5)], vec![], vec![]),
            (vec![(0, 1), (2, 3), (5, 4)], vec![(0, 30.0), (1, 30.0), (2, 30.0), (3, 30.0), (4, 26.5), (5, 26.5)], vec![], vec![]),
        ],
        // against each other, idle (below PAIR_MIN_A), a missing current, an even count of packs for the median
        vec![
            (vec![(0, 1), (2, 3)], vec![(0, 5.0), (1, -4.0), (2, 35.0), (3, 1.0)], vec![], vec![(0, 53.0)]),
            (vec![(0, 1), (2, 3)], vec![(0, 8.0), (1, 9.0), (2, 0.0)], vec![], vec![]),
            (vec![(0, 1)], vec![(0, 0.0), (1, 0.0)], vec![], vec![(0, 53.0), (1, 52.9)]),
            (vec![(0, 1), (2, 3)], vec![(0, -60.0), (1, -20.0), (2, -50.0), (3, -45.0)], vec![(0, 40.0), (1, 30.0), (2, 50.0), (3, 50.0)], vec![]),
        ],
    ];
    fn get(m: &[(u8, f64)], a: u8) -> Option<f64> {
        m.iter().find(|(x, _)| *x == a).map(|(_, v)| *v)
    }
    let mut steps = vec![];
    for seq in &seqs {
        let mut prev: Vec<pairs::Check> = vec![];
        for (ps, cur, soc, port) in seq {
            let out = pairs::check_pairs(ps, |a| get(cur, a), &prev, |a| get(soc, a), |a| get(port, a));
            let map = |m: &[(u8, f64)]| json!(m.iter().map(|(a, v)| (a.to_string(), json!(v))).collect::<serde_json::Map<_, _>>());
            steps.push(json!({ "pairs": pj(ps), "current": map(cur), "soc": map(soc), "port": map(port), "prev": prev.iter().map(check_json).collect::<Vec<_>>(),
                "out": out.iter().map(check_json).collect::<Vec<_>>() }));
            prev = out;
        }
    }
    json!({ "means": means, "valid": valid, "steps": steps })
}

/// Synthetic cells beside the bundled ones: a linear table with SOC groups and a band, a table with a gap in its
/// temperature range, a P rate without energy, no table but limits, a table that never allows charging.
fn synthetic_cells() -> Value {
    json!({
        "syn-linear": { "id": "syn-linear", "capacity": { "nominal_ah": 100 }, "voltage": { "nominal_v": 3.2, "charge_cutoff_v": 3.65, "discharge_cutoff_v": 2.5 },
            "current": { "max_continuous_charge_a": 80, "max_continuous_discharge_a": 100, "standard_charge": { "value": 0.5, "basis": "C" } },
            "temperature": { "charge_min_c": 0, "charge_max_c": 55, "discharge_min_c": -20, "discharge_max_c": 60 },
            "charge_derating": { "basis": "C", "interpolation": "linear", "points": [
                { "temp_c": 0, "soc_max_pct": 80, "value": 0.1 }, { "temp_c": 10, "soc_max_pct": 80, "value": 0.5 }, { "temp_c": 25, "soc_max_pct": 80, "value": 1.0 }, { "temp_c": 45, "soc_max_pct": 80, "value": 0.6 },
                { "temp_c": 0, "soc_min_pct": 80, "value": 0.05 }, { "temp_c": 25, "soc_min_pct": 80, "value": 0.3 }, { "temp_c": 45, "soc_min_pct": 80, "value": 0.2 },
                { "temp_min_c": 45, "temp_max_c": 55, "value": 0.1 } ] } },
        "syn-gap": { "id": "syn-gap", "capacity": { "nominal_ah": 280, "nominal_energy_wh": 896 }, "voltage": { "nominal_v": 3.2, "charge_cutoff_v": 3.65 },
            "current": { "max_continuous_charge_a": 140, "standard_charge": { "value": 0.5, "basis": "P" } },
            "temperature": { "charge_min_c": 0, "charge_max_c": 60, "discharge_min_c": -20, "discharge_max_c": 60 },
            "charge_derating": { "basis": "P", "points": [
                { "temp_min_c": 0, "temp_max_c": 10, "value": 0.2 }, { "temp_min_c": 10, "temp_max_c": 20, "value": 0 }, { "temp_min_c": 20, "temp_max_c": 45, "value": 0.5 },
                { "temp_c": 50, "soc_min_pct": 50, "soc_max_pct": 50, "value": 0.3 }, { "temp_c": 55, "value": 0.1 } ] } },
        "syn-p-no-energy": { "id": "syn-p-no-energy", "capacity": { "nominal_ah": 100 }, "voltage": { "nominal_v": 3.2 }, "current": { "max_continuous_discharge_a": 100 },
            "temperature": { "discharge_min_c": -20, "discharge_max_c": 55 }, "charge_derating": { "basis": "P", "points": [{ "temp_min_c": 0, "temp_max_c": 45, "value": 0.5 }] } },
        "syn-no-table": { "id": "syn-no-table", "capacity": { "nominal_ah": 50 }, "voltage": { "charge_cutoff_v": 3.6, "discharge_cutoff_v": 2.8 },
            "current": { "max_continuous_charge_a": 25, "max_continuous_discharge_a": 50 }, "temperature": { "charge_min_c": 5, "charge_max_c": 45 } },
        "syn-never": { "id": "syn-never", "capacity": { "nominal_ah": 50 }, "charge_derating": { "basis": "C", "points": [{ "temp_min_c": 0, "temp_max_c": 45, "value": 0 }] } },
    })
}

/// `cells/rules.ts`, `packCheck.ts` and `paramCheck.ts` over every bundled cell and the synthetic ones: the charge range,
/// the rate on a grid of temperatures and SOCs, the allowed currents, the parameter limits and findings.
fn cell_cases() -> Value {
    use crate::derive::cells as c;
    let synthetic = synthetic_cells();
    let mut entries: Vec<(String, Value)> = crate::cells::bundled().into_iter().map(|v| (v["id"].as_str().unwrap_or_default().to_string(), v)).collect();
    entries.extend(synthetic.as_object().unwrap().iter().map(|(k, v)| (k.clone(), v.clone())));
    let temps = [-25.0, -10.0, 0.0, 0.5, 5.0, 10.0, 15.0, 25.0, 45.0, 50.0, 55.0, 60.0];
    let socs = [None, Some(0.0), Some(50.0), Some(85.0), Some(100.0)];
    let lists: [&[f64]; 5] = [&[], &[25.0], &[-5.0, 25.0], &[10.0, 12.5, 30.0], &[50.0, 56.0]];
    let cases: Vec<Value> = entries
        .iter()
        .map(|(id, v)| {
            let cell = c::cell_of(v);
            let rates: Vec<Value> = temps.iter().flat_map(|t| socs.iter().map(move |s| (*t, *s))).map(|(t, s)| json!([t, s, c::allowed_charge_rate(&cell, t, s)])).collect();
            let mut allowed = vec![];
            for n in [1.0, 2.0] {
                for l in lists {
                    for s in [None, Some(50.0), Some(95.0)] {
                        allowed.push(json!([n, l, s, c::allowed_charge_a(&cell, n, l, s), c::allowed_discharge_a(&cell, n, l)]));
                    }
                }
            }
            let limits: Vec<Value> = [(1.0, 0.0), (2.0, 16.0), (1.0, 15.0)]
                .iter()
                .map(|(n, s)| json!([n, s, c::param_limits(&cell, *n, *s).iter().map(|(i, k, l)| json!([i, k.as_str(), l])).collect::<Vec<_>>()]))
                .collect();
            // values P0..P86: inside, at and outside the limits of a 16-cell pack
            let mut inside = vec![0.0; 87];
            inside[c::SERIES] = 16.0;
            let mut outside = inside.clone();
            for (i, x) in [(0, 3.7), (2, 2.0), (4, 3.66), (6, 2.49), (10, 58.6), (12, 39.0), (20, 70.0), (22, -10.0), (24, 61.0), (26, -1.0), (28, 70.0), (30, -40.0), (50, 500.0), (52, -600.0), (54, 140.0), (55, 99.0), (58, 300.0)] {
                outside[i] = x;
            }
            outside[c::SERIES] = 15.6;
            let findings: Vec<Value> =
                [(1.0, &inside), (2.0, &outside), (1.0, &outside)].iter().map(|(n, vals)| json!([n, vals, c::param_findings(&cell, *n, vals).iter().map(|(i, l)| json!([i, l])).collect::<Vec<_>>()])).collect();
            json!({ "cell": id, "range": c::effective_charge_range(&cell).map(|(a, b)| json!([a, b])), "rates": rates, "allowed": allowed,
                "standard": [[1.0, c::standard_charge_a(&cell, 1.0)], [3.0, c::standard_charge_a(&cell, 3.0)]], "limits": limits, "findings": findings })
        })
        .collect();
    json!({ "synthetic": synthetic, "cases": cases })
}

/// `fullDetectLive.ts` `whyNotFull` over Light and Full snapshots: every evaluated mode, waiting, candidate and blocker
/// code (unknown ones included), limiter and recharge bits, SOC at the gates, currents around the latch, settings that
/// lag, are OEM, Monitor or Active, with and without the cell count.
fn why_cases() -> Value {
    use openbms_proto::full_detect::{Effective, Mode, Policy, Setting};
    use openbms_proto::soc_snapshot::ExtState;
    let base = openbms_proto::SocSnapshot {
        status: 0, native_flags: 0, event6_raw: 0, event1: 0, event2: 0, soc_tenths: 950, current_ca: 120, pack_cv: 5600, cell_max_mv: 3500, cell_min_mv: 3480,
        native_target_cv: 5680, soc_rounded: 95, native_validity: 40, native_low: 0, native_high: 0, ext: None, ext_unexpected: false,
    };
    let policies = [
        None,
        Some(Policy { setting: Setting { mode: Mode::Active, threshold_mv: 3550, spread_mv: 30 }, effective: Effective::Active }),
        Some(Policy { setting: Setting { mode: Mode::Monitor, threshold_mv: 3505, spread_mv: 0 }, effective: Effective::Monitor }),
        Some(Policy { setting: Setting::OEM, effective: Effective::Oem }),
        Some(Policy { setting: Setting { mode: Mode::Active, threshold_mv: 3550, spread_mv: 30 }, effective: Effective::Suspended }),
        Some(Policy { setting: Setting { mode: Mode::Monitor, threshold_mv: 3505, spread_mv: 0 }, effective: Effective::Oem }),
    ];
    let mut snaps = vec![];
    for (event6, flags, soc) in [(0u8, 0u8, 950u16), (0x80, 0, 995), (0x02, 0x02, 1000), (0x82, 0, 1000), (0, 0x02, 990)] {
        snaps.push(openbms_proto::SocSnapshot { event6_raw: event6, native_flags: flags, soc_tenths: soc, ..base });
    }
    let mut out = vec![];
    for s in &snaps {
        for cells in [None, Some(16u32)] {
            out.push((*s, None, cells));
        }
    }
    for mode in 0u8..=4 {
        for blocker in 0u8..=8 {
            for (extra_wait, candidate) in [(0u8, 0u8), (1, 1), (2, 2), (0, 3)] {
                // the values now matter for the voltage (5) and the current (6) blockers only
                let values: &[(u8, i16, u16)] = match blocker {
                    5 => &[(0, 120, 5600), (0, 120, 5700)],
                    6 => &[(0, 120, 5600), (0x80, 290, 5600), (0x80, 270, 5600), (0, 310, 5600)],
                    _ => &[(0, 120, 5600)],
                };
                // every setting where the mode is decided, else the first two
                let ps: &[Option<Policy>] = if blocker == 0 || blocker == 2 || blocker == 5 { &policies } else { &policies[..2] };
                for (status, current, pack) in values {
                    let ext = ExtState { high: 1200, low: 7, extra_wait, candidate, blocker, mode };
                    let s = openbms_proto::SocSnapshot { status: *status, current_ca: *current, pack_cv: *pack, soc_tenths: if blocker == 7 { 1000 } else { 985 }, ext: Some(ext), ..base };
                    for p in ps {
                        out.push((s, *p, if blocker == 5 { Some(16) } else { None }));
                    }
                }
            }
        }
    }
    json!(out
        .iter()
        .map(|(s, p, cells)| {
            let res: Vec<Value> = crate::derive::full_detect::why_not_full(s, p.as_ref(), *cells).into_iter().map(|(k, params)| json!({ "key": k, "params": params })).collect();
            json!({ "snapshot": s, "policy": p, "cells": cells, "out": res })
        })
        .collect::<Vec<_>>())
}

/// `history/report.ts` `packRows` over synthetic reports: a cohort of three with one pack's rest spread high and rising,
/// one counting cycles faster and one warmer over the common quarter hours; minute-only rest days with a cleared
/// counter and a pack without temperatures; a lone pack; spans too different for cycles; too few common slots.
fn pack_row_cases() -> Value {
    use crate::query::health::{PackDay, PackReport};
    const D: i64 = 86_400_000;
    let day = |k: i64, raw: bool, rest: Option<i64>, rows: u32, minutes: u32, cycles: Option<i64>, temp: Option<f64>, slots: usize| PackDay {
        day: 1_790_000_000_000 + k * D,
        rows: rows + 10,
        spread_p50: Some(8),
        spread_raw: raw,
        spread_p95: Some(15 + k),
        rest_rows: rows,
        rest_minutes: minutes,
        rest_p50: rest.map(|r| r - 2),
        rest_p95: rest,
        cycles,
        temp_max: temp,
        temp_slots: (0..96).map(|i| temp.filter(|_| i < slots).map(|t| t - (i % 3) as f64)).collect(),
        bal_mask: None,
        bal_rows: None,
        bal_n: None,
    };
    let pack = |pack: u8, days: Vec<PackDay>, rate: Option<f64>, gained: Option<i64>, span: Option<i64>, resets: u32| PackReport { pack, days, cycles_per_30d: rate, cycles_gained: gained, cycles_span_ms: span, cycle_resets: resets };
    let even = |rest: i64, temp: f64| (0..5).map(|k| day(k, true, Some(rest), 200, 70, Some(100 + k), Some(temp), 8)).collect::<Vec<_>>();
    let rising: Vec<PackDay> = (0..5).map(|k| day(k, true, Some(20 + 6 * k), 200, 70, Some(100 + 3 * k), Some(31.0), 8)).collect();
    let reports = [
        vec![pack(0, even(10, 24.0), Some(10.0), Some(10), Some(30 * D), 0), pack(1, rising, Some(14.0), Some(14), Some(30 * D), 0), pack(2, even(11, 25.0), Some(9.0), Some(9), Some(30 * D), 0)],
        vec![
            pack(3, (0..4).map(|k| day(k, false, Some(12), 40, 70, Some(50), None, 0)).collect(), None, Some(2), Some(3 * D), 1),
            pack(4, (0..4).map(|k| day(k, false, Some(30), 40, 70, Some(60), Some(20.0), 6)).collect(), Some(5.0), Some(5), Some(30 * D), 0),
        ],
        vec![pack(5, even(10, 24.0), Some(10.0), Some(10), Some(30 * D), 0)],
        vec![pack(6, even(10, 24.0), Some(10.0), Some(20), Some(30 * D), 0), pack(7, even(10, 24.0), Some(20.0), Some(30), Some(28 * D), 0)],
        vec![pack(8, (0..2).map(|k| day(k, true, Some(10), 10, 5, None, Some(24.0), 1)).collect(), None, None, None, 0), pack(9, (0..2).map(|k| day(k, true, None, 0, 0, None, None, 0)).collect(), None, None, None, 0)],
        // one day with two raw and two minute packs of enough rest rows (the tie goes to raw): the minute ones unrated
        vec![
            pack(10, vec![day(0, true, Some(10), 200, 70, None, Some(24.0), 8)], None, None, None, 0),
            pack(11, vec![day(0, false, Some(40), 40, 70, None, Some(24.0), 8)], None, None, None, 0),
            pack(12, vec![day(0, true, Some(30), 200, 70, None, Some(24.0), 8)], None, None, None, 0),
            pack(13, vec![day(0, false, Some(12), 40, 70, None, Some(24.0), 8)], None, None, None, 0),
        ],
        // minute days, then raw days: the trend only over the raw days after the change
        vec![
            pack(14, (0..7).map(|k| day(k, k >= 3, Some(if k >= 3 { 10 + 5 * k } else { 90 }), 200, 70, None, Some(24.0), 8)).collect(), None, None, None, 0),
            pack(15, (0..7).map(|k| day(k, k >= 3, Some(10), 200, 70, None, Some(24.0), 8)).collect(), None, None, None, 0),
        ],
        // packs measured in different quarter hours: fewer than four in common, the warmest cell unrated
        vec![
            pack(16, vec![PackDay { temp_slots: (0..96).map(|i| (i < 4).then_some(30.0)).collect(), ..day(0, true, Some(10), 200, 70, None, Some(30.0), 0) }], None, None, None, 0),
            pack(17, vec![PackDay { temp_slots: (0..96).map(|i| (2..6).contains(&i).then_some(20.0)).collect(), ..day(0, true, Some(10), 200, 70, None, Some(20.0), 0) }], None, None, None, 0),
        ],
    ];
    json!(reports
        .iter()
        .map(|packs| {
            let rows: Vec<Value> = crate::derive::report::pack_rows(packs)
                .iter()
                .map(|r| {
                    let mut v = json!({ "pack": r.pack, "restP50": r.rest_p50, "restP95": r.rest_p95, "loadP95": r.load_p95, "cycles": r.cycles, "rate": r.rate,
                        "tempMax": r.temp_max, "flags": r.flags, "unrated": r.unrated, "rateShort": r.rate_short });
                    if let Some(t) = r.rest_trend {
                        v["restTrend"] = json!({ "dir": t.dir, "change": t.change });
                    }
                    v
                })
                .collect();
            json!({ "report": { "from": 0, "to": 1, "packs": packs, "pairs": [], "spread_from": null, "raw_from": null }, "out": rows })
        })
        .collect::<Vec<_>>())
}

/// User cell files the app takes or refuses (`cells/validate.ts` `dbErrors`), each a change of one valid entry: every
/// keyword of the schema once on each side (required, type, a string number, enum, const, integer, minimum, exclusive
/// minimum, maximum, minItems, pattern, both formats, additional properties, oneOf, not), then duplicate ids and the
/// band order.
fn user_cell_cases() -> Value {
    let base = json!({ "schema_version": 1, "id": "own-model", "entry_version": 1, "updated": "2026-02-28", "manufacturer": "Maker", "model": "M1", "chemistry": "LFP",
        "datasheet": { "title": "Sheet", "source_type": "manufacturer_pdf", "url": "https://example.com/sheet.pdf", "sha256": "0".repeat(64) },
        "capacity": { "nominal_ah": 100, "test_condition": { "rate": { "value": 0.5, "basis": "C" }, "temperature_c": 25 } },
        "voltage": { "nominal_v": 3.2, "charge_cutoff_v": 3.65 }, "current": { "max_continuous_charge_a": 50, "standard_charge": { "value": 0.5, "basis": "C" } },
        "temperature": { "charge_min_c": 0, "charge_max_c": 55 },
        "charge_derating": { "basis": "C", "points": [{ "temp_c": 25, "value": 1 }, { "temp_min_c": 0, "temp_max_c": 10, "soc_min_pct": 0, "soc_max_pct": 90, "value": 0.2 }] },
        "provenance": { "capacity.nominal_ah": { "verified": true, "page": 2, "source": "https://example.com/other.pdf" } }, "notes": "n" });
    let with = |f: &dyn Fn(&mut Value)| {
        let mut c = base.clone();
        f(&mut c);
        json!([c])
    };
    let mut cases: Vec<(&str, Value)> = vec![
        ("valid", json!([base.clone()])),
        ("empty list", json!([])),
        ("not a list", json!({ "id": "x" })),
        ("bundled database", json!(crate::cells::bundled())),
        ("missing manufacturer", with(&|c| { c.as_object_mut().unwrap().remove("manufacturer"); })),
        ("missing datasheet url", with(&|c| { c["datasheet"].as_object_mut().unwrap().remove("url"); })),
        ("string number", with(&|c| c["capacity"]["nominal_ah"] = json!("100"))),
        ("null value", with(&|c| c["voltage"]["nominal_v"] = Value::Null)),
        ("unknown chemistry", with(&|c| c["chemistry"] = json!("LiPo"))),
        ("schema version 2", with(&|c| c["schema_version"] = json!(2))),
        ("schema version 1.0", with(&|c| c["schema_version"] = json!(1.0))),
        ("entry version 1.5", with(&|c| c["entry_version"] = json!(1.5))),
        ("entry version 2.0", with(&|c| c["entry_version"] = json!(2.0))),
        ("entry version 0", with(&|c| c["entry_version"] = json!(0))),
        ("negative current", with(&|c| c["current"]["max_continuous_charge_a"] = json!(-1))),
        ("zero capacity", with(&|c| c["capacity"]["nominal_ah"] = json!(0))),
        ("soc above 100", with(&|c| c["charge_derating"]["points"][1]["soc_max_pct"] = json!(150))),
        ("no derating points", with(&|c| c["charge_derating"]["points"] = json!([]))),
        ("id with capitals", with(&|c| c["id"] = json!("Own_Model"))),
        ("id starting with a dash", with(&|c| c["id"] = json!("-own"))),
        ("short sha256", with(&|c| c["datasheet"]["sha256"] = json!("abc"))),
        ("upper-case sha256", with(&|c| c["datasheet"]["sha256"] = json!("A".repeat(64)))),
        ("date out of range", with(&|c| c["updated"] = json!("2026-02-30"))),
        ("leap day", with(&|c| c["updated"] = json!("2024-02-29"))),
        ("date with time", with(&|c| c["updated"] = json!("2026-02-28T10:00:00Z"))),
        ("uri without scheme", with(&|c| c["datasheet"]["url"] = json!("example.com/sheet.pdf"))),
        ("uri with a space", with(&|c| c["datasheet"]["url"] = json!("https://example.com/a sheet.pdf"))),
        ("uri with an escape", with(&|c| c["datasheet"]["url"] = json!("https://example.com/a%20sheet.pdf"))),
        ("mailto uri", with(&|c| c["provenance"]["capacity.nominal_ah"]["source"] = json!("mailto:someone@example.com"))),
        ("extra property", with(&|c| c["secret"] = json!("x"))),
        ("extra in voltage", with(&|c| c["voltage"]["max_v"] = json!(4))),
        ("extra in a provenance entry", with(&|c| c["provenance"]["capacity.nominal_ah"]["extra"] = json!(1))),
        ("provenance without verified", with(&|c| c["provenance"]["capacity.nominal_ah"] = json!({ "note": "x" }))),
        ("point with temp_c and a band", with(&|c| c["charge_derating"]["points"][0]["temp_min_c"] = json!(0))),
        ("point without temperature", with(&|c| c["charge_derating"]["points"][0] = json!({ "value": 1 }))),
        ("rate without basis", with(&|c| c["current"]["standard_charge"] = json!({ "value": 0.5 }))),
        ("linear interpolation", with(&|c| c["charge_derating"]["interpolation"] = json!("linear"))),
        ("cubic interpolation", with(&|c| c["charge_derating"]["interpolation"] = json!("cubic"))),
        ("band from above its end", with(&|c| c["charge_derating"]["points"][1]["temp_min_c"] = json!(20))),
        ("soc band from above its end", with(&|c| { c["charge_derating"]["points"][1]["soc_min_pct"] = json!(95); })),
        ("page 2.5", with(&|c| c["provenance"]["capacity.nominal_ah"]["page"] = json!(2.5))),
    ];
    let dup = json!([base.clone(), base.clone()]);
    cases.push(("duplicate id", dup));
    let mut other = base.clone();
    other["id"] = json!("other-model");
    cases.push(("two models", json!([base.clone(), other])));
    json!(cases.into_iter().map(|(name, file)| json!({ "name": name, "ok": crate::cells_schema::db_ok(&file), "file": file })).collect::<Vec<_>>())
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
        "pairs": pair_cases(),
        "cells": cell_cases(),
        "why_not_full": why_cases(),
        "pack_rows": pack_row_cases(),
        "user_cells": user_cell_cases(),
    });
    let text = format!("{}\n", serde_json::to_string(&value).unwrap());
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../app/src/generated/mcp.vectors.json");
    if std::env::var_os("UPDATE_MCP_VECTORS").is_some() {
        std::fs::write(&path, &text).unwrap();
    }
    let now = std::fs::read_to_string(&path).unwrap_or_default();
    assert!(now == text, "app/src/generated/mcp.vectors.json is stale: UPDATE_MCP_VECTORS=1 cargo test -p openbms-read the_mcp_vectors_are_current");
}
