// What the demo engine answers to `changes.get`, so that every state of the Changes panel can be
// looked at in the plain preview:
//
// - the seeded threads of the "relay" project: a canned set of changes (a renamed, an added, a
//   deleted, a modified and a binary file, one file over 400 lines and one not in git yet),
//   plus the files the thread's `edit` steps changed; "Choose cache backend" also says the rest
//   was cut;
// - "Check IPC reconnection": a repository Relay does not read (hidden);
// - any other thread of the "relay" project (or of a project added later): only the files its
//   `edit` steps changed, so a new thread starts with no change;
// - the "storefront" project: not a git repository; "Generate product copy" fails to answer.

import type { ChangedFile, Changes, FileDiff } from "../../../shared/sessions";
import { SessionsError } from "./types";

export const DEMO_NOT_REPOSITORY_PROJECT = "demo-project-storefront";
const HIDDEN_THREAD = "demo-thread-transport";
const CUT_THREAD = "demo-thread-question";
const FAILING_THREAD = "demo-thread-failed";
const LONG_FILE_LINES = 450;

interface CannedFile {
  file: ChangedFile;
  /** The file's part of `git diff`, headers included; empty for an untracked file. */
  diff: string;
}

function textFile(
  status: "added" | "modified" | "deleted" | "renamed",
  path: string,
  header: string[],
  body: string[],
  oldPath?: string,
): CannedFile {
  const added = body.filter((line) => line.startsWith("+")).length;
  const removed = body.filter((line) => line.startsWith("-")).length;
  return {
    file: {
      path,
      ...(oldPath !== undefined ? { oldPath } : {}),
      status,
      added,
      removed,
    },
    diff: [...header, ...body].map((line) => `${line}\n`).join(""),
  };
}

function cannedFiles(): CannedFile[] {
  const longBody = Array.from(
    { length: LONG_FILE_LINES },
    (_, index) =>
      `+  { "id": ${index + 1}, "sku": "demo-${String(index + 1).padStart(4, "0")}", "stock": ${(index * 7) % 50} },`,
  );
  return [
    textFile(
      "renamed",
      "src/lib/format-time.ts",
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
      "src/lib/time-format.ts",
    ),
    textFile(
      "added",
      "src/sessions/lib/retry.ts",
      [
        "diff --git a/src/sessions/lib/retry.ts b/src/sessions/lib/retry.ts",
        "new file mode 100644",
        "index 0000000..5f1c2aa",
        "--- /dev/null",
        "+++ b/src/sessions/lib/retry.ts",
      ],
      [
        "@@ -0,0 +1,8 @@",
        "+/** Waits a little longer after each failed attempt. */",
        "+export function backoff(attempt: number): number {",
        "+  const base = 250 * 2 ** Math.min(attempt, 6);",
        "+  return Math.min(base, 16_000);",
        "+}",
        "+",
        "+export const MAX_ATTEMPTS = 5;",
        "+export const RETRY_LABEL = 'Try again';",
      ],
    ),
    textFile(
      "deleted",
      "docs/old-notes.md",
      [
        "diff --git a/docs/old-notes.md b/docs/old-notes.md",
        "deleted file mode 100644",
        "index 9a8b7c6..0000000",
        "--- a/docs/old-notes.md",
        "+++ /dev/null",
      ],
      [
        "@@ -1,4 +0,0 @@",
        "-# Old notes",
        "-",
        "-These notes moved to the README.",
        "-Delete this file once the links are updated.",
      ],
    ),
    textFile(
      "modified",
      "docs/security.md",
      [
        "diff --git a/docs/security.md b/docs/security.md",
        "index 41d2e0b..c7a9f13 100644",
        "--- a/docs/security.md",
        "+++ b/docs/security.md",
      ],
      [
        "@@ -3,5 +3,7 @@ Agent text is never trusted",
        " Text from an agent or a file is drawn as text only.",
        " ",
        "-Links open after a confirm.",
        "+Links open after a confirm, and only http and https.",
        "+A line such as <img src=x onerror=alert(1)> stays text.",
        "+This line is long on purpose, so that the block scrolls sideways inside itself instead of widening the panel or the page around it.",
        " ",
        " Images in markdown are not loaded.",
      ],
    ),
    {
      file: { path: "assets/logo.png", status: "modified" },
      diff: [
        "diff --git a/assets/logo.png b/assets/logo.png",
        "index 1c2d3e4..5f6a7b8 100644",
        "Binary files a/assets/logo.png and b/assets/logo.png differ",
        "",
      ].join("\n"),
    },
    textFile(
      "added",
      "fixtures/inventory.json",
      [
        "diff --git a/fixtures/inventory.json b/fixtures/inventory.json",
        "new file mode 100644",
        "index 0000000..e3b0c44",
        "--- /dev/null",
        "+++ b/fixtures/inventory.json",
      ],
      [`@@ -0,0 +1,${LONG_FILE_LINES} @@`, ...longBody],
    ),
    { file: { path: "notes/todo.txt", status: "untracked" }, diff: "" },
  ];
}

/** The files the thread's edit steps changed, as git would list them; the last edit's patch wins. */
function editedFiles(edits: readonly FileDiff[]): CannedFile[] {
  const byPath = new Map<string, CannedFile>();
  for (const edit of edits) {
    const previous = byPath.get(edit.path)?.file;
    byPath.set(edit.path, {
      file: {
        path: edit.path,
        status: "modified",
        added: (previous?.added ?? 0) + edit.added,
        removed: (previous?.removed ?? 0) + edit.removed,
      },
      diff: `diff --git a/${edit.path} b/${edit.path}\n${edit.patch.endsWith("\n") ? edit.patch : `${edit.patch}\n`}`,
    });
  }
  return [...byPath.values()];
}

function answer(files: CannedFile[], truncated: boolean): Changes {
  return {
    repository: true,
    hidden: false,
    files: files.map((entry) => entry.file),
    diff: files.map((entry) => entry.diff).join(""),
    truncated,
  };
}

/** What `git diff` shows for the files a thread's edit steps changed, as a repository's answer: a
 * working copy's Changes (a copy is always a repository). */
export function demoEditChanges(edits: readonly FileDiff[]): Changes {
  return answer(editedFiles(edits), false);
}

/** The demo engine's answer for one thread; `edits` are the diffs its steps carry, in order. */
export function demoChanges({
  threadId,
  projectId,
  seeded,
  edits,
}: {
  threadId: string;
  projectId: string;
  /** Whether the thread is one of the demo's own seeded threads. */
  seeded: boolean;
  edits: readonly FileDiff[];
}): Changes {
  if (threadId === FAILING_THREAD) {
    throw new SessionsError("internal", "git did not answer in time.");
  }
  if (projectId === DEMO_NOT_REPOSITORY_PROJECT) {
    return {
      repository: false,
      hidden: false,
      files: [],
      diff: "",
      truncated: false,
    };
  }
  if (threadId === HIDDEN_THREAD) {
    return {
      repository: true,
      hidden: true,
      files: [],
      diff: "",
      truncated: false,
    };
  }
  const edited = editedFiles(edits);
  if (!seeded) return answer(edited, false);
  const editedPaths = new Set(edited.map((entry) => entry.file.path));
  const canned = cannedFiles().filter(
    (entry) => !editedPaths.has(entry.file.path),
  );
  return answer([...canned, ...edited], threadId === CUT_THREAD);
}
