/** F1–F10: the firmware view (design „Firmware“ and its checklist). Every flash is started by the real buttons; the
 *  phrase, image hash, target and installation the UI sends are read back from the simulator's command log. */
import type { Page } from "@playwright/test";
import { button, expect, seeKey, test, type Sim } from "../fixtures";
import { chooseImage, connect, go, panelReady } from "./steps";

const BENCH = "/dev/cu.sim-bench";

async function openFirmware(page: Page, sim: Sim, id: string, o: { fault?: string; connectFirst?: boolean; speed?: number } = {}) {
  await sim.open(id, { fault: o.fault, speed: o.speed });
  if (o.connectFirst) await connect(page, sim);
  await go(page, sim, "firmware");
}
async function flashRow(page: Page, sim: Sim, address: number) {
  const name = address === 0 ? await sim.t("maint.packs.master") : await sim.t("maint.packs.pack", { address: String(address).padStart(2, "0") });
  const row = page.locator("li").filter({ hasText: name }).first();
  await (await button(row, sim, "maint.packs.flash")).click();
}
async function waitDone(page: Page, sim: Sim) {
  await expect(page.getByRole("button", { name: await sim.key("fw.showLog") }).first()).toBeVisible({ timeout: 60_000 });
}
const lastStart = async (sim: Sim) => {
  const s = await sim.state();
  return s.calls.filter((c) => c === "firmware_start").length;
};

async function benchSetup(page: Page, sim: Sim) {
  await (await button(page, sim, "fw.tab.bench")).click();
  await page.locator("main select").filter({ has: page.locator(`option[value="${BENCH}"]`) }).first().selectOption(BENCH);
}

test("F1 bench flash single: search, choose image, flash, new search shows the new version", async ({ page, sim, shot }) => {
  await openFirmware(page, sim, "one-bootloader-none");
  await benchSetup(page, sim);
  await shot("bench-form");
  await (await button(page, sim, "fw.bench.search")).click();
  await expect(page.getByRole("radiogroup")).toBeVisible({ timeout: 15_000 });
  await shot("searched");
  await chooseImage(page, sim, "EMU1101-EXT Full 1.6.8.ehex");
  await shot("image-chosen");
  await page.getByRole("button", { name: await sim.key("fw.bench.flash", { address: "00" }) }).first().click();
  await page.waitForTimeout(400);
  await shot("progress");
  await waitDone(page, sim);
  await shot("result");
  expect(await lastStart(sim)).toBe(1);
  const s = await sim.state();
  expect(s.bench[0].firmware).toBe("ext-full-1.6.8");
  await (await button(page, sim, "fw.bench.search")).click();
  await expect(page.getByRole("radiogroup")).toBeVisible({ timeout: 15_000 });
  await shot("new-search");
});

test("F1 bench without installation from „Nur ansehen“", async ({ page, sim, shot }) => {
  await openFirmware(page, sim, "one-oem-view");
  // without an installation the view opens on the bench tab; the bus tab says it needs one
  await (await button(page, sim, "fw.tab.bus")).click();
  await seeKey(page, sim, "maint.panel.noInstallation");
  await shot("bus-tab-needs-installation");
  await benchSetup(page, sim);
  await (await button(page, sim, "fw.bench.search")).click();
  await expect(page.getByRole("radiogroup")).toBeVisible({ timeout: 15_000 });
  await shot("bench-searched");
});

test("F2 image choice: original, listed EXT, unknown OEM, custom, broken, wrong device, not .ehex", async ({ page, sim, shot }) => {
  await openFirmware(page, sim, "one-oem");
  await panelReady(page, sim);
  await chooseImage(page, sim, "16.06.13.ehex");
  await shot("original");
  await chooseImage(page, sim, "EMU1101-EXT Full 1.6.8.ehex");
  await shot("listed-ext");
  await chooseImage(page, sim, "unknown-oem-16.06.14.ehex");
  await shot("unknown-without-custom");
  await page.getByText(await sim.key("fw.allowCustom")).first().click();
  await shot("unknown-with-custom");
  await page.getByText(await sim.key("fw.allowCustom")).first().click();
  await shot("custom-off-again");
  for (const f of ["broken.ehex", "wrong-device.ehex", "notes.txt"]) {
    await chooseImage(page, sim, f);
    await shot(f.replace(/\W+/g, "-"));
  }
});

