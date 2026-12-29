import { useEffect, useState } from "react";
import { useFeed, useSource } from "../source";
import { decideUi, type UiFacts } from "../locks";
import { useTranslation } from "react-i18next";
import { Activity, Scale, ArrowDownFromLine, ArrowLeft, ArrowUpToLine, BatteryMedium, Flame, Gauge, PlugZap, RotateCw, ShieldHalf, Thermometer, ToggleRight, Zap, type LucideIcon } from "lucide-react";
import { api, effectiveCurrent, packState, type Bus, type SerialRead, type SnapshotParams } from "../api";
import { firmwareText, hardStopLine, useProfile } from "../profile";
import { useHardStops } from "../hardStops";
import { packProbeLine, usePackProbes } from "../packProbes";
import { errorText } from "../control";
import { serialText } from "../serial";
import type { PackEntry } from "../store";
import { Button } from "../components/ui/button";
import { Panel } from "../components/ui/card";
import { AlarmList, CellStrip, QUIET, Stat, StateMark, balancedCells, kw, median } from "../components/widgets";
import { LiveIndicator, Tick, useNow } from "../components/live";
import { packFresh } from "../freshness";
import { InfoIcon } from "../help";
import { cn, fmt } from "../lib/utils";
import { useSettings } from "../installData";
import { assignedNow, parseDevices, summary, valuesOf } from "../devices";
import { balancingBlocks, bmsBalancing, bmsWhy, extNow, type BmsBalancing, type PackMode } from "../balancingHint";
import { CellAnalysisPanel } from "./CellAnalysis";
import { useConfirmedIdentity } from "../identity";
import { DatasheetPanel } from "./DatasheetPanel";
import { FullDetectLive } from "../components/FullDetectLive";
import { packFirmware } from "../power";
import { packNo } from "../format";

