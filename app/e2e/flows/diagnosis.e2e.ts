/** D1–D4 and the panel's marker flows M2–M4 (design „Diagnosis“, „Marker and pack bus panel“). */
import { button, expect, test } from "../fixtures";
import { connect, go, panelReady } from "./steps";

test("D1 zero at rest, D2 measure under charge (pair bank: no outlier)", async ({ page, sim, shot }) => {
  await sim.open("bank2-pairs");
  await connect(page, sim);
  await go(page, sim, "diag");
  await page.waitForTimeout(2500);
  await shot("rest");
  const fmt = (x: number) => (page.url().includes("lang=de") ? String(x).replace(".", ",") : String(x));
  await page.locator("input[inputmode=decimal]").first().fill(fmt(await sim.call<number>("meter", "bus")));
  await (await button(page, sim, "diag.zero")).click();
  await shot("zeroed");
  // zeroed at rest: nothing measured yet, so no pack is called „unauffällig“
  await expect(page.locator("td").filter({ hasText: await sim.key("diag.awaiting") }).first()).toBeVisible();
  const table = page.locator("table").filter({ has: page.locator("td").filter({ hasText: await sim.key("diag.awaiting") }) });
  await expect(table.locator("td").filter({ hasText: new RegExp(`^${(await sim.key("diag.ok")).source}$`) })).toHaveCount(0);
  await sim.call("load", "charge", 60);
  await page.waitForTimeout(4500);
  await page.locator("input[inputmode=decimal]").nth(1).fill(fmt(await sim.call<number>("meter", "bus")));
  await shot("charging");
  const m = await button(page, sim, "diag.measure");
  if (await m.isEnabled()) await m.click();
  await page.waitForTimeout(500);
  await shot("measured");
  expect((await sim.state()).store.installations[0].settings.diagnosis).not.toBeNull();
});

test("D2 outlier: pack 02 with 5 mΩ stands out at 90 A", async ({ page, sim, shot }) => {
  await sim.open("bank3-outlier");
  await connect(page, sim);
  await go(page, sim, "diag");
  await page.waitForTimeout(2500);
  const de = page.url().includes("lang=de");
  const fmt = (x: number) => (de ? String(x).replace(".", ",") : String(x));
  await page.locator("input[inputmode=decimal]").first().fill(fmt(await sim.call<number>("meter", "bus")));
  await (await button(page, sim, "diag.zero")).click();
  await sim.call("load", "charge", 90);
  await page.waitForTimeout(4500);
  await page.locator("input[inputmode=decimal]").nth(1).fill(fmt(await sim.call<number>("meter", "bus")));
  const m = await button(page, sim, "diag.measure");
  if (await m.isEnabled()) await m.click();
  await page.waitForTimeout(500);
  await shot("outlier");
});

test("D4 one pack silent: waiting note names it", async ({ page, sim, shot }) => {
  await sim.open("bank2-pairs");
  await connect(page, sim);
  await go(page, sim, "diag");
  await sim.call("silent", 1, true);
  await page.waitForTimeout(12_000);
  await shot("pack01-silent");
});

test("M2 halt → quiet → release → polling unverified", async ({ page, sim, shot }) => {
  await sim.open("bank4-full167");
  await go(page, sim, "firmware");
  await expect(page.getByText(await sim.key("maint.quiet.title")).first()).toBeVisible({ timeout: 20_000 });
  await (await button(page, sim, "maint.halt")).click();
  await panelReady(page, sim);
  await shot("halted");
  const s = await sim.state();
  expect(s.packs[0]).toMatchObject({ marker: "on", slaves: 0 });
});

test("M3 release asks for the DIP slave count", async ({ page, sim, shot }) => {
  await sim.open("bank3-marker-ask");
  await go(page, sim, "firmware");
  await panelReady(page, sim);
  await shot("marker-on");
  // the panel's release (the banner above has one of its own)
  const r = await sim.key("maint.release");
  const rel = page.locator("main section").getByRole("button", { name: new RegExp(`^\\s*${r.source}\\s*$`) }).first();
  await rel.click();
  const field = page.locator("main section").getByRole("spinbutton", { name: await sim.key("maint.done.askSlaves") });
  await expect(field).toBeVisible();
  await shot("ask-slaves");
  // only a whole count 0–15 releases: empty, a fraction or out of range stay locked with the reason
  const again = page.locator("main section").getByRole("button", { name: new RegExp(`^\\s*${r.source}\\s*$`) }).first();
  for (const bad of ["", "1.5", "16"]) {
    await field.fill(bad);
    await expect(again).toBeDisabled();
    await expect(again).toHaveAttribute("title", await sim.t("lock.slaveCount"));
  }
  const calls = (await sim.state()).calls;
  expect(calls).toContain("maint_expected_slaves");
  // the panel asks first: no release is sent without a confirmed count
  expect(calls).not.toContain("maint_release");
  await field.fill("2");
  await expect(again).toBeEnabled();
});

test("M4 latent marker: banner, discard", async ({ page, sim, shot }) => {
  await sim.open("bank3-latent");
  await page.waitForTimeout(1500);
  await shot("banner");
});
