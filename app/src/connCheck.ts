import type { TFunction } from "i18next";
import type { Bus, Installation, LinkState, MqttSettings, OtherBus } from "./api";
import { preselect, storedPort } from "./maint";
import { DIP_MAX } from "./access";
import { decode, kindOf } from "./errors";
import type { UiFacts } from "./locks";

/** what a connect's check heard when no pack answered */
export type NoAnswer = { noise: boolean; intra: boolean; busy?: boolean };

const BAUD: Record<Bus, number> = { pack: 19200, can: 9600 };
const other = (b: Bus): Bus => (b === "pack" ? "can" : "pack");
const pad = (a: number) => String(a).padStart(2, "0");

/** the connect error `{ kind: "no-answer", noise, intra, busy }`, else null */
export function noAnswer(e: unknown): NoAnswer | null {
  const v = decode(e);
  return v?.kind === "no-answer" ? { noise: !!v.noise, intra: !!v.intra, busy: !!v.busy } : null;
}

/** What the installations of a gateway address (TCP) offer, asked for `req` and answered now (`now`): an answer for
 *  an address or a choice changed meanwhile is `stale` and dropped. The chosen installation is never switched by
 *  itself: one other installation is a suggestion („Übernehmen“), several without the chosen one ask to pick. */
export function gatewayAnswer(req: { target: string; chosen: string | null }, now: { target: string; chosen: string | null }, known: Pick<Installation, "id">[]):
  { do: "stale" } | { do: "keep" } | { do: "suggest"; id: string } | { do: "pick" } {
  if (req.target.trim().toLowerCase() !== now.target.trim().toLowerCase() || req.chosen !== now.chosen) return { do: "stale" };
  const d = preselect(now.chosen, known);
  return d.do === "use" ? { do: "suggest", id: d.id } : d;
}

/** the backend stopped connecting on „Abbrechen“ */
export const connectCancelled = (e: unknown): boolean => kindOf(e) === "cancelled";

/** the first sentence: what was heard on the chosen bus */
export function firstLine(bus: Bus, n: NoAnswer, t: TFunction): string {
  const p = { bus: t(`conn.busName.${bus}`), baud: BAUD[bus] };
  if (n.intra) return t("conn.check.intra");
  // traffic without a pause: requests were not even sent
  if (n.busy) return t("conn.check.busy", p);
  return n.noise ? t("conn.check.noise", p) : t("conn.check.none", p);
}

/** The message after a failed check, and the bus to offer when the other one answered. A USB port has been
 *  asked at the other baud rate (`probe`), a gateway cannot be (its baud rate is set in the gateway). */
export function explain(bus: Bus, n: NoAnswer, probe: OtherBus | null, t: TFunction): { text: string; offer: Bus | null } {
  const first = firstLine(bus, n, t);
  if (!probe) return { text: `${first} ${t("conn.check.hintTcp")}`, offer: null };
  const o = other(bus);
  if (probe.answered != null) {
    const addr = pad(probe.answered);
    // an answer at 9600 baud from a pack that knows 0x47 is RS485-1/2 of an old firmware, not the CAN socket
    if (probe.pack_at_9600) return { text: `${first} ${t("conn.check.pack9600", { addr })}`, offer: null };
    return { text: `${first} ${t(o === "can" ? "conn.check.otherCan" : "conn.check.otherPack", { addr })}`, offer: o };
  }
  const second = probe.busy ? t("conn.check.otherBusy", { baud: BAUD[o] }) : probe.noise ? t("conn.check.otherNoise", { baud: BAUD[o] }) : t("conn.check.otherNone", { baud: BAUD[o] });
  return { text: `${first} ${second} ${t("conn.check.hintSerial")}`, offer: null };
}

/** after the device query of a fixed pack count: which packs stayed silent (empty when all answered) */
export function partialLine(addrs: number[], found: number[], t: TFunction): string {
  const missing = addrs.filter((a) => !found.includes(a));
  if (!missing.length || !found.length) return "";
  return t("conn.partial", { n: addrs.length - missing.length, total: addrs.length, list: missing.map(pad).join(", ") });
}

