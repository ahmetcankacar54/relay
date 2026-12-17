import assert from "node:assert/strict";
import test from "node:test";
import { act, createElement } from "react";
import type {
  AgentInfo,
  Message,
  Project,
  SessionsMethods,
  Thread,
} from "../shared/sessions";
import { I18nContext } from "../src/data/i18n";
import {
  SessionsError,
  type Batch,
  type SessionsClient,
} from "../src/sessions/client/types";
import {
  WAITING_FULL_ACCESS_REFUSAL,
  WAITING_MESSAGE_CHANGED,
  isWaitingFullAccessRefusal,
  isWaitingMessageChangedRefusal,
  quoteStart,
  waitingFullAccessMessage,
} from "../src/sessions/lib/full-access";
import { SessionsProvider, createSessionsStore } from "../src/sessions/store";
import { APPROVAL_CLICK_GUARD_MS } from "../src/sessions/view/useClickGuard";
import { find, textOf, type Fake } from "./fake-dom";
import { i18nValue, testT } from "./i18n";
import { attr, collect, importWithDocument, mountRadixDom } from "./radix-dom";

const NOW = Date.parse("2026-12-08T16:00:00Z");
const BLOCKED_EN = testT("en")("sessions.fullAccessWaitingBlocked");

function makeProject(id: string): Project {
  return {
    id,
    path: `/Users/alice/projects/${id}`,
    name: id,
    phone: false,
    createdAt: NOW - 86_400_000,
  };
}

function makeThread(overrides: Partial<Thread> = {}): Thread {
  return {
    id: "t1",
    projectId: "p1",
    agent: "claude",
    title: "Clean caches",
    access: "ask",
    state: "interrupted",
    unread: false,
    pinned: false,
    archived: false,
    turn: 1,
    createdAt: NOW - 3_600_000,
    updatedAt: NOW - 60_000,
    ...overrides,
  };
}

function makeMessage(
  id: string,
  text: string,
  access: Message["options"]["access"],
): Message {
  return {
    id,
    threadId: "t1",
    text,
    attachments: [],
    options: { access },
    state: "queued",
    createdAt: NOW - 30_000,
  };
}

