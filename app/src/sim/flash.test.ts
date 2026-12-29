import { beforeEach, describe, expect, it, vi } from "vitest";
import type { FirmwareDone } from "../api";
const events: { event: string; payload: unknown }[] = [];
vi.mock("./events", () => ({ send: (event: string, payload: unknown) => { events.push({ event, payload }); }, sent: [] }));
import { judge, startFlashSeries } from "../flashSeries";
import { classify } from "./fixtures";
import { resetFlash } from "./flash";
import { handler } from "./ipc";
import { SCENARIOS } from "./scenarios";
import { World } from "./world";

const PORT = "serial:/dev/cu.sim-rs485";
const img = (name: string, custom = false) => ({ path: `/sim/images/${name}.ehex`, image: classify(`/sim/images/${name}.ehex`, custom, "en") });
function boot(id: string, faults?: string) {
  const w = new World(SCENARIOS.find((s) => s.id === id)!, { speed: 1000, faults });
  try { localStorage.setItem("lang", "en"); } catch { /* node */ }
  const call = handler(w);
  return { w, call };
}
const done = async (w: World): Promise<FirmwareDone> => {
  await w.clock.idle();
  await new Promise((r) => setTimeout(r, 30));
  return events.filter((e) => e.event === "firmware-done").pop()!.payload as FirmwareDone;
};
const start = (call: ReturnType<typeof boot>["call"], address: number, name: string, o: { phrase?: string; installation?: string | null; sha?: string; series?: { run: number; listed: number[] } } = {}) => {
  const { path, image } = img(name);
  return call("firmware_start", { port: PORT, address, path, allowCustom: false, expectedSha256: o.sha ?? image.sha256, confirmation: o.phrase ?? `FLASH ${address}`, lang: "en", installation: o.installation === undefined ? "sim-a" : o.installation, expected: null, series: o.series ?? null });
};

beforeEach(() => { events.length = 0; resetFlash(); });

