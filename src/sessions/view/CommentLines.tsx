// A file's diff in the Changes panel with comments on its lines: each pickable line's number is a
// button (one of them in the Tab order at a time; the arrow keys move between them), a picked
// range offers Comment, and saved comments show under their lines. Diff lines and comments are
// untrusted text and reach the screen as text nodes only.

import {
  memo,
  useEffect,
  useMemo,
  useRef,
  useState,
  type KeyboardEvent,
  type ReactNode,
} from "react";
import { MessageSquare } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Textarea } from "@/components/ui/textarea";
import { useI18n, type T } from "@/data/i18n";
import { cn } from "@/lib/utils";
import {
  MAX_COMMENT_CHARS,
  MAX_QUOTE_CHARS,
  addComment,
  editComment,
  quoteLength,
  reattachComment,
  removeComments,
} from "../lib/comment-store";
import {
  pickRows,
  pickedRange,
  rangeText,
  reachTo,
  type DiffComment,
  type PickRow,
  type PickedRange,
} from "../lib/comments";
import type { DiffLine } from "../lib/diff";
import { SCROLL_FOCUS_CLASS, useScrollFocus } from "../lib/use-scroll-focus";
import type { DiffRow } from "./DiffBlock";

/** The lines picked in one file: from the row picked first to the row the pick reaches. */
export interface PickSelection {
  fileKey: string;
  anchor: number;
  focus: number;
}

/** The text box: a new comment on the picked lines, or a saved comment being edited. */
export type CommentEditor = { mode: "new" } | { mode: "edit"; id: string };

/** The panel's picking state, set from any file's lines. */
export interface PickerActions {
  setSelection: (next: PickSelection | undefined) => void;
  setEditor: (next: CommentEditor | undefined) => void;
  setReattach: (id: string | undefined) => void;
  /**
   * What the open box holds. Kept outside React's state, so typing draws the box only and not
   * the file's lines (thousands, once all are shown); the box starts from it when it moves under
   * another pick.
   */
  draft: { current: string };
}

const ROW_TONE: Record<DiffRow["kind"], string> = {
  added: "bg-ok/10 text-ok-foreground",
  removed: "bg-destructive/10 text-crit",
  hunk: "text-muted-foreground",
  context: "",
  meta: "",
};

/** The gutter's width for the most digits a number of the file has (classes, never a style:
 * the phone page's policy refuses inline styles). */
function gutterWidth(digits: number): string {
  if (digits <= 2) return "w-[4ch]";
  if (digits === 3) return "w-[5ch]";
  if (digits === 4) return "w-[6ch]";
  if (digits === 5) return "w-[7ch]";
  return "w-[9ch]";
}

/** Runs after the next frame (the box that had the focus is gone by then). */
function afterFrame(run: () => void): void {
  if (typeof requestAnimationFrame === "function") requestAnimationFrame(run);
  else setTimeout(run, 0);
}

/** Where the focus goes after the picking ends: the number of the line it was on. */
function focusRow(root: HTMLElement | null, row: number): void {
  const target = root?.querySelector?.<HTMLElement>(`[data-row="${row}"]`);
  target?.focus?.();
}

/** One piece of the lines between two comments: it scrolls sideways by itself. */
function Segment({ children }: { children: ReactNode }) {
  const scrollFocus = useScrollFocus<HTMLPreElement>();
  return (
    <pre
      ref={scrollFocus}
      data-slot="diff-lines"
      className={cn(
        "overflow-x-auto py-1 font-mono text-xs leading-relaxed whitespace-pre text-foreground",
        SCROLL_FOCUS_CLASS,
      )}
    >
      {children}
    </pre>
  );
}

