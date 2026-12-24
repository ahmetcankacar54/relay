import assert from "node:assert/strict";
import test from "node:test";
import { act, createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import type {
  AgentInfo,
  ChangesSummary,
  Item,
  Limits,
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
import type { SessionsRequest } from "../src/sessions/view/SessionsPage";
import { threadHistory } from "../src/sessions/lib/history";
import { sortThreads } from "../src/sessions/lib/threads";
import { SessionsProvider, createSessionsStore } from "../src/sessions/store";
import { demoSwatch } from "../src/sessions/client/demo-images";
import { fakeDom, find, readableText, textOf, type Fake } from "./fake-dom";
import { png } from "./image-bytes";
import { i18nValue } from "./i18n";
import { makeStorage, mountRadixDom } from "./radix-dom";
import { PROJECT_DEFAULTS_STORAGE_KEY } from "../src/sessions/lib/pickers";
import type { ThreadListProps } from "../src/sessions/view/ThreadList";
import {
  EXTERNAL_PER_AGENT,
  cappedAgents,
} from "../src/sessions/view/useContinueSession";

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
      imageMaxBytes: 0,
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
    summary?: () => ChangesSummary;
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
        case "changes.summary":
          return (initial.summary?.() ?? {}) as SessionsMethods[M]["result"];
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
    // A word on screen, its whole name for screen readers.
    assert.match(
      rowFor("t-approval"),
      /text-warn-foreground"><span aria-hidden="true">approval<\/span>/,
    );
    assert.match(
      rowFor("t-approval"),
      /<span class="sr-only">Needs approval<\/span>/,
    );

    assert.match(rowFor("t-input"), /data-state-mark="waiting-input"/);
    assert.match(
      rowFor("t-input"),
      /text-warn-foreground"><span aria-hidden="true">answer<\/span>/,
    );
    assert.match(
      rowFor("t-input"),
      /<span class="sr-only">Needs an answer<\/span>/,
    );

    assert.match(rowFor("t-failed"), /data-state-mark="failed"/);
    assert.match(
      rowFor("t-failed"),
      /text-crit"><span aria-hidden="true">error<\/span>/,
    );
    assert.match(rowFor("t-failed"), /<span class="sr-only">Failed<\/span>/);

    assert.match(rowFor("t-interrupted"), /data-state-mark="interrupted"/);
    assert.match(rowFor("t-interrupted"), />stopped<\/span>/);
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

test("the focus on a session that waits goes along when it waits no more, or to its project where that does not list it", async () => {
  const p = makeProject("p1", "relay");
  const asks = makeThread("t1", p.id, { state: "waiting-approval" });
  const { ThreadList } = await loadViews();
  const script = scriptedClient({ projects: [p], threads: [asks] });
  const store = createSessionsStore(script.client);
  await store.start();
  const env = mountRadixDom();
  const { createRoot } = await import("react-dom/client");
  const root = createRoot(env.rootEl as unknown as Element);
  const slot = (name: string) =>
    collect(env.body).find((n) => attr(n, "data-slot") === name);
  const state = (state: Thread["state"]) =>
    act(async () => script.pushThread({ ...asks, state }));
  const focused = () => {
    const el = env.activeElement();
    return el ? attr(el, "data-slot") : undefined;
  };
  try {
    await act(async () => {
      root.render(
        createElement(
          I18nContext.Provider,
          { value: i18nValue("en") },
          createElement(SessionsProvider, { store }, createElement(ThreadList)),
        ),
      );
    });
    const row = () => slot("thread-row") as unknown as HTMLElement;
    const waiting = row();
    await act(async () => waiting.focus());
    // Another client answers: the row moves to its project.
    await state("running");
    assert.ok(row() !== waiting, "it is drawn anew there");
    assert.ok(env.activeElement() === (row() as unknown as Fake), focused());

    // The same with the project closed, which lists none of its own.
    await state("waiting-approval");
    await act(async () => {
      env.dispatch(slot("project-toggle")!, "click", { detail: 1 });
    });
    await act(async () => row().focus());
    await state("idle");
    assert.ok(!slot("thread-row"));
    assert.equal(focused(), "project-toggle");
  } finally {
    await act(async () => root.unmount());
    env.uninstall();
    store.dispose();
  }
});

test("a project whose folder is gone says so in the list and offers nothing to start there; the others stay as they were", async () => {
  const gone = { ...makeProject("p1", "old-work"), missing: true };
  const here = makeProject("p2", "relay");
  const { ThreadList } = await loadViews();
  const script = scriptedClient({
    projects: [gone, here],
    threads: [makeThread("t1", here.id, { title: "Fix it" })],
  });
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
    const at = html.indexOf(`data-project-id="${here.id}"`);
    const [first, second] = [html.slice(0, at), html.slice(at)];
    assert.match(first, /data-slot="project-folder-gone">folder not found</);
    // What to do about it is the line's tooltip, in the place of the folder's path.
    assert.match(
      first,
      /<h2 title="\/tmp\/old-work is not there\. Bring the folder back, or remove the project\.">/,
    );
    assert.doesNotMatch(first, /New session in old-work/);
    assert.match(first, /No sessions yet\./);
    assert.doesNotMatch(second, /project-folder-gone/);
    assert.match(second, /New session in relay/);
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
    // Its project and that it is archived; the agent and the account are the composer's to say.
    const place = /data-slot="thread-place"[^>]*>(.*?)<\/p>/.exec(html)![1];
    assert.equal(place.replace(/<[^>]+>/g, ""), "relay·Archived");
    assert.match(html, /aria-label="Account: Personal · Max/);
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
      // The engine's sentence, in the page's words.
      "A message can have 1 to 20,000 characters.",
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
        diffs: [],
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
        diffs: [],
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

/** A clock whose time moves only when the test says so; timers run as it passes them. */
function manualClock() {
  let now = NOW;
  let nextId = 1;
  const timers: { id: number; at: number; run: () => void }[] = [];
  return {
    clock: {
      now: () => now,
      setTimeout(run: () => void, ms: number) {
        const id = nextId++;
        timers.push({ id, at: now + ms, run });
        return id;
      },
      clearTimeout(handle: unknown) {
        const at = timers.findIndex((timer) => timer.id === handle);
        if (at >= 0) timers.splice(at, 1);
      },
    },
    advance(ms: number) {
      now += ms;
      for (;;) {
        timers.sort((a, b) => a.at - b.at);
        const due = timers[0];
        if (!due || due.at > now) break;
        timers.shift();
        due.run();
      }
    },
  };
}

test("the open thread's unread mark clears after a second in view, not before, and not while another thread is open or the page is hidden", async () => {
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
  const time = manualClock();
  const store = createSessionsStore(script.client, { clock: time.clock });
  await store.start();
  const second = async () => {
    await act(async () => {
      time.advance(1000);
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
  };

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

    const unread = (id: string) =>
      store.getSnapshot().threads.find((t) => t.id === id)?.unread;

    // 1. Opening an unread thread while visible: still unread at once, read after a second in view.
    await act(async () => {
      await store.openThread("t-unread");
    });
    assert.deepEqual(script.updates, []);
    await act(async () => {
      time.advance(999);
    });
    assert.deepEqual(script.updates, [], "not before a second");
    await act(async () => {
      time.advance(1);
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    assert.deepEqual(script.updates, [{ id: "t-unread", unread: false }]);
    assert.equal(unread("t-unread"), false);

    // 2. When the open thread turns unread while in view, it is read again a second later.
    await act(async () => {
      script.pushThread({ ...tUnread, state: "idle", unread: true, turn: 2 });
    });
    assert.equal(script.updates.length, 1);
    await second();
    assert.deepEqual(script.updates[1], { id: "t-unread", unread: false });

    // 3. Another thread completing while t-unread is open stays unread, however long.
    await act(async () => {
      script.pushThread({ ...tOther, state: "idle", unread: true, turn: 2 });
    });
    await second();
    await second();
    assert.equal(script.updates.length, 2);
    assert.equal(unread("t-other"), true);

    // 4. While the page is hidden nothing is in view: the open thread stays unread.
    dom.setVisibility("hidden");
    await act(async () => {
      script.pushThread({ ...tUnread, state: "idle", unread: true, turn: 3 });
    });
    await second();
    assert.equal(script.updates.length, 2);
    assert.equal(unread("t-unread"), true);

    // Shown again, the open thread is in view again: read a second later.
    dom.setVisibility("visible");
    assert.equal(script.updates.length, 2);
    await second();
    assert.deepEqual(script.updates[2], { id: "t-unread", unread: false });

    // 5. Leaving a thread before its second is up leaves it unread.
    await act(async () => {
      await store.openThread("t-other");
    });
    await act(async () => {
      time.advance(500);
    });
    await act(async () => {
      await store.openThread("t-unread");
    });
    await second();
    assert.equal(script.updates.length, 3);
    assert.equal(unread("t-other"), true);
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
    diffs: [],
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
  // What the block drew before it moved to `DiffBlock.tsx` (its last, empty line aside), with
  // what B8b-1 added on purpose: the path's whole text as its title (it may be cut), and the
  // focus ring of lines that scroll (they take the focus while they do).
  const before =
    '<div data-slot="step-diff" class="overflow-hidden rounded-sm border border-border bg-card">' +
    '<div class="flex items-center justify-between gap-2 border-b border-border bg-muted/60 px-2.5 py-1 text-2xs">' +
    '<span data-slot="diff-path" title="src/a.ts" class="min-w-0 truncate font-mono text-foreground">src/a.ts</span>' +
    '<span class="flex shrink-0 items-center gap-1.5 font-mono tabular-nums">' +
    '<span class="text-ok-foreground">+1</span><span class="text-crit">-1</span></span></div>' +
    '<pre class="max-h-80 overflow-auto p-2 font-mono text-2xs leading-relaxed whitespace-pre text-foreground outline-none focus-visible:ring-[3px] focus-visible:ring-ring/50 focus-visible:ring-inset">' +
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

test("the header says the project, the branch and how much changed, without the panel being opened", async () => {
  const { ThreadView } = await loadViews();
  const { SUMMARY_DELAY_MS } = await import("../src/sessions/store/summary");
  const p = makeProject("p1", "relay");
  let summary: ChangesSummary | Error = {
    repository: true,
    branch: "feat/header",
    files: 7,
    untracked: 1,
    added: 454,
    removed: 5,
    truncated: false,
  };
  const script = scriptedClient({
    projects: [p],
    threads: [makeThread("t1", p.id)],
    changes: () => ({ ...richChanges(), branch: "feat/header" }),
    summary: () => {
      if (summary instanceof Error) throw summary;
      return summary;
    },
  });
  const time = manualClock();
  const store = createSessionsStore(script.client, { clock: time.clock });
  await store.start();
  const draw = () => {
    const html = renderToStaticMarkup(
      createElement(
        I18nContext.Provider,
        { value: i18nValue("en") },
        createElement(SessionsProvider, { store }, createElement(ThreadView)),
      ),
    );
    const button = /<button[^>]*data-slot="changes-button".*?<\/button>/.exec(
      html,
    )![0];
    const place = /data-slot="thread-place"[^>]*>(.*?)<\/p>/.exec(html)![1];
    const words = (part: string) => part.replace(/<[^>]+>/g, "");
    return {
      place: words(place),
      button: words(button.replace(/<svg.*?<\/svg>/g, "")),
      tooltip: /title="([^"]*)"/.exec(button)?.[1],
      pressed: /aria-pressed="(\w+)"/.exec(button)?.[1],
    };
  };
  /** Reads again, as a turn that ends does. */
  const read = async (next: ChangesSummary | Error) => {
    summary = next;
    time.advance(10_000);
    store.lookedAt();
    await new Promise((resolve) => setTimeout(resolve, 0));
    return draw();
  };
  try {
    await store.openThread("t1");
    // Nothing is known at first: neither a branch nor a figure is made up.
    assert.deepEqual(draw(), {
      place: "relay",
      button: "Changes",
      tooltip: undefined,
      pressed: "false",
    });
    time.advance(SUMMARY_DELAY_MS);
    await new Promise((resolve) => setTimeout(resolve, 0));
    const said = "8 files · Lines: 454 added, 5 removed · 1 new";
    assert.deepEqual(draw(), {
      place: "relay·Branch feat/header",
      // On a wide window, on a narrow one, and for screen readers.
      button: `Changes+454 −5 · 1 new8${said}`,
      tooltip: said,
      pressed: "false",
    });

    const base: ChangesSummary = {
      ...summary,
      files: 0,
      untracked: 0,
      added: 0,
      removed: 0,
    };
    // Only new files, only files without lines (an image), nothing at all.
    assert.match(
      (await read({ ...base, untracked: 2 })).button,
      /^Changes2 new2/,
    );
    assert.match((await read({ ...base, files: 1 })).button, /^Changes1 file1/);
    assert.equal((await read(base)).button, "Changes");
    // A count that was cut is not said as if it were whole; the branch is.
    const cut = await read({ ...summary, files: 9, added: 1, truncated: true });
    assert.equal(cut.button, "Changes");
    assert.equal(cut.place, "relay·Branch feat/header");
    // No branch checked out, then a folder that cannot be read.
    assert.equal(
      (await read({ ...base, files: 1, branch: undefined })).place,
      "relay",
    );
    assert.deepEqual(await read(new Error("gone")), {
      place: "relay",
      button: "Changes",
      tooltip: undefined,
      pressed: "false",
    });

    store.setChangesOpen("t1", true);
    await new Promise((resolve) => setTimeout(resolve, 0));
    const open = draw();
    assert.equal(open.pressed, "true");
    // The panel beside it lists the files: their counts stay for screen readers and the tooltip.
    assert.match(open.button, /^Changes8 files · /);
    assert.match(open.tooltip ?? "", /^8 files · Lines: 454 added, 5 removed/);
  } finally {
    store.dispose();
  }
});

test("once a thread's working copy is deleted, Changes says so instead of the copy's last diff, and the header counts no files", async () => {
  const { ThreadView, ChangesPanel } = await loadViews();
  const p = makeProject("p1", "relay");
  const copy = {
    path: "/Users/me/Relay Worktrees/relay/fix",
    branch: "relay/fix",
    base: "a".repeat(40),
  };
  const live: Thread = { ...makeThread("t1", p.id), worktree: copy };
  const script = scriptedClient({
    projects: [p],
    threads: [live],
    changes: () => richChanges(),
  });
  const store = createSessionsStore(script.client);
  await store.start();
  const draw = () =>
    renderToStaticMarkup(
      createElement(
        I18nContext.Provider,
        { value: i18nValue("en") },
        createElement(
          SessionsProvider,
          { store },
          createElement(ThreadView),
          createElement(ChangesPanel, { threadId: "t1", onClose() {} }),
        ),
      ),
    );
  try {
    await store.openThread("t1");
    store.setChangesOpen("t1", true);
    await new Promise((resolve) => setTimeout(resolve, 0));
    const before = draw();
    const counted = /data-slot="changes-button"[^>]* title="8 files · /;
    assert.match(before, counted);
    assert.match(before, /data-slot="changes-file"/);
    assert.doesNotMatch(before, /data-slot="changes-worktree-deleted"/);

    script.pushThread({ ...live, worktree: { ...copy, removed: true } });
    await new Promise((resolve) => setTimeout(resolve, 0));
    const after = draw();
    assert.match(
      after,
      /data-slot="changes-worktree-deleted"[^>]*>This session’s working copy was deleted\.</,
    );
    assert.doesNotMatch(after, /data-slot="changes-file"/);
    assert.doesNotMatch(after, /data-slot="changes-failed"/);
    assert.doesNotMatch(after, counted);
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
/** A PNG of `width` × `height`, whole as the engine reads it, its picture data filler. */
const pngSizedFile = (name: string, width: number, height: number) =>
  bytesFile(name, png(width, height));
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
    hasMenu: (project: string) =>
      Boolean(
        find(env.rootEl, (n) => attr(n, "aria-label") === `${project} actions`),
      ),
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
  // A paired phone may neither continue a session nor remove a project: no menu at all.
  const h = await continueHarness({ desktop: false });
  try {
    assert.equal(h.hasMenu("relay"), false);
  } finally {
    await h.unmount();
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

test("continue a session: when an agent answered as many conversations as it may, the dialog says only the most recent show, under the list and while a search finds none", async () => {
  const session = (agent: "claude" | "codex", n: number) => ({
    agent,
    nativeId: `${agent}-${n}`,
    title: `${agent} ${n}`,
    updatedAt: n,
    live: false,
  });
  const fifty = Array.from({ length: EXTERNAL_PER_AGENT }, (_, n) =>
    session("claude", n),
  );
  assert.deepEqual(cappedAgents([...fifty, session("codex", 1)]), ["claude"]);
  assert.deepEqual(cappedAgents(fifty.slice(1)), []);
  assert.deepEqual(cappedAgents([]), []);

  const h = await continueHarness();
  try {
    await h.openDialog("relay");
    await h.settle();
    assert.equal(h.rows().length, 5);
    assert.equal(
      h.slot("continue-capped"),
      undefined,
      "a short list says nothing",
    );
    await h.escape();

    // The storefront folder holds 54 Claude conversations; the engine lists 50 of them.
    await h.openDialog("storefront");
    await h.settle();
    assert.equal(h.rows().length, 76);
    const capped = h.slot("continue-capped")!;
    assert.equal(textOf(capped), "Showing the 50 most recent of each agent.");
    const scroller = h.slot("continue-scroller")!;
    assert.ok(
      !collect(scroller).includes(capped),
      "under the list, not in its scroller",
    );
    await h.type("nothing like this");
    assert.equal(h.rows().length, 0);
    assert.ok(h.slot("continue-capped"), "still said when a search finds none");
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
      // The engine's sentence, in the page's words.
      "This session is already here.",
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
      pngSizedFile("wide.png", 9_000, 10),
    ]);
    await h.pick([
      pngSizedFile("huge.png", 7_000, 7_000),
      bytesFile("cut.png", png(1, 1).slice(0, 20)),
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
    // It stays in the Tab order and says why it does nothing, by its description.
    assert.equal(attr(attach, "disabled"), undefined);
    assert.equal(attr(attach, "aria-disabled"), "true");
    assert.equal(attr(attach, "aria-label"), "Attach images");
    const reason = collect(h.env.rootEl).find(
      (n) => attr(n, "id") === attr(attach, "aria-describedby"),
    );
    assert.ok(reason);
    assert.equal(attr(reason, "data-slot"), "composer-attach-reason");
    assert.equal(textOf(reason), "This agent does not take images.");
    // A click (or Enter, Space) opens no chooser.
    const input = h.slot("composer-file-input", h.env.rootEl)!;
    let chooserOpened = false;
    Object.assign(input, {
      click: () => {
        chooserOpened = true;
      },
    });
    await act(async () => {
      h.env.dispatch(attach, "click", { detail: 1 });
    });
    assert.equal(chooserOpened, false);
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

// Limits (B5b)

function limitsFor(
  overrides: Partial<Limits> & Pick<Limits, "agent" | "source">,
): Limits {
  return { windows: [], stale: false, ...overrides };
}

/** A scripted client that also answers `limits.get` with the given entries. */
function withLimits(client: SessionsClient, limits: Limits[]): SessionsClient {
  return {
    ...client,
    async call(method, params) {
      if (method === "limits.get") {
        return { limits } as never;
      }
      return client.call(method, params);
    },
  };
}

const PERSONAL: Limits = limitsFor({
  agent: "claude",
  source: "account",
  accountId: "acc-personal",
  name: "Vertex 2",
  signedIn: true,
  windows: [
    {
      id: "five-hour",
      label: "5-hour",
      usedPercent: 62,
      resetsAt: NOW + 3_600_000,
    },
    {
      id: "weekly",
      label: "Weekly",
      usedPercent: 30,
      resetsAt: NOW + 4 * 86_400_000,
    },
  ],
  asOf: NOW - 60_000,
});
const WORK_OUT: Limits = limitsFor({
  agent: "claude",
  source: "account",
  accountId: "acc-work",
  name: "Work",
  signedIn: false,
});
const CODEX_CLI: Limits = limitsFor({
  agent: "codex",
  source: "cli",
  name: "Plus",
  windows: [
    { id: "five-hour", label: "5h", usedPercent: 12 },
    { id: "weekly", label: "weekly", usedPercent: 140 },
  ],
  asOf: NOW - 60_000,
});
const AGY_STALE: Limits = limitsFor({
  agent: "antigravity",
  source: "cli",
  windows: [{ id: "gemini-pro", label: "<b>Gemini</b> Pro", usedPercent: 40 }],
  asOf: NOW - 20 * 60_000,
  stale: true,
});

/** The composer's account chip of a session, as text and attributes. */
async function accountChip(
  thread: Pick<Thread, "agent" | "accountId" | "accountName">,
  limits: Limits[],
  locale: "en" | "tr" = "en",
): Promise<string> {
  await loadViews();
  const { AccountUsageChip } = await import("../src/sessions/view/AccountChip");
  const script = scriptedClient({ projects: [], threads: [] });
  const store = createSessionsStore(withLimits(script.client, limits));
  await store.start();
  try {
    return renderToStaticMarkup(
      createElement(
        I18nContext.Provider,
        { value: i18nValue(locale) },
        createElement(
          SessionsProvider,
          { store },
          createElement(AccountUsageChip, { thread, isNarrow: false }),
        ),
      ),
    );
  } finally {
    store.dispose();
  }
}

test("account chip: the session's own account with its fullest window's percent, the CLI's sign-in for the others, and nothing made up", async () => {
  // The chip reads the real clock, so these windows name no renewal (one in the past reads as empty).
  const windows = (five: number, week: number) => [
    { id: "five-hour", label: "5-hour", usedPercent: five },
    { id: "weekly", label: "Weekly", usedPercent: week },
  ];
  const personal = { ...PERSONAL, windows: windows(62, 30) };
  const entries = [personal, WORK_OUT, CODEX_CLI, AGY_STALE];
  const claude = (accountId: string, accountName: string) => ({
    agent: "claude" as const,
    accountId,
    accountName,
  });
  const name = (html: string) => /aria-label="([^"]+)"/.exec(html)?.[1];

  const own = await accountChip(claude("acc-personal", "Vertex 2"), entries);
  assert.equal(name(own), "Account: Vertex 2 62%");
  assert.match(own, /title="Claude · Vertex 2: 5-hour period 62% used"/);
  assert.match(own, /data-reading="fresh"/);
  const tr = await accountChip(
    claude("acc-personal", "Vertex 2"),
    entries,
    "tr",
  );
  assert.equal(name(tr), "Hesap: Vertex 2 %62");
  assert.match(tr, /title="Claude · Vertex 2: 5 saatlik dönem %62 kullanıldı"/);

  // Signed out, or nothing read of it: its name, an empty ring and no figure.
  const out = await accountChip(claude("acc-work", "Work"), entries);
  assert.equal(name(out), "Account: Work");
  assert.match(out, /title="Claude · Work: Sign-in ended"/);
  assert.match(out, /data-reading="unknown"/);
  const fresh = await accountChip(claude("acc-new", "New"), entries);
  assert.equal(name(fresh), "Account: New");
  assert.doesNotMatch(fresh, /data-slot="account-chip-used"/);

  // An agent with its CLI's own sign-in: the CLI's label, and red once a window is full.
  const codex = await accountChip({ agent: "codex" }, entries);
  assert.equal(name(codex), "Account: Plus Full");
  assert.match(
    codex,
    /data-slot="account-chip-used" class="[^"]*text-crit[^"]*">Full</,
  );
  assert.match(
    await accountChip({ agent: "antigravity" }, entries),
    /data-reading="stale"/,
  );
  // Which of Antigravity's pools the session draws from is not known: no figure is given for it.
  const pools = { ...AGY_STALE, windows: windows(40, 90), stale: false };
  assert.equal(
    name(await accountChip({ agent: "antigravity" }, [pools])),
    "Account: Antigravity",
  );
  // No sign-in known at all: no chip.
  assert.equal(await accountChip({ agent: "codex" }, [personal]), "");
});

test("limits popover: an account's windows, a CLI entry, an old reading, an entry with nothing yet, and a signed-out account with and without Accounts", async () => {
  await loadViews();
  const { LimitsBlock } = await import("../src/sessions/view/LimitsBlock");
  const empty = limitsFor({ agent: "codex", source: "cli" });
  const render = (entries: Limits[], onOpenAccounts?: () => void) =>
    renderToStaticMarkup(
      createElement(
        I18nContext.Provider,
        { value: i18nValue("en") },
        entries.map((entry, index) =>
          createElement(LimitsBlock, {
            key: index,
            slot: { agent: entry.agent, name: entry.name, entry },
            now: NOW,
            onOpenAccounts,
          }),
        ),
      ),
    );
  const blocks = (html: string) =>
    html
      .split('data-slot="limits-block"')
      .slice(1)
      .map((block) => block);

  const html = render([PERSONAL, WORK_OUT, CODEX_CLI, AGY_STALE], () => {});
  const [personal, work, codex, agy] = blocks(html);
  assert.equal(blocks(html).length, 4);

  // An account: logo, name, then each window as the app's limit line with its countdown.
  assert.match(personal, /data-provider="claude"/);
  assert.match(personal, />Claude</);
  assert.match(personal, /· Vertex 2/);
  assert.doesNotMatch(personal, /Signed in to the CLI/);
  assert.equal((personal.match(/data-slot="limit-line"/g) ?? []).length, 2);
  assert.match(personal, />5 hours</);
  assert.match(personal, />Week</);
  assert.match(personal, /aria-valuenow="62"/);
  assert.match(personal, /1 h/);
  assert.doesNotMatch(personal, /out of date/);

  // Signed out: the words and the way to Accounts; its figures are hidden.
  assert.match(work, /data-signed-out=""/);
  assert.match(work, /Sign-in ended/);
  assert.match(work, /data-slot="limits-renew"[^>]*>Renew in Accounts</);
  assert.doesNotMatch(work, /data-slot="limit-line"/);
  assert.doesNotMatch(work, /Not known yet/);

  // The CLI's own sign-in, said as such; a figure over 100 reads as full.
  assert.match(codex, /data-provider="codex"/);
  assert.match(codex, /Signed in to the CLI/);
  assert.match(codex, /aria-valuenow="100"/);
  assert.match(codex, />Full</);

  // An old reading says how old and fades; a vendor's label is text, not markup.
  assert.match(agy, /data-stale=""/);
  assert.match(agy, /Usage data is out of date · read 20 min ago/);
  assert.match(agy, /opacity-60/);
  assert.match(agy, /&lt;b&gt;Gemini&lt;\/b&gt; Pro/);
  assert.doesNotMatch(agy, /<b>/);

  // Nothing read yet.
  const [nothing] = blocks(render([empty]));
  assert.match(
    nothing,
    /Not known yet\. It fills in after the first message\./,
  );

  // Where pages cannot be opened, the words only.
  const [outOnly] = blocks(render([WORK_OUT]));
  assert.match(outOnly, /Sign-in ended/);
  assert.doesNotMatch(outOnly, /Renew in Accounts/);
});

test("limits: the composer line shows only once a limit is used up, with when it renews, and says a signed-out account is signed out", async () => {
  await loadViews();
  const { ComposerLimitLine } =
    await import("../src/sessions/view/ComposerLimitLine");
  const render = (entry: Limits, onOpenAccounts?: () => void) =>
    renderToStaticMarkup(
      createElement(
        I18nContext.Provider,
        { value: i18nValue("en") },
        createElement(ComposerLimitLine, { entry, now: NOW, onOpenAccounts }),
      ),
    );
  const at = (usedPercent: number, resetsAt?: number) =>
    limitsFor({
      agent: "claude",
      source: "account",
      accountId: "a",
      signedIn: true,
      windows: [
        { id: "weekly", label: "Weekly", usedPercent: 50 },
        { id: "five-hour", label: "5-hour", usedPercent, resetsAt },
      ],
    });

  // Filling up is the account chip's to say, however full.
  for (const used of [79, 80, 95, 99.6]) {
    assert.equal(render(at(used, NOW + 2 * 3_600_000)), "", `${used} %`);
  }
  // Used up: the period and when it renews, in the critical tone with an icon; days away, the day.
  const full = render(at(100, NOW + 2 * 3_600_000));
  assert.match(full, /data-tone="full"/);
  assert.match(full, /<svg[^>]*aria-hidden="true"/);
  assert.match(full, /text-crit/);
  assert.match(full, />5-hour period: Full · Renews at \d{2}:\d{2}</);
  assert.match(
    render(at(130, NOW + 3 * 86_400_000)),
    /5-hour period: Full · Renews [A-Z][a-z]+day</,
  );
  // A renewal already past: the window is empty again, so no line.
  assert.equal(render(at(100, NOW - 60_000)), "");
  // Two used up: the one that keeps the session waiting longest.
  const both = at(100, NOW + 2 * 3_600_000);
  both.windows[0] = {
    ...both.windows[0],
    usedPercent: 100,
    resetsAt: NOW + 3 * 86_400_000,
  };
  assert.match(render(both), /Weekly period: Full · Renews [A-Z][a-z]+day</);
  // A CLI entry speaks the same way; without a renewal time, no time is made up.
  assert.match(render({ ...CODEX_CLI }), />Weekly period: Full</);

  // Signed out: the words and the button where pages can be opened, the words alone elsewhere.
  const out = render(WORK_OUT, () => {});
  assert.match(out, /data-tone="signed-out"/);
  assert.match(out, /Sign-in ended/);
  assert.match(out, /data-slot="composer-limit-renew"[^>]*>Renew in Accounts</);
  assert.doesNotMatch(render(WORK_OUT), /Renew in Accounts/);
});

test("limits: what the failure banner says is not said again under it; an ended sign-in after another failure is", async () => {
  await loadViews();
  const { ComposerLimitLine } =
    await import("../src/sessions/view/ComposerLimitLine");
  const line = (
    entry: Limits,
    failure?: "signed-out" | "usage-limit" | "provider",
  ) =>
    renderToStaticMarkup(
      createElement(
        I18nContext.Provider,
        { value: i18nValue("en") },
        createElement(ComposerLimitLine, { entry, now: NOW, failure }),
      ),
    );
  const hit: Limits = {
    ...PERSONAL,
    hit: { at: NOW - 60_000, resetsAt: NOW + 3_600_000 },
  };
  assert.equal(line(WORK_OUT, "signed-out"), "");
  assert.match(line(WORK_OUT, "usage-limit"), /Sign-in ended/);
  assert.equal(line(hit, "usage-limit"), "");
  assert.equal(line(CODEX_CLI, "usage-limit"), "");
  assert.match(line(hit, "provider"), /The last message hit a limit/);
  assert.match(line(hit), /The last message hit a limit/);
});

test("limits: a limit of one model says something only to that model's sessions, the agent's default too; the menu lists it for all", async () => {
  const { ThreadView } = await loadViews();
  const { entryForModel } = await import("../src/sessions/lib/limits");
  const entry: Limits = {
    ...PERSONAL,
    windows: [
      { ...PERSONAL.windows[0], usedPercent: 40 },
      { id: "weekly", label: "weekly", usedPercent: 55 },
      {
        id: "seven_day_fable",
        label: "Fable (weekly)",
        usedPercent: 100,
        model: "fable",
      },
    ],
  };
  const ids = (model?: string) =>
    entryForModel(entry, model)?.windows.map((w) => w.id);
  assert.deepEqual(ids("claude-opus-5-6"), ["five-hour", "weekly"]);
  assert.deepEqual(ids("claude-fable-5-2[1m]"), [
    "five-hour",
    "weekly",
    "seven_day_fable",
  ]);
  // The agent's own default, where it does not say which model that is.
  assert.deepEqual(ids(undefined), ["five-hour", "weekly"]);
  // A vendor's key that names a kind of client, not a model, holds for every one.
  const apps = {
    id: "seven_day_oauth_apps",
    label: "Oauth Apps (weekly)",
    usedPercent: 100,
  };
  const withApps = { ...entry, windows: [...entry.windows, apps] };
  assert.deepEqual(
    entryForModel(withApps, "claude-opus-5-6")?.windows.map((w) => w.id),
    ["five-hour", "weekly", "seven_day_oauth_apps"],
  );
  // One version's limit is met by the family: which id it has is the agent's.
  const versioned = {
    ...entry,
    windows: [{ ...entry.windows[2], model: "opus_5" }],
  };
  assert.equal(entryForModel(versioned, "claude-opus-5-6"), versioned);
  // Nothing of another agent's entry is a guess's to take.
  const codex = { ...CODEX_CLI, windows: entry.windows };
  assert.equal(entryForModel(codex, "gpt-6"), codex);

  const p = makeProject("p1", "relay");
  const draw = async (model: string | undefined, byDefault?: string) => {
    const script = scriptedClient({
      projects: [p],
      threads: [
        makeThread("t1", p.id, {
          accountId: "acc-personal",
          accountName: "Vertex 2",
          ...(model ? { model } : {}),
        }),
      ],
    });
    const client = withLimits(script.client, [entry]);
    const listed: SessionsClient = {
      ...client,
      call: (method, params) =>
        method === "models.get"
          ? (Promise.resolve({
              models: ["opus", "fable"].map((id) => ({
                id,
                name: id,
                efforts: [],
                isDefault: id === byDefault,
                variants: [],
              })),
            }) as ReturnType<typeof client.call<typeof method>>)
          : client.call(method, params),
    };
    const store = createSessionsStore(listed);
    await store.start();
    await store.openThread("t1");
    await store.loadModels("claude", "acc-personal");
    try {
      const html = renderToStaticMarkup(
        createElement(
          I18nContext.Provider,
          { value: i18nValue("en") },
          createElement(SessionsProvider, { store }, createElement(ThreadView)),
        ),
      );
      return {
        line: /data-slot="composer-limit-line"[^>]*title="([^"]*)"/.exec(
          html,
        )?.[1],
        chip: /data-slot="account-chip-used"[^>]*>([^<]*)</.exec(html)?.[1],
      };
    } finally {
      store.dispose();
    }
  };
  assert.deepEqual(await draw("claude-opus-5-6"), {
    line: undefined,
    chip: "55%",
  });
  const full = { line: "Fable (weekly): Full", chip: "Full" };
  assert.deepEqual(await draw("claude-fable-5-2"), full);
  // No model chosen: the one the agent marks as its default counts, where it marks one.
  assert.deepEqual(await draw(undefined, "fable"), full);
  for (const byDefault of ["opus", undefined])
    assert.deepEqual(await draw(undefined, byDefault), {
      line: undefined,
      chip: "55%",
    });
});

test("limits: the composer line follows the open thread's entry, and Send stays enabled when its account is signed out", async () => {
  const p = makeProject("p1", "relay");
  const thread = makeThread("t-work", p.id, {
    accountId: "acc-work",
    accountName: "Work",
  });
  const { ThreadView } = await loadViews();
  const script = scriptedClient({ projects: [p], threads: [thread] });
  const store = createSessionsStore(
    withLimits(script.client, [PERSONAL, WORK_OUT]),
  );
  await store.start();
  await store.openThread("t-work");
  try {
    const html = renderToStaticMarkup(
      createElement(
        I18nContext.Provider,
        { value: i18nValue("en") },
        createElement(SessionsProvider, { store }, createElement(ThreadView)),
      ),
    );
    const composer = html.slice(html.indexOf('data-slot="composer"'));
    assert.match(
      composer,
      /data-slot="composer-limit-line" data-tone="signed-out"/,
    );
    // Above the chips row.
    assert.ok(
      composer.indexOf('data-slot="composer-limit-line"') <
        composer.indexOf('data-slot="composer-chips"'),
    );
    // Send waits for text only, as always.
    assert.match(composer, /data-slot="composer-send"/);
  } finally {
    store.dispose();
  }
});

test("account picker: a line for each account with its two figures; a signed-out account is disabled and points to Accounts", async () => {
  await loadViews();
  const { AccountPickerContent } =
    await import("../src/sessions/view/AccountPicker");
  const render = (onOpenAccounts?: () => void) =>
    renderToStaticMarkup(
      createElement(
        I18nContext.Provider,
        { value: i18nValue("en") },
        createElement(AccountPickerContent, {
          entry: {
            status: "ready",
            accounts: [
              { id: "acc-personal", name: "Vertex 2" },
              { id: "acc-work", name: "Work" },
              { id: "acc-new", name: "New" },
            ],
          },
          selectedAccountId: "acc-personal",
          onSelect() {},
          onRetry() {},
          onOpenAccounts,
          limits: [PERSONAL, WORK_OUT],
          now: NOW,
        }),
      ),
    );
  const html = render(() => {});
  const rows = html
    .split("<button")
    .filter((part) => part.includes('data-slot="account-row"'));
  assert.equal(rows.length, 3);
  const [personal, work, fresh] = rows;
  // Each figure is said with its period, which the headings show above the column.
  assert.match(personal, /class="sr-only">5 hours <\/span>62%</);
  assert.match(personal, /class="sr-only">Week <\/span>30%</);
  assert.doesNotMatch(personal, / disabled=""/);
  assert.doesNotMatch(personal, /aria-disabled/);
  assert.match(work, /data-signed-out=""/);
  assert.match(work, /disabled=""/);
  assert.match(work, /aria-disabled="true"/);
  assert.match(work, /Sign-in ended/);
  assert.doesNotMatch(work, /account-row-figures/);
  // No entry yet: two dashes.
  assert.equal((fresh.match(/—/g) ?? []).length, 2);
  assert.match(
    html,
    /data-slot="account-picker-renew"[\s\S]*>Renew in Accounts</,
  );
  // Where Accounts cannot be opened (a phone), the sign-in is renewed on the Mac: words only.
  assert.doesNotMatch(render(), /Renew in Accounts/);
  assert.match(
    render(),
    /<span data-slot="account-picker-renew-mac"[^>]*>Renew on your Mac</,
  );
});

test("limits: the last message hit a limit — its block, its chip and the composer line say so, with when it renews", async () => {
  await loadViews();
  const { LimitsBlock } = await import("../src/sessions/view/LimitsBlock");
  const { ComposerLimitLine } =
    await import("../src/sessions/view/ComposerLimitLine");
  const slotFor = (entry: Limits) => ({
    agent: entry.agent,
    name: entry.name,
    entry,
  });
  const hitEntry: Limits = {
    ...PERSONAL,
    hit: { at: NOW - 60_000, resetsAt: NOW + 2 * 3_600_000 },
  };
  const el = (node: ReturnType<typeof createElement>) =>
    renderToStaticMarkup(
      createElement(I18nContext.Provider, { value: i18nValue("en") }, node),
    );

  const block = el(
    createElement(LimitsBlock, { slot: slotFor(hitEntry), now: NOW }),
  );
  assert.match(block, /data-hit=""/);
  assert.match(
    block,
    /data-slot="limits-block-hit" class="[^"]*text-crit[^"]*"><svg[^>]*aria-hidden="true"[\s\S]*?<span[^>]*>The last message hit a limit · Renews at \d{2}:\d{2}<\/span>/,
  );
  // Its figures stay.
  assert.equal((block.match(/data-slot="limit-line"/g) ?? []).length, 2);

  // Its chip is full too (it reads the real clock).
  const chip = await accountChip(
    { agent: "claude", accountId: "acc-personal", accountName: "Vertex 2" },
    [
      {
        ...hitEntry,
        hit: { at: Date.now(), resetsAt: Date.now() + 2 * 3_600_000 },
      },
    ],
  );
  assert.match(chip, /data-reading="full"/);
  assert.match(
    chip,
    /title="Claude · Vertex 2: The last message hit a limit · Renews at \d{2}:\d{2}"/,
  );
  assert.match(chip, /stroke-crit/);

  // The composer line says the same.
  const line = el(
    createElement(ComposerLimitLine, { entry: hitEntry, now: NOW }),
  );
  assert.match(line, /data-tone="hit"/);
  assert.match(line, /text-crit/);
  assert.match(line, />The last message hit a limit · Renews at \d{2}:\d{2}</);
  assert.doesNotMatch(line, /62% used/);
  // Renewal not known: the sentence alone; in days: the weekday.
  assert.match(
    el(
      createElement(ComposerLimitLine, {
        entry: { ...PERSONAL, hit: { at: NOW } },
        now: NOW,
      }),
    ),
    />The last message hit a limit</,
  );
  assert.match(
    el(
      createElement(ComposerLimitLine, {
        entry: {
          ...PERSONAL,
          hit: { at: NOW, resetsAt: NOW + 3 * 86_400_000 },
        },
        now: NOW,
      }),
    ),
    /The last message hit a limit · Renews [A-Z][a-z]+day</,
  );
  // Once its renewal has passed it says nothing more.
  const passed = {
    ...PERSONAL,
    hit: { at: NOW - 7_200_000, resetsAt: NOW - 1 },
  };
  assert.equal(
    el(createElement(ComposerLimitLine, { entry: passed, now: NOW })),
    "",
  );
  assert.doesNotMatch(
    el(createElement(LimitsBlock, { slot: slotFor(passed), now: NOW })),
    /limits-block-hit/,
  );
  // In Turkish.
  assert.match(
    renderToStaticMarkup(
      createElement(
        I18nContext.Provider,
        { value: i18nValue("tr") },
        createElement(ComposerLimitLine, { entry: hitEntry, now: NOW }),
      ),
    ),
    />Son mesaj limite takıldı · \d{2}:\d{2}’(?:te|de|ta|da) yenilenir</,
  );
});

test("demo: `limit hit` marks the thread's entry and `limit clear` takes the mark away", async () => {
  const demo = createDemoClient({ stepMs: 0 });
  const seen: Limits[] = [];
  const unsubscribe = demo.subscribe((batch) => {
    if (!Array.isArray(batch)) return;
    for (const env of batch) {
      if (env.op === "limits-changed") seen.push(env.limits);
    }
  });
  const settle = async () => {
    for (let i = 0; i < 20; i++) {
      await new Promise((resolve) => setTimeout(resolve, 5));
    }
  };
  try {
    await demo.call("thread.send", {
      id: "demo-thread-idle",
      clientMsgId: "hit-1",
      text: "limit hit",
    });
    await settle();
    assert.equal(seen.length, 1);
    assert.equal(seen[0].accountId, "demo-account-personal");
    assert.ok(seen[0].hit && seen[0].hit.resetsAt! > seen[0].hit.at);
    await demo.call("thread.send", {
      id: "demo-thread-idle",
      clientMsgId: "hit-2",
      text: "limit clear",
    });
    await settle();
    assert.equal(seen.length, 2);
    assert.equal("hit" in seen[1], false);
    const { limits } = await demo.call("limits.get", {});
    assert.equal("hit" in limits[0], false);
  } finally {
    unsubscribe();
    demo.shutdown();
  }
});

test("limits popover: the account chip opens its limits and asks for fresh numbers; closing stops asking, and Accounts is one press away", async () => {
  const demo = createDemoClient({ stepMs: 0 });
  const calls: Array<{ method: string; params: unknown }> = [];
  const pages: string[] = [];
  const client: SessionsClient = {
    async call(method, params) {
      calls.push({ method, params });
      return demo.call(method, params);
    },
    addAttachment: (id, file) => demo.addAttachment(id, file),
    subscribe: (listener) => demo.subscribe(listener),
    openPage: (page) => pages.push(page),
  };
  const store = createSessionsStore(client);
  await store.start();
  await loadViews();
  const { AccountUsageChip } = await import("../src/sessions/view/AccountChip");
  const env = mountRadixDom();
  const { createRoot } = await import("react-dom/client");
  const root = createRoot(env.rootEl as unknown as Element);
  const limitCalls = () =>
    calls.filter((c) => c.method === "limits.get").map((c) => c.params);
  const all = (name: string) =>
    collect(env.body).filter((n) => attr(n, "data-slot") === name);
  const settle = () =>
    act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 10));
    });
  const open = async () => {
    await act(async () => {
      env.dispatch(all("account-chip")[0], "click", { detail: 1 });
    });
    await settle();
  };
  try {
    const thread = store
      .getSnapshot()
      .threads.find((t) => t.id === "demo-thread-idle")!;
    const show = (shown: Pick<Thread, "agent" | "accountId">) =>
      act(async () => {
        root.render(
          createElement(
            I18nContext.Provider,
            { value: i18nValue("en") },
            createElement(
              SessionsProvider,
              { store },
              createElement(AccountUsageChip, {
                thread: shown,
                isNarrow: false,
              }),
            ),
          ),
        );
      });
    await show(thread);
    assert.deepEqual(limitCalls(), [{}]);

    await open();
    assert.deepEqual(limitCalls(), [{}, { refresh: true }]);
    // The session's account alone: the others' home is the Accounts page.
    assert.deepEqual(
      all("limits-block").map((n) => attr(n, "aria-label")),
      ["Claude · Personal"],
    );
    assert.match(
      textOf(all("picker-applies-note")[0]),
      /A session keeps the account it starts with\./,
    );

    await act(async () => {
      env.pressKey("Escape");
    });
    await settle();
    assert.equal(all("limits-block").length, 0);
    assert.equal(limitCalls().length, 2);

    await open();
    await act(async () => {
      env.dispatch(all("account-limits-open")[0], "click", { detail: 1 });
    });
    await settle();
    assert.deepEqual(pages, ["hesaplar"]);
    assert.equal(all("limits-block").length, 0);

    // A sign-in that goes away takes its open menu with it: back, it opens nothing by itself.
    await open();
    assert.equal(all("limits-block").length, 1);
    await show({ agent: "claude" });
    assert.equal(all("account-chip").length, 0);
    await show(thread);
    await settle();
    assert.equal(all("account-chip").length, 1);
    assert.equal(all("limits-block").length, 0);
  } finally {
    await act(async () => root.unmount());
    env.uninstall();
    store.dispose();
    demo.shutdown();
  }
});

test("demo: limits.get answers the sample entries and a scripted `limit` line sends a limits-changed", async () => {
  const demo = createDemoClient({ stepMs: 0 });
  const batches: Batch[] = [];
  const unsubscribe = demo.subscribe((batch) => batches.push(batch));
  try {
    const { limits } = await demo.call("limits.get", {});
    assert.deepEqual(
      limits.map((e) => [e.agent, e.source, e.name, e.signedIn, e.stale]),
      [
        ["claude", "account", "Personal", true, false],
        ["claude", "account", "Work", false, true],
        ["codex", "cli", "Plus", true, false],
        ["antigravity", "cli", undefined, true, true],
      ],
    );
    assert.equal(limits[0].windows[0].usedPercent, 86);
    assert.equal(limits[2].windows.length, 2);

    await demo.call("thread.send", {
      id: "demo-thread-idle",
      clientMsgId: "limit-1",
      text: "limit 91",
    });
    for (let i = 0; i < 20; i++) {
      await new Promise((resolve) => setTimeout(resolve, 5));
    }
    const changed = batches
      .flatMap((batch) => (Array.isArray(batch) ? batch : []))
      .filter((env) => env.op === "limits-changed");
    assert.equal(changed.length, 1);
    const entry =
      changed[0].op === "limits-changed" ? changed[0].limits : undefined;
    assert.equal(entry?.accountId, "demo-account-personal");
    assert.equal(entry?.windows[0].usedPercent, 91);
    const after = await demo.call("limits.get", { refresh: true });
    assert.equal(after.limits[0].windows[0].usedPercent, 91);

    // Without the sample data, nothing has been read yet.
    const bare = createDemoClient({ stepMs: 0, seed: false });
    const fresh = await bare.call("limits.get", {});
    assert.ok(fresh.limits.every((e) => e.windows.length === 0));
    bare.shutdown();
  } finally {
    unsubscribe();
    demo.shutdown();
  }
});

// ---------------------------------------------------------------------------------------------
// Search, unread and thread actions (B6b)

/**
 * A scripted engine for the search, menu and rename tests, and the thread list or the whole page
 * mounted on it with a clock the test moves.
 */
async function b6Harness(
  options: {
    page?: boolean;
    search?: SessionsMethods["search"]["result"];
    running?: boolean;
    request?: { id: string; key: number };
  } = {},
) {
  const p = makeProject("p1", "relay");
  const threads = new Map<string, Thread>([
    [
      "t1",
      makeThread("t1", p.id, {
        title: "Fix the needle parser",
        state: options.running ? "running" : "idle",
      }),
    ],
    ["t2", makeThread("t2", p.id, { title: "Other thing", agent: "codex" })],
    ["t3", makeThread("t3", p.id, { title: "Needle archive", archived: true })],
  ]);
  const message = (id: string, threadId: string, seq: number): Item => ({
    id,
    threadId,
    seq,
    turn: 1,
    status: "completed",
    type: "user-message",
    text: `message ${id}`,
    attachments: [],
    createdAt: NOW - seq,
    updatedAt: NOW - seq,
  });
  const calls: Array<{ method: string; params: unknown }> = [];
  const listeners = new Set<(batch: Batch) => void>();
  let seq = 5;
  const push = (thread: Thread) => {
    threads.set(thread.id, thread);
    seq += 1;
    for (const listener of [...listeners])
      listener([
        { epoch: "e1", seq, prev: seq - 1, op: "thread-upsert", thread },
      ]);
  };
  const client: SessionsClient = {
    async call<M extends keyof SessionsMethods>(
      method: M,
      params: SessionsMethods[M]["params"],
    ): Promise<SessionsMethods[M]["result"]> {
      calls.push({ method, params });
      const answer = (value: unknown) => value as SessionsMethods[M]["result"];
      switch (method) {
        case "state.get": {
          const { archived } = params as { archived?: boolean };
          return answer({
            projects: [p],
            threads: [...threads.values()].filter(
              (t) => archived === true || !t.archived,
            ),
            cursor: { epoch: "e1", seq },
          });
        }
        case "agents.get":
          return answer({ agents: [makeAgent("claude"), makeAgent("codex")] });
        case "search":
          return answer(options.search ?? { threads: [], messages: [] });
        case "thread.open": {
          const { id, around } = params as { id: string; around?: string };
          if (!threads.has(id))
            throw new SessionsError("not-found", "Not found.");
          return answer({
            thread: threads.get(id),
            items: around ? [message(around, id, 2)] : [message("last", id, 9)],
            queued: [],
            more: false,
            ...(around ? { moreAfter: true } : {}),
            cursor: { epoch: "e1", seq },
          });
        }
        case "thread.update": {
          const update = params as SessionsMethods["thread.update"]["params"];
          const next = { ...threads.get(update.id)!, ...update };
          push(next);
          return answer({ thread: next });
        }
        case "thread.remove": {
          const { id } = params as { id: string };
          threads.delete(id);
          seq += 1;
          for (const listener of [...listeners])
            listener([
              { epoch: "e1", seq, prev: seq - 1, op: "thread-remove", id },
            ]);
          return answer({});
        }
        default:
          return answer({});
      }
    },
    addAttachment: () => Promise.reject(new Error("No images in this test.")),
    subscribe(listener) {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
  };

  const time = manualClock();
  const { ThreadList } = await loadViews();
  const { SessionsPage } = await import("../src/sessions/view/SessionsPage");
  const env = mountRadixDom({ storage: makeStorage() });
  const { createRoot } = await import("react-dom/client");
  const root = createRoot(env.rootEl as unknown as Element);
  const store = options.page
    ? undefined
    : createSessionsStore(client, { clock: time.clock });
  if (store) await store.start();
  const render = (request?: SessionsRequest) =>
    act(async () => {
      root.render(
        createElement(
          I18nContext.Provider,
          { value: i18nValue("en") },
          store
            ? createElement(
                SessionsProvider,
                { store },
                createElement(
                  ThreadList as (
                    p: ThreadListProps,
                  ) => ReturnType<typeof ThreadList>,
                  {},
                ),
              )
            : createElement(SessionsPage, { client, request }),
        ),
      );
    });
  await render(options.request);
  const settle = () =>
    act(async () => {
      for (let i = 0; i < 6; i++) {
        await new Promise((resolve) => setTimeout(resolve, 5));
      }
    });
  await settle();
  const all = (name: string, within: Fake = env.body) =>
    collect(within).filter((n) => attr(n, "data-slot") === name);
  const slot = (name: string, within: Fake = env.body) => all(name, within)[0];
  const row = (title: string) =>
    all("thread-row").find((n) => textOf(n).includes(title))!;
  const key = async (node: Fake, init: Record<string, unknown>) => {
    await act(async () => {
      env.dispatch(node, "keydown", init);
    });
    await settle();
  };
  return {
    env,
    calls,
    time,
    all,
    slot,
    row,
    key,
    settle,
    push,
    async request(request: SessionsRequest) {
      await render(request);
      await settle();
    },
    header: () => {
      const header = collect(env.body).find(
        (n) => attr(n, "data-slot") === "thread-header",
      );
      return header
        ? textOf(collect(header).find((n) => n.tagName === "h2")!)
        : undefined;
    },
    methodCalls: (method: string) =>
      calls.filter((c) => c.method === method).map((c) => c.params),
    async type(field: Fake, value: string) {
      await act(async () => {
        Object.assign(field, { type: "text", value });
        env.dispatch(field, "input");
      });
    },
    menuItems: () =>
      collect(env.body)
        .filter((n) => attr(n, "role") === "menuitem")
        .map((n) => textOf(n).trim()),
    async choose(label: string) {
      const item = collect(env.body).find(
        (n) => attr(n, "role") === "menuitem" && textOf(n).trim() === label,
      );
      assert.ok(item, `${label} in the menu`);
      await act(async () => {
        env.dispatch(item, "click", { detail: 1 });
      });
      await settle();
    },
    async unmount() {
      await act(async () => root.unmount());
      env.uninstall();
      store?.dispose();
    },
  };
}

test("search: title matches, then 'In messages' with the snippet's words in medium weight made of text nodes; markup in a snippet stays text; an archived match is tagged", async () => {
  const h = await b6Harness({
    search: {
      threads: ["t1", "t3"],
      messages: [
        {
          threadId: "t2",
          itemId: "i5",
          snippet: "<b>needle</b> in <img src=x onerror=alert(1)> here",
          at: NOW - 120_000,
        },
        {
          threadId: "t1",
          itemId: "i7",
          snippet: "a NEEDLE and a needle",
          at: NOW - 60_000,
        },
        {
          threadId: "gone",
          itemId: "i9",
          snippet: "needle in a removed thread",
          at: NOW,
        },
      ],
    },
  });
  try {
    const field = h.slot("thread-search")!;
    await h.type(field, "needle");
    // Titles filter at once; the engine is asked 250 ms after the last key.
    assert.deepEqual(h.methodCalls("search"), []);
    await act(async () => {
      h.time.advance(250);
    });
    await h.settle();
    assert.deepEqual(h.methodCalls("search"), [{ query: "needle" }]);

    const titles = h.all("thread-row").map((n) => textOf(n));
    assert.equal(titles.length, 2);
    assert.match(titles[0], /Fix the needle parser/);
    assert.match(titles[1], /Needle archive/);
    assert.ok(
      h.slot("archived-tag", h.all("thread-row")[1]),
      "archived title match is tagged",
    );

    const section = h.slot("search-messages")!;
    assert.equal(attr(section, "aria-label"), "In messages");
    const rows = h.all("search-message-row");
    assert.equal(rows.length, 2, "the removed thread's message is left out");
    assert.match(textOf(rows[0]), /Other thing/);
    const snippet = h.slot("search-snippet", rows[0])!;
    assert.equal(
      textOf(snippet),
      "<b>needle</b> in <img src=x onerror=alert(1)> here",
    );
    assert.equal(
      collect(snippet).filter((n) => n.tagName === "b" || n.tagName === "img")
        .length,
      0,
      "no markup became elements",
    );
    const matches = h.all("search-match", rows[1]).map((n) => textOf(n));
    assert.deepEqual(matches, ["NEEDLE", "needle"]);
    for (const match of h.all("search-match")) {
      assert.match(attr(match, "class") ?? "", /font-medium/);
      assert.ok(
        match.childNodes.every((child) => child.nodeType === 3),
        "a match holds text only",
      );
    }
  } finally {
    await h.unmount();
  }
});

test("search: Enter on a message row opens its thread at that message; Down from the field reaches the rows; Esc clears the field and gives focus back", async () => {
  const h = await b6Harness({
    search: {
      threads: [],
      messages: [
        { threadId: "t2", itemId: "i5", snippet: "the haystack", at: NOW },
      ],
    },
  });
  try {
    const field = h.slot("thread-search")!;
    const newSession = collect(h.env.body).find(
      (n) => n.tagName === "button" && textOf(n).includes("New session"),
    )!;
    // Focus came from the New session button.
    await act(async () => {
      h.env.dispatch(field, "focusin", { relatedTarget: newSession });
    });
    await h.type(field, "haystack");
    await act(async () => {
      h.time.advance(250);
    });
    await h.settle();
    const messageRow = h.slot("search-message-row")!;
    assert.ok(messageRow);
    await h.key(field, { key: "ArrowDown" });
    assert.equal(document.activeElement, messageRow as unknown as Element);

    await h.key(messageRow, { key: "Enter" });
    assert.deepEqual(h.methodCalls("thread.open").at(-1), {
      id: "t2",
      around: "i5",
    });

    await h.key(field, { key: "Escape" });
    assert.equal((field as unknown as { value: string }).value, "");
    assert.equal(h.slot("search-messages"), undefined);
    assert.equal(document.activeElement, newSession as unknown as Element);
  } finally {
    await h.unmount();
  }
});

test("search: nothing found for the words names them", async () => {
  const h = await b6Harness();
  try {
    await h.type(h.slot("thread-search")!, "zzzz");
    assert.equal(
      h.slot("search-nothing"),
      undefined,
      "not before the engine answered",
    );
    await act(async () => {
      h.time.advance(250);
    });
    await h.settle();
    const sentence = () =>
      textOf(
        collect(h.slot("search-nothing")!).find((n) => n.tagName === "p")!,
      );
    assert.equal(sentence(), "Nothing found for “zzzz”");
    // Two characters: titles only, so nothing found at once.
    await h.type(h.slot("thread-search")!, "zq");
    assert.equal(sentence(), "Nothing found for “zq”");
    assert.deepEqual(h.methodCalls("search"), [{ query: "zzzz" }]);

    // The way out: Clear search empties the field and gives it the focus.
    const clear = h.slot("search-clear", h.slot("search-nothing"))!;
    assert.equal(textOf(clear), "Clear search");
    await act(async () => {
      h.env.dispatch(clear, "click", { detail: 1 });
    });
    await h.settle();
    const field = h.slot("thread-search")!;
    assert.equal((field as unknown as { value: string }).value, "");
    assert.equal(h.slot("search-nothing"), undefined);
    assert.equal(document.activeElement, field as unknown as Element);
  } finally {
    await h.unmount();
  }
});

test("search: Esc from a title match or a message row clears the search and gives focus back to where it was before the search began", async () => {
  const h = await b6Harness({
    search: {
      threads: ["t1"],
      messages: [
        { threadId: "t2", itemId: "i5", snippet: "a needle", at: NOW },
      ],
    },
  });
  try {
    const field = h.slot("thread-search")!;
    const newSession = collect(h.env.body).find(
      (n) => n.tagName === "button" && textOf(n).includes("New session"),
    )!;
    const search = async () => {
      await act(async () => {
        h.env.dispatch(field, "focusin", { relatedTarget: newSession });
      });
      await h.type(field, "needle");
      await act(async () => {
        h.time.advance(250);
      });
      await h.settle();
    };

    // A title match: Down once, Esc.
    await search();
    await h.key(field, { key: "ArrowDown" });
    const titleRow = h.row("Fix the needle parser");
    assert.equal(document.activeElement, titleRow as unknown as Element);
    await h.key(titleRow, { key: "Escape" });
    assert.equal((field as unknown as { value: string }).value, "");
    assert.equal(h.slot("search-messages"), undefined);
    assert.equal(document.activeElement, newSession as unknown as Element);

    // A message row: Down twice, Esc. Coming back to the field from a row does not count as
    // where the search began.
    await search();
    await h.key(field, { key: "ArrowDown" });
    await h.key(h.row("Fix the needle parser"), { key: "ArrowDown" });
    const messageRow = h.slot("search-message-row")!;
    assert.equal(document.activeElement, messageRow as unknown as Element);
    await act(async () => {
      h.env.dispatch(field, "focusin", { relatedTarget: messageRow });
    });
    await h.key(messageRow, { key: "Escape" });
    assert.equal((field as unknown as { value: string }).value, "");
    assert.equal(h.slot("search-messages"), undefined);
    assert.equal(document.activeElement, newSession as unknown as Element);

    // Without a search, Esc on a row does nothing.
    await h.key(h.row("Fix the needle parser"), { key: "Escape" });
    assert.equal(h.all("thread-row").length, 2);
  } finally {
    await h.unmount();
  }
});

test("row focus: the menu closed with Esc, the Remove dialog cancelled and an action on the row give focus back to the row; once the row is gone, to the row that took its place", async () => {
  const h = await b6Harness();
  try {
    const focused = () =>
      textOf(document.activeElement as unknown as Fake).trim();
    // The menu, closed with Esc.
    await h.key(h.row("Fix the needle parser"), {
      key: "F10",
      shiftKey: true,
    });
    assert.ok(h.menuItems().length > 0, "the menu opened");
    await act(async () => {
      h.env.pressKey("Escape");
    });
    await h.settle();
    assert.equal(h.menuItems().length, 0, "the menu closed");
    assert.match(focused(), /^Fix the needle parser/);

    // The Remove dialog, cancelled.
    await h.key(h.row("Fix the needle parser"), { key: "ContextMenu" });
    await h.choose("Remove");
    const dialog = h.slot("remove-thread-dialog")!;
    const cancel = collect(dialog).find(
      (n) => n.tagName === "button" && textOf(n).trim() === "Cancel",
    )!;
    await act(async () => {
      h.env.dispatch(cancel, "click", { detail: 1 });
    });
    await h.settle();
    assert.equal(h.slot("remove-thread-dialog"), undefined);
    assert.match(focused(), /^Fix the needle parser/);

    // An action that only changes the row.
    await h.key(h.row("Other thing"), { key: "ContextMenu" });
    await h.choose("Pin");
    assert.match(focused(), /^Other thing/);

    // Removed: focus goes to the row that took its place.
    await h.key(h.row("Other thing"), { key: "ContextMenu" });
    await h.choose("Remove");
    const confirm = collect(h.slot("remove-thread-dialog")!).find(
      (n) => n.tagName === "button" && textOf(n).trim() === "Remove",
    )!;
    await act(async () => {
      h.env.dispatch(confirm, "click", { detail: 1 });
    });
    await h.settle();
    assert.deepEqual(h.methodCalls("thread.remove"), [{ id: "t2" }]);
    assert.equal(h.all("thread-row").length, 1);
    assert.match(focused(), /^Fix the needle parser/);

    // The last row removed: focus goes to the search field.
    await h.key(h.row("Fix the needle parser"), { key: "ContextMenu" });
    await h.choose("Remove");
    const last = collect(h.slot("remove-thread-dialog")!).find(
      (n) => n.tagName === "button" && textOf(n).trim() === "Remove",
    )!;
    await act(async () => {
      h.env.dispatch(last, "click", { detail: 1 });
    });
    await h.settle();
    assert.equal(h.all("thread-row").length, 0);
    assert.equal(
      document.activeElement,
      h.slot("thread-search") as unknown as Element,
    );
  } finally {
    await h.unmount();
  }
});

test("row menu: Shift+F10 or the menu key opens a thread row's menu; Mark as unread and Remove act on that row; the remove dialog names the thread and says a running turn is stopped first", async () => {
  for (const running of [false, true]) {
    const h = await b6Harness({ running });
    try {
      await h.key(h.row("Fix the needle parser"), {
        key: "F10",
        shiftKey: true,
      });
      assert.deepEqual(h.menuItems(), [
        "Pin",
        "Mark as unread",
        "Archive",
        "Remove",
      ]);
      await h.choose("Mark as unread");
      assert.deepEqual(h.methodCalls("thread.update").at(-1), {
        id: "t1",
        unread: true,
      });

      await h.key(h.row("Fix the needle parser"), { key: "ContextMenu" });
      assert.deepEqual(
        h.menuItems(),
        ["Pin", "Archive", "Remove"],
        "already unread",
      );
      await h.choose("Remove");
      const dialog = h.slot("remove-thread-dialog")!;
      assert.ok(dialog, "the remove dialog opened");
      assert.match(
        textOf(dialog),
        /This removes “Fix the needle parser” from Relay\. The session itself stays in Claude and can be continued again\./,
      );
      assert.equal(Boolean(h.slot("remove-running", dialog)), running);
      if (running) {
        assert.match(
          textOf(h.slot("remove-running", dialog)!),
          /The agent is working in it now: its turn is stopped first\./,
        );
      }
      const confirm = collect(dialog).find(
        (n) => n.tagName === "button" && textOf(n).trim() === "Remove",
      )!;
      assert.equal(attr(confirm, "data-variant"), "destructive");
      await act(async () => {
        h.env.dispatch(confirm, "click", { detail: 1 });
      });
      await h.settle();
      assert.deepEqual(h.methodCalls("thread.remove"), [{ id: "t1" }]);
    } finally {
      await h.unmount();
    }
  }
});

test("rename in place: F2 on a row turns the header's title into a field; Enter saves, Esc cancels, an empty or too long title is refused", async () => {
  const h = await b6Harness({ page: true });
  try {
    const field = () => h.slot("rename-field");
    await h.key(h.row("Other thing"), { key: "F2" });
    assert.ok(field(), "the title became a field");
    assert.equal(
      (field() as unknown as { value: string }).value,
      "Other thing",
    );

    // Empty: refused, the field stays and says why.
    await h.type(field()!, "   ");
    await h.key(field()!, { key: "Enter" });
    assert.ok(field());
    assert.equal(textOf(h.slot("rename-error")!), "A title can’t be empty.");
    assert.deepEqual(
      h.methodCalls("thread.update").filter((u) => "title" in (u as object)),
      [],
    );

    // Over 120 characters (pasted around the field's own limit): refused.
    await h.type(field()!, "x".repeat(300));
    await h.key(field()!, { key: "Enter" });
    assert.equal(
      textOf(h.slot("rename-error")!),
      "A title can be at most 120 characters.",
    );

    // Esc: unchanged.
    await h.key(field()!, { key: "Escape" });
    assert.equal(field(), undefined);
    assert.deepEqual(
      h.methodCalls("thread.update").filter((u) => "title" in (u as object)),
      [],
    );

    // Enter saves the trimmed title.
    await h.key(h.row("Other thing"), { key: "F2" });
    await h.type(field()!, "  Better name ");
    await h.key(field()!, { key: "Enter" });
    assert.equal(field(), undefined);
    assert.deepEqual(
      h.methodCalls("thread.update").filter((u) => "title" in (u as object)),
      [{ id: "t2", title: "Better name" }],
    );
    assert.match(textOf(h.slot("thread-header")!), /Better name/);
  } finally {
    await h.unmount();
  }
});

test("arriving from a notification: the page opens the thread it is asked for, on mount and while shown; an id that no longer exists leaves the page as it was", async () => {
  const h = await b6Harness({ page: true, request: { id: "t2", key: 1 } });
  try {
    assert.equal(h.header(), "Other thing");
    await h.request({ id: "t1", key: 2 });
    assert.equal(h.header(), "Fix the needle parser");
    // Gone: the thread that was open stays open.
    await h.request({ id: "gone", key: 3 });
    assert.equal(h.header(), "Fix the needle parser");
    // The same thread asked for again with a new key is fine.
    await h.request({ id: "t1", key: 4 });
    assert.equal(h.header(), "Fix the needle parser");
  } finally {
    await h.unmount();
  }
  // On mount, an id that no longer exists opens the page as usual (no thread here).
  const fresh = await b6Harness({
    page: true,
    request: { id: "gone", key: 1 },
  });
  try {
    assert.equal(fresh.header(), undefined);
    assert.ok(fresh.all("thread-row").length > 0);
  } finally {
    await fresh.unmount();
  }
});

test("archiving the open thread from its row while archived threads are hidden moves the page to the next thread", async () => {
  const h = await b6Harness({ page: true, request: { id: "t1", key: 1 } });
  try {
    assert.equal(h.header(), "Fix the needle parser");
    await h.key(h.row("Fix the needle parser"), { key: "F10", shiftKey: true });
    assert.ok(h.menuItems().includes("Rename"), "the page's rows can rename");
    await h.choose("Archive");
    assert.equal(h.header(), "Other thing");
  } finally {
    await h.unmount();
  }
});

test("demo: thread.focus keeps a thread in view from being marked unread; search finds titles and messages, archived ones too; thread.open answers the page around an item and after one", async () => {
  const demo = createDemoClient({ stepMs: 0, seed: false });
  const unsubscribe = demo.subscribe(() => {});
  try {
    const { project } = await demo.call("project.add", {
      path: "/tmp/demo-b6",
    });
    const make = (title: string) =>
      demo.call("thread.create", {
        projectId: project.id,
        agent: "claude",
        access: "edit",
        title,
      });
    const { thread: seen } = await make("Seen");
    const { thread: away } = await make("Away");
    const run = async (id: string, text: string) => {
      await demo.call("thread.send", {
        id,
        clientMsgId: `m-${id}-${text}`,
        text,
      });
      for (let i = 0; i < 50; i++) {
        const { thread } = await demo.call("thread.open", { id });
        if (thread.state === "idle") return thread;
        await new Promise((resolve) => setTimeout(resolve, 5));
      }
      throw new Error("the turn did not end");
    };
    await demo.call("thread.focus", { id: seen.id });
    assert.equal((await run(seen.id, "say a needle here")).unread, false);
    assert.equal((await run(away.id, "say hay")).unread, true);
    await demo.call("thread.focus", { id: null });
    assert.equal((await run(seen.id, "say more")).unread, true);

    await demo.call("thread.update", {
      id: away.id,
      archived: true,
      title: "Needle notes",
    });
    const found = await demo.call("search", { query: "NEEDLE" });
    assert.deepEqual(found.threads, [away.id]);
    assert.ok(found.messages.length >= 1);
    assert.ok(
      found.messages.every((m) => m.snippet.toLowerCase().includes("needle")),
    );
    assert.deepEqual((await demo.call("search", { query: "ne" })).messages, []);

    // A long thread: the page around its first message, then the page after it.
    await run(
      seen.id,
      Array.from({ length: 30 }, (_, k) => `say line ${k}`).join("\n"),
    );
    const first = (await demo.call("thread.open", { id: seen.id, limit: 500 }))
      .items[0];
    const around = await demo.call("thread.open", {
      id: seen.id,
      around: first.id,
      limit: 10,
    });
    assert.equal(around.items[0].id, first.id);
    assert.equal(around.more, false);
    assert.equal(around.moreAfter, true);
    const after = await demo.call("thread.open", {
      id: seen.id,
      after: around.items.at(-1)!.seq,
      limit: 10,
    });
    assert.equal(after.items[0].seq, around.items.at(-1)!.seq + 1);
    await assert.rejects(
      demo.call("thread.open", { id: seen.id, around: "missing" }),
      (error) => error instanceof SessionsError && error.code === "invalid",
    );
  } finally {
    unsubscribe();
    demo.shutdown();
  }
});
