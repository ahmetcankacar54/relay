import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type {
  AccessMode,
  AccessOffer,
  Agent,
  AgentInfo,
  Thread,
} from "../../../shared/sessions";
import {
  defaultAccessMode,
  findModelById,
  loadProjectDefaults,
  modelEfforts,
  resolveModelState,
} from "../lib/pickers";
import {
  modelsCacheKey,
  type AccountsCacheEntry,
  type ModelsCacheEntry,
  type SessionsStore,
} from "../store";
import {
  useNewSessionOptions,
  type NewSessionOptions,
} from "./useNewSessionOptions";

export type { NewSessionOptions };

const EMPTY_ACCESS_OFFERS: readonly AccessOffer[] = [];

export interface ThreadDraftOptions {
  threadId: string;
  model?: string;
  effort?: string;
  effortExplicit?: boolean;
  access: AccessMode;
  returnAccess?: AccessMode;
}

export interface UseComposerOptionsParams {
  store: SessionsStore;
  openThreadId: string | undefined;
  thread: Thread | undefined;
  effectiveProjectId: string;
  agents: readonly AgentInfo[];
  models: Readonly<Record<string, ModelsCacheEntry>>;
  accounts: Readonly<Partial<Record<Agent, AccountsCacheEntry>>>;
}

export function useComposerOptions({
  store,
  openThreadId,
  thread,
  effectiveProjectId,
  agents,
  models,
  accounts,
}: UseComposerOptionsParams) {
  const newSession = useNewSessionOptions({
    store,
    openThreadId,
    effectiveProjectId,
    agents,
    models,
    accounts,
  });

  // Open-thread picker state (keyed by thread id so incoming thread-upsert never overwrites edits
  // or restores one-shot "full" access after a message is sent).
  const [threadDraft, setThreadDraft] = useState<ThreadDraftOptions>();
  const initialThreadAccessOverrideRef = useRef(new Map<string, AccessMode>());

  // Open-thread agent info, models, accounts, and per-thread composer draft options.
  const openAgent = thread?.agent;
  const openAccountId = thread?.accountId;
  const threadAgentInfo = openAgent
    ? agents.find((a) => a.agent === openAgent)
    : undefined;
  const threadAccessOffers =
    threadAgentInfo?.capabilities.access ?? EMPTY_ACCESS_OFFERS;
  const fallbackThreadNonFullAccess: AccessMode =
    defaultAccessMode(threadAccessOffers) ??
    (thread && thread.access !== "full" ? thread.access : "edit");

  const initialThreadDraft = useMemo<ThreadDraftOptions | undefined>(() => {
    if (!thread) return undefined;
    const pendingOverride = initialThreadAccessOverrideRef.current.get(
      thread.id,
    );
    let initialAccess: AccessMode;
    if (pendingOverride) {
      initialAccess = pendingOverride;
    } else if (thread.access === "full") {
      const remembered = loadProjectDefaults(thread.projectId)?.access;
      initialAccess =
        remembered && threadAccessOffers.some((o) => o.mode === remembered)
          ? remembered
          : fallbackThreadNonFullAccess;
    } else {
      initialAccess = thread.access;
    }
    return {
      threadId: thread.id,
      model: thread.model,
      effort: thread.effort,
      effortExplicit: false,
      access: initialAccess,
      returnAccess: undefined,
    };
  }, [thread, threadAccessOffers, fallbackThreadNonFullAccess]);

  const activeThreadDraft =
    thread && threadDraft?.threadId === thread.id
      ? threadDraft
      : initialThreadDraft;

  // Sync per-thread draft options once when a thread opens (consuming any one-shot override).
  useEffect(() => {
    if (!thread || !initialThreadDraft) return;
    if (threadDraft?.threadId === thread.id) return;
    initialThreadAccessOverrideRef.current.delete(thread.id);
    setThreadDraft(initialThreadDraft);
  }, [thread, initialThreadDraft, threadDraft?.threadId]);

  // Load models (and accounts for dot color consistency) for the open thread; again when the
  // agents are read again after `agents-changed`, which dropped the model lists.
  const threadSupportsAccounts = Boolean(
    threadAgentInfo?.capabilities.accounts,
  );
  useEffect(() => {
    if (!openAgent) return;
    void store.loadModels(openAgent, openAccountId).catch(() => {});
    if (threadSupportsAccounts) {
      void store.loadAccounts(openAgent).catch(() => {});
    }
  }, [
    store,
    openAgent,
    openAccountId,
    threadSupportsAccounts,
    threadAgentInfo,
  ]);

  const threadModelsEntry = openAgent
    ? models[modelsCacheKey(openAgent, openAccountId)]
    : undefined;
  const threadModelState = useMemo(
    () =>
      resolveModelState({
        modelsEntry: threadModelsEntry,
        selectedModelId: activeThreadDraft?.model,
        selectedEffort: activeThreadDraft?.effort,
        effortExplicit: activeThreadDraft?.effortExplicit,
      }),
    [
      threadModelsEntry,
      activeThreadDraft?.model,
      activeThreadDraft?.effort,
      activeThreadDraft?.effortExplicit,
    ],
  );

  // Drop a saved effort not offered by the open thread's model only after its list has loaded.
  useEffect(() => {
    if (!thread || !threadModelState.shouldDropEffort) return;
    setThreadDraft((prev) => {
      const base = prev?.threadId === thread.id ? prev : initialThreadDraft;
      if (!base || base.effort === undefined) return prev;
      return { ...base, effort: undefined };
    });
  }, [thread, threadModelState.shouldDropEffort, initialThreadDraft]);

  const requestOpenThreadModels = useCallback(
    (agent: Agent) => {
      void store.loadModels(agent, openAccountId).catch(() => {});
    },
    [store, openAccountId],
  );

  const currentThreadDraft: ThreadDraftOptions | undefined = thread
    ? (activeThreadDraft ?? {
        threadId: thread.id,
        model: thread.model,
        effort: thread.effort,
        effortExplicit: false,
        access:
          thread.access === "full"
            ? fallbackThreadNonFullAccess
            : thread.access,
      })
    : undefined;

  const handleSelectThreadModel = (
    _agent: Agent,
    modelId: string | undefined,
  ) => {
    if (!currentThreadDraft) return;
    let nextEffort = currentThreadDraft.effort;
    if (threadModelsEntry?.status === "ready") {
      const nextModel = modelId
        ? findModelById(threadModelsEntry.models, modelId)?.model
        : threadModelsEntry.models.find((m) => m.isDefault);
      const nextEfforts = nextModel ? modelEfforts(nextModel) : [];
      if (nextEffort && !nextEfforts.includes(nextEffort)) {
        nextEffort = undefined;
      }
    }
    setThreadDraft({
      ...currentThreadDraft,
      model: modelId,
      effort: nextEffort,
      effortExplicit: true,
    });
  };

  const handleSelectThreadEffort = (effort: string | undefined) => {
    if (!currentThreadDraft) return;
    const baseModel =
      currentThreadDraft.model && threadModelState.matched
        ? threadModelState.matched.id
        : currentThreadDraft.model;
    setThreadDraft({
      ...currentThreadDraft,
      model: baseModel,
      effort,
      effortExplicit: true,
    });
  };

  const handleSelectThreadAccess = (mode: AccessMode) => {
    if (!currentThreadDraft) return;
    const priorNonFull =
      currentThreadDraft.access !== "full"
        ? currentThreadDraft.access
        : (currentThreadDraft.returnAccess ?? fallbackThreadNonFullAccess);
    setThreadDraft({
      ...currentThreadDraft,
      access: mode,
      returnAccess: mode === "full" ? priorNonFull : undefined,
    });
  };

  const threadReturnMode: AccessMode =
    currentThreadDraft?.returnAccess &&
    currentThreadDraft.returnAccess !== "full"
      ? currentThreadDraft.returnAccess
      : currentThreadDraft && currentThreadDraft.access !== "full"
        ? currentThreadDraft.access
        : fallbackThreadNonFullAccess;

  return {
    ...newSession,
    threadAccessOffers,
    fallbackThreadNonFullAccess,
    initialThreadDraft,
    activeThreadDraft,
    currentThreadDraft,
    setThreadDraft,
    initialThreadAccessOverrideRef,
    threadSupportsAccounts,
    threadModelsEntry,
    threadModelState,
    threadReturnMode,
    requestOpenThreadModels,
    handleSelectThreadModel,
    handleSelectThreadEffort,
    handleSelectThreadAccess,
  };
}

export type ComposerOptionsState = ReturnType<typeof useComposerOptions>;
