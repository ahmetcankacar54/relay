import { useCallback, useEffect, useRef, useState } from "react";
import type {
  RestoreChange,
  RestorePreview,
  Thread,
} from "../../../shared/sessions";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Skeleton } from "@/components/ui/skeleton";
import { useI18n, type MessageId } from "@/data/i18n";
import { cn } from "@/lib/utils";
import { engineText } from "../lib/engine-text";
import { RESTORE_SENTENCES } from "../lib/restore";
import { SCROLL_FOCUS_CLASS, useScrollFocus } from "../lib/use-scroll-focus";
import { useSessionsStore } from "../store";
import { useReturnFocus } from "./useReturnFocus";

/** What the dialog puts back: the copy as it was before `turn`, or, without it, the copy as it was
 * just before the last restore (the undo). */
export interface RestoreTarget {
  thread: Thread;
  turn?: number;
}

type Look =
  | { status: "loading" }
  | { status: "ready"; preview: RestorePreview }
  | { status: "refused"; message: string };

const lookKey = (threadId: string, turn: number | undefined) =>
  `${threadId}:${turn ?? "undo"}`;

const errorText = (error: unknown) =>
  error instanceof Error ? error.message : String(error);

const CHANGE_KEY: Record<RestoreChange, MessageId> = {
  back: "sessions.restore.changeBack",
  changed: "sessions.restore.changeChanged",
  gone: "sessions.restore.changeGone",
};

/**
 * Asks before a thread's working copy is put back as it was before one of its turns ("Undo from
 * here…"), or before the last restore is undone. It looks first (`restore.preview`): the paths
 * that change and how, those changed outside the session, and what else goes. Confirm sends back
 * what it looked at (`restore.apply` with the fingerprint); when the copy changed since, the
 * engine refuses, the dialog says so and looks again. The conversation is not touched.
 */
