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
  /** Counts the times the lists were dropped: an answer to an older ask does not land. */
  let modelsGen = 0;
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

    const gen = modelsGen;
    const req = client
      .call("models.get", accountId ? { agent, accountId } : { agent })
      .then((res) => {
        // Asked before the lists were dropped: the answer is the old CLI's, so it is not kept.
        if (gen !== modelsGen) return res.models;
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
        if (gen === modelsGen) {
          modelPromises.delete(key);
          setState({
            ...view.state,
            models: {
              ...view.state.models,
              [key]: { status: "error", models: [], error: errorText(error) },
            },
          });
        }
        throw error;
      });
    modelPromises.set(key, req);
    return req;
  }

  /**
   * `agents-changed`: the engine dropped its model lists (a CLI was swapped, or an agent changed
   * by itself), so the page drops its own for every agent, and a list asked for before is not
   * kept when it arrives. The next picker, or chip, that needs one reads it again.
   */
  function dropModels(): void {
    modelsGen += 1;
    modelPromises.clear();
    setState({ ...view.state, models: {} });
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

  /**
   * An account was removed from Relay (its limits entry went, `limits-changed` with `removed`), or
   * something names one the held list lacks: the agent's accounts are read again when the page
   * holds them. Each of `ids` the answer lacks is kept as `missing`. The list held stays until the
   * answer replaces it (a failed read keeps it); a read already on its way is waited for first.
   */
  function reloadAccounts(
    agent: Agent,
    ids: readonly string[] = [],
  ): Promise<void> {
    if (!view.state.accounts[agent]) return Promise.resolve();
    const before = accountPromises.get(agent) ?? Promise.resolve();
    const req = before
      .catch(() => {})
      .then(() => client.call("accounts.get", { agent }))
      .then((res) => {
        if (accountPromises.get(agent) === req) accountPromises.delete(agent);
        const known = view.state.accounts[agent]?.missing ?? [];
        const missing = [...new Set([...known, ...ids])].filter(
          (id) => !res.accounts.some((account) => account.id === id),
        );
        setState({
          ...view.state,
          accounts: {
            ...view.state.accounts,
            [agent]: { status: "ready", accounts: res.accounts, missing },
          },
        });
        return res.accounts;
      })
      .catch((error: unknown) => {
        if (accountPromises.get(agent) === req) accountPromises.delete(agent);
        throw error;
      });
    accountPromises.set(agent, req);
    return req.then(
      () => {},
      () => {},
    );
  }

  return { loadModels, loadAccounts, reloadAccounts, dropModels };
}
