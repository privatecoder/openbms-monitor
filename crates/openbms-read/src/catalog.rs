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

/// A listed EMU1101-EXT build as `0x64/03` reports it: a copy of `openbms_flash::known::PATCH_BUILDS` (the app crate
/// checks it field for field).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Build {
    pub name: &'static str,
    pub format: u8,
    pub base: [u8; 3],
    pub patch: [u8; 2],
    pub patch_rev: u8,
    pub build_id: &'static str,
    pub flags: u8,
    pub read_caps: u16,
}

const fn ext(name: &'static str, patch: [u8; 2], patch_rev: u8, flags: u8, read_caps: u16, build_id: &'static str) -> Build {
    Build { name, format: 5, base: [16, 6, 13], patch, patch_rev, build_id, flags, read_caps }
}

pub const BUILDS: &[Build] = &[
    ext("EMU1101-EXT Light 1.5.4", [1, 5], 4, 0x3A, 0x000F, "ffe3acf7e52bed80"),
    ext("EMU1101-EXT Light 1.5.5", [1, 5], 5, 0x3A, 0x000F, "082cb731c006aac5"),
    ext("EMU1101-EXT Full 1.6.4", [1, 6], 4, 0xFE, 0x000F, "4f4d2715c9ee553c"),
    ext("EMU1101-EXT Full 1.6.5", [1, 6], 5, 0xFE, 0x000F, "13464fc91a6e6a20"),
    ext("EMU1101-EXT Light 1.5.6", [1, 5], 6, 0x3A, 0x000F, "fe7cba82f861f337"),
    ext("EMU1101-EXT Full 1.6.6", [1, 6], 6, 0xFE, 0x000F, "2508b93f45c29f31"),
    ext("EMU1101-EXT Full 1.6.7", [1, 6], 7, 0xFE, 0x001F, "f445666c205184a8"),
    ext("EMU1101-EXT Light 1.5.7", [1, 5], 7, 0x3A, 0x002F, "b0b2891622f8db39"),
    ext("EMU1101-EXT Full 1.6.8", [1, 6], 8, 0xFE, 0x007F, "dfec541bb319d039"),
    // TEMP(maint-1.6)
    Build {
        name: "16.06.13 MAINT 1.6",
        format: openbms_proto::maint::temp16::FORMAT,
        base: [16, 6, 13],
        patch: openbms_proto::maint::temp16::PATCH,
        patch_rev: 0,
        build_id: openbms_proto::maint::temp16::BUILD,
        flags: openbms_proto::maint::temp16::FLAGS,
        read_caps: 0,
    },
];

/// The listed build `0x64/03` describes, by the same tuple as `openbms_flash::known::patch_in`: format, base, patch and
/// build ID all match. The same ID with another base or patch is not listed.
pub fn listed(format: u8, base: [u8; 3], patch: [u8; 2], build_id: &str) -> Option<&'static Build> {
    BUILDS.iter().find(|b| b.format == format && b.base == base && b.patch == patch && b.build_id == build_id)
}

/// A 0x51 OEM version ("16.06") as numbers, only in the strict form `^\d{1,3}\.\d{2}$` within a byte.
pub fn oem_version(text: &str) -> Option<(u8, u8)> {
    let (a, b) = text.split_once('.')?;
    let digits = |s: &str, n: std::ops::RangeInclusive<usize>| n.contains(&s.len()) && s.bytes().all(|c| c.is_ascii_digit());
    if !digits(a, 1..=3) || !digits(b, 2..=2) {
        return None;
    }
    Some((a.parse().ok()?, b.parse().ok()?))
}

/// The OEM version as shown: "{major}.{minor:02}".
pub fn oem_text(major: u8, minor: u8) -> String {
    format!("{major}.{minor:02}")
}

/// What a pack's or the master's `0x64/03` said, for the output: proven (a supported build), negative (another
/// identity, an unsupported patch or no patch; None: no numbers to show) or undecided (silence, an error).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtSeen {
    Proven(openbms_proto::ExtInfo),
    Negative(Option<openbms_proto::ExtInfo>),
    Undecided,
}

