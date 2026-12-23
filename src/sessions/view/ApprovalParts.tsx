// The parts an approval is drawn from, shared by its card above the composer, its dialog and its
// line in the stream. `tool`, `detail` and every diff are text an agent sent: they reach the screen
// as text nodes only, and all of it is drawn (nothing shortened or folded) beside a button that
// allows the action.

import { useMemo, type ReactNode } from "react";
import {
  AlertTriangle,
  Check,
  ShieldAlert,
  ShieldOff,
  X,
  type LucideIcon,
} from "lucide-react";
import type { ApprovalChoice, FileDiff, Item } from "../../../shared/sessions";
import { Button } from "@/components/ui/button";
import { useI18n, type T } from "@/data/i18n";
import { cn } from "@/lib/utils";
import { approvalFields } from "../lib/approval-fields";
import { approvalKind } from "../lib/approval-subject";
import { SCROLL_FOCUS_CLASS, useScrollFocus } from "../lib/use-scroll-focus";
import { DiffBlock, DiffCounts } from "./DiffBlock";
import { approvalChoiceLabel, approvalDecisionLabel } from "./labels";

export type ApprovalItem = Extract<Item, { type: "approval" }>;

/** Whether there is anything to draw of what the agent sent, beside the tool's name. */
export function hasApprovalContent(item: ApprovalItem): boolean {
  return item.detail.length > 0 || item.diffs.length > 0;
}

/** Lines added and removed by all of an approval's diffs. */
export function diffTotals(diffs: readonly FileDiff[]): {
  added: number;
  removed: number;
} {
  return {
    added: diffs.reduce((sum, diff) => sum + diff.added, 0),
    removed: diffs.reduce((sum, diff) => sum + diff.removed, 0),
  };
}

/** What became of an approval: a mark and its words. Only what went wrong, or waits, has a tone. */
export interface ApprovalOutcome {
  state: ApprovalChoice | "waiting" | "not-passed-on" | "cancelled" | "failed";
  words: string;
  Icon: LucideIcon;
  tone?: string;
}

/**
 * `notPassedOn`: the owner answered, the agent never got the answer and the engine took it back,
 * so nothing was decided.
 */
export function approvalOutcome(
  item: ApprovalItem,
  notPassedOn: boolean,
  t: T,
): ApprovalOutcome {
  if (item.decision) {
    return {
      state: item.decision,
      words: approvalDecisionLabel(item.decision, t),
      Icon: item.decision === "deny" ? X : Check,
    };
  }
  switch (item.status) {
    case "in-progress":
      return {
        state: "waiting",
        words: t("sessions.stateWaitingApproval"),
        Icon: ShieldAlert,
        tone: "text-warn-foreground",
      };
    case "failed":
      return {
        state: "failed",
        words: t("sessions.itemStatusFailed"),
        Icon: AlertTriangle,
        tone: "text-crit",
      };
    default:
      return notPassedOn
        ? {
            state: "not-passed-on",
            words: t("sessions.approvalNotPassedOn"),
            Icon: AlertTriangle,
            tone: "text-warn-foreground",
          }
        : {
            state: "cancelled",
            words: t("sessions.noLongerNeeded"),
            Icon: ShieldOff,
          };
  }
}

/**
 * What an approval is called where it is asked and where it is shown whole: the question while it
 * waits, "Approval" after; then the tool's name, as the agent gives it.
 */
export function ApprovalTitle({ item }: { item: ApprovalItem }) {
  const { t } = useI18n();
  const kind = approvalKind(item);
  const files = new Set(item.diffs.map((diff) => diff.path)).size;
  return (
    <>
      <span data-slot="approval-title" className="font-semibold">
        {item.status !== "in-progress"
          ? t("sessions.roleApproval")
          : kind === "files"
            ? t("sessions.approvalAskFiles", { count: files })
            : kind === "command"
              ? t("sessions.approvalAskCommand")
              : t("sessions.approvalAskOther")}
      </span>{" "}
      <span
        data-slot="approval-tool"
        className="ms-1 min-w-0 break-words font-mono text-2xs font-normal text-muted-foreground"
      >
        {item.tool}
      </span>
    </>
  );
}

/**
 * The approval's text, then each diff with every line; nothing folds. Each diff's path is the one
 * the engine sent, as it sent it.
 */
export function ApprovalContent({ item }: { item: ApprovalItem }) {
  const { t } = useI18n();
  return (
    <>
      {item.detail.length > 0 && (
        <ApprovalDetail detail={item.detail} className="shrink-0 bg-card" />
      )}
      {item.diffs.map((diff, index) => (
        <DiffBlock
          key={`${index}:${diff.path}`}
          slot="approval-diff"
          diff={diff}
          pathAsSent
          lines="all"
          countsLabel={t("sessions.changes.lineCounts", {
            added: diff.added,
            removed: diff.removed,
          })}
        />
      ))}
    </>
  );
}

