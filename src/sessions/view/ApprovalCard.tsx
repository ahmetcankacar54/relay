import { useId, useState, type Ref } from "react";
import { ShieldAlert } from "lucide-react";
import type { ApprovalChoice } from "../../../shared/sessions";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { useI18n } from "@/data/i18n";
import { engineText } from "../lib/engine-text";
import { ApprovalDialog } from "./ApprovalDialog";
import {
  ApprovalActions,
  ApprovalDetail,
  ApprovalDiffSummary,
  ApprovalTitle,
  type ApprovalItem,
} from "./ApprovalParts";
import { useClickGuard } from "./useClickGuard";

export { APPROVAL_CLICK_GUARD_MS } from "./useClickGuard";

export interface ApprovalCardProps {
  /** An approval that waits. */
  item: ApprovalItem;
  /** Counter shown beside the title when several approvals wait at once (e.g. 1 of 3). */
  pendingPosition?: { current: number; total: number };
  /** True from the first click until the updated item comes back (or the RPC rejects). */
  locked?: boolean;
  /** Quiet error line shown under the card when answering failed. */
  error?: string;
  onDecide: (itemId: string, choice: ApprovalChoice) => void;
  ref?: Ref<HTMLDivElement>;
}

/**
 * The one place an approval is asked, above the composer. One that only has text shows all of it
 * (in a scroller of its own) with every answer. One that changes files names them and opens the
 * whole change (Review): it allows nothing itself, as allowing happens where every line is on
 * screen; Deny is there at once.
 */
export function ApprovalCard({
  item,
  pendingPosition,
  locked = false,
  error,
  onDecide,
  ref,
}: ApprovalCardProps) {
  const { t, language } = useI18n();
  const waiting = item.status === "in-progress";
  const guard = useClickGuard(item.id, waiting);
  const [dialogOpen, setDialogOpen] = useState(false);
  const titleId = useId();
  const changesFiles = item.diffs.length > 0;

  function choose(choice: ApprovalChoice) {
    if (!waiting || locked || !guard.canClick()) return;
    onDecide(item.id, choice);
  }

  return (
    <div
      ref={ref}
      role="group"
      aria-labelledby={titleId}
      tabIndex={-1}
      data-slot="approval-bar-card"
      data-item-id={item.id}
      data-status={item.status}
      className="min-w-0 rounded-lg outline-none focus-visible:ring-[3px] focus-visible:ring-ring/50"
    >
      <div className="rounded-lg border border-warn/35 bg-warn/8 px-3 py-2.5">
        <div className="mb-2 flex items-start justify-between gap-2">
          <div className="flex min-w-0 items-start gap-2 text-sm">
            {/* As tall as a line of the text, so the mark stands beside its first one. */}
            <span className="flex h-lh shrink-0 items-center">
              <ShieldAlert
                aria-hidden="true"
                className="size-3.5 text-warn-foreground"
              />
            </span>
            <p id={titleId} className="min-w-0 break-words">
              <ApprovalTitle item={item} />
            </p>
          </div>
          {pendingPosition !== undefined && pendingPosition.total > 1 && (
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
          {changesFiles ? (
            <ApprovalDiffSummary diffs={item.diffs} />
          ) : (
            <ApprovalDetail
              detail={item.detail}
              className="max-h-[240px] overflow-auto bg-card"
            />
          )}
          <ApprovalActions
            item={item}
            primaryAction={!changesFiles}
            locked={locked}
            armed={guard.armed}
            onChoose={choose}
            only={changesFiles ? ["deny"] : undefined}
          >
            {changesFiles && (
              <Button
                type="button"
                size="sm"
                data-slot="approval-review"
                onClick={() => setDialogOpen(true)}
              >
                {t("sessions.approvalReview")}
              </Button>
            )}
          </ApprovalActions>
        </div>
      </div>

      {error && (
        <p
          role="status"
          data-slot="approval-error"
          className="mt-1 px-1 text-2xs text-muted-foreground"
        >
          {engineText(error, t, language)}
        </p>
      )}

      {changesFiles && (
        <ApprovalDialog
          item={item}
          open={dialogOpen}
          onOpenChange={setDialogOpen}
          locked={locked}
          error={error}
          onDecide={onDecide}
        />
      )}
    </div>
  );
}
