import { useEffect, useState, useSyncExternalStore } from "react";
import { actLocked, decideUi } from "../locks";
import { useTranslation } from "react-i18next";
import { Hash } from "lucide-react";
import { api, linkNow, type SerialNumbers, type SerialRead, type SerialSet, type SerialValue } from "../api";
import { refusal } from "../calibration";
import { errorText, writeError } from "../control";
import { serialInputOk, serialSetResult, serialText } from "../serial";
import { batteryFromBms, CAN_SHOWN, SERIAL_MAX } from "../bank";
import { SectionHead, StatusLine } from "./Section";
import { Button } from "./ui/button";
import { useCurrent } from "./Calibration";
import { confirmIdentity } from "../identity";

type Which = "battery" | "bms";
/** A write's note, its two facts kept apart. The device: `text`/`error`, `unread` (written without a read-back) and
 *  `sent` (what went out: the next read of the serials settles it). The installation: `master` (its stored master
 *  serial was not moved to the new one) and `board` (the board's new value was not stored); a read of the device
 *  never clears those, only the installation holding the value read does (`settleNote`). */
export type Note = { text: string; error: boolean; unread?: boolean; sent?: string; master?: boolean; board?: boolean } | null;

/** A note after a later read of the pack's serials (`read`): the device part settles on the value sent. The stored
 *  master serial (`storedMaster`, the installation's; undefined: not known) clears `master` only when it is the BMS
 *  serial read now; `board` clears only when this read kept String 1 for the same board (`read.board` „same“, String 1
 *  answered). Nothing is adopted here. */
export function settleNote(n: Note, which: Which, read: SerialRead, storedMaster: string | null | undefined, text: (res: "done" | "mismatch") => string): Note {
  if (!n) return n;
  let next = n;
  if (n.sent !== undefined) {
    const res = serialSetResult(n.sent, read[which]);
    if (res !== "unread") next = { ...next, text: text(res), error: res === "mismatch", unread: false, sent: undefined };
  }
  const bms = read.bms;
  if (next.master && storedMaster !== undefined && bms.kind === "set" && !bms.truncated && storedMaster === bms.value) next = { ...next, master: false };
  if (next.board && read.board?.kind === "same" && read.battery.kind !== "no_answer" && read.battery.kind !== "unavailable") next = { ...next, board: false };
  return next;
}

/** Installation warnings belong to the write's target even when its view is gone. A read may settle only
 *  warnings that already existed when it started. Device feedback stays local to the editor. */
type Warnings = Partial<Record<Which, NonNullable<Note>>>;
export function serialWarnings() {
  const open = new Map<string, Warnings>();
  const listeners = new Set<() => void>();
  const empty: Warnings = {};
  const at = (key: string) => open.get(key) ?? empty;
  const put = (key: string, value: Warnings) => {
    if (value.bms || value.battery) open.set(key, value);
    else open.delete(key);
    for (const f of listeners) f();
  };
  return {
    at,
    subscribe(f: () => void) { listeners.add(f); return () => { listeners.delete(f); }; },
    async write(key: string | null, which: Which, response: Promise<SerialSet>) {
      const r = await response;
      if (key === null) return r;
      const prev = at(key)[which];
      // A later write moves only installations holding the previous serial.
      const master = r.master_unchecked || !!prev?.master;
      const board = r.board_unchecked || (!!prev?.board && !r.value);
      if (master || board || prev) put(key, { ...at(key), [which]: master || board ? { text: "", error: false, master, board } : undefined });
      return r;
    },
    async reconcile(key: string, before: Warnings, read: SerialRead, storedMaster: () => Promise<string | null>) {
      const stored = before.bms?.master ? await storedMaster().catch(() => undefined) : undefined;
      const next = { ...at(key) };
      let changed = false;
      for (const which of ["battery", "bms"] as const) {
        const warning = before[which];
        if (!warning || warning !== next[which]) continue;
        const n = settleNote(warning, which, read, stored, () => "");
        if (!n?.master && !n?.board) { delete next[which]; changed = true; }
      }
      if (changed) put(key, next);
    },
  };
}

const warnings = serialWarnings();

