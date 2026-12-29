import { describe, expect, it } from "vitest";
import { dipOffTick, keyParts, portKey, refusalParams, saveOffer, storedPort, withPort, packIsCanAdapter, busLine, needsQuiet, serialMissing, serialNote, busyMessage, busyWaitStep, defaultName, endpointKey, mergeSuggestion, pickable, preselect, errorKey, flashBlocked, latestOnly, masterLine, nameCheck, notOnBus, otherBank, packPortOf, packVersion, pendingBlock, portBusy, releaseFirst, setupEndpoints, setupFields, showDone } from "./maint";
import type { FirmwareImage, Installation, LiveStatus, MasterView, Pending } from "./api";

const inst: Installation = { id: "i", name: "Bank", endpoints: [], control: { kind: "serial", path: "/dev/a" } };
const tr = (key: string, params?: Record<string, unknown>) => (params ? `${key} ${JSON.stringify(params)}` : key);
const master = (patch: Partial<MasterView>): MasterView => ({ kind: "patched", version: "EMU1101-EXT Light 1.5.4", patch: "1.5", base: "16.06.13", build_id: "909a604e60e9225b", listed: "EMU1101-EXT Light 1.5.4", caps: { status_split: true, uart1_params: true, uart1_identity: true, write_gate: true, start_gate: true }, hard_stop: null, marker: "off", marker_word: "FFFFFFFF", slaves: 3, may_halt: true, may_release: false, ...patch });
const image = (kind: FirmwareImage["kind"]): FirmwareImage => ({ release: "16.06.13", device: "EMU1101", bytes: 1, blocks: 1, sha256: "ab", kind, custom: kind !== "original" });
const pending = (pack: number, endpoint = "serial:/dev/p"): Pending => ({ id: pack, endpoint, pack, release: "16.06.13", since: 0 });

