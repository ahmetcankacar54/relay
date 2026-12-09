import type {
  AccountInfo,
  Agent,
  AgentInfo,
  ApprovalChoice,
  Changes,
  Cursor,
  Envelope,
  Item,
  Limits,
  Message,
  Model,
  Project,
  SessionsMethods,
  Thread,
  TurnOptions,
} from "../../../shared/sessions";
import {
  SessionsError,
  type Batch,
  type SessionsClient,
} from "../client/types";
import { randomUuid } from "../id";
import { deleteDraft, newSessionDraftKey, threadDraftKey } from "../lib/drafts";
import { clearLastThreadId, loadLastThreadId } from "../lib/last-thread";
import { isActiveThreadState } from "../lib/threads";
import {
  createChangesController,
  systemClock,
  withoutThreadChanges,
  type ChangesEntry,
  type StoreClock,
} from "./changes";
import { createExternalController, type ExternalController } from "./external";
import { createFocusController } from "./focus";
import { createImageCache, type ImageCache } from "./images";
import { openAtItem } from "./jump";
import { createLimitsController, upsertLimits } from "./limits";
import {
  EMPTY_SEARCH,
  createSearchController,
  type SearchState,
} from "./search";

export interface PendingMessage {
  clientMsgId: string;
  threadId: string;
  text: string;
  attachments: string[];
  options?: TurnOptions;
  status: "sending" | "failed";
  error?: string;
}

export interface OpenThreadState {
  id: string;
  thread?: Thread;
  items: Item[];
  queued: Message[];
  more: boolean;
  /** Newer items exist than are loaded: the thread was opened at an older item (B6a's `around`). */
  moreAfter?: boolean;
  cursor: Cursor;
  loading: boolean;
  loadingMore: boolean;
  loadingLater?: boolean;
  /** The item the thread was opened at from a search result: scrolled to and marked once per
   * `key`. `found` is false when it could not be loaded and `itemId` is the nearest loaded one. */
  jump?: { itemId: string; found: boolean; key: number };
  error?: string;
}

export interface ModelsCacheEntry {
  status: "loading" | "ready" | "error";
  models: Model[];
  error?: string;
}

export interface AccountsCacheEntry {
  status: "loading" | "ready" | "error";
  accounts: AccountInfo[];
  error?: string;
}

export interface SessionsState {
  ready: boolean;
  loading: boolean;
  error?: string;
  cursor?: Cursor;
  includeArchived: boolean;
  projects: Project[];
  threads: Thread[];
  openThreadId?: string;
  openThread?: OpenThreadState;
  pending: Record<string, PendingMessage[]>;
  agents: AgentInfo[];
  models: Record<string, ModelsCacheEntry>;
  accounts: Partial<Record<Agent, AccountsCacheEntry>>;
  /** What `changes.get` last answered, per thread. */
  changes: Record<string, ChangesEntry>;
  /** Threads whose Changes panel is open; kept while the page lives, never stored. */
  changesOpen: Record<string, boolean>;
  /** What `limits.get` and `limits-changed` say, one entry per agent and account. */
  limits: Limits[];
  /** The search field's words and what the engine found inside messages. */
  search: SearchState;
}

export interface SessionsStoreOptions {
  /** Time and timers; the system's by default. */
  clock?: StoreClock;
  /** What the open thread's images may hold in memory (30 MB by default). */
  imageCacheBytes?: number;
}

export interface SendResult {
  clientMsgId: string;
  ok: boolean;
  queued?: boolean;
  error?: string;
}

