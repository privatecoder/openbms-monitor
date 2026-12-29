/** The maintenance store in memory (`maint_store.rs` / `installations.rs` stand-in): installations, their settings,
 *  boards per place, parameter snapshots, patch proofs, the marker last seen, the expected slaves, pending records and
 *  the log index. Kept across `__sim.restartApp()`. */
import type { Board, Installation, InstallationSettings, LogEntry, Pending, SettingKey, StoredSnapshot } from "../api";
import type { Parameters } from "../params";

export interface StoredInstallation extends Installation {
  settings: InstallationSettings;
  /** boards per place, newest last */
  boards: Record<number, Board[]>;
  snapshots: { id: number; address: number; bms_serial: string | null; at: number; kind: StoredSnapshot["kind"]; parameters: Parameters }[];
  proofs: Record<number, { release: string; serial: string; at: number }>;
  marker_last_on: boolean;
  expected_slaves: number | null;
  /** a latent marker: last seen on, master now without 0x64 */
  latent: boolean;
  param_history: Record<number, { at: number; previous: Parameters }>;
}

export class Store {
  installations: StoredInstallation[] = [];
  pending: Pending[] = [];
  logs: LogEntry[] = [];
  /** the app's own diagnosis offsets etc. go into settings; this counts every write so a view-only check can compare */
  writes = 0;
  full = false;
  private ids = { board: 1, snapshot: 1, pending: 1, log: 1 };

  private touch() {
    if (this.full) throw JSON.stringify({ kind: "store", message: "disk full (simulated)" });
    this.writes += 1;
  }

  get(id: string): StoredInstallation {
    const i = this.installations.find((x) => x.id === id);
    if (!i) throw JSON.stringify({ kind: "refused", reason: "installation-unknown" });
    return i;
  }
  find(id: string | null | undefined): StoredInstallation | null { return this.installations.find((x) => x.id === id) ?? null; }

  /** what the API returns for an installation (no store internals) */
  view(i: StoredInstallation): Installation {
    return { id: i.id, name: i.name, endpoints: [...i.endpoints], control: i.control, master_serial: i.master_serial ?? null, archived: !!i.archived, legacy: null, last_connect: i.last_connect ?? null };
  }

  create(name: string, control: Installation["control"], endpoints: string[], id?: string): StoredInstallation {
    if (!name.trim()) throw "name-required";
    if (this.installations.some((i) => i.name === name.trim())) throw "name-taken";
    this.touch();
    const inst: StoredInstallation = {
      id: id ?? `sim-${this.installations.length + 1}`, name: name.trim(), endpoints, control, master_serial: null, archived: false,
      settings: { cell_types: {}, groups: null, pairs: null, diagnosis: null, notifications: null, devices: null, wiring: null, mqtt: null, packs: null },
      boards: {}, snapshots: [], proofs: {}, marker_last_on: false, expected_slaves: null, latent: false, param_history: {},
    };
    this.installations.push(inst);
    return inst;
  }

  save(v: Installation): StoredInstallation {
    const i = this.get(v.id);
    this.touch();
    Object.assign(i, { name: v.name, endpoints: [...v.endpoints], control: v.control });
    return i;
  }

  setSetting(id: string, key: SettingKey, value: unknown) {
    const i = this.get(id);
    this.touch();
    (i.settings as unknown as Record<string, unknown>)[key] = value;
  }

  /** the newest board at a place */
  current(i: StoredInstallation, address: number): Board | null { const b = i.boards[address]; return b?.length ? b[b.length - 1] : null; }

  addBoard(i: StoredInstallation, address: number, bms: string, battery: string | null): Board {
    this.touch();
    const now = Date.now();
    const b: Board = { id: this.ids.board++, bms_serial: bms, battery_serial: battery, first_seen: now, last_seen: now, aliases: [] };
    (i.boards[address] ??= []).push(b);
    return b;
  }

  /** the installation (other than `except`) that has a board with this String 2, and its place */
  owner(bms: string, except?: string): { inst: StoredInstallation; address: number } | null {
    for (const i of this.installations) {
      if (i.id === except) continue;
      for (const [a, list] of Object.entries(i.boards)) if (list.some((b) => b.bms_serial === bms)) return { inst: i, address: Number(a) };
    }
    return null;
  }

  snapshot(i: StoredInstallation, address: number, bms: string | null, kind: StoredSnapshot["kind"], parameters: Parameters, at = Date.now()) {
    this.touch();
    i.snapshots.push({ id: this.ids.snapshot++, address, bms_serial: bms, at, kind, parameters });
  }

  addPending(endpoint: string, pack: number, release: string, bms: string | null): Pending {
    this.touch();
    const p: Pending = { id: this.ids.pending++, endpoint, pack, release, since: Date.now(), bms_serial: bms };
    this.pending.push(p);
    return p;
  }
  clearPending(id: number) { this.pending = this.pending.filter((p) => p.id !== id); }

  addLog(installation: string | null, address: number | null, kind: string, release: string | null): LogEntry {
    const l: LogEntry = { id: this.ids.log++, address, at: Date.now(), kind, release, result: null, file: `sim-${kind}-${this.ids.log}.log` };
    if (installation) this.logs.push(l);
    return l;
  }

  /** a deep copy (`__sim.restartApp()` keeps the store, nothing else) */
  snapshotAll(): string { return JSON.stringify({ installations: this.installations, pending: this.pending, logs: this.logs, writes: this.writes, ids: this.ids }); }
  restore(text: string) {
    const v = JSON.parse(text);
    Object.assign(this, { installations: v.installations, pending: v.pending, logs: v.logs, writes: v.writes });
    this.ids = v.ids;
  }
}
