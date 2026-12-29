import { describe, expect, it } from "vitest";
import VECTORS from "./generated/fulldetect.vectors.json";
import type { FdPolicy, SocExt, SocSnapshot } from "./api";
import { blockerKey, candidateKey, lagging, modeKey, progress, spreadMv, stale, whyNotFull } from "./fullDetectLive";

const snap = (o: Partial<SocSnapshot>, ext: Partial<SocExt> | null): SocSnapshot => ({
  status: 0, native_flags: 0, event6_raw: 0, event1: 0, event2: 0, soc_tenths: 990, current_ca: 150, pack_cv: 5685, cell_max_mv: 3556,
  cell_min_mv: 3548, native_target_cv: 5600, soc_rounded: 99, native_validity: 31, native_low: 31, native_high: 1801, ext_unexpected: false,
  ...o, ext: ext && { high: 1801, low: 31, extra_wait: 0, candidate: 0, blocker: 0, mode: 2, ...ext },
});
const pol = (mode: FdPolicy["setting"]["mode"], effective: FdPolicy["effective"], mv = 3550, spread = 30): FdPolicy =>
  ({ setting: mode === "oem" ? { mode, threshold_mv: 0, spread_mv: 0 } : { mode, threshold_mv: mv, spread_mv: spread }, effective });
const keys = (s: SocSnapshot, p: FdPolicy | null, cells: number | null = 16) => whyNotFull(s, p, cells).map((w) => w.key);
const ACTIVE = pol("active", "active");

describe("the snapshots decode alike in Rust and TS", () => {
  it("keeps the vectors' firmware-consistent states readable", () => {
    const decoded = VECTORS.snapshots.filter((v) => v.snapshot).map((v) => v.snapshot as unknown as SocSnapshot);
    expect(decoded.length).toBeGreaterThan(10);
    // the Light reference: no Full tail
    expect(decoded[0].ext).toBeNull();
    for (const s of decoded) expect(() => whyNotFull(s, null, 16)).not.toThrow();
    // a wrong format and a short answer were refused in Rust
    expect(VECTORS.snapshots.filter((v) => !v.snapshot).length).toBe(2);
  });
});

