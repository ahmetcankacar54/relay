import {
  useCallback,
  useEffect,
  useRef,
  useState,
  type RefObject,
} from "react";
import type { Thread } from "../../../shared/sessions";
import { SidebarIcon } from "@/components/icons";
import { Button } from "@/components/ui/button";
import { Skeleton } from "@/components/ui/skeleton";
import { useI18n } from "@/data/i18n";
import { newSessionDraftKey, threadDraftKey } from "../lib/drafts";
import { focusIsLost } from "../lib/focus";
import { isActiveThreadState } from "../lib/threads";
import { canUndoFromHere } from "../lib/restore";
import { reverseTurn, turnEdits } from "../lib/reverse-patch";
import { liveWorktree } from "../lib/worktree";
import { useMediaQuery } from "../lib/use-media-query";
import { useSessions, useSessionsStore, type PendingMessage } from "../store";
import { FullAccessDialog } from "./AccessPicker";
import type { ComposerAttach } from "./Composer";
import { CommentTray } from "./CommentTray";
import { ComposerDock } from "./ComposerDock";
import { ComposerImageLines, ComposerImageRow } from "./ComposerImages";
import { DeleteWorktreeDialog } from "./DeleteWorktreeDialog";
import { NewSessionView } from "./NewSessionView";
import { RemoveThreadDialog } from "./RemoveThreadDialog";
import { RestoreDialog, type RestoreTarget } from "./RestoreDialog";
import { RestoreNotice } from "./RestoreParts";
import {
  ReversePatchDialog,
  type ReversePatchTarget,
} from "./ReversePatchDialog";
import { ThreadComposer } from "./ThreadComposer";
import { OpenLinkDialog } from "./ThreadDialogs";
import { ThreadHeader } from "./ThreadHeader";
import { Timeline } from "./Timeline";
import { useComposerComments } from "./useComposerComments";
import { useComposerOptions } from "./useComposerOptions";
import { useComposerImages } from "./useComposerImages";
import { useRenameInPlace } from "./useRenameInPlace";
import { useThreadActions } from "./useThreadActions";
import { useThreadDraft } from "./useThreadDraft";
import { useThreadItems } from "./useThreadItems";
import { useThreadResponses } from "./useThreadResponses";
import { useThreadScroll } from "./useThreadScroll";
import { useThreadStatus } from "./useThreadStatus";
import { useNewSessionWorktree } from "./useNewSessionWorktree";
import { useResumeConfirm, useWaitingFullAccess } from "./useWaitingFullAccess";

const EMPTY_PENDING: PendingMessage[] = [];

export interface ThreadViewProps {
  showListButton?: boolean;
  onOpenList?: () => void;
  initialProjectId?: string;
  newSessionRequestKey?: number;
  composerRef?: RefObject<HTMLTextAreaElement | null>;
  submitActionRef?: RefObject<(() => void) | null>;
  stopActionRef?: RefObject<(() => void) | null>;
  /** Rename asked for from the thread list (its menu, or F2 on a row): the title becomes a field
   * once that thread is the open one; `returnFocus` runs when the field closes. */
  renameRequest?: RenameRequest;
}

export interface RenameRequest {
  threadId: string;
  key: number;
  returnFocus?: () => void;
}

