import assert from "node:assert/strict";
import test from "node:test";
import { act, createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import type {
  AgentInfo,
  Failure,
  FileDiff,
  Item,
  Message,
  Op,
  Project,
  SessionsMethods,
  Thread,
} from "../shared/sessions";
import { I18nContext } from "../src/data/i18n";
import { formatClock } from "../src/lib/time";
import {
  createDemoClient,
  deriveThreadTitle,
} from "../src/sessions/client/demo";
import {
  SessionsError,
  type Batch,
  type SessionsClient,
} from "../src/sessions/client/types";
import { SessionsProvider, createSessionsStore } from "../src/sessions/store";
import {
  APPROVAL_CLICK_GUARD_MS,
  ApprovalCard,
} from "../src/sessions/view/ApprovalCard";
import { ThreadView } from "../src/sessions/view/ThreadView";
import { fakeDom, find, readableText, textOf, type Fake } from "./fake-dom";
import { i18nValue } from "./i18n";

const NOW = Date.parse("2026-12-08T14:30:00Z");

const attr = (node: Fake | undefined, name: string) =>
  (node?.attributes as Map<string, string> | undefined)?.get(name);

const collect = (node: Fake, out: Fake[] = []): Fake[] => {
  out.push(node);
  for (const child of node.childNodes) collect(child, out);
  return out;
};

function makeProject(id: string, name = id): Project {
  return {
    id,
    path: `/tmp/${name}`,
    name,
    phone: false,
    createdAt: NOW - 86_400_000,
  };
}

function makeThread(
  id: string,
  projectId: string,
  overrides: Partial<Thread> = {},
): Thread {
  return {
    id,
    projectId,
    agent: "claude",
    title: id,
    access: "ask",
    state: "idle",
    unread: false,
    pinned: false,
    archived: false,
    turn: 1,
    createdAt: NOW - 3_600_000,
    updatedAt: NOW - 60_000,
    ...overrides,
  };
}

function makeAgent(agent: AgentInfo["agent"], accounts = false): AgentInfo {
  return {
    agent,
    available: true,
    capabilities: {
      agent,
      access: [
        { mode: "read", by: "plan-mode" },
        { mode: "ask", by: "prompts" },
        { mode: "edit", by: "prompts" },
      ],
      images: false,
      imageMaxBytes: 0,
      questions: true,
      interrupt: true,
      steer: false,
      resume: true,
      import: false,
      accounts,
    },
  };
}

function makeApproval(
  id: string,
  threadId: string,
  seq: number,
  overrides: Partial<Extract<Item, { type: "approval" }>> = {},
): Extract<Item, { type: "approval" }> {
  return {
    id,
    threadId,
    seq,
    turn: 1,
    status: "in-progress",
    type: "approval",
    tool: "bash",
    detail: `echo step-${seq}`,
    diffs: [],
    options: [
      { id: "allow-once", choice: "allow-once" },
      { id: "allow-session", choice: "allow-session" },
      { id: "deny", choice: "deny" },
    ],
    createdAt: NOW + seq * 1000,
    updatedAt: NOW + seq * 1000,
    ...overrides,
  };
}

function makeQuestion(
  id: string,
  threadId: string,
  seq: number,
  overrides: Partial<Extract<Item, { type: "question" }>> = {},
): Extract<Item, { type: "question" }> {
  return {
    id,
    threadId,
    seq,
    turn: 1,
    status: "in-progress",
    type: "question",
    prompt: "Which target should I build?",
    choices: ["Debug", "Release"],
    createdAt: NOW + seq * 1000,
    updatedAt: NOW + seq * 1000,
    ...overrides,
  };
}

function makeQueuedMessage(
  id: string,
  threadId: string,
  text: string,
): Message {
  return {
    id,
    threadId,
    text,
    attachments: [],
    options: { access: "edit" },
    state: "queued",
    createdAt: NOW,
  };
}

function makeScriptedClient(config: {
  projects?: Project[];
  threads?: Thread[];
  itemsByThread?: Record<string, Item[]>;
  queuedByThread?: Record<string, Message[]>;
  openPage?: (page: "hesaplar") => void;
  onApprovalAnswer?: (
    params: SessionsMethods["approval.answer"]["params"],
  ) => Promise<void> | void;
  onQuestionAnswer?: (
    params: SessionsMethods["question.answer"]["params"],
  ) => Promise<void> | void;
  onResume?: (
    params: SessionsMethods["thread.resume"]["params"],
  ) => Promise<void> | void;
  onQueueRemove?: (
    params: SessionsMethods["queue.remove"]["params"],
  ) => Promise<void> | void;
}) {
  let seq = 1;
  const listeners = new Set<(batch: Batch) => void>();
  const projects = config.projects ?? [makeProject("p1", "relay")];
  const threads = new Map((config.threads ?? []).map((t) => [t.id, { ...t }]));
  const itemsByThread = new Map<string, Item[]>(
    Object.entries(config.itemsByThread ?? {}).map(([k, v]) => [k, [...v]]),
  );
  const queuedByThread = new Map<string, Message[]>(
    Object.entries(config.queuedByThread ?? {}).map(([k, v]) => [k, [...v]]),
  );

  const approvalCalls: Array<SessionsMethods["approval.answer"]["params"]> = [];
  const questionCalls: Array<SessionsMethods["question.answer"]["params"]> = [];
  const sendCalls: Array<SessionsMethods["thread.send"]["params"]> = [];
  const resumeCalls: Array<SessionsMethods["thread.resume"]["params"]> = [];
  const queueRemoveCalls: Array<SessionsMethods["queue.remove"]["params"]> = [];

  const emit = (op: Op) => {
    seq += 1;
    for (const listener of [...listeners]) {
      listener([{ epoch: "e1", seq, prev: seq - 1, ...op }]);
    }
  };

  const client: SessionsClient = {
    async call<M extends keyof SessionsMethods>(
      method: M,
      params: SessionsMethods[M]["params"],
    ): Promise<SessionsMethods[M]["result"]> {
      switch (method) {
        case "state.get":
          return {
            projects,
            threads: [...threads.values()],
            cursor: { epoch: "e1", seq },
          } as SessionsMethods[M]["result"];

        case "agents.get":
          return {
            agents: [
              makeAgent("claude", true),
              makeAgent("codex", false),
              makeAgent("antigravity", false),
            ],
          } as SessionsMethods[M]["result"];

        case "accounts.get":
          return {
            accounts: [{ id: "acc-1", name: "Personal" }],
          } as SessionsMethods[M]["result"];

        case "models.get":
          return {
            models: [
              {
                id: "fake-pro",
                name: "Fake Pro",
                efforts: [],
                isDefault: true,
                variants: [],
              },
            ],
          } as SessionsMethods[M]["result"];

        case "thread.open": {
          const p = params as SessionsMethods["thread.open"]["params"];
          const thread = threads.get(p.id);
          if (!thread) throw new SessionsError("not-found", "Not found.");
          return {
            thread,
            items: [...(itemsByThread.get(p.id) ?? [])],
            queued: [...(queuedByThread.get(p.id) ?? [])],
            more: false,
            cursor: { epoch: "e1", seq },
          } as SessionsMethods[M]["result"];
        }

        case "approval.answer": {
          const p = params as SessionsMethods["approval.answer"]["params"];
          approvalCalls.push(p);
          await config.onApprovalAnswer?.(p);
          return {} as SessionsMethods[M]["result"];
        }

        case "question.answer": {
          const p = params as SessionsMethods["question.answer"]["params"];
          questionCalls.push(p);
          await config.onQuestionAnswer?.(p);
          return {} as SessionsMethods[M]["result"];
        }

        case "thread.send": {
          const p = params as SessionsMethods["thread.send"]["params"];
          sendCalls.push(p);
          return {
            queued: false,
            message: {
              id: p.clientMsgId,
              threadId: p.id,
              text: p.text,
              attachments: p.attachments ?? [],
              options: p.options ?? { access: "edit" },
              state: "started",
              createdAt: NOW,
            },
          } as SessionsMethods[M]["result"];
        }

        case "thread.resume": {
          const p = params as SessionsMethods["thread.resume"]["params"];
          resumeCalls.push(p);
          await config.onResume?.(p);
          return {} as SessionsMethods[M]["result"];
        }

        case "queue.remove": {
          const p = params as SessionsMethods["queue.remove"]["params"];
          queueRemoveCalls.push(p);
          await config.onQueueRemove?.(p);
          const list = queuedByThread.get(p.threadId) ?? [];
          queuedByThread.set(
            p.threadId,
            list.filter((m) => m.id !== p.messageId),
          );
          return {} as SessionsMethods[M]["result"];
        }

        default:
          return {} as SessionsMethods[M]["result"];
      }
    },
    addAttachment: () => Promise.reject(new Error("No images in this test.")),
    subscribe(listener) {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    ...(config.openPage ? { openPage: config.openPage } : {}),
  };

  return {
    client,
    approvalCalls,
    questionCalls,
    sendCalls,
    resumeCalls,
    queueRemoveCalls,
    pushItem(item: Item) {
      const list = itemsByThread.get(item.threadId) ?? [];
      const idx = list.findIndex((existing) => existing.id === item.id);
      if (idx >= 0) list[idx] = item;
      else list.push(item);
      itemsByThread.set(item.threadId, list);
      emit({ op: "item-upsert", item });
    },
    pushThread(thread: Thread) {
      threads.set(thread.id, thread);
      emit({ op: "thread-upsert", thread });
    },
  };
}

async function mountThreadView(
  store: ReturnType<typeof createSessionsStore>,
  locale: "en" | "tr" = "en",
) {
  const dom = fakeDom();
  dom.install();
  readableText();
  const { createRoot } = await import("react-dom/client");
  const root = createRoot(dom.container as unknown as Element);
  await act(async () => {
    root.render(
      createElement(
        I18nContext.Provider,
        { value: i18nValue(locale) },
        createElement(SessionsProvider, { store }, createElement(ThreadView)),
      ),
    );
  });
  const container = dom.container as unknown as Fake;
  return {
    dom,
    container,
    async unmount() {
      await act(async () => root.unmount());
      dom.uninstall();
    },
  };
}

test("approval card shows only offered options, keeps the whole action verbatim, swaps primary button, and sends one answer while staying disabled until the item returns", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"], now: NOW });
  const p = makeProject("p1", "relay");
  const longCommand = [
    "sqlite3 /Users/owner/Library/Application Support/Relay/sessions.db \\",
    "  'UPDATE migrations SET applied = 1 WHERE version = \"004_very_long_migration_name_that_must_never_be_truncated\";'",
    "echo finished-full-action-check",
  ].join("\n");

  const thread = makeThread("t1", p.id, { state: "waiting-approval" });
  const approval = makeApproval("ap1", "t1", 1, {
    tool: "mcp__db__run_sql",
    detail: longCommand,
    // Deliberately omit "allow-session" to verify only offered options are shown.
    options: [
      { id: "o1", choice: "allow-once" },
      { id: "o2", choice: "deny" },
    ],
  });

  const script = makeScriptedClient({
    projects: [p],
    threads: [thread],
    itemsByThread: { t1: [approval] },
  });
  const store = createSessionsStore(script.client);
  await store.start();
  await store.openThread("t1");
  const view = await mountThreadView(store);

  try {
    const bar = find(
      view.container,
      (n) => attr(n, "data-slot") === "approval-bar",
    )!;
    const timeline = find(
      view.container,
      (n) => attr(n, "data-slot") === "timeline-scroller",
    )!;
    assert.ok(bar, "waiting approval bar rendered above composer");

    // Whole tool name and full action text shown verbatim in a scrollable monospace block.
    const barTool = find(bar, (n) => attr(n, "data-slot") === "approval-tool");
    const barDetail = find(
      bar,
      (n) => attr(n, "data-slot") === "approval-detail",
    );
    assert.equal(textOf(barTool), "mcp__db__run_sql");
    assert.equal(textOf(barDetail), longCommand);
    assert.match(attr(barDetail, "class") ?? "", /max-h-\[240px\]/);
    assert.match(attr(barDetail, "class") ?? "", /overflow-auto/);
    assert.match(attr(barDetail, "class") ?? "", /font-mono/);

    // Only offered options appear (no "Allow for this session").
    const barButtons = collect(bar).filter(
      (n) => attr(n, "data-slot") === "approval-option",
    );
    assert.deepEqual(
      barButtons.map((b) => textOf(b)),
      ["Allow once", "Deny"],
    );
    assert.doesNotMatch(textOf(view.container), /Allow for this session/);

    // While waiting: Allow once in the bar is the page's single primary button, Send is outline.
    const allowBtn = barButtons[0];
    const denyBtn = barButtons[1];
    const sendBtn = find(
      view.container,
      (n) => attr(n, "data-slot") === "composer-send",
    );
    assert.equal(attr(allowBtn, "data-variant"), "default");
    assert.equal(attr(denyBtn, "data-variant"), "outline");
    assert.equal(attr(sendBtn, "data-variant"), "outline");

    // Timeline copy also renders, without a competing primary orange button.
    const timelineAllow = find(
      timeline,
      (n) =>
        attr(n, "data-slot") === "approval-option" &&
        attr(n, "data-choice") === "allow-once",
    );
    assert.ok(timelineAllow);
    assert.equal(attr(timelineAllow, "data-variant"), "outline");

    // Advance past 400 ms guard.
    await act(async () => {
      t.mock.timers.tick(APPROVAL_CLICK_GUARD_MS);
    });

    // Two clicks in a row send only ONE answer, and buttons remain disabled even after
    // `approval.answer` resolves until the engine pushes the updated item.
    await act(async () => {
      view.dom.dispatch(allowBtn, "click", { detail: 1 });
      view.dom.dispatch(allowBtn, "click", { detail: 1 });
    });
    assert.equal(script.approvalCalls.length, 1);
    assert.deepEqual(script.approvalCalls[0], {
      threadId: "t1",
      itemId: "ap1",
      choice: "allow-once",
    });

    // Buttons stay disabled on BOTH bar and timeline until item comes back!
    const lockedBarButtons = collect(
      find(view.container, (n) => attr(n, "data-slot") === "approval-bar")!,
    ).filter((n) => attr(n, "data-slot") === "approval-option");
    assert.ok(lockedBarButtons.every((b) => attr(b, "disabled") === ""));
    assert.equal(attr(timelineAllow, "disabled"), "");

    // Another click while still waiting for item-upsert does nothing.
    await act(async () => {
      view.dom.dispatch(lockedBarButtons[0], "click", { detail: 1 });
    });
    assert.equal(script.approvalCalls.length, 1);

    // Item returns as completed -> bar closes, Send returns to primary, timeline shows "Allowed once".
    await act(async () => {
      script.pushItem({
        ...approval,
        status: "completed",
        decision: "allow-once",
      });
      script.pushThread({ ...thread, state: "idle" });
    });
    assert.equal(
      find(view.container, (n) => attr(n, "data-slot") === "approval-bar"),
      undefined,
    );
    assert.equal(
      attr(
        find(view.container, (n) => attr(n, "data-slot") === "composer-send"),
        "data-variant",
      ),
      "default",
    );
    assert.match(
      textOf(
        find(view.container, (n) => attr(n, "data-slot") === "approval-result"),
      ),
      /Allowed once/,
    );
  } finally {
    await view.unmount();
    store.dispose();
  }
});

test("a click in the first 400 ms does nothing, and the guard resets for the next waiting approval", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"], now: NOW });
  const p = makeProject("p1", "relay");
  const thread = makeThread("t1", p.id, { state: "waiting-approval" });
  const ap1 = makeApproval("ap1", "t1", 1, { tool: "bash", detail: "cmd 1" });
  const ap2 = makeApproval("ap2", "t1", 2, { tool: "edit", detail: "cmd 2" });

  const script = makeScriptedClient({
    projects: [p],
    threads: [thread],
    itemsByThread: { t1: [ap1, ap2] },
  });
  const store = createSessionsStore(script.client);
  await store.start();
  await store.openThread("t1");
  const view = await mountThreadView(store);

  try {
    const barAllow = () =>
      find(
        find(view.container, (n) => attr(n, "data-slot") === "approval-bar")!,
        (n) =>
          attr(n, "data-slot") === "approval-option" &&
          attr(n, "data-choice") === "allow-once",
      )!;

    // Immediate click at 0 ms does nothing.
    await act(async () => {
      view.dom.dispatch(barAllow(), "click", { detail: 1 });
    });
    assert.equal(script.approvalCalls.length, 0);

    // Click at 399 ms still does nothing.
    await act(async () => {
      t.mock.timers.tick(399);
    });
    await act(async () => {
      view.dom.dispatch(barAllow(), "click", { detail: 1 });
    });
    assert.equal(script.approvalCalls.length, 0);

    // At 400 ms, click is accepted for ap1.
    await act(async () => {
      t.mock.timers.tick(1);
    });
    await act(async () => {
      view.dom.dispatch(barAllow(), "click", { detail: 1 });
    });
    assert.equal(script.approvalCalls.length, 1);
    assert.equal(script.approvalCalls[0].itemId, "ap1");

    // ap1 completes -> ap2 enters the bar with a fresh 400 ms guard!
    await act(async () => {
      script.pushItem({ ...ap1, status: "completed", decision: "allow-once" });
    });
    const barCard = find(
      view.container,
      (n) => attr(n, "data-slot") === "approval-bar-card",
    );
    assert.equal(attr(barCard, "data-item-id"), "ap2");

    // Clicking ap2 immediately after it enters the bar does nothing.
    await act(async () => {
      view.dom.dispatch(barAllow(), "click", { detail: 1 });
    });
    assert.equal(script.approvalCalls.length, 1);

    // After 400 ms, ap2 accepts the click.
    await act(async () => {
      t.mock.timers.tick(APPROVAL_CLICK_GUARD_MS);
    });
    await act(async () => {
      view.dom.dispatch(barAllow(), "click", { detail: 1 });
    });
    assert.equal(script.approvalCalls.length, 2);
    assert.equal(script.approvalCalls[1].itemId, "ap2");
  } finally {
    await view.unmount();
    store.dispose();
  }
});

