/** `write_parameters` / `write_name` / `set_serial` semantics (`bms_memory.rs` `write_checked`, `uart1_id::write`,
 *  `bank::check_target`), followed in the backend's order: the bound installation, the target's String 2, a fresh
 *  read, the rebase of the edit (stale), the CAN socket's gate (E3 before sending), the firmware's plausibility rules
 *  (RTN 06), a lost answer (unanswered / unclear), the read-back. Fault switches force one outcome per pack. */
import type { NameWrite, ParamWrite } from "../api";
import type { Parameters } from "../params";
import { isSigned, violations, type Wire } from "../paramWrite";
import { G0 } from "../access";
import { V } from "./fixtures";
import { noteIdentity } from "./cmd/connection";
import type { SimPack } from "./pack";
import type { World } from "./world";

/** `bound`: writes belong to the connection's installation */
export function bound(w: World, installation: string | null | undefined) {
  const l = w.link;
  if (!l) throw "not connected";
  if (!l.installation) throw "view only: writing to a pack needs a connection with an installation";
  if (l.installation !== installation) throw "the connection belongs to another installation than the one chosen; connect again";
  return l;
}

/** a refusal of the CAN socket's binary service as the backend words it (`uart1_refusal`, from the vectors) */
export const uart1Refusal = (code: string): string => (V.errors.uart1 as Record<string, string>)[code] ?? JSON.stringify({ kind: "uart1", error: code });

/** `bank::check_target`: String 2 of the target first; an unconfirmed board or a failed read refuses (`bank::refusal`).
 *  A master polling its slaves stays silent on RS485-1/2, so nothing goes out to it there. */
export function checkTarget(w: World, address: number): { unchecked: boolean; pack: SimPack } {
  const l = w.link!;
  const p = w.packsOn(l.key).get(address);
  if (!w.answers(p) || w.pollingMaster(l.key, p)) throw JSON.stringify({ kind: "bank", state: "failed", address, error: "no-answer" });
  if (l.bus === "can" && !p.build) return { unchecked: true, pack: p };
  if (l.bus === "pack" && l.installation) noteIdentity(w, l.installation, address, p.bms);
  if (!p.bms) return { unchecked: true, pack: p };
  const id = w.identities.get(address);
  if (id && !id.confirmed && id.serial === p.bms) throw JSON.stringify({ kind: "bank", state: "unconfirmed", address, why: id.why, serial: id.serial, installation: null });
  return { unchecked: false, pack: p };
}

/** `uart1_id::identity` before a CAN socket parameter write: the target's fresh String 2 over the binary service (an
 *  original image does not answer it: `no-answer`; no canonical one: `unchecked`), then it must be the String 2 the
 *  edited column was read with (`Expected::Column`: also a column without one refuses, `changed`); an unsupported
 *  patch is written over RS485-1/2 only (`unsupported`). */
function canTarget(w: World, address: number, column: string | null) {
  const p = w.packsOn(w.link!.key).get(address);
  if (!w.answers(p) || !w.binaryService(p)) throw uart1Refusal("no-answer");
  if (!p.build) throw uart1Refusal("unsupported");
  if (!p.bms) throw uart1Refusal("unchecked");
  if (p.bms !== column) throw uart1Refusal("changed");
}

const signed = (raws: number[]) => raws.map((r, i) => (isSigned(i) && r >= 0x8000 ? r - 0x10000 : r));

/** `Values::rebase`: the edit on top of the fresh read; null when an untouched value changed meanwhile */
function rebase(base: Wire, edited: Wire, fresh: Wire): Wire | null {
  const raws = fresh.raws.map((f, i) => (edited.raws[i] === base.raws[i] ? (f === base.raws[i] ? f : NaN) : edited.raws[i]));
  const switches = fresh.switches.map((f, i) => (edited.switches[i] === base.switches[i] ? (f === base.switches[i] ? f : NaN) : edited.switches[i]));
  return raws.some(Number.isNaN) || switches.some(Number.isNaN) ? null : { raws, switches };
}

const wireOf = (p: Parameters): Wire => ({ raws: p.parameters.map((x) => x.raw), switches: [...p.function_switches] });

function snapshot(w: World, address: number, kind: "read" | "written" | "refused", params: Parameters) {
  const inst = w.store.find(w.link?.installation);
  if (inst) w.store.snapshot(inst, address, w.packsOn(w.link!.key).get(address)?.bms ?? null, kind, params);
}

