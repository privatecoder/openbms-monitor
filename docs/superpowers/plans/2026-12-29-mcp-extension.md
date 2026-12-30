# MCP extension: firmware, live status, cached diagnostics, stored context

Status: plan revision 2, not started. Design reference: `docs/superpowers/specs/2026-12-29-mcp-server-design.md` (revision 3, implemented in 0.4.7-beta).

Inputs:
- the gap analyses `.orch/review-agent-mcp-gap.md` and `.orch/reviewer-codex-mcp-gap.md`;
- the review of revision 1, `.orch/reviewer-codex-mcpplan.md` (4 blocking, 7 high, 6 other), all applied.

User decisions:
- implement every gap, stages 1–4, including history migration step 5;
- expose the CAN protocol only through a Rust mirror of `calibration.ts` `protocolOf` (fixed codes and labels, never the raw string).

Where a correction would add much machinery, this plan takes the simplest design that keeps the guarantee and says so ("Simplest:").

## Binding constraints

- **Read only.** No MCP path writes an app database or talks to a BMS. The MCP side never causes a bus request, an MQTT subscription or a device read. New live data comes only from copies made by the app's existing producers: the poll thread, the MQTT worker, and the backend commands the user starts. A producer spy test (fake poller, fake feed, fake command layer) proves that zero bus, subscription or device operations happen for the snapshot and for every diagnostic section (T2.1, T2.2).
- **Sanitized.** No free text reaches the client:
  - none of: device names (0x51 bytes 0–9, parameter bytes 159–168), the raw CAN protocol string, endpoints, file names, broker data, boot tokens, error strings, notes;
  - versions only from the compiled catalog or strict numeric formats;
  - build ids only when the full tuple is catalogued;
  - enums from fixed lists, everything else `unknown`.
- **Serials.** They stay masked through `sanitize::serial_out`. The live side never carries a serial, only board enums. Stored tools resolve board relations by board row id and full serial or alias inside the reader, never by a masked suffix. Re-masking follows the existing rule at publication (`mcp/run.rs`): `full_serials` switched on → off during a call re-masks, off → on never unmasks.
- **Scope.** The installation is bound in every query. It is checked at admission and again before publishing (`Out::of(value, insts)`). Every live result, snapshot or section, keeps the full live header (`app_version`, `protocol`, `live`, `generation`, `installation`, `installation_label`, `bank`). It sets `Out.live = true`, so `live::visible` runs again under the policy at publication. The app applies the scope before any address or section lookup. A hidden answer is the existing `hidden()` body, whatever address or section was asked, so it gives away nothing about existence.
- **Budgets.** At most 80 KiB and 20 000 numbers per tool result (`mcp/out.rs`, `mcp/run.rs`), and 256 KiB per live transport response. Stored JSON and blob bytes are bounded in SQL (`length(x) <= ?`) before allocation and decoding. List queries are capped before rows are materialized. Lists that grow get sealed cursors bound to every filter (incl. `temp_slots`, `section`, `device`).
- **No capability decisions in the MCP server.** The app's own decisions are copied. Raw firmware-dependent bits stay raw.
- **EMU1101-EXT gate (AGENTS.md).** Before a task marked **[EXT]**, fetch the capability matrix and the build lists from `privatecoder/seplos-emu1101-docs` (`main`) and compare them as AGENTS.md describes. The last check was 2026-12-29 with no difference; repeat it when the task starts on a later day. On any difference, stop and ask the user.
- **User databases** change only by numbered migrations (`migrate.rs`). Each step runs in one transaction after a `.bak-<n>` copy, is idempotent and keeps every row. The fresh `SCHEMA` and the numbered step change together. `schema.rs` counts and `fixture.rs` follow. A step is frozen only once it is complete and its release ships.
- **`ai_live.rs`** keeps its rule: no `AppState`, no `crate::{control, bms_memory, firmware, ccl, maint}`. Producers pass `openbms_proto` / `openbms_read::live` values.

## Definition of done for every task

1. Run `UPDATE_TOOLS_LIST=1 cargo test -p openbms-read --features test-harness` once, for intended inventory changes only. Then run the clean verification:
   - `cargo test --workspace`
   - `cargo test -p openbms-read --features test-harness`
   - `cargo clippy --workspace -- -D warnings`
   - `npm test`
   - `python3 tools/gen_help.py` and `python3 -m unittest discover -s tools`, with no diff
2. The size harness (T1.2) passes for every tool the task touched, at its worst case.
3. `mcp/guide.md` and the `mcp` help topic (DE/EN, `tools/gen_help.py`) name the addition. There is one generic `CHANGELOG.md` line under `## Unreleased`. A task that reverses a design decision (diagnosis, notification settings) adds a "Revision 4" note to the design spec.
4. The privacy process test (`tests/process.rs`) covers the new output: fixture private strings, endpoints and full serials appear on neither stream.
5. Codex review loop as usual (after three open rounds Codex fixes, Claude reviews).
6. Commit and push only when the user has authorized it: explicit paths, `tools/check_all.sh` before any push, one push at the end of a work block.

## Where each value lives today and what changes

Legend: **S** = stored, **M** = backend memory, **U** = transient in the UI, **–** = nowhere.

