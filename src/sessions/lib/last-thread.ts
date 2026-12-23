export const LAST_THREAD_STORAGE_KEY = "relay.sessions.lastThread.v1";

/** The browser's storage, or the one given (a test's); none where it may not be used. */
export function browserStorage(explicit?: Storage): Storage | undefined {
  if (explicit) return explicit;
  try {
    return typeof window !== "undefined" ? window.localStorage : undefined;
  } catch {
    return undefined;
  }
}

export function loadLastThreadId(storage?: Storage): string | undefined {
  const target = browserStorage(storage);
  if (!target) return undefined;
  try {
    const raw = target.getItem(LAST_THREAD_STORAGE_KEY);
    if (typeof raw !== "string") return undefined;
    const trimmed = raw.trim();
    return trimmed.length > 0 ? trimmed : undefined;
  } catch {
    return undefined;
  }
}

export function saveLastThreadId(threadId: string, storage?: Storage): void {
  const trimmed = threadId.trim();
  if (!trimmed) {
    clearLastThreadId(storage);
    return;
  }
  const target = browserStorage(storage);
  if (!target) return;
  try {
    target.setItem(LAST_THREAD_STORAGE_KEY, trimmed);
  } catch {
    // Storage may be unavailable or full; fail quietly.
  }
}

export function clearLastThreadId(storage?: Storage): void {
  const target = browserStorage(storage);
  if (!target) return;
  try {
    if (typeof target.removeItem === "function") {
      target.removeItem(LAST_THREAD_STORAGE_KEY);
    } else {
      target.setItem(LAST_THREAD_STORAGE_KEY, "");
    }
  } catch {
    // Storage may be unavailable or full; fail quietly.
  }
}
