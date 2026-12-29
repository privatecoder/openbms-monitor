import { describe, expect, it } from "vitest";
import { decideUi, lockProps, type UiAction, type UiFacts } from "./locks";

const base: UiFacts = { source: null, chosen: "A", subject: "A" };
const state = (a: UiAction, f: Partial<UiFacts>) => {
  const d = decideUi(a, { ...base, ...f });
  return !d.visible ? "hidden" : d.locked ? `locked:${d.reason?.key}` : d.note ? `open:${d.note.key}` : "open";
};

describe("installation card", () => {
  it("wiring: fixed only while this installation runs over RS485, for the next direct connection over MQTT", () => {
    expect(state("installation.editWiring", { source: "bus" })).toBe("locked:lock.wiringLive");
    expect(state("installation.editWiring", { source: "mqtt" })).toBe("open:lock.nextBus");
    expect(state("installation.editWiring", { source: null })).toBe("open");
    // another installation's card: free whatever runs
    expect(state("installation.editWiring", { source: "bus", subject: "B" })).toBe("open");
    expect(state("installation.editWiring", { source: null, loaded: false })).toBe("locked:lock.loading");
  });
  it("packs: always editable once loaded, for the next connection while connected over RS485", () => {
    expect(state("installation.editPacks", { source: "bus" })).toBe("open:lock.nextConnect");
    expect(state("installation.editPacks", { source: "mqtt" })).toBe("open");
    expect(state("installation.editPacks", { source: null, subject: "B" })).toBe("open");
    expect(state("installation.editPacks", { loaded: false })).toBe("locked:lock.loading");
    expect(state("installation.editPacks", { busy: true })).toBe("locked:lock.busy");
  });
  it("delete and merge away: never the connected installation, whichever source", () => {
    for (const a of ["installation.delete", "installation.mergeAway"] as const) {
      expect(state(a, { source: "bus" })).toBe("locked:lock.connectedInstallation");
      expect(state(a, { source: "mqtt" })).toBe("locked:lock.connectedInstallation");
      expect(state(a, { source: null })).toBe("open");
      expect(state(a, { source: "bus", subject: "B" })).toBe("open");
      expect(state(a, { busy: true })).toBe("locked:lock.busy");
    }
  });
  it("choose: only another installation while nothing is connected", () => {
    expect(state("installation.choose", { subject: "B" })).toBe("open");
    expect(state("installation.choose", {})).toBe("hidden");
    expect(state("installation.choose", { subject: "B", source: "mqtt" })).toBe("hidden");
  });
  it("another installation while connected: only the explicit disconnect-and-open", () => {
    expect(state("installation.switchConnected", { subject: "B", source: "bus" })).toBe("open");
    expect(state("installation.switchConnected", { subject: "B", source: "mqtt", busy: true })).toBe("locked:lock.busy");
    expect(state("installation.switchConnected", { subject: "B" })).toBe("hidden");
    expect(state("installation.switchConnected", { source: "bus" })).toBe("hidden");
  });
});

describe("sidebar connection", () => {
  it("fields stay as the connection was opened, and while another action holds the port", () => {
    expect(state("connection.editFields", { linkPhase: "idle" })).toBe("open");
    for (const p of ["connecting", "open", "lost"] as const) expect(state("connection.editFields", { linkPhase: p })).toBe("locked:lock.connectionOpen");
    expect(state("connection.editFields", { linkPhase: "idle", portHeld: true })).toBe("locked:lock.portHeld");
  });
  it("the pack picker only for „Nur ansehen“ on RS485; with an installation its setting as text", () => {
    expect(state("connection.packsPicker", { chosen: null, way: "bus", linkPhase: "idle" })).toBe("open");
    expect(state("connection.packsPicker", { chosen: null, way: "bus", linkPhase: "open" })).toBe("locked:lock.connectionOpen");
    expect(state("connection.packsPicker", { chosen: "A", way: "bus" })).toBe("hidden");
    expect(state("connection.packsPicker", { chosen: null, way: "mqtt" })).toBe("hidden");
    expect(state("connection.packsText", { chosen: "A", way: "bus" })).toBe("open");
    expect(state("connection.packsText", { chosen: "A", way: "mqtt" })).toBe("hidden");
    expect(state("connection.packsText", { chosen: null, way: "bus" })).toBe("hidden");
  });
  it("lockProps gives disabled and the reason as title", () => {
    const t = (k: string) => `T(${k})`;
    expect(lockProps(decideUi("connection.editFields", { ...base, linkPhase: "open" }), t)).toEqual({ disabled: true, title: "T(lock.connectionOpen)" });
    expect(lockProps(decideUi("connection.editFields", { ...base, linkPhase: "idle" }), t)).toEqual({ disabled: false });
  });
});

