import { useEffect, useRef, useState } from "react";
import { decideUi, lockProps, type UiDecision, type UiFacts } from "../locks";
import { useTranslation } from "react-i18next";
import { ChartLine, FolderOpen, HardDrive } from "lucide-react";
import { useFeed, useSource } from "../source";
import { api, isDemo, linkGeneration, type HistorySettings, type HistoryStatus, type NotifyStatus } from "../api";
import { Sheet, SheetContent } from "../components/ui/sheet";
import { Button } from "../components/ui/button";
import { PackPicker, Segmented, Switch, packSections } from "../components/PackPicker";
import { useGroups } from "../groups";
import { InfoIcon } from "../help";
import { cn, fmt } from "../lib/utils";
import { settingsSync } from "../history/settingsSync";
import { useSettings } from "../installData";
import { errorKey } from "../maint";
import { LOST_RANGE, SPREAD_RANGE, notifySettings, type NotifySettings } from "../notifications";
import { currentRecording, matchesNone, modeOf, recordsNothing, savedHere, systemOf, targetOf, toggled, withTarget } from "../history/target";

const INTERVALS = [0, 60, 300] as const;
const FULL_DAYS = [7, 30, 90, 365] as const;
const MINUTE_DAYS = [0, 365, 90] as const;

/** Recording state of the backend, refreshed every 2 s while the app is open; `save` writes settings in order. */
export function useHistoryStatus() {
  const [status, setStatus] = useState<HistoryStatus | null>(null);
  const alive = useRef(true);
  const source = useSource(), feed = useFeed();
  // Feed restarts advance the generation without another connect. Ignore older feed events on reconnect.
  const gen = source === "mqtt" ? Math.max(linkGeneration(), feed?.gen ?? 0) : linkGeneration();
  const [sync] = useState(() => settingsSync<HistoryStatus>((s) => { if (alive.current) setStatus(s); }));
  useEffect(() => {
    alive.current = true;
    const tick = () => sync.poll(api.historyStatus).catch(() => {});
    tick();
    const id = window.setInterval(tick, 2000);
    return () => { alive.current = false; window.clearInterval(id); };
  }, [sync, gen]);
  const save = (next: HistorySettings) => sync.write(() => api.setHistorySettings(next));
  return { status, current: isDemo ? status : currentRecording(status, gen), setStatus, save };
}

export const size = (bytes: number) =>
  bytes < 1e6 ? fmt(bytes / 1e3, 0, "kB") : bytes < 1e9 ? fmt(bytes / 1e6, 1, "MB") : fmt(bytes / 1e9, 2, "GB");

/** Red dot that breathes while recording. */
export function RecDot({ active, className }: { active: boolean; className?: string }) {
  return (
    <span className={cn("relative flex h-2.5 w-2.5 shrink-0", className)} aria-hidden>
      {active && <span className="rec-pulse absolute inset-0 rounded-full bg-alarm" />}
      <span className={cn("relative h-2.5 w-2.5 rounded-full", active ? "bg-alarm" : "border border-muted")} />
    </span>
  );
}

/** Sidebar entry: opens the recording settings and shows at a glance whether the app records. */
export function RecordingEntry({ scope, packs, answering, systemAvailable, connected, nav, onOpenHistory, onOpenStorage }: {
  /** `answering`: the packs with fresh values now; `systemAvailable`: whether the active source delivers the master's
   *  values (`systemCapability`; null: not known yet) */
  scope: string | null; packs: number[]; answering: number[]; systemAvailable: boolean | null; connected: boolean;
  /** the app's navigation decision: the links to History and storage say why they wait (a flash holds the port) */
  nav?: UiDecision; onOpenHistory: () => void; onOpenStorage: () => void;
}) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const rec = useHistoryStatus();
  const s = rec.status;
  const on = !!s?.settings.enabled;
  const state = !on ? t("rec.off") : s?.active ? t("rec.onShort") : s?.held ? t("rec.heldShort") : t("rec.waiting");
  return (
    <>
      {/* footer tool: the dot is the state (pulsing red = recording), the label names it; the state is the tooltip */}
      <Button variant="ghost" size="sm" onClick={() => setOpen(true)}
        aria-label={`${t("rec.title")}: ${state}`} title={`${t("rec.title")}: ${state}`}>
        <RecDot active={!!s?.active} />{t("rec.title")}
      </Button>
      <RecordingSheet open={open} onOpenChange={setOpen} rec={rec} scope={scope} packs={packs} answering={answering} systemKnown={systemAvailable} connected={connected} nav={nav}
        onOpenHistory={() => { setOpen(false); onOpenHistory(); }} onOpenStorage={() => { setOpen(false); onOpenStorage(); }} />
    </>
  );
}

