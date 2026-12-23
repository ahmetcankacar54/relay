import type { AccountUsage } from "../../shared/types";
import type { Locale } from "../../shared/i18n/locales";
import type { T } from "@/data/i18n";
import {
  usageRowLabel,
  usageWindowRows,
  type WindowPeriod,
} from "@/data/selectors";
import {
  limitHeadline,
  modelOnlyUsage,
  poolHeadlines,
  usedAt,
  type LimitHeadline,
} from "../../shared/quota-windows";
import { clockLocative } from "../../shared/tr-dative";
import { countdown, formatClock } from "./time";

/** A limit of a single model is named beside an account from here on: below it, it stops nothing soon. */
export const MODEL_LIMIT_SHOWN = 75;

/** A limit as a list or the Overview shows it. `name` is a model's or a pool's; the account's own have none. */
export interface ShownLimit extends Omit<LimitHeadline, "model" | "label"> {
  name?: string;
  period?: WindowPeriod;
}

/**
 * What is said of an account's limits at rest. A list shows the first alone; the Overview shows all
 * three for an account in use. The rest is in the account's details and on its page.
 */
export interface AccountLimitView {
  /** `limitHeadline`: the used-up limit that opens last, else the fullest. */
  shown?: ShownLimit;
  /** The account's other window; for an Antigravity account its other pool. */
  other?: ShownLimit;
  /** The fullest limit of one model (Fable's week), from `MODEL_LIMIT_SHOWN` on: it stops that model only. */
  model?: ShownLimit;
}

export function accountLimits(
  usage: AccountUsage | undefined,
  now: number,
): AccountLimitView {
  const head = limitHeadline(usage, now);
  if (!usage || !head) return {};
  // `usageWindowRows` knows a pool's length from its key too, which the headline does not say.
  const rows = usageWindowRows(usage).map((row): ShownLimit => ({
    key: row.key,
    ...(row.model && row.name ? { name: row.name } : {}),
    usedPercent: usedAt(row, now),
    ...(row.resetsAt ? { resetsAt: row.resetsAt } : {}),
    ...(row.period ? { period: row.period } : {}),
    ...(row.source ? { source: row.source } : {}),
    ...(row.readAt ? { readAt: row.readAt } : {}),
  }));
  const at = (key: string | undefined) => rows.find((row) => row.key === key);
  const shown = at(head.key);
  if (modelOnlyUsage(usage)) {
    const next = at(poolHeadlines(usage, now)[1]?.key);
    // With one pool the second figure is its other window, by its length: the pool was just named.
    const rest =
      next ??
      rows
        .filter((row) => row.key !== head.key && row.period)
        .map(({ name: _pool, ...row }) => row)[0];
    return { ...(shown ? { shown } : {}), ...(rest ? { other: rest } : {}) };
  }
  const other = rows.find((row) => !row.name && row.key !== head.key);
  const model = rows
    .filter((row) => row.name && row.usedPercent >= MODEL_LIMIT_SHOWN)
    .sort((a, b) => b.usedPercent - a.usedPercent)[0];
  return {
    ...(shown ? { shown } : {}),
    ...(other ? { other } : {}),
    ...(model ? { model } : {}),
  };
}

export const isFull = (limit: ShownLimit) => limit.usedPercent >= 100;

/** A limit in a word or two: the model's or the pool's name, else "5 hours" or "Week". */
export const limitName = (limit: ShownLimit, t: T): string =>
  limit.name ??
  (limit.period === "seven_day" ? t("common.week") : t("common.n5Hours"));

/** A limit's words in a list: a pool or a model by its name before the time, the account's own by the time alone. */
export const limitWords = (
  limit: ShownLimit,
  when: string | undefined,
): string | undefined =>
  [limit.name, when].filter(Boolean).join(" · ") || undefined;

/** A limit in full: "5-hour limit", "Weekly limit", "Gemini · 5 hours". */
export const limitTitle = (limit: ShownLimit, t: T): string =>
  limit.name
    ? usageRowLabel({ ...limit, model: true }, t)
    : t(
        limit.period === "seven_day"
          ? "notificationSettings.weeklyLimit"
          : "notificationSettings.fiveHourLimit",
      );

/**
 * What the clock says of a limit: "Resets in 1 h 50 min", or for a used-up one when it opens, by the
 * time of day within a day ("Opens 14:20") and by what is left beyond ("Opens in 4 days"). Undefined
 * without a reset ahead.
 */
export function limitWhen(
  limit: ShownLimit,
  now: number,
  t: T,
  language: Locale,
  zone?: string,
): string | undefined {
  const left = countdown(limit.resetsAt, now, t);
  if (!left) return undefined;
  if (!isFull(limit)) return t("accountRow.resetsIn", { left });
  if (Date.parse(limit.resetsAt!) - now >= 86_400_000)
    return t("accountRow.opensIn", { left });
  const at = formatClock(limit.resetsAt!, language, zone);
  return t("accountRow.opens", { at, atLocative: clockLocative(at) });
}
