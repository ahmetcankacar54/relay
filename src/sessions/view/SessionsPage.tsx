import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import {
  Sheet,
  SheetContent,
  SheetDescription,
  SheetTitle,
} from "@/components/ui/sheet";
import { useI18n } from "@/data/i18n";
import type { SessionsClient } from "../client/types";
import { groupThreads, isActiveThreadState } from "../lib/threads";
import { useMediaQuery } from "../lib/use-media-query";
import { SessionsProvider, useSessions, useSessionsStore } from "../store";
import { ThreadList } from "./ThreadList";
import { ThreadView } from "./ThreadView";

function isDialogOpen(): boolean {
  if (typeof document === "undefined" || !document.querySelector) return false;
  return Boolean(
    document.querySelector('[role="dialog"], [role="alertdialog"]'),
  );
}

function SessionsLayout({ sidePanel }: { sidePanel?: ReactNode }) {
  const { t, language } = useI18n();
  const store = useSessionsStore();
  const projects = useSessions((s) => s.projects);
  const threads = useSessions((s) => s.threads);
  const openThreadId = useSessions((s) => s.openThreadId);
  const openThread = useSessions((s) => s.openThread);

  const isNarrow = useMediaQuery("(max-width: 719px)");
  const isSidePanelSheet = useMediaQuery("(max-width: 1179px)");

  const [drawerOpen, setDrawerOpen] = useState(false);
  const [sidePanelOpen, setSidePanelOpen] = useState(false);
  const [search, setSearch] = useState("");
  const [newSessionProjectId, setNewSessionProjectId] = useState<string>();

  const searchInputRef = useRef<HTMLInputElement | null>(null);
  const composerRef = useRef<HTMLTextAreaElement | null>(null);
  const submitActionRef = useRef<(() => void) | null>(null);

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
          void store.stop(activeThread.id);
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
          const target = threads.find((candidate) => candidate.id === nextId);
          if (target?.unread) {
            void store
              .updateThread({ id: target.id, unread: false })
              .catch(() => {});
          }
          setDrawerOpen(false);
        }
      }
    }

    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [
    store,
    isNarrow,
    activeThread,
    grouped.orderedIds,
    openThreadId,
    threads,
  ]);

  const list = (inDrawer: boolean) => (
    <ThreadList
      search={search}
      onSearchChange={setSearch}
      searchInputRef={searchInputRef}
      inDrawer={inDrawer}
      onNewSession={(projectId) => {
        if (projectId) setNewSessionProjectId(projectId);
        setDrawerOpen(false);
        requestAnimationFrame(() => composerRef.current?.focus());
      }}
      onSelectThread={() => {
        setDrawerOpen(false);
      }}
    />
  );

  const showSidePanel = sidePanelOpen && Boolean(sidePanel);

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
        composerRef={composerRef}
        submitActionRef={submitActionRef}
      />

      {showSidePanel &&
        (isSidePanelSheet ? (
          <Sheet open={sidePanelOpen} onOpenChange={setSidePanelOpen}>
            <SheetContent
              side="right"
              className="w-[380px] max-w-[90vw] gap-0 p-0 shadow-none"
            >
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

export function SessionsPage({ client }: { client: SessionsClient }) {
  return (
    <SessionsProvider client={client}>
      <SessionsLayout />
    </SessionsProvider>
  );
}
