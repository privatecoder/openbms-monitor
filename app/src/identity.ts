/** Device name and serial numbers that a write here confirmed by its read-back, per connection (`linkNow()`) and pack.
 *  Discovery reads them once per connection; after a name or serial write the pack view shows the confirmed value, so
 *  it does not look like a failed write or another board. A new connection starts empty. */
import { useEffect, useState } from "react";
import { linkNow, type SerialValue } from "./api";

export type Confirmed = { name?: string; battery?: SerialValue; bms?: SerialValue };

let link = "";
const confirmed = new Map<number, Confirmed>();
const listeners = new Set<() => void>();

/** A read-back of this connection confirmed `c` for pack `address`. */
export function confirmIdentity(address: number, c: Confirmed, now = linkNow()) {
  if (link !== now) { confirmed.clear(); link = now; }
  confirmed.set(address, { ...confirmed.get(address), ...c });
  for (const f of listeners) f();
}

/** What a write on the current connection confirmed for pack `address` (nothing from an earlier connection). */
export const confirmedIdentity = (address: number, now = linkNow()): Confirmed | undefined => (link === now ? confirmed.get(address) : undefined);

export function useConfirmedIdentity(address: number): Confirmed | undefined {
  const [, rerender] = useState(0);
  useEffect(() => {
    const f = () => rerender((n) => n + 1);
    listeners.add(f);
    return () => { listeners.delete(f); };
  }, []);
  return confirmedIdentity(address);
}
