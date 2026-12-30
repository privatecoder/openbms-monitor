import { describe, expect, it } from "vitest";
import VECTORS from "./generated/mcp.vectors.json";
import { protocolOf } from "./calibration";
import { packState, type SocStoreRead } from "./api";
import { hardStopChoice } from "./access";
import { socView } from "./remoteDiag";
import { resolutionMilliohm } from "./diag/calc";
import { parseDiag } from "./diag/store";
import { assignedNow, parseDevices } from "./devices";
import type { SystemValues, Telemetry } from "./api";
import { bankState, bankTotals, coversBank, groupTotals, masterScope } from "./bankTotals";
import { checkPairs, pairedMeans, validPairs, type PackSample, type Pair, type PairCheck } from "./pairs";
import { PAIR_WINDOW_MS } from "./livePairs";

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

  it("reads the devices like parseDevices and assignedNow", () => {
    expect(VECTORS.devices.length).toBe(3);
    for (const c of VECTORS.devices) {
      const d = parseDevices(c.input);
      const now = Array.from({ length: 16 }, (_, p) => { const x = assignedNow(d, p); return x ? d.defs.indexOf(x) + 1 : null; });
      expect({ devices: d.defs.length, now }, JSON.stringify(c.input)).toEqual({ devices: c.devices, now: c.now });
    }
  });

  it("totals the bank like bankTotals, masterScope, coversBank, groupTotals and bankState", () => {
    const B = (VECTORS as unknown as { bank: {
      totals: { fresh: Telemetry[]; listed: number[]; system: SystemValues | null; totals: Record<string, unknown>; covers: (boolean | null)[]; state: string }[];
      groups: { fresh: Telemetry[]; soc: number | null; current: number; power: number; spread: number | null }[];
      scopes: { profile: { slaves: number | null; marker: string | null } | null; monitored: number[]; scope: unknown }[];
    } }).bank;
    expect(B.totals.length).toBe(24);
    const num = (x: number) => (Number.isFinite(x) ? x : null);
    const close = (a: unknown, b: unknown) => (typeof a === "number" && typeof b === "number" ? Math.abs(a - b) < 1e-9 : a === b);
    for (const c of B.totals) {
      const t = bankTotals(c.fresh, c.listed.length, c.system);
      const got = { voltage: num(t.voltage), current: num(t.current), soc: num(t.soc), fullAh: t.fullAh, remainAh: t.remainAh };
      for (const k of Object.keys(got) as (keyof typeof got)[]) expect(close(got[k], c.totals[k]), `${k} ${JSON.stringify(c)}`).toBe(true);
      expect(t.source).toEqual(c.totals.source);
      const covers = [null, 1, 2, 3, 4].map((e) => (c.system ? coversBank(c.fresh.map((x) => ({ address: x.address, telemetry: x })), c.listed, c.system, e) : null));
      expect(covers, JSON.stringify(c)).toEqual(c.covers);
      expect(bankState(c.system, t.current, c.fresh.length > 0)).toBe(c.state);
    }
    for (const c of B.groups) {
      const g = groupTotals(c.fresh);
      expect([num(g.soc), g.current, g.power, g.spread].every((x, i) => close(x, [c.soc, c.current, c.power, c.spread][i])), JSON.stringify(c)).toBe(true);
    }
    expect(B.scopes.length).toBe(28);
    for (const c of B.scopes) expect(masterScope(c.profile, c.monitored), JSON.stringify(c)).toEqual(c.scope);
  });

  it("pairs answers and checks pairs like pairedMeans, validPairs and checkPairs (hysteresis carried)", () => {
    const P = (VECTORS as unknown as { pairs: {
      means: { plus: PackSample[]; minus: PackSample[]; now: number; out: unknown }[];
      valid: { pairs: Pair[]; present: number[]; out: Pair[] }[];
      steps: { pairs: Pair[]; current: Record<string, number>; soc: Record<string, number>; port: Record<string, number>; prev: PairCheck[]; out: PairCheck[] }[];
    } }).pairs;
    expect(P.means.length).toBeGreaterThan(5);
    for (const c of P.means) expect(pairedMeans(c.plus, c.minus, c.now, PAIR_WINDOW_MS) ?? null, JSON.stringify(c)).toEqual(c.out);
    for (const c of P.valid) expect(validPairs(c.pairs, c.present), JSON.stringify(c)).toEqual(c.out);
    expect(P.steps.length).toBeGreaterThan(8);
    for (const c of P.steps) {
      const f = (m: Record<string, number>) => (a: number) => m[String(a)];
      expect(checkPairs(c.pairs, f(c.current), c.prev, f(c.soc), f(c.port)), JSON.stringify(c)).toEqual(c.out);
    }
  });
});