describe("installations: an address book", () => {
  it("requires a name that no other installation has", () => {
    expect(nameCheck("  ", [])).toBe("maint.setup.err.nameRequired");
    expect(nameCheck("bank ", [inst])).toBe("maint.setup.err.nameTaken");
    expect(nameCheck("Bank", [inst], "i")).toBeNull();
    expect(defaultName([{ id: "x", name: "Anlage 2" }], "Anlage")).toBe("Anlage 3");
  });
  it("a gateway preselects its one active installation; several: keep the current one or let the user pick", () => {
    const a = { id: "a" }, b = { id: "b" };
    expect(preselect("b", [a])).toEqual({ do: "use", id: "a" });
    expect(preselect(null, [a])).toEqual({ do: "use", id: "a" });
    expect(preselect("a", [a])).toEqual({ do: "keep" });
    expect(preselect("b", [a, b])).toEqual({ do: "keep" });
    expect(preselect("c", [a, b])).toEqual({ do: "pick" });
    expect(preselect(null, [a, b])).toEqual({ do: "pick" });
    // not linked: the choice stays (also „Nur ansehen“)
    expect(preselect("c", [])).toEqual({ do: "keep" });
    expect(preselect(null, [])).toEqual({ do: "keep" });
  });
  it("the sidebar offers the active installations and an archived one only while it is chosen", () => {
    const list = [inst, { ...inst, id: "old", archived: true }];
    expect(pickable(list, "i").map((i) => i.id)).toEqual(["i"]);
    expect(pickable(list, "old").map((i) => i.id)).toEqual(["i", "old"]);
  });
  it("a moved-in installation is offered for merging only into the one installation that lists its endpoint", () => {
    const legacy: Installation = { id: "l", name: "GW:4196", endpoints: [], control: null, legacy: "GW:4196" };
    const bank: Installation = { id: "b", name: "Bank", endpoints: [], control: { kind: "tcp", addr: "gw:4196" } };
    const lab: Installation = { id: "lab", name: "Lab", endpoints: ["tcp:gw:4196"], control: null };
    expect(mergeSuggestion(legacy, [legacy, bank])?.id).toBe("b");
    expect(mergeSuggestion(legacy, [legacy, bank, lab])).toBeNull();
    expect(mergeSuggestion(legacy, [legacy])).toBeNull();
    expect(mergeSuggestion(bank, [legacy, bank])).toBeNull();
    const usb: Installation = { id: "u", name: "/dev/p", endpoints: [], control: null, legacy: "/dev/p" };
    expect(mergeSuggestion(usb, [usb, { ...lab, endpoints: ["serial:/dev/p"] }])?.id).toBe("lab");
  });
  it("the RS485-1/2 port is the first endpoint in stored order that is not the CAN socket, of any kind", () => {
    expect(packPortOf(null)).toBeNull();
    expect(packPortOf(inst)).toBeNull();
    // a mixed, ordered list: the same pick as the backend's `pack_port`
    expect(packPortOf({ ...inst, endpoints: ["serial:/dev/a", "tcp:192.0.2.7:4196", "serial:/dev/p"] })).toBe("tcp:192.0.2.7:4196");
    expect(packPortOf({ ...inst, endpoints: ["serial:/dev/p", "tcp:192.0.2.7:4196"] })).toBe("serial:/dev/p");
    expect(packPortOf({ ...inst, control: { kind: "tcp", addr: "192.0.2.7:4196" }, endpoints: ["tcp:192.0.2.7:4196", "serial:/dev/p"] })).toBe("serial:/dev/p");
    expect(packPortOf({ ...inst, endpoints: ["serial:/dev/a"] })).toBeNull();
    // the CAN adapter itself is named, not used
    expect(packIsCanAdapter({ ...inst, endpoints: ["serial:/dev/a"] })).toBe(true);
    expect(packIsCanAdapter({ ...inst, endpoints: ["serial:/dev/a", "serial:/dev/p"] })).toBe(false);
    expect(packIsCanAdapter(inst)).toBe(false);
    expect(setupFields({ ...inst, endpoints: ["serial:/dev/a"] }).packValue).toBe("/dev/a");
    // the same rule for the sidebar
    expect(storedPort({ ...inst, endpoints: ["serial:/dev/a", "tcp:192.0.2.7:4196"] }, "pack")).toEqual({ kind: "tcp", target: "192.0.2.7:4196" });
    expect(storedPort(inst, "can")).toEqual({ kind: "serial", target: "/dev/a" });
    expect(storedPort(null, "can")).toBeNull();
  });
  it("forms a port key once and splits it again", () => {
    expect(portKey("tcp", " Gateway.Test:4196 ")).toBe("tcp:gateway.test:4196");
    expect(portKey("serial", "/dev/cu.test")).toBe("serial:/dev/cu.test");
    expect(portKey("tcp", " ")).toBe("");
    expect(keyParts("tcp:192.0.2.7:4196")).toEqual({ kind: "tcp", target: "192.0.2.7:4196" });
    expect(keyParts("/dev/cu.test")).toBeNull();
    expect(keyParts(null)).toBeNull();
  });
  it("the setup saves the pack port first and keeps other endpoints", () => {
    const stored = { ...inst, endpoints: ["serial:/dev/a", "serial:/dev/p", "tcp:gw:4196"] };
    expect(setupFields(stored)).toEqual({ name: "Bank", canKind: "serial", canValue: "/dev/a", packKind: "serial", packValue: "/dev/p" });
    expect(setupEndpoints(stored, "serial:/dev/q")).toEqual(["serial:/dev/q", "tcp:gw:4196"]);
    expect(setupEndpoints(stored, "")).toEqual(["tcp:gw:4196"]);
    // a network gateway as RS485-1/2: first, the old USB port goes
    expect(setupEndpoints(stored, portKey("tcp", "192.0.2.8:4196"))).toEqual(["tcp:192.0.2.8:4196", "tcp:gw:4196"]);
    expect(setupFields({ ...stored, endpoints: ["tcp:192.0.2.8:4196"] })).toMatchObject({ packKind: "tcp", packValue: "192.0.2.8:4196" });
    // one adapter for both buses: the CAN adapter alone, so no other endpoint passes for the pack port
    expect(setupEndpoints(stored, "serial:/dev/a")).toEqual(["serial:/dev/a"]);
    expect(packIsCanAdapter({ ...inst, endpoints: setupEndpoints(stored, "serial:/dev/a") })).toBe(true);
  });
  it("offers to save a connection only over another stored port of that bus", () => {
    const stored = { ...inst, control: { kind: "tcp" as const, addr: "192.0.2.10:4196" }, endpoints: ["serial:/dev/p"] };
    expect(saveOffer(stored, "can", "tcp", "192.0.2.10:4196")).toBe(false);
    expect(saveOffer(stored, "can", "tcp", "192.0.2.11:4196")).toBe(true);
    expect(saveOffer(stored, "pack", "serial", "/dev/p")).toBe(false);
    expect(saveOffer(stored, "pack", "tcp", "192.0.2.12:4196")).toBe(true);
    // the CAN socket's adapter set up as RS485-1/2 counts as stored: another port is offered, not linked
    const oneAdapter = { ...inst, endpoints: ["serial:/dev/a"] };
    expect(storedPort(oneAdapter, "pack")).toEqual({ kind: "serial", target: "/dev/a" });
    expect(saveOffer(oneAdapter, "pack", "serial", "/dev/a")).toBe(false);
    expect(saveOffer(oneAdapter, "pack", "serial", "/dev/p")).toBe(true);
    // nothing stored: the connect fills it (CAN socket) or the decided bank does (RS485-1/2)
    expect(saveOffer({ ...inst, control: null, endpoints: [] }, "can", "tcp", "192.0.2.11:4196")).toBe(false);
    expect(saveOffer({ ...inst, control: null, endpoints: [] }, "pack", "serial", "/dev/p")).toBe(false);
    // „Speichern“: the CAN socket replaced, or the new RS485-1/2 port first
    expect(withPort(stored, "can", "tcp", "192.0.2.11:4196").control).toEqual({ kind: "tcp", addr: "192.0.2.11:4196" });
    expect(withPort(stored, "pack", "tcp", "192.0.2.12:4196").endpoints).toEqual(["tcp:192.0.2.12:4196"]);
    // a refused save names the port of the open bootloader record
    expect(refusalParams({ endpoints: ["tcp:192.0.2.12:4196"] }, [pending(3, "tcp:192.0.2.12:4196")])).toEqual({ port: "192.0.2.12:4196" });
    expect(refusalParams({ endpoints: [] }, [pending(3)])).toEqual({ port: "" });
  });
  it("names endpoints like the backend", () => {
    expect(endpointKey({ kind: "tcp", addr: " Gateway.local:4196 ", bus: "can" })).toBe("tcp:gateway.local:4196");
    expect(endpointKey({ kind: "serial", path: "/dev/cu.usbserial-X", bus: "pack" })).toBe("serial:/dev/cu.usbserial-X");
  });
});

