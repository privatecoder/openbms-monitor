import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { Route } from "lucide-react";
import { api, isDemo, type AccessView, type Channel } from "../api";
import { errorText } from "../control";
import { Button } from "./ui/button";
import { CHANNELS, PROBES, accessRows, bestDecision, bestState, cellTitle, needText, routeNeed, routeOf, supportedLines } from "../access";
import { usePackProbes } from "../packProbes";
import { useProfile } from "../profile";
import { cn } from "../lib/utils";
import { SectionHead } from "./Section";

const tone = { ready: "text-ok", unknown: "text-discharge", blocked: "text-alarm", "not-implemented": "text-muted" } as const;

/** „Zugriffswege“: which action goes over which UART for the chosen pack (`openbms_proto::access`), as this connection
 *  knows the pack. A preview: every write still reads the pack and checks it before it sends. */
export function AccessMatrix({ address, group0, group7, storedProof, linkKey, channel = null }: {
  address: number | null; group0?: number; group7?: number;
  /** this link's read of the pack carried a stored proof (bound to the String 2 read then) */
  storedProof: boolean; linkKey: string;
  /** the UART this connection reaches the packs on, named when the check fails */
  channel?: Channel | null;
}) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  // null: being checked; a failed check is said as such, never shown as an empty list
  const [view, setView] = useState<AccessView | { error: string } | null>(null);
  const [kick, setKick] = useState(0);
  // the connection's own proofs: the master profile and the packs' 64/03; a change of them asks again
  const profile = useProfile();
  const [probes] = usePackProbes();
  const probe = address !== null ? probes[address] : undefined;
  // the whole finding: two builds of one version differ in their image flags
  const proofKey = `${profile?.gen}|${JSON.stringify(profile?.master ?? null)}|${JSON.stringify(probe ?? null)}`;
  useEffect(() => {
    // another pack, link or proof: the old view goes at once, not after the answer
    setView(null);
    if (!open || address === null) return;
    let alive = true;
    api.accessView(address, group0 ?? null, group7 ?? null, storedProof).then((v) => { if (alive) setView(v); }, (e) => { if (alive) setView({ error: errorText(e, t) }); });
    return () => { alive = false; };
  }, [open, address, group0, group7, storedProof, linkKey, proofKey, kick]); // eslint-disable-line react-hooks/exhaustive-deps
  const ok = view && "decisions" in view ? view : null;
  const rows = ok ? accessRows(ok.decisions) : [];
  const head = (c: Channel) => (
    <th key={c} className={cn("px-2 py-1 text-left font-medium", ok?.channel === c && "text-charge")} title={ok?.channel === c ? t("acc.thisLink") : undefined}>
      {t(`acc.channel.${c}`)}
    </th>
  );
  return (
    <div className="space-y-2 border-t border-line pt-3 text-sm">
      <SectionHead icon={Route} title={t("acc.title")} help="topic.access" open={open} onToggle={() => setOpen((o) => !o)} closedHint={t("acc.closed")} />
      {open && (address === null ? <p className="text-muted">{t("acc.noPack")}</p> : (
        <>
          <p className="max-w-3xl text-muted">{t("acc.intro")}</p>
          <p className="max-w-3xl text-muted">{t("acc.needLegend", supportedLines())}</p>
          {view === null ? <p className="text-muted">{t("acc.checking")}</p>
            : "error" in view ? (
              <p className="flex flex-wrap items-center gap-2 text-alarm">
                {t("acc.failed", { port: channel ? t(`acc.channel.${channel}`) : "–", err: view.error })}
                <Button size="sm" variant="ghost" onClick={() => setKick((n) => n + 1)}>{t("acc.recheck")}</Button>
              </p>
            ) : !rows.length ? <p className="text-muted">{t(isDemo ? "acc.demo" : "acc.none")}</p> : (
          <div className="overflow-x-auto">
            <table className="text-xs">
              <thead><tr><th className="px-2 py-1 text-left font-medium">{t("acc.action")}</th>{CHANNELS.map(head)}</tr></thead>
              <tbody>
                {rows.map((r) => (
                  <tr key={r.action} className="border-t border-line">
                    <td className="px-2 py-1 whitespace-nowrap">{t(`acc.act.${r.action}`)}</td>
                    {CHANNELS.map((c) => {
                      const ds = r.cells[c];
                      const s = ds && bestState(ds);
                      // the firmware the way the state comes from needs (ways of one cell can differ, e.g. binary A2/A4 and
                      // the OEM master's Modbus string)
                      const route = ds && routeOf(bestDecision(ds).route);
                      const need = route ? needText(t, routeNeed(route)) || (PROBES.has(r.action) ? t("acc.probe") : "") : "";
                      return (
                        <td key={c} className="px-2 py-1 whitespace-nowrap" title={ds ? cellTitle(t, ds) : undefined}>
                          {s ? <span className={tone[s]}>{t(`acc.state.${s}`)}</span> : <span className="text-muted">–</span>}
                          {need && <div className="text-[11px] text-muted">{need}</div>}
                        </td>
                      );
                    })}
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
          )}
        </>
      ))}
    </div>
  );
}
