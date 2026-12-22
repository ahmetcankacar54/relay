// B1c: the larger dialog of an approval and the folding of an answered card's diffs. These need
// Radix's dialog and collapsible to run, so the views are imported with a document present (the
// other approval tests import ThreadView statically and cannot open a dialog).
import assert from "node:assert/strict";
import test from "node:test";
import { act, createElement } from "react";
import type {
  AgentInfo,
  FileDiff,
  Item,
  Op,
  Project,
  SessionsMethods,
  Thread,
} from "../shared/sessions";
import { I18nContext } from "../src/data/i18n";
import type { Batch, SessionsClient } from "../src/sessions/client/types";
import { SessionsProvider, createSessionsStore } from "../src/sessions/store";
import { find, textOf, type Fake } from "./fake-dom";
import { i18nValue } from "./i18n";
import { attr, collect, importWithDocument, mountRadixDom } from "./radix-dom";

const NOW = Date.parse("2026-12-08T17:00:00Z");

const views = importWithDocument(async () => ({
  ThreadView: (await import("../src/sessions/view/ThreadView")).ThreadView,
  GUARD_MS: (await import("../src/sessions/view/ApprovalCard"))
    .APPROVAL_CLICK_GUARD_MS,
}));

const PROJECT: Project = {
  id: "p1",
  path: "/tmp/relay",
  name: "relay",
  phone: false,
  createdAt: NOW - 86_400_000,
};

const THREAD: Thread = {
  id: "t1",
  projectId: "p1",
  agent: "claude",
  title: "Edit retry",
  access: "ask",
  state: "waiting-approval",
  unread: false,
  pinned: false,
  archived: false,
  turn: 1,
  createdAt: NOW - 3_600_000,
  updatedAt: NOW - 60_000,
};

function longDiff(path: string, count: number): FileDiff {
  const body = Array.from({ length: count }, (_, i) => `+line ${i + 1}`);
  return {
    path,
    patch: `${[`--- a/${path}`, `+++ b/${path}`, `@@ -0,0 +1,${count} @@`, ...body].join("\n")}\n`,
    added: count,
    removed: 0,
  };
}

function makeApproval(
  overrides: Partial<Extract<Item, { type: "approval" }>> = {},
): Extract<Item, { type: "approval" }> {
  return {
    id: "ap1",
    threadId: "t1",
    seq: 1,
    turn: 1,
    status: "in-progress",
    type: "approval",
    tool: "Edit",
    detail: '{\n  "file_path": "/tmp/relay/src/retry.ts"\n}',
    diffs: [longDiff("/tmp/relay/src/retry.ts", 120)],
    options: [
      { id: "allow-once", choice: "allow-once" },
      { id: "deny", choice: "deny" },
    ],
    createdAt: NOW,
    updatedAt: NOW,
    ...overrides,
  };
}

