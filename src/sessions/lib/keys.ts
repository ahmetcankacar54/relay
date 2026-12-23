// What the Sessions page's key handlers ask about a key press, beyond the key itself.

/**
 * Whether an input method still handles the key: it confirms, moves in or cancels a composition
 * (Japanese, Chinese, Korean and others), and is not the page's. WebKit sends the confirming
 * Enter after `compositionend`, so `isComposing` is false there and only `keyCode` 229 tells.
 */
export function isImeKey(event: {
  isComposing?: boolean;
  keyCode?: number;
  /** React's event: `isComposing` is on the browser's own. */
  nativeEvent?: { isComposing?: boolean };
}): boolean {
  return (
    event.isComposing === true ||
    event.nativeEvent?.isComposing === true ||
    event.keyCode === 229
  );
}

/**
 * The letter a shortcut is pressed with: the one the key types, or, on a layout that types no Latin
 * letters (Cyrillic), the one that stands at its place on a Latin keyboard.
 */
export function shortcutLetter(event: { key: string; code: string }): string {
  if (/^[a-z]$/i.test(event.key)) return event.key.toUpperCase();
  return /^Key([A-Z])$/.exec(event.code)?.[1] ?? "";
}

/**
 * ⌘ on macOS, where Ctrl with a letter belongs to the text field (Ctrl+F, Ctrl+K); elsewhere,
 * and where the platform is not known (a phone page, the preview), ⌘ or Ctrl.
 */
export function hasCommandKey(
  event: { metaKey: boolean; ctrlKey: boolean },
  platform: string | undefined,
): boolean {
  return platform === "darwin"
    ? event.metaKey && !event.ctrlKey
    : event.metaKey || event.ctrlKey;
}
