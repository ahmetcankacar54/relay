// Approvals for file changes in the demo engine (`ask edit`, `ask edits`, the shapes real agents
// send under `demoRealApproval`, and the seeded thread that waits with one), shaped as the engine
// sends them: the tool's name, the rest of its input as text, and each file change as a diff with
// hidden characters written out.

import type { FileDiff } from "../../../shared/sessions";

export interface DemoEditApproval {
  tool: string;
  detail: string;
  diffs: FileDiff[];
}

/** A hunk with its header counted from its lines (`\` lines count for neither side). */
function hunk(oldStart: number, newStart: number, body: string[]): string[] {
  const oldLines = body.filter((l) => l[0] === " " || l[0] === "-").length;
  const newLines = body.filter((l) => l[0] === " " || l[0] === "+").length;
  return [`@@ -${oldStart},${oldLines} +${newStart},${newLines} @@`, ...body];
}

/** `a/` and `b/` before a path, without doubling the slash of an absolute one. */
const side = (prefix: "a" | "b", path: string) =>
  `${prefix}${path.startsWith("/") ? "" : "/"}${path}`;

function diffOf(oldPath: string | null, path: string, hunks: string[][]) {
  const body = hunks.flat();
  const header = [
    oldPath === null ? "--- /dev/null" : `--- ${side("a", oldPath)}`,
    `+++ ${side("b", path)}`,
  ];
  const diff: FileDiff = {
    path,
    patch: `${[...header, ...body].join("\n")}\n`,
    added: body.filter((l) => l[0] === "+").length,
    removed: body.filter((l) => l[0] === "-").length,
  };
  return diff;
}

/** One file, with a change long enough that the card's scroller scrolls. */
function retryDiff(root: string): FileDiff {
  const path = `${root}/src/sessions/lib/retry.ts`;
  const tries = Array.from({ length: 24 }, (_, i) => i + 1);
  return diffOf(path, path, [
    hunk(1, 1, [
      ' import { sleep } from "./time";',
      " ",
      "-export const RETRIES = 3;",
      "+/** How long to wait before each try, in milliseconds. */",
      "+export const BACKOFF_MS = [",
      ...tries.map((n) => `+  ${n * 250}, // try ${n}`),
      "+];",
      " ",
      " export async function retry<T>(run: () => Promise<T>): Promise<T> {",
      "-  for (let i = 0; i < RETRIES; i++) {",
      "-    try { return await run(); } catch {}",
      "-  }",
      '-  throw new Error("gave up");',
      "-}",
      "\\ No newline at end of file",
      "+  for (const wait of BACKOFF_MS) {",
      "+    try {",
      "+      return await run();",
      "+    } catch {",
      "+⇥     await sleep(wait);\\u{200B}",
      "+    }",
      "+  }",
      '+  throw new Error("gave up after every backoff");',
      "+}",
    ]),
  ]);
}

/** `ask edit`: one file changed in place. */
export function demoEditApproval(root: string): DemoEditApproval {
  const diff = retryDiff(root);
  return {
    tool: "Edit",
    detail: JSON.stringify(
      { file_path: diff.path, replace_all: false },
      null,
      2,
    ),
    diffs: [diff],
  };
}

/** The seeded thread's edit: a migration rewritten before it is applied. */
export function demoMigrationApproval(root: string): DemoEditApproval {
  const path = `${root}/migrations/004.sql`;
  const columns = [
    "started_at",
    "ended_at",
    "device",
    "access",
    "model",
    "effort",
    "attachments",
    "item_id",
  ];
  const diff = diffOf(path, path, [
    hunk(1, 1, [
      " -- 004: messages carry their own access and timing.",
      "-ALTER TABLE messages ADD COLUMN state TEXT;",
      "+BEGIN;",
      "+ALTER TABLE messages ADD COLUMN state TEXT NOT NULL DEFAULT 'queued';",
      ...columns.flatMap((column) => [
        `+ALTER TABLE messages ADD COLUMN ${column} TEXT;`,
        `+UPDATE messages SET ${column} = NULL WHERE ${column} = '';`,
      ]),
      "+CREATE INDEX messages_by_thread ON messages (thread_id, created_at);",
      "+COMMIT;",
    ]),
  ]);
  return {
    tool: "Edit",
    detail: JSON.stringify({ file_path: path, replace_all: false }, null, 2),
    diffs: [diff],
  };
}

