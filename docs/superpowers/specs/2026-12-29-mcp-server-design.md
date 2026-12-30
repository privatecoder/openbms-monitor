# Read-only MCP server

Status: implemented in 0.4.7-beta (revision 3); where this differs, the code and `crates/openbms-read/tests/tools_list.json` are the reference. Revision 3: the first independent review (r1 → r2), the user's decisions, and the second review of r2 (4 blockers, 7 high, 4 platform/protocol findings) are applied. Where a correction would add much machinery, the simplest option that keeps the guarantee was taken.

Scope: let an LLM client (Claude Code, Claude Desktop, any MCP client) read and evaluate what OpenBMS Monitor has stored about an installation and what the running app currently shows. No path may write a database of the app or talk to a BMS.

## Intent

Users want to ask questions like "why does pack B drift apart at the top of charge?" or "how did the rest spread develop over the last 90 days?" and have the LLM look at the data itself, instead of pasting screenshots or CSV exports into a chat. The app already holds that data per installation:

- the recording (`history.sqlite`);
- the health report and cell analysis computed from it;
- the installation store (`maintenance.sqlite`: boards, cell types, groups, pairs, parameter snapshots, the packs' own history archive, firmware log index);
- the bundled cell database;
- in memory, the latest answers of the current connection.

An MCP server exposes this as a small set of typed, bounded, read-only tools.

## Decisions taken

- Stored data and live values ship together.
- Serial numbers are masked by default (last four characters, fully masked when four or fewer); full numbers only when the user switches that on in the app.
- A read-only SQL tool exists as an expert option, off by default. In this revision it covers the recording only, and only through a positive manifest of numeric columns.
- No free text from the user's data or from a data source reaches the LLM: installations, groups, devices and user cell models are given neutral labels; text fields are replaced by known enums or left out.

## Goals

- **Read-only by construction.**
  - The MCP process links no GUI, transport, writer or update code on its path.
  - It opens only allow-listed files, read-only.
  - The live endpoint in the app can only copy what the poll thread already has, so the MCP side can never cause a bus request.
- **Works in both situations.** It works with the app closed, the main use being evaluation of a recording. Next to a running app it disturbs the recording at most within documented, bounded limits.
- **One stdio entry** in the client config.
- **Local only, opt-in, scoped.**
  - No TCP. The live channel is a user-only socket or pipe.
  - Nothing is reachable until the user switches access on in the app.
  - An optional installation scope is enforced on every read.
- **LLM-friendly results.**
  - Units in field names, rounded values.
  - Aggregation on the server.
  - Value-count limits sized for real client limits.
  - Keyset pagination where lists grow.
  - Every derived figure says how it was derived and how precise it is.
- **Same code as the UI where the UI has the function.** `history::series`, `health::report` and `cell_analysis` move into a shared reader crate that the app's commands also use, so the numbers are the same by construction.

## Non-goals

- Any write, control or maintenance action.
- Any bus request caused by the MCP side, including identity reads for the live snapshot.
- Remote access, multi-user, authentication beyond "the local user".
- Reasoning on the server.
- EMU1101-EXT capability decisions. The server reports stored facts and marks firmware-dependent meanings as such (see `parameter_snapshot`). Nothing here changes `access.rs`, the flash acceptance or capability rules in `locks.ts` (only new settings actions are added), so the firmware-repo comparison rule does not apply.
- SQL on `maintenance.sqlite`. It holds settings, parameter blocks and free text, and its rollback journal makes long reads block the app. Typed tools cover its useful contents.

## Architecture

### Overview

```
LLM client ──stdio──▶ openbms-monitor --mcp        (same installed executable; main.rs dispatches before any GUI setup)
                         └─ openbms_read::mcp::serve()          crate crates/openbms-read: no tauri, transport, flash, mqtt, writer
                              ├─ history.sqlite      read-only, one deferred read transaction per call, layout check first
                              ├─ maintenance.sqlite  read-only, one short read transaction per call (≤ 2 s), closed before history work
                              ├─ cells.user.json     numeric fields only
                              ├─ ai-access.json      policy (read on admission and before publishing)
                              ├─ compiled in: cells.json, help pages, alarm/enum catalogs, SQL manifest
                              └─ live socket/pipe ──▶ running app: ai_live server ── copies under short lock ──▶ LiveCache
                                                                   (sanitized, scoped, generation-checked)      ▲ written by poll thread / MQTT feed
```

### The reader crate `crates/openbms-read`

The guarantee is moved from source scans to the dependency graph. A new workspace crate holds everything the MCP process runs:

- `schema`: the `history.sqlite` and `maintenance.sqlite` layout constants the readers need. These are `HISTORY_USER_VERSION = 1`, `HISTORY_MIGRATIONS` (count) and `MAINT_USER_VERSION`, plus the scaling of each stored column. The app's writers (`history.rs`, `maint_store.rs`) import these counts; an app test asserts they equal the length of their `MIGRATIONS` lists.
- `query`: the read side moved out of the app crate unchanged in behaviour. This is `history::series` and its helpers (`Grid`, `Col`, `unblob_u16`, `site_packs`, the span query), all of `health.rs`, `cell_analysis.rs` and `balancer.rs` (none of them uses Tauri or a writer today), and `RAW_SQL`. The app crate re-exports them, and its Tauri commands keep calling them.
- `store`: `Reader`, narrow read queries on `maintenance.sqlite` that select only allowed columns. It reuses nothing of `Store`, so nothing can fetch `legacy`, `control`, links, endpoints, `master_serial`, `mqtt`, `wiring` or settings JSON by accident.
- `db`: opening and transactions (below).
- `policy`, `sanitize`: `ai-access.json`, scope, serial masking, neutral labels, enums. The app's live server uses the same crate.
- `live`: the snapshot types and their sanitizer, shared by the app (producer) and the MCP side (consumer).
- `mcp`: the rmcp server, tools, deadlines, cursors, error vocabulary.

Allowed dependencies: `rusqlite` (`bundled`, `hooks`, `functions`, `limits`), `serde`, `serde_json`, `chrono`, `openbms-proto`, `rmcp`, `tokio`, `dirs`. Not allowed: `tauri*`, `openbms-transport`, `openbms-flash`, `rumqttc`, `reqwest`, `serialport`. A test reads `crates/openbms-read/Cargo.toml` and `cargo metadata` and fails on any other direct dependency.

**Entry.** `main.rs` looks at `std::env::args()` first. `--mcp` (optionally `--check`) calls `openbms_read::mcp::main()` and exits; any other argument starting with `--mcp` that does not parse is rejected with exit code 2 before any GUI setup; everything else goes to `openbms_monitor_lib::run()`. So one installed executable remains.

**Data root.**

- Resolved once at start: `dirs::data_dir()/IDENTIFIER`. A test checks `IDENTIFIER` against `tauri.conf.json`.
- The root is canonicalised; it must be a directory owned by the user. Each file is opened by its fixed name below the root, and its type is checked after open: a regular file, not a symlink, on the same volume.
- `--data-dir` exists only in test builds (`cfg(any(test, feature = "test-harness"))`), so a release build cannot be pointed at another consent file.

**File allow list.**

- `history.sqlite`, with SQLite's own `-wal`/`-shm`; `maintenance.sqlite`; `cells.user.json`; `ai-access.json`; the live socket (macOS: in the per-user temp folder, see below).
- Nothing else: never `mqtt.json`, `firmware-logs/`, exports, recordings, parameter files or backups.
- The process never creates directories. If the root is missing, tools answer `no_data`.

### Opening and transactions

`db::open(file, deadline)`:

1. `SQLITE_OPEN_READ_ONLY | SQLITE_OPEN_NO_MUTEX`; `busy_timeout` = min(remaining deadline, 2 s); `PRAGMA temp_store = MEMORY`.
2. `BEGIN DEFERRED`, then the **layout check as the first read**. For history: `user_version` and `meta.migration`. For maintenance: `user_version`. This runs in the same transaction as the data, so layout and data come from one snapshot.
3. `PRAGMA query_only = ON` (after the trusted setup, so the server's own pragmas still run).
4. Only for `sql_query`: install the authorizer, then prepare the caller's statement under it.

Guarantees, stated precisely:

- **The main database files are never written.** `READ_ONLY` makes the pager refuse every write. `query_only` alone would not be enough: it still permits `ATTACH` and the checkpoint pragma, so the two are tested separately from the SQL-policy refusals.
- **What a read-only open can create.** On `history.sqlite` (WAL) it can create an empty `history.sqlite-wal` and a `history.sqlite-shm` (shared-memory index, written) when the app closed cleanly and removed them. SQLite opens the WAL read-write whatever the connection's flags are, and a read-only connection cannot checkpoint, so both remain. This is the only exception to "no file is created or changed". The app reuses or removes both, and the storage view already counts them as recording. `maintenance.sqlite` uses the rollback journal, so it gets no side files.

**Order per call.** A tool that needs both files:

1. reads `maintenance.sqlite` first in one transaction: scope check, pairs, cell types, devices, labels;
2. copies what it needs and closes the connection;
3. then opens `history.sqlite`.

The two files therefore have independent snapshots; the result says so (`snapshots: "independent"`) where it combines them. No maintenance connection is held during a history scan.

**Error mapping.** Each case has its own code, mapped from SQLite's result codes:

| Case | Code | Sentence |
|---|---|---|
| Busy | `busy` | "the app is writing; try again shortly" |
| Hot journal after a crash | `needs_app_start` | "start the app once" |
| Older layout | `layout_older` | "start the app once to update the data" |
| Newer layout | `layout_newer` | "OpenBMS Monitor was updated: restart the MCP client" |
| Unknown layout | `layout_unknown` | |
| File missing | `no_recording` / `no_data` | |

**Concurrency, honestly.**

- `history.sqlite`: readers do not block the recorder, but a long read holds a WAL snapshot that delays checkpoints (the WAL grows). The app's `history::empty_file` (delete, commit, checkpoint, `VACUUM`) and the start-up move-aside of an incompatible file (`history.rs:271–280`) can get `busy` while a long MCP read runs, and an MCP read can get `busy` while they run. The app already retries or reports its storage jobs. Nothing promises non-blocking in every case.
- `maintenance.sqlite`: a read takes a SHARED lock that makes the app's next commit wait (app busy timeout 5 s). Hence **every** maintenance read, expert or not, has a hard 2 s budget, and there is no SQL on this file.
- Windows: SQLite opens files without `FILE_SHARE_DELETE`. An app operation that renames or deletes `history.sqlite` while an MCP read is open fails and is retried by the app's existing paths; the window is the tool's deadline at most.

### Deadlines, admission and resource limits

- **Admission.** At most 2 tool calls run at once and 4 wait. A full queue answers `busy`. The permit is held until the worker has dropped its connection, not only until the async side stops waiting.
- **One absolute deadline per call**, starting at admission:
  - lists, snapshots, archive pages, `latest_values` and other small reads: 3 s;
  - `history_series`, `events`, `history_rows`, `daily_summary`, `sql_query`: 10 s;
  - `health_report`, `cell_analysis`: 60 s;
  - `live_state`: 2 s;
  - inside any of them, maintenance work: ≤ 2 s.
- **How the deadline is enforced:**
  - The busy timeout is capped by the remaining time.
  - A progress handler (every 1000 VM steps) and Rust loops between processing batches both check the deadline.
  - A client cancellation (`notifications/cancelled`) or the deadline calls the connection's `InterruptHandle`.
  - The blocking worker then returns, and the permit is released when it drops the connection.
- **Memory.**
  - `sqlite3_hard_heap_limit64` is set to 256 MB for the MCP process (it does nothing else).
  - Per connection `cache_size` is 8 MB.
  - Rust-side collections are bounded by the value caps before results are built.
- **Output.**
  - `content` is one text block with the compact JSON, and `structuredContent` is the same object.
  - Each response is capped at about 80 KB of JSON and 20 000 numeric values.
  - When the cap is hit, the result carries a continuation cursor, or the error `range_too_large` with a suggested narrower range when even one item cannot fit.
- **Rounding** happens in the MCP layer: mV as integers, V to 3 decimals, A and Ah to 2, °C and % to 1. Parity tests check this layer.

### Policy: `ai-access.json`

```json
{ "version": 1, "enabled": true, "scope": "all", "full_serials": false, "sql": false }
```

**Scope.** `"scope"` is either `"all"` (every installation, archived ones included, plus „Nur ansehen“ in `live_state`) or `{ "installations": ["<id>", …] }`. A restricted empty list allows none.

**Validation.** A missing, unreadable, unknown-version or invalid file means access is off (`not_enabled`).

**Writing.** Only the GUI writes the file, atomically (temp file in the same folder, `fsync`, rename).

**Grants follow installations.**

- When an installation is deleted, the app removes its grant.
- A merge never carries a grant over.
- A later import that re-creates a deleted id is not granted.

**Any restricted scope:**

- disables `sql_query` and `sql_schema`;
- limits `cell_datasheet` to the bundled models plus the user models referenced by the allowed installations' cell types (user models are global otherwise).

**Enforcement on every call:**

1. At admission: the policy is read, and the installation (or the owner of a direct id) is resolved against the existing installations. That means both owners for `compare_to`, and the scope bound into a cursor on continuation. Excluded and unknown ids give the same error, `unknown_installation`.
2. In the queries: the installation is bound as a parameter, even for direct ids (`WHERE id = ?1 AND installation = ?2`).
3. Before publishing: the policy is read again. If access was switched off, the scope narrowed, or `full_serials` turned off during the call, the result is discarded and the call answers `not_enabled` / `unknown_installation`, or is re-masked when only serials changed.

**Tool discovery** lists the expert tools only while they are allowed. Every call is still checked independently of a list the client may have cached.

### Sanitizing

One module, used by every tool and by the live producer:

- **Serials:** `serial_out(s)` gives `…` plus the last 4 characters when the serial has more than 4, `****` when it has 4 or fewer, and the full value only with `full_serials`. It applies to every serial field of every tool and of the live snapshot.
- **Installations:** a neutral, stable label `Installation <n>` (`n` by creation order, ids as key). The user-chosen name never leaves the app: it may be an endpoint text from moved-in data (`<endpoint>`, `<endpoint> (n)`, `<endpoint> (Import n)`) or anything else. The app's AI-access section shows the user the mapping label → name, so they can tell the LLM which is which.
- **Groups and pairs:** `Group <n>` with numeric pack membership. Pairs as numbers.
- **Devices (balancers):** `Device <n>` with their numeric settings. User cell models: `User model <n>` with numeric fields. Bundled models keep their catalog manufacturer and model (trusted, part of the repo).
- **Enums only:**
  - Alarm and event keys must be in the generated alarm catalog (the `alarm.*` help ids), otherwise they read `unknown`.
  - Severity, log kind and log result come from fixed lists, otherwise `unknown`.
  - Bus and source kind is `rs485` / `can` / `mqtt`.
  - No file names, endpoint texts, MQTT messages, feed payloads, device names (parameter block bytes 159–168), diagnosis JSON, notification settings or free notes.
- **Errors:**
  - A fixed vocabulary of codes and sentences on both streams. Raw error texts, SQL, paths and payloads are never written, on stderr either (the stdio spec allows clients to log or show stderr).
  - stderr carries only `code` and a numeric internal reason id.
  - A test runs failure paths and checks both streams against the data root path, the fixture's endpoint texts and its private strings.

### Live values

**Producer in the app** (`app/src-tauri/src/ai_live.rs`, types and sanitizer from `openbms_read::live`). The `LiveCache` holds one `Generation`:

- `token`: a counter bumped on every link change. That covers connect, disconnect, MQTT take-over and MQTT boot, polling-set replacement, maintenance take-over of the port, and an installation switch.
- `installation` (id or null for „Nur ansehen“) and `source_kind`.
- `bank`: the verdict of `bank.rs` for this link:
  - `confirmed`;
  - `unconfirmed` (identity reads not finished, or the user has not confirmed a board yet);
  - `foreign` (a pack belongs to another installation);
  - `unverifiable`: CAN socket, where the BMS serial is not visible. A known `can_hint` conflict counts as `foreign`.
- `roster`: the addresses being polled, seeded at link start so a silent pack exists as `waiting`.
- Per pack, separately:
  - telemetry (0x42): last good values, local receipt time on the monotonic clock, last attempt time, whether the last attempt succeeded;
  - status (0x44): the same fields;
  - the learned polling interval;
  - for MQTT, the source's measurement time, kept apart from receipt times.
- System values: the same, including the initial system read.

**Writes.** The poll thread and the MQTT worker write where they already emit `pack` / `system`, with their producer's token. The write is applied only if the token still equals the cache's token, compared under the write lock. A late answer of an old link, such as a reply from bank A after a switch to B, is dropped. Every transition replaces the whole generation.

**Server**, running only while access is on:

- Request: one line, ≤ 1 KB: `{"v":1,"get":"snapshot"}`. Anything else is rejected and the connection closed.
- Per request:
  1. Read the policy.
  2. Take the read lock, copy the generation, release it.
  3. Check scope. If the scope is restricted, the snapshot is suppressed (`live: "out_of_scope"`, no values) when the installation is null, not in scope, or the bank is not `confirmed` / `unverifiable`.
  4. Compute freshness against now, with the UI's rule (`freshness.ts`): fresh when the last attempt succeeded and is ≤ max(5 s, 2 × interval) old, otherwise ≤ 30 s.
  5. Sanitize, serialize, send.
- The lock is held only for the copy, so a stalled reader never blocks the poll thread.
- Response: `app_version`, `protocol: 1`, `generation`, `installation_label`, `source_kind`, `bank`, `roster`. Per pack:
  - `answered_once`;
  - `telemetry_fresh`, `status_fresh`, `age_s` for each;
  - the values, in units and rounded;
  - `alarms`: active alarm keys, or `alarm_coverage: "unknown"` while status is missing or stale;
  - `protection_state_known`.
  - System values with freshness.
  - `all_fresh_for_comparison`, true only when every roster pack has fresh telemetry, matching the UI rule that pack comparisons wait for every found pack.
  - `source_time` for MQTT, labelled as the source's clock.
- The handler holds only the cache and the policy reader. It has no `AppState`, no connection, no recorder, so it cannot trigger a request or change polling. No additional identity read is ever made for it.

**„Nur ansehen“** is served under scope `"all"`, marked `installation: null`, `bank: "unconfirmed"`, and suppressed under any restricted scope. Reasons:

- It is the usual quick way to look at a bank.
- The user switched access on explicitly.
- It is served from memory, so the rule that „Nur ansehen“ stores nothing holds.
- A restricted scope means "only these installations", which „Nur ansehen“ is not.

**macOS endpoint.**

- Path: `confstr(_CS_DARWIN_USER_TEMP_DIR)` (per user, 0700) `/openbms-ai/live.sock`. It is short enough for `sun_path`, and no `chdir` or `umask` is changed in the GUI.
- The app creates `openbms-ai` with `mkdirat(…, 0700)`, verifies owner and mode, and takes an exclusive `flock` on `openbms-ai/owner.lock` for the listener's lifetime. That serializes two simultaneous GUI starts; the second does not serve.
- Holding the lock, it probes an existing `live.sock` by connecting. If nothing answers, it unlinks the file; if a listener answers, it does not serve. It binds, `chmod 0600`, and on shutdown unlinks only the socket it created (same inode).
- Peers are checked on both ends with `getpeereid`: the server checks the client's uid, and the client checks the server's uid and the directory's owner and mode.

**Windows endpoint.**

- `\\.\pipe\openbms-monitor-ai-<SHA-256 of the user SID, 16 hex>`.
- Every instance is created with a DACL granting only the current user, `reject_remote_clients(true)`, and the first one with `first_pipe_instance(true)`. One instance is always kept pending.
- The client calls `GetNamedPipeServerProcessId`, opens that process's token and requires the same user SID, so a squatter of another user is refused.

**Limits on both platforms:** at most 4 simultaneous clients, request read timeout 1 s, response write timeout 2 s, response ≤ 256 KB, at most 4 requests per second.

**Consumer:** `live_state` sends the one request. A different `app_version` or protocol gives `restart_required` ("OpenBMS Monitor was updated: restart the MCP client"). No app running or access off gives `app_not_running` / `not_enabled`. Otherwise it returns the sanitized snapshot as it came.

### Protocol and SDK

- `rmcp = { version = "~3.17", default-features = false, features = ["server", "macros", "transport-io"] }`. That is 3.17.1, whose latest protocol version is 2026-07-28; MSRV 1.88. Pinned to the minor and updated deliberately.
- Direct dependencies: `tokio = { version = "1", features = ["rt", "io-std", "macros", "net", "time"] }`, `dirs = "7"`. `schemars` comes in through `server` (1.2.2 is already in the lock).
- Both handshakes are supported:
  - the legacy one: `initialize` → `notifications/initialized` → requests;
  - 2026-07-28 versioned requests: `server/discover`, and `tools/list` / `tools/call` without initialization.
- Input and output schemas are JSON objects. Tools are annotated `readOnlyHint: true`, `destructiveHint: false`, `idempotentHint: true`, `openWorldHint: false`.
- Expected failures are tool results with `isError: true` and `structuredContent: { code, message }`, using the fixed vocabulary; `outputSchema` describes successes only. Protocol-level errors are used only for malformed requests.
- `listChanged` is advertised. When the policy file changes (checked on each call), the server sends `notifications/tools/list_changed`. Clients that ignore it still get `not_enabled` from a hidden tool, and the help says "reconnect the server after changing the expert switch".
- No resources, no prompts. The data guide is in the server `instructions` and the `guide` tool.
- stdout carries JSON-RPC only. stderr carries only codes, as above.

### Updates and lifetime

A client keeps `--mcp` running across app updates.

- **Compatible readers keep working.** An update without a layout change is invisible to an offline reader, and that is harmless: it reads the same layout.
- **Incompatible state is refused before any data is returned:** a newer layout (`layout_newer`), a newer policy file version, or a different live protocol or app version (`restart_required`). All say "restart the MCP client". There is no promised automatic exit: rmcp's stdio transport reads stdin blocking on macOS and Windows, and runtime shutdown can wait for it.
- **Windows:** the NSIS updater tries to close running instances of the executable through Restart Manager. In passive mode a replacement can fail while a client holds `--mcp` open. The help and the app's update error tell the user to close MCP clients and retry. This is verified with a client attached on x64 and ARM64 release builds.
- **macOS:** the bundle can be replaced while an old `--mcp` process runs; it keeps working until the client restarts it.

## Tools

Conventions:

- `installation`: id from `list_installations`.
- Times: input as RFC 3339; output `t` (RFC 3339, local) and `t_ms`.
  - Each response gives `time_zone`; the process inherits the user's zone from the client.
  - Day-based tools return the actual day boundaries from `health::local_days` (DST days are 23 or 25 h).
- Units in field names: `_a`, `_v`, `_mv`, `_pct`, `_c`, `_ah`, `_s`. Current: charge positive, discharge negative (`openbms-proto` telemetry).
- Raw vs minute rows: everywhere `RAW_SQL` (`n = 1 AND IFNULL(bal_n,0) <= 1 AND spread_lo IS spread_hi AND i_lo IS i_hi`), over the requested packs.
  - Rows from before the range columns existed are `resolution: "uncertain"`.
  - Minute rows carry means (current, SOC, voltage, remaining capacity) and selected extrema. The cell min and max of a minute can come from different samples; `spread_hi` is the largest observed simultaneous spread. Balancing in a minute row is the OR of its rows.
- Pagination: keyset cursors. The opaque cursor holds the tool, the installation, the scope version, a hash of the filters and order, the last key (`t_ms`, pack or `id`) and a high-water mark (max key at the first page).
  - Continuation re-checks the scope.
  - Rows beyond the high-water mark are not returned (start a new query for them).
  - If compaction replaced rows ahead of the cursor, they appear as minute rows (flagged).
- Labels and serials as in "Sanitizing".

| Tool | Parameters | Returns | Limits | Source |
|---|---|---|---|---|
| `guide` | none | data guide (Markdown): ownership, packs, raw/minute rows and retention, units and signs, local days, rest (< 2 A), precision notes above, where recording was off there is no data, which tool for which question, that labels are neutral and the user knows the names | one page | compiled in |
| `list_installations` | `include_archived?` (false) | `id`, `label`, `archived`, `packs` (`history::site_packs`), `recording_first_t`, `recording_last_t` (`MIN(first)`, `MAX(last)` of its sessions), `cell_types` per address (catalog id or `User model <n>`), `groups` (label + packs), `pairs` | all in scope | `Reader::installations` (id, created, archived only), then history; never `history.sites` text |
| `installation_overview` | `installation` | per place: address, masked board serials, cell type, newest parameter snapshot id/time, last firmware log (kind, release, result, time); counts of snapshots, logs, archive records; recording retention (`keep_full_days`, `keep_minutes_days`, `interval_s`) from `history.meta` key `settings` | one | `Reader` narrow queries in one transaction; retention from history |
| `latest_values` | `installation`, `packs?` | last recorded row per pack: `current_a`, `soc_pct`, `voltage_v`, `cell_min_v`, `cell_max_v`, `spread_hi_mv`, `temp_min_c`, `temp_max_c`, `ambient_c`, `mosfet_c`, `cycles`, `remaining_ah`, `balancing_cells`, `minute` flag, `age_s`; last system row (`current_a`, `soc_pct`, `voltage_v`, `ccl_a`, `dcl_a`, `cvl_v`); `source: "recording"` | 16 packs | new query (one primary-key lookup per pack) |
| `live_state` | none | see "Live values" | current | live endpoint |
| `history_series` | `installation`, `from`, `to`, `packs?`, `metrics?` (default `cell_range_mv`, `cell_min_v`, `cell_max_v`, `current_a`, `soc_pct`; also `voltage_v`, `temp_max_c`, `temp_min_c`), `system?`, `cells_pack?`, `max_points?` (120) | `step_s`, `x_t_ms[]`, per pack the asked columns with their reduction; `cell_range_mv` = bucket max of cell maxima − min of cell minima (not simultaneous; for spread use `health_report` or `history_rows` `spread_hi_mv`); gaps stay `null` (called with bridging off: no carried values); `raw_from_t`; **no events** (use `events`) | `points × series ≤ 20 000`; packs ≤ 16 | `query::series` with a new `bridge: bool` parameter (UI keeps `true`) |
| `daily_summary` | `installation`, `from`, `to`, `packs?`, `cursor?` | per pack and local day (actual boundaries): `ah_charged`, `ah_discharged` from raw rows only (signed current integrated per interval between consecutive raw rows of one session, split at day boundaries, an interval > 3 × the session's median interval or across sessions is not integrated, a sign change inside an interval splits it at the linear zero crossing); `ah_net_minute_est` from minute rows (mean current × covered seconds, net only, marked estimate); `coverage_raw_pct`, `coverage_minute_pct` of the actual day length within the requested bounds; `remaining_ah_max`, `soc_max_pct`, `soc_min_pct` (minute rows: of means, labelled), `cycles_end` | pages of ≤ 31 days × 4 packs | new query |
| `history_rows` | `installation`, `pack`, `from`, `to`, `limit?` (100), `cursor?` | stored rows: raw or minute (`n`, `spread_lo/hi_mv`, `i_lo/hi_a`, `resolution`), `cells_mv[]` (unsigned), `temps_c[]` (signed tenths → °C), balancing cells | `limit` ≤ 300; range ≤ 2 days | new query |
| `events` | `installation`, `from`, `to`, `packs?`, `severity?`, `limit?` (200), `cursor?`, `lang?` | `pack`, `key` (catalog or `unknown`), `severity` (enum), `start_t`, `end_t` (null = open), `duration_s`, `help_id`, `title` (title line of the help page, `lang?` en/de) | `limit` ≤ 1000 | new query, keyset on (`start`, `id`) |
| `health_report` | `installation`, `from`, `to` (default last 30 local days), `packs?`, `pairs?`, `cursor?` | per page (≤ 4 packs × ≤ 60 days): per pack and day `spread_p50_mv`, `spread_p95_mv`, `spread_source` (`raw`/`minute_max`), `rest_p50_mv`, `rest_p95_mv`, `rest_minutes`, `cycles`, `temp_max_c`, `balancing_cells` (OR mask as cell numbers, labelled), `balancing_rows_pct`; per day `warmest_pack`, `pack_temp_max_spread_c`; per pack **for the whole requested period** `cycles_per_30d`, `cycles_gained`, `cycle_resets` (from a separate cycle-count query and `health::cycle_rate`); per pair and day `share_pct`, `samples`, `minutes`, `equalizing`, `marked`; `spread_from_t`, `raw_from_t`, `day_bounds`, rules (`rest_below_a: 2`, raw-sample rest rule as in `health.rs`, pair thresholds). No `temp_slots` | ≤ 366 days | `query::health::report` gains a `packs` filter; days per page via `local_days`; pairs from the store (parsed like `pairs.ts` `parsePairs`); none stored → none, said in the result |
| `cell_analysis` | `installation`, `pack`, `from`, `to` | per cell deviation at top and bottom of charge, balancing periods (as the Cells view), devices as `Device <n>` | ≤ 31 days, one pack | `cell_analysis::analyse`, `balancer::timeline`, `Devices::parse` of the stored devices, UI default slices |
| `parameter_snapshots` | `installation`, `address?`, `limit?` (20), `cursor?` | `id`, `address`, `t`, `kind` (enum), `board` (enum), `switches_unconfirmed` for the newest per place | `limit` ≤ 100; keyset on `id` | `Reader` bounded query |
| `parameter_snapshot` | `id`, `installation`, `compare_to?`, `compare_installation?` (default: the same installation); `id` and `compare_to` are opaque references, valid only in this server process and scope | decoded parameters (`key`, `value`, `unit`, raw) via `openbms_proto::params`, no device name; `switches_unconfirmed`; function switches as group / bit / state (with `compare_to`: before / after, also cleared bits). Names from `switch_bits.json` (generated from `tools/param_help.py`, shared with `params.ts`) for every bit except Group0 bits 3–7, which are returned raw with `meaning: "firmware_dependent"` and a help id (their polarity and meaning depend on the firmware the block was read under, decided in the UI from stored proof; the MCP server makes no capability decision) | one or two, both in scope | `Reader` + proto decoding |
| `bms_history` | `installation`, `pack`, `limit?` (100), `cursor?` | per pack `count`, `newest_read_t`; records decoded with `openbms_proto::memory::record_from_raw`: event (enum), values, the board's clock fields as stored (`clock: {y,m,d,h,mi,s}`, `clock_valid`, no invented instant, no offset), `read_t` (when the app read it) | `limit` ≤ 500; keyset on `id` | `Reader` bounded query |
| `firmware_logs` | `installation`, `limit?` (20), `cursor?` | `address`, `t`, `kind`, `release` (known release names or `unknown`), `result` (enum) | `limit` ≤ 100; keyset on (`at`, `id`) | `Reader` bounded query |
| `cell_datasheet` | `id?`, `query?` | bundled models (catalog strings) and user models (`User model <n>`, numeric fields only): capacity, voltage limits, rates with basis, charge derating table, provenance flags | ≤ 20; restricted scope: referenced user models only | `cells.json`, `cells.user.json` |
| `help_topic` | `id`, `lang?` | one generated help page | one | compiled in |
| `sql_schema` (expert) | none | the manifest: views, columns, storage type, unit and scaling, helper functions, enum tables (alarm ids → keys, severity ids) | one | manifest |
| `sql_query` (expert) | `sql`, `installation`, `params?` (≤ 16 numbers), `max_rows?` (100) | `columns`, `rows` (numbers and null only), `truncated` | see below | manifest |

Left out against r1: `diagnosis` (a working state of the Diagnosis view), `firmware_log` (raw text with full serials and paths), resources and prompts.

### `sql_query` (expert option)

Only with `sql: true` and scope `"all"`. It covers the recording only, because the recording is numeric. One **manifest** (`openbms_read::sql::MANIFEST`, compiled in) drives the views, the authorizer and `sql_schema`.

**Views, created in the trusted setup before `query_only`.** The temp schema is in memory; nothing is written to a file.

- `v_pack(site, pack, t, n, current_ma, soc_permille, voltage_10mv, remaining_10mah, cycles, cell_max_mv, cell_min_mv, temp_max_dc, temp_min_dc, ambient_dc, mosfet_dc, spread_lo_mv, spread_hi_mv, i_lo_ma, i_hi_ma, balancing, bal_rows, bal_n, raw, cells, temps)`. The scaling here is to be checked against `insert_pack` when implementing, and the manifest is the place to correct it.
- `v_system(site, t, n, current_ma, soc_permille, voltage_10mv, ccl_ma, dcl_ma, cvl_10mv, cell_max_mv, cell_min_mv)`.
- `v_events(site, id, pack, alarm_id, severity_id, start, end)`.
- `v_sessions(site, id, first, last)`.

Every numeric column is `CAST(… AS INTEGER)`, so a stray text value becomes a number before any expression sees it. `raw` is `RAW_SQL`. `alarm_id` and `severity_id` map the text keys to integers through the compiled catalogs (unknown = -1). `site` is the integer site id; the text `sites.site` and `sessions.site/source/bus` are not in any view.

**Authorizer**, installed after the setup and active from prepare through execution:

- It allows `SQLITE_SELECT`, `SQLITE_RECURSIVE`, and `SQLITE_READ` on the four temp views' columns.
- `SQLITE_READ` on base tables is allowed only when the callback's fourth argument (the view being expanded) is one of the four views. Base columns read that way must be in the manifest for that view.
- A table-level read with an empty column name, as used for `count(*)`, is allowed only for the views.
- Missing context is denied.
- `SQLITE_FUNCTION` is allowed for an allow list: `count`, `sum`, `total`, `avg`, `min`, `max`, `abs`, `round`, `coalesce`, `ifnull`, `nullif`, `iif`, `unixepoch`, `julianday`, plus the helpers `cell_mv(cells, i)` (unsigned), `temp_dc(temps, i)` (signed), `cell_count(cells)` and `bal(balancing, i)`.
- Everything else is denied: other tables, every `PRAGMA`, `ATTACH`, writes, every text function such as `substr`, `hex`, `length`, `printf`, `char` or `like`.

**Statement checks:**

- SQL ≤ 4 KB, a single statement (non-empty tail rejected), starting with `SELECT` or `WITH` after comments, and `sqlite3_stmt_readonly`.
- Connection limits through `rusqlite` `limits`: `SQL_LENGTH` 4096, `COLUMN` 32, `EXPR_DEPTH` 50, `COMPOUND_SELECT` 4, `VARIABLE_NUMBER` 16, `FUNCTION_ARG` 4, `LENGTH` 1 MB.
- Results: only INTEGER, REAL and NULL values. Any text or blob value rejects the whole result (`sql_rejected`, fixed message, no statement echo).

**Scope:** the server binds `:site` from `installation`. Since free SQL could still read other sites, the tool requires scope `"all"`.

**Limits:** `max_rows` ≤ 1000, 10 s deadline, memory as above, 80 KB and 20 000 values.

Text never enters a view, text functions are denied and results are numeric. So private text (device names, file names, endpoint texts, user names) cannot reach the result, directly or encoded. Serial columns are not in the recording at all. New columns of a future migration are invisible until the manifest lists them; a test checks that every manifest column exists, and that a fixture column added outside the manifest stays unreadable.

## Configuration and UX

**App section "KI-Zugriff (MCP)" / "AI access (MCP)"** in the settings area next to the data folder:

- Switches: "allow access" (off by default), "full serial numbers" (off), "SQL queries (expert, recording only)" (off, disabled under a restricted scope).
- Scope: all installations, or chosen ones.
- The label → name mapping, and the client snippet with the executable path filled in at runtime.
- The switches are actions in `locks.ts` with tests: hidden in the demo; the SQL switch locked with a reason under a restricted scope.
- Strings in `i18n.ts` in both languages, and an `InfoIcon` for the help topic `mcp`.

**Snippet and check.**

- On macOS the snippet is refused with "move the app to Applications first" when `current_exe()` lies under `/AppTranslocation/` or `/Volumes/`. Once the app has been opened, Gatekeeper does not block a client from starting `Contents/MacOS/openbms-monitor`.
- The "Check" button spawns `current_exe() --mcp --check` with piped stdin, stdout and stderr. `--check` speaks real MCP framing to itself: a versioned `server/discover`, then `tools/call guide` and `live_state`. It reports data root, layouts, policy and live endpoint as codes, and the app shows them. That tests the client's exact path on both platforms, including the Windows GUI-subsystem build that has no console in a terminal.

Client, Claude Code (`.mcp.json` or `claude mcp add`) and Claude Desktop (`claude_desktop_config.json`):

```json
{
  "mcpServers": {
    "openbms": {
      "command": "<path to the OpenBMS Monitor executable>",
      "args": ["--mcp"]
    }
  }
}
```

**Docs:**

- Help topic `mcp` (DE/EN) in `tools/gen_help.py`. It covers what the server does, that it only reads, what goes to the LLM provider, neutral labels, the switches and scope, client setup, restarting the client after updates, Windows updates with a client attached, and typical questions.
- README section "LLM access (MCP)".
- A `CHANGELOG.md` line under `## Unreleased`.
- `AGENTS.md` layout entries for `crates/openbms-read` and `ai_live.rs`.

## Test plan

All with synthetic data. Fixtures are built by the app's writers (`History`, `Store`) in app-crate tests, and by a test-only fixture builder in `openbms-read`. Every fixture includes:

- a legacy installation named after an endpoint text, plus a ` (Import 2)` variant;
- private strings in every text field: device name bytes, `logs.file`, group names, devices JSON, diagnosis, notifications, `sessions.bus/source`, `events.key`;
- a dummy secret in `mqtt.json`;
- serials of 3, 4 and 12 characters.

1. **Boundary (process level).** Run startup, `--check`, every tool with typical and edge arguments, a bad layout and shutdown under file-system tracing: `fs_usage` on macOS in a manual or CI-optional job; on all platforms a test VFS shim registered by the test harness that logs opens, writes, renames and deletes. Check:
   - only allow-listed files are opened;
   - the main database files are opened read-only and get no writes;
   - only `-wal`/`-shm` creation is allowed;
   - no directory is created;
   - no connection attempt other than the live endpoint (a test hook counts socket and pipe opens).
2. **Dependencies.** `openbms-read`'s direct dependencies are on the allow list (`cargo metadata` test). The source scan of `crates/openbms-read` and `ai_live.rs` is kept as a regression aid (no `println!`/`print!`; `ai_live.rs` without `AppState`, `crate::{control, bms_memory, firmware, ccl, maint}`).
3. **SQLite flags.** Main-file write refusals (`INSERT`, `VACUUM`, checkpoint, journal mode) are tested with `READ_ONLY` alone. That `query_only` alone permits `ATTACH` and the checkpoint pragma is tested too, to document why `READ_ONLY` is the guarantee. SQL-policy refusals are tested separately.
4. **Snapshots and layout.**
   - The layout check runs inside the read transaction.
   - Compaction, `empty_file` and a start-up migration run concurrently in a writer thread. Results are either from one snapshot or `busy`, never mixed.
   - `meta.migration` ± 1, `user_version` 2, a missing `meta` table and a hot journal map to their codes, with files untouched.
5. **Deadlines and admission.**
   - A cancelled long read releases its permit only after the worker dropped the connection.
   - Lock contention on maintenance: the next GUI commit waits ≤ 2 s.
   - The queue is full at 2 + 4.
   - The hard heap limit holds against a large `GROUP BY`.
6. **Scope and revocation.**
   - Excluded and unknown ids get the same error.
   - `compare_to` with an excluded owner is refused.
   - An empty restricted list allows nothing; a missing or invalid file means off.
   - Access switched off or the scope narrowed during a 60 s call discards the result.
   - A cursor continued after the scope narrowed is refused.
   - A deleted installation loses its grant and is not re-granted by import or merge.
   - The expert tools are hidden and refused under a restricted scope.
7. **Privacy.**
   - No output on stdout or stderr, success or failure, contains the data root, any fixture endpoint text, the private strings, the `mqtt.json` secret, or a serial beyond its mask without `full_serials`.
   - Neutral labels are stable across calls.
8. **SQL.** Two statements, `PRAGMA`, `ATTACH`, a base table read directly, `count(*)` on a base table, a text function, a text or blob result, an excluded column through `*`, a join, an alias and a CTE are all rejected. A numeric `WITH … SELECT` is accepted. Row, time, size and limit checks. A new fixture column outside the manifest is unreadable. Private text in a numeric column comes back as its cast number, never as text.
9. **Numbers.**
   - Parity of `history_series` (with bridging on), `health_report` and `cell_analysis` with the app commands, after rounding.
   - `daily_summary`: a sign reversal inside an interval, one partial minute, a DST day, a gap, a session boundary, and minute-only days (net estimate only).
   - `RAW_SQL` used everywhere; signed temperature blobs; `bms_history` with an unset board clock.
10. **Pagination.** Multi-page results with tied times; a growing archive between pages (high-water mark); a single pack over a year in `health_report` and `daily_summary`; one item too large gives `range_too_large`.
11. **Live.**
    - The raw endpoint returns only sanitized, scoped data.
    - A late reply of bank A after the switch to B is dropped.
    - A foreign bank or „Nur ansehen“ under a restricted scope is suppressed.
    - A silent address shows as `waiting`; a status-only failure gives `alarm_coverage: "unknown"`; a paused poll makes freshness expire; a delayed MQTT source clock does not affect `age_s`.
    - A stalled socket reader while polling continues does not delay the poll thread (a fake poller measures).
    - A snapshot request never changes the fake poller's request count.
    - Endpoint: two simultaneous GUI starts, a stale socket, a long home path, a slow client, listener shutdown, a peer of another uid (macOS, simulated by the check function), and the server-SID check (Windows).
12. **Protocol.**
    - The legacy handshake including `notifications/initialized`.
    - 2026-07-28 `server/discover` and direct `tools/list`/`tools/call`.
    - `isError` results with codes validate against the error schema and successes against `outputSchema`; `content[0].text` parses to `structuredContent`.
    - `tools/list_changed` after a policy change; a hidden tool called from a cached list is refused.
    - A `tools/list` snapshot is checked into the repo.
13. **Platforms** (manual, release builds, recorded in the implementation PR):
    - macOS installed app: client start, `--check`, translocation refusal.
    - Windows x64 and ARM64: inherited stdin, stdout and stderr pipes, discovery, one call, EOF ends the process, no window appears, and a passive update with a client attached (a blocked replacement shows the "close MCP clients" message).
14. **Help.** The `mcp` topic passes the generator checks, and `IDENTIFIER` equals `tauri.conf.json`.

## Rejected alternatives

- **HTTP or streamable HTTP inside the GUI app with a token.** A TCP port is reachable by local processes and browsers, the app must run, and the server would share a process with the bus code and the writers.
- **A separately shipped MCP binary.** It would need its own artifacts, would have to match the layout of the installed app, and on Windows would be locked during updates without being matched by the installer. The reader crate gives the same dependency separation inside the one executable.
- **Source scans as the main guarantee.** Calls through shared helpers slip past them; the crate boundary and the process-level tests replace them.
- **SQL with a deny list, or SQL on `maintenance.sqlite`.** A deny list cannot cover free text hidden in blobs and settings; the positive numeric manifest can.
- **The authorizer on every connection.** It is redundant for compiled-in SQL; only `sql_query` uses it.
- **A live JSON file**, or redaction in the MCP process. A file stores „Nur ansehen“ data and writes every poll. Redacting on the consumer side leaves the raw endpoint unredacted for any other local reader.
- **A promised automatic exit after an update.** It cannot be guaranteed with blocking stdin; clients are told to restart instead.
- **Static Group0 names.** Their meaning depends on the firmware; they are returned raw and marked as firmware-dependent.

## Open questions

None blocking. To confirm while implementing:
- the column scaling in `insert_pack` (manifest and units);
- the NSIS updater's behaviour with an attached client on Windows.

## Implementation tasks

Each task ends with its tests green. `cargo clippy --workspace -D warnings`, `npm test` and `python3 tools/gen_help.py` with no diff, as in CI.

1. **Reader crate skeleton.** `crates/openbms-read/Cargo.toml` (allowed dependencies only), workspace member, a dependency allow-list test.
2. **Move the read side.**
   - `app/src-tauri/src/{health,cell_analysis,balancer}.rs` move to `crates/openbms-read/src/query/`, together with the read part of `history.rs` (`series`, `Grid`, `Col`, `unblob_u16`, `site_packs`, the span query, `RAW_SQL`).
   - The app re-exports them, and its commands and tests keep working. Add `bridge: bool` to `series` (UI `true`) and a `packs` filter to `health::report`.
   - `schema.rs` holds `HISTORY_MIGRATIONS` and `MAINT_USER_VERSION`, with app tests that they match the writers.
3. **`db.rs`.** `open(file, deadline) -> ReadTxn` with flags, busy cap, `temp_store`, a transaction with the layout check first, then `query_only`, an interrupt handle and a progress handler; error mapping to codes. Tests: flags, layout cases, hot journal, the WAL/SHM exception.
4. **`store.rs`.** `Reader` with narrow, bounded keyset queries:
   - `installations(scope)`, `owner_of_snapshot(id)`;
   - `overview(inst)`, `layout(inst)`, `devices(inst)`, `cell_types(inst)`;
   - `snapshots(inst, address, after, limit)`, `snapshot(inst, id)`;
   - `archive(inst, pack, after, limit)`, `logs(inst, after, limit)`.

   Tests: no prohibited column is selected (a test parses the SQL against a column allow list).
5. **`policy.rs`.** Parsing and validation of `ai-access.json`, scope resolution, revocation check before publishing. App side: atomic write, removing a grant on delete, no grant transfer on merge or import. Tests from plan item 6.
6. **`sanitize.rs`.** `serial_out`, labels, enum mapping (alarm catalog generated from the help ids, severity, log kind and result, release names from `openbms-flash` `known.rs` names copied as a generated list, not a dependency), the fixed error vocabulary for both streams. Tests from plan item 7.
7. **Admission and deadlines** (`mcp/run.rs`). A semaphore of 2, a queue of 4, an absolute deadline, cancellation mapped to interrupt, the permit held until the connection drops, the hard heap limit. Tests from plan item 5.
8. **Tools** (`mcp/tools/*.rs`), one file each, as in the table:
   - new queries: `latest_values`, `daily_summary`, `history_rows`, `events`, the cycle-period query;
   - cursors (`mcp/cursor.rs`), value and size caps, rounding;
   - `switch_bits.json` generated by `tools/param_help.py` into `app/src/generated/` and used by `params.ts` and Rust;
   - the help pages compiled in by `build.rs`.

   Tests from plan items 9 and 10.
9. **SQL** (`sql.rs`). Manifest, temp views, authorizer, helpers (`functions` feature), limits (`limits` feature), result type check, `sql_schema`. Tests from plan item 8.
10. **Protocol** (`mcp/server.rs`). rmcp server, both handshakes, `isError` results, `listChanged` on policy change, `instructions`, `--check` self-test over real framing. Tests from plan item 12 and the `tools/list` snapshot.
11. **Entry.** `main.rs` argument dispatch before `run()`; reject malformed `--mcp*`; `--data-dir` only for `test-harness`.
12. **Live producer.** `app/src-tauri/src/ai_live.rs`:
    - the `LiveCache` with generation and token;
    - writes from the poll thread (`lib.rs` where `pack` and `system` are emitted, the initial system read, roster seeding at link start), from the MQTT worker (`mqtt_source.rs`), and from bank verdict updates (`bank.rs`);
    - every link transition replaces the generation.

    Tests: the late reply, a silent address, status-only failure, the paused poll.
13. **Live endpoint.** `ai_live.rs` server for macOS (private dir, `flock`, probe and unlink, `getpeereid`) and Windows (DACL, remote rejection, a pending instance, client-side server SID check); bounded clients, bytes and timeouts; start and stop with the policy. The consumer in `openbms-read::live`. Tests from plan item 11.
14. **UI.** AI-access section (switches, scope, label mapping, snippet with translocation refusal, Check button), `locks.ts` actions with `locks.test.ts`, `i18n.ts` strings, `InfoIcon`; the update error text "close MCP clients and retry" on Windows.
15. **Docs.** Help topic `mcp` in `tools/gen_help.py`, README section, CHANGELOG line, AGENTS.md layout entries.
16. **Manual platform checks** from plan item 13, recorded in the implementation PR.

## Revision 4 (MCP extension, stage 3)

Two exclusions of this design are reversed by the extension plan (`docs/superpowers/plans/2026-12-29-mcp-extension.md`, T3.1 and T3.8):
- **Diagnosis.** The saved resistance diagnosis is exposed by `diagnosis_history`, parsed strictly like `parseDiag` (numbers only, offsets in mV, a measurement without a reference point left out, nothing else of the JSON read), bounded to 1 MiB in SQL, paged by position under a revision hash of the setting (`data_changed` when it changes between pages).
- **Notification settings.** `installation_overview.notifications` gives the switch and the two thresholds as the app reads them (≤ 4 KiB, clamped, an unreadable setting off), and `live_state.notifications` whether they can fire for the connection, from the same bank rules as the settings view. Notification texts, the installation's name and the delivery history are never exposed.
