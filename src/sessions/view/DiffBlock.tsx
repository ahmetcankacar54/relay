// The one diff block of the Sessions page: a step's diff in the timeline and each file in the
// Changes panel. Every line is untrusted text and reaches the screen as a text node only.

import type { FileDiff } from "../../../shared/sessions";
import { cn } from "@/lib/utils";
import {
  classifyPatchLines,
  type DiffLineKind,
  type ParsedFile,
} from "../lib/diff";
import { formatDisplayPath } from "../lib/paths";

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

/**
 * The lines of a diff in monospace. `step` is the timeline's size (small text, at most 320 px
 * tall); `panel` is the Changes panel's (the panel scrolls, the block only sideways).
 */
export function DiffLines({
  rows,
  size = "step",
}: {
  rows: readonly DiffRow[];
  size?: "step" | "panel";
}) {
  return (
    <pre
      className={
        size === "step"
          ? "max-h-80 overflow-auto p-2 font-mono text-2xs leading-relaxed whitespace-pre text-foreground"
          : "overflow-x-auto p-2 font-mono text-xs leading-relaxed whitespace-pre text-foreground"
      }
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

/** A step's diff in the timeline: the file's path and counts, then its lines. */
export function DiffBlock({
  diff,
  projectPath,
  homeDir,
}: {
  diff: FileDiff;
  projectPath?: string;
  homeDir?: string;
}) {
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
        <DiffCounts added={diff.added} removed={diff.removed} />
      </div>
      <DiffLines rows={patchRows(diff.patch)} />
    </div>
  );
}
