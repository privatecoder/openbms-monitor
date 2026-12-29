import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { FdRead, FdSaved, FdSetting, PackIdentity, SnapshotRead, SocSnapshot } from "./api";
import { DETAIL_RETRY_MS, DETAIL_STALE_MS, liveCtl, liveEffect, sectionCtl, sectionEffect, usableDetail, type LiveState, type SectionDeps, type SectionState } from "./fullDetectCtl";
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
const OEM: FdSetting = { mode: "oem", threshold_mv: 0, spread_mv: 0 };
const fdRead = (address: number, gen: number, o: Partial<FdRead> = {}): FdRead => ({
  address, gen, channel: "uart1", identity: FULL, policy: ACTIVE, serial: `SYN-${address}`,
  limits: { cells: 16, p80: 96, p2_mv: 3000, p3_mv: 3100, p4_mv: 3650, p14_cv: 5760 }, group0: 0xff, violations: [], ...o,
});

/** One fake backend for every section controller of a test, counting the requests. */
function backend(gen = { v: 4 }) {
  const reads: { address: number; gen: number; d: ReturnType<typeof deferred<FdRead>> }[] = [];
  const writes: { address: number; gen: number; d: ReturnType<typeof deferred<FdSaved>> }[] = [];
  const states: SectionState[] = [];
  const deps = (address: number): SectionDeps => ({
    address, gen: () => gen.v,
    read: (a, g) => { const d = deferred<FdRead>(); reads.push({ address: a, gen: g, d }); return d.promise; },
    write: (_i, a, _s, _e, _b, g) => { const d = deferred<FdSaved>(); writes.push({ address: a, gen: g, d }); return d.promise; },
    errorText: (e) => String(e), violationsOf: () => undefined, preWrite: (e) => String(e) === "write-locked",
    texts: { saved: "saved", otherBoard: "other", unidentified: "unidentified", nothingWritten: "nothing written" }, onChange: (s) => states.push(s),
  });
  return { reads, writes, states, gen, deps };
}

