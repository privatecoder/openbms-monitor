import { describe, expect, it } from "vitest";
import VECTORS from "./generated/mcp.vectors.json";
import { protocolOf } from "./calibration";

// The MCP server's Rust mirrors of UI rules (crates/openbms-read/src/derive/vectors.rs): the TS originals over the same
// inputs give the same results, so neither side can change alone.
describe("the MCP server's mirrors match the UI's rules", () => {
  it("names the CAN protocol like protocolOf", () => {
    expect(VECTORS.can_protocol.length).toBeGreaterThan(30);
    for (const c of VECTORS.can_protocol) {
      const p = protocolOf(c.text);
      expect(p ? { code: p.n, label: p.name } : null, JSON.stringify(c.text)).toEqual(c.protocol);
    }
  });
});
