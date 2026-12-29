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

/// Only numbers, booleans and the schema's enums (`C`, `P`, `linear`); every other string is dropped.
pub fn numeric_only(v: &Value) -> Option<Value> {
    match v {
        Value::Number(_) | Value::Bool(_) => Some(v.clone()),
        Value::String(s) if ["C", "P", "linear"].contains(&s.as_str()) => Some(v.clone()),
        Value::Array(a) => Some(Value::Array(a.iter().filter_map(numeric_only).collect())),
        Value::Object(o) => {
            let m: Map<String, Value> = o.iter().filter_map(|(k, v)| numeric_only(v).map(|v| (k.clone(), v))).collect();
            Some(Value::Object(m))
        }
        _ => None,
    }
}

/// The datasheet values of a model: capacity, voltage, current (rates with basis), temperature, the charge derating
/// table, and which values are verified (flags only).
pub fn sheet(c: &Value) -> Value {
    let mut out = Map::new();
    for k in ["capacity", "voltage", "current", "temperature", "charge_derating"] {
        if let Some(v) = c.get(k).and_then(numeric_only) {
            out.insert(k.into(), v);
        }
    }
    if let Some(p) = c.get("provenance").and_then(Value::as_object) {
        // keys are the schema's dotted value paths; anything else is left out
        let known = |k: &str| k.split('.').all(|p| p.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')) && k.len() <= 64;
        let flags: Map<String, Value> = p.iter().filter(|(k, _)| known(k)).filter_map(|(k, v)| v.get("verified").and_then(Value::as_bool).map(|b| (k.clone(), Value::Bool(b)))).collect();
        out.insert("verified".into(), Value::Object(flags));
    }
    Value::Object(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn user_models_keep_numbers_only() {
        let c = json!({ "id": "my", "manufacturer": "Private maker", "capacity": { "nominal_ah": 100 }, "current": { "standard_charge": { "value": 0.5, "basis": "C" } },
            "provenance": { "capacity.nominal_ah": { "verified": true, "note": "secret note" }, "Weird Key!": { "verified": true } }, "notes": "free text" });
        let s = sheet(&c);
        assert_eq!(s, json!({ "capacity": { "nominal_ah": 100 }, "current": { "standard_charge": { "value": 0.5, "basis": "C" } }, "verified": { "capacity.nominal_ah": true } }));
        assert_eq!(type_label("my", &bundled_ids(), &[c]), "User model 1");
        assert_eq!(type_label("nope", &[], &[]), "unknown");
        assert!(bundled_ids().len() > 3);
    }
}