describe("firmware_start (firmware.rs) in the backend's order", () => {
  it("is_dip: refuses an address that is no DIP address", async () => {
    const { call } = boot("one-light154");
    await expect(start(call, 16, "EMU1101-EXT Light 1.5.7")).rejects.toMatch(/16/);
  });
  it("confirmed_image: refuses an image changed since validation", async () => {
    const { call } = boot("one-light154");
    await expect(start(call, 0, "EMU1101-EXT Light 1.5.7", { sha: "00" })).rejects.toMatch(/changed since validation/);
  });
  it("confirmation_ok: refuses a wrong phrase before anything happens", async () => {
    const { w, call } = boot("one-light154");
    await expect(start(call, 0, "EMU1101-EXT Light 1.5.7", { phrase: "FLASH 1" })).rejects.toMatch(/"code":"cancelled"/);
    expect(w.store.pending).toEqual([]);
  });
  it("pending_refusal: another pack's record refuses, nothing written", async () => {
    const { w, call } = boot("bank4-pending");
    await expect(start(call, 1, "EMU1101-EXT Full 1.6.8", { installation: "sim-e" })).rejects.toMatch(/bootloader-pending/);
    expect(w.store.pending).toHaveLength(1);
  });
  it("quiet_first: a polling master refuses", async () => {
    const { call } = boot("bank4-oem");
    await expect(start(call, 1, "EMU1101-EXT Full 1.6.8", { installation: "sim-b" })).rejects.toMatch(/"code":"bus-busy"/);
  });
  it("check_bank: another master's String 2 refuses with other-bank", async () => {
    const { call } = boot("bank3-foreign");
    await expect(start(call, 2, "EMU1101-EXT Full 1.6.8", { installation: "sim-f" })).rejects.toMatch(/other-bank/);
  });
  it("master_marker_check: master with the marker on and an original image: release first", async () => {
    const { w, call } = boot("bank3-marker-on");
    // the master's own RS485-1/2 status decides (EXT shows it there): a cleared marker with DIP on refuses „bench-dip-on“
    await expect(start(call, 0, "16.06.13", { installation: "sim-d" })).rejects.toMatch(/bench-dip-on/);
    expect(w.store.pending).toEqual([]);
  });
  it("a recognised upgrade: identity match by build id, comparison same, record cleared", async () => {
    const { w, call } = boot("one-light154");
    const r = await start(call, 0, "EMU1101-EXT Light 1.5.7");
    expect(r).toMatchObject({ bank: "match" });
    const d = await done(w);
    expect(d).toMatchObject({ ok: true, identity: "match", pending: false, written: true });
    expect(d.comparison?.verdict).toBe("same");
    expect(w.bank.get(0)!.firmware).toBe("ext-light-1.5.7");
    expect(w.store.pending).toEqual([]);
  });
  it("a block rejected mid-transfer: written, pending kept, board in its bootloader", async () => {
    const { w, call } = boot("one-light154", "flash:block@50:00");
    await start(call, 0, "EMU1101-EXT Light 1.5.7");
    const d = await done(w);
    expect(d).toMatchObject({ ok: false, stage: "block", written: true, pending: true });
    expect(w.bank.get(0)!.state).toBe("bootloader");
    expect(w.store.pending).toHaveLength(1);
  });
  it("the bootloader silent: nothing written, no record kept", async () => {
    const { w, call } = boot("one-light154", "flash:bootloader:00");
    await start(call, 0, "EMU1101-EXT Light 1.5.7");
    const d = await done(w);
    expect(d).toMatchObject({ ok: false, stage: "bootloader", written: false, pending: false });
    expect(w.bank.get(0)!.firmware).toBe("ext-light-1.5.4");
    expect(w.store.pending).toEqual([]);
  });
  it("another build after the flash: mismatch, verdict differs", async () => {
    const { w, call } = boot("one-light154", "flash:wrongbuild:00");
    await start(call, 0, "EMU1101-EXT Light 1.5.7");
    const d = await done(w);
    expect(d.identity).toBe("mismatch");
    expect(d.mismatch).toMatch(/Light 1\.5\.7 \(00000000deadbeef\)/);
    expect(d.comparison?.verdict).toBe("differs");
    // one observation: the after side carries the build that answered, not the one flashed
    expect(d.comparison?.after.build?.build_id).toBe("00000000deadbeef");
    expect(d.evidence?.proof).toBe("absent");
  });
  it("no identity after the flash: the after side has no build, verdict incomplete, no proof", async () => {
    const { w, call } = boot("one-light154", "flash:noidentity:00");
    await start(call, 0, "EMU1101-EXT Light 1.5.7");
    const d = await done(w);
    expect(d.identity).toBe("unchecked");
    expect(d.comparison?.after.build).toBeNull();
    expect(d.comparison?.verdict).toBe("incomplete");
    expect(d.evidence?.proof).toBe("absent");
    expect(w.store.get("sim-a").proofs).toEqual({});
  });
  it("another String 2 after the flash: identity changed, no proof for the other board (proof_serial)", async () => {
    const { w, call } = boot("one-oem", "flash:serialchange:00");
    await start(call, 0, "EMU1101-EXT Full 1.6.8");
    const d = await done(w);
    expect(d.comparison).toMatchObject({ identity: "changed", verdict: "differs" });
    expect(d.evidence?.proof).toBe("absent");
    expect(w.store.get("sim-a").proofs).toEqual({});
    expect(w.store.pending).toEqual([]);
  });
  it("a clean patched flash stores the proof for the board read back; the next flash start ends it", async () => {
    const { w, call } = boot("one-oem");
    await start(call, 0, "EMU1101-EXT Full 1.6.8");
    expect((await done(w)).evidence?.proof).toBe("stored");
    expect(w.store.get("sim-a").proofs[0]).toMatchObject({ release: "EMU1101-EXT Full 1.6.8", serial: "SIM-BMS-0001" });
    await start(call, 0, "16.06.13");
    expect(w.store.get("sim-a").proofs).toEqual({});
    expect((await done(w)).evidence?.proof).toBe("none");
  });
  it("a parameter difference names the decoded values and the unit", async () => {
    const { w, call } = boot("one-light154", "flash:paramdiff:00");
    const before = w.bank.get(0)!.parameters().parameters[60];
    await start(call, 0, "EMU1101-EXT Light 1.5.7");
    const d = await done(w);
    const after = w.bank.get(0)!.parameters().parameters[60];
    expect(d.comparison?.params).toEqual([{ index: 60, key: before.key, unit: before.unit, before: before.value, after: after.value }]);
    expect(before.unit).not.toBe("");
    expect(before.value).not.toBe(before.raw);
  });
});

