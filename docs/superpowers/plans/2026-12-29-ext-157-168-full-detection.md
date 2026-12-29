# EMU1101-EXT Light 1.5.7 / Full 1.6.8: live SOC snapshot and configurable full detection — implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: superpowers:subagent-driven-development (or superpowers:executing-plans) to carry this plan out task by task, test first. Steps use checkbox (`- [ ]`) syntax.

Status: implemented in 0.4.7-beta; checkboxes are not maintained.

Binding requirement: the user's request (kept outside the repo). Project rules: `AGENTS.md` / `CLAUDE.md`. Firmware sources (read only): the public firmware project [`privatecoder/seplos-emu1101-docs`](https://github.com/privatecoder/seplos-emu1101-docs), [`mod/docs/firmware/full-detection.md`](https://github.com/privatecoder/seplos-emu1101-docs/blob/main/mod/docs/firmware/full-detection.md) and [`uart-write-capabilities.md`](https://github.com/privatecoder/seplos-emu1101-docs/blob/main/mod/docs/firmware/uart-write-capabilities.md).

**D1 resolved:** the public firmware repo `privatecoder/seplos-emu1101-docs` (`main` at `4ab9735b49`) now lists Light 1.5.7 / Full 1.6.8; its `ext-light.json`, `ext-full.json`, `uart-write-capabilities.md`, `openbms-monitor.md` and `full-detection.md` matched the firmware sources used for this plan. **D2 decided:** adopt the reference client's capability consistency rule.

## Corrections from the plan review (reviewed, notes kept outside the repo), binding for every task below

- **F1 (OEM restore and the gate).** The firmware checks the UART1 write gate (Group0 bit 0) *before* decoding the setting, so an OEM write over the CAN socket with bit 0 at 0 is RTN 04. Wording everywhere: "OEM can be saved even when the live parameters are incompatible. Over the CAN socket it still needs Group0 bit 0; over RS485-1/2 it needs the quiet bus and the right-bank check." `fd.save`: `writeLocked` comes before the OEM exemption; OEM is exempt only from `invalid` and `unknownLimits`. Tests: locks (OEM over UART1 with bit 0 off → `lock.fdWriteLocked`), backend (OEM over UART1, bit 0 off → `write-locked`, no `64/0B`).
- **F2 (suspended Active).** Suspended means: no extra wait, no EXT qualification, **and** the OEM's final timed 100 % correction stays suppressed — neither OEM nor Active behaviour; save OEM or fix the parameters. In the `fd.*` strings, the help and `whyNotFull` (snapshot mode 3), with a TS test.
- **F3 (lagging evaluation).** When the snapshot's evaluated mode differs from the read policy's effective mode, or bytes 28–31 are all zero while the policy is not effective OEM, the live view shows a neutral note ("last evaluation predates the setting") and draws no blocker or candidate conclusion from it. TS test.
- **F4 (per-line versions).** `CAP_SINCE` and `FLAG_SINCE` become per line (Light, Full). `routeNeed` (TS) and `_min_build` (Python): per line the maximum over all firmware needs; a line is dropped when any need has no entry for it. Tests: write-full-detect → Full 1.6.8 only; a synthetic flag-bit-7 + cap-bit-5 route → Full only; history → both lines. Regenerate the help and review the churn (history/calibration/energy now "Light 1.5.4 / Full 1.6.4").
- **F5 (§12 races).** The result acceptance of the section and the live panel is a pure function (`fullDetect.ts` `accept`) with tests (late answer for address 1 after a switch to 2 dropped; older gen dropped). Backend: a link change between the reservation and `with_link` gives `link-changed` and no frame. The cached caps are keyed by the link (`useReadCaps` key includes the link). Mixed bank over the CAN socket (master Full 1.6.8, slave Light 1.5.7): the slave uses its own caps, never the master's.
- **F6 (OEM over RS485-1/2).** The fresh `0x47` limits check runs only for mode ≠ OEM. UART0 OEM: a failed `0x47` does not refuse the write (identity, String 2 and right-bank checks stay). UART1: the `0x47` stays mandatory (it carries Group0); its failure is reported as such, not as `fd-invalid`. Tests: UART0 OEM with an unanswered `0x47` is sent once and read back; UART0 Monitor with an unanswered `0x47` → `fd-no-limits`, nothing sent.
- **F7.** A stored Monitor with incompatible parameters reports effective OEM and its snapshot bytes 24–31 are zero: the live view says "EXT observation inactive: parameters do not fit", not "OEM chosen". Test.
- **F8.** The raw Event6 bit 7 line is shown on Light too, worded as "would keep a Full 1.6.8's EXT counters at zero in Monitor/Active", no blocker claim. Test.
- **F9.** The validity byte is the low byte of a u16: shown as "n / 30". A low byte ≥ 30 proves the counter is valid now; below 30 it is indeterminate ("low byte only, may have wrapped"), never "not met" with certainty. That the last evaluation passed the gate is said apart, only where a documented path shows it: evaluated mode 1/2 with blocker 2–7, or mode 1/2 with blocker 0 and candidate 1/2. The native voltage bar is capped at 100 % but n stays visible.
- **F10.** The EXT target pack voltage uses P65 from the same fresh `0x47` (`limits.cells`); without it no "pack voltage not reached" statement. The native per-cell value also divides by P65.
- **F11.** The Full decode vector of Task 2 is labelled "synthetic, decode only"; `whyNotFull` tests use firmware-consistent vectors (e.g. +250 cA, extra 0, candidate 0, blocker 6 with low 24/31, voltage 1801).
- **F12.** Citation: the foreign-address silence comes from the dispatcher (`remote_diagnostics.s` `.Lrem_C_own`; UART0 marker path), not `.Lsoc_check` (`cmp r1,#69` is the LENGTH check nibble).
- **F13.** Wire contract: OEM carries threshold 0 and spread 0 as JSON numbers; the backend also accepts null/absent for OEM only. The UI uses selects only (no free text), so `settingOf` takes numbers, not text.
- **F14 (bus budget).** The live panel reads `64/09` every 10 s (one fresh `64/03` + one `64/09` per tick); `64/0A` only on open and on manual refresh.
- **F15.** Assert `WriteFullDetect.needs_installation()`, `!ReadSocSnapshot.writes()`; the two reads join the "U0 reads have QuietBus, no MasterOnly" list.
- **F16.** Transport test: a late 0x51 answer is skipped while waiting for `64/09`.

## Goal

OpenBMS Monitor recognises EMU1101-EXT Light 1.5.7 and Full 1.6.8 as supported, listed builds and keeps every earlier build working. It offers:

1. **Live SOC snapshot** (`64/09`, capability `0x0020`, Light 1.5.7 and Full 1.6.8): a per-pack live diagnosis of full detection in the pack view.
2. **Configurable full detection** (`64/0A` read, `64/0B` write, capability `0x0040`, Full 1.6.8): an EXT section per pack in Parameters, below the pack picker, with the `PackScope` badge. Reads are explicit, writes are explicit, and every write is followed by a separate `64/0A` readback.

The CCL decrease step stays master-only and unchanged. Nothing new goes into the 87-value block, the Function-bit editor, XML/TOML, replication, the installation ZIP or any database.

## Architecture

```
crates/openbms-proto
  maint.rs           CAP_SOC_SNAPSHOT=5, CAP_FULL_DETECT=6, CAPS_KNOWN=0x007F, consistency rule (D2)
  access.rs          3 new actions with U0/U1 routes, CAP_SINCE per line, catalog regenerated
  soc_snapshot.rs    NEW: 64/09 request, strict 32-byte format-1 decode, raw-preserving enums
  full_detect.rs     NEW: 64/0A/0B request, Setting/Policy, parse/parse_set, Refusal, Limits + check() + effective_for()
crates/openbms-transport
  lib.rs             Connection::soc_snapshot, full_detect, set_full_detect (sent once, SwitchFailure)
crates/openbms-flash
  known.rs           two PATCH_BUILDS entries
app/src-tauri
  full_detect.rs     NEW: soc_snapshot_read, full_detect_read, full_detect_write (PackAction, on_bus, identity, readback)
  bms_memory.rs      flows() for the 3 actions
  lib.rs             register commands; mod full_detect
app/src
  api.ts             types + commands + demo fixtures
  fullDetect.ts      NEW: pure rules (setting text → Setting, client validation, effective text, cache key)
  fullDetectLive.ts  NEW: pure "why not full" derivation from a snapshot
  locks.ts           fd.* and fdl.* actions (+ tests)
  components/FullDetectSection.tsx   NEW: Parameters, per pack, under PackScope
  components/FullDetectLive.tsx      NEW: PackDetail panel
  i18n.ts, i18n.access.json          DE/EN strings
tools/gen_help.py (+ access_help.py) help topics, then regenerate help/ and app/src/generated/
```

Data flow of a write (CAN socket): UI (value read with `serial`, `build_id`, `gen`) → `full_detect_write` → `PackAction::write` (pack reservation, installation-bound bus) → `on_bus(WriteFullDetect)` → profile facts precheck (`not_ready`) → `uart1_id::prepare` + `run_session`: `identity()` (String 2 = expected board), fresh `64/03` (supported, cap 0x40, same build ID), fresh binary `0x47` (address byte, Group0 bit 0 via `access::decide`, `Limits`), `full_detect::check` → one `64/0B` → separate `64/0A` → compare. RS485-1/2: `bank::check_target` (right bank), fresh `64/03`, ASCII String 2 = expected, fresh ASCII `0x47` (limits only, no gate), check → one `64/0B` → `64/0A`.

