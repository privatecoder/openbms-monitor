//! Keyset cursors bind the tool, the installation, the scope fingerprint, a hash of the filters and order, the last key
//! and a high-water mark. A continuation re-checks all of them; rows beyond the high-water mark are not returned (a new
//! query sees them).
//!
//! A cursor is sealed with this process's secret keys: its JSON is masked with a keyed keystream and tagged, so the row
//! ids inside (shared by all installations) cannot be read, and a forged or edited cursor is refused. A cursor of an
//! earlier server process is refused too (start the query again).

use crate::error::{Fail, Res};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::hash::{BuildHasher, Hasher};
use std::sync::OnceLock;

/// Two independent keyed hashers (random keys per process): one for the keystream, one for the tag.
fn keys() -> &'static (std::collections::hash_map::RandomState, std::collections::hash_map::RandomState) {
    static K: OnceLock<(std::collections::hash_map::RandomState, std::collections::hash_map::RandomState)> = OnceLock::new();
    K.get_or_init(|| (Default::default(), Default::default()))
}

fn prf(k: &std::collections::hash_map::RandomState, parts: &[&[u8]]) -> u64 {
    let mut h = k.build_hasher();
    for p in parts {
        h.write_usize(p.len());
        h.write(p);
    }
    h.finish()
}

fn mask(nonce: &[u8], data: &mut [u8]) {
    for (i, chunk) in data.chunks_mut(8).enumerate() {
        let ks = prf(&keys().0, &[nonce, &(i as u64).to_le_bytes()]).to_le_bytes();
        for (b, k) in chunk.iter_mut().zip(ks) {
            *b ^= k;
        }
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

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
    /// nonce (8) ‖ masked JSON ‖ tag (8), as hex.
    pub fn encode(&self) -> String {
        static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let nonce = prf(&keys().1, &[b"nonce", &n.to_le_bytes()]).to_le_bytes();
        let mut body = serde_json::to_vec(self).unwrap_or_default();
        mask(&nonce, &mut body);
        let tag = prf(&keys().1, &[&nonce, &body]).to_le_bytes();
        hex(&[&nonce[..], &body, &tag].concat())
    }

    pub fn decode(s: &str) -> Res<Cursor> {
        let bad = || Fail::arg("cursor");
        if !s.is_ascii() || !s.len().is_multiple_of(2) || s.len() > 2048 || s.len() < 34 {
            return Err(bad());
        }
        let bytes: Vec<u8> = (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok()).collect::<Option<_>>().ok_or_else(bad)?;
        let (nonce, rest) = bytes.split_at(8);
        let (body, tag) = rest.split_at(rest.len() - 8);
        if prf(&keys().1, &[nonce, body]).to_le_bytes() != tag {
            return Err(bad());
        }
        let mut body = body.to_vec();
        mask(nonce, &mut body);
        serde_json::from_slice(&body).map_err(|_| bad())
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

/// Page one and a continuation must accept exactly the same timestamp range.
pub fn day_bounds(from: i64, to: i64) -> Res<()> {
    for (field, t) in [("from", from), ("to", to)] {
        if !(0..=7_258_118_400_000).contains(&t) {
            return Err(Fail::arg(field));
        }
    }
    Ok(())
}

impl DayPage {
    pub fn key(&self) -> Vec<i64> {
        let mut k = vec![self.from, self.to, self.day, self.pack_off as i64];
        k.extend(self.packs.iter().map(|p| *p as i64));
        k
    }

    /// The pinned page of a cursor; any value out of shape or bounds, or not matching the explicit arguments of the
    /// call (`explicit`), is a field error. `clamped`: the pinned period may lie inside the asked one (the health report
    /// clamps it to the recording).
    pub fn of(c: &Cursor, days: impl Fn(i64, i64) -> Vec<i64>, max_span: i64, explicit: &Explicit, clamped: bool) -> Res<DayPage> {
        let bad = || Fail::arg("cursor");
        let (from, to, day, off) = (c.key[0], c.key[1], c.key[2], c.key[3]);
        // plausible times only (1970 … 2200), then a span that cannot overflow
        if day_bounds(from, to).is_err() || to <= from || to.checked_sub(from).is_none_or(|s| s > max_span) {
            return Err(bad());
        }
        let packs: Vec<u8> = c.key[4..].iter().map(|p| u8::try_from(*p).ok().filter(|p| *p <= openbms_proto::address::DIP_MAX)).collect::<Option<_>>().ok_or_else(bad)?;
        // as resolved on page one: ascending, each once
        if packs.windows(2).any(|w| w[0] >= w[1]) {
            return Err(bad());
        }
        let off = usize::try_from(off).ok().filter(|o| *o < packs.len().max(1)).ok_or_else(bad)?;
        let fits = |pinned: i64, asked: Option<i64>, inside: bool| asked.is_none_or(|a| if clamped { inside } else { pinned == a });
        if !fits(from, explicit.from, explicit.from.is_some_and(|a| from >= a)) || !fits(to, explicit.to, explicit.to.is_some_and(|a| to <= a)) {
            return Err(bad());
        }
        if explicit.packs.as_ref().is_some_and(|p| *p != packs) {
            return Err(bad());
        }
        if !days(from, to).contains(&day) {
            return Err(bad());
        }
        Ok(DayPage { from, to, day, pack_off: off, packs })
    }
}

/// The arguments a continuation must agree with (omitted ones were resolved on page one and are pinned).
#[derive(Debug, Default)]
pub struct Explicit {
    pub from: Option<i64>,
    pub to: Option<i64>,
    pub packs: Option<Vec<u8>>,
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
        assert_eq!(Cursor::resume(Some(&s), "events", "a", 7, 9, 2..=2).unwrap(), Some(c.clone()));
        assert_eq!(Cursor::resume(Some(&s), "events", "b", 7, 9, 2..=2).unwrap_err().code, Code::InvalidArgument);
        assert_eq!(Cursor::resume(Some(&s), "events", "a", 7, 1, 2..=2).unwrap_err().code, Code::InvalidArgument);
        assert_eq!(Cursor::resume(Some(&s), "events", "a", 8, 9, 2..=2).unwrap_err().code, Code::UnknownInstallation, "scope narrowed");
        assert_eq!(Cursor::resume(Some("zz"), "events", "a", 7, 9, 2..=2).unwrap_err().code, Code::InvalidArgument);
        // sealed: the ids inside are not readable and one changed byte is refused
        assert!(!s.contains(&hex(b"events")));
        let mut flipped = s.clone().into_bytes();
        flipped[20] = if flipped[20] == b'0' { b'1' } else { b'0' };
        assert_eq!(Cursor::decode(std::str::from_utf8(&flipped).unwrap()).unwrap_err().field, Some("cursor"));
        let plain = hex(&serde_json::to_vec(&c).unwrap());
        assert!(Cursor::decode(&plain).is_err(), "an unsealed cursor is refused");
        assert_eq!(Cursor::resume(None, "events", "a", 7, 9, 2..=2).unwrap(), None);
        // a key of the wrong shape is a field error, never a panic later
        assert_eq!(Cursor::resume(Some(&s), "events", "a", 7, 9, 1..=1).unwrap_err().field, Some("cursor"));
        let neg = Cursor { hwm: -1, key: vec![1, 2], tool: "events".into(), inst: "a".into(), scope: 7, filter: 9 }.encode();
        assert_eq!(Cursor::resume(Some(&neg), "events", "a", 7, 9, 2..=2).unwrap_err().code, Code::InvalidArgument);
    }
}
