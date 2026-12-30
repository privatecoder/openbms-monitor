/** The simulated state behind the mocked IPC: the bank and bench boards, the ports, the monitor link and its poll
 *  loop, the port holder of a maintenance action, the load model, the faults and the store. Command handlers
 *  (`cmd/*.ts`) read and change it; every answer a pack gives goes through `answers()`. */
import type { Endpoint, MarkerView, MasterView, PackProbeView, ProfileView, Source } from "../api";
import { endpointKey } from "../maint";
import { SimClock } from "./clock";
import { send } from "./events";
import { Faults, parseFaults } from "./faults";
import { identity, version51 } from "./fixtures";
import { SimPack } from "./pack";
import { Store } from "./store";
import { busVoltage, currents, statusOf, systemOf, telemetryOf, type LoadMode } from "./telemetry";
import type { Scenario } from "./types";

export interface Link {
  gen: number; endpoint: Endpoint; key: string; bus: "pack" | "can"; installation: string | null; source: Source;
  /** the connection itself (`LinkState.connection`) */
  connection: number;
  /** serial reads finished (`bank_reads_done`) */
  readsDone: boolean;
}

export const pad = (a: number) => String(a).padStart(2, "0");

export class World {
  sc: Scenario;
  clock: SimClock;
  faults: Faults;
  store = new Store();
  bank = new Map<number, SimPack>();
  bench = new Map<number, SimPack>();
  link: Link | null = null;
  private gens = 0;
  private stopPoll: (() => void) | null = null;
  polled: number[] = [];
  pollStarted = 0;
  /** a maintenance action holds the pack port ("live", "scan", "flash", "halt", "release", …) */
  holder: string | null = null;
  load: { mode: LoadMode; amps: number } = { mode: "rest", amps: 0 };
  /** every command the page sent, newest last */
  calls: { cmd: string; args: unknown; at: number }[] = [];
  /** the next answer of the file dialog (`__sim.nextPick`); undefined: show the picker */
  nextPick: string | null | undefined = undefined;
  /** a flash or recovery runs (`state.flashing`) */
  flashing = false;
  scanCancel = false;
  connectCancel = false;
  tick = 0;
  /** what the serial reads of this connection found per address (`bank.rs`'s pending confirmations) */
  identities = new Map<number, { serial: string | null; why: "new" | "moved" | "foreign" | null; confirmed: boolean; current: boolean }>();
  /** A different or blank String 2 invalidates the decision for confirmation and notifications.
   *  The recorder keeps its hold until a fresh classification, even if the old serial returns. */
  observeBoard(address: number, serial: string | null) {
    const id = this.identities.get(address);
    if (id && id.serial !== serial) id.current = false;
  }
  noneConfirmed(): boolean {
    if (!this.link?.installation || this.link.bus !== "pack") return false;
    return this.recordHeld() === "foreign" || ![...this.identities.values()].some((id) => id.current && id.confirmed && id.serial !== null);
  }
  /** the history recorder (`history_status`) */
  recording = { enabled: false, rows: 0, first: null as number | null, last: null as number | null, gen: 0, saved: [] as number[] };

  /** `BankState::verdict` (bank.rs): a foreign board holds; a known one records; only unconfirmed ones hold until
   *  „Übernehmen“; without a decided read the reads' end decides. The CAN socket records from the start. */
  recordHeld(): "pending" | "confirm" | "foreign" | null {
    const l = this.link;
    if (!l || !l.installation || l.bus === "can" || l.source !== "bus") return null;
    const ids = [...this.identities.values()];
    if (ids.some((x) => x.why === "foreign" && !x.confirmed)) return "foreign";
    if (ids.some((x) => x.confirmed)) return null;
    if (ids.length) return "confirm";
    return l.readsDone ? null : "pending";
  }

  constructor(sc: Scenario, o: { speed?: number; faults?: string | null } = {}) {
    this.sc = sc;
    this.clock = new SimClock(o.speed ?? 1);
    this.faults = new Faults([...parseFaults((sc.faults ?? []).join(",")), ...parseFaults(o.faults)]);
    for (const p of sc.packs) this.bank.set(p.address, new SimPack(p));
    for (const p of sc.bench ?? []) this.bench.set(p.address, new SimPack(p));
    if (sc.installation) this.seedStore();
    for (const p of sc.pending ?? []) this.store.addPending(p.endpoint, p.pack, p.release, p.bms_serial);
    this.store.writes = 0;
  }

