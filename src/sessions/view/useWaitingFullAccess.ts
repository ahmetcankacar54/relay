import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { Message, Thread } from "../../../shared/sessions";
import type { T } from "@/data/i18n";
import type { SessionsStore } from "../store";
import {
  isWaitingFullAccessRefusal,
  quoteStart,
  waitingFullAccessMessage,
} from "../lib/full-access";

/**
 * A waiting message that asks for full access runs only after the owner confirms it again. This
 * says when that is the case for the open thread, keeps a send from starting it, and words the
 * engine's refusal in the page's language.
 */
export function useWaitingFullAccess({
  store,
  thread,
  queued,
  t,
  composerError,
  setComposerError,
}: {
  store: SessionsStore;
  thread: Thread | undefined;
  queued: readonly Message[];
  t: T;
  /** The line under the composer, cleared here once nothing waits with full access any more. */
  composerError?: string;
  setComposerError?: (error: string | undefined) => void;
}) {
  const waiting = useMemo(
    () => waitingFullAccessMessage(thread?.state, queued),
    [thread?.state, queued],
  );
  const blockedLine = t("sessions.fullAccessWaitingBlocked");
  const sendBlockedReason = useCallback(
    () => (waiting ? blockedLine : undefined),
    [waiting, blockedLine],
  );
  const threadId = thread?.id;
  // Words the engine's refusal in the page's language. The refusal means the page's queue was out
  // of date, so the open thread is read again: its row then shows the message the line is about.
  const describeError = useCallback(
    (message: string) => {
      if (!isWaitingFullAccessRefusal(message)) return message;
      if (threadId && store.getSnapshot().openThreadId === threadId) {
        void store.openThread(threadId).catch(() => {});
      }
      return blockedLine;
    },
    [blockedLine, store, threadId],
  );

  // The line says what to do about a waiting message; once it has run or was removed, it goes.
  const waitedRef = useRef(waiting);
  useEffect(() => {
    const waited = waitedRef.current;
    waitedRef.current = waiting;
    if (waited && !waiting && composerError === blockedLine) {
      setComposerError?.(undefined);
    }
  }, [waiting, composerError, blockedLine, setComposerError]);

  return { waiting, sendBlockedReason, describeError };
}

/**
 * Continue for the open thread: asks to confirm full access first when the message that runs
 * next asks for it (or when the engine said so on the last try), then resumes with `full`.
 */
export function useResumeConfirm({
  threadId,
  waiting,
  resume,
}: {
  threadId: string | undefined;
  waiting: Message | undefined;
  /** Resumes the open thread; gives the engine's error text when it refused. */
  resume: (full: boolean) => Promise<string | undefined>;
}) {
  const [confirmFor, setConfirmFor] = useState<string>();
  // The thread whose last Continue the engine refused because the next message asks for full
  // access while the page did not know it yet.
  const [engineAskedFor, setEngineAskedFor] = useState<string>();

  const onContinue = useCallback(() => {
    if (!threadId) return;
    if (waiting || engineAskedFor === threadId) {
      setConfirmFor(threadId);
      return;
    }
    void resume(false).then((error) => {
      if (error !== undefined && isWaitingFullAccessRefusal(error)) {
        setEngineAskedFor(threadId);
      }
    });
  }, [threadId, waiting, engineAskedFor, resume]);

  const onCancel = useCallback(() => setConfirmFor(undefined), []);

  const onConfirm = useCallback(() => {
    setConfirmFor(undefined);
    setEngineAskedFor(undefined);
    void resume(true);
  }, [resume]);

  return {
    open: threadId !== undefined && confirmFor === threadId,
    quote: waiting ? quoteStart(waiting.text) : undefined,
    onContinue,
    onCancel,
    onConfirm,
  };
}
