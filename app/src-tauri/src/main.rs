// Prevents an additional console window on Windows in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // `--mcp`: the read-only MCP server, before any GUI setup; it links nothing of the GUI, transport or writers
    let args: Vec<String> = std::env::args().collect();
    if openbms_read::mcp::wanted(&args) {
        std::process::exit(openbms_read::mcp::main(&args));
    }
    openbms_monitor_lib::run()
}
