import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { BatteryFull, RefreshCw } from "lucide-react";
import { api, isDemo, linkGenNow, linkNow, type FdLimits, type FdPolicy, type SnapshotRead } from "../api";
import { accessHint } from "../access";
import { accept, offerOf } from "../fullDetect";
import { blockerKey, candidateKey, modeKey, nativeFull, nativeWaiting, progress, SNAPSHOT_POLL_MS, spreadMv, stale, whyNotFull, type Why } from "../fullDetectLive";
import { demoCaps } from "../demo/fullDetect";
import { errorText } from "../control";
import { decideUi } from "../locks";
import { useReadCaps } from "../imageFlags";
import { useFeed, useSource } from "../source";
import { useNow } from "./live";
import { Panel } from "./ui/card";
import { Button } from "./ui/button";
import { InfoIcon } from "../help";
import { cn } from "../lib/utils";

/** „Vollerkennung (live)“ in the pack view (64/09, capability bit 5 of this pack's own 64/03): the full detection's live
 *  values and why the pack is not (yet) taken as full. Reads on open and every 10 s while the view is visible (64/03 +
 *  64/09), the pack's setting and limits on open and on a click; writes nothing. A value from another pack or an earlier
 *  connection is dropped, one older than 30 s marked outdated. Over the add-on's feed one line (feed v1 has no snapshot). */
