// The demo engine's restore points (R4g): what putting a thread's working copy back as it was
// before one of its turns would change, doing it, and undoing it. Nothing changes on disk. The
// seeded thread with a working copy ("Refactor cart reducer") has three turns: its first is
// refused (commits were made since, T3), so the page's refusal can be seen; its second also
// undoes the third and has staged changes; its third stops part way (T7), so the notice for a
// partial restore can be seen. Each lists a few paths of every change, one changed outside the
// session. A copy the demo made answers from the edits its turns reported.

import type {
  RestorePath,
  RestorePreview,
  SessionsMethods,
  Thread,
} from "../../../shared/sessions";
import { RESTORE_SENTENCES } from "../lib/restore";
import { WORKTREE_SENTENCES } from "../lib/worktree";
import { clone, type DemoState } from "./demo-engine";
import type { DemoRecords } from "./demo-records";
import { DEMO_WORKTREE_THREAD } from "./demo-worktree";
import { SessionsError } from "./types";

/** The seeded thread's previews, by turn; its first turn is refused with T3. */
const SEEDED: Record<number, { paths: RestorePath[]; staged: boolean }> = {
  2: {
    paths: [
      { path: "src/cart/selectors.ts", change: "gone" },
      { path: "src/cart/reducer.ts", change: "changed" },
      { path: "src/cart/reducer.test.ts", change: "gone" },
      { path: "src/cart/totals.ts", change: "back" },
      { path: "README.md", change: "changed", outside: true },
    ],
    staged: true,
  },
  3: {
    paths: [
      { path: "src/cart/reducer.test.ts", change: "gone" },
      { path: "src/cart/actions.ts", change: "changed" },
      { path: "src/cart/fixtures.json", change: "back" },
      { path: "README.md", change: "changed", outside: true },
    ],
    staged: false,
  },
};

/** The path the demo cannot write back: restoring the seeded thread's third turn, which lists it,
 * stops part way (T7). */
const STUCK_PATH = "src/cart/fixtures.json";

type Code = "invalid" | "busy" | "forbidden";

const refuse = (code: Code, sentence: string) =>
  new SessionsError(code, sentence);

/** How undoing a restore changes a path: what came back goes, what went comes back. */
const UNDONE: Record<RestorePath["change"], RestorePath["change"]> = {
  back: "gone",
  changed: "changed",
  gone: "back",
};

