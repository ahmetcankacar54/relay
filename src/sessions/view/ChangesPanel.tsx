// The Changes panel beside a thread: what changed in its project folder since the last commit.

import { useEffect, useMemo, useRef, useState } from "react";
import { RefreshCw, X } from "lucide-react";
import type { Item } from "../../../shared/sessions";
import { Button } from "@/components/ui/button";
import { Skeleton } from "@/components/ui/skeleton";
import { useI18n } from "@/data/i18n";
import { cn } from "@/lib/utils";
import {
  MAX_THREAD_COMMENTS,
  clearCommentReveal,
  useCommentReveal,
  useThreadComments,
} from "../lib/comment-store";
import { useSessions, useSessionsStore } from "../store";
import {
  RepositoryChanges,
  SessionEdits,
  type ChangesComments,
} from "./ChangesFiles";
import type {
  CommentEditor,
  PickSelection,
  PickerActions,
} from "./CommentLines";
import { DetachedComments } from "./DetachedComments";

const NO_ITEMS: Item[] = [];

/** Runs after the next frame, once what changed is drawn. */
function afterFrame(run: () => void): void {
  if (typeof requestAnimationFrame === "function") requestAnimationFrame(run);
  else setTimeout(run, 0);
}

/**
 * The panel's comments on lines: the thread's comments, what is picked, the text box, the comment
 * being reattached, and the requests from the composer's tray to show one.
 */
function usePanelComments(threadId: string) {
  const comments = useThreadComments(threadId);
  const detached = useMemo(
    () => comments.filter((c) => c.detached),
    [comments],
  );
  const attached = useMemo(
    () => comments.filter((c) => !c.detached),
    [comments],
  );
  const [selection, setSelection] = useState<PickSelection>();
  const [editor, setEditor] = useState<CommentEditor>();
  const [reattachChosen, setReattach] = useState<string>();
  const draft = useRef("");
  const actions = useMemo<PickerActions>(
    () => ({ setSelection, setEditor, setReattach, draft }),
    [],
  );
  // Only a comment that still waits for its lines can take new ones.
  const reattachId =
    reattachChosen && detached.some((c) => c.id === reattachChosen)
      ? reattachChosen
      : undefined;
  const sectionRef = useRef<HTMLDivElement | null>(null);

  const focusDetached = (id: string) =>
    afterFrame(() => {
      const items = sectionRef.current?.querySelectorAll?.<HTMLElement>(
        '[data-slot="detached-comment"]',
      );
      const item = [...(items ?? [])].find(
        (el) => el.getAttribute("data-comment-id") === id,
      );
      item?.scrollIntoView?.({ block: "nearest" });
      item?.focus?.({ preventScroll: true });
    });

  const request = useCommentReveal(threadId);
  const requestKey = request?.key;
  useEffect(() => {
    if (!request?.reattach) return;
    clearCommentReveal(request.key);
    setReattach(request.commentId);
    setEditor(undefined);
    focusDetached(request.commentId);
    // Only a new request is acted on.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [requestKey]);

  const forLines: ChangesComments = {
    threadId,
    attached,
    selection,
    editor,
    reattachId,
    atCap: comments.length >= MAX_THREAD_COMMENTS,
    maxComments: MAX_THREAD_COMMENTS,
    actions,
    reveal:
      request && !request.reattach
        ? { commentId: request.commentId, key: request.key }
        : undefined,
    onRevealed: clearCommentReveal,
  };

  return {
    detached,
    reattachId,
    sectionRef,
    forLines,
    reattach(id: string) {
      setReattach(id);
      setEditor(undefined);
    },
    cancelReattach() {
      const id = reattachId;
      setReattach(undefined);
      setSelection(undefined);
      if (id) focusDetached(id);
    },
  };
}

function SkeletonRows() {
  return (
    <div data-slot="changes-loading" className="flex flex-col gap-2">
      <Skeleton className="h-5 w-3/4" />
      <Skeleton className="h-5 w-2/3" />
      <Skeleton className="h-5 w-1/2" />
    </div>
  );
}

export function ChangesPanel({
  threadId,
  onClose,
}: {
  threadId: string;
  onClose: () => void;
}) {
  const { t } = useI18n();
  const store = useSessionsStore();
  const entry = useSessions((s) => s.changes[threadId]);
  const items = useSessions((s) =>
    s.openThread?.id === threadId ? s.openThread.items : NO_ITEMS,
  );
  const projectPath = useSessions((s) => {
    const thread =
      s.threads.find((candidate) => candidate.id === threadId) ??
      (s.openThread?.id === threadId ? s.openThread.thread : undefined);
    return thread
      ? s.projects.find((project) => project.id === thread.projectId)?.path
      : undefined;
  });

  const comments = usePanelComments(threadId);

  const loading =
    !entry || entry.status === "idle" || entry.status === "loading";
  const failed = entry?.status === "failed";
  const result = entry?.result;
  const refresh = () => {
    store.loadChanges(threadId).catch(() => {});
  };

  let body;
  if (!result) {
    body = failed ? null : <SkeletonRows />;
  } else if (!result.repository) {
    body = (
      <div className="flex min-w-0 flex-col gap-3">
        <p
          data-slot="changes-not-repository"
          className="text-xs text-muted-foreground"
        >
          {t("sessions.changes.notRepository")}
        </p>
        <SessionEdits
          items={items}
          projectPath={projectPath}
          homeDir={store.client.homeDir}
        />
      </div>
    );
  } else if (result.hidden) {
    body = (
      <p data-slot="changes-hidden" className="text-xs text-muted-foreground">
        {t("sessions.changes.hidden")}
      </p>
    );
  } else {
    body = <RepositoryChanges changes={result} comments={comments.forLines} />;
  }

  return (
    <section
      data-slot="changes-panel"
      aria-label={t("sessions.changes.title")}
      aria-busy={loading || undefined}
      className="flex h-full min-h-0 w-full min-w-0 flex-col bg-background"
    >
      <header className="flex h-13 shrink-0 items-center justify-between gap-2 border-b border-border px-4">
        <h2 className="truncate text-sm font-semibold text-foreground">
          {t("sessions.changes.title")}
        </h2>
        <div className="flex shrink-0 items-center gap-1">
          <Button
            type="button"
            variant="ghost"
            size="icon-sm"
            aria-label={t("sessions.changes.refresh")}
            data-slot="changes-refresh"
            onClick={refresh}
          >
            <RefreshCw
              aria-hidden="true"
              className={cn("size-4", loading && "motion-safe:animate-spin")}
            />
          </Button>
          <Button
            type="button"
            variant="ghost"
            size="icon-sm"
            aria-label={t("sessions.changes.close")}
            data-slot="changes-close"
            onClick={onClose}
          >
            <X aria-hidden="true" className="size-4" />
          </Button>
        </div>
      </header>
      <div className="min-h-0 flex-1 overflow-x-hidden overflow-y-auto px-4 py-3">
        <div ref={comments.sectionRef} className="flex min-w-0 flex-col gap-3">
          <DetachedComments
            threadId={threadId}
            comments={comments.detached}
            reattachId={comments.reattachId}
            onReattach={comments.reattach}
            onCancelReattach={comments.cancelReattach}
          />
          {failed && (
            <p
              data-slot="changes-failed"
              className="flex flex-wrap items-center gap-2 text-xs text-muted-foreground"
            >
              <span>{t("sessions.changes.loadFailed")}</span>
              <Button
                type="button"
                variant="outline"
                size="xs"
                onClick={refresh}
              >
                {t("sessions.retry")}
              </Button>
            </p>
          )}
          {body}
        </div>
      </div>
    </section>
  );
}
