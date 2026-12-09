import type {
  AccessOffer,
  AccountInfo,
  Agent,
  AgentInfo,
  AppendField,
  ApprovalChoice,
  Attachment,
  Capabilities,
  Cursor,
  Envelope,
  Failure,
  Item,
  ItemKind,
  ItemStatus,
  Limits,
  Message,
  MessageState,
  Model,
  Op,
  Project,
  SessionsMethods,
  Thread,
  TurnOptions,
} from "../../../shared/sessions";
import { SessionsError, type Batch, type SessionsClient } from "./types";
import { randomUuid } from "../id";
import {
  demoEditApproval,
  demoEditsApproval,
  demoMigrationApproval,
} from "./demo-approvals";
import { demoChanges } from "./demo-changes";
import {
  IMPORT_MESSAGES,
  demoExternalMessages,
  demoExternalSessions,
  importedNoticeText,
} from "./demo-external";
import { demoTallPicture, demoWidePicture } from "./demo-images";
import { demoLimits, limitWord, stressLimits } from "./demo-limits";
import { demoOpenPage, demoSearch, stressSessions } from "./demo-search";
import { WAITING_FULL_ACCESS_REFUSAL } from "../lib/full-access";
import {
  IMAGE_MAX_BYTES,
  IMAGES_PER_MESSAGE,
  agentImageLimit,
  base64ToBytes,
  bytesToBase64,
  checkImage,
  imageLabel,
  type ImageRefusal,
} from "../lib/images";

/** At most this many unsent images per thread, as the engine. */
const MAX_UNSENT_PER_THREAD = 40;

/** The engine's sentence for an image it refuses. */
function imageRefusalSentence(refusal: ImageRefusal): string {
  const mb = (bytes: number) =>
    `${Math.round((bytes / (1024 * 1024)) * 10) / 10} MB`;
  switch (refusal.kind) {
    case "type":
      return "Only PNG, JPEG, GIF and WebP images can be added.";
    case "header":
      return "The image could not be read.";
    case "size":
      return `An image can be at most ${mb(refusal.limit)}.`;
    case "agent-size":
      return `This agent takes images of at most ${mb(refusal.limit)}.`;
    case "side":
      return `An image can be at most ${refusal.limit} pixels on a side.`;
    case "pixels":
      return `An image can have at most ${refusal.limit} pixels.`;
    case "animated":
      return "Animated images cannot be added.";
    case "count":
      return `A message can carry at most ${refusal.limit} images.`;
    case "no-images":
      return "This agent does not take images.";
  }
}

interface StoredAttachment {
  attachment: Attachment;
  bytes: Uint8Array;
  /** The messages that carry it, once a send naming it was accepted (Try again adds one). */
  owners: Set<string>;
}

const MAX_RUNNING = 4;
const MAX_OUTPUT = 64 * 1024;
const MAX_TEXT = 256 * 1024;
const DEFAULT_OPEN_LIMIT = 200;
const MAX_OPEN_LIMIT = 500;
const MAX_SEND_CHARS = 20_000;
const MAX_AUTO_TITLE = 80;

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

const ALL_AGENTS: readonly Agent[] = ["claude", "codex", "antigravity"];
const DEMO_CLAUDE_ACCOUNTS: readonly AccountInfo[] = [
  { id: "demo-account-personal", name: "Personal" },
  { id: "demo-account-work", name: "Work" },
];

export interface DemoClientOptions {
  /** Delay between scripted steps in ms. */
  stepMs?: number;
  /** Populate two sample projects and threads in every state (default true). */
  seed?: boolean;
  pickFolder?: () => Promise<string | undefined>;
  openExternal?: (url: string) => void;
  openPage?: (page: "hesaplar") => void;
  /** Whether the engine sees this client as the computer's own app (default true); a device may
   * not list or take over sessions started elsewhere. */
  desktop?: boolean;
}

export interface DemoSessionsClient extends SessionsClient {
  /** Stops active scripted turns and clears pending timers. */
  shutdown(): void;
}

function newId(): string {
  return randomUuid().replace(/-/g, "");
}

function clone<T>(value: T): T {
  return structuredClone(value);
}

function folderName(path: string): string {
  const trimmed = path.replace(/[\\/]+$/, "");
  const parts = trimmed.split(/[\\/]/).filter(Boolean);
  return parts[parts.length - 1] ?? path;
}

function isAbsolutePath(path: string): boolean {
  return path.startsWith("/") || /^[A-Za-z]:[\\/]/.test(path);
}

function accessOffersFor(agent: Agent): AccessOffer[] {
  if (agent === "claude") {
    return [
      { mode: "read", by: "plan-mode" },
      { mode: "ask", by: "prompts" },
      { mode: "edit", by: "prompts" },
      { mode: "auto", by: "classifier" },
      { mode: "full", by: "none" },
      { mode: "refuse", by: "prompts" },
    ];
  }
  if (agent === "codex") {
    return [
      { mode: "read", by: "sandbox" },
      { mode: "ask", by: "prompts" },
      { mode: "edit", by: "sandbox" },
      { mode: "auto", by: "classifier" },
      { mode: "full", by: "none" },
    ];
  }
  return [
    { mode: "read", by: "plan-mode" },
    { mode: "ask", by: "prompts" },
    { mode: "edit", by: "prompts" },
    { mode: "auto", by: "classifier" },
    { mode: "full", by: "none" },
  ];
}

function accountsFor(agent: Agent): AccountInfo[] {
  return agent === "claude" ? clone([...DEMO_CLAUDE_ACCOUNTS]) : [];
}

/** As the engine's providers: Claude Code takes smaller images than Codex; Antigravity none here. */
function imageMaxBytesFor(agent: Agent): number {
  if (agent === "claude") return 5 * 1024 * 1024;
  if (agent === "codex") return IMAGE_MAX_BYTES;
  return 0;
}

function capabilitiesFor(agent: Agent): Capabilities {
  return {
    agent,
    access: accessOffersFor(agent),
    images: imageMaxBytesFor(agent) > 0,
    imageMaxBytes: imageMaxBytesFor(agent),
    questions: true,
    interrupt: true,
    steer: false,
    resume: true,
    import: true,
    accounts: agent === "claude",
  };
}

function modelsFor(): Model[] {
  return [
    {
      id: "fake-pro",
      name: "Fake Pro",
      note: "Scripted test model with reasoning efforts",
      efforts: ["low", "medium", "high"],
      defaultEffort: "medium",
      isDefault: true,
      variants: [],
    },
    {
      id: "fake-fast",
      name: "Fake Fast",
      note: "Scripted test model without efforts",
      efforts: [],
      isDefault: false,
      variants: [],
    },
    {
      id: "fake-think",
      name: "Fake Think",
      note: "Scripted model whose efforts pick a variant",
      efforts: ["low", "high"],
      defaultEffort: "low",
      isDefault: false,
      variants: [
        { effort: "low", id: "fake-think-low" },
        { effort: "high", id: "fake-think-high" },
      ],
    },
  ];
}

function buildFailure(className: string): Failure {
  switch (className) {
    case "usage-limit":
      return {
        class: "usage-limit",
        text: "Usage limit reached",
        resetsAt: Date.now() + 3_600_000,
      };
    case "signed-out":
      return { class: "signed-out", text: "Signed out" };
    case "provider":
      return { class: "provider", text: "Provider error" };
    case "transport":
      return { class: "transport", text: "Transport error" };
    case "permission":
      return { class: "permission", text: "Permission denied" };
    case "validation":
      return { class: "validation", text: "Validation error" };
    default:
      return { class: "unknown", text: `Failed: ${className}` };
  }
}

type TurnEnd =
  | { kind: "completed" }
  | { kind: "failed"; failure: Failure }
  | { kind: "interrupted" };

