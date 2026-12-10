import test from "node:test";
import assert from "node:assert/strict";
import type { UserConfig } from "vite";
import viteConfig, {
  devServerPort,
  sessionsDevProxy,
  watchIgnored,
} from "../vite.config";
import { readFileSync } from "node:fs";
import playwrightConfig, {
  DEFAULT_E2E_PORT,
  WARM_URL,
  e2ePort,
} from "../e2e/playwright.config";
import {
  DEFAULT_DEV_PORT,
  contentSecurityPolicy,
  phoneContentSecurityPolicy,
  withContentSecurityPolicy,
} from "../scripts/csp";

const resolve = (command: "serve" | "build"): UserConfig => {
  assert.equal(typeof viteConfig, "function");
  return (viteConfig as (env: { command: string; mode: string }) => UserConfig)(
    { command, mode: command === "serve" ? "development" : "production" },
  );
};

test("people's dev server stays on 5173; RELAY_UI_PORT moves it and nothing else is taken", () => {
  assert.equal(DEFAULT_DEV_PORT, 5173);
  assert.equal(devServerPort({}), 5173);
  assert.equal(devServerPort({ RELAY_UI_PORT: " " }), 5173);
  assert.equal(devServerPort({ RELAY_UI_PORT: "5183" }), 5183);
  for (const bad of ["80", "65536", "51.5", "port"])
    assert.throws(() => devServerPort({ RELAY_UI_PORT: bad }), /RELAY_UI_PORT/);
  const server = resolve("serve").server;
  assert.equal(server?.port, devServerPort());
  assert.equal(server?.strictPort, true);
});

test("the dev server scans only the real entries and never watches nested checkouts or target/", () => {
  const config = resolve("serve");
  assert.deepEqual(config.optimizeDeps?.entries, [
    "index.html",
    "panel.html",
    "switch.html",
    "phone.html",
  ]);
  assert.equal(typeof config.server?.watch?.ignored, "function");
});

test("the dev server skips only its own .claude/ and target/, also from a checkout under .claude/worktrees", () => {
  const root = "/Users/me/repo/.claude/worktrees/feature";
  const ignored = watchIgnored(root);
  assert.equal(
    ignored(`${root}/.claude/worktrees/engine/target/debug/relay`),
    true,
  );
  assert.equal(ignored(`${root}/.claude`), true);
  assert.equal(ignored(`${root}/target/debug/build/x`), true);
  // Its own files are watched though `.claude` is in the path above the checkout.
  assert.equal(ignored(`${root}/src/main.tsx`), false);
  assert.equal(ignored(`${root}/crates/relay-app/src/lib.rs`), false);
  assert.equal(ignored(`${root}/.claudefile`), false);
  assert.equal(ignored(`${root}/targets/x`), false);
});

test("the proxy lets in the pages of the port the server runs on, and only those", () => {
  const env = {
    RELAY_SESSIONS_DEV_URL: "http://127.0.0.1:8321",
    RELAY_SESSIONS_DEV_TOKEN: "tok-123",
    RELAY_UI_PORT: "5183",
  };
  const bypass = sessionsDevProxy("serve", env)?.["/api/v2"];
  assert.ok(bypass && typeof bypass === "object" && bypass.bypass);
  const run = (origin: string) => {
    const res = { writeHead: () => res, end: () => undefined };
    return bypass.bypass!(
      { method: "POST", url: "/api/v2/call", headers: { origin } } as never,
      res as never,
      {} as never,
    );
  };
  assert.equal(run("http://127.0.0.1:5183"), undefined);
  assert.equal(run("http://localhost:5183"), undefined);
  // The default port's pages belong to another server now.
  assert.equal(run("http://127.0.0.1:5173"), "/api/v2/call");
});

test("the dev policy names the socket of the port the server runs on", () => {
  assert.equal(
    contentSecurityPolicy("serve"),
    contentSecurityPolicy("serve", 5173),
  );
  assert.match(
    contentSecurityPolicy("serve", 5183),
    /connect-src 'self' ipc: http:\/\/ipc\.localhost ws:\/\/127\.0\.0\.1:5183(;|$)/,
  );
  assert.match(
    phoneContentSecurityPolicy("serve", 5183),
    /connect-src 'self' ws:\/\/127\.0\.0\.1:5183(;|$)/,
  );
  // Built, no port is named whatever the dev server's.
  assert.equal(
    contentSecurityPolicy("build", 5183),
    contentSecurityPolicy("build"),
  );
  const html =
    '<head><meta http-equiv="Content-Security-Policy" content="x"></head>';
  assert.ok(
    withContentSecurityPolicy(html, "serve", "phone.html", 5183).includes(
      "ws://127.0.0.1:5183",
    ),
  );
});

test("the browser tests run their own Vite on their own port and never reuse a server by default", () => {
  assert.notEqual(DEFAULT_E2E_PORT, 5173);
  assert.equal(e2ePort(""), DEFAULT_E2E_PORT);
  assert.equal(e2ePort("6001"), 6001);
  assert.throws(() => e2ePort("0"), /RELAY_E2E_PORT/);
  const port = e2ePort();
  assert.equal(playwrightConfig.use?.baseURL, `http://127.0.0.1:${port}`);
  const servers = [playwrightConfig.webServer ?? []].flat();
  const vite = servers.find((server) => server.command === "npm run dev:ui");
  assert.ok(vite);
  // Ready only once the style sheet every page imports is built.
  assert.equal(vite.url, `http://127.0.0.1:${port}${WARM_URL}`);
  assert.match(
    readFileSync("src/main.tsx", "utf8"),
    /import "\.\/styles\/theme\.css";/,
  );
  assert.deepEqual(vite.env, { RELAY_UI_PORT: String(port) });
  assert.equal(
    vite.reuseExistingServer,
    process.env.RELAY_E2E_REUSE_SERVER === "1" && !process.env.RELAY_E2E_ENGINE,
  );
});