function makeAgent(): AgentInfo {
  return {
    agent: "claude",
    available: true,
    capabilities: {
      agent: "claude",
      access: [
        { mode: "read", by: "plan-mode" },
        { mode: "ask", by: "prompts" },
        { mode: "edit", by: "prompts" },
        { mode: "full", by: "none" },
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

function makeClient(config: {
  thread: Thread;
  queued: Message[];
  onSend?: (params: SessionsMethods["thread.send"]["params"]) => void;
  onResume?: (params: SessionsMethods["thread.resume"]["params"]) => void;
}) {
  const sendCalls: Array<SessionsMethods["thread.send"]["params"]> = [];
  const resumeCalls: Array<SessionsMethods["thread.resume"]["params"]> = [];
  const listeners = new Set<(batch: Batch) => void>();
  const client: SessionsClient = {
    async call<M extends keyof SessionsMethods>(
      method: M,
      params: SessionsMethods[M]["params"],
    ): Promise<SessionsMethods[M]["result"]> {
      switch (method) {
        case "state.get":
          return {
            projects: [makeProject("p1")],
            threads: [config.thread],
            cursor: { epoch: "e1", seq: 1 },
          } as SessionsMethods[M]["result"];
        case "agents.get":
          return { agents: [makeAgent()] } as SessionsMethods[M]["result"];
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
        case "thread.open":
          return {
            thread: config.thread,
            items: [],
            queued: [...config.queued],
            more: false,
            cursor: { epoch: "e1", seq: 1 },
          } as SessionsMethods[M]["result"];
        case "thread.send": {
          const p = params as SessionsMethods["thread.send"]["params"];
          sendCalls.push(p);
          config.onSend?.(p);
          return {
            queued: false,
            message: {
              id: p.clientMsgId,
              threadId: p.id,
              text: p.text,
              attachments: [],
              options: p.options ?? { access: "ask" },
              state: "started",
              createdAt: NOW,
            },
          } as SessionsMethods[M]["result"];
        }
        case "thread.resume": {
          const p = params as SessionsMethods["thread.resume"]["params"];
          resumeCalls.push(p);
          config.onResume?.(p);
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
  return { client, sendCalls, resumeCalls };
}

const views = importWithDocument(
  () => import("../src/sessions/view/ThreadView"),
);

async function mountThread(client: SessionsClient, locale: "en" | "tr" = "en") {
  const { ThreadView } = await views;
  const store = createSessionsStore(client);
  await store.start();
  await store.openThread("t1");
  const env = mountRadixDom();
  const { createRoot } = await import("react-dom/client");
  const root = createRoot(env.rootEl as unknown as Element);
  await act(async () => {
    root.render(
      createElement(
        I18nContext.Provider,
        { value: i18nValue(locale) },
        createElement(SessionsProvider, { store }, createElement(ThreadView)),
      ),
    );
  });
  const slot = (name: string, within: Fake = env.body) =>
    find(within, (n) => attr(n, "data-slot") === name);
  const click = async (node: Fake | undefined) => {
    assert.ok(node, "element to click is on screen");
    await act(async () => {
      env.dispatch(node, "click", { detail: 1 });
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
  };
  const composer = () =>
    find(env.rootEl, (n) => attr(n, "id") === "sessions-composer")!;
  const type = async (text: string) => {
    await act(async () => {
      Object.assign(composer(), { value: text });
      env.dispatch(composer(), "input");
    });
  };
  const pressEnter = async () => {
    await act(async () => {
      env.dispatch(composer(), "keydown", { key: "Enter" });
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
  };
  return {
    env,
    store,
    slot,
    click,
    composer,
    type,
    pressEnter,
    async unmount() {
      await act(async () => root.unmount());
      env.uninstall();
      store.dispose();
    },
  };
}

test("the message that runs next asks for full access only when it is first in the queue of a thread that is not running", () => {
  const full = makeMessage("m-full", "run cargo clean", "full");
  const edit = makeMessage("m-edit", "say hi", "edit");

  assert.equal(waitingFullAccessMessage("interrupted", [full, edit]), full);
  assert.equal(waitingFullAccessMessage("idle", [full]), full);
  assert.equal(waitingFullAccessMessage("failed", [full]), full);
  // Running (or about to run, or waiting on the owner): the queue starts by itself.
  for (const state of [
    "running",
    "queued",
    "waiting-approval",
    "waiting-input",
  ] as const) {
    assert.equal(waitingFullAccessMessage(state, [full]), undefined, state);
  }
  assert.equal(waitingFullAccessMessage("interrupted", []), undefined);
  assert.equal(
    waitingFullAccessMessage("interrupted", [edit, full]),
    undefined,
  );
  assert.equal(waitingFullAccessMessage(undefined, [full]), undefined);

  assert.ok(isWaitingFullAccessRefusal(WAITING_FULL_ACCESS_REFUSAL));
  assert.ok(
    isWaitingFullAccessRefusal(`invalid: ${WAITING_FULL_ACCESS_REFUSAL}`),
  );
  assert.ok(!isWaitingFullAccessRefusal("Still disconnected."));
  assert.ok(isWaitingMessageChangedRefusal(WAITING_MESSAGE_CHANGED));
  assert.ok(!isWaitingMessageChangedRefusal(WAITING_FULL_ACCESS_REFUSAL));

  assert.equal(quoteStart("  short  "), "short");
  const long = "é".repeat(130);
  assert.equal(quoteStart(long), `${"é".repeat(120)}…`);
  assert.equal(quoteStart("x".repeat(120)), "x".repeat(120));
});

test("Continue with a waiting full-access message asks to confirm first: Cancel sends nothing, Confirm resumes with full", async () => {
  const text = `run cargo clean ${"and remove every cache folder ".repeat(6)}`;
  const script = makeClient({
    thread: makeThread({ state: "interrupted" }),
    queued: [makeMessage("m-full", text, "full")],
  });
  const view = await mountThread(script.client);
  try {
    await view.click(view.slot("interrupted-continue"));
    assert.equal(
      script.resumeCalls.length,
      0,
      "nothing reaches the engine yet",
    );
    const dialog = view.slot("full-access-dialog");
    assert.ok(dialog, "the Full access confirm opened");
    assert.equal(
      textOf(view.slot("full-access-quote", dialog)),
      `Waiting message${quoteStart(text)}`,
    );
    assert.ok(quoteStart(text).endsWith("…"));

    await view.click(view.slot("full-access-cancel"));
    assert.equal(view.slot("full-access-dialog"), undefined, "Cancel closes");
    assert.equal(script.resumeCalls.length, 0, "Cancel calls nothing");

    await view.click(view.slot("interrupted-continue"));
    await view.click(view.slot("full-access-confirm"));
    assert.deepEqual(
      script.resumeCalls,
      [{ id: "t1", full: true, messageId: "m-full" }],
      "the confirm is for the message it showed",
    );
    assert.equal(view.slot("full-access-dialog"), undefined);
  } finally {
    await view.unmount();
  }
});

test("Continue without a waiting full-access message resumes at once, without full", async () => {
  const script = makeClient({
    thread: makeThread({ state: "idle" }),
    queued: [
      makeMessage("m-edit", "say next", "edit"),
      makeMessage("m-full", "run later", "full"),
    ],
  });
  const view = await mountThread(script.client);
  try {
    await view.click(view.slot("queued-continue"));
    assert.deepEqual(script.resumeCalls, [{ id: "t1" }]);
    assert.equal(view.slot("full-access-dialog"), undefined);
  } finally {
    await view.unmount();
  }
});

test("a send behind a waiting full-access message calls nothing, shows the line under the composer and keeps the text", async () => {
  const script = makeClient({
    thread: makeThread({ state: "failed" }),
    queued: [makeMessage("m-full", "run cargo clean", "full")],
  });
  const view = await mountThread(script.client);
  try {
    await view.type("Also update the readme");
    await view.pressEnter();
    assert.equal(script.sendCalls.length, 0, "the engine is not called");
    assert.equal(textOf(view.slot("composer-error")), BLOCKED_EN);
    assert.equal(
      (view.composer() as unknown as { value: string }).value,
      "Also update the readme",
    );
    assert.equal(view.store.getSnapshot().pending.t1?.length ?? 0, 0);

    // Once the waiting message is removed from the queue, the line goes and the send goes through.
    await view.click(view.slot("queued-remove"));
    assert.equal(view.slot("composer-error"), undefined);
    await view.pressEnter();
    assert.equal(script.sendCalls.length, 1);
    assert.equal(script.sendCalls[0].text, "Also update the readme");
  } finally {
    await view.unmount();
  }
});

test("a queued message that asks for full access carries a Full access tag in the row and in the +n more list", async () => {
  const script = makeClient({
    thread: makeThread({ state: "interrupted" }),
    queued: [
      makeMessage("m1", "say one", "edit"),
      makeMessage("m2", "say two", "full"),
      makeMessage("m3", "say three", "edit"),
      makeMessage("m4", "run four", "full"),
    ],
  });
  const view = await mountThread(script.client, "tr");
  try {
    const chips = collect(view.env.rootEl).filter(
      (n) => attr(n, "data-slot") === "queued-item",
    );
    assert.equal(chips.length, 3);
    const tagged = chips.map((chip) => {
      const tag = view.slot("queued-full-access", chip);
      return tag ? textOf(tag) : "";
    });
    assert.deepEqual(tagged, ["", "Tam erişim", ""]);

    await view.click(view.slot("queued-more"));
    const rows = collect(view.env.body).filter(
      (n) => attr(n, "data-slot") === "queued-popover-item",
    );
    assert.equal(rows.length, 4);
    assert.deepEqual(
      rows.map((row) => Boolean(view.slot("queued-full-access", row))),
      [false, true, false, true],
    );
  } finally {
    await view.unmount();
  }
});

test("the engine's refusal is shown in the page's words, for a send and for a Continue, and the next Continue asks to confirm", async () => {
  // The page has not seen the waiting full-access message (another device queued it).
  const queued = [makeMessage("m-edit", "say next", "edit")];
  const script = makeClient({
    thread: makeThread({ state: "interrupted" }),
    queued,
    onSend: () => {
      throw new SessionsError("invalid", WAITING_FULL_ACCESS_REFUSAL);
    },
    onResume: (params) => {
      if (!params.full) {
        // Another device has put a full-access message first by now; the page learns it when it
        // reads the thread again.
        if (queued[0].id !== "m-full") {
          queued.unshift(makeMessage("m-full", "run cargo clean", "full"));
        }
        throw new SessionsError("invalid", WAITING_FULL_ACCESS_REFUSAL);
      }
    },
  });
  const view = await mountThread(script.client, "tr");
  const blockedTr = testT("tr")("sessions.fullAccessWaitingBlocked");
  try {
    await view.type("Bir mesaj daha");
    await view.pressEnter();
    assert.equal(script.sendCalls.length, 1);
    assert.equal(textOf(view.slot("composer-error")), blockedTr);
    assert.equal(
      (view.composer() as unknown as { value: string }).value,
      "Bir mesaj daha",
    );

    await view.click(view.slot("interrupted-continue"));
    assert.deepEqual(script.resumeCalls, [{ id: "t1" }]);
    assert.equal(
      textOf(view.slot("action-error-banner")).includes(blockedTr),
      true,
    );
    assert.ok(
      !textOf(view.slot("action-error-banner")).includes("full access"),
      "no raw English",
    );

    // The thread was read again: the next Continue asks first, about the message it now knows.
    await view.click(view.slot("interrupted-continue"));
    assert.ok(view.slot("full-access-dialog"), "the next Continue asks first");
    assert.equal(
      textOf(view.slot("full-access-quote")),
      `${testT("tr")("sessions.fullAccessWaitingMessage")}run cargo clean`,
    );
    assert.equal(script.resumeCalls.length, 1);
    await view.click(view.slot("full-access-confirm"));
    assert.deepEqual(script.resumeCalls[1], {
      id: "t1",
      full: true,
      messageId: "m-full",
    });
  } finally {
    await view.unmount();
  }
});

test("after the engine's refusal the open thread is read again, so the queue row shows the waiting message and Continue quotes it", async () => {
  // The page's queue is empty; another device queued a full-access message.
  const queued: Message[] = [];
  const script = makeClient({
    thread: makeThread({ state: "idle" }),
    queued,
    onSend: () => {
      queued.push(makeMessage("m-full", "run cargo clean", "full"));
      throw new SessionsError("invalid", WAITING_FULL_ACCESS_REFUSAL);
    },
  });
  const view = await mountThread(script.client);
  try {
    assert.equal(view.slot("queued-item"), undefined, "the page knows nothing");
    await view.type("say hi");
    await view.pressEnter();
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    assert.equal(textOf(view.slot("composer-error")), BLOCKED_EN);
    const row = view.slot("queued-item");
    assert.ok(row, "the thread was read again and the row appeared");
    assert.equal(attr(row, "data-message-id"), "m-full");
    assert.ok(view.slot("queued-full-access", row));

    await view.click(view.slot("queued-continue"));
    assert.equal(script.resumeCalls.length, 0);
    assert.equal(
      textOf(view.slot("full-access-quote")),
      "Waiting messagerun cargo clean",
    );
  } finally {
    await view.unmount();
  }
});

/** Lets the answers and reads a click started land. */
async function settle() {
  await act(async () => {
    for (let i = 0; i < 5; i++) {
      await new Promise((resolve) => setTimeout(resolve, 0));
    }
  });
}

test("when the waiting message changed before the confirm reached the engine, the dialog says so and shows the new one, whose Confirm waits a moment and is for it alone", async () => {
  const queued = [makeMessage("m-full-1", "run cargo clean", "full")];
  const script = makeClient({
    thread: makeThread({ state: "interrupted" }),
    queued,
    onResume: (params) => {
      if (params.messageId === "m-full-1") {
        // Another device removed it and queued another full-access message first.
        queued.splice(
          0,
          queued.length,
          makeMessage("m-full-2", "delete the build folder", "full"),
        );
        throw new SessionsError("invalid", WAITING_MESSAGE_CHANGED);
      }
    },
  });
  const view = await mountThread(script.client);
  try {
    await view.click(view.slot("interrupted-continue"));
    assert.equal(view.slot("full-access-changed"), undefined);
    assert.equal(
      textOf(view.slot("full-access-quote")),
      "Waiting messagerun cargo clean",
    );
    await view.click(view.slot("full-access-confirm"));
    await settle();
    assert.deepEqual(script.resumeCalls, [
      { id: "t1", full: true, messageId: "m-full-1" },
    ]);

    const dialog = view.slot("full-access-dialog");
    assert.ok(dialog, "the confirm is shown again instead of confirming");
    assert.equal(
      textOf(view.slot("full-access-changed", dialog)),
      testT("en")("sessions.fullAccessChanged"),
    );
    assert.equal(
      textOf(view.slot("full-access-quote", dialog)),
      "Waiting messagedelete the build folder",
    );
    assert.equal(
      view.slot("action-error-banner"),
      undefined,
      "the dialog says it; no line under it",
    );

    // A click right away (one aimed at the earlier message) confirms nothing.
    const confirm = () => view.slot("full-access-confirm");
    assert.equal(attr(confirm(), "data-armed"), "false");
    await view.click(confirm());
    assert.equal(script.resumeCalls.length, 1, "guarded");
    assert.ok(view.slot("full-access-dialog"), "still open");

    await act(async () => {
      await new Promise((resolve) =>
        setTimeout(resolve, APPROVAL_CLICK_GUARD_MS + 50),
      );
    });
    assert.equal(attr(confirm(), "data-armed"), "true");
    await view.click(confirm());
    await settle();
    assert.deepEqual(script.resumeCalls[1], {
      id: "t1",
      full: true,
      messageId: "m-full-2",
    });
    assert.equal(view.slot("full-access-dialog"), undefined);
  } finally {
    await view.unmount();
  }
});

test("when no full-access message waits any more after the refusal, the confirm closes and the page says the waiting message changed", async () => {
  const queued = [makeMessage("m-full", "run cargo clean", "full")];
  const script = makeClient({
    thread: makeThread({ state: "interrupted" }),
    queued,
    onResume: (params) => {
      if (params.full) {
        queued.splice(
          0,
          queued.length,
          makeMessage("m-edit", "say hi", "edit"),
        );
        throw new SessionsError("invalid", WAITING_MESSAGE_CHANGED);
      }
    },
  });
  const view = await mountThread(script.client, "tr");
  try {
    await view.click(view.slot("interrupted-continue"));
    await view.click(view.slot("full-access-confirm"));
    await settle();
    assert.equal(view.slot("full-access-dialog"), undefined);
    assert.ok(
      textOf(view.slot("action-error-banner")).includes(
        testT("tr")("sessions.engine.waitingMessageChanged"),
      ),
      "in the page's words",
    );
    assert.equal(
      attr(view.slot("queued-item"), "data-message-id"),
      "m-edit",
      "the thread was read again",
    );
  } finally {
    await view.unmount();
  }
});

test("while the confirm is open it follows the queue: another full-access message in its place is shown as changed, none closes it", async () => {
  const queued = [makeMessage("m-full-1", "run cargo clean", "full")];
  const script = makeClient({
    thread: makeThread({ state: "interrupted" }),
    queued,
  });
  const view = await mountThread(script.client);
  try {
    await view.click(view.slot("interrupted-continue"));
    assert.ok(view.slot("full-access-dialog"));

    queued.splice(
      0,
      queued.length,
      makeMessage("m-full-2", "delete the build folder", "full"),
    );
    await act(async () => {
      await view.store.openThread("t1");
    });
    assert.ok(view.slot("full-access-changed"));
    assert.equal(
      textOf(view.slot("full-access-quote")),
      "Waiting messagedelete the build folder",
    );

    queued.splice(0, queued.length);
    await act(async () => {
      await view.store.openThread("t1");
    });
    await settle();
    assert.equal(view.slot("full-access-dialog"), undefined);
    assert.equal(script.resumeCalls.length, 0, "nothing was confirmed");
  } finally {
    await view.unmount();
  }
});
