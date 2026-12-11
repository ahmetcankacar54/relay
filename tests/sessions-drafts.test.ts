import assert from "node:assert/strict";
import test from "node:test";
import { act, createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import type {
  AgentInfo,
  Project,
  SessionsMethods,
  Thread,
} from "../shared/sessions";
import { I18nContext } from "../src/data/i18n";
import {
  DRAFTS_STORAGE_KEY,
  DRAFT_WRITE_THROTTLE_MS,
  MAX_DRAFTS,
  MAX_DRAFT_CHARS,
  createDraftWriter,
  deleteDraft,
  getDraftKeysSnapshot,
  loadDraft,
  newSessionDraftKey,
  saveDraft,
  threadDraftKey,
} from "../src/sessions/lib/drafts";
import {
  SessionsError,
  type Batch,
  type SessionsClient,
} from "../src/sessions/client/types";
import { SessionsProvider, createSessionsStore } from "../src/sessions/store";
import { ThreadList } from "../src/sessions/view/ThreadList";
import { ThreadView } from "../src/sessions/view/ThreadView";
import { fakeDom, find, readableText, type Fake } from "./fake-dom";
import { i18nValue } from "./i18n";

const NOW = Date.parse("2026-12-08T18:00:00Z");

function makeStorage(initial: Record<string, string> = {}): Storage & {
  writes: number;
} {
  const map = new Map<string, string>(Object.entries(initial));
  const storage = {
    writes: 0,
    get length() {
      return map.size;
    },
    clear() {
      map.clear();
    },
    getItem(key: string) {
      return map.get(key) ?? null;
    },
    key(index: number) {
      return [...map.keys()][index] ?? null;
    },
    removeItem(key: string) {
      storage.writes += 1;
      map.delete(key);
    },
    setItem(key: string, value: string) {
      storage.writes += 1;
      map.set(key, String(value));
    },
  };
  return storage;
}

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

function makeScriptedClient(initial: {
  projects: Project[];
  threads: Thread[];
  onSend?: (
    params: SessionsMethods["thread.send"]["params"],
  ) => SessionsMethods["thread.send"]["result"];
}) {
  let seq = 1;
  const listeners = new Set<(batch: Batch) => void>();
  const threads = new Map(initial.threads.map((t) => [t.id, { ...t }]));
  const sent: Array<{ threadId: string; text: string }> = [];

  const client: SessionsClient = {
    async call<M extends keyof SessionsMethods>(
      method: M,
      params: SessionsMethods[M]["params"],
    ): Promise<SessionsMethods[M]["result"]> {
      switch (method) {
        case "state.get":
          return {
            projects: initial.projects,
            threads: [...threads.values()],
            cursor: { epoch: "e1", seq },
          } as SessionsMethods[M]["result"];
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
                efforts: [],
                isDefault: true,
                variants: [],
              },
            ],
          } as SessionsMethods[M]["result"];
        case "thread.create": {
          const p = params as SessionsMethods["thread.create"]["params"];
          const created = makeThread(
            `created-${threads.size + 1}`,
            p.projectId,
            {
              agent: p.agent,
              access: p.access,
              title: p.title ?? "",
            },
          );
          threads.set(created.id, created);
          seq += 1;
          for (const listener of [...listeners]) {
            listener([
              {
                epoch: "e1",
                seq,
                prev: seq - 1,
                op: "thread-upsert",
                thread: created,
              },
            ]);
          }
          return { thread: created } as SessionsMethods[M]["result"];
        }
        case "thread.open": {
          const p = params as SessionsMethods["thread.open"]["params"];
          const thread = threads.get(p.id);
          if (!thread) throw new SessionsError("not-found", "Not found.");
          return {
            thread,
            items: [],
            queued: [],
            more: false,
            cursor: { epoch: "e1", seq },
          } as SessionsMethods[M]["result"];
        }
        case "thread.send": {
          const p = params as SessionsMethods["thread.send"]["params"];
          sent.push({ threadId: p.id, text: p.text });
          if (initial.onSend) {
            return initial.onSend(p) as SessionsMethods[M]["result"];
          }
          return {
            queued: false,
            message: {
              id: p.clientMsgId,
              threadId: p.id,
              text: p.text,
              attachments: [],
              options: p.options ?? { access: "edit" },
              state: "started",
              createdAt: NOW,
            },
          } as SessionsMethods[M]["result"];
        }
        case "thread.remove": {
          const p = params as SessionsMethods["thread.remove"]["params"];
          threads.delete(p.id);
          seq += 1;
          for (const listener of [...listeners]) {
            listener([
              {
                epoch: "e1",
                seq,
                prev: seq - 1,
                op: "thread-remove",
                id: p.id,
              },
            ]);
          }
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
  };

  return { client, sent };
}

test("saves, restores, and deletes drafts per thread and per new-session project under relay.sessions.drafts.v1", () => {
  const storage = makeStorage();

  saveDraft(threadDraftKey("t1"), "Fix the spacing\nwith trailing space ", {
    storage,
    now: 1000,
  });
  saveDraft(newSessionDraftKey("p1"), "Start a new audit", {
    storage,
    now: 2000,
  });
  saveDraft(newSessionDraftKey("p2"), "Second project draft", {
    storage,
    now: 3000,
  });

  const raw = storage.getItem(DRAFTS_STORAGE_KEY);
  assert.ok(raw, "stored under relay.sessions.drafts.v1");
  assert.equal(
    loadDraft(threadDraftKey("t1"), storage),
    "Fix the spacing\nwith trailing space ",
  );
  assert.equal(
    loadDraft(newSessionDraftKey("p1"), storage),
    "Start a new audit",
  );
  assert.equal(
    loadDraft(newSessionDraftKey("p2"), storage),
    "Second project draft",
  );
  assert.equal(loadDraft(threadDraftKey("missing"), storage), undefined);

  // Whitespace-only clears the draft entry.
  saveDraft(threadDraftKey("t1"), "   \n  ", { storage, now: 4000 });
  assert.equal(loadDraft(threadDraftKey("t1"), storage), undefined);

  deleteDraft(newSessionDraftKey("p1"), storage);
  assert.equal(loadDraft(newSessionDraftKey("p1"), storage), undefined);
  assert.equal(
    loadDraft(newSessionDraftKey("p2"), storage),
    "Second project draft",
  );
});

test("enforces the 200-draft cap (evicting oldest first) and the 20,000-character length cap", () => {
  const storage = makeStorage();

  for (let i = 0; i < MAX_DRAFTS + 5; i++) {
    saveDraft(threadDraftKey(`t-${i}`), `Draft ${i}`, {
      storage,
      now: 1_000 + i,
    });
  }

  const keysAfterCap = getDraftKeysSnapshot(storage);
  assert.equal(keysAfterCap.size, MAX_DRAFTS);
  for (let i = 0; i < 5; i++) {
    assert.equal(
      loadDraft(threadDraftKey(`t-${i}`), storage),
      undefined,
      `oldest draft t-${i} evicted`,
    );
  }
  assert.equal(loadDraft(threadDraftKey("t-5"), storage), "Draft 5");
  assert.equal(loadDraft(threadDraftKey("t-204"), storage), "Draft 204");

  // Updating an older draft refreshes its timestamp so a newer eviction drops the next oldest.
  saveDraft(threadDraftKey("t-5"), "Refreshed draft 5", {
    storage,
    now: 10_000,
  });
  saveDraft(threadDraftKey("t-205"), "Brand new draft", {
    storage,
    now: 10_001,
  });
  assert.equal(loadDraft(threadDraftKey("t-5"), storage), "Refreshed draft 5");
  assert.equal(loadDraft(threadDraftKey("t-6"), storage), undefined);
  assert.equal(loadDraft(threadDraftKey("t-205"), storage), "Brand new draft");

  // Length cap: 20,000 Unicode characters (never splits surrogate pairs).
  const longAscii = "a".repeat(MAX_DRAFT_CHARS + 500);
  saveDraft(threadDraftKey("long-ascii"), longAscii, { storage, now: 20_000 });
  const loadedAscii = loadDraft(threadDraftKey("long-ascii"), storage);
  assert.equal(loadedAscii?.length, MAX_DRAFT_CHARS);

  const emoji = "😀"; // 2 UTF-16 code units, 1 Unicode scalar value
  const longEmoji = emoji.repeat(MAX_DRAFT_CHARS + 10);
  saveDraft(threadDraftKey("long-emoji"), longEmoji, { storage, now: 20_001 });
  const loadedEmoji = loadDraft(threadDraftKey("long-emoji"), storage);
  assert.ok(loadedEmoji);
  assert.equal([...loadedEmoji].length, MAX_DRAFT_CHARS);
  assert.equal(loadedEmoji, emoji.repeat(MAX_DRAFT_CHARS));
});

test("draft writer throttles writes to at most twice a second while typing and flushes immediately on leave", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"], now: NOW });
  const storage = makeStorage();
  const writer = createDraftWriter({ storage });
  try {
    writer.schedule("t1", "a");
    assert.equal(storage.writes, 1);
    assert.equal(loadDraft("t1", storage), "a");

    // Rapid typing within 500 ms does not write again yet.
    t.mock.timers.tick(100);
    writer.schedule("t1", "ab");
    t.mock.timers.tick(100);
    writer.schedule("t1", "abc");
    t.mock.timers.tick(100);
    writer.schedule("t1", "abcd");
    assert.equal(storage.writes, 1);

    // At 500 ms the throttled write lands (2 writes total in the first second).
    t.mock.timers.tick(DRAFT_WRITE_THROTTLE_MS - 300);
    assert.equal(storage.writes, 2);
    assert.equal(loadDraft("t1", storage), "abcd");

    // Leaving before the next 500 ms interval flushes immediately.
    t.mock.timers.tick(50);
    writer.schedule("t1", "abcde");
    assert.equal(storage.writes, 2);
    writer.flush();
    assert.equal(storage.writes, 3);
    assert.equal(loadDraft("t1", storage), "abcde");
  } finally {
    writer.dispose();
  }
});

