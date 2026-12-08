import { useMemo } from "react";
import { ArrowDown } from "lucide-react";
import type { Item, Thread } from "../../../shared/sessions";
import { Button } from "@/components/ui/button";
import { Skeleton } from "@/components/ui/skeleton";
import { useI18n } from "@/data/i18n";
import { MarkdownContent } from "../lib/markdown";
import { groupTimelineItems } from "../lib/timeline";
import type { OpenThreadState, PendingMessage } from "../store";
import { ApprovalCard } from "./ApprovalCard";
import { MessageImages } from "./MessageImages";
import { QuestionCard } from "./QuestionCard";
import { NoticeRow, PendingRow, WorkingRow } from "./TimelineRows";
import type { ThreadResponsesState } from "./useThreadResponses";
import type { ThreadScrollState } from "./useThreadScroll";
import { WorkGroup } from "./WorkGroup";

export interface TimelineProps {
  thread: Thread;
  projectPath?: string;
  homeDir?: string;
  openThread?: OpenThreadState;
  items: readonly Item[];
  pending: readonly PendingMessage[];
  showWorkingRow: boolean;
  scroll: ThreadScrollState;
  responses: ThreadResponsesState;
  onOpenLink?: (url: string) => void;
  onRetryPending: (clientMsgId: string) => void;
}

export function Timeline({
  thread,
  projectPath,
  homeDir,
  openThread,
  items,
  pending,
  showWorkingRow,
  scroll,
  responses,
  onOpenLink,
  onRetryPending,
}: TimelineProps) {
  const { t } = useI18n();
  const activeThreadId = thread.id;
  const entries = useMemo(
    () => groupTimelineItems(items, thread),
    [items, thread],
  );

  // Elapsed start timestamp for the active turn's Working row.
  const turnUserMsg = [...items]
    .reverse()
    .find((item) => item.type === "user-message" && item.turn === thread.turn);
  const turnStartedAt = turnUserMsg?.createdAt ?? thread.updatedAt;

  return (
    <div className="relative flex min-h-0 flex-1 flex-col">
      <div
        ref={scroll.scrollerRef}
        data-slot="timeline-scroller"
        onScroll={scroll.handleTimelineScroll}
        className="min-h-0 flex-1 overflow-y-auto"
      >
        <div className="mx-auto flex w-full max-w-[760px] flex-col gap-4 px-4 py-4 min-[720px]:px-6">
          {openThread?.error && (
            <div
              role="alert"
              className="rounded-lg border border-destructive/30 bg-destructive/8 px-3 py-2 text-xs text-crit"
            >
              {openThread.error}
            </div>
          )}

          {openThread?.loading && items.length === 0 && (
            <div className="flex flex-col gap-4" aria-busy="true">
              <Skeleton className="h-12 w-2/3 self-end" />
              <Skeleton className="h-20 w-full" />
            </div>
          )}

          {openThread?.more && (
            <div className="flex justify-center">
              <Button
                type="button"
                variant="outline"
                size="sm"
                disabled={openThread.loadingMore}
                onClick={scroll.handleLoadEarlier}
              >
                {t("sessions.showEarlier")}
              </Button>
            </div>
          )}

          {entries.map((entry) => {
            if (entry.kind === "work-group") {
              return (
                <WorkGroup
                  key={entry.id}
                  entry={entry}
                  projectPath={projectPath}
                  homeDir={homeDir}
                />
              );
            }
            const item = entry.item;
            switch (item.type) {
              case "user-message":
                return (
                  <div
                    key={item.id}
                    data-slot="user-message"
                    className="flex flex-col items-end gap-2"
                  >
                    <div className="max-w-[85%] rounded-lg border border-border bg-muted px-3.5 py-2.5 text-sm whitespace-pre-wrap break-words text-foreground">
                      {item.text}
                    </div>
                    <MessageImages ids={item.attachments} />
                  </div>
                );

              case "assistant-message":
                return (
                  <div
                    key={item.id}
                    data-slot="assistant-message"
                    className="min-w-0"
                  >
                    <MarkdownContent text={item.text} onOpenLink={onOpenLink} />
                    {item.truncated && (
                      <p
                        data-slot="output-cut"
                        className="mt-1 text-2xs text-muted-foreground"
                      >
                        {t("sessions.outputCut")}
                      </p>
                    )}
                  </div>
                );

              case "notice":
                return <NoticeRow key={item.id} item={item} t={t} />;

              case "approval": {
                const key = `${activeThreadId}:${item.id}`;
                return (
                  <ApprovalCard
                    key={item.id}
                    item={item}
                    placement="timeline"
                    primaryAction={false}
                    locked={Boolean(responses.approvalLockedIds[key])}
                    error={responses.approvalErrors[key]}
                    onDecide={(itemId, choice) =>
                      void responses.handleDecideApproval(itemId, choice)
                    }
                    projectPath={projectPath}
                    homeDir={homeDir}
                  />
                );
              }

              case "question": {
                const key = `${activeThreadId}:${item.id}`;
                return (
                  <QuestionCard
                    key={item.id}
                    item={item}
                    placement="timeline"
                    draft={responses.questionDrafts[key] ?? ""}
                    onDraftChange={responses.handleQuestionDraftChange}
                    locked={Boolean(responses.questionLockedIds[key])}
                    error={responses.questionErrors[key]}
                    onAnswer={(itemId, answer) =>
                      void responses.handleAnswerQuestion(itemId, answer)
                    }
                  />
                );
              }
            }
          })}

          {pending.map((entry) => (
            <PendingRow
              key={entry.clientMsgId}
              entry={entry}
              onRetry={() => onRetryPending(entry.clientMsgId)}
              t={t}
            />
          ))}

          {showWorkingRow && <WorkingRow startedAt={turnStartedAt} t={t} />}
        </div>
      </div>

      {scroll.showJumpPill && (
        <div className="pointer-events-none absolute inset-x-0 bottom-3 flex justify-center">
          <Button
            type="button"
            variant="outline"
            size="sm"
            data-slot="jump-to-latest"
            onClick={scroll.jumpToLatest}
            className="pointer-events-auto rounded-full bg-control px-3 text-xs shadow-none"
          >
            <ArrowDown aria-hidden="true" className="size-3.5" />
            <span>{t("sessions.jumpToLatest")}</span>
          </Button>
        </div>
      )}
    </div>
  );
}
