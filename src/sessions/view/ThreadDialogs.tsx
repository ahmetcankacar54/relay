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
