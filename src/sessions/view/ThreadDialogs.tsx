import type { FormEvent } from "react";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { useI18n } from "@/data/i18n";

export interface OpenLinkDialogProps {
  pendingLink: string | null;
  onClose: () => void;
  onConfirm: (url: string) => void;
}

export function OpenLinkDialog({
  pendingLink,
  onClose,
  onConfirm,
}: OpenLinkDialogProps) {
  const { t } = useI18n();
  return (
    <Dialog
      open={pendingLink !== null}
      onOpenChange={(open) => {
        if (!open) onClose();
      }}
    >
      <DialogContent>
        <DialogHeader>
          <DialogTitle>{t("sessions.openLinkTitle")}</DialogTitle>
          <DialogDescription className="sr-only">
            {pendingLink ?? ""}
          </DialogDescription>
        </DialogHeader>
        {pendingLink && (
          <p
            data-slot="open-link-url"
            className="break-all rounded-sm border border-border bg-muted px-3 py-2 font-mono text-xs text-foreground"
          >
            {pendingLink}
          </p>
        )}
        <DialogFooter>
          <Button type="button" variant="outline" onClick={onClose}>
            {t("sessions.cancel")}
          </Button>
          <Button
            type="button"
            variant="default"
            onClick={() => {
              if (pendingLink) {
                onConfirm(pendingLink);
              }
              onClose();
            }}
          >
            {t("sessions.open")}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

export interface ThreadDialogsProps {
  renameOpen: boolean;
  onRenameOpenChange: (open: boolean) => void;
  renameValue: string;
  onRenameValueChange: (value: string) => void;
  onRenameSubmit: (event: FormEvent) => void;
  removeOpen: boolean;
  onRemoveOpenChange: (open: boolean) => void;
  onConfirmRemove: () => void;
  dialogBusy: boolean;
}

export function ThreadDialogs({
  renameOpen,
  onRenameOpenChange,
  renameValue,
  onRenameValueChange,
  onRenameSubmit,
  removeOpen,
  onRemoveOpenChange,
  onConfirmRemove,
  dialogBusy,
}: ThreadDialogsProps) {
  const { t } = useI18n();
  return (
    <>
      <Dialog open={renameOpen} onOpenChange={onRenameOpenChange}>
        <DialogContent>
          <form onSubmit={onRenameSubmit}>
            <DialogHeader>
              <DialogTitle>{t("sessions.renameTitle")}</DialogTitle>
            </DialogHeader>
            <div className="py-3">
              <label htmlFor="sessions-rename-input" className="sr-only">
                {t("sessions.sessionTitle")}
              </label>
              <Input
                id="sessions-rename-input"
                value={renameValue}
                onChange={(event) => onRenameValueChange(event.target.value)}
                disabled={dialogBusy}
                autoFocus
              />
            </div>
            <DialogFooter>
              <Button
                type="button"
                variant="outline"
                disabled={dialogBusy}
                onClick={() => onRenameOpenChange(false)}
              >
                {t("sessions.cancel")}
              </Button>
              <Button
                type="submit"
                variant="default"
                disabled={dialogBusy || !renameValue.trim()}
              >
                {t("sessions.save")}
              </Button>
            </DialogFooter>
          </form>
        </DialogContent>
      </Dialog>

      <Dialog open={removeOpen} onOpenChange={onRemoveOpenChange}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>{t("sessions.removeTitle")}</DialogTitle>
            <DialogDescription>{t("sessions.removeConfirm")}</DialogDescription>
          </DialogHeader>
          <DialogFooter>
            <Button
              type="button"
              variant="outline"
              disabled={dialogBusy}
              onClick={() => onRemoveOpenChange(false)}
            >
              {t("sessions.cancel")}
            </Button>
            <Button
              type="button"
              variant="destructive"
              disabled={dialogBusy}
              onClick={onConfirmRemove}
            >
              {t("sessions.remove")}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </>
  );
}
