// The Sessions page at its edges (B8b-1): an approval's input as labelled lines only when every
// character of it can be said that way, a cut diff that says so, the shapes real agents send now,
// and a message of images only drawn without a bubble.

import assert from "node:assert/strict";
import test from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import type { FileDiff, Item } from "../shared/sessions";
import { I18nContext } from "../src/data/i18n";
import { demoRealApproval } from "../src/sessions/client/demo-approvals";
import {
  REPLACES_FILE_SENTENCE,
  SHORT_VALUE_CHARS,
  approvalFields,
} from "../src/sessions/lib/approval-fields";
import { isImageOnly } from "../src/sessions/lib/timeline";
import { ApprovalCard } from "../src/sessions/view/ApprovalCard";
import { ApprovalContent } from "../src/sessions/view/ApprovalParts";
import {
  DiffBlock,
  isCutPatch,
  patchRows,
} from "../src/sessions/view/DiffBlock";
import { i18nValue } from "./i18n";

const pretty = (value: unknown) => JSON.stringify(value, null, 2);

function approval(
  detail: string,
  diffs: FileDiff[] = [],
  tool = "Edit notes.txt",
): Extract<Item, { type: "approval" }> {
  return {
    id: "i1",
    threadId: "t1",
    seq: 1,
    turn: 1,
    status: "in-progress",
    type: "approval",
    tool,
    detail,
    diffs,
    options: [
      { id: "allow-once", choice: "allow-once" },
      { id: "deny", choice: "deny" },
    ],
    createdAt: 0,
    updatedAt: 0,
  } as Extract<Item, { type: "approval" }>;
}

function render(node: ReturnType<typeof createElement>, language = "en") {
  return renderToStaticMarkup(
    createElement(
      I18nContext.Provider,
      { value: i18nValue(language as "en" | "tr") },
      node,
    ),
  );
}

const card = (item: Extract<Item, { type: "approval" }>) =>
  render(createElement(ApprovalCard, { item, onDecide: () => {} }));

