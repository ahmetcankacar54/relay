import { useEffect } from "react";

/** How much the visible part may be shorter than the window before it counts as the on-screen
 * keyboard (a browser's toolbars move by less). */
const KEYBOARD_MIN_PX = 120;

interface VisualViewportLike {
  height: number;
  offsetTop: number;
  addEventListener(type: "resize" | "scroll", listener: () => void): void;
  removeEventListener(type: "resize" | "scroll", listener: () => void): void;
}

/**
 * Keeps the phone page's box on the part of the screen that can be seen: the on-screen keyboard
 * makes it shorter (iOS does not shrink the page for it), so the composer stays above the keys.
 * Writes `--phone-height` and `--phone-top` on the root element (phone.css places the box with
 * them) and marks the root `data-keyboard` while the keyboard is up. Properties set from script
 * are not inline styles to the page's policy, which refuses those.
 */
export function followVisualViewport(
  viewport: VisualViewportLike,
  root: HTMLElement,
  windowHeight: () => number,
): () => void {
  const update = () => {
    root.style.setProperty(
      "--phone-height",
      `${Math.round(viewport.height)}px`,
    );
    root.style.setProperty(
      "--phone-top",
      `${Math.round(viewport.offsetTop)}px`,
    );
    root.toggleAttribute(
      "data-keyboard",
      windowHeight() - viewport.height > KEYBOARD_MIN_PX,
    );
  };
  update();
  viewport.addEventListener("resize", update);
  viewport.addEventListener("scroll", update);
  return () => {
    viewport.removeEventListener("resize", update);
    viewport.removeEventListener("scroll", update);
    root.style.removeProperty("--phone-height");
    root.style.removeProperty("--phone-top");
    root.removeAttribute("data-keyboard");
  };
}

/** {@link followVisualViewport} for this window, while the component is mounted. */
export function useVisualViewport(): void {
  useEffect(() => {
    const viewport = window.visualViewport;
    if (!viewport) return;
    return followVisualViewport(
      viewport,
      document.documentElement,
      () => window.innerHeight,
    );
  }, []);
}
