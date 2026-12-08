// Reads unified diffs (`git diff`, `diff -u`) into files and classified lines.
//
// The input is untrusted text from an agent or a tool. The parser never throws, every loop step
// consumes a line, and the work grows linearly with the input. A line it does not understand is
// kept: as `context` inside a hunk, as `meta` outside one.

export type DiffLineKind = "context" | "added" | "removed" | "hunk" | "meta";

export interface DiffLine {
  kind: DiffLineKind;
  text: string;
  oldNo?: number;
  newNo?: number;
}

export interface ParsedFile {
  /** Absent for a new file. */
  oldPath?: string;
  /** Absent for a deleted file. */
  newPath?: string;
  binary: boolean;
  added: number;
  removed: number;
  /**
   * Hunk headers included. The `diff --git`, `index`, `---`, `+++`, rename, copy, similarity,
   * new file and deleted file headers are not; they are read into the fields above. A mode change
   * (`old mode`, `new mode`) stays as `meta`.
   */
  lines: DiffLine[];
  noNewlineAtEnd: { old: boolean; new: boolean };
}

const DEV_NULL = "/dev/null";

/** Counts are capped at nine digits so a hostile header cannot make them infinite. */
const HUNK_HEADER =
  /^@@ -(\d{1,9})(?:,(\d{1,9}))? \+(\d{1,9})(?:,(\d{1,9}))? @@(.*)$/;

interface Hunk {
  oldLeft: number;
  newLeft: number;
  oldNo: number;
  newNo: number;
}

type ContentKind = "context" | "added" | "removed";

interface ContentLine extends DiffLine {
  kind: ContentKind;
}

function splitLines(text: string): string[] {
  if (text === "") return [];
  const lines = text.split("\n");
  if (lines[lines.length - 1] === "") lines.pop();
  return lines;
}

function dropCr(line: string): string {
  return line.endsWith("\r") ? line.slice(0, -1) : line;
}

function parseHunkHeader(line: string): Hunk | null {
  const match = HUNK_HEADER.exec(line);
  if (!match) return null;
  const oldStart = Number(match[1]);
  const newStart = Number(match[3]);
  return {
    oldLeft: match[2] === undefined ? 1 : Number(match[2]),
    newLeft: match[4] === undefined ? 1 : Number(match[4]),
    oldNo: oldStart,
    newNo: newStart,
  };
}

function hunkDone(hunk: Hunk): boolean {
  return hunk.oldLeft <= 0 && hunk.newLeft <= 0;
}

/**
 * Classifies one line inside an open hunk. Returns null when the line cannot belong to the hunk
 * (a new file or hunk header arrived before the counts ran out); the caller then closes the hunk.
 */
function hunkLine(raw: string, hunk: Hunk): ContentLine | null {
  const first = raw.charAt(0);
  if (first === "+") {
    hunk.newLeft--;
    return { kind: "added", text: raw.slice(1), newNo: hunk.newNo++ };
  }
  if (first === "-") {
    hunk.oldLeft--;
    return { kind: "removed", text: raw.slice(1), oldNo: hunk.oldNo++ };
  }
  if (first === " " || raw === "" || raw === "\r") {
    // Some tools strip the space from an empty context line; git reads it as one.
    hunk.oldLeft--;
    hunk.newLeft--;
    return {
      kind: "context",
      text: first === " " ? raw.slice(1) : "",
      oldNo: hunk.oldNo++,
      newNo: hunk.newNo++,
    };
  }
  const line = dropCr(raw);
  if (line.startsWith("diff ") || HUNK_HEADER.test(line)) return null;
  // Not a hunk line: kept as context, without numbers, and without using up the counts.
  return { kind: "context", text: line };
}

// ---------------------------------------------------------------------------------------------
// Paths

const textEncoder = new TextEncoder();
const textDecoder = new TextDecoder("utf-8");

const ESCAPES: Record<string, number> = {
  a: 7,
  b: 8,
  t: 9,
  n: 10,
  v: 11,
  f: 12,
  r: 13,
  '"': 34,
  "\\": 92,
};

