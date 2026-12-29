//! The MCP server as the app runs it (`openbms-monitor --mcp`), with the test-only `--data-dir` and `--live-dir`:
//! the process-level tests run this binary over real stdio pipes.

fn main() {
    let args: Vec<String> = std::env::args().collect();
    std::process::exit(openbms_read::mcp::main(&args));
}