describe("backend errors", () => {
  it("turns them into text keys", () => {
    expect(errorKey({ kind: "refused", reason: "release-master-first" })).toEqual({ key: "maint.err.refused.release-master-first" });
    expect(errorKey('{"kind":"no-answer"}')).toEqual({ key: "maint.err.no-answer" });
    expect(errorKey('{"kind":"other-bank","serial":"SN-B"}')).toEqual({ key: "maint.err.other-bank", params: { serial: "SN-B" } });
    expect(errorKey({ kind: "bootloader-pending", pack: 3, endpoint: "tcp:192.0.2.20:4196" })).toEqual({ key: "maint.err.bootloader-pending", params: { pack: "03", port: "192.0.2.20:4196" } });
    expect(errorKey("some plain text")).toEqual({ key: "maint.err.text", params: { text: "some plain text" } });
    expect(errorKey({ kind: "timeout", marker: "on", slaves: 11 })).toEqual({ key: "maint.err.timeout", params: { marker: "on", slaves: 11 } });
    expect(errorKey(JSON.stringify({ kind: "start-refused", reason: "start-not-allowed" }))).toEqual({ key: "maint.err.start.start-not-allowed" });
  });
  it("offers to take over the serial number only for an other-bank refusal", () => {
    expect(otherBank('{"kind":"other-bank","serial":"SN-B"}')).toBe("SN-B");
    expect(otherBank({ kind: "other-bank", serial: "SN-B" })).toBe("SN-B");
    expect(otherBank('{"kind":"busy"}')).toBeNull();
    expect(otherBank("text")).toBeNull();
  });
  it("a busy port names the running operation", () => {
    expect(portBusy('{"kind":"busy","action":"live"}')).toEqual({ action: "live" });
    expect(portBusy("nope")).toBeNull();
    expect(portBusy('{"kind":"refused","reason":"installation-in-use"}')).toEqual({ action: "installation" });
    expect(portBusy('{"kind":"refused","reason":"name-taken"}')).toBeNull();
    expect(busyMessage("live", false, tr)).toBe('conn.busyWait {"what":"conn.busyAction.live"}');
    expect(busyMessage("check", true, tr)).toBe('conn.busyGaveUp {"what":"conn.busyAction.other"}');
    const w = { token: 1, current: 1, locked: false, auto: false, firmwareOpen: false, now: 0, until: 10 };
    expect(busyWaitStep(w)).toBe("wait");
    expect(busyWaitStep({ ...w, auto: true, firmwareOpen: true })).toBe("stop");
    expect(busyWaitStep({ ...w, now: 10 })).toBe("give-up");
  });
  it("accepts only the newest list", () => {
    const l = latestOnly();
    const a = l.begin(), b = l.begin();
    expect([l.accepts(a), l.accepts(b)]).toEqual([false, true]);
  });
});

