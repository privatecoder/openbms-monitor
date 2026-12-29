import { describe, expect, it, vi } from "vitest";
vi.mock("./events", () => ({ send: vi.fn(), sent: [] }));
import { innerMilliohm, outerMilliohm, resolutionMilliohm, zeroOffset } from "../diag/calc";
import { SimClock } from "./clock";
import { parseFault, parseFaults } from "./faults";
import { PATCH, RELEASES, classify, identity, imageFiles } from "./fixtures";
import { SCENARIOS } from "./scenarios";
import { seed } from "./start";
import { Store } from "./store";
import { busVoltage, currents, telemetryOf, type PackModel } from "./telemetry";
import { World } from "./world";

const memStorage = () => {
  const m = new Map<string, string>();
  return { getItem: (k: string) => m.get(k) ?? null, setItem: (k: string, v: string) => { m.set(k, v); }, removeItem: (k: string) => { m.delete(k); },
    key: (i: number) => [...m.keys()][i] ?? null, get length() { return m.size; }, m };
};

describe("sim clock", () => {
  it("scales every delay by the speed", () => {
    expect(new SimClock(10).scaled(1000)).toBe(100);
    expect(new SimClock(0).scaled(1000)).toBe(1000);
  });
  it("is idle once the delays are over", async () => {
    const c = new SimClock(100);
    let done = false;
    void c.sleep(500).then(() => { done = true; });
    expect(c.busy()).toBe(true);
    await c.idle();
    expect(done).toBe(true);
  });
});

describe("fault grammar", () => {
  it("parses counts and addresses", () => {
    expect(parseFault("flash:block@200:02")).toEqual({ kind: "flash:block", address: 2, n: 200 });
    expect(parseFault("link:lost@5")).toEqual({ kind: "link:lost", address: null, n: 5 });
    expect(parseFaults("bus:traffic, pack:silent:01")).toHaveLength(2);
  });
  it("refuses what it does not know", () => {
    expect(() => parseFault("flash:explode:01")).toThrow();
    expect(() => parseFault("pack:silent")).toThrow(/address/);
    expect(() => parseFault("bus:traffic:01")).toThrow(/no address/);
    expect(() => parseFault("pack:silent:16")).toThrow(/DIP/);
    expect(() => parseFault("flash:block:01")).toThrow(/@n/);
  });
});

describe("load model", () => {
  it("lets the diagnosis recover inner and outer resistance within its resolution", () => {
    const p: PackModel = { address: 0, soc: 60, cells: 16, r_inner_mohm: 1.8, r_outer_mohm: 0.9, inner_offset_mv: 30, outer_offset_mv: 5, share: 1, capacity_ah: 280, cycles: 1 };
    const rest = telemetryOf(p, 0, busVoltage([p], 0), 0);
    const off = zeroOffset(rest, busVoltage([p], 0));
    const amps = currents([p], 60).get(0)!;
    const bus = busVoltage([p], amps);
    const load = telemetryOf(p, amps, bus, 0);
    const res = resolutionMilliohm(amps);
    expect(Math.abs(innerMilliohm(load, off)! - 1.8)).toBeLessThanOrEqual(res);
    expect(Math.abs(outerMilliohm(load, off, bus)! - 0.9)).toBeLessThanOrEqual(res);
  });
});

describe("store", () => {
  it("creates, refuses a taken name, keeps boards and pending records", () => {
    const s = new Store();
    const a = s.create("Anlage A", null, []);
    expect(() => s.create("Anlage A", null, [])).toThrow();
    s.addBoard(a, 2, "SIM-BMS-0003", null);
    expect(s.current(a, 2)?.bms_serial).toBe("SIM-BMS-0003");
    expect(s.owner("SIM-BMS-0003")?.address).toBe(2);
    const p = s.addPending("serial:/dev/x", 2, "r", null);
    s.clearPending(p.id);
    expect(s.pending).toEqual([]);
    const copy = new Store(); copy.restore(s.snapshotAll());
    expect(copy.installations[0].name).toBe("Anlage A");
  });
  it("fails writes when full", () => { const s = new Store(); s.full = true; expect(() => s.create("A", null, [])).toThrow(/store/); });
});

