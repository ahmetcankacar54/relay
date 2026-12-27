import { useEffect, useState } from "react";
import type { Thread } from "../../../shared/sessions";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { useI18n } from "@/data/i18n";
import { engineText } from "../lib/engine-text";
import { isActiveThreadState } from "../lib/threads";
import { liveWorktree } from "../lib/worktree";
import { useSessions, useSessionsStore } from "../store";
import { agentLabel } from "./labels";
import { worktreeFolderText } from "./WorktreeParts";

/**
 * Asks before a thread is removed, naming it: Relay forgets it, the agent keeps its own record of
 * the session (it can be continued again from the project's menu). A thread with a running turn
 * says that turn is stopped first; one with a working copy says the copy and its branch stay; one
 * whose agent gave work to others says those sessions go too.
 */
export function RemoveThreadDialog({
  thread,
  onClose,
  returnFocus,
  homeDir,
}: {
  /** The thread to remove; the dialog is closed without one. */
  thread: Thread | undefined;
  onClose: () => void;
  /** Where focus goes when the dialog closes; by default back to what opened it. */
  returnFocus?: () => void;
  /** The home folder, written as `~` in a working copy's folder. */
  homeDir?: string;
}) {
  const { t, language } = useI18n();
  const store = useSessionsStore();
  const id = thread?.id;
  // The state it is in now, not when it was asked about: a turn may have started since.
  const live = useSessions((s) =>
    id
      ? (s.threads.find((candidate) => candidate.id === id) ??
        (s.openThread?.id === id ? s.openThread.thread : undefined))
      : undefined,
  );
  const shown = live ?? thread;
  const copy = liveWorktree(shown);
  const subs = useSessions((s) =>
    id ? s.threads.filter((candidate) => candidate.parentId === id).length : 0,
  );
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string>();

  useEffect(() => {
    setBusy(false);
    setError(undefined);
  }, [id]);

  async function confirm() {
    if (!id) return;
    setBusy(true);
    setError(undefined);
    try {
      await store.removeThread(id);
      onClose();
    } catch (failure) {
      setError(failure instanceof Error ? failure.message : String(failure));
    } finally {
      setBusy(false);
    }
  }

  return (
    <Dialog
      open={Boolean(thread)}
      onOpenChange={(open) => {
        if (!open && !busy) onClose();
      }}
    >
      <DialogContent
        data-slot="remove-thread-dialog"
        onCloseAutoFocus={(event) => {
          if (!returnFocus) return;
          event.preventDefault();
          returnFocus();
        }}
      >
        <DialogHeader>
          <DialogTitle>{t("sessions.removeTitle")}</DialogTitle>
          <DialogDescription className="break-words [overflow-wrap:anywhere]">
            {shown
              ? t("sessions.removeNamed", {
                  title: shown.title || t("sessions.untitled"),
                  agent: agentLabel(shown.agent, t),
                })
              : ""}
          </DialogDescription>
        </DialogHeader>
        {shown && isActiveThreadState(shown.state) && (
          <p data-slot="remove-running" className="text-sm text-foreground">
            {t("sessions.removeRunning")}
          </p>
        )}
        {subs > 0 && (
          <p data-slot="remove-subs" className="text-sm text-foreground">
            {t("sessions.sub.removed", { count: subs })}
          </p>
        )}
        {copy && (
          <p
            data-slot="remove-worktree-stays"
            className="text-sm break-words text-foreground [overflow-wrap:anywhere]"
          >
            {t("sessions.worktree.removeThreadStays", {
              path: worktreeFolderText(copy.path, homeDir),
              branch: copy.branch,
            })}
          </p>
        )}
        {error && (
          <p
            role="status"
            aria-live="polite"
            data-slot="remove-dialog-error"
            className="break-words text-xs text-crit"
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
            disabled={busy}
            onClick={() => void confirm()}
          >
            {t("sessions.remove")}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
