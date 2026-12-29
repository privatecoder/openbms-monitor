import { describe, expect, it } from "vitest";
import { settleNote, type Note } from "./components/SerialWrite";
import type { SerialRead } from "./api";

const set = (value: string) => ({ kind: "set" as const, value, truncated: false });
const read = (bms: string, extra: Partial<SerialRead> = {}): SerialRead => ({ battery: set("SYN-BAT"), bms: set(bms), ...extra });
const text = (res: "done" | "mismatch") => res;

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