  get lang(): string { try { return localStorage.getItem("lang") ?? "de"; } catch { return "de"; } }
  pick<T>(de: T, en: T): T { return this.lang.startsWith("de") ? de : en; }

  private seedStore() {
    const si = this.sc.installation!;
    const i = this.store.create(si.name, si.control, si.endpoints, si.id);
    i.master_serial = si.master_serial ?? null;
    for (const [k, v] of [["wiring", si.wiring], ["packs", si.packs], ["pairs", si.pairs]] as const) if (v !== undefined) (i.settings as unknown as Record<string, unknown>)[k] = v;
    for (const [a, serial] of Object.entries(si.boards ?? {})) this.store.addBoard(i, Number(a), serial, null);
    i.marker_last_on = !!si.marker_last_on;
    i.expected_slaves = si.expected_slaves ?? null;
    i.latent = !!si.marker_last_on && (this.bank.get(0)?.build === null);
    const port = si.endpoints.find((k) => k !== this.controlKey(si.control)) ?? "";
    for (const p of si.pending ?? []) this.store.addPending(port, p.pack, p.release, p.bms_serial);
    for (const [a, kind] of Object.entries(si.snapshots ?? {})) {
      const pack = this.bank.get(Number(a));
      if (!pack) continue;
      const params = pack.parameters();
      if (kind === "older") params.parameters[8] = { ...params.parameters[8], raw: params.parameters[8].raw + 5, value: params.parameters[8].value + 0.005 };
      this.store.snapshot(i, Number(a), pack.bms, "read", params, Date.now() - 86_400_000);
    }
    for (const o of si.others ?? []) {
      const other = this.store.create(o.name, null, [], o.id);
      for (const [a, serial] of Object.entries(o.boards)) this.store.addBoard(other, Number(a), serial, null);
    }
    this.store.writes = 0;
  }

  controlKey(c: { kind: "serial"; path: string } | { kind: "tcp"; addr: string } | null): string | null {
    return c ? (c.kind === "tcp" ? `tcp:${c.addr.trim().toLowerCase()}` : `serial:${c.path.trim()}`) : null;
  }

  log(cmd: string, args: unknown) {
    this.calls.push({ cmd, args, at: Date.now() });
    if (this.calls.length > 1000) this.calls.splice(0, this.calls.length - 1000);
  }

  // ---- ports and buses ----

  port(key: string) { return this.sc.ports.find((p) => p.key === key.trim().toLowerCase() || p.key === key.trim()) ?? null; }
  /** the boards an endpoint reaches (none for a port that is not there) */
  packsOn(key: string): Map<number, SimPack> {
    const p = this.port(key);
    return !p ? new Map() : p.reaches === "bank" ? this.bank : p.reaches === "bench" ? this.bench : new Map();
  }
  /** whether pack `p` answers a request now (counts `flaky` requests) */
  answers(p: SimPack | undefined): p is SimPack {
    if (!p || p.state !== "app" || p.answers === "silent" || this.faults.has("pack:silent", p.address)) return false;
    if (p.answers === "flaky" || this.faults.has("pack:flaky", p.address)) { p.asked += 1; if (p.asked % 3 === 0) return false; }
    return true;
  }
  /** the answer delay of a pack (ms, simulated) */
  delay(p: SimPack | undefined, base = 60): number {
    return p && (p.answers === "slow" || this.faults.has("pack:slow", p.address)) ? 1400 : base;
  }
  /** a master polling its slaves never answers on RS485-1/2 (`topic.buses`, the catalog's „reliable only without a
   *  polling master“): the search, the poll rounds and every request to it there go unanswered; only its slaves answer */
  pollingMaster(key: string, p: SimPack): boolean {
    return this.port(key)?.bus === "pack" && p.address === 0 && this.masterPolls(this.packsOn(key)).length > 0;
  }
  /** the board's binary service on the CAN socket (`uart1_id`): an image with an identity (EXT, MAINT 1.6, an unlisted
   *  patch); an original image never answers it */
  binaryService(p: SimPack): boolean { return p.state === "app" && identity(p.firmware).info !== null; }
  /** a pack that answers only at 9600 on RS485-1/2 */
  only9600(p: SimPack) { return p.firmware === "oem-9600"; }

  /** the master's slaves it polls now (0 while halted or not running) */
  masterPolls(packs: Map<number, SimPack>): number[] {
    const m = packs.get(0);
    if (!m || m.state !== "app" || m.marker === "on" || m.slaves === 0) return [];
    return [...packs.keys()].filter((a) => a > 0 && a <= m.slaves).sort((x, y) => x - y);
  }

