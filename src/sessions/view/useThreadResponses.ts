import { useCallback, useEffect, useRef, useState } from "react";
import type { ApprovalChoice, Item } from "../../../shared/sessions";
import type { T } from "@/data/i18n";
import type { SessionsStore } from "../store";

export interface UseThreadResponsesParams {
  store: SessionsStore;
  threadId: string | undefined;
  items: readonly Item[];
  t: T;
}

export function useThreadResponses({
  store,
  threadId,
  items,
  t,
}: UseThreadResponsesParams) {
  // Shared approval/question submission locks, quiet error lines, and drafts.
  const approvalInFlightRef = useRef(new Set<string>());
  const [approvalLockedIds, setApprovalLockedIds] = useState<
    Record<string, true>
  >({});
  const [approvalErrors, setApprovalErrors] = useState<Record<string, string>>(
    {},
  );
  const questionInFlightRef = useRef(new Set<string>());
  const [questionLockedIds, setQuestionLockedIds] = useState<
    Record<string, true>
  >({});
  const [questionErrors, setQuestionErrors] = useState<Record<string, string>>(
    {},
  );
  const [questionDrafts, setQuestionDrafts] = useState<Record<string, string>>(
    {},
  );

  // Release submission locks once the engine returns the updated item (status !== "in-progress").
  useEffect(() => {
    if (!threadId) return;
    const waitingKeys = new Set<string>();
    for (const item of items) {
      if (
        (item.type === "approval" || item.type === "question") &&
        item.status === "in-progress"
      ) {
        waitingKeys.add(`${threadId}:${item.id}`);
      }
    }
    const prefix = `${threadId}:`;
    for (const key of [...approvalInFlightRef.current]) {
      if (key.startsWith(prefix) && !waitingKeys.has(key)) {
        approvalInFlightRef.current.delete(key);
      }
    }
    for (const key of [...questionInFlightRef.current]) {
      if (key.startsWith(prefix) && !waitingKeys.has(key)) {
        questionInFlightRef.current.delete(key);
      }
    }
    setApprovalLockedIds((prev) => {
      let changed = false;
      const next: Record<string, true> = {};
      for (const [key, value] of Object.entries(prev)) {
        if (key.startsWith(prefix) && !waitingKeys.has(key)) {
          changed = true;
        } else {
          next[key] = value;
        }
      }
      return changed ? next : prev;
    });
    setQuestionLockedIds((prev) => {
      let changed = false;
      const next: Record<string, true> = {};
      for (const [key, value] of Object.entries(prev)) {
        if (key.startsWith(prefix) && !waitingKeys.has(key)) {
          changed = true;
        } else {
          next[key] = value;
        }
      }
      return changed ? next : prev;
    });
  }, [threadId, items]);

  const handleDecideApproval = useCallback(
    async (itemId: string, choice: ApprovalChoice) => {
      if (!threadId) return;
      const key = `${threadId}:${itemId}`;
      if (approvalInFlightRef.current.has(key)) return;
      approvalInFlightRef.current.add(key);
      setApprovalLockedIds((prev) =>
        prev[key] ? prev : { ...prev, [key]: true },
      );
      setApprovalErrors((prev) => {
        if (!(key in prev)) return prev;
        const next = { ...prev };
        delete next[key];
        return next;
      });
      try {
        await store.answerApproval(threadId, itemId, choice);
      } catch {
        approvalInFlightRef.current.delete(key);
        setApprovalLockedIds((prev) => {
          if (!(key in prev)) return prev;
          const next = { ...prev };
          delete next[key];
          return next;
        });
        setApprovalErrors((prev) => ({
          ...prev,
          [key]: t("sessions.answerFailed"),
        }));
      }
    },
    [store, threadId, t],
  );

  const handleAnswerQuestion = useCallback(
    async (itemId: string, answer: string) => {
      if (!threadId) return;
      const trimmed = answer.trim();
      if (!trimmed) return;
      const key = `${threadId}:${itemId}`;
      if (questionInFlightRef.current.has(key)) return;
      questionInFlightRef.current.add(key);
      setQuestionLockedIds((prev) =>
        prev[key] ? prev : { ...prev, [key]: true },
      );
      setQuestionErrors((prev) => {
        if (!(key in prev)) return prev;
        const next = { ...prev };
        delete next[key];
        return next;
      });
      try {
        await store.answerQuestion(threadId, itemId, trimmed);
        setQuestionDrafts((prev) => {
          if (!(key in prev)) return prev;
          const next = { ...prev };
          delete next[key];
          return next;
        });
      } catch {
        questionInFlightRef.current.delete(key);
        setQuestionLockedIds((prev) => {
          if (!(key in prev)) return prev;
          const next = { ...prev };
          delete next[key];
          return next;
        });
        setQuestionErrors((prev) => ({
          ...prev,
          [key]: t("sessions.answerFailed"),
        }));
      }
    },
    [store, threadId, t],
  );

  const handleQuestionDraftChange = useCallback(
    (itemId: string, nextValue: string) => {
      if (!threadId) return;
      const key = `${threadId}:${itemId}`;
      setQuestionDrafts((prev) => ({ ...prev, [key]: nextValue }));
    },
    [threadId],
  );

  return {
    approvalLockedIds,
    approvalErrors,
    questionLockedIds,
    questionErrors,
    questionDrafts,
    handleDecideApproval,
    handleAnswerQuestion,
    handleQuestionDraftChange,
  };
}

export type ThreadResponsesState = ReturnType<typeof useThreadResponses>;
