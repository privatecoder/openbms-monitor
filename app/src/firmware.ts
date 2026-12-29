import type { BenchPack, BenchScan, FirmwareDone, FirmwareImage, FirmwareProgress, FlashComparison, FlashSide } from "./api";
import { G0 } from "./access";
import { num, packNo } from "./format";
import { decimals } from "./params";

/** Custom images get their own phrase, so consent to one kind never covers the other. */
export const confirmationPhrase = (address: number, custom = false) => custom ? `FLASH CUSTOM ${address}` : `FLASH ${address}`;
/** A flash series' one confirmation (backend `series_confirmation_ok`): it names the count; the backend keeps the list. */
export const seriesPhrase = (count: number, custom = false) => custom ? `FLASH CUSTOM ${count} PACKS` : `FLASH ${count} PACKS`;

type T = (key: string, params?: Record<string, unknown>) => string;

/** The image's name: the release of an original, the project's known maintenance build (with `known`: "(known
 *  checksum)"), or "custom firmware". */
export function imageLabel(image: FirmwareImage, t: T, known = false): string {
  if (image.kind === "maintenance") return t(known ? "fw.maintKnown" : "fw.maintName", { release: image.release });
  return image.custom ? t("fw.customName") : image.release;
}

/** A custom image where it is confirmed: the local file name and a short digest, so two custom images are told apart.
 *  null for a known image (its release names it). */
export function customIdentity(image: FirmwareImage | null, path: string | null): { file: string; sha: string } | null {
  if (!image?.custom || image.kind === "maintenance") return null;
  return { file: path?.split(/[\\/]/).pop() || "?", sha: `${image.sha256.slice(0, 12)}…` };
}

/** The confirmation of a series counts for exactly what it was opened for: image, search, port and targets. */
export const seriesAskKey = (sha: string | null, scan: number | null, port: string, order: number[]) => `${sha ?? ""}|${scan ?? ""}|${port}|${order.join(",")}`;

/** The warning box under the image: the maintenance build is known, a custom image is not. */
export function imageWarning(image: FirmwareImage): string | null {
  if (image.kind === "maintenance") return "fw.maintWarning";
  return image.custom ? "fw.customWarning" : null;
}

/** Red for an image with an unknown checksum; a known maintenance build is shown in orange. */
export function imageWarningIsAlarm(image: FirmwareImage): boolean {
  return image.kind !== "maintenance" && image.custom;
}

/** „Platine flashen“: the pack preselected after a search, only when exactly one answered. */
export function benchPick(packs: BenchPack[]): number | null {
  return packs.length === 1 ? packs[0].address : null;
}

/** „Platine flashen“: what the app can say about the chosen board's marker before the flash (null: nothing to say). Set
 *  and shown over RS485-1/2: cleared before an image without the maintenance functions. Not shown there (an older patch
 *  build or the original), at a master: the way over the CAN socket. */
export function benchMarkerKey(pack: BenchPack | null, image: FirmwareImage | null): string | null {
  if (!pack || image?.kind === "maintenance") return null;
  if (pack.marker === "on") return image ? "fw.bench.markerOn" : null;
  if (pack.marker === null && pack.address === 0) return "fw.bench.markerOlder";
  return null;
}

/** 0..1 over the data blocks; erasing counts as start, everything after the last block as done. */
export function progressFraction(p: FirmwareProgress | null): number {
  if (!p) return 0;
  if (p.stage === "block" && p.block !== null && p.total) return p.block / p.total;
  return ["finalize", "app_restart", "post_check"].includes(p.stage) ? 1 : 0;
}

/** The version line of a result. 0x51 reports only major.minor ("16.06"), so "from" is what the pack reported
 *  (before the flash, else at "check pack") and "to" the flashed image's release in full ("16.06.13",
 *  "EMU1101-EXT Full 1.6.5"). A pack that reports another version afterwards, or a custom image, says what it reports. */
