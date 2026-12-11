import { Check, HelpCircle } from "lucide-react";
import type { Item } from "../../../shared/sessions";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { useI18n } from "@/data/i18n";
import { cn } from "@/lib/utils";
import { engineText } from "../lib/engine-text";

export interface QuestionCardProps {
  item: Extract<Item, { type: "question" }>;
  placement?: "timeline" | "bar";
  /** Counter shown beside the header when several questions wait at once (e.g. 1 of 2). */
  pendingPosition?: { current: number; total: number };
  /** Controlled draft text for free-text questions so bar and timeline stay in sync. */
  draft: string;
  onDraftChange: (itemId: string, next: string) => void;
  /** True from the first click/submit until the updated item comes back (or rejects). */
  locked?: boolean;
  /** Quiet error line shown under the card when answering failed. */
  error?: string;
  onAnswer: (itemId: string, answer: string) => void;
}

export function QuestionCard({
  item,
  placement = "timeline",
  pendingPosition,
  draft,
  onDraftChange,
  locked = false,
  error,
  onAnswer,
}: QuestionCardProps) {
  const { t, language } = useI18n();
  const isWaiting = item.status === "in-progress";
  const showCounter =
    isWaiting && pendingPosition !== undefined && pendingPosition.total > 1;

  function submitAnswer(answer: string) {
    if (!isWaiting || locked) return;
    const trimmed = answer.trim();
    if (!trimmed) return;
    onAnswer(item.id, trimmed);
  }

  return (
    <div
      data-slot={placement === "bar" ? "question-bar-card" : "question-card"}
      data-item-id={item.id}
      data-status={item.status}
      data-placement={placement}
      className="min-w-0"
    >
      <div
        className={cn(
          "rounded-lg border px-3 py-2.5",
          isWaiting ? "border-warn/35 bg-warn/8" : "border-border bg-card",
        )}
      >
        <div className="mb-1.5 flex items-center justify-between gap-2">
          <div className="flex min-w-0 items-center gap-1.5">
            {isWaiting ? (
              <HelpCircle
                aria-hidden="true"
                className="size-3.5 shrink-0 text-warn-foreground"
              />
            ) : item.answer !== undefined ? (
              <Check
                aria-hidden="true"
                className="size-3.5 shrink-0 text-ok-foreground"
              />
            ) : (
              <HelpCircle
                aria-hidden="true"
                className="size-3.5 shrink-0 text-muted-foreground"
              />
            )}
            <span
              className={cn(
                "text-2xs font-medium",
                isWaiting ? "text-warn-foreground" : "text-muted-foreground",
              )}
            >
              {t("sessions.roleQuestion")}
            </span>
          </div>
          {showCounter && (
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

        <div className="flex flex-col gap-2">
          <p
            data-slot="question-prompt"
            className="text-sm whitespace-pre-wrap break-words text-foreground"
          >
            {item.prompt}
          </p>

          {isWaiting ? (
            item.choices.length > 0 ? (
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
                  onChange={(event) =>
                    onDraftChange(item.id, event.target.value)
                  }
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
            )
          ) : item.answer !== undefined ? (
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
          ) : item.status === "cancelled" ? (
            <p
              data-slot="question-status"
              className="text-xs text-muted-foreground"
            >
              {t("sessions.noLongerNeeded")}
            </p>
          ) : null}
        </div>
      </div>

      {error && (
        <p
          role="status"
          data-slot="question-error"
          className="mt-1 px-1 text-2xs text-muted-foreground"
        >
          {engineText(error, t, language)}
        </p>
      )}
    </div>
  );
}
