// The Changes panel's content once there is an answer: the file list and one folding diff block
// per file. File names and diff lines are untrusted text and are drawn as text nodes only.

import { useMemo, useRef, useState, type ReactNode } from "react";
import { ChevronRight } from "lucide-react";
import type {
  ChangeStatus,
  ChangedFile,
  Changes,
  Item,
} from "../../../shared/sessions";
import { Button } from "@/components/ui/button";
import {
  Collapsible,
  CollapsibleContent,
  CollapsibleTrigger,
} from "@/components/ui/collapsible";
import { useI18n, type MessageId, type T } from "@/data/i18n";
import { cn } from "@/lib/utils";
import {
  MAX_BLOCK_LINES,
  OPEN_BLOCKS,
  editedFiles,
  pairChanges,
  splitPath,
} from "../lib/changes";
import {
  DiffCounts,
  DiffLines,
  parsedRows,
  patchRows,
  type DiffRow,
} from "./DiffBlock";
import { EmptyState } from "./EmptyState";

const STATUS_MARK: Record<
  ChangeStatus,
  { letter: string; label: MessageId; tone: string }
> = {
  added: {
    letter: "A",
    label: "sessions.changes.statusAdded",
    tone: "text-ok-foreground",
  },
  modified: {
    letter: "M",
    label: "sessions.changes.statusModified",
    tone: "text-warn-foreground",
  },
  deleted: {
    letter: "D",
    label: "sessions.changes.statusDeleted",
    tone: "text-crit",
  },
  renamed: {
    letter: "R",
    label: "sessions.changes.statusRenamed",
    tone: "text-muted-foreground",
  },
  untracked: {
    letter: "U",
    label: "sessions.changes.statusUntracked",
    tone: "text-ok-foreground",
  },
};

/** A file's status as a letter, with its name as a tooltip and for screen readers. */
export function ChangeStatusMark({
  status,
  t,
}: {
  status: ChangeStatus;
  t: T;
}) {
  const mark = STATUS_MARK[status];
  const label = t(mark.label);
  return (
    <span
      data-change-status={status}
      title={label}
      className={cn(
        "inline-flex w-3 shrink-0 justify-center font-mono text-2xs font-semibold",
        mark.tone,
      )}
    >
      <span aria-hidden="true">{mark.letter}</span>
      <span className="sr-only">{label}</span>
    </span>
  );
}

/** A path with its folder muted and its name kept: a long path loses its folder first. */
function PathLabel({ path, tooltip }: { path: string; tooltip?: string }) {
  const { folder, name } = splitPath(path);
  return (
    <span
      data-slot="change-path"
      title={tooltip ?? path}
      className="flex min-w-0 flex-1 font-mono"
    >
      {folder && (
        <span className="min-w-0 truncate text-muted-foreground">{folder}</span>
      )}
      <span className="max-w-full shrink-0 truncate text-foreground">
        {name}
      </span>
    </span>
  );
}

function FileCounts({ file, t }: { file: ChangedFile; t: T }) {
  if (file.added !== undefined && file.removed !== undefined) {
    return (
      <DiffCounts
        added={file.added}
        removed={file.removed}
        minus="−"
        label={t("sessions.changes.lineCounts", {
          added: file.added,
          removed: file.removed,
        })}
      />
    );
  }
  if (file.status === "untracked") return null;
  return (
    <span className="shrink-0 text-2xs text-muted-foreground">
      {t("sessions.changes.binary")}
    </span>
  );
}

function revealBehavior(): ScrollBehavior {
  return typeof window !== "undefined" &&
    typeof window.matchMedia === "function" &&
    window.matchMedia("(prefers-reduced-motion: reduce)").matches
    ? "auto"
    : "smooth";
}