export function resultVersions(done: Pick<FirmwareDone, "before" | "after"> & { comparison?: FirmwareDone["comparison"] }, checked: string | null, image: FirmwareImage | null, t: T): { from: string; to: string } {
  // 0x51 knows only major.minor: the EMU1101-EXT build read before the flash (its 64/03) names an EXT → EXT update
  const was = done.comparison?.before?.build?.version;
  const from = `${done.before?.firmware_version ?? checked ?? "?"}${was ? ` · ${was}` : ""}`;
  const after = done.after?.firmware_version ?? null;
  if (!image) return { from, to: after ?? "?" };
  if (image.kind === "custom") return { from, to: after ? `${t("fw.customName")} (${t("fw.reports", { v: after })})` : t("fw.customName") };
  // "16.06" fits "16.06.13" but not "16.06.1x" of another minor: compare whole parts. An EMU1101-EXT name carries no
  // OEM base: the listed build's base (`image.base`) stands for it; without one the answer is always named.
  const fits = !after || fitsImage(after, image);
  return { from, to: fits ? image.release : `${image.release} (${t("fw.reports", { v: after })})` };
}

/** What one flash or recovery came to, the one rule for the result headline, the flash series (`judge`) and the
 *  installation's log (backend `log_result`). `verified`: transfer, restart, board, identity and comparison all
 *  checked and equal; `unverified`: the transfer finished but a check is outstanding (no answer after the restart, not
 *  everything read, the proof not stored, a recovery without a comparison); `differs`: something checked does not fit. */
export type FlashOutcome =
  | { kind: "verified"; unknownImage: boolean }
  | { kind: "unverified"; why: "evidence" | "missing" | "incomplete" | "recovery" | "noAddress" }
  | { kind: "differs"; why: "mismatch" | "differs" | "version" }
  | { kind: "pending" }
  | { kind: "failed" };

type DoneFacts = Pick<FirmwareDone, "ok" | "pending" | "after" | "comparison" | "evidence" | "mismatch" | "recovery" | "recovered_at">;

export function flashOutcome(done: DoneFacts, image: FirmwareImage | null): FlashOutcome {
  if (done.ok && done.evidence?.error) return { kind: "unverified", why: "evidence" };
  if (done.pending) return { kind: "pending" };
  if (!done.ok) return { kind: "failed" };
  if (done.mismatch) return { kind: "differs", why: "mismatch" };
  if (done.recovery) return { kind: "unverified", why: done.recovered_at == null ? "noAddress" : "recovery" };
  if (!done.comparison || !done.after) return { kind: "unverified", why: "missing" };
  if (done.comparison.verdict === "differs") return { kind: "differs", why: "differs" };
  if (done.comparison.verdict !== "same") return { kind: "unverified", why: "incomplete" };
  // an unknown custom image has no version to compare with
  if (image && image.kind !== "custom" && !fitsImage(done.after.firmware_version, image)) return { kind: "differs", why: "version" };
  // a proof owed by the image and not stored (no confirmed identity, no serial read back): never green
  if (done.evidence?.proof === "absent" || done.evidence?.proof === "failed") return { kind: "unverified", why: "evidence" };
  return { kind: "verified", unknownImage: image?.kind === "custom" };
}

/** One headline for a completed transfer (`flashOutcome`): green only for what was verified, the open check and the
 *  next read otherwise. A contradictory identity wins even when the application restarted. The next read is the
 *  post-flash check only for the pack bus panel (`where` "bus"); on the bench a new search with version and serial
 *  number, after a recovery the same without a before/after comparison. */
export function transferSummary(done: DoneFacts & Pick<FirmwareDone, "before">, image: FirmwareImage | null, checked: string | null, t: T, where: "bus" | "bench" | "recovery" = "bus"): { tone: "ok" | "warn" | "alarm"; text: string; detail?: string } {
  const o = flashOutcome(done, image);
  const next = t(where === "bus" ? "fw.outcome.next" : where === "bench" ? "fw.outcome.nextBench" : "fw.outcome.nextRecovery");
  const label = image ? imageLabel(image, t) : "?";
  switch (o.kind) {
    case "verified":
      return { tone: "ok", text: `${t("fw.okTitle")}: ${t("fw.okText", resultVersions(done, checked, image, t))}`, ...(o.unknownImage ? { detail: t("fw.outcome.customChecked") } : {}) };
    case "differs":
      if (o.why === "differs") return { tone: "alarm", text: t("fw.outcome.differs") };
      return { tone: "alarm", text: t("fw.mismatch", { image: label, v: done.mismatch ?? done.after?.firmware_version ?? "?" }) };
    case "unverified":
      if (o.why === "noAddress") return { tone: "warn", text: t("fw.rec.okUnchecked") };
      if (o.why === "recovery") return { tone: "warn", text: t("fw.rec.okFound", { address: packNo(done.recovered_at!), version: done.after?.firmware_version ?? "?" }), detail: next };
      // a read never stores a missing proof: not „read again“, but the way that does
      return { tone: "warn", text: t("fw.outcome.unverified", { why: t(`fw.outcome.why.${o.why}`) }),
        detail: o.why !== "evidence" ? next : done.evidence?.error ? t("fw.outcome.nextEvidence") : t("fw.post.proofOpen") };
    case "pending":
      return { tone: "alarm", text: t("fw.outcome.pending") };
    case "failed":
      return { tone: "alarm", text: t("fw.failTitle") };
  }
}

