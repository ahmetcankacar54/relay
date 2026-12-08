import { useEffect, useRef, useState } from "react";
import {
  Bot,
  Brain,
  Check,
  CheckCircle2,
  ChevronRight,
  Circle,
  FileText,
  Globe,
  Pencil,
  Search,
  Terminal,
  Wrench,
  X,
} from "lucide-react";
import type { FileDiff, Item, ToolKind } from "../../../shared/sessions";
import {
  Collapsible,
  CollapsibleContent,
  CollapsibleTrigger,
} from "@/components/ui/collapsible";
import { useI18n, type T } from "@/data/i18n";
import { cn } from "@/lib/utils";
import { formatDisplayPath, formatStepTitle } from "../lib/paths";
import {
  formatWorkSummary,
  type WorkGroupEntry,
  type WorkItem,
} from "../lib/timeline";
import { itemStatusLabel, planStatusLabel } from "./labels";
import { SessionSpinner } from "./StateMark";

function ToolKindIcon({ tool }: { tool: ToolKind }) {
  const cls = "size-3.5 shrink-0 text-muted-foreground";
  switch (tool) {
    case "command":
      return <Terminal aria-hidden="true" className={cls} />;
    case "edit":
      return <Pencil aria-hidden="true" className={cls} />;
    case "read":
      return <FileText aria-hidden="true" className={cls} />;
    case "search":
      return <Search aria-hidden="true" className={cls} />;
    case "fetch":
      return <Globe aria-hidden="true" className={cls} />;
    case "subagent":
      return <Bot aria-hidden="true" className={cls} />;
    case "think":
      return <Brain aria-hidden="true" className={cls} />;
    case "mcp":
    case "other":
      return <Wrench aria-hidden="true" className={cls} />;
  }
}

function StepStateIcon({ status, t }: { status: Item["status"]; t: T }) {
  const label = itemStatusLabel(status, t);
  if (status === "in-progress") {
    return (
      <span className="inline-flex shrink-0 items-center" title={label}>
        <SessionSpinner />
        <span className="sr-only">{label}</span>
      </span>
    );
  }
  if (status === "completed") {
    return (
      <span className="inline-flex shrink-0 items-center" title={label}>
        <Check
          aria-hidden="true"
          className="size-3.5 shrink-0 text-ok-foreground"
        />
        <span className="sr-only">{label}</span>
      </span>
    );
  }
  return (
    <span className="inline-flex shrink-0 items-center" title={label}>
      <X
        aria-hidden="true"
        className={cn(
          "size-3.5 shrink-0",
          status === "failed" ? "text-crit" : "text-muted-foreground",
        )}
      />
      <span className="sr-only">{label}</span>
    </span>
  );
}

function DiffBlock({
  diff,
  projectPath,
  homeDir,
}: {
  diff: FileDiff;
  projectPath?: string;
  homeDir?: string;
}) {
  const lines = diff.patch.split(/\r?\n/);
  const formatted = formatDisplayPath(diff.path, projectPath, homeDir);
  return (
    <div
      data-slot="step-diff"
      className="overflow-hidden rounded-sm border border-border bg-card"
    >
      <div className="flex items-center justify-between gap-2 border-b border-border bg-muted/60 px-2.5 py-1 text-2xs">
        <span
          data-slot="diff-path"
          title={formatted.tooltip}
          className="min-w-0 truncate font-mono text-foreground"
        >
          {formatted.display}
        </span>
        <span className="flex shrink-0 items-center gap-1.5 font-mono tabular-nums">
          <span className="text-ok-foreground">+{diff.added}</span>
          <span className="text-crit">-{diff.removed}</span>
        </span>
      </div>
      <pre className="max-h-80 overflow-auto p-2 font-mono text-2xs leading-relaxed whitespace-pre text-foreground">
        {lines.map((line, index) => {
          const isAdd = line.startsWith("+") && !line.startsWith("+++");
          const isDel = line.startsWith("-") && !line.startsWith("---");
          const isHunk = line.startsWith("@@");
          return (
            <span
              key={index}
              className={cn(
                "block px-1",
                isAdd && "bg-ok/10 text-ok-foreground",
                isDel && "bg-destructive/10 text-crit",
                isHunk && "text-muted-foreground",
              )}
            >
              {line}
            </span>
          );
        })}
      </pre>
    </div>
  );
}

