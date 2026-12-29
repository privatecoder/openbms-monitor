# Add-on implementation prompt: live SOC snapshot and full detection in the OpenBMS feed

Self-contained task for the Seplos MQTT add-on (separate repository). OpenBMS Monitor does not change the add-on; this
file describes what the Monitor would need. The feed stays read only: no writes over MQTT, no writable Home Assistant
entity, no write on startup, reconnect or from retained messages.

## Background

EMU1101-EXT Light 1.5.7 and Full 1.6.8 (both on OEM 16.06.13) add two capability bits to the EXT05 identity (ASCII
CID2 0x64, INFO 03, 21 bytes, mask big-endian at offsets 19–20):

- `0x0020`: live SOC snapshot, ASCII 0x64 INFO `09` (Light 1.5.7 mask `002F`, Full 1.6.8 mask `007F`).
- `0x0040`: per-pack full detection setting, read with INFO `0A` (write `0B` is out of scope for the add-on).

Authoritative layout: `mod/docs/firmware/full-detection.md` and `mod/docs/firmware/openbms-monitor.md` in
`privatecoder/seplos-emu1101-docs`; reference client `mod/tools/device/maintenance_client.py` (`parse_info`,
`parse_soc_snapshot`, `parse_soc_policy`).

## 1. Identity decoding (required, independent of the new fields)

Accept the masks `002F` and `007F`. Today `0x0020` is rejected as an unknown capability. Apply the reference client's
consistency rule: any bit outside `0x007F` → unknown format; `0x0020` without all of `0x000F` → unknown; `0x0040` unless
the mask is exactly `0x007F` → unknown. An unknown identity enables no EXT function. Earlier builds (masks `000F`,
`001F`) and their HA entities stay unchanged. Keep publishing the raw 64/03 as `meta.packs[].maint` (unchanged field).

## 2. New optional feed fields (additive within v1)

`"v": 1` stays. Consumers ignore unknown keys; an absent field means "not provided" (the Monitor then shows
"not available over the feed", as today).

### `pack/<DIP>.r09` (live snapshot), only for packs whose own 64/03 reports bit `0x0020`

- Success: `{"t": <epoch ms after the answer, add-on clock>, "hex": "<64 uppercase hex chars: the 32-byte INFO>"}`.
- Failure: `{"t": …, "err": "busy" | "failed" | "unsupported"}` like the other parts.
- Request: ASCII `~20<ADR>4664E00209<CHK>\r` at the pack's own address (address 0: `~20004664E00209FD2A\r`, 1:
  `~20014664E00209FD29\r`). Answer RTN 00, LENGTH `C040`, 82 frame characters. Validate address, LENGTH nibble,
  checksum, RTN, exactly 32 bytes and byte 0 = 1; otherwise `err: "failed"`. Do not reject unknown codes in bytes 28–31
  (a future Monitor would show them as unknown); do reject a wrong length or format.
- Rate: at most every 60 s per pack, after the core reads of that cycle. Bus time at 9600 Bd (UART1): request 20 bytes
  ≈ 21 ms, answer 82 bytes ≈ 85 ms, plus the 200 ms idle rule between exchanges; one fresh 64/03 per pack and
  connection is enough (re-read after any error or reconnect).

Layout (big-endian words): 0 format 1 · 1 status (bit 0 discharge status, bit 7 charge latch ≥ 3.00 A, clears below
2.80 A) · 2 native flags (bit 1 native full) · 3 raw Event6 (bit 1 recharge waiting, bit 7 limiter feedback/GPIO14) ·
4 Event1 · 5 Event2 · 6–7 SOC 0.1 % · 8–9 signed current 0.01 A (charging positive) · 10–11 pack 0.01 V · 12–13 highest
cell mV · 14–15 lowest cell mV · 16–17 native full threshold 0.01 V · 18 rounded SOC % · 19 native validity counter (low
byte only) · 20–21 native low-current counter · 22–23 native voltage counter · 24–25 EXT voltage counter (≤ 1801) ·
26–27 EXT low-current counter (≤ 31) · 28 extra wait (0/1) · 29 last candidate (0 none, 1 final Q correction, 2 extra
wait) · 30 last blocker (0 none/inactive, 1 inputs or limits, 2 spread, 3 discharge, 4 waiting, 5 voltage dwell, 6
low-current dwell, 7 native gates or SOC) · 31 last evaluated mode (0 OEM, 1 Monitor, 2 Active, 3 suspended). Light
1.5.7 sends zeros at 24–31; those are not running Full functions. The snapshot is not atomic and has no device time.

