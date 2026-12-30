import { describe, expect, it } from "vitest";
import VECTORS from "./generated/mcp.vectors.json";
import { protocolOf } from "./calibration";
import { packState, type SocStoreRead } from "./api";
import { hardStopChoice } from "./access";
import { socView } from "./remoteDiag";
import { resolutionMilliohm } from "./diag/calc";
import { parseDiag } from "./diag/store";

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

  it("reads the operating state like packState, combined bits included", () => {
    expect(VECTORS.pack_state.length).toBe(256);
    for (const [bits, state] of VECTORS.pack_state) expect(packState(bits as number), String(bits)).toBe(state);
  });

  it("chooses the hard stop like hardStopChoice", () => {
    expect(VECTORS.hard_stop_choice.length).toBe(7 * 256);
    for (const [g, f, enabled, inherited] of VECTORS.hard_stop_choice) {
      expect(hardStopChoice(g as number, f as number), `${g}/${f}`).toEqual({ enabled, inherited });
    }
  });

  it("takes the stored SOC like socView", () => {
    expect(VECTORS.soc_view.length).toBe(128);
    for (const c of VECTORS.soc_view) {
      const v = socView(c.read as unknown as SocStoreRead);
      const close = (a: number | null, b: number | null) => (a === null || b === null ? a === b : Math.abs(a - b) < 1e-9);
      expect([v.record !== null, close(v.stored, c.stored), close(v.delta, c.delta)], JSON.stringify(c.read)).toEqual([c.record, true, true]);
    }
  });

  it("bounds a resistance like resolutionMilliohm", () => {
    expect(VECTORS.diag_resolution.length).toBe(6);
    for (const [i, r] of VECTORS.diag_resolution) expect(Math.abs(resolutionMilliohm(i as number) - (r as number)), String(i)).toBeLessThan(1e-9);
  });

  it("reads a stored diagnosis like parseDiag", () => {
    expect(VECTORS.diag_parse.length).toBe(6);
    for (const c of VECTORS.diag_parse) {
      const d = parseDiag(c.input);
      const offsets = Object.fromEntries(Object.entries(d.offsets).map(([a, o]) => [a, [o.inner ?? null, o.outer?.bus ?? null, o.outer?.switch ?? null]]));
      expect({ offsets, snapshots: d.snapshots.length }, JSON.stringify(c.input)).toEqual({ offsets: c.offsets, snapshots: c.snapshots });
    }
  });
});
