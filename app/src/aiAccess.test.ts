import { describe, expect, it } from "vitest";
import { PolicyLoads, clientSnippet, policyChanged, restricted, shared, toggle, withScope } from "./aiAccess";
import type { AiPolicy } from "./api";

const base: AiPolicy = { version: 1, enabled: true, scope: "all", full_serials: false, sql: true };

describe("AI access", () => {
  it("the client entry starts the app with --mcp", () => {
    const v = JSON.parse(clientSnippet("/Applications/OpenBMS Monitor.app/Contents/MacOS/openbms-monitor"));
    expect(v.mcpServers.openbms).toEqual({ command: "/Applications/OpenBMS Monitor.app/Contents/MacOS/openbms-monitor", args: ["--mcp"] });
  });
  it("a changed policy (reload or save) makes a check result stale, the first load does not", () => {
    expect(policyChanged(null, base)).toBe(false);
    expect(policyChanged(base, { ...base })).toBe(false);
    expect(policyChanged(base, { ...base, enabled: false })).toBe(true);
  });
  it("drops pre-save focus replies and defers focus until the save finishes", () => {
    const loads = new PolicyLoads();
    const before = loads.beginLoad()!;
    loads.beginSave();
    expect(before()).toBe(false);
    expect(loads.beginLoad()).toBeNull();
    expect(loads.endSave()).toBe(true);
    const after = loads.beginLoad()!;
    expect(before()).toBe(false);
    expect(after()).toBe(true);
    const latest = loads.beginLoad()!;
    expect(after()).toBe(false);
    expect(latest()).toBe(true);
    loads.beginSave();
    expect(loads.endSave()).toBe(false);
  });
  it("choosing installations restricts the scope and turns SQL off", () => {
    const p = toggle(base, "a", true);
    expect(restricted(p)).toBe(true);
    expect(shared(p)).toEqual(["a"]);
    expect(p.sql).toBe(false);
    expect(shared(toggle(p, "a", false))).toEqual([]);
    expect(withScope(p, true, []).scope).toBe("all");
  });
});
