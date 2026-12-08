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
import type { ComposerOptionsState } from "./useComposerOptions";
import type { ThreadDraftState } from "./useThreadDraft";

export interface UseThreadActionsParams {
  store: SessionsStore;
  threadId: string | undefined;
  thread: Thread | undefined;
  running: boolean;
  effectiveProjectId: string;
  setSelectedProjectId: Dispatch<SetStateAction<string>>;
  lastTurnUserMessage: Extract<Item, { type: "user-message" }> | undefined;
  submitActionRef?: RefObject<(() => void) | null>;
  draftState: ThreadDraftState;
  composerOptions: ComposerOptionsState;
}

export function useThreadActions({
  store,
  threadId,
  thread,
  running,
  effectiveProjectId,
  setSelectedProjectId,
  lastTurnUserMessage,
  submitActionRef,
  draftState,
  composerOptions,
}: UseThreadActionsParams) {
  const {
    draft,
    setDraft,
    draftRef,
    draftKeyRef,
    getDraftWriter,
    setComposerError,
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

  const [actionError, setActionError] = useState<string>();
  const sendingRef = useRef(false);
  const [creating, setCreating] = useState(false);

  // Dialogs: rename and remove confirmation.
  const [renameOpen, setRenameOpen] = useState(false);
  const [renameValue, setRenameValue] = useState("");
  const [removeOpen, setRemoveOpen] = useState(false);
  const [dialogBusy, setDialogBusy] = useState(false);

  // Dock action flags.
  const [removingQueuedIds, setRemovingQueuedIds] = useState<
    Record<string, true>
  >({});
  const [resuming, setResuming] = useState(false);
  const [retryingFailure, setRetryingFailure] = useState(false);

  const handleRemoveQueued = useCallback(
    async (messageId: string) => {
      if (!threadId) return;
      setActionError(undefined);
      setRemovingQueuedIds((prev) =>
        prev[messageId] ? prev : { ...prev, [messageId]: true },
      );
      try {
        await store.removeQueued(threadId, messageId);
      } catch (error) {
        setActionError(error instanceof Error ? error.message : String(error));
      } finally {
        setRemovingQueuedIds((prev) => {
          if (!(messageId in prev)) return prev;
          const next = { ...prev };
          delete next[messageId];
          return next;
        });
      }
    },
    [store, threadId],
  );

  const handleTryAgainFailure = useCallback(async () => {
    if (
      !threadId ||
      !thread ||
      running ||
      !lastTurnUserMessage ||
      retryingFailure
    ) {
      return;
    }
    const draftOptions = activeThreadDraft ?? initialThreadDraft;
    const currentAccess = draftOptions?.access ?? fallbackThreadNonFullAccess;
    const turnOptions = resolveTurnOptions({
      modelsEntry: threadModelsEntry,
      selectedModelId: draftOptions?.model,
      selectedEffort: draftOptions?.effort,
      effortExplicit: draftOptions?.effortExplicit,
      access: currentAccess,
    });
    if (currentAccess === "full" && draftOptions) {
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
    setActionError(undefined);
    setRetryingFailure(true);
    try {
      await store.send(
        threadId,
        lastTurnUserMessage.text,
        turnOptions,
        lastTurnUserMessage.attachments,
      );
    } finally {
      setRetryingFailure(false);
    }
  }, [
    threadId,
    thread,
    running,
    lastTurnUserMessage,
    retryingFailure,
    activeThreadDraft,
    initialThreadDraft,
    fallbackThreadNonFullAccess,
    threadModelsEntry,
    setThreadDraft,
    store,
  ]);

  const handleSendOpenThread = useCallback(async () => {
    if (!threadId || !thread || !activeThreadDraft || sendingRef.current) {
      return;
    }
    const rawDraft = draft;
    const text = rawDraft.trim();
    if (!text) return;

    const sendThreadId = threadId;
    const sendKey = threadDraftKey(sendThreadId);
    const currentAccess = activeThreadDraft.access;
    const turnOptions = resolveTurnOptions({
      modelsEntry: threadModelsEntry,
      selectedModelId: activeThreadDraft.model,
      selectedEffort: activeThreadDraft.effort,
      effortExplicit: activeThreadDraft.effortExplicit,
      access: currentAccess,
    });

    sendingRef.current = true;
    setActionError(undefined);
    setComposerError(undefined);
    try {
      const result = await store.send(sendThreadId, text, turnOptions);
      if (!result.ok) {
        store.dismissPending(sendThreadId, result.clientMsgId);
        if (draftKeyRef.current === sendKey) {
          setComposerError(result.error);
        }
        return;
      }

      if (currentAccess === "full" && draftKeyRef.current === sendKey) {
        const revertTo =
          activeThreadDraft.returnAccess &&
          activeThreadDraft.returnAccess !== "full"
            ? activeThreadDraft.returnAccess
            : fallbackThreadNonFullAccess;
        setThreadDraft({
          ...activeThreadDraft,
          access: revertTo,
          returnAccess: undefined,
        });
      }

      getDraftWriter().clear(sendKey);
      if (draftKeyRef.current === sendKey && draftRef.current === rawDraft) {
        draftRef.current = "";
        setDraft("");
      }
    } finally {
      sendingRef.current = false;
    }
  }, [
    threadId,
    thread,
    activeThreadDraft,
    draft,
    threadModelsEntry,
    fallbackThreadNonFullAccess,
    getDraftWriter,
    draftKeyRef,
    draftRef,
    setDraft,
    setComposerError,
    setThreadDraft,
    store,
  ]);

  const handleSendNewSession = useCallback(async () => {
    const text = draft.trim();
    if (
      !text ||
      creating ||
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
    setActionError(undefined);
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
      await store.openThread(created.id);
      const result = await store.send(created.id, text, turnOptions);
      if (!result.ok) {
        store.dismissPending(created.id, result.clientMsgId);
        if (draftKeyRef.current === threadDraftKey(created.id)) {
          draftRef.current = text;
          setDraft(text);
          setComposerError(result.error);
        }
      }
    } catch (error) {
      setActionError(error instanceof Error ? error.message : String(error));
    } finally {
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
    draftKeyRef,
    draftRef,
    setDraft,
    setComposerError,
    initialThreadAccessOverrideRef,
    setNewOptions,
    store,
  ]);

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

  async function handleStop() {
    if (!threadId) return;
    setActionError(undefined);
    try {
      await store.stop(threadId);
    } catch (error) {
      setActionError(error instanceof Error ? error.message : String(error));
    }
  }

  async function handleResume() {
    if (!threadId || resuming) return;
    setActionError(undefined);
    setResuming(true);
    try {
      await store.resume(threadId);
    } catch (error) {
      setActionError(error instanceof Error ? error.message : String(error));
    } finally {
      setResuming(false);
    }
  }

  async function handleAddProject() {
    if (!store.client.pickFolder) return;
    setActionError(undefined);
    setCreating(true);
    try {
      const picked = await store.client.pickFolder();
      if (picked) {
        const added = await store.addProject(picked);
        setSelectedProjectId(added.id);
      }
    } catch (error) {
      setActionError(error instanceof Error ? error.message : String(error));
    } finally {
      setCreating(false);
    }
  }

  async function handleRenameSubmit(event: FormEvent) {
    event.preventDefault();
    if (!thread) return;
    const trimmed = renameValue.trim();
    if (!trimmed) return;
    setDialogBusy(true);
    setActionError(undefined);
    try {
      await store.updateThread({ id: thread.id, title: trimmed });
      setRenameOpen(false);
    } catch (error) {
      setActionError(error instanceof Error ? error.message : String(error));
    } finally {
      setDialogBusy(false);
    }
  }

  async function handleTogglePin() {
    if (!thread) return;
    setActionError(undefined);
    try {
      await store.updateThread({ id: thread.id, pinned: !thread.pinned });
    } catch (error) {
      setActionError(error instanceof Error ? error.message : String(error));
    }
  }

  async function handleToggleArchive() {
    if (!thread) return;
    setActionError(undefined);
    try {
      await store.updateThread({ id: thread.id, archived: !thread.archived });
    } catch (error) {
      setActionError(error instanceof Error ? error.message : String(error));
    }
  }

  async function handleConfirmRemove() {
    if (!thread) return;
    setDialogBusy(true);
    setActionError(undefined);
    try {
      await store.removeThread(thread.id);
      setRemoveOpen(false);
    } catch (error) {
      setActionError(error instanceof Error ? error.message : String(error));
    } finally {
      setDialogBusy(false);
    }
  }

  return {
    actionError,
    creating,
    renameOpen,
    setRenameOpen,
    renameValue,
    setRenameValue,
    removeOpen,
    setRemoveOpen,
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
