import { describe, expect, it } from "vitest";
import { HANDLERS } from "./ipc";
import { NOT_SIMULATED } from "./cmd/rest";
import api from "../api.ts?raw";
import lib from "../../src-tauri/src/lib.rs?raw";
const called = [...new Set([...api.matchAll(/invoke<[^>]*>\("([a-z0-9_]+)"/g), ...api.matchAll(/invoke\("([a-z0-9_]+)"/g)].map((m) => m[1]))].sort();
const registered = new Set([...(lib.match(/generate_handler!\[([\s\S]*?)\]/)?.[1] ?? "").matchAll(/(?:[a-z0-9_]+::)*([a-z0-9_]+)/g)].map((m) => m[1]));

describe("the simulator answers every command the UI sends", () => {
  it("finds the commands", () => { expect(called.length).toBeGreaterThan(120); });
  it("each command of api.ts is a handler or listed as not simulated with a reason", () => {
    const missing = called.filter((c) => !(c in HANDLERS) && !(c in NOT_SIMULATED));
    expect(missing).toEqual([]);
    for (const [c, why] of Object.entries(NOT_SIMULATED)) { expect(why.length, c).toBeGreaterThan(5); expect(c in HANDLERS, c).toBe(false); }
  });
  it("each command api.ts calls is registered in the backend", () => {
    expect(called.filter((c) => !registered.has(c))).toEqual([]);
  });
  it("no handler answers a command nobody calls (plugin calls aside)", () => {
    expect(Object.keys(HANDLERS).filter((c) => !c.startsWith("plugin:") && !called.includes(c))).toEqual([]);
  });
});
