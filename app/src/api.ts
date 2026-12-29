import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import pkg from "../package.json";
import { KEYS, UNITS, type Parameters } from "./params";
import { CAN_PROTOCOLS, type Calibration } from "./calibration";
import type { RestartResult } from "./control";
import { fromRaw, isSigned, toRaw, violations, type Wire } from "./paramWrite";
import { noteUnchecked } from "./bank";
import { setProfile } from "./profile";
import { setSource } from "./source";
import { demoFd } from "./demo/fullDetect";

export type Bus = "pack" | "can";
/** what answered at the other bus's baud rate (`pack_at_9600`: RS485-1/2 of firmware 16.04.06 `_9600`, not the CAN socket) */
export type OtherBus = { answered: number | null; noise: boolean; intra: boolean; busy?: boolean; pack_at_9600: boolean };

/** `recorded_*`: the recording as the export read it (rows, span), not an overview from before */
export type Exported = { path: string; export_id: string; logs: number; logs_missing: number; recording: boolean; bms_records: number; bytes: number;
  recorded_rows: number; recorded_from: number | null; recorded_to: number | null };
export type Named = { id: string; name: string };
/** where an import goes (see the import dialog) */
export type ImportInto = { kind: "same" } | { kind: "merge-anyway" } | { kind: "new"; copy: boolean } | { kind: "merge"; id: string };
export type ImportPreview = {
  export_id: string; installation: string; name: string; created: number; master_serial: string | null; archived: boolean;
  places: number; boards: number; snapshots: number; bms_records: number; logs: number; recording_bytes: number | null;
  same: Named | null; master_differs: boolean; master_matches: Named[]; completed: number | null; open_into: Named | null;
};
export type ImportApplied = {
  target: string; target_name: string; recording_rows: number; recording_events: number; logs_copied: number; bms_records_added?: number; already: boolean;
  report: { boards_added?: number; snapshots_added?: number; bms_records_added?: number; logs_added?: number; logs_missing?: number;
    not_taken?: { cell_types?: Record<string, string>; groups?: string | null; pairs?: string | null; diagnosis?: string | null; notifications?: string | null; devices?: string | null;
      wiring?: string | null; mqtt?: string | null; packs?: string | null }; master_serial_not_taken?: string | null };
};
export type OpenImport = { export_id: string; installation: string; name: string; started: number };

export type Endpoint = { kind: "serial"; path: string; bus: Bus } | { kind: "tcp"; addr: string; bus: Bus };
export type Severity = "info" | "warning" | "protection" | "fault";
export type LimitState = "normal" | "below_limit" | "above_limit" | { other: number };

/** The broker of the "Home Assistant (MQTT)" connection; `base` is the add-on's topic prefix. */
export interface MqttSettings { host: string; port: number; user: string; password: string; tls: boolean; base: string }

export interface DeviceInfo { device_name: string; firmware_version: string; can_protocol: string }
/** truncated: only the first 22 characters were readable (CAN socket bus); unavailable: not offered (RTN 04) or not
 *  reachable on this bus; no_answer: the pack stayed silent or the answer was malformed */
export type SerialValue =
  | { kind: "set"; value: string; truncated: boolean } | { kind: "placeholder"; value: string } | { kind: "empty" } | { kind: "unavailable" }
  | { kind: "no_answer" };
export interface SerialNumbers { battery: SerialValue; bms: SerialValue }
/** What a serial number read says about the board at its place: new (first identified there), same, other (another
 *  real String 2 than the newest board's: a new board row), unclear (String 2 not readable: nothing claimed). */
export type BoardSeen = { kind: "new" } | { kind: "same" } | { kind: "other"; previous: string } | { kind: "unclear" };
/** The other installation a board belongs to. */
export type OtherInstallation = { id: string; name: string; archived: boolean };
/** What a pack's BMS serial says about it against the connection's installation (`bank.rs`): known, unconfirmed (new:
 *  unknown everywhere, moved: this installation's at another address, foreign: another installation's; nothing is
 *  recorded until the user confirms), unchecked (no serial to compare), failed (no answer). `hint`: CAN socket bus,
 *  from the master's battery serial, nothing to confirm. */
export type IdentityView = {
  kind: "known" | "unconfirmed" | "unchecked" | "failed"; address: number; serial: string | null;
  why: "new" | "moved" | "foreign" | null; installation: OtherInstallation | null; hint: boolean;
};
/** A serial number read; `board` is null with „Nur ansehen“ (nothing stored), `identity` null with „Nur ansehen“. */
/** `uart1` (CAN socket): String 2 came over the binary service (true) or was refused with 0x81 (false); missing: not
 *  asked or no answer. */
export type SerialRead = SerialNumbers & { board?: BoardSeen | null; identity?: IdentityView | null; uart1?: boolean };
export interface Telemetry {
  address: number;
  cell_voltages: number[];
  cell_temperatures: number[];
  ambient_temperature: number;
  power_temperature: number;
  current: number;
  pack_voltage: number;
  remaining_capacity_ah: number;
  full_capacity_ah: number;
  soc: number;
  rated_capacity_ah: number;
  cycles: number;
  port_voltage: number;
  current_offset_ma: number | null;
  idle_current_ma: number | null;
  energy_charged_kwh: number | null;
  energy_discharged_kwh: number | null;
}
export interface ActiveAlarm { id: string; key: string; severity: Severity }
export interface Status {
  address: number;
  cell_limits: LimitState[];
  events: number[];
  switch_state: number;
  balancing: number;
  system_status: number;
  alarms: ActiveAlarm[];
}
export interface SystemValues {
  state: number;
  charge_allowed: boolean;
  discharge_allowed: boolean;
  pack_communication_fault: boolean;
  voltage: number;
  current: number;
  soc: number;
  highest_cell_voltage: number;
  highest_cell_voltage_pack: number | null;
  lowest_cell_voltage: number;
  lowest_cell_voltage_pack: number | null;
  highest_cell_temperature: number;
  highest_cell_temperature_pack: number | null;
  lowest_cell_temperature: number;
  lowest_cell_temperature_pack: number | null;
  charge_voltage_limit: number;
  charge_current_limit: number;
  discharge_current_limit: number;
  discharge_voltage_limit: number;
  total_capacity_ah: number;
}
/** Calendar time of the BMS clock (no zone). */
export interface BmsTime { year: number; month: number; day: number; hour: number; minute: number; second: number }
/** One record of the pack's internal history (0x4B). */
export interface BmsHistoryRecord {
  time: BmsTime;
  system_status: number;
  events: number[];
  alarms: ActiveAlarm[];
  cell_voltages: number[];
  cell_temperatures: number[];
  ambient_temperature: number;
  power_temperature: number;
  current: number;
  pack_voltage: number;
  remaining_capacity_ah: number;
  full_capacity_ah: number;
  soc: number;
  rated_capacity_ah: number;
  cycles: number;
  soh: number;
  port_voltage: number;
}
/** A history read, oldest record first. end: last = the pack flagged its last record; empty = no (more) records;
 *  cap = 520 records without a last flag; error = stopped by `error` after the records read so far. */
export interface BmsHistoryRead { address: number; records: BmsHistoryRecord[]; end: "last" | "empty" | "cancelled" | "cap" | "error"; error: string | null;
  /** with an error: "eeprom" (a memory error; via the CAN socket the pack restored its read index), "silent" (the index may have moved on), "other" */
  error_kind?: "eeprom" | "silent" | "other" | null;
  /** new records in the installation's archive; null: not archived, `archive_note` says why */
  archived?: number | null; archive_note?: "view-only" | "unchecked" | "error" | null }
/** An archived record: the String 2 it was kept for and when it was first read (host time, ms). */
export type ArchivedRecord = BmsHistoryRecord & { bms_serial: string | null; read_at: number };
export interface BmsArchive { records: ArchivedRecord[]; skipped: number }
export interface ArchivePack { address: number; count: number; newest_read_at: number; serials: (string | null)[] }
/** read_at: when the telemetry was read (ms), null when it failed */
export interface PackUpdate { address: number; telemetry: Telemetry | null; status: Status | null; error: string | null; read_at?: number | null;
  /** over the add-on's feed: when the add-on sent the answer (its clock); the pair window's "now" follows it */
  sent_at?: number | null }
export interface SystemUpdate { values: SystemValues | null; error: string | null }
/** Telemetry and status of one pack, read on demand (calibration). */
export interface PackLive { telemetry: Telemetry; status: Status }
/** A CAN protocol set the BMS accepted; `device` is null when the read-back of 0x51 failed. */
export interface CanProtocolSet { device: DeviceInfo | null; read_error: string | null }
/** Outcome of a parameter write. stale: the pack changed an untouched value since the edit's read, nothing written
 *  (`lock_changed`: its lock state, Group0 bit 5, among them);
 *  written with `unanswered`: the answer to the write was missing, a fresh read showed the values sent; unclear: the
 *  answer was missing and a fresh read showed neither the values sent nor those before (or failed);
 *  refused: the BMS did not take the block, `stored` is the read right before the write (after RTN 06 the switches
 *  sent are live, these are the stored ones; `switches_live` false: the CAN socket's E2, nothing was taken).
 *  CAN socket: `before` is the read right before the write (nothing there is stored, so „Vorheriger Stand“ holds for
 *  the session), an unclear write carries what the pack holds now (`read_back`, null when that read failed). */
export type ParamWrite =
  | { kind: "stale"; fresh: Parameters; lock_changed?: boolean }
  | { kind: "written"; read_back: Parameters | null; read_error: string | null; unanswered?: boolean; before?: Parameters }
  | { kind: "unclear"; error: string; read_back?: Parameters | null; before?: Parameters }
  | { kind: "refused"; refusal: "refused" | "invalid" | "locked"; stored: Parameters; switches_live?: boolean };
/** Outcome of a device name write (RS485-1/2). */
export type NameWrite =
  | { kind: "stale"; fresh: Parameters }
  | { kind: "unchanged"; fresh: Parameters }
  | { kind: "written"; read_back: Parameters | null; read_error: string | null }
  | { kind: "refused"; refusal: "refused" | "invalid" | "locked"; stored: Parameters }
  | { kind: "unclear"; error: string; read_back: Parameters | null };
/** The last write of a pack at this installation and the parameters it replaced. */
export interface ParamHistory { last_written: number | null; previous: Parameters | null }
/** A serial number write the BMS accepted; `master_updated`: installations whose stored master serial followed;
 *  `master_unchecked`: master String 2, but the old or new value could not be read, so none was updated;
 *  `board_unchecked`: String 1 of a known board, but the database could not keep the new value for it. */
export interface SerialSet { value: SerialValue | null; read_error: string | null; master_updated: string[]; master_unchecked: boolean; board_unchecked: boolean }
/** Recording into the history database. Off by default; changes apply at once. */
export interface HistorySettings {
  enabled: boolean;
  /** per installation id: `packs` null = every polled pack (also ones found later), a list = only these (empty: no
   *  pack); `system` its master values (absent: the global `system`); an installation without an entry records every
   *  pack */
  targets: Record<string, { packs: number[] | null; system?: boolean | null }>;
  /** master values of an installation without its own choice */
  system: boolean;
  /** an earlier build's one pack list, given to the installations that had recorded (shown until dismissed) */
  moved?: { packs: number[]; sites: string[] } | null;
  /** minimum seconds between two rows per pack (0 = every poll) */
  interval_s: number;
  /** days every answer is kept; older ones become minute values */
  keep_full_days: number;
  /** days minute values are kept after that, 0 = forever */
  keep_minutes_days: number;
}
/** `held`: connected, but recording waits until the bank is checked (right bank before writing) */
export interface HistoryStatus { settings: HistorySettings; active: boolean; path: string | null; bytes: number; rows: number;
  /** the latest row written on the current (or last) connection, that connection's installation, the packs it saved
   *  rows of and whether it saved master values */
  last_row?: number | null; last_site?: string | null; saved_packs?: number[]; saved_system?: boolean; preparing?: boolean; held?: boolean;
  /** the first row written on that connection (kept until it ends) */
  first_row?: number | null; recorder_gen?: number | null;
  /** why it waits: no read decided yet, only boards this installation does not know yet (until „Übernehmen“), a pack of another installation */
  held_reason?: "pending" | "confirm" | "foreign" | null; error: string | null }
/** the frame capture under Diagnosis; `full`: it stopped itself at that limit */
/** Answer times learnt on the monitor connection (over a network gateway; on USB every wait is fixed). */
export interface LinkTiming {
  /** the connection these times belong to; `busy`: an exchange holds it now, no times in this answer */
  gen: number;
  busy: boolean;
  adaptive: boolean;
  classes: { class: "ascii" | "modbus" | "binary"; samples: number; p90_ms: number | null; max_ms: number | null; budget_ms: number }[];
}

/** The access matrix (`openbms_proto::access`): every way of every action over the three UARTs, evaluated for one pack. */
export type Channel = "uart0" | "uart1" | "uart2";
export type AccessReason =
  | { id: "firmware"; need: { kind: "patch-from"; version: [number, number] } | { kind: "image-flag"; bit: number } | { kind: "read-cap"; mask: number }; known: "yes" | "no" | "unknown" }
  | { id: "bit"; group: number; bit: number; want: boolean; known: boolean | null }
  | { id: "with-slaves"; known: number | null }
  | { id: "master-only" } | { id: "quiet-bus" } | { id: "local-board" } | { id: "not-implemented" } | { id: "view-only" }
  | { id: "marker"; on: boolean; known: "off" | "on" | "foreign" | null }
  | { id: "base"; from: [number, number, number]; known: [number, number, number] | null };
