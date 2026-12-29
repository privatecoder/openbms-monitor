/** Scenarios with one board (design „Scenario catalog“): a master alone on RS485-1/2 or the CAN socket, or a bench. */
import { PORTS, inst, pack, sc, viaCan, viaRs } from "./build";

export const SINGLE = [
  sc({
    id: "one-oem", title: { de: "Ein Pack, Original 16.06.13", en: "One pack, original 16.06.13" },
    summary: { de: "Master 00 mit Original-Firmware an RS485-1/2 (USB), Anlage A mit nur diesem Anschluss.", en: "Master 00 with original firmware on RS485-1/2 (USB), installation A with this port only." },
    connection: viaRs, ports: [PORTS.rs, PORTS.empty], installation: inst("sim-a", "Anlage A", [pack(0, "oem-16.06.13")]),
    packs: [pack(0, "oem-16.06.13")], flows: ["C1", "P1", "P2", "P3", "F1", "F2", "F9", "D1"],
  }),
  sc({
    id: "one-oem-view", title: { de: "Ein Pack, nur ansehen", en: "One pack, view only" },
    summary: { de: "Wie one-oem, aber ohne Anlage („Nur ansehen“): nichts wird gespeichert oder geschrieben.", en: "As one-oem, without an installation („view only“): nothing is stored or written." },
    connection: viaRs, ports: [PORTS.rs, PORTS.bench], installation: null,
    packs: [pack(0, "oem-16.06.13")], bench: [pack(0, "oem-16.06.13", { bms: "SIM-BMS-0100" })], flows: ["C1", "P0", "F1", "D1"],
  }),
  sc({
    id: "one-full168-can", title: { de: "Ein Pack, Full 1.6.8 an der CAN-Buchse", en: "One pack, Full 1.6.8 on the CAN socket" },
    summary: { de: "Master 00 mit EMU1101-EXT Full 1.6.8, Freigaben offen, Volldetektion Monitor; CAN-Buchse und RS485-1/2.", en: "Master 00 with EMU1101-EXT Full 1.6.8, gates open, full detection Monitor; CAN socket and RS485-1/2." },
    connection: viaCan, ports: [PORTS.gwCan, PORTS.rs], installation: inst("sim-a", "Anlage A", [pack(0, "ext-full-1.6.8")], { can: true }),
    packs: [pack(0, "ext-full-1.6.8", { params: "gates-open", fd: { setting: { mode: "monitor", threshold_mv: 3550, spread_mv: 30 } } })], flows: ["C2", "P4", "FD1", "FD2", "FD3", "M1", "F3"],
  }),
  sc({
    id: "one-full168-can-locked", title: { de: "Full 1.6.8, Schreibfreigabe aus", en: "Full 1.6.8, write gate off" },
    summary: { de: "Wie one-full168-can, Group0 Bit 0 auf 0: Schreiben über die CAN-Buchse gesperrt.", en: "As one-full168-can, Group0 bit 0 at 0: writing over the CAN socket locked." },
    connection: viaCan, ports: [PORTS.gwCan, PORTS.rs], installation: inst("sim-a", "Anlage A", [pack(0, "ext-full-1.6.8")], { can: true }),
    packs: [pack(0, "ext-full-1.6.8", { params: "can-locked" })], flows: ["P5", "FD4"],
  }),
  sc({
    id: "one-light154", title: { de: "Ein Pack, Light 1.5.4", en: "One pack, Light 1.5.4" },
    summary: { de: "Master 00 mit EMU1101-EXT Light 1.5.4 an RS485-1/2 und der CAN-Buchse; Update auf Light 1.5.7 oder Wechsel auf Full 1.6.8.", en: "Master 00 with EMU1101-EXT Light 1.5.4 on RS485-1/2 and the CAN socket; upgrade to Light 1.5.7 or cross-grade to Full 1.6.8." },
    connection: viaRs, ports: [PORTS.rs, PORTS.gwCan], installation: inst("sim-a", "Anlage A", [pack(0, "ext-light-1.5.4")], { can: true }),
    packs: [pack(0, "ext-light-1.5.4")], flows: ["F3", "F4"],
  }),
  sc({
    id: "one-unknown-oem", title: { de: "Ein Pack, unbekanntes Original 16.07", en: "One pack, unknown original 16.07" },
    summary: { de: "Das Pack meldet 16.07, eine Version, die die App nicht kennt.", en: "The pack reports 16.07, a version the app does not list." },
    connection: viaRs, ports: [PORTS.rs], installation: inst("sim-a", "Anlage A", [pack(0, "oem-unknown")]),
    packs: [pack(0, "oem-unknown", { custom_reports: "custom" })], flows: ["F1", "F5"],
  }),
  sc({
    id: "one-unlisted-ext", title: { de: "Ein Pack, nicht gelisteter EXT-Build", en: "One pack, unlisted EXT build" },
    summary: { de: "EMU1101-EXT mit unterstütztem Patch, aber unbekannter Build-ID.", en: "EMU1101-EXT with a supported patch but an unknown build id." },
    connection: viaCan, ports: [PORTS.gwCan, PORTS.rs], installation: inst("sim-a", "Anlage A", [pack(0, "ext-unlisted")], { can: true }),
    packs: [pack(0, "ext-unlisted")], flows: ["C2", "P4", "F3"],
  }),
  sc({
    id: "one-old-ext", title: { de: "Ein Pack, EXT unter der Mindestversion", en: "One pack, EXT below the minimum" },
    summary: { de: "EMU1101-EXT Full 1.6.3: Patch unter der unterstützten Mindestversion.", en: "EMU1101-EXT Full 1.6.3: a patch below the supported minimum." },
    connection: viaCan, ports: [PORTS.gwCan, PORTS.rs], installation: inst("sim-a", "Anlage A", [pack(0, "ext-old")], { can: true }),
    packs: [pack(0, "ext-old")], flows: ["C2", "P0", "F3"],
  }),
  sc({
    id: "one-maint16", title: { de: "Ein Pack, MAINT 1.6 (temporär)", en: "One pack, MAINT 1.6 (temporary)" },
    summary: { de: "Der temporäre Build MAINT 1.6 mit umgekehrtem Bit 3.", en: "The temporary build MAINT 1.6 with bit 3 inverted." },
    connection: viaCan, ports: [PORTS.gwCan, PORTS.rs], installation: inst("sim-a", "Anlage A", [pack(0, "maint-1.6")], { can: true }),
    packs: [pack(0, "maint-1.6")], flows: ["C2", "F3", "M1"],
  }),
  sc({
    id: "one-bootloader", title: { de: "Platine im Bootloader", en: "Board in its bootloader" },
    summary: { de: "Eine Platine am Werkbank-Port wartet im Bootloader; Wiederherstellung.", en: "A board on the bench port waits in its bootloader; recovery." },
    connection: { source: "bus", kind: "serial", target: "/dev/cu.sim-bench", bus: "pack" }, ports: [PORTS.bench], installation: null,
    packs: [], bench: [pack(0, "oem-16.06.13", { state: "bootloader", bms: "SIM-BMS-0200" })], flows: ["F8"],
    pending: [{ endpoint: "serial:/dev/cu.sim-bench", pack: 0, release: "16.06.13", bms_serial: "SIM-BMS-0200" }],
  }),
  sc({
    id: "one-bootloader-two", title: { de: "Zwei Platinen im Bootloader", en: "Two boards in their bootloader" },
    summary: { de: "Zwei Platinen am Werkbank-Port warten im Bootloader: die Prüfung muss ablehnen.", en: "Two boards on the bench port wait in their bootloader: the probe must refuse." },
    connection: { source: "bus", kind: "serial", target: "/dev/cu.sim-bench", bus: "pack" }, ports: [PORTS.bench], installation: null,
    packs: [], bench: [pack(0, "oem-16.06.13", { state: "bootloader", bms: "SIM-BMS-0200" }), pack(1, "oem-16.06.13", { state: "bootloader", bms: "SIM-BMS-0201" })], flows: ["F8b"],
  }),
  sc({
    id: "one-bootloader-none", title: { de: "Kein Bootloader wartet", en: "No bootloader waits" },
    summary: { de: "Die Platine am Werkbank-Port läuft normal: die Prüfung findet keinen Bootloader.", en: "The board on the bench port runs normally: the probe finds no bootloader." },
    connection: { source: "bus", kind: "serial", target: "/dev/cu.sim-bench", bus: "pack" }, ports: [PORTS.bench], installation: null,
    packs: [], bench: [pack(0, "oem-16.06.13", { bms: "SIM-BMS-0200" })], flows: ["F8c", "F1"],
  }),
  sc({
    id: "one-silent", title: { de: "Ein Pack, stumm", en: "One pack, silent" },
    summary: { de: "Das Pack antwortet nicht; der Verbindungsaufbau scheitert.", en: "The pack does not answer; the connection fails." },
    connection: viaRs, ports: [PORTS.rs], installation: inst("sim-a", "Anlage A", [pack(0, "oem-16.06.13")]),
    packs: [pack(0, "oem-16.06.13", { answers: "silent" })], flows: ["C3"],
  }),
  sc({
    id: "one-9600", title: { de: "Ein Pack, nur 9600 Baud", en: "One pack, 9600 baud only" },
    summary: { de: "Das Pack antwortet an RS485-1/2 nur mit 9600 Baud.", en: "The pack answers on RS485-1/2 only at 9600 baud." },
    connection: viaRs, ports: [PORTS.rs], installation: inst("sim-a", "Anlage A", [pack(0, "oem-9600")]),
    packs: [pack(0, "oem-9600")], flows: ["C3"],
  }),
];
