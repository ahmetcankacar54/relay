// An approval whole, in its dialog: opened from its line in the stream or by Review above the
// composer. Radix's dialog needs a document to run, so the views are imported with one present
// (the other approval tests import ThreadView statically and cannot open a dialog).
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

function makeClient(items: Item[], options: { answerFails?: boolean } = {}) {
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
          if (options.answerFails) throw new Error("offline");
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

async function mount(items: Item[], options?: { answerFails?: boolean }) {
  const { ThreadView, GUARD_MS } = await views;
  const script = makeClient(items, options);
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
    /** The approval's line in the stream. */
    trace: (id = "ap1") =>
      find(
        env.rootEl,
        (n) =>
          attr(n, "data-slot") === "approval-trace" &&
          attr(n, "data-item-id") === id,
      ),
    async unmount() {
      await act(async () => root.unmount());
      env.uninstall();
      store.dispose();
    },
  };
}

test("an approval's line opens the whole of it: every line, the buttons under its scroller, the click guard counted from opening, and answering closes it", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"], now: NOW });
  const view = await mount([makeApproval()]);
  try {
    // The approval has been on screen long enough to accept clicks.
    await act(async () => {
      t.mock.timers.tick(view.GUARD_MS + 100);
    });
    await view.click(view.slot("approval-show", view.trace()));
    const dialog = view.dialog();
    assert.ok(dialog, "the dialog opened");
    assert.equal(
      textOf(view.slot("approval-title", dialog)),
      "Change this file?",
    );
    assert.equal(textOf(view.slot("approval-tool", dialog)), "Edit");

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
    assert.equal(attr(view.trace(), "data-status"), "in-progress");
  } finally {
    await view.unmount();
  }
});

const lineCount = (root: Fake) =>
  collect(root).filter(
    (n) => n.tagName === "span" && /^\+line \d+$/.test(textOf(n)),
  ).length;

test("an answered approval opens whole from its line, nothing folded, with what was chosen and no button", async () => {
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
    const trace = view.trace()!;
    assert.equal(
      attr(view.slot("approval-result", trace), "data-decision"),
      "allow-once",
    );
    assert.equal(lineCount(trace), 0, "the stream keeps one line of it");
    await view.click(view.slot("approval-show", trace));
    const dialog = view.dialog()!;
    assert.equal(lineCount(dialog), 5, "every line of both files");
    assert.equal(textOf(view.slot("approval-title", dialog)), "Approval");
    assert.equal(textOf(view.slot("approval-result", dialog)), "Allowed once");
    assert.equal(view.slot("approval-actions", dialog), undefined);
  } finally {
    await view.unmount();
  }
});

test("two approvals wait: each is answered in one place, the first above the composer, the other from its own line before its turn comes", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"], now: NOW });
  const first = makeApproval();
  const second = makeApproval({
    id: "ap2",
    seq: 2,
    tool: "Bash",
    detail: "npm test\nTime limit: 60000 ms.",
    diffs: [],
  });
  const view = await mount([first, second]);
  const options = (root: Fake | undefined) =>
    root
      ? collect(root).filter((n) => attr(n, "data-slot") === "approval-option")
      : [];
  const stream = () => view.slot("timeline-scroller", view.env.rootEl);
  const bar = () => view.slot("approval-bar", view.env.rootEl);
  try {
    assert.deepEqual(options(stream()), [], "the stream answers nothing");
    assert.equal(textOf(view.slot("approval-counter", bar())), "1 of 2");
    // A change to a file is allowed only where all of it is on screen.
    assert.deepEqual(
      options(bar()).map((n) => attr(n, "data-choice")),
      ["deny"],
    );
    assert.equal(
      textOf(view.slot("approval-show", view.trace("ap2"))),
      "Needs approval·npm testShow",
    );

    await view.click(view.slot("approval-show", view.trace("ap2")));
    const dialog = view.dialog()!;
    assert.equal(
      textOf(view.slot("approval-title", dialog)),
      "Run this command?",
    );
    assert.equal(
      textOf(view.slot("approval-detail", dialog)),
      "npm test\nTime limit: 60000 ms.",
      "the whole text, beside the buttons",
    );
    await act(async () => {
      t.mock.timers.tick(view.GUARD_MS);
    });
    await view.click(options(dialog)[0]);
    assert.deepEqual(view.script.approvalCalls, [
      { threadId: "t1", itemId: "ap2", choice: "allow-once" },
    ]);
    await act(async () => {
      view.script.emit({
        op: "item-upsert",
        item: { ...second, status: "completed", decision: "allow-once" },
      });
    });
    // The first still waits, alone now, where it was asked.
    assert.equal(view.slot("approval-counter", bar()), undefined);
    assert.equal(
      attr(view.slot("approval-bar-card", bar()), "data-item-id"),
      "ap1",
    );
  } finally {
    await view.unmount();
  }
});

