import assert from "node:assert/strict";
import test from "node:test";
import { act, createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import type {
  AgentInfo,
  Item,
  Message,
  Project,
  SessionsMethods,
  Thread,
} from "../shared/sessions";
import { I18nContext } from "../src/data/i18n";
import { createDemoClient } from "../src/sessions/client/demo";
import {
  SessionsError,
  type Batch,
  type SessionsClient,
} from "../src/sessions/client/types";
import { threadHistory } from "../src/sessions/lib/history";
import { sortThreads } from "../src/sessions/lib/threads";
import { SessionsProvider, createSessionsStore } from "../src/sessions/store";
import { fakeDom, find, readableText, textOf, type Fake } from "./fake-dom";
import { i18nValue } from "./i18n";

// `@radix-ui/react-use-layout-effect` checks `globalThis.document` once at module import time.
// Load Radix-backed view components lazily after `globalThis.document` exists so portals mount.
type Views = {
  ThreadList: typeof import("../src/sessions/view/ThreadList").ThreadList;
  ThreadView: typeof import("../src/sessions/view/ThreadView").ThreadView;
};
let viewsPromise: Promise<Views> | undefined;
function loadViews(): Promise<Views> {
  if (!viewsPromise) {
    const g = globalThis as Record<string, unknown>;
    const hadDoc = "document" in g;
    const hadWin = "window" in g;
    if (!hadDoc) g.document = { createElement() {} };
    if (!hadWin) g.window = { document: g.document };
    viewsPromise = Promise.all([
      import("../src/sessions/view/ThreadList"),
      import("../src/sessions/view/ThreadView"),
    ]).then(([list, view]) => {
      if (!hadDoc) Reflect.deleteProperty(g, "document");
      if (!hadWin) Reflect.deleteProperty(g, "window");
      return { ThreadList: list.ThreadList, ThreadView: view.ThreadView };
    });
  }
  return viewsPromise;
}

const NOW = Date.parse("2026-11-18T09:30:00Z");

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
    access: "edit",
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

function makeAgent(agent: AgentInfo["agent"]): AgentInfo {
  return {
    agent,
    available: true,
    capabilities: {
      agent,
      access: [
        { mode: "read", by: "none" },
        { mode: "edit", by: "none" },
      ],
      images: false,
      questions: true,
      interrupt: true,
      steer: false,
      resume: true,
      import: false,
      accounts: false,
    },
  };
}

function scriptedClient(
  initial: {
    projects: Project[];
    threads: Thread[];
    itemsByThread?: Record<string, Item[]>;
    queuedByThread?: Record<string, Message[]>;
    onSend?: (
      params: SessionsMethods["thread.send"]["params"],
    ) => SessionsMethods["thread.send"]["result"];
  },
  options: { openExternal?: (url: string) => void } = {},
) {
  let seq = 1;
  const listeners = new Set<(batch: Batch) => void>();
  const sent: Array<{ threadId: string; text: string }> = [];
  const updates: Array<SessionsMethods["thread.update"]["params"]> = [];
  const queueRemovals: Array<SessionsMethods["queue.remove"]["params"]> = [];
  const threads = new Map(initial.threads.map((t) => [t.id, { ...t }]));
  const itemsByThread = new Map<string, Item[]>(
    Object.entries(initial.itemsByThread ?? {}).map(([k, v]) => [k, [...v]]),
  );
  const queuedByThread = new Map<string, Message[]>(
    Object.entries(initial.queuedByThread ?? {}).map(([k, v]) => [k, [...v]]),
  );

  const client: SessionsClient = {
    async call<M extends keyof SessionsMethods>(
      method: M,
      params: SessionsMethods[M]["params"],
    ): Promise<SessionsMethods[M]["result"]> {
      switch (method) {
        case "state.get": {
          const p = params as SessionsMethods["state.get"]["params"];
          const includeArchived = p.archived === true;
          return {
            projects: initial.projects,
            threads: [...threads.values()].filter(
              (t) => includeArchived || !t.archived,
            ),
            cursor: { epoch: "e1", seq },
          } as SessionsMethods[M]["result"];
        }
        case "agents.get":
          return {
            agents: [makeAgent("claude"), makeAgent("codex")],
          } as SessionsMethods[M]["result"];
        case "models.get":
          return {
            models: [
              {
                id: "fake-pro",
                name: "Fake Pro",
                efforts: ["low", "high"],
                defaultEffort: "low",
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
            items: itemsByThread.get(p.id) ?? [],
            queued: [...(queuedByThread.get(p.id) ?? [])],
            more: false,
            cursor: { epoch: "e1", seq },
          } as SessionsMethods[M]["result"];
        }
        case "thread.update": {
          const p = params as SessionsMethods["thread.update"]["params"];
          updates.push(p);
          const existing = threads.get(p.id);
          if (!existing) throw new SessionsError("not-found", "Not found.");
          const updated: Thread = {
            ...existing,
            ...(p.title !== undefined ? { title: p.title } : {}),
            ...(p.pinned !== undefined ? { pinned: p.pinned } : {}),
            ...(p.archived !== undefined ? { archived: p.archived } : {}),
            ...(p.unread !== undefined ? { unread: p.unread } : {}),
          };
          threads.set(p.id, updated);
          seq += 1;
          for (const listener of [...listeners]) {
            listener([
              {
                epoch: "e1",
                seq,
                prev: seq - 1,
                op: "thread-upsert",
                thread: updated,
              },
            ]);
          }
          return { thread: updated } as SessionsMethods[M]["result"];
        }
        case "thread.send": {
          const p = params as SessionsMethods["thread.send"]["params"];
          sent.push({ threadId: p.id, text: p.text });
          if (initial.onSend) {
            return initial.onSend(p) as SessionsMethods[M]["result"];
          }
          const thread = threads.get(p.id);
          const isRunning =
            thread?.state === "running" ||
            thread?.state === "queued" ||
            thread?.state === "waiting-approval" ||
            thread?.state === "waiting-input";
          const msg: Message = {
            id: p.clientMsgId,
            threadId: p.id,
            text: p.text,
            attachments: [],
            options: p.options ?? { access: "edit" },
            state: isRunning ? "queued" : "started",
            createdAt: NOW,
          };
          if (isRunning) {
            const list = queuedByThread.get(p.id) ?? [];
            list.push(msg);
            queuedByThread.set(p.id, list);
          }
          return {
            queued: isRunning,
            message: msg,
          } as SessionsMethods[M]["result"];
        }
        case "queue.remove": {
          const p = params as SessionsMethods["queue.remove"]["params"];
          queueRemovals.push(p);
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
    subscribe(listener) {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    ...(options.openExternal ? { openExternal: options.openExternal } : {}),
  };

  return {
    client,
    sent,
    updates,
    queueRemovals,
    pushItem(item: Item) {
      const list = itemsByThread.get(item.threadId) ?? [];
      list.push(item);
      itemsByThread.set(item.threadId, list);
      seq += 1;
      for (const listener of [...listeners]) {
        listener([
          { epoch: "e1", seq, prev: seq - 1, op: "item-upsert", item },
        ]);
      }
    },
    pushThread(thread: Thread) {
      threads.set(thread.id, thread);
      seq += 1;
      for (const listener of [...listeners]) {
        listener([
          { epoch: "e1", seq, prev: seq - 1, op: "thread-upsert", thread },
        ]);
      }
    },
  };
}

const attr = (node: Fake | undefined, name: string) =>
  (node?.attributes as Map<string, string> | undefined)?.get(name);

const collect = (node: Fake, out: Fake[] = []): Fake[] => {
  out.push(node);
  for (const child of node.childNodes) collect(child, out);
  return out;
};

test("thread list sorts waiting threads first, then working, then newest updatedAt", () => {
  const p = makeProject("p1", "relay");
  const list: Thread[] = [
    makeThread("idle-old", p.id, { state: "idle", updatedAt: 100 }),
    makeThread("idle-new", p.id, { state: "idle", updatedAt: 900 }),
    makeThread("failed-mid", p.id, { state: "failed", updatedAt: 500 }),
    makeThread("running-old", p.id, { state: "running", updatedAt: 50 }),
    makeThread("queued-new", p.id, { state: "queued", updatedAt: 80 }),
    makeThread("approval-old", p.id, {
      state: "waiting-approval",
      updatedAt: 10,
    }),
    makeThread("input-new", p.id, { state: "waiting-input", updatedAt: 20 }),
  ];

  assert.deepEqual(
    sortThreads(list).map((t) => t.id),
    [
      "input-new",
      "approval-old",
      "queued-new",
      "running-old",
      "idle-new",
      "failed-mid",
      "idle-old",
    ],
  );
});

test("each thread state renders its exact mark, tooltip title, and screen-reader text", async () => {
  const p = makeProject("p1", "relay");
  const threads: Thread[] = [
    makeThread("t-running", p.id, { title: "Run", state: "running" }),
    makeThread("t-queued", p.id, { title: "Queue", state: "queued" }),
    makeThread("t-approval", p.id, {
      title: "Approve",
      state: "waiting-approval",
    }),
    makeThread("t-input", p.id, { title: "Ask", state: "waiting-input" }),
    makeThread("t-failed", p.id, { title: "Boom", state: "failed" }),
    makeThread("t-interrupted", p.id, {
      title: "Mid",
      state: "interrupted",
    }),
    makeThread("t-unread", p.id, {
      title: "Fresh",
      state: "idle",
      unread: true,
    }),
    makeThread("t-idle", p.id, {
      title: "Quiet",
      state: "idle",
      unread: false,
      updatedAt: Date.now() - 5 * 60_000,
    }),
  ];

  const { ThreadList } = await loadViews();
  const script = scriptedClient({ projects: [p], threads });
  const store = createSessionsStore(script.client);
  await store.start();
  try {
    const html = renderToStaticMarkup(
      createElement(
        I18nContext.Provider,
        { value: i18nValue("en") },
        createElement(SessionsProvider, { store }, createElement(ThreadList)),
      ),
    );

    const rowFor = (id: string) => {
      const marker = `data-thread-id="${id}"`;
      const start = html.indexOf(marker);
      assert.ok(start >= 0, `row ${id} rendered`);
      return html.slice(start, html.indexOf("</a>", start));
    };

    assert.match(rowFor("t-running"), /data-state-mark="working"/);
    assert.match(rowFor("t-running"), /title="Working"/);
    assert.match(rowFor("t-running"), /<span class="sr-only">Working<\/span>/);
    assert.match(rowFor("t-running"), /motion-safe:animate-spin/);

    assert.match(rowFor("t-queued"), /data-state-mark="working"/);
    assert.match(rowFor("t-queued"), /<span class="sr-only">Working<\/span>/);

    assert.match(rowFor("t-approval"), /data-state-mark="waiting-approval"/);
    assert.match(rowFor("t-approval"), /bg-warn/);
    assert.match(
      rowFor("t-approval"),
      /<span class="sr-only">Needs approval<\/span>/,
    );

    assert.match(rowFor("t-input"), /data-state-mark="waiting-input"/);
    assert.match(rowFor("t-input"), /bg-warn/);
    assert.match(
      rowFor("t-input"),
      /<span class="sr-only">Needs an answer<\/span>/,
    );

    assert.match(rowFor("t-failed"), /data-state-mark="failed"/);
    assert.match(rowFor("t-failed"), /bg-crit/);
    assert.match(rowFor("t-failed"), /<span class="sr-only">Failed<\/span>/);

    assert.match(rowFor("t-interrupted"), /data-state-mark="interrupted"/);
    assert.match(
      rowFor("t-interrupted"),
      /<span class="sr-only">Stopped midway<\/span>/,
    );

    assert.match(rowFor("t-unread"), /data-state-mark="unread"/);
    assert.match(rowFor("t-unread"), /bg-brand/);
    assert.match(rowFor("t-unread"), /font-medium/);
    assert.match(rowFor("t-unread"), /<span class="sr-only">Unread<\/span>/);

    assert.match(rowFor("t-idle"), /data-state-mark="idle"/);
    assert.match(rowFor("t-idle"), />5m</);
  } finally {
    store.dispose();
  }
});

test("finished turn folds to its summary line with ICU plurals and cut outputs show their note", async () => {
  const p = makeProject("p1", "relay");
  const finishedThread = makeThread("t1", p.id, {
    title: "Refactor",
    state: "idle",
    turn: 1,
  });
  const runningThread = makeThread("t2", p.id, {
    title: "Running",
    state: "running",
    turn: 1,
  });

  const finishedItems: Item[] = [
    {
      id: "u1",
      threadId: "t1",
      seq: 1,
      turn: 1,
      status: "completed",
      type: "user-message",
      text: "Check it",
      attachments: [],
      createdAt: NOW,
      updatedAt: NOW,
    },
    {
      id: "r1",
      threadId: "t1",
      seq: 2,
      turn: 1,
      status: "completed",
      type: "reasoning",
      text: "Thinking privately",
      truncated: false,
      createdAt: NOW,
      updatedAt: NOW,
    },
    {
      id: "tc1",
      threadId: "t1",
      seq: 3,
      turn: 1,
      status: "completed",
      type: "tool-call",
      tool: "command",
      title: "npm test",
      input: "npm test",
      output: "huge output",
      truncated: true,
      diffs: [],
      createdAt: NOW,
      updatedAt: NOW,
    },
    {
      id: "a1",
      threadId: "t1",
      seq: 4,
      turn: 1,
      status: "completed",
      type: "assistant-message",
      text: "All done.",
      truncated: true,
      createdAt: NOW,
      updatedAt: NOW,
    },
    {
      id: "s1",
      threadId: "t1",
      seq: 5,
      turn: 1,
      status: "completed",
      type: "turn-summary",
      durationMs: 43_000,
      steps: 1,
      files: ["src/a.ts"],
      createdAt: NOW,
      updatedAt: NOW,
    },
  ];

  const runningItems: Item[] = [
    {
      id: "u2",
      threadId: "t2",
      seq: 1,
      turn: 1,
      status: "completed",
      type: "user-message",
      text: "Run big command",
      attachments: [],
      createdAt: NOW,
      updatedAt: NOW,
    },
    {
      id: "tc2",
      threadId: "t2",
      seq: 2,
      turn: 1,
      status: "in-progress",
      type: "tool-call",
      tool: "command",
      title: "big 100",
      input: "big 100",
      output: "xxxx",
      truncated: true,
      diffs: [],
      createdAt: NOW,
      updatedAt: NOW,
    },
  ];

  const { ThreadView } = await loadViews();
  const script = scriptedClient({
    projects: [p],
    threads: [finishedThread, runningThread],
    itemsByThread: { t1: finishedItems, t2: runningItems },
  });
  const store = createSessionsStore(script.client);
  await store.start();
  try {
    await store.openThread("t1");
    const html = renderToStaticMarkup(
      createElement(
        I18nContext.Provider,
        { value: i18nValue("en") },
        createElement(SessionsProvider, { store }, createElement(ThreadView)),
      ),
    );
    // Singular ICU plurals: "1 step", "1 file" (never "1 files").
    assert.match(html, /Worked for 43 s · 1 step · 1 file/);
    assert.doesNotMatch(html, /1 files|1 steps/);
    // Finished work group starts folded: its step title is hidden while collapsed.
    assert.doesNotMatch(html, /npm test/);
    // Cut assistant output shows its note.
    assert.match(html, /Output was cut/);

    // Running turn work group starts open, and opening the step row shows its cut output note.
    await store.openThread("t2");
    const dom = fakeDom();
    dom.install();
    readableText();
    let root: { unmount(): void } | undefined;
    try {
      const { createRoot } = await import("react-dom/client");
      const mounted = createRoot(dom.container as unknown as Element);
      root = mounted;
      await act(async () => {
        mounted.render(
          createElement(
            I18nContext.Provider,
            { value: i18nValue("en") },
            createElement(
              SessionsProvider,
              { store },
              createElement(ThreadView),
            ),
          ),
        );
      });
      const container = dom.container as unknown as Fake;
      assert.match(textOf(container), /big 100/);
      const stepBtn = collect(container).find(
        (n) => n.tagName === "button" && textOf(n).includes("big 100"),
      );
      assert.ok(stepBtn, "step row toggle button rendered");
      await act(async () => {
        dom.dispatch(stepBtn, "click", { detail: 1 });
      });
      assert.match(textOf(container), /Output was cut/);
    } finally {
      if (root) await act(async () => root!.unmount());
      dom.uninstall();
    }
  } finally {
    store.dispose();
  }
});

test("notices render localized copy by code and fall back to engine text only for unknown codes", async () => {
  const p = makeProject("p1", "relay");
  const t1 = makeThread("t1", p.id, { title: "Notices" });
  const items: Item[] = [
    {
      id: "n1",
      threadId: "t1",
      seq: 1,
      turn: 1,
      status: "completed",
      type: "notice",
      level: "info",
      code: "stopped",
      text: "RAW STOPPED",
      createdAt: NOW,
      updatedAt: NOW,
    },
    {
      id: "n2",
      threadId: "t1",
      seq: 2,
      turn: 1,
      status: "completed",
      type: "notice",
      level: "warning",
      code: "not-allowed",
      text: "RAW NOT ALLOWED",
      createdAt: NOW,
      updatedAt: NOW,
    },
    {
      id: "n3",
      threadId: "t1",
      seq: 3,
      turn: 1,
      status: "completed",
      type: "notice",
      level: "info",
      code: "compacted",
      text: "RAW COMPACTED",
      createdAt: NOW,
      updatedAt: NOW,
    },
    {
      id: "n4",
      threadId: "t1",
      seq: 4,
      turn: 1,
      status: "completed",
      type: "notice",
      level: "error",
      code: "mystery",
      text: "Engine fallback wording.",
      createdAt: NOW,
      updatedAt: NOW,
    },
  ];
  const { ThreadView } = await loadViews();
  const script = scriptedClient({
    projects: [p],
    threads: [t1],
    itemsByThread: { t1: items },
  });
  const store = createSessionsStore(script.client);
  await store.start();
  await store.openThread("t1");
  try {
    const tr = renderToStaticMarkup(
      createElement(
        I18nContext.Provider,
        { value: i18nValue("tr") },
        createElement(SessionsProvider, { store }, createElement(ThreadView)),
      ),
    );
    assert.match(tr, /Tur durduruldu\./);
    assert.match(tr, /Sıradaki mesajın çalışmasına izin verilmedi\./);
    assert.match(tr, /Önceki mesajlar özetlendi\./);
    assert.match(tr, /Engine fallback wording\./);
    assert.doesNotMatch(tr, /RAW STOPPED|RAW NOT ALLOWED|RAW COMPACTED/);
  } finally {
    store.dispose();
  }
});

test("archiving the open thread while archived threads are hidden keeps the header intact", async () => {
  const p = makeProject("p1", "relay");
  const t1 = makeThread("t1", p.id, {
    title: "Important refactor",
    agent: "claude",
    accountName: "Personal · Max",
  });
  const { ThreadView } = await loadViews();
  const script = scriptedClient({ projects: [p], threads: [t1] });
  const store = createSessionsStore(script.client);
  await store.start();
  await store.openThread("t1");
  try {
    assert.equal(store.getSnapshot().includeArchived, false);
    await store.updateThread({ id: "t1", archived: true });
    // Hidden from the visible thread list, yet openThread retains the thread for its header.
    assert.equal(store.getSnapshot().threads.length, 0);

    const html = renderToStaticMarkup(
      createElement(
        I18nContext.Provider,
        { value: i18nValue("en") },
        createElement(SessionsProvider, { store }, createElement(ThreadView)),
      ),
    );
    assert.match(html, /data-slot="thread-header"/);
    assert.match(html, /Important refactor/);
    assert.match(html, /relay · Claude · Personal · Max · Archived/);
  } finally {
    store.dispose();
  }
});

test("Enter sends, Shift+Enter does not, Send stays enabled while a turn runs to queue, and refused sends stay in the box", async () => {
  const p = makeProject("p1", "relay");
  const t1 = makeThread("t1", p.id, { title: "Chat", state: "idle" });
  const { ThreadView } = await loadViews();
  let refuseNext = false;
  const script = scriptedClient({
    projects: [p],
    threads: [t1],
    onSend: (params) => {
      if (refuseNext) {
        refuseNext = false;
        throw new SessionsError(
          "invalid",
          "Message text must be between 1 and 20000 characters.",
        );
      }
      const isRunning = params.text.startsWith("Queued");
      return {
        queued: isRunning,
        message: {
          id: params.clientMsgId,
          threadId: params.id,
          text: params.text,
          attachments: [],
          options: params.options ?? { access: "edit" },
          state: isRunning ? "queued" : "started",
          createdAt: NOW,
        },
      };
    },
  });
  const store = createSessionsStore(script.client);
  await store.start();
  await store.openThread("t1");

  const dom = fakeDom();
  dom.install();
  readableText();
  let root: { unmount(): void } | undefined;
  try {
    const { createRoot } = await import("react-dom/client");
    const mounted = createRoot(dom.container as unknown as Element);
    root = mounted;
    await act(async () => {
      mounted.render(
        createElement(
          I18nContext.Provider,
          { value: i18nValue("en") },
          createElement(SessionsProvider, { store }, createElement(ThreadView)),
        ),
      );
    });

    const container = dom.container as unknown as Fake;
    const sendButton = () =>
      find(container, (n) => attr(n, "data-slot") === "composer-send");
    const textarea = () => find(container, (n) => n.tagName === "textarea");

    // Disabled when empty.
    assert.equal(attr(sendButton(), "disabled"), "");

    // Type text -> enabled.
    await act(async () => {
      const ta = textarea()!;
      Object.assign(ta, { value: "Hello" });
      dom.dispatch(ta, "input");
    });
    assert.equal(attr(sendButton(), "disabled"), undefined);

    // Shift+Enter does not send.
    await act(async () => {
      dom.dispatch(textarea()!, "keydown", { key: "Enter", shiftKey: true });
    });
    assert.equal(script.sent.length, 0);

    // IME composing Enter does not send.
    await act(async () => {
      dom.dispatch(textarea()!, "keydown", {
        key: "Enter",
        isComposing: true,
      });
    });
    assert.equal(script.sent.length, 0);

    // Plain Enter sends.
    await act(async () => {
      dom.dispatch(textarea()!, "keydown", { key: "Enter" });
      await Promise.resolve();
    });
    assert.deepEqual(script.sent, [{ threadId: "t1", text: "Hello" }]);
    assert.equal(textarea()!.value, "");

    // While a turn runs, Stop is shown AND Send stays enabled when there is text; Enter queues it.
    await act(async () => {
      script.pushThread({ ...t1, state: "running" });
    });
    assert.ok(
      find(container, (n) => attr(n, "data-slot") === "composer-stop"),
      "Stop button shown while running",
    );
    assert.equal(attr(sendButton(), "disabled"), "");

    await act(async () => {
      const ta = textarea()!;
      Object.assign(ta, { value: "Queued follow-up" });
      dom.dispatch(ta, "input");
    });
    assert.equal(attr(sendButton(), "disabled"), undefined);

    await act(async () => {
      dom.dispatch(textarea()!, "keydown", { key: "Enter" });
      await Promise.resolve();
    });
    assert.equal(script.sent.length, 2);
    assert.equal(script.sent[1].text, "Queued follow-up");
    assert.equal(textarea()!.value, "");
    const chips = collect(container).filter(
      (n) => attr(n, "data-slot") === "queued-text",
    );
    assert.deepEqual(
      chips.map((c) => textOf(c)),
      ["Queued follow-up"],
    );

    // When the engine refuses to queue, its sentence appears under the composer and the text stays in the box.
    refuseNext = true;
    await act(async () => {
      const ta = textarea()!;
      Object.assign(ta, { value: "Too big message" });
      dom.dispatch(ta, "input");
    });
    await act(async () => {
      dom.dispatch(textarea()!, "keydown", { key: "Enter" });
      await Promise.resolve();
    });
    assert.equal(textarea()!.value, "Too big message");
    assert.equal(
      textOf(find(container, (n) => attr(n, "data-slot") === "composer-error")),
      "Message text must be between 1 and 20000 characters.",
    );
    // Nothing new added to the queue.
    assert.equal(
      collect(container).filter((n) => attr(n, "data-slot") === "queued-item")
        .length,
      1,
    );
  } finally {
    if (root) await act(async () => root!.unmount());
    dom.uninstall();
    store.dispose();
  }
});

test("scrolling keeps bottom in view when at bottom, and stays put with Jump to latest pill when scrolled up", async () => {
  const p = makeProject("p1", "relay");
  const t1 = makeThread("t1", p.id, { title: "Long", state: "running" });
  const { ThreadView } = await loadViews();
  const script = scriptedClient({
    projects: [p],
    threads: [t1],
    itemsByThread: {
      t1: [
        {
          id: "u1",
          threadId: "t1",
          seq: 1,
          turn: 1,
          status: "completed",
          type: "user-message",
          text: "Start",
          attachments: [],
          createdAt: NOW,
          updatedAt: NOW,
        },
      ],
    },
  });
  const store = createSessionsStore(script.client);
  await store.start();
  await store.openThread("t1");

  const dom = fakeDom();
  dom.install();
  readableText();
  let root: { unmount(): void } | undefined;
  try {
    const { createRoot } = await import("react-dom/client");
    const mounted = createRoot(dom.container as unknown as Element);
    root = mounted;
    await act(async () => {
      mounted.render(
        createElement(
          I18nContext.Provider,
          { value: i18nValue("en") },
          createElement(SessionsProvider, { store }, createElement(ThreadView)),
        ),
      );
    });

    const container = dom.container as unknown as Fake;
    const scroller = find(
      container,
      (n) => attr(n, "data-slot") === "timeline-scroller",
    )!;
    assert.ok(scroller, "timeline scroller exists");

    const fireScroll = () => {
      const event = {
        type: "scroll",
        target: scroller,
        currentTarget: scroller,
        timeStamp: 0,
        preventDefault() {},
        stopPropagation() {},
      };
      const own =
        (scroller.listeners as
          | Array<{ type: string; listener: (e: unknown) => void }>
          | undefined) ?? [];
      for (const entry of own) {
        if (entry.type === "scroll") entry.listener(event);
      }
      dom.dispatch(scroller, "scroll");
    };

    // Simulate user at bottom: scrollHeight=500, clientHeight=300, scrollTop=200.
    Object.assign(scroller, {
      scrollHeight: 500,
      clientHeight: 300,
      scrollTop: 200,
    });
    await act(async () => {
      fireScroll();
    });

    // New approval card arrives while at bottom -> view follows to the new bottom, no pill.
    scroller.scrollHeight = 800;
    await act(async () => {
      script.pushItem({
        id: "ap1",
        threadId: "t1",
        seq: 2,
        turn: 1,
        status: "in-progress",
        type: "approval",
        tool: "bash",
        detail: "echo hi",
        options: [{ id: "o1", choice: "allow-once" }],
        createdAt: NOW,
        updatedAt: NOW,
      });
    });
    assert.equal(scroller.scrollTop, 800);
    assert.equal(
      find(container, (n) => attr(n, "data-slot") === "jump-to-latest"),
      undefined,
    );

    // User scrolls up away from the bottom.
    scroller.scrollTop = 100;
    await act(async () => {
      fireScroll();
    });

    // Another item arrives while scrolled up -> scrollTop does NOT move, and Jump to latest pill appears!
    scroller.scrollHeight = 1100;
    await act(async () => {
      script.pushItem({
        id: "ap2",
        threadId: "t1",
        seq: 3,
        turn: 1,
        status: "in-progress",
        type: "approval",
        tool: "bash",
        detail: "rm -rf /tmp/demo",
        options: [{ id: "o2", choice: "allow-once" }],
        createdAt: NOW,
        updatedAt: NOW,
      });
    });
    assert.equal(scroller.scrollTop, 100);
    const pill = find(
      container,
      (n) => attr(n, "data-slot") === "jump-to-latest",
    );
    assert.ok(pill, "Jump to latest pill shown");

    // Clicking the pill jumps to the latest bottom and hides the pill.
    await act(async () => {
      dom.dispatch(pill, "click", { detail: 1 });
    });
    assert.equal(scroller.scrollTop, 1100);
    assert.equal(
      find(container, (n) => attr(n, "data-slot") === "jump-to-latest"),
      undefined,
    );
  } finally {
    if (root) await act(async () => root!.unmount());
    dom.uninstall();
    store.dispose();
  }
});

test("polite live region announces finished, needs approval, and needs an answer on open thread transitions", async () => {
  const { ThreadView } = await loadViews();
  const client = createDemoClient({ stepMs: 0, seed: false });
  const store = createSessionsStore(client);
  await store.start();
  const { project } = await client.call("project.add", { path: "/tmp/live" });
  const { thread } = await client.call("thread.create", {
    projectId: project.id,
    agent: "claude",
    access: "ask",
    title: "Live test",
  });
  await store.openThread(thread.id);

  const dom = fakeDom();
  dom.install();
  readableText();
  let root: { unmount(): void } | undefined;
  try {
    const { createRoot } = await import("react-dom/client");
    const mounted = createRoot(dom.container as unknown as Element);
    root = mounted;
    await act(async () => {
      mounted.render(
        createElement(
          I18nContext.Provider,
          { value: i18nValue("en") },
          createElement(SessionsProvider, { store }, createElement(ThreadView)),
        ),
      );
    });
    const container = dom.container as unknown as Fake;
    const live = () =>
      find(container, (n) => attr(n, "data-slot") === "sessions-live-region");

    assert.equal(textOf(live()), "");

    await act(async () => {
      await store.send(thread.id, "ask bash\nsay done");
      await new Promise((resolve) => setTimeout(resolve, 20));
    });
    assert.equal(textOf(live()), "Needs approval");

    const approval = store
      .getSnapshot()
      .openThread?.items.find((item) => item.type === "approval");
    assert.ok(approval);
    await act(async () => {
      await store.answerApproval(thread.id, approval.id, "allow-once");
      await new Promise((resolve) => setTimeout(resolve, 20));
    });
    assert.equal(textOf(live()), "The agent finished");
  } finally {
    if (root) await act(async () => root!.unmount());
    dom.uninstall();
    store.dispose();
    client.shutdown();
  }
});

test("open thread is marked read on open and turn completion when visible, but stays unread when another thread is open or page is hidden", async () => {
  const p = makeProject("p1", "relay");
  const tUnread = makeThread("t-unread", p.id, {
    title: "Unread on open",
    state: "idle",
    unread: true,
  });
  const tOther = makeThread("t-other", p.id, {
    title: "Other thread",
    state: "running",
    unread: false,
  });
  const { ThreadView } = await loadViews();
  const script = scriptedClient({
    projects: [p],
    threads: [tUnread, tOther],
  });
  const store = createSessionsStore(script.client);
  await store.start();

  const dom = fakeDom();
  dom.install();
  readableText();
  let root: { unmount(): void } | undefined;
  try {
    const { createRoot } = await import("react-dom/client");
    const mounted = createRoot(dom.container as unknown as Element);
    root = mounted;
    await act(async () => {
      mounted.render(
        createElement(
          I18nContext.Provider,
          { value: i18nValue("en") },
          createElement(SessionsProvider, { store }, createElement(ThreadView)),
        ),
      );
    });

    // 1. Opening an unread thread while visible marks it read (`thread.update` with unread: false).
    await act(async () => {
      await store.openThread("t-unread");
    });
    assert.deepEqual(script.updates, [{ id: "t-unread", unread: false }]);
    assert.equal(
      store.getSnapshot().threads.find((t) => t.id === "t-unread")?.unread,
      false,
    );

    // 2. When the open thread runs and completes while visible, it is marked read immediately.
    await act(async () => {
      script.pushThread({ ...tUnread, state: "running", unread: false });
    });
    await act(async () => {
      script.pushThread({ ...tUnread, state: "idle", unread: true, turn: 2 });
    });
    assert.deepEqual(script.updates, [
      { id: "t-unread", unread: false },
      { id: "t-unread", unread: false },
    ]);
    assert.equal(
      store.getSnapshot().threads.find((t) => t.id === "t-unread")?.unread,
      false,
    );

    // 3. Another thread completing while t-unread is open stays unread until opened.
    await act(async () => {
      script.pushThread({ ...tOther, state: "idle", unread: true, turn: 2 });
    });
    assert.equal(script.updates.length, 2);
    assert.equal(
      store.getSnapshot().threads.find((t) => t.id === "t-other")?.unread,
      true,
    );

    // 4. Open thread completing while document is hidden stays unread until opened while visible.
    await act(async () => {
      script.pushThread({ ...tUnread, state: "running", unread: false });
    });
    dom.setVisibility("hidden");
    await act(async () => {
      script.pushThread({ ...tUnread, state: "idle", unread: true, turn: 3 });
    });
    assert.equal(script.updates.length, 2);
    assert.equal(
      store.getSnapshot().threads.find((t) => t.id === "t-unread")?.unread,
      true,
    );

    // Once visible again, opening t-other marks t-other read, and re-opening t-unread marks t-unread read.
    dom.setVisibility("visible");
    await act(async () => {
      await store.openThread("t-other");
    });
    assert.deepEqual(script.updates[2], { id: "t-other", unread: false });
    assert.equal(
      store.getSnapshot().threads.find((t) => t.id === "t-other")?.unread,
      false,
    );

    await act(async () => {
      await store.openThread("t-unread");
    });
    assert.deepEqual(script.updates[3], { id: "t-unread", unread: false });
    assert.equal(
      store.getSnapshot().threads.find((t) => t.id === "t-unread")?.unread,
      false,
    );
  } finally {
    if (root) await act(async () => root!.unmount());
    dom.uninstall();
    store.dispose();
  }
});

test("queued row renders under the approval bar as three chips plus '+n more' opening a popover with all", async () => {
  const p = makeProject("p1", "relay");
  const t1 = makeThread("t1", p.id, {
    title: "Queue chips",
    state: "waiting-approval",
  });
  const approval: Item = {
    id: "ap1",
    threadId: "t1",
    seq: 1,
    turn: 1,
    status: "in-progress",
    type: "approval",
    tool: "bash",
    detail: "npm test",
    options: [
      { id: "allow-once", choice: "allow-once" },
      { id: "deny", choice: "deny" },
    ],
    createdAt: NOW,
    updatedAt: NOW,
  };
  const queued: Message[] = [
    "First queued\nsecond line hidden",
    "Second queued",
    "Third queued",
    "Fourth queued",
    "Fifth queued",
  ].map((text, index) => ({
    id: `q-${index + 1}`,
    threadId: "t1",
    text,
    attachments: [],
    options: { access: "edit" },
    state: "queued",
    createdAt: NOW + index,
  }));

  const { ThreadView } = await loadViews();
  const script = scriptedClient({
    projects: [p],
    threads: [t1],
    itemsByThread: { t1: [approval] },
    queuedByThread: { t1: queued },
  });
  const store = createSessionsStore(script.client);
  await store.start();
  await store.openThread("t1");

  const dom = fakeDom();
  dom.install();
  readableText();
  const doc = globalThis.document as unknown as Record<string, unknown>;
  const win = globalThis.window as unknown as Record<string, unknown>;
  const createElementOrig = doc.createElement as (tag: string) => Fake;
  let activeEl: Fake | null = null;
  const enhance = (el: Fake): Fake => {
    if (typeof el.focus !== "function") {
      el.focus = () => {
        activeEl = el;
      };
      el.blur = () => {
        if (activeEl === el) activeEl = null;
      };
      el.contains = (other: Fake | null) => {
        for (let cur = other; cur; cur = (cur.parentNode as Fake) ?? null) {
          if (cur === el) return true;
        }
        return false;
      };
      el.getAttribute = (name: string) =>
        (el.attributes as Map<string, string>).get(name) ?? null;
      el.hasAttribute = (name: string) =>
        (el.attributes as Map<string, string>).has(name);
      el.matches = () => false;
      el.querySelector = () => null;
      el.querySelectorAll = () => [];
      Object.defineProperty(el, "children", {
        configurable: true,
        get: () =>
          (el.childNodes as Fake[]).filter((child) => child.nodeType === 1),
      });
      Object.defineProperty(el, "parentElement", {
        configurable: true,
        get: () => el.parentNode ?? null,
      });
      el.remove = () => {
        (
          el.parentNode as { removeChild?: (c: Fake) => void } | null
        )?.removeChild?.(el);
      };
      el.insertAdjacentElement = (position: string, inserted: Fake) => {
        if (position === "afterbegin") {
          (el.insertBefore as (c: Fake, b: Fake | null) => Fake)(
            inserted,
            el.childNodes[0] ?? null,
          );
        } else {
          (el.appendChild as (c: Fake) => Fake)(inserted);
        }
        return inserted;
      };
      el.dispatchEvent = (event: { type: string }) => {
        const listeners =
          (el.listeners as
            | Array<{ type: string; listener: (e: unknown) => void }>
            | undefined) ?? [];
        for (const entry of [...listeners]) {
          if (entry.type === event.type) entry.listener(event);
        }
        return true;
      };
    }
    return el;
  };
  doc.createElement = (tag: string) => enhance(createElementOrig(tag));
  const head = enhance(createElementOrig("head"));
  const body = enhance(createElementOrig("body"));
  const rootEl = enhance(dom.container as unknown as Fake);
  (body.appendChild as (c: Fake) => void)(rootEl);
  Object.defineProperty(doc, "head", { configurable: true, value: head });
  Object.defineProperty(doc, "body", { configurable: true, value: body });
  doc.getElementsByTagName = (tag: string) => {
    const lower = tag.toLowerCase();
    if (lower === "head") return [head];
    if (lower === "body") return [body];
    return collect(body).filter((n) => n.tagName === lower);
  };
  doc.createDocumentFragment = () => enhance(createElementOrig("#fragment"));
  Object.defineProperty(doc, "activeElement", {
    configurable: true,
    get: () => activeEl ?? body,
  });
  doc.contains = (other: Fake | null) =>
    (body.contains as (n: Fake | null) => boolean)(other);
  doc.querySelector = () => null;
  doc.querySelectorAll = () => [];
  doc.createTreeWalker = (
    root: Fake,
    _whatToShow?: number,
    filter?: { acceptNode?: (node: Fake) => number } | ((node: Fake) => number),
  ) => {
    const accept = typeof filter === "function" ? filter : filter?.acceptNode;
    const nodes = collect(root)
      .slice(1)
      .filter((n) => n.nodeType === 1 && (!accept || accept(n) === 1));
    let idx = -1;
    return {
      currentNode: root,
      nextNode() {
        idx += 1;
        if (idx >= nodes.length) return null;
        this.currentNode = nodes[idx];
        return this.currentNode;
      },
    };
  };

  const prevGlobals = {
    ResizeObserver: (globalThis as Record<string, unknown>).ResizeObserver,
    MutationObserver: (globalThis as Record<string, unknown>).MutationObserver,
    DocumentFragment: (globalThis as Record<string, unknown>).DocumentFragment,
    HTMLElement: (globalThis as Record<string, unknown>).HTMLElement,
    HTMLInputElement: (globalThis as Record<string, unknown>).HTMLInputElement,
    Element: (globalThis as Record<string, unknown>).Element,
    Node: (globalThis as Record<string, unknown>).Node,
    SVGElement: (globalThis as Record<string, unknown>).SVGElement,
    NodeFilter: (globalThis as Record<string, unknown>).NodeFilter,
  };
  class FakeResizeObserver {
    observe() {}
    unobserve() {}
    disconnect() {}
  }
  class FakeMutationObserver {
    observe() {}
    disconnect() {}
    takeRecords() {
      return [];
    }
  }
  const fakeCtor = (rootEl as unknown as { constructor: unknown }).constructor;
  const nodeFilter = {
    SHOW_ELEMENT: 1,
    FILTER_ACCEPT: 1,
    FILTER_REJECT: 2,
    FILTER_SKIP: 3,
  };
  const extraGlobals = {
    ResizeObserver: FakeResizeObserver,
    MutationObserver: FakeMutationObserver,
    DocumentFragment: class {},
    HTMLElement: fakeCtor,
    HTMLInputElement: class {},
    Element: fakeCtor,
    Node: fakeCtor,
    SVGElement: class {},
    NodeFilter: nodeFilter,
  };
  Object.assign(globalThis, extraGlobals);
  Object.assign(win, extraGlobals);

  const dispatchAny = (target: Fake, type: string, init = {}) => {
    const event = {
      type,
      target,
      currentTarget: target,
      relatedTarget: null,
      timeStamp: 0,
      defaultPrevented: false,
      preventDefault() {
        this.defaultPrevented = true;
      },
      stopPropagation() {},
      ...init,
    };
    for (const host of [rootEl, body]) {
      const listeners =
        (host.listeners as
          | Array<{
              type: string;
              listener: (e: unknown) => void;
              capture: boolean;
            }>
          | undefined) ?? [];
      const matched = listeners.filter((l) => l.type === type);
      for (const l of [
        ...matched.filter((h) => h.capture),
        ...matched.filter((h) => !h.capture),
      ]) {
        l.listener(event);
      }
    }
  };

  let root: { unmount(): void } | undefined;
  try {
    const { createRoot } = await import("react-dom/client");
    const mounted = createRoot(rootEl as unknown as Element);
    root = mounted;
    await act(async () => {
      mounted.render(
        createElement(
          I18nContext.Provider,
          { value: i18nValue("en") },
          createElement(SessionsProvider, { store }, createElement(ThreadView)),
        ),
      );
    });

    const dock = find(rootEl, (n) => attr(n, "data-slot") === "composer-dock")!;
    const dockNodes = collect(dock);
    const approvalIdx = dockNodes.findIndex(
      (n) => attr(n, "data-slot") === "approval-bar",
    );
    const queuedIdx = dockNodes.findIndex(
      (n) => attr(n, "data-slot") === "queued-messages",
    );
    assert.ok(approvalIdx >= 0, "approval bar rendered");
    assert.ok(queuedIdx > approvalIdx, "queued row renders under approval bar");

    // First three chips in order, plus "+2 more".
    const chips = collect(dock).filter(
      (n) => attr(n, "data-slot") === "queued-text",
    );
    assert.deepEqual(
      chips.map((c) => textOf(c)),
      ["First queued", "Second queued", "Third queued"],
    );
    const moreBtn = find(dock, (n) => attr(n, "data-slot") === "queued-more")!;
    assert.ok(moreBtn, "+2 more trigger rendered");
    assert.equal(textOf(moreBtn), "+2 more");

    // Clicking "+2 more" opens the popover with all 5 queued messages in order.
    await act(async () => {
      dispatchAny(moreBtn, "click", { detail: 1 });
    });
    const popover = find(
      body,
      (n) => attr(n, "data-slot") === "queued-popover",
    );
    assert.ok(popover, "queued popover opened");
    const popoverTexts = collect(popover)
      .filter((n) => attr(n, "data-slot") === "queued-popover-text")
      .map((n) => textOf(n));
    assert.deepEqual(popoverTexts, [
      "First queued",
      "Second queued",
      "Third queued",
      "Fourth queued",
      "Fifth queued",
    ]);

    // Removing the fourth item from the popover calls queue.remove and updates "+2 more" to "+1 more".
    const popoverRemoveBtns = collect(popover).filter(
      (n) => attr(n, "data-slot") === "queued-popover-remove",
    );
    await act(async () => {
      dispatchAny(popoverRemoveBtns[3], "click", { detail: 1 });
      await Promise.resolve();
    });
    assert.deepEqual(script.queueRemovals, [
      { threadId: "t1", messageId: "q-4" },
    ]);
    assert.equal(
      textOf(find(dock, (n) => attr(n, "data-slot") === "queued-more")),
      "+1 more",
    );
  } finally {
    if (root) await act(async () => root!.unmount());
    for (const [key, value] of Object.entries(prevGlobals)) {
      if (value === undefined) {
        Reflect.deleteProperty(globalThis, key);
      } else {
        (globalThis as Record<string, unknown>)[key] = value;
      }
    }
    dom.uninstall();
    store.dispose();
  }
});

test("Up and Down step through thread message history and back to the draft, editing leaves history, and IME or non-first line never moves history", async () => {
  const p = makeProject("p1", "relay");
  const t1 = makeThread("t1", p.id, { title: "History", state: "idle" });
  const items: Item[] = [
    {
      id: "u1",
      threadId: "t1",
      seq: 1,
      turn: 1,
      status: "completed",
      type: "user-message",
      text: "First prompt",
      attachments: [],
      createdAt: NOW - 30_000,
      updatedAt: NOW - 30_000,
    },
    {
      id: "a1",
      threadId: "t1",
      seq: 2,
      turn: 1,
      status: "completed",
      type: "assistant-message",
      text: "Assistant reply ignored by history",
      truncated: false,
      createdAt: NOW - 25_000,
      updatedAt: NOW - 25_000,
    },
    {
      id: "u2",
      threadId: "t1",
      seq: 3,
      turn: 2,
      status: "completed",
      type: "user-message",
      text: "Line A\nLine B",
      attachments: [],
      createdAt: NOW - 20_000,
      updatedAt: NOW - 20_000,
    },
    {
      id: "u3",
      threadId: "t1",
      seq: 4,
      turn: 3,
      status: "completed",
      type: "user-message",
      text: "Latest prompt",
      attachments: [],
      createdAt: NOW - 10_000,
      updatedAt: NOW - 10_000,
    },
  ];

  // Also verify the 50-entry history cap directly.
  const manyItems: Item[] = Array.from({ length: 60 }, (_, idx) => ({
    id: `m-${idx}`,
    threadId: "t1",
    seq: idx + 1,
    turn: idx + 1,
    status: "completed",
    type: "user-message",
    text: `Prompt ${idx + 1}`,
    attachments: [],
    createdAt: NOW + idx,
    updatedAt: NOW + idx,
  }));
  const capped = threadHistory(manyItems);
  assert.equal(capped.length, 50);
  assert.equal(capped[0], "Prompt 60");
  assert.equal(capped[49], "Prompt 11");

  const { ThreadView } = await loadViews();
  const script = scriptedClient({
    projects: [p],
    threads: [t1],
    itemsByThread: { t1: items },
  });
  const store = createSessionsStore(script.client);
  await store.start();
  await store.openThread("t1");

  const dom = fakeDom();
  dom.install();
  readableText();
  let root: { unmount(): void } | undefined;
  try {
    const { createRoot } = await import("react-dom/client");
    const mounted = createRoot(dom.container as unknown as Element);
    root = mounted;
    await act(async () => {
      mounted.render(
        createElement(
          I18nContext.Provider,
          { value: i18nValue("en") },
          createElement(SessionsProvider, { store }, createElement(ThreadView)),
        ),
      );
    });

    const container = dom.container as unknown as Fake;
    const textarea = () => find(container, (n) => n.tagName === "textarea")!;

    // No history move while IME is composing.
    Object.assign(textarea(), { selectionStart: 0, selectionEnd: 0 });
    await act(async () => {
      dom.dispatch(textarea(), "keydown", {
        key: "ArrowUp",
        isComposing: true,
      });
    });
    assert.equal(textarea().value, "");

    // Up recalls newest user message first, then the multiline one before it.
    await act(async () => {
      dom.dispatch(textarea(), "keydown", { key: "ArrowUp" });
    });
    assert.equal(textarea().value, "Latest prompt");

    // While in history, composing Up or Down also does nothing.
    await act(async () => {
      dom.dispatch(textarea(), "keydown", {
        key: "ArrowUp",
        isComposing: true,
      });
      dom.dispatch(textarea(), "keydown", {
        key: "ArrowDown",
        isComposing: true,
      });
    });
    assert.equal(textarea().value, "Latest prompt");

    await act(async () => {
      dom.dispatch(textarea(), "keydown", { key: "ArrowUp" });
    });
    assert.equal(textarea().value, "Line A\nLine B");

    // Moving the caret off the first line prevents Up from stepping history.
    Object.assign(textarea(), { selectionStart: 10, selectionEnd: 10 });
    await act(async () => {
      dom.dispatch(textarea(), "keydown", { key: "ArrowUp" });
    });
    assert.equal(textarea().value, "Line A\nLine B");

    // Back on the first line -> Up steps to "First prompt".
    Object.assign(textarea(), { selectionStart: 3, selectionEnd: 3 });
    await act(async () => {
      dom.dispatch(textarea(), "keydown", { key: "ArrowUp" });
    });
    assert.equal(textarea().value, "First prompt");

    // Down steps forward through history and ends back at the empty draft.
    await act(async () => {
      dom.dispatch(textarea(), "keydown", { key: "ArrowDown" });
    });
    assert.equal(textarea().value, "Line A\nLine B");

    await act(async () => {
      dom.dispatch(textarea(), "keydown", { key: "ArrowDown" });
    });
    assert.equal(textarea().value, "Latest prompt");

    await act(async () => {
      dom.dispatch(textarea(), "keydown", { key: "ArrowDown" });
    });
    assert.equal(textarea().value, "");

    // Editing recalled text leaves history so Up and Down no longer replace it.
    await act(async () => {
      dom.dispatch(textarea(), "keydown", { key: "ArrowUp" });
    });
    assert.equal(textarea().value, "Latest prompt");

    await act(async () => {
      const ta = textarea();
      Object.assign(ta, {
        value: "Latest prompt edited",
        selectionStart: 5,
        selectionEnd: 5,
      });
      dom.dispatch(ta, "input");
    });
    await act(async () => {
      dom.dispatch(textarea(), "keydown", { key: "ArrowUp" });
      dom.dispatch(textarea(), "keydown", { key: "ArrowDown" });
    });
    assert.equal(textarea().value, "Latest prompt edited");

    // Clearing back to empty and pressing ArrowUp with macOS/WKWebView IME keyCode 229 does nothing.
    await act(async () => {
      const ta = textarea();
      Object.assign(ta, { value: "", selectionStart: 0, selectionEnd: 0 });
      dom.dispatch(ta, "input");
    });
    await act(async () => {
      dom.dispatch(textarea(), "keydown", {
        key: "ArrowUp",
        keyCode: 229,
      });
    });
    assert.equal(textarea().value, "");
  } finally {
    if (root) await act(async () => root!.unmount());
    dom.uninstall();
    store.dispose();
  }
});
