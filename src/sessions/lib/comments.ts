// Comments on lines of the Changes panel's diff: which lines can be picked, the range a pick
// makes, finding a comment's lines again in a later diff, and the block that carries the comments
// to the agent with the next message. Everything here is untrusted text: it is compared and
// copied, never interpreted.

import type { Changes } from "../../../shared/sessions";
import type { T } from "@/data/i18n";
import { pairChanges } from "./changes";
import type { DiffLine } from "./diff";

/** Added and context lines are picked by their new numbers, removed lines by their old ones. */
export type CommentSide = "old" | "new";

/** A range picks at most this many lines; extending a pick further stops there. */
export const MAX_RANGE_LINES = 200;

export interface DiffComment {
  id: string;
  /** The file's new path, or its old path for a deleted file. */
  path: string;
  side: CommentSide;
  /** The first and last line of the range on its side, inclusive. */
  start: number;
  end: number;
  /** The text of each line from `start` to `end`, exactly as shown (without the diff's sign). */
  quote: string[];
  /** The fingerprint of the file's diff as shown when the comment got its lines. */
  fingerprint: string;
  text: string;
  createdAt: number;
  /** Its lines were found elsewhere in a later diff, and it moved there. */
  moved?: boolean;
  /** Its lines are gone from the diff: it waits to be reattached, removed, or sent as it was. */
  detached?: boolean;
}

/** Where a row of a file's diff can be picked: its side, number and run. */
export interface PickRow {
  side: CommentSide;
  no: number;
  /**
   * Rows of one side and one run have consecutive numbers: a range never leaves its run. A run is
   * one hunk's added and context lines (new), or the removed lines between two context lines.
   */
  run: number;
}

/** One entry per diff line: where it is picked, or undefined for a line that cannot be. */
export function pickRows(lines: readonly DiffLine[]): (PickRow | undefined)[] {
  let hunk = 0;
  let segment = 0;
  return lines.map((line) => {
    if (line.kind === "hunk") {
      hunk += 1;
      segment += 1;
      return undefined;
    }
    if (line.kind === "removed") {
      return line.oldNo === undefined
        ? undefined
        : { side: "old", no: line.oldNo, run: segment };
    }
    if (line.kind === "added" || line.kind === "context") {
      if (line.newNo === undefined) return undefined;
      if (line.kind === "context") segment += 1;
      return { side: "new", no: line.newNo, run: hunk };
    }
    return undefined;
  });
}

/**
 * The row a pick that starts at `anchor` reaches when extended toward `target`: the last row of
 * the anchor's side and run on the way, at most `MAX_RANGE_LINES` lines from the anchor.
 */
export function reachTo(
  picks: readonly (PickRow | undefined)[],
  anchor: number,
  target: number,
): number {
  const from = picks[anchor];
  if (!from) return anchor;
  const step = target >= anchor ? 1 : -1;
  let reached = anchor;
  for (
    let index = anchor + step;
    step > 0 ? index <= target : index >= target;
    index += step
  ) {
    const pick = picks[index];
    if (!pick || pick.side !== from.side) continue;
    if (pick.run !== from.run) break;
    if (Math.abs(pick.no - from.no) >= MAX_RANGE_LINES) break;
    reached = index;
  }
  return reached;
}

export interface PickedRange {
  side: CommentSide;
  start: number;
  end: number;
  quote: string[];
  /** The rows of the range: the first and the last. */
  firstRow: number;
  lastRow: number;
}

/** The range between two rows of one side and run (`reachTo` keeps them so). */
export function pickedRange(
  lines: readonly DiffLine[],
  picks: readonly (PickRow | undefined)[],
  anchor: number,
  focus: number,
): PickedRange | undefined {
  const a = picks[anchor];
  const b = picks[focus];
  if (!a || !b || a.side !== b.side || a.run !== b.run) return undefined;
  const firstRow = Math.min(anchor, focus);
  const lastRow = Math.max(anchor, focus);
  const quote: string[] = [];
  for (let index = firstRow; index <= lastRow; index++) {
    const pick = picks[index];
    if (pick && pick.side === a.side && pick.run === a.run) {
      quote.push(lines[index].text);
    }
  }
  return {
    side: a.side,
    start: Math.min(a.no, b.no),
    end: Math.max(a.no, b.no),
    quote,
    firstRow,
    lastRow,
  };
}

// ---------------------------------------------------------------------------------------------
// Fingerprints and finding the lines again

