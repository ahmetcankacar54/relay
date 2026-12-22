// The reverse patch of a turn (R4g contract §6), for a thread in its project's own folder: every
// edit the agent reported in that turn, reversed, the last first, as one unified patch the owner
// may check and apply. Nothing here applies it.
//
// The input is untrusted text from an agent. The reversing never throws, every step consumes a
// line, and a line it does not understand is kept as it is.

import type { FileDiff, Item } from "../../../shared/sessions";

const DEV_NULL = "/dev/null";

/** Counts are capped at nine digits, as in diff.ts, so a hostile header cannot make them huge. */
const HUNK_HEADER =
  /^@@ -(\d{1,9}(?:,\d{1,9})?) \+(\d{1,9}(?:,\d{1,9})?) @@(.*)$/;

const WIN_ABSOLUTE = /^[A-Za-z]:[\\/]/;

function isAbsolute(path: string): boolean {
  return path.startsWith("/") || WIN_ABSOLUTE.test(path);
}

/**
 * A path as the patch names it: relative to the project's folder when it lies inside it (a
 * Windows path compared without regard to case, its separators written "/"), else as it is.
 */
export function patchPath(path: string, projectPath?: string): string {
  const project = projectPath?.trim().replace(/[\\/]+$/, "");
  if (!project || !isAbsolute(path)) return path;
  if (WIN_ABSOLUTE.test(project) && WIN_ABSOLUTE.test(path)) {
    const inside = path.replace(/\\/g, "/");
    const root = `${project.replace(/\\/g, "/")}/`;
    return inside.toLowerCase().startsWith(root.toLowerCase())
      ? inside.slice(root.length) || path
      : path;
  }
  const root = `${project}/`;
  return path.startsWith(root) ? path.slice(root.length) || path : path;
}

/** `a/<path>` or `b/<path>`; an absolute path (outside the project) as it is. */
function prefixed(side: "a" | "b", path: string): string {
  return isAbsolute(path) ? path : `${side}/${path}`;
}

/**
 * The path of a `---` or `+++` header: `null` for /dev/null, the `a/` or `b/` taken off. Only a
 * `\t…` suffix (git's timestamp form) and a final `\r` are taken off: a name may end in a space,
 * and that space is part of it.
 */
