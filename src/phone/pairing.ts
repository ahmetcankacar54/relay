// The phone page's pairing rules, kept free of React and the DOM's globals so they can be tested
// under Node: where the code comes from, the address left once it is read, the name suggested
// for the device, and what the page forgets when it is not (or no longer) paired.

/** The longest device name the engine keeps (crates/relay-agents/src/devices.rs). */
export const MAX_DEVICE_NAME = 60;
/** The longest pairing code taken from the address or typed (the engine's are 20 characters). */
export const MAX_CODE = 64;
/** The device gate's answer to a wrong, used or expired code (`CODE_REFUSED` in devices.rs). */
export const CODE_REFUSED_TEXT = "That pairing code is not valid any more.";

/**
 * The pairing code a fragment carries (`#<code>` of `/pair#<code>`), as typed: spaces out, lower
 * case (the engine's codes are lower-case hex). Anything that cannot be a code is none.
 */
export function codeFromFragment(hash: string): string | undefined {
  if (!hash.startsWith("#")) return undefined;
  let raw: string;
  try {
    raw = decodeURIComponent(hash.slice(1));
  } catch {
    return undefined;
  }
  const code = cleanCode(raw);
  return code && /^[a-z0-9_-]+$/.test(code) ? code : undefined;
}

/** A typed or pasted code as the engine checks it: no spaces, lower case, at most `MAX_CODE`. */
export function cleanCode(raw: string): string {
  return raw.replace(/\s+/g, "").toLowerCase().slice(0, MAX_CODE);
}

/**
 * The address to show once the fragment was read: the same page without the code, so it never
 * stays in the address bar, the history or a bookmark. `/pair` becomes `/` (the engine answers
 * the same page at both).
 */
export function addressWithoutCode(location: {
  pathname: string;
  search: string;
}): string {
  const path = location.pathname === "/pair" ? "/" : location.pathname;
  return `${path}${location.search}`;
}

/** The device's name suggested from the browser ("iPhone", "iPad", "Android"), else `fallback`. */
export function suggestedDeviceName(
  userAgent: string,
  maxTouchPoints: number,
  fallback: string,
): string {
  if (/\biPhone\b/.test(userAgent)) return "iPhone";
  if (/\biPad\b/.test(userAgent)) return "iPad";
  // iPadOS asks for desktop pages with a Mac's user agent; only its touch screen tells.
  if (/\bMacintosh\b/.test(userAgent) && maxTouchPoints > 1) return "iPad";
  if (/\bAndroid\b/.test(userAgent)) return "Android";
  return fallback;
}

/**
 * Forgets everything this page kept in the browser (drafts, the last open thread, choices): a page
 * that is not paired holds nothing of the sessions it showed.
 */
export function forgetKept(storages: ReadonlyArray<Storage | undefined>): void {
  for (const storage of storages) {
    try {
      storage?.clear();
    } catch {
      // A storage the browser refuses holds nothing to forget.
    }
  }
}