export function RestoreDialog({
  target,
  onClose,
}: {
  /** The thread and turn to put back; the dialog is closed without one. */
  target: RestoreTarget | undefined;
  onClose: () => void;
}) {
  const { t, language } = useI18n();
  const store = useSessionsStore();
  const focus = useReturnFocus();
  const scrollFocus = useScrollFocus<HTMLUListElement>();
  const id = target?.thread.id;
  const turn = target?.turn;
  // While it fades out, the dialog keeps saying what it was opened for.
  const [kept, setKept] = useState(target);
  if (target !== undefined && target !== kept) setKept(target);
  const said = target ?? kept;
  const undo = said !== undefined && said.turn === undefined;
  /** The last answer, and what it answers: one for another target reads as loading. */
  const [answer, setAnswer] = useState<{ key?: string; look: Look }>({
    look: { status: "loading" },
  });
  const key = id === undefined ? undefined : lookKey(id, turn);
  const look: Look =
    key === undefined || answer.key === key
      ? answer.look
      : { status: "loading" };
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string>();
  /** The last look asked for: an earlier one's answer is dropped. */
  const lookRef = useRef(0);

  const preview = useCallback(
    (threadId: string, at: number | undefined) => {
      const n = ++lookRef.current;
      const key = lookKey(threadId, at);
      const setLook = (next: Look) => setAnswer({ key, look: next });
      setLook({ status: "loading" });
      store.previewRestore(threadId, at).then(
        (shown) => {
          if (n === lookRef.current)
            setLook({ status: "ready", preview: shown });
        },
        (failure: unknown) => {
          if (n === lookRef.current) {
            setLook({ status: "refused", message: errorText(failure) });
          }
        },
      );
    },
    [store],
  );

  useEffect(() => {
    setBusy(false);
    setError(undefined);
    if (id) preview(id, turn);
    else lookRef.current += 1;
  }, [id, turn, preview]);

  async function confirm() {
    if (!id || look.status !== "ready") return;
    setBusy(true);
    setError(undefined);
    try {
      await store.applyRestore(id, look.preview.fingerprint, turn);
      onClose();
    } catch (failure) {
      const message = errorText(failure);
      setError(message);
      // The copy changed since it was looked at: look again, so the restore puts back what is shown.
      if (message.trim() === RESTORE_SENTENCES.T6) preview(id, turn);
    } finally {
      setBusy(false);
    }
  }

  const shown = look.status === "ready" ? look.preview : undefined;
  const count = shown ? shown.paths.length + shown.more : 0;

  return (
    <Dialog
      open={Boolean(target)}
      onOpenChange={(open) => {
        if (!open && !busy) onClose();
      }}
    >
      <DialogContent
        data-slot="restore-dialog"
        data-form={undo ? "undo" : "restore"}
        onCloseAutoFocus={focus.restore}
      >
        <DialogHeader>
          <DialogTitle>
            {undo
              ? t("sessions.restore.undoTitle")
              : t("sessions.restore.title")}
          </DialogTitle>
          <DialogDescription>
            {undo
              ? t("sessions.restore.undoDescription")
              : t("sessions.restore.description", { turn: said?.turn ?? 0 })}
          </DialogDescription>
        </DialogHeader>

        {look.status === "loading" ? (
          <div
            aria-busy="true"
            data-slot="restore-loading"
            className="flex flex-col gap-1.5"
          >
            <span role="status" className="sr-only">
              {t("sessions.worktree.inspecting")}
            </span>
            <Skeleton className="h-3.5 w-3/4" />
            <Skeleton className="h-3.5 w-1/2" />
            <Skeleton className="h-3.5 w-2/3" />
          </div>
        ) : look.status === "refused" ? (
          <p
            role="status"
            data-slot="restore-refused"
            className="text-sm break-words text-crit"
          >
            {engineText(look.message, t, language)}
          </p>
        ) : (
          <div
            data-slot="restore-look"
            className="flex min-w-0 flex-col gap-2 text-sm text-foreground"
          >
            {count === 0 ? (
              <p data-slot="restore-nothing">{t("sessions.restore.nothing")}</p>
            ) : (
              <div data-slot="restore-changes" className="min-w-0">
                <p>{t("sessions.restore.files", { count })}</p>
                <ul
                  ref={scrollFocus}
                  data-slot="restore-paths"
                  className={cn(
                    "mt-1 flex max-h-56 min-w-0 flex-col gap-1 overflow-y-auto rounded-sm border border-border bg-muted/50 px-2.5 py-1.5 text-xs",
                    SCROLL_FOCUS_CLASS,
                  )}
                >
                  {look.preview.paths.map((entry) => (
                    <li
                      key={entry.path}
                      data-slot="restore-path"
                      data-change={entry.change}
                      data-outside={entry.outside ? "true" : undefined}
                      className="flex min-w-0 flex-wrap items-baseline gap-x-2 gap-y-0.5"
                    >
                      <span
                        translate="no"
                        className="min-w-0 font-mono break-words text-foreground [overflow-wrap:anywhere]"
                      >
                        {entry.path}
                      </span>
                      <span className="text-2xs text-muted-foreground">
                        {t(CHANGE_KEY[entry.change])}
                      </span>
                      {entry.outside && (
                        <span
                          data-slot="restore-outside"
                          className="text-2xs font-medium text-warn-foreground"
                        >
                          {t("sessions.restore.outside")}
                        </span>
                      )}
                    </li>
                  ))}
                </ul>
                {look.preview.more > 0 && (
                  <p
                    data-slot="restore-more"
                    className="mt-1 text-xs text-muted-foreground"
                  >
                    {t("sessions.worktree.andMore", {
                      count: look.preview.more,
                    })}
                  </p>
                )}
              </div>
            )}
            <ul
              data-slot="restore-notes"
              className="flex list-disc flex-col gap-1 pl-4 text-xs text-muted-foreground"
            >
              {look.preview.staged && (
                <li data-slot="restore-staged">
                  {t("sessions.restore.staged")}
                </li>
              )}
              {look.preview.laterTurns > 0 && (
                <li data-slot="restore-later">
                  {t("sessions.restore.laterTurns", {
                    count: look.preview.laterTurns,
                  })}
                </li>
              )}
              <li data-slot="restore-ignored">
                {t("sessions.restore.ignored")}
              </li>
              <li data-slot="restore-refs">{t("sessions.restore.refs")}</li>
            </ul>
          </div>
        )}

        {error && (
          <p
            role="status"
            aria-live="polite"
            data-slot="restore-error"
            className="text-xs break-words text-crit"
          >
            {engineText(error, t, language)}
          </p>
        )}

        <DialogFooter>
          <Button
            type="button"
            variant="outline"
            disabled={busy}
            onClick={onClose}
          >
            {t("sessions.cancel")}
          </Button>
          <Button
            type="button"
            variant="destructive"
            data-slot="restore-confirm"
            disabled={busy || look.status !== "ready"}
            onClick={() => void confirm()}
          >
            {undo
              ? t("sessions.restore.undoConfirm")
              : t("sessions.restore.confirm")}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
