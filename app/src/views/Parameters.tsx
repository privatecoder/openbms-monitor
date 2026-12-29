import { decideUi, type UiAction, type UiFacts, type WriteKind, actLocked, lockProps } from "../locks";
import { AccessMatrix } from "../components/AccessMatrix";
import { Fragment, useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Archive, Download, FileUp, FolderOpen, History, PenLine, RotateCw, SlidersHorizontal, TriangleAlert, X } from "lucide-react";
import { api, isDemo, linkNow, type Bus, type Installation, type PackPatch, type ParamWrite } from "../api";
import { Button } from "../components/ui/button";
import { Panel } from "../components/ui/card";
import { InfoIcon, helpTitle, useHelpEntry } from "../help";
import { GuideButton } from "../guides";
import { cn } from "../lib/utils";
import { BM_NAMES, GROUPS, KEYS, SWITCH_BITS, UNITS, decimals, deviating, exportName, fmtParam, fromPack, otherBank, unlinked, parseExport, refreshedStored, takeNewer, toExport, withFile, withHistory, withPlaceholders, type Parameters, type Source } from "../params";
import { afterUart1Write, replacePack, updateRequest, reconcile, holds, replacedBoards, sameBoard, shownRequest, withRequest, capacityResets, blockers, keepProof, capacityEffects, changeFor, changeOf, changes, fromRaw, fullRequests, notTaken, planTarget, rawsOf, retained, sameBlock, switchDiff, takeOver, toWire, RATED_INDEX, SERIES_INDEX, type Change, type Raws, type Requested, type TargetPlan, type Wire } from "../paramWrite";
import { attemptAgain, failure, outcomeOf, runSeries, unclearWrites, RETRY_PAUSE_MS, type Outcome, type PackResult, type SeriesEnd } from "../multiWrite";
import { EditBar, EditCell, EditSwitch, RefusedPanel, badInput, type Edit, type Full, type Note, type Refused } from "../components/ParamEdit";
import { MultiConfirm, SeriesPanel, TargetPicker, type Row } from "../components/MultiWrite";
import { SerialLine } from "../components/SerialWrite";
import { NameLine } from "../components/NameWrite";
import { useUnchecked } from "../bank";
import { useCellDb } from "../cells/store";
import { useAssignments, type Assignment } from "../cells/packCheck";
import { SERIES, paramFindings, paramLimits, type ParamLevel, type ParamLimit } from "../cells/paramCheck";
import { Segmented } from "../components/PackPicker";
import { ClockLine, usePackChoice } from "../components/BmsClock";
import { CalibrationSection, CanProtocolLine } from "../components/Calibration";
import { HardStopLine } from "../components/HardStopLine";
import { CclFeedSection, CclStepSection } from "../components/CclStep";
import { DiagnosisLine } from "../components/DiagnosisLine";
import { RemoteDiagnosis } from "../components/RemoteDiagnosis";
import { withHardStop } from "../access";
import { PackControlSection } from "../components/PackControl";
import { MarkerSection } from "../components/MarkerControl";
import { errorText, packBusy, uart1Error, writeError } from "../control";
import { latestOnly, masterMayPoll } from "../maint";
import { cutoffBits, cutoffRowLabel, gateBits, gateRowLabel, getProfile, inverseG0, keepMask, positivePatch, TAKE_OVER_KEEP, LOCK_BIT, lockChanged, packLockActive, selfLock, switchOn, useProfile, writeLocked } from "../profile";
import { usePackProbes } from "../packProbes";
import { channelOf, controlHint, controlMode, controlOffers, packCutoff, packFirmware, powerLocked } from "../power";
import { accessHint, factsOf, EXT_MIN, offerable, positiveBuild } from "../access";
import { MasterHead, PackPicker, PackScope, StatusLine } from "../components/Section";
import { FullDetectFeedLine, FullDetectSection } from "../components/FullDetectSection";
import { fdRevision } from "../fullDetect";
import { cellName, config } from "./CellAssign";
import { confirmIdentity } from "../identity";
import { numUpTo, packNo } from "../format";

/** The writes after which the full detection's section reads again. */
const FD_RELEVANT = ["params", "multi", "hs", "serial"] as const;


// kept while the app runs, so switching views does not drop what was read; `keptLink` is the site and connection it
// was read on: after a change the pack columns stay for comparison but can no longer be edited
let kept: Source[] = [];
let keptLink = "";
// refusals whose switches are still live, per site and address (see Refused); they outlive a view switch
const keptRefused = new Map<string, Refused>();
// writes without a read-back, per site and address and there per board (`withRequest`), until a read of the same board
// compared them (`reconcile`); apart from the columns, so a failed or full read keeps them
const keptRequested = new Map<string, Requested[]>();
/** Records an unconfirmed write under the site it was sent for, whatever the view shows by the time the answer came. */
const keepRequest = (site: string, a: number, r: Requested) => keptRequested.set(`${site}|${a}`, withRequest(keptRequested.get(`${site}|${a}`) ?? [], r));
const unlink = unlinked;
/** A pack column from a read, tagged with the link it was read on and, over the CAN socket, its path. */
// a stored or file column without a patch proof: its Group0 patch bits are shown raw, never with a function name
const rawGate = (c: Source) => c.kind !== "pack" && !c.read?.patch;
const packCol = (p: Parameters, address: number, link: string, path?: "uart1"): Source => ({ ...fromPack(p, address), link, at: Date.now(), ...(path ? { path } : {}) });
// the datasheet chosen for the check; null = follow the packs' cell type
let keptRef: Assignment | "none" | null = null;
// the installations view's link to the stored state: the view opens with those columns
let wantStored = false;
// the newest „Letzter Stand“ load; an older one's answer is dropped
const storedLoads = latestOnly();
export function showStoredParameters() { wantStored = true; }

/** The cell type most packs have, as the default datasheet for the check. */
function commonAssignment(assigned: Record<number, Assignment>): Assignment | undefined {
  const count = new Map<string, { a: Assignment; n: number }>();
  for (const a of Object.values(assigned)) {
    const k = `${a.cell}|${a.parallel}`;
    count.set(k, { a, n: (count.get(k)?.n ?? 0) + 1 });
  }
  return [...count.values()].sort((x, y) => y.n - x.n)[0]?.a;
}

/** Read the packs' parameters (RS485-1/2, or the CAN socket of a pack with the patched parameter service), show the stored state of the chosen installation, or open BatteryMonitor
 *  exports, and compare them side by side. Editing needs a connection with that installation. */