/** The engine's sentence before a whole file that may replace one there (`REPLACES_FILE`). */
const REPLACES_FILE =
  "Replaces the file that is there now; what it holds now is not shown.";

/** The `\` line the engine writes after the last line of a part that ends with a line break. */
const ENDS_WITH_LINE_BREAK = "\\ Ends with a line break";

/** A diff with counts written out, for shapes `diffOf` does not make. */
function rawDiff(path: string, lines: string[]): FileDiff {
  const body = lines.filter(
    (l) => !l.startsWith("--- ") && !l.startsWith("+++ "),
  );
  return {
    path,
    patch: lines.length > 0 ? `${lines.join("\n")}\n` : "",
    added: body.filter((l) => l[0] === "+").length,
    removed: body.filter((l) => l[0] === "-").length,
  };
}

/**
 * The shapes real agents send now (`ask codex-edit`, `ask codex-new`, `ask write`, `ask part`,
 * `ask agy-edit`, `ask cut`), as the engine builds them:
 * - `codex-edit`: a Codex change to a file that is there: the server's own diff, hunks only, and
 *   no text beside it (only diffs);
 * - `codex-new`: a Codex new file, from `--- /dev/null`, with the request's labelled fields;
 * - `write`: Claude Code's `Write` over a file that is there: the engine's sentence, then the rest
 *   of the input as indented JSON, and the whole file from `--- /dev/null`;
 * - `part`: Claude Code's `Edit`, a part of a file that ends with a line break;
 * - `agy-edit`: an Antigravity edit: its input as indented JSON of short texts, and a diff whose
 *   `---`/`+++` lines (a deep absolute path) are longer than the card is wide;
 * - `cut`: a change the engine cut at 256 KiB: fewer lines than the counts say, and one with none;
 * - `paths`: a Codex change (hunks only) to files whose paths must be shown exactly as sent: one
 *   with `..` in it, one with spaces before and after, one with a hidden character the engine
 *   wrote out (`\u{9}`), and a very long one.
 */
