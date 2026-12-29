/** The firmware view's commands (`firmware.rs`, `bench.rs`): image check, file dialog, bench search, flash, series,
 *  recovery, the pre-flash reads and the post-flash check. The flash itself runs in `flash.ts`. */
import { classify } from "../fixtures";
import { benchScan, firmwareStart, postEnd, recheck, recoveryProbe, recoveryStart, seriesBegin, seriesEnd, seriesEndIdle } from "../flash";
import { openPicker } from "../filePicker";
import { type Handlers } from "./types";

export const firmware: Handlers = {
  "plugin:dialog|open": async (w) => {
    const next = w.nextPick;
    if (next !== undefined) { w.nextPick = undefined; return next; }
    return openPicker(w.lang);
  },
  "plugin:dialog|save": async (w) => {
    const next = w.nextPick;
    if (next !== undefined) { w.nextPick = undefined; return next; }
    return null;
  },
  firmware_check_image: (w, a) => classify(a.path, a.allowCustom, a.lang ?? w.lang),
  bench_scan: (w, a) => benchScan(w, a.port),
  firmware_start: (w, a) => firmwareStart(w, { port: a.port, address: a.address, path: a.path, allowCustom: a.allowCustom, expectedSha256: a.expectedSha256, confirmation: a.confirmation, lang: a.lang, installation: a.installation ?? null, expected: a.expected ?? null, series: a.series ?? null }),
  firmware_series_begin: (w, a) => seriesBegin(w, { port: a.port, installation: a.installation, addresses: a.addresses, scanId: a.scanId, path: a.path, allowCustom: a.allowCustom, expectedSha256: a.expectedSha256, confirmation: a.confirmation, lang: a.lang }),
  firmware_series_end: (_w, a) => { seriesEnd(a.run); },
  firmware_series_end_idle: () => { seriesEndIdle(); },
  firmware_recovery_probe: async (w, a) => { await w.clock.sleep(800); return recoveryProbe(w, { port: a.port, lang: a.lang }); },
  firmware_recovery_start: (w, a) => recoveryStart(w, { port: a.port, path: a.path, allowCustom: a.allowCustom, expectedSha256: a.expectedSha256, confirmation: a.confirmation, lang: a.lang }),
  firmware_group0: async (w, a) => {
    if (w.busState(a.port).bus !== "quiet") return null;
    const p = w.packsOn(a.port).get(a.address);
    await w.clock.sleep(200);
    return w.answers(p) ? p.group0 : null;
  },
  firmware_recheck: async (w, a) => { await w.clock.sleep(500); return recheck(w, { installation: a.installation, port: a.port, address: a.address, attempt: a.attempt ?? null }); },
  firmware_post_end: (_w, a) => { postEnd(a.installation, a.port); },
  reveal_firmware_logs: () => {},
};
