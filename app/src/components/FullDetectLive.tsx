import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { BatteryFull, RefreshCw } from "lucide-react";
import { api, isDemo, linkGeneration, linkNow } from "../api";
import { accessHint } from "../access";
import { offerOf } from "../fullDetect";
import { LIVE_EMPTY, liveEffect, usableDetail, type liveCtl, type LiveState } from "../fullDetectCtl";

/** Statements about the values measured now: not made from an outdated sample. */
const NOW_KEYS = new Set(["fdl.why.voltageLow", "fdl.why.currentHigh", "fdl.why.currentHighLatch"]);

/** The pack's identity says it has no snapshot (no bit 5, a refused or unknown identity): definite, not transient. */
const lostSupport = (e: unknown) => ["fd-no-cap", "fd-id-refused", "fd-id-unknown"].includes(uart1Error(e)?.error ?? "");
import { blockerKey, candidateKey, modeKey, nativeFull, nativeWaiting, progress, spreadMv, stale, whyNotFull, type Why } from "../fullDetectLive";
import { demoCaps } from "../demo/fullDetect";
import { errorText, uart1Error } from "../control";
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
  const now = useNow();
  const live = panel.visible && source !== "mqtt";
  // a new pack, link or capability mask is another subject: a controller of its own per effect setup, stopped exactly
  // in its own cleanup; its state is shown only for that subject (nothing of the previous pack during a switch)
  const key = `${link}|${address}|${caps ?? ""}|${live}`;
  const [held, setHeld] = useState<{ key: string; s: LiveState }>({ key, s: LIVE_EMPTY });
  const ctl = useRef<ReturnType<typeof liveCtl> | null>(null);
  useEffect(() => {
    if (!live) { ctl.current = null; return; }
    setHeld({ key, s: LIVE_EMPTY });
    return liveEffect({
      address, read: (a, full, gen) => api.socSnapshotRead(a, full, gen), gen: linkGeneration, now: Date.now,
      visible: () => document.visibilityState === "visible", errorText: (e) => errorText(e, t), definitive: lostSupport,
      onChange: (s) => setHeld({ key, s }),
    }, (c) => { ctl.current = c; });
  }, [key]); // eslint-disable-line react-hooks/exhaustive-deps
  const st = held.key === key ? held.s : LIVE_EMPTY;
  const { read, busy, error } = st;
  const load = () => ctl.current?.refresh();

  if (!panel.visible) return null;
  const head = (
    <h2 className="mb-3 flex flex-wrap items-center gap-1.5 font-display text-xl font-semibold">
      <BatteryFull className="h-5 w-5 text-muted" aria-hidden />{t("fdl.title")}<InfoIcon id="topic.fullDetectLive" />
      {live && (
        <Button variant="ghost" size="icon" className="h-8 w-8" disabled={decideUi("fdl.refresh", { source, chosen: null, busy }).locked}
          onClick={load} aria-label={t("fdl.read")} title={t("fdl.read")}>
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
  // the setting and limits only while fresh and of the build this sample came from
  const detail = usableDetail(st, now);
  const cells = detail?.limits?.cells ?? null;
  const policy = detail?.policy ?? null;
  const onOff = (b: boolean) => t(b ? "fdl.on" : "fdl.off");
  const code = (k: string | null, x: number) => (k ? t(k) : t("fdl.unknownCode", { n: x }));
  const why = (w: Why) => {
    const p = { ...w.params };
    if (w.key === "fdl.why.voltageLow") Object.assign(p, { pack: cv(Number(p.pack)), target: cv(Number(p.target)) });
    if (w.key === "fdl.why.currentHigh" || w.key === "fdl.why.currentHighLatch") p.current = amps(Number(p.current));
    if (w.key === "fdl.why.spreadLimit") p.max = Number(p.max) === 0 ? t("fd.off") : `${p.max} mV`;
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
              {/* an outdated sample: no statement about the values „now“ */}
              {whyNotFull(s, policy, cells).filter((w) => !old || !NOW_KEYS.has(w.key)).map((w, i) => <li key={i} className={cn(tone(w), w.key === "fdl.why.event6" || w.key === "fdl.why.event6Light" ? "font-medium" : "")}>{why(w)}
                {(w.key === "fdl.why.event6" || w.key === "fdl.why.event6Light") && <> <InfoIcon id="topic.event6bit7" /></>}</li>)}
            </ul>
            <div className="space-y-1.5">
              {progress(s).map((r) => (
                <div key={r.key}>
                  <div className="flex justify-between gap-3"><span className="text-muted">{t(r.key)}</span>
                    <span className="tabular-nums">{r.n} / {r.of}{r.lowByte ? ` (${t("fdl.lowByte")})` : ""}{r.past ? ` · ${t("fdl.past")}` : ""}</span></div>
                  {/* not decidable (a low byte that may have wrapped): no fill that would claim progress */}
                  <div className="h-1.5 overflow-hidden rounded bg-sunken" role="meter" aria-valuenow={Math.min(r.n, r.of)} aria-valuemin={0} aria-valuemax={r.of}
                    aria-valuetext={`${r.n} / ${r.of}${r.lowByte ? ` (${t("fdl.lowByte")})` : ""}${r.done === null ? `, ${t("fdl.undecided")}` : ""}`}>
                    {r.done !== null && <div className={cn("h-full", r.done ? "bg-ok" : "bg-charge")} style={{ width: `${Math.min(100, (r.n / r.of) * 100)}%` }} />}
                  </div>
                </div>
              ))}
              <p className="text-xs text-muted">{t("fdl.cycles")}</p>
              {!e && <p className="text-xs text-muted">{t("fdl.lightNone")}</p>}
              {s.ext_unexpected && <p className="text-xs text-muted">{t("fdl.extUnexpected")}</p>}
            </div>
          </div>
        </div>
      )}
      {error && s && <p className="mt-2 text-sm text-discharge">{error}</p>}
      <p className="mt-3 text-sm text-muted">{accessHint(t, "fdl.hint")}</p>
    </Panel>
  );
}
