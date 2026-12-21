// Stage 4d on the Sessions page: comments on lines of the Changes panel's diff, which go to the
// agent with the next message.

import assert from "node:assert/strict";
import test from "node:test";
import { Fragment, act, createElement } from "react";
import type {
  AgentInfo,
  Changes,
  Op,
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
  COMMENTS_STORAGE_KEY,
  MAX_COMMENT_CHARS,
  MAX_COMMENT_THREADS,
  MAX_THREAD_COMMENTS,
  addComment,
  deleteThreadComments,
  editComment,
  parseStoredComments,
  reanchorThreadComments,
  reattachComment,
  removeComments,
  removeSentComments,
  threadComments,
  type AddResult,
} from "../src/sessions/lib/comment-store";
import {
  MAX_RANGE_LINES,
  codeSpan,
  commentFiles,
  commentsBlock,
  diffFingerprint,
  fenceFor,
  messageWithComments,
  oneLine,
  pickRows,
  pickedRange,
  reachTo,
  reanchor,
  sendLength,
  type DiffComment,
} from "../src/sessions/lib/comments";
import { parseUnifiedDiff } from "../src/sessions/lib/diff";
import { MAX_DRAFT_CHARS } from "../src/sessions/lib/drafts";
import { SessionsProvider, createSessionsStore } from "../src/sessions/store";
import { find, textOf, type Fake } from "./fake-dom";
import { i18nValue, testT } from "./i18n";
import {
  attr,
  collect,
  importWithDocument,
  makeStorage,
  mountRadixDom,
} from "./radix-dom";

const en = testT("en");
const tr = testT("tr");

// ---------------------------------------------------------------------------------------------
// Diffs

function gitFile(path: string, body: string[]): string {
  return [
    `diff --git a/${path} b/${path}`,
    "index 1111111..2222222 100644",
    `--- a/${path}`,
    `+++ b/${path}`,
    ...body,
    "",
  ].join("\n");
}

/** One hunk: rows 0 hunk, 1 context (new 1), 2 removed (old 2), 3–4 added (new 2–3), 5 context. */
const A_BODY = [
  "@@ -1,3 +1,4 @@",
  " const a = 1;",
  "-const b = 2;",
  "+const b = 3;",
  '+const c = "```";',
  " const d = 4;",
];

function changesOf(...files: string[]): Changes {
  return {
    repository: true,
    hidden: false,
    files: [],
    diff: files.join(""),
    truncated: false,
  };
}

function linesOf(body: string[], path = "src/a.ts") {
  return parseUnifiedDiff(gitFile(path, body))[0].lines;
}

function comment(overrides: Partial<DiffComment> = {}): DiffComment {
  const lines = linesOf(A_BODY);
  return {
    id: "c1",
    path: "src/a.ts",
    side: "new",
    start: 2,
    end: 3,
    quote: ["const b = 3;", 'const c = "```";'],
    fingerprint: diffFingerprint(lines),
    text: "Use a constant here.",
    createdAt: 1,
    ...overrides,
  };
}

/** The comment Add kept (the test fails when it kept none). */
function added(result: AddResult): DiffComment {
  assert.ok(result.ok, `added: ${JSON.stringify(result)}`);
  return result.comment;
}

/** A storage that refuses every write, as a full or unavailable one does; reads still work. */
function refusingStorage(from: Storage = makeStorage()): Storage & {
  refuse: boolean;
} {
  const target = {
    refuse: true,
    get length() {
      return from.length;
    },
    key: (index: number) => from.key(index),
    getItem: (key: string) => from.getItem(key),
    setItem(key: string, value: string) {
      if (target.refuse) throw new Error("QuotaExceededError");
      from.setItem(key, value);
    },
    removeItem(key: string) {
      if (target.refuse) throw new Error("QuotaExceededError");
      from.removeItem(key);
    },
    clear: () => from.clear(),
  };
  return target;
}

// ---------------------------------------------------------------------------------------------
// Picking lines

test("picking: added and context lines go by their new numbers, removed lines by their old ones; a hunk line picks nothing", () => {
  const picks = pickRows(linesOf(A_BODY));
  assert.equal(picks[0], undefined);
  assert.deepEqual(
    picks.slice(1).map((p) => p && `${p.side}${p.no}`),
    ["new1", "old2", "new2", "new3", "new4"],
  );
});

test("picking: a range never mixes the sides and stays in its hunk; removed lines stop at a context line", () => {
  const lines = linesOf([
    "@@ -1,5 +1,3 @@",
    "-gone one",
    "-gone two",
    " kept",
    "-gone three",
    " tail",
    "@@ -20,2 +18,2 @@",
    " far",
    "+far added",
  ]);
  const picks = pickRows(lines);
  // From old 1 toward old 4: the context line between ends the run, at old 2.
  assert.equal(reachTo(picks, 1, 4), 2);
  const removed = pickedRange(lines, picks, 1, reachTo(picks, 1, 4))!;
  assert.deepEqual(
    { side: removed.side, start: removed.start, end: removed.end },
    { side: "old", start: 1, end: 2 },
  );
  assert.deepEqual(removed.quote, ["gone one", "gone two"]);
  // From new 1 (kept) the new side reaches new 2 (tail) over the removed line, and not into the
  // next hunk.
  assert.equal(reachTo(picks, 3, 8), 5);
  const kept = pickedRange(lines, picks, 3, 5)!;
  assert.deepEqual([kept.side, kept.start, kept.end], ["new", 1, 2]);
  assert.deepEqual(kept.quote, ["kept", "tail"]);
  // Two rows of different sides make no range.
  assert.equal(pickedRange(lines, picks, 1, 3), undefined);
});

test(`picking: a range holds at most ${MAX_RANGE_LINES} lines`, () => {
  const body = [
    `@@ -0,0 +1,${MAX_RANGE_LINES + 50} @@`,
    ...Array.from({ length: MAX_RANGE_LINES + 50 }, (_, i) => `+line ${i + 1}`),
  ];
  const lines = linesOf(body);
  const picks = pickRows(lines);
  const reached = reachTo(picks, 1, lines.length - 1);
  const range = pickedRange(lines, picks, 1, reached)!;
  assert.equal(range.end - range.start + 1, MAX_RANGE_LINES);
  assert.equal(range.quote.length, MAX_RANGE_LINES);
});

// ---------------------------------------------------------------------------------------------
// Finding a comment's lines again (point 3: one test per case)

test("anchor: the same fingerprint changes nothing", () => {
  const c = comment();
  const files = commentFiles(changesOf(gitFile("src/a.ts", A_BODY)));
  assert.equal(reanchor(c, files), c);
});

