// The Changes panel beside a thread: what changed in its project folder since the last commit.

import { useEffect, useMemo, useRef, useState } from "react";
import { GitCommitHorizontal, RefreshCw, X } from "lucide-react";
import type { Changes, Item } from "../../../shared/sessions";
import { Button } from "@/components/ui/button";
import { Skeleton } from "@/components/ui/skeleton";
import { useI18n, type T } from "@/data/i18n";
import { cn } from "@/lib/utils";
import {
  MAX_THREAD_COMMENTS,
  clearCommentReveal,
  useCommentReveal,
  useThreadComments,
} from "../lib/comment-store";
import {
  anchoredComments,
  commentFiles,
  rangeText,
  type CommentFile,
} from "../lib/comments";
import { canOfferCommit } from "../lib/commit";
import { worktreeDeleted } from "../lib/worktree";
import { useSessions, useSessionsStore } from "../store";
import {
  RepositoryChanges,
  SessionEdits,
  type ChangesComments,
} from "./ChangesFiles";
import {
  CommentBox,
  saveEditedComment,
  saveNewComment,
  type BoxDraft,
  type CommentEditor,
  type PickSelection,
  type PickerActions,
} from "./CommentLines";
import { CommitDialog } from "./CommitDialog";
import { DetachedComments } from "./DetachedComments";

const NO_ITEMS: Item[] = [];
const NO_FILES: ReadonlyMap<string, CommentFile> = new Map();

/** The files of an answer that show their lines, by the path their comments are kept under. */
function shownFiles(
  result: Changes | undefined,
): ReadonlyMap<string, CommentFile> {
  return result?.repository && !result.hidden ? commentFiles(result) : NO_FILES;
}

/** Runs after the next frame, once what changed is drawn. */
function afterFrame(run: () => void): void {
  if (typeof requestAnimationFrame === "function") requestAnimationFrame(run);
  else setTimeout(run, 0);
}

/**
 * The panel's comments on lines: the thread's comments, what is picked, the text box, the comment
 * being reattached, and the requests from the composer's tray to show one.
 */
