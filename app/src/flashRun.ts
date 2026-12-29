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
  /** this begin's own number: the start's answer and the series' wait are taken only for it */
  token: number;
}
export type RunBegin = Omit<RunTarget, "bank" | "marker" | "attempt" | "token">;

/** One finished run's mark: the panel reacts only to a new one of its own installation and port. */
export interface RunMark { id: number; installation: string | null; port: string; bench: boolean; written: boolean }

/** What the identity check of the image says: its identity and version fit, they do not, or it was not checked. */
export type IdentityCheck = "match" | "mismatch" | "unchecked";
export type ProofState = "none" | "stored" | "failed" | "absent";

/** One address of the post-flash check. Its facts are kept apart: the transfer (`flash.outcome`), the image's identity
 *  (`identity`, from the flash and each re-read of that attempt), the stored data against the state its flash started
 *  from (`comparison`) and the proof's storage (`flash.proof`, `flash.evidenceError`: only the flash stores one). Each
 *  fact keeps its last conclusive value: a failed, unquiet or partial re-read changes none of them. */
export interface PostRow {
  address: number;
  /** this check's flash at the address (null: not flashed here, untouched). `proof`: what became of the version proof
   *  this attempt owes (backend `proof_state`; "none": nothing owed) */
  flash: { attempt: number | null; image: FirmwareImage; outcome: FlashOutcome; evidenceError: string | null; proof: ProofState; at: number } | null;
  identity: IdentityCheck;
  mismatch: string | null;
  comparison: FlashComparison | null;
  /** the latest re-read: what the pack reports now, or why it could not be read */
  reread?: { bus: Recheck["bus"]; version: string | null; name: string | null; error?: string; at: number; /** the EXT build this read saw (its own comparison), never an earlier one */ build?: string | null };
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
  /** the installation whose series confirmation is open in the panel (its master is not released meanwhile) */
  confirming: string | null;
  post: PostCheck | null;
  scan: LastScan | null;
}

const EMPTY: RunState = { running: false, progress: null, startedAt: 0, closeRefused: false, done: null, flashed: null, last: null, inSeries: false, series: null, confirming: null, post: null, scan: null };
let state: RunState = EMPTY;
const subs = new Set<() => void>();
const set = (patch: Partial<RunState>) => { state = { ...state, ...patch }; subs.forEach((f) => f()); };
export const getRun = () => state;
export const useRun = (): RunState => useSyncExternalStore((f) => { subs.add(f); return () => { subs.delete(f); }; }, getRun, getRun);
/** The app-wide lock: a flash or recovery runs, or a series holds the port between its packs. */
export const held = (s: RunState) => s.running || s.inSeries;
/** The panel opened or closed the series confirmation of an installation (null: none open). */
export const seriesConfirming = (installation: string | null) => { if (state.confirming !== installation) set({ confirming: installation }); };
/** A series of this installation is being confirmed or runs: its master is not released (panel and banner). */
export const seriesHolds = (s: RunState, installation: string) => s.confirming === installation || (s.inSeries && (s.series?.installation ?? installation) === installation);

let marks = 0;
let checks = 0;
let tokens = 0;
// the runs whose end was taken: a repeated event is never taken again
const ended = new Set<number>();
// a series pack's end goes to the series that waits for it, only for the begin it waits on
let waiter: { token: number; resolve: (d: FirmwareDone) => void } | null = null;

/** A start is sent: what it flashes is known from here, the last result and progress go, the lock is taken. Returns
 *  this begin's token: its start answer, refusal and wait name it, so a late answer never lands on a later run. */
export function beginRun(target: RunBegin): number {
  const token = ++tokens;
  set({ running: true, progress: null, done: null, closeRefused: false, startedAt: Date.now(), flashed: { ...target, bank: "none", attempt: null, token } });
  return token;
}
/** The backend accepted begin `token`'s start: its check of the bank and marker, and the run's number. A later begin
 *  ignores it. */
export function runStarted(token: number, r: { bank: string; marker?: string; attempt?: number | null }) {
  const f = state.flashed;
  if (f && f.token === token) set({ flashed: { ...f, bank: r.bank, marker: r.marker, attempt: r.attempt ?? null } });
}
/** Begin `token`'s start was refused: nothing runs, nothing was flashed (a later begin stays). */
export function runRefused(token: number) {
  if (state.flashed?.token !== token) return;
  if (waiter?.token === token) waiter = null;
  set({ running: false, flashed: null });
}
/** „Erneut“: the shown result goes. */
export function clearResult() { set({ done: null, progress: null, flashed: null }); }

