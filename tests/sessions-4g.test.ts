// Stage 4g on the Sessions page: undoing turns in a working copy. The reverse patch of a turn in a
// project's own folder, the engine's sentences T1–T9, the demo engine's restore points, "Undo from
// here…" and its dialog, the notice after a restore and its Undo, and what a device sees.

import assert from "node:assert/strict";
import test from "node:test";
import { act, createElement } from "react";
import type {
  FileDiff,
  Item,
  RestorePreview,
  SessionsMethods,
  Thread,
} from "../shared/sessions";
import { tFor } from "../shared/i18n/translate";
import "../shared/i18n/catalogs/all";
import { en as EN } from "../shared/i18n/catalogs/en";
import { I18nContext } from "../src/data/i18n";
import { createDemoClient } from "../src/sessions/client/demo";
import type { DemoState } from "../src/sessions/client/demo-engine";
import type { DemoRecords } from "../src/sessions/client/demo-records";
import { createDemoRestore } from "../src/sessions/client/demo-restore";
import { DEMO_WORKTREE_THREAD } from "../src/sessions/client/demo-worktree";
import {
  SessionsError,
  type SessionsClient,
} from "../src/sessions/client/types";
import { engineText } from "../src/sessions/lib/engine-text";
import { PROJECT_DEFAULTS_STORAGE_KEY } from "../src/sessions/lib/pickers";
import {
  RESTORE_SENTENCES,
  canUndoFromHere,
} from "../src/sessions/lib/restore";
import {
  patchPath,
  reverseFilePatch,
  reversePatch,
  reverseTurn,
  turnEdits,
} from "../src/sessions/lib/reverse-patch";
import {
  groupTimelineItems,
  reversibleTurnEnds,
} from "../src/sessions/lib/timeline";
import { WORKTREE_SENTENCES } from "../src/sessions/lib/worktree";
import { textOf, type Fake } from "./fake-dom";
import { i18nValue } from "./i18n";
import {
  attr,
  collect,
  importWithDocument,
  makeStorage,
  mountRadixDom,
} from "./radix-dom";

const en = tFor("en");
const tr = tFor("tr");

// ---------------------------------------------------------------- the reverse patch

test("reverse patch: a new file becomes a deleted one, and a deleted file comes back", () => {
  assert.equal(
    reverseFilePatch({
      path: "notes/new.txt",
      patch:
        "--- /dev/null\n+++ b/notes/new.txt\n@@ -0,0 +1,2 @@\n+first\n+second\n",
    }),
    "--- a/notes/new.txt\n+++ /dev/null\n@@ -1,2 +0,0 @@\n-first\n-second\n",
  );
  assert.equal(
    reverseFilePatch({
      path: "old.txt",
      patch: "--- a/old.txt\n+++ /dev/null\n@@ -1 +0,0 @@\n-gone\n",
    }),
    "--- /dev/null\n+++ b/old.txt\n@@ -0,0 +1 @@\n+gone\n",
  );
});

test("reverse patch: several hunks keep their context, their ranges and sections swap, and each run's lines swap", () => {
  const patch = [
    "--- a/src/a.ts",
    "+++ b/src/a.ts",
    "@@ -1,3 +1,4 @@",
    " a",
    "-b",
    "+B",
    "+B2",
    " c",
    "@@ -10 +11 @@ function x()",
    "-y",
    "+Y",
    "",
  ].join("\n");
  assert.equal(
    reverseFilePatch({ path: "src/a.ts", patch }),
    [
      "--- a/src/a.ts",
      "+++ b/src/a.ts",
      "@@ -1,4 +1,3 @@",
      " a",
      "-B",
      "-B2",
      "+b",
      " c",
      "@@ -11 +10 @@ function x()",
      "-Y",
      "+y",
      "",
    ].join("\n"),
  );
  // A removed line that looks like a header ("-- x") stays a line of its hunk.
  assert.equal(
    reverseFilePatch({
      path: "f",
      patch: "--- a/f\n+++ b/f\n@@ -1,2 +1,1 @@\n--- x\n keep\n",
    }),
    "--- a/f\n+++ b/f\n@@ -1,1 +1,2 @@\n+-- x\n keep\n",
  );
});

test("reverse patch: '\\ No newline at end of file' stays with its line", () => {
  const reversed = reverseFilePatch({
    path: "f.txt",
    patch: [
      "--- a/f.txt",
      "+++ b/f.txt",
      "@@ -1,2 +1,2 @@",
      " one",
      "-two",
      "+two",
      "\\ No newline at end of file",
      "",
    ].join("\n"),
  });
  assert.equal(
    reversed,
    [
      "--- a/f.txt",
      "+++ b/f.txt",
      "@@ -1,2 +1,2 @@",
      " one",
      "-two",
      "\\ No newline at end of file",
      "+two",
      "",
    ].join("\n"),
  );
});

test("reverse patch: headers are built from the edit's path when a patch has none, and an absolute path inside the project reads relative", () => {
  assert.equal(
    reverseFilePatch(
      {
        path: "/Users/demo/projects/relay/src/lib.rs",
        patch: "@@ -1,2 +1,2 @@\n fn main() {\n-    old();\n+    new();\n",
      },
      "/Users/demo/projects/relay",
    ),
    "--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1,2 +1,2 @@\n fn main() {\n-    new();\n+    old();\n",
  );
  // Headers with the absolute path behind a/ and b/ (as Claude's edits carry it).
  assert.equal(
    reverseFilePatch(
      {
        path: "/Users/demo/projects/relay/x.ts",
        patch:
          "--- a//Users/demo/projects/relay/x.ts\n+++ b//Users/demo/projects/relay/x.ts\n@@ -1 +1 @@\n-a\n+b\n",
      },
      "/Users/demo/projects/relay/",
    ),
    "--- a/x.ts\n+++ b/x.ts\n@@ -1 +1 @@\n-b\n+a\n",
  );
  // Outside the project: as it is, without a/ or b/.
  assert.equal(
    patchPath("/etc/hosts", "/Users/demo/projects/relay"),
    "/etc/hosts",
  );
  assert.equal(
    patchPath("C:\\Work\\Relay\\src\\a.ts", "c:\\work\\relay"),
    "src/a.ts",
  );
  assert.equal(patchPath("src/a.ts", undefined), "src/a.ts");
});

