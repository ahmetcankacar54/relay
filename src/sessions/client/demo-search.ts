// The demo engine's side of B6a: `search`, the pages `thread.open` answers around an item or after
// one, and `search stress`, which fills a project with sessions to search through.

import type {
  Item,
  SearchMessage,
  SessionsMethods,
  Thread,
} from "../../../shared/sessions";
import { SessionsError } from "./types";

/** As the engine: at most this many of each kind of result. */
export const SEARCH_LIMIT = 50;
/** As the engine: the longest query it takes. */
const MAX_QUERY = 200;
/** As the engine: titles only below this many characters. */
const MIN_MESSAGE_QUERY = 3;
/** As the engine: a snippet holds at most this many characters. */
const SNIPPET_CHARS = 160;

/**
 * Up to 160 characters of `text` around the first place `needle` (lower-cased) is, on one line.
 * Counted in characters, so an emoji is never cut in half.
 */
export function snippetAround(text: string, needle: string): string {
  const chars = [...text.replace(/\s+/g, " ").trim()];
  const lower = chars.map((char) => char.toLowerCase());
  const want = [...needle];
  let at = 0;
  for (let i = 0; i + want.length <= lower.length; i += 1) {
    if (want.every((char, k) => lower[i + k] === char)) {
      at = i;
      break;
    }
  }
  const room = Math.max(0, SNIPPET_CHARS - want.length);
  let start = Math.max(0, at - Math.floor(room / 2));
  const end = Math.min(chars.length, start + SNIPPET_CHARS);
  start = Math.max(0, end - SNIPPET_CHARS);
  return chars.slice(start, end).join("");
}

/** `search`, over what the demo engine holds: newest first, archived threads included. */
export function demoSearch(
  threads: Iterable<Thread>,
  itemsByThread: ReadonlyMap<string, readonly Item[]>,
  params: SessionsMethods["search"]["params"],
): SessionsMethods["search"]["result"] {
  const query = [...params.query.trim()].slice(0, MAX_QUERY).join("");
  const needle = query.toLowerCase();
  const limit = Math.max(
    0,
    Math.min(SEARCH_LIMIT, params.limit ?? SEARCH_LIMIT),
  );
  if (!needle) return { threads: [], messages: [] };
  const all = [...threads];
  const titled = all
    .filter((thread) => thread.title.toLowerCase().includes(needle))
    .sort((a, b) => b.updatedAt - a.updatedAt)
    .slice(0, limit)
    .map((thread) => thread.id);
  if ([...needle].length < MIN_MESSAGE_QUERY) {
    return { threads: titled, messages: [] };
  }
  const messages: SearchMessage[] = [];
  for (const thread of all) {
    for (const item of itemsByThread.get(thread.id) ?? []) {
      if (item.type !== "user-message" && item.type !== "assistant-message")
        continue;
      if (!item.text.toLowerCase().includes(needle)) continue;
      messages.push({
        threadId: thread.id,
        itemId: item.id,
        snippet: snippetAround(item.text, needle),
        at: item.createdAt,
      });
    }
  }
  messages.sort((a, b) => b.at - a.at);
  return { threads: titled, messages: messages.slice(0, limit) };
}

/**
 * The page `thread.open` answers: around an item (the page that holds it, centred on it), after a
 * `seq` (the next page), or before one (the page before, as without either).
 */
export function demoOpenPage(
  all: readonly Item[],
  params: SessionsMethods["thread.open"]["params"],
  limit: number,
): { items: Item[]; more: boolean; moreAfter?: boolean } {
  if (params.around !== undefined) {
    const at = all.findIndex((item) => item.id === params.around);
    if (at < 0) throw new SessionsError("invalid", "No such item.");
    let start = Math.max(0, at - Math.floor(limit / 2));
    const end = Math.min(all.length, start + limit);
    start = Math.max(0, end - limit);
    return {
      items: all.slice(start, end),
      more: start > 0,
      moreAfter: end < all.length,
    };
  }
  if (params.after !== undefined) {
    const after = params.after;
    const newer = all.filter((item) => item.seq > after);
    return {
      items: newer.slice(0, limit),
      more: all.length > newer.length,
      moreAfter: newer.length > limit,
    };
  }
  const older = all.filter(
    (item) => params.before === undefined || item.seq < params.before,
  );
  const more = older.length > limit;
  return { items: more ? older.slice(older.length - limit) : older, more };
}

/** The word every `search stress` session and message holds. */
export const STRESS_WORD = "needle";

/**
 * `search stress`: 60 sessions titled with the word (the last one archived and one with a title of
 * 300 characters), each with a message holding it (one a run of 160 characters without a space,
 * one with markup that must stay text), so a search lists more than fits.
 */
export function stressSessions(
  projectId: string,
  now: number,
  newId: () => string,
): {
  threads: Thread[];
  messages: { threadId: string; text: string; at: number }[];
} {
  const threads: Thread[] = [];
  const messages: { threadId: string; text: string; at: number }[] = [];
  for (let n = 1; n <= 60; n += 1) {
    const id = newId();
    const title =
      n === 2
        ? `Needle in a very long title ${"that keeps going ".repeat(17)}`.slice(
            0,
            300,
          )
        : `Needle search ${n}`;
    threads.push({
      id,
      projectId,
      agent: n % 3 === 0 ? "codex" : n % 3 === 1 ? "claude" : "antigravity",
      title,
      access: "edit",
      state: n === 1 ? "waiting-approval" : "idle",
      unread: n <= 3,
      pinned: n === 1,
      archived: n === 60,
      turn: 1,
      createdAt: now - n * 60_000,
      updatedAt: now - n * 60_000,
    });
    const text =
      n === 3
        ? `${"x".repeat(70)}needle${"y".repeat(84)}`
        : n === 4
          ? `<b>needle</b> <img src=x onerror=alert(1)> stays text`
          : `Where is the needle number ${n}? It was found in a haystack of words.`;
    messages.push({ threadId: id, text, at: now - n * 60_000 });
  }
  return { threads, messages };
}
