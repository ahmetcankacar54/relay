import type { ReactNode } from "react";
import { AlertCircle, Info, X } from "lucide-react";
import type {
  ApprovalChoice,
  Failure,
  Item,
  Message,
  ThreadState,
} from "../../../shared/sessions";
import { Banner } from "@/components/Banner";
import { Button } from "@/components/ui/button";
import { useI18n } from "@/data/i18n";
import { ApprovalCard } from "./ApprovalCard";
import { failureBannerText } from "./labels";
import { QuestionCard } from "./QuestionCard";

/** First non-empty line of a queued message for the compact list above the composer. */
export function firstLineOf(text: string): string {
  const line = text
    .split(/\r?\n/)
    .map((part) => part.trim())
    .find((part) => part.length > 0);
  return line ?? text.trim();
}

export interface ComposerDockProps {
  threadState: ThreadState;
  running: boolean;
  error?: Failure;
  queued: readonly Message[];
  removingQueuedIds: Readonly<Record<string, true>>;
  resuming: boolean;
  retryingFailure: boolean;
  waitingApprovals: readonly Extract<Item, { type: "approval" }>[];
  waitingQuestions: readonly Extract<Item, { type: "question" }>[];
  approvalLockedFor: (itemId: string) => boolean;
  approvalErrorFor: (itemId: string) => string | undefined;
  onDecideApproval: (itemId: string, choice: ApprovalChoice) => void;
  questionDraftFor: (itemId: string) => string;
  onQuestionDraftChange: (itemId: string, next: string) => void;
  questionLockedFor: (itemId: string) => boolean;
  questionErrorFor: (itemId: string) => string | undefined;
  onAnswerQuestion: (itemId: string, answer: string) => void;
  onRemoveQueued: (messageId: string) => void;
  onResume: () => void;
  onOpenAccounts?: () => void;
  onTryAgain?: () => void;
}

/**
 * Pinned stack directly above the composer (outside the timeline scroller so new timeline content
 * never moves waiting approval/question buttons under the pointer).
 */