function isOctal(char: string): boolean {
  return char >= "0" && char <= "7";
}

/**
 * Reads a C-style quoted string starting at `start` (which holds `"`), as git writes a path with
 * special characters. Octal escapes are bytes, and the bytes are read as UTF-8.
 */
function readQuoted(
  text: string,
  start: number,
): { value: string; end: number } | null {
  const bytes: number[] = [];
  let i = start + 1;
  while (i < text.length) {
    const char = text.charAt(i);
    if (char === '"') {
      return {
        value: textDecoder.decode(Uint8Array.from(bytes)),
        end: i + 1,
      };
    }
    if (char === "\\" && i + 1 < text.length) {
      const next = text.charAt(i + 1);
      if (isOctal(next)) {
        let value = 0;
        let j = i + 1;
        while (j < text.length && j < i + 4 && isOctal(text.charAt(j))) {
          value = value * 8 + (text.charCodeAt(j) - 48);
          j++;
        }
        bytes.push(value & 0xff);
        i = j;
        continue;
      }
      const escaped = ESCAPES[next];
      if (escaped !== undefined) bytes.push(escaped);
      else for (const byte of textEncoder.encode(next)) bytes.push(byte);
      i += 2;
      continue;
    }
    const code = text.codePointAt(i) ?? 0;
    const width = code > 0xffff ? 2 : 1;
    if (code < 0x80) bytes.push(code);
    else
      for (const byte of textEncoder.encode(text.slice(i, i + width)))
        bytes.push(byte);
    i += width;
  }
  return null;
}

/** A path value that may be quoted. Unquoted, the whole text is the path unless `cutAtTab`. */
function readPathValue(text: string, cutAtTab: boolean): string {
  if (text.startsWith('"')) {
    const quoted = readQuoted(text, 0);
    if (quoted) return quoted.value;
  }
  if (cutAtTab) {
    const tab = text.indexOf("\t");
    if (tab >= 0) return text.slice(0, tab);
  }
  return text;
}

/** Splits "<x><separator><y>" into two paths; either side may be quoted. */
function splitPair(
  text: string,
  separator: string,
): { left: string; right: string } | null {
  if (text.startsWith('"')) {
    const left = readQuoted(text, 0);
    if (!left || !text.startsWith(separator, left.end)) return null;
    return {
      left: left.value,
      right: readPathValue(text.slice(left.end + separator.length), false),
    };
  }
  const quotedRight = text.indexOf(`${separator}"`);
  if (quotedRight >= 0) {
    const right = readQuoted(text, quotedRight + separator.length);
    if (right) return { left: text.slice(0, quotedRight), right: right.value };
  }
  // The usual case: the same path on both sides, so the separator sits in the middle.
  const half = (text.length - separator.length) / 2;
  if (Number.isInteger(half) && text.startsWith(separator, half)) {
    const left = text.slice(0, half);
    const right = text.slice(half + separator.length);
    if (left.slice(2) === right.slice(2) || left === right)
      return { left, right };
  }
  const at = text.indexOf(separator);
  if (at < 0) return null;
  return { left: text.slice(0, at), right: text.slice(at + separator.length) };
}

function hasPrefixes(oldRaw: string, newRaw: string): boolean {
  if (oldRaw === DEV_NULL && newRaw === DEV_NULL) return false;
  return (
    (oldRaw === DEV_NULL || oldRaw.startsWith("a/")) &&
    (newRaw === DEV_NULL || newRaw.startsWith("b/"))
  );
}

// ---------------------------------------------------------------------------------------------
// Files

interface Builder {
  file: ParsedFile;
  gitOld?: string;
  gitNew?: string;
  /** Whether the `diff --git` header used `a/` and `b/`; undefined without a readable header. */
  gitPrefixed?: boolean;
  headerOld?: string;
  headerNew?: string;
  renameOld?: string;
  renameNew?: string;
  isNew: boolean;
  isDeleted: boolean;
  sawHeaderPair: boolean;
  hasBody: boolean;
  inBinaryPatch: boolean;
  last: ContentKind | null;
}

