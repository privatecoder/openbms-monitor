import type { FdEffective, FdPolicy, SocSnapshot } from "./api";

/** The live diagnosis of the full detection (64/09, capability bit 5): pure rules. Every statement follows from the
 *  snapshot (and the pack's setting when it was read) alone; a candidate is no confirmation, 100 % no proof. The
 *  snapshot is read while the firmware runs (not atomic, no device time). */

/** Saturation and gates of the counters (passes of the slow evaluation, nominally about one second each). */
export const VOLTAGE_PASSES = 1801;
export const LOW_PASSES = 31;
export const VALIDITY = 30;
/** A snapshot older than this is shown as outdated, never as live. */
export const SNAPSHOT_STALE_MS = 30_000;
/** The periodic refresh while the panel is open (64/03 + 64/09; the setting only on open and on a click). */
export const SNAPSHOT_POLL_MS = 10_000;

export type Why = { key: string; params?: Record<string, unknown>; tone?: "ok" | "warn" | "alarm" };

const MODE_OF: Record<FdEffective, number> = { oem: 0, monitor: 1, active: 2, suspended: 3 };
/** Current at or above which the low-current counter restarts (cA), and the lower edge while the charge latch is set. */
const HIGH_CA = 300;
const LATCH_CA = 280;

export const nativeFull = (s: SocSnapshot) => (s.native_flags & 0x02) !== 0;
export const nativeWaiting = (s: SocSnapshot) => (s.event6_raw & 0x02) !== 0;
export const limiterBit = (s: SocSnapshot) => (s.event6_raw & 0x80) !== 0;
/** Highest minus lowest cell; null when implausible. */
export const spreadMv = (s: SocSnapshot): number | null => (s.cell_max_mv >= s.cell_min_mv ? s.cell_max_mv - s.cell_min_mv : null);

/** The evaluation in the snapshot predates the setting read (just saved, or not run yet): no blocker or candidate
 *  statement from it. All-zero bytes 28–31 under an effective Monitor/Active are such a lag too. */
export function lagging(s: SocSnapshot, p: FdPolicy | null): boolean {
  if (!s.ext || !p) return false;
  return s.ext.mode !== MODE_OF[p.effective];
}

/** Why the pack is (not yet) taken as full, as far as the data says. The blocker and candidate are the last evaluation's
 *  (read apart from the measured values, not one atomic sample): they are said as such, and a statement about the values
 *  now only where they show it. `p` and `cells` (P65): the pack's setting and limits, only when read fresh for this pack
 *  and build (else null: no statement that needs them). */
