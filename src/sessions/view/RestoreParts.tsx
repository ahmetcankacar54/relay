// Undoing turns on the page (R4g): a turn's menu with "Undo from here…", or "Copy reverse patch…" in
// a thread in its project's own folder, and the notice at the top of a thread whose working copy was
// put back.

import { FileDiff, History, MoreHorizontal, Undo2 } from "lucide-react";
import type { ThreadRestore } from "../../../shared/sessions";
import { Button } from "@/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { useI18n } from "@/data/i18n";

/**
 * A turn's own menu, beside the message that began it: what is rarely wanted of a turn, out of the
 * way of what is read. "Undo from here…" puts the working copy back as it was before the turn;
 * "Copy reverse patch…" is for a turn whose edits the agent reported. Shown only with one of them.
 */
export function TurnMenu({
  onUndoFrom,
  onReversePatch,
  roomy,
}: {
  onUndoFrom?: () => void;
  onReversePatch?: () => void;
  /** On a narrow window: rows as tall as a finger. */
  roomy: boolean;
}) {
  const { t } = useI18n();
  const row = roomy ? "min-h-11" : "h-7 py-0";
  return (
    // Not modal: the turn it is about is not hidden from assistive tech while it is open.
    <DropdownMenu modal={false}>
      <DropdownMenuTrigger asChild>
        <Button
          type="button"
          variant="ghost"
          size="icon-xs"
          data-slot="turn-actions"
          aria-label={t("sessions.turnActions")}
          title={t("sessions.turnActions")}
          className="shrink-0 text-muted-foreground"
        >
          <MoreHorizontal aria-hidden="true" />
        </Button>
      </DropdownMenuTrigger>
      <DropdownMenuContent
        // A narrow window has its room on the message's side.
        align={roomy ? "start" : "end"}
        data-slot="turn-menu"
        data-density={roomy ? undefined : "compact"}
      >
        {onUndoFrom && (
          <DropdownMenuItem
            data-slot="undo-from-here"
            onSelect={onUndoFrom}
            className={row}
          >
            <Undo2 aria-hidden="true" />
            {t("sessions.restore.undoFrom")}
          </DropdownMenuItem>
        )}
        {onReversePatch && (
          <DropdownMenuItem
            data-slot="reverse-patch-action"
            onSelect={onReversePatch}
            className={row}
          >
            <FileDiff aria-hidden="true" />
            {t("sessions.reversePatch.action")}
          </DropdownMenuItem>
        )}
      </DropdownMenuContent>
    </DropdownMenu>
  );
}

/**
 * "The working copy is as it was before turn 3." at the top of the thread while its last restore
 * can be undone (until its next turn starts), with Undo on the desktop. A device shows the words
 * only.
 */
export function RestoreNotice({
  restore,
  onUndo,
}: {
  restore: ThreadRestore;
  /** Opens the undo's dialog; without it (a device) the notice only says what happened. */
  onUndo?: () => void;
}) {
  const { t } = useI18n();
  return (
    <div
      data-slot="restore-notice"
      className="shrink-0 border-b border-border bg-muted/50"
    >
      <div className="mx-auto flex w-full max-w-[760px] min-w-0 items-center gap-2 px-4 py-2 text-xs text-foreground min-[720px]:px-6">
        <History
          aria-hidden="true"
          className="size-3.5 shrink-0 text-muted-foreground"
        />
        <p
          role="status"
          data-slot="restore-notice-text"
          className="min-w-0 flex-1 break-words"
        >
          {restore.partial
            ? t("sessions.restore.noticePartial", { turn: restore.turn })
            : t("sessions.restore.notice", { turn: restore.turn })}
        </p>
        {onUndo && (
          <Button
            type="button"
            variant="outline"
            size="xs"
            data-slot="restore-notice-undo"
            onClick={onUndo}
            className="shrink-0"
          >
            {t("sessions.restore.undo")}
          </Button>
        )}
      </div>
    </div>
  );
}