| Value | Today | Decision |
|---|---|---|
| 0x51 OEM version | M/U: `scan` result, `FirmwareDone.before/after`, MQTT `MetaPack.device` | Live copy (T1.6). Persisted per board in `firmware_seen` (maint step 16, T1.8/T1.9) |
| CAN protocol (0x51 bytes 12–31; 0xA6 read-back) | M/U | Only as `{code 1..6, label}` from a Rust mirror of `protocolOf` (T1.4). 7 MUST, other numbers, unmatched or embellished text → `unknown`. Live and stored (step 16 columns) |
| Device name | S/M/U | Never |
| Pack EXT identity 64/03 | M: bank `live` map, `PackProbeView`; MQTT `MetaPack.identity`. S indirectly: `param_snapshots.patch` | Live copy (T1.6). Persisted per board in `firmware_seen`, typed columns (T1.9) |
| Master profile, marker, slaves, gates | M: bank `profile`, `MarkerView`. S: `master_read`, `maint_expected` | Stored → `firmware_state` (T1.11). Live copy (T2.5) |
| Version proof | S: `patch_proof` | Expose (T1.11). User proof → enum `ext_min_1.5.4` |
| Firmware a block was read under | S: `param_snapshots.patch` | `read_under` (T1.12) |
| Hard stop seen | S: `hard_stop_seen` | Expose (T1.11). Live context (T2.6) |
| Bootloader pending | S: `bootloader_pending`, global per endpoint, also bench attempts | **New nullable owner** `installation`, written at creation for installation-bound flashes only (step 16). Legacy, bench and recovery rows stay unowned and invisible (T1.8, T1.10) |
| Status, telemetry and system extras | M: whole in `Generation` | Format only (T1.3) |
| Recorder state | M: `Recorder::status` | Live copy (T1.13) |
| Recording targets, extrema, sessions | S: `history.meta`, `pack`, `system`, `sessions`, `events` | Expose (T1.13–T1.15) |
| Full detection read, SOC snapshot | U: command results | Live copy, typed (T2.3) |
| CCL decrease step | U: `ccl_step_read` / write read-back; MQTT `MetaPack.ccl` | Independent address-0 section (T2.4) |
| Access decisions | U: `access_view` result | Live copy of the app's decisions (T2.7) |
| Memory 64/04, calibration 64/05, SOC store 64/06, clock 0x4D | U: command results | Live copies (T2.8–T2.10) |
| Group0/7 of this link's last parameter read | M/U | Live copy (T2.6) |
| Resistance diagnosis | S: `diagnosis.data` | Expose, parsed strictly (T3.1); reverses the design exclusion |
| Device revisions and assignments | S: `devices.data` | Expose (T3.2) |
| Post-flash outcome, series stop | M: `FirmwareDone`, `PINNED`, series lock; U: `flashRun.ts` | **Persist backend-side**: maint step 17 `flash_outcome`, keyed by `logs.id`, installation-bound only (T3.4–T3.6) |
| Notification settings / eligibility | S: `notifications.data` / computed per call | Expose numbers (T3.8); reverses the design exclusion |
| Feed state and parameter block | M/U | Live copy of typed effects. The block is projected inside the app (T3.9, T3.10) |
| Pack selection, wiring inverter mode, link timing | S / M | Expose (T3.11) |
| Board currency, aliases, master serial time, last connect | S | Expose without serials (T3.12) |
| Bank totals, live pairs, cell limits, health flags, full-detect statements | U: TS rules | Rust ports with shared vectors (Stage 4) |
| MOSFET, limiter, heater and operating state; port voltage; full capacity; SOH; energy counters per row; system DVL and permission/fault flags; row resolution | – | History step 5 (T4.6–T4.8) |

## Shared design decisions

**D1. Live observations live apart from answering packs.** `Generation` gets `meta: BTreeMap<u8, PackMeta>` next to `packs`. `PackMeta` holds:
- `firmware: {oem, can, ext}`;
- `diag: BTreeMap<Section, Obs<Diag>>`;
- `groups`;
- `board: {rev, bound_rev, verdict, serial_state}`.

Metadata never adds an entry to `packs`, so `connected`, roster coverage and `all_fresh_for_comparison` are unchanged by a scan, a feed-only address or a diagnostic.

```rust
pub struct Ticket { pub link: u64, pub poll: Option<u64>, pub address: u8, pub board_rev: u64, pub seq: u64 }
pub struct Obs<T> { pub value: Result<T, FailKind>, pub ticket: Ticket, pub at: Instant, pub at_ms: i64,
                    pub build: Option<BuildTuple>, pub source: ObsSource, pub stored_seq: Option<u64> }
pub enum FailKind { Silent, Refused, Malformed, Unsupported, WriteUnverified }   // never a text
```

- **Ticket before the operation.** `Cache::ticket(link, address)` is taken *before* the existing exchange (scan address, probe, command session). Its `seq` comes from a per-generation counter.
- **Acceptance.** An observation is accepted only when `link`, `poll` (where the producer has one) and `board_rev` still equal the cache's, and its `seq` is newer than the stored one for that slot.
- **`board_rev`** increments on:
  - the first real String 2 at the address on this link;
  - a changed String 2;
  - a blank or unreadable String 2 after a real one;
  - the start of a flash of that address.
  The bank calls `Cache::board_changed(link, address)` where it invalidates today (`bank.rs` around 322–410, the `boards_read` change, `clear_live`, including the CAN master profile reset). The flash start in `firmware.rs` calls it too. A late result from the old board therefore fails acceptance, even when the new board has the same build.
- **Dropped on `board_changed`:** firmware, groups, access, every diag section and the pair window of that address. For address 0, also master, gates, CCL and system values.
- **Dropped on `identity` with another build tuple, capabilities or state** (negative or undecided after proven): every build-keyed section of the address.
- **`begin`** (new link, MQTT boot, installation switch) wipes everything.
- **`roster`** (same link) keeps `meta` for addresses that stay and drops the rest.
- **`bound_rev`** is the `board_rev` at which this link's serial read matched the place's current board (D6). Observations whose ticket predates it are live only, shown with `board_checked: false`, and never persisted.

**D2. Section status.**

| Status | Meaning |
|---|---|
| `ok` | value present |
| `not_read` | nothing read on this link and board |
| `unsupported` | capability absent, bus cannot carry it, or feed v1; with `reason` |
| `read_failed` | with `fail: silent\|refused\|malformed` |
| `stale` | superseded: a write that may have applied but whose read-back failed (`WriteUnverified`), a Group0 write since the read, or detail older than a newer lightweight read of the same board |

Every section gives `age_s` and `t`/`t_ms`; detail gets its own `detail_t_ms`. Age alone never makes a section stale. Typed failures are captured in the command *before* errors become strings. The producer distinguishes "capability absent" from "timeout" at the point where today's code decides.