function newBuilder(): Builder {
  return {
    file: {
      binary: false,
      added: 0,
      removed: 0,
      lines: [],
      noNewlineAtEnd: { old: false, new: false },
    },
    isNew: false,
    isDeleted: false,
    sawHeaderPair: false,
    hasBody: false,
    inBinaryPatch: false,
    last: null,
  };
}

function finish(builder: Builder): ParsedFile {
  let oldPath = builder.renameOld ?? builder.headerOld ?? builder.gitOld;
  let newPath = builder.renameNew ?? builder.headerNew ?? builder.gitNew;
  if (oldPath === undefined && !builder.isNew) oldPath = newPath;
  if (newPath === undefined && !builder.isDeleted) newPath = oldPath;
  const file: ParsedFile = { ...builder.file };
  if (!builder.isNew && oldPath !== undefined) file.oldPath = oldPath;
  if (!builder.isDeleted && newPath !== undefined) file.newPath = newPath;
  return file;
}

function stripSide(raw: string, prefix: string, strip: boolean): string {
  return strip && raw.startsWith(prefix) ? raw.slice(prefix.length) : raw;
}

function readGitHeader(builder: Builder, rest: string): void {
  const pair = splitPair(rest, " ");
  if (!pair) return;
  const prefixed = pair.left.startsWith("a/") && pair.right.startsWith("b/");
  builder.gitPrefixed = prefixed;
  builder.gitOld = stripSide(pair.left, "a/", prefixed);
  builder.gitNew = stripSide(pair.right, "b/", prefixed);
}

function setSides(builder: Builder, oldRaw: string, newRaw: string): void {
  const strip = builder.gitPrefixed ?? hasPrefixes(oldRaw, newRaw);
  if (oldRaw === DEV_NULL) builder.isNew = true;
  else builder.headerOld = stripSide(oldRaw, "a/", strip);
  if (newRaw === DEV_NULL) builder.isDeleted = true;
  else builder.headerNew = stripSide(newRaw, "b/", strip);
}

function markNoNewline(file: ParsedFile, last: ContentKind | null): void {
  if (last === "removed" || last === "context") file.noNewlineAtEnd.old = true;
  if (last === "added" || last === "context") file.noNewlineAtEnd.new = true;
}

/**
 * Extended git headers read into fields, or not worth a line, and not kept. A mode change has no
 * field and stays a `meta` line.
 */
function readExtendedHeader(builder: Builder, line: string): boolean {
  if (
    line.startsWith("index ") ||
    line.startsWith("similarity index ") ||
    line.startsWith("dissimilarity index ")
  )
    return true;
  if (line.startsWith("new file mode")) {
    builder.isNew = true;
    return true;
  }
  if (line.startsWith("deleted file mode")) {
    builder.isDeleted = true;
    return true;
  }
  for (const [label, side] of [
    ["rename from ", "old"],
    ["copy from ", "old"],
    ["rename to ", "new"],
    ["copy to ", "new"],
  ] as const) {
    if (line.startsWith(label)) {
      const value = readPathValue(line.slice(label.length), false);
      if (side === "old") builder.renameOld = value;
      else builder.renameNew = value;
      return true;
    }
  }
  return false;
}

interface ParseState {
  files: ParsedFile[];
  current: Builder | null;
  hunk: Hunk | null;
}

function startFile(state: ParseState): Builder {
  if (state.current) state.files.push(finish(state.current));
  const builder = newBuilder();
  state.current = builder;
  state.hunk = null;
  return builder;
}

