/** The sidebar's commands (`lib.rs`, `bank.rs`, `profile.rs`): ports, connect, search, polling, serial numbers and
 *  the bank decision, the firmware profile and the pack probes, the access matrix. */
import type { AccessView, Connected, Endpoint, IdentityView, LinkState, PackProbeView, SerialRead, SerialValue } from "../../api";
import { ROUTES, decide, factsOf, type Facts } from "../../access";
import { endpointKey } from "../../maint";
import { send } from "../events";
import type { SimPack } from "../pack";
import type { World } from "../world";
import { LINK_CHANGED, maintErr, type Handlers } from "./types";

const RANGE = Array.from({ length: 16 }, (_, i) => i);
/** the connect check's order (`check_link`): the addresses asked for first, then the rest of 0–15 */
const checkOrder = (addresses: number[] | null | undefined) => [...(addresses ?? []), ...RANGE.filter((x) => !(addresses ?? []).includes(x))];
/** what the connect check finds on a port as it really is: the master over the CAN socket, else the first address in
 *  order that answers 0x51 there (`device51`: no polling master, no 9600-only pack on RS485-1/2) */
function firstAnswer(w: World, key: string, addresses: number[] | null | undefined): number | null {
  if (w.port(key)?.bus === "can" && w.answers(w.packsOn(key).get(0))) return 0;
  return checkOrder(addresses).find((x) => w.device51(key, x) !== null) ?? null;
}

/** a step the UI began for connection `gen` (`same_link` in lib.rs) */
export function sameLink(w: World, gen: number | null | undefined) {
  if (gen != null && (!w.link || w.link.gen !== gen)) throw LINK_CHANGED;
}

const serialValue = (v: string | null, placeholder: boolean): SerialValue =>
  placeholder ? { kind: "placeholder", value: "EMU110110S-XXXX-20000101-00000" } : v ? { kind: "set", value: v, truncated: false } : { kind: "empty" };

/** the access facts of one pack as this connection knows them (`profile.rs` / `access.rs`) */
export function factsFor(w: World, p: SimPack | undefined, group0: number | null, group7: number | null): Facts {
  const b = p?.build ?? null;
  const base = b ? (b.base.split(/[. ]/).slice(0, 3).map(Number) as [number, number, number]) : p && p.firmware.startsWith("oem-16.06.") ? ([16, 6, Number(p.firmware.slice(10, 12)) || 13] as [number, number, number]) : null;
  return factsOf({
    patch: b ? { kind: "version", version: b.patch } : p && p.state === "app" ? { kind: "none" } : { kind: "unknown" },
    flags: b?.flags ?? null, caps: b?.read_caps ?? null, group0, group7, address: p?.address ?? 0, installation: !!w.link?.installation,
    marker: p && b ? { kind: p.marker === "foreign" ? "off" : p.marker } : null, base, slaves: p?.address === 0 ? p.slaves : null,
  });
}

/** what a serial read says about a board at an address (`bank::classify`) */
function classify(w: World, inst: string, address: number, serial: string): IdentityView {
  const i = w.store.get(inst);
  const here = (i.boards[address] ?? []).some((b) => b.bms_serial === serial);
  if (here) return { kind: "known", address, serial, why: null, installation: null, hint: false };
  const moved = Object.entries(i.boards).some(([a, list]) => Number(a) !== address && list.some((b) => b.bms_serial === serial));
  if (moved) return { kind: "unconfirmed", address, serial, why: "moved", installation: null, hint: false };
  const other = w.store.owner(serial, inst);
  if (other) return { kind: "unconfirmed", address, serial, why: "foreign", installation: { id: other.inst.id, name: other.inst.name, archived: !!other.inst.archived }, hint: false };
  return { kind: "unconfirmed", address, serial, why: "new", installation: null, hint: false };
}