/** Whether an event of run `attempt` belongs to the run in progress: only while one runs, never a run that already
 *  ended, and never another numbered run's (before the start answered the run has no number yet: its own end may come
 *  first). */
const ours = (attempt: number | undefined) => state.running && !(attempt != null && ended.has(attempt))
  && (attempt == null || state.flashed?.attempt == null || state.flashed.attempt === attempt);

/** The end event (`firmware-done`): taken once, for the run it ends, whatever view is open. */
export function runDone(d: FirmwareDone) {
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
      flash: { attempt: d.attempt ?? f.attempt, image: f.image, outcome: flashOutcome(d, f.image), evidenceError: d.ok ? d.evidence?.error ?? null : null, proof: d.evidence?.proof ?? "none", at: Date.now() },
      identity: d.identity ?? (d.mismatch ? "mismatch" : "unchecked"), mismatch: d.mismatch ?? null, comparison: d.comparison ?? null,
    };
    post = { ...base, rows: [...base.rows.filter((r) => r.address !== f.address), row].sort((a, b) => a.address - b.address), roster: union(base.roster, [f.address]) };
  }
  // the run keeps its number: a start answer that comes after its end still finds it (and no later run)
  const flashed = f && f.attempt == null && d.attempt != null ? { ...f, attempt: d.attempt } : f;
  set({ done: d, running: false, last, post, flashed });
  const w = waiter;
  if (w && f && w.token === f.token) { waiter = null; w.resolve(d); }
}

/** Progress of the run in progress only. */
export function runProgress(p: FirmwareProgress) { if (ours(p.attempt)) set({ progress: p }); }

/** A series pack: resolves with the end event of begin `token`'s run. */
export const waitDone = (token: number) => new Promise<FirmwareDone>((resolve) => { waiter = { token, resolve }; });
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

/** A re-read in the post-flash check `id` of the address as it was when the read was sent (`attempt`: its flash's run,
 *  null for an address not flashed then). A later or ended check, or an address flashed again meanwhile (also one that
 *  was untouched), ignores it. What the pack reports now is shown; each fact changes only with a conclusive answer: the
 *  identity with "match" or "mismatch", the data with "same" or "differs" (a partial read never clears a difference). */
export function postReread(id: number, address: number, attempt: number | null, r: Pick<Recheck, "bus" | "error" | "comparison" | "identity" | "mismatch"> & { version: string | null; name: string | null } | { error: string; bus?: undefined }) {
  const p = state.post;
  if (!p || p.id !== id) return;
  const old = p.rows.find((x) => x.address === address) ?? { address, flash: null, identity: "unchecked" as const, mismatch: null, comparison: null };
  if ((old.flash?.attempt ?? null) !== attempt) return;
  const at = Date.now();
  const reread: NonNullable<PostRow["reread"]> = r.bus === undefined ? { bus: "error", version: null, name: null, error: r.error, at }
    : { bus: r.bus, version: r.version, name: r.name, ...(r.error ? { error: r.error } : {}), at, build: r.bus === "quiet" ? r.comparison?.after?.build?.version ?? null : null };
  const read = r.bus === "quiet" ? r : null;
  const knows = read?.identity === "match" || read?.identity === "mismatch";
  const decided = (c: FlashComparison | null | undefined) => c?.verdict === "same" || c?.verdict === "differs";
  // a partial comparison replaces only another partial one (or none): it is shown, but settles nothing
  const comparison = read?.comparison && (decided(read.comparison) || !decided(old.comparison)) ? read.comparison : old.comparison;
  const row: PostRow = {
    ...old, reread,
    identity: knows ? read!.identity! : old.identity,
    mismatch: knows ? read!.mismatch ?? null : old.mismatch,
    comparison,
  };
  set({ post: { ...p, rows: [...p.rows.filter((x) => x.address !== address), row].sort((a, b) => a.address - b.address), roster: union(p.roster, [address]) } });
}
/** „Alle lesen“: the rows one after the other, each with the attempt it is read for. Before every read it asks again:
 *  still wanted (`alive`: the view and the check), the same connection as at the start (`link`: a connect, disconnect
 *  or reconnect meanwhile stops it, a connection that was already there does not) and not locked (`locked`: the same
 *  decision as the button). */
