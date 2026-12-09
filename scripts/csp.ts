import path from "node:path";
import type { Plugin } from "vite";

/** "serve" is the Vite dev server (`npm run dev`); "build" is the app that ships. */
export type CspMode = "serve" | "build";

/** The dev server's hot-reload socket: vite.config.ts `server`, tauri.conf.json's `devUrl`. */
const DEV_SOCKET = "ws://127.0.0.1:5173";
/** Tauri's IPC: `ipc:` on macOS and Linux, http://ipc.localhost on Windows (WebView2). */
const TAURI_IPC = "ipc: http://ipc.localhost";
/** The phone's entry page (vite.config.ts), which the engine serves to paired phones. */
export const PHONE_ENTRY = "phone.html";

/** The windows' Content-Security-Policy. Only development may connect to the dev server. */
export function contentSecurityPolicy(mode: CspMode): string {
  return [
    "default-src 'self'",
    "script-src 'self'",
    "style-src 'self' 'unsafe-inline'",
    "font-src 'self'",
    "img-src 'self' data:",
    mode === "serve"
      ? `connect-src 'self' ${TAURI_IPC} ${DEV_SOCKET}`
      : `connect-src 'self' ${TAURI_IPC}`,
    "object-src 'none'",
    "base-uri 'none'",
    "frame-src 'none'",
    "form-action 'none'",
  ].join("; ");
}

/**
 * The phone page's policy: the engine's `PAGE_POLICY` (crates/relay-agents/src/http.rs), which it
 * sends with the page, without `frame-ancestors` (a policy in a meta tag cannot say it; the
 * engine's header does). Built, no style may come from the page itself; the dev server adds its
 * styles as `<style>` elements and talks over its socket, so development allows both.
 */
export function phoneContentSecurityPolicy(mode: CspMode): string {
  return [
    "default-src 'none'",
    "script-src 'self'",
    mode === "serve" ? "style-src 'self' 'unsafe-inline'" : "style-src 'self'",
    "font-src 'self'",
    "img-src 'self' data:",
    mode === "serve"
      ? `connect-src 'self' ${DEV_SOCKET}`
      : "connect-src 'self'",
    "manifest-src 'self'",
    "base-uri 'none'",
    "form-action 'none'",
    "object-src 'none'",
  ].join("; ");
}

const CSP_META =
  /(<meta\s+http-equiv="Content-Security-Policy"\s+content=")[^"]*(")/;

/**
 * Writes the mode's policy into an HTML entry's CSP meta tag: the phone's for `phone.html`, the
 * windows' for every other entry. An entry without one is an error.
 */
export function withContentSecurityPolicy(
  html: string,
  mode: CspMode,
  entry?: string,
): string {
  if (!CSP_META.test(html))
    throw new Error("An HTML entry has no Content-Security-Policy meta tag.");
  const policy =
    entry === PHONE_ENTRY
      ? phoneContentSecurityPolicy(mode)
      : contentSecurityPolicy(mode);
  return html.replace(
    CSP_META,
    (_, open: string, close: string) => `${open}${policy}${close}`,
  );
}

/** Gives every HTML entry the policy for the running command. */
export function contentSecurityPolicyPlugin(): Plugin {
  let mode: CspMode = "build";
  return {
    name: "relay-content-security-policy",
    configResolved(config) {
      mode = config.command;
    },
    transformIndexHtml: {
      order: "pre",
      handler: (html, context) =>
        withContentSecurityPolicy(html, mode, path.basename(context.filename)),
    },
  };
}
