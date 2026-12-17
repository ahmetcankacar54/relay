import { useEffect, useRef, useState, type KeyboardEvent } from "react";
import { Check, ChevronDown } from "lucide-react";
import type { AccountInfo, Limits } from "../../../shared/sessions";
import { AccountDot } from "@/components/AccountDot";
import { MiniMeter } from "@/components/LimitLine";
import { Button } from "@/components/ui/button";
import { Skeleton } from "@/components/ui/skeleton";
import { useI18n, type Locale, type T } from "@/data/i18n";
import { formatUsed } from "@/lib/meter";
import { cn } from "@/lib/utils";
import { entryForThread, windowOfKind, windowUsed } from "../lib/limits";
import { accountDotColor } from "../lib/pickers";
import { useSessions, type AccountsCacheEntry } from "../store";
import { PickerSurface, pickerChipClass } from "./PickerSurface";

const EMPTY_ACCOUNTS: readonly AccountInfo[] = [];
const EMPTY_LIMITS: readonly Limits[] = [];

/** An account's two meters, its five hours and its week, from its limits entry. */
function AccountMeters({
  entry,
  now,
  t,
  language,
}: {
  entry: Limits | undefined;
  now: number;
  t: T;
  language: Locale;
}) {
  const meters = (
    [
      ["five-hour", t("sessions.limits.fiveHour")],
      ["weekly", t("sessions.limits.week")],
    ] as const
  ).map(([kind, label]) => {
    const window = windowOfKind(entry, kind);
    const used = window ? windowUsed(window, now) : undefined;
    const text = t("sessions.limits.periodUsed", {
      period: label,
      used: formatUsed(used, language),
    });
    return { kind, used, text };
  });
  return (
    <span
      data-slot="account-row-meters"
      title={meters.map((m) => m.text).join("\n")}
      className={cn("grid w-16 shrink-0 gap-1", entry?.stale && "opacity-60")}
    >
      {meters.map((m) => (
        <MiniMeter key={m.kind} usedPercent={m.used} label={m.text} />
      ))}
    </span>
  );
}

export interface AccountPickerContentProps {
  entry: AccountsCacheEntry | undefined;
  selectedAccountId?: string;
  onSelect: (account: AccountInfo) => void;
  onRetry: () => void;
  onOpenAccounts?: () => void;
  /** The accounts' limits entries: each row's two meters; a signed-out account is disabled. */
  limits?: readonly Limits[];
  /** Unix ms, for a window whose renewal has passed; now by default. */
  now?: number;
}

