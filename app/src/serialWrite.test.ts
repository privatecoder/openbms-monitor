import { describe, expect, it } from "vitest";
import { serialWarnings, settleNote, type Note } from "./components/SerialWrite";
import type { SerialRead, SerialSet } from "./api";

const set = (value: string) => ({ kind: "set" as const, value, truncated: false });
const read = (bms: string, extra: Partial<SerialRead> = {}): SerialRead => ({ battery: set("SYN-BAT"), bms: set(bms), ...extra });
const text = (res: "done" | "mismatch") => res;

describe("installation warnings outside the serial editor", () => {
  const missed: SerialSet = { value: null, master_unchecked: true, master_updated: [], board_unchecked: false, read_error: "timeout" };

  it("keeps a late warning after unmount and checks adoption on the first read back", async () => {
    const store = serialWarnings();
    let resolve!: (r: SerialSet) => void;
    const unmount = store.subscribe(() => { throw Error("unmounted"); });
    const writing = store.write("A", "bms", new Promise((ok) => { resolve = ok; }));
    unmount();
    resolve(missed);
    await writing;
    expect(store.at("B").bms).toBeUndefined();
    expect(store.at("A").bms?.master).toBe(true);
    await store.reconcile("A", store.at("A"), read("SYN-NEW"), async () => "SYN-OLD");
    expect(store.at("A").bms?.master).toBe(true);
    // Adoption while away: the first automatic read on remount already knows to ask the installation.
    await store.reconcile("A", store.at("A"), read("SYN-NEW"), async () => "SYN-NEW");
    expect(store.at("A").bms).toBeUndefined();
  });

  it("does not settle a newer warning with a read started before the write", async () => {
    const store = serialWarnings();
    await store.write("A", "bms", Promise.resolve(missed));
    const old = store.at("A");
    await store.write("A", "bms", Promise.resolve(missed));
    await store.reconcile("A", old, read("SYN-OLD"), async () => "SYN-OLD");
    expect(store.at("A").bms?.master).toBe(true);
  });
});

describe("a serial write's note after a later read", () => {
  // the master's String 2 written, its read-back lost: the installation's stored master serial was not moved
  const open: Note = { text: "unread", error: false, unread: true, sent: "SYN-NEW", master: true };

  it("the device part settles, the installation's stays while it still holds the old master serial", () => {
    const n = settleNote(open, "bms", read("SYN-NEW"), "SYN-OLD", text);
    expect(n).toMatchObject({ text: "done", error: false, unread: false, master: true });
    expect(n?.sent).toBeUndefined();
    // an unknown stored value (the store not readable) clears nothing either
    expect(settleNote(open, "bms", read("SYN-NEW"), undefined, text)?.master).toBe(true);
  });

  it("only the installation holding the value read clears it; nothing is adopted", () => {
    expect(settleNote(open, "bms", read("SYN-NEW"), "SYN-NEW", text)?.master).toBe(false);
    // a later read without the device part settled keeps waiting for both
    const still = settleNote(open, "bms", { ...read("SYN-NEW"), bms: { kind: "no_answer" } }, "SYN-NEW", text);
    expect(still).toMatchObject({ unread: true, sent: "SYN-NEW", master: true });
  });

  it("a board whose String 1 was not stored clears once a read kept it for the same board", () => {
    const board: Note = { text: "done", error: false, board: true };
    expect(settleNote(board, "battery", read("SYN-A"), undefined, text)?.board).toBe(true);
    expect(settleNote(board, "battery", read("SYN-A", { board: { kind: "same" } }), undefined, text)?.board).toBe(false);
    expect(settleNote(board, "battery", read("SYN-A", { board: { kind: "same" }, battery: { kind: "no_answer" } }), undefined, text)?.board).toBe(true);
  });
});
