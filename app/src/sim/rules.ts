/** TS mirrors of the backend's pure rules the simulator applies, each checked against the Rust tables in
 *  `generated/sim.vectors.json` (`rules.test.ts`). The simulator never uses the UI's own copy of a rule (`firmware.ts`,
 *  `flashSeries.ts`), so a drift between UI and backend fails a walkthrough instead of being masked. */
import type { FirmwareImage, Pending } from "../api";

/** `firmware::confirmation_ok` */
export const confirmationOk = (address: number, custom: boolean, typed: string) => typed.trim() === (custom ? `FLASH CUSTOM ${address}` : `FLASH ${address}`);
/** `firmware::series_confirmation_ok` */
export const seriesConfirmationOk = (count: number, custom: boolean, typed: string) => typed.trim() === (custom ? `FLASH CUSTOM ${count} PACKS` : `FLASH ${count} PACKS`);
/** `firmware::recovery_confirmation_ok` */
export const recoveryConfirmationOk = (custom: boolean, typed: string) => typed.trim() === (custom ? "RECOVER CUSTOM" : "RECOVER");

/** `firmware::series_order`: slaves by address, the master last; null for fewer than two, a duplicate or a non-DIP address */
export function seriesOrder(addresses: number[]): number[] | null {
  const order = [...new Set(addresses)].sort((a, b) => (a === 0 ? 1 : 0) - (b === 0 ? 1 : 0) || a - b);
  return order.length === addresses.length && order.length >= 2 && order.every((a) => Number.isInteger(a) && a >= 0 && a <= 15) ? order : null;
}

/** `firmware::version_fits`: 0x51 major.minor against the release (a listed EXT build: its OEM base) */
export function versionFits(reported: string, image: Pick<FirmwareImage, "kind" | "release" | "base">): boolean {
  const ref = image.kind === "maintenance" ? image.base ?? null : image.release;
  return !!ref && (ref === reported || ref.startsWith(`${reported}.`) || ref.startsWith(`${reported} `));
}

/** `firmware::image_answered`: `build` (build id, shows 64/03 on RS485-1/2) of a listed patched image; `after` the build
 *  id the board reports now; `other` an identity in a format the app does not decode */
export function imageAnswered(kind: string, build: [string, boolean] | null, after: string | null, other: boolean): boolean {
  if (build) return after === null ? !build[1] && !other : after === build[0];
  if (kind === "original") return after === null && !other;
  return true;
}

export type ImageResult = { kind: "match" } | { kind: "unchecked" } | { kind: "mismatch"; reported: string };
/** `firmware::image_result`: `reported` the 0x51 version after the flash (null: no answer), `after` the identity
 *  reported (version name and build id); a missing 0x51 leaves the version open but keeps a 64/03 contradiction */
export function imageResult(image: Pick<FirmwareImage, "kind" | "release" | "base">, build: [string, boolean] | null, reported: string | null, after: { version: string; build_id: string } | null, other: boolean): ImageResult {
  const answered = imageAnswered(image.kind, build, after?.build_id ?? null, other);
  if (!answered) {
    if (after) return { kind: "mismatch", reported: `${after.version} (${after.build_id})` };
    if (other) return { kind: "mismatch", reported: "?" };
  }
  if (reported === null) return { kind: "unchecked" };
  if (image.kind !== "custom" && !versionFits(reported, image)) return { kind: "mismatch", reported };
  return answered ? { kind: "match" } : { kind: "unchecked" };
}

/** `firmware::series_clean` */
export const seriesClean = (ok: boolean, pending: boolean, verdict: string | null, after: string | null, image: Pick<FirmwareImage, "kind" | "release" | "base">) =>
  ok && !pending && verdict === "same" && after !== null && (image.kind === "custom" || versionFits(after, image));

type MaintRefusal = { kind: "refused"; reason: string } | { kind: "bootloader-pending"; pack: number; endpoint: string };
/** `maint::pending_refusal`: any record but the target's own at its key refuses */
export function pendingRefusal(pending: Pick<Pending, "endpoint" | "pack">[], key: string, address: number): MaintRefusal | null {
  const p = pending.find((x) => x.endpoint !== key || x.pack !== address);
  return p ? { kind: "bootloader-pending", pack: p.pack, endpoint: p.endpoint } : null;
}
/** `maint::pending_same_board`: the target's own record passes only for the same board */
export function pendingSameBoard(pending: Pick<Pending, "endpoint" | "pack" | "bms_serial">[], key: string, address: number, read: string | null): MaintRefusal | null {
  for (const p of pending.filter((x) => x.endpoint === key && x.pack === address)) {
    if (!p.bms_serial || read === null) return { kind: "refused", reason: "pending-unverified" };
    if (p.bms_serial !== read) return { kind: "refused", reason: "pending-other-pack" };
  }
  return null;
}
/** `firmware::series_pending_refusal`: a series refuses with any record anywhere */
export const seriesPendingRefusal = (pending: Pick<Pending, "endpoint" | "pack">[]): MaintRefusal | null =>
  pending.length ? { kind: "bootloader-pending", pack: pending[0].pack, endpoint: pending[0].endpoint } : null;

