// Sending: a message on the open thread, the first message of a new session (with its images),
// "Try again" after a failure, adding a project; and the error banner every thread action uses.

import { useCallback, useEffect, useRef, useState } from "react";
import type { Thread } from "../../../shared/sessions";
import { newSessionDraftKey, threadDraftKey } from "../lib/drafts";
import { resolveTurnOptions } from "../lib/pickers";
import { worktreeDeleted, worktreeName } from "../lib/worktree";
import type { ComposedMessage } from "./useComposerComments";
import type {
  ActionError,
  ThreadActionKind,
  UseThreadActionsParams,
} from "./useThreadActions";

const asIs = (message: string) => message;
export const errorText = (error: unknown) =>
  error instanceof Error ? error.message : String(error);

export function useSendActions({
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
  sendBlockedReason,
  describeError = asIs,
  images,
  comments,
  worktree,
}: Omit<UseThreadActionsParams, "stopActionRef">) {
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
  /** Send is putting the message together (reading the changes for its comments). */
  const composingRef = useRef(false);
  const creatingRef = useRef(false);
  const [creating, setCreating] = useState(false);
  /** `thread.create` is making the new session's working copy (it can take seconds). */
  const [makingWorktree, setMakingWorktree] = useState(false);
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

  // Clear per-thread action errors whenever the open thread changes.
  useEffect(() => {
    setActionError(undefined);
  }, [threadId]);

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
      // Its working copy was deleted: the composer says so, and nothing is sent (⌘Enter too).
      if (worktreeDeleted(thread)) return false;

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
    if (composingRef.current || sendingRef.current) return;
    // The comments on lines go after the owner's text, as one block (alone when there is none).
    let composed: ComposedMessage;
    composingRef.current = true;
    try {
      composed = comments
        ? await comments.compose(rawDraft.trim())
        : { kind: "send", text: rawDraft.trim(), sent: [] };
    } finally {
      composingRef.current = false;
    }
    if (composed.kind === "asked") return;
    if (composed.kind === "too-long") {
      setComposerError(composed.error);
      return;
    }
    const text =
      composed.text ||
      (attachments.length > 0 && images ? images.imageOnlyText : "");
    if (!text) return;
    if (await sendOpenThreadMessage({ text, rawDraft, attachments })) {
      images?.sent(attachments);
      // Accepted by the engine: the comments it carried go (unless edited since). A failed send
      // keeps them.
      if (composed.sent.length > 0) comments?.sent(composed.sent);
    }
  }, [draft, images, comments, setComposerError, sendOpenThreadMessage]);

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
    // Nothing runs in a folder that is not there: the page says so beside the project.
    const project = store
      .getSnapshot()
      .projects.find((candidate) => candidate.id === effectiveProjectId);
    if (project?.missing) return;
    // In a separate working copy: made at exactly the commit shown, named after the first words.
    const copyBase = worktree?.on ? worktree.base : undefined;
    if (worktree?.on && !copyBase) return;
    const copyName = copyBase ? worktreeName(rawDraft) : "";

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
      accountId: newSelectedAccount?.id,
    });

    const newKey = newSessionDraftKey(effectiveProjectId);
    setComposerError(undefined);
    setCreating(true);
    if (copyBase) setMakingWorktree(true);
    try {
      let created: Thread;
      try {
        created = await store.createThread({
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
          ...(copyBase
            ? {
                worktree: {
                  base: copyBase.commit,
                  ...(copyName ? { name: copyName } : {}),
                },
              }
            : {}),
        });
      } finally {
        setMakingWorktree(false);
      }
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
    worktree,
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

  return {
    actionError,
    dismissActionError,
    reportActionError,
    clearActionErrorFor,
    creating,
    makingWorktree,
    retryingFailure,
    handleTryAgainFailure,
    handleSendOpenThread,
    handleSendNewSession,
    handleAddProject,
  };
}
