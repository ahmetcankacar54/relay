import { useEffect } from "react";
import { AlertCircle, AlertTriangle, Info } from "lucide-react";
import type { Limits, Thread } from "../../../shared/sessions";
import { Button } from "@/components/ui/button";
import { useI18n } from "@/data/i18n";
import { meterTone } from "@/lib/meter";
import { cn } from "@/lib/utils";
import {
  COMPOSER_LIMIT_FROM,
  accountNotListed,
  accountRemoved,
  activeHit,
  entryForThread,
  hitText,
  periodName,
  renewText,
  usedText,
  windowUsed,
} from "../lib/limits";
import { useSessions, useSessionsStore } from "../store";

/**
 * One slim line above the composer's chips when the thread's entry has a window at 80 % or more:
 * "5-hour period: 86% used · Renews at 14:00", in the app's meter tones (amber from 75 %, red from
 * 90 %) with an icon, so it is never colour alone. A signed-out Claude account says so and offers
 * Accounts; Send stays as it is (the engine answers with its own failure).
 */
export function ComposerLimitLine({
  entry,
  now,
  onOpenAccounts,
  accountRemoved = false,
}: {
  entry: Limits | undefined;
  now: number;
  onOpenAccounts?: () => void;
  /** The thread's Claude account is no longer one of Relay's (`accounts.get` does not name it):
   * the line says so in place of figures it can no longer have. */
  accountRemoved?: boolean;
}) {
  const { t, language } = useI18n();
  if (accountRemoved) {
    const said = t("sessions.limits.accountRemoved");
    return (
      <div
        data-slot="composer-limit-line"
        data-tone="removed"
        title={said}
        className="flex min-w-0 items-center gap-1.5 px-3 pb-1 text-2xs text-muted-foreground"
      >
        <Info aria-hidden="true" className="size-3.5 shrink-0" />
        <span className="min-w-0 break-words">{said}</span>
      </div>
    );
  }
  if (!entry) return null;

  if (entry.agent === "claude" && entry.signedIn === false) {
    return (
      <div
        data-slot="composer-limit-line"
        data-tone="signed-out"
        className="flex min-w-0 items-center gap-1.5 px-3 pb-1 text-2xs text-muted-foreground"
      >
        <AlertCircle
          aria-hidden="true"
          className="size-3.5 shrink-0 text-warn-foreground"
        />
        <span className="min-w-0 truncate">
          {t("sessions.limits.signInEnded")}
        </span>
        {onOpenAccounts ? (
          <Button
            type="button"
            variant="outline"
            size="xs"
            data-slot="composer-limit-renew"
            onClick={onOpenAccounts}
            className="ms-auto h-5 shrink-0 px-1.5 text-2xs"
          >
            {t("sessions.limits.renewInAccounts")}
          </Button>
        ) : (
          // Where Accounts cannot be opened (a phone), the sign-in is renewed on the Mac.
          <span
            data-slot="composer-limit-renew-mac"
            className="ms-auto shrink-0"
          >
            {t("sessions.limits.renewOnMac")}
          </span>
        )}
      </div>
    );
  }

  // The last message hit a limit: said in its place, in the critical tone.
  const hit = activeHit(entry, now);
  if (hit) {
    const said = hitText(hit, now, language, t);
    return (
      <div
        data-slot="composer-limit-line"
        data-tone="hit"
        title={said}
        className="flex min-w-0 items-center gap-1.5 px-3 pb-1 text-2xs text-crit"
      >
        <AlertCircle aria-hidden="true" className="size-3.5 shrink-0" />
        <span className="min-w-0 break-words">{said}</span>
      </div>
    );
  }

  let fullest: { used: number; index: number } | undefined;
  for (let index = 0; index < entry.windows.length; index++) {
    const used = windowUsed(entry.windows[index], now);
    if (used >= COMPOSER_LIMIT_FROM && (!fullest || used > fullest.used)) {
      fullest = { used, index };
    }
  }
  if (!fullest) return null;
  // Antigravity's windows are its model pools, and no source says which pool the session's model
  // draws from: the line does not guess one. Each pool's figures stay in the Limits popover.
  if (entry.agent === "antigravity") {
    const said = t("sessions.limits.modelPoolUnknown");
    return (
      <div
        data-slot="composer-limit-line"
        data-tone="pool-unknown"
        title={said}
        className="flex min-w-0 items-center gap-1.5 px-3 pb-1 text-2xs text-muted-foreground"
      >
        <Info aria-hidden="true" className="size-3.5 shrink-0" />
        <span className="min-w-0 break-words">{said}</span>
      </div>
    );
  }
  const window = entry.windows[fullest.index];
  const tone = meterTone(Math.min(100, fullest.used));
  const reading = t("sessions.limits.lineUsed", {
    period: periodName(window, t),
    used: usedText(fullest.used, language, t),
  });
  const renews = renewText(window.resetsAt, now, language, t);
  const text = renews ? `${reading} · ${renews}` : reading;
  const Icon = tone === "crit" ? AlertCircle : AlertTriangle;
  return (
    <div
      data-slot="composer-limit-line"
      data-tone={tone}
      title={text}
      className="flex min-w-0 items-center gap-1.5 px-3 pb-1 text-2xs text-muted-foreground"
    >
      <Icon
        aria-hidden="true"
        className={cn(
          "size-3.5 shrink-0",
          tone === "crit" ? "text-crit" : "text-warn-foreground",
        )}
      />
      {/* A narrow window wraps it rather than cut the renewal time off. */}
      <span className="min-w-0 break-words">{text}</span>
    </div>
  );
}

/** The open thread's line: its Claude account's entry, or its agent's CLI entry. */
export function ThreadLimitLine({
  thread,
}: {
  thread: Pick<Thread, "agent" | "accountId">;
}) {
  const store = useSessionsStore();
  const entry = useSessions((s) => entryForThread(s.limits, thread));
  const removed = useSessions((s) => accountRemoved(s.accounts.claude, thread));
  // An account the list held lacks may be newer than the list: it is read again before the line
  // says the account was removed.
  const unknown = useSessions((s) =>
    accountRemoved(s.accounts.claude, thread)
      ? undefined
      : accountNotListed(s.accounts.claude, thread),
  );
  useEffect(() => {
    if (unknown !== undefined) void store.checkAccount("claude", unknown);
  }, [store, unknown]);
  return (
    <ComposerLimitLine
      entry={entry}
      accountRemoved={removed}
      now={Date.now()}
      onOpenAccounts={
        store.client.openPage
          ? () => store.client.openPage?.("hesaplar")
          : undefined
      }
    />
  );
}
