// Stage 4h on the Sessions page: a local commit from the Changes panel. The page's helpers (each
// box, the paths a click sends, the box above the list, when Commit is enabled, the message's
// cleanup, what "What goes in" shows), the engine's sentences C1–C18, the demo engine's commits,
// the dialog over a scripted engine, the panel's Commit… and the line after a commit, the
// palette's entry, and what a device sees.

import assert from "node:assert/strict";
import test from "node:test";
import { act, createElement } from "react";
import type {
  Changes,
  CommitFile,
  CommitPreview,
  SessionsMethods,
} from "../shared/sessions";
import { tFor } from "../shared/i18n/translate";
import "../shared/i18n/catalogs/all";
import { I18nContext } from "../src/data/i18n";
import { createDemoClient } from "../src/sessions/client/demo";
import {
  DEMO_COMMIT_THREAD,
  DEMO_DETACHED_THREAD,
} from "../src/sessions/client/demo-commit";
import { DEMO_WORKTREE_THREAD } from "../src/sessions/client/demo-worktree";
import {
  SessionsError,
  type SessionsClient,
} from "../src/sessions/client/types";
import {
  COMMIT_SENTENCES,
  allBox,
  boxAction,
  boxClick,
  canCommit,
  canOfferCommit,
  cleanCommitMessage,
  commitBox,
  commitSubject,
  isEmptyCommitMessage,
  isLongCommitMessage,
  stagedEntries,
  type CommitSentenceId,
} from "../src/sessions/lib/commit";
import { engineText } from "../src/sessions/lib/engine-text";
import { PROJECT_DEFAULTS_STORAGE_KEY } from "../src/sessions/lib/pickers";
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

// ---------------------------------------------------------------- the helpers

const staged: CommitFile = {
  path: "a.ts",
  staged: "modified",
  added: 2,
  removed: 1,
};
const mixed: CommitFile = {
  path: "b.ts",
  staged: "modified",
  unstaged: "modified",
  added: 1,
  removed: 0,
};
const untracked: CommitFile = { path: "c.txt", unstaged: "untracked" };
const rename: CommitFile = {
  path: "src/new.ts",
  oldPath: "src/old.ts",
  staged: "renamed",
  added: 0,
  removed: 0,
};
const secret: CommitFile = {
  path: ".env",
  unstaged: "untracked",
  secret: true,
};
const filtered: CommitFile = {
  path: "art/hero.psd",
  unstaged: "modified",
  filtered: true,
};
const nested: CommitFile = {
  path: "vendor/kit/",
  unstaged: "untracked",
  nested: true,
};

test("a file's box is checked when all of it is staged, mixed with a part, empty with none", () => {
  assert.equal(commitBox(staged), "checked");
  assert.equal(commitBox(rename), "checked");
  assert.equal(commitBox(mixed), "mixed");
  assert.equal(commitBox(untracked), "empty");
  assert.equal(commitBox({ path: "d", unstaged: "deleted" }), "empty");
});

test("a click stages an empty box and the rest of a mixed one, and unstages a checked one", () => {
  assert.deepEqual(boxAction(untracked), { box: "empty", next: true });
  assert.deepEqual(boxAction(mixed), { box: "mixed", next: true });
  assert.deepEqual(boxAction(staged), { box: "checked", next: false });
  assert.deepEqual(boxClick(untracked), { paths: ["c.txt"], staged: true });
  assert.deepEqual(boxClick(mixed), { paths: ["b.ts"], staged: true });
  assert.deepEqual(boxClick(staged), { paths: ["a.ts"], staged: false });
});

test("a secret or filtered file is never staged: its box can only be unchecked, and says why", () => {
  assert.deepEqual(boxAction(secret), { box: "empty", why: "secret" });
  assert.equal(boxClick(secret), undefined);
  assert.deepEqual(
    boxAction({ ...secret, staged: "added", unstaged: undefined }),
    {
      box: "checked",
      next: false,
      why: "secret",
    },
  );
  // A mixed secret can only be taken out.
  assert.deepEqual(
    boxAction({ ...secret, staged: "modified", unstaged: "modified" }),
    {
      box: "mixed",
      next: false,
      why: "secret",
    },
  );
  assert.deepEqual(boxAction(filtered), { box: "empty", why: "filtered" });
  assert.equal(boxClick(filtered), undefined);
  assert.deepEqual(
    boxClick({ ...filtered, staged: "modified", unstaged: undefined }),
    { paths: ["art/hero.psd"], staged: false },
  );
});

test("another repository inside this one is never staged: its box cannot change, and the box above the list leaves it out", () => {
  assert.deepEqual(boxAction(nested), { box: "empty", why: "nested" });
  assert.equal(boxClick(nested), undefined);
  assert.deepEqual(allBox([untracked, nested]), {
    box: "empty",
    click: { paths: ["c.txt"], staged: true },
  });
  assert.deepEqual(allBox([nested]), { box: "empty" });
  // Every file that may be staged is: checked, and a click unstages them, not the nested one.
  assert.deepEqual(allBox([staged, nested]), {
    box: "checked",
    click: { paths: ["a.ts"], staged: false },
  });
});

test("unstaging a staged rename sends its path and its old path; staging sends the path alone", () => {
  assert.deepEqual(boxClick(rename), {
    paths: ["src/new.ts", "src/old.ts"],
    staged: false,
  });
  // Once unstaged, git lists the two sides; each is staged by its own path.
  assert.deepEqual(boxClick({ path: "src/new.ts", unstaged: "untracked" }), {
    paths: ["src/new.ts"],
    staged: true,
  });
  assert.deepEqual(boxClick({ path: "src/old.ts", unstaged: "deleted" }), {
    paths: ["src/old.ts"],
    staged: true,
  });
});

test("the box above the list: empty stages all it can, mixed stages the rest, checked unstages every staged part", () => {
  assert.deepEqual(allBox([untracked, secret, filtered]), {
    box: "empty",
    click: { paths: ["c.txt"], staged: true },
  });
  assert.deepEqual(allBox([staged, mixed, untracked, secret]), {
    box: "mixed",
    click: { paths: ["b.ts", "c.txt"], staged: true },
  });
  // Nothing left that may be staged: checked, and a click unstages, a rename by both paths.
  assert.deepEqual(allBox([staged, rename, secret, filtered]), {
    box: "checked",
    click: {
      paths: ["a.ts", "src/new.ts", "src/old.ts"],
      staged: false,
    },
  });
  // A staged secret goes out with the rest.
  const stagedSecret: CommitFile = {
    ...secret,
    staged: "added",
    unstaged: undefined,
  };
  assert.deepEqual(allBox([staged, stagedSecret]).click, {
    paths: ["a.ts", ".env"],
    staged: false,
  });
  // One path listed twice (a staged deletion, and the file untracked) is sent once.
  const deletion: CommitFile = { path: "cfg", staged: "deleted" };
  const again: CommitFile = { path: "cfg", unstaged: "untracked" };
  assert.deepEqual(allBox([deletion, again, untracked]).click, {
    paths: ["cfg", "c.txt"],
    staged: true,
  });
  assert.deepEqual(allBox([deletion, staged]).click, {
    paths: ["cfg", "a.ts"],
    staged: false,
  });
  // Only files Relay does not stage: nothing to do.
  assert.deepEqual(allBox([secret, filtered]), { box: "empty" });
  assert.deepEqual(allBox([]), { box: "empty" });
});

test("Commit is enabled with a staged file, no staged secret, a message, and nothing in flight", () => {
  assert.equal(canCommit([untracked], "Message", false), false);
  assert.equal(canCommit([staged], "", false), false);
  assert.equal(canCommit([staged], " \n\t\r\n", false), false);
  assert.equal(canCommit([staged], "Message", false), true);
  assert.equal(canCommit([staged], "Message", true), false);
  assert.equal(
    canCommit(
      [staged, { ...secret, staged: "added", unstaged: undefined }],
      "Message",
      false,
    ),
    false,
  );
  // A secret that is not staged does not stop it.
  assert.equal(canCommit([staged, secret], "Message", false), true);
});

