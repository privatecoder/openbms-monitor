//! The read-only guarantee as a dependency rule: this crate's direct dependencies are on an allow list, and nothing it
//! links (normal dependencies, transitively) is GUI, transport, flash, MQTT, HTTP or serial code.

use serde_json::Value;
use std::collections::{BTreeSet, HashMap};

const ALLOWED: &[&str] = &["rusqlite", "serde", "serde_json", "chrono", "openbms-proto", "rmcp", "tokio", "dirs", "libc"];
const FORBIDDEN: &[&str] = &["tauri", "openbms-transport", "openbms-flash", "openbms-monitor", "rumqttc", "reqwest", "serialport", "hyper", "rustls"];

fn metadata() -> Value {
    let out = std::process::Command::new(env!("CARGO"))
        .args(["metadata", "--format-version", "1", "--manifest-path", concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml")])
        .output()
        .expect("cargo metadata runs");
    assert!(out.status.success(), "cargo metadata failed");
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
fn direct_dependencies_are_on_the_allow_list() {
    let m = metadata();
    let me = m["packages"].as_array().unwrap().iter().find(|p| p["name"] == "openbms-read").unwrap();
    for d in me["dependencies"].as_array().unwrap() {
        if d["kind"].as_str() == Some("dev") {
            continue;
        }
        let name = d["name"].as_str().unwrap();
        assert!(ALLOWED.contains(&name), "dependency {name} is not allowed in openbms-read");
    }
}

#[test]
fn nothing_linked_is_gui_transport_or_network_code() {
    let m = metadata();
    let names: HashMap<&str, &str> = m["packages"].as_array().unwrap().iter().map(|p| (p["id"].as_str().unwrap(), p["name"].as_str().unwrap())).collect();
    let nodes: HashMap<&str, &Value> = m["resolve"]["nodes"].as_array().unwrap().iter().map(|n| (n["id"].as_str().unwrap(), n)).collect();
    let root = names.iter().find(|(_, n)| **n == "openbms-read").map(|(id, _)| *id).unwrap();
    let (mut seen, mut todo) = (BTreeSet::new(), vec![root]);
    while let Some(id) = todo.pop() {
        if !seen.insert(id) {
            continue;
        }
        for dep in nodes[id]["deps"].as_array().unwrap() {
            // normal and build dependencies are linked or run; dev dependencies are not
            let linked = dep["dep_kinds"].as_array().unwrap().iter().any(|k| k["kind"].is_null() || k["kind"] == "build");
            if linked {
                todo.push(dep["pkg"].as_str().unwrap());
            }
        }
    }
    for id in seen {
        let name = names[id];
        assert!(!FORBIDDEN.iter().any(|f| name == *f || name.starts_with(&format!("{f}-"))), "openbms-read links {name}");
    }
}
