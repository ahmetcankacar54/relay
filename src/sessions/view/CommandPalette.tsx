import { useEffect, useMemo, useRef, useState } from "react";
import type { Project } from "../../../shared/sessions";
import type { SessionFolderApp } from "../../../shared/types";
import { Banner } from "@/components/Banner";
import { useI18n } from "@/data/i18n";
import { macWording } from "@/data/platform";
import { cn } from "@/lib/utils";
import {
  joinCommands,
  sessionCommands,
  type CommandGroups,
  type CommandItem,
} from "../lib/commands";
import { canOfferCommit } from "../lib/commit";
import { continueCommand } from "../lib/continue-command";
import { engineText } from "../lib/engine-text";
import { filterPalette, paletteFolderEntries } from "../lib/palette";
import { worktreeDeleted } from "../lib/worktree";
import { useSessions, useSessionsStore } from "../store";
import { CommandDialog, useCommandPalette } from "./CommandDialog";
import { useRowActions } from "./useRowActions";

/** How long "Copied" stays. */
const COPIED_MS = 2000;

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
  /** What the app lists on every page for the typed words (its pages, accounts…). */
  appCommands?: (query: string) => CommandGroups;
}

/**
 * The Sessions page's command palette (desktop window only): what the app's palette lists on every
 * page, with the open session's commands among them. A command that cannot run now is left out;
 * "Next session waiting for you" alone stays, saying that nothing waits.
 */
export function CommandPalette({
  order,
  onNewSession,
  onSearch,
  onOpenThread,
  appCommands,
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
  const [notice, setNotice] = useState<Notice>();
  /** The thread that was open when the palette opened: its commands are that thread's. */
  const openedOnRef = useRef<string | undefined>(undefined);
  const palette = useCommandPalette(
    () => store.client.platform,
    () => {
      openedOnRef.current = store.getSnapshot().openThreadId;
      setNotice(undefined);
    },
  );
  const { open, query, close } = palette;

  const archive = useRowActions({
    store,
    threads,
    order: () => order,
    // The focus goes back to where it was before the palette opened, not to a row.
    refocusRow: () => {},
    onError: (message) =>
      setNotice(message ? { kind: "error", message } : undefined),
  });

  // Its commands do not name their thread: another thread opening behind the palette (a
  // notification's click) closes it, so no command acts on a thread the owner did not mean.
  useEffect(() => {
    if (open && openThreadId !== openedOnRef.current) close();
  }, [open, openThreadId, close]);

  useEffect(() => {
    if (notice?.kind !== "copied") return;
    const timer = setTimeout(() => setNotice(undefined), COPIED_MS);
    return () => clearTimeout(timer);
  }, [notice]);

  const client = store.client;
  const platform = client.platform;
  const mac = macWording(platform);
  const terminal = platform === "darwin" || platform === "preview";

  const thread = openThreadId
    ? (threads.find((candidate) => candidate.id === openThreadId) ??
      (openThread?.id === openThreadId ? openThread.thread : undefined))
    : undefined;
  const project: Project | undefined = thread
    ? projects.find((candidate) => candidate.id === thread.projectId)
    : undefined;

  const groups = useMemo((): CommandGroups => {
    if (!open) return {};
    const commands: CommandItem[] = [];
    const label = (
      key: string,
      text: string,
      rest: Omit<CommandItem, "key" | "label" | "words"> = {},
    ) => commands.push({ key, label: text, words: [text], ...rest });

    if (thread) {
      // A sub-session goes with the session that gave it its work.
      if (!thread.parentId) {
        label(
          "archive",
          thread.archived
            ? t("sessions.palette.unarchive")
            : t("sessions.palette.archive"),
          { run: () => archive.run("archive", thread) },
        );
      }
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

    return joinCommands(
      sessionCommands({
        query,
        order,
        threads,
        projects,
        openThreadId,
        keys: { mac },
        t,
        onNewSession,
        onOpenThread,
        onSearch,
      }),
      { commands: filterPalette(commands, query) },
      appCommands?.(query) ?? {},
    );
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
    store,
    archive,
    onNewSession,
    onOpenThread,
    onSearch,
    appCommands,
  ]);

  return (
    <>
      <CommandDialog palette={palette} groups={groups} />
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

function canCopy(): boolean {
  return (
    typeof navigator !== "undefined" &&
    typeof navigator.clipboard?.writeText === "function"
  );
}

function messageOf(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}
