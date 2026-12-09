import {
  useEffect,
  useMemo,
  useRef,
  useState,
  type KeyboardEvent,
  type RefObject,
} from "react";
import { Folder, MoreHorizontal, Pin } from "lucide-react";
import type { Project, Thread } from "../../../shared/sessions";
import { PlusIcon, SearchIcon } from "@/components/icons";
import { ProviderLogo } from "@/components/ProviderLogo";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import {
  DropdownMenu,
  DropdownMenuCheckboxItem,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { Badge } from "@/components/ui/badge";
import { Input } from "@/components/ui/input";
import { Skeleton } from "@/components/ui/skeleton";
import { useI18n } from "@/data/i18n";
import { cn } from "@/lib/utils";
import { threadDraftKey, useDraftKeys } from "../lib/drafts";
import { clearLastThreadId } from "../lib/last-thread";
import { groupThreads } from "../lib/threads";
import { SEARCH_MAX_CHARS, useSessions, useSessionsStore } from "../store";
import { ContinueSessionDialog } from "./ContinueSessionDialog";
import { LimitsRow } from "./LimitsRow";
import { RemoveThreadDialog } from "./RemoveThreadDialog";
import { SearchResults, type MessageResult } from "./SearchResults";
import { ThreadStateMark } from "./StateMark";
import { ThreadRowMenu } from "./ThreadRowMenu";
import { useListSearch } from "./useListSearch";
import { useRowActions } from "./useRowActions";

const RELATIVE_TICK_MS = 30_000;

export interface ThreadListProps {
  search?: string;
  onSearchChange?: (query: string) => void;
  searchInputRef?: RefObject<HTMLInputElement | null>;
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

  const [actionError, setActionError] = useState<string>();
  const [busy, setBusy] = useState(false);
  const [removingProject, setRemovingProject] = useState<Project>();
  const [nowMs, setNowMs] = useState(() => Date.now());

  /** Every row, thread and message alike, by its key (a thread's id, or a message row's key). */
  const rowRefs = useRef(new Map<string, HTMLAnchorElement>());
  const registerRow = (key: string, element: HTMLAnchorElement | null) => {
    if (element) rowRefs.current.set(key, element);
    else rowRefs.current.delete(key);
  };
  const canPickFolder = Boolean(store.client.pickFolder);
  const draftKeys = useDraftKeys();

  useEffect(() => {
    const timer = setInterval(() => setNowMs(Date.now()), RELATIVE_TICK_MS);
    return () => clearInterval(timer);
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
      const first = rowKeys[0];
      if (first) rowRefs.current.get(first)?.focus();
    },
    focusField: () => fieldRef.current?.focus(),
  });
  const listThreads = found.listThreads;

  const untitled = t("sessions.untitled");
  const grouped = useMemo(
    () => groupThreads(projects, listThreads, query, untitled, language),
    [projects, listThreads, query, untitled, language],
  );
  /** Up and Down walk the thread rows, then the message rows under them. */
  const rowKeys = useMemo(
    () => [...grouped.orderedIds, ...found.messageRows.map((row) => row.key)],
    [grouped.orderedIds, found.messageRows],
  );
  const nothingFound =
    found.searching &&
    !grouped.hasMatches &&
    found.messageRows.length === 0 &&
    !found.waiting &&
    found.search.status !== "error";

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
    if (Date.now() - follow.at > 5000 || typeof document === "undefined")
      return;
    const active = document.activeElement;
    if (active && active !== document.body && active.isConnected !== false) {
      return;
    }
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

  /** Up, Down, Home and End move between rows; true when the key was one of them. */
  function moveFocus(event: KeyboardEvent<HTMLAnchorElement>, key: string) {
    if (
      event.key !== "ArrowDown" &&
      event.key !== "ArrowUp" &&
      event.key !== "Home" &&
      event.key !== "End"
    ) {
      return;
    }
    const index = rowKeys.indexOf(key);
    if (index < 0) return;
    event.preventDefault();
    let nextIndex = index;
    if (event.key === "ArrowDown") {
      nextIndex = Math.min(rowKeys.length - 1, index + 1);
    } else if (event.key === "ArrowUp") {
      nextIndex = Math.max(0, index - 1);
    } else if (event.key === "Home") {
      nextIndex = 0;
    } else if (event.key === "End") {
      nextIndex = rowKeys.length - 1;
    }
    rowRefs.current.get(rowKeys[nextIndex])?.focus();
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
    moveFocus(event, thread.id);
  }

  function renderThreadRow(thread: Thread) {
    const selected = thread.id === openThreadId;
    return (
      <li key={thread.id}>
        <a
          href="#/oturumlar"
          ref={(el) => registerRow(thread.id, el)}
          data-slot="thread-row"
          data-thread-id={thread.id}
          aria-current={selected ? "true" : undefined}
          aria-keyshortcuts={onRenameThread ? "Shift+F10 F2" : "Shift+F10"}
          onClick={(event) => {
            event.preventDefault();
            openThread(thread);
          }}
          onContextMenu={rows.rowProps(thread).onContextMenu}
          onKeyDown={(event) => handleRowKeyDown(event, thread)}
          className={cn(
            "flex h-8 w-full min-w-0 items-center gap-2 rounded-sm px-2 text-xs text-foreground outline-none hover:bg-accent focus-visible:ring-[3px] focus-visible:ring-ring/50",
            selected && "bg-accent text-accent-foreground",
          )}
        >
          <ProviderLogo provider={thread.agent} size="lg" />
          <span
            data-slot="thread-row-title"
            className={cn(
              "min-w-0 flex-1 truncate",
              thread.unread && "font-medium",
            )}
          >
            {thread.title || untitled}
          </span>
          {thread.archived && (
            <Badge variant="secondary" data-slot="archived-tag">
              {t("sessions.archived")}
            </Badge>
          )}
          <ThreadStateMark
            thread={thread}
            hasDraft={draftKeys.has(threadDraftKey(thread.id))}
            nowMs={nowMs}
            t={t}
          />
        </a>
      </li>
    );
  }

  const errorBanner = actionError ?? storeError;

  return (
    <nav
      aria-label={t("sessions.title")}
      data-slot="thread-list"
      className={cn(
        "flex h-full min-h-0 flex-col bg-background",
        !inDrawer && "w-70 shrink-0 border-r border-border",
        className,
      )}
    >
      <div
        data-tauri-drag-region="deep"
        className="flex h-13 shrink-0 items-center gap-2 border-b border-border px-3"
      >
        <Button
          type="button"
          variant="outline"
          size="sm"
          data-tauri-drag-region="false"
          onClick={() => startNewSession()}
          className="shrink-0 px-2.5 shadow-none"
        >
          <PlusIcon className="size-3.5" />
          <span>{t("sessions.newSession")}</span>
        </Button>
        <div data-tauri-drag-region="false" className="relative min-w-0 flex-1">
          <SearchIcon
            aria-hidden="true"
            className="pointer-events-none absolute top-1/2 left-2 size-3.5 -translate-y-1/2 text-muted-foreground"
          />
          <Input
            ref={setFieldRef}
            type="search"
            data-slot="thread-search"
            value={query}
            maxLength={SEARCH_MAX_CHARS}
            onChange={(event) => setQuery(event.target.value)}
            {...found.fieldProps}
            placeholder={t("sessions.searchPlaceholder")}
            aria-label={t("sessions.searchPlaceholder")}
            className="h-7 pl-7 pr-2 text-xs shadow-none"
          />
        </div>
      </div>

      <div className="min-h-0 flex-1 overflow-y-auto px-2 py-2">
        {errorBanner && (
          <div
            role="alert"
            className="mb-2 rounded-sm border border-destructive/30 bg-destructive/8 px-2.5 py-2 text-xs text-crit"
          >
            {errorBanner}
          </div>
        )}

        {!ready && loading && (
          <div className="flex flex-col gap-2 px-1 py-1" aria-busy="true">
            <Skeleton className="h-4 w-24" />
            <Skeleton className="h-8 w-full" />
            <Skeleton className="h-8 w-full" />
            <Skeleton className="h-8 w-full" />
          </div>
        )}

        {ready && projects.length === 0 && (
          <div
            data-slot="thread-list-empty"
            className="flex flex-col items-center gap-3 px-3 py-8 text-center"
          >
            <p className="text-xs text-muted-foreground">
              {t("sessions.noProjects")}
            </p>
            {canPickFolder && (
              <Button
                type="button"
                variant="outline"
                size="sm"
                disabled={busy}
                onClick={() => void handleAddProject()}
              >
                <PlusIcon className="size-3.5" />
                <span>{t("sessions.addProject")}</span>
              </Button>
            )}
          </div>
        )}

        {ready && projects.length > 0 && nothingFound && (
          <p
            data-slot="search-nothing"
            className="px-2 py-6 text-center text-xs break-words text-muted-foreground [overflow-wrap:anywhere]"
          >
            {t("sessions.search.nothingFound", { query: found.words })}
          </p>
        )}

        {grouped.pinned.length > 0 && (
          <section
            aria-label={t("sessions.pinned")}
            data-slot="pinned-section"
            className="mb-3 flex flex-col gap-0.5"
          >
            <h2 className="flex h-7 items-center gap-1.5 px-2 text-xs font-semibold text-muted-foreground">
              <Pin aria-hidden="true" className="size-3.5 shrink-0" />
              <span className="truncate">{t("sessions.pinned")}</span>
            </h2>
            <ul className="flex flex-col gap-0.5">
              {grouped.pinned.map(renderThreadRow)}
            </ul>
          </section>
        )}

        {grouped.groups.map(({ project, threads: projectThreads }) => (
          <section
            key={project.id}
            aria-label={project.name}
            data-slot="project-group"
            data-project-id={project.id}
            className="mb-3 flex flex-col gap-0.5 last:mb-0"
          >
            <div className="group/project flex h-7 items-center gap-1 px-2">
              <Folder
                aria-hidden="true"
                className="size-3.5 shrink-0 text-muted-foreground"
              />
              <h2
                title={project.path}
                className="min-w-0 flex-1 truncate text-xs font-semibold text-muted-foreground"
              >
                {project.name}
              </h2>
              <div className="flex shrink-0 items-center gap-0.5 opacity-0 group-hover/project:opacity-100 group-focus-within/project:opacity-100 [@media(hover:none)]:opacity-100">
                <Button
                  type="button"
                  variant="ghost"
                  size="icon-xs"
                  aria-label={t("sessions.newSessionInProject", {
                    project: project.name,
                  })}
                  onClick={() => startNewSession(project.id)}
                >
                  <PlusIcon className="size-3.5" />
                </Button>
                <DropdownMenu>
                  <DropdownMenuTrigger asChild>
                    <Button
                      type="button"
                      variant="ghost"
                      size="icon-xs"
                      aria-label={t("sessions.projectActions", {
                        project: project.name,
                      })}
                    >
                      <MoreHorizontal className="size-3.5" />
                    </Button>
                  </DropdownMenuTrigger>
                  <DropdownMenuContent align="end">
                    {canContinue && (
                      <>
                        <DropdownMenuItem
                          data-slot="continue-session-item"
                          onSelect={() => {
                            setActionError(undefined);
                            setContinuing(project);
                          }}
                        >
                          {t("sessions.elsewhere.menu")}
                        </DropdownMenuItem>
                        <DropdownMenuSeparator />
                      </>
                    )}
                    <DropdownMenuItem
                      variant="destructive"
                      onSelect={() => setRemovingProject(project)}
                    >
                      {t("sessions.removeProject")}
                    </DropdownMenuItem>
                  </DropdownMenuContent>
                </DropdownMenu>
              </div>
            </div>

            {projectThreads.length === 0 ? (
              <p className="px-2 py-1 text-2xs text-muted-foreground">
                {t("sessions.noThreads")}
              </p>
            ) : (
              <ul className="flex flex-col gap-0.5">
                {projectThreads.map(renderThreadRow)}
              </ul>
            )}
          </section>
        ))}

        {found.searching && (
          <SearchResults
            rows={found.messageRows}
            search={found.search}
            nowMs={nowMs}
            t={t}
            registerRow={registerRow}
            onOpen={openMessage}
            onRowKeyDown={(event, key) => {
              if (found.leaveFromRow(event)) return;
              if (event.key === "Enter") {
                event.preventDefault();
                const row = found.messageRows.find((r) => r.key === key);
                if (row) openMessage(row);
                return;
              }
              moveFocus(event, key);
            }}
          />
        )}
      </div>

      <LimitsRow />

      <div className="flex h-10 shrink-0 items-center justify-between gap-2 border-t border-border px-2">
        <div>
          {canPickFolder && projects.length > 0 && (
            <Button
              type="button"
              variant="ghost"
              size="sm"
              disabled={busy}
              onClick={() => void handleAddProject()}
              className="h-7 px-2 text-xs text-muted-foreground hover:text-foreground"
            >
              <PlusIcon className="size-3.5" />
              <span>{t("sessions.addProject")}</span>
            </Button>
          )}
        </div>
        <DropdownMenu>
          <DropdownMenuTrigger asChild>
            <Button
              type="button"
              variant="ghost"
              size="icon-xs"
              aria-label={t("sessions.listOptions")}
            >
              <MoreHorizontal className="size-3.5" />
            </Button>
          </DropdownMenuTrigger>
          <DropdownMenuContent align="end" side="top">
            <DropdownMenuCheckboxItem
              checked={includeArchived}
              onCheckedChange={(checked) =>
                void store.setIncludeArchived(checked === true)
              }
            >
              {t("sessions.showArchived")}
            </DropdownMenuCheckboxItem>
          </DropdownMenuContent>
        </DropdownMenu>
      </div>

      <Dialog
        open={Boolean(removingProject)}
        onOpenChange={(open) => {
          if (!open) setRemovingProject(undefined);
        }}
      >
        <DialogContent>
          <DialogHeader>
            <DialogTitle>{t("sessions.removeProject")}</DialogTitle>
            <DialogDescription>
              {removingProject
                ? t("sessions.removeProjectConfirm", {
                    project: removingProject.name,
                  })
                : ""}
            </DialogDescription>
          </DialogHeader>
          <DialogFooter>
            <Button
              type="button"
              variant="outline"
              disabled={busy}
              onClick={() => setRemovingProject(undefined)}
            >
              {t("sessions.cancel")}
            </Button>
            <Button
              type="button"
              variant="destructive"
              disabled={busy}
              onClick={() => void confirmRemoveProject()}
            >
              {t("sessions.remove")}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>

      <ThreadRowMenu
        target={rows.target}
        canRename={Boolean(onRenameThread)}
        onAction={rows.run}
        onClose={rows.closeMenu}
      />

      <RemoveThreadDialog
        thread={rows.removing}
        onClose={rows.closeRemove}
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
