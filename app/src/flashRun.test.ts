import { beforeEach, describe, expect, it } from "vitest";
import type { FirmwareDone, FirmwareImage, FlashComparison } from "./api";
import { beginRun, getRun, held, listenRun, postReread, postRows, postScanned, resetRun, runDone, runRefused, runStarted, seriesBegin, seriesStop, waitDone } from "./flashRun";

const image = { release: "16.06.13", device: "EMU1101", bytes: 1, blocks: 1, sha256: "a", kind: "original", custom: false } as FirmwareImage;
const info = (v: string) => ({ device_name: "SYN", firmware_version: v, can_protocol: "" });
const cmp = (verdict: FlashComparison["verdict"]) => ({ verdict } as FlashComparison);
const done = (o: Partial<FirmwareDone> = {}): FirmwareDone => ({ ok: true, error: null, stage: null, written: true, before: info("16.05"), after: info("16.06"), log: "x.log", pending: false, comparison: cmp("same"), ...o });
const target = (address: number, o: { installation?: string | null; port?: string; bench?: boolean } = {}) =>
  ({ address, image, checked: null, bank: "match", bench: o.bench ?? false, installation: o.installation === undefined ? "A" : o.installation, port: o.port ?? "serial:/dev/x" });

beforeEach(resetRun);

describe("the firmware run at app level", () => {
  it("the end event releases the lock exactly once, whatever view is open", async () => {
    // the one listener is the app's: the view that started the flash is not needed for its end
    let deliver: (d: FirmwareDone) => void = () => {};
    const off = listenRun({ onFirmwareProgress: async () => () => {}, onFirmwareDone: async (f) => { deliver = f; return () => {}; }, onFirmwareBusy: async () => () => {} });
    await Promise.resolve();
    beginRun(); runStarted(target(3));
    expect(held(getRun())).toBe(true);
    deliver(done());
    expect(held(getRun())).toBe(false);
    expect(getRun().last).toMatchObject({ id: 1, installation: "A", bench: false });
    expect(getRun().done?.ok).toBe(true);
    off();
  });
  it("a refused start leaves nothing running; a series holds the port between its packs", async () => {
    beginRun(); runRefused();
    expect(held(getRun())).toBe(false);
    seriesBegin(); beginRun(); runStarted(target(1));
    const end = waitDone();
    runDone(done());
    expect((await end).ok).toBe(true);
    expect(held(getRun())).toBe(true);
    seriesStop();
    expect(held(getRun())).toBe(false);
  });
});

describe("the post-flash check", () => {
  it("lists each flashed address with its result, and the untouched ones of the latest search", () => {
    postScanned("A", "serial:/dev/x", [0, 1, 2, 3]);
    beginRun(); runStarted(target(1)); runDone(done());
    beginRun(); runStarted(target(2)); runDone(done({ comparison: cmp("incomplete") }));
    beginRun(); runStarted(target(3)); runDone(done({ ok: false, written: true, comparison: null }));
    const p = getRun().post!;
    expect(postRows(p, getRun().scan).map((r) => [r.address, r.state])).toEqual([[0, "untouched"], [1, "verified"], [2, "unconfirmed"], [3, "failed"]]);
    // a full re-read settles the unconfirmed one, a difference marks it changed
    postReread("A", "serial:/dev/x", 2, { quiet: true, version: "16.06", name: "SYN", comparison: cmp("same") });
    expect(postRows(getRun().post!, getRun().scan).find((r) => r.address === 2)?.state).toBe("verified");
    postReread("A", "serial:/dev/x", 1, { quiet: true, version: "16.06", name: "SYN", comparison: cmp("differs") });
    expect(postRows(getRun().post!, getRun().scan).find((r) => r.address === 1)?.state).toBe("changed");
  });
  it("a read on a busy bus or a failed read settles nothing; an untouched pack keeps its state with its read", () => {
    postScanned("A", "serial:/dev/x", [0, 2]);
    beginRun(); runStarted(target(2)); runDone(done({ comparison: cmp("incomplete") }));
    postReread("A", "serial:/dev/x", 2, { quiet: false, version: null, name: null, comparison: null });
    expect(postRows(getRun().post!, getRun().scan).find((r) => r.address === 2)?.state).toBe("unconfirmed");
    postReread("A", "serial:/dev/x", 2, { error: "timeout" });
    expect(postRows(getRun().post!, getRun().scan).find((r) => r.address === 2)?.row?.reread?.error).toBe("timeout");
    postReread("A", "serial:/dev/x", 0, { quiet: true, version: "16.06", name: "SYN", comparison: null });
    const untouched = postRows(getRun().post!, getRun().scan).find((r) => r.address === 0);
    expect(untouched?.state).toBe("untouched");
    expect(untouched?.row?.reread?.version).toBe("16.06");
  });
  it("belongs to one installation and port: a bench flash or another installation starts nothing there", () => {
    beginRun(); runStarted(target(1)); runDone(done());
    beginRun(); runStarted(target(0, { installation: null, bench: true })); runDone(done());
    expect(getRun().post?.rows.map((r) => r.address)).toEqual([1]);
    beginRun(); runStarted(target(4, { installation: "B" })); runDone(done());
    expect(getRun().post).toMatchObject({ installation: "B", rows: [{ address: 4 }] });
    // a search of another installation is not this check's
    postScanned("A", "serial:/dev/x", [0, 1]);
    expect(postRows(getRun().post!, getRun().scan).map((r) => r.address)).toEqual([4]);
  });
});
