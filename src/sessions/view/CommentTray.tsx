// Above the composer: the comments on lines that go with the next message, each with a way to
// see its lines (or pick them again, when they changed) and Remove; and, when Send found some
// that lost their lines, the question to reattach or remove them, or send them as they were.
// Paths and comments are untrusted text and reach the screen as text nodes only.

import { MessageSquare, X } from "lucide-react";
import { Button } from "@/components/ui/button";
import { useI18n } from "@/data/i18n";
import { firstLineOf } from "./ComposerDock";
import { rangeText } from "../lib/comments";
import type { ComposerCommentsState } from "./useComposerComments";

export function CommentTray({
  state,
  idBase = "sessions-composer",
}: {
  state: ComposerCommentsState;
  idBase?: string;
}) {
  const { t } = useI18n();
  const { comments, asking, detached } = state;
  if (comments.length === 0) return null;
  const titleId = `${idBase}-comments`;
  return (
    <section
      data-slot="comment-tray"
      aria-labelledby={titleId}
      className="mb-2 flex min-w-0 flex-col gap-1.5 rounded-lg border border-border bg-muted/40 px-2.5 py-2"
    >
      <p
        id={titleId}
        className="flex min-w-0 items-center gap-1.5 text-xs font-medium text-foreground"
      >
        <MessageSquare
          aria-hidden="true"
          className="size-3.5 shrink-0 text-muted-foreground"
        />
        <span className="min-w-0">
          {t("sessions.comments.tray", { count: comments.length })}
        </span>
      </p>
      <ul className="flex max-h-32 min-w-0 flex-col overflow-y-auto">
        {comments.map((comment) => {
          const where = rangeText(comment, t);
          const words = firstLineOf(comment.text);
          const summary = `${comment.path} · ${where} · ${words}`;
          // The file and lines on one line, the comment's first words under them.
          const content = (
            <span className="flex min-w-0 flex-1 flex-col">
              <span className="flex min-w-0 items-baseline gap-1.5">
                <span className="min-w-0 truncate font-mono text-foreground">
                  {comment.path}
                </span>
                <span className="shrink-0 text-muted-foreground">{where}</span>
              </span>
              <span className="flex min-w-0 items-baseline gap-1.5">
                {comment.detached && (
                  <span
                    data-slot="tray-lines-changed"
                    className="shrink-0 rounded-sm border border-warn/40 bg-warn/10 px-1 text-warn-foreground"
                  >
                    {t("sessions.comments.linesChanged")}
                  </span>
                )}
                <span className="min-w-0 truncate text-foreground">
                  {words}
                </span>
              </span>
            </span>
          );
          return (
            <li
              key={comment.id}
              data-slot="tray-comment"
              data-comment-id={comment.id}
              data-detached={comment.detached ? "true" : undefined}
              className="flex min-w-0 items-center gap-1"
            >
              {comment.detached ? (
                <>
                  <span
                    title={summary}
                    className="flex min-h-7 min-w-0 flex-1 items-center px-1 py-0.5 text-2xs"
                  >
                    {content}
                  </span>
                  <Button
                    type="button"
                    variant="outline"
                    size="xs"
                    data-slot="tray-reattach"
                    onClick={() => state.show(comment)}
                    className="shrink-0"
                  >
                    {t("sessions.comments.reattach")}
                  </Button>
                </>
              ) : (
                <button
                  type="button"
                  data-slot="tray-show"
                  title={`${summary} · ${t("sessions.comments.show")}`}
                  onClick={() => state.show(comment)}
                  className="flex min-h-7 min-w-0 flex-1 items-center rounded-sm px-1 py-0.5 text-left text-2xs outline-none hover:bg-accent focus-visible:ring-[3px] focus-visible:ring-ring/50"
                >
                  {content}
                  <span className="sr-only">{t("sessions.comments.show")}</span>
                </button>
              )}
              <Button
                type="button"
                variant="ghost"
                size="icon-xs"
                data-slot="tray-remove"
                aria-label={t("sessions.comments.remove")}
                title={t("sessions.comments.remove")}
                onClick={() => state.remove(comment.id)}
                className="shrink-0"
              >
                <X aria-hidden="true" className="size-3" />
              </Button>
            </li>
          );
        })}
      </ul>
      {asking && detached > 0 && (
        <div
          role="alert"
          data-slot="comment-ask"
          className="flex flex-wrap items-center gap-2 border-t border-border pt-1.5"
        >
          <span className="min-w-0 flex-1 text-xs text-foreground">
            {t("sessions.comments.waiting", { count: detached })}
          </span>
          <Button
            type="button"
            variant="outline"
            size="xs"
            data-slot="comment-send-as-were"
            onClick={state.sendAsTheyWere}
          >
            {t("sessions.comments.sendAsWere", { count: detached })}
          </Button>
        </div>
      )}
    </section>
  );
}
