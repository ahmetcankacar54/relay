// What a thread's header says of its folder: the branch, and how much changed since the last commit
// (`changes.summary`). Read while the thread is open and its Changes panel is closed; an open panel
// has the whole answer, which says the same (`summaryOf`).

import type { Changes, ChangesSummary } from "../../../shared/sessions";
import type { SessionsClient } from "../client/types";
import type { StoreClock } from "./changes";

/** A thread is open this long before its folder is read, so stepping through the list reads none. */
export const SUMMARY_DELAY_MS = 300;

/** Edits that land while a turn runs, and a window that is looked at again, read it anew at most
 * this often. */
export const SUMMARY_REFRESH_MS = 10_000;

/** `soon`: it was just opened. `now`: a turn ended. `paced`: something may have changed. */
export type SummaryAsk = "soon" | "now" | "paced";

/** What a whole answer says in short. */
export function summaryOf(changes: Changes): ChangesSummary {
  const summary: ChangesSummary = {
    repository: changes.repository && !changes.hidden,
    files: 0,
    untracked: 0,
    added: 0,
    removed: 0,
    truncated: changes.truncated,
  };
  if (!summary.repository) return summary;
  if (changes.branch !== undefined) summary.branch = changes.branch;
  for (const file of changes.files) {
    if (file.status === "untracked") {
      summary.untracked += 1;
      continue;
    }
    summary.files += 1;
    summary.added += file.added ?? 0;
    summary.removed += file.removed ?? 0;
  }
  return summary;
}

export interface SummaryReader {
  ask(threadId: string, how: SummaryAsk): void;
  /** The panel's read of the whole begins: what this returns takes its answer, which the header says
   * in short. The next paced read counts from then. */
  whole(threadId: string): (changes: Changes) => void;
  /** An answer on its way is of a folder that changed meanwhile, or of a thread that is gone. */
  drop(threadId: string): void;
  dispose(): void;
}

export function createSummaryReader({
  client,
  clock,
  wanted,
  put,
}: {
  client: SessionsClient;
  clock: StoreClock;
  /** Whether the header of this thread is on screen and says it by itself. */
  wanted: (threadId: string) => boolean;
  /** Nothing: the folder could not be read. */
  put: (threadId: string, summary: ChangesSummary | undefined) => void;
}): SummaryReader {
  /** Reads are numbered as they begin, the panel's too. */
  let begun = 0;
  /** The read whose answer the header says: one begun before it that answers later is not put. */
  const said = new Map<string, number>();
  /** One read per thread at a time; its number tells its answer from one that was dropped. */
  const running = new Map<string, number>();
  /** Asked for again while one ran: that one may have missed the last edit. */
  const again = new Map<string, SummaryAsk>();
  const readAt = new Map<string, number>();
  /** Only the open thread is read, so one timer is enough. */
  let timer: { threadId: string; at: number; handle: unknown } | undefined;

  function cancel(): void {
    if (timer) clock.clearTimeout(timer.handle);
    timer = undefined;
  }

  /** Whether it was put: false for an answer that a later read overtook. */
  function say(
    threadId: string,
    number: number,
    summary: ChangesSummary | undefined,
  ): boolean {
    if (number < (said.get(threadId) ?? 0)) return false;
    said.set(threadId, number);
    put(threadId, summary);
    return true;
  }

  function read(threadId: string): void {
    if (!wanted(threadId)) return;
    const number = (begun += 1);
    running.set(threadId, number);
    readAt.set(threadId, clock.now());
    const done = (summary?: ChangesSummary) => {
      if (running.get(threadId) !== number) return;
      running.delete(threadId);
      say(threadId, number, summary);
      const how = again.get(threadId);
      again.delete(threadId);
      if (how) ask(threadId, how);
    };
    client.call("changes.summary", { threadId }).then(done, () => done());
  }

  function ask(threadId: string, how: SummaryAsk): void {
    if (!wanted(threadId)) return;
    if (running.has(threadId)) {
      if (how === "now" || !again.has(threadId)) again.set(threadId, how);
      return;
    }
    const now = clock.now();
    const last = readAt.get(threadId);
    const at =
      how === "now"
        ? now
        : how === "soon"
          ? now + SUMMARY_DELAY_MS
          : Math.max(now, (last ?? -Infinity) + SUMMARY_REFRESH_MS);
    if (timer?.threadId === threadId && timer.at <= at) return;
    cancel();
    if (at <= now) {
      read(threadId);
      return;
    }
    timer = {
      threadId,
      at,
      handle: clock.setTimeout(() => {
        timer = undefined;
        read(threadId);
      }, at - now),
    };
  }

  return {
    ask,
    whole(threadId) {
      const number = (begun += 1);
      return (changes) => {
        if (say(threadId, number, summaryOf(changes)))
          readAt.set(threadId, clock.now());
      };
    },
    drop(threadId) {
      running.delete(threadId);
      again.delete(threadId);
      if (timer?.threadId === threadId) cancel();
    },
    dispose() {
      cancel();
      running.clear();
      again.clear();
    },
  };
}
