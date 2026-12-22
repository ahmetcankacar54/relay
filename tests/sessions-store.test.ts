import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { I18nContext } from "../src/data/i18n";
import { i18nValue } from "./i18n";
import { createDemoClient } from "../src/sessions/client/demo";
import { randomUuid } from "../src/sessions/id";
import { SessionsPage } from "../src/sessions/view/SessionsPage";
import type {
  AgentInfo,
  Cursor,
  Item,
  Limits,
  Message,
  Model,
  Op,
  Project,
  SessionsMethods,
  Thread,
} from "../shared/sessions";
import {
  SessionsError,
  type Batch,
  type SessionsClient,
} from "../src/sessions/client/types";
import {
  LIMITS_REFRESH_MS,
  SessionsProvider,
  createSessionsStore,
  useSessions,
} from "../src/sessions/store";

const UUID_V4_RE =
  /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/;

function makeProject(id: string, name = id): Project {
  return {
    id,
    path: `/tmp/${name}`,
    name,
    phone: false,
    createdAt: 1000,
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
    turn: 0,
    createdAt: 1000,
    updatedAt: 1000,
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

interface RecordedCall {
  method: keyof SessionsMethods;
  params: unknown;
}

type Handler<M extends keyof SessionsMethods> = (
  params: SessionsMethods[M]["params"],
) => Promise<SessionsMethods[M]["result"]> | SessionsMethods[M]["result"];

function scriptedClient() {
  const listeners = new Set<(batch: Batch) => void>();
  const calls: RecordedCall[] = [];
  const handlers: { [M in keyof SessionsMethods]?: Handler<M> } = {
    "agents.get": () => ({
      agents: [makeAgent("claude"), makeAgent("codex")],
    }),
  };

  const client: SessionsClient = {
    async call<M extends keyof SessionsMethods>(
      method: M,
      params: SessionsMethods[M]["params"],
    ): Promise<SessionsMethods[M]["result"]> {
      calls.push({ method, params });
      const handler = handlers[method] as Handler<M> | undefined;
      if (!handler) {
        throw new SessionsError("invalid", `No scripted handler for ${method}`);
      }
      return await handler(params);
    },
    addAttachment: () => Promise.reject(new Error("No images in this test.")),
    subscribe(listener) {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
  };

  return {
    client,
    calls,
    on<M extends keyof SessionsMethods>(method: M, handler: Handler<M>) {
      (handlers as Record<string, unknown>)[method] = handler;
    },
    push(batch: Batch) {
      for (const listener of [...listeners]) listener(batch);
    },
  };
}

const flush = () => new Promise((resolve) => setTimeout(resolve, 0));

test("applies live operations in order and ignores envelopes at or below the cursor", async () => {
  const script = scriptedClient();
  const p1 = makeProject("p1", "alpha");
  const t1 = makeThread("t1", "p1", { title: "Initial" });
  const initialItem: Item = {
    id: "i1",
    threadId: "t1",
    seq: 1,
    turn: 1,
    status: "in-progress",
    type: "assistant-message",
    text: "Hel",
    truncated: false,
    createdAt: 1000,
    updatedAt: 1000,
  };

  script.on("state.get", () => ({
    projects: [p1],
    threads: [t1],
    cursor: { epoch: "e1", seq: 5 },
  }));
  script.on("thread.open", () => ({
    thread: t1,
    items: [initialItem],
    queued: [],
    more: false,
    cursor: { epoch: "e1", seq: 7 },
  }));

  const store = createSessionsStore(script.client);
  await store.start();
  assert.equal(store.getSnapshot().projects.length, 1);
  assert.equal(store.getSnapshot().threads[0].title, "Initial");

  // Envelopes at or below cursor (seq 4 and 5) are ignored.
  script.push([
    {
      epoch: "e1",
      seq: 4,
      prev: 3,
      op: "thread-upsert",
      thread: makeThread("t1", "p1", { title: "Stale 4" }),
    },
    {
      epoch: "e1",
      seq: 5,
      prev: 4,
      op: "thread-upsert",
      thread: makeThread("t1", "p1", { title: "Stale 5" }),
    },
  ]);
  assert.equal(store.getSnapshot().threads[0].title, "Initial");
  assert.equal(store.getSnapshot().cursor?.seq, 5);

  // seq 6 and 7 apply in order.
  script.push([
    {
      epoch: "e1",
      seq: 6,
      prev: 5,
      op: "thread-upsert",
      thread: makeThread("t1", "p1", { title: "Updated 6" }),
    },
    {
      epoch: "e1",
      seq: 7,
      prev: 6,
      op: "project-upsert",
      project: makeProject("p2", "beta"),
    },
  ]);
  assert.equal(store.getSnapshot().threads[0].title, "Updated 6");
  assert.equal(store.getSnapshot().projects.length, 2);
  assert.equal(store.getSnapshot().cursor?.seq, 7);

  // Open thread at cursor seq 7: envelopes <= 7 are ignored for open thread, seq 8 applies.
  await store.openThread("t1");
  script.push([
    {
      epoch: "e1",
      seq: 7,
      prev: 6,
      op: "item-append",
      threadId: "t1",
      itemId: "i1",
      field: "text",
      chunk: "DUPLICATE",
    },
    {
      epoch: "e1",
      seq: 8,
      prev: 7,
      op: "item-append",
      threadId: "t1",
      itemId: "i1",
      field: "text",
      chunk: "lo",
    },
  ]);

  const open = store.getSnapshot().openThread;
  assert.ok(open);
  assert.equal(open.items[0].type, "assistant-message");
  assert.equal(open.items[0].text, "Hello");
  assert.equal(open.cursor.seq, 8);
  store.dispose();
});

test("a missing folder is looked for again on request, and only that mark is taken from the answer", async () => {
  const script = scriptedClient();
  const gone = { ...makeProject("p1", "disk"), missing: true };
  let answer: Project[] = [gone, makeProject("p2", "here")];
  let fail = false;
  script.on("state.get", () => {
    if (fail) throw new SessionsError("internal", "no answer");
    return {
      projects: answer,
      threads: [],
      cursor: { epoch: "e1", seq: 5 },
    };
  });
  const asked = () => script.calls.filter((c) => c.method === "state.get");
  const store = createSessionsStore(script.client);
  await store.start();
  const before = store.getSnapshot();
  assert.equal(before.projects[0].missing, true);

  // Still gone, or no answer: nothing on the page changes.
  await store.lookForFolders();
  fail = true;
  await store.lookForFolders();
  assert.equal(store.getSnapshot(), before);
  assert.equal(asked().length, 3);

  // Back, with a project the page has not been told of yet: that one comes as its own operation.
  fail = false;
  answer = [{ ...makeProject("p1", "renamed") }, makeProject("p3", "new")];
  await store.lookForFolders();
  assert.deepEqual(store.getSnapshot().projects, [
    makeProject("p1", "disk"),
    makeProject("p2", "here"),
  ]);
  assert.deepEqual(store.getSnapshot().cursor, before.cursor);

  // Nothing is missing any more: nothing is asked.
  await store.lookForFolders();
  assert.equal(asked().length, 4);
  store.dispose();
});

test("an answer about the folders that a newer sync overtook changes nothing", async () => {
  const script = scriptedClient();
  const answers: Array<(missing: boolean) => void> = [];
  script.on(
    "state.get",
    () =>
      new Promise((resolve) => {
        answers.push((missing) =>
          resolve({
            projects: [
              { ...makeProject("p1", "disk"), ...(missing && { missing }) },
            ],
            threads: [],
            cursor: { epoch: "e1", seq: 5 },
          }),
        );
      }),
  );
  const missing = () => store.getSnapshot().projects[0].missing;
  const store = createSessionsStore(script.client);
  const started = store.start();
  answers[0](true);
  await started;

  // The folder was there for a moment, and the sync after it already saw it gone again.
  const look = store.lookForFolders();
  const newer = store.resync();
  answers[2](true);
  await newer;
  answers[1](false);
  await look;
  assert.equal(missing(), true);

  // One asked before the page was left does not land in the page opened after it.
  const left = store.lookForFolders();
  store.dispose();
  const again = store.start();
  answers[4](true);
  await again;
  answers[3](false);
  await left;
  assert.equal(missing(), true);
  store.dispose();
});

test("a jump in seq whose prev is the cursor is applied and does not resync", async () => {
  const script = scriptedClient();
  let stateGets = 0;
  let threadOpens = 0;
  const t1 = makeThread("t1", "p1", { title: "v0" });

  script.on("state.get", () => {
    stateGets += 1;
    return {
      projects: [makeProject("p1")],
      threads: [t1],
      cursor: { epoch: "e1", seq: 10 },
    };
  });
  script.on("thread.open", () => {
    threadOpens += 1;
    return {
      thread: t1,
      items: [
        {
          id: "i1",
          threadId: "t1",
          seq: 1,
          turn: 1,
          status: "in-progress",
          type: "assistant-message",
          text: "Hi",
          truncated: false,
          createdAt: 1000,
          updatedAt: 1000,
        },
      ],
      queued: [],
      more: false,
      cursor: { epoch: "e1", seq: 10 },
    };
  });

  const store = createSessionsStore(script.client);
  await store.start();
  await store.openThread("t1");

  script.push([
    {
      epoch: "e1",
      seq: 25,
      prev: 10,
      op: "thread-upsert",
      thread: makeThread("t1", "p1", { title: "jumped-25" }),
    },
    {
      epoch: "e1",
      seq: 40,
      prev: 25,
      op: "item-append",
      threadId: "t1",
      itemId: "i1",
      field: "text",
      chunk: " there",
    },
  ]);
  await flush();

  assert.equal(stateGets, 1);
  assert.equal(threadOpens, 1);
  assert.equal(store.getSnapshot().threads[0].title, "jumped-25");
  assert.equal(store.getSnapshot().cursor?.seq, 40);
  const item = store.getSnapshot().openThread?.items[0];
  assert.ok(item && item.type === "assistant-message");
  assert.equal(item.text, "Hi there");
  assert.equal(store.getSnapshot().openThread?.cursor.seq, 40);
  store.dispose();
});

test("a jump with a prev at or below the cursor is applied, and a skipping stream with consistent prev never resyncs", async () => {
  const script = scriptedClient();
  let stateGets = 0;
  let threadOpens = 0;
  const t1 = makeThread("t1", "p1", { title: "start" });

  script.on("state.get", () => {
    stateGets += 1;
    return {
      projects: [makeProject("p1")],
      threads: [t1],
      cursor: { epoch: "e1", seq: 10 },
    };
  });
  script.on("thread.open", () => {
    threadOpens += 1;
    return {
      thread: t1,
      items: [
        {
          id: "i1",
          threadId: "t1",
          seq: 1,
          turn: 1,
          status: "in-progress",
          type: "assistant-message",
          text: "",
          truncated: false,
          createdAt: 1000,
          updatedAt: 1000,
        },
      ],
      queued: [],
      more: false,
      cursor: { epoch: "e1", seq: 10 },
    };
  });

  const store = createSessionsStore(script.client);
  await store.start();
  await store.openThread("t1");

  // Jump with prev below cursor (prev 6 <= 10), then consistent skipping chain: 15 -> 22 -> 31 -> 50.
  script.push([
    {
      epoch: "e1",
      seq: 15,
      prev: 6,
      op: "item-append",
      threadId: "t1",
      itemId: "i1",
      field: "text",
      chunk: "a",
    },
    {
      epoch: "e1",
      seq: 22,
      prev: 15,
      op: "item-append",
      threadId: "t1",
      itemId: "i1",
      field: "text",
      chunk: "b",
    },
    {
      epoch: "e1",
      seq: 31,
      prev: 22,
      op: "thread-upsert",
      thread: makeThread("t1", "p1", { title: "at-31" }),
    },
    {
      epoch: "e1",
      seq: 50,
      prev: 31,
      op: "item-append",
      threadId: "t1",
      itemId: "i1",
      field: "text",
      chunk: "c",
    },
  ]);
  await flush();

  assert.equal(stateGets, 1);
  assert.equal(threadOpens, 1);
  assert.equal(store.getSnapshot().cursor?.seq, 50);
  assert.equal(store.getSnapshot().openThread?.cursor.seq, 50);
  assert.equal(store.getSnapshot().threads[0].title, "at-31");
  const item = store.getSnapshot().openThread?.items[0];
  assert.ok(item && item.type === "assistant-message");
  assert.equal(item.text, "abc");
  store.dispose();
});

test("resyncs on prev above global cursor, prev above open thread cursor, epoch change, or explicit resync", async () => {
  const script = scriptedClient();
  let stateVersion = 0;
  let openVersion = 0;
  const snapshots: Array<{
    projects: Project[];
    threads: Thread[];
    cursor: Cursor;
    openSeq?: number;
  }> = [
    {
      projects: [makeProject("p1")],
      threads: [makeThread("t1", "p1", { title: "v0" })],
      cursor: { epoch: "e1", seq: 10 },
    },
    {
      projects: [makeProject("p1")],
      threads: [makeThread("t1", "p1", { title: "v1-after-global-loss" })],
      cursor: { epoch: "e1", seq: 20 },
      // Open thread snapshot lags behind global cursor so we can test open-thread-only loss next.
      openSeq: 15,
    },
    {
      projects: [makeProject("p1")],
      threads: [makeThread("t1", "p1", { title: "v2-after-open-loss" })],
      cursor: { epoch: "e1", seq: 30 },
    },
    {
      projects: [makeProject("p1"), makeProject("p2")],
      threads: [makeThread("t1", "p1", { title: "v3-after-epoch" })],
      cursor: { epoch: "e2", seq: 3 },
    },
    {
      projects: [makeProject("p2")],
      threads: [makeThread("t1", "p2", { title: "v4-after-resync" })],
      cursor: { epoch: "e2", seq: 9 },
    },
  ];

  script.on("state.get", () => {
    const snap = snapshots[stateVersion++];
    return {
      projects: snap.projects,
      threads: snap.threads,
      cursor: snap.cursor,
    };
  });
  script.on("thread.open", () => {
    const v = openVersion++;
    const snap = snapshots[Math.min(v, snapshots.length - 1)];
    return {
      thread: snap.threads[0],
      items: [
        {
          id: `item-${v}`,
          threadId: "t1",
          seq: 1,
          turn: 1,
          status: "completed",
          type: "assistant-message",
          text: `snap-${v}`,
          truncated: false,
          createdAt: 1000,
          updatedAt: 1000,
        },
      ],
      queued: [],
      more: false,
      cursor: {
        epoch: snap.cursor.epoch,
        seq: snap.openSeq ?? snap.cursor.seq,
      },
    };
  });

  const store = createSessionsStore(script.client);
  await store.start();
  await store.openThread("t1");
  assert.equal(store.getSnapshot().threads[0].title, "v0");
  assert.equal(store.getSnapshot().openThread?.items[0].id, "item-0");

  // 1. prev above global cursor (cursor 10, prev 11 > 10) -> resync.
  script.push([
    {
      epoch: "e1",
      seq: 12,
      prev: 11,
      op: "thread-upsert",
      thread: makeThread("t1", "p1", { title: "lost-global" }),
    },
  ]);
  await flush();
  assert.equal(store.getSnapshot().threads[0].title, "v1-after-global-loss");
  assert.equal(store.getSnapshot().cursor?.seq, 20);
  assert.equal(store.getSnapshot().openThread?.cursor.seq, 15);
  assert.equal(store.getSnapshot().openThread?.items[0].id, "item-1");

  // 2. prev at or below global cursor (18 <= 20), but above open thread cursor (18 > 15) -> resync.
  script.push([
    {
      epoch: "e1",
      seq: 21,
      prev: 18,
      op: "item-upsert",
      item: {
        id: "lost-open",
        threadId: "t1",
        seq: 2,
        turn: 1,
        status: "completed",
        type: "assistant-message",
        text: "lost",
        truncated: false,
        createdAt: 1000,
        updatedAt: 1000,
      },
    },
  ]);
  await flush();
  assert.equal(store.getSnapshot().threads[0].title, "v2-after-open-loss");
  assert.equal(store.getSnapshot().cursor?.seq, 30);
  assert.equal(store.getSnapshot().openThread?.items[0].id, "item-2");

  // 3. Different epoch (e1 -> e2) -> resync.
  script.push([
    {
      epoch: "e2",
      seq: 1,
      prev: 0,
      op: "thread-upsert",
      thread: makeThread("t1", "p1", { title: "new-epoch" }),
    },
  ]);
  await flush();
  assert.equal(store.getSnapshot().threads[0].title, "v3-after-epoch");
  assert.deepEqual(store.getSnapshot().cursor, { epoch: "e2", seq: 3 });
  assert.equal(store.getSnapshot().openThread?.items[0].id, "item-3");

  // 4. Explicit { resync: true }.
  script.push({ resync: true });
  await flush();
  assert.equal(store.getSnapshot().threads[0].title, "v4-after-resync");
  assert.deepEqual(
    store.getSnapshot().projects.map((p) => p.id),
    ["p2"],
  );
  assert.deepEqual(store.getSnapshot().cursor, { epoch: "e2", seq: 9 });
  assert.equal(store.getSnapshot().openThread?.items[0].id, "item-4");
  store.dispose();
});

test("envelopes buffered while thread.open is in flight apply jumps and resync when prev exceeds open cursor", async () => {
  const script = scriptedClient();
  const t1 = makeThread("t1", "p1");
  let stateGets = 0;
  let openCalls = 0;
  let resolveOpen!: (res: SessionsMethods["thread.open"]["result"]) => void;

  script.on("state.get", () => {
    stateGets += 1;
    return {
      projects: [makeProject("p1")],
      threads: [t1],
      cursor: { epoch: "e1", seq: stateGets === 1 ? 10 : 30 },
    };
  });
  script.on("thread.open", () => {
    openCalls += 1;
    if (openCalls === 1 || openCalls === 2) {
      return new Promise((resolve) => {
        resolveOpen = resolve;
      });
    }
    return {
      thread: t1,
      items: [
        {
          id: "resynced-item",
          threadId: "t1",
          seq: 1,
          turn: 1,
          status: "completed",
          type: "assistant-message",
          text: "fresh",
          truncated: false,
          createdAt: 1000,
          updatedAt: 1000,
        },
      ],
      queued: [],
      more: false,
      cursor: { epoch: "e1", seq: 30 },
    };
  });

  const store = createSessionsStore(script.client);
  await store.start();

  // First open: buffered envelope jumps seq (10 -> 15) with prev <= open cursor -> applied without resync.
  const opening1 = store.openThread("t1");
  script.push([
    {
      epoch: "e1",
      seq: 15,
      prev: 10,
      op: "item-upsert",
      item: {
        id: "buffered-ok",
        threadId: "t1",
        seq: 1,
        turn: 1,
        status: "completed",
        type: "assistant-message",
        text: "buffered-ok",
        truncated: false,
        createdAt: 1000,
        updatedAt: 1000,
      },
    },
  ]);
  resolveOpen({
    thread: t1,
    items: [],
    queued: [],
    more: false,
    cursor: { epoch: "e1", seq: 10 },
  });
  await opening1;
  await flush();
  assert.equal(stateGets, 1);
  assert.equal(store.getSnapshot().openThread?.items[0].id, "buffered-ok");
  assert.equal(store.getSnapshot().openThread?.cursor.seq, 15);

  // Second open: buffered envelope has prev 15 (valid for global cursor 15) > open cursor 12 -> resyncs.
  const opening2 = store.openThread("t1");
  script.push([
    {
      epoch: "e1",
      seq: 20,
      prev: 15,
      op: "item-upsert",
      item: {
        id: "buffered-lost",
        threadId: "t1",
        seq: 2,
        turn: 1,
        status: "completed",
        type: "assistant-message",
        text: "lost",
        truncated: false,
        createdAt: 1000,
        updatedAt: 1000,
      },
    },
  ]);
  resolveOpen({
    thread: t1,
    items: [],
    queued: [],
    more: false,
    cursor: { epoch: "e1", seq: 12 },
  });
  await opening2;
  await flush();

  assert.equal(stateGets, 2);
  assert.equal(store.getSnapshot().openThread?.items[0].id, "resynced-item");
  store.dispose();
});

test("randomUuid returns a valid version 4 UUID even when crypto.randomUUID is missing", () => {
  const original = crypto.randomUUID;
  Object.defineProperty(crypto, "randomUUID", {
    configurable: true,
    value: undefined,
  });
  try {
    const ids = new Set<string>();
    for (let i = 0; i < 20; i++) {
      const id = randomUuid();
      assert.match(id, UUID_V4_RE);
      ids.add(id);
    }
    assert.equal(ids.size, 20);
  } finally {
    Object.defineProperty(crypto, "randomUUID", {
      configurable: true,
      value: original,
    });
  }
});

test("ignores item.append for an unknown item without crashing or resyncing", async () => {
  const script = scriptedClient();
  const t1 = makeThread("t1", "p1");
  let stateGets = 0;
  script.on("state.get", () => {
    stateGets += 1;
    return {
      projects: [makeProject("p1")],
      threads: [t1],
      cursor: { epoch: "e1", seq: 1 },
    };
  });
  script.on("thread.open", () => ({
    thread: t1,
    items: [],
    queued: [],
    more: false,
    cursor: { epoch: "e1", seq: 1 },
  }));

  const store = createSessionsStore(script.client);
  await store.start();
  await store.openThread("t1");

  script.push([
    {
      epoch: "e1",
      seq: 2,
      prev: 1,
      op: "item-append",
      threadId: "t1",
      itemId: "does-not-exist",
      field: "text",
      chunk: "orphan chunk",
    },
  ]);
  await flush();

  assert.equal(stateGets, 1);
  assert.equal(store.getSnapshot().openThread?.items.length, 0);
  assert.equal(store.getSnapshot().cursor?.seq, 2);

  // A subsequent upsert for that item adds it cleanly.
  script.push([
    {
      epoch: "e1",
      seq: 3,
      prev: 2,
      op: "item-upsert",
      item: {
        id: "does-not-exist",
        threadId: "t1",
        seq: 1,
        turn: 1,
        status: "completed",
        type: "assistant-message",
        text: "whole item",
        truncated: false,
        createdAt: 1000,
        updatedAt: 1000,
      },
    },
  ]);
  assert.equal(store.getSnapshot().openThread?.items.length, 1);
  const whole = store.getSnapshot().openThread?.items[0];
  assert.ok(whole && whole.type === "assistant-message");
  assert.equal(whole.text, "whole item");
  store.dispose();
});

test("send shows a pending message with a UUID and replaces it when the stored user message arrives", async () => {
  const script = scriptedClient();
  const t1 = makeThread("t1", "p1");
  let resolveSend!: (res: { message: Message; queued: boolean }) => void;

  script.on("state.get", () => ({
    projects: [makeProject("p1")],
    threads: [t1],
    cursor: { epoch: "e1", seq: 1 },
  }));
  script.on("thread.open", () => ({
    thread: t1,
    items: [],
    queued: [],
    more: false,
    cursor: { epoch: "e1", seq: 1 },
  }));
  script.on(
    "thread.send",
    () =>
      new Promise((resolve) => {
        resolveSend = resolve;
      }),
  );

  const store = createSessionsStore(script.client);
  await store.start();
  await store.openThread("t1");

  const sendPromise = store.send("t1", "Hello engine");

  // Pending message appears immediately with a UUID before thread.send settles.
  const pending = store.getSnapshot().pending.t1 ?? [];
  assert.equal(pending.length, 1);
  assert.match(pending[0].clientMsgId, UUID_V4_RE);
  assert.equal(pending[0].text, "Hello engine");
  assert.equal(pending[0].status, "sending");
  const sentId = pending[0].clientMsgId;

  const sendCall = script.calls.find((c) => c.method === "thread.send");
  assert.ok(sendCall);
  assert.equal(
    (sendCall.params as SessionsMethods["thread.send"]["params"]).clientMsgId,
    sentId,
  );

  resolveSend({
    queued: false,
    message: {
      id: sentId,
      threadId: "t1",
      text: "Hello engine",
      attachments: [],
      options: { access: "edit" },
      state: "started",
      createdAt: 1000,
    },
  });
  await sendPromise;

  // Still pending until the stored user-message item with that clientMsgId arrives.
  assert.equal(store.getSnapshot().pending.t1?.length, 1);

  script.push([
    {
      epoch: "e1",
      seq: 2,
      prev: 1,
      op: "item-upsert",
      item: {
        id: "user-item-1",
        threadId: "t1",
        seq: 1,
        turn: 1,
        status: "completed",
        type: "user-message",
        text: "Hello engine",
        attachments: [],
        clientMsgId: sentId,
        createdAt: 1000,
        updatedAt: 1000,
      },
    },
  ]);

  assert.equal((store.getSnapshot().pending.t1 ?? []).length, 0);
  assert.equal(store.getSnapshot().openThread?.items.length, 1);
  assert.equal(store.getSnapshot().openThread?.items[0].id, "user-item-1");
  store.dispose();
});

test("failed send records the error on the pending entry and retry reuses the exact same clientMsgId", async () => {
  const script = scriptedClient();
  const t1 = makeThread("t1", "p1");
  const sentIds: string[] = [];
  let failOnce = true;

  script.on("state.get", () => ({
    projects: [makeProject("p1")],
    threads: [t1],
    cursor: { epoch: "e1", seq: 1 },
  }));
  script.on("thread.open", () => ({
    thread: t1,
    items: [],
    queued: [],
    more: false,
    cursor: { epoch: "e1", seq: 1 },
  }));
  script.on("thread.send", (params) => {
    sentIds.push(params.clientMsgId);
    if (failOnce) {
      failOnce = false;
      throw new SessionsError("busy", "Engine is busy.");
    }
    script.push([
      {
        epoch: "e1",
        seq: 2,
        prev: 1,
        op: "item-upsert",
        item: {
          id: "u1",
          threadId: "t1",
          seq: 1,
          turn: 1,
          status: "completed",
          type: "user-message",
          text: params.text,
          attachments: [],
          clientMsgId: params.clientMsgId,
          createdAt: 1000,
          updatedAt: 1000,
        },
      },
    ]);
    return {
      queued: false,
      message: {
        id: params.clientMsgId,
        threadId: "t1",
        text: params.text,
        attachments: [],
        options: { access: "edit" },
        state: "started",
        itemId: "u1",
        createdAt: 1000,
      },
    };
  });

  const store = createSessionsStore(script.client);
  await store.start();
  await store.openThread("t1");

  const first = await store.send("t1", "Retry me");
  assert.equal(first.ok, false);
  const failedEntry = store.getSnapshot().pending.t1?.[0];
  assert.ok(failedEntry);
  assert.equal(failedEntry.status, "failed");
  assert.equal(failedEntry.error, "Engine is busy.");

  const retried = await store.retrySend("t1", failedEntry.clientMsgId);
  assert.equal(retried.ok, true);
  assert.equal(sentIds.length, 2);
  assert.equal(sentIds[0], sentIds[1]);
  assert.equal((store.getSnapshot().pending.t1 ?? []).length, 0);
  assert.equal(store.getSnapshot().openThread?.items.length, 1);
  store.dispose();
});

test("models cache loads once per agent and accountId and useSessions reads store via useSyncExternalStore", async () => {
  const script = scriptedClient();
  let modelCalls = 0;
  const models: Model[] = [
    {
      id: "m1",
      name: "Model One",
      efforts: [],
      isDefault: true,
      variants: [],
    },
  ];
  script.on("state.get", () => ({
    projects: [makeProject("p1", "relay")],
    threads: [],
    cursor: { epoch: "e1", seq: 0 },
  }));
  script.on("models.get", () => {
    modelCalls += 1;
    return { models };
  });

  const store = createSessionsStore(script.client);
  await store.start();
  const r1 = await store.loadModels("claude");
  const r2 = await store.loadModels("claude");
  assert.equal(modelCalls, 1);
  assert.deepEqual(r1, models);
  assert.deepEqual(r2, models);

  function Probe() {
    const names = useSessions((s) => s.projects.map((p) => p.name).join(","));
    return createElement("span", null, names);
  }
  const html = renderToStaticMarkup(
    createElement(SessionsProvider, { store }, createElement(Probe)),
  );
  assert.equal(html, "<span>relay</span>");
  store.dispose();
});

test("nothing under src/sessions imports forbidden app modules or uses dangerouslySetInnerHTML", () => {
  const root = path.resolve(import.meta.dirname, "../src/sessions");
  const walk = (dir: string): string[] =>
    fs.readdirSync(dir, { withFileTypes: true }).flatMap((entry) => {
      const full = path.join(dir, entry.name);
      return entry.isDirectory()
        ? walk(full)
        : /\.(ts|tsx)$/.test(entry.name)
          ? [full]
          : [];
    });
  const forbiddenImport =
    /from\s+["'](?:@\/|\.\.?\/)+(?:app|pages|panel|data\/relay-context|data\/useRelay)(?:\/|["'])/;
  const violations: string[] = [];
  for (const file of walk(root)) {
    const text = fs.readFileSync(file, "utf8");
    const rel = path.relative(path.resolve(import.meta.dirname, ".."), file);
    if (forbiddenImport.test(text)) violations.push(`forbidden import: ${rel}`);
    if (text.includes("dangerouslySetInnerHTML"))
      violations.push(`dangerouslySetInnerHTML: ${rel}`);
    // Images are drawn from `data:` addresses the page builds; the policy allows no `blob:`.
    if (text.includes("createObjectURL"))
      violations.push(`createObjectURL: ${rel}`);
  }
  assert.deepEqual(violations, []);
});

test("store and bare view render projects, respect pickFolder presence, and escape agent HTML as plain text", async () => {
  const withPicker = createDemoClient({
    stepMs: 0,
    pickFolder: async () => "/tmp/picked",
  });
  const withoutPicker = createDemoClient({ stepMs: 0 });
  const storeWith = createSessionsStore(withPicker);
  const storeWithout = createSessionsStore(withoutPicker);
  try {
    await storeWith.start();
    await storeWithout.start();
    await storeWith.openThread("demo-thread-idle");

    const { ThreadList } = await import("../src/sessions/view/ThreadList");
    const { ThreadView } = await import("../src/sessions/view/ThreadView");
    const render = (store: typeof storeWith, locale: "en" | "tr") =>
      renderToStaticMarkup(
        createElement(
          I18nContext.Provider,
          { value: i18nValue(locale) },
          createElement(
            SessionsProvider,
            { store },
            createElement(ThreadList),
            createElement(ThreadView),
          ),
        ),
      );

    const htmlWith = render(storeWith, "en");
    assert.match(htmlWith, /<h1[^>]*>Sessions<\/h1>/);
    assert.match(htmlWith, /Add project/);
    assert.match(htmlWith, /New session/);
    assert.match(htmlWith, /relay/);
    assert.match(htmlWith, /storefront/);
    assert.match(htmlWith, /Add sessions client and store/);

    const htmlWithout = render(storeWithout, "en");
    assert.doesNotMatch(htmlWithout, /Add project/);

    const htmlTr = render(storeWith, "tr");
    assert.match(htmlTr, /<h1[^>]*>Oturumlar<\/h1>/);
    assert.match(htmlTr, /Proje ekle/);
    assert.match(htmlTr, /Yeni oturum/);

    // Verify SessionsPage mounts cleanly with a client.
    const pageHtml = renderToStaticMarkup(
      createElement(
        I18nContext.Provider,
        { value: i18nValue("en") },
        createElement(SessionsPage, { client: withoutPicker }),
      ),
    );
    assert.match(pageHtml, /<h1[^>]*>Sessions<\/h1>/);

    // Agent HTML text is rendered as escaped plain text, never raw markup.
    const { project } = await withoutPicker.call("project.add", {
      path: "/tmp/xss",
    });
    const { thread } = await withoutPicker.call("thread.create", {
      projectId: project.id,
      agent: "claude",
      access: "read",
      title: "Safety",
    });
    await storeWithout.openThread(thread.id);
    await storeWithout.send(thread.id, "say <img src=x onerror=alert(1)>");
    await new Promise((resolve) => setTimeout(resolve, 20));
    const xssHtml = render(storeWithout, "en");
    assert.doesNotMatch(xssHtml, /<img\s+src=x/);
    assert.match(xssHtml, /&lt;img src=x onerror=alert\(1\)&gt;/);
  } finally {
    storeWith.dispose();
    storeWithout.dispose();
    withPicker.shutdown();
    withoutPicker.shutdown();
  }
});

test("send while running lands in the queue, leaves it when its turn starts, and queue.remove drops an entry", async () => {
  const script = scriptedClient();
  const t1 = makeThread("t1", "p1", { state: "running", turn: 1 });
  const removedCalls: Array<{ threadId: string; messageId: string }> = [];

  script.on("state.get", () => ({
    projects: [makeProject("p1")],
    threads: [t1],
    cursor: { epoch: "e1", seq: 1 },
  }));
  script.on("thread.open", () => ({
    thread: t1,
    items: [],
    queued: [],
    more: false,
    cursor: { epoch: "e1", seq: 1 },
  }));
  script.on("thread.send", (params) => ({
    queued: true,
    message: {
      id: params.clientMsgId,
      threadId: params.id,
      text: params.text,
      attachments: [],
      options: params.options ?? { access: "edit" },
      state: "queued",
      createdAt: 2000,
    },
  }));
  script.on("queue.remove", (params) => {
    removedCalls.push(params);
    return {};
  });

  const store = createSessionsStore(script.client);
  await store.start();
  await store.openThread("t1");
  try {
    const first = await store.send("t1", "Queued one");
    const second = await store.send("t1", "Queued two");
    assert.equal(first.ok, true);
    assert.equal(first.queued, true);
    assert.equal(second.ok, true);
    assert.equal(second.queued, true);

    // Sending while running lands in openThread.queued without adding a timeline pending entry.
    assert.equal((store.getSnapshot().pending.t1 ?? []).length, 0);
    assert.deepEqual(
      store.getSnapshot().openThread?.queued.map((m) => m.text),
      ["Queued one", "Queued two"],
    );

    // queue.remove removes the second queued message.
    await store.removeQueued("t1", second.clientMsgId);
    assert.deepEqual(removedCalls, [
      { threadId: "t1", messageId: second.clientMsgId },
    ]);
    assert.deepEqual(
      store.getSnapshot().openThread?.queued.map((m) => m.id),
      [first.clientMsgId],
    );

    // When the first queued message's turn starts, its stored user-message item removes it from queued.
    script.push([
      {
        epoch: "e1",
        seq: 2,
        prev: 1,
        op: "item-upsert",
        item: {
          id: "u-queued-1",
          threadId: "t1",
          seq: 1,
          turn: 2,
          status: "completed",
          type: "user-message",
          text: "Queued one",
          attachments: [],
          clientMsgId: first.clientMsgId,
          createdAt: 3000,
          updatedAt: 3000,
        },
      },
    ]);
    assert.deepEqual(store.getSnapshot().openThread?.queued, []);
    assert.equal(store.getSnapshot().openThread?.items.length, 1);
    assert.equal(store.getSnapshot().openThread?.items[0].id, "u-queued-1");
  } finally {
    store.dispose();
  }
});

test("the queue is shared: a message queued, started or removed on another page reaches this one as it happens", async () => {
  const script = scriptedClient();
  const t1 = makeThread("t1", "p1", { state: "running", turn: 1 });
  script.on("state.get", () => ({
    projects: [makeProject("p1")],
    threads: [t1],
    cursor: { epoch: "e1", seq: 1 },
  }));
  script.on("thread.open", () => ({
    thread: t1,
    items: [],
    queued: [],
    more: false,
    cursor: { epoch: "e1", seq: 1 },
  }));
  const waiting = (id: string, createdAt: number): Message => ({
    id,
    threadId: "t1",
    text: `from elsewhere ${id}`,
    attachments: [],
    options: { access: "edit" },
    state: "queued",
    device: "phone-1",
    createdAt,
  });

  const store = createSessionsStore(script.client);
  await store.start();
  await store.openThread("t1");
  try {
    script.push([
      {
        epoch: "e1",
        seq: 2,
        prev: 1,
        op: "queue-upsert",
        message: waiting("m1", 2000),
      },
      {
        epoch: "e1",
        seq: 3,
        prev: 2,
        op: "queue-upsert",
        message: waiting("m2", 2100),
      },
      // Another thread's queue is not this one's.
      {
        epoch: "e1",
        seq: 4,
        prev: 3,
        op: "queue-upsert",
        message: { ...waiting("m3", 2200), threadId: "t2" },
      },
    ]);
    assert.deepEqual(
      store.getSnapshot().openThread?.queued.map((m) => m.id),
      ["m1", "m2"],
    );
    // The same message again changes nothing.
    script.push([
      {
        epoch: "e1",
        seq: 5,
        prev: 4,
        op: "queue-upsert",
        message: waiting("m1", 2000),
      },
    ]);
    assert.deepEqual(
      store.getSnapshot().openThread?.queued.map((m) => m.id),
      ["m1", "m2"],
    );
    // Removed (or started) elsewhere: it leaves this page's queue too.
    script.push([
      {
        epoch: "e1",
        seq: 6,
        prev: 5,
        op: "queue-remove",
        threadId: "t1",
        messageId: "m1",
      },
    ]);
    assert.deepEqual(
      store.getSnapshot().openThread?.queued.map((m) => m.id),
      ["m2"],
    );
    script.push([
      {
        epoch: "e1",
        seq: 7,
        prev: 6,
        op: "queue-remove",
        threadId: "t1",
        messageId: "m2",
      },
    ]);
    assert.deepEqual(store.getSnapshot().openThread?.queued, []);
  } finally {
    store.dispose();
  }
});

test("a refused send while running keeps nothing in the queue or pending", async () => {
  const script = scriptedClient();
  const t1 = makeThread("t1", "p1", { state: "running", turn: 1 });

  script.on("state.get", () => ({
    projects: [makeProject("p1")],
    threads: [t1],
    cursor: { epoch: "e1", seq: 1 },
  }));
  script.on("thread.open", () => ({
    thread: t1,
    items: [],
    queued: [],
    more: false,
    cursor: { epoch: "e1", seq: 1 },
  }));
  script.on("thread.send", () => {
    throw new SessionsError(
      "invalid",
      "Message text must be between 1 and 20000 characters.",
    );
  });

  const store = createSessionsStore(script.client);
  await store.start();
  await store.openThread("t1");
  try {
    const res = await store.send("t1", "x".repeat(20_001));
    assert.equal(res.ok, false);
    assert.equal(
      res.error,
      "Message text must be between 1 and 20000 characters.",
    );
    assert.deepEqual(store.getSnapshot().openThread?.queued, []);
    assert.equal((store.getSnapshot().pending.t1 ?? []).length, 0);
  } finally {
    store.dispose();
  }
});

test("demo client queues while running, removes queued entries, and transitions a queued thread to idle when emptied", async () => {
  const demo = createDemoClient({ stepMs: 0, seed: false });
  const store = createSessionsStore(demo);
  await store.start();
  try {
    const project = await store.addProject("/tmp/queue-demo");
    const thread = await store.createThread({
      projectId: project.id,
      agent: "claude",
      access: "ask",
      title: "Queue flow",
    });
    await store.openThread(thread.id);

    // Start a turn that pauses on an approval so the thread stays running.
    await store.send(thread.id, "ask bash\nsay first done");
    await new Promise((resolve) => setTimeout(resolve, 20));
    const approval = store
      .getSnapshot()
      .openThread?.items.find((i) => i.type === "approval");
    assert.ok(approval, "approval item created");

    // Queue two messages while the turn is active, then remove the first one.
    const q1 = await store.send(thread.id, "say dropped");
    const q2 = await store.send(thread.id, "say second done");
    assert.equal(q1.ok, true);
    assert.equal(q1.queued, true);
    assert.equal(q2.ok, true);
    assert.equal(q2.queued, true);
    assert.deepEqual(
      store.getSnapshot().openThread?.queued.map((m) => m.id),
      [q1.clientMsgId, q2.clientMsgId],
    );

    await store.removeQueued(thread.id, q1.clientMsgId);
    assert.deepEqual(
      store.getSnapshot().openThread?.queued.map((m) => m.id),
      [q2.clientMsgId],
    );

    // Approve turn 1 -> turn 1 finishes and queued message q2 auto-starts and leaves queued.
    await store.answerApproval(thread.id, approval.id, "allow-once");
    await new Promise((resolve) => setTimeout(resolve, 40));
    const open = store.getSnapshot().openThread;
    assert.ok(open);
    assert.deepEqual(open.queued, []);
    assert.ok(
      open.items.some(
        (i) => i.type === "assistant-message" && i.text === "second done",
      ),
    );
  } finally {
    store.dispose();
    demo.shutdown();
  }

  // Removing the last queued message from a seeded `queued` thread moves it back to `idle`.
  const seeded = createDemoClient({ stepMs: 0 });
  const seededStore = createSessionsStore(seeded);
  await seededStore.start();
  try {
    await seededStore.openThread("demo-thread-queued");
    const msg = seededStore.getSnapshot().openThread?.queued[0];
    assert.ok(msg);
    await seededStore.removeQueued("demo-thread-queued", msg.id);
    assert.equal(
      seededStore
        .getSnapshot()
        .threads.find((t) => t.id === "demo-thread-queued")?.state,
      "idle",
    );
  } finally {
    seededStore.dispose();
    seeded.shutdown();
  }
});

test("a late thread.open answer or error after thread-remove does not restore the removed thread", async () => {
  const script = scriptedClient();
  const t1 = makeThread("t1", "p1", { title: "Doomed" });
  const t2 = makeThread("t2", "p1", { title: "Other" });
  let resolveOpen!: (res: SessionsMethods["thread.open"]["result"]) => void;
  let rejectOpen!: (err: unknown) => void;

  script.on("state.get", () => ({
    projects: [makeProject("p1")],
    threads: [t1, t2],
    cursor: { epoch: "e1", seq: 10 },
  }));
  script.on(
    "thread.open",
    () =>
      new Promise((resolve, reject) => {
        resolveOpen = resolve;
        rejectOpen = reject;
      }),
  );

  const store = createSessionsStore(script.client);
  await store.start();
  try {
    // 1. thread-remove arrives while thread.open is in flight, then the late answer arrives.
    const opening = store.openThread("t1");
    assert.equal(store.getSnapshot().openThreadId, "t1");

    script.push([
      { epoch: "e1", seq: 11, prev: 10, op: "thread-remove", id: "t1" },
    ]);
    assert.equal(store.getSnapshot().openThreadId, undefined);
    assert.equal(store.getSnapshot().openThread, undefined);
    assert.deepEqual(
      store.getSnapshot().threads.map((t) => t.id),
      ["t2"],
    );

    resolveOpen({
      thread: t1,
      items: [
        {
          id: "late-item",
          threadId: "t1",
          seq: 1,
          turn: 1,
          status: "completed",
          type: "assistant-message",
          text: "ghost",
          truncated: false,
          createdAt: 1000,
          updatedAt: 1000,
        },
      ],
      queued: [],
      more: false,
      cursor: { epoch: "e1", seq: 10 },
    });
    await opening;
    await flush();

    assert.equal(store.getSnapshot().openThreadId, undefined);
    assert.equal(store.getSnapshot().openThread, undefined);
    assert.deepEqual(
      store.getSnapshot().threads.map((t) => t.id),
      ["t2"],
    );

    // 2. Same when the late thread.open rejects after thread-remove.
    const openingErr = store.openThread("t2");
    script.push([
      { epoch: "e1", seq: 12, prev: 11, op: "thread-remove", id: "t2" },
    ]);
    rejectOpen(new SessionsError("not-found", "Thread gone"));
    await openingErr;
    await flush();

    assert.equal(store.getSnapshot().openThreadId, undefined);
    assert.equal(store.getSnapshot().openThread, undefined);
    assert.deepEqual(store.getSnapshot().threads, []);
  } finally {
    store.dispose();
  }
});

test("a late loadEarlier answer after thread-remove does not restore the thread, and a remove after an answer still removes", async () => {
  const script = scriptedClient();
  const t1 = makeThread("t1", "p1", { title: "One" });
  const t2 = makeThread("t2", "p1", { title: "Two" });
  let resolveEarlier!: (res: SessionsMethods["thread.open"]["result"]) => void;

  const item2: Item = {
    id: "i2",
    threadId: "t1",
    seq: 2,
    turn: 1,
    status: "completed",
    type: "assistant-message",
    text: "newer",
    truncated: false,
    createdAt: 2000,
    updatedAt: 2000,
  };
  const item1: Item = {
    id: "i1",
    threadId: "t1",
    seq: 1,
    turn: 1,
    status: "completed",
    type: "user-message",
    text: "older",
    attachments: [],
    createdAt: 1000,
    updatedAt: 1000,
  };

  script.on("state.get", () => ({
    projects: [makeProject("p1")],
    threads: [t1, t2],
    cursor: { epoch: "e1", seq: 10 },
  }));
  script.on("thread.open", (params) => {
    if (params.before !== undefined) {
      return new Promise((resolve) => {
        resolveEarlier = resolve;
      });
    }
    const thread = params.id === "t1" ? t1 : t2;
    return {
      thread,
      items: params.id === "t1" ? [item2] : [],
      queued: [],
      more: params.id === "t1",
      cursor: { epoch: "e1", seq: 10 },
    };
  });

  const store = createSessionsStore(script.client);
  await store.start();
  try {
    await store.openThread("t1");
    assert.equal(store.getSnapshot().openThread?.id, "t1");

    // Start loadEarlier, deliver thread-remove before the answer, then resolve the answer.
    const loading = store.loadEarlier();
    assert.equal(store.getSnapshot().openThread?.loadingMore, true);

    script.push([
      { epoch: "e1", seq: 11, prev: 10, op: "thread-remove", id: "t1" },
    ]);
    assert.equal(store.getSnapshot().openThreadId, undefined);
    assert.equal(store.getSnapshot().openThread, undefined);

    resolveEarlier({
      thread: t1,
      items: [item1],
      queued: [],
      more: false,
      cursor: { epoch: "e1", seq: 10 },
    });
    await loading;
    await flush();

    assert.equal(store.getSnapshot().openThreadId, undefined);
    assert.equal(store.getSnapshot().openThread, undefined);
    assert.deepEqual(
      store.getSnapshot().threads.map((t) => t.id),
      ["t2"],
    );

    // Open t2, let the answer land first, then deliver thread-remove: t2 is removed.
    await store.openThread("t2");
    assert.equal(store.getSnapshot().openThreadId, "t2");
    assert.equal(store.getSnapshot().openThread?.id, "t2");

    script.push([
      { epoch: "e1", seq: 12, prev: 11, op: "thread-remove", id: "t2" },
    ]);
    assert.equal(store.getSnapshot().openThreadId, undefined);
    assert.equal(store.getSnapshot().openThread, undefined);
    assert.deepEqual(store.getSnapshot().threads, []);
  } finally {
    store.dispose();
  }
});

// ---------------------------------------------------------------------------------------------
// Changes panel

/** A clock whose time moves only when the test says so; timers run as it passes them. */
function fakeClock(start = 1_000_000) {
  let now = start;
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
    pending: () => timers.length,
  };
}

function sampleChanges(path: string): SessionsMethods["changes.get"]["result"] {
  return {
    repository: true,
    hidden: false,
    files: [{ path, status: "modified", added: 1, removed: 1 }],
    diff: `diff --git a/${path} b/${path}\n--- a/${path}\n+++ b/${path}\n@@ -1 +1 @@\n-old\n+new\n`,
    truncated: false,
  };
}

function editStep(id: string, threadId: string, seq: number): Item {
  return {
    id,
    threadId,
    seq,
    turn: 1,
    status: "completed",
    type: "tool-call",
    tool: "edit",
    title: "edit src/a.ts",
    input: "src/a.ts",
    truncated: false,
    diffs: [
      {
        path: "src/a.ts",
        patch: "--- a/src/a.ts\n+++ b/src/a.ts\n@@ -1 +1 @@\n-old\n+new\n",
        added: 1,
        removed: 1,
      },
    ],
    createdAt: 1000,
    updatedAt: 1000,
  };
}

function changesScript(initialState: Thread["state"]) {
  const script = scriptedClient();
  const p1 = makeProject("p1");
  const threads = [
    makeThread("t1", "p1", { state: initialState, turn: 1 }),
    makeThread("t2", "p1"),
  ];
  script.on("state.get", () => ({
    projects: [p1],
    threads,
    cursor: { epoch: "e1", seq: 5 },
  }));
  script.on("thread.open", ({ id }) => ({
    thread: threads.find((t) => t.id === id)!,
    items: [],
    queued: [],
    more: false,
    cursor: { epoch: "e1", seq: 5 },
  }));
  let answer = 0;
  let fail = false;
  script.on("changes.get", () => {
    answer += 1;
    if (fail) throw new SessionsError("internal", "git did not answer");
    return sampleChanges(`answer-${answer}.ts`);
  });
  let seq = 5;
  return {
    script,
    changeCalls: () =>
      script.calls.filter((call) => call.method === "changes.get").length,
    failNext(on: boolean) {
      fail = on;
    },
    turn(state: Thread["state"]) {
      seq += 1;
      script.push([
        {
          epoch: "e1",
          seq,
          prev: seq - 1,
          op: "thread-upsert",
          thread: makeThread("t1", "p1", { state, turn: 1 }),
        },
      ]);
    },
    /** t1, idle, with its last restore as given (absent: none). */
    restore(restore?: Thread["restore"]) {
      seq += 1;
      script.push([
        {
          epoch: "e1",
          seq,
          prev: seq - 1,
          op: "thread-upsert",
          thread: makeThread("t1", "p1", {
            state: "idle",
            turn: 1,
            ...(restore ? { restore } : {}),
          }),
        },
      ]);
    },
    edit(id: string) {
      seq += 1;
      script.push([
        {
          epoch: "e1",
          seq,
          prev: seq - 1,
          op: "item-upsert",
          item: editStep(id, "t1", seq),
        },
      ]);
    },
  };
}

test("changes: nothing is fetched while the panel is closed, opening fetches, a turn end refetches once, and a failure keeps the last answer", async () => {
  const run = changesScript("running");
  const store = createSessionsStore(run.script.client, {
    clock: fakeClock().clock,
  });
  await store.start();
  try {
    await store.openThread("t1");
    run.edit("e1");
    run.turn("idle");
    await flush();
    assert.equal(run.changeCalls(), 0, "closed panel: no fetch");
    assert.equal(store.getSnapshot().changes.t1, undefined);

    store.setChangesOpen("t1", true);
    assert.equal(run.changeCalls(), 1, "opening fetches");
    assert.equal(store.getSnapshot().changes.t1?.status, "loading");
    await flush();
    const ready = store.getSnapshot().changes.t1;
    assert.equal(ready?.status, "ready");
    assert.equal(ready?.result?.files[0].path, "answer-1.ts");
    assert.equal(typeof ready?.fetchedAt, "number");

    // A turn starting is not a turn ending; the end asks once.
    run.turn("running");
    assert.equal(run.changeCalls(), 1);
    run.turn("idle");
    assert.equal(run.changeCalls(), 2, "one refetch after the turn ends");
    await flush();
    run.turn("idle");
    assert.equal(
      run.changeCalls(),
      2,
      "an idle thread sent again is no turn end",
    );
    assert.equal(
      store.getSnapshot().changes.t1?.result?.files[0].path,
      "answer-2.ts",
    );

    // A failed fetch keeps the last good answer and says it failed.
    run.failNext(true);
    run.turn("running");
    run.turn("idle");
    await flush();
    const failed = store.getSnapshot().changes.t1;
    assert.equal(failed?.status, "failed");
    assert.equal(failed?.result?.files[0].path, "answer-2.ts");
    assert.match(failed?.error ?? "", /git did not answer/);
    run.failNext(false);

    // Two calls while one runs share it.
    const first = store.loadChanges("t1");
    const second = store.loadChanges("t1");
    assert.equal(first, second);
    await first;
    assert.equal(run.changeCalls(), 4);

    // Another thread in view: t1's panel is out of view, so its turn end asks nothing.
    await store.openThread("t2");
    run.turn("running");
    run.turn("idle");
    await flush();
    assert.equal(run.changeCalls(), 4);

    // Back on t1: its panel was left open, so it asks again.
    await store.openThread("t1");
    assert.equal(store.getSnapshot().changesOpen.t1, true);
    assert.equal(run.changeCalls(), 5);
    await flush();

    // Closed: nothing more.
    store.setChangesOpen("t1", false);
    run.turn("running");
    run.turn("idle");
    run.edit("e2");
    await flush();
    assert.equal(run.changeCalls(), 5);
  } finally {
    store.dispose();
  }
});

test("changes: while a turn runs, completed edit steps refetch at most once every 2 s", async () => {
  const run = changesScript("running");
  const time = fakeClock();
  const store = createSessionsStore(run.script.client, { clock: time.clock });
  await store.start();
  try {
    await store.openThread("t1");
    store.setChangesOpen("t1", true);
    await flush();
    assert.equal(run.changeCalls(), 1);

    // Edits right after a fetch wait until 2 s have passed, and many edits make one fetch.
    time.advance(100);
    run.edit("e1");
    run.edit("e2");
    time.advance(400);
    run.edit("e3");
    await flush();
    assert.equal(run.changeCalls(), 1);
    assert.equal(time.pending(), 1);
    time.advance(1_499);
    assert.equal(run.changeCalls(), 1);
    time.advance(1);
    assert.equal(run.changeCalls(), 2, "one fetch 2 s after the last");
    await flush();

    // An edit long after the last fetch asks at once.
    time.advance(5_000);
    run.edit("e4");
    assert.equal(run.changeCalls(), 3);
    await flush();

    // A burst of edits over 1.5 s, then the rest of the 2 s: one fetch in all.
    for (let i = 0; i < 10; i++) {
      time.advance(150);
      run.edit(`burst-${i}`);
      await flush();
    }
    assert.equal(run.changeCalls(), 3);
    time.advance(500);
    await flush();
    assert.equal(run.changeCalls(), 4);

    // A turn end does not wait for the pace, and drops the waiting fetch.
    time.advance(100);
    run.edit("e5");
    assert.equal(time.pending(), 1);
    run.turn("idle");
    assert.equal(run.changeCalls(), 5);
    assert.equal(time.pending(), 0);
    await flush();
  } finally {
    store.dispose();
  }
});

test("changes: a restore appearing, changing or going reads open Changes again, marks closed ones stale, and drops an answer from before it", async () => {
  const run = changesScript("idle");
  const store = createSessionsStore(run.script.client, {
    clock: fakeClock().clock,
  });
  await store.start();
  try {
    await store.openThread("t1");
    store.setChangesOpen("t1", true);
    await flush();
    assert.equal(run.changeCalls(), 1);
    assert.equal(
      store.getSnapshot().changes.t1?.result?.files[0].path,
      "answer-1.ts",
    );

    // A restore appears: read again at once, and the answer from before is not current meanwhile.
    run.restore({ turn: 1, at: 5_000 });
    assert.equal(run.changeCalls(), 2, "a restore reads again");
    const waiting = store.getSnapshot().changes.t1;
    assert.equal(waiting?.status, "loading");
    assert.equal(waiting?.stale, true);
    await flush();
    const after = store.getSnapshot().changes.t1;
    assert.equal(after?.status, "ready");
    assert.equal(after?.stale, undefined);
    assert.equal(after?.result?.files[0].path, "answer-2.ts");

    // The same restore sent again changes nothing; a part-way one is a change.
    run.restore({ turn: 1, at: 5_000 });
    assert.equal(run.changeCalls(), 2);
    run.restore({ turn: 1, at: 5_000, partial: true });
    assert.equal(run.changeCalls(), 3);
    await flush();

    // Closed: the restore going marks the answer stale and asks nothing; opening reads again.
    store.setChangesOpen("t1", false);
    run.restore(undefined);
    await flush();
    assert.equal(run.changeCalls(), 3);
    assert.equal(store.getSnapshot().changes.t1?.stale, true);
    assert.equal(store.getSnapshot().changes.t1?.status, "ready");
    store.setChangesOpen("t1", true);
    assert.equal(run.changeCalls(), 4);
    assert.equal(store.getSnapshot().changes.t1?.stale, true);
    await flush();
    assert.equal(store.getSnapshot().changes.t1?.stale, undefined);

    // An answer on its way when a restore comes is from before it: dropped, and read again.
    const answers: Array<
      (value: SessionsMethods["changes.get"]["result"]) => void
    > = [];
    run.script.on(
      "changes.get",
      () =>
        new Promise<SessionsMethods["changes.get"]["result"]>((resolve) => {
          answers.push(resolve);
        }),
    );
    void store.loadChanges("t1").catch(() => {});
    assert.equal(run.changeCalls(), 5);
    run.restore({ turn: 1, at: 9_000 });
    assert.equal(run.changeCalls(), 6);
    answers[0]!(sampleChanges("before-restore.ts"));
    await flush();
    assert.equal(store.getSnapshot().changes.t1?.stale, true);
    assert.equal(
      store.getSnapshot().changes.t1?.result?.files[0].path,
      "answer-4.ts",
      "the answer from before the restore is not taken",
    );
    answers[1]!(sampleChanges("after-restore.ts"));
    await flush();
    assert.equal(store.getSnapshot().changes.t1?.stale, undefined);
    assert.equal(
      store.getSnapshot().changes.t1?.result?.files[0].path,
      "after-restore.ts",
    );
  } finally {
    store.dispose();
  }
});

test("changes: restore.apply that succeeds or stops part way reads open Changes again; another refusal does not", async () => {
  const run = changesScript("idle");
  const store = createSessionsStore(run.script.client, {
    clock: fakeClock().clock,
  });
  await store.start();
  const partWay =
    "Relay could not put everything back. Undo the restore to go back.";
  let answer: "ok" | "partial" | "changed" = "ok";
  run.script.on("restore.apply", () => {
    if (answer === "partial") throw new SessionsError("internal", partWay);
    if (answer === "changed") {
      throw new SessionsError(
        "invalid",
        "The working copy changed since you looked. Check it again.",
      );
    }
    return { thread: makeThread("t1", "p1", { turn: 1 }) };
  });
  try {
    await store.openThread("t1");
    store.setChangesOpen("t1", true);
    await flush();
    assert.equal(run.changeCalls(), 1);

    await store.applyRestore("t1", "f-1", 1);
    assert.equal(run.changeCalls(), 2, "a restore reads again");
    await flush();

    answer = "partial";
    await assert.rejects(store.applyRestore("t1", "f-2"), /could not put/);
    assert.equal(run.changeCalls(), 3, "a part-way restore reads again");
    await flush();

    answer = "changed";
    await assert.rejects(store.applyRestore("t1", "f-3", 1), /changed since/);
    assert.equal(run.changeCalls(), 3, "nothing was touched: nothing read");

    // With the panel closed, a restore marks the answer stale instead.
    answer = "ok";
    store.setChangesOpen("t1", false);
    await store.applyRestore("t1", "f-4", 1);
    assert.equal(run.changeCalls(), 3);
    assert.equal(store.getSnapshot().changes.t1?.stale, true);
  } finally {
    store.dispose();
  }
});

test("images: their ids go out with thread.send", async () => {
  const script = scriptedClient();
  script.on("state.get", () => ({
    projects: [makeProject("p1")],
    threads: [makeThread("t1", "p1")],
    cursor: { epoch: "e1", seq: 1 },
  }));
  let sentParams: SessionsMethods["thread.send"]["params"] | undefined;
  script.on("thread.send", (params) => {
    sentParams = params;
    return {
      queued: false,
      message: {
        id: params.clientMsgId,
        threadId: params.id,
        text: params.text,
        attachments: params.attachments ?? [],
        options: { access: "edit" },
        state: "started",
        createdAt: 1000,
      },
    };
  });
  const store = createSessionsStore(script.client);
  await store.start();
  try {
    const result = await store.send("t1", "(image)", undefined, ["a1", "a2"]);
    assert.equal(result.ok, true);
    assert.deepEqual(sentParams?.attachments, ["a1", "a2"]);
    assert.equal(sentParams?.text, "(image)");
    await store.send("t1", "No images");
    assert.equal("attachments" in (sentParams ?? {}), false);
  } finally {
    store.dispose();
  }
});

test("images: the open thread's cache never drops a held image, drops the ones let go of oldest first past its budget, loads two at a time, and empties when another thread opens", async () => {
  const script = scriptedClient();
  script.on("state.get", () => ({
    projects: [makeProject("p1")],
    threads: [makeThread("t1", "p1"), makeThread("t2", "p1")],
    cursor: { epoch: "e1", seq: 1 },
  }));
  script.on("thread.open", (params) => ({
    thread: makeThread(params.id, "p1"),
    items: [],
    queued: [],
    more: false,
    cursor: { epoch: "e1", seq: 1 },
  }));
  // A 1×1 PNG header, padded so each answer has the same size.
  const png = (fill: number) => {
    const bytes = new Uint8Array(3_000).fill(fill);
    bytes.set([
      0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 13, 0x49, 0x48,
      0x44, 0x52, 0, 0, 0, 1, 0, 0, 0, 1,
    ]);
    return Buffer.from(bytes).toString("base64");
  };
  let gets = 0;
  let atOnce = 0;
  let maxAtOnce = 0;
  script.on("attachment.get", async ({ id }) => {
    gets += 1;
    atOnce += 1;
    maxAtOnce = Math.max(maxAtOnce, atOnce);
    await flush();
    atOnce -= 1;
    return {
      attachment: {
        id,
        threadId: "t1",
        name: `${id}.png`,
        mime: "image/png",
        bytes: 3_000,
      },
      data: png(id.charCodeAt(0)),
    };
  });
  // Room for two images' bytes, not three.
  const one = 3_000;
  const store = createSessionsStore(script.client, {
    imageCacheBytes: one * 2 + 10,
  });
  await store.start();
  try {
    await store.openThread("t1");
    const settle = async () => {
      for (let i = 0; i < 20; i++) await flush();
    };
    const letGoA = store.images.hold("a");
    const letGoB = store.images.hold("b");
    await settle();
    assert.equal(store.images.get("a")?.status, "ready");
    assert.equal(store.images.get("b")?.status, "ready");
    assert.equal(store.images.heldBytes(), one * 2);

    // Let go of "a", then "b": "a" is the one used longest ago, so it goes first.
    letGoA();
    letGoA(); // twice does nothing
    letGoB();
    assert.equal(store.images.get("a")?.status, "ready", "within the budget");
    const letGoC = store.images.hold("c");
    await settle();
    assert.equal(store.images.get("a"), undefined);
    assert.equal(store.images.get("b")?.status, "ready");
    assert.equal(store.images.get("c")?.status, "ready");
    const letGoD = store.images.hold("d");
    await settle();
    assert.equal(store.images.get("b"), undefined);

    // Asked for again after it was dropped, it loads again.
    assert.equal(gets, 4);
    const letGoA2 = store.images.hold("a");
    await settle();
    assert.equal(store.images.get("a")?.status, "ready");
    assert.equal(gets, 5);

    // Held images survive any number of later arrivals, over the budget if they must,
    // and no more than two answers are on their way at a time.
    const later = Array.from({ length: 8 }, (_, i) => `x${i}`);
    const letGoLater = later.map((id) => store.images.hold(id));
    assert.ok(store.images.loading() <= 2);
    await settle();
    for (const id of ["a", "c", "d", ...later]) {
      assert.equal(store.images.get(id)?.status, "ready", id);
    }
    assert.equal(store.images.heldBytes(), one * 11);
    assert.equal(maxAtOnce, 2);

    // Let go of, they are trimmed back to the budget; the size each was drawn at stays.
    store.images.setDrawnSize("c", { width: 120, height: 80 });
    for (const letGo of [letGoA2, letGoC, letGoD, ...letGoLater]) letGo();
    assert.ok(store.images.heldBytes() <= one * 2 + 10);
    assert.equal(store.images.get("c"), undefined);
    assert.deepEqual(store.images.drawnSize("c"), { width: 120, height: 80 });

    // Another thread: the cache is for the open thread only.
    await store.openThread("t2");
    assert.equal(store.images.get("x7"), undefined);
    assert.equal(store.images.heldBytes(), 0);

    // An answer for a thread left behind is dropped.
    let release: () => void = () => {};
    script.on(
      "attachment.get",
      ({ id }) =>
        new Promise((resolve) => {
          release = () =>
            resolve({
              attachment: {
                id,
                threadId: "t2",
                name: "late.png",
                mime: "image/png",
                bytes: 3_000,
              },
              data: png(9),
            });
        }),
    );
    store.images.hold("late");
    assert.equal(store.images.get("late")?.status, "loading");
    store.closeThread();
    release();
    await flush();
    assert.equal(store.images.get("late"), undefined);
  } finally {
    store.dispose();
  }
});

test("continue elsewhere: after thread.import the thread is in the list and open, with its items", async () => {
  const client = createDemoClient({ stepMs: 0 });
  const store = createSessionsStore(client);
  try {
    await store.start();
    await store.openThread("demo-thread-idle");
    const { sessions, failed } =
      await store.external.list("demo-project-relay");
    assert.deepEqual(failed, []);
    const phone = sessions.find((s) => s.nativeId === "ext-agy-phone")!;
    assert.ok(phone);

    const thread = await store.external.importSession(
      "demo-project-relay",
      phone,
    );
    const state = store.getSnapshot();
    assert.equal(state.threads.filter((t) => t.id === thread.id).length, 1);
    assert.equal(state.openThreadId, thread.id);
    assert.equal(state.openThread?.id, thread.id);
    assert.equal(state.openThread?.thread?.agent, "antigravity");
    assert.equal(state.openThread?.thread?.nativeId, "ext-agy-phone");
    assert.deepEqual(
      state.openThread?.items.map((item) => item.type),
      [
        "user-message",
        "assistant-message",
        "user-message",
        "assistant-message",
        "notice",
      ],
    );
  } finally {
    store.dispose();
    client.shutdown();
  }
});

test("continue elsewhere: the imported thread joins the list even before (or without) its thread-upsert", async () => {
  const project = makeProject("p1", "relay");
  const imported = makeThread("t-imported", project.id, {
    agent: "codex",
    nativeId: "native-1",
    title: "From the terminal",
    turn: 0,
  });
  const imports: Array<SessionsMethods["thread.import"]["params"]> = [];
  const client: SessionsClient = {
    async call<M extends keyof SessionsMethods>(
      method: M,
      params: SessionsMethods[M]["params"],
    ): Promise<SessionsMethods[M]["result"]> {
      switch (method) {
        case "state.get":
          return {
            projects: [project],
            threads: [],
            cursor: { epoch: "e1", seq: 1 },
          } as SessionsMethods[M]["result"];
        case "agents.get":
          return { agents: [] } as SessionsMethods[M]["result"];
        case "thread.import":
          imports.push(params as SessionsMethods["thread.import"]["params"]);
          return { thread: imported } as SessionsMethods[M]["result"];
        case "thread.open":
          return {
            thread: imported,
            items: [],
            queued: [],
            more: false,
            cursor: { epoch: "e1", seq: 1 },
          } as SessionsMethods[M]["result"];
        default:
          throw new SessionsError("invalid", `Unexpected ${method}`);
      }
    },
    addAttachment: () => Promise.reject(new Error("No images here.")),
    subscribe: () => () => {},
  };
  const store = createSessionsStore(client);
  try {
    await store.start();
    await store.external.importSession(project.id, {
      agent: "codex",
      nativeId: "native-1",
      title: "From the terminal",
      updatedAt: 1000,
      live: false,
    });
    assert.deepEqual(imports, [
      { projectId: project.id, agent: "codex", nativeId: "native-1" },
    ]);
    const state = store.getSnapshot();
    assert.deepEqual(
      state.threads.map((t) => t.id),
      ["t-imported"],
    );
    assert.equal(state.openThreadId, "t-imported");
  } finally {
    store.dispose();
  }
});

// Limits (B5b)

function limitsEntry(
  accountId: string,
  usedPercent: number,
  overrides: Partial<Limits> = {},
): Limits {
  return {
    agent: "claude",
    source: "account",
    accountId,
    name: accountId,
    signedIn: true,
    windows: [{ id: "five-hour", label: "5-hour", usedPercent }],
    asOf: 1000,
    stale: false,
    ...overrides,
  };
}

function limitsScript() {
  const script = scriptedClient();
  script.on("state.get", () => ({
    projects: [],
    threads: [],
    cursor: { epoch: "e1", seq: 5 },
  }));
  script.on("limits.get", () => ({
    limits: [limitsEntry("a1", 10), limitsEntry("a2", 20)],
  }));
  return {
    script,
    limitCalls: () =>
      script.calls
        .filter((call) => call.method === "limits.get")
        .map((call) => call.params),
  };
}

test("limits: the page loads what is known without a refresh, a limits-changed operation updates its entry, and a malformed answer reads as none", async () => {
  const run = limitsScript();
  const store = createSessionsStore(run.script.client, {
    clock: fakeClock().clock,
  });
  try {
    await store.start();
    await flush();
    assert.deepEqual(run.limitCalls(), [{}]);
    assert.deepEqual(
      store.getSnapshot().limits.map((e) => e.accountId),
      ["a1", "a2"],
    );

    // The operation replaces its own entry and keeps the order; a new entry joins at the end.
    run.script.push([
      {
        epoch: "e1",
        seq: 6,
        prev: 5,
        op: "limits-changed",
        limits: limitsEntry("a2", 91, { stale: true }),
      },
      {
        epoch: "e1",
        seq: 7,
        prev: 6,
        op: "limits-changed",
        limits: { agent: "codex", source: "cli", windows: [], stale: false },
      },
    ]);
    const after = store.getSnapshot();
    assert.deepEqual(
      after.limits.map((e) => [
        e.agent,
        e.accountId,
        e.windows[0]?.usedPercent,
      ]),
      [
        ["claude", "a1", 10],
        ["claude", "a2", 91],
        ["codex", undefined, undefined],
      ],
    );
    assert.equal(after.limits[1].stale, true);
    assert.deepEqual(after.cursor, { epoch: "e1", seq: 7 });
    // An operation already seen is not applied twice.
    run.script.push([
      {
        epoch: "e1",
        seq: 7,
        prev: 6,
        op: "limits-changed",
        limits: limitsEntry("a2", 5),
      },
    ]);
    assert.equal(store.getSnapshot().limits[1].windows[0].usedPercent, 91);

    // An answer without a list (an engine before B5a, or a scripted `{}`) reads as no entries.
    run.script.on(
      "limits.get",
      () => ({}) as SessionsMethods["limits.get"]["result"],
    );
    assert.deepEqual(await store.loadLimits(), []);
    assert.deepEqual(store.getSnapshot().limits, []);
  } finally {
    store.dispose();
  }
});

test("limits: nothing is read until limits.get answers; a call that fails leaves it so, and the first answer reads", async () => {
  const run = limitsScript();
  let fail = true;
  run.script.on("limits.get", () => {
    if (fail) throw new SessionsError("invalid", "Unknown method: limits.get");
    return { limits: [limitsEntry("a1", 10)] };
  });
  const store = createSessionsStore(run.script.client, {
    clock: fakeClock().clock,
  });
  try {
    assert.equal(store.getSnapshot().limitsRead, false);
    await store.start();
    await flush();
    assert.deepEqual(run.limitCalls(), [{}]);
    assert.equal(store.getSnapshot().limitsRead, false);
    assert.deepEqual(store.getSnapshot().limits, []);

    fail = false;
    await store.loadLimits();
    assert.equal(store.getSnapshot().limitsRead, true);
    // Read once, it stays read: a later failure keeps the figures it had.
    fail = true;
    await assert.rejects(store.loadLimits());
    assert.equal(store.getSnapshot().limitsRead, true);
    assert.equal(store.getSnapshot().limits.length, 1);
  } finally {
    store.dispose();
  }
});

test("limits: an operation that arrives while a request is on its way is not undone by the older answer", async () => {
  const run = limitsScript();
  let release: () => void = () => {};
  const store = createSessionsStore(run.script.client, {
    clock: fakeClock().clock,
  });
  try {
    await store.start();
    await flush();
    run.script.on(
      "limits.get",
      () =>
        new Promise((resolve) => {
          release = () =>
            resolve({
              limits: [limitsEntry("a1", 10), limitsEntry("a2", 20)],
            });
        }),
    );
    const loading = store.loadLimits();
    await flush();
    run.script.push([
      {
        epoch: "e1",
        seq: 6,
        prev: 5,
        op: "limits-changed",
        limits: limitsEntry("a2", 77),
      },
    ]);
    release();
    await loading;
    assert.deepEqual(
      store.getSnapshot().limits.map((e) => e.windows[0].usedPercent),
      [10, 77],
    );
  } finally {
    store.dispose();
  }
});

test("limits: a removed entry goes at once, only it, and an answer that started before the removal does not bring it back", async () => {
  const run = limitsScript();
  let release: () => void = () => {};
  const store = createSessionsStore(run.script.client, {
    clock: fakeClock().clock,
  });
  const gone = (seq: number, accountId: string) => ({
    epoch: "e1",
    seq,
    prev: seq - 1,
    op: "limits-changed" as const,
    // As the engine sends it (G6b): the entry only named.
    limits: {
      agent: "claude" as const,
      source: "account" as const,
      accountId,
      windows: [],
      stale: false,
    },
    removed: true as const,
  });
  try {
    await store.start();
    await flush();
    run.script.push([
      {
        epoch: "e1",
        seq: 6,
        prev: 5,
        op: "limits-changed",
        limits: { agent: "codex", source: "cli", windows: [], stale: false },
      },
    ]);
    assert.equal(store.getSnapshot().limits.length, 3);

    // Removed: that entry goes, the others stay in their order.
    run.script.push([gone(7, "a1")]);
    assert.deepEqual(
      store.getSnapshot().limits.map((e) => [e.agent, e.accountId]),
      [
        ["claude", "a2"],
        ["codex", undefined],
      ],
    );
    // An entry the page does not hold changes nothing.
    run.script.push([gone(8, "nobody")]);
    assert.equal(store.getSnapshot().limits.length, 2);
    assert.deepEqual(store.getSnapshot().cursor, { epoch: "e1", seq: 8 });

    // A read on its way while a2 is removed: its older answer does not bring a2 back.
    run.script.on(
      "limits.get",
      () =>
        new Promise((resolve) => {
          release = () =>
            resolve({
              limits: [
                limitsEntry("a2", 20),
                { agent: "codex", source: "cli", windows: [], stale: false },
              ],
            });
        }),
    );
    const loading = store.loadLimits();
    await flush();
    run.script.push([gone(9, "a2")]);
    assert.deepEqual(
      store.getSnapshot().limits.map((e) => e.agent),
      ["codex"],
    );
    release();
    await loading;
    assert.deepEqual(
      store.getSnapshot().limits.map((e) => e.agent),
      ["codex"],
    );
  } finally {
    store.dispose();
  }
});

test("limits: agents-changed reads them again, so the entries of a removed account or a replaced CLI go, and a read that began before it does not bring them back", async () => {
  const run = limitsScript();
  const store = createSessionsStore(run.script.client, {
    clock: fakeClock().clock,
  });
  try {
    await store.start();
    await flush();
    run.script.push([
      {
        epoch: "e1",
        seq: 6,
        prev: 5,
        op: "limits-changed",
        limits: { agent: "codex", source: "cli", windows: [], stale: false },
      },
    ]);
    assert.deepEqual(
      store.getSnapshot().limits.map((e) => `${e.agent}:${e.accountId ?? ""}`),
      ["claude:a1", "claude:a2", "codex:"],
    );

    // A read that began before the change answers last, with the old entries.
    let releaseOld: () => void = () => {};
    run.script.on(
      "limits.get",
      () =>
        new Promise((resolve) => {
          releaseOld = () =>
            resolve({
              limits: [
                limitsEntry("a1", 10),
                limitsEntry("a2", 20),
                { agent: "codex", source: "cli", windows: [], stale: false },
              ],
            });
        }),
    );
    const before = store.loadLimits();
    await flush();

    // The account a2 was removed and Codex's CLI replaced (its entry is gone until it reads).
    run.script.on("limits.get", () => ({ limits: [limitsEntry("a1", 12)] }));
    run.script.push([{ epoch: "e1", seq: 7, prev: 6, op: "agents-changed" }]);
    await flush();
    await flush();
    assert.equal(run.limitCalls().length, 3, "read again on agents-changed");
    assert.deepEqual(
      store.getSnapshot().limits.map((e) => `${e.agent}:${e.accountId ?? ""}`),
      ["claude:a1"],
    );

    releaseOld();
    await before;
    assert.deepEqual(
      store.getSnapshot().limits.map((e) => `${e.agent}:${e.accountId ?? ""}`),
      ["claude:a1"],
      "the older answer does not bring them back",
    );
  } finally {
    store.dispose();
  }
});

test("limits: a refresh is asked for only while the popover is open, at most every 5 minutes, and never after it closes", async () => {
  const run = limitsScript();
  const time = fakeClock();
  const store = createSessionsStore(run.script.client, { clock: time.clock });
  try {
    await store.start();
    await flush();
    assert.deepEqual(run.limitCalls(), [{}]);
    // Nothing runs while the popover is closed, however long the page stays open.
    time.advance(60 * 60_000);
    await flush();
    assert.deepEqual(run.limitCalls(), [{}]);
    assert.equal(time.pending(), 0);

    // Opening asks at once, then every 5 minutes while it stays open.
    store.setLimitsOpen(true);
    await flush();
    assert.deepEqual(run.limitCalls(), [{}, { refresh: true }]);
    time.advance(LIMITS_REFRESH_MS - 1);
    await flush();
    assert.equal(run.limitCalls().length, 2);
    time.advance(1);
    await flush();
    assert.deepEqual(run.limitCalls().slice(2), [{ refresh: true }]);

    // Closed, the timer goes; opened again within 5 minutes of the last refresh, it waits.
    store.setLimitsOpen(false);
    assert.equal(time.pending(), 0);
    time.advance(2 * 60_000);
    store.setLimitsOpen(true);
    await flush();
    assert.equal(run.limitCalls().length, 3);
    time.advance(3 * 60_000);
    await flush();
    assert.deepEqual(run.limitCalls().slice(3), [{ refresh: true }]);

    // A failed refresh keeps what is known and is not tried again before its time.
    run.script.on("limits.get", () => {
      throw new SessionsError("internal", "agy usage did not answer");
    });
    time.advance(LIMITS_REFRESH_MS);
    await flush();
    assert.equal(run.limitCalls().length, 5);
    assert.equal(store.getSnapshot().limits.length, 2);
    time.advance(LIMITS_REFRESH_MS - 1);
    await flush();
    assert.equal(run.limitCalls().length, 5);

    // A stopped store keeps no timer.
    store.dispose();
    assert.equal(time.pending(), 0);
  } finally {
    store.dispose();
  }
});

// ---------------------------------------------------------------------------------------------
// Search, focus and unread (B6b)

const settle = () => new Promise((resolve) => setTimeout(resolve, 0));

function b6Script(threads: Thread[] = []) {
  const script = scriptedClient();
  const p1 = makeProject("p1");
  const all = threads.length
    ? threads
    : [
        makeThread("t1", "p1", { unread: true }),
        makeThread("t2", "p1", { unread: true }),
      ];
  script.on("state.get", ({ archived }) => ({
    projects: [p1],
    threads: all.filter((t) => archived === true || !t.archived),
    cursor: { epoch: "e1", seq: 5 },
  }));
  script.on("thread.open", ({ id }) => ({
    thread: all.find((t) => t.id === id)!,
    items: [],
    queued: [],
    more: false,
    cursor: { epoch: "e1", seq: 5 },
  }));
  script.on("thread.focus", () => ({}));
  const updates: SessionsMethods["thread.update"]["params"][] = [];
  script.on("thread.update", (params) => {
    updates.push(params);
    return { thread: { ...all.find((t) => t.id === params.id)!, ...params } };
  });
  return {
    script,
    updates,
    focusCalls: () =>
      script.calls
        .filter((call) => call.method === "thread.focus")
        .map((call) => (call.params as { id: string | null }).id),
  };
}

test("search: under three characters asks nothing; the engine is asked 250 ms after the last key; an older answer never replaces a newer one, and one after the field was cleared is dropped", async () => {
  const run = b6Script([
    makeThread("t1", "p1"),
    makeThread("t9", "p1", { title: "Old notes", archived: true }),
  ]);
  const pending = new Map<
    string,
    (answer: SessionsMethods["search"]["result"]) => void
  >();
  run.script.on(
    "search",
    ({ query }) =>
      new Promise((resolve) => {
        pending.set(query, resolve);
      }),
  );
  const time = fakeClock();
  const store = createSessionsStore(run.script.client, { clock: time.clock });
  await store.start();
  const searches = () =>
    run.script.calls
      .filter((call) => call.method === "search")
      .map((call) => (call.params as { query: string }).query);
  try {
    store.setSearchQuery("ne");
    time.advance(1000);
    assert.deepEqual(searches(), [], "two characters search titles only");
    assert.equal(store.getSnapshot().search.status, "idle");

    // Typing on: one request, 250 ms after the last key, with the trimmed words.
    store.setSearchQuery("nee");
    time.advance(200);
    store.setSearchQuery(" need ");
    time.advance(249);
    assert.deepEqual(searches(), []);
    assert.equal(store.getSnapshot().search.status, "waiting");
    time.advance(1);
    assert.deepEqual(searches(), ["need"]);

    // A newer request is sent before the older one answers; the older answer arrives last.
    store.setSearchQuery("needle");
    time.advance(250);
    assert.deepEqual(searches(), ["need", "needle"]);
    pending.get("needle")!({
      threads: [],
      messages: [{ threadId: "t1", itemId: "i2", snippet: "a needle", at: 2 }],
    });
    await settle();
    pending.get("need")!({
      threads: [],
      messages: [{ threadId: "t1", itemId: "i1", snippet: "old need", at: 1 }],
    });
    await settle();
    let found = store.getSnapshot().search;
    assert.equal(found.status, "ready");
    assert.equal(found.answered, "needle");
    assert.deepEqual(
      found.messages.map((m) => m.itemId),
      ["i2"],
      "the older answer did not replace the newer one",
    );

    // An archived title match the list does not hold is read by id.
    store.setSearchQuery("notes");
    time.advance(250);
    pending.get("notes")!({ threads: ["t9"], messages: [] });
    await settle();
    await settle();
    found = store.getSnapshot().search;
    assert.deepEqual(found.threads, ["t9"]);
    assert.equal(found.extra.t9?.archived, true);

    // Cleared while a request is out: its answer is dropped.
    store.setSearchQuery("haystack");
    time.advance(250);
    store.setSearchQuery("");
    pending.get("haystack")!({
      threads: [],
      messages: [{ threadId: "t1", itemId: "i3", snippet: "hay", at: 3 }],
    });
    await settle();
    found = store.getSnapshot().search;
    assert.equal(found.status, "idle");
    assert.deepEqual(found.messages, []);

    // A query longer than 200 characters goes out cut to 200.
    store.setSearchQuery("q".repeat(260));
    time.advance(250);
    assert.equal(searches().at(-1)?.length, 200);

    // A failed search says so and leaves no results.
    run.script.on("search", () => {
      throw new SessionsError("invalid", "Unknown method: search.");
    });
    store.setSearchQuery("needles");
    time.advance(250);
    await settle();
    found = store.getSnapshot().search;
    assert.equal(found.status, "error");
    assert.equal(found.error, "Unknown method: search.");

    // A stopped store keeps no timer.
    store.setSearchQuery("needles again");
    store.dispose();
    assert.equal(time.pending(), 0);
  } finally {
    store.dispose();
  }
});

function searchItem(
  id: string,
  threadId: string,
  type: "user-message" | "tool-call",
): Item {
  const base = {
    id,
    threadId,
    seq: 1,
    turn: 1,
    status: "completed" as const,
    createdAt: 1,
    updatedAt: 1,
  };
  return type === "user-message"
    ? { ...base, type, text: "a new needle", attachments: [] }
    : {
        ...base,
        type,
        tool: "command",
        title: "ls",
        truncated: false,
        diffs: [],
      };
}

test("search: a removed thread leaves the shown results at once, its archived copy too, and an answer on its way that still names it leaves it out", async () => {
  const run = b6Script([
    makeThread("t1", "p1"),
    makeThread("t2", "p1"),
    makeThread("t9", "p1", { title: "Old notes", archived: true }),
  ]);
  const pending: Array<(answer: SessionsMethods["search"]["result"]) => void> =
    [];
  run.script.on(
    "search",
    () =>
      new Promise((resolve) => {
        pending.push(resolve);
      }),
  );
  const time = fakeClock();
  const store = createSessionsStore(run.script.client, { clock: time.clock });
  await store.start();
  try {
    store.setSearchQuery("notes");
    time.advance(250);
    pending.shift()!({
      threads: ["t9"],
      messages: [
        { threadId: "t1", itemId: "i1", snippet: "notes", at: 2 },
        { threadId: "t9", itemId: "i9", snippet: "old notes", at: 1 },
      ],
    });
    await settle();
    await settle();
    let found = store.getSnapshot().search;
    assert.deepEqual(found.threads, ["t9"]);
    assert.ok(found.extra.t9, "the archived thread was read for the results");

    run.script.push([
      { epoch: "e1", seq: 6, prev: 5, op: "thread-remove", id: "t9" },
    ]);
    found = store.getSnapshot().search;
    assert.deepEqual(found.threads, [], "its title match went");
    assert.deepEqual(
      found.messages.map((m) => m.itemId),
      ["i1"],
      "its messages went",
    );
    assert.equal(found.extra.t9, undefined, "its read copy went");

    // An answer that left the engine before t2's removal reached the page.
    store.setSearchQuery("notes again");
    time.advance(250);
    run.script.push([
      { epoch: "e1", seq: 7, prev: 6, op: "thread-remove", id: "t2" },
    ]);
    pending.shift()!({
      threads: ["t2"],
      messages: [
        { threadId: "t2", itemId: "i2", snippet: "notes again", at: 3 },
        { threadId: "t1", itemId: "i3", snippet: "notes again", at: 2 },
      ],
    });
    await settle();
    await settle();
    found = store.getSnapshot().search;
    assert.deepEqual(found.threads, []);
    assert.deepEqual(
      found.messages.map((m) => m.itemId),
      ["i3"],
    );
  } finally {
    store.dispose();
  }
});

test("search: shown results are asked for again when an operation touches a thread in them, a new message arrives or a title now holds the words, at most once every 2 seconds; a failure then keeps them", async () => {
  const run = b6Script([
    makeThread("t1", "p1"),
    makeThread("t2", "p1"),
    makeThread("t3", "p1"),
  ]);
  let answer: SessionsMethods["search"]["result"] = {
    threads: [],
    messages: [{ threadId: "t1", itemId: "i1", snippet: "needle", at: 1 }],
  };
  run.script.on("search", () => answer);
  const time = fakeClock();
  const store = createSessionsStore(run.script.client, { clock: time.clock });
  await store.start();
  const searches = () =>
    run.script.calls.filter((call) => call.method === "search").length;
  let seq = 5;
  const push = (op: Op) => {
    seq += 1;
    run.script.push([{ epoch: "e1", seq, prev: seq - 1, ...op }]);
  };
  try {
    store.setSearchQuery("needle");
    time.advance(250);
    await settle();
    assert.equal(searches(), 1);

    // Nothing the results hold or could hold: not asked again.
    push({ op: "item-upsert", item: searchItem("x1", "t2", "tool-call") });
    push({ op: "thread-upsert", thread: makeThread("t2", "p1") });
    time.advance(5_000);
    assert.equal(searches(), 1);

    // A change to a thread in the results: asked again, at once (the last ask is long ago).
    push({
      op: "thread-upsert",
      thread: makeThread("t1", "p1", { title: "Renamed" }),
    });
    time.advance(0);
    await settle();
    assert.equal(searches(), 2);

    // A new message anywhere, twice: one ask, 2 seconds after the last one.
    answer = {
      threads: [],
      messages: [
        { threadId: "t3", itemId: "i3", snippet: "a new needle", at: 2 },
        { threadId: "t1", itemId: "i1", snippet: "needle", at: 1 },
      ],
    };
    push({ op: "item-upsert", item: searchItem("i3", "t3", "user-message") });
    push({ op: "item-upsert", item: searchItem("i4", "t3", "user-message") });
    time.advance(1_999);
    assert.equal(searches(), 2, "not within 2 seconds of the last ask");
    time.advance(1);
    await settle();
    assert.equal(searches(), 3, "once for both");
    assert.deepEqual(
      store.getSnapshot().search.messages.map((m) => m.itemId),
      ["i3", "i1"],
      "the new match shows",
    );

    // A thread whose title now holds the words (an archived one is found only by the engine).
    push({
      op: "thread-upsert",
      thread: makeThread("t2", "p1", { title: "Needle work", archived: true }),
    });
    time.advance(2_000);
    await settle();
    assert.equal(searches(), 4);

    // Asking again fails: what is shown stays.
    run.script.on("search", () => {
      throw new SessionsError("busy", "The sessions store is busy.");
    });
    push({ op: "item-remove", threadId: "t1", itemId: "i1" });
    time.advance(2_000);
    await settle();
    assert.equal(searches(), 5);
    const found = store.getSnapshot().search;
    assert.equal(found.status, "ready");
    assert.deepEqual(
      found.messages.map((m) => m.itemId),
      ["i3", "i1"],
    );

    // Cleared: nothing is asked again, and no timer is left.
    store.setSearchQuery("");
    push({ op: "item-upsert", item: searchItem("i5", "t3", "user-message") });
    time.advance(5_000);
    assert.equal(searches(), 5);
    assert.equal(time.pending(), 0);
  } finally {
    store.dispose();
  }
});

test("focus: the engine is told the thread in view on open, null on leaving it, null while hidden and the thread again when shown; null when the store stops", async () => {
  const run = b6Script();
  const time = fakeClock();
  const store = createSessionsStore(run.script.client, { clock: time.clock });
  await store.start();
  try {
    assert.deepEqual(run.focusCalls(), [], "nothing open: nothing said");
    await store.openThread("t1");
    assert.deepEqual(run.focusCalls(), ["t1"]);
    await store.openThread("t2");
    assert.deepEqual(run.focusCalls(), ["t1", "t2"]);
    store.closeThread();
    assert.deepEqual(run.focusCalls(), ["t1", "t2", null]);
    await store.openThread("t1");
    store.setVisible(false);
    store.setVisible(false);
    store.setVisible(true);
    assert.deepEqual(run.focusCalls(), ["t1", "t2", null, "t1", null, "t1"]);
    // A resync says it again (the engine may hold a new subscription).
    await store.resync();
    assert.deepEqual(run.focusCalls().slice(6), ["t1"]);
    store.dispose();
    assert.deepEqual(run.focusCalls().slice(7), [null]);
  } finally {
    store.dispose();
  }
});

test("unread: the thread in view is marked read after a second, not before; leaving it or hiding the page first keeps it unread; Mark as unread is kept while it stays in view", async () => {
  const run = b6Script();
  const time = fakeClock();
  const store = createSessionsStore(run.script.client, { clock: time.clock });
  await store.start();
  try {
    await store.openThread("t1");
    time.advance(999);
    assert.deepEqual(run.updates, []);
    time.advance(1);
    assert.deepEqual(run.updates, [{ id: "t1", unread: false }]);

    // Left before its second: t2 stays unread.
    await store.openThread("t2");
    time.advance(600);
    store.closeThread();
    time.advance(2000);
    assert.equal(run.updates.length, 1);

    // Hidden before its second: stays unread until shown again for a second.
    await store.openThread("t2");
    time.advance(600);
    store.setVisible(false);
    time.advance(2000);
    assert.equal(run.updates.length, 1);
    store.setVisible(true);
    time.advance(999);
    assert.equal(run.updates.length, 1);
    time.advance(1);
    assert.deepEqual(run.updates[1], { id: "t2", unread: false });

    // Marked unread by hand while in view: kept, however long it stays.
    run.script.push([
      {
        epoch: "e1",
        seq: 6,
        prev: 5,
        op: "thread-upsert",
        thread: makeThread("t2", "p1", { unread: false }),
      },
    ]);
    await store.markUnread("t2");
    assert.deepEqual(run.updates[2], { id: "t2", unread: true });
    run.script.push([
      {
        epoch: "e1",
        seq: 7,
        prev: 6,
        op: "thread-upsert",
        thread: makeThread("t2", "p1", { unread: true }),
      },
    ]);
    time.advance(5000);
    assert.equal(run.updates.length, 3);
    assert.equal(time.pending(), 0, "no timer runs while nothing changes");
  } finally {
    store.dispose();
  }
});

test("open at an item: the page around it; an engine that refuses `around` gets the newest page and earlier pages until the item is there, at most ten; Show later reaches the newest; newer live items wait for it", async () => {
  const script = scriptedClient();
  const p1 = makeProject("p1");
  const t1 = makeThread("t1", "p1");
  const message = (seq: number): Item => ({
    id: `i${seq}`,
    threadId: "t1",
    seq,
    turn: 1,
    status: "completed",
    type: "user-message",
    text: `message ${seq}`,
    attachments: [],
    createdAt: seq,
    updatedAt: seq,
  });
  const all = Array.from({ length: 50 }, (_, k) => message(k + 1));
  script.on("state.get", () => ({
    projects: [p1],
    threads: [t1],
    cursor: { epoch: "e1", seq: 5 },
  }));
  script.on("thread.focus", () => ({}));
  let refuseAround = false;
  const PAGE = 4;
  script.on("thread.open", (params) => {
    const base = { thread: t1, queued: [], cursor: { epoch: "e1", seq: 5 } };
    if (params.around !== undefined) {
      if (refuseAround)
        throw new SessionsError("invalid", "unknown field `around`");
      const at = all.findIndex((i) => i.id === params.around);
      const start = Math.max(0, at - 1);
      const end = Math.min(all.length, start + PAGE);
      return {
        ...base,
        items: all.slice(start, end),
        more: start > 0,
        moreAfter: end < all.length,
      };
    }
    if (params.after !== undefined) {
      const newer = all.filter((i) => i.seq > params.after!);
      return {
        ...base,
        items: newer.slice(0, PAGE),
        more: true,
        moreAfter: newer.length > PAGE,
      };
    }
    const older = all.filter(
      (i) => params.before === undefined || i.seq < params.before,
    );
    return { ...base, items: older.slice(-PAGE), more: older.length > PAGE };
  });
  const store = createSessionsStore(script.client);
  await store.start();
  try {
    await store.openThreadAt("t1", "i10");
    let open = store.getSnapshot().openThread!;
    assert.deepEqual(
      open.items.map((i) => i.id),
      ["i9", "i10", "i11", "i12"],
    );
    assert.equal(open.moreAfter, true);
    assert.deepEqual(
      open.jump && { itemId: open.jump.itemId, found: open.jump.found },
      { itemId: "i10", found: true },
    );

    // A live item newer than the window is not drawn after it (it comes with Show later).
    script.push([
      { epoch: "e1", seq: 6, prev: 5, op: "item-upsert", item: message(51) },
    ]);
    assert.equal(store.getSnapshot().openThread!.items.length, 4);

    await store.loadLater();
    open = store.getSnapshot().openThread!;
    assert.deepEqual(open.items.map((i) => i.id).slice(-4), [
      "i13",
      "i14",
      "i15",
      "i16",
    ]);
    assert.equal(open.moreAfter, true);

    // Refused: newest page, then earlier pages until the item is there.
    refuseAround = true;
    await store.openThreadAt("t1", "i40");
    open = store.getSnapshot().openThread!;
    assert.ok(open.items.some((i) => i.id === "i40"));
    assert.equal(open.jump?.itemId, "i40");
    assert.equal(open.jump?.found, true);
    assert.equal(open.moreAfter, false);

    // Further back than ten pages: opens at the nearest loaded item.
    const before = script.calls.filter(
      (c) => c.method === "thread.open",
    ).length;
    await store.openThreadAt("t1", "i1");
    open = store.getSnapshot().openThread!;
    const pages =
      script.calls.filter((c) => c.method === "thread.open").length - before;
    assert.equal(
      pages,
      1 + 1 + 10,
      "around, the newest page, ten earlier pages",
    );
    assert.equal(open.jump?.found, false);
    assert.equal(open.jump?.itemId, open.items[0].id);
  } finally {
    store.dispose();
  }
});

// G6-page2: an approval whose answer the engine took back because the agent never got it.
function approvalItem(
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
    detail: "ls",
    diffs: [],
    options: [
      { id: "allow-once", choice: "allow-once" },
      { id: "deny", choice: "deny" },
    ],
    createdAt: 1000,
    updatedAt: 1000,
    ...overrides,
  };
}

test("an answered approval that comes back cancelled with no decision is noted as not passed on, also while its thread opens; a withdrawn one is not; the note stays through a reopen and goes with the thread", async () => {
  const script = scriptedClient();
  const t1 = makeThread("t1", "p1", { state: "waiting-approval" });
  const t2 = makeThread("t2", "p1", { state: "running" });
  const items: Record<string, Item[]> = {
    t1: [approvalItem("ap1", "t1", 1), approvalItem("ap2", "t1", 2)],
    t2: [
      approvalItem("ap3", "t2", 1, {
        status: "completed",
        decision: "allow-once",
      }),
    ],
  };
  let seq = 10;
  let answerT2!: () => void;
  script.on("state.get", () => ({
    projects: [makeProject("p1")],
    threads: [t1, t2],
    cursor: { epoch: "e1", seq },
  }));
  script.on("thread.focus", () => ({}));
  script.on("thread.open", (params) => {
    const answer = {
      thread: params.id === "t1" ? t1 : t2,
      items: [...items[params.id]],
      queued: [],
      more: false,
      cursor: { epoch: "e1", seq },
    };
    if (params.id === "t1") return answer;
    // t2 answers late, from before the envelope that takes its answer back.
    return new Promise((resolve) => {
      answerT2 = () => resolve(answer);
    });
  });
  const upsert = (item: Item): Batch => {
    seq += 1;
    return [{ epoch: "e1", seq, prev: seq - 1, op: "item-upsert", item }];
  };

  const store = createSessionsStore(script.client);
  await store.start();
  try {
    await store.openThread("t1");
    // ap1: answered, then taken back. ap2: withdrawn while it waited.
    script.push(
      upsert(
        approvalItem("ap1", "t1", 1, {
          status: "completed",
          decision: "allow-once",
        }),
      ),
    );
    assert.deepEqual(store.getSnapshot().notPassedOn, {});
    const ap1Taken = approvalItem("ap1", "t1", 1, { status: "cancelled" });
    const ap2Withdrawn = approvalItem("ap2", "t1", 2, { status: "cancelled" });
    script.push(upsert(ap1Taken));
    script.push(upsert(ap2Withdrawn));
    assert.deepEqual(store.getSnapshot().notPassedOn, { "t1:ap1": true });
    items.t1 = [ap1Taken, ap2Withdrawn];

    // While t2 opens, its answered approval is taken back: noted from the buffered envelope.
    const opening = store.openThread("t2");
    script.push(upsert(approvalItem("ap3", "t2", 1, { status: "cancelled" })));
    answerT2();
    await opening;
    assert.deepEqual(
      store.getSnapshot().openThread?.items.map((i) => i.status),
      ["cancelled"],
    );
    assert.deepEqual(store.getSnapshot().notPassedOn, {
      "t1:ap1": true,
      "t2:ap3": true,
    });

    // Opened again, t1's stored items cannot tell; the note the page took stays.
    await store.openThread("t1");
    assert.equal(store.getSnapshot().notPassedOn["t1:ap1"], true);

    // Removed, the thread's notes go; the other thread's stay.
    seq += 1;
    script.push([
      { epoch: "e1", seq, prev: seq - 1, op: "thread-remove", id: "t1" },
    ]);
    assert.deepEqual(store.getSnapshot().notPassedOn, { "t2:ap3": true });
  } finally {
    store.dispose();
  }
});

test("a phone's view: a project closed to phones goes with all its threads at once, the open one too, also when their own removals do not come", async () => {
  const script = scriptedClient();
  const open = makeProject("p-open", "open");
  const closing = makeProject("p-closing", "closing");
  const kept = makeThread("t-kept", "p-open", { title: "Kept" });
  const first = makeThread("t-first", "p-closing", { title: "First" });
  const second = makeThread("t-second", "p-closing", { title: "Second" });
  script.on("state.get", () => ({
    projects: [open, closing],
    threads: [kept, first, second],
    cursor: { epoch: "e1", seq: 10 },
  }));
  script.on("thread.open", () => ({
    thread: first,
    items: [],
    queued: [],
    more: false,
    cursor: { epoch: "e1", seq: 10 },
  }));
  const store = createSessionsStore(script.client);
  await store.start();
  try {
    await store.openThread("t-first");
    assert.equal(store.getSnapshot().openThread?.id, "t-first");

    // The engine tells a device the project left its view (engine/projects.rs sends each thread's
    // removal first; here they never come).
    script.push([
      { epoch: "e1", seq: 11, prev: 10, op: "project-remove", id: "p-closing" },
    ]);
    const state = store.getSnapshot();
    assert.deepEqual(
      state.projects.map((p) => p.id),
      ["p-open"],
    );
    assert.deepEqual(
      state.threads.map((t) => t.id),
      ["t-kept"],
    );
    assert.equal(state.openThreadId, undefined);
    assert.equal(state.openThread, undefined);
    assert.deepEqual(state.cursor, { epoch: "e1", seq: 11 });

    // The engine's own order (each thread's removal, then the project's) ends the same.
    script.push([
      { epoch: "e1", seq: 12, prev: 11, op: "thread-remove", id: "t-kept" },
      { epoch: "e1", seq: 13, prev: 12, op: "project-remove", id: "p-open" },
    ]);
    assert.deepEqual(store.getSnapshot().projects, []);
    assert.deepEqual(store.getSnapshot().threads, []);
  } finally {
    store.dispose();
  }
});

test("a resync keeps only what its snapshot holds: search results, the open thread and what is kept for a thread it lacks go, even when the removal never came", async () => {
  const p1 = makeProject("p1");
  let visible = [
    makeThread("t1", "p1"),
    makeThread("t2", "p1", { title: "Payroll" }),
  ];
  const script = scriptedClient();
  script.on("state.get", () => ({
    projects: [p1],
    threads: visible,
    cursor: { epoch: "e1", seq: 5 },
  }));
  script.on("thread.open", ({ id }) => {
    const thread = visible.find((t) => t.id === id);
    if (!thread) throw new SessionsError("not-found", "Not found.");
    return {
      thread,
      items: [],
      queued: [],
      more: false,
      cursor: { epoch: "e1", seq: 5 },
    };
  });
  script.on("thread.focus", () => ({}));
  // A message on its way that never gets an answer: it stays pending.
  script.on("thread.send", () => new Promise(() => {}));
  const found = (threadIds: string[]) => ({
    threads: threadIds.includes("t2") ? ["t2"] : [],
    messages: threadIds.map((threadId, at) => ({
      threadId,
      itemId: `i-${threadId}`,
      snippet: "payroll",
      at,
    })),
  });
  script.on("search", () => found(["t1", "t2"]));
  const time = fakeClock();
  const store = createSessionsStore(script.client, { clock: time.clock });
  await store.start();
  const searches = () =>
    script.calls.filter((call) => call.method === "search").length;
  try {
    await store.openThread("t2");
    void store.send("t2", "The March numbers");
    store.setSearchQuery("payroll");
    time.advance(250);
    await settle();
    await settle();
    let state = store.getSnapshot();
    assert.deepEqual(state.search.threads, ["t2"]);
    assert.equal(state.pending.t2?.length, 1);
    assert.equal(state.openThread?.id, "t2");
    assert.equal(searches(), 1);

    // t2 is no longer this page's to see, and its removal never reached it: only a resync.
    visible = [visible[0]];
    script.on("search", () => found(["t1"]));
    script.push({ resync: true });
    await settle();
    await settle();
    state = store.getSnapshot();
    assert.deepEqual(
      state.threads.map((t) => t.id),
      ["t1"],
    );
    assert.equal(state.openThread, undefined);
    assert.equal(state.openThreadId, undefined);
    assert.deepEqual(state.search.threads, [], "its title match went");
    assert.deepEqual(
      state.search.messages.map((m) => m.threadId),
      ["t1"],
      "its messages went",
    );
    assert.equal(state.pending.t2, undefined, "its message on its way went");
    // The engine is asked again for what is still found.
    assert.equal(searches(), 2);
    await settle();
    await settle();
    assert.deepEqual(
      store.getSnapshot().search.messages.map((m) => m.threadId),
      ["t1"],
    );
  } finally {
    store.dispose();
  }
});

test("a resync that fails applies nothing it buffered and has the stream start from a fresh snapshot", async () => {
  const p1 = makeProject("p1");
  const script = scriptedClient();
  let answer: Promise<SessionsMethods["state.get"]["result"]> = Promise.resolve(
    {
      projects: [p1],
      threads: [makeThread("t1", "p1", { title: "Before" })],
      cursor: { epoch: "e1", seq: 5 },
    },
  );
  script.on("state.get", () => answer);
  let forgot = 0;
  const client: SessionsClient = {
    ...script.client,
    forgetCursor() {
      forgot += 1;
    },
  };
  const store = createSessionsStore(client);
  await store.start();
  try {
    let fail!: (error: Error) => void;
    answer = new Promise((_, reject) => {
      fail = reject;
    });
    script.push({ resync: true });
    // Arrives while the snapshot is asked for: buffered.
    script.push([
      {
        epoch: "e1",
        seq: 6,
        prev: 5,
        op: "thread-upsert",
        thread: makeThread("t1", "p1", { title: "Buffered" }),
      },
    ]);
    fail(new SessionsError("busy", "Relay is busy."));
    await settle();
    await settle();
    const state = store.getSnapshot();
    assert.equal(state.error, "Relay is busy.");
    assert.equal(state.threads[0].title, "Before", "nothing buffered applied");
    assert.equal(forgot, 1, "the stream forgets its cursor");
  } finally {
    store.dispose();
  }
});
