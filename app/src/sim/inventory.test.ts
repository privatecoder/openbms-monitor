import { describe, expect, it } from "vitest";
import { SCENARIOS } from "./scenarios";

// the walkthrough files (outside src/, read as text): every scenario and every flow a scenario advertises is walked
const files = import.meta.glob("../../e2e/flows/*.e2e.ts", { query: "?raw", import: "default", eager: true }) as Record<string, string>;
const all = Object.values(files).join("\n");
// a flow id at the start of a test title, in a title („… and P5 …“) or in a loop's table (`["F8b", …]`)
const titles = [...all.matchAll(/test\(\s*[`"]([A-Z]+[0-9]*[a-z]?) /g), ...all.matchAll(/\band (P\d+) /g), ...all.matchAll(/\["([A-Z]+\d+[a-z]?)", "/g)].map((m) => m[1]);

describe("walkthrough inventory", () => {
  it("finds the flow files", () => { expect(Object.keys(files).length).toBeGreaterThanOrEqual(4); });
  it("opens every scenario of the catalog in a walkthrough", () => {
    expect(SCENARIOS.map((s) => s.id).filter((id) => !all.includes(`"${id}"`))).toEqual([]);
  });
  it("walks every flow a scenario advertises", () => {
    const advertised = [...new Set(SCENARIOS.flatMap((s) => s.flows))];
    expect(advertised.filter((f) => !titles.includes(f))).toEqual([]);
  });
});
