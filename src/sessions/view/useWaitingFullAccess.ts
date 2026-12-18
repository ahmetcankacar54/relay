import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { Message, Thread } from "../../../shared/sessions";
import type { T } from "@/data/i18n";
import type { SessionsStore } from "../store";
import {
  isWaitingFullAccessRefusal,
  isWaitingMessageChangedRefusal,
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

/** What a confirmed full access starts: Continue now, or continuing when the limit renews. */
type ConfirmRun = "resume" | "continue-at";

/** The confirm on screen: the waiting message it shows, which its Confirm is for alone. */
interface ResumeConfirmState {
  threadId: string;
  run: ConfirmRun;
  message: Message;
  /** The waiting message changed after the confirm first showed one; this is the one now. */
  changed: boolean;
  /** Confirmed: the engine's answer is still to come (the confirm stays, its button off). */
  sending: boolean;
}

/**
 * Continue for the open thread: asks to confirm full access first when the message that runs
 * next asks for it, then resumes with `full` and that message's id; the confirm stays until the
 * engine answers. When it answers that the waiting message changed, the thread is read again and
 * the confirm shows the one that waits now (or, when none asks for full access any more, it
 * closes and the page says the message changed). While the confirm is open it follows the queue
 * the same way. "Continue when it renews" asks the same confirm for the message that would run
 * then, and schedules with `full` and its id.
 */
export function useResumeConfirm({
  store,
  threadId,
  waiting,
  resume,
  continueAt,
  reportError,
}: {
  store: SessionsStore;
  threadId: string | undefined;
  waiting: Message | undefined;
  /** Resumes the open thread; gives the engine's error text when it refused. */
  resume: (full: boolean, messageId?: string) => Promise<string | undefined>;
  /** Has the open thread continue when its limit renews; gives the engine's error text when it
   * refused. */
  continueAt?: (
    full: boolean,
    messageId?: string,
  ) => Promise<string | undefined>;
  /** Shows a refusal on the page (the confirm closed with nothing to confirm). */
  reportError: (error: string, threadId: string, run: ConfirmRun) => void;
}) {
  const [confirm, setConfirm] = useState<ResumeConfirmState>();
  // A confirm the engine refused because its message changed, once the thread was read again.
  const [refused, setRefused] = useState<{
    threadId: string;
    run: ConfirmRun;
    error: string;
  }>();
  /** Counts confirms and cancels: the answer to one the owner since cancelled changes nothing. */
  const attemptRef = useRef(0);

  const ask = useCallback(
    (run: ConfirmRun) => {
      const start = run === "resume" ? resume : continueAt;
      if (!threadId || !start) return;
      if (waiting) {
        attemptRef.current += 1;
        setConfirm({
          threadId,
          run,
          message: waiting,
          changed: false,
          sending: false,
        });
        return;
      }
      // A refusal because a message the page did not know asks for full access reads the thread
      // again (`describeError`): its row then shows it, and the next Continue asks to confirm it.
      void start(false);
    },
    [threadId, waiting, resume, continueAt],
  );
  const onContinue = useCallback(() => ask("resume"), [ask]);
  const onContinueAt = useCallback(() => ask("continue-at"), [ask]);

  const onCancel = useCallback(() => {
    attemptRef.current += 1;
    setConfirm(undefined);
  }, []);

  const onConfirm = useCallback(() => {
    const shown = confirm;
    if (!shown || shown.sending) return;
    const start = shown.run === "resume" ? resume : continueAt;
    if (!start) return;
    const attempt = ++attemptRef.current;
    const current = () => attemptRef.current === attempt;
    setConfirm({ ...shown, sending: true });
    void start(true, shown.message.id).then(async (error) => {
      if (error === undefined || !isWaitingMessageChangedRefusal(error)) {
        // It runs (or is scheduled), or the page says why it does not.
        if (current()) setConfirm(undefined);
        return;
      }
      if (store.getSnapshot().openThreadId === shown.threadId) {
        await store.openThread(shown.threadId).catch(() => {});
      }
      if (current()) {
        setRefused({ threadId: shown.threadId, run: shown.run, error });
      }
    });
  }, [confirm, resume, continueAt, store]);

  // After the refusal and the read: the confirm shows the message that waits now.
  useEffect(() => {
    if (!refused) return;
    setRefused(undefined);
    if (refused.threadId !== threadId) return;
    if (waiting) {
      setConfirm({
        threadId: refused.threadId,
        run: refused.run,
        message: waiting,
        changed: true,
        sending: false,
      });
    } else {
      setConfirm(undefined);
      reportError(refused.error, refused.threadId, refused.run);
    }
  }, [refused, threadId, waiting, reportError]);

  // While it is open, the confirm shows the message that waits: another one in its place is
  // shown as changed; none (it ran, or was removed) closes it.
  useEffect(() => {
    if (!confirm || confirm.threadId !== threadId) return;
    if (waiting?.id === confirm.message.id) return;
    setConfirm(
      waiting
        ? {
            threadId: confirm.threadId,
            run: confirm.run,
            message: waiting,
            changed: true,
            sending: false,
          }
        : undefined,
    );
  }, [confirm, threadId, waiting]);

  const open = threadId !== undefined && confirm?.threadId === threadId;
  return {
    open,
    quote: open && confirm ? quoteStart(confirm.message.text) : undefined,
    /** The id of the message the confirm is for. */
    messageId: open ? confirm?.message.id : undefined,
    changed: open && confirm ? confirm.changed : false,
    /** Confirmed, the engine's answer still to come. */
    sending: open && confirm ? confirm.sending : false,
    onContinue,
    onContinueAt,
    onCancel,
    onConfirm,
  };
}