test("missing or throwing storage fails quietly without throwing", () => {
  const brokenStorage: Storage = {
    length: 0,
    clear() {
      throw new Error("QuotaExceededError");
    },
    getItem() {
      throw new Error("SecurityError");
    },
    key() {
      throw new Error("SecurityError");
    },
    removeItem() {
      throw new Error("QuotaExceededError");
    },
    setItem() {
      throw new Error("QuotaExceededError");
    },
  };

  assert.doesNotThrow(() => {
    saveDraft("t1", "hello", { storage: brokenStorage });
    assert.equal(loadDraft("t1", brokenStorage), undefined);
    deleteDraft("t1", brokenStorage);
    assert.equal(getDraftKeysSnapshot(brokenStorage).size, 0);

    const writer = createDraftWriter({ storage: brokenStorage });
    writer.schedule("t1", "hello");
    writer.flush();
    writer.clear("t1");
    writer.dispose();
  });

  // No window/localStorage at all also fails quietly.
  assert.doesNotThrow(() => {
    saveDraft("t1", "hello");
    assert.equal(loadDraft("t1"), undefined);
    deleteDraft("t1");
    assert.equal(getDraftKeysSnapshot().size, 0);
  });
});

test("ThreadView restores drafts with caret at the end, flushes on leave, clears on send, and deletes on thread removal", async () => {
  const storage = makeStorage();
  const p1 = makeProject("p1", "relay");
  const p2 = makeProject("p2", "storefront");
  const t1 = makeThread("t1", p1.id, { title: "First" });
  const t2 = makeThread("t2", p1.id, { title: "Second" });

  const script = makeScriptedClient({ projects: [p1, p2], threads: [t1, t2] });
  const store = createSessionsStore(script.client);
  await store.start();
  await store.openThread("t1");

  const dom = fakeDom({ localStorage: () => storage });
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

    // Type a draft in t1 and switch to t2 immediately -> t1 draft is flushed on leave.
    await act(async () => {
      const ta = textarea();
      Object.assign(ta, { value: "Draft one" });
      dom.dispatch(ta, "input");
      Object.assign(ta, { value: "Draft one updated" });
      dom.dispatch(ta, "input");
    });
    await act(async () => {
      await store.openThread("t2");
    });
    assert.equal(loadDraft(threadDraftKey("t1"), storage), "Draft one updated");
    assert.equal(textarea().value, "");

    // Type a draft in t2, then switch back to t1 -> t1 draft restores with caret at the end.
    await act(async () => {
      const ta = textarea();
      Object.assign(ta, { value: "Draft two" });
      dom.dispatch(ta, "input");
    });
    await act(async () => {
      await store.openThread("t1");
    });
    assert.equal(textarea().value, "Draft one updated");
    assert.equal(textarea().selectionStart, "Draft one updated".length);
    assert.equal(textarea().selectionEnd, "Draft one updated".length);

    // Sending clears t1's draft from both composer and storage.
    await act(async () => {
      dom.dispatch(textarea(), "keydown", { key: "Enter" });
      await Promise.resolve();
    });
    assert.deepEqual(script.sent, [
      { threadId: "t1", text: "Draft one updated" },
    ]);
    assert.equal(textarea().value, "");
    assert.equal(loadDraft(threadDraftKey("t1"), storage), undefined);

    // Open t2 (draft restored), then remove t2 -> its draft is deleted and not resurrected on leave.
    await act(async () => {
      await store.openThread("t2");
    });
    assert.equal(textarea().value, "Draft two");
    await act(async () => {
      await store.removeThread("t2");
    });
    assert.equal(loadDraft(threadDraftKey("t2"), storage), undefined);

    // In new-session view (now active after removing t2), drafts are stored per project and cleared on send.
    await act(async () => {
      const ta = textarea();
      Object.assign(ta, { value: "New session draft" });
      dom.dispatch(ta, "input");
    });
    assert.equal(
      loadDraft(newSessionDraftKey("p1"), storage),
      "New session draft",
    );
    await act(async () => {
      dom.dispatch(textarea(), "keydown", { key: "Enter" });
      await Promise.resolve();
    });
    assert.equal(loadDraft(newSessionDraftKey("p1"), storage), undefined);
  } finally {
    if (root) await act(async () => root!.unmount());
    dom.uninstall();
    store.dispose();
  }
});

