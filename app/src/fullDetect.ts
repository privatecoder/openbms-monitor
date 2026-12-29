import type { FdEffective, FdLimits, FdPolicy, FdRead, FdSetting, FdViolation, FdMode } from "./api";
import { CAP } from "./access";

/** „EXT — Vollerkennung“ (EMU1101-EXT Full 1.6.8, capability bit 6): pure rules of the per-pack section, the same integer
 *  arithmetic and order as `openbms_proto::full_detect` (shared vectors in `generated/fulldetect.vectors.json`). The firmware
 *  stays the authority; these checks only keep the UI from offering what it would refuse, and say why. */
export const FD_MIN_MV = 3510;
export const FD_MAX_MV = 3590;
export const FD_STEP_MV = 10;
export const FD_SPREAD_MAX = 100;
/** The selectable thresholds per cell (mV) and spreads (mV, 0 = off): no free text, nothing rounded. */
export const FD_THRESHOLDS = Array.from({ length: (FD_MAX_MV - FD_MIN_MV) / FD_STEP_MV + 1 }, (_, i) => FD_MIN_MV + i * FD_STEP_MV);
export const FD_SPREADS = Array.from({ length: FD_SPREAD_MAX + 1 }, (_, i) => i);

/** A setting the firmware takes: OEM only with 0/0, else 3510..3590 mV in 10 mV steps and spread 0..100. */
export function validSetting(s: FdSetting): boolean {
  const int = (n: number) => Number.isInteger(n);
  if (s.mode === "oem") return s.threshold_mv === 0 && s.spread_mv === 0;
  return int(s.threshold_mv) && s.threshold_mv >= FD_MIN_MV && s.threshold_mv <= FD_MAX_MV && s.threshold_mv % FD_STEP_MV === 0
    && int(s.spread_mv) && s.spread_mv >= 0 && s.spread_mv <= FD_SPREAD_MAX;
}

/** The setting the controls give: OEM always 0/0 (the fields are shown disabled), else the chosen values. */
export const settingOf = (mode: FdMode, thresholdMv: number, spreadMv: number): FdSetting =>
  mode === "oem" ? { mode, threshold_mv: 0, spread_mv: 0 } : { mode, threshold_mv: thresholdMv, spread_mv: spreadMv };

/** The local rounded CVL the firmware derives from P14: floor(((P14 cV + 5) & 0xFFFF) / 10), in dV. */
export const localCvlDv = (p14cv: number): number => Math.floor(((p14cv + 5) & 0xffff) / 10);
/** N × threshold in cV (threshold a multiple of 10 mV). */
export const packCv = (cells: number, mv: number): number => cells * Math.floor(mv / 10);

/** Every failed firmware condition for Monitor or Active (empty: the checks pass); OEM always passes them. */
export function check(s: FdSetting, l: FdLimits): FdViolation[] {
  if (s.mode === "oem") return [];
  const v: FdViolation[] = [];
  const mv = s.threshold_mv;
  if (l.cells < 7 || l.cells > 16) v.push({ id: "cells", n: l.cells });
  if (l.p80 < 70 || l.p80 > 99) v.push({ id: "p80", v: l.p80 });
  if (mv >= l.p4_mv) v.push({ id: "not-below-p4", mv, p4: l.p4_mv });
  if (mv <= l.p3_mv) v.push({ id: "not-above-p3", mv, p3: l.p3_mv });
  if (mv <= l.p2_mv) v.push({ id: "not-above-p2", mv, p2: l.p2_mv });
  const pack = packCv(l.cells, mv);
  if (pack >= l.p14_cv) v.push({ id: "not-below-p14", pack_cv: pack, p14: l.p14_cv });
  const cvl = localCvlDv(l.p14_cv);
  if (pack >= 10 * cvl) v.push({ id: "not-below-cvl", pack_cv: pack, cvl_dv: cvl });
  return v;
}

/** What the firmware would report as effective for a stored setting under `l`. */
export function effectiveFor(s: FdSetting, l: FdLimits): FdEffective {
  const fits = check(s, l).length === 0;
  return s.mode === "oem" ? "oem" : s.mode === "monitor" ? (fits ? "monitor" : "oem") : fits ? "active" : "suspended";
}

export type FdValidation = { state: "ok" } | { state: "invalid"; violations: FdViolation[] } | { state: "unknown"; why: "no-limits" | "stale" };

/** The client check of `s` against the pack's fresh read (its limits, same link generation); never "ok" for Monitor or
 *  Active without it. OEM: always ok (the firmware takes OEM with any parameters; the CAN socket's release still applies). */
