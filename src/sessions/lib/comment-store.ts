// The comments waiting for each thread's next message, kept in local storage like the drafts
// (`drafts.ts`), so a reload keeps them; and the page's one request to show a comment in the
// Changes panel (from the composer's tray).

import { useCallback, useSyncExternalStore } from "react";
import type { Changes } from "../../../shared/sessions";
import { MAX_DRAFT_CHARS } from "./drafts";
import {
  MAX_RANGE_LINES,
  reanchor,
  reanchorAll,
  type CommentFile,
  type CommentSide,
  type DiffComment,
} from "./comments";

export const COMMENTS_STORAGE_KEY = "relay.sessions.comments.v1";
/** Threads with comments kept; past it the thread changed longest ago loses its comments. */
export const MAX_COMMENT_THREADS = 50;
/** Comments one thread keeps for its next message; the page adds no more past it. */
export const MAX_THREAD_COMMENTS = 50;
/** Characters of one comment's text. */
export const MAX_COMMENT_CHARS = 4_000;
/** Characters of one comment's quote: more could never be sent (the message limit). */
export const MAX_QUOTE_CHARS = MAX_DRAFT_CHARS;

interface StoredThread {
  comments: DiffComment[];
  updatedAt: number;
}

type StoredMap = Record<string, StoredThread>;

const EMPTY: readonly DiffComment[] = Object.freeze([]);
const listeners = new Set<() => void>();

let cache: {
  storage: Storage | undefined;
  raw: string | null;
  map: StoredMap;
  threads: Map<string, readonly DiffComment[]>;
} = { storage: undefined, raw: null, map: {}, threads: new Map() };

function browserStorage(explicit?: Storage): Storage | undefined {
  if (explicit) return explicit;
  try {
    return typeof window !== "undefined" ? window.localStorage : undefined;
  } catch {
    return undefined;
  }
}

function notify(): void {
  for (const listener of [...listeners]) listener();
}

/** The characters of a quote, counted as the message limit counts them. */
export function quoteLength(quote: readonly string[]): number {
  let count = 0;
  for (const line of quote) count += [...line].length + 1;
  return count;
}

function isWhole(value: unknown): value is number {
  return typeof value === "number" && Number.isInteger(value) && value > 0;
}

/** A stored comment as the page can use it, or undefined for anything else. */
function readComment(value: unknown): DiffComment | undefined {
  if (typeof value !== "object" || value === null || Array.isArray(value)) {
    return undefined;
  }
  const c = value as Record<string, unknown>;
  const side = c.side;
  if (
    typeof c.id !== "string" ||
    !c.id ||
    typeof c.path !== "string" ||
    !c.path ||
    (side !== "old" && side !== "new") ||
    !isWhole(c.start) ||
    !isWhole(c.end) ||
    c.end < c.start ||
    c.end - c.start >= MAX_RANGE_LINES ||
    !Array.isArray(c.quote) ||
    c.quote.length !== c.end - c.start + 1 ||
    !c.quote.every((line) => typeof line === "string") ||
    typeof c.fingerprint !== "string" ||
    typeof c.text !== "string" ||
    !c.text.trim()
  ) {
    return undefined;
  }
  const quote = c.quote as string[];
  if (quoteLength(quote) > MAX_QUOTE_CHARS) return undefined;
  const comment: DiffComment = {
    id: c.id,
    path: c.path,
    side: side as CommentSide,
    start: c.start,
    end: c.end,
    quote,
    fingerprint: c.fingerprint,
    text: [...c.text].slice(0, MAX_COMMENT_CHARS).join(""),
    createdAt:
      typeof c.createdAt === "number" && Number.isFinite(c.createdAt)
        ? c.createdAt
        : 0,
  };
  if (c.moved === true) comment.moved = true;
  if (c.detached === true) comment.detached = true;
  return comment;
}

