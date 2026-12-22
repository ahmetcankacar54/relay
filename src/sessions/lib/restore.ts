// Undoing turns in a session's working copy (R4g): the engine's sentences about it, exactly as it
// writes them (engine-text.ts says them in the page's words), and when a user message offers
// "Undo from here…".

import type { Thread } from "../../../shared/sessions";
import { isActiveThreadState } from "./threads";
import { WORKTREE_SENTENCES, liveWorktree } from "./worktree";

/** The engine's sentences about restoring a working copy (R4g contract §4, and T10 of the
 * R58 contract §2). */
export const RESTORE_SENTENCES = {
  T1: "There is no restore point for this turn.",
  T1a: "This turn's restore point was not made: its changes were too large.",
  T1b: "This turn's restore point is no longer kept.",
  T2: "The working copy cannot be restored while the session runs or while commands it started still run.",
  T3: "Commits were made since this turn. Relay does not undo commits.",
  T4: "The working copy has unresolved conflicts.",
  T5: "A path changed between a file, a folder and a link, so Relay cannot put it back safely.",
  /** The same text as 4f's S12. */
  T6: WORKTREE_SENTENCES.S12,
  T7: "Relay could not put everything back. Undo the restore to go back.",
  T7a: "Relay could not keep a way back, so it changed nothing.",
  T8: "There is nothing to undo.",
  T9: "Working copies are restored only on the desktop.",
  T10: "The working copy cannot be restored while a message of this session waits to run. Remove the message, or cancel its continuation, first.",
} as const;

export type RestoreSentenceId = keyof typeof RESTORE_SENTENCES;

/**
 * Whether a thread's user messages offer "Undo from here…": on the desktop, with a live working
 * copy, while no turn of it runs, waits or is queued (a stop still in progress keeps the thread
 * running until the engine says it ended).
 */
export function canUndoFromHere(
  thread: Pick<Thread, "worktree" | "state"> | undefined,
  desktop: boolean,
): boolean {
  return (
    desktop &&
    thread !== undefined &&
    liveWorktree(thread) !== undefined &&
    !isActiveThreadState(thread.state)
  );
}
