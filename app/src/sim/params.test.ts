import { beforeEach, describe, expect, it, vi } from "vitest";
vi.mock("./events", () => ({ send: vi.fn(), sent: [] }));
import type { Endpoint } from "../api";
import type { Parameters } from "../params";
import { handler } from "./ipc";
import { SCENARIOS } from "./scenarios";
import { GW_CAN, K, RS } from "./scenarios/build";
import { World } from "./world";
import bankCases from "./bank-transitions.json";

const CAN: Endpoint = { kind: "tcp", addr: GW_CAN, bus: "can" };
const RS485: Endpoint = { kind: "serial", path: RS, bus: "pack" };

async function boot(id: string, endpoint: Endpoint) {
  const sc = SCENARIOS.find((s) => s.id === id)!;
  const w = new World(sc, { speed: 1000 });
  try { localStorage.setItem("lang", "en"); } catch { /* node */ }
  const call = handler(w);
  const installation = sc.installation!.id;
  await call("connect", { endpoint, installation, addresses: null });
  return { w, call, installation };
}
const wire = (p: Parameters) => ({ raws: p.parameters.map((x) => x.raw), switches: [...p.function_switches] });
/** read pack `address`, set P8 to `raw` and write it with the column's String 2 */
async function editP8(call: ReturnType<typeof handler>, installation: string, address: number, raw: number, serial?: string | null) {
  const read = await call("parameters", { address }) as Parameters & { bms_serial: string | null };
  const base = wire(read);
  const edited = { raws: [...base.raws], switches: [...base.switches] };
  edited.raws[8] = raw;
  return call("write_parameters", { address, installation, base, edited, restore: false, serial: serial === undefined ? read.bms_serial : serial, hardStop: false });
}

beforeEach(() => { vi.clearAllMocks(); });

describe("per-address bank decisions shared with bank.rs", () => {
  it("a fresh parameter check resolves a hold only for a newly classified target", async () => {
    const { w, call, installation } = await boot("bank3-foreign", RS485);
    const p = w.bank.get(1)!;
    await call("serial_numbers", { address: 1 });
    expect(w.recordHeld()).toBe("foreign");
    p.bms = "SYN-NEW";
    await call("parameters", { address: 1 });
    expect(w.recordHeld()).toBe("confirm");
    expect(await call("bank_confirm", { installation, addresses: [1] })).toEqual([1]);
    expect(w.recordHeld()).toBeNull();
    p.bms = "SYN-SWAP";
    await expect(editP8(call, installation, 1, 3420)).rejects.toMatch(/unconfirmed/);
  });
  it("a renamed board needs a fresh notification check", async () => {
    const { call, installation } = await boot("bank4-params", RS485);
    await call("serial_numbers", { address: 1 });
    await call("set_serial", { installation, address: 1, which: "bms", text: "SYN-RENAME" });
    expect(await call("notify_status")).toMatchObject({ none_confirmed: true });
    await call("parameters", { address: 1 });
    expect(await call("notify_status")).toMatchObject({ none_confirmed: false });
  });
  it.each(bankCases)("keeps the right hold and notification status after $steps", async ({ steps, held, none_confirmed, confirmable }) => {
    const { w, call, installation } = await boot(steps[0] === "known" ? "bank4-params" : "bank3-foreign", RS485);
    const address = steps[0] === "new" ? 2 : 1;
    const p = w.bank.get(address)!;
    const original = p.bms;
    const gen = w.link!.gen;
    for (const step of steps) {
      if (step === "swap" || step === "blank" || step === "return") {
        p.bms = step === "blank" ? null : step === "return" ? original : "SYN-OTHER";
        await call("full_detect_read", { address, gen });
      } else if (step === "failed") {
        p.answers = "silent";
        await expect(call("serial_numbers", { address })).rejects.toMatch(/timeout/i);
        p.answers = "ok";
      } else {
        const kind = step === "known" ? "known" : "unconfirmed";
        expect(await call("serial_numbers", { address })).toMatchObject({ identity: { kind } });
      }
    }
    await call("bank_reads_done", { gen });
    expect(w.recordHeld()).toBe(held);
    expect(await call("notify_status")).toMatchObject({ none_confirmed });
    expect(await call("bank_confirm", { installation, addresses: [address] })).toEqual(confirmable ? [address] : []);
    if (confirmable) {
      expect(w.recordHeld()).toBeNull();
      expect(await call("notify_status")).toMatchObject({ none_confirmed: false });
    }
  });
});