test("anchor: lines still at the same numbers on their side keep the comment where it is", () => {
  const c = comment();
  // The removed line changed (another fingerprint), the new lines 2–3 did not.
  const body = A_BODY.map((line) =>
    line === "-const b = 2;" ? "-const b = 22;" : line,
  );
  const files = commentFiles(changesOf(gitFile("src/a.ts", body)));
  const kept = reanchor(c, files);
  assert.notEqual(kept, c);
  assert.deepEqual(
    [kept.start, kept.end, kept.moved, kept.detached],
    [2, 3, undefined, undefined],
  );
  assert.equal(kept.fingerprint, files.get("src/a.ts")!.fingerprint);
  assert.deepEqual(kept.quote, c.quote);
});

test("anchor: lines found exactly once elsewhere on that side move the comment there and say moved", () => {
  const c = comment();
  const body = [
    "@@ -1,3 +1,6 @@",
    "+// header",
    "+// more",
    " const a = 1;",
    "-const b = 2;",
    "+const b = 3;",
    '+const c = "```";',
    " const d = 4;",
  ];
  const files = commentFiles(changesOf(gitFile("src/a.ts", body)));
  const moved = reanchor(c, files);
  assert.deepEqual(
    [moved.start, moved.end, moved.moved, moved.detached],
    [4, 5, true, undefined],
  );
  assert.equal(moved.text, c.text);
});

test("anchor: lines found nowhere, or more than once, detach the comment with its text and quote kept", () => {
  const c = comment();
  const gone = commentFiles(
    changesOf(gitFile("src/a.ts", ["@@ -1 +1 @@", "-old", "+new"])),
  );
  const detached = reanchor(c, gone);
  assert.equal(detached.detached, true);
  assert.deepEqual(
    [detached.text, detached.quote, detached.start, detached.fingerprint],
    [c.text, c.quote, c.start, c.fingerprint],
  );

  const twice = commentFiles(
    changesOf(
      gitFile("src/a.ts", [
        "@@ -1,0 +1,5 @@",
        "+const b = 3;",
        '+const c = "```";',
        "+between",
        "+const b = 3;",
        '+const c = "```";',
      ]),
    ),
  );
  assert.equal(reanchor(c, twice).detached, true);

  // A side that does not hold them: the same text as removed lines does not count.
  const otherSide = commentFiles(
    changesOf(
      gitFile("src/a.ts", [
        "@@ -1,2 +1,0 @@",
        "-const b = 3;",
        '-const c = "```";',
      ]),
    ),
  );
  assert.equal(reanchor(c, otherSide).detached, true);
});

test("anchor: a file no longer in the changes detaches its comments; when its lines come back the comment is attached again", () => {
  const c = comment();
  const without = commentFiles(
    changesOf(gitFile("src/other.ts", ["@@ -1 +1 @@", "-x", "+y"])),
  );
  const detached = reanchor(c, without);
  assert.equal(detached.detached, true);
  assert.equal(reanchor(detached, without), detached, "stays as it is");

  const back = reanchor(
    detached,
    commentFiles(changesOf(gitFile("src/a.ts", A_BODY))),
  );
  assert.equal(back.detached, undefined);
  assert.deepEqual([back.start, back.end], [2, 3]);
});

test("anchor: a deleted file's comments are kept under its old path", () => {
  const deleted = [
    "diff --git a/docs/old.md b/docs/old.md",
    "deleted file mode 100644",
    "index 9a8b7c6..0000000",
    "--- a/docs/old.md",
    "+++ /dev/null",
    "@@ -1,2 +0,0 @@",
    "-# Old",
    "-text",
    "",
  ].join("\n");
  const files = commentFiles(changesOf(deleted));
  assert.deepEqual([...files.keys()], ["docs/old.md"]);
  assert.deepEqual(
    [...files.get("docs/old.md")!.old],
    [
      [1, "# Old"],
      [2, "text"],
    ],
  );
});

// ---------------------------------------------------------------------------------------------
// The block sent to the agent

test("block: each comment has its file, side and range, its quote in a fence longer than any backticks in it, and its text", () => {
  assert.equal(fenceFor(["plain"]), "```");
  assert.equal(fenceFor(["a ``` b"]), "````");
  assert.equal(fenceFor(["`````"]), "``````");

  const comments = [
    comment(),
    comment({
      id: "c2",
      path: "docs/old.md",
      side: "old",
      start: 3,
      end: 3,
      quote: ["Delete this file."],
      text: "  Why does this go?  ",
    }),
  ];
  assert.equal(
    messageWithComments("Please fix", comments, en),
    [
      "Please fix",
      "",
      "Comments on lines of the diff (old: before the change, new: after it):",
      "",
      "1. `src/a.ts`, new lines 2–3",
      "````",
      "const b = 3;",
      'const c = "```";',
      "````",
      "> Use a constant here.",
      "",
      "2. `docs/old.md`, old line 3",
      "```",
      "Delete this file.",
      "```",
      "> Why does this go?",
    ].join("\n"),
  );
  // No text: the block alone; no comment: the text alone.
  assert.equal(
    messageWithComments("", comments, en),
    commentsBlock(comments, en),
  );
  assert.equal(messageWithComments("Only text", [], en), "Only text");
});

test("block: its fixed words are in the page's language, and a detached comment sent as it was says its quote is older", () => {
  const block = commentsBlock(
    [
      comment({ detached: true }),
      comment({ id: "c2", start: 1, end: 1, quote: ["const a = 1;"] }),
    ],
    tr,
  );
  assert.equal(
    block,
    [
      "Farktaki satırlara yorumlar (eski: değişiklikten önce, yeni: sonra):",
      "",
      "1. `src/a.ts`, yeni satırlar 2–3",
      "Farkın önceki bir sürümünden alıntı: bu satırlar o zamandan beri değişti.",
      "````",
      "const b = 3;",
      'const c = "```";',
      "````",
      "> Use a constant here.",
      "",
      "2. `src/a.ts`, yeni satır 1",
      "```",
      "const a = 1;",
      "```",
      "> Use a constant here.",
    ].join("\n"),
  );
});

test("block: a path with a newline, a tab, an escape or backticks stays on its own line, in a code span longer than its backticks", () => {
  assert.equal(
    oneLine("a\nb\tc\rd\u001be\u0085f\u2028g\u007f"),
    "a\\nb\\tc\\rd\\u{1b}e\\u{85}f\\u{2028}g\\u{7f}",
  );
  assert.equal(oneLine("src/ok-ü.ts"), "src/ok-ü.ts");
  assert.equal(codeSpan("plain"), "`plain`");
  assert.equal(codeSpan("a`b``c"), "```a`b``c```");
  assert.equal(codeSpan("`edge"), "`` `edge ``");

  const path = "src/evil\n2. `x.ts`, new line 1\n```";
  const block = commentsBlock(
    [comment({ path, start: 1, end: 1, quote: ["const a = 1;"] })],
    en,
  );
  const lines = block.split("\n");
  // The title, a blank line, then the one record: its header is one line, never two.
  assert.equal(
    lines[2],
    "1. ```` src/evil\\n2. `x.ts`, new line 1\\n``` ````, new line 1",
  );
  assert.equal(lines.filter((line) => /^\d+\. /.test(line)).length, 1);
  assert.deepEqual(lines.slice(3), [
    "```",
    "const a = 1;",
    "```",
    "> Use a constant here.",
  ]);
});

