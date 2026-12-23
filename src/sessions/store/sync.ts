// Keeping up with the engine: the envelopes of each batch applied in order against the cursors,
// and the resync (`state.get`, `agents.get`, the open thread again) when one was lost or the
// epoch changed.

import type { Agent, Cursor, Envelope } from "../../../shared/sessions";
import {
  SessionsError,
  type Batch,
  type SessionsClient,
} from "../client/types";
import { deleteDraft, newSessionDraftKey } from "../lib/drafts";
import { clearLastThreadId, loadLastThreadId } from "../lib/last-thread";
import type { ChangesController } from "./changes";
import {
  applyOpenOp,
  classifyEnvelope,
  noteNotPassedOn,
  upsertById,
} from "./envelopes";
import type { FocusController } from "./focus";
import type { ImageCache } from "./images";
import { removeLimits, upsertLimits, type LimitsController } from "./limits";
import type { ClearThreadState } from "./open";
import { reconcilePendingWithItems, removePendingEntry } from "./pending";
import { errorText, type StateView, type StoreRun } from "./run";
import type { SearchController } from "./search";
import type { SessionsState } from "./store";

/**
 * `state` without what it keeps for threads not in `known` (a fresh snapshot's, and the open
 * thread): their Changes, what their headers say of them, the open Changes panels, the messages
 * being sent and the answers known not passed on.
 */
export function keepKnownThreads(
  state: SessionsState,
  known: ReadonlySet<string>,
): SessionsState {
  function keep<V>(
    record: Record<string, V>,
    threadOf: (key: string) => string = (key) => key,
  ): Record<string, V> {
    const entries = Object.entries(record);
    const kept = entries.filter(([key]) => known.has(threadOf(key)));
    return kept.length === entries.length ? record : Object.fromEntries(kept);
  }
  return {
    ...state,
    changes: keep(state.changes),
    changesOpen: keep(state.changesOpen),
    summaries: keep(state.summaries),
    pending: keep(state.pending),
    // `threadId:itemId`; the engine's thread ids hold no colon.
    notPassedOn: keep(state.notPassedOn, (key) => key.split(":")[0]),
  };
}

