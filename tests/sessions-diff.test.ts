import assert from "node:assert/strict";
import test from "node:test";
import {
  classifyPatchLines,
  parseUnifiedDiff,
  type ParsedFile,
} from "../src/sessions/lib/diff";

function lines(...parts: string[]): string {
  return `${parts.join("\n")}\n`;
}

function summary(file: ParsedFile) {
  return {
    oldPath: file.oldPath,
    newPath: file.newPath,
    binary: file.binary,
    added: file.added,
    removed: file.removed,
  };
}

// Output of `git diff --cached -M` in a scratch repository.
const GIT_OUTPUT = lines(
  "diff --git a/bin.dat b/bin.dat",
  "new file mode 100644",
  "index 0000000..bdc955b",
  "Binary files /dev/null and b/bin.dat differ",
  "diff --git a/del.txt b/del.txt",
  "deleted file mode 100644",
  "index abaddc0..0000000",
  "--- a/del.txt",
  "+++ /dev/null",
  "@@ -1 +0,0 @@",
  "-del",
  "diff --git a/new.txt b/new.txt",
  "new file mode 100644",
  "index 0000000..3e75765",
  "--- /dev/null",
  "+++ b/new.txt",
  "@@ -0,0 +1 @@",
  "+new",
  "diff --git a/ren.txt b/ren2.txt",
  "similarity index 55%",
  "rename from ren.txt",
  "rename to ren2.txt",
  "index d498ffc..a484ea0 100644",
  "--- a/ren.txt",
  "+++ b/ren2.txt",
  "@@ -1,2 +1,2 @@",
  " keep",
  "-old",
  "+new",
  "diff --git a/same.txt b/same2.txt",
  "similarity index 100%",
  "rename from same.txt",
  "rename to same2.txt",
  "diff --git a/sp ace.txt b/sp ace.txt",
  "index 422c2b7..55dce13 100644",
  "--- a/sp ace.txt\t",
  "+++ b/sp ace.txt\t",
  "@@ -1,2 +1,2 @@",
  " a",
  "-b",
  "+B",
  'diff --git "a/sp\\303\\244ce.txt" "b/sp\\303\\244ce.txt"',
  "index 587be6b..e25f181 100644",
  '--- "a/sp\\303\\244ce.txt"',
  '+++ "b/sp\\303\\244ce.txt"',
  "@@ -1 +1 @@",
  "-x",
  "+y",
  "\\ No newline at end of file",
);

test("several files in one git diff come out as files with paths and counts", () => {
  const files = parseUnifiedDiff(GIT_OUTPUT);
  assert.deepEqual(files.map(summary), [
    {
      oldPath: undefined,
      newPath: "bin.dat",
      binary: true,
      added: 0,
      removed: 0,
    },
    {
      oldPath: "del.txt",
      newPath: undefined,
      binary: false,
      added: 0,
      removed: 1,
    },
    {
      oldPath: undefined,
      newPath: "new.txt",
      binary: false,
      added: 1,
      removed: 0,
    },
    {
      oldPath: "ren.txt",
      newPath: "ren2.txt",
      binary: false,
      added: 1,
      removed: 1,
    },
    {
      oldPath: "same.txt",
      newPath: "same2.txt",
      binary: false,
      added: 0,
      removed: 0,
    },
    {
      oldPath: "sp ace.txt",
      newPath: "sp ace.txt",
      binary: false,
      added: 1,
      removed: 1,
    },
    {
      oldPath: "späce.txt",
      newPath: "späce.txt",
      binary: false,
      added: 1,
      removed: 1,
    },
  ]);
});

test("a rename with changes keeps its hunk; a pure rename has no lines", () => {
  const files = parseUnifiedDiff(GIT_OUTPUT);
  const renamed = files[3];
  assert.deepEqual(renamed.lines, [
    { kind: "hunk", text: "@@ -1,2 +1,2 @@" },
    { kind: "context", text: "keep", oldNo: 1, newNo: 1 },
    { kind: "removed", text: "old", oldNo: 2 },
    { kind: "added", text: "new", newNo: 2 },
  ]);
  assert.deepEqual(files[4].lines, []);
  assert.deepEqual(files[3].noNewlineAtEnd, { old: false, new: false });
});

test("a new file has no old path and a deleted file has no new path", () => {
  const [deleted, created] = parseUnifiedDiff(GIT_OUTPUT).slice(1, 3);
  assert.equal("newPath" in deleted, false);
  assert.equal(deleted.oldPath, "del.txt");
  assert.deepEqual(deleted.lines, [
    { kind: "hunk", text: "@@ -1 +0,0 @@" },
    { kind: "removed", text: "del", oldNo: 1 },
  ]);
  assert.equal("oldPath" in created, false);
  assert.equal(created.newPath, "new.txt");
  assert.deepEqual(created.lines[1], { kind: "added", text: "new", newNo: 1 });
});