export function ParametersView({ connected, bus, packs, installation, onMarkerChanged }: { connected: boolean; bus: Bus | null; packs: number[]; installation: Installation | null; onMarkerChanged?: () => void }) {
  const { t, i18n } = useTranslation();
  const db = useCellDb();
  const site = installation?.id ?? "";
  const { assigned } = useAssignments(installation?.id ?? null);
  const [refChoice, setRefChoiceState] = useState(keptRef);
  const setRef = (r: Assignment | "none" | null) => { keptRef = r; setRefChoiceState(r); };
  const common = commonAssignment(assigned);
  const ref = refChoice === "none" ? undefined : refChoice ?? common;
  const refCell = ref ? db.entries.find((e) => e.cell.id === ref.cell)?.cell : undefined;
  // a reconnect to the same installation is another connection as well
  const link = `${site}|${connected ? linkNow() : "-"}`;
  const [sources, setSourcesState] = useState<Source[]>(() => {
    if (keptLink !== link) {
      // another installation: its read and stored columns go (they describe its packs); opened exports stay
      if (otherBank(keptLink.split("|")[0], site, connected)) kept = kept.filter((x) => x.kind === "file");
      kept = unlink(kept); keptLink = link;
    }
    return kept;
  });
  const setSources = (f: (s: Source[]) => Source[]) => setSourcesState((s) => (kept = f(s)));
  const [reading, setReading] = useState<{ address: number; n: number; of: number } | null>(null);
  const [onlyDiff, setOnlyDiff] = useState(false);
  const [saved, setSaved] = useState<{ path: string } | { error: string } | null>(null);
  const file = useRef<HTMLInputElement>(null);
  // one pack for the clock, the CAN protocol, the calibration and the control
  const [chosen, setChosen] = usePackChoice(packs);
  // what the app writes over this connection's channel (`access.json`); „Nur ansehen“ writes nothing to a pack. The CAN
  // socket's parameter service needs the patch (each column's proof and the backend's identity check before every write
  // decide per pack)
  const channel = channelOf(bus);
  const paramWritable = connected && (isDemo || (!!channel && offerable("write-parameters", channel, factsOf({ installation: !!installation, patch: { kind: "version", version: EXT_MIN }, address: 1 }))));
  const path = bus === "can" && !isDemo ? "uart1" as const : undefined;
  // the chosen pack's firmware as this connection proved it (over the CAN socket the master by the profile, a slave by
  // its own 64/03), with the lock bit of the newest state seen: what the catalog offers for it
  const profile = useProfile();
  const [probes] = usePackProbes();
  const fwOf = (a: number) => packFirmware(a, profile, probes[a]);
  // image flags and read capabilities: this connection's own finding first; a negative one (no supported patch now)
  // outweighs what an older column was read under, so no feature of the earlier build stays offered
  // the chosen pack has no supported patch on this connection (its own 64/03 said so): no EXT feature line at all
  const negative = chosen !== null && fwOf(chosen).patch.kind === "none";
  const flagsOf = (a: number) => { const f = fwOf(a); return f.patch.kind === "none" ? null : f.flags ?? targetRead(a)?.patch?.caps.flags; };
  const capsOf = (a: number) => { const f = fwOf(a); return f.patch.kind === "none" ? null : f.caps ?? targetRead(a)?.patch?.caps.read_caps; };
  // Group0 bit 3 at 1 allows power in the pack's proven build (this connection's identity, else its column's proof)
  const posOf = (a: number) => positiveBuild(fwOf(a).patch, fwOf(a).flags) || positivePatch(targetRead(a)?.patch);
  const lockOf = (a: number) => powerLocked(a, inverseG0(targetRead(a)?.function_switches[0], posOf(a)), profile);
  const where = { connected, bus, demo: isDemo, installation: !!installation, fw: chosen !== null ? fwOf(chosen) : packFirmware(null, profile, undefined) };
  const offers = controlOffers(where);
  const ctlMode = controlMode(where);
  // a CAN socket write that found the same board still listed at another address it could not check there: the
  // explicit, confirmed „no longer there“ for that entry
  // `gen`: the connection the finding came from (the action is refused on another one, and dropped on a link change)
  const [gone, setGone] = useState<{ address: number; board: number; at: number | null; gen: number; armed: boolean } | null>(null);
  // one write at a time; the pack picker stays put while one runs, so no answer lands on another pack
  // `multi`: a parameter write to several packs, from its confirmation to its last pack (also while it waits)
  const [writing, setWriting] = useState({ clock: false, can: false, cal: false, params: false, serial: false, name: false, ctl: false, marker: false, multi: false, hs: false, ccl: false, fd: false });
  const busyFor = (k: keyof typeof writing) => (b: boolean) => setWriting((w) => (w[k] === b ? w : { ...w, [k]: b }));
  // every end of a write that can change the full detection's limits, release or board (parameters, several packs, the
  // hard stop in Group0, the serial numbers; confirmed or not): its section reads again. A clock or name write does not
  // touch them, and its own save reads back by itself.
  const [writeEnds, setWriteEnds] = useState(0);
  const running = useRef(0);
  useEffect(() => {
    const n = FD_RELEVANT.filter((k) => writing[k]).length;
    if (n < running.current) setWriteEnds((x) => x + 1);
    running.current = n;
  }, [writing]);

  // one pack column is edited at a time; its write runs under the same lock as the other writes
  const [edit, setEdit] = useState<Edit | null>(null);
  const [full, setFull] = useState<Full>(null);
  // the full-capacity reads of the editor: only the newest one, for the pack still edited, may set `full`
  const fullReqs = useRef(fullRequests());
  const editing = useRef<number | undefined>(undefined);
  editing.current = edit?.address;
  const [note, setNote] = useState<{ address: number; note: Note } | null>(null);
  // packs a write went to without a serial to check the bank with (this connection)
  const unchecked = useUnchecked();
  // the edit to further packs: the packs picked, the run's confirmation and its progress and result
  const [picking, setPicking] = useState(false);
  const [targets, setTargets] = useState<number[]>([]);
  // per plan the patch proof its kept bits came from (a retry masks its fresh read the same way) and the source's
  // switch changes it keeps; `serial`: the board it was planned for (its write and retries need that one)
  const [confirm, setConfirm] = useState<{ plans: (TargetPlan & { patch: PackPatch | null | undefined; kept: Change[]; serial: string | null })[]; skipped: Row[]; capacity: { resets: number[]; unknown: number[] } | null; reading: number | null } | null>(null);
  // `attempt`: the current pack's attempt, of `tries` at most
  const [runState, setRunState] = useState<{ rows: Row[]; current: number | null; attempt: number; tries: number; paused: number | null; end: SeriesEnd | null } | null>(null);
  // what may be done now (`locks.ts`): one write at a time, nothing while a read or an edit runs where it would collide
  const pf: UiFacts = { source: null, chosen: null, writes: writing, reading: !!reading, editing: edit?.address ?? null, pausedAt: runState?.paused ?? null,
    canReadParams: connected && (bus === "pack" || bus === "can" || isDemo) && packs.length > 0 };
  const lockedFor = (a: UiAction, more: Partial<UiFacts> = {}) => decideUi(a, { ...pf, ...more }).locked;
  const section = (k?: WriteKind) => lockedFor("params.section", { section: k, address: chosen });
  const readWhy = decideUi("params.read", pf).reason;
  const canRead = !lockedFor("params.read");
  const prepTicket = useRef(0);
  const cancelled = useRef(false);
  const resume = useRef<((goOn: boolean) => void) | null>(null);
  // leaving the view ends a run before its next pack (a waiting one too), so nothing writes on unseen
  useEffect(() => () => { cancelled.current = true; resume.current?.(false); prepTicket.current++; }, []);
  // another installation or a new connection: what was read no longer belongs to the packs on the bus
  useEffect(() => {
    if (keptLink === link) return;
    // another installation: its read and stored columns go (they describe its packs); opened exports stay
    if (otherBank(keptLink.split("|")[0], site, connected)) { setSources((s) => s.filter((x) => x.kind === "file")); setStoredNote(null); }
    keptLink = link;
    setSources(unlink); setEdit(null); setNote(null); setGone(null);
    // a run waiting at a refusal ends; one being prepared is dropped
    resume.current?.(false); if (confirm) cancelPrepare(); setPicking(false); setTargets([]);
  }, [link]); // eslint-disable-line react-hooks/exhaustive-deps

  // the stored state of every place (newest block of its current board), after the stored columns of before
  const [storedNote, setStoredNote] = useState<string | null>(null);
  // `refresh`: after a read, only the stored columns already shown take their place's newest block, without a note
  const loadStored = async (refresh = false) => {
    if (!installation) return;
    // a refresh takes no ticket, so it never drops a click's load; it only updates columns shown, with newer blocks
    const ticket = refresh ? null : storedLoads.begin(), id = installation.id;
    // a late answer for another installation (or a superseded load) must not put its columns into this one
    const current = () => (ticket === null || storedLoads.accepts(ticket)) && keptLink.split("|")[0] === id;
    if (!refresh) setStoredNote(null);
    try {
      const rows = await api.installationSnapshots(id);
      if (!current()) return;
      setSources((s) => refreshedStored(s, rows, !refresh));
      if (refresh) return;
      // said also when the columns were there already, so a click visibly did something
      const newest = rows.reduce((m, r) => Math.max(m, r.at), 0);
      setStoredNote(rows.length
        ? t("par.storedLoaded", { count: rows.length, at: new Date(newest).toLocaleString(i18n.language, { dateStyle: "short", timeStyle: "short" }) })
        : t("par.storedNone"));
    } catch (e) { if (current() && !refresh) setStoredNote(String(e)); }
  };
  // a read keeps a new block for its place: stored columns shown follow it (the read is async, so the state goes by ref)
  const storedShown = useRef(false);
  storedShown.current = sources.some((x) => x.kind === "stored");
  const refreshStored = () => { if (storedShown.current) void loadStored(true); };
  // from the installations view, or nothing shown yet without a connection
  useEffect(() => {
    if (installation && (wantStored || (!connected && !sources.length))) { wantStored = false; void loadStored(); }
  }, [installation?.id]); // eslint-disable-line react-hooks/exhaustive-deps

  const [, rerender] = useState(0);
  const refusedOf = (a: number) => keptRefused.get(`${site}|${a}`) ?? null;
  const setRefused = (a: number, r: Refused | null) => {
    if (r) keptRefused.set(`${site}|${a}`, r); else keptRefused.delete(`${site}|${a}`);
    rerender((n) => n + 1);
  };
  /** A read of a pack with a pending refusal: once it shows the stored block again (restart), the pack is free. */
  const seen = (a: number, p: Parameters) => { const r = refusedOf(a); if (r && sameBlock(p, r.stored)) setRefused(a, null); };
  const requestsOf = (a: number | undefined) => (a === undefined ? [] : keptRequested.get(`${site}|${a}`) ?? []);
  const requestOf = (a: number | undefined) => shownRequest(requestsOf(a), linkNow());
  // one request of the address replaced (`next`) or settled (null); the others (other boards) stay
  const setRequested = (a: number, req: Requested, next: Requested | null) => {
    const rest = updateRequest(requestsOf(a), req, next);
    if (rest.length) keptRequested.set(`${site}|${a}`, rest); else keptRequested.delete(`${site}|${a}`);
    rerender((n) => n + 1);
  };
  // the pack's last write is open on this connection: no edit, copy, target or second write until a read compared it
  const held = (a: number | undefined) => requestsOf(a).some((r) => holds(r, linkNow()));
  // every read of a pack with an open write compares, whichever path brought it (read all, one column, a re-read after
  // a name write or ein/aus, a retry); a read of another board, or one that cannot name the known board, does not
  useEffect(() => {
    for (const c of sources) {
      if (c.kind !== "pack" || c.address === undefined || !c.read || c.error) continue;
      const a = c.address;
      for (const req of requestsOf(a)) {
        const r = reconcile(req, c.read, c.link, c.at);
        if (r.kind === "wait") continue;
        if (r.kind !== "match") {
          // this read is looked at once (its time becomes the bar for the next one); without the board it still holds
          setRequested(a, req, { ...req, ...(r.kind === "noBoard" ? {} : { stale: r.kind }), at: c.at! });
          if (r.kind === "otherBoard") setNote({ address: a, note: { text: t("pw.unverifiedOtherBoard"), error: true } });
          if (r.kind === "noBoard") setNote({ address: a, note: { text: t("pw.noBoard"), error: true } });
          continue;
        }
        setRequested(a, req, null);
        setSources((s) => s.map((x) => (x.id === c.id && x.at === c.at ? { ...x, notTaken: x.notTaken ?? r.notTaken } : x)));
        const n = r.notTaken.params.size + r.notTaken.switches.size;
        setNote({ address: a, note: { text: n ? t("pw.verifyMissed", { count: n }) : t("pw.verifyDone"), error: n > 0 } });
        // an edit left open moves onto what the pack holds now
        rebaseEdit(a, c.read);
      }
    }
  }, [sources]); // eslint-disable-line react-hooks/exhaustive-deps

  // an edit, and a run's confirmation with its capacity check, belong to the boards they were made for: a read of
  // another board at one of those addresses discards them (a later write would go to that other board)
  useEffect(() => {
    const replaced = (a: number, serial: string | null) => replacedBoards([{ address: a, serial }], sources, linkNow()).length > 0;
    if (edit && replaced(edit.address, edit.serial)) {
      setEdit(null); setFull(null); setPicking(false); setTargets([]);
      if (confirm) cancelPrepare();
      setNote({ address: edit.address, note: { text: t("pw.editOtherBoard"), error: true } });
    } else if (confirm && confirm.plans.some((p) => replaced(p.address, p.serial))) cancelPrepare();
  }, [sources]); // eslint-disable-line react-hooks/exhaustive-deps

  const replace = (next: Source) => {
    setSources((s) => s.map((x) => (x.id === next.id ? replacePack(x, next) : x)));
    if (next.path === "uart1" && next.address !== undefined && next.read?.bms_serial &&
        next.read.bms_serial !== sources.find((c) => c.id === next.id)?.read?.bms_serial) void loadHistory(next.address, next.read);
  };
  // last write and the parameters it replaced, kept per installation and pack in the history database
  // the answer belongs to the link it was asked on (`withHistory`): a late one after a change is dropped
  const loadHistory = (address: number, read = sources.find((x) => x.id === `pack-${address}`)?.read) => {
    if (!read || (path && !read.bms_serial)) return;
    const l = linkNow();
    return api.paramHistory(address, read.bms_serial ?? null).then(
      (h) => { if (linkNow() === l) setSources((s) => withHistory(s, address, l, read, h)); },
      () => {},
    );
  };

  // the packs on the bus show as empty columns („nicht gelesen“) before a read, so one can be read alone; they go with
  // the connection
  const readsBus = connected && (bus === "pack" || bus === "can" || isDemo);
  useEffect(() => {
    setSources((s) => withPlaceholders(s, packs, readsBus));
  }, [link, readsBus, packs.join(",")]); // eslint-disable-line react-hooks/exhaustive-deps

  /** One pack's read on link `l`: its column, or one with the error; null once the link changed (the answer is dropped). */
  const readPack = async (address: number, l: string): Promise<Source | null> => {
    try {
      const p = await api.parameters(address);
      if (linkNow() !== l) return null;
      // over the CAN socket only a block of an identified board is stored (EMU1101-EXT), so only then is there a last write
      const next = packCol(p, address, l, path); seen(address, p); void loadHistory(address, p);
      // the name as the pack reports it now: also the pack view's header
      confirmIdentity(address, { name: p.device_name }, l);
      return next;
    } catch (e) {
      if (linkNow() !== l) return null;
      return { id: `pack-${address}`, kind: "pack", address, label: packNo(address), error: String(e) };
    }
  };

  const read = async () => {
    setSaved(null); setRunState(null);
    const ids = new Set(packs.map((a) => `pack-${a}`));
    // columns appear at once, in pack order before the opened files, and fill as the answers come in
    setSources((s) => [...packs.map((a) => ({ id: `pack-${a}`, kind: "pack" as const, address: a, label: packNo(a) })), ...s.filter((x) => !ids.has(x.id))]);
    // the read belongs to the link it began on: an answer after a change is dropped, the rest not read
    const l = linkNow();
    for (const [n, address] of packs.entries()) {
      setReading({ address, n: n + 1, of: packs.length });
      const next = await readPack(address, l);
      if (!next) break;
      setSources((s) => s.map((x) => (x.id === next.id ? next : x)));
    }
    setReading(null);
    refreshStored();
  };

  /** „Neu lesen“ of one column: that pack alone, its column replaced in place (also one of an earlier read or error).
   *  After a write whose read-back failed the read is compared with what was sent (the effect above). */
  const readOne = async (address: number) => {
    setSaved(null);
    const id = `pack-${address}`, l = linkNow();
    setSources((s) => s.map((x) => (x.id === id ? { id, kind: "pack" as const, address, label: packNo(address) } : x)));
    setReading({ address, n: 1, of: 1 });
    const next = await readPack(address, l);
    if (next) setSources((s) => s.map((x) => (x.id === id ? next : x)));
    setReading(null);
    refreshStored();
    return next;
  };
  /** „Ziel jetzt lesen“ in the multi-write picker: that pack alone, only read (the user ticks it then, so a late answer
   *  never changes the selection). The edit stays open; writing waits while the read runs. */
  const readTarget = (address: number) => void readOne(address);

  /** After a restart (a refused write's live switches are gone then) or ein/aus (the lock state, Group0 bit 5): the pack's column, if shown, is read again. */
  const rereadPack = (address: number) => {
    if (!sources.some((x) => x.id === `pack-${address}`)) return;
    const l = linkNow();
    setReading({ address, n: 1, of: 1 });
    // an open edit of this pack moves onto the state now (bit 5 after ein/aus), the user's changes stay on top of it
    api.parameters(address).then((p) => { if (linkNow() === l) { replace(packCol(p, address, l, path)); seen(address, p); rebaseEdit(address, p); refreshStored(); } },
      (e) => {
        // the column (and an open edit of it) shows the lock state before the action: marked unclear until a read
        if (linkNow() === l) setSources((s) => s.map((x) => (x.id === `pack-${address}` ? { ...x, lockUnclear: true } : x)));
        setNote({ address, note: { text: t("ctl.reread", { pack: packNo(address), err: errorText(e, t) }), error: true } });
      }).finally(() => setReading(null));
  };
  /** A read after a name write: the pack's column (a read of this link), an open edit moves onto it. */
  const nameRead = (address: number, p: Parameters | null, written: boolean) => {
    const l = linkNow();
    if (!sources.some((x) => x.id === `pack-${address}` && x.link === l)) return;
    if (p) { replace(packCol(p, address, l, path)); seen(address, p); rebaseEdit(address, p); }
    // the name's A1 is the pack's newest write: „Vorheriger Stand“ and „zuletzt geschrieben“ follow it
    if (written) void loadHistory(address, p ?? undefined);
    if (p || written) refreshStored();
  };
  // P79 (SOC protection) and P58 of the chosen pack for „Steuern“: only from its read on this connection (a column of
  // before or a stored state may be another board's); without one the section reads the pack itself
  const valueOf = (a: number | null, i: number) => (a === null ? null : targetRead(a)?.parameters[i]?.value ?? null);
  const p79Of = (a: number | null) => valueOf(a, 79);

  const open = async (files: FileList | null) => {
    for (const f of Array.from(files ?? [])) {
      const src = parseExport(await f.text(), f.name);
      setSources((s) => withFile(s, src));
    }
    if (file.current) file.current.value = "";
  };

  const save = async (s: Source) => {
    if (!s.read) return;
    try { setSaved({ path: await api.saveParameters(exportName(s.read.address), toExport(s.read)) }); }
    catch (e) { setSaved({ error: String(e) }); }
  };

  // „Dieses Pack hat die Patch-Funktionen“ for a CAN socket column, bound to String 2 read now; and taking a proof back
  const withPatch = (c: Source, patch: Parameters["patch"]) =>
    setSources((s) => s.map((x) => (x.id === c.id && x.read ? { ...x, read: { ...x.read, patch } } : x)));
  const confirmPatch = async (c: Source) => {
    const gen = getProfile()?.gen;
    if (!installation || c.address === undefined || !c.read?.bms_serial || gen === undefined) return;
    try { withPatch(c, await api.patchProofConfirm(installation.id, c.address, c.read.bms_serial, gen)); }
    catch (e) { setNote({ address: c.address, note: { text: errorText(e, t), error: true } }); }
  };
  const revokePatch = async (c: Source) => {
    if (!installation || c.address === undefined) return;
    try { await api.patchProofRevoke(installation.id, c.address); withPatch(c, null); }
    catch (e) { setNote({ address: c.address, note: { text: errorText(e, t), error: true } }); }
  };

  const startEdit = (c: Source, from?: Parameters | null) => {
    if (!c.read || c.address === undefined) return;
    const a = c.address;
    const base = rawsOf(c.read), baseSwitches = [...c.read.function_switches];
    // „Vorherigen Stand“: that block, with P65 as now (it changes only when unlocked)
    const raws = from ? rawsOf(from).map((r, i) => (i === SERIES_INDEX ? base[i] : r)) : [...base];
    // the patch bits of Group0 that this path does not change stay as the pack has them now, the lock state (bit 5)
    // always; „Vorherigen Stand“ is a block of another time (perhaps another firmware): from it only bit 1, as from a file
    const keep = from ? TAKE_OVER_KEEP : keepMask(c.read.patch, c.path === "uart1", baseSwitches[0]);
    const switches = (from ? [...from.function_switches] : [...baseSwitches]).map((v, g) => (g === 0 ? (v & ~keep) | (baseSwitches[0] & keep) : v));
    setEdit({ address: a, base, baseSwitches, raws, switches, text: {}, seriesUnlocked: false, serial: c.read.bms_serial ?? null });
    editing.current = a;
    setNote(null); setPicking(false); setTargets([]); setRunState(null);
    setSources((s) => s.map((x) => (x.id === c.id ? { ...x, notTaken: undefined } : x)));
    // the learned full capacity (0x42): every successful write sets it to P58 when they are 10 Ah apart
    setFull(null);
    // asked on the link of the column; an answer after a change of connection or installation is dropped
    const l = linkNow();
    const fits = fullReqs.current.begin(a);
    if (c.link !== l) { setFull({ address: a, error: t("pw.full.otherLink") }); return; }
    const ok = () => linkNow() === l && fits(editing.current);
    api.packFullCapacity(a).then((ah) => { if (ok()) setFull({ address: a, ah }); },
      (e) => { if (ok()) setFull({ address: a, error: String(e) }); });
  };

  const takeOverFrom = (id: string) => {
    const src = sources.find((x) => x.id === id);
    if (!src?.values || !src.switches) return;
    // Group0: only bit 1 (the original firmware's) comes from the source; the EMU1101-EXT bits stay as the pack has them
    setEdit((e) => {
      if (!e) return e;
      const keep = TAKE_OVER_KEEP;
      const switches = src.switches!.map((v, g) => (g === 0 ? (v & ~keep) | (e.baseSwitches[0] & keep) : v));
      return { ...e, raws: takeOver(e.raws, src.values!, !e.seriesUnlocked), switches, text: {} };
    });
  };

  /** One block to one pack (`base`: what the change was made against), then the pack's column as after every
   *  write: the current state when stale, the pending refusal, the read-back with what was not taken. A column of
   *  another link is left alone. `serial`: the board the change was made for (the edit's or the run's), never the one
   *  the column shows by now; a write over the CAN socket must find that one. */
  const send = async (a: number, base: Wire, raws: Raws, switches: number[], restore: boolean, l: string, serial: string | null, hardStop = false): Promise<{ r?: ParamWrite; error?: unknown; out: Outcome }> => {
    let r: ParamWrite;
    if (held(a)) return { error: t("lock.unconfirmed"), out: failure(t("lock.unconfirmed")) };
    const s0 = site;
    try { r = await api.writeParameters(a, base, toWire(raws, switches), restore, serial, hardStop); }
    catch (error) { return { error, out: failure(error) }; }
    // the pending refusal is kept per site and pack and holds whatever the link: the switches are live on that pack
    if (r.kind === "refused") {
      // only the first refusal knows the stored block: later reads show the live switches (the CAN socket's E2 makes
      // none live)
      if (r.refusal === "refused" && r.switches_live !== false && !refusedOf(a) && switchDiff(switches, r.stored.function_switches).length) setRefused(a, { stored: r.stored, live: [...switches] });
    } else if (r.kind === "written" && restore) setRefused(a, null);
    // sent, not confirmed: kept for the site, connection and board it was sent to, also when the view moved on meanwhile;
    // the next read of that board compares
    if ((r.kind === "written" || r.kind === "unclear") && !r.read_back) {
      keepRequest(s0, a, { raws: [...raws], switches: [...switches], link: l, serial, at: Date.now() });
      rerender((n) => n + 1);
    }
    if (linkNow() === l) {
      const col = (p: Parameters) => ({ ...packCol(p, a, l, path), notTaken: notTaken(raws, switches, rawsOf(p), p.function_switches) });
      if (r.kind === "stale") { replace(packCol(r.fresh, a, l, path)); seen(a, r.fresh); }
      else if ((r.kind === "written" || r.kind === "unclear") && r.before) {
        // CAN socket: „Vorherigen Stand“ is the block before this write, for the session; only a confirmed write sets it
        const before = r.before, read = r.read_back, written = r.kind === "written";
        setSources((s) => s.map((x) => (x.id === `pack-${a}` ? afterUart1Write(x, read ? keepProof(x, col(read)) : null, written, before, Date.now()) : x)));
      } else if (r.kind === "written") {
        void loadHistory(a, r.read_back ?? undefined);
        if (r.read_back) replace(col(r.read_back));
      }
    }
    return { r, out: outcomeOf(r, raws, switches) };
  };

  /** „Hard-Stop bei Nachladepause“: the pack's last read with only Group0 bits 6/7 changed (`withHardStop`); the
   *  parameter write reads the pack again and sends this change on top of it. */
  const writeHardStop = async (a: number, read: Parameters, enabled: boolean, confirmed: boolean) => {
    const raws = rawsOf(read), sw = [...read.function_switches];
    // the link the read belongs to: a change of connection or installation meanwhile sends nothing
    const l = linkNow();
    const col = sources.find((x) => x.id === `pack-${a}`);
    if (col?.link !== l) return { text: t("hs.linkChanged"), error: true };
    // every A1 sets the learned full capacity to P58 when they are 10 Ah apart: said first, written only on „trotzdem“
    if (!confirmed) {
      let fullAh: number | null = null, err = "";
      try { fullAh = await api.packFullCapacity(a); } catch (e) { err = String(e); }
      const nf = { format: (v: number) => numUpTo(v, 2) };
      if (fullAh === null) return { text: t("pw.full.unknown", { err }), error: true, confirm: true };
      if (capacityResets(fullAh, raws[RATED_INDEX])) return { text: t("pw.full.resets", { full: nf.format(fullAh), rated: nf.format(fromRaw(RATED_INDEX, raws[RATED_INDEX])) }), error: true, confirm: true };
      if (linkNow() !== l) return { text: t("hs.linkChanged"), error: true };
    }
    const next = sw.map((v, g) => (g === 0 ? withHardStop(v, enabled) : v));
    const { r, error, out } = await send(a, toWire(raws, sw), raws, next, false, l, read.bms_serial ?? null, true);
    refreshStored();
    if (!r) return { text: writeError(error, t, (err) => t("pw.error", { err })), error: true };
    if (r.kind === "written" && out.kind === "written") return { text: t(enabled ? "hs.doneOn" : "hs.doneOff"), error: false };
    if (r.kind === "stale") return { text: t("hs.stale"), error: true };
    if (r.kind === "refused") return { text: t(r.refusal === "locked" ? "pw.locked" : "pw.refusedShort"), error: true };
    return { text: t("hs.unclear"), error: true };
  };

  /** A stale write: the edit of `a` moves onto the pack's current state, the user's changes stay on top of it. */
  const rebaseEdit = (a: number, p: Parameters) => {
    const fresh = rawsOf(p), fs = p.function_switches;
    setEdit((e) => (e && e.address === a ? {
      ...e, base: fresh, baseSwitches: [...fs],
      raws: e.raws.map((x, i) => (x !== e.base[i] ? x : fresh[i])),
      // the lock state (Group0 bit 5) is never the user's: always the pack's
      switches: e.switches.map((x, g) => { const touched = (x ^ e.baseSwitches[g]) & (g === 0 ? ~LOCK_BIT : 0xff); return (x & touched) | (fs[g] & ~touched & 0xff); }),
    } : e));
  };

  /** Write the edit of pack `a`, or with `restore` the stored block after a refusal (its switches are live but not
   *  stored then); a restore needs no open edit. */
  const write = async (a: number, restore?: Parameters) => {
    const e0 = edit?.address === a ? edit : null;
    if (!restore && (!e0 || refusedOf(a))) return;
    const pack = packNo(a);
    const sent = restore ? rawsOf(restore) : e0!.raws, sentSwitches = restore ? restore.function_switches : e0!.switches;
    const base = restore ? toWire(sent, sentSwitches) : toWire(e0!.base, e0!.baseSwitches);
    busyFor("params")(true); setNote(null); setGone(null);
    const say = (n: Note) => setNote({ address: a, note: n });
    try {
      // a restore goes to the board of the pending refusal's column; an edit to the board it was opened on
      const serial = e0 ? e0.serial : sources.find((x) => x.id === `pack-${a}`)?.read?.bms_serial ?? null;
      const { r, error, out } = await send(a, base, sent, sentSwitches, !!restore, linkNow(), serial);
      if (!r) {
        say({ text: writeError(error, t, (err) => t("pw.error", { err })), error: true });
        const u = uart1Error(error);
        if (u?.error === "elsewhere" && u.address !== undefined && u.board !== undefined && u.gen !== undefined) setGone({ address: u.address, board: u.board, at: u.at ?? null, gen: u.gen, armed: false });
      }
      else if (r.kind === "stale") {
        // nothing written: the column shows the pack now, the user's changes stay on top of it
        rebaseEdit(a, r.fresh);
        say({ text: t(r.lock_changed ? "pw.lockChanged" : "pw.stale", { pack }), error: true });
      } else if (r.kind === "refused" && r.refusal === "locked") {
        // E3: the pack changed since the read (a protected bit, the write release); its state now, the edit on top of it
        say({ text: t("pw.locked"), error: true });
        const l = linkNow(), before = e0?.baseSwitches[0] ?? sentSwitches[0];
        try {
          const p = await api.parameters(a);
          if (linkNow() === l) {
            replace(packCol(p, a, l, path)); seen(a, p);
            if (!restore) rebaseEdit(a, p);
            say({ text: `${t("pw.lockedRead")}${lockChanged(before, p.function_switches[0]) ? ` ${t("pw.lockChanged", { pack })}` : ""}`, error: true });
          }
        } catch { /* the hint to read again stays */ }
      } else if (r.kind === "refused") {
        say({ text: t(r.switches_live === false ? "pw.refusedNothing" : r.refusal === "refused" ? (restore ? "pw.restoreRefused" : "pw.refusedShort") : "pw.invalid"), error: true });
      } else if (r.kind === "unclear") {
        // CAN socket: acknowledged, but the read-back failed
        const unread = !!r.before && !r.read_back && !uart1Error(r.error);
        say({ text: unread ? t("pw.uart1Unread", { err: r.error }) : uart1Error(r.error) ? errorText(r.error, t) : t("pw.unclear", { err: r.error }), error: true });
      } else {
        if (r.read_back) {
          const n = out.kind === "notTaken" ? out.params.length + out.switches.length : 0;
          say(n ? { text: t("pw.notTakenCount", { count: n }), error: true } : { text: t(restore ? "pw.restored" : "pw.done") + (r.unanswered ? ` ${t("pw.unanswered")}` : ""), error: false });
          // after restoring, the edit stays open on the stored state, so the values can be corrected
          if (restore) setEdit((e) => (e && e.address === a ? { ...e, base: rawsOf(r.read_back!), baseSwitches: [...r.read_back!.function_switches] } : e));
        } else say({ text: t("pw.unread", { err: r.read_error ?? "" }), error: true });
        if (!restore) setEdit(null);
      }
    } finally { busyFor("params")(false); refreshStored(); }
  };

  /** Further packs that can take the edit: a read column of this link, not the edited pack. */
  const targetRead = (a: number) => {
    const c = sources.find((x) => x.id === `pack-${a}`);
    // a column whose last write is unconfirmed no longer says what the pack holds
    return c?.kind === "pack" && c.read && !c.error && !held(a) && c.link === linkNow() ? c.read : undefined;
  };

  /** Before a run over several packs: the change applied to every picked pack and checked there (skipped with the
   *  reason otherwise), then each written pack's learned full capacity, read now (each write may reset it to P58). */
  const prepare = async () => {
    if (!edit) return;
    const e = edit, l = linkNow(), ticket = ++prepTicket.current;
    const c = changeOf(e.base, e.raws, e.baseSwitches, e.switches);
    const all = changes(e.base, e.raws, e.baseSwitches, e.switches);
    const plans: (TargetPlan & { patch: PackPatch | null | undefined; kept: Change[]; serial: string | null })[] = [], skipped: Row[] = [];
    for (const a of targets) {
      const read = targetRead(a);
      if (!read) continue;
      // the Group0 bits this target keeps by its own proof (e.g. bit 4 of a Light pack, the hard stop) are not carried over
      const keep = keepMask(read.patch, path === "uart1", read.function_switches[0]);
      const p = { ...planTarget(changeFor(c, keep), a, rawsOf(read), read.function_switches, e.seriesUnlocked), patch: read.patch, kept: retained(all, keep, read.function_switches[0]), serial: read.bms_serial ?? null };
      if (refusedOf(a)) skipped.push({ address: a, out: { kind: "skipped", why: "pending" } });
      else if (p.blockers.length) skipped.push({ address: a, out: { kind: "skipped", why: "blocked", blockers: p.blockers } });
      else if (!p.changes.length) skipped.push({ address: a, out: { kind: "skipped", why: "same" } });
      else plans.push(p);
    }
    busyFor("multi")(true);
    setConfirm({ plans, skipped, capacity: null, reading: null });
    const current = () => prepTicket.current === ticket && linkNow() === l;
    const full = new Map<number, number | null>();
    for (const a of [e.address, ...plans.map((p) => p.address)]) {
      if (!current()) break;
      setConfirm((x) => x && { ...x, reading: a });
      try { full.set(a, await api.packFullCapacity(a)); } catch { full.set(a, null); }
    }
    if (!current()) { if (prepTicket.current === ticket) { setConfirm(null); busyFor("multi")(false); } return; }
    setConfirm((x) => x && { ...x, reading: null, capacity: capacityEffects([{ address: e.address, raws: e.raws }, ...plans], full) });
  };
  const cancelPrepare = () => { prepTicket.current++; setConfirm(null); busyFor("multi")(false); };

  /** The run: the edited pack first, then the others by address, one after another, each as a single write of its
   *  own read with the change on top. A pack whose write did not land or was not confirmed gets up to `retries` more
   *  attempts, each on a fresh read of it (`attemptAgain`), then it is skipped. It stops before the next pack or
   *  attempt after a link change or „Abbrechen“ and waits at a refusal that left switches live. */
  const run = async (retries: number) => {
    if (!edit || !confirm?.capacity) return;
    const e = edit, cf = confirm, l = linkNow();
    setConfirm(null); setNote(null);
    cancelled.current = false;
    const plan = new Map(cf.plans.map((p) => [p.address, p]));
    const change = changeOf(e.base, e.raws, e.baseSwitches, e.switches);
    // a retry plans on its fresh read as the confirmation did: the pack's kept Group0 bits taken out (its proof from the
    // confirmation when the fresh read carries none), and it stops when it would change more than confirmed
    const sourcePatch = targetRead(e.address)?.patch;
    const changeOn = (a: number) => (p: Parameters) => changeFor(change, keepMask(p.patch ?? (a === e.address ? sourcePatch : plan.get(a)?.patch), path === "uart1", p.function_switches[0]));
    const scopeOf = (a: number) => (a === e.address ? changes(e.base, e.raws, e.baseSwitches, e.switches) : plan.get(a)!.changes);
    const rows: Row[] = [{ address: e.address }, ...[...cf.plans.map((p) => ({ address: p.address })), ...cf.skipped].sort((x, y) => x.address - y.address)];
    setRunState({ rows, current: null, attempt: 1, tries: retries + 1, paused: null, end: null });
    const report = (a: number, r: PackResult) => setRunState((s) => s && { ...s, rows: s.rows.map((x) => (x.address === a ? { ...x, ...r } : x)) });
    // the edited pack's last write and final outcome: what becomes of the edit after the run
    let source: ParamWrite | undefined, sourceOut: Outcome | undefined;
    // CAN socket writes left unclear: a fresh read showing the change confirms them like an acknowledged write
    const unclear = unclearWrites();
    // the board each pack was confirmed for: the edit's, or the one its plan was read from
    const boardOf = (a: number) => (a === e.address ? e.serial : plan.get(a)!.serial);
    const sendPlan = async (a: number, p: { base: Raws; baseSwitches: number[]; raws: Raws; switches: number[] }) => {
      const w = await send(a, toWire(p.base, p.baseSwitches), p.raws, p.switches, false, l, boardOf(a));
      if (a === e.address) source = w.r;
      unclear.sent(a, w.r);
      return w.out;
    };
    const stopped = () => cancelled.current || linkNow() !== l;
    const end = await runSeries([e.address, ...cf.plans.map((p) => p.address)], {
      link: linkNow, cancelled: () => cancelled.current, retries,
      report: (a, r) => { if (a === e.address) sourceOut = r.out; report(a, r); },
      attempt: (a, n) => setRunState((s) => s && { ...s, current: a, attempt: n }),
      first: (a) => sendPlan(a, a === e.address ? e : plan.get(a)!),
      // the same parameter read the view uses; its column shows the pack now
      again: (a) => attemptAgain(a, changeOn(a), e.seriesUnlocked, {
        scope: scopeOf(a),
        // the retry compares this read itself (confirmed, or sent again within the run): an open write of this run on
        // the confirmed board is settled by it; a read of another board, or one that cannot name the known board,
        // settles nothing and stops the pack (`board`)
        read: async (x) => {
          const p = await api.parameters(x);
          if (linkNow() === l) {
            if (sameBoard(boardOf(x), l, p.bms_serial, l) === "same")
              for (const req of requestsOf(x)) if (req.link === l && sameBoard(req.serial, req.link, p.bms_serial, l) === "same") setRequested(x, req, null);
            replace(packCol(p, x, l, path)); seen(x, p);
          }
          return p;
        },
        board: (p) => sameBoard(boardOf(a), l, p.bms_serial, l) === "same",
        stop: stopped, send: (p) => sendPlan(a, p),
        confirmed: (p) => {
          const before = unclear.take(a);
          if (!before || linkNow() !== l) return;
          const now = Date.now();
          setSources((s) => s.map((x) => (x.id === `pack-${a}` ? afterUart1Write(x, keepProof(x, packCol(p, a, l, path)), true, before, now) : x)));
        },
      }),
      wait: () => new Promise((res) => setTimeout(res, RETRY_PAUSE_MS)),
      pause: (a) => new Promise<boolean>((res) => { resume.current = res; setRunState((s) => s && { ...s, current: null, paused: a }); })
        .then((goOn) => { resume.current = null; setRunState((s) => s && { ...s, paused: null }); return goOn; }),
    });
    setRunState((s) => s && { ...s, current: null, paused: null, end });
    busyFor("multi")(false);
    refreshStored();
    if (linkNow() !== l) return;
    // the edited pack as after a single write, by its final outcome: written closes the edit, stale keeps it on the
    // pack's current state
    setPicking(false); setTargets([]);
    const r = source as ParamWrite | undefined, out = sourceOut as Outcome | undefined;
    if (out?.kind === "written") setEdit(null);
    else if (out?.kind === "skipped" && out.why === "stale" && r?.kind === "stale") rebaseEdit(e.address, r.fresh);
  };

  const nf = (i: number) => new Intl.NumberFormat(i18n.language, { minimumFractionDigits: decimals(i), maximumFractionDigits: decimals(i) });
  const editId = edit ? `pack-${edit.address}` : null;
  // the edited column shows the values as edited, so differences and the datasheet check follow the input
  const cols = [...sources.filter((c) => c.kind === "file"), ...sources.filter((c) => c.kind === "stored"), ...sources.filter((c) => c.kind === "pack")]
    .map((c) => (edit && c.id === editId ? { ...c, values: edit.raws.map((r, i) => fromRaw(i, r)), switches: edit.switches } : c));
  const paramKeys = (i: number) => cols.map((c) => (c.values ? fmtParam(i, c.values[i]) : undefined));
  const switchKeys = (g: number) => cols.map((c) => (c.switches ? String(c.switches[g]) : undefined));
  const diffParams = KEYS.map((_, i) => deviating(paramKeys(i)));
  // a column whose lock state is unclear (re-read after ein/aus failed) counts as a deviation of Group0 bit 5: the filter
  // never hides it or reports „no differences“
  const unclearCols = cols.flatMap((c, i) => (c.lockUnclear ? [i] : []));
  const diffSwitches = Array.from({ length: 8 }, (_, g) => (g === 0 && unclearCols.length ? new Set([...deviating(switchKeys(g)), ...unclearCols]) : deviating(switchKeys(g))));
  const nDiff = diffParams.filter((d) => d.size).length;
  const nDiffSwitches = diffSwitches.filter((d) => d.size).length;
  const withValues = cols.filter((c) => c.values).length;
  const suspect = cols.filter((c) => c.suspectFrom !== undefined && c.suspectFrom !== null);
  const broken = cols.filter((c) => c.kind === "file" && c.error);

  // datasheet check: limits for the series count most sources have, findings per column
  const series = Math.round(mode(cols.flatMap((c) => (c.values ? [c.values[SERIES]] : []))) ?? 0);
  const limits = refCell && ref ? paramLimits(refCell, ref.parallel, series) : new Map<number, ParamLimit>();
  const findings = cols.map((c) => (refCell && ref && c.values ? paramFindings(refCell, ref.parallel, c.values) : new Map<number, ParamLevel>()));
  const outside = KEYS.map((_, i) => i).filter((i) => findings.some((f) => f.has(i)));
  // „Nur Abweichungen“ compares columns, or one column against the datasheet. Without either it does not filter
  // (the choice stays for later), so the table never empties because a column or the datasheet went away.
  const diffUsable = withValues >= 2 || (!!refCell && withValues >= 1);
  const filtered = onlyDiff && diffUsable;
  // the release bits of Group0 (bits 0, 2 and 3): shown once a column comes from the CAN socket's service or has a proven
  // patch; named only when a column's patch is proven (before, they meant nothing). Bit 3 only where a proven pack may
  // have the power and clock service (its image flag set or not known), bits 4 and 5 (extended off, the lock state) only
  // where one may have the stored pack cutoff
  // a stored or file column without a proof does not make the rows neutral: it shows its patch bits raw (rawGate)
  const labelCols = cols.filter((c) => !rawGate(c)).map((c) => ({ patch: c.read?.patch, switches: !!c.switches }));
  const gateLabel = gateRowLabel(labelCols);
  // bits 4 and 5 are named only where every column may have the pack cutoff (a proven 1.5 pack makes them neutral)
  const cutoffLabel = cutoffRowLabel(labelCols);
  // bit 3 reads the other way round in a positive build (from 1.6): its own name where every proven column agrees, else
  // neutral
  const polar = (b: number) => b === 3;
  const proven = cols.filter((c) => c.switches && c.read?.patch);
  const polarity = proven.length && proven.every((c) => positivePatch(c.read?.patch)) ? "p" : proven.some((c) => positivePatch(c.read?.patch)) ? "mixed" : "";
  const rowLabel = (b: number) => (polar(b) && polarity === "mixed" ? "neutral" : b >= 4 ? cutoffLabel : gateLabel);
  const rowId = (b: number) => `switch.0.${b}${polar(b) ? polarity : ""}`;
  const gateRows = cols.some((c) => !!c.read?.patch || c.path === "uart1");
  const powerRow = cols.some((c) => c.read?.patch && c.read.patch.caps.power_rtc !== false);
  const cutoffRow = cols.some((c) => c.read?.patch && c.read.patch.caps.pack_cutoff !== false);
  const bitsOf0 = (g: number) => (g === 0 && gateRows ? [0, ...SWITCH_BITS[0], 2, ...(powerRow ? [3] : []), ...(cutoffRow ? [4, 5] : [])] : SWITCH_BITS[g]);
  // an unclear lock state shows bit 5 also without a proof (unnamed there), with its „neu lesen“
  const bitsOf = (g: number) => { const b = bitsOf0(g); return g === 0 && unclearCols.length && !b.includes(5) ? [...b, 5] : b; };
  const bitsOff = (g: number) => bitsOf(g).filter((b) => (g === 0 && b === 5 && unclearCols.length > 0) || deviating(cols.map((c) => (c.switches ? String((c.switches[g] >> b) & 1) : undefined))).size);
  const gateBit = (g: number, b: number) => g === 0 && b !== 1 && b <= 5;
  const nothingLeft = filtered && GROUPS.every((g) => !g.indices.some((i) => diffParams[i].size || outside.includes(i))) && diffSwitches.every((d) => !d.size);
  const lang = i18n.language;
  const editCol = cols.findIndex((c) => c.id === editId);
  const editChanges = edit ? changes(edit.base, edit.raws, edit.baseSwitches, edit.switches) : [];
  const editBlockers = edit ? blockers(edit.base, edit.raws, badInput(edit), edit.seriesUnlocked) : [];
  const editSheet = edit && editCol >= 0 ? editChanges.flatMap((c) => {
    const level = c.kind === "param" ? findings[editCol].get(c.index) : undefined, l = c.kind === "param" ? limits.get(c.index) : undefined;
    return c.kind === "param" && level && l ? [{ index: c.index, level, limit: limitText(t, l, c.index, lang) }] : [];
  }) : [];
  const shortAt = (at: number | undefined) => (at ? new Date(at).toLocaleString(i18n.language, { dateStyle: "short", timeStyle: "short" }) : null);
  const takeOverSources = cols.filter((c) => c.id !== editId && c.values && c.switches && !c.error && !(c.kind === "pack" && held(c.address)) && (c.suspectFrom === undefined || c.suspectFrom === null))
    // a column of an earlier connection names its read time and that its board is not checked now
    .map((c) => ({ id: c.id, label: c.kind === "pack" ? (c.link === linkNow() ? t("par.pack", { n: c.label }) : `${t("par.packBefore", { n: c.label })} · ${shortAt(c.at) ? t("par.beforeAt", { at: shortAt(c.at) }) : t("par.beforeShort")}`)
      : c.kind === "stored" ? t("par.storedCol", { n: c.label }) : c.label }));
  // the edited column's patch: switching its CAN socket write release off explains the way back first
  const editSource = cols.find((c) => c.id === editId);
  const editPatch = editSource?.read?.patch;
  const editWarning = !edit ? null
    : writeLocked(editPatch, editSource?.path === "uart1", edit.baseSwitches[0]) ? t("pw.gate.locked")
    : selfLock(editPatch, edit.baseSwitches[0], edit.switches[0])
      ? `${t("pw.gate.selfLock")}${(edit.address === 0 ? (edit.switches[0] & 4) === 0 : getProfile()?.gates?.start === false) ? ` ${t("pw.gate.selfLockBoth")}` : ""}`
    : null;
  const editable = (c: Source) => !lockedFor("params.editStart", { columnWritable: paramWritable && c.kind === "pack" && !!c.read && !held(c.address) });
  // a pack whose last write is unconfirmed is no target: what it holds is open until a read compared it
  const candidates = edit ? packs.filter((a) => a !== edit.address && !held(a)).map((a) => ({ address: a, readable: !!targetRead(a), failed: !!sources.find((x) => x.id === `pack-${a}`)?.error })) : [];
  const readTargetLock = lockProps(decideUi("params.readTarget", pf), t);
  const chosenTargets = targets.filter((a) => candidates.some((c) => c.address === a && c.readable));
  // at a pause the paused pack's restore is free; everything else waits for the run
  const restoreLocked = (a: number) => lockedFor("params.restore", { address: a });
  const storedLock = lockProps(decideUi("params.loadStored", { source: null, chosen: installation?.id ?? null, demo: isDemo }), t);
  return (
    <div className="view-in mx-auto max-w-7xl space-y-6">
      <header>
        <h1 className="flex items-center gap-2 font-display text-4xl font-semibold tracking-tight">
          <SlidersHorizontal className="h-8 w-8" strokeWidth={1.75} aria-hidden />{t("par.title")}<InfoIcon id="topic.params" /><GuideButton place="parameters" />
        </h1>
        <p className="mt-1 max-w-3xl text-muted">{t("par.intro")}</p>
      </header>

      <Panel className="space-y-3 p-5">
        <div className="flex flex-wrap items-center gap-2">
          <Button variant="primary" {...lockProps(decideUi("params.read", pf), t)} onClick={read}><Download className="h-4 w-4" />{t("par.read")}</Button>
          {/* a lock names its reason; otherwise the hint says what the button loads */}
          <Button {...storedLock} title={storedLock.title ?? t("par.storedHint")} onClick={() => void loadStored()}><Archive className="h-4 w-4" />{t("par.stored")}</Button>
          <Button onClick={() => file.current?.click()}><FileUp className="h-4 w-4" />{t("par.open")}</Button>
          <input ref={file} type="file" accept=".toml,application/toml,text/plain" multiple className="hidden" onChange={(e) => open(e.target.files)} />
          {cols.some((c) => !c.notRead) && <Button variant="ghost" title={t("par.clearHint")} {...lockProps(decideUi("params.clear", pf), t)} onClick={() => { setSources(() => withPlaceholders([], packs, readsBus)); setSaved(null); }}>{t("par.clear")}</Button>}
          {/* the preview simulates every action: none reaches a pack */}
          {isDemo && <span className="rounded bg-sunken px-1.5 py-0.5 text-xs text-muted" title={t("par.demoHint")}>{t("par.demo")}</span>}
          <label className="ml-auto flex cursor-pointer items-center gap-2 text-sm" title={diffUsable ? t("par.onlyDiffHint") : t("par.onlyDiffNeeds")}>
            <input type="checkbox" className="h-4 w-4 accent-[var(--charge)]" checked={filtered} onChange={(e) => setOnlyDiff(e.target.checked)} disabled={decideUi("params.onlyDiff", { source: null, chosen: null, available: diffUsable }).locked} />
            <span className={cn(!diffUsable && "text-muted")}>{t("par.onlyDiff")}</span>
          </label>
        </div>
        <p className={cn("text-sm", bus === "can" && connected && !isDemo ? "text-discharge" : "text-muted")}>
          {reading ? t("par.reading", { pack: packNo(reading.address), n: reading.n, of: reading.of })
            : !connected ? accessHint(t, "par.needConnection")
            : bus === "can" && !isDemo ? accessHint(t, "par.canBus")
            : !installation && !isDemo ? t("par.viewOnly")
            : `${t("par.packBus")}${masterMayPoll(bus, packs) ? ` ${t("par.packBusMaster")}` : ""}`}
        </p>
        {/* why „Aus den Packs lesen“ waits and what to do (an open edit, a write); not connected says the line above */}
        {!reading && readWhy && readWhy.key !== "lock.notConnected" && (
          <p className="text-sm text-discharge">{readWhy.key === "lock.editOpen" ? t("par.readEditOpen") : t(readWhy.key, readWhy.params)}</p>
        )}
        {storedNote && <p className="text-sm text-muted">{storedNote}</p>}
        {chosen !== null && unchecked.has(chosen) && <p className="flex items-center gap-1.5 text-sm text-discharge">{t("bank.unchecked", { pack: packNo(chosen) })}<InfoIcon id="topic.installations" /></p>}
        <PackPicker packs={packs} address={chosen} setAddress={setChosen} locked={section()} />
        <PackScope.Provider value={chosen}>
        <ClockLine connected={connected} bus={bus} packs={packs} address={chosen} locked={section("clock")} onBusy={busyFor("clock")}
          installation={!!installation} firmware={fwOf} powerLock={lockOf} linkKey={link} />
        <CanProtocolLine address={chosen} usable={offers("set-can-protocol")} locked={section("can")} onBusy={busyFor("can")} linkKey={link} />
        {!negative && <HardStopLine address={chosen} read={chosen !== null ? targetRead(chosen) : undefined} known={chosen !== null ? flagsOf(chosen) : undefined}
          connected={connected && !isDemo} installation={installation?.id ?? null} linkKey={link} locked={section("hs")} onBusy={busyFor("hs")} write={writeHardStop} />}
        {/* this pack's own full detection (each pack for itself, never the master's for all) */}
        {(!negative || isDemo) && <FullDetectSection address={chosen} known={chosen !== null ? capsOf(chosen) : undefined} connected={connected && !isDemo} bus={bus}
          installation={installation?.id ?? null} linkKey={link} revision={fdRevision(chosen !== null ? targetRead(chosen) : undefined, writeEnds)}
          locked={section("fd")} onBusy={busyFor("fd")} />}
        <FullDetectFeedLine address={chosen} />
        {!negative && <DiagnosisLine address={chosen} known={chosen !== null ? flagsOf(chosen) : undefined} connected={connected && !isDemo} linkKey={link} locked={section()} />}
        {!negative && <RemoteDiagnosis address={chosen} known={chosen !== null ? capsOf(chosen) : undefined} connected={connected && !isDemo} linkKey={link} locked={section()} />}
        <SerialLine address={chosen} usable={offers("write-serials")} locked={section("serial")} onBusy={busyFor("serial")} linkKey={link} installation={installation?.id ?? null} />
        <NameLine address={chosen} usable={offers("write-name")} locked={section("name")} onBusy={busyFor("name")} linkKey={link}
          read={chosen !== null ? targetRead(chosen) : undefined} pending={chosen !== null && !!refusedOf(chosen)} onRead={nameRead}
          onReread={!lockedFor("params.readTarget") ? (a) => void readOne(a) : undefined} />
        <CalibrationSection address={chosen} usable={offers("calibrate")} locked={section("cal")} onBusy={busyFor("cal")} linkKey={link} />
        <PackControlSection address={chosen} usable={ctlMode !== null} mode={ctlMode ?? "full"} offers={offers} powerLocked={chosen !== null ? lockOf(chosen) : null}
          cutoff={chosen !== null && packCutoff(chosen, profile, probes[chosen])} positive={chosen !== null && posOf(chosen)} group0={chosen !== null ? targetRead(chosen)?.function_switches[0] : undefined}
          locked={section("ctl")} onBusy={busyFor("ctl")} onChanged={rereadPack}
          p79={p79Of(chosen)} rated={valueOf(chosen, RATED_INDEX)} linkKey={link}
          readCaps={chosen !== null ? capsOf(chosen) : undefined} />
        <MarkerSection address={chosen} bus={connected && !isDemo ? bus : null} locked={section("marker")} onBusy={busyFor("marker")} onChanged={onMarkerChanged} linkKey={link} />
        {chosen !== null && controlHint(where) && (
          <div className="border-t border-line pt-3 text-sm"><StatusLine>{accessHint(t, "ctl.canUnsupported")}</StatusLine></div>
        )}
        {connected && <AccessMatrix address={chosen} group0={chosen !== null ? targetRead(chosen)?.function_switches[0] : undefined}
          group7={chosen !== null ? targetRead(chosen)?.function_switches[7] : undefined}
          storedProof={chosen !== null && ["flash", "user"].includes(targetRead(chosen)?.patch?.source ?? "")} linkKey={link} channel={channel} />}
        </PackScope.Provider>
        {/* the master's own EXT setting, whichever pack is chosen; apart from the parameter table and its bulk paths */}
        {/* shown only when one of the master's sections renders (the head alone would announce nothing) */}
        <div className="hidden space-y-3 has-[>*:nth-child(2)]:block">
          <MasterHead />
          <CclStepSection connected={connected && !isDemo} bus={bus} installation={installation?.id ?? null} packs={packs.length} masterPolls={masterMayPoll(bus, packs)} linkKey={link}
            locked={section("ccl")} onBusy={busyFor("ccl")} />
          <CclFeedSection packs={packs.length} />
        </div>
        <div className="flex flex-wrap items-center gap-x-3 gap-y-2 border-t border-line pt-3 text-sm">
          <span className="flex items-center gap-1.5 font-medium">{t("par.check")}<InfoIcon id="topic.paramCheck" /></span>
          <select value={refChoice === "none" ? "" : ref?.cell ?? ""} disabled={decideUi("cells.act", { source: null, chosen: null, loaded: !db.loading }).locked}
            onChange={(e) => setRef(e.target.value ? { cell: e.target.value, parallel: ref?.parallel ?? common?.parallel ?? 1 } : "none")}
            className="h-8 min-w-60 rounded-md border border-line bg-surface px-2 text-sm text-ink outline-none focus:border-charge">
            <option value="">{t("par.noCheck")}</option>
            {db.entries.map((e) => <option key={e.cell.id} value={e.cell.id}>{cellName(e.cell)}</option>)}
          </select>
          {ref && <Segmented value={String(ref.parallel)} onChange={(v) => setRef({ ...ref, parallel: Number(v) })} items={[1, 2, 3, 4].map((n) => [String(n), `${n}P`] as [string, string])} />}
          <span className="text-muted">
            {!ref ? (common ? "" : t("par.checkHint"))
              : refChoice === null ? t("par.fromAssignment")
              : common && (common.cell !== ref.cell || common.parallel !== ref.parallel) ? t("par.notAssignment") : ""}
          </span>
          {refChoice !== null && common && <Button size="sm" variant="ghost" onClick={() => setRef(null)}>{t("par.useAssignment")}</Button>}
        </div>
        {saved && (
          "path" in saved ? (
            <p className="flex flex-wrap items-center gap-2 text-sm text-ok">
              {t("par.saved", { name: saved.path.split(/[\\/]/).pop() })}
              {decideUi("file.reveal", { source: null, chosen: null, demo: isDemo }).visible && <Button size="sm" variant="ghost" onClick={() => api.revealParameters(saved.path)}><FolderOpen className="h-4 w-4" />{t("par.reveal")}</Button>}
            </p>
          ) : <p className="text-sm text-alarm">{t("par.saveError", { err: saved.error })}</p>
        )}
      </Panel>

      {refCell && ref && withValues > 0 && (
        outside.length ? (
          <div className="flex items-start gap-2 rounded-md border border-alarm/40 bg-alarm/10 px-4 py-3 text-sm">
            <TriangleAlert className="mt-0.5 h-4 w-4 shrink-0 text-alarm" aria-hidden />
            <div className="space-y-1">
              <p>{t("par.outside", { cell: `${cellName(refCell)} ${config(series || undefined, ref.parallel)}`, count: outside.length })}</p>
              <ul className="list-disc pl-5">
                {outside.map((i) => {
                  const n = findings.filter((f) => f.has(i)).length, l = limits.get(i);
                  return (
                    <li key={i}>
                      {helpTitle(`param.${KEYS[i]}`, lang)} (P{i}): {l && limitText(t, l, i, lang)}
                      {findings.some((f) => f.get(i) === "note") ? ` ${t("par.ratedNote")}` : ""}
                      <span className="text-muted"> · {n === withValues ? t("par.inAll", { count: n }) : t("par.inSome", { list: cols.filter((_, ci) => findings[ci].has(i)).map((c) => c.label).join(", ") })}</span>
                    </li>
                  );
                })}
              </ul>
            </div>
          </div>
        ) : <p className="text-sm text-ok">{t("par.inside", { cell: `${cellName(refCell)} ${config(series || undefined, ref.parallel)}` })}</p>
      )}

      {(suspect.length > 0 || broken.length > 0) && (
        <div className="space-y-2">
          {suspect.map((c) => (
            <p key={c.id} className="flex items-start gap-2 rounded-md border border-discharge/40 bg-discharge/10 px-4 py-3 text-sm">
              <TriangleAlert className="mt-0.5 h-4 w-4 shrink-0 text-discharge" aria-hidden />
              <span>{t("par.suspect", { file: c.label, p: c.suspectFrom })}</span>
            </p>
          ))}
          {broken.map((c) => (
            <p key={c.id} className="flex items-start gap-2 rounded-md border border-alarm/40 bg-alarm/10 px-4 py-3 text-sm">
              <TriangleAlert className="mt-0.5 h-4 w-4 shrink-0 text-alarm" aria-hidden />
              <span>{t(c.error === "foreign" ? "par.foreignExport" : c.error === "syntax" ? (c.errorLine ? "par.syntaxExport" : "par.syntaxExportNoLine") : "par.notExport", { file: c.label, line: c.errorLine })}</span>
            </p>
          ))}
        </div>
      )}

      {cols.length === 0 ? (
        <div className="flex max-w-md flex-col gap-3 py-10 text-lg text-muted">
          <SlidersHorizontal className="h-8 w-8" strokeWidth={1.5} aria-hidden />{t("par.empty")}
        </div>
      ) : (
        <>
          {withValues >= 2 && (
            <p className={cn("text-sm", nDiff + nDiffSwitches ? "text-discharge" : "text-ok")}>
              {nDiff + nDiffSwitches ? t("par.diffCount", { p: nDiff, s: nDiffSwitches }) : t("par.allEqual", { n: withValues })}
            </p>
          )}
          {edit && editCol >= 0 && (
            <EditBar e={edit} pack={packNo(edit.address)} changes={editChanges} blockers={editBlockers} sheet={editSheet} full={full}
              note={note?.address === edit.address ? note.note : null} refused={refusedOf(edit.address)} unconfirmed={held(edit.address)} reading={!!reading} busy={writing.params} locked={restoreLocked(edit.address)} held={writing.multi}
              sources={takeOverSources}
              writeLabel={chosenTargets.length ? t("pw.multi.write", { pack: packNo(edit.address), count: chosenTargets.length }) : undefined}
              more={candidates.length > 0 && (
                <Button variant="ghost" size="sm" disabled={lockedFor("params.editField", { unconfirmed: !!edit && held(edit.address) })} onClick={() => setPicking((p) => !p)} aria-expanded={picking}>{t("pw.multi.more")}</Button>
              )}
              extra={<>
                {picking && <TargetPicker candidates={candidates} chosen={chosenTargets} disabled={lockedFor("params.editField", { unconfirmed: !!edit && held(edit.address) })} onChange={setTargets}
                  onRead={readTarget} readLock={readTargetLock} readingAt={reading?.address ?? null} />}
                {confirm && <MultiConfirm changes={editChanges} packs={[edit.address, ...confirm.plans.map((p) => p.address)]} skipped={confirm.skipped}
                  targets={confirm.plans.map((p) => ({ address: p.address, changes: p.changes, kept: p.kept }))}
                  capacity={confirm.capacity} reading={confirm.reading} onConfirm={run} onCancel={cancelPrepare} />}
              </>}
              warning={editWarning}
              onChange={(f) => setEdit((e) => e && f(e))} onTakeOver={takeOverFrom} onWrite={() => (chosenTargets.length ? prepare() : write(edit.address))}
              onRestore={(stored) => write(edit.address, stored)}
              onDiscard={() => { setEdit(null); setNote(null); setPicking(false); setTargets([]); }} />
          )}
          {runState && <SeriesPanel rows={runState.rows} current={runState.current} attempt={runState.attempt} tries={runState.tries} paused={runState.paused} end={runState.end}
            held={writing.params}
            onCancel={() => { cancelled.current = true; resume.current?.(false); }} onGoOn={() => resume.current?.(true)} onClose={() => setRunState(null)} />}
          {cols.flatMap((c) => {
            const r = c.kind === "pack" && c.address !== undefined && c.address !== edit?.address ? refusedOf(c.address) : null;
            return r ? [<RefusedPanel key={c.id} refused={r} fullAh={full && "ah" in full && full.address === c.address ? full.ah : null} pack={c.label}
              busy={writing.params} locked={restoreLocked(c.address!)} onRestore={(stored) => write(c.address!, stored)} />] : [];
          })}
          {gone && (
            <div className="flex flex-wrap items-center gap-2 text-sm">
              {!gone.armed
                ? <Button size="sm" variant="ghost" onClick={() => setGone({ ...gone, armed: true })}>{t("uart1.markGone", { pack: packNo(gone.address) })}</Button>
                : <>
                    <span className="text-discharge">{t("uart1.markGoneConfirm", { pack: packNo(gone.address) })}</span>
                    <Button size="sm" onClick={() => {
                      const g = gone; setGone(null);
                      api.bankMarkGone(g.address, g.board, g.at, g.gen).then(
                        (done) => setNote({ address: g.address, note: { text: t(done ? "uart1.markedGone" : "uart1.markGoneChanged", { pack: packNo(g.address) }), error: !done } }),
                        (e) => setNote({ address: g.address, note: { text: errorText(e, t), error: true } }));
                    }}>{t("uart1.markGoneYes")}</Button>
                    <Button size="sm" variant="ghost" onClick={() => setGone(null)}>{t("uart1.markGoneNo")}</Button>
                  </>}
            </div>
          )}
          {note && note.address !== edit?.address && (
            <p className={cn("text-sm", note.note.error ? "text-alarm" : "text-ok")}>{t("par.pack", { n: packNo(note.address) })}: {note.note.text}</p>
          )}
          <Panel className="overflow-x-auto">
            <table className="w-full border-separate border-spacing-0 text-sm tabular-nums">
              <thead>
                <tr>
                  <th className="sticky left-0 z-10 min-w-80 border-b border-line bg-surface px-4 py-3 text-left font-normal text-muted">{t("par.parameter")}</th>
                  {refCell && (
                    <th className="min-w-24 border-b border-l border-line bg-sunken/40 px-3 py-2 text-right align-bottom font-normal">
                      <div className="font-medium text-ink">{t("par.datasheet")}</div>
                      <div className="max-w-36 truncate text-xs text-muted" title={cellName(refCell)}>{refCell.model} {config(series || undefined, ref!.parallel)}</div>
                    </th>
                  )}
                  {cols.map((c) => (
                    <ColumnHead key={c.id} c={c} onRead={c.kind === "pack" && c.address !== undefined && canRead && packs.includes(c.address) ? () => void readOne(c.address!) : undefined}
                      requested={c.kind === "pack" ? requestOf(c.address) : undefined} holding={c.kind === "pack" && held(c.address)}
                      onVerify={c.kind === "pack" && held(c.address) && packs.includes(c.address!) && !lockedFor("params.readTarget") ? () => void readOne(c.address!) : undefined}
                      onDismiss={c.kind === "pack" && requestOf(c.address) && !held(c.address) ? (req) => setRequested(c.address!, req, null) : undefined} twin={c.kind === "pack" && !!c.read && !c.lockUnclear && c.link === linkNow() && cols.some((x) => x.kind === "stored" && x.address === c.address)} busy={lockedFor("params.reread")} onSave={() => save(c)} onRemove={() => setSources((s) => s.filter((x) => x.id !== c.id))}
                      onTakeNewer={c.newer ? () => { setSources((s) => takeNewer(s, c.id)); setStoredNote(null); } : undefined}
                      onConfirmPatch={c.kind === "pack" && c.path === "uart1" && !c.read?.patch && c.read?.bms_serial && installation && c.link === linkNow() ? () => void confirmPatch(c) : undefined}
                      onRevokePatch={c.kind === "pack" && installation && (c.read?.patch?.source === "flash" || c.read?.patch?.source === "user") ? () => void revokePatch(c) : undefined}
                      onEdit={editable(c) ? () => startEdit(c) : undefined} onPrevious={editable(c) && c.previous ? () => startEdit(c, c.previous) : undefined} />
                  ))}
                </tr>
              </thead>
              <tbody>
                {GROUPS.map((g) => {
                  const rows = g.indices.filter((i) => !filtered || diffParams[i].size || outside.includes(i));
                  if (!rows.length) return null;
                  return (
                    <Fragment key={g.id}>
                      <GroupRow span={cols.length + 1 + (refCell ? 1 : 0)} title={t(`par.group.${g.id}`)} />
                      {rows.map((i) => (
                        <tr key={i} className="group">
                          <NameCell id={`param.${KEYS[i]}`} sub={`P${i}${UNITS[i] ? ` · ${UNITS[i]}` : ""}`} original={BM_NAMES[i]} />
                          {refCell && (
                            <td className="border-b border-l border-line bg-sunken/40 px-3 py-1.5 text-right whitespace-nowrap text-muted">
                              {limits.has(i) ? limitText(t, limits.get(i)!, i, lang, true) : ""}
                            </td>
                          )}
                          {cols.map((c, ci) => c.id === editId && edit ? (
                            <EditCell key={c.id} e={edit} i={i} level={findings[ci].get(i)} disabled={lockedFor("params.editField", { unconfirmed: !!edit && held(edit.address) }) || (i === SERIES_INDEX && !edit.seriesUnlocked)}
                              onChange={(f) => setEdit((e) => e && f(e))} />
                          ) : (
                            <ValueCell key={c.id} c={c} off={diffParams[i].has(ci)} level={findings[ci].get(i)} missed={c.notTaken?.params.has(i)}
                              title={findings[ci].has(i) && limits.has(i) ? `${t("par.datasheet")}: ${limitText(t, limits.get(i)!, i, lang)}` : undefined}>
                              {c.values ? nf(i).format(c.values[i]) : null}
                            </ValueCell>
                          ))}
                        </tr>
                      ))}
                    </Fragment>
                  );
                })}
                {nothingLeft && (
                  <tr><td colSpan={cols.length + 1 + (refCell ? 1 : 0)} className="px-4 py-3 text-ok">{t("par.noDiff")}</td></tr>
                )}
                {Array.from({ length: 8 }, (_, g) => g)
                  .filter((g) => !filtered || diffSwitches[g].size)
                  .map((g, n) => (
                    <Fragment key={`bg${g}`}>
                      <GroupRow span={cols.length + 1 + (refCell ? 1 : 0)} title={t(`par.switchGroup.${g}`, { g })} help={n === 0 ? "topic.switches" : undefined} first={n === 0} />
                      <tr>
                        <td className="sticky left-0 z-10 border-b border-line bg-surface px-4 py-1.5 text-muted">{t("par.byte", { g })}</td>
                        {refCell && <td className="border-b border-l border-line bg-sunken/40" />}
                        {cols.map((c, ci) => (
                          <ValueCell key={c.id} c={c} off={diffSwitches[g].has(ci)} missed={c.notTaken?.switches.has(g)}>{c.switches ? c.switches[g].toString(16).toUpperCase().padStart(2, "0") : null}</ValueCell>
                        ))}
                      </tr>
                      {(filtered ? bitsOff(g) : bitsOf(g))
                        .map((b) => {
                          const off = deviating(cols.map((c) => (c.switches ? String((c.switches[g] >> b) & 1) : undefined)));
                          return (
                            <tr key={b}>
                              {gateBit(g, b) && rowLabel(b) !== "named" ? <NameCell id="topic.patchGates" label={t(rowLabel(b) === "neutral" ? "par.gateNeutral" : "par.gateUnnamed", { b })} sub={t("par.bit", { b })} />
                                : <NameCell id={g === 0 ? rowId(b) : `switch.${g}.${b}`} sub={t("par.bit", { b })} />}
                              {refCell && <td className="border-b border-l border-line bg-sunken/40" />}
                              {cols.map((c, ci) => {
                                const gate = gateBit(g, b) ? gateBits(c.read?.patch, c.path === "uart1") : null;
                                const cut = gate && b >= 4 ? cutoffBits(c.read?.patch, c.path === "uart1", c.read?.function_switches[0]) : null;
                                // bit 5 is status only, never editable
                                const fixed = gate && !(b === 0 ? gate.writeEditable : b === 2 ? gate.startEditable : b === 3 ? gate.powerEditable : b === 4 ? cut!.cutoffEditable : false);
                                // the meaning only in proven columns; the shared row stays neutral in a mixed table
                                const meaning = gate?.named && (b !== 3 || gate.power !== false) && (b < 4 || cut!.cutoff !== false) ? helpTitle(`switch.0.${b}${polar(b) && positivePatch(c.read?.patch) ? "p" : ""}`, lang) : undefined;
                                // bit 3 acts only in a build with the power and clock service, bits 4 and 5 with the pack cutoff
                                const power = b !== 3 || !gate?.named ? null : gate.power === false ? t("par.gatePowerAbsent") : gate.power === null ? t("par.gatePowerUnknown") : null;
                                const cutoff = !cut || !gate?.named ? null : cut.cutoff === false ? t("par.gateCutoffAbsent") : cut.cutoff === null ? t("par.gateCutoffUnknown") : null;
                                // on a slave, bit 2 is the master's start release, stored here: it acts only at address 0
                                const slaveStart = b === 2 && gate?.named && c.address !== undefined && c.address !== 0 ? t("par.gateStartMasterOnly") : null;
                                const fixedWhy = !fixed ? null : b === 2 ? t("par.gateStartFixed") : b === 3 && gate.power !== false ? t("par.gatePowerFixed")
                                  : b === 4 && cut!.cutoff !== false ? t("par.gateCutoffFixed") : b === 5 ? t("par.gateLockFixed") : null;
                                const why = !gate ? undefined : rawGate(c) ? t("par.gateRaw") : !gate.named ? t("par.gateUnproven") : [meaning, slaveStart, power, cutoff, fixedWhy].filter(Boolean).join(" · ");
                                // bit 5 after an ein/aus whose re-read failed: the shown state may be old
                                // „neu lesen“ reads this column alone, also during an edit (which then moves onto it)
                                if (b === 5 && c.lockUnclear) return (
                                  <ValueCell key={c.id} c={c} off={false} title={t("par.lockUnclearTip")}>
                                    <span className="text-discharge">{t("par.lockUnclear")}</span>{" "}
                                    {c.address !== undefined && c.link === linkNow() && (
                                      <button className="text-xs underline disabled:opacity-40" {...lockProps(decideUi("params.reread", pf), t)} onClick={() => rereadPack(c.address!)}>{t("par.lockReread")}</button>
                                    )}
                                  </ValueCell>
                                );
                                // bits 4 and 5 of an unproven column: raw, also in the edit (never an on/off box)
                                if (c.id === editId && edit && b >= 4 && gate && !gate.named) return <ValueCell key={c.id} c={c} off={false} title={why}><span className="text-muted">{t("par.rawBit", { v: (edit.switches[g] >> b) & 1 })}</span></ValueCell>;
                                return c.id === editId && edit ? (
                                  <EditSwitch key={c.id} e={edit} g={g} b={b} disabled={lockedFor("params.editField", { unconfirmed: !!edit && held(edit.address) }) || !!fixed} title={why} onChange={(f) => setEdit((e) => e && f(e))} />
                                ) : (
                                  <ValueCell key={c.id} c={c} off={off.has(ci)} missed={c.notTaken?.switches.has(g)} title={why}>{!c.switches ? null : cut?.cutoff === false || (gate && rawGate(c)) || (b >= 4 && gate && !gate.named)
                                    // a build without the cutoff, a stored or file column without a proof, bits 4/5 unproven: the raw bit, no on/off meaning
                                    ? <span className="text-muted">{t("par.rawBit", { v: (c.switches[g] >> b) & 1 })}</span>
                                    : <OnOff on={switchOn(c.switches[g], b)} />}</ValueCell>
                                );
                              })}
                            </tr>
                          );
                        })}
                    </Fragment>
                  ))}
              </tbody>
            </table>
          </Panel>
        </>
      )}
    </div>
  );
}

