import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { FdRead, FdSaved, FdSetting, PackIdentity, SnapshotRead, SocSnapshot } from "./api";
import { DETAIL_STALE_MS, liveCtl, sectionCtl, usableDetail, type LiveState, type SectionState } from "./fullDetectCtl";
import { SNAPSHOT_POLL_MS } from "./fullDetectLive";

/** A promise resolved or rejected from outside, to answer a request after something else happened. */
function deferred<T>() {
  let resolve!: (v: T) => void, reject!: (e: unknown) => void;
  const promise = new Promise<T>((a, b) => { resolve = a; reject = b; });
  return { promise, resolve, reject };
}
const flush = () => new Promise((r) => setTimeout(r, 0));

const FULL: PackIdentity = { version: "EMU1101-EXT Full 1.6.8", build_id: "dfec541bb319d039", read_caps: 0x7f, flags: 0xfe };
const LIGHT: PackIdentity = { version: "EMU1101-EXT Light 1.5.7", build_id: "b0b2891622f8db39", read_caps: 0x2f, flags: 0x3a };
const ACTIVE = { setting: { mode: "active", threshold_mv: 3550, spread_mv: 30 }, effective: "active" } as const;
const fdRead = (address: number, gen: number, o: Partial<FdRead> = {}): FdRead => ({
  address, gen, channel: "uart1", identity: FULL, policy: ACTIVE, serial: `SYN-${address}`,
  limits: { cells: 16, p80: 96, p2_mv: 3000, p3_mv: 3100, p4_mv: 3650, p14_cv: 5760 }, group0: 0xff, violations: [], ...o,
});

describe("the section's requests", () => {
  const setup = (gen = { v: 4 }) => {
    const reads: { address: number; gen: number; d: ReturnType<typeof deferred<FdRead>> }[] = [];
    const writes: { address: number; d: ReturnType<typeof deferred<FdSaved>> }[] = [];
    const states: SectionState[] = [];
    const ctl = sectionCtl({
      read: (address, g) => { const d = deferred<FdRead>(); reads.push({ address, gen: g, d }); return d.promise; },
      write: (_i, address) => { const d = deferred<FdSaved>(); writes.push({ address, d }); return d.promise; },
      gen: () => gen.v, errorText: (e) => String(e), violationsOf: () => undefined, saved: "saved", onChange: (s) => states.push(s),
    });
    return { ctl, reads, writes, states, gen };
  };

  it("drops a late answer for pack 01 after a switch to pack 02", async () => {
    const { ctl, reads } = setup();
    ctl.target(1); void ctl.load();
    ctl.target(2); void ctl.load();
    expect(reads.map((r) => r.address)).toEqual([1, 2]);
    reads[0].d.resolve(fdRead(1, 4));
    await flush();
    expect(ctl.state.read).toBeNull();
    reads[1].d.resolve(fdRead(2, 4));
    await flush();
    expect(ctl.state.read?.address).toBe(2);
  });

  it("asks with the connection's generation and drops an answer after a reconnect", async () => {
    const { ctl, reads, gen } = setup();
    ctl.target(1); void ctl.load();
    expect(reads[0].gen).toBe(4);
    gen.v = 5;
    reads[0].d.resolve(fdRead(1, 4));
    await flush();
    expect(ctl.state.read).toBeNull();
  });

  it("a new parameter state of the same pack drops what was shown and reads again", async () => {
    const { ctl, reads } = setup();
    ctl.target(1); void ctl.load();
    reads[0].d.resolve(fdRead(1, 4));
    await flush();
    expect(ctl.state.read?.policy.effective).toBe("active");
    // P14 written on this pack: the section is targeted again (its key changed) and reads anew
    ctl.target(1);
    expect(ctl.state.read).toBeNull();
    void ctl.load();
    reads[1].d.resolve(fdRead(1, 4, { policy: { ...ACTIVE, effective: "suspended" }, violations: [{ id: "not-below-p14", pack_cv: 5744, p14: 5740 }] }));
    await flush();
    expect(ctl.state.read?.policy.effective).toBe("suspended");
  });

  it("a save is shown only from a fresh read, never merged into the older limits", async () => {
    const { ctl, reads, writes } = setup();
    ctl.target(1); void ctl.load();
    reads[0].d.resolve(fdRead(1, 4));
    await flush();
    const oem: FdSetting = { mode: "oem", threshold_mv: 0, spread_mv: 0 };
    void ctl.save("A", oem);
    expect((ctl.state as SectionState).busy).toBe("save");
    writes[0].d.resolve({ address: 1, gen: 4, policy: { setting: oem, effective: "oem" }, serial: "SYN-1" });
    await flush();
    expect(reads.length).toBe(2);
    reads[1].d.resolve(fdRead(1, 4, { policy: { setting: oem, effective: "oem" } }));
    await flush();
    expect([ctl.state.read?.policy.effective, ctl.state.note?.text, writes.length]).toEqual(["oem", "saved", 1]);
  });

  it("a save failing after leaving the view starts no read", async () => {
    const { ctl, reads, writes, states } = setup();
    ctl.target(1); void ctl.load();
    reads[0].d.resolve(fdRead(1, 4));
    await flush();
    void ctl.save("A", { mode: "oem", threshold_mv: 0, spread_mv: 0 });
    ctl.dispose();
    const n = states.length;
    writes[0].d.reject("fd-unknown");
    await flush();
    expect([reads.length, states.length, writes.length]).toEqual([1, n, 1]);
  });

  it("a failed save after a pack switch reads nothing for the old pack", async () => {
    const { ctl, reads, writes } = setup();
    ctl.target(1); void ctl.load();
    reads[0].d.resolve(fdRead(1, 4));
    await flush();
    void ctl.save("A", { mode: "oem", threshold_mv: 0, spread_mv: 0 });
    ctl.target(2);
    writes[0].d.reject("fd-unknown");
    await flush();
    expect(reads.length).toBe(1);
  });
});