test("reverse patch: a header's file name keeps its trailing spaces; only git's tab suffix and a final carriage return are taken off", () => {
  // "notes " and "notes" are two files: the reversed patch must name the one with the space.
  assert.equal(
    reverseFilePatch({
      path: "notes ",
      patch: "--- a/notes \n+++ b/notes \n@@ -1 +1 @@\n-old\n+new\n",
    }),
    "--- a/notes \n+++ b/notes \n@@ -1 +1 @@\n-new\n+old\n",
  );
  // A name ending in a space, then git's timestamp after a tab: the tab and what follows go.
  assert.equal(
    reverseFilePatch({
      path: "a b ",
      patch:
        "--- a/a b \t2026-12-11 10:00:00.000000000 +0000\n+++ b/a b \t2026-12-11 10:00:01.000000000 +0000\n@@ -1 +1 @@\n-x\n+y\n",
    }),
    "--- a/a b \n+++ b/a b \n@@ -1 +1 @@\n-y\n+x\n",
  );
  // CRLF headers: the carriage return goes, the space before it stays.
  assert.equal(
    reverseFilePatch({
      path: "w ",
      patch: "--- a/w \r\n+++ b/w \r\n@@ -1 +1 @@\n-p\n+q\n",
    }),
    "--- a/w \n+++ b/w \n@@ -1 +1 @@\n-q\n+p\n",
  );
  // /dev/null with a carriage return or a tab suffix is still /dev/null.
  assert.equal(
    reverseFilePatch({
      path: "n.txt",
      patch: "--- /dev/null\r\n+++ b/n.txt\t(new)\n@@ -0,0 +1 @@\n+n\n",
    }),
    "--- a/n.txt\n+++ /dev/null\n@@ -1 +0,0 @@\n-n\n",
  );
});

test("reverse patch: a turn's edits are reversed the last first, two edits of one file included, and empty patches are skipped", () => {
  const first = {
    path: "f",
    patch: "--- a/f\n+++ b/f\n@@ -1 +1 @@\n-one\n+two\n",
  };
  const second = {
    path: "f",
    patch: "--- a/f\n+++ b/f\n@@ -1 +1 @@\n-two\n+three\n",
  };
  assert.equal(
    reversePatch([first, { path: "g", patch: "" }, second]),
    "--- a/f\n+++ b/f\n@@ -1 +1 @@\n-three\n+two\n" +
      "--- a/f\n+++ b/f\n@@ -1 +1 @@\n-two\n+one\n",
  );
  // Nothing left.
  assert.equal(reversePatch([]), "");
  assert.equal(
    reversePatch([
      { path: "a", patch: "" },
      { path: "b", patch: "\n" },
    ]),
    "",
  );
});

test("a turn's edits are its tool calls' diffs; a failed call reports none", () => {
  const base = {
    threadId: "t",
    seq: 1,
    createdAt: 0,
    updatedAt: 0,
    tool: "edit" as const,
    title: "edit",
    truncated: false,
    type: "tool-call" as const,
  };
  const diff = (path: string) => ({ path, patch: "x", added: 1, removed: 0 });
  const edits = turnEdits(
    [
      { ...base, id: "1", turn: 1, status: "completed", diffs: [diff("a")] },
      { ...base, id: "2", turn: 2, status: "completed", diffs: [diff("b")] },
      { ...base, id: "3", turn: 2, status: "failed", diffs: [diff("c")] },
      {
        ...base,
        id: "4",
        turn: 2,
        status: "completed",
        diffs: [diff("d"), diff("e")],
      },
    ],
    2,
  );
  assert.deepEqual(
    edits.map((edit) => edit.path),
    ["b", "d", "e"],
  );
});

test("a turn's reverse patch takes only exact diffs with a hunk, and leaves a file out whole when one of its edits cannot go in", () => {
  const patch = (path: string) =>
    `--- a/${path}\n+++ b/${path}\n@@ -1 +1 @@\n-old\n+new\n`;
  const edit = (path: string, exact?: boolean, text = patch(path)) => ({
    path,
    patch: text,
    ...(exact ? { exact } : {}),
  });
  const { patch: reversed, leftOut } = reverseTurn(
    [
      edit("a.ts", true),
      // Later, the same file through its absolute path, inexact.
      edit("/work/a.ts"),
      edit("b.ts", true),
      edit("c.ts", true, "whole text\nof the file\n"),
      edit("d.ts", true, ""),
    ],
    "/work",
  );
  assert.deepEqual(leftOut, ["a.ts", "c.ts", "d.ts"]);
  assert.equal(reversed, "--- a/b.ts\n+++ b/b.ts\n@@ -1 +1 @@\n-new\n+old\n");
});