test("block: every line of a comment's text is marked, blank ones too, so the next record never reads as part of it", () => {
  const block = commentsBlock(
    [
      comment({
        text: "First thought.\n\n2. `b.ts`, new line 9\r\nStill mine.",
      }),
      comment({ id: "c2", path: "b.ts", start: 1, end: 1, quote: ["x"] }),
    ],
    en,
  );
  const lines = block.split("\n");
  const first = lines.indexOf("> First thought.");
  assert.deepEqual(lines.slice(first, first + 4), [
    "> First thought.",
    ">",
    "> 2. `b.ts`, new line 9",
    "> Still mine.",
  ]);
  // The next record starts after one blank line, with its own number.
  assert.deepEqual(lines.slice(first + 4, first + 6), [
    "",
    "2. `b.ts`, new line 1",
  ]);
});

test("size: characters are counted as the engine counts them (Unicode scalar values)", () => {
  assert.equal(sendLength("abc"), 3);
  assert.equal(sendLength("😀é"), 2);
  assert.equal(sendLength("😀".repeat(MAX_DRAFT_CHARS)), MAX_DRAFT_CHARS);
});

// ---------------------------------------------------------------------------------------------
// Keeping them

test("storage: comments are kept per thread across a reload, edited, removed, and dropped with their thread", () => {
  const storage = makeStorage();
  const made = added(
    addComment("t1", { ...comment(), text: "  First  " }, { storage, now: 10 }),
  );
  assert.equal(made.text, "First");
  addComment("t2", comment(), { storage, now: 11 });
  const raw = storage.getItem(COMMENTS_STORAGE_KEY);
  assert.ok(raw);
  // A reload reads the same back.
  assert.deepEqual(parseStoredComments(raw).t1.comments, [made]);
  assert.deepEqual(threadComments("t1", storage), [made]);
  assert.equal(threadComments("t1", storage), threadComments("t1", storage));

  editComment("t1", made.id, "Second", { storage });
  assert.equal(threadComments("t1", storage)[0].text, "Second");
  removeComments("t1", [made.id], storage);
  assert.deepEqual(threadComments("t1", storage), []);
  deleteThreadComments("t2", storage);
  assert.equal(storage.getItem(COMMENTS_STORAGE_KEY), null);
});

test(`storage: at most ${MAX_THREAD_COMMENTS} comments a thread and ${MAX_COMMENT_THREADS} threads; a comment's text is cut at ${MAX_COMMENT_CHARS} characters; what is not a comment is dropped`, () => {
  const storage = makeStorage();
  for (let i = 0; i < MAX_THREAD_COMMENTS; i++) {
    added(addComment("full", { ...comment(), text: `n${i}` }, { storage }));
  }
  assert.deepEqual(addComment("full", comment(), { storage }), {
    ok: false,
    reason: "full",
  });
  assert.equal(threadComments("full", storage).length, MAX_THREAD_COMMENTS);

  const many = makeStorage();
  for (let i = 0; i <= MAX_COMMENT_THREADS; i++) {
    addComment(`t${i}`, comment(), { storage: many, now: 1000 + i });
  }
  const kept = parseStoredComments(many.getItem(COMMENTS_STORAGE_KEY));
  assert.equal(Object.keys(kept).length, MAX_COMMENT_THREADS);
  assert.equal("t0" in kept, false, "the thread changed longest ago goes");

  const long = added(
    addComment(
      "long",
      { ...comment(), text: "x".repeat(MAX_COMMENT_CHARS + 10) },
      { storage },
    ),
  );
  assert.equal(long.text.length, MAX_COMMENT_CHARS);

  const parsed = parseStoredComments(
    JSON.stringify({
      t1: {
        updatedAt: 1,
        comments: [
          comment(),
          { ...comment({ id: "bad-side" }), side: "left" },
          comment({ id: "bad-quote", quote: ["only one"] }),
          comment({ id: "empty", text: "  " }),
          comment(),
        ],
      },
      t2: "nonsense",
    }),
  );
  assert.deepEqual(
    parsed.t1.comments.map((c) => c.id),
    ["c1"],
  );
  assert.equal("t2" in parsed, false);
  assert.deepEqual(parseStoredComments("{not json"), {});
});

test("storage: a write storage refuses is reported, and the comments stay as they were", () => {
  const storage = refusingStorage();
  storage.refuse = false;
  const first = added(addComment("t1", comment(), { storage }));
  storage.refuse = true;
  assert.deepEqual(addComment("t1", comment({ id: "x" }), { storage }), {
    ok: false,
    reason: "not-kept",
  });
  assert.equal(
    editComment("t1", first.id, "New words", { storage }),
    "not-kept",
  );
  assert.equal(
    reattachComment(
      "t1",
      first.id,
      { ...comment(), start: 1, end: 1, quote: ["const a = 1;"] },
      { storage },
    ),
    "not-kept",
  );
  assert.deepEqual(threadComments("t1", storage), [first]);
  // Kept again once storage takes it; a comment that is gone says so.
  storage.refuse = false;
  assert.equal(editComment("t1", first.id, "New words", { storage }), "kept");
  assert.equal(editComment("t1", "gone", "Words", { storage }), "missing");
  assert.equal(threadComments("t1", storage)[0].text, "New words");
});

test("storage: a new comment is checked against the diff shown now, so lines that changed since the box opened make it moved or detached", () => {
  const storage = makeStorage();
  const now = commentFiles(
    changesOf(
      gitFile("src/a.ts", [
        "@@ -1,3 +1,5 @@",
        "+// header",
        " const a = 1;",
        "-const b = 2;",
        "+const b = 3;",
        '+const c = "```";',
        " const d = 4;",
      ]),
    ),
  );
  const moved = added(addComment("t1", comment(), { storage, check: now }));
  assert.deepEqual([moved.start, moved.end, moved.moved], [3, 4, true]);
  const gone = added(
    addComment("t1", comment(), { storage, check: new Map() }),
  );
  assert.equal(gone.detached, true);
  assert.deepEqual([gone.start, gone.quote], [2, comment().quote]);
});