export interface AccessDecision {
  route: { action: string; channel: Channel; wire: string; implemented: boolean };
  state: "ready" | "unknown" | "blocked" | "not-implemented";
  reasons: AccessReason[];
}
export interface AccessView { gen: number; channel: Channel | null; decisions: AccessDecision[] }

export type CaptureStatus = { running: boolean; entries: number; bytes: number; timeouts: number; span_ms: number; full: "entries" | "bytes" | null };
export interface SiteSpan { site: string; from: number | null; to: number | null; packs: number[]; has_system: boolean }
type Col = (number | null)[];
export interface PackCols { current: Col; soc: Col; voltage: Col; cell_max: Col; cell_min: Col; delta: Col; temp_max: Col; temp_min: Col }
export interface SystemCols { current: Col; soc: Col; voltage: Col; ccl: Col; dcl: Col; cvl: Col; cell_max: Col; cell_min: Col }
export interface HistoryEvent { pack: number; key: string; severity: Severity | ""; start: number; end: number | null }
export interface Series {
  from: number; to: number; step: number; x: number[];
  packs: Record<string, PackCols>; system: SystemCols | null; cells: Col[]; events: HistoryEvent[];
}
/** Health report (`health.rs`): per pack and local day spread (mV, all rows and at rest), last cycle count, warmest cell. */
export interface PackDay {
  day: number; rows: number; spread_p50: number | null; spread_p95: number | null;
  /** the spread figures (all and rest) come from raw rows; false: from minute maxima, a different measure */
  spread_raw: boolean;
  /** rest_minutes: distinct clock minutes with rest values (of the kind taken) */
  rest_rows: number; rest_minutes: number; rest_p50: number | null; rest_p95: number | null; cycles: number | null; temp_max: number | null;
  /** per quarter hour since local midnight the warmest cell's maximum (92, 96 or 100 slots by the day's length), null
   *  without a value */
  temp_slots: (number | null)[];
  /** BMS balancing bits of the day: OR (bit n = cell n+1), rows with a bit set of rows with a status; null without a status */
  bal_mask?: number | null; bal_rows?: number | null; bal_n?: number | null;
}
export interface PackReport {
  pack: number; days: PackDay[]; cycles_per_30d: number | null; cycle_resets: number;
  /** counted increase and the time it spans (ms), the segments of the rate; null without counts */
  cycles_gained: number | null; cycles_span_ms: number | null;
}
/** Per pair and day: matched samples under load, minutes with samples, the plus pack's share (%); `equalizing`: of them,
 *  samples the states of charge may explain (information, they still count). */
export interface PairDay {
  day: number; samples: number; minutes: number; share: number | null; equalizing: number; marked: boolean;
}
export interface PairReport { plus: number; minus: number; days: PairDay[] }
/** `spread_from`: first row with spread data in the period; `raw_from`: first raw row (pair figures start there). */
export interface HealthReport { from: number; to: number; packs: PackReport[]; pairs: PairReport[]; spread_from: number | null; raw_from: number | null }
export interface ExportStats { rows: number; files: string[] }
/** About view: the app's version and its data folder (databases, exports, logs) */
export interface AppInfo { version: string; data_dir: string }
/** AI access (MCP): the consent file `ai-access.json` (`ai_access.rs`); scope "all" or chosen installation ids */
export interface AiPolicy { version: number; enabled: boolean; scope: "all" | { installations: string[] }; full_serials: boolean; sql: boolean }
/** the policy, each installation's neutral label beside its name, the executable for the client entry (null with a reason) */
export interface AiAccessView {
  policy: AiPolicy;
  labels: { label: string; id: string; name: string; archived: boolean }[];
  executable: string | null;
  executable_refused: string | null;
}
/** the self-check's codes (`--mcp --check`) */
export type AiCheck = Record<string, unknown>;
/** what the data folder holds (`storage.rs`); sizes in bytes */
export type StorageKey = "recording" | "installations" | "firmware_logs" | "parameters" | "exports" | "backups" | "imports" | "other";
export interface StorageCategory { key: StorageKey; bytes: number; files: number }
export interface InstallationData { id: string; name: string; has_data: boolean; recording_rows: number; recording_events: number }
/** an emptying that waits for the next start or failed (`storage.rs`) */
export interface EmptyJob { state: "requested" | "running" | "failed"; done: string[]; error: string | null }
export interface StorageOverview {
  dir: string; total: number; free: number | null; categories: StorageCategory[];
  recording_rows: number; recording_span: [number, number] | null;
  /** deleted, but the file is not yet smaller */
  reclaimable: number; bms_records: number; open_imports: number; installations: InstallationData[];
  job: EmptyJob | null;
}
/** the fixed pages the About view opens in the browser */
/** a newer version from the GitHub releases (`updater.rs`); notes: the release notes (Markdown) */
export interface UpdateInfo { version: string; current: string; notes: string | null; date: string | null }
export interface UpdateProgress { done: number; total: number | null }
export type AboutLink = "repo" | "releases" | "changelog" | "issues" | "license" | "docs";
export interface ImportStats { rows: number; skipped: number; from: number | null; to: number | null }
/** custom = not in the vendor allowlist (only with custom firmware allowed) */
export interface FirmwareImage { release: string; device: string; bytes: number; blocks: number; sha256: string; kind: "original" | "maintenance" | "custom"; custom: boolean; power_rtc?: boolean; pack_cutoff?: boolean; positive?: boolean;
  /** a listed patched build: its OEM base („16.06.13“), which an EMU1101-EXT name does not carry */
  base?: string | null }
export type FirmwareStage = "preflight" | "bootloader" | "erase" | "block" | "finalize" | "app_restart" | "post_check";
/** `attempt`: the run it belongs to (`FlashStarted.attempt`) */
export interface FirmwareProgress { attempt?: number; stage: FirmwareStage; block: number | null; total: number | null }
/** End of a flash. written = W F E was sent, so after an error the board may have no application; pending = the
 *  pack may hang in its bootloader and its record stays. */
export interface FirmwareDone {
  /** the run it ends (`FlashStarted.attempt`, a recovery's start answer) */
  attempt?: number;
  /** the identity and version check of the image written on its own: "match", "mismatch", "unchecked" */
  identity?: "match" | "mismatch" | "unchecked";
  ok: boolean; error: string | null; stage: FirmwareStage | null; written: boolean; before: DeviceInfo | null; after: DeviceInfo | null; log: string; pending: boolean; log_error?: string | null; comparison?: FlashComparison | null;
  /** a recovery: the address the restarted application answered at (null: did not show, transfer confirmed) */
  recovered_at?: number | null; recovery?: boolean;
  /** the board reports another identity than the image written (its version, "?" for an unknown format) */
  mismatch?: string | null;
  /** `proof`: what became of the version proof this attempt owes (backend `proof_state`) */
  evidence?: { ambiguous: boolean; error: string | null; proof?: "none" | "stored" | "failed" | "absent" } }
/** SOC, remaining and learned full capacity, cycles (backend `flash_check::Charge`). */
export interface Charge { soc: number; remaining_ah: number; full_ah: number; cycles: number }
/** One side of the comparison before/after a flash (backend `flash_check::Side`); null: not read or not supported. */
export interface FlashSide {
  serial: string | null;
  build: { version: string; format: number; build_id: string; flags: number } | null;
  /** Group0 bit 3 set allows power/clock over the CAN socket (EMU1101-EXT); false: clear allows (TEMP(maint-1.6): the first MAINT 1.6); null: unknown */
  positive: boolean | null;
  switches: number[] | null;
  charge: Charge | null;
}
/** The target before and once back after a finished flash (backend `flash_check::Comparison`): a report, nothing acts on it. */
export interface FlashComparison {
  before: FlashSide;
  after: FlashSide;
  identity: "same" | "changed" | "unchecked";
  params: { index: number; key: string; unit: string; before: number; after: number }[] | null;
  switches: { group: number; before: number; after: number }[] | null;
  charge: boolean | null;
  verdict: "same" | "differs" | "incomplete";
}
/** A post-flash check read (backend `firmware_recheck`). `bus`: "quiet" (read), "traffic" (not quiet), "monitor" (the
 *  monitor holds the port: nothing opened, nothing stopped), "error" (the listen failed, `error`). `comparison` and
 *  `identity` null: no flash of that attempt pinned at the address. */
export interface Recheck {
  bus: "quiet" | "traffic" | "monitor" | "error"; error: string | null; info: DeviceInfo | null; name: string | null;
  comparison: FlashComparison | null; identity: "match" | "mismatch" | "unchecked" | null; mismatch: string | null;
}
/** The right-bank check of a flash: "none" without an installation. */
/** `marker` (master only): "checked" when a fresh read of the installation's control channel decided C', "unchecked"
 *  without one (the marker last seen was not on). */
export interface FlashStarted { attempt?: number; bank: "match" | "stored" | "unchecked" | "none"; marker?: "checked" | "unchecked" | "latent" | "released" }
/** One pack found by „Platine flashen“; `serial`: String 2 as read (null: not readable or not set). */
/** `version`/`marker`: the build's 64/03 and marker over RS485-1/2 (image flag bit 4); null: not shown there. */
export interface BenchPack { address: number; info: DeviceInfo; serial: string | null; version: string | null; marker: "on" | "off" | "foreign" | null }
/** `traffic` > 0: the port was not quiet, nothing searched. */
export interface BenchScan { traffic: number; packs: BenchPack[]; cancelled: boolean }

export type ControlEndpoint = { kind: "serial"; path: string } | { kind: "tcp"; addr: string };
/** An installation: endpoints may belong to several installations; `master_serial`, `archived`, `legacy` (the endpoint
 *  text it was moved in from, „übernommen“) and `last_connect` are set by the backend. */
export interface Installation { id: string; name: string; endpoints: string[]; control: ControlEndpoint | null; master_serial?: string | null; archived?: boolean; legacy?: string | null; last_connect?: number | null }
/** Settings an installation owns (JSON each, null: none). */
export interface InstallationSettings { cell_types: Record<string, unknown>; groups: unknown; pairs: unknown; diagnosis: unknown; notifications: unknown; devices: unknown; wiring: unknown;
  /** the Home Assistant (MQTT) broker, without password */
  mqtt?: { host: string; port: number; user: string; tls: boolean; base: string } | null;
  /** which packs a direct RS485 connection polls (`connCheck.packsOf`) */
  packs?: unknown }
export type SettingKey = "cell_types" | "groups" | "pairs" | "diagnosis" | "notifications" | "devices" | "wiring" | "mqtt" | "packs";
/** One slice of the balancer timeline (ms per state; time without a row is in none). External balancer computed:
 *  active / inactive / unknown / unassigned. BMS as reported: bal (a minute row by its share) / idle / no_status;
 *  cells: most cells at once in a single answer; minutes: minute rows that balanced (only their share is known). */
export interface BalancerSlice { from: number; to: number; active: number; inactive: number; unknown: number; unassigned: number; bal: number; idle: number; no_status: number; cells: number; minutes: boolean }
/** `balancer_timeline` (balancer.rs): measured is false while no device is read. */
export interface BalancerTimeline { from: number; to: number; slices: BalancerSlice[]; total: BalancerSlice; devices: string[]; first_assigned: number | null; measured: boolean }
/** `cell_analysis` (cell_analysis.rs): what the recorded raw rows say about each cell of a pack. */
export type CellClass = "ok" | "rest_ok" | "soc_offset" | "rest_offset" | "capacity" | "ambiguous" | "resistance" | "measurement" | "none";
export type CellReason =
  | { key: "within" } | { key: "partial"; top: boolean; bottom: boolean; r: boolean; steps: number } | { key: "rest_only"; rest: number } | { key: "rest"; rest: number }
  | { key: "same_sign"; top: number; bottom: number } | { key: "capacity"; top: number; bottom: number }
  | { key: "ambiguous"; top: number; bottom: number; steps: number } | { key: "resistance"; pct: number; steps: number }
  | { key: "offset"; rest: number; load: number } | { key: "jumps"; count: number } | { key: "no_rest"; rows: number }
  | { key: "top_only"; top: number } | { key: "bottom_only"; bottom: number } | { key: "pattern"; top: number; bottom: number }
  | { key: "r_slight"; pct: number };
/** One cell: median deviation from the row median (mV) per situation, null with too few rows; top/bottom also corrected by
 *  the cell's resistance (null without it); resistance in mΩ and % of the pack median; mean place passing 3.45 V. */
export interface CellResult {
  cell: number; rest: number | null; rest_rows: number; load: number | null; top: number | null; bottom: number | null;
  top_corr: number | null; bottom_corr: number | null; r_mohm: number | null; r_pct: number | null; steps: number; order: number | null; jumps: number;
  class: CellClass; reason: CellReason;
}
export interface CellAnalysis {
  from: number; to: number; cell_count: number; rows: number; incomplete: number; minute_rows: number;
  balancer_active: number; balancer_unknown: number; balancer: boolean;
  rest_rows: number; top_rows: number; bottom_rows: number; load_rows: number; bms_left_out: number; rest_no_status: number;
  steps: number; r_median: number | null; charges: number; cells: CellResult[];
  /** mean deviation (mV) per cell and slice of [from, to] */
  heat: (number | null)[][];
}
/** The connection's installation and why notifications are off for it: CAN socket with the master not matched
 *  (`can_no_serial`: none stored for address 0 to compare), RS485-1/2 with no pack confirmed yet. */
