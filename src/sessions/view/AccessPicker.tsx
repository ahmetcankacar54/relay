import { useEffect, useId, useRef, useState } from "react";
import {
  Ban,
  ChevronDown,
  Eye,
  FilePenLine,
  Hand,
  ShieldAlert,
  Zap,
  type LucideIcon,
} from "lucide-react";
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
import { useComposerMenu } from "./ComposerMenus";
import { MenuOption, menuTitle, useMenuRows } from "./MenuParts";
import { PickerSurface, pickerChipClass } from "./PickerSurface";
import { useClickGuard } from "./useClickGuard";
import { useReturnFocus } from "./useReturnFocus";

const ACCESS_ICONS: Record<AccessMode, LucideIcon> = {
  read: Eye,
  ask: Hand,
  edit: FilePenLine,
  auto: Zap,
  refuse: Ban,
  full: ShieldAlert,
};

export interface AccessPickerContentProps {
  agent: Agent;
  offers: readonly AccessOffer[];
  value: AccessMode;
  isNarrow?: boolean;
  onChoose: (mode: AccessMode) => void;
}

/**
 * The modes the agent offers, a line each, and under them what the one in view lets this agent do
 * and who holds it to that (the pointer's or the keys', else the one chosen).
 */
export function AccessPickerContent({
  agent,
  offers: given,
  value,
  isNarrow = false,
  onChoose,
}: AccessPickerContentProps) {
  const { t } = useI18n();
  const noteId = useId();
  // Full access stands apart, last.
  const offers = [
    ...given.filter((offer) => offer.mode !== "full"),
    ...given.filter((offer) => offer.mode === "full"),
  ];
  const keys = useMenuRows(offers.length);
  const [inView, setInView] = useState<AccessMode>();
  const chosen = Math.max(
    0,
    offers.findIndex((offer) => offer.mode === value),
  );
  const shown = offers.find((offer) => offer.mode === inView) ?? offers[chosen];

  const focusRef = useRef(keys.focus);
  focusRef.current = keys.focus;
  useEffect(() => focusRef.current(chosen), [chosen]);

  return (
    <div data-slot="access-picker-content">
      <div
        role="listbox"
        aria-label={t("sessions.access")}
        onMouseLeave={() => setInView(undefined)}
        className="p-1"
      >
        {offers.map((offer, index) => {
          const Icon = ACCESS_ICONS[offer.mode];
          const full = offer.mode === "full";
          return (
            <MenuOption
              key={offer.mode}
              ref={keys.ref(index)}
              // It asks once more before it is chosen.
              label={`${accessModeLabel(offer.mode, t)}${full ? "…" : ""}`}
              icon={
                <Icon
                  aria-hidden="true"
                  className={cn(
                    "size-3.5 shrink-0",
                    full ? "text-warn-foreground" : "text-muted-foreground",
                  )}
                />
              }
              selected={offer.mode === value}
              roomy={isNarrow}
              className={cn(
                full &&
                  "relative mt-2 before:absolute before:-inset-x-1 before:-top-1 before:border-t before:border-border",
              )}
              tabIndex={index === chosen ? 0 : -1}
              aria-describedby={shown === offer ? noteId : undefined}
              title={accessOfferNote(agent, offer, t)}
              data-slot="access-option"
              data-access-mode={offer.mode}
              data-enforcer={offer.by}
              onClick={() => onChoose(offer.mode)}
              onFocus={() => setInView(offer.mode)}
              onMouseEnter={() => setInView(offer.mode)}
              onKeyDown={(event) => keys.onKeyDown(event, index)}
            />
          );
        })}
      </div>
      {shown && (
        <p
          id={noteId}
          data-slot="access-note"
          // As tall as the longest of them, so the lines above do not move.
          className="min-h-15 border-t border-border px-3 py-1.5 text-2xs text-muted-foreground"
        >
          {accessOfferNote(agent, shown, t)}
        </p>
      )}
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
  /** The agent works: a choice counts from the next message, and the menu says so. */
  running?: boolean;
  onSelect: (mode: AccessMode) => void;
}

export function AccessPicker({
  agent,
  offers,
  value,
  returnMode,
  isNarrow,
  disabled = false,
  running = false,
  onSelect,
}: AccessPickerProps) {
  const { t } = useI18n();
  const menu = useComposerMenu(["access"], !disabled && offers.length > 0);
  const [confirmOpen, setConfirmOpen] = useState(false);
  const openingConfirmRef = useRef(false);

  if (offers.length === 0) return null;

  const isFull = value === "full";
  const label = accessModeLabel(value, t);
  const Icon = ACCESS_ICONS[value];

  const trigger = (
    <button
      type="button"
      disabled={disabled}
      data-slot="access-chip"
      data-access-mode={value}
      aria-label={`${t("sessions.access")}: ${label}`}
      title={menuTitle(t("sessions.access"), menu.keysText)}
      className={cn(
        pickerChipClass,
        isFull &&
          "border-warn/40 bg-warn/10 text-warn-foreground hover:bg-warn/15 aria-expanded:bg-warn/15",
      )}
    >
      <Icon
        aria-hidden="true"
        className={cn(
          "size-3.5 shrink-0",
          // A row too narrow for every chip keeps the word; full access keeps its shield too.
          !isFull && "text-muted-foreground group-data-[compact]/chips:hidden",
        )}
      />
      <span className="truncate">{label}</span>
      <ChevronDown
        aria-hidden="true"
        className="size-3 shrink-0 text-muted-foreground group-data-[compact]/chips:hidden"
      />
    </button>
  );

  return (
    <>
      <PickerSurface
        open={menu.open !== undefined}
        onOpenChange={menu.setOpen}
        onCloseAutoFocus={(event) => {
          if (openingConfirmRef.current) {
            event.preventDefault();
            openingConfirmRef.current = false;
          } else menu.returnFocus?.(event);
        }}
        isNarrow={isNarrow}
        title={t("sessions.access")}
        appliesNote={t("sessions.appliesNextMessage")}
        noteShown={running}
        slot="access-picker"
        trigger={trigger}
        popoverClassName="w-[272px]"
      >
        <AccessPickerContent
          agent={agent}
          offers={offers}
          value={value}
          isNarrow={isNarrow}
          onChoose={(mode) => {
            if (mode === "full") {
              openingConfirmRef.current = true;
              menu.setOpen(false);
              setConfirmOpen(true);
            } else {
              menu.setOpen(false);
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
