// The Changes panel's content once there is an answer: the file list and one folding diff block
// per file. File names and diff lines are untrusted text and are drawn as text nodes only.

import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";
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
  commentPath,
  diffFingerprint,
  pickRows,
  type DiffComment,
} from "../lib/comments";
import {
  CommentLines,
  type CommentEditor,
  type PickSelection,
  type PickerActions,
} from "./CommentLines";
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
export function PathLabel({
  path,
  tooltip,
}: {
  path: string;
  tooltip?: string;
}) {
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

/**
 * Which blocks are open (the first `openFirst`, five by default, unless the owner chose otherwise)
 * and show all their lines, and scrolling to one.
 */
export function useBlocks(openFirst = OPEN_BLOCKS) {
  const [chosen, setChosen] = useState<Record<string, boolean>>({});
  const [full, setFull] = useState<Record<string, boolean>>({});
  const triggers = useRef(new Map<string, HTMLElement>());
  const isOpen = (key: string, index: number) =>
    chosen[key] ?? index < openFirst;
  const setOpen = (key: string, open: boolean) =>
    setChosen((prev) => ({ ...prev, [key]: open }));
  const isFull = (key: string) => full[key] === true;
  const showAll = (key: string) =>
    setFull((prev) => (prev[key] ? prev : { ...prev, [key]: true }));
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
  return { isOpen, setOpen, isFull, showAll, triggerRef, reveal };
}

/**
 * A key for each path, the same wherever it stands in the list, so what is known about its block
 * stays with it when a file comes or goes. One path can be listed twice: the second is told apart.
 */
export function pathKeys(paths: readonly string[]): string[] {
  const seen = new Map<string, number>();
  return paths.map((path) => {
    const count = seen.get(path) ?? 0;
    seen.set(path, count + 1);
    return `${count}:${path}`;
  });
}

/** One file's diff, folded to its header line, which opens and closes it. */
export function FileBlock({
  path,
  tooltip,
  counts,
  rows,
  open,
  onOpenChange,
  triggerRef,
  full,
  onShowAll,
  lines,
}: {
  path: string;
  tooltip?: string;
  counts?: ReactNode;
  rows: readonly DiffRow[];
  open: boolean;
  onOpenChange: (open: boolean) => void;
  triggerRef: (element: HTMLElement | null) => void;
  full: boolean;
  onShowAll: () => void;
  /** Draws the lines instead of the plain diff (the repository's, with comments on lines). */
  lines?: (visible: number) => ReactNode;
}) {
  const { t } = useI18n();
  const cut = !full && rows.length > MAX_BLOCK_LINES;
  const visible = cut ? MAX_BLOCK_LINES : rows.length;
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
        {lines ? (
          lines(visible)
        ) : (
          <DiffLines
            rows={cut ? rows.slice(0, MAX_BLOCK_LINES) : rows}
            size="panel"
          />
        )}
        {cut && (
          <div className="border-t border-border px-1 py-1">
            <Button type="button" variant="ghost" size="xs" onClick={onShowAll}>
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

/** The panel's comments on lines, for the repository's diff. */
export interface ChangesComments {
  threadId: string;
  /** The thread's comments that have their lines. */
  attached: readonly DiffComment[];
  selection?: PickSelection;
  editor?: CommentEditor;
  reattachId?: string;
  atCap: boolean;
  maxComments: number;
  actions: PickerActions;
  /** A comment to show (asked for from the composer's tray). */
  reveal?: { commentId: string; key: number };
  onRevealed: (key: number) => void;
}

const NO_COMMENTS: readonly DiffComment[] = [];

/** Runs after the next frame, once what was opened is drawn. */
function afterFrame(run: () => void): void {
  if (typeof requestAnimationFrame === "function") requestAnimationFrame(run);
  else setTimeout(run, 0);
}

/** A repository's changes: the list, then each file's diff, then whether the rest was cut. */
export function RepositoryChanges({
  changes,
  comments,
}: {
  changes: Changes;
  comments?: ChangesComments;
}) {
  const { t } = useI18n();
  const entries = useMemo(() => pairChanges(changes), [changes]);
  const keys = useMemo(
    () => pathKeys(entries.map((entry) => entry.path)),
    [entries],
  );
  const blocks = useBlocks();
  const rootRef = useRef<HTMLDivElement | null>(null);
  // Each file's rows, the path its comments are kept under and its fingerprint, once per answer.
  const files = useMemo(
    () =>
      entries.map((entry) =>
        entry.parsed
          ? {
              rows: parsedRows(entry.parsed),
              fileKey: commentPath(entry.parsed) ?? entry.path,
              fingerprint: diffFingerprint(entry.parsed.lines),
            }
          : undefined,
      ),
    [entries],
  );
  const attached = comments?.attached ?? NO_COMMENTS;
  const byFile = useMemo(() => {
    const map = new Map<string, DiffComment[]>();
    for (const comment of attached) {
      const list = map.get(comment.path) ?? [];
      list.push(comment);
      map.set(comment.path, list);
    }
    return map;
  }, [attached]);

  // A comment asked for from the tray: its block opens (with every line when it is far down),
  // and its card comes into view with the focus.
  const reveal = comments?.reveal;
  const onRevealed = comments?.onRevealed;
  const { setOpen, showAll } = blocks;
  useEffect(() => {
    if (!reveal || !onRevealed) return;
    onRevealed(reveal.key);
    const comment = attached.find((c) => c.id === reveal.commentId);
    if (!comment) return;
    const at = files.findIndex((file) => file?.fileKey === comment.path);
    const entry = entries[at];
    if (at < 0 || !entry?.parsed) return;
    const key = keys[at]!;
    setOpen(key, true);
    const picks = pickRows(entry.parsed.lines);
    const endRow = picks.findIndex(
      (pick) => pick?.side === comment.side && pick.no === comment.end,
    );
    if (endRow >= MAX_BLOCK_LINES) showAll(key);
    afterFrame(() => {
      const cards = rootRef.current?.querySelectorAll?.<HTMLElement>(
        '[data-slot="diff-comment"]',
      );
      const card = [...(cards ?? [])].find(
        (el) => el.getAttribute("data-comment-id") === comment.id,
      );
      if (!card) return;
      // "nearest": only the panel scrolls, never the page around it.
      card.scrollIntoView?.({ block: "nearest", behavior: revealBehavior() });
      card.focus?.({ preventScroll: true });
    });
    // Only a new request is acted on.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [reveal?.key]);

  // The block with an open box stays open wherever its file moves in the list; the owner can still
  // fold it.
  const editor = comments?.editor;
  const editorPath =
    editor?.mode === "edit"
      ? attached.find((comment) => comment.id === editor.id)?.path
      : editor?.lines.path;
  const editorKey =
    editorPath === undefined
      ? undefined
      : keys[files.findIndex((file) => file?.fileKey === editorPath)];
  useEffect(() => {
    if (editorKey !== undefined) setOpen(editorKey, true);
    // Only a box that opened, or came to another block.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [editorKey]);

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
    const key = keys[index]!;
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
    <div ref={rootRef} className="flex min-w-0 flex-col gap-3">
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
        {keyed.map(({ entry, key, blockIndex: index }, at) => {
          const file = files[at];
          if (entry.parsed && file) {
            const parsed = entry.parsed;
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
            const fileComments = byFile.get(file.fileKey) ?? NO_COMMENTS;
            const ownsEditor =
              editor?.mode === "new"
                ? editor.lines.path === file.fileKey
                : editor?.mode === "edit" &&
                  fileComments.some((comment) => comment.id === editor.id);
            const selection =
              comments?.selection?.fileKey === file.fileKey
                ? comments.selection
                : undefined;
            return (
              <FileBlock
                key={key}
                path={entry.path}
                counts={counts}
                rows={file.rows}
                open={blocks.isOpen(key, index)}
                onOpenChange={(open) => blocks.setOpen(key, open)}
                triggerRef={blocks.triggerRef(key)}
                full={blocks.isFull(key)}
                onShowAll={() => blocks.showAll(key)}
                lines={
                  comments
                    ? (visible) => (
                        <CommentLines
                          threadId={comments.threadId}
                          fileKey={file.fileKey}
                          fingerprint={file.fingerprint}
                          lines={parsed.lines}
                          rows={file.rows}
                          visible={visible}
                          comments={fileComments}
                          selection={selection}
                          editor={ownsEditor ? editor : undefined}
                          reattachId={comments.reattachId}
                          atCap={comments.atCap}
                          maxComments={comments.maxComments}
                          actions={comments.actions}
                        />
                      )
                    : undefined
                }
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
          const key = file.path.full;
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
              full={blocks.isFull(key)}
              onShowAll={() => blocks.showAll(key)}
            />
          );
        })
      )}
    </section>
  );
}
