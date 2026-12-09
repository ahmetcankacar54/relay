import type { ApprovalChoice } from "../../../shared/sessions";
import {
  Dialog,
  DialogContent,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { useI18n } from "@/data/i18n";
import { engineText } from "../lib/engine-text";
import {
  ApprovalActions,
  ApprovalContent,
  ApprovalResult,
  hasApprovalContent,
  type ApprovalItem,
} from "./ApprovalParts";
import { useClickGuard } from "./useClickGuard";
import { useReturnFocus } from "./useReturnFocus";

export interface ApprovalDialogProps {
  item: ApprovalItem;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  locked: boolean;
  error?: string;
  onDecide: (itemId: string, choice: ApprovalChoice) => void;
  projectPath?: string;
  homeDir?: string;
}

/**
 * The same approval, larger: its whole content in one scroller and the same buttons under it.
 * Answering closes it; Esc closes it without answering.
 */
export function ApprovalDialog({
  item,
  open,
  onOpenChange,
  ...rest
}: ApprovalDialogProps) {
  const focus = useReturnFocus();
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent
        data-slot="approval-dialog"
        aria-describedby={undefined}
        onCloseAutoFocus={focus.restore}
        className="flex max-h-[80dvh] flex-col sm:max-w-[min(720px,calc(100%-2rem))]"
      >
        {/* Mounted only while open, so the click guard counts from opening. */}
        <ApprovalDialogBody
          item={item}
          onClose={() => onOpenChange(false)}
          {...rest}
        />
      </DialogContent>
    </Dialog>
  );
}

function ApprovalDialogBody({
  item,
  onClose,
  locked,
  error,
  onDecide,
  projectPath,
  homeDir,
}: Omit<ApprovalDialogProps, "open" | "onOpenChange"> & {
  onClose: () => void;
}) {
  const { t, language } = useI18n();
  const waiting = item.status === "in-progress";
  const guard = useClickGuard(item.id, waiting);

  function choose(choice: ApprovalChoice) {
    if (!waiting || locked || !guard.canClick()) return;
    onDecide(item.id, choice);
    onClose();
  }

  return (
    <>
      <DialogHeader className="pr-8">
        <DialogTitle className="flex min-w-0 flex-wrap items-baseline gap-x-2 gap-y-0.5 text-base">
          <span>{t("sessions.roleApproval")}</span>
          <span
            data-slot="approval-tool"
            className="min-w-0 break-words font-mono text-sm font-semibold text-foreground"
          >
            {item.tool}
          </span>
        </DialogTitle>
      </DialogHeader>
      {hasApprovalContent(item) && (
        <div
          data-slot="approval-dialog-scroller"
          role="region"
          aria-label={`${t("sessions.roleApproval")} ${item.tool}`}
          tabIndex={0}
          className="min-h-0 flex-1 space-y-2 overflow-auto rounded-sm outline-none focus-visible:ring-[3px] focus-visible:ring-ring/50"
        >
          <ApprovalContent
            item={item}
            projectPath={projectPath}
            homeDir={homeDir}
          />
        </div>
      )}
      {waiting ? (
        <ApprovalActions
          item={item}
          primaryAction={true}
          locked={locked}
          armed={guard.armed}
          onChoose={choose}
        />
      ) : (
        <ApprovalResult item={item} />
      )}
      {error && (
        <p
          role="status"
          data-slot="approval-error"
          className="text-2xs text-muted-foreground"
        >
          {engineText(error, t, language)}
        </p>
      )}
    </>
  );
}