const DETAIL_CLASS =
  "rounded-sm border border-border p-2 font-mono text-2xs leading-relaxed text-foreground";

/**
 * An approval's text: as labelled lines (`Path: …`) when it is one flat object of short text
 * values, otherwise exactly as it came. Either way every character of it is on screen.
 */
export function ApprovalDetail({
  detail,
  className,
}: {
  detail: string;
  className?: string;
}) {
  const shaped = useMemo(() => approvalFields(detail), [detail]);
  // In the bar it has a height of its own and may scroll.
  const scrollFocus = useScrollFocus<HTMLElement>();
  if (!shaped) {
    return (
      <pre
        ref={scrollFocus}
        data-slot="approval-detail"
        className={cn(
          DETAIL_CLASS,
          "whitespace-pre-wrap break-words",
          SCROLL_FOCUS_CLASS,
          className,
        )}
      >
        {detail}
      </pre>
    );
  }
  return (
    <div
      ref={scrollFocus}
      data-slot="approval-detail"
      data-shape="fields"
      className={cn(
        DETAIL_CLASS,
        "flex flex-col gap-0.5",
        SCROLL_FOCUS_CLASS,
        className,
      )}
    >
      {shaped.lead.map((line, index) => (
        <p key={index} className="break-words [overflow-wrap:anywhere]">
          {line}
        </p>
      ))}
      <dl data-slot="approval-fields" className="flex flex-col gap-0.5">
        {shaped.fields.map((field) => (
          <div
            key={field.name}
            data-slot="approval-field"
            className="flex min-w-0 flex-wrap gap-x-1"
          >
            <dt className="shrink-0 text-muted-foreground">{field.name}:</dt>
            <dd className="min-w-0 whitespace-pre-wrap [overflow-wrap:anywhere]">
              {field.value}
            </dd>
          </div>
        ))}
      </dl>
    </div>
  );
}

/**
 * The short form of an approval with diffs, for a card that only opens it: the paths and the
 * summed counts. Each path is the one the engine sent, whole and as it sent it (a long one wraps).
 */
export function ApprovalDiffSummary({ diffs }: { diffs: readonly FileDiff[] }) {
  const { t } = useI18n();
  const totals = diffTotals(diffs);
  return (
    <div
      data-slot="approval-diff-summary"
      className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-1 text-2xs"
    >
      <ul className="flex min-w-0 flex-wrap gap-x-3 gap-y-0.5">
        {diffs.map((diff, index) => (
          <li
            key={`${index}:${diff.path}`}
            data-slot="approval-summary-path"
            title={diff.path}
            className="max-w-full min-w-0 font-mono whitespace-pre-wrap text-foreground [overflow-wrap:anywhere]"
          >
            {diff.path}
          </li>
        ))}
      </ul>
      <span data-slot="approval-summary-counts">
        <DiffCounts
          {...totals}
          minus="−"
          label={t("sessions.changes.lineCounts", totals)}
        />
      </span>
    </div>
  );
}

/**
 * The answer buttons of a waiting approval: only the options the agent offered, and of those only
 * the `only` choices when given. `children` come first in the row; Deny stands apart at its end.
 */
export function ApprovalActions({
  item,
  primaryAction,
  locked,
  armed,
  onChoose,
  only,
  children,
}: {
  item: ApprovalItem;
  primaryAction: boolean;
  locked: boolean;
  armed: boolean;
  onChoose: (choice: ApprovalChoice) => void;
  only?: readonly ApprovalChoice[];
  children?: ReactNode;
}) {
  const { t } = useI18n();
  const options = only
    ? item.options.filter((option) => only.includes(option.choice))
    : item.options;
  return (
    <div
      data-slot="approval-actions"
      className="flex flex-wrap items-center gap-1.5"
    >
      {children}
      {options.map((option) => (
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
          data-armed={armed ? "true" : "false"}
          onClick={() => onChoose(option.choice)}
          className={option.choice === "deny" ? "ms-auto" : undefined}
        >
          {approvalChoiceLabel(option.choice, t)}
        </Button>
      ))}
    </div>
  );
}

/** What became of an approval that no longer waits, under the whole of it. */
export function ApprovalResult({
  item,
  notPassedOn = false,
}: {
  item: ApprovalItem;
  notPassedOn?: boolean;
}) {
  const { t } = useI18n();
  const { state, words, Icon, tone } = approvalOutcome(item, notPassedOn, t);
  if (state === "waiting") return null;
  return (
    <p
      data-slot="approval-result"
      data-decision={state}
      className={cn(
        "flex items-center gap-1.5 text-xs",
        tone ?? "text-muted-foreground",
      )}
    >
      <Icon aria-hidden="true" className="size-3.5 shrink-0" />
      <span>{words}</span>
    </p>
  );
}
