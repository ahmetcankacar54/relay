import type { ComponentProps, Ref } from "react";
import { SearchIcon } from "@/components/icons";
import { Input } from "@/components/ui/input";
import { cn } from "@/lib/utils";

/**
 * A search field that is its magnifier alone until it is used: with the focus, or with words in it,
 * it opens to `openWidth`. The magnifier is a button to look at and the field to use.
 */
export function SearchField({
  ref,
  label,
  keys,
  openWidth,
  className,
  ...props
}: Omit<ComponentProps<"input">, "size" | "placeholder"> & {
  ref?: Ref<HTMLInputElement>;
  /** What is searched: the field's name and its words while it is empty. */
  label: string;
  /** The keys that go to it, in the tooltip ("⌘K"). */
  keys?: string;
  /** A width class for the open field. */
  openWidth: string;
}) {
  return (
    <div
      className={cn(
        "relative w-8 min-w-0 shrink-0 has-[input:is(:focus,:not(:placeholder-shown))]:shrink",
        openWidth,
        className,
      )}
    >
      <SearchIcon
        aria-hidden="true"
        className="pointer-events-none absolute top-1/2 left-2 size-4 -translate-y-1/2 text-muted-foreground"
      />
      <Input
        ref={ref}
        type="search"
        // Names are searched for as they are typed: macOS would offer a word for them instead.
        autoComplete="off"
        autoCorrect="off"
        spellCheck={false}
        aria-label={label}
        placeholder={label}
        title={keys ? `${label} (${keys})` : label}
        className="pr-2 pl-8 text-xs shadow-none not-focus:placeholder-shown:cursor-pointer not-focus:placeholder-shown:border-transparent not-focus:placeholder-shown:bg-transparent not-focus:placeholder-shown:p-0 not-focus:placeholder-shown:hover:bg-foreground/5 not-focus:placeholder:text-[0px]"
        {...props}
      />
    </div>
  );
}
