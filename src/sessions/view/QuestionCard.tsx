import { useId, type Ref } from "react";
import { Check, HelpCircle } from "lucide-react";
import type { Item } from "../../../shared/sessions";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { useI18n } from "@/data/i18n";
import { cn } from "@/lib/utils";
import { engineText } from "../lib/engine-text";

type QuestionItem = Extract<Item, { type: "question" }>;

export interface QuestionCardProps {
  /** A question that waits. */
  item: QuestionItem;
  /** Counter shown beside the header when several questions wait at once (e.g. 1 of 2). */
  pendingPosition?: { current: number; total: number };
  /** The text typed so far for a question without choices. */
  draft: string;
  onDraftChange: (itemId: string, next: string) => void;
  /** True from the first click/submit until the updated item comes back (or rejects). */
  locked?: boolean;
  /** Quiet error line shown under the card when answering failed. */
  error?: string;
  onAnswer: (itemId: string, answer: string) => void;
  ref?: Ref<HTMLDivElement>;
}

/** The one place a question is asked, above the composer. */
export function QuestionCard({
  item,
  pendingPosition,
  draft,
  onDraftChange,
  locked = false,
  error,
  onAnswer,
  ref,
}: QuestionCardProps) {
  const { t } = useI18n();
  const titleId = useId();

  function submitAnswer(answer: string) {
    if (item.status !== "in-progress" || locked) return;
    const trimmed = answer.trim();
    if (!trimmed) return;
    onAnswer(item.id, trimmed);
  }

  return (
    <div
      ref={ref}
      role="group"
      aria-labelledby={titleId}
      tabIndex={-1}
      data-slot="question-bar-card"
      data-item-id={item.id}
      data-status={item.status}
      className="min-w-0 rounded-lg outline-none focus-visible:ring-[3px] focus-visible:ring-ring/50"
    >
      <div className="rounded-lg border border-warn/35 bg-warn/8 px-3 py-2.5">
        <div className="mb-2 flex items-start justify-between gap-2">
          <div className="flex min-w-0 items-start gap-2 text-sm">
            {/* As tall as a line of the text, so the mark stands beside its first one. */}
            <span className="flex h-lh shrink-0 items-center">
              <HelpCircle
                aria-hidden="true"
                className="size-3.5 text-warn-foreground"
              />
              <span className="sr-only">{t("sessions.roleQuestion")}</span>
            </span>
            <p
              id={titleId}
              data-slot="question-prompt"
              className="min-w-0 font-semibold whitespace-pre-wrap break-words text-foreground"
            >
              {item.prompt}
            </p>
          </div>
          {pendingPosition !== undefined && pendingPosition.total > 1 && (
            <Badge
              variant="secondary"
              data-slot="question-counter"
              className="shrink-0 tabular-nums"
            >
              {t("sessions.pendingOf", {
                current: pendingPosition.current,
                total: pendingPosition.total,
              })}
            </Badge>
          )}
        </div>

        {item.choices.length > 0 ? (
          <div
            data-slot="question-choices"
            className="flex flex-wrap items-center gap-1.5"
          >
            {item.choices.map((choice, index) => (
              <Button
                key={`${index}:${choice}`}
                type="button"
                variant="outline"
                size="sm"
                disabled={locked}
                data-slot="question-choice"
                onClick={() => submitAnswer(choice)}
              >
                {choice}
              </Button>
            ))}
          </div>
        ) : (
          <form
            data-slot="question-form"
            className="flex items-center gap-2"
            onSubmit={(event) => {
              event.preventDefault();
              submitAnswer(draft);
            }}
          >
            <Input
              type="text"
              value={draft}
              onChange={(event) => onDraftChange(item.id, event.target.value)}
              placeholder={t("sessions.answerPlaceholder")}
              aria-label={t("sessions.answerPlaceholder")}
              disabled={locked}
              data-slot="question-input"
              className="h-7 min-w-0 flex-1 bg-control text-xs shadow-none"
            />
            <Button
              type="submit"
              variant="outline"
              size="sm"
              disabled={locked || !draft.trim()}
              data-slot="question-send"
            >
              {t("sessions.send")}
            </Button>
          </form>
        )}
      </div>

      {error && <QuestionError error={error} />}
    </div>
  );
}

/** A question that no longer waits, as the stream keeps it: what was asked and the answer. */
export function AnsweredQuestion({
  item,
  error,
}: {
  item: QuestionItem;
  error?: string;
}) {
  const { t } = useI18n();
  const answered = item.answer !== undefined;
  const Icon = answered ? Check : HelpCircle;
  return (
    <div
      data-slot="question-card"
      data-item-id={item.id}
      data-status={item.status}
      className="min-w-0"
    >
      <div className="rounded-lg border border-border bg-card px-3 py-2.5">
        <div className="mb-1.5 flex min-w-0 items-center gap-1.5">
          <Icon
            aria-hidden="true"
            className={cn(
              "size-3.5 shrink-0",
              answered ? "text-ok-foreground" : "text-muted-foreground",
            )}
          />
          <span className="text-2xs font-medium text-muted-foreground">
            {t("sessions.roleQuestion")}
          </span>
        </div>
        <div className="flex flex-col gap-2">
          <p
            data-slot="question-prompt"
            className="text-sm whitespace-pre-wrap break-words text-foreground"
          >
            {item.prompt}
          </p>
          {answered ? (
            <p
              data-slot="question-answer"
              className="flex items-start gap-1.5 text-xs whitespace-pre-wrap break-words text-muted-foreground"
            >
              <Check
                aria-hidden="true"
                className="mt-0.5 size-3.5 shrink-0 text-ok-foreground"
              />
              <span className="min-w-0 break-words">{item.answer}</span>
            </p>
          ) : (
            item.status === "cancelled" && (
              <p
                data-slot="question-status"
                className="text-xs text-muted-foreground"
              >
                {t("sessions.noLongerNeeded")}
              </p>
            )
          )}
        </div>
      </div>
      {error && <QuestionError error={error} />}
    </div>
  );
}

/** Why the last answer did not go out. */
function QuestionError({ error }: { error: string }) {
  const { t, language } = useI18n();
  return (
    <p
      role="status"
      data-slot="question-error"
      className="mt-1 px-1 text-2xs text-muted-foreground"
    >
      {engineText(error, t, language)}
    </p>
  );
}
