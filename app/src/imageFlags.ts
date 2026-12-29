import { useEffect, useState } from "react";
import { api, type ImageBits } from "./api";

/** One 64/03 question: the answer (null: a build the app does not support, e.g. no EXT identity) or `failed` (no
 *  answer, or the request could not be made). */
type Answer = { bits: ImageBits | null; failed: boolean };

/** The image flags and read capabilities of a pack from its own 0x64/03 on the current link, asked once per link and
 *  address when nothing on this connection knows them yet (on RS485-1/2 the firmware profile has none). Shared by the
 *  lines that need them. */
const asked = new Map<string, Promise<Answer>>();

const ask = (address: number): Promise<Answer> =>
  api.packImageFlags(address).then((bits) => ({ bits, failed: false }), () => ({ bits: null, failed: true }));

/** Ask the pack's 64/03 again on a user's click (a pack that was silent the first time, e.g. a polling master on
 *  RS485-1/2): the cached answer of this link and address is replaced; nothing is written. */
export function askBitsAgain(address: number, linkKey: string): Promise<ImageBits | null> {
  const p = ask(address);
  asked.set(`${linkKey}:${address}`, p);
  return p.then((a) => a.bits);
}

/** Where a question stands: not asked (no address), asking, answered (`value` null: the build offers nothing) or no
 *  answer (worth asking again). */
export type BitsPhase = "idle" | "asking" | "answered" | "failed";

function useBitsState<T>(address: number | null, known: T | null | undefined, linkKey: string, pick: (b: ImageBits) => T, tick = 0): { value: T | null; phase: BitsPhase } {
  const [state, setState] = useState<{ value: T | null; phase: BitsPhase }>({ value: known ?? null, phase: known != null ? "answered" : "idle" });
  useEffect(() => {
    if (address === null) { setState({ value: null, phase: "idle" }); return; }
    if (known != null) { setState({ value: known, phase: "answered" }); return; }
    setState({ value: null, phase: "asking" });
    const key = `${linkKey}:${address}`;
    let p = asked.get(key);
    if (!p) { p = ask(address); asked.set(key, p); }
    let alive = true;
    p.then((a) => { if (alive) setState({ value: a.bits ? pick(a.bits) : null, phase: a.failed ? "failed" : "answered" }); });
    return () => { alive = false; };
    // `pick` is a fixed accessor per hook below
  }, [address, known, linkKey, tick]);
  return state;
}

export const useImageFlags = (address: number | null, known: number | null | undefined, linkKey: string): number | null =>
  useBitsState(address, known, linkKey, (b) => b.flags).value;

/** The read-capability mask (EXT05: history over the CAN socket, calibration, stored SOC, energy; 0: none). */
export const useReadCaps = (address: number | null, known: number | null | undefined, linkKey: string, tick = 0): number | null =>
  useBitsState(address, known, linkKey, (b) => b.read_caps, tick).value;

/** `useReadCaps` with where the question stands, for a line that tells asking, „not offered“ and „no answer“ apart. */
export const useReadCapsState = (address: number | null, known: number | null | undefined, linkKey: string, tick = 0) =>
  useBitsState(address, known, linkKey, (b) => b.read_caps, tick);
