// Search inside messages (B6a's `search`): asked 250 ms after the last key once the words are three
// characters or more. An older answer never replaces a newer one, and an answer that arrives after
// the words changed or the field was cleared is dropped. While results are shown they follow what
// happens: a removed thread leaves them at once, and the engine is asked again (at most every two
// seconds) when an operation touches a thread in them or a new message arrives.

import type { Envelope, SearchMessage, Thread } from "../../../shared/sessions";
import type { SessionsClient } from "../client/types";
import { searchMatches } from "../lib/search-fold";
import type { StoreClock } from "./changes";

/** How long after the last key the engine is asked. */
export const SEARCH_DELAY_MS = 250;
/** Shown results are asked for again at most this often when what they found may have changed. */
export const SEARCH_RERUN_MS = 2_000;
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
  /**
   * Notes an envelope about to be applied: when it touches a thread in the shown results (or is
   * a new message, or a thread whose title now holds the words), the engine is asked again.
   */
  observe(env: Envelope): void;
  /**
   * The store took a fresh snapshot: results that name a thread it does not hold (`known`) go at
   * once, with every thread read for them, an answer on its way is dropped, and the engine is
   * asked again (an archived thread still found comes back with that answer).
   */
  resynced(known: ReadonlySet<string>): void;
  /** The store stopped: the timer ends and answers on their way are dropped. */
  dispose(): void;
}

/** The words as the engine is asked them: trimmed and at most 200 characters. */
export function searchWords(query: string): string {
  return [...query.trim()].slice(0, SEARCH_MAX_CHARS).join("");
}

/** Whether the results name the thread: a title match, a message in it, or a thread read for them. */
function namesThread(search: SearchState, threadId: string): boolean {
  return (
    search.threads.includes(threadId) ||
    search.messages.some((message) => message.threadId === threadId) ||
    threadId in search.extra
  );
}

/** The results without a removed thread: its title match, its messages and its read copy go. */
export function withoutSearchThread(
  search: SearchState,
  threadId: string,
): SearchState {
  if (!namesThread(search, threadId)) return search;
  const extra = { ...search.extra };
  delete extra[threadId];
  return {
    ...search,
    threads: search.threads.filter((id) => id !== threadId),
    messages: search.messages.filter(
      (message) => message.threadId !== threadId,
    ),
    extra,
  };
}

/** Whether an operation may change what the shown results answer to `words`. */
function touchesResults(
  env: Envelope,
  search: SearchState,
  words: string,
): boolean {
  switch (env.op) {
    case "thread-upsert":
      return (
        namesThread(search, env.thread.id) ||
        searchMatches(env.thread.title, words)
      );
    case "item-upsert":
      return (
        env.item.type === "user-message" ||
        env.item.type === "assistant-message" ||
        namesThread(search, env.item.threadId)
      );
    case "item-remove":
      return namesThread(search, env.threadId);
    default:
      // A removed thread leaves the results by itself (`withoutSearchThread`); streamed text is
      // asked for once its message is written (`item-upsert`).
      return false;
  }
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
  /** The ask again of shown results, when one is due. */
  let rerunTimer: unknown;
  /** When the engine was last asked (`clock.now()`). */
  let lastAsked: number | undefined;
  /** Bumped by every change of the words and every ask: only the latest request's answer is shown. */
  let generation = 0;
  /** Threads removed since the store started: an answer on its way may still name them. */
  const removed = new Set<string>();

  function cancelTimer(): void {
    if (timer !== undefined) clock.clearTimeout(timer);
    timer = undefined;
  }

  function cancelRerun(): void {
    if (rerunTimer !== undefined) clock.clearTimeout(rerunTimer);
    rerunTimer = undefined;
  }

  /** The words the engine is asked about now, when it is (three characters or more). */
  function askedWords(): string | undefined {
    const words = searchWords(getState().search.query);
    return [...words].length >= SEARCH_MIN_CHARS ? words : undefined;
  }

  /** Asks again for the words on screen, unless they are about to be asked for anyway. */
  function rerun(): void {
    const words = askedWords();
    if (words === undefined || timer !== undefined || !live()) return;
    generation += 1;
    void ask(words, generation, true);
  }

  /** The next ask again, at most every `SEARCH_RERUN_MS` counted from the last ask. */
  function scheduleRerun(): void {
    if (rerunTimer !== undefined) return;
    const wait =
      lastAsked === undefined
        ? 0
        : Math.max(0, lastAsked + SEARCH_RERUN_MS - clock.now());
    rerunTimer = clock.setTimeout(() => {
      rerunTimer = undefined;
      rerun();
    }, wait);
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

  /** `again`: the words on screen asked for again; a failure then keeps what is shown. */
  async function ask(words: string, gen: number, again = false): Promise<void> {
    lastAsked = clock.now();
    try {
      const answer = await client.call("search", { query: words });
      if (gen !== generation || !live()) return;
      // An answer that left the engine before a thread's removal reached the page leaves it out.
      const threads = answer.threads.filter((id) => !removed.has(id));
      const messages = answer.messages.filter((m) => !removed.has(m.threadId));
      const extra = await missingThreads(
        [...threads, ...messages.map((m) => m.threadId)],
        gen,
      );
      if (gen !== generation || !live()) return;
      patch({
        status: "ready",
        answered: words,
        threads,
        messages,
        extra,
        error: undefined,
      });
    } catch (error) {
      if (gen !== generation || !live() || again) return;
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
      cancelRerun();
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
    observe(env) {
      if (env.op === "thread-remove") removed.add(env.id);
      const words = askedWords();
      if (words === undefined || !live()) return;
      if (touchesResults(env, getState().search, words)) scheduleRerun();
    },
    resynced(known) {
      cancelRerun();
      const search = getState().search;
      patch({
        threads: search.threads.filter((id) => known.has(id)),
        messages: search.messages.filter((m) => known.has(m.threadId)),
        extra: {},
      });
      // Asked again at once (an answer on its way is dropped), unless typed words are about to be.
      rerun();
    },
    dispose() {
      generation += 1;
      cancelTimer();
      cancelRerun();
    },
  };
}
