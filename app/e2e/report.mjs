// The contact sheet of a walkthrough: e2e-out/index.html, per scenario and flow the DE and EN shots side by side with
// the step names; a step shot in one language only is marked as missing in the other. Runs also after a failed
// walkthrough (`npm run e2e:shots` does not stop at the test result).
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const out = join(dirname(fileURLToPath(import.meta.url)), "..", "e2e-out");
const index = join(out, "shots.jsonl");
const rows = existsSync(index) ? readFileSync(index, "utf8").split("\n").filter(Boolean).map((l) => JSON.parse(l)) : [];
const byFile = new Map(rows.map((r) => [r.file, r]));
const groups = new Map();
for (const r of byFile.values()) {
  const k = `${r.scenario}|${r.flow}|${r.variant}`;
  if (!groups.has(k)) groups.set(k, { scenario: r.scenario, flow: r.flow, variant: r.variant, steps: new Map() });
  const g = groups.get(k);
  const sk = `${String(r.n).padStart(2, "0")}-${r.step}`;
  if (!g.steps.has(sk)) g.steps.set(sk, {});
  g.steps.get(sk)[r.lang] = r.file;
}
const esc = (s) => String(s).replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[c]);
const sections = [...groups.values()].sort((a, b) => a.flow.localeCompare(b.flow, "en", { numeric: true }) || a.scenario.localeCompare(b.scenario)).map((g) => {
  const steps = [...g.steps.entries()].sort(([a], [b]) => a.localeCompare(b)).map(([name, f]) => `
    <div class="step"><h3>${esc(name)}</h3><div class="pair">${["de", "en"].map((l) => (f[l] ? `<a href="${esc(f[l])}"><img loading="lazy" src="${esc(f[l])}" alt="${esc(`${name} ${l}`)}"></a>` : `<p class="missing">${l.toUpperCase()}: no shot</p>`)).join("")}</div></div>`).join("");
  return `<section id="${esc(`${g.flow}-${g.scenario}`)}"><h2>${esc(g.flow)} · ${esc(g.scenario)} <small>${esc(g.variant)}</small></h2>${steps}</section>`;
}).join("\n");
const toc = [...groups.values()].map((g) => `<li><a href="#${esc(`${g.flow}-${g.scenario}`)}">${esc(g.flow)} · ${esc(g.scenario)}</a> ${esc(g.variant)}</li>`).join("");
writeFileSync(join(out, "index.html"), `<!doctype html><meta charset="utf-8"><title>Walkthrough shots</title>
<style>body{font:14px system-ui;margin:16px;background:#fafafa;color:#222}h2{margin-top:32px}small{color:#666;font-weight:normal}
.pair{display:grid;grid-template-columns:1fr 1fr;gap:8px}.pair img{width:100%;border:1px solid #ccc}.missing{color:#b00}h3{font-size:13px;margin:12px 0 4px}</style>
<h1>Walkthrough shots</h1><p>${byFile.size} shots, ${groups.size} flows</p><ul>${toc}</ul>${sections}`);
console.log(`e2e-out/index.html: ${byFile.size} shots in ${groups.size} flows`);
