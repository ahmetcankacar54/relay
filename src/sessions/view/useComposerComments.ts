// The open thread's comments on lines, as the composer sees them: the tray's list and its
// actions, and what Send does with them (the block after the owner's text, the size check, and
// the question while some lost their lines).

import { useEffect, useMemo, useRef, useState } from "react";
import type { T } from "@/data/i18n";
import {
  removeComments,
  requestCommentReveal,
  useThreadComments,
} from "../lib/comment-store";
import {
  messageWithComments,
  sendLength,
  type DiffComment,
} from "../lib/comments";
import { MAX_DRAFT_CHARS } from "../lib/drafts";
import { wholeNumber } from "../lib/images";
import type { SessionsStore } from "../store";

/** What Send makes of the owner's text with the comments that wait. */
export type ComposedMessage =
  | { kind: "send"; text: string; ids: string[] }
  /** Over the message limit: nothing is sent, the sentence says so. */
  | { kind: "too-long"; error: string }
  /** Some comments lost their lines: the tray asks first, nothing is sent. */
  | { kind: "asked" };

/** The part of the comments the send action uses. */
export interface ThreadCommentsBridge {
  compose(body: string): ComposedMessage;
  /** The engine accepted the send that carried these comments: they go. */
  sent(ids: readonly string[]): void;
}

export function useComposerComments({
  store,
  threadId,
  t,
  language,
  send,
}: {
  store: SessionsStore;
  threadId: string | undefined;
  t: T;
  language: string;
  /** Sends the composer's message (as Send does). */
  send: () => void;
}) {
  const comments = useThreadComments(threadId);
  const [asking, setAsking] = useState(false);
  const asTheyWereRef = useRef(false);
  const detached = comments.filter((comment) => comment.detached).length;

  // The question goes once nothing lost its lines, and with the thread.
  useEffect(() => {
    if (detached === 0) setAsking(false);
  }, [detached]);
  useEffect(() => {
    setAsking(false);
    asTheyWereRef.current = false;
  }, [threadId]);

  const bridge = useMemo<ThreadCommentsBridge>(
    () => ({
      compose(body) {
        if (!threadId || comments.length === 0) {
          return { kind: "send", text: body, ids: [] };
        }
        const asTheyWere = asTheyWereRef.current;
        asTheyWereRef.current = false;
        if (!asTheyWere && comments.some((comment) => comment.detached)) {
          setAsking(true);
          return { kind: "asked" };
        }
        const text = messageWithComments(body, comments, t);
        const length = sendLength(text);
        if (length > MAX_DRAFT_CHARS) {
          return {
            kind: "too-long",
            error: t("sessions.comments.tooLong", {
              count: wholeNumber(length, language),
              max: wholeNumber(MAX_DRAFT_CHARS, language),
            }),
          };
        }
        return {
          kind: "send",
          text,
          ids: comments.map((comment) => comment.id),
        };
      },
      sent(ids) {
        if (threadId) removeComments(threadId, ids);
        setAsking(false);
      },
    }),
    [comments, threadId, t, language],
  );

  const show = (comment: DiffComment) => {
    if (!threadId) return;
    store.setChangesOpen(threadId, true);
    requestCommentReveal(threadId, comment.id, comment.detached === true);
  };

  return {
    comments,
    detached,
    asking,
    bridge,
    show,
    remove(id: string) {
      if (threadId) removeComments(threadId, [id]);
    },
    sendAsTheyWere() {
      asTheyWereRef.current = true;
      setAsking(false);
      send();
    },
  };
}

export type ComposerCommentsState = ReturnType<typeof useComposerComments>;
