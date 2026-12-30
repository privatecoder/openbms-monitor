/** The Parameters view's commands (`lib.rs`, `bms_memory.rs`, `control.rs`, `full_detect.rs`, `ccl.rs`, `marker.rs`,
 *  `diagnosis.rs`): reads, writes and the per-pack sections. Every read goes through `World.answers`. */
import type { BmsTime, FdLimits, FdRead, FdSaved, MemoryDiagnosis, PackIdentity, SnapshotRead, SocStoreRead } from "../../api";
import { check, effectiveFor } from "../../fullDetect";
import { CAP } from "../../access";
import { CAN_PROTOCOLS } from "../../calibration";
import type { SimPack } from "../pack";
import { bound, setSerial, uart1Refusal, writeName, writeParameters } from "../params";
import { busVoltage, currents, statusOf, telemetryOf } from "../telemetry";
import type { World } from "../world";
import { noteIdentity, sameLink } from "./connection";
import { type Handlers } from "./types";

const timeout = (w: World) => w.pick("keine Antwort (Timeout nach 1500 ms)", "timeout after 1500 ms");

/** the connected pack at `address` that answers now, else the backend's timeout text */
async function packAt(w: World, address: number, ms = 150): Promise<SimPack> {
  const l = w.link;
  if (!l) throw "not connected";
  const p = w.packsOn(l.key).get(address);
  await w.clock.sleep(w.delay(p, ms));
  // a master polling its slaves stays silent on RS485-1/2
  if (!w.answers(p) || (l.bus === "pack" && (w.only9600(p) || w.pollingMaster(l.key, p)))) throw timeout(w);
  return p;
}
const uart1 = (error: string, more: Record<string, unknown> = {}) => JSON.stringify({ kind: "uart1", error, ...more });
const written = <T,>(value: T, unchecked = false) => ({ value, unchecked });
const timeOf = (offset: number): BmsTime => { const d = new Date(Date.now() + offset); return { year: d.getFullYear(), month: d.getMonth() + 1, day: d.getDate(), hour: d.getHours(), minute: d.getMinutes(), second: d.getSeconds() }; };

function live(w: World, p: SimPack) {
  const packs = [...w.packsOn(w.link!.key).values()];
  const total = w.load.mode === "rest" ? 0 : (w.load.mode === "charge" ? 1 : -1) * Math.abs(w.load.amps);
  const amps = currents(packs.map((x) => x.model), total);
  const bus = busVoltage(packs.map((x) => x.model), [...amps.values()].reduce((s, x) => s + x, 0));
  const i = amps.get(p.address) ?? 0;
  return { telemetry: telemetryOf(p.model, i, bus, w.tick), status: statusOf(p.address, i, p.model.cells) };
}

const identityOf = (p: SimPack): PackIdentity | null => (p.build ? { version: p.build.name, build_id: p.build.build_id, read_caps: p.build.read_caps, flags: p.build.flags } : null);
function limitsOf(p: SimPack): FdLimits {
  const v = (i: number) => p.raws[i];
  return { cells: v(65), p80: v(80), p2_mv: v(2), p3_mv: v(3), p4_mv: v(4), p14_cv: v(14) };
}
/** a full detection read or write over this connection: capability bit 6, its faults */
async function fdPack(w: World, address: number, gen: number, cap = CAP.full_detect): Promise<SimPack> {
  sameLink(w, gen);
  const p = await packAt(w, address, 120).catch(() => { throw uart1(w.link?.bus === "pack" ? "fd-silent" : "fd-no-answer"); });
  if (w.faults.has("fd:silent", address)) throw uart1(w.link?.bus === "pack" ? "fd-silent" : "fd-no-answer");
  if (!p.build || !(p.build.read_caps & (1 << cap))) throw uart1("fd-no-cap");
  return p;
}

