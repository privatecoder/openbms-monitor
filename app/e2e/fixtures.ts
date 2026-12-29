/** The harness's fixtures: `sim` (open a scenario, its state, faults, the next file dialog answer), `shot` (one numbered
 *  screenshot per step and language, indexed for the contact sheet), `key` (an app text by its i18n key in the page's
 *  own language, as a pattern) and a guard that fails a test on a command the simulator does not answer, a missing
 *  i18n key, a page error or an unhandled rejection. */
import { test as base, expect, type Locator, type Page } from "@playwright/test";
import { appendFileSync, mkdirSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

export const OUT = join(dirname(fileURLToPath(import.meta.url)), "..", "e2e-out");

type Lang = "de" | "en";
export interface Sim {
  open(id: string, o?: { view?: string; speed?: number; fault?: string; ui?: boolean }): Promise<void>;
  state(): Promise<SimState>;
  fault(spec: string): Promise<void>;
  pick(path: string | null): Promise<void>;
  call<T = unknown>(fn: string, ...args: unknown[]): Promise<T>;
  /** an app text in the page's language with its variables filled */
  t(key: string, vars?: Record<string, unknown>): Promise<string>;
  /** the app text as a pattern: every variable left open matches anything */
  key(key: string, vars?: Record<string, unknown>): Promise<RegExp>;
  /** the commands the page sent since the scenario opened */
  calls(): Promise<string[]>;
  scenario: string;
}
export interface SimState {
  packs: { address: number; firmware: string; state: string; bms: string | null; marker: string; slaves: number; group0: number; raws: number[]; switches: number[]; fd: { mode: string } }[];
  bench: SimState["packs"];
  link: { gen: number; key: string; bus: string; installation: string | null; polled: number[] } | null;
  store: { writes: number; pending: { pack: number; endpoint: string }[]; installations: { id: string; master_serial: string | null; marker_last_on: boolean; expected_slaves: number | null; latent: boolean; boards: Record<string, string[]>; settings: Record<string, unknown> }[] };
  calls: string[]; series: unknown; flashing: boolean;
}

const esc = (s: string) => s.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");

export const test = base.extend<{ lang: Lang; sim: Sim; shot: (step: string) => Promise<void>; flow: string }>({
  lang: ["de", { option: true }],
  flow: async ({}, use, info) => { await use(info.title.split(" ")[0]); },
  sim: async ({ page, lang }, use) => {
    const problems: string[] = [];
    page.on("console", (m) => {
      const text = m.text();
      if (m.type() === "error" && (/^sim: /.test(text) || /Uncaught|Unhandled/.test(text))) problems.push(text);
    });
    page.on("pageerror", (e) => problems.push(`pageerror: ${e.message}`));
    let scenario = "";
    const sim: Sim = {
      get scenario() { return scenario; },
      open: async (id, o = {}) => {
        scenario = id;
        const q = new URLSearchParams({ sim: id, lang, speed: String(o.speed ?? 10) });
        if (o.view) q.set("view", o.view);
        if (o.fault) q.set("fault", o.fault);
        if (o.ui !== true) q.set("ui", "0");
        await page.goto(`/?${q}`);
        await page.waitForFunction(() => "__sim" in window);
      },
      state: () => page.evaluate(() => (window as unknown as { __sim: { state(): SimState } }).__sim.state()),
      fault: (spec) => page.evaluate((s) => (window as unknown as { __sim: { fault(x: string): void } }).__sim.fault(s), spec),
      pick: (path) => page.evaluate((p) => (window as unknown as { __sim: { nextPick(x: string | null): void } }).__sim.nextPick(p), path),
      call: (fn, ...args) => page.evaluate(([f, a]) => (window as unknown as { __sim: Record<string, (...x: unknown[]) => unknown> }).__sim[f as string](...(a as unknown[])), [fn, args] as const) as never,
      t: (key, vars) => page.evaluate(([k, v]) => (window as unknown as { __sim: { t(k: string, v?: unknown): string } }).__sim.t(k as string, v as never), [key, vars ?? {}] as const),
      key: async (key, vars) => {
        // the text with every unset variable as a marker, then the fixed parts as a pattern
        // a plural text needs a number: an open count is asked as 7777 and opened again
        const raw = await page.evaluate(([k, v]) => {
          const w = window as unknown as { __sim: { t(k: string, v?: unknown): string; raw(k: string): string | null }; __simQuiet?: boolean };
          const tpl = w.__sim.raw(k as string);
          if (tpl === null) return k as string;
          const given = v as Record<string, unknown>;
          const open: Record<string, unknown> = { ...given };
          for (const m of tpl.matchAll(/\{\{\s*([\w.]+)/g)) if (!(m[1] in open)) open[m[1]] = m[1] === "count" ? 7777 : "\u0001";
          // a plural key without its count in the template (the „one“ form names it in words)
          if (!("count" in open) && w.__sim.raw(`${k}_other`) !== null) open.count = 7777;
          w.__simQuiet = true;
          try { return w.__sim.t(k as string, open).split("7777").join("\u0001"); } finally { w.__simQuiet = false; }
        }, [key, vars ?? {}] as const);
        if (raw === key) throw new Error(`no text for i18n key "${key}"`);
        return new RegExp(raw.split("\u0001").map(esc).join("[\\s\\S]*?"));
      },
      calls: async () => (await sim.state()).calls,
    };
    await use(sim);
    expect(problems, "console errors, page errors or unanswered commands").toEqual([]);
  },
  shot: async ({ page, lang, sim, flow }, use, info) => {
    let n = 0;
    await use(async (step: string) => {
      n += 1;
      const variant = info.title.split(" ").slice(1).join(" ");
      const name = `${String(n).padStart(2, "0")}-${step}`;
      // one folder per variant (its title) and retry, so two tests of one flow and scenario never share shots
      const slug = variant.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-|-$/g, "").slice(0, 40);
      const dir = join(OUT, "shots", sim.scenario, `${flow}-${slug}${info.retry ? `-retry${info.retry}` : ""}`, lang);
      const file = join(dir, `${name}.png`);
      mkdirSync(dir, { recursive: true });
      // the main view and the sidebar scroll on their own: the viewport grows to the taller one for the shot
      const size = page.viewportSize()!;
      const h = await page.evaluate(() => {
        const main = document.querySelector("main");
        if (main) main.scrollTop = 0;
        // the sidebar's scroll area holds the connection and bank notes; its fixed head and foot add ~250 px
        const side = document.querySelector("aside .overflow-y-auto") as HTMLElement | null;
        return Math.max(main?.scrollHeight ?? 0, (side?.scrollHeight ?? 0) + 260);
      });
      if (h > size.height) await page.setViewportSize({ width: size.width, height: Math.min(Math.ceil(h) + 20, 9000) });
      await page.screenshot({ path: file, fullPage: true, animations: "disabled" });
      if (h > size.height) await page.setViewportSize(size);
      appendFileSync(join(OUT, "shots.jsonl"), JSON.stringify({ scenario: sim.scenario, flow, variant, lang, n, step, file: file.slice(OUT.length + 1) }) + "\n");
    });
  },
});
export { expect };

/** the sidebar's main buttons and the views' navigation */
export async function button(page: Page | Locator, sim: Sim, key: string, vars?: Record<string, unknown>) {
  const r = await sim.key(key, vars);
  return page.getByRole("button", { name: new RegExp(`^\\s*${r.source}\\s*$`) }).first();
}
export async function seeKey(page: Page | Locator, sim: Sim, key: string, vars?: Record<string, unknown>) {
  await expect(page.getByText(await sim.key(key, vars)).first()).toBeVisible();
}
export async function nav(page: Page, sim: Sim, key: string) {
  await page.locator("aside, nav").first().getByRole("button", { name: await sim.key(key) }).first().click();
}
