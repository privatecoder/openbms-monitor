import { useEffect, useState } from "react";
import { actLocked, decideUi } from "../locks";
import { useTranslation } from "react-i18next";
import { Hash } from "lucide-react";
import { api, linkNow, type SerialNumbers, type SerialRead, type SerialValue } from "../api";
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

// the installation's open parts per installation, address and serial: they outlive a pack switch or a view change
const openParts = new Map<string, { master?: boolean; board?: boolean }>();
const partsOf = (n: Note) => (n?.master || n?.board ? { master: n.master, board: n.board } : {});
const partsKey = (installation: string, address: number, which: Which) => `${installation}|${address}|${which}`;
const restored = (installation: string | null, address: number | null) => {
  const n: Partial<Record<Which, Note>> = {};
  if (installation === null || address === null) return n;
  for (const which of ["battery", "bms"] as Which[]) {
    const p = openParts.get(partsKey(installation, address, which));
    if (p) n[which] = { text: "", error: false, ...p };
  }
  return n;
};

/** Battery (String 1, 0xA2/0xA3) and BMS serial number (String 2, 0xA4/0xA5) of the chosen pack, each with a write. */
export function SerialLine({ address, usable, locked, onBusy, linkKey, installation }: { address: number | null; usable: boolean; locked?: boolean; onBusy?: (busy: boolean) => void; linkKey: string; installation: string | null }) {
  const { t } = useTranslation();
  const [read, setRead] = useState<SerialNumbers | { error: string } | null>(null);
  const [input, setInput] = useState<Record<Which, string>>({ battery: "", bms: "" });
  const [busy, setBusy] = useState<Which | null>(null);
  const [note, setNote] = useState<Partial<Record<Which, Note>>>({});
  const [reload, setReload] = useState(0);
  const [readAt, setReadAt] = useState<Date | null>(null);
  // „BMS-Nummer übernehmen“ filled the battery field: what to know about the value (cut, CAN shows only part)
  const [fillNote, setFillNote] = useState<string | null>(null);
  const current = useCurrent(`${linkKey}|${address}`);
  useEffect(() => onBusy?.(busy !== null), [busy]); // eslint-disable-line react-hooks/exhaustive-deps
  // nothing typed for one pack may be written to another, nor to the same address of another bank or connection; its
  // read time is not this one's
  // an installation part still open comes back with the pack
  useEffect(() => { setInput({ battery: "", bms: "" }); setNote(restored(installation, address)); setFillNote(null); setReadAt(null); }, [address, linkKey, installation]);
  useEffect(() => {
    if (installation === null || address === null) return;
    for (const which of ["battery", "bms"] as Which[]) {
      const n = note[which], k = partsKey(installation, address, which);
      if (n?.master || n?.board) openParts.set(k, { master: n.master, board: n.board }); else if (n !== undefined) openParts.delete(k);
    }
  }, [note]); // eslint-disable-line react-hooks/exhaustive-deps
  useEffect(() => {
    setRead(null);
    if (address === null || !usable) return;
    let alive = true;
    const a = address, l = linkNow();
    api.serialNumbers(a).then(async (r) => {
      if (!alive) return;
      setRead(r); setReadAt(new Date());
      // what the pack reports now is also the pack view's (on the connection it was asked on)
      const answered = (v: SerialValue) => v.kind !== "no_answer" && v.kind !== "unavailable";
      confirmIdentity(a, { ...(answered(r.battery) ? { battery: r.battery } : {}), ...(answered(r.bms) ? { bms: r.bms } : {}) }, l);
      // the installation's stored master serial, when a note still waits for it to match
      let stored: string | null | undefined;
      if (installation && note.bms?.master) {
        try { stored = (await api.maintInstallations()).find((i) => i.id === installation)?.master_serial ?? null; } catch { stored = undefined; }
        if (!alive) return;
      }
      // a write without a read-back: this read says whether it arrived; the installation's part stays until it matches
      setNote((n) => {
        const next = { ...n };
        for (const which of ["battery", "bms"] as Which[]) {
          const before = n[which];
          if (!before) continue;
          next[which] = settleNote(before, which, r, stored, (res) => (res === "done" ? t("snw.done") : t("snw.mismatch", { text: serialText(r[which], which, "pack", a === 0, t).text })));
          if (before.sent !== undefined && next[which]?.sent === undefined && !next[which]?.error) setInput((i) => ({ ...i, [which]: "" }));
        }
        return next;
      });
    }, (e) => alive && setRead({ error: errorText(e, t) }));
    return () => { alive = false; };
  }, [address, usable, reload, linkKey]); // eslint-disable-line react-hooks/exhaustive-deps
  if (address === null || !decideUi("pack.section", { source: null, chosen: null, address, connected: usable, offered: true }).visible) return null;

  const write = async (which: Which) => {
    const a = address, text = input[which].trim(), key = `${linkKey}|${a}`;
    // the installation's open part stays through a new attempt: only the installation holding the value clears it
    setBusy(which); setNote((n) => ({ ...n, [which]: n[which]?.master || n[which]?.board ? { text: "", error: false, ...partsOf(n[which] ?? null) } : null }));
    try {
      const r = await api.setSerial(a, which, text);
      if (current.current !== key) return; // another pack or connection is shown now
      // what the pack reports now: also the pack view's header (it read the serials once at connecting)
      if (r.value) { setRead((s) => (s && "battery" in s ? { ...s, [which]: r.value } : s)); confirmIdentity(a, { [which]: r.value }); }
      const res = serialSetResult(text, r.value);
      const extra = !r.master_unchecked && r.master_updated.length ? ` ${t("snw.masterUpdated", { names: r.master_updated.join(", ") })}` : "";
      setNote((n) => ({ ...n, [which]: {
        text: (res === "done" ? t("snw.done") : res === "mismatch" ? t("snw.mismatch", { text: r.value ? serialText(r.value, which, "pack", a === 0, t).text : "" }) : t("snw.unread", { err: r.read_error ?? "" })) + extra,
        error: res === "mismatch", unread: res === "unread", ...(res === "unread" ? { sent: text } : {}),
        // a master left open before stays open: this write moved only installations that held the value before it
        master: r.master_unchecked || !!n[which]?.master,
        // String 1 kept for the board now (read back and stored) settles an earlier open one
        board: r.board_unchecked || (!!n[which]?.board && !r.value),
      } }));
      if (res === "done") { setInput((i) => ({ ...i, [which]: "" })); if (which === "battery") setFillNote(null); }
    } catch (e) {
      if (current.current === key) setNote((n) => ({ ...n, [which]: { ...partsOf(n[which] ?? null), text: refusal(e) ? t("snw.refused") : String(e).startsWith("pre-read") ? t("snw.preRead") : writeError(e, t, (err) => t("snw.error", { err })), error: true } }));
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
    const n = note[which];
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
