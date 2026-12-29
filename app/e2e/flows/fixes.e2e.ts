/** Walkthrough findings kept fixed (`.orch/sim-findings.md`): number and pack formats, wording, hints that apply only to
 *  banks with slaves, locks the panel can already decide, and full error texts. */
import type { Page } from "@playwright/test";
import { button, expect, seeKey, test, type Sim } from "../fixtures";
import { chooseImage, connect, go, panelReady } from "./steps";

const no = (a: number) => String(a).padStart(2, "0");
const de = (page: Page) => page.url().includes("lang=de");
async function row(page: Page, sim: Sim, address: number) {
  const name = address === 0 ? await sim.t("maint.packs.master") : await sim.t("maint.packs.pack", { address: no(address) });
  return page.locator("li").filter({ hasText: name }).first();
}
async function waitDone(page: Page, sim: Sim) {
  await expect(page.getByRole("button", { name: await sim.key("fw.showLog") }).first()).toBeVisible({ timeout: 60_000 });
}

test("X1 one OEM pack: „1 Pack“, the UI's decimal separator, no polling-master hint", async ({ page, sim, shot }) => {
  await sim.open("one-oem");
  await connect(page, sim);
  await seeKey(page, sim, "dash.sub", { count: 1 });
  if (de(page)) {
    await expect(page.getByText(/über 1 Packs/)).toHaveCount(0);
    // no English decimal point next to a unit in a German screen
    expect(await page.locator("main").innerText()).not.toMatch(/\d\.\d+ (V|A|mΩ)\b/);
  }
  await shot("dashboard");
  await go(page, sim, "params");
  await page.waitForTimeout(800);
  await seeKey(page, sim, "par.packBus");
  // the master answered on RS485-1/2: it polls nobody, so no hint that it would not answer there
  await expect(page.getByText(await sim.key("par.packBusMaster"))).toHaveCount(0);
  await shot("params");
});

test("X2 another bank on the port: every flash locked with its reason, nothing sent", async ({ page, sim, shot }) => {
  await sim.open("bank3-foreign");
  await go(page, sim, "firmware");
  await panelReady(page, sim);
  await chooseImage(page, sim, "EMU1101-EXT Full 1.6.8.ehex");
  const flash = await button(await row(page, sim, 2), sim, "maint.packs.flash");
  await expect(flash).toBeDisabled();
  await expect(flash).toHaveAttribute("title", await sim.t("maint.packs.why.otherBank"));
  await shot("locked-other-bank");
  expect((await sim.calls()).filter((c) => c === "firmware_start")).toHaveLength(0);
});

test("X3 a broken image file is worded in the UI's language", async ({ page, sim, shot }) => {
  await sim.open("one-oem");
  await go(page, sim, "firmware");
  await panelReady(page, sim);
  await chooseImage(page, sim, "broken.ehex");
  await seeKey(page, sim, "fw.err.image.no-colon", { line: "1" });
  if (de(page)) await expect(page.getByText(/does not start with/)).toHaveCount(0);
  await shot("broken");
});

test("X4 single-pack EXT upgrade: build named, no DIP block, two-digit pack", async ({ page, sim, shot }) => {
  await sim.open("one-light154");
  await go(page, sim, "firmware");
  await panelReady(page, sim);
  // one pack: nothing about the master reporting only its own pack
  await expect(page.getByText(await sim.key("maint.packs.inverter"))).toHaveCount(0);
  await chooseImage(page, sim, "EMU1101-EXT Light 1.5.7.ehex");
  await expect(page.getByText(/Originalfirmware\)|original firmware\)/)).toHaveCount(0);
  await (await button(await row(page, sim, 0), sim, "maint.packs.flash")).click();
  await seeKey(page, sim, "fw.runTitle", { address: "00" });
  await waitDone(page, sim);
  // the headline names the build the pack came from
  await expect(page.getByText(/EMU1101-EXT Light 1\.5\.4 → EMU1101-EXT Light 1\.5\.7/).first()).toBeVisible();
  await page.waitForTimeout(5000);
  await shot("after-rescan");
  await expect(page.getByText(await sim.key("maint.done.dip"))).toHaveCount(0);
  // the post-flash check of a single pack: only connect again, no master to release
  await seeKey(page, sim, "fw.post.step2Single");
  await expect(page.getByText(await sim.key("fw.post.step2"))).toHaveCount(0);
});

test("X5 series confirmation: „Master freigeben“ locked while it is open", async ({ page, sim, shot }) => {
  await sim.open("bank4-full167");
  await go(page, sim, "firmware");
  await expect(page.getByText(await sim.key("maint.quiet.title")).first()).toBeVisible({ timeout: 20_000 });
  await (await button(page, sim, "maint.halt")).click();
  await panelReady(page, sim);
  await chooseImage(page, sim, "EMU1101-EXT Full 1.6.8.ehex");
  await (await button(page, sim, "maint.series.all")).click();
  await page.getByRole("button", { name: await sim.key("maint.series.open", { count: 4 }) }).first().click();
  // the panel's own release (the banner above has its own)
  const release = page.locator("main section").getByRole("button", { name: await sim.key("maint.release") }).first();
  await expect(release).toBeDisabled();
  await expect(release).toHaveAttribute("title", await sim.t("lock.seriesOpen"));
  // the banner's release of the same master is held as well: nothing is sent
  const banner = page.locator("main [role=status]").getByRole("button", { name: await sim.key("maint.release") }).first();
  await expect(banner).toBeDisabled();
  await expect(banner).toHaveAttribute("title", await sim.t("lock.seriesOpen"));
  await banner.click({ force: true }).catch(() => {});
  expect((await sim.calls()).filter((c) => c === "maint_release")).toHaveLength(0);
  await shot("confirmation");
  // back: the release is the way out again
  await (await button(page, sim, "maint.series.back")).click();
  await expect(release).toBeEnabled();
});

test("X7 a halted master's values are labelled as its own, not the bank's", async ({ page, sim, shot }) => {
  await sim.open("bank3-marker-on");
  await connect(page, sim);
  await page.waitForTimeout(2500);
  // over the CAN socket: the master's system values, while halted only its own pack
  await seeKey(page, sim, "dash.srcMasterPart", { count: 1, of: 3 });
  await expect(page.getByText(new RegExp(`${(await sim.key("dash.srcMaster")).source}$`))).toHaveCount(0);
  await shot("halted-master");
});

test("X6 a connect error in the sidebar is shown in full", async ({ page, sim, shot }) => {
  await sim.open("one-silent");
  await (await button(page, sim, "conn.connect")).click();
  const msg = page.locator("aside p.text-alarm").first();
  await expect(msg).toBeVisible({ timeout: 20_000 });
  expect(await msg.getAttribute("class")).not.toMatch(/line-clamp/);
  await shot("error");
});