function ColumnHead({ c, twin, busy, requested, holding, onSave, onRemove, onRead, onEdit, onPrevious, onConfirmPatch, onRevokePatch, onTakeNewer, onVerify, onDismiss }: {
  c: Source; busy: boolean; onSave: () => void; onRemove: () => void;
  /** set when this pack can be read alone now (connected, on the bus, nothing else running) */
  onRead?: () => void;
  /** a live pack column next to the stored state of the same pack: labelled „aktuell“ */
  twin?: boolean;
  /** set when this pack column can be edited now; „Vorherigen Stand“ only after a write of this pack */
  onEdit?: () => void; onPrevious?: () => void;
  /** a CAN socket column with a board identity and no proof: „Patch-Funktionen bestätigen“; a stored proof: take it back */
  onConfirmPatch?: () => void; onRevokePatch?: () => void;
  /** a stored column with a newer block noted since it was loaded: „Neuer Stand verfügbar“ takes it */
  onTakeNewer?: () => void;
  /** a write whose read-back failed (`requested`); `holding`: on this connection and board, „Erneut lesen und
   *  vergleichen“ (nothing is sent again); otherwise a note that can be dismissed */
  requested?: Requested; holding?: boolean;
  onVerify?: () => void; onDismiss?: (req: Requested) => void;
}) {
  const { t, i18n } = useTranslation();
  const pending = c.kind === "pack" && !c.values && !c.error && !c.notRead;
  // a read of an earlier connection: its board at this address is not checked now
  const before = c.kind === "pack" && (!!c.earlier || (!!c.read && c.link !== linkNow()));
  return (
    <th className="min-w-24 border-b border-l border-line bg-surface px-3 py-2 text-right align-bottom font-normal">
      <div className="flex items-center justify-end gap-1">
        {c.suspectFrom !== undefined && c.suspectFrom !== null && <TriangleAlert className="h-3.5 w-3.5 text-discharge" aria-label={t("par.suspectShort")} />}
        <span className={cn("truncate font-medium text-ink", c.kind === "file" && "max-w-40")} title={c.label}>
          {c.kind === "pack" ? t(before ? "par.packBefore" : twin ? "par.packNow" : "par.pack", { n: c.label }) : c.kind === "stored" ? t("par.storedCol", { n: c.label }) : c.label}
        </span>
        {c.path === "uart1" && <span className="rounded bg-sunken px-1 text-xs text-muted" title={t("par.uart1ColHint")}>{t("par.uart1Col")}</span>}
        {onRead && (
          <button onClick={onRead} className="rounded p-1 text-muted hover:bg-sunken hover:text-ink" title={t("par.readOne")} aria-label={t("par.readOne")}>
            <RotateCw className="h-3.5 w-3.5" />
          </button>
        )}
        {onEdit && (
          <button onClick={onEdit} className="rounded p-1 text-muted hover:bg-sunken hover:text-ink" title={t("pw.edit")} aria-label={t("pw.edit")}>
            <PenLine className="h-3.5 w-3.5" />
          </button>
        )}
        {onPrevious && (
          <button onClick={onPrevious} className="rounded p-1 text-muted hover:bg-sunken hover:text-ink" title={t("pw.previous")} aria-label={t("pw.previous")}>
            <History className="h-3.5 w-3.5" />
          </button>
        )}
        {/* saving a column's read and removing a file, stored or failed column are local: no bus read holds them */}
        {c.kind !== "file" && c.read && (
          <button onClick={onSave} className="rounded p-1 text-muted hover:bg-sunken hover:text-ink" title={t("par.save")} aria-label={t("par.save")}>
            <Download className="h-3.5 w-3.5" />
          </button>
        )}
        {(c.kind !== "pack" || c.error) && (
          <button onClick={onRemove} className="rounded p-1 text-muted hover:bg-sunken hover:text-ink" title={t("par.remove")} aria-label={t("par.remove")}>
            <X className="h-3.5 w-3.5" />
          </button>
        )}
      </div>
      <div className={cn("text-xs", c.error ? "text-alarm" : "text-muted")} title={c.error && errorText(c.error, t)}>
        {c.error ? (c.kind === "pack" ? (packBusy(c.error) ? t("par.busyShort") : t("par.noAnswer")) : t("par.unreadable")) : pending ? t("par.pending") : c.notRead ? t("par.notRead") : c.kind === "file" ? (c.device || t("par.file")) : c.device}
      </div>
      {before && (
        <div className="text-xs whitespace-nowrap text-discharge" title={t("par.beforeHint")}>
          {c.at ? t("par.beforeAt", { at: new Date(c.at).toLocaleString(i18n.language, { dateStyle: "short", timeStyle: "short" }) }) : t("par.beforeShort")}
        </div>
      )}
      {c.stored && (
        <div className={cn("text-xs whitespace-nowrap", c.stored.board === "current" ? "text-muted" : "text-discharge")}
          title={c.stored.board === "previous" ? t("par.previousBoard", { serial: c.stored.serial ?? "" }) : c.stored.board === "unclear" ? t("par.boardUnclear") : undefined}>
          {t("par.storedAt", { at: new Date(c.stored.at).toLocaleString(i18n.language, { dateStyle: "short", timeStyle: "short" }) })} · {t(`par.kind.${c.stored.kind}`)}
          {c.stored.board === "previous" ? ` · ${t("par.previousBoardShort")}` : c.stored.board === "unclear" ? ` · ${t("par.boardUnclearShort")}` : ""}
        </div>
      )}
      {onTakeNewer && c.newer && (
        <button className="text-xs whitespace-nowrap text-charge underline" onClick={onTakeNewer}
          title={t("par.newerHint", { at: new Date(c.newer.at).toLocaleString(i18n.language, { dateStyle: "short", timeStyle: "short" }) })}>{t("par.newer")}</button>
      )}
      {requested && (
        <div className="flex flex-col items-end text-xs whitespace-nowrap text-discharge"
          title={t(holding ? "pw.unverifiedHint" : requested.stale === "otherBoard" ? "pw.unverifiedOtherBoard" : "pw.unverifiedUnchecked")}>
          {t(holding ? "pw.unverified" : "pw.unverifiedOld")}
          {onVerify && <button className="underline" onClick={onVerify}>{t("pw.verify")}</button>}
          {onDismiss && <button className="underline" onClick={() => onDismiss(requested)}>{t("pw.dismiss")}</button>}
        </div>
      )}
      {c.stored?.unconfirmed && (
        <div className="text-xs whitespace-nowrap text-discharge" title={t("par.switchesUnconfirmed")}>{t("par.switchesUnconfirmedShort")}</div>
      )}
      {c.read?.patch && (
        <div className="flex items-center justify-end gap-1 text-xs whitespace-nowrap text-muted" title={t(`par.patch.source.${c.read.patch.source}`)}>
          {c.read.patch.release}
          {onRevokePatch && <button className="underline" disabled={actLocked(busy, false)} onClick={onRevokePatch}>{t("par.patch.revoke")}</button>}
        </div>
      )}
      {writeLocked(c.read?.patch, c.path === "uart1", c.switches?.[0]) && (
        <div className="text-xs whitespace-nowrap text-alarm" title={t("par.writeLockedHint")}>{t("par.writeLocked")}</div>
      )}
      {!c.lockUnclear && packLockActive(c.read?.patch, c.read?.function_switches[0]) && (
        <div className="text-xs font-semibold whitespace-nowrap text-alarm" title={t("par.packLockHint")}>{t("par.packLock")}</div>
      )}
      {onConfirmPatch && (
        <button className="text-xs whitespace-nowrap text-muted underline" disabled={actLocked(busy, false)} title={t("par.patch.confirmHint")} onClick={onConfirmPatch}>{t("par.patch.confirm")}</button>
      )}
      {c.lastWritten && (
        <div className="text-xs whitespace-nowrap text-muted">
          {t("pw.lastWritten", { at: new Date(c.lastWritten).toLocaleString(i18n.language, { dateStyle: "short", timeStyle: "short" }) })}
        </div>
      )}
    </th>
  );
}

