import type { Dispatch, RefObject, SetStateAction } from "react";
import type { Item, Thread } from "../../../shared/sessions";
import type { SessionsStore } from "../store";
import type { ThreadCommentsBridge } from "./useComposerComments";
import type { ThreadImagesBridge } from "./useComposerImages";
import type { ComposerOptionsState } from "./useComposerOptions";
import { useMenuActions } from "./useMenuActions";
import type { NewSessionWorktree } from "./useNewSessionWorktree";
import { useRunActions } from "./useRunActions";
import { useSendActions } from "./useSendActions";
import type { ThreadDraftState } from "./useThreadDraft";

export type ThreadActionKind =
  | "pin"
  | "archive"
  | "unread"
  | "phones"
  | "rename"
  | "stop"
  | "resume"
  | "stop-commands"
  | "continue-at"
  | "remove-queued"
  | "create"
  | "add-project";

export interface ActionError {
  id: number;
  action: ThreadActionKind;
  message: string;
}

export interface UseThreadActionsParams {
  store: SessionsStore;
  threadId: string | undefined;
  thread: Thread | undefined;
  running: boolean;
  effectiveProjectId: string;
  setSelectedProjectId: Dispatch<SetStateAction<string>>;
  lastTurnUserMessage: Extract<Item, { type: "user-message" }> | undefined;
  submitActionRef?: RefObject<(() => void) | null>;
  stopActionRef?: RefObject<(() => void) | null>;
  draftState: ThreadDraftState;
  composerOptions: ComposerOptionsState;
  /** Why a message must not be sent now (shown under the composer, the engine is not called). */
  sendBlockedReason?: () => string | undefined;
  /** An engine error in the page's own words where it has them; the text as it came otherwise. */
  describeError?: (message: string) => string;
  /** The composer's images, sent with the message. */
  images?: ThreadImagesBridge;
  /** The comments on lines of the Changes, sent after the message's text. */
  comments?: ThreadCommentsBridge;
  /** "Separate working copy" of the new session view: its base goes with `thread.create`. */
  worktree?: NewSessionWorktree;
}

/** The thread's actions: sending (with the error banner), the run and its queue, the menu. The
 * hooks are called in this order so their effects run in the order they always did. */
export function useThreadActions({
  stopActionRef,
  ...params
}: UseThreadActionsParams) {
  const send = useSendActions(params);
  const run = useRunActions({
    store: params.store,
    threadId: params.threadId,
    stopActionRef,
    reportActionError: send.reportActionError,
    clearActionErrorFor: send.clearActionErrorFor,
  });
  const menu = useMenuActions({
    store: params.store,
    thread: params.thread,
    reportActionError: send.reportActionError,
    clearActionErrorFor: send.clearActionErrorFor,
  });

  return {
    actionError: send.actionError,
    dismissActionError: send.dismissActionError,
    reportActionError: send.reportActionError,
    creating: send.creating,
    makingWorktree: send.makingWorktree,
    removingQueuedIds: run.removingQueuedIds,
    resuming: run.resuming,
    retryingFailure: send.retryingFailure,
    handleRemoveQueued: run.handleRemoveQueued,
    handleTryAgainFailure: send.handleTryAgainFailure,
    handleSendOpenThread: send.handleSendOpenThread,
    handleSendNewSession: send.handleSendNewSession,
    handleStop: run.handleStop,
    handleResume: run.handleResume,
    stoppingCommands: run.stoppingCommands,
    schedulingContinue: run.schedulingContinue,
    handleStopCommands: run.handleStopCommands,
    handleContinueAt: run.handleContinueAt,
    handleContinueCancel: run.handleContinueCancel,
    handleAddProject: send.handleAddProject,
    handleTogglePin: menu.handleTogglePin,
    handleToggleArchive: menu.handleToggleArchive,
    handleMarkUnread: menu.handleMarkUnread,
    handleTogglePhones: menu.handleTogglePhones,
  };
}
