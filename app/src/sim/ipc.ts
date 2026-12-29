/** The IPC handler behind `mockIPC`: every `invoke` by its backend name, answered by the command groups. An unknown
 *  command rejects with `sim: <name> not simulated` and logs `console.error` (the harness fails on that line); one
 *  listed in `NOT_SIMULATED` rejects with its reason. */
import { connection } from "./cmd/connection";
import { firmware } from "./cmd/firmware";
import { maint } from "./cmd/maint";
import { params } from "./cmd/params";
import { NOT_SIMULATED, rest } from "./cmd/rest";
import type { Args, Handlers } from "./cmd/types";
import type { World } from "./world";

export const HANDLERS: Handlers = { ...connection, ...params, ...maint, ...firmware, ...rest };

export function handler(w: World) {
  return async (cmd: string, payload?: unknown): Promise<unknown> => {
    const a = (payload ?? {}) as Args;
    w.log(cmd, a);
    const h = HANDLERS[cmd];
    if (h) return h(w, a);
    if (cmd in NOT_SIMULATED) throw `not simulated: ${NOT_SIMULATED[cmd]}`;
    console.error(`sim: ${cmd} not simulated`);
    throw `sim: ${cmd} not simulated`;
  };
}