function GroupRow({ span, title, help, first }: { span: number; title: string; help?: string; first?: boolean }) {
  return (
    <tr>
      <td colSpan={span} className={cn("border-b border-line bg-sunken/60 px-4 py-2 font-display text-base font-semibold", first && "border-t-2")}>
        <span className="sticky left-4 inline-flex items-center gap-1.5">{title}{help && <InfoIcon id={help} />}</span>
      </td>
    </tr>
  );
}

function NameCell({ id, sub, original, label }: { id: string; sub: string; original?: string; label?: string }) {
  const e = useHelpEntry(id);
  return (
    <td className="sticky left-0 z-10 border-b border-line bg-surface px-4 py-1.5 group-hover:bg-sunken" title={original}>
      <div className="flex items-baseline gap-1.5">
        <span className="whitespace-nowrap">{label ?? e?.title ?? id}</span><InfoIcon id={id} className="self-center" />
        <span className="ml-auto pl-3 text-xs whitespace-nowrap text-muted">{sub}</span>
      </div>
    </td>
  );
}

function ValueCell({ c, off, level, missed, title, children }: { c: Source; off: boolean; level?: ParamLevel; missed?: boolean; title?: string; children: React.ReactNode }) {
  const { t } = useTranslation();
  return (
    <td title={missed ? t("pw.notTaken") : title} className={cn("border-b border-l border-line px-3 py-1.5 text-right whitespace-nowrap group-hover:bg-sunken/40",
      missed ? "bg-alarm/20 font-semibold text-alarm" : level === "over" ? "bg-alarm/12 font-semibold text-alarm" : level === "note" ? "font-semibold text-charge underline decoration-dotted underline-offset-4"
      : off ? "bg-discharge/12 font-semibold text-discharge" : children === null ? "text-muted/50" : "")}>
      {children ?? (c.error ? "–" : "…")}
    </td>
  );
}