export function createDemoRestore(s: DemoState, records: DemoRecords) {
  /** The last restore of each thread, while it can be undone: what it changed. */
  const recovery = new Map<string, RestorePath[]>();
  /** Moves every fingerprint of a thread on when a restore changes its copy (a turn moves it on
   * by itself: the thread's turn is part of it). */
  const versions = new Map<string, number>();

  /** As the engine: a device first, then the thread, its copy, whether it is busy, and, for a
   * restore to a turn (never the undo), whether a message of it waits to run. */
  function threadOf(threadId: string, turn: number | undefined): Thread {
    if (!s.desktop) throw refuse("forbidden", RESTORE_SENTENCES.T9);
    const thread = s.threads.get(threadId);
    if (!thread) throw new SessionsError("not-found", "Not found.");
    if (!thread.worktree) throw refuse("invalid", WORKTREE_SENTENCES.S16);
    if (thread.worktree.removed) {
      throw refuse("invalid", WORKTREE_SENTENCES.S10);
    }
    if (s.running.has(thread.id) || (thread.backgroundCommands ?? 0) > 0) {
      throw refuse("busy", RESTORE_SENTENCES.T2);
    }
    if (
      turn !== undefined &&
      (s.waitQueue.includes(thread.id) ||
        (s.queuedByThread.get(thread.id)?.length ?? 0) > 0 ||
        thread.continueAt !== undefined)
    ) {
      throw refuse("busy", RESTORE_SENTENCES.T10);
    }
    return thread;
  }

  /** A copy the demo made: the paths its turns from `turn` on edited, from their reports. */
  function editedSince(threadId: string, turn: number): RestorePath[] {
    const seen = new Map<string, RestorePath>();
    for (const item of s.itemsByThread.get(threadId) ?? []) {
      if (item.type !== "tool-call" || item.turn < turn) continue;
      for (const diff of item.diffs) {
        if (seen.has(diff.path)) continue;
        const made = /^--- \/dev\/null$/m.test(diff.patch);
        const deleted = /^\+\+\+ \/dev\/null$/m.test(diff.patch);
        seen.set(diff.path, {
          path: diff.path,
          change: made ? "gone" : deleted ? "back" : "changed",
        });
      }
    }
    return [...seen.values()];
  }

  function previewOf(thread: Thread, turn: number | undefined): RestorePreview {
    const version = `${versions.get(thread.id) ?? 0}.${thread.turn}`;
    if (turn === undefined) {
      const undone = thread.restore ? recovery.get(thread.id) : undefined;
      if (!undone) throw refuse("invalid", RESTORE_SENTENCES.T8);
      return {
        paths: undone.map((entry) => ({
          path: entry.path,
          change: UNDONE[entry.change],
        })),
        more: 0,
        staged: false,
        laterTurns: 0,
        fingerprint: `${thread.id}:undo:${version}`,
      };
    }
    const started = (s.itemsByThread.get(thread.id) ?? []).some(
      (item) => item.type === "user-message" && item.turn === turn,
    );
    if (!Number.isInteger(turn) || turn < 1 || turn > thread.turn || !started) {
      throw refuse("invalid", RESTORE_SENTENCES.T1);
    }
    const seeded = thread.id === DEMO_WORKTREE_THREAD;
    if (seeded && turn === 1) throw refuse("invalid", RESTORE_SENTENCES.T3);
    const known = seeded ? SEEDED[turn] : undefined;
    return {
      turn,
      paths: known ? clone(known.paths) : editedSince(thread.id, turn),
      more: 0,
      staged: known?.staged ?? false,
      laterTurns: thread.turn - turn,
      fingerprint: `${thread.id}:${turn}:${version}`,
    };
  }

  /** `restore.preview`; git takes a moment, so the dialog's loading state can be seen. */
  async function preview(
    params: SessionsMethods["restore.preview"]["params"],
  ): Promise<SessionsMethods["restore.preview"]["result"]> {
    const thread = threadOf(params.threadId, params.turn);
    await new Promise((resolve) => setTimeout(resolve, s.stepMs * 3));
    // Read again after the wait: a turn may have started meanwhile.
    return {
      preview: previewOf(threadOf(thread.id, params.turn), params.turn),
    };
  }

  /** `restore.apply`: refused as the preview is, or with T6 when the copy changed since the
   * preview that gave the fingerprint; a restore can then be undone until the next turn starts. */
  async function apply(
    params: SessionsMethods["restore.apply"]["params"],
  ): Promise<SessionsMethods["restore.apply"]["result"]> {
    const thread = threadOf(params.threadId, params.turn);
    const shown = previewOf(thread, params.turn);
    if (params.fingerprint !== shown.fingerprint) {
      throw refuse("invalid", RESTORE_SENTENCES.T6);
    }
    await new Promise((resolve) => setTimeout(resolve, s.stepMs * 3));
    versions.set(thread.id, (versions.get(thread.id) ?? 0) + 1);
    const saved: Thread = { ...(s.threads.get(thread.id) ?? thread) };
    if (params.turn === undefined) {
      delete saved.restore;
      recovery.delete(thread.id);
    } else {
      // A path the demo cannot write back stops the restore part way (T7): the copy is not all
      // the way back, and the restore can be undone.
      const partial = shown.paths.some((entry) => entry.path === STUCK_PATH);
      saved.restore = {
        turn: params.turn,
        at: Date.now(),
        ...(partial ? { partial: true as const } : {}),
      };
      recovery.set(thread.id, shown.paths);
      if (partial) {
        s.threads.set(thread.id, saved);
        records.emit({ op: "thread-upsert", thread: saved });
        throw refuse("invalid", RESTORE_SENTENCES.T7);
      }
    }
    s.threads.set(thread.id, saved);
    records.emit({ op: "thread-upsert", thread: saved });
    return { thread: clone(saved) };
  }

  return { preview, apply };
}

export type DemoRestore = ReturnType<typeof createDemoRestore>;