export function AccountPickerContent({
  entry,
  selectedAccountId,
  onSelect,
  onRetry,
  onOpenAccounts,
  limits = EMPTY_LIMITS,
  now: givenNow,
}: AccountPickerContentProps) {
  const { t, language } = useI18n();
  const rowRefs = useRef<Array<HTMLButtonElement | null>>([]);
  const accounts = entry?.accounts ?? EMPTY_ACCOUNTS;
  const now = givenNow ?? Date.now();
  const entryOf = (account: AccountInfo) =>
    entryForThread(limits, { agent: "claude", accountId: account.id });
  const signedOut = accounts.map(
    (account) => entryOf(account)?.signedIn === false,
  );
  const signedOutKey = signedOut.join(",");

  useEffect(() => {
    if (entry?.status !== "ready" || accounts.length === 0) return;
    const out = signedOutKey.split(",");
    const idx = accounts.findIndex(
      (a, i) => a.id === selectedAccountId && out[i] !== "true",
    );
    const target = idx >= 0 ? idx : out.findIndex((value) => value !== "true");
    if (target >= 0) rowRefs.current[target]?.focus();
  }, [entry?.status, accounts, selectedAccountId, signedOutKey]);

  if (!entry || entry.status === "loading") {
    return (
      <div
        aria-busy="true"
        data-slot="account-picker-loading"
        className="flex flex-col gap-1.5 p-2"
      >
        {[0, 1].map((idx) => (
          <div key={idx} className="flex items-center gap-2 px-2 py-2">
            <Skeleton className="size-2.5 rounded-full" />
            <Skeleton className="h-3.5 w-28" />
          </div>
        ))}
      </div>
    );
  }

  if (entry.status === "error") {
    return (
      <div
        data-slot="account-picker-error"
        className="flex flex-col items-center gap-2 px-3 py-5 text-center"
      >
        <p className="text-xs text-muted-foreground">
          {t("sessions.accountsLoadFailed")}
        </p>
        <Button type="button" variant="outline" size="xs" onClick={onRetry}>
          {t("sessions.retry")}
        </Button>
      </div>
    );
  }

  if (accounts.length === 0) {
    return (
      <div
        data-slot="account-picker-empty"
        className="flex flex-col items-center gap-2 px-3 py-5 text-center"
      >
        <p className="text-xs text-muted-foreground">
          {t("sessions.noAccounts")}
        </p>
        {onOpenAccounts && (
          <Button
            type="button"
            variant="outline"
            size="xs"
            onClick={onOpenAccounts}
          >
            {t("sessions.openAccounts")}
          </Button>
        )}
      </div>
    );
  }

  // A signed-out account cannot be chosen: the keys pass over it.
  const enabled = accounts
    .map((_, index) => index)
    .filter((index) => !signedOut[index]);
  function handleKeyDown(
    event: KeyboardEvent<HTMLButtonElement>,
    index: number,
  ) {
    const at = enabled.indexOf(index);
    let next: number | undefined;
    if (event.key === "ArrowDown") {
      next = enabled[Math.min(enabled.length - 1, at + 1)];
    } else if (event.key === "ArrowUp") {
      next = enabled[Math.max(0, at - 1)];
    } else if (event.key === "Home") {
      next = enabled[0];
    } else if (event.key === "End") {
      next = enabled[enabled.length - 1];
    } else {
      return;
    }
    event.preventDefault();
    if (next !== undefined) rowRefs.current[next]?.focus();
  }

  const anySignedOut = signedOut.some(Boolean);
  return (
    <>
      <div
        role="listbox"
        aria-label={t("sessions.account")}
        data-slot="account-picker-content"
        className="flex flex-col gap-0.5 p-1.5"
      >
        {accounts.map((account, index) => {
          const selected = account.id === selectedAccountId;
          const out = signedOut[index];
          return (
            <button
              key={account.id}
              ref={(el) => {
                rowRefs.current[index] = el;
              }}
              type="button"
              role="option"
              aria-selected={selected}
              aria-disabled={out || undefined}
              disabled={out}
              data-slot="account-row"
              data-account-id={account.id}
              data-signed-out={out ? "" : undefined}
              title={account.name}
              onClick={() => {
                if (!out) onSelect(account);
              }}
              onKeyDown={(event) => handleKeyDown(event, index)}
              className={cn(
                "flex min-h-9 w-full items-center gap-2.5 rounded-sm px-2.5 py-1.5 text-left transition-colors outline-none hover:bg-accent focus-visible:bg-accent focus-visible:ring-[3px] focus-visible:ring-ring/50 disabled:cursor-not-allowed disabled:hover:bg-transparent",
                selected && "bg-accent/70",
              )}
            >
              <AccountDot
                color={accountDotColor(account.id, index)}
                size="md"
                className={cn(out && "opacity-60")}
              />
              <span
                className={cn(
                  "min-w-0 flex-1 truncate text-xs font-medium text-foreground",
                  out && "text-muted-foreground",
                )}
              >
                {account.name}
              </span>
              <span
                data-slot="account-row-meta"
                className="flex shrink-0 items-center gap-2"
              >
                {out ? (
                  <span
                    data-slot="account-row-signed-out"
                    className="text-2xs text-warn-foreground"
                  >
                    {t("sessions.limits.signInEnded")}
                  </span>
                ) : (
                  <AccountMeters
                    entry={entryOf(account)}
                    now={now}
                    t={t}
                    language={language}
                  />
                )}
              </span>
              <span className="flex size-4 shrink-0 items-center justify-center">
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
      {anySignedOut && (
        <div
          data-slot="account-picker-renew"
          className="flex justify-end border-t border-border px-3 py-2"
        >
          {onOpenAccounts ? (
            <Button
              type="button"
              variant="outline"
              size="xs"
              onClick={onOpenAccounts}
            >
              {t("sessions.limits.renewInAccounts")}
            </Button>
          ) : (
            <span
              data-slot="account-picker-renew-mac"
              className="text-2xs text-muted-foreground"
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
  isNarrow,
  disabled = false,
  onOpen,
  onRetry,
  onSelect,
  onOpenAccounts,
}: AccountPickerProps) {
  const { t } = useI18n();
  const [open, setOpen] = useState(false);
  const limits = useSessions((s) => s.limits);
  const accounts = entry?.accounts ?? [];
  const selectedIndex = accounts.findIndex((a) => a.id === selectedAccountId);
  const selectedAccount =
    selectedIndex >= 0 ? accounts[selectedIndex] : undefined;

  const label = selectedAccount
    ? selectedAccount.name
    : t("sessions.chooseAccount");

  const trigger = (
    <button
      type="button"
      disabled={disabled}
      data-slot="account-chip"
      data-account-selected={selectedAccount ? "true" : "false"}
      aria-label={`${t("sessions.account")}: ${label}`}
      className={cn(
        pickerChipClass,
        !selectedAccount && "border-input text-muted-foreground",
      )}
    >
      {selectedAccount && (
        <AccountDot
          color={accountDotColor(selectedAccount.id, selectedIndex)}
          size="sm"
        />
      )}
      <span className="truncate">{label}</span>
      <ChevronDown
        aria-hidden="true"
        className="size-3 shrink-0 text-muted-foreground"
      />
    </button>
  );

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
      trigger={trigger}
      popoverClassName="w-72 max-w-[calc(100vw-2rem)]"
    >
      <AccountPickerContent
        entry={entry}
        selectedAccountId={selectedAccountId}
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
        onSelect={(account) => {
          onSelect(account);
          setOpen(false);
        }}
      />
    </PickerSurface>
  );
}

/** Quiet, non-interactive account chip shown on an existing thread (whose account is fixed). */
export function AccountReadOnlyChip({
  accountId,
  accountName,
  accounts,
}: {
  accountId?: string;
  accountName?: string;
  accounts?: readonly AccountInfo[];
}) {
  const { t } = useI18n();
  const label = accountName ?? accountId;
  if (!label) return null;
  const idx =
    accountId && accounts
      ? accounts.findIndex((a) => a.id === accountId)
      : undefined;
  // It changes nothing, but Tab still reaches it: in a chips row too narrow for every chip, that
  // is how a keyboard brings it into view.
  return (
    <span
      data-slot="account-chip"
      data-readonly="true"
      tabIndex={0}
      title={`${t("sessions.account")}: ${label}`}
      className="inline-flex h-7 max-w-[200px] shrink-0 items-center gap-1.5 rounded-sm bg-secondary px-2 text-xs font-medium text-muted-foreground outline-none focus-visible:ring-[3px] focus-visible:ring-ring/50"
    >
      <span className="sr-only">{t("sessions.account")}: </span>
      <AccountDot
        color={accountDotColor(
          accountId,
          idx !== undefined && idx >= 0 ? idx : undefined,
        )}
        size="sm"
      />
      <span className="truncate">{label}</span>
    </span>
  );
}