export const params: Handlers = {
  parameters: async (w, a) => {
    const can = w.link?.bus === "can";
    // the CAN socket reads parameters only over the binary service (`uart1_id::read`); an original image never
    // answers it, its telemetry still comes
    const p = await packAt(w, a.address, 250).catch((e) => { throw can ? uart1("no-answer") : e; });
    if (can && !w.binaryService(p)) throw uart1("no-answer");
    const l = w.link!;
    const read = p.parameters();
    const inst = w.store.find(l.installation);
    if (!can && inst) noteIdentity(w, inst.id, a.address, p.bms);
    const id = w.identities.get(a.address);
    if (inst && (!id || id.confirmed)) w.store.snapshot(inst, a.address, p.bms, "read", read);
    return { ...read, bms_serial: l.bus === "can" && p.build ? p.bms : null, patch: p.build ? { source: l.bus === "can" ? "live" : "live", role: a.address === 0 ? "master" : "pack", release: p.build.name, caps: { status_split: true, uart1_params: true, uart1_identity: true, write_gate: true, start_gate: true, power_rtc: p.build.power_rtc, pack_cutoff: p.build.pack_cutoff, version: p.build.patch, flags: p.build.flags, read_caps: p.build.read_caps }, at: Date.now() } : null };
  },
  write_parameters: (w, a) => writeParameters(w, { address: a.address, installation: a.installation, base: a.base, edited: a.edited, restore: a.restore, serial: a.serial }),
  param_history: (w, a) => {
    const inst = w.store.find(w.link?.installation);
    const h = inst?.param_history[a.address];
    return { last_written: h?.at ?? null, previous: h?.previous ?? null };
  },
  write_name: (w, a) => writeName(w, { address: a.address, installation: a.installation, expected: a.expected, name: a.name }),
  set_serial: async (w, a) => setSerial(w, a.address, a.installation, a.which, String(a.text)),
  bank_mark_gone: () => true,
  save_parameters: (_w, a) => `/sim/parameters/${a.name}`,
  reveal_parameters: () => {},
  pack_full_capacity: async (w, a) => (await packAt(w, a.address)).model.capacity_ah,
  pack_live: async (w, a) => live(w, await packAt(w, a.address, 120)),
  bms_clock: async (w, a) => timeOf((await packAt(w, a.address)).clock_offset_ms),
  set_bms_clock: async (w, a) => {
    bound(w, a.installation);
    const p = await packAt(w, a.address);
    const t = a.time as BmsTime;
    p.clock_offset_ms = new Date(t.year, t.month - 1, t.day, t.hour, t.minute, t.second).getTime() - Date.now();
    return written(timeOf(p.clock_offset_ms));
  },
  bms_calibrate: async (w, a) => {
    bound(w, a.installation);
    const p = await packAt(w, a.address, 300);
    const c = a.calibration;
    if (c.kind === "current" && Math.abs(c.centi_amps / 100 - live(w, p).telemetry.current) >= 3.01) throw JSON.stringify({ kind: "bms-refused", rtn: "refused" });
    return written(undefined);
  },
  set_can_protocol: async (w, a) => {
    bound(w, a.installation);
    const p = await packAt(w, a.address, 200);
    p.can_protocol = CAN_PROTOCOLS.find((x) => x.n === a.protocol)?.text ?? p.can_protocol;
    return written({ device: p.device(), read_error: null });
  },
  pack_restart: async (w, a) => {
    bound(w, a.installation);
    const p = await packAt(w, a.address);
    await w.clock.sleep(3000);
    return written({ kind: "back", after_ms: 3000, charge: null });
  },
  pack_on_off: async (w, a) => { bound(w, a.installation); await packAt(w, a.address); return written(undefined); },
  pack_heater: async (w, a) => { bound(w, a.installation); await packAt(w, a.address); return written(undefined); },
  pack_clear_history: async (w, a) => { bound(w, a.installation); const p = await packAt(w, a.address); p.model.cycles = 0; return written(undefined); },
  pack_set_remaining: async (w, a) => { bound(w, a.installation); const p = await packAt(w, a.address); p.model.soc = Math.min(100, (a.raw / 100 / p.model.capacity_ah) * 100); return written(undefined); },
  pack_set_learned_full: async (w, a) => { bound(w, a.installation); const p = await packAt(w, a.address); p.model.capacity_ah = a.raw / 100; return written(undefined); },

  pack_image_flags: async (w, a) => { const p = await packAt(w, a.address, 100); return p.build ? { flags: p.build.flags, read_caps: p.build.read_caps } : null; },
  pack_diagnosis: async (w, a): Promise<MemoryDiagnosis> => {
    const p = await packAt(w, a.address, 150);
    if (!p.build || !(p.build.flags & (1 << 5))) throw uart1("no-cap");
    // bit 5 at 0: the image reads a stored pack lock
    const lock = (p.group0 & 0x20) === 0;
    return { params: ["valid", "valid"], params_compare: "same", soc: ["valid", "valid"], soc_compare: "same", lock: [lock, lock], cache: 6 };
  },
  pack_calibration: async (w, a) => {
    const p = await packAt(w, a.address, 150);
    if (!p.build || !(p.build.read_caps & (1 << CAP.calibration))) throw uart1("no-cap");
    const co = { cells: Array.from({ length: 16 }, () => 1000), voltage: [1000, 0] as [number, number], current_gain: [1000, 1000] as [number, number], zero: [2048, 2048] as [number, number] };
    return [{ page: "active", value: { kind: "active", invalid_bits: 0, cell_count: 16, coefficients: co, reference: [2500, 2500], raw_sample: [2048, 2048], current_ma: [0, 0] }, error: null },
      ...(["primary", "backup"] as const).map((page) => ({ page, value: { kind: "stored", page, class: "valid", crc_ok: true, declared_len: 64, raw: "00".repeat(64), coefficients: co, invalid_bits: 0 }, error: null }))];
  },
  pack_soc_store: async (w, a): Promise<SocStoreRead> => {
    const p = await packAt(w, a.address, 150);
    if (!p.build || !(p.build.read_caps & (1 << CAP.soc_store))) throw uart1("no-cap");
    return socStore(p);
  },
  firmware_soc_store: async (w, a) => {
    const p = w.packsOn(a.port).get(a.address);
    await w.clock.sleep(200);
    return w.answers(p) && p.build && p.build.read_caps & (1 << CAP.soc_store) ? socStore(p) : null;
  },

  ccl_step_read: async (w) => {
    const p = await packAt(w, 0, 120).catch(() => { throw uart1("ccl-no-answer"); });
    if (!p.build || !(p.build.read_caps & (1 << CAP.ccl_step))) throw uart1("ccl-no-cap");
    return { step: { ...p.ccl }, serial: p.bms };
  },
  ccl_step_write: async (w, a) => {
    bound(w, a.installation);
    const p = await packAt(w, 0, 200).catch(() => { throw uart1("ccl-no-answer"); });
    if (!p.build || !(p.build.read_caps & (1 << CAP.ccl_step))) throw uart1("ccl-no-cap");
    if (p.bms !== a.expected) throw uart1("ccl-serial-changed");
    if ((p.group0 & 1) === 0) throw uart1("write-locked");
    p.ccl = { ...p.ccl, down: a.value };
    return { step: { ...p.ccl }, serial: p.bms! };
  },

  soc_snapshot_read: async (w, a): Promise<SnapshotRead> => {
    const p = await fdPack(w, a.address, a.gen, CAP.soc_snapshot);
    const t = live(w, p).telemetry;
    const full = !!(p.build!.read_caps & (1 << CAP.full_detect));
    const policy = full ? { setting: { ...p.fd }, effective: effectiveFor(p.fd, limitsOf(p)) } : null;
    const mv = (v: number) => Math.round(v * 1000);
    const snapshot = {
      status: 0, native_flags: 0, event6_raw: 0, event1: 0, event2: 0, soc_tenths: Math.round(t.soc * 10), current_ca: Math.round(t.current * 100), pack_cv: Math.round(t.pack_voltage * 100),
      cell_max_mv: mv(Math.max(...t.cell_voltages)), cell_min_mv: mv(Math.min(...t.cell_voltages)), native_target_cv: 5600, soc_rounded: Math.round(t.soc), native_validity: 31, native_low: 0, native_high: 0,
      ext: full ? { high: 0, low: 0, extra_wait: 0, candidate: 0, blocker: 5, mode: { oem: 0, monitor: 1, active: 2, suspended: 3 }[policy!.effective] } : null, ext_unexpected: false,
    };
    const now = Date.now();
    return { address: a.address, gen: a.gen, at_ms: now, identity: identityOf(p)!, snapshot, policy: a.detail ? policy : null, limits: a.detail ? limitsOf(p) : null, detail_at_ms: a.detail ? now : null };
  },
  full_detect_read: async (w, a): Promise<FdRead> => {
    const p = await fdPack(w, a.address, a.gen);
    w.observeBoard(a.address, p.bms);
    const limits = limitsOf(p);
    return { address: a.address, gen: a.gen, channel: w.link!.bus === "can" ? "uart1" : "uart0", identity: identityOf(p)!, policy: { setting: { ...p.fd }, effective: effectiveFor(p.fd, limits) },
      serial: p.bms, limits, group0: p.group0, violations: check(p.fd, limits) };
  },
  full_detect_write: async (w, a): Promise<FdSaved> => {
    // `write_command`: a value read on an earlier connection is never written
    if (!w.link || w.link.gen !== a.gen) throw uart1("fd-stale");
    const l = bound(w, a.installation);
    const p = await fdPack(w, a.address, a.gen);
    // `expected_board`: the installation's current board here is the one the value was read from; the pack's fresh
    // String 2 must be that board (`Expected::Board`, `write_session_uart0`)
    const stored = w.store.current(w.store.get(l.installation!), a.address);
    if (!stored) throw uart1Refusal("no-board");
    if (stored.bms_serial !== a.expected || p.bms !== a.expected) throw uart1Refusal("board-changed");
    if (p.build!.build_id !== a.buildId) throw uart1("fd-build-changed");
    const limits = limitsOf(p);
    const v = check(a.setting, limits);
    if (v.length) throw uart1("fd-invalid", { now: null, violations: v });
    if (w.faults.has("fd:rtn04", a.address) || (w.link!.bus === "can" && (p.group0 & 1) === 0)) throw uart1("fd-denied");
    if (w.faults.has("fd:rtn05", a.address)) throw uart1("fd-invalid-fw");
    // RTN 08: taken into RAM, not persisted; the previous setting stays stored
    if (w.faults.has("fd:rtn08", a.address)) throw uart1("fd-persist");
    await w.clock.sleep(300);
    if (w.faults.has("fd:readback", a.address)) throw uart1("fd-readback-differs", { now: { setting: { ...p.fd }, effective: effectiveFor(p.fd, limits) } });
    p.fd = { ...a.setting };
    return { address: a.address, gen: a.gen, policy: { setting: { ...p.fd }, effective: effectiveFor(p.fd, limits) }, serial: p.bms! };
  },

  marker_read: async (w, a) => {
    const l = w.link;
    if (!l) throw "not connected";
    const p = w.packsOn(l.key).get(a.address);
    await w.clock.sleep(150);
    if (!w.answers(p)) return { gen: l.gen, address: a.address, bus: l.bus, kind: "unknown", version: null, marker: null, slaves: null, may_set: false, may_clear: false };
    return w.markerView(p, l.bus, l.gen);
  },
  marker_set: async (w, a) => {
    bound(w, a.installation);
    const l = w.link!;
    const p = await packAt(w, a.address);
    const v = w.markerView(p, l.bus, l.gen);
    if (a.on ? !v.may_set : !v.may_clear) throw JSON.stringify({ kind: "refused", reason: a.on ? "marker-set" : "marker-clear" });
    await w.clock.sleep(400);
    const inst = w.store.get(l.installation!);
    if (a.on) { if (p.marker === "off") inst.expected_slaves = p.slaves; p.marker = "on"; p.slaves = 0; }
    else { p.marker = "off"; p.slaves = p.dip_slaves; inst.expected_slaves = null; }
    inst.marker_last_on = a.on; w.store.writes += 1;
    return w.markerView(p, l.bus, l.gen);
  },
};

function socStore(p: SimPack): SocStoreRead {
  const rec = { remaining_ah: (p.model.capacity_ah * p.model.soc) / 100, full_ah: p.model.capacity_ah, charged_kwh: 400, discharged_kwh: 380, cycles: p.model.cycles, soc_reference: 0, soc_decrease: 0 };
  return {
    store: { class: ["valid", "valid"], compare: "same", crc_ok: [true, true], boot: "primary", live_p58_ah: p.model.capacity_ah, live_p59_ah: p.model.capacity_ah, live_charged_kwh: 400, live_discharged_kwh: 380,
      live_remaining_ah: rec.remaining_ah, live_full_ah: rec.full_ah, live_soc: p.model.soc, raw: ["00", "00"], records: [rec, rec] },
    records: !!(p.build!.read_caps & (1 << CAP.soc_store)), energy: !!(p.build!.read_caps & (1 << CAP.energy)), checkpoint: !!(p.build!.flags & (1 << 6)),
  };
}
