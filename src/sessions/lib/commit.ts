// A local commit from the Changes panel (R4h): the engine's sentences about it, exactly as it
// writes them (engine-text.ts says them in the page's words), each file's box in the dialog and
// the paths a click on it sends, the box above the list, when Commit is enabled, the cleanup the
// engine gives a message, so the page and the engine agree on an empty or a long one, and what
// "What goes in" shows for each staged file.

import type {
  Changes,
  CommitFile,
  CommitPreview,
} from "../../../shared/sessions";
import { parseUnifiedDiff, type ParsedFile } from "./diff";

/** The engine's sentences about a commit (R4h contract §8). */
export const COMMIT_SENTENCES = {
  C1: "Commits are made only on the desktop.",
  C2: "Relay does not commit while a session in this folder runs or while commands it started still run.",
  C3: "The repository has unresolved conflicts. Resolve them with git first.",
  C4: "git does not know your name and email. Set user.name and user.email in git, then check again.",
  C5: "Your git signs commits, and Relay does not sign them. Commit with git.",
  C6: "The files changed since you looked. Check them again.",
  C7: "Nothing is staged.",
  C8: "Write a commit message.",
  C9: "The commit message is too long.",
  C10: "A staged file looks like it holds a secret, so Relay does not commit it. Unstage it first.",
  C11: "Relay does not stage files that look like they hold secrets.",
  C12: "Relay does not stage files that git filters, such as Git LFS files. Stage them with git.",
  C13: "There are too many changes for Relay to show. Commit them with git.",
  C14: "Relay could not make the commit.",
  C15: "Relay could not change what is staged.",
  C16: "git took too long, so Relay stopped.",
  C17: "Another git command is using this repository. Try again in a moment.",
  C18: "Relay does not commit submodules or repositories inside this one. Commit them with git.",
} as const;

export type CommitSentenceId = keyof typeof COMMIT_SENTENCES;

/** A message longer than this many bytes after cleanup is refused (C9). */
export const MAX_COMMIT_MESSAGE_BYTES = 64 * 1024;

/** A commit's subject is its message's first line, cut at this many characters with "…". */
export const MAX_COMMIT_SUBJECT = 200;

/** Whether Changes read a repository and listed a file: then the panel offers Commit…. */
export function canOfferCommit(result: Changes | undefined): boolean {
  return Boolean(
    result?.repository && !result.hidden && result.files.length > 0,
  );
}

/** How a file's box looks: all of it staged, part of it, or nothing. */
export type CommitBox = "checked" | "mixed" | "empty";

export function commitBox(file: CommitFile): CommitBox {
  if (file.staged === undefined) return "empty";
  return file.unstaged === undefined ? "checked" : "mixed";
}

/** What a click on a file's box does. */
export interface BoxAction {
  box: CommitBox;
  /** The `staged` a click sends: true stages, false unstages; absent when the box cannot change. */
  next?: boolean;
  /** Why it cannot be checked: Relay never stages a secret or another repository inside this
   * one, and leaves a filtered file to git. */
  why?: "secret" | "filtered" | "nested";
}

/** Why Relay does not stage a file, if it does not. */
function notStaged(file: CommitFile): BoxAction["why"] {
  if (file.secret) return "secret";
  if (file.nested) return "nested";
  if (file.filtered) return "filtered";
  return undefined;
}

/**
 * A file's box and what a click on it does. An empty box stages the file and a checked one
 * unstages it; a mixed box stages the rest. A secret, nested or filtered file is never staged:
 * its box can only be unchecked (a mixed one too), and an empty one cannot change.
 */
export function boxAction(file: CommitFile): BoxAction {
  const box = commitBox(file);
  const why = notStaged(file);
  if (box === "checked")
    return why ? { box, next: false, why } : { box, next: false };
  if (why) return box === "mixed" ? { box, next: false, why } : { box, why };
  return { box, next: true };
}

/** The paths that move a file: its own, and a staged rename's old path when it is unstaged. */
export function filePaths(file: CommitFile, staged: boolean): string[] {
  return !staged && file.staged === "renamed" && file.oldPath !== undefined
    ? [file.path, file.oldPath]
    : [file.path];
}

/** What a click on a file's box sends, or undefined when it cannot change. */
export function boxClick(
  file: CommitFile,
): { paths: string[]; staged: boolean } | undefined {
  const { next } = boxAction(file);
  if (next === undefined) return undefined;
  return { paths: filePaths(file, next), staged: next };
}

/** Whether a file may be staged and is not all staged yet. */
function stageable(file: CommitFile): boolean {
  return notStaged(file) === undefined && file.unstaged !== undefined;
}

/** Each path once: one path can be listed twice (a staged deletion and the file untracked). */
function unique(paths: string[]): string[] {
  return [...new Set(paths)];
}

/** The box above the list: its look and what a click on it sends (undefined: it cannot change). */
export interface AllBox {
  box: CommitBox;
  click?: { paths: string[]; staged: boolean };
}

/**
 * The box above the list. Checked when something is staged and every file that may be staged is
 * staged in full; empty when nothing is staged; mixed otherwise. A click on a checked box
 * unstages every file with a staged part; otherwise it stages every listed file that may be
 * staged and is not staged in full.
 */
export function allBox(files: readonly CommitFile[]): AllBox {
  const staged = files.filter((file) => file.staged !== undefined);
  const toStage = files.filter(stageable);
  if (staged.length > 0 && toStage.length === 0) {
    return {
      box: "checked",
      click: {
        paths: unique(staged.flatMap((file) => filePaths(file, false))),
        staged: false,
      },
    };
  }
  const box: CommitBox = staged.length === 0 ? "empty" : "mixed";
  if (toStage.length === 0) return { box };
  return {
    box,
    click: { paths: unique(toStage.map((file) => file.path)), staged: true },
  };
}

