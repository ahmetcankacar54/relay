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
import { demoSwatch } from "../src/sessions/client/demo-images";
import { fakeDom, find, readableText, textOf, type Fake } from "./fake-dom";
import { i18nValue } from "./i18n";
import { makeStorage, mountRadixDom } from "./radix-dom";
import { PROJECT_DEFAULTS_STORAGE_KEY } from "../src/sessions/lib/pickers";
import type { ThreadListProps } from "../src/sessions/view/ThreadList";

// `@radix-ui/react-use-layout-effect` checks `globalThis.document` once at module import time.
// Load Radix-backed view components lazily after `globalThis.document` exists so portals mount.
type Views = {
  ThreadList: typeof import("../src/sessions/view/ThreadList").ThreadList;
  ThreadView: typeof import("../src/sessions/view/ThreadView").ThreadView;
  ChangesPanel: typeof import("../src/sessions/view/ChangesPanel").ChangesPanel;
  StepRow: typeof import("../src/sessions/view/WorkGroup").StepRow;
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
      import("../src/sessions/view/ChangesPanel"),
      import("../src/sessions/view/WorkGroup"),
    ]).then(([list, view, changes, work]) => {
      if (!hadDoc) Reflect.deleteProperty(g, "document");
      if (!hadWin) Reflect.deleteProperty(g, "window");
      return {
        ThreadList: list.ThreadList,
        ThreadView: view.ThreadView,
        ChangesPanel: changes.ChangesPanel,
        StepRow: work.StepRow,
      };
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
    changes?: (
      threadId: string,
    ) =>
      | SessionsMethods["changes.get"]["result"]
      | Promise<SessionsMethods["changes.get"]["result"]>;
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
        case "changes.get": {
          const p = params as SessionsMethods["changes.get"]["params"];
          if (!initial.changes) {
            throw new SessionsError("invalid", "No changes scripted.");
          }
          return (await initial.changes(
            p.threadId,
          )) as SessionsMethods[M]["result"];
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

// ---------------------------------------------------------------------------------------------
// Diff block and Changes panel

test("a step's diff in the timeline renders the same elements, classes and text as before the block moved", async () => {
  const { StepRow } = await loadViews();
  const html = renderToStaticMarkup(
    createElement(
      I18nContext.Provider,
      { value: i18nValue("en") },
      createElement(StepRow, {
        defaultOpen: true,
        projectPath: "/p",
        item: {
          id: "s1",
          threadId: "t1",
          seq: 1,
          turn: 1,
          status: "completed",
          type: "tool-call",
          tool: "edit",
          title: "edit src/a.ts",
          truncated: false,
          diffs: [
            {
              path: "/p/src/a.ts",
              patch:
                "--- a/src/a.ts\n+++ b/src/a.ts\n@@ -1,3 +1,3 @@\n keep\n-old <img src=x>\n+new\n",
              added: 1,
              removed: 1,
            },
          ],
          createdAt: NOW,
          updatedAt: NOW,
        },
      }),
    ),
  );
  const block = html.slice(html.indexOf('<div data-slot="step-diff"'));
  // What the block drew before it moved to `DiffBlock.tsx` (its last, empty line aside).
  const before =
    '<div data-slot="step-diff" class="overflow-hidden rounded-sm border border-border bg-card">' +
    '<div class="flex items-center justify-between gap-2 border-b border-border bg-muted/60 px-2.5 py-1 text-2xs">' +
    '<span data-slot="diff-path" class="min-w-0 truncate font-mono text-foreground">src/a.ts</span>' +
    '<span class="flex shrink-0 items-center gap-1.5 font-mono tabular-nums">' +
    '<span class="text-ok-foreground">+1</span><span class="text-crit">-1</span></span></div>' +
    '<pre class="max-h-80 overflow-auto p-2 font-mono text-2xs leading-relaxed whitespace-pre text-foreground">' +
    '<span class="block px-1">--- a/src/a.ts</span>' +
    '<span class="block px-1">+++ b/src/a.ts</span>' +
    '<span class="block px-1 text-muted-foreground">@@ -1,3 +1,3 @@</span>' +
    '<span class="block px-1"> keep</span>' +
    '<span class="block px-1 bg-destructive/10 text-crit">-old &lt;img src=x&gt;</span>' +
    '<span class="block px-1 bg-ok/10 text-ok-foreground">+new</span>' +
    "</pre></div>";
  assert.ok(block.startsWith(before), block);
});

const LONG_LINES = 450;

/** Eight files: every status, a binary one, one over 400 lines, and a sixth block (closed). */
function richChanges(): SessionsMethods["changes.get"]["result"] {
  const long = Array.from(
    { length: LONG_LINES },
    (_, i) => `+long-line-${i + 1}`,
  );
  const file = (path: string, body: string[], header: string[] = []) =>
    [
      `diff --git a/${path} b/${path}`,
      ...header,
      `--- a/${path}`,
      `+++ b/${path}`,
      ...body,
    ].join("\n") + "\n";
  return {
    repository: true,
    hidden: false,
    files: [
      { path: "data/long.txt", status: "added", added: LONG_LINES, removed: 0 },
      {
        path: "src/new name.ts",
        oldPath: "src/old name.ts",
        status: "renamed",
        added: 1,
        removed: 1,
      },
      { path: "docs/gone.md", status: "deleted", added: 0, removed: 2 },
      { path: "docs/xss.md", status: "modified", added: 1, removed: 0 },
      { path: "assets/logo.png", status: "modified" },
      { path: "src/fifth.ts", status: "modified", added: 1, removed: 1 },
      { path: "src/sixth.ts", status: "modified", added: 1, removed: 1 },
      { path: "notes.txt", status: "untracked" },
    ],
    diff:
      file("data/long.txt", [`@@ -0,0 +1,${LONG_LINES} @@`, ...long]) +
      [
        "diff --git a/src/old name.ts b/src/new name.ts",
        "similarity index 90%",
        "rename from src/old name.ts",
        "rename to src/new name.ts",
        "--- a/src/old name.ts",
        "+++ b/src/new name.ts",
        "@@ -1 +1 @@",
        "-renamed-old",
        "+renamed-new",
        "",
      ].join("\n") +
      file("docs/gone.md", ["@@ -1,2 +0,0 @@", "-gone-1", "-gone-2"]) +
      file("docs/xss.md", [
        "@@ -1 +1,2 @@",
        " intro",
        "+<img src=x onerror=alert(1)>",
      ]) +
      "diff --git a/assets/logo.png b/assets/logo.png\nBinary files a/assets/logo.png and b/assets/logo.png differ\n" +
      file("src/fifth.ts", ["@@ -1 +1 @@", "-fifth-old", "+fifth-new"]) +
      file("src/sixth.ts", ["@@ -1 +1 @@", "-sixth-old", "+sixth-new"]),
    truncated: false,
  };
}

const EMPTY_CHANGES: SessionsMethods["changes.get"]["result"] = {
  repository: true,
  hidden: false,
  files: [],
  diff: "",
  truncated: false,
};

function editItem(path: string, line: string): Item {
  return {
    id: `edit-${path}`,
    threadId: "t1",
    seq: 2,
    turn: 1,
    status: "completed",
    type: "tool-call",
    tool: "edit",
    title: `edit ${path}`,
    truncated: false,
    diffs: [
      {
        path,
        patch: `--- a/${path}\n+++ b/${path}\n@@ -1 +1 @@\n-before\n+${line}\n`,
        added: 1,
        removed: 1,
      },
    ],
    createdAt: NOW,
    updatedAt: NOW,
  };
}

/** The panel of thread t1, drawn once its first fetch has settled (or not). */
async function changesPanelHtml(
  changes: (
    threadId: string,
  ) =>
    | SessionsMethods["changes.get"]["result"]
    | Promise<SessionsMethods["changes.get"]["result"]>,
  items: Item[] = [],
): Promise<string> {
  const { ChangesPanel } = await loadViews();
  const p = makeProject("p1", "relay");
  const script = scriptedClient({
    projects: [p],
    threads: [makeThread("t1", p.id)],
    itemsByThread: { t1: items },
    changes,
  });
  const store = createSessionsStore(script.client);
  await store.start();
  try {
    await store.openThread("t1");
    store.setChangesOpen("t1", true);
    await new Promise((resolve) => setTimeout(resolve, 0));
    return renderToStaticMarkup(
      createElement(
        I18nContext.Provider,
        { value: i18nValue("en") },
        createElement(
          SessionsProvider,
          { store },
          createElement(ChangesPanel, { threadId: "t1", onClose() {} }),
        ),
      ),
    );
  } finally {
    store.dispose();
  }
}

test("Changes button in the thread header shows the number of changed files once known", async () => {
  const { ThreadView } = await loadViews();
  const p = makeProject("p1", "relay");
  const script = scriptedClient({
    projects: [p],
    threads: [makeThread("t1", p.id)],
    changes: () => richChanges(),
  });
  const store = createSessionsStore(script.client);
  await store.start();
  const draw = () =>
    renderToStaticMarkup(
      createElement(
        I18nContext.Provider,
        { value: i18nValue("en") },
        createElement(SessionsProvider, { store }, createElement(ThreadView)),
      ),
    );
  try {
    await store.openThread("t1");
    const closed = draw();
    assert.match(closed, /data-slot="changes-button"[^>]*aria-pressed="false"/);
    assert.match(closed, />Changes</);
    assert.doesNotMatch(closed, /data-slot="changes-count"/);

    store.setChangesOpen("t1", true);
    await new Promise((resolve) => setTimeout(resolve, 0));
    const open = draw();
    assert.match(open, /data-slot="changes-button"[^>]*aria-pressed="true"/);
    assert.match(open, /data-slot="changes-count"[^>]*>8<\/span>/);
    assert.match(open, /<span class="sr-only">8 files<\/span>/);
  } finally {
    store.dispose();
  }
});

test("Changes panel lists files with status letters, counts, binary and untracked notes, and cuts long diffs", async () => {
  const html = await changesPanelHtml(() => richChanges());

  // Each status is a letter with a tooltip and screen-reader text, never colour alone.
  for (const [status, letter, label] of [
    ["added", "A", "Added"],
    ["modified", "M", "Modified"],
    ["deleted", "D", "Deleted"],
    ["renamed", "R", "Renamed"],
    ["untracked", "U", "Not in git yet"],
  ]) {
    assert.match(
      html,
      new RegExp(
        `data-change-status="${status}" title="${label}"[^>]*><span aria-hidden="true">${letter}</span><span class="sr-only">${label}</span>`,
      ),
      status,
    );
  }
  // The folder is muted, the name is not; a renamed file says where it was.
  assert.match(
    html,
    /<span class="min-w-0 truncate text-muted-foreground">src\/<\/span><span class="max-w-full shrink-0 truncate text-foreground">new name.ts<\/span>/,
  );
  assert.match(
    html,
    /title="src\/new name.ts · Renamed from src\/old name.ts"/,
  );
  // Counts, read aloud as words; a binary file says so; an untracked one has its note.
  assert.match(html, /\+450/);
  assert.match(html, /−2/);
  assert.match(html, /Lines: 450 added, 0 removed/);
  assert.match(html, />binary</);
  assert.match(
    html,
    /notes.txt<\/span><span class="shrink-0">New file, not in git yet/,
  );

  // The first five blocks are open; the sixth is folded.
  assert.match(html, /fifth-new/);
  assert.doesNotMatch(html, /sixth-new/);
  assert.match(html, /src\/<\/span><span[^>]*>sixth.ts</);

  // A block over 400 lines (its hunk header is one) shows the first 400 and offers the rest.
  assert.match(html, /long-line-399</);
  assert.doesNotMatch(html, /long-line-400</);
  assert.match(html, /Show all lines/);

  // Diff text is text: the markup in a line is escaped, never an element.
  assert.match(html, /\+&lt;img src=x onerror=alert\(1\)&gt;/);
  assert.doesNotMatch(html, /<img/);
  assert.doesNotMatch(html, /The rest was cut/);
});

test("Changes panel shows loading, failure, no change, not a repository, hidden and cut states", async () => {
  const loading = await changesPanelHtml(() => new Promise(() => {}));
  assert.equal(loading.match(/data-slot="skeleton"/g)?.length, 3);
  assert.match(loading, /aria-busy="true"/);
  assert.match(loading, /aria-label="Refresh changes"/);
  assert.match(loading, /aria-label="Close changes"/);
  assert.match(loading, /motion-safe:animate-spin/);

  const failed = await changesPanelHtml(() => {
    throw new SessionsError("internal", "git did not answer");
  });
  assert.match(
    failed,
    /Could not read the changes\.<\/span><button[^>]*>Try again</,
  );
  assert.doesNotMatch(failed, /data-slot="skeleton"/);
  assert.doesNotMatch(failed, /motion-safe:animate-spin/);

  const none = await changesPanelHtml(() => EMPTY_CHANGES);
  assert.match(none, /No changes since the last commit/);

  const notRepo = await changesPanelHtml(
    () => ({ ...EMPTY_CHANGES, repository: false }),
    [
      editItem("/tmp/relay/src/b.ts", "<b>bold?</b>"),
      editItem("/elsewhere/c.ts", "outside"),
    ],
  );
  assert.match(notRepo, /This folder is not a git repository\./);
  assert.match(notRepo, /Edited in this session/);
  assert.match(notRepo, /&lt;b&gt;bold\?&lt;\/b&gt;/);
  assert.doesNotMatch(notRepo, /<b>/);
  // Inside the project relative; outside it the real path.
  assert.match(notRepo, /src\/<\/span><span[^>]*>b.ts</);
  assert.match(notRepo, /\/elsewhere\/<\/span><span[^>]*>c.ts</);
  assert.ok(notRepo.indexOf("b.ts") < notRepo.indexOf("c.ts"), "newest last");

  const notRepoNoEdits = await changesPanelHtml(() => ({
    ...EMPTY_CHANGES,
    repository: false,
  }));
  assert.match(notRepoNoEdits, /Nothing edited in this session yet\./);

  const hidden = await changesPanelHtml(() => ({
    ...EMPTY_CHANGES,
    hidden: true,
  }));
  assert.match(
    hidden,
    /Relay does not read this repository’s changes: its own settings could run a program, or could not be checked\./,
  );

  const cut = await changesPanelHtml(() => ({
    ...richChanges(),
    truncated: true,
  }));
  assert.match(cut, /The rest was cut/);
});

test("Changes panel in the demo: a row opens its folded diff, Show all lines shows the rest, Close closes", async () => {
  const { ChangesPanel } = await loadViews();
  const client = createDemoClient({ stepMs: 0 });
  const store = createSessionsStore(client);
  const dom = fakeDom();
  dom.install();
  readableText();
  let root: { unmount(): void } | undefined;
  try {
    await store.start();
    await store.openThread("demo-thread-idle");
    store.setChangesOpen("demo-thread-idle", true);
    await new Promise((resolve) => setTimeout(resolve, 10));
    let closed = 0;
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
            createElement(ChangesPanel, {
              threadId: "demo-thread-idle",
              onClose() {
                closed += 1;
              },
            }),
          ),
        ),
      );
    });
    const container = dom.container as unknown as Fake;
    const text = () => textOf(container);
    // The canned answer plus the file the thread's edit step changed (the sixth block, folded).
    assert.match(text(), /format-time\.ts/);
    assert.match(text(), /New file, not in git yet/);
    assert.match(text(), /binary/);
    const nodes = collect(container);
    const editedRow = nodes.find(
      (n) =>
        n.tagName === "button" &&
        attr(n.parentNode as Fake, "data-slot") === "changes-row" &&
        textOf(n).includes("index.ts"),
    );
    assert.ok(editedRow, "the edited file has a row");
    const linesBefore = collect(container).filter(
      (n) => n.tagName === "pre",
    ).length;
    await act(async () => {
      dom.dispatch(editedRow, "click", { detail: 1 });
    });
    assert.equal(
      collect(container).filter((n) => n.tagName === "pre").length,
      linesBefore + 1,
      "clicking the row opens its block",
    );

    assert.doesNotMatch(text(), /"sku": "demo-0450"/);
    const showAll = collect(container).find(
      (n) => n.tagName === "button" && textOf(n) === "Show all lines",
    );
    assert.ok(showAll);
    await act(async () => {
      dom.dispatch(showAll, "click", { detail: 1 });
    });
    assert.match(text(), /"sku": "demo-0450"/);

    const close = collect(container).find(
      (n) => attr(n, "data-slot") === "changes-close",
    );
    assert.ok(close);
    await act(async () => {
      dom.dispatch(close, "click", { detail: 1 });
    });
    assert.equal(closed, 1);
  } finally {
    if (root) await act(async () => root!.unmount());
    dom.uninstall();
    store.dispose();
    client.shutdown();
  }
});

