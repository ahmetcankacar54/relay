// What the Sessions page's command palette lists: its commands filtered by the typed words, the
// sessions whose title or project holds them, the next session that waits for the owner, and the
// open thread's folder (its working copy's, when it has one).
// Every comparison folds text as the page's search does (`foldForSearch`).

import type { Project, Thread } from "../../../shared/sessions";
import type { SessionFolderApp } from "../../../shared/types";
import type { MessageId } from "@/data/i18n";
import { foldForSearch } from "./search-fold";

/** At most this many sessions show under the commands. */
export const PALETTE_SESSION_MAX = 8;

/** Whether a thread waits for the owner: an approval or an answer. */
export function waitsForOwner(thread: Pick<Thread, "state">): boolean {
  return (
    thread.state === "waiting-approval" || thread.state === "waiting-input"
  );
}

/**
 * The next thread in `order` (the list's order) that waits for the owner, after `openId` and
 * wrapping around; the open thread itself comes last, when it is the only one that waits. With no
 * thread open, or one the list does not show, the first that waits.
 */
export function nextWaitingThreadId(
  order: readonly string[],
  threads: readonly Pick<Thread, "id" | "state">[],
  openId: string | undefined,
): string | undefined {
  const waiting = new Set(
    threads.filter(waitsForOwner).map((thread) => thread.id),
  );
  if (waiting.size === 0 || order.length === 0) return undefined;
  const at = openId ? order.indexOf(openId) : -1;
  for (let step = 1; step <= order.length; step += 1) {
    const id = order[(at + step) % order.length];
    if (id !== undefined && waiting.has(id)) return id;
  }
  return undefined;
}

/** Whether any of `words` holds `query`, folded; an empty query matches. */
export function paletteMatches(
  words: readonly string[],
  query: string,
): boolean {
  const needle = foldForSearch(query.trim());
  if (!needle) return true;
  return words.some((word) => foldForSearch(word).includes(needle));
}

/** The items whose words hold `query`, in their own order. */
export function filterPalette<T extends { words: readonly string[] }>(
  items: readonly T[],
  query: string,
): T[] {
  return items.filter((item) => paletteMatches(item.words, query));
}

/**
 * The threads whose title (or `untitled`) or project name holds `query`, in the list's `order`,
 * at most `max`; none while nothing is typed. `threads` are the list's (archived ones only when it
 * shows them).
 */
export function paletteSessions(
  order: readonly string[],
  threads: readonly Thread[],
  projects: readonly Project[],
  query: string,
  untitled: string,
  max = PALETTE_SESSION_MAX,
): Thread[] {
  if (!query.trim()) return [];
  const byId = new Map(threads.map((thread) => [thread.id, thread]));
  const names = new Map(projects.map((project) => [project.id, project.name]));
  const found: Thread[] = [];
  for (const id of order) {
    const thread = byId.get(id);
    if (!thread) continue;
    const words = [thread.title || untitled, names.get(thread.projectId) ?? ""];
    if (!paletteMatches(words, query)) continue;
    found.push(thread);
    if (found.length >= max) break;
  }
  return found;
}

/** A palette entry that opens a folder of the open thread. */
export interface PaletteFolderEntry {
  key: "finder" | "terminal";
  how: SessionFolderApp;
  /** The entry's words, by catalog id. */
  label: MessageId;
  /** Sent with `openFolder`: the app then opens the thread's working copy. */
  threadId?: string;
}

/**
 * The open thread's folder entries: Finder (the file manager off macOS) and, where it opens one,
 * Terminal. For a thread with a working copy that was not deleted they name the working copy and
 * carry the thread's id; otherwise they name the project's folder, as before.
 */
export function paletteFolderEntries(
  thread: Pick<Thread, "id" | "worktree">,
  { mac, terminal }: { mac: boolean; terminal: boolean },
): PaletteFolderEntry[] {
  const copy = Boolean(thread.worktree && thread.worktree.removed !== true);
  const threadId = copy ? { threadId: thread.id } : {};
  const entries: PaletteFolderEntry[] = [
    {
      key: "finder",
      how: "finder",
      label: copy
        ? mac
          ? "sessions.palette.openWorktreeInFinder"
          : "sessions.palette.openWorktreeInFileManager"
        : mac
          ? "sessions.palette.openInFinder"
          : "sessions.palette.openInFileManager",
      ...threadId,
    },
  ];
  if (terminal) {
    entries.push({
      key: "terminal",
      how: "terminal",
      label: copy
        ? "sessions.palette.openWorktreeInTerminal"
        : "sessions.palette.openInTerminal",
      ...threadId,
    });
  }
  return entries;
}
