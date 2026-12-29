import { describe, expect, it } from "vitest";
import type { HistorySettings } from "../api";
import { matchesNone, modeOf, recordsNothing, targetOf, toggled, withTarget } from "./target";

const base: HistorySettings = { enabled: true, targets: {}, system: true, interval_s: 0, keep_full_days: 30, keep_minutes_days: 0 };

describe("recording target per installation", () => {
  it("keeps each installation's choice apart", () => {
    const a = withTarget(base, "inst-a", [2, 1]);
    expect(targetOf(a, "inst-a")).toEqual([1, 2]);
    expect(targetOf(a, "inst-b")).toBeNull();
    expect(targetOf(a, null)).toBeNull();
    // back to „all“ removes only that entry
    expect(withTarget(withTarget(a, "inst-b", []), "inst-a", null).targets).toEqual({ "inst-b": { packs: [] } });
  });
  it("deselecting the last pack leaves none, not all", () => {
    expect(toggled([3], [1, 2, 3], [3], false)).toEqual([]);
    expect(modeOf(toggled([3], [1, 2, 3], [3], false))).toBe("system");
    // from „all“ the known packs are the start
    expect(toggled(null, [1, 2, 3], [2], false)).toEqual([1, 3]);
    expect(modeOf(null)).toBe("all");
    expect(modeOf([1])).toBe("pick");
  });
  it("warns when a selection matches no pack answering or nothing is recorded", () => {
    expect(matchesNone([4], [1, 2])).toBe(true);
    expect(matchesNone([2], [1, 2])).toBe(false);
    expect(matchesNone([4], [])).toBe(false);
    expect(matchesNone(null, [1])).toBe(false);
    expect(recordsNothing([], false)).toBe(true);
    expect(recordsNothing([], true)).toBe(false);
    expect(recordsNothing(null, false)).toBe(false);
  });
});