/** The packs the connect's device query missed: `expected` were asked, `missing` did not answer, `searched` what the
 *  search of 0..15 found afterwards (null: no search). */
export interface Gap { expected: number[]; missing: number[]; searched: number[] | null }

/** The connect's gap note against the packs answering now: only the addresses still silent are named, and the note is
 *  gone once all have answered (a pack slow at connect is polled on). */
export function gapLine(g: Gap, answering: number[], t: TFunction): string {
  const still = g.missing.filter((a) => !answering.includes(a));
  if (!still.length) return "";
  if (g.searched) {
    const silent = still.filter((a) => !g.searched!.includes(a));
    const silentNote = silent.length ? t("conn.expectedSilent", { count: silent.length, list: silent.map(pad).join(", ") }) : "";
    return [fixedSearchedLine(still, g.searched, t), silentNote].filter(Boolean).join(" ");
  }
  return still.length === g.expected.length ? t("conn.noAnswer") : partialLine(g.expected, g.expected.filter((a) => !still.includes(a)), t);
}

/** The gap without the packs that have answered by now: an answer ends a pack's gap for good, so a monitor stopped
 *  later (no fresh values at all) does not bring the note back; null once none is left. */
export function pruneGap(g: Gap, answering: number[]): Gap | null {
  const missing = g.missing.filter((a) => !answering.includes(a));
  if (!missing.length) return null;
  return missing.length === g.missing.length ? g : { ...g, missing };
}

/** A fixed pack count (0..n-1) or a fixed address (k) is polled without a search, always: before the device query
 *  (`found` null) the fixed set is kept whatever answered the connect check (the master's system values on the CAN
 *  socket answer as 00, another pack may answer outside the set). After the device query a count searches as soon as
 *  any expected address is missing (a pack may sit outside 0..n-1), a fixed address only when it does not answer; what
 *  that search finds beyond the set is offered, never polled without a click („Mit abfragen“). */
export function fixedFallback(fixed: number[], found: number[] | null, mode: "count" | "address" = "count"): "keep" | "search" {
  if (found === null) return "keep";
  const missing = fixed.filter((a) => !found.includes(a));
  if (mode === "count" ? missing.length > 0 : missing.length === fixed.length) return "search";
  return "keep";
}

/** The connect check was answered by a pack outside the fixed set (not by the master's system values): said with the
 *  connect message; the set is polled all the same. */
export const fixedOutside = (fixed: number[], answered: number, system: boolean): boolean => !system && !fixed.includes(answered);

/** After a fallback search: the expected addresses stay (a pack silent at connect is polled on, so its return shows),
 *  plus the packs found outside them; sorted, without doubles. */
export function mergeAfterSearch(expected: number[], found: number[]): number[] {
  return [...new Set([...expected, ...found])].sort((a, b) => a - b);
}

/** The packs a search found beyond the ones polled: offered („Mit abfragen“), never added without a click. */
export const extraFound = (polled: number[], found: number[]): number[] => found.filter((a) => !polled.includes(a)).sort((a, b) => a - b);

/** While connected: the addresses actually polled and the ones answering, next to the selection asked for. Null when
 *  every polled pack answers and the poll is the selection (nothing to tell apart). */
export function polledLine(sel: PackSel, polled: number[], answering: number[], t: TFunction): string | null {
  const want = selAddresses(sel);
  const silent = polled.filter((a) => !answering.includes(a));
  const same = want === null || (want.length === polled.length && want.every((a) => polled.includes(a)));
  if (!polled.length || (same && !silent.length)) return null;
  const list = (l: number[]) => (l.length ? l.map(pad).join(", ") : "–");
  return t("conn.polledLine", { polled: list(polled), answering: list(polled.filter((a) => answering.includes(a))) });
}

/** „Keine Antwort an Adresse 00–02; gesucht: Pack 01 gefunden“ (`missing`: the expected addresses that did not answer;
 *  `found`: what the search found). */
export function fixedSearchedLine(missing: number[], found: number[], t: TFunction): string {
  const contiguous = missing.every((a, i) => i === 0 || a === missing[i - 1] + 1);
  const range = missing.length > 1 && contiguous ? `${pad(missing[0])}–${pad(missing[missing.length - 1])}` : missing.length ? missing.map(pad).join(", ") : pad(0);
  const result = found.length ? t("conn.searchedFound", { count: found.length, list: found.map(pad).join(", ") }) : t("conn.searchedNone");
  return t("conn.fixedMissed", { range, result });
}

