import { SearchIcon } from "@/components/icons";
import { Input } from "@/components/ui/input";
import type { T } from "@/data/i18n";
import { SEARCH_MAX_CHARS } from "../store";
import type { useListSearch } from "./useListSearch";

/**
 * The list's search field: titles filter as it is typed, messages are asked for (`SearchResults`
 * shows them under the threads). At rest it is its magnifier alone; with the focus, or words in
 * it, it takes the room of the line (whose New session then has no words: `group/list-top`).
 */
export function ThreadSearchField({
  setFieldRef,
  query,
  setQuery,
  fieldProps,
  t,
}: {
  setFieldRef: (element: HTMLInputElement | null) => void;
  query: string;
  setQuery: (query: string) => void;
  fieldProps: ReturnType<typeof useListSearch>["fieldProps"];
  t: T;
}) {
  return (
    <div
      data-tauri-drag-region="false"
      className="relative ms-auto w-7 min-w-0 shrink-0 has-[input:is(:focus,:not(:placeholder-shown))]:w-auto has-[input:is(:focus,:not(:placeholder-shown))]:flex-1 [@media(hover:none)]:w-11"
    >
      <SearchIcon
        aria-hidden="true"
        className="pointer-events-none absolute top-1/2 left-2 size-3.5 -translate-y-1/2 text-muted-foreground [@media(hover:none)]:left-3.75"
      />
      <Input
        ref={setFieldRef}
        type="search"
        data-slot="thread-search"
        value={query}
        maxLength={SEARCH_MAX_CHARS}
        // Titles are searched for as they are typed: macOS would offer a word for them instead.
        autoComplete="off"
        autoCorrect="off"
        spellCheck={false}
        onChange={(event) => setQuery(event.target.value)}
        {...fieldProps}
        placeholder={t("sessions.searchPlaceholder")}
        aria-label={t("sessions.searchPlaceholder")}
        title={t("sessions.searchPlaceholder")}
        // The magnifier alone is a button to look at: no box and no words until it is used.
        className="h-7 pr-2 pl-7 text-xs shadow-none [@media(hover:none)]:pl-9 not-focus:placeholder-shown:cursor-pointer not-focus:placeholder-shown:border-transparent not-focus:placeholder-shown:bg-transparent not-focus:placeholder-shown:p-0 not-focus:placeholder-shown:hover:bg-accent not-focus:placeholder:text-[0px]"
      />
    </div>
  );
}