/** Whether a 0x51 answer ("16.06", major.minor) fits the image flashed: "16.06" fits "16.06.13" but not "16.06.1x" of
 *  another minor (whole parts compared). An EMU1101-EXT name carries no OEM base: the listed build's base (`image.base`)
 *  stands for it; without one it never fits. A custom image has no known version: never fits (the caller decides). */
export function fitsImage(after: string, image: FirmwareImage): boolean {
  if (image.kind === "custom") return false;
  const ref = image.release.startsWith("EMU1101-EXT") ? image.base ?? null : image.release;
  return ref !== null && (ref === after || ref.startsWith(`${after}.`) || ref.startsWith(`${after} `));
}

/** What the release bits of Group0 (`g0`) mean after a flash with the patch functions, which takes them over unchanged:
 *  writing over the CAN socket (bit 0) and the maintenance start (bit 2) locked, or both allowed; with an image with
 *  power and clock over the CAN socket (`powerRtc`) also that release (bit 3: at 1 allows in an image with the positive
 *  flag, `positive`, 1.5.3/1.6.3; at 0 in TEMP(maint-1.6) the first 1.6); with the stored pack cutoff (`packCutoff`) the
 *  extended off (bit 4: 1 on, so FF switches it on) and a bit 5 at 0, which the image takes for a lock. */
export function flashGateKeys(g0: number, powerRtc = false, packCutoff = false, positive = true): string[] {
  const write = (g0 & G0.write) !== 0, start = (g0 & G0.start) !== 0;
  const keys = write && start ? ["fw.patch.ok"] : !write && !start ? ["fw.patch.bothLocked"] : [write ? "fw.patch.startLocked" : "fw.patch.writeLocked"];
  const powerFree = ((g0 & G0.powerLock) !== 0) === positive;
  const power = powerRtc ? [powerFree ? "fw.patch.powerOpen" : "fw.patch.powerLocked"] : [];
  const cutoff = packCutoff ? [(g0 & G0.extendedOff) !== 0 ? "fw.patch.cutoffOn" : "fw.patch.cutoffOff", ...((g0 & G0.lockState) === 0 ? ["fw.patch.lockKept"] : [])] : [];
  return [...keys, ...power, ...cutoff];
}

/** One line of the comparison before/after a flash: an i18n key with its values, and its tone. `param` lines carry the
 *  parameter index (the view names it). */
export interface CompareLine { key: string; vars?: Record<string, unknown>; tone: "ok" | "warn" | "alarm" | "muted"; param?: number }

const hex = (b: number) => b.toString(16).toUpperCase().padStart(2, "0");
const buildText = (s: FlashSide, t: T) => (s.build ? `${s.build.version} · ${s.build.build_id} · Flags ${hex(s.build.flags)}` : t("fw.cmp.unsupported"));

/** The comparison as lines, in order: verdict, board, identity 64/03, parameters, switch bytes (raw), the release bits'
 *  meaning under the image flashed (`image` with the patch functions), a changed bit-3 direction, the charge. Not read
 *  or not answered: said so, never taken as unchanged. The charge line itself comes from the view (`chargeLine`). */
