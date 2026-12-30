//! Process-level tests of the MCP server over real stdio pipes (the harness binary is `openbms-monitor --mcp` with the
//! test-only `--data-dir`). Run with `cargo test -p openbms-read --features test-harness`.

use openbms_read::fixture;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

const POLICY_ALL: &str = "{\"version\":1,\"enabled\":true,\"scope\":\"all\",\"full_serials\":false,\"sql\":true}";

struct Mcp {
    child: Child,
    stdin: ChildStdin,
    lines: Receiver<String>,
    /// every line of stdout so far
    seen: Vec<String>,
    next: u64,
    versioned: bool,
}

fn meta() -> Value {
    json!({ "io.modelcontextprotocol/protocolVersion": "2026-07-28", "io.modelcontextprotocol/clientInfo": { "name": "t", "version": "1" }, "io.modelcontextprotocol/clientCapabilities": {} })
}

impl Mcp {
    fn start(data: &Path, live: &Path) -> Mcp {
        let mut child = Command::new(env!("CARGO_BIN_EXE_openbms-mcp-harness"))
            .args(["--mcp", "--data-dir"])
            .arg(data)
            .arg("--live-dir")
            .arg(live)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            for l in BufReader::new(stdout).lines().map_while(Result::ok) {
                let _ = tx.send(l);
            }
        });
        Mcp { child, stdin, lines: rx, seen: vec![], next: 1, versioned: false }
    }

    fn legacy(data: &Path, live: &Path) -> Mcp {
        let mut m = Mcp::start(data, live);
        let r = m.request("initialize", json!({ "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "t", "version": "1" } }));
        assert_eq!(r["result"]["capabilities"]["tools"]["listChanged"], true);
        m.send(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
        m
    }

    fn versioned(data: &Path, live: &Path) -> Mcp {
        let mut m = Mcp::start(data, live);
        m.versioned = true;
        m
    }

    fn send(&mut self, v: Value) {
        writeln!(self.stdin, "{v}").unwrap();
        self.stdin.flush().unwrap();
    }

    fn request(&mut self, method: &str, mut params: Value) -> Value {
        let id = self.next;
        self.next += 1;
        if self.versioned {
            params["_meta"] = meta();
        }
        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        loop {
            let line = self.lines.recv_timeout(Duration::from_secs(90)).expect("an answer");
            self.seen.push(line.clone());
            let v: Value = serde_json::from_str(&line).unwrap();
            if v["id"] == json!(id) {
                return v;
            }
        }
    }

    /// A tool call's result (success or isError), checked for the dual text and structured output.
    fn call(&mut self, name: &str, args: Value) -> (bool, Value) {
        let r = self.request("tools/call", json!({ "name": name, "arguments": args }));
        let res = &r["result"];
        assert!(res.is_object(), "{name}: {r}");
        let text: Value = serde_json::from_str(res["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(text, res["structuredContent"], "{name}: content[0].text parses to structuredContent");
        let error = res["isError"] == json!(true);
        if error {
            let s = &res["structuredContent"];
            assert!(s["code"].is_string() && s["message"].is_string(), "{name}: error schema");
        } else {
            assert!(res["structuredContent"].is_object(), "{name}: successes are objects");
        }
        (error, res["structuredContent"].clone())
    }

    fn ok(&mut self, name: &str, args: Value) -> Value {
        let (e, v) = self.call(name, args);
        assert!(!e, "{name}: {v}");
        v
    }

    fn code(&mut self, name: &str, args: Value) -> String {
        let (e, v) = self.call(name, args);
        assert!(e, "{name} should fail: {v}");
        v["code"].as_str().unwrap().to_string()
    }

    /// Close stdin (EOF ends the server) and return everything it wrote.
    fn finish(mut self) -> (String, String) {
        drop(self.stdin);
        let mut err = String::new();
        self.child.stderr.take().unwrap().read_to_string(&mut err).unwrap();
        let status = self.child.wait().unwrap();
        assert!(status.success(), "EOF ends the process cleanly");
        while let Ok(l) = self.lines.recv_timeout(Duration::from_millis(200)) {
            self.seen.push(l);
        }
        (self.seen.join("\n"), err)
    }
}

fn dirs(name: &str, policy: &str) -> (PathBuf, PathBuf, i64) {
    let d = fixture::temp_dir(&format!("proc-{name}"));
    let base = fixture::rich(&d.join("data"), policy);
    std::fs::create_dir_all(d.join("live")).unwrap();
    (d.join("data"), d.join("live"), base)
}

fn t(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms).unwrap().to_rfc3339()
}

fn assert_private(out: &str, err: &str, data: &Path) {
    for s in fixture::PRIVATE {
        assert!(!out.contains(s), "stdout contains {s}");
        assert!(!err.contains(s), "stderr contains {s}");
    }
    let root = data.canonicalize().unwrap().display().to_string();
    assert!(!out.contains(&root) && !err.contains(&root), "the data root never leaves the process");
    assert!(!out.contains(&data.display().to_string()));
    // stderr: codes and numbers only
    for line in err.lines() {
        let mut parts = line.split(' ');
        assert_eq!(parts.next(), Some("openbms-mcp:"), "{line}");
        assert!(parts.next().is_some_and(|c| c.chars().all(|x| x.is_ascii_lowercase() || x == '_')), "{line}");
        assert!(parts.next().is_some_and(|n| n.parse::<u32>().is_ok()), "{line}");
    }
}

/// Every file below the data folder: name → (size, content of the main databases).
fn files(dir: &Path) -> BTreeMap<String, (u64, Option<Vec<u8>>)> {
    let mut out = BTreeMap::new();
    for e in std::fs::read_dir(dir).unwrap() {
        let e = e.unwrap();
        let name = e.file_name().to_string_lossy().into_owned();
        let meta = e.metadata().unwrap();
        assert!(!meta.is_dir(), "no directory: {name}");
        let content = (name.ends_with(".sqlite") || name.ends_with(".json")).then(|| std::fs::read(e.path()).unwrap());
        out.insert(name, (meta.len(), content));
    }
    out
}

#[test]
fn every_tool_answers_and_nothing_private_or_any_file_changes() {
    let (data, live, base) = dirs("all", POLICY_ALL);
    // the newest rows with the history step 5 columns
    rusqlite::Connection::open(data.join("history.sqlite"))
        .unwrap()
        .execute_batch(&format!("UPDATE pack SET res = 0, sw_n = 1, sw_chg = 1, sw_dis = 0, st_n = 1, st_chg = 1, port_sum = 5310, port_n = 1, full_last = 28000 WHERE t >= {}; UPDATE system SET res = 0, dvl_sum = 4480, dvl_n = 1 WHERE t >= {};", base + 7_000_000, base + 7_000_000))
        .unwrap();
    let before = files(&data);
    let mut m = Mcp::legacy(&data, &live);
    let list = m.request("tools/list", json!({}));
    let names: Vec<&str> = list["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert!(names.contains(&"sql_query") && names.contains(&"health_report"));
    for tool in list["result"]["tools"].as_array().unwrap() {
        assert_eq!(tool["annotations"]["readOnlyHint"], true);
        assert_eq!(tool["inputSchema"]["type"], "object");
    }

    assert!(m.ok("guide", json!({}))["guide"].as_str().unwrap().contains("raw"));
    let insts = m.ok("list_installations", json!({ "include_archived": true }));
    let labels: Vec<&str> = insts["installations"].as_array().unwrap().iter().map(|i| i["label"].as_str().unwrap()).collect();
    assert_eq!(labels, ["Installation 1", "Installation 2", "Installation 3"]);
    let a = &insts["installations"][0];
    assert_eq!(a["packs"], json!([0, 1]));
    assert_eq!(a["groups"], json!([{ "label": "Group 1", "packs": [0, 1] }]));
    assert_eq!(a["cell_types"]["1"], "User model 1");
    assert_eq!(m.ok("list_installations", json!({}))["installations"].as_array().unwrap().len(), 2, "archived ones only when asked");

    let o = m.ok("installation_overview", json!({ "installation": "inst-a" }));
    let serials: Vec<&str> = o["places"].as_array().unwrap().iter().flat_map(|p| p["boards"].as_array().unwrap().iter().map(|b| b["bms_serial"].as_str().unwrap())).collect();
    assert_eq!(serials, ["…6789", "****", "****"], "12, 4 and 3 characters");
    assert_eq!((o["places"][0]["boards"][0]["board_ref"].as_str(), o["master_serial"]["board"].as_str()), (Some("b1"), Some("unclear")), "the master serial is no board of its place");
    assert_eq!(o["recording"]["keep_full_days"], 7);
    assert_eq!((o["notifications"]["stored"].as_bool(), o["notifications"]["enabled"].as_bool()), (Some(true), Some(false)));
    assert_eq!((o["connection"]["pack_selection"]["mode"].as_str(), o["connection"]["inverter"].is_null()), (Some("search"), true), "a private wiring text is no setting");
    assert_eq!((o["recording"]["packs"].as_str(), o["recording"]["extrema"]["packs"].as_array().unwrap().len()), (Some("all"), 2));
    assert_eq!(o["places"][1]["last_firmware_log"]["release"], "unknown");
    assert_eq!(o["places"][1]["last_firmware_log"]["result"], "unknown");

    let l = m.ok("latest_values", json!({ "installation": "inst-a" }));
    assert_eq!(l["packs"][1]["balancing_cells"], json!([2]));
    assert_eq!(l["packs"][0]["current_a"], json!(-15.0));
    assert!(l["system"]["ccl_a"].is_number());

    let range = json!({ "installation": "inst-a", "from": t(base - 60_000), "to": t(base + 7_200_000) });
    let mut s = range.clone();
    s["cells_pack"] = json!(1);
    s["system"] = json!(true);
    let series = m.ok("history_series", s);
    assert_eq!(series["packs"]["1"]["cell_range_mv"].as_array().unwrap().len(), series["x_t_ms"].as_array().unwrap().len());
    assert!(series.get("events").is_none(), "no events in the series");
    assert_eq!(series["cells_v"].as_array().unwrap().len(), 2);

    let mut d = range.clone();
    d["from"] = json!(t(base - 2 * 86_400_000));
    let daily = m.ok("daily_summary", d);
    let days = daily["days"].as_array().unwrap();
    let charged: f64 = days.iter().filter(|x| x["pack"] == 0).filter_map(|x| x["ah_charged"].as_f64()).sum();
    let discharged: f64 = days.iter().filter(|x| x["pack"] == 0).filter_map(|x| x["ah_discharged"].as_f64()).sum();
    // 20 A for an hour and -15 A for an hour, rows 10 s apart (one interval at the reversal splits at its zero)
    assert!((charged - 20.0).abs() < 0.2 && (discharged - 15.0).abs() < 0.2, "{charged} {discharged}");
    assert!(days.iter().any(|x| x["ah_net_minute_est"].is_number() && x["ah_charged"].is_null()), "a minute-only day has only the net estimate");

    let mut r = json!({ "installation": "inst-a", "pack": 1, "from": t(base), "to": t(base + 3_600_000), "limit": 300 });
    let page1 = m.ok("history_rows", r.clone());
    let n1 = page1["rows"].as_array().unwrap().len();
    assert!(n1 > 100 && n1 <= 300 && page1["cursor"].is_string(), "a page ends at the size cap with a cursor");
    assert_eq!(page1["rows"][0]["cells_mv"], json!([3300, 3308]));
    assert_eq!(page1["rows"][0]["temps_c"], json!([21.5, -1.2]), "signed tenths");
    r["cursor"] = page1["cursor"].clone();
    let page2 = m.ok("history_rows", r.clone());
    assert!(page2["rows"][0]["t_ms"].as_i64() > page1["rows"][n1 - 1]["t_ms"].as_i64());

    let ev = m.ok("events", range.clone());
    let keys: Vec<&str> = ev["events"].as_array().unwrap().iter().map(|e| e["key"].as_str().unwrap()).collect();
    assert_eq!(keys, ["alarm.ev1.b0", "unknown"]);
    assert_eq!(ev["events"][1]["severity"], "unknown");
    assert!(ev["events"][0]["title"].is_string());

    let es = m.ok("events_summary", range.clone());
    assert_eq!((es["packs"][0]["keys"][0]["key"].as_str(), es["packs"][1]["keys"][0]["key"].as_str()), (Some("alarm.ev1.b0"), Some("unknown")));
    let h = m.ok("health_report", json!({ "installation": "inst-a" }));
    assert_eq!(h["pairs_from"], "stored");
    assert!(!h["packs"].as_array().unwrap().is_empty());
    assert_eq!(h["assessment"].as_array().map(Vec::len), Some(2));

    let mut c = range.clone();
    c["pack"] = json!(1);
    let cells = m.ok("cell_analysis", c);
    assert_eq!(cells["balancing"]["devices"], json!(["Device 1"]));

    let snaps = m.ok("parameter_snapshots", json!({ "installation": "inst-a" }));
    assert_eq!(snaps["snapshots"].as_array().unwrap().len(), 4);
    let newest0 = snaps["snapshots"].as_array().unwrap().iter().find(|s| s["address"] == 0).unwrap();
    assert_eq!(newest0["switches_unconfirmed"], true, "a read after a refused write with the refused switches");
    let refs = &snaps["snapshots"];
    assert!(refs.as_array().unwrap().iter().all(|s| s["id"].is_string()));
    let p = m.ok("parameter_snapshot", json!({ "installation": "inst-a", "id": refs[0]["id"] }));
    assert_eq!(p["snapshot"]["id"], refs[0]["id"]);
    let g0: Vec<&Value> = p["switches"].as_array().unwrap().iter().filter(|s| s["group"] == 0 && s["bit"].as_u64().unwrap() >= 3).collect();
    assert!(g0.iter().all(|s| s["meaning"] == "firmware_dependent" && s.get("name").is_none()));
    let cmp = m.ok("parameter_snapshot", json!({ "installation": "inst-a", "id": newest0["id"], "compare_to": refs[3]["id"] }));
    assert!(cmp["switches"].as_array().unwrap().iter().any(|s| s["changed"] == true));

    let arch = m.ok("bms_history", json!({ "installation": "inst-a", "pack": 0 }));
    assert!(arch["records"].as_array().unwrap().iter().all(|x| x.get("id").is_none()));
    assert_eq!(arch["records"][0]["clock_valid"], true);
    assert_eq!((arch["records"][0]["board"].as_str(), arch["records"][0]["board_ref"].as_str(), arch["records"][0]["event_raw"].as_array().map(Vec::len)), (Some("current"), Some("b1"), Some(8)));
    assert_eq!(arch["records"][1]["clock_valid"], false, "an unset board clock is not made an instant");
    assert!(arch["records"][1].get("t").is_none());

    assert_eq!(m.ok("firmware_logs", json!({ "installation": "inst-a" }))["logs"].as_array().unwrap().len(), 2);
    let pf = m.ok("post_flash_check", json!({ "installation": "inst-a" }));
    assert_eq!((pf["places"][0]["outcome"]["identity"].as_str(), pf["places"][0]["outcome"]["proof"].as_str(), pf["places"][1]["outcome"].is_null()), (Some("match"), Some("unknown"), true));
    let fw = m.ok("firmware_state", json!({ "installation": "inst-a" }));
    assert_eq!(fw["places"][0]["summary"]["release"], "EMU1101-EXT Full 1.6.8");
    assert_eq!(fw["places"][1]["observed"]["ext"]["build_ref"], "unlisted-1", "an unlisted build only by reference");
    assert_eq!(fw["places"][2]["bootloader_pending"]["board"], "current");
    assert_eq!(fw["master"]["release"], "EMU1101-EXT Full 1.6.8");
    let dh = m.ok("diagnosis_history", json!({ "installation": "inst-a" }));
    assert_eq!((dh["zero"]["offsets"][0]["inner_mv"].as_i64(), dh["snapshots"][0]["rows"][0]["inner_mohm"].as_f64()), (Some(10), Some(2.5)));
    let dev = m.ok("device_history", json!({ "installation": "inst-a" }));
    assert_eq!((dev["devices"][0]["label"].as_str(), dev["assignments"][0]["device"].as_str()), (Some("Device 1"), Some("d1")));
    assert_eq!(o["places"][1]["device"]["label"], "Device 1");
    let sessions = m.ok("recording_sessions", json!({ "installation": "inst-a", "from": t(base - 2 * 86_400_000), "to": t(base + 7_200_000) }));
    assert_eq!((sessions["sessions"][0]["bus"].as_str(), sessions["sessions"][0]["source"].as_str()), (Some("unknown"), Some("unknown")), "no bus text, no file name");
    assert!(m.ok("system_rows", json!({ "installation": "inst-a", "from": t(base), "to": t(base + 600_000) }))["rows"].as_array().unwrap().len() > 10);
    let lv = m.ok("latest_values", json!({ "installation": "inst-a" }));
    assert_eq!((lv["packs"][0]["mos_charge_on_pct"].as_f64(), lv["packs"][0]["port_voltage_v"].as_f64(), lv["system"]["dvl_v"].as_f64()), (Some(100.0), Some(53.1), Some(44.8)));
    let cl = m.ok("cell_limits", json!({ "installation": "inst-a" }));
    assert_eq!((cl["packs"][1]["cell_type"].as_str(), cl["packs"][0]["allowed_discharge_a"].as_f64(), cl["reason"].as_str()), (Some("User model 1"), Some(280.0), Some("missing_inputs")));
    assert_eq!(o["places"][1]["parallel"], 2.0);
    let ds = m.ok("cell_datasheet", json!({}));
    assert!(ds["models"].as_array().unwrap().iter().any(|x| x["id"] == "User model 1" && x["capacity"]["nominal_ah"] == 100));
    assert!(m.ok("help_topic", json!({ "id": "topic.healthReport", "lang": "de" }))["page"].is_string());
    assert!(m.ok("sql_schema", json!({}))["views"].is_array());
    let q = m.ok("sql_query", json!({ "installation": "inst-a", "sql": "SELECT pack, count(*) FROM v_pack WHERE site = :site GROUP BY pack" }));
    assert_eq!(q["rows"], json!([[0, 780], [1, 720]]));

    // failures: fixed codes, nothing echoed
    assert_eq!(m.code("live_state", json!({})), "app_not_running");
    assert_eq!(m.code("pack_diagnostics", json!({ "pack": 1, "section": "memory" })), "app_not_running");
    assert_eq!(m.code("installation_overview", json!({ "installation": "nope" })), "unknown_installation");
    assert_eq!(m.code("history_rows", json!({ "installation": "inst-a", "pack": 99, "from": t(base), "to": t(base + 1) })), "invalid_argument");
    assert_eq!(m.code("sql_query", json!({ "installation": "inst-a", "sql": "SELECT site FROM sites -- Private wiring" })), "sql_rejected");
    assert_eq!(m.code("parameter_snapshot", json!({ "installation": "inst-b", "id": refs[0]["id"] })), "not_found");
    assert_eq!(m.code("help_topic", json!({ "id": "gw.example:4196" })), "not_found");
    let (out, err) = m.finish();
    assert!(out.contains("…6789"));
    assert_private(&out, &err, &data);

    // only SQLite's own side files may have appeared; the databases and every other file are unchanged
    let after = files(&data);
    for (name, v) in &before {
        assert_eq!(after.get(name), Some(v), "{name} unchanged");
    }
    for name in after.keys().filter(|n| !before.contains_key(*n)) {
        assert!(name == "history.sqlite-wal" || name == "history.sqlite-shm", "new file {name}");
    }
}

/// A live endpoint that answers like the app (`live::snapshot` / `live::section` of one generation): the published
/// section and snapshot carry the diagnostics, nothing private, and a restricted policy narrows them.
#[cfg(unix)]
#[test]
fn pack_diagnostics_publishes_the_apps_section_and_nothing_private() {
    use openbms_read::diag::{Diag, DiagObs, FullDetection, Section};
    use openbms_read::live::{Bank, Generation, Line, Obs, ObsSource, PackMeta, Request, Ticket};
    use std::os::unix::fs::PermissionsExt;
    let (data, live, _) = dirs("diag", POLICY_ALL);
    std::fs::set_permissions(&live, std::fs::Permissions::from_mode(0o700)).unwrap();
    let listener = std::os::unix::net::UnixListener::bind(live.join(openbms_read::live::SOCKET)).unwrap();
    std::thread::spawn(move || {
        let now = std::time::Instant::now();
        let mut g = Generation { link: 1, installation: Some("inst-a".into()), label: Some(1), labelled: true, source_kind: Some("rs485"), bank: Bank::Confirmed, roster: vec![0, 1], ..Default::default() };
        let t = Ticket { link: 1, poll: None, address: 1, board_rev: 0, seq: 1 };
        let p = openbms_proto::full_detect::Policy { setting: openbms_proto::full_detect::Setting::OEM, effective: openbms_proto::full_detect::Effective::Oem };
        let d = Diag::FullDetection(FullDetection { channel: "uart0", policy: p, limits: None, group0: Some(1), violations: vec![] });
        let mut m = PackMeta::default();
        m.diag.insert(Section::FullDetection, DiagObs { obs: Obs::new(d, t, ObsSource::Read, now, 1), build: None, reason: None, stale: vec![], since: None });
        g.meta.insert(1, m);
        let policy = openbms_read::policy::Policy { enabled: true, ..Default::default() };
        for c in listener.incoming() {
            let Ok(mut c) = c else { continue };
            let mut line = String::new();
            let _ = BufReader::new(&mut c).read_line(&mut line);
            let body = match Request::classify(line.trim_end_matches('\n').as_bytes()) {
                Line::Request(Request::Snapshot) => openbms_read::live::snapshot(&g, &policy, now),
                Line::Request(Request::Pack { address, section }) => openbms_read::live::section(&g, &policy, now, address, section),
                _ => continue,
            };
            let _ = c.write_all(body.to_string().as_bytes());
        }
    });
    let mut m = Mcp::legacy(&data, &live);
    let v = m.ok("pack_diagnostics", json!({ "pack": 1, "section": "full_detection" }));
    assert_eq!((v["status"].as_str(), v["values"]["setting"]["mode"].as_str(), v["installation"].as_str()), (Some("ok"), Some("oem"), Some("inst-a")), "{v}");
    let v = m.ok("pack_diagnostics", json!({ "pack": 0, "section": "clock" }));
    assert_eq!(v["status"], "not_read");
    let s = m.ok("live_state", json!({}));
    assert_eq!(s["firmware"][0]["diagnostics"]["full_detection"], "ok");
    assert_eq!(m.code("pack_diagnostics", json!({ "pack": 16, "section": "clock" })), "invalid_argument");
    assert_eq!(m.code("pack_diagnostics", json!({ "pack": 1, "section": "Clock" })), "invalid_argument");
    let (out, err) = m.finish();
    assert_private(&out, &err, &data);
}

#[test]
fn versioned_requests_need_no_initialize() {
    let (data, live, _) = dirs("versioned", POLICY_ALL);
    let mut m = Mcp::versioned(&data, &live);
    let d = m.request("server/discover", json!({}));
    assert!(d["result"]["supportedVersions"].as_array().unwrap().iter().any(|v| v == "2026-07-28"), "{d}");
    let l = m.request("tools/list", json!({}));
    assert!(l["result"]["tools"].as_array().unwrap().len() >= 17);
    assert!(m.ok("list_installations", json!({}))["installations"].is_array());
    let (out, err) = m.finish();
    assert_private(&out, &err, &data);
}

#[test]
fn a_restricted_scope_hides_the_rest_and_the_expert_tools() {
    let policy = "{\"version\":1,\"enabled\":true,\"scope\":{\"installations\":[\"inst-b\"]},\"full_serials\":false,\"sql\":true}";
    let (data, live, base) = dirs("restricted", policy);
    let mut m = Mcp::legacy(&data, &live);
    let list = m.request("tools/list", json!({}));
    assert!(!list["result"]["tools"].as_array().unwrap().iter().any(|t| t["name"] == "sql_query"), "expert tools hidden");
    assert_eq!(m.code("sql_query", json!({ "installation": "inst-b", "sql": "SELECT 1" })), "not_enabled", "refused even from a cached list");
    let insts = m.ok("list_installations", json!({ "include_archived": true }));
    assert_eq!(insts["installations"].as_array().unwrap().iter().map(|i| i["label"].clone()).collect::<Vec<_>>(), [json!("Installation 2")], "labels stay");
    // excluded and unknown give the same error
    assert_eq!(m.code("installation_overview", json!({ "installation": "inst-a" })), "unknown_installation");
    assert_eq!(m.code("installation_overview", json!({ "installation": "inst-x" })), "unknown_installation");
    assert_eq!(m.code("events", json!({ "installation": "inst-a", "from": t(base), "to": t(base + 1000) })), "unknown_installation");
    assert_eq!(m.code("parameter_snapshot", json!({ "installation": "inst-b", "id": "missing", "compare_to": "missing", "compare_installation": "inst-a" })), "unknown_installation");
    // user models only when a granted installation refers to them
    assert!(!m.ok("cell_datasheet", json!({}))["models"].as_array().unwrap().iter().any(|x| x["source"] == "user"));
    let (out, err) = m.finish();
    assert_private(&out, &err, &data);
}

#[test]
fn access_off_refuses_everything_and_a_policy_change_announces_the_list() {
    let off = "{\"version\":1,\"enabled\":false,\"scope\":\"all\",\"full_serials\":false,\"sql\":false}";
    let (data, live, _) = dirs("off", off);
    let mut m = Mcp::legacy(&data, &live);
    assert_eq!(m.code("guide", json!({})), "not_enabled");
    let first = m.request("tools/list", json!({}));
    assert!(!first["result"]["tools"].as_array().unwrap().iter().any(|t| t["name"] == "sql_schema"));
    std::fs::write(data.join("ai-access.json"), POLICY_ALL).unwrap();
    let second = m.request("tools/list", json!({}));
    assert!(second["result"]["tools"].as_array().unwrap().iter().any(|t| t["name"] == "sql_schema"));
    assert!(m.seen.iter().any(|l| l.contains("notifications/tools/list_changed")), "list_changed after the switch");
    std::fs::write(data.join("ai-access.json"), "{\"version\":2}").unwrap();
    assert_eq!(m.code("guide", json!({})), "restart_required");
    let (out, err) = m.finish();
    assert_private(&out, &err, &data);
}

#[test]
fn a_newer_layout_asks_for_a_restart_and_leaves_the_file_alone() {
    let (data, live, _) = dirs("layout", POLICY_ALL);
    {
        let c = rusqlite::Connection::open(data.join("history.sqlite")).unwrap();
        c.execute("UPDATE meta SET value = ?1 WHERE key = 'migration'", [(openbms_read::schema::HISTORY_MIGRATIONS + 1).to_string()]).unwrap();
        let m = rusqlite::Connection::open(data.join("maintenance.sqlite")).unwrap();
        m.pragma_update(None, "user_version", openbms_read::schema::MAINT_USER_VERSION - 1).unwrap();
    }
    let before = files(&data);
    let mut m = Mcp::legacy(&data, &live);
    assert_eq!(m.code("latest_values", json!({ "installation": "inst-a" })), "layout_older", "the store is read first");
    {
        let c = rusqlite::Connection::open(data.join("maintenance.sqlite")).unwrap();
        c.pragma_update(None, "user_version", openbms_read::schema::MAINT_USER_VERSION).unwrap();
    }
    assert_eq!(m.code("latest_values", json!({ "installation": "inst-a" })), "layout_newer");
    let (out, err) = m.finish();
    assert_private(&out, &err, &data);
    let after = files(&data);
    assert_eq!(after.get("history.sqlite"), before.get("history.sqlite"));
}

#[test]
fn the_tool_list_is_the_checked_in_one() {
    let (data, live, _) = dirs("snapshot", POLICY_ALL);
    let mut m = Mcp::legacy(&data, &live);
    let list = m.request("tools/list", json!({}))["result"].clone();
    drop(m.finish());
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/tools_list.json");
    let text = serde_json::to_string_pretty(&list).unwrap() + "\n";
    if std::env::var("UPDATE_TOOLS_LIST").is_ok() {
        std::fs::write(&path, &text).unwrap();
    }
    assert_eq!(std::fs::read_to_string(&path).unwrap_or_default(), text, "run with UPDATE_TOOLS_LIST=1 after a deliberate change");
}

#[test]
fn the_check_speaks_mcp_to_itself() {
    let (data, live, _) = dirs("check", POLICY_ALL);
    let out = Command::new(env!("CARGO_BIN_EXE_openbms-mcp-harness")).args(["--mcp", "--check", "--data-dir"]).arg(&data).arg("--live-dir").arg(&live).stdin(Stdio::null()).output().unwrap();
    assert!(out.status.success());
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["data_root"], "found");
    assert_eq!((v["history"].as_str(), v["maintenance"].as_str()), (Some("ok"), Some("ok")));
    assert_eq!((v["discover"].as_str(), v["guide"].as_str(), v["live"].as_str()), (Some("ok"), Some("ok"), Some("app_not_running")));
    assert_eq!(v["policy"]["enabled"], true);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(!text.contains(&data.display().to_string()));
}

#[test]
fn a_malformed_mcp_argument_exits_with_2() {
    for args in [&["--mcpx"][..], &["--mcp", "--bogus"]] {
        let out = Command::new(env!("CARGO_BIN_EXE_openbms-mcp-harness")).args(args).stdin(Stdio::null()).output().unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert!(out.stdout.is_empty());
    }
}
