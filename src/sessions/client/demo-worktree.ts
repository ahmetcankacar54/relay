// The demo engine's working copies (R4f): where a copy of a demo project would start, making one
// with a new thread, looking at one before it is deleted, and deleting it. Nothing is made on
// disk. The relay project answers a commit on `main`; the storefront project has submodules, so
// it is refused (S3), and the page's refusal can be seen. One seeded thread has a copy with three
// uncommitted changes (from a cut listing), three ignored entries and two commits on no branch, on
// a branch with commits of its own, so every line of the delete dialog can be seen.

import type {
  SessionsMethods,
  Thread,
  ThreadWorktree,
  WorktreeBase,
  WorktreeInspection,
} from "../../../shared/sessions";
import { WORKTREE_SENTENCES } from "../lib/worktree";
import { clone, folderName, type DemoState } from "./demo-engine";
import type { DemoRecords } from "./demo-records";
import { SessionsError } from "./types";

/** Where the demo's working copies would be made (the default folder, `<home>/Relay Worktrees`). */
export const DEMO_WORKTREES_FOLDER = "/Users/demo/Relay Worktrees";
/** The relay project's `HEAD`. */
export const DEMO_BASE_COMMIT = "4f9c2e1a7b3d5e8f0a1c2b3d4e5f6a7b8c9d0e1f";
const DEMO_BASE_SHORT = "4f9c2e1";
const DEMO_BASE_SUBJECT =
  "Show the limits of every account in one row, with the period that renews first at the top";
/** The project whose repository has submodules: `worktree.base` refuses it (S3). */
export const DEMO_SUBMODULES_PROJECT = "demo-project-storefront";
/** The seeded thread with a working copy. */
export const DEMO_WORKTREE_THREAD = "demo-thread-interrupted";

interface DemoCopy {
  exists: boolean;
  files: string[];
  /** The status listing was cut: `files` is only part of the changes. */
  changedMore?: true;
  /** Ignored files and folders in the copy. */
  ignored: number;
  /** Commits its `HEAD` holds that no branch, tag or remote-tracking ref holds. */
  lostCommits: number;
  keepsBranch: boolean;
  /** Moves the fingerprint on whenever what an inspect shows changes. */
  version: number;
}

const refuse = (
  code: "invalid" | "busy" | "forbidden",
  id: keyof typeof WORKTREE_SENTENCES,
) => new SessionsError(code, WORKTREE_SENTENCES[id]);

/** The engine's name rule: `[a-z0-9-]` kept, runs of "-" one, none at either end, 40 at most. */
function cleanName(hint: string | undefined): string {
  const name = (hint ?? "")
    .replace(/[^a-z0-9-]/g, "-")
    .replace(/-+/g, "-")
    .slice(0, 40)
    .replace(/^-+|-+$/g, "");
  return name || "session";
}

