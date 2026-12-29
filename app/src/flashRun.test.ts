import { beforeEach, describe, expect, it } from "vitest";
import type { FirmwareDone, FirmwareImage, FlashComparison, Recheck } from "./api";
import { beginRun, getRun, held, listenRun, postAlive, postEnd, postReread, postRows, postScanned, resetRun, runDone, runProgress, runRefused, runStarted, seriesBegin, seriesStop, waitDone } from "./flashRun";

const image = { release: "16.06.13", device: "EMU1101", bytes: 1, blocks: 1, sha256: "a", kind: "original", custom: false } as FirmwareImage;
const other = { ...image, release: "16.05.01", sha256: "b" } as FirmwareImage;
const info = (v: string) => ({ device_name: "SYN", firmware_version: v, can_protocol: "" });
const cmp = (verdict: FlashComparison["verdict"]) => ({ verdict } as FlashComparison);
const done = (o: Partial<FirmwareDone> = {}): FirmwareDone => ({ ok: true, error: null, stage: null, written: true, before: info("16.05"), after: info("16.06"), log: "x.log", pending: false, comparison: cmp("same"), identity: "match", ...o });
const target = (address: number, o: { installation?: string | null; port?: string; bench?: boolean; image?: FirmwareImage } = {}) =>
  ({ address, image: o.image ?? image, checked: null, bench: o.bench ?? false, installation: o.installation === undefined ? "A" : o.installation, port: o.port ?? "serial:/dev/x" });
const read = (o: Partial<Recheck> = {}) => ({ bus: "quiet" as const, error: null, version: "16.06", name: "SYN", comparison: cmp("same"), identity: "match" as const, mismatch: null, ...o });
let attempt = 0;
// one flash from its start to its end, numbered like the backend's
const flash = (address: number, d: Partial<FirmwareDone> = {}, o: Parameters<typeof target>[1] = {}) => {
  const n = ++attempt;
  beginRun(target(address, o)); runStarted({ bank: "match", attempt: n }); runDone(done({ attempt: n, ...d }));
};
const states = () => postRows(getRun().post!).map((r) => [r.address, r.state]);

beforeEach(() => { resetRun(); attempt = 0; });

describe("the firmware run at app level", () => {
  it("the end event releases the lock exactly once, whatever view is open", async () => {
    // the one listener is the app's: the view that started the flash is not needed for its end
    let deliver: (d: FirmwareDone) => void = () => {};
    const off = listenRun({ onFirmwareProgress: async () => () => {}, onFirmwareDone: async (f) => { deliver = f; return () => {}; }, onFirmwareBusy: async () => () => {} });
    await Promise.resolve();
    beginRun(target(3)); runStarted({ bank: "match", attempt: 1 });
    expect(held(getRun())).toBe(true);
    deliver(done({ attempt: 1 }));
    expect(held(getRun())).toBe(false);
    expect(getRun().last).toMatchObject({ id: 1, installation: "A", bench: false });
    expect(getRun().done?.ok).toBe(true);
    off();
  });
  it("a refused start leaves nothing running; a series holds the port between its packs", async () => {
    beginRun(target(1)); runRefused();
    expect(held(getRun())).toBe(false);
    expect(getRun().flashed).toBeNull();
    seriesBegin(); beginRun(target(1)); runStarted({ bank: "match", attempt: 1 });
    const end = waitDone();
    runDone(done({ attempt: 1 }));
    expect((await end).ok).toBe(true);
    expect(held(getRun())).toBe(true);
    seriesStop();
    expect(held(getRun())).toBe(false);
  });
  it("an end before the start's answer belongs to the run begun, with its installation and port", () => {
    beginRun(target(2, { installation: "B", port: "serial:/dev/y" }));
    runDone(done({ attempt: 7 }));
    runStarted({ bank: "match", attempt: 7 });
    expect(getRun().last).toMatchObject({ installation: "B", port: "serial:/dev/y", bench: false });
    expect(getRun().post).toMatchObject({ installation: "B", rows: [{ address: 2 }] });
  });
  it("a new run never shows the previous target, and a repeated or foreign end is not taken", () => {
    flash(1);
    beginRun(target(5, { installation: null, bench: true }));
    expect(getRun().flashed).toMatchObject({ address: 5, bench: true, attempt: null });
    runStarted({ bank: "none", attempt: 2 });
    // the first run's end again, and another run's: neither ends this one
    runDone(done({ attempt: 1 }));
    runDone(done({ attempt: 9 }));
    expect(held(getRun())).toBe(true);
    runProgress({ attempt: 9, stage: "block", block: 1, total: 2 });
    expect(getRun().progress).toBeNull();
    runProgress({ attempt: 2, stage: "block", block: 1, total: 2 });
    expect(getRun().progress?.block).toBe(1);
    runDone(done({ attempt: 2 }));
    expect(held(getRun())).toBe(false);
    runDone(done({ attempt: 2 }));
    expect(getRun().last?.id).toBe(2);
  });
});