Reference vector: INFO `01100000000003DDFF9C16300DDE0DDE15E0631F001E07080000000000000000`, frame at address 0
`~20004600C04001100000000003DDFF9C16300DDE0DDE15E0631F001E07080000000000000000F044\r` (SOC 98.9 %, −1.00 A, 56.80 V).

### `meta.packs[].fd` (full detection setting), only for packs whose 64/03 reports `0x0040`

- `{"t": <epoch ms>, "hex": "<10 hex chars: the 5-byte 64/0A INFO>"}`, or `null` after a definite refusal (RTN 04/05)
  or a malformed answer. Read every 10 minutes; never publish a value older than 30 minutes (then `null`).
- Request INFO `0A` (`~20004664E0020AFD22\r` at address 0). Answer RTN 00, LENGTH `600A`, 28 characters, INFO
  `01 mode code spread effective`. Validate exactly as `parse_soc_policy`: mode ≤ 2; OEM requires code = spread = 0;
  Monitor/Active code 51–59 (threshold = 3000 + 10 × code mV), spread ≤ 100; effective ∈ {0, mode} for OEM/Monitor and
  {2, 3} for Active. Example `0102371E02` = Active 3550 mV, 30 mV, effective Active; `0102371E03` = suspended.
- Never send 64/0B. Never read 64/0A/09 from a pack without its own bit (no probing).

### Lifecycle of `fd` and `r09` (mirror the existing CCL step, `meta.packs[].ccl`)

- **Retained expiry:** `meta` is retained. When the last confirmed `fd` becomes older than 30 minutes, or after a definite
  refusal (RTN 04/05) or a malformed answer, republish the retained `meta` with `fd: null`; never let an old value
  stay available to late subscribers. A transient failure (timeout, busy bus) keeps the last value **with its original
  `t`** until that bound; it never refreshes `t`.
- **Clearing:** set `fd: null` (and stop reading 64/0A/09) at once when the pack's 64/03 identity, build ID or
  capability mask changes, when the board (BMS serial) at the address changes, and on an add-on boot change; read the
  identity again first.
- **Polling ownership:** 64/09 and 64/0A belong to the add-on's own shared polling schedule, independent of whether the
  OpenBMS feed is switched on: switching feed v1 on must add no periodic bus requests, it only publishes what the
  schedule already read. No second polling client, no parallel exchange.
- **Consumer side:** today's OpenBMS Monitor (`app/src-tauri/src/feed.rs`) ignores both fields; showing them (including
  unknown codes as "unknown") is future consumer behaviour, to be added once the add-on publishes them.

## 3. Optional Home Assistant entities (read only)

Per pack with bit `0x0020`: internal SOC (`%`, 0.1 resolution), signed current (`A`), native full (binary), recharge
waiting (binary), raw Event6 bit 7 (binary, diagnostic), counters (no unit, state class measurement), and with bit
`0x0040` extra wait (binary), last candidate / last blocker / evaluated mode as enum sensors (unknown code → `unknown`),
stored mode, threshold (`V`, per cell), spread (`mV`, 0 = off) and effective mode. No number/select/switch entity. Tie
identity to the board (BMS serial), not to an array index.

## 4. Compatibility and tests

- Existing feed fields, versions and entities stay byte for byte as they are; consumers of v1 without the new keys keep
  working. Bus quiet 200 ms with the feed on; no second polling client.
- Tests with synthetic frames from the reference tables above: masks `000F`/`001F`/`002F`/`007F` accepted,
  `0020`/`005F`/`006F`/`0080` rejected; snapshot of 31/33 bytes and format 2 rejected; the policy rejections
  `0100000001`, `0101371E02`, `0102371E00`, `0103371E03`, `0101320000`, `0101371E65`, `0100370000`; a late CCL answer
  `0101010114` is not a policy.
