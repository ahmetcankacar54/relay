import type {
  AccessMode,
  AccountInfo,
  Agent,
  AgentInfo,
  ApprovalChoice,
  Changes,
  ChangesSummary,
  CommitPreview,
  CommitResult,
  Cursor,
  Item,
  Limits,
  Message,
  Model,
  Project,
  RestorePreview,
  SessionsMethods,
  Thread,
  TurnOptions,
  WorktreeBase,
  WorktreeInspection,
} from "../../../shared/sessions";
import type { SessionsClient } from "../client/types";
import { createThreadActions } from "./actions";
import { createCatalogController } from "./catalog";
import {
  createChangesController,
  systemClock,
  type ChangesEntry,
  type StoreClock,
} from "./changes";
import { createExternalController, type ExternalController } from "./external";
import { createFocusController } from "./focus";
import { createImageCache, type ImageCache } from "./images";
import { openAtItem } from "./jump";
import { createLimitsController } from "./limits";
import { createOpenController, createThreadClearer } from "./open";
import { createSendController } from "./pending";
import type { StoreRun } from "./run";
import {
  EMPTY_SEARCH,
  createSearchController,
  type SearchState,
} from "./search";
import { createSyncController } from "./sync";

export { modelsCacheKey } from "./catalog";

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
  /** Account ids a thread or a limits entry named that a read begun after that still lacks: they
   * were removed. An id the list lacks and this does not name may only be newer than the list. */
  missing?: string[];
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
  /** The access a new session starts with where its project has no remembered choice, as the
   * engine's `agents.get` last answered it (the owner's setting; absent when it names none). */
  defaultAccess?: AccessMode;
  models: Record<string, ModelsCacheEntry>;
  accounts: Partial<Record<Agent, AccountsCacheEntry>>;
  /** What `changes.get` last answered, per thread. */
  changes: Record<string, ChangesEntry>;
  /** The branch and the counts of a thread's folder, as its header says them. */
  summaries: Record<string, ChangesSummary>;
  /** Threads whose Changes panel is open; kept while the page lives, never stored. */
  changesOpen: Record<string, boolean>;
  /** What `limits.get` and `limits-changed` say, one entry per agent and account. */
  limits: Limits[];
  /**
   * Whether `limits.get` has answered once. Until it does (an engine without it, or a call that
   * fails), nothing is known about any limit and the Limits row is not drawn.
   */
  limitsRead: boolean;
  /** The search field's words and what the engine found inside messages. */
  search: SearchState;
  /**
   * Approvals the owner answered whose answer never reached the agent, by `threadId:itemId`: the
   * engine took the answer back (the card came back cancelled with no decision). The stored item
   * reads like a withdrawn approval, so only a page that saw it happen knows; kept while the page
   * lives, never stored.
   */
  notPassedOn: Record<string, true>;
  /** The last commit made from the open thread's Changes (R4h), until it is dismissed or another
   * thread opens. */
  committed?: { threadId: string; short: string; branch?: string };
  /** The palette asked the thread's Changes panel to open the commit dialog; `key` is new for each
   * ask. */
  commitAsk?: { threadId: string; key: number };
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
  /** Asks again for the projects whose folder was missing; asks nothing when none is. */
  lookForFolders(): Promise<void>;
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
  /** The window came to the front: what the open thread's header says of its folder may be old. */
  lookedAt(): void;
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
  /** `full`: the owner confirmed full access again for the waiting message `messageId`, the one
   * the confirm showed. */
  resume(
    threadId: string,
    options?: { full?: boolean; messageId?: string },
  ): Promise<void>;
  /** Ends the commands the thread's last turn left running (`thread.stopCommands`). */
  stopCommands(threadId: string): Promise<void>;
  /** The thread continues by itself when the usage limit its last turn hit renews
   * (`thread.continueAt`); `full` confirms full access again for the waiting message
   * `messageId`, as `resume` does. */
  continueAt(
    threadId: string,
    options?: { full?: boolean; messageId?: string },
  ): Promise<void>;
  /** The thread no longer continues by itself (`thread.continueCancel`). */
  continueCancel(threadId: string): Promise<void>;
  /** Where a new working copy of the project would start (`worktree.base`); desktop only. */
  worktreeBase(projectId: string): Promise<WorktreeBase>;
  /** What deleting the thread's working copy would lose (`worktree.inspect`); desktop only. */
  inspectWorktree(threadId: string): Promise<WorktreeInspection>;
  /** Deletes the thread's working copy as the inspect that gave `fingerprint` showed it
   * (`worktree.remove`); desktop only. */
  removeWorktree(threadId: string, fingerprint: string): Promise<Thread>;
  /** What putting the thread's working copy back as it was before `turn` would change; without
   * `turn`, what undoing the last restore would change (`restore.preview`); desktop only. */
  previewRestore(threadId: string, turn?: number): Promise<RestorePreview>;
  /** Puts the working copy back as the preview that gave `fingerprint` showed it; without `turn`,
   * undoes the last restore (`restore.apply`); desktop only. */
  applyRestore(
    threadId: string,
    fingerprint: string,
    turn?: number,
  ): Promise<Thread>;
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
  /** Reads an agent's accounts again for an id the held list lacks; the id goes to the entry's
   * `missing` when the new answer lacks it too. */
  checkAccount(agent: Agent, id: string): Promise<void>;
  /** What a commit from the thread's folder would hold (`commit.preview`); desktop only. */
  previewCommit(threadId: string): Promise<CommitPreview>;
  /** Stages or unstages `paths` when the folder is as the preview that gave `fingerprint` showed
   * it (`commit.stage`); answers the preview read again. Desktop only. */
  stageCommit(
    threadId: string,
    paths: string[],
    staged: boolean,
    fingerprint: string,
  ): Promise<CommitPreview>;
  /** Commits what is staged with `message` as typed (`commit.apply`); Changes read again at once
   * and the panel says what was committed. Desktop only. */
  applyCommit(
    threadId: string,
    message: string,
    fingerprint: string,
  ): Promise<CommitResult>;
  /** The owner dismissed the line that says what was committed. */
  dismissCommitted(): void;
  /** Opens the thread's Changes panel and asks it to open the commit dialog (the palette). */
  askCommit(threadId: string): void;
  /** The Changes panel took the ask that `key` names. */
  commitAsked(key: number): void;
  /** Asks for a thread's changes; a call while one runs joins it. */
  loadChanges(threadId: string): Promise<Changes>;
  /** Opens or closes a thread's Changes panel; opening it while the thread is open fetches. */
  setChangesOpen(threadId: string, open: boolean): void;
  /** Asks for what the engine knows about limits, without making it read again. */
  loadLimits(): Promise<Limits[]>;
  /** The Limits popover opened or closed: only while it is open are fresh numbers asked for. */
  setLimitsOpen(open: boolean): void;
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
    summaries: {},
    changesOpen: {},
    limits: [],
    limitsRead: false,
    search: EMPTY_SEARCH,
    notPassedOn: {},
  };

  const listeners = new Set<() => void>();
  const run: StoreRun = {
    started: false,
    openGen: 0,
    openInFlight: false,
    openBuffer: [],
  };

  const focus = createFocusController({
    client,
    clock: options.clock ?? systemClock,
    getState: () => state,
    live: () => run.started,
  });

  function setState(next: SessionsState): void {
    // What was committed is said only while its thread stays open.
    if (next.committed && next.openThreadId !== next.committed.threadId) {
      next = { ...next, committed: undefined };
    }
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
    live: () => run.started,
  });

  const changes = createChangesController({
    client,
    clock: options.clock ?? systemClock,
    getState: () => state,
    setState,
    live: () => run.started,
  });

  const limits = createLimitsController({
    client,
    clock: options.clock ?? systemClock,
    getState: () => state,
    setState,
    live: () => run.started,
  });

  const images = createImageCache({
    client,
    ...(options.imageCacheBytes !== undefined
      ? { maxBytes: options.imageCacheBytes }
      : {}),
  });

  // The parts below read `view.state`, the latest state on each read.
  const view = {
    get state() {
      return state;
    },
  };
  const clearThreadState = createThreadClearer({ changes, images, run });
  const { loadModels, loadAccounts, reloadAccounts, dropModels } =
    createCatalogController({
      client,
      view,
      setState,
    });
  const { start, dispose, resync, lookForFolders, setIncludeArchived } =
    createSyncController({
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
    });
  const { openThread, closeThread, loadEarlier, loadLater } =
    createOpenController({
      client,
      view,
      setState,
      run,
      changes,
      images,
      resync,
      clearThreadState,
    });
  const { send, retrySend, dismissPending } = createSendController({
    client,
    view,
    setState,
    openThread,
  });
  const {
    addProject,
    removeProject,
    createThread,
    updateThread,
    removeThread,
    stop,
    resume,
    stopCommands,
    continueAt,
    continueCancel,
    worktreeBase,
    inspectWorktree,
    removeWorktree,
    previewRestore,
    applyRestore,
    answerApproval,
    answerQuestion,
    removeQueued,
  } = createThreadActions({
    client,
    view,
    setState,
    restored: (threadId) => changes.invalidate(threadId),
  });

  const external = createExternalController({
    client,
    getState: () => state,
    setState,
    openThread: (id) => openThread(id),
  });

  async function previewCommit(threadId: string): Promise<CommitPreview> {
    const { preview } = await client.call("commit.preview", { threadId });
    return preview;
  }

  async function stageCommit(
    threadId: string,
    paths: string[],
    staged: boolean,
    fingerprint: string,
  ): Promise<CommitPreview> {
    const { preview } = await client.call("commit.stage", {
      threadId,
      paths,
      staged,
      fingerprint,
    });
    return preview;
  }

  async function applyCommit(
    threadId: string,
    message: string,
    fingerprint: string,
  ): Promise<CommitResult> {
    const { commit } = await client.call("commit.apply", {
      threadId,
      message,
      fingerprint,
    });
    changes.invalidate(threadId);
    setState({
      ...state,
      committed: {
        threadId,
        short: commit.short,
        ...(commit.branch !== undefined ? { branch: commit.branch } : {}),
      },
    });
    return commit;
  }

  let commitAskKey = 0;
  function askCommit(threadId: string): void {
    commitAskKey += 1;
    setState({ ...state, commitAsk: { threadId, key: commitAskKey } });
    changes.setOpen(threadId, true);
  }

  function commitAsked(key: number): void {
    if (state.commitAsk?.key !== key) return;
    setState({ ...state, commitAsk: undefined });
  }

  function dismissCommitted(): void {
    if (state.committed) setState({ ...state, committed: undefined });
  }

  let jumpKey = 0;
  function openThreadAt(id: string, itemId: string): Promise<void> {
    jumpKey += 1;
    return openAtItem(
      {
        getState: () => state,
        setState,
        openThread,
        loadEarlier,
        generation: () => run.openGen,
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
    lookForFolders,
    setIncludeArchived,
    openThread: (id) => openThread(id),
    openThreadAt,
    closeThread,
    loadEarlier,
    loadLater,
    setVisible: (visible) => focus.setVisible(visible),
    lookedAt: () => changes.lookedAt(),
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
    stopCommands,
    continueAt,
    continueCancel,
    worktreeBase,
    inspectWorktree,
    removeWorktree,
    previewRestore,
    applyRestore,
    answerApproval,
    answerQuestion,
    removeQueued,
    loadModels,
    loadAccounts,
    checkAccount: (agent, id) => reloadAccounts(agent, [id]),
    previewCommit,
    stageCommit,
    applyCommit,
    dismissCommitted,
    askCommit,
    commitAsked,
    loadChanges: (threadId) => changes.load(threadId),
    setChangesOpen: (threadId, open) => changes.setOpen(threadId, open),
    loadLimits: () => limits.load(),
    setLimitsOpen: (open) => limits.setOpen(open),
  };
}
