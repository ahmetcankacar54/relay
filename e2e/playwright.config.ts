import {
  defineConfig,
  devices,
  type PlaywrightTestConfig,
} from "@playwright/test";

// The browser preview (`npm run dev:ui`) with its sample data (src/preview.ts): screenshots of the
// main pages and an axe scan of each. `npm run test:e2e`; `-- --update-snapshots` after a UI change.
//
// The run starts its own Vite on a port of its own (`RELAY_E2E_PORT`, else 5183; never 5173, where
// people and other checkouts run `npm run dev:ui`), so another checkout's server can never answer
// and the run test the wrong code. A server already on that port fails the run, unless
// `RELAY_E2E_REUSE_SERVER=1` says to use it.
export const DEFAULT_E2E_PORT = 5183;

export function e2ePort(raw = process.env.RELAY_E2E_PORT?.trim()): number {
  if (!raw) return DEFAULT_E2E_PORT;
  const port = Number(raw);
  if (!Number.isInteger(port) || port < 1024 || port > 65_535)
    throw new Error("RELAY_E2E_PORT must be a port from 1024 to 65535.");
  return port;
}

const PORT = e2ePort();
/** The pages' style sheet (src/main.tsx imports it), as the dev server builds it. */
export const WARM_URL = "/src/styles/theme.css";
const reuseServer = process.env.RELAY_E2E_REUSE_SERVER === "1";

type SingleWebServer = Extract<
  NonNullable<PlaywrightTestConfig["webServer"]>,
  { command: string }
>;

const engineE2e = Boolean(process.env.RELAY_E2E_ENGINE);
const hasExternalEngine = Boolean(
  process.env.RELAY_SESSIONS_DEV_URL && process.env.RELAY_SESSIONS_DEV_TOKEN,
);

const viteServer: SingleWebServer = {
  command: "npm run dev:ui",
  cwd: "..",
  // vite.config.ts moves the server, its proxy's allowed origins and its CSP socket to this port.
  env: { RELAY_UI_PORT: String(PORT) },
  // Ready once the pages' style sheet is built: a fresh server builds it at its first request,
  // and Tailwind registers every file it scanned with Vite (thousands) on the way, which on a
  // loaded machine takes longer than a test's 30 s. The run warms it first instead of letting
  // every worker's first page wait on it.
  url: `http://127.0.0.1:${PORT}${WARM_URL}`,
  // The engine's run always needs a server that proxies to the engine it started.
  reuseExistingServer: engineE2e ? false : reuseServer,
  timeout: 300_000,
};

const webServer: PlaywrightTestConfig["webServer"] =
  engineE2e && !hasExternalEngine
    ? [
        {
          command: "node --import tsx e2e/sessions-dev-launcher.ts",
          cwd: "..",
          wait: {
            // The desktop's side, then the phone's (`--phone`): RELAY_SESSIONS_DEV_URL and
            // _TOKEN, RELAY_SESSIONS_PHONE_URL and _DEVICES (the paired devices' folder).
            stdout:
              /sessions-dev (?<relay_sessions_dev_url>http:\/\/127\.0\.0\.1:\d+) (?<relay_sessions_dev_token>\S+)\r?\nsessions-dev-phone (?<relay_sessions_phone_url>http:\/\/127\.0\.0\.1:\d+) (?<relay_sessions_phone_devices>\S+)\r?\n/,
          },
          gracefulShutdown: { signal: "SIGTERM", timeout: 5_000 },
          timeout: 30_000,
        },
        viteServer,
      ]
    : viteServer;

export default defineConfig({
  testDir: ".",
  outputDir: "test-results",
  snapshotPathTemplate:
    "{testDir}/__snapshots__/{testFilePath}/{arg}-{platform}{ext}",
  fullyParallel: true,
  forbidOnly: !!process.env.CI,
  retries: process.env.CI ? 1 : 0,
  reporter: process.env.CI
    ? [["list"], ["html", { open: "never", outputFolder: "report" }]]
    : "list",
  expect: {
    toHaveScreenshot: {
      // Font hinting and GPU rasterisation differ between runner images; a real layout change
      // moves far more than 2 % of the pixels.
      maxDiffPixelRatio: 0.02,
      animations: "disabled",
      caret: "hide",
    },
  },
  use: {
    ...devices["Desktop Chrome"],
    baseURL: `http://127.0.0.1:${PORT}`,
    viewport: { width: 1280, height: 800 },
    deviceScaleFactor: 1,
    locale: "en-US",
    timezoneId: "UTC",
    colorScheme: "light",
    reducedMotion: "reduce",
    trace: "retain-on-failure",
  },
  projects: [{ name: "chromium" }],
  webServer,
});
