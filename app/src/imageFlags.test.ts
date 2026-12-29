import { describe, expect, it } from "vitest";
import { bitsNow } from "./imageFlags";

describe("the capabilities of the pack shown now", () => {
  it("never return the previous pack's mask during a switch (Full → Light → Full) or after a reconnect", () => {
    // the asked state still belongs to Full pack 01 on link L|1
    const askedFull = { key: "L|1:1", value: 0x7f, phase: "answered" as const };
    // switch to Light 02 known from its probe: its mask at once
    expect(bitsNow(2, 0x2f, "L|1:2", askedFull)).toEqual({ value: 0x2f, phase: "answered" });
    // switch to pack 02 with nothing known yet: asking, not 01's mask
    expect(bitsNow(2, undefined, "L|1:2", askedFull)).toEqual({ value: null, phase: "asking" });
    // back to 01: its own answer again
    expect(bitsNow(1, undefined, "L|1:1", askedFull)).toEqual({ value: 0x7f, phase: "answered" });
    // the same address after a reconnect (another link key): nothing of before
    expect(bitsNow(1, undefined, "L|2:1", askedFull)).toEqual({ value: null, phase: "asking" });
    expect(bitsNow(null, 0x7f, "L|1:null", askedFull)).toEqual({ value: null, phase: "idle" });
  });
});
