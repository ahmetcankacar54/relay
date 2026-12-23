import { useState, type ReactNode } from "react";
import { AlertCircle, Clock, Info, ShieldAlert, X } from "lucide-react";
import type {
  ApprovalChoice,
  Failure,
  Item,
  Message,
  ThreadState,
} from "../../../shared/sessions";
import { Banner } from "@/components/Banner";
import { Button } from "@/components/ui/button";
import {
  Popover,
  PopoverContent,
  PopoverTrigger,
} from "@/components/ui/popover";
import { useI18n, type T } from "@/data/i18n";
import { engineText } from "../lib/engine-text";
import { continueText } from "../lib/limits";
import { ApprovalCard } from "./ApprovalCard";
import { accessModeLabel, failureBannerText } from "./labels";
import { QuestionCard } from "./QuestionCard";
import { useAnswerFocus } from "./useAnswerFocus";

const MAX_VISIBLE_QUEUED_CHIPS = 3;

/** First non-empty line of a queued message for the compact row above the composer. */
export function firstLineOf(text: string): string {
  const line = text
    .split(/\r?\n/)
    .map((part) => part.trim())
    .find((part) => part.length > 0);
  return line ?? text.trim();
}

/** Marks a queued message that asks for full access (text beside the tone, never tone alone). */
function FullAccessTag({ t }: { t: T }) {
  return (
    <span
      data-slot="queued-full-access"
      className="inline-flex shrink-0 items-center gap-0.5 rounded-sm border border-warn/40 bg-warn/10 px-1 text-2xs font-medium text-warn-foreground"
    >
      <ShieldAlert aria-hidden="true" className="size-3 shrink-0" />
      {accessModeLabel("full", t)}
    </span>
  );
}

export interface ComposerDockProps {
  threadState: ThreadState;
  running: boolean;
  error?: Failure;
  /** When the thread continues by itself (Unix ms), the renewal its last turn's limit names. */
  continueAt?: number;
  /** "Continue when it renews" or its Cancel was pressed and the engine has not answered yet. */
  schedulingContinue?: boolean;
  /** Has the thread continue when its limit renews (asks to confirm full access first when the
   * message that would run then asks for it). */
  onContinueAt?: () => void;
  /** The thread no longer continues by itself. */
  onContinueCancel?: () => void;
  actionError?: { id: number; message: string };
  onDismissActionError?: () => void;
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
  /** The composer, for the focus of a card that was answered by keyboard and is gone. */
  returnFocusTo: () => HTMLElement | null;
}

/**
 * Pinned stack directly above the composer (outside the timeline scroller so new timeline content
 * never moves waiting approval/question buttons under the pointer).
 */