test("the oldest of several waiting approvals is in the bar with '1 of 3', outside the scrolling timeline", async () => {
  const p = makeProject("p1", "relay");
  const thread = makeThread("t1", p.id, { state: "waiting-approval" });
  const ap1 = makeApproval("ap1", "t1", 1, { tool: "bash", detail: "first" });
  const ap2 = makeApproval("ap2", "t1", 2, { tool: "edit", detail: "second" });
  const ap3 = makeApproval("ap3", "t1", 3, { tool: "fetch", detail: "third" });

  const script = makeScriptedClient({
    projects: [p],
    threads: [thread],
    itemsByThread: { t1: [ap1, ap2, ap3] },
  });
  const store = createSessionsStore(script.client);
  await store.start();
  await store.openThread("t1");
  const view = await mountThreadView(store);

  try {
    const scroller = find(
      view.container,
      (n) => attr(n, "data-slot") === "timeline-scroller",
    )!;
    const dock = find(
      view.container,
      (n) => attr(n, "data-slot") === "composer-dock",
    )!;
    const bar = find(dock, (n) => attr(n, "data-slot") === "approval-bar")!;

    // Bar is in the non-scrolling dock (never inside timeline-scroller).
    assert.equal(
      find(scroller, (n) => attr(n, "data-slot") === "approval-bar"),
      undefined,
    );
    assert.equal(
      attr(
        find(bar, (n) => attr(n, "data-slot") === "approval-bar-card"),
        "data-item-id",
      ),
      "ap1",
    );
    assert.equal(
      textOf(find(bar, (n) => attr(n, "data-slot") === "approval-counter")),
      "1 of 3",
    );
    assert.equal(
      textOf(find(bar, (n) => attr(n, "data-slot") === "approval-detail")),
      "first",
    );

    // New timeline items arriving do not replace the bar's oldest approval.
    await act(async () => {
      script.pushItem({
        id: "msg-new",
        threadId: "t1",
        seq: 4,
        turn: 1,
        status: "completed",
        type: "assistant-message",
        text: "Streaming update while waiting.",
        truncated: false,
        createdAt: NOW + 5000,
        updatedAt: NOW + 5000,
      });
    });
    assert.equal(
      attr(
        find(
          view.container,
          (n) => attr(n, "data-slot") === "approval-bar-card",
        ),
        "data-item-id",
      ),
      "ap1",
    );

    // Completing ap1 advances the bar to ap2 with "1 of 2".
    await act(async () => {
      script.pushItem({ ...ap1, status: "completed", decision: "allow-once" });
    });
    const updatedBar = find(
      view.container,
      (n) => attr(n, "data-slot") === "approval-bar",
    )!;
    assert.equal(
      attr(
        find(updatedBar, (n) => attr(n, "data-slot") === "approval-bar-card"),
        "data-item-id",
      ),
      "ap2",
    );
    assert.equal(
      textOf(
        find(updatedBar, (n) => attr(n, "data-slot") === "approval-counter"),
      ),
      "1 of 2",
    );
  } finally {
    await view.unmount();
    store.dispose();
  }
});