export function demoRealApproval(
  shape: string,
  root: string,
): DemoEditApproval | undefined {
  switch (shape) {
    case "paths": {
      const change = hunk(1, 1, ["-old", "+new"]);
      return {
        tool: "Edit files",
        detail: "",
        diffs: [
          rawDiff("src/a/../b/config.ts", change),
          rawDiff(`  ${root}/notes.txt `, change),
          rawDiff(`${root}/tab\\u{9}name.ts`, change),
          rawDiff(
            `${root}/${"very-long-folder-name/".repeat(8)}and-a-file-name-that-goes-on-and-on.ts`,
            change,
          ),
        ],
      };
    }
    case "codex-edit": {
      const path = `${root}/src/server/routes.ts`;
      return {
        tool: "Edit files",
        detail: "",
        diffs: [
          rawDiff(
            path,
            hunk(14, 14, [
              ' router.get("/health", health);',
              '-router.get("/status", status);',
              '+router.get("/status", withCache(status, 30));',
              ' router.post("/login", login);',
            ]),
          ),
        ],
      };
    }
    case "codex-new": {
      const path = `${root}/config/cache.toml`;
      return {
        tool: "Edit files",
        detail: ["reason: Add the cache settings", `grantRoot: ${root}`].join(
          "\n",
        ),
        diffs: [
          diffOf(null, path, [
            hunk(0, 1, [
              "+[cache]",
              '+backend = "memory"',
              "+ttl_seconds = 30",
            ]),
          ]),
        ],
      };
    }
    case "write": {
      const path = `${root}/README.md`;
      return {
        tool: "Write",
        detail: `${REPLACES_FILE}\n${JSON.stringify({ file_path: path }, null, 2)}`,
        diffs: [
          diffOf(null, path, [
            hunk(0, 1, [
              "+# Relay",
              "+",
              "+Sessions with every agent, in one window.",
            ]),
          ]),
        ],
      };
    }
    case "part": {
      const path = `${root}/src/sessions/lib/retry.ts`;
      return {
        tool: "Edit",
        detail: JSON.stringify(
          { file_path: path, replace_all: false },
          null,
          2,
        ),
        diffs: [
          rawDiff(path, [
            `--- ${side("a", path)}`,
            `+++ ${side("b", path)}`,
            ...hunk(1, 1, [
              " export async function retry<T>(run: () => Promise<T>) {",
              "-  return run();",
              ENDS_WITH_LINE_BREAK,
              "+  return withBackoff(run);",
              ENDS_WITH_LINE_BREAK,
            ]),
          ]),
        ],
      };
    }
    case "agy-edit": {
      const path = `${root}/docs/meeting-notes/2026/december/planning-and-review/weekly-planning-and-review-notes-for-the-sessions-page.txt`;
      return {
        tool: "Edit weekly-planning-and-review-notes-for-the-sessions-page.txt",
        detail: JSON.stringify(
          { Path: path, Instruction: "Add the action items from today" },
          null,
          2,
        ),
        diffs: [
          rawDiff(path, [
            `--- ${side("a", path)}`,
            `+++ ${side("b", path)}`,
            ...hunk(3, 3, [
              " ## Action items",
              "-- none yet",
              "+- Check the chips row at 390 px in Turkish",
              "+- Look at the limits row with real numbers",
              ENDS_WITH_LINE_BREAK,
            ]),
          ]),
        ],
      };
    }
    case "cut": {
      const shown = `${root}/src/generated/schema.ts`;
      const none = `${root}/src/generated/fixtures.json`;
      const cut = rawDiff(shown, [
        `--- ${side("a", shown)}`,
        `+++ ${side("b", shown)}`,
        ...hunk(1, 1, [
          "-export const VERSION = 3;",
          "+export const VERSION = 4;",
          ...Array.from(
            { length: 6 },
            (_, i) => `+export const FIELD_${i} = ${i};`,
          ),
        ]),
      ]);
      return {
        tool: "Edit files",
        detail: "",
        diffs: [
          // The engine counted the whole change; the patch holds what fit.
          { ...cut, added: 1840, removed: 312 },
          { path: none, patch: "", added: 2400, removed: 0 },
        ],
      };
    }
    default:
      return undefined;
  }
}

/** `ask edits`: three files in one change, one of them new. */
export function demoEditsApproval(root: string): DemoEditApproval {
  const store = `${root}/src/sessions/store/store.ts`;
  const test = `${root}/tests/retry.test.ts`;
  return {
    tool: "fileChange",
    detail: [
      "reason: Use the new retry helper in the store and test it",
      `grantRoot: ${root}`,
    ].join("\n"),
    diffs: [
      retryDiff(root),
      diffOf(store, store, [
        hunk(12, 12, [
          ' import { randomUuid } from "../id";',
          '+import { retry } from "../lib/retry";',
          " ",
        ]),
        hunk(820, 821, [
          '-      const res = await client.call("thread.send", params);',
          '+      const res = await retry(() => client.call("thread.send", params));',
          "       return res;",
        ]),
      ]),
      diffOf(null, test, [
        hunk(0, 1, [
          '+import assert from "node:assert/strict";',
          '+import test from "node:test";',
          '+import { retry } from "../src/sessions/lib/retry";',
          "+",
          '+test("retry gives the first answer that arrives", async () => {',
          "+  let tries = 0;",
          "+  const value = await retry(async () => (++tries < 2 ? Promise.reject() : 7));",
          "+  assert.equal(value, 7);",
          "+});",
        ]),
      ]),
    ],
  };
}