## Verified protocol facts (with sources)

Abbreviations: `soc.s` = `FW/mod/firmware/patcher/seplos/soc.s`; `soc_tests` = `…/soc_tests.py`; `client` = `FW/mod/tools/device/maintenance_client.py`; `fd.md` = `FW/mod/docs/firmware/full-detection.md`; `obm.md` = `FW/mod/docs/firmware/openbms-monitor.md`; `matrix` = `FW/mod/docs/firmware/uart-write-capabilities.md`.

### Identities (release JSONs, local files, docs: all agree)

| | Light 1.5.7 | Full 1.6.8 |
|---|---|---|
| file | `EMU1101-EXT_Light_1.5.7.ehex` | `EMU1101-EXT_Full_1.6.8.ehex` |
| 64/03 INFO | `4558540510060D010507B0B2891622F8DB393A002F` | `4558540510060D010608DFEC541BB319D039FE007F` |
| build ID | `b0b2891622f8db39` | `dfec541bb319d039` |
| image flags | `0x3A` (58) | `0xFE` (254) |
| caps | `0x002F` (47) | `0x007F` (127) |
| ehex SHA-256 | `ff65c0ffb4a48f9e543745344f9fd4729ee92e259c5177c6284fd8f69b2de7c5` | `967e2dc7f5d9ae81b88b1076fce844884334c0931c08f24c4f1eb97570dfa145` |
| app SHA-256 (= `code_sha256`) | `86af6b4c2933a3cc35131c04657424668f98abec4ce0f6fe23da897e9e9a9ce7` | `926e1100f2d28ce883f1a268e8ff56037456e9646476c1db301f180272e65331` |
| app bytes | 58008 | 61504 |

Sources: `FW/mod/firmware/releases/ext-light.json`, `ext-full.json` (`info_hex`, `build_id`, `image_flags`, `remote_capabilities`, `ehex_sha256`, `app_sha256`, `app_bytes`); `matrix` lines 17–18; `obm.md` lines 125–141. Checked by `shasum -a 256` against `FW/local/releases/*.ehex|*.bin` (both pairs match). The mapping `app_sha256 → code_sha256` holds for all seven earlier builds (`references/*.json` vs `known.rs`). Base is 16.06.13 (`10 06 0D`); `soc_source_app_sha256` = `5c36a7e0…cdde95` = the OEM 16.06.13 code hash already in `known::RELEASES`.

### Capability bits

- `0x0020` → `64/09`; `0x0040` → `64/0A`/`64/0B`; `0x0010` (CCL) unchanged (`obm.md` 271–275, `fd.md` 237, `soc.py` `source_soc`: mask byte `0,31` → `0,127` Full, `0,15` → `0,47` Light).
- Reference client (`client` 134) rejects: any bit outside `0x007F`; `0x20` without all of `0x0F`; `0x40` unless the mask is exactly `0x007F`. Verified offline: `002F`, `007F`, `003F`, `001F`, `000F` accepted; `0020`, `006F`, `005F`, `00FF`, `0080`, `017F` rejected.

### 64/09 snapshot (`soc.s` `.Lsoc_snapshot`, `soc_tests` `snapshot()`)

- Request INFO `09`, LENGTH `E002`, exactly 20 frame characters; an extra INFO byte → RTN 05; a foreign address → silence (dispatcher `remote_diagnostics.s` `.Lrem_C_own`, UART0 marker path; `soc_tests` `wire()`; F12). UART0 and UART1 alike.
- Reply RTN 00, 32 bytes, LENGTH `C040`. Big-endian u16 (`rev16`). Layout:

| off | content | RAM source |
|---|---|---|
| 0 | format 1 | const |
| 1 | status | `0x200000AC` (bit 0: discharge status → blocker 3; bit 7: charge ≥3.00 A latch, clears below 2.80 A) |
| 2 | native flags | `0x200000F5` (bit 1 native full; bits 2/3 learning) |
| 3 | raw Event6 | `0x20000035` (bit 1 recharge waiting, bit 7 GPIO14 limiter feedback) |
| 4, 5 | Event1, Event2 | `0x20000030`, `0x20000031` |
| 6–7 | SOC 0.1 % | `0x20000CC8+16` |
| 8–9 | signed current 0.01 A | `+8` |
| 10–11 | pack voltage 0.01 V | `+10` |
| 12–13, 14–15 | highest, lowest cell mV | `+0`, `+2` |
| 16–17 | native full threshold 0.01 V | `+72` |
| 18 | rounded SOC % | `+86` (u16, low byte) |
| 19 | native validity counter, **low byte only** | `0x20001602` (`ldrb`) |
| 20–21, 22–23 | native low-current, native voltage counter | `0x20001604`, `0x20001608` |
| 24–25, 26–27 | independent voltage, low-current counter (Full) | `SOC_RAM+4`, `+6` |
| 28–31 | extra wait, last candidate, last blocker, last evaluated mode (one 32-bit word) | `SOC_RAM+8..+11` |

- Light writes zeros at 24–31 (`soc.s` `.else` branch). Reference vector (`soc_tests`): status 16, SOC 989, current −100, 5680 cV, cells 3550/3550, native threshold 5600, rounded 99, validity 31, native low 30, native high 1800 → INFO `01100000000003DDFF9C16300DDE0DDE15E0631F001E07080000000000000000`, frame at address 0 `~20004600C04001100000000003DDFF9C16300DDE0DDE15E0631F001E07080000000000000000F044\r` (computed with `client.frame` offline).
- Candidate (`hook_soc_top`): 1 = final Q correction admitted at SOC 95.0–98.9 % without a prior anchor; 2 = extra-wait candidate at SOC ≥ 99.0 %; reset to 0 every pass.
- Blocker (`hook_soc_voltage`): 1 inputs/limits (calibration inhibit, Event1 `F7`, Event2 `AA`, charge-temperature nibble, Event4/5, **Event6 `F1` incl. bit 7**, native validity < 30, lowest ≤ P2 or < 3350 mV, highest ≥ P4 or > 4300 mV, pack ≥ P14, implausible pack/cell sum, also when effective = suspended); 2 spread > configured (only when spread ≠ 0); 3 discharge (status bit 0 or current < 0); 4 waiting (native Event6 bit 1 or extra wait); 5 voltage dwell (independent voltage counter ≠ 1801); 6 low-current dwell (counter ≠ 31; resets at ≥ 3.00 A, ≥ 2.80 A while status bit 7); 7 both EXT dwells mature, native gates or SOC decide; 0 none (candidate admitted) or inactive (effective OEM zeroes the whole word, `str r0,[r4,#8]`).
- Counters saturate: independent voltage at 1801 (counts while pack ≥ N×threshold), low-current at 31. Progress targets for the UI: EXT voltage n/1801, EXT low current n/31, native voltage n/1801 (OEM needs > 1800), native low current n/31 (> 30), native validity n/30 (≥ 30).

### 64/0A / 64/0B (`soc.s` `.Lsoc_write`, `.Lsoc_validate`, `.Lsoc_limits`; `soc_tests` `settings()`, `wire()`)

- Read: INFO `0A`, LENGTH `E002`, 20 characters. Write: INFO `0B mode code spread`, LENGTH `8008`, exactly 26 characters. Both answer RTN 00 with 5 bytes `01 mode code spread effective`, LENGTH `600A`, 28 frame characters.
- Valid stored word: `D8 00 00 00` (OEM, exactly), or mode 1/2 with code 51–59 and spread 0–100. Anything else → RTN 05, nothing stored.
- Writes for mode 1/2 are refused with RTN 05 unless `soc_limits` yields exactly the requested mode, i.e. the live parameters must already be compatible (Monitor and Active alike; D4, D5). OEM is always accepted (restores OEM even with incompatible parameters).
- UART1 write needs Group0 bit 0 (old RAM value), else RTN 04; UART0 never checks it (`cmp r7,#0; beq .Lsoc_decode`). Reads need no permission on either port.
- Flash failure: RTN 08, old RAM value restored (`str r7,[r4]`).
- Qualification restarts only when the stored word changes (`cmp r5,r7; beq`).
- Effective (`soc_limits`): OEM → 0; Monitor valid → 1, Monitor incompatible → **0**; Active valid → 2, Active incompatible → **3**.
- Reference parse (`client` 155–163): `len==5`, `info[0]==1`, `mode ≤ 2`, effective ∈ {2,3} for Active else ∈ {0, mode}, spread ≤ 100, code 51–59 for mode ≠ 0, code = spread = 0 for OEM.
- Reference frames (computed with `client.request`, offline, `python3 -I -B`):

| request | frame |
|---|---|
| 09 @0 / @1 / @11 | `~20004664E00209FD2A` / `~20014664E00209FD29` / `~200B4664E00209FD18` |
| 0A @0 / @1 / @11 | `~20004664E0020AFD22` / `~20014664E0020AFD21` / `~200B4664E0020AFD10` |
| 0B OEM @0 | `~2000466480080B000000FC08` |
| 0B Monitor 3550/30 @0 | `~2000466480080B01371EFBE7` |
| 0B Active 3550/30 @0 | `~2000466480080B02371EFBE6` |
| 0B Active 3520/0 @0 | `~2000466480080B023400FBFF` |
| 0B Active 3510/100 @1 | `~2001466480080B023364FBF5` |
| 0B Monitor 3590/1 @11 | `~200B466480080B013B01FBDF` |

