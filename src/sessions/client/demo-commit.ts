// The demo engine's local commits from Changes (R4h): what a commit would hold, staging and
// unstaging files, and making the commit. Nothing is written on disk.
//
// - "Clean build caches" (`DEMO_COMMIT_THREAD`) is the thread to commit from: on the repository's
//   default branch `main`, with two hooks Relay does not run, and its Changes list a file of each
//   kind: one staged, one with staged and unstaged parts, one not in git yet, one staged rename,
//   one staged rename that keeps its content, one staged binary file, one that looks like it
//   holds a secret, one git filters (Git LFS), another repository inside this one, and one path
//   listed twice (a staged deletion, and the same file untracked, after `git rm --cached`).
// - Every other thread of a repository commits what its Changes list (files git already knows
//   staged, the rest not), on `main`; "Add sessions client and store" has a detached `HEAD`, so
//   that warning can be seen. A thread with a working copy commits on its copy's branch, from the
//   files its edit steps changed.
// - A thread whose turn runs or waits, or whose commands still run, is busy (C2): only that thread,
//   where the engine also counts the other sessions of the folder.
//
// A commit drops what it committed from that thread's Changes. `refuse` makes every call answer
// C2, C4, C5 or C18, so the page's refusals can be seen and tested.

import type {
  ChangedFile,
  Changes,
  CommitFile,
  CommitPreview,
  SessionsMethods,
  Thread,
} from "../../../shared/sessions";
import {
  COMMIT_SENTENCES,
  MAX_COMMIT_MESSAGE_BYTES,
  cleanCommitMessage,
  commitSubject,
  type CommitSentenceId,
} from "../lib/commit";
import { isActiveThreadState } from "../lib/threads";
import { WORKTREE_SENTENCES, liveWorktree } from "../lib/worktree";
import { demoChanges, demoEditChanges } from "./demo-changes";
import { clone, type DemoState } from "./demo-engine";
import { DEMO_BASE_COMMIT } from "./demo-worktree";
import { SessionsError } from "./types";

/** The seeded thread whose Changes list a file of every kind the commit dialog shows. */
export const DEMO_COMMIT_THREAD = "demo-thread-full-waiting";
/** A thread whose `HEAD` is detached in the demo. */
export const DEMO_DETACHED_THREAD = "demo-thread-idle";
/** The refusals tests can make every commit call answer. */
export type DemoCommitRefusal = "C2" | "C4" | "C5" | "C18";

const IDENTITY = { name: "Demo Owner", email: "owner@example.com" };
const HEAD_SUBJECT =
  "Show the limits of every account in one row, with the period that renews first at the top";
/** The staged diff is cut past this many bytes, as the engine cuts it. */
const MAX_DIFF_BYTES = 300 * 1024;

/** One side of a change: its part of `git diff`; no counts for a binary file. */
interface Side {
  diff: string;
  added?: number;
  removed?: number;
}

interface Entry {
  path: string;
  /** A staged rename's old path. */
  oldPath?: string;
  /** The change from `HEAD` to the working tree. */
  kind: "added" | "modified" | "deleted" | "renamed";
  whole: Side;
  /** How much of it is staged. */
  stage: "none" | "part" | "all";
  /** A file with staged and unstaged parts: `HEAD` to the index, and the index to the file. */
  part?: { staged: Side; rest: Side };
  secret?: true;
  filtered?: true;
  /** Another repository inside this one, listed as a folder: never staged (C18). */
  nested?: true;
  /** A rename's two sides, once unstaged: its old path deleted and its new one not in git yet. */
  halves?: { old: Entry; new: Entry };
  /** A half of an unstaged rename: the rename both halves make again once both are staged. */
  halfOf?: Entry;
  /** A staged deletion of a file still on disk (after `git rm --cached`), listed with an
   * untracked entry of the same path: unstaging it puts the file back, and both go. */
  untrackedTwin?: true;
}

interface CommitState {
  entries: Entry[];
  head: { commit: string; short: string; subject: string };
  branch?: string;
  defaultBranch: boolean;
  hooks: string[];
  /** Paths a commit took out of Changes; the thread's edits do not bring them back. */
  committed: Set<string>;
  /** Moves the fingerprint on with every change. */
  version: number;
}

function side(header: string[], body: string[]): Side {
  return {
    diff: [...header, ...body].map((line) => `${line}\n`).join(""),
    added: body.filter((line) => line.startsWith("+")).length,
    removed: body.filter((line) => line.startsWith("-")).length,
  };
}

