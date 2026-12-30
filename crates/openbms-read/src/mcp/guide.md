# OpenBMS Monitor data guide

This server reads what OpenBMS Monitor stored about Seplos BMS V2.0 battery banks, and what the running app shows right now. It only reads: it never writes a file of the app and never talks to a BMS.

## Ownership and labels
- Everything belongs to an installation. Use `list_installations` first; pass its `id` to the other tools.
- Labels are neutral (`Installation 2`, `Group 1`, `Device 1`, `User model 1`). The user sees in the app which label is which name; ask them if a name matters.
- Serial numbers show only their last four characters unless the user switched full serials on.

## Packs
- A pack is addressed 0..15 (DIP switch). Pack 0 is the master on the CAN socket bus.

## Recording: raw and minute rows
- The recording stores samples ("raw rows": every poll, once a minute or every five minutes, as set) of the packs chosen for it and, if switched on, the master's values. It keeps them for some days (default 30), then merges them into one row per minute ("minute rows"); minute rows are kept indefinitely by default or deleted after a set period (`installation_overview.recording` gives the retention, what is recorded for this installation and the span held per pack and of the master). Where recording was off or a pack was not chosen, there is no data: a gap is not a fault. `recording_sessions` lists the sessions of a period (bus, recorded live or imported).
- A raw row is one stored sample. A minute row carries means (current, SOC, voltage, remaining capacity) and extremes: its cell minimum and maximum can come from different moments; `spread_hi_mv` is the largest simultaneous cell spread seen in that minute. Balancing in a minute row is the OR of its answers.
- Rows from before the range columns existed are marked `resolution: "uncertain"`. A master row (`system_rows`) with one sample can be a raw row or a minute row with one sample (`raw_or_minute`).

## Live state
- `live_state` gives per pack the values, freshness and, only while the status is fresh, the operating state, MOSFET and heater switches, limits not normal (unknown codes listed apart), the event bytes and the alarms by severity (a key is its own `help_id`). A stale or missing status gives none of these (`status_coverage: "unknown"`), never an old value.
- `current_a` is the effective current (the idle current while the reported one is 0); `reported_current_a` is the raw one. An energy counter of 650.0 kWh is ambiguous: the firmware sends that once the counter reaches 6500 kWh (`energy_*_saturated: true`).
- `firmware` lists what this connection saw of each address: the OEM version (0x51), the CAN protocol by catalog code and label (an unknown text is `unknown`), and the EXT identity (`state`: proven, negative or undecided; actual flags and capabilities apart from `catalog_*`; an unlisted build only as `build_ref`). `board_checked: false` means it was seen before this connection's serial read bound the board. With a restricted share only addresses the bank check covers are listed (`covered`), none whose board just changed.
- `recording` is the recorder of this connection and installation (target, held and why, the rows it saved); null otherwise.
- `firmware[].diagnostics` says per address which diagnostic sections the user's own reads filled on this connection (`ok`, `not_read`, `unsupported`, `read_failed`, `stale`); `firmware[].hard_stop` gives the hard stop as far as known: fixed by the build (from its image flag), or for a configurable build only with a Group0 read under the same build (`effective: "unknown"` otherwise), and the poll's own sighting apart (`observed_on_link_t_ms`).
- `master` is what this connection read of the master (address 0): profile (`kind`, `release`, release `gates`, `gates_stale`), the marker apart with its own age and source (`marker_open: true` after a set or clear whose outcome nothing read; `slaves` null when unread), and the CCL step's summary (`down_a` null when not read; no default is put in).