/** Keeps the newest `MAX_THREAD_COMMENTS` of a thread, in the order they were made. */
function capComments(comments: DiffComment[]): DiffComment[] {
  if (comments.length <= MAX_THREAD_COMMENTS) return comments;
  return comments.slice(comments.length - MAX_THREAD_COMMENTS);
}

/** Keeps the `MAX_COMMENT_THREADS` threads changed last. */
function capThreads(map: StoredMap): StoredMap {
  const entries = Object.entries(map);
  if (entries.length <= MAX_COMMENT_THREADS) return map;
  entries.sort(([, a], [, b]) => a.updatedAt - b.updatedAt);
  return Object.fromEntries(
    entries.slice(entries.length - MAX_COMMENT_THREADS),
  );
}

export function parseStoredComments(raw: string | null): StoredMap {
  if (!raw) return {};
  try {
    const parsed: unknown = JSON.parse(raw);
    if (
      typeof parsed !== "object" ||
      parsed === null ||
      Array.isArray(parsed)
    ) {
      return {};
    }
    const out: StoredMap = {};
    for (const [threadId, value] of Object.entries(
      parsed as Record<string, unknown>,
    )) {
      if (!threadId || typeof value !== "object" || value === null) continue;
      const entry = value as Record<string, unknown>;
      if (!Array.isArray(entry.comments)) continue;
      const seen = new Set<string>();
      const comments: DiffComment[] = [];
      for (const item of entry.comments) {
        const comment = readComment(item);
        if (!comment || seen.has(comment.id)) continue;
        seen.add(comment.id);
        comments.push(comment);
      }
      if (comments.length === 0) continue;
      out[threadId] = {
        comments: capComments(comments),
        updatedAt:
          typeof entry.updatedAt === "number" &&
          Number.isFinite(entry.updatedAt)
            ? entry.updatedAt
            : 0,
      };
    }
    return capThreads(out);
  } catch {
    return {};
  }
}

function readRaw(target: Storage): string | null {
  try {
    return target.getItem(COMMENTS_STORAGE_KEY);
  } catch {
    return null;
  }
}

/** What storage holds now, parsed once for each value it has. */
function snapshot(storage?: Storage): typeof cache | undefined {
  const target = browserStorage(storage);
  if (!target) return undefined;
  const raw = readRaw(target);
  if (target !== cache.storage || raw !== cache.raw) {
    cache = {
      storage: target,
      raw,
      map: parseStoredComments(raw),
      threads: new Map(),
    };
  }
  return cache;
}

/** Writes the map; false when storage refused it (full or unavailable), so nothing changed. */
function write(target: Storage, map: StoredMap): boolean {
  let kept = true;
  try {
    if (Object.keys(map).length === 0) target.removeItem(COMMENTS_STORAGE_KEY);
    else target.setItem(COMMENTS_STORAGE_KEY, JSON.stringify(capThreads(map)));
  } catch {
    // Storage may be unavailable or full: the comments stay as they were, and the caller says so.
    kept = false;
  }
  notify();
  return kept;
}

/**
 * What a change to the stored comments came to: kept; nothing to change; the comment it names
 * is gone; or storage refused it (full or unavailable), so the comments are as they were.
 */
export type CommentWrite = "kept" | "unchanged" | "missing" | "not-kept";

/** A thread's comments, in the order they were made; the same array while nothing changed. */
export function threadComments(
  threadId: string | undefined,
  storage?: Storage,
): readonly DiffComment[] {
  if (!threadId) return EMPTY;
  const current = snapshot(storage);
  if (!current) return EMPTY;
  const known = current.threads.get(threadId);
  if (known) return known;
  const comments = current.map[threadId]?.comments ?? EMPTY;
  current.threads.set(threadId, comments);
  return comments;
}

