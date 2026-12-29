/** The load model of the simulated bank: per pack current, cell, pack and port voltage, and what a meter shows at the
 *  bus or at a pair's switch. Voltages follow from the bus: port = bus − outer offset − I·R_outer, pack = port − inner
 *  offset − I·R_inner (charging positive), so `diag/calc.ts` recovers the scenario's resistances within its resolution.
 *  Synthetic values only. */
import type { Status, SystemValues, Telemetry } from "../api";

export type LoadMode = "rest" | "charge" | "discharge";
export interface PackModel {
  address: number; soc: number; cells: number; r_inner_mohm: number; r_outer_mohm: number;
  inner_offset_mv: number; outer_offset_mv: number; share: number;
  /** a current set for this pack alone (A), else its share of the bank's */
  current?: number;
  capacity_ah: number; cycles: number;
}

/** open-circuit voltage of one LFP cell at `soc` % (a smooth synthetic curve, 3.0–3.45 V) */
export const ocv = (soc: number) => 3.0 + 0.0042 * Math.min(100, Math.max(0, soc)) + 0.03 * Math.tanh((soc - 50) / 20);

const round = (v: number, d: number) => Math.round(v * 10 ** d) / 10 ** d;

/** the bank's voltage at the bus: the packs' mean open-circuit voltage, raised while charging */
export function busVoltage(packs: PackModel[], amps: number): number {
  if (!packs.length) return 0;
  const mean = packs.reduce((s, p) => s + ocv(p.soc) * p.cells, 0) / packs.length;
  return mean + amps * 0.0005;
}

/** each pack's current: its own, or its share of the bank's total */
export function currents(packs: PackModel[], total: number): Map<number, number> {
  const sum = packs.filter((p) => p.current === undefined).reduce((s, p) => s + p.share, 0) || 1;
  return new Map(packs.map((p) => [p.address, p.current ?? (total * p.share) / sum]));
}

export function telemetryOf(p: PackModel, amps: number, bus: number, tick: number): Telemetry {
  const port = bus - p.outer_offset_mv / 1000 - (amps * p.r_outer_mohm) / 1000;
  const pack = port - p.inner_offset_mv / 1000 - (amps * p.r_inner_mohm) / 1000;
  const per = pack / p.cells;
  const cell_voltages = Array.from({ length: p.cells }, (_, i) => round(per + Math.sin(i * 1.7 + p.address) * 0.002, 3));
  return {
    address: p.address, cell_voltages, cell_temperatures: [22.1, 22.4, 21.9, 22.6].map((t) => t + (p.address % 3) * 0.3),
    ambient_temperature: 21.5, power_temperature: 24 + Math.abs(amps) / 40, current: round(amps, 2),
    pack_voltage: round(pack, 2), remaining_capacity_ah: round((p.capacity_ah * p.soc) / 100, 2), full_capacity_ah: p.capacity_ah,
    soc: round(p.soc, 1), rated_capacity_ah: p.capacity_ah, cycles: p.cycles, port_voltage: round(port, 2),
    current_offset_ma: 0, idle_current_ma: Math.abs(amps) < 0.5 ? Math.round(amps * 1000) : 0,
    energy_charged_kwh: 400 + p.address * 3 + tick * 0, energy_discharged_kwh: 380 + p.address * 3,
  };
}

export function statusOf(address: number, amps: number, cells: number, balancing = 0): Status {
  const system_status = amps > 0.5 ? 0x02 : amps < -0.5 ? 0x01 : 0x10;
  return { address, cell_limits: Array.from({ length: cells }, () => "normal" as const), events: [0, 0, 0, 0, 0, 0, 0, 0], switch_state: 3, balancing, system_status, alarms: [] };
}

export function systemOf(packs: PackModel[], total: number, bus: number): SystemValues {
  const soc = packs.length ? packs.reduce((s, p) => s + p.soc, 0) / packs.length : 0;
  const cell = bus / (packs[0]?.cells ?? 16);
  return {
    // the master's state word carries the pack status bits (0x02 charging, 0x01 discharging, 0x10 standby)
    state: total > 0.5 ? 0x02 : total < -0.5 ? 0x01 : 0x10, charge_allowed: true, discharge_allowed: true, pack_communication_fault: false,
    voltage: round(bus, 1), current: round(total, 1), soc: Math.round(soc), highest_cell_voltage: round(cell + 0.003, 3), highest_cell_voltage_pack: 0,
    lowest_cell_voltage: round(cell - 0.003, 3), lowest_cell_voltage_pack: packs[packs.length - 1]?.address ?? 0,
    highest_cell_temperature: 23.2, highest_cell_temperature_pack: 0, lowest_cell_temperature: 21.6, lowest_cell_temperature_pack: 0,
    charge_voltage_limit: 56.8, charge_current_limit: 100 * packs.length, discharge_current_limit: 150 * packs.length, discharge_voltage_limit: 48,
    total_capacity_ah: packs.reduce((s, p) => s + p.capacity_ah, 0),
  };
}