test("the reverse patch is offered only for a turn whose items are all loaded, and never for cancelled edits", () => {
  const diffs = [
    {
      path: "a",
      patch: "@@ -1 +1 @@\n-a\n+b\n",
      added: 1,
      removed: 1,
      exact: true,
    },
  ];
  const base = { threadId: "t", createdAt: 0, updatedAt: 0 };
  const user = (turn: number, seq: number): Item => ({
    ...base,
    id: `u${turn}`,
    seq,
    turn,
    status: "completed",
    type: "user-message",
    text: "Go",
    attachments: [],
    clientMsgId: `m${turn}`,
  });
  const edit = (
    turn: number,
    seq: number,
    status: Item["status"] = "completed",
  ): Item => ({
    ...base,
    id: `e${turn}`,
    seq,
    turn,
    status,
    type: "tool-call",
    tool: "edit",
    title: "edit",
    truncated: false,
    diffs,
  });
  const thread = { state: "idle", turn: 3 } as Thread;
  const turns = (items: Item[], page?: { moreAfter?: boolean }) =>
    [
      ...reversibleTurnEnds(
        groupTimelineItems(items, thread),
        items,
        thread,
        page,
      ).values(),
    ].sort();
  const all = [
    user(1, 1),
    edit(1, 2),
    user(2, 3),
    edit(2, 4),
    user(3, 5),
    edit(3, 6),
  ];
  assert.deepEqual(turns(all), [1, 2, 3]);
  // The page starts inside turn 1, or ends inside turn 3.
  assert.deepEqual(turns(all.slice(1)), [2, 3]);
  assert.deepEqual(turns(all, { moreAfter: true }), [1, 2]);
  assert.deepEqual(turns([user(1, 1), edit(1, 2, "cancelled")]), []);
  assert.deepEqual(
    turnEdits([edit(1, 1, "cancelled"), edit(1, 2)], 1).length,
    1,
  );
});

// ---------------------------------------------------------------- the engine's sentences

test("the engine's sentences T1–T10 read in the page's words, in English and in Turkish; T6 is S12", () => {
  const keys: Record<keyof typeof RESTORE_SENTENCES, keyof typeof EN> = {
    T1: "sessions.engine.restoreNoPoint",
    T1a: "sessions.engine.restoreTooLarge",
    T1b: "sessions.engine.restoreNotKept",
    T2: "sessions.engine.restoreBusy",
    T3: "sessions.engine.restoreCommits",
    T4: "sessions.engine.restoreConflicts",
    T5: "sessions.engine.restoreTypeChanged",
    T6: "sessions.engine.worktreeChanged",
    T7: "sessions.engine.restorePartWay",
    T7a: "sessions.engine.restoreNoWayBack",
    T8: "sessions.engine.restoreNothing",
    T9: "sessions.engine.restoreDesktopOnly",
    T10: "sessions.engine.restoreWaiting",
  };
  // The contract's exact text.
  assert.equal(RESTORE_SENTENCES.T6, WORKTREE_SENTENCES.S12);
  assert.equal(
    RESTORE_SENTENCES.T2,
    "The working copy cannot be restored while the session runs or while commands it started still run.",
  );
  assert.equal(
    RESTORE_SENTENCES.T1a,
    "This turn's restore point was not made: its changes were too large.",
  );
  for (const [id, sentence] of Object.entries(RESTORE_SENTENCES)) {
    const key = keys[id as keyof typeof RESTORE_SENTENCES];
    assert.equal(engineText(sentence, en, "en"), en(key), id);
    const turkish = engineText(sentence, tr, "tr");
    assert.equal(turkish, tr(key), id);
    assert.notEqual(turkish, sentence, id);
    assert.equal(engineText(` ${sentence}\n`, en, "en"), en(key), id);
  }
  assert.equal(
    engineText(RESTORE_SENTENCES.T9, en, "en"),
    "Working copies are restored only on this computer.",
  );
  assert.equal(
    engineText(RESTORE_SENTENCES.T3, tr, "tr"),
    "Bu turdan sonra commit’ler yapıldı. Relay commit’leri geri almaz.",
  );
});

test("Undo from here is offered on the desktop, for a live copy, while no turn runs, waits or is queued", () => {
  const copy = { path: "/w/x", branch: "relay/x", base: "abc" };
  const idle = { worktree: copy, state: "idle" as const };
  assert.equal(canUndoFromHere(idle, true), true);
  assert.equal(canUndoFromHere({ ...idle, state: "interrupted" }, true), true);
  assert.equal(canUndoFromHere({ ...idle, state: "failed" }, true), true);
  assert.equal(canUndoFromHere(idle, false), false);
  assert.equal(canUndoFromHere({ state: "idle" }, true), false);
  assert.equal(
    canUndoFromHere({ ...idle, worktree: { ...copy, removed: true } }, true),
    false,
  );
  for (const state of [
    "running",
    "queued",
    "waiting-approval",
    "waiting-input",
  ] as const) {
    assert.equal(canUndoFromHere({ ...idle, state }, true), false, state);
  }
  assert.equal(canUndoFromHere(undefined, true), false);
});

// ---------------------------------------------------------------- the demo engine

const rejectsWith = (sentence: string, code?: string) => (error: unknown) =>
  error instanceof SessionsError &&
  error.message === sentence &&
  (code === undefined || error.code === code);