describe("parameter routes by bus, operation and address (finding 7)", () => {
  it("the CAN socket: an original pack has no binary parameter service; read and write refuse, telemetry still comes", async () => {
    const { w, call, installation } = await boot("bank6-mixed", CAN);
    await expect(call("parameters", { address: 4 })).rejects.toMatch(/"error":"no-answer"/);
    const before = [...w.bank.get(4)!.raws];
    const base = wire(w.bank.get(4)!.parameters());
    const edited = { raws: [...base.raws], switches: base.switches };
    edited.raws[8] = 3420;
    await expect(call("write_parameters", { address: 4, installation, base, edited, restore: false, serial: null, hardStop: false })).rejects.toMatch(/"error":"no-answer"/);
    expect(w.bank.get(4)!.raws).toEqual(before);
    // an EXT pack of the same bank reads and writes, the original one's live values come
    await expect(editP8(call, installation, 1, 3420)).resolves.toMatchObject({ value: { kind: "written" } });
    await expect(call("pack_live", { address: 4 })).resolves.toHaveProperty("telemetry");
  });
  it("RS485-1/2: a master polling its slaves does not answer parameter reads or writes; a slave does", async () => {
    const { w, call, installation } = await boot("bank4-oem", RS485);
    expect(w.masterPolls(w.bank)).toEqual([1, 2, 3]);
    await expect(call("parameters", { address: 0 })).rejects.toMatch(/timeout/i);
    const base = wire(w.bank.get(0)!.parameters());
    const edited = { raws: [...base.raws], switches: base.switches };
    edited.raws[8] = 3420;
    await expect(call("write_parameters", { address: 0, installation, base, edited, restore: false, serial: null, hardStop: false })).rejects.toMatch(/"state":"failed"/);
    expect(w.bank.get(0)!.raws[8]).not.toBe(3420);
    await expect(editP8(call, installation, 1, 3420)).resolves.toMatchObject({ value: { kind: "written" } });
    expect(w.bank.get(1)!.raws[8]).toBe(3420);
  });
});

describe("a master polling its slaves on RS485-1/2: search and poll rounds", () => {
  it("the search finds only the slaves; a poll of 00 times out; with DIP 5–8 OFF all four answer", async () => {
    const { w, call } = await boot("bank4-oem", RS485);
    expect(await call("connect", { endpoint: RS485, installation: "sim-b", addresses: null })).toMatchObject({ answered: 1 });
    const found = await call("scan", { addresses: null, gen: w.link!.gen }) as [number, unknown][];
    expect(found.map(([a]) => a)).toEqual([1, 2, 3]);
    await expect(call("serial_numbers", { address: 0 })).rejects.toMatch(/timeout/i);
    w.bank.get(0)!.dip_slaves = 0; w.bank.get(0)!.slaves = 0;
    const all = await call("scan", { addresses: null, gen: w.link!.gen }) as [number, unknown][];
    expect(all.map(([a]) => a)).toEqual([0, 1, 2, 3]);
  });
  it("the other-bus probe asks like the connect check: 01 while the master polls, 00 with DIP 5–8 OFF; the retry agrees", async () => {
    const { w, call } = await boot("bank4-oem", RS485);
    await call("disconnect", {});
    const wrong: Endpoint = { kind: "serial", path: RS, bus: "can" };
    await expect(call("connect", { endpoint: wrong, installation: "sim-b", addresses: null })).rejects.toMatch(/no-answer/);
    expect(await call("probe_other_bus", { path: RS, bus: "can", addresses: null })).toMatchObject({ answered: 1 });
    expect(await call("connect", { endpoint: RS485, installation: "sim-b", addresses: null })).toMatchObject({ answered: 1 });
    await call("disconnect", {});
    w.bank.get(0)!.dip_slaves = 0; w.bank.get(0)!.slaves = 0;
    expect(await call("probe_other_bus", { path: RS, bus: "can", addresses: null })).toMatchObject({ answered: 0 });
    expect(await call("connect", { endpoint: RS485, installation: "sim-b", addresses: null })).toMatchObject({ answered: 0 });
  });
  it("the CAN socket: the polling master answers there", async () => {
    const { w, call } = await boot("bank4-full167", CAN);
    const found = await call("scan", { addresses: null, gen: w.link!.gen }) as [number, unknown][];
    expect(found.map(([a]) => a)).toEqual([0, 1, 2, 3]);
  });
});