/** Reads `git diff` (or `diff -u`) output for any number of files. Never throws. */
export function parseUnifiedDiff(text: string): ParsedFile[] {
  const lines = splitLines(typeof text === "string" ? text : "");
  const state: ParseState = { files: [], current: null, hunk: null };

  for (let i = 0; i < lines.length; i++) {
    const raw = lines[i];
    const builder = state.current;

    if (state.hunk && builder) {
      if (raw.startsWith("\\")) {
        markNoNewline(builder.file, builder.last);
        continue;
      }
      const line = hunkLine(raw, state.hunk);
      if (line) {
        builder.file.lines.push(line);
        if (line.kind === "added") builder.file.added++;
        else if (line.kind === "removed") builder.file.removed++;
        builder.last = line.kind;
        if (hunkDone(state.hunk)) state.hunk = null;
        continue;
      }
      state.hunk = null;
    }

    const line = dropCr(raw);

    if (builder?.inBinaryPatch) {
      if (!line.startsWith("diff ")) continue;
      builder.inBinaryPatch = false;
    }

    if (line.startsWith("diff ")) {
      const next = startFile(state);
      if (line.startsWith("diff --git "))
        readGitHeader(next, line.slice("diff --git ".length));
      continue;
    }

    const header = parseHunkHeader(line);
    if (header) {
      const target = builder ?? startFile(state);
      target.hasBody = true;
      target.last = null;
      target.file.lines.push({ kind: "hunk", text: line });
      state.hunk = hunkDone(header) ? null : header;
      continue;
    }

    if (
      line.startsWith("--- ") &&
      i + 1 < lines.length &&
      lines[i + 1].startsWith("+++ ")
    ) {
      const target =
        !builder || builder.sawHeaderPair || builder.hasBody
          ? startFile(state)
          : builder;
      target.sawHeaderPair = true;
      setSides(
        target,
        readPathValue(line.slice(4), true),
        readPathValue(dropCr(lines[i + 1]).slice(4), true),
      );
      i++;
      continue;
    }

    if (line.startsWith("Binary files ") && line.endsWith(" differ")) {
      const target = !builder || builder.hasBody ? startFile(state) : builder;
      target.file.binary = true;
      target.hasBody = true;
      const pair = splitPair(
        line.slice("Binary files ".length, -" differ".length),
        " and ",
      );
      if (pair) setSides(target, pair.left, pair.right);
      continue;
    }

    // Text before the first file (a commit message, a mail header) belongs to no file.
    if (!builder) continue;

    if (line.startsWith("\\")) {
      markNoNewline(builder.file, builder.last);
      continue;
    }

    if (line === "GIT binary patch") {
      builder.file.binary = true;
      builder.hasBody = true;
      builder.inBinaryPatch = true;
      continue;
    }

    if (!builder.hasBody && !builder.sawHeaderPair) {
      if (readExtendedHeader(builder, line)) continue;
    }

    builder.last = null;
    builder.file.lines.push({ kind: "meta", text: line });
  }

  if (state.current) state.files.push(finish(state.current));
  return state.files;
}

/**
 * Classifies the lines of one file's patch that carries no `diff --git` header, one result per
 * input line: `---` and `+++` lines and the "\ No newline at end of file" marker are `meta`.
 * Before the first hunk header the lines are read by their first character, without numbers.
 */
export function classifyPatchLines(patch: string): DiffLine[] {
  const out: DiffLine[] = [];
  const lines = splitLines(typeof patch === "string" ? patch : "");
  let hunk: Hunk | null = null;
  let seenHunk = false;

  for (const raw of lines) {
    if (hunk) {
      if (raw.startsWith("\\")) {
        out.push({ kind: "meta", text: dropCr(raw) });
        continue;
      }
      const line = hunkLine(raw, hunk);
      if (line) {
        out.push(line);
        if (hunkDone(hunk)) hunk = null;
        continue;
      }
      hunk = null;
    }

    const line = dropCr(raw);
    const header = parseHunkHeader(line);
    if (header) {
      seenHunk = true;
      out.push({ kind: "hunk", text: line });
      hunk = hunkDone(header) ? null : header;
      continue;
    }

    if (!seenHunk) {
      if (raw.startsWith("+") && !line.startsWith("+++ ")) {
        out.push({ kind: "added", text: raw.slice(1) });
        continue;
      }
      if (raw.startsWith("-") && !line.startsWith("--- ")) {
        out.push({ kind: "removed", text: raw.slice(1) });
        continue;
      }
      if (raw.startsWith(" ")) {
        out.push({ kind: "context", text: raw.slice(1) });
        continue;
      }
    }
    out.push({ kind: "meta", text: line });
  }
  return out;
}