/** The box a comment is written in, with Save and Cancel. */
function CommentBox({
  where,
  draft,
  onSave,
  onCancel,
  t,
}: {
  /** The lines in words ("new lines 3–5"). */
  where: string;
  draft: { current: string };
  onSave: (text: string) => void;
  onCancel: () => void;
  t: T;
}) {
  const [text, setText] = useState(() => draft.current);
  const canSave = text.trim().length > 0;
  const boxRef = useRef<HTMLTextAreaElement | null>(null);
  // The box takes the focus once, when it opens.
  useEffect(() => {
    boxRef.current?.focus?.();
  }, []);
  return (
    <div
      data-slot="comment-editor"
      className="flex flex-col gap-2 border-y border-border bg-muted/40 px-2.5 py-2 font-sans"
    >
      <Textarea
        ref={boxRef}
        aria-label={t("sessions.comments.label", { lines: where })}
        value={text}
        maxLength={MAX_COMMENT_CHARS}
        rows={3}
        onChange={(event) => {
          setText(event.target.value);
          draft.current = event.target.value;
        }}
        onKeyDown={(event) => {
          if (event.key === "Escape") {
            event.preventDefault();
            event.stopPropagation();
            onCancel();
          } else if (
            event.key === "Enter" &&
            (event.metaKey || event.ctrlKey) &&
            canSave
          ) {
            event.preventDefault();
            onSave(text);
          }
        }}
        className="min-h-16 resize-y bg-background text-sm"
      />
      <div className="flex flex-wrap items-center justify-end gap-2">
        <span className="min-w-0 flex-1 text-2xs text-muted-foreground">
          {where}
        </span>
        <Button
          type="button"
          variant="ghost"
          size="xs"
          data-slot="comment-cancel"
          onClick={onCancel}
        >
          {t("sessions.cancel")}
        </Button>
        <Button
          type="button"
          size="xs"
          data-slot="comment-save"
          disabled={!canSave}
          onClick={() => onSave(text)}
        >
          {t("sessions.comments.save")}
        </Button>
      </div>
    </div>
  );
}

/** A saved comment under its lines, with Edit and Remove. */
function CommentCard({
  comment,
  onEdit,
  onRemove,
  t,
}: {
  comment: DiffComment;
  onEdit: () => void;
  onRemove: () => void;
  t: T;
}) {
  return (
    <div
      data-slot="diff-comment"
      data-comment-id={comment.id}
      tabIndex={-1}
      className="flex scroll-my-2 flex-col gap-1.5 border-y border-border bg-muted/40 px-2.5 py-2 font-sans outline-none focus-visible:ring-[3px] focus-visible:ring-ring/50 focus-visible:ring-inset"
    >
      <div className="flex min-w-0 items-start gap-2">
        <MessageSquare
          aria-hidden="true"
          className="mt-0.5 size-3.5 shrink-0 text-muted-foreground"
        />
        <p className="min-w-0 flex-1 text-xs whitespace-pre-wrap text-foreground [overflow-wrap:anywhere]">
          {comment.text}
        </p>
        {comment.moved && (
          <span
            data-slot="comment-moved"
            className="shrink-0 rounded-sm border border-border px-1 text-2xs text-muted-foreground"
          >
            {t("sessions.comments.moved")}
          </span>
        )}
      </div>
      <div className="flex flex-wrap items-center justify-end gap-1">
        <span className="min-w-0 flex-1 text-2xs text-muted-foreground">
          {rangeText(comment, t)}
        </span>
        <Button
          type="button"
          variant="ghost"
          size="xs"
          data-slot="comment-edit"
          onClick={onEdit}
        >
          {t("sessions.comments.edit")}
        </Button>
        <Button
          type="button"
          variant="ghost"
          size="xs"
          data-slot="comment-remove"
          aria-label={t("sessions.comments.remove")}
          onClick={onRemove}
        >
          {t("sessions.remove")}
        </Button>
      </div>
    </div>
  );
}

