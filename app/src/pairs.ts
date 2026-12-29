import { useEffect } from "react";
import { api } from "./api";
import { useSettings } from "./installData";

/**
 * Two packs wired in parallel with diagonal connection: the main + cable at `plus`, the main −
 * cable at `minus`, short bridges between them. The `plus` pack's current also crosses the minus
 * bridge, the `minus` pack's current the plus bridge.
 */
export interface Pair { plus: number; minus: number }

/** Stored pairs as far as they are well-formed. */
export const parsePairs = (v: unknown): Pair[] =>
  Array.isArray(v) ? v.filter((p): p is Pair => !!p && typeof p.plus === "number" && typeof p.minus === "number") : [];

/** Pairs of neighbouring packs: 00/01, 02/03, … (an odd last pack stays single). */
export const neighbourPairs = (packs: number[]): Pair[] => {
  const s = [...packs].sort((a, b) => a - b), out: Pair[] = [];
  for (let i = 0; i + 1 < s.length; i += 2) out.push({ plus: s[i], minus: s[i + 1] });
  return out;
};

/** Only pairs whose packs are both present, and no pack in two pairs. */
export function validPairs(pairs: Pair[], present: number[]): Pair[] {
  const used = new Set<number>();
  return pairs.filter((p) => {
    if (p.plus === p.minus || !present.includes(p.plus) || !present.includes(p.minus) || used.has(p.plus) || used.has(p.minus)) return false;
    used.add(p.plus); used.add(p.minus);
    return true;
  });
}

/** The configured pairs of the polled packs (`roster`, whether they answered or not), and of them the ones left out of
 *  a comparison because a member has no current values (`fresh`): a member that never answered is named like a silent
 *  one, never dropped unseen. */
export function rosterPairs(pairs: Pair[], roster: number[], fresh: number[]): { pairs: Pair[]; out: Pair[] } {
  const valid = validPairs(pairs, roster);
  return { pairs: valid, out: valid.filter((p) => !fresh.includes(p.plus) || !fresh.includes(p.minus)) };
}

/** Pack pairs (diagonal wiring), stored per installation like the groups. */
export function usePairs(scope: string | null) {
  const { settings, save } = useSettings(scope);
  let pairs = parsePairs(settings.pairs);
  // Browser preview: ?pairs=1 pre-fills neighbouring pairs.
  if (!pairs.length && new URLSearchParams(location.search).get("pairs")) pairs = neighbourPairs(Array.from({ length: 12 }, (_, i) => i));
  return { pairs, save: (p: Pair[]) => save("pairs", p) };
}

/** The installation's pairs go to the backend, which polls the two packs of a pair one after the other. */
export function usePollPairsSync(scope: string | null) {
  const { pairs } = usePairs(scope);
  const key = JSON.stringify(pairs);
  useEffect(() => {
    void api.setPollPairs(pairs.filter((p) => p.plus !== p.minus).map((p) => [p.plus, p.minus])).catch(() => {});
  }, [key]); // eslint-disable-line react-hooks/exhaustive-deps
}

/**
 * judged: false while the load is too low for a statement (see PAIR_MIN_A) or the packs do not share a load.
 * opposite: the two currents flow against each other (each over SHARE_MIN_A): the packs equalize, no split is judged.
 * equalizing: next to a weak pack, its smaller share fits the states of charge (lower SOC gives less when discharging,
 * higher SOC takes less when charging): a possible explanation shown beside the finding, never instead of it.
 * gap: output (port) voltage of the first minus the second pack in V, see PORT_GAP_V.
 */
export interface PairCheck {
  pair: Pair; total: number; share: number; judged: boolean; lowTotal: boolean; weak?: number; opposite?: boolean;
  equalizing?: { pack: number; soc: [number, number] }; gap?: number; gapHigh?: boolean;
  /** how the gap behaves over the current, once known (see gapTrend) */
  trend?: ReturnType<typeof gapTrend>;
}

/**
 * Both packs of a pair sit on the same bridges, so their output voltages differ only by the drop across
 * bridges and connectors (plus a few 10 mV of sensor offset). Healthy pairs stay below
 * 0.05 V; a bad plug on a bridge produces several 100 mV.
 */
export const PORT_GAP_V = 0.1;
/** SOC difference (points) from which a smaller share counts as equalizing. */
export const EQUALIZE_SOC = 3;

