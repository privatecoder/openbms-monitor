import type { FdLimits, FdPolicy, FdRead, FdSaved, FdSetting, FdViolation, SnapshotRead } from "./api";
import { CAP } from "./access";
import { accept } from "./fullDetect";
import { lagging, SNAPSHOT_POLL_MS } from "./fullDetectLive";

/** The request lifecycles of the full detection's section and live panel, apart from React so they can be tested with
 *  deferred answers and fake timers: one request at a time, an answer only for the pack, connection and request it was
 *  asked for, nothing after `dispose`, every read carrying the connection generation it was asked on. */

export type Note = { text: string; tone: "ok" | "error"; violations?: FdViolation[] } | null;

// ---------------------------------------------------------------- the section (Parameters)

export interface SectionState { read: FdRead | null; busy: "read" | "save" | null; note: Note }
export interface SectionDeps {
  read: (address: number, gen: number) => Promise<FdRead>;
  write: (installation: string | null, address: number, setting: FdSetting, expected: string, buildId: string, gen: number) => Promise<FdSaved>;
  gen: () => number;
  errorText: (e: unknown) => string;
  violationsOf: (e: unknown) => FdViolation[] | undefined;
  saved: string;
  onChange: (s: SectionState) => void;
}

export function sectionCtl(d: SectionDeps) {
  let address: number | null = null;
  let seq = 0;
  let disposed = false;
  let state: SectionState = { read: null, busy: null, note: null };
  const emit = (p: Partial<SectionState>) => { state = { ...state, ...p }; if (!disposed) d.onChange(state); };
  const mine = (n: number, a: number) => !disposed && seq === n && address === a;

  async function load(keep?: Note): Promise<void> {
    if (address === null || disposed) return;
    const a = address, n = ++seq, gen = d.gen();
    emit({ busy: "read", read: null, note: keep ?? null });
    try {
      const r = await d.read(a, gen);
      // a late answer for another pack, an earlier connection or an older request is dropped
      if (disposed || !accept(r, { address, gen: d.gen(), seq, mine: n })) return;
      emit({ read: r });
    } catch (e) {
      if (mine(n, a)) emit({ note: { text: [keep?.text, d.errorText(e)].filter(Boolean).join(" "), tone: "error", violations: keep?.violations } });
    } finally {
      if (mine(n, a)) emit({ busy: null });
    }
  }

  return {
    get state() { return state; },
    /** A new pack, link, profile, capability or parameter state: drop everything shown. */
    target(a: number | null) { address = a; seq += 1; emit({ read: null, busy: null, note: null }); },
    load,
    /** One explicit save; its outcome is shown only after a fresh read of the pack (never merged into older facts). */
    async save(installation: string | null, setting: FdSetting): Promise<void> {
      const r0 = state.read;
      if (!r0?.serial || address === null || disposed) return;
      const a = address, n = ++seq;
      emit({ busy: "save", note: null });
      try {
        await d.write(installation, a, setting, r0.serial, r0.identity.build_id, r0.gen);
        if (mine(n, a)) await load({ text: d.saved, tone: "ok" });
      } catch (e) {
        // refused or open: the shown setting is no longer confirmed; read again (not after a switch or unmount)
        if (mine(n, a)) await load({ text: d.errorText(e), tone: "error", violations: d.violationsOf(e) });
      }
    },
    dispose() { disposed = true; seq += 1; },
  };
}

// ---------------------------------------------------------------- the live panel (pack view)

/** The setting and limits are re-read at the latest after this long, and once a sample disagrees with them. */
export const DETAIL_STALE_MS = 5 * 60_000;
export interface LiveDetail { policy: FdPolicy | null; limits: FdLimits | null; build_id: string; read_caps: number; at_ms: number }
export interface LiveState { read: SnapshotRead | null; detail: LiveDetail | null; busy: boolean; error: string | null }
export interface LiveDeps {
  address: number;
  read: (address: number, detail: boolean, gen: number) => Promise<SnapshotRead>;
  gen: () => number;
  now: () => number;
  visible: () => boolean;
  errorText: (e: unknown) => string;
  onChange: (s: LiveState) => void;
}

/** The detail of the same build and capabilities; another pack, image or mask at the address drops it at once. */
const sameBoard = (dt: LiveDetail, r: SnapshotRead) => dt.build_id === r.identity.build_id && dt.read_caps === r.identity.read_caps;

/** The detail usable for statements now: fresh, and of the build the sample came from. */
export function usableDetail(s: LiveState, now: number): LiveDetail | null {
  const dt = s.detail;
  return dt && s.read && sameBoard(dt, s.read) && now - dt.at_ms <= DETAIL_STALE_MS ? dt : null;
}

export function liveCtl(d: LiveDeps) {
  let state: LiveState = { read: null, detail: null, busy: false, error: null };
  let seq = 0;
  let inflight = false;
  // a refresh asked while another read runs: done right after it, never dropped
  let wantFull = false;
  let stopped = false;
  let timer: ReturnType<typeof setInterval> | undefined;
  const emit = (p: Partial<LiveState>) => { state = { ...state, ...p }; if (!stopped) d.onChange(state); };

  function needDetail(): boolean {
    const { read, detail } = state;
    if (!read || !detail) return true;
    if (d.now() - detail.at_ms > DETAIL_STALE_MS) return true;
    // the sample disagrees with a setting read before it: read the setting again instead of calling it a lag
    return lagging(read.snapshot, detail.policy) && detail.at_ms < read.at_ms;
  }

  async function load(full: boolean, asked = false): Promise<void> {
    // one request at a time: a tick is skipped while one runs, a refresh waits for it
    if (stopped) return;
    if (inflight) { if (asked) wantFull = true; return; }
    inflight = true;
    const n = ++seq, gen = d.gen();
    emit({ busy: true });
    try {
      const r = await d.read(d.address, full, gen);
      if (stopped || !accept(r, { address: d.address, gen: d.gen(), seq, mine: n })) return;
      let detail = state.detail && sameBoard(state.detail, r) ? state.detail : null;
      if (full && r.detail_at_ms !== null) {
        // a pack without bit 6 has no setting, whatever an answer carried
        const policy = (r.identity.read_caps & (1 << CAP.full_detect)) !== 0 ? r.policy : null;
        detail = { policy, limits: r.limits, build_id: r.identity.build_id, read_caps: r.identity.read_caps, at_ms: r.detail_at_ms };
      }
      emit({ read: r, detail, error: null });
    } catch (e) {
      // the last values stay (they turn outdated); this read gave none
      if (!stopped && seq === n) emit({ error: d.errorText(e) });
    } finally {
      inflight = false;
      if (!stopped && seq === n) emit({ busy: false });
      if (!stopped && wantFull) { wantFull = false; void load(true); }
    }
  }

  return {
    get state() { return state; },
    start() {
      void load(true);
      timer = setInterval(() => { if (d.visible()) void load(needDetail()); }, SNAPSHOT_POLL_MS);
    },
    /** The explicit refresh: the snapshot with the setting and limits (ignored while a read runs). */
    refresh() { void load(true, true); },
    stop() { stopped = true; seq += 1; if (timer !== undefined) clearInterval(timer); },
  };
}
