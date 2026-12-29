/** `?sim=` with no or an unknown id: one link per scenario and language, its summary and flows. */
import { SCENARIOS } from "./scenarios";
import { st } from "./i18n";

export function CatalogPage({ unknown }: { unknown: string | null }) {
  const lang = (() => { try { return localStorage.getItem("lang") ?? "de"; } catch { return "de"; } })();
  const de = lang.startsWith("de");
  return (
    <div className="h-full overflow-y-auto bg-bg px-10 py-10 text-ink">
      <div className="mx-auto max-w-5xl space-y-4">
        <h1 className="font-display text-3xl font-semibold">{st("sim.catalog", lang)}</h1>
        <p className="text-muted">{st("sim.catalogIntro", lang)}</p>
        {unknown && <p className="text-alarm">{st("sim.unknown", lang, { id: unknown })}</p>}
        <ul className="space-y-2">
          {SCENARIOS.map((s) => (
            <li key={s.id} className="rounded-md border border-line p-3 text-sm">
              <div className="flex flex-wrap items-center gap-3">
                <span className="font-mono font-medium">{s.id}</span>
                <span className="font-medium">{de ? s.title.de : s.title.en}</span>
                <span className="ml-auto flex gap-2">
                  {(["de", "en"] as const).map((l) => (
                    <a key={l} className="underline hover:text-charge" href={`?sim=${s.id}&lang=${l}`}>{st("sim.open", l)} ({l.toUpperCase()})</a>
                  ))}
                </span>
              </div>
              <p className="text-muted">{de ? s.summary.de : s.summary.en}</p>
              <p className="text-muted">{st("sim.flows", lang)}: {s.flows.join(", ")}</p>
            </li>
          ))}
        </ul>
      </div>
    </div>
  );
}
