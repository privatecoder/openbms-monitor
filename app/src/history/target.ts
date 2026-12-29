import type { HistorySettings } from "../api";

/** What the recording takes of one installation: every pack (also ones found later), a selection, or no pack (only
 *  the master's values). Stored per installation in the recording settings (`history.rs`, `Target`). */
export type RecMode = "all" | "pick" | "system";

/** The installation's target: null = every pack; a list = only these (empty: none). */
export const targetOf = (s: HistorySettings, site: string | null): number[] | null =>
  (site ? s.targets?.[site]?.packs : null) ?? null;

export const modeOf = (packs: number[] | null): RecMode => (packs === null ? "all" : packs.length ? "pick" : "system");

/** The settings with `site`'s target replaced; the other installations' stay as they are. */
export function withTarget(s: HistorySettings, site: string, packs: number[] | null): HistorySettings {
  const targets = { ...(s.targets ?? {}) };
  if (packs === null) delete targets[site];
  else targets[site] = { packs: [...new Set(packs)].sort((a, b) => a - b) };
  return { ...s, targets };
}

/** Switch packs of the selection on or off. A selection stays a selection: deselecting the last one leaves none
 *  (only the master), never „all“ again. From „all“ the known packs are the start. */
export function toggled(current: number[] | null, known: number[], list: number[], on: boolean): number[] {
  const base = new Set(current ?? known);
  list.forEach((a) => (on ? base.add(a) : base.delete(a)));
  return [...base].sort((a, b) => a - b);
}

/** A selection that matches none of the packs answering now: recording looks active but takes no pack. */
export const matchesNone = (packs: number[] | null, live: number[]) => packs !== null && packs.length > 0 && live.length > 0 && !packs.some((a) => live.includes(a));

/** Nothing at all is recorded: no pack chosen and no master values (off, or not on this bus). */
export const recordsNothing = (packs: number[] | null, system: boolean) => packs !== null && packs.length === 0 && !system;
