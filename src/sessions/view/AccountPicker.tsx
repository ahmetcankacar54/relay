// The account a new Claude session runs as: a line for each, with how full its five hours and its
// week are.

import { useEffect, useRef, useState } from "react";
import type {
  AccountInfo,
  Limits,
  LimitWindow,
} from "../../../shared/sessions";
import { AccountDot } from "@/components/AccountDot";
import { Button } from "@/components/ui/button";
import { Skeleton } from "@/components/ui/skeleton";
import { useI18n } from "@/data/i18n";
import { meterTone } from "@/lib/meter";
import { cn } from "@/lib/utils";
import {
  entryForModel,
  entryForThread,
  usedFigure,
  windowOfKind,
  windowUsed,
  type LimitsSlot,
} from "../lib/limits";
import { accountDotColor } from "../lib/pickers";
import { useSessions, type AccountsCacheEntry } from "../store";
import { AccountChipButton, useLimitsNow } from "./AccountChip";
import { MenuHeading, MenuOption, useMenuRows } from "./MenuParts";
import { PickerSurface } from "./PickerSurface";

const EMPTY_ACCOUNTS: readonly AccountInfo[] = [];
const EMPTY_LIMITS: readonly Limits[] = [];
/** The two figures of a line, under their two headings. */
const FIGURE = "w-12 shrink-0 text-right tabular-nums";

/** How much of one window is used, in the meter's tone; a dash while nobody knows. */
function Figure({
  window,
  label,
  now,
}: {
  window: LimitWindow | undefined;
  label: string;
  now: number;
}) {
  const { t, language } = useI18n();
  const used = window ? windowUsed(window, now) : undefined;
  const tone = meterTone(used === undefined ? 0 : Math.min(100, used));
  return (
    <span
      className={cn(
        FIGURE,
        tone === "warn" && "text-warn-foreground",
        tone === "crit" && "text-crit",
      )}
    >
      <span className="sr-only">{label} </span>
      {used === undefined ? "—" : usedFigure(used, language, t)}
    </span>
  );
}

export interface AccountPickerContentProps {
  entry: AccountsCacheEntry | undefined;
  selectedAccountId?: string;
  isNarrow?: boolean;
  onSelect: (account: AccountInfo) => void;
  onRetry: () => void;
  onOpenAccounts?: () => void;
  /** The accounts' limits entries: each line's two figures; a signed-out account is disabled. */
  limits?: readonly Limits[];
  /** Unix ms, for a window whose renewal has passed; now by default. */
  now?: number;
}

