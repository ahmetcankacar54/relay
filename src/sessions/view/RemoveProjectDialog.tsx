import type { Project } from "../../../shared/sessions";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import type { T } from "@/data/i18n";
import { useReturnFocus } from "./useReturnFocus";

/** Asks before a project leaves the list (its threads go with it; their working copies stay). */
export function RemoveProjectDialog({
  removingProject,
  busy,
  t,
  onClose,
  confirmRemoveProject,
  hasWorktrees = false,
}: {
  removingProject: Project | undefined;
  /** One of its sessions has a working copy that was not deleted. */
  hasWorktrees?: boolean;
  busy: boolean;
  t: T;
  onClose: () => void;
  confirmRemoveProject: () => Promise<void>;
}) {
  const focus = useReturnFocus();
  return (
    <Dialog
      open={Boolean(removingProject)}
      onOpenChange={(open) => {
        if (!open) onClose();
      }}
    >
      <DialogContent onCloseAutoFocus={focus.restore}>
        <DialogHeader>
          <DialogTitle>{t("sessions.removeProject")}</DialogTitle>
          <DialogDescription>
            {removingProject
              ? t("sessions.removeProjectConfirm", {
                  project: removingProject.name,
                })
              : ""}
          </DialogDescription>
        </DialogHeader>
        {hasWorktrees && (
          <p
            data-slot="remove-project-worktrees"
            className="text-sm text-foreground"
          >
            {t("sessions.worktree.removeProjectStays")}
          </p>
        )}
        <DialogFooter>
          <Button
            type="button"
            variant="outline"
            disabled={busy}
            onClick={() => onClose()}
          >
            {t("sessions.cancel")}
          </Button>
          <Button
            type="button"
            variant="destructive"
            disabled={busy}
            onClick={() => void confirmRemoveProject()}
          >
            {t("sessions.remove")}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
