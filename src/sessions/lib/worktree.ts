// A session's working copy (R4f): a git worktree that Relay makes for one session, on its own
// branch, outside the project's folder. The page names it from the first message's first words,
// says the engine's sentences about it in its own words (engine-text.ts), and knows whether a
// thread's copy is still there to run in, open or delete.

import type { Thread, ThreadWorktree } from "../../../shared/sessions";

/** The engine's sentences about working copies, exactly as it writes them (R4f contract §5, and
 * S17 of the RGB contract §3, S18 of the R58 contract §2). */
export const WORKTREE_SENTENCES = {
  S1: "This project's folder is not a git repository.",
  S2: "This repository has no commit yet.",
  S3: "Relay does not make working copies of a repository with submodules.",
  S4: "Relay does not make working copies of a repository that uses filters, such as Git LFS.",
  S5: "Working copies cannot be made inside a project's folder or Relay's data folder. Choose another folder for them in Settings.",
  S6: "Relay could not find git.",
  S7: "Relay could not make the working copy.",
  S8: "Making the working copy took too long, so Relay stopped.",
  S9: "That commit is not in this repository.",
  S10: "This session's working copy was deleted.",
  S11: "This session's working copy is no longer where it was made.",
  S12: "The working copy changed since you looked. Check it again.",
  S13: "The working copy cannot be deleted while the session runs or while commands it started still run.",
  S14: "Relay could not delete the working copy.",
  S15: "Working copies are made and deleted only on the desktop.",
  S16: "This session has no working copy.",
  // RGB contract §3.
  S17: "Relay does not make working copies of a partial clone.",
  // R58 contract §2.
  S18: "This working copy holds another repository, so Relay does not delete it. Move or delete that repository first.",
} as const;

export type WorktreeSentenceId = keyof typeof WORKTREE_SENTENCES;

/** At most this many words of the first message name a working copy. */
export const WORKTREE_NAME_WORDS = 5;
/** And at most this many characters. */
export const WORKTREE_NAME_CHARS = 40;

/**
 * A working copy's name from the first message's first words: lower case, accents taken off (NFKD
 * with the combining marks removed, and the dotless "ı" made "i"), every run of characters outside
 * `[a-z0-9]` one "-", at most 5 words and 40 characters, no "-" at either end. Empty when no word
 * is left (the engine then names it "session").
 */
export function worktreeName(text: string): string {
  const folded = text
    .toLowerCase()
    .replaceAll("ı", "i")
    .normalize("NFKD")
    .replace(/\p{M}+/gu, "");
  const words = folded
    .split(/[^a-z0-9]+/)
    .filter(Boolean)
    .slice(0, WORKTREE_NAME_WORDS);
  return words
    .join("-")
    .slice(0, WORKTREE_NAME_CHARS)
    .replace(/^-+|-+$/g, "");
}

/** The thread's working copy while it is still there (not deleted by Relay). */
export function liveWorktree(
  thread: Pick<Thread, "worktree"> | undefined,
): ThreadWorktree | undefined {
  const worktree = thread?.worktree;
  return worktree && worktree.removed !== true ? worktree : undefined;
}

/** Whether the thread's working copy was deleted: it can no longer send. */
export function worktreeDeleted(
  thread: Pick<Thread, "worktree"> | undefined,
): boolean {
  return thread?.worktree?.removed === true;
}
