//! Strict parsers of the installation settings the app keeps as JSON (`diagnosis`, `devices`, `notifications`,
//! `packs`, `wiring`): numbers and fixed words only. Every name, id, note or other text of the source is dropped here;
//! a field of the wrong type is null, an entry of the wrong shape left out.

use serde_json::Value;

/// A number of the source (finite), else None.
fn num(v: &Value) -> Option<f64> {
    v.as_f64().filter(|x| x.is_finite())
}

/// A millisecond time of the source (a finite number, truncated as `Date` would keep it).
fn ms(v: &Value) -> Option<i64> {
    num(v).filter(|x| x.abs() < 1e15).map(|x| x as i64)
}

/// A pack address key (`"0"` … `"15"`).
fn address(key: &str) -> Option<u8> {
    (!key.is_empty() && key.len() <= 2 && key.bytes().all(|b| b.is_ascii_digit())).then(|| key.parse::<u8>().ok()).flatten().filter(|a| *a <= openbms_proto::address::DIP_MAX)
}

// ---------------------------------------------------------------------------------------------
// diagnosis (`diag/store.ts` `parseDiag`)

/// The zero offsets of one pack, in volts as stored (`port − pack` inside, `reference − port` outside per point).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct DiagOffset {
    pub pack: u8,
    pub inner_v: Option<f64>,
    pub bus_v: Option<f64>,
    pub switch_v: Option<f64>,
    /// when this pack's offsets were taken; None: the zeroing's time (`olderBaselines`)
    pub at: Option<i64>,
}

/// Reference voltages: one busbar value, or one per pair (by its plus pack).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct DiagRefs {
    pub bus_v: Option<f64>,
    pub per_pair: Vec<(u8, f64)>,
}

