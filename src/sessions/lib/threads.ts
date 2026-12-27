import type {
  Agent,
  Project,
  Thread,
  ThreadState,
} from "../../../shared/sessions";
import type { T } from "@/data/i18n";
import { foldForSearch } from "./search-fold";

const MINUTE_MS = 60_000;
const HOUR_MS = 60 * MINUTE_MS;
const DAY_MS = 24 * HOUR_MS;

/** Whether a thread waits for the owner: an approval or an answer. */
export function waitsForOwner(thread: Pick<Thread, "state">): boolean {
  return (
    thread.state === "waiting-approval" || thread.state === "waiting-input"
  );
}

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

/** The states the list can be narrowed to. What waits for the owner is always listed first. */
export const FILTER_STATES = ["running", "unread", "failed"] as const;
export type FilterState = (typeof FILTER_STATES)[number];

/** What the list is narrowed to besides the words typed; nothing when empty. */
export interface ListFilter {
  agent?: Agent;
  state?: FilterState;
}

export const NO_FILTER: ListFilter = {};

export function isFiltering(filter: ListFilter): boolean {
  return filter.agent !== undefined || filter.state !== undefined;
}

export function matchesFilter(thread: Thread, filter: ListFilter): boolean {
  if (filter.agent !== undefined && thread.agent !== filter.agent) return false;
  switch (filter.state) {
    case undefined:
      return true;
    case "running":
      return thread.state === "running" || thread.state === "queued";
    case "unread":
      return thread.unread;
    case "failed":
      return thread.state === "failed";
  }
}

/** The agents, in the order the page names them. */
const AGENTS: readonly Agent[] = ["claude", "codex", "antigravity"];

/** What the filter's agent rows are: the agents of `threads` (every session listed, the ones only
 * a search found too), and the one it is set to. */
export function listedAgents(
  threads: readonly Pick<Thread, "agent">[],
  chosen?: Agent,
): Agent[] {
  const found = new Set(threads.map((thread) => thread.agent));
  if (chosen) found.add(chosen);
  return AGENTS.filter((agent) => found.has(agent));
}

/** How many of its sessions an open project shows at first. */
export const PROJECT_FIRST = 5;

export interface ListedProject {
  project: Project;
  /** Its sessions that are not listed above it, in order; those that stand under another one
   * (`ArrangedList.subs`) are not among them. */
  threads: Thread[];
  /** Some of its sessions are listed above: they wait for the owner, or are pinned. */
  elsewhere: boolean;
  closed: boolean;
  /** The sessions listed now; the open one, or the one it stands under, is always among them. */
  shown: Thread[];
  hidden: Thread[];
  /** What says most about the hidden ones. */
  mark: HiddenMark | undefined;
  /** It has more than it shows at first: it can show more, and then less. */
  folds: boolean;
}

export interface ArrangeListInput {
  projects: readonly Project[];
  threads: readonly Thread[];
  /** The words typed in the search field. */
  query: string;
  /** What a session with no title is called. */
  untitled: string;
  filter: ListFilter;
  /** The projects the owner closed. */
  closed: ReadonlySet<string>;
  /** The open projects that show all their sessions. */
  unfolded: ReadonlySet<string>;
  openThreadId: string | undefined;
}

export interface ArrangedList {
  /** The sessions that wait for the owner, whatever their project; a filter does not hide them. */
  waiting: Thread[];
  pinned: Thread[];
  groups: ListedProject[];
  /** The sub-sessions listed under a session, by its id, in the order they were made in. Only
   * while it or one of them is open, or one of them is at work or waits. */
  subs: ReadonlyMap<string, Thread[]>;
  /** Every session of the list in its order, those a closed or folded project hides too. */
  orderedIds: string[];
  /** The sessions listed now, in the order they stand in. */
  visibleIds: string[];
  /** How many sessions the words and the filter found, without the waiting ones of a filter. */
  matches: number;
}

/** `threads`, each with the sub-sessions listed under it. */
export function withSubs(
  threads: readonly Thread[],
  subs: ReadonlyMap<string, readonly Thread[]>,
): Thread[] {
  return threads.flatMap((thread) => [thread, ...(subs.get(thread.id) ?? [])]);
}

