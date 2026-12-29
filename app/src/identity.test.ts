import { describe, expect, it } from "vitest";
import { confirmIdentity, confirmedIdentity } from "./identity";

describe("confirmed identity", () => {
  it("keeps what a read-back confirmed per pack, only for the connection it came on", () => {
    confirmIdentity(1, { name: "PACK-A" }, "inst|1");
    confirmIdentity(1, { bms: { kind: "set", value: "SYN-1", truncated: false } }, "inst|1");
    expect(confirmedIdentity(1, "inst|1")).toEqual({ name: "PACK-A", bms: { kind: "set", value: "SYN-1", truncated: false } });
    expect(confirmedIdentity(2, "inst|1")).toBeUndefined();
    // another connection sees nothing of before, and its first confirmation starts over
    expect(confirmedIdentity(1, "inst|2")).toBeUndefined();
    confirmIdentity(2, { name: "PACK-B" }, "inst|2");
    expect(confirmedIdentity(1, "inst|2")).toBeUndefined();
    expect(confirmedIdentity(2, "inst|2")).toEqual({ name: "PACK-B" });
  });
});