## Diagnostics of one pack
- `pack_diagnostics(pack, section)` returns one section as the user's own last read in the app gave it: `full_detection`, `soc_snapshot`, `ccl_step` (the master only), `access`, `memory`, `calibration`, `soc_store`, `clock`, `parameters`. It never asks the pack: `not_read` means nobody read it on this connection and board; ask the user to read it in the app.
- `status`: `ok`; `not_read`; `unsupported` with `reason` (`capability`: the pack's identity does not announce it, `bus`: the connection's bus does not carry it, `feed_v1`: the Home Assistant feed carries no such read, `master_only`); `read_failed` with `fail` (`silent`, `refused`, `malformed`); `stale` with `stale_reasons` (each cause apart: `write_unverified`: a set that may have applied without a read-back, `group0_write`, `inputs_changed`, `newer_snapshot`: a later snapshot's evaluated mode contradicts the detail). Age alone never makes a section stale.
- Each section has its own `t`/`t_ms` and `age_s`; a snapshot's setting and limits their own `detail_t_ms`. `release` (or `build_ref` for an unlisted build) names the build it was read under; a section read under another build is dropped when the pack reports a new identity, and everything of a board when the board changes.
- `soc_snapshot`: the native validity gate is decidable only from a low byte of 30 or more (`indeterminate` below); the EXT tail is the last evaluation and can lag a setting just saved.
- `soc_store`: the stored SOC only from the copy the pack would boot from, when the build vouches for the records, it is valid and its full capacity is above 0; `stored_minus_live_pp` uses the same reply's live SOC; the full-width energy counters only with their own capability bit (use them when `energy_*_saturated` is true); `vs_telemetry` only while the poll's telemetry is fresh.
- `calibration`: each page with its own outcome; `differs` lists the fields of each stored copy that differ from the active one (null when a page is missing); no raw record bytes.
- `clock`: `drift_s` against the computer's clock at the read, only for a valid clock whose local time is one instant here (`drift: "ambiguous"` in a daylight-saving fold, `"nonexistent"` in a gap).
- `access`: the routes of the connection's channel with state and reasons (as the app names them), the other channels only counted; `inputs` says whether Group0/Group7 and a proof were known.

## Units and signs
- Units are in the field names: `_a` ampere, `_v` volt, `_mv` millivolt, `_pct` percent, `_c` degree Celsius, `_ah` ampere-hours, `_s` seconds.
- Current: charge positive, discharge negative.
- Times: input RFC 3339; output `t` (local RFC 3339) and `t_ms` (Unix ms). Day-based tools use local days with their real length (23 or 25 h on a daylight-saving change) and return the boundaries.

## Precision
- Rest means |current| below 2 A at both ends of a row's range (and, for raw rows, in the row before).
- `daily_summary` integrates charge and discharge from raw rows only; minute rows give only a net estimate (`ah_net_minute_est`).
- `history_series` reduces rows into buckets and never fills gaps; `cell_range_mv` there is the bucket's highest cell maximum minus its lowest cell minimum, not a simultaneous spread (use `health_report` or `history_rows` for spreads).
- Group0 switch bits 3..7 of a parameter block depend on the firmware it was read under; they are returned raw and marked `firmware_dependent`.

## Which tool for which question
- Current state: `live_state` (the running app, from memory) or `latest_values` (last recorded rows). A diagnostic the user read in the app: `pack_diagnostics`.
- Development over days: `health_report` (spread, rest spread, cycles, temperature, pair shares) and `daily_summary` (Ah charged and discharged).
- A closer look: `history_series` (charts), `history_rows` (single rows), `events` (alarms with start and end), `cell_analysis` (cells at top and bottom of charge, balancing).
- Use the opaque snapshot id returned by `parameter_snapshots` or `installation_overview` for `parameter_snapshot` and `compare_to`. List again after a server restart or a scope change. Different references may identify the same snapshot.
- Configuration: `installation_overview`, `parameter_snapshots`, `parameter_snapshot`, `cell_datasheet`.
- The packs' own history archive: `bms_history`. Firmware updates: `firmware_logs`.
- Which firmware a pack runs: `firmware_state` (per place on its current board: what the app saw it run, the patch its last parameter read was taken under, a version proof, a hard stop it showed, an open bootloader record, the last flash log; `summary.basis` says which counts, `conflicts` where they disagree). A flash log is never taken for running firmware, and nothing from before the last time the board's image may have changed counts for the summary (`image_changed_t`: the start or end of the latest flash or recovery of it; for history from before this was recorded, the place's newest flash log): such a parameter read or proof is marked `before_image_change`, a read with the conflict `parameter_read_before_flash`. `parameter_snapshots` items carry the patch they were read under (`read_under`).
- Background: `help_topic` with an id from the results (`help_id`) or from this guide's tools.

## Limits
- Results are capped at about 80 KB and 20 000 numbers; lists continue with `cursor` (a cursor belongs to its call: same tool, installation and filters). A page that would not fit gets fewer days; `range_too_large` means even a small one does not fit: ask for a shorter range, or fewer packs or metrics.
- Ranges: `history_rows` and `system_rows` at most 2 days, `cell_analysis` 31 days, `health_report` 366 days (default the last 30), `daily_summary` 400 days.
- Labels follow creation order: after an installation is deleted or merged, the numbers of later ones can shift; the ids stay.
- `sql_query` (expert): the views hold every installation; add `WHERE site = :site` for the given one.
- If a tool answers `not_enabled`, the user has to switch AI access (or the expert SQL switch) on in the app, and reconnect the server after changing the expert switch.
