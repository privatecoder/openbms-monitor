/** The flash engine: `firmware_start` in the backend's order (each step names its Rust function), the timed stages,
 *  the end evaluation through `rules.ts`, pending records, the series grant (`SeriesSlot`), recovery, the post-flash
 *  pinning and `firmware_recheck`. A change of those Rust functions needs the matching change here. */
import type { BenchPack, FirmwareDone, FirmwareImage, FirmwareStage, FlashComparison, FlashSide, FlashStarted, Recheck } from "../api";
import type { Parameters } from "../params";
import { endpointKey } from "../maint";
import { send } from "./events";
import { classify, firmwareAfter, flashText, patchByName, timing } from "./fixtures";
import type { SimPack } from "./pack";
import { chosenBoard, confirmationOk, imageResult, markerStep, masterMarkerCheck, pendingRefusal, pendingSameBoard, proofSerial, proofState, recoveryConfirmationOk, seriesClean, seriesConfirmationOk, seriesOrder, seriesPendingRefusal, u0Marker, type ImageKind } from "./rules";
import { bankCheck, seriesScans } from "./cmd/maint";
import { maintErr, refused } from "./cmd/types";
import type { World } from "./world";

const RECOVERY_PACK = 255;
let attempts = 0;
let runs = 0;

interface Series { run: number; installation: string; key: string; sha: string; custom: boolean; order: number[]; scan: number; next: number; running: number | null; stopped: boolean }
let series: Series | null = null;
/** the state a flash started from, per installation, port and address (`pin`): the post-flash check compares with it */
const pinned = new Map<string, { attempt: number; side: FlashSide; image: FirmwareImage; params: Parameters | null }>();
const pinKey = (inst: string, key: string, address: number) => `${inst}|${key}|${address}`;

export function resetFlash() { series = null; pinned.clear(); }
/** `firmware::series_open_for`: a series of this installation is confirmed and not ended (also after a stop) */
export const seriesOpenFor = (installation: string) => series?.installation === installation;
export const seriesState = () => series && { run: series.run, order: series.order, next: series.next, running: series.running, stopped: series.stopped };

// the backend's texts (`openbms_flash::Error`, `firmware.rs`) in the language the command was sent with
const text = (w: World, de: string, en: string) => w.pick(de, en);
let lang = "de";
const busyText = (_w?: World) => flashText("port_busy", lang);
const runningText = (_w?: World) => flashText("already_running", lang);
const cancelledText = (_w?: World) => flashText("cancelled", lang);
const changedText = (_w?: World) => flashText("image_changed", lang);

/** `read_image` + `confirmed_image` */
function readImage(w: World, path: string, allowCustom: boolean, sha: string, l: string): FirmwareImage {
  lang = l;
  const image = classify(path, allowCustom, l);
  if (image.sha256 !== sha) throw changedText(w);
  return image;
}
const kindOf = (image: FirmwareImage): ImageKind => image.kind;
/** the listed build of an image with the patch functions: [build id, shows 64/03 on RS485-1/2] */
const buildOf = (image: FirmwareImage): [string, boolean] | null => { const b = patchByName(image.release); return b ? [b.build_id, b.uart0] : null; };

/** what one RS485-1/2 identity read (64/03) of a board shows: its build, where the build shows it there */
export interface Found { version: string; build_id: string; format: number; flags: number; positive: boolean }
const found = (p: SimPack): Found | null => {
  const b = p.build;
  return b && b.uart0 ? { version: b.name, build_id: b.build_id, format: b.format, flags: b.flags, positive: b.positive } : null;
};
/** `flash_check::Side::new`: the build from the identity read (`found`), the bit-3 direction from it or, without one,
 *  from the image flashed (`positive`) */
