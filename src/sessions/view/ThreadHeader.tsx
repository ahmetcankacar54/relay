import type { ReactNode } from "react";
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
import { useI18n } from "@/data/i18n";
import { ChangesButton } from "./ChangesButton";
import { agentLabel } from "./labels";

export interface ThreadHeaderProps {
  thread: Thread;
  project?: Project;
  listButton: ReactNode;
  onRename: () => void;
  onTogglePin: () => void;
  onToggleArchive: () => void;
  onRemove: () => void;
}

export function ThreadHeader({
  thread,
  project,
  listButton,
  onRename,
  onTogglePin,
  onToggleArchive,
  onRemove,
}: ThreadHeaderProps) {
  const { t } = useI18n();
  const headerSubtitle = [
    project?.name,
    agentLabel(thread.agent, t),
    thread.agent === "claude" ? thread.accountName : undefined,
    thread.archived ? t("sessions.archived") : undefined,
  ]
    .filter(Boolean)
    .join(" · ");

  return (
    <header
      data-slot="thread-header"
      data-tauri-drag-region="deep"
      className="flex h-13 shrink-0 items-center justify-between gap-3 border-b border-border px-4 min-[720px]:px-6"
    >
      <div className="flex min-w-0 flex-1 items-center gap-2">
        {listButton}
        <div className="min-w-0 flex-1">
          <h2 className="truncate text-sm font-semibold text-foreground">
            {thread.title || t("sessions.untitled")}
          </h2>
          <p className="truncate text-xs text-muted-foreground">
            {headerSubtitle}
          </p>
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
              type="button"
              variant="ghost"
              size="icon-sm"
              aria-label={t("sessions.threadActions")}
            >
              <MoreHorizontal className="size-4" />
            </Button>
          </DropdownMenuTrigger>
          <DropdownMenuContent align="end">
            <DropdownMenuItem onSelect={onRename}>
              {t("sessions.rename")}
            </DropdownMenuItem>
            <DropdownMenuItem onSelect={onTogglePin}>
              {thread.pinned ? t("sessions.unpin") : t("sessions.pin")}
            </DropdownMenuItem>
            <DropdownMenuItem onSelect={onToggleArchive}>
              {thread.archived
                ? t("sessions.unarchive")
                : t("sessions.archive")}
            </DropdownMenuItem>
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