test("approval states after allow-once, allow-session, deny, cancel, and failed answer", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"], now: NOW });
  const p = makeProject("p1", "relay");
  const thread = makeThread("t1", p.id, { state: "idle" });
  const items: Item[] = [
    makeApproval("ap-once", "t1", 1, {
      status: "completed",
      decision: "allow-once",
    }),
    makeApproval("ap-session", "t1", 2, {
      status: "completed",
      decision: "allow-session",
    }),
    makeApproval("ap-deny", "t1", 3, {
      status: "completed",
      decision: "deny",
    }),
    makeApproval("ap-cancel", "t1", 4, {
      status: "cancelled",
    }),
  ];

  const script = makeScriptedClient({
    projects: [p],
    threads: [thread],
    itemsByThread: { t1: items },
  });
  const store = createSessionsStore(script.client);
  await store.start();
  await store.openThread("t1");
  try {
    const htmlEn = renderToStaticMarkup(
      createElement(
        I18nContext.Provider,
        { value: i18nValue("en") },
        createElement(SessionsProvider, { store }, createElement(ThreadView)),
      ),
    );
    assert.match(htmlEn, /Allowed once/);
    assert.match(htmlEn, /Allowed for this session/);
    assert.match(htmlEn, /Denied/);
    assert.match(htmlEn, /No longer needed/);

    const htmlTr = renderToStaticMarkup(
      createElement(
        I18nContext.Provider,
        { value: i18nValue("tr") },
        createElement(SessionsProvider, { store }, createElement(ThreadView)),
      ),
    );
    assert.match(htmlTr, /Bir kez izin verildi/);
    assert.match(htmlTr, /Bu oturumda izin verildi/);
    assert.match(htmlTr, /Reddedildi/);
    assert.match(htmlTr, /Artık gerekmiyor/);
  } finally {
    store.dispose();
  }

  // Failed answer (e.g. turn ended meanwhile): shows quiet line under card and takes state from item.
  const waitingThread = makeThread("t2", p.id, { state: "waiting-approval" });
  const apRace = makeApproval("ap-race", "t2", 1);
  const failScript = makeScriptedClient({
    projects: [p],
    threads: [waitingThread],
    itemsByThread: { t2: [apRace] },
    onApprovalAnswer: () => {
      failScript.pushItem({ ...apRace, status: "cancelled" });
      failScript.pushThread({ ...waitingThread, state: "idle" });
      throw new SessionsError(
        "invalid",
        "That item is not waiting for an answer.",
      );
    },
  });
  const failStore = createSessionsStore(failScript.client);
  await failStore.start();
  await failStore.openThread("t2");
  const view = await mountThreadView(failStore);
  try {
    await act(async () => {
      t.mock.timers.tick(APPROVAL_CLICK_GUARD_MS);
    });
    const allowBtn = find(
      find(view.container, (n) => attr(n, "data-slot") === "approval-bar")!,
      (n) =>
        attr(n, "data-slot") === "approval-option" &&
        attr(n, "data-choice") === "allow-once",
    )!;
    await act(async () => {
      view.dom.dispatch(allowBtn, "click", { detail: 1 });
      await Promise.resolve();
    });

    const card = find(
      view.container,
      (n) =>
        attr(n, "data-slot") === "approval-card" &&
        attr(n, "data-item-id") === "ap-race",
    )!;
    assert.match(
      textOf(find(card, (n) => attr(n, "data-slot") === "approval-result")),
      /No longer needed/,
    );
    assert.match(
      textOf(find(card, (n) => attr(n, "data-slot") === "approval-error")),
      /Could not send your answer/,
    );
  } finally {
    await view.unmount();
    failStore.dispose();
  }
});

