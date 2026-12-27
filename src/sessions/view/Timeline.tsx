import { useMemo, type ReactNode } from "react";
import { ArrowDown } from "lucide-react";
import type { Item, Thread } from "../../../shared/sessions";
import { Button } from "@/components/ui/button";
import { Skeleton } from "@/components/ui/skeleton";
import { useI18n } from "@/data/i18n";
import { cn } from "@/lib/utils";
import { engineText } from "../lib/engine-text";
import { MarkdownContent } from "../lib/markdown";
import {
  groupTimelineItems,
  isImageOnly,
  reversibleTurns,
  type TimelineEntry,
} from "../lib/timeline";
import {
  notPassedOnKey,
  useSessions,
  type OpenThreadState,
  type PendingMessage,
} from "../store";
import { ApprovalTrace } from "./ApprovalTrace";
import { DelegationRow } from "./DelegationRow";
import { EmptyState } from "./EmptyState";
import { MessageImages } from "./MessageImages";
import { AnsweredQuestion } from "./QuestionCard";
import { TurnMenu } from "./RestoreParts";
import {
  NoticeRow,
  PendingRow,
  WaitingQuestionRow,
  WorkingRow,
} from "./TimelineRows";
import type { ThreadResponsesState } from "./useThreadResponses";
import { useJumpToItem } from "./useJumpToItem";
import type { ThreadScrollState } from "./useThreadScroll";
import { WorkGroup } from "./WorkGroup";

/**
 * A message a search result opened: a soft fill around it (8 px of the same fill beyond its box, so
 * nothing moves) that fades when the mark ends; under reduced motion a still outline instead.
 */
