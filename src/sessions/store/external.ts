// Continuing a session started elsewhere: the conversations the agents keep for a project's
// folder, and taking one over as a thread. The list is not kept here (the dialog asks again each
// time it opens); an imported thread joins the list and opens.

import type {
  ExternalSession,
  SessionsMethods,
  Thread,
} from "../../../shared/sessions";
import type { SessionsClient } from "../client/types";

/** The parts of the store's state this module reads and writes. */
export interface ExternalSlice {
  includeArchived: boolean;
  threads: Thread[];
}

export type ExternalList = SessionsMethods["external.list"]["result"];

export interface ExternalController {
  /** The conversations the agents keep for a project's folder. */
  list(projectId: string): Promise<ExternalList>;
  /** Takes a conversation over as a thread, puts it in the list and opens it. */
  importSession(projectId: string, session: ExternalSession): Promise<Thread>;
}

export function createExternalController<S extends ExternalSlice>({
  client,
  getState,
  setState,
  openThread,
}: {
  client: SessionsClient;
  getState: () => S;
  setState: (next: S) => void;
  openThread: (id: string) => Promise<void>;
}): ExternalController {
  async function list(projectId: string): Promise<ExternalList> {
    return client.call("external.list", { projectId });
  }

  async function importSession(
    projectId: string,
    session: ExternalSession,
  ): Promise<Thread> {
    const { thread } = await client.call("thread.import", {
      projectId,
      agent: session.agent,
      nativeId: session.nativeId,
      ...(session.accountId !== undefined
        ? { accountId: session.accountId }
        : {}),
    });
    // The engine's `thread-upsert` may have come first (and be newer): only add a missing one.
    const state = getState();
    if (
      (state.includeArchived || !thread.archived) &&
      !state.threads.some((t) => t.id === thread.id)
    ) {
      setState({ ...state, threads: [...state.threads, thread] });
    }
    await openThread(thread.id);
    return thread;
  }

  return { list, importSession };
}