test("question card renders choices and free-text field in timeline and bar, sends answer, and shows answered state", async () => {
  const p = makeProject("p1", "relay");
  const tChoices = makeThread("t-q1", p.id, { state: "waiting-input" });
  const qChoices = makeQuestion("q1", "t-q1", 1, {
    prompt: "Which cache backend?",
    choices: ["SQLite", "In-memory"],
  });

  const tFree = makeThread("t-q2", p.id, { state: "waiting-input" });
  const qFree = makeQuestion("q2", "t-q2", 1, {
    prompt: "Name the output directory:",
    choices: [],
  });

  const script = makeScriptedClient({
    projects: [p],
    threads: [tChoices, tFree],
    itemsByThread: {
      "t-q1": [qChoices],
      "t-q2": [qFree],
    },
  });
  const store = createSessionsStore(script.client);
  await store.start();
  await store.openThread("t-q1");
  const view = await mountThreadView(store);

  try {
    // 1. Question with choices appears in BOTH timeline and bar above composer.
    const bar = find(
      view.container,
      (n) => attr(n, "data-slot") === "question-bar",
    )!;
    assert.ok(bar, "question bar rendered above composer");
    assert.match(textOf(bar), /Which cache backend\?/);
    const choiceBtns = collect(bar).filter(
      (n) => attr(n, "data-slot") === "question-choice",
    );
    assert.deepEqual(
      choiceBtns.map((b) => textOf(b)),
      ["SQLite", "In-memory"],
    );

    await act(async () => {
      view.dom.dispatch(choiceBtns[0], "click", { detail: 1 });
      view.dom.dispatch(choiceBtns[1], "click", { detail: 1 });
    });
    assert.deepEqual(script.questionCalls, [
      { threadId: "t-q1", itemId: "q1", answer: "SQLite" },
    ]);

    // Item returns answered -> bar closes and timeline shows the chosen answer.
    await act(async () => {
      script.pushItem({ ...qChoices, status: "completed", answer: "SQLite" });
      script.pushThread({ ...tChoices, state: "idle" });
    });
    assert.equal(
      find(view.container, (n) => attr(n, "data-slot") === "question-bar"),
      undefined,
    );
    assert.match(
      textOf(
        find(view.container, (n) => attr(n, "data-slot") === "question-answer"),
      ),
      /SQLite/,
    );

    // 2. Question without choices renders a one-line input + Send button in the bar.
    await act(async () => {
      await store.openThread("t-q2");
    });
    const freeBar = find(
      view.container,
      (n) => attr(n, "data-slot") === "question-bar",
    )!;
    const input = find(
      freeBar,
      (n) => attr(n, "data-slot") === "question-input",
    )!;
    const sendBtn = find(
      freeBar,
      (n) => attr(n, "data-slot") === "question-send",
    )!;
    assert.ok(input, "free-text input rendered");
    assert.equal(attr(sendBtn, "disabled"), "");

    await act(async () => {
      Object.assign(input, { value: "dist/reports" });
      view.dom.dispatch(input, "input");
    });
    assert.equal(attr(sendBtn, "disabled"), undefined);

    const form = find(
      freeBar,
      (n) => attr(n, "data-slot") === "question-form",
    )!;
    await act(async () => {
      view.dom.dispatch(form, "submit");
    });
    assert.deepEqual(script.questionCalls[1], {
      threadId: "t-q2",
      itemId: "q2",
      answer: "dist/reports",
    });

    await act(async () => {
      script.pushItem({
        ...qFree,
        status: "completed",
        answer: "dist/reports",
      });
      script.pushThread({ ...tFree, state: "idle" });
    });
    assert.match(
      textOf(
        find(view.container, (n) => attr(n, "data-slot") === "question-answer"),
      ),
      /dist\/reports/,
    );
  } finally {
    await view.unmount();
    store.dispose();
  }
});

