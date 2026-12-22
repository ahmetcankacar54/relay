// The Changes panel beside a thread: what changed in its project folder since the last commit.

import { RefreshCw, X } from "lucide-react";
import type { Item } from "../../../shared/sessions";
import { Button } from "@/components/ui/button";
import { Skeleton } from "@/components/ui/skeleton";
import { useI18n } from "@/data/i18n";
import { cn } from "@/lib/utils";
import { useSessions, useSessionsStore } from "../store";
import { RepositoryChanges, SessionEdits } from "./ChangesFiles";

const NO_ITEMS: Item[] = [];

function SkeletonRows() {
  return (
    <div data-slot="changes-loading" className="flex flex-col gap-2">
      <Skeleton className="h-5 w-3/4" />
      <Skeleton className="h-5 w-2/3" />
      <Skeleton className="h-5 w-1/2" />
    </div>
  );
}

export function ChangesPanel({
  threadId,
  onClose,
}: {
  threadId: string;
  onClose: () => void;
}) {
  const { t } = useI18n();
  const store = useSessionsStore();
  const entry = useSessions((s) => s.changes[threadId]);
  const items = useSessions((s) =>
    s.openThread?.id === threadId ? s.openThread.items : NO_ITEMS,
  );
  const projectPath = useSessions((s) => {
    const thread =
      s.threads.find((candidate) => candidate.id === threadId) ??
      (s.openThread?.id === threadId ? s.openThread.thread : undefined);
    return thread
      ? s.projects.find((project) => project.id === thread.projectId)?.path
      : undefined;
  });

  const loading =
    !entry || entry.status === "idle" || entry.status === "loading";
  const failed = entry?.status === "failed";
  const result = entry?.result;
  const refresh = () => {
    store.loadChanges(threadId).catch(() => {});
  };

  let body;
  if (!result) {
    body = failed ? null : <SkeletonRows />;
  } else if (!result.repository) {
    body = (
      <div className="flex min-w-0 flex-col gap-3">
        <p
          data-slot="changes-not-repository"
          className="text-xs text-muted-foreground"
        >
          {t("sessions.changes.notRepository")}
        </p>
        <SessionEdits
          items={items}
          projectPath={projectPath}
          homeDir={store.client.homeDir}
        />
      </div>
    );
  } else if (result.hidden) {
    body = (
      <p data-slot="changes-hidden" className="text-xs text-muted-foreground">
        {t("sessions.changes.hidden")}
      </p>
    );
  } else {
    body = <RepositoryChanges changes={result} />;
  }

  return (
    <section
      data-slot="changes-panel"
      aria-label={t("sessions.changes.title")}
      aria-busy={loading || undefined}
      className="flex h-full min-h-0 w-full min-w-0 flex-col bg-background"
    >
      <header className="flex h-13 shrink-0 items-center justify-between gap-2 border-b border-border px-4">
        <h2 className="truncate text-sm font-semibold text-foreground">
          {t("sessions.changes.title")}
        </h2>
        <div className="flex shrink-0 items-center gap-1">
          <Button
            type="button"
            variant="ghost"
            size="icon-sm"
            aria-label={t("sessions.changes.refresh")}
            data-slot="changes-refresh"
            onClick={refresh}
          >
            <RefreshCw
              aria-hidden="true"
              className={cn("size-4", loading && "motion-safe:animate-spin")}
            />
          </Button>
          <Button
            type="button"
            variant="ghost"
            size="icon-sm"
            aria-label={t("sessions.changes.close")}
            data-slot="changes-close"
            onClick={onClose}
          >
            <X aria-hidden="true" className="size-4" />
          </Button>
        </div>
      </header>
      <div className="min-h-0 flex-1 overflow-x-hidden overflow-y-auto px-4 py-3">
        <div className="flex min-w-0 flex-col gap-3">
          {failed && (
            <p
              data-slot="changes-failed"
              className="flex flex-wrap items-center gap-2 text-xs text-muted-foreground"
            >
              <span>{t("sessions.changes.loadFailed")}</span>
              <Button
                type="button"
                variant="outline"
                size="xs"
                onClick={refresh}
              >
                {t("sessions.retry")}
              </Button>
            </p>
          )}
          {body}
        </div>
      </div>
    </section>
  );
}
