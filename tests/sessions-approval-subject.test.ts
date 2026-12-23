// What an approval's line in the stream and its card's title say it asks for.
import assert from "node:assert/strict";
import test from "node:test";
import type { FileDiff } from "../shared/sessions";
import {
  approvalKind,
  approvalSubject,
} from "../src/sessions/lib/approval-subject";

const diff = (path: string): FileDiff => ({
  path,
  patch: "",
  added: 1,
  removed: 0,
});
const asked = (tool: string, detail: string, paths: string[] = []) => ({
  tool,
  detail,
  diffs: paths.map(diff),
});

test("an approval asks to change files, to run a command, or for what only its tool's name says", () => {
  assert.equal(approvalKind(asked("Edit", "{}", ["/r/a.ts"])), "files");
  for (const tool of ["Bash", "bash", "Shell", "Shell (human command)"]) {
    assert.equal(approvalKind(asked(tool, "ls")), "command", tool);
  }
  // A name that only holds the word says something else.
  for (const tool of ["WebFetch", "mcp__bash__run", "Bash output", "Network"]) {
    assert.equal(approvalKind(asked(tool, "ls")), "other", tool);
  }
});

test("a change is named by its files: inside the project the short way, each once, the paths as sent in the tooltip", () => {
  assert.deepEqual(
    approvalSubject(
      asked("MultiEdit", "", ["/r/src/a.ts", "/r/src/a.ts", "/Users/me/b.ts"]),
      "/r",
      "/Users/me",
    ),
    { text: "src/a.ts, ~/b.ts", title: "/r/src/a.ts\n/Users/me/b.ts" },
  );
});

test("a command is its first line; the rest of the text is in the tooltip", () => {
  assert.deepEqual(approvalSubject(asked("Bash", "npm test")), {
    text: "npm test",
  });
  assert.deepEqual(
    approvalSubject(asked("Shell", "\n npm test\nFolder: /r\n")),
    { text: "npm test", title: "npm test\nFolder: /r" },
  );
});

test("another tool is named, with the first thing it was given", () => {
  const fetch = JSON.stringify(
    { url: "https://a.dev", prompt: "Read" },
    null,
    2,
  );
  assert.deepEqual(approvalSubject(asked("WebFetch", fetch)), {
    tool: "WebFetch",
    text: "https://a.dev",
    title: fetch,
  });
  // A shape that is not a few short texts, or a heading, is said on one line.
  const query = JSON.stringify({ rows: 10, sql: "select 1" }, null, 2);
  assert.equal(
    approvalSubject(asked("mcp__db__query", query)).text,
    '{ "rows": 10, "sql": "select 1" }',
  );
  assert.equal(
    approvalSubject(asked("Permissions", "permissions:\nnetwork: on")).text,
    "permissions: network: on",
  );
  // Nothing but its name.
  assert.deepEqual(approvalSubject(asked("Reset", "")), { text: "Reset" });
});

test("a long text is cut, never inside a character", () => {
  const { text, title } = approvalSubject(asked("Bash", "😀".repeat(9_000)));
  assert.equal(text, `${"😀".repeat(300)}…`);
  assert.equal(title, `${"😀".repeat(2_000)}…`, "a tooltip has its end too");
});
