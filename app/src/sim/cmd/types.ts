import type { World } from "../world";

/** The JS payload of an `invoke` (the backend's argument names, camelCase as `api.ts` sends them). */
// eslint-disable-next-line @typescript-eslint/no-explicit-any
export type Args = Record<string, any>;
export type Handler = (w: World, a: Args) => unknown;
export type Handlers = Record<string, Handler>;

/** The backend's refusal of a step whose connection changed (`LINK_CHANGED` in `lib.rs`). */
export const LINK_CHANGED = `{"kind":"link-changed"}`;
/** a `MaintError` as the backend sends it */
export const maintErr = (e: Record<string, unknown>) => JSON.stringify(e);
export const refused = (reason: string) => maintErr({ kind: "refused", reason });