export function createDemoWorktrees(s: DemoState, records: DemoRecords) {
  const copies = new Map<string, DemoCopy>();

  /** As the engine: a device is refused before anything else is checked. */
  function requireDesktop(): void {
    if (!s.desktop) throw refuse("forbidden", "S15");
  }

  function baseFor(projectId: string): WorktreeBase {
    const project = s.projects.get(projectId);
    if (!project) throw new SessionsError("not-found", "Not found.");
    if (projectId === DEMO_SUBMODULES_PROJECT) throw refuse("invalid", "S3");
    return {
      commit: DEMO_BASE_COMMIT,
      short: DEMO_BASE_SHORT,
      subject: DEMO_BASE_SUBJECT,
      branch: "main",
      folder: `${DEMO_WORKTREES_FOLDER}/${folderName(project.path)}`,
    };
  }

  /** `worktree.base`; it takes a moment, so the page's reading line can be seen. */
  async function base(
    params: SessionsMethods["worktree.base"]["params"],
  ): Promise<SessionsMethods["worktree.base"]["result"]> {
    requireDesktop();
    await new Promise((resolve) => setTimeout(resolve, s.stepMs * 3));
    return { base: baseFor(params.projectId) };
  }

  /**
   * The copy a new thread runs in, made at `worktree.base` under a name not taken yet
   * (`<name>`, `<name>-2`, …). Called by `thread.create` after its own checks.
   */
  function make(
    projectId: string,
    request: { base: string; name?: string },
  ): ThreadWorktree {
    requireDesktop();
    const at = baseFor(projectId);
    if (request.base !== at.commit) throw refuse("invalid", "S9");
    const taken = new Set(
      [...s.threads.values()].flatMap((thread) =>
        thread.worktree ? [thread.worktree.branch] : [],
      ),
    );
    const name = cleanName(request.name);
    let unique = name;
    for (let n = 2; taken.has(`relay/${unique}`); n += 1) {
      if (n > 99) throw refuse("invalid", "S7");
      unique = `${name}-${n}`;
    }
    return {
      path: `${at.folder}/${unique}`,
      branch: `relay/${unique}`,
      base: at.commit,
    };
  }

  /** A copy just made: clean, its branch still at its base. */
  function made(threadId: string): void {
    copies.set(threadId, {
      exists: true,
      files: [],
      ignored: 0,
      lostCommits: 0,
      keepsBranch: false,
      version: 0,
    });
  }

  function copyOf(threadId: string): { thread: Thread; copy: DemoCopy } {
    requireDesktop();
    const thread = s.threads.get(threadId);
    if (!thread) throw new SessionsError("not-found", "Not found.");
    if (!thread.worktree) throw refuse("invalid", "S16");
    if (thread.worktree.removed) throw refuse("invalid", "S10");
    let copy = copies.get(threadId);
    if (!copy) {
      copy = {
        exists: true,
        files: [],
        ignored: 0,
        lostCommits: 0,
        keepsBranch: false,
        version: 0,
      };
      copies.set(threadId, copy);
    }
    return { thread, copy };
  }

  function inspection(thread: Thread, copy: DemoCopy): WorktreeInspection {
    const worktree = thread.worktree!;
    const files = copy.exists ? copy.files : [];
    return {
      path: worktree.path,
      branch: worktree.branch,
      base: worktree.base,
      exists: copy.exists,
      changed: files.length,
      files: files.slice(0, 20),
      ...(copy.exists && copy.changedMore
        ? { changedMore: true as const }
        : {}),
      ignored: copy.exists ? copy.ignored : 0,
      lostCommits: copy.exists ? copy.lostCommits : 0,
      keepsBranch: copy.keepsBranch,
      fingerprint: `${thread.id}:${copy.version}`,
    };
  }

  /** `worktree.inspect`; git takes a moment, so the dialog's loading state can be seen. */
  async function inspect(
    params: SessionsMethods["worktree.inspect"]["params"],
  ): Promise<SessionsMethods["worktree.inspect"]["result"]> {
    const { thread, copy } = copyOf(params.threadId);
    await new Promise((resolve) => setTimeout(resolve, s.stepMs * 3));
    return { worktree: inspection(thread, copy) };
  }

  /** `worktree.remove`: refused while the thread runs or its commands do, or when the copy
   * changed since the inspect that gave the fingerprint; the thread stays, marked. */
  async function remove(
    params: SessionsMethods["worktree.remove"]["params"],
  ): Promise<SessionsMethods["worktree.remove"]["result"]> {
    const { thread, copy } = copyOf(params.threadId);
    if (
      s.running.has(thread.id) ||
      s.waitQueue.includes(thread.id) ||
      (thread.backgroundCommands ?? 0) > 0
    ) {
      throw refuse("busy", "S13");
    }
    if (params.fingerprint !== inspection(thread, copy).fingerprint) {
      throw refuse("invalid", "S12");
    }
    await new Promise((resolve) => setTimeout(resolve, s.stepMs * 3));
    const saved: Thread = {
      ...thread,
      worktree: { ...thread.worktree!, removed: true },
    };
    s.threads.set(thread.id, saved);
    copies.delete(thread.id);
    records.emit({ op: "thread-upsert", thread: saved });
    return { thread: clone(saved) };
  }

  /** The seeded thread's copy: three uncommitted changes listed from a cut listing, three ignored
   * entries, two commits on no branch, and a branch with commits of its own. */
  function seed(): void {
    const thread = s.threads.get(DEMO_WORKTREE_THREAD);
    if (!thread) return;
    const name = "split-the-cart-reducer";
    s.threads.set(thread.id, {
      ...thread,
      worktree: {
        path: `${DEMO_WORKTREES_FOLDER}/storefront/${name}`,
        branch: `relay/${name}`,
        base: DEMO_BASE_COMMIT,
      },
    });
    copies.set(thread.id, {
      exists: true,
      files: [
        "src/cart/reducer.ts",
        "src/cart/actions.ts",
        "src/cart/reducer.test.ts",
      ],
      changedMore: true,
      ignored: 3,
      lostCommits: 2,
      keepsBranch: true,
      version: 0,
    });
  }

  return { base, make, made, inspect, remove, seed };
}

export type DemoWorktrees = ReturnType<typeof createDemoWorktrees>;