/** Applies `update` to a thread's stored comments; `update` returns undefined to change nothing. */
function change(
  threadId: string,
  update: (comments: DiffComment[]) => DiffComment[] | undefined,
  options: { storage?: Storage; now?: number } = {},
): "kept" | "unchanged" | "not-kept" {
  if (!threadId) return "unchanged";
  const target = browserStorage(options.storage);
  if (!target) return "not-kept";
  const map = { ...parseStoredComments(readRaw(target)) };
  const before = map[threadId]?.comments ?? [];
  const after = update([...before]);
  if (!after) return "unchanged";
  if (after.length === 0) delete map[threadId];
  else
    map[threadId] = {
      comments: capComments(after),
      updatedAt: options.now ?? Date.now(),
    };
  return write(target, map) ? "kept" : "not-kept";
}

function newCommentId(): string {
  const cryptoApi = (globalThis as { crypto?: { randomUUID?: () => string } })
    .crypto;
  if (cryptoApi?.randomUUID) return cryptoApi.randomUUID();
  return `c-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 10)}`;
}

export type NewComment = Omit<
  DiffComment,
  "id" | "createdAt" | "moved" | "detached"
>;

/** The lines a comment is on: what a pick takes when its box opens, and what Reattach sets. */
export type CommentLinesCopy = Pick<
  DiffComment,
  "path" | "side" | "start" | "end" | "quote" | "fingerprint"
>;

/** What Add came to: the comment as kept, or why there is none. */
export type AddResult =
  | { ok: true; comment: DiffComment }
  /** `full`: the thread holds `MAX_THREAD_COMMENTS`; `not-kept`: storage refused it. */
  | { ok: false; reason: "full" | "not-kept" };

/**
 * Adds a comment. With `check` (the diff shown now, by file) it is checked against it first, so
 * lines that changed since they were picked make it moved or detached at once.
 */
export function addComment(
  threadId: string,
  comment: NewComment,
  options: {
    storage?: Storage;
    now?: number;
    check?: ReadonlyMap<string, CommentFile>;
  } = {},
): AddResult {
  const now = options.now ?? Date.now();
  const fresh: DiffComment = {
    ...comment,
    text: [...comment.text.trim()].slice(0, MAX_COMMENT_CHARS).join(""),
    id: newCommentId(),
    createdAt: now,
  };
  const made = options.check ? reanchor(fresh, options.check) : fresh;
  let full = false;
  const result = change(
    threadId,
    (comments) => {
      if (comments.length >= MAX_THREAD_COMMENTS) {
        full = true;
        return undefined;
      }
      return [...comments, made];
    },
    { storage: options.storage, now },
  );
  if (full) return { ok: false, reason: "full" };
  if (result !== "kept") return { ok: false, reason: "not-kept" };
  return { ok: true, comment: made };
}

/** A comment's new text. */
export function editComment(
  threadId: string,
  id: string,
  text: string,
  options: { storage?: Storage; now?: number } = {},
): CommentWrite {
  const trimmed = [...text.trim()].slice(0, MAX_COMMENT_CHARS).join("");
  if (!trimmed) return "unchanged";
  let missing = false;
  const result = change(
    threadId,
    (comments) => {
      const at = comments.findIndex((comment) => comment.id === id);
      if (at < 0) {
        missing = true;
        return undefined;
      }
      comments[at] = { ...comments[at], text: trimmed };
      return comments;
    },
    options,
  );
  return missing ? "missing" : result;
}

/** A comment takes new lines (Reattach): the range, quote and fingerprint the owner picked. */
export function reattachComment(
  threadId: string,
  id: string,
  lines: CommentLinesCopy,
  options: { storage?: Storage; now?: number } = {},
): CommentWrite {
  let missing = false;
  const result = change(
    threadId,
    (comments) => {
      const at = comments.findIndex((comment) => comment.id === id);
      if (at < 0) {
        missing = true;
        return undefined;
      }
      const next: DiffComment = { ...comments[at], ...lines };
      delete next.detached;
      delete next.moved;
      comments[at] = next;
      return comments;
    },
    options,
  );
  return missing ? "missing" : result;
}

/** Removes the comments with these ids (Remove, or the send that carried them was accepted). */
export function removeComments(
  threadId: string,
  ids: readonly string[],
  storage?: Storage,
): void {
  if (ids.length === 0) return;
  const gone = new Set(ids);
  change(
    threadId,
    (comments) => {
      const kept = comments.filter((comment) => !gone.has(comment.id));
      return kept.length === comments.length ? undefined : kept;
    },
    { storage },
  );
}

