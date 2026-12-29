import { beforeEach, describe, expect, it } from "vitest";
import type { FirmwareDone, FirmwareImage, FlashComparison, Recheck } from "./api";
import { beginRun, getRun, held, listenRun, postAlive, postEnd, postReread, postRows, postScanned, readInTurn, resetRun, runDone, runProgress, runRefused, runStarted, seriesBegin, seriesStop, waitDone } from "./flashRun";

const image = { release: "16.06.13", device: "EMU1101", bytes: 1, blocks: 1, sha256: "a", kind: "original", custom: false } as FirmwareImage;
const other = { ...image, release: "16.05.01", sha256: "b" } as FirmwareImage;
const info = (v: string) => ({ device_name: "SYN", firmware_version: v, can_protocol: "" });
const cmp = (verdict: FlashComparison["verdict"]) => ({ verdict } as FlashComparison);
const done = (o: Partial<FirmwareDone> = {}): FirmwareDone => ({ ok: true, error: null, stage: null, written: true, before: info("16.05"), after: info("16.06"), log: "x.log", pending: false, comparison: cmp("same"), identity: "match", ...o });
const target = (address: number, o: { installation?: string | null; port?: string; bench?: boolean; image?: FirmwareImage } = {}) =>
  ({ address, image: o.image ?? image, checked: null, bench: o.bench ?? false, installation: o.installation === undefined ? "A" : o.installation, port: o.port ?? "serial:/dev/x" });
const read = (o: Partial<Recheck> & { version?: string | null } = {}) => ({ bus: "quiet" as const, error: null, version: "16.06", name: "SYN", comparison: cmp("same"), identity: "match" as const, mismatch: null, ...o });
let attempt = 0;
// one flash from its start to its end, numbered like the backend's
const flash = (address: number, d: Partial<FirmwareDone> = {}, o: Parameters<typeof target>[1] = {}) => {
  const n = ++attempt;
  const tok = beginRun(target(address, o)); runStarted(tok, { bank: "match", attempt: n }); runDone(done({ attempt: n, ...d }));
};
const states = () => postRows(getRun().post!).map((r) => [r.address, r.state]);

beforeEach(() => { resetRun(); attempt = 0; });

