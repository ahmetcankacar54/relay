// The actions that are single calls to the engine: projects, a thread's settings and removal,
// stop and resume, ending the commands a turn left running, continuing when a limit renews, a
// thread's working copy and undoing its turns, the answers to approvals and questions, and taking
// a message off the queue.

import type {
  ApprovalChoice,
  Project,
  RestorePreview,
  SessionsMethods,
  Thread,
  WorktreeBase,
  WorktreeInspection,
} from "../../../shared/sessions";
import type { SessionsClient } from "../client/types";
import { deleteThreadComments } from "../lib/comment-store";
import { deleteDraft, newSessionDraftKey, threadDraftKey } from "../lib/drafts";
import { clearLastThreadId, loadLastThreadId } from "../lib/last-thread";
import { RESTORE_SENTENCES } from "../lib/restore";
import type { StateView } from "./run";
import type { SessionsState } from "./store";

export function createThreadActions({
  client,
  view,
  setState,
  restored,
}: {
  client: SessionsClient;
  view: StateView;
  setState: (next: SessionsState) => void;
  /** The thread's working copy was restored, or a restore stopped part way: what Changes last
   * read of it is from before. */
  restored?: (threadId: string) => void;
}) {
  async function addProject(path: string): Promise<Project> {
    const { project } = await client.call("project.add", { path });
    return project;
  }

  async function removeProject(id: string): Promise<void> {
    await client.call("project.remove", { id });
    deleteDraft(newSessionDraftKey(id));
  }

  async function createThread(
    params: SessionsMethods["thread.create"]["params"],
  ): Promise<Thread> {
    const { thread } = await client.call("thread.create", params);
    return thread;
  }

  async function updateThread(
    params: SessionsMethods["thread.update"]["params"],
  ): Promise<Thread> {
    const { thread } = await client.call("thread.update", params);
    return thread;
  }

  async function removeThread(id: string): Promise<void> {
    await client.call("thread.remove", { id });
    deleteDraft(threadDraftKey(id));
    deleteThreadComments(id);
    if (loadLastThreadId() === id) clearLastThreadId();
  }

  async function stop(threadId: string): Promise<void> {
    await client.call("thread.stop", { id: threadId });
  }

  async function resume(
    threadId: string,
    options: { full?: boolean; messageId?: string } = {},
  ): Promise<void> {
    await client.call("thread.resume", {
      id: threadId,
      ...(options.full ? { full: true } : {}),
      ...(options.full && options.messageId !== undefined
        ? { messageId: options.messageId }
        : {}),
    });
  }

  /** Ends the commands the thread's last turn left running; the count goes with the engine's
   * `thread-upsert`. */
  async function stopCommands(threadId: string): Promise<void> {
    await client.call("thread.stopCommands", { id: threadId });
  }

  /** The thread continues by itself when its limit renews; `full` with `messageId` confirms full
   * access again for the waiting message that would run then. The page follows the thread's
   * `continueAt` as the engine's `thread-upsert` brings it. */
  async function continueAt(
    threadId: string,
    options: { full?: boolean; messageId?: string } = {},
  ): Promise<void> {
    await client.call("thread.continueAt", {
      id: threadId,
      ...(options.full ? { full: true } : {}),
      ...(options.full && options.messageId !== undefined
        ? { messageId: options.messageId }
        : {}),
    });
  }

  async function continueCancel(threadId: string): Promise<void> {
    await client.call("thread.continueCancel", { id: threadId });
  }

  /** Where a new working copy of the project would start (`worktree.base`). */
  async function worktreeBase(projectId: string): Promise<WorktreeBase> {
    const { base } = await client.call("worktree.base", { projectId });
    return base;
  }

  /** What deleting the thread's working copy would lose (`worktree.inspect`). */
  async function inspectWorktree(
    threadId: string,
  ): Promise<WorktreeInspection> {
    const { worktree } = await client.call("worktree.inspect", { threadId });
    return worktree;
  }

  /** Deletes the thread's working copy as the inspect that gave `fingerprint` showed it; the
   * thread's `worktree.removed` comes with the engine's `thread-upsert`. */
  async function removeWorktree(
    threadId: string,
    fingerprint: string,
  ): Promise<Thread> {
    const { thread } = await client.call("worktree.remove", {
      threadId,
      fingerprint,
    });
    return thread;
  }

  /** What putting the thread's working copy back as it was before `turn` would change, or, without
   * `turn`, what undoing the last restore would change (`restore.preview`). */
  async function previewRestore(
    threadId: string,
    turn?: number,
  ): Promise<RestorePreview> {
    const { preview } = await client.call(
      "restore.preview",
      turn === undefined ? { threadId } : { threadId, turn },
    );
    return preview;
  }

  /** Puts the working copy back as the preview that gave `fingerprint` showed it, or undoes the
   * last restore without `turn` (`restore.apply`); `thread.restore` comes with the engine's
   * `thread-upsert`. */
  async function applyRestore(
    threadId: string,
    fingerprint: string,
    turn?: number,
  ): Promise<Thread> {
    try {
      const { thread } = await client.call(
        "restore.apply",
        turn === undefined
          ? { threadId, fingerprint }
          : { threadId, turn, fingerprint },
      );
      restored?.(threadId);
      return thread;
    } catch (failure) {
      // T7: it stopped part way, so the copy changed too.
      const message = failure instanceof Error ? failure.message : "";
      if (message.trim() === RESTORE_SENTENCES.T7) restored?.(threadId);
      throw failure;
    }
  }

  async function answerApproval(
    threadId: string,
    itemId: string,
    choice: ApprovalChoice,
  ): Promise<void> {
    await client.call("approval.answer", { threadId, itemId, choice });
  }

  async function answerQuestion(
    threadId: string,
    itemId: string,
    answer: string,
  ): Promise<void> {
    await client.call("question.answer", { threadId, itemId, answer });
  }

  async function removeQueued(
    threadId: string,
    messageId: string,
  ): Promise<void> {
    await client.call("queue.remove", { threadId, messageId });
    if (view.state.openThread?.id === threadId) {
      setState({
        ...view.state,
        openThread: {
          ...view.state.openThread,
          queued: view.state.openThread.queued.filter(
            (m) => m.id !== messageId,
          ),
        },
      });
    }
  }

  return {
    addProject,
    removeProject,
    createThread,
    updateThread,
    removeThread,
    stop,
    resume,
    stopCommands,
    continueAt,
    continueCancel,
    worktreeBase,
    inspectWorktree,
    removeWorktree,
    previewRestore,
    applyRestore,
    answerApproval,
    answerQuestion,
    removeQueued,
  };
}
