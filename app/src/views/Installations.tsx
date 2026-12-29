import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Archive, ArchiveRestore, Building2, ChevronDown, ChevronRight, FolderOpen, Merge, Pencil, Plus, Trash2 } from "lucide-react";
import { api, isDemo, type Installation, type InstallationOverview, type MqttSettings, type PlaceView } from "../api";
import { Button } from "../components/ui/button";
import { Panel } from "../components/ui/card";
import { InfoIcon } from "../help";
import { GuideButton } from "../guides";
import { cn } from "../lib/utils";
import { editBroker, packsOf, type PackSel } from "../connCheck";
import { DIP_MAX } from "../access";
import { decideUi, lockProps, type UiFacts, actLocked } from "../locks";
import { useSource } from "../source";
import { errorKey, keyLabel, mergeSuggestion, nameCheck, packIsCanAdapter, packPortOf, storedPort, controlKey } from "../maint";
import type { Maint } from "../maintStore";
import { reloadSettings, useSettings } from "../installData";
import { INVERTERS, useWiring, type Inverter } from "../wiring";
import { useCellDb } from "../cells/store";
import { cellName } from "./CellAssign";
import { DevicesPanel } from "./DevicesPanel";
import { ExportRow, ImportPanel } from "./InstallationTransfer";
import { MaintSetup } from "./MaintSetup";

const input = "h-8 rounded-md border border-line bg-surface px-2 text-sm text-ink outline-none focus:border-charge disabled:opacity-50";
const packNo = (a: number) => String(a).padStart(2, "0");
const fileName = (p: string) => p.split(/[\\/]/).pop() ?? p;

/** The installations: everything the app keeps about a bank belongs to one (recording, boards, cell types, groups and
 *  pairs, diagnosis, devices, parameter states, firmware logs). Rename, merge, archive, delete; per installation its packs. */
export function Installations({ maint, connected, onParameters }: {
  maint: Maint;
  connected: boolean;
  /** open the Parameters view with the stored state of this installation */
  onParameters: (id: string) => void;
}) {
  const { t } = useTranslation();
  const [archived, setArchived] = useState(false);
  const [open, setOpen] = useState<string | null>(maint.installation);
  // another installation chosen (also one created just now): its card opens, so its settings are the ones edited
  useEffect(() => { if (maint.installation) setOpen(maint.installation); }, [maint.installation]);
  const [unassigned, setUnassigned] = useState<string[]>([]);
  useEffect(() => { void maint.loadLists(); api.logsUnassigned().then(setUnassigned).catch(() => setUnassigned([])); }, []); // eslint-disable-line react-hooks/exhaustive-deps
  const nArchived = maint.installations.filter((i) => i.archived).length;
  const list = maint.installations.filter((i) => archived || !i.archived);

  return (
    <div className="view-in mx-auto max-w-7xl space-y-6">
      <header>
        <h1 className="flex items-center gap-2 font-display text-4xl font-semibold tracking-tight">
          <Building2 className="h-8 w-8" strokeWidth={1.75} aria-hidden />{t("inst.title")}<InfoIcon id="topic.installations" /><GuideButton place="installations" />
        </h1>
        <p className="mt-1 max-w-3xl text-muted">{t("inst.intro")}</p>
      </header>
      {isDemo ? <p className="text-muted">{t("inst.demo")}</p> : <>
        <div className="flex flex-wrap items-center gap-3">
          <Button variant="secondary" onClick={() => maint.setNaming(true)}><Plus className="h-4 w-4" />{t("maint.picker.new")}</Button>
          {nArchived > 0 && (
            <label className="ml-auto flex cursor-pointer items-center gap-2 text-sm">
              <input type="checkbox" className="h-4 w-4 accent-[var(--charge)]" checked={archived} onChange={(e) => setArchived(e.target.checked)} />
              {t("inst.showArchived", { count: nArchived })}
            </label>
          )}
        </div>
        <ImportPanel onDone={async () => { reloadSettings(); await maint.loadLists(); }} />
        {maint.loaded && !list.length && <p className="text-muted">{t("inst.none")}</p>}
        <div className="space-y-3">
          {list.map((i) => (
            <Card key={i.id} inst={i} maint={maint} connected={connected} expanded={open === i.id}
              onToggle={() => setOpen(open === i.id ? null : i.id)} onParameters={onParameters} />
          ))}
        </div>
        {unassigned.length > 0 && (
          <Panel className="space-y-2 p-5">
            <h2 className="font-display text-lg font-semibold">{t("inst.logsWithout")}</h2>
            <p className="text-sm text-muted">{t("inst.logsWithoutHint")}</p>
            <ul className="space-y-1 text-sm">
              {unassigned.slice(0, 50).map((p) => (
                <li key={p} className="flex items-center gap-2">
                  <span className="font-mono text-xs">{fileName(p)}</span>
                  <button className="text-muted hover:text-ink" title={t("fw.showLog")} aria-label={t("fw.showLog")} onClick={() => api.revealFirmwareLogs(p)}><FolderOpen className="h-4 w-4" /></button>
                </li>
              ))}
            </ul>
          </Panel>
        )}
      </>}
    </div>
  );
}

