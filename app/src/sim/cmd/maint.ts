/** The pack bus panel and the installations (`maint.rs`, `maint_store.rs`, `installations.rs`): live status, pack
 *  search, halt and release, the bank check, pending records and markers, installations and their settings. */
import type { Alerts, BankView, Installation, LiveStatus, PackScan, PackProbeView } from "../../api";
import { packPortOf } from "../../maint";
import type { SimPack } from "../pack";
import { seriesOpenFor } from "../flash";
import { pollingAfterRelease, releaseTarget } from "../rules";
import type { World } from "../world";
import { maintErr, refused, type Handlers } from "./types";

let scanIds = 0;
/** the search a series may be confirmed for (`complete_series_scan`): its id, installation, port and String 2 per pack */
export const seriesScans = new Map<number, { installation: string; port: string; serials: Map<number, string> }>();

/** the bank check of a flash or a search (`check_bank`, `bank_check`): the master's String 2 against the stored one */
export function bankCheck(w: World, instId: string, packs: Map<number, SimPack>): BankView & { mismatch?: string } {
  const inst = w.store.get(instId);
  const m = packs.get(0);
  if (!w.answers(m)) return { state: "absent", serial: null };
  if (!m.bms) return { state: "unchecked", serial: null };
  if (!inst.master_serial) { inst.master_serial = m.bms; w.store.writes += 1; return { state: "stored", serial: m.bms }; }
  if (inst.master_serial === m.bms) return { state: "match", serial: null };
  return { state: "mismatch", serial: m.bms };
}

/** the master read over the installation's CAN socket (null: no CAN socket) */
function masterRead(w: World, instId: string | null) {
  const inst = w.store.find(instId);
  const ctl = inst ? w.controlKey(inst.control) : null;
  if (!ctl || !w.port(ctl)) return { master: null, error: ctl ? { kind: "connection" as const, message: w.pick("CAN-Buchse nicht erreichbar", "CAN socket not reachable") } : null };
  const m = w.packsOn(ctl).get(0);
  if (!w.answers(m)) return { master: null, error: { kind: "no-answer" as const } };
  return { master: w.masterView(m), error: null };
}

/** the master the CAN socket reaches for halt and release (refused without one) */
function controlMaster(w: World, instId: string): SimPack {
  const inst = w.store.get(instId);
  const ctl = w.controlKey(inst.control);
  if (!ctl) throw refused("no-control");
  const m = w.packsOn(ctl).get(0);
  if (!w.answers(m)) throw maintErr({ kind: "no-answer" });
  if (!m.build) throw maintErr({ kind: "unsupported" });
  return m;
}

const alerts = (w: World): Alerts => ({
  markers: w.store.installations.filter((i) => i.marker_last_on).map((i) => ({ installation: i.id, name: i.name, at: Date.now() - 600_000, ...(i.latent ? { latent: true } : {}) })),
  pending: w.store.pending.map((p) => ({ ...p })),
});

