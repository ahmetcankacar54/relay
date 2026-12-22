import type { ReactNode } from "react";
import { cn } from "@/lib/utils";

/**
 * An empty place on the Sessions page, drawn as the app's other empty states are (the Accounts
 * table's, the plan's): a dashed box, centred, one sentence and, where there is one, the action
 * that fills it.
 */
export function EmptyState({
  slot,
  children,
  action,
  className,
}: {
  slot: string;
  /** The one sentence. */
  children: ReactNode;
  action?: ReactNode;
  className?: string;
}) {
  return (
    <div
      data-slot={slot}
      className={cn(
        "grid justify-items-center gap-2 rounded-lg border border-dashed px-4 py-6 text-center",
        className,
      )}
    >
      {/* `anywhere`, not `break-words`: in a grid a word as long as the field (a search term)
          must also break where the sentence is measured, or it widens the box. */}
      <p className="max-w-full min-w-0 text-xs text-muted-foreground [overflow-wrap:anywhere]">
        {children}
      </p>
      {action}
    </div>
  );
}