test("the demo engine previews, restores and undoes the seeded copy as the contract says", async () => {
  const demo = createDemoClient({ stepMs: 0 });
  try {
    const threadId = DEMO_WORKTREE_THREAD;
    // Its first turn: commits were made since (T3); a turn it never had: T1.
    await assert.rejects(
      demo.call("restore.preview", { threadId, turn: 1 }),
      rejectsWith(RESTORE_SENTENCES.T3, "invalid"),
    );
    await assert.rejects(
      demo.call("restore.preview", { threadId, turn: 9 }),
      rejectsWith(RESTORE_SENTENCES.T1, "invalid"),
    );
    // Nothing to undo yet (T8); a thread without a copy (S16).
    await assert.rejects(
      demo.call("restore.preview", { threadId }),
      rejectsWith(RESTORE_SENTENCES.T8, "invalid"),
    );
    await assert.rejects(
      demo.call("restore.preview", { threadId: "demo-thread-idle", turn: 1 }),
      rejectsWith(WORKTREE_SENTENCES.S16, "invalid"),
    );

    const { preview } = await demo.call("restore.preview", {
      threadId,
      turn: 2,
    });
    assert.equal(preview.turn, 2);
    assert.equal(preview.laterTurns, 1);
    assert.equal(preview.staged, true);
    assert.equal(preview.more, 0);
    assert.deepEqual(
      new Set(preview.paths.map((entry) => entry.change)),
      new Set(["back", "changed", "gone"]),
    );
    assert.equal(preview.paths.filter((entry) => entry.outside).length, 1);
    const last = await demo.call("restore.preview", { threadId, turn: 3 });
    assert.equal(last.preview.laterTurns, 0);

    await assert.rejects(
      demo.call("restore.apply", { threadId, turn: 2, fingerprint: "stale" }),
      rejectsWith(RESTORE_SENTENCES.T6, "invalid"),
    );
    const { thread } = await demo.call("restore.apply", {
      threadId,
      turn: 2,
      fingerprint: preview.fingerprint,
    });
    assert.equal(thread.restore?.turn, 2);
    assert.equal(typeof thread.restore?.at, "number");
    // The same fingerprint again: the copy changed since (T6).
    await assert.rejects(
      demo.call("restore.apply", {
        threadId,
        turn: 2,
        fingerprint: preview.fingerprint,
      }),
      rejectsWith(RESTORE_SENTENCES.T6),
    );

    // The undo puts back what the restore changed: what came back goes, and the other way round.
    const undo = (await demo.call("restore.preview", { threadId })).preview;
    assert.equal(undo.turn, undefined);
    assert.equal(undo.laterTurns, 0);
    const before = new Map(preview.paths.map((p) => [p.path, p.change]));
    for (const entry of undo.paths) {
      const was = before.get(entry.path);
      assert.equal(
        entry.change,
        was === "back" ? "gone" : was === "gone" ? "back" : "changed",
        entry.path,
      );
    }
    const undone = await demo.call("restore.apply", {
      threadId,
      fingerprint: undo.fingerprint,
    });
    assert.equal(undone.thread.restore, undefined);
    await assert.rejects(
      demo.call("restore.preview", { threadId }),
      rejectsWith(RESTORE_SENTENCES.T8),
    );

    // The third turn's restore stops part way (T7): `restore` is set, marked partial, so it can
    // be undone; it stays undoable until the thread's next turn starts.
    const again = (await demo.call("restore.preview", { threadId, turn: 3 }))
      .preview;
    await assert.rejects(
      demo.call("restore.apply", {
        threadId,
        turn: 3,
        fingerprint: again.fingerprint,
      }),
      rejectsWith(RESTORE_SENTENCES.T7, "invalid"),
    );
    const partway = (await demo.call("state.get", {})).threads.find(
      (t) => t.id === threadId,
    )!;
    assert.equal(partway.restore?.turn, 3);
    assert.equal(partway.restore?.partial, true);
    assert.ok((await demo.call("restore.preview", { threadId })).preview);

    await demo.call("thread.send", {
      id: threadId,
      text: "say Hello.",
      clientMsgId: "after-restore",
    });
    const state = await demo.call("state.get", {});
    const resumed = state.threads.find((t) => t.id === threadId)!;
    assert.ok(resumed.turn > 3, "a turn started");
    assert.equal(resumed.restore, undefined);
  } finally {
    demo.shutdown();
  }
  // A device is refused before anything else (T9).
  const phone = createDemoClient({ stepMs: 0, desktop: false });
  try {
    await assert.rejects(
      phone.call("restore.preview", { threadId: "nope", turn: 1 }),
      rejectsWith(RESTORE_SENTENCES.T9, "forbidden"),
    );
    await assert.rejects(
      phone.call("restore.apply", {
        threadId: DEMO_WORKTREE_THREAD,
        fingerprint: "f",
      }),
      rejectsWith(RESTORE_SENTENCES.T9, "forbidden"),
    );
  } finally {
    phone.shutdown();
  }
});

test("the demo engine refuses a restore to a turn with T10 while a message waits or a continuation is scheduled, never the undo", async () => {
  const thread = {
    id: "t",
    turn: 1,
    worktree: { path: "/tmp/copy" },
  } as Thread;
  const threads = new Map([[thread.id, thread]]);
  const state = {
    desktop: true,
    stepMs: 0,
    threads,
    running: new Map(),
    waitQueue: [] as string[],
    queuedByThread: new Map<string, unknown[]>(),
    itemsByThread: new Map([
      [thread.id, [{ type: "user-message", turn: 1 } as Item]],
    ]),
  };
  const restore = createDemoRestore(
    state as unknown as DemoState,
    { emit() {} } as unknown as DemoRecords,
  );
  const toTurn = () => restore.preview({ threadId: "t", turn: 1 });
  const undo = () => restore.preview({ threadId: "t" });
  const { preview } = await toTurn();
  await restore.apply({
    threadId: "t",
    turn: 1,
    fingerprint: preview.fingerprint,
  });
  const restored = threads.get("t")!;

  const waits: Array<[() => void, () => void]> = [
    [
      () => state.queuedByThread.set("t", [{}]),
      () => state.queuedByThread.clear(),
    ],
    [() => state.waitQueue.push("t"), () => state.waitQueue.pop()],
    [
      () => threads.set("t", { ...restored, continueAt: 1 }),
      () => threads.set("t", restored),
    ],
  ];
  for (const [wait, over] of waits) {
    wait();
    await assert.rejects(toTurn(), rejectsWith(RESTORE_SENTENCES.T10, "busy"));
    await assert.rejects(
      restore.apply({ threadId: "t", turn: 1, fingerprint: "f" }),
      rejectsWith(RESTORE_SENTENCES.T10, "busy"),
    );
    assert.ok((await undo()).preview);
    over();
  }
  // A running turn refuses both with T2.
  state.running.set("t", {});
  await assert.rejects(toTurn(), rejectsWith(RESTORE_SENTENCES.T2, "busy"));
  await assert.rejects(undo(), rejectsWith(RESTORE_SENTENCES.T2, "busy"));
});

