// Keeping up with the engine: the envelopes of each batch applied in order against the cursors,
// and the resync (`state.get`, `agents.get`, the open thread again) when one was lost or the
// epoch changed.

import type { Cursor, Envelope } from "../../../shared/sessions";
import {
  SessionsError,
  type Batch,
  type SessionsClient,
} from "../client/types";
import { deleteDraft, newSessionDraftKey } from "../lib/drafts";
import { clearLastThreadId, loadLastThreadId } from "../lib/last-thread";
import type { ChangesController } from "./changes";
import { applyOpenOp, classifyEnvelope, upsertById } from "./envelopes";
import type { FocusController } from "./focus";
import type { ImageCache } from "./images";
import { upsertLimits, type LimitsController } from "./limits";
import type { ClearThreadState } from "./open";
import { reconcilePendingWithItems, removePendingEntry } from "./pending";
import { errorText, type StateView, type StoreRun } from "./run";
import type { SearchController } from "./search";
import type { SessionsState } from "./store";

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
}) {
  let unsubClient: (() => void) | undefined;
  let syncGen = 0;
  let syncing = false;
  let syncBuffer: Batch[] = [];
  let resyncAgain = false;
  let syncPromise: Promise<void> | undefined;

  function applyGlobalOp(current: SessionsState, env: Envelope): SessionsState {
    const cursor: Cursor = { epoch: env.epoch, seq: env.seq };
    switch (env.op) {
      case "project-upsert":
        return {
          ...current,
          cursor,
          projects: upsertById(current.projects, env.project),
        };
      case "project-remove":
        deleteDraft(newSessionDraftKey(env.id));
        return {
          ...current,
          cursor,
          projects: current.projects.filter((p) => p.id !== env.id),
        };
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
        return {
          ...current,
          cursor,
          limits: upsertLimits(current.limits, env.limits),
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
        next = applyGlobalOp(next, env);
        changed = true;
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
              openThread: applyOpenOp(next.openThread, env),
            };
          }
          changed = true;
        }
      }
    }

    if (changed) setState(next);
  }

  async function runSync(includeAgents: boolean): Promise<void> {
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
      const agentsReq = includeAgents
        ? client.call("agents.get", {})
        : Promise.resolve(undefined);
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

      setState({
        ...view.state,
        ready: true,
        loading: false,
        error: undefined,
        projects: stateRes.projects,
        threads: stateRes.threads,
        cursor: stateRes.cursor,
        agents: agentsRes ? agentsRes.agents : view.state.agents,
        openThreadId: nextOpenThreadId,
        openThread: nextOpenThread,
        pending: nextPending,
      });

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
      syncBuffer = [];
      resyncAgain = false;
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
    const p = runSync(true).finally(() => {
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
  }

  function resync(): Promise<void> {
    if (!run.started) return start();
    if (syncing && syncPromise) {
      resyncAgain = true;
      return syncPromise;
    }
    const p = runSync(view.state.agents.length === 0).finally(() => {
      if (syncPromise === p) syncPromise = undefined;
    });
    syncPromise = p;
    return p;
  }

  async function setIncludeArchived(archived: boolean): Promise<void> {
    if (view.state.includeArchived === archived) return;
    setState({ ...view.state, includeArchived: archived });
    await resync();
  }

  return { start, dispose, resync, setIncludeArchived };
}