/// One pack's line of a saved measurement: the current and the resistances computed then (mΩ).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct DiagRow {
    pub pack: u8,
    pub current_a: Option<f64>,
    pub outer_mohm: Option<f64>,
    pub inner_mohm: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct DiagSnapshot {
    /// its position in the stored list (newest first)
    pub position: usize,
    pub at: i64,
    /// "bus" | "switch" | "unknown"
    pub point: &'static str,
    pub refs: DiagRefs,
    pub rows: Vec<DiagRow>,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Diagnosis {
    pub offsets: Vec<DiagOffset>,
    pub zero_at: Option<i64>,
    pub zero_refs: Option<DiagRefs>,
    pub snapshots: Vec<DiagSnapshot>,
}

/// `calc.ts` `RESOLUTION_MV` and `MIN_CURRENT_A`.
pub const RESOLUTION_MV: f64 = 10.0;
pub const MIN_CURRENT_A: f64 = 3.0;

/// `calc.ts` `resolutionMilliohm`: what the voltage resolution allows in one R at current `i` (mΩ); None at 0 A.
pub fn resolution_mohm(i: f64) -> Option<f64> {
    let r = 2.0 * RESOLUTION_MV / i.abs();
    r.is_finite().then_some(r)
}

fn refs(v: &Value) -> DiagRefs {
    let per_pair = v["perPair"].as_object().map(|o| o.iter().filter_map(|(k, x)| Some((address(k)?, num(x)?))).collect()).unwrap_or_default();
    DiagRefs { bus_v: num(&v["bus"]), per_pair }
}

/// The stored diagnosis as `parseDiag` makes it fit: an older plain-number outer offset is the busbar's, a snapshot
/// without a reference point or references is left out. Stricter: a snapshot without a time, keys that are no address
/// and every non-numeric field are dropped; nothing else of the JSON (notes, names) is read.
pub fn diagnosis(v: &Value) -> Diagnosis {
    if !v.is_object() {
        return Diagnosis::default();
    }
    let mut offsets: Vec<DiagOffset> = v["offsets"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(k, o)| {
            let pack = address(k)?;
            o.as_object()?;
            let (bus_v, switch_v) = match &o["outer"] {
                x @ Value::Number(_) => (num(x), None),
                x => (num(&x["bus"]), num(&x["switch"])),
            };
            Some(DiagOffset { pack, inner_v: num(&o["inner"]), bus_v, switch_v, at: ms(&o["at"]) })
        })
        .collect();
    offsets.sort_by_key(|o| o.pack);
    let snapshots = v["snapshots"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .filter_map(|(position, s)| {
            // `x.point && x.refs`: both present (truthy)
            let point = s["point"].as_str().filter(|p| !p.is_empty())?;
            if !s["refs"].is_object() {
                return None;
            }
            let at = ms(&s["at"])?;
            let mut rows: Vec<DiagRow> = s["rows"]
                .as_object()
                .into_iter()
                .flatten()
                .filter_map(|(k, r)| {
                    r.as_object()?;
                    Some(DiagRow { pack: address(k)?, current_a: num(&r["current"]), outer_mohm: num(&r["outer"]), inner_mohm: num(&r["inner"]) })
                })
                .collect();
            rows.sort_by_key(|r| r.pack);
            Some(DiagSnapshot { position, at, point: crate::catalog::known(Some(point), &["bus", "switch"]), refs: refs(&s["refs"]), rows })
        })
        .collect();
    Diagnosis { offsets, zero_at: ms(&v["zeroAt"]), zero_refs: v["zeroRefs"].is_object().then(|| refs(&v["zeroRefs"])), snapshots }
}

// ---------------------------------------------------------------------------------------------
// devices (`devices.ts` `parseDevices`)

/// One settings revision of a device, effective from `from` until `to` (the next one, or the device's end).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct DeviceRev {
    pub device: usize,
    pub from: i64,
    pub to: Option<i64>,
    pub start_mv: Option<f64>,
    pub stop_mv: Option<f64>,
    pub stop_cell_mv: Option<f64>,
    pub trigger_mv: f64,
    /// the configured current (shown in the app, no effect on the model)
    pub max_a: Option<f64>,
    /// "always" | "charging" | "not-discharging"
    pub condition: &'static str,
}

/// One period of a pack's assignment: a device (its number) or none.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct AssignPeriod {
    pub pack: u8,
    pub from: i64,
    pub to: Option<i64>,
    pub device: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct DeviceHistory {
    /// per device (numbered 1.. in the order of the stored definitions with an id, as `sanitize::devices`): its end
    pub devices: Vec<Option<i64>>,
    pub revisions: Vec<DeviceRev>,
    pub assignments: Vec<AssignPeriod>,
}

const WHENS: &[&str] = &["always", "charging", "not-discharging"];

/// Entries sorted by time; of several at the same time the one stored last counts (`devices.ts` `last`).
fn in_time<T>(mut v: Vec<(i64, usize, T)>) -> Vec<(i64, T)> {
    v.sort_by_key(|(from, i, _)| (*from, *i));
    let mut out: Vec<(i64, T)> = vec![];
    for (from, _, x) in v {
        match out.last_mut() {
            Some(last) if last.0 == from => *last = (from, x),
            _ => out.push((from, x)),
        }
    }
    out
}

/// The devices' revisions and assignments in time: a revision lasts until the next (or the device's deletion; one from
/// after it never applied), an assignment until the next, and one of a deleted device ends with it (none after). Ids
/// and names are dropped: a device is its number.
pub fn devices(v: &Value) -> DeviceHistory {
    // `parseDevices`: only an active balancer with an id is a device
    let defs: Vec<&Value> = v["defs"].as_array().into_iter().flatten().filter(|d| d["id"].is_string() && d["kind"] == "active-balancer").collect();
    let ids: Vec<&str> = defs.iter().filter_map(|d| d["id"].as_str()).collect();
    let mut h = DeviceHistory { devices: defs.iter().map(|d| ms(&d["to"])).collect(), ..Default::default() };
    for (n, d) in defs.iter().enumerate() {
        let end = h.devices[n];
        let revs = in_time(d["revs"].as_array().into_iter().flatten().enumerate().filter_map(|(i, r)| Some((ms(&r["from"])?, i, r))).collect());
        let revs: Vec<(i64, &Value)> = revs.into_iter().filter(|(from, _)| end.is_none_or(|e| *from < e)).collect();
        for (k, (from, r)) in revs.iter().enumerate() {
            let next = revs.get(k + 1).map(|x| x.0).or(end);
            h.revisions.push(DeviceRev {
                device: n + 1,
                from: *from,
                to: next,
                start_mv: num(&r["start_mv"]),
                stop_mv: num(&r["stop_mv"]),
                stop_cell_mv: num(&r["stop_cell_mv"]),
                trigger_mv: num(&r["trigger_mv"]).unwrap_or(5.0),
                max_a: num(&r["max_a"]),
                condition: r["when"].as_str().and_then(|w| WHENS.iter().find(|x| **x == w).copied()).unwrap_or("always"),
            });
        }
    }
    let mut packs: Vec<(u8, &Value)> = v["assign"].as_object().into_iter().flatten().filter_map(|(k, l)| Some((address(k)?, l))).collect();
    packs.sort_by_key(|p| p.0);
    for (pack, list) in packs {
        let list = in_time(list.as_array().into_iter().flatten().enumerate().filter_map(|(i, a)| Some((ms(&a["from"])?, i, a["device"].as_str()))).collect());
        for (k, (from, dev)) in list.iter().enumerate() {
            let next = list.get(k + 1).map(|x| x.0);
            let n = dev.and_then(|d| ids.iter().position(|x| *x == d));
            match n.and_then(|n| h.devices[n].map(|e| (n, e))) {
                // the device ends inside this period: unassigned from its end on
                Some((n, e)) if e > *from && next.is_none_or(|x| e < x) => {
                    h.assignments.push(AssignPeriod { pack, from: *from, to: Some(e), device: Some(n + 1) });
                    h.assignments.push(AssignPeriod { pack, from: e, to: next, device: None });
                }
                Some((_, e)) if e <= *from => h.assignments.push(AssignPeriod { pack, from: *from, to: next, device: None }),
                _ => h.assignments.push(AssignPeriod { pack, from: *from, to: next, device: n.map(|n| n + 1) }),
            }
        }
    }
    h
}

impl DeviceHistory {
    /// The device assigned to `pack` now (`assignedNow`: the last assignment, a device not deleted).
    pub fn now(&self, pack: u8) -> Option<usize> {
        self.assignments.iter().rfind(|a| a.pack == pack).and_then(|a| a.device).filter(|n| self.devices[n - 1].is_none())
    }
}

// ---------------------------------------------------------------------------------------------
// notifications (`notify.rs` `Settings::parse`)

/// An installation's notification settings as the app reads them: none or an unreadable one is off with the defaults;
/// the thresholds clamped like the app's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Notifications {
    pub enabled: bool,
    pub spread_mv: u32,
    pub lost_minutes: u32,
}

