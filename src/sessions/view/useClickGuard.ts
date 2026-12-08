import { useEffect, useState } from "react";

/** Minimum time an approval must be on screen before its buttons accept clicks. */
export const APPROVAL_CLICK_GUARD_MS = 400;

/**
 * Buttons that allow an action ignore clicks for a moment after they appear, so a click aimed at
 * something that was there a moment ago never answers. Counted from when `key` was first shown
 * while `active`, or from when the component using it mounted (a dialog counts from opening).
 */
export function useClickGuard(key: string, active: boolean) {
  const [guard, setGuard] = useState<{
    key: string;
    shownAt: number;
    armed: boolean;
  }>(() => ({ key, shownAt: Date.now(), armed: false }));

  const shownAt = guard.key === key ? guard.shownAt : Date.now();
  const armed = guard.key === key && guard.armed;

  useEffect(() => {
    if (!active) return;
    const startedAt = Date.now();
    setGuard({ key, shownAt: startedAt, armed: false });
    let timer: ReturnType<typeof setTimeout> | undefined;
    const schedule = (ms: number) => {
      timer = setTimeout(() => {
        const elapsed = Date.now() - startedAt;
        if (elapsed > 0 && elapsed < APPROVAL_CLICK_GUARD_MS) {
          schedule(APPROVAL_CLICK_GUARD_MS - elapsed);
          return;
        }
        setGuard((prev) =>
          prev.key === key ? { ...prev, armed: true } : prev,
        );
      }, ms);
    };
    schedule(APPROVAL_CLICK_GUARD_MS);
    return () => {
      if (timer !== undefined) clearTimeout(timer);
    };
  }, [key, active]);

  return {
    /** Set once the timer ran out (shown on the buttons as `data-armed`). */
    armed,
    /** Whether a click now may answer. */
    canClick: () => armed || Date.now() - shownAt >= APPROVAL_CLICK_GUARD_MS,
  };
}
