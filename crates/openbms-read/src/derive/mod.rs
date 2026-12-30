//! Rules the MCP server mirrors from the UI's TypeScript. Rust is the reference: `vectors.rs` writes the shared inputs
//! and results to `app/src/generated/mcp.vectors.json`, and `app/src/mcp.vectors.test.ts` runs the TS originals over
//! them, so neither side can change alone.

pub mod bank;
pub mod cells;
pub mod full_detect;
pub mod pairs;
pub mod report;
#[cfg(test)]
mod vectors;
