/** `write_parameters` / `write_name` / `set_serial` semantics (`bms_memory.rs` `write_checked`, `uart1_id::write`,
 *  `bank::check_target`), followed in the backend's order: the bound installation, the target's String 2, a fresh
 *  read, the rebase of the edit (stale), the CAN socket's gate (E3 before sending), the firmware's plausibility rules
 *  (RTN 06), a lost answer (unanswered / unclear), the read-back. Fault switches force one outcome per pack. */
import type { NameWrite, ParamWrite } from "../api";
import type { Parameters } from "../params";
import { isSigned, violations, type Wire } from "../paramWrite";
import { G0 } from "../access";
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

/** `bank::check_target`: String 2 of the target first; an unconfirmed board or a failed read refuses (`bank::refusal`) */
export function checkTarget(w: World, address: number): { unchecked: boolean; pack: SimPack } {
  const l = w.link!;
  const p = w.packsOn(l.key).get(address);
  if (!w.answers(p)) throw JSON.stringify({ kind: "bank", state: "failed", address, error: "no-answer" });
  if (l.bus === "can" && !p.build) return { unchecked: true, pack: p };
  if (!p.bms) return { unchecked: true, pack: p };
  const id = w.identities.get(address);
  if (id && !id.confirmed && id.serial === p.bms) throw JSON.stringify({ kind: "bank", state: "unconfirmed", address, why: id.why, serial: id.serial, installation: null });
  return { unchecked: false, pack: p };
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
  const { unchecked, pack } = checkTarget(w, a.address);
  const uart1 = l.bus === "can";
  // the CAN socket: the String 2 the column was read with
  if (uart1 && a.serial && pack.bms !== a.serial) throw JSON.stringify({ kind: "uart1", error: "serial-changed" });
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
  if (forced("locked") || (!uart1 && (fresh.function_switches[0] & G0.lockState) !== 0 && raws[65] !== pack.raws[65])) {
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
