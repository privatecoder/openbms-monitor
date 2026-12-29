//! What may leave the process about a user's data: masked serials, neutral labels instead of names, known enums
//! instead of free text. Used by every tool and by the app's live producer.

use crate::query::balancer::Devices;

/// A serial number as shown: `…` and the last four characters, `****` for four or fewer, the full value only when the
/// user switched full serials on.
pub fn serial_out(s: &str, full: bool) -> String {
    if full {
        return s.to_string();
    }
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= 4 {
        "****".to_string()
    } else {
        format!("…{}", chars[chars.len() - 4..].iter().collect::<String>())
    }
}

pub fn installation_label(n: usize) -> String {
    format!("Installation {n}")
}
pub fn group_label(n: usize) -> String {
    format!("Group {n}")
}
pub fn device_label(n: usize) -> String {
    format!("Device {n}")
}
pub fn user_model_label(n: usize) -> String {
    format!("User model {n}")
}

/// The devices with neutral ids and names (`d<n>`, `Device <n>` by definition order) and their assignments mapped to
/// them; unknown device ids in assignments become none. Their numeric settings stay.
pub fn devices(d: &Devices) -> Devices {
    let ids: Vec<(String, String)> = d.defs.iter().enumerate().map(|(i, def)| (def.id.clone(), format!("d{}", i + 1))).collect();
    let map = |id: &Option<String>| id.as_ref().and_then(|id| ids.iter().find(|(o, _)| o == id).map(|(_, n)| n.clone()));
    let mut out = d.clone();
    for (i, def) in out.defs.iter_mut().enumerate() {
        def.id = format!("d{}", i + 1);
        def.name = device_label(i + 1);
        def.kind = crate::catalog::known(Some(&def.kind), &["active-balancer"]).to_string();
    }
    for list in out.assign.values_mut() {
        for (_, dev) in list.iter_mut() {
            *dev = map(dev);
        }
    }
    out
}

/// The data source of a link, as the only words that leave the process.
pub fn source_kind(s: &str) -> &'static str {
    match s {
        "rs485" | "serial" | "pack" => "rs485",
        "can" => "can",
        "mqtt" => "mqtt",
        _ => "unknown",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serials_are_masked_unless_full_is_on() {
        assert_eq!(serial_out("ABC", false), "****");
        assert_eq!(serial_out("ABCD", false), "****");
        assert_eq!(serial_out("SYN123456789", false), "…6789");
        assert_eq!(serial_out("SYN123456789", true), "SYN123456789");
        assert_eq!(serial_out("ÄÖÜ12345", false), "…2345", "by characters, not bytes");
    }

    #[test]
    fn devices_lose_names_and_ids() {
        let d = Devices::parse(&serde_json::json!({
            "defs": [{ "id": "my-private-id", "name": "Balancer in the garage", "kind": "active-balancer", "revs": [{ "from": 0, "trigger_mv": 10, "when": "always" }] }],
            "assign": { "2": [{ "from": 5, "device": "my-private-id" }, { "from": 9, "device": "gone" }] },
        }));
        let s = devices(&d);
        assert_eq!((s.defs[0].id.as_str(), s.defs[0].name.as_str()), ("d1", "Device 1"));
        assert_eq!(s.assign[&2], vec![(5, Some("d1".to_string())), (9, None)]);
        assert_eq!(s.defs[0].revs, d.defs[0].revs);
    }
}
