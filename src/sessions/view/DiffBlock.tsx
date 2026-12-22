// The one diff block of the Sessions page: a step's diff in the timeline and each file in the
// Changes panel. Every line is untrusted text and reaches the screen as a text node only.

import { useMemo, useState } from "react";
import { ChevronRight } from "lucide-react";
import type { FileDiff } from "../../../shared/sessions";
import {
  Collapsible,
  CollapsibleContent,
  CollapsibleTrigger,
} from "@/components/ui/collapsible";
import { useI18n } from "@/data/i18n";
import { cn } from "@/lib/utils";
import {
  classifyPatchLines,
  type DiffLineKind,
  type ParsedFile,
} from "../lib/diff";
import { formatDisplayPath } from "../lib/paths";
import { SCROLL_FOCUS_CLASS, useScrollFocus } from "../lib/use-scroll-focus";

export interface DiffRow {
  kind: DiffLineKind;
  /** The line as the diff writes it, sign included. */
  text: string;
}

const ROW_TONE: Record<DiffLineKind, string> = {
  added: "bg-ok/10 text-ok-foreground",
  removed: "bg-destructive/10 text-crit",
  hunk: "text-muted-foreground",
  context: "",
  meta: "",
};

/** One row per line of a single file's patch, written as the patch writes it. */
export function patchRows(patch: string): DiffRow[] {
  const raw = patch.split("\n");
  if (raw[raw.length - 1] === "") raw.pop();
  const kinds = classifyPatchLines(patch);
  return raw.map((line, index) => ({
    kind: kinds[index]?.kind ?? "meta",
    text: line.endsWith("\r") ? line.slice(0, -1) : line,
  }));
}

/**
 * Whether a patch holds fewer added or removed lines than its counts say: the engine cut it (one
 * step's diffs are cut at 256 KiB together), so the rest of the change is not in it.
 */
export function isCutPatch(
  rows: readonly DiffRow[],
  diff: Pick<FileDiff, "added" | "removed">,
): boolean {
  let added = 0;
  let removed = 0;
  for (const row of rows) {
    if (row.kind === "added") added += 1;
    else if (row.kind === "removed") removed += 1;
  }
  return added < diff.added || removed < diff.removed;
}

/** The rows of one file from a parsed `git diff`, with each line's sign put back. */
export function parsedRows(file: ParsedFile): DiffRow[] {
  return file.lines.map((line) => {
    switch (line.kind) {
      case "added":
        return { kind: line.kind, text: `+${line.text}` };
      case "removed":
        return { kind: line.kind, text: `-${line.text}` };
      case "context":
        // A line git did not write as context (kept verbatim by the parser) has no numbers.
        return {
          kind: line.kind,
          text: line.oldNo === undefined ? line.text : ` ${line.text}`,
        };
      default:
        return { kind: line.kind, text: line.text };
    }
  });
}

const LINES_CLASS = {
  step: "max-h-80 overflow-auto p-2 font-mono text-2xs leading-relaxed whitespace-pre text-foreground",
  whole:
    "overflow-x-auto p-2 font-mono text-2xs leading-relaxed whitespace-pre text-foreground",
  panel:
    "overflow-x-auto p-2 font-mono text-xs leading-relaxed whitespace-pre text-foreground",
} as const;

/**
 * The lines of a diff in monospace. `step` is the timeline's size (small text, at most 320 px
 * tall); `whole` is the same text with no height of its own, so every line is in the block and
 * the scroller around it scrolls; `panel` is the Changes panel's (the panel scrolls, the block
 * only sideways).
 */
export function DiffLines({
  rows,
  size = "step",
}: {
  rows: readonly DiffRow[];
  size?: keyof typeof LINES_CLASS;
}) {
  const scrollFocus = useScrollFocus<HTMLPreElement>();
  return (
    <pre
      ref={scrollFocus}
      className={cn(LINES_CLASS[size], SCROLL_FOCUS_CLASS)}
    >
      {rows.map((row, index) => (
        <span key={index} className={cn("block px-1", ROW_TONE[row.kind])}>
          {row.text}
        </span>
      ))}
    </pre>
  );
}