function side(p: SimPack, f: Found | null, positive: boolean | null = null): FlashSide {
  return {
    serial: p.bms, build: f ? { version: f.version, format: f.format, build_id: f.build_id, flags: f.flags } : null, positive: f ? f.positive : positive,
    switches: [...p.switches], charge: { soc: p.model.soc, remaining_ah: (p.model.capacity_ah * p.model.soc) / 100, full_ah: p.model.capacity_ah, cycles: p.model.cycles },
  };
}
/** `flash_check::SOC_STEP`, `FULL_STEP` */
const SOC_STEP = 5, FULL_STEP = 1;
/** `flash_check::compare`: raw values decide a change, the decoded values and units are shown; null: that side unread */
export function compare(before: FlashSide, after: FlashSide, pb: Parameters | null, pa: Parameters | null): FlashComparison {
  const identity = before.serial && after.serial ? (before.serial === after.serial ? "same" : "changed") : "unchecked";
  const both = pb && pa;
  const params = both ? pb.parameters.flatMap((x, i) => (x.raw !== pa.parameters[i].raw ? [{ index: x.index, key: x.key, unit: x.unit, before: x.value, after: pa.parameters[i].value }] : [])) : null;
  const switches = both ? pb.function_switches.flatMap((b, group) => (pa.function_switches[group] !== b ? [{ group, before: b, after: pa.function_switches[group] }] : [])) : null;
  const b = before.charge, a = after.charge;
  const charge = b && a ? Math.abs(a.soc - b.soc) >= SOC_STEP || Math.abs(a.full_ah - b.full_ah) >= FULL_STEP || a.cycles !== b.cycles : null;
  const differs = identity === "changed" || !!params?.length || !!switches?.length || charge === true;
  const complete = identity !== "unchecked" && params !== null && charge !== null;
  return { before, after, identity, params, switches, charge, verdict: differs ? "differs" : complete ? "same" : "incomplete" };
}

const STAGES: FirmwareStage[] = ["preflight", "bootloader", "erase", "block", "finalize", "app_restart", "post_check"];

interface Job { key: string; address: number; image: FirmwareImage; installation: string | null; pendingId: number | null; attempt: number; recovery: boolean; seriesRun: number | null; packs: Map<number, SimPack> }

