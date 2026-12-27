// The machine that plays a turn: starting it, the steps it waits between, streaming text into
// an item, stopping, and ending it (the summary, the thread's state, the next queued message).

import type {
  ItemStatus,
  Message,
  MessageState,
  Thread,
} from "../../../shared/sessions";
import {
  MAX_RUNNING,
  deriveThreadTitle,
  type ActiveTurn,
  type DemoState,
  type TurnEnd,
} from "./demo-engine";
import { createDemoDelegation } from "./demo-delegation";
import type { DemoRecords } from "./demo-records";
import { createDemoScript } from "./demo-script";

export function createDemoTurns(s: DemoState, records: DemoRecords) {
  const {
    stepMs,
    threads,
    itemsByThread,
    messagesById,
    queuedByThread,
    running,
    waitQueue,
    autoTitled,
  } = s;
  const { emit, appendItem, updateItem, appendChunk } = records;
  const delegation = createDemoDelegation(s, records, {
    startTurn,
    signalStop,
  });

  function waitStep(active: ActiveTurn): Promise<boolean> {
    if (active.stopped || s.shutDown) return Promise.resolve(true);
    if (stepMs <= 0) return Promise.resolve(false);
    return new Promise((resolve) => {
      const done = (interrupted: boolean) => {
        clearTimeout(timer);
        active.timers.delete(timer);
        active.stopWaiters.delete(onStop);
        resolve(interrupted);
      };
      const onStop = () => done(true);
      const timer = setTimeout(
        () => done(active.stopped || s.shutDown),
        stepMs,
      );
      active.timers.add(timer);
      active.stopWaiters.add(onStop);
    });
  }

  function waitUntilStopped(active: ActiveTurn): Promise<void> {
    if (active.stopped || s.shutDown) return Promise.resolve();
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
      if (active.stopped || s.shutDown) return true;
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

    if (s.shutDown) return;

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
    // Work given by another session is that one's to read.
    const keepsRead =
      s.focused === threadId || delegation.isGiven(active.messageId);
    if (end.kind === "completed") {
      updatedThread.state = "idle";
      updatedThread.unread = !keepsRead || thread.unread;
      delete updatedThread.error;
    } else if (end.kind === "failed") {
      updatedThread.state = "failed";
      updatedThread.unread = !keepsRead || thread.unread;
      updatedThread.error = end.failure;
    } else {
      updatedThread.state = "idle";
      delete updatedThread.error;
    }
    threads.set(threadId, updatedThread);
    emit({ op: "thread-upsert", thread: updatedThread });
    delegation.settle(active, end);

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

  const { runScriptedTurn } = createDemoScript(s, records, {
    waitStep,
    waitUntilStopped,
    streamText,
    finishTurn,
    giveWork: delegation.give,
  });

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
    // The start of any turn takes a continuation away, and the undo of the last restore (R4g).
    delete updatedThread.continueAt;
    delete updatedThread.restore;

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

    s.nextToken += 1;
    const active: ActiveTurn = {
      token: s.nextToken,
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

    const script = delegation.scriptOf(message.id) ?? message.text;
    void Promise.resolve().then(() => runScriptedTurn(active, script));
    return message;
  }

  return {
    waitStep,
    waitUntilStopped,
    signalStop,
    activeThreadState,
    streamText,
    finishTurn,
    startTurn,
  };
}

export type DemoTurns = ReturnType<typeof createDemoTurns>;
