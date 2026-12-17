// Sending: the messages on their way (pending until the engine stores them), retrying a failed
// one, and a message the engine queued behind a running turn.

import type { Item, TurnOptions } from "../../../shared/sessions";
import type { SessionsClient } from "../client/types";
import { randomUuid } from "../id";
import { isActiveThreadState } from "../lib/threads";
import { errorText, type StateView } from "./run";
import type { PendingMessage, SendResult, SessionsState } from "./store";

export function removePendingEntry(
  pending: Record<string, PendingMessage[]>,
  threadId: string,
  clientMsgId: string,
): Record<string, PendingMessage[]> {
  const list = pending[threadId];
  if (!list || !list.some((p) => p.clientMsgId === clientMsgId)) return pending;
  const nextList = list.filter((p) => p.clientMsgId !== clientMsgId);
  const copy = { ...pending };
  if (nextList.length === 0) delete copy[threadId];
  else copy[threadId] = nextList;
  return copy;
}

export function reconcilePendingWithItems(
  pending: Record<string, PendingMessage[]>,
  threadId: string,
  items: readonly Item[],
): Record<string, PendingMessage[]> {
  const list = pending[threadId];
  if (!list || list.length === 0) return pending;
  const storedIds = new Set<string>();
  for (const item of items) {
    if (item.type === "user-message" && item.clientMsgId) {
      storedIds.add(item.clientMsgId);
    }
  }
  if (storedIds.size === 0) return pending;
  const nextList = list.filter((entry) => !storedIds.has(entry.clientMsgId));
  if (nextList.length === list.length) return pending;
  const copy = { ...pending };
  if (nextList.length === 0) delete copy[threadId];
  else copy[threadId] = nextList;
  return copy;
}

export function createSendController({
  client,
  view,
  setState,
  openThread,
}: {
  client: SessionsClient;
  view: StateView;
  setState: (next: SessionsState) => void;
  openThread: (id: string) => Promise<void>;
}) {
  async function performSend(
    entry: PendingMessage,
    trackedInPending: boolean,
  ): Promise<SendResult> {
    try {
      const res = await client.call("thread.send", {
        id: entry.threadId,
        clientMsgId: entry.clientMsgId,
        text: entry.text,
        ...(entry.attachments.length > 0
          ? { attachments: entry.attachments }
          : {}),
        ...(entry.options ? { options: entry.options } : {}),
      });

      if (res.queued) {
        const nextPending = trackedInPending
          ? removePendingEntry(
              view.state.pending,
              entry.threadId,
              entry.clientMsgId,
            )
          : view.state.pending;
        let nextOpen = view.state.openThread;
        if (nextOpen && nextOpen.id === entry.threadId) {
          const alreadyStored = nextOpen.items.some(
            (i) =>
              i.type === "user-message" && i.clientMsgId === res.message.id,
          );
          if (
            !alreadyStored &&
            !nextOpen.queued.some((m) => m.id === res.message.id)
          ) {
            nextOpen = {
              ...nextOpen,
              queued: [...nextOpen.queued, res.message],
            };
          }
        }
        if (
          nextPending !== view.state.pending ||
          nextOpen !== view.state.openThread
        ) {
          setState({
            ...view.state,
            pending: nextPending,
            openThread: nextOpen,
          });
        }
      }
      return { clientMsgId: entry.clientMsgId, ok: true, queued: res.queued };
    } catch (error) {
      const message = errorText(error);
      if (trackedInPending) {
        const list = view.state.pending[entry.threadId];
        if (list) {
          const idx = list.findIndex(
            (p) => p.clientMsgId === entry.clientMsgId,
          );
          if (idx >= 0) {
            const updated = [...list];
            updated[idx] = {
              ...updated[idx],
              status: "failed",
              error: message,
            };
            setState({
              ...view.state,
              pending: { ...view.state.pending, [entry.threadId]: updated },
            });
          }
        }
      }
      return { clientMsgId: entry.clientMsgId, ok: false, error: message };
    }
  }

  async function send(
    threadId: string,
    text: string,
    options?: TurnOptions,
    attachments: string[] = [],
  ): Promise<SendResult> {
    const clientMsgId = randomUuid();
    const entry: PendingMessage = {
      clientMsgId,
      threadId,
      text,
      attachments: [...attachments],
      ...(options ? { options } : {}),
      status: "sending",
    };
    const targetThread =
      view.state.openThread?.id === threadId
        ? (view.state.openThread.thread ??
          view.state.threads.find((t) => t.id === threadId))
        : view.state.threads.find((t) => t.id === threadId);
    if (
      view.state.openThread?.id === threadId &&
      view.state.openThread.moreAfter
    ) {
      // The message lands at the end: show the end, as a thread opened normally does.
      void openThread(threadId);
    }
    const trackPending =
      !targetThread || !isActiveThreadState(targetThread.state);
    if (trackPending) {
      const prev = view.state.pending[threadId] ?? [];
      setState({
        ...view.state,
        pending: { ...view.state.pending, [threadId]: [...prev, entry] },
      });
    }
    return performSend(entry, trackPending);
  }

  async function retrySend(
    threadId: string,
    clientMsgId: string,
  ): Promise<SendResult> {
    const list = view.state.pending[threadId];
    const idx = list?.findIndex((p) => p.clientMsgId === clientMsgId) ?? -1;
    if (!list || idx < 0) {
      return { clientMsgId, ok: false, error: "Pending message not found." };
    }
    const retrying: PendingMessage = {
      ...list[idx],
      status: "sending",
      error: undefined,
    };
    const updated = [...list];
    updated[idx] = retrying;
    setState({
      ...view.state,
      pending: { ...view.state.pending, [threadId]: updated },
    });
    return performSend(retrying, true);
  }

  function dismissPending(threadId: string, clientMsgId: string): void {
    const nextPending = removePendingEntry(
      view.state.pending,
      threadId,
      clientMsgId,
    );
    if (nextPending !== view.state.pending) {
      setState({ ...view.state, pending: nextPending });
    }
  }

  return { send, retrySend, dismissPending };
}
