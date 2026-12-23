// What the composer's menus share: one line per option, the keys that move among them, and the line
// under a list that says the whole of the option in view.

import {
  useRef,
  type ComponentProps,
  type KeyboardEvent,
  type ReactNode,
} from "react";
import { Check } from "lucide-react";
import { cn } from "@/lib/utils";

/**
 * The rows of a list by their place, and the keys that move among those that can be chosen: the
 * arrows, Home and End. Only one row is in the Tab order (`tabIndex`), so Tab goes to the next list.
 */
export function useMenuRows(
  count: number,
  canChoose: (index: number) => boolean = () => true,
) {
  const rows = useRef<Array<HTMLButtonElement | null>>([]);
  const open = Array.from({ length: count }, (_, index) => index).filter(
    canChoose,
  );
  const focus = (index: number | undefined) => {
    if (index !== undefined) rows.current[index]?.focus();
  };
  return {
    ref: (index: number) => (row: HTMLButtonElement | null) => {
      rows.current[index] = row;
    },
    focus,
    /** Whether the key was one of the list's. */
    onKeyDown(event: KeyboardEvent<HTMLElement>, index: number): boolean {
      const at = open.indexOf(index);
      const next = {
        ArrowDown: open[Math.min(open.length - 1, at + 1)],
        ArrowUp: open[Math.max(0, at - 1)],
        Home: open[0],
        End: open[open.length - 1],
      }[event.key];
      if (next === undefined) return false;
      event.preventDefault();
      focus(next);
      return true;
    },
  };
}

export interface MenuOptionProps extends Omit<
  ComponentProps<"button">,
  "children"
> {
  label: string;
  icon?: ReactNode;
  /** A quiet word at the end of the line ("default"). */
  mark?: ReactNode;
  selected: boolean;
  /** In a sheet the line is as tall as a finger. */
  roomy: boolean;
}

/** One option on one line; the one chosen has a check, never the highlight alone. */
export function MenuOption({
  label,
  icon,
  mark,
  selected,
  roomy,
  className,
  ...props
}: MenuOptionProps) {
  return (
    <button
      type="button"
      role="option"
      aria-selected={selected}
      title={typeof mark === "string" ? `${label} · ${mark}` : label}
      className={cn(
        "flex w-full min-w-0 items-center gap-2 rounded-sm px-2 text-left text-foreground outline-none transition-colors hover:bg-accent focus-visible:bg-accent focus-visible:ring-2 focus-visible:ring-ring/60 focus-visible:ring-inset disabled:cursor-not-allowed disabled:text-muted-foreground disabled:hover:bg-transparent",
        roomy ? "min-h-11 text-xs" : "h-7 text-sm",
        selected && "bg-accent/70",
        className,
      )}
      {...props}
    >
      {icon}
      <span data-slot="menu-option-label" className="min-w-0 grow truncate">
        {label}
      </span>
      {mark && (
        <span
          data-slot="menu-option-mark"
          className={cn(
            "text-2xs text-muted-foreground",
            // Where a language's word is long, the word gives way, not the option's name.
            typeof mark === "string"
              ? "min-w-0 shrink-[999] truncate"
              : "flex shrink-0 items-center gap-2",
          )}
        >
          {mark}
        </span>
      )}
      {selected && <Check aria-hidden="true" className="size-3.5 shrink-0" />}
    </button>
  );
}

/** A chip's tooltip: what its menu is, and the keys that open it where there are any. */
export function menuTitle(name: string, keys: string | undefined): string {
  return keys ? `${name} (${keys})` : name;
}

/** A list's name above it. */
export function MenuHeading({ className, ...props }: ComponentProps<"div">) {
  return (
    <div
      className={cn(
        "flex h-6 shrink-0 items-center px-2 text-2xs text-muted-foreground",
        className,
      )}
      {...props}
    />
  );
}
