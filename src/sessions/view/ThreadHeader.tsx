import { useEffect, useRef, type ReactNode } from "react";
import { MoreHorizontal } from "lucide-react";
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
import { engineText } from "../lib/engine-text";
import { ChangesButton } from "./ChangesButton";
import { agentLabel } from "./labels";
import { TITLE_MAX_CHARS, type RenameInPlace } from "./useRenameInPlace";

export interface ThreadHeaderProps {
  thread: Thread;
  project?: Project;
  listButton: ReactNode;
  /** The title as a field while it is being renamed. */
  rename: RenameInPlace;
  onTogglePin: () => void;
  onToggleArchive: () => void;
  onMarkUnread: () => void;
  onRemove: () => void;
  /**
   * Shows the thread on paired phones again, or keeps it from them. Given only on the desktop and
   * while the thread's project is open to phones: without it the menu offers neither.
   */
  onTogglePhones?: () => void;
}

export function ThreadHeader({
  thread,
  project,
  listButton,
  rename,
  onTogglePin,
  onToggleArchive,
  onMarkUnread,
  onRemove,
  onTogglePhones,
}: ThreadHeaderProps) {
  const { t, language } = useI18n();
  const actionsRef = useRef<HTMLButtonElement | null>(null);
  const fieldRef = useRef<HTMLInputElement | null>(null);
  // Choosing Rename hands focus to the field, not back to the menu's button.
  const renamingRef = useRef(false);
  const headerSubtitle = [
    project?.name,
    agentLabel(thread.agent, t),
    thread.agent === "claude" ? thread.accountName : undefined,
    thread.archived ? t("sessions.archived") : undefined,
  ]
    .filter(Boolean)
    .join(" · ");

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
      className="flex h-13 shrink-0 items-center justify-between gap-3 border-b border-border px-4 min-[720px]:px-6"
    >
      <div className="flex min-w-0 flex-1 items-center gap-2">
        {listButton}
        <div className="min-w-0 flex-1">
          {rename.editing ? (
            <Input
              ref={fieldRef}
              data-slot="rename-field"
              data-tauri-drag-region="false"
              value={rename.value}
              maxLength={TITLE_MAX_CHARS}
              disabled={rename.busy}
              aria-label={t("sessions.sessionTitle")}
              aria-invalid={rename.error ? true : undefined}
              aria-describedby={
                rename.error ? "sessions-rename-error" : undefined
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
          {rename.editing && rename.error ? (
            <p
              id="sessions-rename-error"
              role="status"
              aria-live="polite"
              data-slot="rename-error"
              className="truncate text-xs text-crit"
            >
              {engineText(rename.error, t, language)}
            </p>
          ) : (
            <p
              title={headerSubtitle}
              className="truncate text-xs text-muted-foreground"
            >
              {headerSubtitle}
            </p>
          )}
        </div>
      </div>

      <div
        data-tauri-drag-region="false"
        className="flex shrink-0 items-center gap-1"
      >
        <ChangesButton threadId={thread.id} />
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
            onCloseAutoFocus={(event) => {
              if (!renamingRef.current) return;
              renamingRef.current = false;
              event.preventDefault();
            }}
          >
            <DropdownMenuItem
              onSelect={() => {
                renamingRef.current = true;
                rename.start(() => actionsRef.current?.focus());
              }}
            >
              {t("sessions.rename")}
            </DropdownMenuItem>
            <DropdownMenuItem onSelect={onTogglePin}>
              {thread.pinned ? t("sessions.unpin") : t("sessions.pin")}
            </DropdownMenuItem>
            {!thread.unread && (
              <DropdownMenuItem onSelect={onMarkUnread}>
                {t("sessions.markUnread")}
              </DropdownMenuItem>
            )}
            <DropdownMenuItem onSelect={onToggleArchive}>
              {thread.archived
                ? t("sessions.unarchive")
                : t("sessions.archive")}
            </DropdownMenuItem>
            {onTogglePhones && (
              <DropdownMenuItem
                data-slot="thread-phones"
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
            <DropdownMenuItem variant="destructive" onSelect={onRemove}>
              {t("sessions.remove")}
            </DropdownMenuItem>
          </DropdownMenuContent>
        </DropdownMenu>
      </div>
    </header>
  );
}