describe("firmware and maintenance", () => {
  const fw: UiFacts = { source: null, chosen: "A", image: true, port: true };
  const s = (a: UiAction, f: Partial<UiFacts>) => state(a, { ...fw, ...f });
  it("what a flash starts with stays fixed while one runs or a check holds the panel", () => {
    for (const a of ["firmware.inputs", "firmware.benchSearch", "firmware.recoverProbe"] as const) {
      expect(s(a, {})).toBe("open");
      expect(s(a, { flashRunning: true })).toBe("locked:lock.flashRunning");
      expect(s(a, { busy: true })).toBe("locked:lock.busy");
    }
    expect(s("firmware.benchSearch", { port: false })).toBe("locked:lock.noPort");
    expect(s("firmware.tab", { flashRunning: true })).toBe("locked:lock.flashRunning");
    expect(s("firmware.tab", { busy: true })).toBe("open");
  });
  it("bench flash and recovery need their target, the image, and nothing running", () => {
    expect(s("firmware.benchFlash", { target: true })).toBe("open");
    expect(s("firmware.benchFlash", { target: false })).toBe("locked:lock.noTarget");
    expect(s("firmware.benchFlash", { target: true, image: false })).toBe("locked:lock.noImage");
    expect(s("firmware.benchFlash", { target: true, flashRunning: true })).toBe("locked:lock.flashRunning");
    expect(s("firmware.recover", { target: true })).toBe("open");
    expect(s("firmware.recover", { target: false })).toBe("locked:lock.oneBoard");
    expect(s("firmware.recover", { target: true, image: false })).toBe("locked:lock.noImage");
    expect(s("firmware.recover", { target: true, busy: true })).toBe("locked:lock.busy");
  });
  it("a read of the target: not while flashing, the port is held or a read runs", () => {
    expect(s("firmware.readTarget", {})).toBe("open");
    expect(s("firmware.readTarget", { flashRunning: true })).toBe("locked:lock.flashRunning");
    expect(s("firmware.readTarget", { portHeld: true })).toBe("locked:lock.portHeld");
    expect(s("firmware.readTarget", { busy: true })).toBe("locked:lock.busy");
    expect(s("firmware.readTarget", { port: false })).toBe("locked:lock.noPort");
  });
  it("halt and release only wait for another panel action; rescan needs a quiet bus", () => {
    for (const a of ["maintenance.halt", "maintenance.release"] as const) {
      expect(s(a, { flashRunning: true })).toBe("open");
      expect(s(a, { busy: true })).toBe("locked:lock.busy");
    }
    expect(s("maintenance.rescan", { quiet: true })).toBe("open");
    expect(s("maintenance.rescan", { quiet: false })).toBe("locked:maint.packs.why.quiet");
    expect(s("maintenance.rescan", { quiet: true, flashRunning: true })).toBe("locked:lock.flashRunning");
    expect(s("maintenance.adopt", { flashRunning: true })).toBe("locked:lock.flashRunning");
    expect(s("maintenance.editPorts", { flashRunning: true })).toBe("locked:lock.flashRunning");
    expect(s("maintenance.editPorts", { busy: true })).toBe("open");
  });
  it("a pack row's flash: the reasons of flashBlocked, in its order", () => {
    const image = { kind: "original" } as never;
    const flash = { image, quiet: true, busy: false, running: false, address: 1, master: null, pending: [], port: "serial:/dev/p" };
    expect(s("maintenance.flash", { flash })).toBe("open");
    expect(s("maintenance.flash", { flash: { ...flash, quiet: false } })).toBe("locked:maint.packs.why.quiet");
    expect(s("maintenance.flash", { flash: { ...flash, running: true } })).toBe("locked:maint.packs.why.running");
    expect(s("maintenance.flash", { flash: { ...flash, image: null } })).toBe("locked:maint.packs.why.image");
    const pending = [{ id: 1, endpoint: "serial:/dev/p", pack: 3, since: 0 }] as never;
    expect(s("maintenance.flash", { flash: { ...flash, pending } })).toBe("locked:maint.err.bootloader-pending");
    // the pack the record is of may be flashed again (to finish it)
    expect(s("maintenance.flash", { flash: { ...flash, pending, address: 3 } })).toBe("open");
  });
  it("a flash series: offered only where a single flash is offered for every picked pack", () => {
    const image = { kind: "original" } as never;
    const flash = { image, quiet: true, busy: false, running: false, address: 0, master: null, pending: [], port: "serial:/dev/p" };
    expect(s("maintenance.flashSeries", { flash, picked: [1, 2, 0] })).toBe("open");
    // fewer than two packs is a single flash
    expect(s("maintenance.flashSeries", { flash, picked: [1] })).toBe("locked:maint.series.why.pick");
    expect(s("maintenance.flashSeries", { flash, picked: [] })).toBe("locked:maint.series.why.pick");
    // what refuses a single flash refuses the series
    expect(s("maintenance.flashSeries", { flash: { ...flash, quiet: false }, picked: [1, 2] })).toBe("locked:maint.packs.why.quiet");
    expect(s("maintenance.flashSeries", { flash: { ...flash, image: null }, picked: [1, 2] })).toBe("locked:maint.packs.why.image");
    const master = { may_release: true } as never;
    expect(s("maintenance.flashSeries", { flash: { ...flash, master }, picked: [1, 2] })).toBe("open");
    expect(s("maintenance.flashSeries", { flash: { ...flash, master }, picked: [1, 0] })).toBe("locked:maint.packs.why.releaseFirst");
    // locked while anything runs
    expect(s("maintenance.flashSeries", { flash: { ...flash, running: true }, picked: [1, 2] })).toBe("locked:maint.packs.why.running");
    expect(s("maintenance.flashSeries", { flash, picked: [1, 2], flashRunning: true })).toBe("locked:maint.packs.why.running");
    expect(s("maintenance.flashSeries", { flash, picked: [1, 2], busy: true })).toBe("locked:maint.packs.why.busy");
    // any pending record, also of a picked pack (a single flash may finish that one)
    const pending = [{ id: 1, endpoint: "serial:/dev/p", pack: 2, since: 0 }] as never;
    expect(s("maintenance.flash", { flash: { ...flash, pending, address: 2 } })).toBe("open");
    expect(s("maintenance.flashSeries", { flash: { ...flash, pending }, picked: [1, 2] })).toBe("locked:maint.series.why.pending");
    // the start also needs the phrase
    expect(s("maintenance.seriesStart", { flash, picked: [1, 2], ready: false })).toBe("locked:maint.series.why.phrase");
    expect(s("maintenance.seriesStart", { flash, picked: [1, 2], ready: true })).toBe("open");
    expect(s("maintenance.seriesStart", { flash: { ...flash, pending }, picked: [1, 2], ready: true })).toBe("locked:maint.series.why.pending");
    // ending a series left open: offered after such a refusal, not while anything runs
    expect(s("maintenance.seriesEndIdle", { available: false })).toBe("hidden");
    expect(s("maintenance.seriesEndIdle", { available: true })).toBe("open");
    expect(s("maintenance.seriesEndIdle", { available: true, busy: true })).toBe("locked:lock.busy");
    expect(s("maintenance.seriesEndIdle", { available: true, flashRunning: true })).toBe("locked:lock.flashRunning");
    // the picker: shown with two packs, fixed while anything runs
    expect(s("maintenance.seriesPick", { available: false })).toBe("hidden");
    expect(s("maintenance.seriesPick", { available: true })).toBe("open");
    expect(s("maintenance.seriesPick", { available: true, serialDiscoveryIncomplete: true })).toBe("locked:maint.err.refused.series-needs-scan");
    expect(s("maintenance.seriesStart", { ready: true, serialDiscoveryIncomplete: true })).toBe("locked:maint.err.refused.series-needs-scan");
    // a pack whose serial did not answer is named, with its address
    const named = decideUi("maintenance.flashSeries", { source: null, chosen: "A", serialDiscoveryIncomplete: true, serialMissing: 3 });
    expect(named.reason).toEqual({ key: "maint.packs.serial.unread", params: { pack: "03" } });
    expect(s("maintenance.seriesPick", { available: true, busy: true })).toBe("locked:lock.busy");
    expect(s("maintenance.seriesPick", { available: true, flashRunning: true })).toBe("locked:lock.flashRunning");
  });
  it("the panel takes a port the monitor holds only on request, never during a flash or another action", () => {
    expect(state("maintenance.takePort", {})).toBe("open");
    expect(state("maintenance.takePort", { busy: true })).toBe("locked:lock.busy");
    expect(state("maintenance.takePort", { flashRunning: true })).toBe("locked:lock.flashRunning");
  });
  it("the marker section: „Nur ansehen“ reads only, set and clear need an installation", () => {
    const d = decideUi("marker.change", { source: "bus", chosen: null });
    expect(d.visible).toBe(false);
    expect(d.note?.key).toBe("lock.viewOnly");
    expect(state("marker.change", {})).toBe("open");
    expect(state("marker.change", { busy: true })).toBe("locked:lock.busy");
    expect(state("marker.change", { held: true })).toBe("locked:lock.writeRunning");
  });
  it("the banner: a pending record can always be cleared by hand; a marker is released unless a flash runs", () => {
    expect(s("pending.clear", { flashRunning: true })).toBe("open");
    expect(s("pending.clear", { busy: true })).toBe("locked:lock.busy");
    expect(s("marker.release", {})).toBe("open");
    expect(s("marker.release", { flashRunning: true })).toBe("locked:lock.flashRunning");
    // without a kept count the banner asks for the DIP slave count: released only with one typed
    expect(s("marker.releaseCount", { ready: false })).toBe("locked:lock.slaveCount");
    expect(s("marker.releaseCount", { ready: true })).toBe("open");
    expect(s("marker.releaseCount", { ready: true, flashRunning: true })).toBe("locked:lock.flashRunning");
    expect(s("marker.releaseCount", { ready: true, busy: true })).toBe("locked:lock.busy");
    // a series of this installation confirmed or running: the banner's release waits too (discarding a latent marker is a release)
    expect(s("marker.release", { seriesOpen: true })).toBe("locked:lock.seriesOpen");
    expect(s("marker.releaseCount", { ready: true, seriesOpen: true })).toBe("locked:lock.seriesOpen");
    expect(s("maintenance.adopt", { seriesOpen: true })).toBe("open");
  });
  it("the panel's release: not while a series is confirmed or runs (it would make the bus not quiet)", () => {
    expect(s("maintenance.release", { seriesOpen: true })).toBe("locked:lock.seriesOpen");
    expect(s("maintenance.release", { seriesOpen: false })).toBe("open");
    expect(s("maintenance.halt", { seriesOpen: true })).toBe("open");
  });
  it("a flash on a port where the search found another bank's master: every row and the series locked", () => {
    const image = { kind: "original" } as never;
    const flash = { image, quiet: true, busy: false, running: false, address: 1, master: null, pending: [], port: "serial:/dev/p", otherBank: true };
    expect(s("maintenance.flash", { flash })).toBe("locked:maint.packs.why.otherBank");
    expect(s("maintenance.flash", { flash: { ...flash, image: null } })).toBe("locked:maint.packs.why.image");
    expect(s("maintenance.flashSeries", { flash, picked: [1, 2] })).toBe("locked:maint.packs.why.otherBank");
    expect(s("maintenance.flash", { flash: { ...flash, otherBank: false } })).toBe("open");
  });
});

