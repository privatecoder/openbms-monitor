/** The firmware run's lifecycle, kept at app level: progress, the result, the flash series' rows and the post-flash
 *  check („Nachkontrolle“) live here, not in a view. The end event of a flash is taken once by the one listener below,
 *  also while another view is open, so the app-wide lock (`held`) is released exactly once and the result stays
 *  readable after navigating. Each result names the installation, port and kind of run it belongs to, and each event
 *  the run (`attempt`) it came from. */

import { useSyncExternalStore } from "react";
import type { FirmwareDone, FirmwareImage, FirmwareProgress, FlashComparison, Recheck } from "./api";
import { flashOutcome, type FlashOutcome } from "./firmware";
import type { FlashSeriesEnd, PackEnd, SeriesView } from "./flashSeries";

/** What one run flashes: target, image, the version known before, and where (installation null: „Platine flashen“).
 *  Set before the start is sent, so an end that arrives before the start's answer still finds its run; `bank`,
 *  `marker` and `attempt` follow from that answer. */
export interface RunTarget {
  address: number; image: FirmwareImage; checked: string | null; bank: string; marker?: string;
  bench: boolean; recovery?: boolean; installation: string | null; port: string;
  /** the backend's number of this run (null until the start answered) */
  attempt: number | null;
}
export type RunBegin = Omit<RunTarget, "bank" | "marker" | "attempt">;

/** One finished run's mark: the panel reacts only to a new one of its own installation and port. */
export interface RunMark { id: number; installation: string | null; port: string; bench: boolean; written: boolean }

/** What the identity check of the image says: its identity and version fit, they do not, or it was not checked. */
export type IdentityCheck = "match" | "mismatch" | "unchecked";

/** One address of the post-flash check. Its facts are kept apart: the transfer (`flash.outcome`), the image's identity
 *  (`identity`, from the flash and each re-read of that attempt), the stored data against the state its flash started
 *  from (`comparison`, the latest one actually read) and the proof's storage (`flash.evidenceError`). A failed or
 *  unquiet re-read changes none of them. */
export interface PostRow {
  address: number;
  /** this check's flash at the address (null: not flashed here, untouched) */
  flash: { attempt: number | null; image: FirmwareImage; outcome: FlashOutcome; evidenceError: string | null; at: number } | null;
  identity: IdentityCheck;
  mismatch: string | null;
  comparison: FlashComparison | null;
  /** the latest re-read: what the pack reports now, or why it could not be read */
  reread?: { bus: Recheck["bus"]; version: string | null; name: string | null; error?: string; at: number };
}
/** The post-flash check of one installation and port. `roster`: every address seen there since the check began (the
 *  search before its first flash and every one after it); an address that went silent stays listed. */
export interface PostCheck { id: number; installation: string; port: string; rows: PostRow[]; roster: number[] }
/** The panel's latest search: the addresses that answered there. */
export interface LastScan { installation: string; port: string; addresses: number[] }

export interface RunState {
  running: boolean; progress: FirmwareProgress | null; startedAt: number; closeRefused: boolean;
  done: FirmwareDone | null; flashed: RunTarget | null; last: RunMark | null;
  /** a series runs (from its confirmation to its end): the port stays held between its packs */
  inSeries: boolean;
  series: { view: SeriesView; end: FlashSeriesEnd | null; current: number | null; installation: string; port: string } | null;
  post: PostCheck | null;
  scan: LastScan | null;
}

const EMPTY: RunState = { running: false, progress: null, startedAt: 0, closeRefused: false, done: null, flashed: null, last: null, inSeries: false, series: null, post: null, scan: null };
let state: RunState = EMPTY;
const subs = new Set<() => void>();
const set = (patch: Partial<RunState>) => { state = { ...state, ...patch }; subs.forEach((f) => f()); };
export const getRun = () => state;
export const useRun = (): RunState => useSyncExternalStore((f) => { subs.add(f); return () => { subs.delete(f); }; }, getRun, getRun);
/** The app-wide lock: a flash or recovery runs, or a series holds the port between its packs. */
export const held = (s: RunState) => s.running || s.inSeries;

let marks = 0;
let checks = 0;
// the runs whose end was taken: a repeated event is never taken again
const ended = new Set<number>();
// a series pack's end goes to the series that waits for it
let waiter: ((d: FirmwareDone) => void) | null = null;