export function StepRow({
  item,
  defaultOpen = false,
  projectPath,
  homeDir,
}: {
  item: Extract<Item, { type: "tool-call" }>;
  defaultOpen?: boolean;
  projectPath?: string;
  homeDir?: string;
}) {
  const { t } = useI18n();
  const [open, setOpen] = useState(defaultOpen);
  const hasOutput = item.output !== undefined && item.output.length > 0;
  const hasInput = item.input !== undefined && item.input.length > 0;
  const hasDiffs = item.diffs.length > 0;
  const hasDetails = hasInput || hasOutput || hasDiffs || item.truncated;
  const formattedTitle = formatStepTitle(
    item.title,
    item.tool,
    projectPath,
    homeDir,
  );

  if (!hasDetails) {
    return (
      <div
        data-slot="step-row"
        className="flex min-h-7 items-center gap-2 rounded-sm px-2 py-1 text-xs text-foreground"
      >
        <ToolKindIcon tool={item.tool} />
        <span
          title={formattedTitle.tooltip}
          className={cn(
            "min-w-0 flex-1 truncate",
            item.tool === "command" && "font-mono",
          )}
        >
          {formattedTitle.text}
        </span>
        <StepStateIcon status={item.status} t={t} />
      </div>
    );
  }

  return (
    <Collapsible
      open={open}
      onOpenChange={setOpen}
      data-slot="step-row"
      className="min-w-0"
    >
      <CollapsibleTrigger asChild>
        <button
          type="button"
          className="flex min-h-7 w-full items-center gap-2 rounded-sm px-2 py-1 text-left text-xs text-foreground outline-none hover:bg-accent focus-visible:ring-[3px] focus-visible:ring-ring/50"
        >
          <ChevronRight
            aria-hidden="true"
            className={cn(
              "size-3 shrink-0 text-muted-foreground motion-safe:transition-transform",
              open && "rotate-90",
            )}
          />
          <ToolKindIcon tool={item.tool} />
          <span
            title={formattedTitle.tooltip}
            className={cn(
              "min-w-0 flex-1 truncate",
              item.tool === "command" && "font-mono",
            )}
          >
            {formattedTitle.text}
          </span>
          <StepStateIcon status={item.status} t={t} />
        </button>
      </CollapsibleTrigger>
      <CollapsibleContent className="mt-1 flex flex-col gap-2 pl-5 pr-1 pb-1">
        {hasDiffs && (
          <div className="flex flex-col gap-2">
            {item.diffs.map((diff, index) => (
              <DiffBlock
                key={`${diff.path}-${index}`}
                diff={diff}
                projectPath={projectPath}
                homeDir={homeDir}
              />
            ))}
          </div>
        )}
        {hasInput && !hasDiffs && (
          <div className="flex flex-col gap-1">
            <span className="text-2xs font-medium text-muted-foreground">
              {t("sessions.input")}
            </span>
            <pre className="max-h-80 overflow-auto rounded-sm border border-border bg-card p-2 font-mono text-2xs whitespace-pre-wrap break-words text-foreground">
              {item.input}
            </pre>
          </div>
        )}
        {hasOutput && (
          <div className="flex flex-col gap-1">
            <span className="text-2xs font-medium text-muted-foreground">
              {t("sessions.output")}
            </span>
            <pre className="max-h-80 overflow-auto rounded-sm border border-border bg-card p-2 font-mono text-2xs whitespace-pre-wrap break-words text-foreground">
              {item.output}
            </pre>
          </div>
        )}
        {item.truncated && (
          <p data-slot="output-cut" className="text-2xs text-muted-foreground">
            {t("sessions.outputCut")}
          </p>
        )}
      </CollapsibleContent>
    </Collapsible>
  );
}

export function ReasoningRow({
  item,
  defaultOpen = false,
}: {
  item: Extract<Item, { type: "reasoning" }>;
  defaultOpen?: boolean;
}) {
  const { t } = useI18n();
  const [open, setOpen] = useState(defaultOpen);

  return (
    <Collapsible
      open={open}
      onOpenChange={setOpen}
      data-slot="reasoning-row"
      className="min-w-0"
    >
      <CollapsibleTrigger asChild>
        <button
          type="button"
          className="flex min-h-7 w-full items-center gap-2 rounded-sm px-2 py-1 text-left text-xs text-muted-foreground outline-none hover:bg-accent hover:text-foreground focus-visible:ring-[3px] focus-visible:ring-ring/50"
        >
          <ChevronRight
            aria-hidden="true"
            className={cn(
              "size-3 shrink-0 motion-safe:transition-transform",
              open && "rotate-90",
            )}
          />
          <Brain aria-hidden="true" className="size-3.5 shrink-0" />
          <span className="min-w-0 flex-1 truncate">
            {t("sessions.roleThinking")}
          </span>
          {item.status === "in-progress" && <SessionSpinner />}
        </button>
      </CollapsibleTrigger>
      <CollapsibleContent className="mt-1 pl-5 pr-2 pb-1">
        <p className="text-xs italic whitespace-pre-wrap break-words text-muted-foreground">
          {item.text}
        </p>
        {item.truncated && (
          <p
            data-slot="output-cut"
            className="mt-1 text-2xs text-muted-foreground"
          >
            {t("sessions.outputCut")}
          </p>
        )}
      </CollapsibleContent>
    </Collapsible>
  );
}