/** the timed run in the background; the end event comes once */
async function runJob(w: World, j: Job) {
  const { address, image } = j;
  const pack = j.recovery ? [...j.packs.values()].find((p) => p.state === "bootloader") : j.packs.get(address);
  const before = pack ? side(pack, found(pack)) : null;
  const paramsBefore = pack ? pack.parameters() : null;
  const deviceBefore = pack?.device() ?? null;
  const total = image.blocks;
  const progress = (stage: FirmwareStage, block: number | null = null) => send("firmware-progress", { attempt: j.attempt, stage, block, total: stage === "block" ? total : null });
  const done = (d: Partial<FirmwareDone>) => {
    w.flashing = false;
    if (j.seriesRun !== null && series?.run === j.seriesRun) series.running = null;
    send("firmware-done", { attempt: j.attempt, ok: false, error: null, stage: null, written: false, before: deviceBefore, after: null, log: `/sim/logs/flash-${j.attempt}.log`, pending: false, identity: "unchecked", recovery: j.recovery, evidence: { ambiguous: false, error: null, proof: "none" }, ...d });
  };
  // `maint::after_flash`: a preflight failure changed nothing; after the reset the record goes only when the
  // application answers again as the board flashed (its String 2), else it stays (the pack may hang in its bootloader)
  const fail = (stage: FirmwareStage, written: boolean, error: string) => {
    const back = stage === "preflight" || (!!pack && pack.state === "app" && w.answers(pack) && (!stored || pack.bms === stored));
    if (back && j.pendingId !== null) w.store.clearPending(j.pendingId);
    if (j.seriesRun !== null && series?.run === j.seriesRun) series.stopped = true;
    done({ ok: false, stage, written, error, pending: !back, before: null });
  };
  const stored = pack?.bms ?? null;
  // a recovery starts at the bootloader: there is no application to restart
  if (!j.recovery) {
    progress("preflight");
    await w.clock.sleep(400);
    if (w.faults.take("flash:reset-rtn08", address)) return fail("preflight", false, flashText("reset_refused_rtn08", lang));
  }
  progress("bootloader");
  await w.clock.sleep(timing("restart_answer_ms", 1500));
  // the bootloader did not answer: nothing written, the application runs on (its answer clears the record)
  if (w.faults.take("flash:bootloader", address)) return fail("bootloader", false, flashText("bootloader_timeout", lang));
  if (pack) pack.state = "bootloader";
  progress("erase");
  await w.clock.sleep(800);
  const broken = w.faults.take("flash:block", address);
  for (let b = 0; b < total; b++) {
    // zero-based, sent before each block (also the one that fails)
    progress("block", b);
    if (broken && b + 1 >= (broken.n ?? 0)) return fail("block", true, flashText("block_rejected", lang, [[`"block":"31"`, `"block":"${b + 1}"`]]));
    await w.clock.sleep(30);
  }
  progress("finalize");
  await w.clock.sleep(300);
  progress("app_restart");
  await w.clock.sleep(1500);
  if (w.faults.take("flash:noreturn", address)) {
    if (j.seriesRun !== null && series?.run === j.seriesRun) series.stopped = true;
    return done({ ok: false, stage: "app_restart", written: true, pending: true, error: flashText("restart_timeout", lang), before: null });
  }
  if (!j.recovery) { progress("post_check"); await w.clock.sleep(400); }
  if (!pack) return fail("post_check", true, "no board");
  // the board runs the image now
  pack.state = "app";
  pack.firmware = firmwareAfter(image, pack.custom_reports);
  if (w.faults.take("flash:wrongversion", address)) pack.firmware = "oem-unknown";
  if (w.faults.take("flash:paramdiff", address)) pack.raws[60] += 1;
  if (w.faults.take("flash:switchdiff", address)) pack.switches[1] ^= 0x01;
  if (w.faults.take("flash:charge", address)) pack.model.soc = Math.max(0, pack.model.soc - 20);
  if (w.faults.take("flash:serialchange", address)) pack.bms = `${pack.bms ?? "SIM"}-X`;
  // one observation after the flash (String 2 and the RS485-1/2 identity); the identity faults change what it shows,
  // and the result, the after side, the comparison and the proof all come from it
  const serialAfter = pack.bms;
  let foundAfter = found(pack);
  if (w.faults.take("flash:noidentity", address)) foundAfter = null;
  if (foundAfter && w.faults.take("flash:wrongbuild", address)) foundAfter = { ...foundAfter, build_id: "00000000deadbeef" };
  // `image_result`: a listed build by its build id, an original none
  const r = imageResult(image, buildOf(image), pack.device()?.firmware_version ?? null, foundAfter && { version: foundAfter.version, build_id: foundAfter.build_id }, false);
  const answered = r.kind === "match";
  // `proof_serial`: the proof belongs to the String 2 read back, only when it is the board read before the flash
  const board = proofSerial(stored, serialAfter);
  const c = compare(before!, side(pack, foundAfter, patchByName(image.release)?.positive ?? null), paramsBefore, pack.parameters());
  if (!answered && c.verdict !== "differs") c.verdict = r.kind === "mismatch" ? "differs" : "incomplete";
  const evidenceError = w.faults.take("flash:evidence", address) ? text(w, "Speicher voll (simuliert)", "store full (simulated)") : null;
  // the pending record goes with a finished flash (`after_flash`), in the same store update as the proof; a failed
  // update keeps both as they were
  let stored_proof = false;
  if (!evidenceError) {
    if (j.pendingId !== null) { w.store.clearPending(j.pendingId); w.store.pending = w.store.pending.filter((p) => !(p.endpoint === j.key && (p.pack === address || p.pack === RECOVERY_PACK))); }
    const inst = j.installation ? w.store.find(j.installation) : null;
    if (inst && board && answered && buildOf(image)) { inst.proofs[address] = { release: image.release, serial: board, at: Date.now() }; stored_proof = true; }
  }
  const proof = proofState(!!buildOf(image) && !!j.installation, stored_proof, !!evidenceError);
  if (j.installation && !j.recovery) pinned.set(pinKey(j.installation, j.key, address), { attempt: j.attempt, side: before!, image, params: paramsBefore });
  const log = w.store.logs.find((l) => l.file === `sim-flash-${j.attempt}`);
  if (log) log.result = c.verdict === "same" && answered ? "ok" : "unverified";
  const pendingKept = !!evidenceError;
  if (j.seriesRun !== null && series?.run === j.seriesRun) {
    const clean = answered && !evidenceError && (proof === "none" || proof === "stored") && seriesClean(true, pendingKept, c.verdict, pack.device()?.firmware_version ?? null, image);
    if (!clean) series.stopped = true;
  }
  done({
    ok: true, written: true, before: deviceBefore, after: pack.device(), pending: pendingKept, comparison: j.recovery ? null : c,
    identity: r.kind, mismatch: r.kind === "mismatch" ? r.reported : null, evidence: { ambiguous: false, error: evidenceError, proof },
    ...(j.recovery ? { recovered_at: address === RECOVERY_PACK ? null : address } : {}),
  });
}

