import { limitOriginText } from "@/components/LimitLine";
import { Private } from "@/components/Private";
import { useI18n } from "@/data/i18n";
import {
  usageRowLabel,
  usageWindowRows,
  windowElapsed,
  type UsageWindowRow,
} from "@/data/selectors";
import { formatPercent, meterFill, meterTone } from "@/lib/meter";
import { countdown } from "@/lib/time";
import { cn } from "@/lib/utils";
import { limitOrigin, usedAt } from "../../shared/quota-windows";
import type { Account, AccountUsage } from "../../shared/types";
import {
  accountPlan,
  groupName,
  providerLabel,
} from "../pages/accounts/accountLabels";
import type { ReactNode } from "react";

/** Whether an account has limits to list: without one it opens no details. */
export const hasLimits = (usage: AccountUsage | undefined) =>
  usageWindowRows(usage).length > 0;

/** One limit: its name, its reset and its share over a bar, with a tick for how much of the window has passed. */
function Limit({ row, now }: { row: UsageWindowRow; now: number }) {
  const { t, language } = useI18n();
  const used = Math.min(100, Math.max(0, usedAt(row, now)));
  const tone = meterTone(used);
  const elapsed = used < 100 ? windowElapsed(row, now) : undefined;
  return (
    <div
      data-slot="limit-detail"
      className="grid grid-cols-[minmax(0,1fr)_auto_auto] items-baseline gap-x-3 gap-y-1.5"
    >
      <span className="truncate">
        {row.key === "five_hour"
          ? t("common.n5Hours")
          : row.key === "seven_day"
            ? t("common.week")
            : usageRowLabel(row, t)}
      </span>
      <span className="text-muted-foreground tabular-nums">
        {countdown(row.resetsAt, now, t)}
      </span>
      <span
        className={cn(
          "min-w-9 text-end font-medium tabular-nums",
          tone === "warn" && "text-warn-foreground",
          tone === "crit" && "text-crit",
        )}
      >
        {used >= 100 ? t("common.full") : formatPercent(used, language)}
      </span>
      <span
        aria-hidden="true"
        className="relative col-span-full h-0.75 rounded-full bg-track"
      >
        <span
          className={cn(
            "absolute inset-y-0 left-0 rounded-full",
            meterFill(used),
          )}
          style={{ width: `${used}%` }}
        />
        {/* A fill past the tick is being spent faster than the window lasts. */}
        {elapsed !== undefined && (
          <span
            className="absolute -inset-y-0.75 w-px bg-muted-foreground"
            style={{ left: `${elapsed * 100}%` }}
          />
        )}
      </span>
    </div>
  );
}

/**
 * What a line leaves out of an account, for a rest of the pointer on it: its plan and work group,
 * its sign-in, every limit, and where the figures were read and when.
 */
export function AccountDetails({
  account,
  usage,
  now,
  children,
}: {
  account: Account;
  usage: AccountUsage | undefined;
  now: number;
  /** What a page adds: the gateway says what the account served. */
  children?: ReactNode;
}) {
  const { t, language } = useI18n();
  const identity = [
    account.desktop?.email ?? account.auth?.email,
    account.auth?.orgName,
  ]
    .filter(Boolean)
    .join(" · ");
  const rows = usageWindowRows(usage).slice(0, 8);
  // Limits read at different times (a gateway answer after a full reading) say so, one line each.
  const origins = [
    ...new Set(
      rows.flatMap(
        (row) =>
          limitOriginText(limitOrigin(row, usage, now), now, t, language) ?? [],
      ),
    ),
  ];
  return (
    <div data-slot="account-details" className="grid gap-3 text-xs">
      <div className="grid gap-0.5">
        <p className="flex min-w-0 items-baseline justify-between gap-3">
          <span className="truncate font-semibold">
            {accountPlan(account)?.label ?? providerLabel(account.provider)}
          </span>
          <span className="truncate text-muted-foreground">
            {groupName(account, t)}
          </span>
        </p>
        {/* Which sign-in it is: two accounts may have names alike. */}
        {identity && (
          <p className="wrap-break-word text-muted-foreground">
            <Private>{identity}</Private>
          </p>
        )}
      </div>
      {rows.map((row) => (
        <Limit key={row.key} row={row} now={now} />
      ))}
      {children}
      {origins.length > 0 && (
        <p className="grid text-2xs text-muted-foreground">
          {origins.map((origin) => (
            <span key={origin}>{origin}</span>
          ))}
        </p>
      )}
    </div>
  );
}