test("a message over 64 KB in UTF-8 after cleanup is too long, and Commit waits for a shorter one", () => {
  const limit = 64 * 1024;
  // The cleaned message ends in a newline, which counts, as the engine counts it.
  assert.equal(isLongCommitMessage("x".repeat(limit - 1)), false);
  assert.equal(isLongCommitMessage("x".repeat(limit)), true);
  // Counted after cleanup: trailing spaces and empty lines do not count.
  assert.equal(
    isLongCommitMessage(`${"x".repeat(limit - 1)}${" ".repeat(500)}\n\n\n`),
    false,
  );
  // Counted in UTF-8 bytes: "é" is two.
  assert.equal(isLongCommitMessage("é".repeat(limit / 2)), true);
  assert.equal(isLongCommitMessage("é".repeat(limit / 2 - 1)), false);
  assert.equal(canCommit([staged], "x".repeat(limit + 1), false), false);
  assert.equal(canCommit([staged], "x".repeat(limit - 1), false), true);
});

test("What goes in names every staged file: a section with lines, else binary, a rename with the same content, empty, or cut", () => {
  const look = (patch: Partial<CommitPreview>): CommitPreview => ({
    identity: { name: "A", email: "a@example.com" },
    files: [],
    diff: "",
    hooks: [],
    fingerprint: "f",
    ...patch,
  });
  const files: CommitFile[] = [
    { path: "a.ts", staged: "modified", added: 1, removed: 0 },
    { path: "assets/logo.png", staged: "added" },
    { path: "data.csv", staged: "modified", added: 1, removed: 1 },
    {
      path: "docs/setup.md",
      oldPath: "docs/install.md",
      staged: "renamed",
      added: 0,
      removed: 0,
    },
    { path: "empty.txt", staged: "added", added: 0, removed: 0 },
    { path: "gone.txt", staged: "deleted", added: 0, removed: 0 },
    { path: "notes.txt", unstaged: "untracked" },
  ];
  const diff = [
    "diff --git a/a.ts b/a.ts",
    "index 1111111..2222222 100644",
    "--- a/a.ts",
    "+++ b/a.ts",
    "@@ -1 +1,2 @@",
    " keep",
    "+new",
    "diff --git a/assets/logo.png b/assets/logo.png",
    "new file mode 100644",
    "index 0000000..9f8e7d6",
    "Binary files /dev/null and b/assets/logo.png differ",
    // An attribute made it look binary; the engine adds its text diff after.
    "diff --git a/data.csv b/data.csv",
    "index 3333333..4444444 100644",
    "Binary files a/data.csv and b/data.csv differ",
    "diff --git a/data.csv b/data.csv",
    "index 3333333..4444444 100644",
    "--- a/data.csv",
    "+++ b/data.csv",
    "@@ -1 +1 @@",
    "-a,b",
    "+a,c",
    "diff --git a/docs/install.md b/docs/setup.md",
    "similarity index 100%",
    "rename from docs/install.md",
    "rename to docs/setup.md",
    "diff --git a/empty.txt b/empty.txt",
    "new file mode 100644",
    "index 0000000..e69de29",
    "diff --git a/gone.txt b/gone.txt",
    "deleted file mode 100644",
    "index e69de29..0000000",
    "",
  ].join("\n");
  const entries = stagedEntries(look({ files, diff }));
  assert.deepEqual(
    entries.map((entry) =>
      entry.kind === "diff"
        ? [entry.path, "diff", entry.file.added, entry.file.removed]
        : [entry.path, entry.why, entry.oldPath ?? "-"],
    ),
    [
      ["a.ts", "diff", 1, 0],
      ["assets/logo.png", "binary", "-"],
      // Only the section with lines.
      ["data.csv", "diff", 1, 1],
      ["docs/setup.md", "renamed", "docs/install.md"],
      ["empty.txt", "empty", "-"],
      ["gone.txt", "empty", "-"],
    ],
  );
  // A staged file the diff has no section for: from its listing, or cut when the diff was cut.
  const missing: CommitFile[] = [
    { path: "a.bin", staged: "modified" },
    {
      path: "new.md",
      oldPath: "old.md",
      staged: "renamed",
      added: 0,
      removed: 0,
    },
    { path: "e.txt", staged: "added", added: 0, removed: 0 },
  ];
  assert.deepEqual(
    stagedEntries(look({ files: missing })).map((entry) => [
      entry.path,
      entry.kind === "named" ? entry.why : "diff",
    ]),
    [
      ["a.bin", "binary"],
      ["new.md", "renamed"],
      ["e.txt", "empty"],
    ],
  );
  assert.deepEqual(
    stagedEntries(look({ files: missing, diffCut: true })).map((entry) =>
      entry.kind === "named" ? entry.why : "diff",
    ),
    ["cut", "cut", "cut"],
  );
  // Nothing staged: nothing in it.
  assert.deepEqual(stagedEntries(look({ files: [files[6]!] })), []);
});

test("the message is cleaned as the engine cleans it, so an empty one is empty on both sides", () => {
  assert.equal(cleanCommitMessage(""), "");
  assert.equal(cleanCommitMessage(" \t\r\n\n  \n"), "");
  assert.equal(
    cleanCommitMessage("\n\nSubject  \r\n\n\n\nBody line\t\nsecond\n\n\n"),
    "Subject\n\nBody line\nsecond\n",
  );
  // Lines starting with "#" stay, and so does leading space on a line.
  assert.equal(
    cleanCommitMessage("# Title\n  indented"),
    "# Title\n  indented\n",
  );
  assert.equal(isEmptyCommitMessage("   "), true);
  assert.equal(isEmptyCommitMessage("#"), false);
  assert.equal(commitSubject("One\nTwo\n"), "One");
  const long = "é".repeat(250);
  // 200 characters in all, as the engine's `cut_subject` gives them.
  assert.equal(commitSubject(`${long}\n`), `${"é".repeat(199)}…`);
  assert.equal(commitSubject(`${"é".repeat(200)}\n`), "é".repeat(200));
});

test("Commit… is offered only for a repository Changes read with a file in it", () => {
  const changes = (patch: Partial<Changes>): Changes => ({
    repository: true,
    hidden: false,
    files: [{ path: "a", status: "modified" }],
    diff: "",
    truncated: false,
    ...patch,
  });
  assert.equal(canOfferCommit(changes({})), true);
  assert.equal(canOfferCommit(changes({ files: [] })), false);
  assert.equal(canOfferCommit(changes({ repository: false })), false);
  assert.equal(canOfferCommit(changes({ hidden: true })), false);
  assert.equal(canOfferCommit(undefined), false);
});

test("the engine's sentences C1–C18 read in the page's words, in English and in Turkish", () => {
  const ids = Object.keys(COMMIT_SENTENCES) as CommitSentenceId[];
  assert.equal(ids.length, 18);
  for (const id of ids) {
    const sentence = COMMIT_SENTENCES[id];
    const english = engineText(sentence, en, "en");
    const turkish = engineText(sentence, tr, "tr");
    // Each is known: the Turkish words are not the engine's.
    assert.notEqual(turkish, sentence, id);
    // The English words are the engine's, but C1 says "this computer" as the page does.
    if (id === "C1") {
      assert.equal(english, "Commits are made only on this computer.");
    } else {
      assert.equal(english, sentence, id);
    }
  }
  assert.equal(
    engineText(COMMIT_SENTENCES.C6, tr, "tr"),
    "Sen baktıktan sonra dosyalar değişti. Onları yeniden kontrol et.",
  );
  assert.equal(
    engineText(COMMIT_SENTENCES.C11, tr, "tr"),
    "Relay, gizli bilgi tutuyor gibi görünen dosyaları hazırlık alanına almaz.",
  );
  assert.equal(
    COMMIT_SENTENCES.C18,
    "Relay does not commit submodules or repositories inside this one. Commit them with git.",
  );
  assert.equal(
    engineText(COMMIT_SENTENCES.C18, tr, "tr"),
    "Relay alt modülleri ve bu deponun içindeki depoları commit’lemez. Onları git ile commit’le.",
  );
});