describe("after a refusal or a failure (maint::after_flash, bench::marker_step)", () => {
  it("bench-dip-on: the marker is off afterwards and the kept slave count used up", async () => {
    const { w, call } = boot("bank3-marker-on");
    await expect(start(call, 0, "16.06.13", { installation: "sim-d" })).rejects.toMatch(/bench-dip-on/);
    const m = w.bank.get(0)!;
    expect([m.marker, m.slaves]).toEqual(["off", 2]);
    expect(w.store.get("sim-d")).toMatchObject({ marker_last_on: false, expected_slaves: null });
    expect(w.store.pending).toEqual([]);
  });
  it("a reset refused with RTN 08: nothing written, the record cleared", async () => {
    const { w, call } = boot("one-light154", "flash:reset-rtn08:00");
    await start(call, 0, "EMU1101-EXT Light 1.5.7");
    expect(await done(w)).toMatchObject({ ok: false, stage: "preflight", written: false, pending: false });
    expect(w.store.pending).toEqual([]);
  });
  it("the application not back after the transfer: the record stays", async () => {
    const { w, call } = boot("one-light154", "flash:noreturn:00");
    await start(call, 0, "EMU1101-EXT Light 1.5.7");
    expect(await done(w)).toMatchObject({ ok: false, written: true, pending: true });
    expect(w.store.pending).toHaveLength(1);
  });
  it("the backend's failure codes: a rejected block names it 1-based, a missing restart answer times out", async () => {
    const a = boot("one-light154", "flash:block@5:00");
    await start(a.call, 0, "EMU1101-EXT Light 1.5.7");
    expect(JSON.parse((await done(a.w)).error!)).toEqual({ kind: "flash", code: "unexpected.uncertain", stage: "block", block: "5", inner: "rejected" });
    events.length = 0;
    const b = boot("one-light154", "flash:noreturn:00");
    await start(b.call, 0, "EMU1101-EXT Light 1.5.7");
    expect(JSON.parse((await done(b.w)).error!)).toEqual({ kind: "flash", code: "unexpected.uncertain", stage: "restart", inner: "timeout", what: "restart", ms: "20000" });
  });
  it("the progress names every block zero-based, the failing one too", async () => {
    const { w, call } = boot("one-light154", "flash:block@5:00");
    await start(call, 0, "EMU1101-EXT Light 1.5.7");
    await done(w);
    const blocks = events.filter((e) => e.event === "firmware-progress" && (e.payload as { stage: string }).stage === "block").map((e) => (e.payload as { block: number }).block);
    expect(blocks).toEqual([0, 1, 2, 3, 4]);
  });
  it("a recovery starts at the bootloader and names the address the application came up at", async () => {
    const { w, call } = boot("one-bootloader");
    const { path, image } = img("16.06.13");
    expect(await call("firmware_recovery_probe", { port: "serial:/dev/cu.sim-bench", lang: "en" })).toBe(256);
    await call("firmware_recovery_start", { port: "serial:/dev/cu.sim-bench", path, allowCustom: false, expectedSha256: image.sha256, confirmation: "RECOVER", lang: "en" });
    const d = await done(w);
    expect(events.find((e) => e.event === "firmware-progress")!.payload).toMatchObject({ stage: "bootloader" });
    expect(d).toMatchObject({ ok: true, recovery: true, recovered_at: 0 });
    expect(w.store.pending).toEqual([]);
  });
});

describe("the real startFlashSeries against the engine", () => {
  const series = async (id: string, inst: string, addresses: number[], faults?: string, o: { cancelAfter?: number; clear?: boolean } = {}) => {
    const { w, call } = boot(id, faults);
    if (o.clear) w.store.pending = [];
    const scan = await call("maint_scan_packs", { installation: inst, port: PORT }) as { series_scan: number; no_serial: number[] };
    const { path, image } = img("EMU1101-EXT Full 1.6.8");
    const phrase = `FLASH ${addresses.length} PACKS`;
    let run = 0, flashed = 0;
    const rows: [number, string][] = [];
    const end = await startFlashSeries({
      link: () => "same",
      begin: async () => { const r = await call("firmware_series_begin", { port: PORT, installation: inst, addresses, scanId: scan.series_scan, path, allowCustom: false, expectedSha256: image.sha256, confirmation: phrase, lang: "en" }) as { run: number; order: number[] }; run = r.run; return r.order; },
      onOrder: () => {}, end: () => { void call("firmware_series_end", { run }); },
      cancelled: () => o.cancelAfter !== undefined && flashed >= o.cancelAfter,
      pending: async () => w.store.pending.length > 0,
      flash: async (a) => {
        await call("firmware_start", { port: PORT, address: a, path, allowCustom: false, expectedSha256: image.sha256, confirmation: phrase, lang: "en", installation: inst, expected: null, series: { run, listed: addresses } });
        const d = await done(w); flashed += 1; return d;
      },
      judge: (d) => judge(d, image), report: (a, e) => rows.push([a, e.kind]), stopAfter: scan.no_serial,
    });
    return { end, rows, w };
  };
  it("done: slaves first, master last, every pack verified", async () => {
    const r = await series("bank4-pending", "sim-e", [0, 1, 3], undefined, { clear: true });
    expect(r.rows).toEqual([[1, "flashed"], [3, "flashed"], [0, "flashed"]]);
    expect(r.end).toBe("done");
    expect([0, 1, 3].map((a) => r.w.bank.get(a)!.firmware)).toEqual(["ext-full-1.6.8", "ext-full-1.6.8", "ext-full-1.6.8"]);
    expect(r.w.bank.get(2)!.state).toBe("bootloader");
  });
  it("pending: an open record refuses before the first pack", async () => {
    await expect(series("bank4-pending", "sim-e", [0, 1])).rejects.toMatch(/bootloader-pending/);
  });
  it("stopped at the first failure, the rest not reached", async () => {
    const r = await series("bank4-pending", "sim-e", [0, 1, 3], "flash:block@20:01", { clear: true });
    expect(r.rows).toEqual([[1, "pending"], [3, "notReached"], [0, "notReached"]]);
    expect(r.end).toBe("stopped");
  });
  it("cancelled between packs: the running pack finishes first", async () => {
    const r = await series("bank4-pending", "sim-e", [0, 1, 3], undefined, { clear: true, cancelAfter: 1 });
    expect(r.rows).toEqual([[1, "flashed"], [3, "notReached"], [0, "notReached"]]);
    expect(r.end).toBe("cancelled");
  });
  it("noSerial: a pack without its own String 2 stops the series after it", async () => {
    const r = await series("bank4-serials", "sim-e", [0, 2]);
    expect(r.rows).toEqual([[2, "deviates"], [0, "notReached"]]);
    expect(r.end).toBe("stopped");
  });
});
