import type { Bus, Source } from "./api";
import { flashBlocked, keyLabel, pendingPackLabel } from "./maint";
import { packNo } from "./format";

/** One place for when a field or action of the UI is shown, offered or locked, and why. Components gather the facts
 *  (`UiFacts`) and render the decision; they do not phrase their own `disabled={…}` rules for what is decided here.
 *  The backend still checks every request itself (source, bus rule, reservations, pending, firmware): a decision here
 *  only keeps the UI from offering what does not fit and says why. Pure, so the rules are tested as a table. */

export type UiAction =
  // Installations view, per installation card (`subject`)
  | "installation.choose"
  /** another installation while one is connected: one explicit „A trennen und B öffnen“ (also for its stored
   *  parameter states), never a silent switch */
  | "installation.switchConnected"
  | "installation.editWiring"
  | "installation.editPacks"
  | "installation.delete"
  /** merge this installation into another one (it goes away) */
  | "installation.mergeAway"
  // Sidebar connection
  /** installation, source tabs, ports, bus: the fields a connection is opened with */
  | "connection.editFields"
  /** the pack selection fields (search / count / address): only without an installation („Nur ansehen“) */
  | "connection.packsPicker"
  /** the installation's pack selection as text, changed under Installations */
  | "connection.packsText"
  // Firmware view
  /** switch between the pack bus panel and „Platine flashen“ */
  | "firmware.tab"
  /** image, „Eigene Firmware zulassen“, port, address: what a flash is started with */
  | "firmware.inputs"
  /** „Platine flashen“: search the boards on the port */
  | "firmware.benchSearch"
  /** „Platine flashen“: flash the chosen board */
  | "firmware.benchFlash"
  /** recovery: ask once whether a bootloader waits on the line */
  | "firmware.recoverProbe"
  /** recovery: write the image into the waiting bootloader */
  | "firmware.recover"
  /** a read of the target before a flash (state of charge store, release bits) */
  | "firmware.readTarget"
  /** the post-flash check's read of an address: never while the monitor polls the RS485-1/2 bus (`connected`, `bus`
   *  "pack": the read would have to stop it) */
  | "firmware.postRead"
  /** the post-flash check's „Wieder verbinden“: the sidebar's own connect decision, for the check's installation
   *  (`subject`), and a port other than at the last connect only once confirmed (`targetChanged`, `confirmed`) */
  | "firmware.reconnect"
  // Maintenance (pack bus panel, banner)
  /** a pack row's „Prüfen & flashen“ (`flashBlocked`) */
  | "maintenance.flash"
  /** the packs picked for a flash series and „Alle“ (`available`: at least two packs answer) */
  | "maintenance.seriesPick"
  /** „Ausgewählte flashen“: open the series' one confirmation (`picked`, each weighed like a single flash) */
  | "maintenance.flashSeries"
  /** the confirmation's „Serie starten“: as above, and the phrase typed (`ready`) */
  | "maintenance.seriesStart"
  /** „Offene Serie beenden“: shown after a refusal for a series left open (`available`); not while anything runs */
  | "maintenance.seriesEndIdle"
  | "maintenance.halt"
  | "maintenance.release"
  | "maintenance.rescan"
  /** the monitor holds the panel's port: „Monitoring anhalten und Bus prüfen“ (the live loop never takes it alone) */
  | "maintenance.takePort"
  /** take the master serial / a board over for the installation */
  | "maintenance.adopt"
  | "maintenance.editPorts"
  /** the banner's release of a marker or discard of a latent one */
  | "marker.release"
  /** the release with the DIP slave count asked for (no count kept by the halt): only with a count 0–15 typed (`ready`) */
  | "marker.releaseCount"
  /** „Wartungs-Marker“ under Parameters: set or clear it (reading is free); never with „Nur ansehen“ */
  | "marker.change"
  /** the banner's „cleared by hand“ of a pending bootloader record */
  | "pending.clear"
  // Parameters view: one write at a time (`writes`); the pack picker stays put while one runs
  /** „Parameter lesen“ (all packs, or one column's) */
  | "params.read"
  /** „Leeren“: drop the read columns */
  | "params.clear"
  /** open a pack column's editor */
  | "params.editStart"
  /** a cell or switch of the open editor; „Weitere Packs …“ and its picker */
  | "params.editField"
  /** write the edited block back as it was stored (`restore`), per pack */
  | "params.restore"
  /** read one pack again (e.g. after its lock bit changed) */
  | "params.reread"
  /** the multi-write picker's „Ziel jetzt lesen“: one unread target, while the edit of another pack stays open */
  | "params.readTarget"
  /** the CCL step's input field: only with an installation (view-only shows the value read-only) */
  | "ccl.edit"
  /** Hard-Stop's switch: shown with an installation; view-only shows the state only */
  | "hs.switch"
  /** one of the single-pack sections (clock, CAN protocol, Hard-Stop, serials, name, calibration, control, marker,
   *  diagnosis reads): `section` names it */
  | "params.section"
  // Asking a BMS directly (pack view, the views that read or write a pack)
  /** anything that talks to a BMS: only over the monitor's own RS485 connection; over the add-on's feed (MQTT) the add-on
   *  owns the bus (the backend refuses as well, `bms_io_allowed`) */
  | "bms.talk"
  /** pack view: read the serial numbers over the binary service (CAN socket) */
  | "pack.askSerials"
  /** pack view: ask a slave's own firmware identity (64/03) again */
  | "pack.probe"
  // The rest: BMS history, notifications and recording, frame capture, the recording's export and import
  /** BMS history: read a pack's records (`offered`: connected, the pack answers, the catalog offers the read) */
  | "bmsHistory.read"
  /** BMS history: the pack picker */
  | "bmsHistory.pick"
  /** BMS history: cancel a read running */
  | "bmsHistory.cancel"
  /** BMS history: save what was read (`entries`) */
  | "bmsHistory.save"
  /** BMS history over the CAN socket: the pack's 64/03 got no answer on this link (`available: false`): ask it again
   *  on a click, nothing written */
  | "bmsHistory.recheck"
  /** notifications on or off (of the chosen installation) */
  | "notifications.toggle"
  /** a notification threshold (also while they are off, to prepare them) */
  | "notifications.field"
  /** record the master's system values (`available`: the CAN socket has them) */
  | "recording.system"
  /** diagnosis: zero at rest, and measure outside against the reference now (`diag` facts) */
  | "diag.zero"
  | "diag.measure"
  /** the recording's „Nur Master“: needs the master's values on this connection */
  | "recording.systemOnly"
  /** frame capture: start or stop */
  | "capture.toggle"
  | "capture.export"
  | "capture.clear"
  /** the recording of the installation: export (`entries`: data is shown) and import */
  | "history.export"
  | "history.import"
  /** the recording: switch it on (from the empty History view) */
  | "history.enable"
  /** open the recording's folder (not in the preview) */
  | "history.reveal"
  /** send a test notification (not in the preview) */
  | "notifications.test"
  // Sidebar connection actions
  /** „Verbinden“ / „Neu verbinden“ (`ready`: the form is complete; `loaded`: the installation's broker or packs are read) */
  | "connection.connect"
  /** Installations → Ports: save (`busy`: saving, `held`: the section is held; `tcpNoPort`: a gateway without a port) */
  | "installation.savePorts"
  /** „Abbrechen“ of a connect running or waiting for the port */
  | "connection.cancel"
  | "connection.disconnect"
  /** the bank check: take the packs over for the installation */
  | "bank.adopt"
  /** the bank check: leave (disconnect, „Mit B verbinden“, „Nicht diese Anlage“) */
  | "bank.leave"
  /** the firmware profile line: read it again */
  | "profile.recheck"
  /** the Firmware and Diagnosis views talk to the bus themselves: not over the add-on's feed */
  | "view.busTools"
  /** an action inside a section or editor: its own action (`busy`) or another write holding it (`held`) */
  | "section.act"
  /** the pack control's switching (restart, on/off): also held by a power lock over the CAN socket (`powerHeld`) and
   *  without a read status (`available`, where the caller asks for it) */
  | "pack.power"
  /** the parameter editor's „Schreiben“: its own run, another write, a refusal still open */
  | "params.write"
  /** the Home Assistant broker fields: like the other connection fields, and while the installation's broker is read */
  | "connection.brokerFields"
  /** an offer after a connect: keep the broker or port, connect on the other bus */
  | "connection.saveOffer"
  /** switching views and the maintenance functions: not while an action holds the port (a flash) */
  | "app.navigate"
  /** after a connect where nothing answered: one click connects on the other bus that answered (`available`) */
  | "connection.otherBus"
  /** while connected over RS485: search all addresses 0–15 again; what answers beyond the polled packs joins only on
   *  this click (`busy`: a search runs). Offered only where the poll may miss packs (`mayMiss`: a fixed selection, a
   *  single pack, a silent one, or a search note to show) */
  | "connection.searchBus"
  /** packs found outside the chosen selection: poll them too, only on this click (`available`: there are some) */
  | "connection.addFound"
  /** Parameters: load the installation's stored parameter states */
  | "params.loadStored"
  /** open a saved file's folder (not in the preview) */
  | "file.reveal"
  /** an action on the cell database or the datasheet choice: once it is loaded (`loaded`) */
  | "cells.act"
  /** About → AI access (MCP): the section (not in the preview); its switches and scope (`loaded`, not while saving:
   *  `busy`); the SQL switch also needs access on (`enabled`) and the full scope (`restricted`: chosen installations
   *  only); the self-check (not while it runs: `busy`) */
  | "ai.section"
  | "ai.switch"
  | "ai.enable"
  | "ai.sql"
  | "ai.check"
  /** About: after a failed update on Windows, the hint to close AI programs with MCP access (`windows`) */
  | "update.mcpHint"
  /** About: look for an update (not while one is looked for or installed: `busy`); install one found (`available`) */
  | "update.check"
  | "update.install"
  /** the clock's „Alle Packs stellen“: shown with more than one pack and at least one the catalog lets set the clock
   *  over this channel (`available`); held like the section's other actions */
  | "clock.setAll"
  /** a single-pack section of Parameters: shown with a chosen pack on the direct connection, where the firmware offers
   *  it (`offered`, from the catalog or the image flags; decided there) */
  | "pack.section"
  /** Parameters: the pack's name (`available`: its parameter block is read; `refused`: a refusal still open, which
   *  holds the write but not the typing) */
  | "params.name"
  /** Parameters: show only the rows that differ (`available`: two comparable columns) */
  | "params.onlyDiff"
  /** health report: export as CSV (`entries`) */
  | "report.export"
  /** Parameters: „EXT — CCL-Abbaustufe (Master)“, shown on a direct RS485 connection (either bus) whose master
   *  reports capability bit 4 in its own 64/03 on this connection (`offered`) */
  | "ccl.section"
  /** its read of the master's value */
  | "ccl.read"
  /** its own save: an installation, a confirmed read with the master's serial (`available`, `target`), Group0 bit 0 not
   *  known off (`writeLocked`), a valid value (`ready`) other than the stored one (`same`) */
  | "ccl.save"
  /** RS485-1/2: the master's 64/03 not answered on this link (`available`: its capabilities are known): ask it again
   *  on a click, nothing written */
  | "ccl.recheck"
  /** the same section over the add-on's feed (MQTT): the add-on's reading of the master, shown read-only, while the
   *  feed's master reports capability bit 4 in its 64/03 (`offered`); no field, no save, no read */
  | "ccl.feed"
  /** Parameters, per pack: „EXT — Vollerkennung“, on a direct RS485 connection (either bus) where the chosen pack reports
   *  capability bit 6 in its own 64/03 on this connection (`offered`); the preview shows it too */
  | "fd.section"
  /** the same place for a pack whose own capabilities are known (`available`) but lack bit 6: one short line instead */
  | "fd.note"
  /** RS485-1/2: the pack's 64/03 not answered on this link (`available`: its capabilities are known): ask again */
  | "fd.recheck"
  /** its read of the pack's setting */
  | "fd.read"
  /** its mode, threshold and spread controls: only with an installation */
  | "fd.edit"
  /** its own save: an installation, a confirmed read with the pack's serial (`available`, `target`), Group0 bit 0 not known
   *  off on the CAN socket (`writeLocked`, before everything else that depends on the mode: the firmware checks it first, also
   *  for OEM), a valid setting (`ready`); Monitor/Active (not `oem`) also no failed condition (`invalid`) and known fresh
   *  limits (`unknownLimits`); a change (`same`) */
  | "fd.save"
  /** over the add-on's feed: a line that feed v1 carries neither the setting nor the snapshot, where the feed's identity of
   *  the pack reports them (`offered`) */
  | "fd.feed"
  /** Pack view: the live diagnosis, where the pack's own 64/03 reports bit 5 (`offered`): values on a direct connection
   *  (and in the preview), one read-only line over the feed */
  | "fdl.panel"
  /** its refresh (not over the feed) */
  | "fdl.refresh";

