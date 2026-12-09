import {
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type RefObject,
} from "react";
import { useMediaQuery } from "../lib/use-media-query";
import type { OpenThreadState } from "../store";

/** How long the soft highlight on an item opened from a search result stays. */
export const JUMP_HIGHLIGHT_MS = 2000;

/** How an item opened from a search result is marked: a soft highlight that ends by itself, or,
 * under reduced motion, a still outline until the next click. */
export type JumpMark = { itemId: string; still: boolean };

function itemElement(
  scroller: HTMLElement | null,
  itemId: string,
): HTMLElement | undefined {
  const nodes = scroller?.querySelectorAll?.<HTMLElement>("[data-item-id]");
  if (!nodes) return undefined;
  for (const node of nodes) {
    if (node.getAttribute("data-item-id") === itemId) return node;
  }
  return undefined;
}

/**
 * Scrolls the timeline to the item a search result opened the thread at, once per jump, and marks
 * it. `onLeaveBottom` lets the timeline stop following the newest item.
 */
export function useJumpToItem({
  scrollerRef,
  jump,
  onLeaveBottom,
}: {
  scrollerRef: RefObject<HTMLDivElement | null>;
  jump: OpenThreadState["jump"];
  onLeaveBottom: () => void;
}): JumpMark | undefined {
  const reduced = useMediaQuery("(prefers-reduced-motion: reduce)");
  const [mark, setMark] = useState<JumpMark>();
  const handledRef = useRef<number | undefined>(undefined);
  const leaveRef = useRef(onLeaveBottom);
  leaveRef.current = onLeaveBottom;

  useLayoutEffect(() => {
    if (!jump || handledRef.current === jump.key) return;
    handledRef.current = jump.key;
    leaveRef.current();
    itemElement(scrollerRef.current, jump.itemId)?.scrollIntoView?.({
      block: "center",
    });
    setMark(jump.found ? { itemId: jump.itemId, still: reduced } : undefined);
  }, [jump, scrollerRef, reduced]);

  useEffect(() => {
    if (!mark) return;
    if (!mark.still) {
      const timer = setTimeout(() => setMark(undefined), JUMP_HIGHLIGHT_MS);
      return () => clearTimeout(timer);
    }
    if (typeof window === "undefined") return;
    const end = () => setMark(undefined);
    window.addEventListener("pointerdown", end, { capture: true });
    return () =>
      window.removeEventListener("pointerdown", end, { capture: true });
  }, [mark]);

  return mark;
}
