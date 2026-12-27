// Work the demo's agents give each other: a message with the word "delegate" makes the turn give a
// piece of work to another agent, which does it in a sub-session. The lines after the first are
// what that one plays (`demo-script.ts`); without any it takes a few steps of its own.

import type { Agent, Message, Thread } from "../../../shared/sessions";
import { isActiveThreadState } from "../lib/threads";
import { DEMO_CLAUDE_ACCOUNTS, DEMO_MODEL } from "./demo-agents";
import {
  deriveThreadTitle,
  newId,
  type ActiveTurn,
  type DemoState,
  type TurnEnd,
} from "./demo-engine";
import type { DemoRecords } from "./demo-records";

/** Who does the work an agent gives out here. */
const GIVEN_TO: Record<Agent, Agent> = {
  claude: "codex",
  codex: "claude",
  antigravity: "codex",
};

const WORD = /\bdelegate\b:?\s*/i;

const STEPS = [
  "think The brief names the files. Reading them first.",
  "run npm test",
  "edit src/cart/CartSummary.tsx",
  "say **Done.** `CartSummary.tsx` holds the summary now, and its 12 tests pass.",
].join("\n");

/** Whether a message to `thread` gives work: one with the word, but not to a sub-session. */
export function givesWork(thread: Thread, text: string): boolean {
  return thread.parentId === undefined && WORD.test(text);
}

export interface GivenWork {
  agent: Agent;
  /** The work ended, or never will go on: how. */
  ended: Promise<TurnEnd["kind"]>;
  stop(): void;
}

export function createDemoDelegation(
  s: DemoState,
  records: DemoRecords,
  turns: {
    startTurn(thread: Thread, message: Message): Message;
    signalStop(active: ActiveTurn): void;
  },
) {
  const { threads, itemsByThread, messagesById, queuedByThread, running } = s;
  const { emit, appendItem, updateItem } = records;
  /** Work given and not ended, by the id of the message that carries it. */
  const given = new Map<
    string,
    {
      parentId: string;
      itemId: string;
      script: string;
      end: (kind: TurnEnd["kind"]) => void;
    }
  >();

  /** The last sub-session of that agent that is free: it remembers its earlier work. */
  function freeSub(parentId: string, agent: Agent): Thread | undefined {
    return [...threads.values()]
      .filter(
        (thread) =>
          thread.parentId === parentId &&
          thread.agent === agent &&
          !isActiveThreadState(thread.state),
      )
      .sort((a, b) => b.updatedAt - a.updatedAt)[0];
  }

  function makeSub(parent: Thread, agent: Agent, title: string): Thread {
    const now = Date.now();
    const account = agent === "claude" ? DEMO_CLAUDE_ACCOUNTS[0] : undefined;
    const thread: Thread = {
      id: newId(),
      projectId: parent.projectId,
      agent,
      ...(account ? { accountId: account.id, accountName: account.name } : {}),
      title,
      model: DEMO_MODEL[agent],
      ...(agent === "antigravity" ? {} : { effort: "high" }),
      // Never full access, nor a mode only the giver's agent has.
      access:
        parent.access === "full"
          ? "auto"
          : parent.access === "refuse"
            ? "read"
            : parent.access,
      state: "idle",
      unread: false,
      pinned: false,
      archived: false,
      turn: 0,
      createdAt: now,
      updatedAt: now,
      parentId: parent.id,
    };
    threads.set(thread.id, thread);
    itemsByThread.set(thread.id, []);
    queuedByThread.set(thread.id, []);
    emit({ op: "thread-upsert", thread });
    return thread;
  }

  /** Gives the work `text` asks for, out of turn `turn` of `parent`. The sub-session starts at once,
   * whatever else runs: the turn that waits for it holds a place of its own. */
  function give(parent: Thread, turn: number, text: string): GivenWork {
    const agent = GIVEN_TO[parent.agent];
    const [first, ...rest] = text.trim().split(/\r?\n/);
    const about = first.replace(WORD, "").trim();
    const task = about.charAt(0).toUpperCase() + about.slice(1);
    const title = deriveThreadTitle(task) || "Check the last change";
    const known = freeSub(parent.id, agent);
    const child = known ?? makeSub(parent, agent, title);
    const item = appendItem(
      parent.id,
      turn,
      {
        type: "delegation",
        childId: child.id,
        agent,
        title,
        task: task || title,
        continued: known !== undefined,
        ...(child.model ? { model: child.model } : {}),
        ...(child.effort ? { effort: child.effort } : {}),
        truncated: false,
      },
      "in-progress",
    );
    const message: Message = {
      id: newId(),
      threadId: child.id,
      text: task || title,
      attachments: [],
      options: {
        ...(child.model ? { model: child.model } : {}),
        ...(child.effort ? { effort: child.effort } : {}),
        access: child.access,
      },
      state: "queued",
      createdAt: Date.now(),
    };
    messagesById.set(message.id, message);
    const ended = new Promise<TurnEnd["kind"]>((end) => {
      given.set(message.id, {
        parentId: parent.id,
        itemId: item.id,
        script: rest.join("\n").trim() || STEPS,
        end,
      });
    });
    turns.startTurn(child, message);
    return {
      agent,
      ended,
      stop() {
        const active = running.get(child.id);
        if (active?.messageId === message.id) turns.signalStop(active);
      },
    };
  }

  /** The turn that carried `messageId` ended: when it was given work, the item of the thread that
   * gave it ends as it did, with the sub-session's last message or why it failed. */
  function settle(active: ActiveTurn, end: TurnEnd): void {
    const work = given.get(active.messageId);
    if (!work) return;
    given.delete(active.messageId);
    const said = [...(itemsByThread.get(active.threadId) ?? [])]
      .reverse()
      .find(
        (item) =>
          item.turn === active.turn &&
          item.type === "assistant-message" &&
          item.text !== "",
      );
    const answer =
      end.kind === "failed"
        ? end.failure.text
        : end.kind === "completed" && said?.type === "assistant-message"
          ? said.text
          : undefined;
    updateItem(work.parentId, work.itemId, (prev) => ({
      ...prev,
      status: end.kind === "interrupted" ? "cancelled" : end.kind,
      ...(answer !== undefined ? { answer } : {}),
    }));
    work.end(end.kind);
  }

  return {
    give,
    settle,
    /** What the sub-session plays for the work that `messageId` carries. */
    scriptOf: (messageId: string) => given.get(messageId)?.script,
    /** Whether a thread's turn does given work: its end is the giver's to read. */
    isGiven: (messageId: string) => given.has(messageId),
  };
}

export type DemoDelegation = ReturnType<typeof createDemoDelegation>;