#[derive(serde::Deserialize)]
#[serde(default)]
struct RawNotifications {
    enabled: bool,
    spread_mv: u32,
    lost_minutes: u32,
}

impl Default for RawNotifications {
    fn default() -> Self {
        Self { enabled: false, spread_mv: 50, lost_minutes: 5 }
    }
}

pub fn notifications(text: Option<&str>) -> Notifications {
    let s: RawNotifications = text.and_then(|t| serde_json::from_str(t).ok()).unwrap_or_default();
    Notifications { enabled: s.enabled, spread_mv: s.spread_mv.clamp(10, 1000), lost_minutes: s.lost_minutes.clamp(1, 24 * 60) }
}

// ---------------------------------------------------------------------------------------------
// connection (`maint_store::valid_packs`, `wiring.rs` `Inverter`)

/// The pack selection of a direct RS485 connection as the app stores it: search, a count 1..=16 or one address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PackSelection {
    Search,
    Count(u8),
    Address(u8),
}

/// The selection only in the app's own shape (`valid_packs`), else None.
pub fn pack_selection(text: &str) -> Option<PackSelection> {
    let v: Value = serde_json::from_str(text).ok()?;
    let o = v.as_object()?;
    let num = |k: &str| v.get(k).and_then(Value::as_u64);
    match v.get("mode").and_then(Value::as_str)? {
        "search" if o.len() == 1 => Some(PackSelection::Search),
        "count" if o.len() == 2 => num("n").filter(|n| (1..=16).contains(n)).map(|n| PackSelection::Count(n as u8)),
        "address" if o.len() == 2 => num("k").filter(|k| *k <= openbms_proto::address::DIP_MAX as u64).map(|k| PackSelection::Address(k as u8)),
        _ => None,
    }
}

