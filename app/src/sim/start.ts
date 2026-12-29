/** The simulator's start (`boot.ts` installed the IPC mock first): seeds the UI preferences, creates the `World`,
 *  routes the mocked IPC to it, mounts the overlay and exposes `window.__sim`.
 *  URL: `&lang=de|en`, `&speed=10`, `&fault=<list>`, `&keep=1` (keep the browser storage), `&ui=0` (no overlay). */
import { createElement, type ComponentType } from "react";
import i18n from "../i18n";
import { CatalogPage } from "./CatalogPage";
import { send } from "./events";
import { parseFaults } from "./faults";
import { resetFlash, seriesState } from "./flash";
import { handler } from "./ipc";
import { mountOverlay, showOverlay } from "./overlay";
import { scenario } from "./scenarios";
import type { Scenario } from "./types";
import { World } from "./world";

/** found by the CI bundle guard: never in `app/dist` */
export const BUNDLE_MARKER = "OPENBMS_SIM_BUNDLE";
const RESTORE = "sim.restore";

export interface SimControl {
  scenario(): string; speed(x: number): void; ui(show: boolean): void;
  load(mode: "rest" | "charge" | "discharge", amps?: number): void;
  current(address: number, amps: number): void;
  meter(point: "bus" | "switch", plus?: number): number;
  silent(address: number, on: boolean): void; swapBoard(address: number, bms: string): void;
  changeBehind(address: number, index: number, raw: number): void;
  /** set DIP 5–8 of the master (the slaves it polls once its marker is off), e.g. C′: all OFF */
  dip(slaves: number): void;
  fault(spec: string): void; clearFaults(): void;
  linkLost(): void; tryClose(): void;
  restartApp(): void; reset(): void;
  nextPick(path: string | null): void;
  state(): unknown;
  t(key: string, vars?: Record<string, unknown>): string;
  raw(key: string): string | null;
  idle(): Promise<void>;
}

/** what the browser storage holds before the app starts: maintenance on, the installation chosen, the sidebar's way */
export function seed(s: Scenario, store: Pick<Storage, "getItem" | "setItem" | "removeItem" | "key" | "length">) {
  const keepKeys = new Set(["lang", "theme"]);
  for (let i = store.length - 1; i >= 0; i--) { const k = store.key(i); if (k && !keepKeys.has(k)) store.removeItem(k); }
  store.setItem("maint.enabled", "1");
  if (s.installation) store.setItem("maint.installation", s.installation.id); else store.removeItem("maint.installation");
  const c = s.connection;
  store.setItem("conn.source", c.source);
  if (c.source === "bus") {
    store.setItem("conn.kind", c.kind);
    store.setItem(`conn.${c.kind}`, c.target);
    store.setItem("conn.bus", c.bus);
  }
}

function control(w: World, s: Scenario): SimControl {
  return {
    scenario: () => s.id,
    speed: (x) => { w.clock.speed = x > 0 ? x : 1; },
    ui: (show) => showOverlay(show),
    load: (mode, amps = 60) => { w.load = { mode, amps: mode === "rest" ? 0 : Math.abs(amps) }; for (const p of w.bank.values()) delete p.model.current; },
    current: (address, amps) => { const p = w.bank.get(address); if (p) p.model.current = amps; },
    meter: () => w.meter(),
    silent: (address, on) => { const p = w.bank.get(address) ?? w.bench.get(address); if (p) p.answers = on ? "silent" : "ok"; },
    swapBoard: (address, bms) => { const p = w.bank.get(address) ?? w.bench.get(address); if (p) p.bms = bms; },
    changeBehind: (address, index, raw) => { const p = w.bank.get(address); if (p) { if (index < 0) p.switches[-index - 1] = raw; else p.raws[index] = raw; } },
    dip: (slaves) => { const m = w.bank.get(0); if (m) { m.dip_slaves = slaves; if (m.marker !== "on") m.slaves = slaves; } },
    fault: (spec) => w.faults.add(parseFaults(spec)),
    clearFaults: () => w.faults.clear(),
    linkLost: () => { if (w.link) { w.close(); send("link-lost", w.pick("Verbindung vom Gateway geschlossen (simuliert)", "connection closed by the gateway (simulated)")); } },
    tryClose: () => { if (w.flashing || seriesState()) send("firmware-busy", null); },
    restartApp: () => {
      const packs = [...w.bank.values(), ...w.bench.values()].map((p) => ({ address: p.address, bench: w.bench.get(p.address) === p, firmware: p.firmware, state: p.state, bms: p.bms, marker: p.marker, slaves: p.slaves }));
      sessionStorage.setItem(RESTORE, JSON.stringify({ scenario: s.id, store: w.store.snapshotAll(), packs }));
      const q = new URLSearchParams(location.search); q.set("keep", "1");
      location.search = q.toString();
    },
    reset: () => { sessionStorage.removeItem(RESTORE); const q = new URLSearchParams(location.search); q.delete("keep"); location.search = q.toString(); },
    nextPick: (path) => { w.nextPick = path; },
    state: () => ({ ...w.state(), series: seriesState() }),
    t: (key, vars) => i18n.t(key, vars ?? {}),
    // the template of a key in the page's language (a plural key: its „other“ form), for the harness's text patterns
    raw: (key) => {
      const r = (k: string) => i18n.getResource(i18n.language, "translation", k) as unknown;
      const v = r(key) ?? r(`${key}_other`);
      return typeof v === "string" ? v : null;
    },
    idle: () => w.clock.idle(),
  };
}

/** Resolves to the page shown instead of the app (the catalog), or null once the app may start. */
export async function start(id: string, route: (h: (cmd: string, payload?: unknown) => Promise<unknown>) => void): Promise<ComponentType | null> {
  const q = new URLSearchParams(location.search);
  const lang = q.get("lang");
  if (lang === "de" || lang === "en") { localStorage.setItem("lang", lang); await i18n.changeLanguage(lang); }
  const s = scenario(id);
  if (!s) return () => createElement(CatalogPage, { unknown: id || null });
  const restore = (() => { try { const r = JSON.parse(sessionStorage.getItem(RESTORE) ?? "null"); return r?.scenario === s.id ? r : null; } catch { return null; } })();
  sessionStorage.removeItem(RESTORE);
  if (q.get("keep") !== "1") seed(s, localStorage);
  const w = new World(s, { speed: Number(q.get("speed") ?? 1) || 1, faults: q.get("fault") });
  if (restore) {
    w.store.restore(restore.store);
    for (const r of restore.packs as { address: number; bench: boolean; firmware: never; state: never; bms: string | null; marker: never; slaves: number }[]) {
      const p = (r.bench ? w.bench : w.bank).get(r.address);
      if (p) Object.assign(p, { firmware: r.firmware, state: r.state, bms: r.bms, marker: r.marker, slaves: r.slaves });
    }
  }
  resetFlash();
  // a text the app asks for that the language does not have: the harness fails on this line
  i18n.options.saveMissing = true;
  // (not for the harness's own lookups of a text pattern, `__simQuiet`)
  i18n.options.missingKeyHandler = (lngs, _ns, key) => (window as { __simQuiet?: boolean }).__simQuiet || console.error(`sim: missing i18n key "${key}" (${lngs.join(",")})`);
  route(handler(w));
  const sim = control(w, s);
  Object.assign(window, { __OPENBMS_SIM__: { scenario: s.id, marker: BUNDLE_MARKER }, __sim: sim });
  mountOverlay(sim);
  if (q.get("ui") === "0") showOverlay(false);
  return null;
}