/** A start is sent: what it flashes is known from here, the last result and progress go, the lock is taken. */
export function beginRun(target: RunBegin) {
  set({ running: true, progress: null, done: null, closeRefused: false, startedAt: Date.now(), flashed: { ...target, bank: "none", attempt: null } });
}
/** The backend accepted the start: its check of the bank and marker, and the run's number. */
export function runStarted(r: { bank: string; marker?: string; attempt?: number | null }) {
  const f = state.flashed;
  if (f) set({ flashed: { ...f, bank: r.bank, marker: r.marker, attempt: r.attempt ?? null } });
}
/** The start was refused: nothing runs, nothing was flashed. */
export function runRefused() { set({ running: false, flashed: null }); }
/** „Erneut“: the shown result goes. */
export function clearResult() { set({ done: null, progress: null, flashed: null }); }

/** Whether an event of run `attempt` belongs to the run in progress: only while one runs, and never another numbered
 *  run's (before the start answered the run has no number yet: its own end may come first). */
const ours = (attempt: number | undefined) => state.running && (attempt == null || state.flashed?.attempt == null || state.flashed.attempt === attempt);

/** The end event (`firmware-done`): taken once, for the run it ends, whatever view is open. */
export function runDone(d: FirmwareDone) {
  if (d.attempt != null && ended.has(d.attempt)) return;
  if (!ours(d.attempt)) return;
  if (d.attempt != null) ended.add(d.attempt);
  const f = state.flashed;
  const last: RunMark = { id: ++marks, installation: f?.installation ?? null, port: f?.port ?? "", bench: f?.bench ?? true, written: d.written };
  let post = state.post;
  // a flash of the pack bus panel goes into that installation's post-flash check
  if (f && f.installation && !f.bench && !f.recovery) {
    const same = post && post.installation === f.installation && post.port === f.port;
    const seen = state.scan && state.scan.installation === f.installation && state.scan.port === f.port ? state.scan.addresses : [];
    const base: PostCheck = same ? post! : { id: ++checks, installation: f.installation, port: f.port, rows: [], roster: seen };
    const row: PostRow = {
      address: f.address,
      flash: { attempt: d.attempt ?? f.attempt, image: f.image, outcome: flashOutcome(d, f.image), evidenceError: d.ok ? d.evidence?.error ?? null : null, at: Date.now() },
      identity: d.identity ?? (d.mismatch ? "mismatch" : "unchecked"), mismatch: d.mismatch ?? null, comparison: d.comparison ?? null,
    };
    post = { ...base, rows: [...base.rows.filter((r) => r.address !== f.address), row].sort((a, b) => a.address - b.address), roster: union(base.roster, [f.address]) };
  }
  set({ done: d, running: false, last, post });
  const w = waiter; waiter = null; w?.(d);
}

/** Progress of the run in progress only. */
export function runProgress(p: FirmwareProgress) { if (ours(p.attempt)) set({ progress: p }); }

/** A series pack: resolves with its end event. */
export const waitDone = () => new Promise<FirmwareDone>((resolve) => { waiter = resolve; });
export const dropWait = () => { waiter = null; };
export const seriesBegin = () => set({ inSeries: true });
export const seriesStop = () => { waiter = null; set({ inSeries: false }); };
export const setSeries = (series: RunState["series"]) => set({ series });
export const seriesRow = (address: number, end: PackEnd) => {
  const s = state.series;
  if (s) set({ series: { ...s, view: { ...s.view, rows: s.view.rows.map((r) => (r.address === address ? { ...r, end } : r)) } } });
};
export const seriesCurrent = (current: number | null) => { const s = state.series; if (s) set({ series: { ...s, current } }); };
export const seriesEnded = (end: FlashSeriesEnd) => { const s = state.series; if (s) set({ series: { ...s, end, current: null } }); };

const union = (a: number[], b: number[]) => [...new Set([...a, ...b])].sort((x, y) => x - y);

/** The panel's latest search: the addresses that answered. A check of the same installation and port adds them to its
 *  roster (never removes one); a search elsewhere leaves the check as it is. */
export function postScanned(installation: string, port: string, addresses: number[]) {
  const p = state.post;
  const post = p && p.installation === installation && p.port === port ? { ...p, roster: union(p.roster, addresses) } : p;
  set({ scan: { installation, port, addresses }, post });
}