export function ComposerDock({
  threadState,
  running,
  error,
  queued,
  removingQueuedIds,
  resuming,
  retryingFailure,
  waitingApprovals,
  waitingQuestions,
  approvalLockedFor,
  approvalErrorFor,
  onDecideApproval,
  questionDraftFor,
  onQuestionDraftChange,
  questionLockedFor,
  questionErrorFor,
  onAnswerQuestion,
  onRemoveQueued,
  onResume,
  onOpenAccounts,
  onTryAgain,
}: ComposerDockProps) {
  const { t, language } = useI18n();

  const oldestApproval = waitingApprovals[0];
  const oldestQuestion = waitingQuestions[0];
  const showFailure = Boolean(error && !running);
  const showInterrupted = threadState === "interrupted";
  const showQueued = queued.length > 0;
  const showQueuedContinue = showQueued && !running && !showInterrupted;

  if (
    !oldestApproval &&
    !oldestQuestion &&
    !showFailure &&
    !showInterrupted &&
    !showQueued
  ) {
    return null;
  }

  let failureAction: ReactNode = undefined;
  if (showFailure && error) {
    if (error.class === "signed-out" && onOpenAccounts) {
      failureAction = (
        <Button
          type="button"
          variant="outline"
          size="xs"
          data-slot="failure-action-accounts"
          onClick={onOpenAccounts}
        >
          {t("sessions.openAccounts")}
        </Button>
      );
    } else if (error.class === "transport" && onTryAgain) {
      failureAction = (
        <Button
          type="button"
          variant="outline"
          size="xs"
          data-slot="failure-action-retry"
          disabled={retryingFailure}
          onClick={onTryAgain}
        >
          {t("sessions.retry")}
        </Button>
      );
    }
  }

  return (
    <div
      data-slot="composer-dock"
      className="shrink-0 border-t border-border bg-background px-4 pt-2.5 pb-1 min-[720px]:px-6"
    >
      <div className="mx-auto flex w-full max-w-[760px] flex-col gap-2">
        {showQueued && (
          <div
            data-slot="queued-messages"
            className="overflow-hidden rounded-lg border border-border bg-card"
          >
            <div className="flex items-center justify-between gap-2 border-b border-border bg-muted/40 px-3 py-1.5">
              <span className="text-2xs font-semibold text-muted-foreground">
                {t("sessions.queued")}
                {queued.length > 1 ? ` (${queued.length})` : ""}
              </span>
              {showQueuedContinue && (
                <Button
                  type="button"
                  variant="outline"
                  size="xs"
                  data-slot="queued-continue"
                  disabled={resuming}
                  onClick={onResume}
                >
                  {t("sessions.continue")}
                </Button>
              )}
            </div>
            <ul className="divide-y divide-border">
              {queued.map((msg) => (
                <li
                  key={msg.id}
                  data-slot="queued-item"
                  data-message-id={msg.id}
                  className="flex items-center gap-2 px-3 py-1.5"
                >
                  <span
                    data-slot="queued-text"
                    className="min-w-0 flex-1 truncate text-xs text-foreground"
                  >
                    {firstLineOf(msg.text)}
                  </span>
                  <Button
                    type="button"
                    variant="ghost"
                    size="icon-xs"
                    data-slot="queued-remove"
                    aria-label={t("sessions.removeQueued")}
                    title={t("sessions.removeQueued")}
                    disabled={Boolean(removingQueuedIds[msg.id])}
                    onClick={() => onRemoveQueued(msg.id)}
                  >
                    <X aria-hidden="true" className="size-3.5" />
                  </Button>
                </li>
              ))}
            </ul>
          </div>
        )}

        {showInterrupted && (
          <div
            role="status"
            data-slot="interrupted-banner"
            className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-border bg-muted/70 px-3 py-2"
          >
            <div className="flex min-w-0 items-center gap-2">
              <Info
                aria-hidden="true"
                className="size-4 shrink-0 text-muted-foreground"
              />
              <span className="min-w-0 break-words text-xs text-muted-foreground">
                {t("sessions.interruptedBanner")}
              </span>
            </div>
            {queued.length > 0 && (
              <Button
                type="button"
                variant="outline"
                size="xs"
                data-slot="interrupted-continue"
                disabled={resuming}
                onClick={onResume}
              >
                {t("sessions.continue")}
              </Button>
            )}
          </div>
        )}

        {showFailure && error && (
          <div data-slot="failure-banner" data-failure-class={error.class}>
            <Banner tone="error" role="alert" action={failureAction}>
              <AlertCircle
                aria-hidden="true"
                className="size-4 shrink-0 text-crit"
              />
              <span className="min-w-0 break-words text-xs text-crit">
                {failureBannerText(error, language, t)}
              </span>
            </Banner>
          </div>
        )}

        {oldestQuestion && (
          <div data-slot="question-bar">
            <QuestionCard
              key={oldestQuestion.id}
              item={oldestQuestion}
              placement="bar"
              pendingPosition={{
                current: 1,
                total: waitingQuestions.length,
              }}
              draft={questionDraftFor(oldestQuestion.id)}
              onDraftChange={onQuestionDraftChange}
              locked={questionLockedFor(oldestQuestion.id)}
              error={questionErrorFor(oldestQuestion.id)}
              onAnswer={onAnswerQuestion}
            />
          </div>
        )}

        {oldestApproval && (
          <div data-slot="approval-bar">
            <ApprovalCard
              key={oldestApproval.id}
              item={oldestApproval}
              placement="bar"
              primaryAction={true}
              pendingPosition={{
                current: 1,
                total: waitingApprovals.length,
              }}
              locked={approvalLockedFor(oldestApproval.id)}
              error={approvalErrorFor(oldestApproval.id)}
              onDecide={onDecideApproval}
            />
          </div>
        )}
      </div>
    </div>
  );
}