function newFile(path: string, body: string[]): Side {
  return side(
    [
      `diff --git a/${path} b/${path}`,
      "new file mode 100644",
      "index 0000000..1a2b3c4",
      "--- /dev/null",
      `+++ b/${path}`,
      `@@ -0,0 +1,${body.length} @@`,
    ],
    body.map((line) => `+${line}`),
  );
}

function deletedFile(path: string, body: string[]): Side {
  return side(
    [
      `diff --git a/${path} b/${path}`,
      "deleted file mode 100644",
      "index 4c3b2a1..0000000",
      `--- a/${path}`,
      "+++ /dev/null",
      `@@ -1,${body.length} +0,0 @@`,
    ],
    body.map((line) => `-${line}`),
  );
}

function modified(path: string, hunks: string[]): Side {
  return side(
    [
      `diff --git a/${path} b/${path}`,
      "index 41d2e0b..c7a9f13 100644",
      `--- a/${path}`,
      `+++ b/${path}`,
    ],
    hunks,
  );
}

const TIME_FORMAT = [
  "export function formatTime(ms: number): string {",
  "  const date = new Date(ms);",
  "  return date.toISOString().slice(11, 16);",
  "}",
];

/** A staged rename, and the two sides git lists once it is unstaged. */
function renamed(
  oldPath: string,
  path: string,
  whole: Side,
  oldBody: string[],
  newBody: string[],
): Entry {
  const rename: Entry = {
    path,
    oldPath,
    kind: "renamed",
    whole,
    stage: "all",
  };
  rename.halves = {
    old: {
      path: oldPath,
      kind: "deleted",
      whole: deletedFile(oldPath, oldBody),
      stage: "none",
      halfOf: rename,
    },
    new: {
      path,
      kind: "added",
      whole: newFile(path, newBody),
      stage: "none",
      halfOf: rename,
    },
  };
  return rename;
}

const SETUP = ["# Setup", "", "Run `npm install`, then `npm run dev`."];