// ---------------------------------------------------------------- the demo engine

const rejectsWith =
  (message: string, code?: string) =>
  (error: unknown): boolean => {
    assert.ok(error instanceof SessionsError, String(error));
    assert.equal(error.message, message);
    if (code) assert.equal(error.code, code);
    return true;
  };

test("the demo's detached session has no branch, before the commit dialog is opened and after", async () => {
  const demo = createDemoClient({ stepMs: 0 });
  try {
    const threadId = DEMO_DETACHED_THREAD;
    const branch = async (id: string) =>
      (await demo.call("changes.summary", { threadId: id })).branch;
    assert.equal(await branch(threadId), undefined);
    const { preview } = await demo.call("commit.preview", { threadId });
    assert.equal(preview.branch, undefined);
    assert.ok(!preview.defaultBranch);
    assert.equal(await branch(threadId), undefined);
    assert.equal(await branch(DEMO_COMMIT_THREAD), "main");
  } finally {
    demo.shutdown();
  }
});

test("the demo's commit thread lists a file of every kind, and Changes say the same files", async () => {
  const demo = createDemoClient({ stepMs: 0 });
  try {
    const { preview } = await demo.call("commit.preview", {
      threadId: DEMO_COMMIT_THREAD,
    });
    assert.equal(preview.branch, "main");
    assert.equal(preview.defaultBranch, true);
    assert.deepEqual(preview.hooks, ["pre-commit", "commit-msg"]);
    assert.deepEqual(
      preview.files.map((file) => [
        file.path,
        file.staged ?? "-",
        file.unstaged ?? "-",
        file.secret
          ? "secret"
          : file.filtered
            ? "filtered"
            : file.nested
              ? "nested"
              : "",
      ]),
      [
        [".env.local", "-", "untracked", "secret"],
        ["assets/badge.png", "added", "-", ""],
        ["assets/hero.png", "-", "modified", "filtered"],
        // One path twice: its deletion staged (never a secret by name), and the file untracked.
        ["config/.env", "deleted", "-", ""],
        ["config/.env", "-", "untracked", "secret"],
        ["docs/security.md", "modified", "modified", ""],
        ["docs/setup.md", "renamed", "-", ""],
        ["notes/todo.txt", "-", "untracked", ""],
        ["src/lib/format-time.ts", "renamed", "-", ""],
        ["src/sessions/lib/retry.ts", "added", "-", ""],
        ["vendor/plugin-kit/", "-", "untracked", "nested"],
      ],
    );
    const byPath = (path: string) =>
      preview.files.find((file) => file.path === path);
    assert.equal(
      byPath("src/lib/format-time.ts")!.oldPath,
      "src/lib/time-format.ts",
    );
    assert.equal(byPath("docs/setup.md")!.oldPath, "docs/install.md");
    // The binary file has no counts; the rename that keeps its content has none to count.
    assert.equal(byPath("assets/badge.png")!.added, undefined);
    assert.deepEqual(
      [byPath("docs/setup.md")!.added, byPath("docs/setup.md")!.removed],
      [0, 0],
    );
    // What goes in names both.
    assert.deepEqual(
      stagedEntries(preview)
        .filter((entry) => entry.kind === "named")
        .map((entry) => [entry.path, entry.kind === "named" ? entry.why : ""]),
      [
        ["assets/badge.png", "binary"],
        ["docs/setup.md", "renamed"],
      ],
    );
    const changes = await demo.call("changes.get", {
      threadId: DEMO_COMMIT_THREAD,
    });
    assert.equal(changes.repository, true);
    assert.equal(changes.files.length, 11);
  } finally {
    demo.shutdown();
  }
});

test("the demo stages and unstages files, a rename by both paths, and moves the fingerprint on", async () => {
  const demo = createDemoClient({ stepMs: 0 });
  const threadId = DEMO_COMMIT_THREAD;
  try {
    const first = (await demo.call("commit.preview", { threadId })).preview;
    const split = (
      await demo.call("commit.stage", {
        threadId,
        paths: ["src/lib/format-time.ts", "src/lib/time-format.ts"],
        staged: false,
        fingerprint: first.fingerprint,
      })
    ).preview;
    assert.notEqual(split.fingerprint, first.fingerprint);
    assert.deepEqual(
      split.files
        .filter((file) => file.path.startsWith("src/lib/"))
        .map((file) => [file.path, file.staged ?? "-", file.unstaged ?? "-"]),
      [
        ["src/lib/format-time.ts", "-", "untracked"],
        ["src/lib/time-format.ts", "-", "deleted"],
      ],
    );
    const joined = (
      await demo.call("commit.stage", {
        threadId,
        paths: ["src/lib/format-time.ts", "src/lib/time-format.ts"],
        staged: true,
        fingerprint: split.fingerprint,
      })
    ).preview;
    assert.equal(
      joined.files.find((file) => file.path === "src/lib/format-time.ts")
        ?.staged,
      "renamed",
    );
    // The refusals, in the contract's words.
    await assert.rejects(
      demo.call("commit.stage", {
        threadId,
        paths: ["notes/todo.txt"],
        staged: true,
        fingerprint: first.fingerprint,
      }),
      rejectsWith(COMMIT_SENTENCES.C6, "invalid"),
    );
    for (const [paths, sentence] of [
      [["nowhere.txt"], COMMIT_SENTENCES.C6],
      [[".env.local"], COMMIT_SENTENCES.C11],
      [["assets/hero.png"], COMMIT_SENTENCES.C12],
      [["vendor/plugin-kit/"], COMMIT_SENTENCES.C18],
    ] as const) {
      await assert.rejects(
        demo.call("commit.stage", {
          threadId,
          paths: [...paths],
          staged: true,
          fingerprint: joined.fingerprint,
        }),
        rejectsWith(sentence, "invalid"),
      );
    }
  } finally {
    demo.shutdown();
  }
});

test("the demo acts on every entry of a path listed twice: staging its secret half is refused, unstaging its deletion puts the file back", async () => {
  const demo = createDemoClient({ stepMs: 0 });
  const threadId = DEMO_COMMIT_THREAD;
  try {
    const first = (await demo.call("commit.preview", { threadId })).preview;
    await assert.rejects(
      demo.call("commit.stage", {
        threadId,
        paths: ["config/.env"],
        staged: true,
        fingerprint: first.fingerprint,
      }),
      rejectsWith(COMMIT_SENTENCES.C11, "invalid"),
    );
    // Refused in the engine's order: another repository, then a secret, then a filtered file.
    const kinds = {
      nested: first.files.find((file) => file.nested)!.path,
      secret: "config/.env",
      filtered: first.files.find((file) => file.filtered)!.path,
    };
    for (const [paths, sentence] of [
      [[kinds.filtered, kinds.secret, kinds.nested], COMMIT_SENTENCES.C18],
      [[kinds.filtered, kinds.secret], COMMIT_SENTENCES.C11],
      [[kinds.filtered], COMMIT_SENTENCES.C12],
    ] as const)
      await assert.rejects(
        demo.call("commit.stage", {
          threadId,
          paths: [...paths],
          staged: true,
          fingerprint: first.fingerprint,
        }),
        rejectsWith(sentence, "invalid"),
      );
    // Committed with the deletion staged: the file on disk stays, untracked.
    const { commit } = await demo.call("commit.apply", {
      threadId,
      message: "Stop tracking the config",
      fingerprint: first.fingerprint,
    });
    assert.equal(commit.branch, "main");
    const after = (await demo.call("commit.preview", { threadId })).preview;
    assert.deepEqual(
      after.files
        .filter((file) => file.path === "config/.env")
        .map((file) => [file.staged ?? "-", file.unstaged ?? "-", file.secret]),
      [["-", "untracked", true]],
    );
  } finally {
    demo.shutdown();
  }
  const again = createDemoClient({ stepMs: 0 });
  try {
    const first = (await again.call("commit.preview", { threadId })).preview;
    const back = (
      await again.call("commit.stage", {
        threadId,
        paths: ["config/.env"],
        staged: false,
        fingerprint: first.fingerprint,
      })
    ).preview;
    assert.equal(
      back.files.some((file) => file.path === "config/.env"),
      false,
    );
  } finally {
    again.shutdown();
  }
});

