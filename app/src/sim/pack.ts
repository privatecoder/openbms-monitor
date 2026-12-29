/** One simulated board: its firmware, String 1/2, the 87 parameter raws and 8 switch bytes, marker, DIP slaves, load
 *  model, full detection setting and the answer behaviour. */
import type { CclStep, DeviceInfo, FdSetting } from "../api";
import type { Parameters } from "../params";
import { DEMO_PARAMS } from "../demo/synthetic";
import { KEYS, UNITS } from "../params";
import { fromRaw, toRaw } from "../paramWrite";
import { buildOf, version51 } from "./fixtures";
import type { PackModel } from "./telemetry";
import type { FirmwareId, ParamPreset, SimPackSpec } from "./types";

/** Group0 of the default block: write and start gate, power lock, extended off set; bit 5 set (no pack lock: the
 *  image reads bit 5 at 0 as a stored lock); hard stop inherited */
export const G0_DEFAULT = 0xbf;
const SWITCHES = [G0_DEFAULT, 0xdf, 0xff, 0x3f, 0xbf, 0x9f, 0xbf, 0x1f];
/** P4 (index 4) below P3 (index 3) breaks the firmware's order rule */
const PRESET_RAWS: Partial<Record<ParamPreset, Record<number, number>>> = {
  "balance-345": { 8: 3.45 },
  "invalid-p4-below-p3": { 4: 3.05 },
};
const PRESET_G0: Partial<Record<ParamPreset, number>> = {
  locked: G0_DEFAULT & ~0x20, "cutoff-off": G0_DEFAULT & ~0x10, "can-locked": G0_DEFAULT & ~0x01, "gates-open": G0_DEFAULT | 0x05,
};

export type PackState = "app" | "bootloader" | "restarting" | "off";

export class SimPack {
  address: number;
  firmware: FirmwareId;
  bms: string | null; battery: string | null;
  /** the factory placeholder in String 1/2 */
  placeholder: { bms: boolean; battery: boolean };
  raws: number[]; switches: number[];
  name = "1101-SP75";
  can_protocol = "CAN:PNG_DYE_Luxp_TBB";
  clock_offset_ms = -192_000;
  marker: "off" | "on" | "foreign";
  dip_slaves: number;
  /** slaves the master polls now (the halt sets 0) */
  slaves: number;
  model: PackModel;
  fd: FdSetting;
  ccl: CclStep;
  answers: "ok" | "silent" | "slow" | "flaky";
  state: PackState;
  custom_reports?: FirmwareId;
  /** requests counted for `flaky` */
  asked = 0;

  constructor(s: SimPackSpec) {
    this.address = s.address;
    this.firmware = s.state === "bootloader" ? "bootloader" : s.firmware;
    const real = (v: string | undefined) => (v === undefined || v === "blank" || v === "placeholder" ? null : v);
    this.bms = real(s.bms);
    this.battery = s.battery === undefined ? `SIM-BAT-${String(s.address + 1).padStart(4, "0")}` : real(s.battery);
    this.placeholder = { bms: s.bms === "placeholder", battery: s.battery === "placeholder" };
    const preset = typeof s.params === "string" ? s.params : "default";
    // P14 (pack overvoltage protection) at 57.6 V: the preview's 56.0 V would leave no full detection threshold valid
    const values = DEMO_PARAMS.map((v, i) => PRESET_RAWS[preset]?.[i] ?? (i === 14 ? 57.6 : v));
    this.raws = values.map((v, i) => toRaw(i, v));
    if (s.params && typeof s.params === "object") for (const [i, raw] of Object.entries(s.params)) if (raw !== undefined) this.raws[Number(i)] = raw;
    this.switches = [...SWITCHES];
    this.switches[0] = PRESET_G0[preset] ?? G0_DEFAULT;
    this.marker = s.marker ?? "off";
    this.dip_slaves = s.dip_slaves ?? 0;
    this.slaves = this.marker === "on" ? 0 : this.dip_slaves;
    const t = s.telemetry ?? {};
    this.model = {
      address: s.address, soc: t.soc ?? 55 + (s.address % 4) * 2, cells: 16, r_inner_mohm: t.r_inner_mohm ?? 1.6 + (s.address % 3) * 0.2,
      r_outer_mohm: t.r_outer_mohm ?? 0.8 + (s.address % 2) * 0.2, inner_offset_mv: t.inner_offset_mv ?? 30 + s.address * 2,
      outer_offset_mv: t.outer_offset_mv ?? 5 + s.address, share: t.share ?? 1, capacity_ah: 280, cycles: 120 + s.address,
    };
    this.fd = s.fd?.setting ?? { mode: "monitor", threshold_mv: 3450, spread_mv: 0 };
    this.ccl = s.ccl ?? { down: 5, up: 10, min: 1, max: 20 };
    this.answers = s.answers ?? "ok";
    this.state = s.state === "bootloader" ? "bootloader" : "app";
    this.custom_reports = s.custom_reports;
  }

  /** the build with the patch functions this board runs (null: an original or none) */
  get build() { return this.state === "app" ? buildOf(this.firmware) : null; }
  get group0() { return this.switches[0]; }

  device(): DeviceInfo | null {
    const v = this.state === "app" ? version51(this.firmware) : null;
    return v ? { device_name: this.name, firmware_version: v, can_protocol: this.can_protocol } : null;
  }

  parameters(): Parameters {
    return {
      address: this.address, device_name: this.name, function_switches: [...this.switches],
      // raws are kept signed (as `toRaw` gives them); the wire carries them as 16-bit words
      parameters: this.raws.map((raw, index) => ({ index, key: KEYS[index], raw: raw < 0 ? raw + 0x10000 : raw, value: fromRaw(index, raw), unit: UNITS[index] })),
    };
  }
}