describe("parameters: one write at a time", () => {
  const pf: UiFacts = { source: null, chosen: null, canReadParams: true, editing: null };
  const s = (a: UiAction, f: Partial<UiFacts>) => state(a, { ...pf, ...f });
  it("read: connected with packs, not while reading, editing, or writing parameters or a control", () => {
    expect(s("params.read", {})).toBe("open");
    expect(s("params.read", { canReadParams: false })).toBe("locked:lock.notConnected");
    expect(s("params.read", { reading: true })).toBe("locked:lock.reading");
    expect(s("params.read", { editing: 0 })).toBe("locked:lock.editOpen");
    for (const k of ["params", "multi", "ctl"] as const) expect(s("params.read", { writes: { [k]: true } })).toBe("locked:lock.writeRunning");
    // a clock write does not hold the read
    expect(s("params.read", { writes: { clock: true } })).toBe("open");
    // view-only reads the CCL step and the hard stop, but offers no field or switch
    expect(s("ccl.edit", { chosen: null })).toBe("hidden");
    expect(s("ccl.edit", { chosen: "inst" })).toBe("open");
    expect(s("ccl.edit", { chosen: "inst", busy: true })).toBe("locked:lock.busy");
    expect(s("hs.switch", { chosen: null })).toBe("hidden");
    expect(s("hs.switch", { chosen: "inst" })).toBe("open");
    expect(s("hs.switch", { chosen: "inst", held: true })).toBe("locked:lock.writeRunning");
    // a target of the multi-write picker is read while the edit of another pack stays open
    expect(s("params.readTarget", { editing: 0 })).toBe("open");
    expect(s("params.readTarget", { canReadParams: false })).toBe("locked:lock.notConnected");
    expect(s("params.readTarget", { reading: true })).toBe("locked:lock.reading");
    for (const k of ["params", "multi", "ctl"] as const) expect(s("params.readTarget", { editing: 0, writes: { [k]: true } })).toBe("locked:lock.writeRunning");
  });
  it("an editor opens only on a writable column with nothing else running", () => {
    expect(s("params.editStart", { columnWritable: true })).toBe("open");
    expect(s("params.editStart", { columnWritable: false })).toBe("locked:lock.notWritable");
    expect(s("params.editStart", { columnWritable: true, editing: 2 })).toBe("locked:lock.editOpen");
    expect(s("params.editStart", { columnWritable: true, writes: { clock: true } })).toBe("locked:lock.writeRunning");
    expect(s("params.editField", { writes: { multi: true } })).toBe("locked:lock.writeRunning");
    expect(s("params.editField", { writes: { clock: true } })).toBe("open");
    // the draft of an unconfirmed write is frozen until a read compared it
    expect(s("params.editField", { unconfirmed: true })).toBe("locked:lock.unconfirmed");
  });
  it("sections: each waits for the others; name for a read, Hard-Stop for the editor of its pack", () => {
    expect(s("params.section", { section: "clock", writes: { clock: true } })).toBe("open");
    expect(s("params.section", { section: "clock", writes: { serial: true } })).toBe("locked:lock.writeRunning");
    expect(s("params.section", { writes: { clock: true } })).toBe("locked:lock.writeRunning");
    expect(s("params.section", {})).toBe("open");
    expect(s("params.section", { section: "name", reading: true })).toBe("locked:lock.reading");
    expect(s("params.section", { section: "hs", editing: 3, address: 3 })).toBe("locked:lock.editOpen");
    expect(s("params.section", { section: "hs", editing: 3, address: 4 })).toBe("open");
  });
  it("restore: free for the paused pack of a run, else only beside the parameter write", () => {
    expect(s("params.restore", { address: 2, writes: { params: true } })).toBe("open");
    expect(s("params.restore", { address: 2, writes: { multi: true } })).toBe("locked:lock.writeRunning");
    expect(s("params.restore", { address: 2, pausedAt: 2, writes: { multi: true } })).toBe("open");
    expect(s("params.restore", { address: 3, pausedAt: 2, writes: { multi: true } })).toBe("locked:lock.writeRunning");
  });
});