export function FullDetectLive({ address, known }: { address: number; known: number | null | undefined }) {
  const { t, i18n } = useTranslation();
  const source = useSource();
  const feed = useFeed();
  const link = linkNow();
  const direct = source === "bus" && !isDemo;
  const asked = useReadCaps(direct ? address : null, known, link);
  const caps = isDemo ? demoCaps(address) : source === "mqtt" ? feed?.packs.find((p) => p.address === address)?.read_caps : asked;
  const offer = offerOf(caps);
  const panel = decideUi("fdl.panel", { source: isDemo ? null : source, chosen: null, connected: direct, demo: isDemo, offered: offer === "config" || offer === "live" });
  const [read, setRead] = useState<SnapshotRead | null>(null);
  const [detail, setDetail] = useState<{ policy: FdPolicy | null; limits: FdLimits | null } | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const seq = useRef(0);
  const now = useNow();
  const live = panel.visible && source !== "mqtt";

  const load = async (full: boolean) => {
    const mine = ++seq.current;
    setBusy(true);
    try {
      const r = await api.socSnapshotRead(address, full);
      if (!accept(r, { address, gen: linkGenNow(), seq: seq.current, mine })) return;
      setRead(r); setError(null);
      if (full) setDetail({ policy: r.policy, limits: r.limits });
    } catch (e) {
      // keep the last values (they turn outdated), say why this read gave none
      if (seq.current === mine) setError(errorText(e, t));
    } finally {
      if (seq.current === mine) setBusy(false);
    }
  };
  // a new pack or link: nothing of the one before; read once with the setting, then the snapshot periodically
  useEffect(() => {
    seq.current += 1;
    setRead(null); setDetail(null); setError(null); setBusy(false);
    if (!live) return;
    void load(true);
    const id = setInterval(() => { if (document.visibilityState === "visible") void load(false); }, SNAPSHOT_POLL_MS);
    return () => { clearInterval(id); seq.current += 1; };
  }, [address, link, live]); // eslint-disable-line react-hooks/exhaustive-deps

  if (!panel.visible) return null;
  const head = (
    <h2 className="mb-3 flex flex-wrap items-center gap-1.5 font-display text-xl font-semibold">
      <BatteryFull className="h-5 w-5 text-muted" aria-hidden />{t("fdl.title")}<InfoIcon id="topic.fullDetectLive" />
      {live && (
        <Button variant="ghost" size="icon" className="h-8 w-8" disabled={decideUi("fdl.refresh", { source, chosen: null, busy }).locked}
          onClick={() => void load(true)} aria-label={t("fdl.read")} title={t("fdl.read")}>
          <RefreshCw className={cn("h-4 w-4", busy && "animate-spin")} />
        </Button>
      )}
      {read && <span className="text-sm font-normal text-muted">{stale(read.at_ms, now) ? t("fdl.stale", { s: Math.round((now - read.at_ms) / 1000) })
        : t("fdl.at", { at: new Date(read.at_ms).toLocaleTimeString(i18n.language) })}</span>}
    </h2>
  );
  if (source === "mqtt") return <Panel className="p-5">{head}<p className="text-sm text-muted">{t("fdl.feed")}</p></Panel>;

  const s = read?.snapshot;
  const old = !!read && stale(read.at_ms, now);
  const n = (x: number, d: number) => new Intl.NumberFormat(i18n.language, { minimumFractionDigits: d, maximumFractionDigits: d }).format(x);
  const cv = (c: number) => `${n(c / 100, 2)} V`;
  const mv = (m: number) => `${n(m / 1000, 3)} V`;
  const amps = (ca: number) => `${ca > 0 ? "+" : ""}${n(ca / 100, 2)} A`;
  const cells = detail?.limits?.cells ?? null;
  const policy = detail?.policy ?? null;
  const onOff = (b: boolean) => t(b ? "fdl.on" : "fdl.off");
  const code = (k: string | null, x: number) => (k ? t(k) : t("fdl.unknownCode", { n: x }));
  const why = (w: Why) => {
    const p = { ...w.params };
    if (w.key === "fdl.why.voltageLow") Object.assign(p, { pack: cv(Number(p.pack)), target: cv(Number(p.target)) });
    if (w.key === "fdl.why.currentHigh") p.current = amps(Number(p.current));
    return t(w.key, p);
  };
  const tone = (w: Why) => (w.tone === "alarm" ? "text-alarm" : w.tone === "warn" ? "text-discharge" : w.tone === "ok" ? "text-ok" : "text-ink");
  const e = s?.ext;
  const rows: [string, string][] = s ? [
    [t("fdl.soc"), `${n(s.soc_tenths / 10, 1)} % · ${t("fdl.rounded", { v: s.soc_rounded })}`],
    [t("fdl.current"), amps(s.current_ca)],
    [t("fdl.pack"), cv(s.pack_cv)],
    [t("fdl.cells"), `${mv(s.cell_max_mv)} / ${mv(s.cell_min_mv)} · ${t("fdl.spread")} ${spreadMv(s) ?? "?"} mV`],
    [t("fdl.native"), `${cv(s.native_target_cv)}${cells ? ` · ${t("fdl.perCell", { v: mv(Math.floor((s.native_target_cv * 10) / cells)) })}` : ""}`],
    ...(policy && policy.setting.mode !== "oem" ? [[t("fdl.ext"), `${cells ? `${cv(cells * Math.floor(policy.setting.threshold_mv / 10))} · ` : ""}${t("fdl.perCell", { v: mv(policy.setting.threshold_mv) })}`] as [string, string]] : []),
    [t("fdl.nativeFull"), onOff(nativeFull(s))],
    [t("fdl.waiting"), onOff(nativeWaiting(s))],
    ...(e ? [
      [t("fdl.extra"), e.extra_wait <= 1 ? onOff(e.extra_wait === 1) : t("fdl.unknownCode", { n: e.extra_wait })],
      [t("fdl.candidate"), code(candidateKey(e.candidate), e.candidate)],
      [t("fdl.blocker"), code(blockerKey(e.blocker), e.blocker)],
      [t("fdl.evaluated"), code(modeKey(e.mode), e.mode)],
    ] as [string, string][] : []),
  ] : [];

  return (
    <Panel className="p-5">
      {head}
      {!s ? <p className="text-sm text-muted">{busy ? t("fdl.reading") : error ?? t("fdl.reading")}</p> : (
        <div className={cn("grid gap-x-8 gap-y-3 text-sm lg:grid-cols-2", old && "opacity-60")}>
          <dl className="grid grid-cols-[auto_1fr] content-start gap-x-6 gap-y-1">
            {rows.map(([k, v]) => <div key={k} className="contents"><dt className="text-muted">{k}</dt><dd className="text-right font-medium tabular-nums">{v}</dd></div>)}
          </dl>
          <div className="space-y-3">
            <ul className="space-y-1">
              {whyNotFull(s, policy, cells).map((w, i) => <li key={i} className={cn(tone(w), w.key === "fdl.why.event6" || w.key === "fdl.why.event6Light" ? "font-medium" : "")}>{why(w)}
                {(w.key === "fdl.why.event6" || w.key === "fdl.why.event6Light") && <> <InfoIcon id="topic.event6bit7" /></>}</li>)}
            </ul>
            <div className="space-y-1.5">
              {progress(s).map((r) => (
                <div key={r.key}>
                  <div className="flex justify-between gap-3"><span className="text-muted">{t(r.key)}</span>
                    <span className="tabular-nums">{r.n} / {r.of}{r.lowByte ? ` (${t("fdl.lowByte")})` : ""}</span></div>
                  <div className="h-1.5 overflow-hidden rounded bg-sunken" role="meter" aria-valuenow={r.n} aria-valuemin={0} aria-valuemax={r.of}>
                    <div className={cn("h-full", r.done ? "bg-ok" : "bg-charge")} style={{ width: `${Math.min(100, (r.n / r.of) * 100)}%` }} />
                  </div>
                </div>
              ))}
              <p className="text-xs text-muted">{t("fdl.cycles")}</p>
              {!e && <p className="text-xs text-muted">{t("fdl.lightNone")}</p>}
            </div>
          </div>
        </div>
      )}
      {error && s && <p className="mt-2 text-sm text-discharge">{error}</p>}
      <p className="mt-3 text-sm text-muted">{accessHint(t, "fdl.hint")}</p>
    </Panel>
  );
}
