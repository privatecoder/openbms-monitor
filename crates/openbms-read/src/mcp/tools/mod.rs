//! The tool table: name, description, input schema, deadline class, whether it is an expert tool, and its function.

pub mod analysis;
pub mod context;
pub mod firmware;
pub mod inst;
pub mod live;
pub mod meta;
pub mod rec;

use crate::error::{Fail, Res};
use crate::mcp::ctx::{opt_str, Ctx};
use serde_json::{json, Value};
use std::time::Duration;

/// A tool's success: the JSON, and the installations it is about (checked against the policy again before publishing).
pub struct Out {
    pub value: Value,
    pub insts: Vec<String>,
    /// a live snapshot: checked against the live visibility rule again before publishing
    pub live: bool,
}

impl Out {
    pub fn new(value: Value) -> Self {
        Out { value, insts: vec![], live: false }
    }
    pub fn of(value: Value, insts: Vec<String>) -> Self {
        Out { value, insts, live: false }
    }
}

pub fn cursor_arg(args: &Value) -> Res<Option<&str>> {
    opt_str(args, "cursor")
}

/// The absolute deadline of a call, from admission.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    Small,
    Scan,
    Heavy,
    Live,
}

impl Class {
    pub fn budget(self) -> Duration {
        Duration::from_secs(match self {
            Class::Small => 3,
            Class::Scan => 10,
            Class::Heavy => 60,
            Class::Live => 2,
        })
    }
}

pub type Run = fn(&Ctx, &Value) -> Res<Out>;

pub struct Tool {
    pub name: &'static str,
    pub description: &'static str,
    pub input: Value,
    pub required: &'static [&'static str],
    pub class: Class,
    pub expert: bool,
    pub run: Run,
}

fn inst() -> Value {
    json!({ "type": "string", "description": "Installation id from list_installations" })
}
fn time(d: &str) -> Value {
    json!({ "type": "string", "description": d })
}
fn packs() -> Value {
    json!({ "type": "array", "items": { "type": "integer", "minimum": 0, "maximum": 15 }, "maxItems": 16, "description": "Pack addresses (default: every recorded pack)" })
}
fn pack() -> Value {
    json!({ "type": "integer", "minimum": 0, "maximum": 15 })
}
fn limit(def: u64, max: u64) -> Value {
    json!({ "type": "integer", "minimum": 1, "maximum": max, "default": def })
}
fn cursor() -> Value {
    json!({ "type": "string", "description": "Continuation from the previous page" })
}
fn lang() -> Value {
    json!({ "type": "string", "enum": ["en", "de"], "default": "en" })
}