describe("asking a BMS directly", () => {
  const s = (a: UiAction, f: Partial<UiFacts>) => state(a, { source: "bus", chosen: null, bus: "can", profile: true, address: 3, ...f });
  it("only over the monitor's own RS485 connection, never over the add-on's feed", () => {
    expect(s("bms.talk", {})).toBe("open");
    expect(s("bms.talk", { source: "mqtt" })).toBe("hidden");
    expect(s("bms.talk", { source: null })).toBe("hidden");
  });
  it("the pack view's binary serial read and a slave's 64/03: CAN socket with a profile", () => {
    expect(s("pack.askSerials", {})).toBe("open");
    expect(s("pack.askSerials", { bus: "pack" })).toBe("hidden");
    expect(s("pack.askSerials", { profile: false })).toBe("hidden");
    expect(s("pack.askSerials", { source: "mqtt" })).toBe("hidden");
    expect(s("pack.probe", {})).toBe("open");
    expect(s("pack.probe", { address: 0 })).toBe("hidden");
    expect(s("pack.probe", { address: 0, bus: "pack" })).toBe("open");
    expect(s("pack.probe", { address: 4, bus: "pack" })).toBe("open");
    expect(s("pack.probe", { busy: true })).toBe("locked:lock.busy");
    expect(s("pack.probe", { source: "mqtt" })).toBe("hidden");
  });
});

describe("the rest: BMS history, notifications, capture, recording export", () => {
  const s = (a: UiAction, f: Partial<UiFacts>) => state(a, { source: null, chosen: "A", ...f });
  it("BMS history: read only where offered and not twice; the picker waits for a read", () => {
    expect(s("bmsHistory.read", { connected: true, address: 1, answering: true, offered: true })).toBe("open");
    expect(s("bmsHistory.read", { connected: true, address: 1, answering: true, offered: false })).toBe("locked:lock.notOffered");
    expect(s("bmsHistory.read", { connected: true, address: 1, answering: true, offered: true, reading: true })).toBe("locked:lock.reading");
    expect(s("bmsHistory.pick", { reading: true })).toBe("locked:lock.reading");
  });
  it("notifications belong to an installation; thresholds can be prepared while they are off", () => {
    expect(s("notifications.toggle", { loaded: true })).toBe("open");
    expect(s("notifications.toggle", { chosen: null })).toBe("locked:lock.noInstallation");
    expect(s("notifications.toggle", { loaded: false })).toBe("locked:lock.loading");
    expect(s("notifications.field", { loaded: true, enabled: false })).toBe("open");
    expect(s("notifications.field", { loaded: true, enabled: true })).toBe("open");
    expect(s("notifications.field", { chosen: null, enabled: false })).toBe("locked:lock.noInstallation");
    expect(s("notifications.field", { loaded: false })).toBe("locked:lock.loading");
    expect(s("recording.system", { available: false })).toBe("locked:rec.systemUnavailable");
    expect(s("recording.system", { available: true })).toBe("open");
    expect(s("recording.system", { available: true, chosen: null })).toBe("locked:rec.targetNeedsInstallation");
    // „Nur Master“ is not offered on a connection without master values; offline it stays open for the next one
    expect(s("recording.systemOnly", { connected: true, available: false })).toBe("locked:rec.systemUnavailable");
    expect(s("recording.systemOnly", { connected: false, available: false })).toBe("open");
    expect(s("recording.systemOnly", { connected: true, available: true })).toBe("open");
    // a feed whose bus is not known yet: „Nur Master“ waits, the master switch stays the installation's choice
    expect(s("recording.systemOnly", { connected: true, available: false, availableUnknown: true })).toBe("locked:rec.systemUnknown");
    expect(s("recording.system", { available: false, availableUnknown: true })).toBe("open");
  });
  it("the diagnosis steps name what is missing", () => {
    const d = { fresh: 2, atRest: true, loaded: 1, zeroed: true, outer: true, refs: true };
    expect(s("diag.zero", { diag: d })).toBe("open");
    expect(s("diag.zero", { diag: { ...d, fresh: 0 } })).toBe("locked:lock.diagNoFresh");
    expect(s("diag.zero", { diag: { ...d, atRest: false } })).toBe("locked:lock.diagNotAtRest");
    expect(s("diag.measure", { diag: d })).toBe("open");
    expect(s("diag.measure", { diag: { ...d, zeroed: false } })).toBe("locked:lock.diagNoZero");
    expect(s("diag.measure", { diag: { ...d, outer: false } })).toBe("locked:lock.diagNoOuter");
    expect(s("diag.measure", { diag: { ...d, refs: false } })).toBe("locked:lock.diagNoRef");
    expect(s("diag.measure", { diag: { ...d, loaded: 0 } })).toBe("locked:lock.diagNoLoad");
  });
  it("capture and the recording's export/import", () => {
    expect(s("capture.toggle", { loaded: true })).toBe("open");
    expect(s("capture.toggle", { loaded: true, full: true })).toBe("locked:lock.captureFull");
    expect(s("capture.toggle", { demo: true })).toBe("locked:lock.demo");
    expect(s("capture.export", { entries: true })).toBe("open");
    expect(s("capture.export", { entries: true, busy: true })).toBe("locked:lock.busy");
    expect(s("capture.export", { entries: false })).toBe("locked:lock.nothing");
    expect(s("capture.clear", { full: true })).toBe("open");
    expect(s("capture.clear", {})).toBe("locked:lock.nothing");
    expect(s("history.export", { entries: true })).toBe("open");
    expect(s("history.export", { entries: true, demo: true })).toBe("locked:lock.demo");
    expect(s("history.import", { chosen: null })).toBe("locked:lock.noInstallation");
  });
});

