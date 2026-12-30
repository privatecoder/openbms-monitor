import { effectiveCurrent, packState, type PackState, type SystemValues, type Telemetry } from "./api";

/** Where the dashboard's bank totals come from: the master's system values (itself and the slaves it polls, or only
 *  its own pack while halted), the sum of the packs with a fresh answer (`fresh` of `of` listed), or nothing yet. */
export type TotalsSource = { kind: "master" } | { kind: "sum"; fresh: number; of: number } | { kind: "none" };

export interface BankTotals { voltage: number; current: number; soc: number; fullAh: number; remainAh: number; source: TotalsSource }

/** What the master's system values cover: itself and the slaves it polls now, addresses 00…N (its profile's slave
 *  count N). `master`: its marker is on, only its own pack, whatever is monitored; `whole`: every monitored address is
 *  among 00…N; `part`: some monitored pack is outside (`of`: the packs seen in all). null while the coverage is not
 *  known: the label then claims none and counts no packs. */
export function masterScope(profile: { slaves: number | null; marker: string | null } | null, monitored: number[]): { kind: "master" | "whole" | "part"; count: number; of: number } | null {
  if (!profile) return null;
  if (profile.marker === "on") return { kind: "master", count: 1, of: 1 };
  if (profile.slaves === null) return null;
  const n = profile.slaves;
  const outside = monitored.filter((a) => a > n).length;
  return { kind: outside ? "part" : "whole", count: n + 1, of: n + 1 + outside };
}

/** Voltage, current and SOC of the bank: the master's when fresh, else from the fresh packs (RS485-1/2 has no system
 *  values). Without any sample every value is NaN (shown as „–“), never a sum of nothing that reads as 0 A. */
export function bankTotals(live: Telemetry[], listed: number, s: SystemValues | null): BankTotals {
  const fullAh = live.reduce((x, t) => x + t.full_capacity_ah, 0);
  const remainAh = live.reduce((x, t) => x + t.remaining_capacity_ah, 0);
  if (s) return { voltage: s.voltage, current: s.current, soc: s.soc, fullAh, remainAh, source: { kind: "master" } };
  if (!live.length) return { voltage: NaN, current: NaN, soc: NaN, fullAh, remainAh, source: { kind: "none" } };
  return {
    voltage: live.reduce((x, t) => x + t.pack_voltage, 0) / live.length,
    current: live.reduce((x, t) => x + effectiveCurrent(t), 0),
    soc: fullAh ? (remainAh / fullAh) * 100 : NaN,
    fullAh, remainAh,
    source: { kind: "sum", fresh: live.length, of: listed },
  };
}

/** Whether the fresh packs (`live`, by address) are the bank the master's limits are for: every listed pack answered,
 *  and when the master's profile tells its slave count (`expected` = count + 1) the listed and fresh addresses are
 *  exactly the ones it polls, 00 and its slaves 01…N: an extra, a missing or a substituted address is not its bank.
 *  Without that count, their full capacities must add up to the master's total (within 3 %; a heuristic). A selection
 *  of one address under a master of several packs does not cover the bank, so their cell limits are not compared. */
export function coversBank(live: { address: number; telemetry: Telemetry }[], listed: number[], s: SystemValues, expected?: number | null): boolean {
  if (!live.length || listed.some((a) => !live.some((p) => p.address === a))) return false;
  if (expected != null) {
    const roster = Array.from({ length: expected }, (_, a) => a);
    const same = (xs: number[]) => xs.length === roster.length && roster.every((a) => xs.includes(a));
    return same(listed) && same(live.map((p) => p.address));
  }
  if (!(s.total_capacity_ah > 0)) return false;
  const sum = live.reduce((x, p) => x + p.telemetry.full_capacity_ah, 0);
  return Math.abs(sum - s.total_capacity_ah) <= s.total_capacity_ah * 0.03;
}

/** A group's totals (the heading of a group of packs): SOC from the summed capacities, current and power summed, the
 *  spread of all its cells (mV); NaN or null without a fresh pack. */
export function groupTotals(live: Telemetry[]): { soc: number; current: number; power: number; spread: number | null } {
  const full = live.reduce((x, tm) => x + tm.full_capacity_ah, 0);
  const cells = live.flatMap((tm) => tm.cell_voltages);
  return {
    soc: full ? (live.reduce((x, tm) => x + tm.remaining_capacity_ah, 0) / full) * 100 : NaN,
    current: live.reduce((x, tm) => x + effectiveCurrent(tm), 0),
    power: live.reduce((x, tm) => x + effectiveCurrent(tm) * tm.pack_voltage, 0),
    spread: cells.length ? (Math.max(...cells) - Math.min(...cells)) * 1000 : null,
  };
}

/** The bank's state: the master's when its values are fresh, else from the summed current of the fresh packs. */
export function bankState(s: SystemValues | null, current: number, anyFresh: boolean): PackState {
  return s ? packState(s.state) : current >= 1 ? "charging" : current <= -0.8 ? "discharging" : anyFresh ? "standby" : "unknown";
}