export function PackDetail({ p, bus, multi, onBack, scope, packs }: { p: PackEntry; bus: Bus | null; multi: boolean; onBack: () => void; scope: string | null; packs: Record<number, PackEntry> }) {
  const { t, i18n } = useTranslation();
  const tm = p.telemetry, st = p.status;
  // kept values stay visible, marked old when the last poll failed or is too old (freshness.ts)
  const now = useNow();
  const fresh = packFresh(p, now);
  const age = (at: number) => Math.max(0, Math.round((now - at) / 1000));
  const tmOld = !!tm && !fresh.telemetry, stOld = !!st && !fresh.status;
  // state, balancing and the strip's balancer marks only from a fresh status; the kept one stays in its faded panels
  const live = fresh.status ? st : null;
  const cells = tm?.cell_voltages ?? [];
  const center = median(cells);
  const hi = Math.max(...cells), lo = Math.min(...cells);
  const sw = st?.switch_state ?? 0;
  const switches: [string, boolean, LucideIcon][] = [["discharge", !!(sw & 1), ArrowDownFromLine], ["charge", !!(sw & 2), ArrowUpToLine], ["limiter", !!(sw & 4), ShieldHalf], ["heater", !!(sw & 8), Flame]];
  const current = tm ? effectiveCurrent(tm) : NaN;
  const balanced = new Set(balancedCells(live?.balancing, cells.length));
  // CAN socket without String 1/2 from the master's profile: this pack can be asked over the binary service on request
  const profile = useProfile();
  const [asked, setAsked] = useState<SerialRead | { error: string } | null>(null);
  useEffect(() => setAsked(null), [p.address, profile?.gen]);
  // the manual binary read is always offered on the CAN socket (also without any proof)
  // over the add-on's feed (MQTT) nothing is asked of the BMS
  const [probing, setProbing] = useState(false);
  const pf: UiFacts = { source: useSource(), chosen: null, bus, profile: !!profile, address: p.address, busy: probing };
  const askable = decideUi("pack.askSerials", pf).visible;
  // a pack's own 64/03 (on the CAN socket not the master: it has its profile)
  const [probes, putProbe] = usePackProbes();
  const probe = probes[p.address];
  const probeAction = decideUi("pack.probe", pf);
  const slaveProbe = probeAction.visible;
  // a failed check is said beside the button, so it does not look like a pack without routes
  const [probeError, setProbeError] = useState<string | null>(null);
  useEffect(() => setProbeError(null), [p.address, profile?.gen]);
  const recheck = () => {
    if (!profile) return;
    setProbing(true); setProbeError(null);
    api.packProbe(p.address, profile.gen).then(putProbe, (e) => setProbeError(errorText(e, t))).finally(() => setProbing(false));
  };
  // a name or serial write's read-back on this connection outranks what discovery read at connecting
  const confirmed = useConfirmedIdentity(p.address);
  const serials = asked && "bms" in asked ? asked
    : confirmed?.battery || confirmed?.bms ? { battery: confirmed.battery ?? p.serials?.battery, bms: confirmed.bms ?? p.serials?.bms } : p.serials;
  const hardStops = useHardStops();
  // the image's own flag: the master's from its profile on the CAN socket, every other pack's (on RS485-1/2 the master's
  // too) from its own proven 64/03; else by behaviour
  const canMaster = p.address === 0 && profile?.bus === "can";
  const own = probe?.state === "proven" ? probe : null;
  const hardFlag = canMaster ? (profile.master.kind === "patched" ? profile.master.hard_stop : null) : own ? own.hard_stop : null;
  // a build that takes the choice from the parameters (EMU1101-EXT Full): its image flags
  const imageFlags = canMaster ? (profile.master.kind === "patched" ? profile.master.caps?.flags : null) : own ? own.flags : null;
  // the full version from 64/03 on this connection: the master's profile, a slave's own proven answer
  const proven = canMaster ? (profile.master.kind === "patched" ? profile.master.listed ?? profile.master.version : null) : own ? own.listed ?? own.version : null;
  const firmware = firmwareText(p.device?.firmware_version, proven);
  // the live diagnosis by this connection's own proof of this pack (a probe of an earlier link never counts)
  const fw = packFirmware(p.address, profile, probe);
  const liveCaps = fw.patch.kind === "none" ? 0 : fw.caps;
  const askBinary = () => api.serialNumbers(p.address, true).then(setAsked, (e) => setAsked({ error: errorText(e, t) }));

  return (
    <div className="view-in mx-auto max-w-7xl space-y-8">
      <Button variant="ghost" size="sm" className="-ml-3" onClick={onBack}><ArrowLeft className="h-4 w-4" />{t("dash.back")}</Button>
      <header className="flex flex-wrap items-end justify-between gap-4">
        <div>
          {/* the state sits next to the name, so it does not shift with the width of the live line */}
          <div className="flex flex-wrap items-center gap-x-5 gap-y-1">
            <h1 className="font-display text-4xl font-semibold tracking-tight">
              {t("dash.pack")} {packNo(p.address)}
              {multi && p.address === 0 && <span className="ml-3 text-2xl font-medium text-muted">{t("dash.master")}</span>}
            </h1>
            <StateMark state={packState(live?.system_status)} large />
          </div>
          <p className="mt-1 text-muted">{[confirmed?.name ?? p.device?.device_name, firmware && `Firmware ${firmware}`, p.device?.can_protocol].filter(Boolean).join(", ")}</p>
          <p className="mt-0.5 flex flex-wrap items-center gap-x-4 text-sm text-muted">
            {(["battery", "bms"] as const).map((k) => {
              const v = serialText(serials?.[k], k, asked && "bms" in asked ? "pack" : bus, p.address === 0, t);
              return <span key={k}>{t(`sn.${k}`)}: <span className="text-ink" title={v.title}>{v.text}</span></span>;
            })}
            <InfoIcon id="topic.buses" />
            {askable && <button className="underline" title={t("sn.askBinaryHint")} onClick={() => void askBinary()}>{t("sn.askBinary")}</button>}
            {asked && "bms" in asked && asked.uart1 === false && <span>{t("sn.noBinary")}</span>}
            {asked && "error" in asked && <span className="text-alarm">{asked.error}</span>}
            {slaveProbe && (
              <span className="flex items-center gap-1">{packProbeLine(probe, t)}<InfoIcon id="topic.firmwareProfile" />
                <button className="underline disabled:opacity-40" disabled={probeAction.locked} onClick={recheck}>{t("probe.recheck")}</button>
                {probeError && <span className="text-alarm">{t("probe.failed", { err: probeError })}</span>}
              </span>
            )}
            <span className="flex items-center gap-1">{hardStopLine(hardFlag, hardFlag === null || hardFlag === undefined ? hardStops[p.address] : undefined, t, i18n.language, imageFlags)}<InfoIcon id="topic.hardStop" /></span>
          </p>
        </div>
        <LiveIndicator updated={p.updated} expected={p.interval} />
      </header>

      {tmOld && <p className="font-medium text-alarm">{t("dash.valuesOld", { s: age(p.updated) })}</p>}
      {stOld && <p className="font-medium text-discharge">{t("dash.statusOldFor", { s: age(p.statusUpdated) })}</p>}
      {!tm ? <p className="text-muted">{t("dash.noData")}</p> : (
        <div className={cn("space-y-8", tmOld && "opacity-60")}>
          <div className="grid grid-cols-2 gap-6 md:grid-cols-3 lg:grid-cols-6">
            <Stat icon={BatteryMedium} label={t("dash.soc")} help="value.soc" value={fmt(tm.soc, 1, "%")} note={`${fmt(tm.remaining_capacity_ah, 1)} / ${fmt(tm.full_capacity_ah, 1, "Ah")}`} />
            <Stat icon={Zap} label={t("dash.voltage")} help="value.pack_voltage" value={fmt(tm.pack_voltage, 2, "V")} note={t("dash.port", { v: fmt(tm.port_voltage, 2, "V") })} />
            <Stat icon={Activity} label={t("dash.current")} help="value.current" value={fmt(current, 3, "A")} />
            <Stat icon={Gauge} label={t("dash.power")} help="value.power" value={kw(current * tm.pack_voltage)} />
            <Stat icon={RotateCw} label={t("dash.cycles")} help="value.cycles" value={String(tm.cycles)} />
            {/* the counter that is currently growing goes first */}
            {packState(live?.system_status) === "discharging" ? (
              <Stat icon={BatteryMedium} label={t("dash.dischargedLabel")} help="value.energy" value={fmt(tm.energy_discharged_kwh, 1, "kWh")}
                note={t("dash.chargedNote", { v: fmt(tm.energy_charged_kwh, 1, "kWh") })} />
            ) : (
              <Stat icon={PlugZap} label={t("dash.charged")} help="value.energy" value={fmt(tm.energy_charged_kwh, 1, "kWh")}
                note={t("dash.dischargedNote", { v: fmt(tm.energy_discharged_kwh, 1, "kWh") })} />
            )}
          </div>

          <Panel className="p-5">
            <div className="mb-4 flex flex-wrap items-baseline justify-between gap-2">
              <h2 className="flex items-center gap-1.5 font-display text-2xl font-semibold">{t("dash.cells")}<InfoIcon id="value.cell_voltages" /></h2>
              <span className="text-sm text-muted">{t("dash.delta")} {fmt((hi - lo) * 1000, 0, "mV")}, {t("dash.stripRefPack", { v: fmt(center, 3, "V") })}</span>
            </div>
            {live ? <BalancingLine cells={cells} mask={live.balancing} mode={modeOf(packState(live.system_status), current)} current={current} pack={p.address} scope={scope}
              sampled={fresh.telemetry ? p.updated : null} />
              : <p className="mb-3 text-sm text-muted">{t("bal.unknown")}</p>}
            <CellStrip cells={cells} center={center} balancing={live?.balancing} height={64} />
            <div className="mt-3 grid" style={{ gridTemplateColumns: `repeat(${cells.length}, minmax(0, 1fr))` }}>
              {cells.map((v, i) => (
                <div key={i} className={cn("rounded text-center leading-tight", balanced.has(i + 1) && "bg-charge/15 ring-1 ring-charge")}>
                  <div className={cn("text-sm font-medium", v - center >= QUIET && "text-high", center - v >= QUIET && "text-low")}><Tick value={v}>{(v * 1000).toFixed(0)}</Tick></div>
                  <div className={cn("text-xs", balanced.has(i + 1) ? "font-medium text-charge" : "text-muted")}>{i + 1}</div>
                </div>
              ))}
            </div>
            <p className="mt-3 text-sm text-muted">mV</p>
          </Panel>

          <div className="grid grid-cols-1 gap-6 lg:grid-cols-3">
            <Panel className="p-5">
              <h2 className="mb-3 flex items-center gap-1.5 font-display text-xl font-semibold"><Thermometer className="h-5 w-5 text-muted" aria-hidden />{t("dash.temp")}<InfoIcon id="value.temperatures" /></h2>
              <dl className="grid grid-cols-[auto_1fr] gap-x-6 gap-y-1.5">
                {tm.cell_temperatures.map((v, i) => <Row key={i} k={`T${i + 1}`} v={<Tick value={v}>{fmt(v, 1, "°C")}</Tick>} />)}
                <Row k={t("dash.ambient")} v={<Tick value={tm.ambient_temperature}>{fmt(tm.ambient_temperature, 1, "°C")}</Tick>} />
                <Row k="MOSFET" v={<Tick value={tm.power_temperature}>{fmt(tm.power_temperature, 1, "°C")}</Tick>} />
              </dl>
            </Panel>
            <Panel className={cn("p-5", stOld && "opacity-60")}>
              <h2 className="mb-3 flex items-center gap-1.5 font-display text-xl font-semibold"><ToggleRight className="h-5 w-5 text-muted" aria-hidden />{t("dash.switches")}<InfoIcon id="status.mosfets" /></h2>
              {!st ? <p className="text-sm text-muted">{t("dash.statusUnknown")}</p> : <dl className="grid grid-cols-[auto_1fr] gap-x-6 gap-y-1.5">
                {switches.map(([k, on, I]) => (
                  <Row key={k} k={<span className="flex items-center gap-2"><I className="h-4 w-4" aria-hidden />{t(`sw.${k}`)}</span>} v={
                    <span className={cn("inline-flex items-center gap-1.5", on ? "text-charge" : "text-muted")}>
                      <span className={cn("h-2 w-2 rounded-full transition-colors", on ? "bg-charge" : "border border-muted")} />{on ? t("sw.on") : t("sw.off")}
                    </span>} />
                ))}
              </dl>}
            </Panel>
            {/* lg: h-0 + min-h-full keeps the list out of the row height; the row follows the other two cards and the list scrolls */}
            <Panel className={cn("flex max-h-96 flex-col p-5 lg:h-0 lg:max-h-none lg:min-h-full", stOld && "opacity-60")}>
              <h2 className="mb-1 flex shrink-0 items-center gap-1.5 font-display text-xl font-semibold">{t("dash.alarms")}<InfoIcon id="topic.alarms" /></h2>
              <div className="-mr-2 min-h-0 flex-1 overflow-y-auto pr-2">
                {st ? <AlarmList alarms={st.alarms} /> : <p className="text-sm text-muted">{t("dash.statusUnknown")}</p>}
              </div>
            </Panel>
          </div>

          {/* the full detection's live values of this pack (its own 64/03 capability bit 5) */}
          <FullDetectLive address={p.address} known={liveCaps} />

          <CellAnalysisPanel pack={p.address} scope={scope} />

          <DatasheetPanel p={p} scope={scope} packs={packs} />
        </div>
      )}
    </div>
  );
}

