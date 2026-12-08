import {
  useCallback,
  useEffect,
  useRef,
  useState,
  type Dispatch,
  type FormEvent,
  type RefObject,
  type SetStateAction,
} from "react";
import type { Item, Thread } from "../../../shared/sessions";
import { newSessionDraftKey, threadDraftKey } from "../lib/drafts";
import { resolveTurnOptions } from "../lib/pickers";
import type { SessionsStore } from "../store";
import type { ThreadImagesBridge } from "./useComposerImages";
import type { ComposerOptionsState } from "./useComposerOptions";
import type { ThreadDraftState } from "./useThreadDraft";

export type ThreadActionKind =
  | "pin"
  | "archive"
  | "stop"
  | "resume"
  | "remove-queued"
  | "create"
  | "add-project";

export interface ActionError {
  id: number;
  action: ThreadActionKind;
  message: string;
}

export interface DialogError {
  id: number;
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
}

const asIs = (message: string) => message;
const errorText = (error: unknown) =>
  error instanceof Error ? error.message : String(error);

export function useThreadActions({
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
  sendBlockedReason,
  describeError = asIs,
  images,
}: UseThreadActionsParams) {
  const {
    draft,
    setDraft,
    draftRef,
    getDraftWriter,
    setComposerError,
    restoreDraft,
  } = draftState;
  const {
    newOptions,
    setNewOptions,
    chosenAgentInfo,
    effectiveNewAccess,
    newReturnAccess,
    fallbackNewNonFullAccess,
    newSelectedAccount,
    newModelsEntry,
    newModelState,
    persistNewSessionDefaults,
    activeThreadDraft,
    initialThreadDraft,
    fallbackThreadNonFullAccess,
    threadModelsEntry,
    setThreadDraft,
    initialThreadAccessOverrideRef,
  } = composerOptions;

  const errorSeqRef = useRef(0);
  const [actionError, setActionError] = useState<ActionError>();
  const sendingRef = useRef(false);
  const creatingRef = useRef(false);
  const [creating, setCreating] = useState(false);

  // Dialogs: rename and remove confirmation.
  const [renameOpen, setRenameOpenState] = useState(false);
  const [renameValue, setRenameValue] = useState("");
  const [renameError, setRenameError] = useState<DialogError>();
  const [removeOpen, setRemoveOpenState] = useState(false);
  const [removeError, setRemoveError] = useState<DialogError>();
  const [dialogBusy, setDialogBusy] = useState(false);

  // Dock action flags.
  const [removingQueuedIds, setRemovingQueuedIds] = useState<
    Record<string, true>
  >({});
  const [resuming, setResuming] = useState(false);
  const [retryingFailure, setRetryingFailure] = useState(false);

  const reportActionError = useCallback(
    (action: ThreadActionKind, error: unknown, forThreadId?: string) => {
      if (
        forThreadId !== undefined &&
        store.getSnapshot().openThreadId !== forThreadId
      ) {
        return;
      }
      const message = describeError(errorText(error));
      setActionError({ id: ++errorSeqRef.current, action, message });
    },
    [store, describeError],
  );

  const clearActionErrorFor = useCallback((action: ThreadActionKind) => {
    setActionError((prev) => (prev?.action === action ? undefined : prev));
  }, []);

  const dismissActionError = useCallback(() => {
    setActionError(undefined);
  }, []);

  const setRenameOpen = useCallback((open: boolean) => {
    setRenameOpenState(open);
    setRenameError(undefined);
  }, []);

  const setRemoveOpen = useCallback((open: boolean) => {
    setRemoveOpenState(open);
    setRemoveError(undefined);
  }, []);

  // Clear per-thread action and dialog errors whenever the open thread changes.
  useEffect(() => {
    setActionError(undefined);
    setRenameOpenState(false);
    setRenameError(undefined);
    setRemoveOpenState(false);
    setRemoveError(undefined);
  }, [threadId]);

  const handleRemoveQueued = useCallback(
    async (messageId: string) => {
      if (!threadId) return;
      const targetThreadId = threadId;
      setRemovingQueuedIds((prev) =>
        prev[messageId] ? prev : { ...prev, [messageId]: true },
      );
      try {
        await store.removeQueued(targetThreadId, messageId);
        clearActionErrorFor("remove-queued");
      } catch (error) {
        reportActionError("remove-queued", error, targetThreadId);
      } finally {
        setRemovingQueuedIds((prev) => {
          if (!(messageId in prev)) return prev;
          const next = { ...prev };
          delete next[messageId];
          return next;
        });
      }
    },
    [store, threadId, clearActionErrorFor, reportActionError],
  );

  const sendOpenThreadMessage = useCallback(
    async ({
      text,
      attachments,
      rawDraft,
    }: {
      text: string;
      attachments?: string[];
      rawDraft?: string;
    }): Promise<boolean> => {
      const draftOptions = activeThreadDraft ?? initialThreadDraft;
      if (!threadId || !thread || !draftOptions || sendingRef.current) {
        return false;
      }

      const blocked = sendBlockedReason?.();
      if (blocked) {
        setComposerError(blocked);
        return false;
      }

      const sendThreadId = threadId;
      const sendKey = threadDraftKey(sendThreadId);
      const currentAccess = draftOptions.access;
      const turnOptions = resolveTurnOptions({
        modelsEntry: threadModelsEntry,
        selectedModelId: draftOptions.model,
        selectedEffort: draftOptions.effort,
        effortExplicit: draftOptions.effortExplicit,
        access: currentAccess,
      });

      sendingRef.current = true;
      setComposerError(undefined);
      try {
        const result = await store.send(
          sendThreadId,
          text,
          turnOptions,
          attachments,
        );
        if (!result.ok) {
          store.dismissPending(sendThreadId, result.clientMsgId);
          if (store.getSnapshot().openThreadId === sendThreadId) {
            setComposerError(
              result.error === undefined
                ? undefined
                : describeError(result.error),
            );
          }
          return false;
        }

        if (
          currentAccess === "full" &&
          store.getSnapshot().openThreadId === sendThreadId
        ) {
          const revertTo =
            draftOptions.returnAccess && draftOptions.returnAccess !== "full"
              ? draftOptions.returnAccess
              : fallbackThreadNonFullAccess;
          setThreadDraft({
            ...draftOptions,
            access: revertTo,
            returnAccess: undefined,
          });
        }

        if (rawDraft !== undefined) {
          getDraftWriter().clear(sendKey);
          if (
            store.getSnapshot().openThreadId === sendThreadId &&
            draftRef.current === rawDraft
          ) {
            draftRef.current = "";
            setDraft("");
          }
        }
        return true;
      } finally {
        sendingRef.current = false;
      }
    },
    [
      threadId,
      thread,
      activeThreadDraft,
      initialThreadDraft,
      threadModelsEntry,
      fallbackThreadNonFullAccess,
      getDraftWriter,
      draftRef,
      setDraft,
      setComposerError,
      setThreadDraft,
      sendBlockedReason,
      describeError,
      store,
    ],
  );

  const handleTryAgainFailure = useCallback(async () => {
    if (
      !threadId ||
      !thread ||
      running ||
      !lastTurnUserMessage ||
      retryingFailure ||
      sendingRef.current
    ) {
      return;
    }
    setRetryingFailure(true);
    try {
      await sendOpenThreadMessage({
        text: lastTurnUserMessage.text,
        attachments: lastTurnUserMessage.attachments,
      });
    } finally {
      setRetryingFailure(false);
    }
  }, [
    threadId,
    thread,
    running,
    lastTurnUserMessage,
    retryingFailure,
    sendOpenThreadMessage,
  ]);

  const handleSendOpenThread = useCallback(async () => {
    const rawDraft = draft;
    const wait = images?.waitReason();
    if (wait) {
      setComposerError(wait);
      return;
    }
    const attachments = images?.readyIds() ?? [];
    const text =
      rawDraft.trim() ||
      (attachments.length > 0 && images ? images.imageOnlyText : "");
    if (!text) return;
    if (await sendOpenThreadMessage({ text, rawDraft, attachments })) {
      images?.sent(attachments);
    }
  }, [draft, images, setComposerError, sendOpenThreadMessage]);

  const handleSendNewSession = useCallback(async () => {
    const rawDraft = draft;
    const text =
      rawDraft.trim() ||
      (images && images.count() > 0 ? images.imageOnlyText : "");
    if (images?.waitReason()) return;
    if (
      !text ||
      creating ||
      creatingRef.current ||
      !effectiveProjectId ||
      !chosenAgentInfo ||
      !chosenAgentInfo.available ||
      !effectiveNewAccess
    ) {
      return;
    }
    if (chosenAgentInfo.capabilities.accounts && !newSelectedAccount) {
      return;
    }

    creatingRef.current = true;

    const turnOptions = resolveTurnOptions({
      modelsEntry: newModelsEntry,
      selectedModelId: newOptions.model,
      selectedEffort: newOptions.effort,
      effortExplicit: newOptions.effortExplicit,
      access: effectiveNewAccess,
    });

    const rememberedAccess =
      effectiveNewAccess === "full"
        ? (newReturnAccess ?? fallbackNewNonFullAccess)
        : effectiveNewAccess;

    persistNewSessionDefaults(effectiveProjectId, {
      agent: chosenAgentInfo.agent,
      model: newOptions.model,
      effort: newModelState.effectiveEffort,
      access: effectiveNewAccess,
      previousAccess: newReturnAccess ?? fallbackNewNonFullAccess,
    });

    const newKey = newSessionDraftKey(effectiveProjectId);
    setComposerError(undefined);
    setCreating(true);
    try {
      const created = await store.createThread({
        projectId: effectiveProjectId,
        agent: chosenAgentInfo.agent,
        access: turnOptions.access,
        ...(turnOptions.model !== undefined
          ? { model: turnOptions.model }
          : {}),
        ...(turnOptions.effort !== undefined
          ? { effort: turnOptions.effort }
          : {}),
        ...(newSelectedAccount
          ? {
              accountId: newSelectedAccount.id,
              accountName: newSelectedAccount.name,
            }
          : {}),
      });
      clearActionErrorFor("create");
      if (effectiveNewAccess === "full" && rememberedAccess) {
        initialThreadAccessOverrideRef.current.set(
          created.id,
          rememberedAccess,
        );
        setNewOptions((prev) => ({
          ...prev,
          access: rememberedAccess,
          returnAccess: undefined,
        }));
      }
      getDraftWriter().clear(newKey);
      draftRef.current = "";
      setDraft("");
      // The thread exists first, then its images, then the message.
      const adding = images?.uploadInto(created.id);
      await store.openThread(created.id);
      const added = adding ? await adding : { ids: [], failed: false };
      if (added.failed) {
        // The thread stays, with the text and the images that went up; each refusal is shown.
        if (store.getSnapshot().openThreadId === created.id) {
          restoreDraft(threadDraftKey(created.id), rawDraft);
        }
        return;
      }
      const result = await store.send(created.id, text, turnOptions, added.ids);
      if (result.ok) images?.sent(added.ids);
      if (!result.ok) {
        store.dismissPending(created.id, result.clientMsgId);
        if (store.getSnapshot().openThreadId === created.id) {
          if (draftRef.current === "") {
            restoreDraft(threadDraftKey(created.id), rawDraft, result.error);
          } else {
            setComposerError(result.error);
          }
        }
      }
    } catch (error) {
      reportActionError("create", error);
    } finally {
      creatingRef.current = false;
      setCreating(false);
    }
  }, [
    draft,
    creating,
    effectiveProjectId,
    chosenAgentInfo,
    effectiveNewAccess,
    newSelectedAccount,
    newModelsEntry,
    newOptions.model,
    newOptions.effort,
    newOptions.effortExplicit,
    newReturnAccess,
    fallbackNewNonFullAccess,
    newModelState.effectiveEffort,
    persistNewSessionDefaults,
    getDraftWriter,
    draftRef,
    setDraft,
    setComposerError,
    restoreDraft,
    initialThreadAccessOverrideRef,
    setNewOptions,
    clearActionErrorFor,
    reportActionError,
    store,
    images,
  ]);

  const handleStop = useCallback(async () => {
    if (!threadId) return;
    const targetThreadId = threadId;
    try {
      await store.stop(targetThreadId);
      clearActionErrorFor("stop");
    } catch (error) {
      reportActionError("stop", error, targetThreadId);
    }
  }, [store, threadId, clearActionErrorFor, reportActionError]);

  useEffect(() => {
    if (!submitActionRef) return;
    submitActionRef.current = () => {
      if (threadId) void handleSendOpenThread();
      else void handleSendNewSession();
    };
    return () => {
      submitActionRef.current = null;
    };
  }, [submitActionRef, threadId, handleSendOpenThread, handleSendNewSession]);

  useEffect(() => {
    if (!stopActionRef) return;
    stopActionRef.current = () => {
      void handleStop();
    };
    return () => {
      stopActionRef.current = null;
    };
  }, [stopActionRef, handleStop]);

  /** `full`: the owner confirmed full access again. Gives the engine's error text when it refused. */
  async function handleResume(full = false): Promise<string | undefined> {
    if (!threadId || resuming) return undefined;
    const targetThreadId = threadId;
    setResuming(true);
    try {
      await store.resume(targetThreadId, full ? { full: true } : {});
      clearActionErrorFor("resume");
      return undefined;
    } catch (error) {
      reportActionError("resume", error, targetThreadId);
      return errorText(error);
    } finally {
      setResuming(false);
    }
  }

  async function handleAddProject() {
    if (!store.client.pickFolder) return;
    setCreating(true);
    try {
      const picked = await store.client.pickFolder();
      if (picked) {
        const added = await store.addProject(picked);
        setSelectedProjectId(added.id);
      }
      clearActionErrorFor("add-project");
    } catch (error) {
      reportActionError("add-project", error);
    } finally {
      setCreating(false);
    }
  }

  async function handleRenameSubmit(event: FormEvent) {
    event.preventDefault();
    if (!thread) return;
    const trimmed = renameValue.trim();
    if (!trimmed) return;
    const targetThreadId = thread.id;
    setDialogBusy(true);
    try {
      await store.updateThread({ id: targetThreadId, title: trimmed });
      setRenameError(undefined);
      setRenameOpenState(false);
    } catch (error) {
      if (store.getSnapshot().openThreadId === targetThreadId) {
        setRenameError({
          id: ++errorSeqRef.current,
          message: error instanceof Error ? error.message : String(error),
        });
      }
    } finally {
      setDialogBusy(false);
    }
  }

  async function handleTogglePin() {
    if (!thread) return;
    const targetThreadId = thread.id;
    try {
      await store.updateThread({ id: targetThreadId, pinned: !thread.pinned });
      clearActionErrorFor("pin");
    } catch (error) {
      reportActionError("pin", error, targetThreadId);
    }
  }

  async function handleToggleArchive() {
    if (!thread) return;
    const targetThreadId = thread.id;
    try {
      await store.updateThread({
        id: targetThreadId,
        archived: !thread.archived,
      });
      clearActionErrorFor("archive");
    } catch (error) {
      reportActionError("archive", error, targetThreadId);
    }
  }

  async function handleConfirmRemove() {
    if (!thread) return;
    const targetThreadId = thread.id;
    setDialogBusy(true);
    try {
      await store.removeThread(targetThreadId);
      setRemoveError(undefined);
      setRemoveOpenState(false);
    } catch (error) {
      if (store.getSnapshot().openThreadId === targetThreadId) {
        setRemoveError({
          id: ++errorSeqRef.current,
          message: error instanceof Error ? error.message : String(error),
        });
      }
    } finally {
      setDialogBusy(false);
    }
  }

  return {
    actionError,
    dismissActionError,
    creating,
    renameOpen,
    setRenameOpen,
    renameValue,
    setRenameValue,
    renameError,
    removeOpen,
    setRemoveOpen,
    removeError,
    dialogBusy,
    removingQueuedIds,
    resuming,
    retryingFailure,
    handleRemoveQueued,
    handleTryAgainFailure,
    handleSendOpenThread,
    handleSendNewSession,
    handleStop,
    handleResume,
    handleAddProject,
    handleRenameSubmit,
    handleTogglePin,
    handleToggleArchive,
    handleConfirmRemove,
  };
}
