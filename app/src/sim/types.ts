/** The scenario model of the simulated bank (design `docs/superpowers/specs/2026-12-29-simulated-test-environment.md`). */
import type { CclStep, ControlEndpoint, FdLimits, FdSetting, MemoryDiagnosis, MqttSettings } from "../api";

/** One firmware a simulated board runs (`fixtures.ts` maps each to its identity and 0x51 version). */
export type FirmwareId =
  | "oem-16.06.13" | "oem-16.06.12" | "oem-16.06.11" | "oem-16.06.05-sp80" | "oem-16.06.04" | "oem-16.06.03"
  | "oem-unknown" | "oem-9600"
  | "ext-light-1.5.4" | "ext-light-1.5.5" | "ext-light-1.5.6" | "ext-light-1.5.7"
  | "ext-full-1.6.4" | "ext-full-1.6.5" | "ext-full-1.6.6" | "ext-full-1.6.7" | "ext-full-1.6.8"
  | "maint-1.6" | "ext-unlisted" | "ext-old" | "ext-other-format" | "bootloader" | "custom";

export type FlowId =
  | "C1" | "C2" | "C3" | "C4" | "C5" | "C6"
  | "P0" | "P1" | "P2" | "P3" | "P4" | "P5" | "P6" | "P7" | "P8"
  | "F1" | "F2" | "F3" | "F4" | "F5" | "F6" | "F7" | "F8" | "F8b" | "F8c" | "F9" | "F10"
  | "M1" | "M2" | "M3" | "M4" | "D1" | "D2" | "D3" | "D4" | "FD1" | "FD2" | "FD3" | "FD4" | "FD5" | "L1";

export type ParamPreset = "default" | "balance-345" | "invalid-p4-below-p3" | "locked" | "cutoff-off" | "can-locked" | "gates-open";

export interface SimPackSpec {
  /** DIP 0..15; 0 = master */
  address: number;
  bms: string | "blank" | "placeholder"; battery?: string | "blank" | "placeholder";
  firmware: FirmwareId;
  /** master: slaves set by DIP 5–8 */
  dip_slaves?: number;
  /** master with the patch functions */
  marker?: "off" | "on" | "foreign";
  params?: ParamPreset | Partial<Record<number, number>>;
  telemetry?: { soc?: number; r_inner_mohm?: number; r_outer_mohm?: number; inner_offset_mv?: number; outer_offset_mv?: number; share?: number };
  fd?: { setting: FdSetting; limits?: Partial<FdLimits> };
  memory?: Partial<MemoryDiagnosis>; ccl?: CclStep;
  /** flaky: every third request times out */
  answers?: "ok" | "silent" | "slow" | "flaky";
  state?: "app" | "bootloader";
  /** what a custom image makes this board report after a flash */
  custom_reports?: FirmwareId;
}

export interface ScenarioInstallation {
  id: string; name: string; endpoints: string[]; control: ControlEndpoint | null;
  master_serial?: string | null; wiring?: unknown; packs?: unknown; pairs?: unknown;
  /** stored String 2 per place (bank and target checks) */
  boards?: Record<number, string>;
  /** stored parameter states */
  snapshots?: Record<number, "same" | "older">;
  marker_last_on?: boolean; expected_slaves?: number | null;
  pending?: { pack: number; release: string; bms_serial: string | null }[];
  /** other installations (foreign boards) */
  others?: { id: string; name: string; boards: Record<number, string> }[];
}

export type ScenarioConnection =
  | { source: "bus"; kind: "serial" | "tcp"; target: string; bus: "pack" | "can" }
  | { source: "mqtt"; broker: MqttSettings };

export interface Scenario {
  id: string; title: { de: string; en: string }; summary: { de: string; en: string };
  /** what the sidebar is preset to (the user can still change it) */
  connection: ScenarioConnection;
  /** endpoints that exist: USB ports listed by `list_ports`, TCP addresses that answer (192.0.2.x only) */
  ports: { key: string; bus: "pack" | "can"; reaches: "bank" | "bench" | "none" }[];
  /** null: „Nur ansehen“ */
  installation: ScenarioInstallation | null;
  /** boards on a separate bench port (`reaches: "bench"`) */
  bench?: SimPackSpec[];
  packs: SimPackSpec[];
  /** the same grammar as `&fault=` */
  faults?: string[];
  /** the master polls its slaves (the pack bus is not quiet) */
  polling?: boolean;
  /** what the harness runs on it */
  flows: FlowId[];
  /** pending bootloader records not bound to the installation (a bench port; pack 255: a recovery's) */
  pending?: { endpoint: string; pack: number; release: string; bms_serial: string | null }[];
  /** pack addresses that intentionally share a String 2 */
  duplicates?: number[];
}
