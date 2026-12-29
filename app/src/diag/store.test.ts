import { describe, expect, it } from "vitest";
import type { PackEntry } from "../store";
import { FRESH_MS, freshOnly, isFresh, measureRows, olderBaselines, rating, zeroOffsets } from "./store";

const NOW = 1_000_000;
const pack = (address: number, current: number, age: number, ok = true): PackEntry => ({
  address, error: null, status: null, statusUpdated: 0, statusOk: false, telemetryOk: ok, updated: NOW - age,
  telemetry: { current, pack_voltage: 53.0, port_voltage: 53.1 } as PackEntry["telemetry"],
});

describe("diagnosis freshness", () => {
  it("counts only a poll that answered and is recent", () => {
    expect(isFresh(pack(1, 0, 1000), NOW)).toBe(true);
    expect(isFresh(pack(1, 0, FRESH_MS + 1), NOW)).toBe(false);
    // a failed poll keeps old values: not fresh, however recent the last good answer
    expect(isFresh(pack(1, 0, 1000, false), NOW)).toBe(false);
  });

  it("zeroes fresh packs only and keeps an old pack's earlier offsets", () => {
    const prev = { 2: { inner: 0.05, outer: { bus: 0.02 } }, 7: { inner: 0.01 } };
    const z = zeroOffsets([pack(1, 0, 1000), pack(2, 0, 60_000)], prev, { bus: 53.2, perPair: {} }, [], NOW, 500)!;
    expect(z.old).toEqual([2]);
    expect(z.offsets[1].inner).toBeCloseTo(0.1);
    expect(z.offsets[1].outer?.bus).toBeCloseTo(0.1);
    // kept with the time of the zeroing they came from, so they never look newly measured
    expect(z.offsets[2]).toEqual({ ...prev[2], at: 500 });
    expect(z.offsets[1].at).toBe(NOW);
    // a pack that does not answer at all keeps its offsets as well
    expect(z.offsets[7]).toEqual({ ...prev[7], at: 500 });
    expect(olderBaselines(z.offsets, NOW)).toEqual([{ address: 2, at: 500 }, { address: 7, at: 500 }]);
    // offsets saved before the time was kept per pack count as of the zeroing
    expect(olderBaselines({ 1: { inner: 0.1 } }, NOW)).toEqual([]);
    // nothing fresh: nothing to save
    expect(zeroOffsets([pack(2, 0, 60_000)], prev, { perPair: {} }, [], NOW)).toBeNull();
  });

  it("refuses an empty measurement and leaves old packs out of it", () => {
    const off = { 1: { inner: 0.1, outer: { bus: 0.1 } }, 2: { inner: 0.1, outer: { bus: 0.1 } } };
    const m = measureRows([pack(1, 20, 1000), pack(2, 20, 60_000)], off, "bus", { bus: 53.3, perPair: {} }, [], NOW);
    expect(Object.keys(m.rows!)).toEqual(["1"]);
    expect(m.old).toEqual([2]);
    expect(measureRows([pack(2, 20, 60_000)], off, "bus", { bus: 53.3, perPair: {} }, [], NOW).rows).toBeNull();
  });

  it("a silent pack's retained estimate is left out of what is compared", () => {
    expect(freshOnly({ 1: 2.5, 2: 9.9 }, [1])).toEqual({ 1: 2.5 });
  });

  it("a stored outer finding never hides that a pack has no current values", () => {
    expect(rating({ live: false, innerHigh: false, outerHigh: true, zeroed: true })).toEqual({ live: "noFresh", outer: true });
    expect(rating({ live: true, innerHigh: true, outerHigh: true, zeroed: true })).toEqual({ live: "inner", outer: true });
    expect(rating({ live: true, innerHigh: false, outerHigh: false, zeroed: false })).toEqual({ live: null, outer: false });
    // „unauffällig“ only from a comparison: a value of its own and a fresh pack with one to compare with
    expect(rating({ live: true, innerHigh: false, outerHigh: false, zeroed: true, measured: false, peers: 1 }).live).toBe("awaiting");
    expect(rating({ live: true, innerHigh: false, outerHigh: false, zeroed: true, measured: true, peers: 0 }).live).toBe("noPeer");
    expect(rating({ live: true, innerHigh: false, outerHigh: false, zeroed: true, measured: true, peers: 1 }).live).toBe("ok");
  });
});