export async function firmwareStart(w: World, a: { port: string; address: number; path: string; allowCustom: boolean; expectedSha256: string; confirmation: string; lang: string; installation: string | null; expected: string | null; series: { run: number; listed: number[] } | null }): Promise<FlashStarted> {
  const address = a.address;
  // `is_dip`
  lang = a.lang;
  if (!Number.isInteger(address) || address < 0 || address > 15) throw flashText("address", a.lang, [["16", String(address)]]);
  const image = readImage(w, a.path, a.allowCustom, a.expectedSha256, a.lang);
  const ok = a.series ? seriesConfirmationOk(a.series.listed.length, image.custom, a.confirmation) : confirmationOk(address, image.custom, a.confirmation);
  if (!ok) throw cancelledText(w);
  // `reserve_bus_wait`
  if (w.holder && w.holder !== "flash") throw busyText(w);
  const key = a.port.trim();
  // `series_lock().admit`, `series_pending`
  if (a.series) {
    const s = series;
    const listedSame = s && s.order.length === a.series.listed.length && s.order.every((x) => a.series!.listed.includes(x));
    if (!s || s.run !== a.series.run || s.stopped || s.running !== null || !listedSame || s.order[s.next] !== address || s.key !== key || s.sha !== image.sha256 || s.installation !== a.installation) throw refused("series-not-confirmed");
    const pr = seriesPendingRefusal(w.store.pending);
    if (pr) throw maintErr(pr);
  } else if (series && !series.stopped) throw refused("series-open");
  // `pending_check`
  const pr = pendingRefusal(w.store.pending, key, address);
  if (pr) throw maintErr(pr);
  const inst = a.installation ? w.store.get(a.installation) : null;
  if (w.flashing) throw runningText(w);
  w.flashing = true;
  try {
    // `stop_monitor_and_tell`, `open_port`
    w.takePort(key);
    if (!w.port(key)) throw text(w, `Port ${key} nicht gefunden`, `port ${key} not found`);
    const packs = w.packsOn(key);
    const target = packs.get(address);
    const read = target && w.answers(target) ? target.bms : null;
    let bank: FlashStarted["bank"] = "none";
    let marker: string | undefined;
    if (inst) {
      // `quiet_first`
      const bus = w.busState(key);
      if (bus.bus !== "quiet") throw flashText("bus_busy", a.lang, [["42", "240"]]);
      // `check_bank`
      const b = bankCheck(w, inst.id, packs);
      if (b.state === "mismatch") throw maintErr({ kind: "other-bank", serial: b.serial });
      bank = b.state === "absent" ? "unchecked" : b.state === "none" ? "none" : b.state;
      // `check_target_board`
      const cur = w.store.current(inst, address);
      if (cur && read && cur.bms_serial !== read && !cur.aliases.includes(read)) throw refused("other-pack");
      if (a.series) { const sc = seriesScans.get(series!.scan); const want = sc?.serials.get(address); if (want && read !== want) throw refused("series-target-changed"); }
      // `pending_same_board`
      const ps = pendingSameBoard(w.store.pending, key, address, read);
      if (ps) throw maintErr(ps);
      if (address === 0) {
        const m = target;
        const own = m?.build?.uart0 ? m.marker : null;
        if (own === "on" || own === "off") {
          // the master's own trusted RS485-1/2 status decides first
          // a clear lets the master poll its DIP slaves again one cycle later
          const step = markerStep(own, true, true, kindOf(image), m ? m.dip_slaves : 0);
          // `bench-dip-on`: cleared, but the master polls its slaves again: marker off and the kept count used up
          if ("err" in step && step.err === "bench-dip-on" && m) { m.marker = "off"; m.slaves = m.dip_slaves; inst.marker_last_on = false; inst.expected_slaves = null; }
          if ("err" in step) throw refused(step.err);
          if (step.ok === "released" && m) { m.marker = "off"; m.slaves = 0; inst.marker_last_on = false; inst.expected_slaves = null; }
          marker = step.ok;
        } else {
          const ctl = w.controlKey(inst.control);
          const cm = ctl ? w.packsOn(ctl).get(0) : undefined;
          const fresh = !cm || !w.answers(cm) ? null : cm.build ? cm.marker : "no-0x64";
          const releaseFirst = fresh === "on" && kindOf(image) !== "maintenance";
          const r = fresh !== null ? masterMarkerCheck(0, kindOf(image), fresh, inst.marker_last_on, releaseFirst) : u0Marker("unchecked", inst.marker_last_on, kindOf(image));
          if ("err" in r) throw refused(r.err);
          marker = r.ok ?? undefined;
        }
      }
    } else {
      // „Platine flashen“: the board the search showed (`chosen_board`), its pending record, its RS485-1/2 marker
      const cb = chosenBoard(a.expected, read);
      if (cb) throw refused(cb);
      const ps = pendingSameBoard(w.store.pending, key, address, read);
      if (ps) throw maintErr(ps);
      const own = target?.build?.uart0 ? target.marker : null;
      const step = markerStep(own, own !== null, own !== null, kindOf(image), target && own === "on" ? target.dip_slaves : 0);
      // `bench-dip-on`: the marker was cleared, the board polls its slaves again; the flash is refused
      if ("err" in step && step.err === "bench-dip-on" && target) { target.marker = "off"; target.slaves = target.dip_slaves; }
      if ("err" in step) throw refused(step.err);
      if (step.ok === "released" && target) { target.marker = "off"; target.slaves = target.dip_slaves; }
      marker = step.ok;
    }
    // the pending record before the restart (`add_pending_with`)
    const attempt = ++attempts;
    const pending = w.store.addPending(key, address, image.release, read);
    w.store.addLog(a.installation, address, "flash", image.release).file = `sim-flash-${attempt}`;
    // in the same transaction the version proof of its places ends (`replace_image_evidence(places, None)`): the
    // installation's place, or on the bench every place that knows the board's String 2
    if (inst) { delete inst.proofs[address]; pinned.delete(pinKey(inst.id, key, address)); }
    else if (read) for (const i of w.store.installations) for (const [x, list] of Object.entries(i.boards)) if (list.some((b) => b.bms_serial === read || b.aliases.includes(read))) delete i.proofs[Number(x)];
    if (a.series) series!.running = address;
    const job: Job = { key, address, image, installation: a.installation, pendingId: pending.id, attempt, recovery: false, seriesRun: a.series?.run ?? null, packs };
    if (a.series) series!.next += 1;
    void runJob(w, job);
    return { attempt, bank, ...(marker ? { marker: marker as FlashStarted["marker"] } : {}) };
  } catch (e) { w.flashing = false; if (a.series && series) series.stopped = true; throw e; }
}