/** Lines added and removed. With `label`, the figures are hidden from screen readers, which read it. */
export function DiffCounts({
  added,
  removed,
  minus = "-",
  label,
}: {
  added: number;
  removed: number;
  minus?: string;
  label?: string;
}) {
  return (
    <span className="flex shrink-0 items-center gap-1.5 font-mono tabular-nums">
      <span
        aria-hidden={label ? true : undefined}
        className="text-ok-foreground"
      >
        +{added}
      </span>
      <span aria-hidden={label ? true : undefined} className="text-crit">
        {minus}
        {removed}
      </span>
      {label && <span className="sr-only">{label}</span>}
    </span>
  );
}

export interface DiffBlockProps {
  diff: FileDiff;
  projectPath?: string;
  homeDir?: string;
  /**
   * `capped` (the timeline's step): the lines scroll inside the block, at most 320 px tall.
   * `all`: every line is in the block with no height of its own; the scroller around it scrolls.
   */
  lines?: "capped" | "all";
  /** The block folds to its header line, which opens and closes it; it starts folded. */
  foldable?: boolean;
  /** Read by screen readers instead of the figures; the minus is then a true minus sign. */
  countsLabel?: string;
  /**
   * The path exactly as the engine sent it (an approval's): nothing trimmed, resolved or written
   * with `~`, and never cut; a long one wraps. Otherwise the path is shown the friendly way.
   */
  pathAsSent?: boolean;
  slot?: string;
}

/** A diff in the timeline: the file's path and counts, then its lines. */
export function DiffBlock({
  diff,
  projectPath,
  homeDir,
  lines = "capped",
  foldable = false,
  countsLabel,
  pathAsSent = false,
  slot = "step-diff",
}: DiffBlockProps) {
  const { t } = useI18n();
  const [open, setOpen] = useState(false);
  const formatted = pathAsSent
    ? { display: diff.path, tooltip: diff.path }
    : formatDisplayPath(diff.path, projectPath, homeDir);
  const rows = useMemo(() => patchRows(diff.patch), [diff.patch]);
  const cut = isCutPatch(rows, diff);
  const header = (
    <>
      {foldable && (
        <ChevronRight
          aria-hidden="true"
          className={cn(
            "size-3 shrink-0 text-muted-foreground motion-safe:transition-transform",
            open && "rotate-90",
          )}
        />
      )}
      <span
        data-slot="diff-path"
        title={formatted.tooltip ?? formatted.display}
        className={cn(
          pathAsSent
            ? "min-w-0 font-mono whitespace-pre-wrap text-foreground [overflow-wrap:anywhere]"
            : "min-w-0 truncate font-mono text-foreground",
          foldable && "flex-1",
        )}
      >
        {formatted.display}
      </span>
      <DiffCounts
        added={diff.added}
        removed={diff.removed}
        {...(countsLabel ? { minus: "−", label: countsLabel } : {})}
      />
    </>
  );
  const body = (
    <>
      <DiffLines rows={rows} size={lines === "all" ? "whole" : "step"} />
      {cut && (
        <p
          data-slot="diff-cut"
          className="border-t border-border px-2.5 py-1 text-2xs text-muted-foreground"
        >
          {t("sessions.diffCut")}
        </p>
      )}
    </>
  );

  if (!foldable) {
    return (
      <div
        data-slot={slot}
        className={cn(
          "overflow-hidden rounded-sm border border-border bg-card",
          // Inside a scroller every line keeps its room: the block never shrinks to clip them.
          lines === "all" && "shrink-0",
        )}
      >
        <div className="flex items-center justify-between gap-2 border-b border-border bg-muted/60 px-2.5 py-1 text-2xs">
          {header}
        </div>
        {body}
      </div>
    );
  }
  return (
    <Collapsible
      open={open}
      onOpenChange={setOpen}
      data-slot={slot}
      data-open={open ? "true" : "false"}
      className="shrink-0 overflow-hidden rounded-sm border border-border bg-card"
    >
      <CollapsibleTrigger asChild>
        <button
          type="button"
          data-slot="diff-toggle"
          className="flex w-full min-w-0 items-center gap-2 bg-muted/60 px-2.5 py-1 text-left text-2xs outline-none hover:bg-accent focus-visible:ring-[3px] focus-visible:ring-ring/50"
        >
          {header}
        </button>
      </CollapsibleTrigger>
      <CollapsibleContent className="border-t border-border">
        {body}
      </CollapsibleContent>
    </Collapsible>
  );
}
