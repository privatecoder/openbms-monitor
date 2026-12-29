import { useState } from "react";
import { useTranslation } from "react-i18next";
import { TriangleAlert, Wrench } from "lucide-react";
import { api, type Alerts } from "../api";
import { errorKey, pendingPackLabel, slaveCount } from "../maint";
import { decideUi, lockProps, type UiFacts } from "../locks";
import { Button } from "../components/ui/button";
import { sinceTime } from "../format";
import { seriesHolds, useRun } from "../flashRun";

const endpointText = (key: string) => key.replace(/^(serial|tcp):/, "");

/** Above every view: a master whose marker is on (until a read shows it off) and packs that may hang in their
 *  bootloader (until they answer again or the user confirms). Hidden during a flash: its own record is written
 *  before the restart. */
export function MaintBanner({ alerts, failed, flashing, onShow, onChanged }: {
  alerts: Alerts;
  /** the last load failed: the last known lines stay, with a note */
  failed: boolean;
  flashing: boolean;
  /** open the firmware view with this installation */
  onShow: (installation: string) => void;
  /** a release or confirmation changed the alerts */
  onChanged: () => void;
}) {
  const { t } = useTranslation();
  const [busy, setBusy] = useState<string | null>(null);
  const [confirming, setConfirming] = useState<number | null>(null);
  // „Latenten Marker verwerfen“ asks once more, like a pending record
  const [discarding, setDiscarding] = useState<string | null>(null);
  // „Master freigeben“ without a DIP slave count kept by the halt: the count is asked here, like in the panel
  const [asking, setAsking] = useState<{ installation: string; text: string } | null>(null);
  const [error, setError] = useState<{ at: string; text: string } | null>(null);
  const act = async (at: string, f: () => Promise<unknown>) => {
    setBusy(at); setError(null);
    try { await f(); setConfirming(null); setDiscarding(null); } catch (e) {
      const k = errorKey(e);
      // the kept count went away meanwhile: ask for it instead of only saying it is missing
      if (k.key === "maint.err.refused.expected-slaves-needed" && at.startsWith("m")) setAsking({ installation: at.slice(1), text: "" });
      else setError({ at, text: t(k.key, k.params) });
    }
    finally { setBusy(null); onChanged(); }
  };
  const release = (installation: string) => act(`m${installation}`, async () => {
    if ((await api.maintExpectedSlaves(installation)) === null) { setAsking({ installation, text: "" }); return; }
    await api.maintRelease(installation);
  });
  const releaseWith = (installation: string, n: number) => act(`m${installation}`, async () => {
    await api.maintRelease(installation, n);
    setAsking(null);
  });
  const err = (at: string) => error?.at === at && <p className="text-alarm">{error.text}</p>;
  const pending = flashing ? [] : alerts.pending;
  // what may be done now (`locks.ts`)
  const facts: UiFacts = { source: null, chosen: null, busy: busy !== null, flashRunning: flashing };
  // per installation: its series confirmed or running in the panel holds the release here too
  const run = useRun();
  const mf = (installation: string): UiFacts => ({ ...facts, seriesOpen: seriesHolds(run, installation) });
  if (!alerts.markers.length && !pending.length && !failed) return null;
  return (
    <div className="mb-6 space-y-2">
      {failed && <p role="alert" className="flex items-center gap-2 rounded-md border border-alarm p-3 text-sm font-medium text-alarm"><TriangleAlert className="h-4 w-4 shrink-0" />{t("maint.banner.notLoaded")}</p>}
      {pending.map((p) => (
        <div key={p.id} role="alert" className="flex items-start gap-3 rounded-md border border-alarm p-3 text-sm text-alarm">
          <TriangleAlert className="mt-0.5 h-4 w-4 shrink-0" />
          <div className="flex-1 space-y-1">
            <p className="font-medium">{t("maint.banner.pending", { pack: pendingPackLabel(p.pack), endpoint: endpointText(p.endpoint), since: sinceTime(p.since) })}</p>
            <p className="text-muted">{t("maint.banner.pendingHint", { pack: pendingPackLabel(p.pack) })}</p>
            {confirming === p.id && (
              <div className="flex flex-wrap gap-2">
                <Button variant="primary" size="sm" {...lockProps(decideUi("pending.clear", facts), t)} onClick={() => act(`p${p.id}`, () => api.maintClearPending(p.id))}>{t("maint.banner.pendingYes", { pack: pendingPackLabel(p.pack) })}</Button>
                <Button variant="secondary" size="sm" onClick={() => setConfirming(null)}>{t("maint.setup.cancel")}</Button>
              </div>
            )}
            {err(`p${p.id}`)}
          </div>
          {confirming !== p.id && <Button variant="secondary" size="sm" className="shrink-0" onClick={() => setConfirming(p.id)}>{t("maint.banner.pendingConfirm", { pack: pendingPackLabel(p.pack) })}</Button>}
        </div>
      ))}
      {alerts.markers.map((m) => (
        <div key={m.installation} role="status" className="flex items-start gap-3 rounded-md border border-discharge p-3 text-sm">
          <Wrench className="mt-0.5 h-4 w-4 shrink-0" />
          <div className="flex-1 space-y-1">
            <p className="font-medium">{t(m.latent ? "maint.banner.markerLatent" : "maint.banner.marker", { name: m.name, since: sinceTime(m.at) })}</p>
            <p className="text-muted">{t(m.latent ? "maint.banner.markerLatentHint" : "maint.banner.markerHint")}</p>
            {m.latent && discarding === m.installation && (
              <div className="space-y-1">
                <p>{t("maint.banner.discardExplain")}</p>
                <div className="flex flex-wrap gap-2">
                  <Button variant="primary" size="sm" {...lockProps(decideUi("marker.release", mf(m.installation)), t)} onClick={() => act(`m${m.installation}`, () => api.maintDiscardLatentMarker(m.installation))}>{t("maint.banner.discardYes")}</Button>
                  <Button variant="secondary" size="sm" onClick={() => setDiscarding(null)}>{t("maint.setup.cancel")}</Button>
                </div>
              </div>
            )}
            {!m.latent && asking?.installation === m.installation && (
              <div className="space-y-1">
                <p>{t("maint.banner.askSlaves")}</p>
                <div className="flex items-center gap-2">
                  <input type="number" min={0} max={15} value={asking.text} onChange={(e) => setAsking({ installation: m.installation, text: e.target.value })}
                    className="w-16 rounded border border-line bg-surface px-2 py-1" aria-label={t("maint.banner.askSlaves")} />
                  <Button variant="primary" size="sm" {...lockProps(decideUi("marker.releaseCount", { ...mf(m.installation), ready: slaveCount(asking.text) !== null }), t)}
                    onClick={() => { const n = slaveCount(asking.text); if (n !== null) void releaseWith(m.installation, n); }}>{t("maint.release")}</Button>
                  <Button variant="ghost" size="sm" onClick={() => setAsking(null)}>{t("maint.setup.cancel")}</Button>
                </div>
              </div>
            )}
            {err(`m${m.installation}`)}
          </div>
          <div className="flex shrink-0 gap-2">
            <Button variant="secondary" size="sm" onClick={() => onShow(m.installation)}>{t("maint.banner.show")}</Button>
            {/* a latent marker cannot be released under an image without 0x64: it can only be discarded */}
            {m.latent ? discarding !== m.installation && <Button variant="secondary" size="sm" {...lockProps(decideUi("marker.release", mf(m.installation)), t)} onClick={() => setDiscarding(m.installation)}>{t("maint.banner.discard")}</Button>
              : asking?.installation !== m.installation && <Button variant="secondary" size="sm" {...lockProps(decideUi("marker.release", mf(m.installation)), t)} onClick={() => void release(m.installation)}>{t("maint.release")}</Button>}
          </div>
        </div>
      ))}
    </div>
  );
}