| reply (address 1) | frame | decoded |
|---|---|---|
| `0102371E02` | `~20014600600A0102371E02FB97` | Active 3550/30, effective Active |
| `0102371E03` | `~20014600600A0102371E03FB96` | Active, effective suspended |
| `0101371E01` | `~20014600600A0101371E01FB99` | Monitor, effective Monitor |
| `0101371E00` | `~20014600600A0101371E00FB9A` | Monitor, effective OEM |
| `0100000000` | `~20014600600A0100000000FBBB` | OEM |
| `0102340002` | `~20014600600A0102340002FBB0` | Active 3520/0 |
| RTN 04 / 05 / 08 | `~200146040000FDAF` / `~200146050000FDAE` / `~200146080000FDAB` | refusals without INFO |

Rejected by the reference parse: `0100000001`, `0101371E02`, `0102371E00`, `0103371E03`, `0101320000`, `0101371E65`, `0100370000`.

### Limits (`soc.s` `.Lsoc_limits`; parameter addresses `matrix` 286–366)

With `t = code + 300` (cV per cell, i.e. threshold mV / 10), `N = P65` (`0x200013F5`), all compares unsigned:

1. `70 ≤ P80 ≤ 99` (`0x20001404`)
2. `7 ≤ N ≤ 16`
3. `10·t < P4` (cell overvoltage protection, mV, `0x20001308`)
4. `10·t > P3` and `10·t > P2` (cell **low**-voltage warning recovery / warning, mV; D6)
5. `N·t < P14` (pack overvoltage protection, cV, `0x2000131C`)
6. `N·t < 10 · floor(((P14 + 5) & 0xFFFF) / 10)` (local rounded CVL, decivolts × 10)

OpenBMS indices: P2 `cell_low_voltage_alarm`, P3 `cell_low_voltage_recovery`, P4 `cell_overvoltage_protection`, P14 `pack_overvoltage_protection` (raw cV), P65 `cells_in_series`, P80 `intermittent_recharge_below` (`crates/openbms-proto/src/params.rs` `DEFINITIONS`).

Firmware test values (`soc_tests` `settings()`, base P0 3500, P1 3400, P2 3000, P3 3100, P4 3650, P14 5760, N 16, P80 96): with Active 3550/30, each of P4=3550, P2=3550, P3=3550, P14=5680, P14=5684, P14=65531, P14=65535, N=6, N=17, P80=69, P80=100 makes the write RTN 05 and the stored Active report effective 3.

## Discrepancies and findings

Each item names the source line. None of them is resolved by assumption; the plan says how it is handled.

- **D1 — public firmware repo not updated.** `gh api repos/privatecoder/seplos-emu1101-docs` (branch `main`, commit `15bafa5`) still lists Light 1.5.6 (`ext-light.json` `info_hex …0506FE7C…3A000F`) and Full 1.6.7 (`ext-full.json` `…0607F445…FE001F`). Its `uart-write-capabilities.md` equals the local `HEAD` and has no 1.5.7/1.6.8/64/09 row; `mod/docs/firmware/full-detection.md` returns 404. Light 1.5.7/Full 1.6.8 exist only in the local firmware repo's **uncommitted** working tree (`git status`: modified `releases/ext-*.json`, `uart-write-capabilities.md`, `openbms-monitor.md`, …; `full-detection.md`, `soc.py`, `soc.s`, `soc_tests.py` new). The project rule ("fetch the public repo … on any difference report it to the user and ask") applies: **ask before Task 1** whether to integrate from the local, unpublished state.
- **D2 — capability consistency rule only in the client.** `client` 134 rejects `0x20` without `0x0F` and `0x40` unless the mask is `0x007F`; the docs (`obm.md` 143) say only "rejects … unknown capability bits". Plan: adopt the client's rule in `ExtInfo::classify` (an inconsistent mask is `OtherFormat`, never partly decoded), in line with "never guessed". Confirm with the user together with D1.
- **D3 — unknown enum values.** `client` 167 rejects the whole snapshot when extra wait > 1, candidate > 2, blocker > 7 or mode > 3. The requirement says "unknown values … robust". Plan: reject only format ≠ 1 or length ≠ 32; keep unknown codes raw (`Unknown(n)`), show "unbekannt (n)" and draw no conclusion from them. Deliberate divergence, covered by tests.
- **D4 — Monitor with incompatible parameters.** A write of Monitor is refused (RTN 05) unless the live parameters fit (`soc.s` `.Lsoc_write`: `bl .Lsoc_limits; subs r0,#1; cmp r0,#1; bhi .Lsoc_bad`). A stored Monitor whose parameters later become incompatible reports effective **0 (OEM)**, not 3 (`.Lsoc_disabled`: only mode 2 gives 3; `fd.md` 200 "Invalid Monitor settings give effective OEM behavior"). The requirement (5.2, 9.1) discusses only suspended Active. UI: "gespeichert: Monitor · wirksam: OEM (Parameter passen nicht)", never plain "OEM".
- **D5 — a suspended Active cannot be newly saved.** Same branch: an Active write with incompatible parameters is RTN 05, so effective 3 only arises when parameters change after saving. Client validation therefore blocks Monitor and Active alike; the firmware stays the authority.
- **D6 — P2/P3 are low-voltage values.** `.Lsoc_limits` compares with `0x20001304`/`0x20001306` = P2 cell low-voltage warning / P3 its recovery (`matrix` 288–289); P4 = cell overvoltage protection. The requirement's "größer als P2/P3" matches the code; UI texts name the parameters by their OpenBMS names, not as "high" thresholds. The extra wait also needs highest cell > P3 (`hook_soc_event`, `0x20001306`; `fd.md` 224).
- **D7 — validity counter is one byte of a u16.** Snapshot byte 19 is `ldrb` of the u16 at `0x20001602`, the gate compares the full u16 with 30 (`ldrh; cmp #30; blo`). Show it as "n / 30", with values ≥ 30 as fulfilled; no claim above 255.
- **D8 — "status" (offset 1) is undefined in the requirement.** It is `0x200000AC`; only bit 0 (discharge → blocker 3) and bit 7 (≥ 3.00 A latch, hysteresis 2.80 A) are code-backed. The UI shows the raw byte and only these two bits.
- **D9 — Light and 0A/0B.** `soc_tests` `wire()` accepts silence or RTN 05 from Light for `0A`/`0B`. The app never sends them without cap `0x40` (no probing writes).
- **D10 — integration finding, not a firmware contradiction:** `maint.rs` `CAPS_KNOWN = 0x001F` makes today's app classify both new identities as `OtherFormat` (all EXT functions lost, including over MQTT where `feed.rs` decodes `meta.packs[].maint` with `ExtInfo::parse`). The add-on also treats `0x0020` as unknown (`seplos-mqtt-addon/tests/test_characterization.py` 799) — part of the add-on prompt.
- **D11 — structural:** `access::CAP_SINCE` has one version per bit. Bit 5 starts at Light 1.5.7 and Full 1.6.8 (Full 1.6.4–1.6.7 lack it), so "ab EMU1101-EXT Light 1.5.7" alone would be wrong. Plan: one version per line.
- Checked, consistent: identity bytes, hashes, sizes, masks; LENGTH/CHKSUM of all frames; RTN 04/05/08 meaning; UART0 without gate; code 51–59 = 3510–3590 mV; spread 0 disables; CVL formula `floor(((P14_cV + 5) & 65535) / 10)` dV, compared strictly; Light zeros at 24–31; snapshot not atomic, no timestamp; no reboot needed; master does not forward over UART1; CAN does not carry the commands (`matrix` 86, 116–117, `obm.md` 237, 271–275).

## Global constraints

- Firmware repo and the add-on repo: read only. Nothing outside this repo changes. Run the reference client only as `python3 -I -B <script> <path-to-client>` from the scratchpad, on fixture data, without `--serial`/`--tcp`.
- Availability only from a fresh, supported EXT05 identity of **that** pack on **this** link and its own capability bits; never from a version, another pack's identity, a stored proof or a previous connection. No write as a probe.
- No writes on connect, reconnect, pack change, view load, role change, restore, import or bulk action. Every write: explicit button, one frame, never repeated; unclear outcome → one read, shown as such.
- Every request goes through the existing `Connection`, `PackAction` reservation, `on_bus`/bus rule (`wiring`), `with_link`; no second transport, no parallel exchange. MQTT stays read only (`bms_io_allowed` refuses every command of this feature over the feed).
- Integer arithmetic only (mV, cV, dV as integers), in Rust and TS alike; no float compares in validation.
- UI decisions only in `locks.ts` (with tests); strings DE+EN in `i18n.ts`; help only through `tools/gen_help.py` then `python3 tools/gen_help.py`; catalog facts via `{ACCESS:…}`/`{GATE:…}`/`accessHint`.
- No DB schema change (nothing stored), so no migration. The demo stays storage-free (in-memory fixtures only).
- Generic content: no real pack readings, dates or names in tests/help; synthetic examples only.
- `CHANGELOG.md` gets `## Unreleased` (none exists after 0.4.6-beta).
- TEMP(maint-1.6) handling untouched.

## Review focus

