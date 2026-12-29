/** Whether the app runs against the simulated bank (`src/sim/`, dev server with `?sim=` only). The views stay as in
 *  the desktop app (`isDemo` is false); only the screenshot links `?view=` / `?pack=` are taken as in the demo. The
 *  same compile-time condition as the boot: a production build never reads the window flag. */
export const isSim = import.meta.env.DEV && typeof window !== "undefined" && !!(window as { __OPENBMS_SIM__?: unknown }).__OPENBMS_SIM__;
