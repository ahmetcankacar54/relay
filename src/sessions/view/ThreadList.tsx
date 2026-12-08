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
import { Input } from "@/components/ui/input";
import { Skeleton } from "@/components/ui/skeleton";
import { useI18n } from "@/data/i18n";
import { cn } from "@/lib/utils";
import { threadDraftKey, useDraftKeys } from "../lib/drafts";
import { clearLastThreadId } from "../lib/last-thread";
import { groupThreads } from "../lib/threads";
import { useSessions, useSessionsStore } from "../store";
import { ContinueSessionDialog } from "./ContinueSessionDialog";
import { LimitsRow } from "./LimitsRow";
import { ThreadStateMark } from "./StateMark";

const RELATIVE_TICK_MS = 30_000;

export interface ThreadListProps {
  search?: string;
  onSearchChange?: (query: string) => void;
  searchInputRef?: RefObject<HTMLInputElement | null>;
  onNewSession?: (projectId?: string) => void;
  onSelectThread?: (thread: Thread) => void;
  inDrawer?: boolean;
  className?: string;
}

export function ThreadList({
  search: controlledSearch,
  onSearchChange,
  searchInputRef,
  onNewSession,
  onSelectThread,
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
  const threads = useSessions((s) => s.threads);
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

  const rowRefs = useRef(new Map<string, HTMLAnchorElement>());
  const canPickFolder = Boolean(store.client.pickFolder);
  const draftKeys = useDraftKeys();

  useEffect(() => {
    const timer = setInterval(() => setNowMs(Date.now()), RELATIVE_TICK_MS);
    return () => clearInterval(timer);
  }, []);

  const untitled = t("sessions.untitled");
  const grouped = useMemo(
    () => groupThreads(projects, threads, query, untitled, language),
    [projects, threads, query, untitled, language],
  );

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
    if (
      thread.id === openThreadId &&
      thread.unread &&
      (typeof document === "undefined" || document.visibilityState !== "hidden")
    ) {
      void store.updateThread({ id: thread.id, unread: false }).catch(() => {});
    }
    onSelectThread?.(thread);
  }

  function handleRowKeyDown(
    event: KeyboardEvent<HTMLAnchorElement>,
    thread: Thread,
  ) {
    if (event.key === "Enter") {
      event.preventDefault();
      openThread(thread);
      return;
    }
    if (
      event.key !== "ArrowDown" &&
      event.key !== "ArrowUp" &&
      event.key !== "Home" &&
      event.key !== "End"
    ) {
      return;
    }
    const ids = grouped.orderedIds;
    if (ids.length === 0) return;
    const index = ids.indexOf(thread.id);
    if (index < 0) return;
    event.preventDefault();
    let nextIndex = index;
    if (event.key === "ArrowDown") {
      nextIndex = Math.min(ids.length - 1, index + 1);
    } else if (event.key === "ArrowUp") {
      nextIndex = Math.max(0, index - 1);
    } else if (event.key === "Home") {
      nextIndex = 0;
    } else if (event.key === "End") {
      nextIndex = ids.length - 1;
    }
    rowRefs.current.get(ids[nextIndex])?.focus();
  }

  function renderThreadRow(thread: Thread) {
    const selected = thread.id === openThreadId;
    const isUnreadIdle = thread.state === "idle" && thread.unread;
    return (
      <li key={thread.id}>
        <a
          href="#/oturumlar"
          ref={(el) => {
            if (el) rowRefs.current.set(thread.id, el);
            else rowRefs.current.delete(thread.id);
          }}
          data-slot="thread-row"
          data-thread-id={thread.id}
          aria-current={selected ? "true" : undefined}
          onClick={(event) => {
            event.preventDefault();
            openThread(thread);
          }}
          onKeyDown={(event) => handleRowKeyDown(event, thread)}
          className={cn(
            "flex h-8 w-full items-center gap-2 rounded-sm px-2 text-xs text-foreground outline-none hover:bg-accent focus-visible:ring-[3px] focus-visible:ring-ring/50",
            selected && "bg-accent text-accent-foreground",
            thread.archived && "opacity-70",
          )}
        >
          <ProviderLogo provider={thread.agent} size="lg" />
          <span
            className={cn(
              "min-w-0 flex-1 truncate",
              isUnreadIdle && "font-medium",
            )}
          >
            {thread.title || untitled}
          </span>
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
            ref={searchInputRef}
            type="search"
            value={query}
            onChange={(event) => setQuery(event.target.value)}
            onKeyDown={(event) => {
              if (event.key === "Escape" && query) {
                event.stopPropagation();
                setQuery("");
              }
            }}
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

        {ready &&
          projects.length > 0 &&
          query.trim().length > 0 &&
          !grouped.hasMatches && (
            <p className="px-2 py-6 text-center text-xs text-muted-foreground">
              {t("sessions.noMatches")}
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