test("the demo commits what is staged, drops it from Changes, and refuses as the contract says", async () => {
  const demo = createDemoClient({ stepMs: 0 });
  const threadId = DEMO_COMMIT_THREAD;
  try {
    let preview = (await demo.call("commit.preview", { threadId })).preview;
    await assert.rejects(
      demo.call("commit.apply", {
        threadId,
        message: " \n\t\n",
        fingerprint: preview.fingerprint,
      }),
      rejectsWith(COMMIT_SENTENCES.C8, "invalid"),
    );
    await assert.rejects(
      demo.call("commit.apply", {
        threadId,
        message: "x".repeat(64 * 1024 + 1),
        fingerprint: preview.fingerprint,
      }),
      rejectsWith(COMMIT_SENTENCES.C9, "invalid"),
    );
    await assert.rejects(
      demo.call("commit.apply", { threadId, message: "M", fingerprint: "old" }),
      rejectsWith(COMMIT_SENTENCES.C6, "invalid"),
    );
    // Nothing staged: C7.
    const all = preview.files.filter((file) => file.staged !== undefined);
    const none = (
      await demo.call("commit.stage", {
        threadId,
        paths: all.flatMap((file) =>
          file.oldPath ? [file.path, file.oldPath] : [file.path],
        ),
        staged: false,
        fingerprint: preview.fingerprint,
      })
    ).preview;
    await assert.rejects(
      demo.call("commit.apply", {
        threadId,
        message: "M",
        fingerprint: none.fingerprint,
      }),
      rejectsWith(COMMIT_SENTENCES.C7, "invalid"),
    );
    preview = (
      await demo.call("commit.stage", {
        threadId,
        paths: ["notes/todo.txt", "src/sessions/lib/retry.ts"],
        staged: true,
        fingerprint: none.fingerprint,
      })
    ).preview;
    const { commit } = await demo.call("commit.apply", {
      threadId,
      message: "Add the retry helper  \n\n",
      fingerprint: preview.fingerprint,
    });
    assert.equal(commit.subject, "Add the retry helper");
    assert.equal(commit.branch, "main");
    assert.equal(commit.short, commit.commit.slice(0, 7));
    const after = await demo.call("changes.get", { threadId });
    assert.deepEqual(
      after.files.map((file) => file.path),
      [
        ".env.local",
        "assets/badge.png",
        "assets/hero.png",
        "docs/install.md",
        "docs/security.md",
        "docs/setup.md",
        "src/lib/format-time.ts",
        "src/lib/time-format.ts",
        "vendor/plugin-kit/",
      ],
    );
    const next = (await demo.call("commit.preview", { threadId })).preview;
    assert.equal(next.head?.commit, commit.commit);
  } finally {
    demo.shutdown();
  }
});

test("the demo refuses a device with C1, a busy thread with C2, and the sentence a test asks for", async () => {
  const phone = createDemoClient({ stepMs: 0, desktop: false });
  try {
    await assert.rejects(
      phone.call("commit.preview", { threadId: DEMO_COMMIT_THREAD }),
      rejectsWith(COMMIT_SENTENCES.C1, "forbidden"),
    );
    await assert.rejects(
      phone.call("commit.apply", {
        threadId: DEMO_COMMIT_THREAD,
        message: "M",
        fingerprint: "f",
      }),
      rejectsWith(COMMIT_SENTENCES.C1, "forbidden"),
    );
  } finally {
    phone.shutdown();
  }
  const demo = createDemoClient({ stepMs: 0 });
  try {
    // "Choose cache backend" waits for an answer: its turn still runs.
    await assert.rejects(
      demo.call("commit.preview", { threadId: "demo-thread-question" }),
      rejectsWith(COMMIT_SENTENCES.C2, "busy"),
    );
    // A folder that is not a repository: the engine's folder check.
    await assert.rejects(
      demo.call("commit.preview", { threadId: "demo-thread-signed-out" }),
      rejectsWith(WORKTREE_SENTENCES.S1, "invalid"),
    );
    // A working copy commits on its own branch.
    const copy = (
      await demo.call("commit.preview", { threadId: DEMO_WORKTREE_THREAD })
    ).preview;
    assert.match(copy.branch ?? "", /^relay\//);
    assert.equal(copy.defaultBranch, undefined);
  } finally {
    demo.shutdown();
  }
  for (const refusal of ["C2", "C4", "C5", "C18"] as const) {
    const refusing = createDemoClient({ stepMs: 0, commitRefusal: refusal });
    try {
      await assert.rejects(
        refusing.call("commit.preview", { threadId: DEMO_COMMIT_THREAD }),
        rejectsWith(COMMIT_SENTENCES[refusal]),
      );
    } finally {
      refusing.shutdown();
    }
  }
});

// ---------------------------------------------------------------- the page

const views = importWithDocument(
  () => import("../src/sessions/view/SessionsPage"),
);

type Intercept = (
  method: keyof SessionsMethods,
  params: unknown,
  pass: () => Promise<unknown>,
) => Promise<unknown> | undefined;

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
  const page = {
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
    /** Opens the thread and its Changes panel. */
    async openChanges(id: string) {
      await page.openThread(id);
      await click(slot("changes-button"));
      assert.ok(slot("changes-panel"), "the panel opened");
    },
    /** Opens the thread, its Changes and the commit dialog. */
    async openDialog(id: string) {
      await page.openChanges(id);
      await click(slot("changes-commit"));
      assert.ok(slot("commit-dialog"), "the dialog opened");
    },
    /** The row of `path` in the dialog. */
    row(path: string) {
      return all("commit-file").find((n) => attr(n, "data-path") === path);
    },
    box(path: string) {
      const row = page.row(path);
      return row ? all("commit-box", row)[0] : undefined;
    },
    /** Ticks or clears a box, as a click does. */
    async tick(node: Fake | undefined) {
      assert.ok(node, "a box");
      await act(async () => {
        Object.assign(node, { checked: !node.checked });
        env.dispatch(node, "click", { detail: 1 });
      });
      await settle();
    },
    async type(text: string) {
      const area = slot("commit-message");
      assert.ok(area, "the message");
      await act(async () => {
        Object.assign(area, { value: text });
        env.dispatch(area, "input");
      });
      await settle();
    },
    button(label: string, within: Fake = env.body) {
      return collect(within).find(
        (n) => n.tagName === "button" && textOf(n).trim() === label,
      );
    },
    async unmount() {
      await act(async () => root.unmount());
      env.uninstall();
      demo.shutdown();
    },
  };
  return page;
}