export interface SessionsStore {
  readonly client: SessionsClient;
  /** The open thread's message images; emptied whenever another thread opens or it closes. */
  readonly images: ImageCache;
  /** Sessions started elsewhere: listing them for a project and taking one over. */
  readonly external: ExternalController;
  getSnapshot(): SessionsState;
  subscribe(listener: () => void): () => void;
  start(): Promise<void>;
  dispose(): void;
  resync(): Promise<void>;
  setIncludeArchived(archived: boolean): Promise<void>;
  openThread(id: string): Promise<void>;
  /** Opens a thread at one of its items (a search result), loading the page that holds it. */
  openThreadAt(id: string, itemId: string): Promise<void>;
  closeThread(): void;
  loadEarlier(): Promise<void>;
  /** Loads the items after the loaded ones, when the thread was opened at an older item. */
  loadLater(): Promise<void>;
  /** The window was shown or hidden: the engine is told what is in view (`thread.focus`). */
  setVisible(visible: boolean): void;
  /** Marks a thread unread; kept even while it stays in view. */
  markUnread(id: string): Promise<Thread>;
  /** The search field's text changed: titles filter at once, messages are asked for. */
  setSearchQuery(query: string): void;
  addProject(path: string): Promise<Project>;
  removeProject(id: string): Promise<void>;
  createThread(
    params: SessionsMethods["thread.create"]["params"],
  ): Promise<Thread>;
  updateThread(
    params: SessionsMethods["thread.update"]["params"],
  ): Promise<Thread>;
  removeThread(id: string): Promise<void>;
  send(
    threadId: string,
    text: string,
    options?: TurnOptions,
    attachments?: string[],
  ): Promise<SendResult>;
  retrySend(threadId: string, clientMsgId: string): Promise<SendResult>;
  dismissPending(threadId: string, clientMsgId: string): void;
  stop(threadId: string): Promise<void>;
  /** `full`: the owner confirmed full access again for the waiting message that runs next. */
  resume(threadId: string, options?: { full?: boolean }): Promise<void>;
  answerApproval(
    threadId: string,
    itemId: string,
    choice: ApprovalChoice,
  ): Promise<void>;
  answerQuestion(
    threadId: string,
    itemId: string,
    answer: string,
  ): Promise<void>;
  removeQueued(threadId: string, messageId: string): Promise<void>;
  loadModels(agent: Agent, accountId?: string): Promise<Model[]>;
  loadAccounts(agent: Agent): Promise<AccountInfo[]>;
  /** Asks for a thread's changes; a call while one runs joins it. */
  loadChanges(threadId: string): Promise<Changes>;
  /** Opens or closes a thread's Changes panel; opening it while the thread is open fetches. */
  setChangesOpen(threadId: string, open: boolean): void;
  /** Asks for what the engine knows about limits, without making it read again. */
  loadLimits(): Promise<Limits[]>;
  /** The Limits popover opened or closed: only while it is open are fresh numbers asked for. */
  setLimitsOpen(open: boolean): void;
}

export function modelsCacheKey(agent: Agent, accountId?: string): string {
  return `${agent}:${accountId ?? ""}`;
}

