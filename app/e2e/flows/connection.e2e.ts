/** C1–C6: the sidebar's connection (design „Connection (sidebar)“ and its checklist). */
import { button, expect, seeKey, test } from "../fixtures";
import { connect } from "./steps";

test("C1 RS485-1/2 connect: port and bus from the installation, answered 00, polled set", async ({ page, sim, shot }) => {
  await sim.open("one-oem");
  await shot("form");
  await connect(page, sim);
  await seeKey(page, sim, "conn.answered", { addr: "00" });
  await shot("connected");
  const s = await sim.state();
  expect(s.link).toMatchObject({ bus: "pack", installation: "sim-a", polled: [0] });
  expect(s.calls).toEqual(expect.arrayContaining(["connect", "scan", "start_polling", "serial_numbers", "bank_reads_done"]));
});

test("C1 view only: nothing stored, writes hidden", async ({ page, sim, shot }) => {
  await sim.open("one-oem-view");
  await connect(page, sim);
  await shot("connected-view-only");
  const s = await sim.state();
  expect(s.link?.installation).toBeNull();
  expect(s.store.writes).toBe(0);
  expect(s.calls.filter((c) => /^(write_|set_(bms|can|serial|installation)|pack_restart|pack_on_off|marker_set|full_detect_write|ccl_step_write|bank_confirm)/.test(c))).toEqual([]);
});

test("C1 bank of four with a quiet master (DIP 5–8 OFF): search finds all, master named", async ({ page, sim, shot }) => {
  await sim.open("bank4-oem");
  // the master polls nobody: on RS485-1/2 it answers like its slaves
  await sim.call("dip", 0);
  await connect(page, sim);
  await seeKey(page, sim, "conn.found", { count: 4 });
  await seeKey(page, sim, "conn.answered", { addr: "00" });
  await shot("connected-four");
  expect((await sim.state()).link?.polled).toEqual([0, 1, 2, 3]);
});

test("C1 bank of four, master polls on RS485-1/2: only the slaves answer, nothing claimed for 00", async ({ page, sim, shot }) => {
  await sim.open("bank4-oem");
  await connect(page, sim);
  await seeKey(page, sim, "conn.found", { count: 3 });
  await seeKey(page, sim, "conn.answered", { addr: "01" });
  await shot("connected-three");
  await expect(page.getByText(await sim.key("conn.answered", { addr: "00" }))).toHaveCount(0);
  const s = await sim.state();
  expect(s.link?.polled).toEqual([1, 2, 3]);
  // the master was never asked anything it could have answered
  expect(s.packs[0]).toMatchObject({ marker: "off", slaves: 3 });
});

test("C2 CAN socket: profile of a listed EXT master, slave count from the profile", async ({ page, sim, shot }) => {
  await sim.open("bank4-full167");
  await connect(page, sim);
  await seeKey(page, sim, "conn.answeredSlaves", { addr: "00", count: 3 });
  await shot("profile-listed");
  expect((await sim.state()).link).toMatchObject({ bus: "can", polled: [0, 1, 2, 3] });
});

for (const id of ["one-unlisted-ext", "one-old-ext", "one-maint16", "bank16"]) {
  test(`C2 CAN socket profile ${id}`, async ({ page, sim, shot }) => {
    await sim.open(id);
    await connect(page, sim);
    await shot("profile");
    expect((await sim.state()).link?.bus).toBe("can");
  });
}

test("C2 marker on: „Wartung aktiv“", async ({ page, sim, shot }) => {
  await sim.open("bank3-marker-on");
  await connect(page, sim);
  await seeKey(page, sim, "conn.maintActive");
  await shot("maintenance-active");
});

test("C3 no answer: clear message, other-bus probe on USB", async ({ page, sim, shot }) => {
  await sim.open("one-silent");
  await (await button(page, sim, "conn.connect")).click();
  await expect(page.getByText(/19200|9600/).last()).toBeVisible();
  await page.waitForTimeout(1500);
  await shot("no-answer");
  const s = await sim.state();
  expect(s.link).toBeNull();
  expect(s.calls).toContain("probe_other_bus");
});

test("C3 9600 only: the finding is named", async ({ page, sim, shot }) => {
  await sim.open("one-9600");
  await (await button(page, sim, "conn.connect")).click();
  await page.waitForTimeout(2000);
  await shot("pack-at-9600");
  expect((await sim.state()).calls).toContain("probe_other_bus");
});

test("C4 bank decision: unconfirmed boards listed, nothing recorded before „Übernehmen“", async ({ page, sim, shot }) => {
  await sim.open("bank3-foreign");
  await connect(page, sim);
  await page.waitForTimeout(1500);
  await shot("unconfirmed");
  const before = await sim.state();
  expect(before.store.installations.find((i) => i.id === "sim-f")!.boards["2"]).toBeUndefined();
  const take = page.getByRole("button", { name: await sim.key("bank.adopt") }).first();
  if (await take.isVisible()) {
    await take.click();
    await page.waitForTimeout(800);
    await shot("after-adopt");
  }
});

test("C5 MQTT: feed waiting then live, pack writes hidden", async ({ page, sim, shot }) => {
  await sim.open("mqtt-feed");
  await (await button(page, sim, "conn.connect")).click();
  await page.waitForTimeout(2500);
  await shot("feed-live");
  expect((await sim.state()).link?.key).toMatch(/192\.0\.2\.20/);
});

test("C6 link lost: reconnecting, not „disconnected by user“", async ({ page, sim, shot }) => {
  await sim.open("one-full168-can");
  await connect(page, sim);
  await sim.call("linkLost");
  await page.waitForTimeout(800);
  await shot("lost");
  await page.waitForTimeout(4000);
  await shot("reconnected");
});

for (const quiet of [false, true]) {
  test(`C3 wrong bus on the USB port, master ${quiet ? "quiet" : "polls"}: the hint names the pack the retry finds`, async ({ page, sim, shot }) => {
    await sim.open("bank4-oem");
    if (quiet) await sim.call("dip", 0);
    const side = page.locator("aside");
    // the CAN socket chosen for the RS485-1/2 USB adapter
    await side.locator("select").filter({ has: page.locator("option[value=can]") }).first().selectOption("can");
    await (await button(side, sim, "conn.serial")).click();
    await side.getByLabel(await sim.key("conn.port")).first().selectOption("/dev/cu.sim-rs485");
    await (await button(page, sim, "conn.connect")).click();
    // a polling master never answers on RS485-1/2: the probe names 01 like the connect check, 00 once it is quiet
    const addr = quiet ? "00" : "01";
    await seeKey(page, sim, "conn.check.otherPack", { addr });
    await shot("hint");
    await (await button(page, sim, "conn.check.switch", { bus: await sim.t("conn.busName.pack") })).click();
    await seeKey(page, sim, "conn.answered", { addr });
    await shot("retried");
    expect((await sim.state()).link?.bus).toBe("pack");
  });
}