describe("the post-flash check", () => {
  it("lists each flashed address with its result, and the rest of the search before it", () => {
    postScanned("A", "serial:/dev/x", [0, 1, 2, 3]);
    flash(1);
    flash(2, { comparison: cmp("incomplete") });
    flash(3, { ok: false, written: true, comparison: null, identity: "unchecked" });
    expect(states()).toEqual([[0, "untouched"], [1, "verified"], [2, "unconfirmed"], [3, "failed"]]);
    // a full re-read with the identity of its image checked again settles the unconfirmed one
    postReread(getRun().post!.id, 2, read());
    expect(postRows(getRun().post!).find((r) => r.address === 2)?.state).toBe("verified");
    postReread(getRun().post!.id, 1, read({ comparison: cmp("differs") }));
    expect(postRows(getRun().post!).find((r) => r.address === 1)?.state).toBe("changed");
  });
  it("a re-read's „same“ alone never verifies: the identity, the image's version and the stored proof count apart", () => {
    // no identity where one was expected
    flash(1, { identity: "unchecked", comparison: cmp("incomplete") });
    const id = getRun().post!.id;
    postReread(id, 1, read({ identity: "unchecked" }));
    expect(postRows(getRun().post!)[0]).toMatchObject({ state: "unconfirmed", why: ["identity"] });
    // another identity or version than the image written
    postReread(id, 1, read({ identity: "mismatch", mismatch: "16.05" }));
    expect(postRows(getRun().post!)[0].state).toBe("changed");
    // the proof was not stored: a re-read does not store it
    flash(2, { evidence: { ambiguous: false, error: "disk full" } });
    postReread(id, 2, read());
    expect(postRows(getRun().post!).find((r) => r.address === 2)).toMatchObject({ state: "unconfirmed", why: ["evidence"] });
  });
  it("a read on a busy bus, a monitor or a failed read settles nothing and loses no warning", () => {
    flash(2, { comparison: cmp("differs") });
    const id = getRun().post!.id;
    for (const r of [read({ bus: "traffic", comparison: null, identity: null }), read({ bus: "monitor", comparison: null, identity: null }), { error: "timeout" }]) {
      postReread(id, 2, r);
      expect(postRows(getRun().post!)[0].state).toBe("changed");
    }
    expect(getRun().post!.rows[0].reread?.error).toBe("timeout");
  });
  it("keeps a pack that went silent, and an open bootloader record stays open", () => {
    postScanned("A", "serial:/dev/x", [0, 1]);
    flash(0);
    // 01 does not answer the next search: it stays listed
    postScanned("A", "serial:/dev/x", [0]);
    expect(states()).toEqual([[0, "verified"], [1, "untouched"]]);
    postScanned("A", "serial:/dev/x", [0, 3]);
    expect(postRows(getRun().post!).map((r) => r.address)).toEqual([0, 1, 3]);
    expect(postRows(getRun().post!, (a) => a === 0)[0].state).toBe("pending");
  });
  it("each row keeps its own image; a search or flash elsewhere leaves the check as it is", () => {
    flash(1);
    flash(2, {}, { image: other });
    expect(getRun().post!.rows.map((r) => r.flash?.image.release)).toEqual(["16.06.13", "16.05.01"]);
    flash(0, {}, { installation: null, bench: true });
    postScanned("B", "serial:/dev/x", [0, 1, 4]);
    expect(postRows(getRun().post!).map((r) => r.address)).toEqual([1, 2]);
    flash(4, {}, { installation: "B" });
    expect(getRun().post).toMatchObject({ installation: "B", rows: [{ address: 4 }] });
  });
  it("a read of an ended or replaced check is dropped", () => {
    flash(1, { comparison: cmp("incomplete") });
    const id = getRun().post!.id;
    postEnd();
    expect(postAlive(id)).toBe(false);
    flash(1, { comparison: cmp("incomplete") });
    postReread(id, 1, read());
    expect(postRows(getRun().post!)[0].state).toBe("unconfirmed");
  });
});