test("an answer that did not go out is said once: by the card that asked, or under the line it was given from", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"], now: NOW });
  const view = await mount(
    [
      makeApproval({ tool: "Bash", detail: "ls", diffs: [] }),
      makeApproval({
        id: "ap2",
        seq: 2,
        tool: "Bash",
        detail: "pwd",
        diffs: [],
      }),
    ],
    { answerFails: true },
  );
  const errors = () =>
    collect(view.env.body).filter(
      (n) => attr(n, "data-slot") === "approval-error",
    );
  const allow = (root: Fake) =>
    find(root, (n) => attr(n, "data-choice") === "allow-once");
  try {
    await act(async () => {
      t.mock.timers.tick(view.GUARD_MS);
    });
    const bar = view.slot("approval-bar", view.env.rootEl)!;
    await view.click(allow(bar));
    assert.equal(errors().length, 1);
    assert.ok(collect(bar).includes(errors()[0]), "in the card");

    await view.click(view.slot("approval-show", view.trace("ap2")));
    await act(async () => {
      t.mock.timers.tick(view.GUARD_MS);
    });
    await view.click(allow(view.dialog()!));
    assert.equal(view.dialog(), undefined);
    assert.equal(errors().length, 2);
    assert.ok(
      collect(view.trace("ap2")!).includes(errors()[0]),
      "under its line",
    );
  } finally {
    await view.unmount();
  }
});

test("B1c: the dialog shows the detail and every diff in one scroller, the buttons outside it, paths as the engine sent them", async () => {
  const view = await mount([
    makeApproval({
      tool: "fileChange",
      detail:
        '{\n  "file_path": "/tmp/relay/src/a.ts",\n  "replace_all": true\n}',
      diffs: [
        longDiff("/tmp/relay/src/a.ts", 2),
        longDiff("/tmp/relay/src/b.ts", 1),
        longDiff("/Users/someone/elsewhere/c.ts", 1),
      ],
    }),
  ]);
  try {
    await view.click(view.slot("approval-show", view.trace()));
    const dialog = view.dialog()!;
    const scroller = view.slot("approval-dialog-scroller", dialog)!;
    assert.match(attr(scroller, "class") ?? "", /overflow-auto/);
    assert.equal(attr(scroller, "aria-label"), "Approval fileChange");
    const detail = view.slot("approval-detail", scroller)!;
    assert.ok(detail, "the detail is inside the scroller");
    assert.doesNotMatch(attr(detail, "class") ?? "", /max-h-/);
    assert.equal(
      textOf(detail),
      '{\n  "file_path": "/tmp/relay/src/a.ts",\n  "replace_all": true\n}',
    );
    const diffs = collect(scroller).filter(
      (n) => attr(n, "data-slot") === "approval-diff",
    );
    assert.equal(diffs.length, 3, "every diff is inside the scroller");
    for (const diff of diffs) {
      const pre = find(diff, (n) => n.tagName === "pre")!;
      assert.doesNotMatch(attr(pre, "class") ?? "", /max-h-/);
      assert.match(attr(diff, "class") ?? "", /shrink-0/, "never squeezed");
    }
    // An approval's paths are the ones the engine sent, not made relative to the project.
    assert.deepEqual(
      diffs.map((diff) => textOf(view.slot("diff-path", diff))),
      [
        "/tmp/relay/src/a.ts",
        "/tmp/relay/src/b.ts",
        "/Users/someone/elsewhere/c.ts",
      ],
    );
    assert.match(textOf(diffs[0]), /\+2−0/);
    assert.match(textOf(diffs[0]), /Lines: 2 added, 0 removed/);
    const actions = view.slot("approval-actions", dialog)!;
    assert.ok(actions);
    assert.ok(
      !collect(scroller).includes(actions),
      "buttons sit under the scroller",
    );
  } finally {
    await view.unmount();
  }
});