/** Two FNV-1a hashes of the text, as 16 hex digits: enough to tell one diff from another. */
function hashText(text: string): string {
  let a = 0x811c9dc5;
  let b = 0x01000193 ^ 0x5bd1e995;
  for (let i = 0; i < text.length; i++) {
    const code = text.charCodeAt(i);
    a = Math.imul(a ^ code, 0x01000193);
    b = Math.imul(b ^ code, 0x01000193) ^ (b >>> 13);
  }
  return (
    (a >>> 0).toString(16).padStart(8, "0") +
    (b >>> 0).toString(16).padStart(8, "0")
  );
}

/** The fingerprint of one file's diff as shown: its lines, their kinds and numbers. */
export function diffFingerprint(lines: readonly DiffLine[]): string {
  let text = "";
  for (const line of lines) {
    text += `${line.kind}\u0000${line.oldNo ?? ""}\u0000${line.newNo ?? ""}\u0000${line.text}\n`;
  }
  return hashText(text);
}

/** A file of a `changes.get` answer as comments see it. */
export interface CommentFile {
  path: string;
  fingerprint: string;
  /** Each side's pickable lines, by number. */
  old: Map<number, string>;
  new: Map<number, string>;
}

/** The key a file's comments are kept under: its new path, or its old path when it was deleted. */
export function commentPath(file: {
  newPath?: string;
  oldPath?: string;
}): string | undefined {
  return file.newPath ?? file.oldPath;
}

export function commentFile(
  path: string,
  lines: readonly DiffLine[],
): CommentFile {
  const file: CommentFile = {
    path,
    fingerprint: diffFingerprint(lines),
    old: new Map(),
    new: new Map(),
  };
  const picks = pickRows(lines);
  picks.forEach((pick, index) => {
    if (pick) file[pick.side].set(pick.no, lines[index].text);
  });
  return file;
}

/** Every file of an answer that shows lines, by the path its comments are kept under. */
export function commentFiles(changes: Changes): Map<string, CommentFile> {
  const files = new Map<string, CommentFile>();
  for (const entry of pairChanges(changes)) {
    if (!entry.parsed) continue;
    const path = commentPath(entry.parsed) ?? entry.path;
    if (!files.has(path))
      files.set(path, commentFile(path, entry.parsed.lines));
  }
  return files;
}

function quoteAt(
  side: Map<number, string>,
  start: number,
  quote: readonly string[],
): boolean {
  for (let i = 0; i < quote.length; i++) {
    if (side.get(start + i) !== quote[i]) return false;
  }
  return true;
}

/**
 * A comment checked against a new answer:
 * - the same fingerprint: nothing changes;
 * - its lines still at the same numbers on its side: it stays;
 * - its lines found exactly once elsewhere on that side of the same file: it moves there;
 * - otherwise (the file gone too) it is detached, with its text and quote kept.
 * A detached comment whose lines come back the same way is attached again. Returns the same
 * object when nothing changed.
 */
export function reanchor(
  comment: DiffComment,
  files: ReadonlyMap<string, CommentFile>,
): DiffComment {
  const file = files.get(comment.path);
  if (!file) return comment.detached ? comment : { ...comment, detached: true };
  if (file.fingerprint === comment.fingerprint && !comment.detached)
    return comment;
  const side = file[comment.side];
  if (comment.quote.length > 0 && quoteAt(side, comment.start, comment.quote)) {
    const kept: DiffComment = { ...comment, fingerprint: file.fingerprint };
    delete kept.detached;
    return kept;
  }
  let found: number | undefined;
  let count = 0;
  if (comment.quote.length > 0) {
    for (const [no, text] of side) {
      if (text !== comment.quote[0] || !quoteAt(side, no, comment.quote))
        continue;
      count += 1;
      found = no;
      if (count > 1) break;
    }
  }
  if (count === 1 && found !== undefined) {
    const moved: DiffComment = {
      ...comment,
      start: found,
      end: found + comment.quote.length - 1,
      fingerprint: file.fingerprint,
      moved: true,
    };
    delete moved.detached;
    return moved;
  }
  return comment.detached ? comment : { ...comment, detached: true };
}

/** Every comment checked against a new answer; the same array when none changed. */
export function reanchorAll(
  comments: readonly DiffComment[],
  changes: Changes,
): readonly DiffComment[] {
  if (comments.length === 0) return comments;
  const files = commentFiles(changes);
  let changed = false;
  const next = comments.map((comment) => {
    const checked = reanchor(comment, files);
    if (checked !== comment) changed = true;
    return checked;
  });
  return changed ? next : comments;
}