test("binary files: the 'differ' line and a GIT binary patch whose data is skipped", () => {
  const files = parseUnifiedDiff(
    lines(
      "diff --git a/logo.png b/logo.png",
      "index 1111111..2222222 100644",
      "GIT binary patch",
      "literal 2",
      "JcmZQz1ONa700IC2",
      "",
      "literal 0",
      "HcmV?d00001",
      "",
      "diff --git a/a.txt b/a.txt",
      "--- a/a.txt",
      "+++ b/a.txt",
      "@@ -1 +1 @@",
      "-1",
      "+2",
      "Binary files a/x.bin and b/x.bin differ",
    ),
  );
  assert.deepEqual(files.map(summary), [
    {
      oldPath: "logo.png",
      newPath: "logo.png",
      binary: true,
      added: 0,
      removed: 0,
    },
    {
      oldPath: "a.txt",
      newPath: "a.txt",
      binary: false,
      added: 1,
      removed: 1,
    },
    {
      oldPath: "x.bin",
      newPath: "x.bin",
      binary: true,
      added: 0,
      removed: 0,
    },
  ]);
  assert.deepEqual(files[0].lines, []);
});

test("'No newline at end of file' is recorded on the side it follows and is not a line", () => {
  const [oldSide, newSide, both] = parseUnifiedDiff(
    lines(
      "diff --git a/o b/o",
      "--- a/o",
      "+++ b/o",
      "@@ -1 +1 @@",
      "-a",
      "\\ No newline at end of file",
      "+a",
      "diff --git a/n b/n",
      "--- a/n",
      "+++ b/n",
      "@@ -1 +1 @@",
      "-a",
      "+b",
      "\\ No newline at end of file",
      "diff --git a/c b/c",
      "--- a/c",
      "+++ b/c",
      "@@ -1,2 +1,2 @@",
      "-a",
      "+b",
      " c",
      "\\ No newline at end of file",
    ),
  );
  assert.deepEqual(oldSide.noNewlineAtEnd, { old: true, new: false });
  assert.deepEqual(newSide.noNewlineAtEnd, { old: false, new: true });
  assert.deepEqual(both.noNewlineAtEnd, { old: true, new: true });
  assert.equal(oldSide.lines.length, 3);
  assert.deepEqual(oldSide.lines[2], { kind: "added", text: "a", newNo: 1 });
  assert.equal(both.lines.length, 4);
});

test("quoted paths: a space and a quote, octal escapes as UTF-8, and a tab escape", () => {
  const files = parseUnifiedDiff(
    lines(
      'diff --git "a/say \\"hi\\".txt" "b/say \\"hi\\".txt"',
      "index 1..2 100644",
      '--- "a/say \\"hi\\".txt"',
      '+++ "b/say \\"hi\\".txt"',
      "@@ -1 +1 @@",
      "-a",
      "+b",
      'diff --git "a/\\346\\227\\245\\346\\234\\254 file.txt" "b/tab\\there.txt"',
      "similarity index 90%",
      'rename from "\\346\\227\\245\\346\\234\\254 file.txt"',
      'rename to "tab\\there.txt"',
      'diff --git a/plain.txt "b/new \\"name\\""',
      "similarity index 100%",
    ),
  );
  assert.deepEqual(
    files.map((file) => [file.oldPath, file.newPath]),
    [
      ['say "hi".txt', 'say "hi".txt'],
      ["日本 file.txt", "tab\there.txt"],
      ["plain.txt", 'new "name"'],
    ],
  );
});

test("a/ and b/ are stripped only when the header has them", () => {
  const files = parseUnifiedDiff(
    lines(
      "diff --git x.txt x.txt",
      "--- x.txt",
      "+++ x.txt",
      "@@ -1 +1 @@",
      "-1",
      "+2",
      "diff --git a/b/c.txt b/b/c.txt",
      "--- a/b/c.txt",
      "+++ b/b/c.txt",
      "@@ -1 +1 @@",
      "-1",
      "+2",
      "--- old/a.txt\t2024-01-01 10:00:00.000000000 +0100",
      "+++ new/a.txt\t2024-01-02 10:00:00.000000000 +0100",
      "@@ -1 +1 @@",
      "-1",
      "+2",
    ),
  );
  assert.deepEqual(
    files.map((file) => [file.oldPath, file.newPath]),
    [
      ["x.txt", "x.txt"],
      ["b/c.txt", "b/c.txt"],
      ["old/a.txt", "new/a.txt"],
    ],
  );
});

