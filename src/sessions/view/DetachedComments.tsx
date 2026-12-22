// At the top of the Changes panel: the comments whose lines are no longer in the diff, each with
// its file, lines, quote and text, and Reattach and Remove. Paths, quotes and comments are
// untrusted text and reach the screen as text nodes only.

import { Button } from "@/components/ui/button";
import { useI18n } from "@/data/i18n";
import { cn } from "@/lib/utils";
import { removeComments } from "../lib/comment-store";
import { rangeText, type DiffComment } from "../lib/comments";
import { SCROLL_FOCUS_CLASS, useScrollFocus } from "../lib/use-scroll-focus";

function Quote({ lines }: { lines: readonly string[] }) {
  const scrollFocus = useScrollFocus<HTMLPreElement>();
  return (
    <pre
      ref={scrollFocus}
      data-slot="detached-quote"
      className={cn(
        "max-h-24 overflow-auto rounded-sm border border-border bg-card px-2 py-1 font-mono text-2xs leading-relaxed whitespace-pre text-muted-foreground",
        SCROLL_FOCUS_CLASS,
      )}
    >
      {lines.join("\n")}
    </pre>
  );
}

export function DetachedComments({
  threadId,
  comments,
  reattachId,
  onReattach,
  onCancelReattach,
}: {
  threadId: string;
  comments: readonly DiffComment[];
  /** The comment that takes the next picked lines. */
  reattachId?: string;
  onReattach: (id: string) => void;
  onCancelReattach: () => void;
}) {
  const { t } = useI18n();
  if (comments.length === 0) return null;
  return (
    <section
      data-slot="comments-detached"
      aria-labelledby={`comments-detached-${threadId}`}
      className="flex min-w-0 flex-col gap-2 rounded-sm border border-warn/40 bg-warn/5 p-2.5"
    >
      <h3
        id={`comments-detached-${threadId}`}
        className="text-xs font-semibold text-foreground"
      >
        {t("sessions.comments.detached")}
      </h3>
      <ul className="flex min-w-0 flex-col gap-3">
        {comments.map((comment) => {
          const reattaching = comment.id === reattachId;
          const where = rangeText(comment, t);
          return (
            <li
              key={comment.id}
              data-slot="detached-comment"
              data-comment-id={comment.id}
              data-reattaching={reattaching ? "true" : undefined}
              tabIndex={-1}
              className="flex min-w-0 flex-col gap-1.5 outline-none focus-visible:ring-[3px] focus-visible:ring-ring/50"
            >
              <div className="flex min-w-0 items-baseline gap-2 text-2xs">
                <span
                  title={comment.path}
                  className="min-w-0 truncate font-mono text-foreground"
                >
                  {comment.path}
                </span>
                <span className="shrink-0 text-muted-foreground">{where}</span>
              </div>
              <Quote lines={comment.quote} />
              <p className="text-xs whitespace-pre-wrap text-foreground [overflow-wrap:anywhere]">
                {comment.text}
              </p>
              {reattaching ? (
                <div className="flex flex-wrap items-center gap-2">
                  <p
                    role="status"
                    data-slot="reattach-hint"
                    className="min-w-0 flex-1 text-2xs text-muted-foreground"
                  >
                    {t("sessions.comments.reattachHint")}
                  </p>
                  <Button
                    type="button"
                    variant="ghost"
                    size="xs"
                    data-slot="reattach-cancel"
                    onClick={onCancelReattach}
                  >
                    {t("sessions.cancel")}
                  </Button>
                </div>
              ) : (
                <div className="flex flex-wrap justify-end gap-1">
                  <Button
                    type="button"
                    variant="outline"
                    size="xs"
                    data-slot="detached-reattach"
                    onClick={() => onReattach(comment.id)}
                  >
                    {t("sessions.comments.reattach")}
                  </Button>
                  <Button
                    type="button"
                    variant="ghost"
                    size="xs"
                    data-slot="detached-remove"
                    aria-label={t("sessions.comments.remove")}
                    onClick={() => removeComments(threadId, [comment.id])}
                  >
                    {t("sessions.remove")}
                  </Button>
                </div>
              )}
            </li>
          );
        })}
      </ul>
    </section>
  );
}
