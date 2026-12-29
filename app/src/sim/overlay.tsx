/** A small collapsible panel (bottom right, simulator only): scenario, speed, load, the meter reading, faults, „Pack
 *  stumm“, „Platine tauschen“, „Verbindung verlieren“, „App neu starten“, reset. Hidden by `__sim.ui(false)`. */
import { useEffect, useReducer, useState } from "react";
import { createRoot } from "react-dom/client";
import { st } from "./i18n";
import type { SimControl } from "./start";

const btn = "rounded border border-line px-2 py-0.5 hover:bg-sunken";

function Overlay({ sim }: { sim: SimControl }) {
  const [open, setOpen] = useState(false);
  const [, tick] = useReducer((n: number) => n + 1, 0);
  const [fault, setFault] = useState("");
  const [addr, setAddr] = useState(1);
  const lang = (() => { try { return localStorage.getItem("lang") ?? "de"; } catch { return "de"; } })();
  useEffect(() => { const id = setInterval(tick, 1000); return () => clearInterval(id); }, []);
  const s = sim.state() as { load: { mode: string; amps: number }; faults: string };
  if (!open) return <button data-sim-overlay className="fixed bottom-3 right-3 z-[90] rounded-full border border-line bg-surface px-3 py-1 text-xs text-muted shadow" onClick={() => setOpen(true)}>{st("sim.title", lang)}: {sim.scenario()}</button>;
  return (
    <div data-sim-overlay className="fixed bottom-3 right-3 z-[90] w-72 space-y-2 rounded-md border border-line bg-surface p-3 text-xs text-ink shadow-lg">
      <div className="flex items-center justify-between"><span className="font-medium">{st("sim.title", lang)}: {sim.scenario()}</span><button className="text-muted" onClick={() => setOpen(false)}>×</button></div>
      <label className="flex items-center gap-2">{st("sim.speed", lang)}
        <select className="rounded border border-line bg-surface" defaultValue="1" onChange={(e) => sim.speed(Number(e.target.value))}>{[1, 5, 10, 20].map((x) => <option key={x}>{x}</option>)}</select></label>
      <div className="flex flex-wrap items-center gap-1">{st("sim.load", lang)}:
        {(["rest", "charge", "discharge"] as const).map((m) => <button key={m} className={btn} aria-pressed={s.load.mode === m} onClick={() => { sim.load(m, m === "rest" ? 0 : 60); tick(); }}>{st(`sim.${m}`, lang)}</button>)}
        <span className="text-muted">{s.load.amps} A</span></div>
      <p>{st("sim.meter", lang)}: <span className="tabular-nums">{sim.meter("bus").toFixed(3)} V</span></p>
      <div className="flex items-center gap-1">
        <input className="w-12 rounded border border-line bg-surface px-1" type="number" min={0} max={15} value={addr} onChange={(e) => setAddr(Number(e.target.value))} />
        <button className={btn} onClick={() => sim.silent(addr, true)}>{st("sim.silent", lang)}</button>
        <button className={btn} onClick={() => sim.swapBoard(addr, `SIM-BMS-SWAP-${addr}`)}>{st("sim.swap", lang)}</button>
      </div>
      <div className="flex items-center gap-1">
        <input className="flex-1 rounded border border-line bg-surface px-1" placeholder="flash:block@50:01" value={fault} onChange={(e) => setFault(e.target.value)} />
        <button className={btn} onClick={() => { try { sim.fault(fault); setFault(""); } catch (e) { alert(String(e)); } tick(); }}>{st("sim.addFault", lang)}</button>
      </div>
      <p className="break-all text-muted">{st("sim.faults", lang)}: {s.faults || "–"}</p>
      <div className="flex flex-wrap gap-1">
        <button className={btn} onClick={() => { sim.clearFaults(); tick(); }}>{st("sim.clearFaults", lang)}</button>
        <button className={btn} onClick={() => sim.linkLost()}>{st("sim.linkLost", lang)}</button>
        <button className={btn} onClick={() => sim.restartApp()}>{st("sim.restart", lang)}</button>
        <button className={btn} onClick={() => sim.reset()}>{st("sim.reset", lang)}</button>
      </div>
    </div>
  );
}

let host: HTMLDivElement | null = null;
export function mountOverlay(sim: SimControl) {
  host = document.createElement("div");
  host.id = "sim-overlay";
  document.body.appendChild(host);
  createRoot(host).render(<Overlay sim={sim} />);
}
export function showOverlay(show: boolean) { if (host) host.style.display = show ? "" : "none"; }