describe("the rest, completed: connection actions, bank check, sections, views", () => {
  const s = (a: UiAction, f: Partial<UiFacts>) => state(a, { source: null, chosen: "A", ...f });
  it("connect: not while connecting or the port is held, once loaded and the form is complete; reconnect while open", () => {
    expect(s("connection.connect", { linkPhase: "idle", ready: true })).toBe("open");
    expect(s("connection.connect", { linkPhase: "open", ready: true })).toBe("open");
    expect(s("connection.connect", { linkPhase: "connecting", ready: true })).toBe("locked:lock.connecting");
    expect(s("connection.connect", { linkPhase: "idle", ready: true, tcpNoPort: true })).toBe("locked:lock.tcpNoPort");
    expect(s("installation.savePorts", {})).toBe("open");
    expect(s("installation.savePorts", { tcpNoPort: true })).toBe("locked:lock.tcpNoPort");
    expect(s("installation.savePorts", { busy: true, tcpNoPort: true })).toBe("locked:lock.busy");
    expect(s("installation.savePorts", { held: true })).toBe("locked:lock.writeRunning");
    expect(s("connection.connect", { linkPhase: "idle", ready: true, portHeld: true })).toBe("locked:lock.portHeld");
    expect(s("connection.connect", { linkPhase: "idle", ready: true, loaded: false })).toBe("locked:lock.loading");
    expect(s("connection.connect", { linkPhase: "idle", ready: false })).toBe("locked:lock.formIncomplete");
  });
  it("cancel while connecting or waiting; disconnect once open or lost and not connecting", () => {
    expect(s("connection.cancel", { linkPhase: "connecting" })).toBe("open");
    expect(s("connection.cancel", { linkPhase: "idle", waiting: true })).toBe("open");
    expect(s("connection.cancel", { linkPhase: "open" })).toBe("hidden");
    expect(s("connection.disconnect", { linkPhase: "open" })).toBe("open");
    expect(s("connection.disconnect", { linkPhase: "lost", portHeld: true })).toBe("locked:lock.portHeld");
    expect(s("connection.disconnect", { linkPhase: "connecting" })).toBe("hidden");
    expect(s("connection.disconnect", { linkPhase: "idle" })).toBe("hidden");
  });
  it("bank check and profile re-check wait for the port and their own action", () => {
    expect(s("bank.adopt", {})).toBe("open");
    expect(s("bank.adopt", { busy: true })).toBe("locked:lock.busy");
    expect(s("bank.leave", { linkPhase: "connecting" })).toBe("locked:lock.connecting");
    expect(s("bank.leave", { portHeld: true })).toBe("locked:lock.portHeld");
    expect(s("profile.recheck", { busy: true })).toBe("locked:lock.busy");
  });
  it("sections and pack power: own action, another write, the CAN socket's power lock", () => {
    expect(s("section.act", {})).toBe("open");
    expect(s("section.act", { busy: true })).toBe("locked:lock.busy");
    expect(s("section.act", { held: true })).toBe("locked:lock.writeRunning");
    expect(s("pack.power", { powerHeld: true })).toBe("locked:lock.powerLocked");
    expect(s("pack.power", {})).toBe("open");
  });
  it("Firmware and Diagnosis only away from the add-on's feed (also without a connection)", () => {
    expect(s("view.busTools", { source: null })).toBe("open");
    expect(s("view.busTools", { source: "bus" })).toBe("open");
    expect(s("view.busTools", { source: "mqtt" })).toBe("hidden");
  });
  it("BMS history from raw facts; preview-only rules", () => {
    const h = { connected: true, address: 2, answering: true, offered: true };
    expect(s("bmsHistory.read", h)).toBe("open");
    expect(s("bmsHistory.read", { ...h, connected: false })).toBe("locked:lock.notConnected");
    expect(s("bmsHistory.read", { ...h, address: null })).toBe("locked:lock.noTarget");
    expect(s("bmsHistory.read", { ...h, answering: false })).toBe("locked:lock.notOffered");
    expect(s("bmsHistory.cancel", { reading: true })).toBe("open");
    expect(s("bmsHistory.save", { entries: true, reading: true })).toBe("hidden");
    // the CAN socket's capability question unanswered: ask again; answered or still asking: nothing to offer
    const r = { connected: true, bus: "can" as const, available: false };
    expect(s("bmsHistory.recheck", r)).toBe("open");
    expect(s("bmsHistory.recheck", { ...r, busy: true })).toBe("locked:lock.busy");
    expect(s("bmsHistory.recheck", { ...r, available: true })).toBe("hidden");
    expect(s("bmsHistory.recheck", { ...r, available: undefined })).toBe("hidden");
    expect(s("bmsHistory.recheck", { ...r, bus: "pack" as const })).toBe("hidden");
    expect(s("history.reveal", { demo: true })).toBe("hidden");
    expect(s("notifications.test", { demo: false })).toBe("open");
    expect(s("history.enable", { demo: true })).toBe("locked:lock.demo");
  });
});

describe("the rest, all of it: navigation, offers, broker fields, parameter write, status", () => {
  const s = (a: UiAction, f: Partial<UiFacts>) => state(a, { source: null, chosen: "A", ...f });
  it("navigation and the offers after a connect wait while an action holds the port", () => {
    for (const a of ["app.navigate", "connection.saveOffer"] as const) {
      expect(s(a, {})).toBe("open");
      expect(s(a, { portHeld: true })).toBe("locked:lock.portHeld");
    }
  });
  it("broker fields: like the connection's fields, and while the broker is read", () => {
    expect(s("connection.brokerFields", { linkPhase: "idle" })).toBe("open");
    expect(s("connection.brokerFields", { linkPhase: "open" })).toBe("locked:lock.connectionOpen");
    expect(s("connection.brokerFields", { linkPhase: "idle", loaded: false })).toBe("locked:lock.loading");
  });
  it("the parameter write and pack power without a status", () => {
    expect(s("params.write", {})).toBe("open");
    expect(s("params.write", { refused: true })).toBe("locked:lock.refused");
    expect(s("params.write", { held: true })).toBe("locked:lock.writeRunning");
    expect(s("params.write", { unconfirmed: true })).toBe("locked:lock.unconfirmed");
    expect(s("params.write", { reading: true })).toBe("locked:lock.reading");
    expect(s("pack.power", { loaded: false, available: true })).toBe("locked:lock.cutoffUnread");
    expect(s("pack.power", { loaded: true, available: true })).toBe("open");
    expect(s("pack.power", { available: false })).toBe("locked:lock.noStatus");
    expect(s("pack.power", { available: true })).toBe("open");
  });
});