/** Which packs a connection polls: the normal search of 0..15, a count n (addresses 0..n-1), or exactly one pack at
 *  address k (no search). */
export type PackSel = { mode: "search" } | { mode: "count"; n: number } | { mode: "address"; k: number };

/** The addresses polled at once (null: search). */
export const selAddresses = (sel: PackSel): number[] | null =>
  sel.mode === "count" ? Array.from({ length: sel.n }, (_, i) => i) : sel.mode === "address" ? [sel.k] : null;

/** As stored: "search", "count:n", "address:k". */
export const selText = (sel: PackSel): string => (sel.mode === "count" ? `count:${sel.n}` : sel.mode === "address" ? `address:${sel.k}` : "search");

/** A stored selection, or the old stored pack count (0 → search, n → count n); anything else: search. */
export function parseSel(stored: string | null, legacyCount?: string | number | null): PackSel {
  const m = stored?.match(/^(count|address):(\d+)$/);
  if (m) {
    const v = Number(m[2]);
    if (m[1] === "count" && v >= 1 && v <= 16) return { mode: "count", n: v };
    if (m[1] === "address" && v >= 0 && v <= DIP_MAX) return { mode: "address", k: v };
  }
  if (stored === "search") return { mode: "search" };
  const n = Number(legacyCount ?? 0);
  return Number.isInteger(n) && n >= 1 && n <= 16 ? { mode: "count", n } : { mode: "search" };
}

/** The last connection that worked for an installation, kept in this browser's storage. `sel` / `packs` (the older
 *  pack count): the pack selection earlier versions kept here; it moves once into the installation's setting
 *  (`movePackSelections`) and is not written any more. */
export interface LastConn { kind: "tcp" | "serial"; target: string; bus: Bus; sel?: string; packs?: number }

const lastKey = (installation: string) => `conn.last.${installation}`;

export function saveLastConn(installation: string, c: LastConn) {
  // an old pack selection not moved yet (`movePackSelections`) stays until it is
  const prev = lastConn(installation);
  const old = { ...(prev?.sel !== undefined ? { sel: prev.sel } : {}), ...(prev?.packs !== undefined ? { packs: prev.packs } : {}) };
  try { localStorage.setItem(lastKey(installation), JSON.stringify({ ...c, ...old })); } catch { /* storage full or off */ }
}

/** What `saveLastConn` stored, if it is still well-formed. */
export function lastConn(installation: string): LastConn | null {
  try {
    const v = JSON.parse(localStorage.getItem(lastKey(installation)) ?? "null");
    if (v && (v.kind === "tcp" || v.kind === "serial") && typeof v.target === "string" && v.target
      && (v.bus === "pack" || v.bus === "can") && (v.sel === undefined || typeof v.sel === "string")
      && (v.packs === undefined || (Number.isInteger(v.packs) && v.packs >= 0 && v.packs <= 16))) return v;
  } catch { /* not JSON */ }
  return null;
}

/** The sidebar's connection fields after the installation (`on: "installation"`) or the bus changed. The installation's
 *  stored port for the chosen bus wins; the remembered last connection gives the bus (the packs are the installation's
 *  setting, `packsOf`), and its
 *  address/port only where no port is stored for that bus. A new installation without a remembered connection whose
 *  current bus has no port takes the port of the other bus. Without either: an empty USB field, so no port of another
 *  installation stays. null for „Nur ansehen“: the fields stay as they are. */
export function fillFields(inst: Pick<Installation, "control" | "endpoints"> | null, bus: Bus, last: LastConn | null, on: "installation" | "bus"): { kind: "tcp" | "serial"; target: string; bus: Bus } | null {
  if (!inst) return null;
  const remembered = on === "installation" ? last : null;
  let b = remembered?.bus ?? bus;
  let stored = storedPort(inst, b);
  // a new installation without a remembered connection whose current bus has no port: its sole configured route
  if (on === "installation" && !last && !stored) {
    const o = other(b);
    const s = storedPort(inst, o);
    if (s) { b = o; stored = s; }
  }
  if (stored) return { ...stored, bus: b };
  if (last && last.bus === b) return { kind: last.kind, target: last.target, bus: b };
  return { kind: "serial", target: "", bus: b };
}