test("every failure class shows its banner and exact action, and clears when the next turn starts", async () => {
  const p = makeProject("p1", "relay");
  // A renewal still ahead, within the day: the time alone (one that has passed is not said).
  const resetsAt = Date.now() + 2 * 3_600_000;
  const expectedClock = formatClock(resetsAt, "en");
  const openedPages: string[] = [];

  const cases: Array<{
    name: string;
    error: Failure;
    withOpenPage?: boolean;
    expectText: RegExp;
    expectActionSlot?: string;
    expectActionLabel?: string;
  }> = [
    {
      name: "signed-out with openPage",
      error: { class: "signed-out", text: "raw signed out" },
      withOpenPage: true,
      expectText: /This account is signed out\./,
      expectActionSlot: "failure-action-accounts",
      expectActionLabel: "Open Accounts",
    },
    {
      name: "signed-out without openPage",
      error: { class: "signed-out", text: "raw signed out" },
      withOpenPage: false,
      expectText: /This account is signed out\./,
    },
    {
      name: "usage-limit with resetsAt",
      error: { class: "usage-limit", text: "raw limit", resetsAt },
      expectText: new RegExp(
        `Usage limit reached\\. · Renews at ${expectedClock.replace(":", "\\:")}`,
      ),
      // A limit that says when it renews: the thread can continue by itself then.
      expectActionSlot: "continue-at-button",
      expectActionLabel: "Continue when it renews",
    },
    {
      name: "usage-limit without resetsAt",
      error: { class: "usage-limit", text: "raw limit" },
      expectText: /^Usage limit reached\.$/,
    },
    {
      name: "permission",
      error: { class: "permission", text: "Permission denied for bash" },
      expectText: /The action was denied\./,
    },
    {
      name: "transport",
      error: { class: "transport", text: "EOF from child process" },
      expectText: /The agent stopped unexpectedly\./,
      expectActionSlot: "failure-action-retry",
      expectActionLabel: "Try again",
    },
    {
      // A transport failure whose sentence the page knows says why, not "stopped unexpectedly".
      name: "transport, Codex never got the answer",
      error: {
        class: "transport",
        text: "Relay could not pass your answer to Codex, so nothing was allowed and the turn ended.",
      },
      expectText:
        /^Relay could not pass your answer to Codex, so nothing was allowed and the turn ended\.$/,
      expectActionSlot: "failure-action-retry",
      expectActionLabel: "Try again",
    },
    {
      name: "transport, Claude Code never got the permission",
      error: {
        class: "transport",
        text: "Relay could not pass your permission to Claude Code, so nothing was allowed and the turn ended.",
      },
      expectText:
        /^Relay could not pass your permission to Claude Code, so nothing was allowed and the turn ended\.$/,
      expectActionSlot: "failure-action-retry",
      expectActionLabel: "Try again",
    },
    {
      name: "provider",
      error: { class: "provider", text: "Upstream 503 overloaded" },
      expectText: /Upstream 503 overloaded/,
    },
    {
      name: "validation",
      error: { class: "validation", text: "Invalid model parameter" },
      expectText: /Invalid model parameter/,
    },
    {
      name: "unknown",
      error: { class: "unknown", text: "Something unexpected happened" },
      expectText: /Something unexpected happened/,
    },
  ];

  for (const tc of cases) {
    const thread = makeThread("t1", p.id, { state: "failed", error: tc.error });
    const script = makeScriptedClient({
      projects: [p],
      threads: [thread],
      itemsByThread: {
        t1: [
          {
            id: "u1",
            threadId: "t1",
            seq: 1,
            turn: 1,
            status: "completed",
            type: "user-message",
            text: "Do the work",
            attachments: [],
            clientMsgId: "old-id-1",
            createdAt: NOW,
            updatedAt: NOW,
          },
        ],
      },
      ...(tc.withOpenPage
        ? { openPage: (page) => openedPages.push(page) }
        : {}),
    });
    const store = createSessionsStore(script.client);
    await store.start();
    await store.openThread("t1");
    const view = await mountThreadView(store);

    try {
      const banner = find(
        view.container,
        (n) => attr(n, "data-slot") === "failure-banner",
      );
      assert.ok(banner, `failure banner rendered for ${tc.name}`);
      assert.equal(attr(banner, "data-failure-class"), tc.error.class);

      const actionButtons = collect(banner).filter(
        (n) => n.tagName === "button",
      );
      const bannerText = textOf(
        find(
          banner,
          (n) => n.tagName === "span" && textOf(n).trim().length > 0,
        ),
      );
      assert.match(bannerText, tc.expectText, tc.name);

      if (tc.expectActionSlot) {
        assert.equal(actionButtons.length, 1, tc.name);
        assert.equal(attr(actionButtons[0], "data-slot"), tc.expectActionSlot);
        assert.equal(textOf(actionButtons[0]), tc.expectActionLabel);
        if (tc.expectActionSlot === "failure-action-accounts") {
          await act(async () => {
            view.dom.dispatch(actionButtons[0], "click", { detail: 1 });
          });
          assert.deepEqual(openedPages, ["hesaplar"]);
        }
      } else {
        assert.equal(
          actionButtons.length,
          0,
          `${tc.name} should have no action`,
        );
      }

      // Banner goes away as soon as the next turn starts.
      await act(async () => {
        script.pushThread({ ...thread, state: "running", error: undefined });
      });
      assert.equal(
        find(view.container, (n) => attr(n, "data-slot") === "failure-banner"),
        undefined,
        `${tc.name} banner clears on next turn`,
      );
    } finally {
      await view.unmount();
      store.dispose();
    }
  }

  // Turkish usage-limit wording follows docs/ux/glossary.md ("Limit doldu", "yenilenir", never "kota").
  const trThread = makeThread("t-tr", p.id, {
    state: "failed",
    error: { class: "usage-limit", text: "raw", resetsAt },
  });
  const trScript = makeScriptedClient({ projects: [p], threads: [trThread] });
  const trStore = createSessionsStore(trScript.client);
  await trStore.start();
  await trStore.openThread("t-tr");
  try {
    const htmlTr = renderToStaticMarkup(
      createElement(
        I18nContext.Provider,
        { value: i18nValue("tr") },
        createElement(
          SessionsProvider,
          { store: trStore },
          createElement(ThreadView),
        ),
      ),
    );
    assert.match(htmlTr, /Limit doldu\./);
    assert.match(htmlTr, /yenilenir/);
    assert.doesNotMatch(htmlTr, /kota|sıfırlanır/i);
  } finally {
    trStore.dispose();
  }
});

test("'Try again' sends the same text as a new message with a new clientMsgId and never resends the old id", async () => {
  const p = makeProject("p1", "relay");
  const thread = makeThread("t1", p.id, {
    state: "failed",
    turn: 2,
    error: { class: "transport", text: "Connection lost" },
  });
  const items: Item[] = [
    {
      id: "u1",
      threadId: "t1",
      seq: 1,
      turn: 1,
      status: "completed",
      type: "user-message",
      text: "Earlier prompt",
      attachments: [],
      clientMsgId: "msg-turn-1",
      createdAt: NOW - 10_000,
      updatedAt: NOW - 10_000,
    },
    {
      id: "u2",
      threadId: "t1",
      seq: 2,
      turn: 2,
      status: "completed",
      type: "user-message",
      text: "Check migration status",
      attachments: [],
      clientMsgId: "msg-turn-2-old",
      createdAt: NOW - 5_000,
      updatedAt: NOW - 5_000,
    },
  ];

  const script = makeScriptedClient({
    projects: [p],
    threads: [thread],
    itemsByThread: { t1: items },
  });
  const store = createSessionsStore(script.client);
  await store.start();
  await store.openThread("t1");
  const view = await mountThreadView(store);

  try {
    const retryBtn = find(
      view.container,
      (n) => attr(n, "data-slot") === "failure-action-retry",
    )!;
    assert.ok(retryBtn, "Try again button rendered");

    await act(async () => {
      view.dom.dispatch(retryBtn, "click", { detail: 1 });
      await Promise.resolve();
    });

    assert.equal(script.sendCalls.length, 1);
    assert.equal(script.sendCalls[0].id, "t1");
    assert.equal(script.sendCalls[0].text, "Check migration status");
    assert.notEqual(script.sendCalls[0].clientMsgId, "msg-turn-2-old");
    assert.ok(script.sendCalls[0].clientMsgId.length > 0);
  } finally {
    await view.unmount();
    store.dispose();
  }
});

test("'Try again' on a failed message with images sends the same attachment ids again", async () => {
  const p = makeProject("p1", "relay");
  const thread = makeThread("t1", p.id, {
    state: "failed",
    turn: 1,
    error: { class: "transport", text: "Connection lost" },
  });
  const items: Item[] = [
    {
      id: "u1",
      threadId: "t1",
      seq: 1,
      turn: 1,
      status: "completed",
      type: "user-message",
      text: "(image)",
      attachments: ["img-1", "img-2"],
      clientMsgId: "msg-images-old",
      createdAt: NOW - 5_000,
      updatedAt: NOW - 5_000,
    },
  ];
  const script = makeScriptedClient({
    projects: [p],
    threads: [thread],
    itemsByThread: { t1: items },
  });
  const store = createSessionsStore(script.client);
  await store.start();
  await store.openThread("t1");
  const view = await mountThreadView(store);
  try {
    const retryBtn = find(
      view.container,
      (n) => attr(n, "data-slot") === "failure-action-retry",
    );
    assert.ok(retryBtn, "Try again button rendered");
    await act(async () => {
      view.dom.dispatch(retryBtn, "click", { detail: 1 });
      await Promise.resolve();
    });
    assert.equal(script.sendCalls.length, 1);
    assert.equal(script.sendCalls[0].text, "(image)");
    assert.deepEqual(script.sendCalls[0].attachments, ["img-1", "img-2"]);
    assert.notEqual(script.sendCalls[0].clientMsgId, "msg-images-old");
  } finally {
    await view.unmount();
    store.dispose();
  }
});

