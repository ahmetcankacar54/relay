import { useEffect, useRef, useState, type KeyboardEvent } from "react";
import { Check, ChevronDown, ShieldAlert } from "lucide-react";
import type { AccessMode, AccessOffer, Agent } from "../../../shared/sessions";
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
import { cn } from "@/lib/utils";
import { accessModeLabel, accessOfferNote } from "./labels";
import { PickerSurface, pickerChipClass } from "./PickerSurface";
import { useClickGuard } from "./useClickGuard";
import { useReturnFocus } from "./useReturnFocus";

export interface AccessPickerContentProps {
  agent: Agent;
  offers: readonly AccessOffer[];
  value: AccessMode;
  onChoose: (mode: AccessMode) => void;
}

export function AccessPickerContent({
  agent,
  offers,
  value,
  onChoose,
}: AccessPickerContentProps) {
  const { t } = useI18n();
  const rowRefs = useRef<Array<HTMLButtonElement | null>>([]);

  useEffect(() => {
    const selectedIdx = offers.findIndex((offer) => offer.mode === value);
    rowRefs.current[selectedIdx >= 0 ? selectedIdx : 0]?.focus();
  }, [offers, value]);

  function handleKeyDown(
    event: KeyboardEvent<HTMLButtonElement>,
    index: number,
  ) {
    if (offers.length === 0) return;
    if (event.key === "ArrowDown") {
      event.preventDefault();
      rowRefs.current[Math.min(offers.length - 1, index + 1)]?.focus();
    } else if (event.key === "ArrowUp") {
      event.preventDefault();
      rowRefs.current[Math.max(0, index - 1)]?.focus();
    } else if (event.key === "Home") {
      event.preventDefault();
      rowRefs.current[0]?.focus();
    } else if (event.key === "End") {
      event.preventDefault();
      rowRefs.current[offers.length - 1]?.focus();
    }
  }

  return (
    <div
      role="listbox"
      aria-label={t("sessions.access")}
      data-slot="access-picker-content"
      className="flex flex-col gap-0.5 p-1.5"
    >
      {offers.map((offer, index) => {
        const selected = offer.mode === value;
        return (
          <button
            key={offer.mode}
            ref={(el) => {
              rowRefs.current[index] = el;
            }}
            type="button"
            role="option"
            aria-selected={selected}
            data-slot="access-option"
            data-access-mode={offer.mode}
            data-enforcer={offer.by}
            onClick={() => onChoose(offer.mode)}
            onKeyDown={(event) => handleKeyDown(event, index)}
            className={cn(
              "flex w-full items-start justify-between gap-2 rounded-sm px-2.5 py-2 text-left transition-colors outline-none hover:bg-accent focus-visible:bg-accent focus-visible:ring-[3px] focus-visible:ring-ring/50",
              selected && "bg-accent/70",
            )}
          >
            <div className="min-w-0 flex-1">
              <div className="text-xs font-medium text-foreground">
                {accessModeLabel(offer.mode, t)}
              </div>
              <p className="mt-0.5 text-2xs text-muted-foreground">
                {accessOfferNote(agent, offer, t)}
              </p>
            </div>
            <span className="mt-0.5 flex size-4 shrink-0 items-center justify-center">
              {selected && (
                <Check
                  aria-hidden="true"
                  className="size-3.5 text-foreground"
                />
              )}
            </span>
          </button>
        );
      })}
    </div>
  );
}

export interface FullAccessDialogProps {
  open: boolean;
  returnMode: AccessMode;
  /** The start of a waiting message that will run once confirmed (shown as text). */
  quote?: string;
  /**
   * The waiting message changed since the confirm first showed one: it says so, and `quote` is
   * the one that waits now. Confirm then takes no click for a moment, so one aimed at the earlier
   * message never confirms this one.
   */
  changed?: boolean;
  /** The id of the message `quote` is from (when `changed`, the moment counts from its showing). */
  messageId?: string;
  /** Confirmed, the answer still to come: Confirm takes no click. */
  busy?: boolean;
  onCancel: () => void;
  onConfirm: () => void;
  /** Where the focus goes back when the control that opened it is gone (Continue, once it ran). */
  returnFocusTo?: () => HTMLElement | null;
}

