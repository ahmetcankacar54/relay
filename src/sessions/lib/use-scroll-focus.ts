import { useCallback, type RefCallback } from "react";

/** Whether a box holds more than it shows, down or sideways. */
function scrolls(el: HTMLElement): boolean {
  return (
    el.scrollHeight > el.clientHeight + 1 || el.scrollWidth > el.clientWidth + 1
  );
}

/**
 * A box that scrolls (a diff, a step's output, a code block, a table) takes the keyboard's focus,
 * so the arrow keys can move what it holds into view: WebKit, which draws the app, never makes a
 * scroller focusable by itself. Only while it scrolls: a box that shows everything is no stop
 * for Tab. Watched as it is resized and as its content changes (a streaming output).
 */
export function useScrollFocus<T extends HTMLElement>(): RefCallback<T> {
  return useCallback((el: T | null) => {
    if (
      !el ||
      typeof ResizeObserver === "undefined" ||
      typeof MutationObserver === "undefined"
    ) {
      return;
    }
    const update = () => {
      if (scrolls(el)) {
        if (el.tabIndex !== 0) el.tabIndex = 0;
      } else if (el.hasAttribute("tabindex")) {
        el.removeAttribute("tabindex");
      }
    };
    const resize = new ResizeObserver(update);
    resize.observe(el);
    const change = new MutationObserver(update);
    change.observe(el, { childList: true, subtree: true, characterData: true });
    update();
    return () => {
      resize.disconnect();
      change.disconnect();
    };
  }, []);
}

/** The focus ring of a box that takes the focus only to be scrolled, drawn inside its edges. */
export const SCROLL_FOCUS_CLASS =
  "outline-none focus-visible:ring-[3px] focus-visible:ring-ring/50 focus-visible:ring-inset";