/** Which blocks are open: the first five unless the owner chose otherwise, and scrolling to one. */
function useBlocks() {
  const [chosen, setChosen] = useState<Record<string, boolean>>({});
  const triggers = useRef(new Map<string, HTMLElement>());
  const isOpen = (key: string, index: number) =>
    chosen[key] ?? index < OPEN_BLOCKS;
  const setOpen = (key: string, open: boolean) =>
    setChosen((prev) => ({ ...prev, [key]: open }));
  const triggerRef = (key: string) => (element: HTMLElement | null) => {
    if (element) triggers.current.set(key, element);
    else triggers.current.delete(key);
  };
  const reveal = (key: string) => {
    setOpen(key, true);
    const element = triggers.current.get(key);
    if (!element) return;
    if (typeof element.scrollIntoView === "function") {
      element.scrollIntoView({ block: "start", behavior: revealBehavior() });
    }
    if (typeof element.focus === "function") {
      element.focus({ preventScroll: true });
    }
  };
  return { isOpen, setOpen, triggerRef, reveal };
}

function FileBlock({
  path,
  tooltip,
  counts,
  rows,
  open,
  onOpenChange,
  triggerRef,
}: {
  path: string;
  tooltip?: string;
  counts?: ReactNode;
  rows: DiffRow[];
  open: boolean;
  onOpenChange: (open: boolean) => void;
  triggerRef: (element: HTMLElement | null) => void;
}) {
  const { t } = useI18n();
  const [full, setFull] = useState(false);
  const cut = !full && rows.length > MAX_BLOCK_LINES;
  return (
    <Collapsible
      open={open}
      onOpenChange={onOpenChange}
      data-slot="changes-file"
      className="min-w-0 overflow-hidden rounded-sm border border-border bg-card"
    >
      <CollapsibleTrigger asChild>
        <button
          ref={triggerRef}
          type="button"
          className="flex w-full min-w-0 scroll-mt-2 items-center gap-2 bg-muted/60 px-2.5 py-1 text-left text-2xs outline-none hover:bg-accent focus-visible:ring-[3px] focus-visible:ring-ring/50"
        >
          <ChevronRight
            aria-hidden="true"
            className={cn(
              "size-3 shrink-0 text-muted-foreground motion-safe:transition-transform",
              open && "rotate-90",
            )}
          />
          <PathLabel path={path} tooltip={tooltip} />
          {counts}
        </button>
      </CollapsibleTrigger>
      <CollapsibleContent className="border-t border-border">
        <DiffLines
          rows={cut ? rows.slice(0, MAX_BLOCK_LINES) : rows}
          size="panel"
        />
        {cut && (
          <div className="border-t border-border px-1 py-1">
            <Button
              type="button"
              variant="ghost"
              size="xs"
              onClick={() => setFull(true)}
            >
              {t("sessions.changes.showAll")}
            </Button>
          </div>
        )}
      </CollapsibleContent>
    </Collapsible>
  );
}

const rowClass =
  "flex min-h-7 w-full min-w-0 items-center gap-2 rounded-sm px-2 py-1 text-left text-xs";

