import { useEffect, useRef, useState } from "react";
import { actLocked, decideUi, lockProps } from "../locks";
import { useTranslation } from "react-i18next";
import { Clock } from "lucide-react";
import { api, isDemo, linkNow, type BmsTime, type Bus } from "../api";
import { bankRefusal, errorText, writeError } from "../control";
import { CLOCK_OK_S, clockDiff, durationText, fmtBmsTime, fromBmsTime, toBmsTime, zoneLabel } from "../bmsMemory";
import { cn } from "../lib/utils";
import { clockAccess, clockTargets, type Firmware } from "../power";
import { SectionHead, StatusLine } from "./Section";
import { Button } from "./ui/button";
import { useNow } from "./live";
import { accessHint } from "../access";

const no = (a: number) => String(a).padStart(2, "0");

/** A clock read: the BMS time and the PC time of the read, so the BMS time can tick on. */
type Read = { bms: BmsTime; at: number } | { error: string } | null;

/** Reads the clock of `address` whenever it, `enabled` or the connection (`linkKey`) changes; `reload` reads again. */
export function useBmsClock(address: number | null, enabled: boolean, linkKey = "") {
  const [read, setRead] = useState<Read>(null);
  const [gen, setGen] = useState(0);
  useEffect(() => {
    setRead(null);
    if (address === null || !enabled) return;
    let alive = true;
    api.bmsClock(address).then((bms) => alive && setRead({ bms, at: Date.now() }), (e) => alive && setRead({ error: String(e) }));
    return () => { alive = false; };
  }, [address, enabled, gen, linkKey]);
  return { read, setRead, reload: () => setGen((g) => g + 1) };
}

/** BMS clock minus PC clock in s, or null without a read. */
export const readDiff = (read: Read) => (read && "bms" in read ? clockDiff(read.bms, new Date(read.at)) : null);

export function DiffText({ diff, className }: { diff: number; className?: string }) {
  const { t } = useTranslation();
  const ok = Math.abs(diff) < CLOCK_OK_S;
  return (
    <span className={cn(ok ? "text-ok" : "text-discharge", className)}>
      {ok ? t("clock.ok") : t(diff > 0 ? "clock.ahead" : "clock.behind", { d: durationText(diff) })}
    </span>
  );
}

/** The pack chosen in the Parameters view's pack picker; every pack section below it acts on that pack. */
export function usePackChoice(packs: number[]) {
  const [address, setAddress] = useState<number | null>(packs[0] ?? null);
  useEffect(() => { if (address === null || !packs.includes(address)) setAddress(packs[0] ?? null); }, [packs.join(",")]); // eslint-disable-line react-hooks/exhaustive-deps
  return [address, setAddress] as const;
}

/** The clock line of the parameters view: BMS time, PC time, difference, and setting it to the PC's local time. Over the
 *  CAN socket only for a pack with the power and clock service (`power.ts`). */
