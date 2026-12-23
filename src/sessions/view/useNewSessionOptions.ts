import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  useSyncExternalStore,
} from "react";
import type {
  AccessMode,
  AccessOffer,
  AccountInfo,
  Agent,
  AgentInfo,
} from "../../../shared/sessions";
import {
  defaultAccessMode,
  loadProjectDefaults,
  offeredEfforts,
  resolveModelState,
  saveProjectAccount,
  saveProjectDefaults,
  startingAccount,
} from "../lib/pickers";
import {
  modelsCacheKey,
  type AccountsCacheEntry,
  type ModelsCacheEntry,
  type SessionsStore,
} from "../store";

export interface NewSessionOptions {
  agent?: Agent;
  model?: string;
  effort?: string;
  effortExplicit?: boolean;
  access?: AccessMode;
  returnAccess?: AccessMode;
}

export interface UseNewSessionOptionsParams {
  store: SessionsStore;
  openThreadId: string | undefined;
  effectiveProjectId: string;
  agents: readonly AgentInfo[];
  models: Readonly<Record<string, ModelsCacheEntry>>;
  accounts: Readonly<Partial<Record<Agent, AccountsCacheEntry>>>;
}

export function useNewSessionOptions({
  store,
  openThreadId,
  effectiveProjectId,
  agents,
  models,
  accounts,
}: UseNewSessionOptionsParams) {
  const [newOptions, setNewOptions] = useState<NewSessionOptions>({});
  /** The account picked on this page for each agent, and the project it was picked in. */
  const [pickedAccounts, setPickedAccounts] = useState<
    Partial<Record<Agent, { id: string; projectId: string }>>
  >({});
  const restoredProjectKeyRef = useRef<string>("");
  /** The model and effort each agent has here, so changing to another and back loses nothing. */
  const givenRef = useRef<Partial<Record<Agent, NewSessionOptions>>>({});

  const availableAgents = useMemo(
    () => agents.filter((a) => a.available),
    [agents],
  );

  // Restore remembered per-project choices (agent, model, effort, access — never "full")
  // whenever entering a new session or switching the selected project.
  const agentsLoaded = agents.length > 0;
  useEffect(() => {
    if (openThreadId) {
      restoredProjectKeyRef.current = "";
      return;
    }
    if (!effectiveProjectId || !agentsLoaded) return;
    const restoreKey = effectiveProjectId;
    if (restoredProjectKeyRef.current === restoreKey) return;
    restoredProjectKeyRef.current = restoreKey;
    givenRef.current = {};

    const saved = loadProjectDefaults(effectiveProjectId);
    if (!saved) {
      setNewOptions({});
      return;
    }
    const savedAgentInfo = saved.agent
      ? availableAgents.find((a) => a.agent === saved.agent)
      : undefined;
    if (saved.agent && !savedAgentInfo) {
      setNewOptions({});
      return;
    }
    const targetAgentInfo = savedAgentInfo ?? availableAgents[0];
    const offeredAccess = targetAgentInfo?.capabilities.access ?? [];
    const restoredAccess =
      saved.access && offeredAccess.some((o) => o.mode === saved.access)
        ? saved.access
        : undefined;

    setNewOptions({
      agent: savedAgentInfo?.agent,
      model: saved.model,
      effort: saved.effort,
      effortExplicit: false,
      access: restoredAccess,
      returnAccess: undefined,
    });
  }, [openThreadId, effectiveProjectId, agentsLoaded, availableAgents]);

  // The access a session starts with where the project has no remembered choice: the owner's
  // setting, when the agent offers it (the client's own where it has one, the desktop; else the
  // engine's, a phone's); else the page's own default, the same fallback a remembered mode the
  // agent does not offer gets.
  const readEngineAccess = () => store.getSnapshot().defaultAccess;
  const engineAccess = useSyncExternalStore(
    store.subscribe,
    readEngineAccess,
    readEngineAccess,
  );
  const settingAccess: AccessMode | undefined =
    store.client.defaultAccess ?? engineAccess;
  const startAccess = (offers: readonly AccessOffer[]) =>
    settingAccess && offers.some((o) => o.mode === settingAccess)
      ? settingAccess
      : defaultAccessMode(offers);

  const chosenAgentInfo =
    availableAgents.find((a) => a.agent === newOptions.agent) ??
    availableAgents[0] ??
    agents[0];
  const newAccessOffers = chosenAgentInfo?.capabilities.access ?? [];
  const fallbackNewNonFullAccess =
    startAccess(newAccessOffers) ?? newAccessOffers[0]?.mode;
  const effectiveNewAccess: AccessMode | undefined =
    (newOptions.access &&
    newAccessOffers.some((o) => o.mode === newOptions.access)
      ? newOptions.access
      : undefined) ?? fallbackNewNonFullAccess;
  const newReturnAccess: AccessMode | undefined =
    newOptions.returnAccess &&
    newOptions.returnAccess !== "full" &&
    newAccessOffers.some((o) => o.mode === newOptions.returnAccess)
      ? newOptions.returnAccess
      : fallbackNewNonFullAccess;

  const newSessionAgent =
    !openThreadId && chosenAgentInfo?.available
      ? chosenAgentInfo.agent
      : undefined;
  const newSessionSupportsAccounts = Boolean(
    !openThreadId && chosenAgentInfo?.capabilities.accounts,
  );

  const readLimits = () => store.getSnapshot().limits;
  const limits = useSyncExternalStore(store.subscribe, readLimits, readLimits);
  // Read again whenever this view is come back to: a session sent since has saved its own.
  const rememberedAccounts = useMemo(
    () =>
      openThreadId
        ? undefined
        : loadProjectDefaults(effectiveProjectId)?.accounts,
    [effectiveProjectId, openThreadId],
  );
  /**
   * The account a new session of `agent` would run as: the one picked here for the project; else
   * the one the project used last, while its sign-in holds; else the pick made in another project
   * a moment ago; else the only one there is.
   */
  const newAccountFor = (agent: Agent): AccountInfo | undefined => {
    if (!agents.find((a) => a.agent === agent)?.capabilities.accounts)
      return undefined;
    const list = accounts[agent]?.accounts ?? [];
    const picked = pickedAccounts[agent];
    const remembered = rememberedAccounts?.[agent];
    if (picked && (picked.projectId === effectiveProjectId || !remembered))
      return list.find((account) => account.id === picked.id);
    const signedOut = (accountId: string) =>
      limits.some(
        (entry) =>
          entry.agent === agent &&
          entry.accountId === accountId &&
          entry.signedIn === false,
      );
    return startingAccount(list, signedOut, remembered);
  };
  const newAccountsEntry = chosenAgentInfo
    ? accounts[chosenAgentInfo.agent]
    : undefined;
  const newSelectedAccount = chosenAgentInfo
    ? newAccountFor(chosenAgentInfo.agent)
    : undefined;
  const newModelsAccountId = newSelectedAccount?.id;
  const newModelsEntry = chosenAgentInfo
    ? models[modelsCacheKey(chosenAgentInfo.agent, newModelsAccountId)]
    : undefined;

  const newModelState = useMemo(
    () =>
      resolveModelState({
        modelsEntry: newModelsEntry,
        selectedModelId: newOptions.model,
        selectedEffort: newOptions.effort,
        effortExplicit: newOptions.effortExplicit,
      }),
    [
      newModelsEntry,
      newOptions.model,
      newOptions.effort,
      newOptions.effortExplicit,
    ],
  );

  // The accounts of every agent that runs as one: the model picker names each agent's account.
  useEffect(() => {
    if (openThreadId) return;
    for (const info of availableAgents) {
      if (info.capabilities.accounts)
        void store.loadAccounts(info.agent).catch(() => {});
    }
  }, [store, openThreadId, availableAgents]);

  // The models of the chosen agent, once it is known which account's list to read.
  const accountsKnown =
    !newSessionSupportsAccounts ||
    newAccountsEntry?.status === "ready" ||
    newAccountsEntry?.status === "error";
  useEffect(() => {
    if (!newSessionAgent || !accountsKnown) return;
    void store.loadModels(newSessionAgent, newModelsAccountId).catch(() => {});
    // Again when the agents are read again after `agents-changed`, which dropped the lists.
  }, [
    store,
    newSessionAgent,
    accountsKnown,
    newModelsAccountId,
    chosenAgentInfo,
  ]);

  // Drop a saved effort not offered by the new-session model only after its list has loaded.
  useEffect(() => {
    if (openThreadId || !newModelState.shouldDropEffort) return;
    setNewOptions((prev) =>
      prev.effort !== undefined ? { ...prev, effort: undefined } : prev,
    );
  }, [openThreadId, newModelState.shouldDropEffort]);

  const newAccountForRef = useRef(newAccountFor);
  newAccountForRef.current = newAccountFor;
  const requestNewSessionModels = useCallback(
    (agent: Agent) => {
      const accountId = newAccountForRef.current(agent)?.id;
      void store.loadModels(agent, accountId).catch(() => {});
    },
    [store],
  );

  const persistNewSessionDefaults = useCallback(
    (
      projectId: string,
      next: {
        agent?: Agent;
        model?: string;
        effort?: string;
        access?: AccessMode;
        previousAccess?: AccessMode;
        accountId?: string;
      },
    ) => {
      if (!projectId) return;
      saveProjectDefaults(projectId, next);
      if (next.agent && next.accountId)
        saveProjectAccount(projectId, next.agent, next.accountId);
    },
    [],
  );

  /** Another agent, with the model and effort it had here before, or its own defaults. */
  const handleSelectNewAgent = (agent: Agent) => {
    if (chosenAgentInfo) {
      const { model, effort } = newOptions;
      givenRef.current[chosenAgentInfo.agent] = { model, effort };
    }
    const given = givenRef.current[agent];
    selectNew(agent, given?.model, given?.effort);
  };

  const handleSelectNewModel = (agent: Agent, modelId: string | undefined) =>
    selectNew(agent, modelId, newOptions.effort);

  const selectNew = (
    agent: Agent,
    modelId: string | undefined,
    effort: string | undefined,
  ) => {
    const agentInfo = agents.find((a) => a.agent === agent);
    const nextOffers = agentInfo?.capabilities.access ?? [];
    const switchingAgent = agent !== chosenAgentInfo?.agent;
    const prevNonFull =
      effectiveNewAccess === "full" ? newReturnAccess : effectiveNewAccess;
    const nextAccess = switchingAgent
      ? prevNonFull && nextOffers.some((o) => o.mode === prevNonFull)
        ? prevNonFull
        : startAccess(nextOffers)
      : effectiveNewAccess;
    const entry = models[modelsCacheKey(agent, newAccountFor(agent)?.id)];
    let nextEffort = effort;
    if (entry?.status === "ready") {
      const nextEfforts = offeredEfforts(entry.models, modelId);
      if (nextEffort && !nextEfforts.includes(nextEffort)) {
        nextEffort = undefined;
      }
    }

    setNewOptions({
      agent,
      model: modelId,
      effort: nextEffort,
      effortExplicit: true,
      access: nextAccess,
      returnAccess: switchingAgent ? undefined : newOptions.returnAccess,
    });

    persistNewSessionDefaults(effectiveProjectId, {
      agent,
      model: modelId,
      effort: nextEffort,
      access: nextAccess,
      previousAccess: switchingAgent
        ? undefined
        : (newReturnAccess ?? fallbackNewNonFullAccess),
    });
  };

  const handleSelectNewEffort = (effort: string | undefined) => {
    const baseModel =
      newOptions.model && newModelState.matched
        ? newModelState.matched.id
        : newOptions.model;
    setNewOptions((prev) => ({
      ...prev,
      model: baseModel,
      effort,
      effortExplicit: true,
    }));
    if (chosenAgentInfo) {
      persistNewSessionDefaults(effectiveProjectId, {
        agent: chosenAgentInfo.agent,
        model: baseModel,
        effort,
        access: effectiveNewAccess,
        previousAccess: newReturnAccess ?? fallbackNewNonFullAccess,
      });
    }
  };

  const handleSelectNewAccess = (mode: AccessMode) => {
    const priorNonFull =
      effectiveNewAccess && effectiveNewAccess !== "full"
        ? effectiveNewAccess
        : (newReturnAccess ?? fallbackNewNonFullAccess);
    setNewOptions((prev) => ({
      ...prev,
      access: mode,
      returnAccess: mode === "full" ? priorNonFull : undefined,
    }));
    if (chosenAgentInfo) {
      persistNewSessionDefaults(effectiveProjectId, {
        agent: chosenAgentInfo.agent,
        model: newOptions.model,
        effort: newModelState.effectiveEffort,
        access: mode,
        previousAccess: priorNonFull,
      });
    }
  };

  const handleSelectNewAccount = (agent: Agent, accountId: string) => {
    setPickedAccounts((prev) => ({
      ...prev,
      [agent]: { id: accountId, projectId: effectiveProjectId },
    }));
    saveProjectAccount(effectiveProjectId, agent, accountId);
  };

  return {
    newOptions,
    setNewOptions,
    newAccountFor,
    chosenAgentInfo,
    newAccessOffers,
    fallbackNewNonFullAccess,
    effectiveNewAccess,
    newReturnAccess,
    newAccountsEntry,
    newSelectedAccount,
    newModelsEntry,
    newModelState,
    requestNewSessionModels,
    persistNewSessionDefaults,
    handleSelectNewAgent,
    handleSelectNewModel,
    handleSelectNewEffort,
    handleSelectNewAccess,
    handleSelectNewAccount,
  };
}
