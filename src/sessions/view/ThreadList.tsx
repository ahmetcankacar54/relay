import {
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type KeyboardEvent,
  type RefObject,
} from "react";
import type { Project, Thread } from "../../../shared/sessions";
import { PlusIcon } from "@/components/icons";
import { Button } from "@/components/ui/button";
import { Skeleton } from "@/components/ui/skeleton";
import { useI18n } from "@/data/i18n";
import { cn } from "@/lib/utils";
import { threadDraftKey, useDraftKeys } from "../lib/drafts";
import { engineText } from "../lib/engine-text";
import { focusIsLost } from "../lib/focus";
import { clearLastThreadId } from "../lib/last-thread";
import {
  arrangeList,
  isFiltering,
  listedAgents,
  matchesFilter,
  NO_FILTER,
  withSubs,
} from "../lib/threads";
import { liveWorktree } from "../lib/worktree";
import { useSessions, useSessionsStore } from "../store";
import { ContinueSessionDialog } from "./ContinueSessionDialog";
import { DeleteWorktreeDialog } from "./DeleteWorktreeDialog";
import { EmptyState } from "./EmptyState";
import { ListFilterLine, ListFilterMenu } from "./ListFilterMenu";
import { moreRowKey, projectRowKey, ProjectSections } from "./ProjectSections";
import { RemoveProjectDialog } from "./RemoveProjectDialog";
import { RemoveThreadDialog } from "./RemoveThreadDialog";
import { SearchResults, type MessageResult } from "./SearchResults";
import { ThreadListFooter } from "./ThreadListFooter";
import { ThreadRow } from "./ThreadRow";
import { ThreadRowMenu } from "./ThreadRowMenu";
import { ThreadSearchField } from "./ThreadSearchField";
import { useListSearch } from "./useListSearch";
import { useListView, type ListView } from "./useListView";
import { useRowActions } from "./useRowActions";

const RELATIVE_TICK_MS = 30_000;

/** The session whose row has the focus, as the page is drawn now. */
function focusedRowId(): string | undefined {
  if (typeof document === "undefined") return undefined;
  const focused = document.activeElement;
  return focused?.getAttribute?.("data-slot") === "thread-row"
    ? (focused.getAttribute("data-thread-id") ?? undefined)
    : undefined;
}

export interface ThreadListProps {
  search?: string;
  onSearchChange?: (query: string) => void;
  searchInputRef?: RefObject<HTMLInputElement | null>;
  /** What is closed, folded and filtered; the list's own while the page holds none. */
  view?: ListView;
  onNewSession?: (projectId?: string) => void;
  onSelectThread?: (thread: Thread) => void;
  /** Rename from a row (its menu, or F2): the page opens the thread with its title as a field. */
  onRenameThread?: (thread: Thread, returnFocus: () => void) => void;
  inDrawer?: boolean;
  className?: string;
}