describe("the last ones: other bus, stored parameters, files, cells, updates, pack sections", () => {
  const s = (a: UiAction, f: Partial<UiFacts>) => state(a, { source: null, chosen: "A", ...f });
  it("the other-bus offer only while idle and something answered there", () => {
    expect(s("connection.otherBus", { available: true, linkPhase: "idle" })).toBe("open");
    expect(s("connection.otherBus", { available: true, linkPhase: "connecting" })).toBe("hidden");
    expect(s("connection.otherBus", { available: true, linkPhase: "open" })).toBe("hidden");
    expect(s("connection.otherBus", { available: false, linkPhase: "idle" })).toBe("hidden");
    expect(s("connection.otherBus", { available: true, linkPhase: "idle", portHeld: true })).toBe("locked:lock.portHeld");
    // other addresses join the polling only on an explicit click, over RS485 while connected
    const open = { linkPhase: "open" as const, way: "bus" as const, mayMiss: true };
    expect(s("connection.searchBus", open)).toBe("open");
    // a search of all packs, every one answering: nothing the poll could miss, no offer
    expect(s("connection.searchBus", { ...open, mayMiss: false })).toBe("hidden");
    expect(s("connection.searchBus", { ...open, busy: true })).toBe("locked:lock.busy");
    expect(s("connection.searchBus", { ...open, portHeld: true })).toBe("locked:lock.portHeld");
    expect(s("connection.searchBus", { ...open, way: "mqtt" as const })).toBe("hidden");
    expect(s("connection.searchBus", { ...open, linkPhase: "idle" as const })).toBe("hidden");
    expect(s("connection.addFound", open)).toBe("hidden");
    expect(s("connection.addFound", { ...open, available: true })).toBe("open");
  });
  it("the post-flash check: its reads never stop a monitor on the pack bus; reconnect follows the sidebar's decision", () => {
    const read = { port: true, connected: true, bus: "can" as const };
    expect(s("firmware.postRead", read)).toBe("open");
    expect(s("firmware.postRead", { ...read, bus: "pack" as const })).toBe("locked:lock.monitorHolds");
    expect(s("firmware.postRead", { ...read, connected: false, bus: "pack" as const })).toBe("open");
    expect(s("firmware.postRead", { ...read, busy: true })).toBe("locked:lock.busy");
    expect(s("firmware.postRead", { ...read, flashRunning: true })).toBe("locked:lock.flashRunning");
    const again = { subject: "A", linkPhase: "idle" as const, ready: true, loaded: true };
    expect(s("firmware.reconnect", again)).toBe("open");
    expect(s("firmware.reconnect", { ...again, linkPhase: "open" as const })).toBe("hidden");
    // the sidebar's own reasons, so a click never just does nothing
    expect(s("firmware.reconnect", { ...again, linkPhase: "connecting" as const })).toBe("locked:lock.connecting");
    expect(s("firmware.reconnect", { ...again, ready: false })).toBe("locked:lock.formIncomplete");
    expect(s("firmware.reconnect", { ...again, tcpNoPort: true })).toBe("locked:lock.tcpNoPort");
    expect(s("firmware.reconnect", { ...again, portHeld: true })).toBe("locked:lock.portHeld");
    expect(s("firmware.reconnect", { ...again, subject: "B" })).toBe("locked:lock.otherInstallation");
    expect(s("firmware.reconnect", { ...again, targetChanged: true })).toBe("locked:lock.confirmTarget");
    expect(s("firmware.reconnect", { ...again, targetChanged: true, confirmed: true })).toBe("open");
  });
  it("the clock's batch: shown when a pack qualifies, held like the section's other actions", () => {
    expect(s("clock.setAll", { available: false })).toBe("hidden");
    expect(s("clock.setAll", { available: true })).toBe("open");
    expect(s("clock.setAll", { available: true, busy: true })).toBe("locked:lock.busy");
    expect(s("clock.setAll", { available: true, held: true })).toBe("locked:lock.writeRunning");
  });
  it("stored parameters need an installation; files and the cell database", () => {
    expect(s("params.loadStored", {})).toBe("open");
    expect(s("params.loadStored", { chosen: null })).toBe("locked:lock.noInstallation");
    expect(s("params.loadStored", { demo: true })).toBe("locked:lock.demo");
    expect(s("file.reveal", { demo: true })).toBe("hidden");
    expect(s("cells.act", { loaded: false })).toBe("locked:lock.loading");
    expect(s("cells.act", { loaded: true })).toBe("open");
  });
  it("AI access: not in the preview; the SQL switch needs access on and the full scope", () => {
    expect(s("ai.section", { demo: true })).toBe("hidden");
    expect(s("ai.section", {})).toBe("open");
    expect(s("ai.switch", { demo: true })).toBe("hidden");
    expect(s("ai.switch", { loaded: false })).toBe("locked:lock.loading");
    expect(s("ai.switch", { loaded: true, busy: true })).toBe("locked:lock.busy");
    expect(s("ai.switch", { loaded: true })).toBe("open");
    expect(s("ai.sql", { demo: true })).toBe("hidden");
    expect(s("ai.sql", { loaded: true, enabled: false })).toBe("locked:lock.aiOff");
    expect(s("ai.sql", { loaded: true, enabled: true, restricted: true })).toBe("locked:lock.aiSqlRestricted");
    expect(s("ai.sql", { loaded: true, enabled: true, restricted: false })).toBe("open");
    expect(s("ai.sql", { loaded: true, enabled: true, busy: true })).toBe("locked:lock.busy");
    expect(s("ai.check", { demo: true })).toBe("hidden");
    expect(s("ai.check", { busy: true })).toBe("locked:lock.busy");
    // switching off stays open while a check runs (the panel passes the check's run as busy for Check only)
    expect(s("ai.enable", { loaded: true, enabled: true })).toBe("open");
    expect(s("ai.check", {})).toBe("open");
    // without the installation data: switching off only
    expect(s("ai.enable", { loaded: true, enabled: true, available: false })).toBe("open");
    expect(s("ai.enable", { loaded: true, enabled: false, available: false })).toBe("locked:lock.aiNoStore");
    expect(s("ai.switch", { loaded: true, available: false })).toBe("locked:lock.aiNoStore");
    expect(s("ai.sql", { loaded: true, enabled: true, available: false })).toBe("locked:lock.aiNoStore");
    expect(s("update.mcpHint", { windows: true })).toBe("open");
    expect(s("update.mcpHint", {})).toBe("hidden");
  });
  it("updates: check unless one runs or is found; install once found", () => {
    expect(s("update.check", {})).toBe("open");
    expect(s("update.check", { busy: true })).toBe("locked:lock.busy");
    expect(s("update.check", { available: true })).toBe("hidden");
    expect(s("update.install", { available: true })).toBe("open");
    expect(s("update.install", {})).toBe("hidden");
  });
  it("a pack section: a chosen pack, the direct connection, offered by the firmware", () => {
    expect(s("pack.section", { address: 0, connected: true, offered: true })).toBe("open");
    expect(s("pack.section", { address: null, connected: true, offered: true })).toBe("hidden");
    expect(s("pack.section", { address: 1, connected: false, offered: true })).toBe("hidden");
    expect(s("pack.section", { address: 1, connected: true, offered: false })).toBe("hidden");
  });
});

