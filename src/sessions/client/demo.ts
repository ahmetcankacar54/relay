import type {
  Agent,
  AgentInfo,
  Item,
  Limits,
  Message,
  Model,
  Project,
  SessionsMethods,
  Thread,
} from "../../../shared/sessions";
import {
  SessionsError,
  type Batch,
  type SessionsClient,
  type SessionsPageLink,
} from "./types";
import {
  ALL_AGENTS,
  DEMO_CLAUDE_ACCOUNTS,
  accountsFor,
  capabilitiesFor,
  modelsFor,
} from "./demo-agents";
import { createDemoCommits, type DemoCommitRefusal } from "./demo-commit";
import {
  IMPORT_MESSAGES,
  demoExternalMessages,
  demoExternalSessions,
  importedNoticeText,
} from "./demo-external";
import {
  MAX_TEXT,
  clone,
  deriveThreadTitle,
  folderName,
  isAbsolutePath,
  newId,
  type ActiveTurn,
  type DemoState,
  type DemoSubscriber,
  type StoredAttachment,
} from "./demo-engine";
import { demoLimits } from "./demo-limits";
import { createDemoRecords } from "./demo-records";
import { demoSearch } from "./demo-search";
import { seedDemoData } from "./demo-seed";
import { createDemoThreadCalls } from "./demo-thread-calls";
import { createDemoTurns } from "./demo-turn";
import { createDemoRestore } from "./demo-restore";
import { createDemoWorktrees } from "./demo-worktree";
import { base64ToBytes, bytesToBase64 } from "../lib/images";
import { summaryOf } from "../store/summary";

export { deriveThreadTitle } from "./demo-engine";

export interface DemoClientOptions {
  /** Delay between scripted steps in ms. */
  stepMs?: number;
  /** Populate two sample projects and threads in every state (default true). */
  seed?: boolean;
  pickFolder?: () => Promise<string | undefined>;
  openExternal?: (url: string) => void;
  openPage?: (page: SessionsPageLink) => void;
  /** Whether the engine sees this client as the computer's own app (default true); a device may
   * not list or take over sessions started elsewhere. */
  desktop?: boolean;
  /** `fail`: `limits.get` is refused, as by an engine that does not answer it yet. */
  limits?: "fail";
  /** The second sample project's folder is not there any more. */
  missingFolder?: boolean;
  /** Every commit call is refused with this sentence (R4h's C2, C4 or C5). */
  commitRefusal?: DemoCommitRefusal;
}

export interface DemoSessionsClient extends SessionsClient {
  /** Stops active scripted turns and clears pending timers. */
  shutdown(): void;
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
  const subscribers = new Set<DemoSubscriber>();

  // The one state object every part of the engine reads and moves (counters, flags, maps).
  const s: DemoState = {
    stepMs,
    desktop,
    epoch,
    seq: 0,
    nextNative: 0,
    nextToken: 0,
    shutDown: false,
    projects,
    threads,
    itemsByThread,
    nextItemSeq,
    messagesById,
    queuedByThread,
    running,
    waitQueue,
    autoTitled,
    modelsCache,
    attachments,
    limitsList,
    subscribers,
    images: new Map(),
    removedAccounts: new Set(),
    focused: null,
  };
  const records = createDemoRecords(s);
  const { cursor, emit, addImage, dropThreadAttachments, appendItem } = records;
  const turns = createDemoTurns(s, records);
  const { signalStop, finishTurn } = turns;
  const worktrees = createDemoWorktrees(s, records);
  const restore = createDemoRestore(s, records);
  const commits = createDemoCommits(s, options.commitRefusal);
  const { threadCall, clearContinuations } = createDemoThreadCalls(
    s,
    records,
    turns,
    worktrees,
  );

  if (options.seed !== false) {
    seedDemoData(s, records, turns);
    worktrees.seed();
    const second = [...projects.values()][1];
    if (options.missingFolder && second) second.missing = true;
  }

