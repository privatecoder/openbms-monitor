import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Cable, X } from "lucide-react";
import { Sidebar } from "./views/Sidebar";
import { MaintBanner } from "./views/MaintBanner";
import { NameDialog } from "./views/NameDialog";
import { Firmware } from "./views/Firmware";
import { Dashboard } from "./views/Dashboard";
import { PackDetail } from "./views/PackDetail";
import { Cells } from "./views/Cells";
import { Diagnosis } from "./views/Diagnosis";
import { ParametersView, showStoredParameters } from "./views/Parameters";
import { History } from "./views/History";
import { Installations } from "./views/Installations";
import { About } from "./views/About";
import { HelpProvider, helpTitle } from "./help";
import { useLiveData } from "./store";
import { packFresh } from "./freshness";
import { useMaint } from "./maintStore";
import { useWiringSync } from "./wiring";
import { movePackSelections, type ConnectPlan } from "./connCheck";
import { reloadSettings } from "./installData";
import { usePollPairsSync } from "./pairs";
import { api, isDemo, type Bus } from "./api";
import { useSource } from "./source";
import { decideUi } from "./locks";
import { defaultName, type Monitor } from "./maint";
import i18n from "./i18n";
import { notifyTexts } from "./notifications";
import { startUpdateChecks } from "./update";
import { getRun, held, listenRun, useRun } from "./flashRun";
import { isSim } from "./simMode";
import { packNo } from "./format";

const demoPack = isDemo || isSim ? new URLSearchParams(location.search).get("pack") : null;
const demoView = isDemo || isSim ? new URLSearchParams(location.search).get("view") : null;
// views listed in the sidebar only while "show maintenance functions" is on
const MAINT_VIEWS = ["diag", "params", "firmware"];

/** „Andere Platine an Adresse 07 (Seriennummer …)?“: a serial read found another board than the place had. */
type BoardNotice = { address: number; serial: string; previous: string };

