import { describe, expect, it } from "vitest";
import type { FirmwareImage, FlashSide } from "../api";
import { KEYS, UNITS, type Parameters } from "../params";
import { fromRaw } from "../paramWrite";
import { compare } from "./flash";
import { V } from "./fixtures";
import * as R from "./rules";

const table = (name: string) => {
  const t = V.rules[name];
  if (!t) throw new Error(`no table ${name}`);
  return t.cases;
};
const image = (file: string): FirmwareImage => {
  const e = V.images[file];
  const c = "ok" in e.custom ? e.custom.ok : "ok" in e.strict ? e.strict.ok : null;
  if (!c) throw new Error(`no image ${file}`);
  return c;
};
const info = (id: string | null) => (id ? V.identities[id]?.info ?? null : null);
type Pend = [number, string, string | null][];
const pending = (p: Pend) => p.map(([pack, endpoint, bms_serial]) => ({ pack, endpoint, bms_serial }));
const refusalJson = (r: ReturnType<typeof R.pendingRefusal>) => (r === null ? null : r.kind === "refused" ? JSON.stringify(r) : JSON.stringify({ kind: r.kind, pack: r.pack, endpoint: r.endpoint }));

describe("the simulator's mirrors of the backend's rules (sim.vectors.json)", () => {
  it("confirmation_ok", () => { for (const c of table("confirmation_ok")) expect(R.confirmationOk(...(c.in as [number, boolean, string])), JSON.stringify(c.in)).toBe(c.out); });
  it("series_confirmation_ok", () => { for (const c of table("series_confirmation_ok")) expect(R.seriesConfirmationOk(...(c.in as [number, boolean, string])), JSON.stringify(c.in)).toBe(c.out); });
  it("recovery_confirmation_ok", () => { for (const c of table("recovery_confirmation_ok")) expect(R.recoveryConfirmationOk(...(c.in as [boolean, string])), JSON.stringify(c.in)).toBe(c.out); });
  it("series_order", () => { for (const c of table("series_order")) expect(R.seriesOrder(c.in[0] as number[]), JSON.stringify(c.in)).toEqual(c.out); });
  it("version_fits", () => { for (const c of table("version_fits")) expect(R.versionFits(c.in[0] as string, image(c.in[1] as string)), JSON.stringify(c.in)).toBe(c.out); });
  it("image_answered", () => {
    for (const c of table("image_answered")) {
      const [kind, build, after, other] = c.in as [string, [string, boolean] | null, string | null, boolean];
      expect(R.imageAnswered(kind, build, info(after)?.build_id ?? null, other), JSON.stringify(c.in)).toBe(c.out);
    }
  });
  it("image_result", () => {
    for (const c of table("image_result")) {
      const [file, reported, after, found] = c.in as [string, string | null, string | null, string];
      const img = image(file);
      const b = V.builds.patch.find((x) => x.name === img.release);
      const i = info(after);
      const r = R.imageResult(img, b ? [b.build_id, b.uart0] : null, reported, i ? { version: i.version, build_id: i.build_id } : null, !i && found === "unknown-patch");
      const out = c.out as { result: string; mismatch: string | null };
      expect({ result: r.kind, mismatch: r.kind === "mismatch" ? r.reported : null }, JSON.stringify(c.in)).toEqual({ result: out.result, mismatch: out.mismatch ?? null });
    }
  });
  it("series_clean", () => {
    for (const c of table("series_clean")) {
      const [ok, pend, verdict, after, file] = c.in as [boolean, boolean, string | null, string | null, string];
      expect(R.seriesClean(ok, pend, verdict, after, image(file)), JSON.stringify(c.in)).toBe(c.out);
    }
  });
  it("pending_refusal, pending_same_board, series_pending_refusal", () => {
    for (const c of table("pending_refusal")) expect(refusalJson(R.pendingRefusal(pending(c.in[0] as Pend), c.in[1] as string, c.in[2] as number)), JSON.stringify(c.in)).toBe(c.out);
    for (const c of table("pending_same_board")) expect(refusalJson(R.pendingSameBoard(pending(c.in[0] as Pend), c.in[1] as string, c.in[2] as number, c.in[3] as string | null)), JSON.stringify(c.in)).toBe(c.out);
    for (const c of table("series_pending_refusal")) expect(refusalJson(R.seriesPendingRefusal(pending(c.in[0] as Pend))), JSON.stringify(c.in)).toBe(c.out);
  });
  it("chosen_board", () => {
    for (const c of table("chosen_board")) {
      const r = R.chosenBoard(c.in[0] as string | null, c.in[1] as string | null);
      expect(r === null ? null : JSON.stringify({ kind: "refused", reason: r }), JSON.stringify(c.in)).toBe(c.out);
    }
  });
  it("master_marker_check", () => {
    for (const c of table("master_marker_check")) {
      const [address, kind, fresh, lastOn] = c.in as [number, R.ImageKind, [string, "off" | "on" | "foreign" | null] | null, boolean];
      const f = fresh === null ? null : V.identities[fresh[0]]?.master.kind === "no-0x64" ? "no-0x64" : V.identities[fresh[0]]?.info?.supported ? fresh[1] : null;
      const freshKind = fresh !== null && f === null ? "unreadable" : f;
      const r = freshKind === "unreadable" ? R.masterMarkerCheck(address, kind, null, lastOn, false) : R.masterMarkerCheck(address, kind, freshKind, lastOn, freshKind === "on" && kind !== "maintenance");
      expect(r, JSON.stringify(c.in)).toEqual(c.out);
    }
  });
  it("marker_step", () => {
    for (const c of table("marker_step")) {
      const [trusted, marker, kind, clear] = c.in as [boolean, "on" | "off" | "foreign" | null, R.ImageKind, { ok: number | null } | { err: string }];
      // a failed clear is a connection error in the backend, not a refusal of this rule
      if ("err" in clear) continue;
      const r = R.markerStep(marker, trusted, trusted, kind, clear.ok);
      expect("err" in r ? { err: JSON.stringify({ kind: "refused", reason: r.err }) } : r, JSON.stringify(c.in)).toEqual(c.out);
    }
  });
  it("u0_marker", () => { for (const c of table("u0_marker")) expect(R.u0Marker(...(c.in as [string, boolean, R.ImageKind])), JSON.stringify(c.in)).toEqual(c.out); });
  it("release_target, polling_after_release", () => {
    for (const c of table("release_target")) expect(R.releaseTarget(...(c.in as [number | null, number | null, boolean])), JSON.stringify(c.in)).toBe(c.out);
    for (const c of table("polling_after_release")) expect(R.pollingAfterRelease(c.in[0] as number), JSON.stringify(c.in)).toBe(c.out);
  });
  it("proof_state, proof_serial", () => {
    for (const c of table("proof_state")) expect(R.proofState(...(c.in as [boolean, boolean, boolean])), JSON.stringify(c.in)).toBe(c.out);
    for (const c of table("proof_serial")) expect(R.proofSerial(...(c.in as [string | null, string | null])), JSON.stringify(c.in)).toBe(c.out);
  });
  it("flash_check_compare (the engine's compare)", () => {
    type SideIn = { serial: string | null; p10: number | null; group0: number; charge: FlashSide["charge"] };
    const params = (s: SideIn): Parameters | null => s.p10 === null ? null : {
      address: 0, device_name: "", function_switches: [s.group0, 0, 0, 0, 0, 0, 0, 0],
      parameters: KEYS.map((key, i) => { const raw = i === 10 ? s.p10! : i < 60 ? 1000 + i : i; return { index: i, key, raw, value: fromRaw(i, raw), unit: UNITS[i] }; }),
    };
    const side = (s: SideIn): FlashSide => ({ serial: s.serial, build: null, positive: null, switches: s.p10 === null ? null : [s.group0, 0, 0, 0, 0, 0, 0, 0], charge: s.charge });
    for (const c of table("flash_check_compare")) {
      const [b, a] = c.in as [SideIn, SideIn];
      expect(compare(side(b), side(a), params(b), params(a)), JSON.stringify(c.in)).toEqual(c.out);
    }
  });
  it("serial_states", () => {
    for (const c of table("serial_states")) expect(R.serialStates(c.in[0] as number[], c.in[1] as [number, string | null][], c.in[2] as number[]), JSON.stringify(c.in)).toEqual(c.out);
  });
});