/** The sub-sessions of every session among `threads`, by its id, in the order they were made in. */
function subsByParent(threads: readonly Thread[]): Map<string, Thread[]> {
  const byId = new Map(threads.map((thread) => [thread.id, thread]));
  const parentOf = (thread: Thread) =>
    thread.parentId === undefined ? undefined : byId.get(thread.parentId);
  const subs = new Map<string, Thread[]>();
  for (const thread of threads) {
    const parent = parentOf(thread);
    // Nothing stands under a sub-session: a session given by one is listed as any other.
    if (!parent || parentOf(parent)) continue;
    subs.set(parent.id, [...(subs.get(parent.id) ?? []), thread]);
  }
  for (const own of subs.values()) {
    own.sort((a, b) => a.createdAt - b.createdAt || a.id.localeCompare(b.id));
  }
  return subs;
}

/**
 * The list: what waits for the owner, the pinned sessions, then each project with its own. A
 * session is listed once: a sub-session under the session that gave it its work, or with those that
 * wait. Words and a filter show every match, whatever is closed or folded, each as a line of its
 * own, and leave out the projects with none.
 */
export function arrangeList({
  projects,
  threads,
  query,
  untitled,
  filter,
  closed,
  unfolded,
  openThreadId,
}: ArrangeListInput): ArrangedList {
  const narrowed = query.trim().length > 0 || isFiltering(filter);
  const found = filterThreads(threads, query, untitled);
  const waiting = sortThreads(found.filter(waitsForOwner));
  // Every sub-session of a listed session; a narrowed list is flat.
  const family = narrowed ? new Map<string, Thread[]>() : subsByParent(threads);
  const nested = new Set([...family.values()].flat());
  const rest = found.filter(
    (thread) =>
      !waitsForOwner(thread) &&
      !nested.has(thread) &&
      matchesFilter(thread, filter),
  );
  /** Those that stand under their session, listed now or not: one that waits stands above. */
  const under = new Map<string, Thread[]>();
  const subs = new Map<string, Thread[]>();
  const holdsOpen = (thread: Thread) =>
    thread.id === openThreadId ||
    (family.get(thread.id) ?? []).some((sub) => sub.id === openThreadId);
  for (const thread of threads) {
    const own = family.get(thread.id);
    if (!own) continue;
    const quiet = own.filter((sub) => !waitsForOwner(sub));
    under.set(thread.id, quiet);
    if (
      quiet.length > 0 &&
      (holdsOpen(thread) || own.some((sub) => isActiveThreadState(sub.state)))
    ) {
      subs.set(thread.id, quiet);
    }
  }
  const pinned = sortThreads(rest.filter((thread) => thread.pinned));

  const groups: ListedProject[] = [];
  for (const project of projects) {
    const own = sortThreads(
      rest.filter(
        (thread) => !thread.pinned && thread.projectId === project.id,
      ),
    );
    if (narrowed && own.length === 0) continue;
    const isClosed = !narrowed && closed.has(project.id);
    // "1 more" would take the line of the session it hides.
    const folds = !narrowed && own.length > PROJECT_FIRST + 1;
    const first = isClosed
      ? []
      : folds && !unfolded.has(project.id)
        ? own.slice(0, PROJECT_FIRST)
        : own;
    const listed = new Set(first);
    const isShown = (thread: Thread) => listed.has(thread) || holdsOpen(thread);
    const hidden = own.filter((thread) => !isShown(thread));
    groups.push({
      project,
      threads: own,
      elsewhere: [...waiting, ...pinned].some(
        (thread) => thread.projectId === project.id,
      ),
      closed: isClosed,
      shown: own.filter(isShown),
      hidden,
      mark: hiddenMark(withSubs(hidden, subs)),
      folds,
    });
  }

  const above = [...waiting, ...pinned];
  const idsWith = (key: "threads" | "shown", below: typeof subs) =>
    withSubs([...above, ...groups.flatMap((group) => group[key])], below).map(
      (thread) => thread.id,
    );
  return {
    waiting,
    pinned,
    groups,
    subs,
    orderedIds: idsWith("threads", under),
    visibleIds: idsWith("shown", subs),
    matches: isFiltering(filter) ? rest.length : waiting.length + rest.length,
  };
}

export type HiddenMark = "failed" | "unread" | "working";

/**
 * The mark that says most about sessions a closed or folded project hides: a failure the owner has
 * not seen, then one unread, then one at work. (None of them waits: those stand first.)
 */
export function hiddenMark(threads: readonly Thread[]): HiddenMark | undefined {
  const unread = threads.filter((thread) => thread.unread);
  if (unread.some((thread) => thread.state === "failed")) return "failed";
  if (unread.length > 0) return "unread";
  if (threads.some((thread) => isActiveThreadState(thread.state)))
    return "working";
  return undefined;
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
