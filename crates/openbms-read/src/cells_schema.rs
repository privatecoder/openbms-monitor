//! Whether the app would take a user cell file (`cells/validate.ts` `dbErrors`): the JSON Schema of the bundled
//! database (`data/schema/cells.schema.json`, draft 2020-12 as Ajv checks it with formats), then duplicate ids, then the
//! band order. Only the keywords that schema uses are interpreted; an unknown keyword, pattern or format refuses the
//! file. Shared vectors (`derive/vectors.rs`) hold this verdict against `dbErrors`.

use serde_json::Value;

const SCHEMA: &str = include_str!("../../../data/schema/cells.schema.json");

/// `dbErrors(data).length === 0`.
pub fn db_ok(data: &Value) -> bool {
    let Ok(schema) = serde_json::from_str::<Value>(SCHEMA) else { return false };
    if !valid(&schema, &schema, data) {
        return false;
    }
    let Some(cells) = data.as_array() else { return false };
    let mut ids = std::collections::BTreeSet::new();
    if !cells.iter().all(|c| c["id"].as_str().is_some_and(|id| ids.insert(id))) {
        return false;
    }
    let ordered = |p: &Value, lo: &str, hi: &str| !matches!((p[lo].as_f64(), p[hi].as_f64()), (Some(a), Some(b)) if a > b);
    cells.iter().all(|c| c["charge_derating"]["points"].as_array().is_none_or(|ps| ps.iter().all(|p| ordered(p, "temp_min_c", "temp_max_c") && ordered(p, "soc_min_pct", "soc_max_pct"))))
}

fn num(v: &Value) -> Option<f64> {
    v.as_f64()
}

fn type_ok(t: &str, v: &Value) -> bool {
    match t {
        "array" => v.is_array(),
        "object" => v.is_object(),
        "string" => v.is_string(),
        "boolean" => v.is_boolean(),
        "number" => v.is_number(),
        // JSON has no integer type: 2.0 is one (as in JavaScript)
        "integer" => v.as_f64().is_some_and(|x| x.fract() == 0.0),
        "null" => v.is_null(),
        _ => false,
    }
}

/// Numbers compare by value (JSON 1 and 1.0 are the same), everything else structurally.
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        (Value::Array(x), Value::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(p, q)| same(p, q)),
        (Value::Object(x), Value::Object(y)) => x.len() == y.len() && x.iter().all(|(k, p)| y.get(k).is_some_and(|q| same(p, q))),
        _ => a == b,
    }
}

/// The two patterns of the schema, without a regex engine.
fn pattern_ok(p: &str, s: &str) -> Option<bool> {
    match p {
        "^[a-z0-9][a-z0-9-]*$" => {
            let mut c = s.chars();
            Some(c.next().is_some_and(|f| f.is_ascii_lowercase() || f.is_ascii_digit()) && c.all(|x| x.is_ascii_lowercase() || x.is_ascii_digit() || x == '-'))
        }
        "^[0-9a-f]{64}$" => Some(s.len() == 64 && s.chars().all(|x| x.is_ascii_digit() || ('a'..='f').contains(&x))),
        _ => None,
    }
}

/// ajv-formats `date` (full-date with a real day) and `uri` (a scheme, then no whitespace or characters RFC 3986
/// excludes, percent escapes complete).
fn format_ok(f: &str, s: &str) -> Option<bool> {
    match f {
        "date" => {
            let b = s.as_bytes();
            if b.len() != 10 || b[4] != b'-' || b[7] != b'-' || !s.chars().enumerate().all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit()) {
                return Some(false);
            }
            let (y, m, d): (u32, u32, u32) = (s[0..4].parse().ok()?, s[5..7].parse().ok()?, s[8..10].parse().ok()?);
            let leap = y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
            let days = [31, if leap { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
            Some((1..=12).contains(&m) && d >= 1 && d <= days[(m - 1) as usize])
        }
        "uri" => {
            let Some((scheme, rest)) = s.split_once(':') else { return Some(false) };
            let scheme_ok = scheme.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) && scheme.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c));
            let chars_ok = rest.chars().all(|c| c.is_ascii() && !c.is_ascii_control() && !" \"<>\\^`{|}".contains(c));
            let bytes = rest.as_bytes();
            let escapes_ok = bytes.iter().enumerate().all(|(i, b)| *b != b'%' || (bytes.get(i + 1).is_some_and(u8::is_ascii_hexdigit) && bytes.get(i + 2).is_some_and(u8::is_ascii_hexdigit)));
            Some(scheme_ok && chars_ok && escapes_ok)
        }
        _ => None,
    }
}

fn resolve<'a>(root: &'a Value, r: &str) -> Option<&'a Value> {
    let name = r.strip_prefix("#/$defs/")?;
    root["$defs"].get(name)
}

/// `v` against `s` (a schema of `root`).
fn valid(root: &Value, s: &Value, v: &Value) -> bool {
    let Some(o) = s.as_object() else { return s.as_bool().unwrap_or(false) };
    for (k, x) in o {
        let ok = match k.as_str() {
            // annotations
            "$schema" | "$id" | "title" | "description" | "$defs" => true,
            "$ref" => x.as_str().and_then(|r| resolve(root, r)).is_some_and(|t| valid(root, t, v)),
            "type" => x.as_str().is_some_and(|t| type_ok(t, v)),
            "enum" => x.as_array().is_some_and(|a| a.iter().any(|e| same(e, v))),
            "const" => same(x, v),
            "minimum" => num(v).is_none_or(|n| num(x).is_some_and(|m| n >= m)),
            "maximum" => num(v).is_none_or(|n| num(x).is_some_and(|m| n <= m)),
            "exclusiveMinimum" => num(v).is_none_or(|n| num(x).is_some_and(|m| n > m)),
            "minItems" => v.as_array().is_none_or(|a| x.as_u64().is_some_and(|m| a.len() as u64 >= m)),
            "pattern" => match v.as_str() {
                Some(t) => x.as_str().and_then(|p| pattern_ok(p, t)).unwrap_or(false),
                None => true,
            },
            "format" => match v.as_str() {
                Some(t) => x.as_str().and_then(|f| format_ok(f, t)).unwrap_or(false),
                None => true,
            },
            "items" => v.as_array().is_none_or(|a| a.iter().all(|e| valid(root, x, e))),
            "required" => v.as_object().is_none_or(|m| x.as_array().is_some_and(|r| r.iter().all(|k| k.as_str().is_some_and(|k| m.contains_key(k))))),
            "properties" => v.as_object().is_none_or(|m| m.iter().all(|(k, e)| x.get(k).is_none_or(|ps| valid(root, ps, e)))),
            "additionalProperties" => v.as_object().is_none_or(|m| {
                let props = o.get("properties").and_then(Value::as_object);
                m.iter().filter(|(k, _)| !props.is_some_and(|p| p.contains_key(*k))).all(|(_, e)| valid(root, x, e))
            }),
            "oneOf" => x.as_array().is_some_and(|a| a.iter().filter(|s| valid(root, s, v)).count() == 1),
            "anyOf" => x.as_array().is_some_and(|a| a.iter().any(|s| valid(root, s, v))),
            "not" => !valid(root, x, v),
            // a keyword this interpreter does not know: refused rather than guessed
            _ => false,
        };
        if !ok {
            return false;
        }
    }
    true
}
