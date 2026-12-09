// What the pickers list: each agent's models (per account) and accounts, asked for once and
// kept while the page lives.

import type { AccountInfo, Agent, Model } from "../../../shared/sessions";
import type { SessionsClient } from "../client/types";
import { errorText, type StateView } from "./run";
import type { SessionsState } from "./store";

export function modelsCacheKey(agent: Agent, accountId?: string): string {
  return `${agent}:${accountId ?? ""}`;
}

export function createCatalogController({
  client,
  view,
  setState,
}: {
  client: SessionsClient;
  view: StateView;
  setState: (next: SessionsState) => void;
}) {
  const modelPromises = new Map<string, Promise<Model[]>>();
  const accountPromises = new Map<Agent, Promise<AccountInfo[]>>();

  function loadModels(agent: Agent, accountId?: string): Promise<Model[]> {
    const key = modelsCacheKey(agent, accountId);
    const cached = view.state.models[key];
    if (cached?.status === "ready") {
      return Promise.resolve(cached.models);
    }
    const existing = modelPromises.get(key);
    if (existing) return existing;

    setState({
      ...view.state,
      models: {
        ...view.state.models,
        [key]: { status: "loading", models: [] },
      },
    });

    const req = client
      .call("models.get", accountId ? { agent, accountId } : { agent })
      .then((res) => {
        modelPromises.delete(key);
        setState({
          ...view.state,
          models: {
            ...view.state.models,
            [key]: { status: "ready", models: res.models },
          },
        });
        return res.models;
      })
      .catch((error) => {
        modelPromises.delete(key);
        setState({
          ...view.state,
          models: {
            ...view.state.models,
            [key]: { status: "error", models: [], error: errorText(error) },
          },
        });
        throw error;
      });
    modelPromises.set(key, req);
    return req;
  }

  function loadAccounts(agent: Agent): Promise<AccountInfo[]> {
    const cached = view.state.accounts[agent];
    if (cached?.status === "ready") {
      return Promise.resolve(cached.accounts);
    }
    const existing = accountPromises.get(agent);
    if (existing) return existing;

    setState({
      ...view.state,
      accounts: {
        ...view.state.accounts,
        [agent]: { status: "loading", accounts: [] },
      },
    });

    const req = client
      .call("accounts.get", { agent })
      .then((res) => {
        accountPromises.delete(agent);
        setState({
          ...view.state,
          accounts: {
            ...view.state.accounts,
            [agent]: { status: "ready", accounts: res.accounts },
          },
        });
        return res.accounts;
      })
      .catch((error) => {
        accountPromises.delete(agent);
        setState({
          ...view.state,
          accounts: {
            ...view.state.accounts,
            [agent]: {
              status: "error",
              accounts: [],
              error: errorText(error),
            },
          },
        });
        throw error;
      });
    accountPromises.set(agent, req);
    return req;
  }

  return { loadModels, loadAccounts };
}