export async function writeParameters(w: World, a: { address: number; installation: string | null; base: Wire; edited: Wire; restore: boolean; serial: string | null }): Promise<{ value: ParamWrite; unchecked: boolean }> {
  const l = bound(w, a.installation);
  const uart1 = l.bus === "can";
  if (uart1) canTarget(w, a.address, a.serial);
  const { unchecked, pack } = checkTarget(w, a.address);
  await w.clock.sleep(w.delay(pack, 300));
  const fresh = pack.parameters();
  const lockChanged = ((a.base.switches[0] ^ fresh.function_switches[0]) & G0.lockState) !== 0;
  const values = a.restore ? a.edited : lockChanged ? null : rebase(a.base, a.edited, wireOf(fresh));
  if (!values) return { value: { kind: "stale", fresh, ...(lockChanged ? { lock_changed: true } : {}) }, unchecked };
  // the CAN socket's write gate (Group0 bit 0) is checked before sending: nothing goes out
  if (uart1 && pack.build && (fresh.function_switches[0] & G0.write) === 0) throw JSON.stringify({ kind: "uart1", error: "write-locked" });
  // the gates are never changed by a parameter write over the CAN socket (`group0_plan`): the fresh bits stay
  const switches = [...values.switches];
  if (uart1) switches[0] = (switches[0] & ~(G0.write | G0.start | G0.lockState | G0.powerLock)) | (fresh.function_switches[0] & (G0.write | G0.start | G0.lockState | G0.powerLock));
  const raws = signed(values.raws);
  const forced = (k: "refused" | "locked" | "unanswered" | "unclear") => w.faults.has(`write:${k}`, a.address);
  if (forced("locked") || (!uart1 && (fresh.function_switches[0] & G0.lockState) === 0 && raws[65] !== pack.raws[65])) {
    snapshot(w, a.address, "refused", fresh);
    return { value: { kind: "refused", refusal: "locked", stored: fresh, ...(uart1 ? { switches_live: false } : {}) }, unchecked };
  }
  if (forced("refused") || violations(raws).length) {
    // RTN 06: the switches sent are live until a restart, the values are not stored (CAN socket E2: nothing taken)
    if (!uart1) pack.switches = [...switches];
    snapshot(w, a.address, "refused", fresh);
    return { value: { kind: "refused", refusal: "refused", stored: fresh, switches_live: !uart1 }, unchecked };
  }
  const inst = w.store.find(l.installation);
  if (forced("unclear")) {
    return { value: uart1 ? { kind: "unclear", error: JSON.stringify({ kind: "uart1", error: "no-answer" }), read_back: null, before: fresh } : { kind: "unclear", error: w.pick("keine Antwort (Timeout)", "timeout") }, unchecked };
  }
  pack.raws = raws; pack.switches = switches;
  if (inst) inst.param_history[a.address] = { at: Date.now(), previous: fresh };
  snapshot(w, a.address, "written", pack.parameters());
  if (forced("unanswered")) return { value: { kind: "written", read_back: pack.parameters(), read_error: null, unanswered: true, ...(uart1 ? { before: fresh } : {}) }, unchecked };
  await w.clock.sleep(150);
  return { value: { kind: "written", read_back: pack.parameters(), read_error: null, unanswered: false, ...(uart1 ? { before: fresh } : {}) }, unchecked };
}

/** `bms_memory::set_serial`: RS485-1/2 only, the right bank first (its String 2 is the value before), write, read back.
 *  The app's own String 2 write keeps the board under the new serial (the old one an alias, `board_written`); at the
 *  master the installations of this endpoint that stored the old serial follow it (`follow_master_serial`); String 1
 *  of a known board is kept for it (`battery_written`). */
export async function setSerial(w: World, address: number, installation: string | null, which: "bms" | "battery", text: string) {
  const l = bound(w, installation);
  if (l.bus !== "pack") throw "this command exists only on RS485-1/2";
  const { unchecked, pack } = checkTarget(w, address);
  const pre = pack.bms;
  await w.clock.sleep(250);
  const value = text.trim();
  if (which === "bms") pack.bms = value || null; else pack.battery = value || null;
  const inst = w.store.find(l.installation);
  const master = which === "bms" && address === 0;
  const master_updated: string[] = [];
  if (inst && which === "bms" && value) {
    const cur = w.store.current(inst, address);
    if (pre && cur && cur.bms_serial === pre && pre !== value) { cur.aliases = [...cur.aliases, pre]; cur.bms_serial = value; cur.last_seen = Date.now(); w.store.writes += 1; }
    else if (!cur || cur.bms_serial !== value) w.store.addBoard(inst, address, value, pack.battery);
    w.observeBoard(address, pack.bms);
    if (master && pre && pre !== value) {
      for (const i of w.store.installations) {
        if ((i.endpoints.includes(l.key) || w.controlKey(i.control) === l.key) && i.master_serial === pre) { i.master_serial = value; w.store.writes += 1; master_updated.push(i.name); }
      }
    }
  }
  if (inst && which === "battery" && !unchecked && pre) {
    const b = (inst.boards[address] ?? []).find((x) => x.bms_serial === pre || x.aliases.includes(pre));
    if (b) { b.battery_serial = value || null; w.store.writes += 1; }
  }
  const read = value ? { kind: "set" as const, value, truncated: false } : { kind: "empty" as const };
  return { value: { value: read, read_error: null, master_updated, master_unchecked: master && !pre, board_unchecked: false }, unchecked };
}

export async function writeName(w: World, a: { address: number; installation: string | null; expected: string; name: string }): Promise<{ value: NameWrite; unchecked: boolean }> {
  const l = bound(w, a.installation);
  if (l.bus !== "pack") throw "the device name is written over RS485-1/2 only";
  const { unchecked, pack } = checkTarget(w, a.address);
  await w.clock.sleep(250);
  const fresh = pack.parameters();
  if (fresh.device_name !== a.expected) return { value: { kind: "stale", fresh }, unchecked };
  if (a.expected === a.name) return { value: { kind: "unchanged", fresh }, unchecked };
  pack.name = a.name;
  return { value: { kind: "written", read_back: pack.parameters(), read_error: null }, unchecked };
}
