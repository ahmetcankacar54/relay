import { useSyncExternalStore } from "react";

export const DRAFTS_STORAGE_KEY = "relay.sessions.drafts.v1";
export const MAX_DRAFTS = 200;
/** Matches `crates/relay-agents/src/api.rs::MAX_SEND_CHARS`. */
export const MAX_DRAFT_CHARS = 20_000;
/** Written at most twice a second while typing. */
export const DRAFT_WRITE_THROTTLE_MS = 500;

export interface StoredDraft {
  text: string;
  updatedAt: number;
}

const EMPTY_DRAFT_KEYS: ReadonlySet<string> = new Set();
const changeListeners = new Set<() => void>();
const deleteListeners = new Set<(key: string) => void>();

let cachedSnapshot: {
  storage: Storage | undefined;
  raw: string | null;
  keys: ReadonlySet<string>;
} = {
  storage: undefined,
  raw: null,
  keys: EMPTY_DRAFT_KEYS,
};

export function threadDraftKey(threadId: string): string {
  return threadId;
}

export function newSessionDraftKey(projectId: string): string {
  return `new:${projectId}`;
}

/** Caps a draft to `maxChars` Unicode scalar values without splitting surrogate pairs. */
export function capDraftText(text: string, maxChars = MAX_DRAFT_CHARS): string {
  if (maxChars <= 0) return "";
  if (text.length <= maxChars) return text;
  const chars = [...text];
  return chars.length <= maxChars ? text : chars.slice(0, maxChars).join("");
}

function browserStorage(explicit?: Storage): Storage | undefined {
  if (explicit) return explicit;
  try {
    return typeof window !== "undefined" ? window.localStorage : undefined;
  } catch {
    return undefined;
  }
}

function notifyChange(): void {
  for (const listener of [...changeListeners]) {
    listener();
  }
}

function notifyDelete(key: string): void {
  for (const listener of [...deleteListeners]) {
    listener(key);
  }
}

function pruneDraftsMap(
  map: Record<string, StoredDraft>,
): Record<string, StoredDraft> {
  const entries = Object.entries(map);
  if (entries.length <= MAX_DRAFTS) return map;
  // Stable sort by updatedAt ascending preserves insertion order for ties (oldest first).
  entries.sort(([, a], [, b]) => a.updatedAt - b.updatedAt);
  const kept = entries.slice(entries.length - MAX_DRAFTS);
  const next: Record<string, StoredDraft> = {};
  for (const [key, value] of kept) {
    next[key] = value;
  }
  return next;
}

function parseDraftsJson(raw: string | null): Record<string, StoredDraft> {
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
    const out: Record<string, StoredDraft> = {};
    for (const [key, entry] of Object.entries(
      parsed as Record<string, unknown>,
    )) {
      if (!key) continue;
      if (typeof entry === "string") {
        if (entry.trim().length > 0) {
          out[key] = { text: capDraftText(entry), updatedAt: 0 };
        }
        continue;
      }
      if (typeof entry !== "object" || entry === null || Array.isArray(entry)) {
        continue;
      }
      const obj = entry as Record<string, unknown>;
      if (typeof obj.text !== "string" || obj.text.trim().length === 0) {
        continue;
      }
      const updatedAt =
        typeof obj.updatedAt === "number" && Number.isFinite(obj.updatedAt)
          ? obj.updatedAt
          : 0;
      out[key] = {
        text: capDraftText(obj.text),
        updatedAt,
      };
    }
    return pruneDraftsMap(out);
  } catch {
    return {};
  }
}

function readDraftsMap(storage?: Storage): Record<string, StoredDraft> {
  const target = browserStorage(storage);
  if (!target) return {};
  try {
    return parseDraftsJson(target.getItem(DRAFTS_STORAGE_KEY));
  } catch {
    return {};
  }
}

function writeDraftsMap(
  target: Storage,
  map: Record<string, StoredDraft>,
): void {
  try {
    if (Object.keys(map).length === 0) {
      if (typeof target.removeItem === "function") {
        target.removeItem(DRAFTS_STORAGE_KEY);
      } else {
        target.setItem(DRAFTS_STORAGE_KEY, "{}");
      }
      return;
    }
    target.setItem(DRAFTS_STORAGE_KEY, JSON.stringify(map));
  } catch {
    // Storage may be unavailable or full; fail quietly.
  }
}

export function loadDraft(key: string, storage?: Storage): string | undefined {
  if (!key) return undefined;
  const map = readDraftsMap(storage);
  return map[key]?.text;
}

export function saveDraft(
  key: string,
  text: string,
  options?: { storage?: Storage; now?: number },
): void {
  if (!key) return;
  if (text.trim().length === 0) {
    deleteDraft(key, options?.storage);
    return;
  }
  const target = browserStorage(options?.storage);
  if (!target) return;

  const map = readDraftsMap(target);
  const capped = capDraftText(text);
  const updatedAt = options?.now ?? Date.now();
  // Delete before re-inserting so key insertion order always matches recency.
  delete map[key];
  map[key] = { text: capped, updatedAt };
  writeDraftsMap(target, pruneDraftsMap(map));
  notifyChange();
}