function Card({ inst, maint, connected, expanded, onToggle, onParameters }: {
  inst: Installation; maint: Maint; connected: boolean; expanded: boolean; onToggle: () => void; onParameters: (id: string) => void;
}) {
  const { t, i18n } = useTranslation();
  const [view, setView] = useState<InstallationOverview | null>(null);
  const [renaming, setRenaming] = useState<string | null>(null);
  const [target, setTarget] = useState("");
  const [deleting, setDeleting] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [done, setDone] = useState<string | null>(null);
  // „A trennen und B öffnen“ asked for: the card itself ("choose") or its stored parameter states ("params")
  const [switchAsk, setSwitchAsk] = useState<"choose" | "params" | null>(null);
  const others = maint.installations.filter((o) => o.id !== inst.id);
  const suggestion = mergeSuggestion(inst, maint.installations);
  const chosen = maint.installation === inst.id;
  const source = useSource();
  // what may be done with this installation now (`locks.ts`): e.g. the connected one is not merged away or deleted
  const facts: UiFacts = { source: connected ? source : null, chosen: maint.installation, subject: inst.id, busy };
  const may = (a: Parameters<typeof decideUi>[0]) => lockProps(decideUi(a, facts), t);
  const date = (ms: number) => new Date(ms).toLocaleString(i18n.language, { dateStyle: "short", timeStyle: "short" });

  const load = () => api.installationOverview(inst.id).then((v) => { setView(v); return v; }).catch((e) => { setError(String(e)); return null; });
  // the connected installation's recording grows: its card follows, so the export offers a first recording too
  useEffect(() => {
    if (!expanded || !chosen || !connected) return;
    const id = window.setInterval(() => void load(), 20_000);
    return () => window.clearInterval(id);
  }, [expanded, chosen, connected]); // eslint-disable-line react-hooks/exhaustive-deps
  useEffect(() => { if (expanded || deleting) void load(); }, [expanded, deleting]); // eslint-disable-line react-hooks/exhaustive-deps
  // the chosen installation's card comes into view when it opens (a new one is often at the end of the list)
  const ref = useRef<HTMLDivElement>(null);
  useEffect(() => { if (expanded && chosen) ref.current?.scrollIntoView?.({ block: "nearest", behavior: "smooth" }); }, [expanded, chosen]);

  const act = async (f: () => Promise<unknown>, after?: string) => {
    setBusy(true); setError(null); setDone(null);
    try { await f(); if (after) setDone(after); reloadSettings(); await maint.loadLists(); }
    catch (e) { const k = errorKey(e); setError(t(k.key, k.params)); }
    finally { setBusy(false); }
  };
  const rename = () => {
    const bad = nameCheck(renaming ?? "", maint.installations, inst.id);
    if (bad) { setError(t(bad)); return; }
    void act(() => api.installationRename(inst.id, renaming!.trim())).then(() => setRenaming(null));
  };
  const merge = (to: Installation) => act(() => api.installationMerge(inst.id, to.id).then(() => (chosen ? maint.switchTo(to.id) : undefined)), t("inst.merged", { name: to.name }));

  return (
    <div ref={ref}><Panel className={cn("space-y-3 p-4", chosen && "border-charge/60")}>
      <div className="flex flex-wrap items-start gap-3">
        <button onClick={onToggle} className="mt-0.5 text-muted hover:text-ink" aria-label={t("inst.packs")} aria-expanded={expanded}>
          {expanded ? <ChevronDown className="h-5 w-5" /> : <ChevronRight className="h-5 w-5" />}
        </button>
        <div className="min-w-0 flex-1 space-y-0.5">
          {renaming !== null ? (
            <form className="flex flex-wrap items-center gap-2" onSubmit={(e) => { e.preventDefault(); rename(); }}>
              <input className={input} value={renaming} autoFocus onChange={(e) => setRenaming(e.target.value)} aria-label={t("maint.setup.name")} />
              <Button size="sm" variant="primary" type="submit" disabled={actLocked(busy, false)}>{t("maint.setup.save")}</Button>
              <Button size="sm" variant="ghost" type="button" onClick={() => setRenaming(null)}>{t("maint.setup.cancel")}</Button>
            </form>
          ) : (
            <p className="flex flex-wrap items-center gap-2 font-display text-lg font-semibold">
              {inst.name}
              {chosen && <Badge tone="charge">{t(connected ? "inst.connected" : "inst.chosen")}</Badge>}
              {inst.legacy != null && <Badge tone="discharge" title={t("inst.legacyHint", { endpoint: inst.legacy })}>{t("inst.legacy")}</Badge>}
              {inst.archived && <Badge tone="muted">{t("inst.archived")}</Badge>}
            </p>
          )}
          <p className="text-sm text-muted">
            {[inst.endpoints.length || inst.control ? t("inst.endpoints", { list: [inst.control ? (inst.control.kind === "tcp" ? inst.control.addr : inst.control.path) : null, ...inst.endpoints.map((k) => k.replace(/^(tcp|serial):/, ""))].filter(Boolean).join(", ") }) : t("inst.noEndpoints"),
              inst.master_serial ? t("inst.masterSerial", { serial: inst.master_serial }) : null,
              inst.last_connect ? t("inst.lastConnect", { at: date(inst.last_connect) }) : null].filter(Boolean).join(" · ")}
          </p>
        </div>
        <div className="flex flex-wrap items-center gap-1">
          {decideUi("installation.choose", facts).visible && <Button size="sm" variant="secondary" onClick={() => void maint.switchTo(inst.id)}>{t("inst.choose")}</Button>}
          {decideUi("installation.switchConnected", facts).visible && (
            <Button size="sm" variant="secondary" {...may("installation.switchConnected")} onClick={() => setSwitchAsk("choose")}>{t("inst.switchOpen", { from: maint.current?.name ?? t("conn.viewOnly") })}</Button>
          )}
          <Button size="sm" variant="ghost" disabled={actLocked(busy, false)} onClick={() => setRenaming(inst.name)} title={t("inst.rename")} aria-label={t("inst.rename")}><Pencil className="h-4 w-4" /></Button>
          <Button size="sm" variant="ghost" disabled={actLocked(busy, false)} onClick={() => act(() => api.installationArchive(inst.id, !inst.archived))} title={t(inst.archived ? "inst.unarchive" : "inst.archive")} aria-label={t(inst.archived ? "inst.unarchive" : "inst.archive")}>
            {inst.archived ? <ArchiveRestore className="h-4 w-4" /> : <Archive className="h-4 w-4" />}
          </Button>
          <Button size="sm" variant="ghost" {...may("installation.delete")} onClick={() => setDeleting(!deleting)} title={t("inst.delete")} aria-label={t("inst.delete")}><Trash2 className="h-4 w-4" /></Button>
        </div>
      </div>

      {suggestion && (
        <div className="flex flex-wrap items-center gap-3 rounded-md border border-discharge p-3 text-sm">
          <p className="flex-1">{t("inst.suggest", { endpoint: inst.legacy, name: suggestion.name })}</p>
          <Button size="sm" variant="secondary" {...may("installation.mergeAway")} onClick={() => merge(suggestion)}><Merge className="h-4 w-4" />{t("inst.mergeWith", { name: suggestion.name })}</Button>
        </div>
      )}

      {deleting && (
        <div className="space-y-2 rounded-md border border-alarm/50 p-3 text-sm">
          <p className="font-medium">{t("inst.deleteTitle", { name: inst.name })}</p>
          {view ? (
            <ul className="list-disc pl-5">
              <li>{t("inst.goes.recording", { count: view.recorded })}</li>
              <li>{t("inst.goes.boards", { count: view.counts.boards })}</li>
              <li>{t("inst.goes.snapshots", { count: view.counts.snapshots })}</li>
              {view.counts.bms_records > 0 && <li>{t("inst.goes.bmsRecords", { count: view.counts.bms_records })}</li>}
              <li>{t("inst.goes.cells", { count: view.counts.places })}</li>
              {view.counts.layout && <li>{t("inst.goes.layout")}</li>}
              {view.counts.diagnosis && <li>{t("inst.goes.diagnosis")}</li>}
            </ul>
          ) : <p className="text-muted">{t("hist.loading")}</p>}
          <p className="text-muted">{t("inst.deleteKeeps")}</p>
          <div className="flex gap-2">
            <Button size="sm" variant="primary" disabled={may("installation.delete").disabled || !view} title={may("installation.delete").title} onClick={() => act(() => api.installationDelete(inst.id)).then(() => setDeleting(false))}>{t("inst.deleteYes")}</Button>
            <Button size="sm" variant="secondary" onClick={() => setDeleting(false)}>{t("maint.setup.cancel")}</Button>
          </div>
        </div>
      )}

      {expanded && (
        <div className="space-y-3">
          <Ports inst={inst} maint={maint} facts={facts} />
          <WiringSetting id={inst.id} facts={facts} />
          {view && <DevicesPanel installation={inst.id} places={view.places.map((p) => p.address)} />}
          {others.length > 0 && (
            <div className="flex flex-wrap items-center gap-2 text-sm">
              <span className="text-muted">{t("inst.mergeInto")}</span>
              <select className={input} value={target} {...may("installation.mergeAway")} onChange={(e) => setTarget(e.target.value)}>
                <option value="">{t("inst.mergePick")}</option>
                {others.map((o) => <option key={o.id} value={o.id}>{o.name}</option>)}
              </select>
              <Button size="sm" variant="secondary" disabled={may("installation.mergeAway").disabled || !target} title={may("installation.mergeAway").title} onClick={() => { const to = others.find((o) => o.id === target); if (to) void merge(to); }}>
                <Merge className="h-4 w-4" />{t("inst.merge")}
              </Button>
              <InfoIcon id="topic.installations" />
            </div>
          )}
          {view && <ExportRow inst={inst} recorded={view.recorded} reload={load} />}
          {view && <p className="text-sm text-muted">{view.recorded ? t("inst.recorded", { count: view.recorded, from: date(view.recorded_from ?? 0), to: date(view.recorded_to ?? 0) }) : t("inst.notRecorded")}</p>}
          {view && <Places places={view.places} logDir={view.log_dir}
            onParameters={() => (decideUi("installation.switchConnected", facts).visible ? setSwitchAsk("params") : onParameters(inst.id))} />}
        </div>
      )}
      {/* another installation is connected: switching ends that connection and its recording, said before it happens */}
      {switchAsk && decideUi("installation.switchConnected", facts).visible && (
        <div className="flex flex-wrap items-center gap-2 rounded-md border border-discharge p-3 text-sm">
          <p className="flex-1">{t("inst.switchAsk", { from: maint.current?.name ?? t("conn.viewOnly"), to: inst.name })}</p>
          <Button size="sm" variant="primary" {...may("installation.switchConnected")}
            onClick={() => { const then = switchAsk; setSwitchAsk(null); if (then === "params") onParameters(inst.id); else void maint.switchTo(inst.id); }}>
            {t("inst.switchOpen", { from: maint.current?.name ?? t("conn.viewOnly") })}
          </Button>
          <Button size="sm" variant="ghost" onClick={() => setSwitchAsk(null)}>{t("maint.setup.cancel")}</Button>
        </div>
      )}
      {done && <p className="text-sm text-ok">{done}</p>}
      {error && <p className="text-sm text-alarm">{error}</p>}
    </Panel></div>
  );
}

