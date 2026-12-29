import { sameSetting } from "./fullDetect";
import type { FdMode, FdLimits, FdPolicy, FdRead, FdSaved, FdSetting, FdViolation, SnapshotRead } from "./api";
import { CAP } from "./access";
import { lagging, SNAPSHOT_POLL_MS } from "./fullDetectLive";

/** The request lifecycles of the full detection's section and live panel, apart from React so they can be tested with
 *  deferred answers and fake timers. One controller belongs to one pack on one connection generation (pinned when it is
 *  made): every request carries that generation, nothing is asked or published once the connection changed or after
 *  `dispose`/`stop`, one request at a time, an answer only for the pack and generation it was asked for. The components
 *  make a new controller in every effect setup (React StrictMode replays setups) and dispose exactly that one. */

/** A result line: `after` a later problem that does not undo it (a save confirmed, its refresh unavailable). */
export type Note = { text: string; tone: "ok" | "error"; violations?: FdViolation[]; after?: string } | null;

// ---------------------------------------------------------------- the section (Parameters)

/** Draft controls retain incomplete numeric inputs only for the same identified board and stored setting. */
interface Draft { mode: FdMode; mv: number | null; spread: number | null }
export interface SectionState { read: FdRead | null; draft: Draft | null; busy: "read" | "save" | null; note: Note }
export interface SectionTexts {
  saved: string;
  /** the save's reply or the read after it came from another board, build or connection */
  otherBoard: string;
  unidentified: string;
  /** a write refused before anything was sent */
  nothingWritten: string;
}
export interface SectionDeps {
  address: number;
  gen: () => number;
  read: (address: number, gen: number) => Promise<FdRead>;
  write: (installation: string | null, address: number, setting: FdSetting, expected: string, buildId: string, gen: number) => Promise<FdSaved>;
  errorText: (e: unknown) => string;
  violationsOf: (e: unknown) => FdViolation[] | undefined;
  /** the write failed before its 64/0B left (the backend's pre-send refusals) */
  preWrite: (e: unknown) => boolean;
  texts: SectionTexts;
  onChange: (s: SectionState) => void;
}

export function sectionCtl(d: SectionDeps, revision?: string) {
  const address = d.address;
  const gen0 = d.gen();
  let seq = 0;
  let disposed = false;
  let saving = false;
  let state: SectionState = { read: null, draft: null, busy: null, note: null };
  let base: FdRead | null = null;
  let result: { origin: FdRead; note: NonNullable<Note> } | null = null;
  const same = (a: FdRead, b: FdRead) => !!a.serial && a.serial === b.serial && a.identity.build_id === b.identity.build_id;
  const live = () => !disposed && d.gen() === gen0;
  const emit = (p: Partial<SectionState>) => { state = { ...state, ...p }; if (live()) d.onChange(state); };

  async function load(afterSave = false): Promise<void> {
    if (!live() || (saving && !afterSave)) return;
    const n = ++seq;
    const note = result?.note ?? null;
    // Do not display a successful save against a new read until its identity is known.
    emit({ busy: afterSave ? "save" : "read", read: null, note: note?.tone === "error" ? note : null });
    try {
      const r = await d.read(address, gen0);
      if (!live() || seq !== n || r.address !== address || r.gen !== gen0) return;
      const s = r.policy.setting;
      const draft = base && same(base, r) && sameSetting(base.policy.setting, s) ? state.draft : {
        mode: s.mode, mv: s.mode === "oem" ? null : s.threshold_mv, spread: s.mode === "oem" ? null : s.spread_mv,
      };
      base = r;
      let shown = note;
      if (result && !same(result.origin, r)) {
        const warning = r.serial ? d.texts.otherBoard : d.texts.unidentified;
        // Never revive an old success on a later refresh. Keep write errors (especially RTN 08) intact.
        if (result.note.tone === "ok") result.note = { text: warning, tone: "error" };
        shown = result.note.text === warning ? result.note : { ...result.note, text: result.note.text + " " + warning };
      }
      emit({ read: r, draft, note: shown });
    } catch (e) {
      if (!live() || seq !== n) return;
      emit({ note: note ? { ...note, after: d.errorText(e) } : { text: d.errorText(e), tone: "error" } });
    } finally {
      if (live() && seq === n) emit({ busy: null });
    }
  }

  return {
    get state() { return state; },
    get gen() { return gen0; },
    edit(change: Partial<Draft>) {
      if (live() && state.read && state.draft && !state.busy) emit({ draft: { ...state.draft, ...change } });
    },
    load: () => { if (!saving) result = null; return load(); },
    refresh: (next?: string) => {
      if (next !== undefined && next === revision) return Promise.resolve();
      revision = next;
      return load();
    },
    /** One explicit save; its outcome is shown only after a fresh read of the same board (never merged into older facts). */
    async save(installation: string | null, setting: FdSetting): Promise<void> {
      const r0 = state.read;
      if (!r0?.serial || !live() || saving) return;
      saving = true;
      ++seq;
      emit({ busy: "save", note: null });
      let outcome: NonNullable<Note>;
      try {
        const s = await d.write(installation, address, setting, r0.serial, r0.identity.build_id, gen0);
        outcome = s.address === address && s.gen === gen0 && s.serial === r0.serial ? { text: d.texts.saved, tone: "ok" } : { text: d.texts.otherBoard, tone: "error" };
      } catch (e) {
        outcome = { text: [d.errorText(e), d.preWrite(e) ? d.texts.nothingWritten : ""].filter(Boolean).join(" "), tone: "error", violations: d.violationsOf(e) };
      }
      result = { origin: r0, note: outcome };
      // Keep the save lock through its identity check. A simultaneous refresh cannot supersede it.
      try { await load(true); } finally { saving = false; }
    },
    dispose() { disposed = true; seq += 1; },
  };
}

