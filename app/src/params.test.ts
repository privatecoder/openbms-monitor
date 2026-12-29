import { describe, expect, it } from "vitest";
import { FILE_NAMES, KEYS, UNITS, deviating, exportName, fromStored, group0Name, nameInputOk, otherBank, parseExport, refreshedStored, takeNewer, toExport, unlinked, withFile, withHistory, withPlaceholders, type Parameters, type Source } from "./params";

// a typical configuration (16S, 280 Ah)
const VALUES = [3.45, 3.35, 2.9, 3.1, 3.65, 3.45, 2.7, 3.1, 3.4, 1.5, 55.2, 53.6, 46.4, 48, 56, 53.6, 43.2, 48, 63, 61,
  50, 47, 2, 5, 55, 50, -10, 0, 52, 47, -10, 3, 55, 50, -15, 0, 0, 10, 50, 47, 0, 3, 60, 55, -10, 0, 90, 85, 100, 85,
  150, 145, -155, -153, 160, -160, -300, 2000, 280, 75, 0.5, 0.3, 0.03, 0.02, 10, 16, 10, 10, 30, 60, 5, 5, 1, 10, 10,
  30, 240, 48, 15, 5, 96, 80, 10, 9, 0, 13, 0];
const SWITCHES = [0xff, 0xdf, 0xff, 0x3f, 0xbf, 0x9f, 0xbf, 0x1f];
const pack: Parameters = {
  address: 3, device_name: "1101-SP75", function_switches: SWITCHES,
  parameters: VALUES.map((value, index) => ({ index, key: KEYS[index], raw: 0, value, unit: UNITS[index] })),
};

