//! The user's consent: `ai-access.json` in the data folder, written only by the app (atomically).
//!
//! `{ "version": 1, "enabled": true, "scope": "all" | { "installations": [<id>, …] }, "full_serials": false, "sql": false }`
//!
//! A missing, unreadable, unknown or invalid file means access is off; a newer version asks for a restart of the MCP
//! client. The policy is read at admission and again before a result is published.

use crate::db::DataRoot;
use crate::error::{Code, Fail, Res};
use crate::schema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub const VERSION: u32 = 1;
const MAX_BYTES: u64 = 64 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Scope {
    /// every installation (archived ones too) and „Nur ansehen“ in the live state
    All(AllTag),
    /// only these; an empty list allows none
    Only { installations: BTreeSet<String> },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AllTag {
    All,
}

impl Scope {
    pub fn all() -> Self {
        Scope::All(AllTag::All)
    }
    pub fn allows(&self, inst: &str) -> bool {
        match self {
            Scope::All(_) => true,
            Scope::Only { installations } => installations.contains(inst),
        }
    }
    pub fn restricted(&self) -> bool {
        matches!(self, Scope::Only { .. })
    }
    /// This scope allows everything `other` allowed (the same or wider).
    pub fn covers(&self, other: &Scope) -> bool {
        match (self, other) {
            (Scope::All(_), _) => true,
            (Scope::Only { .. }, Scope::All(_)) => false,
            (Scope::Only { installations: a }, Scope::Only { installations: b }) => b.is_subset(a),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    pub version: u32,
    pub enabled: bool,
    pub scope: Scope,
    pub full_serials: bool,
    pub sql: bool,
}

impl Default for Policy {
    fn default() -> Self {
        Policy { version: VERSION, enabled: false, scope: Scope::all(), full_serials: false, sql: false }
    }
}

impl Policy {
    /// The expert tools: only with the switch and an unrestricted scope.
    pub fn sql_allowed(&self) -> bool {
        self.enabled && self.sql && !self.scope.restricted()
    }

    /// A short fingerprint of the scope, bound into cursors: a cursor of a wider scope is refused after it narrowed.
    pub fn scope_tag(&self) -> u64 {
        let text = match &self.scope {
            Scope::All(_) => "*".to_string(),
            Scope::Only { installations } => installations.iter().cloned().collect::<Vec<_>>().join("\u{1f}"),
        };
        fnv(text.as_bytes())
    }

    /// Without the installation `id` (deleted or merged away): its grant goes, it is never moved to another.
    pub fn without(&self, id: &str) -> Policy {
        let mut p = self.clone();
        if let Scope::Only { installations } = &mut p.scope {
            installations.remove(id);
        }
        p
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).expect("a policy serializes")
    }
}

/// FNV-1a, 64 bit: stable across builds (cursors only, not security).
pub fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ *b as u64).wrapping_mul(0x0100_0000_01b3))
}

/// Parse the file's bytes: None = off (missing, invalid, unknown); Err(RestartRequired) for a newer version.
pub fn parse(bytes: &[u8]) -> Result<Option<Policy>, Fail> {
    let Ok(v) = serde_json::from_slice::<serde_json::Value>(bytes) else { return Ok(None) };
    match v.get("version").and_then(|x| x.as_u64()) {
        Some(n) if n == VERSION as u64 => {}
        Some(n) if n > VERSION as u64 => return Err(Fail::new(Code::RestartRequired, 40)),
        _ => return Ok(None),
    }
    Ok(serde_json::from_value::<Policy>(v).ok())
}

/// The policy in force, or the code that refuses every tool: `not_enabled` when off, `restart_required` for a newer file.
pub fn load(root: Option<&DataRoot>) -> Res<Policy> {
    let off = Fail::new(Code::NotEnabled, 41);
    let bytes = root.and_then(|r| r.read_small(schema::POLICY_FILE, MAX_BYTES)).ok_or(off)?;
    match parse(&bytes)? {
        Some(p) if p.enabled => Ok(p),
        _ => Err(off),
    }
}

/// The policy file as the app shows it (off when missing or invalid; a newer version reads as off too).
pub fn current(root: Option<&DataRoot>) -> Policy {
    root.and_then(|r| r.read_small(schema::POLICY_FILE, MAX_BYTES)).and_then(|b| parse(&b).ok().flatten()).unwrap_or_default()
}

/// The policy file for a change (app side): the default when there is none, an error when it exists but cannot be read
/// or is of an unknown or newer layout, so a change never treats an unreadable grant as absent.
pub fn for_change(dir: &std::path::Path) -> Res<Policy> {
    let unreadable = || Fail::new(Code::LayoutUnknown, 42);
    let path = dir.join(schema::POLICY_FILE);
    match std::fs::symlink_metadata(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Policy::default()),
        Err(_) => return Err(unreadable()),
        Ok(_) => {}
    }
    let bytes = DataRoot::at(dir).and_then(|r| r.read_small(schema::POLICY_FILE, MAX_BYTES)).ok_or_else(unreadable)?;
    match parse(&bytes) {
        Ok(Some(p)) => Ok(p),
        _ => Err(unreadable()),
    }
}

