import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { BatteryFull } from "lucide-react";
import { api, isDemo, linkGeneration, type Bus, type FdMode, type FdViolation } from "../api";
import { accessHint } from "../access";
import { FD_SPREADS, FD_THRESHOLDS, effectiveView, fdKey, localCvlDv, offerOf, packCv, sameSetting, settingOf, validSetting, validate, violationText } from "../fullDetect";
import { sectionEffect, type sectionCtl, type SectionState } from "../fullDetectCtl";

const EMPTY: SectionState = { read: null, busy: null, note: null };
/** The backend's refusals after its 64/0B left (everything else from a write came before sending). */
const AFTER_SEND = new Set(["fd-denied", "fd-invalid-fw", "fd-persist", "fd-unknown", "fd-readback-differs", "fd-readback-failed"]);
const preWrite = (e: unknown) => { const k = uart1Error(e)?.error; return k !== undefined && !AFTER_SEND.has(k); };
import { demoCaps } from "../demo/fullDetect";
import { errorText, uart1Error } from "../control";
import { decideUi, lockProps } from "../locks";
import { useProfile } from "../profile";
import { askBitsAgain, useReadCapsState } from "../imageFlags";
import { useFeed, useSource } from "../source";
import { Button } from "./ui/button";
import { Segmented } from "./PackPicker";
import { SectionHead, StatusLine, type StatusTone } from "./Section";

const TONE = { ok: "ok", warn: "warn", alarm: "error" } as const;

/** „EXT — Vollerkennung“ of the chosen pack (EMU1101-EXT Full 1.6.8, capability bit 6 of that pack's own 64/03 on this
 *  connection): its stored and its effective mode, read when the section appears and again after any change of link,
 *  profile, pack or capabilities (`fdKey`); a value is shown only from a confirmed read and belongs to that pack only.
 *  Saving is its own explicit action for this pack; nothing is copied to another pack. Packs without bit 6 get one line. */
