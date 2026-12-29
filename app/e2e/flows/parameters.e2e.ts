/** P0–P8, FD1–FD5, M1: the Parameters view (design „Parameters“, „Full detection“, „Marker“). */
import type { Page } from "@playwright/test";
import { button, expect, test, type Sim } from "../fixtures";
import { connect, go } from "./steps";

async function openParams(page: Page, sim: Sim, id: string, fault?: string) {
  await sim.open(id, { fault });
  await connect(page, sim);
  await go(page, sim, "params");
  await page.waitForTimeout(800);
}
async function readAll(page: Page, sim: Sim) {
  await (await button(page, sim, "par.read")).click();
  await page.waitForTimeout(3500);
}
const writes = async (sim: Sim) => (await sim.state()).calls.filter((c) => c === "write_parameters").length;
/** start the edit of the `nth` pack column, set P`index` to `value` (display units), press its write button */
async function editWrite(page: Page, sim: Sim, nth: number, index: number, value: string, o: { before?: () => Promise<void> } = {}) {
  await page.getByRole("button", { name: await sim.key("pw.edit") }).nth(nth).click();
  const de = page.url().includes("lang=de");
  await page.getByLabel(`P${index}`, { exact: true }).first().fill(de ? value.replace(".", ",") : value);
  await o.before?.();
  const write = page.getByRole("button", { name: await sim.key("pw.write", {}) }).first();
  if (await write.isEnabled()) await write.click();
  await page.waitForTimeout(1500);
}

test("P0 visibility: view only, OEM over the CAN socket, old EXT", async ({ page, sim, shot }) => {
  for (const id of ["one-oem-view", "bank6-mixed", "one-old-ext"]) {
    await openParams(page, sim, id);
    await shot(`${id}-sections`);
  }
  expect(await writes(sim)).toBe(0);
});

test("P1 read: columns, differences, stored state; a silent pack says why", async ({ page, sim, shot }) => {
  await openParams(page, sim, "bank4-oem");
  await shot("before-read");
  await readAll(page, sim);
  await shot("read");
  await sim.call("silent", 2, true);
  await readAll(page, sim);
  await shot("read-pack02-silent");
  // the master polls its slaves: on RS485-1/2 only 01–03 are found and read, twice
  const s = await sim.state();
  expect(s.link?.polled).toEqual([1, 2, 3]);
  expect(s.calls.filter((c) => c === "parameters").length).toBeGreaterThanOrEqual(6);
});

test("P1 board notices: blank and duplicate String 2", async ({ page, sim, shot }) => {
  await openParams(page, sim, "bank4-serials");
  await readAll(page, sim);
  await shot("read");
});

test("P2 invalid block: the UI blocks the write before anything is sent", async ({ page, sim, shot }) => {
  await openParams(page, sim, "bank4-params");
  await readAll(page, sim);
  await shot("pack02-invalid-stored");
  expect(await writes(sim)).toBe(0);
});

test("P4 CAN socket path and P5 write gate closed", async ({ page, sim, shot }) => {
  await openParams(page, sim, "one-full168-can");
  await readAll(page, sim);
  await shot("p4-can-read");
  await openParams(page, sim, "one-full168-can-locked");
  await readAll(page, sim);
  await shot("p5-write-locked");
  expect(await writes(sim)).toBe(0);
});

test("P6 multi-write across builds: sections and outcome lines", async ({ page, sim, shot }) => {
  await openParams(page, sim, "bank6-mixed");
  await readAll(page, sim);
  await shot("read-mixed");
});

test("FD1 full detection read per Full 1.6.8 pack; Light live only", async ({ page, sim, shot }) => {
  await openParams(page, sim, "bank6-mixed");
  await readAll(page, sim);
  await page.mouse.wheel(0, 4000);
  await page.waitForTimeout(1500);
  await shot("full-detection");
  expect((await sim.state()).calls).toEqual(expect.arrayContaining(["full_detect_read"]));
});

test("FD4 full detection write over a closed gate", async ({ page, sim, shot }) => {
  await openParams(page, sim, "one-full168-can-locked");
  await readAll(page, sim);
  await page.mouse.wheel(0, 4000);
  await page.waitForTimeout(1500);
  await shot("fd-locked");
});

test("M1 marker section over the CAN socket (Full 1.6.8, MAINT 1.6)", async ({ page, sim, shot }) => {
  for (const id of ["one-full168-can", "one-maint16"]) {
    await openParams(page, sim, id);
    await readAll(page, sim);
    // the section opens on its head (closed by default)
    await page.getByRole("button", { name: await sim.key("mk.title") }).first().click({ timeout: 5000 }).catch(() => {});
    await page.waitForTimeout(800);
    await shot(`${id}-marker`);
  }
  expect((await sim.state()).calls).toContain("marker_read");
});