// ---------------------------------------------------------------- the page

const views = importWithDocument(
  () => import("../src/sessions/view/SessionsPage"),
);

type Intercept = (
  method: keyof SessionsMethods,
  params: unknown,
  /** The demo engine's own answer. */
  pass: () => Promise<unknown>,
) => Promise<unknown> | undefined;

/** Every thread `state.get` and `thread.open` answer, changed by `change`. */
function changeThreads(change: (thread: Thread) => Thread): Intercept {
  return (method, _params, pass) => {
    if (method === "state.get") {
      return pass().then((answer) => {
        const state = answer as SessionsMethods["state.get"]["result"];
        return { ...state, threads: state.threads.map(change) };
      });
    }
    if (method === "thread.open") {
      return pass().then((answer) => {
        const opened = answer as SessionsMethods["thread.open"]["result"];
        return { ...opened, thread: change(opened.thread) };
      });
    }
    return undefined;
  };
}

/** The Sessions page over the seeded demo engine; `intercept` answers a call in its place. */
async function mountPage(
  options: { desktop?: boolean; intercept?: Intercept } = {},
) {
  const { SessionsPage } = await views;
  const desktop = options.desktop ?? true;
  const demo = createDemoClient({ stepMs: 0, desktop });
  const calls: Array<{ method: string; params: unknown }> = [];
  const client: SessionsClient = {
    desktop,
    platform: "darwin",
    async call<M extends keyof SessionsMethods>(
      method: M,
      params: SessionsMethods[M]["params"],
    ): Promise<SessionsMethods[M]["result"]> {
      calls.push({ method, params });
      const answer = options.intercept?.(method, params, () =>
        demo.call(method, params),
      );
      if (answer !== undefined) {
        return (await answer) as SessionsMethods[M]["result"];
      }
      return demo.call(method, params);
    },
    addAttachment: (id, file) => demo.addAttachment(id, file),
    subscribe: (listener) => demo.subscribe(listener),
  };
  const storage = makeStorage();
  storage.setItem(
    PROJECT_DEFAULTS_STORAGE_KEY,
    JSON.stringify({ "demo-project-relay": { agent: "codex" } }),
  );
  const env = mountRadixDom({ storage });
  const { createRoot } = await import("react-dom/client");
  const root = createRoot(env.rootEl as unknown as Element);
  const settle = () =>
    act(async () => {
      for (let i = 0; i < 8; i += 1) {
        await new Promise((resolve) => setTimeout(resolve, 2));
      }
    });
  await act(async () => {
    root.render(
      createElement(
        I18nContext.Provider,
        { value: i18nValue("en") },
        createElement(SessionsPage, { client }),
      ),
    );
  });
  await settle();

  const all = (name: string, within: Fake = env.body) =>
    collect(within).filter((n) => attr(n, "data-slot") === name);
  const slot = (name: string, within: Fake = env.body) => all(name, within)[0];
  const click = async (node: Fake | undefined) => {
    assert.ok(node, "a node to click");
    await act(async () => {
      env.dispatch(node, "click", { detail: 1 });
    });
    await settle();
  };
  return {
    demo,
    env,
    all,
    slot,
    click,
    settle,
    methodCalls: (method: string) =>
      calls.filter((c) => c.method === method).map((c) => c.params),
    async openThread(id: string) {
      const row = all("thread-row").find(
        (n) => attr(n, "data-thread-id") === id,
      );
      assert.ok(row, `row ${id}`);
      await click(row);
    },
    button(label: string, within: Fake = env.body) {
      return collect(within).find(
        (n) => n.tagName === "button" && textOf(n).trim() === label,
      );
    },
    /** "Undo from here…" under the user message of `turn` (1 for the first). */
    undoFrom(turn: number) {
      const messages = all("user-message");
      return all("undo-from-here", messages[turn - 1]!)[0];
    },
    async unmount() {
      await act(async () => root.unmount());
      env.uninstall();
      demo.shutdown();
    },
  };
}

test("Undo from here shows under each user message of an idle thread with a live copy, on the desktop only", async () => {
  const page = await mountPage();
  try {
    await page.openThread(DEMO_WORKTREE_THREAD);
    assert.equal(page.all("user-message").length, 3);
    const actions = page.all("undo-from-here");
    assert.equal(actions.length, 3);
    assert.equal(textOf(actions[0]).trim(), "Undo from here…");
    // A real button: reached by Tab and by touch, never only on hover.
    assert.equal(actions[0]!.tagName, "button");
    assert.equal(attr(actions[0], "type"), "button");
    // A thread in its project's own folder has none.
    await page.openThread("demo-thread-idle");
    assert.equal(page.all("undo-from-here").length, 0);
  } finally {
    await page.unmount();
  }
  for (const state of ["running", "queued", "waiting-approval"] as const) {
    const busy = await mountPage({
      intercept: changeThreads((thread) =>
        thread.id === DEMO_WORKTREE_THREAD ? { ...thread, state } : thread,
      ),
    });
    try {
      await busy.openThread(DEMO_WORKTREE_THREAD);
      assert.ok(busy.all("user-message").length > 0);
      assert.equal(busy.all("undo-from-here").length, 0, state);
    } finally {
      await busy.unmount();
    }
  }
  const deleted = await mountPage({
    intercept: changeThreads((thread) =>
      thread.worktree
        ? { ...thread, worktree: { ...thread.worktree, removed: true } }
        : thread,
    ),
  });
  try {
    await deleted.openThread(DEMO_WORKTREE_THREAD);
    assert.equal(deleted.all("undo-from-here").length, 0);
  } finally {
    await deleted.unmount();
  }
});