  /** what a listen on the pack bus `key` hears now */
  busState(key: string): { bus: "quiet" | "polling" | "traffic" | "monitor" | "no-port"; polled: number[] } {
    if (!this.port(key)) return { bus: "no-port", polled: [] };
    if (this.link && this.link.key === key.trim().toLowerCase()) return { bus: "monitor", polled: [] };
    const packs = this.packsOn(key);
    const polled = this.masterPolls(packs);
    if (polled.length || this.sc.polling) return { bus: "polling", polled };
    if (this.faults.has("bus:traffic")) return { bus: "traffic", polled: [] };
    return { bus: "quiet", polled: [] };
  }

  // ---- identity views (looked up in the Rust fixtures) ----

  masterView(p: SimPack | undefined): MasterView {
    if (!p || !this.answers(p)) return UNKNOWN_MASTER;
    const id = identity(p.firmware);
    const base = p.marker === "on" ? id.master_marker_on : id.master;
    return base.kind === "patched" ? { ...base, slaves: p.slaves } : { ...base };
  }
  probeView(p: SimPack, gen: number): PackProbeView {
    if (!this.answers(p as SimPack | undefined)) return { ...identity("bootloader").probe, gen, address: p.address };
    return { ...identity(p.firmware).probe, gen, address: p.address };
  }
  markerView(p: SimPack, bus: "can" | "pack", gen: number): MarkerView {
    const id = identity(p.firmware);
    const on = p.marker === "on";
    const v = bus === "can" ? (on ? id.marker_can_on : id.marker_can) : (on ? id.marker_pack_on : id.marker_pack);
    const installed = !!this.link?.installation;
    return { ...v, gen, address: p.address, ...(v.kind === "patched" && bus === "can" ? { slaves: p.slaves } : {}), may_set: installed && v.may_set, may_clear: installed && v.may_clear };
  }
  profile(): ProfileView | null {
    const l = this.link;
    if (!l || l.source !== "bus") return null;
    const master = l.bus === "can" ? this.masterView(this.packsOn(l.key).get(0)) : UNKNOWN_MASTER;
    const m = this.packsOn(l.key).get(0);
    const gates = l.bus === "can" && m && master.kind === "patched" ? (identity(m.firmware).gates[String(m.group0 & 0x0d)] ?? null) : null;
    return { gen: l.gen, bus: l.bus, endpoint: l.key, master, gates, at: Date.now() };
  }

  // ---- the monitor link ----

  open(endpoint: Endpoint, installation: string | null, source: Source = "bus"): Link {
    this.close();
    const key = endpointKey(endpoint);
    this.gens += 1;
    this.link = { gen: this.gens, endpoint, key, bus: endpoint.bus, installation, source, connection: this.gens, readsDone: false };
    // a new connection starts a new recorder session: no first row yet
    this.recording = { ...this.recording, first: null, last: null, gen: this.gens, saved: [] };
    this.identities.clear();
    return this.link;
  }
  close() {
    this.stopPoll?.(); this.stopPoll = null; this.polled = [];
    this.link = null;
  }
  /** a maintenance step or a flash takes the pack port the monitor holds: polling stops, the UI is told */
  takePort(key: string): boolean {
    if (!this.link || this.link.key !== key.trim().toLowerCase()) return false;
    this.close();
    send("monitor-stopped", null);
    return true;
  }

  startPolling(addresses: number[], intervalMs: number) {
    this.stopPoll?.();
    const l = this.link;
    if (!l) throw "not connected";
    this.polled = [...addresses];
    this.pollStarted = Date.now();
    const round = () => {
      if (this.link !== l) return;
      this.tick += 1;
      const lost = this.faults.get("link:lost");
      if (lost && Date.now() - this.pollStarted >= (lost.n ?? 0) * 1000) {
        this.faults.take("link:lost");
        this.close();
        send("link-lost", this.pick("Verbindung vom Gateway geschlossen (simuliert)", "connection closed by the gateway (simulated)"));
        return;
      }
      this.emitRound(l);
    };
    round();
    this.stopPoll = this.clock.every(Math.max(500, intervalMs), round);
  }

