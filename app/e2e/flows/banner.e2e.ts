/** The maintenance banner's actions (design „Marker and pack bus panel“): release and pending records outside the panel. */
import { button, expect, test } from "../fixtures";

test("M3 the banner's release with no kept slave count", async ({ page, sim, shot }) => {
  await sim.open("bank3-marker-ask");
  await page.waitForTimeout(1500);
  await shot("banner");
  // the banner's times are in the UI's language (24 h in German)
  if ((await sim.t("maint.release")) === "Master freigeben") await expect(page.getByText(/\(seit \d{2}:\d{2}\)/).first()).toBeVisible();
  await (await button(page, sim, "maint.release")).click();
  // no count kept by the halt: the banner asks for the DIP slave count instead of a refusal without a field
  const field = page.getByRole("spinbutton", { name: await sim.key("maint.banner.askSlaves") });
  await expect(field).toBeVisible();
  await expect(page.getByText(await sim.key("maint.err.refused.expected-slaves-needed"))).toHaveCount(0);
  const release = await button(page, sim, "maint.release");
  // locked until a count 0–15 is given, with the reason as tooltip
  await expect(release).toBeDisabled();
  await expect(release).toHaveAttribute("title", await sim.t("lock.slaveCount"));
  await shot("asks-slave-count");
  await field.fill("2");
  await expect(release).toBeEnabled();
  await release.click();
  await expect.poll(async () => (await sim.state()).packs[0].marker, { timeout: 15_000 }).toBe("off");
  await page.waitForTimeout(500);
  await shot("released");
  expect((await sim.calls()).filter((c) => c === "maint_release")).toHaveLength(1);
});

test("F6 the banner's „abgeklemmt oder repariert“ clears a pending record", async ({ page, sim, shot }) => {
  await sim.open("bank4-pending");
  await page.waitForTimeout(1500);
  await shot("pending-banner");
  // pack numbers two-digit, as everywhere
  await (await button(page, sim, "maint.banner.pendingConfirm", { pack: "02" })).click();
  await shot("confirm");
  await (await button(page, sim, "maint.banner.pendingYes", { pack: "02" })).click();
  await page.waitForTimeout(800);
  await shot("cleared");
  expect((await sim.state()).store.pending).toEqual([]);
});
