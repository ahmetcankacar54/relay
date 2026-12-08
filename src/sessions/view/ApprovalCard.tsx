import { useState, type ReactNode } from "react";
import { Check, Maximize2, ShieldAlert, ShieldOff, X } from "lucide-react";
import type { ApprovalChoice } from "../../../shared/sessions";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { useI18n } from "@/data/i18n";
import { cn } from "@/lib/utils";
import { ApprovalDialog } from "./ApprovalDialog";
import {
  ApprovalActions,
  ApprovalContent,
  ApprovalDiffSummary,
  ApprovalResult,
  approvalDiffs,
  hasApprovalContent,
  type ApprovalItem,
} from "./ApprovalParts";
import { useClickGuard } from "./useClickGuard";

export { APPROVAL_CLICK_GUARD_MS } from "./useClickGuard";

export interface ApprovalCardProps {
  item: ApprovalItem;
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
  /** For the paths of the approval's diffs. */
  projectPath?: string;
  homeDir?: string;
}

export function ApprovalCard({
  item,
  placement = "timeline",
  primaryAction = true,
  pendingPosition,
  locked = false,
  error,
  onDecide,
  projectPath,
  homeDir,
}: ApprovalCardProps) {
  const { t } = useI18n();
  const isWaiting = item.status === "in-progress";
  const guard = useClickGuard(item.id, isWaiting);
  const [dialogOpen, setDialogOpen] = useState(false);
  const diffs = approvalDiffs(item);
  const shortBar = placement === "bar" && diffs.length > 0;

  function handleOptionClick(choice: ApprovalChoice) {
    if (!isWaiting || locked || !guard.canClick()) return;
    onDecide(item.id, choice);
  }

  const showCounter =
    isWaiting && pendingPosition !== undefined && pendingPosition.total > 1;

  let body: ReactNode;
  if (shortBar) {
    // The bar repeats a waiting approval: for a file change it names the files and opens the
    // whole change in the dialog; the card in the timeline shows it in full too.
    // It allows nothing itself: allowing happens where the whole change is on screen.
    body = (
      <ApprovalDiffSummary
        diffs={diffs}
        projectPath={projectPath}
        homeDir={homeDir}
      />
    );
  } else if (placement === "bar") {
    body = (
      <pre
        data-slot="approval-detail"
        className={cn(
          "max-h-[240px] overflow-auto rounded-sm border border-border p-2 font-mono text-2xs leading-relaxed whitespace-pre-wrap break-words text-foreground",
          isWaiting ? "bg-card" : "bg-muted",
        )}
      >
        {item.detail}
      </pre>
    );
  } else if (hasApprovalContent(item)) {
    body = (
      <div
        data-slot="approval-scroller"
        role="region"
        aria-label={`${t("sessions.roleApproval")} ${item.tool}`}
        tabIndex={0}
        className="max-h-80 space-y-2 overflow-auto rounded-sm outline-none focus-visible:ring-[3px] focus-visible:ring-ring/50"
      >
        <ApprovalContent
          item={item}
          projectPath={projectPath}
          homeDir={homeDir}
        />
      </div>
    );
  }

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
          <div className="flex shrink-0 items-center gap-1">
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
            {placement === "timeline" && hasApprovalContent(item) && (
              <Button
                type="button"
                variant="ghost"
                size="icon-xs"
                data-slot="approval-open-larger"
                aria-label={t("sessions.approvalOpenLarger")}
                title={t("sessions.approvalOpenLarger")}
                onClick={() => setDialogOpen(true)}
              >
                <Maximize2 aria-hidden="true" className="size-3.5" />
              </Button>
            )}
          </div>
        </div>

        <div className="flex flex-col gap-2">
          {body}
          {isWaiting && shortBar ? (
            <ApprovalActions
              item={item}
              primaryAction={false}
              locked={locked}
              armed={guard.armed}
              onChoose={handleOptionClick}
              only={["deny"]}
            >
              <Button
                type="button"
                variant={primaryAction ? "default" : "outline"}
                size="sm"
                data-slot="approval-review"
                onClick={() => setDialogOpen(true)}
              >
                {t("sessions.approvalReview")}
              </Button>
            </ApprovalActions>
          ) : isWaiting ? (
            <ApprovalActions
              item={item}
              primaryAction={primaryAction}
              locked={locked}
              armed={guard.armed}
              onChoose={handleOptionClick}
            />
          ) : (
            <ApprovalResult item={item} />
          )}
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

      {(placement === "timeline" || shortBar) && (
        <ApprovalDialog
          item={item}
          open={dialogOpen}
          onOpenChange={setDialogOpen}
          locked={locked}
          error={error}
          onDecide={onDecide}
          projectPath={projectPath}
          homeDir={homeDir}
        />
      )}
    </div>
  );
}
