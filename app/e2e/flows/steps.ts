/** Steps shared by the flows. */
import type { Page } from "@playwright/test";
import { button, expect, type Sim } from "../fixtures";

/** „Verbinden“ and wait until the backend polls (the serial reads and the first poll round follow) */
export async function connect(page: Page, sim: Sim) {
  await (await button(page, sim, "conn.connect")).click();
  await expect.poll(async () => (await sim.state()).link?.polled.length ?? 0, { timeout: 20_000 }).toBeGreaterThan(0);
  await page.waitForTimeout(1500);
}

/** the sidebar's view link */
export async function go(page: Page, sim: Sim, view: "dashboard" | "params" | "firmware" | "diag" | "installations" | "history") {
  await page.getByRole("button", { name: new RegExp(`^\\s*${(await sim.key(`nav.${view}`)).source}\\s*$`) }).first().click();
}

/** choose an image through the simulated file dialog */
export async function chooseImage(page: Page, sim: Sim, file: string) {
  await sim.pick(`/sim/images/${file}`);
  await (await button(page, sim, "fw.chooseImage")).click();
}

/** the pack bus panel on a quiet bus with its search done */
export async function panelReady(page: Page, sim: Sim) {
  await expect(page.getByText(new RegExp(`^${(await sim.key("maint.live.quiet")).source}$`)).first()).toBeVisible({ timeout: 25_000 });
  await expect(await button(page, sim, "maint.packs.rescan")).toBeEnabled({ timeout: 25_000 });
  await page.waitForTimeout(500);
}