/**
 * A message as the engine keeps it (git's `whitespace` cleanup): spaces, tabs and carriage
 * returns cut from the end of each line, empty lines at the start and end dropped, a run of
 * empty lines made one, and one newline at the end. Lines starting with `#` stay. An empty
 * result stays empty.
 */
export function cleanCommitMessage(message: string): string {
  const kept: string[] = [];
  let blank = false;
  for (const raw of message.split("\n")) {
    const line = raw.replace(/[ \t\r]+$/, "");
    if (line === "") {
      blank = kept.length > 0;
      continue;
    }
    if (blank) kept.push("");
    blank = false;
    kept.push(line);
  }
  return kept.length === 0 ? "" : `${kept.join("\n")}\n`;
}

/** Whether the engine would find no message in it (C8). */
export function isEmptyCommitMessage(message: string): boolean {
  return cleanCommitMessage(message) === "";
}

const utf8 = new TextEncoder();

/** Whether the engine would refuse it as too long (C9): over 64 KB in UTF-8 after cleanup. */
export function isLongCommitMessage(message: string): boolean {
  // Each UTF-16 unit is at most 3 bytes: a short message needs no encoding.
  if (message.length * 3 <= MAX_COMMIT_MESSAGE_BYTES) return false;
  return (
    utf8.encode(cleanCommitMessage(message)).length > MAX_COMMIT_MESSAGE_BYTES
  );
}

/** A cleaned message's subject: its first line, cut to 200 characters with "…" as the engine
 * cuts it (199 of the line and the "…"). */
export function commitSubject(cleaned: string): string {
  const first = cleaned.split("\n", 1)[0] ?? "";
  const chars = Array.from(first);
  return chars.length > MAX_COMMIT_SUBJECT
    ? `${chars.slice(0, MAX_COMMIT_SUBJECT - 1).join("")}…`
    : first;
}

/**
 * Whether Commit may be pressed: at least one staged file, no staged secret, a message that is
 * not too long, and no call in flight.
 */
export function canCommit(
  files: readonly CommitFile[],
  message: string,
  busy: boolean,
): boolean {
  if (busy) return false;
  const staged = files.filter((file) => file.staged !== undefined);
  if (staged.length === 0) return false;
  if (staged.some((file) => file.secret)) return false;
  return !isEmptyCommitMessage(message) && !isLongCommitMessage(message);
}

/** Why a staged file has no lines in "What goes in". */
export type NoLines =
  /** git shows it as binary. */
  | "binary"
  /** A rename that keeps the content. */
  | "renamed"
  /** No lines on either side: an empty file added or deleted. */
  | "empty"
  /** The diff was cut before it. */
  | "cut";

/** One entry of "What goes in": a file's diff with lines, or a staged file named without any. */
export type StagedEntry =
  | { kind: "diff"; path: string; file: ParsedFile }
  | {
      kind: "named";
      path: string;
      /** A rename's old path. */
      oldPath?: string;
      why: NoLines;
    };

/** The path a diff section is about: the new one, or the old one for a deletion. */
const sectionPath = (section: ParsedFile) =>
  section.newPath ?? section.oldPath ?? "";

/**
 * What "What goes in" shows: every staged file, in the diff's order and then the listing's. A
 * path with a section that has lines shows only that section (the engine adds a text diff after
 * the binary section of a file an attribute made look binary). A staged file with no lines is
 * named with why: binary, a rename that keeps the content, an empty file, or cut from the diff.
 */
export function stagedEntries(preview: CommitPreview): StagedEntry[] {
  const staged = preview.files.filter((file) => file.staged !== undefined);
  const listed = new Map(staged.map((file) => [file.path, file]));
  const sections = new Map<string, ParsedFile[]>();
  for (const section of parseUnifiedDiff(preview.diff)) {
    const path = sectionPath(section);
    const known = sections.get(path);
    if (known) known.push(section);
    else sections.set(path, [section]);
  }
  const entries: StagedEntry[] = [];
  for (const [path, parts] of sections) {
    const withLines = parts.find((part) => part.lines.length > 0);
    if (withLines) {
      entries.push({ kind: "diff", path, file: withLines });
      continue;
    }
    const file = listed.get(path);
    const first = parts[0]!;
    const oldPath =
      file?.oldPath ??
      (first.oldPath !== undefined &&
      first.newPath !== undefined &&
      first.oldPath !== first.newPath
        ? first.oldPath
        : undefined);
    const why: NoLines = parts.some((part) => part.binary)
      ? "binary"
      : oldPath !== undefined
        ? "renamed"
        : "empty";
    entries.push({
      kind: "named",
      path,
      ...(why === "renamed" && oldPath !== undefined ? { oldPath } : {}),
      why,
    });
  }
  // Staged files the diff has no section for.
  for (const file of staged) {
    if (sections.has(file.path)) continue;
    const why: NoLines = preview.diffCut
      ? "cut"
      : file.added === undefined || file.removed === undefined
        ? "binary"
        : file.staged === "renamed" && file.oldPath !== undefined
          ? "renamed"
          : "empty";
    entries.push({
      kind: "named",
      path: file.path,
      ...(why === "renamed" && file.oldPath !== undefined
        ? { oldPath: file.oldPath }
        : {}),
      why,
    });
  }
  return entries;
}