function makeAgent(): AgentInfo {
  return {
    agent: "claude",
    available: true,
    capabilities: {
      agent: "claude",
      access: [{ mode: "ask", by: "prompts" }],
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

function makeClient(items: Item[]) {
  const approvalCalls: Array<SessionsMethods["approval.answer"]["params"]> = [];
  const listeners = new Set<(batch: Batch) => void>();
  let seq = 1;
  const client: SessionsClient = {
    async call<M extends keyof SessionsMethods>(
      method: M,
      params: SessionsMethods[M]["params"],
    ): Promise<SessionsMethods[M]["result"]> {
      switch (method) {
        case "state.get":
          return {
            projects: [PROJECT],
            threads: [THREAD],
            cursor: { epoch: "e1", seq },
          } as SessionsMethods[M]["result"];
        case "agents.get":
          return { agents: [makeAgent()] } as SessionsMethods[M]["result"];
        case "models.get":
          return { models: [] } as SessionsMethods[M]["result"];
        case "thread.open":
          return {
            thread: THREAD,
            items,
            queued: [],
            more: false,
            cursor: { epoch: "e1", seq },
          } as SessionsMethods[M]["result"];
        case "approval.answer":
          approvalCalls.push(
            params as SessionsMethods["approval.answer"]["params"],
          );
          return {} as SessionsMethods[M]["result"];
        default:
          return {} as SessionsMethods[M]["result"];
      }
    },
    addAttachment: () => Promise.reject(new Error("No images in this test.")),
    // A home folder, so a path written with `~` (anywhere it may be) would show.
    homeDir: "/Users/someone",
    subscribe(listener) {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
  };
  const emit = (op: Op) => {
    seq += 1;
    for (const listener of [...listeners]) {
      listener([{ epoch: "e1", seq, prev: seq - 1, ...op }]);
    }
  };
  return { client, approvalCalls, emit };
}

async function mount(items: Item[]) {
  const { ThreadView, GUARD_MS } = await views;
  const script = makeClient(items);
  const store = createSessionsStore(script.client);
  await store.start();
  await store.openThread("t1");
  const env = mountRadixDom();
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
  const slot = (name: string, within: Fake = env.body) =>
    find(within, (n) => attr(n, "data-slot") === name);
  const click = async (node: Fake | undefined) => {
    assert.ok(node, "element to click is on screen");
    await act(async () => {
      env.dispatch(node, "click", { detail: 1 });
      await Promise.resolve();
    });
  };
  return {
    env,
    script,
    slot,
    click,
    GUARD_MS,
    dialog: () => slot("approval-dialog"),
    card: () => slot("approval-card", env.rootEl),
    async unmount() {
      await act(async () => root.unmount());
      env.uninstall();
      store.dispose();
    },
  };
}

test("Open larger shows the same approval in a dialog: every line, the buttons under its scroller, the click guard counted from opening, and answering closes it", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"], now: NOW });
  const view = await mount([makeApproval()]);
  try {
    // The card has been on screen long enough to accept clicks.
    await act(async () => {
      t.mock.timers.tick(view.GUARD_MS + 100);
    });
    await view.click(view.slot("approval-open-larger", view.card()));
    const dialog = view.dialog();
    assert.ok(dialog, "the dialog opened");
    assert.equal(
      attr(view.slot("approval-open-larger", view.card()), "aria-label"),
      "Open larger",
    );

    const scroller = view.slot("approval-dialog-scroller", dialog)!;
    assert.ok(scroller);
    // A flat object of one short text reads as a labelled line, every character of it.
    const detail = view.slot("approval-detail", scroller)!;
    assert.equal(attr(detail, "data-shape"), "fields");
    assert.equal(textOf(detail), "file_path:/tmp/relay/src/retry.ts");
    const lines = collect(scroller).filter(
      (n) => n.tagName === "span" && /^\+line \d+$/.test(textOf(n)),
    );
    assert.equal(lines.length, 120);
    const actions = view.slot("approval-actions", dialog)!;
    assert.ok(actions);
    assert.ok(
      !collect(scroller).includes(actions),
      "the buttons are not in the scroller",
    );

    // Right after opening, the dialog's buttons ignore clicks.
    const allow = () =>
      find(
        view.dialog()!,
        (n) =>
          attr(n, "data-slot") === "approval-option" &&
          attr(n, "data-choice") === "allow-once",
      );
    assert.equal(attr(allow(), "data-armed"), "false");
    await view.click(allow());
    assert.equal(view.script.approvalCalls.length, 0, "guarded");
    assert.ok(view.dialog(), "still open");

    await act(async () => {
      t.mock.timers.tick(view.GUARD_MS);
    });
    assert.equal(attr(allow(), "data-armed"), "true");
    await view.click(allow());
    assert.deepEqual(view.script.approvalCalls, [
      { threadId: "t1", itemId: "ap1", choice: "allow-once" },
    ]);
    assert.equal(view.dialog(), undefined, "answering closes the dialog");
  } finally {
    await view.unmount();
  }
});

test("Esc closes the dialog without answering, and Review in the bar opens it", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"], now: NOW });
  const view = await mount([makeApproval()]);
  try {
    const bar = view.slot("approval-bar", view.env.rootEl)!;
    await view.click(view.slot("approval-review", bar));
    assert.ok(view.dialog(), "Review opens the dialog");
    await act(async () => {
      view.env.pressKey("Escape");
      await Promise.resolve();
    });
    assert.equal(view.dialog(), undefined, "Esc closes it");
    assert.equal(view.script.approvalCalls.length, 0, "nothing was answered");
    assert.equal(attr(view.card(), "data-status"), "in-progress");
  } finally {
    await view.unmount();
  }
});

test("an answered card's diffs are folded to their header lines and open again", async () => {
  const view = await mount([
    makeApproval({
      status: "completed",
      decision: "allow-once",
      diffs: [
        longDiff("/tmp/relay/src/a.ts", 3),
        longDiff("/tmp/relay/src/b.ts", 2),
      ],
    }),
  ]);
  try {
    const card = view.card()!;
    assert.equal(
      attr(view.slot("approval-result", card), "data-decision"),
      "allow-once",
    );
    const toggles = collect(card).filter(
      (n) => attr(n, "data-slot") === "diff-toggle",
    );
    assert.equal(toggles.length, 2);
    const lineCount = () =>
      collect(view.card()!).filter(
        (n) => n.tagName === "span" && /^\+line \d+$/.test(textOf(n)),
      ).length;
    assert.equal(lineCount(), 0, "folded to the header lines");
    assert.equal(attr(toggles[0], "aria-expanded"), "false");

    await view.click(toggles[0]);
    assert.equal(lineCount(), 3, "the first diff opened again");
    assert.equal(attr(toggles[0], "aria-expanded"), "true");
  } finally {
    await view.unmount();
  }
});

test("an approval shows each path exactly as the engine sent it, in its card, its bar, its dialog and once answered", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"], now: NOW });
  const sent = [
    // `..` is not collapsed (a symlink can change what it reaches), nor made relative.
    "src/a/../b/config.ts",
    // Spaces before and after are part of the path.
    "  /tmp/relay/notes.txt ",
    // A hidden character the engine wrote out stays as written.
    "/tmp/relay/tab\\u{9}name.ts",
    // Inside the home folder and very long: no `~`, no cut.
    `/Users/someone/${"deep-folder/".repeat(20)}file.ts`,
  ];
  const diffs = sent.map((path) => longDiff(path, 1));
  const view = await mount([makeApproval({ diffs })]);
  const paths = (root: Fake, slot: string) =>
    collect(root).filter((n) => attr(n, "data-slot") === slot);
  const expectSent = (nodes: Fake[], where: string) => {
    assert.deepEqual(
      nodes.map((n) => textOf(n)),
      sent,
      `${where}: the text is the path as sent`,
    );
    assert.deepEqual(
      nodes.map((n) => attr(n, "title")),
      sent,
      `${where}: the tooltip is the path as sent`,
    );
    for (const node of nodes) {
      const cls = attr(node, "class") ?? "";
      assert.doesNotMatch(cls, /\btruncate\b/, `${where}: never cut`);
      assert.match(cls, /whitespace-pre-wrap/, `${where}: spaces kept`);
      assert.match(cls, /overflow-wrap:anywhere/, `${where}: a long one wraps`);
    }
  };
  try {
    expectSent(paths(view.card()!, "diff-path"), "card");
    const bar = view.slot("approval-bar", view.env.rootEl)!;
    expectSent(paths(bar, "approval-summary-path"), "bar");

    await view.click(view.slot("approval-review", bar));
    const dialog = view.dialog()!;
    assert.ok(dialog, "Review opens the dialog");
    expectSent(paths(dialog, "diff-path"), "dialog");
    await act(async () => {
      view.env.pressKey("Escape");
      await Promise.resolve();
    });

    // Answered, each diff folds to its header line: the path in it is still as sent.
    await act(async () => {
      view.script.emit({
        op: "item-upsert",
        item: makeApproval({
          diffs,
          status: "completed",
          decision: "allow-once",
        }),
      });
    });
    assert.equal(paths(view.card()!, "diff-toggle").length, sent.length);
    expectSent(paths(view.card()!, "diff-path"), "answered card");
  } finally {
    await view.unmount();
  }
});

test("an allow the agent never got reads 'Not passed on to the agent' in the card and its dialog; a withdrawn approval still reads 'No longer needed'", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"], now: NOW });
  const waiting = makeApproval();
  const other = makeApproval({ id: "ap2", seq: 2, diffs: [] });
  const view = await mount([waiting, other]);
  try {
    // As the engine does: the answer is saved, then taken back when the CLI never got it.
    await act(async () => {
      view.script.emit({
        op: "item-upsert",
        item: { ...waiting, status: "completed", decision: "allow-once" },
      });
      view.script.emit({
        op: "item-upsert",
        item: { ...waiting, status: "cancelled" },
      });
      view.script.emit({
        op: "item-upsert",
        item: { ...other, status: "cancelled" },
      });
    });
    const card = (id: string) =>
      find(
        view.env.rootEl,
        (n) =>
          attr(n, "data-slot") === "approval-card" &&
          attr(n, "data-item-id") === id,
      )!;
    const taken = view.slot("approval-result", card("ap1"))!;
    assert.equal(attr(card("ap1"), "data-status"), "cancelled");
    assert.equal(attr(taken, "data-decision"), "not-passed-on");
    assert.equal(textOf(taken), "Not passed on to the agent");
    const withdrawn = view.slot("approval-result", card("ap2"))!;
    assert.equal(attr(withdrawn, "data-decision"), "cancelled");
    assert.equal(textOf(withdrawn), "No longer needed");

    await view.click(view.slot("approval-open-larger", card("ap1")));
    const inDialog = view.slot("approval-result", view.dialog())!;
    assert.equal(attr(inDialog, "data-decision"), "not-passed-on");
    assert.equal(textOf(inDialog), "Not passed on to the agent");
    assert.equal(
      view.slot("approval-actions", view.dialog()),
      undefined,
      "nothing to answer",
    );
  } finally {
    await view.unmount();
  }
});
