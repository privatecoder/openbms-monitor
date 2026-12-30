# Changelog

All notable changes of OpenBMS Monitor. Newest first; the app shows this file in its About view.

## Unreleased

- Failed serial reads keep unresolved bank warnings and recording holds in place. A replacement board needs a fresh identity check before confirmation or notification. Restricted MCP access waits for the RS485 bank to be confirmed again.
- MCP alarm summaries skip intervals inverted by clock skew and distinguish alarms active at the last observation from those active at the requested end time.

**New**

- MCP: `firmware_state` tells per pack which firmware the app saw on its current board, with the version proof, the patch of its last parameter read, an open bootloader record and the last flash, kept apart from earlier boards and never taken from a flash log alone. The app now keeps the firmware it sees per board (a database migration with a backup copy) and, for that, reads device information once per confirmed board on each connection, even if its serial number changes through the app; a pending bootloader record is shown only to the installation whose flash wrote it.
- MCP: `live_state` adds, while a pack's status is fresh, its operating state, MOSFET and heater switches, limits, event bytes and alarms by severity; also port voltage, raw and idle current, the energy counters (650 kWh marked as ambiguous), the master's state words, the firmware seen on this connection and whether the recorder records this installation now.
- MCP: new tools `system_rows` (the master's stored rows) and `recording_sessions` (sessions with bus and live or imported); `history_series` adds remaining capacity, ambient and power stage temperature, cycles and the master's cell extremes; the installation overview tells what is recorded for it and the span held; stored parameter states name the patch they were read under.
- MCP: new tool `pack_diagnostics` gives one pack's diagnostic as the user's own last read in the app gave it (full detection, live SOC snapshot, the master's CCL decrease step, access routes, memory diagnosis, calibration, stored state, clock), with its status, time and the build it was read under; it never asks the pack.
- MCP: `live_state` adds per pack which diagnostics were read on this connection and the hard stop as far as it is known, and the master's profile, marker and CCL step. The app's live endpoint speaks a new protocol version; an MCP client started before the update asks for a restart.
- MCP: new tools `diagnosis_history` (the saved resistance diagnosis), `device_history` (external balancers and their assignments in time), `events_summary` (alarms counted and their durations united per pack over at most 31 days) and `post_flash_check` (the latest update of each pack and what came of it); `firmware_logs` items carry that outcome. The app now keeps what came of an installation-bound flash (erase, transfer, identity, comparison, series stop, a later re-read) with its log (a database migration with a backup copy).
- MCP: the installation overview adds the notification and connection settings (numbers and fixed words only), neutral board references with their last confirmation, and the device assigned now; stored parameter states and the packs' archive name the board they were read from, a parameter state its place's last write.
- MCP: `live_state` adds the installation's open bootloader records, whether notifications can fire, the bank check's verdict per board, the connection's answer times and, for the Home Assistant source, the feed's state and what each pack's metadata carries; `pack_diagnostics` gives the feed's parameter block (without the device name).
- MCP: `live_state` adds the dashboard's bank totals (with what the master's values cover and the totals per group) and its live pair check; the live SOC snapshot names why the pack is not yet taken as full, as the pack view does.
- MCP: new tool `cell_limits` (the current the cells allow at the recorded temperatures and the parameters that leave the datasheet, per pack and, where comparable, for the bank); the installation overview gives the cells in parallel; `health_report` adds row counts, the quarter-hour temperature maxima on request and the verdict per pack against the others.
- MCP now tracks when a board took its place, with a maintenance database backup on upgrade. After an earlier swap, `cell_limits` marks readings as unclear until the next board change. Recording transfers preserve session boundaries and the recorded duration of open alarms.
- The recording now keeps per row whether a row is one answer or a minute, the switch and operating-state shares, the output voltage, the last full capacity, SOH and energy counters, and the master's discharge voltage limit and permissions; through compaction, merging and export/import, and for the MCP server (a database migration with a backup copy; rows from before have none).

## 0.4.7-beta — 2026-12-29

**New**

- EMU1101-EXT Light 1.5.7 and Full 1.6.8 are recognised and accepted as flash images. On both, the pack view shows *Full detection (live)*: internal SOC, full flag, recharge waiting, the qualification counters and why the pack is not taken as full yet.
- Full 1.6.8: a per-pack full detection under Parameters (OEM, Monitor or Active, with threshold and cell spread), checked against the firmware's own parameter rules before saving and saved one pack at a time with a read-back. New help pages for the full detection, its live view and Event6 bit 7.
- Read-only MCP server (`openbms-monitor --mcp`): an AI program such as Claude Code or Claude Desktop can read an installation's stored data (recording, health report, cell analysis, alarms, parameter states, BMS archive, firmware logs, cell datasheets, help) and the running app's live values, without writing anything or causing a bus request.
- About → AI access (MCP), off by default: share all or chosen installations, full serial numbers on request, an expert switch for numeric read-only SQL on the recording, the neutral labels the AI sees, the client entry with the app's path and a self-check. On Windows a failed update says to close AI programs first.
- Post-flash check after flashing from the pack bus panel: every address against its state before the flash (identity, version and any required firmware proof for a known image; serial number, parameters and charge for every image, so an unknown custom image confirms only restart, board and values), a re-read on the quiet bus, „Connect again“ with the installation's port and pack selection (also over Home Assistant) and the packs that do not answer.
- Recording per installation: all packs, a selection or no packs, and the master's values as their own switch (with no packs, only the enabled and available master values are recorded). An earlier app-wide pack filter moves to the installations that recorded, by a database migration with a backup copy; a notice says so once.

**Improved**

- Parameters: the pack picker stays usable while the maintenance marker is read, and the toolbar says why reading is locked. The multi-pack confirmation shows what each pack actually gets and which Group0 bits it keeps; "Read target now" reads an unread pack without closing the edit; columns of an earlier connection are labelled "before" with their read time.
- Parameters: a write whose read-back failed stays "Write unconfirmed". On that connection the pack is not edited, copied or written again until a fresh read compares the same board (a known BMS serial must match) or shows a different one, which releases it without confirming the write and discards an edit made for the old board. After reconnecting, an open write is a notice that can be dismissed.
- Parameter files are never overwritten (a second export gets a suffix), files of the same name open as separate columns, and broken TOML names its line.
- Firmware: progress, result and flash series stay when leaving the view, and leaving is locked while a flash holds the port. The result is green only after a successful transfer, restart, matching board and unchanged values, and for a known image also matching identity and version plus any proof it requires (an unknown custom image cannot be verified by version); otherwise it names the open check; the series and the installation's flash log follow the same rule.
- Flash series: the confirmation names a custom image with file name, checksum and port and closes when image, search, port or targets change; a stopped series names the pack and why; the summary counts verified, stopped and not reached packs.
- Maintenance: „Release master“ is locked (also in the backend) while a flash series of the installation is confirmed or running and needs a whole DIP slave count 0–15; flashing is locked while the port shows another installation's master.
- Pack bus panel: never stops a running monitor by itself, and says per pack whether its serial number was read, is missing, blank or shared.
- Sidebar: a gateway known for another installation is suggested with "Use it" instead of switching; "View only" keeps no address, port, bus, pack choice or broker; packs found outside a fixed selection join only after "Poll them too"; polled and answering addresses are shown, and "Search the whole bus" searches again while connected.
- Dashboard: bank totals name their source (the master, the sum of the packs, or the master's own pack while halted); datasheet cell limits are compared with the master's only when the listed packs are exactly the ones it polls.
- Diagnosis and pack details use only packs with current values and name the ones left out.
- History: an export names its scope, takes the master's values as their own choice and never overwrites a file; master-only recordings are charted and exported.
- BMS history over the CAN socket tells "asking", "not offered" and "no answer" apart; a pack that did not answer can be asked again.
- Installations: a new or chosen card opens; the ZIP export names the rows and span it took; the import names every setting kept from the destination.
- German screens show numbers, times and dates in German format whatever the system's locale; pack numbers are always two digits (the master is 00); firmware and flash errors are worded in the UI's language.
- Shorter texts for the series rules, the bench recovery and the firmware guide; hints about a polling master and DIP 5–8 appear only for banks with slaves. Notification thresholds can be prepared while notifications are off.

**Fixed**

- After a failed reconnect the sidebar no longer shows the old connection, or a running Home Assistant feed, in the wrong state.
- A search, poll or read started for one connection never reaches the connection that replaced it.
- RS485: an answer counts only with the request's protocol header (VER, CID1); a frame with another header at the same address is ignored.
- View only no longer offers setting or clearing the maintenance marker.
- Bench recovery needs a fresh bootloader probe after a search, a port change or another image, and never shows an unknown recovery address as pack 00.
- Access paths and identity rechecks show a failed check instead of an empty list; "Set all packs" for the clock is offered when one pack qualifies, with a reason for each pack that does not.

**For contributors**

- Development simulator: in `app/`, run `npm run dev` and open `/?sim=` for the catalog, then choose a bank (dev server only; `tools/check_sim_bundle.sh` keeps it out of the production bundle).
- Walkthroughs: `npm run e2e` runs the DE and EN walkthroughs with screenshots; `npm run e2e:report` afterwards builds the contact sheet, `npm run e2e:shots` does both. CI runs the walkthroughs.
- New release flow: `tools/release_macos.sh` builds, signs and uploads macOS locally; the workflow builds Windows and writes `latest.json` once all three update packages are on the release.

## 0.4.6-beta — 2026-11-28

- Parameters (maintenance functions): the pack picker has its own line above the sections it applies to (clock, hard stop, diagnosis, serial numbers, name, calibration, control, marker, access routes), and each of their headers names the chosen pack; the master's CCL decrease step follows under its own heading “Master”, which applies to the whole bank whichever pack is chosen.

## 0.4.5-beta — 2026-11-28

- Function switch 0: clearer names and help. Bit 3 reads “Allow on/off, restart and clock setting via the CAN socket” (like bit 2; on the first MAINT 1.6, whose polarity is reversed, “Block … (MAINT 1.6)”), bit 4 “Switching off blocks charging and discharging until this pack is switched on directly”, bit 5 “No pack lock active (status only)”; every bit's help says in plain words what on and off do, and the control messages name the lock on switch-off instead of “extended off”. Parameter files name the Group0 bits by the firmware they were read under: by the flags the pack reported or the exact listed build of a stored proof (bit 3 allow or block by its polarity, the pack lock from patch 1.6 on, bits a build lacks “reserved”); an unlisted build without flags reads “firmware-dependent”.
- Firmware update of the master: an automatic release clears the slave count the halt kept (as a release from the panel does); a result without a fresh marker read says when the marker was last seen on (a maintenance image then starts halted). The CCL decrease step over RS485-1/2 uses the master's identity proven anywhere on the connection (e.g. “Check again” in its pack view) at once.
- Firmware results distinguish an explicit, unrecognized identity from a silent board. A negative identity check removes the pack’s EXT feature controls.
- Firmware preview keeps a single release-bit note when the bench search or selected board changes.
- The installation’s CAN marker reading is matched to the target before it can authorize a flash or update the stored marker history.
- Flash series require a complete serial scan. The backend checks the target before flashing and stops after a board without a unique matching serial.
- Single flash and recovery results report the observed firmware when it contradicts the selected image, including when recovering an original release.
- Bench flash and recovery clear obsolete firmware evidence at every ambiguous matching place and report ambiguity or storage errors.
- A hard-stop write checks the target’s configurable hard-stop capability again in the backend.
- The first real board serial invalidates unbound firmware evidence, including the master profile used for CAN writes.
- An RS485-1/2 write to a board without its own serial asks that pack's firmware identity right before writing: with an answer, the bits its build implements can change and its snapshots carry that proof; without one, its image-specific Group0 bits stay as read and its snapshots carry no proof. The finding is not kept for a board read at that address later.
- If the master’s marker could not be verified, the result explains how a set marker affects patched firmware.
- Pack control reads a proven cutoff’s switch state on opening when no column provides it. The power button waits for its direction and the refresh button retries an unreadable state.
- Loading stored parameter columns preserves newer reads and uses the snapshot ID to distinguish reads within the same millisecond.
- Firmware update of the installation's master: its own trusted RS485-1/2 marker status on the port being flashed decides before a read over the CAN socket (whose adapter may reach another bank); a marker seen on is kept before the app clears it, and a confirmed release is stored as off. A board read at an address binds the firmware finding to it from the first serial read; a replaced master over the CAN socket gets its identity asked again. A negative identity check hides the features of an older column's build. A restart reasks the identity only once the pack is back, on the same connection. „On“ at the master names its broadcast beforehand.
- Parameters: a write over RS485-1/2 (also to several packs) keeps the Group0 bits the target's proven build has no function for (e.g. bit 4 of a Light pack), in the preview and in the backend; written blocks keep the firmware proof, so a refreshed stored column still names the EXT bits; a read stores the serial number it saw (none for the factory placeholder) instead of the one registered at the place before; stored columns also follow a rename and the reread after on/off or a restart, and never go back to an older block.
- Connection form: an IPv6 gateway needs brackets (`[addr]:port`), and a pasted address is trimmed before it is checked and used. The CCL decrease step names why it cannot be saved without the master's own serial number and what to do. The warning for an unknown image reads “Firmware not known to this app version”.
- Firmware update: after a flash the board must report the image flashed (a listed EMU1101-EXT build by its build ID, an original image no EXT identity); otherwise no version proof is kept, the comparison reads “differs” (another identity) or “incomplete” (no answer), and a series stops. A recovery ends the old version proof and hard-stop sighting of the board it brought back and keeps a new proof only for a listed build that answers as itself. The meaning of the release bits after a flash follows the flags the pack reports, also for a build the app does not list. The series confirmation names packs without a serial number of their own, after which the series would stop. The “Done” step says to set DIP 5–8 back only if they were changed.
- RS485-1/2: a pack's own firmware identity now counts in every view on this bus, the master included: on/off with the stored pack cutoff (a locked Full pack offers “On” and names the lock as certain), hard stop, diagnosis and the pack details; ein/aus at pack 00 names the master's broadcast to its slaves on either bus; a restart asks the identity again before the column is reread; another board answering at the same address (another serial number) is asked again instead of inheriting the finding of the board before.
- Firmware update of the installation's master: the pending-record check runs before anything is changed on the master (a refused flash clears no marker); a marker read or released over RS485-1/2 is kept for the banner; only a valid on/off over the CAN socket decides, a foreign word falls back to RS485-1/2; a marker last seen on with no trusted status over RS485-1/2 still refuses an image without maintenance functions.
- Firmware, “Flash a board”: a cancelled search preselects nothing. Pack bus panel: a pack's version comes from its own 0x51 and identity only (never another bank's master profile), and the running series keeps the version shown at confirmation. Guides, help and README describe listed EMU1101-EXT builds without “Allow custom firmware” and the unset inverter setting on RS485-1/2.
- Commissioning over RS485-1/2: an installation without the setting “inverter connected via” no longer refuses everything; over RS485-1/2 the bus rule listens first as always and works on a quiet bus (search, flash, recovery, reads), while the CAN socket's RS485 pair still waits for the setting.
- Firmware: listed EMU1101-EXT builds (known checksum) are flashed without “Allow custom firmware” and with the ordinary phrase (`FLASH <n>`, `FLASH <n> PACKS`, `RECOVER`); only images the app does not know need the switch and the `CUSTOM` phrase.
- Firmware, “Flash a board”: a search with several answering boards preselects none (before, pack 00 stayed chosen); a new search clears the choice.
- Pack bus panel: each found pack is asked for its own firmware identity (64/03) on the quiet RS485-1/2 bus during the search, so a pack shows its EMU1101-EXT build without a CAN socket adapter, also right after a flash; the series confirmation lists the same version as the rows.
- Firmware update of the installation's master: without a marker read over the CAN socket, the master's own RS485-1/2 status decides (a marker on is released before an image without maintenance functions, as on “Flash a board”), instead of only the marker last seen.

## 0.4.4-beta — 2026-11-26

- Windows: parameter and switch names, help titles and short texts showed as their ids (e.g. `param.cells_in_series`, `switch.0.0`) because the help pages were built with CRLF line ends. The repository now checks text out with LF on every platform, and help pages and the changelog are read with either line end.

## 0.4.3-beta — 2026-11-26

- Parameters: stored columns that are shown follow a read or write at once (their place's newest block, e.g. a board identified by a serial number set just before), instead of keeping the state they were opened with; no stored column is added or brought back by this.
- Connection form and Installations → Ports: a network gateway entered without its port (e.g. only an IP address) now locks “Connect” and “Save” with the reason “the gateway's port is missing: enter host:port”, instead of failing with the system's “invalid socket address”.

## 0.4.2-beta — 2026-11-26

- RS485-1/2: EMU1101-EXT packs are now proven by their own firmware identity (64/03 at the pack's address), the master included, so the Parameters view names the Group0 bits of the patched firmware (write, maintenance start, on/off and clock releases, extended off, pack lock, hard stop) and their editing follows the pack's image flags. The identity is asked once per connection on the first parameter read of each pack; “Check again” in the pack view asks again, now also for the master on RS485-1/2. The pack view shows the master's version and hard-stop flag from that answer as well. On the CAN socket nothing changes.

## 0.4.1-beta — 2026-11-26

- Firmware view: the warning for an unknown image now says its checksum is neither a known original version nor an EMU1101-EXT build this app version knows, and that a newer build may need a newer app version.
- Home Assistant (MQTT): the section “EXT — CCL decrease step (master)” under Parameters also shows over the add-on's feed, read-only, when the feed's master reports capability 0010 in its firmware identity: the value the add-on last confirmed (feed `meta.packs[].ccl`), with the same lines as on a direct connection and the add-on's read time, or that the add-on has no confirmed value yet; it counts as current only while measurements of the add-on's current boot arrive (so its clock offset is known), at most 30 minutes old on the add-on's clock and not implausibly in the future; otherwise the section says it cannot tell and shows no value. The clock offset is forgotten on an add-on restart. No field and no save; changing it needs a direct connection, and the backend refuses reading or writing the step over the feed. Help pages “CCL decrease step” and “Home Assistant (MQTT)” say so.
- EMU1101-EXT Full 1.6.7: a section “EXT — CCL decrease step (master)” under Parameters reads and saves the master's persistent CCL decrease step (1–20 A per online pack and aggregate update, default 1; upward stays 1). Offered only when the master's own firmware identity reports capability 0010 on this connection, never by the version alone. The value is shown only from a confirmed read (re-read after every change of connection or master), read and saved over the connection's bus: via the CAN socket after the master's board, identity and write release (function switch 0, bit 0) are checked fresh, via RS485-1/2 (no release bit there) after the same right-bank check as every RS485-1/2 write, so a master still polling its slaves gets nothing and is never halted by the app (where it did not report its identity there, the section says so and offers “Check again”); saved only with its own button, sent once and read back separately; a refusal (invalid value, write denied, storage failed) is named, a missing answer leaves the outcome open and is not repeated. It is not one of the 87 parameters: parameter files, writes to several packs, restores and exports never contain or write it, and nothing is copied to slaves. Help page “CCL decrease step (master)”; the access texts call bit 0010 a capability, not a read capability.
- Firmware: EMU1101-EXT Light 1.5.6, Full 1.6.6 (both with early UART0 poll completion on the master) and Full 1.6.7 are listed builds, recognised by their checksum and shown by name. The identity decoder accepts capability bit 0010; other unknown bits still mark an unknown format.
- Pack bus panel, fix: releasing a halted master before flashing it with an image without maintenance functions (DIP 5–8 OFF) no longer waits for the slave count kept by the halt and runs into a timeout. A tick “DIP 5–8 of the master are OFF” under “Done” makes this release end at 0 slaves; the normal release still waits for the kept count.
- Help: three step-by-step guides, in German and English: bringing a bank to new firmware (single pack, original master by DIP switches, patched master with halt and release, the order when the new master image has no patch functions, and what to do when a series stops or a pack may hang in its bootloader), writing parameters to several packs, and the first setup of an installation. A “Guide” button opens them in the firmware view and the pack bus panel, in Parameters, Installations and the connection form; each step links to the topic that explains it, and numbered steps now render as numbered lists.
- Firmware update, pack bus panel: several packs (or all) can be flashed one after another with the chosen image and one typed confirmation (`FLASH <n> PACKS`, `FLASH CUSTOM <n> PACKS` for custom images) that lists every picked pack with its current version and is bound to exactly those packs. The slaves go first by address, the master last; each pack gets every check of a single flash right before it and the same before/after comparison, and the next pack starts only after the previous one answers cleanly with the new image. Any refusal, flash error, missing or differing comparison or pending bootloader record stops the series; “Cancel” stops before the next pack, never during a flash. A summary lists each pack's outcome with its version before and after and the packs not reached. A single flash is unchanged; it and the bootloader recovery wait while a series is open, and “End open series” ends one left open by a closed view.
- Parameters, writing to several packs: a pack whose write did not land or could not be checked (no answer, unclear result, read-back failed or differing, pack changed since its read) is retried up to a chosen number of times (0–5, 2 by default, picked in the confirmation), each retry on a fresh read of that pack with only what still differs written; after the last attempt the pack is skipped and the run goes on. An unclear result no longer stops the run; refusals by the pack or by the CAN socket's checks (open update, write lock, unsupported build, another board) are not retried, and a cancel takes effect before a retry writes. The result shows each pack's attempts and a line with the counts.
- Help and hints: the pages on maintenance, firmware update, firmware profile, release bits and calibration, the function switch 0 texts and the maintenance, marker and firmware hints now take their ports and firmware needs from the app's access table too. Each release bit lists the actions it gates from the table (bit 3 now also names the pack lock over the CAN socket); the calibration help no longer says the factors cannot be read where the firmware offers reading them.
- Help and hints: which port and firmware an action needs now comes from the app's access table itself. The help pages on access paths, buses, parameters, writing, BMS history, control and the diagnoses list every way of an action (port, firmware or read capability, release bits, notes, whether the app uses it), and the bus hints in Parameters, clock, history, control and diagnosis are built from the same data; the master's Modbus serial (String 1, 22 characters) stays apart from the 30-character answers, and the identity query is named a detection query. The bus overview no longer shows a table that did not render.
- Help and hints: the 22-character note when filling the battery serial applies only to the master's Modbus answer without patched firmware; the access matrix explains “unclear” as a missing proof (firmware identity, flags, read capabilities or switches), not only unread switches; the balancing help no longer claims a lock reason readable only on RS485-1/2.

## 0.4.0-beta — 2026-11-13

- The patched firmware is now called EMU1101-EXT: Light (1.5.x) and Full (1.6.x). The app reads its identity with the signature `EXT` (format 05, 21 bytes) and supports Light from 1.5.4 and Full from 1.6.4, plus for now the first MAINT 1.6; the original firmware releases stay supported. The four releases Light 1.5.4/1.5.5 and Full 1.6.4/1.6.5 are listed by checksum; builds before them (MAINT 1.5.3, 1.6.3 and older) count as unknown patch firmware. Names, help and texts use the new wording throughout. A stored proof that names an older MAINT build no longer counts; the pack's live identity proves it again.
- A late device-info answer whose name starts with `EXT` or `MNT` is no longer taken for the firmware identity.
- A malformed answer with an odd number of data digits (ASCII) or an odd byte count (Modbus) is an error instead of stopping the poll.
- Access matrix: a cell with several ways names the firmware need of the way its state comes from (e.g. the master's Modbus serial number from OEM 16.06.11 next to the binary one of EMU1101-EXT).
- Flash result: for an EMU1101-EXT image the version the pack reports afterwards is compared with the image's OEM base; a different one is named.
- Help and hints: the CAN socket's functions with EMU1101-EXT (clock, on/off, restart, serial numbers, diagnostics), the restart with Full's SOC save and its RTN 08 refusal, the flash sequence, the bootloader recovery for a pack that hangs in its bootloader, and the function switch 0 bits are described as they are now.
- Release workflow: `latest.json` is written only with a signature of its own for each of the three platforms.

## 0.3.9-beta — 2026-11-10

- 0.3.8-beta could keep "Connect" locked as "loading" on its first start: taking over the pack selection remembered on this computer emptied the installation settings and nothing read them again (until another installation was chosen). Settings are read again at once now, and a read started before is not taken.
- A connect refused before it opens the port (installation busy or gone) leaves a running connection's bus rule as it is.
- The sidebar's packs line shows the running connection's selection only while connected; an installation deleted or merged away is no longer asked for its settings again and again.

## 0.3.8-beta — 2026-11-10

- Installations → Ports: "Packs polled over RS485" (search, a count from address 00, or one address) belongs to the installation and is exported with it; the selection last used on this computer is taken over once. The sidebar shows it as one line ("12 packs · addresses 00–11"); the picker stays for "View only". A change during a connection applies from the next one. A set count or address now wins over the slave count the master reports, which counts only when searching.
- "Inverter connected via" can be changed while connected over Home Assistant; it applies from the next direct RS485 connection. A connect always takes the stored value, and a running RS485 connection takes no late change of another installation.
- When a field or button is offered or locked is decided in one place for the whole app; a locked button names its reason on hover. The bank check's "Disconnect" and "Connect with B" wait for a take-over running, and its answer counts only for the connection it was asked on.

## 0.3.7-beta — 2026-11-10

- Firmware → Flash a board: "Bootloader recovery" for a board without a working firmware whose bootloader already waits (it answers no search). "Check bootloader" sends one R F L without a restart and refuses unless exactly one bootloader answers; "Recover" writes the chosen image and then looks for the application at every address. A recovery keeps its own pending record, so no normal flash starts while a board may still hang in its bootloader.
- Home Assistant (MQTT) per installation: the broker belongs to the installation (exported with it, never the password). The password stays in this computer's app data, bound to its broker, so it is never sent to another one. Choosing an installation fills in its broker and preselects the way last used; a first broker is saved after a connect that worked, another one is offered. Installations → Ports shows, changes or removes it.

## 0.3.6-beta — 2026-11-09

- Home Assistant (MQTT): the add-on's retained feed description (every pack's identity and parameters) is larger than the MQTT client's 10 KB default; the connection broke again and again and the app said "add-on offline". Messages up to 1 MB are taken now. A broker error is shown with its own text, a refused subscription (the MQTT user's rights) is named, and after a reconnect the app waits for new measurements before it says the feed is live.

## 0.3.5-beta — 2026-11-09

- Home Assistant (MQTT): a third connection type reads the measurements of the Seplos BMS add-on (its "OpenBMS Monitor feed", switched on in the add-on) from the MQTT broker instead of polling the RS485 bus a second time. Overview, pack views, pair check, balancing line, recording, health report and notifications work as before; the recording keeps the add-on's read times, and the pair window runs on the add-on's clock. Read-only: everything that talks to a BMS is refused for this source.

## 0.3.4-beta — 2026-11-04

- Pairs: the two packs of a pair are polled right after each other, and the live check pairs only answers read at most 3 s apart (as the health report), timed from the telemetry read itself; before, answers up to a whole polling round apart could be paired when one was missing. The answers are collected outside the overview, so opening a pack and coming back no longer shows "no simultaneous samples" for a minute, and one pack without data no longer stops the check of all pairs. The recording stores the time of the telemetry read.

## 0.3.3-beta — 2026-11-04

- Pack view, balancing line: with the pack's parameters read once, the reason it does not balance uses its own values (start voltage, start spread, function switches 6) instead of the usual ones, and says when they are reached and it still does not balance. An external balancer assigned to the pack gets its own line: working, off, or between its thresholds, computed from its settings.

## 0.3.2-beta — 2026-11-03

- Cell analysis and balancing timeline: the time axis hides a date whose label would run into the start or end label (seen at 7 and 30 days on a narrow window). The history charts leave more room per date at spans over two days and show the date alone at midnight, so the labels no longer run into each other.
- About view, Data & storage: shows what the data folder holds (recording, installation data with the BMS archive, firmware logs, parameter files, exports, migration backups) and the free space; clears the recording of one installation or all, deletes the migration backups, or empties the data folder at the next start (installations, the BMS archive and the packs' safety states stay). Before a delete the data can be backed up as installation ZIPs; if a backup fails, nothing is deleted. A backup can be restored again after its recording was cleared. The Recording sheet links here.
- About view: a failed update check shows only its cause below "The check failed", no longer "The update could not be completed".

## 0.3.1-beta — 2026-11-03

- Overview: in a narrow window the pack boxes keep the width of their columns while the table scrolls sideways, instead of cutting the rows off.
- Cell database: the datasheet values sit in one column when the detail column is narrow, instead of running out of their boxes.
- macOS: the app bundle is signed ad hoc as a whole, so macOS no longer calls a downloaded copy "damaged" but offers Open Anyway in Privacy & Security.

## 0.3.0-beta — 2026-11-03

- Updater: the app looks for a newer release on GitHub (at start and every 12 hours, can be switched off, or by hand in the About view), shows its notes and on a click downloads the matching build, checks its signature, installs it and restarts. Waits while a firmware update, a pack or maintenance action, a BMS history read, a parameter write or an installation import, merge or delete runs. The first version with the updater has to be installed by hand once.

## 0.2.0-beta — 2026-11-02

- About view: version, links to the repository, releases, protocol docs and license, the data folder, and this changelog.
- BMS history archive: every history read is stored per installation and board (checked before and after the read), deduplicated, shown without a connection, exported as CSV and carried in the installation export (`bms-history.jsonl`).
- EMU1101-EXT Light 1.5.4 / Full 1.6.4: the firmware identity reports read capabilities (format 05); the BMS history is read via the CAN socket where reported; remote diagnosis reads the calibration (active and both stored copies), the stored capacity and SOC against the live values, and the full-width energy counters.
- Reconnect also runs while the window is hidden, with growing pauses (1, 2, 4, 8, 16 min, then every 30 min, ten attempts).
- Release workflow: release notes come from this changelog; the temporary `.app.tar.gz` is removed after the upload.

## 0.1.0-beta — 2026-10-28

First pre-release, for macOS (Apple silicon) and Windows 10/11 (x64, arm64), unsigned.

- Monitoring via USB-RS485 adapter or RS485-to-Ethernet gateway on either bus: overview with the master's system values, pack detail, groups and towers, notifications, connection watchdog.
- Installations: everything stored belongs to an installation; boards identified by serial number, board swaps noticed; view only mode; merge, archive, delete; export and import as a checked ZIP file.
- Analysis: pair check, resistance diagnosis, optional recording into SQLite with history charts, health report, cell analysis, external balancer timeline.
- Maintenance functions: parameters read, compared, checked against the cell datasheet and written (single pack or several), own TOML parameter file, serial numbers, BMS clock, CAN protocol, calibration, pack control, BMS history, frame capture.
- Firmware updater (maintenance view of the app and CLI `openbms-flash`) with checked images and logs.
- Cell database with bundled LiFePO4 datasheets and own entries.
- German and English UI, light and dark theme, help behind every info icon.
