import { useEffect, useRef, useState } from "react";
import { actLocked, decideUi, lockProps } from "../locks";
import { useTranslation } from "react-i18next";
import { Wrench } from "lucide-react";
import { api, chosenInstallation, type MarkerView } from "../api";
import { markerError, markerLine } from "../marker";
import { useCurrent } from "./Calibration";
import { SectionHead, StatusLine } from "./Section";
import { Button } from "./ui/button";

/** „Wartungs-Marker“ next to „Steuern“: read the marker of the chosen pack over this connection, also without an
 *  installation; set and clear it only with one. CAN socket: the master; RS485-1/2: image flag bit 4, clear only. */
export function MarkerSection({ address, bus, locked, onBusy, onChanged, linkKey }: {
  address: number | null; bus: "can" | "pack" | null; locked?: boolean; onBusy?: (busy: boolean) => void;
  /** a read or change at the master: the maintenance banner reloads */
  onChanged?: () => void;
  /** installation and connection: results of an action begun on another one are dropped */
  linkKey: string;
}) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const [view, setView] = useState<MarkerView | null>(null);
  const [busy, setBusy] = useState<"read" | "set" | "clear" | null>(null);
  const [note, setNote] = useState<{ text: string; tone: "ok" | "error" } | null>(null);
  const current = useCurrent(address);
  const linkNow = useCurrent(linkKey);
  const gen = useRef(0);
  const same = (a: number, lk: string) => current.current === a && linkNow.current === lk;
  // only a set or clear holds the view's other writes and the pack picker; a read stays local (a late answer is dropped
  // by `gen` and the link)
  useEffect(() => onBusy?.(busy === "set" || busy === "clear"), [busy]); // eslint-disable-line react-hooks/exhaustive-deps

  const masterOnly = bus === "can" && address !== null && address !== 0;
  const run = async (k: "read" | "set" | "clear", a: number) => {
    const mine = ++gen.current, lk = linkNow.current;
    setBusy(k); setNote(null);
    try {
      const v = k === "read" ? await api.markerRead(a) : await api.markerSet(a, k === "set");
      if (gen.current !== mine || !same(a, lk)) return;
      setView(v);
      if (k !== "read") setNote({ text: t(k === "set" ? "mk.doneSet" : v.slaves === null ? "mk.doneClearUnread" : v.slaves ? "mk.doneClearPolls" : "mk.doneClear", { n: v.slaves ?? 0 }), tone: "ok" });
      if (a === 0) onChanged?.();
    } catch (e) {
      if (gen.current === mine && same(a, lk)) setNote({ text: markerError(e, t), tone: "error" });
      if (k !== "read" && a === 0) onChanged?.();
    } finally {
      if (gen.current === mine) setBusy(null);
    }
  };
  useEffect(() => {
    gen.current++;
    setView(null); setNote(null); setBusy(null);
    if (open && address !== null && bus && !masterOnly) void run("read", address);
  }, [open, address, bus, linkKey]); // eslint-disable-line react-hooks/exhaustive-deps
  if (address === null || !bus) return null;

  // its own action, or another write holding the section (`locks.ts`)
  const disabled = actLocked(busy !== null, !!locked);
  // set and clear only for an installation; „Nur ansehen“ reads (the backend refuses a change too)
  const change = decideUi("marker.change", { source: null, chosen: chosenInstallation(), busy: busy !== null, held: !!locked });
  const line = view ? markerLine(view, t) : null;
  return (
    <div className="space-y-3 border-t border-line pt-3 text-sm">
      <SectionHead icon={Wrench} title={t("mk.title")} help="topic.maintenance" open={open} onToggle={() => setOpen(!open)} closedHint={t("mk.closed")}
        onReload={open && !masterOnly ? () => void run("read", address) : undefined} reloading={busy === "read"} reloadDisabled={disabled} />
      {open && (
        <div className="space-y-2">
          {masterOnly && <StatusLine>{t("mk.masterOnly")}</StatusLine>}
          {line && <StatusLine tone={line.tone}>{line.text}</StatusLine>}
          {view && change.visible && (view.may_set || view.may_clear) && (
            <div className="flex flex-wrap items-center gap-2">
              {view.may_set && <Button size="sm" variant="secondary" {...lockProps(change, t)} onClick={() => void run("set", address)}>{busy === "set" ? t("mk.setting") : t("mk.set")}</Button>}
              {view.may_clear && <Button size="sm" variant="secondary" {...lockProps(change, t)} onClick={() => void run("clear", address)}>{busy === "clear" ? t("mk.clearing") : t("mk.clear")}</Button>}
            </div>
          )}
          {view && change.note && <StatusLine>{t(change.note.key)}</StatusLine>}
          {change.visible && view?.may_set && <StatusLine>{t("mk.setHint")}</StatusLine>}
          {change.visible && view?.may_clear && <StatusLine>{t(view.bus === "can" ? "mk.clearHint" : "mk.clearHintPack")}</StatusLine>}
          {note && <StatusLine tone={note.tone}>{note.text}</StatusLine>}
        </div>
      )}
    </div>
  );
}
