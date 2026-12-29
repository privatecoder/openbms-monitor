/** Typed access to the Rust-generated simulator data (`generated/sim.vectors.json`, test `sim_vectors_are_current`):
 *  the builds and releases as the backend knows them, the backend's classification of each simulated image file,
 *  its views of each identity, its rule tables and its error strings. The simulator looks these up and never
 *  derives them, so a new or withdrawn build in `known.rs` changes the simulator with it. */
import vectors from "../generated/sim.vectors.json";
import type { FirmwareImage, Gates, MarkerView, MasterView, PackProbeView } from "../api";
import type { FirmwareId } from "./types";

export interface PatchBuild {
  id: string; name: string; base: string; patch: [number, number]; revision: number; format: number; flags: number;
  read_caps: number; build_id: string; code_sha256: string; power_rtc: boolean; pack_cutoff: boolean; positive: boolean; uart0: boolean;
}
export interface Release { name: string; code_sha256: string; file: string }
type Classified = { ok: FirmwareImage } | { error: { de: string; en: string } };
export interface IdentityInfo { version: string; build_id: string; flags: number; read_caps: number; uart0: boolean; supported: boolean; base: string; patch: [number, number] }
export interface IdentityFixture {
  hex: string | null; info: IdentityInfo | null;
  master: MasterView; master_marker_on: MasterView; master_unread: MasterView;
  probe: PackProbeView; profile: unknown;
  marker_can: MarkerView; marker_can_on: MarkerView; marker_pack: MarkerView; marker_pack_on: MarkerView;
  caps: unknown;
  gates: Record<string, Gates>;
}
export interface RuleTable { args: string[]; cases: { in: unknown[]; out: unknown }[] }
interface Vectors {
  builds: { releases: Release[]; patch: PatchBuild[]; min_patch: [number, number] };
  images: Record<string, { strict: Classified; custom: Classified }>;
  identities: Record<string, IdentityFixture>;
  rules: Record<string, RuleTable>;
  errors: Record<string, unknown>;
  timing: Record<string, number>;
}
export const V = vectors as unknown as Vectors;

export const PATCH = V.builds.patch;
export const RELEASES = V.builds.releases;
export const patchById = (id: string) => PATCH.find((b) => b.id === id) ?? null;
export const patchByName = (name: string) => PATCH.find((b) => b.name === name) ?? null;

/** The OEM firmware ids and the release each stands for. */
const OEM: Record<string, string> = {
  "oem-16.06.13": "16.06.13", "oem-16.06.12": "16.06.12", "oem-16.06.11": "16.06.11", "oem-16.06.05-sp80": "16.06.05 SP80",
  "oem-16.06.04": "16.06.04", "oem-16.06.03": "16.06.03",
};
export const isOem = (f: FirmwareId) => f.startsWith("oem-");
export const oemRelease = (f: FirmwareId) => OEM[f] ?? null;

/** The 0x51 version a board with this firmware reports (major.minor; null: no application answers). */
export function version51(f: FirmwareId): string | null {
  if (f === "bootloader") return null;
  if (f === "oem-unknown") return "16.07";
  return "16.06";
}

/** The identity fixture a firmware answers 0x64/03 with ("none": no 0x64). */
export function identityOf(f: FirmwareId): string {
  if (f === "maint-1.6" || f === "ext-unlisted" || f === "ext-old" || f === "ext-other-format") return f;
  if (f === "bootloader") return "silent";
  const b = patchById(f);
  return b ? b.id : "none";
}
export const identity = (f: FirmwareId): IdentityFixture => {
  const id = V.identities[identityOf(f)] ?? V.identities.none;
  if (!id) throw new Error(`sim: no identity fixture for ${f}`);
  return id;
};
/** the build of a firmware with the patch functions (flags, read caps), null for an original or an unsupported patch */
export function buildOf(f: FirmwareId): PatchBuild | null {
  const b = patchById(f);
  if (b) return b;
  const info = V.identities[identityOf(f)]?.info;
  if (!info || !info.supported) return null;
  return { id: f, name: info.version, base: info.base, patch: info.patch, revision: 0, format: 5, flags: info.flags, read_caps: info.read_caps,
    build_id: info.build_id, code_sha256: "", power_rtc: !!(info.flags & 2), pack_cutoff: !!(info.flags & 4), positive: !!(info.flags & 8), uart0: info.uart0 };
}

/** The simulated image files offered by the file dialog. */
export const IMAGE_DIR = "/sim/images/";
export const imageFiles = (): string[] => Object.keys(V.images).sort();
/** The backend's answer to `firmware_check_image` for a file: the image, or the error text in the UI's language. */
export function classify(path: string, allowCustom: boolean, lang: string): FirmwareImage {
  const name = path.startsWith(IMAGE_DIR) ? path.slice(IMAGE_DIR.length) : path.split("/").pop() ?? path;
  const entry = V.images[name];
  if (!entry) throw lang.startsWith("de") ? `Datei nicht gefunden: ${name}` : `file not found: ${name}`;
  const c = allowCustom ? entry.custom : entry.strict;
  if ("ok" in c) return c.ok;
  throw lang.startsWith("de") ? c.error.de : c.error.en;
}

/** The firmware a board runs after `image` was written (`reports`: what a custom image makes it report). */
export function firmwareAfter(image: FirmwareImage, reports: FirmwareId | undefined): FirmwareId {
  const b = patchByName(image.release);
  if (b) return b.id as FirmwareId;
  const oem = Object.entries(OEM).find(([, r]) => r === image.release);
  if (oem) return oem[0] as FirmwareId;
  return reports ?? (image.kind === "custom" ? "custom" : "oem-unknown");
}

/** An error string of the backend (`errors` in the vectors) by its path ("maint.busy", "refused.other-pack"). */
export function err(path: string): string {
  let v: unknown = V.errors;
  for (const k of path.split(".")) v = v && typeof v === "object" ? (v as Record<string, unknown>)[k] : undefined;
  if (typeof v !== "string") throw new Error(`sim: no backend error string "${path}"`);
  return v;
}
/** a bilingual text of `openbms_flash::Error` (`errors.flash`); `vars` replace the sample values the vectors carry */
export function flashText(key: string, lang: string, vars: [string, string][] = []): string {
  const e = (V.errors.flash as Record<string, { de: string; en: string }>)[key];
  if (!e) throw new Error(`sim: no flash error "${key}"`);
  let s = lang.startsWith("de") ? e.de : e.en;
  for (const [from, to] of vars) s = s.replace(from, to);
  return s;
}

/** a timing constant of the backend (`timing.json` / `timing` in the vectors), ms */
export const timing = (k: string, fallback: number): number => V.timing[k] ?? fallback;