export interface NotifyStatus { installation: string | null; can_unchecked: boolean; can_no_serial: boolean; none_confirmed: boolean }
export interface Board { id: number; bms_serial: string; battery_serial: string | null; first_seen: number; last_seen: number; aliases: string[] }
/** board: "current" (the newest board at the place), "previous" (another board, swapped since), "unclear". */
export interface StoredSnapshot { id: number; address: number; bms_serial: string | null; at: number; kind: "read" | "written" | "refused"; board: "current" | "previous" | "unclear" }
export interface LogEntry { id: number; address: number | null; at: number; kind: string; release: string | null; result: string | null; file: string }
export interface PlaceView { address: number; boards: Board[]; cell_type: string | null; snapshot: StoredSnapshot | null; flash: LogEntry | null }
export interface InstallationOverview {
  places: PlaceView[];
  counts: { boards: number; places: number; snapshots: number; bms_records: number; logs: number; layout: boolean; diagnosis: boolean };
  recorded: number; recorded_from: number | null; recorded_to: number | null; log_dir: string | null;
}
/** The newest stored parameter block of a place, parsed (null: not readable). */
export interface SnapshotParams { id: number; address: number; at: number; kind: StoredSnapshot["kind"]; board: StoredSnapshot["board"]; bms_serial: string | null; parameters: Parameters | null;
  /** a read after a refused write whose switches differ from the stored ones then: maybe live in RAM only */
  switches_unconfirmed?: boolean;
  /** the patch the read was taken under (the proof of that connection); null: none proven then */
  patch?: PackPatch | null }
/** The old settings of one site key, raw text as found in the browser storage. */
export interface LegacyLocal { cellTypes?: string; groups?: string; pairs?: string; diag?: string }
/** What a patched firmware offers (by its patch version; never compared against a version number in the UI). */
/** `power_rtc`: image flag bit 1 of the pack's own 64/03 (ein/aus, restart and the clock over the CAN socket with the lock
 *  Group0 bit 3); null: not known (a stored proof carries no image flags). `pack_cutoff`: image flag bit 2 with patch 1.6 or
 *  later, the stored pack cutoff (Group0 bit 4 extended off, bit 5 the lock state); false below 1.6, null: not known */
export interface PatchCaps { status_split: boolean; uart1_params: boolean; uart1_identity: boolean; write_gate: boolean; start_gate: boolean; power_rtc?: boolean | null; pack_cutoff?: boolean | null;
  /** the patch version reported (a stored proof: the one its release names) and the image flag byte (null: not known) */
  version?: [number, number]; flags?: number | null;
  /** the read-capability mask of the EXT05 identity (0: none; null: not known, a stored proof) */
  read_caps?: number | null }
/** The master as read over the CAN socket bus (0x64/03, then for a supported patch 0x64/02). kind: "patched" (patch
 *  functions by its patch version; `listed`: the build's name, null when the build is not listed), "unknown-patch",
 *  "no-0x64" (firmware not proven), "unknown". `polling` after a release: "unverified" or "no-slaves". */
export interface MasterView {
  kind: "patched" | "unknown-patch" | "no-0x64" | "unknown";
  version: string | null; patch: string | null; base: string | null; build_id: string | null; listed: string | null; caps: PatchCaps | null;
  /** the hard-stop patch is compiled into the image (fixed); null: configurable (Full) or not reported */
  hard_stop: boolean | null;
  marker: "off" | "on" | "foreign" | null; marker_word: string | null; slaves: number | null;
  may_halt: boolean; may_release: boolean; polling?: "unverified" | "no-slaves";
}
/** A hard stop the pack's own behaviour showed (waiting for recharge with the charge MOSFET off), first seen at `at`. */
export interface HardStopSeen { address: number; at: number }
/** The release bits of a Group0 value, each only where the capability has it. */
export interface Gates { write: boolean | null; start: boolean | null; /** bit 3 inverted: power and clock over the CAN socket allowed */ power?: boolean | null }
/** The firmware profile of the monitor connection, read on its endpoint right after connecting (`profile.rs`). */
/** `gates_stale`: a write to the master since then left its release bits open (shown as possibly old). */
export interface ProfileView { gen: number; bus: Bus; endpoint: string; master: MasterView; gates: Gates | null; gates_stale?: boolean; at: number }
/** What proves a pack's patch version: the master's identity on this link, or a stored proof (after an app flash, or
 *  the user's confirmation) for the board with this String 2. */
export interface PackPatch { source: "master" | "live" | "flash" | "user"; role?: "master" | "pack"; release: string; caps: PatchCaps; at: number | null }
/** A pack's own addressed 64/03 on this connection (pack view only, never the master profile): proven (patch ≥ 1.5),
 *  negative (another identity format or an older patch), undecided (silence or an error). */
/** `power_rtc`: image flag bit 1 of a proven pack (ein/aus, restart and the clock over the CAN socket); `pack_cutoff`: its
 *  stored pack cutoff (image flag bit 2, patch 1.6 or later). */
/** 0x64/04 (EMU1101-EXT, image flag bit 5): the stored parameter and SOC copies (primary, backup) as read from flash; `lock`: the
 *  pack lock stored in each parameter copy (null: unknown or not supported); `cache`: runtime cache flags. */
export type DiagRecord = "empty" | "valid" | "invalid" | "unknown";
export type DiagCompare = "not-comparable" | "same" | "different" | "unknown";
/** The image flags and the read-capability mask of a pack's own 0x64/03 (`pack_image_flags`). */
export interface ImageBits { flags: number; read_caps: number }
/** 0x64/05 (read-capability bit 1): the active calibration and the stored copies. Gains are raw factors, zero bases raw
 *  ADC counts (not amperes). A stored copy is decoded only when strictly valid; its raw bytes are always kept. */
export type CalPage = "active" | "primary" | "backup";
export interface Coefficients { cells: number[]; voltage: [number, number]; current_gain: [number, number]; zero: [number, number] }
export type CalibrationPage =
  | { kind: "active"; invalid_bits: number; cell_count: number; coefficients: Coefficients; reference: [number, number]; raw_sample: [number, number]; current_ma: [number, number] }
  | { kind: "stored"; page: CalPage; class: "erased" | "valid" | "invalid" | "unknown"; crc_ok: boolean; declared_len: number; raw: string; coefficients: Coefficients | null; invalid_bits: number | null };
export interface CalPageRead { page: CalPage; value: CalibrationPage | null; error: string | null }
/** 0x64/06: the stored capacity records against the live values; `records` / `energy`: the read-capability bits 2 / 3
 *  that vouch for each part; `checkpoint`: a planned restart saves first (image flag bit 6). */
export interface SocRecord { remaining_ah: number; full_ah: number; charged_kwh: number; discharged_kwh: number; cycles: number; soc_reference: number; soc_decrease: number }
export interface SocStore {
  class: [DiagRecordClass, DiagRecordClass]; compare: DiagCompare; crc_ok: [boolean, boolean]; boot: "fallback" | "primary" | "backup" | "unknown";
  live_p58_ah: number; live_p59_ah: number; live_charged_kwh: number; live_discharged_kwh: number; live_remaining_ah: number; live_full_ah: number; live_soc: number;
  raw: [string, string]; records: [SocRecord | null, SocRecord | null];
}
export type DiagRecordClass = "erased" | "valid" | "invalid" | "unknown";
/** 0x64/07 (EMU1101-EXT Full 1.6.7, capability bit 4): the master's CCL decrease step in A per online pack per update
 *  (`down` 1..20), the fixed upward step and the bounds as the firmware reports them. */
export interface CclStep { down: number; up: number; min: number; max: number }
/** A confirmed read of the master's step and its String 2 read in the same session (null: not checkable, no save). */
export interface CclRead { step: CclStep; serial: string | null }
/** A saved step: the separate read-back after the acknowledged set. */
export interface CclSaved { step: CclStep; serial: string }
/** The per-pack full detection (EMU1101-EXT Full 1.6.8, capability bit 6, 64/0A–0B): stored mode, threshold per cell (mV,
 *  0 for OEM) and the extra cell-spread check (mV, 0 = off); `effective` is what the firmware applies (suspended: stored
 *  Active, the live parameters do not fit). */
export type FdMode = "oem" | "monitor" | "active";
export type FdEffective = FdMode | "suspended";
export interface FdSetting { mode: FdMode; threshold_mv: number; spread_mv: number }
export interface FdPolicy { setting: FdSetting; effective: FdEffective }
/** The live parameters the firmware checks, raw: P65 cells, P80 %, P2/P3/P4 mV, P14 cV. */
export interface FdLimits { cells: number; p80: number; p2_mv: number; p3_mv: number; p4_mv: number; p14_cv: number }
/** One failed firmware condition with the numbers it compared (`full_detect::Violation`). */
export type FdViolation = { id: "cells"; n: number } | { id: "p80"; v: number } | { id: "not-below-p4"; mv: number; p4: number }
  | { id: "not-above-p3"; mv: number; p3: number } | { id: "not-above-p2"; mv: number; p2: number }
  | { id: "not-below-p14"; pack_cv: number; p14: number } | { id: "not-below-cvl"; pack_cv: number; cvl_dv: number };
/** The identity a value was read under (the write checks the same build again). */
export interface PackIdentity { version: string; build_id: string; read_caps: number; flags: number }
/** A confirmed read of one pack's setting, with its String 2, fresh limits and Group0 of the same session. */
export interface FdRead { address: number; gen: number; channel: Channel; identity: PackIdentity; policy: FdPolicy; serial: string | null;
  limits: FdLimits | null; group0: number | null; violations: FdViolation[] }
export interface FdSaved { address: number; gen: number; policy: FdPolicy; serial: string }
/** Offsets 24–31 of a Full pack's snapshot, raw codes (`fullDetectLive.ts` names them). */
export interface SocExt { high: number; low: number; extra_wait: number; candidate: number; blocker: number; mode: number }
/** 0x64/09 (capability bit 5): live values of the full detection, not an atomic sample, no device time. */
export interface SocSnapshot { status: number; native_flags: number; event6_raw: number; event1: number; event2: number; soc_tenths: number;
  current_ca: number; pack_cv: number; cell_max_mv: number; cell_min_mv: number; native_target_cv: number; soc_rounded: number;
  native_validity: number; native_low: number; native_high: number; ext: SocExt | null; ext_unexpected: boolean }
/** `at_ms`: when the 09 answer arrived; `detail_at_ms`: when the setting and limits were read (null: not asked this time). */
export interface SnapshotRead { address: number; gen: number; at_ms: number; identity: PackIdentity; snapshot: SocSnapshot; policy: FdPolicy | null; limits: FdLimits | null;
  detail_at_ms: number | null }
export interface SocStoreRead { store: SocStore; records: boolean; energy: boolean; checkpoint: boolean }
export interface MemoryDiagnosis { params: [DiagRecord, DiagRecord]; params_compare: DiagCompare; soc: [DiagRecord, DiagRecord]; soc_compare: DiagCompare; lock: [boolean | null, boolean | null]; cache: number }
export interface PackProbeView { gen: number; address: number; state: "proven" | "negative" | "undecided";
  /** the display name („EMU1101-EXT Full 1.6.5“) and the OEM base („16.06.13“) of its 64/03 */
  version: string | null; base?: string | null; listed: string | null; build_id: string | null; hard_stop: boolean | null; power_rtc?: boolean | null; pack_cutoff?: boolean | null;
  /** the patch version of its 64/03 (also a negative finding's) and, when proven, its image flag byte */
  patch_version?: [number, number] | null; flags?: number | null; read_caps?: number | null }
/** `marker_read`/`marker_set`: the board's identity and marker on this connection. `kind` "no-uart0": RS485-1/2 with a
 *  build that shows its marker on the CAN socket only; "unknown" on RS485-1/2 also an older build or the original. */
export interface MarkerView {
  gen: number; address: number; bus: "can" | "pack";
  kind: "patched" | "no-uart0" | "unknown-patch" | "no-0x64" | "unknown";
  version: string | null; marker: "off" | "on" | "foreign" | null; slaves: number | null;
  may_set: boolean; may_clear: boolean;
}

export type MaintError =
  | { kind: "connection"; message: string } | { kind: "unsupported" } | { kind: "no-answer" } | { kind: "rejected"; rtn: number }
  | { kind: "start-refused"; reason: string }
  | { kind: "timeout"; marker: "off" | "on" | "foreign"; slaves: number } | { kind: "refused"; reason: string } | { kind: "busy" }
  | { kind: "store"; message: string } | { kind: "other-bank"; serial: string } | { kind: "bootloader-pending"; pack: number; endpoint: string };
/** The panel's live status: a short listen on the pack bus, and with a CAN socket the master read. */
export interface LiveStatus { bus: "quiet" | "polling" | "traffic" | "no-port" | "port-error" | "error" | "monitor"; polled: number[]; bus_error: string | null; master: MasterView | null; master_error: MaintError | null }
export interface BankView { state: "match" | "stored" | "mismatch" | "unchecked" | "absent" | "none"; serial: string | null }
/** `cancelled`: stopped by „Abbrechen“, `packs` holds what answered until then */
/** `identities`: each pack's own 64/03 as far as known (the pack bus cannot give it); missing: not checked */
export interface PackScan { packs: [number, DeviceInfo][]; bank: BankView; cleared: number[]; cancelled: boolean; identities?: PackProbeView[]; no_serial?: number[]; series_scan: number | null;
  /** each found pack's String 2 for a series (backend `serial_states`) */
  serials?: { address: number; state: "verified" | "blank" | "duplicate" | "unread" }[] }