describe("name, diff filter, report export", () => {
  const s = (a: UiAction, f: Partial<UiFacts>) => state(a, { source: null, chosen: null, ...f });
  it("the name: typed once read; written unless a refusal is open", () => {
    expect(s("params.name", { available: true })).toBe("open");
    expect(s("params.name", { available: false })).toBe("locked:lock.notRead");
    expect(s("params.name", { available: true, refused: true })).toBe("locked:lock.refused");
    expect(s("params.name", { available: true, held: true })).toBe("locked:lock.writeRunning");
    expect(s("params.name", { available: true, busy: true })).toBe("locked:lock.busy");
  });
  it("diff filter and report export need their data", () => {
    expect(s("params.onlyDiff", { available: false })).toBe("locked:par.onlyDiffNeeds");
    expect(s("params.onlyDiff", { available: true })).toBe("open");
    expect(s("report.export", { entries: false })).toBe("locked:lock.nothing");
    expect(s("report.export", { entries: true })).toBe("open");
  });
});

describe("EXT — CCL decrease step (master)", () => {
  const live: Partial<UiFacts> = { source: "bus", bus: "can", connected: true, offered: true };
  it("the section: only on a direct connection (either bus) whose master reports the capability", () => {
    expect(state("ccl.section", live)).toBe("open");
    expect(state("ccl.section", { ...live, offered: false })).toBe("hidden");
    // RS485-1/2 too (the master answers there only while it does not poll; the backend says so)
    expect(state("ccl.section", { ...live, bus: "pack" })).toBe("open");
    expect(state("ccl.section", { ...live, bus: null })).toBe("hidden");
    expect(state("ccl.section", { ...live, source: "mqtt" })).toBe("hidden");
    expect(state("ccl.section", { ...live, connected: false })).toBe("hidden");
    expect(state("ccl.section", { ...live, demo: true })).toBe("hidden");
  });
  it("over the add-on's feed: read-only, only while the feed's master reports the capability; the bus section never", () => {
    const feed: Partial<UiFacts> = { source: "mqtt", offered: true };
    expect(state("ccl.feed", feed)).toBe("open");
    expect(state("ccl.feed", { ...feed, chosen: null })).toBe("open");
    expect(state("ccl.feed", { ...feed, offered: false })).toBe("hidden");
    expect(state("ccl.feed", { ...feed, source: "bus" })).toBe("hidden");
    expect(state("ccl.feed", { ...feed, source: null })).toBe("hidden");
    expect(state("ccl.feed", { ...feed, demo: true })).toBe("hidden");
    expect(state("ccl.section", { ...feed, bus: "can", connected: true })).toBe("hidden");
  });
  it("check again: only on RS485-1/2 while the master's capabilities are not known, never in the preview", () => {
    const pack: Partial<UiFacts> = { source: "bus", bus: "pack", connected: true, available: false };
    expect(state("ccl.recheck", pack)).toBe("open");
    expect(state("ccl.recheck", { ...pack, busy: true })).toBe("locked:lock.busy");
    expect(state("ccl.recheck", { ...pack, available: true })).toBe("hidden");
    expect(state("ccl.recheck", { ...pack, bus: "can" })).toBe("hidden");
    expect(state("ccl.recheck", { ...pack, connected: false })).toBe("hidden");
    expect(state("ccl.recheck", { ...pack, demo: true })).toBe("hidden");
    // „Nur ansehen“ may ask too (a read)
    expect(state("ccl.recheck", { ...pack, chosen: null })).toBe("open");
  });
  it("the read: free unless its own action or another write runs", () => {
    expect(state("ccl.read", live)).toBe("open");
    expect(state("ccl.read", { ...live, busy: true })).toBe("locked:lock.busy");
    expect(state("ccl.read", { ...live, held: true })).toBe("locked:lock.writeRunning");
    // „Nur ansehen“ reads too
    expect(state("ccl.read", { ...live, chosen: null })).toBe("open");
  });
  it("the save: an installation, a confirmed read with the master's serial, the release, a new valid value", () => {
    const ok: Partial<UiFacts> = { ...live, available: true, target: true, ready: true, same: false, writeLocked: false };
    expect(state("ccl.save", ok)).toBe("open");
    expect(state("ccl.save", { ...ok, chosen: null })).toBe("locked:lock.cclViewOnly");
    expect(state("ccl.save", { ...ok, busy: true })).toBe("locked:lock.busy");
    expect(state("ccl.save", { ...ok, held: true })).toBe("locked:lock.writeRunning");
    // no value shown without a confirmed read: nothing to save over
    expect(state("ccl.save", { ...ok, available: false })).toBe("locked:lock.cclUnread");
    expect(state("ccl.save", { ...ok, target: false })).toBe("locked:lock.cclNoSerial");
    expect(state("ccl.save", { ...ok, writeLocked: true })).toBe("locked:lock.cclWriteLocked");
    expect(state("ccl.save", { ...ok, ready: false })).toBe("locked:lock.cclBadValue");
    expect(state("ccl.save", { ...ok, same: true })).toBe("locked:lock.cclSame");
    // the release not read yet: offered, the backend reads it fresh before sending
    expect(state("ccl.save", { ...ok, writeLocked: undefined })).toBe("open");
  });
  it("another write of the Parameters view holds the section, and it holds the others", () => {
    expect(state("params.section", { section: "ccl", writes: { params: true } })).toBe("locked:lock.writeRunning");
    expect(state("params.section", { section: "ccl", writes: { ccl: true } })).toBe("open");
    expect(state("params.section", { section: "hs", writes: { ccl: true } })).toBe("locked:lock.writeRunning");
  });
});