/** Under a picked range: what it is, and Comment (or Attach here while reattaching) and Cancel. */
function PickBar({
  range,
  reattaching,
  atCap,
  max,
  onComment,
  onAttach,
  onCancel,
  t,
}: {
  range: PickedRange;
  reattaching: boolean;
  atCap: boolean;
  max: number;
  onComment: () => void;
  onAttach: () => void;
  onCancel: () => void;
  t: T;
}) {
  const tooLong = quoteLength(range.quote) > MAX_QUOTE_CHARS;
  let note: string | undefined;
  if (tooLong) note = t("sessions.comments.quoteTooLong");
  else if (atCap && !reattaching) note = t("sessions.comments.full", { max });
  return (
    <div
      data-slot="comment-pick-bar"
      className="flex flex-wrap items-center gap-2 border-y border-border bg-muted/40 px-2.5 py-1.5 font-sans"
    >
      <span className="min-w-0 flex-1 text-2xs text-muted-foreground">
        {rangeText(range, t)}
        {note && <span className="block text-crit">{note}</span>}
      </span>
      <Button
        type="button"
        variant="ghost"
        size="xs"
        data-slot="comment-pick-cancel"
        onClick={onCancel}
      >
        {t("sessions.cancel")}
      </Button>
      {!note &&
        (reattaching ? (
          <Button
            type="button"
            size="xs"
            data-slot="comment-attach"
            onClick={onAttach}
          >
            {t("sessions.comments.attachHere")}
          </Button>
        ) : (
          <Button
            type="button"
            size="xs"
            data-slot="comment-start"
            onClick={onComment}
          >
            {t("sessions.comments.comment")}
          </Button>
        ))}
    </div>
  );
}

export interface CommentLinesProps {
  threadId: string;
  /** The path the file's comments are kept under. */
  fileKey: string;
  fingerprint: string;
  lines: readonly DiffLine[];
  rows: readonly DiffRow[];
  /** How many rows are shown (a long block shows its first ones until "Show all lines"). */
  visible: number;
  /** The comments on this file that have their lines. */
  comments: readonly DiffComment[];
  /** The lines picked in this file. */
  selection?: { anchor: number; focus: number };
  /** The text box, when it belongs to this file. */
  editor?: CommentEditor;
  /** The comment that takes the next picked lines (Reattach). */
  reattachId?: string;
  /** The thread holds as many comments as it may. */
  atCap: boolean;
  maxComments: number;
  actions: PickerActions;
}

