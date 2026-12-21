// The open thread's comments on lines, as the composer sees them: the tray's list and its
// actions, and what Send does with them (the thread's changes read once more and every comment
// checked against them, the block after the owner's text, the size check, and the question
// while some lost their lines).

import { useEffect, useMemo, useRef, useState } from "react";
import type { T } from "@/data/i18n";
import {
  removeComments,
  removeSentComments,
  requestCommentReveal,
  threadComments,
  useThreadComments,
} from "../lib/comment-store";
import {
  anchoredComments,
  messageWithComments,
  sendLength,
  type DiffComment,
} from "../lib/comments";
import { MAX_DRAFT_CHARS } from "../lib/drafts";
import { wholeNumber } from "../lib/images";
import { useSessions, type SessionsStore } from "../store";

/** What Send makes of the owner's text with the comments that wait. */
export type ComposedMessage =
  /** `sent`: the comments as the message carries them. */
  | { kind: "send"; text: string; sent: readonly DiffComment[] }
  /** Over the message limit: nothing is sent, the sentence says so. */
  | { kind: "too-long"; error: string }
  /** Some comments lost their lines: the tray asks first, nothing is sent. */
  | { kind: "asked" };

/** The part of the comments the send action uses. */
export interface ThreadCommentsBridge {
  /**
   * The message Send makes. While comments wait, the thread's changes are read once more (even
   * with the Changes panel closed) and every comment is checked against them first; when that
   * read fails, the comments go with their lines as they are.
   */
  compose(body: string): Promise<ComposedMessage>;
  /** The engine accepted the send that carried these comments: each goes that was not edited
   * since (an edited one stays, with its new text, for the next message). */
  sent(comments: readonly DiffComment[]): void;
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
  const stored = useThreadComments(threadId);
  const changes = useSessions((s) =>
    threadId ? s.changes[threadId]?.result : undefined,
  );
  const comments = useMemo(
    () => anchoredComments(stored, changes),
    [stored, changes],
  );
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

  const waiting = comments.length > 0;
  const bridge = useMemo<ThreadCommentsBridge>(
    () => ({
      async compose(body) {
        if (!threadId || !waiting) {
          return { kind: "send", text: body, sent: [] };
        }
        const asTheyWere = asTheyWereRef.current;
        asTheyWereRef.current = false;
        // The diff may have changed since it was last read (the panel may be closed): read it
        // again, which checks every comment against it. A failed read leaves them as they are.
        try {
          await store.loadChanges(threadId);
        } catch {
          // Sent with the anchors as they are.
        }
        const comments = anchoredComments(
          threadComments(threadId),
          store.getSnapshot().changes[threadId]?.result,
        );
        if (comments.length === 0)
          return { kind: "send", text: body, sent: [] };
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
        return { kind: "send", text, sent: comments };
      },
      sent(sent) {
        if (threadId) removeSentComments(threadId, sent);
        setAsking(false);
      },
    }),
    [waiting, threadId, t, language, store],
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