describe("live status", () => {
  it("names a quiet bus, a polling master, other traffic and no connection", () => {
    const live = (bus: LiveStatus["bus"], polled: number[] = [], bus_error: string | null = null) => ({ bus, polled, bus_error, master: null, master_error: null });
    expect(busLine(live("quiet"), false, tr)).toEqual({ tone: "ok", text: "maint.live.quiet" });
    expect(busLine(live("polling", [1, 2, 3]), false, tr)).toEqual({ tone: "warn", text: 'maint.live.polling {"count":3}' });
    expect(busLine(live("traffic"), false, tr).tone).toBe("warn");
    expect(busLine(live("no-port"), false, tr).text).toBe("maint.live.noPort");
    // a set port that cannot be opened or listened to is not a missing one: its error is named
    expect(busLine(live("port-error", [], '{"kind":"connection","message":"busy"}'), false, tr)).toEqual({ tone: "alarm", text: 'maint.live.portError {"err":"maint.err.connection {\\"text\\":\\"busy\\"}"}' });
    expect(busLine(live("error", [], "timeout"), false, tr)).toEqual({ tone: "alarm", text: 'maint.live.listenError {"err":"timeout"}' });
    expect(busLine(live("monitor"), false, tr)).toEqual({ tone: "warn", text: "maint.live.monitor" });
    // the advice to make the bus quiet only after a listen heard a talker
    expect((["polling", "traffic"] as const).every((b) => needsQuiet(live(b)))).toBe(true);
    expect((["quiet", "no-port", "port-error", "error", "monitor"] as const).some((b) => needsQuiet(live(b)))).toBe(false);
    // a flash runs: the status line gives way to its progress
    expect(busLine(live("polling", [1]), true, tr).text).toBe("maint.live.running");
  });
  it("each pack row says what its serial means for a series: read again, or the series stops after it", () => {
    const rows = [{ address: 0, state: "verified" as const }, { address: 1, state: "unread" as const }, { address: 2, state: "blank" as const }, { address: 3, state: "duplicate" as const }];
    expect(serialNote(rows, 0)).toBeNull();
    expect(serialNote(rows, 1)).toEqual({ key: "maint.packs.serial.unread", tone: "warn", retry: true });
    expect(serialNote(rows, 2)?.key).toBe("maint.packs.serial.blank");
    expect(serialNote(rows, 3)?.key).toBe("maint.packs.serial.duplicate");
    expect(serialNote(undefined, 1)).toBeNull();
    expect(serialMissing(rows)).toBe(1);
    expect(serialMissing(rows.filter((r) => r.state !== "unread"))).toBeNull();
  });
  it("a quiet port while the master polls its slaves is not on the pack bus", () => {
    expect(notOnBus("quiet", master({}))).toBe(true);
    expect(notOnBus("polling", master({}))).toBe(false);
    expect(notOnBus("quiet", master({ marker: "on" }))).toBe(false);
    expect(notOnBus("quiet", master({ slaves: 0 }))).toBe(false);
    expect(notOnBus("quiet", master({ slaves: null }))).toBe(false);
    expect(notOnBus("quiet", null)).toBe(false);
  });
  it("shows the master's version, marker and slaves; a foreign marker word and an unknown build are alarms", () => {
    expect(masterLine(master({}), tr).tone).toBe("muted");
    expect(masterLine(master({ marker: "foreign", marker_word: "12345678" }), tr).tone).toBe("alarm");
    expect(masterLine(master({ kind: "unknown-patch", caps: null, may_halt: false }), tr).tone).toBe("alarm");
    // not listed, same capabilities: named by its version and base
    expect(masterLine(master({ listed: null, version: "EMU1101-EXT Full 1.6.9", patch: "1.6", base: "16.07.02" }), tr).text).toContain('profile.unlisted {"name":"EMU1101-EXT Full 1.6.9","base":"16.07.02"}');
    expect(masterLine(master({ kind: "unknown" }), tr).text).toBe("maint.live.masterUnknown");
  });
});