test("demo client answers changes.get for every panel state", async () => {
  const client = createDemoClient({ stepMs: 0 });
  try {
    const idle = await client.call("changes.get", {
      threadId: "demo-thread-idle",
    });
    assert.equal(idle.repository, true);
    assert.deepEqual(
      new Set(idle.files.map((f) => f.status)),
      new Set(["added", "modified", "deleted", "renamed", "untracked"]),
    );
    assert.ok(
      idle.files.some((f) => f.status !== "untracked" && f.added === undefined),
      "a binary file",
    );
    assert.ok(
      idle.files.some((f) => f.path === "src/sessions/store/index.ts"),
      "the thread's edit",
    );
    assert.equal(idle.truncated, false);

    const cut = await client.call("changes.get", {
      threadId: "demo-thread-question",
    });
    assert.equal(cut.truncated, true);

    const hidden = await client.call("changes.get", {
      threadId: "demo-thread-transport",
    });
    assert.equal(hidden.hidden, true);

    const outside = await client.call("changes.get", {
      threadId: "demo-thread-unread",
    });
    assert.equal(outside.repository, false);

    await assert.rejects(
      client.call("changes.get", { threadId: "demo-thread-failed" }),
      SessionsError,
    );

    const { thread } = await client.call("thread.create", {
      projectId: "demo-project-relay",
      agent: "claude",
      access: "edit",
    });
    const fresh = await client.call("changes.get", { threadId: thread.id });
    assert.deepEqual(fresh.files, []);
  } finally {
    client.shutdown();
  }
});