/** The section's effect setup: a new controller, bound for the buttons, reading at once; the cleanup disposes exactly it
 *  and unbinds it. React StrictMode runs setup, cleanup, setup: the second setup gets a live controller of its own. */
export function sectionEffect(d: SectionDeps, bind: (c: ReturnType<typeof sectionCtl> | null) => void, revision?: string): () => void {
  const c = sectionCtl(d, revision);
  bind(c);
  void c.load();
  return () => { c.dispose(); bind(null); };
}

// ---------------------------------------------------------------- the live panel (pack view)

/** The setting and limits are re-read at the latest after this long, and once a sample disagrees with them. */
export const DETAIL_STALE_MS = 5 * 60_000;
/** A detail read that came back incomplete (no setting or limits for a pack with bit 6) is tried again after this. */
export const DETAIL_RETRY_MS = 60_000;
export interface LiveDetail { policy: FdPolicy | null; limits: FdLimits | null; build_id: string; read_caps: number; at_ms: number }
/** `lost`: the pack definitively no longer offers the snapshot (its identity says so): nothing of before is shown. */
export interface LiveState { read: SnapshotRead | null; detail: LiveDetail | null; busy: boolean; error: string | null; lost: boolean }
export const LIVE_EMPTY: LiveState = { read: null, detail: null, busy: false, error: null, lost: false };
export interface LiveDeps {
  address: number;
  read: (address: number, detail: boolean, gen: number) => Promise<SnapshotRead>;
  gen: () => number;
  now: () => number;
  visible: () => boolean;
  errorText: (e: unknown) => string;
  /** a definite answer that the pack has no snapshot (a valid identity without bit 5, a refused or unknown identity) */
  definitive: (e: unknown) => boolean;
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
  const gen0 = d.gen();
  let state: LiveState = LIVE_EMPTY;
  let seq = 0;
  let inflight = false;
  // a refresh asked while another read runs: done right after it, never dropped
  let wantFull = false;
  let stopped = false;
  let timer: ReturnType<typeof setInterval> | undefined;
  const live = () => !stopped && d.gen() === gen0;
  const emit = (p: Partial<LiveState>) => { state = { ...state, ...p }; if (live()) d.onChange(state); };

  function needDetail(): boolean {
    const { read, detail } = state;
    if (!read || !detail) return true;
    const age = d.now() - detail.at_ms;
    if (age > DETAIL_STALE_MS) return true;
    // a pack with the setting whose detail read came back incomplete: once more after a minute
    const full = (read.identity.read_caps & (1 << CAP.full_detect)) !== 0;
    if (full && (detail.policy === null || detail.limits === null) && age > DETAIL_RETRY_MS) return true;
    // the sample disagrees with a setting read before it: read the setting again instead of calling it a lag
    return lagging(read.snapshot, detail.policy) && detail.at_ms < read.at_ms;
  }

  async function load(full: boolean, asked = false): Promise<void> {
    if (!live()) return;
    // one request at a time: a tick is skipped while one runs, a refresh waits for it
    if (inflight) { if (asked) wantFull = true; return; }
    inflight = true;
    const n = ++seq;
    emit({ busy: true });
    try {
      const r = await d.read(d.address, full, gen0);
      if (!live() || seq !== n || r.address !== d.address || r.gen !== gen0) return;
      let detail = state.detail && sameBoard(state.detail, r) ? state.detail : null;
      if (full && r.detail_at_ms !== null) {
        // a pack without bit 6 has no setting, whatever an answer carried
        const policy = (r.identity.read_caps & (1 << CAP.full_detect)) !== 0 ? r.policy : null;
        detail = { policy, limits: r.limits, build_id: r.identity.build_id, read_caps: r.identity.read_caps, at_ms: r.detail_at_ms };
      }
      emit({ read: r, detail, error: null, lost: false });
    } catch (e) {
      if (!live() || seq !== n) return;
      // a definite loss of the function drops everything of before; a transient failure keeps the dated sample
      emit(d.definitive(e) ? { read: null, detail: null, lost: true, error: d.errorText(e) } : { error: d.errorText(e) });
    } finally {
      inflight = false;
      if (live() && seq === n) emit({ busy: false });
      if (live() && wantFull) { wantFull = false; void load(true); }
    }
  }

  return {
    get state() { return state; },
    start() {
      void load(true);
      timer = setInterval(() => { if (d.visible()) void load(needDetail()); }, SNAPSHOT_POLL_MS);
    },
    /** The explicit refresh: the snapshot with the setting and limits (after a running read). */
    refresh() { void load(true, true); },
    stop() { stopped = true; seq += 1; if (timer !== undefined) clearInterval(timer); },
  };
}

/** The live panel's effect setup, like `sectionEffect`: a controller per setup, started, stopped exactly in its cleanup. */
export function liveEffect(d: LiveDeps, bind: (c: ReturnType<typeof liveCtl> | null) => void): () => void {
  const c = liveCtl(d);
  bind(c);
  c.start();
  return () => { c.stop(); bind(null); };
}