/** Battery (String 1, 0xA2/0xA3) and BMS serial number (String 2, 0xA4/0xA5) of the chosen pack, each with a write. */
export function SerialLine({ address, usable, locked, onBusy, linkKey, installation }: { address: number | null; usable: boolean; locked?: boolean; onBusy?: (busy: boolean) => void; linkKey: string; installation: string | null }) {
  const { t } = useTranslation();
  const [read, setRead] = useState<SerialNumbers | { error: string } | null>(null);
  const [input, setInput] = useState<Record<Which, string>>({ battery: "", bms: "" });
  const [busy, setBusy] = useState<Which | null>(null);
  const [note, setNote] = useState<Partial<Record<Which, Note>>>({});
  const place = installation && address !== null ? JSON.stringify([installation, address]) : null;
  const pending = useSyncExternalStore(warnings.subscribe, () => warnings.at(place ?? ""));
  const [reload, setReload] = useState(0);
  const [readAt, setReadAt] = useState<Date | null>(null);
  // „BMS-Nummer übernehmen“ filled the battery field: what to know about the value (cut, CAN shows only part)
  const [fillNote, setFillNote] = useState<string | null>(null);
  const current = useCurrent(`${linkKey}|${address}`);
  useEffect(() => onBusy?.(busy !== null), [busy]); // eslint-disable-line react-hooks/exhaustive-deps
  // nothing typed for one pack may be written to another, nor to the same address of another bank or connection; its
  // read time is not this one's
  useEffect(() => { setInput({ battery: "", bms: "" }); setNote({}); setFillNote(null); setReadAt(null); }, [address, linkKey, installation]);
  useEffect(() => {
    setRead(null);
    if (address === null || !usable) return;
    let alive = true;
    const a = address, l = linkNow();
    const beforeRead = warnings.at(place ?? "");
    api.serialNumbers(a).then(async (r) => {
      if (!alive) return;
      setRead(r); setReadAt(new Date());
      // what the pack reports now is also the pack view's (on the connection it was asked on)
      const answered = (v: SerialValue) => v.kind !== "no_answer" && v.kind !== "unavailable";
      confirmIdentity(a, { ...(answered(r.battery) ? { battery: r.battery } : {}), ...(answered(r.bms) ? { bms: r.bms } : {}) }, l);
      if (place) {
        await warnings.reconcile(place, beforeRead, r, async () =>
          (await api.maintInstallations()).find((i) => i.id === installation)?.master_serial ?? null);
        if (!alive) return;
      }
      // a write without a read-back: this read says whether it arrived; the installation's part stays until it matches
      setNote((n) => {
        const next = { ...n };
        for (const which of ["battery", "bms"] as Which[]) {
          const before = n[which];
          if (!before) continue;
          next[which] = settleNote(before, which, r, undefined, (res) => (res === "done" ? t("snw.done") : t("snw.mismatch", { text: serialText(r[which], which, "pack", a === 0, t).text })));
          if (before.sent !== undefined && next[which]?.sent === undefined && !next[which]?.error) setInput((i) => ({ ...i, [which]: "" }));
        }
        return next;
      });
    }, (e) => alive && setRead({ error: errorText(e, t) }));
    return () => { alive = false; };
  }, [address, usable, reload, linkKey, place]); // eslint-disable-line react-hooks/exhaustive-deps
  if (address === null || !decideUi("pack.section", { source: null, chosen: null, address, connected: usable, offered: true }).visible) return null;

  const write = async (which: Which) => {
    const a = address, text = input[which].trim(), key = `${linkKey}|${a}`;
    // the installation's open part stays through a new attempt: only the installation holding the value clears it
    setBusy(which); setNote((n) => ({ ...n, [which]: null }));
    try {
      const r = await warnings.write(place, which, api.setSerial(a, which, text));
      if (current.current !== key) return; // another pack or connection is shown now
      // what the pack reports now: also the pack view's header (it read the serials once at connecting)
      if (r.value) { setRead((s) => (s && "battery" in s ? { ...s, [which]: r.value } : s)); confirmIdentity(a, { [which]: r.value }); }
      const res = serialSetResult(text, r.value);
      const extra = !r.master_unchecked && r.master_updated.length ? ` ${t("snw.masterUpdated", { names: r.master_updated.join(", ") })}` : "";
      setNote((n) => ({ ...n, [which]: {
        text: (res === "done" ? t("snw.done") : res === "mismatch" ? t("snw.mismatch", { text: r.value ? serialText(r.value, which, "pack", a === 0, t).text : "" }) : t("snw.unread", { err: r.read_error ?? "" })) + extra,
        error: res === "mismatch", unread: res === "unread", ...(res === "unread" ? { sent: text } : {}),
      } }));
      if (res === "done") { setInput((i) => ({ ...i, [which]: "" })); if (which === "battery") setFillNote(null); }
    } catch (e) {
      if (current.current === key) setNote((n) => ({ ...n, [which]: { text: refusal(e) ? t("snw.refused") : String(e).startsWith("pre-read") ? t("snw.preRead") : writeError(e, t, (err) => t("snw.error", { err })), error: true } }));
    } finally { setBusy(null); }
  };

  // the battery serial is the only one the CAN socket shows (master only): offer the BMS serial for it when it is
  // empty, the placeholder or another value; the user still writes it
  const bmsValue = read && "bms" in read && read.bms.kind === "set" && !read.bms.truncated ? read.bms.value : null;
  const battery = read && "battery" in read ? read.battery : null;
  const offerBms = !!bmsValue && !!battery && (battery.kind === "empty" || battery.kind === "placeholder" || (battery.kind === "set" && battery.value !== bmsValue));
  const useBms = () => {
    if (!bmsValue) return;
    const f = batteryFromBms(bmsValue);
    setInput((i) => ({ ...i, battery: f.text }));
    setFillNote([f.cut ? t("snw.useBmsCut", { n: SERIAL_MAX }) : "", f.beyondCan ? t("snw.useBmsCan", { n: CAN_SHOWN }) : ""].filter(Boolean).join(" ") || null);
  };

  const row = (which: Which) => {
    const v = read && "battery" in read ? read[which] : undefined;
    const shown = v ? serialText(v, which, "pack", address === 0, t) : null;
    const s = input[which];
    const bad = s !== "" && !serialInputOk(s);
    const n = pending[which] ? { ...pending[which], ...note[which] } : note[which];
    return (
      <div className="space-y-1">
        <div className="flex flex-wrap items-center gap-x-3 gap-y-2">
          <span className="w-32 text-muted">{t(`snw.${which}`)}</span>
          <span className="min-w-56 font-mono text-xs" title={shown?.title}>{read === null ? t("snw.reading") : shown?.text ?? "–"}</span>
          <input value={s} onChange={(e) => setInput((i) => ({ ...i, [which]: e.target.value }))} maxLength={40} disabled={actLocked(!!busy, !!locked)}
            placeholder={t("snw.placeholder")} aria-label={`${t(`snw.${which}`)}: ${t("snw.placeholder")}`}
            className={`h-8 w-72 rounded-md border bg-surface px-2 font-mono text-xs text-ink outline-none focus:border-charge ${bad ? "border-alarm" : "border-line"}`} />
          <Button size="sm" disabled={actLocked(!!busy, !!locked) || !serialInputOk(s)} onClick={() => write(which)}>{busy === which ? t("snw.writing") : t("snw.write")}</Button>
          {which === "battery" && offerBms && (
            <Button size="sm" variant="ghost" disabled={actLocked(!!busy, !!locked)} onClick={useBms} title={t("snw.useBmsHint")}>{t("snw.useBms")}</Button>
          )}
          {bad && <span className="text-alarm">{t("snw.invalid")}</span>}
        </div>
        {which === "battery" && fillNote && <StatusLine>{fillNote}</StatusLine>}
        {n && <StatusLine tone={n.error || n.master || n.board ? "error" : "ok"}>{[n.text, n.master ? t("snw.masterUnchecked") : "", n.board ? t("snw.boardUnchecked") : ""].filter(Boolean).join(" ")}</StatusLine>}
        {/* an unconfirmed result: read this pack's serials again (nothing is written) */}
        {n?.unread && <Button size="sm" variant="ghost" disabled={actLocked(!!busy, !!locked)} onClick={() => setReload((x) => x + 1)}>{t("snw.reload")}</Button>}
      </div>
    );
  };

  return (
    <div className="space-y-2 border-t border-line pt-3 text-sm">
      <SectionHead icon={Hash} title={t("snw.title")} help="topic.paramWrite" onReload={() => setReload((r) => r + 1)} reloading={read === null}
        reloadDisabled={actLocked(!!busy, !!locked)} reloadLabel={t("snw.reload")} readAt={readAt} />
      {read && "error" in read && <StatusLine tone="error">{t("snw.readError", { err: read.error })}</StatusLine>}
      {row("battery")}
      {row("bms")}
      {address === 0 && <StatusLine>{t("snw.masterHint")}</StatusLine>}
    </div>
  );
}
