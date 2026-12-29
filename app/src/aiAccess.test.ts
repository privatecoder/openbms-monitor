import { describe, expect, it } from "vitest";
import { clientSnippet, restricted, shared, toggle, withScope } from "./aiAccess";
import type { AiPolicy } from "./api";

const base: AiPolicy = { version: 1, enabled: true, scope: "all", full_serials: false, sql: true };

describe("AI access", () => {
  it("the client entry starts the app with --mcp", () => {
    const v = JSON.parse(clientSnippet("/Applications/OpenBMS Monitor.app/Contents/MacOS/openbms-monitor"));
    expect(v.mcpServers.openbms).toEqual({ command: "/Applications/OpenBMS Monitor.app/Contents/MacOS/openbms-monitor", args: ["--mcp"] });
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