/** The commit thread's files, as `git status` lists them. */
function seededEntries(): Entry[] {
  const renameHalves = {
    old: {
      path: "src/lib/time-format.ts",
      kind: "deleted" as const,
      whole: deletedFile("src/lib/time-format.ts", TIME_FORMAT),
      stage: "none" as const,
    },
    new: {
      path: "src/lib/format-time.ts",
      kind: "added" as const,
      whole: newFile("src/lib/format-time.ts", [
        "export function formatClockTime(ms: number): string {",
        ...TIME_FORMAT.slice(1),
      ]),
      stage: "none" as const,
    },
  };
  const rename: Entry = {
    path: "src/lib/format-time.ts",
    oldPath: "src/lib/time-format.ts",
    kind: "renamed",
    whole: side(
      [
        "diff --git a/src/lib/time-format.ts b/src/lib/format-time.ts",
        "similarity index 91%",
        "rename from src/lib/time-format.ts",
        "rename to src/lib/format-time.ts",
        "index 3b18e51..a0c2f1d 100644",
        "--- a/src/lib/time-format.ts",
        "+++ b/src/lib/format-time.ts",
      ],
      [
        "@@ -1,4 +1,4 @@",
        "-export function formatTime(ms: number): string {",
        "+export function formatClockTime(ms: number): string {",
        "   const date = new Date(ms);",
        "   return date.toISOString().slice(11, 16);",
        " }",
      ],
    ),
    stage: "all",
  };
  rename.halves = {
    old: { ...renameHalves.old, halfOf: rename },
    new: { ...renameHalves.new, halfOf: rename },
  };
  const firstHunk = [
    "@@ -3,5 +3,5 @@ Agent text is never trusted",
    " Text from an agent or a file is drawn as text only.",
    " ",
    "-Links open after a confirm.",
    "+Links open after a confirm, and only http and https.",
    " ",
    " Images in markdown are not loaded.",
  ];
  const secondHunk = [
    "@@ -14,3 +14,4 @@ Secrets",
    " Relay never stages a file that looks like it holds a secret.",
    "+It never commits one either.",
    " ",
    " See the glossary for the words.",
  ];
  return [
    {
      path: ".env.local",
      kind: "added",
      whole: newFile(".env.local", [
        "DATABASE_URL=postgres://localhost:5432/demo",
        "SESSION_SECRET=demo-only-not-a-real-secret",
      ]),
      stage: "none",
      secret: true,
    },
    // A staged binary file: "What goes in" names it, with no lines.
    {
      path: "assets/badge.png",
      kind: "added",
      whole: {
        diff: [
          "diff --git a/assets/badge.png b/assets/badge.png",
          "new file mode 100644",
          "index 0000000..9f8e7d6",
          "Binary files /dev/null and b/assets/badge.png differ",
          "",
        ].join("\n"),
      },
      stage: "all",
    },
    {
      path: "assets/hero.png",
      kind: "modified",
      whole: {
        diff: [
          "diff --git a/assets/hero.png b/assets/hero.png",
          "index 1c2d3e4..5f6a7b8 100644",
          "Binary files a/assets/hero.png and b/assets/hero.png differ",
          "",
        ].join("\n"),
      },
      stage: "none",
      filtered: true,
    },
    // `git rm --cached config/.env`: its deletion is staged (a deletion is never a secret by its
    // name), and the file still on disk is listed again as untracked, and looks like a secret.
    {
      path: "config/.env",
      kind: "deleted",
      whole: deletedFile("config/.env", [
        "API_URL=https://staging.example.com",
      ]),
      stage: "all",
      untrackedTwin: true,
    },
    {
      path: "config/.env",
      kind: "added",
      whole: newFile("config/.env", ["API_URL=https://staging.example.com"]),
      stage: "none",
      secret: true,
    },
    {
      path: "docs/security.md",
      kind: "modified",
      whole: modified("docs/security.md", [...firstHunk, ...secondHunk]),
      stage: "part",
      part: {
        staged: modified("docs/security.md", firstHunk),
        rest: modified("docs/security.md", secondHunk),
      },
    },
    // A staged rename that keeps its content: no lines either.
    renamed(
      "docs/install.md",
      "docs/setup.md",
      {
        diff: [
          "diff --git a/docs/install.md b/docs/setup.md",
          "similarity index 100%",
          "rename from docs/install.md",
          "rename to docs/setup.md",
          "",
        ].join("\n"),
        added: 0,
        removed: 0,
      },
      SETUP,
      SETUP,
    ),
    {
      path: "notes/todo.txt",
      kind: "added",
      whole: newFile("notes/todo.txt", [
        "- Ask about the cache folder names",
        "- Check the build on Linux",
      ]),
      stage: "none",
    },
    rename,
    {
      path: "src/sessions/lib/retry.ts",
      kind: "added",
      whole: newFile("src/sessions/lib/retry.ts", [
        "/** Waits a little longer after each failed attempt. */",
        "export function backoff(attempt: number): number {",
        "  const base = 250 * 2 ** Math.min(attempt, 6);",
        "  return Math.min(base, 16_000);",
        "}",
      ]),
      stage: "all",
    },
    // Another repository inside this one: git lists it as a folder, and Relay never stages it.
    {
      path: "vendor/plugin-kit/",
      kind: "added",
      whole: { diff: "" },
      stage: "none",
      nested: true,
    },
  ];
}

/** Each file's part of a `git diff`, by its path (the new one for a rename). */
function diffBlocks(diff: string): Map<string, string> {
  const blocks = new Map<string, string>();
  const parts = diff.split(/^(?=diff --git )/m).filter(Boolean);
  for (const part of parts) {
    const match = / b\/(.+)$/m.exec(part.split("\n", 1)[0] ?? "");
    if (match?.[1]) blocks.set(match[1], part);
  }
  return blocks;
}

/** A file Changes lists, as `git status` would: files git knows staged, the rest not. */
function entryFrom(file: ChangedFile, diff: string | undefined): Entry {
  const whole: Side = {
    diff: diff ?? "",
    ...(file.added !== undefined ? { added: file.added } : {}),
    ...(file.removed !== undefined ? { removed: file.removed } : {}),
  };
  switch (file.status) {
    case "untracked":
      return {
        path: file.path,
        kind: "added",
        whole: newFile(file.path, ["A new file of this session."]),
        stage: "none",
      };
    case "added":
      return { path: file.path, kind: "added", whole, stage: "all" };
    case "renamed": {
      const rename: Entry = {
        path: file.path,
        ...(file.oldPath !== undefined ? { oldPath: file.oldPath } : {}),
        kind: "renamed",
        whole,
        stage: "all",
      };
      if (file.oldPath !== undefined) {
        rename.halves = {
          old: {
            path: file.oldPath,
            kind: "deleted",
            whole: deletedFile(file.oldPath, ["(old file)"]),
            stage: "none",
            halfOf: rename,
          },
          new: {
            path: file.path,
            kind: "added",
            whole: newFile(file.path, ["(renamed file)"]),
            stage: "none",
            halfOf: rename,
          },
        };
      }
      return rename;
    }
    default:
      return { path: file.path, kind: file.status, whole, stage: "none" };
  }
}