impl ExtSeen {
    pub fn state(&self) -> &'static str {
        match self {
            ExtSeen::Proven(_) => "proven",
            ExtSeen::Negative(_) => "negative",
            ExtSeen::Undecided => "undecided",
        }
    }
    pub fn info(&self) -> Option<&openbms_proto::ExtInfo> {
        match self {
            ExtSeen::Proven(i) | ExtSeen::Negative(Some(i)) => Some(i),
            _ => None,
        }
    }
}

/// Neutral references of unlisted builds, numbered by first appearance within one result (`unlisted-<n>`): the build
/// ID of an unknown image never leaves.
#[derive(Default)]
pub struct BuildRefs(Vec<BuildKey>);

/// format, base, patch, patch revision, build ID
type BuildKey = (u8, [u8; 3], [u8; 2], u8, [u8; 8]);

impl BuildRefs {
    pub fn of(&mut self, i: &openbms_proto::ExtInfo) -> String {
        let key = (i.format, i.base, i.patch, i.patch_rev, i.build_id);
        let n = match self.0.iter().position(|k| *k == key) {
            Some(n) => n,
            None => {
                self.0.push(key);
                self.0.len() - 1
            }
        };
        format!("unlisted-{}", n + 1)
    }
}

/// The EXT identity for the output (D4): the actual numbers apart from the catalog's expectation; the build ID and
/// release only for a listed tuple; what a format does not carry stays null (format 3: no read caps and no patch
/// revision; base revision FF: unknown; `Negative(None)` and undecided: no numbers at all).
pub fn ext_view(seen: &ExtSeen, refs: &mut BuildRefs) -> serde_json::Value {
    let mut v = serde_json::json!({ "state": seen.state() });
    let Some(i) = seen.info() else { return v };
    let fmt5 = i.format == 5;
    let hit = listed(i.format, i.base, i.patch, &i.build_id_hex());
    let o = v.as_object_mut().expect("an object");
    let mut put = |k: &str, x: serde_json::Value| {
        o.insert(k.into(), x);
    };
    put("format", i.format.into());
    put("base_major", i.base[0].into());
    put("base_minor", i.base[1].into());
    put("base_rev", if i.base[2] == openbms_proto::ExtInfo::REVISION_UNKNOWN { serde_json::Value::Null } else { i.base[2].into() });
    put("patch_major", i.patch[0].into());
    put("patch_minor", i.patch[1].into());
    put("patch_rev", if fmt5 { i.patch_rev.into() } else { serde_json::Value::Null });
    put("image_flags", i.image_flags().into());
    put("read_caps", if fmt5 { i.read_caps.into() } else { serde_json::Value::Null });
    put("release", hit.map_or(serde_json::Value::Null, |b| b.name.into()));
    put("build_id", hit.map_or(serde_json::Value::Null, |b| b.build_id.into()));
    put("build_ref", if hit.is_some() { serde_json::Value::Null } else { refs.of(i).into() });
    put("catalog_flags", hit.map_or(serde_json::Value::Null, |b| b.flags.into()));
    put("catalog_read_caps", hit.filter(|b| b.format == 5).map_or(serde_json::Value::Null, |b| b.read_caps.into()));
    v
}

/// The CAN protocols the app offers (`calibration.ts` `CAN_PROTOCOLS`): code, label, wire text of 0x51 bytes 12–31.
pub const CAN_PROTOCOLS: &[(u8, &str, &str)] = &[
    (1, "Pylontech/Deye/Luxpower/TBB", "CAN:PNG_DYE_Luxp_TBB"),
    (2, "Growatt SPF/SPH", "CAN:Growatt_SPF_SPH"),
    (3, "Victron", "CAN:Victron"),
    (4, "SMA/Sofar", "CAN:SMA_SOFAR"),
    (5, "Ginlong", "CAN:GINLONG"),
    (6, "Studer", "CAN:Studer"),
];

