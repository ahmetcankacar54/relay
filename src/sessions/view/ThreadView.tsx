import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type RefObject,
} from "react";
import type { Item, Thread } from "../../../shared/sessions";
import { SidebarIcon } from "@/components/icons";
import { Button } from "@/components/ui/button";
import { Skeleton } from "@/components/ui/skeleton";
import { useI18n } from "@/data/i18n";
import { newSessionDraftKey, threadDraftKey } from "../lib/drafts";
import { threadHistory } from "../lib/history";
import { isActiveThreadState } from "../lib/threads";
import { useMediaQuery } from "../lib/use-media-query";
import {
  modelsCacheKey,
  useSessions,
  useSessionsStore,
  type PendingMessage,
} from "../store";
import { AccessPicker, FullAccessDialog } from "./AccessPicker";
import { AccountReadOnlyChip } from "./AccountPicker";
import { Composer, type ComposerAttach } from "./Composer";
import { ComposerDock } from "./ComposerDock";
import { ComposerImageLines, ComposerImageRow } from "./ComposerImages";
import { ThreadLimitLine } from "./ComposerLimitLine";
import { EffortPicker } from "./EffortPicker";
import { ModelPicker } from "./ModelPicker";
import { NewSessionView } from "./NewSessionView";
import { RemoveThreadDialog } from "./RemoveThreadDialog";
import { OpenLinkDialog } from "./ThreadDialogs";
import { ThreadHeader } from "./ThreadHeader";
import { Timeline } from "./Timeline";
import {
  useComposerOptions,
  type ThreadDraftOptions,
} from "./useComposerOptions";
import { useComposerImages } from "./useComposerImages";
import { useRenameInPlace } from "./useRenameInPlace";
import { useThreadActions } from "./useThreadActions";
import { useThreadDraft } from "./useThreadDraft";
import { useThreadResponses } from "./useThreadResponses";
import { useThreadScroll } from "./useThreadScroll";
import { useThreadStatus } from "./useThreadStatus";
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
    projects[0]?.id ??
    "";
  const draftKey = openThreadId
    ? threadDraftKey(openThreadId)
    : effectiveProjectId
      ? newSessionDraftKey(effectiveProjectId)
      : undefined;

  const internalComposerRef = useRef<HTMLTextAreaElement | null>(null);
  const activeComposerRef = composerRef ?? internalComposerRef;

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

  const threadId = thread?.id;
  const items = useMemo(
    () => (threadId && openThread?.id === threadId ? openThread.items : []),
    [threadId, openThread],
  );
  const queued = useMemo(
    () => (threadId && openThread?.id === threadId ? openThread.queued : []),
    [threadId, openThread],
  );
  const history = useMemo(() => threadHistory(items), [items]);

  const running = thread ? isActiveThreadState(thread.state) : false;
  const showWorkingRow =
    thread?.state === "running" || thread?.state === "queued";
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
  const hasWaitingApproval = waitingApprovals.length > 0;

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
  });

  const resumeConfirm = useResumeConfirm({
    threadId,
    waiting: waitingFull.waiting,
    resume: actions.handleResume,
  });

  const rename = useRenameInPlace({
    store,
    thread,
    t,
    onError: (error, id) => actions.reportActionError("rename", error, id),
  });
  const [removing, setRemoving] = useState<Thread>();
  useEffect(() => setRemoving(undefined), [threadId]);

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
        accounts={accounts}
        isNarrow={isNarrow}
        creating={actions.creating}
        actionError={actions.actionError}
        onDismissActionError={actions.dismissActionError}
        effectiveProjectId={effectiveProjectId}
        onSelectProject={setSelectedProjectId}
        canPickFolder={Boolean(store.client.pickFolder)}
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
      />
    );
  }

  // Loading state while opening a thread whose metadata has not yet arrived.
  if (!thread) {
    return (
      <section
        data-slot="thread-column"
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
  const currentThreadDraft: ThreadDraftOptions =
    composerOptions.currentThreadDraft ?? {
      threadId: thread.id,
      model: thread.model,
      effort: thread.effort,
      effortExplicit: false,
      access:
        thread.access === "full"
          ? composerOptions.fallbackThreadNonFullAccess
          : thread.access,
    };

  return (
    <section
      data-slot="thread-column"
      className="flex h-full min-h-0 min-w-0 flex-1 flex-col bg-background"
    >
      {sharedOverlays}

      <ThreadHeader
        thread={thread}
        project={project}
        listButton={listButton}
        rename={rename}
        onTogglePin={() => void actions.handleTogglePin()}
        onToggleArchive={() => void actions.handleToggleArchive()}
        onMarkUnread={() => void actions.handleMarkUnread()}
        onRemove={() => setRemoving(thread)}
      />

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
        onRetryPending={(clientMsgId) =>
          void store.retrySend(activeThreadId, clientMsgId)
        }
      />

      <ComposerDock
        threadState={thread.state}
        running={running}
        error={thread.error}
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
        projectPath={project?.path}
        homeDir={store.client.homeDir}
      />

      <div className="shrink-0 bg-background px-4 pt-2 pb-4 min-[720px]:px-6">
        <div className="mx-auto w-full max-w-[760px]">
          <Composer
            id="sessions-composer"
            value={draftState.draft}
            onChange={draftState.handleComposerEdit}
            onHistoryChange={draftState.handleComposerHistoryChange}
            onSend={() => void actions.handleSendOpenThread()}
            onStop={() => void actions.handleStop()}
            placeholder={t("sessions.messagePlaceholder")}
            running={running}
            sendVariant={hasWaitingApproval ? "outline" : "default"}
            textareaRef={activeComposerRef}
            history={history}
            historyKey={activeThreadId}
            error={draftState.composerError}
            attach={attach}
            limitLine={<ThreadLimitLine thread={thread} />}
            chips={
              <>
                <ModelPicker
                  agents={agents}
                  selectedAgent={thread.agent}
                  selectedModelId={currentThreadDraft.model}
                  allowAgentSwitch={false}
                  isNarrow={isNarrow}
                  modelsEntryFor={(agent) =>
                    models[modelsCacheKey(agent, thread.accountId)]
                  }
                  accountNameFor={() => thread.accountName ?? thread.accountId}
                  onRequestModels={composerOptions.requestOpenThreadModels}
                  onSelect={composerOptions.handleSelectThreadModel}
                />

                {composerOptions.threadModelState.showEffortChip && (
                  <EffortPicker
                    efforts={composerOptions.threadModelState.availableEfforts}
                    value={composerOptions.threadModelState.effectiveEffort}
                    isNarrow={isNarrow}
                    onSelect={composerOptions.handleSelectThreadEffort}
                  />
                )}

                {composerOptions.threadAccessOffers.length > 0 && (
                  <AccessPicker
                    agent={thread.agent}
                    offers={composerOptions.threadAccessOffers}
                    value={currentThreadDraft.access}
                    returnMode={composerOptions.threadReturnMode}
                    isNarrow={isNarrow}
                    onSelect={composerOptions.handleSelectThreadAccess}
                  />
                )}

                {(composerOptions.threadSupportsAccounts ||
                  thread.agent === "claude") && (
                  <AccountReadOnlyChip
                    accountId={thread.accountId}
                    accountName={thread.accountName}
                    accounts={accounts[thread.agent]?.accounts}
                  />
                )}
              </>
            }
          />
        </div>
      </div>

      <RemoveThreadDialog
        thread={removing}
        onClose={() => setRemoving(undefined)}
      />

      <FullAccessDialog
        open={resumeConfirm.open}
        returnMode={composerOptions.threadReturnMode}
        quote={resumeConfirm.quote}
        onCancel={resumeConfirm.onCancel}
        onConfirm={resumeConfirm.onConfirm}
      />
    </section>
  );
}