function byPath(a: Entry, b: Entry): number {
  return a.path < b.path ? -1 : a.path > b.path ? 1 : 0;
}

function stagedSide(entry: Entry): Side | undefined {
  if (entry.stage === "all") return entry.whole;
  if (entry.stage === "part") return entry.part?.staged;
  return undefined;
}

function fileOf(entry: Entry): CommitFile {
  const staged = entry.stage === "none" ? undefined : entry.kind;
  const unstaged =
    entry.stage === "all"
      ? undefined
      : entry.stage === "part"
        ? ("modified" as const)
        : entry.kind === "added"
          ? ("untracked" as const)
          : entry.kind === "deleted"
            ? ("deleted" as const)
            : ("modified" as const);
  const counts = stagedSide(entry);
  return {
    path: entry.path,
    ...(staged === "renamed" && entry.oldPath !== undefined
      ? { oldPath: entry.oldPath }
      : {}),
    ...(staged !== undefined ? { staged } : {}),
    ...(unstaged !== undefined ? { unstaged } : {}),
    ...(counts?.added !== undefined && counts.removed !== undefined
      ? { added: counts.added, removed: counts.removed }
      : {}),
    ...(entry.secret ? { secret: true as const } : {}),
    ...(entry.filtered ? { filtered: true as const } : {}),
    ...(entry.nested ? { nested: true as const } : {}),
  };
}

/** Changes from the state: every file as it differs from `HEAD`. */
function changesOf(state: CommitState, truncated: boolean): Changes {
  const files: ChangedFile[] = [];
  let diff = "";
  for (const entry of state.entries) {
    if (entry.stage === "none" && entry.kind === "added") {
      files.push({ path: entry.path, status: "untracked" });
      continue;
    }
    files.push({
      path: entry.path,
      ...(entry.kind === "renamed" && entry.oldPath !== undefined
        ? { oldPath: entry.oldPath }
        : {}),
      status: entry.kind,
      ...(entry.whole.added !== undefined && entry.whole.removed !== undefined
        ? { added: entry.whole.added, removed: entry.whole.removed }
        : {}),
    });
    diff += entry.whole.diff;
  }
  return {
    repository: true,
    hidden: false,
    ...(state.branch !== undefined ? { branch: state.branch } : {}),
    files,
    diff,
    truncated,
  };
}

const refuse = (code: "invalid" | "busy" | "forbidden", id: CommitSentenceId) =>
  new SessionsError(code, COMMIT_SENTENCES[id]);

const randomHex = (length: number) =>
  Array.from({ length }, () =>
    Math.floor(Math.random() * 16).toString(16),
  ).join("");

