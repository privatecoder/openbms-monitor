import i18next from "i18next";

/** The one place for how numbers, pack numbers and times look: always in the UI's language (`i18n.language`), never
 *  in the browser's or the system's locale, so a German UI shows „52,04 V“ and „16:14“ on an English system too. */

/** The UI's language for `Intl`; before i18n is set up the primary one. */
export const uiLang = (): string => i18next.language || "de";

/** A pack's DIP address as everywhere in the UI: two digits („00“, „07“, „15“). A string (e.g. „?“ for the unknown
 *  address of a bootloader) is shown as it is. */
export const packNo = (a: number | string): string => (typeof a === "number" ? String(a).padStart(2, "0") : a);

/** A number with a fixed count of decimals in the UI's language („30,0“ / „30.0“), the minus as „−“. */
export function num(v: number, digits: number, grouping = true): string {
  return new Intl.NumberFormat(uiLang(), { minimumFractionDigits: digits, maximumFractionDigits: digits, useGrouping: grouping }).format(v).replace("-", "−");
}

/** A clock time: „16:14“ in German, „04:14 PM“ in English. */
export const clockTime = (ms: number): string => new Date(ms).toLocaleTimeString(uiLang(), { hour: "2-digit", minute: "2-digit" });

/** A time of today as its clock time, else with day and month: a record can be days old. */
export function sinceTime(ms: number, now = Date.now()): string {
  const d = new Date(ms);
  if (new Date(now).toDateString() === d.toDateString()) return clockTime(ms);
  return d.toLocaleString(uiLang(), { day: "2-digit", month: "2-digit", hour: "2-digit", minute: "2-digit" });
}

/** A number with up to `max` decimals („4,5“, „280“). */
export const numUpTo = (v: number, max: number): string => new Intl.NumberFormat(uiLang(), { maximumFractionDigits: max }).format(v).replace("-", "−");

/** A count with the language's grouping („12.345“ / „12,345“). */
export const count = (n: number): string => new Intl.NumberFormat(uiLang()).format(n);

/** A date („29.12.2026“ / „12/29/2026“). */
export const dateOnly = (ms: number): string => new Date(ms).toLocaleDateString(uiLang());

/** Date and time in the short style („29.12.26, 16:14“), optionally with seconds. */
export const dateTime = (ms: number, seconds = false): string =>
  new Date(ms).toLocaleString(uiLang(), { dateStyle: "short", timeStyle: seconds ? "medium" : "short" });