const PREVIEW: CommitPreview = {
  branch: "main",
  defaultBranch: true,
  head: { commit: "a".repeat(40), short: "aaaaaaa", subject: "Before" },
  identity: { name: "Ada Lovelace", email: "ada@example.com" },
  files: [staged, mixed, untracked, rename, secret, filtered],
  diff: [
    "diff --git a/a.ts b/a.ts",
    "index 1111111..2222222 100644",
    "--- a/a.ts",
    "+++ b/a.ts",
    "@@ -1,2 +1,3 @@",
    "-old",
    "+new",
    "+more",
    " same",
    "diff --git a/b.ts b/b.ts",
    "index 3333333..4444444 100644",
    "--- a/b.ts",
    "+++ b/b.ts",
    "@@ -1 +1,2 @@",
    " keep",
    "+added",
    "",
  ].join("\n"),
  hooks: ["pre-commit", "commit-msg"],
  fingerprint: "f1",
};

/** Answers `commit.*` from a script; every other call goes to the demo. */
function scripted(script: {
  preview?: () => CommitPreview | Promise<CommitPreview>;
  stage?: (
    params: SessionsMethods["commit.stage"]["params"],
  ) => Promise<CommitPreview>;
  apply?: (
    params: SessionsMethods["commit.apply"]["params"],
  ) => Promise<SessionsMethods["commit.apply"]["result"]["commit"]>;
}): Intercept {
  return (method, params) => {
    if (method === "commit.preview") {
      return Promise.resolve(script.preview?.() ?? PREVIEW).then((preview) => ({
        preview,
      }));
    }
    if (method === "commit.stage" && script.stage) {
      return script
        .stage(params as SessionsMethods["commit.stage"]["params"])
        .then((preview) => ({ preview }));
    }
    if (method === "commit.apply" && script.apply) {
      return script
        .apply(params as SessionsMethods["commit.apply"]["params"])
        .then((commit) => ({ commit }));
    }
    return undefined;
  };
}

test("the dialog shows the title, the warnings, who commits, each file with its box and marks, the folded diff, the hooks and the note", async () => {
  const page = await mountPage({ intercept: scripted({}) });
  try {
    // A thread with a live working copy: the restore warning shows too.
    await page.openDialog(DEMO_WORKTREE_THREAD);
    const dialog = page.slot("commit-dialog")!;
    assert.match(textOf(dialog), /Commit to main/);
    assert.equal(
      textOf(page.slot("commit-default-branch")),
      "This commits straight to main, the repository’s main branch.",
    );
    assert.equal(page.slot("commit-detached"), undefined);
    assert.equal(
      textOf(page.slot("commit-live-copy")),
      "After this commit, earlier turns can no longer be undone with “Undo from here”.",
    );
    assert.equal(
      textOf(page.slot("commit-identity")),
      "As Ada Lovelace <ada@example.com>, from your git settings.",
    );
    assert.deepEqual(
      page
        .all("commit-file")
        .map((row) => [
          attr(row, "data-path"),
          attr(page.all("commit-box", row)[0], "data-box"),
          attr(page.all("commit-box", row)[0], "disabled") === "",
        ]),
      [
        ["a.ts", "checked", false],
        ["b.ts", "mixed", false],
        ["c.txt", "empty", false],
        ["src/new.ts", "checked", false],
        [".env", "empty", true],
        ["art/hero.psd", "empty", true],
      ],
    );
    assert.equal(
      textOf(page.slot("commit-sides", page.row("b.ts"))),
      "staged: modified · not staged: modified",
    );
    assert.equal(
      textOf(page.slot("commit-sides", page.row("src/new.ts"))),
      "staged: renamed from src/old.ts",
    );
    assert.equal(
      textOf(page.slot("commit-sides", page.row("c.txt"))),
      "not staged: not in git yet",
    );
    assert.equal(
      textOf(page.slot("commit-secret", page.row(".env"))),
      "Relay does not commit this file: it looks like it holds a secret.",
    );
    assert.equal(
      textOf(page.slot("commit-filtered", page.row("art/hero.psd"))),
      "git filters this file (for example Git LFS): stage it with git.",
    );
    // Lines of the staged part, read out for screen readers.
    assert.match(textOf(page.row("a.ts")), /Lines: 2 added, 1 removed/);
    assert.equal(attr(page.slot("commit-all"), "data-box"), "mixed");
    // What goes in: one folded block per staged file.
    const blocks = page.all("changes-file", page.slot("commit-diff"));
    assert.equal(blocks.length, 2);
    assert.ok(blocks.every((block) => attr(block, "data-state") === "closed"));
    assert.equal(page.slot("commit-diff-cut"), undefined);
    assert.equal(
      textOf(page.slot("commit-hooks")),
      "This repository has hooks git runs on commit: pre-commit, commit-msg. Relay does not run them; to run them, commit with git.",
    );
    assert.equal(
      textOf(page.slot("commit-note")),
      "Relay commits on this computer only. It does not push.",
    );
    // Something is staged, but no message yet.
    assert.equal(attr(page.slot("commit-confirm"), "disabled"), "");
    // The message starts empty, and has the focus.
    assert.equal(page.slot("commit-message")!.value ?? "", "");
    assert.equal(page.env.activeElement(), page.slot("commit-message"));
  } finally {
    await page.unmount();
  }
});

test("a detached HEAD is said in the title and a warning, and a cut diff says the list is complete", async () => {
  const detached: CommitPreview = {
    ...PREVIEW,
    defaultBranch: undefined,
    files: [untracked],
    diff: "",
    diffCut: true,
    hooks: [],
  };
  delete detached.branch;
  delete detached.defaultBranch;
  const page = await mountPage({
    intercept: scripted({ preview: () => detached }),
  });
  try {
    await page.openDialog(DEMO_COMMIT_THREAD);
    const title = collect(page.slot("commit-dialog")!).find(
      (n) => attr(n, "data-slot") === "dialog-title",
    );
    assert.equal(textOf(title).trim(), "Commit");
    assert.equal(
      textOf(page.slot("commit-detached")),
      "HEAD is detached: this commit will be on no branch. Make a branch with git to keep it.",
    );
    assert.equal(page.slot("commit-default-branch"), undefined);
    assert.equal(page.slot("commit-live-copy"), undefined);
    assert.equal(page.slot("commit-hooks"), undefined);
    assert.equal(textOf(page.slot("commit-none-staged")), "Nothing is staged.");
    assert.equal(
      textOf(page.slot("commit-diff-cut")),
      "The diff is too long to show in full; the list of files is complete.",
    );
    // Nothing staged: the focus starts on the first box.
    assert.equal(page.env.activeElement(), page.box("c.txt"));
  } finally {
    await page.unmount();
  }
});