/** „Wechselrichter angeschlossen über“: where the inverter polls (`wiring.ts`); the app never sends on that bus. Fixed
 *  while this installation is connected over RS485 (the rule is bound when connecting); over MQTT it may change, for the
 *  next direct connection (`locks.ts`). */
function WiringSetting({ id, facts }: { id: string; facts: UiFacts }) {
  const { t } = useTranslation();
  const w = useWiring(id);
  const d = decideUi("installation.editWiring", { ...facts, loaded: w.loaded });
  const why = d.locked ? d.reason : d.note;
  // a save that failed says so beside the choice (the stored value stays and is shown), with the value to try again
  const [failed, setFailed] = useState<{ text: string; value: Inverter } | null>(null);
  const set = (i: Inverter) => {
    setFailed(null);
    void w.setInverter(i).then((e) => {
      if (e === null) return;
      const k = errorKey(e);
      setFailed({ text: t("wiring.saveFailed", { err: t(k.key, k.params) }), value: i });
    });
  };
  return (
    <div className="space-y-1 text-sm">
      <span className="flex items-center gap-1.5 text-muted">{t("wiring.label")}<InfoIcon id="topic.wiring" /></span>
      <select className={input} value={w.inverter ?? ""} {...lockProps(d, t)} aria-label={t("wiring.label")}
        onChange={(e) => set(e.target.value as Inverter)}>
        {!w.inverter && <option value="">{t("wiring.choose")}</option>}
        {INVERTERS.map((i) => <option key={i} value={i}>{t(`wiring.opt.${i}`)}</option>)}
      </select>
      <p className={cn("text-xs", w.inverter ? "text-muted" : "text-discharge")}>{w.inverter ? t(`wiring.note.${w.inverter}`) : t("wiring.unset")}</p>
      {why && w.loaded && <p className="text-xs text-muted">{t(why.key, why.params)}</p>}
      {failed && (
        <p className="text-xs text-alarm">
          {failed.text}{" "}
          <button className="underline hover:text-ink disabled:opacity-60" {...lockProps(d, t)} onClick={() => set(failed.value)}>{t("wiring.retry")}</button>
        </p>
      )}
    </div>
  );
}