describe("the live panel's requests", () => {
  beforeEach(() => { vi.useFakeTimers(); });
  afterEach(() => { vi.useRealTimers(); });

  const snapshot = (mode = 2): SocSnapshot => ({
    status: 0, native_flags: 0, event6_raw: 0, event1: 0, event2: 0, soc_tenths: 990, current_ca: 100, pack_cv: 5685, cell_max_mv: 3556, cell_min_mv: 3548,
    native_target_cv: 5600, soc_rounded: 99, native_validity: 31, native_low: 31, native_high: 1801, ext_unexpected: false,
    ext: { high: 1801, low: 31, extra_wait: 0, candidate: 0, blocker: 7, mode },
  });
  const answer = (detail: boolean, at: number, o: Partial<SnapshotRead> = {}): SnapshotRead => ({
    address: 1, gen: 4, at_ms: at, identity: FULL, snapshot: snapshot(), policy: detail ? ACTIVE : null,
    limits: detail ? { cells: 16, p80: 96, p2_mv: 3000, p3_mv: 3100, p4_mv: 3650, p14_cv: 5760 } : null, detail_at_ms: detail ? at : null, ...o,
  });
  const setup = () => {
    const asked: { detail: boolean; gen: number; d: ReturnType<typeof deferred<SnapshotRead>> }[] = [];
    const states: LiveState[] = [];
    const gen = { v: 4 };
    const ctl = liveCtl({
      address: 1, read: (_a, detail, g) => { const d = deferred<SnapshotRead>(); asked.push({ detail, gen: g, d }); return d.promise; },
      gen: () => gen.v, now: () => Date.now(), visible: () => true, errorText: (e) => String(e), onChange: (s) => states.push(s),
    });
    return { ctl, asked, states, gen };
  };
  const answerLast = async (asked: ReturnType<typeof setup>["asked"], r: SnapshotRead) => { asked.at(-1)!.d.resolve(r); await vi.advanceTimersByTimeAsync(0); };

  it("never overlaps: a tick while a read runs is skipped, a refresh waits for it and is not lost", async () => {
    const { ctl, asked } = setup();
    ctl.start();
    expect(asked.map((a) => a.detail)).toEqual([true]);
    await vi.advanceTimersByTimeAsync(SNAPSHOT_POLL_MS);
    expect(asked.length).toBe(1);
    await answerLast(asked, answer(true, Date.now()));
    await vi.advanceTimersByTimeAsync(SNAPSHOT_POLL_MS);
    expect(asked.map((a) => a.detail)).toEqual([true, false]);
    // the click during the periodic read
    ctl.refresh();
    expect(asked.length).toBe(2);
    await answerLast(asked, answer(false, Date.now()));
    expect(asked.map((a) => a.detail)).toEqual([true, false, true]);
    await answerLast(asked, answer(true, Date.now()));
    expect(ctl.state.detail?.policy?.effective).toBe("active");
    ctl.stop();
  });

  it("drops a Full setting at once when a Light answers at the address, and never keeps a policy for Light", async () => {
    const { ctl, asked } = setup();
    ctl.start();
    await answerLast(asked, answer(true, Date.now()));
    expect(ctl.state.detail?.policy).not.toBeNull();
    await vi.advanceTimersByTimeAsync(SNAPSHOT_POLL_MS);
    await answerLast(asked, answer(false, Date.now(), { identity: LIGHT, snapshot: { ...snapshot(), ext: null } }));
    expect(ctl.state.detail).toBeNull();
    // the next tick reads the details again; an answer for Light never carries a setting into the panel
    await vi.advanceTimersByTimeAsync(SNAPSHOT_POLL_MS);
    expect(asked.at(-1)!.detail).toBe(true);
    await answerLast(asked, answer(true, Date.now(), { identity: LIGHT, snapshot: { ...snapshot(), ext: null }, policy: ACTIVE }));
    expect(ctl.state.detail?.policy).toBeNull();
    ctl.stop();
  });

  it("re-reads the setting once a later sample disagrees, and when it is older than its bound", async () => {
    const { ctl, asked } = setup();
    ctl.start();
    await answerLast(asked, answer(true, Date.now()));
    await vi.advanceTimersByTimeAsync(SNAPSHOT_POLL_MS);
    // the evaluation now reports suspended while the setting read said Active: no endless lag, read it again
    await answerLast(asked, answer(false, Date.now(), { snapshot: snapshot(3) }));
    await vi.advanceTimersByTimeAsync(SNAPSHOT_POLL_MS);
    expect(asked.at(-1)!.detail).toBe(true);
    await answerLast(asked, answer(true, Date.now(), { snapshot: snapshot(3), policy: { ...ACTIVE, effective: "suspended" } }));
    // agreeing again: periodic reads without the setting, until it is older than its bound
    await vi.advanceTimersByTimeAsync(SNAPSHOT_POLL_MS);
    expect(asked.at(-1)!.detail).toBe(false);
    await answerLast(asked, answer(false, Date.now(), { snapshot: snapshot(3) }));
    await vi.advanceTimersByTimeAsync(DETAIL_STALE_MS);
    await answerLast(asked, answer(false, Date.now(), { snapshot: snapshot(3) }));
    await vi.advanceTimersByTimeAsync(SNAPSHOT_POLL_MS);
    expect(asked.at(-1)!.detail).toBe(true);
    // and a stale detail is not used for statements meanwhile
    expect(usableDetail({ ...ctl.state, detail: { ...ctl.state.detail!, at_ms: Date.now() - DETAIL_STALE_MS - 1 } }, Date.now())).toBeNull();
    ctl.stop();
  });

  it("asks with the generation of the moment, drops an answer after a reconnect, and says nothing after stop", async () => {
    const { ctl, asked, states, gen } = setup();
    ctl.start();
    expect(asked[0].gen).toBe(4);
    gen.v = 5;
    await answerLast(asked, answer(true, Date.now()));
    expect(ctl.state.read).toBeNull();
    await vi.advanceTimersByTimeAsync(SNAPSHOT_POLL_MS);
    expect(asked.at(-1)!.gen).toBe(5);
    ctl.stop();
    const n = states.length;
    await answerLast(asked, answer(true, Date.now(), { gen: 5 }));
    await vi.advanceTimersByTimeAsync(SNAPSHOT_POLL_MS * 3);
    expect([states.length, asked.length]).toEqual([n, 2]);
  });
});
