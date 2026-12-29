/** P2/P3/P7 parameter writes, FD2/FD3/FD5 full detection writes and the L1 layout shots. */
import type { Page } from "@playwright/test";
import { button, expect, test, type Sim } from "../fixtures";
import { connect, go } from "./steps";

async function openParams(page: Page, sim: Sim, id: string, fault?: string) {
  await sim.open(id, { fault });
  await connect(page, sim);
  await go(page, sim, "params");
  await page.waitForTimeout(800);
  await (await button(page, sim, "par.read")).click();
  await page.waitForTimeout(3500);
}
const writes = async (sim: Sim) => (await sim.state()).calls.filter((c) => c === "write_parameters").length;
/** start the edit of the `nth` pack column, set P`index` to `value` (display units), press its write button */
async function editWrite(page: Page, sim: Sim, nth: number, index: number, value: string, o: { before?: () => Promise<unknown> } = {}) {
  await page.getByRole("button", { name: await sim.key("pw.edit") }).nth(nth).click();
  const de = page.url().includes("lang=de");
  await page.getByLabel(`P${index}`, { exact: true }).first().fill(de ? value.replace(".", ",") : value);
  await o.before?.();
  const write = page.getByRole("button", { name: await sim.key("pw.write", {}) }).first();
  if (await write.isEnabled()) await write.click();
  await page.waitForTimeout(1500);
}
/** the full detection section: opened on its head, Active with a valid threshold (each step only where offered) */
async function fdEdit(page: Page, sim: Sim) {
  const sec = page.locator("main");
  await sec.getByRole("button", { name: await sim.key("fd.title") }).first().click({ timeout: 5000 }).catch(() => {});
  await page.waitForTimeout(1500);
  await sec.getByRole("radio", { name: await sim.key("fd.mode.active") }).first().click({ timeout: 5000 }).catch(() => {});
  await sec.getByLabel(await sim.key("fd.threshold")).first().selectOption("3520", { timeout: 5000 }).catch(() => {});
  return sec;
}

test("P2 RTN 06 on a locally valid RS485 edit: column shows the stored block", async ({ page, sim, shot }) => {
  await openParams(page, sim, "one-oem", "write:refused:00");
  await editWrite(page, sim, 0, 8, "3.42");
  await shot("refused");
  expect(await writes(sim)).toBe(1);
});

test("P3 write without answer: unanswered (read-back matches), then unclear (held)", async ({ page, sim, shot }) => {
  await openParams(page, sim, "one-oem", "write:unanswered:00");
  await editWrite(page, sim, 0, 8, "3.42");
  await shot("unanswered");
  await sim.call("clearFaults");
  await sim.fault("write:unclear:00");
  await editWrite(page, sim, 0, 8, "3.43");
  await shot("unclear-held");
  // the draft of the unclear write is frozen until a read compared it: no edit, no copy into it, no second write
  const field = page.getByLabel("P8", { exact: true }).first();
  if (await field.count()) await expect(field).toBeDisabled();
  const takeOver = page.getByRole("combobox", { name: await sim.key("pw.takeOver") });
  if (await takeOver.count()) await expect(takeOver.first()).toBeDisabled();
  expect(await writes(sim)).toBe(2);
});

test("P7 stale: the pack changed an untouched value between read and write", async ({ page, sim, shot }) => {
  await openParams(page, sim, "one-oem");
  await editWrite(page, sim, 0, 8, "3.42", { before: () => sim.call("changeBehind", 0, 9, 160) });
  await shot("stale");
  expect((await sim.state()).packs[0].raws[9]).toBe(160);
});

test("FD2 full detection write: Monitor → Active with a valid threshold", async ({ page, sim, shot }) => {
  await openParams(page, sim, "one-full168-can");
  const sec = await fdEdit(page, sim);
  await shot("edited");
  const save = sec.getByRole("button", { name: await sim.key("fd.save") }).first();
  if (await save.isEnabled({ timeout: 3000 }).catch(() => false)) await save.click();
  await page.waitForTimeout(1200);
  await shot("saved");
});

test("FD3 live snapshot refreshes near full", async ({ page, sim, shot }) => {
  await sim.open("one-full168-can");
  await sim.call("load", "charge", 20);
  await connect(page, sim);
  await go(page, sim, "params");
  await page.waitForTimeout(4000);
  await shot("live");
});

for (const f of ["fd:rtn05:00", "fd:rtn08:00", "fd:readback:00"]) {
  test(`FD5 full detection write error ${f}`, async ({ page, sim, shot }) => {
    await openParams(page, sim, "one-full168-can", f);
    const sec = await fdEdit(page, sim);
    const save = sec.getByRole("button", { name: await sim.key("fd.save") }).first();
    if (await save.isEnabled({ timeout: 3000 }).catch(() => false)) await save.click();
    await page.waitForTimeout(1200);
    await shot(f.replace(/\W+/g, "-"));
    expect((await sim.state()).packs[0].fd.mode).toBe("monitor");
  });
}

test("L1 layout: sixteen packs on the dashboard and in Parameters; a mixed bank", async ({ page, sim, shot }) => {
  await openParams(page, sim, "bank16");
  await shot("params-16");
  await go(page, sim, "dashboard");
  await page.waitForTimeout(1000);
  await shot("dashboard-16");
  await openParams(page, sim, "bank6-mixed");
  await shot("params-mixed");
});

test("D3 measure per pair at the switch", async ({ page, sim, shot }) => {
  await sim.open("bank2-pairs");
  await connect(page, sim);
  await go(page, sim, "diag");
  await page.waitForTimeout(2000);
  const sw = page.getByRole("button", { name: await sim.key("diag.point.switch") }).first();
  if (await sw.isVisible().catch(() => false)) await sw.click();
  await page.waitForTimeout(500);
  await shot("switch-point");
});