export function AccountPickerContent({
  entry,
  selectedAccountId,
  isNarrow = false,
  onSelect,
  onRetry,
  onOpenAccounts,
  limits = EMPTY_LIMITS,
  now: givenNow,
}: AccountPickerContentProps) {
  const { t } = useI18n();
  const accounts = entry?.accounts ?? EMPTY_ACCOUNTS;
  const now = givenNow ?? Date.now();
  const entryOf = (account: AccountInfo) =>
    entryForThread(limits, { agent: "claude", accountId: account.id });
  const signedOut = accounts.map(
    (account) => entryOf(account)?.signedIn === false,
  );
  // A signed-out account cannot be chosen: the keys pass over it.
  const keys = useMenuRows(accounts.length, (index) => !signedOut[index]);
  const chosen = accounts.findIndex(
    (account, index) => account.id === selectedAccountId && !signedOut[index],
  );
  const start = chosen >= 0 ? chosen : signedOut.indexOf(false);
  const focusRef = useRef(keys.focus);
  focusRef.current = keys.focus;
  const ready = entry?.status === "ready";
  useEffect(() => {
    if (ready && start >= 0) focusRef.current(start);
  }, [ready, start]);

  if (!entry || entry.status === "loading") {
    return (
      <div
        aria-busy="true"
        data-slot="account-picker-loading"
        className="grid gap-3 px-3 py-3"
      >
        {["w-28", "w-24"].map((width) => (
          <Skeleton key={width} className={cn("h-3.5", width)} />
        ))}
      </div>
    );
  }

  if (entry.status === "error" || accounts.length === 0) {
    const failed = entry.status === "error";
    const action = failed ? onRetry : onOpenAccounts;
    return (
      <div
        data-slot={failed ? "account-picker-error" : "account-picker-empty"}
        className="grid justify-items-start gap-2 px-3 py-3"
      >
        <p className="text-2xs text-muted-foreground">
          {t(failed ? "sessions.accountsLoadFailed" : "sessions.noAccounts")}
        </p>
        {action && (
          <Button type="button" variant="outline" size="xs" onClick={action}>
            {t(failed ? "sessions.retry" : "sessions.openAccounts")}
          </Button>
        )}
      </div>
    );
  }

  const periods = [
    ["five-hour", t("sessions.limits.fiveHour")],
    ["weekly", t("sessions.limits.week")],
  ] as const;
  const anySignedOut = signedOut.includes(true);
  return (
    <>
      <MenuHeading className="gap-2 px-3 pt-1">
        <span className="min-w-0 flex-1 truncate">{t("sessions.account")}</span>
        {periods.map(([kind, label]) => (
          <span key={kind} className={cn(FIGURE, "truncate")}>
            {label}
          </span>
        ))}
        {/* Where the check of the chosen one stands. */}
        <span className="w-3.5 shrink-0" />
      </MenuHeading>
      <div
        role="listbox"
        aria-label={t("sessions.account")}
        data-slot="account-picker-content"
        className="p-1 pt-0"
      >
        {accounts.map((account, index) => {
          const selected = account.id === selectedAccountId;
          const out = signedOut[index];
          const limitsEntry = entryOf(account);
          return (
            <MenuOption
              key={account.id}
              ref={keys.ref(index)}
              label={account.name}
              title={account.name}
              selected={selected}
              roomy={isNarrow}
              disabled={out}
              aria-disabled={out || undefined}
              tabIndex={index === start ? 0 : -1}
              data-slot="account-row"
              data-account-id={account.id}
              data-signed-out={out ? "" : undefined}
              onClick={() => {
                if (!out) onSelect(account);
              }}
              onKeyDown={(event) => keys.onKeyDown(event, index)}
              icon={
                <AccountDot
                  color={accountDotColor(account.id, index)}
                  size="sm"
                  className={cn(out && "opacity-60")}
                />
              }
              mark={
                <>
                  {out ? (
                    <span
                      data-slot="account-row-signed-out"
                      className="text-warn-foreground"
                    >
                      {t("sessions.limits.signInEnded")}
                    </span>
                  ) : (
                    <span
                      data-slot="account-row-figures"
                      className={cn(
                        "flex gap-2",
                        limitsEntry?.stale && "opacity-60",
                      )}
                    >
                      {periods.map(([kind, label]) => (
                        <Figure
                          key={kind}
                          window={windowOfKind(limitsEntry, kind)}
                          label={label}
                          now={now}
                        />
                      ))}
                    </span>
                  )}
                  {!selected && <span className="w-3.5" />}
                </>
              }
            />
          );
        })}
      </div>
      {(onOpenAccounts || anySignedOut) && (
        <div className="border-t border-border p-1">
          {onOpenAccounts ? (
            <Button
              type="button"
              variant="ghost"
              size="sm"
              data-slot="account-picker-renew"
              onClick={onOpenAccounts}
              className={cn(
                "w-full justify-start px-2 font-normal text-muted-foreground",
                isNarrow ? "min-h-11" : "h-7",
              )}
            >
              {t(
                anySignedOut
                  ? "sessions.limits.renewInAccounts"
                  : "sessions.openAccounts",
              )}
            </Button>
          ) : (
            <span
              data-slot="account-picker-renew-mac"
              className="block px-2 py-1 text-2xs text-muted-foreground"
            >
              {t("sessions.limits.renewOnMac")}
            </span>
          )}
        </div>
      )}
    </>
  );
}

export interface AccountPickerProps {
  entry: AccountsCacheEntry | undefined;
  selectedAccountId?: string;
  /** The model chosen for the session: the chip leaves out the limits of other models. */
  model?: string;
  isNarrow: boolean;
  disabled?: boolean;
  onOpen?: () => void;
  onRetry: () => void;
  onSelect: (account: AccountInfo) => void;
  onOpenAccounts?: () => void;
}

export function AccountPicker({
  entry,
  selectedAccountId,
  model,
  isNarrow,
  disabled = false,
  onOpen,
  onRetry,
  onSelect,
  onOpenAccounts,
}: AccountPickerProps) {
  const { t } = useI18n();
  const [open, setOpen] = useState(false);
  const now = useLimitsNow(open);
  const limits = useSessions((s) => s.limits);
  const selected = entry?.accounts.find((a) => a.id === selectedAccountId);
  const slot: LimitsSlot | undefined = selected && {
    agent: "claude",
    name: selected.name,
    entry: entryForModel(
      entryForThread(limits, { agent: "claude", accountId: selected.id }),
      model,
    ),
  };

  return (
    <PickerSurface
      open={open}
      onOpenChange={(next) => {
        setOpen(next);
        if (next) onOpen?.();
      }}
      isNarrow={isNarrow}
      title={t("sessions.account")}
      appliesNote={t("sessions.accountStaysWithSession")}
      slot="account-picker"
      align="end"
      trigger={
        <AccountChipButton
          slot={slot}
          placeholder={t("sessions.chooseAccount")}
          now={now}
          disabled={disabled}
          data-account-selected={selected ? "true" : "false"}
        />
      }
      popoverClassName="w-[312px]"
    >
      <AccountPickerContent
        entry={entry}
        selectedAccountId={selectedAccountId}
        isNarrow={isNarrow}
        onRetry={onRetry}
        onOpenAccounts={
          onOpenAccounts
            ? () => {
                setOpen(false);
                onOpenAccounts();
              }
            : undefined
        }
        limits={limits}
        now={now}
        onSelect={(account) => {
          onSelect(account);
          setOpen(false);
        }}
      />
    </PickerSurface>
  );
}
