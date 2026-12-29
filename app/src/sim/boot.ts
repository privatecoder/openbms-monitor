/** The simulator's boot (`main.tsx`, dev server with `?sim=` only). Before anything else is imported:
 *  - the browser storage is replaced by one of the simulation's own (per scenario, kept in `sessionStorage` for
 *    `__sim.restartApp()`), so neither the scenario's seeding nor the app's one-time move of legacy keys touches the
 *    preview's real preferences;
 *  - the IPC mock is installed: `api.ts` decides on Tauri when it is first evaluated, and the simulator imports it.
 *  Answers, arguments and event payloads are copied, so a later change in the world never alters what the UI got. */
import type { ComponentType } from "react";
import { mockIPC } from "@tauri-apps/api/mocks";

/** a Storage in memory, written through to `sessionStorage` under `key` */
export function simStorage(key: string, backing: Pick<Storage, "getItem" | "setItem"> | null): Storage {
  const m = new Map<string, string>(Object.entries(JSON.parse(backing?.getItem(key) ?? "{}") as Record<string, string>));
  const save = () => { try { backing?.setItem(key, JSON.stringify(Object.fromEntries(m))); } catch { /* full or blocked */ } };
  return {
    get length() { return m.size; },
    key: (i: number) => [...m.keys()][i] ?? null,
    getItem: (k: string) => m.get(k) ?? null,
    setItem: (k: string, v: string) => { m.set(k, String(v)); save(); },
    removeItem: (k: string) => { m.delete(k); save(); },
    clear: () => { m.clear(); save(); },
  };
}

export const copy = <T,>(v: T): T => (v === undefined || v === null || typeof v !== "object" ? v : structuredClone(v));

export async function install(id: string): Promise<ComponentType | null> {
  const real = (() => { try { return window.localStorage; } catch { return null; } })();
  const lang = real?.getItem("lang") ?? null, theme = real?.getItem("theme") ?? null;
  const store = simStorage(`sim.storage.${id}`, window.sessionStorage);
  if (lang && store.getItem("lang") === null) store.setItem("lang", lang);
  if (theme && store.getItem("theme") === null) store.setItem("theme", theme);
  Object.defineProperty(window, "localStorage", { value: store, configurable: true });

  let h: ((cmd: string, payload?: unknown) => Promise<unknown>) | null = null;
  mockIPC(async (cmd, payload) => {
    if (!h) throw `sim: ${cmd} before the simulator started`;
    return copy(await h(cmd, copy(payload)));
  }, { shouldMockEvents: true });
  // `event.js` unlistens with `eventId`, the mock removes by `id`: without this every later emit warns about a callback
  const internals = (window as unknown as { __TAURI_INTERNALS__: { invoke: (cmd: string, args?: Record<string, unknown>, o?: unknown) => Promise<unknown> } }).__TAURI_INTERNALS__;
  const invoke = internals.invoke;
  internals.invoke = (cmd, args, o) => invoke(cmd, cmd === "plugin:event|unlisten" && args ? { ...args, id: args.eventId } : args, o);
  const m = await import("./start");
  return m.start(id, (f) => { h = f; });
}
