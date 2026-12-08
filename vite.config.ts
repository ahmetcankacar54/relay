import { fileURLToPath, URL } from "node:url";
import { defineConfig, type ProxyOptions } from "vite";
import tailwindcss from "@tailwindcss/vite";
import { contentSecurityPolicyPlugin } from "./scripts/csp";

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
    },
  };
}

// Vite's built-in JSX transform avoids an inline React-refresh preamble, keeping the CSP strict in development too.
export default defineConfig(({ command }) => {
  const proxy = sessionsDevProxy(command);
  return {
    base: "./",
    // The built app's CSP has no dev-server socket (scripts/csp.ts).
    plugins: [tailwindcss(), contentSecurityPolicyPlugin()],
    resolve: {
      alias: { "@": fileURLToPath(new URL("./src", import.meta.url)) },
    },
    server: {
      host: "127.0.0.1",
      port: 5173,
      strictPort: true,
      ...(proxy ? { proxy } : {}),
    },
    build: {
      rollupOptions: {
        input: {
          main: fileURLToPath(new URL("./index.html", import.meta.url)),
          panel: fileURLToPath(new URL("./panel.html", import.meta.url)),
          switch: fileURLToPath(new URL("./switch.html", import.meta.url)),
        },
      },
    },
  };
});
