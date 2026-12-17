import { SearchIcon } from "@/components/icons";
import { Input } from "@/components/ui/input";
import type { T } from "@/data/i18n";
import { SEARCH_MAX_CHARS } from "../store";
import type { useListSearch } from "./useListSearch";

/** The list's search field: titles filter as it is typed, messages are asked for (`SearchResults`
 * shows them under the threads). */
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
    <div data-tauri-drag-region="false" className="relative min-w-0 flex-1">
      <SearchIcon
        aria-hidden="true"
        className="pointer-events-none absolute top-1/2 left-2 size-3.5 -translate-y-1/2 text-muted-foreground"
      />
      <Input
        ref={setFieldRef}
        type="search"
        data-slot="thread-search"
        value={query}
        maxLength={SEARCH_MAX_CHARS}
        onChange={(event) => setQuery(event.target.value)}
        {...fieldProps}
        placeholder={t("sessions.searchPlaceholder")}
        aria-label={t("sessions.searchPlaceholder")}
        className="h-7 pl-7 pr-2 text-xs shadow-none"
      />
    </div>
  );
}