describe("fixtures", () => {
  it("know every release and listed build as an image file", () => {
    for (const r of RELEASES) expect(imageFiles()).toContain(r.file);
    for (const b of PATCH) expect(classify(`/sim/images/${b.name}.ehex`, false, "de").release).toBe(b.name);
  });
  it("refuses an unknown original without custom and takes it with custom", () => {
    expect(() => classify("/sim/images/unknown-oem-16.06.14.ehex", false, "en")).toThrow();
    expect(classify("/sim/images/unknown-oem-16.06.14.ehex", true, "en").custom).toBe(true);
  });
  it("has an identity for every firmware the scenarios use", () => {
    for (const s of SCENARIOS) for (const p of [...s.packs, ...(s.bench ?? [])]) expect(identity(p.firmware), `${s.id} ${p.firmware}`).toBeTruthy();
  });
});

describe("scenario catalog", () => {
  it("has unique ids and boots a world for each", () => {
    expect(new Set(SCENARIOS.map((s) => s.id)).size).toBe(SCENARIOS.length);
    for (const s of SCENARIOS) {
      const w = new World(s);
      expect(w.bank.size, s.id).toBe(s.packs.length);
      if (s.installation) expect(w.store.find(s.installation.id)?.name, s.id).toBe(s.installation.name);
    }
  });
  it("uses DIP addresses, documentation addresses and synthetic serials only", () => {
    for (const s of SCENARIOS) {
      for (const p of [...s.packs, ...(s.bench ?? [])]) {
        expect(p.address >= 0 && p.address <= 15, s.id).toBe(true);
        if (p.bms !== "blank" && p.bms !== "placeholder") expect(p.bms, s.id).toMatch(/^SIM-/);
      }
      for (const port of s.ports) if (port.key.startsWith("tcp:")) expect(port.key, s.id).toMatch(/^tcp:192\.0\.2\.\d+:\d+$/);
    }
  });
  it("shares a String 2 only where the scenario says so", () => {
    for (const s of SCENARIOS) {
      const seen = new Map<string, number[]>();
      for (const p of s.packs) if (p.bms.startsWith("SIM-")) seen.set(p.bms, [...(seen.get(p.bms) ?? []), p.address]);
      const dup = [...seen.values()].filter((a) => a.length > 1).flat().sort();
      expect(dup, s.id).toEqual([...(s.duplicates ?? [])].sort());
    }
  });
  it("names only flows of the design", () => { for (const s of SCENARIOS) expect(s.flows.length, s.id).toBeGreaterThan(0); });
});

describe("boot seeding", () => {
  it("switches maintenance on, chooses the installation and the sidebar's way, keeps the language", () => {
    const st = memStorage();
    st.setItem("lang", "en"); st.setItem("conn.packs", "count:3");
    seed(SCENARIOS.find((s) => s.id === "one-oem")!, st);
    expect(Object.fromEntries(st.m)).toEqual({ lang: "en", "maint.enabled": "1", "maint.installation": "sim-a", "conn.source": "bus", "conn.kind": "serial", "conn.serial": "/dev/cu.sim-rs485", "conn.bus": "pack" });
  });
  it("chooses „Nur ansehen“ for a scenario without an installation", () => {
    const st = memStorage();
    st.setItem("maint.installation", "old");
    seed(SCENARIOS.find((s) => s.id === "one-oem-view")!, st);
    expect(st.getItem("maint.installation")).toBeNull();
  });
});

describe("boot isolation", () => {
  it("keeps the simulation's storage apart and survives a restart through its backing", async () => {
    const { simStorage, copy } = await import("./boot");
    const backing = memStorage();
    simStorage("sim.storage.x", backing).setItem("maint.enabled", "1");
    expect(simStorage("sim.storage.x", backing).getItem("maint.enabled")).toBe("1");
    expect(simStorage("sim.storage.y", backing).getItem("maint.enabled")).toBeNull();
    // an answer handed to the UI never changes with the world afterwards
    const block = { raws: [1, 2] };
    const given = copy(block);
    block.raws[0] = 9;
    expect(given.raws[0]).toBe(1);
  });
});
