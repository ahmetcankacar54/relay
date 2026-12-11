import type { Project, Thread, ThreadState } from "../../../shared/sessions";
import type { T } from "@/data/i18n";
import { foldForSearch } from "./search-fold";

const MINUTE_MS = 60_000;
const HOUR_MS = 60 * MINUTE_MS;
const DAY_MS = 24 * HOUR_MS;

export function isActiveThreadState(state: ThreadState): boolean {
  return (
    state === "running" ||
    state === "queued" ||
    state === "waiting-approval" ||
    state === "waiting-input"
  );
}

/**
 * Group sort priority: threads waiting on the user come first, then working threads,
 * then everything else ordered by `updatedAt` descending.
 */
export function threadSortPriority(state: ThreadState): number {
  if (state === "waiting-approval" || state === "waiting-input") return 0;
  if (state === "running" || state === "queued") return 1;
  return 2;
}

export function sortThreads(threads: readonly Thread[]): Thread[] {
  return [...threads].sort((a, b) => {
    const rankDiff = threadSortPriority(a.state) - threadSortPriority(b.state);
    if (rankDiff !== 0) return rankDiff;
    if (b.updatedAt !== a.updatedAt) return b.updatedAt - a.updatedAt;
    return a.id.localeCompare(b.id);
  });
}

/** The threads whose title (or `untitled`) holds `query`, compared as the engine compares. */
export function filterThreads(
  threads: readonly Thread[],
  query: string,
  untitled: string,
): Thread[] {
  const needle = foldForSearch(query.trim());
  if (!needle) return [...threads];
  return threads.filter((thread) =>
    foldForSearch(thread.title || untitled).includes(needle),
  );
}

export interface ProjectThreadGroup {
  project: Project;
  threads: Thread[];
}

export interface GroupedThreads {
  pinned: Thread[];
  groups: ProjectThreadGroup[];
  /** Every visible thread id in exact list order (pinned first, then each project group). */
  orderedIds: string[];
  hasMatches: boolean;
}

export function groupThreads(
  projects: readonly Project[],
  threads: readonly Thread[],
  query: string,
  untitled: string,
): GroupedThreads {
  const searching = query.trim().length > 0;
  const filtered = filterThreads(threads, query, untitled);
  const pinned = sortThreads(filtered.filter((thread) => thread.pinned));

  const groups: ProjectThreadGroup[] = [];
  for (const project of projects) {
    const projectThreads = sortThreads(
      filtered.filter(
        (thread) => !thread.pinned && thread.projectId === project.id,
      ),
    );
    if (searching && projectThreads.length === 0) continue;
    groups.push({ project, threads: projectThreads });
  }

  const orderedIds = [
    ...pinned.map((t) => t.id),
    ...groups.flatMap((group) => group.threads.map((t) => t.id)),
  ];

  return {
    pinned,
    groups,
    orderedIds,
    hasMatches: orderedIds.length > 0,
  };
}

/** Short relative time for idle rows ("now", "5m", "2h", "3d"). */
export function formatShortRelativeTime(
  timestampMs: number,
  nowMs: number,
  t: T,
): string {
  const diff = Math.max(0, nowMs - timestampMs);
  if (diff < MINUTE_MS) return t("sessions.timeNow");
  if (diff < HOUR_MS) {
    return t("sessions.timeMinutes", { n: Math.floor(diff / MINUTE_MS) });
  }
  if (diff < DAY_MS) {
    return t("sessions.timeHours", { n: Math.floor(diff / HOUR_MS) });
  }
  return t("sessions.timeDays", { n: Math.floor(diff / DAY_MS) });
}