describe("flash per pack", () => {
  it("shows the master's full maintenance build, else the 0x51 version", () => {
    expect(packVersion(0, "16.06", master({}))).toBe("EMU1101-EXT Light 1.5.4");
    expect(packVersion(1, "16.06", master({}))).toBe("16.06");
    expect(packVersion(0, "16.06", master({ kind: "unknown-patch", caps: null }))).toBe("16.06");
    expect(packVersion(0, "16.06", master({ kind: "no-0x64", version: null }))).toBe("16.06");
    expect(packVersion(0, "16.06", null)).toBe("16.06");
  });

  const ok = { image: image("original"), quiet: true, busy: false, running: false, address: 3, master: null, pending: [], port: "serial:/dev/p" };
  it("needs an image and a quiet bus; nothing while a flash or another action runs", () => {
    expect(flashBlocked(ok)).toBeNull();
    expect(flashBlocked({ ...ok, image: null })?.key).toBe("maint.packs.why.image");
    expect(flashBlocked({ ...ok, quiet: false })?.key).toBe("maint.packs.why.quiet");
    expect(flashBlocked({ ...ok, busy: true })?.key).toBe("maint.packs.why.busy");
    expect(flashBlocked({ ...ok, running: true })?.key).toBe("maint.packs.why.running");
  });
  it("a pending pack blocks every other address and every other endpoint, not itself at its endpoint", () => {
    expect(pendingBlock([pending(5)], "serial:/dev/p", 3)?.pack).toBe(5);
    expect(pendingBlock([pending(5)], "serial:/dev/p", 5)).toBeNull();
    expect(pendingBlock([pending(5, "serial:/dev/q")], "serial:/dev/p", 3)?.pack).toBe(5);
    expect(pendingBlock([pending(5, "serial:/dev/q")], "serial:/dev/p", 5)?.pack).toBe(5);
    expect(pendingBlock([pending(5)], "", 3)).toBeNull();
    // a gateway: the record carries the key formed at the input, compared unchanged
    const gw = portKey("tcp", "192.0.2.20:4196");
    expect(pendingBlock([pending(5, "tcp:192.0.2.20:4196")], gw, 3)?.pack).toBe(5);
    expect(flashBlocked({ ...ok, pending: [pending(5)] })).toEqual({ key: "maint.err.bootloader-pending", params: { pack: "05", port: "/dev/p" } });
  });
  it("C': a master with its marker on gets a non-maintenance image only after its release", () => {
    const on = master({ marker: "on", marker_word: "00000000", slaves: 0, may_halt: false, may_release: true });
    expect(releaseFirst(on, 0, "original")).toBe(true);
    expect(releaseFirst(on, 0, "custom")).toBe(true);
    expect(releaseFirst(on, 0, "maintenance")).toBe(false);
    expect(releaseFirst(on, 3, "original")).toBe(false);
    expect(releaseFirst(master({}), 0, "original")).toBe(false);
    expect(releaseFirst(null, 0, "original")).toBe(false);
    expect(flashBlocked({ ...ok, address: 0, master: on })?.key).toBe("maint.packs.why.releaseFirst");
    expect(flashBlocked({ ...ok, address: 0, master: on, image: image("maintenance") })).toBeNull();
  });
  it("„Fertig“ after a flash or while the marker is on", () => {
    expect(showDone(false, null)).toBe(false);
    expect(showDone(true, null)).toBe(true);
    expect(showDone(false, master({ marker: "on" }))).toBe(true);
    expect(showDone(false, master({}))).toBe(false);
    // a single pack: nothing to set back or release after its flash
    expect(showDone(true, null, false)).toBe(false);
    expect(showDone(true, master({ marker: "on" }), false)).toBe(true);
  });
  it("hints about a polling master and the bank's slaves only where they apply", async () => {
    const { hasSlaves, masterMayPoll } = await import("./maint");
    expect(masterMayPoll("pack", [1, 2])).toBe(true);
    expect(masterMayPoll("pack", [0])).toBe(false);
    expect(masterMayPoll("pack", [0, 1])).toBe(false);
    expect(masterMayPoll("can", [1])).toBe(false);
    expect(hasSlaves([0], null)).toBe(false);
    expect(hasSlaves([0], master({ slaves: 0 }))).toBe(false);
    expect(hasSlaves([0, 1], null)).toBe(true);
    expect(hasSlaves([0], master({ slaves: 2 }))).toBe(true);
  });
});

