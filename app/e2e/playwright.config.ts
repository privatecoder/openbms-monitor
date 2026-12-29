/** The walkthrough harness of the simulated bank (design `docs/superpowers/specs/2026-12-29-simulated-test-environment.md`).
 *  The browser is a local Chromium: `CHROMIUM_PATH` (an executable, e.g. a Playwright headless shell or Chromium.app),
 *  else the installed Google Chrome (`channel: "chrome"`); nothing is downloaded. `E2E_PORT` picks the dev server's
 *  port (default 1430, so a running `tauri dev` on 1420 is not touched). */
import { defineConfig } from "@playwright/test";

const port = Number(process.env.E2E_PORT ?? 1430);
const chromium = process.env.CHROMIUM_PATH;

export default defineConfig({
  testDir: "flows",
  testMatch: "**/*.e2e.ts",
  outputDir: "../e2e-out/results",
  globalSetup: "./setup.ts",
  // CI's macOS runners are several times slower than a desktop: fewer workers, longer limits, one retry there
  timeout: process.env.CI ? 240_000 : 90_000,
  expect: { timeout: process.env.CI ? 30_000 : 10_000 },
  fullyParallel: true,
  retries: process.env.CI ? 1 : 0,
  workers: process.env.E2E_WORKERS ? Number(process.env.E2E_WORKERS) : process.env.CI ? 2 : 4,
  reporter: process.env.CI ? "line" : [["list"]],
  webServer: { command: `npx vite --port ${port} --strictPort`, url: `http://localhost:${port}/?sim=`, reuseExistingServer: true, cwd: "..", timeout: 60_000 },
  use: {
    baseURL: `http://localhost:${port}`,
    // tall enough that the sidebar's own scroll area (bank and connection notes) fits into a shot
    viewport: { width: 1440, height: 1400 },
    launchOptions: chromium ? { executablePath: chromium } : {},
    ...(chromium ? {} : { channel: "chrome" }),
    trace: "retain-on-failure",
  },
  projects: [
    { name: "de", use: { lang: "de" } as object },
    { name: "en", use: { lang: "en" } as object },
  ],
});