export default function App() {
  const { t } = useTranslation();
  const live = useLiveData();
  // the backend words its notifications in the UI's language
  useEffect(() => {
    if (!isDemo) void api.notifyTexts(notifyTexts(t, (id) => helpTitle(id, i18n.language))).catch(() => {});
  }, [i18n.language]); // eslint-disable-line react-hooks/exhaustive-deps
  const maint = useMaint();
  // the installation drives everything stored (null: „Nur ansehen“); it cannot change while connected
  const scope = maint.installation;
  // the backend's bus rule follows the installation shown (`wiring.rs`)
  useWiringSync(scope);
  // the pack selection earlier versions remembered per installation in this browser becomes its setting, once
  const ids = maint.installations.map((i) => i.id).join(",");
  useEffect(() => {
    if (isDemo || !maint.loaded || !ids) return;
    void movePackSelections(ids.split(","), (id, sel) => api.installationPacksInit(id, sel)).then((asked) => { if (asked) reloadSettings(); });
  }, [maint.loaded, ids]);
  usePollPairsSync(scope);
  const [connected, setConnected] = useState(false);
  // over the add-on's feed (MQTT) the views that talk to a BMS show the stored data only, or say why not
  const source = useSource();
  const talk = decideUi("bms.talk", { source: connected ? source : null, chosen: scope }).visible;
  const noBms = <div className="flex h-full max-w-md flex-col justify-center gap-3 text-lg text-muted"><Cable className="h-8 w-8" strokeWidth={1.5} aria-hidden />{t("feed.noBms")}</div>;
  const [bus, setBus] = useState<Bus | null>(null);
  const [view, setView] = useState(demoView ?? "dashboard");
  useEffect(() => { startUpdateChecks(); }, []);
  // the firmware run lives here, not in its view: its end event is taken whatever view is open (`flashRun.ts`)
  useEffect(() => listenRun(api), []);
  const run = useRun();
  const flashing = held(run);
  useEffect(() => { if (run.last) void maint.loadLists(); }, [run.last?.id]); // eslint-disable-line react-hooks/exhaustive-deps
  // „Wieder verbinden“ of the post-flash check: the sidebar connects once per request
  const [connectRequest, setConnectRequest] = useState<{ n: number; key: string } | null>(null);
  // what the sidebar would connect now, for the post-flash check to show and decide alike
  const [plan, setPlan] = useState<ConnectPlan | null>(null);
  const [boards, setBoards] = useState<BoardNotice[]>([]);
  // counts actions the user starts in the firmware view or the pack bus panel: the sidebar's wait for a busy port stops
  const [userActions, setUserActions] = useState(0);
  const userAction = () => setUserActions((n) => n + 1);
  // a screenshot link straight into a maintenance view (demoView) shows that view
  const [maintenance, setMaintenance] = useState(() => localStorage.getItem("maint.enabled") === "1" || MAINT_VIEWS.includes(demoView ?? ""));
  const [pack, setPack] = useState<number | null>(demoPack !== null ? Number(demoPack) : null);
  const current = pack !== null ? live.packs[pack] : undefined;
  // what the monitor connection is doing, for the sidebar: three distinct "not connected" texts
  const [monitor, setMonitor] = useState<Monitor>("offline");
  // the app stopped the monitor itself (firmware view, pack bus panel): "paused for maintenance", no lost connection
  const monitorStopped = () => { live.reset(); setConnected(false); setPack(null); setMonitor((m) => (m === "connected" ? "paused" : m)); };
  const onMonitorStopped = useRef(monitorStopped);
  onMonitorStopped.current = monitorStopped;
  useEffect(() => {
    const un = api.onMonitorStopped(() => onMonitorStopped.current());
    return () => { un.then((f) => f()); };
  }, []);

  const enableMaintenance = () => { localStorage.setItem("maint.enabled", "1"); setMaintenance(true); };
  // every way to another view, and the maintenance switch, passes this one guard: never while a flash holds the port
  // (read at the call, not from a render that may be older)
  const mayNavigate = () => !decideUi("app.navigate", { source: null, chosen: null, portHeld: held(getRun()) }).locked;
  const navigate = (v: string) => { if (!mayNavigate()) return; setView(v); setPack(null); };
  const switchMaintenance = (v: boolean) => {
    if (!mayNavigate()) return;
    localStorage.setItem("maint.enabled", v ? "1" : "0"); setMaintenance(v); if (!v && MAINT_VIEWS.includes(view)) setView("dashboard");
  };
  // the banner's „Anzeigen“: the firmware view with the pack bus panel of that installation. Another installation than
  // the connected one ends the connection first: the choice and the connection always belong together.
  const show = async (id: string) => {
    if (!mayNavigate()) return;
    await maint.switchTo(id);
    enableMaintenance(); navigate("firmware");
  };
  const packList = Object.keys(live.packs).map(Number).sort((a, b) => a - b);
  // the packs answering now (fresh telemetry or status): the connect message drops gaps that have answered since
  const answering = packList.filter((a) => { const f = packFresh(live.packs[a], Date.now()); return f.telemetry || f.status; });

  return (
    <HelpProvider>
      <div className="flex h-full bg-bg text-ink">
        <Sidebar
          userActions={userActions}
          connected={connected}
          paused={monitor === "paused"}
          maint={maint}
          packs={packList}
          answering={answering}
          // the connection lives while valid answers come: pack readings or status, or the master's system values (CAN socket)
          lastUpdate={Math.max(0, live.system?.updated ?? 0, ...Object.values(live.packs).map((p) => Math.max(p.updated, p.statusUpdated)))}
          locked={flashing}
          maintenance={maintenance}
          setMaintenance={switchMaintenance}
          view={view}
          setView={navigate}
          connectRequest={connectRequest}
          onPlan={setPlan}
          onPacksAdded={live.addPacks}
          onConnected={(found, b) => { live.setDevices(found); setBus(b); setConnected(true); setMonitor("connected"); setBoards([]); if (!isDemo) setPack(null); }}
          onDevices={live.addDevices}
          onSerials={live.setSerials}
          onBoard={(n) => setBoards((list) => [...list.filter((x) => x.address !== n.address), n])}
          onDisconnected={(lost) => { live.reset(); setConnected(false); setPack(null); setMonitor(lost ? "lost" : "offline"); }}
        />
        <main className="flex-1 overflow-y-auto px-10 py-10">
          <MaintBanner alerts={maint.alerts} failed={maint.alertsFailed} flashing={flashing} onChanged={() => void maint.loadLists()} onShow={(id) => void show(id)} />
          {boards.map((b) => (
            <div key={b.address} role="status" className="mb-3 flex items-start gap-3 rounded-md border border-discharge p-3 text-sm">
              <p className="flex-1">{t("inst.otherBoard", { pack: packNo(b.address), serial: b.serial, previous: b.previous })}</p>
              <button className="text-muted hover:text-ink" aria-label={t("inst.dismiss")} title={t("inst.dismiss")} onClick={() => setBoards((l) => l.filter((x) => x !== b))}><X className="h-4 w-4" /></button>
            </div>
          ))}
          {maint.naming && <NameDialog suggested={defaultName(maint.installations, i18n.t("maint.picker.base"))} onConfirm={maint.create} onCancel={() => maint.setNaming(false)} />}
          {view === "firmware" && maintenance && !decideUi("view.busTools", { source, chosen: scope }).visible ? (
            noBms
          ) : view === "firmware" && maintenance ? (
            <Firmware connected={connected} bus={bus} plan={plan} answering={answering} onParams={() => navigate("params")} maint={maint} onBack={() => navigate("dashboard")} onEditPorts={() => navigate("installations")} onUserAction={userAction} onReconnect={(key) => setConnectRequest((r) => ({ n: (r?.n ?? 0) + 1, key }))} />
          ) : view === "installations" ? (
            <Installations maint={maint} connected={connected}
              onParameters={(id) => { if (!mayNavigate()) return; showStoredParameters(); void maint.switchTo(id).then(() => { enableMaintenance(); navigate("params"); }); }} />
          ) : view === "about" ? (
            <About />
          ) : view === "cells" ? (
            <Cells />
          ) : view === "history" ? (
            <History installation={maint.current} connected={talk} bus={bus} packs={packList} />
          ) : view === "params" && maintenance ? (
            <ParametersView connected={talk} bus={bus} installation={maint.current} packs={packList} onMarkerChanged={() => void maint.loadLists()} />
          ) : !connected ? (
            <div className="flex h-full max-w-md flex-col justify-center gap-3 text-lg text-muted"><Cable className="h-8 w-8" strokeWidth={1.5} aria-hidden />{t("dash.empty")}</div>
          ) : view === "diag" && maintenance && !decideUi("view.busTools", { source, chosen: scope }).visible ? (
            noBms
          ) : view === "diag" && maintenance ? (
            <Diagnosis packs={live.packs} scope={scope} />
          ) : current ? (
            <PackDetail p={current} bus={bus} multi={Object.keys(live.packs).length > 1} onBack={() => setPack(null)} scope={scope} packs={live.packs} />
          ) : (
            <Dashboard packs={live.packs} system={live.system} scope={scope} onOpen={setPack} />
          )}
        </main>
      </div>
    </HelpProvider>
  );
}
