// What the Sessions page shows about limits, worked out from the engine's neutral entries: which
// one a session counts against, each window's name and how full it is now, and the sentences
// around them.
// Every name here (an account's, a CLI's label, a vendor's window label) is text, never markup.

import type {
  Agent,
  Limits,
  LimitWindow,
  Thread,
} from "../../../shared/sessions";
import { FORMAT_LOCALE } from "../../../shared/i18n/locales";
import { clockLocative } from "../../../shared/tr-dative";
import type { Locale, T } from "@/data/i18n";
import { formatPercent, formatUsed, percentUsed } from "@/lib/meter";
import { formatClock } from "@/lib/time";

/** An account the page shows: the engine's entry when it has one, otherwise only who it is. */
export interface LimitsSlot {
  agent: Agent;
  name?: string;
  entry?: Limits;
}

/** The entry a thread's turns count against: its Claude account, or its agent's CLI sign-in. */
export function entryForThread(
  limits: readonly Limits[],
  thread: Pick<Thread, "agent" | "accountId">,
): Limits | undefined {
  if (thread.agent === "claude") {
    if (thread.accountId === undefined) return undefined;
    return limits.find(
      (entry) =>
        entry.agent === "claude" && entry.accountId === thread.accountId,
    );
  }
  return (
    limits.find(
      (entry) => entry.agent === thread.agent && entry.source === "cli",
    ) ?? limits.find((entry) => entry.agent === thread.agent)
  );
}

/** The family a limit of one model is for (`seven_day_opus`, `seven_day_fable`), if it is one. */
function modelFamily(window: LimitWindow): string | undefined {
  return /^(?:five_hour|seven_day)_([a-z]+)/.exec(window.id)?.[1];
}

/**
 * A Claude account's entry as a session on `model` meets it: without the limits of other models (a
 * Fable limit that is used up stops no Opus session). While the model is not known, only what holds
 * for every one. Another agent's entry as it is.
 */
export function entryForModel(
  entry: Limits | undefined,
  model: string | undefined,
): Limits | undefined {
  if (entry?.agent !== "claude") return entry;
  const windows = entry.windows.filter((window) => {
    const family = modelFamily(window);
    return family === undefined || model?.toLowerCase().includes(family);
  });
  return windows.length === entry.windows.length
    ? entry
    : { ...entry, windows };
}

interface HeldAccounts {
  status: string;
  accounts: readonly { id: string }[];
  missing?: readonly string[];
}

/**
 * A Claude thread's account when the accounts read do not name it: it was removed, or it is newer
 * than the list. Undefined while they are unread, being read, or could not be read.
 */
export function accountNotListed(
  accounts: HeldAccounts | undefined,
  thread: Pick<Thread, "agent" | "accountId">,
): string | undefined {
  if (thread.agent !== "claude" || accounts?.status !== "ready")
    return undefined;
  return accounts.accounts.some((account) => account.id === thread.accountId)
    ? undefined
    : thread.accountId;
}

/**
 * Whether a Claude thread's account is no longer one of Relay's: the accounts do not name it, and
 * neither did a read begun after the thread or a limits entry named it (`missing`).
 */
export function accountRemoved(
  accounts: HeldAccounts | undefined,
  thread: Pick<Thread, "agent" | "accountId">,
): boolean {
  const id = accountNotListed(accounts, thread);
  return id !== undefined && accounts?.missing?.includes(id) === true;
}

/** The entry's "last message hit a limit" flag, while it still holds (its renewal not passed). */
export function activeHit(
  entry: Limits | undefined,
  now: number,
): Limits["hit"] {
  const hit = entry?.hit;
  if (!hit) return undefined;
  if (hit.resetsAt !== undefined && hit.resetsAt <= now) return undefined;
  return hit;
}

/** "The last message hit a limit", with when it renews when that is known. */
export function hitText(
  hit: NonNullable<Limits["hit"]>,
  now: number,
  language: Locale,
  t: T,
): string {
  const renews = renewText(hit.resetsAt, now, language, t);
  const said = t("sessions.limits.hit");
  return renews ? `${said} · ${renews}` : said;
}

