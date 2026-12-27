import { useEffect, useState } from "react";

/** The time now, once a second while the page can be seen; hidden, nothing ticks. `from`: what is
 * timed, so that something else starts at its own time at once. */
export function useNow(from: number): number {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    let timer: ReturnType<typeof setInterval> | undefined;
    const tick = () => setNow(Date.now());
    const sync = () => {
      clearInterval(timer);
      if (document.visibilityState === "hidden") return;
      tick();
      timer = setInterval(tick, 1000);
    };
    sync();
    document.addEventListener("visibilitychange", sync);
    return () => {
      document.removeEventListener("visibilitychange", sync);
      clearInterval(timer);
    };
  }, [from]);
  return now;
}
