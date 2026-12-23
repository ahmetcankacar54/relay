// What the demo engine's parts share: its state (one object per client), the limits it keeps
// to, the shapes of a turn while it runs, and small helpers.

import type {
  Agent,
  Attachment,
  Failure,
  Item,
  Limits,
  Message,
  Model,
  Project,
  Thread,
  ApprovalChoice,
} from "../../../shared/sessions";
import { randomUuid } from "../id";
import type { Batch } from "./types";

export interface StoredAttachment {
  attachment: Attachment;
  bytes: Uint8Array;
  /** The messages that carry it, once a send naming it was accepted (Try again adds one). */
  owners: Set<string>;
}

export const MAX_RUNNING = 4;
export const MAX_OUTPUT = 64 * 1024;
export const MAX_TEXT = 256 * 1024;
export const DEFAULT_OPEN_LIMIT = 200;
export const MAX_OPEN_LIMIT = 500;
export const MAX_SEND_CHARS = 20_000;
export const MAX_AUTO_TITLE = 80;

/**
 * Derives a thread title from the first non-empty line of its first message,
 * capped at 80 characters and cut at a word boundary where possible.
 */
export function deriveThreadTitle(text: string): string {
  const firstLine =
    text
      .split(/\r?\n/)
      .map((line) => line.trim())
      .find((line) => line.length > 0) ?? "";
  const normalized = firstLine.replace(/\s+/g, " ");
  const chars = [...normalized];
  if (chars.length <= MAX_AUTO_TITLE) return normalized;
  const slice = chars.slice(0, MAX_AUTO_TITLE).join("");
  if (/\s/.test(chars[MAX_AUTO_TITLE] ?? "")) {
    return slice.trimEnd();
  }
  const lastSpace = slice.lastIndexOf(" ");
  if (lastSpace > 0) {
    return slice.slice(0, lastSpace).trimEnd();
  }
  return slice;
}

export function newId(): string {
  return randomUuid().replace(/-/g, "");
}

export function clone<T>(value: T): T {
  return structuredClone(value);
}

export function folderName(path: string): string {
  const trimmed = path.replace(/[\\/]+$/, "");
  const parts = trimmed.split(/[\\/]/).filter(Boolean);
  return parts[parts.length - 1] ?? path;
}

export function isAbsolutePath(path: string): boolean {
  return path.startsWith("/") || /^[A-Za-z]:[\\/]/.test(path);
}

export type TurnEnd =
  | { kind: "completed" }
  | { kind: "failed"; failure: Failure }
  | { kind: "interrupted" };

export interface ActiveTurn {
  token: number;
  threadId: string;
  turn: number;
  messageId: string;
  startedAt: number;
  stopped: boolean;
  timers: Set<ReturnType<typeof setTimeout>>;
  stopWaiters: Set<() => void>;
  itemIds: string[];
  pendingApprovals: Map<string, (choice: ApprovalChoice | null) => void>;
  pendingQuestions: Map<string, (answer: string | null) => void>;
}

export interface DemoSubscriber {
  listener: (batch: Batch) => void;
  lastSentSeq: number;
}

/** The demo engine's state: one object per client, reached by every part. */
export interface DemoState {
  readonly stepMs: number;
  readonly desktop: boolean;
  readonly epoch: string;
  seq: number;
  nextNative: number;
  nextToken: number;
  shutDown: boolean;
  readonly projects: Map<string, Project>;
  readonly threads: Map<string, Thread>;
  readonly itemsByThread: Map<string, Item[]>;
  readonly nextItemSeq: Map<string, number>;
  readonly messagesById: Map<string, Message>;
  readonly queuedByThread: Map<string, Message[]>;
  readonly running: Map<string, ActiveTurn>;
  readonly waitQueue: string[];
  readonly autoTitled: Set<string>;
  readonly modelsCache: Map<string, Model[]>;
  readonly attachments: Map<string, StoredAttachment>;
  readonly limitsList: Limits[];
  readonly subscribers: Set<DemoSubscriber>;
  /** Whether an agent takes images, where the `images` script word changed it. */
  readonly images: Map<Agent, boolean>;
  /** Claude accounts removed from Relay (the `limit gone` word): `accounts.get` no longer names
   * them. */
  readonly removedAccounts: Set<string>;
  /** The thread a subscriber has in view (`thread.focus`); forgotten when the last one ends. */
  focused: string | null;
}

/** A turn of `thread` that only waits for Stop: what a sample session shown at work has. */
export function parkTurn(
  s: DemoState,
  thread: Thread,
  finishTurn: (threadId: string, token: number, end: TurnEnd) => void,
): ActiveTurn {
  s.nextToken += 1;
  const active: ActiveTurn = {
    token: s.nextToken,
    threadId: thread.id,
    turn: thread.turn,
    messageId: "",
    startedAt: thread.updatedAt,
    stopped: false,
    timers: new Set(),
    stopWaiters: new Set(),
    itemIds: [],
    pendingApprovals: new Map(),
    pendingQuestions: new Map(),
  };
  active.stopWaiters.add(() =>
    finishTurn(thread.id, active.token, { kind: "interrupted" }),
  );
  s.running.set(thread.id, active);
  return active;
}
