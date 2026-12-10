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
  Agent,
  AgentInfo,
} from "../../../shared/sessions";
import {
  defaultAccessMode,
  findModelById,
  loadProjectDefaults,
  modelEfforts,
  resolveModelState,
  saveProjectDefaults,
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
  const [selectedAccountByAgent, setSelectedAccountByAgent] = useState<
    Partial<Record<Agent, string>>
  >({});
  const restoredProjectKeyRef = useRef<string>("");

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
  const newSelectedAccountId = chosenAgentInfo
    ? selectedAccountByAgent[chosenAgentInfo.agent]
    : undefined;
  const newAccountsEntry = chosenAgentInfo
    ? accounts[chosenAgentInfo.agent]
    : undefined;
  const newSelectedAccount = newAccountsEntry?.accounts.find(
    (a) => a.id === newSelectedAccountId,
  );
  const newModelsAccountId = newSessionSupportsAccounts
    ? newSelectedAccount?.id
    : undefined;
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

  // Load accounts & models for the chosen new-session agent.
  useEffect(() => {
    if (!newSessionAgent) return;
    if (newSessionSupportsAccounts) {
      void store.loadAccounts(newSessionAgent).catch(() => {});
    }
    void store.loadModels(newSessionAgent, newModelsAccountId).catch(() => {});
    // Again when the agents are read again after `agents-changed`, which dropped the lists.
  }, [
    store,
    newSessionAgent,
    newSessionSupportsAccounts,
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

  const requestNewSessionModels = useCallback(
    (agent: Agent) => {
      const info = agents.find((a) => a.agent === agent);
      const acctId = info?.capabilities.accounts
        ? selectedAccountByAgent[agent]
        : undefined;
      void store.loadModels(agent, acctId).catch(() => {});
    },
    [store, agents, selectedAccountByAgent],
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
      },
    ) => {
      if (!projectId) return;
      saveProjectDefaults(projectId, next);
    },
    [],
  );

  const handleSelectNewModel = (agent: Agent, modelId: string | undefined) => {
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
    const nextAccountId = agentInfo?.capabilities.accounts
      ? selectedAccountByAgent[agent]
      : undefined;
    const entry = models[modelsCacheKey(agent, nextAccountId)];
    let nextEffort = switchingAgent ? undefined : newOptions.effort;
    if (!switchingAgent && entry?.status === "ready") {
      const nextModel = modelId
        ? findModelById(entry.models, modelId)?.model
        : entry.models.find((m) => m.isDefault);
      const nextEfforts = nextModel ? modelEfforts(nextModel) : [];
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
    setSelectedAccountByAgent((prev) => ({
      ...prev,
      [agent]: accountId,
    }));
  };

  return {
    newOptions,
    setNewOptions,
    selectedAccountByAgent,
    chosenAgentInfo,
    newAccessOffers,
    fallbackNewNonFullAccess,
    effectiveNewAccess,
    newReturnAccess,
    newSelectedAccountId,
    newAccountsEntry,
    newSelectedAccount,
    newModelsEntry,
    newModelState,
    requestNewSessionModels,
    persistNewSessionDefaults,
    handleSelectNewModel,
    handleSelectNewEffort,
    handleSelectNewAccess,
    handleSelectNewAccount,
  };
}