**D3. Live protocol 2** (T2.1).
- Requests: one line of at most 1 KiB, `deny_unknown_fields`. Either `{"v":2,"get":"snapshot"}` or `{"v":2,"get":"pack","address":0..15,"section":"<enum>"}`.
- **Old client, new app.** For compatibility the app accepts exactly the legacy line `{"v":1,"get":"snapshot"}` and answers only `{"app_version":"<v>","protocol":2}`, with no data. The shipped v1 decoder (`live.rs` `answer`) maps that to `restart_required`. Today closing the connection would give no parseable reply, and an `error: restart_required` word would map to app-not-running in v1.
- **New client, old app.** The v1 app closes the connection on an unknown line. A v2 client maps "closed without a byte after a valid v2 request" to `restart_required`. A v2 app answers every valid request, so an empty reply can only mean a version difference.
- Both the socket and the named-pipe client and handler change (`live.rs`, `live_win.rs`, `ai_live.rs`).
- The endpoint re-reads the policy before sending, as `ai_live::response` does now, for the section answer too. The reader validates that the reply's `address` and `section` are the requested ones.

**D4. Firmware text.**
- OEM version: `"{major}.{minor:02}"`, accepted only as `^\d{1,3}\.\d{2}$`.
- Release name: only `catalog::release`.
- `catalog::BUILDS` is a compiled copy of `PATCH_BUILDS`: format, base, patch, patch_rev, build id, name, expected flags, expected read caps. An app test checks it field for field against `known.rs`.
- A build is "listed" only by the same tuple match as `openbms_flash::known` `patch_in`: format, base, patch and id.
- Output keeps the actual `image_flags`, `patch_rev` and `read_caps` separate from `catalog_flags` / `catalog_read_caps`.
- Unavailable fields stay null:
  - format 3 lacks `read_caps` and `patch_rev`;
  - base revision `FF` gives `base_rev: null`;
  - `Negative(None)` gives `state: "negative"` with every number null.
- An unlisted build gets `build_id: null` and a `build_ref` (`"unlisted-<n>"`, numbered by first appearance within one result).
- CAN protocol: `catalog::can_protocol(text) -> Option<(u8, &'static str)>`, a mirror of `protocolOf` (trimmed, case-insensitive exact match on the six wire strings, labels from `CAN_PROTOCOLS`). It is applied at every producer. The raw string never enters the cache or the store.

**D5. Size accounting** (harness T1.2). The harness runs the real `out.rs` byte and number accounting on the full tool result:
- 16 packs, 16 cells, 8 temperatures, every alarm;
- firmware, status, master, CCL, feed metadata, groups, pairs;
- every diagnostic section at its maximum;
- worst-case parameters, access matrix, outcomes and earlier boards.

It enforces 80 KiB and 20 000 numbers per result, 256 KiB on the transport, and the section caps (16 KiB; `access` and `parameters` 32 KiB). Detail that would overflow moves to bounded pages. The harness runs again in every task that adds fields.

**D6. Board binding for stored firmware.** An observation is persisted only when all of these hold:
- the link has an installation;
- its ticket's `board_rev ≥ bound_rev` (it was made after this link's own serial read matched the place's current board: String 2 equal to the board or an alias, canonical on the CAN socket);
- persistence-time revalidation passes (T1.9).

Feed observations are never stored. After a flash, the read-back is stored only when the flash has an installation (unambiguous owner) **and** the after-serial matches the current board at that place. The two conditions are checked separately (`firmware.rs` permits an after-only serial).

**D7. Vectors.** Rust is the reference for every mirrored rule. A Rust test writes `app/src/generated/mcp.vectors.json` (`UPDATE_MCP_VECTORS=1`). A vitest runs the TS original over the same inputs and compares the results. CI fails if the file is stale or either side changes alone (harness T1.1).

## Migrations

| File | Step | Task | Content |
|---|---|---|---|
| `maintenance.sqlite` | 16 `firmware_evidence` | T1.8 | (a) `firmware_seen` (one row per installation, address and board): `id, installation, address, board NOT NULL, oem_major, oem_minor, oem_at, oem_seq, oem_source, can_code, can_at, ext_state, ext_format, base_major, base_minor, base_rev, patch_major, patch_minor, patch_rev, build_id, image_flags, read_caps, ext_at, ext_seq, ext_source`, plus a unique index `(installation, address, board)`; (b) `ALTER TABLE bootloader_pending ADD COLUMN installation TEXT` (NULL for every existing row: legacy rows stay unowned) |
| `maintenance.sqlite` | 17 `flash_outcome` | T3.4 | `flash_outcome(log INTEGER PRIMARY KEY, installation TEXT NOT NULL, address INTEGER NOT NULL, log_at INTEGER NOT NULL, attempt INTEGER NOT NULL, run INTEGER, run_stop TEXT, erase_sent INTEGER NOT NULL, transfer_ok INTEGER NOT NULL, stage TEXT, pending INTEGER NOT NULL, identity TEXT NOT NULL, board TEXT NOT NULL, verdict TEXT, params TEXT, switches TEXT, charge INTEGER, soc_delta INTEGER, full_delta INTEGER, cycles_delta INTEGER, proof TEXT, recheck_at INTEGER, recheck_verdict TEXT, recheck_identity TEXT, recheck_params TEXT, recheck_switches TEXT, recheck_charge INTEGER)` |
| `history.sqlite` | 5 `pack_state_columns` | T4.6 | Additive columns (T4.6 lists their meaning). `pack`: `res, sw_n, sw_dis, sw_chg, sw_lim, sw_heat, st_n, st_dis, st_chg, st_standby, st_off, port_v, port_n, full_last, soh_last, e_chg_last, e_dis_last`. `system`: `res, dvl, dvl_n, sf_n, sf_chg_ok, sf_dis_ok, sf_fault`. Each column is added only when `pragma_table_info` lacks it. Old rows stay NULL. `meta.migration` becomes 5; `user_version` stays 1 |

Lifecycle of the new rows:

| Table | Installation deleted | Merge | Empty data folder | Installation ZIP |
|---|---|---|---|---|
| `firmware_seen` | rows deleted | rows of the source deleted | kept (evidence) | not included |
| `bootloader_pending` | owner set NULL (the record stays as global safety state, but becomes invisible) | owner moves to the target | — | — |
| `flash_outcome` | deleted in the same transaction that detaches `logs` | moves with its `logs` row | deleted with `logs` | not included |

`firmware_seen` and `flash_outcome` are local evidence of this computer, like `patch_proof`. Row-id reuse in `logs` is harmless because outcomes always go in the same transaction as their log, and every join checks `log`, `installation`, `address` and `log_at`.