export function compareLines(c: FlashComparison, image: FirmwareImage | null, t: T): CompareLine[] {
  const out: CompareLine[] = [];
  out.push({ key: `fw.cmp.verdict.${c.verdict}`, tone: c.verdict === "same" ? "ok" : c.verdict === "differs" ? "warn" : "muted" });
  out.push(c.identity === "same" ? { key: "fw.cmp.board.same", vars: { sn: c.after.serial }, tone: "muted" }
    : c.identity === "changed" ? { key: "fw.cmp.board.changed", vars: { a: c.before.serial, b: c.after.serial }, tone: "alarm" }
    : { key: "fw.cmp.board.unchecked", tone: "muted" });
  out.push({ key: "fw.cmp.build", vars: { a: buildText(c.before, t), b: buildText(c.after, t) }, tone: "muted" });
  if (!c.params) out.push({ key: "fw.cmp.params.unchecked", tone: "muted" });
  else if (c.params.length === 0) out.push({ key: "fw.cmp.params.same", tone: "muted" });
  else {
    out.push({ key: "fw.cmp.params.changed", vars: { n: c.params.length }, tone: "warn" });
    for (const p of c.params) out.push({ key: "fw.cmp.params.line", vars: { a: num(p.before, decimals(p.index)), b: num(p.after, decimals(p.index)), unit: p.unit }, tone: "warn", param: p.index });
  }
  if (c.switches) {
    if (c.switches.length === 0) out.push({ key: "fw.cmp.switches.same", tone: "muted" });
    for (const w of c.switches) out.push({ key: "fw.cmp.switches.line", vars: { g: w.group, a: hex(w.before), b: hex(w.after) }, tone: "warn" });
  }
  const g0 = c.after.switches?.[0];
  // what the pack reports after the flash (its image flags, also of a build the app does not list), else the image's
  const flags = c.after.build?.flags;
  const power = flags !== undefined ? (flags & 2) !== 0 : !!image?.power_rtc;
  const cutoff = flags !== undefined ? (flags & 4) !== 0 : !!image?.pack_cutoff;
  if (g0 !== undefined && image && c.after.positive !== null && (power || cutoff)) {
    out.push({ key: "fw.cmp.meaning", vars: { v: hex(g0) }, tone: "muted" });
    // the bit-3 direction the pack reports after the flash, else the image's
    for (const k of flashGateKeys(g0, power, cutoff, c.after.positive ?? image.positive ?? true)) out.push({ key: k, tone: k === "fw.patch.lockKept" ? "warn" : "muted" });
  }
  if (c.before.positive !== null && c.after.positive !== null && c.before.positive !== c.after.positive) out.push({ key: "fw.cmp.polarity", tone: "warn" });
  return out;
}

/** Recovery's two facts on the bench port: the bootloader probe ("probing", "ok" or its error text) and the operator's
 *  „only this board“. A search, another port or the start of a recovery ends both; another image only the
 *  acknowledgment. The tick counts only for a probe that answered. Never inferred from silence. */
export interface RecoveryGate { probe: "probing" | "ok" | string | null; oneBoard: boolean }
export type RecoveryEvent = { kind: "search" | "port" | "started" | "image" | "probing" } | { kind: "probed"; result: "ok" | string } | { kind: "oneBoard"; on: boolean };
export const NO_RECOVERY: RecoveryGate = { probe: null, oneBoard: false };
export function recoveryGate(g: RecoveryGate, e: RecoveryEvent): RecoveryGate {
  switch (e.kind) {
    case "search": case "port": case "started": return NO_RECOVERY;
    case "probing": return { probe: "probing", oneBoard: false };
    case "probed": return { probe: e.result, oneBoard: false };
    case "image": return { ...g, oneBoard: false };
    case "oneBoard": return { ...g, oneBoard: e.on && g.probe === "ok" };
  }
}

/** The line under a result whose board may still hang in its bootloader. A recovery has no address until the restarted
 *  application answered at one: never the placeholder 0 (the master). */
export function pendingAfterText(done: Pick<FirmwareDone, "recovery" | "recovered_at">, flashed: { address: number; recovery?: boolean }, t: T): string {
  if (done.recovery || flashed.recovery) return done.recovered_at == null ? t("fw.rec.pendingUnknown") : t("fw.pendingAfter", { pack: packNo(done.recovered_at) });
  return t("fw.pendingAfter", { pack: packNo(flashed.address) });
}

/** The phrase a recovery is confirmed with (backend `recovery_confirmation_ok`): no pack address, the bootloader has none. */
export const recoveryPhrase = (custom: boolean | undefined): string => (custom ? "RECOVER CUSTOM" : "RECOVER");

/** Both notes can be siblings for one bench target. Distinct keys let React remove both on a new search. */
export const firmwareNoteKeys = (target: string) => ({ patch: `patch|${target}`, soc: `soc|${target}` });