// ---- B2b: images in a message ----

/** A real small PNG of a few bytes, made here. */
const pngFile = (name: string, index = 0) =>
  new File([new Uint8Array(demoSwatch(index, 16))], name, {
    type: "image/png",
  });
const bytesFile = (name: string, bytes: Uint8Array, type = "image/png") =>
  new File([new Uint8Array(bytes)], name, { type });
/** A PNG whose header says `width` × `height`, without the picture. */
function pngHeader(width: number, height: number) {
  const bytes = new Uint8Array(33);
  bytes.set([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 13]);
  bytes.set([0x49, 0x48, 0x44, 0x52], 12);
  new DataView(bytes.buffer).setUint32(16, width);
  new DataView(bytes.buffer).setUint32(20, height);
  return bytes;
}
const pngHeaderFile = (name: string, width: number, height: number) =>
  bytesFile(name, pngHeader(width, height));
const animatedGif = () => {
  const frame = [
    0x21, 0xf9, 4, 0, 10, 0, 0, 0, 0x2c, 0, 0, 0, 0, 1, 0, 1, 0, 0, 2, 2, 0x44,
    0x01, 0,
  ];
  return new Uint8Array([
    ...[..."GIF89a"].map((c) => c.charCodeAt(0)),
    2,
    0,
    2,
    0,
    0x80,
    0,
    0,
    0,
    0,
    0,
    255,
    255,
    255,
    ...frame,
    ...frame,
    0x3b,
  ]);
};