export function ClockLine({ connected, bus, packs, address, locked, onBusy, installation = true, firmware, powerLock, linkKey = "" }: {
  connected: boolean; bus: Bus | null; packs: number[]; address: number | null;
  /** the installation and connection: a read or result of another one is not shown */
  linkKey?: string;
  /** false with „Nur ansehen“: the clock is read, not set */
  installation?: boolean;
  /** CAN socket: the pack's image flag for the clock as this connection proved it, and its lock bit as last seen */
  /** each pack's firmware as this connection proved it (`power.ts` `packFirmware`) */
  firmware?: (a: number) => Firmware; powerLock?: (a: number) => boolean | null;
  /** another write (CAN protocol, calibration) runs: the clock buttons wait */
  locked?: boolean; onBusy?: (busy: boolean) => void;
}) {
  const { t, i18n } = useTranslation();
  const lang = i18n.language;
  const now = useNow();
  const can = bus === "can" && !isDemo;
  const fwOf = (a: number | null): Firmware => (a !== null && firmware?.(a)) || { patch: { kind: "unknown" }, flags: null, caps: null };
  const accessOf = (a: number | null, lock: boolean | null) => clockAccess({ connected, bus, demo: isDemo, installation, fw: fwOf(a), locked: lock });
  const access = accessOf(address, address !== null ? powerLock?.(address) ?? null : null);
  const usable = access.read;
  const { read, setRead, reload } = useBmsClock(address, usable, linkKey);
  const [busy, setBusyState] = useState<string | null>(null);
  // the parent's lock (pack picker, other writes) is set in the same event as the clock buttons', before the first request
  const setBusy = (b: string | null) => { setBusyState(b); onBusy?.(b !== null); };
  const [note, setNote] = useState<{ text: string; error: boolean } | null>(null);
  useEffect(() => setNote(null), [address, linkKey]);
  // a set's answer belongs to the pack and connection it was sent to
  const shown = useRef("");
  shown.current = `${linkKey}|${address}`;
  // „Alle Packs stellen“: every pack the catalog lets set the clock over this channel (each lock is read fresh before its
  // command); offered as soon as one qualifies, whichever pack is chosen
  const batch = clockTargets(packs, (a) => accessOf(a, null).write);
  const all = decideUi("clock.setAll", { source: null, chosen: null, available: packs.length > 1 && batch.targets.length > 0, busy: !!busy, held: !!locked });

  // the label names exactly what a click sends: this second's local time and the zone it belongs to
  const pc = new Date(now);
  const label = t("clock.set", { time: fmtBmsTime(toBmsTime(pc), lang), zone: zoneLabel(pc, lang) });

  const setOne = async () => {
    if (address === null) return;
    const key = shown.current;
    setBusy(t("clock.setting")); setNote(null);
    try {
      const bms = await api.setBmsClock(address, toBmsTime(new Date()));
      if (shown.current === key) setRead({ bms, at: Date.now() });
    } catch (e) { if (shown.current === key) setNote({ text: writeError(e, t, (err) => t("clock.setError", { err })), error: true }); }
    finally { setBusy(null); }
  };
  const setAll = async () => {
    setNote(null);
    // each failure with its own reason (a bank refusal, a lock read fresh, no answer)
    const failed: string[] = [];
    // the series belongs to the installation and connection it began on: after a switch the rest is not set
    const link = linkNow(), key = shown.current;
    let set = 0;
    // over the CAN socket a pack without the service is skipped and named, nothing is sent to it
    const { targets, skipped } = batch;
    for (const [n, a] of targets.entries()) {
      if (linkNow() !== link) break;
      setBusy(t("clock.settingAll", { pack: no(a), n: n + 1, of: targets.length }));
      try {
        const bms = await api.setBmsClock(a, toBmsTime(new Date()));
        set += 1;
        if (`${linkKey}|${a}` === shown.current && linkNow() === link) setRead({ bms, at: Date.now() });
      } catch (e) { failed.push(`${no(a)} (${bankRefusal(e) ? errorText(e, t) : writeError(e, t, (err) => err)})`); }
    }
    setBusy(null);
    // another installation or connection is shown now: its section gets no note of this run
    if (!shown.current.startsWith(`${key.slice(0, key.lastIndexOf("|"))}|`)) return;
    if (linkNow() !== link) { setNote({ text: t("clock.setAllStopped", { ok: set, of: targets.length }), error: true }); return; }
    const done = t("clock.setAllDone", { ok: targets.length - failed.length, of: targets.length });
    const skip = skipped.length ? ` ${t("clock.setAllSkipped", { list: skipped.map(no).join(", ") })}` : "";
    setNote({ text: `${failed.length ? `${done} ${t("clock.setAllFailed", { list: failed.join("; ") })}` : done}${skip}`, error: failed.length > 0 });
  };

  const diff = readDiff(read);
  const bmsNow = read && "bms" in read ? toBmsTime(new Date(fromBmsTime(read.bms).getTime() + (now - read.at))) : null;
  return (
    <div className="space-y-2 border-t border-line pt-3 text-sm">
      <SectionHead icon={Clock} title={t("clock.title")} help="topic.bmsHistory" onReload={decideUi("pack.section", { source: null, chosen: null, address, connected: usable, offered: true }).visible ? reload : undefined}
        reloading={usable && address !== null && read === null} reloadDisabled={actLocked(!!busy, !!locked)} readAt={read && "bms" in read ? new Date(read.at) : null} />
      <div className="flex flex-wrap items-center gap-x-3 gap-y-2">
        {usable && read && "bms" in read && (
          <>
            <span className="tabular-nums">{t("clock.bms", { time: fmtBmsTime(bmsNow!, lang) })}</span>
            <span className="tabular-nums text-muted">{t("clock.pc", { time: fmtBmsTime(toBmsTime(pc), lang) })}</span>
            <DiffText diff={diff!} />
          </>
        )}
      </div>
      {!usable ? (
        <StatusLine tone={access.unsupported ? "warn" : "muted"}>{access.unsupported ? accessHint(t, "clock.canBus") : accessHint(t, "clock.needConnection")}</StatusLine>
      ) : read === null ? (
        <StatusLine>{t("clock.reading")}</StatusLine>
      ) : "error" in read && (
        <StatusLine tone="error">{t("clock.readError", { err: read.error })}</StatusLine>
      )}
      {decideUi("pack.section", { source: null, chosen: null, address, connected: usable, offered: access.write }).visible && (
        <div className="flex flex-wrap items-center gap-2">
          <Button size="sm" {...lockProps(decideUi("section.act", { source: null, chosen: null, busy: !!busy, held: !!locked }), t)} onClick={setOne} className="tabular-nums">{label}</Button>
        </div>
      )}
      {all.visible && (
        <div className="flex flex-wrap items-center gap-2">
          <Button size="sm" variant="ghost" {...lockProps(all, t)} onClick={setAll}>{t("clock.setAll")}</Button>
          <span className="text-muted">{t("clock.setAllPreview", { list: batch.targets.map(no).join(", ") })}
            {batch.skipped.length > 0 && ` ${t("clock.setAllSkipped", { list: batch.skipped.map(no).join(", ") })}`}</span>
        </div>
      )}
      {usable && access.write && address !== null && <StatusLine>{busy ?? (can ? `${t("clock.hint")} ${t("clock.canHint")}` : t("clock.hint"))}</StatusLine>}
      {usable && installation && can && !access.write && <StatusLine tone="warn">{t("clock.locked")}</StatusLine>}
      {note && <StatusLine tone={note.error ? "error" : "ok"}>{note.text}</StatusLine>}
    </div>
  );
}
