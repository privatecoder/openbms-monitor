import { useEffect, useRef, useState } from "react";
import type { PackEntry } from "../store";
import { useSettings } from "../installData";
import type { Pair } from "../pairs";
import { innerMilliohm, outerMilliohm, resolutionMilliohm, smooth, zeroOffset, type Offset, type Reading, type RefPoint } from "./calc";

/** Reference voltages: one busbar value, or one load-switch value per pair (keyed by the pair's plus pack). */
export interface Refs { bus?: number; perPair: Record<number, number | undefined> }
export interface Snapshot { at: number; point: RefPoint; refs: Refs; rows: Record<number, { current: number; outer?: number; inner?: number }> }
interface Saved { offsets: Record<number, Offset>; zeroAt?: number; zeroRefs?: Refs; snapshots: Snapshot[] }

/** Stored diagnosis data, made fit for this version. */
export const parseDiag = (v: unknown): Saved => {
  if (!v || typeof v !== "object") return { offsets: {}, snapshots: [] };
  const s = { offsets: {}, snapshots: [], ...structuredClone(v) } as Saved;
  // older saves had a plain number as outer offset and bus snapshots without a reference point
  for (const o of Object.values(s.offsets)) if (typeof o.outer === "number") o.outer = { bus: o.outer as unknown as number };
  s.snapshots = Array.isArray(s.snapshots) ? s.snapshots.filter((x) => x.point && x.refs) : [];
  return s;
};
/** Pack values at most this old (ms) are taken together with a reference voltage entered now. */
export const FRESH_MS = 10_000;
/** One freshness rule for rest detection, both offsets and the measurement: the last poll answered and its values are
 *  at most FRESH_MS old (a failed poll keeps the old values, which do not count). */
export const isFresh = (p: PackEntry, now: number) => !!p.telemetry && p.telemetryOk && now - p.updated <= FRESH_MS;

/** Zeroing at rest from the fresh packs only: their inner and outer offsets (as far as reference voltages were
 *  entered) are new; a pack that is not fresh keeps its previous offsets and is named in `old`. Null: no pack is
 *  fresh, nothing to save. */
// `prevAt`: the zeroing the kept offsets came from (offsets saved before the time was kept per pack take it, 0 when
// unknown), so a retained one never looks newly measured
export function zeroOffsets(packs: PackEntry[], prev: Record<number, Offset>, refs: Refs, pairs: Pair[], now: number, prevAt?: number): { offsets: Record<number, Offset>; old: number[] } | null {
  const keep = (o: Offset): Offset => ({ ...o, at: o.at ?? prevAt ?? 0 });
  const offsets: Record<number, Offset> = {}, old: number[] = [];
  let fresh = 0;
  for (const p of packs) {
    const r = reading(p);
    if (!r) continue;
    if (!isFresh(p, now)) {
      old.push(p.address);
      if (prev[p.address]) offsets[p.address] = keep(prev[p.address]);
      continue;
    }
    fresh++;
    const bus = refFor(p.address, "bus", refs, pairs), sw = refFor(p.address, "switch", refs, pairs);
    offsets[p.address] = {
      at: now,
      inner: zeroOffset(r).inner,
      outer: {
        ...(bus !== undefined ? zeroOffset(r, bus, "bus").outer : {}),
        ...(sw !== undefined ? zeroOffset(r, sw, "switch").outer : {}),
      },
    };
  }
  // offsets of packs not answering at all stay too
  for (const [a, o] of Object.entries(prev)) if (!(Number(a) in offsets)) offsets[Number(a)] = keep(o);
  return fresh ? { offsets, old: old.sort((a, b) => a - b) } : null;
}

/** The measurement against the reference measured now, from the fresh packs with an offset only; the others are
 *  named in `old`. Null rows: no fresh pack, nothing to save. */
export function measureRows(packs: PackEntry[], offsets: Record<number, Offset>, point: RefPoint, refs: Refs, pairs: Pair[], now: number): { rows: Snapshot["rows"] | null; old: number[] } {
  const rows: Snapshot["rows"] = {}, old: number[] = [];
  for (const p of packs) {
    const r = reading(p), off = offsets[p.address], ref = refFor(p.address, point, refs, pairs);
    if (!r || !off) continue;
    if (!isFresh(p, now)) { old.push(p.address); continue; }
    rows[p.address] = { current: r.current, outer: ref === undefined ? undefined : outerMilliohm(r, off, ref, point), inner: innerMilliohm(r, off) };
  }
  return { rows: Object.keys(rows).length ? rows : null, old: old.sort((a, b) => a - b) };
}

const reading = (p: PackEntry): Reading | undefined =>
  p.telemetry ? { current: p.telemetry.current, pack_voltage: p.telemetry.pack_voltage, port_voltage: p.telemetry.port_voltage } : undefined;

/** Packs whose kept offsets are older than the last zeroing (`zeroAt`): left out of it, with their own time. Offsets
 *  saved before the time was kept per pack count as of `zeroAt`. */