async function imageHarness(
  options: {
    agent?: Thread["agent"];
    newSession?: boolean;
    seed?: (
      demo: ReturnType<typeof createDemoClient>,
      threadId: string,
    ) => Promise<void>;
  } = {},
) {
  const demo = createDemoClient({ stepMs: 1, seed: false });
  const { project } = await demo.call("project.add", { path: "/tmp/shots" });
  const threadId = options.newSession
    ? undefined
    : (
        await demo.call("thread.create", {
          projectId: project.id,
          agent: options.agent ?? "codex",
          access: "edit",
        })
      ).thread.id;
  if (threadId && options.seed) await options.seed(demo, threadId);

  const log: string[] = [];
  const removed: string[] = [];
  const sends: Array<SessionsMethods["thread.send"]["params"]> = [];
  const control: {
    failNextSend?: string;
    refuseNextAdd?: string;
    gate?: Promise<void>;
    svgFor?: string;
  } = {};
  const client: SessionsClient = {
    async call<M extends keyof SessionsMethods>(
      method: M,
      params: SessionsMethods[M]["params"],
    ): Promise<SessionsMethods[M]["result"]> {
      log.push(method);
      if (method === "attachment.remove") {
        removed.push((params as { id: string }).id);
      }
      if (method === "thread.send") {
        sends.push(params as SessionsMethods["thread.send"]["params"]);
        if (control.failNextSend) {
          const message = control.failNextSend;
          control.failNextSend = undefined;
          throw new SessionsError("busy", message);
        }
      }
      if (
        method === "attachment.get" &&
        (params as { id: string }).id === control.svgFor
      ) {
        // The engine says PNG; the bytes are an SVG.
        const svg = new TextEncoder().encode(
          '<svg xmlns="http://www.w3.org/2000/svg"><script>alert(1)</script></svg>',
        );
        return {
          attachment: {
            id: control.svgFor,
            threadId: threadId ?? "",
            name: "logo.png",
            mime: "image/png",
            bytes: svg.length,
          },
          data: Buffer.from(svg).toString("base64"),
        } as SessionsMethods[M]["result"];
      }
      return demo.call(method, params);
    },
    async addAttachment(id, file) {
      log.push("attachment.add");
      if (control.gate) await control.gate;
      if (control.refuseNextAdd) {
        const message = control.refuseNextAdd;
        control.refuseNextAdd = undefined;
        throw new SessionsError("invalid", message);
      }
      return demo.addAttachment(id, file);
    },
    subscribe: (listener) => demo.subscribe(listener),
  };
  const store = createSessionsStore(client);
  await store.start();
  if (threadId) await store.openThread(threadId);

  const { ThreadView } = await loadViews();
  // A new session starts with Codex here (Claude would first ask for an account).
  const storage = makeStorage();
  storage.setItem(
    PROJECT_DEFAULTS_STORAGE_KEY,
    JSON.stringify({ [project.id]: { agent: "codex" } }),
  );
  const env = mountRadixDom({ storage });
  const { createRoot } = await import("react-dom/client");
  const root = createRoot(env.rootEl as unknown as Element);
  await act(async () => {
    root.render(
      createElement(
        I18nContext.Provider,
        { value: i18nValue("en") },
        createElement(SessionsProvider, { store }, createElement(ThreadView)),
      ),
    );
  });

  const all = (name: string, within: Fake = env.body) =>
    collect(within).filter((n) => attr(n, "data-slot") === name);
  const slot = (name: string, within: Fake = env.body) => all(name, within)[0];
  const settle = () =>
    act(async () => {
      for (let i = 0; i < 6; i++) {
        await new Promise((resolve) => setTimeout(resolve, 5));
      }
    });
  const textarea = () => find(env.rootEl, (n) => n.tagName === "textarea")!;
  return {
    demo,
    store,
    env,
    threadId,
    log,
    removed,
    sends,
    control,
    all,
    slot,
    settle,
    textarea,
    thumbnails: () => all("composer-image", env.rootEl),
    errorLines: () =>
      all("composer-image-error", env.rootEl).map((n) => textOf(n)),
    notice: () => textOf(slot("composer-image-notice", env.rootEl)),
    send: () => slot("composer-send", env.rootEl)!,
    async pick(files: File[]) {
      const input = slot("composer-file-input", env.rootEl)!;
      assert.ok(input, "the composer has a file chooser");
      Object.assign(input, { type: "file", files, value: "" });
      await act(async () => {
        env.dispatch(input, "change");
      });
      await this.settle();
    },
    async paste(files: File[], text = "") {
      await act(async () => {
        env.dispatch(textarea(), "paste", {
          clipboardData: { files, getData: () => text },
        });
      });
      await this.settle();
    },
    async drop(files: File[]) {
      await act(async () => {
        env.dispatch(slot("composer", env.rootEl)!, "drop", {
          dataTransfer: { types: ["Files"], files },
        });
      });
      await this.settle();
    },
    async type(value: string) {
      await act(async () => {
        Object.assign(textarea(), { value });
        env.dispatch(textarea(), "input");
      });
    },
    async enter() {
      await act(async () => {
        env.dispatch(textarea(), "keydown", { key: "Enter" });
        await Promise.resolve();
      });
      await this.settle();
    },
    async unmount() {
      await act(async () => root.unmount());
      env.uninstall();
      store.dispose();
      demo.shutdown();
    },
  };
}

/**
 * The thread list over the demo engine, for continuing a session started elsewhere: `desktop`
 * says what the client is, `noImport` turns the agents' `import` off, and `intercept` answers a
 * call in place of the engine (return `undefined` to let it through).
 */
async function continueHarness(
  options: {
    desktop?: boolean;
    noImport?: boolean;
    /** Waits on the promise it returns before the call goes on. */
    before?: (method: keyof SessionsMethods) => Promise<void> | undefined;
    intercept?: (
      method: keyof SessionsMethods,
      params: unknown,
    ) => Promise<unknown> | undefined;
  } = {},
) {
  const demo = createDemoClient({ stepMs: 0 });
  const calls: Array<{ method: string; params: unknown }> = [];
  const client: SessionsClient = {
    async call<M extends keyof SessionsMethods>(
      method: M,
      params: SessionsMethods[M]["params"],
    ): Promise<SessionsMethods[M]["result"]> {
      calls.push({ method, params });
      const wait = options.before?.(method);
      if (wait) await wait;
      const answer = options.intercept?.(method, params);
      if (answer !== undefined) {
        return (await answer) as SessionsMethods[M]["result"];
      }
      const result = await demo.call(method, params);
      if (method === "agents.get" && options.noImport) {
        const { agents } = result as SessionsMethods["agents.get"]["result"];
        return {
          agents: agents.map((info) => ({
            ...info,
            capabilities: { ...info.capabilities, import: false },
          })),
        } as SessionsMethods[M]["result"];
      }
      return result;
    },
    addAttachment: (id, file) => demo.addAttachment(id, file),
    subscribe: (listener) => demo.subscribe(listener),
    ...(options.desktop === false ? {} : { desktop: true }),
  };
  const store = createSessionsStore(client);
  await store.start();

  const { ThreadList } = await loadViews();
  const env = mountRadixDom();
  const selected: Thread[] = [];
  const { createRoot } = await import("react-dom/client");
  const root = createRoot(env.rootEl as unknown as Element);
  await act(async () => {
    root.render(
      createElement(
        I18nContext.Provider,
        { value: i18nValue("en") },
        createElement(
          SessionsProvider,
          { store },
          createElement(
            ThreadList as (
              props: ThreadListProps,
            ) => ReturnType<typeof ThreadList>,
            {
              onSelectThread: (thread: Thread) => {
                selected.push(thread);
              },
            },
          ),
        ),
      ),
    );
  });

  const all = (name: string, within: Fake = env.body) =>
    collect(within).filter((n) => attr(n, "data-slot") === name);
  const slot = (name: string, within: Fake = env.body) => all(name, within)[0];
  const settle = () =>
    act(async () => {
      for (let i = 0; i < 6; i++) {
        await new Promise((resolve) => setTimeout(resolve, 5));
      }
    });
  const dialog = () => slot("continue-dialog");
  const search = () => slot("continue-search")!;
  const rows = () => all("continue-row");
  const button = (label: string, within: Fake = env.body) =>
    collect(within).find(
      (n) => n.tagName === "button" && textOf(n).trim() === label,
    );
  const click = async (node: Fake | undefined) => {
    assert.ok(node, "something to click");
    await act(async () => {
      env.dispatch(node, "click", { detail: 1 });
    });
    await settle();
  };
  return {
    store,
    env,
    calls,
    selected,
    all,
    slot,
    settle,
    dialog,
    search,
    rows,
    button,
    click,
    menuItems: () =>
      collect(env.body)
        .filter((n) => attr(n, "role") === "menuitem")
        .map((n) => textOf(n).trim()),
    async openMenu(project: string) {
      const trigger = find(
        env.rootEl,
        (n) => attr(n, "aria-label") === `${project} actions`,
      );
      assert.ok(trigger, `${project} has a menu`);
      await act(async () => {
        env.dispatch(trigger, "pointerdown", {
          button: 0,
          ctrlKey: false,
          pointerType: "mouse",
        });
      });
    },
    async openDialog(project: string) {
      await this.openMenu(project);
      const item = collect(env.body).find(
        (n) =>
          attr(n, "role") === "menuitem" &&
          textOf(n).trim() === "Continue a session…",
      );
      await click(item);
      assert.ok(dialog(), "the dialog opened");
    },
    async type(value: string) {
      await act(async () => {
        Object.assign(search(), { value });
        env.dispatch(search(), "input");
      });
    },
    async key(key: string) {
      await act(async () => {
        env.dispatch(search(), "keydown", { key });
        await Promise.resolve();
      });
      await settle();
    },
    async escape() {
      await act(async () => {
        env.pressKey("Escape");
      });
      await settle();
    },
    async unmount() {
      await act(async () => root.unmount());
      env.uninstall();
      store.dispose();
      demo.shutdown();
    },
  };
}

