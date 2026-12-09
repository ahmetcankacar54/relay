// The parts an approval is drawn from, shared by its card in the timeline, its bar above the
// composer and its larger dialog. `tool`, `detail` and every diff are text an agent sent: they
// reach the screen as text nodes only, and all of it is drawn (nothing shortened or folded) while
// a button that allows the action is on screen.

import { useMemo, type ReactNode } from "react";
import { Check, X } from "lucide-react";
import type { ApprovalChoice, FileDiff, Item } from "../../../shared/sessions";
import { Button } from "@/components/ui/button";
import { useI18n } from "@/data/i18n";
import { cn } from "@/lib/utils";
import { approvalFields } from "../lib/approval-fields";
import { formatDisplayPath } from "../lib/paths";
import { SCROLL_FOCUS_CLASS, useScrollFocus } from "../lib/use-scroll-focus";
import { DiffBlock, DiffCounts } from "./DiffBlock";
import { approvalChoiceLabel, approvalDecisionLabel } from "./labels";

export type ApprovalItem = Extract<Item, { type: "approval" }>;

/** The diffs an approval carries; none when the engine did not send the field. */
export function approvalDiffs(item: ApprovalItem): readonly FileDiff[] {
  return item.diffs ?? [];
}

/** Whether there is anything to draw in the approval's scroller. */
export function hasApprovalContent(item: ApprovalItem): boolean {
  return item.detail.length > 0 || approvalDiffs(item).length > 0;
}

/**
 * The approval's text, then each diff with every line. While it waits nothing folds; once it is
 * answered each diff folds to its header line and can be opened again.
 */
export function ApprovalContent({
  item,
  projectPath,
  homeDir,
}: {
  item: ApprovalItem;
  projectPath?: string;
  homeDir?: string;
}) {
  const { t } = useI18n();
  const waiting = item.status === "in-progress";
  return (
    <>
      {item.detail.length > 0 && (
        <ApprovalDetail
          detail={item.detail}
          className={cn("shrink-0", waiting ? "bg-card" : "bg-muted")}
        />
      )}
      {approvalDiffs(item).map((diff, index) => (
        <DiffBlock
          key={`${index}:${diff.path}`}
          slot="approval-diff"
          diff={diff}
          projectPath={projectPath}
          homeDir={homeDir}
          lines="all"
          foldable={!waiting}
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

/** The bar's short form of an approval with diffs: the paths and the summed counts. */
export function ApprovalDiffSummary({
  diffs,
  projectPath,
  homeDir,
}: {
  diffs: readonly FileDiff[];
  projectPath?: string;
  homeDir?: string;
}) {
  const { t } = useI18n();
  const added = diffs.reduce((sum, diff) => sum + diff.added, 0);
  const removed = diffs.reduce((sum, diff) => sum + diff.removed, 0);
  return (
    <div
      data-slot="approval-diff-summary"
      className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-1 text-2xs"
    >
      <ul className="flex min-w-0 flex-wrap gap-x-3 gap-y-0.5">
        {diffs.map((diff, index) => {
          const formatted = formatDisplayPath(diff.path, projectPath, homeDir);
          return (
            <li
              key={`${index}:${diff.path}`}
              data-slot="approval-summary-path"
              title={formatted.tooltip}
              className="max-w-full min-w-0 truncate font-mono text-foreground"
            >
              {formatted.display}
            </li>
          );
        })}
      </ul>
      <span data-slot="approval-summary-counts">
        <DiffCounts
          added={added}
          removed={removed}
          minus="−"
          label={t("sessions.changes.lineCounts", { added, removed })}
        />
      </span>
    </div>
  );
}

/**
 * The answer buttons of a waiting approval: only the options the agent offered, and of those only
 * the `only` choices when given. `children` come first in the row.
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
        >
          {approvalChoiceLabel(option.choice, t)}
        </Button>
      ))}
    </div>
  );
}

/** What became of an approval that no longer waits. */
export function ApprovalResult({ item }: { item: ApprovalItem }) {
  const { t } = useI18n();
  if (item.decision) {
    return (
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
    );
  }
  if (item.status === "cancelled") {
    return (
      <p
        data-slot="approval-result"
        data-decision="cancelled"
        className="text-xs text-muted-foreground"
      >
        {t("sessions.noLongerNeeded")}
      </p>
    );
  }
  if (item.status === "failed") {
    return (
      <p
        data-slot="approval-result"
        data-decision="failed"
        className="text-xs text-crit"
      >
        {t("sessions.itemStatusFailed")}
      </p>
    );
  }
  return null;
}