test("thread list shows a pencil draft mark unless a higher-priority state mark (waiting, working, failed) applies", async () => {
  const storage = makeStorage();
  const p = makeProject("p1", "relay");
  const threads: Thread[] = [
    makeThread("t-idle", p.id, { title: "Idle draft", state: "idle" }),
    makeThread("t-interrupted", p.id, {
      title: "Interrupted draft",
      state: "interrupted",
    }),
    makeThread("t-running", p.id, {
      title: "Running draft",
      state: "running",
    }),
    makeThread("t-queued", p.id, { title: "Queued draft", state: "queued" }),
    makeThread("t-approval", p.id, {
      title: "Approval draft",
      state: "waiting-approval",
    }),
    makeThread("t-input", p.id, {
      title: "Input draft",
      state: "waiting-input",
    }),
    makeThread("t-failed", p.id, { title: "Failed draft", state: "failed" }),
    makeThread("t-clean", p.id, { title: "No draft", state: "idle" }),
  ];

  for (const thread of threads) {
    if (thread.id !== "t-clean") {
      saveDraft(threadDraftKey(thread.id), `Unsent text for ${thread.id}`, {
        storage,
        now: NOW,
      });
    }
  }

  const script = makeScriptedClient({ projects: [p], threads });
  const store = createSessionsStore(script.client);
  await store.start();

  const dom = fakeDom({ localStorage: () => storage });
  dom.install();
  try {
    const htmlEn = renderToStaticMarkup(
      createElement(
        I18nContext.Provider,
        { value: i18nValue("en") },
        createElement(SessionsProvider, { store }, createElement(ThreadList)),
      ),
    );
    const rowFor = (html: string, id: string) => {
      const marker = `data-thread-id="${id}"`;
      const start = html.indexOf(marker);
      assert.ok(start >= 0, `row ${id} rendered`);
      return html.slice(start, html.indexOf("</a>", start));
    };

    // Idle and interrupted threads with drafts show the Draft pencil mark (tooltip + sr-only text).
    assert.match(rowFor(htmlEn, "t-idle"), /data-state-mark="draft"/);
    assert.match(rowFor(htmlEn, "t-idle"), /title="Draft"/);
    assert.match(
      rowFor(htmlEn, "t-idle"),
      /<span class="sr-only">Draft<\/span>/,
    );
    assert.match(rowFor(htmlEn, "t-interrupted"), /data-state-mark="draft"/);

    // Waiting, working, and failed marks take priority over the draft pencil mark.
    assert.match(rowFor(htmlEn, "t-running"), /data-state-mark="working"/);
    assert.match(rowFor(htmlEn, "t-queued"), /data-state-mark="working"/);
    assert.match(
      rowFor(htmlEn, "t-approval"),
      /data-state-mark="waiting-approval"/,
    );
    assert.match(rowFor(htmlEn, "t-input"), /data-state-mark="waiting-input"/);
    assert.match(rowFor(htmlEn, "t-failed"), /data-state-mark="failed"/);

    // Idle thread without a draft shows its normal relative time.
    assert.match(rowFor(htmlEn, "t-clean"), /data-state-mark="idle"/);

    // Turkish tooltip and screen-reader copy.
    const htmlTr = renderToStaticMarkup(
      createElement(
        I18nContext.Provider,
        { value: i18nValue("tr") },
        createElement(SessionsProvider, { store }, createElement(ThreadList)),
      ),
    );
    assert.match(rowFor(htmlTr, "t-idle"), /title="Taslak"/);
    assert.match(
      rowFor(htmlTr, "t-idle"),
      /<span class="sr-only">Taslak<\/span>/,
    );
  } finally {
    dom.uninstall();
    store.dispose();
  }
});
