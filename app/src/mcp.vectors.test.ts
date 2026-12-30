import { describe, expect, it } from "vitest";
import cellUris from "../../crates/openbms-read/tests/cell-uris.json";
import models from "../../data/cells/cells.json";
import VECTORS from "./generated/mcp.vectors.json";
import { protocolOf } from "./calibration";
import { packState, type SocStoreRead } from "./api";
import { hardStopChoice } from "./access";
import { socView } from "./remoteDiag";
import { resolutionMilliohm } from "./diag/calc";
import { parseDiag } from "./diag/store";
import { assignedNow, parseDevices } from "./devices";
import type { FdPolicy, SocSnapshot, SystemValues, Telemetry } from "./api";
import { whyNotFull } from "./fullDetectLive";
import type { HealthReport } from "./api";
import { packRows, type PackRow } from "./history/report";
import { bankState, bankTotals, coversBank, groupTotals, masterScope } from "./bankTotals";
import { checkPairs, pairedMeans, validPairs, type PackSample, type Pair, type PairCheck } from "./pairs";
import { PAIR_WINDOW_MS } from "./livePairs";
import bundledCells from "../../data/cells/cells.json";
import type { Cell } from "./cells/types";
import { allowedChargeRate, effectiveChargeRange } from "./cells/rules";
import { allowedChargeA, allowedDischargeA, standardChargeA } from "./cells/packCheck";
import { paramFindings, paramLimits } from "./cells/paramCheck";
import { dbErrors } from "./cells/validate";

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

  it("applies the datasheet like rules.ts, packCheck.ts and paramCheck.ts", () => {
    const C = (VECTORS as unknown as { cells: {
      synthetic: Record<string, Cell>;
      cases: { cell: string; range: [number, number] | null; rates: [number, number | null, number | null][]; allowed: [number, number[], number | null, number | null, number | null][];
        standard: [number, number | null][]; limits: [number, number, [number, string, number][]][]; findings: [number, number[], [number, string][]][] }[];
    } }).cells;
    const cellOf = (id: string): Cell => C.synthetic[id] ?? (bundledCells as unknown as Cell[]).find((c) => c.id === id)!;
    expect(C.cases.length).toBeGreaterThan(30);
    const close = (a: number | null | undefined, b: number | null) => (a === undefined || a === null ? b === null : b !== null && Math.abs(a - b) < 1e-9);
    for (const c of C.cases) {
      const cell = cellOf(c.cell);
      const r = effectiveChargeRange(cell);
      expect(r ? [r.min, r.max] : null, c.cell).toEqual(c.range);
      for (const [t, soc, rate] of c.rates) expect(close(allowedChargeRate(cell, t, soc ?? undefined), rate), `${c.cell} ${t} ${soc}`).toBe(true);
      for (const [n, temps, soc, chg, dis] of c.allowed) {
        expect(close(allowedChargeA(cell, n, temps, soc ?? undefined), chg), `${c.cell} charge ${n} ${temps} ${soc}`).toBe(true);
        expect(close(allowedDischargeA(cell, n, temps), dis), `${c.cell} discharge ${n} ${temps}`).toBe(true);
      }
      for (const [n, a] of c.standard) expect(close(standardChargeA(cell, n), a), `${c.cell} standard`).toBe(true);
      for (const [n, series, limits] of c.limits) {
        const got = [...paramLimits(cell, n, series)].map(([i, l]) => [i, l.kind, l.limit]);
        expect(got.length, c.cell).toBe(limits.length);
        got.forEach(([i, k, l], x) => expect([i, k, close(l as number, limits[x][2])], `${c.cell} ${i}`).toEqual([limits[x][0], limits[x][1], true]));
      }
      for (const [n, values, findings] of c.findings) expect([...paramFindings(cell, n, values)], `${c.cell} ${n}`).toEqual(findings);
    }
  });

  it("rates the packs of a health report like packRows", () => {
    const R = (VECTORS as unknown as { pack_rows: { report: HealthReport; out: PackRow[] }[] }).pack_rows;
    expect(R.length).toBe(8);
    for (const c of R) expect(packRows(c.report), JSON.stringify(c.report.packs.map((p) => p.pack))).toEqual(c.out);
  });

  it("checks the reader's URI cases against the app validator", () => {
    const model = models[0];
    for (const [url, accepted] of cellUris) {
      expect(dbErrors([{ ...model, datasheet: { ...model.datasheet, url } }]).length === 0, String(url)).toBe(accepted);
    }
  });

  it("takes a user cell file exactly when dbErrors finds nothing", () => {
    const U = (VECTORS as unknown as { user_cells: { name: string; file: unknown; ok: boolean }[] }).user_cells;
    expect(U.length).toBeGreaterThan(20);
    for (const c of U) expect(dbErrors(c.file).length === 0, `${c.name}: ${dbErrors(c.file).join("; ")}`).toBe(c.ok);
  });

  it("says why a pack is not full like whyNotFull", () => {
    const F = (VECTORS as unknown as { why_not_full: { snapshot: SocSnapshot; policy: FdPolicy | null; cells: number | null; out: { key: string; params: Record<string, unknown> | null }[] }[] }).why_not_full;
    expect(F.length).toBeGreaterThan(200);
    for (const c of F) {
      const got = whyNotFull(c.snapshot, c.policy, c.cells).map((w) => ({ key: w.key, params: w.params ?? null }));
      expect(got, JSON.stringify(c)).toEqual(c.out);
    }
  });
});