/** „Anschlüsse“: the CAN socket and the RS485-1/2 port, read-only until „Ändern“ opens the editor. The sidebar fills
 *  its fields from them; maintenance and flashing use RS485-1/2. */
function Ports({ inst, maint, facts }: { inst: Installation; maint: Maint; facts: UiFacts }) {
  const { t } = useTranslation();
  const [editing, setEditing] = useState(false);
  const show = (p: ReturnType<typeof storedPort>) => (p ? `${t(`conn.${p.kind}`)} · ${p.target}` : t("inst.ports.none"));
  const pack = storedPort(inst, "pack");
  const ctl = controlKey(inst.control);
  // stored endpoints besides the two (kept as they are, the editor changes only the RS485-1/2 port)
  const more = inst.endpoints.filter((k) => k !== packPortOf(inst) && k !== ctl);
  return (
    <div className="space-y-2 text-sm">
      <div className="flex items-center gap-2">
        <h3 className="font-medium">{t("inst.ports.title")}</h3>
        <InfoIcon id="topic.installations" />
        {!editing && <Button size="sm" variant="ghost" onClick={() => setEditing(true)}><Pencil className="h-4 w-4" />{t("inst.ports.edit")}</Button>}
      </div>
      {editing ? (
        <MaintSetup installation={inst} pending={maint.alerts.pending} markerOn={maint.alerts.markers.some((m) => m.installation === inst.id)} disabled={false}
          onSaved={() => { setEditing(false); void maint.loadLists(); }} onCancel={() => setEditing(false)} />
      ) : (
        <dl className="grid grid-cols-[auto_1fr] gap-x-4 gap-y-0.5">
          <dt className="text-muted">{t("inst.ports.can")}</dt><dd>{show(storedPort(inst, "can"))}</dd>
          <dt className="text-muted">{t("inst.ports.pack")}</dt>
          <dd>
            {packIsCanAdapter(inst) ? t("maint.panel.canAdapter") : show(pack)}
          </dd>
          {more.length > 0 && <><dt className="text-muted">{t("inst.ports.more")}</dt><dd>{more.map(keyLabel).join(", ")}</dd></>}
        </dl>
      )}
      <PacksSetting id={inst.id} facts={facts} />
      <MqttPort inst={inst} />
    </div>
  );
}

