import { useMemo } from "react";
import type { Item, Thread } from "../../../shared/sessions";
import { threadHistory } from "../lib/history";
import type { OpenThreadState } from "../store";

/** What the open thread's items say: the loaded items and queue, the composer's history, the
 * approvals and questions that wait, and the owner's message of the last turn. */
export function useThreadItems({
  thread,
  threadId,
  openThread,
}: {
  thread: Thread | undefined;
  threadId: string | undefined;
  openThread: OpenThreadState | undefined;
}) {
  const items = useMemo(
    () => (threadId && openThread?.id === threadId ? openThread.items : []),
    [threadId, openThread],
  );
  const queued = useMemo(
    () => (threadId && openThread?.id === threadId ? openThread.queued : []),
    [threadId, openThread],
  );
  const history = useMemo(() => threadHistory(items), [items]);

  const waitingApprovals = useMemo(
    () =>
      items
        .filter(
          (item): item is Extract<Item, { type: "approval" }> =>
            item.type === "approval" && item.status === "in-progress",
        )
        .sort((a, b) => a.seq - b.seq || a.createdAt - b.createdAt),
    [items],
  );
  const waitingQuestions = useMemo(
    () =>
      items
        .filter(
          (item): item is Extract<Item, { type: "question" }> =>
            item.type === "question" && item.status === "in-progress",
        )
        .sort((a, b) => a.seq - b.seq || a.createdAt - b.createdAt),
    [items],
  );

  const lastTurnUserMessage = useMemo(() => {
    if (!thread) return undefined;
    for (let i = items.length - 1; i >= 0; i--) {
      const item = items[i];
      if (item.type === "user-message" && item.turn === thread.turn) {
        return item;
      }
    }
    for (let i = items.length - 1; i >= 0; i--) {
      const item = items[i];
      if (item.type === "user-message") {
        return item;
      }
    }
    return undefined;
  }, [items, thread]);

  return {
    items,
    queued,
    history,
    waitingApprovals,
    waitingQuestions,
    lastTurnUserMessage,
  };
}
