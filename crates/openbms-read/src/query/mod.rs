//! The read side of the recording, shared by the app's commands and the MCP server, so both give the same numbers.

pub mod balancer;
pub mod cell_analysis;
pub mod health;
pub mod series;

pub(crate) fn e2s(e: rusqlite::Error) -> String {
    e.to_string()
}