/// Whether the policy a call was admitted under (`before`) still holds under `now` for its result: the scope must cover
/// the admitted one (a result may depend on more than the installations it names, e.g. user datasheets or live data of
/// „Nur ansehen“), and the expert switch must still be on for an expert result. Returns the code to answer with instead.
/// A narrowed scope reads as an unknown installation.
pub fn still_allows(before: &Policy, now: &Res<Policy>, installations: &[&str], sql: bool) -> Result<(), Code> {
    let p = now.as_ref().map_err(|f| f.code)?;
    if !p.scope.covers(&before.scope) || installations.iter().any(|i| !p.scope.allows(i)) {
        return Err(Code::UnknownInstallation);
    }
    if sql && !p.sql_allowed() {
        return Err(Code::NotEnabled);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_invalid_or_unknown_means_off() {
        for text in ["", "{", "[]", "{\"version\":0,\"enabled\":true,\"scope\":\"all\",\"full_serials\":false,\"sql\":false}", "{\"version\":1,\"enabled\":true}",
            "{\"version\":1,\"enabled\":true,\"scope\":\"some\",\"full_serials\":false,\"sql\":false}",
            "{\"version\":1,\"enabled\":true,\"scope\":\"all\",\"full_serials\":false,\"sql\":false,\"extra\":1}"] {
            assert_eq!(parse(text.as_bytes()).unwrap(), None, "{text}");
        }
        let newer = "{\"version\":2,\"enabled\":true}";
        assert_eq!(parse(newer.as_bytes()).unwrap_err().code, Code::RestartRequired);
    }

    #[test]
    fn scope_all_and_restricted() {
        let p = parse(b"{\"version\":1,\"enabled\":true,\"scope\":\"all\",\"full_serials\":false,\"sql\":true}").unwrap().unwrap();
        assert!(p.scope.allows("x") && p.sql_allowed());
        let p = parse(b"{\"version\":1,\"enabled\":true,\"scope\":{\"installations\":[\"a\"]},\"full_serials\":false,\"sql\":true}").unwrap().unwrap();
        assert!(p.scope.allows("a") && !p.scope.allows("b"));
        assert!(!p.sql_allowed(), "a restricted scope never allows SQL");
        let none = parse(b"{\"version\":1,\"enabled\":true,\"scope\":{\"installations\":[]},\"full_serials\":false,\"sql\":false}").unwrap().unwrap();
        assert!(!none.scope.allows("a"), "an empty list allows none");
        assert_eq!(parse(p.to_json().as_bytes()).unwrap().unwrap(), p, "round trip");
    }

    #[test]
    fn load_refuses_when_off_and_a_deleted_installation_loses_its_grant() {
        let dir = crate::fixture::temp_dir("policy-load");
        let root = DataRoot::at(&dir).unwrap();
        assert_eq!(load(Some(&root)).unwrap_err().code, Code::NotEnabled);
        let mut p = Policy { enabled: true, scope: Scope::Only { installations: ["a".to_string(), "b".to_string()].into() }, ..Policy::default() };
        std::fs::write(dir.join("ai-access.json"), p.to_json()).unwrap();
        assert_eq!(load(Some(&root)).unwrap(), p);
        p = p.without("a");
        assert!(!p.scope.allows("a") && p.scope.allows("b"));
        p.enabled = false;
        std::fs::write(dir.join("ai-access.json"), p.to_json()).unwrap();
        assert_eq!(load(Some(&root)).unwrap_err().code, Code::NotEnabled);
        assert_eq!(current(Some(&root)), p);
    }

    #[test]
    fn a_narrowed_scope_or_switched_off_access_discards_a_result() {
        let wide = Policy { enabled: true, ..Policy::default() };
        assert_eq!(still_allows(&wide, &Ok(wide.clone()), &["a"], false), Ok(()));
        let only = |ids: &[&str]| Policy { scope: Scope::Only { installations: ids.iter().map(|s| s.to_string()).collect() }, ..wide.clone() };
        assert_eq!(still_allows(&wide, &Ok(only(&["b"])), &["a"], false), Err(Code::UnknownInstallation));
        // a result naming no installation (user datasheets, „Nur ansehen“) is discarded too when the scope narrowed
        assert_eq!(still_allows(&wide, &Ok(only(&[])), &[], false), Err(Code::UnknownInstallation));
        assert_eq!(still_allows(&wide, &Ok(only(&["a"])), &["a"], false), Err(Code::UnknownInstallation), "all -> a: live data of another bank");
        assert_eq!(still_allows(&only(&["a"]), &Ok(only(&["a", "b"])), &["a"], false), Ok(()), "wider is fine");
        assert_eq!(still_allows(&wide, &Err(Fail::new(Code::NotEnabled, 0)), &["a"], false), Err(Code::NotEnabled));
        assert_eq!(still_allows(&wide, &Ok(wide.clone()), &[], true), Err(Code::NotEnabled));
        assert_ne!(Policy::default().scope_tag(), Policy { scope: Scope::Only { installations: BTreeSet::new() }, ..Policy::default() }.scope_tag());
    }
}