function RecordingSheet({ open, onOpenChange, rec, scope, packs, answering, systemKnown, connected, nav, onOpenHistory, onOpenStorage }: {
  open: boolean; onOpenChange: (o: boolean) => void; rec: ReturnType<typeof useHistoryStatus>;
  scope: string | null; packs: number[]; answering: number[]; systemKnown: boolean | null; connected: boolean; nav?: UiDecision; onOpenHistory: () => void; onOpenStorage: () => void;
}) {
  const systemAvailable = systemKnown === true;
  const systemUnknown = systemKnown === null;
  const { t } = useTranslation();
  const { groups } = useGroups(scope);
  const [err, setErr] = useState<string | null>(null);
  const s = rec.status;
  if (!s) return null;
  const opts = s.settings;
  // the target belongs to the chosen installation; „Nur ansehen“ records nothing
  const target = targetOf(opts, scope);
  // the master's values belong to the installation too: „Nur Master“ of one bank never switches another one
  const system = systemOf(opts, scope);
  const mode = modeOf(target, system);
  const chosen = target === null ? packs : target.filter((a) => packs.includes(a));
  // what this connection saved, only when the status is of this installation's connection
  const here = rec.current && savedHere(rec.current, scope, target, packs, answering, system && systemAvailable);
  const list = (xs: number[]) => xs.map((a) => String(a).padStart(2, "0")).join(", ");

  const update = async (next: HistorySettings) => {
    setErr(null);
    rec.setStatus({ ...s, settings: next });
    try { await rec.save(next); } catch (e) { setErr(String(e)); }
  };
  const setTarget = (next: number[] | null, sys?: boolean) => {
    if (scope) void update(withTarget(opts, scope, next, sys));
  };
  const toggle = (list: number[], on: boolean) => setTarget(toggled(target, packs, list, on));
  const setMode = (m: string) => setTarget(m === "all" ? null : m === "system" ? [] : [...(target?.length ? target : packs)], m === "system" ? true : undefined);
  // „Nur Master“ needs the master's values: not offered on a connection that has none
  const systemOnly = decideUi("recording.systemOnly", { source: null, chosen: scope, connected, available: systemAvailable, availableUnknown: systemUnknown });

  // ~125 bytes per pack row in the database (measured with 12 packs, index included); a polling round takes ~0.8 s per pack on the CAN socket bus
  const round = Math.max(2, packs.length * 0.8);
  const nPacks = mode === "system" ? 0 : chosen.length || 1;
  const perHour = (nPacks * 125 + (system && systemAvailable ? 60 : 0)) * (3600 / Math.max(round, opts.interval_s));
  const minutesPerYear = (nPacks * 125 + 60) * 60 * 24 * 365;
  const sections = packSections(groups, packs, t("rec.ungrouped"), t("rec.packs"));

  return (
    <Sheet open={open} onOpenChange={onOpenChange}>
      <SheetContent title={t("rec.title")}>
        <div className="space-y-7">
          <p className="flex items-center gap-1.5 text-sm text-muted">{t("rec.intro")}<InfoIcon id="topic.recording" /></p>

          <section className={cn("rounded-lg border p-4", s.active ? "border-alarm/40 bg-alarm/5" : "border-line bg-sunken/40")}>
            <label className="flex cursor-pointer items-start gap-3">
              <Switch checked={opts.enabled} onChange={(v) => update({ ...opts, enabled: v })} />
              <span>
                <span className="block font-medium">{t("rec.enable")}</span>
                <span className={cn("flex items-center gap-2 text-sm", s.active ? "text-alarm" : "text-muted")}>
                  <RecDot active={s.active} />
                  {s.active ? t("rec.running") : s.held ? t("rec.held") : opts.enabled ? t("rec.waitingLong") : t("rec.stopped")}
                </span>
              </span>
            </label>
            <dl className="mt-3 grid grid-cols-[auto_1fr] gap-x-4 gap-y-1 text-sm">
              <dt className="text-muted">{t("rec.database")}</dt><dd className="tabular-nums">{size(s.bytes)}</dd>
              {s.rows > 0 && <><dt className="text-muted">{t("rec.rows")}</dt><dd className="tabular-nums">{s.rows.toLocaleString()}</dd></>}
              {/* the latest row actually written, apart from whether the recorder is ready */}
              {here && s.last_row != null && <><dt className="text-muted">{t("rec.lastRow")}</dt><dd className="tabular-nums">{new Date(s.last_row).toLocaleString(undefined, { dateStyle: "short", timeStyle: "medium" })}</dd></>}
              {here && s.last_row == null && s.active && <><dt className="text-muted">{t("rec.lastRow")}</dt><dd>{t("rec.firstSample")}</dd></>}
            </dl>
            {s.preparing && <p className="mt-2 text-sm text-muted">{t("rec.preparing")}</p>}
            {s.error && <p className="mt-2 text-sm text-alarm">{t("rec.writeError", { err: s.error })}</p>}
            {err && <p className="mt-2 text-sm text-alarm">{err}</p>}
            <div className="mt-4 flex flex-wrap gap-2">
              <Button variant="secondary" {...(nav ? lockProps(nav, t) : {})} onClick={onOpenHistory}><ChartLine className="h-4 w-4" />{t("rec.openHistory")}</Button>
              {decideUi("history.reveal", { source: null, chosen: null, demo: isDemo }).visible && <Button variant="ghost" onClick={() => api.revealHistory(s.path)}><FolderOpen className="h-4 w-4" />{t("rec.reveal")}</Button>}
              <Button variant="ghost" {...(nav ? lockProps(nav, t) : {})} onClick={onOpenStorage}><HardDrive className="h-4 w-4" />{t("rec.storage")}</Button>
            </div>
            {opts.enabled && !connected && <p className="mt-2 text-sm text-muted">{t("rec.needConnection")}</p>}
            {opts.enabled && scope === null && !isDemo && <p className="mt-2 text-sm text-discharge">{t("rec.viewOnly")}</p>}
            {opts.moved && (
              <div className="mt-3 flex flex-wrap items-center gap-2 text-sm text-discharge">
                <span>{t("rec.moved", { list: list(opts.moved.packs), count: opts.moved.sites.length })}</span>
                <Button size="sm" variant="ghost" onClick={() => update({ ...opts, moved: null })}>{t("rec.movedOk")}</Button>
              </div>
            )}
          </section>

          <section className="space-y-3">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <h3 className="font-medium">{t("rec.what")}</h3>
              {scope && <Segmented value={mode} onChange={setMode}
                items={[["all", t("rec.allPacks")], ["pick", t("rec.pick")], ["system", t("rec.systemOnly"), lockProps(systemOnly, t)]]} />}
            </div>
            {scope ? <p className="text-sm text-muted">{t("rec.targetOwn")}</p> : <p className="text-sm text-muted">{t("rec.targetNeedsInstallation")}</p>}
            {scope && mode !== "all" && <PackPicker sections={sections} chosen={chosen} onToggle={toggle} count={(a, b) => t("rec.ofCount", { a, b })} />}
            {scope && connected && matchesNone(target, packs) && <p className="text-sm text-discharge">{t("rec.matchesNone")}</p>}
            {scope && (connected || !system) && recordsNothing(target, system && systemKnown !== false) && <p className="text-sm text-discharge">{t("rec.nothing")}</p>}
            {/* configured, polled and saved apart: a chosen pack that is polled but has no row yet is named */}
            {/* saved and answering, saved but silent now, polled without a row, the master's values: each on its own */}
            {here && s.active && (here.saved.length > 0 || here.silent.length > 0 || here.waiting.length > 0 || here.system || here.systemWaiting) && (
              <p className="text-sm text-muted">
                {[
                  here.saved.length > 0 && <span key="s">{t("rec.savedPacks", { list: list(here.saved) })}</span>,
                  here.silent.length > 0 && <span key="q" className="text-discharge">{t("rec.silentPacks", { list: list(here.silent) })}</span>,
                  here.waiting.length > 0 && <span key="w" className="text-discharge">{t("rec.waitingPacks", { list: list(here.waiting) })}</span>,
                  here.system && <span key="m">{t("rec.systemSaved")}</span>,
                  here.systemWaiting && <span key="mw" className="text-discharge">{t("rec.systemWaiting")}</span>,
                ].filter(Boolean).flatMap((x, i) => (i ? [" · ", x] : [x]))}
              </p>
            )}
            {scope && connected && target !== null && target.length > 0 && packs.length === 0 && <p className="text-sm text-muted">{t("rec.nonePolled")}</p>}
            <label className={cn("flex items-start gap-3 rounded-md border border-line p-3 text-sm", systemKnown === false && "opacity-50")}>
              <Switch checked={system && systemKnown !== false} {...lockProps(decideUi("recording.system", { source: null, chosen: scope, available: systemAvailable, availableUnknown: systemUnknown }), t)}
                onChange={(v) => (scope ? setTarget(target, v) : undefined)} />
              <span>
                <span className="block font-medium">{t("rec.system")}</span>
                <span className="text-muted">{systemAvailable ? t("rec.systemHint") : systemUnknown ? t("rec.systemUnknown") : t("rec.systemUnavailable")}</span>
              </span>
            </label>
          </section>

          <section className="space-y-3">
            <h3 className="font-medium">{t("rec.interval")}</h3>
            <Segmented value={String(opts.interval_s)} onChange={(v) => update({ ...opts, interval_s: Number(v) })}
              items={INTERVALS.map((x) => [String(x), t(`rec.every${x}`)] as [string, string])} />
            <p className="text-sm text-muted">
              {t("rec.estimate", { size: size(perHour), day: size(perHour * 24) })} {opts.interval_s === 0 ? t("rec.everyPollHint", { s: Math.round(round) }) : t("rec.intervalHint")}
            </p>
          </section>

          <section className="space-y-3">
            <h3 className="font-medium">{t("rec.keep")}</h3>
            <div className="flex flex-wrap items-center justify-between gap-2 text-sm">
              <span className="text-muted">{t("rec.keepFull")}</span>
              <Segmented value={String(opts.keep_full_days)} onChange={(v) => update({ ...opts, keep_full_days: Number(v) })}
                items={FULL_DAYS.map((d) => [String(d), t("rec.days", { count: d })] as [string, string])} />
            </div>
            <div className="flex flex-wrap items-center justify-between gap-2 text-sm">
              <span className="text-muted">{t("rec.keepMinutes")}</span>
              <Segmented value={String(opts.keep_minutes_days)} onChange={(v) => update({ ...opts, keep_minutes_days: Number(v) })}
                items={MINUTE_DAYS.map((d) => [String(d), d === 0 ? t("rec.forever") : t("rec.days", { count: d })] as [string, string])} />
            </div>
            <p className="text-sm text-muted">{t("rec.keepHint", { year: size(minutesPerYear) })}</p>
          </section>

          <NotifySection scope={scope} />
        </div>
      </SheetContent>
    </Sheet>
  );
}