/** An installation's stored pack selection (setting "packs", `maint_store::valid_packs`); null: none or malformed. */
export function packsOf(v: unknown): PackSel | null {
  const o = v as { mode?: unknown; n?: unknown; k?: unknown } | null;
  if (!o || typeof o !== "object") return null;
  if (o.mode === "search") return { mode: "search" };
  if (o.mode === "count" && Number.isInteger(o.n) && (o.n as number) >= 1 && (o.n as number) <= 16) return { mode: "count", n: o.n as number };
  if (o.mode === "address" && Number.isInteger(o.k) && (o.k as number) >= 0 && (o.k as number) <= DIP_MAX) return { mode: "address", k: o.k as number };
  return null;
}

/** „12 Packs · Adressen 00–11“, „Pack an Adresse 07“, „Packs suchen“. */
export function packsLine(sel: PackSel, t: TFunction): string {
  if (sel.mode === "count") return sel.n === 1 ? t("conn.packsLine.one") : t("conn.packsLine.count", { count: sel.n, last: pad(sel.n - 1) });
  if (sel.mode === "address") return t("conn.packsLine.address", { addr: pad(sel.k) });
  return t("conn.packsLine.search");
}

/** Once per installation: the pack selection its last connection used (kept in this browser by earlier versions)
 *  becomes its stored setting if it has none yet (`init`: the backend stores it only then, in one step, so a value saved
 *  meanwhile is never replaced), then the old fields are dropped from the remembered connection as it is now. What
 *  fails is tried again at the next start. Resolves to whether any installation was asked. */
export async function movePackSelections(ids: string[], init: (id: string, sel: PackSel) => Promise<unknown>): Promise<boolean> {
  let asked = false;
  for (const id of ids) {
    const last = lastConn(id);
    if (!last || (last.sel === undefined && last.packs === undefined)) continue;
    try {
      await init(id, parseSel(last.sel ?? null, last.packs));
      asked = true;
      // the connection remembered now (a connect may have stored another one meanwhile), without the old fields
      const now = lastConn(id);
      if (now) { const { sel: _sel, packs: _packs, ...rest } = now; try { localStorage.setItem(lastKey(id), JSON.stringify(rest)); } catch { /* off */ } }
    } catch (e) { console.error("pack selection move:", e); }
  }
  return asked;
}

export { BAUD, other as otherBus, pad as padAddress };

/** Before the chosen installation changes: a connect still running is cancelled and awaited (its own cancel path
 *  closes what it opened), then a live connection ends. Only then does the choice change. */
export async function endBeforeSwitch(o: { running: () => Promise<void> | null; cancel: () => void; live: () => boolean; disconnect: () => Promise<void> }): Promise<void> {
  const r = o.running();
  if (r) { o.cancel(); await r.catch(() => {}); }
  if (o.live()) await o.disconnect().catch(() => {});
}

/** A connect that returns for another installation than the one chosen now (the choice changed meanwhile) must not
 *  stay open. */
export const connectedForOther = (connInst: string | null, chosen: string | null) => connInst !== chosen;

/** The way last used with an installation: "tcp", "serial" (RS485) or "mqtt" (Home Assistant), kept in this browser. */
export type Way = "tcp" | "serial" | "mqtt";
const wayKey = (installation: string) => `conn.way.${installation}`;

export function saveLastWay(installation: string, way: Way) {
  try { localStorage.setItem(wayKey(installation), way); } catch { /* storage full or off */ }
}

export function lastWay(installation: string): Way | null {
  try {
    const v = localStorage.getItem(wayKey(installation));
    return v === "tcp" || v === "serial" || v === "mqtt" ? v : null;
  } catch { return null; }
}

/** After a failed reconnect: whether the backend still holds the connection the UI opened (`opened`: its
 *  `LinkState.connection`, the generation it was set up with). An add-on restart moves the link generation but keeps
 *  the connection, so a running feed stays shown; another connection, or none, does not. */
