// The projects the owner closed in the session list, remembered in this browser (or app window).

import { browserStorage } from "./last-thread";

const STORAGE_KEY = "relay.sessions.closedProjects.v1";

export function loadClosedProjects(storage?: Storage): Set<string> {
  try {
    const stored: unknown = JSON.parse(
      browserStorage(storage)?.getItem(STORAGE_KEY) ?? "[]",
    );
    const readable =
      Array.isArray(stored) && stored.every((id) => typeof id === "string");
    return new Set(readable ? stored : []);
  } catch {
    return new Set();
  }
}

export function saveClosedProjects(
  closed: ReadonlySet<string>,
  storage?: Storage,
): void {
  try {
    browserStorage(storage)?.setItem(STORAGE_KEY, JSON.stringify([...closed]));
  } catch {
    // Storage may be unavailable or full: they are closed until the page goes.
  }
}
