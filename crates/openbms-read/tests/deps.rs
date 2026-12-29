//! The read-only guarantee as a dependency rule: this crate's direct dependencies are on an allow list, and nothing it
//! links (normal dependencies, transitively) is GUI, transport, flash, MQTT, HTTP or serial code.

use serde_json::Value;
use std::collections::{BTreeSet, HashMap};

const ALLOWED: &[&str] = &["rusqlite", "serde", "serde_json", "chrono", "openbms-proto", "rmcp", "tokio", "dirs", "libc", "windows-sys"];
const FORBIDDEN: &[&str] = &["tauri", "openbms-transport", "openbms-flash", "openbms-monitor", "rumqttc", "reqwest", "serialport", "hyper", "rustls"];

fn metadata() -> Value {
    let out = std::process::Command::new(env!("CARGO"))
        .args(["metadata", "--format-version", "1", "--manifest-path", concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml")])
        .output()
        .expect("cargo metadata runs");
    assert!(out.status.success(), "cargo metadata failed");
    serde_json::from_slice(&out.stdout).unwrap()
}

/// A regression aid beside the dependency rule: stdout is the protocol channel (only `--check` prints its report), and
/// stderr gets codes only (`mcp::report` and the fixed lines in `mcp/mod.rs`).
#[test]
fn nothing_prints_outside_the_protocol_and_the_code_lines() {
    fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                walk(&p, out);
            } else if p.extension().is_some_and(|x| x == "rs") {
                out.push(p);
            }
        }
    }
    let mut files = vec![];
    walk(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut files);
    for f in files {
        let name = f.to_string_lossy().replace('\\', "/");
        let src = std::fs::read_to_string(&f).unwrap();
        let code = src.split("#[cfg(test)]").next().unwrap();
        let count = |w: &str| code.matches(w).count();
        let prints = count(concat!("println", "!(")) - count(concat!("eprintln", "!(")) + count(concat!("print", "!(")) - count(concat!("eprint", "!("));
        let eprints = code.matches(concat!("eprintln", "!(")).count();
        if name.ends_with("mcp/check.rs") {
            assert_eq!(prints, 1, "{name}: the one report");
        } else {
            assert_eq!(prints, 0, "{name} prints to stdout");
        }
        if !name.ends_with("mcp/mod.rs") {
            assert_eq!(eprints, 0, "{name} prints to stderr");
        }
    }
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