/** A pack that may hang in its bootloader after an interrupted flash, per pack bus endpoint. */
export interface Pending { id: number; endpoint: string; pack: number; release: string; since: number; bms_serial?: string | null }
/** `latent`: the marker was last seen on and the master now runs an image without 0x64 (the marker word stays in flash). */
export interface Alerts { markers: { installation: string; name: string; at: number; latent?: boolean }[]; pending: Pending[] }


// tests run without a window: the preview API then
/** The installation chosen in the UI (null: „Nur ansehen“), sent with every write to a pack: the backend refuses a
 *  write when the connection belongs to another one. Set by the installation store. */
let chosen: string | null = null;
export const setChosenInstallation = (id: string | null) => { chosen = id; };
export const chosenInstallation = (): string | null => chosen;
// the backend's generation of the last connect (`connect` returns it)
let linkGen = 0;
/** The chosen installation and the last connection as one key: a series of writes or a late answer that began under
 *  another key belongs to another bank or connection. */
export const linkNow = () => `${chosen ?? ""}|${linkGen}`;
/** The generation of the last connect (the panel's „Monitoring anhalten“ counts only for that monitor). */
export const linkGeneration = () => linkGen;

const inTauri = typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;

/** What `connect` did: the endpoint linked to the installation now, the generation, the first pack that answered, and
 *  the firmware profile read on this endpoint. */
/** Where the data come from: the monitor's own RS485 connection or the Seplos BMS add-on's feed over MQTT (read-only). */
export type Source = "bus" | "mqtt";
/** `system`: the check was answered by the master's system values (CAN socket), not by a pack at `answered`. */
export interface Connected { linked: boolean; answered: number; system?: boolean; gen: number; profile: ProfileView; source: Source }
/** The link the backend holds now (null: none). */
export interface LinkState { gen: number; source: Source;
  /** the connection itself: the same after an add-on restart (which moves `gen`), another after a new connect; 0: none */
  connection: number; installation: string | null }
/** One pack's identity and parameters as the add-on last read them (feed meta). */
export interface FeedPack { address: number; device: DeviceInfo | null; battery_serial: SerialValue | null; bms_serial: SerialValue | null;
  parameters: Parameters | null; parameters_at: number | null;
  /** the read-capability mask of the board's EMU1101-EXT identity (64/03) as the add-on read it */
  read_caps?: number | null;
  /** the master's CCL decrease step as the add-on last confirmed it (null: no confirmed value) and its read time (add-on clock) */
  ccl?: CclStep | null; ccl_at?: number | null }
/** The add-on's feed (event "feed"): "waiting" for the first measurement, "live", "off" (switched off in the add-on),
 *  "offline" (the add-on reports itself gone), "broker" (the broker connection failed, `link_error`; it reconnects), "denied" (the broker refused the subscription).
 *  `skew_ms`: its clock minus the Monitor's. */
export interface FeedState { gen?: number; state: "waiting" | "live" | "off" | "offline" | "broker" | "denied"; boot: string | null; boot_changed: boolean; skew_ms: number | null;
  /** the bus the add-on polls (its meta): "uart1" the CAN socket (with the master's values), "uart0" RS485-1/2 */
  bus?: string | null;
  version_error: string | null; link_error?: string | null; packs: FeedPack[] }

/** A write's result from the backend: the value and whether the target had no serial to check the bank with. The
 *  wrapper hands on the value and reports `unchecked` to the note in the Parameters view (`bank.ts`). */
const written = <T,>(address: number, p: Promise<{ value: T; unchecked: boolean }>): Promise<T> =>
  p.then((r) => { if (r.unchecked) noteUnchecked(address); return r.value; });

/** The demo has no device: a CAN socket whose master does not know 0x64. */
const DEMO_PROFILE: ProfileView = {
  gen: 0, bus: "can", endpoint: "demo", gates: null, at: 0,
  master: { kind: "no-0x64", version: null, patch: null, base: null, build_id: null, listed: null, caps: null, hard_stop: null, marker: null, marker_word: null, slaves: null, may_halt: false, may_release: false },
};