/** How full a window is now: one whose renewal has passed is empty again, whatever it said. */
export function windowUsed(window: LimitWindow, now: number): number {
  if (window.resetsAt !== undefined && window.resetsAt <= now) return 0;
  return Number.isFinite(window.usedPercent) ? window.usedPercent : 0;
}

/** The fullest window of an entry now, if it has any. */
export function fullestWindow(
  entry: Limits | undefined,
  now: number,
): { window: LimitWindow; used: number } | undefined {
  let best: { window: LimitWindow; used: number } | undefined;
  for (const window of entry?.windows ?? []) {
    const used = windowUsed(window, now);
    if (!best || used > best.used) best = { window, used };
  }
  return best;
}

/** Whether an entry's windows are pools of models, of which no source says which one a session
 * draws from (Antigravity's, when it has several). */
export function poolUnknown(entry: Limits | undefined): boolean {
  return entry?.agent === "antigravity" && entry.windows.length > 1;
}

/**
 * The window that keeps a session of this entry from going on: one that is used up, and of several
 * the last to renew. None while it is not known which pool the session draws from.
 */
export function fullWindow(
  entry: Limits | undefined,
  now: number,
): LimitWindow | undefined {
  if (!entry || poolUnknown(entry)) return undefined;
  let last: LimitWindow | undefined;
  for (const window of entry.windows) {
    if (windowUsed(window, now) < 100) continue;
    if (!last || (window.resetsAt ?? 0) > (last.resetsAt ?? 0)) last = window;
  }
  return last;
}

type Kind = "five-hour" | "weekly";

function windowKind(id: string): Kind | undefined {
  if (id === "five-hour" || id === "five_hour") return "five-hour";
  if (id === "weekly" || id === "seven-day" || id === "seven_day") {
    return "weekly";
  }
  return undefined;
}

/** A window of the given kind ("five-hour" or "weekly"), if the entry has one. */
export function windowOfKind(
  entry: Limits | undefined,
  kind: Kind,
): LimitWindow | undefined {
  return entry?.windows.find((window) => windowKind(window.id) === kind);
}

/** A window's short label, as the Accounts page's cards say it: "5 hours", "Week", or the vendor's. */
export function windowLabel(window: LimitWindow, t: T): string {
  const kind = windowKind(window.id);
  if (kind === "five-hour") return t("sessions.limits.fiveHour");
  if (kind === "weekly") return t("sessions.limits.week");
  return window.label || window.id;
}

/** A window named in a sentence: "5-hour period", "Weekly period", or the vendor's own words. */
export function periodName(window: LimitWindow, t: T): string {
  const kind = windowKind(window.id);
  if (kind === "five-hour") return t("sessions.limits.periodFiveHour");
  if (kind === "weekly") return t("sessions.limits.periodWeekly");
  return window.label || window.id;
}

/** The length a limit line draws its elapsed tick against; none for a window of unknown length. */
export function windowPeriod(
  window: LimitWindow,
): "five_hour" | "seven_day" | undefined {
  const kind = windowKind(window.id);
  return kind === "five-hour"
    ? "five_hour"
    : kind === "weekly"
      ? "seven_day"
      : undefined;
}

/** A renewal time as the limit line takes it. */
export function resetIso(window: LimitWindow): string | undefined {
  return window.resetsAt !== undefined && Number.isFinite(window.resetsAt)
    ? new Date(window.resetsAt).toISOString()
    : undefined;
}

function agentName(agent: Agent, t: T): string {
  return agent === "claude"
    ? t("sessions.agentClaude")
    : agent === "codex"
      ? t("sessions.agentCodex")
      : t("sessions.agentAntigravity");
}

/** Who an entry is for: "Claude · Personal", "Codex", "Codex · Plus". */
function slotName(slot: Pick<LimitsSlot, "agent" | "name">, t: T) {
  const agent = agentName(slot.agent, t);
  return slot.name ? `${agent} · ${slot.name}` : agent;
}

/** "86%" where what it is a share of is said beside it, or "Full" for a window that is used up. */
export function usedFigure(used: number, language: Locale, t: T): string {
  return used >= 100
    ? t("common.full")
    : formatPercent(percentUsed(used), language);
}

/** "86% used", or "Full" for a window that is used up. */
export function usedText(used: number, language: Locale, t: T): string {
  return used >= 100 ? t("common.full") : formatUsed(used, language);
}