describe("parameter file", () => {
  const patchProof = { source: "live", release: "EMU1101-EXT Full 1.6.4", caps: {} as never, at: null } as Parameters["patch"];

  it("writes TOML with keys, comments from the help and hex switches, and reads its own file back", () => {
    const toml = toExport(pack);
    expect(toml).toContain('format = "openbms-parameters"\nversion = 1\ndevice = "1101-SP75"\n');
    expect(toml).not.toContain("\npatched =");
    expect(toml).toContain("# P0 · Cell high-voltage warning · V\n");
    expect(toml).toContain("\ncell_high_voltage_alarm = 3.450\n");
    expect(toml).toContain(`\n${KEYS[26]} = -10.0\n`);
    expect(toml).toContain(`\n${KEYS[50]} = 150.00\n`);
    expect(toml).toContain("\ngroup1 = 0xDF\n");
    expect(toml).not.toContain("Monomer");
    expect(toml).not.toContain("<");
    expect(new Set(FILE_NAMES).size).toBe(KEYS.length);
    const s = parseExport(toml, "x.toml");
    expect(s.error).toBeUndefined();
    expect(s.values).toEqual(VALUES);
    expect(s.switches).toEqual(SWITCHES);
    expect(s.suspectFrom).toBeNull();
    expect(s.device).toBe("1101-SP75");
    expect(toExport({ ...pack, patch: patchProof })).toContain("# firmware: EMU1101-EXT Full 1.6.4\n");
  });

  it("reads by key: order and comments do not matter", () => {
    const toml = toExport(pack);
    const lines = toml.split("\n");
    const a = lines.findIndex((l) => l.startsWith(`${KEYS[1]} =`)), b = lines.findIndex((l) => l.startsWith(`${KEYS[2]} =`));
    [lines[a], lines[b]] = [lines[b], lines[a]];
    expect(parseExport(lines.join("\n"), "o.toml").values).toEqual(VALUES);
    // a group block moved: still group1 = DF, group7 = 1F
    const g = toml.replace("group1 = 0xDF", "group1 = 0xDF # moved");
    expect(parseExport(g, "g.toml").switches).toEqual(SWITCHES);
    // a parameter only in a comment does not count
    expect(parseExport(toml.replace("\ncell_high_voltage_alarm = 3.450", "\n# cell_high_voltage_alarm = 3.450"), "c.toml").error).toBe("structure");
  });

  it("refuses invalid, incomplete and unknown content", () => {
    const toml = toExport(pack);
    expect(parseExport(toml.replace("group1 = 0xDF", 'group1 = "0G"'), "h.toml").error).toBe("value");
    expect(parseExport(toml.replace("group1 = 0xDF", "group1 = 0x1FF"), "o.toml").error).toBe("value");
    expect(parseExport(toml.replace("cell_high_voltage_alarm = 3.450", "cell_high_voltage_alarm = nan"), "n.toml").error).toBe("value");
    expect(parseExport(toml.replace("cell_high_voltage_alarm = 3.450", "cell_high_voltage_alarm = inf"), "i.toml").error).toBe("value");
    expect(parseExport(toml.replace("cell_high_voltage_alarm = 3.450", 'cell_high_voltage_alarm = "3,450"'), "d.toml").error).toBe("value");
    // broken TOML names its line; a file of another kind is foreign
    const comma = parseExport(toml.replace("cell_high_voltage_alarm = 3.450", "cell_high_voltage_alarm = 3,450"), "d2.toml");
    expect(comma.error).toBe("syntax");
    expect(comma.errorLine).toBe(toml.split("\n").findIndex((l) => l.startsWith("cell_high_voltage_alarm =")) + 1);
    expect(parseExport(toml.replace("[function_switches]", "unknown_parameter = 1\n\n[function_switches]"), "u.toml").error).toBe("structure");
    expect(parseExport(toml.replace(/\ngroup7 = 0x1F/, ""), "g.toml").error).toBe("structure");
    expect(parseExport(toml.replace("cell_high_voltage_alarm = 3.450", "cell_high_voltage_alarm = 3.450\ncell_high_voltage_alarm = 3.5"), "dup.toml").error).toBe("syntax");
    expect(parseExport(toml.replace("version = 1", "version = 2"), "v.toml").error).toBe("foreign");
    // BatteryMonitor XML and the app's earlier XML files
    expect(parseExport('<?xml version="1.0"?><paraGroup><parameter><Name>Monomer high voltage alarm</Name><Value>3.450</Value></parameter></paraGroup>', "bm.xml").error).toBe("foreign");
  });

  it("keeps two files of the same name apart unless their content is the same", () => {
    const a = parseExport(toExport(pack), "Parameter_pack03.toml");
    const b = parseExport(toExport({ ...pack, device_name: "OTHER" }), "Parameter_pack03.toml");
    const one = withFile([], a), two = withFile(one, b);
    expect(two.map((c) => [c.id, c.label])).toEqual([["file-1", "Parameter_pack03.toml"], ["file-2", "Parameter_pack03.toml (2)"]]);
    expect(two[1].device).toBe("OTHER");
    // the same file again replaces its column, no third one
    expect(withFile(two, parseExport(toExport(pack), "Parameter_pack03.toml")).map((c) => c.id)).toEqual(["file-1", "file-2"]);
    // an id freed by a removal is not shared with a column still there
    expect(withFile([two[1]], parseExport(toExport({ ...pack, device_name: "THIRD" }), "x.toml"))[1].id).toBe("file-1");
  });

  it("flags a file whose values are shifted against the known order", () => {
    const shifted = { ...pack, parameters: pack.parameters.map((p, i) => ({ ...p, value: i < 2 ? p.value : VALUES[(i + 8) % VALUES.length] })) };
    expect(parseExport(toExport(shifted), "old.toml").suspectFrom).toBe(2);
  });

  it("names saved files by pack and local time", () => {
    expect(exportName(3, new Date(2026, 9, 10, 18, 5))).toBe("Parameter_pack03_2026-10-10_18-05.toml");
  });
});

describe("deviating", () => {
  it("marks only the outliers when there is a clear majority", () => {
    expect([...deviating(["3.450", "3.450", "3.500", undefined, "3.450"])]).toEqual([2]);
  });
  it("marks every source when there is no majority", () => {
    expect([...deviating(["3.450", "3.500"])]).toEqual([0, 1]);
    expect([...deviating(["1", "1", "2", "2"])]).toEqual([0, 1, 2, 3]);
  });
  it("marks nothing when all agree or only one has a value", () => {
    expect(deviating(["5", "5"]).size).toBe(0);
    expect(deviating(["5", undefined]).size).toBe(0);
  });
});