test("inside a hunk, lines that look like headers are content until the counts run out", () => {
  const files = parseUnifiedDiff(
    lines(
      "diff --git a/notes.md b/notes.md",
      "--- a/notes.md",
      "+++ b/notes.md",
      "@@ -1,3 +1,3 @@",
      "--- a/x",
      "+++ b/x",
      " @@ -1 +1 @@",
      "-- c",
      "++ d",
      "--- a/other.txt",
      "+++ b/other.txt",
      "@@ -1 +1 @@",
      "-o",
      "+p",
    ),
  );
  assert.equal(files.length, 2);
  assert.deepEqual(files[0].lines, [
    { kind: "hunk", text: "@@ -1,3 +1,3 @@" },
    { kind: "removed", text: "-- a/x", oldNo: 1 },
    { kind: "added", text: "++ b/x", newNo: 1 },
    { kind: "context", text: "@@ -1 +1 @@", oldNo: 2, newNo: 2 },
    { kind: "removed", text: "- c", oldNo: 3 },
    { kind: "added", text: "+ d", newNo: 3 },
  ]);
  assert.deepEqual(summary(files[1]), {
    oldPath: "other.txt",
    newPath: "other.txt",
    binary: false,
    added: 1,
    removed: 1,
  });
});

test("line numbers follow the hunk headers across several hunks", () => {
  const [file] = parseUnifiedDiff(
    lines(
      "--- a/f",
      "+++ b/f",
      "@@ -10,3 +10,4 @@ function one() {",
      " a",
      "+b",
      " c",
      " d",
      "@@ -40 +41,0 @@",
      "-gone",
    ),
  );
  assert.deepEqual(
    file.lines.map((line) => [line.kind, line.oldNo, line.newNo]),
    [
      ["hunk", undefined, undefined],
      ["context", 10, 10],
      ["added", undefined, 11],
      ["context", 11, 12],
      ["context", 12, 13],
      ["hunk", undefined, undefined],
      ["removed", 40, undefined],
    ],
  );
  assert.equal(file.lines[0].text, "@@ -10,3 +10,4 @@ function one() {");
});

test("text that is no diff at all gives no files", () => {
  assert.deepEqual(parseUnifiedDiff(""), []);
  assert.deepEqual(parseUnifiedDiff("hello\nworld\n+not\n-a diff\n"), []);
  assert.deepEqual(
    parseUnifiedDiff("@@ not a hunk @@\n--- only one side\n"),
    [],
  );
});

test("text before the first file is dropped and unknown lines between files are meta", () => {
  const [file] = parseUnifiedDiff(
    lines(
      "commit 0123456789abcdef",
      "Author: Someone",
      "",
      "diff --git a/f b/f",
      "old mode 100644",
      "new mode 100755",
    ),
  );
  assert.deepEqual(summary(file), {
    oldPath: "f",
    newPath: "f",
    binary: false,
    added: 0,
    removed: 0,
  });
  assert.deepEqual(file.lines, [
    { kind: "meta", text: "old mode 100644" },
    { kind: "meta", text: "new mode 100755" },
  ]);
});

test("a diff cut in the middle of a hunk gives the lines that are there", () => {
  const files = parseUnifiedDiff(
    "diff --git a/f b/f\n--- a/f\n+++ b/f\n@@ -1,5 +1,6 @@\n a\n-b\n+c\n+d",
  );
  assert.equal(files.length, 1);
  assert.deepEqual(
    files[0].lines.map((line) => line.kind),
    ["hunk", "context", "removed", "added", "added"],
  );
  assert.equal(files[0].lines[4].text, "d");
  // A hunk cut short by the next file's header.
  const two = parseUnifiedDiff(
    lines(
      "diff --git a/f b/f",
      "@@ -1,9 +1,9 @@",
      "-a",
      "diff --git a/g b/g",
      "@@ -1 +1 @@",
      "-x",
      "+y",
    ),
  );
  assert.deepEqual(
    two.map((file) => [file.newPath, file.added, file.removed]),
    [
      ["f", 0, 1],
      ["g", 1, 1],
    ],
  );
  // A header with nothing after it.
  assert.deepEqual(parseUnifiedDiff("diff --git a/f b/f").map(summary), [
    {
      oldPath: "f",
      newPath: "f",
      binary: false,
      added: 0,
      removed: 0,
    },
  ]);
});