/// Where the inverter is connected (`wiring.data`'s `inverter`, with the app's older aliases): "none", "can", "uart0",
/// "uart1"; None: not set or unknown.
pub fn inverter(text: &str) -> Option<&'static str> {
    let v: Value = serde_json::from_str(text).ok()?;
    match v.get("inverter")?.as_str()? {
        "none" => Some("none"),
        "can" => Some("can"),
        "uart0" => Some("uart0"),
        "uart1" | "uart1-master" | "uart1-each" => Some("uart1"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_pack_selection_and_the_inverter_only_in_the_apps_shapes() {
        assert_eq!(pack_selection(r#"{"mode":"search"}"#), Some(PackSelection::Search));
        assert_eq!(pack_selection(r#"{"mode":"count","n":3}"#), Some(PackSelection::Count(3)));
        assert_eq!(pack_selection(r#"{"mode":"address","k":15}"#), Some(PackSelection::Address(15)));
        for bad in [r#"{"mode":"count","n":17}"#, r#"{"mode":"count","n":0}"#, r#"{"mode":"address","k":16}"#, r#"{"mode":"search","x":1}"#, r#"{"mode":"Private"}"#, "{"] {
            assert_eq!(pack_selection(bad), None, "{bad}");
        }
        assert_eq!(inverter(r#"{"inverter":"uart1-master"}"#), Some("uart1"));
        assert_eq!(inverter(r#"{"inverter":"can","note":"Private wiring"}"#), Some("can"));
        assert_eq!(inverter(r#"{"inverter":"none"}"#), Some("none"));
        for bad in [r#"{"secret":"Private wiring"}"#, r#"{"inverter":"Private"}"#, r#"{"inverter":1}"#, "x"] {
            assert_eq!(inverter(bad), None, "{bad}");
        }
    }

    #[test]
    fn notification_settings_are_read_like_the_apps() {
        let n = |t: &str| notifications(Some(t));
        assert_eq!(n(r#"{"enabled":true,"spread_mv":40,"lost_minutes":3,"text":"Private notification text"}"#), Notifications { enabled: true, spread_mv: 40, lost_minutes: 3 });
        assert_eq!(n(r#"{"enabled":true,"spread_mv":1,"lost_minutes":99999}"#), Notifications { enabled: true, spread_mv: 10, lost_minutes: 1440 }, "clamped");
        assert_eq!(n(r#"{"enabled":true}"#), Notifications { enabled: true, spread_mv: 50, lost_minutes: 5 }, "defaults per field");
        for off in [r#"{"enabled":"yes"}"#, "{", "[]"] {
            assert_eq!(n(off), Notifications { enabled: false, spread_mv: 50, lost_minutes: 5 }, "{off}");
        }
        assert_eq!(notifications(None), Notifications { enabled: false, spread_mv: 50, lost_minutes: 5 });
    }

    #[test]
    fn the_diagnosis_is_read_like_parse_diag_and_keeps_only_numbers() {
        let d = diagnosis(&json!({
            "offsets": { "0": { "inner": 0.01, "outer": 0.02 }, "1": { "inner": -0.01, "outer": { "bus": 0.03, "switch": 0.04 }, "at": 1000 }, "x": { "inner": 1 }, "2": "Private" },
            "zeroAt": 2000, "zeroRefs": { "bus": 53.2, "perPair": { "0": 53.1, "name": 1 } }, "note": "Private diagnosis text",
            "snapshots": [
                { "at": 5000, "point": "bus", "refs": { "bus": 53.2, "perPair": {} }, "rows": { "0": { "current": 10, "outer": 1.5, "inner": 2.5 }, "1": { "current": -4, "inner": 3.0 } } },
                { "at": 4500, "refs": {} },
                { "at": 4000, "point": "switch", "refs": { "perPair": { "0": 53.0 } }, "rows": { "0": { "current": 20, "inner": 1.0 } } },
            ],
        }));
        assert_eq!(d.offsets.len(), 2);
        assert_eq!((d.offsets[0].inner_v, d.offsets[0].bus_v, d.offsets[0].switch_v, d.offsets[0].at), (Some(0.01), Some(0.02), None, None), "a legacy number is the busbar's");
        assert_eq!((d.offsets[1].bus_v, d.offsets[1].switch_v, d.offsets[1].at), (Some(0.03), Some(0.04), Some(1000)));
        assert_eq!(d.zero_refs.unwrap().per_pair, vec![(0, 53.1)]);
        assert_eq!(d.snapshots.iter().map(|s| (s.position, s.point)).collect::<Vec<_>>(), vec![(0, "bus"), (2, "switch")], "a snapshot without a point is left out");
        assert_eq!(d.snapshots[0].rows[1].inner_mohm, Some(3.0), "an inner resistance without an outer reference stays");
        assert_eq!(diagnosis(&json!("Private")), Diagnosis::default());
        assert_eq!(resolution_mohm(3.0).map(|r| (r * 100.0).round() / 100.0), Some(6.67));
        assert_eq!(resolution_mohm(0.0), None);
    }
}