/** The writes of the Parameters view; one runs at a time. */
export type WriteKind = "clock" | "can" | "cal" | "params" | "serial" | "name" | "ctl" | "marker" | "multi" | "hs" | "ccl" | "fd";

export interface UiFacts {
  /** the source of the open connection: "bus" (RS485), "mqtt" (the add-on's feed), null: none */
  source: Source | null;
  /** the installation chosen in the sidebar (the one a connection belongs to); null: „Nur ansehen“ */
  chosen: string | null;
  /** the installation a control belongs to (a card in Installations) */
  subject?: string | null;
  /** the sidebar's source tab */
  way?: "bus" | "mqtt";
  /** the sidebar is connecting, connected, or retrying a lost connection: its fields stay as the connection was opened */
  linkPhase?: "idle" | "connecting" | "open" | "lost";
  /** another action holds the port (a flash, a maintenance action, a pack check) */
  portHeld?: boolean;
  /** a local action of the component runs (a rename, merge, save …) */
  busy?: boolean;
  /** the subject's settings are loaded (nothing is saved over settings not read yet) */
  loaded?: boolean;
  /** a flash or a recovery runs (until its end event) */
  flashRunning?: boolean;
  /** a firmware image is chosen */
  image?: boolean;
  /** the port an action works on is set */
  port?: boolean;
  /** „Platine flashen“: a board is chosen; recovery: a bootloader answered and „only this board“ is confirmed */
  target?: boolean;
  /** maintenance: the pack bus is quiet (no master polling) */
  quiet?: boolean;
  /** a pack row's flash: everything `flashBlocked` weighs (image, quiet, busy, running, address, master, pending, port) */
  flash?: Parameters<typeof flashBlocked>[0];
  /** maintenance: the packs picked for a flash series */
  picked?: number[];
  /** maintenance: a flash series' confirmation is open or a series runs */
  seriesOpen?: boolean;
  serialDiscoveryIncomplete?: boolean;
  /** maintenance: the first found pack whose String 2 did not answer (the series' reason names it) */
  serialMissing?: number | null;
  /** Parameters: the writes running now */
  writes?: Partial<Record<WriteKind, boolean>>;
  /** Parameters: a read of the parameters runs */
  reading?: boolean;
  /** Parameters: the pack whose column is being edited (null: none) */
  editing?: number | null;
  /** Parameters: the section asked about (`params.section`; none: a read-only section, locked by any write) */
  section?: WriteKind;
  /** Parameters: the connection can read parameters (connected, a bus that has them, packs listed) */
  canReadParams?: boolean;
  /** Parameters: this column can be edited (parameter writes offered on this channel, the column is a pack's read) */
  columnWritable?: boolean;
  /** Parameters: the pack at a pause of a run to several packs (its restore is free then) */
  pausedAt?: number | null;
  /** Parameters: the pack a decision is about (restore, Hard-Stop vs. the open editor); pack view: the pack shown */
  address?: number | null;
  /** the bus of the open RS485 connection */
  bus?: Bus | null;
  /** a network gateway entered without its port (`connCheck.tcpPortMissing`) */
  tcpNoPort?: boolean;
  /** the connection's firmware profile is read */
  profile?: boolean;
  /** the browser preview: nothing reaches a file or a device */
  demo?: boolean;
  /** the catalog offers the action on this connection (e.g. reading a pack's history) */
  offered?: boolean;
  /** a setting group is switched on (notifications) */
  enabled?: boolean;
  /** what the action works on is there (system values on the CAN socket) */
  available?: boolean;
  /** whether it is there is not known yet (a feed whose meta has not come) */
  availableUnknown?: boolean;
  /** there is something to act on (captured frames, loaded recording) */
  entries?: boolean;
  /** frame capture: its memory limit is reached */
  full?: boolean;
  /** the form an action needs is complete (host, port, a chosen port …; checked where it is typed) */
  ready?: boolean;
  /** a connect waits for the port another action holds */
  waiting?: boolean;
  /** another write or the section's owner holds this control */
  held?: boolean;
  /** the pack's power switching is locked over the CAN socket (Group0) */
  powerHeld?: boolean;
  /** the parameter write: the pack refused the last write and that is not cleared yet */
  refused?: boolean;
  /** the parameter write: the pack's last write is unconfirmed on this connection (nothing is sent until a read compared) */
  unconfirmed?: boolean;
  /** diagnosis: packs with current values, whether they are at rest, how many carry enough current, a zero reading
   *  (and one for the chosen reference point), the reference voltage entered now */
  diag?: { fresh: number; atRest: boolean; loaded: number; zeroed: boolean; outer: boolean; refs: boolean };
  /** BMS history: the connection is open (direct), the chosen pack answers on it */
  connected?: boolean;
  answering?: boolean;
  /** the CCL step: the value typed equals the one read */
  same?: boolean;
  /** the CCL step: the master's write release (Group0 bit 0) is known off; the full detection: the pack's */
  writeLocked?: boolean;
  /** the sidebar: the running poll may miss packs (a fixed selection, a single pack, a silent one, a search note) */
  mayMiss?: boolean;
  /** the post-flash check's reconnect: the sidebar would connect another port than at the last connect, and whether
   *  the user confirmed that */
  targetChanged?: boolean;
  confirmed?: boolean;
  /** the full detection: the chosen mode is OEM (exempt from the limit checks, never from the write release) */
  oem?: boolean;
  /** the full detection: the client check found a failed firmware condition */
  invalid?: boolean;
  /** the full detection: the limits of a fresh read of this link are not known */
  unknownLimits?: boolean;
  /** AI access: only chosen installations are shared */
  restricted?: boolean;
  /** the app runs on Windows */
  windows?: boolean;
}

