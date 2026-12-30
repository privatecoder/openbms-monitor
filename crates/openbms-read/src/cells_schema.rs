//! Whether the app would take a user cell file (`cells/validate.ts` `dbErrors`): the JSON Schema of the bundled
//! database (`data/schema/cells.schema.json`, draft 2020-12 as Ajv checks it with formats), then duplicate ids, then the
//! band order. Only the keywords that schema uses are interpreted; an unknown keyword, pattern or format refuses the
//! file. Shared vectors (`derive/vectors.rs`) hold this verdict against `dbErrors`.

use serde_json::Value;

const SCHEMA: &str = include_str!("../../../data/schema/cells.schema.json");

/// `dbErrors(data).length === 0`.
pub fn db_ok(data: &Value) -> bool {
    let Ok(schema) = serde_json::from_str::<Value>(SCHEMA) else { return false };
    if !valid(&schema, data) {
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
            Some(scheme_ok && chars_ok && escapes_ok && uri_parts(rest))
        }
        _ => None,
    }
}

/// ajv-formats requires a nonempty hierarchical part. A bracketed IP literal can occur only
/// in the authority (its URI expression accepts one or two leading slashes).
fn uri_parts(rest: &str) -> bool {
    if rest.starts_with(['?', '#']) || rest.is_empty() || rest.matches('#').count() > 1 {
        return false;
    }
    if !rest.contains(['[', ']']) {
        return true;
    }
    let Some(tail) = rest.strip_prefix("//").or_else(|| rest.strip_prefix('/')) else { return false };
    let end = tail.find(['/', '?', '#']).unwrap_or(tail.len());
    let (authority, path) = tail.split_at(end);
    if path.contains(['[', ']']) {
        return false;
    }
    let host = match authority.split_once('@') {
        Some((user, host)) if !user.contains(['[', ']']) => host,
        Some(_) => return false,
        None => authority,
    };
    let Some((ip, port)) = host.strip_prefix('[').and_then(|h| h.split_once(']')) else { return false };
    if !port.is_empty() && !port.strip_prefix(':').is_some_and(|p| p.bytes().all(|c| c.is_ascii_digit())) {
        return false;
    }
    if let Some(version) = ip.strip_prefix(['v', 'V']) {
        return version.split_once('.').is_some_and(|(v, addr)| {
            !v.is_empty() && v.bytes().all(|b| b.is_ascii_hexdigit()) && !addr.is_empty() && !addr.contains(['%', '[', ']', '@'])
        });
    }
    // IPv6 with a dotted IPv4 tail. Ajv also accepts zero-padded decimal octets.
    if let Some((prefix, tail)) = ip.rsplit_once(':').filter(|(_, t)| t.contains('.')) {
        let octets: Option<Vec<_>> = tail.split('.').map(|s| {
            if s.len() > 3 || !s.bytes().all(|c| c.is_ascii_digit()) { return None }
            s.parse::<u8>().ok().map(|n| n.to_string())
        }).collect();
        return octets.is_some_and(|o| o.len() == 4 && format!("{prefix}:{}", o.join(".")).parse::<std::net::Ipv6Addr>().is_ok());
    }
    ip.parse::<std::net::Ipv6Addr>().is_ok()
}

fn resolve<'a>(root: &'a Value, r: &str) -> Option<&'a Value> {
    let name = r.strip_prefix("#/$defs/")?;
    root["$defs"].get(name)
}

/// Inspect the whole schema before evaluating any data. A mismatch inside "not", or an
/// unvisited branch of a union or optional property, must never hide unsupported syntax.
fn supported(root: &Value, schema: &Value) -> bool {
    let Some(o) = schema.as_object() else { return schema.is_boolean() };
    let child = |s: &Value| supported(root, s);
    o.iter().all(|(k, x)| match k.as_str() {
        "$schema" | "$id" | "title" | "description" => x.is_string(),
        "$ref" => x.as_str().and_then(|r| resolve(root, r)).is_some(),
        "$defs" | "properties" => x.as_object().is_some_and(|a| a.values().all(child)),
        "additionalProperties" | "items" | "not" => child(x),
        "oneOf" | "anyOf" => x.as_array().is_some_and(|a| !a.is_empty() && a.iter().all(child)),
        "type" => matches!(x.as_str(), Some("array" | "object" | "string" | "boolean" | "number" | "integer" | "null")),
        "pattern" => x.as_str().and_then(|p| pattern_ok(p, "")).is_some(),
        "format" => x.as_str().and_then(|f| format_ok(f, "")).is_some(),
        "required" => x.as_array().is_some_and(|a| a.iter().all(Value::is_string)),
        "enum" => x.is_array(),
        "const" => true,
        "minimum" | "maximum" | "exclusiveMinimum" => x.is_number(),
        "minItems" => x.is_u64(),
        _ => false,
    })
}

fn valid(root: &Value, v: &Value) -> bool {
    supported(root, root) && matches_schema(root, root, v)
}

/// `v` against `s` (a schema of `root`).
fn matches_schema(root: &Value, s: &Value, v: &Value) -> bool {
    let Some(o) = s.as_object() else { return s.as_bool().unwrap_or(false) };
    for (k, x) in o {
        let ok = match k.as_str() {
            // annotations
            "$schema" | "$id" | "title" | "description" | "$defs" => true,
            "$ref" => x.as_str().and_then(|r| resolve(root, r)).is_some_and(|t| matches_schema(root, t, v)),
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
            "items" => v.as_array().is_none_or(|a| a.iter().all(|e| matches_schema(root, x, e))),
            "required" => v.as_object().is_none_or(|m| x.as_array().is_some_and(|r| r.iter().all(|k| k.as_str().is_some_and(|k| m.contains_key(k))))),
            "properties" => v.as_object().is_none_or(|m| m.iter().all(|(k, e)| x.get(k).is_none_or(|ps| matches_schema(root, ps, e)))),
            "additionalProperties" => v.as_object().is_none_or(|m| {
                let props = o.get("properties").and_then(Value::as_object);
                m.iter().filter(|(k, _)| !props.is_some_and(|p| p.contains_key(*k))).all(|(_, e)| matches_schema(root, x, e))
            }),
            "oneOf" => x.as_array().is_some_and(|a| a.iter().filter(|s| matches_schema(root, s, v)).count() == 1),
            "anyOf" => x.as_array().is_some_and(|a| a.iter().any(|s| matches_schema(root, s, v))),
            "not" => !matches_schema(root, x, v),
            // a keyword this interpreter does not know: refused rather than guessed
            _ => false,
        };
        if !ok {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn cell_uri_formats() {
        let cases: Vec<(String, bool)> = serde_json::from_str(include_str!("../tests/cell-uris.json")).unwrap();
        let mismatches: Vec<_> = cases.iter().filter(|(s, ok)| format_ok("uri", s) != Some(*ok)).collect();
        assert!(mismatches.is_empty(), "{mismatches:?}");
    }

    #[test]
    fn unsupported_schema_always_refuses() {
        for s in [
            json!({"not":{"unsupported": true}}),
            json!({"properties":{"absent":{"format":"unknown"}}}),
            json!({"anyOf":[true, {"pattern":"unsupported"}]}),
            json!({"$defs":{"unused":{"$ref":"#/missing"}}}),
            json!({"oneOf":[true, {"type":"future"}]}),
        ] {
            assert!(!valid(&s, &json!({})), "{s}");
        }
    }
}