export async function readInTurn(rows: { address: number; attempt: number | null }[], o: { alive: () => boolean; link: () => string; locked: () => boolean },
  read: (address: number, attempt: number | null) => Promise<void>): Promise<void> {
  const start = o.link();
  for (const r of rows) {
    if (!o.alive() || o.link() !== start || o.locked()) return;
    await read(r.address, r.attempt);
  }
}

/** „Nachkontrolle beenden“: the check goes; reads still running for it are dropped. */
export const postEnd = () => set({ post: null });
/** Whether check `id` is still the one shown (a loop of reads stops once it is not). */
export const postAlive = (id: number) => state.post?.id === id;

/** For tests: back to the start. */
export function resetRun() { waiter = null; marks = 0; checks = 0; tokens = 0; ended.clear(); set(EMPTY); }

/** The one subscription to the backend's firmware events, for the app's lifetime. */
export function listenRun(api: { onFirmwareProgress: (f: (p: FirmwareProgress) => void) => Promise<() => void>; onFirmwareDone: (f: (d: FirmwareDone) => void) => Promise<() => void>; onFirmwareBusy: (f: () => void) => Promise<() => void> }) {
  const subs = [api.onFirmwareProgress(runProgress), api.onFirmwareDone(runDone), api.onFirmwareBusy(() => set({ closeRefused: true }))];
  return () => { subs.forEach((s) => s.then((f) => f())); };
}

/** One address of the post-flash check as shown: verified (transfer, identity and data all checked and fitting, the
 *  proof stored where one is owed), changed (another identity or data differ), failed (the transfer failed), pending
 *  (its bootloader record is open), unconfirmed (something still unchecked: `why`) or untouched (seen here, not flashed
 *  in this check). `custom`: an unknown custom image, whose version cannot be checked (any answer counts as its
 *  identity), so verified says only restart, board and values. */
export type PostState = "verified" | "changed" | "failed" | "pending" | "unconfirmed" | "untouched";
export type PostWhy = "identity" | "data" | "evidence";

export function postState(row: PostRow | null, pending: boolean): { state: PostState; why: PostWhy[]; custom?: boolean; silentNow?: boolean; notNow?: boolean } {
  if (!row?.flash) return { state: pending ? "pending" : "untouched", why: [] };
  // an open bootloader record first: the board is not operational until it is settled
  if (pending) return { state: "pending", why: [] };
  const o = row.flash.outcome;
  if (o.kind === "failed" || o.kind === "pending") return { state: "failed", why: [] };
  if (row.identity === "mismatch" || row.comparison?.verdict === "differs") return { state: "changed", why: [] };
  const why: PostWhy[] = [];
  if (row.identity !== "match") why.push("identity");
  if (row.comparison?.verdict !== "same") why.push("data");
  // the proof is the flash's own: a read never stores a missing one
  if (row.flash.evidenceError || row.flash.proof === "absent" || row.flash.proof === "failed") why.push("evidence");
  // the latest read got no answer: what was verified stays, but it says when, and the silence shows on its own
  // the latest read did not confirm it: what was verified stays, said as „beim Flash“; a quiet read without an answer
  // is the pack's silence (address and wiring), anything else (port, bus, monitor) is said by the read itself
  const silentNow = !!row.reread && row.reread.bus === "quiet" && !row.reread.version;
  const notNow = !!row.reread && (silentNow || row.reread.bus !== "quiet");
  return { state: why.length ? "unconfirmed" : "verified", why, ...(row.flash.image.kind === "custom" ? { custom: true } : {}), ...(silentNow ? { silentNow } : {}), ...(notNow ? { notNow } : {}) };
}

/** Every address of the check: the flashed ones and the rest of its roster, with their state. `pendingAt`: an open
 *  bootloader record at that address on the check's port. */
export function postRows(p: PostCheck, pendingAt: (address: number) => boolean = () => false): { address: number; state: PostState; why: PostWhy[]; custom?: boolean; silentNow?: boolean; notNow?: boolean; row: PostRow | null }[] {
  const addresses = union(p.roster, p.rows.map((r) => r.address));
  return addresses.map((address) => {
    const row = p.rows.find((r) => r.address === address) ?? null;
    return { address, row, ...postState(row, pendingAt(address)) };
  });
}