export function seriesBegin(w: World, a: { port: string; installation: string; addresses: number[]; scanId: number; path: string; allowCustom: boolean; expectedSha256: string; confirmation: string; lang: string }) {
  const order = seriesOrder(a.addresses);
  if (!order) throw refused("series-not-confirmed");
  const image = readImage(w, a.path, a.allowCustom, a.expectedSha256, a.lang);
  if (!seriesConfirmationOk(a.addresses.length, image.custom, a.confirmation)) throw cancelledText(w);
  if (w.flashing) throw runningText(w);
  w.store.get(a.installation);
  const pr = seriesPendingRefusal(w.store.pending);
  if (pr) throw maintErr(pr);
  // `SeriesSlot::begin`: one open series, for the search it was confirmed on
  if (series && !series.stopped && series.running !== null) throw refused("series-open");
  const sc = seriesScans.get(a.scanId);
  if (!sc || sc.installation !== a.installation || sc.port !== a.port.trim() || !order.every((x) => sc.serials.has(x) || true)) throw refused("series-scan");
  series = { run: ++runs, installation: a.installation, key: a.port.trim(), sha: image.sha256, custom: image.custom, order, scan: a.scanId, next: 0, running: null, stopped: false };
  return { run: series.run, order };
}
export function seriesEnd(run: number) { if (series?.run === run) series = null; }
export function seriesEndIdle() {
  if (series && series.running !== null) throw refused("series-running");
  series = null;
}