interface ActiveTurn {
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

/**
 * In-memory TypeScript sessions engine implementing the same methods, wire shapes, cursor order,
 * approval/question pauses, queue rules and scripted FakeProvider commands as `relay-agents`.
 */
export function createDemoClient(
  options: DemoClientOptions = {},
): DemoSessionsClient {
  const stepMs = options.stepMs ?? 120;
  const desktop = options.desktop !== false;
  const epoch = newId();
  let seq = 0;
  let nextNative = 0;
  let nextToken = 0;
  let shutDown = false;

  const projects = new Map<string, Project>();
  const threads = new Map<string, Thread>();
  const itemsByThread = new Map<string, Item[]>();
  const nextItemSeq = new Map<string, number>();
  const messagesById = new Map<string, Message>();
  const queuedByThread = new Map<string, Message[]>();
  const running = new Map<string, ActiveTurn>();
  const waitQueue: string[] = [];
  const autoTitled = new Set<string>();
  const modelsCache = new Map<string, Model[]>();
  const attachments = new Map<string, StoredAttachment>();
  const limitsList: Limits[] = demoLimits(
    Date.now(),
    options.seed !== false,
    DEMO_CLAUDE_ACCOUNTS,
  );
  const subscribers = new Set<{
    listener: (batch: Batch) => void;
    lastSentSeq: number;
  }>();
  /** The thread a subscriber has in view (`thread.focus`); forgotten when the last one ends. */
  let focused: string | null = null;

  /** As the engine (B6a): a thread whose turn ended or that waits for the owner is marked unread,
   * unless it is in view right now. */
  function unreadUnlessInView(thread: Thread): Thread {
    return focused === thread.id ? thread : { ...thread, unread: true };
  }

  function cursor(): Cursor {
    return { epoch, seq };
  }

  function emit(op: Op): void {
    seq += 1;
    for (const sub of [...subscribers]) {
      if (!subscribers.has(sub)) continue;
      const envelope: Envelope = {
        epoch,
        seq,
        prev: sub.lastSentSeq,
        ...op,
      };
      sub.lastSentSeq = seq;
      sub.listener([clone(envelope)]);
    }
  }

  /** One way in for both `attachment.add` and `addAttachment`, with the engine's rules. */
  function addImage(
    threadId: string,
    name: string,
    bytes: Uint8Array,
  ): Attachment {
    const thread = threads.get(threadId);
    if (!thread) throw new SessionsError("not-found", "Not found.");
    const check = checkImage(
      bytes,
      agentImageLimit(capabilitiesFor(thread.agent)),
    );
    if (!check.ok) {
      throw new SessionsError("invalid", imageRefusalSentence(check.refusal));
    }
    const unsent = [...attachments.values()].filter(
      (stored) =>
        stored.attachment.threadId === threadId && stored.owners.size === 0,
    ).length;
    if (unsent >= MAX_UNSENT_PER_THREAD) {
      throw new SessionsError(
        "invalid",
        `A session can hold at most ${MAX_UNSENT_PER_THREAD} unsent images.`,
      );
    }
    const attachment: Attachment = {
      id: newId(),
      threadId,
      name: imageLabel(
        name,
        `image.${check.info.type === "jpeg" ? "jpg" : check.info.type}`,
      ),
      mime: check.info.mime,
      bytes: bytes.length,
    };
    attachments.set(attachment.id, {
      attachment,
      bytes: bytes.slice(),
      owners: new Set(),
    });
    return clone(attachment);
  }

  /** Gives a message its images, refusing as `thread.send` does in the engine. */
  function checkSendAttachments(
    threadId: string,
    ids: readonly string[],
  ): void {
    if (ids.length > IMAGES_PER_MESSAGE) {
      throw new SessionsError(
        "invalid",
        imageRefusalSentence({ kind: "count", limit: IMAGES_PER_MESSAGE }),
      );
    }
    for (const id of ids) {
      const stored = attachments.get(id);
      if (!stored) throw new SessionsError("not-found", "Not found.");
      if (stored.attachment.threadId !== threadId) {
        throw new SessionsError(
          "invalid",
          "An image belongs to another session.",
        );
      }
      // One that another message of this thread already carries may go again (Try again).
    }
  }

  function dropThreadAttachments(threadId: string): void {
    for (const [id, stored] of attachments) {
      if (stored.attachment.threadId === threadId) attachments.delete(id);
    }
  }

  function freeMessageAttachments(messageId: string): void {
    for (const stored of attachments.values()) {
      stored.owners.delete(messageId);
    }
  }

  function appendItem(
    threadId: string,
    turn: number,
    kind: ItemKind,
    status: ItemStatus,
    emitOp = true,
  ): Item {
    const now = Date.now();
    const itemSeq = (nextItemSeq.get(threadId) ?? 0) + 1;
    nextItemSeq.set(threadId, itemSeq);
    const item: Item = {
      id: newId(),
      threadId,
      seq: itemSeq,
      turn,
      status,
      createdAt: now,
      updatedAt: now,
      ...kind,
    };
    const list = itemsByThread.get(threadId) ?? [];
    list.push(item);
    itemsByThread.set(threadId, list);
    if (emitOp) emit({ op: "item-upsert", item });
    return item;
  }

  function updateItem(
    threadId: string,
    itemId: string,
    updater: (item: Item) => Item,
    emitOp = true,
  ): Item | undefined {
    const list = itemsByThread.get(threadId);
    if (!list) return undefined;
    const idx = list.findIndex((i) => i.id === itemId);
    if (idx < 0) return undefined;
    const next = { ...updater(list[idx]), updatedAt: Date.now() };
    list[idx] = next;
    if (emitOp) emit({ op: "item-upsert", item: next });
    return next;
  }

  function appendChunk(
    threadId: string,
    itemId: string,
    field: AppendField,
    chunk: string,
  ): void {
    const list = itemsByThread.get(threadId);
    if (!list) return;
    const idx = list.findIndex((i) => i.id === itemId);
    if (idx < 0) return;
    const item = list[idx];
    const cap = field === "output" ? MAX_OUTPUT : MAX_TEXT;

    if (
      field === "text" &&
      (item.type === "assistant-message" || item.type === "reasoning")
    ) {
      if (item.truncated) return;
      const room = cap - item.text.length;
      if (room <= 0) {
        list[idx] = { ...item, truncated: true };
        return;
      }
      const slice = chunk.length > room ? chunk.slice(0, room) : chunk;
      const truncated = chunk.length > room;
      list[idx] = {
        ...item,
        text: item.text + slice,
        truncated: item.truncated || truncated,
        updatedAt: Date.now(),
      };
      if (slice.length > 0) {
        emit({ op: "item-append", threadId, itemId, field, chunk: slice });
      }
    } else if (field === "output" && item.type === "tool-call") {
      if (item.truncated) return;
      const current = item.output ?? "";
      const room = cap - current.length;
      if (room <= 0) {
        list[idx] = { ...item, truncated: true };
        return;
      }
      const slice = chunk.length > room ? chunk.slice(0, room) : chunk;
      const truncated = chunk.length > room;
      list[idx] = {
        ...item,
        output: current + slice,
        truncated: item.truncated || truncated,
        updatedAt: Date.now(),
      };
      if (slice.length > 0) {
        emit({ op: "item-append", threadId, itemId, field, chunk: slice });
      }
    }
  }

  function waitStep(active: ActiveTurn): Promise<boolean> {
    if (active.stopped || shutDown) return Promise.resolve(true);
    if (stepMs <= 0) return Promise.resolve(false);
    return new Promise((resolve) => {
      const done = (interrupted: boolean) => {
        clearTimeout(timer);
        active.timers.delete(timer);
        active.stopWaiters.delete(onStop);
        resolve(interrupted);
      };
      const onStop = () => done(true);
      const timer = setTimeout(() => done(active.stopped || shutDown), stepMs);
      active.timers.add(timer);
      active.stopWaiters.add(onStop);
    });
  }

  function waitUntilStopped(active: ActiveTurn): Promise<void> {
    if (active.stopped || shutDown) return Promise.resolve();
    return new Promise((resolve) => {
      const onStop = () => {
        active.stopWaiters.delete(onStop);
        resolve();
      };
      active.stopWaiters.add(onStop);
    });
  }

  function signalStop(active: ActiveTurn): void {
    active.stopped = true;
    for (const timer of active.timers) clearTimeout(timer);
    active.timers.clear();
    for (const wake of [...active.stopWaiters]) wake();
    active.stopWaiters.clear();
    for (const [, resolve] of [...active.pendingApprovals]) resolve(null);
    active.pendingApprovals.clear();
    for (const [, resolve] of [...active.pendingQuestions]) resolve(null);
    active.pendingQuestions.clear();
  }

  function activeThreadState(active: ActiveTurn): Thread["state"] {
    if (active.pendingApprovals.size > 0) return "waiting-approval";
    if (active.pendingQuestions.size > 0) return "waiting-input";
    return "running";
  }

  function streamText(
    active: ActiveTurn,
    text: string,
    reasoning: boolean,
  ): boolean {
    const started = appendItem(
      active.threadId,
      active.turn,
      reasoning
        ? { type: "reasoning", text: "", truncated: false }
        : { type: "assistant-message", text: "", truncated: false },
      "in-progress",
    );
    active.itemIds.push(started.id);

    const words = text.trim() ? text.trim().split(/\s+/) : [];
    let joined = "";
    for (let i = 0; i < words.length; i++) {
      if (active.stopped || shutDown) return true;
      const chunk = i === 0 ? words[i] : ` ${words[i]}`;
      joined += chunk;
      appendChunk(active.threadId, started.id, "text", chunk);
    }

    updateItem(active.threadId, started.id, (prev) => ({
      ...prev,
      status: "completed",
      ...(reasoning
        ? {
            type: "reasoning" as const,
            text: joined,
            truncated: prev.type === "reasoning" ? prev.truncated : false,
          }
        : {
            type: "assistant-message" as const,
            text: joined,
            truncated:
              prev.type === "assistant-message" ? prev.truncated : false,
          }),
    }));
    return false;
  }

  function finishTurn(
    threadId: string,
    token: number,
    end: TurnEnd,
    suppressAutoStart = false,
  ): void {
    const active = running.get(threadId);
    if (!active || active.token !== token) return;
    running.delete(threadId);
    for (const timer of active.timers) clearTimeout(timer);
    active.timers.clear();
    active.pendingApprovals.clear();
    active.pendingQuestions.clear();

    if (shutDown) return;

    const thread = threads.get(threadId);
    if (!thread) return;

    const completed = end.kind === "completed";
    const defaultStatus: ItemStatus = completed ? "completed" : "cancelled";
    const items = itemsByThread.get(threadId) ?? [];

    for (const itemId of active.itemIds) {
      const existing = items.find((i) => i.id === itemId);
      if (existing && existing.status === "in-progress") {
        const nextStatus: ItemStatus =
          existing.type === "approval" || existing.type === "question"
            ? "cancelled"
            : defaultStatus;
        updateItem(threadId, itemId, (prev) => ({
          ...prev,
          status: nextStatus,
        }));
      }
    }

    let steps = 0;
    const files: string[] = [];
    const seenFiles = new Set<string>();
    for (const itemId of active.itemIds) {
      const item = items.find((i) => i.id === itemId);
      if (item && item.type === "tool-call") {
        steps += 1;
        for (const diff of item.diffs) {
          if (!seenFiles.has(diff.path)) {
            seenFiles.add(diff.path);
            files.push(diff.path);
          }
        }
      }
    }

    appendItem(
      threadId,
      active.turn,
      {
        type: "turn-summary",
        durationMs: Math.max(0, Date.now() - active.startedAt),
        steps,
        files,
      },
      "completed",
    );

    const msg = messagesById.get(active.messageId);
    if (msg) {
      const msgState: MessageState =
        end.kind === "completed"
          ? "completed"
          : end.kind === "failed"
            ? "failed"
            : "interrupted";
      msg.state = msgState;
      msg.endedAt = Date.now();
    }

    if (end.kind === "interrupted") {
      appendItem(
        threadId,
        active.turn,
        {
          type: "notice",
          level: "info",
          code: "stopped",
          text: "Turn stopped.",
        },
        "completed",
      );
    }

    const updatedThread: Thread = {
      ...thread,
      updatedAt: Date.now(),
    };
    if (end.kind === "completed") {
      updatedThread.state = "idle";
      updatedThread.unread = focused !== threadId || thread.unread;
      delete updatedThread.error;
    } else if (end.kind === "failed") {
      updatedThread.state = "failed";
      updatedThread.unread = focused !== threadId || thread.unread;
      updatedThread.error = end.failure;
    } else {
      updatedThread.state = "idle";
      delete updatedThread.error;
    }
    threads.set(threadId, updatedThread);
    emit({ op: "thread-upsert", thread: updatedThread });

    if (suppressAutoStart) return;

    // After a completed turn, auto-start this thread's next queued message.
    if (completed) {
      const q = queuedByThread.get(threadId);
      if (q && q.length > 0) {
        if (waitQueue.length === 0 && running.size < MAX_RUNNING) {
          const nextMsg = q.shift()!;
          startTurn(updatedThread, nextMsg);
        } else {
          const waiting: Thread = {
            ...updatedThread,
            state: "queued",
            updatedAt: Date.now(),
          };
          threads.set(threadId, waiting);
          emit({ op: "thread-upsert", thread: waiting });
          if (!waitQueue.includes(threadId)) waitQueue.push(threadId);
        }
      }
    }

    // Drain waiting threads oldest-first while slots remain free.
    while (running.size < MAX_RUNNING && waitQueue.length > 0) {
      const nextTid = waitQueue.shift()!;
      if (running.has(nextTid)) continue;
      const nextThread = threads.get(nextTid);
      if (!nextThread) continue;
      const q = queuedByThread.get(nextTid);
      const nextMsg = q?.shift();
      if (nextMsg) {
        startTurn(nextThread, nextMsg);
      } else if (nextThread.state === "queued") {
        const idle: Thread = {
          ...nextThread,
          state: "idle",
          updatedAt: Date.now(),
        };
        threads.set(nextTid, idle);
        emit({ op: "thread-upsert", thread: idle });
      }
    }
  }

  async function runScriptedTurn(
    active: ActiveTurn,
    text: string,
  ): Promise<void> {
    if (active.stopped || shutDown) {
      finishTurn(active.threadId, active.token, { kind: "interrupted" });
      return;
    }

    const thread = threads.get(active.threadId);
    if (!thread) return;
    if (!thread.nativeId) {
      nextNative += 1;
      const withNative: Thread = {
        ...thread,
        nativeId: `fake-${nextNative}`,
        updatedAt: Date.now(),
      };
      threads.set(active.threadId, withNative);
      emit({ op: "thread-upsert", thread: withNative });
    }

    for (const rawLine of text.split(/\r?\n/)) {
      const line = rawLine.trim();
      if (!line) continue;
      if (await waitStep(active)) {
        finishTurn(active.threadId, active.token, { kind: "interrupted" });
        return;
      }

      if (line === "wait") {
        await waitUntilStopped(active);
        finishTurn(active.threadId, active.token, { kind: "interrupted" });
        return;
      } else if (line.startsWith("say ")) {
        if (streamText(active, line.slice(4), false)) {
          finishTurn(active.threadId, active.token, { kind: "interrupted" });
          return;
        }
      } else if (line.startsWith("think ")) {
        if (streamText(active, line.slice(6), true)) {
          finishTurn(active.threadId, active.token, { kind: "interrupted" });
          return;
        }
      } else if (line.startsWith("run ")) {
        const cmd = line.slice(4).trim();
        const item = appendItem(
          active.threadId,
          active.turn,
          {
            type: "tool-call",
            tool: "command",
            title: cmd,
            input: cmd,
            truncated: false,
            diffs: [],
          },
          "in-progress",
        );
        active.itemIds.push(item.id);
        const chunks = [`$ ${cmd}\n`, "running...\n", "done\n"];
        let fullOutput = "";
        for (const chunk of chunks) {
          if (active.stopped || shutDown) {
            finishTurn(active.threadId, active.token, { kind: "interrupted" });
            return;
          }
          fullOutput += chunk;
          appendChunk(active.threadId, item.id, "output", chunk);
        }
        updateItem(active.threadId, item.id, (prev) => ({
          ...prev,
          status: "completed",
          type: "tool-call",
          tool: "command",
          title: cmd,
          input: cmd,
          output: fullOutput,
          truncated: false,
          exitCode: 0,
          diffs: [],
        }));
      } else if (line.startsWith("edit ")) {
        const path = line.slice(5).trim();
        const item = appendItem(
          active.threadId,
          active.turn,
          {
            type: "tool-call",
            tool: "edit",
            title: `edit ${path}`,
            input: path,
            truncated: false,
            diffs: [],
          },
          "in-progress",
        );
        active.itemIds.push(item.id);
        updateItem(active.threadId, item.id, (prev) => ({
          ...prev,
          status: "completed",
          type: "tool-call",
          tool: "edit",
          title: `edit ${path}`,
          input: path,
          truncated: false,
          diffs: [
            {
              path,
              patch: `--- a/${path}\n+++ b/${path}\n@@ -1 +1 @@\n-old\n+new\n`,
              added: 1,
              removed: 1,
            },
          ],
        }));
      } else if (line.startsWith("ask ")) {
        const arg = line.slice(4).trim();
        // `ask edit` and `ask edits` ask for a file change, with its diffs.
        const root =
          projects.get(threads.get(active.threadId)?.projectId ?? "")?.path ??
          "/tmp/demo";
        const change =
          arg === "edit"
            ? demoEditApproval(root)
            : arg === "edits"
              ? demoEditsApproval(root)
              : undefined;
        const tool = change?.tool ?? arg;
        const item = appendItem(
          active.threadId,
          active.turn,
          {
            type: "approval",
            tool,
            detail: change?.detail ?? `Allow ${tool}?`,
            ...(change ? { diffs: change.diffs } : {}),
            options: [
              { id: "allow-once", choice: "allow-once" },
              { id: "allow-session", choice: "allow-session" },
              { id: "deny", choice: "deny" },
            ],
          },
          "in-progress",
        );
        active.itemIds.push(item.id);
        const choice = await new Promise<ApprovalChoice | null>((resolve) => {
          if (active.stopped || shutDown) {
            resolve(null);
            return;
          }
          active.pendingApprovals.set(item.id, resolve);
          const current = threads.get(active.threadId);
          if (current) {
            const waiting: Thread = unreadUnlessInView({
              ...current,
              state: "waiting-approval",
              updatedAt: Date.now(),
            });
            threads.set(active.threadId, waiting);
            emit({ op: "thread-upsert", thread: waiting });
          }
        });
        if (choice === null) {
          finishTurn(active.threadId, active.token, { kind: "interrupted" });
          return;
        }
        if (choice === "deny") {
          finishTurn(active.threadId, active.token, {
            kind: "failed",
            failure: {
              class: "permission",
              text: `Permission denied for ${tool}`,
            },
          });
          return;
        }
      } else if (line.startsWith("question ")) {
        const prompt = line.slice(9).trim();
        const item = appendItem(
          active.threadId,
          active.turn,
          {
            type: "question",
            prompt,
            choices: ["yes", "no"],
          },
          "in-progress",
        );
        active.itemIds.push(item.id);
        const answer = await new Promise<string | null>((resolve) => {
          if (active.stopped || shutDown) {
            resolve(null);
            return;
          }
          active.pendingQuestions.set(item.id, resolve);
          const current = threads.get(active.threadId);
          if (current) {
            const waiting: Thread = unreadUnlessInView({
              ...current,
              state: "waiting-input",
              updatedAt: Date.now(),
            });
            threads.set(active.threadId, waiting);
            emit({ op: "thread-upsert", thread: waiting });
          }
        });
        if (answer === null) {
          finishTurn(active.threadId, active.token, { kind: "interrupted" });
          return;
        }
        if (streamText(active, answer, false)) {
          finishTurn(active.threadId, active.token, { kind: "interrupted" });
          return;
        }
      } else if (line.startsWith("title ")) {
        const nextTitle = line.slice(6).trim();
        const current = threads.get(active.threadId);
        if (
          nextTitle &&
          current &&
          (!current.title.trim() || autoTitled.has(active.threadId))
        ) {
          autoTitled.delete(active.threadId);
          const renamed: Thread = {
            ...current,
            title: nextTitle,
            updatedAt: Date.now(),
          };
          threads.set(active.threadId, renamed);
          emit({ op: "thread-upsert", thread: renamed });
        }
      } else if (line === "limit" || line.startsWith("limit ")) {
        // As the engine's `limits-changed`: the thread's entry changes and is sent to every
        // subscriber. `limit stress` adds twelve accounts at the edges and puts Codex and
        // Antigravity at theirs; the sample accounts stay.
        const argument = line.slice(5).trim();
        const current = threads.get(active.threadId);
        const changed =
          argument === "stress"
            ? stressLimits(Date.now())
            : current
              ? [
                  limitWord(
                    limitsList,
                    current.agent,
                    current.accountId,
                    argument,
                    Date.now(),
                  ),
                ].filter((entry): entry is Limits => entry !== undefined)
              : [];
        for (const entry of changed) {
          const key = (e: Limits) =>
            `${e.agent}:${e.source}:${e.accountId ?? ""}`;
          const index = limitsList.findIndex((e) => key(e) === key(entry));
          if (index < 0) limitsList.push(entry);
          else limitsList[index] = entry;
          emit({ op: "limits-changed", limits: clone(entry) });
        }
      } else if (line === "search stress") {
        // Sixty sessions to search through, in this thread's project; the fifth one long enough
        // that its match is pages back from its end.
        const current = threads.get(active.threadId);
        if (current) {
          const made = stressSessions(current.projectId, Date.now(), newId);
          for (const [n, thread] of made.threads.entries()) {
            threads.set(thread.id, thread);
            itemsByThread.set(thread.id, []);
            queuedByThread.set(thread.id, []);
            const message = made.messages[n];
            const item = appendItem(
              thread.id,
              1,
              { type: "user-message", text: message.text, attachments: [] },
              "completed",
              false,
            );
            item.createdAt = message.at;
            item.updatedAt = message.at;
            if (n === 4) {
              for (let k = 1; k <= 450; k += 1) {
                appendItem(
                  thread.id,
                  1,
                  {
                    type: "assistant-message",
                    text: `Line ${k}.`,
                    truncated: false,
                  },
                  "completed",
                  false,
                );
              }
            }
            emit({ op: "thread-upsert", thread: clone(thread) });
          }
        }
      } else if (line.startsWith("fail ")) {
        finishTurn(active.threadId, active.token, {
          kind: "failed",
          failure: buildFailure(line.slice(5).trim()),
        });
        return;
      } else if (
        line.startsWith("big ") &&
        /^\d+$/.test(line.slice(4).trim())
      ) {
        const kib = Number.parseInt(line.slice(4).trim(), 10);
        const item = appendItem(
          active.threadId,
          active.turn,
          {
            type: "tool-call",
            tool: "command",
            title: `big ${kib}`,
            input: `big ${kib}`,
            truncated: false,
            diffs: [],
          },
          "in-progress",
        );
        active.itemIds.push(item.id);
        const block = "x".repeat(1024);
        for (let i = 0; i < kib; i++) {
          if (active.stopped || shutDown) {
            finishTurn(active.threadId, active.token, { kind: "interrupted" });
            return;
          }
          appendChunk(active.threadId, item.id, "output", block);
        }
      } else if (streamText(active, line, false)) {
        finishTurn(active.threadId, active.token, { kind: "interrupted" });
        return;
      }
    }

    finishTurn(active.threadId, active.token, { kind: "completed" });
  }

  function startTurn(thread: Thread, message: Message): Message {
    const now = Date.now();
    const nextTurn = thread.turn + 1;
    let nextTitle = thread.title;
    if (!nextTitle.trim()) {
      const derived = deriveThreadTitle(message.text);
      if (derived) {
        nextTitle = derived;
        autoTitled.add(thread.id);
      }
    }
    const updatedThread: Thread = {
      ...thread,
      title: nextTitle,
      state: "running",
      turn: nextTurn,
      access: message.options.access,
      updatedAt: now,
    };
    if (message.options.model !== undefined) {
      updatedThread.model = message.options.model;
    } else {
      delete updatedThread.model;
    }
    if (message.options.effort !== undefined) {
      updatedThread.effort = message.options.effort;
    } else {
      delete updatedThread.effort;
    }
    delete updatedThread.error;

    threads.set(thread.id, updatedThread);
    emit({ op: "thread-upsert", thread: updatedThread });

    const userItem = appendItem(
      thread.id,
      nextTurn,
      {
        type: "user-message",
        text: message.text,
        attachments: [...message.attachments],
        clientMsgId: message.id,
      },
      "completed",
    );

    message.state = "started";
    message.itemId = userItem.id;
    message.startedAt = now;

    nextToken += 1;
    const active: ActiveTurn = {
      token: nextToken,
      threadId: thread.id,
      turn: nextTurn,
      messageId: message.id,
      startedAt: now,
      stopped: false,
      timers: new Set(),
      stopWaiters: new Set(),
      itemIds: [],
      pendingApprovals: new Map(),
      pendingQuestions: new Map(),
    };
    running.set(thread.id, active);

    void Promise.resolve().then(() => runScriptedTurn(active, message.text));
    return message;
  }

  function seedDemoData(): void {
    const now = Date.now();
    const pRelay: Project = {
      id: "demo-project-relay",
      path: "/Users/demo/projects/relay",
      name: "relay",
      phone: true,
      createdAt: now - 86_400_000,
    };
    const pStorefront: Project = {
      id: "demo-project-storefront",
      path: "/Users/demo/projects/storefront",
      name: "storefront",
      phone: false,
      createdAt: now - 43_200_000,
    };
    projects.set(pRelay.id, pRelay);
    projects.set(pStorefront.id, pStorefront);

    const addThread = (t: Thread) => {
      threads.set(t.id, t);
      itemsByThread.set(t.id, []);
      queuedByThread.set(t.id, []);
    };

    // 1. Idle (completed) thread with rich items and markdown.
    addThread({
      id: "demo-thread-idle",
      projectId: pRelay.id,
      agent: "claude",
      accountId: "demo-account-personal",
      accountName: "Personal",
      nativeId: "demo-native-1",
      title: "Add sessions client and store",
      model: "fake-pro",
      effort: "medium",
      access: "edit",
      state: "idle",
      unread: false,
      pinned: true,
      archived: false,
      turn: 1,
      createdAt: now - 3_600_000,
      updatedAt: now - 120_000,
    });
    appendItem(
      "demo-thread-idle",
      1,
      {
        type: "user-message",
        text: "Wire up the sessions store and run the checks.",
        attachments: [],
        clientMsgId: "seed-msg-1",
      },
      "completed",
      false,
    );
    appendItem(
      "demo-thread-idle",
      1,
      {
        type: "reasoning",
        text: "Checking the wire cursor rules before writing the store.",
        truncated: false,
      },
      "completed",
      false,
    );
    appendItem(
      "demo-thread-idle",
      1,
      {
        type: "tool-call",
        tool: "command",
        title: "npm test",
        input: "npm test",
        output: "$ npm test\nAll tests passed.\n",
        truncated: false,
        exitCode: 0,
        diffs: [],
      },
      "completed",
      false,
    );
    appendItem(
      "demo-thread-idle",
      1,
      {
        type: "tool-call",
        tool: "edit",
        title: "edit src/sessions/store/index.ts",
        input: "src/sessions/store/index.ts",
        truncated: false,
        diffs: [
          {
            path: "src/sessions/store/index.ts",
            patch:
              "--- a/src/sessions/store/index.ts\n+++ b/src/sessions/store/index.ts\n@@ -1 +1 @@\n-old\n+new\n",
            added: 1,
            removed: 1,
          },
        ],
      },
      "completed",
      false,
    );
    appendItem(
      "demo-thread-idle",
      1,
      {
        type: "assistant-message",
        text: [
          "## Sessions client and store",
          "",
          "The client, store, and live subscription loop are wired up and all checks pass:",
          "",
          "- Envelopes apply in cursor order and trigger a resync if the epoch changes or a `prev` gap appears.",
          "- Pending messages reconcile by `clientMsgId` as soon as the persisted user item arrives.",
          "- Model and account lists cache per agent so a slow provider never blocks the others.",
          "",
          "| Layer | Module | Responsibility |",
          "| --- | --- | --- |",
          "| Transport | `src/sessions/client/tauri.ts` | Bridges Tauri calls and parses `ApiError` |",
          "| State | `src/sessions/store/store.ts` | Holds projects, threads, items, and caches |",
          "| View | `src/sessions/view/ThreadView.tsx` | Renders the timeline and composer pickers |",
          "",
          "```ts",
          "export function modelsCacheKey(agent: Agent, accountId?: string): string {",
          '  return `${agent}:${accountId ?? ""}`;',
          "}",
          "```",
        ].join("\n"),
        truncated: false,
      },
      "completed",
      false,
    );
    appendItem(
      "demo-thread-idle",
      1,
      {
        type: "turn-summary",
        durationMs: 4200,
        steps: 2,
        files: ["src/sessions/store/index.ts"],
      },
      "completed",
      false,
    );

    // 2. Waiting-approval thread (interactive in preview).
    addThread({
      id: "demo-thread-approval",
      projectId: pRelay.id,
      agent: "claude",
      accountId: "demo-account-personal",
      accountName: "Personal",
      nativeId: "demo-native-2",
      title: "Run database migration",
      model: "fake-pro",
      effort: "high",
      access: "ask",
      state: "waiting-approval",
      unread: false,
      pinned: false,
      archived: false,
      turn: 1,
      createdAt: now - 1_800_000,
      updatedAt: now - 60_000,
    });
    appendItem(
      "demo-thread-approval",
      1,
      {
        type: "user-message",
        text: "Apply the latest SQLite migration.",
        attachments: [],
        clientMsgId: "seed-msg-2",
      },
      "completed",
      false,
    );
    appendItem(
      "demo-thread-approval",
      1,
      {
        type: "approval",
        tool: "read",
        detail: "migrations/004.sql",
        options: [
          { id: "allow-once", choice: "allow-once" },
          { id: "deny", choice: "deny" },
        ],
        decision: "allow-once",
      },
      "completed",
      false,
    );
    // The agent asks to rewrite the migration, then to run it: two approvals wait at once.
    const migration = demoMigrationApproval(pRelay.path);
    const seedEditApproval = appendItem(
      "demo-thread-approval",
      1,
      {
        type: "approval",
        tool: migration.tool,
        detail: migration.detail,
        diffs: migration.diffs,
        options: [
          { id: "allow-once", choice: "allow-once" },
          { id: "allow-session", choice: "allow-session" },
          { id: "deny", choice: "deny" },
        ],
      },
      "in-progress",
      false,
    );
    const seedApproval = appendItem(
      "demo-thread-approval",
      1,
      {
        type: "approval",
        tool: "bash",
        detail: "sqlite3 relay.db < migrations/004.sql",
        options: [
          { id: "allow-once", choice: "allow-once" },
          { id: "allow-session", choice: "allow-session" },
          { id: "deny", choice: "deny" },
        ],
      },
      "in-progress",
      false,
    );
    nextToken += 1;
    const approvalActive: ActiveTurn = {
      token: nextToken,
      threadId: "demo-thread-approval",
      turn: 1,
      messageId: "seed-msg-2",
      startedAt: now - 60_000,
      stopped: false,
      timers: new Set(),
      stopWaiters: new Set(),
      itemIds: [seedEditApproval.id, seedApproval.id],
      pendingApprovals: new Map(),
      pendingQuestions: new Map(),
    };
    // A deny or a stop ends the turn; the turn completes once both are allowed.
    const settleSeedApproval =
      (tool: string) => (choice: ApprovalChoice | null) => {
        void waitStep(approvalActive).then((interrupted) => {
          if (choice === null || interrupted) {
            finishTurn("demo-thread-approval", approvalActive.token, {
              kind: "interrupted",
            });
          } else if (choice === "deny") {
            finishTurn("demo-thread-approval", approvalActive.token, {
              kind: "failed",
              failure: {
                class: "permission",
                text: `Permission denied for ${tool}`,
              },
            });
          } else if (approvalActive.pendingApprovals.size === 0) {
            streamText(approvalActive, "Migration applied cleanly.", false);
            finishTurn("demo-thread-approval", approvalActive.token, {
              kind: "completed",
            });
          }
        });
      };
    approvalActive.pendingApprovals.set(
      seedEditApproval.id,
      settleSeedApproval(migration.tool),
    );
    approvalActive.pendingApprovals.set(
      seedApproval.id,
      settleSeedApproval("bash"),
    );
    running.set("demo-thread-approval", approvalActive);

    // 3. Waiting-input thread (interactive in preview).
    addThread({
      id: "demo-thread-question",
      projectId: pRelay.id,
      agent: "codex",
      nativeId: "demo-native-3",
      title: "Choose cache backend",
      model: "fake-pro",
      access: "edit",
      state: "waiting-input",
      unread: false,
      pinned: false,
      archived: false,
      turn: 1,
      createdAt: now - 900_000,
      updatedAt: now - 45_000,
    });
    appendItem(
      "demo-thread-question",
      1,
      {
        type: "user-message",
        text: "Add a response cache for usage queries.",
        attachments: [],
        clientMsgId: "seed-msg-3",
      },
      "completed",
      false,
    );
    appendItem(
      "demo-thread-question",
      1,
      {
        type: "question",
        prompt: "How long should cached usage readings stay fresh?",
        choices: [],
        answer: "5 minutes",
      },
      "completed",
      false,
    );
    const seedQuestion = appendItem(
      "demo-thread-question",
      1,
      {
        type: "question",
        prompt: "Which cache backend should I use?",
        choices: ["SQLite", "In-memory"],
      },
      "in-progress",
      false,
    );
    nextToken += 1;
    const questionActive: ActiveTurn = {
      token: nextToken,
      threadId: "demo-thread-question",
      turn: 1,
      messageId: "seed-msg-3",
      startedAt: now - 45_000,
      stopped: false,
      timers: new Set(),
      stopWaiters: new Set(),
      itemIds: [seedQuestion.id],
      pendingApprovals: new Map(),
      pendingQuestions: new Map(),
    };
    questionActive.pendingQuestions.set(seedQuestion.id, (answer) => {
      void waitStep(questionActive).then((interrupted) => {
        if (answer === null || interrupted) {
          finishTurn("demo-thread-question", questionActive.token, {
            kind: "interrupted",
          });
        } else {
          streamText(questionActive, `Configured ${answer} cache.`, false);
          finishTurn("demo-thread-question", questionActive.token, {
            kind: "completed",
          });
        }
      });
    });
    running.set("demo-thread-question", questionActive);

    // 4. Running thread (parked until Stop so preview stays deterministic).
    addThread({
      id: "demo-thread-running",
      projectId: pRelay.id,
      agent: "antigravity",
      nativeId: "demo-native-4",
      title: "Scan workspace diagnostics",
      model: "fake-fast",
      access: "auto",
      state: "running",
      unread: false,
      pinned: false,
      archived: false,
      turn: 1,
      createdAt: now - 600_000,
      updatedAt: now - 15_000,
    });
    appendItem(
      "demo-thread-running",
      1,
      {
        type: "user-message",
        text: "Run workspace checks and report warnings.",
        attachments: [],
        clientMsgId: "seed-msg-4",
      },
      "completed",
      false,
    );
    const seedRunningTool = appendItem(
      "demo-thread-running",
      1,
      {
        type: "tool-call",
        tool: "command",
        title: "cargo test --workspace",
        input: "cargo test --workspace",
        output: "$ cargo test --workspace\nrunning...\n",
        truncated: false,
        diffs: [],
      },
      "in-progress",
      false,
    );
    nextToken += 1;
    const runningActive: ActiveTurn = {
      token: nextToken,
      threadId: "demo-thread-running",
      turn: 1,
      messageId: "seed-msg-4",
      startedAt: now - 15_000,
      stopped: false,
      timers: new Set(),
      stopWaiters: new Set(),
      itemIds: [seedRunningTool.id],
      pendingApprovals: new Map(),
      pendingQuestions: new Map(),
    };
    runningActive.stopWaiters.add(() => {
      finishTurn("demo-thread-running", runningActive.token, {
        kind: "interrupted",
      });
    });
    running.set("demo-thread-running", runningActive);

    // 5. Unread idle thread in second project.
    addThread({
      id: "demo-thread-unread",
      projectId: pStorefront.id,
      agent: "codex",
      nativeId: "demo-native-5",
      title: "Review checkout layout",
      model: "fake-pro",
      access: "read",
      state: "idle",
      unread: true,
      pinned: false,
      archived: false,
      turn: 1,
      createdAt: now - 7_200_000,
      updatedAt: now - 300_000,
    });
    appendItem(
      "demo-thread-unread",
      1,
      {
        type: "user-message",
        text: "Check spacing on the checkout summary.",
        attachments: [],
        clientMsgId: "seed-msg-5",
      },
      "completed",
      false,
    );
    appendItem(
      "demo-thread-unread",
      1,
      {
        type: "assistant-message",
        text: "The summary rows align cleanly down to 390 px with no horizontal overflow.",
        truncated: false,
      },
      "completed",
      false,
    );

    // 6. Failed threads covering usage-limit, signed-out, and transport errors.
    addThread({
      id: "demo-thread-failed",
      projectId: pStorefront.id,
      agent: "claude",
      accountId: "demo-account-work",
      accountName: "Work",
      title: "Generate product copy",
      model: "fake-pro",
      access: "edit",
      state: "failed",
      unread: false,
      pinned: false,
      archived: false,
      error: {
        class: "usage-limit",
        text: "Usage limit reached",
        resetsAt: now + 3_600_000,
      },
      turn: 1,
      createdAt: now - 5_400_000,
      updatedAt: now - 900_000,
    });
    appendItem(
      "demo-thread-failed",
      1,
      {
        type: "user-message",
        text: "Draft copy for the seasonal bundle.",
        attachments: [],
        clientMsgId: "seed-msg-6",
      },
      "completed",
      false,
    );

    addThread({
      id: "demo-thread-signed-out",
      projectId: pStorefront.id,
      agent: "claude",
      accountId: "demo-account-work",
      accountName: "Work",
      title: "Summarize release notes",
      model: "fake-pro",
      access: "read",
      state: "failed",
      unread: false,
      pinned: false,
      archived: false,
      error: {
        class: "signed-out",
        text: "Signed out",
      },
      turn: 1,
      createdAt: now - 5_200_000,
      updatedAt: now - 840_000,
    });
    appendItem(
      "demo-thread-signed-out",
      1,
      {
        type: "user-message",
        text: "Summarize the changes since the last tag.",
        attachments: [],
        clientMsgId: "seed-msg-6b",
      },
      "completed",
      false,
    );

    addThread({
      id: "demo-thread-transport",
      projectId: pRelay.id,
      agent: "codex",
      title: "Check IPC reconnection",
      model: "fake-pro",
      access: "edit",
      state: "failed",
      unread: false,
      pinned: false,
      archived: false,
      error: {
        class: "transport",
        text: "Agent process exited unexpectedly.",
      },
      turn: 1,
      createdAt: now - 5_000_000,
      updatedAt: now - 780_000,
    });
    appendItem(
      "demo-thread-transport",
      1,
      {
        type: "user-message",
        text: "say Reconnected after retry.",
        attachments: [],
        clientMsgId: "seed-msg-6c",
      },
      "completed",
      false,
    );

    // 7. Interrupted thread (with a queued follow-up ready to Continue).
    addThread({
      id: "demo-thread-interrupted",
      projectId: pStorefront.id,
      agent: "claude",
      accountId: "demo-account-personal",
      accountName: "Personal",
      title: "Refactor cart reducer",
      model: "fake-pro",
      access: "edit",
      state: "interrupted",
      unread: false,
      pinned: false,
      archived: false,
      turn: 1,
      createdAt: now - 4_800_000,
      updatedAt: now - 1_200_000,
    });
    appendItem(
      "demo-thread-interrupted",
      1,
      {
        type: "user-message",
        text: "Split the cart reducer into smaller actions.",
        attachments: [],
        clientMsgId: "seed-msg-7",
      },
      "completed",
      false,
    );
    appendItem(
      "demo-thread-interrupted",
      1,
      {
        type: "notice",
        level: "info",
        code: "stopped",
        text: "Turn stopped.",
      },
      "completed",
      false,
    );
    const interruptedQueuedMsg: Message = {
      id: "seed-msg-7-queued",
      threadId: "demo-thread-interrupted",
      text: "say Finished splitting the cart reducer.",
      attachments: [],
      options: { model: "fake-pro", access: "edit" },
      state: "queued",
      createdAt: now - 1_100_000,
    };
    messagesById.set(interruptedQueuedMsg.id, interruptedQueuedMsg);
    queuedByThread.get("demo-thread-interrupted")!.push(interruptedQueuedMsg);

    // 7b. Stopped thread whose next waiting message asks for full access: Continue asks to
    // confirm full access again, and a new message is held until it runs or is removed.
    addThread({
      id: "demo-thread-full-waiting",
      projectId: pRelay.id,
      agent: "claude",
      accountId: "demo-account-personal",
      accountName: "Personal",
      title: "Clean build caches",
      model: "fake-pro",
      access: "ask",
      state: "interrupted",
      unread: false,
      pinned: false,
      archived: false,
      turn: 1,
      createdAt: now - 4_600_000,
      updatedAt: now - 1_000_000,
    });
    appendItem(
      "demo-thread-full-waiting",
      1,
      {
        type: "user-message",
        text: "List the cache folders under target/ and node_modules/.",
        attachments: [],
        clientMsgId: "seed-msg-7b",
      },
      "completed",
      false,
    );
    appendItem(
      "demo-thread-full-waiting",
      1,
      {
        type: "notice",
        level: "info",
        code: "stopped",
        text: "Turn stopped.",
      },
      "completed",
      false,
    );
    const fullWaitingMsg: Message = {
      id: "seed-msg-7b-queued",
      threadId: "demo-thread-full-waiting",
      text: "run cargo clean\nsay Cleaned the build caches; the next build starts fresh.",
      attachments: [],
      options: { model: "fake-pro", access: "full" },
      state: "queued",
      createdAt: now - 990_000,
    };
    messagesById.set(fullWaitingMsg.id, fullWaitingMsg);
    queuedByThread.get("demo-thread-full-waiting")!.push(fullWaitingMsg);

    // 8. Queued thread.
    addThread({
      id: "demo-thread-queued",
      projectId: pStorefront.id,
      agent: "codex",
      title: "Update shipping rates",
      model: "fake-fast",
      access: "edit",
      state: "queued",
      unread: false,
      pinned: false,
      archived: false,
      turn: 0,
      createdAt: now - 2_400_000,
      updatedAt: now - 180_000,
    });
    const queuedMsg: Message = {
      id: "seed-msg-8",
      threadId: "demo-thread-queued",
      text: "say Shipping rates updated.",
      attachments: [],
      options: { model: "fake-fast", access: "edit" },
      state: "queued",
      createdAt: now - 180_000,
    };
    messagesById.set(queuedMsg.id, queuedMsg);
    queuedByThread.get("demo-thread-queued")!.push(queuedMsg);

    // 12. A message with images: a wide one and a tall one, both larger than the window.
    addThread({
      id: "demo-thread-images",
      projectId: pStorefront.id,
      agent: "codex",
      nativeId: "demo-native-12",
      title: "Match the login page to the mock-ups",
      model: "fake-pro",
      access: "edit",
      state: "idle",
      unread: false,
      pinned: false,
      archived: false,
      turn: 1,
      createdAt: now - 5_400_000,
      updatedAt: now - 1_800_000,
    });
    const seedImage = (name: string, bytes: Uint8Array): string => {
      const id = `demo-image-${attachments.size + 1}`;
      attachments.set(id, {
        attachment: {
          id,
          threadId: "demo-thread-images",
          name,
          mime: "image/png",
          bytes: bytes.length,
        },
        bytes,
        owners: new Set(["seed-msg-12"]),
      });
      return id;
    };
    appendItem(
      "demo-thread-images",
      1,
      {
        type: "user-message",
        text: "Make the login page match these two mock-ups.",
        attachments: [
          seedImage("login-desktop.png", demoWidePicture()),
          seedImage("login-phone.png", demoTallPicture()),
        ],
        clientMsgId: "seed-msg-12",
      },
      "completed",
      false,
    );
    appendItem(
      "demo-thread-images",
      1,
      {
        type: "assistant-message",
        text: "The card now keeps the mock-ups’ widths: a centred column on wide windows and full width on a phone.",
        truncated: false,
      },
      "completed",
      false,
    );
  }

  if (options.seed !== false) {
    seedDemoData();
  }

  async function call<M extends keyof SessionsMethods>(
    method: M,
    params: SessionsMethods[M]["params"],
  ): Promise<SessionsMethods[M]["result"]> {
    if (shutDown) {
      throw new SessionsError("busy", "The sessions engine is shut down.");
    }

    switch (method) {
      case "state.get": {
        const p = params as SessionsMethods["state.get"]["params"];
        const includeArchived = p.archived === true;
        return {
          projects: clone([...projects.values()]),
          threads: clone(
            [...threads.values()].filter((t) => includeArchived || !t.archived),
          ),
          cursor: cursor(),
        } as SessionsMethods[M]["result"];
      }

      case "agents.get": {
        const agents: AgentInfo[] = ALL_AGENTS.map((agent) => ({
          agent,
          available: true,
          capabilities: capabilitiesFor(agent),
        }));
        return { agents } as SessionsMethods[M]["result"];
      }

      case "accounts.get": {
        const p = params as SessionsMethods["accounts.get"]["params"];
        return {
          accounts: accountsFor(p.agent),
        } as SessionsMethods[M]["result"];
      }

      case "models.get": {
        const p = params as SessionsMethods["models.get"]["params"];
        const key = `${p.agent}:${p.accountId ?? ""}`;
        let models = modelsCache.get(key);
        if (!models) {
          models = modelsFor();
          modelsCache.set(key, models);
        }
        return { models: clone(models) } as SessionsMethods[M]["result"];
      }

      case "project.add": {
        const p = params as SessionsMethods["project.add"]["params"];
        if (!p.path || !isAbsolutePath(p.path)) {
          throw new SessionsError(
            "invalid",
            "Project path must be absolute and point to an existing folder.",
          );
        }
        const existing = [...projects.values()].find(
          (proj) => proj.path === p.path,
        );
        if (existing) {
          return { project: clone(existing) } as SessionsMethods[M]["result"];
        }
        const project: Project = {
          id: newId(),
          path: p.path,
          name: folderName(p.path),
          phone: false,
          createdAt: Date.now(),
        };
        projects.set(project.id, project);
        emit({ op: "project-upsert", project });
        return { project: clone(project) } as SessionsMethods[M]["result"];
      }

      case "project.remove": {
        const p = params as SessionsMethods["project.remove"]["params"];
        if (!projects.has(p.id)) {
          throw new SessionsError("not-found", "Not found.");
        }
        const ownedThreads = [...threads.values()].filter(
          (t) => t.projectId === p.id,
        );
        for (const t of ownedThreads) {
          const active = running.get(t.id);
          if (active) {
            signalStop(active);
            finishTurn(t.id, active.token, { kind: "interrupted" }, true);
          }
          const idx = waitQueue.indexOf(t.id);
          if (idx >= 0) waitQueue.splice(idx, 1);
          threads.delete(t.id);
          itemsByThread.delete(t.id);
          queuedByThread.delete(t.id);
          autoTitled.delete(t.id);
          dropThreadAttachments(t.id);
          emit({ op: "thread-remove", id: t.id });
        }
        projects.delete(p.id);
        emit({ op: "project-remove", id: p.id });
        return {} as SessionsMethods[M]["result"];
      }

      case "project.phone": {
        const p = params as SessionsMethods["project.phone"]["params"];
        const existing = projects.get(p.id);
        if (!existing) throw new SessionsError("not-found", "Not found.");
        if (existing.phone === p.on) {
          return { project: clone(existing) } as SessionsMethods[M]["result"];
        }
        const updated: Project = { ...existing, phone: p.on };
        projects.set(p.id, updated);
        emit({ op: "project-upsert", project: updated });
        return { project: clone(updated) } as SessionsMethods[M]["result"];
      }

      case "thread.create": {
        const p = params as SessionsMethods["thread.create"]["params"];
        if (!projects.has(p.projectId)) {
          throw new SessionsError("not-found", "Not found.");
        }
        const caps = capabilitiesFor(p.agent);
        if (!caps.access.some((offer) => offer.mode === p.access)) {
          throw new SessionsError(
            "invalid",
            "Access mode is not offered by this agent.",
          );
        }
        const resolvedAccountName =
          p.accountName ??
          (p.accountId !== undefined
            ? accountsFor(p.agent).find((a) => a.id === p.accountId)?.name
            : undefined);
        const now = Date.now();
        const thread: Thread = {
          id: newId(),
          projectId: p.projectId,
          agent: p.agent,
          ...(p.accountId !== undefined ? { accountId: p.accountId } : {}),
          ...(resolvedAccountName !== undefined
            ? { accountName: resolvedAccountName }
            : {}),
          title: p.title ?? "",
          ...(p.model !== undefined ? { model: p.model } : {}),
          ...(p.effort !== undefined ? { effort: p.effort } : {}),
          access: p.access,
          state: "idle",
          unread: false,
          pinned: false,
          archived: false,
          turn: 0,
          createdAt: now,
          updatedAt: now,
        };
        threads.set(thread.id, thread);
        itemsByThread.set(thread.id, []);
        queuedByThread.set(thread.id, []);
        emit({ op: "thread-upsert", thread });
        return { thread: clone(thread) } as SessionsMethods[M]["result"];
      }

      case "thread.open": {
        const p = params as SessionsMethods["thread.open"]["params"];
        const limit = p.limit ?? DEFAULT_OPEN_LIMIT;
        if (limit < 1 || limit > MAX_OPEN_LIMIT) {
          throw new SessionsError(
            "invalid",
            "Limit must be between 1 and 500.",
          );
        }
        const thread = threads.get(p.id);
        if (!thread) throw new SessionsError("not-found", "Not found.");
        const page = demoOpenPage(itemsByThread.get(p.id) ?? [], p, limit);
        const queued = queuedByThread.get(p.id) ?? [];
        return {
          thread: clone(thread),
          items: clone(page.items),
          queued: clone(queued),
          more: page.more,
          ...(page.moreAfter !== undefined
            ? { moreAfter: page.moreAfter }
            : {}),
          cursor: cursor(),
        } as SessionsMethods[M]["result"];
      }

      case "thread.focus": {
        const p = params as SessionsMethods["thread.focus"]["params"];
        focused = p.id;
        return {} as SessionsMethods[M]["result"];
      }

      case "search": {
        const p = params as SessionsMethods["search"]["params"];
        return clone(
          demoSearch(threads.values(), itemsByThread, p),
        ) as SessionsMethods[M]["result"];
      }

      case "thread.send": {
        const p = params as SessionsMethods["thread.send"]["params"];
        const chars = [...p.text].length;
        if (chars < 1 || chars > MAX_SEND_CHARS) {
          throw new SessionsError(
            "invalid",
            "Message text must be between 1 and 20000 characters.",
          );
        }
        if (!p.clientMsgId.trim()) {
          throw new SessionsError("invalid", "Message id must not be empty.");
        }
        const thread = threads.get(p.id);
        if (!thread) throw new SessionsError("not-found", "Not found.");

        const existing = messagesById.get(p.clientMsgId);
        if (existing) {
          if (existing.threadId !== p.id) {
            throw new SessionsError(
              "invalid",
              "Message id already belongs to another thread.",
            );
          }
          return {
            message: clone(existing),
            queued: existing.state === "queued",
          } as SessionsMethods[M]["result"];
        }

        if (
          p.options &&
          !capabilitiesFor(thread.agent).access.some(
            (offer) => offer.mode === p.options!.access,
          )
        ) {
          throw new SessionsError(
            "invalid",
            "Access mode is not offered by this agent.",
          );
        }

        // As the engine: on a thread that is not running, the oldest waiting message would start
        // now; when it asks for full access it must be confirmed again (thread.resume with full).
        if (
          !running.has(p.id) &&
          !waitQueue.includes(p.id) &&
          queuedByThread.get(p.id)?.[0]?.options.access === "full"
        ) {
          throw new SessionsError("invalid", WAITING_FULL_ACCESS_REFUSAL);
        }

        checkSendAttachments(p.id, p.attachments ?? []);

        const turnOptions: TurnOptions = p.options ?? {
          ...(thread.model !== undefined ? { model: thread.model } : {}),
          ...(thread.effort !== undefined ? { effort: thread.effort } : {}),
          access: thread.access,
        };
        const now = Date.now();
        for (const id of p.attachments ?? []) {
          attachments.get(id)!.owners.add(p.clientMsgId);
        }
        const message: Message = {
          id: p.clientMsgId,
          threadId: p.id,
          text: p.text,
          attachments: p.attachments ? [...p.attachments] : [],
          options: clone(turnOptions),
          state: "queued",
          createdAt: now,
        };
        messagesById.set(message.id, message);
        const queue = queuedByThread.get(p.id) ?? [];
        queue.push(message);
        queuedByThread.set(p.id, queue);

        const alreadyRunning = running.has(p.id);
        const alreadyWaiting = waitQueue.includes(p.id);
        let titleForQueued = thread.title;
        if (!titleForQueued.trim()) {
          const derived = deriveThreadTitle(message.text);
          if (derived) {
            titleForQueued = derived;
            autoTitled.add(p.id);
          }
        }
        if (alreadyRunning || alreadyWaiting) {
          const bumped: Thread = {
            ...thread,
            title: titleForQueued,
            updatedAt: now,
          };
          threads.set(p.id, bumped);
          emit({ op: "thread-upsert", thread: bumped });
          return {
            message: clone(message),
            queued: true,
          } as SessionsMethods[M]["result"];
        }
        if (running.size >= MAX_RUNNING) {
          const waiting: Thread = {
            ...thread,
            title: titleForQueued,
            state: "queued",
            updatedAt: now,
          };
          threads.set(p.id, waiting);
          emit({ op: "thread-upsert", thread: waiting });
          waitQueue.push(p.id);
          return {
            message: clone(message),
            queued: true,
          } as SessionsMethods[M]["result"];
        }

        const nextMsg = queue.shift()!;
        const started = startTurn(thread, nextMsg);
        return {
          message: clone(started.id === message.id ? started : message),
          queued: started.id !== message.id,
        } as SessionsMethods[M]["result"];
      }

      case "thread.stop": {
        const p = params as SessionsMethods["thread.stop"]["params"];
        const thread = threads.get(p.id);
        if (!thread) throw new SessionsError("not-found", "Not found.");
        const active = running.get(p.id);
        if (active) {
          signalStop(active);
        } else {
          const idx = waitQueue.indexOf(p.id);
          if (idx >= 0) waitQueue.splice(idx, 1);
          if (idx >= 0 || thread.state === "queued") {
            const idle: Thread = {
              ...thread,
              state: "idle",
              updatedAt: Date.now(),
            };
            threads.set(p.id, idle);
            emit({ op: "thread-upsert", thread: idle });
          }
        }
        return {} as SessionsMethods[M]["result"];
      }

      case "thread.resume": {
        const p = params as SessionsMethods["thread.resume"]["params"];
        const thread = threads.get(p.id);
        if (!thread) throw new SessionsError("not-found", "Not found.");
        if (running.has(p.id) || waitQueue.includes(p.id)) {
          return {} as SessionsMethods[M]["result"];
        }
        const queue = queuedByThread.get(p.id);
        if (!queue || queue.length === 0) {
          return {} as SessionsMethods[M]["result"];
        }
        if (queue[0].options.access === "full" && p.full !== true) {
          throw new SessionsError("invalid", WAITING_FULL_ACCESS_REFUSAL);
        }
        if (running.size >= MAX_RUNNING) {
          const waiting: Thread = {
            ...thread,
            state: "queued",
            updatedAt: Date.now(),
          };
          threads.set(p.id, waiting);
          emit({ op: "thread-upsert", thread: waiting });
          waitQueue.push(p.id);
        } else {
          const nextMsg = queue.shift()!;
          startTurn(thread, nextMsg);
        }
        return {} as SessionsMethods[M]["result"];
      }

      case "thread.remove": {
        const p = params as SessionsMethods["thread.remove"]["params"];
        if (!threads.has(p.id)) {
          throw new SessionsError("not-found", "Not found.");
        }
        const active = running.get(p.id);
        if (active) {
          signalStop(active);
          finishTurn(p.id, active.token, { kind: "interrupted" }, true);
        }
        const idx = waitQueue.indexOf(p.id);
        if (idx >= 0) waitQueue.splice(idx, 1);
        threads.delete(p.id);
        itemsByThread.delete(p.id);
        queuedByThread.delete(p.id);
        autoTitled.delete(p.id);
        dropThreadAttachments(p.id);
        emit({ op: "thread-remove", id: p.id });
        return {} as SessionsMethods[M]["result"];
      }

      case "thread.update": {
        const p = params as SessionsMethods["thread.update"]["params"];
        const existing = threads.get(p.id);
        if (!existing) throw new SessionsError("not-found", "Not found.");
        if (p.title !== undefined) {
          autoTitled.delete(p.id);
        }
        const updated: Thread = {
          ...existing,
          ...(p.title !== undefined ? { title: p.title } : {}),
          ...(p.pinned !== undefined ? { pinned: p.pinned } : {}),
          ...(p.archived !== undefined ? { archived: p.archived } : {}),
          ...(p.unread !== undefined ? { unread: p.unread } : {}),
          updatedAt: Date.now(),
        };
        threads.set(p.id, updated);
        emit({ op: "thread-upsert", thread: updated });
        return { thread: clone(updated) } as SessionsMethods[M]["result"];
      }

      case "approval.answer": {
        const p = params as SessionsMethods["approval.answer"]["params"];
        const thread = threads.get(p.threadId);
        if (!thread) throw new SessionsError("not-found", "Not found.");
        const active = running.get(p.threadId);
        const resolver = active?.pendingApprovals.get(p.itemId);
        if (!active || !resolver) {
          throw new SessionsError(
            "invalid",
            "That item is not waiting for an answer.",
          );
        }
        const list = itemsByThread.get(p.threadId) ?? [];
        const target = list.find((i) => i.id === p.itemId);
        if (!target || target.type !== "approval") {
          throw new SessionsError(
            "invalid",
            "That item is not waiting for an answer.",
          );
        }
        if (!target.options.some((opt) => opt.choice === p.choice)) {
          throw new SessionsError(
            "invalid",
            "Approval choice is not one of the offered options.",
          );
        }
        active.pendingApprovals.delete(p.itemId);
        updateItem(p.threadId, p.itemId, (prev) =>
          prev.type === "approval"
            ? { ...prev, decision: p.choice, status: "completed" }
            : prev,
        );
        const updatedThread: Thread = {
          ...thread,
          state: activeThreadState(active),
          updatedAt: Date.now(),
        };
        threads.set(p.threadId, updatedThread);
        emit({ op: "thread-upsert", thread: updatedThread });
        resolver(p.choice);
        return {} as SessionsMethods[M]["result"];
      }

      case "question.answer": {
        const p = params as SessionsMethods["question.answer"]["params"];
        const thread = threads.get(p.threadId);
        if (!thread) throw new SessionsError("not-found", "Not found.");
        const active = running.get(p.threadId);
        const resolver = active?.pendingQuestions.get(p.itemId);
        if (!active || !resolver) {
          throw new SessionsError(
            "invalid",
            "That item is not waiting for an answer.",
          );
        }
        active.pendingQuestions.delete(p.itemId);
        updateItem(p.threadId, p.itemId, (prev) =>
          prev.type === "question"
            ? { ...prev, answer: p.answer, status: "completed" }
            : prev,
        );
        const updatedThread: Thread = {
          ...thread,
          state: activeThreadState(active),
          updatedAt: Date.now(),
        };
        threads.set(p.threadId, updatedThread);
        emit({ op: "thread-upsert", thread: updatedThread });
        resolver(p.answer);
        return {} as SessionsMethods[M]["result"];
      }

      case "queue.remove": {
        const p = params as SessionsMethods["queue.remove"]["params"];
        const thread = threads.get(p.threadId);
        if (!thread) {
          throw new SessionsError("not-found", "Not found.");
        }
        const queue = queuedByThread.get(p.threadId) ?? [];
        const idx = queue.findIndex(
          (m) => m.id === p.messageId && m.state === "queued",
        );
        if (idx < 0) throw new SessionsError("not-found", "Not found.");
        queue.splice(idx, 1);
        messagesById.delete(p.messageId);
        freeMessageAttachments(p.messageId);
        if (thread.state === "queued" && queue.length === 0) {
          const waitIdx = waitQueue.indexOf(p.threadId);
          if (waitIdx >= 0) waitQueue.splice(waitIdx, 1);
          const idle: Thread = {
            ...thread,
            state: "idle",
            updatedAt: Date.now(),
          };
          threads.set(p.threadId, idle);
          emit({ op: "thread-upsert", thread: idle });
        }
        return {} as SessionsMethods[M]["result"];
      }

      case "changes.get": {
        const p = params as SessionsMethods["changes.get"]["params"];
        const thread = threads.get(p.threadId);
        if (!thread) throw new SessionsError("not-found", "Not found.");
        const edits = (itemsByThread.get(p.threadId) ?? []).flatMap((item) =>
          item.type === "tool-call" ? item.diffs : [],
        );
        // git takes a moment, so the panel's loading state can be seen.
        await new Promise((resolve) => setTimeout(resolve, stepMs * 3));
        return clone(
          demoChanges({
            threadId: thread.id,
            projectId: thread.projectId,
            seeded: thread.id.startsWith("demo-thread-"),
            edits,
          }),
        ) as SessionsMethods[M]["result"];
      }

      case "external.list": {
        const p = params as SessionsMethods["external.list"]["params"];
        requireDesktop();
        if (!projects.has(p.projectId)) {
          throw new SessionsError("not-found", "Not found.");
        }
        // Reading the agents' records takes a moment, so the dialog's loading state can be seen.
        await new Promise((resolve) => setTimeout(resolve, stepMs * 3));
        const listed = demoExternalSessions(p.projectId, Date.now());
        return {
          sessions: listed.sessions.map((session) => {
            const threadId = importedThreadId(
              session.agent,
              session.nativeId,
              session.accountId,
            );
            return threadId ? { ...session, threadId } : session;
          }),
          failed: listed.failed,
        } as SessionsMethods[M]["result"];
      }

      case "thread.import": {
        const p = params as SessionsMethods["thread.import"]["params"];
        requireDesktop();
        if (!projects.has(p.projectId)) {
          throw new SessionsError("not-found", "Not found.");
        }
        await new Promise((resolve) => setTimeout(resolve, stepMs * 3));
        // As the engine: the conversation is found again for that folder and account first.
        const found = demoExternalSessions(
          p.projectId,
          Date.now(),
        ).sessions.find(
          (session) =>
            session.agent === p.agent &&
            session.nativeId === p.nativeId &&
            (p.agent !== "claude" || session.accountId === p.accountId),
        );
        if (!found) throw new SessionsError("not-found", "Not found.");
        const existing = importedThreadId(p.agent, p.nativeId, p.accountId);
        if (existing) {
          throw new SessionsError(
            "invalid",
            `This session is already a thread here (${existing}).`,
          );
        }
        const now = Date.now();
        const thread: Thread = {
          id: newId(),
          projectId: p.projectId,
          agent: p.agent,
          ...(found.accountId !== undefined
            ? { accountId: found.accountId }
            : {}),
          ...(found.accountName !== undefined
            ? { accountName: found.accountName }
            : {}),
          nativeId: found.nativeId,
          title: deriveThreadTitle(found.title),
          access: "ask",
          state: "idle",
          unread: false,
          pinned: false,
          archived: false,
          turn: 0,
          createdAt: now,
          updatedAt: now,
        };
        threads.set(thread.id, thread);
        itemsByThread.set(thread.id, []);
        queuedByThread.set(thread.id, []);
        emit({ op: "thread-upsert", thread });
        for (const message of demoExternalMessages(found).slice(
          -IMPORT_MESSAGES,
        )) {
          const text = message.text.slice(0, MAX_TEXT);
          appendItem(
            thread.id,
            0,
            message.fromOwner
              ? { type: "user-message", text, attachments: [] }
              : {
                  type: "assistant-message",
                  text,
                  truncated: text.length < message.text.length,
                },
            "completed",
          );
        }
        appendItem(
          thread.id,
          0,
          {
            type: "notice",
            level: "info",
            code: "imported",
            text: importedNoticeText(p.agent),
          },
          "completed",
        );
        return { thread: clone(thread) } as SessionsMethods[M]["result"];
      }

      case "attachment.add": {
        const p = params as SessionsMethods["attachment.add"]["params"];
        const bytes = base64ToBytes(p.data);
        if (!bytes) {
          throw new SessionsError("invalid", "The image data is not base64.");
        }
        return {
          attachment: addImage(p.threadId, p.name, bytes),
        } as SessionsMethods[M]["result"];
      }

      case "attachment.get": {
        const p = params as SessionsMethods["attachment.get"]["params"];
        const stored = attachments.get(p.id);
        if (!stored) throw new SessionsError("not-found", "Not found.");
        return {
          attachment: clone(stored.attachment),
          data: bytesToBase64(stored.bytes),
        } as SessionsMethods[M]["result"];
      }

      case "attachment.remove": {
        const p = params as SessionsMethods["attachment.remove"]["params"];
        const stored = attachments.get(p.id);
        if (!stored) throw new SessionsError("not-found", "Not found.");
        if (stored.owners.size > 0) {
          throw new SessionsError(
            "invalid",
            "This image was sent with a message.",
          );
        }
        attachments.delete(p.id);
        return {} as SessionsMethods[M]["result"];
      }

      case "limits.get": {
        // A refresh answers at once with what is known; the demo reads nothing new, so its
        // stale Antigravity entry stays stale (a `limit` line sends a change instead).
        return { limits: clone(limitsList) } as SessionsMethods[M]["result"];
      }

      default:
        throw new SessionsError(
          "invalid",
          `Unknown method: ${String(method)}.`,
        );
    }
  }

  /** As the engine: a paired device may not list or take over sessions started elsewhere. */
  function requireDesktop(): void {
    if (!desktop) {
      throw new SessionsError(
        "forbidden",
        "Sessions started elsewhere can be continued only on this computer.",
      );
    }
  }

  /** The thread that already carries a conversation; for Claude the account is part of the key. */
  function importedThreadId(
    agent: Agent,
    nativeId: string,
    accountId: string | undefined,
  ): string | undefined {
    for (const thread of threads.values()) {
      if (
        thread.agent === agent &&
        thread.nativeId === nativeId &&
        (agent !== "claude" || thread.accountId === accountId)
      ) {
        return thread.id;
      }
    }
    return undefined;
  }

  function subscribe(listener: (batch: Batch) => void): () => void {
    const entry = { listener, lastSentSeq: 0 };
    subscribers.add(entry);
    return () => {
      subscribers.delete(entry);
      if (subscribers.size === 0) focused = null;
    };
  }

  function shutdown(): void {
    shutDown = true;
    for (const active of [...running.values()]) {
      signalStop(active);
    }
    running.clear();
    subscribers.clear();
  }

  const client: DemoSessionsClient = {
    call,
    async addAttachment(threadId, file) {
      if (shutDown) {
        throw new SessionsError("busy", "The sessions engine is shut down.");
      }
      return addImage(threadId, file.name, file.bytes);
    },
    subscribe,
    shutdown,
    desktop,
  };
  if (options.pickFolder) client.pickFolder = options.pickFolder;
  if (options.openExternal) client.openExternal = options.openExternal;
  if (options.openPage) client.openPage = options.openPage;
  return client;
}