describe("the pack list's version", () => {
  it("is full with the pack's own 64/03, else the 0x51 version with what is known", async () => {
    const { packVersionText } = await import("./maint");
    const { default: i18n } = await import("./i18n");
    const de = (key: string, params?: Record<string, unknown>) => i18n.t(key, { ...params, lng: "de" });
    const proven = { gen: 1, address: 1, state: "proven" as const, version: "EMU1101-EXT Light 1.5.4", base: "16.06.13", listed: "EMU1101-EXT Light 1.5.4", build_id: "297f9f2aa8402e9f", hard_stop: false };
    expect(packVersionText("16.06", proven, de)).toBe("Firmware 16.06.13 · EMU1101-EXT Light 1.5.4 (Build 297f9f2a…, Hard-Stop aus)");
    expect(packVersionText("16.06", { ...proven, listed: null, hard_stop: null }, de)).toBe("Firmware 16.06.13 · EMU1101-EXT Light 1.5.4 (Build 297f9f2a…, Hard-Stop unbekannt)");
    expect(packVersionText("16.06", { ...proven, state: "negative", listed: null }, de)).toBe("Firmware 16.06 · ohne Patch-Funktionen (64/03)");
    // another identity format: maybe a patch this app does not know, so not „without“
    expect(packVersionText("16.06", { ...proven, state: "negative", listed: null, version: null, build_id: null, hard_stop: null }, de)).toBe("Firmware 16.06 · Patch-Funktionen von dieser App nicht belegt (Format unbekannt)");
    expect(packVersionText("16.06", { ...proven, state: "undecided", version: null, listed: null, build_id: null, hard_stop: null }, de)).toBe("Firmware 16.06 · Patch nicht geprüft");
    expect(packVersionText("16.06", undefined, de)).toBe("Firmware 16.06 · Patch nicht geprüft");
  });
});

describe("a recovery's pending record", () => {
  it("shows no address", async () => {
    const { pendingPackLabel, RECOVERY_PACK, slaveCount } = await import("./maint");
    expect(pendingPackLabel(RECOVERY_PACK)).toBe("?");
    expect(pendingPackLabel(3)).toBe("03");
    expect(slaveCount("3")).toBe(3);
    for (const bad of ["", " ", "16", "-1", "2.5", "x"]) expect(slaveCount(bad), bad).toBeNull();
  });
});