export function createDemoCommits(s: DemoState, refusal?: DemoCommitRefusal) {
  const states = new Map<string, CommitState>();

  function editsOf(threadId: string) {
    return (s.itemsByThread.get(threadId) ?? []).flatMap((item) =>
      item.type === "tool-call" ? item.diffs : [],
    );
  }

  /** What Changes answers for a thread before any commit from it. */
  function baseChanges(thread: Thread): Changes {
    const edits = editsOf(thread.id);
    if (liveWorktree(thread)) return demoEditChanges(edits);
    return demoChanges({
      threadId: thread.id,
      projectId: thread.projectId,
      seeded: thread.id.startsWith("demo-thread-"),
      edits,
    });
  }

  /** The branch the thread's folder is on; none where its head is detached. */
  function branchOf(thread: Thread): { branch?: string } {
    if (thread.worktree) return { branch: thread.worktree.branch };
    return thread.id === DEMO_DETACHED_THREAD ? {} : { branch: "main" };
  }

  function newState(thread: Thread, base: Changes | undefined): CommitState {
    const copy = liveWorktree(thread);
    const seeded = thread.id === DEMO_COMMIT_THREAD;
    const blocks = diffBlocks(base?.diff ?? "");
    return {
      entries: seeded
        ? seededEntries()
        : (base?.files ?? [])
            .map((file) => entryFrom(file, blocks.get(file.path)))
            .sort(byPath),
      head: copy
        ? {
            commit: copy.base,
            short: copy.base.slice(0, 7),
            subject: HEAD_SUBJECT,
          }
        : {
            commit: DEMO_BASE_COMMIT,
            short: DEMO_BASE_COMMIT.slice(0, 7),
            subject: HEAD_SUBJECT,
          },
      ...branchOf(thread),
      defaultBranch: branchOf(thread).branch === "main",
      hooks: seeded ? ["pre-commit", "commit-msg"] : [],
      committed: new Set(),
      version: 0,
    };
  }

  /** The thread's state, made the first time it is asked for; files new in its Changes join. */
  function stateOf(thread: Thread): CommitState {
    const seeded = thread.id === DEMO_COMMIT_THREAD;
    const base = seeded ? undefined : baseChanges(thread);
    // The engine's folder check: Changes read no repository there.
    if (base && !base.repository) {
      throw new SessionsError("invalid", WORKTREE_SENTENCES.S1);
    }
    let state = states.get(thread.id);
    if (!state) {
      state = newState(thread, base);
      states.set(thread.id, state);
    } else if (base) {
      const known = new Set(
        state.entries.flatMap((entry) => [
          entry.path,
          ...(entry.oldPath !== undefined ? [entry.oldPath] : []),
        ]),
      );
      const blocks = diffBlocks(base.diff);
      for (const file of base.files) {
        if (known.has(file.path) || state.committed.has(file.path)) continue;
        state.entries.push(entryFrom(file, blocks.get(file.path)));
        state.version += 1;
      }
      state.entries.sort(byPath);
    }
    return state;
  }

  /**
   * What `changes.get` answers: the thread's commit state once it has one (the commit thread
   * always), otherwise the demo's own Changes.
   */
  function changes(thread: Thread): Changes {
    if (thread.id === DEMO_COMMIT_THREAD) {
      return changesOf(stateOf(thread), false);
    }
    const base = baseChanges(thread);
    if (!base.repository || base.hidden) return base;
    if (!states.has(thread.id)) return { ...base, ...branchOf(thread) };
    return changesOf(stateOf(thread), base.truncated);
  }

  /** As the engine: a device first, then the thread, its copy, whether it is busy, its git. */
  function threadOf(threadId: string): Thread {
    if (!s.desktop) throw refuse("forbidden", "C1");
    const thread = s.threads.get(threadId);
    if (!thread) throw new SessionsError("not-found", "Not found.");
    if (thread.worktree?.removed) {
      throw new SessionsError("invalid", WORKTREE_SENTENCES.S10);
    }
    if (
      refusal === "C2" ||
      isActiveThreadState(thread.state) ||
      s.running.has(thread.id) ||
      s.waitQueue.includes(thread.id) ||
      (thread.backgroundCommands ?? 0) > 0
    ) {
      throw refuse("busy", "C2");
    }
    if (refusal === "C4") throw refuse("invalid", "C4");
    if (refusal === "C5") throw refuse("invalid", "C5");
    // As a gitlink staged elsewhere: every call refuses until git takes it out.
    if (refusal === "C18") throw refuse("invalid", "C18");
    return thread;
  }

  function fingerprintOf(thread: Thread, state: CommitState): string {
    return `${thread.id}:${state.version}:${editsOf(thread.id).length}`;
  }

  function previewOf(thread: Thread): CommitPreview {
    const state = stateOf(thread);
    let diff = state.entries
      .map((entry) => stagedSide(entry)?.diff ?? "")
      .join("");
    const cut = new TextEncoder().encode(diff).length > MAX_DIFF_BYTES;
    if (cut) diff = diff.slice(0, MAX_DIFF_BYTES);
    return {
      ...(state.branch !== undefined ? { branch: state.branch } : {}),
      ...(state.defaultBranch ? { defaultBranch: true as const } : {}),
      head: { ...state.head },
      identity: { ...IDENTITY },
      files: state.entries.map(fileOf),
      diff,
      ...(cut ? { diffCut: true as const } : {}),
      hooks: [...state.hooks],
      fingerprint: fingerprintOf(thread, state),
    };
  }

  /** git takes a moment, so the dialog's loading states can be seen. */
  const pause = () =>
    new Promise((resolve) => setTimeout(resolve, s.stepMs * 3));

  async function preview(
    params: SessionsMethods["commit.preview"]["params"],
  ): Promise<SessionsMethods["commit.preview"]["result"]> {
    threadOf(params.threadId);
    await pause();
    // Read again after the wait: a turn may have started meanwhile.
    return { preview: clone(previewOf(threadOf(params.threadId))) };
  }

  /** Moves `entry` to `staged`, splitting a rename that is unstaged and joining one staged again. */
  function setStage(state: CommitState, entry: Entry, staged: boolean): void {
    const at = state.entries.indexOf(entry);
    if (at < 0) return;
    if (!staged && entry.halves) {
      state.entries.splice(at, 1, entry.halves.old, entry.halves.new);
      entry.halves.old.stage = "none";
      entry.halves.new.stage = "none";
      return;
    }
    entry.stage = staged ? "all" : "none";
    const rename = entry.halfOf;
    if (staged && rename?.halves) {
      const { old, new: added } = rename.halves;
      if (old.stage === "all" && added.stage === "all") {
        state.entries = state.entries.filter((e) => e !== old && e !== added);
        rename.stage = "all";
        state.entries.push(rename);
      }
    }
  }

  async function stage(
    params: SessionsMethods["commit.stage"]["params"],
  ): Promise<SessionsMethods["commit.stage"]["result"]> {
    const thread = threadOf(params.threadId);
    const state = stateOf(thread);
    if (params.fingerprint !== fingerprintOf(thread, state)) {
      throw refuse("invalid", "C6");
    }
    // Every listed entry of an asked path moves: one path can be listed twice.
    const listed = (path: string) =>
      state.entries.filter(
        (entry) => entry.path === path || entry.oldPath === path,
      );
    const moved = new Set<Entry>();
    for (const path of params.paths) {
      const entries = listed(path);
      if (entries.length === 0) throw refuse("invalid", "C6");
      for (const entry of entries) moved.add(entry);
    }
    if (params.staged) {
      if ([...moved].some((entry) => entry.nested))
        throw refuse("invalid", "C18");
      if ([...moved].some((entry) => entry.secret))
        throw refuse("invalid", "C11");
      if ([...moved].some((entry) => entry.filtered))
        throw refuse("invalid", "C12");
    }
    await pause();
    for (const entry of moved) setStage(state, entry, params.staged);
    // A deletion unstaged next to its untracked file: the file is tracked again, unchanged.
    for (const twin of state.entries.filter(
      (entry) => entry.untrackedTwin && entry.stage === "none",
    )) {
      state.entries = state.entries.filter(
        (entry) =>
          entry !== twin &&
          !(
            entry.path === twin.path &&
            entry.kind === "added" &&
            entry.stage === "none"
          ),
      );
    }
    state.entries.sort(byPath);
    state.version += 1;
    return { preview: clone(previewOf(thread)) };
  }

  async function apply(
    params: SessionsMethods["commit.apply"]["params"],
  ): Promise<SessionsMethods["commit.apply"]["result"]> {
    const thread = threadOf(params.threadId);
    const message = cleanCommitMessage(params.message);
    if (message === "") throw refuse("invalid", "C8");
    if (new TextEncoder().encode(message).length > MAX_COMMIT_MESSAGE_BYTES) {
      throw refuse("invalid", "C9");
    }
    const state = stateOf(thread);
    if (params.fingerprint !== fingerprintOf(thread, state)) {
      throw refuse("invalid", "C6");
    }
    const staged = state.entries.filter((entry) => entry.stage !== "none");
    if (staged.length === 0) throw refuse("invalid", "C7");
    if (staged.some((entry) => entry.secret)) throw refuse("invalid", "C10");
    await pause();
    const kept: Entry[] = [];
    for (const entry of state.entries) {
      if (entry.stage === "all") {
        state.committed.add(entry.path);
        if (entry.oldPath !== undefined) state.committed.add(entry.oldPath);
        continue;
      }
      if (entry.stage === "part" && entry.part) {
        kept.push({
          path: entry.path,
          kind: "modified",
          whole: entry.part.rest,
          stage: "none",
        });
        continue;
      }
      kept.push(entry);
    }
    state.entries = kept;
    const commit = randomHex(40);
    const subject = commitSubject(message);
    state.head = { commit, short: commit.slice(0, 7), subject };
    state.version += 1;
    return {
      commit: {
        commit,
        short: commit.slice(0, 7),
        subject,
        ...(state.branch !== undefined ? { branch: state.branch } : {}),
      },
    };
  }

  return { changes, preview, stage, apply };
}

export type DemoCommits = ReturnType<typeof createDemoCommits>;
