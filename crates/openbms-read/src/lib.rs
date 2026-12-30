//! Read-only access to the OpenBMS Monitor data folder, and the MCP server on top of it (`--mcp`).
//!
//! The read-only guarantee is the dependency graph: this crate links no GUI, transport, flash, MQTT, HTTP or writer
//! code (allowed dependencies are checked by `tests/deps.rs`). The app crate uses the query modules for its own
//! commands, so the UI and the MCP server give the same numbers.

pub mod catalog;
pub mod cells;
pub mod cells_schema;
pub mod db;
pub mod derive;
pub mod diag;
pub mod error;
pub mod live;
#[cfg(windows)]
pub mod live_win;
pub mod mcp;
pub mod params_view;
pub mod policy;
pub mod query;
pub mod sanitize;
pub mod schema;
pub mod sql;
pub mod store;
pub mod stored;

#[cfg(any(test, feature = "test-harness"))]
pub mod fixture;
