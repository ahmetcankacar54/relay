import {
  useEffect,
  useId,
  useMemo,
  useRef,
  useState,
  type KeyboardEvent,
} from "react";
import type { Project, Thread } from "../../../shared/sessions";
import type { SessionFolderApp } from "../../../shared/types";
import { Banner } from "@/components/Banner";
import { SearchIcon } from "@/components/icons";
import { ProviderLogo } from "@/components/ProviderLogo";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogTitle,
} from "@/components/ui/dialog";
import { useI18n, type T } from "@/data/i18n";
import { macWording } from "@/data/platform";
import { cn } from "@/lib/utils";
import { canOfferCommit } from "../lib/commit";
import { continueCommand } from "../lib/continue-command";
import { engineText } from "../lib/engine-text";
import { hasCommandKey, isImeKey } from "../lib/keys";
import {
  filterPalette,
  nextWaitingThreadId,
  paletteFolderEntries,
  paletteSessions,
} from "../lib/palette";
import { worktreeDeleted } from "../lib/worktree";
import { useSessions, useSessionsStore } from "../store";
import { useReturnFocus } from "./useReturnFocus";
import { useRowActions } from "./useRowActions";

/** How long "Copied" stays. */
const COPIED_MS = 2000;

/** Whether a dialog (or an alert dialog) is open on the page: the page's keys then do nothing. */
export function isDialogOpen(): boolean {
  if (typeof document === "undefined" || !document.querySelector) return false;
  return Boolean(
    document.querySelector('[role="dialog"], [role="alertdialog"]'),
  );
}

/** ⌘K, or Ctrl+K off macOS: the key that opens and closes the palette. */
export function isPaletteKey(
  event: {
    key: string;
    metaKey: boolean;
    ctrlKey: boolean;
    altKey: boolean;
    shiftKey: boolean;
  },
  platform: string | undefined,
): boolean {
  return (
    hasCommandKey(event, platform) &&
    !event.altKey &&
    !event.shiftKey &&
    event.key.toLowerCase() === "k"
  );
}

interface Shortcut {
  /** As the key reads on screen: "⌘N" on macOS, "Ctrl+N" elsewhere. */
  text: string;
  /** `aria-keyshortcuts`. */
  aria: string;
}

interface PaletteItem {
  key: string;
  label: string;
  /** What the typed words are compared with. */
  words: string[];
  shortcut?: Shortcut;
  /** A session: its agent and project, drawn under the commands. */
  thread?: Thread;
  project?: string;
  /** Shown, but does nothing ("Nothing waits for you"). */
  inert?: boolean;
  /** The command moves the focus itself; the palette does not give it back. */
  movesFocus?: boolean;
  run?: () => void;
}

type Notice = { kind: "copied" } | { kind: "error"; message: string };

export interface CommandPaletteProps {
  /** The list's thread ids in its order, as it shows them with nothing searched. */
  order: readonly string[];
  /** As ⌘N: a new session, with the composer focused. */
  onNewSession: () => void;
  /** Puts `text` into the list's search field and focuses it. */
  onSearch: (text: string) => void;
  /** Opens a thread from the palette. */
  onOpenThread: (threadId: string) => void;
}

/**
 * The Sessions page's command palette (desktop window only): ⌘K (Ctrl+K) opens it and closes it,
 * a field filters its commands and the sessions the list has, Up and Down move, Enter runs, Esc
 * closes and gives the focus back. A command that cannot run now is left out; "Next session
 * waiting for you" alone stays, saying that nothing waits.
 */
