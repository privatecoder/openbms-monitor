/** The fault grammar of `&fault=` and `__sim.fault()`: a comma list of `<group>:<kind>[@n][:<address>]`
 *  (design „Fault grammar“). */

export type FaultKind =
  | "flash:bootloader" | "flash:reset-rtn08" | "flash:block" | "flash:noreturn" | "flash:noidentity" | "flash:wrongbuild"
  | "flash:wrongversion" | "flash:paramdiff" | "flash:switchdiff" | "flash:charge" | "flash:serialchange" | "flash:evidence"
  | "bus:traffic" | "pack:silent" | "pack:flaky" | "pack:slow"
  | "write:refused" | "write:locked" | "write:unanswered" | "write:unclear"
  | "fd:rtn04" | "fd:rtn05" | "fd:rtn08" | "fd:readback" | "fd:silent"
  | "link:lost" | "scan:slow" | "store:full";

export interface Fault { kind: FaultKind; address: number | null; n: number | null }

const KINDS: readonly FaultKind[] = [
  "flash:bootloader", "flash:reset-rtn08", "flash:block", "flash:noreturn", "flash:noidentity", "flash:wrongbuild",
  "flash:wrongversion", "flash:paramdiff", "flash:switchdiff", "flash:charge", "flash:serialchange", "flash:evidence",
  "bus:traffic", "pack:silent", "pack:flaky", "pack:slow",
  "write:refused", "write:locked", "write:unanswered", "write:unclear",
  "fd:rtn04", "fd:rtn05", "fd:rtn08", "fd:readback", "fd:silent",
  "link:lost", "scan:slow", "store:full",
];
/** the faults that need a pack address */
const ADDRESSED = (k: FaultKind) => k.startsWith("flash:") || k.startsWith("pack:") || k.startsWith("write:") || k.startsWith("fd:");

/** One fault, e.g. `flash:block@200:02`, `link:lost@5`, `bus:traffic`. Throws on anything else. */
export function parseFault(text: string): Fault {
  const s = text.trim();
  const m = /^([a-z0-9]+:[a-z0-9-]+)(?:@(\d+))?(?::(\d{1,2}))?$/.exec(s);
  if (!m) throw new Error(`sim: bad fault "${s}"`);
  const kind = m[1] as FaultKind;
  if (!KINDS.includes(kind)) throw new Error(`sim: unknown fault "${m[1]}"`);
  const n = m[2] !== undefined ? Number(m[2]) : null;
  const address = m[3] !== undefined ? Number(m[3]) : null;
  if (address !== null && address > 15) throw new Error(`sim: fault address ${address} is not a DIP address`);
  if (ADDRESSED(kind) && address === null) throw new Error(`sim: fault "${kind}" needs a pack address`);
  if (!ADDRESSED(kind) && address !== null) throw new Error(`sim: fault "${kind}" takes no address`);
  if ((kind === "flash:block" || kind === "link:lost") && n === null) throw new Error(`sim: fault "${kind}" needs @n`);
  return { kind, address, n };
}

export const parseFaults = (text: string | null | undefined): Fault[] =>
  (text ?? "").split(",").map((x) => x.trim()).filter(Boolean).map(parseFault);

/** The faults in force, switchable at run time. */
export class Faults {
  list: Fault[] = [];
  constructor(initial: Fault[] = []) { this.list = [...initial]; }
  add(f: Fault[]) { this.list.push(...f); }
  clear() { this.list = []; }
  /** the fault of `kind` for `address` (null: one without an address) */
  get(kind: FaultKind, address: number | null = null): Fault | null {
    return this.list.find((f) => f.kind === kind && (f.address === null || f.address === address)) ?? null;
  }
  has(kind: FaultKind, address: number | null = null): boolean { return this.get(kind, address) !== null; }
  /** a fault that fires once (taken off when used) */
  take(kind: FaultKind, address: number | null = null): Fault | null {
    const f = this.get(kind, address);
    if (f) this.list = this.list.filter((x) => x !== f);
    return f;
  }
  text(): string { return this.list.map((f) => `${f.kind}${f.n !== null ? `@${f.n}` : ""}${f.address !== null ? `:${String(f.address).padStart(2, "0")}` : ""}`).join(","); }
}
