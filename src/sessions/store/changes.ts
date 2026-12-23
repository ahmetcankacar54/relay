// What changed in the open thread's folder: what `changes.get` last answered for the Changes panel,
// and when to ask again. No diff is fetched for a thread whose panel is not open in view; its header
// is told the branch and the counts instead (./summary). A restore of a thread's working copy makes
// its last answer stale: read again when the panel is in view, and never shown as current.

import type {
  Changes,
  ChangesSummary,
  Envelope,
  Item,
  Thread,
} from "../../../shared/sessions";
import type { SessionsClient } from "../client/types";
import { reanchorThreadComments } from "../lib/comment-store";
import { isActiveThreadState } from "../lib/threads";
import { worktreeDeleted } from "../lib/worktree";
import { createSummaryReader } from "./summary";

export type ChangesStatus = "idle" | "loading" | "ready" | "failed";

export interface ChangesEntry {
  status: ChangesStatus;
  /** The last good answer; a later failed fetch keeps it. */
  result?: Changes;
  /** When the last good answer arrived, in ms since the epoch. */
  fetchedAt?: number;
  /** Why the last fetch failed, while `status` is `failed`. */
  error?: string;
  /** `result` is from before a restore of the thread's working copy: it is not shown as current,
   * and the next good answer clears it. */
  stale?: true;
}

/** While a turn runs, edit steps that complete ask for the changes at most this often. */
export const CHANGES_REFRESH_MS = 2_000;

/** Time and timers, so tests can drive them. */
export interface StoreClock {
  now(): number;
  setTimeout(callback: () => void, ms: number): unknown;
  clearTimeout(handle: unknown): void;
}

export const systemClock: StoreClock = {
  now: () => Date.now(),
  setTimeout: (callback, ms) => globalThis.setTimeout(callback, ms),
  clearTimeout: (handle) =>
    globalThis.clearTimeout(handle as ReturnType<typeof setTimeout>),
};

/** The parts of the store's state this module reads and writes. */
export interface ChangesSlice {
  openThreadId?: string;
  threads: Thread[];
  openThread?: { id: string; thread?: Thread; items: Item[] };
  changes: Record<string, ChangesEntry>;
  changesOpen: Record<string, boolean>;
  /** The branch and the counts of a thread's folder, as last read. */
  summaries: Record<string, ChangesSummary>;
}

export interface ChangesController {
  /** Asks for a thread's changes; a call while one runs joins it. */
  load(threadId: string): Promise<Changes>;
  /** Opens or closes a thread's panel; opening it in view fetches. */
  setOpen(threadId: string, open: boolean): void;
  /** The open thread changed: fetch when its panel was left open, or what its header says. */
  threadOpened(threadId: string): void;
  /** The window is looked at again: what the open thread's header says may have changed outside. */
  lookedAt(): void;
  /** Notes an envelope about to be applied, with the state before it; acts on `flush`. */
  observe(env: Envelope, before: ChangesSlice): void;
  /** Runs what `observe` noted. Call once the batch's state is set. */
  flush(): void;
  /** The working copy was restored (or a restore stopped part way): the last answer is stale, and
   * read again now when the panel is in view. An answer still on its way is dropped. */
  invalidate(threadId: string): void;
  /** A resync set the state: threads whose `restore` changed against `before` are invalidated. */
  resynced(before: ChangesSlice): void;
  /** A thread was removed: drop its timers and ignore its late answers. */
  forget(threadId: string): void;
  /** The store stopped: timers end and answers still on their way are dropped. */
  dispose(): void;
}