describe("a late parameter history", () => {
  it("accepts a serial omitted on the same RS485 read as null", () => {
    const read = { address: 1, parameters: [], device_name: "", function_switches: [] };
    const col: Source = { id: "pack-1", kind: "pack", label: "01", link: "L", read: { ...read, bms_serial: null } };
    expect(withHistory([col], 1, "L", read, { last_written: 5, previous: null })[0].lastWritten).toBe(5);
  });
  it("only the pack's column of the link it was asked on takes it", () => {
    const prev = { address: 1 } as unknown as Parameters;
    const read = { ...prev, parameters: [], bms_serial: "SYN-B" };
    const cols: Source[] = [
      { id: "pack-1", kind: "pack", label: "01", link: "inst-b|2", read },
      { id: "pack-2", kind: "pack", label: "02", link: "inst-a|1" },
    ];
    // asked for pack 1 on A's link; pack 1 meanwhile read on B's: nothing changes
    expect(withHistory(cols, 1, "inst-a|1", read, { last_written: 5, previous: prev })).toEqual(cols);
    for (const old of [{ ...read, bms_serial: "SYN-A" }, { ...read, parameters: [] }]) {
      expect(withHistory(cols, 1, "inst-b|2", old, { last_written: 5, previous: prev })).toEqual(cols);
    }
    const same = withHistory(cols, 1, "inst-b|2", read, { last_written: 5, previous: prev });
    expect(same[0].previous).toBe(prev);
    expect(same[1].previous).toBeUndefined();
  });
});

describe("withPlaceholders", () => {
  const col = (id: string, extra: Partial<Source> = {}): Source => ({ id, kind: "pack", label: id, ...extra });
  it("adds an empty column per pack on the bus, in pack order before the rest", () => {
    const file: Source = { id: "f", kind: "file", label: "x.xml" };
    const read = col("pack-1", { address: 1, values: [1] });
    const s = withPlaceholders([file, read], [0, 1, 2], true);
    expect(s.map((x) => x.id)).toEqual(["pack-0", "pack-1", "pack-2", "f"]);
    expect(s[0].notRead).toBe(true);
    // with its address: the column can be read alone before the first read
    expect(s.map((x) => x.address)).toEqual([0, 1, 2, undefined]);
    expect(s[1]).toBe(read);
  });
  it("keeps the array when nothing changes and drops the empty columns without a bus", () => {
    const s = withPlaceholders([], [0, 1], true);
    expect(withPlaceholders(s, [0, 1], true)).toBe(s);
    expect(withPlaceholders(s, [0, 1], false)).toEqual([]);
    const read = [col("pack-0", { values: [1] })];
    expect(withPlaceholders(read, [0], false)).toBe(read);
  });
  it("a pack no longer on the bus keeps a read column, loses its empty one", () => {
    const s = withPlaceholders([col("pack-5", { values: [1] })], [0, 1], true);
    expect(withPlaceholders(s, [0], true).map((x) => x.id)).toEqual(["pack-0", "pack-5"]);
  });
});

describe("device name", () => {
  it("takes 1–10 printable ASCII characters without outer spaces", () => {
    for (const ok of ["X", "PACK-01", "0123456789", "A B"]) expect(nameInputOk(ok), ok).toBe(true);
    for (const bad of ["", "01234567890", " X", "X ", "Ä", "A\tB", " "]) expect(nameInputOk(bad), bad).toBe(false);
  });
});

describe("a stored read", () => {
  it("keeps the patch it was taken under, so its release bits read as then", () => {
    const parameters: Parameters = { address: 0, parameters: [], function_switches: [0xff, 0, 0, 0, 0, 0, 0, 0], device_name: "SYN" };
    const patch = { source: "master" as const, release: "16.06.13 MAINT 1.6", caps: { status_split: true, uart1_params: true, uart1_identity: true, write_gate: true, start_gate: true }, at: 1 };
    const row = { id: 1, address: 0, at: 1, kind: "read" as const, board: "current" as const, bms_serial: "SYN-0", parameters };
    expect(fromStored({ ...row, patch }).read?.patch).toEqual(patch);
    expect(fromStored(row).read?.patch).toBeUndefined();
    expect(fromStored({ ...row, parameters: null }).read).toBeUndefined();
  });
});

