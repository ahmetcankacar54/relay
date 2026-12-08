import { useEffect, useMemo, useRef, useState } from "react";
import {
  Sheet,
  SheetContent,
  SheetDescription,
  SheetTitle,
} from "@/components/ui/sheet";
import { useI18n } from "@/data/i18n";
import type { SessionsClient } from "../client/types";
import {
  clearLastThreadId,
  loadLastThreadId,
  saveLastThreadId,
} from "../lib/last-thread";
import { groupThreads, isActiveThreadState } from "../lib/threads";
import { useMediaQuery } from "../lib/use-media-query";
import { SessionsProvider, useSessions, useSessionsStore } from "../store";
import { ChangesPanel } from "./ChangesPanel";
import { ThreadList } from "./ThreadList";
import { ThreadView } from "./ThreadView";

function isDialogOpen(): boolean {
  if (typeof document === "undefined" || !document.querySelector) return false;
  return Boolean(
    document.querySelector('[role="dialog"], [role="alertdialog"]'),
  );
}

function focusChangesButton(): void {
  if (typeof document === "undefined" || !document.querySelector) return;
  const button = document.querySelector<HTMLElement>(
    '[data-slot="changes-button"]',
  );
  button?.focus();
}

function SessionsLayout({ initialThreadId }: { initialThreadId?: string }) {
  const { t, language } = useI18n();
  const store = useSessionsStore();
  const ready = useSessions((s) => s.ready);
  const projects = useSessions((s) => s.projects);
  const threads = useSessions((s) => s.threads);
  const openThreadId = useSessions((s) => s.openThreadId);
  const openThread = useSessions((s) => s.openThread);

  const mountChoiceHandledRef = useRef(false);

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
  const grouped = useMemo(
    () => groupThreads(projects, threads, search, untitled, language),
    [projects, threads, search, untitled, language],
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

  // On mount, open an explicit thread if requested; otherwise restore the last open thread
  // once state loads (removing the stored entry if that thread no longer exists).
  useEffect(() => {
    if (mountChoiceHandledRef.current || !ready) return;
    mountChoiceHandledRef.current = true;
    if (store.getSnapshot().openThreadId) return;
    if (initialThreadId) {
      void store.openThread(initialThreadId);
      return;
    }
    const savedId = loadLastThreadId();
    if (!savedId) return;
    if (threads.some((candidate) => candidate.id === savedId)) {
      void store.openThread(savedId);
    } else {
      clearLastThreadId();
    }
  }, [ready, threads, initialThreadId, store]);

  // Global page shortcuts (UI.md section 8). Never fire while a dialog is open,
  // and never take over the app's own ⌘1–⌘9 / ⌘, keys.
  useEffect(() => {
    if (typeof window === "undefined") return;
    function onKeyDown(event: KeyboardEvent) {
      if (isDialogOpen()) return;
      if (!(event.metaKey || event.ctrlKey) || event.altKey) return;

      const key = event.key.toLowerCase();

      if (key === "n" && !event.shiftKey) {
        event.preventDefault();
        mountChoiceHandledRef.current = true;
        clearLastThreadId();
        store.closeThread();
        setDrawerOpen(false);
        requestAnimationFrame(() => composerRef.current?.focus());
        return;
      }

      if (key === "k" && !event.shiftKey) {
        event.preventDefault();
        if (isNarrow) {
          setDrawerOpen(true);
        }
        requestAnimationFrame(() => searchInputRef.current?.focus());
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
        const ids = grouped.orderedIds;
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
  }, [store, isNarrow, activeThread, grouped.orderedIds, openThreadId]);

  const list = (inDrawer: boolean) => (
    <ThreadList
      search={search}
      onSearchChange={setSearch}
      searchInputRef={searchInputRef}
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
      />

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

export function SessionsPage({
  client,
  initialThreadId,
}: {
  client: SessionsClient;
  initialThreadId?: string;
}) {
  return (
    <SessionsProvider client={client}>
      <SessionsLayout initialThreadId={initialThreadId} />
    </SessionsProvider>
  );
}
