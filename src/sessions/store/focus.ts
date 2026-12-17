// What the page has in view, told to the engine (`thread.focus`, B6a), and the unread mark of the
// thread in view: cleared once the thread has been in view for a second.

import type { SessionsMethods, Thread } from "../../../shared/sessions";
import type { SessionsClient } from "../client/types";
import type { StoreClock } from "./changes";

/** How long a thread must be in view before its unread mark is cleared. */
export const UNREAD_CLEAR_MS = 1000;

/** The parts of the store's state this module reads. */
export interface FocusSlice {
  threads: Thread[];
  openThreadId?: string;
  openThread?: { id: string; thread?: Thread };
}

export interface FocusController {
  /** The window's document was shown or hidden. */
  setVisible(visible: boolean): void;
  /** Runs after every change of the store's state; cheap when nothing it reads changed. */
  sync(): void;
  /** Says again what is in view (after a resync the engine may hold a new subscription). */
  resend(): void;
  /** Marks a thread unread by hand: kept, even in view, until the thread leaves the view. */
  markUnread(id: string): Promise<Thread>;
  /** The store stopped: the engine is told nothing is in view, and the timer ends. */
  dispose(): void;
}

export function createFocusController<S extends FocusSlice>({
  client,
  clock,
  getState,
  live,
}: {
  client: SessionsClient;
  clock: StoreClock;
  getState: () => S;
  /** Whether the store is started; nothing is said while it is not. */
  live: () => boolean;
}): FocusController {
  let visible = true;
  /** What the engine was last told; `undefined` before anything was said. */
  let told: string | null | undefined;
  /** A thread marked unread by hand while in view: left unread until it leaves the view. */
  let keepUnread: string | undefined;
  /** The thread whose unread mark is about to be cleared, and its timer. */
  let pendingFor: string | undefined;
  let timer: unknown;
  /** A clear already asked for this thread; not asked again until it reads as read. */
  let clearedFor: string | undefined;
  let last: {
    visible: boolean;
    open?: string;
    threads?: Thread[];
    thread?: Thread;
  } = {
    visible,
  };

  function inView(): string | null {
    const state = getState();
    return visible && live() ? (state.openThreadId ?? null) : null;
  }

  function threadOf(id: string): Thread | undefined {
    const state = getState();
    return (
      state.threads.find((thread) => thread.id === id) ??
      (state.openThread?.id === id ? state.openThread.thread : undefined)
    );
  }

  function say(id: string | null): void {
    told = id;
    const params: SessionsMethods["thread.focus"]["params"] = { id };
    // An engine from before B6a does not know the call: nothing to do about it here.
    client.call("thread.focus", params).catch(() => {});
  }

  function cancelTimer(): void {
    if (timer !== undefined) clock.clearTimeout(timer);
    timer = undefined;
    pendingFor = undefined;
  }

  function clearUnread(id: string): void {
    clearedFor = id;
    client.call("thread.update", { id, unread: false }).catch(() => {
      if (clearedFor === id) clearedFor = undefined;
    });
  }

  function check(force: boolean): void {
    const state = getState();
    const thread = state.openThreadId
      ? threadOf(state.openThreadId)
      : undefined;
    if (
      !force &&
      last.visible === visible &&
      last.open === state.openThreadId &&
      last.threads === state.threads &&
      last.thread === thread
    ) {
      return;
    }
    last = {
      visible,
      open: state.openThreadId,
      threads: state.threads,
      thread,
    };
    if (!live()) return;

    const id = inView();
    if (id !== told && !(told === undefined && id === null)) say(id);
    else if (force && id !== null) say(id);
    if (keepUnread !== undefined && keepUnread !== id) keepUnread = undefined;
    if (clearedFor !== undefined && (clearedFor !== id || !thread?.unread)) {
      clearedFor = undefined;
    }

    if (!id || !thread?.unread || keepUnread === id || clearedFor === id) {
      cancelTimer();
      return;
    }
    if (pendingFor === id) return;
    cancelTimer();
    pendingFor = id;
    timer = clock.setTimeout(() => {
      timer = undefined;
      pendingFor = undefined;
      if (inView() !== id || keepUnread === id) return;
      if (threadOf(id)?.unread) clearUnread(id);
    }, UNREAD_CLEAR_MS);
  }

  return {
    setVisible(next) {
      if (visible === next) return;
      visible = next;
      check(false);
    },
    sync: () => check(false),
    resend: () => check(true),
    async markUnread(id) {
      if (inView() === id) {
        keepUnread = id;
        cancelTimer();
      }
      const { thread } = await client.call("thread.update", {
        id,
        unread: true,
      });
      return thread;
    },
    dispose() {
      cancelTimer();
      keepUnread = undefined;
      clearedFor = undefined;
      if (typeof told === "string") say(null);
      told = undefined;
      last = { visible };
    },
  };
}
