import { Fragment, useEffect, useRef, type ReactNode } from "react";
import { MoreHorizontal, Square, SquareTerminal } from "lucide-react";
import type { Project, Thread } from "../../../shared/sessions";
import { Button } from "@/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { Input } from "@/components/ui/input";
import { useI18n } from "@/data/i18n";
import { cn } from "@/lib/utils";
import { engineText } from "../lib/engine-text";
import { ChangesButton, useThreadSummary } from "./ChangesButton";
import { WorktreeChip, worktreeFolderText } from "./WorktreeParts";
import { useKnownThread } from "./useKnownThread";
import { TITLE_MAX_CHARS, type RenameInPlace } from "./useRenameInPlace";

export interface ThreadHeaderProps {
  thread: Thread;
  project?: Project;
  listButton: ReactNode;
  isNarrow: boolean;
  /** The title as a field while it is being renamed. */
  rename: RenameInPlace;
  /** Opens the session that gave this one its work. */
  onOpenParent: (threadId: string) => void;
  onTogglePin: () => void;
  onToggleArchive: () => void;
  onMarkUnread: () => void;
  onRemove: () => void;
  /** A turn runs or waits: the commands it may leave running are its own Stop's. */
  running?: boolean;
  /** Stop for the commands left running was pressed and the engine has not answered yet. */
  stoppingCommands?: boolean;
  /** Ends the commands the last turn left running (`thread.stopCommands`). */
  onStopCommands?: () => void;
  /**
   * Shows the thread on paired phones again, or keeps it from them. Given only on the desktop and
   * while the thread's project is open to phones: without it the menu offers neither.
   */
  onTogglePhones?: () => void;
  /** The home folder, written as `~` in the working copy's folder. */
  homeDir?: string;
  /** Asks to delete the thread's working copy. Given only on the desktop and while the copy is
   * there: without it the menu does not offer it. */
  onDeleteWorktree?: () => void;
}

/**
 * "2 commands still running" with Stop, while the thread's last turn left commands running in the
 * background and no turn runs. A header that is not wide shows the count and Stop's mark alone (the
 * words stay for screen readers and in the tooltip).
 */
export function BackgroundCommands({
  count,
  stopping = false,
  onStop,
}: {
  count: number;
  stopping?: boolean;
  onStop?: () => void;
}) {
  const { t } = useI18n();
  const text = t("sessions.backgroundCommands", { count });
  return (
    <div
      role="status"
      data-slot="background-commands"
      data-count={count}
      title={text}
      className="flex h-7 min-w-0 shrink-0 items-center gap-1.5 rounded-sm border border-border bg-muted/50 pl-2 text-xs text-muted-foreground"
    >
      <SquareTerminal aria-hidden="true" className="size-3.5 shrink-0" />
      <span className="truncate @max-[720px]/header:sr-only">{text}</span>
      <span
        aria-hidden="true"
        className="tabular-nums @min-[720px]/header:hidden"
      >
        {count}
      </span>
      {onStop && <span aria-hidden="true" className="h-4 w-px bg-border" />}
      {onStop && (
        <Button
          type="button"
          variant="ghost"
          size="xs"
          data-slot="background-commands-stop"
          aria-label={t("sessions.stopCommands")}
          title={t("sessions.stopCommands")}
          disabled={stopping}
          onClick={onStop}
          className="h-[26px] gap-1 rounded-s-none px-2"
        >
          <Square aria-hidden="true" className="size-2.5 fill-current" />
          <span className="@max-[720px]/header:sr-only">
            {t("sessions.stop")}
          </span>
        </Button>
      )}
    </div>
  );
}

/** Of two long names the branch gives way first, and never goes whole: the project's name loses
 * nothing before the branch is at its least. */
const BRANCH_CLASS = "min-w-14 shrink-[9999] truncate";

/** The way back from a sub-session to the session that gave it its work: of a line too long for its
 * room, the first to give way. As tall as a finger on a phone, without a taller line. */
function ParentLink({ title, onOpen }: { title: string; onOpen: () => void }) {
  const { t } = useI18n();
  return (
    <button
      type="button"
      data-slot="thread-parent"
      data-tauri-drag-region="false"
      aria-label={t("sessions.sub.back", { title })}
      title={title}
      onClick={onOpen}
      className="-my-4 flex max-w-60 min-w-8 shrink-[99999999] items-center gap-1 rounded-sm outline-none hover:text-foreground focus-visible:ring-[3px] focus-visible:ring-ring/50"
    >
      <span aria-hidden="true">‹</span>
      <span className="min-w-0 truncate">{title}</span>
    </button>
  );
}