export function PlanCard({ item }: { item: Extract<Item, { type: "plan" }> }) {
  const { t } = useI18n();
  return (
    <div
      data-slot="plan-card"
      className="rounded-lg border border-border bg-card px-3 py-2.5"
    >
      <div className="mb-1.5 text-xs font-semibold text-muted-foreground">
        {t("sessions.rolePlan")}
      </div>
      <ul className="flex flex-col gap-1.5 text-xs text-foreground">
        {item.entries.map((entry, idx) => {
          const statusText = planStatusLabel(entry.status, t);
          return (
            <li
              key={`${item.id}-${idx}`}
              className="flex items-start gap-2 leading-relaxed"
            >
              <span
                className="mt-0.5 inline-flex shrink-0 items-center"
                title={statusText}
              >
                {entry.status === "completed" ? (
                  <CheckCircle2
                    aria-hidden="true"
                    className="size-3.5 text-ok-foreground"
                  />
                ) : entry.status === "in-progress" ? (
                  <SessionSpinner />
                ) : (
                  <Circle
                    aria-hidden="true"
                    className="size-3.5 text-muted-foreground"
                  />
                )}
                <span className="sr-only">{statusText}</span>
              </span>
              <span
                className={cn(
                  "min-w-0 break-words",
                  entry.status === "completed" && "text-muted-foreground",
                )}
              >
                {entry.text}
              </span>
            </li>
          );
        })}
      </ul>
    </div>
  );
}

function WorkItemRow({
  item,
  projectPath,
  homeDir,
}: {
  item: WorkItem;
  projectPath?: string;
  homeDir?: string;
}) {
  switch (item.type) {
    case "tool-call":
      return (
        <StepRow item={item} projectPath={projectPath} homeDir={homeDir} />
      );
    case "reasoning":
      return <ReasoningRow item={item} />;
    case "plan":
      return <PlanCard item={item} />;
  }
}

export function WorkGroup({
  entry,
  projectPath,
  homeDir,
}: {
  entry: WorkGroupEntry;
  projectPath?: string;
  homeDir?: string;
}) {
  const { t } = useI18n();
  const [open, setOpen] = useState(!entry.finished);
  const prevFinished = useRef(entry.finished);

  useEffect(() => {
    if (!prevFinished.current && entry.finished) {
      setOpen(false);
    }
    prevFinished.current = entry.finished;
  }, [entry.finished]);

  const summaryLine = entry.finished
    ? formatWorkSummary(entry.summary, entry.items, t, projectPath)
    : t("sessions.stateRunning");

  return (
    <Collapsible
      open={open}
      onOpenChange={setOpen}
      data-slot="work-group"
      data-finished={entry.finished ? "true" : "false"}
      className="min-w-0"
    >
      <CollapsibleTrigger asChild>
        <button
          type="button"
          className="flex w-full items-center gap-1.5 rounded-sm py-1 text-left text-xs text-muted-foreground outline-none hover:text-foreground focus-visible:ring-[3px] focus-visible:ring-ring/50"
        >
          <ChevronRight
            aria-hidden="true"
            className={cn(
              "size-3.5 shrink-0 motion-safe:transition-transform",
              open && "rotate-90",
            )}
          />
          <span className="min-w-0 truncate">{summaryLine}</span>
        </button>
      </CollapsibleTrigger>
      <CollapsibleContent className="mt-1 flex flex-col gap-1 border-l border-border pl-2.5">
        {entry.items.map((item) => (
          <WorkItemRow
            key={item.id}
            item={item}
            projectPath={projectPath}
            homeDir={homeDir}
          />
        ))}
      </CollapsibleContent>
    </Collapsible>
  );
}
