import { useRef, useState } from "react";
import type { Thread } from "../../../shared/sessions";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { useI18n } from "@/data/i18n";
import { liveWorktree } from "../lib/worktree";

/** Where a row's menu opens: at the pointer for a right click, under the row from the keyboard. */
export interface RowMenuTarget {
  thread: Thread;
  x: number;
  y: number;
}

export type RowMenuAction =
  "rename" | "pin" | "unread" | "archive" | "delete-worktree" | "remove";

/**
 * A thread row's menu (right click, Shift+F10 or the menu key): the thread's actions, the same as
 * its header's menu. Drawn as the page's other menus are, anchored at a point.
 */
export function ThreadRowMenu({
  target,
  canRename,
  canDeleteWorktree = false,
  roomy = false,
  onAction,
  onClose,
}: {
  target: RowMenuTarget | undefined;
  /** Rename needs the thread's header; absent where the list is shown without one. */
  canRename: boolean;
  /** The desktop's page: a thread's working copy can be deleted there, never on a device. */
  canDeleteWorktree?: boolean;
  /** On a narrow window (a phone): the page's type and rows as tall as a finger, as its other menus. */
  roomy?: boolean;
  onAction: (action: RowMenuAction, thread: Thread) => void;
  /** `refocus`: give focus back to the row (not when the action took it elsewhere). */
  onClose: (refocus: boolean) => void;
}) {
  const { t } = useI18n();
  const row = roomy ? "min-h-11" : undefined;
  const movedFocusRef = useRef(false);
  // The menu keeps what it showed while it fades out.
  const [shown, setShown] = useState(target);
  if (
    target &&
    (target.thread !== shown?.thread ||
      target.x !== shown.x ||
      target.y !== shown.y)
  ) {
    setShown(target);
  }
  const thread = shown?.thread;
  const choose = (action: RowMenuAction) => () => {
    if (!thread) return;
    movedFocusRef.current =
      action === "rename" ||
      action === "remove" ||
      action === "delete-worktree";
    onAction(action, thread);
  };

  return (
    <DropdownMenu
      // Not modal: the rest of the page is not hidden from assistive tech while it is open.
      modal={false}
      open={Boolean(target)}
      onOpenChange={(open) => {
        if (!open) onClose(false);
      }}
    >
      <DropdownMenuTrigger asChild>
        <span
          aria-hidden="true"
          data-slot="thread-row-menu-anchor"
          className="pointer-events-none fixed size-0"
          style={{ left: shown?.x ?? 0, top: shown?.y ?? 0 }}
        />
      </DropdownMenuTrigger>
      <DropdownMenuContent
        align="start"
        data-slot="thread-row-menu"
        data-density={roomy ? undefined : "compact"}
        onCloseAutoFocus={(event) => {
          event.preventDefault();
          const moved = movedFocusRef.current;
          movedFocusRef.current = false;
          if (!moved) onClose(true);
        }}
      >
        {thread && (
          <>
            {canRename && (
              <DropdownMenuItem className={row} onSelect={choose("rename")}>
                {t("sessions.rename")}
              </DropdownMenuItem>
            )}
            {!thread.parentId && (
              <DropdownMenuItem className={row} onSelect={choose("pin")}>
                {thread.pinned ? t("sessions.unpin") : t("sessions.pin")}
              </DropdownMenuItem>
            )}
            {!thread.unread && (
              <DropdownMenuItem className={row} onSelect={choose("unread")}>
                {t("sessions.markUnread")}
              </DropdownMenuItem>
            )}
            {/* A sub-session goes with the session that gave it its work. */}
            {!thread.parentId && (
              <DropdownMenuItem className={row} onSelect={choose("archive")}>
                {thread.archived
                  ? t("sessions.unarchive")
                  : t("sessions.archive")}
              </DropdownMenuItem>
            )}
            <DropdownMenuSeparator />
            {canDeleteWorktree && liveWorktree(thread) && (
              <DropdownMenuItem
                variant="destructive"
                data-slot="thread-row-delete-worktree"
                className={row}
                onSelect={choose("delete-worktree")}
              >
                {t("sessions.worktree.delete")}
              </DropdownMenuItem>
            )}
            <DropdownMenuItem
              variant="destructive"
              className={row}
              onSelect={choose("remove")}
            >
              {t("sessions.remove")}
            </DropdownMenuItem>
          </>
        )}
      </DropdownMenuContent>
    </DropdownMenu>
  );
}