describe("errors of the flash crate", () => {
  it("are worded from their code in the UI's language, never as the crate's English text", async () => {
    const { default: i18n } = await import("./i18n");
    const { errorText, seriesOpen } = await import("./maint");
    await i18n.changeLanguage("de");
    const de = i18n.getFixedT("de");
    expect(errorKey('{"kind":"flash","code":"image.no-colon","line":"1"}')).toEqual({ key: "fw.err.image.no-colon", params: { line: "1" } });
    expect(errorText('{"kind":"flash","code":"image.no-colon","line":"1"}', de)).toBe("Image: Zeile 1 beginnt nicht mit „:“ (keine .ehex-Datei?).");
    expect(errorText('{"kind":"flash","code":"unexpected.traffic"}', de)).toBe("Daten ohne Antwort eines Bootloaders: mehr als eine Platine oder Verkehr auf der Leitung?");
    // a step that may leave the board in update mode names the step and the error inside it
    expect(errorText('{"kind":"flash","code":"unexpected.uncertain","stage":"block","block":"3","inner":"rejected"}', de))
      .toBe("Block 3 (W F D): Der Bootloader hat den Rahmen abgelehnt (R F N). Die Platine ist eventuell im Update-Modus; keinen Block blind wiederholen.");
    // a timeout names its subject in words; after the transfer the ending fits the step (no „Block wiederholen“)
    expect(errorText('{"kind":"flash","code":"unexpected.uncertain","stage":"restart","inner":"timeout","what":"restart","ms":"20000"}', de))
      .toBe("Neustart der Anwendung: Keine Antwort der neu gestarteten Anwendung innerhalb von 20000 ms. Die Übertragung ist abgeschlossen; in der Nachkontrolle lesen, ob das Pack mit der neuen Firmware antwortet.");
    expect(errorText('{"kind":"flash","code":"timeout","what":"ascii","cmd":"47","ms":"500"}', de)).toBe("Keine Antwort auf den Befehl 0x47 innerhalb von 500 ms.");
    // the log could not be written either: both said, the step and its cause kept
    expect(errorText('{"kind":"flash","code":"unexpected.uncertain","stage":"block","block":"2","inner":"rejected","log":"disk full"}', de))
      .toBe("Block 2 (W F D): Der Bootloader hat den Rahmen abgelehnt (R F N). Die Platine ist eventuell im Update-Modus; keinen Block blind wiederholen. Das Flash-Protokoll ist unvollständig (disk full).");
    // a release timeout says the marker state in words
    expect(errorText({ kind: "timeout", marker: "off", slaves: 2 }, de)).toBe("Der Master hat den neuen Zustand nicht rechtzeitig gemeldet (zuletzt Marker gelöscht, 2 Slaves).");
    // no English in any German flash text, whatever the code
    for (const s of ['{"kind":"flash","code":"io","detail":"x"}', '{"kind":"flash","code":"timeout","what":"bootloader","ms":"1"}']) expect(errorText(s, de)).not.toMatch(/bootloader\b|application/);
    // a release refused for an open series says so in its own words, and offers to end an idle one
    expect(errorText({ kind: "refused", reason: "release-series-open" }, de)).toMatch(/^Eine Flash-Serie dieser Anlage ist noch offen: Der Master wird erst nach ihrem Ende freigegeben/)
    expect(seriesOpen({ kind: "refused", reason: "release-series-open" })).toBe(true);
    // the bus rule's refusal stays its own
    expect(errorKey(`{"kind":"bus-refused","reason":"bus-polled"}`).key).toBe("wiring.refused.bus-polled");
  });
  it("every code the backend sends (simulator vectors) has a text in both languages", async () => {
    const { default: i18n } = await import("./i18n");
    const { default: V } = await import("./generated/sim.vectors.json");
    const texts: string[] = [];
    const walk = (x: unknown) => { if (typeof x === "string") texts.push(x); else if (x && typeof x === "object") Object.values(x).forEach(walk); };
    walk((V as { errors: { flash: unknown } }).errors.flash);
    walk((V as { images: unknown }).images);
    const codes = texts.filter((s) => s.includes('"kind":"flash"'));
    expect(codes.length).toBeGreaterThan(5);
    for (const s of codes) {
      const k = errorKey(s);
      for (const lng of ["de", "en"]) expect(i18n.exists(k.key, { lng }), `${k.key} (${lng})`).toBe(true);
    }
  });
});

describe("the C′ tick „DIP 5–8 OFF“", () => {
  it("is gone after a change of installation or port, and after every release attempt", () => {
    const set = dipOffTick(false, { kind: "set", on: true });
    expect(set).toBe(true);
    expect(dipOffTick(set, { kind: "context" })).toBe(false);
    // a release that failed consumes it just as a successful one: the next attempt asks again
    expect(dipOffTick(set, { kind: "release" })).toBe(false);
    expect(dipOffTick(set, { kind: "set", on: false })).toBe(false);
  });
});