export function olderBaselines(offsets: Record<number, Offset>, zeroAt: number | undefined): { address: number; at: number }[] {
  if (zeroAt === undefined) return [];
  return Object.entries(offsets).flatMap(([a, o]) => (o.at !== undefined && o.at !== zeroAt ? [{ address: Number(a), at: o.at }] : [])).sort((x, y) => x.address - y.address);
}

/** Values of the fresh packs only (`fresh`): a silent pack's retained estimate is not compared or flagged. */
export const freshOnly = <T>(values: Record<number, T>, fresh: number[]): Record<number, T> =>
  Object.fromEntries(Object.entries(values).filter(([a]) => fresh.includes(Number(a)))) as Record<number, T>;

/** A pack's line in the table, its two kinds of evidence apart: `live` from its current values (none: „no current
 *  values“, never hidden behind a stored finding), `outer` the finding of the last outer measurement, a stored one
 *  shown with its time. */
/** „unauffällig“ only from a comparison: the pack has a value (`measured`) and at least one other fresh pack has one
 *  (`peers`); else it waits for load or has no pack to compare with. */
export function rating(o: { live: boolean; innerHigh: boolean; outerHigh: boolean; zeroed: boolean; measured?: boolean; peers?: number }): { live: "noFresh" | "inner" | "ok" | "awaiting" | "noPeer" | null; outer: boolean } {
  const settled = !o.zeroed ? null : o.measured === false ? "awaiting" : o.peers === 0 ? "noPeer" : "ok";
  return { live: !o.live ? "noFresh" : o.innerHigh ? "inner" : settled, outer: o.outerHigh };
}

/** Reference voltage that applies to a pack. */
export function refFor(addr: number, point: RefPoint, refs: Refs, pairs: Pair[]): number | undefined {
  if (point === "bus") return refs.bus;
  const pair = pairs.find((p) => p.plus === addr || p.minus === addr);
  return pair ? refs.perPair[pair.plus] : undefined;
}

/** Zero offsets, measurement history and the live (smoothed) inner resistance per pack, with its resolution bound
 *  smoothed the same way (each reading's bound at its own current), so both describe the same readings. */
export function useDiag(scope: string | null, packs: Record<number, PackEntry>, pairs: Pair[]) {
  const { settings, save } = useSettings(scope);
  const raw = settings.diagnosis;
  const [saved, setSaved] = useState<Saved>(() => parseDiag(raw));
  const [inner, setInner] = useState<Record<number, number>>({});
  const [innerBound, setInnerBound] = useState<Record<number, number>>({});
  const seen = useRef<Record<number, number>>({});
  // another installation, or its stored data arrived
  useEffect(() => { setSaved(parseDiag(raw)); }, [raw]);
  useEffect(() => { setInner({}); setInnerBound({}); seen.current = {}; }, [scope]);

  const persist = (s: Saved) => { setSaved(s); save("diagnosis", s); };

  // smooth each new reading into the live inner resistance
  useEffect(() => {
    const next = { ...inner }, nextBound = { ...innerBound };
    let changed = false;
    for (const p of Object.values(packs)) {
      const r = reading(p), off = saved.offsets[p.address];
      if (!r || !off || seen.current[p.address] === p.updated) continue;
      seen.current[p.address] = p.updated;
      const v = innerMilliohm(r, off);
      if (v !== undefined) {
        next[p.address] = smooth(next[p.address], v);
        nextBound[p.address] = smooth(nextBound[p.address], resolutionMilliohm(r.current));
        changed = true;
      }
    }
    if (changed) { setInner(next); setInnerBound(nextBound); }
  }, [packs, saved.offsets]); // eslint-disable-line react-hooks/exhaustive-deps

  /** Zero at rest (`zeroOffsets`): returns the packs left out for old values and whether anything was saved. */
  const zero = (refs: Refs): { old: number[]; saved: boolean } => {
    const now = Date.now();
    const z = zeroOffsets(Object.values(packs), saved.offsets, refs, pairs, now, saved.zeroAt);
    if (!z) return { old: Object.values(packs).filter((p) => p.telemetry).map((p) => p.address).sort((a, b) => a - b), saved: false };
    setInner({}); setInnerBound({}); seen.current = {};
    persist({ ...saved, offsets: z.offsets, zeroAt: now, zeroRefs: refs });
    return { old: z.old, saved: true };
  };

  /** The outer resistance against the reference measured now (`measureRows`); an empty measurement is not saved. */
  const measure = (point: RefPoint, refs: Refs): { old: number[]; saved: boolean } => {
    const now = Date.now();
    const { rows, old } = measureRows(Object.values(packs), saved.offsets, point, refs, pairs, now);
    if (rows) persist({ ...saved, snapshots: [{ at: now, point, refs, rows }, ...saved.snapshots].slice(0, 30) });
    return { old, saved: !!rows };
  };

  const clearHistory = () => persist({ ...saved, snapshots: [] });
  const hasOuter = (point: RefPoint) => Object.values(saved.offsets).some((o) => o.outer?.[point] !== undefined);

  return { ...saved, inner, innerBound, zero, measure, clearHistory, hasOuter };
}