describe("refreshedStored", () => {
  it("an explicit load gives the stored columns their place's newest block, a refresh only notes it, and neither goes back", () => {
    const row = (address: number, at: number, board: "current" | "unclear") =>
      ({ id: at, address, at, kind: "read" as const, board, bms_serial: board === "current" ? `SYN-${address}` : null, parameters: null });
    const cols = [fromStored(row(1, 1, "current")), fromStored(row(2, 1, "unclear")), { id: "pack-2", kind: "pack" as const, label: "02" }];
    // a refresh adds no place and moves no column
    const noted = refreshedStored(cols, [row(1, 5, "current"), row(2, 5, "current"), row(3, 5, "current")]);
    expect(noted.map((c) => [c.id, c.stored?.at, c.newer?.at])).toEqual([["stored-1", 1, 5], ["stored-2", 1, 5], ["pack-2", undefined, undefined]]);
    expect(refreshedStored(cols, [])).toEqual(cols);
    // an explicit load takes the newest and may add a column
    const loaded = refreshedStored(cols, [row(1, 5, "current"), row(2, 4, "current"), row(3, 1, "current")], true);
    expect(loaded.map((c) => c.stored?.id)).toEqual([5, 4, undefined, 1]);
    expect(loaded[0].newer).toBeUndefined();
    // an earlier explicit request finishing late does not go back
    expect(refreshedStored(loaded, [{ ...row(1, 5, "current"), id: 4 }], true)[0].stored?.id).toBe(5);
    // taking the newer block
    const later = refreshedStored(loaded, [{ ...row(1, 5, "current"), id: 6 }]);
    expect([later[0].stored?.id, later[0].newer?.id]).toEqual([5, 6]);
    expect(takeNewer(later, "stored-1")[0].stored?.id).toBe(6);
    expect(takeNewer(later, "stored-1")[0].newer).toBeUndefined();
    // a late, older refresh answer changes neither the column nor its note
    expect(refreshedStored(later, [row(1, 3, "current")])).toEqual(later);
    expect(refreshedStored(later, [row(1, 5, "current")])[0].newer?.id).toBe(6);
  });

  it("keeps a loaded column on its revision when a read stores a newer one", () => {
    const row = (at: number) => ({ id: at, address: 1, at, kind: "read" as const, board: "current" as const, bms_serial: "SYN-1", parameters: null });
    const cols = refreshedStored([], [row(1)], true);
    const after = refreshedStored(cols, [row(9)]);
    expect(after[0].stored?.at).toBe(1);
    expect(after[0].newer?.at).toBe(9);
    // a new explicit load takes the newest
    expect(refreshedStored(after, [row(9)], true)[0].stored?.at).toBe(9);
  });
});

