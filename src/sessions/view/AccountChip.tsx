// The account a session runs as, at the end of the composer's chips, with how full it is: the ring
// and the percent of its fullest window. In a new Claude session it opens the accounts to choose
// from (AccountPicker); in an open one, and for an agent that uses its CLI's own sign-in, the
// account's limits.

import {
  useEffect,
  useMemo,
  useState,
  type ComponentProps,
  type ReactNode,
} from "react";
import { ChevronDown } from "lucide-react";
import type { Limits, Thread } from "../../../shared/sessions";
import { UsageRing } from "@/components/UsageRing";
import { Button } from "@/components/ui/button";
import { useI18n } from "@/data/i18n";
import { meterTone } from "@/lib/meter";
import { cn } from "@/lib/utils";
import {
  entryForModel,
  entryForThread,
  poolUnknown,
  ringText,
  usedFigure,
  type LimitsSlot,
} from "../lib/limits";
import { useSessions, useSessionsStore } from "../store";
import { agentLabel } from "./labels";
import { LimitsBlock } from "./LimitsBlock";
import { PickerSurface, pickerChipClass } from "./PickerSurface";

/** While a menu with limits is open its renewal countdowns and ages move on this often. */
const OPEN_TICK_MS = 30_000;

/**
 * The time now for a menu with limits: it moves on only while the menu is open (a timer for
 * nothing on screen is a defect), and only then does the page ask the engine for fresh numbers.
 */
export function useLimitsNow(open: boolean): number {
  const store = useSessionsStore();
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    if (!open) return;
    store.setLimitsOpen(true);
    setNow(Date.now());
    const timer = setInterval(() => setNow(Date.now()), OPEN_TICK_MS);
    return () => {
      clearInterval(timer);
      store.setLimitsOpen(false);
    };
  }, [store, open]);
  return open ? now : Date.now();
}

/**
 * The chip: the account's ring, its name and its percent; without one, `placeholder`. It is where a
 * limit that fills up is said: the figure turns amber from 75 %, red from 90 %. `pinned`: beside
 * Send, where a composer that is not wide has room for the ring and the figure alone, and a phone's
 * for the ring until the figure warns.
 */
export function AccountChipButton({
  slot,
  placeholder,
  now,
  pinned = false,
  className,
  ...props
}: Omit<ComponentProps<"button">, "slot"> & {
  slot: LimitsSlot | undefined;
  placeholder?: ReactNode;
  now: number;
  pinned?: boolean;
}) {
  const { t, language } = useI18n();
  const ring = slot && ringText(slot, now, language, t);
  const name = slot && (slot.name ?? agentLabel(slot.agent, t));
  // Where the pool is not known the ring sums the account up, and no figure is given.
  const figure =
    ring?.used !== undefined && !poolUnknown(slot?.entry)
      ? usedFigure(ring.used, language, t)
      : undefined;
  const tone = meterTone(Math.min(100, ring?.used ?? 0));
  const wide = pinned && "@max-[640px]/composer:hidden";
  // An account nothing is known of has an empty ring: there its name stays.
  const named = ring?.used === undefined;
  return (
    <button
      type="button"
      // The menu's own attributes first: the chip keeps its name.
      {...props}
      data-slot="account-chip"
      data-reading={ring?.state}
      title={ring?.label}
      aria-label={
        name
          ? `${t("sessions.account")}: ${[name, figure].filter(Boolean).join(" ")}`
          : undefined
      }
      className={cn(
        pickerChipClass,
        pinned ? "max-w-[220px]" : "ms-auto",
        !slot && "border-input text-muted-foreground",
        className,
      )}
    >
      {slot && ring ? (
        <>
          <span aria-hidden="true" className="inline-flex shrink-0">
            <UsageRing
              outer={ring.used}
              size={14}
              state={ring.state}
              label=""
            />
          </span>
          <span
            data-slot="account-chip-name"
            className={cn("truncate", !named && wide)}
          >
            {name}
          </span>
          {figure && (
            <>
              {" "}
              <span
                data-slot="account-chip-used"
                className={cn(
                  "shrink-0 font-normal text-muted-foreground tabular-nums",
                  pinned && tone === "ok" && "@max-[400px]/composer:hidden",
                  tone === "warn" && "text-warn-foreground",
                  tone === "crit" && "text-crit",
                )}
              >
                {figure}
              </span>
            </>
          )}
        </>
      ) : (
        <span className="truncate">{placeholder}</span>
      )}
      <ChevronDown
        aria-hidden="true"
        className={cn(
          "size-3 shrink-0 text-muted-foreground group-data-[compact]/chips:hidden",
          wide,
        )}
      />
    </button>
  );
}

/**
 * The account an open session keeps, or the one an agent's CLI is signed in with: its limits, each
 * window with when it renews. Nothing is drawn for a CLI the engine knows no sign-in of.
 */
export function AccountUsageChip({
  thread,
  model,
  pinned,
  isNarrow,
}: {
  thread: Pick<Thread, "agent" | "accountId" | "accountName">;
  /** The model the next message goes to, when it is known: the chip leaves out the limits of other
   * models, which the menu lists. */
  model?: string;
  /** Beside Send, not among the chips that scroll. */
  pinned?: boolean;
  isNarrow: boolean;
}) {
  const { t } = useI18n();
  const store = useSessionsStore();
  const [open, setOpen] = useState(false);
  const entry = useSessions((s): Limits | undefined =>
    entryForThread(s.limits, thread),
  );
  const met = useMemo(() => entryForModel(entry, model), [entry, model]);
  const claude = thread.agent === "claude";
  const name = entry?.name ?? thread.accountName ?? thread.accountId;
  const known = Boolean(entry || name);
  const now = useLimitsNow(open && known);
  // A sign-in that goes away takes its open menu with it.
  useEffect(() => {
    if (!known) setOpen(false);
  }, [known]);
  if (!known) return null;
  const slot: LimitsSlot = { agent: thread.agent, name, entry };
  const chipSlot: LimitsSlot = { ...slot, entry: met };
  const toAccounts =
    store.client.openPage &&
    (() => {
      setOpen(false);
      store.client.openPage?.("hesaplar");
    });
  return (
    <PickerSurface
      open={open}
      onOpenChange={setOpen}
      isNarrow={isNarrow}
      title={t("sessions.limits.title")}
      appliesNote={t(
        claude
          ? "sessions.accountStaysWithSession"
          : "sessions.limits.cliSignedIn",
      )}
      noteShown={claude}
      slot="account-limits"
      align="end"
      popoverClassName="w-[288px]"
      trigger={
        <AccountChipButton
          slot={chipSlot}
          now={now}
          pinned={pinned}
          data-readonly="true"
        />
      }
    >
      <LimitsBlock slot={slot} now={now} onOpenAccounts={toAccounts} />
      {toAccounts && (
        <div className="border-t border-border p-1">
          <Button
            type="button"
            variant="ghost"
            size="sm"
            data-slot="account-limits-open"
            onClick={toAccounts}
            className="h-7 w-full justify-start px-2 font-normal text-muted-foreground"
          >
            {t("sessions.openAccounts")}
          </Button>
        </div>
      )}
    </PickerSurface>
  );
}