test("Undo from here's dialog lists the paths with their change, marks one changed outside, and says the notes", async () => {
  const page = await mountPage();
  try {
    await page.openThread(DEMO_WORKTREE_THREAD);
    await page.click(page.undoFrom(2));
    const dialog = page.slot("restore-dialog")!;
    assert.ok(dialog, "the dialog opened");
    assert.equal(attr(dialog, "data-form"), "restore");
    assert.match(textOf(dialog), /Undo from here\?/);
    assert.match(
      textOf(dialog),
      /The working copy goes back to how it was before turn 2\. The conversation stays as it is\./,
    );
    assert.deepEqual(page.methodCalls("restore.preview"), [
      { threadId: DEMO_WORKTREE_THREAD, turn: 2 },
    ]);
    assert.match(textOf(page.slot("restore-changes")), /^5 files change:/);
    const rows = page.all("restore-path");
    assert.deepEqual(
      rows.map((row) => [attr(row, "data-change"), textOf(row)]),
      [
        ["gone", "src/cart/selectors.tsdeleted"],
        ["changed", "src/cart/reducer.tsgoes back"],
        ["gone", "src/cart/reducer.test.tsdeleted"],
        ["back", "src/cart/totals.tscomes back"],
        ["changed", "README.mdgoes backchanged outside the session"],
      ],
    );
    assert.equal(page.all("restore-outside").length, 1);
    assert.equal(page.slot("restore-more"), undefined);
    assert.equal(
      textOf(page.slot("restore-staged")),
      "Staged changes go back too.",
    );
    assert.equal(
      textOf(page.slot("restore-later")),
      "The changes of the later turn go too.",
    );
    assert.equal(
      textOf(page.slot("restore-ignored")),
      "Ignored files, such as .env, are not touched.",
    );
    assert.equal(
      textOf(page.slot("restore-refs")),
      "Restore points are kept in the repository under refs/relay/. A normal push never sends them; a mirror push does.",
    );
    const confirm = page.slot("restore-confirm")!;
    assert.equal(textOf(confirm).trim(), "Undo from here");
    assert.equal(attr(confirm, "data-variant"), "destructive");
    assert.equal(attr(confirm, "disabled"), undefined);
  } finally {
    await page.unmount();
  }
});

test("Undo from here's dialog says how many more paths there are, the later turns as a count, and nothing when nothing changes", async () => {
  const answers: RestorePreview[] = [
    {
      turn: 2,
      paths: [{ path: "a.ts", change: "changed" }],
      more: 3,
      staged: false,
      laterTurns: 4,
      fingerprint: "f",
    },
    {
      turn: 3,
      paths: [],
      more: 0,
      staged: false,
      laterTurns: 0,
      fingerprint: "f",
    },
  ];
  let n = 0;
  const page = await mountPage({
    intercept(method) {
      if (method === "restore.preview") {
        return Promise.resolve({ preview: answers[n++] });
      }
      return undefined;
    },
  });
  try {
    await page.openThread(DEMO_WORKTREE_THREAD);
    await page.click(page.undoFrom(2));
    assert.match(textOf(page.slot("restore-changes")), /^4 files change:/);
    assert.equal(textOf(page.slot("restore-more")), "and 3 more");
    assert.equal(page.slot("restore-staged"), undefined);
    assert.equal(
      textOf(page.slot("restore-later")),
      "The changes of the 4 later turns go too.",
    );
    await page.click(page.button("Cancel"));
    assert.equal(page.slot("restore-dialog"), undefined, "closed");
    await page.click(page.undoFrom(3));
    assert.equal(
      textOf(page.slot("restore-nothing")),
      "Nothing in the working copy changes.",
    );
    assert.equal(page.slot("restore-later"), undefined);
    assert.ok(page.slot("restore-refs"));
  } finally {
    await page.unmount();
  }
});

test("Undo from here: a refused preview says the engine's sentence and keeps Undo disabled", async () => {
  const page = await mountPage();
  try {
    await page.openThread(DEMO_WORKTREE_THREAD);
    await page.click(page.undoFrom(1));
    assert.equal(
      textOf(page.slot("restore-refused")),
      "Commits were made since this turn. Relay does not undo commits.",
    );
    assert.equal(page.slot("restore-look"), undefined);
    assert.equal(attr(page.slot("restore-confirm"), "disabled"), "");
  } finally {
    await page.unmount();
  }
});

test("Undo from here: T6 says so and previews again; T2 and T7 say so and keep the dialog", async () => {
  const refusals = [
    new SessionsError("invalid", RESTORE_SENTENCES.T6),
    new SessionsError("busy", RESTORE_SENTENCES.T2),
    new SessionsError("invalid", RESTORE_SENTENCES.T7),
  ];
  let applies = 0;
  const page = await mountPage({
    intercept(method) {
      if (method === "restore.apply") {
        const refusal = refusals[applies++];
        return refusal ? Promise.reject(refusal) : undefined;
      }
      return undefined;
    },
  });
  try {
    await page.openThread(DEMO_WORKTREE_THREAD);
    await page.click(page.undoFrom(3));
    assert.equal(page.methodCalls("restore.preview").length, 1);
    await page.click(page.slot("restore-confirm"));
    assert.equal(
      textOf(page.slot("restore-error")),
      "The working copy changed since you looked. Check it again.",
    );
    // Looked at again; Undo sends the new look's fingerprint.
    assert.equal(page.methodCalls("restore.preview").length, 2);
    assert.ok(page.slot("restore-look"));
    await page.click(page.slot("restore-confirm"));
    assert.equal(
      textOf(page.slot("restore-error")),
      "The working copy cannot be restored while the session runs or while commands it started still run.",
    );
    assert.ok(page.slot("restore-dialog"), "kept");
    await page.click(page.slot("restore-confirm"));
    assert.equal(
      textOf(page.slot("restore-error")),
      "Relay could not put everything back. Undo the restore to go back.",
    );
    assert.ok(page.slot("restore-dialog"), "kept");
    assert.equal(page.methodCalls("restore.preview").length, 2);
    const applied = page.methodCalls("restore.apply") as Array<{
      turn: number;
      fingerprint: string;
    }>;
    assert.equal(applied.length, 3);
    assert.ok(applied.every((p) => p.turn === 3));
  } finally {
    await page.unmount();
  }
});

