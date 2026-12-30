//! Cell models: the bundled database (`data/cells/cells.json`, trusted, part of the repo) and the user's own
//! (`cells.user.json`), of which only numbers and known enums are returned, under a neutral label.

use crate::db::DataRoot;
use serde_json::{Map, Value};

const BUNDLED: &str = include_str!("../../../data/cells/cells.json");
const MAX_USER_BYTES: u64 = 4 * 1024 * 1024;

pub fn bundled() -> Vec<Value> {
    serde_json::from_str::<Vec<Value>>(BUNDLED).unwrap_or_default()
}

pub fn bundled_ids() -> Vec<String> {
    bundled().iter().filter_map(|c| c["id"].as_str().map(str::to_string)).collect()
}

/// The user's models in file order (their position gives `User model <n>`).
pub fn user(root: Option<&DataRoot>) -> Vec<Value> {
    root.and_then(|r| r.read_small(crate::schema::USER_CELLS_FILE, MAX_USER_BYTES))
        .and_then(|b| serde_json::from_slice::<Vec<Value>>(&b).ok())
        .unwrap_or_default()
}

/// The user's models as the app's database takes them (`cells/store.ts`): the whole file only when it passes the app's
/// checks the reader can make (a list of entries with a string id, no id twice, no derating band whose start lies above
/// its end); otherwise none, as the app then works with the bundled models alone. The full JSON Schema is not evaluated
/// here; only numbers are ever read from an entry.
pub fn user_valid(root: Option<&DataRoot>) -> Vec<Value> {
    let list = user(root);
    let mut ids = std::collections::BTreeSet::new();
    let band_ok = |p: &Value, lo: &str, hi: &str| !matches!((p[lo].as_f64(), p[hi].as_f64()), (Some(a), Some(b)) if a > b);
    let ok = list.iter().all(|c| {
        c.is_object()
            && c["id"].as_str().is_some_and(|id| ids.insert(id.to_string()))
            && c["charge_derating"]["points"].as_array().is_none_or(|ps| ps.iter().all(|p| band_ok(p, "temp_min_c", "temp_max_c") && band_ok(p, "soc_min_pct", "soc_max_pct")))
    });
    if ok { list } else { vec![] }
}

/// A place's stored cell type as shown: the bundled id, `User model <n>`, or `unknown`.
pub fn type_label(id: &str, bundled: &[String], user: &[Value]) -> String {
    if bundled.iter().any(|b| b == id) {
        return id.to_string();
    }
    match user.iter().position(|u| u["id"].as_str() == Some(id)) {
        Some(i) => crate::sanitize::user_model_label(i + 1),
        None => "unknown".into(),
    }
}

/// The schema's numeric fields per section (`data/schema/cells.schema.json`); nothing else is ever returned.
const NUMBERS: &[(&str, &[&str])] = &[
    ("capacity", &["nominal_ah", "minimum_ah", "nominal_energy_wh"]),
    ("voltage", &["nominal_v", "charge_cutoff_v", "discharge_cutoff_v", "discharge_cutoff_low_temp_v", "operating_min_v", "operating_max_v", "storage_v"]),
    ("current", &["max_continuous_charge_a", "max_continuous_discharge_a"]),
    ("temperature", &["charge_min_c", "charge_max_c", "discharge_min_c", "discharge_max_c", "storage_min_c", "storage_max_c"]),
];
/// The rates (`{value, basis}`) of the current section.
const RATES: &[&str] = &["standard_charge", "standard_discharge", "pulse_charge", "pulse_discharge"];
const POINT: &[&str] = &["temp_c", "temp_min_c", "temp_max_c", "soc_min_pct", "soc_max_pct", "value"];
// No table is cut: the response budget decides how many complete models fit (the longest bundled table has 156).

fn num(v: Option<&Value>) -> Option<Value> {
    v.filter(|x| x.is_number() && x.as_f64().is_some_and(f64::is_finite)).cloned()
}

fn basis(v: Option<&Value>) -> Option<Value> {
    v.and_then(Value::as_str).filter(|b| *b == "C" || *b == "P").map(|b| Value::String(b.into()))
}

/// Every verification path the schema defines (`section.field`, `charge_derating`).
fn verified_paths() -> Vec<String> {
    let mut out: Vec<String> = NUMBERS.iter().flat_map(|(s, fs)| fs.iter().map(move |f| format!("{s}.{f}"))).collect();
    out.extend(RATES.iter().map(|r| format!("current.{r}")));
    out.push("charge_derating".into());
    out
}