pub fn all() -> Vec<Tool> {
    let from = time("Start, RFC 3339");
    let to = time("End, RFC 3339");
    vec![
        Tool { name: "guide", description: "How the data is organised (ownership, packs, raw and minute rows, units, local days, precision) and which tool answers which question. Read first.", input: json!({}), required: &[], class: Class::Small, expert: false, run: meta::guide },
        Tool { name: "list_installations", description: "Installations shared with the AI: id, neutral label, recorded packs and period, cell types, groups and pairs.", input: json!({ "include_archived": { "type": "boolean", "default": false } }), required: &[], class: Class::Small, expert: false, run: inst::list_installations },
        Tool { name: "installation_overview", description: "Places of one installation: boards (masked serials), cell type, the device assigned now, newest parameter snapshot, last firmware log; counts; what the recording does for it (target, retention) and the span it holds per pack and of the master; the notification settings; the pack selection of a direct connection and where the inverter is connected.", input: json!({ "installation": inst() }), required: &["installation"], class: Class::Small, expert: false, run: inst::installation_overview },
        Tool { name: "latest_values", description: "The last recorded row per pack and of the master's system values, with its age.", input: json!({ "installation": inst(), "packs": packs() }), required: &["installation"], class: Class::Small, expert: false, run: rec::latest_values },
        Tool { name: "live_state", description: "What the running app has right now (from its memory; never causes a bus request): per pack values, freshness and alarms, the firmware seen, which diagnostics were read, the hard stop; the master's profile, marker and CCL step; the recorder; open bootloader records, whether notifications can fire, each board's bank verdict, answer times, the Home Assistant feed's health.", input: json!({}), required: &[], class: Class::Live, expert: false, run: live::live_state },
        Tool { name: "pack_diagnostics", description: "One diagnostic of one pack as the user's own last read on this connection gave it (from the app's memory; never causes a bus request): full detection, live SOC snapshot, the master's CCL step, access routes, memory diagnosis, calibration, stored SOC, clock, the feed's parameter block. Status not_read until the user read it in the app.", input: json!({ "pack": pack(), "section": { "type": "string", "enum": crate::diag::Section::names() } }), required: &["pack", "section"], class: Class::Live, expert: false, run: live::pack_diagnostics },
        Tool { name: "history_series", description: "Chart data on a common time grid (bucket reductions, gaps stay null). No events: use the events tool.", input: json!({ "installation": inst(), "from": from, "to": to, "packs": packs(),
            "metrics": { "type": "array", "items": { "type": "string", "enum": rec::METRICS } },
            "system": { "type": "boolean", "default": false, "description": "The master's current, SOC, voltage, CCL, DCL and CVL" },
            "system_metrics": { "type": "array", "items": { "type": "string", "enum": rec::SYSTEM_METRICS }, "description": "More master series besides the six of system (implies system)" }, "cells_pack": pack(), "max_points": limit(120, 2000) }), required: &["installation", "from", "to"], class: Class::Scan, expert: false, run: rec::history_series },
        Tool { name: "daily_summary", description: "Per pack and local day: Ah charged and discharged (raw rows), net estimate from minute rows, coverage, SOC and remaining capacity extremes, cycle count.", input: json!({ "installation": inst(), "from": from, "to": to, "packs": packs(), "cursor": cursor() }), required: &["installation", "from", "to"], class: Class::Scan, expert: false, run: rec::daily_summary },
        Tool { name: "history_rows", description: "Stored rows of one pack (raw or minute, with cells and temperatures); at most 2 days per call.", input: json!({ "installation": inst(), "pack": pack(), "from": from, "to": to, "limit": limit(100, 300), "cursor": cursor() }), required: &["installation", "pack", "from", "to"], class: Class::Scan, expert: false, run: rec::history_rows },
        Tool { name: "system_rows", description: "Stored rows of the master's values (current, SOC, voltage, CCL, DCL, CVL, cell extremes); at most 2 days per call.", input: json!({ "installation": inst(), "from": from.clone(), "to": to.clone(), "limit": limit(100, 300), "cursor": cursor() }), required: &["installation", "from", "to"], class: Class::Scan, expert: false, run: rec::system_rows },
        Tool { name: "recording_sessions", description: "Recording sessions overlapping a period: span, bus, live or imported; the first page counts them and gives the newest event start.", input: json!({ "installation": inst(), "from": from.clone(), "to": to.clone(), "limit": limit(100, 100), "cursor": cursor() }), required: &["installation", "from", "to"], class: Class::Scan, expert: false, run: rec::recording_sessions },
        Tool { name: "events", description: "Alarms and states with start and end (catalog keys, severity, help id and title).", input: json!({ "installation": inst(), "from": from, "to": to, "packs": packs(), "severity": { "type": "string", "enum": ["info", "warning", "protection", "fault"] }, "limit": limit(200, 1000), "cursor": cursor(), "lang": lang() }), required: &["installation", "from", "to"], class: Class::Scan, expert: false, run: rec::events },
        Tool { name: "events_summary", description: "Alarms and states summed per pack and key over at most 31 days: how many intervals, their united duration within the range (overlaps count once), whether one is still open at its end.", input: json!({ "installation": inst(), "from": time("Start, RFC 3339"), "to": time("End, RFC 3339 (at most 31 days after from)"), "packs": packs(), "severity": { "type": "string", "enum": ["info", "warning", "protection", "fault"] }, "limit": { "type": "integer", "minimum": 1, "maximum": 16, "default": 16, "description": "Packs per page" }, "cursor": cursor(), "lang": lang() }), required: &["installation", "from", "to"], class: Class::Scan, expert: false, run: rec::events_summary },
        Tool { name: "health_report", description: "Per pack and local day: cell spread and rest spread percentiles with their row counts, cycles, warmest cell (per quarter hour on request), balancing; per pair the current share; cycle rate of the whole period; on the first page the app's verdict per pack against the others (trend, flags, comparisons that could not be made). Default: the last 30 days.", input: json!({ "installation": inst(), "from": time("Start, RFC 3339 (default: 30 days before to)"), "to": time("End, RFC 3339 (default: now)"), "packs": packs(),
            "pairs": { "type": "array", "items": { "type": "object", "properties": { "plus": pack(), "minus": pack() }, "required": ["plus", "minus"] }, "description": "Default: the stored pairs" }, "temp_slots": { "type": "boolean", "default": false, "description": "Per day the warmest cell per quarter hour since local midnight" }, "cursor": cursor() }), required: &["installation"], class: Class::Heavy, expert: false, run: analysis::health_report },
        Tool { name: "cell_analysis", description: "One pack's cells over at most 31 days: deviation at rest, top and bottom of charge and under load, resistance, order at the top, balancing periods of the BMS and of assigned devices.", input: json!({ "installation": inst(), "pack": pack(), "from": from, "to": to }), required: &["installation", "pack", "from", "to"], class: Class::Heavy, expert: false, run: analysis::cell_analysis },
        Tool { name: "parameter_snapshots", description: "Stored parameter blocks (newest first): id, place, time, kind, which board, unconfirmed switches.", input: json!({ "installation": inst(), "address": pack(), "limit": limit(20, 100), "cursor": cursor() }), required: &["installation"], class: Class::Small, expert: false, run: inst::parameter_snapshots },
        Tool { name: "parameter_snapshot", description: "One parameter block decoded (values with units and raw, function switches by group and bit); with compare_to, before and after.", input: json!({ "installation": inst(), "id": { "type": "string", "description": "Opaque snapshot reference from parameter_snapshots or installation_overview in this server process and scope" }, "compare_to": { "type": "string", "description": "Another snapshot reference" }, "compare_installation": { "type": "string", "description": "Its installation (default: the same)" } }), required: &["installation", "id"], class: Class::Small, expert: false, run: inst::parameter_snapshot },
        Tool { name: "bms_history", description: "The pack's own history archive as read by the app: records with the board's clock fields, events (and their raw bytes), values and which board they were read from.", input: json!({ "installation": inst(), "pack": pack(), "limit": limit(100, 500), "cursor": cursor() }), required: &["installation", "pack"], class: Class::Small, expert: false, run: inst::bms_history },
        Tool { name: "firmware_logs", description: "Firmware updates of the installation: place, time, kind, release, result, and what came of each where the app kept it.", input: json!({ "installation": inst(), "limit": limit(20, 100), "cursor": cursor() }), required: &["installation"], class: Class::Small, expert: false, run: inst::firmware_logs },
        Tool { name: "post_flash_check", description: "Per place the latest firmware log and what came of that flash, as the app kept it: erase stage reached, whole flash returned success, identity and board checked, changed parameters and switches, charge deltas, version proof, the series stop, a later re-read; null when not kept (earlier versions, other flashes, logs imported from a ZIP). An open bootloader record apart.", input: json!({ "installation": inst() }), required: &["installation"], class: Class::Small, expert: false, run: context::post_flash_check },
        Tool { name: "firmware_state", description: "Per place what is known of its current board's firmware, each with its own time: what the app saw it run, CAN protocol, the patch a parameter read was taken under, version proof, hard stop seen, open bootloader record, last flash log; a summary, conflicts, earlier boards; the master's last read.", input: json!({ "installation": inst() }), required: &["installation"], class: Class::Small, expert: false, run: firmware::firmware_state },
        Tool { name: "diagnosis_history", description: "The saved resistance diagnosis: zero offsets per pack (mV, with their time) and the stored measurements newest first (current, inner and outer resistance in mΩ, the resolution bound).", input: json!({ "installation": inst(), "pack": pack(), "limit": limit(20, 30), "cursor": cursor() }), required: &["installation"], class: Class::Small, expert: false, run: context::diagnosis_history },
        Tool { name: "device_history", description: "External devices (active balancers) of the installation in time: each settings revision (start, stop, trigger mV, configured current, condition) with its period, and per pack which device was assigned when (unassigned periods included). Neutral labels only.", input: json!({ "installation": inst(), "limit": limit(50, 100), "cursor": cursor() }), required: &["installation"], class: Class::Small, expert: false, run: context::device_history },
        Tool { name: "cell_limits", description: "The cells' datasheet against each pack: charge and discharge current allowed at the latest recorded temperature extremes and SOC, the parameters of the newest read or written block of the current board that leave the datasheet, each input with its own time; the bank's sum only when every pack has inputs of its current board from one recording session.", input: json!({ "installation": inst(), "pack": pack() }), required: &["installation"], class: Class::Small, expert: false, run: analysis::cell_limits },
        Tool { name: "cell_datasheet", description: "Cell models: the bundled database and the user's own (numbers only), capacity, voltage limits, rates, charge derating.", input: json!({ "id": { "type": "string" }, "query": { "type": "string" } }), required: &[], class: Class::Small, expert: false, run: meta::cell_datasheet },
        Tool { name: "help_topic", description: "One help page of the app (ids from help_id fields, e.g. topic.healthReport, alarm.ev1.b0).", input: json!({ "id": { "type": "string" }, "lang": lang() }), required: &["id"], class: Class::Small, expert: false, run: meta::help_topic },
        Tool { name: "sql_schema", description: "Expert: the read-only SQL views of the recording (numeric columns, scaling, helper functions, enum tables).", input: json!({}), required: &[], class: Class::Small, expert: true, run: crate::sql::schema_tool },
        Tool { name: "sql_query", description: "Expert: one numeric SELECT on the recording views (v_pack, v_system, v_events, v_sessions). The views hold every installation: filter with `WHERE site = :site` (bound to the given installation) for its rows only.", input: json!({ "installation": inst(), "sql": { "type": "string", "maxLength": 4096 }, "params": { "type": "array", "items": { "type": "number" }, "maxItems": 16 }, "max_rows": limit(100, 1000) }), required: &["installation", "sql"], class: Class::Scan, expert: true, run: crate::sql::query_tool },
    ]
}

/// The tool by name, if it exists and is allowed under the policy now.
pub fn find(name: &str) -> Option<Tool> {
    all().into_iter().find(|t| t.name == name)
}

pub fn input_schema(t: &Tool) -> Value {
    json!({ "type": "object", "properties": t.input, "required": t.required, "additionalProperties": false })
}

/// Successes are objects; errors are described by the error schema of the result (`code`, `message`).
pub fn output_schema() -> Value {
    json!({ "type": "object" })
}

pub fn error_value(f: &Fail) -> Value {
    let mut v = json!({ "code": f.code.as_str(), "message": f.code.message() });
    if let Some(field) = f.field {
        v["field"] = json!(field);
    }
    v
}

#[cfg(test)]
pub(crate) mod tests;