function headerPath(rest: string): string | null | undefined {
  const tab = rest.indexOf("\t");
  const name = tab >= 0 ? rest.slice(0, tab) : rest.replace(/\r$/, "");
  if (name === DEV_NULL) return null;
  const path = name.replace(/^[ab]\//, "");
  return path || undefined;
}

interface HunkLine {
  sign: " " | "+" | "-";
  /** The line as it came, sign included (a context line may have lost its space). */
  raw: string;
  /** "\ No newline at end of file" and the like, after this line. */
  markers: string[];
}

interface OpenHunk {
  /** Markers that came before any line of the hunk: kept, right after its header. */
  lead: string[];
  oldRange: string;
  newRange: string;
  section: string;
  lines: HunkLine[];
  oldLeft: number;
  newLeft: number;
}

function rangeCount(range: string): number {
  const comma = range.indexOf(",");
  return comma < 0 ? 1 : Number(range.slice(comma + 1));
}

/** One hunk, reversed: its ranges swapped, and each run of changed lines written with what was
 * added first, now removed, then what was removed, now added back. Context stays in place. */
function writeHunk(hunk: OpenHunk, out: string[]): void {
  out.push(`@@ -${hunk.newRange} +${hunk.oldRange} @@${hunk.section}`);
  out.push(...hunk.lead);
  const flip = (line: HunkLine) => {
    out.push(`${line.sign === "+" ? "-" : "+"}${line.raw.slice(1)}`);
    out.push(...line.markers);
  };
  let run: HunkLine[] = [];
  const flushRun = () => {
    for (const line of run) if (line.sign === "+") flip(line);
    for (const line of run) if (line.sign === "-") flip(line);
    run = [];
  };
  for (const line of hunk.lines) {
    if (line.sign === " ") {
      flushRun();
      out.push(line.raw, ...line.markers);
    } else {
      run.push(line);
    }
  }
  flushRun();
}

/** A git extended header line, reversed; `undefined` when it is not one this knows. */
function reverseGitLine(
  line: string,
  path: (raw: string) => string,
): string | undefined {
  const git = /^diff --git a\/(\S+) b\/(\S+)$/.exec(line);
  if (git) {
    return `diff --git ${prefixed("a", path(git[2]!))} ${prefixed("b", path(git[1]!))}`;
  }
  const pairs: Array<[string, string]> = [
    ["new file mode ", "deleted file mode "],
    ["deleted file mode ", "new file mode "],
    ["old mode ", "new mode "],
    ["new mode ", "old mode "],
    ["rename from ", "rename to "],
    ["rename to ", "rename from "],
  ];
  for (const [from, to] of pairs) {
    if (line.startsWith(from)) return `${to}${line.slice(from.length)}`;
  }
  const index = /^index ([0-9a-f]+)\.\.([0-9a-f]+)(.*)$/.exec(line);
  if (index) return `index ${index[2]}..${index[1]}${index[3]}`;
  return undefined;
}

/**
 * One reported edit, reversed: its `---` and `+++` headers swapped (/dev/null turns a new file
 * into a deleted one and back), each hunk's ranges swapped, its `+` and `-` lines swapped; context
 * lines and "\ No newline at end of file" kept. Without headers, they are built from the edit's
 * path. Empty for an empty patch.
 */
export function reverseFilePatch(
  diff: Pick<FileDiff, "path" | "patch">,
  projectPath?: string,
): string {
  if (diff.patch.trim() === "") return "";
  const lines = diff.patch.split("\n");
  if (lines[lines.length - 1] === "") lines.pop();
  const path = (raw: string) => patchPath(raw, projectPath);
  const fallback = path(diff.path);

  const out: string[] = [];
  let hunk: OpenHunk | undefined;
  /** Whether the current file's `---` and `+++` headers were written. */
  let headed = false;

  const closeHunk = () => {
    if (hunk) writeHunk(hunk, out);
    hunk = undefined;
  };

  for (let i = 0; i < lines.length; i += 1) {
    const line = lines[i]!;
    const first = line[0];
    const exhausted = !hunk || (hunk.oldLeft <= 0 && hunk.newLeft <= 0);
    const header =
      line.startsWith("--- ") && (lines[i + 1] ?? "").startsWith("+++ ");

    // A marker belongs to the line before it, also after the hunk's last line.
    if (hunk && first === "\\") {
      (hunk.lines.at(-1)?.markers ?? hunk.lead).push(line);
      continue;
    }
    if (hunk && !(exhausted && header)) {
      if (!exhausted && (line === "" || first === " ")) {
        hunk.lines.push({ sign: " ", raw: line, markers: [] });
        hunk.oldLeft -= 1;
        hunk.newLeft -= 1;
        continue;
      }
      if (first === "-" || first === "+") {
        hunk.lines.push({ sign: first, raw: line, markers: [] });
        if (first === "-") hunk.oldLeft -= 1;
        else hunk.newLeft -= 1;
        continue;
      }
    }

    closeHunk();
    if (header) {
      const before = headerPath(line.slice(4));
      const after = headerPath(lines[i + 1]!.slice(4));
      // Reversed: what was the new file is the old one, and the other way round.
      const oldPath = after === null ? null : path(after ?? diff.path);
      const newPath = before === null ? null : path(before ?? diff.path);
      out.push(
        `--- ${oldPath === null ? DEV_NULL : prefixed("a", oldPath)}`,
        `+++ ${newPath === null ? DEV_NULL : prefixed("b", newPath)}`,
      );
      headed = true;
      i += 1;
      continue;
    }
    const range = HUNK_HEADER.exec(line.replace(/\r$/, ""));
    if (range) {
      if (!headed) {
        out.push(
          `--- ${prefixed("a", fallback)}`,
          `+++ ${prefixed("b", fallback)}`,
        );
        headed = true;
      }
      hunk = {
        lead: [],
        oldRange: range[1]!,
        newRange: range[2]!,
        section: range[3]!,
        lines: [],
        oldLeft: rangeCount(range[1]!),
        newLeft: rangeCount(range[2]!),
      };
      continue;
    }
    if (line.startsWith("diff --git ")) headed = false;
    out.push(reverseGitLine(line, path) ?? line);
  }
  closeHunk();
  return out.length > 0 ? `${out.join("\n")}\n` : "";
}

/** The edits a turn reported: its tool calls' diffs, in the order they came. A failed call changed
 * nothing, and a cancelled one (declined, or stopped before it ran) may not have run, so neither
 * reports anything to reverse. */
export function turnEdits(items: readonly Item[], turn: number): FileDiff[] {
  return items.flatMap((item) =>
    item.turn === turn && item.type === "tool-call" && reversibleStatus(item)
      ? item.diffs
      : [],
  );
}

/** Whether a tool call's diffs are edits it made: not a failed or a cancelled call. */
export function reversibleStatus(item: Pick<Item, "status">): boolean {
  return item.status !== "failed" && item.status !== "cancelled";
}

/** A patch with at least one hunk: one without any (whole-file text, a mode change, an empty
 * patch) has no lines this can reverse. */
const HAS_HUNK = /^@@ -\d{1,9}(?:,\d{1,9})? \+\d{1,9}(?:,\d{1,9})? @@/m;

/**
 * Every edit reversed, the last first, as one unified patch. Empty patches are skipped; empty
 * when nothing is left.
 */
export function reversePatch(
  edits: readonly Pick<FileDiff, "path" | "patch">[],
  projectPath?: string,
): string {
  return [...edits]
    .reverse()
    .map((edit) => reverseFilePatch(edit, projectPath))
    .filter(Boolean)
    .join("");
}

type ReportedEdit = Pick<FileDiff, "path" | "patch" | "exact">;

/**
 * Which of a turn's edits can go into its reverse patch (R58 contract §3.5): only diffs the
 * engine marked `exact` with at least one hunk. When any edit of a file cannot go in, none of
 * that file's do: reversing the others alone would not give the file back as it was. `leftOut`
 * names each such file once, in the order the edits came, as the patch would name it.
 */
export function reversibleEdits<E extends ReportedEdit>(
  edits: readonly E[],
  projectPath?: string,
): { kept: E[]; leftOut: string[] } {
  const leftOut = new Set<string>();
  for (const edit of edits) {
    if (edit.exact !== true || !HAS_HUNK.test(edit.patch))
      leftOut.add(patchPath(edit.path, projectPath));
  }
  return {
    kept: edits.filter(
      (edit) => !leftOut.has(patchPath(edit.path, projectPath)),
    ),
    leftOut: [...leftOut],
  };
}

/** The reverse patch of a turn's edits, and the edited files left out of it. */
export function reverseTurn(
  edits: readonly ReportedEdit[],
  projectPath?: string,
): { patch: string; leftOut: string[] } {
  const { kept, leftOut } = reversibleEdits(edits, projectPath);
  return { patch: reversePatch(kept, projectPath), leftOut };
}