export const sameConnection = (now: LinkState | null, opened: number): boolean => !!now && opened !== 0 && now.connection === opened;

/** A broker route without its secret: what decides which feed (and so which bank) a connect reaches. */
export interface MqttRoute { host: string; port: number; tls: boolean; base: string; user: string }
export const mqttRoute = (s: MqttSettings): MqttRoute => ({ host: s.host.trim(), port: s.port, tls: s.tls, base: s.base.trim(), user: s.user });

const mqttKey = (installation: string) => `conn.lastMqtt.${installation}`;
/** The broker route this installation last connected with successfully (with an installation only, like `saveLastConn`). */
export function saveLastMqtt(installation: string, r: MqttRoute) {
  try { localStorage.setItem(mqttKey(installation), JSON.stringify(r)); } catch { /* storage full or off */ }
}
export function lastMqtt(installation: string): MqttRoute | null {
  try {
    const v = JSON.parse(localStorage.getItem(mqttKey(installation)) ?? "null");
    if (v && typeof v.host === "string" && Number.isInteger(v.port) && typeof v.tls === "boolean" && typeof v.base === "string" && typeof v.user === "string") return v;
  } catch { /* not JSON */ }
  return null;
}

/** What the sidebar's „Verbinden“ would open now, for the post-flash check's „Wieder verbinden“: the installation, the
 *  way (RS485 port and bus, or the broker with every field but its password), the pack selection (over MQTT: the
 *  feed's packs), and the facts of its own connect decision (`locks.ts` "connection.connect"), so both buttons offer
 *  and refuse the same and say the same why. */
export interface ConnectPlan {
  installation: string | null; name: string; way: "bus" | "mqtt";
  kind: "tcp" | "serial"; target: string; bus: Bus; mqtt: MqttRoute; packs: string;
  facts: UiFacts;
}
type Route = Pick<ConnectPlan, "way" | "kind" | "target" | "bus" | "mqtt">;

/** The plan's route as one short text: „USB /dev/x · CAN-Buchse“ or „Home Assistant · user@host:1883 · TLS on · Topic seplos“. */
export function planRoute(p: Route, t: TFunction): string {
  if (p.way === "mqtt") {
    const m = p.mqtt;
    return [t("conn.source.mqtt"), `${m.user ? `${m.user}@` : ""}${m.host}:${m.port}`, t(m.tls ? "conn.tlsOn" : "conn.tlsOff"), t("conn.topicBase", { base: m.base })].filter(Boolean).join(" · ");
  }
  return `${t(`conn.${p.kind}`)} ${p.target.trim()} · ${t(p.bus === "can" ? "conn.busCan" : "conn.busPack")}`;
}

/** The whole plan as one key: route, installation and pack selection. A confirmation and the connect it sends belong to
 *  exactly this key; any change asks again. */
export function planKey(p: Pick<ConnectPlan, "installation" | "packs"> & Route): string {
  const { host, port, user, tls, base } = p.mqtt;
  const route = p.way === "mqtt" ? [host, port, user, tls, base] : [p.kind, p.target, p.bus];
  return JSON.stringify([p.installation, p.way, route, p.packs]);
}

/** The plan's route when it differs from the one this installation last connected with (`last`, `way`, the broker
 *  `lastMq`): its text, so the change is named and confirmed before connecting; null when it is the same or nothing
 *  is known. Every route field counts (a broker's port, TLS, user or topic base can reach another bank too). */
export function planChanged(p: Route, last: LastConn | null, way: Way | null, t: TFunction, lastMq: MqttRoute | null = null): string | null {
  if (!way) return null;
  const busRoute = (l: LastConn) => planRoute({ ...l, way: "bus", mqtt: p.mqtt }, t);
  if (p.way === "mqtt") {
    if (way !== "mqtt") return last ? busRoute(last) : t(`conn.${way}`);
    if (!lastMq) return t("conn.unknownMqtt");
    const a = mqttRoute({ ...lastMq, password: "" }), b = mqttRoute({ ...p.mqtt, password: "" });
    const same = a.host === b.host && a.port === b.port && a.tls === b.tls && a.base === b.base && a.user === b.user;
    return same ? null : planRoute({ ...p, mqtt: lastMq }, t);
  }
  if (way === "mqtt") return lastMq ? planRoute({ ...p, way: "mqtt", mqtt: lastMq }, t) : t("conn.source.mqtt");
  if (!last) return null;
  const same = last.kind === p.kind && last.target.trim() === p.target.trim() && last.bus === p.bus;
  return same ? null : busRoute(last);
}