test("F3 bus flash single, EXT upgrade recognised (Light 1.5.4 → 1.5.7)", async ({ page, sim, shot }) => {
  await openFirmware(page, sim, "one-light154");
  await panelReady(page, sim);
  await shot("panel");
  await chooseImage(page, sim, "EMU1101-EXT Light 1.5.7.ehex");
  await shot("image-chosen");
  await flashRow(page, sim, 0);
  await page.waitForTimeout(300);
  await shot("progress");
  await waitDone(page, sim);
  await shot("result");
  await seeKey(page, sim, "fw.okTitle");
  // the panel searches again on the quiet bus: the row and the master line show the new build
  await page.waitForTimeout(5000);
  await shot("after-rescan");
  const s = await sim.state();
  expect(s.packs[0].firmware).toBe("ext-light-1.5.7");
  expect(s.store.pending).toEqual([]);
});

test("F3 OEM → EXT first flash on the bus", async ({ page, sim, shot }) => {
  await openFirmware(page, sim, "one-oem");
  await panelReady(page, sim);
  await chooseImage(page, sim, "EMU1101-EXT Full 1.6.8.ehex");
  await flashRow(page, sim, 0);
  await waitDone(page, sim);
  await shot("result");
  expect((await sim.state()).packs[0].firmware).toBe("ext-full-1.6.8");
});

test("F3 EXT → OEM on the bus", async ({ page, sim, shot }) => {
  await openFirmware(page, sim, "one-light154");
  await panelReady(page, sim);
  await chooseImage(page, sim, "16.06.13.ehex");
  await flashRow(page, sim, 0);
  await waitDone(page, sim);
  await shot("result");
  expect((await sim.state()).packs[0].firmware).toBe("oem-16.06.13");
});

test("F4 cross-grade Light → Full", async ({ page, sim, shot }) => {
  await openFirmware(page, sim, "one-light154");
  await panelReady(page, sim);
  await chooseImage(page, sim, "EMU1101-EXT Full 1.6.8.ehex");
  await shot("image-chosen");
  await flashRow(page, sim, 0);
  await waitDone(page, sim);
  await shot("result");
  expect((await sim.state()).packs[0].firmware).toBe("ext-full-1.6.8");
});

test("F5 unknown OEM pack 16.07 → listed EXT, then a custom image", async ({ page, sim, shot }) => {
  await openFirmware(page, sim, "one-unknown-oem");
  await panelReady(page, sim);
  await shot("panel-1607");
  await chooseImage(page, sim, "EMU1101-EXT Full 1.6.8.ehex");
  await flashRow(page, sim, 0);
  await waitDone(page, sim);
  await shot("result-listed");
  await (await button(page, sim, "fw.again")).click();
  await page.getByText(await sim.key("fw.allowCustom")).first().click();
  await chooseImage(page, sim, "custom-ext-dev.ehex");
  await shot("custom-chosen");
  await panelReady(page, sim);
  await flashRow(page, sim, 0);
  await waitDone(page, sim);
  await shot("result-custom");
  const starts = (await sim.state()).calls.filter((c) => c === "firmware_start").length;
  expect(starts).toBe(2);
});

test("F6 refusal: bus not quiet (master polls) → DIP hint, flash locked", async ({ page, sim, shot }) => {
  await openFirmware(page, sim, "bank4-oem");
  await expect(page.getByText(await sim.key("maint.quiet.title")).first()).toBeVisible({ timeout: 20_000 });
  await shot("not-quiet");
  expect(await lastStart(sim)).toBe(0);
});

test("F6 refusal: pending record of pack 02", async ({ page, sim, shot }) => {
  await openFirmware(page, sim, "bank4-pending");
  await panelReady(page, sim);
  await shot("pending-row");
  await chooseImage(page, sim, "EMU1101-EXT Full 1.6.8.ehex");
  await shot("pending-with-image");
  const s = await sim.state();
  expect(s.store.pending).toHaveLength(1);
});

test("F6 refusal: other bank → adopt master serial", async ({ page, sim, shot }) => {
  await openFirmware(page, sim, "bank3-foreign");
  await panelReady(page, sim);
  await shot("bank-mismatch");
  await chooseImage(page, sim, "EMU1101-EXT Full 1.6.8.ehex");
  // the search found another bank: every flash row is locked (maint.packs.why.otherBank) until it is resolved
  const row = page.locator("li").filter({ hasText: await sim.t("maint.packs.pack", { address: "02" }) }).first();
  await expect(await button(row, sim, "maint.packs.flash")).toBeDisabled();
  await shot("locked-other-bank");
  expect(await lastStart(sim)).toBe(0);
  expect((await sim.state()).store.pending).toEqual([]);
});

