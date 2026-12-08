import { useEffect, useState } from "react";
import { Check, ShieldAlert, ShieldOff, X } from "lucide-react";
import type { ApprovalChoice, Item } from "../../../shared/sessions";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { useI18n } from "@/data/i18n";
import { cn } from "@/lib/utils";
import { approvalChoiceLabel, approvalDecisionLabel } from "./labels";

/** Minimum time an approval card must be visible before its buttons accept clicks. */
export const APPROVAL_CLICK_GUARD_MS = 400;

export interface ApprovalCardProps {
  item: Extract<Item, { type: "approval" }>;
  placement?: "timeline" | "bar";
  /** Whether "Allow once" renders as the page's primary button while waiting. */
  primaryAction?: boolean;
  /** Counter shown beside the header when several approvals wait at once (e.g. 1 of 3). */
  pendingPosition?: { current: number; total: number };
  /** True from the first click until the updated item comes back (or the RPC rejects). */
  locked?: boolean;
  /** Quiet error line shown under the card when answering failed. */
  error?: string;
  onDecide: (itemId: string, choice: ApprovalChoice) => void;
}

export function ApprovalCard({
  item,
  placement = "timeline",
  primaryAction = true,
  pendingPosition,
  locked = false,
  error,
  onDecide,
}: ApprovalCardProps) {
  const { t } = useI18n();
  const isWaiting = item.status === "in-progress";

  const [guard, setGuard] = useState<{
    itemId: string;
    shownAt: number;
    armed: boolean;
  }>(() => ({
    itemId: item.id,
    shownAt: Date.now(),
    armed: false,
  }));

  const currentShownAt = guard.itemId === item.id ? guard.shownAt : Date.now();
  const isArmedByTimer = guard.itemId === item.id && guard.armed;

  useEffect(() => {
    if (!isWaiting) return;
    const shownAt = Date.now();
    setGuard({ itemId: item.id, shownAt, armed: false });
    let timer: ReturnType<typeof setTimeout> | undefined;
    const schedule = (ms: number) => {
      timer = setTimeout(() => {
        const elapsed = Date.now() - shownAt;
        if (elapsed > 0 && elapsed < APPROVAL_CLICK_GUARD_MS) {
          schedule(APPROVAL_CLICK_GUARD_MS - elapsed);
          return;
        }
        setGuard((prev) =>
          prev.itemId === item.id ? { ...prev, armed: true } : prev,
        );
      }, ms);
    };
    schedule(APPROVAL_CLICK_GUARD_MS);
    return () => {
      if (timer !== undefined) clearTimeout(timer);
    };
  }, [item.id, isWaiting]);

  function handleOptionClick(choice: ApprovalChoice) {
    if (!isWaiting || locked) return;
    const armedNow =
      isArmedByTimer || Date.now() - currentShownAt >= APPROVAL_CLICK_GUARD_MS;
    if (!armedNow) return;
    onDecide(item.id, choice);
  }

  const showCounter =
    isWaiting && pendingPosition !== undefined && pendingPosition.total > 1;

  return (
    <div
      data-slot={placement === "bar" ? "approval-bar-card" : "approval-card"}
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
        <div className="mb-1.5 flex items-start justify-between gap-2">
          <div className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-0.5">
            {isWaiting ? (
              <ShieldAlert
                aria-hidden="true"
                className="size-3.5 shrink-0 text-warn-foreground"
              />
            ) : item.decision === "deny" ? (
              <X aria-hidden="true" className="size-3.5 shrink-0 text-crit" />
            ) : item.decision ? (
              <Check
                aria-hidden="true"
                className="size-3.5 shrink-0 text-ok-foreground"
              />
            ) : (
              <ShieldOff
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
              {t("sessions.roleApproval")}
            </span>
            <span
              data-slot="approval-tool"
              className="min-w-0 break-words font-mono text-xs font-semibold text-foreground"
            >
              {item.tool}
            </span>
          </div>
          {showCounter && (
            <Badge
              variant="secondary"
              data-slot="approval-counter"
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
          <pre
            data-slot="approval-detail"
            className={cn(
              "max-h-[240px] overflow-auto rounded-sm border border-border p-2 font-mono text-2xs leading-relaxed whitespace-pre-wrap break-words text-foreground",
              isWaiting ? "bg-card" : "bg-muted",
            )}
          >
            {item.detail}
          </pre>

          {isWaiting ? (
            <div
              data-slot="approval-actions"
              className="flex flex-wrap items-center gap-1.5"
            >
              {item.options.map((option) => (
                <Button
                  key={option.id}
                  type="button"
                  variant={
                    option.choice === "allow-once" && primaryAction
                      ? "default"
                      : "outline"
                  }
                  size="sm"
                  disabled={locked}
                  data-slot="approval-option"
                  data-choice={option.choice}
                  data-armed={isArmedByTimer ? "true" : "false"}
                  onClick={() => handleOptionClick(option.choice)}
                >
                  {approvalChoiceLabel(option.choice, t)}
                </Button>
              ))}
            </div>
          ) : item.decision ? (
            <p
              data-slot="approval-result"
              data-decision={item.decision}
              className="flex items-center gap-1.5 text-xs text-muted-foreground"
            >
              {item.decision === "deny" ? (
                <X aria-hidden="true" className="size-3.5 shrink-0 text-crit" />
              ) : (
                <Check
                  aria-hidden="true"
                  className="size-3.5 shrink-0 text-ok-foreground"
                />
              )}
              <span>{approvalDecisionLabel(item.decision, t)}</span>
            </p>
          ) : item.status === "cancelled" ? (
            <p
              data-slot="approval-result"
              data-decision="cancelled"
              className="text-xs text-muted-foreground"
            >
              {t("sessions.noLongerNeeded")}
            </p>
          ) : item.status === "failed" ? (
            <p
              data-slot="approval-result"
              data-decision="failed"
              className="text-xs text-crit"
            >
              {t("sessions.itemStatusFailed")}
            </p>
          ) : null}
        </div>
      </div>

      {error && (
        <p
          role="status"
          data-slot="approval-error"
          className="mt-1 px-1 text-2xs text-muted-foreground"
        >
          {error}
        </p>
      )}
    </div>
  );
}