/** The source tab to preselect for an installation: the way last used with it; without one Home Assistant only when a
 *  broker is all it has (`hasMqtt`, no stored RS485 port `hasPort`). Never connects by itself. */
export function initialWay(way: Way | null, hasMqtt: boolean, hasPort: boolean): "bus" | "mqtt" {
  if (way) return way === "mqtt" ? "mqtt" : "bus";
  return hasMqtt && !hasPort ? "mqtt" : "bus";
}

/** After a successful MQTT connect with an installation: a first broker is kept for it, an identical one needs
 *  nothing, another one is offered (the connection was used once, the stored one stays until „Speichern“). */
export function mqttSaveAction(stored: MqttSettings | null, used: MqttSettings): "save" | "none" | "ask" {
  if (!stored) return "save";
  const same = stored.host === used.host && stored.port === used.port && stored.user === used.user && stored.password === used.password
    && stored.tls === used.tls && stored.base === used.base;
  return same ? "none" : "ask";
}

/** `mqttSaveAction` for the connection's installation; „Nur ansehen“ (null) keeps nothing, the broker lives only for
 *  this session like the connection fields (`remembersFields`). */
export const mqttKeep = (owner: string | null, stored: MqttSettings | null, used: MqttSettings): "save" | "none" | "ask" =>
  owner ? mqttSaveAction(stored, used) : "none";

/** Whether a connect stores its fields (kind, address or port, bus, pack choice, source) for the next start: with an
 *  installation only; „Nur ansehen“ leaves nothing behind. */
export const remembersFields = (owner: string | null) => owner !== null;

/** One edit of a broker form: a password filled in from storage belongs to its host, port, user and TLS, so changing
 *  any of them clears it (it must never reach another broker); the topic prefix may change with it kept. A password
 *  typed in is taken as it is. */
export function editBroker(draft: MqttSettings, change: Partial<MqttSettings>): MqttSettings {
  const next = { ...draft, ...change };
  if (!("password" in change) && (next.host !== draft.host || next.port !== draft.port || next.user !== draft.user || next.tls !== draft.tls)) {
    next.password = "";
  }
  return next;
}

/** Both transport fields for a newly chosen installation: only its own port (`fill`, from `fillFields`) in its
 *  transport's field, the other one empty, so no port of the installation chosen before can be connected under it. */
export function targetsForInstallation(fill: { kind: "tcp" | "serial"; target: string } | null): { tcp: string; serial: string } {
  const t = { tcp: "", serial: "" };
  if (fill) t[fill.kind] = fill.target;
  return t;
}

/** Whether the sidebar reads the broker again: not yet read, another installation, or a settings change since
 *  (`reloadSettings`). Checked whenever it is not connected, so a change made during a connection is read after it. */
export function profileLoadNeeded(loaded: { inst: string | null; rev: number } | null, inst: string | null, rev: number): boolean {
  return !loaded || loaded.inst !== inst || loaded.rev !== rev;
}

/** A network gateway is reached at `host:port`; like the backend's address resolution (`to_socket_addrs`), the port is
 *  what follows the last colon, a number 1–65535; an IPv6 address only as `[addr]:port`. An empty field is not this error. Without a
 *  port the system cannot form an address at all („invalid socket address“), so the form says so first. */
export function tcpPortMissing(target: string): boolean {
  const s = target.trim();
  if (!s) return false;
  const i = s.lastIndexOf(":");
  const host = s.slice(0, i), port = s.slice(i + 1);
  // an IPv6 address needs brackets: in `2001:db8::1` the last group would read as the port
  if (host.includes(":") && !/^\[[^\]]+\]$/.test(host)) return true;
  return i <= 0 || !/^\+?\d+$/.test(port) || Number(port) < 1 || Number(port) > 65535;
}
