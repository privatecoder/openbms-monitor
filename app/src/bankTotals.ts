import { effectiveCurrent, type SystemValues, type Telemetry } from "./api";

/** Where the dashboard's bank totals come from: the master's system values (the whole bank), the sum of the packs
 *  with a fresh answer (`fresh` of `of` listed), or nothing yet. */
export type TotalsSource = { kind: "master" } | { kind: "sum"; fresh: number; of: number } | { kind: "none" };

export interface BankTotals { voltage: number; current: number; soc: number; fullAh: number; remainAh: number; source: TotalsSource }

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

/** Whether the fresh packs are the bank the master's limits are for: every listed pack answered and their full
 *  capacities add up to the master's total (within 3 %). A selection of one address under a master of several
 *  packs does not, so their cell limits are not compared with the bank's. */
export function coversBank(live: Telemetry[], listed: number, s: SystemValues): boolean {
  if (!live.length || live.length < listed || !(s.total_capacity_ah > 0)) return false;
  const sum = live.reduce((x, t) => x + t.full_capacity_ah, 0);
  return Math.abs(sum - s.total_capacity_ah) <= s.total_capacity_ah * 0.03;
}