test("continue a session: the project menu offers it only when an agent imports and the client is the desktop", async () => {
  for (const [options, shown] of [
    [{}, true],
    [{ desktop: false }, false],
    [{ noImport: true }, false],
  ] as const) {
    const h = await continueHarness(options);
    try {
      await h.openMenu("relay");
      const items = h.menuItems();
      assert.ok(items.includes("Remove project"), JSON.stringify(items));
      assert.equal(
        items.includes("Continue a session…"),
        shown,
        JSON.stringify(options),
      );
    } finally {
      await h.unmount();
    }
  }
});

test("continue a session: skeleton rows, then one row per conversation with its time, account, Already here and the open-elsewhere mark; search filters by title", async () => {
  let release: () => void = () => {};
  const gate = new Promise<void>((resolve) => {
    release = resolve;
  });
  const h = await continueHarness({
    before: (method) => (method === "external.list" ? gate : undefined),
  });
  try {
    await h.openDialog("relay");
    const dialog = h.dialog()!;
    assert.equal(
      textOf(find(dialog, (n) => attr(n, "data-slot") === "dialog-title")!),
      "Continue a session",
    );
    assert.equal(
      textOf(h.slot("continue-project")!),
      "relay/Users/demo/projects/relay",
    );
    assert.equal(h.all("continue-skeleton").length, 3);
    assert.equal(h.rows().length, 0);
    release();
    await h.settle();

    assert.equal(h.all("continue-skeleton").length, 0);
    const rows = h.rows();
    assert.equal(rows.length, 5);
    const titles = rows.map((row) =>
      textOf(find(row, (n) => attr(n, "data-slot") === "continue-title")!),
    );
    assert.deepEqual(titles, [
      "Fix the flaky continuation-lab test on Windows",
      "Tidy the release notes for 0.28",
      "Add sessions client and store",
      "Sketch the phone layout for the Sessions page",
      titles[4],
    ]);
    assert.match(titles[4], /^Go through every place the gateway retries/);
    const meta = rows.map((row) =>
      textOf(find(row, (n) => attr(n, "data-slot") === "continue-meta")!),
    );
    assert.deepEqual(meta, [
      "1m ago",
      "5m ago · Work",
      "2h ago · Personal",
      "3h ago",
      "2d ago · Personal",
    ]);
    assert.deepEqual(
      rows.map((row) => attr(row, "data-agent")),
      ["codex", "claude", "claude", "antigravity", "claude"],
    );
    // Already here, and the amber mark with its tooltip and the same words for screen readers.
    assert.equal(h.all("continue-here").length, 1);
    assert.equal(textOf(h.slot("continue-here", rows[2])!), "Already here");
    const live = h.slot("continue-live", rows[0])!;
    assert.equal(attr(live, "data-variant"), "warn");
    assert.equal(
      attr(live, "title"),
      "It looks open in a terminal or another app right now.",
    );
    assert.match(textOf(live), /^Open in another program/);
    assert.equal(h.all("continue-live").length, 1);
    assert.equal(h.slot("continue-failed"), undefined);

    // The search filters by title as you type; nothing matching says so.
    await h.type("release NOTES");
    assert.deepEqual(
      h.rows().map((row) => attr(row, "data-native-id")),
      ["ext-claude-notes"],
    );
    await h.type("zzz");
    assert.equal(h.rows().length, 0);
    assert.match(textOf(h.dialog()!), /No matching sessions\./);
    await h.type("");
    assert.equal(h.rows().length, 5);
  } finally {
    await h.unmount();
  }
});

test("continue a session: an empty folder, a failed agent with Try again, a list that fails to load, and a title that is markup stays text", async () => {
  let failList = true;
  const h = await continueHarness({
    intercept: (method, params) => {
      if (method !== "external.list") return undefined;
      const { projectId } = params as { projectId: string };
      if (projectId === "demo-project-relay") {
        if (failList) {
          return Promise.reject(new SessionsError("busy", "Engine busy."));
        }
        return Promise.resolve({
          sessions: [
            {
              agent: "claude",
              nativeId: "x",
              title: '<img src=x onerror="alert(1)"><b>bold</b>',
              updatedAt: Date.now() - 10_000,
              live: false,
            },
          ],
          failed: [],
        });
      }
      return undefined;
    },
  });
  try {
    // Storefront: many rows and the failed line with its own Try again.
    await h.openDialog("storefront");
    assert.ok(h.rows().length > 40);
    const failed = h.slot("continue-failed")!;
    assert.equal(
      textOf(failed).replace("Try again", "").trim(),
      "Could not read Codex sessions",
    );
    const listCalls = () =>
      h.calls.filter((c) => c.method === "external.list").length;
    const before = listCalls();
    await h.click(h.button("Try again", failed));
    assert.equal(listCalls(), before + 1);
    assert.ok(h.slot("continue-failed"), "still failing after the retry");
    await h.escape();
    assert.equal(h.dialog(), undefined, "Esc closes the dialog");

    // Relay: the whole list fails, then Try again reads it.
    await h.openDialog("relay");
    assert.match(
      textOf(h.slot("continue-error")!),
      /Could not read the sessions of this folder/,
    );
    failList = false;
    await h.click(h.button("Try again", h.slot("continue-error")!));
    assert.equal(h.rows().length, 1);
    const title = h.slot("continue-title")!;
    assert.equal(textOf(title), '<img src=x onerror="alert(1)"><b>bold</b>');
    assert.equal(
      collect(h.dialog()!).some(
        (n) => n.tagName === "img" || n.tagName === "b",
      ),
      false,
    );
    assert.equal(textOf(h.slot("continue-meta")!), "now");
    await h.escape();

    // A project added later: nothing found for its folder.
    let project: Project | undefined;
    await act(async () => {
      project = await h.store.addProject("/tmp/empty-folder");
    });
    await h.settle();
    assert.ok(project);
    await h.openDialog(project.name);
    assert.equal(
      textOf(h.slot("continue-empty")!),
      "No sessions found for this folder",
    );
  } finally {
    await h.unmount();
  }
});

