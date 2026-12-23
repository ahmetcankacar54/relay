import { PlusIcon, SettingsIcon } from "@/components/icons";
import { Button } from "@/components/ui/button";
import type { T } from "@/data/i18n";

/**
 * The foot of the list: Add project, and the session settings (Settings → General, whose Sessions
 * group holds the default access, the notifications and keeping the Mac awake). A client that can
 * do neither, a phone, has none.
 */
export function ThreadListFooter({
  busy,
  onAddProject,
  onOpenSettings,
  t,
}: {
  busy: boolean;
  onAddProject?: () => void;
  onOpenSettings?: () => void;
  t: T;
}) {
  if (!onAddProject && !onOpenSettings) return null;
  return (
    <div className="flex h-10 shrink-0 items-center justify-between gap-2 border-t border-border px-2">
      {onAddProject ? (
        <Button
          type="button"
          variant="ghost"
          size="sm"
          disabled={busy}
          onClick={onAddProject}
          className="h-7 px-2 text-muted-foreground hover:text-foreground in-data-[density=compact]:text-sm"
        >
          <PlusIcon className="size-3.5" />
          <span>{t("sessions.addProject")}</span>
        </Button>
      ) : (
        <span />
      )}
      {onOpenSettings && (
        <Button
          type="button"
          variant="ghost"
          size="icon-xs"
          data-slot="session-settings"
          aria-label={t("sessions.sessionSettings")}
          title={t("sessions.sessionSettings")}
          onClick={onOpenSettings}
          className="text-muted-foreground"
        >
          <SettingsIcon className="size-3.5" />
        </Button>
      )}
    </div>
  );
}
