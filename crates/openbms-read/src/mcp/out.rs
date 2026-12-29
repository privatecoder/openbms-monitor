//! Result shaping: units in field names, rounding (mV integers, V 3 decimals, A and Ah 2, °C and % 1), local times,
//! and the size caps of one response.

use chrono::{Local, SecondsFormat, TimeZone};
use serde_json::{json, Value};

/// About 80 KB of compact JSON and 20 000 numbers per response.
pub const MAX_BYTES: usize = 80 * 1024;
pub const MAX_NUMBERS: usize = 20_000;

fn round(x: f64, digits: i32) -> f64 {
    let f = 10f64.powi(digits);
    (x * f).round() / f
}

/// Stored scaled integers to output units.
pub fn a(ma: Option<i64>) -> Value {
    ma.map_or(Value::Null, |v| json!(round(v as f64 / 1000.0, 2)))
}
pub fn pct_permille(p: Option<i64>) -> Value {
    p.map_or(Value::Null, |v| json!(round(v as f64 / 10.0, 1)))
}
pub fn v_10mv(v: Option<i64>) -> Value {
    v.map_or(Value::Null, |v| json!(round(v as f64 / 100.0, 3)))
}
pub fn ah_10mah(v: Option<i64>) -> Value {
    v.map_or(Value::Null, |v| json!(round(v as f64 / 100.0, 2)))
}
pub fn v_mv(v: Option<i64>) -> Value {
    v.map_or(Value::Null, |v| json!(round(v as f64 / 1000.0, 3)))
}
pub fn c_dc(v: Option<i64>) -> Value {
    v.map_or(Value::Null, |v| json!(round(v as f64 / 10.0, 1)))
}
pub fn int(v: Option<i64>) -> Value {
    v.map_or(Value::Null, |v| json!(v))
}

/// Floats already in output units.
pub fn f(v: Option<f64>, digits: i32) -> Value {
    v.filter(|x| x.is_finite()).map_or(Value::Null, |v| json!(round(v, digits)))
}
pub fn mv_f(v: Option<f64>) -> Value {
    v.filter(|x| x.is_finite()).map_or(Value::Null, |v| json!(v.round() as i64))
}

/// Local RFC 3339 time.
pub fn t(ms: i64) -> Value {
    Local.timestamp_millis_opt(ms).single().map_or(Value::Null, |d| json!(d.to_rfc3339_opts(SecondsFormat::AutoSi, false)))
}
pub fn t_opt(ms: Option<i64>) -> Value {
    ms.map_or(Value::Null, t)
}

/// The process's UTC offset now (the client's zone, inherited).
pub fn time_zone() -> String {
    Local::now().format("UTC%:z").to_string()
}

/// Parse an RFC 3339 input time to ms.
pub fn parse_t(s: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(s).ok().map(|d| d.timestamp_millis())
}

/// Bit numbers set in a balancing mask, as 1-based cell numbers.
pub fn cells_of(mask: Option<i64>) -> Value {
    mask.map_or(Value::Null, |m| json!((0..48).filter(|b| m >> b & 1 == 1).map(|b| b + 1).collect::<Vec<i64>>()))
}

/// Bytes and numbers a value adds to a response.
pub fn cost(v: &Value) -> (usize, usize) {
    fn numbers(v: &Value) -> usize {
        match v {
            Value::Number(_) => 1,
            Value::Array(a) => a.iter().map(numbers).sum(),
            Value::Object(o) => o.values().map(numbers).sum(),
            _ => 0,
        }
    }
    (serde_json::to_string(v).map_or(usize::MAX, |s| s.len()), numbers(v))
}

/// Adds items while they fit, leaving room for the response's frame (`reserve` bytes).
pub struct Budget {
    bytes: usize,
    numbers: usize,
}

impl Budget {
    pub fn new(reserve: usize) -> Self {
        Budget { bytes: MAX_BYTES.saturating_sub(reserve), numbers: MAX_NUMBERS }
    }
    /// Whether `v` still fits; if so it is counted.
    pub fn take(&mut self, v: &Value) -> bool {
        let (b, n) = cost(v);
        if b > self.bytes || n > self.numbers {
            return false;
        }
        self.bytes -= b;
        self.numbers -= n;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn units_and_rounding() {
        assert_eq!(a(Some(-12_345)), json!(-12.35));
        assert_eq!(pct_permille(Some(503)), json!(50.3));
        assert_eq!(v_10mv(Some(5321)), json!(53.21));
        assert_eq!(v_mv(Some(3312)), json!(3.312));
        assert_eq!(c_dc(Some(-15)), json!(-1.5));
        assert_eq!(mv_f(Some(12.6)), json!(13));
        assert_eq!(a(None), Value::Null);
        assert_eq!(cells_of(Some(0b101)), json!([1, 3]));
        assert_eq!(parse_t("1970-01-01T00:00:01Z"), Some(1000));
        assert!(t(0).as_str().unwrap().starts_with("19"));
    }

    #[test]
    fn the_budget_stops_before_the_cap() {
        let mut b = Budget::new(0);
        let item = json!({ "v": vec![1; 1000] });
        let mut n = 0;
        while b.take(&item) {
            n += 1;
        }
        assert_eq!(n, 20, "20 000 numbers");
    }
}