/** A re-read in the post-flash check `id` (a later or ended check ignores it): what the pack reports now and, for a
 *  quiet read of a flashed address, the identity and data compared again. Nothing else changes a row's facts. */
export function postReread(id: number, address: number, r: Pick<Recheck, "bus" | "error" | "comparison" | "identity" | "mismatch"> & { version: string | null; name: string | null } | { error: string; bus?: undefined }) {
  const p = state.post;
  if (!p || p.id !== id) return;
  const at = Date.now();
  const reread: NonNullable<PostRow["reread"]> = r.bus === undefined ? { bus: "error", version: null, name: null, error: r.error, at }
    : { bus: r.bus, version: r.version, name: r.name, ...(r.error ? { error: r.error } : {}), at };
  const old = p.rows.find((x) => x.address === address) ?? { address, flash: null, identity: "unchecked" as const, mismatch: null, comparison: null };
  const read = r.bus === "quiet" ? r : null;
  const row: PostRow = {
    ...old, reread,
    identity: read?.identity ?? old.identity,
    mismatch: read?.identity ? read.mismatch : old.mismatch,
    comparison: read?.comparison ?? old.comparison,
  };
  set({ post: { ...p, rows: [...p.rows.filter((x) => x.address !== address), row].sort((a, b) => a.address - b.address), roster: union(p.roster, [address]) } });
}
/** „Nachkontrolle beenden“: the check goes; reads still running for it are dropped. */
export const postEnd = () => set({ post: null });
/** Whether check `id` is still the one shown (a loop of reads stops once it is not). */
export const postAlive = (id: number) => state.post?.id === id;

/** For tests: back to the start. */
export function resetRun() { waiter = null; marks = 0; checks = 0; ended.clear(); set(EMPTY); }

/** The one subscription to the backend's firmware events, for the app's lifetime. */
export function listenRun(api: { onFirmwareProgress: (f: (p: FirmwareProgress) => void) => Promise<() => void>; onFirmwareDone: (f: (d: FirmwareDone) => void) => Promise<() => void>; onFirmwareBusy: (f: () => void) => Promise<() => void> }) {
  const subs = [api.onFirmwareProgress(runProgress), api.onFirmwareDone(runDone), api.onFirmwareBusy(() => set({ closeRefused: true }))];
  return () => { subs.forEach((s) => s.then((f) => f())); };
}

/** One address of the post-flash check as shown: verified (transfer, identity and data all checked and fitting, the
 *  proof stored), changed (another identity or data differ), failed (the transfer failed), pending (its bootloader
 *  record is open), unconfirmed (something still unchecked: `why`) or untouched (seen here, not flashed in this check). */
export type PostState = "verified" | "changed" | "failed" | "pending" | "unconfirmed" | "untouched";
export type PostWhy = "identity" | "data" | "evidence";

export function postState(row: PostRow | null, pending: boolean): { state: PostState; why: PostWhy[] } {
  if (!row?.flash) return { state: pending ? "pending" : "untouched", why: [] };
  // an open bootloader record first: the board is not operational until it is settled
  if (pending) return { state: "pending", why: [] };
  const o = row.flash.outcome;
  if (o.kind === "failed" || o.kind === "pending") return { state: "failed", why: [] };
  if (row.identity === "mismatch" || row.comparison?.verdict === "differs") return { state: "changed", why: [] };
  const why: PostWhy[] = [];
  if (row.identity !== "match") why.push("identity");
  if (row.comparison?.verdict !== "same") why.push("data");
  if (row.flash.evidenceError) why.push("evidence");
  return { state: why.length ? "unconfirmed" : "verified", why };
}

/** Every address of the check: the flashed ones and the rest of its roster, with their state. `pendingAt`: an open
 *  bootloader record at that address on the check's port. */
export function postRows(p: PostCheck, pendingAt: (address: number) => boolean = () => false): { address: number; state: PostState; why: PostWhy[]; row: PostRow | null }[] {
  const addresses = union(p.roster, p.rows.map((r) => r.address));
  return addresses.map((address) => {
    const row = p.rows.find((r) => r.address === address) ?? null;
    return { address, row, ...postState(row, pendingAt(address)) };
  });
}
