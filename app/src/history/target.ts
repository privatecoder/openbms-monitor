import type { HistorySettings, HistoryStatus } from "../api";

/** What the recording takes of one installation: every pack (also ones found later), a selection, or no pack (only
 *  the master's values). Stored per installation in the recording settings (`history.rs`, `Target`), the master's
 *  values with it. */
export type RecMode = "all" | "pick" | "system";

/** The installation's target: null = every pack; a list = only these (empty: none). */
export const targetOf = (s: HistorySettings, site: string | null): number[] | null =>
  (site ? s.targets?.[site]?.packs : null) ?? null;

/** Whether the installation records the master's values: its own choice, else the global default. */
export const systemOf = (s: HistorySettings, site: string | null): boolean =>
  (site ? s.targets?.[site]?.system : null) ?? s.system;

/** The mode from both: no pack and no master values is a selection of none (shown with its warning), never „only the
 *  master“. */
export const modeOf = (packs: number[] | null, system = true): RecMode =>
  packs === null ? "all" : packs.length || !system ? "pick" : "system";

/** The settings with `site`'s target replaced (`system` undefined: its master choice stays); the other installations'
 *  stay as they are. */
export function withTarget(s: HistorySettings, site: string, packs: number[] | null, system?: boolean): HistorySettings {
  const targets = { ...(s.targets ?? {}) };
  const sys = system ?? targets[site]?.system ?? null;
  if (packs === null && sys === null) delete targets[site];
  else targets[site] = { packs: packs === null ? null : [...new Set(packs)].sort((a, b) => a - b), ...(sys === null ? {} : { system: sys }) };
  return { ...s, targets };
}

/** Switch packs of the selection on or off. A selection stays a selection: deselecting the last one leaves none
 *  (only the master), never „all“ again. From „all“ the known packs are the start. */
export function toggled(current: number[] | null, known: number[], list: number[], on: boolean): number[] {
  const base = new Set(current ?? known);
  list.forEach((a) => (on ? base.add(a) : base.delete(a)));
  return [...base].sort((a, b) => a - b);
}

/** A selection that matches none of the packs polled now: recording looks active but takes no pack. */
export const matchesNone = (packs: number[] | null, polled: number[]) => packs !== null && packs.length > 0 && polled.length > 0 && !packs.some((a) => polled.includes(a));

/** Nothing at all is recorded: no pack chosen and no master values (off, or not on this bus). */
export const recordsNothing = (packs: number[] | null, system: boolean) => packs !== null && packs.length === 0 && !system;

/** What this connection saved for installation `site`: the packs with a row and those chosen and polled without one
 *  yet (silent or not due). Null when the status is of another installation's connection (or none). */
export function savedHere(s: HistoryStatus, site: string | null, target: number[] | null, polled: number[]): { saved: number[]; waiting: number[]; system: boolean } | null {
  if (!site || s.last_site !== site) return null;
  const saved = s.saved_packs ?? [];
  const wanted = polled.filter((a) => target === null || target.includes(a));
  return { saved, waiting: wanted.filter((a) => !saved.includes(a)), system: !!s.saved_system };
}
