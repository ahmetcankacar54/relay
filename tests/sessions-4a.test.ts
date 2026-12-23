// Stage 4a on the Sessions page: the commands a turn left running, continuing by itself when a
// usage limit renews, a removed account's limits line, and Antigravity's line that names no pool.

import assert from "node:assert/strict";
import test from "node:test";
import { act, createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import type {
  AccountInfo,
  AgentInfo,
  Item,
  Limits,
  Message,
  Op,
  Project,
  SessionsMethods,
  Thread,
} from "../shared/sessions";
import { I18nContext } from "../src/data/i18n";
import { formatClock } from "../src/lib/time";
import { createDemoClient } from "../src/sessions/client/demo";
import {
  SessionsError,
  type Batch,
  type SessionsClient,
} from "../src/sessions/client/types";
import { WAITING_FULL_ACCESS_REFUSAL } from "../src/sessions/lib/full-access";
import { accountRemoved, continueText } from "../src/sessions/lib/limits";
import { SessionsProvider, createSessionsStore } from "../src/sessions/store";
import { find, textOf, type Fake } from "./fake-dom";
import { i18nValue, testT } from "./i18n";
import { attr, importWithDocument, mountRadixDom } from "./radix-dom";

const HOUR = 3_600_000;
const DAY = 24 * HOUR;
const COMMANDS_TURN_RUNNING =
  "A turn is running in this session. Stop it to end its commands.";
// providers/codex.rs `COMMANDS_NOT_ENDED_TEXT`.
const COMMANDS_NOT_ENDED_CODEX =
  "Relay could not end the commands this session left running in Codex.";
const NOT_AT_LIMIT =
  "This session did not stop at a usage limit that says when it renews.";

function makeThread(overrides: Partial<Thread> = {}): Thread {
  const now = Date.now();
  return {
    id: "t1",
    projectId: "p1",
    agent: "codex",
    title: "Serve the docs",
    access: "edit",
    state: "idle",
    unread: false,
    pinned: false,
    archived: false,
    turn: 1,
    createdAt: now - HOUR,
    updatedAt: now - 60_000,
    ...overrides,
  };
}

function makeMessage(id: string, text: string, full = false): Message {
  return {
    id,
    threadId: "t1",
    text,
    attachments: [],
    options: { access: full ? "full" : "edit" },
    state: "queued",
    createdAt: Date.now() - 30_000,
  };
}

function makeAgent(agent: AgentInfo["agent"]): AgentInfo {
  return {
    agent,
    available: true,
    capabilities: {
      agent,
      access: [
        { mode: "read", by: "sandbox" },
        { mode: "edit", by: "sandbox" },
        { mode: "full", by: "none" },
      ],
      images: false,
      imageMaxBytes: 0,
      questions: true,
      interrupt: true,
      steer: false,
      resume: true,
      import: false,
      accounts: agent === "claude",
    },
  };
}

type Calls = {
  stopCommands: Array<SessionsMethods["thread.stopCommands"]["params"]>;
  continueAt: Array<SessionsMethods["thread.continueAt"]["params"]>;
  continueCancel: Array<SessionsMethods["thread.continueCancel"]["params"]>;
  accountsGet: number;
};

/** An engine with one thread; each new method is recorded and may refuse with `refuse`. */
function makeClient(config: {
  thread: Thread;
  queued?: Message[];
  items?: Item[];
  accounts?: AccountInfo[];
  limits?: Limits[];
  refuse?: Partial<Record<keyof SessionsMethods, string>>;
}) {
  let seq = 1;
  let thread = config.thread;
  let accounts = config.accounts ?? [];
  const listeners = new Set<(batch: Batch) => void>();
  const calls: Calls = {
    stopCommands: [],
    continueAt: [],
    continueCancel: [],
    accountsGet: 0,
  };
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
      const refusal = config.refuse?.[method];
      const answer = (value: unknown) => value as SessionsMethods[M]["result"];
      switch (method) {
        case "state.get":
          return answer({
            projects: [
              {
                id: "p1",
                path: "/Users/alice/docs",
                name: "docs",
                phone: false,
                createdAt: 0,
              } satisfies Project,
            ],
            threads: [thread],
            cursor: { epoch: "e1", seq },
          });
        case "agents.get":
          return answer({
            agents: [
              makeAgent("claude"),
              makeAgent("codex"),
              makeAgent("antigravity"),
            ],
          });
        case "accounts.get":
          calls.accountsGet += 1;
          return answer({ accounts });
        case "models.get":
          return answer({
            models: [
              {
                id: "fake-pro",
                name: "Fake Pro",
                efforts: [],
                isDefault: true,
                variants: [],
              },
            ],
          });
        case "limits.get":
          return answer({ limits: config.limits ?? [] });
        case "thread.open":
          return answer({
            thread,
            items: config.items ?? [],
            queued: config.queued ?? [],
            more: false,
            cursor: { epoch: "e1", seq },
          });
        case "thread.stopCommands":
          calls.stopCommands.push(
            params as SessionsMethods["thread.stopCommands"]["params"],
          );
          if (refusal) throw new SessionsError("invalid", refusal);
          return answer({});
        case "thread.continueAt":
          calls.continueAt.push(
            params as SessionsMethods["thread.continueAt"]["params"],
          );
          if (refusal) throw new SessionsError("invalid", refusal);
          return answer({ thread });
        case "thread.continueCancel":
          calls.continueCancel.push(
            params as SessionsMethods["thread.continueCancel"]["params"],
          );
          if (refusal) throw new SessionsError("invalid", refusal);
          return answer({ thread });
        default:
          return answer({});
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
  return {
    client,
    calls,
    /** The engine sends the thread as it is now. */
    pushThread(next: Thread) {
      thread = next;
      emit({ op: "thread-upsert", thread: next });
    },
    push(op: Op) {
      emit(op);
    },
    setAccounts(next: AccountInfo[]) {
      accounts = next;
    },
  };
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
  return {
    env,
    store,
    slot,
    click,
    async settle() {
      await act(async () => {
        await new Promise((resolve) => setTimeout(resolve, 0));
      });
    },
    async unmount() {
      await act(async () => root.unmount());
      env.uninstall();
      store.dispose();
    },
  };
}

test("a thread upsert keeps the engine's continueAt and backgroundCommands, and their absence", async () => {
  const script = makeClient({ thread: makeThread() });
  const store = createSessionsStore(script.client);
  await store.start();
  await store.openThread("t1");
  try {
    const at = Date.now() + 2 * HOUR;
    script.pushThread(
      makeThread({ backgroundCommands: 3, continueAt: at, turn: 2 }),
    );
    const listed = store.getSnapshot().threads.find((t) => t.id === "t1")!;
    const open = store.getSnapshot().openThread!.thread!;
    for (const thread of [listed, open]) {
      assert.equal(thread.backgroundCommands, 3);
      assert.equal(thread.continueAt, at);
    }
    // The next upsert leaves both out: the page holds neither any more (not a stale 3).
    script.pushThread(makeThread({ turn: 3 }));
    for (const thread of [
      store.getSnapshot().threads.find((t) => t.id === "t1")!,
      store.getSnapshot().openThread!.thread!,
    ]) {
      assert.equal("backgroundCommands" in thread, false);
      assert.equal("continueAt" in thread, false);
    }
  } finally {
    store.dispose();
  }
});

test("the header says how many commands are still running and Stop ends them; nothing while a turn runs or none are left", async () => {
  const script = makeClient({
    thread: makeThread({ backgroundCommands: 2 }),
  });
  const view = await mountThread(script.client);
  try {
    const header = view.slot("thread-header")!;
    const shown = view.slot("background-commands", header);
    assert.ok(shown, "in the thread header");
    assert.equal(attr(shown, "title"), "2 commands still running");
    assert.match(textOf(shown), /2 commands still running/);
    const stop = view.slot("background-commands-stop", shown);
    assert.equal(attr(stop, "aria-label"), "Stop the commands still running");
    await view.click(stop);
    assert.deepEqual(script.calls.stopCommands, [{ id: "t1" }]);
    // Still there until the engine says the count is 0 (the field left out).
    assert.ok(view.slot("background-commands"));
    await act(async () => script.pushThread(makeThread()));
    assert.equal(view.slot("background-commands"), undefined);

    // One: the singular.
    await act(async () =>
      script.pushThread(makeThread({ backgroundCommands: 1 })),
    );
    assert.equal(
      attr(view.slot("background-commands"), "title"),
      "1 command still running",
    );
    // A turn runs: its own Stop ends them, so the header says nothing.
    await act(async () =>
      script.pushThread(
        makeThread({ backgroundCommands: 1, state: "running" }),
      ),
    );
    assert.equal(view.slot("background-commands"), undefined);
  } finally {
    await view.unmount();
  }
});

test("a refused Stop for the commands shows the engine's sentence in the owner's language", async () => {
  const script = makeClient({
    thread: makeThread({ backgroundCommands: 2 }),
    refuse: { "thread.stopCommands": COMMANDS_TURN_RUNNING },
  });
  const view = await mountThread(script.client, "tr");
  try {
    assert.equal(
      attr(view.slot("background-commands"), "title"),
      "2 komut hâlâ çalışıyor",
    );
    await view.click(view.slot("background-commands-stop"));
    assert.match(
      textOf(view.slot("action-error-banner")),
      /Bu oturumda bir tur çalışıyor\. Komutlarını sonlandırmak için turu durdur\./,
    );
    assert.ok(view.slot("background-commands"), "the count stays");
  } finally {
    await view.unmount();
  }
});

test("a Stop for the commands that Codex could not end says so in the owner's language", async () => {
  const script = makeClient({
    thread: makeThread({ backgroundCommands: 1 }),
    refuse: { "thread.stopCommands": COMMANDS_NOT_ENDED_CODEX },
  });
  const view = await mountThread(script.client, "tr");
  try {
    await view.click(view.slot("background-commands-stop"));
    assert.match(
      textOf(view.slot("action-error-banner")),
      /Relay bu oturumun Codex’te çalışır bıraktığı komutları sonlandıramadı\./,
    );
    assert.ok(view.slot("background-commands"), "the count stays");
  } finally {
    await view.unmount();
  }
});

function limitThread(overrides: Partial<Thread> = {}): Thread {
  return makeThread({
    state: "failed",
    error: {
      class: "usage-limit",
      text: "Usage limit reached",
      resetsAt: Date.now() + 2 * HOUR,
    },
    ...overrides,
  });
}

const lastMessage: Item = {
  id: "u1",
  threadId: "t1",
  seq: 1,
  turn: 1,
  status: "completed",
  type: "user-message",
  text: "Rebuild the docs",
  attachments: [],
  clientMsgId: "m-1",
  createdAt: 0,
  updatedAt: 0,
};

test("a usage limit that says when it renews offers to continue then; once scheduled the time shows with Cancel", async (t) => {
  // A morning, so the renewal two hours on is the same day ("Continues at …" rather than
  // tomorrow's "Continues Friday at …"), whatever the time the tests run.
  t.mock.timers.enable({
    apis: ["Date"],
    now: new Date(2026, 11, 10, 9, 30).getTime(),
  });
  const failed = limitThread();
  const renews = failed.error!.resetsAt!;
  const script = makeClient({ thread: failed, items: [lastMessage] });
  const view = await mountThread(script.client);
  try {
    const banner = view.slot("failure-banner")!;
    assert.match(
      textOf(banner),
      new RegExp(
        `Usage limit reached\\. · Renews at ${formatClock(renews, "en")}`,
      ),
    );
    const offer = view.slot("continue-at-button", banner);
    assert.equal(textOf(offer), "Continue when it renews");
    await view.click(offer);
    assert.deepEqual(script.calls.continueAt, [{ id: "t1" }]);

    // The engine sends the thread with the time it continues at: the page follows it.
    await act(async () => script.pushThread({ ...failed, continueAt: renews }));
    const scheduled = view.slot("continue-at")!;
    assert.ok(scheduled);
    assert.match(
      textOf(scheduled),
      new RegExp(`Continues at ${formatClock(renews, "en")}`),
    );
    assert.equal(view.slot("continue-at-button"), undefined);
    await view.click(view.slot("continue-at-cancel", scheduled));
    assert.deepEqual(script.calls.continueCancel, [{ id: "t1" }]);

    // Taken away (Cancel here, or a message, Stop or a turn in the engine): the offer is back.
    await act(async () => script.pushThread(failed));
    assert.equal(view.slot("continue-at"), undefined);
    assert.ok(view.slot("continue-at-button"));

    // A renewal that has passed: no offer, and no renewal said.
    await act(async () =>
      script.pushThread(
        limitThread({
          error: {
            class: "usage-limit",
            text: "Usage limit reached",
            resetsAt: Date.now() - 60_000,
          },
        }),
      ),
    );
    assert.equal(view.slot("continue-at-button"), undefined);
    assert.equal(
      textOf(view.slot("failure-banner")).trim(),
      "Usage limit reached.",
    );
  } finally {
    await view.unmount();
  }
});

test("continuing at the renewal with a waiting full-access message asks for the same confirmation first", async () => {
  const script = makeClient({
    thread: limitThread(),
    queued: [makeMessage("m-full", "run cargo clean", true)],
  });
  const view = await mountThread(script.client);
  try {
    await view.click(view.slot("continue-at-button"));
    assert.equal(script.calls.continueAt.length, 0, "nothing sent yet");
    assert.ok(view.slot("full-access-dialog"), "the Full access confirm");
    await view.click(view.slot("full-access-cancel"));
    assert.equal(script.calls.continueAt.length, 0, "Cancel sends nothing");

    await view.click(view.slot("continue-at-button"));
    await view.click(view.slot("full-access-confirm"));
    assert.deepEqual(script.calls.continueAt, [
      { id: "t1", full: true, messageId: "m-full" },
    ]);
    assert.equal(view.slot("full-access-dialog"), undefined);
  } finally {
    await view.unmount();
  }
});

test("a refused continuation shows the engine's sentence in the owner's language", async () => {
  const script = makeClient({
    thread: limitThread(),
    refuse: { "thread.continueAt": NOT_AT_LIMIT },
  });
  const view = await mountThread(script.client, "tr");
  try {
    assert.equal(
      textOf(view.slot("continue-at-button")),
      "Yenilenince devam et",
    );
    await view.click(view.slot("continue-at-button"));
    assert.match(
      textOf(view.slot("action-error-banner")),
      /Bu oturum, ne zaman yenileneceğini söyleyen bir limitte durmadı\./,
    );
  } finally {
    await view.unmount();
  }
});

test("a continuation says the time today, and the day beyond it as the renewal does", () => {
  const en = testT("en");
  const tr = testT("tr");
  const now = new Date(2026, 11, 10, 9, 30).getTime();
  const today = new Date(2026, 11, 10, 14, 0).getTime();
  assert.equal(continueText(today, now, "en", en), "Continues at 14:00");
  assert.equal(continueText(today, now, "tr", tr), "14:00’te devam edecek");
  // Tomorrow, within the week: the weekday.
  const tomorrow = new Date(2026, 11, 11, 9, 0).getTime();
  assert.equal(
    continueText(tomorrow, now, "en", en),
    "Continues Friday at 09:00",
  );
  assert.equal(
    continueText(tomorrow, now, "tr", tr),
    "Cuma 09:00’da devam edecek",
  );
  // A week away (today's weekday again): the date, so it does not read as today.
  const nextWeek = new Date(2026, 11, 17, 9, 0).getTime();
  assert.match(
    continueText(nextWeek, now, "en", en)!,
    /^Continues (December 17|17 December) at 09:00$/,
  );
  // Already past: the engine continues it now; the time as today's.
  assert.equal(
    continueText(now - DAY, now, "en", en),
    `Continues at ${formatClock(now - DAY, "en")}`,
  );
});

test("a thread whose account was removed from Relay says so in the composer's limits line", async () => {
  const thread = makeThread({
    agent: "claude",
    accountId: "acc-gone",
    accountName: "Work",
  });
  const work: AccountInfo[] = [{ id: "acc-gone", name: "Work" }];
  assert.equal(
    accountRemoved(
      { status: "ready", accounts: [], missing: ["acc-gone"] },
      thread,
    ),
    true,
  );
  // A list that lacks it may be older than the account: a read after it was named says so.
  assert.equal(
    accountRemoved({ status: "ready", accounts: [] }, thread),
    false,
  );
  assert.equal(
    accountRemoved({ status: "ready", accounts: work }, thread),
    false,
  );
  // Not while the accounts are unread, being read or could not be read; never for a CLI agent.
  assert.equal(accountRemoved(undefined, thread), false);
  assert.equal(
    accountRemoved({ status: "loading", accounts: [] }, thread),
    false,
  );
  assert.equal(
    accountRemoved({ status: "error", accounts: [] }, thread),
    false,
  );
  assert.equal(
    accountRemoved({ status: "ready", accounts: [] }, makeThread()),
    false,
  );

  const script = makeClient({
    thread,
    accounts: [{ id: "acc-home", name: "Home" }],
  });
  const view = await mountThread(script.client, "tr");
  try {
    await view.settle();
    const line = view.slot("composer-limit-line")!;
    assert.equal(attr(line, "data-tone"), "removed");
    assert.equal(textOf(line), "Bu hesap Relay’den kaldırıldı.");
  } finally {
    await view.unmount();
  }
});

test("an account's limits entry going away reads the accounts again, so its thread's line says the account was removed", async () => {
  const thread = makeThread({
    agent: "claude",
    accountId: "acc-work",
    accountName: "Work",
  });
  const entry: Limits = {
    agent: "claude",
    source: "account",
    accountId: "acc-work",
    name: "Work",
    signedIn: true,
    windows: [{ id: "five-hour", label: "5-hour", usedPercent: 20 }],
    stale: false,
  };
  const script = makeClient({
    thread,
    accounts: [{ id: "acc-work", name: "Work" }],
    limits: [entry],
  });
  const view = await mountThread(script.client);
  try {
    await view.settle();
    assert.equal(view.slot("composer-limit-line"), undefined);
    const reads = script.calls.accountsGet;
    assert.ok(reads >= 1);

    script.setAccounts([]);
    await act(async () => {
      script.push({
        op: "limits-changed",
        limits: { ...entry, windows: [] },
        removed: true,
      });
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    await view.settle();
    assert.equal(script.calls.accountsGet, reads + 1, "read once more");
    assert.equal(
      textOf(view.slot("composer-limit-line")),
      "This account was removed from Relay.",
    );
  } finally {
    await view.unmount();
  }
});

test("an account opened after the accounts were read is read again, and its thread's chip shows its limits, not that it was removed", async () => {
  const entry = (accountId: string, usedPercent: number): Limits => ({
    agent: "claude",
    source: "account",
    accountId,
    name: accountId,
    signedIn: true,
    windows: [{ id: "five-hour", label: "5-hour", usedPercent }],
    stale: false,
  });
  const thread = makeThread({ agent: "claude", accountId: "acc-a" });
  const script = makeClient({
    thread,
    accounts: [{ id: "acc-a", name: "A" }],
    limits: [entry("acc-a", 20)],
  });
  const view = await mountThread(script.client);
  const seen: string[] = [];
  const watch = view.store.subscribe(() => {
    const { accounts, threads } = view.store.getSnapshot();
    if (accountRemoved(accounts.claude, threads[0]!)) seen.push("removed");
  });
  try {
    await view.settle();
    const reads = script.calls.accountsGet;
    assert.ok(reads >= 1);

    // The owner opens account C: its thread and its limits arrive, and the list held lacks it.
    script.setAccounts([
      { id: "acc-a", name: "A" },
      { id: "acc-c", name: "C" },
    ]);
    await act(async () => {
      script.pushThread({ ...thread, accountId: "acc-c", accountName: "C" });
      script.push({ op: "limits-changed", limits: entry("acc-c", 86) });
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    await view.settle();
    assert.ok(script.calls.accountsGet > reads, "read again");
    assert.equal(textOf(view.slot("account-chip")), "acc-c 86%");
    assert.equal(view.slot("composer-limit-line"), undefined);
    assert.deepEqual(seen, [], "never called removed");

    // Closed again: the entry goes, the fresh read lacks it, and the line says so. More of its
    // thread's operations read nothing more.
    script.setAccounts([{ id: "acc-a", name: "A" }]);
    await act(async () => {
      script.push({
        op: "limits-changed",
        limits: { ...entry("acc-c", 86), windows: [] },
        removed: true,
      });
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    await view.settle();
    assert.equal(
      textOf(view.slot("composer-limit-line")),
      "This account was removed from Relay.",
    );
    const after = script.calls.accountsGet;
    await act(async () => {
      script.pushThread({ ...thread, accountId: "acc-c", updatedAt: 5 });
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    await view.settle();
    assert.equal(script.calls.accountsGet, after);
  } finally {
    watch();
    await view.unmount();
  }
});

test("Antigravity: neither the composer line nor the chip names a pool it cannot map; its menu says that it is not known", async () => {
  const { ComposerLimitLine } =
    await import("../src/sessions/view/ComposerLimitLine");
  const now = Date.now();
  const render = (entry: Limits) =>
    renderToStaticMarkup(
      createElement(
        I18nContext.Provider,
        { value: i18nValue("en") },
        createElement(ComposerLimitLine, { entry, now }),
      ),
    );
  const antigravity = (pro: number): Limits => ({
    agent: "antigravity",
    source: "cli",
    signedIn: true,
    windows: [
      {
        id: "gemini-pro",
        label: "Gemini Pro",
        usedPercent: pro,
        resetsAt: now + 9 * HOUR,
      },
      {
        id: "gemini-flash",
        label: "Gemini Flash",
        usedPercent: 15,
        resetsAt: now + 9 * HOUR,
      },
    ],
    stale: false,
  });

  // A pool that is used up may not be the session's: no line. The menu, which lists the pools,
  // says that it is not known which one is.
  assert.equal(render(antigravity(100)), "");
  assert.equal(render(antigravity(40)), "");
  const { LimitsBlock } = await import("../src/sessions/view/LimitsBlock");
  const menu = (entry: Limits) =>
    renderToStaticMarkup(
      createElement(
        I18nContext.Provider,
        { value: i18nValue("en") },
        createElement(LimitsBlock, {
          slot: { agent: entry.agent, entry },
          now,
        }),
      ),
    );
  assert.match(
    menu(antigravity(100)),
    /data-slot="limits-block-pools"[^>]*>Which of these a session uses is not known\.</,
  );
  // With one pool there is nothing to tell apart.
  const single = antigravity(100);
  single.windows.pop();
  assert.doesNotMatch(menu(single), /limits-block-pools/);
  assert.match(render(single), />Gemini Pro: Full · Renews at \d{2}:\d{2}</);
  // The last message hit a limit: said as for every agent (it names no pool).
  const hit = render({
    ...antigravity(40),
    hit: { at: now - 60_000, resetsAt: now + HOUR },
  });
  assert.match(hit, /data-tone="hit"/);
  assert.match(hit, /The last message hit a limit/);
  // Codex says its period.
  const codex = render({
    agent: "codex",
    source: "cli",
    signedIn: true,
    windows: [{ id: "weekly", label: "weekly", usedPercent: 100 }],
    stale: false,
  });
  assert.match(codex, /Weekly period: Full/);
  assert.doesNotMatch(menu({ ...single, agent: "codex" }), /not known/);
});

test("the demo engine schedules, cancels and refuses continuations, and ends commands left running, as the engine does", async () => {
  const demo = createDemoClient({ stepMs: 1 });
  try {
    // A failed usage-limit thread of the seed, with its message to send again.
    const failed = await demo.call("thread.open", { id: "demo-thread-failed" });
    const renews = failed.thread.error!.resetsAt!;
    const { thread: scheduled } = await demo.call("thread.continueAt", {
      id: "demo-thread-failed",
    });
    assert.equal(scheduled.continueAt, renews);
    const { thread: cancelled } = await demo.call("thread.continueCancel", {
      id: "demo-thread-failed",
    });
    assert.equal("continueAt" in cancelled, false);

    // A thread that did not stop at such a limit is refused.
    await assert.rejects(
      demo.call("thread.continueAt", { id: "demo-thread-unread" }),
      (error: Error) => error.message === NOT_AT_LIMIT,
    );

    // Commands left running end; refused while a turn runs.
    const before = await demo.call("thread.open", { id: "demo-thread-unread" });
    assert.equal(before.thread.backgroundCommands, 2);
    await demo.call("thread.stopCommands", { id: "demo-thread-unread" });
    const after = await demo.call("thread.open", { id: "demo-thread-unread" });
    assert.equal("backgroundCommands" in after.thread, false);
    await assert.rejects(
      demo.call("thread.stopCommands", { id: "demo-thread-running" }),
      (error: Error) => error.message === COMMANDS_TURN_RUNNING,
    );

    // A waiting full-access message must be confirmed for the continuation too.
    const { thread } = await demo.call("thread.create", {
      projectId: failed.thread.projectId,
      agent: "codex",
      access: "edit",
    });
    await demo.call("thread.send", {
      id: thread.id,
      clientMsgId: "m-limit",
      text: "pause 50\nfail usage-limit",
    });
    // Queued behind the turn that hits the limit; a failed turn starts nothing after it.
    await demo.call("thread.send", {
      id: thread.id,
      clientMsgId: "m-full",
      text: "say hi",
      options: { access: "full" },
    });
    for (let i = 0; i < 100; i++) {
      const open = await demo.call("thread.open", { id: thread.id });
      if (open.thread.state === "failed") break;
      await new Promise((resolve) => setTimeout(resolve, 5));
    }
    await assert.rejects(
      demo.call("thread.continueAt", { id: thread.id }),
      (error: Error) => error.message === WAITING_FULL_ACCESS_REFUSAL,
    );
    const confirmed = await demo.call("thread.continueAt", {
      id: thread.id,
      full: true,
      messageId: "m-full",
    });
    assert.ok(confirmed.thread.continueAt !== undefined);
    // Stop takes it away.
    await demo.call("thread.stop", { id: thread.id });
    const stopped = await demo.call("thread.open", { id: thread.id });
    assert.equal("continueAt" in stopped.thread, false);
  } finally {
    demo.shutdown();
  }
});