/**
 * The stored comments as the changes read last say: the page shows and sends these, so a comment
 * whose new lines storage could not keep (full or unavailable) is never on lines that hold other
 * text. The same array when storage is up to date, or nothing was read.
 */
export function anchoredComments(
  stored: readonly DiffComment[],
  changes: Changes | undefined,
): readonly DiffComment[] {
  return changes ? reanchorAll(stored, changes) : stored;
}

// ---------------------------------------------------------------------------------------------
// Words

/** A range in the page's words: "new line 3", "old lines 3–5". */
export function rangeText(
  range: Pick<DiffComment, "side" | "start" | "end">,
  t: T,
): string {
  const values = { start: String(range.start), end: String(range.end) };
  if (range.start === range.end) {
    return range.side === "old"
      ? t("sessions.comments.oldLine", values)
      : t("sessions.comments.newLine", values);
  }
  return range.side === "old"
    ? t("sessions.comments.oldLines", values)
    : t("sessions.comments.newLines", values);
}

/** A code fence longer than any run of backticks in the lines (and at least three). */
export function fenceFor(lines: readonly string[]): string {
  let longest = 0;
  for (const line of lines) {
    for (const run of line.match(/`+/g) ?? []) {
      longest = Math.max(longest, run.length);
    }
  }
  return "`".repeat(Math.max(3, longest + 1));
}

/** The control characters `oneLine` writes out by name. */
const WRITTEN_OUT: Record<string, string> = {
  "\n": "\\n",
  "\r": "\\r",
  "\t": "\\t",
};

/**
 * `text` on one line: a newline, a return and a tab written as `\n`, `\r` and `\t`, and every
 * other control character (C0, DEL, C1) and the Unicode line and paragraph separators as
 * `\u{…}`, so no character of it can start a new line of the block.
 */
export function oneLine(text: string): string {
  let out = "";
  for (const char of text) {
    const code = char.codePointAt(0) ?? 0;
    const named = WRITTEN_OUT[char];
    if (named) out += named;
    else if (
      code < 0x20 ||
      (code >= 0x7f && code <= 0x9f) ||
      code === 0x2028 ||
      code === 0x2029
    ) {
      out += `\\u{${code.toString(16)}}`;
    } else out += char;
  }
  return out;
}

/** `text` as a code span: in more backticks than any run of them in it (a space inside the
 * backticks when it begins or ends with one, as Markdown asks). */
export function codeSpan(text: string): string {
  let longest = 0;
  for (const run of text.match(/`+/g) ?? []) {
    longest = Math.max(longest, run.length);
  }
  const ticks = "`".repeat(longest + 1);
  const pad = text.startsWith("`") || text.endsWith("`") ? " " : "";
  return `${ticks}${pad}${text}${pad}${ticks}`;
}

/** A comment's own text with every line marked `> ` (a blank one `>`), so the next record can
 * never read as part of it. */
export function quotedText(text: string): string {
  return text
    .trim()
    .split(/\r\n|[\n\r\v\f\u0085\u2028\u2029]/)
    .map((line) => (line ? `> ${line}` : ">"))
    .join("\n");
}

/**
 * The block the comments go to the agent in, after the owner's text: what the sides mean once,
 * then each comment numbered, with its file (on one line, in a code span) and range, its quoted
 * lines in a fence, and its text with every line marked `> `. A detached comment sent as it was
 * says its quote is from an earlier version of the diff.
 */
export function commentsBlock(comments: readonly DiffComment[], t: T): string {
  const parts = [t("sessions.comments.blockTitle")];
  comments.forEach((comment, index) => {
    const fence = fenceFor(comment.quote);
    const lines = [
      `${index + 1}. ${codeSpan(oneLine(comment.path))}, ${rangeText(comment, t)}`,
    ];
    if (comment.detached) lines.push(t("sessions.comments.blockEarlier"));
    lines.push(fence, ...comment.quote, fence, quotedText(comment.text));
    parts.push(lines.join("\n"));
  });
  return parts.join("\n\n");
}

/** The message as sent: the owner's text, then the block; the block alone when there is no text. */
export function messageWithComments(
  body: string,
  comments: readonly DiffComment[],
  t: T,
): string {
  if (comments.length === 0) return body;
  const block = commentsBlock(comments, t);
  return body ? `${body}\n\n${block}` : block;
}

/** Characters as the engine counts them (`str::chars`): Unicode scalar values. */
export function sendLength(text: string): number {
  return [...text].length;
}
