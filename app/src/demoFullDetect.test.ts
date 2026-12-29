import { describe, expect, it } from "vitest";
import { draftViolations, sameSetting, validate } from "./fullDetect";
import { demoFd } from "./demo/fullDetect";
import { lagging, whyNotFull } from "./fullDetectLive";

describe("the preview's mixed bank", () => {
  it("lets the live evaluation follow a simulated save, read after read", async () => {
    const before = await demoFd.snapshot(1, true);
    expect([before.policy?.effective, before.snapshot.ext?.mode]).toEqual(["active", 2]);
    await demoFd.write(1, { mode: "oem", threshold_mv: 0, spread_mv: 0 });
    for (let i = 0; i < 3; i++) {
      const r = await demoFd.snapshot(1, i === 0);
      const policy = (await demoFd.snapshot(1, true)).policy;
      expect(r.snapshot.ext?.mode).toBe(0);
      expect(lagging(r.snapshot, policy)).toBe(false);
      expect(whyNotFull(r.snapshot, policy, 16).map((w) => w.key)).not.toContain("fdl.why.lag");
    }
    // and back to Active: running again
    await demoFd.write(1, { mode: "active", threshold_mv: 3520, spread_mv: 20 });
    expect((await demoFd.snapshot(1, false)).snapshot.ext?.mode).toBe(2);
  });
  it("derives the counters and blocker of a same-mode edit from the readings, poll after poll", async () => {
    // Active at 3.590 V: 16 × 3.590 V = 57.44 V is above the 56.40 V reading, the voltage dwell cannot run
    await demoFd.write(1, { mode: "active", threshold_mv: 3590, spread_mv: 30 });
    for (let i = 0; i < 3; i++) {
      const e = (await demoFd.snapshot(1, false)).snapshot.ext!;
      expect([e.mode, e.blocker, e.high]).toEqual([2, 5, 0]);
    }
    // a 1 mV spread limit against the 11 mV reading: the spread blocks first
    await demoFd.write(1, { mode: "active", threshold_mv: 3520, spread_mv: 1 });
    for (let i = 0; i < 3; i++) {
      const e = (await demoFd.snapshot(1, false)).snapshot.ext!;
      expect([e.blocker, e.high, e.low]).toEqual([2, 0, 0]);
    }
    // the original setting again: the running scenario
    await demoFd.write(1, { mode: "active", threshold_mv: 3520, spread_mv: 20 });
    expect((await demoFd.snapshot(1, false)).snapshot.ext!.blocker).toBe(6);
  });
  it("lists stored violations once until a different invalid draft is entered", async () => {
    for (const address of [5, 6]) {
      const r = await demoFd.read(address);
      const stored = r.policy.setting;
      const lines = (s: typeof stored) => draftViolations(validate(s, r, r.gen), sameSetting(s, stored));
      expect(r.violations).toHaveLength(address === 5 ? 2 : 1);
      expect(lines(stored)).toEqual([]);
      expect(lines({ ...stored, spread_mv: 1 })).toEqual(r.violations);
    }
  });
  it("shows the requirement's packs: Light without a setting, Full 1.6.7 and the original without the functions", async () => {
    expect((await demoFd.snapshot(2, true)).policy).toBeNull();
    await expect(demoFd.read(2)).rejects.toContain("fd-no-cap");
    await expect(demoFd.snapshot(3, true)).rejects.toContain("fd-no-cap");
    await expect(demoFd.snapshot(4, true)).rejects.toContain("fd-no-cap");
    expect((await demoFd.read(5)).policy.effective).toBe("suspended");
    expect((await demoFd.read(6)).policy.effective).toBe("oem");
    expect((await demoFd.snapshot(5, false)).snapshot.ext?.mode).toBe(3);
  });
});