export function recoveryProbe(w: World, a: { port: string; lang: string }): number {
  lang = a.lang;
  if (w.flashing) throw runningText(w);
  if (w.holder) throw busyText(w);
  w.takePort(a.port);
  const boot = [...w.packsOn(a.port).values()].filter((p) => p.state === "bootloader");
  if (boot.length === 0) throw flashText("recovery_none", a.lang);
  if (boot.length > 1) throw flashText("recovery_two", a.lang);
  return 256;
}
export function recoveryStart(w: World, a: { port: string; path: string; allowCustom: boolean; expectedSha256: string; confirmation: string; lang: string }): number {
  const image = readImage(w, a.path, a.allowCustom, a.expectedSha256, a.lang);
  if (!recoveryConfirmationOk(image.custom, a.confirmation)) throw cancelledText(w);
  if (w.holder) throw busyText(w);
  if (series && !series.stopped) throw refused("series-open");
  if (w.flashing) throw runningText(w);
  w.flashing = true;
  w.takePort(a.port);
  const key = a.port.trim();
  const packs = w.packsOn(key);
  const board = [...packs.values()].find((p) => p.state === "bootloader");
  const attempt = ++attempts;
  const pending = w.store.addPending(key, RECOVERY_PACK, image.release, null);
  void runJob(w, { key, address: board?.address ?? RECOVERY_PACK, image, installation: null, pendingId: pending.id, attempt, recovery: true, seriesRun: null, packs });
  return attempt;
}

export function recheck(w: World, a: { installation: string; port: string; address: number; attempt: number | null }): Recheck {
  const key = a.port.trim();
  const none: Recheck = { bus: "quiet", error: null, info: null, name: null, comparison: null, identity: null, mismatch: null };
  if (w.link && w.link.key === key) return { ...none, bus: "monitor" };
  const s = w.busState(key);
  if (s.bus === "polling" || s.bus === "traffic") return { ...none, bus: "traffic" };
  const p = w.packsOn(key).get(a.address);
  if (!w.answers(p)) return none;
  const pin = pinned.get(pinKey(a.installation, key, a.address));
  if (!pin || (a.attempt !== null && pin.attempt !== a.attempt)) return { ...none, info: p.device(), name: p.name };
  const f = found(p);
  const c = compare(pin.side, side(p, f), pin.params, p.parameters());
  const r = imageResult(pin.image, buildOf(pin.image), p.device()?.firmware_version ?? null, f && { version: f.version, build_id: f.build_id }, false);
  return { bus: "quiet", error: null, info: p.device(), name: p.name, comparison: c, identity: r.kind, mismatch: r.kind === "mismatch" ? r.reported : null };
}
export function postEnd(installation: string, port: string) {
  for (const k of [...pinned.keys()]) if (k.startsWith(`${installation}|${port.trim()}|`)) pinned.delete(k);
}

/** `bench_scan`: listen, then 0x51 on 0–15 with String 2 and the RS485-1/2 marker each */
export async function benchScan(w: World, port: string) {
  if (w.flashing || w.holder) throw maintErr({ kind: "busy" });
  w.scanCancel = false;
  w.takePort(port);
  if (!w.port(port)) throw maintErr({ kind: "connection", message: text(w, `Port ${port} nicht gefunden`, `port ${port} not found`) });
  w.holder = "scan";
  try {
    await w.clock.sleep(600);
    const s = w.busState(port);
    if (s.bus === "polling" || s.bus === "traffic") return { traffic: 240, packs: [], cancelled: false };
    const packs = w.packsOn(port);
    const found: BenchPack[] = [];
    let cancelled = false;
    for (let x = 0; x < 16; x++) {
      if (w.scanCancel) { cancelled = true; break; }
      await w.clock.sleep(w.faults.has("scan:slow") ? 800 : 50);
      const d = w.device51(port, x);
      const p = packs.get(x);
      if (!d || !p) continue;
      const shows = !!p.build?.uart0;
      found.push({ address: x, info: d, serial: p.bms, version: shows ? p.build!.name : null, marker: shows ? p.marker : null });
    }
    // a pending pack that answers as the board flashed is cleared
    w.store.pending = w.store.pending.filter((pd) => !(pd.endpoint === port.trim() && found.some((f) => f.address === pd.pack && (!pd.bms_serial || f.serial === pd.bms_serial))));
    return { traffic: 0, packs: found, cancelled };
  } finally { w.holder = null; }
}

export const keyOf = endpointKey;