export function validate(s: FdSetting, read: FdRead | null, linkGen: number): FdValidation {
  if (s.mode === "oem") return { state: "ok" };
  if (!read || read.gen !== linkGen) return { state: "unknown", why: "stale" };
  if (!read.limits) return { state: "unknown", why: "no-limits" };
  const v = check(s, read.limits);
  return v.length ? { state: "invalid", violations: v } : { state: "ok" };
}

/** How the stored and the effective mode read together: suspended never as OEM, a Monitor the parameters do not allow
 *  as its own state. */
export function effectiveView(p: FdPolicy): { key: string; tone: "ok" | "warn" | "alarm" | undefined } {
  const { mode } = p.setting;
  if (p.effective === "suspended") return { key: "fd.eff.suspended", tone: "alarm" };
  if (mode === "monitor" && p.effective === "oem") return { key: "fd.eff.monitorOem", tone: "warn" };
  if (mode === "oem") return { key: "fd.eff.oem", tone: undefined };
  return { key: mode === "active" ? "fd.eff.active" : "fd.eff.monitor", tone: "ok" };
}

/** What a shown value belongs to: link, profile generation, address, the pack's capability mask, and `revision` (what
 *  the view knows of this pack's parameters, switches and board, and every write's end): any change drops it and reads
 *  again. The build is checked by the read itself and again by every write. */
export const fdKey = (linkKey: string, gen: number | undefined, address: number | null, caps: number | null | undefined, revision: string): string =>
  `${linkKey}|${gen ?? ""}|${address ?? ""}|${caps ?? ""}|${revision}`;

/** The parameters the firmware checks (P2, P3, P4, P14, P65, P80). */
const LIMIT_INDICES = [2, 3, 4, 14, 65, 80];
/** The part of the view's own knowledge of a pack that the full detection depends on: its limits, Group0 (the CAN
 *  socket's release) and its board, plus the count of finished writes (an uncertain write changes nothing in a column
 *  but may have changed the pack). Any change reads the section again. */
export function fdRevision(read: { parameters: { raw: number }[]; function_switches: number[]; bms_serial?: string | null } | undefined, writeEnds: number): string {
  const r = read ? `${LIMIT_INDICES.map((i) => read.parameters[i]?.raw ?? "").join(",")}|${read.function_switches[0] ?? ""}|${read.bms_serial ?? ""}` : "-";
  return `${writeEnds}|${r}`;
}

/** The stored violations already appear above the editor. Only a different draft needs its own list. */
export function draftViolations(v: FdValidation | null, same: boolean): FdViolation[] {
  return !same && v?.state === "invalid" ? v.violations : [];
}

/** Whether a result that just arrived still belongs to the section: the same pack, the same link generation, and the
 *  request was the last one started (`seq`). A late answer for another pack or an earlier connection is dropped. */
export const accept = (r: { address: number; gen: number }, now: { address: number | null; gen: number; seq: number; mine: number }): boolean =>
  r.address === now.address && r.gen === now.gen && now.seq === now.mine;

/** What a pack's own read capabilities offer: the setting (bit 6), only the live diagnosis (bit 5), nothing new (a
 *  supported build without them), or not known (null). */
export function offerOf(caps: number | null | undefined): "config" | "live" | "none" | null {
  if (caps == null) return null;
  if ((caps & (1 << CAP.full_detect)) !== 0) return "config";
  if ((caps & (1 << CAP.soc_snapshot)) !== 0) return "live";
  return "none";
}

/** The same setting (the save would change nothing). */
export const sameSetting = (a: FdSetting, b: FdSetting): boolean => a.mode === b.mode && a.threshold_mv === b.threshold_mv && a.spread_mv === b.spread_mv;

type Num = (x: number, digits: number) => string;
/** A violation in words with its numbers (`fd.v.*`): volts from mV (3 decimals), cV and dV (2 decimals). */
export function violationText(t: (k: string, o?: Record<string, unknown>) => string, v: FdViolation, cells: number | null, n: Num): string {
  const mv = (x: number) => `${n(x / 1000, 3)} V`;
  const cv = (x: number) => `${n(x / 100, 2)} V`;
  switch (v.id) {
    case "cells": return t("fd.v.cells", { n: v.n });
    case "p80": return t("fd.v.p80", { v: v.v });
    case "not-below-p4": return t("fd.v.p4", { mv: mv(v.mv), p4: mv(v.p4) });
    case "not-above-p3": return t("fd.v.p3", { mv: mv(v.mv), p3: mv(v.p3) });
    case "not-above-p2": return t("fd.v.p2", { mv: mv(v.mv), p2: mv(v.p2) });
    case "not-below-p14": return t("fd.v.p14", { n: cells ?? "N", pack: cv(v.pack_cv), p14: cv(v.p14) });
    case "not-below-cvl": return t("fd.v.cvl", { n: cells ?? "N", pack: cv(v.pack_cv), cvl: cv(v.cvl_dv * 10) });
  }
}
