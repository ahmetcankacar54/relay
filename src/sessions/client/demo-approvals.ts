// Approvals for file changes in the demo engine (`ask edit`, `ask edits` and the seeded thread
// that waits with one), shaped as the engine sends them: the tool's name, the rest of its input as
// text, and each file change as a diff with hidden characters written out.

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
