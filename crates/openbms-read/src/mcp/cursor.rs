//! Keyset cursors: opaque hex of a small JSON object that binds the tool, the installation, the scope fingerprint, a
//! hash of the filters and order, the last key and a high-water mark. A continuation re-checks all of them; rows beyond
//! the high-water mark are not returned (a new query sees them).

use crate::error::{Fail, Res};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Cursor {
    pub tool: String,
    pub inst: String,
    pub scope: u64,
    pub filter: u64,
    /// the last key returned (tool-specific numbers)
    pub key: Vec<i64>,
    pub hwm: i64,
}

impl Cursor {
    pub fn encode(&self) -> String {
        serde_json::to_vec(self).unwrap_or_default().iter().map(|b| format!("{b:02x}")).collect()
    }

    pub fn decode(s: &str) -> Res<Cursor> {
        let bad = || Fail::arg("cursor");
        if !s.is_ascii() || !s.len().is_multiple_of(2) || s.len() > 2048 {
            return Err(bad());
        }
        let bytes: Option<Vec<u8>> = (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok()).collect();
        serde_json::from_slice(&bytes.ok_or_else(bad)?).map_err(|_| bad())
    }

    /// The cursor of a continued call, checked against this call: same tool, installation, scope and filters.
    pub fn resume(arg: Option<&str>, tool: &str, inst: &str, scope: u64, filter: u64) -> Res<Option<Cursor>> {
        let Some(s) = arg else { return Ok(None) };
        let c = Cursor::decode(s)?;
        if c.tool != tool || c.inst != inst || c.filter != filter {
            return Err(Fail::arg("cursor"));
        }
        if c.scope != scope {
            // the scope changed since the first page: start again
            return Err(Fail::new(crate::error::Code::UnknownInstallation, 50));
        }
        Ok(Some(c))
    }
}

/// A stable hash of a tool's filter arguments (cursor and limit excluded).
pub fn filter_hash(args: &Value, keys: &[&str]) -> u64 {
    let parts: Vec<String> = keys.iter().map(|k| args.get(*k).map_or(String::new(), |v| v.to_string())).collect();
    crate::policy::fnv(parts.join("\u{1f}").as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::Code;

    #[test]
    fn a_cursor_is_bound_to_its_call() {
        let c = Cursor { tool: "events".into(), inst: "a".into(), scope: 7, filter: 9, key: vec![1, 2], hwm: 3 };
        let s = c.encode();
        assert_eq!(Cursor::resume(Some(&s), "events", "a", 7, 9).unwrap(), Some(c));
        assert_eq!(Cursor::resume(Some(&s), "events", "b", 7, 9).unwrap_err().code, Code::InvalidArgument);
        assert_eq!(Cursor::resume(Some(&s), "events", "a", 7, 1).unwrap_err().code, Code::InvalidArgument);
        assert_eq!(Cursor::resume(Some(&s), "events", "a", 8, 9).unwrap_err().code, Code::UnknownInstallation, "scope narrowed");
        assert_eq!(Cursor::resume(Some("zz"), "events", "a", 7, 9).unwrap_err().code, Code::InvalidArgument);
        assert_eq!(Cursor::resume(None, "events", "a", 7, 9).unwrap(), None);
    }
}