/// The datasheet values of a model, projected onto the schema's fields only: capacity, voltage, current (with rates
/// and their basis), temperature, the charge derating table, and which values are verified (flags only). Unknown keys,
/// strings and wrong shapes are left out at every level.
pub fn sheet(c: &Value) -> Value {
    let mut out = Map::new();
    for (section, fields) in NUMBERS {
        let src = &c[*section];
        let mut m: Map<String, Value> = fields.iter().filter_map(|f| num(src.get(*f)).map(|v| (f.to_string(), v))).collect();
        if *section == "current" {
            for r in RATES {
                if let (Some(v), Some(b)) = (num(src[*r].get("value")), basis(src[*r].get("basis"))) {
                    m.insert(r.to_string(), serde_json::json!({ "value": v, "basis": b }));
                }
            }
        }
        if !m.is_empty() {
            out.insert(section.to_string(), Value::Object(m));
        }
    }
    let d = &c["charge_derating"];
    if let (Some(b), Some(points)) = (basis(d.get("basis")), d.get("points").and_then(Value::as_array)) {
        let pts: Vec<Value> = points
            .iter()
            .map(|p| Value::Object(POINT.iter().filter_map(|k| num(p.get(*k)).map(|v| (k.to_string(), v))).collect()))
            .collect();
        let mut m = Map::new();
        m.insert("basis".into(), b);
        if d.get("interpolation").and_then(Value::as_str) == Some("linear") {
            m.insert("interpolation".into(), Value::String("linear".into()));
        }
        m.insert("points".into(), Value::Array(pts));
        out.insert("charge_derating".into(), Value::Object(m));
    }
    if let Some(p) = c.get("provenance").and_then(Value::as_object) {
        let flags: Map<String, Value> =
            verified_paths().into_iter().filter_map(|k| p.get(&k).and_then(|v| v.get("verified")).and_then(Value::as_bool).map(|b| (k, Value::Bool(b)))).collect();
        out.insert("verified".into(), Value::Object(flags));
    }
    Value::Object(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Every bundled derating table comes back complete, its last row included.
    #[test]
    fn bundled_derating_tables_stay_complete() {
        for c in bundled() {
            let Some(points) = c["charge_derating"]["points"].as_array() else { continue };
            let s = sheet(&c);
            let got = s["charge_derating"]["points"].as_array().unwrap();
            assert_eq!(got.len(), points.len(), "{}", c["id"]);
            assert_eq!(got.last().unwrap()["value"], points.last().unwrap()["value"], "{}", c["id"]);
        }
        assert!(bundled().iter().any(|c| c["charge_derating"]["points"].as_array().is_some_and(|p| p.len() > 64)), "the long tables are covered");
    }

    #[test]
    fn user_models_keep_numbers_only() {
        let c = json!({ "id": "my", "manufacturer": "Private maker", "capacity": { "nominal_ah": 100 }, "current": { "standard_charge": { "value": 0.5, "basis": "C" } },
            "provenance": { "capacity.nominal_ah": { "verified": true, "note": "secret note" }, "Weird Key!": { "verified": true } }, "notes": "free text" });
        let s = sheet(&c);
        assert_eq!(s, json!({ "capacity": { "nominal_ah": 100 }, "current": { "standard_charge": { "value": 0.5, "basis": "C" } }, "verified": { "capacity.nominal_ah": true } }));
        // a private label as a key with a number, unknown paths and odd shapes all disappear
        let c2 = json!({ "capacity": { "nominal_ah": 50, "Private label": 3 }, "Private section": { "x": 1 }, "voltage": { "nominal_v": "3.2" },
            "charge_derating": { "basis": "C", "points": [{ "temp_c": 25, "value": 1, "Private": 2 }], "Private": 1 },
            "provenance": { "lowercase private note": { "verified": true }, "capacity.nominal_ah": { "verified": false } } });
        let s = sheet(&c2);
        assert_eq!(s, json!({ "capacity": { "nominal_ah": 50 }, "charge_derating": { "basis": "C", "points": [{ "temp_c": 25, "value": 1 }] }, "verified": { "capacity.nominal_ah": false } }));
        assert_eq!(type_label("my", &bundled_ids(), &[c]), "User model 1");
        assert_eq!(type_label("nope", &[], &[]), "unknown");
        assert!(bundled_ids().len() > 3);
    }
}