const JUMP_MARK_CLASS =
  "rounded-sm transition-[background-color,box-shadow] duration-700 data-[mark=soft]:bg-accent data-[mark=soft]:shadow-[0_0_0_8px_var(--color-accent)] data-[mark=still]:outline-2 data-[mark=still]:outline-offset-4 data-[mark=still]:outline-ring";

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
  /** Opens another thread: the sub-session of work given to another agent. */
  onOpenThread: (threadId: string) => void;
  onRetryPending: (clientMsgId: string) => void;
  /** The approval the card above the composer asks now. */
  askedApprovalId?: string;
  /** "Undo from here…" in each turn's menu: given only on the desktop, for a thread with a live
   * working copy and no turn running (R4g). */
  onUndoFrom?: (turn: number) => void;
  /** "Copy reverse patch…" in the menu of each finished turn whose edits the agent reported: given
   * only for a thread without a live working copy (R4g). */
  onReversePatch?: (turn: number) => void;
  isNarrow: boolean;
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
  onOpenThread,
  onRetryPending,
  askedApprovalId,
  onUndoFrom,
  onReversePatch,
  isNarrow,
}: TimelineProps) {
  const { t, language } = useI18n();
  const notPassedOn = useSessions((s) => s.notPassedOn);
  const imageOnlyText = t("sessions.images.imageOnly");
  const activeThreadId = thread.id;
  const entries = useMemo(
    () => groupTimelineItems(items, thread),
    [items, thread],
  );
  /** The turns whose menu offers a reverse patch. */
  const reversible = onReversePatch !== undefined;
  const moreAfter =
    openThread?.id === activeThreadId && openThread.moreAfter === true;
  const reversed = useMemo(
    () =>
      reversible
        ? reversibleTurns(items, thread, { moreAfter, projectPath })
        : undefined,
    [items, thread, reversible, moreAfter, projectPath],
  );
  const mark = useJumpToItem({
    scrollerRef: scroll.scrollerRef,
    jump: openThread?.id === activeThreadId ? openThread.jump : undefined,
    onLeaveBottom: scroll.leaveBottom,
  });
  /** The item a search result opened, marked: a soft fill that fades, or a still outline. */
  const markOf = (itemId: string) =>
    mark?.itemId === itemId ? (mark.still ? "still" : "soft") : undefined;

  // Elapsed start timestamp for the active turn's Working row.
  const turnUserMsg = [...items]
    .reverse()
    .find((item) => item.type === "user-message" && item.turn === thread.turn);
  const turnStartedAt = turnUserMsg?.createdAt ?? thread.updatedAt;

  const renderEntry = (entry: TimelineEntry): ReactNode => {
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
      case "user-message": {
        const hasText = !isImageOnly(item, imageOnlyText);
        const undoes = onUndoFrom !== undefined && item.turn > 0;
        const reverses = reversed?.has(item.turn) === true;
        return (
          <div
            key={item.id}
            data-slot="user-message"
            data-item-id={item.id}
            data-mark={markOf(item.id)}
            className={cn("flex flex-col items-end gap-2", JUMP_MARK_CLASS)}
          >
            {(hasText || undoes || reverses) && (
              <div className="flex w-full min-w-0 items-center justify-end gap-1">
                {(undoes || reverses) && (
                  <TurnMenu
                    onUndoFrom={
                      undoes ? () => onUndoFrom?.(item.turn) : undefined
                    }
                    onReversePatch={
                      reverses ? () => onReversePatch?.(item.turn) : undefined
                    }
                    roomy={isNarrow}
                  />
                )}
                {hasText && (
                  <div
                    data-slot="user-message-text"
                    className="max-w-[85%] min-w-0 rounded-lg border border-border bg-muted px-3.5 py-2.5 text-sm whitespace-pre-wrap break-words text-foreground"
                  >
                    {item.text}
                  </div>
                )}
              </div>
            )}
            <MessageImages ids={item.attachments} />
          </div>
        );
      }

      case "assistant-message":
        return (
          <div
            key={item.id}
            data-slot="assistant-message"
            data-item-id={item.id}
            data-mark={markOf(item.id)}
            className={cn("min-w-0", JUMP_MARK_CLASS)}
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
        return (
          <NoticeRow key={item.id} item={item} agent={thread.agent} t={t} />
        );

      case "delegation":
        return (
          <DelegationRow key={item.id} item={item} onOpen={onOpenThread} />
        );

      case "approval": {
        const key = `${activeThreadId}:${item.id}`;
        return (
          <ApprovalTrace
            key={item.id}
            item={item}
            projectPath={projectPath}
            homeDir={homeDir}
            locked={Boolean(responses.approvalLockedIds[key])}
            error={responses.approvalErrors[key]}
            asked={item.id === askedApprovalId}
            notPassedOn={Boolean(
              notPassedOn[notPassedOnKey(activeThreadId, item.id)],
            )}
            onDecide={(itemId, choice) =>
              void responses.handleDecideApproval(itemId, choice)
            }
          />
        );
      }

      case "question": {
        return item.status === "in-progress" ? (
          <WaitingQuestionRow key={item.id} item={item} t={t} />
        ) : (
          <AnsweredQuestion
            key={item.id}
            item={item}
            error={responses.questionErrors[`${activeThreadId}:${item.id}`]}
          />
        );
      }
    }
  };

  return (
    <div className="relative flex min-h-0 flex-1 flex-col">
      <div
        ref={scroll.scrollerRef}
        data-slot="timeline-scroller"
        onScroll={scroll.handleTimelineScroll}
        className="@container/stream min-h-0 flex-1 overflow-y-auto"
      >
        <div className="mx-auto flex w-full max-w-[760px] flex-col gap-4 px-4 py-4 min-[720px]:px-6">
          {openThread?.error && (
            <div
              role="alert"
              className="rounded-lg border border-destructive/30 bg-destructive/8 px-3 py-2 text-xs text-crit"
            >
              {engineText(openThread.error, t, language)}
            </div>
          )}

          {openThread?.loading && items.length === 0 && (
            <div className="flex flex-col gap-4" aria-busy="true">
              <Skeleton className="h-12 w-2/3 self-end" />
              <Skeleton className="h-20 w-full" />
            </div>
          )}

          {openThread?.id === activeThreadId &&
            !openThread.loading &&
            !openThread.error &&
            !openThread.more &&
            openThread.queued.length === 0 &&
            items.length === 0 &&
            pending.length === 0 &&
            !showWorkingRow && (
              <EmptyState slot="thread-empty">
                {t("sessions.emptyThread")}
              </EmptyState>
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

          {entries.map(renderEntry)}

          {openThread?.moreAfter && items.length > 0 && (
            <div className="flex justify-center">
              <Button
                type="button"
                variant="outline"
                size="sm"
                data-slot="show-later"
                disabled={openThread.loadingLater}
                onClick={scroll.handleLoadLater}
              >
                {t("sessions.showLater")}
              </Button>
            </div>
          )}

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