describe("the firmware run at app level", () => {
  it("the end event releases the lock exactly once, whatever view is open", async () => {
    // the one listener is the app's: the view that started the flash is not needed for its end
    let deliver: (d: FirmwareDone) => void = () => {};
    const off = listenRun({ onFirmwareProgress: async () => () => {}, onFirmwareDone: async (f) => { deliver = f; return () => {}; }, onFirmwareBusy: async () => () => {} });
    await Promise.resolve();
    const tok = beginRun(target(3)); runStarted(tok, { bank: "match", attempt: 1 });
    expect(held(getRun())).toBe(true);
    deliver(done({ attempt: 1 }));
    expect(held(getRun())).toBe(false);
    expect(getRun().last).toMatchObject({ id: 1, installation: "A", bench: false });
    expect(getRun().done?.ok).toBe(true);
    off();
  });
  it("a refused start leaves nothing running; a series holds the port between its packs", async () => {
    runRefused(beginRun(target(1)));
    expect(held(getRun())).toBe(false);
    expect(getRun().flashed).toBeNull();
    seriesBegin(); const tok = beginRun(target(1)); runStarted(tok, { bank: "match", attempt: 1 });
    const end = waitDone(tok);
    runDone(done({ attempt: 1 }));
    expect((await end).ok).toBe(true);
    expect(held(getRun())).toBe(true);
    seriesStop();
    expect(held(getRun())).toBe(false);
  });
  it("an open series confirmation holds the release of that installation's master only", async () => {
    const { seriesConfirming, seriesHolds } = await import("./flashRun");
    seriesConfirming("A");
    expect(seriesHolds(getRun(), "A")).toBe(true);
    expect(seriesHolds(getRun(), "B")).toBe(false);
    seriesConfirming(null);
    expect(seriesHolds(getRun(), "A")).toBe(false);
    seriesBegin();
    expect(seriesHolds(getRun(), "A")).toBe(true);
    seriesStop();
  });
  it("an end before the start's answer belongs to the run begun, with its installation and port", () => {
    const tok = beginRun(target(2, { installation: "B", port: "serial:/dev/y" }));
    runDone(done({ attempt: 7 }));
    runStarted(tok, { bank: "match", attempt: 7 });
    expect(getRun().last).toMatchObject({ installation: "B", port: "serial:/dev/y", bench: false });
    expect(getRun().post).toMatchObject({ installation: "B", rows: [{ address: 2 }] });
  });
  it("a new run never shows the previous target, and a repeated or foreign end is not taken", () => {
    flash(1);
    const tok = beginRun(target(5, { installation: null, bench: true }));
    expect(getRun().flashed).toMatchObject({ address: 5, bench: true, attempt: null });
    runStarted(tok, { bank: "none", attempt: 2 });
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
  it("a start answer that comes after its run ended and the next series row began never lands on that row", async () => {
    seriesBegin();
    // row A: its end comes before its start's answer
    const a = beginRun(target(1));
    const endA = waitDone(a);
    runProgress({ attempt: 1, stage: "block", block: 0, total: 2 });
    runDone(done({ attempt: 1 }));
    expect((await endA).attempt).toBe(1);
    // row B begins, then A's late start answer and a late progress of A arrive
    const b = beginRun(target(2));
    const endB = waitDone(b);
    runStarted(a, { bank: "match", attempt: 1 });
    runProgress({ attempt: 1, stage: "block", block: 1, total: 2 });
    expect(getRun().flashed).toMatchObject({ address: 2, attempt: null });
    expect(getRun().progress).toBeNull();
    // B's own events are taken, its end releases the run and resolves the series' wait for B
    runStarted(b, { bank: "match", attempt: 2 });
    runProgress({ attempt: 2, stage: "block", block: 1, total: 2 });
    expect(getRun().progress?.block).toBe(1);
    runDone(done({ attempt: 2 }));
    expect((await endB).attempt).toBe(2);
    expect(getRun().running).toBe(false);
    expect(getRun().post!.rows.map((r) => [r.address, r.flash?.attempt])).toEqual([[1, 1], [2, 2]]);
    // a late refusal of A never ends B's shown run
    runRefused(a);
    expect(getRun().flashed?.address).toBe(2);
    seriesStop();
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
    postReread(getRun().post!.id, 2, 2, read());
    expect(postRows(getRun().post!).find((r) => r.address === 2)?.state).toBe("verified");
    postReread(getRun().post!.id, 1, 1, read({ comparison: cmp("differs") }));
    expect(postRows(getRun().post!).find((r) => r.address === 1)?.state).toBe("changed");
  });
  it("a verified pack that does not answer a later read keeps its result, marked as no answer now", () => {
    flash(1);
    const id = getRun().post!.id;
    postReread(id, 1, 1, { ...read(), version: null, name: null, identity: null, comparison: null });
    expect(postRows(getRun().post!)[0]).toMatchObject({ state: "verified", silentNow: true });
    // the answer slot shows only this read: no build of an earlier comparison
    expect(postRows(getRun().post!)[0].row?.reread?.build).toBeNull();
    // a port that could not be opened is no silence of the pack: said by the read, not as „keine Antwort“
    postReread(id, 1, 1, { error: "port busy" });
    expect(postRows(getRun().post!)[0]).toMatchObject({ state: "verified", notNow: true });
    expect(postRows(getRun().post!)[0].silentNow).toBeUndefined();
    postReread(id, 1, 1, read());
    expect(postRows(getRun().post!)[0].silentNow).toBeUndefined();
    expect(postRows(getRun().post!)[0].notNow).toBeUndefined();
  });
  it("a re-read's „same“ alone never verifies: the identity, the image's version and the stored proof count apart", () => {
    // no identity where one was expected
    flash(1, { identity: "unchecked", comparison: cmp("incomplete") });
    const id = getRun().post!.id;
    postReread(id, 1, 1, read({ identity: "unchecked" }));
    expect(postRows(getRun().post!)[0]).toMatchObject({ state: "unconfirmed", why: ["identity"] });
    // another identity or version than the image written
    postReread(id, 1, 1, read({ identity: "mismatch", mismatch: "16.05" }));
    expect(postRows(getRun().post!)[0].state).toBe("changed");
    // the proof was not stored: a re-read does not store it
    flash(2, { evidence: { ambiguous: false, error: "disk full" } });
    postReread(id, 2, 2, read());
    expect(postRows(getRun().post!).find((r) => r.address === 2)).toMatchObject({ state: "unconfirmed", why: ["evidence"] });
  });
  it("a listed build whose identity was missing at its flash owes the proof: a later matching read leaves it open", () => {
    // the application returned, the identity did not: the backend stored no proof („absent“)
    flash(3, { identity: "unchecked", comparison: cmp("incomplete"), evidence: { ambiguous: false, error: null, proof: "absent" } });
    postReread(getRun().post!.id, 3, 1, read());
    expect(postRows(getRun().post!)[0]).toMatchObject({ state: "unconfirmed", why: ["evidence"] });
    expect(getRun().post!.rows[0].flash?.proof).toBe("absent");
    // stored with the flash: green
    flash(4, { evidence: { ambiguous: false, error: null, proof: "stored" } });
    expect(postRows(getRun().post!).find((r) => r.address === 4)?.state).toBe("verified");
  });
  it("an unknown custom image is verified only as restart, board and values, never as its version", () => {
    flash(1, {}, { image: { ...image, kind: "custom", custom: true } });
    expect(postRows(getRun().post!)[0]).toMatchObject({ state: "verified", custom: true });
    flash(2);
    expect(postRows(getRun().post!)[1].custom).toBeUndefined();
  });
  it("a read on a busy bus, a monitor or a failed read settles nothing and loses no warning", () => {
    flash(2, { comparison: cmp("differs") });
    const id = getRun().post!.id;
    for (const r of [read({ bus: "traffic", comparison: null, identity: null }), read({ bus: "monitor", comparison: null, identity: null }), { error: "timeout" }]) {
      postReread(id, 2, 1, r);
      expect(postRows(getRun().post!)[0].state).toBe("changed");
    }
    expect(getRun().post!.rows[0].reread?.error).toBe("timeout");
  });
  it("a conflicting build without 0x51 overrides the flash match even with equal data", () => {
    flash(1, { comparison: cmp("incomplete"), evidence: { ambiguous: false, error: null, proof: "stored" } });
    const id = getRun().post!.id;
    postReread(id, 1, 1, read({ version: null, identity: "mismatch", mismatch: "different build" }));
    expect(states()).toEqual([[1, "changed"]]);
    postReread(id, 1, 1, read({ version: null, identity: "unchecked" }));
    expect(states()).toEqual([[1, "changed"]]);
    postReread(id, 1, 1, read());
    expect(states()).toEqual([[1, "verified"]]);
  });
  it("a quiet but partial re-read keeps a known difference: a wrong build, or changed data", () => {
    flash(2, { identity: "mismatch", mismatch: "16.05", comparison: cmp("differs") });
    flash(3, { comparison: cmp("differs") });
    const id = getRun().post!.id;
    // the listen was quiet, 0x51 timed out (identity unchecked) and 0x47 too (comparison incomplete)
    postReread(id, 2, 1, read({ identity: "unchecked", mismatch: null, comparison: cmp("incomplete"), version: null }));
    postReread(id, 3, 2, read({ comparison: cmp("incomplete") }));
    expect(postRows(getRun().post!).map((r) => [r.address, r.state])).toEqual([[2, "changed"], [3, "changed"]]);
    expect(getRun().post!.rows[0]).toMatchObject({ identity: "mismatch", mismatch: "16.05", comparison: { verdict: "differs" } });
    // a conclusive read of the same attempt settles it
    postReread(id, 3, 2, read());
    expect(postRows(getRun().post!).find((r) => r.address === 3)?.state).toBe("verified");
  });
  it("a reply for an earlier attempt, or for a row that was untouched when it was sent, is rejected", () => {
    postScanned("A", "serial:/dev/x", [0, 1]);
    flash(1, { comparison: cmp("differs") });
    const id = getRun().post!.id;
    // a read of 01 sent for attempt 1, then 01 flashed again (attempt 2): the old reply is dropped
    flash(1, { comparison: cmp("incomplete") });
    postReread(id, 1, 1, read({ comparison: cmp("differs") }));
    expect(getRun().post!.rows.find((r) => r.address === 1)).toMatchObject({ flash: { attempt: 2 }, comparison: { verdict: "incomplete" } });
    // a read of the untouched 00 sent, then 00 flashed: the reply of the untouched row is dropped
    flash(0, { comparison: cmp("differs") });
    postReread(id, 0, null, read());
    expect(postRows(getRun().post!).find((r) => r.address === 0)?.state).toBe("changed");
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
  it("„Read all“ reads on a connection that was there at the start, and stops at a change, a lock or the end", async () => {
    const rows = [0, 1, 2].map((address) => ({ address, attempt: null }));
    const run = async (o: { link?: (n: number) => string; locked?: (n: number) => boolean; alive?: (n: number) => boolean }) => {
      const done: number[] = [];
      await readInTurn(rows, { alive: () => o.alive?.(done.length) ?? true, link: () => o.link?.(done.length) ?? "true|4", locked: () => o.locked?.(done.length) ?? false },
        async (a) => { done.push(a); });
      return done;
    };
    // connected over the CAN socket's adapter at the start (the button open): every address is read
    expect(await run({})).toEqual([0, 1, 2]);
    // a reconnect after the first read: the rest is not read
    expect(await run({ link: (n) => (n === 0 ? "false|4" : "true|5") })).toEqual([0]);
    // locked meanwhile (the monitor polls RS485-1/2 now), or the view or check ended
    expect(await run({ locked: (n) => n >= 2 })).toEqual([0, 1]);
    expect(await run({ alive: (n) => n < 1 })).toEqual([0]);
  });
  it("a read of an ended or replaced check is dropped", () => {
    flash(1, { comparison: cmp("incomplete") });
    const id = getRun().post!.id;
    postEnd();
    expect(postAlive(id)).toBe(false);
    flash(1, { comparison: cmp("incomplete") });
    postReread(id, 1, 2, read());
    expect(postRows(getRun().post!)[0].state).toBe("unconfirmed");
  });
});