test("a box sends commit.stage with its paths and the look's fingerprint, and the answer is the new look", async () => {
  const answers: CommitPreview[] = [
    {
      ...PREVIEW,
      files: [
        staged,
        mixed,
        { ...untracked, staged: "added", unstaged: undefined },
        rename,
        secret,
        filtered,
      ],
      fingerprint: "f2",
    },
    {
      ...PREVIEW,
      files: [
        staged,
        mixed,
        untracked,
        { path: "src/new.ts", unstaged: "untracked" },
        { path: "src/old.ts", unstaged: "deleted" },
        secret,
        filtered,
      ],
      fingerprint: "f3",
    },
  ];
  let release: (() => void) | undefined;
  const page = await mountPage({
    intercept: scripted({
      stage: async () => {
        await new Promise<void>((resolve) => {
          release = resolve;
        });
        return answers.shift()!;
      },
    }),
  });
  try {
    await page.openDialog(DEMO_COMMIT_THREAD);
    const box = page.box("c.txt")!;
    await act(async () => (box.focus as () => void)());
    await page.tick(box);
    // While the call is in flight the list is busy, and a box that can change stays enabled,
    // so the focus stays on it; a click then sends nothing.
    assert.equal(attr(page.slot("commit-list"), "aria-busy"), "true");
    assert.deepEqual(
      page.all("commit-box").map((n) => attr(n, "disabled") === ""),
      [false, false, false, false, true, true],
    );
    assert.equal(attr(page.slot("commit-all"), "disabled"), undefined);
    assert.equal(page.env.activeElement(), box);
    await page.tick(page.box("a.ts"));
    await page.tick(page.slot("commit-all"));
    assert.equal(page.methodCalls("commit.stage").length, 1);
    assert.equal(attr(page.box("a.ts"), "data-box"), "checked");
    await act(async () => release?.());
    await page.settle();
    assert.equal(attr(page.slot("commit-list"), "aria-busy"), undefined);
    assert.equal(attr(page.box("c.txt"), "data-box"), "checked");
    assert.equal(attr(page.box("c.txt"), "disabled"), undefined);
    assert.equal(page.env.activeElement(), page.box("c.txt"));
    await page.tick(page.box("src/new.ts"));
    await act(async () => release?.());
    await page.settle();
    assert.deepEqual(page.methodCalls("commit.stage"), [
      {
        threadId: DEMO_COMMIT_THREAD,
        paths: ["c.txt"],
        staged: true,
        fingerprint: "f1",
      },
      {
        threadId: DEMO_COMMIT_THREAD,
        paths: ["src/new.ts", "src/old.ts"],
        staged: false,
        fingerprint: "f2",
      },
    ]);
    assert.deepEqual(
      page.all("commit-file").map((row) => attr(row, "data-path")),
      [
        "a.ts",
        "b.ts",
        "c.txt",
        "src/new.ts",
        "src/old.ts",
        ".env",
        "art/hero.psd",
      ],
    );
    // A mixed box stages the rest; the box above the list stages every file that may be staged.
    answers.push(
      { ...PREVIEW, fingerprint: "f4" },
      { ...PREVIEW, fingerprint: "f5" },
    );
    await page.tick(page.box("b.ts"));
    await act(async () => release?.());
    await page.settle();
    await page.tick(page.slot("commit-all"));
    await act(async () => release?.());
    await page.settle();
    const sent = page.methodCalls("commit.stage") as Array<{
      paths: string[];
      staged: boolean;
    }>;
    assert.deepEqual(sent[2], {
      threadId: DEMO_COMMIT_THREAD,
      paths: ["b.ts"],
      staged: true,
      fingerprint: "f3",
    });
    assert.deepEqual(sent[3], {
      threadId: DEMO_COMMIT_THREAD,
      paths: ["b.ts", "c.txt"],
      staged: true,
      fingerprint: "f4",
    });
  } finally {
    await page.unmount();
  }
});

test("one path listed twice draws two rows, each with its own box, and each click sends the path", async () => {
  const deletion: CommitFile = {
    path: "config/.env",
    staged: "deleted",
    added: 0,
    removed: 1,
  };
  const twin: CommitFile = { path: "config/.env", unstaged: "untracked" };
  const page = await mountPage({
    intercept: scripted({
      preview: () => ({ ...PREVIEW, files: [deletion, twin, staged] }),
      stage: async () => ({ ...PREVIEW, files: [staged], fingerprint: "f2" }),
    }),
  });
  try {
    await page.openDialog(DEMO_COMMIT_THREAD);
    const rows = page
      .all("commit-file")
      .filter((row) => attr(row, "data-path") === "config/.env");
    assert.equal(rows.length, 2);
    assert.deepEqual(
      rows.map((row) => [
        attr(page.all("commit-box", row)[0], "data-box"),
        textOf(page.slot("commit-sides", row)),
      ]),
      [
        ["checked", "staged: deleted"],
        ["empty", "not staged: not in git yet"],
      ],
    );
    await page.tick(page.all("commit-box", rows[1])[0]);
    assert.deepEqual(page.methodCalls("commit.stage"), [
      {
        threadId: DEMO_COMMIT_THREAD,
        paths: ["config/.env"],
        staged: true,
        fingerprint: "f1",
      },
    ]);
    assert.deepEqual(
      page.all("commit-file").map((row) => attr(row, "data-path")),
      ["a.ts"],
    );
  } finally {
    await page.unmount();
  }
});

test("a staged secret can be unstaged and stops Commit; a filtered file cannot be staged", async () => {
  const stagedSecret: CommitFile = {
    ...secret,
    staged: "added",
    unstaged: undefined,
  };
  const page = await mountPage({
    intercept: scripted({
      preview: () => ({ ...PREVIEW, files: [staged, stagedSecret, filtered] }),
      stage: async () => ({
        ...PREVIEW,
        files: [staged, secret, filtered],
        fingerprint: "f2",
      }),
    }),
  });
  try {
    await page.openDialog(DEMO_COMMIT_THREAD);
    await page.type("Add the config");
    assert.equal(attr(page.box(".env"), "data-box"), "checked");
    assert.equal(attr(page.box(".env"), "disabled"), undefined);
    assert.equal(attr(page.box("art/hero.psd"), "disabled"), "");
    // A staged secret: no Commit.
    assert.equal(attr(page.slot("commit-confirm"), "disabled"), "");
    await page.tick(page.box(".env"));
    assert.deepEqual(page.methodCalls("commit.stage"), [
      {
        threadId: DEMO_COMMIT_THREAD,
        paths: [".env"],
        staged: false,
        fingerprint: "f1",
      },
    ]);
    // Out again: it cannot go back in, and Commit is enabled.
    assert.equal(attr(page.box(".env"), "data-box"), "empty");
    assert.equal(attr(page.box(".env"), "disabled"), "");
    assert.equal(attr(page.slot("commit-confirm"), "disabled"), undefined);
  } finally {
    await page.unmount();
  }
});

test("Commit waits for a staged file and a message that is more than spaces", async () => {
  const page = await mountPage({
    intercept: scripted({
      preview: () => ({ ...PREVIEW, files: [untracked], diff: "" }),
      stage: async () => ({
        ...PREVIEW,
        files: [{ ...untracked, staged: "added", unstaged: undefined }],
        fingerprint: "f2",
      }),
    }),
  });
  try {
    await page.openDialog(DEMO_COMMIT_THREAD);
    const confirm = () => attr(page.slot("commit-confirm"), "disabled");
    await page.type("A message");
    assert.equal(confirm(), "", "nothing staged");
    await page.tick(page.box("c.txt"));
    assert.equal(confirm(), undefined);
    await page.type("  \n\t \n");
    assert.equal(confirm(), "", "only spaces");
    await page.type("Ready");
    assert.equal(confirm(), undefined);
  } finally {
    await page.unmount();
  }
});

test("C6 looks again and says so above the list; another refusal says its sentence and keeps the message", async () => {
  let previews = 0;
  const refusals = [
    new SessionsError("invalid", COMMIT_SENTENCES.C6),
    new SessionsError("invalid", COMMIT_SENTENCES.C14),
  ];
  const page = await mountPage({
    intercept: scripted({
      preview: () => ({ ...PREVIEW, fingerprint: `look-${++previews}` }),
      apply: () => Promise.reject(refusals.shift()),
    }),
  });
  try {
    await page.openDialog(DEMO_COMMIT_THREAD);
    await page.type("Keep this message  ");
    await page.click(page.slot("commit-confirm"));
    assert.equal(
      textOf(page.slot("commit-error")),
      "The files changed since you looked. Check them again.",
    );
    // Looked at again; the sentence stays above the list, the message stays as typed.
    assert.equal(page.methodCalls("commit.preview").length, 2);
    const look = page.slot("commit-look")!;
    const order = collect(look)
      .map((n) => attr(n, "data-slot"))
      .filter((s) => s === "commit-error" || s === "commit-files");
    assert.deepEqual(order, ["commit-error", "commit-files"]);
    assert.equal(page.slot("commit-message")!.value, "Keep this message  ");
    await page.click(page.slot("commit-confirm"));
    assert.equal(
      textOf(page.slot("commit-error")),
      "Relay could not make the commit.",
    );
    assert.equal(page.methodCalls("commit.preview").length, 2);
    assert.ok(page.slot("commit-dialog"), "kept");
    assert.deepEqual(
      (page.methodCalls("commit.apply") as Array<{ fingerprint: string }>).map(
        (p) => p.fingerprint,
      ),
      ["look-1", "look-2"],
    );
  } finally {
    await page.unmount();
  }
});