/** A repository's changes: the list, then each file's diff, then whether the rest was cut. */
export function RepositoryChanges({ changes }: { changes: Changes }) {
  const { t } = useI18n();
  const entries = useMemo(() => pairChanges(changes), [changes]);
  const blocks = useBlocks();

  if (entries.length === 0) {
    return (
      <div className="flex flex-col gap-2">
        <EmptyState slot="changes-none">
          {t("sessions.changes.none")}
        </EmptyState>
        {changes.truncated && <CutLine t={t} />}
      </div>
    );
  }

  let blockIndex = 0;
  const keyed = entries.map((entry, index) => {
    const key = `${index}:${entry.path}`;
    const hasBlock = Boolean(entry.parsed);
    const target =
      hasBlock || entry.file?.status === "untracked" ? key : undefined;
    return {
      entry,
      key,
      target,
      blockIndex: hasBlock ? blockIndex++ : -1,
    };
  });

  return (
    <div className="flex min-w-0 flex-col gap-3">
      <ul
        aria-label={t("sessions.changes.fileList")}
        data-slot="changes-list"
        className="flex flex-col"
      >
        {keyed.map(({ entry, key, target }) => {
          if (!entry.file) return null;
          const file = entry.file;
          const tooltip = file.oldPath
            ? `${file.path} · ${t("sessions.changes.renamedFrom", { path: file.oldPath })}`
            : file.path;
          const content = (
            <>
              <ChangeStatusMark status={file.status} t={t} />
              <PathLabel path={file.path} tooltip={tooltip} />
              <FileCounts file={file} t={t} />
            </>
          );
          return (
            <li key={key} data-slot="changes-row" className="min-w-0">
              {target ? (
                <button
                  type="button"
                  onClick={() => blocks.reveal(target)}
                  className={cn(
                    rowClass,
                    "outline-none hover:bg-accent focus-visible:ring-[3px] focus-visible:ring-ring/50",
                  )}
                >
                  {content}
                </button>
              ) : (
                <div className={rowClass}>{content}</div>
              )}
            </li>
          );
        })}
      </ul>

      <div className="flex min-w-0 flex-col gap-2">
        {keyed.map(({ entry, key, blockIndex: index }) => {
          if (entry.parsed) {
            const counts = entry.file ? (
              <FileCounts file={entry.file} t={t} />
            ) : (
              <DiffCounts
                added={entry.parsed.added}
                removed={entry.parsed.removed}
                minus="−"
                label={t("sessions.changes.lineCounts", {
                  added: entry.parsed.added,
                  removed: entry.parsed.removed,
                })}
              />
            );
            return (
              <FileBlock
                key={key}
                path={entry.path}
                counts={counts}
                rows={parsedRows(entry.parsed)}
                open={blocks.isOpen(key, index)}
                onOpenChange={(open) => blocks.setOpen(key, open)}
                triggerRef={blocks.triggerRef(key)}
              />
            );
          }
          if (entry.file?.status === "untracked") {
            return (
              <p
                key={key}
                ref={blocks.triggerRef(key)}
                tabIndex={-1}
                data-slot="changes-untracked"
                className="flex min-w-0 scroll-mt-2 items-center gap-2 px-2.5 text-2xs text-muted-foreground outline-none"
              >
                <span className="min-w-0 truncate font-mono">{entry.path}</span>
                <span className="shrink-0">
                  {t("sessions.changes.untrackedNote")}
                </span>
              </p>
            );
          }
          return null;
        })}
      </div>

      {changes.truncated && <CutLine t={t} />}
    </div>
  );
}

function CutLine({ t }: { t: T }) {
  return (
    <p data-slot="changes-cut" className="text-xs text-muted-foreground">
      {t("sessions.changes.cut")}
    </p>
  );
}

/** A folder that is not a repository: what the thread's edit steps changed, grouped by file. */
export function SessionEdits({
  items,
  projectPath,
  homeDir,
}: {
  items: readonly Item[];
  projectPath?: string;
  homeDir?: string;
}) {
  const { t } = useI18n();
  const files = useMemo(
    () => editedFiles(items, projectPath, homeDir),
    [items, projectPath, homeDir],
  );
  const blocks = useBlocks();
  return (
    <section className="flex min-w-0 flex-col gap-2">
      <h3 className="text-xs font-semibold text-muted-foreground">
        {t("sessions.changes.editedInSession")}
      </h3>
      {files.length === 0 ? (
        <EmptyState slot="changes-no-edits">
          {t("sessions.changes.noEdits")}
        </EmptyState>
      ) : (
        files.map((file, index) => {
          const key = `${index}:${file.path.full}`;
          return (
            <FileBlock
              key={key}
              path={file.path.display}
              tooltip={file.path.tooltip ?? file.path.full}
              counts={
                <DiffCounts
                  added={file.added}
                  removed={file.removed}
                  minus="−"
                  label={t("sessions.changes.lineCounts", {
                    added: file.added,
                    removed: file.removed,
                  })}
                />
              }
              rows={file.diffs.flatMap((diff) => patchRows(diff.patch))}
              open={blocks.isOpen(key, index)}
              onOpenChange={(open) => blocks.setOpen(key, open)}
              triggerRef={blocks.triggerRef(key)}
            />
          );
        })
      )}
    </section>
  );
}