export function FullAccessDialog({
  open,
  returnMode,
  quote,
  changed = false,
  messageId,
  busy = false,
  onCancel,
  onConfirm,
  returnFocusTo,
}: FullAccessDialogProps) {
  const { t } = useI18n();
  const cancelRef = useRef<HTMLButtonElement | null>(null);
  const focus = useReturnFocus(returnFocusTo);
  const guarded = open && changed;
  const guard = useClickGuard(messageId ?? "", guarded);

  // Another message in place of the one shown: the focus goes to Cancel, as when it opened.
  useEffect(() => {
    if (guarded) cancelRef.current?.focus();
  }, [guarded, messageId]);

  function confirm() {
    if (busy || (guarded && !guard.canClick())) return;
    onConfirm();
  }

  return (
    <Dialog
      open={open}
      onOpenChange={(next) => {
        if (!next) onCancel();
      }}
    >
      <DialogContent
        data-slot="full-access-dialog"
        onOpenAutoFocus={(event) => {
          event.preventDefault();
          cancelRef.current?.focus();
        }}
        onCloseAutoFocus={focus.restore}
      >
        <DialogHeader>
          <DialogTitle>{t("sessions.fullAccessConfirmTitle")}</DialogTitle>
          <DialogDescription>
            {t("sessions.fullAccessConfirmBody", {
              mode: accessModeLabel(returnMode, t),
            })}
          </DialogDescription>
        </DialogHeader>
        {changed && (
          <p
            role="status"
            data-slot="full-access-changed"
            className="rounded-sm border border-warn/35 bg-warn/8 px-3 py-2 text-xs text-warn-foreground"
          >
            {t("sessions.fullAccessChanged")}
          </p>
        )}
        {quote !== undefined && (
          <div data-slot="full-access-quote" className="flex flex-col gap-1">
            <span className="text-2xs font-medium text-muted-foreground">
              {t("sessions.fullAccessWaitingMessage")}
            </span>
            <p className="rounded-sm border border-border bg-muted px-3 py-2 text-xs whitespace-pre-wrap break-words text-foreground">
              {quote}
            </p>
          </div>
        )}
        <DialogFooter>
          <Button
            ref={cancelRef}
            type="button"
            variant="outline"
            autoFocus
            data-slot="full-access-cancel"
            onClick={onCancel}
          >
            {t("sessions.cancel")}
          </Button>
          <Button
            type="button"
            variant="destructive"
            data-slot="full-access-confirm"
            disabled={busy}
            data-armed={guarded ? (guard.armed ? "true" : "false") : undefined}
            onClick={confirm}
          >
            {t("sessions.useFullAccess")}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

export interface AccessPickerProps {
  agent: Agent;
  offers: readonly AccessOffer[];
  value: AccessMode;
  returnMode: AccessMode;
  isNarrow: boolean;
  disabled?: boolean;
  onSelect: (mode: AccessMode) => void;
}

export function AccessPicker({
  agent,
  offers,
  value,
  returnMode,
  isNarrow,
  disabled = false,
  onSelect,
}: AccessPickerProps) {
  const { t } = useI18n();
  const [open, setOpen] = useState(false);
  const [confirmOpen, setConfirmOpen] = useState(false);
  const openingConfirmRef = useRef(false);

  if (offers.length === 0) return null;

  const isFull = value === "full";
  const label = accessModeLabel(value, t);

  const trigger = (
    <button
      type="button"
      disabled={disabled}
      data-slot="access-chip"
      data-access-mode={value}
      aria-label={`${t("sessions.access")}: ${label}`}
      className={cn(
        pickerChipClass,
        isFull &&
          "border-warn/40 bg-warn/10 text-warn-foreground hover:bg-warn/15",
      )}
    >
      {isFull && (
        <ShieldAlert aria-hidden="true" className="size-3.5 shrink-0" />
      )}
      <span className="truncate">{label}</span>
      <ChevronDown
        aria-hidden="true"
        className="size-3 shrink-0 text-muted-foreground"
      />
    </button>
  );

  return (
    <>
      <PickerSurface
        open={open}
        onOpenChange={setOpen}
        onCloseAutoFocus={(event) => {
          if (openingConfirmRef.current) {
            event.preventDefault();
            openingConfirmRef.current = false;
          }
        }}
        isNarrow={isNarrow}
        title={t("sessions.access")}
        appliesNote={t("sessions.appliesNextMessage")}
        slot="access-picker"
        trigger={trigger}
        popoverClassName="w-80 max-w-[calc(100vw-2rem)]"
      >
        <AccessPickerContent
          agent={agent}
          offers={offers}
          value={value}
          onChoose={(mode) => {
            if (mode === "full") {
              openingConfirmRef.current = true;
              setOpen(false);
              setConfirmOpen(true);
            } else {
              setOpen(false);
              onSelect(mode);
            }
          }}
        />
      </PickerSurface>

      <FullAccessDialog
        open={confirmOpen}
        returnMode={returnMode}
        onCancel={() => setConfirmOpen(false)}
        onConfirm={() => {
          setConfirmOpen(false);
          onSelect("full");
        }}
      />
    </>
  );
}
