/** Scenarios with a bank of packs (design „Scenario catalog“). */
import type { SimPackSpec } from "../types";
import { BROKER, K, PORTS, bankOf, inst, pack, sc, viaCan, viaRs } from "./build";

const b4oem = bankOf(4, "oem-16.06.13");
const b4f167 = bankOf(4, "ext-full-1.6.7").map((p) => (p.address === 0 ? { ...p, marker: "off" as const } : p));
const mixed: SimPackSpec[] = [
  pack(0, "ext-full-1.6.8", { dip_slaves: 5, fd: { setting: { mode: "monitor", threshold_mv: 3550, spread_mv: 30 } } }),
  pack(1, "ext-full-1.6.8", { fd: { setting: { mode: "active", threshold_mv: 3520, spread_mv: 20 } } }),
  pack(2, "ext-light-1.5.7"), pack(3, "ext-full-1.6.7"), pack(4, "oem-16.06.13"), pack(5, "maint-1.6", { params: "balance-345" }),
];
const marker3: SimPackSpec[] = bankOf(3, "ext-full-1.6.5").map((p) => (p.address === 0 ? { ...p, marker: "on" as const, dip_slaves: 2 } : p));
const latent3 = bankOf(3, "oem-16.06.13");
const serials4: SimPackSpec[] = [pack(0, "ext-full-1.6.8"), pack(1, "ext-full-1.6.8", { bms: "blank" }), pack(2, "ext-full-1.6.8", { bms: "SIM-BMS-0303" }), pack(3, "ext-full-1.6.8", { bms: "SIM-BMS-0303" })];
// 02 hangs in its bootloader after an interrupted flash: it answers no search
const pending4 = bankOf(4, "ext-full-1.6.8", { quiet: true }).map((p) => (p.address === 2 ? { ...p, state: "bootloader" as const } : p));
const foreign3: SimPackSpec[] = [pack(0, "ext-full-1.6.8", { bms: "SIM-BMS-0999" }), pack(1, "ext-full-1.6.8", { bms: "SIM-BMS-Z002" }), pack(2, "ext-full-1.6.8", { bms: "SIM-BMS-0777" })];
const params4: SimPackSpec[] = [pack(0, "ext-full-1.6.8"), pack(1, "ext-full-1.6.8"), pack(2, "ext-full-1.6.8", { params: "invalid-p4-below-p3" }), pack(3, "ext-full-1.6.8", { params: "locked" })];
const pairs2: SimPackSpec[] = [
  pack(0, "ext-full-1.6.8", { dip_slaves: 1, telemetry: { r_inner_mohm: 1.8, r_outer_mohm: 0.9, soc: 62 } }),
  pack(1, "ext-full-1.6.8", { telemetry: { r_inner_mohm: 2.6, r_outer_mohm: 1.4, soc: 61 } }),
];
const b16 = bankOf(16, "ext-full-1.6.8");
const outlier3: SimPackSpec[] = [0, 1, 2].map((a) => pack(a, "ext-full-1.6.8", { ...(a === 0 ? { dip_slaves: 2 } : {}), telemetry: { r_inner_mohm: a === 2 ? 5 : 2, r_outer_mohm: 1, soc: 60 } }));

