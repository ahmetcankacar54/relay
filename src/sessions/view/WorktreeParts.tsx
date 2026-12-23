// Where a session works, on the page (R4f): the new session's choice between the project's folder
// and a separate working copy, with where the copy would start, the line that says the copy is
// being made, the composer's line once the copy was deleted, and the thread header's chip.

import { useState } from "react";
import { ChevronDown, Folder, GitBranch, Info, RefreshCw } from "lucide-react";
import type { ThreadWorktree } from "../../../shared/sessions";
import { Button } from "@/components/ui/button";
import { useI18n } from "@/data/i18n";
import { cn } from "@/lib/utils";
import { engineText } from "../lib/engine-text";
import { formatDisplayPath } from "../lib/paths";
import { MenuOption, useMenuRows } from "./MenuParts";
import { PickerSurface, pickerChipClass } from "./PickerSurface";
import { SessionSpinner } from "./StateMark";
import type { NewSessionWorktree } from "./useNewSessionWorktree";

/** A folder as the page shows one: the home folder written as `~` when it is known. */
export function worktreeFolderText(path: string, homeDir?: string): string {
  // No middle cut: the whole folder is said, and wraps where it must.
  return formatDisplayPath(path, undefined, homeDir, Number.MAX_SAFE_INTEGER)
    .display;
}

const BASE_ID = "sessions-new-worktree-base";

/**
 * Where a new session works, small under the composer: in the project's folder (with its branch,
 * when it has one), or in a separate working copy, remembered per project. For a copy it says
 * where that would start (the branch, the short commit and the subject) and where it is made, or
 * the engine's refusal; "Check again" reads it once more.
 */
export function NewSessionWhere({
  worktree,
  disabled = false,
  isNarrow,
  homeDir,
}: {
  worktree: NewSessionWorktree;
  disabled?: boolean;
  isNarrow: boolean;
  homeDir?: string;
}) {
  const { t, language } = useI18n();
  const [open, setOpen] = useState(false);
  const { on, read, branch } = worktree;
  const reading = read?.status === "reading";
  const places = [
    { copy: false, label: t("sessions.where.project"), Icon: Folder },
    { copy: true, label: t("sessions.where.copy"), Icon: GitBranch },
  ];
  const here = places[on ? 1 : 0];
  const keys = useMenuRows(places.length);
  return (
    <div
      data-slot="worktree-choice"
      data-density={isNarrow ? undefined : "compact"}
      // As tall as with a copy chosen, so the composer above does not move.
      className="-mt-2 flex min-h-19 w-full min-w-0 flex-col items-start gap-1 px-1"
    >
      <div className="flex max-w-full min-w-0 items-center gap-1">
        <PickerSurface
          open={open}
          onOpenChange={setOpen}
          isNarrow={isNarrow}
          title={t("sessions.where.title")}
          appliesNote={t("sessions.where.note")}
          slot="where-picker"
          popoverClassName="w-[248px]"
          trigger={
            <button
              type="button"
              disabled={disabled}
              data-slot="where-chip"
              data-where={on ? "copy" : "project"}
              aria-label={`${t("sessions.where.title")}: ${here.label}`}
              aria-describedby={on ? BASE_ID : undefined}
              className={cn(
                pickerChipClass,
                "font-normal text-muted-foreground in-data-[density=compact]:text-2xs",
              )}
            >
              <here.Icon aria-hidden="true" className="size-3.5 shrink-0" />
              <span className="truncate">{here.label}</span>
              <ChevronDown aria-hidden="true" className="size-3 shrink-0" />
            </button>
          }
        >
          <div
            role="listbox"
            aria-label={t("sessions.where.title")}
            className="p-1"
          >
            {places.map(({ copy, label, Icon }, index) => (
              <MenuOption
                key={label}
                ref={keys.ref(index)}
                label={label}
                icon={
                  <Icon
                    aria-hidden="true"
                    className="size-3.5 shrink-0 text-muted-foreground"
                  />
                }
                selected={copy === on}
                roomy={isNarrow}
                tabIndex={copy === on ? 0 : -1}
                data-slot="where-option"
                data-where={copy ? "copy" : "project"}
                onClick={() => {
                  worktree.setOn(copy);
                  setOpen(false);
                }}
                onKeyDown={(event) => keys.onKeyDown(event, index)}
              />
            ))}
          </div>
        </PickerSurface>
        {!on && branch && (
          <span
            data-slot="project-branch"
            title={`${t("sessions.worktree.branch")}: ${branch}`}
            className="flex min-w-0 items-center gap-1.5 px-1 text-2xs text-muted-foreground"
          >
            <GitBranch aria-hidden="true" className="size-3.5 shrink-0" />
            <span className="sr-only">{t("sessions.worktree.branch")} </span>
            <span translate="no" className="truncate">
              {branch}
            </span>
          </span>
        )}
      </div>
      {on && read && (
        <div
          id={BASE_ID}
          data-slot="worktree-base"
          data-status={read.status}
          className="flex w-full min-w-0 flex-col items-start gap-0.5 px-2 text-2xs"
        >
          <div className="flex w-full min-w-0 items-center gap-1">
            {read.status === "reading" ? (
              <p
                role="status"
                data-slot="worktree-reading"
                className="flex min-w-0 items-center gap-1.5 text-muted-foreground"
              >
                <SessionSpinner />
                <span className="min-w-0 truncate">
                  {t("sessions.worktree.reading")}
                </span>
              </p>
            ) : read.status === "refused" ? (
              <p
                role="alert"
                data-slot="worktree-refused"
                className="min-w-0 break-words text-crit"
              >
                {engineText(read.message, t, language)}
              </p>
            ) : (
              // The subject is cut to the line; hovered or focused, the whole of it shows under
              // the line, as wide as the line (never past the column).
              <div className="group/base relative flex min-w-0 items-center">
                <p
                  data-slot="worktree-commit"
                  className="flex min-w-0 items-center gap-1.5 text-foreground"
                >
                  <span className="sr-only">
                    {t("sessions.worktree.startsFrom")}
                  </span>
                  <GitBranch
                    aria-hidden="true"
                    className="size-3.5 shrink-0 text-muted-foreground"
                  />
                  {read.base.branch && (
                    <span
                      data-slot="worktree-branch"
                      translate="no"
                      className="max-w-40 shrink-0 truncate font-medium"
                    >
                      {read.base.branch}
                    </span>
                  )}
                  <code
                    data-slot="worktree-short"
                    translate="no"
                    className="shrink-0 font-mono text-2xs text-muted-foreground"
                  >
                    {read.base.short}
                  </code>
                  <span
                    data-slot="worktree-subject"
                    tabIndex={0}
                    className="min-w-0 truncate rounded-xs text-muted-foreground outline-none focus-visible:ring-[3px] focus-visible:ring-ring/50"
                  >
                    {read.base.subject}
                  </span>
                </p>
                <span
                  aria-hidden="true"
                  data-slot="worktree-subject-full"
                  className="pointer-events-none absolute inset-x-0 top-full z-20 mt-1 hidden rounded-sm border bg-popover px-2 py-1 text-xs break-words text-popover-foreground shadow-md group-focus-within/base:block group-hover/base:block"
                >
                  {read.base.subject}
                </span>
              </div>
            )}
            <Button
              type="button"
              variant="ghost"
              size="icon-xs"
              data-slot="worktree-check-again"
              aria-label={t("sessions.worktree.checkAgain")}
              title={t("sessions.worktree.checkAgain")}
              disabled={reading || disabled}
              onClick={worktree.checkAgain}
              className="shrink-0 text-muted-foreground"
            >
              <RefreshCw aria-hidden="true" />
            </Button>
          </div>
          {read.status === "ready" && (
            <p
              data-slot="worktree-made-in"
              className="min-w-0 break-words text-2xs text-muted-foreground [overflow-wrap:anywhere]"
            >
              {t("sessions.worktree.madeIn", {
                folder: worktreeFolderText(read.base.folder, homeDir),
              })}
            </p>
          )}
        </div>
      )}
    </div>
  );
}