  async function call<M extends keyof SessionsMethods>(
    method: M,
    params: SessionsMethods[M]["params"],
  ): Promise<SessionsMethods[M]["result"]> {
    if (s.shutDown) {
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
          capabilities: capabilitiesFor(agent, s.images.get(agent)),
        }));
        return { agents } as SessionsMethods[M]["result"];
      }

      case "accounts.get": {
        const p = params as SessionsMethods["accounts.get"]["params"];
        return {
          accounts: accountsFor(p.agent).filter(
            (account) => !s.removedAccounts.has(account.id),
          ),
        } as SessionsMethods[M]["result"];
      }

      case "models.get": {
        const p = params as SessionsMethods["models.get"]["params"];
        const key = `${p.agent}:${p.accountId ?? ""}`;
        let models = modelsCache.get(key);
        if (!models) {
          models = modelsFor(p.agent, p.accountId);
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

      case "search": {
        const p = params as SessionsMethods["search"]["params"];
        return clone(
          demoSearch(threads.values(), itemsByThread, p),
        ) as SessionsMethods[M]["result"];
      }

      case "changes.get": {
        const p = params as SessionsMethods["changes.get"]["params"];
        const thread = threads.get(p.threadId);
        if (!thread) throw new SessionsError("not-found", "Not found.");
        // git takes a moment, so the panel's loading state can be seen.
        await new Promise((resolve) => setTimeout(resolve, stepMs * 3));
        // The demo's Changes, less what a commit from the thread took out of them.
        return clone(
          commits.changes(threads.get(p.threadId) ?? thread),
        ) as SessionsMethods[M]["result"];
      }

      case "changes.summary": {
        const p = params as SessionsMethods["changes.summary"]["params"];
        const thread = threads.get(p.threadId);
        if (!thread) throw new SessionsError("not-found", "Not found.");
        return summaryOf(
          commits.changes(thread),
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

      // A session's working copy (R4f): desktop only.
      case "worktree.base":
        return (await worktrees.base(
          params as SessionsMethods["worktree.base"]["params"],
        )) as SessionsMethods[M]["result"];

      case "worktree.inspect":
        return (await worktrees.inspect(
          params as SessionsMethods["worktree.inspect"]["params"],
        )) as SessionsMethods[M]["result"];

      case "worktree.remove":
        return (await worktrees.remove(
          params as SessionsMethods["worktree.remove"]["params"],
        )) as SessionsMethods[M]["result"];

      // Undoing turns in a working copy (R4g): desktop only.
      case "restore.preview":
        return (await restore.preview(
          params as SessionsMethods["restore.preview"]["params"],
        )) as SessionsMethods[M]["result"];

      case "restore.apply":
        return (await restore.apply(
          params as SessionsMethods["restore.apply"]["params"],
        )) as SessionsMethods[M]["result"];

      // A local commit from Changes (R4h): desktop only.
      case "commit.preview":
        return (await commits.preview(
          params as SessionsMethods["commit.preview"]["params"],
        )) as SessionsMethods[M]["result"];

      case "commit.stage":
        return (await commits.stage(
          params as SessionsMethods["commit.stage"]["params"],
        )) as SessionsMethods[M]["result"];

      case "commit.apply":
        return (await commits.apply(
          params as SessionsMethods["commit.apply"]["params"],
        )) as SessionsMethods[M]["result"];

      case "thread.create": {
        // Making a working copy takes a moment, so the page's line can be seen.
        const p = params as SessionsMethods["thread.create"]["params"];
        if (p.worktree) {
          await new Promise((resolve) => setTimeout(resolve, stepMs * 8));
        }
        return threadCall(method, params);
      }

      case "limits.get": {
        if (options.limits === "fail") {
          throw new SessionsError("invalid", "Unknown method: limits.get");
        }
        // A refresh answers at once with what is known; the demo reads nothing new, so its
        // stale Antigravity entry stays stale (a `limit` line sends a change instead).
        return { limits: clone(limitsList) } as SessionsMethods[M]["result"];
      }

      default:
        return threadCall(method, params);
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
      if (subscribers.size === 0) s.focused = null;
    };
  }

  function shutdown(): void {
    s.shutDown = true;
    clearContinuations();
    for (const active of [...running.values()]) {
      signalStop(active);
    }
    running.clear();
    subscribers.clear();
  }

  const client: DemoSessionsClient = {
    call,
    async addAttachment(threadId, file) {
      if (s.shutDown) {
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