/**
 * Where the thread works, beside its title (under it where the header is narrow): the session that
 * gave it its work, if one did, then the project, its folder in the tooltip, and the branch checked
 * out there or the thread's own working copy. The agent and the account are the composer's to say.
 */
function ThreadPlace({
  thread,
  project,
  homeDir,
  onOpenParent,
}: {
  thread: Thread;
  project?: Project;
  homeDir?: string;
  onOpenParent: (threadId: string) => void;
}) {
  const { t } = useI18n();
  const branch = useThreadSummary(thread)?.branch;
  const parent = useKnownThread(thread.parentId);
  const parts: ReactNode[] = [];
  if (parent) {
    parts.push(
      <ParentLink
        title={parent.title || t("sessions.untitled")}
        onOpen={() => onOpenParent(parent.id)}
      />,
    );
  }
  if (project) {
    parts.push(
      <span
        title={worktreeFolderText(project.path, homeDir)}
        className="min-w-0 truncate"
      >
        {project.name}
      </span>,
    );
  }
  if (thread.worktree) {
    parts.push(
      <WorktreeChip
        worktree={thread.worktree}
        homeDir={homeDir}
        className={BRANCH_CLASS}
      />,
    );
  } else if (branch) {
    parts.push(
      <span
        data-slot="thread-branch"
        title={`${t("sessions.worktree.branch")}: ${branch}`}
        className={BRANCH_CLASS}
      >
        <span className="sr-only">{t("sessions.worktree.branch")} </span>
        <span translate="no">{branch}</span>
      </span>,
    );
  }
  if (thread.archived) {
    parts.push(<span className="shrink-0">{t("sessions.archived")}</span>);
  }
  return (
    <p
      data-slot="thread-place"
      className="flex min-w-0 items-center gap-1 text-2xs text-muted-foreground @min-[448px]/header:max-w-1/2 @min-[448px]/header:shrink-0"
    >
      {parts.map((part, index) => (
        <Fragment key={index}>
          {index > 0 && <span aria-hidden="true">·</span>}
          {part}
        </Fragment>
      ))}
    </p>
  );
}

/**
 * The open thread's title, where it works and what can be done with it. What fits on its line is
 * asked of the header's own width (inside its padding), not the window's: the lists beside it leave
 * it 307 px of the smallest window (720 px).
 */
