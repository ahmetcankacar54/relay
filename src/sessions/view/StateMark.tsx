import { Pencil } from "lucide-react";
import type { Thread } from "../../../shared/sessions";
import type { MessageId, T } from "@/data/i18n";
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

export type Mark =
  | "working"
  | "waiting-approval"
  | "waiting-input"
  | "failed"
  | "draft"
  | "interrupted"
  | "unread";

/** What a mark is called, what the session list writes for it, and its tones: word and dot. */
const MARKS: Record<
  Mark,
  { label: MessageId; word?: MessageId; tone?: string; dot?: string }
> = {
  working: { label: "sessions.stateRunning" },
  "waiting-approval": {
    label: "sessions.stateWaitingApproval",
    word: "sessions.mark.approval",
    tone: "text-warn-foreground",
    dot: "bg-warn",
  },
  "waiting-input": {
    label: "sessions.stateWaitingInput",
    word: "sessions.mark.answer",
    tone: "text-warn-foreground",
    dot: "bg-warn",
  },
  failed: {
    label: "sessions.stateFailed",
    word: "sessions.mark.failed",
    tone: "text-crit",
    dot: "bg-crit",
  },
  draft: { label: "sessions.draft", word: "sessions.mark.draft" },
  interrupted: {
    label: "sessions.stateInterrupted",
    word: "sessions.mark.interrupted",
    dot: "border-[1.5px] border-muted-foreground",
  },
  unread: { label: "sessions.stateUnread", dot: "bg-brand" },
};

/** The mark of a session's state; none when all there is to say is how old it is. */
function markOf(
  thread: Pick<Thread, "state" | "unread">,
  hasDraft: boolean,
): Mark | undefined {
  switch (thread.state) {
    case "running":
    case "queued":
      return "working";
    case "waiting-approval":
    case "waiting-input":
    case "failed":
      return thread.state;
  }
  if (hasDraft) return "draft";
  if (thread.state === "interrupted") return "interrupted";
  return thread.unread ? "unread" : undefined;
}

/**
 * One mark: a word where the state has a short one and `words` asks for it (the session list),
 * else a dot; work is a spinner. Its whole name is its tooltip and what a screen reader says.
 */
export function StateMark({
  mark,
  words = false,
  t,
}: {
  mark: Mark;
  words?: boolean;
  t: T;
}) {
  const { label, word, tone, dot } = MARKS[mark];
  return (
    <span
      data-state-mark={mark}
      title={t(label)}
      className={cn(
        "inline-flex shrink-0 items-center justify-center text-2xs text-muted-foreground",
        tone,
      )}
    >
      {words && word ? (
        <span aria-hidden="true">{t(word)}</span>
      ) : mark === "working" ? (
        <SessionSpinner />
      ) : mark === "draft" ? (
        <Pencil aria-hidden="true" className="size-3" />
      ) : (
        <span
          aria-hidden="true"
          className={cn("inline-block size-2 rounded-full", dot)}
        />
      )}
      <span className="sr-only">{t(label)}</span>
    </span>
  );
}

export function ThreadStateMark({
  thread,
  hasDraft = false,
  nowMs,
  words = false,
  t,
}: {
  thread: Pick<Thread, "state" | "unread" | "updatedAt">;
  hasDraft?: boolean;
  nowMs: number;
  /** Words instead of dots where a state has a short one. */
  words?: boolean;
  t: T;
}) {
  const mark = markOf(thread, hasDraft);
  if (mark) return <StateMark mark={mark} words={words} t={t} />;
  return (
    <span
      data-state-mark="idle"
      className="shrink-0 text-2xs tabular-nums text-muted-foreground"
    >
      {formatShortRelativeTime(thread.updatedAt, nowMs, t)}
    </span>
  );
}