describe("EXT — full detection (per pack)", () => {
  const live: Partial<UiFacts> = { source: "bus", bus: "can", connected: true, offered: true };
  it("the section: a direct connection (either bus) where this pack reports bit 6; the preview too", () => {
    expect(state("fd.section", live)).toBe("open");
    expect(state("fd.section", { ...live, bus: "pack" })).toBe("open");
    expect(state("fd.section", { ...live, offered: false })).toBe("hidden");
    expect(state("fd.section", { ...live, source: "mqtt" })).toBe("hidden");
    expect(state("fd.section", { ...live, connected: false })).toBe("hidden");
    expect(state("fd.section", { ...live, bus: null })).toBe("hidden");
    expect(state("fd.section", { source: null, demo: true, offered: true })).toBe("open");
    expect(state("fd.section", { source: null, demo: true, offered: false })).toBe("hidden");
  });
  it("the note: a pack whose capabilities are known without bit 6; nothing while they are not known", () => {
    const known: Partial<UiFacts> = { ...live, offered: false, available: true };
    expect(state("fd.note", known)).toBe("open");
    expect(state("fd.note", { ...known, available: false })).toBe("hidden");
    expect(state("fd.note", { ...known, offered: true })).toBe("hidden");
    expect(state("fd.note", { ...known, connected: false })).toBe("hidden");
    expect(state("fd.note", { source: null, demo: true, available: true, offered: false })).toBe("open");
  });
  it("check again: RS485-1/2 while the pack's capabilities are not known", () => {
    const pack: Partial<UiFacts> = { source: "bus", bus: "pack", connected: true, available: false };
    expect(state("fd.recheck", pack)).toBe("open");
    expect(state("fd.recheck", { ...pack, busy: true })).toBe("locked:lock.busy");
    expect(state("fd.recheck", { ...pack, available: true })).toBe("hidden");
    expect(state("fd.recheck", { ...pack, bus: "can" })).toBe("hidden");
    expect(state("fd.recheck", { ...pack, demo: true })).toBe("hidden");
  });
  it("read and edit: the read is free (also „Nur ansehen“), the controls need an installation", () => {
    expect(state("fd.read", { ...live, chosen: null })).toBe("open");
    expect(state("fd.read", { ...live, busy: true })).toBe("locked:lock.busy");
    expect(state("fd.read", { ...live, held: true })).toBe("locked:lock.writeRunning");
    expect(state("fd.edit", { chosen: null })).toBe("hidden");
    expect(state("fd.edit", { chosen: "A" })).toBe("open");
    expect(state("fd.edit", { chosen: null, demo: true })).toBe("open");
    expect(state("fd.edit", { chosen: "A", busy: true })).toBe("locked:lock.busy");
  });
  it("the save: release before the OEM exemption, the limits only for Monitor and Active", () => {
    const ok: Partial<UiFacts> = { ...live, available: true, target: true, ready: true, same: false, writeLocked: false, oem: false, invalid: false, unknownLimits: false };
    expect(state("fd.save", ok)).toBe("open");
    expect(state("fd.save", { ...ok, chosen: null })).toBe("locked:lock.fdViewOnly");
    expect(state("fd.save", { ...ok, busy: true })).toBe("locked:lock.busy");
    expect(state("fd.save", { ...ok, held: true })).toBe("locked:lock.writeRunning");
    expect(state("fd.save", { ...ok, available: false })).toBe("locked:lock.fdUnread");
    expect(state("fd.save", { ...ok, target: false })).toBe("locked:lock.fdNoSerial");
    expect(state("fd.save", { ...ok, writeLocked: true })).toBe("locked:lock.fdWriteLocked");
    expect(state("fd.save", { ...ok, ready: false })).toBe("locked:lock.fdBadValue");
    expect(state("fd.save", { ...ok, invalid: true })).toBe("locked:lock.fdInvalid");
    expect(state("fd.save", { ...ok, unknownLimits: true })).toBe("locked:lock.fdNoLimits");
    expect(state("fd.save", { ...ok, same: true })).toBe("locked:lock.fdSame");
    // OEM: saved also with incompatible or unknown parameters, never past the CAN socket's release
    const oem = { ...ok, oem: true, invalid: true, unknownLimits: true };
    expect(state("fd.save", oem)).toBe("open");
    expect(state("fd.save", { ...oem, writeLocked: true })).toBe("locked:lock.fdWriteLocked");
    // the release not read yet (or RS485-1/2, where it does not gate): offered, the backend reads it fresh first
    expect(state("fd.save", { ...ok, writeLocked: undefined })).toBe("open");
    // the preview simulates the save
    expect(state("fd.save", { ...ok, chosen: null, demo: true })).toBe("open");
  });
  it("over the feed: one line, nothing to read or save; the live panel the same", () => {
    expect(state("fd.feed", { source: "mqtt", offered: true })).toBe("open");
    expect(state("fd.feed", { source: "mqtt", offered: false })).toBe("hidden");
    expect(state("fd.feed", { source: "bus", offered: true })).toBe("hidden");
    expect(state("fdl.panel", { source: "mqtt", offered: true })).toBe("open");
    expect(state("fdl.refresh", { source: "mqtt" })).toBe("hidden");
    expect(state("fdl.panel", { source: "bus", connected: true, offered: true })).toBe("open");
    expect(state("fdl.panel", { source: "bus", connected: true, offered: false })).toBe("hidden");
    expect(state("fdl.panel", { source: "bus", connected: false, offered: true })).toBe("hidden");
    expect(state("fdl.panel", { source: null, demo: true, offered: true })).toBe("open");
    expect(state("fdl.refresh", { source: "bus", busy: true })).toBe("locked:lock.busy");
  });
  it("its write holds the other sections of the Parameters view, and they hold it", () => {
    expect(state("params.section", { section: "fd", writes: { params: true } })).toBe("locked:lock.writeRunning");
    expect(state("params.section", { section: "fd", writes: { fd: true } })).toBe("open");
    expect(state("params.section", { section: "ccl", writes: { fd: true } })).toBe("locked:lock.writeRunning");
  });
  it("a parameter read and its save exclude each other, both ways", () => {
    const can = { canReadParams: true };
    // a save running: no parameter read (it would refresh the pack under the save)
    for (const action of ["params.read", "params.readTarget", "params.reread"] as const) {
      expect(state(action, { ...can, writes: { fd: true } })).toBe("locked:lock.writeRunning");
      expect(state(action, { ...can, writes: { fd: false } })).toBe("open");
    }
    // a parameter read running: the section's save waits
    expect(state("params.section", { section: "fd", reading: true })).toBe("locked:lock.reading");
    expect(state("params.section", { section: "fd", reading: false })).toBe("open");
  });
});
