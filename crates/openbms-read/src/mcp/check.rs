//! `--mcp --check`: the app's "Check" button. It starts this executable once more with `--mcp` and speaks real MCP
//! framing to it (a versioned `server/discover`, then `tools/call` of `guide` and `live_state`), exactly the path a
//! client takes, and checks data root, layouts and policy directly. Prints one JSON object of codes on stdout.

use crate::db::{self, DataRoot, DbFile, Deadline};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

fn meta() -> Value {
    json!({ "io.modelcontextprotocol/protocolVersion": "2026-07-28", "io.modelcontextprotocol/clientInfo": { "name": "openbms-check", "version": "1" }, "io.modelcontextprotocol/clientCapabilities": {} })
}

fn code_of(r: Result<db::ReadTxn, crate::error::Fail>) -> &'static str {
    match r {
        Ok(_) => "ok",
        Err(f) => f.code.as_str(),
    }
}

/// The child's answers by id, within the time left.
fn exchange(args: &[String], requests: &[Value]) -> Option<Vec<Value>> {
    let exe = std::env::current_exe().ok()?;
    // the same arguments minus --check (test builds forward --data-dir / --live-dir)
    let forwarded: Vec<&String> = args.iter().skip(1).filter(|a| a.as_str() != "--check").collect();
    let mut child = Command::new(exe).args(forwarded).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
    let mut stdin = child.stdin.take()?;
    let stdout = child.stdout.take()?;
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    let mut answers = vec![];
    let until = std::time::Instant::now() + Duration::from_secs(20);
    for r in requests {
        let ok = writeln!(stdin, "{r}").is_ok() && stdin.flush().is_ok();
        if !ok {
            break;
        }
        let id = r["id"].clone();
        while let Ok(line) = rx.recv_timeout(until.saturating_duration_since(std::time::Instant::now()).min(Duration::from_secs(10))) {
            let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
            if v["id"] == id {
                answers.push(v);
                break;
            }
        }
    }
    drop(stdin);
    reap(&mut child, Duration::from_secs(3));
    Some(answers)
}

/// Wait for the child at most `limit` after EOF, then end it: the check never hangs on it.
pub fn reap(child: &mut std::process::Child, limit: Duration) {
    let until = std::time::Instant::now() + limit;
    while std::time::Instant::now() < until {
        if let Ok(Some(_)) = child.try_wait() {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn tool_code(answer: Option<&Value>) -> Value {
    match answer {
        None => json!("no_answer"),
        Some(a) if a["result"]["isError"] == json!(true) => a["result"]["structuredContent"]["code"].clone(),
        Some(a) if a.get("result").is_some() => json!("ok"),
        Some(_) => json!("protocol_error"),
    }
}

pub async fn run(args: &[String]) -> i32 {
    let args = args.to_vec();
    let report = tokio::task::spawn_blocking(move || {
        let a = super::parse(&args);
        let root = match a.as_ref().and_then(|a| a.data_dir.as_ref()) {
            Some(d) => DataRoot::at(d),
            None => DataRoot::resolve(),
        };
        let policy = match crate::policy::load(root.as_ref()) {
            Ok(p) => json!({ "enabled": true, "restricted": p.scope.restricted(), "full_serials": p.full_serials, "sql": p.sql_allowed() }),
            Err(f) => json!({ "enabled": false, "code": f.code.as_str() }),
        };
        let reqs = [
            json!({ "jsonrpc": "2.0", "id": 1, "method": "server/discover", "params": { "_meta": meta() } }),
            json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": { "_meta": meta(), "name": "guide", "arguments": {} } }),
            json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": { "_meta": meta(), "name": "live_state", "arguments": {} } }),
        ];
        let answers = exchange(&args, &reqs).unwrap_or_default();
        // the layout checks get their own budget, after the exchange
        let dl = Deadline::after(Duration::from_secs(3));
        let discover = answers.iter().find(|a| a["id"] == 1);
        json!({
            "data_root": if root.is_some() { "found" } else { "missing" },
            "history": code_of(db::open(root.as_ref(), DbFile::History, &dl, |_| Ok(()))),
            "maintenance": code_of(db::open(root.as_ref(), DbFile::Maintenance, &dl.within(db::MAINT_BUDGET), |_| Ok(()))),
            "policy": policy,
            "discover": if discover.is_some_and(|d| d.get("result").is_some()) { "ok" } else { "failed" },
            "guide": tool_code(answers.iter().find(|a| a["id"] == 2)),
            "live": tool_code(answers.iter().find(|a| a["id"] == 3)),
        })
    })
    .await
    .unwrap_or_else(|_| json!({ "internal": true }));
    println!("{report}");
    0
}