export interface UiReason { key: string; params?: Record<string, unknown> }
/** `note`: a hint shown with an offered control (e.g. „gilt ab der nächsten Verbindung“). */
export interface UiDecision { visible: boolean; locked: boolean; reason?: UiReason; note?: UiReason }

const show = (note?: UiReason): UiDecision => ({ visible: true, locked: false, ...(note ? { note } : {}) });
const lock = (key: string): UiDecision => ({ visible: true, locked: true, reason: { key } });
const hide: UiDecision = { visible: false, locked: true };

// the sidebar's fields stay as the running connection was opened (a change would only count with the next connect)
const fieldsLock = (f: UiFacts): UiDecision =>
  f.linkPhase && f.linkPhase !== "idle" ? lock("lock.connectionOpen") : f.portHeld ? lock("lock.portHeld") : show();

// what a flash is started with stays as it was while one runs or a check holds the panel
const inputsLock = (f: UiFacts): UiDecision | null =>
  f.flashRunning ? lock("lock.flashRunning") : f.busy ? lock("lock.busy") : null;

// a write other than the ones named runs
const otherWrite = (f: UiFacts, ...own: WriteKind[]) => Object.entries(f.writes ?? {}).some(([k, on]) => on && !own.includes(k as WriteKind));
const paramsWrite = (f: UiFacts) => !!f.writes?.params || !!f.writes?.multi;

