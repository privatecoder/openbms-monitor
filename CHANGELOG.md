# Changelog

All notable changes of OpenBMS Monitor. Newest first; the app shows this file in its About view.

## Unreleased

- View only no longer offers or accepts setting or clearing the maintenance marker; reading stays.
- A firmware run's result, progress and flash series survive leaving the Firmware view; every way to another view is locked while a flash holds the port.
- The firmware result is green only when transfer, restart, board, identity and comparison were all checked; otherwise it names the open check. The series and the installation's flash log follow the same rule (verified, transferred but unconfirmed, differs).
- Bench recovery needs a fresh bootloader probe after a search, a port change or another image, and never shows an unknown recovery address as pack 00.
- The pack bus panel no longer stops a running monitor on its own; it asks before taking the port. A port that cannot be opened or listened to shows its error instead of "no port", and the advice to quiet the bus appears only when traffic was heard.
- Each pack in the pack bus panel says whether its serial number was read, is missing, blank or shared, and the series lock names the pack whose serial is missing.
- A custom firmware image is shown with its file name, a short checksum and the port where a flash or series is confirmed; a series confirmation closes when image, search, port or targets change.
- New post-flash check after flashing from the pack bus panel: per-address status against the state before the flash, re-reads on the quiet bus, reconnect and a list of packs not answering.
- After a failed reconnect the sidebar no longer shows the old connection as connected.
- Shorter texts for the series rules, the unknown image warning, the bench recovery and the firmware guide.
- Parameter files are never overwritten: a second export of the same name gets a suffix, and the saved name is shown.
- A loaded stored parameter state stays on its revision after a read or write; "Newer state available" takes the new one.
- Two parameter files with the same name open as separate columns; broken TOML names the line, and other formats are refused with a short hint.
- Writing to several packs offers "Read target now" for unread packs without closing the open edit.
- The multi-pack confirmation shows what each pack actually gets and which Group0 bits it keeps; retries plan the same way and stop if they would change more.
- A parameter write whose read-back failed keeps its column marked "Write unconfirmed", with "Read again and compare".
- Columns from an earlier connection are labelled "before" with their read time; control warnings use only this connection's readings.
- Name and serial number writes update the pack view's header; an unconfirmed result offers a targeted read.
- Access paths and identity rechecks show a failed check instead of an empty list.
- "Set all packs" for the clock is offered whenever one pack qualifies, with a preview and a reason for each pack that fails.
- View only shows the hard stop setting and the CCL step read-only.
- Reading the maintenance marker no longer blocks the pack picker.
- The Parameters toolbar shows why reading is locked; reads no longer block saving or removing columns.
- The browser preview marks actions as simulated and keeps written clocks and serial numbers for the session.
- History: exporting with no pack shown no longer exports pack 00; the master's values are their own export choice and the export names its scope before saving.
- History: a CSV export never overwrites an existing `…_master.csv`; both files get a fresh name instead.
- History: a recording with only the master's values (CAN socket before any pack answered) is charted and exported; packs answering later and the end of "All" follow while connected.
- BMS history over the CAN socket: "asking", "not offered" and "no answer" are told apart; a pack that did not answer can be asked again.
- Notifications: thresholds can be prepared while notifications are off.
- Recording: the pack choice belongs to each installation (all packs, a selection or the master only); deselecting the last pack no longer selects all; warnings when a selection matches no answering pack or nothing would be stored; the time of the last stored row is shown.
- Dashboard: bank totals name their source (master, sum of the packs, "sum · 2 of 3 current") and show a dash without any sample; datasheet cell limits are compared with the master's only when the packs shown are its whole bank.
- Diagnosis: rest detection, zeroing and measuring use only packs with a current answer; others keep their earlier offsets and are named; nothing empty is saved.
- Pack details: the balancing cause is shown only with current cell values, with their time.
- Sidebar: a gateway known for another installation is suggested with "Use it" instead of switching the installation by itself.
- Sidebar: "View only" no longer remembers address, port, bus, pack choice or broker.
- Sidebar: packs found outside a fixed selection are polled only after "Poll them too"; the polled and answering addresses are shown; "Search the whole bus" searches all addresses again while connected.
- Sidebar: navigation and connection scroll as one region in a short window; connect and disconnect stay reachable; recording and maintenance have visible labels.
- Installations: a new or chosen installation's card opens; a new installation with only an RS485-1/2 port fills the connection form with it.
- Installations: a failed wiring save is shown with "Save again".
- Installations: opening another installation (or its stored parameter states) while one is connected asks once to disconnect it.
- Installations: the ZIP export re-checks the recording and names the rows and span it took; the import result names every setting kept from the destination and points to its ports.
- Post-flash check: a pack is confirmed only when its image's identity and version, its stored values and the stored proof all check out; a re-read checks the identity again and never settles a row from an equal comparison alone.
- Post-flash check: a pack that went silent stays listed, each row compares against its own flash and image, and an open bootloader record shows as its own state.
- Post-flash check: reads never stop a running monitor, stop when the check ends or the monitor connects, and a failed bus listen is no longer shown as traffic.
- Post-flash check: „Connect again“ shows the installation, port and pack selection it will use, asks before using another port than last time, and shows why it cannot connect.
- Post-flash check: clock, access ways, hard stop and CCL step are listed as not checked, and the recording shows its first new row after reconnecting.
- Firmware: after a bench flash or a recovery the result points to a new search instead of the post-flash check; the result stays after leaving the view.
- Firmware: a recovery with a custom image names its file, digest and port at the confirmation.
- Firmware: progress and results always belong to the run that was started, also when its end arrives before the start's answer.
- Pack bus panel: a pack search never stops the monitor, and „Stop monitoring and check the bus“ applies only to the monitor that was running when it was clicked.
- Connection: a fixed pack selection polls only its packs, also over the CAN socket; packs found elsewhere are only offered.
- Connection: „Poll them too“ keeps the values of the polled packs and stays in the current view; it changes nothing when the connection ended meanwhile.
- Connection: a failed reconnect to a broker no longer shows the running Home Assistant feed as disconnected.
- Connection: a failed firmware profile check shows the error and marks the line as the last known state.
- BMS history: original firmware on the CAN socket shows the history read as not offered instead of asking again forever.
- Parameters: the clock buttons and the sidebar's bus search say why they are locked.
- Recording: the links to History and storage say why they wait while a flash holds the port.
- A parameter write whose read-back failed stays marked "Write unconfirmed" through failed and full reads. Only a read of the same board confirms it, and until then the pack is not edited, copied or written again.
- "Read target now" in the multi-pack picker only reads; tick the pack yourself. Writing waits while a read runs.
- The multi-pack confirmation lists each pack's own changes and shows kept Group0 bits with that pack's value.
- Parameter columns of an earlier connection keep their "before" label and read time, also in "Take values from".
- Retrying a serial number or name read after a write without read-back confirms the write and updates the pack view.
- Recording: the master values are chosen per installation, and "Master only" is not offered on a connection without master values.
- Recording: the earlier pack filter for all installations now applies to each installation that has recorded. New installations record every pack. A notice in the recording says so once.
- Recording shows the last save and the saved packs of the current connection's installation only, and names chosen packs that are polled but not yet stored.
- Diagnosis compares only packs with current values. Pairs left out are named, and a pack left out of a zeroing shows its older zero time. Zero and measure say why they wait.
- The installation export names the rows and span it actually exported.
- "View only" no longer offers a broker that an earlier version kept for it, and that broker and its password are removed.
- The dashboard compares the bank's cell limits when all packs the master polls are listed (from its slave count). Without that count it falls back to the capacity check.
- The prompt to disconnect and open another installation names "View only" when no installation is connected.
- Firmware: EMU1101-EXT Light 1.5.7 and Full 1.6.8 are recognised and accepted as flash images; an identity whose capability bits do not fit together is treated as unknown.
- Parameters: per pack, "EXT — full detection" (Full 1.6.8): stored and effective mode (a suspended Active and a Monitor the parameters do not allow are named), OEM / Monitor / Active with threshold and cell spread, the firmware's parameter checks before saving, an explicit save with read-back; packs without it get one line. The CCL decrease step stays master-only.
- Pack view: "Full detection (live)" (Light 1.5.7, Full 1.6.8): internal SOC, full flag, waiting, the qualification counters and why the pack is not taken as full yet, including the raw Event6 bit 7.
- Access matrix and help: firmware needs are named per line ("from Light 1.5.4 / Full 1.6.4"); new help pages for the full detection, its live diagnosis and Event6 bit 7.
- Home Assistant (MQTT): the full detection and its live diagnosis are shown as not available over feed v1.
- RS485: an ASCII answer counts only with the request's protocol header (VER, CID1); a frame of another header at the same address is neither a confirmation nor a refusal.
- Full detection: the section reads again after any parameter, switch or board change of the pack and after every finished write; a save is shown only from a fresh read. The live panel drops a setting of another build, re-reads it when the evaluation disagrees or it is older than 5 minutes, never overlaps its reads, and states the last evaluation's blocker apart from the values measured now; the validity counter is labelled as its raw low byte.
- Full detection: no answer, a refused or an unknown identity and a missing capability are told apart; a missing answer is no longer presented as proof of a polling master.
- Full detection: a save's outcome (also a refused or open one) stays visible through the parameter reads that follow, a draft survives unrelated writes, a parameter read and a save no longer run at the same time, and a confirmation names the pack only when the reply and the read after it come from the same board, build and connection; read errors no longer claim that nothing was written.
- Full detection (live): switching packs or reconnecting never shows the previous pack's values, a pack that no longer reports the snapshot drops them, statements about the values now are left out of an outdated sample, and the validity counter reads "low byte, raw".
- Post-flash check: a pack is confirmed only when its flash stored the firmware proof the image owes. A re-read never stores a missing proof, and the row names how to store it.
- Post-flash check: a re-read that gets only part of the answer no longer clears a difference found before, and an answer for an earlier flash of the address is ignored.
- Post-flash check: with an unknown custom image, a confirmed pack says that only the restart, the board and the values were checked, not the version.
- Post-flash check: „Read all“ also works while the monitor is connected through another adapter, and stops when the connection changes.
- Post-flash check: „Connect again“ over Home Assistant shows the whole broker route and the feed's packs, asks again after any change, and connects only with the route confirmed.
- Post-flash check: the recording line shows the first row since connecting, also after leaving the view, and says when it is loading, records nothing here, or runs for another installation.
- Post-flash check: a check whose installation now uses another RS485-1/2 port says so.
- Firmware: a late start answer of one series pack can no longer block the next pack's result or the app-wide lock.
- Connection: a failed reconnect no longer hides a running Home Assistant feed after the add-on restarted.
- Connection: a cancelled wait for a busy port keeps the bus search and „Poll them too“ working on the running connection.
- Connection: a search or poll begun for one connection never sends to the connection that replaced it.
- Recording: „Master only“ and the master values follow the active source, including a Home Assistant feed's bus. Saved packs that have gone silent and a master without a row yet are named separately.
- A parameter write without read-back is confirmed only by a read of the same board. Over the CAN socket that means the same BMS serial number; a read without it confirms nothing and keeps the pack held.
- An open parameter edit, and a multi-pack confirmation with its capacity check, are discarded when a read shows another board at that address. Their writes go only to the board they were made for.
- A multi-pack retry stops a pack, writing nothing, when its fresh read shows another board or cannot name the board.
- An unconfirmed write to a replaced board stays noted beside a new write at the same address. A write's open state is also kept when the view changed before its answer came.
- After a serial number write, a later read confirms the value on the pack. The warning that the installation's stored master serial (or the board's battery serial) was not updated stays until the installation holds the new value.
- Diagnosis names pairs whose pack never answered, shows no current for packs without current values, and shows a stored outer finding with its measurement time next to the live status.
- The dashboard compares the bank's cell limits only when the listed packs are exactly the ones the master polls.
- Recording: the earlier pack filter moves to the installations that recorded by a database migration with a backup copy. The notice now says that installations that have not recorded yet record every pack.
- Full detection discards edits when the board or firmware changes, keeps save warnings visible after read failures and shows each stored limit violation once.
- Switching packs avoids an extra full-detection read. Parameter checks wait for a full-detection save to finish.
- Previous parameter settings stay with the correct board. Earlier unresolved writes can be dismissed individually. A missing serial number now comes with instructions for releasing the write hold.
- Serial-number adoption warnings survive leaving Parameters and clear when the installation confirms the change.
- Post-flash checks and the installation log report conflicting firmware or board data even when another check is unavailable.
- Scans and polling stay on the connection where they started. MQTT reconnects ask for confirmation when the previous route is unknown and show TLS and topic separately.
- After reconnecting or restarting the MQTT feed, recording indicators wait for the current session.
- German screens show numbers, times and dates in German format (decimal comma, 24-hour clock), whatever the system's locale.
- Pack numbers are always two-digit, also in the firmware view, the maintenance banner and the post-flash check.
- Firmware errors (image check, bootloader, flash) are shown in the UI's language.
- The banner's „Release master“ asks for the master's DIP slave count when none was kept by the halt.
- Flashing is locked with a reason when the port shows another installation's master, and „Release master“ is locked while a flash series is confirmed or running.
- A stopped flash series names the pack it stopped at and what its flash came to; the summary counts verified and not reached packs.
- The result of an EMU1101-EXT update names the build it came from; the post-flash check shows the EXT build and says when a verified pack no longer answers.
- A firmware proof that could not be stored no longer suggests reading again.
- Hints about a polling master, DIP 5–8 and the inverter seeing only the master appear only for banks with slaves.
- The parameter draft of an unconfirmed write can no longer be edited or overwritten until it is read back.
- Diagnosis calls a pack „inconspicuous“ only after a measurement with another pack to compare with.
- Connection errors in the sidebar are shown in full.
- Wording fixes: latent maintenance marker banner, „1 pack“ instead of „1 packs“.
- „Release master“ is locked in the banner too while a flash series of that installation is confirmed or running, and the backend refuses it then.
- The pack bus panel accepts only a whole DIP slave count 0–15 for a release, like the banner.
- With a halted master the dashboard labels the totals as the master's own pack instead of the whole bank.
- Flash timeouts and failures after the transfer are worded in the UI's language with an ending that fits the step; a failed flash log is named.
- The post-flash check shows only what the latest read saw, and a port that could not be opened is not reported as a silent pack.
- Parameter differences after a flash use the UI's number format; the master's address is shown as 00 everywhere.
- After flashing a single pack the post-flash check only asks to connect again.
- Added a read-only MCP server (`openbms-monitor --mcp`): an AI program such as Claude Code or Claude Desktop can read an installation's stored data (recording, health report, cell analysis, alarms, parameter states, the packs' archive, firmware logs, cell datasheets, help) and the running app's live values, without writing anything or causing a bus request.
- About → AI access (MCP): switch access on, share all or chosen installations, full serial numbers (otherwise the last 4 characters), an expert switch for numeric read-only SQL on the recording, the neutral labels the AI sees, the client entry with the app's path, and a self-check.
- The health report, cell analysis and charts are computed by a shared read-only module, the same one the MCP server uses.
- AI access rejects stale edits from another window and clears old grants when an installation is restored. The live view keeps its bank check during polling and refreshes installation labels after an interrupted import.
- MCP clients use installation-specific snapshot references for parameter comparisons. Archive entries no longer show database row numbers. The Windows live connection retries busy pipes and Check can restart a stopped listener.
- After a failed update on Windows the app says to close AI programs with MCP access and try again.
- AI access rejects stale edits from another window and clears old grants when an installation is restored. The live view keeps its bank check during polling and refreshes installation labels after an interrupted import.
- MCP clients use installation-specific snapshot references for parameter comparisons. Archive entries no longer show database row numbers. The Windows live connection retries busy pipes and Check can restart a stopped listener.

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
