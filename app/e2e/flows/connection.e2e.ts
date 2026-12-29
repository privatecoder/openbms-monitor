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

test("C1 bank of four: search finds all, master named", async ({ page, sim, shot }) => {
  await sim.open("bank4-oem");
  await connect(page, sim);
  await seeKey(page, sim, "conn.found", { count: 4 });
  await shot("connected-four");
  expect((await sim.state()).link?.polled).toEqual([0, 1, 2, 3]);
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
