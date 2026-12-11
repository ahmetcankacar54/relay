import { useCallback, useEffect, useRef, useState } from "react";
import type { Thread, WorktreeInspection } from "../../../shared/sessions";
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
import { useI18n } from "@/data/i18n";
import { engineText } from "../lib/engine-text";
import { WORKTREE_SENTENCES } from "../lib/worktree";
import { useSessionsStore } from "../store";
import { worktreeFolderText } from "./WorktreeParts";

type Look =
  | { status: "loading" }
  | { status: "ready"; worktree: WorktreeInspection }
  | { status: "refused"; message: string };

const errorText = (error: unknown) =>
  error instanceof Error ? error.message : String(error);

/**
 * Asks before a thread's working copy is deleted (desktop only). It looks at the copy first
 * (`worktree.inspect`): its folder and branch, the uncommitted changes that would be lost, the
 * ignored files that go too, the commits on no branch that would be lost (a warning), and whether
 * the branch stays. Delete sends back what it looked at (`worktree.remove` with the
 * fingerprint); when the copy changed since, the engine refuses, the dialog says so and looks
 * again. The thread stays, with its history.
 */
export function DeleteWorktreeDialog({
  thread,
  homeDir,
  onClose,
  returnFocus,
}: {
  /** The thread whose working copy to delete; the dialog is closed without one. */
  thread: Thread | undefined;
  homeDir?: string;
  onClose: () => void;
  /** Where focus goes when the dialog closes; by default back to what opened it. */
  returnFocus?: () => void;
}) {
  const { t, language } = useI18n();
  const store = useSessionsStore();
  const id = thread?.id;
  const [look, setLook] = useState<Look>({ status: "loading" });
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string>();
  /** The last look asked for: an earlier one's answer is dropped. */
  const lookRef = useRef(0);

  const inspect = useCallback(
    (threadId: string) => {
      const n = ++lookRef.current;
      setLook({ status: "loading" });
      store.inspectWorktree(threadId).then(
        (worktree) => {
          if (n === lookRef.current) setLook({ status: "ready", worktree });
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
    if (id) inspect(id);
    else lookRef.current += 1;
  }, [id, inspect]);

  async function confirm() {
    if (!id || look.status !== "ready") return;
    setBusy(true);
    setError(undefined);
    try {
      await store.removeWorktree(id, look.worktree.fingerprint);
      onClose();
    } catch (failure) {
      const message = errorText(failure);
      setError(message);
      // The copy changed since it was looked at: look again, so Delete deletes what is shown.
      if (message.trim() === WORKTREE_SENTENCES.S12) inspect(id);
    } finally {
      setBusy(false);
    }
  }

  const shown = look.status === "ready" ? look.worktree : undefined;
  const path = shown?.path ?? thread?.worktree?.path;
  const branch = shown?.branch ?? thread?.worktree?.branch;
  const more = shown ? shown.changed - shown.files.length : 0;

  return (
    <Dialog
      open={Boolean(thread)}
      onOpenChange={(open) => {
        if (!open && !busy) onClose();
      }}
    >
      <DialogContent
        data-slot="delete-worktree-dialog"
        onCloseAutoFocus={(event) => {
          if (!returnFocus) return;
          event.preventDefault();
          returnFocus();
        }}
      >
        <DialogHeader>
          <DialogTitle>{t("sessions.worktree.deleteTitle")}</DialogTitle>
          <DialogDescription>
            {t("sessions.worktree.deleteDescription")}
          </DialogDescription>
        </DialogHeader>

        <dl
          data-slot="delete-worktree-where"
          className="grid grid-cols-[auto_minmax(0,1fr)] gap-x-3 gap-y-1 text-xs"
        >
          <dt className="text-muted-foreground">
            {t("sessions.worktree.folder")}
          </dt>
          <dd
            data-slot="delete-worktree-folder"
            translate="no"
            className="min-w-0 font-mono break-words text-foreground [overflow-wrap:anywhere]"
          >
            {path ? worktreeFolderText(path, homeDir) : ""}
          </dd>
          <dt className="text-muted-foreground">
            {t("sessions.worktree.branch")}
          </dt>
          <dd
            data-slot="delete-worktree-branch"
            translate="no"
            className="min-w-0 font-mono break-words text-foreground [overflow-wrap:anywhere]"
          >
            {branch}
          </dd>
        </dl>

        {look.status === "loading" ? (
          <div
            aria-busy="true"
            data-slot="delete-worktree-loading"
            className="flex flex-col gap-1.5"
          >
            <span role="status" className="sr-only">
              {t("sessions.worktree.inspecting")}
            </span>
            <Skeleton className="h-3.5 w-3/4" />
            <Skeleton className="h-3.5 w-1/2" />
          </div>
        ) : look.status === "refused" ? (
          <p
            role="status"
            data-slot="delete-worktree-refused"
            className="text-sm break-words text-crit"
          >
            {engineText(look.message, t, language)}
          </p>
        ) : (
          <div
            data-slot="delete-worktree-look"
            className="flex min-w-0 flex-col gap-2 text-sm text-foreground"
          >
            {!look.worktree.exists && (
              <p data-slot="delete-worktree-gone">
                {t("sessions.worktree.gone")}
              </p>
            )}
            {look.worktree.exists && look.worktree.changed > 0 && (
              <div data-slot="delete-worktree-changes" className="min-w-0">
                <p>
                  {t(
                    look.worktree.changedMore
                      ? "sessions.worktree.changesLostMore"
                      : "sessions.worktree.changesLost",
                    { count: look.worktree.changed },
                  )}
                </p>
                <ul
                  data-slot="delete-worktree-files"
                  translate="no"
                  className="mt-1 flex min-w-0 flex-col gap-0.5 rounded-sm border border-border bg-muted/50 px-2.5 py-1.5 font-mono text-xs"
                >
                  {look.worktree.files.map((file) => (
                    <li
                      key={file}
                      className="min-w-0 break-words [overflow-wrap:anywhere]"
                    >
                      {file}
                    </li>
                  ))}
                </ul>
                {more > 0 && (
                  <p
                    data-slot="delete-worktree-more"
                    className="mt-1 text-xs text-muted-foreground"
                  >
                    {t("sessions.worktree.andMore", { count: more })}
                  </p>
                )}
              </div>
            )}
            {look.worktree.exists && look.worktree.ignored > 0 && (
              <p data-slot="delete-worktree-ignored">
                {t(
                  look.worktree.ignoredMore
                    ? "sessions.worktree.ignoredDeletedMore"
                    : "sessions.worktree.ignoredDeleted",
                  { count: look.worktree.ignored },
                )}
              </p>
            )}
            {look.worktree.exists && look.worktree.lostCommits > 0 && (
              <p
                data-slot="delete-worktree-lost-commits"
                className="break-words text-crit"
              >
                {t("sessions.worktree.lostCommits", {
                  count: look.worktree.lostCommits,
                })}
              </p>
            )}
            <p data-slot="delete-worktree-branch-fate">
              {look.worktree.keepsBranch
                ? t("sessions.worktree.keepsBranch", {
                    branch: look.worktree.branch,
                  })
                : t("sessions.worktree.dropsBranch", {
                    branch: look.worktree.branch,
                  })}
            </p>
          </div>
        )}

        {error && (
          <p
            role="status"
            aria-live="polite"
            data-slot="delete-worktree-error"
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
            data-slot="delete-worktree-confirm"
            disabled={busy || look.status !== "ready"}
            onClick={() => void confirm()}
          >
            {t("sessions.worktree.deleteConfirm")}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