const input = "h-8 w-20 rounded-md border border-line bg-surface px-2 text-right text-sm tabular-nums text-ink outline-none focus:border-charge";

/** Notifications of the chosen installation (stored with its settings; the backend decides from the poll answers). */
function NotifySection({ scope }: { scope: string | null }) {
  const { t } = useTranslation();
  const { settings, loaded, save } = useSettings(scope);
  const n = notifySettings(settings.notifications);
  const [status, setStatus] = useState<NotifyStatus | null>(null);
  const [note, setNote] = useState<{ text: string; failed: boolean } | null>(null);
  useEffect(() => {
    let alive = true;
    const tick = () => api.notifyStatus().then((s) => alive && setStatus(s), () => {});
    tick();
    const id = window.setInterval(tick, 3000);
    return () => { alive = false; window.clearInterval(id); };
  }, []);
  // what may be done now (`locks.ts`)
  const nf: UiFacts = { source: null, chosen: scope, loaded, enabled: n.enabled };
  const usable = !decideUi("notifications.toggle", nf).locked;
  const set = (next: Partial<NotifySettings>) => {
    void save("notifications", { ...n, ...next }).then((e) => {
      // thresholds prepared while off: say they are kept, but nothing is sent yet
      if (e === null) { setNote(!(next.enabled ?? n.enabled) ? { text: t("notify.savedOff"), failed: false } : null); return; }
      const k = errorKey(e);
      setNote({ text: t("notify.saveFailed", { err: t(k.key, k.params) }), failed: true });
    });
  };
  const number = (value: number, range: readonly [number, number], key: "spread_mv" | "lost_minutes", label: string, unit: string) => (
    <label className="flex items-center justify-between gap-2 text-sm">
      <span className="text-muted">{label}</span>
      <span className="flex items-center gap-1.5">
        {/* applied when left, so typing a number does not store every keystroke */}
        <input key={`${scope}-${value}`} type="number" min={range[0]} max={range[1]} defaultValue={value} {...lockProps(decideUi("notifications.field", nf), t)} aria-label={label} className={input}
          onBlur={(e) => { const v = notifySettings({ [key]: Number(e.target.value) })[key]; e.target.value = String(v); if (v !== value) set({ [key]: v }); }} />
        <span className="w-7 text-muted">{unit}</span>
      </span>
    </label>
  );
  const test = () => {
    setNote(null);
    api.notifyTest(scope).then(() => setNote({ text: t("notify.testSent"), failed: false }), (e) => setNote({ text: t("notify.testFailed", { err: String(e) }), failed: true }));
  };
  return (
    <section className="space-y-3">
      <h3 className="flex items-center gap-1.5 font-medium">{t("notify.title")}<InfoIcon id="topic.notifications" /></h3>
      <label className={cn("flex items-start gap-3 rounded-md border border-line p-3 text-sm", !usable && "opacity-50")}>
        <Switch checked={n.enabled} disabled={decideUi("notifications.toggle", nf).locked} onChange={(v) => set({ enabled: v })} />
        <span>
          <span className="block font-medium">{t("notify.enable")}</span>
          <span className="text-muted">{t("notify.enableHint")}</span>
        </span>
      </label>
      {number(n.spread_mv, SPREAD_RANGE, "spread_mv", t("notify.spread"), t("notify.mv"))}
      {number(n.lost_minutes, LOST_RANGE, "lost_minutes", t("notify.lost"), t("notify.min"))}
      {!scope && <p className="text-sm text-muted">{t("notify.needInstallation")}</p>}
      {n.enabled && scope && status?.installation === scope && status.can_unchecked && (
        <p className="text-sm text-discharge" title={t("notify.canOffHint")}>
          {t("notify.canOff")}{status.can_no_serial && <span className="block text-muted">{t("notify.canNoSerial")}</span>}
        </p>
      )}
      {n.enabled && scope && status?.installation === scope && status.none_confirmed && (
        <p className="text-sm text-discharge">{t("notify.packsWaiting")}</p>
      )}
      {decideUi("notifications.test", { source: null, chosen: scope, demo: isDemo }).visible && (
        <div className="flex flex-wrap items-center gap-3">
          <Button variant="ghost" size="sm" onClick={test}>{t("notify.test")}</Button>
          {note && <span className={cn("text-sm", note.failed ? "text-alarm" : "text-muted")}>{note.text}</span>}
        </div>
      )}
    </section>
  );
}