  /** one poll round: system values (CAN socket) and each polled pack */
  private emitRound(l: Link) {
    const packs = this.packsOn(l.key);
    const live = [...packs.values()];
    const models = live.map((p) => p.model);
    const total = this.load.mode === "rest" ? 0 : (this.load.mode === "charge" ? 1 : -1) * Math.abs(this.load.amps);
    const amps = currents(models, total);
    const bankAmps = [...amps.values()].reduce((s, x) => s + x, 0);
    const bus = busVoltage(models, bankAmps);
    const m = packs.get(0);
    if (l.bus === "can" && this.answers(m)) send("system", { values: this.masterReport(packs, amps, bus), error: null });
    for (const a of this.polled) {
      const p = packs.get(a);
      if (l.bus === "pack" && p && (this.only9600(p) || this.pollingMaster(l.key, p))) { send("pack", { address: a, telemetry: null, status: null, error: "timeout", read_at: null }); continue; }
      if (!this.answers(p)) { send("pack", { address: a, telemetry: null, status: null, error: this.pick("keine Antwort (Timeout)", "timeout"), read_at: null }); continue; }
      send("answer", null);
      const i = amps.get(a) ?? 0;
      send("pack", { address: a, telemetry: telemetryOf(p.model, i, bus, this.tick), status: statusOf(a, i, p.model.cells), error: null, read_at: Date.now() });
      if (this.recording.enabled && l.installation && !this.recordHeld()) {
        const r = this.recording;
        r.rows += 1; r.first ??= Date.now(); r.last = Date.now();
        if (!r.saved.includes(a)) r.saved = [...r.saved, a].sort((x, y) => x - y);
      }
    }
  }

  /** the master's system values: itself and the slaves it polls now (halted or with DIP 5–8 OFF: only itself), with
   *  their currents and capacities; the bus voltage stays the physical bank's */
  masterReport(packs: Map<number, SimPack>, amps: Map<number, number>, bus: number) {
    const members = [0, ...this.masterPolls(packs)].map((a) => packs.get(a)).filter((p): p is SimPack => !!p);
    return systemOf(members.map((p) => p.model), members.reduce((s, p) => s + (amps.get(p.address) ?? 0), 0), bus);
  }

  /** what a meter shows now at the bus or at a pair's switch (V) */
  meter(): number {
    const packs = [...this.bank.values()];
    const total = this.load.mode === "rest" ? 0 : (this.load.mode === "charge" ? 1 : -1) * Math.abs(this.load.amps);
    const amps = currents(packs.map((p) => p.model), total);
    return Math.round(busVoltage(packs.map((p) => p.model), [...amps.values()].reduce((s, x) => s + x, 0)) * 1000) / 1000;
  }

  /** the 0x51 a pack answers on bus `key` (null: silent) */
  device51(key: string, a: number) {
    const p = this.packsOn(key).get(a);
    if (!this.answers(p)) return null;
    if (this.port(key)?.bus === "pack" && (this.only9600(p) || this.pollingMaster(key, p))) return null;
    return p.device();
  }

  hasApp(p: SimPack | undefined) { return !!p && p.state === "app" && version51(p.firmware) !== null; }

  state() {
    const packs = (m: Map<number, SimPack>) => [...m.values()].map((p) => ({ address: p.address, firmware: p.firmware, state: p.state, bms: p.bms, marker: p.marker, slaves: p.slaves, group0: p.group0, raws: [...p.raws], switches: [...p.switches], fd: p.fd, ccl: p.ccl }));
    return {
      scenario: this.sc.id, packs: packs(this.bank), bench: packs(this.bench),
      link: this.link && { gen: this.link.gen, key: this.link.key, bus: this.link.bus, installation: this.link.installation, polled: this.polled },
      holder: this.holder, flashing: this.flashing, load: this.load, faults: this.faults.text(),
      store: {
        writes: this.store.writes, pending: this.store.pending.map((p) => ({ ...p })),
        installations: this.store.installations.map((i) => ({ id: i.id, name: i.name, master_serial: i.master_serial, marker_last_on: i.marker_last_on, expected_slaves: i.expected_slaves, latent: i.latent,
          boards: Object.fromEntries(Object.entries(i.boards).map(([a, b]) => [a, b.map((x) => x.bms_serial)])), snapshots: i.snapshots.length, proofs: i.proofs, settings: i.settings })),
        logs: this.store.logs.length,
      },
      calls: this.calls.map((c) => c.cmd),
    };
  }
}

export const UNKNOWN_MASTER: MasterView = { kind: "unknown", version: null, patch: null, base: null, build_id: null, listed: null, caps: null, hard_stop: null, marker: null, marker_word: null, slaves: null, may_halt: false, may_release: false };
