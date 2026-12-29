/** `plugin:dialog|open` in the simulator: a modal listing the simulated image files (the harness answers it ahead
 *  with `__sim.nextPick(path)`). */
import { useState } from "react";
import { createRoot } from "react-dom/client";
import { IMAGE_DIR, imageFiles } from "./fixtures";
import { st } from "./i18n";

function Picker({ lang, done }: { lang: string; done: (path: string | null) => void }) {
  const [files] = useState(imageFiles);
  return (
    <div className="fixed inset-0 z-[100] flex items-center justify-center bg-black/40" role="dialog" aria-label={st("sim.pick", lang)}>
      <div className="max-h-[80vh] w-[28rem] overflow-y-auto rounded-md border border-line bg-surface p-4 text-sm text-ink shadow-lg">
        <p className="mb-2 font-medium">{st("sim.pick", lang)}</p>
        <ul className="space-y-1">
          {files.map((f) => (
            <li key={f}><button className="w-full rounded px-2 py-1 text-left hover:bg-sunken" onClick={() => done(IMAGE_DIR + f)}>{f}</button></li>
          ))}
        </ul>
        <button className="mt-3 text-muted underline" onClick={() => done(null)}>{st("sim.cancel", lang)}</button>
      </div>
    </div>
  );
}

export function openPicker(lang: string): Promise<string | null> {
  return new Promise((resolve) => {
    const host = document.createElement("div");
    document.body.appendChild(host);
    const root = createRoot(host);
    const done = (p: string | null) => { root.unmount(); host.remove(); resolve(p); };
    root.render(<Picker lang={lang} done={done} />);
  });
}