export function ThreadView({
  showListButton = false,
  onOpenList,
  initialProjectId,
  newSessionRequestKey,
  composerRef,
  submitActionRef,
  stopActionRef,
  renameRequest,
}: ThreadViewProps = {}) {
  const { t, language } = useI18n();
  const store = useSessionsStore();
  const ready = useSessions((s) => s.ready);
  const openThreadId = useSessions((s) => s.openThreadId);
  const openThread = useSessions((s) => s.openThread);
  const threads = useSessions((s) => s.threads);
  const projects = useSessions((s) => s.projects);
  const agents = useSessions((s) => s.agents);
  const models = useSessions((s) => s.models);
  const accounts = useSessions((s) => s.accounts);
  const pending = useSessions((s) =>
    s.openThreadId
      ? (s.pending[s.openThreadId] ?? EMPTY_PENDING)
      : EMPTY_PENDING,
  );

  const isNarrow = useMediaQuery("(max-width: 719px)");

  // Fall back to `openThread.thread` so archiving the open thread when archived threads are hidden
  // never leaves the header blank.
  const thread: Thread | undefined = openThreadId
    ? (threads.find((candidate) => candidate.id === openThreadId) ??
      (openThread?.id === openThreadId ? openThread.thread : undefined))
    : undefined;
  const project = thread
    ? projects.find((candidate) => candidate.id === thread.projectId)
    : undefined;

  // New-session picker state (with per-project remembered defaults, never restoring "full").
  const [selectedProjectId, setSelectedProjectId] = useState(
    initialProjectId ?? "",
  );
  const effectiveProjectId =
    projects.find((p) => p.id === selectedProjectId)?.id ??
    projects.find((p) => !p.missing)?.id ??
    projects[0]?.id ??
    "";
  const draftKey = openThreadId
    ? threadDraftKey(openThreadId)
    : effectiveProjectId
      ? newSessionDraftKey(effectiveProjectId)
      : undefined;

  const internalComposerRef = useRef<HTMLTextAreaElement | null>(null);
  const activeComposerRef = composerRef ?? internalComposerRef;
  /** Where focus goes after the Full access confirm when Continue is gone (it ran). */
  const composerElement = useCallback(
    () => activeComposerRef.current,
    [activeComposerRef],
  );

  const draftState = useThreadDraft({
    draftKey,
    thread,
    activeComposerRef,
  });

  const [pendingLink, setPendingLink] = useState<string | null>(null);

  useEffect(() => {
    if (initialProjectId) {
      setSelectedProjectId(initialProjectId);
    }
  }, [initialProjectId, newSessionRequestKey]);

  const liveAnnouncement = useThreadStatus({ store, thread, t });

  const composerOptions = useComposerOptions({
    store,
    openThreadId,
    thread,
    effectiveProjectId,
    agents,
    models,
    accounts,
  });

  // "Separate working copy" of the new session view (desktop only).
  const newWorktree = useNewSessionWorktree({
    store,
    projectId: effectiveProjectId,
    active: !openThreadId,
  });

  const threadId = thread?.id;
  const {
    items,
    queued,
    history,
    waitingApprovals,
    waitingQuestions,
    lastTurnUserMessage,
  } = useThreadItems({ thread, threadId, openThread });

  const running = thread ? isActiveThreadState(thread.state) : false;
  const showWorkingRow =
    thread?.state === "running" || thread?.state === "queued";
  const hasWaitingApproval = waitingApprovals.length > 0;

  const responses = useThreadResponses({ store, threadId, items, t });

  const scroll = useThreadScroll({
    store,
    threadId,
    threadState: thread?.state,
    items,
    pending,
    queued,
  });

  const waitingFull = useWaitingFullAccess({
    store,
    thread,
    queued,
    t,
    composerError: draftState.composerError,
    setComposerError: draftState.setComposerError,
  });

  const composerImages = useComposerImages({
    store,
    threadId: openThreadId,
    capabilities: openThreadId
      ? agents.find((info) => info.agent === thread?.agent)?.capabilities
      : composerOptions.chosenAgentInfo?.capabilities,
    t,
    language,
    describeError: waitingFull.describeError,
  });
  const attach: ComposerAttach = {
    enabled: composerImages.enabled,
    dragging: composerImages.dragging,
    count: composerImages.count,
    waitReason: composerImages.waitReason,
    onFiles: composerImages.addFiles,
    onPaste: composerImages.handlePaste,
    above: (
      <ComposerImageRow
        images={composerImages.images}
        onRemove={composerImages.remove}
        t={t}
      />
    ),
    below: (
      <ComposerImageLines
        images={composerImages.images}
        notice={composerImages.notice}
        t={t}
      />
    ),
  };

  // The comments on lines of the Changes that go with the next message; "Send them as they
  // were" sends as Send does (the action is made below, so it is reached through a ref).
  const sendOpenThreadRef = useRef<(() => void) | null>(null);
  const sendFromTray = useCallback(() => sendOpenThreadRef.current?.(), []);
  const composerComments = useComposerComments({
    store,
    threadId: openThreadId,
    t,
    language,
    send: sendFromTray,
  });

  const actions = useThreadActions({
    store,
    threadId,
    thread,
    running,
    effectiveProjectId,
    setSelectedProjectId,
    lastTurnUserMessage,
    submitActionRef,
    stopActionRef,
    draftState,
    composerOptions,
    sendBlockedReason: waitingFull.sendBlockedReason,
    describeError: waitingFull.describeError,
    images: composerImages.bridge,
    comments: composerComments.bridge,
    worktree: newWorktree,
  });
  const handleSendOpenThread = actions.handleSendOpenThread;
  useEffect(() => {
    sendOpenThreadRef.current = () => void handleSendOpenThread();
  }, [handleSendOpenThread]);

  const reportActionError = actions.reportActionError;
  const reportResumeError = useCallback(
    (error: string, forThreadId: string, run: "resume" | "continue-at") =>
      reportActionError(run, new Error(error), forThreadId),
    [reportActionError],
  );
  const resumeConfirm = useResumeConfirm({
    store,
    threadId,
    waiting: waitingFull.waiting,
    resume: actions.handleResume,
    continueAt: actions.handleContinueAt,
    reportError: reportResumeError,
  });

  const rename = useRenameInPlace({
    store,
    thread,
    t,
    onError: (error, id) => actions.reportActionError("rename", error, id),
  });
  const [removing, setRemoving] = useState<Thread>();
  useEffect(() => setRemoving(undefined), [threadId]);
  const [deletingWorktree, setDeletingWorktree] = useState<Thread>();
  useEffect(() => setDeletingWorktree(undefined), [threadId]);
  // Undoing turns (R4g): the working copy put back as it was before a turn, or the last restore
  // undone; and the reverse patch of a turn of a thread in its project's own folder.
  const [restoring, setRestoring] = useState<RestoreTarget>();
  useEffect(() => setRestoring(undefined), [threadId]);
  const [reversing, setReversing] = useState<ReversePatchTarget>();
  useEffect(() => setReversing(undefined), [threadId]);

  // A rename asked for from the list starts once its thread is the open one.
  const handledRenameRef = useRef<number | undefined>(undefined);
  const startRename = rename.start;
  useEffect(() => {
    if (
      !renameRequest ||
      handledRenameRef.current === renameRequest.key ||
      threadId !== renameRequest.threadId
    ) {
      return;
    }
    handledRenameRef.current = renameRequest.key;
    startRename(renameRequest.returnFocus);
  }, [renameRequest, threadId, startRename]);

  const canOpenLinks = Boolean(store.client.openExternal);
  const handleRequestOpenLink = useCallback((url: string) => {
    setPendingLink(url);
  }, []);
  const onOpenLink = canOpenLinks ? handleRequestOpenLink : undefined;

  // A sub-session from its line, or the session it came from out of its header: what was pressed
  // goes with the thread it was in, so the focus it had goes to the message box. A phone's
  // keyboard would come up for that.
  const openRelated = (id: string) => {
    void store.openThread(id);
    if (isNarrow) return;
    requestAnimationFrame(() => {
      if (focusIsLost()) activeComposerRef.current?.focus();
    });
  };

  const listButton =
    showListButton && onOpenList ? (
      <Button
        type="button"
        variant="ghost"
        size="icon-sm"
        data-tauri-drag-region="false"
        aria-label={t("sessions.openList")}
        onClick={onOpenList}
        className="shrink-0"
      >
        <SidebarIcon className="size-4" />
      </Button>
    ) : null;

  const sharedOverlays = (
    <>
      <h1 className="sr-only">{t("sessions.title")}</h1>
      <div
        role="status"
        aria-live="polite"
        aria-atomic="true"
        data-slot="sessions-live-region"
        className="sr-only"
      >
        {liveAnnouncement}
      </div>
      <OpenLinkDialog
        pendingLink={pendingLink}
        onClose={() => setPendingLink(null)}
        onConfirm={(url) => store.client.openExternal?.(url)}
      />
    </>
  );

  // New session view (when no thread is open).
  if (!openThreadId) {
    return (
      <NewSessionView
        sharedOverlays={sharedOverlays}
        listButton={listButton}
        ready={ready}
        projects={projects}
        agents={agents}
        models={models}
        isNarrow={isNarrow}
        creating={actions.creating}
        actionError={actions.actionError}
        onDismissActionError={actions.dismissActionError}
        effectiveProjectId={effectiveProjectId}
        onSelectProject={setSelectedProjectId}
        canPickFolder={Boolean(store.client.pickFolder)}
        device={store.client.desktop !== true}
        onAddProject={() => void actions.handleAddProject()}
        draftState={draftState}
        activeComposerRef={activeComposerRef}
        onSend={() => void actions.handleSendNewSession()}
        attach={attach}
        composerOptions={composerOptions}
        onLoadAccounts={(agent) => {
          void store.loadAccounts(agent).catch(() => {});
        }}
        onOpenAccounts={
          store.client.openPage
            ? () => store.client.openPage?.("hesaplar")
            : undefined
        }
        worktree={newWorktree}
        makingWorktree={actions.makingWorktree}
        homeDir={store.client.homeDir}
      />
    );
  }

  // Loading state while opening a thread whose metadata has not yet arrived.
  if (!thread) {
    return (
      <section
        data-slot="thread-column"
        data-density={isNarrow ? undefined : "reading"}
        className="flex h-full min-h-0 min-w-0 flex-1 flex-col bg-background"
      >
        {sharedOverlays}
        <header
          data-tauri-drag-region="deep"
          className="flex h-13 shrink-0 items-center gap-3 border-b border-border px-4 min-[720px]:px-6"
        >
          {listButton}
          <Skeleton className="h-4 w-48" />
        </header>
        <div className="mx-auto flex w-full max-w-[760px] flex-1 flex-col gap-4 px-4 py-4 min-[720px]:px-6">
          <Skeleton className="h-12 w-2/3 self-end" />
          <Skeleton className="h-24 w-full" />
        </div>
      </section>
    );
  }

  const activeThreadId = thread.id;
  const desktop = store.client.desktop === true;
  const projectPath = project?.path;
  const onUndoFrom = canUndoFromHere(thread, desktop)
    ? (turn: number) => setRestoring({ thread, turn })
    : undefined;
  // Only for a thread that never had a working copy: its edits were made in the project's own
  // folder, which the patch's paths name (a deleted copy's edits were not).
  const onReversePatch = thread.worktree
    ? undefined
    : (turn: number) =>
        setReversing({
          turn,
          ...reverseTurn(turnEdits(items, turn), projectPath),
        });

  return (
    <section
      data-slot="thread-column"
      data-density={isNarrow ? undefined : "reading"}
      className="flex h-full min-h-0 min-w-0 flex-1 flex-col bg-background"
    >
      {sharedOverlays}

      <ThreadHeader
        thread={thread}
        project={project}
        listButton={listButton}
        isNarrow={isNarrow}
        rename={rename}
        onOpenParent={openRelated}
        onTogglePin={() => void actions.handleTogglePin()}
        onToggleArchive={() => void actions.handleToggleArchive()}
        onMarkUnread={() => void actions.handleMarkUnread()}
        onRemove={() => setRemoving(thread)}
        homeDir={store.client.homeDir}
        onDeleteWorktree={
          // The desktop's only, and only while the copy is there.
          store.client.desktop === true && liveWorktree(thread)
            ? () => setDeletingWorktree(thread)
            : undefined
        }
        running={running}
        stoppingCommands={actions.stoppingCommands}
        onStopCommands={() => void actions.handleStopCommands()}
        onTogglePhones={
          // Only the desktop changes it, and only where phones could see the thread at all; a
          // sub-session is kept from them with the session that gave it its work.
          store.client.desktop === true && project?.phone && !thread.parentId
            ? () => void actions.handleTogglePhones()
            : undefined
        }
      />

      {thread.restore && (
        <RestoreNotice
          restore={thread.restore}
          onUndo={
            // The desktop's only, and only while the copy is there.
            desktop && liveWorktree(thread)
              ? () => setRestoring({ thread })
              : undefined
          }
        />
      )}

      <Timeline
        thread={thread}
        projectPath={project?.path}
        homeDir={store.client.homeDir}
        openThread={openThread}
        items={items}
        pending={pending}
        showWorkingRow={showWorkingRow}
        scroll={scroll}
        responses={responses}
        onOpenLink={onOpenLink}
        onOpenThread={openRelated}
        onRetryPending={(clientMsgId) =>
          void store.retrySend(activeThreadId, clientMsgId)
        }
        askedApprovalId={waitingApprovals[0]?.id}
        onUndoFrom={onUndoFrom}
        onReversePatch={onReversePatch}
        isNarrow={isNarrow}
      />

      <ComposerDock
        threadState={thread.state}
        running={running}
        error={thread.error}
        continueAt={thread.continueAt}
        schedulingContinue={actions.schedulingContinue}
        onContinueAt={resumeConfirm.onContinueAt}
        onContinueCancel={() => void actions.handleContinueCancel()}
        actionError={actions.actionError}
        onDismissActionError={actions.dismissActionError}
        queued={queued}
        removingQueuedIds={actions.removingQueuedIds}
        resuming={actions.resuming}
        retryingFailure={actions.retryingFailure}
        waitingApprovals={waitingApprovals}
        waitingQuestions={waitingQuestions}
        approvalLockedFor={(itemId) =>
          Boolean(responses.approvalLockedIds[`${activeThreadId}:${itemId}`])
        }
        approvalErrorFor={(itemId) =>
          responses.approvalErrors[`${activeThreadId}:${itemId}`]
        }
        onDecideApproval={(itemId, choice) =>
          void responses.handleDecideApproval(itemId, choice)
        }
        questionDraftFor={(itemId) =>
          responses.questionDrafts[`${activeThreadId}:${itemId}`] ?? ""
        }
        onQuestionDraftChange={responses.handleQuestionDraftChange}
        questionLockedFor={(itemId) =>
          Boolean(responses.questionLockedIds[`${activeThreadId}:${itemId}`])
        }
        questionErrorFor={(itemId) =>
          responses.questionErrors[`${activeThreadId}:${itemId}`]
        }
        onAnswerQuestion={(itemId, answer) =>
          void responses.handleAnswerQuestion(itemId, answer)
        }
        onRemoveQueued={(messageId) =>
          void actions.handleRemoveQueued(messageId)
        }
        returnFocusTo={composerElement}
        onResume={resumeConfirm.onContinue}
        onOpenAccounts={
          store.client.openPage
            ? () => store.client.openPage?.("hesaplar")
            : undefined
        }
        onTryAgain={
          lastTurnUserMessage
            ? () => void actions.handleTryAgainFailure()
            : undefined
        }
      />

      <ThreadComposer
        thread={thread}
        agents={agents}
        models={models}
        isNarrow={isNarrow}
        running={running}
        hasWaitingApproval={hasWaitingApproval}
        history={history}
        draftState={draftState}
        activeComposerRef={activeComposerRef}
        attach={attach}
        composerOptions={composerOptions}
        onSend={() => void actions.handleSendOpenThread()}
        onStop={() => void actions.handleStop()}
        commentTray={<CommentTray state={composerComments} />}
        commentCount={composerComments.comments.length}
      />

      <RemoveThreadDialog
        thread={removing}
        onClose={() => setRemoving(undefined)}
        homeDir={store.client.homeDir}
      />

      <DeleteWorktreeDialog
        thread={deletingWorktree}
        homeDir={store.client.homeDir}
        onClose={() => setDeletingWorktree(undefined)}
      />

      <RestoreDialog
        target={restoring}
        onClose={() => setRestoring(undefined)}
      />

      <ReversePatchDialog
        target={reversing}
        onClose={() => setReversing(undefined)}
      />

      <FullAccessDialog
        open={resumeConfirm.open}
        returnMode={composerOptions.threadReturnMode}
        quote={resumeConfirm.quote}
        changed={resumeConfirm.changed}
        messageId={resumeConfirm.messageId}
        busy={resumeConfirm.sending}
        returnFocusTo={composerElement}
        onCancel={resumeConfirm.onCancel}
        onConfirm={resumeConfirm.onConfirm}
      />
    </section>
  );
}
