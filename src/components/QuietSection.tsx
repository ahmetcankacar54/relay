import { useId, type ReactNode } from "react";

/**
 * A part of a page that is read in passing: its name small and quiet above it, its links as quiet at
 * the end of that line, and no box around what it holds.
 */
export function QuietSection({
  title,
  aside,
  slot,
  children,
}: {
  title: string;
  aside?: ReactNode;
  slot?: string;
  children: ReactNode;
}) {
  const id = useId();
  return (
    <section
      data-slot={slot}
      data-density="reading"
      aria-labelledby={id}
      className="grid gap-2"
    >
      <div className="flex min-h-6 items-center justify-between gap-3">
        <h2 id={id} className="text-xs text-muted-foreground">
          {title}
        </h2>
        {aside && <div className="-me-2 flex items-center">{aside}</div>}
      </div>
      {children}
    </section>
  );
}
