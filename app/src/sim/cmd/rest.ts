/** Everything the walkthroughs do not exercise: the recording, history, health, cell analysis (the preview's synthetic
 *  generators, `demo/synthetic.ts`), the app info and updates. What is not simulated is listed in `NOT_SIMULATED` and
 *  refused with that reason. */
import pkg from "../../../package.json";
import type { HistorySettings, HistoryStatus } from "../../api";
import { demoBalancer, demoCells, demoReport, demoSeries } from "../../demo/synthetic";
import type { World } from "../world";
import { type Handlers } from "./types";

const settings: HistorySettings = { enabled: false, targets: {}, system: true, interval_s: 0, keep_full_days: 30, keep_minutes_days: 0 };

function status(w: World): HistoryStatus {
  const r = w.recording;
  const reason = r.enabled ? w.recordHeld() : null;
  return { settings: { ...settings, enabled: r.enabled }, active: r.enabled && !!w.link, path: "/sim/history.sqlite", bytes: r.rows * 120, rows: r.rows,
    last_row: r.last, first_row: r.first, recorder_gen: w.link ? r.gen : null, last_site: w.link?.installation ?? null, saved_packs: r.saved, saved_system: w.link?.bus === "can" && r.first !== null,
    held: !!reason, held_reason: reason, error: null };
}

export const rest: Handlers = {
  app_info: () => ({ version: pkg.version, data_dir: "/sim/data" }),
  update_check: () => null,
  open_link: () => {},
  load_user_cells: () => [],
  save_user_cells: () => {},
  history_status: (w) => status(w),
  history_settings: (w, a) => { w.recording.enabled = !!a.settings.enabled; Object.assign(settings, a.settings); return status(w); },
  history_sites: (w) => (w.recording.first ? [{ site: w.link?.installation ?? "", from: w.recording.first, to: w.recording.last, packs: w.polled, has_system: w.link?.bus === "can" }] : []),
  history_series: (_w, a) => demoSeries(a.from, a.to, a.packs, a.cellsPack, a.maxPoints),
  health_report: (w, a) => demoReport(a.from, a.to, [...w.bank.keys()], a.pairs),
  balancer_timeline: (_w, a) => demoBalancer(a.from, a.to, a.slices),
  cell_analysis: (_w, a) => demoCells(a.pack, a.from, a.to, a.slices),
  history_dirs: () => ["/sim/old", "/sim/exports"],
  reveal_history: () => {},
  bms_archive_packs: () => [],
  bms_archive: () => ({ records: [], skipped: 0 }),
  bms_history_cancel: () => {},
  save_bms_history: () => {},
  capture_status: () => ({ running: false, entries: 0, bytes: 0, timeouts: 0, span_ms: 0, full: null }),
  capture_stop: () => ({ running: false, entries: 0, bytes: 0, timeouts: 0, span_ms: 0, full: null }),
  capture_clear: () => ({ running: false, entries: 0, bytes: 0, timeouts: 0, span_ms: 0, full: null }),
  installation_imports_open: () => [],
};

/** Commands the simulator refuses, with why (checked by `coverage.test.ts`). */
export const NOT_SIMULATED: Record<string, string> = {
  history_export: "file export: no file system in the browser",
  history_import: "file import: no file system in the browser",
  bms_history: "the pack's internal history: not part of the walkthroughs",
  storage_overview: "storage view: not simulated",
  storage_clear: "storage view: not simulated",
  storage_delete_backups: "storage view: not simulated",
  storage_empty: "storage view: not simulated",
  storage_empty_retry: "storage view: not simulated",
  storage_empty_drop: "storage view: not simulated",
  update_install: "updates: not simulated",
  ai_access: "AI access (MCP): the policy file and the executable are the installed app's",
  set_ai_access: "AI access (MCP): the policy file and the executable are the installed app's",
  ai_access_check: "AI access (MCP): the self-check starts the installed executable",
  capture_start: "frame capture: no frames in the simulator",
  capture_export: "frame capture: no frames in the simulator",
  installation_merge: "installation transfer: not simulated",
  installation_archive: "installation transfer: not simulated",
  installation_rename: "installation transfer: not simulated",
  installation_delete: "installation transfer: not simulated",
  installation_export: "installation transfer: not simulated",
  installation_import_inspect: "installation transfer: not simulated",
  installation_import_apply: "installation transfer: not simulated",
  installation_import_discard: "installation transfer: not simulated",
  installation_import_abandon: "installation transfer: not simulated",
  telemetry: "read by the poll loop (`pack` events)",
};