const tauriApi = {
  listPorts: () => invoke<string[]>("list_ports"),
  /** `installation` null: „Nur ansehen“ (nothing stored, no writes). `linked`: the endpoint was linked to it just now. */
  /** opens the port and checks that a pack answers (`addresses` first, then the rest of 0..15); no answer: error
   *  JSON `{ kind: "no-answer", noise, intra, busy }`, the port is closed again */
  connect: (endpoint: Endpoint, installation: string | null, addresses?: number[]) =>
    invoke<Connected>("connect", { endpoint, installation, addresses: addresses ?? null })
      .then((r) => { linkGen = r.gen; setProfile(r.profile); setSource("bus"); return r; }),
  /** the connection's firmware profile (null: not connected) */
  firmwareProfile: () => invoke<ProfileView | null>("firmware_profile"),
  /** „Erneut prüfen“ on connection `gen` (CAN socket) */
  firmwareProfileCheck: (gen: number) => invoke<ProfileView>("firmware_profile_check", { gen }).then((p) => { setProfile(p); return p; }),
  /** „Dieses Pack hat die Patch-Funktionen“, bound to String 2 read now (`serial`: the one the column was read with) */
  patchProofConfirm: (installation: string, address: number, serial: string, gen: number) => invoke<PackPatch>("patch_proof_confirm", { installation, address, serial, gen }),
  /** the hard-stop observations of the connection's installation for the boards now current */
  hardStops: () => invoke<HardStopSeen[]>("hard_stops"),
  packDiagnosis: (address: number) => invoke<MemoryDiagnosis>("pack_diagnosis", { address }),
  packImageFlags: (address: number) => invoke<ImageBits | null>("pack_image_flags", { address }),
  packCalibration: (address: number) => invoke<CalPageRead[]>("pack_calibration", { address }),
  packSocStore: (address: number) => invoke<SocStoreRead>("pack_soc_store", { address }),
  /** the master's CCL decrease step (address 0, CAN socket); never a stand-in value */
  cclStepRead: () => invoke<CclRead>("ccl_step_read"),
  /** one explicit save of the master's step; `expected`: the master's String 2 the shown value was read with */
  cclStepWrite: (installation: string | null, value: number, expected: string) => invoke<CclSaved>("ccl_step_write", { installation, value, expected }),
  /** the live SOC snapshot of one pack (64/09); `detail`: also its setting and the limits (on open and on a refresh) */
  /** `gen`: the connection the request was made on (refused before any frame once another one took over) */
  socSnapshotRead: (address: number, detail: boolean, gen: number) => invoke<SnapshotRead>("soc_snapshot_read", { address, detail, gen }),
  /** one pack's full detection setting (64/0A) with its fresh limits; never a stand-in value */
  fullDetectRead: (address: number, gen: number) => invoke<FdRead>("full_detect_read", { address, gen }),
  /** one explicit save of one pack's setting; `expected`, `buildId`, `gen`: those of the read the shown value came from */
  fullDetectWrite: (installation: string | null, address: number, setting: FdSetting, expected: string, buildId: string, gen: number) =>
    invoke<FdSaved>("full_detect_write", { installation, address, setting, expected, buildId, gen }),
  firmwareSocStore: (port: string, address: number) => invoke<SocStoreRead | null>("firmware_soc_store", { port, address }),
  /** „Erneut prüfen“: the pack's own 64/03 now (CAN socket, not the master) */
  packProbe: (address: number, gen: number) => invoke<PackProbeView>("pack_probe", { address, gen }),
  packProbes: () => invoke<PackProbeView[]>("pack_probes"),
  accessView: (address: number, group0: number | null, group7: number | null, storedProof: boolean) =>
    invoke<AccessView>("access_view", { address, group0, group7, storedProof }),
  onPackProbe: (f: (p: PackProbeView) => void) => listen<PackProbeView>("pack-probe", (e) => f(e.payload)),
  onHardStop: (f: (h: HardStopSeen) => void) => listen<HardStopSeen>("hard-stop", (e) => f(e.payload)),
  /** „Beleg zurücknehmen“ */
  patchProofRevoke: (installation: string, address: number) => invoke<void>("patch_proof_revoke", { installation, address }),
  /** USB port only: asks at the other bus's baud rate (read-only) after a connect found nothing */
  probeOtherBus: (path: string, bus: Bus, addresses?: number[]) =>
    invoke<OtherBus>("probe_other_bus", { path, bus, addresses: addresses ?? null }),
  /** `lost`: the UI drops a dead link to reconnect (notifications keep watching for the lost connection) */
  connectCancel: () => invoke<void>("connect_cancel"),
  disconnect: (lost = false) => invoke<void>("disconnect", { lost }).finally(() => { setProfile(null); setSource(null); }),
  /** „Erneut prüfen“ found another profile */
  onFirmwareProfile: (f: (p: ProfileView) => void) => listen<ProfileView>("firmware-profile", (e) => f(e.payload)),
  /** without addresses: search 0..15; with addresses: only read their device info */
  /** `connecting`: the search of a connect, stopped by its „Abbrechen“ */
  /** `gen`: refused ("link-changed") once another connection than that one is current */
  scan: (addresses?: number[], connecting = false, gen: number | null = null) => invoke<[number, DeviceInfo][]>("scan", { addresses: addresses ?? null, connecting, gen }),
  startPolling: (addresses: number[], intervalMs: number, gen: number | null = null) => invoke<void>("start_polling", { addresses, intervalMs, gen }),
  /** pairs (plus, minus) polled one after the other */
  setPollPairs: (pairs: [number, number][]) => invoke<void>("set_poll_pairs", { pairs }),
  /** the broker of the "Home Assistant (MQTT)" connection (app data, readable by the user only) */
  /** read the add-on's feed from the broker instead of the RS485 bus */
  connectMqtt: (settings: MqttSettings, installation: string | null) => invoke<Connected>("connect_mqtt", { settings, installation })
    .then((r) => { linkGen = r.gen; setProfile(r.profile); setSource("mqtt"); return r; }),
  /** `installation`: its broker (password only if bound to that broker); null: the "view only" one */
  loadMqttSettings: (installation: string | null) => invoke<MqttSettings | null>("load_mqtt_settings", { installation }),
  /** for `installation`: the broker in its store row, the password locally; null: as "view only" */
  saveMqttSettings: (installation: string | null, settings: MqttSettings) => invoke<void>("save_mqtt_settings", { installation, settings }),
  /** CAN socket bus: read the master's system values once and send them as a "system" event */
  systemOnce: () => invoke<void>("system_once"),
  stopPolling: () => invoke<void>("stop_polling"),
  /** battery and BMS serial number, as far as the connected bus shows them; `binary` (CAN socket): ask this pack over
   *  the binary service even when the connection's master does not offer it */
  serialNumbers: (address: number, binary = false) => invoke<SerialRead>("serial_numbers", { address, binary }),
  onPack: (f: (u: PackUpdate) => void) => listen<PackUpdate>("pack", (e) => f(e.payload)),
  onSystem: (f: (u: SystemUpdate) => void) => listen<SystemUpdate>("system", (e) => f(e.payload)),
  /** the add-on's feed while the source is MQTT */
  onFeed: (f: (u: FeedState) => void) => listen<FeedState>("feed", (e) => f(e.payload)),
  /** a valid answer in the poll loop, before its pack event (`timing::CONN_LOST`) */
  onAnswer: (f: () => void) => listen("answer", () => f()),
  /** The backend dropped a dead link (gateway closed the socket, I/O error) and stopped polling. */
  onLinkLost: (f: (err: string) => void) => listen<string>("link-lost", (e) => f(e.payload)),
  /** The pack bus panel or a flash stopped the monitor to use the pack port: not a lost link. */
  onMonitorStopped: (f: () => void) => listen("monitor-stopped", () => f()),
  /** a serial read or a write's check found a pack whose board this installation does not know yet */
  onBankUnconfirmed: (f: (v: IdentityView) => void) => listen<IdentityView>("bank-unconfirmed", (e) => f(e.payload)),
  /** „Übernehmen“: the listed unconfirmed packs of this connection belong to `installation`; returns those recorded */
  bankConfirm: (installation: string, addresses: number[]) => invoke<number[]>("bank_confirm", { installation, addresses }),
  /** the serial reads after connection `gen` have ended (also with no pack found): a bank nothing decided records */
  bankReadsDone: (gen: number) => invoke<void>("bank_reads_done", { gen }),
  /** RS485-1/2: the endpoint was linked to the installation once its bank was decided; the installation's name */
  onBankLinked: (f: (name: string) => void) => listen<string>("bank-linked", (e) => f(e.payload)),
  loadUserCells: () => invoke<unknown[]>("load_user_cells"),
  saveUserCells: (cells: unknown[]) => invoke<void>("save_user_cells", { cells }),
  historyStatus: () => invoke<HistoryStatus>("history_status"),
  setHistorySettings: (settings: HistorySettings) => invoke<HistoryStatus>("history_settings", { settings }),
  historySites: () => invoke<SiteSpan[]>("history_sites"),
  historySeries: (site: string, from: number, to: number, packs: number[], cellsPack: number | null, maxPoints: number) =>
    invoke<Series>("history_series", { site, from, to, packs, cellsPack, maxPoints }),
  healthReport: (site: string, from: number, to: number, pairs: { plus: number; minus: number }[]) =>
    invoke<HealthReport>("health_report", { site, from, to, pairs }),
  /** both balancing lanes of a pack in `slices` parts of the span; `devices`: the installation's device setting */
  balancerTimeline: (site: string, pack: number, from: number, to: number, devices: unknown, slices: number) =>
    invoke<BalancerTimeline>("balancer_timeline", { site, pack, from, to, devices, slices }),
  /** the cell analysis of a pack from its raw rows; `slices` heatmap columns (0 = none) */
  cellAnalysis: (site: string, pack: number, from: number, to: number, devices: unknown, slices: number) =>
    invoke<CellAnalysis>("cell_analysis", { site, pack, from, to, devices, slices }),
  /** `packs` empty: no pack rows; `system`: the master's rows too. CSV with both: `<name>_master.csv` beside it, or a
   *  fresh pair of names when that exists (the result names the files written) */
  historyExport: (site: string, from: number, to: number, packs: number[], system: boolean, format: "jsonl" | "csv", path: string) =>
    invoke<ExportStats>("history_export", { site, from, to, packs, system, format, path }),
  historyImport: (path: string, site: string) => invoke<ImportStats>("history_import", { path, site }),
  /** Folders the file dialogs start in: [old recordings, exports]. */
  historyDirs: () => invoke<[string, string]>("history_dirs"),
  revealHistory: (path: string | null) => invoke<void>("reveal_history", { path }),
  parameters: (address: number) => invoke<Parameters>("parameters", { address }),
  /** Saves into the app's parameters folder and returns the full path. */
  saveParameters: (name: string, content: string) => invoke<string>("save_parameters", { name, content }),
  revealParameters: (path: string | null) => invoke<void>("reveal_parameters", { path }),
  appInfo: () => invoke<AppInfo>("app_info"),
  aiAccess: () => invoke<AiAccessView>("ai_access"),
  setAiAccess: (policy: AiPolicy) => invoke<AiAccessView>("set_ai_access", { policy }),
  aiAccessCheck: () => invoke<AiCheck>("ai_access_check"),
  storageOverview: () => invoke<StorageOverview>("storage_overview"),
  /** one installation, or all with null; backup: a folder outside the data folder for the ZIPs first. Errors
   *  `busy:<why>`, `open-import`, `maint-missing`, `backup-inside-data` */
  storageClear: (installation: string | null, backup: string | null) => invoke<{ compacted: boolean; backups: string[] }>("storage_clear", { installation, backup }),
  /** the bytes freed */
  storageDeleteBackups: () => invoke<number>("storage_delete_backups"),
  /** empties the data folder at the next start (after the ZIPs into backup) and restarts now */
  storageEmpty: (backup: string | null) => invoke<void>("storage_empty", { backup }),
  storageEmptyRetry: () => invoke<void>("storage_empty_retry"),
  storageEmptyDrop: () => invoke<void>("storage_empty_drop"),
  openLink: (which: AboutLink) => invoke<void>("open_link", { which }),
  /** null: this version is current */
  updateCheck: () => invoke<UpdateInfo | null>("update_check"),
  /** downloads, verifies and installs the checked update, then the app restarts; errors `busy:<why>`, `no-update` */
  updateInstall: () => invoke<void>("update_install"),
  onUpdateProgress: (f: (p: UpdateProgress) => void) => listen<UpdateProgress>("update-progress", (e) => f(e.payload)),
  /** RS485-1/2, and over the CAN socket a pack with the power and clock service (`power.ts`) */
  bmsClock: (address: number) => invoke<BmsTime>("bms_clock", { address }),
  /** sets the clock to `time` and returns the clock read back; over the CAN socket after the identity check and the lock
   *  bit (`{"kind":"uart1","error":"power-locked"|"rtc-failed"|…}`) */
  setBmsClock: (address: number, time: BmsTime) => written(address, invoke<{ value: BmsTime; unchecked: boolean }>("set_bms_clock", { address, time, installation: chosen })),
  /** Telemetry and status of one pack, for the live values of the calibration and the control; both buses. */
  packLive: (address: number) => invoke<PackLive>("pack_live", { address }),
  /** The learned full capacity (0x42), on both buses. */
  packFullCapacity: (address: number) => invoke<number>("pack_full_capacity", { address }),
  /** RS485-1/2 only; a refusal by the BMS fails with `{"kind":"bms-refused","rtn":"refused"|"invalid"}` (see `refusal` in calibration.ts) */
  bmsCalibrate: (address: number, calibration: Calibration) => written(address, invoke<{ value: void; unchecked: boolean }>("bms_calibrate", { address, calibration, installation: chosen })),
  /** RS485-1/2 only, 1…6; once accepted, the device info read back or why that read failed */
  setCanProtocol: (address: number, protocol: number) => written(address, invoke<{ value: CanProtocolSet; unchecked: boolean }>("set_can_protocol", { address, protocol, installation: chosen })),
  /** RS485-1/2 only: reads 0x47 again, writes `edited` (changes against `base`) on top of it and reads back;
   *  `restore` sends `edited` as it is (the stored block after a refusal) */
  /** `serial`: the String 2 read with the edited column (CAN socket); the write checks the pack still has it. */
  writeParameters: (address: number, base: Wire, edited: Wire, restore: boolean, serial?: string | null, hardStop = false) => written(address, invoke<{ value: ParamWrite; unchecked: boolean }>("write_parameters", { address, base, edited, restore, serial: serial ?? null, hardStop, installation: chosen })),
  /** After the user confirmed it: the board row at `address` a CAN socket write found still listed is no longer there. */
  bankMarkGone: (address: number, board: number, at: number | null, gen: number) => invoke<boolean>("bank_mark_gone", { installation: chosen, address, board, at, gen }),
  paramHistory: (address: number, expected: string | null) => invoke<ParamHistory>("param_history", { address, expected }),
  /** RS485-1/2 only: 0xA3 (battery) / 0xA5 (BMS), read back; a refusal fails like `bmsCalibrate` */
  writeName: (address: number, expected: string, name: string) => written(address, invoke<{ value: NameWrite; unchecked: boolean }>("write_name", { address, expected, name, installation: chosen })),
  setSerial: (address: number, which: "battery" | "bms", text: string) => written(address, invoke<{ value: SerialSet; unchecked: boolean }>("set_serial", { address, which, text, installation: chosen })),
  /** RS485-1/2 only, one pack each; every one fails with `{"kind":"pack-busy",…}` while another action holds the pack
   *  (see `packBusy` in control.ts) and with a refusal like `bmsCalibrate`. Restart: 0x51 before, then up to 15 s
   *  watching for the pack to answer again. Restart and on/off also over the CAN socket of a pack with the power and
   *  clock service (identity and lock bit instead of the 0x51 before) */
  packRestart: (address: number) => written(address, invoke<{ value: RestartResult; unchecked: boolean }>("pack_restart", { address, installation: chosen })),
  /** `expect`: for off, the extended off (Group0 bit 4 at 0) the confirmation showed; the backend compares it with a fresh
   *  0x47 right before sending (`cutoff-changed`); RS485-1/2 sends no off without it */
  packOnOff: (address: number, on: boolean, expect?: boolean) => written(address, invoke<{ value: void; unchecked: boolean }>("pack_on_off", { address, on, installation: chosen, expect: expect ?? null })),
  /** The maintenance marker over this connection (read also without an installation, set and clear only with one): the
   *  CAN socket at the master (every supported EMU1101-EXT build; set and clear), RS485-1/2 at the pack's own address
   *  (image flag bit 4; read and clear). */
  markerRead: (address: number) => invoke<MarkerView>("marker_read", { address, installation: chosen }),
  markerSet: (address: number, on: boolean) => invoke<MarkerView>("marker_set", { address, on, installation: chosen }),
  packHeater: (address: number, on: boolean) => written(address, invoke<{ value: void; unchecked: boolean }>("pack_heater", { address, on, installation: chosen })),
  /** history, energy counters and cycle count to 0; not reversible */
  packClearHistory: (address: number) => written(address, invoke<{ value: void; unchecked: boolean }>("pack_clear_history", { address, installation: chosen })),
  /** remaining capacity in 10 mAh; RAM only until the BMS saves its state */
  packSetRemaining: (address: number, raw: number) => written(address, invoke<{ value: void; unchecked: boolean }>("pack_set_remaining", { address, raw, installation: chosen })),
  packSetLearnedFull: (address: number, raw: number) => written(address, invoke<{ value: void; unchecked: boolean }>("pack_set_learned_full", { address, raw, installation: chosen })),
  /** the whole internal history; polling pauses meanwhile; progress as "bms-history-progress" */
  bmsHistory: (address: number) => invoke<BmsHistoryRead>("bms_history", { address }),
  bmsArchivePacks: (installation: string) => invoke<ArchivePack[]>("bms_archive_packs", { installation }),
  bmsArchive: (installation: string, address: number) => invoke<BmsArchive>("bms_archive", { installation, address }),
  bmsHistoryCancel: () => invoke<void>("bms_history_cancel"),
  onBmsHistoryProgress: (f: (p: { address: number; n: number }) => void) => listen<{ address: number; n: number }>("bms-history-progress", (e) => f(e.payload)),
  /** the end of every history read, also of one this UI lost track of */
  /** writes the CSV to a path from the save dialog */
  saveBmsHistory: (path: string, content: string) => invoke<void>("save_bms_history", { path, content }),
  firmwareCheckImage: (path: string, allowCustom: boolean, lang: string) => invoke<FirmwareImage>("firmware_check_image", { path, allowCustom, lang }),
  /** „Platine flashen“: stops the monitor, listens, then searches 0–15 on `port` with String 2 each; `control`: the board's
   *  CAN socket (endpoint key), read only, for the master marker of address 0. */
  benchScan: (port: string) => invoke<BenchScan>("bench_scan", { port }),
  /** Returns at once; progress and result arrive as events. With an installation (the pack bus panel, on its own
   *  RS485-1/2 port) its bank, board and master checks apply; without one („Platine flashen“) the board's marker is
   *  checked over RS485-1/2 where its build shows it there, and `expected` is the String 2 the search showed (the board
   *  flashed must be that one). */
  /** recovery: whether a bootloader already answers on the RS485-1/2 port (one R F L, no reset, no write); its packet size */
  firmwareRecoveryProbe: (port: string, lang: string) => invoke<number>("firmware_recovery_probe", { port, lang }),
  /** recovery: flash the one board waiting in its bootloader on `port`; progress and result as `firmwareStart` */
  firmwareRecoveryStart: (port: string, path: string, allowCustom: boolean, expectedSha256: string, confirmation: string, lang: string) =>
    invoke<number>("firmware_recovery_start", { port, path, allowCustom, expectedSha256, confirmation, lang }),
  /** `series`: a pack of the confirmed flash series (`firmwareSeriesBegin`): its run and the list as confirmed;
   *  `confirmation` is then the series phrase */
  firmwareStart: (port: string, address: number, path: string, allowCustom: boolean, expectedSha256: string, confirmation: string, lang: string, installation: string | null, expected: string | null, series: { run: number; listed: number[] } | null = null) =>
    invoke<FlashStarted>("firmware_start", { port, address, path, allowCustom, expectedSha256, confirmation, lang, installation, expected, series }),
  /** a flash series: one confirmation (`seriesPhrase`) for exactly `addresses`; its run id and the order it flashes in
   *  (slaves, master last) */
  firmwareSeriesBegin: (port: string, installation: string, addresses: number[], scanId: number, path: string, allowCustom: boolean, expectedSha256: string, confirmation: string, lang: string) =>
    invoke<{ run: number; order: number[] }>("firmware_series_begin", { port, installation, addresses, scanId, path, allowCustom, expectedSha256, confirmation, lang }),
  /** ends the series `run`: no further pack of it is admitted (a later series stays) */
  firmwareSeriesEnd: (run: number) => invoke<void>("firmware_series_end", { run }),
  /** ends a series left open with none of its packs admitted (no run id needed); refused while one of its packs runs */
  firmwareSeriesEndIdle: () => invoke<void>("firmware_series_end_idle"),
  maintInstallations: () => invoke<Installation[]>("maint_installations"),
  /** lookup only: every installation that lists the endpoint or has it as CAN socket */
  maintInstallationsOf: (endpoint: Endpoint, activeOnly = false) => invoke<Installation[]>("maint_installations_of", { endpoint, activeOnly }),
  maintSaveInstallation: (installation: Installation) => invoke<Installation>("maint_save_installation", { installation }),
  /** refused "name-required", "name-taken"; nothing is created then */
  maintCreateInstallation: (name: string, control: ControlEndpoint | null, endpoints: string[]) => invoke<Installation>("maint_create_installation", { name, control, endpoints }),
  /** the one-time move of the old data; returns the site keys done (their browser storage may go). Refused
   *  "history-preparing" while the recording's file is being prepared. */
  installationsMigrate: (local: Record<string, LegacyLocal>) => invoke<string[]>("installations_migrate", { local }),
  installationSettings: (installation: string) => invoke<InstallationSettings>("installation_settings", { installation }),
  setInstallationSetting: (installation: string, key: Exclude<SettingKey, "cell_types">, value: unknown) => invoke<void>("set_installation_setting", { installation, key, value }),
  /** the pack selection of an earlier version, stored only if the installation has none; the one in force comes back */
  installationPacksInit: (installation: string, value: unknown) => invoke<unknown>("installation_packs_init", { installation, value }),
  /** the cell types of the changed places (null removes one); the others stay */
  setInstallationCellTypes: (installation: string, changes: Record<number, unknown>) => invoke<void>("set_installation_cell_types", { installation, changes }),
  installationOverview: (installation: string) => invoke<InstallationOverview>("installation_overview", { installation }),
  /** merges `source` into `target`: adds, never overwrites; the log of the move keeps what was not taken */
  installationMerge: (source: string, target: string) => invoke<unknown>("installation_merge", { source, target }),
  installationArchive: (installation: string, archived: boolean) => invoke<Installation>("installation_archive", { installation, archived }),
  installationRename: (installation: string, name: string) => invoke<Installation>("installation_rename", { installation, name }),
  /** refused "installation-busy" (open work) or "installation-connected"; deletes its recording too, log files stay */
  installationDelete: (installation: string) => invoke<void>("installation_delete", { installation }),
  installationSnapshots: (installation: string) => invoke<SnapshotParams[]>("installation_snapshots", { installation }),
  /** the installation's ZIP (boards, settings, parameter states, logs; the recording only when asked) */
  installationExport: (installation: string, path: string, recording: boolean) => invoke<Exported>("installation_export", { installation, path, recording }),
  /** unpacks and checks a ZIP; writes nothing to the databases */
  installationImportInspect: (path: string) => invoke<ImportPreview>("installation_import_inspect", { path }),
  installationImportApply: (exportId: string, into: ImportInto) => invoke<ImportApplied>("installation_import_apply", { exportId, into }),
  installationImportsOpen: () => invoke<OpenImport[]>("installation_imports_open"),
  installationImportDiscard: (exportId: string) => invoke<void>("installation_import_discard", { exportId }),
  installationImportAbandon: (exportId: string) => invoke<void>("installation_import_abandon", { exportId }),
  /** firmware logs of no installation (full paths), newest first */
  logsUnassigned: () => invoke<string[]>("logs_unassigned"),
  /** the master's new serial number becomes the stored one */
  maintAdoptMasterSerial: (installation: string, serial: string) => invoke<Installation>("maint_adopt_master_serial", { installation, serial }),
  maintAlerts: () => invoke<Alerts>("maint_alerts"),
  /** „Pack X ist abgeklemmt oder repariert“ */
  maintClearPending: (id: number) => invoke<void>("maint_clear_pending", { id }),
  /** „Latenten Marker verwerfen“ (only a marker kept on under an image without 0x64) */
  maintDiscardLatentMarker: (installation: string) => invoke<void>("maint_discard_latent_marker", { installation }),
  /** refused busy while a flash or another operation runs */
  /** `take`: the user said to stop a monitor that holds the port („Monitoring anhalten und Bus prüfen“) */
  /** `take`: the connection generation of the monitor the user said to stop (null: none) */
  maintLive: (installation: string | null, port: string, take: number | null = null) => invoke<LiveStatus>("maint_live", { installation, port, take }),
  /** `port`: the RS485-1/2 endpoint key (`serial:…` / `tcp:…`), like `maintLive`, `firmwareInspect` and `firmwareStart` */
  maintScanPacks: (installation: string | null, port: string) => invoke<PackScan>("maint_scan_packs", { installation, port }),
  maintScanCancel: () => invoke<void>("maint_scan_cancel"),
  maintHalt: (installation: string) => invoke<MasterView>("maint_halt", { installation }),
  /** `expectedSlaves`: the DIP slave count the user confirmed when the halt kept none */
  // dipOff: the C′ release (DIP 5–8 of the master OFF before an image without maintenance functions): it ends at 0 slaves
  maintRelease: (installation: string, expectedSlaves: number | null = null, dipOff = false) => invoke<MasterView>("maint_release", { installation, expectedSlaves, dipOff }),
  /** the DIP slave count kept by the halt for the installation's master (null: none) */
  maintExpectedSlaves: (installation: string) => invoke<number | null>("maint_expected_slaves", { installation }),
  /** before flashing an image with the patch functions: the target's Group0 from a fresh read on the pack bus (null:
   *  not readable now) */
  firmwareGroup0: (port: string, address: number) => invoke<number | null>("firmware_group0", { port, address }),
  /** The post-flash check's read of one pack on a quiet RS485-1/2 bus, compared with the state its flash started from */
  firmwareRecheck: (installation: string, port: string, address: number, attempt: number | null) => invoke<Recheck>("firmware_recheck", { installation, port, address, attempt }),
  /** the end of the post-flash check: the states pinned for its port go */
  firmwarePostEnd: (installation: string, port: string) => invoke<void>("firmware_post_end", { installation, port }),
  onFirmwareProgress: (f: (p: FirmwareProgress) => void) => listen<FirmwareProgress>("firmware-progress", (e) => f(e.payload)),
  onFirmwareDone: (f: (d: FirmwareDone) => void) => listen<FirmwareDone>("firmware-done", (e) => f(e.payload)),
  /** The window was not closed because a flash is running. */
  onFirmwareBusy: (f: () => void) => listen("firmware-busy", () => f()),
  revealFirmwareLogs: (path: string | null) => invoke<void>("reveal_firmware_logs", { path }),
  /** frame capture: one at a time for the whole app; starting again continues it, a full one stays stopped until cleared */
  captureStart: () => invoke<CaptureStatus>("capture_start"),
  captureStop: () => invoke<CaptureStatus>("capture_stop"),
  captureClear: () => invoke<CaptureStatus>("capture_clear"),
  captureStatus: () => invoke<CaptureStatus>("capture_status"),
  linkTiming: () => invoke<LinkTiming | null>("link_timing"),
  linkState: () => invoke<LinkState | null>("link_state"),
  /** writes the capture as text to a .txt path from the save dialog; returns the number of entries */
  captureExport: (path: string, lang: string) => invoke<number>("capture_export", { path, lang }),
  /** the wording of the notifications in the UI's language (`notifyTexts` in notifications.ts) */
  notifyTexts: (texts: Record<string, unknown>) => invoke<void>("notify_texts", { texts }),
  notifyTest: (installation: string | null) => invoke<void>("notify_test", { installation }),
  notifyStatus: () => invoke<NotifyStatus>("notify_status"),
  /** the bus rule every request passes (`wiring.rs`): where the inverter polls, and whether the user paused it */
  setWiring: (installation: string | null, inverter: string | null, paused: boolean) => invoke<void>("set_wiring", { installation, inverter, paused }),
};