function OnOff({ on }: { on: boolean }) {
  const { t } = useTranslation();
  return (
    <span className="inline-flex items-center gap-1.5">
      <span className={cn("h-2 w-2 rounded-full", on ? "bg-ok" : "border border-muted")} aria-hidden />{on ? t("par.on") : t("par.off")}
    </span>
  );
}

/** Most frequent value, undefined for none. */
function mode(xs: number[]): number | undefined {
  const n = new Map<number, number>();
  for (const x of xs) n.set(x, (n.get(x) ?? 0) + 1);
  return [...n.entries()].sort((a, b) => b[1] - a[1])[0]?.[0];
}

/** "≤ 3.650 V", "≥ 0.0 °C", "≈ 280.00 Ah"; short leaves out the unit (the row shows it). */
function limitText(t: (k: string) => string, l: ParamLimit, i: number, lang: string, short = false): string {
  const v = new Intl.NumberFormat(lang, { minimumFractionDigits: decimals(i), maximumFractionDigits: decimals(i) }).format(l.limit);
  const sign = l.kind === "min" ? "≥" : l.kind === "rated" ? "≈" : "≤";
  const abs = l.kind === "maxAbs" ? ` ${t("par.magnitude")}` : "";
  return `${sign} ${v}${short || !UNITS[i] ? "" : ` ${UNITS[i]}`}${short ? "" : abs}`;
}
