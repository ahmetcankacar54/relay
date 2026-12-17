import {
  defineConfig,
  devices,
  type PlaywrightTestConfig,
} from "@playwright/test";

// The browser preview (`npm run dev:ui`) with its sample data (src/preview.ts): screenshots of the
// main pages and an axe scan of each. `npm run test:e2e`; `-- --update-snapshots` after a UI change.
const PORT = 5173;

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
  url: `http://127.0.0.1:${PORT}`,
  reuseExistingServer: engineE2e ? false : !process.env.CI,
  timeout: 120_000,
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