Each step's tests cover:
- a fresh file against an upgraded file (identical layout, `layout_of`);
- the backup;
- rollback on a failing step;
- idempotent re-run;
- a second open at each version;
- every row kept.

---

## Stage 1: firmware per pack, live status, recording coverage (15 tasks)

### T1.1 Vector harness

`openbms-read/src/derive/vectors.rs` writes `mcp.vectors.json`. `app/src/mcp.vectors.test.ts` runs the TS functions over the same inputs. It starts with one trivial rule (`protocolOf`, used in T1.4). A CI check fails when the file is stale.

### T1.2 Size and number harness

A test helper builds worst-case inputs per tool (D5) and asserts real serialized bytes and numbers through `out.rs`. It applies to the current `live_state` and to every tool changed later. It also adds tests of oversized *input* (stored JSON, blobs) for existing parsers.

### T1.3 Live status fields (reader only)

- `packs[].values` adds:
  - `port_voltage_v`;
  - `reported_current_a` (raw; `current_a` stays effective);
  - `idle_current_ma`, `current_offset_ma`;
  - `energy_charged_kwh`, `energy_discharged_kwh`, each with `energy_*_saturated: true` when the reading is 650.0. The firmware sends 650.0 once the counter reaches 6500 kWh (`telemetry.rs`), so such a reading is ambiguous. The guide points to the full-width counters (T2.9).
- Only while `status_fresh`:
  - `operating_state` (`discharging|charging|standby|off|unknown`, from `system_status & 0x33`);
  - `switches`, read through the accessors: wire bit 0 is the discharge MOSFET, bit 1 the charge MOSFET, then limiter, heater;
  - `limits`, non-normal only, with `unknown` entries listed apart (`LimitState::Other(code)` → `{code}`): cells, cell temperatures, `ambient`, `power`, `current`, `pack_voltage`;
  - `event_bytes` (8 integers, already masked as sent in 0x44);
  - `alarms: [{key, severity, help_id}]`.
- Missing or stale status: none of these fields, `status_coverage: "unknown"`.
- `system.values` adds `state`, `alarm_words`, `pack_communication_fault`, `total_capacity_ah` and `extreme_packs`.
- Tests:
  - stale status with fresh telemetry;
  - an unknown limit code apart from normal and from missing status;
  - charge MOSFET off;
  - saturated energy;
  - the T1.2 harness.

### T1.4 Catalog: builds, versions, CAN protocol **[EXT]**

- `catalog.rs`:
  - `BUILDS` and `listed(format, base, patch, id)` (D4);
  - `oem_version`;
  - `ext_view(&ExtInfo, state, &mut BuildRefs)`;
  - `can_protocol`.
- App tests: `BUILDS` equals `PATCH_BUILDS`; vectors for all six protocol strings plus the UI rejection cases (`calibration.test.ts`: 7 MUST, 8…20, embellished text, padding).
- Tests:
  - same id with another base or patch is not listed;
  - format 3 fields are null;
  - base `FF` gives a null revision;
  - `Negative(None)`.

### T1.5 Observation lifecycle (cache only, no producers)

- D1 in `live.rs` / `ai_live.rs`: `meta`, `ticket`, acceptance, `board_changed`, `identity` invalidation, `bound_rev`, `roster` / `begin` rules.
- Scope tests run here, before any producer exists:
  - the hidden body is identical whatever is requested;
  - restricted scope hides „Nur ansehen“, foreign and unconfirmed banks;
  - narrowing between copy and send rebuilds the body.
- Tests:
  - an old poll token is dropped;
  - same-build swap: a late result after `board_changed` is dropped;
  - blank String 2, then the returning board;
  - a pre-serial scan stays `board_checked: false`;
  - a foreign address in `meta` does not change `connected`, roster or freshness;
  - a late write read-back with an older `seq` is dropped;
  - address-0 `board_changed` drops master, CCL and system.

### T1.6 Live firmware producers **[EXT]**

- Tickets are taken before the exchange:
  - `lib.rs` `scan`: per address, before `c.scan([a])`;
  - `profile::probe_pack_on` and the CAN master profile read;
  - after-flash reads.
- Producers on acceptance:
  - `Cache::device` (OEM numbers, plus a CAN code through `can_protocol`);
  - `Cache::identity` (from `set_live` / `set_profile` values, state proven|negative|undecided);
  - `board_changed` from the bank's invalidation points and the flash start;
  - the existing 0xA6 read-back (`bms_memory.rs` `set_can_protocol`) updates the CAN code.
- MQTT: `MetaPack.device` / `identity`, applied as typed effects after `NewBoot` with the resulting generation (T3.9 builds the general path; here only these two effects).
- Tests:
  - every producer uses a ticket taken before its exchange;
  - the producer spy (no extra exchange);
  - a feed identity after boot lands in the new generation.

### T1.7 `live_state.packs[]`/`meta` firmware output

Each meta address is emitted in a `firmware` list next to `packs`:

```
{address, oem: {version, age_s, t_ms, source: scan|flash|feed} | null,
 can_protocol: {code, label, age_s} | {code: null, label: "unknown"} | null,
 ext: {<D4 fields>, state, age_s, t_ms, source: pack_probe|master_profile|feed} | null,
 board_checked}
```

Tests: a mixed bank (listed, unlisted, negative with numbers, `Negative(None)`, OEM only); privacy (no device name, raw CAN text or unlisted id); the T1.2 harness.

### T1.8 Maintenance migration 16

- Steps:
  - step 16 (table above);
  - the fresh `SCHEMA` takes the same layout;
  - `schema.rs` `MAINT_USER_VERSION = 16`;
  - `fixture.rs`;
  - the delete, merge and empty-data lists (lifecycle table).
- Pending owner: `add_pending_with` gains `installation: Option<&str>`, written in the pending transaction (`firmware.rs` flash start). The recovery path (`firmware.rs` around 1224) and bench flashes pass `None`. `delete_installation` sets the owner NULL; merge moves it to the target.
- Tests:
  - the migration tests listed above;
  - legacy pending rows stay NULL;
  - installation delete clears the owner, merge moves it;
  - bench/recovery unowned.

### T1.9 Persistence writer **[EXT]**

