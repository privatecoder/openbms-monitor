import { useCallback, useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Bot, Check, Copy, Stethoscope } from "lucide-react";
import { api, isDemo, type AiAccessView, type AiCheck, type AiPolicy } from "../api";
import { decideUi, lockProps } from "../locks";
import { Panel } from "../components/ui/card";
import { Button } from "../components/ui/button";
import { InfoIcon } from "../help";
import { PolicyLoads, clientSnippet, policyChanged, restricted, shared, toggle, withScope } from "../aiAccess";

const CHECKS = ["data_root", "history", "maintenance", "discover", "guide", "live"] as const;

/** About → AI access (MCP): consent, scope, full serials, the expert SQL switch, the label → name mapping, the client
 *  entry and the self-check (`ai_access.rs`). Hidden in the preview. Reloads when the window gets the focus again (an
 *  installation deleted or merged elsewhere changes the labels). */
export function AiAccessPanel() {
  const { t } = useTranslation();
  const [v, setV] = useState<AiAccessView | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [copied, setCopied] = useState(false);
  const [check, setCheck] = useState<AiCheck | null>(null);
  const [checking, setChecking] = useState(false);
  // a check answer counts only for the settings it was started with
  const round = useRef(0);
  // the policy shown: a reload or save that changes it makes an earlier check result stale
  const shownPolicy = useRef<AiPolicy | null>(null);
  const apply = useCallback((next: AiAccessView) => {
    if (policyChanged(shownPolicy.current, next.policy)) { round.current += 1; setCheck(null); }
    shownPolicy.current = next.policy;
    setV(next);
  }, []);
  const loads = useRef(new PolicyLoads());
  const load = useCallback(() => {
    if (isDemo) return;
    const current = loads.current.beginLoad();
    if (current) void api.aiAccess().then(
      (v) => { if (current()) apply(v); },
      (e) => { if (current()) setError(String(e)); },
    );
  }, [apply]);
  useEffect(() => {
    load();
    window.addEventListener("focus", load);
    return () => window.removeEventListener("focus", load);
  }, [load]);
  if (!decideUi("ai.section", { source: null, chosen: null, demo: isDemo }).visible) return null;

  const p = v?.policy;
  const facts = { source: null, chosen: null, demo: isDemo, loaded: !!v, busy, enabled: !!p?.enabled, restricted: !!p && restricted(p), available: !v?.labels_unavailable };
  const sw = lockProps(decideUi("ai.switch", facts), t);
  const en = lockProps(decideUi("ai.enable", facts), t);
  const sql = lockProps(decideUi("ai.sql", facts), t);
  // no check while a save runs (it would read the policy before or after the save); switching off stays possible
  const chk = lockProps(decideUi("ai.check", { ...facts, busy: checking || busy }), t);
  const save = async (next: AiPolicy) => {
    if (!p) return;
    loads.current.beginSave();
    // an edit makes an earlier check result stale
    round.current += 1;
    setCheck(null);
    setBusy(true);
    setError(null);
    try {
      apply(await api.setAiAccess(next, p));
    } catch (e) {
      const reason = (e as { reason?: string } | null)?.reason;
      if (reason === "ai-access-changed") {
        setError(t("about.ai.changed"));
        load();
      } else {
        setError(t("about.ai.saveFailed", { err: reason === "ai-access-unsaved" ? t("about.ai.unreadable") : String(e) }));
      }
    } finally {
      setBusy(false);
      if (loads.current.endSave()) load();
    }
  };
  const runCheck = async () => {
    const mine = ++round.current;
    setChecking(true);
    setCheck(null);
    try {
      const r = await api.aiAccessCheck();
      if (mine === round.current) setCheck(r);
    } catch {
      if (mine === round.current) setCheck({ failed: true });
    } finally { setChecking(false); }
  };
  const snippet = v?.executable ? clientSnippet(v.executable) : null;
  const codeText = (c: unknown) => (typeof c === "string" ? t(`about.ai.code.${c}`, { defaultValue: c }) : "—");
  const checked = check?.policy as { enabled?: boolean; restricted?: boolean; full_serials?: boolean; sql?: boolean } | undefined;
  const checkedText = checked && [
    t("about.ai.checkedPolicy", { on: t(checked.enabled ? "about.ai.on" : "about.ai.off") }),
    // scope and switches only when access was on (an off answer has none)
    ...(checked.enabled ? [t(checked.restricted ? "about.ai.scopeSome" : "about.ai.scopeAll"), `${t("about.ai.fullSerials")}: ${t(checked.full_serials ? "about.ai.on" : "about.ai.off")}`, `${t("about.ai.sql")}: ${t(checked.sql ? "about.ai.on" : "about.ai.off")}`] : []),
  ].join(" · ");

  return (
    <Panel className="flex flex-col gap-3 p-4">
      <div className="min-w-0">
        <div className="flex items-center gap-2 font-medium"><Bot className="h-4 w-4 text-muted" aria-hidden />{t("about.ai.title")}<InfoIcon id="topic.mcp" /></div>
        <p className="text-sm text-muted">{t("about.ai.hint")}</p>
      </div>
      {error && <p className="text-sm text-alarm">{error}</p>}
      {p && v && (
        <>
          {v.labels_unavailable && <p className="text-sm text-alarm">{t("lock.aiNoStore")}</p>}
          <div className="flex flex-col gap-1.5 text-sm">
            <label className="flex items-center gap-2" title={en.title}><input type="checkbox" checked={p.enabled} {...en} onChange={(e) => void save({ ...p, enabled: e.target.checked })} />{t("about.ai.enabled")}</label>
            <label className="flex items-center gap-2" title={sw.title}><input type="checkbox" checked={p.full_serials} {...sw} onChange={(e) => void save({ ...p, full_serials: e.target.checked })} />{t("about.ai.fullSerials")}</label>
            <label className="flex items-center gap-2" title={sql.title}><input type="checkbox" checked={p.sql && !restricted(p)} {...sql} onChange={(e) => void save({ ...p, sql: e.target.checked })} />{t("about.ai.sql")}</label>
          </div>
          <fieldset className="flex flex-col gap-1.5 text-sm">
            <legend className="mb-1 text-muted">{t("about.ai.scope")}</legend>
            <label className="flex items-center gap-2"><input type="radio" name="ai-scope" checked={!restricted(p)} {...sw} onChange={() => void save(withScope(p, true, []))} />{t("about.ai.scopeAll")}</label>
            <label className="flex items-center gap-2"><input type="radio" name="ai-scope" checked={restricted(p)} {...sw} onChange={() => void save(withScope(p, false, shared(p)))} />{t("about.ai.scopeSome")}</label>
            {restricted(p) && (
              <div className="ml-6 flex flex-col gap-1">
                {v.labels.length === 0 && <span className="text-muted">{t("about.ai.noInstallations")}</span>}
                {v.labels.map((l) => (
                  <label key={l.id} className="flex items-center gap-2">
                    <input type="checkbox" checked={shared(p).includes(l.id)} {...sw} onChange={(e) => void save(toggle(p, l.id, e.target.checked))} />
                    {l.name}{l.archived && <span className="text-muted">({t("about.ai.archived")})</span>}
                  </label>
                ))}
              </div>
            )}
          </fieldset>
          {v.labels.length > 0 && (
            <div className="text-sm">
              <div className="text-muted">{t("about.ai.labels")}</div>
              <dl className="mt-1 grid grid-cols-[auto_minmax(0,1fr)] gap-x-4 gap-y-0.5">
                {v.labels.map((l) => <div key={l.id} className="contents"><dt className="tabular-nums">{l.label}</dt><dd className="truncate">{l.name}</dd></div>)}
              </dl>
              <p className="mt-1 text-xs text-muted">{t("about.ai.labelsHint")}</p>
            </div>
          )}
          <div className="text-sm">
            <div className="text-muted">{t("about.ai.client")}</div>
            {snippet ? (
              <div className="relative mt-1">
                <pre className="overflow-x-auto rounded bg-sunken p-2 text-xs">{snippet}</pre>
                <Button size="sm" variant="ghost" className="absolute right-1 top-1" onClick={() => { void navigator.clipboard?.writeText(snippet).then(() => setCopied(true)); }}>
                  {copied ? <Check className="h-4 w-4" /> : <Copy className="h-4 w-4" />}{copied ? t("about.ai.copied") : t("about.ai.copy")}
                </Button>
              </div>
            ) : v.executable_refused && <p className="mt-1 text-alarm">{t("about.ai.moveApp")}</p>}
            <p className="mt-1 text-xs text-muted">{t("about.ai.clientHint")}</p>
          </div>
          <div className="flex flex-wrap items-start gap-3">
            <Button size="sm" variant="ghost" {...chk} onClick={() => void runCheck()}><Stethoscope className="h-4 w-4" />{checking ? t("about.ai.checking") : t("about.ai.check")}</Button>
            {check && (check.failed
              ? <span className="text-sm text-alarm">{t("about.ai.checkFailed")}</span>
              : <div className="flex flex-col gap-1 text-sm">
                  <dl className="grid grid-cols-[auto_auto] gap-x-4">
                    {CHECKS.map((k) => <div key={k} className="contents"><dt className="text-muted">{t(`about.ai.result.${k}`)}</dt><dd>{codeText(check[k])}</dd></div>)}
                  </dl>
                  {checkedText && <span className="text-xs text-muted">{checkedText}</span>}
                </div>)}
          </div>
        </>
      )}
    </Panel>
  );
}
