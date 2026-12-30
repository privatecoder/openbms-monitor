//! `openbms-monitor --mcp`: the read-only MCP server over stdio. `main.rs` dispatches here before any GUI setup.
//! stdout carries JSON-RPC only; stderr carries only error codes and numeric reasons (clients may show stderr).

pub mod check;
pub mod ctx;
pub mod cursor;
pub mod out;
pub mod run;
pub mod server;
#[cfg(test)]
pub mod size;
pub mod tools;

use crate::db::DataRoot;
use crate::error::Fail;
use rmcp::ServiceExt;
use std::path::PathBuf;

/// What `--mcp` was asked to do.
#[derive(Debug, PartialEq, Eq)]
pub enum Mode {
    Serve,
    Check,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Args {
    pub mode: Mode,
    pub data_dir: Option<PathBuf>,
    pub live_dir: Option<PathBuf>,
}

/// Whether the process was started as the MCP server (any argument starting with `--mcp`).
pub fn wanted(args: &[String]) -> bool {
    args.iter().skip(1).any(|a| a.starts_with("--mcp"))
}

/// The arguments after the program name: `--mcp`, optionally `--check`; in test builds also `--data-dir <p>` and
/// `--live-dir <p>`. Anything else is refused (exit code 2) before anything starts.
pub fn parse(args: &[String]) -> Option<Args> {
    let mut it = args.iter().skip(1);
    if it.next().map(String::as_str) != Some("--mcp") {
        return None;
    }
    let mut out = Args { mode: Mode::Serve, data_dir: None, live_dir: None };
    // `while let`, not `for`: the test-only flags take their value from the same iterator
    #[allow(clippy::while_let_on_iterator)]
    while let Some(a) = it.next() {
        match a.as_str() {
            "--check" if out.mode == Mode::Serve => out.mode = Mode::Check,
            #[cfg(any(test, feature = "test-harness"))]
            "--data-dir" if out.data_dir.is_none() => out.data_dir = Some(PathBuf::from(it.next()?)),
            #[cfg(any(test, feature = "test-harness"))]
            "--live-dir" if out.live_dir.is_none() => out.live_dir = Some(PathBuf::from(it.next()?)),
            _ => return None,
        }
    }
    Some(out)
}

/// One failure on stderr: its code and numeric reason, nothing else.
pub fn report(f: &Fail) {
    eprintln!("openbms-mcp: {} {}", f.code.as_str(), f.reason);
}

/// The process's memory ceiling for SQLite (it does nothing else).
fn limit_heap() {
    // SAFETY: a plain setter of SQLite's global soft state, called before any connection exists
    unsafe {
        rusqlite::ffi::sqlite3_hard_heap_limit64(256 * 1024 * 1024);
    }
}

/// Entry from `main.rs`: returns the exit code.
pub fn main(args: &[String]) -> i32 {
    let Some(a) = parse(args) else {
        eprintln!("openbms-mcp: invalid_argument 1");
        return 2;
    };
    limit_heap();
    // a panic prints a code only (its message could carry a value): stderr stays codes and numbers
    std::panic::set_hook(Box::new(|_| eprintln!("openbms-mcp: internal 9")));
    let root = match &a.data_dir {
        Some(d) => DataRoot::at(d),
        None => DataRoot::resolve(),
    };
    let env = run::Env { root, live: a.live_dir.clone() };
    let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(_) => {
            eprintln!("openbms-mcp: internal 2");
            return 1;
        }
    };
    match a.mode {
        Mode::Check => rt.block_on(check::run(args)),
        Mode::Serve => rt.block_on(async move {
            let Ok(service) = server::Server::new(env).serve(rmcp::transport::stdio()).await else {
                eprintln!("openbms-mcp: internal 3");
                return 1;
            };
            let _ = service.waiting().await;
            0
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(a: &[&str]) -> Vec<String> {
        std::iter::once("openbms-monitor").chain(a.iter().copied()).map(String::from).collect()
    }

    #[test]
    fn arguments_are_strict() {
        assert!(wanted(&v(&["--mcp"])) && wanted(&v(&["--mcpx"])) && !wanted(&v(&[])) && !wanted(&v(&["--other"])));
        assert_eq!(parse(&v(&["--mcp"])).unwrap().mode, Mode::Serve);
        assert_eq!(parse(&v(&["--mcp", "--check"])).unwrap().mode, Mode::Check);
        for bad in [&["--mcpx"][..], &["--mcp", "--check", "--check"], &["--mcp", "x"], &["--mcp", "--data-dir"], &["x", "--mcp"]] {
            assert_eq!(parse(&v(bad)), None, "{bad:?}");
        }
    }
}