/** The text a browser shows, entities read back, tags dropped. */
const shown = (html: string) =>
  html
    .replace(/<[^>]+>/g, "")
    .replace(/&quot;/g, '"')
    .replace(/&#x27;/g, "'")
    .replace(/&lt;/g, "<")
    .replace(/&gt;/g, ">")
    .replace(/&amp;/g, "&");

test("approval fields: one flat object of short texts reads as labelled lines, in its own order", () => {
  const path = "/Users/me/Projects/notes/notes.txt";
  assert.deepEqual(approvalFields(pretty({ Path: path })), {
    lead: [],
    fields: [{ name: "Path", value: path }],
  });
  assert.deepEqual(
    approvalFields(pretty({ Path: path, Instruction: "Add the list" })),
    {
      lead: [],
      fields: [
        { name: "Path", value: path },
        { name: "Instruction", value: "Add the list" },
      ],
    },
  );
  // After the engine's sentence about a replaced file, alone or after each path.
  assert.deepEqual(
    approvalFields(`${REPLACES_FILE_SENTENCE}\n${pretty({ file_path: path })}`),
    {
      lead: [REPLACES_FILE_SENTENCE],
      fields: [{ name: "file_path", value: path }],
    },
  );
  assert.deepEqual(
    approvalFields(
      `a.txt: ${REPLACES_FILE_SENTENCE}\nb.txt: ${REPLACES_FILE_SENTENCE}\n${pretty({ Path: "a.txt" })}`,
    )?.lead,
    [`a.txt: ${REPLACES_FILE_SENTENCE}`, `b.txt: ${REPLACES_FILE_SENTENCE}`],
  );
});

test("approval fields: anything the lines could not say exactly stays as it came", () => {
  const cases = [
    // Not an object, or an empty one.
    "",
    "npm test",
    pretty(["a", "b"]),
    pretty({}),
    "null",
    // A value that is not text, or not short text.
    pretty({ file_path: "/a.txt", replace_all: false }),
    pretty({ Path: "/a.txt", Lines: 3 }),
    pretty({ Path: "/a.txt", Edit: { from: "a", to: "b" } }),
    pretty({ Content: "x".repeat(SHORT_VALUE_CHARS + 1) }),
    pretty({ Content: "two\nlines" }),
    pretty({ Content: "tab\there" }),
    pretty({ Content: " padded" }),
    pretty({ Content: "" }),
    // Characters a line would hide: a bidirectional mark, a zero-width space.
    pretty({ Path: "/a‮txt.exe" }),
    pretty({ Path: "/a​.txt" }),
    // A name that is not a plain word.
    pretty({ "Path: /etc/passwd\nOther": "x" }),
    pretty({ "two words": "x" }),
    // A repeated name, which parsing would fold into one.
    '{\n  "Path": "/a.txt",\n  "Path": "/b.txt"\n}',
    // Names a parser would reorder, another indentation, another way to write a character.
    '{\n  "b": "x",\n  "1": "y"\n}',
    '{"Path":"/a.txt"}',
    '{\n    "Path": "/a.txt"\n}',
    '{\n  "Path": "/\\u0061.txt"\n}',
    // Text before the object that is not the engine's sentence.
    `Allow this?\n${pretty({ Path: "/a.txt" })}`,
    // Text after it.
    `${pretty({ Path: "/a.txt" })}\nmore`,
  ];
  for (const detail of cases) {
    assert.equal(approvalFields(detail), undefined, JSON.stringify(detail));
  }
});

test("an approval card draws a flat input as labelled lines with every character, anything else as it came", () => {
  const path = "/Users/me/Projects/notes/notes.txt";
  const fields = card(approval(pretty({ Path: path, Mode: "append" })));
  assert.match(fields, /data-slot="approval-detail" data-shape="fields"/);
  assert.match(
    fields,
    /<dt[^>]*>Path:<\/dt><dd[^>]*>\/Users\/me\/Projects\/notes\/notes\.txt<\/dd>/,
  );
  assert.match(fields, /<dt[^>]*>Mode:<\/dt><dd[^>]*>append<\/dd>/);
  assert.doesNotMatch(fields, /<pre[^>]*data-slot="approval-detail"/);

  const kept = pretty({ file_path: path, replace_all: false });
  const raw = card(approval(kept));
  assert.doesNotMatch(raw, /data-shape="fields"/);
  const pre = /<pre data-slot="approval-detail"[^>]*>([\s\S]*?)<\/pre>/.exec(
    raw,
  );
  assert.equal(shown(pre?.[1] ?? ""), kept);

  // The engine's sentence stays a line of its own above the fields.
  const replaced = card(
    approval(`${REPLACES_FILE_SENTENCE}\n${pretty({ file_path: path })}`),
  );
  assert.match(
    replaced,
    /<p[^>]*>Replaces the file that is there now; what it holds now is not shown\.<\/p><dl/,
  );
});

test("a diff block whose patch holds fewer lines than its counts says the rest is not shown", () => {
  const whole: FileDiff = {
    path: "/tmp/r/a.ts",
    patch: "--- a/tmp/r/a.ts\n+++ b/tmp/r/a.ts\n@@ -1 +1 @@\n-old\n+new\n",
    added: 1,
    removed: 1,
  };
  assert.equal(isCutPatch(patchRows(whole.patch), whole), false);
  // `---`, `+++` and `\` lines are not lines of the change.
  const marked: FileDiff = {
    path: "/tmp/r/a.ts",
    patch:
      "--- a/tmp/r/a.ts\n+++ b/tmp/r/a.ts\n@@ -1 +1 @@\n-old\n\\ Ends with a line break\n+new\n\\ Ends with a line break\n",
    added: 1,
    removed: 1,
  };
  assert.equal(isCutPatch(patchRows(marked.patch), marked), false);
  const fewer = { ...whole, added: 40 };
  const none = { ...whole, patch: "", added: 3, removed: 0 };
  assert.equal(isCutPatch(patchRows(fewer.patch), fewer), true);
  assert.equal(isCutPatch(patchRows(none.patch), none), true);

  const block = (diff: FileDiff, language = "en") =>
    render(createElement(DiffBlock, { diff }), language);
  assert.doesNotMatch(block(whole), /data-slot="diff-cut"/);
  assert.match(
    block(fewer),
    /data-slot="diff-cut"[^>]*>The rest of this change is not shown</,
  );
  assert.match(
    block(none, "tr"),
    /data-slot="diff-cut"[^>]*>Bu değişikliğin kalanı gösterilmiyor</,
  );
});

test("the demo's approvals have the shapes real agents send now", () => {
  const root = "/Users/demo/projects/relay";
  const shape = (name: string) => {
    const made = demoRealApproval(name, root);
    assert.ok(made, name);
    return made;
  };
  // Codex, a file that is there: hunks only, and nothing but the diff.
  const codexEdit = shape("codex-edit");
  assert.equal(codexEdit.detail, "");
  assert.match(codexEdit.diffs[0].patch, /^@@ /);
  assert.doesNotMatch(codexEdit.diffs[0].patch, /^(---|\+\+\+) /m);
  const codexHtml = render(
    createElement(ApprovalContent, {
      item: approval(codexEdit.detail, codexEdit.diffs, codexEdit.tool),
    }),
  );
  assert.doesNotMatch(codexHtml, /data-slot="approval-detail"/);
  assert.match(codexHtml, /data-slot="approval-diff"/);
  // A new file from Codex, and Claude Code's Write: from /dev/null.
  for (const name of ["codex-new", "write"]) {
    assert.match(shape(name).diffs[0].patch, /^--- \/dev\/null\n\+\+\+ b\//);
  }
  assert.ok(shape("write").detail.startsWith(`${REPLACES_FILE_SENTENCE}\n`));
  // A part of a file that ends with a line break.
  assert.match(shape("part").diffs[0].patch, /^\\ Ends with a line break$/m);
  // Antigravity: a flat input, read as labelled lines; header lines longer than any card.
  const agy = shape("agy-edit");
  assert.deepEqual(
    approvalFields(agy.detail)?.fields.map((f) => f.name),
    ["Path", "Instruction"],
  );
  const header = agy.diffs[0].patch.split("\n")[0];
  assert.ok(header.startsWith("--- a/Users/demo/"));
  assert.ok(header.length > 120, `${header.length}`);
  // Cut: fewer lines than the counts, and one diff with none.
  const cut = shape("cut");
  assert.ok(cut.diffs.every((d) => isCutPatch(patchRows(d.patch), d)));
  assert.equal(demoRealApproval("nothing", root), undefined);
});

test("a message of images only is its images: the word sent in place of its text is not drawn", () => {
  assert.equal(
    isImageOnly({ text: "(image)", attachments: ["a"] }, "(image)"),
    true,
  );
  // A message with text, or the same word with no image, keeps its bubble.
  assert.equal(
    isImageOnly({ text: "see (image)", attachments: ["a"] }, "(image)"),
    false,
  );
  assert.equal(
    isImageOnly({ text: "(image)", attachments: [] }, "(image)"),
    false,
  );
});
