//! Compiled-in, trusted texts: the generated help pages (and from them the alarm catalog and switch names) and the
//! names of the known firmware releases.

mod pages {
    include!(concat!(env!("OUT_DIR"), "/help_pages.rs"));
}

/// The names `openbms-flash` knows (`known.rs`: vendor releases and EMU1101-EXT builds). A copy, not a dependency: the
/// app crate checks in a test that it equals the flash crate's lists.
pub const RELEASES: &[&str] = &[
    "16.06.03",
    "16.06.04",
    "16.06.05 SP80",
    "16.06.11",
    "16.06.12",
    "16.06.13",
    "EMU1101-EXT Light 1.5.4",
    "EMU1101-EXT Light 1.5.5",
    "EMU1101-EXT Full 1.6.4",
    "EMU1101-EXT Full 1.6.5",
    "EMU1101-EXT Light 1.5.6",
    "EMU1101-EXT Full 1.6.6",
    "EMU1101-EXT Full 1.6.7",
    "EMU1101-EXT Light 1.5.7",
    "EMU1101-EXT Full 1.6.8",
    "16.06.13 MAINT 1.6",
];

pub fn lang(l: Option<&str>) -> &'static str {
    if l == Some("de") {
        "de"
    } else {
        "en"
    }
}

/// One help page (front matter and body) by id.
pub fn page(lang: &str, id: &str) -> Option<&'static str> {
    pages::PAGES.iter().find(|(l, i, _)| *l == lang && *i == id).map(|p| p.2)
}

/// The `title:` line of a page.
pub fn title(lang: &str, id: &str) -> Option<&'static str> {
    page(lang, id)?.lines().take_while(|l| !l.is_empty()).find_map(|l| l.strip_prefix("title: "))
}

/// Every page id (one language).
pub fn ids() -> impl Iterator<Item = &'static str> {
    pages::PAGES.iter().filter(|p| p.0 == "en").map(|p| p.1)
}

/// An alarm or event key as stored by the recorder, if it is in the catalog; `unknown` otherwise.
pub fn alarm_key(key: &str) -> &'static str {
    pages::PAGES.iter().find(|p| p.0 == "en" && p.1.starts_with("alarm.") && p.1 == key).map_or("unknown", |p| p.1)
}

/// A release name as stored in the firmware log index, if known; `unknown` otherwise (`custom` stays `custom`).
pub fn release(name: Option<&str>) -> &'static str {
    match name {
        Some("custom") => "custom",
        Some(n) => RELEASES.iter().find(|r| **r == n).copied().unwrap_or("unknown"),
        None => "unknown",
    }
}

/// `s` if it is one of `known`, else `unknown`.
pub fn known(s: Option<&str>, list: &[&'static str]) -> &'static str {
    s.and_then(|s| list.iter().find(|k| **k == s).copied()).unwrap_or("unknown")
}

pub const SEVERITIES: &[&str] = &["info", "warning", "protection", "fault"];
pub const LOG_KINDS: &[&str] = &["flash", "recovery"];
pub const LOG_RESULTS: &[&str] = &["ok", "unverified", "pending", "failed", "differs"];
pub const SNAPSHOT_KINDS: &[&str] = &["read", "written", "refused"];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_are_compiled_in_with_titles() {
        assert!(ids().count() > 100);
        assert!(page("de", "alarm.ev1.b0").is_some() && page("en", "alarm.ev1.b0").is_some());
        assert!(title("en", "alarm.ev1.b0").is_some_and(|t| !t.is_empty()));
        assert_eq!(alarm_key("alarm.ev1.b0"), "alarm.ev1.b0");
        assert_eq!(alarm_key("Private text"), "unknown");
        assert_eq!(alarm_key("topic.alarms"), "unknown", "only alarm ids");
        assert_eq!(release(Some("16.06.13")), "16.06.13");
        assert_eq!(release(Some("my-build /Users/x")), "unknown");
        assert_eq!(known(Some("fault"), SEVERITIES), "fault");
        assert_eq!(known(Some("x"), SEVERITIES), "unknown");
    }
}