test("after a restore the notice says which turn, its Undo opens the undo's dialog, and the notice goes once undone", async () => {
  const page = await mountPage();
  try {
    await page.openThread(DEMO_WORKTREE_THREAD);
    assert.equal(page.slot("restore-notice"), undefined);
    await page.click(page.undoFrom(2));
    await page.click(page.slot("restore-confirm"));
    assert.equal(page.slot("restore-dialog"), undefined, "closed");
    const applied = page.methodCalls("restore.apply") as Array<{
      threadId: string;
      turn: number;
    }>;
    assert.equal(applied[0]?.turn, 2);
    const notice = page.slot("restore-notice")!;
    assert.ok(notice, "the notice shows");
    assert.equal(
      textOf(page.slot("restore-notice-text")),
      "The working copy is as it was before turn 2.",
    );
    assert.equal(attr(page.slot("restore-notice-text"), "role"), "status");
    const undo = page.slot("restore-notice-undo")!;
    assert.equal(textOf(undo).trim(), "Undo");

    await page.click(undo);
    const dialog = page.slot("restore-dialog")!;
    assert.equal(attr(dialog, "data-form"), "undo");
    assert.match(textOf(dialog), /Undo the restore\?/);
    assert.match(
      textOf(dialog),
      /The working copy goes back to how it was just before the restore\./,
    );
    // The undo's preview names no turn.
    assert.deepEqual(page.methodCalls("restore.preview").at(-1), {
      threadId: DEMO_WORKTREE_THREAD,
    });
    assert.equal(page.slot("restore-later"), undefined);
    const confirm = page.slot("restore-confirm")!;
    assert.equal(textOf(confirm).trim(), "Undo the restore");
    await page.click(confirm);
    const undone = page.methodCalls("restore.apply").at(-1) as {
      turn?: number;
    };
    assert.equal("turn" in undone, false);
    assert.equal(page.slot("restore-dialog"), undefined, "closed");
    assert.equal(page.slot("restore-notice"), undefined, "the notice went");
  } finally {
    await page.unmount();
  }
});

test("the reverse patch: a finished turn with edits offers it in a thread without a copy; the dialog shows the patch, its note, and Copy copies it", async () => {
  const written: string[] = [];
  const navigatorObject = globalThis.navigator as unknown as Record<
    string,
    unknown
  >;
  const before = Object.getOwnPropertyDescriptor(navigatorObject, "clipboard");
  Object.defineProperty(navigatorObject, "clipboard", {
    configurable: true,
    value: { writeText: async (text: string) => void written.push(text) },
  });
  const page = await mountPage();
  try {
    // A thread with a live copy has Undo from here instead.
    await page.openThread(DEMO_WORKTREE_THREAD);
    assert.equal(page.all("reverse-patch-action").length, 0);

    await page.openThread("demo-thread-idle");
    const actions = page.all("reverse-patch-action");
    assert.equal(actions.length, 1);
    assert.equal(textOf(actions[0]).trim(), "Copy reverse patch…");
    assert.equal(actions[0]!.tagName, "button");
    // At the turn's end: after its last entry.
    const column = page.all("turn-actions")[0]!;
    const siblings = (column as unknown as { parentNode: Fake }).parentNode
      .childNodes;
    const at = siblings.indexOf(column);
    assert.equal(attr(siblings[at - 1], "data-slot"), "assistant-message");

    await page.click(actions[0]);
    const dialog = page.slot("reverse-patch-dialog")!;
    assert.ok(dialog, "the dialog opened");
    assert.match(textOf(dialog), /Reverse patch/);
    assert.match(
      textOf(dialog),
      /Every edit of turn 1, reversed, the last first\. Relay applies nothing\./,
    );
    const patch =
      "--- a/src/sessions/store/index.ts\n+++ b/src/sessions/store/index.ts\n@@ -1 +1 @@\n-new\n+old\n";
    assert.equal(textOf(page.slot("reverse-patch-text")), patch);
    assert.equal(
      textOf(page.slot("reverse-patch-note")),
      "Check it before you apply it: it reverses the edits as the agent reported them.",
    );
    const copy = page.slot("reverse-patch-copy")!;
    assert.equal(textOf(copy).trim(), "Copy");
    await page.click(copy);
    assert.deepEqual(written, [patch]);
    assert.equal(textOf(page.slot("reverse-patch-copy")).trim(), "Copied");
    // Nothing was applied: no call changed anything.
    assert.equal(page.methodCalls("restore.apply").length, 0);
  } finally {
    await page.unmount();
    if (before) Object.defineProperty(navigatorObject, "clipboard", before);
    else Reflect.deleteProperty(navigatorObject, "clipboard");
  }
});

