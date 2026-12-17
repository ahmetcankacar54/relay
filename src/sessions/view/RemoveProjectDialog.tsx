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

/** Asks before a project leaves the list (its threads go with it). */
export function RemoveProjectDialog({
  removingProject,
  busy,
  t,
  onClose,
  confirmRemoveProject,
}: {
  removingProject: Project | undefined;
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
