import assert from "node:assert/strict";
import test from "node:test";
import { act, createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import type {
  AgentInfo,
  Item,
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
import { sortThreads } from "../src/sessions/lib/threads";
import { SessionsProvider, createSessionsStore } from "../src/sessions/store";
import { ThreadList } from "../src/sessions/view/ThreadList";
import { ThreadView } from "../src/sessions/view/ThreadView";
import { fakeDom, find, readableText, textOf, type Fake } from "./fake-dom";
import { i18nValue } from "./i18n";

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
  },
  options: { openExternal?: (url: string) => void } = {},
) {
  let seq = 1;
  const listeners = new Set<(batch: Batch) => void>();
  const sent: Array<{ threadId: string; text: string }> = [];
  const updates: Array<SessionsMethods["thread.update"]["params"]> = [];
  const threads = new Map(initial.threads.map((t) => [t.id, { ...t }]));
  const itemsByThread = new Map<string, Item[]>(
    Object.entries(initial.itemsByThread ?? {}).map(([k, v]) => [k, [...v]]),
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
            queued: [],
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
          return {
            queued: false,
            message: {
              id: p.clientMsgId,
              threadId: p.id,
              text: p.text,
              attachments: [],
              options: { access: "edit" },
              state: "started",
              createdAt: NOW,
            },
          } as SessionsMethods[M]["result"];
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

test("Enter sends, Shift+Enter does not, and Send is disabled when empty and while a turn runs", async () => {
  const p = makeProject("p1", "relay");
  const t1 = makeThread("t1", p.id, { title: "Chat", state: "idle" });
  const script = scriptedClient({ projects: [p], threads: [t1] });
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
    });
    assert.deepEqual(script.sent, [{ threadId: "t1", text: "Hello" }]);

    // While a turn runs, Send stays disabled even with text typed.
    await act(async () => {
      script.pushThread({ ...t1, state: "running" });
    });
    await act(async () => {
      const ta = textarea()!;
      Object.assign(ta, { value: "Blocked while running" });
      dom.dispatch(ta, "input");
    });
    assert.equal(attr(sendButton(), "disabled"), "");
    assert.ok(
      find(container, (n) => attr(n, "data-slot") === "composer-stop"),
      "Stop button shown while running",
    );
    await act(async () => {
      dom.dispatch(textarea()!, "keydown", { key: "Enter" });
    });
    assert.equal(script.sent.length, 1);
  } finally {
    if (root) await act(async () => root!.unmount());
    dom.uninstall();
    store.dispose();
  }
});

test("scrolling keeps bottom in view when at bottom, and stays put with Jump to latest pill when scrolled up", async () => {
  const p = makeProject("p1", "relay");
  const t1 = makeThread("t1", p.id, { title: "Long", state: "running" });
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