test("continue a session: Up, Down and Enter choose; Already here opens that thread; a live one asks first; a chosen one is imported and opened; a refusal stays in the dialog", async () => {
  let refuse: string | undefined;
  let releaseImport: () => void = () => {};
  let gateImport: Promise<void> | undefined;
  const h = await continueHarness({
    before: (method) => (method === "thread.import" ? gateImport : undefined),
    intercept: (method) =>
      method === "thread.import" && refuse
        ? Promise.reject(new SessionsError("invalid", refuse))
        : undefined,
  });
  const imports = () =>
    h.calls.filter((c) => c.method === "thread.import").map((c) => c.params);
  try {
    await h.openDialog("relay");
    const active = () =>
      h.rows().findIndex((row) => attr(row, "data-active") === "true");
    assert.equal(active(), 0);
    await h.key("ArrowDown");
    await h.key("ArrowDown");
    assert.equal(active(), 2);
    await h.key("ArrowUp");
    assert.equal(active(), 1);
    await h.key("ArrowUp");
    await h.key("ArrowUp");
    assert.equal(active(), 0, "Up stops at the first row");
    assert.equal(
      attr(h.search(), "aria-activedescendant"),
      attr(h.rows()[0], "id"),
    );

    // Already here: Enter opens that thread, imports nothing, and closes.
    await h.key("ArrowDown");
    await h.key("ArrowDown");
    await h.key("Enter");
    assert.equal(h.dialog(), undefined);
    assert.equal(h.store.getSnapshot().openThreadId, "demo-thread-idle");
    assert.deepEqual(imports(), []);
    assert.deepEqual(
      h.selected.map((t) => t.id),
      ["demo-thread-idle"],
    );

    // A live one asks first; Cancel and Esc go back to the list without importing.
    await h.openDialog("relay");
    await h.key("Enter");
    const confirm = () => h.slot("continue-confirm");
    assert.ok(confirm());
    assert.match(
      textOf(confirm()!),
      /This session looks open in another program\. Continuing it here while it is used there can mix the two up\./,
    );
    assert.match(textOf(confirm()!), /Fix the flaky continuation-lab test/);
    await h.click(h.slot("continue-confirm-cancel")!);
    assert.equal(confirm(), undefined);
    assert.ok(h.dialog());
    assert.equal(h.rows().length, 5);
    await h.key("Enter");
    assert.ok(confirm());
    await h.escape();
    assert.equal(confirm(), undefined, "Esc leaves the confirm");
    assert.ok(h.dialog(), "and keeps the dialog");
    assert.deepEqual(imports(), []);

    // A refusal stays in the dialog as a line, the list usable again.
    refuse = "This session is already a thread here (t-9).";
    await h.key("ArrowDown");
    await h.key("Enter");
    assert.equal(
      textOf(h.slot("continue-refusal")!),
      "This session is already a thread here (t-9).",
    );
    assert.equal(attr(h.slot("continue-refusal")!, "role"), "status");
    assert.ok(h.dialog());
    assert.equal(h.slot("continue-importing"), undefined);
    refuse = undefined;

    // While it runs: the row's spinner, the list inert; then the thread opens and the dialog closes.
    gateImport = new Promise<void>((resolve) => {
      releaseImport = resolve;
    });
    await h.click(h.rows()[0]);
    await h.click(h.slot("continue-confirm-accept")!);
    assert.ok(h.slot("continue-importing", h.rows()[0]));
    assert.equal(attr(h.slot("continue-list")!, "aria-busy"), "true");
    assert.notEqual(attr(h.slot("continue-list")!, "inert"), undefined);
    assert.equal(attr(h.search(), "disabled"), "");
    await h.click(h.rows()[1]);
    releaseImport();
    gateImport = undefined;
    await h.settle();

    assert.equal(h.dialog(), undefined);
    const lastImports = imports().slice(-1);
    assert.deepEqual(lastImports, [
      {
        projectId: "demo-project-relay",
        agent: "codex",
        nativeId: "ext-codex-flaky",
      },
    ]);
    const state = h.store.getSnapshot();
    const opened = state.threads.find((t) => t.nativeId === "ext-codex-flaky");
    assert.ok(opened, "the imported thread is in the list");
    assert.equal(state.openThreadId, opened.id);
    assert.equal(h.selected.at(-1)?.id, opened.id);
    assert.equal(state.openThread?.items.at(-1)?.type, "notice");
    assert.ok(
      find(
        h.env.rootEl,
        (n) =>
          attr(n, "data-slot") === "thread-row" &&
          attr(n, "data-thread-id") === opened.id,
      ),
      "a row for it",
    );

    // Enter on a Claude conversation sends its account.
    await h.openDialog("relay");
    await h.type("release notes");
    await h.key("Enter");
    assert.deepEqual(imports().slice(-1), [
      {
        projectId: "demo-project-relay",
        agent: "claude",
        nativeId: "ext-claude-notes",
        accountId: "demo-account-work",
      },
    ]);
    assert.equal(h.dialog(), undefined);
  } finally {
    await h.unmount();
  }
});