function errorText(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

/**
 * Decides how an envelope relates to a cursor: another epoch means resync; `seq` at or below the
 * cursor means ignore; `prev` above the cursor means an envelope was lost (resync); otherwise
 * apply regardless of how far `seq` jumped.
 */
function classifyEnvelope(
  cursor: Cursor,
  env: Envelope,
): "apply" | "ignore" | "resync" {
  if (env.epoch !== cursor.epoch) return "resync";
  if (env.seq <= cursor.seq) return "ignore";
  if (env.prev !== undefined && env.prev > cursor.seq) return "resync";
  return "apply";
}

function upsertById<T extends { id: string }>(
  list: readonly T[],
  next: T,
): T[] {
  const idx = list.findIndex((item) => item.id === next.id);
  if (idx < 0) return [...list, next];
  const copy = [...list];
  copy[idx] = next;
  return copy;
}

function upsertItemSorted(items: readonly Item[], next: Item): Item[] {
  const idx = items.findIndex((item) => item.id === next.id);
  if (idx >= 0) {
    const copy = [...items];
    copy[idx] = next;
    return copy;
  }
  if (items.length === 0 || items[items.length - 1].seq <= next.seq) {
    return [...items, next];
  }
  const copy = [...items];
  const insertAt = copy.findIndex((item) => item.seq > next.seq);
  copy.splice(insertAt < 0 ? copy.length : insertAt, 0, next);
  return copy;
}

function applyAppendToItems(
  items: readonly Item[],
  itemId: string,
  field: "text" | "output",
  chunk: string,
): Item[] | undefined {
  const idx = items.findIndex((item) => item.id === itemId);
  if (idx < 0) return undefined;
  const item = items[idx];
  if (
    field === "text" &&
    (item.type === "assistant-message" || item.type === "reasoning")
  ) {
    const copy = [...items];
    copy[idx] = { ...item, text: item.text + chunk };
    return copy;
  }
  if (field === "output" && item.type === "tool-call") {
    const copy = [...items];
    copy[idx] = { ...item, output: (item.output ?? "") + chunk };
    return copy;
  }
  return undefined;
}

function removePendingEntry(
  pending: Record<string, PendingMessage[]>,
  threadId: string,
  clientMsgId: string,
): Record<string, PendingMessage[]> {
  const list = pending[threadId];
  if (!list || !list.some((p) => p.clientMsgId === clientMsgId)) return pending;
  const nextList = list.filter((p) => p.clientMsgId !== clientMsgId);
  const copy = { ...pending };
  if (nextList.length === 0) delete copy[threadId];
  else copy[threadId] = nextList;
  return copy;
}

function reconcilePendingWithItems(
  pending: Record<string, PendingMessage[]>,
  threadId: string,
  items: readonly Item[],
): Record<string, PendingMessage[]> {
  const list = pending[threadId];
  if (!list || list.length === 0) return pending;
  const storedIds = new Set<string>();
  for (const item of items) {
    if (item.type === "user-message" && item.clientMsgId) {
      storedIds.add(item.clientMsgId);
    }
  }
  if (storedIds.size === 0) return pending;
  const nextList = list.filter((entry) => !storedIds.has(entry.clientMsgId));
  if (nextList.length === list.length) return pending;
  const copy = { ...pending };
  if (nextList.length === 0) delete copy[threadId];
  else copy[threadId] = nextList;
  return copy;
}

export function createSessionsStore(
  client: SessionsClient,
  options: SessionsStoreOptions = {},
): SessionsStore {
  let state: SessionsState = {
    ready: false,
    loading: false,
    includeArchived: false,
    projects: [],
    threads: [],
    pending: {},
    agents: [],
    models: {},
    accounts: {},
    changes: {},
    changesOpen: {},
    limits: [],
    search: EMPTY_SEARCH,
  };

  const listeners = new Set<() => void>();
  const modelPromises = new Map<string, Promise<Model[]>>();
  const accountPromises = new Map<Agent, Promise<AccountInfo[]>>();

  let started = false;
  let unsubClient: (() => void) | undefined;
  let syncGen = 0;
  let openGen = 0;
  let syncing = false;
  let syncBuffer: Batch[] = [];
  let resyncAgain = false;
  let syncPromise: Promise<void> | undefined;
  let openInFlight = false;
  let openBuffer: Envelope[] = [];

  const focus = createFocusController({
    client,
    clock: options.clock ?? systemClock,
    getState: () => state,
    live: () => started,
  });

  function setState(next: SessionsState): void {
    state = next;
    for (const listener of [...listeners]) {
      listener();
    }
    focus.sync();
  }

  const search = createSearchController({
    client,
    clock: options.clock ?? systemClock,
    getState: () => state,
    setState,
    live: () => started,
  });

  const changes = createChangesController({
    client,
    clock: options.clock ?? systemClock,
    getState: () => state,
    setState,
    live: () => started,
  });

  const limits = createLimitsController({
    client,
    clock: options.clock ?? systemClock,
    getState: () => state,
    setState,
    live: () => started,
  });

  const images = createImageCache({
    client,
    ...(options.imageCacheBytes !== undefined
      ? { maxBytes: options.imageCacheBytes }
      : {}),
  });

  function applyOpenOp(open: OpenThreadState, env: Envelope): OpenThreadState {
    const nextCursor: Cursor = { epoch: env.epoch, seq: env.seq };
    switch (env.op) {
      case "item-upsert": {
        if (env.item.threadId !== open.id) {
          return { ...open, cursor: nextCursor };
        }
        const last = open.items[open.items.length - 1];
        if (
          open.moreAfter &&
          (!last || env.item.seq > last.seq) &&
          !open.items.some((item) => item.id === env.item.id)
        ) {
          // Newer than the loaded window: it comes with "Show later".
          return { ...open, cursor: nextCursor };
        }
        const items = upsertItemSorted(open.items, env.item);
        const clientMsgId =
          env.item.type === "user-message" ? env.item.clientMsgId : undefined;
        const queued = clientMsgId
          ? open.queued.filter((m) => m.id !== clientMsgId)
          : open.queued;
        return { ...open, items, queued, cursor: nextCursor };
      }
      case "item-append": {
        if (env.threadId !== open.id) {
          return { ...open, cursor: nextCursor };
        }
        // Append for an item the store does not hold is ignored (comes whole on next snapshot/upsert).
        const nextItems = applyAppendToItems(
          open.items,
          env.itemId,
          env.field,
          env.chunk,
        );
        return nextItems
          ? { ...open, items: nextItems, cursor: nextCursor }
          : { ...open, cursor: nextCursor };
      }
      case "thread-upsert": {
        if (env.thread.id !== open.id) {
          return { ...open, cursor: nextCursor };
        }
        return { ...open, thread: env.thread, cursor: nextCursor };
      }
      case "item-remove": {
        if (env.threadId !== open.id) {
          return { ...open, cursor: nextCursor };
        }
        return {
          ...open,
          items: open.items.filter((i) => i.id !== env.itemId),
          cursor: nextCursor,
        };
      }
      default:
        return { ...open, cursor: nextCursor };
    }
  }

  function clearThreadState(
    current: SessionsState,
    id: string,
    cursor?: Cursor,
  ): SessionsState {
    deleteDraft(threadDraftKey(id));
    if (loadLastThreadId() === id) clearLastThreadId();
    changes.forget(id);
    current = withoutThreadChanges(current, id);
    const threads = current.threads.filter((t) => t.id !== id);
    const removingOpen =
      current.openThreadId === id || current.openThread?.id === id;
    if (removingOpen) {
      openGen += 1;
      openInFlight = false;
      openBuffer = [];
      images.clear();
    }
    let pending = current.pending;
    if (pending[id]) {
      pending = { ...pending };
      delete pending[id];
    }
    return {
      ...current,
      ...(cursor ? { cursor } : {}),
      threads,
      pending,
      ...(removingOpen
        ? { openThreadId: undefined, openThread: undefined }
        : {}),
    };
  }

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
    if (!started) return;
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

    let next = state;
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

      if (openInFlight) {
        openBuffer.push(env);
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
    openGen += 1;
    openInFlight = false;
    openBuffer = [];
    syncing = true;
    syncBuffer = [];
    resyncAgain = false;

    const targetThreadId = state.openThreadId;
    const archived = state.includeArchived;
    // What is known about limits, without making the engine read again (an operation may have
    // been missed before a resync); a failure leaves what is there.
    limits.load().catch(() => {});

    setState({
      ...state,
      loading: !state.ready,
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
      if (gen !== syncGen || !started) return;

      let nextPending = state.pending;
      let nextOpenThreadId = state.openThreadId;
      let nextOpenThread = state.openThread;

      if (targetThreadId && state.openThreadId === targetThreadId) {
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
        ...state,
        ready: true,
        loading: false,
        error: undefined,
        projects: stateRes.projects,
        threads: stateRes.threads,
        cursor: stateRes.cursor,
        agents: agentsRes ? agentsRes.agents : state.agents,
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
      if (gen !== syncGen || !started) return;
      syncing = false;
      syncBuffer = [];
      resyncAgain = false;
      setState({
        ...state,
        loading: false,
        error: errorText(error),
      });
    }
  }

  function start(): Promise<void> {
    if (started && syncPromise) return syncPromise;
    started = true;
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
    started = false;
    changes.dispose();
    limits.dispose();
    images.clear();
    syncGen += 1;
    openGen += 1;
    syncing = false;
    syncBuffer = [];
    resyncAgain = false;
    openInFlight = false;
    openBuffer = [];
    syncPromise = undefined;
    unsubClient?.();
    unsubClient = undefined;
  }

  function resync(): Promise<void> {
    if (!started) return start();
    if (syncing && syncPromise) {
      resyncAgain = true;
      return syncPromise;
    }
    const p = runSync(state.agents.length === 0).finally(() => {
      if (syncPromise === p) syncPromise = undefined;
    });
    syncPromise = p;
    return p;
  }

  async function setIncludeArchived(archived: boolean): Promise<void> {
    if (state.includeArchived === archived) return;
    setState({ ...state, includeArchived: archived });
    await resync();
  }

  async function openThread(id: string, around?: string): Promise<void> {
    const gen = ++openGen;
    openInFlight = true;
    openBuffer = [];

    const existing = state.openThread?.id === id ? state.openThread : undefined;
    if (state.openThreadId !== id) images.clear();
    setState({
      ...state,
      openThreadId: id,
      openThread: existing
        ? { ...existing, loading: true, error: undefined }
        : undefined,
    });
    changes.threadOpened(id);

    try {
      const res = await client
        .call("thread.open", around ? { id, around } : { id })
        .catch((error: unknown) => {
          // An engine from before B6a refuses `around`, as it does an item it no longer has: the
          // newest page then, and the caller pages back to the item.
          if (
            around &&
            error instanceof SessionsError &&
            error.code === "invalid"
          ) {
            return client.call("thread.open", { id });
          }
          throw error;
        });
      if (gen !== openGen || !started) return;

      openInFlight = false;
      const buffered = openBuffer;
      openBuffer = [];

      if (state.cursor && res.cursor.epoch !== state.cursor.epoch) {
        await resync();
        return;
      }

      let open: OpenThreadState = {
        id,
        thread: res.thread,
        items: res.items,
        queued: res.queued,
        more: res.more,
        moreAfter: res.moreAfter === true,
        cursor: res.cursor,
        loading: false,
        loadingMore: false,
      };

      let needResync = false;
      for (const env of buffered) {
        const action = classifyEnvelope(open.cursor, env);
        if (action === "resync") {
          needResync = true;
          break;
        }
        if (action === "apply") {
          if (env.op === "thread-remove" && env.id === id) {
            setState(clearThreadState(state, id));
            return;
          }
          open = applyOpenOp(open, env);
        }
      }

      let threads = state.threads;
      if (
        !state.cursor ||
        res.cursor.seq >= state.cursor.seq ||
        !threads.some((t) => t.id === res.thread.id)
      ) {
        const visible = state.includeArchived || !res.thread.archived;
        if (visible) threads = upsertById(threads, res.thread);
      }

      const pending = reconcilePendingWithItems(state.pending, id, open.items);
      setState({
        ...state,
        threads,
        openThreadId: id,
        openThread: open,
        pending,
      });

      if (needResync) {
        await resync();
      }
    } catch (error) {
      if (gen !== openGen || !started) return;
      openInFlight = false;
      openBuffer = [];
      if (error instanceof SessionsError && error.code === "not-found") {
        setState(clearThreadState(state, id));
        return;
      }
      setState({
        ...state,
        openThreadId: id,
        openThread:
          state.openThread?.id === id
            ? { ...state.openThread, loading: false, error: errorText(error) }
            : {
                id,
                items: [],
                queued: [],
                more: false,
                cursor: state.cursor ?? { epoch: "", seq: 0 },
                loading: false,
                loadingMore: false,
                error: errorText(error),
              },
      });
    }
  }

  function closeThread(): void {
    openGen += 1;
    openInFlight = false;
    openBuffer = [];
    if (state.openThreadId === undefined && state.openThread === undefined) {
      return;
    }
    images.clear();
    setState({ ...state, openThreadId: undefined, openThread: undefined });
  }

  async function loadEarlier(): Promise<void> {
    const open = state.openThread;
    if (!open || !open.more || open.loadingMore || open.items.length === 0) {
      return;
    }
    const threadId = open.id;
    const before = open.items[0].seq;
    const gen = openGen;

    setState({
      ...state,
      openThread: { ...open, loadingMore: true, error: undefined },
    });

    try {
      const res = await client.call("thread.open", { id: threadId, before });
      if (gen !== openGen || state.openThread?.id !== threadId) return;

      const current = state.openThread;
      const seen = new Set(current.items.map((i) => i.id));
      const older = res.items.filter((i) => !seen.has(i.id));
      setState({
        ...state,
        openThread: {
          ...current,
          items: [...older, ...current.items],
          more: res.more,
          loadingMore: false,
        },
      });
    } catch (error) {
      if (gen !== openGen || state.openThread?.id !== threadId) return;
      setState({
        ...state,
        openThread: {
          ...state.openThread,
          loadingMore: false,
          error: errorText(error),
        },
      });
    }
  }

  async function loadLater(): Promise<void> {
    const open = state.openThread;
    if (
      !open ||
      !open.moreAfter ||
      open.loadingLater ||
      open.items.length === 0
    ) {
      return;
    }
    const threadId = open.id;
    const after = open.items[open.items.length - 1].seq;
    const gen = openGen;

    setState({
      ...state,
      openThread: { ...open, loadingLater: true, error: undefined },
    });

    try {
      const res = await client.call("thread.open", { id: threadId, after });
      if (gen !== openGen || state.openThread?.id !== threadId) return;

      const current = state.openThread;
      const seen = new Set(current.items.map((i) => i.id));
      const newer = res.items.filter((i) => !seen.has(i.id));
      setState({
        ...state,
        openThread: {
          ...current,
          items: [...current.items, ...newer],
          moreAfter: res.moreAfter === true,
          loadingLater: false,
        },
      });
    } catch (error) {
      if (gen !== openGen || state.openThread?.id !== threadId) return;
      setState({
        ...state,
        openThread: {
          ...state.openThread,
          loadingLater: false,
          error: errorText(error),
        },
      });
    }
  }

  async function performSend(
    entry: PendingMessage,
    trackedInPending: boolean,
  ): Promise<SendResult> {
    try {
      const res = await client.call("thread.send", {
        id: entry.threadId,
        clientMsgId: entry.clientMsgId,
        text: entry.text,
        ...(entry.attachments.length > 0
          ? { attachments: entry.attachments }
          : {}),
        ...(entry.options ? { options: entry.options } : {}),
      });

      if (res.queued) {
        const nextPending = trackedInPending
          ? removePendingEntry(state.pending, entry.threadId, entry.clientMsgId)
          : state.pending;
        let nextOpen = state.openThread;
        if (nextOpen && nextOpen.id === entry.threadId) {
          const alreadyStored = nextOpen.items.some(
            (i) =>
              i.type === "user-message" && i.clientMsgId === res.message.id,
          );
          if (
            !alreadyStored &&
            !nextOpen.queued.some((m) => m.id === res.message.id)
          ) {
            nextOpen = {
              ...nextOpen,
              queued: [...nextOpen.queued, res.message],
            };
          }
        }
        if (nextPending !== state.pending || nextOpen !== state.openThread) {
          setState({ ...state, pending: nextPending, openThread: nextOpen });
        }
      }
      return { clientMsgId: entry.clientMsgId, ok: true, queued: res.queued };
    } catch (error) {
      const message = errorText(error);
      if (trackedInPending) {
        const list = state.pending[entry.threadId];
        if (list) {
          const idx = list.findIndex(
            (p) => p.clientMsgId === entry.clientMsgId,
          );
          if (idx >= 0) {
            const updated = [...list];
            updated[idx] = {
              ...updated[idx],
              status: "failed",
              error: message,
            };
            setState({
              ...state,
              pending: { ...state.pending, [entry.threadId]: updated },
            });
          }
        }
      }
      return { clientMsgId: entry.clientMsgId, ok: false, error: message };
    }
  }

  async function send(
    threadId: string,
    text: string,
    options?: TurnOptions,
    attachments: string[] = [],
  ): Promise<SendResult> {
    const clientMsgId = randomUuid();
    const entry: PendingMessage = {
      clientMsgId,
      threadId,
      text,
      attachments: [...attachments],
      ...(options ? { options } : {}),
      status: "sending",
    };
    const targetThread =
      state.openThread?.id === threadId
        ? (state.openThread.thread ??
          state.threads.find((t) => t.id === threadId))
        : state.threads.find((t) => t.id === threadId);
    if (state.openThread?.id === threadId && state.openThread.moreAfter) {
      // The message lands at the end: show the end, as a thread opened normally does.
      void openThread(threadId);
    }
    const trackPending =
      !targetThread || !isActiveThreadState(targetThread.state);
    if (trackPending) {
      const prev = state.pending[threadId] ?? [];
      setState({
        ...state,
        pending: { ...state.pending, [threadId]: [...prev, entry] },
      });
    }
    return performSend(entry, trackPending);
  }

  async function retrySend(
    threadId: string,
    clientMsgId: string,
  ): Promise<SendResult> {
    const list = state.pending[threadId];
    const idx = list?.findIndex((p) => p.clientMsgId === clientMsgId) ?? -1;
    if (!list || idx < 0) {
      return { clientMsgId, ok: false, error: "Pending message not found." };
    }
    const retrying: PendingMessage = {
      ...list[idx],
      status: "sending",
      error: undefined,
    };
    const updated = [...list];
    updated[idx] = retrying;
    setState({
      ...state,
      pending: { ...state.pending, [threadId]: updated },
    });
    return performSend(retrying, true);
  }

  function dismissPending(threadId: string, clientMsgId: string): void {
    const nextPending = removePendingEntry(
      state.pending,
      threadId,
      clientMsgId,
    );
    if (nextPending !== state.pending) {
      setState({ ...state, pending: nextPending });
    }
  }

  async function addProject(path: string): Promise<Project> {
    const { project } = await client.call("project.add", { path });
    return project;
  }

  async function removeProject(id: string): Promise<void> {
    await client.call("project.remove", { id });
    deleteDraft(newSessionDraftKey(id));
  }

  async function createThread(
    params: SessionsMethods["thread.create"]["params"],
  ): Promise<Thread> {
    const { thread } = await client.call("thread.create", params);
    return thread;
  }

  async function updateThread(
    params: SessionsMethods["thread.update"]["params"],
  ): Promise<Thread> {
    const { thread } = await client.call("thread.update", params);
    return thread;
  }

  async function removeThread(id: string): Promise<void> {
    await client.call("thread.remove", { id });
    deleteDraft(threadDraftKey(id));
    if (loadLastThreadId() === id) clearLastThreadId();
  }

  async function stop(threadId: string): Promise<void> {
    await client.call("thread.stop", { id: threadId });
  }

  async function resume(
    threadId: string,
    options: { full?: boolean } = {},
  ): Promise<void> {
    await client.call("thread.resume", {
      id: threadId,
      ...(options.full ? { full: true } : {}),
    });
  }

  async function answerApproval(
    threadId: string,
    itemId: string,
    choice: ApprovalChoice,
  ): Promise<void> {
    await client.call("approval.answer", { threadId, itemId, choice });
  }

  async function answerQuestion(
    threadId: string,
    itemId: string,
    answer: string,
  ): Promise<void> {
    await client.call("question.answer", { threadId, itemId, answer });
  }

  async function removeQueued(
    threadId: string,
    messageId: string,
  ): Promise<void> {
    await client.call("queue.remove", { threadId, messageId });
    if (state.openThread?.id === threadId) {
      setState({
        ...state,
        openThread: {
          ...state.openThread,
          queued: state.openThread.queued.filter((m) => m.id !== messageId),
        },
      });
    }
  }

  function loadModels(agent: Agent, accountId?: string): Promise<Model[]> {
    const key = modelsCacheKey(agent, accountId);
    const cached = state.models[key];
    if (cached?.status === "ready") {
      return Promise.resolve(cached.models);
    }
    const existing = modelPromises.get(key);
    if (existing) return existing;

    setState({
      ...state,
      models: {
        ...state.models,
        [key]: { status: "loading", models: [] },
      },
    });

    const req = client
      .call("models.get", accountId ? { agent, accountId } : { agent })
      .then((res) => {
        modelPromises.delete(key);
        setState({
          ...state,
          models: {
            ...state.models,
            [key]: { status: "ready", models: res.models },
          },
        });
        return res.models;
      })
      .catch((error) => {
        modelPromises.delete(key);
        setState({
          ...state,
          models: {
            ...state.models,
            [key]: { status: "error", models: [], error: errorText(error) },
          },
        });
        throw error;
      });
    modelPromises.set(key, req);
    return req;
  }

  function loadAccounts(agent: Agent): Promise<AccountInfo[]> {
    const cached = state.accounts[agent];
    if (cached?.status === "ready") {
      return Promise.resolve(cached.accounts);
    }
    const existing = accountPromises.get(agent);
    if (existing) return existing;

    setState({
      ...state,
      accounts: {
        ...state.accounts,
        [agent]: { status: "loading", accounts: [] },
      },
    });

    const req = client
      .call("accounts.get", { agent })
      .then((res) => {
        accountPromises.delete(agent);
        setState({
          ...state,
          accounts: {
            ...state.accounts,
            [agent]: { status: "ready", accounts: res.accounts },
          },
        });
        return res.accounts;
      })
      .catch((error) => {
        accountPromises.delete(agent);
        setState({
          ...state,
          accounts: {
            ...state.accounts,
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

  const external = createExternalController({
    client,
    getState: () => state,
    setState,
    openThread: (id) => openThread(id),
  });

  let jumpKey = 0;
  function openThreadAt(id: string, itemId: string): Promise<void> {
    jumpKey += 1;
    return openAtItem(
      {
        getState: () => state,
        setState,
        openThread,
        loadEarlier,
        generation: () => openGen,
      },
      id,
      itemId,
      jumpKey,
    );
  }

  return {
    client,
    images,
    external,
    getSnapshot: () => state,
    subscribe(listener) {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    start,
    dispose,
    resync,
    setIncludeArchived,
    openThread: (id) => openThread(id),
    openThreadAt,
    closeThread,
    loadEarlier,
    loadLater,
    setVisible: (visible) => focus.setVisible(visible),
    markUnread: (id) => focus.markUnread(id),
    setSearchQuery: (query) => search.setQuery(query),
    addProject,
    removeProject,
    createThread,
    updateThread,
    removeThread,
    send,
    retrySend,
    dismissPending,
    stop,
    resume,
    answerApproval,
    answerQuestion,
    removeQueued,
    loadModels,
    loadAccounts,
    loadChanges: (threadId) => changes.load(threadId),
    setChangesOpen: (threadId, open) => changes.setOpen(threadId, open),
    loadLimits: () => limits.load(),
    setLimitsOpen: (open) => limits.setOpen(open),
  };
}