describe("group0Name", () => {
  it("uses the exact MAINT release when an imported proof contains only its name", () => {
    expect(group0Name(3, { release: "16.06.13 MAINT 1.6" })).toBe("Block on/off, restart and clock setting via the CAN socket (MAINT 1.6)");
  });

  it.each([true, false])("uses decoded pack_cutoff=%s for both lock bits without image flags", (pack_cutoff) => {
    const proof = { release: "EMU1101-EXT Full 1.6.9", caps: { pack_cutoff } };
    expect(group0Name(4, proof)).toBe(pack_cutoff ? "Switching off blocks charging and discharging until this pack is switched on directly" : "Reserved on this firmware");
    expect(group0Name(5, proof)).toBe(pack_cutoff ? "No pack lock active (status only)" : "Reserved on this firmware");
  });

  const patch = (version: [number, number], flags: number, cutoff: boolean) =>
    ({ source: "live", release: "x", caps: { status_split: true, uart1_params: true, uart1_identity: true, write_gate: true, start_gate: true, power_rtc: true, pack_cutoff: cutoff, version, flags }, at: null }) as never;
  it("names Group0 bits by the firmware the block was read under", () => {
    const full = patch([1, 6], 0xfe, true), light = patch([1, 5], 0x3a, false), first16 = patch([1, 6], 0x06, true);
    expect(group0Name(3, full)).toBe("Allow on/off, restart and clock setting via the CAN socket");
    expect(group0Name(3, first16)).toMatch(/^Block on\/off/);
    expect(group0Name(3, null)).toMatch(/^Bit 3 \(firmware-dependent/);
    expect(group0Name(4, light)).toBe("Reserved on this firmware");
    expect(group0Name(6, light)).toBe("Reserved on this firmware");
    expect(group0Name(4, full)).toMatch(/^Switching off blocks/);
    expect(group0Name(7, full)).toMatch(/^Hard stop/);
    expect(group0Name(1, light)).toBe("Temperature sensor check");
    // a stored proof has no flags: its exact release tells, a bare version does not
    const stored = (release: string) => ({ source: "flash", release, caps: { status_split: true, uart1_params: true, uart1_identity: true, write_gate: true, start_gate: true, version: [1, 6], flags: null }, at: 1 }) as never;
    expect(group0Name(3, stored("16.06.13 MAINT 1.6"))).toMatch(/^Block on\/off/);
    expect(group0Name(6, stored("16.06.13 MAINT 1.6"))).toBe("Reserved on this firmware");
    for (const b of [4, 5, 6, 7]) expect(group0Name(b, stored("EMU1101-EXT Light 1.5.6"))).toBe("Reserved on this firmware");
    expect(group0Name(4, stored("EMU1101-EXT Full 1.6.7"))).toMatch(/^Switching off blocks/);
    expect(group0Name(5, stored("EMU1101-EXT ≥ 1.5.4"))).toBe("Firmware-dependent (capability unverified)");
    // an unlisted later build inherits nothing from its name
    expect(group0Name(4, stored("EMU1101-EXT Full 1.6.9"))).toBe("Firmware-dependent (capability unverified)");
    // a 1.5 identity with flag bit 2: no pack lock (it needs 1.6), as the backend decodes it
    expect(group0Name(4, patch([1, 5], 0x3e, false))).toBe("Reserved on this firmware");
    expect(group0Name(5, { ...(patch([1, 5], 0x3e, false) as object), caps: { version: [1, 5], flags: 0x3e } } as never)).toBe("Reserved on this firmware");
    // a live identity without power and clock: bit 3 has no function there
    expect(group0Name(3, patch([1, 6], 0xfc, true))).toBe("Reserved on this firmware");
  });
});

describe("columns of an earlier connection", () => {
  const p: Parameters = { address: 1, device_name: "SYN", function_switches: [0, 0, 0, 0, 0, 0, 0, 0], parameters: KEYS.map((key, index) => ({ index, key, raw: 1, value: 1, unit: "" })) };
  it("keep their values and read time and stay marked as earlier, also after a second reconnect", () => {
    const once = unlinked([{ id: "pack-1", kind: "pack", address: 1, label: "01", values: [1], read: p, link: "L1", at: 123 }]);
    expect(once[0]).toMatchObject({ values: [1], at: 123, earlier: true, read: undefined, link: undefined });
    expect(unlinked(once)[0]).toMatchObject({ at: 123, earlier: true });
  });
  it("drop a failed read and leave placeholders unmarked", () => {
    expect(unlinked([{ id: "pack-2", kind: "pack", address: 2, label: "02", error: "timeout" }])).toEqual([]);
    expect(unlinked([{ id: "pack-3", kind: "pack", address: 3, label: "03", notRead: true }])[0].earlier).toBeUndefined();
  });
});

describe("otherBank", () => {
  it("drops the read columns for another installation and for every view-only connection", () => {
    expect(otherBank("inst-a", "inst-a", true)).toBe(false);
    expect(otherBank("inst-a", "inst-b", false)).toBe(true);
    // two view-only connections share the empty key but may be two banks; a disconnect keeps the columns
    expect(otherBank("", "", true)).toBe(true);
    expect(otherBank("", "", false)).toBe(false);
  });
});
