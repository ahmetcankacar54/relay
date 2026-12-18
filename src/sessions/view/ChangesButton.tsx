import { FileDiff } from "lucide-react";
import { Button } from "@/components/ui/button";
import { useI18n } from "@/data/i18n";
import { worktreeDeleted } from "../lib/worktree";
import { useSessions, useSessionsStore } from "../store";

/** How many files the last answer lists, once there is one to count; none once the thread's
 * working copy was deleted (that answer was of a folder that is gone), and none while the answer
 * is from before a restore of it. */
function useChangedFileCount(threadId: string): number | undefined {
  return useSessions((s) => {
    const thread =
      s.threads.find((candidate) => candidate.id === threadId) ??
      (s.openThread?.id === threadId ? s.openThread.thread : undefined);
    if (worktreeDeleted(thread)) return undefined;
    const entry = s.changes[threadId];
    const result = entry?.stale ? undefined : entry?.result;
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
