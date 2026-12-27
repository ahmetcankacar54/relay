// The demo engine's methods on a thread: create, open, focus, send, stop, resume, remove,
// update, the answers to approvals and questions, and taking a message off the queue.

import type {
  Message,
  SessionsMethods,
  Thread,
  TurnOptions,
} from "../../../shared/sessions";
import {
  WAITING_FULL_ACCESS_REFUSAL,
  WAITING_MESSAGE_CHANGED,
} from "../lib/full-access";
import { WORKTREE_SENTENCES } from "../lib/worktree";
import { accountsFor, capabilitiesFor } from "./demo-agents";
import {
  DEFAULT_OPEN_LIMIT,
  MAX_OPEN_LIMIT,
  MAX_RUNNING,
  MAX_SEND_CHARS,
  clone,
  deriveThreadTitle,
  newId,
  type DemoState,
} from "./demo-engine";
import type { DemoRecords } from "./demo-records";
import { demoOpenPage } from "./demo-search";
import type { DemoTurns } from "./demo-turn";
import type { DemoWorktrees } from "./demo-worktree";
import { SessionsError } from "./types";

// The engine's sentences (engine/commands.rs, engine/continuation.rs).
const COMMANDS_TURN_RUNNING =
  "A turn is running in this session. Stop it to end its commands.";
const NOT_AT_LIMIT =
  "This session did not stop at a usage limit that says when it renews.";
const NOTHING_TO_CONTINUE = "Nothing in this session waits to continue.";
const CONTINUE_FAILED = "This session did not continue when its limit renewed.";

