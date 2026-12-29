import { useEffect, useReducer, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { CircleCheck, Cpu, FolderOpen, TriangleAlert } from "lucide-react";
import { accessHint } from "../access";
import { api, isDemo, linkGeneration, type BenchScan, type Bus, type FirmwareDone, type FirmwareImage, type FlashComparison, type Pending, type SocStoreRead } from "../api";
import { beginRun, clearResult, getRun, postAlive, postEnd, postReread, postRows, readInTurn, runRefused, runStarted, seriesBegin, seriesStop, useRun, waitDone, type PostCheck, type PostState } from "../flashRun";
import { lastConn, lastMqtt, lastWay, planChanged, planKey, planRoute, type ConnectPlan } from "../connCheck";
import { recordingSince, systemCapability } from "../history/target";
import { useFeed, useSource } from "../source";
import { useHistoryStatus } from "./Recording";
import { SocLines } from "../components/RemoteDiagnosis";
import { Button } from "../components/ui/button";
import { Switch } from "../components/PackPicker";
import { useNow } from "../components/live";
import { InfoIcon } from "../help";
import { GuideButton } from "../guides";
import { cn } from "../lib/utils";
import { decideUi, lockProps, type UiAction, type UiFacts } from "../locks";
import { benchMarkerKey, benchPick, customIdentity, NO_RECOVERY, pendingAfterText, recoveryGate, compareLines, confirmationPhrase, recoveryPhrase, flashGateKeys, firmwareNoteKeys, imageLabel, imageWarning, imageWarningIsAlarm, progressFraction, transferSummary } from "../firmware";
import { chargeLine } from "../control";
import { useWriteTexts } from "../components/ParamEdit";
import { errorKey, errorText, hasSlaves, keyParts, packPortOf, portKey, seriesOpen, type PortKind } from "../maint";
import type { Maint } from "../maintStore";
import { KindSelect, PortInput } from "./MaintSetup";
import { EndIdleSeries, PackBusPanel } from "./PackBusPanel";
import { packNo } from "../format";

export function Firmware({ connected, bus, plan, answering, maint, onBack, onUserAction, onEditPorts, onReconnect, onParams }: {
  connected: boolean;
  /** the bus of the monitor connection (the post-flash check never reads while the monitor polls RS485-1/2) */
  bus: Bus | null;
  /** what the sidebar's „Verbinden“ would open now, with its decision (`ConnectPlan`) */
  plan: ConnectPlan | null;
  /** the packs answering the monitor now (the post-flash check names the ones still silent) */
  answering: number[];
  /** the post-flash check's way to Parameters (clock, ways, hard stop) */
  onParams: () => void;
  /** open the installations view, where the ports are edited */
  onEditPorts: () => void;
  maint: Maint;
  onBack: () => void;
  /** the post-flash check's „Wieder verbinden“: the sidebar connects with the installation's settings, only for the
   *  plan shown and confirmed (`key`: `planKey`) */
  onReconnect: (key: string) => void;
  /** an action on the bus starts here or in the panel (the sidebar stops waiting for a busy port) */
  onUserAction: () => void;
}) {
  const { t, i18n } = useTranslation();
  const lang = i18n.language;
  const [ports, setPorts] = useState<string[]>([]);
  // „Platine flashen“: its RS485-1/2 port, independent of any installation; back in this view after a bench run, its
  // port again, so its result is found where it was
  const [benchPort, setBenchPort] = useState<{ kind: PortKind; target: string }>(() => {
    const f = getRun().flashed;
    return (f?.bench && keyParts(f.port)) || { kind: "serial", target: "" };
  });
  const [scan, setScan] = useState<BenchScan | null>(null);
  const [scanning, setScanning] = useState(false);
  // every search starts a new generation: what was read for the earlier one (Group0) no longer counts
  const [searchGen, setSearchGen] = useState(0);
  const [address, setAddress] = useState(0);
  // „Platine flashen“: nothing chosen yet (a search with several answers, or before one)
  const NO_PACK = -1;
  const [path, setPath] = useState<string | null>(null);
  const [image, setImage] = useState<FirmwareImage | null>(null);
  // not remembered: every visit starts with the vendor allowlist only
  const [allowCustom, setAllowCustom] = useState(false);
  // a valid image that needs "allow custom firmware": kept so switching it on takes the same file
  const [pending, setPending] = useState<{ path: string; info: FirmwareImage } | null>(null);
  const [imageError, setImageError] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  // the run's lifecycle lives at app level (`flashRun.ts`): it survives leaving this view
  const run = useRun();
  const { running, progress, done, flashed, closeRefused, inSeries } = run;
  // recovery of a board waiting in its bootloader: the probe's result on the bench port, and the operator's
  // confirmation that exactly one board is on the line
  const [rec, recEvent] = useReducer(recoveryGate, NO_RECOVERY);
  const { probe: recProbe, oneBoard } = rec;
  // the tab of the last run when it is still shown, else the panel with an installation
  const [tab, setTab] = useState<"bus" | "bench">(flashed ? (flashed.bench ? "bench" : "bus") : maint.current ? "bus" : "bench");
  const now = useNow(500);
  // the confirmed series' run id: its grant in the backend
  const seriesRun = useRef<number | null>(null);
  // the last refusal was for a series left open: „Offene Serie beenden“ is offered
  const [orphan, setOrphan] = useState(false);

  const loadPorts = () => { api.listPorts().then(setPorts).catch(() => setPorts([])); };
  useEffect(loadPorts, []);
  // a finished run restarted the board: the bench search no longer holds
  useEffect(() => { if (run.last) setScan(null); }, [run.last?.id]); // eslint-disable-line react-hooks/exhaustive-deps

  const inst = maint.current;
  // the RS485-1/2 port of the installation as its endpoint key (the pack bus panel)
  const port = inst ? packPortOf(inst) ?? "" : "";
  const bPort = benchPort.target.trim() ? portKey(benchPort.kind, benchPort.target.trim()) : "";
  // a search belongs to the port it ran on
  useEffect(() => { setScan(null); setError(null); recEvent({ kind: "port" }); }, [bPort]);
  // another image: „only this board“ is confirmed again for it
  useEffect(() => { recEvent({ kind: "image" }); }, [image?.sha256]);
  // a search or a bootloader probe holds the port
  const busy = scanning || recProbe === "probing";
  // what may be done now (`locks.ts`)
  const fw: UiFacts = { source: null, chosen: inst?.id ?? null, flashRunning: running || inSeries, busy, image: !!image, port: !!bPort };
  const may = (a: UiAction, more: Partial<UiFacts> = {}) => lockProps(decideUi(a, { ...fw, ...more }), t);
  const inputsLocked = decideUi("firmware.inputs", fw).locked;
  const phrase = confirmationPhrase(address, image?.custom);
  // the RS485-1/2 tab: the notes on the image's Group0 are about the installation's master (pack 0), never the board
  // chosen on „Platine flashen“
  const busAddress = 0;
  const owner = inst && bPort && bPort === port ? inst : null;

  const chooseImage = async () => {
    setError(null); setImageError(null); setPending(null);
    const { open } = await import("@tauri-apps/plugin-dialog");
    const picked = await open({ multiple: false, filters: [{ name: "EMU1101 firmware", extensions: ["ehex"] }] });
    if (typeof picked !== "string") return;
    setImage(null); setPath(null);
    try { setImage(await api.firmwareCheckImage(picked, allowCustom, lang)); setPath(picked); }
    catch (e) {
      // refused only because it is not an allowlisted original? then say so here and keep the file
      if (!allowCustom) {
        try { setPending({ path: picked, info: await api.firmwareCheckImage(picked, true, lang) }); return; } catch { /* a real format error: show the first one */ }
      }
      setImageError(errorText(e, t));
    }
  };

  const toggleCustom = (v: boolean) => {
    setAllowCustom(v);
    if (v && pending) { setImage(pending.info); setPath(pending.path); setPending(null); }
    if (!v) setPending(null);
    // switching off must not leave a custom image selected
    if (!v && image?.custom) { setImage(null); setPath(null); }
  };

  /** Start a flash (panel or board): refusals are thrown back as the backend sent them. `installation`: the panel's,
   *  null for „Platine flashen“ (`expected`: the String 2 the search showed). `series`: a pack of the confirmed series
   *  (its list and the phrase typed for it, and `begun`: told this begin's token before the start is sent, so the
   *  series waits for exactly this run's end). */
  const startFlash = async (p: string, a: number, from: string | null, installation: string | null, expected: string | null, series?: { run: number; listed: number[]; phrase: string; begun: (token: number) => void }) => {
    if (!path || !image) { if (series) throw new Error("no image"); return; }
    // the backend stops the monitor when it must and says so (`monitor-stopped`): a refused start leaves it running
    onUserAction();
    // what runs is set before the start is sent: an end event that comes before the start's answer finds it; the
    // answer and a refusal name this begin, so a late one never lands on a later run
    setError(null);
    const token = beginRun({ address: a, image, checked: from, bench: installation === null, installation, port: p });
    series?.begun(token);
    try {
      const r = series
        ? await api.firmwareStart(p, a, path, allowCustom, image.sha256, series.phrase, lang, installation, expected, { run: series.run, listed: series.listed })
        : await api.firmwareStart(p, a, path, allowCustom, image.sha256, confirmationPhrase(a, image.custom), lang, installation, expected);
      runStarted(token, r);
      // the pending record is written now
      void maint.loadLists();
    } catch (e) {
      runRefused(token);
      throw e;
    }
  };

  // the flash series of the pack bus panel: confirmed once in the backend, then each pack through `startFlash`
  const series = inst && path && image ? {
    begin: async (addresses: number[], phrase: string, scanId: number) => {
      // held from the request on: nothing else starts while the backend confirms; undone by `seriesEnd`
      seriesBegin();
      const r = await api.firmwareSeriesBegin(port, inst.id, addresses, scanId, path, allowCustom, image.sha256, phrase, lang);
      seriesRun.current = r.run;
      return r.order;
    },
    flash: (a: number, from: string | null, listed: number[], phrase: string) => new Promise<FirmwareDone>((resolve, reject) => {
      const id = seriesRun.current;
      if (id === null) { reject(new Error("no series")); return; }
      // the end event of this begin's run is taken at app level (`flashRun.ts`), also if this view went away meanwhile
      startFlash(port, a, from, inst.id, null, { run: id, listed, phrase, begun: (token) => { void waitDone(token).then(resolve); } }).catch(reject);
    }),
  } : null;
  // after the series in any case (done, stopped, cancelled, a refused begin); never during a flash
  const seriesEnd = () => {
    seriesStop();
    const id = seriesRun.current;
    seriesRun.current = null;
    if (id !== null) void api.firmwareSeriesEnd(id);
  };
  // the view goes away: its series' grant goes with it (single flashes wait while one is open)
  useEffect(() => () => { if (seriesRun.current !== null) void api.firmwareSeriesEnd(seriesRun.current); }, []);

  const search = async () => {
    // no pack is chosen until this search found exactly one or the user picks one of its results
    onUserAction(); setScanning(true); setError(null); setScan(null); setSearchGen((g) => g + 1); setAddress(NO_PACK);
    // a search ends an earlier bootloader probe and its „only this board“: recovery needs a fresh probe after it
    recEvent({ kind: "search" });
    try {
      const r = await api.benchScan(bPort);
      setScan(r);
      const one = benchPick(r.packs);
      // a cancelled search may have stopped after the first board: no choice is made for the user then
      if (one !== null && !r.cancelled) setAddress(one);
      void maint.loadLists();
    } catch (e) { const k = errorKey(e); setError(t(k.key, k.params)); }
    finally { setScanning(false); }
  };

  const chosen = scan?.packs.find((p) => p.address === address) ?? null;
  const benchFlash = async () => {
    if (!chosen) return;
    setOrphan(false);
    try { await startFlash(bPort, chosen.address, chosen.info.firmware_version, null, chosen.serial); }
    catch (e) { const k = errorKey(e); setError(t(k.key, k.params)); setOrphan(seriesOpen(e)); }
  };
  const markerKey = benchMarkerKey(chosen, image);

  const probeBootloader = async () => {
    // a probe ends an earlier search: its boards and choice no longer count
    onUserAction(); recEvent({ kind: "probing" }); setError(null); setScan(null); setAddress(NO_PACK); setSearchGen((g) => g + 1);
    try { await api.firmwareRecoveryProbe(bPort, lang); recEvent({ kind: "probed", result: "ok" }); }
    catch (e) { const k = errorKey(e); recEvent({ kind: "probed", result: t(k.key, k.params) }); }
  };

  const recover = async () => {
    if (!path || !image || recProbe !== "ok" || !oneBoard) return;
    onUserAction();
    // no address: the bootloader has none (`pendingAfterText`)
    setError(null); setOrphan(false);
    const token = beginRun({ address: 0, image, checked: null, bench: true, recovery: true, installation: null, port: bPort });
    try {
      const attempt = await api.firmwareRecoveryStart(bPort, path, allowCustom, image.sha256, recoveryPhrase(image.custom), lang);
      runStarted(token, { bank: "none", attempt });
      recEvent({ kind: "started" });
    } catch (e) {
      runRefused(token);
      const k = errorKey(e); setError(t(k.key, k.params)); setOrphan(seriesOpen(e));
    }
  };

  const reset = () => { clearResult(); setError(null); };
  // a result belongs to the tab, installation and port it ran on: another installation shows nothing of it; the bench's
  // stays on its tab, labelled with its port when the form now names another one
  const resultHere = !!flashed && (flashed.bench ? tab === "bench" : tab === "bus" && flashed.installation === (inst?.id ?? null) && flashed.port === port);
  const resultPort = flashed?.bench && flashed.port !== bPort ? keyParts(flashed.port)?.target ?? flashed.port : null;
  const summary = done?.ok ? transferSummary(done, flashed?.image ?? null, flashed?.checked ?? null, t, flashed?.recovery ? "recovery" : flashed?.bench ? "bench" : "bus") : null;

  if (isDemo) return <div className="view-in mx-auto max-w-7xl space-y-3"><h1 className="flex items-center gap-2 font-display text-4xl font-semibold tracking-tight"><Cpu className="h-8 w-8" strokeWidth={1.75} aria-hidden />{t("fw.title")}</h1><p className="text-muted">{t("fw.demo")}</p></div>;

  const noteKeys = firmwareNoteKeys(tab === "bus" ? `bus|${port}|${busAddress}` : `bench|${searchGen}|${bPort}|${address}|${chosen?.serial ?? ""}`);
  const imagePicker = (
    <div className="space-y-2">
      <div className="flex flex-wrap items-center gap-4">
        <Button variant="secondary" size="sm" {...may("firmware.inputs")} onClick={chooseImage}>{t("fw.chooseImage")}</Button>
        {/* like every other input: fixed while a flash (or a check) runs */}
        <label className={cn("flex items-center gap-2 text-sm text-muted", inputsLocked && "opacity-60")}><Switch checked={allowCustom} onChange={toggleCustom} disabled={inputsLocked} />{t("fw.allowCustom")}</label>
      </div>
      {image && <div className="text-sm"><p>{t("fw.imageInfo", { release: imageLabel(image, t, true), blocks: image.blocks, bytes: image.bytes })}</p><p className="break-all text-muted">{t("fw.sha", { sha: image.sha256 })}</p></div>}
      {image && imageWarning(image) && (imageWarningIsAlarm(image)
        ? <p className="flex gap-2 rounded-md border border-alarm p-3 text-sm text-alarm"><TriangleAlert className="mt-0.5 h-4 w-4 shrink-0" />{t(imageWarning(image)!)}</p>
        : <p className="flex gap-2 rounded-md border border-discharge p-3 text-sm"><TriangleAlert className="mt-0.5 h-4 w-4 shrink-0 text-discharge" />{t(imageWarning(image)!)}</p>)}
      {/* the same colour before and after „Eigene Firmware zulassen“: orange for a known maintenance build, red for an unknown checksum */}
      {pending && (imageWarningIsAlarm(pending.info)
        ? <p className="flex gap-2 rounded-md border border-alarm p-3 text-sm text-alarm"><TriangleAlert className="mt-0.5 h-4 w-4 shrink-0" />{t("fw.needsCustom", { release: imageLabel(pending.info, t, true) })}</p>
        : <p className="flex gap-2 rounded-md border border-discharge p-3 text-sm"><TriangleAlert className="mt-0.5 h-4 w-4 shrink-0 text-discharge" />{t("fw.needsCustom", { release: imageLabel(pending.info, t, true) })}</p>)}
      {imageError && <p className="text-sm text-alarm">{imageError}</p>}
      {/* bound to the port and board it reads: another one starts without a fresh value */}
      {image?.kind === "maintenance" && (tab === "bus" || chosen) && <PatchImageNotes key={noteKeys.patch} inst={tab === "bus" ? inst?.id ?? null : null} port={tab === "bus" ? port : bPort} address={tab === "bus" ? busAddress : address} release={image.release} powerRtc={!!image.power_rtc} packCutoff={!!image.pack_cutoff} positive={!!image.positive} locked={inputsLocked}
        latent={tab === "bus" && !!inst && maint.alerts.markers.some((m) => m.installation === inst.id && m.latent)} />}
      {/* the bench target; on the pack bus each pack row reads its own (`PackBusPanel`) */}
      {image && tab === "bench" && chosen && <FlashSocNote key={noteKeys.soc} port={bPort} address={address} locked={inputsLocked} />}
    </div>
  );

  return (
    <div className="view-in mx-auto max-w-7xl space-y-6">
      <header className="space-y-2">
        <h1 className="flex items-center gap-2 font-display text-4xl font-semibold tracking-tight">
          <Cpu className="h-8 w-8" strokeWidth={1.75} aria-hidden />{t("fw.title")}<InfoIcon id="topic.firmware" /><GuideButton place="firmware" />
        </h1>
        <p className="mt-1 max-w-3xl text-muted">{t("fw.intro")}</p>
        {connected && <p className="text-sm text-discharge">{t("fw.monitorWillStop")}</p>}
      </header>

      {/* two ways to flash, one image: the pack bus panel (live status, packs) or one pack by hand */}
      <div className="flex rounded-md bg-sunken p-0.5 text-sm" role="group">
        {(["bus", "bench"] as const).map((k) => (
          <button key={k} aria-pressed={tab === k} {...may("firmware.tab")} onClick={() => setTab(k)}
            className={cn("flex-1 rounded px-2 py-1 disabled:opacity-50", tab === k ? "bg-surface text-ink shadow-sm" : "text-muted hover:text-ink")}>{t(`fw.tab.${k}`)}</button>
        ))}
      </div>

      {tab === "bus" && <PackBusPanel maint={maint} port={port} ports={ports} onEditPorts={onEditPorts} imagePicker={imagePicker} image={image}
        running={running} onUserAction={onUserAction} series={series} onSeriesEnd={seriesEnd} imagePath={path}
        onFlash={(a, from) => inst ? startFlash(port, a, from, inst.id, null) : Promise.resolve()} onMaster={() => {}} />}

      {/* one board without an installation: any RS485-1/2 port, a search with String 2 and, where the build shows it
          there, the marker; the same flash checks in the backend */}
      {tab === "bench" && <section className="space-y-3 rounded-md border border-line p-4">
        <p className="text-sm text-muted">{t("fw.bench.hint")}</p>
        <div className="flex flex-wrap items-center gap-x-5 gap-y-2 text-sm">
          <span className="flex flex-wrap items-center gap-2 text-muted">{t("fw.bench.port")}
            <KindSelect value={benchPort.kind} disabled={inputsLocked} onChange={(k) => setBenchPort({ kind: k, target: "" })} label={t("maint.setup.rs485Kind")} />
            <PortInput kind={benchPort.kind} value={benchPort.target} ports={ports} onRefresh={loadPorts} onChange={(v) => setBenchPort({ kind: benchPort.kind, target: v })} label={t("fw.bench.port")} disabled={inputsLocked} />
          </span>
        </div>
        {owner && <p className="text-sm text-discharge">{t("fw.bench.useBus", { name: owner.name })}</p>}
        {imagePicker}
        <div className="flex flex-wrap items-center gap-2">
          <Button variant="secondary" {...may("firmware.benchSearch")} onClick={() => void search()}>{scanning ? t("fw.bench.searching") : t("fw.bench.search")}</Button>
          {scanning && <Button variant="ghost" size="sm" onClick={() => void api.maintScanCancel()}>{t("maint.packs.cancel")}</Button>}
        </div>
        {scan && scan.traffic > 0 && <p className="text-sm text-discharge">{t("fw.bench.traffic", { bytes: scan.traffic })}</p>}
        {scan && scan.traffic === 0 && scan.packs.length === 0 && <p className="text-sm text-muted">{t("fw.bench.none")}</p>}
        {scan?.cancelled && <p className="text-sm text-muted">{t("maint.packs.cancelled")}</p>}
        {scan && scan.packs.length > 1 && <p className="flex gap-2 text-sm text-discharge"><TriangleAlert className="mt-0.5 h-4 w-4 shrink-0" />{t("fw.bench.several")}</p>}
        {scan && scan.packs.length > 0 && (
          <div className="space-y-1 text-sm" role="radiogroup">
            {scan.packs.map((p) => (
              <label key={p.address} className="flex items-center gap-2">
                <input type="radio" name="bench-pack" checked={address === p.address} disabled={inputsLocked} onChange={() => setAddress(p.address)} />
                <span className="font-medium">{t("maint.packs.pack", { address: packNo(p.address) })}</span>
                <span className="text-muted">{p.info.device_name} · {p.info.firmware_version} · {p.serial ? t("fw.bench.serial", { serial: p.serial }) : t("fw.bench.noSerial")}
                  {p.version && ` · ${p.version}`}{p.marker && ` · ${t(`fw.bench.marker.${p.marker}`)}`}</span>
              </label>
            ))}
          </div>
        )}
        {markerKey && <p className={cn("text-sm", markerKey === "fw.bench.markerOn" ? "text-ink" : "text-muted")}>{t(markerKey)}</p>}
        {chosen && image && <p className="font-medium">{t("fw.summary", { address: packNo(chosen.address), from: chosen.info.firmware_version, to: imageLabel(image, t) })}</p>}
        {/* a custom image at the action: its file, a short digest and the port */}
        {chosen && customIdentity(image, path) && <p className="text-sm text-alarm">{t("fw.consent", { ...customIdentity(image, path)!, port: benchPort.target })}</p>}
        <p className="text-sm text-alarm">{t("fw.risks")}</p>
        {benchPort.kind === "tcp" && <p className="text-sm text-discharge">{t("fw.tcpUntested")}</p>}
        <Button variant="primary" disabled={decideUi("firmware.benchFlash", { ...fw, target: !!chosen }).locked} title={phrase} onClick={() => void benchFlash()}>{chosen ? t("fw.bench.flash", { address: packNo(chosen.address) }) : t("fw.bench.flashPick")}</Button>
        {error && <p className="text-sm text-alarm">{error}</p>}
        {orphan && <EndIdleSeries busy={busy} running={running || inSeries} onEnded={() => { setOrphan(false); setError(null); }} />}
        {/* a board whose application is gone answers no search: its bootloader may still wait on the line */}
        <details className="rounded-md border border-line p-3 text-sm" open={recProbe !== null || (scan !== null && scan.packs.length === 0)}>
          <summary className="cursor-pointer font-medium">{t("fw.rec.title")}</summary>
          <div className="mt-2 space-y-2">
            <p className="text-muted">{t("fw.rec.hint")}</p>
            <Button variant="secondary" size="sm" {...may("firmware.recoverProbe")} onClick={() => void probeBootloader()}>
              {recProbe === "probing" ? t("fw.rec.probing") : t("fw.rec.probe")}</Button>
            {recProbe && recProbe !== "probing" && recProbe !== "ok" && <p className="text-alarm">{recProbe}</p>}
            {recProbe === "ok" && (
              <>
                <p>{t("fw.rec.found")}</p>
                <label className="flex items-start gap-2"><input type="checkbox" className="mt-1" checked={oneBoard} disabled={inputsLocked} onChange={(e) => recEvent({ kind: "oneBoard", on: e.target.checked })} />{t("fw.rec.oneBoard")}</label>
                {/* a custom image at the action: its file, a short digest and the port, as at a flash */}
                {customIdentity(image, path) && <p className="text-alarm">{t("fw.consent", { ...customIdentity(image, path)!, port: benchPort.target })}</p>}
                <Button variant="primary" size="sm" disabled={decideUi("firmware.recover", { ...fw, target: oneBoard }).locked} title={recoveryPhrase(image?.custom)} onClick={() => void recover()}>{t("fw.rec.start")}</Button>
                {!image && <p className="text-muted">{t("fw.rec.needImage")}</p>}
              </>
            )}
          </div>
        </details>
      </section>}

      {/* progress and result below the tab that started the flash, for its installation and port only */}
      {(running || (done && resultHere)) && (
        <section className="space-y-3 border-t border-line pt-5">
          <h2 className="font-display text-lg font-semibold">{flashed?.recovery ? t("fw.rec.runTitle") : flashed ? t("fw.runTitle", { address: packNo(flashed.address) }) : t("fw.s5")}</h2>
          {resultPort && <p className="text-sm text-muted">{t("fw.resultAt", { port: resultPort })}</p>}
          {flashed && flashed.bank !== "none" && <p className="text-sm text-muted">{t(`maint.bank.flash.${flashed.bank}`)}</p>}
          {flashed?.marker === "unchecked" && (!flashed.bench || flashed.address === 0) && <p className="text-sm text-discharge">{t(flashed.bench ? "fw.bench.markerUnchecked" : "fw.markerUnchecked")}</p>}
          {/* nothing readable now, but the marker was last seen on: a maintenance image then starts halted */}
          {flashed?.marker === "unchecked-on" && <p className="text-sm text-discharge">{t("fw.markerUncheckedOn")}</p>}
          {flashed?.marker === "released" && <p className="text-sm text-muted">{t("fw.bench.markerReleased")}</p>}
          {flashed?.marker === "latent" && <p className="text-sm text-alarm">{t("fw.markerLatent")}</p>}
          {running && (
            <>
              <p>{progress ? t(`fw.stage.${progress.stage}`, { n: (progress.block ?? 0) + 1, total: progress.total ?? 0 }) : t("fw.stage.preflight")}</p>
              <div className="h-2 overflow-hidden rounded bg-sunken"><div className="h-full bg-charge transition-all" style={{ width: `${progressFraction(progress) * 100}%` }} /></div>
              <p className="text-sm text-muted">{t("fw.elapsed", { s: Math.round((now - run.startedAt) / 1000) })}</p>
              {closeRefused && <p className="text-sm text-discharge">{t("fw.busy")}</p>}
            </>
          )}
          {done && (
            <div className="space-y-2">
              {summary ? (
                <>
                  <p className={cn("flex items-center gap-2 font-medium", toneClass[summary.tone])}>
                    {summary.tone === "ok" ? <CircleCheck className="h-5 w-5" /> : <TriangleAlert className="h-5 w-5" />}{summary.text}</p>
                  {summary.detail && <p className="text-sm text-muted">{summary.detail}</p>}
                </>
              ) : (
                <>
                  <p className="flex items-center gap-2 font-medium text-alarm"><TriangleAlert className="h-5 w-5" />{t("fw.failTitle")}</p>
                  <p className="text-sm">{done.error && errorText(done.error, t)}</p>
                  {done.stage && <p className="text-sm text-muted">{t("fw.failStage", { stage: t(`fw.stage.${done.stage}`, { n: (progress?.block ?? 0) + 1, total: progress?.total ?? 0 }) })}</p>}
                  <p className={cn("text-sm", done.written ? "text-alarm" : "text-muted")}>{done.stage === "post_check" ? t("fw.failPostCheck") : done.written ? t("fw.failAfter") : done.recovery ? t("fw.rec.failBefore") : t("fw.failBefore")}</p>
                </>
              )}
              {/* the image this run flashed, not the one chosen since */}
              {done.comparison && <FlashCompare c={done.comparison} image={flashed?.image ?? null} />}
              {/* a recovery names a pack only once its application answered at an address */}
              {done.pending && flashed && <p className="text-sm text-alarm">{done.ok && done.evidence?.error ? t("fw.pendingStore") : pendingAfterText(done, flashed, t)}</p>}
              {done.log_error && <p className="text-sm text-alarm">{t("fw.logError", { err: done.log_error })}</p>}
              {done.evidence?.ambiguous && <p className="text-sm text-discharge">{t("fw.evidenceAmbiguous")}</p>}
              {done.evidence?.error && <p className="text-sm text-alarm">{t("fw.evidenceError", { err: done.evidence.error })}</p>}
              <p className="break-all text-sm text-muted">{t("fw.log")}: {done.log}</p>
              <div className="flex gap-2">
                <Button variant="ghost" size="sm" onClick={() => api.revealFirmwareLogs(done.log)}><FolderOpen className="h-4 w-4" />{t("fw.showLog")}</Button>
                <Button variant="secondary" size="sm" onClick={reset}>{t("fw.again")}</Button>
                <Button variant={tab === "bus" && run.post ? "ghost" : "primary"} size="sm" {...may("app.navigate", { portHeld: inSeries })} onClick={onBack}>{t("fw.back")}</Button>
              </div>
            </div>
          )}
        </section>
      )}

      {/* after the panel's flashes: check every address, give the bus back, reconnect (kept across views) */}
      {tab === "bus" && inst && run.post && run.post.installation === inst.id && run.post.port === port && !running && !inSeries && (
        <PostFlashCheck post={run.post} pending={maint.alerts.pending} connected={connected} bus={bus} plan={plan} answering={answering}
          onUserAction={onUserAction} onReconnect={onReconnect} onParams={onParams} />
      )}
    </div>
  );
}

const toneClass = { ok: "text-ok", warn: "text-discharge", alarm: "text-alarm", muted: "text-muted" } as const;
const postTone: Record<PostState, string> = { verified: "text-ok", changed: "text-alarm", failed: "text-alarm", pending: "text-alarm", unconfirmed: "text-discharge", untouched: "text-muted" };

/** „Nachkontrolle“ after the panel's flashes, resumable (`flashRun.ts`): each address with its result and the state its
 *  flash started from, reads on the quiet bus compared with that state (identity and version of its own image checked
 *  again), then the way back to a polling, monitored bank and what it does not check itself. Reads only; a read never
 *  stops a monitor, and reads still running end with the check, a new connection or leaving the view. */
function PostFlashCheck({ post, pending, connected, bus, plan, answering, onUserAction, onReconnect, onParams }: {
  post: PostCheck; pending: Pending[]; connected: boolean; bus: Bus | null; plan: ConnectPlan | null; answering: number[];
  onUserAction: () => void; onReconnect: (key: string) => void; onParams: () => void;
}) {
  const { t, i18n } = useTranslation();
  const [reading, setReading] = useState<number | null>(null);
  const [open, setOpen] = useState<number | null>(null);
  const waitAt = (a: number) => pending.find((p) => p.endpoint === post.port && p.pack === a);
  const rows = postRows(post, (a) => !!waitAt(a));
  // reads stop once the view went away: a fresh token on every setup, ended by its cleanup (StrictMode runs both once
  // more, so a token set only at first render would stay ended)
  const alive = useRef({ on: false });
  useEffect(() => { const tok = { on: true }; alive.current = tok; return () => { tok.on = false; }; }, []);
  // the read decision with the facts as they are now: „Alle lesen“ asks it before every address, like its button
  const facts: UiFacts = { source: null, chosen: post.installation, busy: reading !== null, port: !!post.port, connected, bus };
  const factsNow = useRef(facts); factsNow.current = facts;
  const locked = decideUi("firmware.postRead", facts);
  const read = async (a: number, attempt: number | null) => {
    const id = post.id, tok = alive.current;
    setReading(a);
    try {
      const r = await api.firmwareRecheck(post.installation, post.port, a, attempt);
      // a failed listen is said as such, not as traffic; the answer is for the attempt the read was sent for
      postReread(id, a, attempt, { ...r, version: r.info?.firmware_version ?? null, error: r.bus === "error" ? t("fw.post.busError", { err: r.error ?? "?" }) : r.error });
    } catch (e) { const k = errorKey(e); postReread(id, a, attempt, { error: t(k.key, k.params) }); }
    finally { if (tok.on) setReading(null); }
  };
  // stops when the view goes, the check ends, the reads are locked (as the button) or the connection changed since
  const readAll = async () => {
    onUserAction();
    const id = post.id, tok = alive.current;
    await readInTurn(rows.map((r) => ({ address: r.address, attempt: r.row?.flash?.attempt ?? null })), {
      alive: () => tok.on && postAlive(id),
      link: () => `${factsNow.current.connected}|${linkGeneration()}`,
      locked: () => decideUi("firmware.postRead", { ...factsNow.current, busy: false }).locked,
    }, read);
  };
  // after reconnecting: the packs of this check that do not answer the monitor
  const missing = connected ? rows.map((r) => r.address).filter((a) => !answering.includes(a)) : [];
  // „Wieder verbinden“: what the sidebar would open, decided as its own button; another port than last time is
  // confirmed first
  const [confirmedKey, setConfirmedKey] = useState<string | null>(null);
  const changed = plan ? planChanged(plan, lastConn(post.installation), lastWay(post.installation), t, lastMqtt(post.installation)) : null;
  // the confirmation and the connect it sends belong to exactly this plan: any change asks again
  const key = plan ? planKey(plan) : "";
  const confirmed = confirmedKey === key;
  useEffect(() => { setConfirmedKey(null); }, [key]);
  const again = plan ? decideUi("firmware.reconnect", { ...plan.facts, subject: post.installation, targetChanged: !!changed, confirmed }) : null;
  // the recording since this connection began, from the recorder itself (its first row stays when leaving the view)
  const history = useHistoryStatus();
  const rec = recordingSince(connected ? history.current : history.status, post.installation, connected, systemCapability(useSource(), bus ?? "pack", useFeed()?.bus));
  const end = () => { postEnd(); void api.firmwarePostEnd(post.installation, post.port).catch(() => {}); };
  return (
    <section className="space-y-3 rounded-md border border-line p-4 text-sm">
      <h2 className="flex items-center gap-1.5 font-display text-lg font-semibold">{t("fw.post.title")}<InfoIcon id="topic.firmware" /><GuideButton place="firmware" /></h2>
      <p className="text-muted">{t("fw.post.step1")}</p>
      <ul className="space-y-1.5">
        {rows.map(({ address: a, state, why, custom, silentNow, notNow, row }) => {
          const wait = waitAt(a);
          const rr = row?.reread;
          return (
            <li key={a} className="space-y-1 rounded-md border border-line p-2">
              <div className="flex flex-wrap items-center gap-3">
                <span className="font-medium">{t("maint.packs.pack", { address: packNo(a) })}</span>
                <span className={postTone[state]}>{t(notNow && state === "verified" ? "fw.post.verifiedAtFlash" : `fw.post.state.${state}`)}</span>
                {rr?.bus === "quiet" && <span className="text-muted">{[rr.version, rr.build, rr.name].filter(Boolean).join(" · ") || t("fw.post.noAnswer")}</span>}
                {rr?.bus === "traffic" && <span className="text-discharge">{t("fw.post.notQuiet")}</span>}
                {rr?.bus === "monitor" && <span className="text-discharge">{t("fw.post.monitor")}</span>}
                {rr?.bus === "error" && <span className="text-alarm">{rr.error}</span>}
                <span className="ml-auto flex gap-2">
                  {row?.comparison && <Button variant="ghost" size="sm" onClick={() => setOpen(open === a ? null : a)}>{t(open === a ? "fw.post.hide" : "fw.post.show")}</Button>}
                  <Button variant="secondary" size="sm" {...lockProps(locked, t)} onClick={() => { onUserAction(); void read(a, row?.flash?.attempt ?? null); }}>{reading === a ? t("rdiag.reading") : t(rr ? "fw.post.again" : "fw.post.read")}</Button>
                </span>
              </div>
              {silentNow && <p className="text-discharge">{t("fw.post.silentNow")}</p>}
              {/* what is still open, each fact on its own */}
              {state === "unconfirmed" && <p className="text-muted">{why.map((w) => t(`fw.post.why.${w}`)).join(" · ")}</p>}
              {/* a read never stores a missing proof: the way that does */}
              {why.includes("evidence") && <p className="text-discharge">{t(row?.flash?.evidenceError || row?.flash?.proof === "failed" ? "fw.post.proofFailed" : "fw.post.proofOpen")}</p>}
              {/* an unknown custom image: any answer counts as its identity, its version is not checked */}
              {custom && state === "verified" && <p className="text-muted">{t("fw.outcome.customChecked")}</p>}
              {row?.mismatch && <p className="text-alarm">{t("fw.reports", { v: row.mismatch })}</p>}
              {row?.flash?.evidenceError && <p className="text-alarm">{t("fw.evidenceError", { err: row.flash.evidenceError })}</p>}
              {/* a pending bootloader record first: the board is not operational until it is settled */}
              {wait && <p className="text-alarm">{t("fw.post.pending", { pack: packNo(a) })}</p>}
              {/* compared under the image this address was flashed with */}
              {open === a && row?.comparison && <FlashCompare c={row.comparison} image={row.flash?.image ?? null} />}
            </li>
          );
        })}
      </ul>
      <Button variant="secondary" size="sm" {...lockProps(locked, t)} onClick={() => void readAll()}>{t("fw.post.readAll")}</Button>
      {/* a single pack has no master to release and no DIP 5–8 to set back: only connect again */}
      <p className="text-muted">{t(hasSlaves(rows.map((r) => r.address), null) ? "fw.post.step2" : "fw.post.step2Single")}</p>
      {!connected && plan && again && (
        <div className="space-y-1.5">
          <p className="text-muted">{t("fw.post.plan", { name: plan.name, way: planRoute(plan, t), packs: plan.packs })}</p>
          {changed && (
            <label className="flex items-start gap-2 text-discharge">
              <input type="checkbox" className="mt-0.5" checked={confirmed} onChange={(e) => setConfirmedKey(e.target.checked ? key : null)} />
              <span>{t("fw.post.planChanged", { last: changed })} {t("fw.post.planConfirm")}</span>
            </label>
          )}
        </div>
      )}
      <div className="flex flex-wrap items-center gap-2">
        {!connected && again?.visible && <Button variant="primary" size="sm" {...lockProps(again, t)} onClick={() => onReconnect(key)}>{t("fw.post.reconnect")}</Button>}
        {connected && <p className={missing.length ? "text-discharge" : "text-ok"}>{missing.length ? t("fw.post.missing", { list: missing.map(packNo).join(", ") }) : t("fw.post.allAnswer")}</p>}
      </div>
      {/* what this check does not read itself: named as not checked, with the way there */}
      <p className="text-muted">{t("fw.post.step3")}</p>
      <ul className="space-y-1 pl-4">
        <li className="flex flex-wrap items-center gap-2 text-muted">{t("fw.post.checkParams")}<Button variant="ghost" size="sm" onClick={onParams}>{t("fw.post.params")}</Button></li>
        <li className={typeof rec === "object" ? "text-ok" : rec === "loading" || rec === "off" ? "text-muted" : "text-discharge"}>
          {typeof rec === "object" ? t("fw.post.recOk", { time: new Date(rec.first).toLocaleTimeString(i18n.language) })
            : t(`fw.post.rec.${rec}`)}
        </li>
      </ul>
      <Button variant="ghost" size="sm" onClick={end}>{t("fw.post.end")}</Button>
    </section>
  );
}

/** The target before and once back (`compareLines`): shown, nothing acts on it. */
function FlashCompare({ c, image }: { c: FlashComparison; image: FirmwareImage | null }) {
  const { t, i18n } = useTranslation();
  const { pname } = useWriteTexts();
  const fmt = (v: number, d: number) => new Intl.NumberFormat(i18n.language, { minimumFractionDigits: d, maximumFractionDigits: d }).format(v);
  return (
    <div className="space-y-1 rounded border border-line p-3 text-sm">
      <p className="font-medium">{t("fw.cmp.title")}</p>
      {compareLines(c, image, t).map((l, i) => (
        <p key={i} className={cn(toneClass[l.tone], l.param !== undefined && "pl-4")}>
          {l.param !== undefined ? `${pname(l.param)}: ` : ""}{t(l.key, l.vars)}
        </p>
      ))}
      {c.charge === null ? <p className="text-muted">{t("fw.cmp.chargeUnchecked")}</p> : (
        <>
          <p className={c.charge ? toneClass.warn : toneClass.muted}>{chargeLine(c.before.charge, c.after.charge, fmt, t)}</p>
          {c.charge && <p className="text-discharge">{t("ctl.charge.hint")}</p>}
        </>
      )}
    </div>
  );
}

/** Before a flash: the target's stored state against its live one (0x64/06, read-capability bits), read on demand on the flash
 *  target itself (its port and address, quiet bus), bound to them by the key above. Only information: a flash restarts the
 *  board, which starts from its stored state; nothing here is a condition for flashing. */
function FlashSocNote({ port, address, locked }: { port: string; address: number; locked: boolean }) {
  const { t } = useTranslation();
  const [read, setRead] = useState<SocStoreRead | null | undefined>(undefined);
  const [reading, setReading] = useState(false);
  const readNow = async () => {
    setReading(true);
    try { setRead(await api.firmwareSocStore(port, address)); } catch { setRead(null); } finally { setReading(false); }
  };
  return (
    <div className="space-y-1 rounded-md border border-line p-3 text-sm">
      <p className="flex items-center gap-1 font-medium">{t("fw.soc.title")}<InfoIcon id="topic.remoteDiagnosis" /></p>
      <div className="flex flex-wrap items-center gap-2">
        <Button variant="ghost" size="sm" disabled={decideUi("firmware.readTarget", { source: null, chosen: null, portHeld: locked, busy: reading, port: !!port }).locked} onClick={() => void readNow()}>{reading ? t("rdiag.reading") : t("fw.soc.read")}</Button>
      </div>
      {read === null && <p className="text-muted">{t("fw.soc.unavailable")}</p>}
      {read && <SocLines read={read} />}
      <p className="text-muted">{accessHint(t, "fw.soc.hint")}</p>
    </div>
  );
}

/** Before flashing an image with the patch functions: the update way, and the target's release bits, which the flash
 *  takes over unchanged (a fresh read on the pack bus, else the last stored block with its age, not checked). */
function PatchImageNotes({ inst, port, address, release, powerRtc, packCutoff, positive, locked, latent }: { inst: string | null; port: string; address: number; release: string; powerRtc: boolean; packCutoff: boolean; positive: boolean; locked: boolean; latent: boolean }) {
  const { t, i18n } = useTranslation();
  const [fresh, setFresh] = useState<number | null | undefined>(undefined);
  const [snap, setSnap] = useState<{ g0: number; at: number } | null>(null);
  const [reading, setReading] = useState(false);
  useEffect(() => {
    setFresh(undefined); setSnap(null);
    if (!inst) return;
    let alive = true;
    api.installationSnapshots(inst).then((rows) => {
      const r = rows.find((x) => x.address === address && x.parameters);
      if (alive && r?.parameters) setSnap({ g0: r.parameters.function_switches[0], at: r.at });
    }, () => {});
    return () => { alive = false; };
  }, [inst, address]);
  const readNow = async () => {
    setReading(true);
    try { setFresh(await api.firmwareGroup0(port, address)); } catch { setFresh(null); } finally { setReading(false); }
  };
  const g0 = fresh ?? snap?.g0 ?? null;
  const keys = g0 === null ? [] : flashGateKeys(g0, powerRtc, packCutoff, positive);
  return (
    <div className="space-y-1 rounded-md border border-line p-3 text-sm">
      <p className="flex items-center gap-1 font-medium">{t("fw.patch.title", { release })}<InfoIcon id="topic.patchGates" /></p>
      <p className="text-muted">{accessHint(t, "fw.patch.update")}</p>
      {latent && <p className="text-alarm">{t("fw.markerLatent")}</p>}
      {/* the pack chosen above (Pack-Adresse) */}
      <div className="flex flex-wrap items-center gap-2">
        <Button variant="ghost" size="sm" disabled={decideUi("firmware.readTarget", { source: null, chosen: null, portHeld: locked, busy: reading, port: !!port }).locked} onClick={() => void readNow()}>{t("fw.patch.readNow")}</Button>
      </div>
      {fresh !== undefined && fresh !== null && <p>{t("fw.patch.fresh", { value: fresh.toString(16).toUpperCase().padStart(2, "0") })}</p>}
      {fresh === null && <p className="text-muted">{t("fw.patch.unread")}</p>}
      {(fresh === undefined || fresh === null) && snap && (
        <p className="text-discharge">{t("fw.patch.snapshot", { value: snap.g0.toString(16).toUpperCase().padStart(2, "0"), at: new Date(snap.at).toLocaleString(i18n.language, { dateStyle: "short", timeStyle: "short" }) })}</p>
      )}
      {g0 === null && fresh !== undefined && !snap && <p className="text-muted">{t("fw.patch.none")}</p>}
      {keys.map((k) => <p key={k} className={k === "fw.patch.ok" || k === "fw.patch.powerOpen" || k === "fw.patch.cutoffOff" ? "text-ok" : k === "fw.patch.lockKept" ? "text-alarm" : "text-discharge"}>{t(k)}</p>)}
      <p className="text-muted">{t("fw.patch.wayBack")}</p>
    </div>
  );
}