test("storage: the send's acknowledgement removes only the comments unchanged since the message was composed", () => {
  const storage = makeStorage();
  const a = added(addComment("t1", { ...comment(), text: "One" }, { storage }));
  const b = added(addComment("t1", { ...comment(), text: "Two" }, { storage }));
  const sent = threadComments("t1", storage);
  // While the send is on its way, the owner edits the second comment.
  editComment("t1", b.id, "Two, said better", { storage });
  removeSentComments("t1", sent, storage);
  const left = threadComments("t1", storage);
  assert.deepEqual(
    left.map((c) => [c.id, c.text]),
    [[b.id, "Two, said better"]],
  );
  assert.ok(!left.some((c) => c.id === a.id));
});

test("storage: a new changes.get answer checks the thread's comments again", () => {
  const storage = makeStorage();
  addComment("t1", comment(), { storage });
  reanchorThreadComments(
    "t1",
    changesOf(gitFile("src/a.ts", ["@@ -1 +1 @@", "-old", "+new"])),
    storage,
  );
  assert.equal(threadComments("t1", storage)[0].detached, true);
});

// ---------------------------------------------------------------------------------------------
// The page

const NOW = Date.now();

function makeThread(overrides: Partial<Thread> = {}): Thread {
  return {
    id: "t1",
    projectId: "p1",
    agent: "codex",
    title: "Tidy the constants",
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
        { mode: "read", by: "sandbox" },
        { mode: "edit", by: "sandbox" },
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

/** An engine with one thread whose changes can be swapped; sends are recorded, and refused while
 * `refuseSend` says so. */
function makeClient(diff: string) {
  let seq = 1;
  let changes = changesOf(diff);
  let refuseSend: string | undefined;
  let failChanges = false;
  let changesAsked = 0;
  let hold: Promise<void> | undefined;
  let thread = makeThread();
  const sent: Array<SessionsMethods["thread.send"]["params"]> = [];
  const removed: string[] = [];
  const listeners = new Set<(batch: Batch) => void>();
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
      const answer = (value: unknown) => value as SessionsMethods[M]["result"];
      switch (method) {
        case "state.get":
          return answer({
            projects: [
              {
                id: "p1",
                path: "/Users/alice/app",
                name: "app",
                phone: false,
                createdAt: 0,
              } satisfies Project,
            ],
            threads: [thread],
            cursor: { epoch: "e1", seq },
          });
        case "agents.get":
          return answer({ agents: [makeAgent("codex")] });
        case "models.get":
          return answer({
            models: [
              {
                id: "fake",
                name: "Fake",
                efforts: [],
                isDefault: true,
                variants: [],
              },
            ],
          });
        case "limits.get":
          return answer({ limits: [] });
        case "thread.open":
          return answer({
            thread,
            items: [],
            queued: [],
            more: false,
            cursor: { epoch: "e1", seq },
          });
        case "changes.get":
          changesAsked += 1;
          if (failChanges) throw new SessionsError("internal", "No changes.");
          return answer(changes);
        case "thread.send": {
          const p = params as SessionsMethods["thread.send"]["params"];
          if (hold) await hold;
          if (refuseSend) throw new SessionsError("internal", refuseSend);
          sent.push(p);
          thread = { ...thread, updatedAt: Date.now() };
          return answer({
            message: {
              id: p.clientMsgId,
              threadId: "t1",
              text: p.text,
              attachments: [],
              options: { access: "edit" },
              state: "queued",
              createdAt: Date.now(),
            },
          });
        }
        case "thread.remove": {
          const p = params as SessionsMethods["thread.remove"]["params"];
          removed.push(p.id);
          emit({ op: "thread-remove", id: p.id });
          return answer({});
        }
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
    sent,
    removed,
    setDiff(next: string) {
      changes = changesOf(next);
    },
    refuse(message: string | undefined) {
      refuseSend = message;
    },
    failChanges(fail: boolean) {
      failChanges = fail;
    },
    changesAsked: () => changesAsked,
    /** Holds the next sends until the returned function is called. */
    holdSends(): () => void {
      let release = () => {};
      hold = new Promise<void>((resolve) => {
        release = () => {
          hold = undefined;
          resolve();
        };
      });
      return release;
    },
  };
}

const views = importWithDocument(() =>
  Promise.all([
    import("../src/sessions/view/ThreadView"),
    import("../src/sessions/view/ChangesPanel"),
  ]),
);

/** The thread and its Changes panel side by side, as the page lays them out. */
async function mountPage(client: SessionsClient, storage?: Storage) {
  const [{ ThreadView }, { ChangesPanel }] = await views;
  const env = mountRadixDom({ storage });
  const store = createSessionsStore(client);
  await store.start();
  await store.openThread("t1");
  store.setChangesOpen("t1", true);
  const { createRoot } = await import("react-dom/client");
  const root = createRoot(env.rootEl as unknown as Element);
  const settle = async () => {
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 5));
    });
  };
  await act(async () => {
    root.render(
      createElement(
        I18nContext.Provider,
        { value: i18nValue("en") },
        createElement(
          SessionsProvider,
          { store },
          createElement(
            Fragment,
            null,
            createElement(ThreadView),
            createElement(ChangesPanel, { threadId: "t1", onClose() {} }),
          ),
        ),
      ),
    );
  });
  await settle();
  const all = () => collect(env.body);
  const slot = (name: string, within: Fake = env.body) =>
    find(within, (n) => attr(n, "data-slot") === name);
  const slots = (name: string) =>
    all().filter((n) => attr(n, "data-slot") === name);
  const byLabel = (label: string) =>
    all().find((n) => attr(n, "aria-label") === label);
  const click = async (
    node: Fake | undefined,
    init: Record<string, unknown> = {},
  ) => {
    assert.ok(node, "element to click is on screen");
    await act(async () => {
      env.dispatch(node, "click", { detail: 1, ...init });
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
  };
  const tap = async (node: Fake | undefined) => {
    assert.ok(node, "element to tap is on screen");
    await act(async () => {
      env.dispatch(node, "pointerdown", { pointerType: "touch" });
      env.dispatch(node, "click", { detail: 1 });
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
  };
  const type = async (node: Fake | undefined, text: string) => {
    assert.ok(node, "field is on screen");
    await act(async () => {
      Object.assign(node, { value: text });
      env.dispatch(node, "input");
    });
  };
  const composer = () =>
    find(env.rootEl, (n) => attr(n, "id") === "sessions-composer")!;
  const send = async (text: string) => {
    await type(composer(), text);
    await act(async () => {
      env.dispatch(composer(), "keydown", { key: "Enter" });
      await new Promise((resolve) => setTimeout(resolve, 5));
    });
  };
  return {
    env,
    store,
    slot,
    slots,
    byLabel,
    click,
    tap,
    type,
    send,
    settle,
    async unmount() {
      await act(async () => root.unmount());
      env.uninstall();
      store.dispose();
    },
  };
}

/** Picks new lines 2–3 of src/a.ts and saves a comment on them. */
async function commentOnLines(
  view: Awaited<ReturnType<typeof mountPage>>,
  text: string,
) {
  await view.click(view.byLabel("New line 2"));
  await view.click(view.byLabel("New line 3"), { shiftKey: true });
  const bar = view.slot("comment-pick-bar")!;
  assert.match(textOf(bar), /new lines 2–3/);
  await view.click(view.slot("comment-start", bar));
  const box = view.byLabel("Comment on new lines 2–3");
  await view.type(box, text);
  await view.click(view.slot("comment-save"));
}

const SENT_BLOCK = [
  "Comments on lines of the diff (old: before the change, new: after it):",
  "",
  "1. `src/a.ts`, new lines 2–3",
  "````",
  "const b = 3;",
  'const c = "```";',
  "````",
  "> Use a constant here.",
].join("\n");

test("page: pick lines, comment, see the tray, and send: the message carries the comment after the text, and the comment goes", async () => {
  const script = makeClient(gitFile("src/a.ts", A_BODY));
  const view = await mountPage(script.client);
  try {
    // Only one line number is in the Tab order.
    const numbers = view.slots("line-pick");
    assert.equal(numbers.length, 5);
    assert.equal(numbers.filter((n) => attr(n, "tabindex") === "0").length, 1);
    assert.equal(attr(view.byLabel("Old line 2"), "aria-pressed"), "false");

    await commentOnLines(view, "Use a constant here.");
    const card = view.slot("diff-comment")!;
    assert.match(textOf(card), /Use a constant here\./);
    assert.ok(view.slot("comment-edit", card));
    assert.equal(view.slot("comment-pick-bar"), undefined, "the pick ended");
    const tray = view.slot("comment-tray")!;
    assert.match(textOf(tray), /1 comment goes with your next message/);
    assert.match(
      textOf(view.slot("tray-show", tray)),
      /src\/a\.ts.*new lines 2–3.*Use a constant here\./,
    );

    await view.send("Please fix");
    assert.equal(script.sent.length, 1);
    assert.equal(script.sent[0].text, `Please fix\n\n${SENT_BLOCK}`);
    assert.equal(
      view.slot("comment-tray"),
      undefined,
      "sent: the tray is empty",
    );
    assert.equal(view.slot("diff-comment"), undefined);
    assert.equal(threadComments("t1").length, 0);
  } finally {
    await view.unmount();
  }
});

test("page: comments alone can be sent; Edit changes the text and Remove drops one", async () => {
  const script = makeClient(gitFile("src/a.ts", A_BODY));
  const view = await mountPage(script.client);
  try {
    await commentOnLines(view, "First words");
    await view.click(view.slot("comment-edit"));
    await view.type(
      view.byLabel("Comment on new lines 2–3"),
      "Use a constant here.",
    );
    await view.click(view.slot("comment-save"));
    assert.match(textOf(view.slot("diff-comment")), /Use a constant here\./);

    // A second comment, removed from the tray.
    await view.click(view.byLabel("New line 1"));
    await view.click(view.slot("comment-start"));
    await view.type(view.byLabel("Comment on new line 1"), "Drop me");
    await view.click(view.slot("comment-save"));
    assert.match(
      textOf(view.slot("comment-tray")),
      /2 comments go with your next message/,
    );
    const second = view
      .slots("tray-comment")
      .find((n) => textOf(n).includes("Drop me"))!;
    await view.click(view.slot("tray-remove", second));
    assert.match(textOf(view.slot("comment-tray")), /1 comment goes/);

    // No text: Send is open and sends the block alone.
    const sendButton = view.slot("composer-send")!;
    assert.equal(attr(sendButton, "disabled"), undefined);
    await view.send("");
    assert.equal(script.sent[0]?.text, SENT_BLOCK);
  } finally {
    await view.unmount();
  }
});

test("page: on a touch screen a tap on a line number picks it and a tap on a second one extends the range", async () => {
  const script = makeClient(gitFile("src/a.ts", A_BODY));
  const view = await mountPage(script.client);
  try {
    await view.tap(view.byLabel("New line 1"));
    await view.tap(view.byLabel("New line 3"));
    assert.match(textOf(view.slot("comment-pick-bar")), /new lines 1–3/);
    assert.equal(attr(view.byLabel("New line 2"), "aria-pressed"), "true");
    assert.equal(attr(view.byLabel("Old line 2"), "aria-pressed"), "false");
    // A plain click on a picked single line takes the pick away; here a new one starts.
    await view.click(view.byLabel("Old line 2"));
    assert.match(textOf(view.slot("comment-pick-bar")), /old line 2/);
    await view.click(view.byLabel("Old line 2"));
    assert.equal(view.slot("comment-pick-bar"), undefined);
  } finally {
    await view.unmount();
  }
});

test("page: by keyboard, Shift with an arrow or Enter extends the pick from a line number, the arrows move the one Tab stop, and Escape drops the pick", async () => {
  const script = makeClient(gitFile("src/a.ts", A_BODY));
  const view = await mountPage(script.client);
  const key = async (label: string, init: Record<string, unknown>) => {
    const node = view.byLabel(label);
    assert.ok(node, label);
    await act(async () => {
      view.env.dispatch(node, "keydown", init);
    });
  };
  try {
    assert.equal(attr(view.byLabel("New line 1"), "tabindex"), "0");
    await key("New line 1", { key: "ArrowDown" });
    assert.equal(attr(view.byLabel("Old line 2"), "tabindex"), "0");
    assert.equal(attr(view.byLabel("New line 1"), "tabindex"), "-1");
    assert.equal(
      view.slot("comment-pick-bar"),
      undefined,
      "moving picks nothing",
    );

    // Shift+Arrow from a line starts a pick there and extends it, on its side only: old line 2
    // is the other side, so the pick stays on new line 1 until the next new line.
    await key("New line 1", { key: "ArrowDown", shiftKey: true });
    assert.match(textOf(view.slot("comment-pick-bar")), /new line 1/);
    assert.equal(attr(view.byLabel("Old line 2"), "aria-pressed"), "false");
    await key("Old line 2", { key: "ArrowDown", shiftKey: true });
    assert.match(textOf(view.slot("comment-pick-bar")), /new lines 1–2/);
    await key("New line 4", { key: "Enter", shiftKey: true });
    assert.match(textOf(view.slot("comment-pick-bar")), /new lines 1–4/);
    await key("New line 4", { key: "Escape" });
    assert.equal(view.slot("comment-pick-bar"), undefined);
  } finally {
    await view.unmount();
  }
});

test("page: a comment whose lines changed is listed at the top of Changes and in the tray; Send asks first; Reattach takes new lines and quote", async () => {
  const script = makeClient(gitFile("src/a.ts", A_BODY));
  const view = await mountPage(script.client);
  try {
    await commentOnLines(view, "Use a constant here.");
    // The agent changes the file: the commented lines are gone.
    script.setDiff(
      gitFile("src/a.ts", [
        "@@ -1,2 +1,2 @@",
        " const a = 1;",
        "-const b = 2;",
        "+const b = 30;",
      ]),
    );
    await act(async () => {
      await view.store.loadChanges("t1");
    });
    await view.settle();
    const list = view.slot("comments-detached")!;
    assert.match(textOf(list), /Comments whose lines changed/);
    assert.match(textOf(list), /src\/a\.ts.*new lines 2–3/);
    assert.match(
      textOf(view.slot("detached-quote", list)),
      /const b = 3;\nconst c = "```";/,
    );
    assert.equal(view.slot("diff-comment"), undefined);
    const trayItem = view.slot("tray-comment")!;
    assert.equal(attr(trayItem, "data-detached"), "true");
    assert.match(textOf(trayItem), /Lines changed/);

    // Send asks before anything goes.
    await view.send("Please fix");
    assert.equal(script.sent.length, 0);
    const ask = view.slot("comment-ask")!;
    assert.match(
      textOf(ask),
      /1 comment lost its lines: reattach or remove it, or send it as it was\./,
    );

    // Reattach: the next picked lines become its own.
    await view.click(view.slot("detached-reattach", list));
    assert.match(
      textOf(view.slot("reattach-hint")),
      /Pick the lines for this comment/,
    );
    await view.click(view.byLabel("New line 2"));
    await view.click(view.slot("comment-attach"));
    assert.equal(view.slot("comments-detached"), undefined);
    assert.equal(
      view.slot("comment-ask"),
      undefined,
      "nothing left to ask about",
    );
    const stored = threadComments("t1")[0];
    assert.deepEqual(
      [stored.start, stored.end, stored.quote, stored.detached],
      [2, 2, ["const b = 30;"], undefined],
    );
    assert.match(textOf(view.slot("diff-comment")), /Use a constant here\./);

    await view.send("Please fix");
    assert.equal(
      script.sent[0].text,
      [
        "Please fix",
        "",
        "Comments on lines of the diff (old: before the change, new: after it):",
        "",
        "1. `src/a.ts`, new line 2",
        "```",
        "const b = 30;",
        "```",
        "> Use a constant here.",
      ].join("\n"),
    );
  } finally {
    await view.unmount();
  }
});

test("page: a failed send keeps the comments; Send them as they were sends the old quote marked as older", async () => {
  const script = makeClient(gitFile("src/a.ts", A_BODY));
  const view = await mountPage(script.client);
  try {
    await commentOnLines(view, "Use a constant here.");
    script.setDiff(gitFile("src/a.ts", ["@@ -1 +1 @@", "-x", "+y"]));
    await act(async () => {
      await view.store.loadChanges("t1");
    });
    await view.settle();

    await view.send("Please fix");
    script.refuse("The engine is busy.");
    await view.click(view.slot("comment-send-as-were"));
    assert.equal(script.sent.length, 0);
    assert.match(textOf(view.slot("composer-error")), /The engine is busy\./);
    assert.equal(threadComments("t1").length, 1, "a failed send keeps them");
    assert.ok(view.slot("comment-tray"));

    script.refuse(undefined);
    await view.send("Please fix");
    await view.click(view.slot("comment-send-as-were"));
    assert.equal(
      script.sent[0]?.text,
      [
        "Please fix",
        "",
        "Comments on lines of the diff (old: before the change, new: after it):",
        "",
        "1. `src/a.ts`, new lines 2–3",
        "Quoted from an earlier version of the diff: these lines have changed since.",
        "````",
        "const b = 3;",
        'const c = "```";',
        "````",
        "> Use a constant here.",
      ].join("\n"),
    );
    assert.equal(threadComments("t1").length, 0);
  } finally {
    await view.unmount();
  }
});

test("page: a message over the limit with its comments says so and sends nothing", async () => {
  const script = makeClient(gitFile("src/a.ts", A_BODY));
  const view = await mountPage(script.client);
  try {
    await commentOnLines(view, "Use a constant here.");
    const body = "x".repeat(MAX_DRAFT_CHARS - 10);
    await view.send(body);
    assert.equal(script.sent.length, 0);
    const total = sendLength(`${body}\n\n${SENT_BLOCK}`);
    assert.equal(
      textOf(view.slot("composer-error")),
      `With its comments this message has ${total.toLocaleString("en")} characters; a message can have at most 20,000.`,
    );
    assert.equal(threadComments("t1").length, 1);
  } finally {
    await view.unmount();
  }
});

/** What a text box holds: typed into (`value`), or as React first drew it (`defaultValue`). */
function fieldValue(node: Fake | undefined): string | undefined {
  const box = node as unknown as { value?: string; defaultValue?: string };
  return box?.value ?? box?.defaultValue;
}

/** A diff of src/a.ts with a line added at the top: every new line one further down. */
const SHIFTED_BODY = [
  "@@ -1,3 +1,5 @@",
  "+// header",
  " const a = 1;",
  "-const b = 2;",
  "+const b = 3;",
  '+const c = "```";',
  " const d = 4;",
];

/** The agent changes the file and the panel reads the changes again. */
async function changeDiff(
  view: Awaited<ReturnType<typeof mountPage>>,
  script: ReturnType<typeof makeClient>,
  body: string[],
) {
  script.setDiff(gitFile("src/a.ts", body));
  await act(async () => {
    await view.store.loadChanges("t1");
  });
  await view.settle();
}

test("page: the diff changing while the box is open never changes the lines the comment was written for", async () => {
  const script = makeClient(gitFile("src/a.ts", A_BODY));
  const view = await mountPage(script.client);
  try {
    await view.click(view.byLabel("New line 2"));
    await view.click(view.byLabel("New line 3"), { shiftKey: true });
    await view.click(view.slot("comment-start"));
    const box = view.byLabel("Comment on new lines 2–3");
    await view.type(box, "Use a constant here.");

    // The agent adds a line at the top: the rows picked now hold other lines.
    await changeDiff(view, script, SHIFTED_BODY);
    const still = view.byLabel("Comment on new lines 2–3");
    assert.ok(still, "the box stays open, for the lines it was opened for");
    assert.equal(fieldValue(still), "Use a constant here.");
    // Its lines are marked where they are now.
    assert.equal(attr(view.byLabel("New line 3"), "aria-pressed"), "true");
    assert.equal(attr(view.byLabel("New line 4"), "aria-pressed"), "true");
    assert.equal(attr(view.byLabel("New line 2"), "aria-pressed"), "false");

    await view.click(view.slot("comment-save"));
    const [saved] = threadComments("t1");
    assert.deepEqual(
      [saved.text, saved.quote, saved.start, saved.end, saved.moved],
      [
        "Use a constant here.",
        ["const b = 3;", 'const c = "```";'],
        3,
        4,
        true,
      ],
    );
    assert.equal(view.slot("comment-editor"), undefined);

    // Opened again, and the lines go before Save: the comment is saved detached, its text kept.
    await view.click(view.byLabel("New line 1"));
    await view.click(view.slot("comment-start"));
    await view.type(view.byLabel("Comment on new line 1"), "And this one.");
    await changeDiff(view, script, ["@@ -1 +1 @@", "-x", "+y"]);
    await view.click(view.slot("comment-save"));
    const second = threadComments("t1").find((c) => c.text === "And this one.");
    assert.ok(second);
    assert.deepEqual(
      [second.detached, second.quote, second.start],
      [true, ["// header"], 1],
    );
  } finally {
    await view.unmount();
  }
});

test("page: a pick with no box open is cleared when its file's diff changes, and kept when it does not", async () => {
  const script = makeClient(gitFile("src/a.ts", A_BODY));
  const view = await mountPage(script.client);
  try {
    await view.click(view.byLabel("New line 2"));
    assert.ok(view.slot("comment-pick-bar"));
    // The same diff read again: the pick stays.
    await changeDiff(view, script, A_BODY);
    assert.match(textOf(view.slot("comment-pick-bar")), /new line 2/);

    await changeDiff(view, script, SHIFTED_BODY);
    assert.equal(view.slot("comment-pick-bar"), undefined);
    assert.equal(
      view.slots("line-pick").filter((n) => attr(n, "aria-pressed") === "true")
        .length,
      0,
    );
  } finally {
    await view.unmount();
  }
});

test("page: Send reads the changes again, even with the panel closed, and asks first about a comment that lost its lines", async () => {
  const script = makeClient(gitFile("src/a.ts", A_BODY));
  const view = await mountPage(script.client);
  try {
    await commentOnLines(view, "Use a constant here.");
    await act(async () => view.store.setChangesOpen("t1", false));
    // The agent changes the file while the panel is closed: nothing reads it yet.
    script.setDiff(gitFile("src/a.ts", ["@@ -1 +1 @@", "-x", "+y"]));
    const before = script.changesAsked();
    assert.equal(threadComments("t1")[0].detached, undefined);

    await view.send("Please fix");
    assert.equal(script.changesAsked(), before + 1, "Send read the changes");
    assert.equal(script.sent.length, 0, "nothing went");
    assert.equal(threadComments("t1")[0].detached, true);
    assert.match(
      textOf(view.slot("comment-ask")),
      /1 comment lost its lines: reattach or remove it, or send it as it was\./,
    );
  } finally {
    await view.unmount();
  }
});

test("page: when the read at Send fails, the comments go with their lines as they are", async () => {
  const script = makeClient(gitFile("src/a.ts", A_BODY));
  const view = await mountPage(script.client);
  try {
    await commentOnLines(view, "Use a constant here.");
    script.failChanges(true);
    await view.send("Please fix");
    assert.equal(script.sent.length, 1);
    assert.equal(script.sent[0].text, `Please fix\n\n${SENT_BLOCK}`);
    assert.equal(threadComments("t1").length, 0);
  } finally {
    await view.unmount();
  }
});

test("page: a comment storage refuses keeps its box open with its text and says it could not be kept; Edit and Attach here say so too", async () => {
  const storage = refusingStorage();
  storage.refuse = false;
  const script = makeClient(gitFile("src/a.ts", A_BODY));
  const view = await mountPage(script.client, storage);
  const notKept =
    "Relay could not save the comment: this page’s storage is full or unavailable.";
  try {
    await view.click(view.byLabel("New line 2"));
    await view.click(view.slot("comment-start"));
    await view.type(view.byLabel("Comment on new line 2"), "Keep me.");
    storage.refuse = true;
    await view.click(view.slot("comment-save"));
    const box = view.byLabel("Comment on new line 2");
    assert.ok(box, "the box stays open");
    assert.equal(fieldValue(box), "Keep me.");
    assert.equal(textOf(view.slot("comment-not-kept")), notKept);
    assert.equal(attr(view.slot("comment-not-kept"), "role"), "alert");
    assert.equal(threadComments("t1").length, 0);

    // Storage takes it again: Save keeps it.
    storage.refuse = false;
    await view.click(view.slot("comment-save"));
    assert.equal(view.slot("comment-editor"), undefined);
    assert.equal(threadComments("t1")[0].text, "Keep me.");

    // Edit refused: the box stays with the new text.
    await view.click(view.slot("comment-edit"));
    await view.type(view.byLabel("Comment on new line 2"), "Better words.");
    storage.refuse = true;
    await view.click(view.slot("comment-save"));
    assert.equal(
      fieldValue(view.byLabel("Comment on new line 2")),
      "Better words.",
    );
    assert.equal(textOf(view.slot("comment-not-kept")), notKept);
    assert.equal(threadComments("t1")[0].text, "Keep me.");
    await view.click(view.slot("comment-cancel"));

    // Reattach refused: the pick stays and says so.
    storage.refuse = false;
    await changeDiff(view, script, ["@@ -1 +1 @@", "-x", "+y"]);
    await view.click(view.slot("detached-reattach"));
    await view.click(view.byLabel("New line 1"));
    storage.refuse = true;
    await view.click(view.slot("comment-attach"));
    assert.ok(view.slot("comment-pick-bar"));
    assert.equal(textOf(view.slot("comment-not-kept")), notKept);
    assert.equal(threadComments("t1")[0].detached, true);
  } finally {
    await view.unmount();
  }
});

test("page: when storage cannot keep the moved lines, the panel, the tray and Send still go by the diff shown", async () => {
  const storage = refusingStorage();
  storage.refuse = false;
  const script = makeClient(gitFile("src/a.ts", A_BODY));
  const view = await mountPage(script.client, storage);
  try {
    await commentOnLines(view, "Use a constant here.");
    storage.refuse = true;
    await changeDiff(view, script, SHIFTED_BODY);
    assert.equal(threadComments("t1")[0].start, 2, "storage kept the old one");
    assert.match(textOf(view.slot("diff-comment")), /new lines 3–4/);
    assert.ok(view.slot("comment-moved"));
    assert.match(textOf(view.slot("comment-tray")), /3–4/);

    await view.send("Please fix");
    assert.match(script.sent[0].text, /`src\/a\.ts`, new lines 3–4/);

    // The lines go: the comment is listed as detached, and Send asks first.
    await changeDiff(view, script, ["@@ -1 +1 @@", "-x", "+y"]);
    assert.equal(view.slot("diff-comment"), undefined);
    assert.ok(view.slot("detached-comment"));
    await view.send("Again");
    assert.equal(script.sent.length, 1);
    assert.ok(view.slot("comment-ask"));
  } finally {
    await view.unmount();
  }
});

test("page: ⌘Enter in a comment box saves its text, and with none does nothing: it never sends the message; an input method's keys are its own", async () => {
  const script = makeClient(gitFile("src/a.ts", A_BODY));
  const view = await mountPage(script.client);
  /** A key in the box; whether it was kept from the page. */
  const key = async (init: Record<string, unknown>) => {
    let prevented = false;
    let stopped = false;
    await act(async () => {
      view.env.dispatch(view.byLabel("Comment on new line 2")!, "keydown", {
        ...init,
        preventDefault: () => (prevented = true),
        stopPropagation: () => (stopped = true),
      });
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    return prevented && stopped;
  };
  try {
    await view.click(view.byLabel("New line 2"));
    await view.click(view.slot("comment-start"));
    for (const mod of [{ metaKey: true }, { ctrlKey: true }]) {
      assert.ok(
        await key({ key: "Enter", ...mod }),
        "the page's Send does not take it",
      );
    }
    assert.ok(view.slot("comment-editor"), "nothing to save: it stays");

    await view.type(view.byLabel("Comment on new line 2"), "こんにちは");
    for (const init of [{ isComposing: true }, { keyCode: 229 }]) {
      await key({ key: "Escape", ...init });
      await key({ key: "Enter", metaKey: true, ...init });
    }
    assert.ok(
      view.slot("comment-editor"),
      "the composition's keys are its own",
    );
    assert.equal(threadComments("t1").length, 0);

    await key({ key: "Enter", metaKey: true });
    assert.equal(view.slot("comment-editor"), undefined);
    assert.equal(threadComments("t1")[0].text, "こんにちは");

    // Edit while another box is open: the box it opens takes the focus.
    await view.click(view.byLabel("New line 1"));
    await view.click(view.slot("comment-start"));
    assert.ok(view.byLabel("Comment on new line 1"));
    await view.click(view.slot("comment-edit"));
    assert.ok(
      view.env.activeElement() === view.byLabel("Comment on new line 2"),
    );
    assert.equal(script.sent.length, 0);
  } finally {
    await view.unmount();
  }
});

test("page: a file that comes before it in the list keeps the box open in its block with its text, and the focus where it was", async () => {
  const file = (name: string) =>
    gitFile(`src/${name}.ts`, ["@@ -1 +1 @@", "-x", "+y"]);
  // The fifth block: the last one open by itself.
  const rest = ["b", "c", "d", "e"].map(file).join("");
  const script = makeClient(rest + gitFile("src/f.ts", A_BODY));
  const view = await mountPage(script.client);
  try {
    await view.click(view.byLabel("New line 3"));
    await view.click(view.slot("comment-start"));
    const box = view.byLabel("Comment on new line 3");
    assert.ok(view.env.activeElement() === box, "opened: it takes the focus");
    await view.type(box, "Half written");
    const composer = find(
      view.env.rootEl,
      (n) => attr(n, "id") === "sessions-composer",
    )!;
    await act(async () => (composer.focus as () => void)());

    script.setDiff(file("a") + rest + gitFile("src/f.ts", A_BODY));
    await act(async () => {
      await view.store.loadChanges("t1");
    });
    await view.settle();
    assert.equal(
      fieldValue(view.byLabel("Comment on new line 3")),
      "Half written",
    );
    assert.ok(view.env.activeElement() === composer, "the focus stays");

    // Its file leaves the diff: the box moves to the top of the panel, without the focus.
    script.setDiff(rest);
    await act(async () => {
      await view.store.loadChanges("t1");
    });
    await view.settle();
    assert.ok(view.slot("comment-away"));
    assert.ok(view.env.activeElement() === composer, "the focus stays");
  } finally {
    await view.unmount();
  }
});

test("page: a comment edited while its send is on its way stays, with its new text, for the next message", async () => {
  const script = makeClient(gitFile("src/a.ts", A_BODY));
  const view = await mountPage(script.client);
  try {
    await commentOnLines(view, "Use a constant here.");
    const release = script.holdSends();
    await view.send("Please fix");
    assert.equal(script.sent.length, 0, "the send is on its way");
    // The owner edits the comment meanwhile.
    await view.click(view.slot("comment-edit"));
    await view.type(
      view.byLabel("Comment on new lines 2–3"),
      "Use a named constant.",
    );
    await view.click(view.slot("comment-save"));
    await act(async () => {
      release();
      await new Promise((resolve) => setTimeout(resolve, 5));
    });
    assert.equal(script.sent.length, 1);
    assert.equal(script.sent[0].text, `Please fix\n\n${SENT_BLOCK}`);
    const left = threadComments("t1");
    assert.deepEqual(
      left.map((c) => c.text),
      ["Use a named constant."],
    );
    assert.ok(view.slot("comment-tray"), "it waits for the next message");
  } finally {
    await view.unmount();
  }
});

test("page: a comment whose box is open when its send is accepted keeps the text in the box as a new comment", async () => {
  const script = makeClient(gitFile("src/a.ts", A_BODY));
  const view = await mountPage(script.client);
  try {
    await commentOnLines(view, "Use a constant here.");
    const release = script.holdSends();
    await view.send("Please fix");
    await view.click(view.slot("comment-edit"));
    await view.type(
      view.byLabel("Comment on new lines 2–3"),
      "One more thought.",
    );
    // Accepted with the box still open: the sent comment goes, the box and its text stay.
    await act(async () => {
      release();
      await new Promise((resolve) => setTimeout(resolve, 5));
    });
    assert.equal(script.sent.length, 1);
    const box = view.byLabel("Comment on new lines 2–3");
    assert.ok(box, "the box stays open");
    assert.equal(fieldValue(box), "One more thought.");
    await view.click(view.slot("comment-save"));
    assert.deepEqual(
      threadComments("t1").map((c) => [c.text, c.start, c.end]),
      [["One more thought.", 2, 3]],
    );
  } finally {
    await view.unmount();
  }
});

test("page: removing the thread drops its comments", async () => {
  const script = makeClient(gitFile("src/a.ts", A_BODY));
  const view = await mountPage(script.client);
  try {
    await commentOnLines(view, "Use a constant here.");
    assert.equal(threadComments("t1").length, 1);
    await act(async () => {
      await view.store.removeThread("t1");
    });
    assert.deepEqual(script.removed, ["t1"]);
    assert.equal(threadComments("t1").length, 0);
  } finally {
    await view.unmount();
  }
});