function errorText(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

function threadBefore(before: ChangesSlice, id: string): Thread | undefined {
  return (
    before.threads.find((thread) => thread.id === id) ??
    (before.openThread?.id === id ? before.openThread.thread : undefined)
  );
}

/** Whether a thread's last restore appeared, changed or went between two versions of it. */
function restoreMoved(before: Thread, after: Thread): boolean {
  const a = before.restore;
  const b = after.restore;
  if (!a || !b) return a !== b;
  return a.turn !== b.turn || a.at !== b.at || a.partial !== b.partial;
}

export function createChangesController<S extends ChangesSlice>({
  client,
  clock,
  getState,
  setState,
  live,
}: {
  client: SessionsClient;
  clock: StoreClock;
  getState: () => S;
  setState: (next: S) => void;
  /** Whether the store is started; nothing is fetched while it is not. */
  live: () => boolean;
}): ChangesController {
  const inflight = new Map<string, Promise<Changes>>();
  const lastStart = new Map<string, number>();
  const timers = new Map<string, unknown>();
  /** Threads that asked for another fetch while one was running. */
  const again = new Set<string>();
  /** Bumped when a thread is forgotten, so a late answer for it is dropped. */
  const generations = new Map<string, number>();
  /** What `observe` noted: a paced fetch, a fetch now (a turn ended), or a restore. */
  const noted: Array<{ threadId: string; how: "paced" | "now" | "restore" }> =
    [];
  /** Bumped by `dispose`, so an answer from before it is dropped. */
  let epoch = 0;

  function inView(threadId: string): boolean {
    const state = getState();
    return (
      state.openThreadId === threadId && state.changesOpen[threadId] === true
    );
  }

  function putEntry(threadId: string, entry: ChangesEntry): void {
    const state = getState();
    setState({ ...state, changes: { ...state.changes, [threadId]: entry } });
  }

  function putSummary(threadId: string, summary?: ChangesSummary): void {
    const state = getState();
    if (summary) {
      setState({
        ...state,
        summaries: { ...state.summaries, [threadId]: summary },
      });
    } else if (threadId in state.summaries) {
      const summaries = { ...state.summaries };
      delete summaries[threadId];
      setState({ ...state, summaries });
    }
  }

  const summary = createSummaryReader({
    client,
    clock,
    wanted(threadId) {
      const state = getState();
      return (
        live() &&
        state.openThreadId === threadId &&
        state.changesOpen[threadId] !== true &&
        !worktreeDeleted(threadBefore(state, threadId))
      );
    },
    put(threadId, found) {
      if (!live()) return;
      // Nothing is kept for a thread that went while its folder was being read. The open one is
      // there, also before the engine has answered it (an archived one that a search found).
      const state = getState();
      if (state.openThreadId === threadId || threadBefore(state, threadId))
        putSummary(threadId, found);
    },
  });

  function cancelTimer(threadId: string): void {
    const timer = timers.get(threadId);
    if (timer === undefined) return;
    clock.clearTimeout(timer);
    timers.delete(threadId);
  }

  function load(threadId: string): Promise<Changes> {
    const running = inflight.get(threadId);
    if (running) return running;
    const generation = generations.get(threadId) ?? 0;
    const startedIn = epoch;
    lastStart.set(threadId, clock.now());
    const tellHeader = summary.whole(threadId);
    const previous = getState().changes[threadId];
    putEntry(threadId, {
      ...(previous?.result
        ? { result: previous.result, fetchedAt: previous.fetchedAt }
        : {}),
      ...(previous?.stale ? { stale: true as const } : {}),
      status: "loading",
    });
    const current = () =>
      live() &&
      epoch === startedIn &&
      (generations.get(threadId) ?? 0) === generation;
    const request = client.call("changes.get", { threadId }).then(
      (result) => {
        if (inflight.get(threadId) === request) inflight.delete(threadId);
        if (current()) {
          // The thread's comments on lines are checked against the new diff before it is drawn.
          reanchorThreadComments(threadId, result);
          putEntry(threadId, {
            status: "ready",
            result,
            fetchedAt: clock.now(),
          });
          tellHeader(result);
          followUp(threadId);
        }
        return result;
      },
      (error: unknown) => {
        if (inflight.get(threadId) === request) inflight.delete(threadId);
        if (current()) {
          const last = getState().changes[threadId];
          putEntry(threadId, {
            ...(last?.result
              ? { result: last.result, fetchedAt: last.fetchedAt }
              : {}),
            ...(last?.stale ? { stale: true as const } : {}),
            status: "failed",
            error: errorText(error),
          });
          followUp(threadId);
        }
        throw error;
      },
    );
    inflight.set(threadId, request);
    return request;
  }

  function quietLoad(threadId: string): void {
    load(threadId).catch(() => {});
  }

  /** Another fetch was asked for while one ran: one more, at the paced rate. */
  function followUp(threadId: string): void {
    if (again.delete(threadId)) paced(threadId);
  }

  /** A fetch now unless one started less than `CHANGES_REFRESH_MS` ago; then one when it is due. */
  function paced(threadId: string): void {
    if (!live()) return;
    if (!inView(threadId)) {
      summary.ask(threadId, "paced");
      return;
    }
    if (inflight.has(threadId)) {
      again.add(threadId);
      return;
    }
    if (timers.has(threadId)) return;
    const started = lastStart.get(threadId);
    const wait =
      started === undefined ? 0 : started + CHANGES_REFRESH_MS - clock.now();
    if (wait <= 0) {
      quietLoad(threadId);
      return;
    }
    timers.set(
      threadId,
      clock.setTimeout(() => {
        timers.delete(threadId);
        paced(threadId);
      }, wait),
    );
  }

  /** A turn ended: a fetch now, whatever the pace. */
  function promptly(threadId: string): void {
    if (!live()) return;
    if (!inView(threadId)) {
      summary.ask(threadId, "now");
      return;
    }
    cancelTimer(threadId);
    if (inflight.has(threadId)) {
      again.add(threadId);
      return;
    }
    quietLoad(threadId);
  }

  function setOpen(threadId: string, open: boolean): void {
    const state = getState();
    if ((state.changesOpen[threadId] === true) !== open) {
      const changesOpen = { ...state.changesOpen };
      if (open) changesOpen[threadId] = true;
      else delete changesOpen[threadId];
      setState({ ...state, changesOpen });
    }
    if (open) {
      if (live() && inView(threadId)) quietLoad(threadId);
    } else {
      cancelTimer(threadId);
      again.delete(threadId);
      summary.ask(threadId, "paced");
    }
  }

  function threadOpened(threadId: string): void {
    for (const id of [...timers.keys()]) if (id !== threadId) cancelTimer(id);
    if (live() && inView(threadId)) quietLoad(threadId);
    else summary.ask(threadId, "soon");
  }

  function lookedAt(): void {
    const { openThreadId } = getState();
    if (openThreadId !== undefined) summary.ask(openThreadId, "paced");
  }

  function observe(env: Envelope, before: ChangesSlice): void {
    if (env.op === "thread-upsert") {
      const prior = threadBefore(before, env.thread.id);
      if (prior && restoreMoved(prior, env.thread)) {
        noted.push({ threadId: env.thread.id, how: "restore" });
        return;
      }
      if (
        prior &&
        isActiveThreadState(prior.state) &&
        !isActiveThreadState(env.thread.state)
      ) {
        noted.push({ threadId: env.thread.id, how: "now" });
      }
      return;
    }
    if (env.op !== "item-upsert") return;
    const item = env.item;
    if (
      item.type !== "tool-call" ||
      item.status !== "completed" ||
      (item.tool !== "edit" && item.diffs.length === 0)
    ) {
      return;
    }
    // The same finished step sent again is not a new edit.
    const known =
      before.openThread?.id === item.threadId
        ? before.openThread.items.find((candidate) => candidate.id === item.id)
        : undefined;
    if (known?.status === "completed") return;
    noted.push({ threadId: item.threadId, how: "paced" });
  }

  function flush(): void {
    const work = noted.splice(0);
    for (const { threadId, how } of work) {
      if (how === "restore") invalidate(threadId);
      else if (how === "now") promptly(threadId);
      else paced(threadId);
    }
  }

  function invalidate(threadId: string): void {
    // An answer on its way may have read the copy before the restore: it is dropped.
    generations.set(threadId, (generations.get(threadId) ?? 0) + 1);
    inflight.delete(threadId);
    again.delete(threadId);
    cancelTimer(threadId);
    const entry = getState().changes[threadId];
    if (entry) {
      putEntry(threadId, {
        ...entry,
        ...(entry.result ? { stale: true as const } : {}),
        // Nothing is on its way any more.
        status: entry.status === "loading" ? "idle" : entry.status,
      });
    }
    // The branch stays said; the counts of before do not.
    summary.drop(threadId);
    const known = getState().summaries[threadId];
    if (known) {
      putSummary(threadId, {
        ...known,
        files: 0,
        untracked: 0,
        added: 0,
        removed: 0,
      });
    }
    if (live() && inView(threadId)) quietLoad(threadId);
    else summary.ask(threadId, "now");
  }

  function resynced(before: ChangesSlice): void {
    const state = getState();
    const known = new Set([
      ...Object.keys(state.changes),
      ...Object.keys(state.summaries),
    ]);
    // Of the open thread the first answer may still be on its way.
    if (state.openThreadId !== undefined) known.add(state.openThreadId);
    for (const threadId of known) {
      const prior = threadBefore(before, threadId);
      const now = threadBefore(state, threadId);
      if (prior && now && restoreMoved(prior, now)) invalidate(threadId);
    }
    lookedAt();
  }

  function forget(threadId: string): void {
    generations.set(threadId, (generations.get(threadId) ?? 0) + 1);
    cancelTimer(threadId);
    again.delete(threadId);
    inflight.delete(threadId);
    lastStart.delete(threadId);
    summary.drop(threadId);
  }

  function dispose(): void {
    epoch += 1;
    summary.dispose();
    for (const id of [...timers.keys()]) cancelTimer(id);
    again.clear();
    inflight.clear();
    noted.length = 0;
  }

  return {
    load,
    setOpen,
    threadOpened,
    lookedAt,
    observe,
    flush,
    invalidate,
    resynced,
    forget,
    dispose,
  };
}

/** The state without a removed thread's changes. */
export function withoutThreadChanges<S extends ChangesSlice>(
  state: S,
  threadId: string,
): S {
  if (
    !(threadId in state.changes) &&
    !(threadId in state.changesOpen) &&
    !(threadId in state.summaries)
  ) {
    return state;
  }
  const changes = { ...state.changes };
  delete changes[threadId];
  const changesOpen = { ...state.changesOpen };
  delete changesOpen[threadId];
  const summaries = { ...state.summaries };
  delete summaries[threadId];
  return { ...state, changes, changesOpen, summaries };
}