export const BANKS = [
  sc({
    id: "bank4-oem", title: { de: "Vier Packs, Original, Master fragt ab", en: "Four packs, original, master polls" },
    summary: { de: "Master 00 (DIP 3 Slaves) und 01–03 mit 16.06.13 an RS485-1/2; Anlage B ohne CAN-Buchse.", en: "Master 00 (DIP 3 slaves) and 01–03 with 16.06.13 on RS485-1/2; installation B without a CAN socket." },
    connection: viaRs, ports: [PORTS.rs], installation: inst("sim-b", "Anlage B", b4oem), packs: b4oem, flows: ["C1", "P1", "P6", "F6", "F7", "F9"],
  }),
  sc({
    id: "bank4-full167", title: { de: "Vier Packs, Full 1.6.7, Master fragt ab", en: "Four packs, Full 1.6.7, master polls" },
    summary: { de: "Master 00 Full 1.6.7 (Marker aus, DIP 3), 01–03 Full 1.6.7; CAN-Buchse und RS485-1/2.", en: "Master 00 Full 1.6.7 (marker off, DIP 3), 01–03 Full 1.6.7; CAN socket and RS485-1/2." },
    connection: viaCan, ports: [PORTS.gwCan, PORTS.rs], installation: inst("sim-b", "Anlage B", b4f167, { can: true }), packs: b4f167, flows: ["C2", "M2", "F7", "F9"],
  }),
  sc({
    id: "bank6-mixed", title: { de: "Sechs Packs, gemischte Firmware", en: "Six packs, mixed firmware" },
    summary: { de: "Full 1.6.8 (Monitor/Aktiv), Light 1.5.7, Full 1.6.7, Original, MAINT 1.6 mit anderem Balancing-Start.", en: "Full 1.6.8 (Monitor/Active), Light 1.5.7, Full 1.6.7, original, MAINT 1.6 with another balancing start." },
    connection: viaCan, ports: [PORTS.gwCan, PORTS.rs], installation: inst("sim-c", "Anlage C", mixed, { can: true }), packs: mixed, flows: ["C2", "P4", "P6", "FD1", "FD5", "F7", "L1"],
  }),
  sc({
    id: "bank3-marker-on", title: { de: "Drei Packs, Wartungsmarker an", en: "Three packs, maintenance marker on" },
    summary: { de: "Master 00 Full 1.6.5 angehalten (Marker an), erwartete Slaves gespeichert.", en: "Master 00 Full 1.6.5 halted (marker on), expected slaves kept." },
    connection: viaCan, ports: [PORTS.gwCan, PORTS.rs], installation: inst("sim-d", "Anlage D", marker3, { can: true, marker_last_on: true, expected_slaves: 2 }), packs: marker3, flows: ["C2", "M3"],
  }),
  sc({
    id: "bank3-marker-ask", title: { de: "Drei Packs, Marker an, keine Slave-Zahl", en: "Three packs, marker on, no slave count" },
    summary: { de: "Wie bank3-marker-on, aber ohne gespeicherte Slave-Zahl: die Freigabe fragt nach den DIP-Slaves.", en: "As bank3-marker-on without a kept slave count: the release asks for the DIP slaves." },
    connection: viaCan, ports: [PORTS.gwCan, PORTS.rs], installation: inst("sim-d", "Anlage D", marker3, { can: true, marker_last_on: true, expected_slaves: null }), packs: marker3, flows: ["M3"],
  }),
  sc({
    id: "bank3-latent", title: { de: "Drei Packs, latenter Marker", en: "Three packs, latent marker" },
    summary: { de: "Original-Master; der Marker wurde zuletzt an gesehen und liegt latent im Flash.", en: "Original master; the marker was last seen on and stays latent in flash." },
    connection: viaCan, ports: [PORTS.gwCan, PORTS.rs], installation: inst("sim-d", "Anlage D", latent3, { can: true, marker_last_on: true }),
    packs: latent3.map((p) => (p.address === 0 ? { ...p, dip_slaves: 0 } : p)), flows: ["M4", "F1"],
  }),
  sc({
    id: "bank4-serials", title: { de: "Vier Packs, leere und doppelte String 2", en: "Four packs, blank and duplicate String 2" },
    summary: { de: "01 ohne String 2, 02 und 03 mit derselben String 2; Serie stoppt danach.", en: "01 without String 2, 02 and 03 with the same String 2; a series stops after them." },
    connection: viaCan, ports: [PORTS.gwCan, PORTS.rs], installation: inst("sim-e", "Anlage E", serials4, { can: true }), packs: serials4, duplicates: [2, 3], flows: ["F7", "P1"],
  }),
  sc({
    id: "bank4-pending", title: { de: "Vier Packs, offener Bootloader-Eintrag", en: "Four packs, open bootloader record" },
    summary: { de: "Ein Eintrag für Pack 02 nach einem abgebrochenen Flash.", en: "A record for pack 02 after an interrupted flash." },
    connection: viaRs, ports: [PORTS.rs], installation: inst("sim-e", "Anlage E", pending4, { pending: [{ pack: 2, release: "EMU1101-EXT Full 1.6.8", bms_serial: "SIM-BMS-0003" }] }),
    packs: pending4, flows: ["F6", "F7"],
  }),
  sc({
    id: "bank3-foreign", title: { de: "Drei Packs, fremde und neue Platinen", en: "Three packs, foreign and new boards" },
    summary: { de: "Master mit anderer String 2 als gespeichert, 01 gehört zu Anlage Z, 02 ist neu.", en: "Master with another String 2 than stored, 01 belongs to installation Z, 02 is new." },
    connection: viaRs, ports: [PORTS.gwCan, PORTS.rs],
    installation: { ...inst("sim-f", "Anlage F", [pack(0, "ext-full-1.6.8")], { can: true }), boards: { 0: "SIM-BMS-0001" }, master_serial: "SIM-BMS-0001", others: [{ id: "sim-z", name: "Anlage Z", boards: { 1: "SIM-BMS-Z002" } }] },
    packs: foreign3, flows: ["C4", "F6"],
  }),
  sc({
    id: "bank4-params", title: { de: "Vier Packs, ungültiger Block und Sperre", en: "Four packs, invalid block and lock" },
    summary: { de: "02 mit einem Wert, der eine Firmware-Regel bricht; 03 gesperrt.", en: "02 with a value that breaks a firmware rule; 03 locked." },
    connection: viaRs, ports: [PORTS.rs, PORTS.gwCan], installation: inst("sim-g", "Anlage G", params4, { can: true }), packs: params4.map((p) => (p.address === 0 ? { ...p, dip_slaves: 3 } : p)), flows: ["P2", "P3", "P6", "P7"],
  }),
  sc({
    id: "bank2-pairs", title: { de: "Zwei Packs als Paar", en: "Two packs as a pair" },
    summary: { de: "R_innen 1,8 / 2,6 mΩ, R_außen 0,9 / 1,4 mΩ; Paar 00+/01−; Ruhe beim Start.", en: "R_inner 1.8 / 2.6 mΩ, R_outer 0.9 / 1.4 mΩ; pair 00+/01−; at rest at start." },
    connection: viaCan, ports: [PORTS.gwCan], installation: inst("sim-h", "Anlage H", pairs2, { can: true, rs: false, pairs: [{ plus: 0, minus: 1 }] }), packs: pairs2, flows: ["D1", "D2", "D3", "D4"],
  }),
  sc({
    id: "bank3-outlier", title: { de: "Drei Packs, einer mit hohem Widerstand", en: "Three packs, one with a high resistance" },
    summary: { de: "R_innen 2 / 2 / 5 mΩ: Pack 02 muss bei 90 A Last auffallen; die Paar-Bank bank2-pairs ist die Gegenprobe.", en: "R_inner 2 / 2 / 5 mΩ: pack 02 must stand out at 90 A; the pair bank bank2-pairs is the negative control." },
    connection: viaCan, ports: [PORTS.gwCan], installation: inst("sim-k", "Anlage K", outlier3, { can: true, rs: false }), packs: outlier3, flows: ["D2"],
  }),
  sc({
    id: "bank16", title: { de: "Sechzehn Packs", en: "Sixteen packs" },
    summary: { de: "00–15 mit Full 1.6.8 an der CAN-Buchse, Suche.", en: "00–15 with Full 1.6.8 on the CAN socket, search." },
    connection: viaCan, ports: [PORTS.gwCan, PORTS.rs], installation: inst("sim-i", "Anlage I", b16, { can: true }), packs: b16, flows: ["C2", "L1"],
  }),
  sc({
    id: "mqtt-feed", title: { de: "Vier Packs über Home Assistant (MQTT)", en: "Four packs over Home Assistant (MQTT)" },
    summary: { de: "Der Feed des Add-ons über einen Broker; nur lesen.", en: "The add-on's feed through a broker; read only." },
    connection: { source: "mqtt", broker: { host: BROKER, port: 1883, user: "", password: "", tls: false, base: "seplos" } },
    ports: [{ key: K.mqtt, bus: "can", reaches: "bank" }], installation: { ...inst("sim-j", "Anlage J", bankOf(4, "ext-full-1.6.8"), { rs: false }), endpoints: [] },
    packs: bankOf(4, "ext-full-1.6.8"), flows: ["C5"],
  }),
];