describe("board swaps refuse with the backend's codes (finding 10)", () => {
  it("a parameter write over the CAN socket: the column's board is gone → changed", async () => {
    const { w, call, installation } = await boot("one-full168-can", CAN);
    const read = await call("parameters", { address: 0 }) as Parameters & { bms_serial: string };
    w.bank.get(0)!.bms = "SIM-BMS-SWAP";
    const base = wire(read);
    const edited = { raws: [...base.raws], switches: base.switches };
    edited.raws[8] = 3420;
    await expect(call("write_parameters", { address: 0, installation, base, edited, restore: false, serial: read.bms_serial, hardStop: false })).rejects.toBe(JSON.stringify({ error: "changed", kind: "uart1" }));
    // a column without a String 2 is refused the same way
    w.bank.get(0)!.bms = read.bms_serial;
    await expect(call("write_parameters", { address: 0, installation, base, edited, restore: false, serial: null, hardStop: false })).rejects.toMatch(/"error":"changed"/);
  });
  it("a full detection write: another board → board-changed; an older connection → fd-stale", async () => {
    const { w, call, installation } = await boot("one-full168-can", CAN);
    const gen = w.link!.gen;
    const p = w.bank.get(0)!;
    const setting = { mode: "active", threshold_mv: 3520, spread_mv: 20 };
    const expected = p.bms;
    p.bms = "SIM-BMS-SWAP";
    await expect(call("full_detect_write", { installation, address: 0, setting, expected, buildId: p.build!.build_id, gen })).rejects.toMatch(/"error":"board-changed"/);
    p.bms = expected;
    await expect(call("full_detect_write", { installation, address: 0, setting, expected, buildId: p.build!.build_id, gen: gen - 1 })).rejects.toMatch(/"error":"fd-stale"/);
    expect(p.fd.mode).toBe("monitor");
  });
});

describe("set_serial follows the master's serial (finding 11)", () => {
  it("a confirmed new master String 2: the installation and its board follow, the next search matches", async () => {
    const { w, call, installation } = await boot("one-oem", RS485);
    const r = await call("set_serial", { address: 0, installation, which: "bms", text: "SIM-BMS-NEW1" }) as { value: { master_updated: string[] } };
    expect(r.value.master_updated).toEqual(["Anlage A"]);
    const inst = w.store.get(installation);
    expect(inst.master_serial).toBe("SIM-BMS-NEW1");
    expect(w.store.current(inst, 0)).toMatchObject({ bms_serial: "SIM-BMS-NEW1", aliases: ["SIM-BMS-0001"] });
    await call("disconnect", {});
    const scan = await call("maint_scan_packs", { installation, port: K.rs }) as { bank: { state: string } };
    expect(scan.bank.state).toBe("match");
  });
  it("a write over the CAN socket is refused: String 1/2 are written over RS485-1/2 only", async () => {
    const { call, installation } = await boot("one-full168-can", CAN);
    await expect(call("set_serial", { address: 0, installation, which: "bms", text: "SIM-BMS-NEW1" })).rejects.toMatch(/only on RS485-1\/2/);
  });
});
