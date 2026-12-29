import { beforeEach, describe, expect, it, vi } from "vitest";
const events: { event: string; payload: unknown }[] = [];
vi.mock("./events", () => ({ send: (event: string, payload: unknown) => { events.push({ event, payload }); }, sent: [] }));
import type { SystemValues } from "../api";
import { handler } from "./ipc";
import { SCENARIOS } from "./scenarios";
import { GW_CAN, K } from "./scenarios/build";
import { classify } from "./fixtures";
import { resetFlash } from "./flash";
import { World } from "./world";

const boot = (id: string) => {
  const w = new World(SCENARIOS.find((s) => s.id === id)!, { speed: 1000 });
  return { w, call: handler(w) };
};

beforeEach(() => { events.length = 0; });

describe("maint_release waits for the master's DIP slave count (finding 12)", () => {
  it("a wrong expected count: the marker goes off, the dialog times out with the physical count, the kept one stays", async () => {
    const { w, call } = boot("bank3-marker-ask");
    await expect(call("maint_release", { installation: "sim-d", expectedSlaves: 3, dipOff: false })).rejects.toBe(JSON.stringify({ kind: "timeout", marker: "off", slaves: 2 }));
    expect(w.bank.get(0)).toMatchObject({ marker: "off", slaves: 2, dip_slaves: 2 });
    expect(w.store.get("sim-d").marker_last_on).toBe(false);
  });
  it("the right count: released, polling unverified, the expectation cleared", async () => {
    const { w, call } = boot("bank3-marker-on");
    const v = await call("maint_release", { installation: "sim-d", expectedSlaves: null, dipOff: false });
    expect(v).toMatchObject({ polling: "unverified" });
    expect(w.store.get("sim-d").expected_slaves).toBeNull();
  });
  it("the kept count wins over the user's (release_target); a mismatch keeps it for the next try", async () => {
    const { w, call } = boot("bank3-marker-on");
    w.bank.get(0)!.dip_slaves = 1;
    await expect(call("maint_release", { installation: "sim-d", expectedSlaves: 1, dipOff: false })).rejects.toMatch(/"kind":"timeout".*"slaves":1/);
    expect(w.store.get("sim-d").expected_slaves).toBe(2);
  });
  it("C′ with DIP 5–8 still on: a timeout; after the DIP change: no slaves", async () => {
    const { w, call } = boot("bank3-marker-ask");
    await expect(call("maint_release", { installation: "sim-d", expectedSlaves: null, dipOff: true })).rejects.toMatch(/"kind":"timeout"/);
    const m = w.bank.get(0)!;
    m.marker = "on"; m.slaves = 0; m.dip_slaves = 0;
    await expect(call("maint_release", { installation: "sim-d", expectedSlaves: null, dipOff: true })).resolves.toMatchObject({ polling: "no-slaves" });
    expect(m).toMatchObject({ marker: "off", slaves: 0 });
  });
});

describe("maint_release while a series is open (firmware::series_open_for)", () => {
  it("refuses with series-open from the confirmation to the series' end", async () => {
    resetFlash();
    const { call } = boot("bank3-marker-on");
    const scan = await call("maint_scan_packs", { installation: "sim-d", port: K.rs }) as { series_scan: number };
    const path = "/sim/images/EMU1101-EXT Full 1.6.8.ehex";
    const image = classify(path, false, "en");
    const { run } = await call("firmware_series_begin", { port: K.rs, installation: "sim-d", addresses: [0, 1, 2], scanId: scan.series_scan, path, allowCustom: false, expectedSha256: image.sha256, confirmation: "FLASH 3 PACKS", lang: "en" }) as { run: number };
    await expect(call("maint_release", { installation: "sim-d", expectedSlaves: null, dipOff: false })).rejects.toBe(JSON.stringify({ kind: "refused", reason: "release-series-open" }));
    await call("firmware_series_end", { run });
    await expect(call("maint_release", { installation: "sim-d", expectedSlaves: null, dipOff: false })).resolves.toMatchObject({ polling: "unverified" });
  });
});

describe("the master's system values follow what it polls (finding 13)", () => {
  it("halted: only its own current and capacity; running: the whole bank", async () => {
    const { w, call } = boot("bank3-marker-on");
    w.load = { mode: "charge", amps: 60 };
    await call("connect", { endpoint: { kind: "tcp", addr: GW_CAN, bus: "can" }, installation: "sim-d", addresses: null });
    await call("start_polling", { addresses: [0, 1, 2], intervalMs: 2000, gen: w.link!.gen });
    const last = () => (events.filter((e) => e.event === "system").pop()!.payload as { values: SystemValues }).values;
    const halted = last();
    const packs = events.filter((e) => e.event === "pack").map((e) => e.payload as { address: number; telemetry: { current: number } | null });
    expect(halted.total_capacity_ah).toBe(w.bank.get(0)!.model.capacity_ah);
    expect(halted.current).toBeCloseTo(packs.find((p) => p.address === 0)!.telemetry!.current, 1);
    expect(halted.charge_current_limit).toBe(100);
    // the physical bank still carries the whole current
    expect(packs.reduce((s, p) => s + (p.telemetry?.current ?? 0), 0)).toBeCloseTo(60, 0);
    const m = w.bank.get(0)!;
    m.marker = "off"; m.slaves = m.dip_slaves;
    await call("start_polling", { addresses: [0, 1, 2], intervalMs: 2000, gen: w.link!.gen });
    expect(last()).toMatchObject({ total_capacity_ah: 3 * m.model.capacity_ah, charge_current_limit: 300 });
    expect(last().current).toBeCloseTo(60, 0);
  });
});