/** "Making the working copy…" near the composer while `thread.create` makes it, said politely. */
export function WorktreeMaking({ making }: { making: boolean }) {
  const { t } = useI18n();
  // The live region is there before its words, so they are announced.
  return (
    <div
      role="status"
      aria-live="polite"
      data-slot="worktree-making"
      className={cn(
        "flex min-w-0 items-center justify-center gap-1.5 text-xs text-muted-foreground",
        !making && "sr-only",
      )}
    >
      {making && (
        <>
          <SessionSpinner />
          <span>{t("sessions.worktree.making")}</span>
        </>
      )}
    </div>
  );
}

/**
 * The composer's line for a thread whose working copy Relay deleted: it sends nothing more (Send
 * is disabled), and stays readable, archivable and removable.
 */
export function WorktreeDeletedLine() {
  const { t } = useI18n();
  const said = t("sessions.engine.worktreeDeleted");
  return (
    <div
      data-slot="composer-worktree-deleted"
      title={said}
      className="flex min-w-0 items-center gap-1.5 px-3 pb-1 text-2xs text-muted-foreground"
    >
      <Info aria-hidden="true" className="size-3.5 shrink-0" />
      <span className="min-w-0 break-words">{said}</span>
    </div>
  );
}

/**
 * The thread header's chip for a thread with a working copy: a branch mark and the branch, the
 * folder in its tooltip and accessible name; "Working copy deleted", muted, once Relay deleted
 * it. Below 720 px only the mark shows. It only shows: it does nothing.
 */
export function WorktreeChip({
  worktree,
  homeDir,
}: {
  worktree: ThreadWorktree;
  homeDir?: string;
}) {
  const { t } = useI18n();
  const deleted = worktree.removed === true;
  const said = deleted
    ? t("sessions.worktree.deletedChip")
    : t("sessions.worktree.chipLabel", {
        branch: worktree.branch,
        folder: worktreeFolderText(worktree.path, homeDir),
      });
  return (
    <span
      role="img"
      aria-label={said}
      title={said}
      data-slot="worktree-chip"
      data-removed={deleted ? "true" : undefined}
      className={cn(
        "flex h-7 max-w-64 min-w-0 shrink items-center gap-1 rounded-sm border border-border px-2 text-xs max-[719px]:shrink-0 max-[719px]:px-1.5",
        deleted
          ? "bg-transparent text-muted-foreground"
          : "bg-muted/50 text-foreground",
      )}
    >
      <GitBranch
        aria-hidden="true"
        className="size-3.5 shrink-0 text-muted-foreground"
      />
      {/* A narrow window shows the mark alone: the title keeps its place, and the words stay in
          the chip's name and tooltip. */}
      <span
        translate={deleted ? undefined : "no"}
        className="min-w-0 truncate max-[719px]:hidden"
      >
        {deleted ? t("sessions.worktree.deletedChip") : worktree.branch}
      </span>
    </span>
  );
}
