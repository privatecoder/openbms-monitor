/** The firmware run's lifecycle, kept at app level: progress, the result, the flash series' rows and the post-flash
 *  check („Nachkontrolle“) live here, not in a view. The end event of a flash is taken once by the one listener below,
 *  also while another view is open, so the app-wide lock (`held`) is released exactly once and the result stays
 *  readable after navigating. Each result names the installation, port and kind of run it belongs to. */

import { useSyncExternalStore } from "react";
import type { FirmwareDone, FirmwareImage, FirmwareProgress, FlashComparison } from "./api";
import { flashOutcome, type FlashOutcome } from "./firmware";
import type { FlashSeriesEnd, PackEnd, SeriesView } from "./flashSeries";

/** What one run flashed: target, image, the version known before, and where (installation null: „Platine flashen“). */
export interface RunTarget {
  address: number; image: FirmwareImage; checked: string | null; bank: string; marker?: string;
  bench: boolean; recovery?: boolean; installation: string | null; port: string;
}

/** One finished run's mark: the panel reacts only to a new one of its own installation and port. */
export interface RunMark { id: number; installation: string | null; port: string; bench: boolean; written: boolean }

/** The post-flash check of one installation and port: every address the panel found, the result of its flash with the
 *  pinned state before it (`comparison.before`), and the latest re-read. */
export interface PostRow {
  address: number; outcome: FlashOutcome | null; comparison: FlashComparison | null; at: number;
  /** the latest re-read: what the pack reports now, or why it could not be read */
  reread?: { quiet: boolean; version: string | null; name: string | null; error?: string; at: number };
}
export interface PostCheck { installation: string; port: string; rows: PostRow[] }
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

let state: RunState = { running: false, progress: null, startedAt: 0, closeRefused: false, done: null, flashed: null, last: null, inSeries: false, series: null, post: null, scan: null };
const subs = new Set<() => void>();
const set = (patch: Partial<RunState>) => { state = { ...state, ...patch }; subs.forEach((f) => f()); };
export const getRun = () => state;
export const useRun = (): RunState => useSyncExternalStore((f) => { subs.add(f); return () => { subs.delete(f); }; }, getRun, getRun);
/** The app-wide lock: a flash or recovery runs, or a series holds the port between its packs. */
export const held = (s: RunState) => s.running || s.inSeries;

let marks = 0;
// a series pack's end goes to the series that waits for it
let waiter: ((d: FirmwareDone) => void) | null = null;

/** A start is sent: progress and the last result are cleared, the lock is taken. */
export function beginRun() { set({ running: true, progress: null, done: null, closeRefused: false, startedAt: Date.now() }); }
/** The backend accepted the start: what it flashes. */
export function runStarted(target: RunTarget) { set({ flashed: target }); }
/** The start was refused: nothing runs. */
export function runRefused() { set({ running: false }); }
/** „Erneut“: the shown result goes. */
export function clearResult() { set({ done: null, progress: null, flashed: null }); }

/** The end event (`firmware-done`): taken once, whatever view is open. */
export function runDone(d: FirmwareDone) {
  const f = state.flashed;
  const last: RunMark = { id: ++marks, installation: f?.installation ?? null, port: f?.port ?? "", bench: f?.bench ?? true, written: d.written };
  let post = state.post;
  // a flash of the pack bus panel goes into that installation's post-flash check
  if (f && f.installation && !f.bench && !f.recovery) {
    const base: PostCheck = post && post.installation === f.installation && post.port === f.port ? post : { installation: f.installation, port: f.port, rows: [] };
    const row: PostRow = { address: f.address, outcome: flashOutcome(d, f.image), comparison: d.comparison ?? null, at: Date.now() };
    post = { ...base, rows: [...base.rows.filter((r) => r.address !== f.address), row].sort((a, b) => a.address - b.address) };
  }
  set({ done: d, running: false, last, post });
  const w = waiter; waiter = null; w?.(d);
}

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

/** The panel's latest search: the addresses that answered (the untouched ones of the post-flash check). */
export const postScanned = (installation: string, port: string, addresses: number[]) => set({ scan: { installation, port, addresses } });
/** A re-read in the post-flash check: what the pack reports now and its comparison against the pinned state before the
 *  flash (a flashed address only; an untouched one gets its read, nothing to compare). */
export function postReread(installation: string, port: string, address: number, r: { quiet: boolean; version: string | null; name: string | null; comparison: FlashComparison | null } | { error: string }) {
  const p = state.post;
  if (!p || p.installation !== installation || p.port !== port) return;
  const at = Date.now();
  const reread = "error" in r ? { quiet: true, version: null, name: null, error: r.error, at } : { quiet: r.quiet, version: r.version, name: r.name, at };
  const old = p.rows.find((x) => x.address === address);
  const comparison = "error" in r || !r.comparison ? old?.comparison ?? null : r.comparison;
  const row: PostRow = old ? { ...old, comparison, reread } : { address, outcome: null, comparison: null, at, reread };
  set({ post: { ...p, rows: [...p.rows.filter((x) => x.address !== address), row].sort((a, b) => a.address - b.address) } });
}
export const postEnd = () => set({ post: null });

/** For tests: back to the start. */
export function resetRun() { waiter = null; marks = 0; set({ running: false, progress: null, startedAt: 0, closeRefused: false, done: null, flashed: null, last: null, inSeries: false, series: null, post: null, scan: null }); }

/** The one subscription to the backend's firmware events, for the app's lifetime. */
export function listenRun(api: { onFirmwareProgress: (f: (p: FirmwareProgress) => void) => Promise<() => void>; onFirmwareDone: (f: (d: FirmwareDone) => void) => Promise<() => void>; onFirmwareBusy: (f: () => void) => Promise<() => void> }) {
  const subs = [api.onFirmwareProgress((p) => set({ progress: p })), api.onFirmwareDone(runDone), api.onFirmwareBusy(() => set({ closeRefused: true }))];
  return () => { subs.forEach((s) => s.then((f) => f())); };
}

/** One address of the post-flash check as shown: verified, changed (differs), failed (failed, pending, not confirmed)
 *  or untouched (answered, not flashed in this check). */
export type PostState = "verified" | "changed" | "failed" | "unconfirmed" | "untouched";
export function postRows(p: PostCheck, scan: LastScan | null): { address: number; state: PostState; row: PostRow | null }[] {
  const out = p.rows.map((row) => {
    const o = row.outcome;
    if (!o) return { address: row.address, state: "untouched" as const, row };
    // only a re-read in this check settles it: the flash's own comparison is already in its outcome
    const reread = row.reread && row.reread.quiet && !row.reread.error ? row.comparison?.verdict : undefined;
    const s: PostState = o.kind === "verified" ? (reread === "differs" ? "changed" : "verified")
      : o.kind === "differs" ? "changed" : o.kind === "unverified" ? (reread === "same" ? "verified" : reread === "differs" ? "changed" : "unconfirmed") : "failed";
    return { address: row.address, state: s, row };
  });
  const scanned = scan && scan.installation === p.installation && scan.port === p.port ? scan.addresses : [];
  const untouched = scanned.filter((a) => !p.rows.some((r) => r.address === a)).map((address) => ({ address, state: "untouched" as const, row: null }));
  return [...out, ...untouched].sort((a, b) => a.address - b.address);
}