export function createDemoThreadCalls(
  s: DemoState,
  records: DemoRecords,
  turns: DemoTurns,
  worktrees?: DemoWorktrees,
) {
  const {
    projects,
    threads,
    itemsByThread,
    messagesById,
    queuedByThread,
    running,
    waitQueue,
    autoTitled,
    attachments,
  } = s;
  const {
    cursor,
    emit,
    appendItem,
    checkSendAttachments,
    dropThreadAttachments,
    freeMessageAttachments,
    updateItem,
  } = records;
  const { signalStop, activeThreadState, finishTurn, startTurn } = turns;

  /** Threads that continue by themselves: the timer, and the waiting message whose full access
   * the owner confirmed for then. */
  const continuations = new Map<
    string,
    { timer: ReturnType<typeof setTimeout>; fullFor?: string }
  >();

  /** The text of the thread's last message that started, to send again ("Try again"). */
  function lastUserText(threadId: string): string | undefined {
    const items = itemsByThread.get(threadId) ?? [];
    for (let i = items.length - 1; i >= 0; i--) {
      const item = items[i];
      if (item.type === "user-message") return item.text;
    }
    return undefined;
  }

  function scheduleContinuation(
    threadId: string,
    at: number,
    fullFor?: string,
  ): void {
    const known = continuations.get(threadId);
    if (known) clearTimeout(known.timer);
    // A timer's delay is a 32-bit number of ms: a renewal further away is looked at again later.
    const wait = Math.min(Math.max(0, at - Date.now()), 2 ** 31 - 1);
    const timer = setTimeout(() => continueNow(threadId, at), wait);
    continuations.set(threadId, { timer, ...(fullFor ? { fullFor } : {}) });
  }

  /** Takes the thread's continuation away and sends the thread (`emitIt`): the thread as saved,
   * or undefined when it had none. */
  function cancelContinuation(
    threadId: string,
    emitIt = true,
  ): Thread | undefined {
    const known = continuations.get(threadId);
    if (known) clearTimeout(known.timer);
    continuations.delete(threadId);
    const thread = threads.get(threadId);
    if (!thread || thread.continueAt === undefined) return undefined;
    const saved: Thread = { ...thread };
    delete saved.continueAt;
    threads.set(threadId, saved);
    if (emitIt) emit({ op: "thread-upsert", thread: saved });
    return saved;
  }

  /** At the renewal: the next waiting message runs as Continue runs it, or the last message is
   * sent again; what cannot leaves a `continue-failed` notice with the reason. */
  function continueNow(threadId: string, at: number): void {
    const known = continuations.get(threadId);
    if (s.shutDown || !known) return;
    // A turn that started since took it away.
    if (threads.get(threadId)?.continueAt !== at) {
      continuations.delete(threadId);
      return;
    }
    if (at > Date.now()) {
      scheduleContinuation(threadId, at, known.fullFor);
      return;
    }
    const fullFor = known.fullFor;
    cancelContinuation(threadId);
    try {
      runContinuation(threadId, fullFor);
    } catch (error) {
      const thread = threads.get(threadId);
      if (!thread) return;
      const reason = error instanceof Error ? error.message : String(error);
      appendItem(
        threadId,
        thread.turn,
        {
          type: "notice",
          level: "warning",
          code: "continue-failed",
          text: `${CONTINUE_FAILED} ${reason}`,
        },
        "completed",
      );
    }
  }

  /** Continues the thread now: its next waiting message runs as Continue runs it (with full access
   * when the owner confirmed it for that message), or its last message is sent again. Throws the
   * engine's refusal. */
  function runContinuation(threadId: string, fullFor?: string): void {
    const head = queuedByThread.get(threadId)?.[0];
    if (head) {
      threadCall(
        "thread.resume",
        head.options.access === "full" && head.id === fullFor
          ? { id: threadId, full: true, messageId: head.id }
          : { id: threadId },
      );
      return;
    }
    const text = lastUserText(threadId);
    if (!text) throw new SessionsError("invalid", NOTHING_TO_CONTINUE);
    threadCall("thread.send", { id: threadId, clientMsgId: newId(), text });
  }

  /** Clears the continuations' timers (the client shut down). */
  function clearContinuations(): void {
    for (const { timer } of continuations.values()) clearTimeout(timer);
    continuations.clear();
  }

  /** The sub-sessions of a thread: they are archived and removed with it. */
  function subsOf(threadId: string): string[] {
    return [...threads.values()]
      .filter((thread) => thread.parentId === threadId)
      .map((thread) => thread.id);
  }

  function removeOne(threadId: string): void {
    cancelContinuation(threadId, false);
    const active = running.get(threadId);
    if (active) {
      signalStop(active);
      finishTurn(threadId, active.token, { kind: "interrupted" }, true);
    }
    const idx = waitQueue.indexOf(threadId);
    if (idx >= 0) waitQueue.splice(idx, 1);
    threads.delete(threadId);
    itemsByThread.delete(threadId);
    queuedByThread.delete(threadId);
    autoTitled.delete(threadId);
    dropThreadAttachments(threadId);
    emit({ op: "thread-remove", id: threadId });
  }

  /** The thread methods of `call`; anything else is an unknown method. */
  function threadCall<M extends keyof SessionsMethods>(
    method: M,
    params: SessionsMethods[M]["params"],
  ): SessionsMethods[M]["result"] {
    switch (method) {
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
        // The copy is made after every other check, so a refused create leaves nothing.
        if (p.worktree && !worktrees) {
          throw new SessionsError("invalid", WORKTREE_SENTENCES.S7);
        }
        const worktree = p.worktree
          ? worktrees!.make(p.projectId, p.worktree)
          : undefined;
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
          ...(worktree ? { worktree } : {}),
        };
        threads.set(thread.id, thread);
        itemsByThread.set(thread.id, []);
        queuedByThread.set(thread.id, []);
        if (worktree) worktrees?.made(thread.id);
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
        s.focused = p.id;
        return {} as SessionsMethods[M]["result"];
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
        let thread = threads.get(p.id);
        if (!thread) throw new SessionsError("not-found", "Not found.");
        // Its working copy was deleted: no turn of it can run (the engine fails it with S10).
        if (thread.worktree?.removed) {
          throw new SessionsError("invalid", WORKTREE_SENTENCES.S10);
        }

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
        // A later message takes a continuation away.
        thread = cancelContinuation(p.id) ?? thread;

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
        if (!threads.has(p.id)) {
          throw new SessionsError("not-found", "Not found.");
        }
        // Stop takes a continuation away.
        const thread = cancelContinuation(p.id) ?? threads.get(p.id)!;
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
        const head = queue?.[0];
        // Full access is confirmed for one message: the one the page showed, which must still be
        // the first waiting one and still ask for it.
        if (
          p.full === true &&
          p.messageId !== undefined &&
          (head?.id !== p.messageId || head.options.access !== "full")
        ) {
          throw new SessionsError("invalid", WAITING_MESSAGE_CHANGED);
        }
        if (!queue || !head) {
          return {} as SessionsMethods[M]["result"];
        }
        if (
          head.options.access === "full" &&
          (p.full !== true || p.messageId === undefined)
        ) {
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

      case "thread.stopCommands": {
        const p = params as SessionsMethods["thread.stopCommands"]["params"];
        const thread = threads.get(p.id);
        if (!thread) throw new SessionsError("not-found", "Not found.");
        if (running.has(p.id) || waitQueue.includes(p.id)) {
          throw new SessionsError("invalid", COMMANDS_TURN_RUNNING);
        }
        if (thread.backgroundCommands !== undefined) {
          const ended: Thread = { ...thread, updatedAt: Date.now() };
          delete ended.backgroundCommands;
          threads.set(p.id, ended);
          emit({ op: "thread-upsert", thread: ended });
        }
        return {} as SessionsMethods[M]["result"];
      }

      case "thread.continueAt": {
        const p = params as SessionsMethods["thread.continueAt"]["params"];
        const thread = threads.get(p.id);
        if (!thread) throw new SessionsError("not-found", "Not found.");
        const at =
          thread.state === "failed" && thread.error?.class === "usage-limit"
            ? thread.error.resetsAt
            : undefined;
        if (at === undefined) throw new SessionsError("invalid", NOT_AT_LIMIT);
        // What would run then must be allowed now, as for Continue.
        const head = queuedByThread.get(p.id)?.[0];
        if (
          p.full === true &&
          p.messageId !== undefined &&
          (head?.id !== p.messageId || head.options.access !== "full")
        ) {
          throw new SessionsError("invalid", WAITING_MESSAGE_CHANGED);
        }
        if (
          head?.options.access === "full" &&
          (p.full !== true || p.messageId === undefined)
        ) {
          throw new SessionsError("invalid", WAITING_FULL_ACCESS_REFUSAL);
        }
        if (!head && !lastUserText(p.id)) {
          throw new SessionsError("invalid", NOTHING_TO_CONTINUE);
        }
        // A renewal already past continues at once.
        if (at <= Date.now()) {
          runContinuation(p.id, p.full ? p.messageId : undefined);
          return {
            thread: clone(threads.get(p.id)!),
          } as SessionsMethods[M]["result"];
        }
        const scheduled: Thread = { ...thread, continueAt: at };
        threads.set(p.id, scheduled);
        emit({ op: "thread-upsert", thread: scheduled });
        scheduleContinuation(
          p.id,
          at,
          p.full && p.messageId ? p.messageId : undefined,
        );
        return {
          thread: clone(threads.get(p.id)!),
        } as SessionsMethods[M]["result"];
      }

      case "thread.continueCancel": {
        const p = params as SessionsMethods["thread.continueCancel"]["params"];
        if (!threads.has(p.id)) {
          throw new SessionsError("not-found", "Not found.");
        }
        cancelContinuation(p.id);
        return {
          thread: clone(threads.get(p.id)!),
        } as SessionsMethods[M]["result"];
      }

      case "thread.remove": {
        const p = params as SessionsMethods["thread.remove"]["params"];
        if (!threads.has(p.id)) {
          throw new SessionsError("not-found", "Not found.");
        }
        for (const id of [...subsOf(p.id), p.id]) removeOne(id);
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
        if (p.archived !== undefined) {
          for (const id of subsOf(p.id)) {
            const sub: Thread = { ...threads.get(id)!, archived: p.archived };
            threads.set(id, sub);
            emit({ op: "thread-upsert", thread: sub });
          }
        }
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

      default:
        throw new SessionsError(
          "invalid",
          `Unknown method: ${String(method)}.`,
        );
    }
  }

  return { threadCall, clearContinuations };
}