/// The offered protocol a 0x51 text names (mirror of `calibration.ts` `protocolOf`: trimmed, case-insensitive, exact),
/// as code and label; None for 7 MUST, 8…20, an unknown or embellished text. The text itself never leaves.
pub fn can_protocol(text: &str) -> Option<(u8, &'static str)> {
    let t = text.trim().to_lowercase();
    CAN_PROTOCOLS.iter().find(|p| p.2.to_lowercase() == t).map(|p| (p.0, p.1))
}

/// The label of a stored protocol code (1..=6); None for anything else.
pub fn can_label(code: u8) -> Option<&'static str> {
    CAN_PROTOCOLS.iter().find(|p| p.0 == code).map(|p| p.1)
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

    fn info(hex: &str) -> openbms_proto::ExtInfo {
        let b: Vec<u8> = (0..hex.len() / 2).map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).unwrap()).collect();
        openbms_proto::ExtInfo::parse(&b).unwrap()
    }
    const FULL_168: &str = "4558540510060D010608DFEC541BB319D039FE007F";

    #[test]
    fn a_build_is_listed_only_by_the_whole_tuple() {
        let i = info(FULL_168);
        let mut refs = BuildRefs::default();
        let v = ext_view(&ExtSeen::Proven(i), &mut refs);
        assert_eq!((v["release"].as_str(), v["build_id"].as_str(), v["build_ref"].is_null()), (Some("EMU1101-EXT Full 1.6.8"), Some("dfec541bb319d039"), true));
        assert_eq!((v["image_flags"].as_u64(), v["catalog_flags"].as_u64(), v["read_caps"].as_u64(), v["catalog_read_caps"].as_u64()), (Some(0xFE), Some(0xFE), Some(0x7F), Some(0x7F)));
        // the same ID with another patch (or base) is not listed: no ID, a neutral reference
        let other = info("4558540510060D010508DFEC541BB319D039FE007F");
        let w = ext_view(&ExtSeen::Proven(other), &mut refs);
        assert_eq!((w["release"].is_null(), w["build_id"].is_null(), w["build_ref"].as_str()), (true, true, Some("unlisted-1")));
        let base = info("4558540510060C010608DFEC541BB319D039FE007F");
        assert_eq!(ext_view(&ExtSeen::Negative(Some(base)), &mut refs)["build_ref"], "unlisted-2");
        assert_eq!(ext_view(&ExtSeen::Proven(other), &mut refs)["build_ref"], "unlisted-1", "the same unlisted build keeps its number");
        assert!(listed(5, [16, 6, 13], [1, 6], "dfec541bb319d039").is_some());
        assert!(listed(3, [16, 6, 13], [1, 6], "dfec541bb319d039").is_none());
    }

    #[test]
    fn unavailable_fields_stay_null() {
        let mut refs = BuildRefs::default();
        // TEMP(maint-1.6): format 3 has no read caps and no patch revision
        let mnt = info("4D4E540310060D010618DAF61D8A93671D06");
        let v = ext_view(&ExtSeen::Proven(mnt), &mut refs);
        assert_eq!((v["read_caps"].is_null(), v["patch_rev"].is_null(), v["catalog_read_caps"].is_null(), v["release"].as_str()), (true, true, true, Some("16.06.13 MAINT 1.6")));
        // base revision FF: unknown
        let ff = info("455854051006FF010608DFEC541BB319D039FE007F");
        assert!(ext_view(&ExtSeen::Negative(Some(ff)), &mut refs)["base_rev"].is_null());
        for seen in [ExtSeen::Negative(None), ExtSeen::Undecided] {
            let v = ext_view(&seen, &mut refs);
            assert_eq!(v.as_object().unwrap().len(), 1, "{v}");
        }
        assert_eq!(ext_view(&ExtSeen::Negative(None), &mut refs)["state"], "negative");
    }

    #[test]
    fn oem_versions_only_in_the_strict_form() {
        assert_eq!(oem_version("16.06"), Some((16, 6)));
        assert_eq!(oem_text(16, 6), "16.06");
        for bad in ["16.6", "1600.06", "16.06.13", "x.06", "16.0a", "", "256.00", " 16.06"] {
            assert_eq!(oem_version(bad), None, "{bad}");
        }
    }
}