describe("why a pack is not yet full", () => {
  it("names each blocker by what the data says", () => {
    expect(keys(snap({}, { blocker: 1 }), ACTIVE)).toEqual(["fdl.why.inputs"]);
    // the blocker is the last evaluation's: never set against the spread measured now (11 mV, limit 20 mV)
    const spread = whyNotFull(snap({ cell_max_mv: 3529, cell_min_mv: 3518 }, { blocker: 2 }), pol("active", "active", 3550, 20), 16);
    // the then limit is not known; the limit set now is said apart (0 = off, the UI names it so)
    expect(spread).toEqual([{ key: "fdl.why.spreadNoMax", tone: "warn" }, { key: "fdl.why.spreadLimit", params: { max: 20 } }]);
    expect(whyNotFull(snap({}, { blocker: 2 }), pol("active", "active", 3550, 0), 16)[1]).toEqual({ key: "fdl.why.spreadLimit", params: { max: 0 } });
    // without the setting read: no limit named, no „?“
    expect(keys(snap({}, { blocker: 2 }), null)).toEqual(["fdl.why.spreadNoMax"]);
    expect(keys(snap({ current_ca: -500 }, { blocker: 3 }), ACTIVE)).toEqual(["fdl.why.discharge"]);
    expect(keys(snap({}, { blocker: 4 }), ACTIVE)).toEqual(["fdl.why.blockWaiting"]);
    // the voltage dwell (last evaluation), and apart from it what the values show now (with P65 and the setting)
    expect(whyNotFull(snap({ pack_cv: 5670 }, { blocker: 5, high: 0 }), ACTIVE, 16)).toEqual([
      { key: "fdl.why.voltageHold", params: { n: 0, of: 1801 } }, { key: "fdl.why.voltageLow", params: { pack: 5670, target: 5680 } },
    ]);
    expect(keys(snap({ pack_cv: 5685 }, { blocker: 5, high: 1432 }), ACTIVE)).toEqual(["fdl.why.voltageHold"]);
    // without P65 no claim about the target
    expect(keys(snap({ pack_cv: 5670 }, { blocker: 5, high: 0 }), ACTIVE, null)).toEqual(["fdl.why.voltageHold"]);
    // the low-current dwell; the current now ≥ 3.00 A (≥ 2.80 A with the latch) is said as a measurement
    expect(keys(snap({ current_ca: 300 }, { blocker: 6, low: 0 }), ACTIVE)).toEqual(["fdl.why.currentHold", "fdl.why.currentHigh"]);
    // 2.80–2.99 A after a high current (the latch): its own wording, not „from 3.00 A“
    expect(keys(snap({ current_ca: 285, status: 0x80 }, { blocker: 6, low: 0 }), ACTIVE)).toEqual(["fdl.why.currentHold", "fdl.why.currentHighLatch"]);
    expect(keys(snap({ current_ca: 285 }, { blocker: 6, low: 0 }), ACTIVE)).toEqual(["fdl.why.currentHold"]);
    expect(whyNotFull(snap({ current_ca: 250 }, { blocker: 6, low: 24 }), ACTIVE, 16)).toEqual([{ key: "fdl.why.currentHold", params: { n: 24, of: 31 } }]);
    expect(keys(snap({}, { blocker: 7 }), ACTIVE)).toEqual(["fdl.why.nativeGates"]);
    expect(keys(snap({}, { blocker: 8 }), ACTIVE)).toEqual(["fdl.why.unknown"]);
    expect(keys(snap({}, { blocker: 0 }), ACTIVE)).toEqual([]);
  });
  it("calls a candidate a candidate, never a confirmation", () => {
    expect(keys(snap({ soc_tenths: 985 }, { candidate: 1 }), ACTIVE)).toEqual(["fdl.why.candFinal"]);
    expect(keys(snap({ soc_tenths: 999 }, { candidate: 2, extra_wait: 1 }), ACTIVE)).toEqual(["fdl.why.waitingExtra", "fdl.why.candWait"]);
    expect(keys(snap({}, { candidate: 3 }), ACTIVE)).toEqual(["fdl.why.unknown"]);
    expect(keys(snap({}, { extra_wait: 2 }), ACTIVE)).toEqual(["fdl.why.unknown"]);
  });
  it("tells SOC, the native full flag and waiting apart", () => {
    // 98.9 %: below the OEM's 99.0 % limit, nothing skipped
    expect(keys(snap({ soc_tenths: 989 }, null), null)).toEqual([]);
    // 99.0 % and 99.9 % without the native flag: the OEM skips its final correction
    for (const tenths of [990, 999]) expect(keys(snap({ soc_tenths: tenths }, null), null)).toEqual(["fdl.why.oemSkips"]);
    // 100 % is no proof
    expect(keys(snap({ soc_tenths: 1000 }, null), null)).toEqual(["fdl.why.oemSkips", "fdl.why.notProof"]);
    // the native flag set at 98.9 %: no skip
    expect(keys(snap({ soc_tenths: 989, native_flags: 0x02 }, null), null)).toEqual([]);
    // waiting without the native flag (e.g. at 99.9 %)
    expect(keys(snap({ soc_tenths: 999, event6_raw: 0x02 }, null), null)).toEqual(["fdl.why.waitingNative"]);
  });
  it("shows raw Event6 bit 7 on Full and on Light, without a blocker claim on Light", () => {
    expect(keys(snap({ event6_raw: 0x80 }, { blocker: 1, high: 0, low: 0 }), ACTIVE)).toEqual(["fdl.why.event6", "fdl.why.inputs"]);
    expect(keys(snap({ event6_raw: 0x80, soc_tenths: 980 }, null), null)).toEqual(["fdl.why.event6Light"]);
  });
  it("tells a suspended Active, a Monitor the parameters do not allow and an evaluation lagging the setting apart", () => {
    // suspended: its own line, no blocker statement (blocker 1 comes from it)
    const s = whyNotFull(snap({}, { mode: 3, blocker: 1, high: 0, low: 0 }), pol("active", "suspended"), 16);
    expect(s).toEqual([{ key: "fdl.why.suspended", tone: "alarm" }]);
    // a stored Monitor with effective OEM: the tail zero, EXT observation inactive (not „OEM chosen“)
    expect(keys(snap({}, { mode: 0, blocker: 0, high: 0, low: 0 }), pol("monitor", "oem"))).toEqual(["fdl.why.monitorInactive", "fdl.why.oemSkips"]);
    expect(keys(snap({}, { mode: 0, blocker: 0, high: 0, low: 0 }), pol("oem", "oem"))).toEqual(["fdl.why.evalOem", "fdl.why.oemSkips"]);
    // just saved Active, the snapshot still zero: the lag note and nothing else
    const lag = snap({}, { mode: 0, blocker: 0, high: 0, low: 0, candidate: 0 });
    expect(lagging(lag, ACTIVE)).toBe(true);
    expect(keys(lag, ACTIVE)).toEqual(["fdl.why.lag"]);
    expect(keys(snap({}, { mode: 1, blocker: 5 }), ACTIVE)).toEqual(["fdl.why.lag"]);
    expect(lagging(snap({}, { mode: 2 }), null)).toBe(false);
  });
  it("an unknown evaluated mode allows no conclusion, also with a known setting", () => {
    expect(keys(snap({}, { mode: 4, blocker: 5 }), ACTIVE)).toEqual(["fdl.why.unknown"]);
    expect(keys(snap({}, { mode: 7, blocker: 2, candidate: 1 }), null)).toEqual(["fdl.why.unknown"]);
  });
  it("names every code and keeps unknown ones as numbers", () => {
    expect([0, 1, 2, 3].map(candidateKey)).toEqual(["fdl.cand.c0", "fdl.cand.c1", "fdl.cand.c2", null]);
    expect([0, 7, 8].map(blockerKey)).toEqual(["fdl.block.b0", "fdl.block.b7", null]);
    expect([0, 3, 4].map(modeKey)).toEqual(["fdl.mode.m0", "fdl.mode.m3", null]);
  });
});

