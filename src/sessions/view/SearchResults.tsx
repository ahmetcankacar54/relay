import type { KeyboardEvent } from "react";
import { MessageSquare } from "lucide-react";
import type { SearchMessage, Thread } from "../../../shared/sessions";
import { ProviderLogo } from "@/components/ProviderLogo";
import { Badge } from "@/components/ui/badge";
import type { T } from "@/data/i18n";
import { leadTrimmed, snippetParts } from "../lib/snippet";
import { formatShortRelativeTime } from "../lib/threads";
import type { SearchState } from "../store";

/** A message the engine found, with the thread it is in. */
export interface MessageResult {
  key: string;
  message: SearchMessage;
  thread: Thread;
}

/** One key per message row, beside the thread rows' ids in the list's key order. */
export const messageRowKey = (message: SearchMessage) =>
  `message:${message.threadId}:${message.itemId}`;

/** The messages found, each with a thread the page knows; a removed thread's are left out. */
export function messageResults(
  search: SearchState,
  threads: readonly Thread[],
): MessageResult[] {
  const byId = new Map(threads.map((thread) => [thread.id, thread]));
  const rows: MessageResult[] = [];
  const seen = new Set<string>();
  for (const message of search.messages) {
    const thread = byId.get(message.threadId) ?? search.extra[message.threadId];
    const key = messageRowKey(message);
    if (!thread || seen.has(key)) continue;
    seen.add(key);
    rows.push({ key, message, thread });
  }
  return rows;
}

/** Characters of a snippet kept before its first match, so the match shows in the row's two lines. */
const SNIPPET_LEAD = 24;

/** The snippet, with the searched words in medium weight: text nodes only. */
export function Snippet({ text, words }: { text: string; words: string }) {
  return (
    <>
      {leadTrimmed(snippetParts(text, words), SNIPPET_LEAD).map(
        (part, index) =>
          part.match ? (
            <span
              key={index}
              data-slot="search-match"
              className="font-medium text-foreground"
            >
              {part.text}
            </span>
          ) : (
            part.text
          ),
      )}
    </>
  );
}

/**
 * "In messages": the messages that hold the words, under the title matches. A row names its thread,
 * shows the snippet and when it was written; Enter or a click opens the thread at that message.
 */
export function SearchResults({
  rows,
  search,
  nowMs,
  t,
  registerRow,
  onOpen,
  onRowKeyDown,
}: {
  rows: readonly MessageResult[];
  search: SearchState;
  nowMs: number;
  t: T;
  registerRow: (key: string, element: HTMLAnchorElement | null) => void;
  onOpen: (row: MessageResult) => void;
  onRowKeyDown: (event: KeyboardEvent<HTMLAnchorElement>, key: string) => void;
}) {
  const waiting = search.status === "waiting" && rows.length === 0;
  const failed = search.status === "error";
  if (rows.length === 0 && !waiting && !failed) return null;
  const words = search.answered ?? search.query;
  const label = t("sessions.search.inMessages");
  return (
    <section
      aria-label={label}
      aria-busy={search.status === "waiting" ? true : undefined}
      data-slot="search-messages"
      className="mb-3 flex flex-col gap-0.5 last:mb-0"
    >
      <h2 className="flex h-7 items-center gap-1.5 px-2 text-xs font-semibold text-muted-foreground">
        <MessageSquare aria-hidden="true" className="size-3.5 shrink-0" />
        <span className="truncate">{label}</span>
      </h2>
      {waiting && (
        <p className="px-2 py-1 text-2xs text-muted-foreground">
          {t("sessions.search.searching")}
        </p>
      )}
      {failed && (
        <p
          data-slot="search-failed"
          className="px-2 py-1 text-2xs break-words text-muted-foreground [overflow-wrap:anywhere]"
        >
          {t("sessions.search.failed", { error: search.error ?? "" })}
        </p>
      )}
      {rows.length > 0 && (
        <ul className="flex flex-col gap-0.5">
          {rows.map((row) => {
            const { thread, message } = row;
            return (
              <li key={row.key}>
                <a
                  href="#/oturumlar"
                  ref={(element) => registerRow(row.key, element)}
                  data-slot="search-message-row"
                  data-thread-id={thread.id}
                  data-item-id={message.itemId}
                  onClick={(event) => {
                    event.preventDefault();
                    onOpen(row);
                  }}
                  onKeyDown={(event) => onRowKeyDown(event, row.key)}
                  className="flex w-full min-w-0 flex-col gap-0.5 rounded-sm px-2 py-1.5 text-xs text-foreground outline-none hover:bg-accent focus-visible:ring-[3px] focus-visible:ring-ring/50"
                >
                  <span className="flex min-w-0 items-center gap-2">
                    <ProviderLogo provider={thread.agent} size="lg" />
                    <span
                      data-slot="search-message-title"
                      title={thread.title || t("sessions.untitled")}
                      className="min-w-0 flex-1 truncate"
                    >
                      {thread.title || t("sessions.untitled")}
                    </span>
                    {thread.archived && (
                      <Badge variant="secondary" data-slot="archived-tag">
                        {t("sessions.archived")}
                      </Badge>
                    )}
                    <span className="shrink-0 text-2xs tabular-nums text-muted-foreground">
                      {formatShortRelativeTime(message.at, nowMs, t)}
                    </span>
                  </span>
                  <span
                    data-slot="search-snippet"
                    className="line-clamp-2 pl-6 text-2xs break-words text-muted-foreground [overflow-wrap:anywhere]"
                  >
                    <Snippet text={message.snippet} words={words} />
                  </span>
                </a>
              </li>
            );
          })}
        </ul>
      )}
    </section>
  );
}
