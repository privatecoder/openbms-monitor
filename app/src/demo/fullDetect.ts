import type { FdLimits, FdPolicy, FdRead, FdSaved, FdSetting, PackIdentity, SnapshotRead, SocExt, SocSnapshot } from "../api";
import { check, effectiveFor } from "../fullDetect";

/** The browser preview's synthetic mixed bank for the full detection (nothing stored, nothing sent): 00 Full 1.6.8 in
 *  Monitor, 01 Full 1.6.8 in Active, 02 Light 1.5.7 (live diagnosis only, raw Event6 bit 7 set), 03 Full 1.6.7, 04 an
 *  original, 05 Full 1.6.8 with a suspended Active, 06 Full 1.6.8 with a Monitor the parameters do not allow. */
const FULL: PackIdentity = { version: "EMU1101-EXT Full 1.6.8", build_id: "dfec541bb319d039", read_caps: 0x7f, flags: 0xfe };
const LIGHT: PackIdentity = { version: "EMU1101-EXT Light 1.5.7", build_id: "b0b2891622f8db39", read_caps: 0x2f, flags: 0x3a };
const FULL7: PackIdentity = { version: "EMU1101-EXT Full 1.6.7", build_id: "f445666c205184a8", read_caps: 0x1f, flags: 0xfe };
const BASE: FdLimits = { cells: 16, p80: 96, p2_mv: 3000, p3_mv: 3100, p4_mv: 3650, p14_cv: 5760 };

const IDS: Record<number, PackIdentity> = { 0: FULL, 1: FULL, 2: LIGHT, 3: FULL7, 5: FULL, 6: FULL };
const LIMITS: Record<number, FdLimits> = { 5: { ...BASE, p14_cv: 5740 }, 6: { ...BASE, p4_mv: 3550 } };
const STORED = new Map<number, FdSetting>([
  [0, { mode: "monitor", threshold_mv: 3550, spread_mv: 30 }],
  [1, { mode: "active", threshold_mv: 3520, spread_mv: 20 }],
  [5, { mode: "active", threshold_mv: 3590, spread_mv: 30 }],
  [6, { mode: "monitor", threshold_mv: 3550, spread_mv: 30 }],
]);

/** The read capabilities a demo pack reports (null: no EXT identity). */
export const demoCaps = (address: number): number | null => IDS[address]?.read_caps ?? null;

const limitsOf = (a: number) => LIMITS[a] ?? BASE;
const policyOf = (a: number): FdPolicy => {
  const s = STORED.get(a) ?? { mode: "oem", threshold_mv: 0, spread_mv: 0 };
  return { setting: s, effective: effectiveFor(s, limitsOf(a)) };
};
const noCap = () => { throw JSON.stringify({ kind: "uart1", error: "fd-no-cap" }); };

const snap = (o: Partial<SocSnapshot>, ext: Partial<SocExt> | null): SocSnapshot => ({
  status: 0, native_flags: 0, event6_raw: 0, event1: 0, event2: 0, soc_tenths: 990, current_ca: 150, pack_cv: 5685, cell_max_mv: 3556,
  cell_min_mv: 3548, native_target_cv: 5600, soc_rounded: 99, native_validity: 31, native_low: 31, native_high: 1801, ext_unexpected: false,
  ...o, ext: ext && { high: 0, low: 0, extra_wait: 0, candidate: 0, blocker: 0, mode: 0, ...ext },
});

/** The measured part per pack, and the EXT tail of a running Monitor/Active evaluation. */
const MEASURED: Record<number, Partial<SocSnapshot>> = {
  // 56.85 V over the 56.80 V target
  0: { soc_tenths: 992 },
  // the voltage held, +0.50 A
  1: { soc_tenths: 999, soc_rounded: 100, current_ca: 50, pack_cv: 5640, cell_max_mv: 3529, cell_min_mv: 3518 },
  // Light: native values only, raw Event6 bit 7 set
  2: { soc_tenths: 990, event6_raw: 0x80, native_low: 24, native_high: 1801 },
  5: {},
  6: { soc_tenths: 1000, soc_rounded: 100, native_flags: 0x02 },
};
const RUNNING: Record<number, Partial<SocExt>> = { 0: { high: 1432, low: 31, blocker: 5 }, 1: { high: 1801, low: 24, blocker: 6 } };
const MODE: Record<FdPolicy["effective"], number> = { oem: 0, monitor: 1, active: 2, suspended: 3 };

/** The evaluation follows the stored setting like the firmware's next pass: OEM zeroes the tail, suspended blocks on the
 *  inputs, Monitor/Active run (a pack without a running scenario: both dwells mature, the native side decides). */
function snapshotOf(address: number): SocSnapshot {
  const id = IDS[address];
  if (!(id.read_caps & 0x40)) return snap(MEASURED[address] ?? {}, null);
  const policy = policyOf(address);
  const mode = MODE[policy.effective];
  const base = snap(MEASURED[address] ?? {}, null);
  if (mode === 0 || mode === 3) return snap(MEASURED[address] ?? {}, mode === 0 ? { mode } : { blocker: 1, mode });
  // the firmware's order on the synthetic readings: the spread limit, then the voltage target, then the dwells
  const s = policy.setting;
  const spread = base.cell_max_mv - base.cell_min_mv;
  const target = limitsOf(address).cells * Math.floor(s.threshold_mv / 10);
  const tail: Partial<SocExt> = s.spread_mv > 0 && spread > s.spread_mv ? { high: 0, low: 0, blocker: 2 }
    : base.pack_cv < target ? { high: 0, low: base.current_ca < 300 ? 31 : 0, blocker: 5 }
    : { high: 1801, low: 31, blocker: 7, ...RUNNING[address] };
  return snap(MEASURED[address] ?? {}, { ...tail, mode });
}

export const demoFd = {
  async snapshot(address: number, detail: boolean): Promise<SnapshotRead> {
    const id = IDS[address];
    if (!id || !(id.read_caps & 0x20)) return noCap();
    const policy = id.read_caps & 0x40 ? policyOf(address) : null;
    const at = Date.now();
    return { address, gen: 0, at_ms: at, identity: id, snapshot: snapshotOf(address), policy: detail ? policy : null, limits: detail ? limitsOf(address) : null, detail_at_ms: detail ? at : null };
  },
  async read(address: number): Promise<FdRead> {
    const id = IDS[address];
    if (!id || !(id.read_caps & 0x40)) return noCap();
    const policy = policyOf(address);
    return {
      address, gen: 0, channel: "uart1", identity: id, policy, serial: `DEMO-${String(address).padStart(2, "0")}`, limits: limitsOf(address),
      group0: 0xff, violations: check(policy.setting, limitsOf(address)),
    };
  },
  async write(address: number, setting: FdSetting): Promise<FdSaved> {
    const id = IDS[address];
    if (!id || !(id.read_caps & 0x40)) return noCap();
    const v = check(setting, limitsOf(address));
    if (v.length) throw JSON.stringify({ kind: "uart1", error: "fd-invalid", now: null, violations: v });
    STORED.set(address, setting);
    return { address, gen: 0, policy: policyOf(address), serial: `DEMO-${String(address).padStart(2, "0")}` };
  },
};