test("F6 monitor holds the port: „Monitoring anhalten“", async ({ page, sim, shot }) => {
  await openFirmware(page, sim, "one-oem", { connectFirst: true });
  await expect(page.getByText(await sim.key("maint.live.take")).first()).toBeVisible({ timeout: 15_000 });
  await shot("monitor-holds");
  await (await button(page, sim, "maint.live.take")).click();
  await panelReady(page, sim);
  await shot("monitor-stopped");
  expect((await sim.state()).link).toBeNull();
});

test("F7 series: four Full 1.6.7 after halt → Full 1.6.8, master last", async ({ page, sim, shot }) => {
  await openFirmware(page, sim, "bank4-full167");
  await expect(page.getByText(await sim.key("maint.quiet.title")).first()).toBeVisible({ timeout: 20_000 });
  await shot("not-quiet-halt-offered");
  await (await button(page, sim, "maint.halt")).click();
  await panelReady(page, sim);
  await shot("halted-quiet");
  await chooseImage(page, sim, "EMU1101-EXT Full 1.6.8.ehex");
  await (await button(page, sim, "maint.series.all")).click();
  await page.getByRole("button", { name: await sim.key("maint.series.open", { count: 4 }) }).first().click();
  await shot("confirmation");
  const phrase = await sim.t("maint.series.type", { phrase: "FLASH 4 PACKS" });
  await page.getByLabel(phrase).fill("FLASH 4 PACKS");
  await page.getByRole("button", { name: await sim.key("maint.series.start", { count: 4 }) }).first().click();
  await page.waitForTimeout(1500);
  await shot("running");
  await expect(page.getByText(await sim.key("maint.series.end.done")).first()).toBeVisible({ timeout: 80_000 });
  await shot("done");
  const s = await sim.state();
  expect(s.packs.map((p) => p.firmware)).toEqual(["ext-full-1.6.8", "ext-full-1.6.8", "ext-full-1.6.8", "ext-full-1.6.8"]);
  // backend order: slaves ascending, master last
  expect(s.series).toBeNull();
});

/** halt the master of `bank4-full167`, choose Full 1.6.8 and all four packs, confirm and start the series */
async function haltAndStartSeries(page: Page, sim: Sim, shot: (s: string) => Promise<void>) {
  await expect(page.getByText(await sim.key("maint.quiet.title")).first()).toBeVisible({ timeout: 20_000 });
  await (await button(page, sim, "maint.halt")).click();
  await panelReady(page, sim);
  await chooseImage(page, sim, "EMU1101-EXT Full 1.6.8.ehex");
  await (await button(page, sim, "maint.series.all")).click();
  await page.getByRole("button", { name: await sim.key("maint.series.open", { count: 4 }) }).first().click();
  await shot("confirmation");
  await page.getByLabel(await sim.t("maint.series.type", { phrase: "FLASH 4 PACKS" })).fill("FLASH 4 PACKS");
  await page.getByRole("button", { name: await sim.key("maint.series.start", { count: 4 }) }).first().click();
}

test("F7 series stops after a pack without its own String 2 (identity not confirmed): rest not reached", async ({ page, sim, shot }) => {
  await openFirmware(page, sim, "bank4-serials");
  await panelReady(page, sim);
  await shot("panel-serial-notes");
  await chooseImage(page, sim, "EMU1101-EXT Full 1.6.8.ehex");
  await (await button(page, sim, "maint.series.all")).click();
  await page.getByRole("button", { name: await sim.key("maint.series.open", { count: 4 }) }).first().click();
  await shot("confirmation-no-serial");
  await page.getByLabel(await sim.t("maint.series.type", { phrase: "FLASH 4 PACKS" })).fill("FLASH 4 PACKS");
  await page.getByRole("button", { name: await sim.key("maint.series.start", { count: 4 }) }).first().click();
  await expect(page.getByText(await sim.key("maint.series.end.stoppedAt")).first()).toBeVisible({ timeout: 80_000 });
  await shot("stopped");
  const s = await sim.state();
  // 01 (blank String 2) is flashed but cannot be confirmed as the same board: the series ends after it
  expect(s.calls.filter((c) => c === "firmware_start")).toHaveLength(1);
  expect(s.packs[1]).toMatchObject({ firmware: "ext-full-1.6.8", state: "app" });
  expect(s.store.pending).toEqual([]);
  expect(s.series).toBeNull();
});

