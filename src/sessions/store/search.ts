// Search inside messages (B6a's `search`): asked 250 ms after the last key once the words are three
// characters or more. An older answer never replaces a newer one, and an answer that arrives after
// the words changed or the field was cleared is dropped.

import type { SearchMessage, Thread } from "../../../shared/sessions";
import type { SessionsClient } from "../client/types";
import type { StoreClock } from "./changes";

/** How long after the last key the engine is asked. */
export const SEARCH_DELAY_MS = 250;
/** The engine searches messages only from this many characters (B6a); titles filter at once. */
export const SEARCH_MIN_CHARS = 3;
/** The longest query the engine takes (B6a). */
export const SEARCH_MAX_CHARS = 200;

export interface SearchState {
  /** The words as typed. */
  query: string;
  /** `idle`: nothing asked (under three characters). `waiting`: asked, or about to be. */
  status: "idle" | "waiting" | "ready" | "error";
  /** The words the shown results answer (trimmed). */
  answered?: string;
  /** Titles holding the words, newest first: thread ids. */
  threads: string[];
  messages: SearchMessage[];
  /** Threads the results name that the list does not hold (archived ones while they are
   * hidden), read once per answer, by id. */
  extra: Record<string, Thread>;
  error?: string;
}

export const EMPTY_SEARCH: SearchState = {
  query: "",
  status: "idle",
  threads: [],
  messages: [],
  extra: {},
};

/** The parts of the store's state this module reads and writes. */
export interface SearchSlice {
  threads: Thread[];
  search: SearchState;
}

export interface SearchController {
  /** The field's text changed. */
  setQuery(query: string): void;
  /** The store stopped: the timer ends and answers on their way are dropped. */
  dispose(): void;
}

/** The words as the engine is asked them: trimmed and at most 200 characters. */
export function searchWords(query: string): string {
  return [...query.trim()].slice(0, SEARCH_MAX_CHARS).join("");
}

function errorText(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

export function createSearchController<S extends SearchSlice>({
  client,
  clock,
  getState,
  setState,
  live,
}: {
  client: SessionsClient;
  clock: StoreClock;
  getState: () => S;
  setState: (next: S) => void;
  live: () => boolean;
}): SearchController {
  let timer: unknown;
  /** Bumped by every change of the words: only the latest request's answer is shown. */
  let generation = 0;

  function cancelTimer(): void {
    if (timer !== undefined) clock.clearTimeout(timer);
    timer = undefined;
  }

  function patch(next: Partial<SearchState>): void {
    const state = getState();
    setState({ ...state, search: { ...state.search, ...next } });
  }

  /** Threads the answer names that the list does not hold: archived ones, read by id. */
  async function missingThreads(
    ids: Iterable<string>,
    gen: number,
  ): Promise<Record<string, Thread>> {
    const known = new Set(getState().threads.map((thread) => thread.id));
    const missing = new Set([...ids].filter((id) => !known.has(id)));
    if (missing.size === 0) return {};
    try {
      const { threads } = await client.call("state.get", { archived: true });
      if (gen !== generation) return {};
      const extra: Record<string, Thread> = {};
      for (const thread of threads) {
        if (missing.has(thread.id)) extra[thread.id] = thread;
      }
      return extra;
    } catch {
      return {};
    }
  }

  async function ask(words: string, gen: number): Promise<void> {
    try {
      const answer = await client.call("search", { query: words });
      if (gen !== generation || !live()) return;
      const extra = await missingThreads(
        [...answer.threads, ...answer.messages.map((m) => m.threadId)],
        gen,
      );
      if (gen !== generation || !live()) return;
      patch({
        status: "ready",
        answered: words,
        threads: answer.threads,
        messages: answer.messages,
        extra,
        error: undefined,
      });
    } catch (error) {
      if (gen !== generation || !live()) return;
      patch({
        status: "error",
        answered: words,
        threads: [],
        messages: [],
        extra: {},
        error: errorText(error),
      });
    }
  }

  return {
    setQuery(query) {
      const state = getState();
      if (state.search.query === query) return;
      const words = searchWords(query);
      const previous = searchWords(state.search.query);
      if (words === previous) {
        patch({ query });
        return;
      }
      generation += 1;
      cancelTimer();
      if ([...words].length < SEARCH_MIN_CHARS) {
        setState({ ...state, search: { ...EMPTY_SEARCH, query } });
        return;
      }
      // What was found for the earlier words stays until the new answer replaces it.
      patch({ query, status: "waiting" });
      const gen = generation;
      timer = clock.setTimeout(() => {
        timer = undefined;
        if (gen !== generation || !live()) return;
        void ask(words, gen);
      }, SEARCH_DELAY_MS);
    },
    dispose() {
      generation += 1;
      cancelTimer();
    },
  };
}
