import {
  useEffect,
  useMemo,
  useRef,
  type FocusEvent,
  type KeyboardEvent,
} from "react";
import type { Thread } from "../../../shared/sessions";
import {
  SEARCH_MIN_CHARS,
  searchWords,
  useSessions,
  type SearchState,
  type SessionsStore,
} from "../store";
import { messageResults, type MessageResult } from "./SearchResults";

/** What `words` are looked for in: the store's threads, and the archived title matches it does not
 * hold. */
export function searchedThreads(
  threads: readonly Thread[],
  search: SearchState,
  words: string,
): readonly Thread[] {
  if (words.length === 0) return threads;
  const known = new Set(threads.map((thread) => thread.id));
  const archived: Thread[] = [];
  for (const id of search.threads) {
    const thread = search.extra[id];
    if (thread && !known.has(id)) archived.push(thread);
  }
  return archived.length > 0 ? [...threads, ...archived] : threads;
}

/**
 * The thread list's search: titles filter at once from what the store holds; from three
 * characters the engine is asked for messages (the store waits 250 ms after the last key).
 * Archived threads whose titles match come along with an "Archived" tag even while they are hidden.
 */
export function useListSearch({
  store,
  query,
  setQuery,
  inDrawer,
  onFirstRow,
  focusField,
}: {
  store: SessionsStore;
  query: string;
  setQuery: (query: string) => void;
  inDrawer: boolean;
  /** Down from the field: focus the first result. */
  onFirstRow: () => void;
  focusField: () => void;
}) {
  const threads = useSessions((s) => s.threads);
  const search = useSessions((s) => s.search);
  /** Where focus was before the field took it: Esc gives it back there. */
  const returnFocusRef = useRef<HTMLElement | null>(null);

  useEffect(() => {
    store.setSearchQuery(query);
  }, [store, query]);

  const words = searchWords(query);
  const searching = words.length > 0;
  const asksEngine = [...words].length >= SEARCH_MIN_CHARS;

  const listThreads = useMemo(
    () => searchedThreads(threads, search, words),
    [threads, search, words],
  );

  const messageRows: MessageResult[] = useMemo(
    () => (asksEngine ? messageResults(search, listThreads) : []),
    [asksEngine, search, listThreads],
  );
  /** The engine's answer is still to come for these words. */
  const waiting = asksEngine && search.status === "waiting";

  /** Focus goes back to where it was before the search began, or stays in the field. */
  function giveFocusBack() {
    const back = returnFocusRef.current;
    returnFocusRef.current = null;
    if (back && back.isConnected !== false) back.focus();
    else focusField();
  }

  /**
   * Esc anywhere in the search (the field, a title match, a message row): the field is cleared
   * and focus goes back. True when it was handled.
   */
  function leave(event: KeyboardEvent<HTMLElement>): boolean {
    if (event.key !== "Escape") return false;
    // An empty field in the drawer lets Esc close the drawer.
    if (!query && inDrawer) return false;
    event.preventDefault();
    event.stopPropagation();
    if (query) setQuery("");
    giveFocusBack();
    return true;
  }

  const fieldProps = {
    onFocus(event: FocusEvent<HTMLInputElement>) {
      const from = event.relatedTarget as HTMLElement | null;
      // Coming back from a result row is not where the search began.
      if (from && isResultRow(from)) return;
      returnFocusRef.current =
        from && typeof from.focus === "function" ? from : null;
    },
    onKeyDown(event: KeyboardEvent<HTMLInputElement>) {
      if (event.key === "ArrowDown") {
        event.preventDefault();
        onFirstRow();
        return;
      }
      leave(event);
    },
  };

  return {
    words,
    searching,
    search,
    listThreads,
    messageRows,
    waiting,
    fieldProps,
    /** Esc from a row while searching; false when the key was not Esc or nothing is searched. */
    leaveFromRow: (event: KeyboardEvent<HTMLElement>) =>
      searching ? leave(event) : false,
  };
}

/** A thread row or a message row of the list. */
function isResultRow(element: HTMLElement): boolean {
  const slot = element.getAttribute?.("data-slot");
  return slot === "thread-row" || slot === "search-message-row";
}
