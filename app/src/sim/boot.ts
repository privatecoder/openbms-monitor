/** The simulator's boot (`main.tsx`, dev server with `?sim=` only). The IPC mock is installed before anything else is
 *  imported: `api.ts` decides on Tauri when it is first evaluated, and the simulator's own modules import it. */
import type { ComponentType } from "react";
import { mockIPC } from "@tauri-apps/api/mocks";

export async function install(id: string): Promise<ComponentType | null> {
  let h: ((cmd: string, payload?: unknown) => Promise<unknown>) | null = null;
  mockIPC((cmd, payload) => (h ? h(cmd, payload) : Promise.reject(`sim: ${cmd} before the simulator started`)), { shouldMockEvents: true });
  const m = await import("./start");
  return m.start(id, (f) => { h = f; });
}
