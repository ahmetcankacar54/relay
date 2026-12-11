// A running thread and its queue: Stop, Resume (with full access confirmed again when the
// waiting message asks for it) and taking a waiting message off the queue.

import { useCallback, useEffect, useState, type RefObject } from "react";
import { isWaitingMessageChangedRefusal } from "../lib/full-access";
import type { SessionsStore } from "../store";
import { errorText } from "./useSendActions";
import type { ThreadActionKind } from "./useThreadActions";

export function useRunActions({
  store,
  threadId,
  stopActionRef,
  reportActionError,
  clearActionErrorFor,
}: {
  store: SessionsStore;
  threadId: string | undefined;
  stopActionRef?: RefObject<(() => void) | null>;
  reportActionError: (
    action: ThreadActionKind,
    error: unknown,
    forThreadId?: string,
  ) => void;
  clearActionErrorFor: (action: ThreadActionKind) => void;
}) {
  // Dock action flags.
  const [removingQueuedIds, setRemovingQueuedIds] = useState<
    Record<string, true>
  >({});
  const [resuming, setResuming] = useState(false);

  const handleRemoveQueued = useCallback(
    async (messageId: string) => {
      if (!threadId) return;
      const targetThreadId = threadId;
      setRemovingQueuedIds((prev) =>
        prev[messageId] ? prev : { ...prev, [messageId]: true },
      );
      try {
        await store.removeQueued(targetThreadId, messageId);
        clearActionErrorFor("remove-queued");
      } catch (error) {
        reportActionError("remove-queued", error, targetThreadId);
      } finally {
        setRemovingQueuedIds((prev) => {
          if (!(messageId in prev)) return prev;
          const next = { ...prev };
          delete next[messageId];
          return next;
        });
      }
    },
    [store, threadId, clearActionErrorFor, reportActionError],
  );

  const handleStop = useCallback(async () => {
    if (!threadId) return;
    const targetThreadId = threadId;
    try {
      await store.stop(targetThreadId);
      clearActionErrorFor("stop");
    } catch (error) {
      reportActionError("stop", error, targetThreadId);
    }
  }, [store, threadId, clearActionErrorFor, reportActionError]);

  useEffect(() => {
    if (!stopActionRef) return;
    stopActionRef.current = () => {
      void handleStop();
    };
    return () => {
      stopActionRef.current = null;
    };
  }, [stopActionRef, handleStop]);

  /**
   * `full`: the owner confirmed full access again for the waiting message `messageId`. Gives the
   * engine's error text when it refused. A refusal because that message changed is left to the
   * confirm, which shows the new one; any other is shown on the page.
   */
  async function handleResume(
    full = false,
    messageId?: string,
  ): Promise<string | undefined> {
    if (!threadId || resuming) return undefined;
    const targetThreadId = threadId;
    setResuming(true);
    try {
      await store.resume(targetThreadId, full ? { full: true, messageId } : {});
      clearActionErrorFor("resume");
      return undefined;
    } catch (error) {
      const text = errorText(error);
      if (!(full && isWaitingMessageChangedRefusal(text))) {
        reportActionError("resume", error, targetThreadId);
      }
      return text;
    } finally {
      setResuming(false);
    }
  }

  return {
    removingQueuedIds,
    resuming,
    handleRemoveQueued,
    handleStop,
    handleResume,
  };
}