test("interrupted banner offers Continue only when messages are queued, and queued list shows first line with remove", async () => {
  const p = makeProject("p1", "relay");
  const tEmpty = makeThread("t-empty", p.id, { state: "interrupted" });
  const tWithQueue = makeThread("t-queued", p.id, { state: "interrupted" });
  const q1 = makeQueuedMessage(
    "q-msg-1",
    "t-queued",
    "First line of follow-up\nSecond line must stay hidden",
  );
  const q2 = makeQueuedMessage("q-msg-2", "t-queued", "Run the linter");

  const script = makeScriptedClient({
    projects: [p],
    threads: [tEmpty, tWithQueue],
    queuedByThread: {
      "t-empty": [],
      "t-queued": [q1, q2],
    },
  });
  const store = createSessionsStore(script.client);
  await store.start();
  await store.openThread("t-empty");
  const view = await mountThreadView(store);

  try {
    // Without queued messages: quiet interrupted banner, NO Continue button.
    const emptyBanner = find(
      view.container,
      (n) => attr(n, "data-slot") === "interrupted-banner",
    )!;
    assert.ok(emptyBanner, "interrupted banner shown");
    assert.match(textOf(emptyBanner), /This session was stopped midway/);
    assert.equal(
      find(
        view.container,
        (n) => attr(n, "data-slot") === "interrupted-continue",
      ),
      undefined,
    );

    // With queued messages: interrupted banner offers Continue, and queued list sits above composer.
    await act(async () => {
      await store.openThread("t-queued");
    });
    const continueBtn = find(
      view.container,
      (n) => attr(n, "data-slot") === "interrupted-continue",
    )!;
    assert.ok(continueBtn, "Continue button shown when messages are queued");
    assert.equal(textOf(continueBtn), "Continue");

    const scroller = find(
      view.container,
      (n) => attr(n, "data-slot") === "timeline-scroller",
    )!;
    const dock = find(
      view.container,
      (n) => attr(n, "data-slot") === "composer-dock",
    )!;
    const queuedBox = find(
      dock,
      (n) => attr(n, "data-slot") === "queued-messages",
    )!;
    assert.ok(queuedBox, "queued messages rendered above composer");
    assert.equal(
      find(scroller, (n) => attr(n, "data-slot") === "queued-messages"),
      undefined,
    );

    const queuedTexts = collect(queuedBox)
      .filter((n) => attr(n, "data-slot") === "queued-text")
      .map((n) => textOf(n));
    assert.deepEqual(queuedTexts, [
      "First line of follow-up",
      "Run the linter",
    ]);
    assert.doesNotMatch(textOf(queuedBox), /Second line must stay hidden/);

    // Removing the first queued message calls queue.remove and updates the list.
    const removeButtons = collect(queuedBox).filter(
      (n) => attr(n, "data-slot") === "queued-remove",
    );
    assert.equal(attr(removeButtons[0], "aria-label"), "Remove queued message");
    await act(async () => {
      view.dom.dispatch(removeButtons[0], "click", { detail: 1 });
      await Promise.resolve();
    });
    assert.deepEqual(script.queueRemoveCalls, [
      { threadId: "t-queued", messageId: "q-msg-1" },
    ]);
    const remainingTexts = collect(
      find(view.container, (n) => attr(n, "data-slot") === "queued-messages")!,
    )
      .filter((n) => attr(n, "data-slot") === "queued-text")
      .map((n) => textOf(n));
    assert.deepEqual(remainingTexts, ["Run the linter"]);

    // Clicking Continue calls thread.resume.
    await act(async () => {
      view.dom.dispatch(
        find(
          view.container,
          (n) => attr(n, "data-slot") === "interrupted-continue",
        )!,
        "click",
        { detail: 1 },
      );
      await Promise.resolve();
    });
    assert.deepEqual(script.resumeCalls, [{ id: "t-queued" }]);
  } finally {
    await view.unmount();
    store.dispose();
  }
});

test("live region announces approval, answer, finished, and failed transitions for the open thread only", async () => {
  const p = makeProject("p1", "relay");
  const tOpen = makeThread("t-open", p.id, { state: "running" });
  const tBg = makeThread("t-bg", p.id, { state: "running" });

  const script = makeScriptedClient({
    projects: [p],
    threads: [tOpen, tBg],
  });
  const store = createSessionsStore(script.client);
  await store.start();
  await store.openThread("t-open");
  const view = await mountThreadView(store);

  try {
    const live = () =>
      textOf(
        find(
          view.container,
          (n) => attr(n, "data-slot") === "sessions-live-region",
        ),
      );

    assert.equal(live(), "");

    // Background thread failing does not announce on the open thread.
    await act(async () => {
      script.pushThread({
        ...tBg,
        state: "failed",
        error: { class: "transport", text: "boom" },
      });
    });
    assert.equal(live(), "");

    // Open thread transitions through all 4 announcements.
    await act(async () => {
      script.pushThread({ ...tOpen, state: "waiting-approval" });
    });
    assert.equal(live(), "Needs approval");

    await act(async () => {
      script.pushThread({ ...tOpen, state: "waiting-input" });
    });
    assert.equal(live(), "Needs an answer");

    await act(async () => {
      script.pushThread({
        ...tOpen,
        state: "failed",
        error: { class: "unknown", text: "fail" },
      });
    });
    assert.equal(live(), "The turn failed");

    await act(async () => {
      script.pushThread({ ...tOpen, state: "running", error: undefined });
    });
    assert.equal(live(), "");

    await act(async () => {
      script.pushThread({ ...tOpen, state: "idle" });
    });
    assert.equal(live(), "The agent finished");
  } finally {
    await view.unmount();
    store.dispose();
  }
});