test("CRLF: headers lose the carriage return, added and removed lines keep it", () => {
  const [file] = parseUnifiedDiff(
    [
      "diff --git a/w.txt b/w.txt",
      "--- a/w.txt",
      "+++ b/w.txt",
      "@@ -1,2 +1,2 @@ tail",
      " same",
      "-old",
      "+new",
      "",
    ].join("\r\n"),
  );
  assert.equal(file.oldPath, "w.txt");
  assert.equal(file.newPath, "w.txt");
  assert.deepEqual(file.lines, [
    { kind: "hunk", text: "@@ -1,2 +1,2 @@ tail" },
    { kind: "context", text: "same\r", oldNo: 1, newNo: 1 },
    { kind: "removed", text: "old\r", oldNo: 2 },
    { kind: "added", text: "new\r", newNo: 2 },
  ]);
});

test("a 5 MB diff parses in well under a second", () => {
  const parts: string[] = [];
  let size = 0;
  for (let n = 0; size < 5 * 1024 * 1024; n++) {
    const chunk = lines(
      `diff --git a/src/file-${n}.ts b/src/file-${n}.ts`,
      "index 1111111..2222222 100644",
      `--- a/src/file-${n}.ts`,
      `+++ b/src/file-${n}.ts`,
      "@@ -1,8 +1,8 @@ export function example() {",
      "   const first = compute(1, 2, 3);",
      "-  const second = compute(4, 5, 6);",
      "+  const second = compute(4, 5, 7);",
      "   const third = compute(7, 8, 9);",
      "   const fourth = compute(10, 11, 12);",
      "-  return first + second;",
      "+  return first + second + third;",
      "   // trailing context line one",
      "   // trailing context line two",
      "   // trailing context line three",
    );
    parts.push(chunk);
    size += chunk.length;
  }
  const text = parts.join("");
  const started = performance.now();
  const files = parseUnifiedDiff(text);
  const elapsed = performance.now() - started;
  assert.equal(files.length, parts.length);
  assert.equal(files[files.length - 1].added, 2);
  assert.ok(elapsed < 1000, `took ${elapsed.toFixed(0)} ms`);
});

test("random diff-like text never throws and keeps every file well formed", () => {
  const pieces = [
    "diff --git a/x b/y",
    "--- a/x",
    "+++ b/y",
    "--- /dev/null",
    "+++ /dev/null",
    "@@ -1,2 +1,3 @@",
    "@@ -0,0 +0,0 @@",
    "@@ -999999999,999999999 +1 @@",
    "+added",
    "-removed",
    " context",
    "",
    "\r",
    "\\ No newline at end of file",
    "Binary files a/x and b/y differ",
    "GIT binary patch",
    "rename from ",
    'rename to "unterminated',
    'diff --git "a/\\',
    "new file mode 100644",
    "deleted file mode 100644",
    "garbage",
  ];
  let seed = 7;
  const next = (): number => {
    seed = (seed * 1103515245 + 12345) % 2147483648;
    return seed;
  };
  for (let round = 0; round < 300; round++) {
    const count = next() % 60;
    const text = Array.from(
      { length: count },
      () => pieces[next() % pieces.length],
    ).join(next() % 2 === 0 ? "\n" : "\r\n");
    const files = parseUnifiedDiff(text);
    for (const file of files) {
      assert.equal(
        file.added,
        file.lines.filter((line) => line.kind === "added").length,
      );
      assert.equal(
        file.removed,
        file.lines.filter((line) => line.kind === "removed").length,
      );
    }
    classifyPatchLines(text);
  }
});

test("classifyPatchLines: one result per line of a patch without a git header", () => {
  assert.deepEqual(
    classifyPatchLines(
      "--- a/f\n+++ b/f\n@@ -1,2 +1,2 @@\n--- x\n+++ y\n\\ No newline at end of file\n",
    ),
    [
      { kind: "meta", text: "--- a/f" },
      { kind: "meta", text: "+++ b/f" },
      { kind: "hunk", text: "@@ -1,2 +1,2 @@" },
      { kind: "removed", text: "-- x", oldNo: 1 },
      { kind: "added", text: "++ y", newNo: 1 },
      { kind: "meta", text: "\\ No newline at end of file" },
    ],
  );
  // Without a hunk header the first character decides, and there are no numbers.
  assert.deepEqual(classifyPatchLines("+a\n-b\n c\nnote"), [
    { kind: "added", text: "a" },
    { kind: "removed", text: "b" },
    { kind: "context", text: "c" },
    { kind: "meta", text: "note" },
  ]);
  assert.deepEqual(classifyPatchLines(""), []);
});