/**
 * Whether the states of charge explain the smaller share of a pack (SOC `mine`) against its partner (`other`):
 * discharging (total < 0) the emptier pack gives less, charging the fuller pack takes less. The health report in
 * the backend (`health.rs`) uses the same rule; both are tested against `equalize.vectors.json`.
 */
export const equalizes = (total: number, mine: number, other: number) =>
  Math.abs(mine - other) >= EQUALIZE_SOC && ((total < 0 && mine < other) || (total > 0 && mine > other));

/**
 * The check needs this much current per pack (median over all packs). Packs at different states of charge
 * equalize through their bridges, several amps with the bank idle (e.g. 70 % feeding 61 % with ~5 A). That
 * offset is independent of the load and decides the split at low currents (at 10 A per pack it can make the
 * fuller pack look weak), so only a load well above it shows the resistances.
 */
export const PAIR_MIN_A = 20;
/** Currents against each other: both above this (A) with opposite signs. A pack at or below it next to a loaded
 *  partner is judged normally (a disconnected pack at ~0 A is the weak one). */
export const SHARE_MIN_A = 1;
const opposite = (a: number, b: number) => Math.abs(a) > SHARE_MIN_A && Math.abs(b) > SHARE_MIN_A && Math.sign(a) !== Math.sign(b);

/**
 * Pair currents: a low total against the other pairs points at the shared main cables; one pack
 * carrying much less than its partner points at that pack's bridge (or the pack itself).
 * weak: the pack with less than 70 % of its partner's current (cleared again above 75 %).
 * lowTotal: total below 85 % of the median pair total (cleared above 90 %), but only when the stronger
 * pack is itself below normal; otherwise the weak pack alone explains the low total.
 * `prev` (the last result) provides the hysteresis so values near a threshold do not flicker.
 * Only judged when the median pack current is at least PAIR_MIN_A, and never for currents against each other
 * (`opposite`); the medians are taken without those pairs.
 */
export function checkPairs(
  pairs: Pair[], current: (a: number) => number | undefined, prev?: PairCheck[],
  soc?: (a: number) => number | undefined, port?: (a: number) => number | undefined,
): PairCheck[] {
  // a result of the same pair only (both packs): a new partner starts without the old warning
  const id = (p: Pair) => `${p.plus}-${p.minus}`;
  const last = new Map((prev ?? []).map((c) => [id(c.pair), c]));
  const rows = pairs.flatMap((pair) => {
    const a = current(pair.plus), b = current(pair.minus);
    if (a === undefined || b === undefined) return [];
    return [{ pair, a, b, total: a + b }];
  });
  const shared = rows.filter((r) => !opposite(r.a, r.b));
  const totals = shared.map((r) => Math.abs(r.total)).sort((x, y) => x - y);
  const each = shared.flatMap((r) => [Math.abs(r.a), Math.abs(r.b)]).sort((x, y) => x - y);
  const mid = (s: number[]) => (s.length % 2 ? s[s.length >> 1] : (s[s.length / 2 - 1] + s[s.length / 2]) / 2);
  // the true median: with an even count the mean of the two middle values (35 A and 1 A are 18 A, not 35 A)
  const loaded = each.length > 0 && mid(each) >= PAIR_MIN_A;
  const m = totals.length ? mid(totals) : NaN;
  return rows.map(({ pair, a, b, total }) => {
    const lo = Math.min(Math.abs(a), Math.abs(b)), hi = Math.max(Math.abs(a), Math.abs(b));
    const share = hi ? lo / hi : 1;
    const was = last.get(id(pair));
    const pa = port?.(pair.plus), pb = port?.(pair.minus);
    const gap = pa !== undefined && pb !== undefined ? pa - pb : undefined;
    const gapHigh = gap !== undefined && Math.abs(gap) >= (was?.gapHigh ? PORT_GAP_V * 0.8 : PORT_GAP_V);
    if (opposite(a, b)) return { pair, total, share, judged: false, lowTotal: false, opposite: true, gap, gapHigh };
    if (!loaded) return { pair, total, share, judged: false, lowTotal: false, gap, gapHigh };
    const small = share < (was?.weak !== undefined ? 0.75 : 0.7) ? (Math.abs(a) < Math.abs(b) ? pair.plus : pair.minus) : undefined;
    const sa = soc?.(pair.plus), sb = soc?.(pair.minus);
    const weak = small;
    // the states of charge may explain the smaller share: said beside the finding, which stays
    const equalizing: PairCheck["equalizing"] = small !== undefined && sa !== undefined && sb !== undefined
      && equalizes(total, small === pair.plus ? sa : sb, small === pair.plus ? sb : sa) ? { pack: small, soc: [sa, sb] } : undefined;
    const below = totals.length > 1 && Math.abs(total) < m * (was?.lowTotal ? 0.9 : 0.85);
    // a strong partner at or above an average pack's share means the missing current is the weak pack's alone
    const lowTotal = below && !(small !== undefined && hi >= (m / 2) * 0.85);
    return { pair, total, share, judged: true, lowTotal, weak, equalizing, gap, gapHigh };
  });
}