// a series needs every found pack's String 2: the pack that did not answer is named, else the search is asked for
const seriesScanLock = (f: UiFacts): UiDecision => f.serialMissing != null
  ? { visible: true, locked: true, reason: { key: "maint.packs.serial.unread", params: { pack: packNo(f.serialMissing) } } }
  : lock("maint.err.refused.series-needs-scan");

export function decideUi(action: UiAction, f: UiFacts): UiDecision {
  const own = f.subject != null && f.subject === f.chosen;
  // the subject's connection is open (either source): its answers are recorded under it
  const ownLive = own && f.source !== null;
  switch (action) {
    case "installation.choose":
      return own || f.source !== null ? hide : show();
    case "installation.switchConnected":
      if (own || f.source === null) return hide;
      return f.busy ? lock("lock.busy") : show();
    case "installation.editWiring":
      if (f.loaded === false) return lock("lock.loading");
      // the bus rule is bound when an RS485 connection opens; over MQTT nothing is sent to a BMS
      if (own && f.source === "bus") return lock("lock.wiringLive");
      if (ownLive) return show({ key: "lock.nextBus" });
      return show();
    case "installation.editPacks":
      if (f.loaded === false) return lock("lock.loading");
      if (f.busy) return lock("lock.busy");
      if (own && f.source === "bus") return show({ key: "lock.nextConnect" });
      return show();
    case "installation.delete":
    case "installation.mergeAway":
      if (f.busy) return lock("lock.busy");
      if (ownLive) return lock("lock.connectedInstallation");
      return show();
    case "connection.editFields":
      return fieldsLock(f);
    case "connection.packsPicker":
      if (f.way !== "bus" || f.chosen !== null) return hide;
      return fieldsLock(f);
    case "connection.packsText":
      return f.way === "bus" && f.chosen !== null ? show() : hide;
    case "firmware.tab":
    case "maintenance.editPorts":
      return f.flashRunning ? lock("lock.flashRunning") : show();
    case "firmware.inputs":
      return inputsLock(f) ?? show();
    case "firmware.benchSearch":
      return inputsLock(f) ?? (!f.port ? lock("lock.noPort") : show());
    case "firmware.benchFlash":
      return inputsLock(f) ?? (!f.target ? lock("lock.noTarget") : !f.image ? lock("lock.noImage") : show());
    case "firmware.recoverProbe":
      return inputsLock(f) ?? (!f.port ? lock("lock.noPort") : show());
    case "firmware.recover":
      return inputsLock(f) ?? (!f.image ? lock("lock.noImage") : !f.target ? lock("lock.oneBoard") : show());
    case "firmware.readTarget":
      if (f.flashRunning) return lock("lock.flashRunning");
      if (f.portHeld) return lock("lock.portHeld");
      if (f.busy) return lock("lock.busy");
      return f.port ? show() : lock("lock.noPort");
    case "firmware.postRead":
      if (f.flashRunning) return lock("lock.flashRunning");
      if (f.connected && f.bus === "pack") return lock("lock.monitorHolds");
      if (f.busy) return lock("lock.busy");
      return f.port ? show() : lock("lock.noPort");
    case "firmware.reconnect": {
      if (f.linkPhase === "open") return hide;
      if (f.subject !== f.chosen) return lock("lock.otherInstallation");
      const c = decideUi("connection.connect", f);
      if (c.locked) return c;
      return f.targetChanged && !f.confirmed ? lock("lock.confirmTarget") : show();
    }
    case "maintenance.flash": {
      if (!f.flash) return lock("lock.loading");
      const why = flashBlocked(f.flash);
      return why ? { visible: true, locked: true, reason: why } : show();
    }
    case "maintenance.seriesPick":
      if (!f.available) return hide;
      if (f.serialDiscoveryIncomplete) return seriesScanLock(f);
      return inputsLock(f) ?? show();
    case "maintenance.seriesEndIdle":
      if (!f.available) return hide;
      return inputsLock(f) ?? show();
    case "maintenance.flashSeries":
    case "maintenance.seriesStart": {
      if (f.serialDiscoveryIncomplete) return seriesScanLock(f);
      if (!f.flash) return lock("lock.loading");
      if (f.flashRunning || f.flash.running) return lock("maint.packs.why.running");
      if (f.busy || f.flash.busy) return lock("maint.packs.why.busy");
      // any open record, also of a picked pack: finishing that one is a single flash
      const p = f.flash.pending[0];
      if (p) return { visible: true, locked: true, reason: { key: "maint.series.why.pending", params: { pack: pendingPackLabel(p.pack), port: keyLabel(p.endpoint) } } };
      if ((f.picked?.length ?? 0) < 2) return lock("maint.series.why.pick");
      // offered only where a single flash would be offered for every picked pack
      for (const address of f.picked ?? []) {
        const why = flashBlocked({ ...f.flash, address });
        if (why) return { visible: true, locked: true, reason: why };
      }
      return action === "maintenance.seriesStart" && !f.ready ? lock("maint.series.why.phrase") : show();
    }
    // halt and release are the way out of a maintenance: only another panel action holds them (a set marker never does)
    case "maintenance.halt":
      return f.busy ? lock("lock.busy") : show();
    // a release makes the bus not quiet: the series being confirmed or running would fail at its next pack
    case "maintenance.release":
      if (f.busy) return lock("lock.busy");
      return f.seriesOpen ? lock("lock.seriesOpen") : show();
    case "maintenance.takePort":
      if (f.flashRunning) return lock("lock.flashRunning");
      return f.busy ? lock("lock.busy") : show();
    case "maintenance.rescan":
      if (f.busy) return lock("lock.busy");
      if (f.flashRunning) return lock("lock.flashRunning");
      return f.quiet ? show() : lock("maint.packs.why.quiet");
    case "maintenance.adopt":
    case "marker.release":
      if (f.busy) return lock("lock.busy");
      if (f.flashRunning) return lock("lock.flashRunning");
      // the banner's release, like the panel's: not while a series of this installation is confirmed or runs
      return action === "marker.release" && f.seriesOpen ? lock("lock.seriesOpen") : show();
    case "marker.releaseCount": {
      const d = decideUi("marker.release", f);
      return d.locked ? d : f.ready ? show() : lock("lock.slaveCount");
    }
    // „Nur ansehen“ writes nothing to a pack: the marker is shown, set and clear are not offered (the backend refuses too)
    case "marker.change":
      if (!f.chosen) return { visible: false, locked: true, note: { key: "lock.viewOnly" } };
      if (f.busy) return lock("lock.busy");
      return f.held ? lock("lock.writeRunning") : show();
    // the manual clearing of a pending record stays reachable whatever else is locked by it
    case "pending.clear":
      return f.busy ? lock("lock.busy") : show();
    case "params.read":
      if (!f.canReadParams) return lock("lock.notConnected");
      if (f.reading) return lock("lock.reading");
      if (f.editing != null) return lock("lock.editOpen");
      // the full detection's save: a parameter read would refresh the pack under it (and the save locks against a read)
      return paramsWrite(f) || f.writes?.ctl || f.writes?.fd ? lock("lock.writeRunning") : show();
    case "params.clear":
      if (f.reading) return lock("lock.reading");
      if (f.editing != null) return lock("lock.editOpen");
      return paramsWrite(f) ? lock("lock.writeRunning") : show();
    case "params.editStart":
      if (!f.columnWritable) return lock("lock.notWritable");
      if (f.editing != null) return lock("lock.editOpen");
      if (f.reading) return lock("lock.reading");
      return otherWrite(f) ? lock("lock.writeRunning") : show();
    // an unconfirmed write freezes its draft: it belongs to that write until a read compared it (verify or discard stay)
    case "params.editField":
      if (paramsWrite(f)) return lock("lock.writeRunning");
      return f.unconfirmed ? lock("lock.unconfirmed") : show();
    case "params.restore":
      // at a pause the paused pack's restore is free; everything else waits for the run
      return otherWrite(f, ...(f.address != null && f.pausedAt === f.address ? ["params", "multi"] as WriteKind[] : ["params"] as WriteKind[])) ? lock("lock.writeRunning") : show();
    case "params.reread":
      if (f.reading) return lock("lock.reading");
      return paramsWrite(f) || f.writes?.fd ? lock("lock.writeRunning") : show();
    // an open edit does not hold it: the target is another pack, the draft stays (the backend compares fresh before
    // every write anyway)
    case "params.readTarget":
      if (!f.canReadParams) return lock("lock.notConnected");
      if (f.reading) return lock("lock.reading");
      return paramsWrite(f) || f.writes?.ctl || f.writes?.fd ? lock("lock.writeRunning") : show();
    case "params.section":
      if (f.section === undefined) return otherWrite(f) ? lock("lock.writeRunning") : show();
      if (otherWrite(f, f.section)) return lock("lock.writeRunning");
      // the pack's name comes from a parameter read: not while one runs
      if (f.section === "name" && f.reading) return lock("lock.reading");
      // the full detection checks against the pack's fresh parameters: no save while they are being read
      if (f.section === "fd" && f.reading) return lock("lock.reading");
      // Hard-Stop writes parameters of the pack whose editor is open
      if (f.section === "hs" && f.editing != null && f.editing === f.address) return lock("lock.editOpen");
      return show();
    case "bms.talk":
      return f.source === "bus" ? show() : hide;
    // the CAN socket's binary read is offered always there (also without any proof)
    case "pack.askSerials":
      return f.source === "bus" && f.bus === "can" && f.profile ? show() : hide;
    // a slave's own 64/03 (the master has its profile)
    case "pack.probe":
      // the CAN socket asks the master with its profile; on RS485-1/2 every pack answers its own 64/03
      if (f.source !== "bus" || !f.profile || (f.bus === "can" && f.address === 0)) return hide;
      return f.busy ? lock("lock.busy") : show();
    case "bmsHistory.read":
      if (!f.connected) return lock("lock.notConnected");
      if (f.address == null) return lock("lock.noTarget");
      if (!f.answering || !f.offered) return lock("lock.notOffered");
      return f.reading ? lock("lock.reading") : show();
    case "bmsHistory.pick":
      return f.reading ? lock("lock.reading") : show();
    case "bmsHistory.cancel":
      return f.reading ? show() : hide;
    case "bmsHistory.save":
      return f.entries && !f.reading ? show() : hide;
    case "bmsHistory.recheck":
      if (!f.connected || f.bus !== "can" || f.demo || f.available !== false) return hide;
      return f.busy || f.reading ? lock("lock.busy") : show();
    case "notifications.toggle":
    case "notifications.field":
      if (!f.chosen) return lock("lock.noInstallation");
      return f.loaded === false ? lock("lock.loading") : show();
    // the master's values are a choice of the installation („Nur ansehen“ records nothing)
    case "recording.system":
      // not known yet: the choice is the installation's and may be made before the source says
      if (!f.available && !f.availableUnknown) return lock("rec.systemUnavailable");
      return f.chosen ? show() : lock("rec.targetNeedsInstallation");
    case "diag.zero":
      if (!f.diag?.fresh) return lock("lock.diagNoFresh");
      return f.diag.atRest ? show() : lock("lock.diagNotAtRest");
    case "diag.measure":
      if (!f.diag?.zeroed) return lock("lock.diagNoZero");
      if (!f.diag.outer) return lock("lock.diagNoOuter");
      if (!f.diag.refs) return lock("lock.diagNoRef");
      return f.diag.loaded > 0 ? show() : lock("lock.diagNoLoad");
    // not connected the bus is not known yet: the choice stays open for the next connection
    case "recording.systemOnly":
      // only the master's values from a source that does not say yet whether it has them: never offered blind
      if (f.connected && f.availableUnknown) return lock("rec.systemUnknown");
      return f.connected && !f.available ? lock("rec.systemUnavailable") : show();
    case "capture.toggle":
      if (f.demo) return lock("lock.demo");
      if (f.loaded === false) return lock("lock.loading");
      return f.full ? lock("lock.captureFull") : show();
    case "capture.export":
      if (f.demo) return lock("lock.demo");
      if (f.busy) return lock("lock.busy");
      return f.entries ? show() : lock("lock.nothing");
    case "capture.clear":
      if (f.busy) return lock("lock.busy");
      return f.entries || f.full ? show() : lock("lock.nothing");
    case "history.export":
      if (f.demo) return lock("lock.demo");
      return f.entries ? show() : lock("lock.nothing");
    case "history.import":
      if (f.demo) return lock("lock.demo");
      return f.chosen ? show() : lock("lock.noInstallation");
    case "history.enable":
      return f.demo ? lock("lock.demo") : show();
    case "connection.connect":
      if (f.linkPhase === "connecting") return lock("lock.connecting");
      if (f.portHeld) return lock("lock.portHeld");
      if (f.loaded === false) return lock("lock.loading");
      if (f.tcpNoPort) return lock("lock.tcpNoPort");
      return f.ready ? show() : lock("lock.formIncomplete");
    case "installation.savePorts":
      if (f.busy) return lock("lock.busy");
      if (f.held) return lock("lock.writeRunning");
      return f.tcpNoPort ? lock("lock.tcpNoPort") : show();
    case "connection.cancel":
      return f.waiting || f.linkPhase === "connecting" ? show() : hide;
    case "connection.disconnect":
      if (f.waiting || (f.linkPhase !== "open" && f.linkPhase !== "lost")) return hide;
      return f.portHeld ? lock("lock.portHeld") : show();
    case "bank.adopt":
      if (f.portHeld) return lock("lock.portHeld");
      return f.busy ? lock("lock.busy") : show();
    case "bank.leave":
      if (f.portHeld) return lock("lock.portHeld");
      if (f.linkPhase === "connecting") return lock("lock.connecting");
      return f.busy ? lock("lock.busy") : show();
    case "profile.recheck":
      if (f.portHeld) return lock("lock.portHeld");
      return f.busy ? lock("lock.busy") : show();
    // the Firmware view also works without a connection (bench, recovery): only the add-on's feed keeps it away
    case "view.busTools":
      return f.source === "mqtt" ? hide : show();
    case "clock.setAll":
      if (!f.available) return hide;
      return decideUi("section.act", f);
    case "section.act":
      if (f.busy) return lock("lock.busy");
      return f.held ? lock("lock.writeRunning") : show();
    case "pack.power":
      if (f.busy) return lock("lock.busy");
      if (f.held) return lock("lock.writeRunning");
      if (f.powerHeld) return lock("lock.powerLocked");
      if (f.loaded === false) return lock("lock.cutoffUnread");
      return f.available === false ? lock("lock.noStatus") : show();
    case "params.write":
      if (f.busy) return lock("lock.busy");
      if (f.held) return lock("lock.writeRunning");
      // a read may still change what the write goes to (a target read in the picker)
      if (f.reading) return lock("lock.reading");
      if (f.unconfirmed) return lock("lock.unconfirmed");
      return f.refused ? lock("lock.refused") : show();
    case "connection.brokerFields":
      return fieldsLock(f).locked ? fieldsLock(f) : f.loaded === false ? lock("lock.loading") : show();
    case "connection.saveOffer":
    case "app.navigate":
      return f.portHeld ? lock("lock.portHeld") : show();
    case "connection.otherBus":
      if (!f.available || f.linkPhase !== "idle") return hide;
      return f.portHeld ? lock("lock.portHeld") : show();
    case "connection.searchBus":
    case "connection.addFound":
      if (f.linkPhase !== "open" || f.way !== "bus" || f.demo) return hide;
      if (action === "connection.addFound" && !f.available) return hide;
      if (action === "connection.searchBus" && !f.mayMiss) return hide;
      if (f.portHeld) return lock("lock.portHeld");
      return f.busy ? lock("lock.busy") : show();
    case "params.loadStored":
      if (f.demo) return lock("lock.demo");
      return f.chosen ? show() : lock("lock.noInstallation");
    case "history.reveal":
    case "file.reveal":
    case "notifications.test":
      return f.demo ? hide : show();
    case "cells.act":
      return f.loaded === false ? lock("lock.loading") : show();
    case "ai.section":
      return f.demo ? hide : show();
    case "ai.switch":
      if (f.demo) return hide;
      if (f.loaded === false) return lock("lock.loading");
      if (f.busy) return lock("lock.busy");
      // without the installation data nothing may be widened (switching off stays possible: ai.enable)
      return f.available === false ? lock("lock.aiNoStore") : show();
    case "ai.enable":
      if (f.demo) return hide;
      if (f.loaded === false) return lock("lock.loading");
      if (f.busy) return lock("lock.busy");
      return !f.enabled && f.available === false ? lock("lock.aiNoStore") : show();
    case "ai.sql":
      if (f.demo) return hide;
      if (f.loaded === false) return lock("lock.loading");
      if (f.busy) return lock("lock.busy");
      if (f.available === false) return lock("lock.aiNoStore");
      if (!f.enabled) return lock("lock.aiOff");
      return f.restricted ? lock("lock.aiSqlRestricted") : show();
    case "ai.check":
      if (f.demo) return hide;
      return f.busy ? lock("lock.busy") : show();
    case "update.mcpHint":
      return f.windows ? show() : hide;
    case "update.check":
      return f.available ? hide : f.busy ? lock("lock.busy") : show();
    case "update.install":
      return f.available ? show() : hide;
    case "pack.section":
      return f.address != null && f.connected && f.offered ? show() : hide;
    case "params.name":
      if (f.busy) return lock("lock.busy");
      if (f.held) return lock("lock.writeRunning");
      if (!f.available) return lock("lock.notRead");
      return f.refused ? lock("lock.refused") : show();
    case "params.onlyDiff":
      return f.available ? show() : lock("par.onlyDiffNeeds");
    case "report.export":
      return f.entries ? show() : lock("lock.nothing");
    case "ccl.section":
      return f.source === "bus" && (f.bus === "can" || f.bus === "pack") && f.connected && f.offered && !f.demo ? show() : hide;
    case "ccl.recheck":
      if (f.source !== "bus" || f.bus !== "pack" || !f.connected || f.demo || f.available) return hide;
      return f.busy ? lock("lock.busy") : show();
    case "ccl.feed":
      return f.source === "mqtt" && f.offered && !f.demo ? show() : hide;
    case "ccl.read":
      if (f.busy) return lock("lock.busy");
      return f.held ? lock("lock.writeRunning") : show();
    case "ccl.edit":
      if (!f.chosen) return hide;
      return f.busy ? lock("lock.busy") : show();
    case "hs.switch":
      if (!f.chosen) return hide;
      if (f.busy) return lock("lock.busy");
      return f.held ? lock("lock.writeRunning") : show();
    case "fd.section":
      return (f.source === "bus" && (f.bus === "can" || f.bus === "pack") && f.connected && f.offered) || (f.demo && f.offered) ? show() : hide;
    case "fd.note":
      return (f.source === "bus" && f.connected) || f.demo ? (f.available && !f.offered ? show() : hide) : hide;
    case "fd.recheck":
      if (f.source !== "bus" || f.bus !== "pack" || !f.connected || f.demo || f.available) return hide;
      return f.busy ? lock("lock.busy") : show();
    case "fd.read":
    case "fdl.refresh":
      if (action === "fdl.refresh" && f.source === "mqtt") return hide;
      if (f.busy) return lock("lock.busy");
      return f.held ? lock("lock.writeRunning") : show();
    case "fd.edit":
      if (!f.chosen && !f.demo) return hide;
      return f.busy ? lock("lock.busy") : show();
    case "fd.save":
      if (!f.chosen && !f.demo) return lock("lock.fdViewOnly");
      if (f.busy) return lock("lock.busy");
      if (f.held) return lock("lock.writeRunning");
      if (!f.available) return lock("lock.fdUnread");
      if (!f.target) return lock("lock.fdNoSerial");
      if (f.writeLocked) return lock("lock.fdWriteLocked");
      if (!f.ready) return lock("lock.fdBadValue");
      if (!f.oem && f.invalid) return lock("lock.fdInvalid");
      if (!f.oem && f.unknownLimits) return lock("lock.fdNoLimits");
      return f.same ? lock("lock.fdSame") : show();
    case "fd.feed":
      return f.source === "mqtt" && f.offered && !f.demo ? show() : hide;
    case "fdl.panel":
      if (!f.offered) return hide;
      return f.demo || (f.source === "bus" && f.connected) || f.source === "mqtt" ? show() : hide;
    case "ccl.save":
      if (!f.chosen) return lock("lock.cclViewOnly");
      if (f.busy) return lock("lock.busy");
      if (f.held) return lock("lock.writeRunning");
      if (!f.available) return lock("lock.cclUnread");
      if (!f.target) return lock("lock.cclNoSerial");
      if (f.writeLocked) return lock("lock.cclWriteLocked");
      if (!f.ready) return lock("lock.cclBadValue");
      return f.same ? lock("lock.cclSame") : show();
  }
}

/** An action inside a section: its own action running (`busy`) or held by another write (`held`). */
export const actLocked = (busy: boolean, held: boolean): boolean => decideUi("section.act", { source: null, chosen: null, busy, held }).locked;

/** For JSX: the `disabled` of a control and its title (the reason, translated). */
export function lockProps(d: UiDecision, t: (key: string, params?: Record<string, unknown>) => string): { disabled: boolean; title?: string } {
  return d.locked ? { disabled: true, ...(d.reason ? { title: t(d.reason.key, d.reason.params) } : {}) } : { disabled: false };
}
