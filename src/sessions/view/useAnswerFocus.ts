import { useLayoutEffect, useRef, type MouseEvent } from "react";
import { focusIsLost } from "../lib/focus";

/**
 * An answered card goes, and a keyboard's focus with it. The next card takes it: the card itself,
 * not one of its buttons, so an Enter that is still held down answers nothing. Without another the
 * composer does. After a mouse or a finger the focus is left alone (a phone would open its keyboard).
 */
export function useAnswerFocus(
  /** What is asked now; it changes when an answer took a card away. */
  asked: string,
  composer: () => HTMLElement | null,
) {
  const cardRef = useRef<HTMLDivElement | null>(null);
  const byKeyboard = useRef(false);
  useLayoutEffect(() => {
    if (!byKeyboard.current) return;
    byKeyboard.current = false;
    if (!focusIsLost()) return;
    const card = cardRef.current;
    // That card may go at once too (a "Deny" can end the turn): it is followed on.
    byKeyboard.current = card !== null;
    (card ?? composer())?.focus({ preventScroll: true });
  }, [asked, composer]);
  return {
    /** For the first card that asks. */
    cardRef,
    /** For what holds the cards; a dialog opened from one reports here too. A click with no count is
     * a key's or a screen reader's. */
    onClickCapture(event: MouseEvent) {
      byKeyboard.current = event.detail === 0;
    },
  };
}
