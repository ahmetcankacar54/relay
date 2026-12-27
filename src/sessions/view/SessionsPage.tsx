import { memo, useEffect, useMemo, useRef, useState } from "react";
import {
  Sheet,
  SheetContent,
  SheetDescription,
  SheetTitle,
} from "@/components/ui/sheet";
import { useI18n } from "@/data/i18n";
import type { SessionsClient } from "../client/types";
import type { CommandGroups } from "../lib/commands";
import { hasCommandKey, isImeKey } from "../lib/keys";
import {
  clearLastThreadId,
  loadLastThreadId,
  saveLastThreadId,
} from "../lib/last-thread";
import { arrangeList, isActiveThreadState, NO_FILTER } from "../lib/threads";
import { useMediaQuery } from "../lib/use-media-query";
import {
  searchWords,
  SessionsProvider,
  useSessions,
  useSessionsStore,
  type SessionsStore,
} from "../store";
import { ChangesPanel } from "./ChangesPanel";
import { isDialogOpen } from "./CommandDialog";
import { CommandPalette } from "./CommandPalette";
import { ConnectionLine } from "./ConnectionLine";
import { ThreadList } from "./ThreadList";
import { ThreadView, type RenameRequest } from "./ThreadView";
import { searchedThreads } from "./useListSearch";
import { useListView } from "./useListView";

const NONE: ReadonlySet<string> = new Set();

/** The search field or one of its result rows. */
function inSearch(target: EventTarget | null): boolean {
  const slot = (target as HTMLElement | null)?.getAttribute?.("data-slot");
  return (
    slot === "thread-search" ||
    slot === "thread-row" ||
    slot === "search-message-row"
  );
}

/** The comment box in Changes, or a line number while lines are picked: Escape there cancels the
 * box or drops the pick (CommentLines). */
function inComment(target: EventTarget | null): boolean {
  const element = target as HTMLElement | null;
  if (element?.closest?.('[data-slot="comment-editor"]')) return true;
  return Boolean(
    element
      ?.closest?.('[data-slot="line-pick"]')
      ?.closest('[data-slot="comment-lines"]')
      ?.querySelector('[data-picked="true"]'),
  );
}

function focusChangesButton(): void {
  if (typeof document === "undefined" || !document.querySelector) return;
  const button = document.querySelector<HTMLElement>(
    '[data-slot="changes-button"]',
  );
  button?.focus();
}

/** What the page is asked to do when it opens or while it is shown: open a thread (a notification's
 * click), start a new session, or search its list. A new `key` asks the same again. */
export type SessionsRequest = { key: number } & (
  { id: string } | { start: true } | { search: string }
);