test("images: pick, paste and drop add thumbnails, Send waits for an upload, remove takes one back, a failed send keeps the row and a sent one clears it", async () => {
  const h = await imageHarness({ agent: "codex" });
  try {
    let release: () => void = () => {};
    h.control.gate = new Promise((resolve) => {
      release = resolve;
    });
    await h.pick([pngFile("one.png", 0), pngFile("two.png", 1)]);
    assert.deepEqual(
      h.thumbnails().map((n) => [attr(n, "title"), attr(n, "data-status")]),
      [
        ["one.png", "uploading"],
        ["two.png", "uploading"],
      ],
    );
    // Drawn from the chosen bytes as a data: address.
    for (const n of h.thumbnails()) {
      const img = find(n, (c) => c.tagName === "img");
      assert.match(attr(img, "src") ?? "", /^data:image\/png;base64,/);
    }
    // Send waits, and says why.
    assert.equal(attr(h.send(), "disabled"), "");
    assert.equal(
      attr(h.slot("composer-send-wrap", h.env.rootEl), "title"),
      "Wait until the images are added.",
    );
    await h.enter();
    assert.equal(h.sends.length, 0);

    release();
    h.control.gate = undefined;
    await h.settle();
    assert.deepEqual(
      h.thumbnails().map((n) => attr(n, "data-status")),
      ["ready", "ready"],
    );
    // Images alone can be sent.
    assert.equal(attr(h.send(), "disabled"), undefined);
    assert.equal(
      attr(h.slot("composer-send-wrap", h.env.rootEl), "title"),
      undefined,
    );

    // Paste and drop add the same way; text on the clipboard stays text.
    await h.paste([pngFile("pasted.png", 2)]);
    await h.drop([pngFile("dropped.png", 3)]);
    await h.paste([pngFile("ignored.png", 4)], "some text");
    assert.deepEqual(
      h.thumbnails().map((n) => attr(n, "title")),
      ["one.png", "two.png", "pasted.png", "dropped.png"],
    );
    assert.equal(h.log.filter((m) => m === "attachment.add").length, 4);

    // Remove: gone from the row and from the thread.
    const removeTwo = find(
      h.thumbnails()[1],
      (n) => attr(n, "data-slot") === "composer-image-remove",
    );
    assert.equal(attr(removeTwo, "aria-label"), "Remove two.png");
    await act(async () => {
      h.env.dispatch(removeTwo!, "click", { detail: 1 });
    });
    await h.settle();
    assert.deepEqual(
      h.thumbnails().map((n) => attr(n, "title")),
      ["one.png", "pasted.png", "dropped.png"],
    );
    assert.equal(h.removed.length, 1);

    // A send that fails keeps the row, as it keeps the text.
    h.control.failNextSend = "The engine is busy.";
    await h.type("Look at these");
    await h.enter();
    assert.equal(h.sends.length, 1);
    assert.equal(h.sends[0].attachments?.length, 3);
    assert.equal(h.thumbnails().length, 3);
    assert.equal(h.textarea().value, "Look at these");
    assert.equal(
      textOf(h.slot("composer-error", h.env.rootEl)),
      "The engine is busy.",
    );

    // Images only: the text is "(image)", the ids go out, the row empties.
    await h.type("");
    await h.enter();
    assert.equal(h.sends.length, 2);
    assert.equal(h.sends[1].text, "(image)");
    assert.equal(h.sends[1].attachments?.length, 3);
    assert.equal(h.thumbnails().length, 0);

    // The sent message shows its images in the timeline, drawn from attachment.get.
    await h.settle();
    const shown = h.all("message-image", h.env.rootEl);
    assert.equal(shown.length, 3);
    const opens = h.all("message-image-open", h.env.rootEl);
    assert.deepEqual(
      opens.map((n) => attr(n, "aria-label")),
      ["Open one.png", "Open pasted.png", "Open dropped.png"],
    );
    for (const n of opens) {
      const img = find(n, (c) => c.tagName === "img");
      assert.match(attr(img, "src") ?? "", /^data:image\/png;base64,/);
    }

    // Leaving the thread with unsent images asks nothing and removes them.
    await h.pick([pngFile("left.png", 1)]);
    assert.equal(h.thumbnails().length, 1);
    const before = h.removed.length;
    await act(async () => {
      h.store.closeThread();
    });
    await h.settle();
    assert.equal(h.removed.length, before + 1);
    assert.equal(h.thumbnails().length, 0);
  } finally {
    await h.unmount();
  }
});

test("images: each refusal has its own line, the engine's included, and more than five are not added", async () => {
  const h = await imageHarness({ agent: "claude" });
  try {
    await h.pick([
      bytesFile("report.png", new TextEncoder().encode("%PDF-1.7\n")),
      bytesFile(
        "icon.png",
        new TextEncoder().encode('<svg xmlns="http://www.w3.org/2000/svg"/>'),
      ),
      bytesFile("moving.gif", animatedGif(), "image/gif"),
      pngHeaderFile("wide.png", 9_000, 10),
    ]);
    await h.pick([
      pngHeaderFile("huge.png", 7_000, 7_000),
      bytesFile("cut.png", pngHeader(1, 1).slice(0, 20)),
    ]);
    const sixMb = new Uint8Array(6 * 1024 * 1024);
    sixMb.set(demoSwatch(0, 4));
    const elevenMb = new Uint8Array(11 * 1024 * 1024);
    elevenMb.set(demoSwatch(0, 4));
    await h.pick([
      bytesFile("big.png", sixMb),
      bytesFile("bigger.png", elevenMb),
    ]);
    h.control.refuseNextAdd = "The engine refused this image.";
    await h.pick([pngFile("engine.png")]);

    assert.deepEqual(h.errorLines(), [
      "report.png: Only PNG, JPEG, GIF and WebP images can be added.",
      "icon.png: Only PNG, JPEG, GIF and WebP images can be added.",
      "moving.gif: Animated images cannot be added.",
      "wide.png: An image can be at most 8,192 pixels on a side.",
      "huge.png: An image can have at most 40,000,000 pixels in all.",
      "cut.png: The image could not be read.",
      "big.png: This agent takes images of at most 5 MB.",
      "bigger.png: An image can be at most 10 MB.",
      "engine.png: The engine refused this image.",
    ]);
    // Not by colour alone: each failed thumbnail has an icon, a critical outline and the reason.
    for (const n of h.thumbnails()) {
      assert.equal(attr(n, "data-status"), "failed");
      const mark = find(
        n,
        (c) => attr(c, "data-slot") === "composer-image-failed",
      );
      assert.ok(mark);
      assert.ok(textOf(mark).length > 0);
    }
    // No image to draw from bytes that are not one of the four.
    const pdfThumb = h.thumbnails()[0];
    assert.equal(
      find(pdfThumb, (c) => c.tagName === "img"),
      undefined,
    );
    // A message of refused images only has nothing to send.
    assert.equal(attr(h.send(), "disabled"), "");

    // Five at most: the sixth is not added, and a line says why.
    await h.pick(Array.from({ length: 6 }, (_, i) => pngFile(`s${i}.png`, i)));
    assert.equal(
      h.thumbnails().filter((n) => attr(n, "data-status") === "ready").length,
      5,
    );
    assert.equal(h.notice(), "A message can carry at most 5 images.");
  } finally {
    await h.unmount();
  }
});

test("images: a refused file takes no place; the limit's note shows only when a valid image is left out", async () => {
  const h = await imageHarness({ agent: "codex" });
  try {
    const notes = () =>
      bytesFile("notes.png", new TextEncoder().encode("plain text"));
    // Four images, a text file named .png, one more image: five places, no note.
    await h.pick([
      pngFile("1.png", 0),
      pngFile("2.png", 1),
      pngFile("3.png", 2),
      pngFile("4.png", 3),
      notes(),
      pngFile("5.png", 4),
    ]);
    assert.deepEqual(
      h.thumbnails().map((n) => [attr(n, "title"), attr(n, "data-status")]),
      [
        ["1.png", "ready"],
        ["2.png", "ready"],
        ["3.png", "ready"],
        ["4.png", "ready"],
        ["notes.png", "failed"],
        ["5.png", "ready"],
      ],
    );
    assert.equal(h.slot("composer-image-notice", h.env.rootEl), undefined);

    // Seven at once in the order chosen: the refused one is shown, the sixth valid one is left out.
    await act(async () => {
      h.store.closeThread();
    });
    await act(async () => {
      await h.store.openThread(h.threadId!);
    });
    await h.pick([
      pngFile("a.png", 0),
      pngFile("b.png", 1),
      pngFile("c.png", 2),
      pngFile("d.png", 3),
      notes(),
      pngFile("e.png", 4),
      pngFile("f.png", 0),
    ]);
    assert.deepEqual(
      h.thumbnails().map((n) => [attr(n, "title"), attr(n, "data-status")]),
      [
        ["a.png", "ready"],
        ["b.png", "ready"],
        ["c.png", "ready"],
        ["d.png", "ready"],
        ["notes.png", "failed"],
        ["e.png", "ready"],
      ],
    );
    assert.equal(h.notice(), "A message can carry at most 5 images.");
  } finally {
    await h.unmount();
  }
});