/** A fresh String 2 can resolve a previous hold. Silence never reaches this step. */
export function noteIdentity(w: World, inst: string, address: number, serial: string | null): IdentityView {
  const id: IdentityView = serial ? classify(w, inst, address, serial)
    : { kind: "unchecked", address, serial: null, why: null, installation: null, hint: w.link?.bus === "can" };
  w.identities.set(address, { serial, why: id.why, confirmed: id.kind !== "unconfirmed", current: true });
  if (id.kind === "unconfirmed") send("bank-unconfirmed", id);
  return id;
}

/** the endpoint is linked to the installation once the bank is decided (RS485-1/2) */
function maybeLink(w: World) {
  const l = w.link;
  if (!l || !l.installation || l.bus !== "pack") return;
  const i = w.store.find(l.installation);
  if (!i || i.endpoints.includes(l.key)) return;
  const ids = [...w.identities.values()];
  if (ids.some((x) => x.why === "foreign" && !x.confirmed)) return;
  if (ids.length && ids.every((x) => x.why !== null && !x.confirmed)) return;
  i.endpoints = [...i.endpoints, l.key];
  w.store.writes += 1;
  send("bank-linked", i.name);
}

export const connection: Handlers = {
  list_ports: (w) => w.sc.ports.filter((p) => p.key.startsWith("serial:")).map((p) => p.key.slice(7)),

  connect: async (w, a) => {
    const ep = a.endpoint as Endpoint;
    const key = endpointKey(ep);
    if (w.flashing) throw maintErr({ kind: "busy", action: "flash" });
    if (w.holder) throw maintErr({ kind: "busy", action: w.holder });
    w.close();
    w.connectCancel = false;
    await w.clock.sleep(400);
    const port = w.port(key);
    if (!port) throw ep.kind === "tcp" ? w.pick(`Verbindung zu ${ep.addr} fehlgeschlagen: Zeitüberschreitung`, `connection to ${ep.addr} failed: timed out`) : w.pick(`Port ${ep.path} nicht gefunden`, `port ${ep.path} not found`);
    if (w.connectCancel) throw w.pick("Abgebrochen", "cancelled");
    const packs = w.packsOn(key);
    const order = checkOrder(a.addresses as number[] | null);
    let answered: number | null = null;
    let system = false;
    if (ep.bus === "can" && port.bus === "can" && w.answers(packs.get(0))) { answered = 0; system = true; }
    else if (ep.bus === port.bus) answered = order.find((x) => w.device51(key, x) !== null) ?? null;
    if (answered === null) throw maintErr({ kind: "no-answer", noise: ep.bus !== port.bus && packs.size > 0, intra: false, busy: false });
    const l = w.open(ep, a.installation ?? null);
    let linked = false;
    const inst = w.store.find(l.installation);
    if (inst) {
      inst.last_connect = Date.now();
      // the CAN socket shows no String 2: linked now, and only into an empty CAN socket
      if (ep.bus === "can" && !inst.control && !inst.endpoints.includes(key)) {
        inst.control = ep.kind === "tcp" ? { kind: "tcp", addr: ep.addr } : { kind: "serial", path: ep.path };
        linked = true;
      }
    }
    const r: Connected = { linked, answered, ...(system ? { system: true } : {}), gen: l.gen, profile: w.profile()!, source: "bus" };
    return r;
  },
  connect_cancel: (w) => { w.connectCancel = true; w.scanCancel = true; },
  disconnect: (w) => { w.close(); },
  link_state: (w): LinkState | null => (w.link ? { gen: w.link.gen, source: w.link.source, connection: w.link.connection, installation: w.link.installation } : null),
  link_timing: (w) => (w.link ? { gen: w.link.gen, busy: false, adaptive: w.link.endpoint.kind === "tcp", classes: [] } : null),

  probe_other_bus: async (w, a) => {
    await w.clock.sleep(500);
    const key = `serial:${String(a.path).trim()}`;
    const packs = w.packsOn(key);
    const p9600 = [...packs.values()].find((p) => w.only9600(p) && w.answers(p));
    const port = w.port(key);
    // the other bus with the connect check's own order and answers: a polling master is silent on RS485-1/2 there too
    const other = port && port.bus !== a.bus ? firstAnswer(w, key, a.addresses as number[] | null) : null;
    // a pack of an old firmware answering 0x47 at 9600 on RS485-1/2 names its address too
    return { answered: p9600 ? p9600.address : other, noise: false, intra: false, busy: false, pack_at_9600: !!p9600 };
  },

  scan: async (w, a) => {
    sameLink(w, a.gen);
    const l = w.link;
    if (!l) throw "not connected";
    const list: number[] = a.addresses ?? RANGE;
    const found: [number, ReturnType<SimPack["device"]>][] = [];
    w.scanCancel = false;
    for (const x of list) {
      if (a.connecting && w.connectCancel) throw w.pick("Abgebrochen", "cancelled");
      await w.clock.sleep(w.faults.has("scan:slow") ? 800 : 40);
      if (w.link !== l) throw LINK_CHANGED;
      const d = w.device51(l.key, x);
      if (d) found.push([x, d]);
    }
    return found;
  },
  start_polling: (w, a) => { sameLink(w, a.gen); w.startPolling(a.addresses, a.intervalMs); },
  stop_polling: (w) => { w.close(); },
  set_poll_pairs: () => {},
  system_once: (w) => {
    const l = w.link;
    if (!l || l.bus !== "can") throw "not on the CAN socket";
    if (!w.answers(w.packsOn(l.key).get(0))) throw w.pick("keine Antwort", "no answer");
  },

  serial_numbers: async (w, a): Promise<SerialRead> => {
    const l = w.link;
    if (!l) throw "not connected";
    const address = a.address as number;
    const p = w.packsOn(l.key).get(address);
    await w.clock.sleep(w.delay(p, 80));
    if (!w.answers(p) || (l.bus === "pack" && (w.only9600(p) || w.pollingMaster(l.key, p)))) throw w.pick("keine Antwort (Timeout)", "timeout");
    // the CAN socket: String 2 only over the binary service of a patched board
    const can = l.bus === "can";
    const uart1 = can ? !!p.build : undefined;
    const bms: SerialValue = can && !p.build ? { kind: "unavailable" } : serialValue(p.bms, p.placeholder.bms);
    const battery = serialValue(p.battery, p.placeholder.battery);
    const read: SerialRead = { battery, bms, ...(uart1 !== undefined ? { uart1 } : {}) };
    if (!l.installation) return { ...read, board: null, identity: null };
    const inst = w.store.get(l.installation);
    const id = noteIdentity(w, inst.id, address, bms.kind === "set" ? bms.value : null);
    if (bms.kind !== "set") return { ...read, board: { kind: "unclear" }, identity: id };
    const cur = w.store.current(inst, address);
    const board = cur?.bms_serial === bms.value ? { kind: "same" as const } : cur ? { kind: "other" as const, previous: cur.bms_serial } : { kind: "new" as const };
    if (id.kind === "known") {
      if (board.kind === "other") w.store.addBoard(inst, address, bms.value, p.battery);
      else if (cur) cur.last_seen = Date.now();
    }
    return { ...read, board: id.kind === "known" ? board : null, identity: id };
  },
  bank_confirm: (w, a) => {
    const l = w.link;
    if (!l || l.installation !== a.installation) throw LINK_CHANGED;
    const inst = w.store.get(a.installation);
    const done: number[] = [];
    for (const x of a.addresses as number[]) {
      const id = w.identities.get(x);
      const p = w.packsOn(l.key).get(x);
      if (!id?.serial || !id.current || id.confirmed || !p || p.bms !== id.serial) continue;
      w.store.addBoard(inst, x, id.serial, p.battery);
      w.identities.set(x, { ...id, confirmed: true, why: null });
      done.push(x);
    }
    maybeLink(w);
    return done;
  },
  bank_reads_done: (w, a) => {
    if (!w.link || w.link.gen !== a.gen) return;
    w.link.readsDone = true;
    maybeLink(w);
  },

  firmware_profile: (w) => w.profile(),
  firmware_profile_check: (w, a) => { sameLink(w, a.gen); const p = w.profile()!; send("firmware-profile", p); return p; },
  hard_stops: () => [],
  pack_probe: async (w, a): Promise<PackProbeView> => {
    sameLink(w, a.gen);
    const p = w.packsOn(w.link!.key).get(a.address);
    await w.clock.sleep(120);
    if (!p) return { gen: a.gen, address: a.address, state: "undecided", version: null, listed: null, build_id: null, hard_stop: null };
    const v = w.probeView(p, a.gen);
    send("pack-probe", v);
    return v;
  },
  // the CAN socket: each polled pack's own 64/03, as found at connect
  pack_probes: (w) => {
    const l = w.link;
    if (!l || l.bus !== "can") return [];
    const packs = w.packsOn(l.key);
    return w.polled.map((x) => packs.get(x)).filter((p): p is SimPack => !!p).map((p) => w.probeView(p, l.gen));
  },
  access_view: (w, a): AccessView => {
    const l = w.link;
    const channel = !l ? null : l.bus === "can" ? "uart1" : "uart0";
    const p = l ? w.packsOn(l.key).get(a.address) : undefined;
    const facts = factsFor(w, p, a.group0 ?? null, a.group7 ?? null);
    return { gen: l?.gen ?? 0, channel, decisions: ROUTES.map((route) => ({ route: { action: route.action, channel: route.channel, wire: route.wire, implemented: route.implemented }, ...decide(route, facts) })) };
  },
  patch_proof_confirm: (w, a) => {
    const inst = w.store.get(a.installation);
    const p = w.link ? w.packsOn(w.link.key).get(a.address) : undefined;
    const b = p?.build;
    if (!p || !b) throw w.pick("Keine Patch-Kennung lesbar", "no patch identity readable");
    inst.proofs[a.address] = { release: b.name, serial: a.serial, at: Date.now() };
    w.store.writes += 1;
    return { source: "user", release: b.name, caps: { status_split: true, uart1_params: true, uart1_identity: true, write_gate: true, start_gate: true, version: b.patch, flags: b.flags, read_caps: b.read_caps }, at: Date.now() };
  },
  patch_proof_revoke: (w, a) => { delete w.store.get(a.installation).proofs[a.address]; w.store.writes += 1; },
  set_wiring: () => {},
  notify_texts: () => {},
  notify_test: () => {},
  notify_status: (w) => ({ installation: w.link?.installation ?? null, can_unchecked: false, can_no_serial: false, none_confirmed: w.noneConfirmed() }),

  // the Home Assistant (MQTT) source: the add-on's feed of the scenario's bank
  load_mqtt_settings: (w, a) => {
    const c = w.sc.connection;
    return c.source === "mqtt" && (a.installation ?? null) === (w.sc.installation?.id ?? null) ? c.broker : null;
  },
  save_mqtt_settings: () => {},
  connect_mqtt: async (w, a) => {
    await w.clock.sleep(300);
    if (w.sc.connection.source !== "mqtt") throw w.pick("Broker nicht erreichbar", "broker not reachable");
    w.close();
    const l = w.open({ kind: "tcp", addr: `${a.settings.host}:${a.settings.port}`, bus: "can" }, a.installation ?? null, "mqtt");
    const feed = (state: "waiting" | "live") => send("feed", {
      state, boot: "sim-boot", boot_changed: false, skew_ms: 0, bus: "uart1", version_error: null, link_error: null,
      packs: [...w.bank.values()].map((p) => ({ address: p.address, device: p.device(), battery_serial: serialValue(p.battery, false), bms_serial: serialValue(p.bms, false), parameters: p.parameters(), parameters_at: Date.now(), read_caps: p.build?.read_caps ?? null })),
    });
    setTimeout(() => { if (w.link === l) { feed("waiting"); w.startPolling([...w.bank.keys()], 2000); setTimeout(() => { if (w.link === l) feed("live"); }, w.clock.scaled(1500)); } }, 0);
    return { linked: false, answered: 0, gen: l.gen, profile: { gen: l.gen, bus: "can", endpoint: "mqtt", master: w.masterView(undefined), gates: null, at: Date.now() }, source: "mqtt" } satisfies Connected;
  },
};