export function ComposerDock({
  threadState,
  running,
  error,
  continueAt,
  schedulingContinue = false,
  onContinueAt,
  onContinueCancel,
  actionError,
  onDismissActionError,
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
  returnFocusTo,
}: ComposerDockProps) {
  const { t, language } = useI18n();
  const [queuePopoverOpen, setQueuePopoverOpen] = useState(false);

  const oldestApproval = waitingApprovals[0];
  const oldestQuestion = waitingQuestions[0];
  const answerFocus = useAnswerFocus(
    `${oldestQuestion?.id ?? ""} ${oldestApproval?.id ?? ""}`,
    returnFocusTo,
  );
  const showFailure = Boolean(error && !running);
  const showInterrupted = threadState === "interrupted";
  const showQueued = queued.length > 0;
  const showQueuedContinue = showQueued && !running && !showInterrupted;
  const visibleQueued = queued.slice(0, MAX_VISIBLE_QUEUED_CHIPS);
  const overflowQueuedCount = Math.max(
    0,
    queued.length - MAX_VISIBLE_QUEUED_CHIPS,
  );
  const showQueuePopover = queuePopoverOpen && overflowQueuedCount > 0;
  const now = Date.now();
  // A usage limit that names its renewal: the thread can continue by itself then.
  const atLimit = Boolean(showFailure && error?.class === "usage-limit");
  const renewalAhead =
    error?.resetsAt !== undefined &&
    Number.isFinite(error.resetsAt) &&
    error.resetsAt > now;
  const scheduled = continueAt !== undefined && !running;
  // Scheduled while the failure is not shown (the engine takes it away when a turn starts, so
  // only for the moment before its update arrives): said on its own.
  const scheduledAlone = scheduled && !atLimit;

  if (
    !oldestApproval &&
    !oldestQuestion &&
    !showFailure &&
    !showInterrupted &&
    !showQueued &&
    !actionError &&
    !scheduledAlone
  ) {
    return null;
  }

  const continueLine =
    scheduled && continueAt !== undefined ? (
      <div
        data-slot="continue-at"
        data-at={continueAt}
        className="flex flex-wrap items-center gap-2"
      >
        <Clock
          aria-hidden="true"
          className="size-4 shrink-0 text-muted-foreground"
        />
        <span className="min-w-0 break-words text-xs text-foreground">
          {continueText(continueAt, now, language, t)}
        </span>
        {onContinueCancel && (
          <Button
            type="button"
            variant="outline"
            size="xs"
            data-slot="continue-at-cancel"
            disabled={schedulingContinue}
            onClick={onContinueCancel}
            className="ms-auto shrink-0"
          >
            {t("sessions.cancel")}
          </Button>
        )}
      </div>
    ) : undefined;
  // Under a usage limit's failure: "Continue when it renews", or when it will once scheduled.
  // The banner keeps its shape (`null`, never `undefined`) while either may come.
  const continueDetail: ReactNode = !atLimit
    ? undefined
    : (continueLine ??
      (renewalAhead && onContinueAt ? (
        <div data-slot="continue-at-offer" className="flex justify-end">
          <Button
            type="button"
            variant="outline"
            size="xs"
            data-slot="continue-at-button"
            disabled={schedulingContinue}
            onClick={onContinueAt}
          >
            {t("sessions.continueWhenRenews")}
          </Button>
        </div>
      ) : null));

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
    } else if (error.class === "signed-out") {
      // Where Accounts cannot be opened (a phone), the sign-in is renewed on the Mac.
      failureAction = (
        <span
          data-slot="failure-action-renew-mac"
          className="text-xs text-muted-foreground"
        >
          {t("sessions.limits.renewOnMac")}
        </span>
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
      onClickCapture={answerFocus.onClickCapture}
      className="shrink-0 bg-background px-4 pt-2 min-[720px]:px-6"
    >
      <div className="mx-auto flex w-full max-w-[760px] flex-col gap-2">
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
            <Banner
              tone="error"
              role="alert"
              action={failureAction}
              detail={continueDetail}
            >
              <AlertCircle
                aria-hidden="true"
                className="size-4 shrink-0 text-crit"
              />
              <span className="min-w-0 break-words text-xs text-crit">
                {failureBannerText(error, language, t, now)}
              </span>
            </Banner>
          </div>
        )}

        {scheduledAlone && (
          <div className="rounded-lg border border-border bg-muted/70 px-3 py-2">
            {continueLine}
          </div>
        )}

        {actionError && (
          <div key={actionError.id} data-slot="action-error-banner">
            <Banner
              tone="error"
              role="status"
              onDismiss={onDismissActionError}
              dismissLabel={t("sessions.dismiss")}
            >
              <AlertCircle
                aria-hidden="true"
                className="size-4 shrink-0 text-crit"
              />
              <span className="min-w-0 break-words text-xs text-crit">
                {engineText(actionError.message, t, language)}
              </span>
            </Banner>
          </div>
        )}

        {oldestQuestion && (
          <div data-slot="question-bar">
            <QuestionCard
              key={oldestQuestion.id}
              ref={answerFocus.cardRef}
              item={oldestQuestion}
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
              ref={oldestQuestion ? undefined : answerFocus.cardRef}
              item={oldestApproval}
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

        {showQueued && (
          <div
            data-slot="queued-messages"
            className="flex flex-wrap items-center gap-1.5"
          >
            <span className="shrink-0 text-2xs font-medium text-muted-foreground">
              {t("sessions.queued")}
            </span>
            {visibleQueued.map((msg) => {
              const summary = firstLineOf(msg.text);
              return (
                <div
                  key={msg.id}
                  data-slot="queued-item"
                  data-message-id={msg.id}
                  className="inline-flex h-7 max-w-[min(220px,100%)] min-w-0 items-center gap-1 rounded-sm border border-border bg-card pl-2.5 pr-1 text-xs text-foreground"
                >
                  <span
                    data-slot="queued-text"
                    title={summary}
                    className="min-w-0 truncate"
                  >
                    {summary}
                  </span>
                  {msg.options.access === "full" && <FullAccessTag t={t} />}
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
                    <X aria-hidden="true" className="size-3" />
                  </Button>
                </div>
              );
            })}

            {overflowQueuedCount > 0 && (
              <Popover
                open={showQueuePopover}
                onOpenChange={setQueuePopoverOpen}
              >
                <PopoverTrigger asChild>
                  <Button
                    type="button"
                    variant="outline"
                    size="xs"
                    data-slot="queued-more"
                    className="h-7 shrink-0 px-2 text-xs shadow-none"
                  >
                    {t("sessions.queuedMore", { count: overflowQueuedCount })}
                  </Button>
                </PopoverTrigger>
                <PopoverContent
                  side="top"
                  align="start"
                  sideOffset={6}
                  aria-label={t("sessions.queued")}
                  data-slot="queued-popover"
                  className="w-80 max-w-[calc(100vw-2rem)] overflow-hidden p-0"
                >
                  <div className="flex items-center justify-between gap-2 border-b border-border bg-muted/40 px-3 py-2">
                    <span className="text-xs font-semibold text-muted-foreground">
                      {t("sessions.queued")} ({queued.length})
                    </span>
                  </div>
                  <ul className="max-h-60 divide-y divide-border overflow-y-auto">
                    {queued.map((msg) => {
                      const summary = firstLineOf(msg.text);
                      return (
                        <li
                          key={msg.id}
                          data-slot="queued-popover-item"
                          data-message-id={msg.id}
                          className="flex items-center gap-2 px-3 py-1.5"
                        >
                          <span
                            data-slot="queued-popover-text"
                            title={summary}
                            className="min-w-0 flex-1 truncate text-xs text-foreground"
                          >
                            {summary}
                          </span>
                          {msg.options.access === "full" && (
                            <FullAccessTag t={t} />
                          )}
                          <Button
                            type="button"
                            variant="ghost"
                            size="icon-xs"
                            data-slot="queued-popover-remove"
                            aria-label={t("sessions.removeQueued")}
                            title={t("sessions.removeQueued")}
                            disabled={Boolean(removingQueuedIds[msg.id])}
                            onClick={() => onRemoveQueued(msg.id)}
                          >
                            <X aria-hidden="true" className="size-3.5" />
                          </Button>
                        </li>
                      );
                    })}
                  </ul>
                </PopoverContent>
              </Popover>
            )}

            {showQueuedContinue && (
              <Button
                type="button"
                variant="outline"
                size="xs"
                data-slot="queued-continue"
                disabled={resuming}
                onClick={onResume}
                className="ml-auto shrink-0"
              >
                {t("sessions.continue")}
              </Button>
            )}
          </div>
        )}
      </div>
    </div>
  );
}