describe("the counters", () => {
  it("shows native and EXT progress, the validity low byte never as „not met“ for sure", () => {
    const p = progress(snap({ native_validity: 12, native_high: 2400, native_low: 24 }, { high: 1432, low: 24, blocker: 5, mode: 2 }));
    // a low byte of 12 may be 268: not decidable now; that the last evaluation passed the gate is said apart
    expect(p.map((r) => [r.key, r.n, r.of, r.done, r.past])).toEqual([
      ["fdl.p.validity", 12, 30, null, true], ["fdl.p.nativeV", 2400, 1801, true, undefined], ["fdl.p.nativeI", 24, 31, false, undefined],
      ["fdl.p.extV", 1432, 1801, false, undefined], ["fdl.p.extI", 24, 31, false, undefined],
    ]);
    // always labelled as the raw low byte; ≥ 30 proves the counter ≥ 30
    for (const v of [2, 29, 30, 255]) {
      const r = progress(snap({ native_validity: v }, { blocker: 2, mode: 2 }))[0];
      expect([r.lowByte, r.done]).toEqual([true, v >= 30 ? true : null]);
    }
    // blocker 1: no evidence of a pass either
    const q = progress(snap({ native_validity: 12 }, { blocker: 1, mode: 2 }))[0];
    expect([q.done, q.lowByte, q.past]).toEqual([null, true, false]);
    // an unknown blocker proves no pass; a candidate admitted with no blocker does
    expect(progress(snap({ native_validity: 2 }, { blocker: 255, mode: 2 }))[0].past).toBe(false);
    expect(progress(snap({ native_validity: 2 }, { blocker: 0, candidate: 2, mode: 2 }))[0].past).toBe(true);
    expect(progress(snap({ native_validity: 2 }, { blocker: 0, candidate: 0, mode: 2 }))[0].past).toBe(false);
    expect(progress(snap({ native_validity: 2 }, { blocker: 3, mode: 9 }))[0].past).toBe(false);
    // Light: 2 and 258 look alike, so nothing decided, no past evidence
    const l = progress(snap({ native_validity: 2 }, null))[0];
    expect([l.done, l.past]).toEqual([null, false]);
    // Light: no EXT rows
    expect(progress(snap({}, null)).every((r) => !r.ext)).toBe(true);
    expect(progress(snap({}, { high: 1801, low: 31 })).slice(3).every((r) => r.done)).toBe(true);
  });
  it("marks a snapshot older than 30 s and gives no spread for implausible extremes", () => {
    expect([stale(0, 30_000), stale(0, 30_001)]).toEqual([false, true]);
    expect(spreadMv(snap({ cell_max_mv: 3500, cell_min_mv: 3510 }, null))).toBeNull();
  });
});