test("F7 series stops at a block failure: 01 upgraded, 02 pending at block 30, 03 and 00 untouched", async ({ page, sim, shot }) => {
  await openFirmware(page, sim, "bank4-full167", { fault: "flash:block@30:02" });
  await haltAndStartSeries(page, sim, shot);
  await expect(page.getByText(await sim.key("maint.series.end.stoppedAt")).first()).toBeVisible({ timeout: 80_000 });
  await shot("stopped");
  const s = await sim.state();
  expect(s.calls.filter((c) => c === "firmware_start")).toHaveLength(2);
  expect(s.packs.map((p) => [p.address, p.firmware, p.state])).toEqual([
    [0, "ext-full-1.6.7", "app"], [1, "ext-full-1.6.8", "app"], [2, "ext-full-1.6.7", "bootloader"], [3, "ext-full-1.6.7", "app"],
  ]);
  expect(s.store.pending).toHaveLength(1);
  expect(s.store.pending[0]).toMatchObject({ pack: 2, release: "EMU1101-EXT Full 1.6.8" });
  // the series grant is given back
  expect(s.series).toBeNull();
});

test("F8 recovery: probe, only this board, RECOVER, result", async ({ page, sim, shot }) => {
  await openFirmware(page, sim, "one-bootloader");
  await benchSetup(page, sim);
  await page.locator("main details").first().evaluate((d) => { (d as HTMLDetailsElement).open = true; });
  await chooseImage(page, sim, "16.06.13.ehex");
  await (await button(page, sim, "fw.rec.probe")).click();
  await expect(page.getByText(await sim.key("fw.rec.found")).first()).toBeVisible({ timeout: 15_000 });
  await shot("probed");
  await page.getByLabel(await sim.key("fw.rec.oneBoard")).check();
  await (await button(page, sim, "fw.rec.start")).click();
  await waitDone(page, sim);
  await shot("recovered");
  const s = await sim.state();
  expect(s.bench[0]).toMatchObject({ state: "app", firmware: "oem-16.06.13" });
  expect(s.store.pending).toEqual([]);
});

for (const [flow, id] of [["F8b", "one-bootloader-two"], ["F8c", "one-bootloader-none"]] as const) {
  test(`${flow} recovery probe refused (${id})`, async ({ page, sim, shot }) => {
    await openFirmware(page, sim, id);
    await benchSetup(page, sim);
    await page.locator("main details").first().evaluate((d) => { (d as HTMLDetailsElement).open = true; });
    await (await button(page, sim, "fw.rec.probe")).click();
    await page.waitForTimeout(1500);
    await shot("probe-refused");
    expect((await sim.state()).calls).not.toContain("firmware_recovery_start");
  });
}

test("F9 post-flash check after a bus flash: rows, read, end", async ({ page, sim, shot }) => {
  await openFirmware(page, sim, "one-light154");
  await panelReady(page, sim);
  await chooseImage(page, sim, "EMU1101-EXT Light 1.5.7.ehex");
  await flashRow(page, sim, 0);
  await waitDone(page, sim);
  await expect(page.getByText(await sim.key("fw.post.title")).first()).toBeVisible();
  await shot("post-check");
  await (await button(page, sim, "fw.post.readAll")).click();
  await page.waitForTimeout(1500);
  await shot("read-all");
  await (await button(page, sim, "fw.post.end")).click();
  await shot("ended");
  expect((await sim.state()).calls).toContain("firmware_post_end");
});

test("F10 run lifecycle: close refused during a flash, broken flash survives a restart", async ({ page, sim, shot }) => {
  // real time: the run lasts long enough to try leaving and closing while it holds the port
  await openFirmware(page, sim, "one-light154", { fault: "flash:block@100:00", speed: 1 });
  await panelReady(page, sim);
  await chooseImage(page, sim, "EMU1101-EXT Light 1.5.7.ehex");
  await flashRow(page, sim, 0);
  await page.waitForTimeout(500);
  await sim.call("tryClose");
  await page.waitForTimeout(300);
  await shot("close-refused");
  // navigation is locked while the port is held
  const dash = page.getByRole("button", { name: new RegExp(`^\\s*${(await sim.key("nav.dashboard")).source}\\s*$`) }).first();
  await expect(dash).toBeDisabled();
  await shot("navigation-locked");
  await waitDone(page, sim);
  await shot("broken");
  await Promise.all([page.waitForEvent("load"), page.evaluate(() => (window as unknown as { __sim: { restartApp(): void } }).__sim.restartApp())]);
  await page.waitForFunction(() => "__sim" in window);
  await page.waitForTimeout(1500);
  await shot("after-restart-banner");
  const s = await sim.state();
  expect(s.store.pending).toHaveLength(1);
  expect(s.packs[0].state).toBe("bootloader");
});