/** „Pack-Abfrage über RS485“: which packs a direct connection of this installation polls (search, a count from address
 *  00, or one address). The sidebar shows it as text; it applies from the next connection. Over MQTT the add-on's
 *  packs are shown, whatever this says. */
function PacksSetting({ id, facts }: { id: string; facts: UiFacts }) {
  const { t } = useTranslation();
  const { settings, loaded, save } = useSettings(id);
  const [error, setError] = useState<string | null>(null);
  const sel: PackSel = packsOf(settings.packs) ?? { mode: "search" };
  const d = decideUi("installation.editPacks", { ...facts, loaded });
  const props = lockProps(d, t);
  const set = (next: PackSel) => { setError(null); void save("packs", next).then((e) => { if (e !== null) { const k = errorKey(e); setError(t(k.key, k.params)); } }); };
  return (
    <div className="space-y-1 pt-1">
      <span className="flex items-center gap-1.5 text-muted">{t("inst.packsSel.title")}<InfoIcon id="topic.buses" /></span>
      <div className="flex gap-1">
        <select className={cn(input, "w-36")} value={sel.mode} {...props} aria-label={t("conn.packsMode")}
          onChange={(e) => set(e.target.value === "count" ? { mode: "count", n: 1 } : e.target.value === "address" ? { mode: "address", k: 0 } : { mode: "search" })}>
          <option value="search">{t("conn.packsAuto")}</option>
          <option value="count">{t("conn.packsCount")}</option>
          <option value="address">{t("conn.packsAddress")}</option>
        </select>
        {sel.mode === "count" && (
          <select className={cn(input, "w-16")} value={sel.n} {...props} aria-label={t("conn.packsCount")} onChange={(e) => set({ mode: "count", n: Number(e.target.value) })}>
            {Array.from({ length: DIP_MAX + 1 }, (_, i) => i + 1).map((n) => <option key={n} value={n}>{n}</option>)}
          </select>
        )}
        {sel.mode === "address" && (
          <select className={cn(input, "w-16")} value={sel.k} {...props} aria-label={t("conn.packsAddress")} onChange={(e) => set({ mode: "address", k: Number(e.target.value) })}>
            {Array.from({ length: DIP_MAX + 1 }, (_, i) => i).map((k) => <option key={k} value={k}>{packNo(k)}</option>)}
          </select>
        )}
      </div>
      <p className="text-xs text-muted">{t(`inst.packsSel.hint.${sel.mode}`)}{d.note ? ` ${t(d.note.key, d.note.params)}` : ""}</p>
      {error && <p className="text-xs text-alarm">{error}</p>}
    </div>
  );
}

