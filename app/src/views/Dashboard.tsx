import { useState, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { ArrowDownToLine, ArrowUpToLine, Cpu, Database, Layers, MoveVertical, Scale, Settings, Thermometer } from "lucide-react";
import { Popover, PopoverContent, PopoverTrigger } from "../components/ui/popover";
import { effectiveCurrent, packState, type PackState, type Telemetry } from "../api";
import { current as counted, freshSystem, headMessages, type SystemEntry } from "../freshness";
import type { Cell } from "../cells/types";
import type { PackEntry } from "../store";
import { BalancingMark, CellStrip, MessagesMark, MessagesText, Stat, StateIcon, Tank, kw, median, socTone, stateTone } from "../components/widgets";
import { LiveIndicator, useNow } from "../components/live";
import { InfoIcon } from "../help";
import { Button } from "../components/ui/button";
import { arrange, useGroups, type Group } from "../groups";
import { PAIRED_MIN, PAIR_MIN_A, checkPairs, offsetMaxMilliohm, pairedMeans, usePairs, validPairs, type Pair, type PairCheck, gapTrend } from "../pairs";
import { PAIR_WINDOW_MS, live, windowNow } from "../livePairs";
import { GroupEditor } from "./GroupEditor";
import { CellAssignSheet } from "./CellAssign";
import { useCellDb } from "../cells/store";
import { allowedChargeA, allowedDischargeA, useAssignments } from "../cells/packCheck";
import { cn, fmt } from "../lib/utils";
import { bankTotals, coversBank, masterScope } from "../bankTotals";
import { useProfile } from "../profile";
import { packNo as no, packNo } from "../format";

// Pack (with messages), SOC, voltage, current, temperature, cycles, spread, deviation strip.
const ROW = "grid grid-cols-[8rem_7.5rem_5.5rem_5.5rem_5.5rem_4rem_4.5rem_minmax(9rem,1fr)] items-center gap-x-6 whitespace-nowrap";

/** A pack as the dashboard counts it: old telemetry or status left out, `old` says which (freshness.ts). */
type Viewed = PackEntry & { old: { telemetry: boolean; status: boolean } };

export function Dashboard({ packs: stored, system, scope, onOpen }: { packs: Record<number, PackEntry>; system: SystemEntry | null; scope: string | null; onOpen: (a: number) => void }) {
  const { t } = useTranslation();
  const { groups, save } = useGroups(scope);
  const { pairs, save: savePairs } = usePairs(scope);
  const [editing, setEditing] = useState(false);
  const [cellTypes, setCellTypes] = useState(false);
  const [menu, setMenu] = useState(false);
  const db = useCellDb();
  const { assigned } = useAssignments(scope);
  // the packs the master polls (its slave count + 1, from its profile): what its bank totals cover
  const profile = useProfile();
  const expected = profile?.master.slaves != null ? profile.master.slaves + 1 : null;
  // sums, extremes, groups and rows only from fresh answers; a failed or late poll leaves the kept values out
  const now = useNow();
  const packs: Record<number, Viewed> = Object.fromEntries(Object.entries(stored).map(([a, p]) => [a, counted(p, now)]));
  const list = Object.values(packs).sort((a, b) => a.address - b.address);
  const live = list.filter((p) => p.telemetry);
  const allCells = live.flatMap((p) => p.telemetry!.cell_voltages);
  const center = median(allCells);
  // limits and permissions only from a fresh system poll; kept ones are shown as old
  const s = freshSystem(system, now);
  const systemOld = !s && !!system?.values;
  // „Keine Meldungen“ only when every counted pack has a fresh status; the others are named as unknown or old
  const head = headMessages(list);

  // Bank totals: from the master's system values, or summed from the fresh packs (RS485-1/2 has no system values);
  // the line under the heading names which, and how many packs a sum covers
  const liveTm = live.map((p) => p.telemetry!);
  const { voltage, current, soc, fullAh, remainAh, source } = bankTotals(liveTm, list.length, s);
  // the master covers itself and the slaves it polls now: halted, only itself (its profile says how many)
  const covers = source.kind === "master" ? masterScope(profile?.master ?? null, list.map((p) => p.address)) : null;
  // over the master's values without a known coverage no pack count is claimed
  const covered = source.kind !== "master" ? list.length : covers ? covers.count : null;
  const sourceText = source.kind === "master"
    ? (covers?.kind === "whole" ? t("dash.srcMaster") : covers?.kind === "master" ? t("dash.srcMasterOnly") : covers ? t("dash.srcMasterPart", { count: covers.count, of: covers.of }) : t("dash.srcMasterUnknown"))
    : source.kind === "sum"
    ? source.fresh < source.of ? t("dash.srcPartial", { a: source.fresh, b: source.of }) : t("dash.srcSum") : null;
  const state: PackState = s ? packState(s.state) : current >= 1 ? "charging" : current <= -0.8 ? "discharging" : live.length ? "standby" : "unknown";
  const temps = live.flatMap((p) => p.telemetry!.cell_temperatures);
  const arranged = arrange(groups, list.map((p) => p.address), t("groups.unassigned"));
  // Where the bank's extremes sit: from the master's system values, else from the packs themselves.
  const extreme = (pick: (p: PackEntry) => number[], hi: boolean) => {
    let best: { v: number; a: number } | undefined;
    for (const p of live) for (const v of pick(p)) if (!best || (hi ? v > best.v : v < best.v)) best = { v, a: p.address };
    return best;
  };
  const cellLo = s?.lowest_cell_voltage_pack != null ? { v: s.lowest_cell_voltage, a: s.lowest_cell_voltage_pack } : extreme((p) => p.telemetry!.cell_voltages, false);
  const cellHi = s?.highest_cell_voltage_pack != null ? { v: s.highest_cell_voltage, a: s.highest_cell_voltage_pack } : extreme((p) => p.telemetry!.cell_voltages, true);
  const tempLo = s?.lowest_cell_temperature_pack != null ? { v: s.lowest_cell_temperature, a: s.lowest_cell_temperature_pack } : extreme((p) => p.telemetry!.cell_temperatures, false);
  const tempHi = s?.highest_cell_temperature_pack != null ? { v: s.highest_cell_temperature, a: s.highest_cell_temperature_pack } : extreme((p) => p.telemetry!.cell_temperatures, true);
  const ambHi = extreme((p) => [p.telemetry!.ambient_temperature], true);
  const mosHi = extreme((p) => [p.telemetry!.power_temperature], true);
  // cells in series per pack, to show the voltage limits per cell
  const series = live[0]?.telemetry?.cell_voltages.length ?? 0;
  // charge and discharge current the cells of all packs allow at their temperatures; only when every pack has a cell type
  // waits for every found pack: right after connecting, a partial sum would look like a violation
  const cellSum = (f: (cell: Cell, parallel: number, tm: Telemetry) => number | undefined) => {
    // and only with the master's bank: one address chosen under a master of several packs is not compared
    if (!s || !coversBank(live.map((p) => ({ address: p.address, telemetry: p.telemetry! })), list.map((p) => p.address), s, expected)) return undefined;
    let sum = 0;
    for (const p of live) {
      const a = assigned[p.address];
      const cell = a && db.entries.find((e) => e.cell.id === a.cell)?.cell;
      const x = cell ? f(cell, a.parallel, p.telemetry!) : undefined;
      if (x === undefined) return undefined;
      sum += x;
    }
    return sum;
  };
  const cellAllowed = cellSum((c, n, tm) => allowedChargeA(c, n, tm.cell_temperatures, tm.soc));
  const cellAllowedDischarge = cellSum((c, n, tm) => allowedDischargeA(c, n, tm.cell_temperatures));
  const balancingPacks = list.filter((p) => (p.status?.balancing ?? 0) !== 0).length;

  return (
    <div className="mx-auto max-w-7xl space-y-10">
      <header className="space-y-5">
        <div>
          <h1 className="flex items-center gap-3 font-display text-4xl font-semibold tracking-tight">
            <StateIcon state={state} soc={soc} className="h-9 w-9 shrink-0" strokeWidth={1.75} />
            {t(`dash.head.${state}`, { p: kw(Math.abs(voltage * current)) })}
          </h1>
          <div className="mt-1 flex flex-wrap items-center gap-x-5 gap-y-1 pl-12">
            <span className="text-muted">{(covered === null ? t("dash.subNoCount", { v: fmt(voltage, 1, "V"), a: fmt(current, 1, "A") }) : t("dash.sub", { v: fmt(voltage, 1, "V"), a: fmt(current, 1, "A"), count: covered }))}{sourceText && <> · {sourceText}</>}</span>
            {live.length > 0 && (head.allKnown || head.alarms.length > 0) && <MessagesMark alarms={head.alarms} />}
            {head.missing > 0 && <span className="text-sm font-medium text-discharge">{t("dash.statusMissing", { count: head.missing })}</span>}
            {balancingPacks > 0 && <span className="inline-flex items-center gap-1.5 text-sm text-charge"><Scale className="h-4 w-4" aria-hidden />{t("bal.packs", { count: balancingPacks })}</span>}
            <LiveIndicator updated={Math.max(0, ...list.map((p) => p.updated))} />
          </div>
        </div>
        <Tank soc={soc} state={state} caption={t("dash.tank", { remain: fmt(s ? (s.soc / 100) * s.total_capacity_ah : remainAh, 0), total: fmt(s?.total_capacity_ah ?? fullAh, 0) })} />
        <div className="grid grid-cols-2 gap-6 pt-1 md:grid-cols-3 xl:grid-cols-5">
          {s ? (
            <>
              <Stat icon={ArrowUpToLine} label={t("dash.chargeLimit")} help="value.charge_limits" value={s.charge_allowed ? fmt(s.charge_current_limit, 0, "A") : t("dash.blocked")}
                tone={s.charge_allowed ? undefined : "text-alarm"} note={<>
                  <span className="block whitespace-nowrap">{series > 0
                    ? t("dash.maxVCell", { v: fmt(s.charge_voltage_limit, 1, "V"), c: fmt(s.charge_voltage_limit / series, 3, "V") })
                    : t("dash.atMaxV", { v: fmt(s.charge_voltage_limit, 1, "V") })}</span>
                  {cellAllowed !== undefined && (
                    <span className={cn("block whitespace-nowrap", s.charge_allowed && s.charge_current_limit > cellAllowed + 0.5 && "text-alarm")} title={t("dash.cellsAllowHint")}>{t("dash.cellsAllow", { a: fmt(cellAllowed, 0, "A") })}</span>
                  )}
                </>} />
              <Stat icon={ArrowDownToLine} label={t("dash.dischargeLimit")} help="value.charge_limits" value={s.discharge_allowed ? fmt(s.discharge_current_limit, 0, "A") : t("dash.blocked")}
                tone={s.discharge_allowed ? undefined : "text-alarm"} note={<>
                  <span className="block whitespace-nowrap">{series > 0
                    ? t("dash.minVCell", { v: fmt(s.discharge_voltage_limit, 1, "V"), c: fmt(s.discharge_voltage_limit / series, 3, "V") })
                    : t("dash.downToMinV", { v: fmt(s.discharge_voltage_limit, 1, "V") })}</span>
                  {cellAllowedDischarge !== undefined && (
                    <span className={cn("block whitespace-nowrap", s.discharge_allowed && s.discharge_current_limit > cellAllowedDischarge + 0.5 && "text-alarm")} title={t("dash.cellsAllowDischargeHint")}>{t("dash.cellsAllow", { a: fmt(cellAllowedDischarge, 0, "A") })}</span>
                  )}
                </>} />
            </>
          ) : systemOld ? (
            <>
              <Stat icon={ArrowUpToLine} label={t("dash.chargeLimit")} help="value.charge_limits" value="–" tone="text-discharge" note={t("dash.systemOld", { s: Math.round((now - system!.updated) / 1000) })} />
              <Stat icon={ArrowDownToLine} label={t("dash.dischargeLimit")} help="value.charge_limits" value="–" tone="text-discharge" note={t("dash.systemOld", { s: Math.round((now - system!.updated) / 1000) })} />
            </>
          ) : <><div /><div /></>}
          <Stat icon={MoveVertical} label={t("dash.cellRange")} help="value.bank_cell_delta"
            value={cellLo && cellHi ? fmt((cellHi.v - cellLo.v) * 1000, 0, "mV") : "–"}
            note={cellLo && cellHi ? <>
              <span className="block">{t("dash.minIn", { v: fmt(cellLo.v, 3, "V"), p: packNo(cellLo.a) })}</span>
              <span className="block">{t("dash.maxIn", { v: fmt(cellHi.v, 3, "V"), p: packNo(cellHi.a) })}</span>
            </> : undefined} />
          <Stat icon={Thermometer} label={t("dash.tempRange")} help="value.temperatures"
            value={tempLo && tempHi ? t("dash.tempRangeVal", { lo: fmt(tempLo.v, 1), hi: fmt(tempHi.v, 1, "°C") }) : "–"}
            note={tempLo && tempHi ? <>
              <span className="block">{t("dash.minIn", { v: fmt(tempLo.v, 1, "°C"), p: packNo(tempLo.a) })}</span>
              <span className="block">{t("dash.maxIn", { v: fmt(tempHi.v, 1, "°C"), p: packNo(tempHi.a) })}</span>
            </> : undefined} />
          <Stat icon={Cpu} label={t("dash.boardTemp")} help="value.temperatures"
            value={ambHi && mosHi ? t("dash.boardTempVal", { amb: fmt(ambHi.v, 1), mos: fmt(mosHi.v, 1, "°C") }) : "–"}
            note={ambHi && mosHi ? <>
              <span className="block">{t("dash.otherTemps", { pa: packNo(ambHi.a) })}</span>
              <span className="block">{t("dash.ambMosWhere", { pm: packNo(mosHi.a) })}</span>
            </> : undefined} />
        </div>
      </header>

      <section>
        <div className="mb-3 flex flex-wrap items-center gap-3">
          <h2 className="font-display text-2xl font-semibold">{t("dash.rack")}</h2>
          <Popover open={menu} onOpenChange={setMenu}>
            <PopoverTrigger asChild>
              <Button size="sm" variant="ghost" className="ml-auto" aria-label={t("dash.settings")} title={t("dash.settings")}><Settings className="h-4 w-4" /></Button>
            </PopoverTrigger>
            <PopoverContent align="end" className="w-56 p-1">
              {([[Layers, "groups.edit", () => setEditing(true)], [Database, "ca.title", () => setCellTypes(true)]] as const).map(([I, k, f]) => (
                <button key={k} onClick={() => { setMenu(false); f(); }}
                  className="flex w-full items-center gap-2.5 rounded px-3 py-2 text-left text-sm hover:bg-sunken">
                  <I className="h-4 w-4 text-muted" />{t(k)}
                </button>
              ))}
            </PopoverContent>
          </Popover>
        </div>
        <RackList groups={arranged} packs={packs} center={center} multi={list.length > 1} onOpen={onOpen} pairs={validPairs(pairs, list.map((p) => p.address))} />
        <CellAssignSheet open={cellTypes} onOpenChange={setCellTypes} scope={scope} packs={stored} />
        <GroupEditor open={editing} onOpenChange={setEditing} groups={groups} packs={list.map((p) => p.address)} onSave={save} pairs={pairs} onSavePairs={savePairs} />
      </section>
    </div>
  );
}

interface Agg { soc: number; current: number; power: number; spread: number | null; alarms: number }

function aggregate(entries: PackEntry[]): Agg {
  const live = entries.filter((p) => p.telemetry).map((p) => p.telemetry!);
  const full = live.reduce((x, tm) => x + tm.full_capacity_ah, 0);
  const cells = live.flatMap((tm) => tm.cell_voltages);
  return {
    soc: full ? (live.reduce((x, tm) => x + tm.remaining_capacity_ah, 0) / full) * 100 : NaN,
    current: live.reduce((x, tm) => x + effectiveCurrent(tm), 0),
    power: live.reduce((x, tm) => x + effectiveCurrent(tm) * tm.pack_voltage, 0),
    spread: cells.length ? (Math.max(...cells) - Math.min(...cells)) * 1000 : null,
    alarms: entries.reduce((x, p) => x + (p.status?.alarms.length ?? 0), 0),
  };
}

/** multi: more than one pack found, so address 0 is the master (a lone pack at 0 is standalone). */
interface RackProps { groups: Group[]; packs: Record<number, Viewed>; center: number; multi: boolean; onOpen: (a: number) => void; pairs: Pair[] }

function GroupSummary({ name, agg }: { name: string; agg: Agg }) {
  const { t } = useTranslation();
  return (
    <div className="flex flex-wrap items-baseline gap-x-4 gap-y-1">
      {name && <h3 className="font-display text-xl font-semibold">{name}</h3>}
      <span className="text-sm text-muted">
        {t("groups.summary", { soc: fmt(agg.soc, 1, "%"), a: fmt(agg.current, 1, "A"), p: kw(agg.power), d: fmt(agg.spread, 0, "mV") })}
      </span>
      {agg.alarms > 0 && <span className="text-sm font-medium text-alarm">{t("dash.alarmCount", { count: agg.alarms })}</span>}
    </div>
  );
}

/** Column header once on top, then one panel per group with its summary above it. */
function RackList({ groups, packs, center, multi, onOpen, pairs }: RackProps) {
  const { t } = useTranslation();
  const checks = new Map(usePairChecks(pairs, packs).map((c) => [c.pair.plus, c]));
  const partner = new Map(pairs.flatMap((p) => [[p.plus, p], [p.minus, p]] as [number, Pair][]));
  return (
    <div className="overflow-x-auto">
      <div className="min-w-max">
        <div className={cn(ROW, "mb-5 border-b border-line px-4 pb-2 text-sm text-muted")}>
          <span className="flex items-center gap-1.5">{t("dash.pack")}<InfoIcon id="topic.alarms" /></span>
          <span>{t("dash.soc")}</span>
          <span className="text-right">{t("dash.voltage")}</span>
          <span className="text-right">{t("dash.current")}</span>
          <span className="flex items-center justify-end gap-1.5">{t("dash.cellTempMax")}<InfoIcon id="value.cell_temp_max" /></span>
          <span className="flex items-center justify-end gap-1.5">{t("dash.cycles")}<InfoIcon id="value.cycles" /></span>
          <span className="flex items-center justify-end gap-1.5">{t("dash.delta")}<InfoIcon id="value.cell_delta" /></span>
          <span className="flex items-center gap-1.5 whitespace-nowrap">
            {t("dash.strip")}<InfoIcon id="value.cell_strip" />
            {Number.isFinite(center) && <span className="text-xs">{t("dash.medianShort", { v: fmt(center, 3, "V") })}</span>}
          </span>
        </div>
        <div className="space-y-6">
          {groups.map((g, gi) => {
            const offset = groups.slice(0, gi).reduce((n, x) => n + x.packs.length, 0);
            const entries = g.packs.map((a) => packs[a]).filter(Boolean);
            return (
              <div key={g.name + g.packs.join()}>
                {g.name && <div className="mb-2 px-1"><GroupSummary name={g.name} agg={aggregate(entries)} /></div>}
                <div className="overflow-hidden rounded-md border border-line bg-surface">
                  {blocks(entries, partner).map((b, bi) => b.pair ? (
                    <PairBlock key={b.pair.plus} pair={b.pair} check={checks.get(b.pair.plus)}>
                      {b.rows.map((p, i) => <RackRow key={p.address} p={p} index={offset + bi + i} center={center} multi={multi} onOpen={() => onOpen(p.address)} />)}
                    </PairBlock>
                  ) : <RackRow key={b.rows[0].address} p={b.rows[0]} index={offset + bi} center={center} multi={multi} onOpen={() => onOpen(b.rows[0].address)} />)}
                </div>
              </div>
            );
          })}
        </div>
      </div>
    </div>
  );
}

/** Rows of a group, with the two packs of a pair (both in this group) kept together: plus pack first. */
function blocks(entries: Viewed[], partner: Map<number, Pair>): { pair?: Pair; rows: Viewed[] }[] {
  const byAddr = new Map(entries.map((p) => [p.address, p]));
  const done = new Set<number>();
  const out: { pair?: Pair; rows: Viewed[] }[] = [];
  for (const p of entries) {
    if (done.has(p.address)) continue;
    const pair = partner.get(p.address);
    if (pair && byAddr.has(pair.plus) && byAddr.has(pair.minus)) {
      out.push({ pair, rows: [byAddr.get(pair.plus)!, byAddr.get(pair.minus)!] });
      done.add(pair.plus); done.add(pair.minus);
    } else {
      out.push({ rows: [p] });
      done.add(p.address);
    }
  }
  return out;
}

const TREND_EVERY_MS = 20_000;
const TREND_KEEP_MS = 6 * 3_600_000;

/**
 * Pair check on the means of time-paired answers over the last minute (pairs.ts pairedMeans), with hysteresis against
 * the last result. A polling round over many packs takes ~10 s and the inverter's current swings by a few amperes
 * between rounds, so single readings made the notes flicker. Only answers read at most MATCH_MS apart are paired (the
 * poll order puts a pair's packs one after the other); a load step within that time can still show as a split. A pair
 * without PAIRED_MIN paired answers gets no check. The answers, the last result and the trends live outside the view
 * (livePairs.ts).
 */
function usePairChecks(pairs: Pair[], packs: Record<number, PackEntry>): PairCheck[] {
  const now = windowNow();
  const id = (p: Pair) => `${p.plus}-${p.minus}`;
  // per pack (each in one pair at most) its mean over the pair's paired answers in the window, as of now
  const means = new Map<number, { i: number; u: number }>();
  for (const p of pairs) {
    const m = pairedMeans(live.samples.get(p.plus) ?? [], live.samples.get(p.minus) ?? [], now, PAIR_WINDOW_MS);
    if (m) { means.set(p.plus, { i: m.a, u: m.ua }); means.set(p.minus, { i: m.b, u: m.ub }); }
  }
  // hysteresis and trend step only when new data arrived or answers left the window (the means changed), so re-renders
  // alone do not move them
  const key = Object.values(packs).map((p) => p.updated).join() + JSON.stringify(pairs) + JSON.stringify([...means]);
  if (key !== live.seen) {
    live.seen = key;
    // a removed pair takes its trend along (a pair set up again later starts fresh)
    const ids = new Set(pairs.map(id));
    for (const k of [...live.trend.keys()]) if (!ids.has(k)) live.trend.delete(k);
    const checks = checkPairs(pairs, (a) => means.get(a)?.i, live.last, (a) => packs[a]?.telemetry?.soc, (a) => means.get(a)?.u);
    live.last = checks.map((c) => {
      if (c.gap === undefined) return c;
      const list = (live.trend.get(id(c.pair)) ?? []).filter((x) => now - x.t <= TREND_KEEP_MS);
      if (!list.length || now - list[list.length - 1].t >= TREND_EVERY_MS) list.push({ t: now, i: c.total / 2, g: c.gap });
      live.trend.set(id(c.pair), list);
      const tr = gapTrend(list);
      // a constant gap is one BMS measuring differently, not a resistance
      return { ...c, trend: tr, gapHigh: c.gapHigh && tr?.kind !== "offset" };
    });
  }
  // a result whose answers left the window (no new data, e.g. a paused poll) is no longer shown
  return live.last.filter((c) => means.has(c.pair.plus) && pairs.some((p) => id(p) === id(c.pair)));
}

/** Two rows joined by a bar on the left, with the pair's total current below. */
function PairBlock({ pair, check, children }: { pair: Pair; check?: PairCheck; children: ReactNode }) {
  const { t } = useTranslation();
  const warn = !!check && (check.lowTotal || check.weak !== undefined || !!check.gapHigh);
  return (
    <div className="relative border-b border-line last:border-b-0 [&>button:last-of-type]:border-b-0">
      <span className={cn("absolute bottom-7 left-1.5 top-3 w-1 rounded-full", warn ? "bg-alarm/60" : "bg-charge/40")} aria-hidden />
      {children}
      <div className={cn("border-t border-line/60 bg-sunken/30 px-4 py-1 pl-9 text-xs", warn ? "text-alarm" : "text-muted")}>
        {t("pairs.footer", { a: no(pair.plus), b: no(pair.minus), sum: check ? fmt(check.total, 1, "A") : "–" })}
        {check?.lowTotal && <>; {t("diag.pairLow")}</>}
        {check?.weak !== undefined && <>; {t("diag.pairWeak", { p: no(check.weak), bridge: check.weak === pair.minus ? "+" : "−" })}</>}
        {check?.equalizing && <span className="text-muted">; {t("pairs.equalizing", { d: fmt(Math.abs(check.equalizing.soc[0] - check.equalizing.soc[1]), 1), a: fmt(check.equalizing.soc[0], 1, "%"), b: fmt(check.equalizing.soc[1], 1, "%") })}</span>}
        {check?.opposite && <span className="text-muted">; {t("pairs.opposite")}</span>}
        {check && !check.judged && !check.opposite && <span className="text-muted/70">; {t("pairs.notJudged", { a: PAIR_MIN_A })}</span>}
        {!check && <span className="text-muted/70">; {t("pairs.noPaired", { n: PAIRED_MIN })}</span>}
        {check?.gap !== undefined && (
          <span className={check.gapHigh ? "text-alarm" : "text-muted"}>
            ; {t(check.gapHigh ? "pairs.gapHigh" : "pairs.gap", { v: fmt(Math.abs(check.gap) * 1000, 0, "mV") })}
            {check.trend?.kind === "offset" && `, ${t("pairs.gapOffset", { max: fmt(offsetMaxMilliohm(check.trend.range), 1) })}`}
            {check.trend?.kind === "resistance" && `, ${t("pairs.gapGrows", { r: fmt(Math.abs(check.trend.milliohm), 1, "mΩ") })}`}
          </span>
        )}
        <InfoIcon id="topic.pairRead" className="ml-1.5 align-[-2px]" />
      </div>
    </div>
  );
}

function RackRow({ p, index, center, multi, onOpen }: { p: Viewed; index: number; center: number; multi: boolean; onOpen: () => void }) {
  const { t } = useTranslation();
  const now = useNow();
  const tm = p.telemetry, st = p.status;
  const cells = tm?.cell_voltages ?? [];
  const delta = cells.length ? (Math.max(...cells) - Math.min(...cells)) * 1000 : null;
  const temps = tm?.cell_temperatures ?? [];
  const state = packState(st?.system_status);
  const alarms = st?.alarms;
  return (
    <button onClick={onOpen} style={{ animationDelay: `${index * 35}ms` }}
      className={cn(ROW, "row-in group w-full border-b border-line px-4 py-3.5 text-left transition-colors last:border-b-0 hover:bg-sunken/50 focus-visible:bg-sunken/50 focus-visible:outline-none")}>
      <span className="flex flex-col gap-1">
        <span className="flex items-center gap-2">
          <span className="font-display text-2xl font-semibold leading-none">{packNo(p.address)}</span>
          <MessagesMark alarms={alarms} compact />
          <BalancingMark mask={st?.balancing} count={cells.length} />
        </span>
        {!st && tm ? <span className="text-xs font-medium text-discharge">{t(p.old.status ? "dash.statusOld" : "dash.statusUnknown")}</span>
          : (alarms?.length || (multi && p.address === 0)) ? (
          <span className="text-xs text-muted">
            {alarms?.length ? <MessagesText alarms={alarms} /> : t("dash.master")}
          </span>
        ) : null}
      </span>
      <span className="flex flex-col gap-1.5">
        <span className="font-medium">{fmt(tm?.soc, 1, "%")}</span>
        <span className="h-1.5 overflow-hidden rounded-full bg-sunken"><span className={cn("block h-full transition-[width,background-color] duration-700", socTone(tm?.soc))} style={{ width: `${tm?.soc ?? 0}%` }} /></span>
      </span>
      <span className="text-right">{fmt(tm?.pack_voltage, 2, "V")}</span>
      <span className="flex flex-col items-end gap-0.5">
        <span className={cn("font-medium", stateTone[state])}>{tm ? fmt(effectiveCurrent(tm), 2, "A") : "–"}</span>
        {st && <span className="text-xs text-muted">{t(`stateShort.${state}`)}</span>}
      </span>
      <span className="text-right">{temps.length ? fmt(Math.max(...temps), 1, "°C") : "–"}</span>
      <span className="text-right">{tm ? tm.cycles : "–"}</span>
      <span className={cn("text-right", delta !== null && delta >= 30 && "font-medium text-high")}>{fmt(delta, 0, "mV")}</span>
      {tm ? <CellStrip cells={cells} center={center} balancing={st?.balancing} />
        : p.old.telemetry ? <span className="text-sm font-medium text-alarm">{t("dash.staleData", { s: Math.max(0, Math.round((now - p.updated) / 1000)) })}</span>
        : <span className="text-sm text-muted">{p.error ? t("dash.noData") : "…"}</span>}
    </button>
  );
}