export function FullDetectSection({ address, known, connected, bus, installation, linkKey, revision, locked, onBusy }: {
  address: number | null; known: number | null | undefined; connected: boolean; bus: Bus | null; installation: string | null; linkKey: string;
  /** what the view knows of this pack's parameters, switches and board, and every write's end: a change reads again */
  revision: string; locked?: boolean; onBusy?: (busy: boolean) => void;
}) {
  const { t, i18n } = useTranslation();
  const profile = useProfile();
  const [tick, setTick] = useState(0);
  const [checking, setChecking] = useState(false);
  // the pack's own capabilities on this link (CAN socket master: its profile; every other pack: its own 64/03)
  const asked = useReadCapsState(connected && !isDemo ? address : null, known, linkKey, tick);
  const caps = isDemo ? (address === null ? null : demoCaps(address) ?? 0) : asked.value;
  // an answer without a supported identity (e.g. the original) is known to have nothing new, not an open question
  const answered = isDemo || caps !== null || asked.phase === "answered";
  const offer = caps === null && answered ? "none" : offerOf(caps);
  const src = connected || isDemo ? "bus" : null;
  const facts = { source: src, chosen: installation, bus, connected, demo: isDemo, offered: offer === "config" } as const;
  const visible = address !== null && decideUi("fd.section", facts).visible;
  // a new link, profile, pack or capability mask is another subject: a controller of its own; a new parameter state of
  // the same pack only reads again (a save running keeps its outcome)
  const key = fdKey(linkKey, profile?.gen, address, caps, visible ? "on" : "off");
  const [held, setHeld] = useState<{ key: string; s: SectionState }>({ key, s: EMPTY });
  const ctl = useRef<ReturnType<typeof sectionCtl> | null>(null);
  // one controller per effect setup (StrictMode replays setups), disposed exactly in its own cleanup
  useEffect(() => {
    if (address === null || !visible) { ctl.current = null; return; }
    setHeld({ key, s: EMPTY });
    return sectionEffect({
      address, gen: linkGeneration, read: (a, gen) => api.fullDetectRead(a, gen), write: api.fullDetectWrite,
      errorText: (e) => errorText(e, t), violationsOf: (e) => uart1Error(e)?.violations, preWrite: (e) => preWrite(e),
      texts: { saved: t("fd.saved"), otherBoard: t("fd.otherBoard"), nothingWritten: t("fd.nothingWritten") },
      onChange: (s) => setHeld({ key, s }),
    }, (c) => { ctl.current = c; });
  }, [key]); // eslint-disable-line react-hooks/exhaustive-deps
  // the pack's parameters, switches or board changed, or a write ended: read again (the draft stays)
  const lastRevision = useRef(revision);
  useEffect(() => {
    if (lastRevision.current === revision) return;
    lastRevision.current = revision;
    void ctl.current?.refresh();
  }, [revision]);
  // shown only for the subject it was read for: nothing of the previous pack during a switch
  const st = held.key === key ? held.s : EMPTY;
  const { read, busy, note } = st;
  const [mode, setMode] = useState<FdMode>("oem");
  const [mv, setMv] = useState<number | null>(null);
  const [spread, setSpread] = useState<number | null>(null);
  useEffect(() => onBusy?.(busy === "save"), [busy]); // eslint-disable-line react-hooks/exhaustive-deps
  const n = (x: number, d: number) => new Intl.NumberFormat(i18n.language, { minimumFractionDigits: d, maximumFractionDigits: d }).format(x);
  const volts = (mvx: number) => `${n(mvx / 1000, 3)} V`;
  const cv = (c: number) => `${n(c / 100, 2)} V`;

  // the controls start from each confirmed read, never from defaults; a draft stays while the stored setting is the one it
  // started from (a re-read after an unrelated write), and is checked again against the new limits
  const base = useRef<{ key: string; s: string } | null>(null);
  useEffect(() => {
    if (!read) return;
    const s = read.policy.setting;
    const id = `${s.mode}|${s.threshold_mv}|${s.spread_mv}`;
    if (base.current?.key === key && base.current.s === id) return;
    base.current = { key, s: id };
    setMode(s.mode);
    setMv(s.mode !== "oem" ? s.threshold_mv : null);
    setSpread(s.mode !== "oem" ? s.spread_mv : null);
  }, [read, key]);
  const load = () => void ctl.current?.load();

  if (address === null) return null;
  if (!visible) {
    const noteUi = decideUi("fd.note", { ...facts, available: answered });
    if (noteUi.visible && offer !== "config") {
      return (
        <div className="space-y-1 border-t border-line pt-3 text-sm">
          <SectionHead icon={BatteryFull} title={t("fd.title")} help="topic.fullDetect" />
          <StatusLine>{t(offer === "live" ? "fd.note.live" : "fd.note.none")}</StatusLine>
        </div>
      );
    }
    const recheck = decideUi("fd.recheck", { ...facts, available: answered, busy: checking });
    if (!recheck.visible) return null;
    const again = async () => {
      setChecking(true);
      try { await askBitsAgain(address, linkKey); } finally { setChecking(false); setTick((x) => x + 1); }
    };
    return (
      <div className="space-y-2 border-t border-line pt-3 text-sm">
        <SectionHead icon={BatteryFull} title={t("fd.title")} help="topic.fullDetect" />
        <StatusLine>{t("fd.uncheckedU0")}</StatusLine>
        <Button size="sm" {...lockProps(recheck, t)} onClick={() => void again()}>{checking ? t("fd.checking") : t("fd.checkAgain")}</Button>
      </div>
    );
  }

  const setting = settingOf(mode, mv ?? 0, spread ?? 0);
  const ready = mode === "oem" || (mv !== null && spread !== null && validSetting(setting));
  const v = read ? validate(setting, read, linkGeneration()) : null;
  // Group0 bit 0 gates only the CAN socket's way (the firmware checks it before the setting, also for OEM)
  const writeLocked = !isDemo && read?.channel === "uart1" && read.group0 !== null && (read.group0 & 1) === 0;
  const edit = decideUi("fd.edit", { ...facts, busy: busy !== null });
  const save = decideUi("fd.save", {
    ...facts, busy: busy !== null, held: !!locked, available: !!read, target: !!read?.serial, writeLocked, ready, oem: mode === "oem",
    invalid: v?.state === "invalid", unknownLimits: v?.state === "unknown", same: !!read && ready && sameSetting(setting, read.policy.setting),
  });
  const reread = decideUi("fd.read", { ...facts, busy: busy !== null, held: !!locked });
  const run = () => { if (read?.serial && ready) void ctl.current?.save(installation, setting); };

  const s = read?.policy.setting;
  const stored = s && t("fd.stored", {
    mode: t(`fd.mode.${s.mode}`),
    v: s.mode === "oem" ? "" : t("fd.storedV", { v: volts(s.threshold_mv), d: s.spread_mv ? `${s.spread_mv} mV` : t("fd.off") }),
  });
  const eff = read && effectiveView(read.policy);
  const cells = read?.limits?.cells ?? null;
  const lim = read?.limits;
  const vt = (x: FdViolation) => violationText(t, x, cells, n);
  const select = "h-8 rounded-md border border-line bg-surface px-2 text-sm tabular-nums text-ink outline-none focus:border-charge disabled:opacity-50";

  return (
    <div className="space-y-2 border-t border-line pt-3 text-sm">
      <SectionHead icon={BatteryFull} title={t("fd.title")} help="topic.fullDetect" onReload={load} reloading={busy === "read"}
        reloadDisabled={reread.locked} reloadLabel={t("fd.read")} />
      {busy === "read" ? <StatusLine>{t("fd.reading")}</StatusLine>
        : read && eff ? (
          <>
            <StatusLine>{stored} <span className="text-muted">· {read.identity.version}</span></StatusLine>
            <StatusLine tone={eff.tone ? TONE[eff.tone] : "muted"}>{t(eff.key)}</StatusLine>
            {read.violations.length > 0 && (
              <div className="max-w-3xl text-discharge">
                <p>{t("fd.storedInvalid")}</p>
                <ul className="ml-5 list-disc">{read.violations.map((x, i) => <li key={i}>{vt(x)}</li>)}</ul>
              </div>
            )}
            {writeLocked && <StatusLine tone="warn">{t("fd.writeLocked")}</StatusLine>}
          </>
        ) : <StatusLine tone="warn">{t("fd.unread")}</StatusLine>}
      {read && !edit.visible && <StatusLine>{t("fd.viewOnly")}</StatusLine>}
      {read && edit.visible && (
        <div className="space-y-2">
          <div className="flex flex-wrap items-center gap-x-3 gap-y-2">
            <Segmented value={mode} onChange={(x) => setMode(x as FdMode)} disabled={edit.locked} title={edit.locked ? t(edit.reason?.key ?? "") : undefined}
              items={(["oem", "monitor", "active"] as const).map((m) => [m, t(`fd.mode.${m}`)] as [string, string])} />
            <span className="text-muted">{t(`fd.modeHint.${mode}`)}</span>
          </div>
          <div className="flex flex-wrap items-center gap-x-4 gap-y-2">
            <label className="flex items-center gap-2">
              <span>{t("fd.threshold")}</span>
              <select className={select} value={mode === "oem" || mv === null ? "" : String(mv)} disabled={edit.locked || mode === "oem"}
                onChange={(e) => setMv(e.target.value ? Number(e.target.value) : null)} aria-invalid={mode !== "oem" && mv === null}>
                <option value="">—</option>
                {FD_THRESHOLDS.map((x) => <option key={x} value={x}>{volts(x)}</option>)}
              </select>
            </label>
            <label className="flex items-center gap-2">
              <span>{t("fd.spread")}</span>
              <select className={select} value={mode === "oem" || spread === null ? "" : String(spread)} disabled={edit.locked || mode === "oem"}
                onChange={(e) => setSpread(e.target.value ? Number(e.target.value) : null)} aria-invalid={mode !== "oem" && spread === null}>
                <option value="">—</option>
                {FD_SPREADS.map((x) => <option key={x} value={x}>{x === 0 ? t("fd.off") : `${x} mV`}</option>)}
              </select>
            </label>
            <Button size="sm" {...lockProps(save, t)} onClick={run}>{busy === "save" ? t("fd.saving") : t("fd.save")}</Button>
          </div>
          {mode !== "oem" && mv !== null && lim && cells !== null && (
            <StatusLine>{t("fd.pack", { n: cells, v: volts(mv), pack: cv(packCv(cells, mv)), p14: cv(lim.p14_cv), cvl: cv(localCvlDv(lim.p14_cv) * 10) })}</StatusLine>
          )}
          {mode !== "oem" && ready && v?.state === "invalid" && (
            <ul className="ml-5 max-w-3xl list-disc text-alarm">{v.violations.map((x, i) => <li key={i}>{vt(x)}</li>)}</ul>
          )}
          {mode !== "oem" && v?.state === "unknown" && <StatusLine tone="warn">{t("fd.noLimits")}</StatusLine>}
        </div>
      )}
      {read && !read.serial && <StatusLine tone="warn">{t("fd.noSerial")}</StatusLine>}
      {note && <StatusLine tone={note.tone}>{note.text}</StatusLine>}
      {note?.after && <StatusLine tone="warn">{t("fd.refreshFailed", { err: note.after })}</StatusLine>}
      {note?.violations && note.violations.length > 0 && <ul className="ml-5 max-w-3xl list-disc text-alarm">{note.violations.map((x, i) => <li key={i}>{vt(x)}</li>)}</ul>}
      <StatusLine>{accessHint(t, "fd.hint")}</StatusLine>
    </div>
  );
}

/** The same place over the add-on's feed (MQTT): one line where the feed's identity of the pack reports the setting or
 *  the snapshot; feed v1 carries neither, so nothing is shown as a value. */
export function FullDetectFeedLine({ address }: { address: number | null }) {
  const { t } = useTranslation();
  const source = useSource();
  const feed = useFeed();
  const caps = feed?.packs.find((p) => p.address === address)?.read_caps;
  const offer = offerOf(caps);
  if (address === null || !decideUi("fd.feed", { source, chosen: null, offered: offer === "config" || offer === "live", demo: isDemo }).visible) return null;
  return (
    <div className="space-y-1 border-t border-line pt-3 text-sm">
      <SectionHead icon={BatteryFull} title={t("fd.title")} help="topic.fullDetect" />
      <StatusLine>{t("fd.feed")}</StatusLine>
    </div>
  );
}