export const api = inTauri ? tauriApi : demoApi();
export const isDemo = !inTauri;

/** Preview only: ?balance=<pack> shows cells 3 and 7 of that pack as balancing. */
const balanceDemo = typeof location === "undefined" ? null : new URLSearchParams(location.search).get("balance");

const idleCapture: CaptureStatus = { running: false, entries: 0, bytes: 0, timeouts: 0, span_ms: 0, full: null };

/** Browser preview without Tauri: replays a recorded capture of a 12-pack system. */
function demoApi(): typeof tauriApi {
  const packL = new Set<(u: PackUpdate) => void>();
  const sysL = new Set<(u: SystemUpdate) => void>();
  const histL = new Set<(p: { address: number; n: number }) => void>();
  let demoCancel = false;
  let timer: number | undefined;
  const load = () => import("./demo/capture.json").then((m) => m.default as unknown as {
    scan: { address: number; device: DeviceInfo }[];
    packs: { address: number; telemetry: Telemetry; status: Status }[];
    system: SystemValues;
  });
  // the capture's pack, or the copy pack control changed
  const demoControl = new Map<number, PackLive>();
  const demoPack = async (address: number): Promise<PackLive | undefined> => {
    if (demoControl.has(address)) return demoControl.get(address);
    const p = (await load()).packs.find((x) => x.address === address);
    return p && { telemetry: p.telemetry, status: p.status };
  };
  const sub = <T,>(set: Set<(u: T) => void>, f: (u: T) => void) => { set.add(f); return Promise.resolve(() => { set.delete(f); }); };
  return {
    listPorts: async () => ["/dev/cu.usbserial-demo"],
    connect: async () => { setSource("bus"); return { linked: false, answered: 0, gen: 0, profile: DEMO_PROFILE, source: "bus" as const }; },
    connectMqtt: async () => { throw new Error("not in the preview"); },
    firmwareProfile: async () => DEMO_PROFILE,
    firmwareProfileCheck: async () => DEMO_PROFILE,
    patchProofConfirm: async () => { throw new Error("desktop app only"); },
    patchProofRevoke: async () => { throw new Error("desktop app only"); },
    hardStops: async () => [],
    packImageFlags: async () => null,
    packDiagnosis: async () => ({ params: ["valid", "valid"], params_compare: "same", soc: ["valid", "valid"], soc_compare: "same", lock: [false, false], cache: 6 }) as MemoryDiagnosis,
    packCalibration: async () => { throw new Error("demo"); },
    packSocStore: async () => { throw new Error("demo"); },
    cclStepRead: async () => { throw new Error("demo"); },
    cclStepWrite: async () => { throw new Error("demo"); },
    socSnapshotRead: async (address: number, detail: boolean) => demoFd.snapshot(address, detail),
    fullDetectRead: async (address: number) => demoFd.read(address),
    fullDetectWrite: async (_installation: string | null, address: number, setting: FdSetting) => demoFd.write(address, setting),
    packProbe: async () => { throw new Error("desktop app only"); },
    packProbes: async () => [],
    accessView: async () => ({ gen: 0, channel: null, decisions: [] }),
    onPackProbe: async () => () => {},
    onHardStop: async () => () => {},
    probeOtherBus: async () => ({ answered: null, noise: false, intra: false, pack_at_9600: false }),
    connectCancel: async () => {},
    disconnect: async () => { clearInterval(timer); setProfile(null); setSource(null); },
    onFirmwareProfile: async () => () => {},
    scan: async (addresses?: number[]) => (await load()).scan.filter((s) => !addresses || addresses.includes(s.address))
      .map((s) => [s.address, demoProtocol.has(s.address) ? { ...s.device, can_protocol: demoProtocol.get(s.address)! } : s.device] as [number, DeviceInfo]),
    systemOnce: async () => { const c = await load(); sysL.forEach((f) => f({ values: c.system, error: null })); },
    startPolling: async (addresses, intervalMs) => {
      const c = await load();
      const tick = () => {
        sysL.forEach((f) => f({ values: c.system, error: null }));
        for (const p of c.packs.filter((p) => addresses.includes(p.address)))
          packL.forEach((f) => f({ address: p.address, telemetry: p.telemetry, error: null,
            status: String(p.address) === balanceDemo ? { ...p.status, balancing: 0b1000100 } : p.status }));
      };
      clearInterval(timer); tick(); timer = window.setInterval(tick, intervalMs);
    },
    setPollPairs: async () => {},
    loadMqttSettings: async () => null,
    saveMqttSettings: async () => {},
    stopPolling: async () => { clearInterval(timer); },
    // preview: synthetic serial numbers, one pack still with the factory placeholder
    serialNumbers: async (address) => {
      if (!(await load()).scan.some((s) => s.address === address)) throw new Error("timeout");
      const n = String(address + 1).padStart(4, "0");
      // a serial written in this session stays until the page reloads
      const written = demoSerial.get(address);
      return {
        battery: written?.battery ?? (address === 2 ? { kind: "placeholder", value: "EMU110110S-XXXX-20000101-00000" } : { kind: "set", value: `DEMO-BAT-${n}`, truncated: false }),
        bms: written?.bms ?? { kind: "set", value: `SEPLOS-0000000${n}`, truncated: false },
        board: null,
      };
    },
    onPack: (f) => sub(packL, f),
    onSystem: (f) => sub(sysL, f),
    onFeed: async () => () => {},
    onAnswer: async () => () => {},
    onLinkLost: async () => () => {},
    onMonitorStopped: async () => () => {},
    onBankUnconfirmed: async () => () => {},
    bankConfirm: async (_installation, addresses) => addresses,
    bankReadsDone: async () => {},
    onBankLinked: async () => () => {},
    // preview: keep own cells in browser storage
    // errors are passed on, so the cell store can refuse to report success or overwrite unreadable data
    loadUserCells: async () => JSON.parse(localStorage.getItem("cells.user") ?? "[]"),
    saveUserCells: async (cells) => { localStorage.setItem("cells.user", JSON.stringify(cells)); },
    // preview: settings in memory, a synthetic day of history for the packs of the capture
    historyStatus: async () => ({ ...demoHistory, active: demoHistory.settings.enabled }),
    setHistorySettings: async (settings) => { demoHistory = { ...demoHistory, settings }; return { ...demoHistory, active: settings.enabled }; },
    historySites: async () => {
      const c = await load();
      const now = Date.now();
      return [{ site: "demo:4196", from: now - 86_400_000, to: now, packs: c.packs.map((p) => p.address), has_system: true }];
    },
    historySeries: async (_site, from, to, packs, cellsPack, maxPoints) => demoSeries(from, to, packs, cellsPack, maxPoints),
    healthReport: async (_site, from, to, pairs) => demoReport(from, to, (await load()).packs.map((p) => p.address), pairs),
    balancerTimeline: async (_site, _pack, from, to, _devices, slices) => demoBalancer(from, to, slices),
    cellAnalysis: async (_site, pack, from, to, _devices, slices) => demoCells(pack, from, to, slices),
    historyExport: async () => { throw new Error("preview"); },
    historyImport: async () => { throw new Error("preview"); },
    historyDirs: async () => ["", ""],
    revealHistory: async () => {},
    appInfo: async () => ({ version: pkg.version, data_dir: "" }),
    // the preview shares nothing (the section is hidden there)
    aiAccess: async () => ({ policy: { version: 1, enabled: false, scope: "all", full_serials: false, sql: false }, labels: [], executable: null, executable_refused: null }),
    setAiAccess: async () => { throw new Error("preview"); },
    aiAccessCheck: async () => { throw new Error("preview"); },
    storageOverview: async () => ({
      dir: "", total: 92_400_000, free: 180_000_000_000,
      categories: [
        { key: "recording", bytes: 89_900_000, files: 3 }, { key: "installations", bytes: 330_000, files: 1 },
        { key: "firmware_logs", bytes: 2_500_000, files: 14 }, { key: "parameters", bytes: 60_000, files: 9 },
        { key: "exports", bytes: 8_000, files: 1 }, { key: "backups", bytes: 1_100_000, files: 4 },
        { key: "imports", bytes: 0, files: 0 }, { key: "other", bytes: 0, files: 0 },
      ],
      recording_rows: 1_480_000, recording_span: [Date.now() - 24 * 86_400_000, Date.now()],
      reclaimable: 0, bms_records: 1_820, open_imports: 0,
      installations: [{ id: "demo", name: "Demo", has_data: true, recording_rows: 1_480_000, recording_events: 120 }],
      job: null,
    }),
    storageClear: async () => { throw new Error("preview"); },
    storageDeleteBackups: async () => { throw new Error("preview"); },
    storageEmpty: async () => { throw new Error("preview"); },
    storageEmptyRetry: async () => { throw new Error("preview"); },
    storageEmptyDrop: async () => {},
    openLink: async () => {},
    updateCheck: async () => null,
    updateInstall: async () => { throw new Error("preview"); },
    onUpdateProgress: async () => () => {},
    parameters: async (address) => {
      await new Promise((r) => setTimeout(r, 250));
      if (address === 0) throw new Error("timeout after 1000 ms");
      return demoParams(address);
    },
    // preview: blocks that break the firmware's rules are refused like RTN 06; nothing is kept beyond the session
    writeParameters: async (address, _base, edited) => {
      await new Promise((r) => setTimeout(r, 400));
      const stored = demoParams(address);
      const signed = edited.raws.map((r, i) => (isSigned(i) && r >= 0x8000 ? r - 0x10000 : r));
      if (violations(signed).length) return { kind: "refused", refusal: "refused", stored };
      demoWritten.set(address, { raws: signed, switches: edited.switches, at: Date.now(), previous: stored });
      return { kind: "written", read_back: demoParams(address), read_error: null };
    },
    bankMarkGone: async () => true,
    paramHistory: async (address) => {
      const w = demoWritten.get(address);
      return { last_written: w?.at ?? null, previous: w?.previous ?? null };
    },
    writeName: async (address, expected, name) => {
      await new Promise((r) => setTimeout(r, 300));
      const fresh = demoParams(address);
      if (fresh.device_name !== expected) return { kind: "stale", fresh };
      if (expected === name) return { kind: "unchanged", fresh };
      demoName.set(address, name);
      return { kind: "written", read_back: demoParams(address), read_error: null };
    },
    setSerial: async (address, which, text) => {
      const value = { kind: "set" as const, value: text.trim(), truncated: false };
      demoSerial.set(address, { ...demoSerial.get(address), [which]: value });
      return { value, read_error: null, master_updated: [], master_unchecked: false, board_unchecked: false };
    },
    saveParameters: async (name, content) => {
      const a = document.createElement("a");
      a.href = URL.createObjectURL(new Blob([content], { type: "application/toml" }));
      a.download = name; a.click(); URL.revokeObjectURL(a.href);
      return name;
    },
    revealParameters: async () => {},
    // preview: a clock 3 min 12 s behind until it is set (kept for the session), and a synthetic history of a few days
    bmsClock: async (address) => {
      await new Promise((r) => setTimeout(r, 150));
      if (address === 0) throw new Error("timeout after 1500 ms");
      const d = new Date(Date.now() + (demoClock.get(address) ?? -192_000));
      return { year: d.getFullYear(), month: d.getMonth() + 1, day: d.getDate(), hour: d.getHours(), minute: d.getMinutes(), second: d.getSeconds() };
    },
    setBmsClock: async (address, time) => {
      if (address === 0) throw new Error("timeout after 1500 ms");
      demoClock.set(address, new Date(time.year, time.month - 1, time.day, time.hour, time.minute, time.second).getTime() - Date.now());
      return time;
    },
    // preview: live values from the capture; calibrations are taken unless the current is off by 3 A or more
    packLive: async (address) => {
      await new Promise((r) => setTimeout(r, 120));
      const p = await demoPack(address);
      if (!p) throw new Error("timeout after 1500 ms");
      return p;
    },
    packFullCapacity: async (address) => {
      await new Promise((r) => setTimeout(r, 120));
      const p = await demoPack(address);
      if (!p) throw new Error("timeout after 1500 ms");
      return p.telemetry.full_capacity_ah;
    },
    bmsCalibrate: async (address, calibration) => {
      await new Promise((r) => setTimeout(r, 300));
      const p = (await load()).packs.find((x) => x.address === address);
      if (calibration.kind === "current" && p && Math.abs(calibration.centi_amps / 100 - p.telemetry.current) >= 3.01) throw JSON.stringify({ kind: "refused" });
    },
    setCanProtocol: async (address, protocol) => {
      await new Promise((r) => setTimeout(r, 200));
      demoProtocol.set(address, CAN_PROTOCOLS.find((x) => x.n === protocol)?.text ?? "");
      const d = (await load()).scan.find((s) => s.address === address)?.device;
      if (!d) throw new Error("timeout after 1500 ms");
      return { device: { ...d, can_protocol: demoProtocol.get(address)! }, read_error: null };
    },
    // preview: control acts on a copy of the capture's status and telemetry, kept for the session
    packRestart: async (address) => {
      await new Promise((r) => setTimeout(r, 1500));
      const p = await demoPack(address);
      if (!p) return { kind: "not_reachable" };
      demoControl.set(address, { ...p, status: { ...p.status, system_status: p.status.system_status & ~0x20, switch_state: p.status.switch_state & ~0x08 } });
      return { kind: "back", after_ms: 3200 };
    },
    packOnOff: async (address, on) => {
      await new Promise((r) => setTimeout(r, 200));
      const p = await demoPack(address);
      if (!p) throw new Error("timeout after 1500 ms");
      const s = p.status;
      demoControl.set(address, { ...p, status: { ...s, system_status: on ? s.system_status & ~0x20 : s.system_status | 0x20, switch_state: on ? s.switch_state | 0x01 : s.switch_state & ~0x01 } });
    },
    packHeater: async (address, on) => {
      await new Promise((r) => setTimeout(r, 200));
      const p = await demoPack(address);
      if (!p) throw new Error("timeout after 1500 ms");
      demoControl.set(address, { ...p, status: { ...p.status, switch_state: on ? p.status.switch_state | 0x08 : p.status.switch_state & ~0x08 } });
    },
    packClearHistory: async (address) => {
      await new Promise((r) => setTimeout(r, 300));
      const p = await demoPack(address);
      if (!p) throw new Error("timeout after 1500 ms");
      demoControl.set(address, { ...p, telemetry: { ...p.telemetry, cycles: 0, energy_charged_kwh: 0, energy_discharged_kwh: 0 } });
    },
    packSetRemaining: async (address, raw) => {
      await new Promise((r) => setTimeout(r, 200));
      const p = await demoPack(address);
      if (!p) throw new Error("timeout after 1500 ms");
      if (raw > Math.round(p.telemetry.full_capacity_ah * 100)) throw JSON.stringify({ kind: "refused" });
      const ah = raw / 100;
      demoControl.set(address, { ...p, telemetry: { ...p.telemetry, remaining_capacity_ah: ah, soc: Math.round((ah / p.telemetry.full_capacity_ah) * 1000) / 10 } });
    },
    packSetLearnedFull: async (address, raw) => {
      await new Promise((r) => setTimeout(r, 200));
      const p = await demoPack(address);
      if (!p) throw new Error("timeout after 1500 ms");
      if (raw < Math.round(p.telemetry.remaining_capacity_ah * 100)) throw JSON.stringify({ kind: "refused" });
      const full = raw / 100;
      demoControl.set(address, { ...p, telemetry: { ...p.telemetry, full_capacity_ah: full, soc: full > 0 ? Math.round((p.telemetry.remaining_capacity_ah / full) * 1000) / 10 : 0 } });
    },
    bmsArchivePacks: async () => [],
    bmsArchive: async () => ({ records: [], skipped: 0 }),
    bmsHistory: async (address) => {
      demoCancel = false;
      const records: BmsHistoryRecord[] = [];
      const n = 48;
      for (let i = 0; i < n; i++) {
        if (demoCancel) return { address, records, end: "cancelled", error: null };
        await new Promise((r) => setTimeout(r, 40));
        records.push(demoRecord(Date.now() - 192_000 - (n - 1 - i) * 2 * HOUR_MS, i));
        histL.forEach((f) => f({ address, n: records.length }));
      }
      return { address, records, end: "last", error: null };
    },
    bmsHistoryCancel: async () => { demoCancel = true; },
    onBmsHistoryProgress: (f) => sub(histL, f),
    saveBmsHistory: async () => {},
    captureStart: async () => { throw new Error("desktop app only"); },
    captureStop: async () => idleCapture,
    captureClear: async () => idleCapture,
    captureStatus: async () => idleCapture,
    linkTiming: async () => null,
    linkState: async () => null,
    captureExport: async () => { throw new Error("desktop app only"); },
    notifyTexts: async () => {},
    notifyTest: async () => { throw new Error("desktop app only"); },
    notifyStatus: async () => ({ installation: null, can_unchecked: false, can_no_serial: false, none_confirmed: false }),
    setWiring: async () => {},
    firmwareCheckImage: async () => { throw new Error("desktop app only"); },
    benchScan: async () => { throw new Error("desktop app only"); },
    markerRead: async () => { throw new Error("desktop app only"); },
    markerSet: async () => { throw new Error("desktop app only"); },
    firmwareStart: async () => { throw new Error("desktop app only"); },
    firmwareSeriesBegin: async () => { throw new Error("desktop app only"); },
    firmwareSeriesEnd: async () => {},
    firmwareSeriesEndIdle: async () => {},
    firmwareRecoveryProbe: async () => { throw new Error("desktop app only"); },
    firmwareRecoveryStart: async () => { throw new Error("desktop app only"); },
    maintInstallations: async () => [],
    maintInstallationsOf: async () => [],
    maintSaveInstallation: async () => { throw new Error("desktop app only"); },
    maintCreateInstallation: async () => { throw new Error("desktop app only"); },
    // preview: no installations, nothing stored
    installationsMigrate: async () => [],
    installationSettings: async () => ({ cell_types: {}, groups: null, pairs: null, diagnosis: null, notifications: null, devices: null, wiring: null }),
    setInstallationSetting: async () => {},
    installationPacksInit: async (_i: string, value: unknown) => value,
    setInstallationCellTypes: async () => {},
    installationOverview: async () => { throw new Error("desktop app only"); },
    installationMerge: async () => { throw new Error("desktop app only"); },
    installationArchive: async () => { throw new Error("desktop app only"); },
    installationRename: async () => { throw new Error("desktop app only"); },
    installationDelete: async () => { throw new Error("desktop app only"); },
    installationSnapshots: async () => [],
    installationExport: async () => { throw new Error("desktop app only"); },
    installationImportInspect: async () => { throw new Error("desktop app only"); },
    installationImportApply: async () => { throw new Error("desktop app only"); },
    installationImportsOpen: async () => [],
    installationImportDiscard: async () => {},
    installationImportAbandon: async () => {},
    logsUnassigned: async () => [],
    maintAdoptMasterSerial: async () => { throw new Error("desktop app only"); },
    maintAlerts: async () => ({ markers: [], pending: [] }),
    maintClearPending: async () => { throw new Error("desktop app only"); },
    maintDiscardLatentMarker: async () => { throw new Error("desktop app only"); },
    maintLive: async () => { throw new Error("desktop app only"); },
    maintScanPacks: async () => { throw new Error("desktop app only"); },
    maintScanCancel: async () => {},
    maintHalt: async () => { throw new Error("desktop app only"); },
    maintRelease: async () => { throw new Error("desktop app only"); },
    maintExpectedSlaves: async () => null,
    firmwareGroup0: async () => null,
    firmwareRecheck: async () => { throw new Error("desktop app only"); },
    firmwarePostEnd: async () => {},
    firmwareSocStore: async () => null,
    onFirmwareProgress: async () => () => {},
    onFirmwareDone: async () => () => {},
    onFirmwareBusy: async () => () => {},
    revealFirmwareLogs: async () => {},
  };
}
/** Preview: parameter blocks written in this session. */
/** Preview: device names written in this session. */
const demoName = new Map<number, string>();
/** Preview: serial numbers written and clock offsets (ms) set in this session. */
const demoSerial = new Map<number, Partial<SerialNumbers>>();
const demoClock = new Map<number, number>();
const demoWritten = new Map<number, { raws: number[]; switches: number[]; at: number; previous: Parameters }>();
/** Preview: the same configuration in every pack, pack 05 with a different balancing start and switch byte. */
function demoParams(address: number): Parameters {
  const w = demoWritten.get(address);
  const raws = w?.raws ?? DEMO_PARAMS.map((v, i) => toRaw(i, address === 5 && i === 8 ? 3.45 : v));
  return {
    address, device_name: demoName.get(address) ?? "1101-SP75",
    function_switches: w?.switches ?? (address === 5 ? [0xff, 0xff, 0xff, 0x3f, 0xbf, 0x9f, 0xbf, 0x1f] : [0xff, 0xdf, 0xff, 0x3f, 0xbf, 0x9f, 0xbf, 0x1f]),
    parameters: raws.map((r, index) => ({ index, key: KEYS[index], raw: r < 0 ? r + 0x10000 : r, value: fromRaw(index, r), unit: UNITS[index] })),
  };
}
/** Preview: CAN protocols set in this session. */
const demoProtocol = new Map<number, string>();
const HOUR_MS = 3_600_000;
/** Preview: one synthetic history record; charging by day, discharging at night, one warning in the evening. */
function demoRecord(ms: number, i: number): BmsHistoryRecord {
  const d = new Date(ms), h = d.getHours();
  const current = h > 9 && h < 16 ? 40 : h > 18 || h < 6 ? -15 : 0;
  const soc = Math.max(10, Math.min(98, 50 + (h - 12) * 4));
  const cell = (c: number) => Math.round((3.28 + soc / 2000 + Math.sin(c * 1.7 + i) * 0.004) * 1000) / 1000;
  const warn = h === 20 && i % 2 === 0;
  return {
    time: { year: d.getFullYear(), month: d.getMonth() + 1, day: d.getDate(), hour: h, minute: d.getMinutes(), second: d.getSeconds() },
    system_status: current > 0 ? 0x02 : current < 0 ? 0x01 : 0x10, events: [0, warn ? 0x04 : 0, 0, 0, 0, 0, 0, 0],
    alarms: warn ? [{ id: "alarm.ev2.b2", key: "cell_low_voltage_warning", severity: "warning" }] : [],
    cell_voltages: Array.from({ length: 16 }, (_, c) => cell(c)), cell_temperatures: [21.5, 22.1, 21.8, 22.4],
    ambient_temperature: 20.3, power_temperature: 23.9, current, pack_voltage: 52.8 + soc / 50,
    remaining_capacity_ah: (280 * soc) / 100, full_capacity_ah: 280, soc, rated_capacity_ah: 280, cycles: 120, soh: 100, port_voltage: 52.9 + soc / 50,
  };
}
const DEMO_PARAMS = [3.45, 3.35, 2.9, 3.1, 3.65, 3.45, 2.7, 3.1, 3.4, 1.5, 55.2, 53.6, 46.4, 48, 56, 53.6, 43.2, 48, 63, 61,
  50, 47, 2, 5, 55, 50, -10, 0, 52, 47, -10, 3, 55, 50, -15, 0, 0, 10, 50, 47, 0, 3, 60, 55, -10, 0, 90, 85, 100, 85,
  150, 145, -155, -153, 160, -160, -300, 2000, 280, 75, 0.5, 0.3, 0.03, 0.02, 10, 16, 10, 10, 30, 60, 5, 5, 1, 10, 10,
  30, 240, 48, 15, 5, 96, 80, 10, 9, 0, 13, 0];
