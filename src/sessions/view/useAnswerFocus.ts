import {
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type MouseEvent,
} from "react";
import { focusIsLost } from "../lib/focus";

/**
 * Whether the owner is at the keyboard: from an answer by key until a pointer is pressed, anywhere
 * on the page. What is asked may go without them after that (answered on a phone, say).
 */
function createKeyboardWatch() {
  let on = false;
  const stop = () => {
    if (on) document.removeEventListener("pointerdown", stop, true);
    on = false;
  };
  return {
    isOn: () => on,
    start() {
      if (!on) document.addEventListener("pointerdown", stop, true);
      on = true;
    },
    stop,
  };
}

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
  const [keyboard] = useState(createKeyboardWatch);
  useEffect(() => keyboard.stop, [keyboard]);
  useLayoutEffect(() => {
    if (!keyboard.isOn()) return;
    const lost = focusIsLost();
    const card = cardRef.current;
    // That card may go at once too (a "Deny" can end the turn): it is followed on.
    if (!lost || !card) keyboard.stop();
    if (lost) (card ?? composer())?.focus({ preventScroll: true });
  }, [asked, composer, keyboard]);
  return {
    /** For the first card that asks. */
    cardRef,
    /** For what holds the cards; a dialog opened from one reports here too. A click with no count is
     * a key's or a screen reader's. */
    onClickCapture(event: MouseEvent) {
      if (event.detail === 0) keyboard.start();
      else keyboard.stop();
    },
  };
}
