import type { Item } from "../../../shared/sessions";

export const MAX_HISTORY = 50;

/** User messages held for a thread, newest first, capped at `limit` (default 50). */
export function threadHistory(
  items: readonly Item[],
  limit = MAX_HISTORY,
): string[] {
  const out: string[] = [];
  for (let i = items.length - 1; i >= 0 && out.length < limit; i--) {
    const item = items[i];
    if (item.type === "user-message") {
      out.push(item.text);
    }
  }
  return out;
}

/** Index of the end of the first line (equals `text.length` for single-line text). */
export function firstLineEnd(text: string): number {
  const newline = text.indexOf("\n");
  return newline === -1 ? text.length : newline;
}

/** True when the selection is a collapsed caret on the first line of `value`. */
export function isCaretOnFirstLine(
  value: string,
  selectionStart: number | null | undefined,
  selectionEnd: number | null | undefined,
): boolean {
  if (typeof selectionStart !== "number") {
    return !value.includes("\n");
  }
  const end = typeof selectionEnd === "number" ? selectionEnd : selectionStart;
  if (selectionStart !== end) return false;
  const firstNewline = value.indexOf("\n");
  return firstNewline === -1 || selectionStart <= firstNewline;
}

/** True when the selection is a collapsed caret on the last line of `value`. */
export function isCaretOnLastLine(
  value: string,
  selectionStart: number | null | undefined,
  selectionEnd: number | null | undefined,
): boolean {
  if (typeof selectionStart !== "number") {
    return true;
  }
  const end = typeof selectionEnd === "number" ? selectionEnd : selectionStart;
  if (selectionStart !== end) return false;
  const lastNewline = value.lastIndexOf("\n");
  return lastNewline === -1 || selectionStart > lastNewline;
}

export interface HistorySession {
  /** User messages captured newest-first when history was entered. */
  readonly entries: readonly string[];
  /** Current index into `entries` (0 = newest). */
  readonly index: number;
  /** Draft text present before history was entered. */
  readonly savedDraft: string;
}

export interface HistoryStep {
  readonly session: HistorySession | null;
  readonly value: string;
  readonly caret: number;
}

export function stepHistoryUp(params: {
  session: HistorySession | null;
  value: string;
  history: readonly string[];
  selectionStart: number | null | undefined;
  selectionEnd: number | null | undefined;
}): HistoryStep | undefined {
  const { session, value, history, selectionStart, selectionEnd } = params;
  if (!isCaretOnFirstLine(value, selectionStart, selectionEnd)) {
    return undefined;
  }

  if (session === null) {
    if (value.length > 0 || history.length === 0) return undefined;
    const entries = history.slice(0, MAX_HISTORY);
    const nextValue = entries[0];
    return {
      session: { entries, index: 0, savedDraft: value },
      value: nextValue,
      caret: firstLineEnd(nextValue),
    };
  }

  const nextIndex = Math.min(session.index + 1, session.entries.length - 1);
  const nextValue = session.entries[nextIndex];
  return {
    session: { ...session, index: nextIndex },
    value: nextValue,
    caret: firstLineEnd(nextValue),
  };
}

export function stepHistoryDown(params: {
  session: HistorySession | null;
  value: string;
  selectionStart: number | null | undefined;
  selectionEnd: number | null | undefined;
}): HistoryStep | undefined {
  const { session, value, selectionStart, selectionEnd } = params;
  if (session === null) return undefined;
  if (!isCaretOnLastLine(value, selectionStart, selectionEnd)) {
    return undefined;
  }

  if (session.index <= 0) {
    return {
      session: null,
      value: session.savedDraft,
      caret: session.savedDraft.length,
    };
  }

  const nextIndex = session.index - 1;
  const nextValue = session.entries[nextIndex];
  return {
    session: { ...session, index: nextIndex },
    value: nextValue,
    caret: nextValue.length,
  };
}