/** `bench::chosen_board` */
export const chosenBoard = (expected: string | null, read: string | null): string | null => (expected !== null && read !== expected ? "bench-board-changed" : null);

export type ImageKind = "original" | "maintenance" | "custom";
/** `firmware::master_marker_check` with the master read fresh: `fresh` null (not read), "no-0x64" or the marker of a
 *  patched master; `releaseFirst`: `policy::release_first` for that master and image */
export function masterMarkerCheck(address: number, image: ImageKind, fresh: null | "no-0x64" | "on" | "off" | "foreign", lastOn: boolean, releaseFirst: boolean): { ok: string | null } | { err: string } {
  if (address !== 0) return { ok: null };
  if (fresh === "on" && releaseFirst) return { err: "release-master-first" };
  if (fresh === "on" || fresh === "off") return { ok: "checked" };
  if (fresh === "no-0x64") return { ok: lastOn && image === "maintenance" ? "latent" : "unchecked" };
  if (image !== "maintenance" && lastOn) return { err: "release-master-first-unread" };
  return { ok: lastOn ? "unchecked-on" : "unchecked" };
}
/** `firmware::u0_marker` */
export function u0Marker(m: string, lastOn: boolean, image: ImageKind): { ok: string } | { err: string } {
  if (m === "unchecked" && lastOn && image !== "maintenance") return { err: "release-master-first-unread" };
  return { ok: m === "unchecked" && lastOn ? "unchecked-on" : m };
}
/** `bench::marker_step`: `marker` as read over RS485-1/2 (null: not shown there), `trusted`, `mayClear`, the slaves the
 *  board polls after a clear (null: not read back) */
export function markerStep(marker: "on" | "off" | "foreign" | null, trusted: boolean, mayClear: boolean, image: ImageKind, after: number | null): { ok: string } | { err: string } {
  if (marker === "on" && image !== "maintenance") {
    if (!mayClear) return { err: "release-master-first-unread" };
    return after === null || after === 0 ? { ok: "released" } : { err: "bench-dip-on" };
  }
  if ((marker === "on" || marker === "off") && trusted) return { ok: "checked" };
  return { ok: "unchecked" };
}

/** `maint::release_target`: 0 with DIP 5–8 OFF (C′), else the count kept by the halt, else the user's (null: ask) */
export const releaseTarget = (kept: number | null, confirmed: number | null, dipOff: boolean): number | null => (dipOff ? 0 : kept ?? confirmed);
/** `maint::polling_after_release` */
export const pollingAfterRelease = (expected: number): "no-slaves" | "unverified" => (expected === 0 ? "no-slaves" : "unverified");
/** `firmware::proof_state` */
export const proofState = (required: boolean, stored: boolean, failed: boolean): "none" | "stored" | "failed" | "absent" =>
  !required ? "none" : stored ? "stored" : failed ? "failed" : "absent";
/** `firmware::proof_serial`: the String 2 read back, only when it is the board read before the flash (when read) */
export const proofSerial = (before: string | null, after: string | null): string | null => (after !== null && (before === null || before === after) ? after : null);

/** `maint::serial_states`: per found pack verified / blank / duplicate / unread */
export function serialStates(found: number[], read: [number, string | null][], unread: number[]): { address: number; state: "verified" | "blank" | "duplicate" | "unread" }[] {
  const counts = new Map<string, number>();
  read.forEach(([, s]) => { if (s) counts.set(s, (counts.get(s) ?? 0) + 1); });
  return found.map((address) => {
    const r = read.find(([a]) => a === address);
    if (unread.includes(address) || !r) return { address, state: "unread" as const };
    const s = r[1];
    return { address, state: !s ? "blank" as const : (counts.get(s) ?? 0) > 1 ? "duplicate" as const : "verified" as const };
  });
}
