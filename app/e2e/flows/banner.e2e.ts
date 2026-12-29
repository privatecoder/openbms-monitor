/** The maintenance banner's actions (design „Marker and pack bus panel“): release and pending records outside the panel. */
import { button, expect, test } from "../fixtures";

test("M3 the banner's release with no kept slave count", async ({ page, sim, shot }) => {
  await sim.open("bank3-marker-ask");
  await page.waitForTimeout(1500);
  await shot("banner");
  await (await button(page, sim, "maint.release")).click();
  await page.waitForTimeout(800);
  await shot("banner-release-refused");
  // nothing was released: the marker stays on
  expect((await sim.state()).packs[0].marker).toBe("on");
});

test("F6 the banner's „abgeklemmt oder repariert“ clears a pending record", async ({ page, sim, shot }) => {
  await sim.open("bank4-pending");
  await page.waitForTimeout(1500);
  await shot("pending-banner");
  await (await button(page, sim, "maint.banner.pendingConfirm", { pack: 2 })).click();
  await shot("confirm");
  await (await button(page, sim, "maint.banner.pendingYes", { pack: 2 })).click();
  await page.waitForTimeout(800);
  await shot("cleared");
  expect((await sim.state()).store.pending).toEqual([]);
});
