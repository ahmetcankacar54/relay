import { FileDiff } from "lucide-react";
import type { ChangesSummary, Thread } from "../../../shared/sessions";
import { Button } from "@/components/ui/button";
import { useI18n, type T } from "@/data/i18n";
import { worktreeDeleted } from "../lib/worktree";
import { useSessions, useSessionsStore } from "../store";

/** The branch and the counts of the folder a thread works in, as last read; nothing once its
 * working copy was deleted (that was of a folder that is gone). */
export function useThreadSummary(
  thread: Pick<Thread, "id" | "worktree">,
): ChangesSummary | undefined {
  const summary = useSessions((s) => s.summaries[thread.id]);
  return worktreeDeleted(thread) ? undefined : summary;
}

/** The figures beside "Changes": the lines, or the files where no line was counted, and the new
 * files, whose lines git does not count. None for no change, or a count that was cut. */
function figures(summary: ChangesSummary | undefined, t: T): string {
  if (!summary?.repository || summary.truncated) return "";
  const { files, untracked, added, removed } = summary;
  return [
    added > 0 || removed > 0
      ? `+${added} −${removed}`
      : files > 0 && t("sessions.fileCount", { count: files }),
    untracked > 0 && t("sessions.changes.newFiles", { count: untracked }),
  ]
    .filter(Boolean)
    .join(" · ");
}

/** The thread header's "Changes" button: opens and closes the thread's Changes panel, and says how
 * much changed since the last commit. A header that is not wide keeps the room for the title: the
 * figures become the number of files, then the word goes too (it stays for screen readers). */
export function ChangesButton({
  thread,
}: {
  thread: Pick<Thread, "id" | "worktree">;
}) {
  const { t } = useI18n();
  const store = useSessionsStore();
  const open = useSessions((s) => s.changesOpen[thread.id] === true);
  const summary = useThreadSummary(thread);
  const shown = figures(summary, t);
  const files = summary ? summary.files + summary.untracked : 0;
  // For the tooltip and for screen readers: every count, each in words.
  const said =
    summary && shown
      ? [
          t("sessions.fileCount", { count: files }),
          t("sessions.changes.lineCounts", {
            added: summary.added,
            removed: summary.removed,
          }),
          summary.untracked > 0 &&
            t("sessions.changes.newFiles", { count: summary.untracked }),
        ]
          .filter(Boolean)
          .join(" · ")
      : undefined;

  return (
    <Button
      type="button"
      variant="ghost"
      size="sm"
      data-slot="changes-button"
      aria-pressed={open}
      title={said}
      onClick={() => store.setChangesOpen(thread.id, !open)}
      className={open ? "bg-accent" : undefined}
    >
      <FileDiff aria-hidden="true" />
      <span className="@max-[448px]/header:sr-only">
        {t("sessions.changes.title")}
      </span>
      {/* An open panel lists the files with their counts beside it. */}
      {said && !open && (
        <span
          aria-hidden="true"
          data-slot="changes-count"
          className="text-2xs font-normal text-muted-foreground tabular-nums"
        >
          <span className="@max-[528px]/header:hidden">{shown}</span>
          <span className="@min-[528px]/header:hidden">{files}</span>
        </span>
      )}
      {said && <span className="sr-only">{said}</span>}
    </Button>
  );
}