/**
 * "Renews at 14:00" within a day, "Renews Thursday" beyond, and "Renews December 17" when a
 * weekday alone would read as this week's: the renewal falls on today's weekday (not today), or
 * is 6 days or more away. Nothing once it has passed.
 */
export function renewText(
  resetsAt: number | undefined,
  now: number,
  language: Locale,
  t: T,
): string | undefined {
  if (resetsAt === undefined || !Number.isFinite(resetsAt) || resetsAt <= now) {
    return undefined;
  }
  if (resetsAt - now < 86_400_000) {
    const clock = formatClock(resetsAt, language);
    if (!clock) return undefined;
    return t("sessions.renewsAt", {
      time: clock,
      timeLocative: clockLocative(clock),
    });
  }
  const renews = new Date(resetsAt);
  const today = new Date(now);
  const sameWeekday =
    renews.getDay() === today.getDay() &&
    renews.toDateString() !== today.toDateString();
  if (sameWeekday || resetsAt - now >= 6 * 86_400_000) {
    const date = new Intl.DateTimeFormat(FORMAT_LOCALE[language], {
      month: "long",
      day: "numeric",
    }).format(renews);
    return t("sessions.limits.renewsOnDate", { date });
  }
  const day = new Intl.DateTimeFormat(FORMAT_LOCALE[language], {
    weekday: "long",
  }).format(renews);
  return t("sessions.limits.renewsOn", { day });
}

/**
 * When a thread continues by itself: "Continues at 14:00" today, and beyond today the day as
 * `renewText` names it, with the time: "Continues Thursday at 09:00", "Continues December 17 at
 * 09:00". A time already past reads as today's (the engine continues it now).
 */
export function continueText(
  at: number,
  now: number,
  language: Locale,
  t: T,
): string | undefined {
  if (!Number.isFinite(at)) return undefined;
  const clock = formatClock(at, language);
  if (!clock) return undefined;
  const time = { time: clock, timeLocative: clockLocative(clock) };
  const when = new Date(at);
  const today = new Date(now);
  if (at <= now || when.toDateString() === today.toDateString()) {
    return t("sessions.continuesAt", time);
  }
  const day =
    when.getDay() === today.getDay() || at - now >= 6 * 86_400_000
      ? new Intl.DateTimeFormat(FORMAT_LOCALE[language], {
          month: "long",
          day: "numeric",
        }).format(when)
      : new Intl.DateTimeFormat(FORMAT_LOCALE[language], {
          weekday: "long",
        }).format(when);
  return t("sessions.continuesOn", { ...time, day });
}

/** What a ring says, for its tooltip and for screen readers. */
export function ringText(
  slot: LimitsSlot,
  now: number,
  language: Locale,
  t: T,
): {
  state: "fresh" | "stale" | "unknown" | "full";
  used?: number;
  label: string;
} {
  const entry = slot.entry;
  const name = slotName(slot, t);
  const say = (reading: string) =>
    t("sessions.limits.entryReading", { entry: name, reading });
  if (entry?.signedIn === false) {
    return { state: "unknown", label: say(t("sessions.limits.signInEnded")) };
  }
  const hit = activeHit(entry, now);
  if (hit) {
    return {
      state: "full",
      used: 100,
      label: say(hitText(hit, now, language, t)),
    };
  }
  const fullest = fullestWindow(entry, now);
  if (!entry || !fullest) {
    return { state: "unknown", label: say(t("sessions.limits.notKnownShort")) };
  }
  const reading = t("sessions.limits.periodUsed", {
    period: periodName(fullest.window, t),
    used: usedText(fullest.used, language, t),
  });
  // A limit running low is looked at to know how long it has to last.
  const renews =
    fullest.used >= 75 && !entry.stale
      ? renewText(fullest.window.resetsAt, now, language, t)
      : undefined;
  const label = [
    say(reading),
    renews,
    entry.stale && t("sessions.limits.outOfDateShort"),
  ]
    .filter(Boolean)
    .join(" · ");
  return {
    state: fullest.used >= 100 ? "full" : entry.stale ? "stale" : "fresh",
    used: fullest.used,
    label,
  };
}
