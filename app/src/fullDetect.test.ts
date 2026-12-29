import { describe, expect, it } from "vitest";
import VECTORS from "./generated/fulldetect.vectors.json";
import type { FdLimits, FdPolicy, FdRead, FdSetting } from "./api";
import { FD_SPREADS, FD_THRESHOLDS, accept, check, effectiveFor, effectiveView, fdKey, fdRevision, localCvlDv, offerOf, packCv, sameSetting, settingOf, validSetting, validate, violationText } from "./fullDetect";

const BASE: FdLimits = { cells: 16, p80: 96, p2_mv: 3000, p3_mv: 3100, p4_mv: 3650, p14_cv: 5760 };
const read = (o: Partial<FdRead> = {}): FdRead => ({
  address: 1, gen: 4, channel: "uart1", identity: { version: "EMU1101-EXT Full 1.6.8", build_id: "dfec541bb319d039", read_caps: 0x7f, flags: 0xfe },
  policy: { setting: { mode: "oem", threshold_mv: 0, spread_mv: 0 }, effective: "oem" }, serial: "SYN-1", limits: BASE, group0: 0xff, violations: [], ...o,
});

describe("the full detection rules match the Rust ones", () => {
  it("reproduces the shared vectors: settings, CVL, violations, effective states", () => {
    for (const s of VECTORS.settings) expect(validSetting(s as FdSetting), JSON.stringify(s)).toBe(s.ok);
    for (const [p14, cvl] of VECTORS.cvl) expect(localCvlDv(p14)).toBe(cvl);
    expect(VECTORS.limits.length).toBeGreaterThan(50);
    for (const c of VECTORS.limits) {
      expect(check(c.setting as FdSetting, c.limits), JSON.stringify(c)).toEqual(c.violations);
      expect(effectiveFor(c.setting as FdSetting, c.limits)).toBe(c.effective);
    }
  });
  it("names the requirement's 16S examples at P14 57.60 V", () => {
    for (const [mv, cv] of [[3510, 5616], [3520, 5632], [3550, 5680], [3570, 5712], [3590, 5744]]) {
      expect(packCv(16, mv)).toBe(cv);
      expect(check(settingOf("active", mv, 0), BASE)).toEqual([]);
    }
    expect(FD_THRESHOLDS[0]).toBe(3510);
    expect(FD_THRESHOLDS.at(-1)).toBe(3590);
    expect(FD_THRESHOLDS).not.toContain(3600);
    expect(FD_SPREADS).toEqual(Array.from({ length: 101 }, (_, i) => i));
  });
  it("takes only valid settings, OEM only with 0/0", () => {
    for (const ok of [settingOf("oem", 3550, 30), settingOf("monitor", 3510, 0), settingOf("active", 3590, 100), settingOf("monitor", 3550, 1)]) expect(validSetting(ok)).toBe(true);
    expect(settingOf("oem", 3550, 30)).toEqual({ mode: "oem", threshold_mv: 0, spread_mv: 0 });
    for (const bad of [settingOf("monitor", 3500, 0), settingOf("monitor", 3600, 0), settingOf("active", 3555, 0), settingOf("active", 3550, 101),
      settingOf("active", 3550.5, 0), { mode: "oem", threshold_mv: 3550, spread_mv: 0 } as FdSetting]) expect(validSetting(bad), JSON.stringify(bad)).toBe(false);
  });
});

describe("the client check", () => {
  it("is never ok for Monitor or Active without a fresh read of this link, always ok for OEM", () => {
    const a = settingOf("active", 3550, 30);
    expect(validate(a, read(), 4)).toEqual({ state: "ok" });
    expect(validate(a, null, 4)).toEqual({ state: "unknown", why: "stale" });
    expect(validate(a, read(), 5)).toEqual({ state: "unknown", why: "stale" });
    expect(validate(a, read({ limits: null }), 4)).toEqual({ state: "unknown", why: "no-limits" });
    expect(validate(a, read({ limits: { ...BASE, p14_cv: 5684 } }), 4)).toEqual({ state: "invalid", violations: [{ id: "not-below-cvl", pack_cv: 5680, cvl_dv: 568 }] });
    const oem = settingOf("oem", 0, 0);
    for (const r of [null, read({ limits: null }), read({ limits: { ...BASE, p4_mv: 3000, cells: 3 } })]) expect(validate(oem, r, 4)).toEqual({ state: "ok" });
  });
  it("names each condition with its numbers", () => {
    const t = (k: string, o?: Record<string, unknown>) => `${k} ${JSON.stringify(o)}`;
    const n = (x: number, d: number) => x.toFixed(d);
    expect(violationText(t, { id: "not-below-cvl", pack_cv: 5680, cvl_dv: 568 }, 16, n)).toBe('fd.v.cvl {"n":16,"pack":"56.80 V","cvl":"56.80 V"}');
    expect(violationText(t, { id: "not-below-p4", mv: 3550, p4: 3550 }, 16, n)).toBe('fd.v.p4 {"mv":"3.550 V","p4":"3.550 V"}');
    expect(violationText(t, { id: "cells", n: 17 }, 17, n)).toBe('fd.v.cells {"n":17}');
  });
});

