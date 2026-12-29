import { describe, expect, it } from "vitest";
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
