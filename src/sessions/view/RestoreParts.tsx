// Undoing turns on the page (R4g): "Undo from here…" under a user message, the notice at the top
// of a thread whose working copy was put back, and "Copy reverse patch…" at the end of a turn of
// a thread in its project's own folder.

import { FileDiff, History, Undo2 } from "lucide-react";
import type { ThreadRestore } from "../../../shared/sessions";
import { Button } from "@/components/ui/button";
import { useI18n } from "@/data/i18n";
import { cn } from "@/lib/utils";

/** A message's or a turn's own small action: always shown, reached by Tab and by touch. */
const ACTION_CLASS =
  "h-6 gap-1 px-1.5 text-2xs font-normal text-muted-foreground hover:text-foreground";

/** "Undo from here…" under a user message: the working copy as it was before its turn. */
export function UndoFromHereButton({ onClick }: { onClick: () => void }) {
  const { t } = useI18n();
  return (
    <Button
      type="button"
      variant="ghost"
      size="xs"
      data-slot="undo-from-here"
      onClick={onClick}
      // Its words line up with the message's edge, not with its own padding.
      className={cn(ACTION_CLASS, "-mr-1.5")}
    >
      <Undo2 aria-hidden="true" className="size-3" />
      <span>{t("sessions.restore.undoFrom")}</span>
    </Button>
  );
}

/** "Copy reverse patch…" at the end of a turn whose edits the agent reported. */
export function ReversePatchButton({ onClick }: { onClick: () => void }) {
  const { t } = useI18n();
  return (
    <div
      data-slot="turn-actions"
      className="-ml-1.5 flex min-w-0 justify-start"
    >
      <Button
        type="button"
        variant="ghost"
        size="xs"
        data-slot="reverse-patch-action"
        onClick={onClick}
        className={ACTION_CLASS}
      >
        <FileDiff aria-hidden="true" className="size-3" />
        <span>{t("sessions.reversePatch.action")}</span>
      </Button>
    </div>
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