test("a refused look says the engine's sentence and offers no Commit", async () => {
  const page = await mountPage({
    intercept: (method) =>
      method === "commit.preview"
        ? Promise.reject(new SessionsError("invalid", COMMIT_SENTENCES.C4))
        : undefined,
  });
  try {
    await page.openDialog(DEMO_COMMIT_THREAD);
    assert.equal(
      textOf(page.slot("commit-refused")),
      "git does not know your name and email. Set user.name and user.email in git, then check again.",
    );
    assert.equal(page.slot("commit-message"), undefined);
    assert.equal(attr(page.slot("commit-confirm"), "disabled"), "");
  } finally {
    await page.unmount();
  }
});

test("a refused look offers Check again, which looks again: refused again it stays, answered it shows the look", async () => {
  const answers: Array<() => Promise<CommitPreview>> = [
    () => Promise.reject(new SessionsError("invalid", COMMIT_SENTENCES.C18)),
    () => Promise.reject(new SessionsError("busy", COMMIT_SENTENCES.C2)),
  ];
  let release: (() => void) | undefined;
  const page = await mountPage({
    intercept: (method) => {
      if (method !== "commit.preview") return undefined;
      const next = answers.shift();
      if (next) return next().then((preview) => ({ preview }));
      return new Promise<void>((resolve) => {
        release = resolve;
      }).then(() => ({ preview: PREVIEW }));
    },
  });
  try {
    await page.openDialog(DEMO_COMMIT_THREAD);
    assert.equal(
      textOf(page.slot("commit-refused")),
      "Relay does not commit submodules or repositories inside this one. Commit them with git.",
    );
    const again = page.slot("commit-check-again")!;
    assert.equal(textOf(again).trim(), "Check again");
    await page.click(again);
    assert.equal(page.methodCalls("commit.preview").length, 2);
    assert.equal(
      textOf(page.slot("commit-refused")),
      "Relay does not commit while a session in this folder runs or while commands it started still run.",
    );
    // The same button, still there.
    assert.equal(page.slot("commit-check-again"), again);
    await page.click(again);
    assert.equal(page.methodCalls("commit.preview").length, 3);
    // While it looks, the button says so and a click does nothing.
    assert.equal(attr(again, "aria-busy"), "true");
    assert.equal(attr(again, "disabled"), undefined);
    await page.click(again);
    assert.equal(page.methodCalls("commit.preview").length, 3);
    await act(async () => release?.());
    await page.settle();
    assert.equal(page.slot("commit-refused"), undefined);
    assert.equal(page.slot("commit-check-again"), undefined);
    assert.ok(page.slot("commit-look"));
    // The look takes the focus: something is staged, so the message.
    assert.equal(page.env.activeElement(), page.slot("commit-message"));
  } finally {
    await page.unmount();
  }
});

test("another repository inside this one has a box that cannot change, says why, and the box above the list leaves it out", async () => {
  const page = await mountPage({
    intercept: scripted({
      preview: () => ({ ...PREVIEW, files: [untracked, nested], diff: "" }),
      stage: async () => ({
        ...PREVIEW,
        files: [{ ...untracked, staged: "added", unstaged: undefined }, nested],
        diff: "",
        fingerprint: "f2",
      }),
    }),
  });
  try {
    await page.openDialog(DEMO_COMMIT_THREAD);
    const row = page.row("vendor/kit/")!;
    assert.equal(attr(row, "data-nested"), "true");
    assert.equal(attr(page.box("vendor/kit/"), "disabled"), "");
    assert.equal(attr(page.box("vendor/kit/"), "data-box"), "empty");
    assert.equal(
      textOf(page.slot("commit-nested", row)),
      "This is another git repository inside this one: Relay does not add it.",
    );
    // Read with the box.
    const note = page.slot("commit-nested", row)!;
    assert.ok(
      (attr(page.box("vendor/kit/"), "aria-describedby") ?? "")
        .split(" ")
        .includes(attr(note, "id") ?? "-"),
    );
    await page.tick(page.slot("commit-all"));
    assert.deepEqual(page.methodCalls("commit.stage"), [
      {
        threadId: DEMO_COMMIT_THREAD,
        paths: ["c.txt"],
        staged: true,
        fingerprint: "f1",
      },
    ]);
    // All that may be staged is: the box above the list is checked.
    assert.equal(attr(page.slot("commit-all"), "data-box"), "checked");
  } finally {
    await page.unmount();
  }
});

test("What goes in names a staged binary file, a rename with the same content and an empty file, and shows one section per path", async () => {
  const files: CommitFile[] = [
    staged,
    { path: "assets/logo.png", staged: "added" },
    { path: "data.csv", staged: "modified", added: 1, removed: 1 },
    {
      path: "docs/setup.md",
      oldPath: "docs/install.md",
      staged: "renamed",
      added: 0,
      removed: 0,
    },
    { path: "empty.txt", staged: "added", added: 0, removed: 0 },
  ];
  const diff = [
    "diff --git a/a.ts b/a.ts",
    "index 1111111..2222222 100644",
    "--- a/a.ts",
    "+++ b/a.ts",
    "@@ -1,2 +1,3 @@",
    "-old",
    "+new",
    "+more",
    " same",
    "diff --git a/assets/logo.png b/assets/logo.png",
    "new file mode 100644",
    "index 0000000..9f8e7d6",
    "Binary files /dev/null and b/assets/logo.png differ",
    "diff --git a/data.csv b/data.csv",
    "index 3333333..4444444 100644",
    "Binary files a/data.csv and b/data.csv differ",
    "diff --git a/data.csv b/data.csv",
    "index 3333333..4444444 100644",
    "--- a/data.csv",
    "+++ b/data.csv",
    "@@ -1 +1 @@",
    "-a,b",
    "+a,c",
    "diff --git a/docs/install.md b/docs/setup.md",
    "similarity index 100%",
    "rename from docs/install.md",
    "rename to docs/setup.md",
    "diff --git a/empty.txt b/empty.txt",
    "new file mode 100644",
    "index 0000000..e69de29",
    "",
  ].join("\n");
  const page = await mountPage({
    intercept: scripted({ preview: () => ({ ...PREVIEW, files, diff }) }),
  });
  try {
    await page.openDialog(DEMO_COMMIT_THREAD);
    const section = page.slot("commit-diff")!;
    const shown = collect(section)
      .filter((n) => {
        const name = attr(n, "data-slot");
        return name === "changes-file" || name === "commit-named";
      })
      .map((n) =>
        attr(n, "data-slot") === "commit-named"
          ? [attr(n, "data-path"), textOf(page.slot("commit-named-why", n))]
          : [textOf(page.slot("change-path", n)), "diff"],
      );
    assert.deepEqual(shown, [
      ["a.ts", "diff"],
      ["assets/logo.png", "Binary file: its content is not shown."],
      ["data.csv", "diff"],
      ["docs/setup.md", "Renamed from docs/install.md, with the same content."],
      ["empty.txt", "Empty file: there are no lines to show."],
    ]);
  } finally {
    await page.unmount();
  }
});