export function deleteDraft(key: string, storage?: Storage): void {
  if (!key) return;
  notifyDelete(key);
  const target = browserStorage(storage);
  if (!target) return;

  const map = readDraftsMap(target);
  if (!(key in map)) return;
  delete map[key];
  writeDraftsMap(target, map);
  notifyChange();
}

export function subscribeDrafts(listener: () => void): () => void {
  changeListeners.add(listener);
  const onStorage = (event: StorageEvent) => {
    if (event.key === null || event.key === DRAFTS_STORAGE_KEY) {
      listener();
    }
  };
  const hasWindow =
    typeof window !== "undefined" &&
    typeof window.addEventListener === "function";
  if (hasWindow) {
    window.addEventListener("storage", onStorage);
  }
  return () => {
    changeListeners.delete(listener);
    if (hasWindow) {
      window.removeEventListener("storage", onStorage);
    }
  };
}

export function getDraftKeysSnapshot(storage?: Storage): ReadonlySet<string> {
  const target = browserStorage(storage);
  if (!target) return EMPTY_DRAFT_KEYS;
  let raw: string | null;
  try {
    raw = target.getItem(DRAFTS_STORAGE_KEY);
  } catch {
    return EMPTY_DRAFT_KEYS;
  }
  if (target === cachedSnapshot.storage && raw === cachedSnapshot.raw) {
    return cachedSnapshot.keys;
  }
  const map = parseDraftsJson(raw);
  const keys =
    Object.keys(map).length > 0 ? new Set(Object.keys(map)) : EMPTY_DRAFT_KEYS;
  cachedSnapshot = { storage: target, raw, keys };
  return keys;
}

export function useDraftKeys(): ReadonlySet<string> {
  return useSyncExternalStore(
    subscribeDrafts,
    () => getDraftKeysSnapshot(),
    () => getDraftKeysSnapshot(),
  );
}

export interface DraftWriter {
  schedule(key: string, text: string): void;
  flush(): void;
  clear(key: string): void;
  discard(key: string): void;
  dispose(): void;
}

/**
 * Throttles draft writes to at most once every `intervalMs` (default 500 ms = twice a second)
 * while typing, flushes immediately when leaving a thread, and automatically drops pending
 * writes if a draft is deleted externally (e.g. when its thread is removed).
 */
export function createDraftWriter(
  options: {
    intervalMs?: number;
    storage?: Storage;
    now?: () => number;
  } = {},
): DraftWriter {
  const intervalMs = options.intervalMs ?? DRAFT_WRITE_THROTTLE_MS;
  const now = options.now ?? (() => Date.now());
  let pending: { key: string; text: string } | null = null;
  let timer: ReturnType<typeof setTimeout> | null = null;
  let lastWriteKey: string | null = null;
  let lastWriteAt: number | null = null;

  function clearTimer(): void {
    if (timer !== null) {
      clearTimeout(timer);
      timer = null;
    }
  }

  function writeNow(key: string, text: string): void {
    const ts = now();
    lastWriteKey = key;
    lastWriteAt = ts;
    saveDraft(key, text, { storage: options.storage, now: ts });
  }

  function discard(key: string): void {
    if (pending && pending.key === key) {
      pending = null;
      clearTimer();
    }
    if (lastWriteKey === key) {
      lastWriteKey = null;
      lastWriteAt = null;
    }
  }

  function flush(): void {
    clearTimer();
    if (!pending) return;
    const entry = pending;
    pending = null;
    writeNow(entry.key, entry.text);
  }

  function schedule(key: string, text: string): void {
    if (!key) return;
    if (pending && pending.key !== key) {
      flush();
    }
    const currentNow = now();
    const sameKey = lastWriteKey === key;
    const elapsed =
      !sameKey || lastWriteAt === null
        ? intervalMs
        : Math.max(0, currentNow - lastWriteAt);
    if (timer === null && elapsed >= intervalMs) {
      pending = null;
      writeNow(key, text);
      return;
    }
    pending = { key, text };
    if (timer === null) {
      const delay = Math.max(0, intervalMs - elapsed);
      timer = setTimeout(() => {
        timer = null;
        if (!pending) return;
        const entry = pending;
        pending = null;
        writeNow(entry.key, entry.text);
      }, delay);
    }
  }

  function clear(key: string): void {
    discard(key);
    deleteDraft(key, options.storage);
  }

  const onDelete = (deletedKey: string) => {
    discard(deletedKey);
  };
  deleteListeners.add(onDelete);

  function dispose(): void {
    flush();
    deleteListeners.delete(onDelete);
  }

  return { schedule, flush, clear, discard, dispose };
}