1. Frames and decoding against `soc.s`/`client` (offsets, sign of offset 8, LENGTH codes, address check, ownership of a late answer: the transport's `fits` predicate must reject a 64/07 or 64/0A five-byte answer arriving for the other command — both are 5 bytes with format 01; `parse_set` must echo mode/code/spread and `full_detect::parse` must reject `[01, v, 01, 01, 14]` CCL shapes where they violate policy rules, see Task 3 test).
2. Capability gating per pack: mixed bank, slave vs master, stale identities after reconnect (link gen), pack switch during a read.
3. Permission path: UART1 write only with fresh Group0 bit 0 (old value), UART0 without bit but with right-bank check and quiet bus; MQTT refused in the backend.
4. Validation parity Rust ↔ TS (shared vectors) and the CVL rounding boundaries; OEM can be saved with incompatible parameters (the UART1 gate still applies, F1).
5. Readback: no optimistic success, differing/failed readback reported, no retry.
6. UI wording: candidate ≠ confirmation, 100 % ≠ proof, suspended ≠ OEM, Monitor-effective-OEM, Event6.bit7 hint.
7. Regression: CCL step, hard stop, parameter import/export, Function bits, replication, flasher/dry-run, MQTT feed, all earlier builds.

Per project memory: every change ends with a Codex review; requirement §13 additionally asks for an independent plan review (before Task 1) and an implementation review (after Task 12).

---

## Task 1: Identity and capability decoding (`maint.rs`)

**Files:** `crates/openbms-proto/src/maint.rs`

- [ ] Add constants and tighten `classify`:

```rust
/// Light 1.5.7 / Full 1.6.8: the live SOC snapshot 64/09
pub const CAP_SOC_SNAPSHOT: u8 = 5;
/// Full 1.6.8: the configurable full detection 64/0A–0B
pub const CAP_FULL_DETECT: u8 = 6;
pub const CAPS_KNOWN: u16 = 0x007F;
/// The read bits 0–3 every build with the snapshot carries; the policy needs every known bit (reference client).
const CAPS_READS: u16 = 0x000F;

/// A mask the app decodes: only known bits, the snapshot only with the four reads, the policy only with all of them.
pub fn caps_consistent(caps: u16) -> bool
```
  In `classify`: `if read_caps & !CAPS_KNOWN != 0 || !caps_consistent(read_caps) { return InfoAnswer::OtherFormat; }`.
- [ ] Update doc comments (module header, `ExtInfo::read_caps`, `CAP_*` list: bits 5/6).
- [ ] Tests (exact values):
  - consts `LIGHT_157 = "4558540510060D010507B0B2891622F8DB393A002F"`, `FULL_168 = "4558540510060D010608DFEC541BB319D039FE007F"`.
  - `the_new_releases_report_their_identity_and_capabilities`: add rows `(LIGHT_157, "EMU1101-EXT Light 1.5.7", "b0b2891622f8db39", 0x002F)`, `(FULL_168, "EMU1101-EXT Full 1.6.8", "dfec541bb319d039", 0x007F)`; Light: snapshot yes, policy no, CCL no; Full: all three; flags 0x3A / 0xFE; `supported()`.
  - Light 1.5.6 (`000F`), Full 1.6.7 (`001F`): no bit 5/6.
  - version alone gives nothing: a 1.6.8 identity with mask `003F` → snapshot yes, policy no; `001F` → neither.
  - unknown/inconsistent → `OtherFormat`: masks `0x0080`, `0x00FF`, `0x017F`, `0x8000`, `0x0020`, `0x0021`, `0x005F`, `0x006F`.
  - replace the old loop that treated `0x3F`/`0x2F` as unknown (they are known now).
  - an unknown EXT version (`1.6.9`, mask `007F`) is decoded and supported (support boundary unchanged), not listed.
  - OEM: a `0x64` RTN 04 and an `EXT` with format 6 stay non-identities (existing tests).

**Verify:** `cargo test -p openbms-proto maint`

## Task 2: `soc_snapshot.rs` (64/09)

**Files:** create `crates/openbms-proto/src/soc_snapshot.rs`; `lib.rs` (`pub mod soc_snapshot; pub use soc_snapshot::SocSnapshot;`)

```rust
pub const LEN: usize = 32;
pub const FORMAT: u8 = 1;
pub fn request(address: u8) -> Result<Vec<u8>>;               // address 0..=21, INFO [0x09]

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct SocSnapshot {
    pub status: u8, pub native_flags: u8, pub event6_raw: u8, pub event1: u8, pub event2: u8,
    pub soc_tenths: u16, pub current_ca: i16, pub pack_cv: u16,
    pub cell_max_mv: u16, pub cell_min_mv: u16, pub native_target_cv: u16,
    pub soc_rounded: u8, pub native_validity: u8, pub native_low: u16, pub native_high: u16,
    /// offsets 24–31; None for a pack without capability bit 6 (Light: zeros, never shown as running Full functions)
    pub ext: Option<ExtState>,
    /// a pack without bit 6 sent non-zero bytes at 24–31 (kept out of `ext`, shown as a note)
    pub ext_unexpected: bool,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ExtState { pub high: u16, pub low: u16, pub extra_wait: u8, pub candidate: u8, pub blocker: u8, pub mode: u8 }

#[derive(Debug, Clone, Copy, PartialEq, Eq)] pub enum Candidate { None, FinalCorrection, ExtraWait, Unknown(u8) }
#[derive(Debug, Clone, Copy, PartialEq, Eq)] pub enum Blocker { None, Inputs, Spread, Discharge, Waiting, VoltageDwell, CurrentDwell, NativeGates, Unknown(u8) }
#[derive(Debug, Clone, Copy, PartialEq, Eq)] pub enum EvaluatedMode { Oem, Monitor, Active, Suspended, Unknown(u8) }
impl Candidate { pub fn of(b: u8) -> Self }  // likewise Blocker::of, EvaluatedMode::of
impl SocSnapshot {
    pub fn native_full(&self) -> bool;      // native_flags & 0x02
    pub fn waiting(&self) -> bool;          // event6_raw & 0x02
    pub fn limiter_feedback(&self) -> bool; // event6_raw & 0x80
    pub fn spread_mv(&self) -> Option<u16>; // max - min, None when min > max (implausible)
}
/// Exactly format 1 with 32 bytes; `policy`: the pack's capability bit 6 (fills `ext`).
pub fn parse(info: &[u8], policy: bool) -> Result<SocSnapshot>;
```
JSON keeps raw codes (`candidate`, `blocker`, `mode` as `u8`); TS decodes them against the same tables (Task 9 vectors).

- [ ] Tests:
  - request frames: `request(0)` = `~20004664E00209FD2A\r`, `request(1)` = `~20014664E00209FD29\r`, `request(11)` = `~200B4664E00209FD18\r`; `request(22)` is an error.
  - reference vector (fw `snapshot()`): INFO `01100000000003DDFF9C16300DDE0DDE15E0631F001E07080000000000000000` with `policy=false` → status 16, soc 989, current −100, 5680, 3550, 3550, 5600, 99, 31, low 30, high 1800, `ext None`, `ext_unexpected false`; parsed through the frame `~20004600C040…F044\r` via `frame::parse` (LENGTH `C040`, 82 frame bytes).
  - Full vector `01820282000003E8FF06163A0DE90DDD15E0641F000C07090598001801020602`, `policy=true` → status 0x82, native full, waiting, limiter feedback, SOC 1000, current −250, 5690, 3561/3549 (spread 12), native 5600, rounded 100, validity 31, native low 12, native high 1801, ext high 1432, low 24, extra wait 1, candidate ExtraWait, blocker CurrentDwell, mode Active.
  - positive current `+250` cA (`00FA`) and `0x7FFF`/`0x8000` (i16 bounds) decode with sign.
  - same Light vector with byte 24 = 1 → `ext None`, `ext_unexpected true`.
  - every candidate 0–2, blocker 0–7, mode 0–3 maps to its variant; 3 / 8 / 4 and extra wait 2 → `Unknown(n)` (parse still Ok; D3).
  - errors: length 31 and 33, format 0 and 2.
  - SOC cases: 989, 990, 999, 1000 decode to 98.9/99.0/99.9/100.0 (`soc_tenths`); native full independent of SOC (flags 0x02 with SOC 989 and flags 0 with 1000); waiting independent of native full.

**Verify:** `cargo test -p openbms-proto soc_snapshot`

## Task 3: `full_detect.rs` (64/0A, 64/0B, limits)

**Files:** create `crates/openbms-proto/src/full_detect.rs`; `lib.rs`.

```rust
pub const MIN_MV: u16 = 3510; pub const MAX_MV: u16 = 3590; pub const STEP_MV: u16 = 10;
pub const SPREAD_MAX: u8 = 100; pub const LEN: usize = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)] #[serde(rename_all = "lowercase")]
pub enum Mode { Oem, Monitor, Active }
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)] #[serde(rename_all = "lowercase")]
pub enum Effective { Oem, Monitor, Active, Suspended }

/// A valid setting; OEM carries 0/0.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Setting { pub mode: Mode, pub threshold_mv: u16, pub spread_mv: u8 }
impl Setting {
    pub const OEM: Setting;
    pub fn new(mode: Mode, threshold_mv: u16, spread_mv: u8) -> Result<Self>; // OEM requires 0/0; else 3510..=3590 step 10, spread 0..=100
    pub fn code(&self) -> u8;            // (threshold - 3000) / 10, 0 for OEM
    pub fn info(&self) -> [u8; 4];       // [0x0B, mode, code, spread]
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Policy { pub setting: Setting, pub effective: Effective }

pub fn read_request(address: u8) -> Result<Vec<u8>>;
pub fn set_request(address: u8, s: &Setting) -> Result<Vec<u8>>;
/// Exactly the reference shape (`client` 155–163).
pub fn parse(info: &[u8]) -> Result<Policy>;
/// `parse` of a set's answer: mode, code and spread must be the ones sent.
pub fn parse_set(info: &[u8], sent: &Setting) -> Result<Policy>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)] #[serde(rename_all = "kebab-case")]
pub enum Refusal { Denied, Invalid, Persistence }   // RTN 04, 05, 08
impl Refusal { pub fn of_rtn(rtn: u8) -> Option<Self> }

/// The live parameters the firmware checks (raw units: mV, cV, counts, %).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Limits { pub cells: u8, pub p80: u8, pub p2_mv: u16, pub p3_mv: u16, pub p4_mv: u16, pub p14_cv: u16 }
impl Limits { pub fn of(p: &crate::Parameters) -> Self }   // indices 2, 3, 4, 14, 65, 80 raw

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)] #[serde(tag = "id", rename_all = "kebab-case")]
pub enum Violation {
    Cells { n: u8 }, P80 { v: u8 },
    NotBelowP4 { mv: u16, p4: u16 }, NotAboveP3 { mv: u16, p3: u16 }, NotAboveP2 { mv: u16, p2: u16 },
    NotBelowP14 { pack_cv: u32, p14: u16 }, NotBelowCvl { pack_cv: u32, cvl_dv: u16 },
}
pub fn local_cvl_dv(p14_cv: u16) -> u16;            // ((p14 as u32 + 5) & 0xFFFF) / 10
pub fn pack_cv(cells: u8, threshold_mv: u16) -> u32; // cells * (threshold / 10)
/// Every failed condition (empty: the firmware's checks pass); OEM: always empty.
pub fn check(s: &Setting, l: &Limits) -> Vec<Violation>;
/// What the firmware would report as effective for a stored setting under `l` (Monitor → Oem, Active → Suspended when `check` fails).
pub fn effective_for(s: &Setting, l: &Limits) -> Effective;
```

- [ ] Tests:
  - frames equal the reference table above (all six `0B` rows, `0A` at 0/1/11); LENGTH `8008`, 26 characters; `read_request(22)`, `set_request(22, …)` errors.
  - `Setting::new` accepts 3510 and 3590, every step between; rejects 3500, 3600, 3555, 3515, 0 (Monitor), spread 101; OEM only with 0/0 (`Setting::new(Oem, 3550, 0)` error); spread 0, 1, 30, 100 accepted.
  - `parse`: the six decoded replies of the reference table; rejects the seven rejected INFOs; wrong length 4/6, format 2; `parse_set` against `0B 02 37 1E` accepts `0102371E02` and `0102371E03`, rejects `0101371E01` and `0102381E02`.
  - a CCL-shaped answer `0101010114` (`[01, 01, 01, 01, 14]`) is rejected by `parse` (code 01 invalid) — documents that a late 64/07 answer cannot pass as 64/0A.
  - `Refusal::of_rtn(4/5/8)`, none for 0, 2, 6.
  - limits, base `Limits { cells 16, p80 96, p2 3000, p3 3100, p4 3650, p14 5760 }`: 3510→5616, 3520→5632, 3550→5680, 3570→5712, 3590→5744 cV all valid; requirement examples in V: 56.16, 56.32, 56.80, 57.12, 57.44.
  - every firmware bad case of `soc_tests` `settings()` with Active 3550/30 gives the named violation and `effective_for == Suspended`: P4 3550 (`NotBelowP4`), P2 3550 (`NotAboveP2`), P3 3550 (`NotAboveP3`), P14 5680 (`NotBelowP14`), P14 5684 (`NotBelowCvl`, cvl 568), P14 65531 (cvl 0), P14 65535 (cvl 0), N 6, N 17, P80 69, P80 100; P14 5685 valid (cvl 569); Monitor with the same cases → `effective_for == Oem`.
  - OEM `check` empty under every bad limit (OEM bypasses the limits; the UART1 gate still applies, F1).
  - `local_cvl_dv`: 5760→576, 5684→568, 5685→569, 5675→568, 65530→6553, 65531→0, 65535→0.
  - N 7/8/15/16 with `pack_cv` 7·355 … valid (fw `voltage()` set).
  - generated vectors: a test writes `app/src/generated/fulldetect.vectors.json` (settings, limits, violations, cvl) under `UPDATE_ACCESS=1` and asserts it is current, like `the_ui_catalog_is_current`.
  - isolation (like `ccl::the_oem_block_has_no_room_for_it`): A1 ASCII/binary frames of a block unchanged, no `4664` inside; `params::DEFINITIONS.len() == 87`.

**Verify:** `cargo test -p openbms-proto full_detect`

## Task 4: Build registry (`known.rs`, `params.ts`)

**Files:** `crates/openbms-flash/src/known.rs`, `app/src/params.ts` (`RELEASE_FLAGS`), `app/src-tauri/src/firmware.rs` (tests only)

- [ ] Append, after Full 1.6.7, keeping TEMP last:

```rust
// EMU1101-EXT Light 1.5.7: 1.5.6 plus the live SOC snapshot 64/09 (capability bit 5, mask 002F)
PatchBuild { name: "EMU1101-EXT Light 1.5.7", base: [16, 6, 13], patch: [1, 5], patch_rev: 7, ext_format: 5, flags: 0x3A, read_caps: 0x002F,
    build_id: "b0b2891622f8db39", code_sha256: "86af6b4c2933a3cc35131c04657424668f98abec4ce0f6fe23da897e9e9a9ce7",
    ehex_sha256: "ff65c0ffb4a48f9e543745344f9fd4729ee92e259c5177c6284fd8f69b2de7c5" },
// EMU1101-EXT Full 1.6.8: 1.6.7 plus the snapshot and the per-pack full detection 64/0A–0B (bits 5/6, mask 007F)
PatchBuild { name: "EMU1101-EXT Full 1.6.8", base: [16, 6, 13], patch: [1, 6], patch_rev: 8, ext_format: 5, flags: 0xFE, read_caps: 0x007F,
    build_id: "dfec541bb319d039", code_sha256: "926e1100f2d28ce883f1a268e8ff56037456e9646476c1db301f180272e65331",
    ehex_sha256: "967e2dc7f5d9ae81b88b1076fce844884334c0931c08f24c4f1eb97570dfa145" },
```
- [ ] Update the `PATCH_BUILDS` doc comment (nine releases; masks 000F/001F/002F/007F).
- [ ] `params.ts` `RELEASE_FLAGS`: `["EMU1101-EXT Light 1.5.7", 0x3a, [1, 5]]`, `["EMU1101-EXT Full 1.6.8", 0xfe, [1, 6]]` (checked by `the_export_names_every_listed_build`).
- [ ] Tests: `the_listed_builds_answer_exactly_their_release_identity` gets both rows (info hex, code hash, `patch_image`, `patch_build`, `caps()`); ehex hashes asserted; CCL list becomes `["EMU1101-EXT Full 1.6.7", "EMU1101-EXT Full 1.6.8"]`; new lists for bit 5 (`Light 1.5.7`, `Full 1.6.8`) and bit 6 (`Full 1.6.8`). `firmware.rs` test at 1412: Light 1.5.7 not taken for Full 1.6.8 by build ID.
- [ ] One-off local check (not committed, no file copied): `cargo run -p openbms-flash -- dry-run "$FW/local/releases/EMU1101-EXT_Full_1.6.8.ehex"` and the Light file report the listed names (confirms `code_sha256` = decoded code hash). Record the outcome in the task notes only.

**Verify:** `cargo test -p openbms-flash known && cargo test -p openbms-monitor firmware`

## Task 5: Access catalog (`access.rs`) and generated catalog

**Files:** `crates/openbms-proto/src/access.rs`, `app/src/generated/access*.json` (regenerated), `app/src/access.ts`, `tools/access_help.py`, `app/src/i18n.access.json`, `app/src/access.test.ts`, `tools/test_access_help.py`

- [ ] Actions (kebab): `ReadSocSnapshot` (`read-soc-snapshot`), `ReadFullDetect` (`read-full-detect`), `WriteFullDetect` (`write-full-detect`); `ALL: [Action; 37]` after `WriteCclStep`; `writes()` lists both reads as non-writes.
- [ ] Routes (no `MasterOnly`, every pack at its own address):

```rust
const CAP_SNAPSHOT_FW: &[Firmware] = &[Firmware::ReadCap { mask: 1 << CAP_SOC_SNAPSHOT }];
const CAP_FULL_DETECT_FW: &[Firmware] = &[Firmware::ReadCap { mask: 1 << CAP_FULL_DETECT }];
r(A::ReadSocSnapshot, U0, "ASCII 64/09", CAP_SNAPSHOT_FW, QUIET, true),
r(A::ReadSocSnapshot, U1, "ASCII 64/09", CAP_SNAPSHOT_FW, &[], true),
r(A::ReadFullDetect, U0, "ASCII 64/0A", CAP_FULL_DETECT_FW, QUIET, true),
r(A::ReadFullDetect, U1, "ASCII 64/0A", CAP_FULL_DETECT_FW, &[], true),
r(A::WriteFullDetect, U0, "ASCII 64/0B", CAP_FULL_DETECT_FW, QUIET, true),
r(A::WriteFullDetect, U1, "ASCII 64/0B", CAP_FULL_DETECT_FW, WRITE_RELEASE, true),
```
- [ ] `CAP_SINCE` per line (D11): `pub const CAP_SINCE: [(u8, &[[u8; 3]]); 7]` = bits 0–3 `&[[1,5,4],[1,6,4]]`, bit 4 `&[[1,6,7]]`, bit 5 `&[[1,5,7],[1,6,8]]`, bit 6 `&[[1,6,8]]`. Catalog `cap_since` becomes `{bit: [V3, …]}`, `caps` gains `soc_snapshot`, `full_detect`. The `the_ui_catalog_is_current` fact walk adds caps `Some(0x002F)`, `Some(0x007F)`.
- [ ] `access.ts`: `CAP_FROM: Record<string, V3[]>`; `capFrom` returns the list; `RouteNeed.patch` becomes `V3[] | null` (one per line, keeping the highest of several firmware needs per line); `needText` joins „ab EMU1101-EXT Light 1.5.7 / Full 1.6.8“. Same in `tools/access_help.py`. `i18n.access.json`: `capKind` `c6: "feature"` (bit 5 stays "read"); names `c5` „Live-SOC-Snapshot“ / „live SOC snapshot“, `c6` „Vollerkennung“ / „full detection“.
- [ ] `ACCESS_HINTS`: `"fd.hint": ["read-full-detect", "write-full-detect"]`, `"fd.feedHint": ["write-full-detect"]`, `"fdl.hint": ["read-soc-snapshot"]`.
- [ ] Rust tests (`the_full_detection_follows_bits_5_and_6_and_its_write_bit_0`): `ready(ReadSocSnapshot, U1)` with caps 0x2F; blocked with 0x1F; unknown with None; `ReadFullDetect` blocked with 0x2F, ready with 0x7F; `WriteFullDetect` U1 ready with Group0 0x01, blocked with 0xFE (reason `Bit{0,0,want:true,known:Some(false)}`), unknown with None; U0 ready with Group0 0xFE (only `QuietBus` note); both at address 3 (no master rule); view only blocks the write, not the reads; routes per action `[(U0,true),(U1,true)]`; no route of the three has `MasterOnly`; CCL routes unchanged (existing test).
- [ ] TS tests: `need("read-soc-snapshot","uart1") === "ab EMU1101-EXT Light 1.5.7 / Full 1.6.8"`, `need("write-full-detect","uart1") === "ab EMU1101-EXT Full 1.6.8"`, CCL still „ab EMU1101-EXT Full 1.6.7“, history still names 1.5.4 (and 1.6.4); vectors reproduce.

**Verify:** `UPDATE_ACCESS=1 cargo test -p openbms-proto the_ui_catalog_is_current && cargo test -p openbms-proto && cd app && npx vitest run src/access.test.ts && cd .. && python3 -m unittest discover -s tools`

## Task 6: Transport (`openbms-transport`)

**Files:** `crates/openbms-transport/src/lib.rs`

```rust
/// 0x64/09 of the pack at `address` (capability bit 5; changes nothing); `policy`: its bit 6.
pub fn soc_snapshot(&mut self, address: u8, policy: bool) -> Result<openbms_proto::SocSnapshot>;
/// 0x64/0A (capability bit 6; changes nothing): only the exact five-byte policy answer counts.
pub fn full_detect(&mut self, address: u8) -> Result<openbms_proto::full_detect::Policy>;
/// 0x64/0B, sent once, never repeated: like `set_ccl_step` (RTN 04/05/08 without INFO is a refusal; anything else after sending is unclear).
pub fn set_full_detect(&mut self, address: u8, s: &openbms_proto::full_detect::Setting) -> std::result::Result<openbms_proto::full_detect::Policy, SwitchFailure>;
```
`fits` predicates: `soc_snapshot::parse(i, policy).is_ok()`, `full_detect::parse(i).is_ok()`, `full_detect::parse_set(i, s).is_ok()`.

- [ ] Scripted tests (pattern of `the_ccl_step_counts_only_its_exact_answer_and_a_refusal_without_info`): good answers; RTN 04/05/08 without INFO → `sent: true`, not unclear; RTN 05 with INFO → unclear; foreign address answer → unclear/timeout; bad checksum (flip last hex digit) → not accepted; truncated frame → `Incomplete`; silence → `Timeout`; a CCL 5-byte answer to a 0A → not accepted; an echo of the request is skipped; invalid setting sends nothing (`sent: false`); a snapshot of 31/33 bytes → layout error; a disconnect after sending → unclear.

**Verify:** `cargo test -p openbms-transport`

## Task 7: Backend commands (`app/src-tauri/src/full_detect.rs`)

**Files:** create `app/src-tauri/src/full_detect.rs`; `lib.rs` (`mod full_detect;`, register `full_detect::soc_snapshot_read`, `full_detect::full_detect_read`, `full_detect::full_detect_write`); `bms_memory.rs` `flows()` (`A::ReadSocSnapshot | A::ReadFullDetect | A::WriteFullDetect => BOTH`)

Model on `ccl.rs` with the address as parameter (trait `FdIo` with `channel`, `ext_info(addr)`, `snapshot`, `policy_read`, `policy_set`, `serial(addr)`, `params(addr)`; impls for `uart1_id::Conn` and an `Ascii` wrapper; script in tests).

```rust
#[derive(Serialize)] pub struct PackIdentity { pub version: String, pub build_id: String, pub read_caps: u16, pub flags: u8 }
#[derive(Serialize)] pub struct SnapshotRead { pub address: u8, pub gen: u64, pub at_ms: i64, pub identity: PackIdentity,
    pub snapshot: SocSnapshot, pub policy: Option<Policy> }
#[derive(Serialize)] pub struct FdRead { pub address: u8, pub gen: u64, pub at_ms: i64, pub identity: PackIdentity,
    pub policy: Policy, pub serial: Option<String>, pub limits: Option<Limits>, pub group0: Option<u8>, pub violations: Vec<Violation> }
#[derive(Serialize)] pub struct FdSaved { pub address: u8, pub gen: u64, pub policy: Policy, pub serial: String }
#[derive(Deserialize)] pub struct SettingIn { pub mode: Mode, pub threshold_mv: serde_json::Value, pub spread_mv: serde_json::Value }

#[tauri::command] pub async fn soc_snapshot_read(state, address: u8) -> Result<SnapshotRead, String>;
#[tauri::command] pub async fn full_detect_read(state, address: u8) -> Result<FdRead, String>;
#[tauri::command] pub async fn full_detect_write(state, installation: Option<String>, address: u8, setting: SettingIn,
    expected: String, build_id: String, gen: u64) -> Result<FdSaved, String>;
```

Rules:
- [ ] All three: `crate::bms_io_allowed(&state)?` first (MQTT refused in the backend); `PackAction::read/write(…, address, "fd_…")`; `on_bus(action, bus)?`; every exchange in one `with_link` on that link.
- [ ] Snapshot: fresh `64/03` at `address` (supported and bit 5, else `fd-no-cap`; silence → `fd-silent` on UART0, `fd-no-answer` on UART1); `64/09` with `policy = cap(6)`; with bit 6 also `64/0A` (failure → `policy: None`, not an error).
- [ ] Read: fresh `64/03` (bit 6), the pack's String 2 (`serial::canonical`), `64/0A`, fresh `0x47` at `address` (address byte checked; `Limits::of`, `group0 = function_switches[0]`; failure → `limits: None`, `group0: None`), `violations = check(&policy.setting, &limits)` when limits are known; `profile::observe_board(state, link, address, serial)`.
- [ ] Write: value parsing before anything (`SettingIn` → `Setting::new`; non-integer, Boolean, string, null, fraction, out of range → `fd-bad-value`); `gen != link.gen` → `fd-stale`; then per channel:
  - UART1: precheck `not_ready(Uart1, profile facts of address)` (copy of `ccl::not_ready` generalised to an action + address); `expected_board(state, inst, address, expected)` (`current_board(inst, address)`); `uart1_id::prepare(state, link, address, Expected::Board(&stored))`; `run_session`: `identity()`, fresh `64/03` (bit 6 and `build_id_hex() == build_id`, else `fd-build-changed`), fresh binary `0x47` (address, Group0 bit 0 via `access::decide` → `write-locked`), `check()` non-empty and mode ≠ OEM → `fd-invalid` with the violations, else one `set_full_detect`, then one separate `full_detect` read; equal setting → `FdSaved`; differing → `fd-readback-differs` with `now`; read failed → `fd-readback-failed`.
  - UART0: `expected_board`, `bank::check_target(state, link, address)` (unchecked → `unchecked`), fresh `64/03` (bit 6, build), ASCII String 2 of `address` == expected (`board-changed`), fresh ASCII `0x47` (limits), check, one set, one read.
  - Refusals after sending: RTN 04 `fd-denied`, RTN 05 `fd-invalid-fw`, RTN 08 `fd-persist`, other/unclear `fd-unknown`; each followed by exactly one `64/0A` read reported as `now` (none when it fails). Never a second `64/0B`.
- [ ] Errors are JSON `{"kind":"uart1","error":"fd-…", "now":…, "violations":[…]}` (`uart1_refusal` style).
- [ ] Tests with a scripted `FdIo` (use `uart1_id::tests::{block, board, facts, with_group0, Bank}`), counting frames per address:
  - mixed bank: address 0 Full 1.6.8, 1 Full 1.6.8, 2 Light 1.5.7, 3 Full 1.6.7, 4 no `64/03` (RTN 04): read at 2 → `fd-no-cap` and only `64/03` sent; snapshot at 2 ok with `ext None`; at 3 and 4 → `fd-no-cap`, nothing but `64/03` sent.
  - master and slave: a write at address 1 sends frames only to 1 (no frame to 0, no replication); a write at 0 sends nothing to 1.
  - Group0 0x01 → write sent; 0x00 → `write-locked`, no `64/0B`; UART0 path with Group0 0x00 → sent.
  - fresh 0x47 with P14 5684 (16S, 3550) → `fd-invalid` with `NotBelowCvl{cvl_dv:568}`, no `64/0B`; OEM write under the same limits → sent.
  - RTN 04/05/08 → named key + one readback; timeout after sending → `fd-unknown`, exactly one `64/0A`, zero further `64/0B`.
  - readback `0101371E01` after sending Active 3550/30 → `fd-readback-differs` with `now`; readback silent → `fd-readback-failed`.
  - acknowledgement `0102371E03` (suspended) for Active: saved, effective suspended returned (the firmware is the authority).
  - `gen` mismatch → `fd-stale`, nothing sent; build ID changed → `fd-build-changed`; String 2 of another board → `board-changed`.
  - bad JSON values (`"3550"`, `3550.5`, `true`, `null`, `3600`, spread `101`) → `fd-bad-value`, nothing sent.
  - MQTT source → `bms_io_allowed` refusal for all three commands.
  - a write reservation on address 1 does not block a read of address 2; a second write on 1 meanwhile → `pack-busy`.

**Verify:** `cargo test -p openbms-monitor full_detect && cargo clippy --workspace -- -D warnings`

## Task 8: TS API, demo, pure rules

**Files:** `app/src/api.ts`, `app/src/fullDetect.ts`, `app/src/fullDetectLive.ts`, tests `app/src/fullDetect.test.ts`, `app/src/fullDetectLive.test.ts`, `app/src/control.ts` (error keys)

- [ ] `api.ts`: types mirroring Task 7 (`SocSnapshot`, `FdPolicy`, `FdRead`, `FdSaved`, `SnapshotRead`, `FdLimits`, `FdViolation`); `socSnapshotRead(address)`, `fullDetectRead(address)`, `fullDetectWrite(installation, address, setting, expected, buildId, gen)`. Demo API: in-memory fixtures for the requirement's mixed bank (00 Full 1.6.8 Monitor 3550/30, 01 Full 1.6.8 Active 3520/20, 02 Light 1.5.7 snapshot only, 03 Full 1.6.7, 04 OEM); demo write runs `fullDetect.check` and returns a readback, nothing stored.
- [ ] `control.ts` error kinds: `fd-bad-value | fd-no-cap | fd-no-answer | fd-silent | fd-malformed | fd-invalid | fd-invalid-fw | fd-denied | fd-persist | fd-unknown | fd-readback-differs | fd-readback-failed | fd-stale | fd-build-changed`.
- [ ] `fullDetect.ts`:

```ts
export const FD_MIN_MV = 3510, FD_MAX_MV = 3590, FD_STEP_MV = 10, FD_SPREAD_MAX = 100;
export type FdMode = "oem" | "monitor" | "active";
export interface FdSetting { mode: FdMode; threshold_mv: number; spread_mv: number }
/** The fields as typed (threshold "3,550" V or mV per the field's unit, spread "" = disabled): null for anything invalid. */
export function settingOf(mode: FdMode, thresholdText: string, spreadText: string): FdSetting | null;
export const localCvlDv = (p14cv: number): number => Math.floor(((p14cv + 5) & 0xffff) / 10);
export const packCv = (cells: number, mv: number): number => cells * Math.floor(mv / 10);
export function check(s: FdSetting, l: FdLimits): FdViolation[];          // same rules and order as Rust
export type FdValidation = { state: "ok" } | { state: "invalid"; violations: FdViolation[] } | { state: "unknown"; why: "no-limits" | "stale" };
/** Client check against the pack's fresh read (`FdRead.limits`, same link and gen); never "ok" without it. OEM: always ok. */
export function validate(s: FdSetting, read: FdRead | null, linkGen: number): FdValidation;
export function effectiveText(p: FdPolicy): { key: string; tone: "ok" | "warn" | "alarm" }; // suspended: alarm; monitor→oem: warn
/** A value belongs to: link, profile gen, address, build ID; any change drops it. */
export const fdKey = (linkKey: string, gen: number | undefined, address: number | null, buildId: string | undefined): string;
```
- [ ] `fullDetectLive.ts`:

```ts
export type Why = { key: string; params?: Record<string, unknown>; tone?: "warn" | "alarm" };
/** Statements that follow from the snapshot alone (and the policy when read): never a claim beyond the data. */
export function whyNotFull(s: SocSnapshot, p: FdPolicy | null, cells: number | null): Why[];
export function progress(s: SocSnapshot): { label: string; n: number; of: number; done: boolean; ext: boolean }[]; // native validity /30, native V /1801, native I /31, EXT V /1801, EXT I /31 (EXT only with `ext`)
export const SNAPSHOT_STALE_MS = 30_000;
```
  Mapping: blocker 1 (+ `limiter_feedback` → `fdl.why.event6bit7`, + mode 3 → `fdl.why.suspended`), 2 spread `{spread, max}`, 3 discharge `{current}`, 4 waiting (native vs extra), 5 `pack_cv < pack target` → "Packspannung noch nicht erreicht" else "noch nicht lange genug gehalten n/1801", 6 `current ≥ 300` (or ≥ 280 with status bit 7) → "Ladestrom zu hoch" else "n/31", 7 "EXT-Bedingungen erfüllt, native Bedingungen/SOC entscheiden"; candidate 1/2 → "Kandidat, keine Bestätigung"; evaluated OEM: native-only statements (SOC ≥ 99.0 % with native full clear → "OEM überspringt die Korrektur ab 99,0 %"); 100 % never "voll erkannt"; Light: EXT statements absent; unknown codes → "unbekannt (n)".
- [ ] Tests: the Rust vectors (`fulldetect.vectors.json`) reproduce in TS (settings, CVL table, every violation); `settingOf` with 3510/3590/3500/3600/3555/"3,55" V/"3.550" V, spread ""/0/1/30/100/101; `validate` returns "unknown" without limits, with a read of another gen, and "ok" for OEM in every case; `effectiveText` for all 2×… combinations incl. Monitor→OEM and Active→suspended; `fdKey` changes on address, gen, build; `whyNotFull` for SOC 98.9/99.0/99.9/100 with native full set/clear, waiting set with native full clear, all candidate 0–3 and blocker 0–8 values, Event6.bit7 set, Light snapshot (no EXT lines), stale snapshot.

**Verify:** `cd app && npx tsc --noEmit -p . && npx vitest run src/fullDetect src/fullDetectLive`

## Task 9: Locks (`locks.ts`)

**Files:** `app/src/locks.ts`, `app/src/locks.test.ts`, `app/src/i18n.ts` (`lock.fd*`)

- [ ] `WriteKind` gains `"fd"`. Actions:
  - `fd.section` — visible on a direct bus connection (`source === "bus"`, `bus` can/pack, connected, `address != null`, `offered` = that pack's own proven bit 6 on this link); demo visible.
  - `fd.note` — the same place for a proven pack without bit 6: shows „nur Live-Diagnose“ (bit 5) or „keine konfigurierbare Vollerkennung“ (supported build without bits); hidden when nothing is proven.
  - `fd.recheck` — RS485-1/2 without an answer to the pack's `64/03` (like `ccl.recheck`).
  - `fd.read` — busy/held.
  - `fd.save` — `!chosen` → `lock.fdViewOnly`; busy; held; `!available` (no confirmed read) → `lock.fdUnread`; `!target` (no serial) → `lock.fdNoSerial`; `writeLocked` (UART1, fresh Group0 bit 0 off) → `lock.fdWriteLocked`; `!ready` (setting invalid) → `lock.fdBadValue`; `invalid` (client violations, mode ≠ OEM) → `lock.fdInvalid`; `unknownLimits` (no fresh limits, mode ≠ OEM) → `lock.fdNoLimits`; `same` → `lock.fdSame`.
  - `fd.feed` — over MQTT: a line „über Home Assistant nicht verfügbar (Feed v1 überträgt 64/0A nicht)“ when the feed's identity of that pack has bit 6.
  - `fdl.panel` — PackDetail: direct connection with that pack's bit 5 proven; over MQTT with bit 5 in the feed's identity: visible, read-only note instead of values.
  - `fdl.refresh` — busy; source mqtt → hidden.
- [ ] Tests for each branch, including: OEM save allowed with `invalid` and `unknownLimits`; UART0 ignores `writeLocked`; demo: save allowed, nothing stored (api demo).

**Verify:** `cd app && npx vitest run src/locks.test.ts`

## Task 10: UI — Parameters section (per pack)

**Files:** create `app/src/components/FullDetectSection.tsx`; `app/src/views/Parameters.tsx`; `app/src/i18n.ts` (`fd.*`)

- [ ] Place `<FullDetectSection address={chosen} … locked={section("fd")} onBusy={busyFor("fd")} />` inside `<PackScope.Provider value={chosen}>`, directly after `HardStopLine` (both concern recharge waiting). Not under `MasterHead`; `CclStepSection` stays where it is, untouched.
- [ ] Capability: `packFirmware(chosen, profile, probes[chosen]).caps` (CAN socket master from the profile, every other pack from its probe of this gen), else `useReadCaps(chosen, …)` with `askBitsAgain` for the recheck — the identity of exactly this pack on this link.
- [ ] On a key change (`fdKey`: link, gen, address, build) drop everything, then read once (`api.fullDetectRead(chosen)`); a result whose `address`/`gen` differ from the current ones is dropped (generation counter as in `CclStepSection`). Reading on view load is a read only.
- [ ] Shows: identity line (version, build); stored mode; effective mode (`effectiveText`, suspended in `text-alarm` with explanation, Monitor→OEM in `text-discharge`); Group0 bit 0 status on the CAN socket („Schreiben über die CAN-Buchse gesperrt (Funktionsschalter 0, Bit 0)“, never changed by the app).
- [ ] Controls: Segmented OEM / Monitor / Active; threshold select 3,510–3,590 V in 0,010 steps (no free text; no preselected write); computed pack value `N × threshold` from `limits.cells` („16 × 3,550 V = 56,80 V“), local CVL and P14 shown with the headroom; spread select „aus“ / 1–100 mV; for OEM the threshold/spread fields disabled and shown as „—“. Fields initialise from the read, never from defaults.
- [ ] Validation lines from `validate`: each violation in words with its numbers („16 × 3,550 V = 56,80 V liegt nicht unter der gerundeten CVL 56,80 V (P14 56,84 V)“); unknown limits → „Parameter nicht frisch gelesen: Prüfung offen, die Firmware entscheidet“.
- [ ] Buttons: „Erneut lesen“ (head reload), „Speichern“ (explicit; `lockProps(decideUi("fd.save", …))`); after a save the readback replaces the shown value; errors show the message plus the `now` value, then a fresh read (like CCL).
- [ ] Optional read-only overview (explicit click „Alle Packs lesen“): sequential `fullDetectRead` for every listed pack, table address · firmware · stored · effective · threshold · spread, cached by `fdKey`; no write.
- [ ] Hint `accessHint(t, "fd.hint")`; `InfoIcon` → `topic.fullDetect`.

**Verify:** `cd app && npx tsc --noEmit -p . && npm test`; visual check in Task 13.

## Task 11: UI — live diagnosis in PackDetail

**Files:** create `app/src/components/FullDetectLive.tsx`; `app/src/views/PackDetail.tsx`; `app/src/i18n.ts` (`fdl.*`)

- [ ] A `Panel` „Vollerkennung (live)“ after the alarms panel, visible per `fdl.panel`. Reads `api.socSnapshotRead(p.address)` on open, then every 10 s while the view is open and the document visible; manual refresh; no read while a write on that pack runs (`pack-busy` → keep last, mark „veraltet“). Values older than `SNAPSHOT_STALE_MS` or from another `gen`/address are marked stale or dropped.
- [ ] Shows: internal SOC with one decimal and rounded SOC; signed current; pack voltage; highest/lowest cell and spread; native full threshold (pack and per cell via measured cell count, labelled); configured EXT threshold (per cell and `N ×`) when the policy was read; native full flag; recharge waiting (Event6.bit1); extra EXT waiting; progress bars from `progress()` („Spannungsbedingung 1432 / 1801“, „Niedrigstrombedingung 24 / 31“, „Auswertungszyklen, nominal etwa 1 s, keine Countdown-Garantie“); last candidate, last blocker, evaluated mode; `whyNotFull` list; Event6.bit7 hint box (`text-discharge`) when set: may block the extended detection, no workaround offered.
- [ ] Light: EXT rows replaced by „bei Light nicht vorhanden“; Full 1.6.7/OEM: panel hidden; MQTT: note per `fdl.panel`.
- [ ] `InfoIcon` → `topic.fullDetectLive`; Event6 hint → `topic.event6bit7`.

**Verify:** `cd app && npx tsc --noEmit -p . && npm test`

## Task 12: Help texts, docs, changelog

**Files:** `tools/gen_help.py`, `tools/param_help.py` (only if a switch text mentions the new builds), regenerated `help/`, `README.md`, `CHANGELOG.md`, `docs/exchange/openbms-feed-v1.md`, `AGENTS.md` (project instruction file in the working tree; `CLAUDE.md` is deleted there — do not resolve that rename, only keep the layout list current in the file that exists)

- [ ] `topic.fullDetect` (DE/EN): why OEM stays at 99 % (correction and native full flag only below 99.0 %; 99.0/99.9/100 % skip both), SOC vs internal full flag, full detection vs waiting, soft vs hard stop (link `topic.hardStop`), OEM/Monitor/Active, stored vs effective (suspended Active, Monitor effective OEM), 99.9 % can wait correctly, separate 30-min voltage and low-current counters (1801 and 31 cycles, ~1 s each, no guarantee), cell spread (example: 16 × 3.550 V vs 3.350 + 14 × 3.563 + 3.568 V, both 56.80 V, 218 mV spread), per pack vs CCL master only (link `topic.cclStep`), invalid parameters (examples of the CVL rule at P14 56.84 V), charge limit vs overvoltage protection, the threshold table 3.510–3.590 V at 16S / P14 57.60 V, no reboot, nothing in parameter files/replication, ways `{ACCESS:read-full-detect,write-full-detect}`, gate `{GATE:0.0}`.
- [ ] `topic.fullDetectLive`: every field, progress semantics, candidate ≠ confirmation, 100 % ≠ proof, Light zeros, snapshot not atomic and without device time, `{ACCESS:read-soc-snapshot}`.
- [ ] `topic.event6bit7`: GPIO14 can set raw Event6.bit7 without a limiter request, OEM 0x44 hides it, a permanent bit keeps the EXT counters at zero (blocker 1), check in Monitor before Active, no workaround in the app.
- [ ] Related links: `topic.firmwareProfile`, `topic.patchGates`, `topic.hardStop`, `topic.cclStep`, `topic.mqtt` (add „Vollerkennung über Feed v1 nicht verfügbar“ to its "What does not" item).
- [ ] `topic.firmwareProfile`/`topic.patchGates`: capability list with 0020/0040; supported builds now Light 1.5.4–1.5.7, Full 1.6.4–1.6.8.
- [ ] README compatibility paragraph (line ~107): listed builds incl. Light 1.5.6/1.5.7, Full 1.6.6–1.6.8; one feature line each.
- [ ] `CHANGELOG.md`: new `## Unreleased` with lines for: recognition of Light 1.5.7 / Full 1.6.8; per-pack full detection section; live diagnosis panel; MQTT note.
- [ ] `docs/exchange/openbms-feed-v1.md` "Left open": v1 carries neither 64/09 nor 64/0A; the Monitor shows nothing invented.
- [ ] `python3 tools/gen_help.py` (also regenerates `app/src/generated/`), `python3 -m unittest discover -s tools`.

## Task 13: Verification, reviews, add-on prompt

- [ ] Reference cross-check (independent of the Rust code): a scratchpad script runs `python3 -I -B check.py "$FW/mod/tools/device/maintenance_client.py" app/src/generated/fulldetect.vectors.json`: for every setting vector `client.request("set-soc-policy", …)` equals the Rust frame; every policy reply decodes equally with `client.parse_soc_policy`; every snapshot vector with `client.parse_soc_snapshot` (except the D3 unknown-code vectors, expected to be rejected by the client); the identity vectors with `client.parse_info`. The Rust test exports the frames into the vectors file so the script compares bytes, not re-implementations.
- [ ] Full suites: `cargo test --workspace`, `cargo clippy --workspace -- -D warnings`, `cd app && npx tsc --noEmit -p . && npm test && npm run build`, `python3 tools/gen_help.py` (no diff after commit), `python3 -m unittest discover -s tools`.
- [ ] Regression list (all must stay green, add a test where missing): CCL step (`ccl.rs`, `CclStep.tsx`, `ccl.test.ts`), hard stop, OEM parameter import/export (TOML/XML) without any fd field, Function bits, multi-pack write/replication (no fd frame), flasher and dry-run (all nine builds + TEMP), MQTT feed decoding with masks 000F/001F/002F/007F, profile/probe flows of earlier builds.
- [ ] Visual check (`npm run dev`, demo data; then `npx tauri dev` without hardware) in DE and EN: Parameters for packs 00–04 of the demo bank, suspended and Monitor→OEM states, invalid combination texts, Light note, PackDetail live panel with Event6.bit7 set and a Light pack. Screenshots stay in the scratchpad.
- [ ] Independent implementation review (requirement §13): protocol errors, permissions, pack mix-ups, races, missing tests; then the Codex review loop (project memory). Fix confirmed findings, rerun the suites.
- [ ] Add-on prompt (deliver to the user, do not commit or touch the add-on repo): file in the scratchpad, content:
  - accept EXT05 masks `002F`/`007F` (today `0x0020` is "unknown capability"), with the client's consistency rule; keep HA entities of earlier builds unchanged.
  - new optional feed fields, additive within v1 (`"v":1` unchanged, consumers ignore unknown keys): `pack/<DIP>.r09 {"t": epoch ms after the answer, "hex": 64 hex chars of the 32-byte INFO}` for packs with bit 5, read at most every 60 s after the core reads (state the bus time per pack at 9600 Bd), `{"t","err":"busy|failed|unsupported"}` like other parts; `meta.packs[].fd {"t","hex": 10 hex chars of the 64/0A INFO}` for packs with bit 6, every 10 min, `null` after a definitive refusal or malformed answer, never older than 30 min.
  - optional read-only HA entities per pack (internal SOC 0.1 %, native full, waiting, extra wait, counters, candidate/blocker as enum sensors with unknown → `unknown`, stored/effective mode); no writable entity, no write over MQTT, no write on startup; units and device classes (SOC `%`, current `A` signed, voltages `V`, counters without unit).
  - compatibility: absent fields mean "not provided" (the Monitor shows "nicht übertragen"); bus quiet 200 ms with the feed on; tests with synthetic frames from this plan's reference tables.
- [ ] Final report to the user in German: what changed, discrepancies D1–D11, open hardware checks (Monitor traces at 3520/3550 mV, Event6.bit7 in the field).