export const maint: Handlers = {
  maint_installations: (w): Installation[] => w.store.installations.map((i) => w.store.view(i)),
  maint_installations_of: (w, a): Installation[] => {
    const key = a.endpoint.kind === "tcp" ? `tcp:${String(a.endpoint.addr).trim().toLowerCase()}` : `serial:${String(a.endpoint.path).trim()}`;
    return w.store.installations.filter((i) => (!a.activeOnly || !i.archived) && (i.endpoints.includes(key) || w.controlKey(i.control) === key)).map((i) => w.store.view(i));
  },
  maint_save_installation: (w, a) => w.store.view(w.store.save(a.installation)),
  maint_create_installation: (w, a) => w.store.view(w.store.create(a.name, a.control, a.endpoints)),
  installation_settings: (w, a) => ({ ...w.store.get(a.installation).settings }),
  set_installation_setting: (w, a) => { w.store.setSetting(a.installation, a.key, a.value); },
  installation_packs_init: (w, a) => {
    const i = w.store.get(a.installation);
    if (i.settings.packs == null && a.value != null) w.store.setSetting(i.id, "packs", a.value);
    return i.settings.packs ?? null;
  },
  set_installation_cell_types: (w, a) => {
    const i = w.store.get(a.installation);
    for (const [k, v] of Object.entries(a.changes as Record<string, unknown>)) { if (v === null) delete i.settings.cell_types[k]; else i.settings.cell_types[k] = v; }
    w.store.writes += 1;
  },
  installations_migrate: () => [],
  logs_unassigned: () => [],
  installation_snapshots: (w, a) => w.store.get(a.installation).snapshots.map((s) => {
    const cur = w.store.current(w.store.get(a.installation), s.address);
    return { id: s.id, address: s.address, at: s.at, kind: s.kind, board: !s.bms_serial ? "unclear" : cur?.bms_serial === s.bms_serial ? "current" : "previous", bms_serial: s.bms_serial, parameters: s.parameters, patch: null };
  }).sort((x, y) => y.at - x.at),
  installation_overview: (w, a) => {
    const i = w.store.get(a.installation);
    const places = Object.keys(i.boards).map(Number).sort((x, y) => x - y).map((address) => ({ address, boards: i.boards[address], cell_type: null, snapshot: null, flash: null }));
    return { places, counts: { boards: places.reduce((s, p) => s + p.boards.length, 0), places: places.length, snapshots: i.snapshots.length, bms_records: 0, logs: w.store.logs.length, layout: false, diagnosis: i.settings.diagnosis != null },
      recorded: w.recording.rows, recorded_from: w.recording.first, recorded_to: w.recording.last, log_dir: "/sim/logs" };
  },

  maint_alerts: (w) => alerts(w),
  maint_clear_pending: (w, a) => { w.store.clearPending(a.id); w.store.writes += 1; },
  maint_discard_latent_marker: (w, a) => {
    const i = w.store.get(a.installation);
    if (!i.latent) throw refused("not-latent");
    i.latent = false; i.marker_last_on = false; w.store.writes += 1;
  },
  maint_adopt_master_serial: (w, a) => { const i = w.store.get(a.installation); i.master_serial = a.serial; w.store.writes += 1; return w.store.view(i); },
  maint_expected_slaves: (w, a) => w.store.get(a.installation).expected_slaves,

  maint_live: async (w, a): Promise<LiveStatus> => {
    if (w.flashing) throw maintErr({ kind: "busy" });
    if (w.holder) throw maintErr({ kind: "busy" });
    w.holder = "live";
    try {
      let s = w.busState(a.port);
      if (s.bus === "monitor" && a.take != null && w.link?.gen === a.take) { w.takePort(a.port); s = w.busState(a.port); }
      if (s.bus !== "monitor" && s.bus !== "no-port") await w.clock.sleep(600);
      const m = masterRead(w, a.installation ?? null);
      return { bus: s.bus, polled: s.polled, bus_error: null, master: m.master, master_error: m.error };
    } finally { w.holder = null; }
  },
  maint_scan_cancel: (w) => { w.scanCancel = true; },
  maint_scan_packs: async (w, a): Promise<PackScan> => {
    if (w.flashing || w.holder) throw maintErr({ kind: "busy" });
    w.scanCancel = false;
    if (w.busState(a.port).bus === "monitor") throw refused("monitor");
    const inst = a.installation ? w.store.get(a.installation) : null;
    w.holder = "scan";
    try {
      const packs = w.packsOn(a.port);
      const found: [number, NonNullable<ReturnType<SimPack["device"]>>][] = [];
      let cancelled = false;
      for (let x = 0; x < 16; x++) {
        if (w.scanCancel) { cancelled = true; break; }
        await w.clock.sleep(w.faults.has("scan:slow") ? 800 : 60);
        const d = w.device51(a.port, x);
        if (d) found.push([x, d]);
      }
      const addrs = found.map(([x]) => x);
      // a pending pack clears only when the board that answers is the one flashed
      const cleared = w.store.pending.filter((p) => p.endpoint === a.port && addrs.includes(p.pack) && (!p.bms_serial || p.bms_serial === packs.get(p.pack)?.bms)).map((p) => p.pack);
      if (cleared.length) { w.store.pending = w.store.pending.filter((p) => !(p.endpoint === a.port && cleared.includes(p.pack))); w.store.writes += 1; }
      const bank: BankView = !inst ? { state: "none", serial: null } : addrs.includes(0) ? bankCheck(w, inst.id, packs) : { state: "absent", serial: null };
      if (!inst || cancelled) return { packs: found, bank, cleared, cancelled, identities: [], no_serial: [], series_scan: null, serials: [] };
      const serial = (x: number) => packs.get(x)?.bms ?? null;
      const counts = new Map<string, number>();
      addrs.forEach((x) => { const s = serial(x); if (s) counts.set(s, (counts.get(s) ?? 0) + 1); });
      const serials = addrs.map((x) => ({ address: x, state: (!w.answers(packs.get(x)) ? "unread" : !serial(x) ? "blank" : counts.get(serial(x)!)! > 1 ? "duplicate" : "verified") as "verified" | "blank" | "duplicate" | "unread" }));
      const readAll = serials.every((s) => s.state !== "unread");
      const no_serial = readAll ? serials.filter((s) => s.state !== "verified").map((s) => s.address) : [];
      const identities: PackProbeView[] = found.map(([x]) => packs.get(x)!).filter((p) => p.build).map((p) => w.probeView(p, w.link?.gen ?? 0));
      let series_scan: number | null = null;
      if (readAll) {
        series_scan = ++scanIds;
        seriesScans.set(series_scan, { installation: inst.id, port: a.port, serials: new Map(serials.filter((s) => s.state === "verified").map((s) => [s.address, serial(s.address)!])) });
      }
      return { packs: found, bank, cleared, cancelled, identities, no_serial, series_scan, serials };
    } finally { w.holder = null; }
  },

  maint_halt: async (w, a) => {
    if (w.flashing) throw maintErr({ kind: "busy" });
    const m = controlMaster(w, a.installation);
    await w.clock.sleep(800);
    const inst = w.store.get(a.installation);
    if (m.marker === "off") { inst.expected_slaves = m.slaves; }
    m.marker = "on"; m.slaves = 0;
    inst.marker_last_on = true; w.store.writes += 1;
    return w.masterView(m);
  },
  maint_release: async (w, a) => {
    // a confirmed series needs the quiet bus until its end
    if (seriesOpenFor(a.installation)) throw refused("release-series-open");
    if (w.flashing) throw maintErr({ kind: "busy" });
    const m = controlMaster(w, a.installation);
    const inst = w.store.get(a.installation);
    if (!w.masterView(m).may_release) throw refused("release-not-offered");
    // `release_target`: the count the stop waits for (the kept one wins over the user's)
    const n = releaseTarget(inst.expected_slaves, a.expectedSlaves ?? null, !!a.dipOff);
    if (n == null) throw refused("expected-slaves-needed");
    await w.clock.sleep(800);
    // the stop clears the marker; the master then polls what its DIP switches give, whatever was expected
    m.marker = "off"; m.slaves = m.dip_slaves;
    inst.marker_last_on = false; w.store.writes += 1;
    // `dialog::reached` never sees the expected count: the dialog times out with the last state, the kept count stays
    if (m.slaves !== n) throw maintErr({ kind: "timeout", marker: "off", slaves: m.slaves });
    inst.expected_slaves = null;
    return { ...w.masterView(m), polling: pollingAfterRelease(n) };
  },
};

/** the RS485-1/2 port key of an installation (as the UI forms it) */
export const packPort = (w: World, id: string) => packPortOf(w.store.get(id)) ?? "";