test("B1c: every line of a 600-line diff is in the dialog, hidden characters and the no-newline line as sent, and markup stays text", async () => {
  const big = longDiff("/tmp/relay/src/big.ts", 600);
  big.patch += "\\ No newline at end of file\n";
  const hostile: FileDiff = {
    path: "/tmp/relay/src/<b>x</b>.html",
    patch: [
      "@@ -0,0 +1,2 @@",
      '+<img src=x onerror="alert(1)">',
      "+tab⇥here \\u{200B} and **bold** [link](https://example.com)",
      "",
    ].join("\n"),
    added: 2,
    removed: 0,
  };
  const view = await mount([
    makeApproval({
      tool: "Write <script>",
      detail: "<em>not markup</em>",
      diffs: [big, hostile],
    }),
  ]);
  try {
    // Untrusted text reaches the screen as text nodes only, in the stream and above the composer
    // as in the dialog.
    const noMarkup = (root: Fake, where: string) => {
      for (const tag of ["img", "script", "em", "b", "a", "strong"]) {
        assert.equal(
          collect(root).filter((n) => n.tagName === tag).length,
          0,
          `${where}: no <${tag}> element`,
        );
      }
    };
    const trace = view.trace()!;
    noMarkup(trace, "line");
    assert.match(textOf(trace), /src\/<b>x<\/b>\.html/);
    const bar = view.slot("approval-bar", view.env.rootEl)!;
    noMarkup(bar, "card");
    assert.match(textOf(bar), /Write <script>/);

    await view.click(view.slot("approval-show", trace));
    const dialog = view.dialog()!;
    noMarkup(dialog, "dialog");
    assert.equal(lineCount(dialog), 600, "nothing is shortened");
    assert.match(textOf(dialog), /\+line 600\\ No newline at end of file/);
    assert.ok(
      !collect(dialog).some(
        (n) => n.tagName === "button" && /show all lines/i.test(textOf(n)),
      ),
    );
    assert.match(textOf(dialog), /\+<img src=x onerror="alert\(1\)">/);
    assert.match(textOf(dialog), /\+tab⇥here \\u\{200B\} and \*\*bold\*\*/);
    assert.match(textOf(dialog), /<em>not markup<\/em>/);
    assert.match(textOf(dialog), /Write <script>/);
    assert.match(textOf(dialog), /src\/<b>x<\/b>\.html/);
  } finally {
    await view.unmount();
  }
});

test("an approval shows each path exactly as the engine sent it, in its card, its dialog and once answered", async (t) => {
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
    const bar = view.slot("approval-bar", view.env.rootEl)!;
    expectSent(paths(bar, "approval-summary-path"), "card");

    await view.click(view.slot("approval-review", bar));
    const dialog = view.dialog()!;
    assert.ok(dialog, "Review opens the dialog");
    expectSent(paths(dialog, "diff-path"), "dialog");
    await act(async () => {
      view.env.pressKey("Escape");
      await Promise.resolve();
    });

    // Answered: its line says the paths the short way, with them as sent in its tooltip, and
    // opens the whole of it again.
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
    const [subject] = paths(view.trace()!, "approval-subject");
    assert.match(textOf(subject), /^src\/b\/config\.ts, notes\.txt, /);
    assert.equal(attr(subject, "title"), sent.join("\n"));
    await view.click(view.slot("approval-show", view.trace()));
    expectSent(paths(view.dialog()!, "diff-path"), "answered dialog");
  } finally {
    await view.unmount();
  }
});

test("an allow the agent never got reads 'Not passed on to the agent' in its line and its dialog; a withdrawn approval still reads 'No longer needed'", async (t) => {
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
    const taken = view.slot("approval-result", view.trace())!;
    assert.equal(attr(view.trace(), "data-status"), "cancelled");
    assert.equal(attr(taken, "data-decision"), "not-passed-on");
    assert.equal(textOf(taken), "Not passed on to the agent");
    const withdrawn = view.slot("approval-result", view.trace("ap2"))!;
    assert.equal(attr(withdrawn, "data-decision"), "cancelled");
    assert.equal(textOf(withdrawn), "No longer needed");

    await view.click(view.slot("approval-show", view.trace()));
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
