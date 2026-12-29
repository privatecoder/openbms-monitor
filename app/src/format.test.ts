import { afterAll, describe, expect, it } from "vitest";
import i18n from "./i18n";
import { clockTime, count, num, numUpTo, packNo, sinceTime } from "./format";
import { fmt } from "./lib/utils";

describe("one format per language, whatever the system's locale", () => {
  const was = i18n.language;
  afterAll(() => i18n.changeLanguage(was));

  it("pack numbers are always two digits; the unknown address stays as it is", () => {
    expect(packNo(0)).toBe("00");
    expect(packNo(7)).toBe("07");
    expect(packNo(15)).toBe("15");
    expect(packNo("?")).toBe("?");
  });

  it("numbers use the UI language's decimal separator", async () => {
    await i18n.changeLanguage("de");
    expect(num(30, 1)).toBe("30,0");
    expect(fmt(52.04, 2, "V")).toBe("52,04 V");
    expect(fmt(-0.5, 1, "A")).toBe("−0,5 A");
    expect(numUpTo(4.5, 2)).toBe("4,5");
    expect(count(12345)).toBe("12.345");
    await i18n.changeLanguage("en");
    expect(num(30, 1)).toBe("30.0");
    expect(fmt(52.04, 2, "V")).toBe("52.04 V");
  });

  it("times in German are 24 h, today without the date", async () => {
    await i18n.changeLanguage("de");
    const at = new Date(2026, 11, 29, 16, 14).getTime();
    expect(clockTime(at)).toBe("16:14");
    expect(sinceTime(at, at + 60_000)).toBe("16:14");
    expect(sinceTime(at, at + 3 * 86_400_000)).toBe("29.12., 16:14");
    await i18n.changeLanguage("en");
    expect(clockTime(at)).toMatch(/04:14\s?PM/);
  });

  it("„1 Pack“, not „1 Packs“", () => {
    const de = i18n.getFixedT("de"), en = i18n.getFixedT("en");
    expect(de("dash.sub", { v: "51,8 V", a: "0,0 A", count: 1 })).toBe("51,8 V und 0,0 A über 1 Pack");
    expect(de("dash.sub", { v: "51,8 V", a: "0,0 A", count: 4 })).toBe("51,8 V und 0,0 A über 4 Packs");
    expect(en("dash.sub", { v: "51.8 V", a: "0.0 A", count: 1 })).toBe("51.8 V and 0.0 A across 1 pack");
    expect(de("ccl.example", { count: 1, a: 10 })).toMatch(/^Beispiel mit 1 Pack ·/);
  });

  it("the latent marker's banner reads as one phrase", () => {
    const de = i18n.getFixedT("de");
    expect(de("maint.banner.markerLatent", { name: "Bank", since: "16:14" })).not.toMatch(/an seit/);
  });
});