function Row({ k, v }: { k: React.ReactNode; v: React.ReactNode }) {
  return <><dt className="text-muted">{k}</dt><dd className="text-right font-medium">{v}</dd></>;
}

const modeOf = (state: string, current: number): PackMode =>
  state === "discharging" ? "discharging" : state === "charging" || current > 1 ? "charging" : "idle";

/** the stored parameter blocks of an installation (newest per place), loaded when the pack details open */
function useStoredBlocks(scope: string | null): SnapshotParams[] {
  const [rows, setRows] = useState<SnapshotParams[]>([]);
  useEffect(() => {
    setRows([]);
    if (!scope) return;
    let alive = true;
    api.installationSnapshots(scope).then((r) => { if (alive) setRows(r); }, () => {});
    return () => { alive = false; };
  }, [scope]);
  return rows;
}

/**
 * Whether the pack balances right now and, if not, why: with the pack's stored parameters (8, 62, function switches 6)
 * their values, otherwise the usual ones named. An external balancer assigned to the pack gets its own line, computed
 * from its manual settings. The mask is the fresh status's; a cause from current and cell voltages is added only when
 * that telemetry is fresh too (`sampled`: its time), so two moments are never mixed.
 */
function BalancingLine({ cells, mask, mode, current, pack, scope, sampled }: { cells: number[]; mask: number | undefined; mode: PackMode; current: number; pack: number; scope: string | null; sampled: number | null }) {
  const { t, i18n } = useTranslation();
  const on = balancedCells(mask, cells.length);
  const hi = Math.max(...cells), lo = Math.min(...cells);
  const source = useSource();
  const feed = useFeed();
  const blocks = balancingBlocks(source, useStoredBlocks(scope), feed);
  const bms = bmsBalancing(blocks, pack);
  const { settings } = useSettings(scope);
  const ext = assignedNow(parseDevices(settings.devices), pack);
  const v = fmt(hi, 3, "V"), d = fmt((hi - lo) * 1000, 0, "mV");
  const why = (b: BmsBalancing) => {
    const at = new Date(b.at).toLocaleDateString(i18n.language, { dateStyle: "short" });
    const k = bmsWhy(b, hi, lo, mode);
    return k === "discharging" ? t("bal.whyDischarging")
      : t(`bal.bms.${k}`, { v, d, at, start: fmt(b.start, 3, "V"), spread: fmt(b.spread * 1000, 0, "mV") });
  };
  return (
    <div className="mb-3 flex flex-wrap items-baseline gap-x-3 gap-y-1 text-sm">
      <span className={cn("inline-flex items-center gap-1.5 font-medium", on.length ? "text-charge" : "text-muted")}>
        <Scale className="h-4 w-4" aria-hidden />{on.length ? t("bal.cells", { list: on.join(", "), count: on.length }) : t("bal.off")}
        <InfoIcon id="status.balancing" />
      </span>
      {sampled === null ? <span className="text-muted">{t("bal.causeNeedsFresh")}</span> : <>
      {!on.length && (
        <span className="text-muted">
          {bms ? why(bms) : mode === "discharging" ? t("bal.whyDischarging") : t("bal.whyThresholds", { v, d })}
        </span>
      )}
      <span className="text-xs text-muted">{t("bal.sampled", { at: new Date(sampled).toLocaleTimeString(i18n.language) })}</span>
      </>}
      {ext && sampled !== null && (
        <span className="basis-full text-muted">
          {t(`bal.ext.${extNow(valuesOf(ext), hi, lo, current)}`, { name: ext.name || t("dev.unnamed"), rule: summary(valuesOf(ext), t) })}
        </span>
      )}
    </div>
  );
}