/** The installation's Home Assistant (MQTT) broker: shown, changed or removed here; the sidebar fills its fields from
 *  it. The password stays in this computer's app data and never goes into an export. */
function MqttPort({ inst }: { inst: Installation }) {
  const { t } = useTranslation();
  const [stored, setStored] = useState<MqttSettings | null>(null);
  const [draft, setDraft] = useState<MqttSettings | null>(null);
  const [error, setError] = useState<string | null>(null);
  const load = () => { void api.loadMqttSettings(inst.id).then(setStored, () => setStored(null)); };
  useEffect(load, [inst.id]); // eslint-disable-line react-hooks/exhaustive-deps
  const input = "w-full rounded-md border border-line bg-surface px-2 py-1 text-sm";
  const save = async () => {
    if (!draft) return;
    setError(null);
    try { await api.saveMqttSettings(inst.id, draft); setDraft(null); load(); reloadSettings(); }
    catch (e) { setError(String(e)); }
  };
  const remove = async () => {
    setError(null);
    try { await api.setInstallationSetting(inst.id, "mqtt", null); setDraft(null); load(); reloadSettings(); }
    catch (e) { setError(String(e)); }
  };
  return (
    <div className="space-y-1 pt-1">
      <div className="flex items-center gap-2">
        <span className="text-muted">{t("inst.mqtt.title")}</span>
        {!draft && <Button size="sm" variant="ghost" onClick={() => setDraft(stored ?? { host: "", port: 1883, user: "", password: "", tls: false, base: "seplos" })}><Pencil className="h-4 w-4" />{t("inst.ports.edit")}</Button>}
      </div>
      {!draft && <p>{stored ? `${stored.host}:${stored.port} · ${stored.base}${stored.tls ? " · TLS" : ""}${stored.user ? ` · ${stored.user}` : ""}` : t("inst.ports.none")}</p>}
      {draft && (
        <div className="max-w-md space-y-1.5">
          <div className="flex gap-1">
            <input className={input} value={draft.host} placeholder="homeassistant.local" aria-label={t("conn.mqtt.host")} onChange={(e) => setDraft(editBroker(draft, { host: e.target.value.trim() }))} />
            <input className={cn(input, "w-20")} value={draft.port} inputMode="numeric" aria-label={t("conn.mqtt.port")}
              onChange={(e) => setDraft(editBroker(draft, { port: Math.min(65535, Number(e.target.value.replace(/\D/g, "")) || 0) }))} />
          </div>
          <input className={input} value={draft.user} placeholder={t("conn.mqtt.user")} aria-label={t("conn.mqtt.user")} autoComplete="off" onChange={(e) => setDraft(editBroker(draft, { user: e.target.value }))} />
          <input className={input} type="password" value={draft.password} placeholder={t("conn.mqtt.password")} aria-label={t("conn.mqtt.password")} autoComplete="off" onChange={(e) => setDraft(editBroker(draft, { password: e.target.value }))} />
          <div className="flex items-center gap-2">
            <input className={input} value={draft.base} aria-label={t("conn.mqtt.base")} title={t("conn.mqtt.base")} onChange={(e) => setDraft(editBroker(draft, { base: e.target.value.trim() }))} />
            <label className="flex shrink-0 items-center gap-1 text-muted"><input type="checkbox" checked={draft.tls} onChange={(e) => setDraft(editBroker(draft, { tls: e.target.checked }))} />TLS</label>
          </div>
          <p className="text-xs text-muted">{t("inst.mqtt.passwordLocal")}</p>
          <div className="flex gap-1">
            <Button size="sm" variant="primary" disabled={!draft.host || !draft.port || !draft.base} onClick={() => void save()}>{t("inst.mqtt.save")}</Button>
            {stored && <Button size="sm" variant="ghost" onClick={() => void remove()}>{t("inst.mqtt.remove")}</Button>}
            <Button size="sm" variant="ghost" onClick={() => { setDraft(null); setError(null); }}>{t("inst.mqtt.cancel")}</Button>
          </div>
        </div>
      )}
      {error && <p className="text-alarm">{error}</p>}
    </div>
  );
}

