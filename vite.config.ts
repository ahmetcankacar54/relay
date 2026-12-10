import { fileURLToPath, URL } from "node:url";
import { defineConfig, type ProxyOptions } from "vite";
import tailwindcss from "@tailwindcss/vite";
import { contentSecurityPolicyPlugin, DEFAULT_DEV_PORT } from "./scripts/csp";
import { phoneAssetsPlugin } from "./scripts/phone-assets";

const DEV_SERVER_HOST = "127.0.0.1";

/**
 * The dev server's port: 5173 for people (`npm run dev:ui`, Tauri's `devUrl`); `RELAY_UI_PORT`
 * moves it, as the browser tests do to run a server of their own (e2e/playwright.config.ts).
 */
export function devServerPort(env: NodeJS.ProcessEnv = process.env): number {
  const raw = env.RELAY_UI_PORT?.trim();
  if (!raw) return DEFAULT_DEV_PORT;
  const port = Number(raw);
  if (!Number.isInteger(port) || port < 1024 || port > 65_535)
    throw new Error("RELAY_UI_PORT must be a port from 1024 to 65535.");
  return port;
}

/** The pages the dev server serves, which may call the proxy below. */
const allowedDevOrigins = (port: number) =>
  new Set([`http://${DEV_SERVER_HOST}:${port}`, `http://localhost:${port}`]);

/**
 * Proxies `/api/v2` to `relay __sessions-dev` during development when both env vars are set,
 * supplying the loopback `Host` and bearer token the engine's dev gate expects.
 */
export function sessionsDevProxy(
  command: "serve" | "build",
  env: NodeJS.ProcessEnv = process.env,
): Record<string, ProxyOptions> | undefined {
  if (command !== "serve") return undefined;
  const allowed = allowedDevOrigins(devServerPort(env));
  const rawUrl = env.RELAY_SESSIONS_DEV_URL?.trim();
  const token = env.RELAY_SESSIONS_DEV_TOKEN?.trim();
  if (!rawUrl || !token) return undefined;
  const target = new URL(rawUrl);
  return {
    "/api/v2": {
      target: target.origin,
      changeOrigin: true,
      headers: {
        host: target.host,
        authorization: `Bearer ${token}`,
      },
      // Runs before http-proxy attaches `headers` and forwards the request.
      bypass(req, res) {
        const origin = req.headers.origin;
        const isOptions = req.method?.toUpperCase() === "OPTIONS";
        const foreignOrigin =
          origin !== undefined &&
          (typeof origin !== "string" || !allowed.has(origin));
        if (isOptions || foreignOrigin) {
          if (res) {
            res.writeHead(403, { "content-type": "text/plain" });
            res.end("Forbidden");
            return req.url ?? "/api/v2";
          }
          return false;
        }
        return undefined;
      },
    },
  };
}

/**
 * What the dev server does not watch: this checkout's own `.claude/` (where nested checkouts and
 * their build folders live) and its `target/`. Anchored at `root`: a checkout that itself sits
 * under a `.claude/worktrees/` folder still watches its own files.
 */
export function watchIgnored(root: string): (file: string) => boolean {
  const base = root.endsWith("/") ? root : `${root}/`;
  const skipped = [`${base}.claude`, `${base}target`];
  return (file) =>
    skipped.some((folder) => file === folder || file.startsWith(`${folder}/`));
}

// Vite's built-in JSX transform avoids an inline React-refresh preamble, keeping the CSP strict in development too.
export default defineConfig(({ command }) => {
  const proxy = sessionsDevProxy(command);
  return {
    base: "./",
    // The built app's CSP has no dev-server socket (scripts/csp.ts). The phone's files are listed
    // for the engine's server once the build has the phone's entry (scripts/phone-assets.ts).
    plugins: [
      tailwindcss(),
      contentSecurityPolicyPlugin(),
      phoneAssetsPlugin({ entry: "phone.html" }),
    ],
    resolve: {
      alias: {
        "@": fileURLToPath(new URL("./src", import.meta.url)),
        // Radix's scroll lock adds its rules as a `<style>` element, which the phone page's policy
        // (no inline styles) refuses: the same rules go in as a constructed style sheet instead.
        "react-style-singleton": fileURLToPath(
          new URL("./src/lib/style-singleton.ts", import.meta.url),
        ),
      },
    },
    // The pages the dev server first scans for dependencies: the real entries only, so Vite never
    // crawls a nested checkout (`.claude/worktrees/…`) or a build's `target/`.
    optimizeDeps: {
      entries: ["index.html", "panel.html", "switch.html", "phone.html"],
    },
    server: {
      host: DEV_SERVER_HOST,
      port: devServerPort(),
      strictPort: true,
      // A nested checkout's `target/` can hold tens of GB: watching it stalls the first requests.
      watch: {
        ignored: watchIgnored(fileURLToPath(new URL(".", import.meta.url))),
      },
      ...(proxy ? { cors: false, proxy } : {}),
    },
    build: {
      rollupOptions: {
        input: {
          main: fileURLToPath(new URL("./index.html", import.meta.url)),
          panel: fileURLToPath(new URL("./panel.html", import.meta.url)),
          switch: fileURLToPath(new URL("./switch.html", import.meta.url)),
          // The Sessions page for paired phones, served by the engine (scripts/phone-assets.ts).
          phone: fileURLToPath(new URL("./phone.html", import.meta.url)),
        },
      },
    },
  };
});