/** The lines of one file of the Changes panel, with picking and comments. */
export const CommentLines = memo(function CommentLines({
  threadId,
  fileKey,
  fingerprint,
  lines,
  rows,
  visible,
  comments,
  selection,
  editor,
  reattachId,
  atCap,
  maxComments,
  actions,
}: CommentLinesProps) {
  const { t } = useI18n();
  const rootRef = useRef<HTMLDivElement | null>(null);
  const pointerRef = useRef<string | undefined>(undefined);
  const picks = useMemo(() => pickRows(lines), [lines]);
  const shown = Math.min(visible, rows.length);

  /** Each pickable line's row, by side and number. */
  const rowOf = useMemo(() => {
    const map = new Map<string, number>();
    picks.forEach((pick, index) => {
      if (pick) map.set(`${pick.side}:${pick.no}`, index);
    });
    return map;
  }, [picks]);

  const pickable = useMemo(() => {
    const out: number[] = [];
    for (let index = 0; index < shown; index++)
      if (picks[index]) out.push(index);
    return out;
  }, [picks, shown]);

  const digits = useMemo(() => {
    let most = 1;
    for (const pick of picks) if (pick && pick.no > most) most = pick.no;
    return String(most).length;
  }, [picks]);

  // One line number at a time is in the Tab order: the one last used, else the first.
  const [activeRow, setActiveRow] = useState<number | undefined>(undefined);
  const active =
    activeRow !== undefined && activeRow < shown && picks[activeRow]
      ? activeRow
      : pickable[0];

  const anchor = selection?.anchor;
  const focus = selection?.focus;
  const range = useMemo(
    () =>
      anchor === undefined || focus === undefined
        ? undefined
        : pickedRange(lines, picks, anchor, focus),
    [lines, picks, anchor, focus],
  );

  // Comments that have their lines here, under their last line; and the rows they cover.
  const placed = useMemo(() => {
    const byRow = new Map<number, DiffComment[]>();
    const covered = new Set<number>();
    for (const comment of comments) {
      const end = rowOf.get(`${comment.side}:${comment.end}`);
      if (end === undefined) continue;
      for (let no = comment.start; no <= comment.end; no++) {
        const row = rowOf.get(`${comment.side}:${no}`);
        if (row !== undefined) covered.add(row);
      }
      if (end >= shown) continue;
      const list = byRow.get(end) ?? [];
      list.push(comment);
      byRow.set(end, list);
    }
    return { byRow, covered };
  }, [comments, rowOf, shown]);

  // The rows the pick covers.
  const pickedRows = useMemo(() => {
    const set = new Set<number>();
    if (!range) return set;
    for (let index = range.firstRow; index <= range.lastRow; index++) {
      const pick = picks[index];
      if (
        pick &&
        pick.side === range.side &&
        pick.no >= range.start &&
        pick.no <= range.end
      )
        set.add(index);
    }
    return set;
  }, [range, picks]);

  function pick(row: number, extend: boolean) {
    const touch = pointerRef.current === "touch";
    pointerRef.current = undefined;
    setActiveRow(row);
    const target = picks[row];
    if (!target) return;
    if (selection) {
      const from = picks[selection.anchor];
      const single = selection.anchor === selection.focus;
      // On a touch screen a tap on a second line of the same side extends the one picked.
      const tapExtends =
        touch &&
        single &&
        selection.anchor !== row &&
        from?.side === target.side;
      if (extend || tapExtends) {
        actions.setSelection({
          fileKey,
          anchor: selection.anchor,
          focus: reachTo(picks, selection.anchor, row),
        });
        return;
      }
      if (single && selection.anchor === row) {
        actions.setSelection(undefined);
        return;
      }
    }
    actions.setSelection({ fileKey, anchor: row, focus: row });
  }

  function onKeyDown(event: KeyboardEvent<HTMLButtonElement>, row: number) {
    const at = pickable.indexOf(row);
    let next: number | undefined;
    if (event.key === "ArrowDown") next = pickable[at + 1];
    else if (event.key === "ArrowUp") next = pickable[at - 1];
    else if (event.key === "Home") next = pickable[0];
    else if (event.key === "End") next = pickable[pickable.length - 1];
    else if ((event.key === "Enter" || event.key === " ") && event.shiftKey) {
      event.preventDefault();
      pick(row, true);
      return;
    } else if (event.key === "Escape" && selection) {
      event.preventDefault();
      actions.setSelection(undefined);
      return;
    }
    if (next === undefined) return;
    event.preventDefault();
    if (
      event.shiftKey &&
      (event.key === "ArrowDown" || event.key === "ArrowUp")
    ) {
      const start = selection?.anchor ?? row;
      actions.setSelection({
        fileKey,
        anchor: start,
        focus: reachTo(picks, start, next),
      });
    }
    setActiveRow(next);
    focusRow(rootRef.current, next);
  }

  const endPick = (row: number | undefined) => {
    actions.setSelection(undefined);
    actions.setEditor(undefined);
    if (row !== undefined) {
      setActiveRow(row);
      afterFrame(() => focusRow(rootRef.current, row));
    }
  };

  function save(text: string) {
    if (!range || editor?.mode !== "new") return;
    const made = addComment(threadId, {
      path: fileKey,
      side: range.side,
      start: range.start,
      end: range.end,
      quote: range.quote,
      fingerprint,
      text,
    });
    if (made) endPick(range.lastRow);
  }

  function attach() {
    if (!range || !reattachId) return;
    reattachComment(threadId, reattachId, {
      path: fileKey,
      side: range.side,
      start: range.start,
      end: range.end,
      quote: range.quote,
      fingerprint,
    });
    actions.setReattach(undefined);
    endPick(range.lastRow);
  }

  const inserts = (row: number): ReactNode[] => {
    const out: ReactNode[] = [];
    for (const comment of placed.byRow.get(row) ?? []) {
      if (editor?.mode === "edit" && editor.id === comment.id) {
        const lastRow = row;
        out.push(
          <CommentBox
            key={`edit-${comment.id}`}
            where={rangeText(comment, t)}
            draft={actions.draft}
            onSave={(text) => {
              editComment(threadId, comment.id, text);
              endPick(lastRow);
            }}
            onCancel={() => endPick(lastRow)}
            t={t}
          />,
        );
      } else {
        out.push(
          <CommentCard
            key={comment.id}
            comment={comment}
            onEdit={() => {
              actions.setSelection(undefined);
              actions.draft.current = comment.text;
              actions.setEditor({ mode: "edit", id: comment.id });
            }}
            onRemove={() => {
              removeComments(threadId, [comment.id]);
              if (editor?.mode === "edit" && editor.id === comment.id)
                actions.setEditor(undefined);
              setActiveRow(row);
              afterFrame(() => focusRow(rootRef.current, row));
            }}
            t={t}
          />,
        );
      }
    }
    if (range && range.lastRow === row) {
      const lastRow = range.lastRow;
      if (editor?.mode === "new" && !reattachId) {
        out.push(
          <CommentBox
            key="new"
            where={rangeText(range, t)}
            draft={actions.draft}
            onSave={save}
            onCancel={() => endPick(lastRow)}
            t={t}
          />,
        );
      } else {
        out.push(
          <PickBar
            key="pick"
            range={range}
            reattaching={Boolean(reattachId)}
            atCap={atCap}
            max={maxComments}
            onComment={() => {
              actions.draft.current = "";
              actions.setEditor({ mode: "new" });
            }}
            onAttach={attach}
            onCancel={() => endPick(lastRow)}
            t={t}
          />,
        );
      }
    }
    return out;
  };

  const width = gutterWidth(digits);
  const segments: ReactNode[] = [];
  let current: ReactNode[] = [];
  for (let index = 0; index < shown; index++) {
    const row = rows[index];
    const where: PickRow | undefined = picks[index];
    const picked = pickedRows.has(index);
    const commented = placed.covered.has(index);
    current.push(
      <span
        key={index}
        data-slot="diff-row"
        data-picked={picked ? "true" : undefined}
        data-commented={commented ? "true" : undefined}
        className={cn(
          "flex w-max min-w-full",
          ROW_TONE[row.kind],
          picked && "bg-primary/15",
        )}
      >
        {where ? (
          <button
            type="button"
            data-slot="line-pick"
            data-row={index}
            tabIndex={index === active ? 0 : -1}
            aria-pressed={picked}
            aria-label={
              where.side === "old"
                ? t("sessions.comments.pickOld", { line: String(where.no) })
                : t("sessions.comments.pickNew", { line: String(where.no) })
            }
            onPointerDown={(event) => {
              pointerRef.current = event.pointerType;
            }}
            onClick={(event) => pick(index, event.shiftKey)}
            onKeyDown={(event) => onKeyDown(event, index)}
            onFocus={() => setActiveRow(index)}
            className={cn(
              width,
              "sticky left-0 shrink-0 cursor-pointer border-r-2 border-transparent bg-card pr-1.5 text-right text-muted-foreground tabular-nums select-none outline-none hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring/60 focus-visible:ring-inset",
              commented && "border-primary/70",
              picked && "bg-primary/20 text-foreground",
            )}
          >
            {where.no}
          </button>
        ) : (
          <span
            aria-hidden="true"
            className={cn(width, "sticky left-0 shrink-0 bg-card")}
          />
        )}
        <span className="px-1.5">{row.text}</span>
      </span>,
    );
    const extra = inserts(index);
    if (extra.length > 0) {
      segments.push(
        <Segment key={`lines-${index}`}>{current}</Segment>,
        ...extra,
      );
      current = [];
    }
  }
  if (current.length > 0 || segments.length === 0) {
    segments.push(<Segment key="lines-end">{current}</Segment>);
  }

  return (
    <div ref={rootRef} data-slot="comment-lines" className="min-w-0">
      {segments}
    </div>
  );
});
