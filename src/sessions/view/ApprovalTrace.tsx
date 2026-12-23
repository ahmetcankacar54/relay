import { useState } from "react";
import type { ApprovalChoice } from "../../../shared/sessions";
import { useI18n } from "@/data/i18n";
import { cn } from "@/lib/utils";
import { approvalSubject } from "../lib/approval-subject";
import { engineText } from "../lib/engine-text";
import { ApprovalDialog } from "./ApprovalDialog";
import {
  approvalOutcome,
  diffTotals,
  hasApprovalContent,
  type ApprovalItem,
} from "./ApprovalParts";
import { DiffCounts } from "./DiffBlock";
import { TRACE_CLASS, TRACE_TEXT_CLASS, TraceDot } from "./TimelineRows";

export interface ApprovalTraceProps {
  item: ApprovalItem;
  projectPath?: string;
  homeDir?: string;
  /** True from the first click until the updated item comes back (or the RPC rejects). */
  locked?: boolean;
  /** Why the last answer did not go out. */
  error?: string;
  /** The card above the composer asks this one: it says the error, not this line. */
  asked?: boolean;
  /** The owner's answer never reached the agent (`SessionsState.notPassedOn`). */
  notPassedOn?: boolean;
  onDecide: (itemId: string, choice: ApprovalChoice) => void;
}

/**
 * What the stream keeps of an approval: one line that says what was asked and what became of it.
 * It answers nothing itself: the approval is asked above the composer (ApprovalCard). Pressing the
 * line opens the whole of it (ApprovalDialog), with the buttons while it still waits.
 */
export function ApprovalTrace({
  item,
  projectPath,
  homeDir,
  locked = false,
  error,
  asked = false,
  notPassedOn = false,
  onDecide,
}: ApprovalTraceProps) {
  const { t, language } = useI18n();
  const [open, setOpen] = useState(false);
  const { state, words, Icon, tone } = approvalOutcome(item, notPassedOn, t);
  const waiting = state === "waiting";
  const subject = approvalSubject(item, projectPath, homeDir);
  const totals = diffTotals(item.diffs);
  const outcome = (
    <span
      data-slot={waiting ? "approval-waiting" : "approval-result"}
      data-decision={waiting ? undefined : state}
      className={cn("shrink-0", tone)}
    >
      {words}
    </span>
  );
  const line = (
    <>
      <Icon aria-hidden="true" className={cn("size-3.5 shrink-0", tone)} />
      <span className={TRACE_TEXT_CLASS}>
        {waiting && outcome}
        {waiting && <TraceDot />}
        <span className="flex min-w-0 items-baseline gap-1.5">
          {subject.tool && (
            <span className="max-w-1/2 shrink-0 truncate">{subject.tool}</span>
          )}
          <span
            data-slot="approval-subject"
            title={subject.title}
            className="min-w-0 truncate font-mono text-2xs"
          >
            {subject.text}
          </span>
          {item.diffs.length > 0 && (
            <span className="shrink-0 text-2xs">
              <DiffCounts
                {...totals}
                minus="−"
                label={t("sessions.changes.lineCounts", totals)}
              />
            </span>
          )}
        </span>
        {!waiting && <TraceDot />}
        {!waiting && outcome}
      </span>
    </>
  );

  return (
    <div
      data-slot="approval-trace"
      data-item-id={item.id}
      data-status={item.status}
      className="min-w-0"
    >
      {/* One that was withdrawn may have come with nothing more to show. */}
      {waiting || hasApprovalContent(item) ? (
        <button
          type="button"
          data-slot="approval-show"
          onClick={() => setOpen(true)}
          className={cn(
            TRACE_CLASS,
            "outline-none hover:bg-accent focus-visible:ring-[3px] focus-visible:ring-ring/50",
          )}
        >
          {line}
          <span className="shrink-0 pl-1 text-2xs text-foreground">
            {t("common.show")}
          </span>
        </button>
      ) : (
        <div className={TRACE_CLASS}>{line}</div>
      )}
      {error && !asked && (
        <p
          role="status"
          data-slot="approval-error"
          className="text-2xs text-muted-foreground"
        >
          {engineText(error, t, language)}
        </p>
      )}
      <ApprovalDialog
        item={item}
        open={open}
        onOpenChange={setOpen}
        locked={locked}
        error={error}
        notPassedOn={notPassedOn}
        onDecide={onDecide}
      />
    </div>
  );
}