describe("stored and effective", () => {
  const p = (mode: FdSetting["mode"], effective: FdPolicy["effective"]): FdPolicy => ({ setting: settingOf(mode, 3550, 30), effective });
  it("never shows a suspended Active or a Monitor taken as OEM as plain OEM", () => {
    expect(effectiveView(p("active", "suspended"))).toEqual({ key: "fd.eff.suspended", tone: "alarm" });
    expect(effectiveView(p("monitor", "oem"))).toEqual({ key: "fd.eff.monitorOem", tone: "warn" });
    expect(effectiveView(p("oem", "oem")).key).toBe("fd.eff.oem");
    expect(effectiveView(p("monitor", "monitor"))).toEqual({ key: "fd.eff.monitor", tone: "ok" });
    expect(effectiveView(p("active", "active"))).toEqual({ key: "fd.eff.active", tone: "ok" });
  });
});

describe("what a value belongs to", () => {
  it("changes its key with link, generation, pack, capability mask and the pack's parameter state", () => {
    const rev = fdRevision(undefined, 0);
    const k = fdKey("L|1", 3, 1, 0x7f, rev);
    expect(fdKey("L|2", 3, 1, 0x7f, rev)).not.toBe(k);
    expect(fdKey("L|1", 4, 1, 0x7f, rev)).not.toBe(k);
    expect(fdKey("L|1", 3, 2, 0x7f, rev)).not.toBe(k);
    expect(fdKey("L|1", 3, 1, 0x2f, rev)).not.toBe(k);
    expect(fdKey("L|1", 3, 1, 0x7f, fdRevision(undefined, 1))).not.toBe(k);
  });
  it("tracks the limits, Group0 and board of the view's own read, and every finished write", () => {
    const params = (p14: number, g0: number, serial = "SYN-1") => ({ parameters: Array.from({ length: 87 }, (_, i) => ({ raw: i === 14 ? p14 : 1 })), function_switches: [g0, 0], bms_serial: serial });
    const r = fdRevision(params(5760, 0xff), 2);
    // P14 written to 57.40 V on this pack, the release switched, another board, an uncertain write that changed no column
    for (const other of [fdRevision(params(5740, 0xff), 2), fdRevision(params(5760, 0xfe), 2), fdRevision(params(5760, 0xff, "SYN-2"), 2), fdRevision(params(5760, 0xff), 3)]) {
      expect(other).not.toBe(r);
    }
    // a parameter the firmware does not check leaves it
    const p = params(5760, 0xff);
    p.parameters[0].raw = 3600;
    expect(fdRevision(p, 2)).toBe(r);
  });
  it("drops a late answer for another pack, an earlier connection or an older request", () => {
    expect(accept({ address: 1, gen: 4 }, { address: 1, gen: 4, seq: 2, mine: 2 })).toBe(true);
    // the user switched from pack 1 to pack 2 while the read ran
    expect(accept({ address: 1, gen: 4 }, { address: 2, gen: 4, seq: 3, mine: 3 })).toBe(false);
    // a reconnect meanwhile
    expect(accept({ address: 1, gen: 3 }, { address: 1, gen: 4, seq: 2, mine: 2 })).toBe(false);
    // a newer request was started
    expect(accept({ address: 1, gen: 4 }, { address: 1, gen: 4, seq: 3, mine: 2 })).toBe(false);
  });
  it("offers by the pack's own capability bits, never by a version", () => {
    expect([offerOf(0x7f), offerOf(0x2f), offerOf(0x1f), offerOf(0x0f), offerOf(0), offerOf(null), offerOf(undefined)]).toEqual(["config", "live", "none", "none", "none", null, null]);
    expect(sameSetting(settingOf("active", 3550, 30), settingOf("active", 3550, 30))).toBe(true);
    expect(sameSetting(settingOf("active", 3550, 30), settingOf("active", 3550, 20))).toBe(false);
  });
});
