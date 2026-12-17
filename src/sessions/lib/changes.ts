// Pairs a `changes.get` answer's file list with the blocks of its diff, and groups the diffs a
// thread's edit steps carry by file. Everything here is untrusted text: it is only sorted and
// counted, never interpreted.

import type {
  ChangedFile,
  Changes,
  FileDiff,
  Item,
} from "../../../shared/sessions";
import { parseUnifiedDiff, type ParsedFile } from "./diff";
import { formatDisplayPath, type FormattedPath } from "./paths";

/** How many diff blocks start open. */
export const OPEN_BLOCKS = 5;
/** A block longer than this shows its first lines and "Show all lines". */
export const MAX_BLOCK_LINES = 400;

export interface ChangeEntry {
  /** The file as the list names it; absent for a diff block the list does not name. */
  file?: ChangedFile;
  /** Relative to the project, as git prints it. */
  path: string;
  /** The file's block in the diff; absent when the diff has none for it (or no lines). */
  parsed?: ParsedFile;
}

function parsedKey(file: ParsedFile): string | undefined {
  return file.newPath ?? file.oldPath;
}

/**
 * One entry per listed file, in the list's order, each with its block from the diff when there is
 * one; then any block the list does not name. A block with no lines (a binary file) counts as
 * none.
 */
export function pairChanges(changes: Changes): ChangeEntry[] {
  const parsed = parseUnifiedDiff(changes.diff).filter(
    (file) => file.lines.length > 0,
  );
  const byPath = new Map<string, ParsedFile>();
  for (const file of parsed) {
    const key = parsedKey(file);
    if (key !== undefined && !byPath.has(key)) byPath.set(key, file);
  }
  const used = new Set<ParsedFile>();
  const take = (path: string | undefined): ParsedFile | undefined => {
    if (path === undefined) return undefined;
    const found = byPath.get(path);
    if (!found || used.has(found)) return undefined;
    used.add(found);
    return found;
  };
  const entries: ChangeEntry[] = changes.files.map((file) => {
    const block = take(file.path) ?? take(file.oldPath);
    return block
      ? { file, path: file.path, parsed: block }
      : { file, path: file.path };
  });
  for (const file of parsed) {
    if (used.has(file)) continue;
    entries.push({ path: parsedKey(file) ?? "", parsed: file });
  }
  return entries;
}

export interface EditedFile {
  path: FormattedPath;
  diffs: FileDiff[];
  added: number;
  removed: number;
}

/**
 * The diffs a thread's steps carry, grouped by file: within a file in the order they were made,
 * and the files ordered by their latest edit, newest last.
 */
export function editedFiles(
  items: readonly Item[],
  projectPath?: string,
  homeDir?: string,
): EditedFile[] {
  const groups = new Map<string, EditedFile & { last: number }>();
  let order = 0;
  for (const item of items) {
    if (item.type !== "tool-call") continue;
    for (const diff of item.diffs) {
      const path = formatDisplayPath(diff.path, projectPath, homeDir);
      const key = path.full;
      const group = groups.get(key) ?? {
        path,
        diffs: [],
        added: 0,
        removed: 0,
        last: 0,
      };
      group.diffs.push(diff);
      group.added += diff.added;
      group.removed += diff.removed;
      group.last = order++;
      groups.set(key, group);
    }
  }
  return [...groups.values()]
    .sort((a, b) => a.last - b.last)
    .map(({ path, diffs, added, removed }) => ({
      path,
      diffs,
      added,
      removed,
    }));
}

/** Splits a path into its folder part (with the trailing separator) and its name. */
export function splitPath(path: string): { folder: string; name: string } {
  const at = Math.max(path.lastIndexOf("/"), path.lastIndexOf("\\"));
  if (at < 0 || at === path.length - 1) return { folder: "", name: path };
  return { folder: path.slice(0, at + 1), name: path.slice(at + 1) };
}