/** The idle demo thread's edit step, changed as it is opened; `thread` changes the thread. */
function openedWith(change: {
  diffs?: (diffs: FileDiff[]) => FileDiff[];
  thread?: (thread: Thread) => Thread;
  answer?: Partial<SessionsMethods["thread.open"]["result"]>;
}): Intercept {
  const thread = change.thread ?? ((same: Thread) => same);
  return (method, params, pass) => {
    if (method === "state.get")
      return pass().then((answer) => {
        const state = answer as SessionsMethods["state.get"]["result"];
        return {
          ...state,
          threads: state.threads.map((t) =>
            t.id === "demo-thread-idle" ? thread(t) : t,
          ),
        };
      });
    if (
      method !== "thread.open" ||
      (params as { id: string }).id !== "demo-thread-idle"
    )
      return undefined;
    return pass().then((answer) => {
      const opened = answer as SessionsMethods["thread.open"]["result"];
      return {
        ...opened,
        thread: thread(opened.thread),
        items: opened.items.map((item) =>
          item.type === "tool-call" && item.diffs.length > 0
            ? { ...item, diffs: change.diffs?.(item.diffs) ?? item.diffs }
            : item,
        ),
        ...change.answer,
      };
    });
  };
}

test("the reverse patch's dialog names each edited file it leaves out", async () => {
  const page = await mountPage({
    intercept: openedWith({
      diffs: (diffs) => [
        ...diffs,
        { ...diffs[0]!, path: "src/a.ts", exact: false },
        { ...diffs[0]!, path: "src/b.ts", patch: "whole text\n" },
      ],
    }),
  });
  try {
    await page.openThread("demo-thread-idle");
    await page.click(page.slot("reverse-patch-action"));
    assert.equal(
      textOf(page.slot("reverse-patch-left-out")),
      "Not in this patch, because Relay cannot reverse these edits exactly: src/a.ts, src/b.ts.",
    );
    assert.match(
      textOf(page.slot("reverse-patch-dialog")),
      /The edits of turn 1 that Relay can reverse exactly/,
    );
    assert.doesNotMatch(
      textOf(page.slot("reverse-patch-text")),
      /src\/a\.ts|src\/b\.ts|whole text/,
    );
  } finally {
    await page.unmount();
  }
});

test("no reverse patch for a turn with no exact edit, one the page cut, or a thread that ever had a working copy", async () => {
  const cases: Array<[string, Parameters<typeof openedWith>[0]]> = [
    [
      "no exact edit",
      { diffs: (diffs) => diffs.map((d) => ({ ...d, exact: undefined })) },
    ],
    ["later items not loaded", { answer: { moreAfter: true } }],
    [
      "its copy was deleted",
      {
        thread: (thread) => ({
          ...thread,
          worktree: {
            path: "/tmp/copy",
            branch: "relay/copy",
            base: "abc",
            removed: true,
          } as Thread["worktree"],
        }),
      },
    ],
  ];
  for (const [name, change] of cases) {
    const page = await mountPage({ intercept: openedWith(change) });
    try {
      await page.openThread("demo-thread-idle");
      assert.ok(page.slot("assistant-message"), name);
      assert.equal(page.all("reverse-patch-action").length, 0, name);
    } finally {
      await page.unmount();
    }
  }
});

test("a device page never offers Undo from here, and shows the notice after a restore without Undo", async () => {
  const page = await mountPage({
    desktop: false,
    intercept: changeThreads((thread) =>
      thread.id === DEMO_WORKTREE_THREAD
        ? { ...thread, restore: { turn: 2, at: Date.now() } }
        : thread,
    ),
  });
  try {
    await page.openThread(DEMO_WORKTREE_THREAD);
    assert.ok(page.all("user-message").length > 0);
    assert.equal(page.all("undo-from-here").length, 0);
    assert.equal(
      textOf(page.slot("restore-notice-text")),
      "The working copy is as it was before turn 2.",
    );
    assert.equal(page.slot("restore-notice-undo"), undefined);
    assert.equal(page.methodCalls("restore.preview").length, 0);
  } finally {
    await page.unmount();
  }
});

test("a restore that stopped part way says so in the notice, and its Undo still opens the undo's dialog", async () => {
  const page = await mountPage();
  try {
    await page.openThread(DEMO_WORKTREE_THREAD);
    // The demo's third turn stops part way (T7): the dialog says so and stays.
    await page.click(page.undoFrom(3));
    await page.click(page.slot("restore-confirm"));
    assert.equal(
      textOf(page.slot("restore-error")),
      "Relay could not put everything back. Undo the restore to go back.",
    );
    await page.click(page.button("Cancel"));
    assert.equal(page.slot("restore-dialog"), undefined, "closed");
    assert.equal(
      textOf(page.slot("restore-notice-text")),
      "Relay could not put the working copy all the way back to before turn 3.",
    );
    const undo = page.slot("restore-notice-undo")!;
    assert.equal(textOf(undo).trim(), "Undo");
    await page.click(undo);
    assert.equal(attr(page.slot("restore-dialog"), "data-form"), "undo");
    await page.click(page.slot("restore-confirm"));
    assert.equal(page.slot("restore-notice"), undefined, "the notice went");
  } finally {
    await page.unmount();
  }
  // A device shows the same words, without Undo.
  const phone = await mountPage({
    desktop: false,
    intercept: changeThreads((thread) =>
      thread.id === DEMO_WORKTREE_THREAD
        ? { ...thread, restore: { turn: 2, at: Date.now(), partial: true } }
        : thread,
    ),
  });
  try {
    await phone.openThread(DEMO_WORKTREE_THREAD);
    assert.equal(
      textOf(phone.slot("restore-notice-text")),
      "Relay could not put the working copy all the way back to before turn 2.",
    );
    assert.equal(phone.slot("restore-notice-undo"), undefined);
  } finally {
    await phone.unmount();
  }
});