function usePanelComments(threadId: string, result: Changes | undefined) {
  const stored = useThreadComments(threadId);
  const comments = useMemo(
    () => anchoredComments(stored, result),
    [stored, result],
  );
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
  const draft = useRef<BoxDraft>({ current: "" }).current;
  const actions = useMemo<PickerActions>(
    () => ({ setSelection, setEditor, setReattach, draft }),
    [draft],
  );

  // A pick with no box open goes when its file's diff changes under it: its rows would name
  // other lines now.
  useEffect(() => {
    if (!selection || editor?.mode === "new") return;
    if (
      shownFiles(result).get(selection.fileKey)?.fingerprint !==
      selection.fingerprint
    )
      setSelection(undefined);
    // Only a new answer is checked.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [result]);

  // A comment whose box is open goes (its message was sent, or it was removed from the tray):
  // the text in the box waits as a new comment on its lines.
  useEffect(() => {
    if (editor?.mode !== "edit") return;
    if (comments.some((c) => c.id === editor.id)) return;
    setEditor({ mode: "new", lines: editor.lines });
  }, [comments, editor]);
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
    editor,
    endBox() {
      setEditor(undefined);
      setSelection(undefined);
    },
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

/**
 * The open box when the lines it belongs to are not drawn: a new comment's file left the diff,
 * or the comment being edited lost its lines. It stays at the top of the panel with its text.
 */
function AwayBox({
  threadId,
  editor,
  detachedIds,
  reattaching,
  result,
  draft,
  onDone,
  t,
}: {
  threadId: string;
  editor: CommentEditor | undefined;
  detachedIds: readonly string[];
  reattaching: boolean;
  result: Changes | undefined;
  draft: BoxDraft;
  onDone: () => void;
  t: T;
}) {
  const check = useMemo(
    () => (editor ? shownFiles(result) : NO_FILES),
    [editor, result],
  );
  if (!editor || reattaching) return null;
  const away =
    editor.mode === "new"
      ? !check.has(editor.lines.path)
      : detachedIds.includes(editor.id);
  if (!away) return null;
  const where = `${editor.lines.path}, ${rangeText(editor.lines, t)}`;
  return (
    <div
      data-slot="comment-away"
      className="min-w-0 rounded-sm border border-border"
    >
      <CommentBox
        key={editor.mode === "new" ? "new" : `edit-${editor.id}`}
        where={where}
        draft={draft}
        onSave={(text) => {
          const error =
            editor.mode === "new"
              ? saveNewComment(
                  threadId,
                  editor.lines,
                  text,
                  check,
                  t,
                  MAX_THREAD_COMMENTS,
                )
              : saveEditedComment(
                  threadId,
                  editor,
                  text,
                  check,
                  t,
                  MAX_THREAD_COMMENTS,
                );
          if (!error) onDone();
          return error;
        }}
        onCancel={onDone}
        t={t}
      />
    </div>
  );
}

/** Runs after the next frame, once what changed is drawn. */
function focusSoon(find: () => HTMLElement | null | undefined): void {
  afterFrame(() => find()?.focus?.());
}

/** "Committed 4f9c2e1 to main." until the owner dismisses it or opens another thread. */
function CommitNotice({
  committed,
  onDismiss,
  t,
}: {
  committed: { short: string; branch?: string };
  onDismiss: () => void;
  t: T;
}) {
  return (
    <div
      data-slot="commit-notice"
      className="flex min-w-0 items-center gap-2 rounded-sm border border-border bg-muted/50 px-2.5 py-1.5 text-xs text-foreground"
    >
      <GitCommitHorizontal
        aria-hidden="true"
        className="size-3.5 shrink-0 text-muted-foreground"
      />
      <p role="status" className="min-w-0 flex-1 break-words">
        {committed.branch !== undefined
          ? t("sessions.commit.done", {
              short: committed.short,
              branch: committed.branch,
            })
          : t("sessions.commit.doneDetached", { short: committed.short })}
      </p>
      <Button
        type="button"
        variant="ghost"
        size="icon-xs"
        aria-label={t("sessions.dismiss")}
        data-slot="commit-notice-dismiss"
        onClick={onDismiss}
      >
        <X aria-hidden="true" />
      </Button>
    </div>
  );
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
  isNarrow = false,
  onClose,
}: {
  threadId: string;
  isNarrow?: boolean;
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

  // A working copy Relay deleted has nothing left to show: never the last answer from before it.
  const copyDeleted = useSessions((s) =>
    worktreeDeleted(
      s.threads.find((candidate) => candidate.id === threadId) ??
        (s.openThread?.id === threadId ? s.openThread.thread : undefined),
    ),
  );
  // An answer from before a restore of the working copy is never shown as current: the panel
  // waits for the one after it.
  const result = entry?.stale ? undefined : entry?.result;
  const comments = usePanelComments(threadId, result);

  // A local commit (desktop only): the dialog, the palette's ask for it, and the line after it.
  const desktop = store.client.desktop === true;
  const committed = useSessions((s) =>
    s.committed?.threadId === threadId ? s.committed : undefined,
  );
  const commitAsk = useSessions((s) =>
    s.commitAsk?.threadId === threadId ? s.commitAsk : undefined,
  );
  const [committing, setCommitting] = useState(false);
  const panelRef = useRef<HTMLElement | null>(null);
  const askKey = commitAsk?.key;
  useEffect(() => {
    if (askKey === undefined) return;
    store.commitAsked(askKey);
    if (desktop && !copyDeleted) setCommitting(true);
    // Only a new ask is acted on.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [askKey]);
  const closeCommit = (made: boolean) => {
    setCommitting(false);
    if (made) {
      focusSoon(() =>
        panelRef.current?.querySelector<HTMLElement>(
          '[data-slot="commit-notice-dismiss"]',
        ),
      );
    }
  };

  const loading =
    !copyDeleted &&
    (!entry || entry.status === "idle" || entry.status === "loading");
  const failed = !copyDeleted && entry?.status === "failed";
  const refresh = () => {
    store.loadChanges(threadId).catch(() => {});
  };

  let body;
  if (copyDeleted) {
    body = (
      <p
        data-slot="changes-worktree-deleted"
        className="text-xs text-muted-foreground"
      >
        {t("sessions.engine.worktreeDeleted")}
      </p>
    );
  } else if (!result) {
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
      ref={panelRef}
      data-slot="changes-panel"
      data-density={isNarrow ? undefined : "reading"}
      aria-label={t("sessions.changes.title")}
      aria-busy={loading || undefined}
      className="flex h-full min-h-0 w-full min-w-0 flex-col bg-background"
    >
      <header className="flex h-13 shrink-0 items-center justify-between gap-2 border-b border-border px-4">
        <h2 className="truncate text-sm font-semibold text-foreground">
          {t("sessions.changes.title")}
        </h2>
        <div className="flex shrink-0 items-center gap-1">
          {desktop && !copyDeleted && canOfferCommit(result) && (
            <Button
              type="button"
              variant="outline"
              size="xs"
              data-slot="changes-commit"
              onClick={() => setCommitting(true)}
            >
              <GitCommitHorizontal aria-hidden="true" />
              {t("sessions.commit.open")}
            </Button>
          )}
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
          {committed && (
            <CommitNotice
              committed={committed}
              onDismiss={() => {
                store.dismissCommitted();
                // The line goes: the focus goes to Commit… or, with no file left, Refresh.
                focusSoon(
                  () =>
                    panelRef.current?.querySelector<HTMLElement>(
                      '[data-slot="changes-commit"]',
                    ) ??
                    panelRef.current?.querySelector<HTMLElement>(
                      '[data-slot="changes-refresh"]',
                    ),
                );
              }}
              t={t}
            />
          )}
          <AwayBox
            threadId={threadId}
            editor={comments.editor}
            detachedIds={comments.detached.map((c) => c.id)}
            reattaching={comments.reattachId !== undefined}
            result={result}
            draft={comments.forLines.actions.draft}
            onDone={comments.endBox}
            t={t}
          />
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
      {desktop && (
        <CommitDialog
          threadId={threadId}
          open={committing}
          onClose={closeCommit}
        />
      )}
    </section>
  );
}