export function createSyncController({
  client,
  view,
  setState,
  run,
  focus,
  search,
  changes,
  limits,
  images,
  clearThreadState,
  dropModels,
  reloadAccounts,
}: {
  client: SessionsClient;
  view: StateView;
  setState: (next: SessionsState) => void;
  run: StoreRun;
  focus: FocusController;
  search: SearchController;
  changes: ChangesController;
  limits: LimitsController;
  images: ImageCache;
  clearThreadState: ClearThreadState;
  /** Forgets every agent's model lists (`agents-changed`). */
  dropModels: () => void;
  /** Reads an agent's accounts again when the page holds them (an account was removed, or one of
   * `ids` is not in the list held). */
  reloadAccounts: (agent: Agent, ids: readonly string[]) => Promise<void>;
}) {
  let unsubClient: (() => void) | undefined;
  let unsubConnection: (() => void) | undefined;
  let syncGen = 0;
  let syncing = false;
  let syncBuffer: Batch[] = [];
  let resyncAgain = false;
  let syncPromise: Promise<void> | undefined;
  /**
   * Counts the reads of the agents (a sync's and those after `agents-changed`): only the newest
   * answer lands.
   */
  let agentsGen = 0;

  function applyGlobalOp(current: SessionsState, env: Envelope): SessionsState {
    const cursor: Cursor = { epoch: env.epoch, seq: env.seq };
    switch (env.op) {
      case "project-upsert":
        return {
          ...current,
          cursor,
          projects: upsertById(current.projects, env.project),
        };
      case "project-remove": {
        deleteDraft(newSessionDraftKey(env.id));
        // Its threads go with it at once, also those whose own removal has not come (a phone's
        // view loses a project closed to phones with everything in it), and the open one closes.
        const gone = new Set(
          current.threads
            .filter((t) => t.projectId === env.id)
            .map((t) => t.id),
        );
        if (current.openThread?.thread?.projectId === env.id)
          gone.add(current.openThread.id);
        let next: SessionsState = {
          ...current,
          cursor,
          projects: current.projects.filter((p) => p.id !== env.id),
        };
        for (const id of gone) next = clearThreadState(next, id, cursor);
        return next;
      }
      case "thread-upsert": {
        const visible = current.includeArchived || !env.thread.archived;
        const threads = visible
          ? upsertById(current.threads, env.thread)
          : current.threads.filter((t) => t.id !== env.thread.id);
        return { ...current, cursor, threads };
      }
      case "thread-remove":
        return clearThreadState(current, env.id, cursor);
      case "limits-changed":
        // With `removed` the entry is gone: it leaves the row, an open popover and the composer's
        // line at once.
        return {
          ...current,
          cursor,
          limits: env.removed
            ? removeLimits(current.limits, env.limits)
            : upsertLimits(current.limits, env.limits),
        };
      case "item-upsert": {
        let pending = current.pending;
        if (env.item.type === "user-message" && env.item.clientMsgId) {
          pending = removePendingEntry(
            pending,
            env.item.threadId,
            env.item.clientMsgId,
          );
        }
        return { ...current, cursor, pending };
      }
      default:
        return { ...current, cursor };
    }
  }

  /**
   * The Claude account `env` names when the accounts must be read again for it: its limits entry
   * went (the account was removed from Relay, or closed to this phone), or a thread or a limits
   * entry names one the held list lacks (it was added, or opened to this phone, since). A thread
   * of an account already known to be removed asks for nothing.
   */
  function accountToRead(
    env: Envelope,
    state: SessionsState,
  ): string | undefined {
    const named =
      env.op === "limits-changed"
        ? env.limits
        : env.op === "thread-upsert"
          ? env.thread
          : undefined;
    const id = named?.agent === "claude" ? named.accountId : undefined;
    if (id === undefined) return undefined;
    if (env.op === "limits-changed" && env.removed) return id;
    const held = state.accounts.claude;
    if (held?.status !== "ready") return undefined;
    if (held.accounts.some((account) => account.id === id)) return undefined;
    return env.op === "thread-upsert" && held.missing?.includes(id)
      ? undefined
      : id;
  }

  function handleBatch(batch: Batch): void {
    applyBatch(batch);
    changes.flush();
  }

  function applyBatch(batch: Batch): void {
    if (!run.started) return;
    if (syncing) {
      if (!Array.isArray(batch)) {
        resyncAgain = true;
      } else {
        syncBuffer.push(batch);
      }
      return;
    }

    if (!Array.isArray(batch)) {
      if (batch.resync) void resync();
      return;
    }

    let next = view.state;
    let changed = false;
    let agentsChanged = false;
    const accountIds = new Set<string>();

    for (const env of batch) {
      if (!next.cursor) continue;

      const globalAction = classifyEnvelope(next.cursor, env);
      if (globalAction === "resync") {
        if (changed) setState(next);
        void resync();
        return;
      }
      if (globalAction === "apply") {
        changes.observe(env, next);
        limits.observe(env);
        search.observe(env);
        next = applyGlobalOp(next, env);
        changed = true;
        if (env.op === "agents-changed") agentsChanged = true;
        const accountId = accountToRead(env, next);
        if (accountId !== undefined) accountIds.add(accountId);
      }

      if (run.openInFlight) {
        run.openBuffer.push(env);
      } else if (next.openThread) {
        const openAction = classifyEnvelope(next.openThread.cursor, env);
        if (openAction === "resync") {
          if (changed) setState(next);
          void resync();
          return;
        }
        if (openAction === "apply") {
          if (env.op === "thread-remove" && env.id === next.openThread.id) {
            next = clearThreadState(next, env.id);
          } else {
            next = {
              ...next,
              notPassedOn: noteNotPassedOn(
                next.notPassedOn,
                next.openThread,
                env,
              ),
              openThread: applyOpenOp(next.openThread, env),
            };
          }
          changed = true;
        }
      }
    }

    if (changed) setState(next);
    // Once per batch, however many it held: the page's model lists go (the engine dropped its
    // own) and the engine's agents are read again, and so are the limits (the entries of a
    // replaced CLI or a removed account go with the answer).
    if (agentsChanged) {
      dropModels();
      void reloadAgents();
      limits.reload().catch(() => {});
    }
    if (accountIds.size > 0) void reloadAccounts("claude", [...accountIds]);
  }

  /**
   * `agents-changed`: a CLI was set, or an agent's capabilities changed by themselves. The agents
   * are read again and replace the ones held; nothing else changes (the open thread, what the
   * owner typed). Only the last read lands; a failed one keeps what is there.
   */
  async function reloadAgents(): Promise<void> {
    const gen = ++agentsGen;
    try {
      const { agents, defaultAccess } = await client.call("agents.get", {});
      if (gen !== agentsGen || !run.started) return;
      setState({ ...view.state, agents, defaultAccess });
    } catch {
      // The next `agents-changed`, or the next start, reads them again.
    }
  }

  /**
   * A stream that opens again after it broke reads the agents again: the host ends a device's
   * streams when something `agents.get` answers changed without an operation of its own (the
   * owner's default access), and the stream that comes back may continue from its cursor.
   */
  function watchConnection(): (() => void) | undefined {
    const connection = client.connection;
    if (!connection) return undefined;
    let last = connection.get();
    return connection.subscribe((next) => {
      const was = last;
      last = next;
      if (next === "open" && was === "reconnecting" && !syncing) {
        void reloadAgents();
      }
    });
  }

  async function runSync(): Promise<void> {
    const gen = ++syncGen;
    run.openGen += 1;
    run.openInFlight = false;
    run.openBuffer = [];
    syncing = true;
    syncBuffer = [];
    resyncAgain = false;

    const targetThreadId = view.state.openThreadId;
    const archived = view.state.includeArchived;
    // What is known about limits, without making the engine read again (an operation may have
    // been missed before a resync); a failure leaves what is there.
    limits.load().catch(() => {});

    setState({
      ...view.state,
      loading: !view.state.ready,
      error: undefined,
    });

    try {
      const stateReq = client.call("state.get", { archived });
      // Every sync reads the agents: an `agents-changed` lost in a gap is not missed. Once some
      // are held, a failed read keeps them; before that it fails the sync, as the start always did.
      const agentsAt = ++agentsGen;
      const holding = view.state.agents.length > 0;
      const agentsReq = client.call("agents.get", {}).catch((error) => {
        if (holding) return undefined;
        throw error;
      });
      const openReq = targetThreadId
        ? client.call("thread.open", { id: targetThreadId }).catch((err) => {
            if (err instanceof SessionsError && err.code === "not-found") {
              return null;
            }
            throw err;
          })
        : Promise.resolve(undefined);

      const [stateRes, agentsRes, openRes] = await Promise.all([
        stateReq,
        agentsReq,
        openReq,
      ]);
      if (gen !== syncGen || !run.started) return;

      let nextPending = view.state.pending;
      let nextOpenThreadId = view.state.openThreadId;
      let nextOpenThread = view.state.openThread;

      if (targetThreadId && view.state.openThreadId === targetThreadId) {
        if (openRes === null) {
          if (loadLastThreadId() === targetThreadId) clearLastThreadId();
          nextOpenThreadId = undefined;
          nextOpenThread = undefined;
        } else if (openRes) {
          if (openRes.cursor.epoch !== stateRes.cursor.epoch) {
            resyncAgain = true;
          }
          nextPending = reconcilePendingWithItems(
            nextPending,
            targetThreadId,
            openRes.items,
          );
          nextOpenThread = {
            id: targetThreadId,
            thread: openRes.thread,
            items: openRes.items,
            queued: openRes.queued,
            more: openRes.more,
            cursor: openRes.cursor,
            loading: false,
            loadingMore: false,
          };
        }
      }

      // Only what the snapshot holds stays: a thread it lacks (removed, or no longer this
      // device's to see) leaves the search results and every cache, even when its removal never
      // came. The open thread stays when the engine answered it (an archived one, say).
      const known = new Set(stateRes.threads.map((thread) => thread.id));
      if (nextOpenThread) known.add(nextOpenThread.id);
      // The thread that was open too: a read of its folder may still be on its way.
      const held = new Set([
        ...Object.keys(view.state.changes),
        ...Object.keys(view.state.summaries),
        ...(targetThreadId ? [targetThreadId] : []),
      ]);
      for (const id of held) if (!known.has(id)) changes.forget(id);
      if (view.state.openThread && !nextOpenThread) images.clear();

      const beforeSync = view.state;
      setState(
        keepKnownThreads(
          {
            ...view.state,
            ready: true,
            loading: false,
            error: undefined,
            projects: stateRes.projects,
            threads: stateRes.threads,
            cursor: stateRes.cursor,
            // A read after `agents-changed` that began later wins over this one.
            ...(agentsRes && agentsAt === agentsGen
              ? {
                  agents: agentsRes.agents,
                  defaultAccess: agentsRes.defaultAccess,
                }
              : {}),
            openThreadId: nextOpenThreadId,
            openThread: nextOpenThread,
            pending: nextPending,
          },
          known,
        ),
      );
      search.resynced(known);
      // A restore missed in a gap still makes the Changes read before it stale.
      changes.resynced(beforeSync);

      // The engine may hold a new subscription after a resync: it is told again what is in view.
      focus.resend();
      const buffered = syncBuffer;
      const again = resyncAgain;
      syncBuffer = [];
      resyncAgain = false;
      syncing = false;

      if (again) {
        await resync();
        return;
      }

      for (const batch of buffered) {
        handleBatch(batch);
        if (syncing) break;
      }
    } catch (error) {
      if (gen !== syncGen || !run.started) return;
      syncing = false;
      // Nothing buffered is applied without its snapshot, and the stream forgets where it was:
      // its next connection takes a fresh snapshot rather than continuing past what was dropped.
      syncBuffer = [];
      resyncAgain = false;
      client.forgetCursor?.();
      setState({
        ...view.state,
        loading: false,
        error: errorText(error),
      });
    }
  }

  function start(): Promise<void> {
    if (run.started && syncPromise) return syncPromise;
    run.started = true;
    unsubClient?.();
    unsubClient = client.subscribe(handleBatch);
    unsubConnection?.();
    unsubConnection = watchConnection();
    const p = runSync().finally(() => {
      if (syncPromise === p) syncPromise = undefined;
    });
    syncPromise = p;
    return p;
  }

  function dispose(): void {
    focus.dispose();
    search.dispose();
    run.started = false;
    changes.dispose();
    limits.dispose();
    images.clear();
    syncGen += 1;
    run.openGen += 1;
    syncing = false;
    syncBuffer = [];
    resyncAgain = false;
    run.openInFlight = false;
    run.openBuffer = [];
    syncPromise = undefined;
    unsubClient?.();
    unsubClient = undefined;
    unsubConnection?.();
    unsubConnection = undefined;
  }

  function resync(): Promise<void> {
    if (!run.started) return start();
    if (syncing && syncPromise) {
      resyncAgain = true;
      return syncPromise;
    }
    const p = runSync().finally(() => {
      if (syncPromise === p) syncPromise = undefined;
    });
    syncPromise = p;
    return p;
  }

  /**
   * A project's folder that was not there may be back (a disk plugged in again), and the engine
   * says so only when asked. Only that mark is taken: everything else has its own operations.
   */
  async function lookForFolders(): Promise<void> {
    if (!view.state.projects.some((project) => project.missing)) return;
    const gen = syncGen;
    const answer = await client.call("state.get", {}).catch(() => undefined);
    // A sync since then, or a page left and opened again, knows better.
    if (!answer || gen !== syncGen || !run.started) return;
    const back = new Set(
      answer.projects.filter((p) => !p.missing).map((p) => p.id),
    );
    if (!view.state.projects.some((p) => p.missing && back.has(p.id))) return;
    setState({
      ...view.state,
      projects: view.state.projects.map((project) => {
        if (!back.has(project.id)) return project;
        const { missing: _, ...there } = project;
        return there;
      }),
    });
  }

  async function setIncludeArchived(archived: boolean): Promise<void> {
    if (view.state.includeArchived === archived) return;
    setState({ ...view.state, includeArchived: archived });
    await resync();
  }

  return { start, dispose, resync, lookForFolders, setIncludeArchived };
}
