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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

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