/** Whether a comment still says what it said when `sent` was taken: its text and its lines. */
function unchangedSince(comment: DiffComment, sent: DiffComment): boolean {
  return (
    comment.text === sent.text &&
    comment.path === sent.path &&
    comment.side === sent.side &&
    comment.quote.length === sent.quote.length &&
    comment.quote.every((line, index) => line === sent.quote[index])
  );
}

/**
 * The engine accepted the message that carried `sent` (the comments as they were when it was
 * composed): each goes unless it was edited or given other lines since; such a comment stays,
 * as it is now, for the next message.
 */
export function removeSentComments(
  threadId: string,
  sent: readonly DiffComment[],
  storage?: Storage,
): void {
  if (sent.length === 0) return;
  const byId = new Map(sent.map((comment) => [comment.id, comment]));
  change(
    threadId,
    (comments) => {
      const kept = comments.filter((comment) => {
        const was = byId.get(comment.id);
        return !was || !unchangedSince(comment, was);
      });
      return kept.length === comments.length ? undefined : kept;
    },
    { storage },
  );
}

/** The thread was removed: its comments go. */
export function deleteThreadComments(
  threadId: string,
  storage?: Storage,
): void {
  const target = browserStorage(storage);
  if (!target) return;
  const map = parseStoredComments(readRaw(target));
  if (!(threadId in map)) return;
  delete map[threadId];
  write(target, map);
}

/** A new `changes.get` answer: each of the thread's comments is checked against it. */
export function reanchorThreadComments(
  threadId: string,
  changes: Changes,
  storage?: Storage,
): void {
  const target = browserStorage(storage);
  if (!target) return;
  const map = parseStoredComments(readRaw(target));
  const entry = map[threadId];
  if (!entry) return;
  const next = reanchorAll(entry.comments, changes);
  if (next === entry.comments) return;
  map[threadId] = { ...entry, comments: [...next] };
  write(target, map);
}

export function subscribeComments(listener: () => void): () => void {
  listeners.add(listener);
  const onStorage = (event: StorageEvent) => {
    if (event.key === null || event.key === COMMENTS_STORAGE_KEY) listener();
  };
  const hasWindow =
    typeof window !== "undefined" &&
    typeof window.addEventListener === "function";
  if (hasWindow) window.addEventListener("storage", onStorage);
  return () => {
    listeners.delete(listener);
    if (hasWindow) window.removeEventListener("storage", onStorage);
  };
}

/** The open thread's comments, drawn again when they change. */
export function useThreadComments(
  threadId: string | undefined,
): readonly DiffComment[] {
  const get = useCallback(() => threadComments(threadId), [threadId]);
  return useSyncExternalStore(subscribeComments, get, get);
}

// ---------------------------------------------------------------------------------------------
// Showing a comment in the Changes panel

/** A request to show a comment's lines (or, for a detached one, to pick its lines again). */
export interface CommentReveal {
  threadId: string;
  commentId: string;
  reattach: boolean;
  key: number;
}

let reveal: CommentReveal | undefined;
let revealKey = 0;

/** Asks the thread's Changes panel to show a comment; the panel takes it once it is drawn. */
export function requestCommentReveal(
  threadId: string,
  commentId: string,
  reattach: boolean,
): void {
  revealKey += 1;
  reveal = { threadId, commentId, reattach, key: revealKey };
  notify();
}

/** The panel handled the request. */
export function clearCommentReveal(key: number): void {
  if (reveal?.key !== key) return;
  reveal = undefined;
  notify();
}

export function useCommentReveal(threadId: string): CommentReveal | undefined {
  const get = useCallback(
    () => (reveal?.threadId === threadId ? reveal : undefined),
    [threadId],
  );
  return useSyncExternalStore(subscribeComments, get, get);
}