function SessionsLayout({
  request,
  appCommands,
}: {
  request?: SessionsRequest;
  appCommands?: (query: string) => CommandGroups;
}) {
  const { t } = useI18n();
  const store = useSessionsStore();
  const ready = useSessions((s) => s.ready);
  const projects = useSessions((s) => s.projects);
  const threads = useSessions((s) => s.threads);
  const includeArchived = useSessions((s) => s.includeArchived);
  const openThreadId = useSessions((s) => s.openThreadId);
  const openThread = useSessions((s) => s.openThread);

  const mountChoiceHandledRef = useRef(false);
  const handledRequestRef = useRef<number | undefined>(undefined);
  const [renameRequest, setRenameRequest] = useState<RenameRequest>();

  const isNarrow = useMediaQuery("(max-width: 719px)");
  const isSidePanelSheet = useMediaQuery("(max-width: 1179px)");

  const [drawerOpen, setDrawerOpen] = useState(false);
  // The side column holds the open thread's Changes panel, open per thread (kept in the store).
  const sidePanelOpen = useSessions((s) =>
    s.openThreadId ? s.changesOpen[s.openThreadId] === true : false,
  );
  const [search, setSearch] = useState("");
  const [newSessionProjectId, setNewSessionProjectId] = useState<string>();
  const [newSessionRequestKey, setNewSessionRequestKey] = useState(0);

  const searchInputRef = useRef<HTMLInputElement | null>(null);
  const composerRef = useRef<HTMLTextAreaElement | null>(null);
  const submitActionRef = useRef<(() => void) | null>(null);
  const stopActionRef = useRef<(() => void) | null>(null);

  const untitled = t("sessions.untitled");
  const view = useListView();
  const found = useSessions((s) => s.search);
  /** The sessions listed now, as the list shows them: what ⌘[ and ⌘] walk. */
  const visibleIds = useMemo(
    () =>
      arrangeList({
        projects,
        threads: searchedThreads(threads, found, searchWords(search)),
        query: search,
        untitled,
        filter: view.filter,
        closed: view.closed,
        unfolded: view.unfolded,
        openThreadId,
      }).visibleIds,
    [
      projects,
      threads,
      found,
      search,
      untitled,
      view.filter,
      view.closed,
      view.unfolded,
      openThreadId,
    ],
  );

  const activeThread = openThreadId
    ? (threads.find((candidate) => candidate.id === openThreadId) ??
      (openThread?.id === openThreadId ? openThread.thread : undefined))
    : undefined;

  useEffect(() => {
    if (!isNarrow && drawerOpen) {
      setDrawerOpen(false);
    }
  }, [isNarrow, drawerOpen]);

  // Remember the open thread so the page comes back to it after the window discards the view.
  useEffect(() => {
    if (openThreadId) {
      mountChoiceHandledRef.current = true;
      saveLastThreadId(openThreadId);
    }
  }, [openThreadId]);

  // On mount, restore the last open thread once state loads (removing the stored entry if that
  // thread no longer exists), unless a thread or a new session was asked for.
  useEffect(() => {
    if (mountChoiceHandledRef.current || !ready) return;
    mountChoiceHandledRef.current = true;
    if (store.getSnapshot().openThreadId) return;
    if (request && !("search" in request)) return;
    restoreLastThread(store);
  }, [ready, request, store]);

  // What is asked for, on mount or later while the page is shown. A thread opens; one that no
  // longer exists leaves the page as it was, or as it opens without one.
  useEffect(() => {
    if (!ready || !request) return;
    if (handledRequestRef.current === request.key) return;
    handledRequestRef.current = request.key;
    if ("search" in request) {
      keyActionsRef.current.focusSearch(request.search);
      return;
    }
    if ("start" in request) {
      keyActionsRef.current.startNewSession();
      return;
    }
    mountChoiceHandledRef.current = true;
    setDrawerOpen(false);
    const { id } = request;
    const before = store.getSnapshot().openThreadId;
    if (before === id) return;
    void store.openThread(id).then(() => {
      const now = store.getSnapshot().openThreadId;
      if (now !== undefined) return;
      if (before) void store.openThread(before);
      else restoreLastThread(store);
    });
  }, [ready, request, store]);

  // Archiving the open thread while archived threads are hidden moves the page to the next thread
  // in the list (the one before it when it was last), or to a new session when none is left.
  const listOrder = useMemo(
    () =>
      arrangeList({
        projects,
        threads,
        query: "",
        untitled,
        filter: NO_FILTER,
        closed: NONE,
        unfolded: NONE,
        openThreadId: undefined,
      }).orderedIds,
    [projects, threads, untitled],
  );
  const lastOrderRef = useRef<string[]>(listOrder);
  useEffect(() => {
    const before = lastOrderRef.current;
    lastOrderRef.current = listOrder;
    if (!openThreadId || includeArchived) return;
    if (openThread?.id !== openThreadId || !openThread.thread?.archived) return;
    if (listOrder.includes(openThreadId)) return;
    const at = before.indexOf(openThreadId);
    if (at < 0) return;
    // The session it stands under and its sub-sessions go with it, each a moment after another.
    const { parentId } = openThread.thread;
    const stays = new Set(
      threads
        .filter(
          (t) =>
            t.id !== parentId &&
            t.parentId !== openThreadId &&
            (parentId === undefined || t.parentId !== parentId),
        )
        .map((t) => t.id),
    );
    const isNext = (id: string) => stays.has(id) && listOrder.includes(id);
    const next =
      before.slice(at + 1).find(isNext) ??
      [...before.slice(0, at)].reverse().find(isNext);
    if (next) void store.openThread(next);
    else store.closeThread();
  }, [listOrder, threads, openThreadId, openThread, includeArchived, store]);

  // ⌘N (and the palette's New session): a new session, with the composer focused.
  const startNewSession = () => {
    mountChoiceHandledRef.current = true;
    clearLastThreadId();
    store.closeThread();
    setDrawerOpen(false);
    requestAnimationFrame(() => composerRef.current?.focus());
  };
  // ⌘F: the list's search field, its words selected; the palette hands it words to search for.
  const focusSearch = (text?: string) => {
    if (text !== undefined) setSearch(text);
    if (isNarrow) setDrawerOpen(true);
    requestAnimationFrame(() => {
      searchInputRef.current?.focus();
      if (text === undefined) searchInputRef.current?.select();
    });
  };
  const keyActionsRef = useRef({ startNewSession, focusSearch });
  keyActionsRef.current = { startNewSession, focusSearch };

  // Global page shortcuts (UI.md section 8). Never fire while a dialog is open,
  // and never take over the app's own ⌘1–⌘9 / ⌘, keys. ⌘K is the palette's (CommandPalette).
  useEffect(() => {
    if (typeof window === "undefined") return;
    function onKeyDown(event: KeyboardEvent) {
      if (isDialogOpen()) return;
      if (!(event.metaKey || event.ctrlKey) || event.altKey) return;

      const key = event.key.toLowerCase();

      if (key === "n" && !event.shiftKey) {
        event.preventDefault();
        keyActionsRef.current.startNewSession();
        return;
      }

      if (
        key === "f" &&
        !event.shiftKey &&
        hasCommandKey(event, store.client.platform)
      ) {
        event.preventDefault();
        keyActionsRef.current.focusSearch();
        return;
      }

      if (event.key === "Enter" && !event.defaultPrevented) {
        event.preventDefault();
        submitActionRef.current?.();
        return;
      }

      if (event.key === "." && !event.shiftKey) {
        if (activeThread && isActiveThreadState(activeThread.state)) {
          event.preventDefault();
          if (stopActionRef.current) stopActionRef.current();
          else void store.stop(activeThread.id);
        }
        return;
      }

      if ((event.key === "[" || event.key === "]") && !event.shiftKey) {
        const ids = visibleIds;
        if (ids.length === 0) return;
        event.preventDefault();
        const currentIndex = openThreadId ? ids.indexOf(openThreadId) : -1;
        let nextIndex: number;
        if (event.key === "[") {
          nextIndex = currentIndex <= 0 ? ids.length - 1 : currentIndex - 1;
        } else {
          nextIndex =
            currentIndex < 0 || currentIndex >= ids.length - 1
              ? 0
              : currentIndex + 1;
        }
        const nextId = ids[nextIndex];
        if (nextId) {
          void store.openThread(nextId);
          setDrawerOpen(false);
        }
      }
    }

    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [store, activeThread, visibleIds, openThreadId]);

  const list = (inDrawer: boolean) => (
    <ThreadList
      search={search}
      onSearchChange={setSearch}
      searchInputRef={searchInputRef}
      view={view}
      inDrawer={inDrawer}
      onNewSession={(projectId) => {
        if (!store.getSnapshot().openThreadId) {
          mountChoiceHandledRef.current = true;
          clearLastThreadId();
        }
        if (projectId) {
          setNewSessionProjectId(projectId);
          setNewSessionRequestKey((prev) => prev + 1);
        }
        setDrawerOpen(false);
        requestAnimationFrame(() => composerRef.current?.focus());
      }}
      onSelectThread={() => {
        setDrawerOpen(false);
      }}
      onRenameThread={(thread, returnFocus) => {
        setDrawerOpen(false);
        if (store.getSnapshot().openThreadId !== thread.id) {
          void store.openThread(thread.id);
        }
        setRenameRequest((prev) => ({
          threadId: thread.id,
          key: (prev?.key ?? 0) + 1,
          returnFocus,
        }));
      }}
    />
  );

  const closeSidePanel = () => {
    if (openThreadId) store.setChangesOpen(openThreadId, false);
    requestAnimationFrame(focusChangesButton);
  };
  const sidePanel =
    sidePanelOpen && openThreadId ? (
      <ChangesPanel
        key={openThreadId}
        threadId={openThreadId}
        isNarrow={isNarrow}
        onClose={closeSidePanel}
      />
    ) : null;
  const showSidePanel = sidePanel !== null;

  return (
    <div
      data-slot="sessions-layout"
      className="flex h-full min-h-0 w-full flex-1 overflow-hidden bg-background"
    >
      {isNarrow ? (
        <Sheet open={drawerOpen} onOpenChange={setDrawerOpen}>
          <SheetContent
            side="left"
            showCloseButton={false}
            className="w-70 max-w-[85vw] gap-0 p-0 shadow-none"
            onEscapeKeyDown={(event) => {
              // Esc in a search with words leaves the search; the drawer stays.
              if (search.trim() && inSearch(event.target))
                event.preventDefault();
            }}
          >
            <SheetTitle className="sr-only">{t("sessions.title")}</SheetTitle>
            <SheetDescription className="sr-only">
              {t("sessions.title")}
            </SheetDescription>
            {list(true)}
          </SheetContent>
        </Sheet>
      ) : (
        list(false)
      )}

      <ThreadView
        showListButton={isNarrow}
        onOpenList={() => setDrawerOpen(true)}
        initialProjectId={newSessionProjectId}
        newSessionRequestKey={newSessionRequestKey}
        composerRef={composerRef}
        submitActionRef={submitActionRef}
        stopActionRef={stopActionRef}
        renameRequest={renameRequest}
      />

      {/* The command palette is the desktop window's: a phone has none. */}
      {store.client.desktop === true && (
        <CommandPalette
          order={listOrder}
          onNewSession={() => keyActionsRef.current.startNewSession()}
          onSearch={(text) => keyActionsRef.current.focusSearch(text)}
          onOpenThread={(id) => {
            void store.openThread(id);
            setDrawerOpen(false);
          }}
          appCommands={appCommands}
        />
      )}

      {showSidePanel &&
        (isSidePanelSheet ? (
          <Sheet
            open={sidePanelOpen}
            onOpenChange={(open) => {
              if (!open) closeSidePanel();
            }}
          >
            <SheetContent
              side="right"
              showCloseButton={false}
              className="w-[380px] max-w-[90vw] gap-0 p-0 shadow-none"
              onEscapeKeyDown={(event) => {
                // Esc in a comment box or on picked lines is theirs; the panel stays.
                if (isImeKey(event) || inComment(event.target))
                  event.preventDefault();
              }}
            >
              <SheetTitle className="sr-only">
                {t("sessions.changes.title")}
              </SheetTitle>
              <SheetDescription className="sr-only">
                {t("sessions.changes.title")}
              </SheetDescription>
              {sidePanel}
            </SheetContent>
          </Sheet>
        ) : (
          <aside
            data-slot="sessions-side-panel"
            className="flex h-full min-h-0 w-[380px] shrink-0 flex-col border-l border-border bg-background"
          >
            {sidePanel}
          </aside>
        ))}
    </div>
  );
}

/**
 * The page draws again only when its own props or state change: the app around it draws again
 * each time it polls its snapshot (every few seconds), and a long session must not follow it.
 */
export const SessionsPage = memo(function SessionsPage({
  client,
  initialThreadId,
  request: asked,
  appCommands,
}: {
  client: SessionsClient;
  /** A thread to open on mount (the same as a first `request`). */
  initialThreadId?: string;
  /** What to do now: on mount or while the page is shown. */
  request?: SessionsRequest;
  /** What the app's command palette lists on every page, for the page's own. The same function each
   * time, or the page draws again with the app around it. */
  appCommands?: (query: string) => CommandGroups;
}) {
  const request = useMemo(
    () =>
      asked ?? (initialThreadId ? { id: initialThreadId, key: 0 } : undefined),
    [asked, initialThreadId],
  );
  return (
    <SessionsProvider client={client}>
      {client.connection ? (
        // A client whose stream can break (HTTP: a phone) says so above the page.
        <div
          data-slot="sessions-connection"
          className="flex h-full min-h-0 w-full flex-1 flex-col overflow-hidden"
        >
          <ConnectionLine connection={client.connection} />
          <SessionsLayout request={request} appCommands={appCommands} />
        </div>
      ) : (
        <SessionsLayout request={request} appCommands={appCommands} />
      )}
    </SessionsProvider>
  );
});

/** Opens the thread that was open when the page was last left, if it still exists. */
function restoreLastThread(store: SessionsStore): void {
  const savedId = loadLastThreadId();
  if (!savedId) return;
  if (
    store.getSnapshot().threads.some((candidate) => candidate.id === savedId)
  ) {
    void store.openThread(savedId);
  } else {
    clearLastThreadId();
  }
}
