/** The overlay's, the file picker's and the catalog's strings, German and English. Kept out of the app's `i18n.ts`,
 *  so nothing of the simulator ships. */
const STRINGS = {
  "sim.title": { de: "Simulierte Anlage", en: "Simulated bank" },
  "sim.catalog": { de: "Szenarien der simulierten Anlage", en: "Scenarios of the simulated bank" },
  "sim.catalogIntro": { de: "Nur im Entwicklungsserver. Jedes Szenario startet die App gegen einen simulierten Backend-Zustand; die Daten sind synthetisch.", en: "Dev server only. Each scenario starts the app against a simulated backend state; all data are synthetic." },
  "sim.unknown": { de: "Unbekanntes Szenario: {{id}}", en: "Unknown scenario: {{id}}" },
  "sim.flows": { de: "Abläufe", en: "Flows" },
  "sim.open": { de: "Öffnen", en: "Open" },
  "sim.speed": { de: "Tempo", en: "Speed" },
  "sim.load": { de: "Last", en: "Load" },
  "sim.rest": { de: "Ruhe", en: "Rest" },
  "sim.charge": { de: "Laden", en: "Charge" },
  "sim.discharge": { de: "Entladen", en: "Discharge" },
  "sim.amps": { de: "Strom (A)", en: "Current (A)" },
  "sim.meter": { de: "Messgerät an der Sammelschiene", en: "Meter at the busbar" },
  "sim.faults": { de: "Fehler", en: "Faults" },
  "sim.addFault": { de: "Fehler setzen", en: "Add fault" },
  "sim.clearFaults": { de: "Fehler löschen", en: "Clear faults" },
  "sim.silent": { de: "Pack stumm", en: "Pack silent" },
  "sim.swap": { de: "Platine tauschen", en: "Swap board" },
  "sim.linkLost": { de: "Verbindung verlieren", en: "Lose connection" },
  "sim.restart": { de: "App neu starten", en: "Restart app" },
  "sim.reset": { de: "Zurücksetzen", en: "Reset" },
  "sim.hide": { de: "Ausblenden", en: "Hide" },
  "sim.pick": { de: "Simulierte Firmware-Datei wählen", en: "Choose a simulated firmware file" },
  "sim.cancel": { de: "Abbrechen", en: "Cancel" },
} as const;

export type SimKey = keyof typeof STRINGS;
export function st(key: SimKey, lang: string, vars: Record<string, string | number> = {}): string {
  let s: string = STRINGS[key][lang.startsWith("de") ? "de" : "en"];
  for (const [k, v] of Object.entries(vars)) s = s.replace(`{{${k}}}`, String(v));
  return s;
}
export const SIM_KEYS = Object.keys(STRINGS) as SimKey[];
export const simStrings = STRINGS;
