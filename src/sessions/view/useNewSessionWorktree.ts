// "Separate working copy" in the new session view (desktop only): the switch, remembered per
// project, and where the copy would start (`worktree.base`), read when the switch is turned on,
// when the project changes while it is on, and again on "Check again".

import { useCallback, useEffect, useMemo, useState } from "react";
import type { WorktreeBase } from "../../../shared/sessions";
import { loadProjectDefaults, saveProjectWorktree } from "../lib/pickers";
import type { SessionsStore } from "../store";

/** Where the copy would start, as the engine answered for the chosen project. */
export type WorktreeBaseRead =
  | { status: "reading" }
  | { status: "ready"; base: WorktreeBase }
  | { status: "refused"; message: string };

export interface NewSessionWorktree {
  /** The switch is offered: the desktop's page, never a device's. */
  offered: boolean;
  /** A new session of the chosen project starts in a separate working copy. */
  on: boolean;
  setOn(on: boolean): void;
  /** While on: reading, the base, or the engine's refusal. */
  read?: WorktreeBaseRead;
  /** Reads the base again. */
  checkAgain(): void;
  /** On, with no base to make the copy at: Send waits. */
  blocked: boolean;
  /** The base to send with `thread.create`: exactly the commit shown. */
  base?: WorktreeBase;
}

const errorText = (error: unknown) =>
  error instanceof Error ? error.message : String(error);

export function useNewSessionWorktree({
  store,
  projectId,
  active,
}: {
  store: SessionsStore;
  /** The project the new session goes to ("" while there is none). */
  projectId: string;
  /** The new session view is shown (no thread is open). */
  active: boolean;
}): NewSessionWorktree {
  const offered = store.client.desktop === true;
  // What the owner turned on or off, per project, since the page opened; the rest come from
  // the remembered choice.
  const [chosen, setChosen] = useState<Readonly<Record<string, boolean>>>({});
  const remembered = useMemo(
    () =>
      projectId ? loadProjectDefaults(projectId)?.worktree === true : false,
    [projectId],
  );
  const on = offered && projectId !== "" && (chosen[projectId] ?? remembered);

  const [nonce, setNonce] = useState(0);
  const [answer, setAnswer] = useState<{
    projectId: string;
    nonce: number;
    read: WorktreeBaseRead;
  }>();

  useEffect(() => {
    if (!on || !active || !projectId) return;
    let live = true;
    const at = { projectId, nonce };
    store.worktreeBase(projectId).then(
      (base) => {
        if (live) setAnswer({ ...at, read: { status: "ready", base } });
      },
      (error: unknown) => {
        if (live) {
          setAnswer({
            ...at,
            read: { status: "refused", message: errorText(error) },
          });
        }
      },
    );
    return () => {
      live = false;
    };
  }, [store, on, active, projectId, nonce]);

  // An answer for another project, or for an earlier read, is not shown: this one is reading.
  const read: WorktreeBaseRead | undefined = !on
    ? undefined
    : answer?.projectId === projectId && answer.nonce === nonce
      ? answer.read
      : { status: "reading" };

  const setOn = useCallback(
    (next: boolean) => {
      if (!projectId) return;
      setChosen((prev) => ({ ...prev, [projectId]: next }));
      saveProjectWorktree(projectId, next);
      // Turned on: read now, never an answer from before.
      if (next) setNonce((n) => n + 1);
    },
    [projectId],
  );
  const checkAgain = useCallback(() => setNonce((n) => n + 1), []);

  const base = read?.status === "ready" ? read.base : undefined;
  return {
    offered,
    on,
    setOn,
    read,
    checkAgain,
    blocked: on && !base,
    base,
  };
}
