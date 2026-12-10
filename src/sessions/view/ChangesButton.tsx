import { FileDiff } from "lucide-react";
import { Button } from "@/components/ui/button";
import { useI18n } from "@/data/i18n";
import { useSessions, useSessionsStore } from "../store";

/** How many files the last answer lists, once there is one to count. */
function useChangedFileCount(threadId: string): number | undefined {
  return useSessions((s) => {
    const result = s.changes[threadId]?.result;
    if (!result || !result.repository || result.hidden) return undefined;
    return result.files.length;
  });
}

/** The thread header's "Changes" button: opens and closes the thread's Changes panel. */
export function ChangesButton({ threadId }: { threadId: string }) {
  const { t } = useI18n();
  const store = useSessionsStore();
  const open = useSessions((s) => s.changesOpen[threadId] === true);
  const count = useChangedFileCount(threadId);

  return (
    <Button
      type="button"
      variant="ghost"
      size="sm"
      data-slot="changes-button"
      aria-pressed={open}
      onClick={() => store.setChangesOpen(threadId, !open)}
      className={open ? "bg-accent" : undefined}
    >
      <FileDiff aria-hidden="true" />
      {/* A narrow header keeps room for the title: the word stays for screen readers. */}
      <span className="max-[719px]:sr-only">{t("sessions.changes.title")}</span>
      {count !== undefined && (
        <>
          <span
            aria-hidden="true"
            data-slot="changes-count"
            className="rounded-full bg-muted px-1.5 text-2xs tabular-nums text-muted-foreground"
          >
            {count}
          </span>
          <span className="sr-only">{t("sessions.fileCount", { count })}</span>
        </>
      )}
    </Button>
  );
}