/** Current range (A, mean per pack of the pair) the trend needs before it says anything. */
export const TREND_MIN_RANGE_A = 20;
/** Change of the gap over that range (V) below which the gap counts as constant. */
export const TREND_FLAT_V = 0.02;

/**
 * How a pair's output gap behaves over the current: a resistance in bridges or plugs makes it grow with
 * the current (and turn round between charging and discharging), a voltage measurement offset of one BMS
 * keeps it constant. Least-squares line gap = offset + slope × current over the samples (60 s means).
 * Example: 40–47 mV from −24 A to +35 A is an offset. An offset only rules out a resistance that would have grown the
 * gap by TREND_FLAT_V over the range: `range` (A) is returned so the view can say up to how many mΩ (20 mV / range).
 * undefined until the samples span TREND_MIN_RANGE_A.
 */
export function gapTrend(samples: { i: number; g: number }[]): { kind: "offset" | "resistance"; offset: number; milliohm: number; range: number } | undefined {
  if (samples.length < 10) return undefined;
  const is = samples.map((s) => s.i);
  const range = Math.max(...is) - Math.min(...is);
  if (range < TREND_MIN_RANGE_A) return undefined;
  const n = samples.length;
  const mi = is.reduce((a, b) => a + b, 0) / n, mg = samples.reduce((a, s) => a + s.g, 0) / n;
  let sxy = 0, sxx = 0;
  for (const s of samples) { sxy += (s.i - mi) * (s.g - mg); sxx += (s.i - mi) ** 2; }
  const slope = sxx ? sxy / sxx : 0;
  return { kind: Math.abs(slope) * range < TREND_FLAT_V ? "offset" : "resistance", offset: mg - slope * mi, milliohm: slope * 1000, range };
}

/** The largest resistance (mΩ) an offset verdict cannot rule out: what would grow the gap by TREND_FLAT_V over the range. */
export const offsetMaxMilliohm = (range: number) => (TREND_FLAT_V * 1000) / range;

/** Two answers of a pair at most this far apart (ms) count as the same moment, as in the health report (MATCH_MS). The
 *  poll order puts a pair's packs one after the other (about one exchange apart); answers further apart are left out. */
export const MATCH_MS = 3_000;
/** Time-paired samples a pair's live figures need within the window. */
export const PAIRED_MIN = 3;

/** One answer of a pack: time of the telemetry read, current (A), output voltage (V). */
export interface PackSample { t: number; i: number; u: number }

/**
 * A pair's live figures from time-paired answers only, so a value from much earlier is never set against a fresh one:
 * answers of the two packs in the last `windowMs` paired one to one at most MATCH_MS apart, closest first, each answer
 * used at most once. Means of current and
 * output voltage per pack over those pairs; undefined below PAIRED_MIN pairs (that many different answers of each).
 */
export function pairedMeans(plus: PackSample[], minus: PackSample[], now: number, windowMs: number): { a: number; b: number; ua: number; ub: number; n: number } | undefined {
  const inWindow = (s: PackSample[]) => s.filter((x) => now - x.t <= windowMs);
  const mine = inWindow(plus), others = inWindow(minus);
  const tol = MATCH_MS;
  const cand: [number, number, number][] = [];
  mine.forEach((x, i) => others.forEach((y, j) => { const d = Math.abs(y.t - x.t); if (d <= tol) cand.push([d, i, j]); }));
  cand.sort((p, q) => p[0] - q[0]);
  const usedA = new Set<number>(), usedB = new Set<number>();
  let n = 0, a = 0, b = 0, ua = 0, ub = 0;
  for (const [, i, j] of cand) {
    if (usedA.has(i) || usedB.has(j)) continue;
    usedA.add(i); usedB.add(j);
    n++; a += mine[i].i; b += others[j].i; ua += mine[i].u; ub += others[j].u;
  }
  return n >= PAIRED_MIN ? { a: a / n, b: b / n, ua: ua / n, ub: ub / n, n } : undefined;
}
