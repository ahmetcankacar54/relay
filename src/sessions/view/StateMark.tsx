import { Pencil } from "lucide-react";
import type { Thread } from "../../../shared/sessions";
import type { T } from "@/data/i18n";
import { cn } from "@/lib/utils";
import { formatShortRelativeTime } from "../lib/threads";

/**
 * Small spinner that turns only when reduced motion is off, and renders as a still ring
 * under `prefers-reduced-motion: reduce`. Deliberately uses `motion-safe:animate-spin`
 * rather than bare `animate-spin` so theme.css's reduced-motion spinner exception does not spin it.
 */
export function SessionSpinner({ className }: { className?: string }) {
  return (
    <span
      aria-hidden="true"
      data-slot="session-spinner"
      className={cn(
        "inline-block size-3 shrink-0 rounded-full border-[1.5px] border-muted-foreground/30 border-t-muted-foreground motion-safe:animate-spin motion-reduce:border-muted-foreground/60",
        className,
      )}
    />
  );
}

export function ThreadStateMark({
  thread,
  hasDraft = false,
  nowMs,
  t,
}: {
  thread: Pick<Thread, "state" | "unread" | "updatedAt">;
  hasDraft?: boolean;
  nowMs: number;
  t: T;
}) {
  if (thread.state === "running" || thread.state === "queued") {
    const label = t("sessions.stateRunning");
    return (
      <span
        data-state-mark="working"
        title={label}
        className="inline-flex shrink-0 items-center justify-center"
      >
        <SessionSpinner />
        <span className="sr-only">{label}</span>
      </span>
    );
  }

  if (thread.state === "waiting-approval") {
    const label = t("sessions.stateWaitingApproval");
    return (
      <span
        data-state-mark="waiting-approval"
        title={label}
        className="inline-flex shrink-0 items-center justify-center"
      >
        <span
          aria-hidden="true"
          className="inline-block size-2 rounded-full bg-warn"
        />
        <span className="sr-only">{label}</span>
      </span>
    );
  }

  if (thread.state === "waiting-input") {
    const label = t("sessions.stateWaitingInput");
    return (
      <span
        data-state-mark="waiting-input"
        title={label}
        className="inline-flex shrink-0 items-center justify-center"
      >
        <span
          aria-hidden="true"
          className="inline-block size-2 rounded-full bg-warn"
        />
        <span className="sr-only">{label}</span>
      </span>
    );
  }

  if (thread.state === "failed") {
    const label = t("sessions.stateFailed");
    return (
      <span
        data-state-mark="failed"
        title={label}
        className="inline-flex shrink-0 items-center justify-center"
      >
        <span
          aria-hidden="true"
          className="inline-block size-2 rounded-full bg-crit"
        />
        <span className="sr-only">{label}</span>
      </span>
    );
  }

  if (hasDraft) {
    const label = t("sessions.draft");
    return (
      <span
        data-state-mark="draft"
        title={label}
        className="inline-flex shrink-0 items-center justify-center text-muted-foreground"
      >
        <Pencil aria-hidden="true" className="size-3" />
        <span className="sr-only">{label}</span>
      </span>
    );
  }

  if (thread.state === "interrupted") {
    const label = t("sessions.stateInterrupted");
    return (
      <span
        data-state-mark="interrupted"
        title={label}
        className="inline-flex shrink-0 items-center justify-center"
      >
        <span
          aria-hidden="true"
          className="inline-block size-2 rounded-full border-[1.5px] border-muted-foreground"
        />
        <span className="sr-only">{label}</span>
      </span>
    );
  }

  if (thread.unread) {
    const label = t("sessions.stateUnread");
    return (
      <span
        data-state-mark="unread"
        title={label}
        className="inline-flex shrink-0 items-center justify-center"
      >
        <span
          aria-hidden="true"
          className="inline-block size-2 rounded-full bg-brand"
        />
        <span className="sr-only">{label}</span>
      </span>
    );
  }

  return (
    <span
      data-state-mark="idle"
      className="shrink-0 text-2xs tabular-nums text-muted-foreground"
    >
      {formatShortRelativeTime(thread.updatedAt, nowMs, t)}
    </span>
  );
}