describe("the section's requests", () => {
  it("StrictMode: setup, cleanup, setup again, a switch and a reload all reach the backend", async () => {
    const b = backend();
    let bound: ReturnType<typeof sectionCtl> | null = null;
    const bind = (c: typeof bound) => { bound = c; };
    // setup → cleanup → setup (React's development replay), then the answers
    const clean1 = sectionEffect(b.deps(1), bind);
    clean1();
    const clean2 = sectionEffect(b.deps(1), bind);
    expect(b.reads.map((r) => r.address)).toEqual([1, 1]);
    b.reads[0].d.resolve(fdRead(1, 4));
    b.reads[1].d.resolve(fdRead(1, 4));
    await flush();
    expect(bound!.state.read?.address).toBe(1);
    // a switch to pack 00: the cleanup of 01, a setup of 00
    clean2();
    const clean3 = sectionEffect(b.deps(0), bind, "new limits");
    // The revision effect in the same commit as the pack switch must not issue a second read.
    void bound!.refresh("new limits");
    expect(b.reads).toHaveLength(3);
    b.reads[2].d.resolve(fdRead(0, 4));
    await flush();
    expect(bound!.state.read?.address).toBe(0);
    // the reload button reaches the live controller
    void bound!.load();
    expect(b.reads.length).toBe(4);
    clean3();
    expect(bound).toBeNull();
  });

  it("drops a late answer for another pack and after a reconnect, and asks nothing on the new connection", async () => {
    const b = backend();
    const c = sectionCtl(b.deps(1));
    void c.load();
    expect(b.reads[0].gen).toBe(4);
    // an answer for another address is not this pack's
    b.reads[0].d.resolve(fdRead(2, 4));
    await flush();
    expect(c.state.read).toBeNull();
    void c.load();
    b.gen.v = 5;
    b.reads[1].d.resolve(fdRead(1, 4));
    await flush();
    expect(c.state.read).toBeNull();
    // pinned to generation 4: no further request once the connection changed
    void c.load();
    void c.save("A", OEM);
    expect([b.reads.length, b.writes.length]).toEqual([2, 0]);
  });

  it("keeps the save's outcome through a parameter refresh and reads only after it settles", async () => {
    const b = backend();
    const c = sectionCtl(b.deps(1));
    void c.load();
    b.reads[0].d.resolve(fdRead(1, 4));
    await flush();
    void c.save("A", OEM);
    // a parameter state change while the save runs: no read under it
    void c.refresh();
    expect([b.reads.length, c.state.busy]).toEqual([1, "save"]);
    b.writes[0].d.reject("fd-persist");
    await flush();
    expect(b.reads.length).toBe(2);
    b.reads[1].d.resolve(fdRead(1, 4));
    await flush();
    expect([c.state.note?.text, c.state.note?.tone]).toEqual(["fd-persist", "error"]);
    // a later refresh (an unrelated write ended) keeps the note
    void c.refresh();
    b.reads[2].d.resolve(fdRead(1, 4));
    await flush();
    expect(c.state.note?.text).toBe("fd-persist");
  });

  it("discards the draft on a different or unidentified board or build at the same address", async () => {
    for (const change of [{ serial: "SYN-B" }, { serial: null }, { identity: { ...FULL, build_id: "new" } }]) {
      const b = backend();
      const c = sectionCtl(b.deps(1));
      void c.load();
      b.reads[0].d.resolve(fdRead(1, 4));
      await flush();
      c.edit({ mode: "oem" });
      void c.refresh("limits");
      b.reads[1].d.resolve(fdRead(1, 4));
      await flush();
      expect(c.state.draft?.mode).toBe("oem");
      void c.load();
      b.reads[2].d.resolve(fdRead(1, 4, change));
      await flush();
      expect(c.state.draft?.mode).toBe("active");
      c.edit({ mode: "monitor" });
      void c.refresh("new");
      b.reads[3].d.resolve(fdRead(1, 4));
      await flush();
      expect(c.state.draft?.mode).toBe("active");
    }
  });

  it("pins the save through overlapping and later refreshes", async () => {
    const b = backend();
    const c = sectionCtl(b.deps(1));
    void c.load();
    b.reads[0].d.resolve(fdRead(1, 4));
    await flush();
    void c.save("A", OEM);
    b.writes[0].d.resolve({ address: 1, gen: 4, serial: "SYN-1", policy: { setting: OEM, effective: "oem" } });
    await flush();
    void c.refresh("during");
    expect([b.reads.length, c.state.busy]).toEqual([2, "save"]);
    b.reads[1].d.resolve(fdRead(1, 4, { policy: { setting: OEM, effective: "oem" } }));
    await flush();
    expect(c.state.note?.text).toBe("saved");
    void c.refresh("later");
    b.reads[2].d.resolve(fdRead(1, 4, { serial: "SYN-C" }));
    await flush();
    expect(c.state.note).toMatchObject({ text: "other", tone: "error" });
  });

  it("keeps RTN 08 and its details if the follow-up cannot read String 2", async () => {
    const b = backend();
    const c = sectionCtl({ ...b.deps(1), violationsOf: () => [{ id: "p80", v: 42 }] });
    void c.load();
    b.reads[0].d.resolve(fdRead(1, 4));
    await flush();
    void c.save("A", OEM);
    b.writes[0].d.reject("fd-persist");
    await flush();
    b.reads[1].d.resolve(fdRead(1, 4, { serial: null }));
    await flush();
    expect(c.state.note).toMatchObject({ text: "fd-persist unidentified", tone: "error", violations: [{ id: "p80", v: 42 }] });
  });

  it("confirms a save only for the same pack, connection, board and build", async () => {
    for (const [reply, read, want] of [
      [{ address: 1, gen: 4, serial: "SYN-1" }, {}, "saved"],
      [{ address: 1, gen: 4, serial: "SYN-OTHER" }, {}, "other"],
      [{ address: 1, gen: 4, serial: "SYN-1" }, { serial: "SYN-OTHER" }, "other"],
      [{ address: 1, gen: 4, serial: "SYN-1" }, { identity: LIGHT }, "other"],
    ] as const) {
      const b = backend();
      const c = sectionCtl(b.deps(1));
      void c.load();
      b.reads[0].d.resolve(fdRead(1, 4));
      await flush();
      void c.save("A", OEM);
      expect(b.writes[0].gen).toBe(4);
      b.writes[0].d.resolve({ ...reply, policy: { setting: OEM, effective: "oem" } });
      await flush();
      b.reads[1].d.resolve(fdRead(1, 4, { policy: { setting: OEM, effective: "oem" }, ...read }));
      await flush();
      expect(c.state.note?.text).toBe(want);
    }
  });

  it("a save on generation 4 never reads or confirms on generation 5", async () => {
    const b = backend();
    const c = sectionCtl(b.deps(1));
    void c.load();
    b.reads[0].d.resolve(fdRead(1, 4));
    await flush();
    void c.save("A", OEM);
    b.gen.v = 5;
    b.writes[0].d.resolve({ address: 1, gen: 4, serial: "SYN-1", policy: { setting: OEM, effective: "oem" } });
    await flush();
    expect([b.reads.length, c.state.note]).toEqual([1, null]);
  });

  it("says a confirmed save and a failed refresh apart, and 'nothing written' only before sending", async () => {
    const b = backend();
    const c = sectionCtl(b.deps(1));
    void c.load();
    b.reads[0].d.resolve(fdRead(1, 4));
    await flush();
    void c.save("A", OEM);
    b.writes[0].d.resolve({ address: 1, gen: 4, serial: "SYN-1", policy: { setting: OEM, effective: "oem" } });
    await flush();
    b.reads[1].d.reject("fd-no-answer");
    await flush();
    expect(c.state.note).toEqual({ text: "saved", tone: "ok", after: "fd-no-answer" });
    // a refusal before sending: named, with nothing written; one after sending: without
    void c.load();
    b.reads[2].d.resolve(fdRead(1, 4));
    await flush();
    void c.save("A", OEM);
    b.writes[1].d.reject("write-locked");
    await flush();
    expect(c.state.note?.text).toBe("write-locked nothing written");
    b.reads[3].d.resolve(fdRead(1, 4));
    await flush();
    void c.save("A", OEM);
    b.writes[2].d.reject("fd-unknown");
    await flush();
    expect(c.state.note?.text).toBe("fd-unknown");
  });

  it("a save failing after leaving the view starts no read", async () => {
    const b = backend();
    const c = sectionCtl(b.deps(1));
    void c.load();
    b.reads[0].d.resolve(fdRead(1, 4));
    await flush();
    void c.save("A", OEM);
    c.dispose();
    const n = b.states.length;
    b.writes[0].d.reject("fd-unknown");
    await flush();
    expect([b.reads.length, b.states.length, b.writes.length]).toEqual([1, n, 1]);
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
    const deps = {
      address: 1, read: (_a: number, detail: boolean, g: number) => { const d = deferred<SnapshotRead>(); asked.push({ detail, gen: g, d }); return d.promise; },
      gen: () => gen.v, now: () => Date.now(), visible: () => true, errorText: (e: unknown) => String(e),
      definitive: (e: unknown) => String(e) === "fd-no-cap", onChange: (s: LiveState) => states.push(s),
    };
    const ctl = liveCtl(deps);
    return { ctl, asked, states, gen, deps };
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

  it("is pinned to its connection: after a reconnect it neither publishes nor asks again", async () => {
    const { ctl, asked, states, gen } = setup();
    ctl.start();
    expect(asked[0].gen).toBe(4);
    await answerLast(asked, answer(true, Date.now()));
    expect(ctl.state.detail?.policy?.effective).toBe("active");
    // generation 2 of the connection before the effect's cleanup: no snapshot-only read with the old details
    gen.v = 5;
    const n = states.length;
    await vi.advanceTimersByTimeAsync(SNAPSHOT_POLL_MS * 3);
    expect([asked.length, states.length]).toEqual([1, n]);
    ctl.stop();
  });

  it("StrictMode: setup, cleanup, setup gives one running controller that a refresh reaches", async () => {
    const { asked, deps } = setup();
    let bound: ReturnType<typeof liveCtl> | null = null;
    const bind = (c: typeof bound) => { bound = c; };
    const clean1 = liveEffect(deps, bind);
    clean1();
    const clean2 = liveEffect(deps, bind);
    expect(asked.length).toBe(2);
    asked[0].d.resolve(answer(true, Date.now()));
    await answerLast(asked, answer(true, Date.now()));
    expect(bound!.state.read).not.toBeNull();
    await vi.advanceTimersByTimeAsync(SNAPSHOT_POLL_MS);
    // only the second controller polls
    expect(asked.length).toBe(3);
    await answerLast(asked, answer(false, Date.now()));
    bound!.refresh();
    expect(asked.at(-1)!.detail).toBe(true);
    clean2();
    expect(bound).toBeNull();
  });

  it("a definite loss of the snapshot drops the sample and the details; a transient failure keeps them", async () => {
    const { ctl, asked } = setup();
    ctl.start();
    await answerLast(asked, answer(true, Date.now()));
    await vi.advanceTimersByTimeAsync(SNAPSHOT_POLL_MS);
    asked.at(-1)!.d.reject("timeout");
    await vi.advanceTimersByTimeAsync(0);
    expect([ctl.state.read !== null, ctl.state.detail !== null, ctl.state.lost]).toEqual([true, true, false]);
    await vi.advanceTimersByTimeAsync(SNAPSHOT_POLL_MS);
    asked.at(-1)!.d.reject("fd-no-cap");
    await vi.advanceTimersByTimeAsync(0);
    expect([ctl.state.read, ctl.state.detail, ctl.state.lost, ctl.state.error]).toEqual([null, null, true, "fd-no-cap"]);
    ctl.stop();
  });

  it("tries an incomplete detail read of a Full pack again after a minute, not every tick", async () => {
    const { ctl, asked } = setup();
    ctl.start();
    await answerLast(asked, answer(true, Date.now(), { policy: null }));
    await vi.advanceTimersByTimeAsync(SNAPSHOT_POLL_MS);
    expect(asked.at(-1)!.detail).toBe(false);
    await answerLast(asked, answer(false, Date.now()));
    await vi.advanceTimersByTimeAsync(DETAIL_RETRY_MS);
    await answerLast(asked, answer(false, Date.now()));
    await vi.advanceTimersByTimeAsync(SNAPSHOT_POLL_MS);
    expect(asked.some((a, i) => i > 0 && a.detail)).toBe(true);
    ctl.stop();
  });
});
