import { MoreHorizontal } from "lucide-react";
import type { Project } from "../../../shared/sessions";
import { PlusIcon } from "@/components/icons";
import { Button } from "@/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuCheckboxItem,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import type { T } from "@/data/i18n";
import type { SessionsStore } from "../store";
import { LimitsRow } from "./LimitsRow";

/**
 * The foot of the list: the limits row, Add project and the list's menu (Show archived, and
 * Session settings… where the client can open the app's pages).
 */
export function ThreadListFooter({
  store,
  projects,
  canPickFolder,
  busy,
  includeArchived,
  t,
  handleAddProject,
}: {
  store: SessionsStore;
  projects: readonly Project[];
  canPickFolder: boolean;
  busy: boolean;
  includeArchived: boolean;
  t: T;
  handleAddProject: () => Promise<void>;
}) {
  // Where the client can open the app's pages: Settings → General, whose Sessions group holds
  // the default access, the notifications and keeping the Mac awake.
  const canOpenPages = Boolean(store.client.openPage);
  return (
    <>
      <LimitsRow />

      <div className="flex h-10 shrink-0 items-center justify-between gap-2 border-t border-border px-2">
        <div>
          {canPickFolder && projects.length > 0 && (
            <Button
              type="button"
              variant="ghost"
              size="sm"
              disabled={busy}
              onClick={() => void handleAddProject()}
              className="h-7 px-2 text-xs text-muted-foreground hover:text-foreground"
            >
              <PlusIcon className="size-3.5" />
              <span>{t("sessions.addProject")}</span>
            </Button>
          )}
        </div>
        <DropdownMenu>
          <DropdownMenuTrigger asChild>
            <Button
              type="button"
              variant="ghost"
              size="icon-xs"
              aria-label={t("sessions.listOptions")}
            >
              <MoreHorizontal className="size-3.5" />
            </Button>
          </DropdownMenuTrigger>
          <DropdownMenuContent align="end" side="top">
            <DropdownMenuCheckboxItem
              checked={includeArchived}
              onCheckedChange={(checked) =>
                void store.setIncludeArchived(checked === true)
              }
            >
              {t("sessions.showArchived")}
            </DropdownMenuCheckboxItem>
            {canOpenPages && (
              <>
                <DropdownMenuSeparator />
                <DropdownMenuItem
                  data-slot="session-settings"
                  onSelect={() => store.client.openPage?.("ayarlar/genel")}
                >
                  {t("sessions.sessionSettings")}
                </DropdownMenuItem>
              </>
            )}
          </DropdownMenuContent>
        </DropdownMenu>
      </div>
    </>
  );
}