export function CommandPalette({
  order,
  onNewSession,
  onSearch,
  onOpenThread,
}: CommandPaletteProps) {
  const { t, language } = useI18n();
  const store = useSessionsStore();
  const threads = useSessions((s) => s.threads);
  const projects = useSessions((s) => s.projects);
  const openThreadId = useSessions((s) => s.openThreadId);
  const openThread = useSessions((s) => s.openThread);
  const changesOpen = useSessions((s) =>
    s.openThreadId ? s.changesOpen[s.openThreadId] === true : false,
  );
  const changesRead = useSessions((s) =>
    s.openThreadId ? s.changes[s.openThreadId] : undefined,
  );
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState("");
  const [active, setActive] = useState(0);
  const [notice, setNotice] = useState<Notice>();
  const inputRef = useRef<HTMLInputElement | null>(null);
  const rowRefs = useRef(new Map<number, HTMLElement>());
  const listboxId = useId();
  /** Where the focus was when the palette opened. */
  const openedFromRef = useRef<HTMLElement | null>(null);
  /** The thread that was open when the palette opened: its commands are that thread's. */
  const openedOnRef = useRef<string | undefined>(undefined);
  /** The command that closed the palette moved the focus itself. */
  const movedRef = useRef(false);
  const focus = useReturnFocus();

  const archive = useRowActions({
    store,
    threads,
    order: () => order,
    // The focus goes back to where it was before the palette opened, not to a row.
    refocusRow: () => {},
    onError: (message) =>
      setNotice(message ? { kind: "error", message } : undefined),
  });

  // ⌘K opens the palette, and closes it while it is open; it does nothing while another dialog
  // is open, as the page's other keys.
  useEffect(() => {
    if (typeof window === "undefined") return;
    function onKeyDown(event: globalThis.KeyboardEvent) {
      if (!isPaletteKey(event, store.client.platform)) return;
      if (open) {
        event.preventDefault();
        setOpen(false);
        return;
      }
      if (isDialogOpen()) return;
      event.preventDefault();
      const from = document.activeElement;
      openedFromRef.current =
        from instanceof HTMLElement && from !== document.body ? from : null;
      openedOnRef.current = store.getSnapshot().openThreadId;
      movedRef.current = false;
      setQuery("");
      setActive(0);
      setNotice(undefined);
      setOpen(true);
    }
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [open, store]);

  // Its commands do not name their thread: another thread opening behind the palette (a
  // notification's click) closes it, so no command acts on a thread the owner did not mean.
  useEffect(() => {
    if (open && openThreadId !== openedOnRef.current) setOpen(false);
  }, [open, openThreadId]);

  useEffect(() => {
    if (notice?.kind !== "copied") return;
    const timer = setTimeout(() => setNotice(undefined), COPIED_MS);
    return () => clearTimeout(timer);
  }, [notice]);

  const client = store.client;
  const platform = client.platform;
  const mac = macWording(platform);
  const terminal = platform === "darwin" || platform === "preview";
  const untitled = t("sessions.untitled");

  const thread = openThreadId
    ? (threads.find((candidate) => candidate.id === openThreadId) ??
      (openThread?.id === openThreadId ? openThread.thread : undefined))
    : undefined;
  const project: Project | undefined = thread
    ? projects.find((candidate) => candidate.id === thread.projectId)
    : undefined;

  const items = useMemo(() => {
    if (!open) return [];
    const shortcut = (letter: string): Shortcut => ({
      text: mac ? `⌘${letter}` : `Ctrl+${letter}`,
      aria: mac ? `Meta+${letter}` : `Control+${letter}`,
    });
    const commands: PaletteItem[] = [];
    const label = (
      key: string,
      text: string,
      rest: Omit<PaletteItem, "key" | "label" | "words"> = {},
    ) => commands.push({ key, label: text, words: [text], ...rest });

    label("new", t("sessions.newSession"), {
      shortcut: shortcut("N"),
      movesFocus: true,
      run: onNewSession,
    });
    const waiting = nextWaitingThreadId(order, threads, openThreadId);
    const nextWaiting = t("sessions.palette.nextWaiting");
    commands.push(
      waiting
        ? {
            key: "next-waiting",
            label: nextWaiting,
            words: [nextWaiting],
            run: () => onOpenThread(waiting),
          }
        : {
            key: "next-waiting",
            label: t("sessions.palette.nothingWaits"),
            words: [nextWaiting, t("sessions.palette.nothingWaits")],
            inert: true,
          },
    );
    if (thread) {
      label(
        "archive",
        thread.archived
          ? t("sessions.palette.unarchive")
          : t("sessions.palette.archive"),
        { run: () => archive.run("archive", thread) },
      );
      label(
        "changes",
        changesOpen
          ? t("sessions.palette.hideChanges")
          : t("sessions.palette.showChanges"),
        { run: () => store.setChangesOpen(thread.id, !changesOpen) },
      );
      // A commit from the thread's Changes, unless what Changes last read rules it out.
      const read = changesRead?.stale ? undefined : changesRead?.result;
      if (
        client.desktop === true &&
        !worktreeDeleted(thread) &&
        (read === undefined || canOfferCommit(read))
      ) {
        label("commit", t("sessions.commit.open"), {
          movesFocus: true,
          run: () => store.askCommit(thread.id),
        });
      }
    }
    const openFolder = client.openFolder?.bind(client);
    if (thread && project && openFolder) {
      // The thread's working copy when it has one (the app opens it by the thread's id), else
      // the project's folder.
      const reveal = (how: SessionFolderApp, threadId?: string) => () => {
        const opening =
          threadId === undefined
            ? openFolder(project.id, how)
            : openFolder(project.id, how, threadId);
        opening.catch((error: unknown) =>
          setNotice({ kind: "error", message: messageOf(error) }),
        );
      };
      for (const entry of paletteFolderEntries(thread, { mac, terminal })) {
        label(entry.key, t(entry.label), {
          run: reveal(entry.how, entry.threadId),
        });
      }
    }
    // The command is written for zsh and bash: Windows' shells would not read it.
    const command =
      thread && platform !== "win32"
        ? continueCommand(thread, project, client.codexPath)
        : undefined;
    if (command && canCopy()) {
      label("continue", t("sessions.palette.copyContinue"), {
        run: () => {
          navigator.clipboard.writeText(command).then(
            () => setNotice({ kind: "copied" }),
            () =>
              setNotice({
                kind: "error",
                message: t("sessions.palette.copyFailed"),
              }),
          );
        },
      });
    }

    const words = query.trim();
    const found = filterPalette(commands, words);
    const names = new Map(projects.map((p) => [p.id, p.name]));
    const sessions: PaletteItem[] = paletteSessions(
      order,
      threads,
      projects,
      words,
      untitled,
    ).map((match) => ({
      key: `thread:${match.id}`,
      label: match.title || untitled,
      words: [],
      thread: match,
      project: names.get(match.projectId) ?? "",
      run: () => onOpenThread(match.id),
    }));
    const search: PaletteItem[] = words
      ? [
          {
            key: "search",
            label: t("sessions.palette.searchFor", { query: words }),
            words: [],
            shortcut: shortcut("F"),
            movesFocus: true,
            run: () => onSearch(words),
          },
        ]
      : [];
    return [
      { group: "commands" as const, items: found },
      { group: "sessions" as const, items: sessions },
      { group: "search" as const, items: search },
    ];
  }, [
    open,
    mac,
    platform,
    terminal,
    t,
    order,
    threads,
    projects,
    openThreadId,
    thread,
    project,
    changesOpen,
    changesRead,
    client,
    query,
    untitled,
    store,
    archive,
    onNewSession,
    onOpenThread,
    onSearch,
  ]);
  const flat = items.flatMap((group) => group.items);
  const activeIndex =
    flat.length === 0 ? -1 : Math.min(active, flat.length - 1);

  // Keep the active row in view inside the list's own scroller.
  useEffect(() => {
    rowRefs.current.get(activeIndex)?.scrollIntoView?.({ block: "nearest" });
  }, [activeIndex]);

  function runItem(item: PaletteItem | undefined) {
    if (!item || item.inert || !item.run) return;
    movedRef.current = item.movesFocus === true;
    setOpen(false);
    item.run();
  }

  function handleKeyDown(event: KeyboardEvent<HTMLInputElement>) {
    if (isImeKey(event)) return;
    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      event.preventDefault();
      if (flat.length === 0) return;
      const step = event.key === "ArrowDown" ? 1 : -1;
      setActive((activeIndex + step + flat.length) % flat.length);
      return;
    }
    if (event.key === "Enter") {
      event.preventDefault();
      runItem(flat[activeIndex]);
    }
  }

  const optionId = (index: number) => `${listboxId}-${index}`;
  let index = -1;

  return (
    <>
      <Dialog
        open={open}
        onOpenChange={(next) => {
          if (!next) setOpen(false);
        }}
      >
        <DialogContent
          data-slot="command-palette"
          showCloseButton={false}
          onEscapeKeyDown={(event) => {
            if (isImeKey(event)) event.preventDefault();
          }}
          onOpenAutoFocus={(event) => {
            event.preventDefault();
            inputRef.current?.focus();
          }}
          onCloseAutoFocus={(event) => {
            if (movedRef.current) {
              // The command put the focus where it belongs (the composer, the search field).
              event.preventDefault();
              return;
            }
            const from = openedFromRef.current;
            openedFromRef.current = null;
            if (from && from.isConnected !== false) {
              event.preventDefault();
              from.focus();
              return;
            }
            focus.restore(event);
          }}
          className="top-[12vh] flex max-h-[min(32rem,calc(100dvh-14vh))] w-full max-w-[calc(100%-1rem)] translate-y-0 flex-col gap-0 overflow-hidden p-0 sm:max-w-[calc(100%-1rem)] min-[720px]:w-[560px]"
        >
          <DialogTitle className="sr-only">
            {t("sessions.palette.title")}
          </DialogTitle>
          <DialogDescription className="sr-only">
            {t("sessions.palette.hint")}
          </DialogDescription>
          <div className="relative shrink-0 border-b border-border">
            <SearchIcon
              aria-hidden="true"
              className="pointer-events-none absolute top-1/2 left-3.5 size-4 -translate-y-1/2 text-muted-foreground"
            />
            <input
              ref={inputRef}
              type="text"
              role="combobox"
              aria-expanded={flat.length > 0}
              aria-controls={listboxId}
              aria-autocomplete="list"
              aria-activedescendant={
                activeIndex >= 0 ? optionId(activeIndex) : undefined
              }
              aria-label={t("sessions.palette.placeholder")}
              placeholder={t("sessions.palette.placeholder")}
              autoComplete="off"
              spellCheck={false}
              value={query}
              onChange={(event) => {
                setQuery(event.target.value);
                setActive(0);
              }}
              onKeyDown={handleKeyDown}
              data-slot="command-palette-input"
              className="h-11 w-full bg-transparent pr-3 pl-10 text-sm text-foreground outline-none placeholder:text-muted-foreground"
            />
          </div>
          <div
            id={listboxId}
            role="listbox"
            aria-label={t("sessions.palette.title")}
            data-slot="command-palette-list"
            className="relative min-h-0 flex-1 overflow-y-auto p-1.5"
          >
            {items.map(({ group, items: groupItems }) =>
              groupItems.length === 0 ? null : (
                <div
                  key={group}
                  role="group"
                  aria-label={groupLabel(group, t)}
                  data-slot={`command-palette-${group}`}
                  className="flex flex-col gap-0.5 not-first:mt-1.5"
                >
                  {group !== "search" && (
                    <div
                      aria-hidden="true"
                      className="px-2.5 pt-1 pb-0.5 text-2xs font-medium text-muted-foreground"
                    >
                      {groupLabel(group, t)}
                    </div>
                  )}
                  {groupItems.map((item) => {
                    index += 1;
                    const at = index;
                    const selected = at === activeIndex;
                    const whole = item.project
                      ? `${item.label} · ${item.project}`
                      : item.label;
                    return (
                      <div
                        key={item.key}
                        ref={(el) => {
                          if (el) rowRefs.current.set(at, el);
                          else rowRefs.current.delete(at);
                        }}
                        id={optionId(at)}
                        role="option"
                        aria-selected={selected}
                        aria-disabled={item.inert || undefined}
                        aria-keyshortcuts={item.shortcut?.aria}
                        title={whole}
                        data-slot="command-palette-item"
                        data-command={item.key}
                        data-active={selected ? "true" : undefined}
                        onPointerMove={(event) => {
                          // Only a pointer that really moved: the list scrolling under a still
                          // pointer (Up, Down) must not take the active row from the keys.
                          if (event.movementX === 0 && event.movementY === 0) {
                            return;
                          }
                          if (at !== activeIndex) setActive(at);
                        }}
                        onPointerDown={(event) => {
                          // The field keeps the focus.
                          event.preventDefault();
                        }}
                        onClick={() => runItem(item)}
                        className={cn(
                          "flex min-h-8 w-full min-w-0 cursor-default items-center gap-2.5 rounded-sm px-2.5 py-1.5 text-xs text-foreground select-none",
                          selected && "bg-accent text-accent-foreground",
                          item.inert && "text-muted-foreground",
                        )}
                      >
                        {item.thread && (
                          <span className="shrink-0">
                            <ProviderLogo provider={item.thread.agent} />
                          </span>
                        )}
                        <span className="min-w-0 flex-1 truncate">
                          {item.label}
                          {item.project ? (
                            <span className="text-muted-foreground">
                              {" · "}
                              {item.project}
                            </span>
                          ) : null}
                        </span>
                        {item.shortcut && (
                          <kbd
                            aria-hidden="true"
                            className="shrink-0 font-sans text-2xs text-muted-foreground"
                          >
                            {item.shortcut.text}
                          </kbd>
                        )}
                      </div>
                    );
                  })}
                </div>
              ),
            )}
          </div>
        </DialogContent>
      </Dialog>
      {notice && (
        <div
          data-slot="command-palette-notice"
          className="pointer-events-none fixed inset-x-0 bottom-4 z-50 flex justify-center px-4"
        >
          <div className="pointer-events-auto max-w-md min-w-0 rounded-lg bg-background shadow-md">
            <Banner
              tone={notice.kind === "error" ? "error" : "info"}
              role="status"
              onDismiss={
                notice.kind === "error" ? () => setNotice(undefined) : undefined
              }
              dismissLabel={t("sessions.dismiss")}
            >
              <span
                className={cn(
                  "min-w-0 break-words text-xs",
                  notice.kind === "error" ? "text-crit" : "text-foreground",
                )}
              >
                {notice.kind === "error"
                  ? engineText(notice.message, t, language)
                  : t("sessions.copied")}
              </span>
            </Banner>
          </div>
        </div>
      )}
    </>
  );
}

function groupLabel(group: "commands" | "sessions" | "search", t: T) {
  return group === "commands"
    ? t("sessions.palette.title")
    : group === "sessions"
      ? t("sessions.title")
      : t("sessions.searchPlaceholder");
}

function canCopy(): boolean {
  return (
    typeof navigator !== "undefined" &&
    typeof navigator.clipboard?.writeText === "function"
  );
}

function messageOf(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}
