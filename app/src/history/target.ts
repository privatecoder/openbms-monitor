import type { Bus, HistorySettings, HistoryStatus, Source } from "../api";

/** What the recording takes of one installation: every pack (also ones found later), a selection, or no packs (then
 *  only the enabled and available master values, otherwise nothing). Stored per installation in the recording settings (`history.rs`, `Target`), the master's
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

/** Switch packs of the selection on or off. A selection stays a selection: deselecting the last one leaves no packs
 *  (then only the enabled and available master values), never „all“ again. From „all“ the known packs are the start. */
export function toggled(current: number[] | null, known: number[], list: number[], on: boolean): number[] {
  const base = new Set(current ?? known);
  list.forEach((a) => (on ? base.add(a) : base.delete(a)));
  return [...base].sort((a, b) => a - b);
}

/** A selection that matches none of the packs polled now: recording looks active but takes no pack. */
export const matchesNone = (packs: number[] | null, polled: number[]) => packs !== null && packs.length > 0 && polled.length > 0 && !packs.some((a) => polled.includes(a));

/** Nothing at all is recorded: no pack chosen and no master values (off, or not on this bus). */
export const recordsNothing = (packs: number[] | null, system: boolean) => packs !== null && packs.length === 0 && !system;

/** Whether the active source delivers the master's values: the RS485 connection on the CAN socket bus does, RS485-1/2
 *  does not; the add-on's feed by the bus its meta names ("uart1": the CAN socket, "uart0": RS485-1/2). null: not known
 *  (a feed whose meta has not come yet or names no bus). */
export function systemCapability(source: Source | null, bus: Bus, feedBus: string | null | undefined): boolean | null {
  if (source === "mqtt") return feedBus === "uart1" ? true : feedBus === "uart0" ? false : null;
  return bus === "can";
}

/** What this connection saved for installation `site`: the packs with a row that answer now (`answering`), those with
 *  a row that are silent now, those chosen and polled without one yet (silent or not due), and the master's values:
 *  saved, or chosen (`system`: recorded here and delivered by the source) without a row yet. Null when the status is
 *  of another installation's connection (or none). */
export function savedHere(s: HistoryStatus, site: string | null, target: number[] | null, polled: number[], answering: number[] = polled, system = false): { saved: number[]; silent: number[]; waiting: number[]; system: boolean; systemWaiting: boolean } | null {
  if (!site || s.last_site !== site) return null;
  const all = s.saved_packs ?? [];
  const wanted = polled.filter((a) => target === null || target.includes(a));
  return {
    saved: all.filter((a) => answering.includes(a)), silent: all.filter((a) => !answering.includes(a)),
    waiting: wanted.filter((a) => !all.includes(a)), system: !!s.saved_system, systemWaiting: system && !s.saved_system,
  };
}

/** A reconnect or add-on reboot starts a new recorder even for the same installation. */
export function currentRecording(status: HistoryStatus | null, gen: number): HistoryStatus | null {
  return status?.recorder_gen === gen ? status : null;
}

/** The post-flash check's line on the recording since this connection began: still loading, off, connected for
 *  another installation, set to record nothing here, waiting for its first row, or the time of that first row (the
 *  recorder's own, kept across leaving the view). `systemAvailable`: the source's master values (`systemCapability`). */
export type RecSince = "loading" | "off" | "other" | "nothing" | "waiting" | { first: number };
export function recordingSince(s: HistoryStatus | null, site: string, connected: boolean, systemAvailable: boolean | null): RecSince {
  if (!s) return "loading";
  if (!s.settings.enabled) return "off";
  if (!connected) return "waiting";
  if (s.last_site !== site) return "other";
  if (recordsNothing(targetOf(s.settings, site), systemOf(s.settings, site) && systemAvailable !== false)) return "nothing";
  return s.first_row != null ? { first: s.first_row } : "waiting";
}