test("a message over 64 KB disables Commit and says so under the message", async () => {
  const page = await mountPage({ intercept: scripted({}) });
  try {
    await page.openDialog(DEMO_COMMIT_THREAD);
    const confirm = () => attr(page.slot("commit-confirm"), "disabled");
    await page.type("x".repeat(64 * 1024 - 1));
    assert.equal(confirm(), undefined);
    assert.equal(page.slot("commit-message-long"), undefined);
    await page.type("x".repeat(64 * 1024));
    assert.equal(confirm(), "");
    const note = page.slot("commit-message-long")!;
    assert.equal(textOf(note), "The commit message is too long.");
    const area = page.slot("commit-message")!;
    assert.equal(attr(area, "aria-invalid"), "true");
    assert.equal(attr(area, "aria-describedby"), attr(note, "id"));
    // It follows the message and comes after it.
    const order = collect(page.slot("commit-dialog")!)
      .map((n) => attr(n, "data-slot"))
      .filter((n) => n === "commit-message" || n === "commit-message-long");
    assert.deepEqual(order, ["commit-message", "commit-message-long"]);
    await page.type("Short again");
    assert.equal(confirm(), undefined);
    assert.equal(page.slot("commit-message-long"), undefined);
  } finally {
    await page.unmount();
  }
});

test("after a commit the dialog closes, Changes are read again, and the line says the short id and branch until dismissed", async () => {
  const page = await mountPage({
    intercept: scripted({
      apply: async () => ({
        commit: "b".repeat(40),
        short: "bbbbbbb",
        subject: "Ship it",
        branch: "main",
      }),
    }),
  });
  try {
    await page.openDialog(DEMO_COMMIT_THREAD);
    const reads = page.methodCalls("changes.get").length;
    await page.type("Ship it  \n");
    // ⌘Enter commits.
    await act(async () => {
      page.env.dispatch(page.slot("commit-message")!, "keydown", {
        key: "Enter",
        metaKey: true,
      });
    });
    await page.settle();
    assert.deepEqual(page.methodCalls("commit.apply"), [
      {
        threadId: DEMO_COMMIT_THREAD,
        message: "Ship it  \n",
        fingerprint: "f1",
      },
    ]);
    assert.equal(page.slot("commit-dialog"), undefined, "closed");
    assert.ok(page.methodCalls("changes.get").length > reads, "read again");
    const notice = page.slot("commit-notice")!;
    assert.equal(textOf(notice).trim(), "Committed bbbbbbb to main.");
    await page.click(page.slot("commit-notice-dismiss"));
    assert.equal(page.slot("commit-notice"), undefined);
  } finally {
    await page.unmount();
  }
});

test("the line after a detached commit has no branch, and it goes when another thread opens", async () => {
  const page = await mountPage({
    intercept: scripted({
      apply: async () => ({
        commit: "c".repeat(40),
        short: "ccccccc",
        subject: "S",
      }),
    }),
  });
  try {
    await page.openDialog(DEMO_COMMIT_THREAD);
    await page.type("S");
    await page.click(page.slot("commit-confirm"));
    assert.equal(
      textOf(page.slot("commit-notice")).trim(),
      "Committed ccccccc.",
    );
    await page.openThread("demo-thread-idle");
    assert.equal(page.slot("commit-notice"), undefined);
    await page.openThread(DEMO_COMMIT_THREAD);
    assert.equal(page.slot("commit-notice"), undefined);
  } finally {
    await page.unmount();
  }
});

test("Escape cancels the dialog, but not while a call is in flight", async () => {
  let release: (() => void) | undefined;
  const page = await mountPage({
    intercept: scripted({
      stage: async () => {
        await new Promise<void>((resolve) => {
          release = resolve;
        });
        return PREVIEW;
      },
    }),
  });
  try {
    await page.openDialog(DEMO_COMMIT_THREAD);
    await page.tick(page.box("c.txt"));
    await act(async () => page.env.pressKey("Escape"));
    await page.settle();
    assert.ok(page.slot("commit-dialog"), "kept while staging");
    await act(async () => release?.());
    await page.settle();
    await act(async () => page.env.pressKey("Escape"));
    await page.settle();
    assert.equal(page.slot("commit-dialog"), undefined);
  } finally {
    await page.unmount();
  }
});

test("Escape that cancels an input method's composition keeps the commit dialog", async () => {
  const page = await mountPage({ intercept: scripted({}) });
  const escape = (init: Record<string, unknown>) =>
    act(async () => {
      document.dispatchEvent(
        Object.assign(new Event("keydown", { cancelable: true }), {
          key: "Escape",
          ...init,
        }),
      );
    });
  try {
    await page.openDialog(DEMO_COMMIT_THREAD);
    for (const init of [{ isComposing: true }, { keyCode: 229 }]) {
      // `isComposing` is read-only on a real event; the fake document's has none.
      await escape(init);
      await page.settle();
      assert.ok(page.slot("commit-dialog"), JSON.stringify(init));
    }
    await escape({ keyCode: 27 });
    await page.settle();
    assert.equal(page.slot("commit-dialog"), undefined);
  } finally {
    await page.unmount();
  }
});

test("the panel offers Commit… on the desktop only, for a repository with files", async () => {
  const empty: Changes = {
    repository: true,
    hidden: false,
    files: [],
    diff: "",
    truncated: false,
  };
  const page = await mountPage({
    intercept: (method, params, pass) =>
      method === "changes.get" &&
      (params as { threadId: string }).threadId === "demo-thread-approval"
        ? Promise.resolve(empty)
        : method === "changes.get"
          ? pass()
          : undefined,
  });
  try {
    await page.openChanges(DEMO_COMMIT_THREAD);
    const commit = page.slot("changes-commit");
    assert.ok(commit);
    assert.equal(textOf(commit).trim(), "Commit…");
    // No file: none.
    await page.openChanges("demo-thread-approval");
    assert.ok(page.slot("changes-none"));
    assert.equal(page.slot("changes-commit"), undefined);
    // Not a repository, and a repository Relay does not read: none.
    await page.openChanges("demo-thread-signed-out");
    assert.ok(page.slot("changes-not-repository"));
    assert.equal(page.slot("changes-commit"), undefined);
    await page.openChanges("demo-thread-transport");
    assert.ok(page.slot("changes-hidden"));
    assert.equal(page.slot("changes-commit"), undefined);
  } finally {
    await page.unmount();
  }
  const phone = await mountPage({ desktop: false });
  try {
    await phone.openChanges(DEMO_COMMIT_THREAD);
    assert.ok(phone.slot("changes-list"), "Changes listed the files");
    assert.equal(phone.slot("changes-commit"), undefined);
    assert.equal(phone.slot("commit-dialog"), undefined);
  } finally {
    await phone.unmount();
  }
});

test("the palette offers Commit… for the open thread on the desktop, and it opens Changes with the dialog", async () => {
  const page = await mountPage({ intercept: scripted({}) });
  try {
    await page.openThread(DEMO_COMMIT_THREAD);
    assert.equal(page.slot("changes-panel"), undefined);
    const palette = async () => {
      await act(async () => {
        window.dispatchEvent(
          Object.assign(new Event("keydown", { cancelable: true }), {
            key: "k",
            metaKey: true,
            ctrlKey: false,
            altKey: false,
            shiftKey: false,
          }),
        );
      });
      await page.settle();
    };
    await palette();
    const entry = page
      .all("command-palette-item")
      .find((n) => attr(n, "data-command") === "commit");
    assert.ok(entry, "offered");
    assert.equal(textOf(entry).trim(), "Commit…");
    await page.click(entry);
    assert.ok(page.slot("changes-panel"), "Changes opened");
    assert.ok(page.slot("commit-dialog"), "the dialog opened");
    assert.equal(page.methodCalls("commit.preview").length, 1);
  } finally {
    await page.unmount();
  }
});
