import { useEffect, useRef, useState, type KeyboardEvent } from "react";
import { Check, ChevronDown } from "lucide-react";
import type { AccountInfo } from "../../../shared/sessions";
import { AccountDot } from "@/components/AccountDot";
import { Button } from "@/components/ui/button";
import { Skeleton } from "@/components/ui/skeleton";
import { useI18n } from "@/data/i18n";
import { cn } from "@/lib/utils";
import { accountDotColor } from "../lib/pickers";
import type { AccountsCacheEntry } from "../store";
import { PickerSurface, pickerChipClass } from "./PickerSurface";

const EMPTY_ACCOUNTS: readonly AccountInfo[] = [];

export interface AccountPickerContentProps {
  entry: AccountsCacheEntry | undefined;
  selectedAccountId?: string;
  onSelect: (account: AccountInfo) => void;
  onRetry: () => void;
  onOpenAccounts?: () => void;
}

export function AccountPickerContent({
  entry,
  selectedAccountId,
  onSelect,
  onRetry,
  onOpenAccounts,
}: AccountPickerContentProps) {
  const { t } = useI18n();
  const rowRefs = useRef<Array<HTMLButtonElement | null>>([]);
  const accounts = entry?.accounts ?? EMPTY_ACCOUNTS;

  useEffect(() => {
    if (entry?.status !== "ready" || accounts.length === 0) return;
    const idx = accounts.findIndex((a) => a.id === selectedAccountId);
    rowRefs.current[idx >= 0 ? idx : 0]?.focus();
  }, [entry?.status, accounts, selectedAccountId]);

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

  function handleKeyDown(
    event: KeyboardEvent<HTMLButtonElement>,
    index: number,
  ) {
    if (event.key === "ArrowDown") {
      event.preventDefault();
      rowRefs.current[Math.min(accounts.length - 1, index + 1)]?.focus();
    } else if (event.key === "ArrowUp") {
      event.preventDefault();
      rowRefs.current[Math.max(0, index - 1)]?.focus();
    } else if (event.key === "Home") {
      event.preventDefault();
      rowRefs.current[0]?.focus();
    } else if (event.key === "End") {
      event.preventDefault();
      rowRefs.current[accounts.length - 1]?.focus();
    }
  }

  return (
    <div
      role="listbox"
      aria-label={t("sessions.account")}
      data-slot="account-picker-content"
      className="flex flex-col gap-0.5 p-1.5"
    >
      {accounts.map((account, index) => {
        const selected = account.id === selectedAccountId;
        return (
          <button
            key={account.id}
            ref={(el) => {
              rowRefs.current[index] = el;
            }}
            type="button"
            role="option"
            aria-selected={selected}
            data-slot="account-row"
            data-account-id={account.id}
            onClick={() => onSelect(account)}
            onKeyDown={(event) => handleKeyDown(event, index)}
            className={cn(
              "flex min-h-9 w-full items-center gap-2.5 rounded-sm px-2.5 py-1.5 text-left transition-colors outline-none hover:bg-accent focus-visible:bg-accent focus-visible:ring-[3px] focus-visible:ring-ring/50",
              selected && "bg-accent/70",
            )}
          >
            <AccountDot color={accountDotColor(account.id, index)} size="md" />
            <span className="min-w-0 flex-1 truncate text-xs font-medium text-foreground">
              {account.name}
            </span>
            {/* Reserved slot for 5-hour/weekly meters and sign-in state in a later package. */}
            <span
              data-slot="account-row-meta"
              className="flex shrink-0 items-center gap-2"
            />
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
        onOpenAccounts={onOpenAccounts}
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
  const label = accountName ?? accountId;
  if (!label) return null;
  const idx =
    accountId && accounts
      ? accounts.findIndex((a) => a.id === accountId)
      : undefined;
  return (
    <span
      data-slot="account-chip"
      data-readonly="true"
      className="inline-flex h-7 max-w-[200px] shrink-0 items-center gap-1.5 rounded-sm bg-secondary px-2 text-xs font-medium text-muted-foreground"
    >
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