let demoHistory: HistoryStatus = {
  settings: { enabled: false, targets: {}, system: true, interval_s: 0, keep_full_days: 30, keep_minutes_days: 0 },
  active: false, path: "~/Library/Application Support/io.github.privatecoder.openbms-monitor/history.sqlite", bytes: 48_300_000, rows: 0, error: null,
};

/** Preview: a synthetic health report; pack 05's rest spread rises, pack 08 counts cycles faster, pair 00/01 is uneven. */
function demoReport(from: number, to: number, packs: number[], pairs: { plus: number; minus: number }[]): HealthReport {
  const start = new Date(Math.max(from, to - 90 * 86_400_000)); start.setHours(0, 0, 0, 0);
  const days: number[] = [];
  for (const d = new Date(start); d.getTime() < to; d.setDate(d.getDate() + 1)) days.push(d.getTime());
  const wobble = (a: number, i: number) => Math.round(Math.sin(a * 1.7 + i * 0.9) * 2);
  return {
    from: days[0] ?? from, to, spread_from: days[0] ?? null, raw_from: days[Math.max(0, days.length - 30)] ?? null,
    packs: packs.map((a) => ({
      pack: a, cycle_resets: 0, cycles_per_30d: a === 8 ? 16.8 : 12 + (a % 3) * 0.4,
      cycles_gained: Math.round((a === 8 ? 16.8 : 12 + (a % 3) * 0.4) * (days.length - 1) / 30), cycles_span_ms: Math.max(0, days.length - 1) * 86_400_000,
      days: days.map((day, i) => {
        const rest = 7 + (a % 3) + wobble(a, i) + (a === 5 ? Math.round(i * 0.35) : 0);
        return { day, rows: 17_000, rest_minutes: 900, spread_p50: rest + 6, spread_p95: rest + 22, spread_raw: i >= days.length - 30, rest_rows: 6_000, rest_p50: rest, rest_p95: rest + 3,
          cycles: Math.round(140 + i * (a === 8 ? 0.56 : 0.4)), temp_max: 24 + (a % 4) + wobble(a, i) / 2,
          temp_slots: Array.from({ length: 96 }, (_, s) => 22 + (a % 4) + wobble(a, i) / 2 + (s >= 40 && s < 72 ? 2 : 0)) };
      }),
    })),
    pairs: pairs.map(({ plus, minus }) => ({
      plus, minus,
      days: days.slice(-30).map((day, i) => {
        const share = plus === 0 ? 57 + wobble(plus, i) / 2 : 50 + wobble(plus, i) / 2;
        return { day, samples: 900, minutes: 140, share, equalizing: 60, marked: Math.abs(share - 50) > 5 };
      }),
    })),
  };
}

