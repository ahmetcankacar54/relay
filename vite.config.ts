import { fileURLToPath, URL } from "node:url";
import { defineConfig, type ProxyOptions } from "vite";
import tailwindcss from "@tailwindcss/vite";
import { contentSecurityPolicyPlugin } from "./scripts/csp";
import { phoneAssetsPlugin } from "./scripts/phone-assets";

const DEV_SERVER_HOST = "127.0.0.1";
const DEV_SERVER_PORT = 5173;
const ALLOWED_DEV_ORIGINS = new Set([
  `http://${DEV_SERVER_HOST}:${DEV_SERVER_PORT}`,
  `http://localhost:${DEV_SERVER_PORT}`,
]);

/**
 * Proxies `/api/v2` to `relay __sessions-dev` during development when both env vars are set,
 * supplying the loopback `Host` and bearer token the engine's dev gate expects.
 */
export function sessionsDevProxy(
  command: "serve" | "build",
  env: NodeJS.ProcessEnv = process.env,
): Record<string, ProxyOptions> | undefined {
  if (command !== "serve") return undefined;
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
          (typeof origin !== "string" || !ALLOWED_DEV_ORIGINS.has(origin));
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
    server: {
      host: DEV_SERVER_HOST,
      port: DEV_SERVER_PORT,
      strictPort: true,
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