- `maint::firmware_flush(state, gen)` is triggered by every accepted firmware observation and by the bank's confirmation of a board (`board_seen` / `bank_confirm`). It does not depend on `ai_live_refresh` or on MCP being on: the cache is always written.
- Order:
  1. copy candidates under the cache lock, in the established lock order (bank → cache);
  2. release every guard;
  3. open one store transaction that revalidates the installation, the current board id, the confirmation and (CAN) the canonical status;
  4. upsert each half with `WHERE excluded.oem_seq > oem_seq` (or `ext_seq`), using the observation time as the tie-break;
  5. after commit, `Cache::stored(link, address, half, seq)` acknowledges exactly that seq.
- The BMS is never read again.
- Flash: at flash start (`add_pending_with`'s `then`, next to `replace_image_evidence`) the place's current-board `firmware_seen` row is deleted, so neither an old EXT nor an old negative can return through a half-upsert. After the flash, only what was read back is written (OEM, and EXT only when it answered), under D6's two conditions.
- Tests:
  - a late probe with no later refresh is still persisted;
  - an older observation persisted after a newer one changes nothing;
  - a board swapped between copy and transaction gives no write;
  - a flash with only an OEM read-back leaves no EXT;
  - a failed transfer;
  - a store error leaves `stored_seq` unchanged.

### T1.10 Reader queries for firmware evidence

- `store.rs`, each with SQL length bounds:
  - `Q_MASTER_READ` (`data` ≤ 16 KiB);
  - `Q_PATCH_PROOF`, `Q_HARD_STOP`, `Q_EXPECTED`;
  - `Q_FIRMWARE_SEEN`;
  - `Q_SNAPSHOT_PATCH` (`patch` ≤ 4 KiB);
  - `Q_PENDING`: `SELECT pack, release, since, cleared, how, bms_serial FROM bootloader_pending WHERE installation = ?1 AND cleared IS NULL`. Owner bound; no endpoint is read at all, which removes the link-ownership problem.
- The column allow-list test forbids `bootloader_pending.endpoint` and `installation_links.*` in every reader query.
- Pending applicability, checked in the reader: the record is shown only when `bms_serial` is NULL or matches a board of the installation at that address (board id or alias). A contradiction hides it. `release` goes through the catalog; `how` is allow-listed (`flashed|preflight|answered|confirmed`).
- Strict parsers:
  - `MasterView` per its writer (`maint.rs`): `version` and `patch` through the catalog / numeric `^\d+\.\d+(\.\d+)?$`, `base` as numbers, the build through the tuple match, `marker` enum, `slaves` u8, `polling` enum. The retained `marker_on` stays separate from `marker`. Everything else is dropped.
  - `PackPatch`.
- `maint_expected`: only when `master_board` equals the current master board (mirror of `expected_slaves`).
- Tests:
  - every pending projection restriction;
  - a reassigned gateway (A's record never visible to B);
  - absent serial;
  - bench;
  - a shared endpoint;
  - cleared;
  - policy narrowing in all four consumers (T1.11, T3.6, T3.7, live);
  - oversized and malformed JSON;
  - private strings inside `master_read.data`.

### T1.11 Tool `firmware_state` **[EXT]**

- Input `installation`. Class Small. At most 16 places; `earlier_boards` ≤ 4 per place, with `earlier_boards_more: bool`.
- Per place, every evidence kind is resolved to the **current board** by board id or full serial/alias. Evidence of a previous or unclear board goes only into `earlier_boards` or gets `board: "previous"|"unclear"`. Each item keeps its own time and an explicit `unknown` where it is unverified:
  - `observed` (from `firmware_seen`);
  - `can_protocol`;
  - `parameter_read`;
  - `proof`;
  - `hard_stop_seen` (positive only);
  - `bootloader_pending`;
  - `flash_logs: {last_release, last_result, t}`. Logs, successful transfers included, are never promoted to running firmware.
- `summary`: `{release|oem_version|null, basis: observed|parameter_read|proof|none, t}` with `profile.rs` precedence (a negative observation overrides a stored proof). Never `flash_log`.
- `conflicts`: an enum list, e.g. `observed_vs_proof`, `flash_log_vs_observed`, `parameter_read_vs_observed`.
- `master`: `{kind, release, marker, marker_retained: bool, slaves, polling, t}` plus `expected_slaves`.
- `help_id: "topic.firmwareProfile"`.
- Tests:
  - two boards with identical suffixes;
  - a mismatched tuple;
  - a changed board;
  - a failed transfer (log only, no change of summary);
  - a later flash without EXT read-back;
  - a negative without numbers;
  - scope narrowed before publish;
  - the T1.2 harness.

### T1.12 `read_under` on parameter snapshots

`read_under: {source, role, release, patch_version, image_flags, read_caps, t} | null` on list items and on both compare sides. Group0 bits 3–7 stay raw. Tests: no patch; an old `PackPatch` without flags; oversized `patch`.

### T1.13 Recording coverage

- `installation_overview.recording`:
  - `{enabled, packs, system, interval_s, keep_full_days, keep_minutes_days}` from this installation's effective target only;
  - `extrema: {packs: [{pack, first_t, last_t}], system: {first_t, last_t}}`, primary-key MIN/MAX only.
- Counts (sessions, last event time) move to `recording_sessions` (T1.15, Scan class), because `events` and `sessions` have no index for a cheap per-site extreme.
- Live: `Cache::recording(link, view)` is refreshed on row writes **and** on target change, hold/release, recorder start and stop, and disconnect (`history.rs` `Recorder` around 432–511). It is published only when `last_site == gen.installation` and `recorder_gen` matches.
- Tests: `packs: []`; master-only; another installation's recorder; hold, then release; disconnect clears.

### T1.14 Missing series fields

- `history_series.metrics` adds `remaining_ah` (mean), `ambient_c` / `mosfet_c` (max) and `cycles` (max), as actual reductions in `query/series.rs`.
- The existing `system` opt-in keeps its six default series. A new `system_metrics?` adds `ccl_a`, `dcl_a`, `cvl_v`, `cell_max_v`, `cell_min_v` beyond the defaults, never replacing them.
- The value budget counts the axis, cells, pack metrics and system metrics.
- `latest_values.system` adds cell extremes.
- Tests: UI parity of a new metric, the full budget, default unchanged.

### T1.15 `system_rows` and `recording_sessions`

- `system_rows(installation, from, to ≤ 2 days, limit 100 ≤ 300, cursor)`.
- `recording_sessions(installation, from, to, limit 100 ≤ 100, cursor)` returns `{first_t, last_t, bus, source, sessions_total?}`.
  - `bus`: `pack` → `rs485`, `can`, `mqtt`, empty → null, else `unknown`.
  - `source`: literal `live` with a bus → `live`; an empty bus (an import; the filename is never read into Rust strings that leave the query) → `import`, also for an import file literally named `live` or with an empty name; anything else → `unknown`. Classified by writer combinations; there are no filename prefixes.
  - The first page carries `sessions_total` and `last_event_t` (bounded scan, Scan class).
- Tests: import names `live`, empty and arbitrary; cursors after narrowing; the high-water mark.

---

## Stage 2: cached on-demand diagnostics, no new bus requests (10 tasks)

### T2.1 Live protocol 2 transport

- D3 in both platform clients and handlers, without sections. The scope check runs before any lookup, the policy is re-read before sending, the header is complete, and the reply is validated.
- Tests:
  - the shipped v1 decoder gets `restart_required`;
  - a v2 client against a v1 handler gets `restart_required`;
  - full → restricted policy between copy and send;
  - no link;
  - grammar refusals;
  - the producer spy on the snapshot.

### T2.2 `pack_diagnostics` and the section framework

- `Section`: `full_detection`, `soc_snapshot`, `ccl_step` (address 0 only), `access`, `memory`, `calibration`, `soc_store`, `clock`, `parameters`.
- `Cache::diag(ticket, section, Obs)` with D1/D2 acceptance.
- `live_state.firmware[].diagnostics` is an availability summary.
- Tool `pack_diagnostics(pack, section)`: class Live, `Out.live`, installation in `Out.insts`. It returns the header plus `{address, section, status, fail?, reason?, age_s, t, t_ms, detail_t_ms?, build_ref, values}`.
- The command-side helper `diag_capture(state, ticket, section, Result<T, Typed>)` converts typed failures. Commands never copy whole structs that contain serials or raw records: `FdRead.serial`, `CclRead.serial` and calibration raw pages are dropped by the conversion.
- Tests: every section answers `not_read`; the producer spy for every section; hidden answers identical across addresses; a narrowed scope.

### T2.3 Full detection and live SOC snapshot **[EXT]**

- Producers in `full_detect.rs`, with the ticket taken before the session (incl. UART1 paths):
  - `read_command` (full context: channel, policy, limits, group0, violations);
  - `snapshot_command` (a lightweight read updates only `snapshot`; detail keeps its own `detail_t_ms` and is marked `stale` once a newer same-board detail-less snapshot shows another policy);
  - the write. A successful read-back updates the reread fields only. A failed or missing verification after a set that may have applied marks `full_detection` `stale` with `WriteUnverified` (`FdSaved` exists only on success, so the producer hooks the error path before conversion).
- Values field for field from `openbms_proto::full_detect` / `soc_snapshot` with unit suffixes (as revision 1, incl. `indeterminate` below validity 30 and the evaluation-cycle rules). Missing EXT data is null.
- Feed: `unsupported`, `reason: "feed_v1"`. Help ids `topic.fullDetect` / `topic.fullDetectLive`.
- Tests: an old link; a same-board build change; a failed write read-back; a lightweight read after detail; UART1.

### T2.4 CCL decrease step **[EXT]**

- Section `ccl_step` at address 0, independent of system values (the CCL can exist without Modbus samples).
- Producers: `ccl_step_read`, the write's read-back (failure → `stale` / `WriteUnverified`), and MQTT `MetaPack.ccl` applied as a typed effect. A withdrawn CCL in the same boot clears the section. The source time is kept apart from receipt, and a view emission never refreshes the age.
- `live_state.master.ccl` gives a summary `{status, down_a, age_s}`. The default 1 is never substituted.
- Tests: CCL without system samples; feed withdrawal; a failed read; `board_changed(0)` drops it.

### T2.5 Master: profile, marker, gates **[EXT]**

- Updates only from address 0: `set_profile`, and `marker_read` / `marker_set` when `address == 0`. Marker reads at other RS485 addresses are not master facts.
- `live_state.master`:
  - `{kind, release, gates, gates_stale, profile_age_s}`;
  - separately `{marker, slaves, polling, marker_age_s, marker_source: profile|marker_read|marker_set}`;
  - `marker_retained: bool`, true only for a carried `master_read` value not read on this link.
- Tests: a slave-address marker read is ignored; a marker newer than the profile; CAN socket partial coverage; no endpoint.

### T2.6 Hard stop context **[EXT]**

- Rust rule `openbms_proto::access::hard_stop_choice` (D7 vectors against `access.ts`).
- Producers: the parameter read command (and the parameter write read-back) sets `groups` with a ticket. A failed group write marks it `stale`. The poll thread's `hard_stop_observation` sets `observed_on_link`.
- Output `{fixed_by_build, configurable, build_default, choice, group0_t_ms, effective, observed_on_link}`:
  - a fixed build: `effective` from the image flag, without Group0;
  - a configurable build: `effective` only with a Group0 read under the same build tuple, else `unknown`.
- Tests: a fixed build without groups; a configurable build inheriting; an explicit choice; a failed group write; groups before an identity change dropped; vectors.

### T2.7 Access routes **[EXT]**

- Producer: `access_view` copies `{channel, decisions, inputs: {group0_known, group7_known, proof}}`.
- The section is invalidated (`stale`) when groups, marker, proof, roster coverage or gates change for that address or the master.
- Reasons are copied as the full typed set with serde names as emitted (`firmware`, `bit`, `with-slaves`, `marker`, `base`, `master-only`, `quiet-bus`, `local-board`, `view-only`, `not-implemented`; states incl. `not-implemented`).
- Simplest: the section returns only routes of the connection's channel; the other channels are counted (`other_channels: {ready, blocked, unknown, not_implemented}`), which keeps it within 32 KiB without paging.
- Tests: invalidation by each input; the full reason set round-trips; size.

### T2.8 Memory diagnosis and calibration

- Producers in `diagnosis.rs`, ticket before the read: typed failure (capability absent → `unsupported`, timeout → `silent`, RTN → `refused`) captured before `error_text`.
- `memory`: as revision 1.
- `calibration`: three pages, each `ok` or its own failure. Both saved copies are compared with active: `differs: {primary: [field], backup: [field]}`, and an unavailable page gives `null` for its list.
- No raw page bytes.
- Tests: one page failing; both copies differing; no text.

### T2.9 SOC store

- Mirror of `remoteDiag.ts` `socView`, with D7 vectors. The boot-selected copy is taken only when it is vouched (`records` capability), `valid` and `full_ah > 0`. `stored_soc_pct − live_soc_pct` in percentage points uses the **same reply's** live SOC. A valid other copy is never substituted.
- A separately timed `vs_telemetry: {remaining_ah_delta, telemetry_t_ms}` only with fresh telemetry.
- Full-width energy only with its own capability bit (`energy`).
- Tests: vectors; backup boot; wrong-shape copy; energy without its capability.

### T2.10 BMS clock

- Producers: `bms_clock` and both read-back paths of `set_bms_clock` (success; failure → `stale` / `WriteUnverified`).
- `drift_s` only when the clock is valid and the BMS local time maps to exactly one instant in the host zone. Ambiguous (DST fold) or nonexistent (DST gap) times give `drift_s: null` with `drift: "ambiguous"|"nonexistent"`.
- Tests: an unset clock; fold; gap; a failed set read-back.

---

## Stage 3: stored context (12 tasks)

### T3.1 `diagnosis_history`

- Revision 4 note. `Q_DIAGNOSIS` (`data` ≤ 1 MiB).
- Parser mirrors `parseDiag`:
  - offsets in volts × 1000 → `_mv`;
  - an inner resistance is kept even without an outer reference (`diag/calc.ts`);
  - `resolution_mohm` via D7 vectors.
- Cursor key `(t, position in the stored array)`, sealed with a revision hash of the JSON. A page after the JSON changed answers the new fixed code `data_changed` ("the stored data changed; start again").
- Tests: legacy offsets; ties; change between pages; private strings; oversize.

### T3.2 `device_history`

- Revisions `{device, from_t, to_t, start_mv, stop_mv, stop_cell_mv, trigger_mv, max_a (configured current), condition}`, assignments with unassigned periods (`devices.ts` shapes).
- Same cursor and revision hash rule as T3.1.
- The overview gets current labels.
- Tests: names never appear; overlapping revisions; a change between pages.

### T3.3 `events_summary`

As revision 1: range ≤ 31 days, the union of overlapping intervals, a cursor by pack bound to `severity` and `packs`.

### T3.4 Maintenance migration 17

- Step 17 (table above), fresh `SCHEMA`, fixture, `MAINT_USER_VERSION = 17`.
- Cleanup in `empty_data`, `delete_installation` (same transaction as the `logs` detach) and merge (moves with `logs`).
- Tests: the migration tests listed above; row-id reuse after `empty_data`; detach on delete.

### T3.5 Outcome writer

- `Pinned` carries `log_id`. The flash end writes the outcome in the same store call as `set_log_result`, only with an installation. Log completion stays independent: an outcome write failure is logged and never changes `set_log_result` or the flash result.
- Fields distinguish:
  - erase sent (`written`);
  - transfer finished (`ok`);
  - verified (`identity = match`).
- `switches` is a bounded array of `{group, before, after}` in both the writer and the reader (≤ 8). `params` is indices ≤ 87.
- Series: `run` (the series id from `series_lock`) and `run_stop` (`unclean|failed|pending|mismatch`) on the outcome that stopped it. Addresses not reached and series before this release stay unknown.
- `firmware_recheck` validates `installation`, `address`, `attempt` and `log_id` before updating, and keeps partial differences (`recheck_params`, `recheck_switches`, `recheck_charge`).
- No sequencing change in `firmware_start`; review confirms `app/src/sim/` is unaffected.
- Tests: a failed flash; a bench flash stores nothing; delayed recheck; a recheck of another attempt refused; an outcome write failure; a series stop.

### T3.6 `post_flash_check` and `firmware_logs.outcome`

The latest log per address is selected first, then joined to its outcome (`outcome: null` when missing), with ≤ 16 places. `firmware_logs` items get `outcome`. Tests: the latest attempt without an outcome; another installation; malformed arrays.

### T3.7 Live bootloader pending

`live_state.pending_bootloader`: owned (step 16), uncleared, applicable (T1.10 rules) addresses of this link's installation. The producer refreshes it at link begin and after `add_pending` / `clear_pending` / recovery. Tests: unowned records never listed; clear removes; narrowing.

### T3.8 Notifications

As revision 1 (settings ≤ 4 KiB, strict). `eligible` uses the same functions as `notify_status`. Revision 4 note.

### T3.9 Feed health

- `mqtt_source.rs` turns each batch into typed effects (`Boot`, `Meta(MetaPack)`, `Sample`, `Params`, `CclWithdrawn`, `State`). It applies them **after** `NewBoot` with the resulting generation, so a boot and its first values in one batch land together.
- Parameters are taken from both metadata and sample packs.
- `Cache::feed` holds:
  - `state`, `bus`, `skew_ms`, `version_supported`, `boot_changed`;
  - per pack `{device_known, identity_known, serials_known, ccl_known, params_source_t_ms}`.
  Source times are kept apart from receipt, and a view emission never refreshes an age.
- Retained metadata without answers lists the pack.
- Tests: a sample-only parameter change; retained metadata; boot plus first values in one batch; a broker error carries no text.

### T3.10 Feed parameters

- The decoded projection of a 169-byte block (the same function as `parameter_snapshot`, moved to `openbms_read::params_view`, device-name bytes skipped, Group0 bits 3–7 raw) runs **inside the app** at ingestion. Only the projection enters the cache. The block never crosses the IPC boundary.
- Section `parameters`, cleared on boot.
- Tests: private name bytes absent from the raw endpoint output; a boot clears.

### T3.11 Connection context

- Stored `pack_selection` and `inverter` as revision 1 (≤ 4 KiB, strict).
- Live, simplest: the running link exposes only its `roster`. The running mode (search vs fixed) is not visible to the backend, and passing it from `Sidebar.tsx` with the link would add a connect parameter for little value.
- Timing classes from the poll thread, as revision 1.

### T3.12 Board and archive attribution

- Boards gain:
  - `board_ref`;
  - `last_confirmed_t` (`current_at` advances on reconfirmation, so it is named as what it is);
  - `serial_canonical`, `alias_count`;
  - `master_serial_t`, `last_connect_t`.
- Same-board history resolves a unique board id across aliases (otherwise `unclear`). `store::board_of` gains an id-returning variant.
- `bms_history` gives `board` and `event_raw`.
- `parameter_snapshot.last_write` mirrors `Store::last_write` (written / reset by refused, the previous read rule) separately from `Q_DECISIVE`.
- Live: `board: {verdict, serial_state}`.
- Tests: identical suffixes; an alias; full serials on → off re-masks; off → on never unmasks.

---

## Stage 4: derived comparisons and new recording columns (9 tasks)

### T4.1 `live_state.bank_summary`

Port of `bankTotals.ts` (D7). Groups and pairs are copied into the cache at link begin **and** on every layout write for the bound installation (the `set_groups` / `set_pairs` path calls `Cache::layout`). Removed members are cleared. A halted master describes only itself. Tests: vectors; partial coverage; a membership edit on the same link.

### T4.2 `live_state.pairs`

- Per-pack window of `(at, current, port_voltage)` (≤ 120 samples, 60 s).
- The pair hysteresis state is carried in the cache (the previous result per pair), as `livePairs.ts` / `pairs.ts` need it.
- Simplest: `trend` is omitted. It needs a separate trend history, and `health_report` already gives daily shares.
- Tests: vectors with delayed samples; a membership change; a pack going silent.

### T4.3 Cell limits

- `installation_overview.places[].cell_type` keeps its label, with `parallel` as a sibling.
- Tool `cell_limits(installation, pack?)`:
  - port of `packCheck.ts` / `paramCheck.ts` (D7);
  - inputs: the newest **read or written, current-board** snapshot (rejected and previous-board snapshots filtered), the latest recorded row's temperature extremes (min and max, as the UI uses them) and SOC, each with its own time;
  - `coverage`;
  - bank headroom only when every pack has current-board inputs within one recording session, otherwise `headroom: null, reason`.
- Tests: vectors; a previous-board snapshot ignored; mixed input times.

### T4.4 Full detection statements

Port of `fullDetectLive.ts` to `statements: [key]` (D7). Help `topic.fullDetectLive`.

### T4.5 `health_report` extras

As revision 1. `temp_slots` is bound into the cursor. Pages are sized with the harness.

### T4.6 History step 5: schema, fresh layout, fixtures

- Step 5 and the same columns in the fresh `SCHEMA`, `fixture.rs`, `HISTORY_MIGRATIONS = 5`.
- Semantics (every count per row, additive through compaction):
  - `res`: 0 raw, 1 minute, set for new rows; NULL = unknown for old rows, which keep the `RAW_SQL` heuristic. Readers use `COALESCE(res = 0, <RAW_SQL>)`.
  - Switches: `sw_n` rows with a parsed status; `sw_dis`, `sw_chg`, `sw_lim`, `sw_heat` rows with that bit on (wire bit 0 discharge, bit 1 charge, bit 2 limiter, bit 3 heater).
  - Operating state: `st_n`, `st_dis`, `st_chg`, `st_standby`, `st_off` the same way.
  - `port_v` mean (10 mV) weighted by `port_n`.
  - `full_last` (10 mAh), `soh_last` (0.1 %) and `e_chg_last`, `e_dis_last` (0.1 kWh): the last valid value within the row, labelled "last in row".
  - `system`: `dvl` mean (10 mV) weighted by `dvl_n`; `sf_n`, `sf_chg_ok`, `sf_dis_ok`, `sf_fault` counts.
  - No status (or no value) contributes 0 to `*_n` and leaves the value NULL. Zero observations give null shares.
- Tests: fresh vs upgraded layout; backup; rollback; a second open at versions 4 and 5; every row kept; `user_version` 1.

### T4.7 History step 5: writers

`insert_pack` / `insert_system` for both ingestion paths (live recorder incl. MQTT, and JSONL/ZIP import). Imported system counts are preserved. Tests: missing status; one-sample minute rows from import carry `res = 1`.

### T4.8 History step 5: compaction, merge, export round trips

Compaction sums counts and keeps weighted means and last values through repeated reaggregation. It also covers site merge and JSONL and ZIP export/import (older bundles import with NULL). Tests: mixed old/new NULLs; repeated compaction; last value differing from mean; round trips. Release gate: T4.6–T4.8 ship together, and step 5 is frozen only after all three pass.

### T4.9 Expose the new columns

- Metrics:
  - `mos_charge_on_pct` / `mos_discharge_on_pct` (`sw_chg / sw_n`);
  - `limiter_on_pct`, `heater_on_pct`;
  - `state_*_pct`;
  - `port_voltage_v`, `full_ah_last`, `soh_pct_last`, `energy_*_kwh_last`;
  - system `dvl_v`, `charge_allowed_pct`, `discharge_allowed_pct`, `comm_fault_pct`.
- Also in `history_rows` / `system_rows`, `latest_values`, `daily_summary` (`full_ah_end`, `soh_end_pct` from the last valid value with its time) and the `sql.rs` manifest.
- The guide says rows from before the update have none.

---

## Task count and order

| Stage | Tasks | Migration |
|---|---|---|
| 1 | T1.1–T1.15 (15) | maintenance 16 |
| 2 | T2.1–T2.10 (10) | none |
| 3 | T3.1–T3.12 (12) | maintenance 17 |
| 4 | T4.1–T4.9 (9) | history 5 (T4.6–T4.8 one release gate) |

Order inside stages as listed:
- T1.1 and T1.2 come before any port or field expansion.
- T1.5 (lifecycle and scope tests) comes before T1.6.
- T1.8 comes before T1.9 and T1.10.
- T2.1 (transport) and T2.2 (framework) come before the section producers.
- T3.4 comes before T3.5 and T3.6.

## Open questions

None.
