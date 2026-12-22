// The open thread: opening it (with the envelopes that arrived while it loaded), closing it,
// loading earlier and later items, and dropping it when the thread is removed.

import type { Cursor } from "../../../shared/sessions";
import { SessionsError, type SessionsClient } from "../client/types";
import { deleteThreadComments } from "../lib/comment-store";
import { deleteDraft, threadDraftKey } from "../lib/drafts";
import { clearLastThreadId, loadLastThreadId } from "../lib/last-thread";
import { withoutThreadChanges, type ChangesController } from "./changes";
import {
  applyOpenOp,
  classifyEnvelope,
  noteNotPassedOn,
  notPassedOnKey,
  upsertById,
} from "./envelopes";
import type { ImageCache } from "./images";
import { reconcilePendingWithItems } from "./pending";
import { errorText, type StateView, type StoreRun } from "./run";
import { withoutSearchThread } from "./search";
import type { OpenThreadState, SessionsState } from "./store";

export type ClearThreadState = (
  current: SessionsState,
  id: string,
  cursor?: Cursor,
) => SessionsState;

/**
 * What the store does when a thread is removed: its draft, comments on lines, changes, pending
 * messages and the answers it knows were not passed on go, and it leaves the search results.
 */
export function createThreadClearer({
  changes,
  images,
  run,
}: {
  changes: ChangesController;
  images: ImageCache;
  run: StoreRun;
}): ClearThreadState {
  return function clearThreadState(
    current: SessionsState,
    id: string,
    cursor?: Cursor,
  ): SessionsState {
    deleteDraft(threadDraftKey(id));
    deleteThreadComments(id);
    if (loadLastThreadId() === id) clearLastThreadId();
    changes.forget(id);
    current = withoutThreadChanges(current, id);
    const threads = current.threads.filter((t) => t.id !== id);
    const removingOpen =
      current.openThreadId === id || current.openThread?.id === id;
    if (removingOpen) {
      run.openGen += 1;
      run.openInFlight = false;
      run.openBuffer = [];
      images.clear();
    }
    let pending = current.pending;
    if (pending[id]) {
      pending = { ...pending };
      delete pending[id];
    }
    const prefix = notPassedOnKey(id, "");
    const notPassedOn = Object.keys(current.notPassedOn).some((key) =>
      key.startsWith(prefix),
    )
      ? Object.fromEntries(
          Object.entries(current.notPassedOn).filter(
            ([key]) => !key.startsWith(prefix),
          ),
        )
      : current.notPassedOn;
    return {
      ...current,
      ...(cursor ? { cursor } : {}),
      threads,
      pending,
      notPassedOn,
      search: withoutSearchThread(current.search, id),
      ...(removingOpen
        ? { openThreadId: undefined, openThread: undefined }
        : {}),
    };
  };
}