function Badge({ tone, title, children }: { tone: "charge" | "discharge" | "muted"; title?: string; children: React.ReactNode }) {
  return <span title={title} className={cn("rounded px-1.5 py-0.5 font-sans text-xs font-medium", tone === "charge" ? "bg-charge/15 text-charge" : tone === "discharge" ? "bg-discharge/15 text-discharge" : "bg-sunken text-muted")}>{children}</span>;
}

/** Per place: the board now (and the one before a swap), the cell type, the newest parameter state, the last update. */
function Places({ places, logDir, onParameters }: { places: PlaceView[]; logDir: string | null; onParameters: () => void }) {
  const { t, i18n } = useTranslation();
  const db = useCellDb();
  const date = (ms: number) => new Date(ms).toLocaleString(i18n.language, { dateStyle: "short", timeStyle: "short" });
  const sep = logDir?.includes("\\") ? "\\" : "/";
  if (!places.length) return <p className="text-sm text-muted">{t("inst.noPlaces")}</p>;
  const cell = (json: string | null) => {
    if (!json) return "–";
    try {
      const a = JSON.parse(json) as { cell: string; parallel: number };
      const c = db.entries.find((e) => e.cell.id === a.cell)?.cell;
      return `${c ? cellName(c) : a.cell} ${a.parallel}P`;
    } catch { return "?"; }
  };
  return (
    <div className="overflow-x-auto">
      <table className="w-full text-sm">
        <thead>
          <tr className="border-b border-line text-left text-muted">
            <th className="py-1.5 pr-4 font-normal">{t("inst.col.pack")}</th>
            <th className="py-1.5 pr-4 font-normal">{t("inst.col.board")}</th>
            <th className="py-1.5 pr-4 font-normal">{t("inst.col.cell")}</th>
            <th className="py-1.5 pr-4 font-normal">{t("inst.col.params")}</th>
            <th className="py-1.5 font-normal">{t("inst.col.flash")}</th>
          </tr>
        </thead>
        <tbody>
          {places.map((p) => {
            const [now, before] = p.boards;
            return (
              <tr key={p.address} className="border-b border-line align-top">
                <td className="py-1.5 pr-4 tabular-nums">{packNo(p.address)}</td>
                <td className="py-1.5 pr-4">
                  {now ? <span className="font-mono text-xs" title={now.battery_serial ? t("inst.battery", { serial: now.battery_serial }) : undefined}>{now.bms_serial}</span> : <span className="text-muted">{t("inst.boardUnclear")}</span>}
                  {before && <div className="text-xs text-discharge">{t("inst.previousBoard", { serial: before.bms_serial, at: date(before.last_seen) })}</div>}
                </td>
                <td className="py-1.5 pr-4">{cell(p.cell_type)}</td>
                <td className="py-1.5 pr-4">
                  {p.snapshot ? (
                    <button className="text-left text-charge hover:underline" onClick={onParameters}>
                      {date(p.snapshot.at)} · {t(`par.kind.${p.snapshot.kind}`)}
                      {p.snapshot.board === "previous" && <span className="block text-xs text-discharge">{t("par.previousBoard", { serial: p.snapshot.bms_serial ?? "" })}</span>}
                      {p.snapshot.board === "unclear" && <span className="block text-xs text-muted">{t("par.boardUnclearShort")}</span>}
                    </button>
                  ) : "–"}
                </td>
                <td className="py-1.5">
                  {p.flash ? (
                    <span className="flex flex-wrap items-center gap-x-2">
                      {date(p.flash.at)} · {p.flash.release ?? "?"} ·
                      <span className={p.flash.result === "ok" ? "text-ok" : p.flash.result ? "text-alarm" : "text-muted"}>{t(`inst.flash.${p.flash.result ?? "open"}`)}</span>
                      {logDir && <button className="text-muted hover:text-ink" title={t("fw.showLog")} aria-label={t("fw.showLog")} onClick={() => api.revealFirmwareLogs(`${logDir}${sep}${p.flash!.file}`)}><FolderOpen className="h-4 w-4" /></button>}
                    </span>
                  ) : "–"}
                </td>
              </tr>
            );
          })}
        </tbody>
      </table>
    </div>
  );
}