test("images: an agent that takes none turns the paperclip, paste and drop off with one line", async () => {
  const h = await imageHarness({ agent: "antigravity" });
  try {
    const attach = h.slot("composer-attach", h.env.rootEl);
    assert.ok(attach);
    assert.equal(attr(attach, "disabled"), "");
    assert.equal(attr(attach, "aria-label"), "Attach images");
    await h.paste([pngFile("pasted.png")]);
    assert.equal(h.thumbnails().length, 0);
    assert.equal(h.notice(), "This agent does not take images.");
    await h.drop([pngFile("dropped.png")]);
    assert.equal(h.thumbnails().length, 0);
    assert.equal(h.log.includes("attachment.add"), false);

    // Dragging files over the page shows no drop target for it.
    const win = globalThis.window as unknown as EventTarget;
    await act(async () => {
      win.dispatchEvent(
        Object.assign(new Event("dragenter"), {
          dataTransfer: { types: ["Files"] },
        }),
      );
    });
    assert.equal(h.slot("composer-drop-hint", h.env.rootEl), undefined);
  } finally {
    await h.unmount();
  }
});

test("images: dragging files over the page shows where to drop them", async () => {
  const h = await imageHarness({ agent: "codex" });
  try {
    const win = globalThis.window as unknown as EventTarget;
    const drag = (type: string) =>
      act(async () => {
        win.dispatchEvent(
          Object.assign(new Event(type, { cancelable: true }), {
            dataTransfer: { types: ["Files"] },
          }),
        );
      });
    await drag("dragenter");
    assert.equal(
      textOf(h.slot("composer-drop-hint", h.env.rootEl)),
      "Drop images here",
    );
    assert.equal(
      attr(h.slot("composer", h.env.rootEl), "data-drop-target"),
      "",
    );
    await drag("dragleave");
    assert.equal(h.slot("composer-drop-hint", h.env.rootEl), undefined);
  } finally {
    await h.unmount();
  }
});

test("images: a new session creates the thread, then adds its images, then sends; a refused image keeps the thread, the text and the rest", async () => {
  const h = await imageHarness({ newSession: true });
  try {
    await h.settle();
    await h.pick([pngFile("first.png", 0), pngFile("second.png", 1)]);
    // Held until the thread exists: nothing went up yet.
    assert.deepEqual(
      h.thumbnails().map((n) => attr(n, "data-status")),
      ["held", "held"],
    );
    assert.equal(h.log.includes("attachment.add"), false);
    await h.enter();
    await h.settle();
    const order = h.log.filter((m) =>
      ["thread.create", "attachment.add", "thread.send"].includes(m),
    );
    assert.deepEqual(order, [
      "thread.create",
      "attachment.add",
      "attachment.add",
      "thread.send",
    ]);
    assert.equal(h.sends[0].text, "(image)");
    assert.equal(h.sends[0].attachments?.length, 2);
    assert.equal(h.thumbnails().length, 0);
    const firstThread = h.store.getSnapshot().openThreadId;
    assert.ok(firstThread);

    // Again, with one image the engine refuses.
    await act(async () => {
      h.store.closeThread();
    });
    await h.settle();
    await h.pick([pngFile("refused.png", 2), pngFile("kept.png", 3)]);
    await h.type("Compare these");
    // The first image to go up is refused.
    h.control.refuseNextAdd = "The engine refused this image.";
    await h.enter();
    await h.settle();
    const second = h.store.getSnapshot().openThreadId;
    assert.ok(second && second !== firstThread, "the new thread stays open");
    assert.equal(h.sends.length, 1, "nothing was sent");
    assert.equal(h.textarea().value, "Compare these");
    assert.deepEqual(
      h.thumbnails().map((n) => [attr(n, "title"), attr(n, "data-status")]),
      [
        ["refused.png", "failed"],
        ["kept.png", "ready"],
      ],
    );
    assert.deepEqual(h.errorLines(), [
      "refused.png: The engine refused this image.",
    ]);
    // Sending again sends what went up.
    await h.enter();
    assert.equal(h.sends.length, 2);
    assert.equal(h.sends[1].text, "Compare these");
    assert.equal(h.sends[1].attachments?.length, 1);
    assert.equal(h.sends[1].id, second);
  } finally {
    await h.unmount();
  }
});

test("images: bytes that are not one of the four never reach an img; a click opens one in a dialog that Esc closes", async () => {
  let goodId = "";
  let badId = "";
  const h = await imageHarness({
    agent: "codex",
    async seed(demo, threadId) {
      const good = await demo.addAttachment(threadId, {
        name: "mock-up.png",
        bytes: demoSwatch(1, 32),
      });
      const bad = await demo.addAttachment(threadId, {
        name: "logo.png",
        bytes: demoSwatch(2, 8),
      });
      goodId = good.id;
      badId = bad.id;
      await demo.call("thread.send", {
        id: threadId,
        clientMsgId: "m-images",
        text: "Two pictures",
        attachments: [good.id, bad.id],
      });
      await new Promise((resolve) => setTimeout(resolve, 30));
    },
  });
  try {
    h.control.svgFor = badId;
    // The thread was opened before the override: open it again so both load through it.
    await act(async () => {
      h.store.closeThread();
    });
    await act(async () => {
      await h.store.openThread(h.threadId!);
    });
    await h.settle();
    const tiles = h.all("message-image", h.env.rootEl);
    assert.deepEqual(
      tiles.map((n) => attr(n, "data-status")),
      ["ready", "failed"],
    );
    const failed = h.slot("message-image-failed", h.env.rootEl)!;
    assert.equal(textOf(failed), "logo.pngCould not load");
    assert.equal(
      find(tiles[1], (n) => n.tagName === "img"),
      undefined,
    );
    const imgs = collect(h.env.rootEl).filter((n) => n.tagName === "img");
    assert.equal(imgs.length, 1);
    assert.match(attr(imgs[0], "src") ?? "", /^data:image\/png;base64,/);
    assert.ok(goodId);

    await act(async () => {
      h.env.dispatch(h.slot("message-image-open", h.env.rootEl)!, "click", {
        detail: 1,
      });
    });
    const dialog = h.slot("image-dialog");
    assert.ok(dialog, "the dialog opened");
    assert.equal(textOf(h.slot("image-dialog-name", dialog)), "mock-up.png");
    assert.match(
      attr(h.slot("image-dialog-picture", dialog), "src") ?? "",
      /^data:image\/png;base64,/,
    );
    assert.ok(
      collect(dialog).some(
        (n) => n.tagName === "button" && textOf(n) === "Close",
      ),
      "a Close button",
    );
    await act(async () => {
      h.env.pressKey("Escape");
    });
    await h.settle();
    assert.equal(h.slot("image-dialog"), undefined);
  } finally {
    await h.unmount();
  }
});