/** Preview: an external balancer that works in the afternoon (top of charge), the BMS balancing three cells near full. */
function demoBalancer(from: number, to: number, slices: number): BalancerTimeline {
  const width = (to - from) / Math.max(1, slices);
  const hour = (t: number) => ((t / 3_600_000) % 24 + 24) % 24;
  const list: BalancerSlice[] = Array.from({ length: slices }, (_, i) => {
    const a = Math.round(from + i * width), b = Math.round(from + (i + 1) * width), ms = b - a, h = hour((a + b) / 2);
    const on = h > 13 && h < 17, bms = h > 15 && h < 16.5;
    return { from: a, to: b, active: on ? ms : 0, inactive: on ? 0 : ms, unknown: 0, unassigned: 0, bal: bms ? ms : 0, idle: bms ? 0 : ms, no_status: 0, cells: bms ? 3 : 0, minutes: false };
  });
  const total = list.reduce((s, x) => ({ ...s, active: s.active + x.active, inactive: s.inactive + x.inactive, bal: s.bal + x.bal, idle: s.idle + x.idle, cells: Math.max(s.cells, x.cells) }),
    { from, to, active: 0, inactive: 0, unknown: 0, unassigned: 0, bal: 0, idle: 0, no_status: 0, cells: 0, minutes: false });
  return { from, to, slices: list, total, devices: ["Demo 4 A"], first_assigned: from - 86_400_000, measured: false };
}

/** Preview: a 16-cell pack; in pack 03 cell 5 has less capacity, cell 9 more resistance, cell 12 reads 40 mV high;
 *  elsewhere cell 2 has an SOC offset. */
function demoCells(pack: number, from: number, to: number, slices: number): CellAnalysis {
  const n = 16, hour = (t: number) => ((t / 3_600_000) % 24 + 24) % 24;
  const base = (k: number): Omit<CellResult, "cell"> => ({ rest: (k % 3) - 1, rest_rows: 4_000, load: (k % 3) - 1, top: 2 - (k % 4), bottom: (k % 4) - 2,
    top_corr: 2 - (k % 4), bottom_corr: (k % 4) - 2, r_mohm: 0.42 + (k % 3) * 0.01, r_pct: 100 + ((k % 3) - 1) * 2, steps: 212, order: 4 + (k % 9), jumps: 0, class: "ok", reason: { key: "within" } });
  const odd: Record<number, Partial<CellResult>> = pack === 3 ? {
    5: { top: 38, bottom: -27, top_corr: 36, bottom_corr: -26, order: 1.2, class: "capacity", reason: { key: "capacity", top: 36, bottom: -26 } },
    9: { r_mohm: 0.71, r_pct: 168, top: 21, bottom: -18, top_corr: 1, bottom_corr: -2, class: "resistance", reason: { key: "resistance", pct: 168, steps: 212 } },
    12: { rest: 40, load: 41, top: 39, bottom: 40, top_corr: 39, bottom_corr: 40, class: "measurement", reason: { key: "offset", rest: 40, load: 41 } },
  } : { 2: { rest: 7, top: 31, bottom: 19, top_corr: 30, bottom_corr: 19, class: "soc_offset", reason: { key: "same_sign", top: 30, bottom: 19 } } };
  const cells = Array.from({ length: n }, (_, i) => ({ cell: i + 1, ...base(i + 1), ...odd[i + 1] }));
  const width = (to - from) / Math.max(1, slices);
  const heat = cells.map((c) => Array.from({ length: slices }, (_, j) => {
    const h = hour(from + (j + 0.5) * width), top = h > 13 && h < 16, bottom = h > 4 && h < 6;
    return top ? (c.top ?? 0) : bottom ? (c.bottom ?? 0) : (c.rest ?? 0);
  }));
  return { from, to, cell_count: n, rows: 240_000, incomplete: 12, minute_rows: 0, balancer_active: 9_000, balancer_unknown: 0, balancer: true,
    rest_rows: 64_000, top_rows: 6_100, bottom_rows: 2_300, load_rows: 90_000, bms_left_out: 1_400, rest_no_status: 0, steps: 212, r_median: 0.42, charges: 6, cells, heat };
}

/** Preview: a day of a 12-pack bank (charging by day, discharging at night), pack 01 with a weak share. */
function demoSeries(from: number, to: number, packs: number[], cellsPack: number | null, maxPoints: number): Series {
  const step = Math.max((to - from) / maxPoints, 15_000), n = Math.max(1, Math.ceil((to - from) / step));
  const x = Array.from({ length: n }, (_, i) => from + i * step);
  const hour = (t: number) => ((t / 3_600_000) % 24 + 24) % 24;
  const total = (t: number) => { const h = hour(t); return h > 9 && h < 16 ? 160 * Math.sin(((h - 9) / 7) * Math.PI) : h > 18 || h < 6 ? -45 : 5; };
  const soc = (t: number) => { const h = hour(t); return h > 9 && h < 16 ? 30 + ((h - 9) / 7) * 65 : h >= 16 && h <= 18 ? 95 : 95 - (((h - 18 + 24) % 24) / 12) * 60; };
  const r = (a: number, i: number) => Math.sin(a * 12.9898 + i * 78.233) * 0.5;
  const out: Series["packs"] = {};
  for (const a of packs) {
    const share = a === 1 ? 0.55 : 1 + r(a, 0) * 0.08;
    const cur = x.map((t) => (total(t) / packs.length) * share);
    const cmax = x.map((t, i) => 3.3 + soc(t) / 1000 + (soc(t) > 90 ? (soc(t) - 90) / 40 : 0) + r(a, i) * 0.004);
    out[a] = {
      current: cur, soc: x.map((t) => soc(t) + r(a, 1) * 4), voltage: cmax.map((v) => v * 16 - 0.05),
      cell_max: cmax, cell_min: cmax.map((v, i) => v - 0.006 - Math.abs(r(a, i)) * 0.006), delta: cmax.map((_, i) => 6 + Math.abs(r(a, i)) * 6),
      temp_max: x.map((t) => 22 + Math.abs(total(t)) / 40 + r(a, 2)), temp_min: x.map((t) => 20 + Math.abs(total(t)) / 60 + r(a, 3)),
    };
  }
  const sys = { current: x.map(total), soc: x.map(soc), voltage: x.map((t) => 52.8 + soc(t) / 50), ccl: x.map((t) => (soc(t) > 95 ? 60 : 300)),
    dcl: x.map(() => 300), cvl: x.map(() => 56.8), cell_max: x.map((t) => 3.31 + soc(t) / 1000), cell_min: x.map((t) => 3.29 + soc(t) / 1000) };
  const cells = cellsPack === null ? [] : Array.from({ length: 16 }, (_, c) => x.map((t) => 3.3 + soc(t) / 1000 + r(c, 4) * 0.01));
  return { from, to, step, x, packs: out, system: sys, cells, events: [{ pack: 1, key: "alarm.ev3.b1", severity: "warning", start: from + (to - from) * 0.6, end: from + (to - from) * 0.63 }] };
}

/** Best available current: regular value, or the 1 mA resolution idle current while idle. */
export const effectiveCurrent = (t: Telemetry) => (t.current !== 0 ? t.current : (t.idle_current_ma ?? 0) / 1000);

export type PackState = "charging" | "discharging" | "standby" | "off" | "unknown";
export const packState = (systemStatus: number | undefined): PackState => {
  if (systemStatus === undefined) return "unknown";
  if (systemStatus & 0x20) return "off";
  if (systemStatus & 0x02) return "charging";
  if (systemStatus & 0x01) return "discharging";
  if (systemStatus & 0x10) return "standby";
  return "unknown";
};
