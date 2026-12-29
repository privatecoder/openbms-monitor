/** Helpers for the scenario catalog: neutral port names, documentation addresses (192.0.2.x), synthetic serials. */
import type { FirmwareId, Scenario, ScenarioConnection, ScenarioInstallation, SimPackSpec } from "../types";

export const RS = "/dev/cu.sim-rs485";
export const CANUSB = "/dev/cu.sim-can";
export const BENCH = "/dev/cu.sim-bench";
export const GW_CAN = "192.0.2.10:4196";
export const GW_RS = "192.0.2.11:4196";
export const BROKER = "192.0.2.20";

export const K = { rs: `serial:${RS}`, canUsb: `serial:${CANUSB}`, bench: `serial:${BENCH}`, gwCan: `tcp:${GW_CAN}`, gwRs: `tcp:${GW_RS}`, mqtt: `tcp:${BROKER}:1883` };

export const serial = (a: number) => `SIM-BMS-${String(a + 1).padStart(4, "0")}`;
export const pack = (address: number, firmware: FirmwareId, more: Partial<SimPackSpec> = {}): SimPackSpec => ({ address, bms: serial(address), firmware, ...more });
/** a bank of `n` packs with the same firmware; the master polls its slaves (DIP 5–8) unless `quiet` */
export const bankOf = (n: number, firmware: FirmwareId, o: { quiet?: boolean } = {}): SimPackSpec[] =>
  Array.from({ length: n }, (_, a) => pack(a, firmware, a === 0 ? { dip_slaves: o.quiet ? 0 : n - 1 } : {}));

export const viaRs: ScenarioConnection = { source: "bus", kind: "serial", target: RS, bus: "pack" };
export const viaCan: ScenarioConnection = { source: "bus", kind: "tcp", target: GW_CAN, bus: "can" };

/** the ports of a scenario: RS485-1/2 over USB, the CAN socket over a gateway, a bench port */
export const PORTS = {
  rs: { key: K.rs, bus: "pack" as const, reaches: "bank" as const },
  gwCan: { key: K.gwCan, bus: "can" as const, reaches: "bank" as const },
  bench: { key: K.bench, bus: "pack" as const, reaches: "bench" as const },
  empty: { key: K.canUsb, bus: "can" as const, reaches: "none" as const },
};

/** an installation with its stored ports; `boards` default to every pack's String 2 at its place */
export function inst(id: string, name: string, packs: SimPackSpec[], o: Partial<ScenarioInstallation> & { can?: boolean; rs?: boolean } = {}): ScenarioInstallation {
  const { can = false, rs = true, ...rest } = o;
  const boards = Object.fromEntries(packs.filter((p) => p.bms !== "blank" && p.bms !== "placeholder").map((p) => [p.address, p.bms]));
  return {
    id, name, endpoints: [...(can ? [K.gwCan] : []), ...(rs ? [K.rs] : [])], control: can ? { kind: "tcp", addr: GW_CAN } : null,
    master_serial: packs[0]?.bms && packs[0].bms !== "blank" ? packs[0].bms : null, boards, wiring: { inverter: "can" }, ...rest,
  };
}

export const sc = (s: Scenario): Scenario => s;