export function whyNotFull(s: SocSnapshot, p: FdPolicy | null, cells: number | null): Why[] {
  const out: Why[] = [];
  const e = s.ext;
  if (limiterBit(s)) out.push({ key: e ? "fdl.why.event6" : "fdl.why.event6Light", tone: "warn" });
  if (nativeWaiting(s)) out.push({ key: "fdl.why.waitingNative", tone: "ok" });
  // OEM logic: the final correction and the native full flag only below 99.0 %
  const skips = s.soc_tenths >= 990 && !nativeFull(s) && !nativeWaiting(s);
  if (!e) {
    if (skips) out.push({ key: "fdl.why.oemSkips" });
    if (s.soc_tenths >= 1000 && !nativeWaiting(s)) out.push({ key: "fdl.why.notProof" });
    return out;
  }
  // an unknown evaluated mode: nothing that depends on it
  if (e.mode > 3) {
    out.push({ key: "fdl.why.unknown", params: { what: "mode", n: e.mode } });
    return out;
  }
  if (lagging(s, p)) {
    out.push({ key: "fdl.why.lag" });
    return out;
  }
  if (e.mode === 0) {
    out.push(p?.setting.mode === "monitor" ? { key: "fdl.why.monitorInactive", tone: "warn" } : { key: "fdl.why.evalOem" });
    if (skips) out.push({ key: "fdl.why.oemSkips" });
    return out;
  }
  if (e.mode === 3) {
    out.push({ key: "fdl.why.suspended", tone: "alarm" });
    return out;
  }
  if (e.extra_wait === 1) out.push({ key: "fdl.why.waitingExtra", tone: "ok" });
  else if (e.extra_wait > 1) out.push({ key: "fdl.why.unknown", params: { what: "wait", n: e.extra_wait } });
  if (e.candidate === 1) out.push({ key: "fdl.why.candFinal" });
  else if (e.candidate === 2) out.push({ key: "fdl.why.candWait" });
  else if (e.candidate > 2) out.push({ key: "fdl.why.unknown", params: { what: "candidate", n: e.candidate } });
  switch (e.blocker) {
    case 0: break;
    case 1: out.push({ key: "fdl.why.inputs", tone: "warn" }); break;
    case 2:
      // the limit then is not known (the setting read now may be newer): the blocker alone, the current setting apart
      out.push({ key: "fdl.why.spreadNoMax", tone: "warn" });
      if (p && p.setting.mode !== "oem") out.push({ key: "fdl.why.spreadLimit", params: { max: p.setting.spread_mv } });
      break;
    case 3: out.push({ key: "fdl.why.discharge" }); break;
    case 4: out.push({ key: "fdl.why.blockWaiting" }); break;
    case 5: {
      out.push({ key: "fdl.why.voltageHold", params: { n: e.high, of: VOLTAGE_PASSES } });
      // the values now: below N × threshold (P65 and the setting read fresh) the target is not reached
      const target = cells !== null && p && p.setting.mode !== "oem" ? cells * Math.floor(p.setting.threshold_mv / 10) : null;
      if (target !== null && s.pack_cv < target) out.push({ key: "fdl.why.voltageLow", params: { pack: s.pack_cv, target } });
      break;
    }
    case 6: {
      out.push({ key: "fdl.why.currentHold", params: { n: e.low, of: LOW_PASSES } });
      const latch = (s.status & 0x80) !== 0;
      if (s.current_ca >= HIGH_CA) out.push({ key: "fdl.why.currentHigh", params: { current: s.current_ca } });
      else if (latch && s.current_ca >= LATCH_CA) out.push({ key: "fdl.why.currentHighLatch", params: { current: s.current_ca } });
      break;
    }
    case 7: out.push({ key: "fdl.why.nativeGates" }); break;
    default: out.push({ key: "fdl.why.unknown", params: { what: "blocker", n: e.blocker } });
  }
  if (s.soc_tenths >= 1000 && !nativeWaiting(s) && e.extra_wait !== 1) out.push({ key: "fdl.why.notProof" });
  return out;
}

/** `done` null: not decidable from the data (the validity's low byte below 30 may have wrapped). `past`: the last
 *  evaluation passed this gate (no claim about now). */
export interface Progress { key: string; n: number; of: number; done: boolean | null; ext: boolean; lowByte?: boolean; past?: boolean }

/** The qualification counters as progress: native validity (≥ 30; only the raw low byte of the 16-bit counter is sent),
 *  native voltage (> 1800), native low current (> 30), and with the Full tail the EXT counters (saturating at 1801, 31). */
export function progress(s: SocSnapshot): Progress[] {
  const e = s.ext;
  // the gate was passed then only where a documented path shows it: Monitor/Active running with a blocker after the
  // inputs (2–7), or none with a candidate admitted; an unknown blocker or candidate proves nothing
  const past = !!e && e.mode >= 1 && e.mode <= 2 && ((e.blocker >= 2 && e.blocker <= 7) || (e.blocker === 0 && (e.candidate === 1 || e.candidate === 2)));
  // a low byte ≥ 30 means a counter ≥ 30; below it the counter may be 256 more
  const rows: Progress[] = [
    { key: "fdl.p.validity", n: s.native_validity, of: VALIDITY, done: s.native_validity >= VALIDITY ? true : null, ext: false, lowByte: true, past },
    { key: "fdl.p.nativeV", n: s.native_high, of: VOLTAGE_PASSES, done: s.native_high > 1800, ext: false },
    { key: "fdl.p.nativeI", n: s.native_low, of: LOW_PASSES, done: s.native_low > 30, ext: false },
  ];
  if (e) {
    rows.push({ key: "fdl.p.extV", n: e.high, of: VOLTAGE_PASSES, done: e.high >= VOLTAGE_PASSES, ext: true });
    rows.push({ key: "fdl.p.extI", n: e.low, of: LOW_PASSES, done: e.low >= LOW_PASSES, ext: true });
  }
  return rows;
}

/** The names of the raw codes (unknown ones as their number). */
export const candidateKey = (n: number) => (n <= 2 ? `fdl.cand.c${n}` : null);
export const blockerKey = (n: number) => (n <= 7 ? `fdl.block.b${n}` : null);
export const modeKey = (n: number) => (n <= 3 ? `fdl.mode.m${n}` : null);

/** A snapshot is shown as live only within `SNAPSHOT_STALE_MS` of its read. */
export const stale = (atMs: number, nowMs: number) => nowMs - atMs > SNAPSHOT_STALE_MS;
