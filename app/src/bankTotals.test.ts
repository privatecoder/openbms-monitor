import { describe, expect, it } from "vitest";
import type { SystemValues, Telemetry } from "./api";
import { bankTotals, coversBank, masterScope } from "./bankTotals";

const tm = (current: number, full = 280, remain = 140, v = 53.2) =>
  ({ current, pack_voltage: v, full_capacity_ah: full, remaining_capacity_ah: remain, cell_voltages: [], cell_temperatures: [] }) as unknown as Telemetry;
const at = (...xs: [number, Telemetry][]) => xs.map(([address, telemetry]) => ({ address, telemetry }));
const sys = (total: number) => ({ voltage: 53, current: -40, soc: 60, total_capacity_ah: total }) as unknown as SystemValues;

describe("bank totals", () => {
  it("names a partial sum and never sums nothing to 0 A", () => {
    const part = bankTotals([tm(10), tm(12)], 3, null);
    expect(part.current).toBeCloseTo(22);
    expect(part.source).toEqual({ kind: "sum", fresh: 2, of: 3 });
    const none = bankTotals([], 3, null);
    expect(none.source).toEqual({ kind: "none" });
    expect(Number.isNaN(none.current) && Number.isNaN(none.soc) && Number.isNaN(none.voltage)).toBe(true);
    expect(bankTotals([tm(10)], 1, sys(280)).source).toEqual({ kind: "master" });
  });
  it("compares cell limits with the master's only when the packs are its bank", () => {
    expect(coversBank(at([0, tm(1)], [1, tm(1)]), [0, 1], sys(560))).toBe(true);
    // one address chosen under a master of two packs
    expect(coversBank(at([0, tm(1)]), [0], sys(560))).toBe(false);
    // a listed pack has not answered
    expect(coversBank(at([0, tm(1)]), [0, 1], sys(280))).toBe(false);
    expect(coversBank(at([0, tm(1)]), [0], sys(0))).toBe(false);
  });
  it("prefers the master's own pack count to the capacity check", () => {
    // aged packs: their learned capacities fall short of a rated total, yet all three the master polls are listed
    expect(coversBank(at([0, tm(1, 250)], [1, tm(1, 250)], [2, tm(1, 250)]), [0, 1, 2], sys(840), 3)).toBe(true);
    expect(coversBank(at([0, tm(1, 250)], [1, tm(1, 250)], [2, tm(1, 250)]), [0, 1, 2], sys(840))).toBe(false);
    // one address chosen under a master of three: not its bank, whatever the capacities say
    expect(coversBank(at([0, tm(1, 840)]), [0], sys(840), 3)).toBe(false);
  });
  it("needs exactly the addresses the master polls: an extra or a substituted one is not its bank", () => {
    // the master reports one slave (00, 01); an extra discovered 02 is not covered by its limits
    expect(coversBank(at([0, tm(1)], [1, tm(1)], [2, tm(1)]), [0, 1, 2], sys(560), 2)).toBe(false);
    // the same count, but 02 in place of 01
    expect(coversBank(at([0, tm(1)], [2, tm(1)]), [0, 2], sys(560), 2)).toBe(false);
    expect(coversBank(at([0, tm(1)], [1, tm(1)]), [0, 1], sys(560), 2)).toBe(true);
  });
});

describe("what the master's system values cover", () => {
  it("itself and the slaves it polls now; halted only itself; unknown without a profile", () => {
    expect(masterScope({ slaves: 2, marker: "off" }, [0, 1, 2])).toEqual({ kind: "whole", count: 3, of: 3 });
    // marker on: only its own pack, whatever is monitored (also a fixed 01 or 00)
    expect(masterScope({ slaves: 2, marker: "on" }, [0, 1, 2])).toEqual({ kind: "master", count: 1, of: 1 });
    expect(masterScope({ slaves: 2, marker: "on" }, [1])).toMatchObject({ kind: "master" });
    expect(masterScope({ slaves: 2, marker: "on" }, [0])).toMatchObject({ kind: "master" });
    // a fixed address inside 00…N: the totals are the bank's 00…N
    expect(masterScope({ slaves: 2, marker: "off" }, [1])).toEqual({ kind: "whole", count: 3, of: 3 });
    expect(masterScope({ slaves: 0, marker: "off" }, [0])).toEqual({ kind: "whole", count: 1, of: 1 });
    // a monitored pack outside 00…N is not covered
    expect(masterScope({ slaves: 0, marker: "off" }, [0, 1, 2])).toEqual({ kind: "part", count: 1, of: 3 });
    // unknown coverage: no claim
    expect(masterScope({ slaves: null, marker: null }, [1])).toBeNull();
    expect(masterScope(null, [0, 1, 2])).toBeNull();
  });
});
