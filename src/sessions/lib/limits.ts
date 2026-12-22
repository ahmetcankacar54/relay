// What the Sessions page shows about limits, worked out from the engine's neutral entries: which
// entries are in use, each window's name and how full it is now, and the sentences around them.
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
import { formatUsed } from "@/lib/meter";
import { formatClock } from "@/lib/time";
import { limitsKey } from "../store/limits";

const AGENT_ORDER: readonly Agent[] = ["claude", "codex", "antigravity"];

/** The composer shows a window's line from this much used. */
export const COMPOSER_LIMIT_FROM = 80;

/** An entry the page shows: the engine's entry when it has one, otherwise only who it is for. */
export interface LimitsSlot {
  key: string;
  agent: Agent;
  accountId?: string;
  name?: string;
  entry?: Limits;
}

function slotOf(entry: Limits): LimitsSlot {
  return {
    key: limitsKey(entry),
    agent: entry.agent,
    ...(entry.accountId !== undefined ? { accountId: entry.accountId } : {}),
    ...(entry.name !== undefined ? { name: entry.name } : {}),
    entry,
  };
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

/**
 * The entries in use, in the order Claude, Codex, Antigravity: each Claude account a thread runs
 * as, and an agent with at least one thread. One with no entry yet is still listed (no numbers).
 */
export function slotsInUse(
  limits: readonly Limits[],
  threads: readonly (Pick<Thread, "agent" | "accountId" | "accountName"> &
    Partial<Pick<Thread, "archived">>)[],
): LimitsSlot[] {
  const slots: LimitsSlot[] = [];
  for (const agent of AGENT_ORDER) {
    // An archived thread runs on nothing: it does not make its account "in use".
    const own = threads.filter(
      (thread) => thread.agent === agent && thread.archived !== true,
    );
    if (own.length === 0) continue;
    if (agent !== "claude") {
      const entry = entryForThread(limits, { agent });
      slots.push(entry ? slotOf(entry) : { key: `${agent}:cli:`, agent });
      continue;
    }
    const seen = new Set<string>();
    const used = own.filter((thread) => {
      if (thread.accountId === undefined || seen.has(thread.accountId)) {
        return false;
      }
      seen.add(thread.accountId);
      return true;
    });
    // In the engine's order of accounts; one it does not know about yet goes last.
    const known = limits.filter(
      (entry) =>
        entry.agent === "claude" &&
        entry.accountId !== undefined &&
        seen.has(entry.accountId),
    );
    for (const entry of known) slots.push(slotOf(entry));
    for (const thread of used) {
      if (known.some((entry) => entry.accountId === thread.accountId)) continue;
      slots.push({
        key: `claude:account:${thread.accountId}`,
        agent: "claude",
        accountId: thread.accountId,
        ...(thread.accountName !== undefined
          ? { name: thread.accountName }
          : {}),
      });
    }
  }
  return slots;
}

/** Entries as the popover draws them, in the order given. */
export function slotsFor(limits: readonly Limits[]): LimitsSlot[] {
  return limits.map(slotOf);
}

/** Whether the engine reports entries that no session here runs on (their home is Accounts). */
export function hasOtherEntries(
  limits: readonly Limits[],
  inUse: readonly LimitsSlot[],
): boolean {
  const used = new Set(inUse.map((slot) => slot.key));
  return limits.some((entry) => !used.has(limitsKey(entry)));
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
export function slotName(slot: Pick<LimitsSlot, "agent" | "name">, t: T) {
  const agent = agentName(slot.agent, t);
  return slot.name ? `${agent} · ${slot.name}` : agent;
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
  const label = entry.stale
    ? `${say(reading)} · ${t("sessions.limits.outOfDateShort")}`
    : say(reading);
  return {
    state: fullest.used >= 100 ? "full" : entry.stale ? "stale" : "fresh",
    used: fullest.used,
    label,
  };
}