test("A9 review fixes: honest agent sign-in copy, account picker footer note, demo auto-naming and seed states", async () => {
  // 1. ModelPicker shows "Uses its own sign-in" / "Kendi girişini kullanır" for Codex & Antigravity.
  const g = globalThis as Record<string, unknown>;
  const hadDoc = "document" in g;
  const hadWin = "window" in g;
  if (!hadDoc) g.document = { createElement() {} };
  if (!hadWin) g.window = { document: g.document };
  const [{ ModelPickerContent }, { AccountPicker }] = await Promise.all([
    import("../src/sessions/view/ModelPicker"),
    import("../src/sessions/view/AccountPicker"),
  ]);
  if (!hadDoc) Reflect.deleteProperty(g, "document");
  if (!hadWin) Reflect.deleteProperty(g, "window");

  const agents = [
    makeAgent("claude", true),
    makeAgent("codex", false),
    makeAgent("antigravity", false),
  ];

  const modelEn = renderToStaticMarkup(
    createElement(
      I18nContext.Provider,
      { value: i18nValue("en") },
      createElement(ModelPickerContent, {
        agents,
        selectedAgent: "claude",
        allowAgentSwitch: true,
        isNarrow: false,
        modelsEntryFor: () => ({ status: "ready" as const, models: [] }),
        accountNameFor: () => "Personal",
        onRequestModels() {},
        onSelect() {},
      }),
    ),
  );
  assert.match(modelEn, /Uses its own sign-in/);
  assert.doesNotMatch(modelEn, /Signed in/);

  const modelTr = renderToStaticMarkup(
    createElement(
      I18nContext.Provider,
      { value: i18nValue("tr") },
      createElement(ModelPickerContent, {
        agents,
        selectedAgent: "claude",
        allowAgentSwitch: true,
        isNarrow: false,
        modelsEntryFor: () => ({ status: "ready" as const, models: [] }),
        accountNameFor: () => "Personal",
        onRequestModels() {},
        onSelect() {},
      }),
    ),
  );
  assert.match(modelTr, /Kendi girişini kullanır/);

  // 2. AccountPicker footer note says a session keeps its starting account (not "Applies from your next message").
  const acctDom = fakeDom();
  acctDom.install();
  readableText();
  const doc = globalThis.document as unknown as Record<string, unknown>;
  const body = doc.createElement as (tag: string) => Fake;
  const bodyEl = body("body");
  Object.defineProperty(doc, "body", { configurable: true, value: bodyEl });
  try {
    // Check localized catalog strings directly as wired by AccountPicker.
    const enI18n = i18nValue("en");
    const trI18n = i18nValue("tr");
    assert.equal(
      enI18n.t("sessions.accountStaysWithSession"),
      "A session keeps the account it starts with.",
    );
    assert.equal(
      trI18n.t("sessions.accountStaysWithSession"),
      "Oturum, başladığı hesapla devam eder.",
    );
    assert.ok(typeof AccountPicker === "function");
  } finally {
    acctDom.uninstall();
  }

  // 3. deriveThreadTitle: first line, <= 80 chars cut at word boundary where possible.
  assert.equal(
    deriveThreadTitle("\n  Fix header spacing\nSecond line ignored"),
    "Fix header spacing",
  );
  const longSentence =
    "Refactor the approval card layout so long shell commands stay readable and never overflow on narrow screens";
  const cut = deriveThreadTitle(longSentence);
  assert.ok([...cut].length <= 80, `length ${[...cut].length} <= 80`);
  assert.equal(
    cut,
    "Refactor the approval card layout so long shell commands stay readable and never",
  );
  const unbroken = "x".repeat(120);
  assert.equal([...deriveThreadTitle(unbroken)].length, 80);

  // 4. Demo client auto-names untitled threads from first message and lets an agent title replace it.
  const demo = createDemoClient({ stepMs: 0, seed: false });
  try {
    const { project } = await demo.call("project.add", { path: "/tmp/demo" });
    const { thread } = await demo.call("thread.create", {
      projectId: project.id,
      agent: "claude",
      access: "edit",
    });
    assert.equal(thread.title, "");

    await demo.call("thread.send", {
      id: thread.id,
      clientMsgId: "m-title-1",
      text: "Investigate flaky migration lock\nMore details here",
    });
    await new Promise((resolve) => setTimeout(resolve, 20));
    const afterAuto = await demo.call("thread.open", { id: thread.id });
    assert.equal(afterAuto.thread.title, "Investigate flaky migration lock");

    // Agent title replaces auto-derived title.
    await demo.call("thread.send", {
      id: thread.id,
      clientMsgId: "m-title-2",
      text: "title SQLite lock fix",
    });
    await new Promise((resolve) => setTimeout(resolve, 20));
    const afterAgent = await demo.call("thread.open", { id: thread.id });
    assert.equal(afterAgent.thread.title, "SQLite lock fix");

    // User-renamed title is NOT overwritten by a later agent title.
    await demo.call("thread.update", {
      id: thread.id,
      title: "Owner custom name",
    });
    await demo.call("thread.send", {
      id: thread.id,
      clientMsgId: "m-title-3",
      text: "title Should not overwrite",
    });
    await new Promise((resolve) => setTimeout(resolve, 20));
    const afterUser = await demo.call("thread.open", { id: thread.id });
    assert.equal(afterUser.thread.title, "Owner custom name");
  } finally {
    demo.shutdown();
  }

  // 5. Default demo client seeds approval, question, failure classes, and interrupted-with-queue states.
  const seeded = createDemoClient({ stepMs: 0 });
  try {
    const state = await seeded.call("state.get", {});
    assert.ok(state.threads.some((t) => t.state === "waiting-approval"));
    assert.ok(state.threads.some((t) => t.state === "waiting-input"));
    assert.ok(state.threads.some((t) => t.error?.class === "usage-limit"));
    assert.ok(state.threads.some((t) => t.error?.class === "signed-out"));
    assert.ok(state.threads.some((t) => t.error?.class === "transport"));
    const interrupted = await seeded.call("thread.open", {
      id: "demo-thread-full-waiting",
    });
    assert.equal(interrupted.thread.state, "interrupted");
    assert.ok(interrupted.queued.length > 0);
  } finally {
    seeded.shutdown();
  }
});

// B1c: an approval for a file change carries diffs; the card shows all of them.

function makeDiff(path: string, body: string[]): FileDiff {
  const added = body.filter((l) => l.startsWith("+")).length;
  const removed = body.filter((l) => l.startsWith("-")).length;
  const oldLines = body.filter((l) => l[0] === " " || l[0] === "-").length;
  const newLines = body.filter((l) => l[0] === " " || l[0] === "+").length;
  const patch = [
    `--- a/${path}`,
    `+++ b/${path}`,
    `@@ -1,${oldLines} +1,${newLines} @@`,
    ...body,
  ].join("\n");
  return { path, patch: `${patch}\n`, added, removed };
}

const slotOf = (name: string) => (n: Fake) => attr(n, "data-slot") === name;
const allSlots = (root: Fake, name: string) =>
  collect(root).filter(slotOf(name));
const contains = (outer: Fake, inner: Fake) =>
  collect(outer).some((n) => n === inner);

test("B1c: the timeline card shows the detail and every diff in one scroller, the buttons outside it, paths as the engine sent them", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"], now: NOW });
  const p = makeProject("p1", "relay");
  const one = makeApproval("ap1", "t1", 1, {
    tool: "Edit",
    detail:
      '{\n  "file_path": "/tmp/relay/src/a.ts",\n  "replace_all": true\n}',
    diffs: [makeDiff("/tmp/relay/src/a.ts", [" keep", "-old", "+new"])],
  });
  const three = makeApproval("ap2", "t1", 2, {
    tool: "fileChange",
    detail: "reason: Split the helper",
    diffs: [
      makeDiff("/tmp/relay/src/a.ts", ["+a1", "+a2"]),
      makeDiff("/tmp/relay/src/b.ts", ["-b1"]),
      makeDiff("/Users/someone/elsewhere/c.ts", [" c", "+c2"]),
    ],
  });
  const script = makeScriptedClient({
    projects: [p],
    threads: [makeThread("t1", p.id, { state: "waiting-approval" })],
    itemsByThread: { t1: [one, three] },
  });
  const store = createSessionsStore(script.client);
  await store.start();
  await store.openThread("t1");
  const view = await mountThreadView(store);
  try {
    const cards = allSlots(view.container, "approval-card");
    assert.equal(cards.length, 2);
    for (const [card, count] of [
      [cards[0], 1],
      [cards[1], 3],
    ] as const) {
      const scroller = find(card, slotOf("approval-scroller"))!;
      assert.ok(scroller, "one scroller per card");
      assert.match(attr(scroller, "class") ?? "", /max-h-80/);
      assert.match(attr(scroller, "class") ?? "", /overflow-auto/);
      const detail = find(scroller, slotOf("approval-detail"));
      assert.ok(detail, "the detail is inside the scroller");
      assert.doesNotMatch(attr(detail, "class") ?? "", /max-h-/);
      const diffs = allSlots(scroller, "approval-diff");
      assert.equal(diffs.length, count, "every diff is inside the scroller");
      for (const diff of diffs) {
        const pre = find(diff, (n) => n.tagName === "pre")!;
        assert.doesNotMatch(attr(pre, "class") ?? "", /max-h-/);
      }
      const actions = find(card, slotOf("approval-actions"))!;
      assert.ok(actions);
      assert.ok(!contains(scroller, actions), "buttons sit under the scroller");
      assert.ok(find(card, slotOf("approval-open-larger")));
      for (const diff of diffs) {
        assert.match(attr(diff, "class") ?? "", /shrink-0/, "never squeezed");
      }
    }
    // Two waiting approvals are told apart by their regions' names.
    assert.deepEqual(
      cards.map((card) =>
        attr(find(card, slotOf("approval-scroller")), "aria-label"),
      ),
      ["Approval Edit", "Approval fileChange"],
    );

    assert.equal(textOf(find(cards[0], slotOf("approval-detail"))), one.detail);
    // An approval's paths are the ones the engine sent, not made relative to the project.
    const paths = allSlots(cards[1], "diff-path").map((n) => textOf(n));
    assert.deepEqual(paths, [
      "/tmp/relay/src/a.ts",
      "/tmp/relay/src/b.ts",
      "/Users/someone/elsewhere/c.ts",
    ]);
    const firstDiff = allSlots(cards[0], "approval-diff")[0];
    assert.match(textOf(firstDiff), /\+1−1/);
    assert.match(textOf(firstDiff), /Lines: 1 added, 1 removed/);
  } finally {
    await view.unmount();
    store.dispose();
  }
});

