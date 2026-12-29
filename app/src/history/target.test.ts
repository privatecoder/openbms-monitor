import { describe, expect, it } from "vitest";
import type { HistorySettings, HistoryStatus } from "../api";
import { currentRecording, matchesNone, modeOf, recordingSince, recordsNothing, savedHere, systemCapability, systemOf, targetOf, toggled, withTarget } from "./target";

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

describe("the master's values per installation", () => {
  it("are kept with the target and decide the mode with it", () => {
    const a = withTarget(base, "inst-a", [], true);
    expect(systemOf(a, "inst-a")).toBe(true);
    // B turns its master values off: A stays „only the master“
    const b = withTarget(a, "inst-b", null, false);
    expect([systemOf(b, "inst-a"), systemOf(b, "inst-b")]).toEqual([true, false]);
    expect(modeOf(targetOf(b, "inst-a"), systemOf(b, "inst-a"))).toBe("system");
    // no pack and no master values is a selection of none, not „only the master“
    expect(modeOf([], false)).toBe("pick");
    // a pack change keeps the master choice; „all“ with an own master choice stays an entry
    expect(withTarget(a, "inst-a", [1]).targets["inst-a"]).toEqual({ packs: [1], system: true });
    expect(withTarget(b, "inst-b", null).targets["inst-b"]).toEqual({ packs: null, system: false });
  });
  it("an installation without its own choice follows the global default", () => {
    expect(systemOf({ ...base, system: false }, "inst-x")).toBe(false);
  });
});

describe("what this connection saved", () => {
  const st = (x: Partial<HistoryStatus>): HistoryStatus => ({ settings: base, active: true, path: null, bytes: 0, rows: 0, error: null, ...x });
  it("is shown only for the installation whose connection saved it", () => {
    expect(savedHere(st({ last_site: "inst-a", saved_packs: [1] }), "inst-b", null, [1, 2])).toBeNull();
    expect(savedHere(st({ last_site: "inst-a", saved_packs: [1] }), null, null, [1])).toBeNull();
  });
  it("names chosen and polled packs without a row", () => {
    expect(savedHere(st({ last_site: "inst-a", saved_packs: [1] }), "inst-a", [1, 2, 5], [1, 2, 3])).toMatchObject({ saved: [1], waiting: [2], system: false });
    expect(savedHere(st({ last_site: "inst-b", saved_packs: [] }), "inst-b", null, [0, 1])).toMatchObject({ saved: [], waiting: [0, 1], system: false });
  });
  it("names a saved pack that is silent now apart, and a chosen master without a row", () => {
    // 01 recorded earlier on this connection and has gone silent: not counted as recording on
    expect(savedHere(st({ last_site: "inst-a", saved_packs: [0, 1] }), "inst-a", null, [0, 1], [0])).toMatchObject({ saved: [0], silent: [1], waiting: [] });
    // only the master chosen, no pack: the missing master row is named, not an empty pack list
    expect(savedHere(st({ last_site: "inst-a", saved_packs: [] }), "inst-a", [], [0, 1], [0, 1], true)).toMatchObject({ saved: [], waiting: [], system: false, systemWaiting: true });
    expect(savedHere(st({ last_site: "inst-a", saved_packs: [], saved_system: true }), "inst-a", [], [0], [0], true)).toMatchObject({ system: true, systemWaiting: false });
  });
});

describe("the master's values come from the active source", () => {
  it("the bus used, or the bus the add-on's feed polls; unknown until the feed says", () => {
    expect(systemCapability("bus", "can", null)).toBe(true);
    expect(systemCapability("bus", "pack", "uart1")).toBe(false);
    // the sidebar's bus selector says nothing about a feed
    expect(systemCapability("mqtt", "can", "uart0")).toBe(false);
    expect(systemCapability("mqtt", "pack", "uart1")).toBe(true);
    expect(systemCapability("mqtt", "can", null)).toBeNull();
    expect(systemCapability("mqtt", "can", undefined)).toBeNull();
  });
});

describe("the post-flash check's recording line", () => {
  const st = (x: Partial<HistoryStatus>): HistoryStatus => ({ settings: { ...base, enabled: true }, active: true, path: null, bytes: 0, rows: 0, error: null, last_site: "inst-a", ...x });
  it("waits for this connection after reconnecting to the same installation or restarting the feed", () => {
    const line = (recorder_gen: number | null, first_row: number | null) =>
      recordingSince(currentRecording(st({ recorder_gen, first_row }), 8), "inst-a", true, true);
    expect(line(null, 1000)).toBe("loading");
    expect(line(7, 1000)).toBe("loading");
    expect(line(8, null)).toBe("waiting");
    expect(line(8, 2000)).toEqual({ first: 2000 });
  });
  it("says loading, off, another installation, nothing here, waiting or the recorder's first row", () => {
    expect(recordingSince(null, "inst-a", true, true)).toBe("loading");
    expect(recordingSince(st({ settings: { ...base, enabled: false } }), "inst-a", true, true)).toBe("off");
    expect(recordingSince(st({ last_site: "inst-b", first_row: 5 }), "inst-a", true, true)).toBe("other");
    expect(recordingSince(st({ settings: { ...base, enabled: true, targets: { "inst-a": { packs: [], system: false } } } }), "inst-a", true, true)).toBe("nothing");
    expect(recordingSince(st({}), "inst-a", true, true)).toBe("waiting");
    // the first row of the connection, also when the view comes back later (the recorder keeps it)
    expect(recordingSince(st({ first_row: 1000, last_row: 9000 }), "inst-a", true, true)).toEqual({ first: 1000 });
  });
});
