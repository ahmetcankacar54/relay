import { useCallback, useEffect, useRef } from "react";

/** What a press lands on that can take the focus back. */
const CONTROL =
  'button, a[href], input, textarea, select, [tabindex]:not([tabindex="-1"])';

/** How many of the last controls are kept to choose from. */
const KEPT = 16;

/**
 * Focus for a dialog the page opens itself, with no `DialogTrigger`: Radix gives the focus back
 * to the trigger when a dialog closes, so without one it is left on nothing. This keeps the last
 * few controls that took the focus or were pressed (a menu button keeps the focus from moving to
 * it, and WebKit never moves it to a clicked button), and `restore` (the dialog's
 * `onCloseAutoFocus`) gives the focus to the latest of them still on the page: by the time a
 * dialog has closed, everything in it, and in the menu or popover it was opened through, is gone,
 * so that is the control it was opened from. With none, `fallback` (the composer, when Continue
 * ran and went away). `forget` drops them all: what was done led elsewhere, and none of them is
 * where a later dialog is opened from.
 */
export function useReturnFocus(
  fallback?: () => HTMLElement | null | undefined,
) {
  const lastRef = useRef<HTMLElement[]>([]);
  useEffect(() => {
    if (typeof document === "undefined" || !document.addEventListener) return;
    const note = (target: HTMLElement | null) => {
      if (!target || typeof target.focus !== "function") return;
      const kept = lastRef.current.filter((el) => el !== target);
      kept.push(target);
      lastRef.current = kept.slice(-KEPT);
    };
    const focused = (event: FocusEvent) =>
      note(event.target as HTMLElement | null);
    const pressed = (event: PointerEvent) => {
      const target = event.target as HTMLElement | null;
      note(
        typeof target?.closest === "function"
          ? target.closest<HTMLElement>(CONTROL)
          : null,
      );
    };
    document.addEventListener("focusin", focused);
    document.addEventListener("pointerdown", pressed, true);
    return () => {
      document.removeEventListener("focusin", focused);
      document.removeEventListener("pointerdown", pressed, true);
    };
  }, []);
  const restore = useCallback(
    (event: Event) => {
      const kept = lastRef.current;
      lastRef.current = [];
      const opener = [...kept]
        .reverse()
        .find((el) => el.isConnected && !isDisabled(el) && !isFading(el));
      const target = opener ?? fallback?.();
      if (!target || target.isConnected === false) return;
      event.preventDefault();
      target.focus();
    },
    [fallback],
  );
  const forget = useCallback(() => {
    lastRef.current = [];
  }, []);
  return { restore, forget };
}

/** In a menu or dialog that is closed and only still drawn while it fades: gone in a moment. */
function isFading(el: HTMLElement): boolean {
  return Boolean(
    el.parentElement?.closest?.(
      '[data-state="closed"]:is([role="dialog"], [role="menu"])',
    ),
  );
}

function isDisabled(el: HTMLElement): boolean {
  return (
    (el as HTMLButtonElement).disabled === true ||
    el.getAttribute("aria-hidden") === "true"
  );
}