export function createOpenController({
  client,
  view,
  setState,
  run,
  changes,
  images,
  resync,
  clearThreadState,
}: {
  client: SessionsClient;
  view: StateView;
  setState: (next: SessionsState) => void;
  run: StoreRun;
  changes: ChangesController;
  images: ImageCache;
  resync: () => Promise<void>;
  clearThreadState: ClearThreadState;
}) {
  async function openThread(id: string, around?: string): Promise<void> {
    const gen = ++run.openGen;
    run.openInFlight = true;
    run.openBuffer = [];

    const existing =
      view.state.openThread?.id === id ? view.state.openThread : undefined;
    if (view.state.openThreadId !== id) images.clear();
    setState({
      ...view.state,
      openThreadId: id,
      openThread: existing
        ? { ...existing, loading: true, error: undefined }
        : undefined,
    });
    changes.threadOpened(id);

    try {
      const res = await client
        .call("thread.open", around ? { id, around } : { id })
        .catch((error: unknown) => {
          // An engine from before B6a refuses `around`, as it does an item it no longer has: the
          // newest page then, and the caller pages back to the item.
          if (
            around &&
            error instanceof SessionsError &&
            error.code === "invalid"
          ) {
            return client.call("thread.open", { id });
          }
          throw error;
        });
      if (gen !== run.openGen || !run.started) return;

      run.openInFlight = false;
      const buffered = run.openBuffer;
      run.openBuffer = [];

      if (view.state.cursor && res.cursor.epoch !== view.state.cursor.epoch) {
        await resync();
        return;
      }

      let open: OpenThreadState = {
        id,
        thread: res.thread,
        items: res.items,
        queued: res.queued,
        more: res.more,
        moreAfter: res.moreAfter === true,
        cursor: res.cursor,
        loading: false,
        loadingMore: false,
      };

      let needResync = false;
      let notPassedOn = view.state.notPassedOn;
      for (const env of buffered) {
        const action = classifyEnvelope(open.cursor, env);
        if (action === "resync") {
          needResync = true;
          break;
        }
        if (action === "apply") {
          if (env.op === "thread-remove" && env.id === id) {
            setState(clearThreadState(view.state, id));
            return;
          }
          notPassedOn = noteNotPassedOn(notPassedOn, open, env);
          open = applyOpenOp(open, env);
        }
      }

      let threads = view.state.threads;
      if (
        !view.state.cursor ||
        res.cursor.seq >= view.state.cursor.seq ||
        !threads.some((t) => t.id === res.thread.id)
      ) {
        const visible = view.state.includeArchived || !res.thread.archived;
        if (visible) threads = upsertById(threads, res.thread);
      }

      const pending = reconcilePendingWithItems(
        view.state.pending,
        id,
        open.items,
      );
      setState({
        ...view.state,
        threads,
        openThreadId: id,
        openThread: open,
        pending,
        notPassedOn,
      });

      if (needResync) {
        await resync();
      }
    } catch (error) {
      if (gen !== run.openGen || !run.started) return;
      run.openInFlight = false;
      run.openBuffer = [];
      if (error instanceof SessionsError && error.code === "not-found") {
        setState(clearThreadState(view.state, id));
        return;
      }
      setState({
        ...view.state,
        openThreadId: id,
        openThread:
          view.state.openThread?.id === id
            ? {
                ...view.state.openThread,
                loading: false,
                error: errorText(error),
              }
            : {
                id,
                items: [],
                queued: [],
                more: false,
                cursor: view.state.cursor ?? { epoch: "", seq: 0 },
                loading: false,
                loadingMore: false,
                error: errorText(error),
              },
      });
    }
  }

  function closeThread(): void {
    run.openGen += 1;
    run.openInFlight = false;
    run.openBuffer = [];
    if (
      view.state.openThreadId === undefined &&
      view.state.openThread === undefined
    ) {
      return;
    }
    images.clear();
    setState({ ...view.state, openThreadId: undefined, openThread: undefined });
  }

  async function loadEarlier(): Promise<void> {
    const open = view.state.openThread;
    if (!open || !open.more || open.loadingMore || open.items.length === 0) {
      return;
    }
    const threadId = open.id;
    const before = open.items[0].seq;
    const gen = run.openGen;

    setState({
      ...view.state,
      openThread: { ...open, loadingMore: true, error: undefined },
    });

    try {
      const res = await client.call("thread.open", { id: threadId, before });
      if (gen !== run.openGen || view.state.openThread?.id !== threadId) return;

      const current = view.state.openThread;
      const seen = new Set(current.items.map((i) => i.id));
      const older = res.items.filter((i) => !seen.has(i.id));
      setState({
        ...view.state,
        openThread: {
          ...current,
          items: [...older, ...current.items],
          more: res.more,
          loadingMore: false,
        },
      });
    } catch (error) {
      if (gen !== run.openGen || view.state.openThread?.id !== threadId) return;
      setState({
        ...view.state,
        openThread: {
          ...view.state.openThread,
          loadingMore: false,
          error: errorText(error),
        },
      });
    }
  }

  async function loadLater(): Promise<void> {
    const open = view.state.openThread;
    if (
      !open ||
      !open.moreAfter ||
      open.loadingLater ||
      open.items.length === 0
    ) {
      return;
    }
    const threadId = open.id;
    const after = open.items[open.items.length - 1].seq;
    const gen = run.openGen;

    setState({
      ...view.state,
      openThread: { ...open, loadingLater: true, error: undefined },
    });

    try {
      const res = await client.call("thread.open", { id: threadId, after });
      if (gen !== run.openGen || view.state.openThread?.id !== threadId) return;

      const current = view.state.openThread;
      const seen = new Set(current.items.map((i) => i.id));
      const newer = res.items.filter((i) => !seen.has(i.id));
      setState({
        ...view.state,
        openThread: {
          ...current,
          items: [...current.items, ...newer],
          moreAfter: res.moreAfter === true,
          loadingLater: false,
        },
      });
    } catch (error) {
      if (gen !== run.openGen || view.state.openThread?.id !== threadId) return;
      setState({
        ...view.state,
        openThread: {
          ...view.state.openThread,
          loadingLater: false,
          error: errorText(error),
        },
      });
    }
  }

  return { openThread, closeThread, loadEarlier, loadLater };
}
