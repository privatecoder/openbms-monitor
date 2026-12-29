import { StrictMode, type ComponentType } from "react";
import { createRoot } from "react-dom/client";
import "@fontsource/barlow/400.css";
import "@fontsource/barlow/500.css";
import "@fontsource/barlow/600.css";
import "@fontsource/barlow-semi-condensed/500.css";
import "@fontsource/barlow-semi-condensed/600.css";
import "./index.css";
import "./i18n";

const urlTheme = new URLSearchParams(location.search).get("theme");
const stored = urlTheme ?? (() => { try { return localStorage.getItem("theme"); } catch { return null; } })();
if (stored ? stored === "dark" : window.matchMedia("(prefers-color-scheme: dark)").matches) document.documentElement.classList.add("dark");

/** The simulated bank (`src/sim/`): only in the Vite dev server outside Tauri and only with `?sim=`.
 *  `import.meta.env.DEV` is false in `vite build`, so the branch and its import leave the bundle (CI checks it).
 *  Resolves to a page shown instead of the app (the scenario catalog), or null for the app. */
async function bootSim(): Promise<ComponentType | null> {
  if (!import.meta.env.DEV) return null;
  if ("__TAURI_INTERNALS__" in window) return null;
  const id = new URLSearchParams(location.search).get("sim");
  if (id === null) return null;
  return import("./sim/boot").then((m) => m.install(id));
}

// `App` is imported after the boot: `api.ts` must see the mocked IPC when it is evaluated
void bootSim().then(async (page) => {
  const Page = page ?? (await import("./App")).default;
  createRoot(document.getElementById("root")!).render(
    <StrictMode>
      <Page />
    </StrictMode>,
  );
});