test("B1c: every line of a 600-line diff is in the document, hidden characters and the no-newline line as sent, and markup stays text", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"], now: NOW });
  const p = makeProject("p1", "relay");
  const body = Array.from({ length: 600 }, (_, i) => `+line ${i + 1}`);
  body.push("\\ No newline at end of file");
  const big = makeDiff("/tmp/relay/src/big.ts", body);
  const hostile = makeDiff("/tmp/relay/src/<b>x</b>.html", [
    '+<img src=x onerror="alert(1)">',
    "+tab⇥here \\u{200B} and **bold** [link](https://example.com)",
  ]);
  const approval = makeApproval("ap1", "t1", 1, {
    tool: "Write <script>",
    detail: "<em>not markup</em>",
    diffs: [big, hostile],
  });
  const script = makeScriptedClient({
    projects: [p],
    threads: [makeThread("t1", p.id, { state: "waiting-approval" })],
    itemsByThread: { t1: [approval] },
  });
  const store = createSessionsStore(script.client);
  await store.start();
  await store.openThread("t1");
  const view = await mountThreadView(store);
  try {
    const card = find(view.container, slotOf("approval-card"))!;
    const lines = collect(card)
      .filter((n) => n.tagName === "span" && /^\+line \d+$/.test(textOf(n)))
      .map((n) => textOf(n));
    assert.equal(lines.length, 600, "nothing is shortened");
    assert.equal(lines[599], "+line 600");
    assert.ok(
      collect(card).some(
        (n) =>
          n.tagName === "span" && textOf(n) === "\\ No newline at end of file",
      ),
    );
    assert.equal(
      collect(card).filter(
        (n) => /show all lines/i.test(textOf(n)) && n.tagName === "button",
      ).length,
      0,
    );
    // Untrusted text reaches the screen as text nodes only.
    for (const tag of ["img", "script", "em", "b", "a", "strong"]) {
      assert.equal(
        collect(card).filter((n) => n.tagName === tag).length,
        0,
        `no <${tag}> element`,
      );
    }
    assert.match(textOf(card), /\+<img src=x onerror="alert\(1\)">/);
    assert.match(textOf(card), /\+tab⇥here \\u\{200B\} and \*\*bold\*\*/);
    assert.match(textOf(card), /<em>not markup<\/em>/);
    assert.match(textOf(card), /Write <script>/);
    assert.match(textOf(card), /src\/<b>x<\/b>\.html/);
  } finally {
    await view.unmount();
    store.dispose();
  }
});

test("B1c: the bar above the composer names the files and their summed counts with Review; one without diffs stays as it was", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"], now: NOW });
  const p = makeProject("p1", "relay");
  const withDiffs = makeApproval("ap1", "t1", 1, {
    tool: "fileChange",
    detail: "reason: Use the helper",
    diffs: [
      makeDiff("/tmp/relay/src/a.ts", ["+a1", "+a2", "-a0"]),
      makeDiff("/tmp/relay/src/b.ts", ["+b1", "-b0", "-b00"]),
    ],
  });
  const script = makeScriptedClient({
    projects: [p],
    threads: [makeThread("t1", p.id, { state: "waiting-approval" })],
    itemsByThread: { t1: [withDiffs] },
  });
  const store = createSessionsStore(script.client);
  await store.start();
  await store.openThread("t1");
  const view = await mountThreadView(store);
  try {
    const bar = find(view.container, slotOf("approval-bar"))!;
    assert.ok(bar);
    assert.equal(textOf(find(bar, slotOf("approval-tool"))), "fileChange");
    const summary = find(bar, slotOf("approval-diff-summary"))!;
    assert.deepEqual(
      allSlots(summary, "approval-summary-path").map((n) => textOf(n)),
      ["/tmp/relay/src/a.ts", "/tmp/relay/src/b.ts"],
    );
    assert.match(
      textOf(find(summary, slotOf("approval-summary-counts"))),
      /\+3−3Lines: 3 added, 3 removed/,
    );
    const review = find(bar, slotOf("approval-review"));
    assert.ok(review, "Review opens the dialog");
    assert.equal(
      attr(review, "data-variant"),
      "default",
      "Review is the bar's primary button",
    );
    assert.equal(find(bar, slotOf("approval-detail")), undefined);
    assert.equal(find(bar, slotOf("approval-diff")), undefined);
    assert.deepEqual(
      allSlots(bar, "approval-option").map((n) => attr(n, "data-choice")),
      ["deny"],
      "the bar allows nothing it does not show; deny stays",
    );

    // An approval without diffs (the field missing) keeps the bar's text block.
    await act(async () => {
      script.pushItem({
        ...withDiffs,
        status: "completed",
        decision: "allow-once",
      });
      script.pushItem(
        makeApproval("ap2", "t1", 2, { tool: "bash", detail: "ls -la" }),
      );
    });
    const plainBar = find(view.container, slotOf("approval-bar"))!;
    assert.equal(find(plainBar, slotOf("approval-diff-summary")), undefined);
    assert.equal(find(plainBar, slotOf("approval-review")), undefined);
    const detail = find(plainBar, slotOf("approval-detail"))!;
    assert.equal(textOf(detail), "ls -la");
    assert.match(attr(detail, "class") ?? "", /max-h-\[240px\]/);
  } finally {
    await view.unmount();
    store.dispose();
  }
});

test("B1c: an answered card keeps what was chosen and folds its diffs to their header lines", () => {
  const html = renderToStaticMarkup(
    createElement(
      I18nContext.Provider,
      { value: i18nValue("en") },
      createElement(ApprovalCard, {
        item: makeApproval("ap1", "t1", 1, {
          status: "completed",
          decision: "allow-once",
          tool: "Edit",
          detail: "{}",
          diffs: [
            makeDiff("/tmp/relay/src/a.ts", ["+folded-away-line"]),
            makeDiff("/tmp/relay/src/b.ts", ["-also-folded"]),
          ],
        }),
        onDecide: () => {},
      }),
    ),
  );
  assert.match(html, /data-slot="approval-result" data-decision="allow-once"/);
  assert.equal(html.match(/data-slot="approval-diff"/g)?.length, 2);
  assert.equal(html.match(/data-slot="diff-toggle"/g)?.length, 2);
  assert.match(html, /aria-expanded="false"/);
  assert.match(html, /src\/a\.ts/);
  assert.doesNotMatch(html, /folded-away-line/);
  assert.doesNotMatch(html, /also-folded/);
  assert.doesNotMatch(html, /data-slot="approval-option"/);
});

test("G6-page2: a cancelled card whose answer never reached the agent says so in the page's words; without that it stays 'No longer needed'", () => {
  const item = makeApproval("ap1", "t1", 1, { status: "cancelled" });
  const render = (locale: "en" | "tr", notPassedOn: boolean) =>
    renderToStaticMarkup(
      createElement(
        I18nContext.Provider,
        { value: i18nValue(locale) },
        createElement(ApprovalCard, { item, notPassedOn, onDecide: () => {} }),
      ),
    );
  assert.match(
    render("en", true),
    /data-decision="not-passed-on"[^>]*>.*Not passed on to the agent/,
  );
  assert.match(render("tr", true), /Ajana iletilmedi/);
  assert.doesNotMatch(render("en", true), /No longer needed/);
  assert.match(
    render("en", false),
    /data-decision="cancelled"[^>]*>No longer needed/,
  );
  // An answered card is what it says, whatever the flag.
  const answered = renderToStaticMarkup(
    createElement(
      I18nContext.Provider,
      { value: i18nValue("en") },
      createElement(ApprovalCard, {
        item: { ...item, status: "completed", decision: "deny" },
        notPassedOn: true,
        onDecide: () => {},
      }),
    ),
  );
  assert.match(answered, /data-decision="deny"/);
  assert.doesNotMatch(answered, /Not passed on/);
});