export function ThreadHeader({
  thread,
  project,
  listButton,
  isNarrow,
  rename,
  onOpenParent,
  onTogglePin,
  onToggleArchive,
  onMarkUnread,
  onRemove,
  running = false,
  stoppingCommands = false,
  onStopCommands,
  onTogglePhones,
  homeDir,
  onDeleteWorktree,
}: ThreadHeaderProps) {
  const { t, language } = useI18n();
  const actionsRef = useRef<HTMLButtonElement | null>(null);
  const fieldRef = useRef<HTMLInputElement | null>(null);
  // Choosing Rename hands focus to the field, not back to the menu's button.
  const renamingRef = useRef(false);
  const renameError = rename.editing ? rename.error : undefined;
  const row = isNarrow ? "min-h-11" : undefined;

  useEffect(() => {
    if (!rename.editing) return;
    const field = fieldRef.current;
    field?.focus?.();
    field?.select?.();
  }, [rename.editing]);

  return (
    <header
      data-slot="thread-header"
      data-tauri-drag-region="deep"
      className="@container/header flex h-13 shrink-0 items-center justify-between gap-3 border-b border-border px-4 min-[720px]:px-6"
    >
      <div className="flex min-w-0 flex-1 items-center gap-2">
        {listButton}
        <div
          className={cn(
            "flex min-w-0 flex-1 flex-col",
            !renameError &&
              "@min-[448px]/header:flex-row @min-[448px]/header:items-baseline @min-[448px]/header:gap-2",
          )}
        >
          {rename.editing ? (
            <Input
              ref={fieldRef}
              data-slot="rename-field"
              data-tauri-drag-region="false"
              value={rename.value}
              maxLength={TITLE_MAX_CHARS}
              disabled={rename.busy}
              aria-label={t("sessions.sessionTitle")}
              aria-invalid={renameError ? true : undefined}
              aria-describedby={
                renameError ? "sessions-rename-error" : undefined
              }
              onChange={(event) => rename.change(event.target.value)}
              onKeyDown={(event) => {
                if (event.nativeEvent.isComposing) return;
                if (event.key === "Enter") {
                  event.preventDefault();
                  void rename.save();
                } else if (event.key === "Escape") {
                  event.preventDefault();
                  event.stopPropagation();
                  rename.cancel();
                }
              }}
              onBlur={rename.leave}
              className="h-7 px-2 text-sm font-semibold shadow-none"
            />
          ) : (
            <h2
              title={thread.title || t("sessions.untitled")}
              className="truncate text-sm font-semibold text-foreground"
            >
              {thread.title || t("sessions.untitled")}
            </h2>
          )}
          {renameError ? (
            <p
              id="sessions-rename-error"
              role="status"
              aria-live="polite"
              data-slot="rename-error"
              className="truncate text-xs text-crit"
            >
              {engineText(renameError, t, language)}
            </p>
          ) : (
            <ThreadPlace
              thread={thread}
              project={project}
              homeDir={homeDir}
              onOpenParent={onOpenParent}
            />
          )}
        </div>
      </div>

      <div
        data-tauri-drag-region="false"
        className="flex shrink-0 items-center gap-1"
      >
        {!running && (thread.backgroundCommands ?? 0) > 0 && (
          <BackgroundCommands
            count={thread.backgroundCommands ?? 0}
            stopping={stoppingCommands}
            onStop={onStopCommands}
          />
        )}
        <ChangesButton thread={thread} />
        <DropdownMenu>
          <DropdownMenuTrigger asChild>
            <Button
              ref={actionsRef}
              type="button"
              variant="ghost"
              size="icon-sm"
              aria-label={t("sessions.threadActions")}
            >
              <MoreHorizontal className="size-4" />
            </Button>
          </DropdownMenuTrigger>
          <DropdownMenuContent
            align="end"
            data-density={isNarrow ? undefined : "compact"}
            onCloseAutoFocus={(event) => {
              if (!renamingRef.current) return;
              renamingRef.current = false;
              event.preventDefault();
            }}
          >
            <DropdownMenuItem
              className={row}
              onSelect={() => {
                renamingRef.current = true;
                rename.start(() => actionsRef.current?.focus());
              }}
            >
              {t("sessions.rename")}
            </DropdownMenuItem>
            {!thread.parentId && (
              <DropdownMenuItem className={row} onSelect={onTogglePin}>
                {thread.pinned ? t("sessions.unpin") : t("sessions.pin")}
              </DropdownMenuItem>
            )}
            {!thread.unread && (
              <DropdownMenuItem className={row} onSelect={onMarkUnread}>
                {t("sessions.markUnread")}
              </DropdownMenuItem>
            )}
            {/* A sub-session goes with the session that gave it its work. */}
            {!thread.parentId && (
              <DropdownMenuItem className={row} onSelect={onToggleArchive}>
                {thread.archived
                  ? t("sessions.unarchive")
                  : t("sessions.archive")}
              </DropdownMenuItem>
            )}
            {onTogglePhones && (
              <DropdownMenuItem
                data-slot="thread-phones"
                className={row}
                onSelect={onTogglePhones}
              >
                <span className="grid">
                  <span>
                    {thread.notForPhones
                      ? t("sessions.showOnPhones")
                      : t("sessions.keepFromPhones")}
                  </span>
                  <span className="text-xs text-muted-foreground">
                    {thread.notForPhones
                      ? t("sessions.showOnPhonesNote")
                      : t("sessions.keepFromPhonesNote")}
                  </span>
                </span>
              </DropdownMenuItem>
            )}
            <DropdownMenuSeparator />
            {onDeleteWorktree && (
              <DropdownMenuItem
                variant="destructive"
                data-slot="thread-delete-worktree"
                className={row}
                onSelect={onDeleteWorktree}
              >
                {t("sessions.worktree.delete")}
              </DropdownMenuItem>
            )}
            <DropdownMenuItem
              variant="destructive"
              className={row}
              onSelect={onRemove}
            >
              {t("sessions.remove")}
            </DropdownMenuItem>
          </DropdownMenuContent>
        </DropdownMenu>
      </div>
    </header>
  );
}