export function ThreadList({
  search: controlledSearch,
  onSearchChange,
  searchInputRef,
  view: pageView,
  onNewSession,
  onSelectThread,
  onRenameThread,
  inDrawer = false,
  className,
}: ThreadListProps = {}) {
  const { t, language } = useI18n();
  const store = useSessionsStore();
  const ready = useSessions((s) => s.ready);
  const loading = useSessions((s) => s.loading);
  const storeError = useSessions((s) => s.error);
  const includeArchived = useSessions((s) => s.includeArchived);
  const projects = useSessions((s) => s.projects);
  const openThreadId = useSessions((s) => s.openThreadId);
  // Continuing a session started elsewhere: only where an agent can and the engine allows it
  // (a paired device is refused, so it is not offered there).
  const canContinue = useSessions(
    (s) =>
      store.client.desktop === true &&
      s.agents.some((a) => a.available && a.capabilities.import),
  );
  const [continuing, setContinuing] = useState<Project>();

  const [uncontrolledSearch, setUncontrolledSearch] = useState("");
  const query = controlledSearch ?? uncontrolledSearch;
  const setQuery = onSearchChange ?? setUncontrolledSearch;
  const ownView = useListView();
  const view = pageView ?? ownView;

  const [actionError, setActionError] = useState<string>();
  const [busy, setBusy] = useState(false);
  const [removingProject, setRemovingProject] = useState<Project>();
  const allThreads = useSessions((s) => s.threads);
  // The project's sessions with a working copy that was not deleted: they stay in their folders.
  // The list may not hold the archived ones, so they are asked for when the dialog opens.
  const [withArchived, setWithArchived] = useState<Thread[]>([]);
  useEffect(() => {
    if (!removingProject) return;
    let current = true;
    setWithArchived([]);
    store.client.call("state.get", { archived: true }).then(
      (state) => {
        if (current) setWithArchived(state.threads);
      },
      () => {},
    );
    return () => {
      current = false;
    };
  }, [removingProject, store]);
  const removingHasWorktrees = removingProject
    ? [...allThreads, ...withArchived].some(
        (thread) =>
          thread.projectId === removingProject.id && liveWorktree(thread),
      )
    : false;
  const [nowMs, setNowMs] = useState(() => Date.now());

  /** Every line by its key: a thread's id, a message row's key, a project's or its "n more". */
  const rowRefs = useRef(new Map<string, HTMLElement>());
  const registerRow = (key: string, element: HTMLElement | null) => {
    if (element) rowRefs.current.set(key, element);
    else rowRefs.current.delete(key);
  };
  const canPickFolder = Boolean(store.client.pickFolder);
  const draftKeys = useDraftKeys();

  // The rows' ages move on while the page can be seen; hidden, nothing ticks (a timer for nothing
  // on screen is a defect), and they are brought up to date when it is seen again.
  useEffect(() => {
    let timer: ReturnType<typeof setInterval> | undefined;
    const sync = (seenAgain: boolean) => {
      if (timer !== undefined) clearInterval(timer);
      timer = undefined;
      if (document.visibilityState === "hidden") return;
      if (seenAgain) setNowMs(Date.now());
      timer = setInterval(() => setNowMs(Date.now()), RELATIVE_TICK_MS);
    };
    const onVisibility = () => sync(true);
    sync(false);
    document.addEventListener("visibilitychange", onVisibility);
    return () => {
      document.removeEventListener("visibilitychange", onVisibility);
      if (timer !== undefined) clearInterval(timer);
    };
  }, []);

  const fieldRef = useRef<HTMLInputElement | null>(null);
  const setFieldRef = (element: HTMLInputElement | null) => {
    fieldRef.current = element;
    if (searchInputRef) searchInputRef.current = element;
  };

  const found = useListSearch({
    store,
    query,
    setQuery,
    inDrawer,
    onFirstRow: () => {
      const first = walkKeys[0];
      if (first) rowRefs.current.get(first)?.focus();
    },
    focusField: () => fieldRef.current?.focus(),
  });
  const listThreads = found.listThreads;

  const untitled = t("sessions.untitled");
  const { closed, unfolded, filter } = view;
  const filtering = isFiltering(filter);
  const narrowed = found.searching || filtering;
  const arranged = useMemo(
    () =>
      arrangeList({
        projects,
        threads: listThreads,
        query,
        untitled,
        filter,
        closed,
        unfolded,
        openThreadId,
      }),
    [
      projects,
      listThreads,
      query,
      untitled,
      filter,
      closed,
      unfolded,
      openThreadId,
    ],
  );
  const messageRows = useMemo(
    () => found.messageRows.filter((row) => matchesFilter(row.thread, filter)),
    [found.messageRows, filter],
  );
  const agents = useMemo(
    () =>
      listedAgents(
        [...listThreads, ...found.messageRows.map((row) => row.thread)],
        filter.agent,
      ),
    [listThreads, found.messageRows, filter.agent],
  );
  /** The sessions and messages listed, in order. */
  const rowKeys = useMemo(
    () => [...arranged.visibleIds, ...messageRows.map((row) => row.key)],
    [arranged.visibleIds, messageRows],
  );
  /** What Up and Down walk: those, and each project's line and its "n more" at their places. */
  const walkKeys = useMemo(() => {
    if (narrowed) return rowKeys;
    const ids = (threads: readonly Thread[]) =>
      withSubs(threads, arranged.subs).map((t) => t.id);
    return [
      ...ids(arranged.waiting),
      ...ids(arranged.pinned),
      ...arranged.groups.flatMap((group) => [
        projectRowKey(group.project.id),
        ...ids(group.shown),
        ...(group.folds && !group.closed ? [moreRowKey(group.project.id)] : []),
      ]),
    ];
  }, [narrowed, rowKeys, arranged]);
  const nothingFound =
    narrowed &&
    arranged.matches === 0 &&
    messageRows.length === 0 &&
    !found.waiting &&
    found.search.status !== "error";

  // A session that starts or stops waiting moves to another section, and its row is drawn anew:
  // the focus it had goes along, or, where it is not listed any more, to the session it stood under
  // or its project.
  const focusedRef = useRef<string>(undefined);
  focusedRef.current = focusedRowId();
  useLayoutEffect(() => {
    const id = focusedRef.current;
    if (id === undefined || !focusIsLost()) return;
    const thread = listThreads.find((candidate) => candidate.id === id);
    const row =
      rowRefs.current.get(id) ??
      rowRefs.current.get(thread?.parentId ?? "") ??
      (thread && rowRefs.current.get(projectRowKey(thread.projectId)));
    row?.focus({ preventScroll: true });
  }, [arranged, listThreads]);

  // Focus given back to a row after its menu or dialog: to the row itself, or, once it is gone
  // (removed, archived out of the list), to the row that took its place, else the search field.
  const orderRef = useRef<readonly string[]>(rowKeys);
  const followRef = useRef<{
    id: string;
    order: readonly string[];
    at: number;
  }>(undefined);
  function focusNear(id: string, order: readonly string[]): boolean {
    const at = order.indexOf(id);
    const after = at < 0 ? [] : order.slice(at + 1);
    const before = at < 0 ? [] : order.slice(0, at).reverse();
    for (const key of [...after, ...before]) {
      const element = rowRefs.current.get(key);
      if (element) {
        element.focus();
        return true;
      }
    }
    fieldRef.current?.focus();
    return false;
  }
  function refocusRow(id: string, order: readonly string[]) {
    followRef.current = { id, order, at: Date.now() };
    requestAnimationFrame(() => {
      const own = rowRefs.current.get(id);
      if (own) own.focus();
      else focusNear(id, order);
    });
  }
  useEffect(() => {
    orderRef.current = rowKeys;
    const follow = followRef.current;
    if (!follow || rowKeys.includes(follow.id)) return;
    followRef.current = undefined;
    // The row went away after focus came back to it (its removal arrived later): the focus,
    // left on nothing, moves to the row that took its place.
    if (Date.now() - follow.at > 5000 || !focusIsLost()) return;
    focusNear(follow.id, follow.order);
  }, [rowKeys]);

  const rows = useRowActions({
    store,
    threads: listThreads,
    onRename: onRenameThread,
    order: () => orderRef.current,
    refocusRow,
    onError: setActionError,
  });

  async function handleAddProject() {
    if (!store.client.pickFolder) return;
    setActionError(undefined);
    setBusy(true);
    try {
      const picked = await store.client.pickFolder();
      if (picked) {
        const project = await store.addProject(picked);
        onNewSession?.(project.id);
      }
    } catch (error) {
      setActionError(error instanceof Error ? error.message : String(error));
    } finally {
      setBusy(false);
    }
  }

  async function confirmRemoveProject() {
    if (!removingProject) return;
    setActionError(undefined);
    setBusy(true);
    try {
      await store.removeProject(removingProject.id);
      setRemovingProject(undefined);
    } catch (error) {
      setActionError(error instanceof Error ? error.message : String(error));
    } finally {
      setBusy(false);
    }
  }

  function startNewSession(projectId?: string) {
    setActionError(undefined);
    clearLastThreadId();
    store.closeThread();
    onNewSession?.(projectId);
  }

  function openThread(thread: Thread) {
    setActionError(undefined);
    void store.openThread(thread.id);
    onSelectThread?.(thread);
  }

  /** A message found by search: its thread opens at that message. */
  function openMessage(row: MessageResult) {
    setActionError(undefined);
    void store.openThreadAt(row.thread.id, row.message.itemId);
    onSelectThread?.(row.thread);
  }

  /** Up, Down, Home and End move between the list's lines. */
  function moveFocus(event: KeyboardEvent<HTMLElement>, key: string) {
    if (
      event.key !== "ArrowDown" &&
      event.key !== "ArrowUp" &&
      event.key !== "Home" &&
      event.key !== "End"
    ) {
      return;
    }
    const index = walkKeys.indexOf(key);
    if (index < 0) return;
    event.preventDefault();
    let nextIndex = index;
    if (event.key === "ArrowDown") {
      nextIndex = Math.min(walkKeys.length - 1, index + 1);
    } else if (event.key === "ArrowUp") {
      nextIndex = Math.max(0, index - 1);
    } else if (event.key === "Home") {
      nextIndex = 0;
    } else if (event.key === "End") {
      nextIndex = walkKeys.length - 1;
    }
    rowRefs.current.get(walkKeys[nextIndex])?.focus();
  }

  function handleRowKeyDown(
    event: KeyboardEvent<HTMLAnchorElement>,
    thread: Thread,
  ) {
    if (rows.rowProps(thread).handleKey(event)) return;
    if (found.leaveFromRow(event)) return;
    if (event.key === "Enter") {
      event.preventDefault();
      openThread(thread);
      return;
    }
    // Left from a sub-session goes to the session it stands under; from a project's session to the
    // project, where Left again closes it.
    const parent = rowRefs.current.get(thread.parentId ?? "");
    if (event.key === "ArrowLeft" && parent && !narrowed) {
      event.preventDefault();
      parent.focus();
      return;
    }
    const own = arranged.groups.find((group) => group.shown.includes(thread));
    if (event.key === "ArrowLeft" && own && !narrowed) {
      event.preventDefault();
      rowRefs.current.get(projectRowKey(own.project.id))?.focus();
      return;
    }
    moveFocus(event, thread.id);
  }

  /** A session's row, with its sub-sessions' under it (`under`: one of those). */
  function renderThreadRow(thread: Thread, indented: boolean, under = false) {
    const subs = under ? undefined : arranged.subs.get(thread.id);
    const parent =
      thread.parentId && !under
        ? listThreads.find((candidate) => candidate.id === thread.parentId)
        : undefined;
    return (
      <ThreadRow
        key={thread.id}
        thread={thread}
        projectName={
          indented || under
            ? undefined
            : projects.find((project) => project.id === thread.projectId)?.name
        }
        parentTitle={parent && (parent.title || untitled)}
        indented={indented}
        roomy={inDrawer}
        openThreadId={openThreadId}
        untitled={untitled}
        hasDraft={draftKeys.has(threadDraftKey(thread.id))}
        nowMs={nowMs}
        t={t}
        canRename={Boolean(onRenameThread)}
        registerRow={registerRow}
        onOpen={openThread}
        onContextMenu={rows.rowProps(thread).onContextMenu}
        onKeyDown={handleRowKeyDown}
      >
        {subs?.map((sub) => renderThreadRow(sub, false, true))}
      </ThreadRow>
    );
  }

  const errorBanner = actionError ?? storeError;

  return (
    <nav
      aria-label={t("sessions.title")}
      data-slot="thread-list"
      data-density={inDrawer ? undefined : "compact"}
      className={cn(
        "flex h-full min-h-0 flex-col bg-background",
        !inDrawer && "w-70 shrink-0 border-r border-border",
        className,
      )}
    >
      <div
        data-tauri-drag-region="deep"
        className="group/list-top flex h-13 shrink-0 items-center gap-2 border-b border-border px-3"
      >
        <Button
          type="button"
          variant="outline"
          size="sm"
          data-tauri-drag-region="false"
          onClick={() => startNewSession()}
          title={t("sessions.newSession")}
          className="shrink-0 px-2.5 shadow-none group-has-[input:is(:focus,:not(:placeholder-shown))]/list-top:px-1.5 in-data-[density=compact]:text-sm"
        >
          <PlusIcon className="size-3.5" />
          {/* While something is searched the field has its room. */}
          <span className="group-has-[input:is(:focus,:not(:placeholder-shown))]/list-top:sr-only">
            {t("sessions.newSession")}
          </span>
        </Button>
        <ThreadSearchField
          setFieldRef={setFieldRef}
          query={query}
          setQuery={setQuery}
          fieldProps={found.fieldProps}
          t={t}
        />
        <ListFilterMenu
          filter={filter}
          onFilter={view.setFilter}
          agents={agents}
          includeArchived={includeArchived}
          onIncludeArchived={(on) => void store.setIncludeArchived(on)}
          roomy={inDrawer}
          t={t}
        />
      </div>

      <div className="min-h-0 flex-1 overflow-y-auto px-2 py-2">
        {errorBanner && (
          <div
            role="alert"
            className="mb-2 rounded-sm border border-destructive/30 bg-destructive/8 px-2.5 py-2 text-xs text-crit"
          >
            {engineText(errorBanner, t, language)}
          </div>
        )}

        <ListFilterLine filter={filter} onFilter={view.setFilter} t={t} />

        {!ready && loading && (
          <div className="flex flex-col gap-2 px-1 py-1" aria-busy="true">
            <Skeleton className="h-4 w-24" />
            <Skeleton className="h-8 w-full" />
            <Skeleton className="h-8 w-full" />
            <Skeleton className="h-8 w-full" />
          </div>
        )}

        {/* The new-session view beside the list says what to do, with the button that does it;
            the list only says it is empty, so the page says it once. */}
        {ready && projects.length === 0 && (
          <p
            data-slot="thread-list-empty"
            className="px-1 py-1 text-xs text-muted-foreground"
          >
            {t("sessions.noProjectsShort")}
          </p>
        )}

        {ready && projects.length > 0 && nothingFound && (
          <EmptyState
            slot="search-nothing"
            action={
              <Button
                type="button"
                variant="link"
                size="sm"
                data-slot="search-clear"
                className="h-auto px-0"
                onClick={() => {
                  if (found.searching) setQuery("");
                  else view.setFilter(NO_FILTER);
                  fieldRef.current?.focus();
                }}
              >
                {t(
                  found.searching
                    ? "sessions.search.clear"
                    : "sessions.filter.clear",
                )}
              </Button>
            }
          >
            {found.searching
              ? t("sessions.search.nothingFound", { query: found.words })
              : t("sessions.filter.nothing")}
          </EmptyState>
        )}

        <ProjectSections
          arranged={arranged}
          view={view}
          narrowed={narrowed}
          roomy={inDrawer}
          registerRow={registerRow}
          onWalk={moveFocus}
          focusRow={(key) => rowRefs.current.get(key)?.focus()}
          canContinue={canContinue}
          canRemove={store.client.desktop === true}
          showPhoneMark={store.client.desktop === true}
          t={t}
          renderThreadRow={renderThreadRow}
          startNewSession={startNewSession}
          onContinue={(project) => {
            setActionError(undefined);
            setContinuing(project);
          }}
          onRemoveProject={setRemovingProject}
        />

        {found.searching && (
          <SearchResults
            rows={messageRows}
            search={found.search}
            nowMs={nowMs}
            t={t}
            registerRow={registerRow}
            onOpen={openMessage}
            onRowKeyDown={(event, key) => {
              if (found.leaveFromRow(event)) return;
              if (event.key === "Enter") {
                event.preventDefault();
                const row = messageRows.find((r) => r.key === key);
                if (row) openMessage(row);
                return;
              }
              moveFocus(event, key);
            }}
          />
        )}
      </div>

      <ThreadListFooter
        busy={busy}
        onAddProject={
          canPickFolder && projects.length > 0
            ? () => void handleAddProject()
            : undefined
        }
        onOpenSettings={
          store.client.openPage &&
          (() => store.client.openPage?.("ayarlar/oturumlar"))
        }
        t={t}
      />

      <RemoveProjectDialog
        removingProject={removingProject}
        busy={busy}
        t={t}
        hasWorktrees={removingHasWorktrees}
        onClose={() => setRemovingProject(undefined)}
        confirmRemoveProject={confirmRemoveProject}
      />

      <ThreadRowMenu
        target={rows.target}
        canRename={Boolean(onRenameThread)}
        canDeleteWorktree={store.client.desktop === true}
        roomy={inDrawer}
        onAction={rows.run}
        onClose={rows.closeMenu}
      />

      <RemoveThreadDialog
        thread={rows.removing}
        onClose={rows.closeRemove}
        returnFocus={rows.afterRemove}
        homeDir={store.client.homeDir}
      />

      <DeleteWorktreeDialog
        thread={rows.deletingWorktree}
        homeDir={store.client.homeDir}
        onClose={rows.closeDeleteWorktree}
        returnFocus={rows.afterRemove}
      />

      <ContinueSessionDialog
        project={continuing}
        homeDir={store.client.homeDir}
        onClose={() => setContinuing(undefined)}
        onOpened={(thread) => {
          setContinuing(undefined);
          if (thread) onSelectThread?.(thread);
        }}
      />
    </nav>
  );
}
