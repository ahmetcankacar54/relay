import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type {
  Agent,
  ExternalSession,
  Project,
  Thread,
} from "../../../shared/sessions";
import { useSessionsStore } from "../store";

export type ContinueListStatus = "loading" | "ready" | "error";

interface ListState {
  status: ContinueListStatus;
  sessions: ExternalSession[];
  failed: Agent[];
}

const LOADING: ListState = { status: "loading", sessions: [], failed: [] };

/** The most conversations `external.list` answers of one agent, its most recent ones (the
 * engine's `EXTERNAL_PER_AGENT`, crates/relay-agents/src/external.rs). */
export const EXTERNAL_PER_AGENT = 50;

/** The agents that answered as many conversations as they may: older ones were left out. */
export function cappedAgents(sessions: readonly ExternalSession[]): Agent[] {
  const counts = new Map<Agent, number>();
  for (const session of sessions) {
    counts.set(session.agent, (counts.get(session.agent) ?? 0) + 1);
  }
  return [...counts]
    .filter(([, count]) => count >= EXTERNAL_PER_AGENT)
    .map(([agent]) => agent);
}

/** One key per conversation: for Claude the account is part of it. */
export function externalSessionKey(session: ExternalSession): string {
  return `${session.agent}:${session.accountId ?? ""}:${session.nativeId}`;
}

/** The conversations whose title holds every word typed, in the list's order. */
export function filterExternalSessions(
  sessions: readonly ExternalSession[],
  query: string,
  language: string,
): ExternalSession[] {
  const words = query.trim().toLocaleLowerCase(language).split(/\s+/);
  if (words.length === 1 && words[0] === "") return [...sessions];
  return sessions.filter((session) => {
    const title = session.title.toLocaleLowerCase(language);
    return words.every((word) => title.includes(word));
  });
}

function errorText(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

/**
 * The "Continue a session" dialog's state: the list of a project's conversations (asked for each
 * time the dialog opens), the search, the active row, the confirm for one that looks open in
 * another program, and the import that runs. `onOpened` is called once a thread is open.
 */
export function useContinueSession({
  project,
  language,
  onOpened,
}: {
  /** The project the dialog is open for; `undefined` while it is closed. */
  project: Project | undefined;
  language: string;
  onOpened: (thread: Thread | undefined) => void;
}) {
  const store = useSessionsStore();
  const [list, setList] = useState<ListState>(LOADING);
  const [query, setQuery] = useState("");
  const [activeIndex, setActiveIndex] = useState(0);
  const [confirming, setConfirming] = useState<ExternalSession>();
  const [importingKey, setImportingKey] = useState<string>();
  const [refusal, setRefusal] = useState<string>();
  /** Bumped whenever the dialog opens, closes or asks again, so a late answer is dropped. */
  const generation = useRef(0);
  const onOpenedRef = useRef(onOpened);
  onOpenedRef.current = onOpened;

  const projectId = project?.id;

  const load = useCallback(() => {
    if (!projectId) return;
    const gen = ++generation.current;
    setList(LOADING);
    store.external.list(projectId).then(
      (result) => {
        if (gen !== generation.current) return;
        setList({
          status: "ready",
          sessions: result.sessions,
          failed: result.failed,
        });
      },
      () => {
        if (gen !== generation.current) return;
        setList({ status: "error", sessions: [], failed: [] });
      },
    );
  }, [store, projectId]);

  useEffect(() => {
    setQuery("");
    setActiveIndex(0);
    setConfirming(undefined);
    setImportingKey(undefined);
    setRefusal(undefined);
    if (projectId) {
      load();
    } else {
      generation.current += 1;
      setList(LOADING);
    }
  }, [projectId, load]);

  const rows = useMemo(
    () => filterExternalSessions(list.sessions, query, language),
    [list.sessions, query, language],
  );
  const capped = useMemo(() => cappedAgents(list.sessions), [list.sessions]);
  const clampedIndex =
    rows.length === 0
      ? -1
      : Math.min(Math.max(activeIndex, 0), rows.length - 1);

  function changeQuery(next: string) {
    setQuery(next);
    setActiveIndex(0);
  }

  function move(to: "next" | "previous" | "first" | "last") {
    if (rows.length === 0) return;
    setActiveIndex((prev) => {
      const current = Math.min(Math.max(prev, 0), rows.length - 1);
      if (to === "next") return Math.min(rows.length - 1, current + 1);
      if (to === "previous") return Math.max(0, current - 1);
      if (to === "first") return 0;
      return rows.length - 1;
    });
  }

  async function runImport(session: ExternalSession) {
    if (!projectId) return;
    const gen = generation.current;
    setImportingKey(externalSessionKey(session));
    setRefusal(undefined);
    try {
      const thread = await store.external.importSession(projectId, session);
      if (gen !== generation.current) return;
      onOpenedRef.current(thread);
    } catch (error) {
      if (gen !== generation.current) return;
      setRefusal(errorText(error));
    } finally {
      if (gen === generation.current) setImportingKey(undefined);
    }
  }

  function choose(session: ExternalSession | undefined) {
    if (!session || importingKey !== undefined || !projectId) return;
    if (session.threadId) {
      const threadId = session.threadId;
      void store.openThread(threadId);
      onOpenedRef.current(
        store.getSnapshot().threads.find((t) => t.id === threadId),
      );
      return;
    }
    if (session.live) {
      setRefusal(undefined);
      setConfirming(session);
      return;
    }
    void runImport(session);
  }

  function confirm() {
    const session = confirming;
    setConfirming(undefined);
    if (session) void runImport(session);
  }

  return {
    status: list.status,
    sessions: list.sessions,
    failed: list.failed,
    /** Agents whose list holds only their most recent conversations. */
    capped,
    rows,
    query,
    setQuery: changeQuery,
    activeIndex: clampedIndex,
    setActiveIndex,
    move,
    confirming,
    cancelConfirm: () => setConfirming(undefined),
    confirm,
    importingKey,
    refusal,
    choose,
    retry: load,
  };
}
