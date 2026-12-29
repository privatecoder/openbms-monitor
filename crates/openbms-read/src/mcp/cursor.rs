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

    /// The cursor of a continued call, checked against this call: same tool, installation, scope and filters, and a key
    /// of the tool's shape (`keys`: how many numbers). Each tool checks the values' bounds itself.
    pub fn resume(arg: Option<&str>, tool: &str, inst: &str, scope: u64, filter: u64, keys: std::ops::RangeInclusive<usize>) -> Res<Option<Cursor>> {
        let Some(s) = arg else { return Ok(None) };
        let c = Cursor::decode(s)?;
        if c.tool != tool || c.inst != inst || c.filter != filter {
            return Err(Fail::arg("cursor"));
        }
        if c.scope != scope {
            // the scope changed since the first page: start again
            return Err(Fail::new(crate::error::Code::UnknownInstallation, 50));
        }
        if !keys.contains(&c.key.len()) || c.hwm < 0 {
            return Err(Fail::arg("cursor"));
        }
        Ok(Some(c))
    }
}

/// A day-paged continuation (`daily_summary`, `health_report`): the resolved period and pack selection are pinned in
/// the cursor, so a later call (after midnight, after a new pack appeared) continues the same pages; the position is
/// a day boundary (ms) and a pack offset, both checked against the pinned values.
#[derive(Debug, Clone, PartialEq)]
pub struct DayPage {
    pub from: i64,
    pub to: i64,
    pub day: i64,
    pub pack_off: usize,
    pub packs: Vec<u8>,
}

impl DayPage {
    pub fn key(&self) -> Vec<i64> {
        let mut k = vec![self.from, self.to, self.day, self.pack_off as i64];
        k.extend(self.packs.iter().map(|p| *p as i64));
        k
    }

    /// The pinned page of a cursor; any value out of shape or bounds is a field error.
    pub fn of(c: &Cursor, days: impl Fn(i64, i64) -> Vec<i64>, max_span: i64) -> Res<DayPage> {
        let bad = || Fail::arg("cursor");
        let (from, to, day, off) = (c.key[0], c.key[1], c.key[2], c.key[3]);
        if to <= from || to - from > max_span {
            return Err(bad());
        }
        let packs: Vec<u8> = c.key[4..].iter().map(|p| u8::try_from(*p).ok().filter(|p| *p <= openbms_proto::address::DIP_MAX)).collect::<Option<_>>().ok_or_else(bad)?;
        let off = usize::try_from(off).ok().filter(|o| *o < packs.len().max(1)).ok_or_else(bad)?;
        if !days(from, to).contains(&day) {
            return Err(bad());
        }
        Ok(DayPage { from, to, day, pack_off: off, packs })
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
        assert_eq!(Cursor::resume(Some(&s), "events", "a", 7, 9, 2..=2).unwrap(), Some(c));
        assert_eq!(Cursor::resume(Some(&s), "events", "b", 7, 9, 2..=2).unwrap_err().code, Code::InvalidArgument);
        assert_eq!(Cursor::resume(Some(&s), "events", "a", 7, 1, 2..=2).unwrap_err().code, Code::InvalidArgument);
        assert_eq!(Cursor::resume(Some(&s), "events", "a", 8, 9, 2..=2).unwrap_err().code, Code::UnknownInstallation, "scope narrowed");
        assert_eq!(Cursor::resume(Some("zz"), "events", "a", 7, 9, 2..=2).unwrap_err().code, Code::InvalidArgument);
        assert_eq!(Cursor::resume(None, "events", "a", 7, 9, 2..=2).unwrap(), None);
        // a key of the wrong shape is a field error, never a panic later
        assert_eq!(Cursor::resume(Some(&s), "events", "a", 7, 9, 1..=1).unwrap_err().field, Some("cursor"));
        let neg = Cursor { hwm: -1, key: vec![1, 2], tool: "events".into(), inst: "a".into(), scope: 7, filter: 9 }.encode();
        assert_eq!(Cursor::resume(Some(&neg), "events", "a", 7, 9, 2..=2).unwrap_err().code, Code::InvalidArgument);
    }
}
