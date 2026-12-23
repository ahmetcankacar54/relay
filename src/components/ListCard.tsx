import type { ReactNode } from "react";
import { cva } from "class-variance-authority";
import { Users } from "lucide-react";
import { cn } from "@/lib/utils";

/*
 * A list with columns, in a card: the plan's accounts, whose rows share a column template with their
 * header. Accounts elsewhere are lines without a box (`AccountRow`). The card is a container, so a
 * narrow window rearranges a row (`@max-3xl`) instead of cutting the names.
 *
 * A row is indented under its section's header while the column names are not, so only the name column
 * may flex: every column after it is a fixed size or a share of the card (`cqw`), and so they line up
 * from the right edge.
 */
const grid = cva("grid items-center gap-x-3 pe-4", {
  variants: {
    columns: {
      /** Switch, name, plan, first start, status. Below 48rem the status moves to the second line. */
      plan: "grid-cols-[2rem_minmax(0,1fr)_9.5rem_10.5rem_clamp(7rem,16cqw,11rem)] @max-3xl:grid-cols-[2rem_minmax(0,1fr)_9.5rem_10.5rem]",
    },
  },
});

/** A column the plan list shows only from 48rem; below, the same thing sits in the row's second line. */
export const planWide = "@max-3xl:hidden";
export const planNarrow = "@3xl:hidden";

export type ListColumns = NonNullable<Parameters<typeof grid>[0]>["columns"];

export function ListCard({ children, label, slot }: { children: ReactNode; label?: string; slot?: string }) {
  return (
    <div data-slot={slot ?? "list-card"} role="group" aria-label={label} className="@container overflow-hidden rounded-lg border bg-card">
      {children}
    </div>
  );
}

/** The column names, small and quiet. */
export function ListHead({ columns, children }: { columns: ListColumns; children: ReactNode }) {
  return (
    <div data-slot="list-head" aria-hidden="true" className={cn(grid({ columns }), "ps-4 h-8 border-b text-2xs text-muted-foreground [&>*]:min-w-0 [&>*]:truncate")}>
      {children}
    </div>
  );
}

/** A group's header: its people mark, its name and how many it holds. */
export function ListGroup({ name, count }: { name: string; count?: number }) {
  return (
    <div data-slot="list-group" className="flex h-9 w-full items-center gap-2 border-b bg-muted/60 px-4 text-xs font-semibold">
      <Users aria-hidden="true" className="size-3.5 shrink-0" />
      {name}
      {count !== undefined && <span className="font-normal text-muted-foreground tabular-nums">{count}</span>}
    </div>
  );
}

/** A group's rows under its `ListGroup`. */
export function ListSection({ id, label, children }: { id?: string; label: string; children: ReactNode }) {
  return (
    <div data-slot="list-section" id={id} role="group" aria-label={label} className="border-b last:border-b-0">
      {children}
    </div>
  );
}

export function ListRow({
  columns,
  children,
  data,
}: {
  columns: ListColumns;
  children: ReactNode;
  /** `data-*` attributes for the row (an account id). */
  data?: Record<`data-${string}`, string>;
}) {
  return (
    <div data-slot="list-row" {...data} className={cn(grid({ columns }), "min-h-12 border-b py-2 ps-4 last:border-b-0")}>
      {children}
    </div>
  );
}

/** A footer row: a quiet line and an optional action ("4 accounts not in the plan · Show"). */
export function ListFoot({ children, action }: { children: ReactNode; action?: ReactNode }) {
  return (
    <div data-slot="list-foot" className="flex min-h-10 items-center justify-between gap-3 px-4 text-xs text-muted-foreground">
      <span className="min-w-0 truncate">{children}</span>
      {action}
    </div>
  );
}

/** Placeholder rows while the first snapshot loads, so the page does not flash its empty state. */
export function ListSkeleton({ rows = 3 }: { rows?: number }) {
  return (
    <div aria-busy="true" className="grid gap-px p-2">
      {Array.from({ length: rows }, (_, i) => (
        <div key={i} className="h-10 animate-pulse rounded-md bg-muted/70" />
      ))}
    </div>
  );
}
