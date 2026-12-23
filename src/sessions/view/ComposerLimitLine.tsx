import { useEffect, useMemo } from "react";
import { AlertCircle, Info } from "lucide-react";
import type { FailureClass, Limits, Thread } from "../../../shared/sessions";
import { Button } from "@/components/ui/button";
import { useI18n } from "@/data/i18n";
import {
  accountNotListed,
  accountRemoved,
  activeHit,
  entryForModel,
  entryForThread,
  fullWindow,
  hitText,
  periodName,
  renewText,
} from "../lib/limits";
import { useSessions, useSessionsStore } from "../store";

/**
 * One slim line above the composer's chips when the thread cannot go on as it is: a limit is used
 * up ("5-hour period: Full · Renews at 14:00") or the last message hit one, the account's sign-in
 * ended (with the way to renew it), or the account was removed. A limit that only fills up is the
 * account chip's to say. Send stays as it is (the engine answers with its own failure).
 */
export function ComposerLimitLine({
  entry,
  now,
  onOpenAccounts,
  accountRemoved = false,
  failure,
}: {
  entry: Limits | undefined;
  now: number;
  onOpenAccounts?: () => void;
  /** The thread's Claude account is no longer one of Relay's (`accounts.get` does not name it):
   * the line says so in place of figures it can no longer have. */
  accountRemoved?: boolean;
  /** Why the last turn failed, while the banner above the composer says it: a limit or an ended
   * sign-in is not said again here. */
  failure?: FailureClass;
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
    if (failure === "signed-out") return null;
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

  // What the last message met comes first; else a window that is used up now.
  const hit = activeHit(entry, now);
  const full = hit ? undefined : fullWindow(entry, now);
  if ((!hit && !full) || failure === "usage-limit") return null;
  const said = hit
    ? hitText(hit, now, language, t)
    : [
        t("sessions.limits.lineUsed", {
          period: periodName(full!, t),
          used: t("common.full"),
        }),
        renewText(full!.resetsAt, now, language, t),
      ]
        .filter(Boolean)
        .join(" · ");
  return (
    <div
      data-slot="composer-limit-line"
      data-tone={hit ? "hit" : "full"}
      title={said}
      className="flex min-w-0 items-center gap-1.5 px-3 pb-1 text-2xs text-crit"
    >
      <AlertCircle aria-hidden="true" className="size-3.5 shrink-0" />
      {/* A narrow window wraps it rather than cut the renewal time off. */}
      <span className="min-w-0 break-words">{said}</span>
    </div>
  );
}

/** The open thread's line: its Claude account's entry, or its agent's CLI entry. */
export function ThreadLimitLine({
  thread,
  running,
  model,
}: {
  thread: Pick<Thread, "agent" | "accountId" | "error">;
  running: boolean;
  /** The model the next message goes to, when it is known. */
  model?: string;
}) {
  const store = useSessionsStore();
  const known = useSessions((s) => entryForThread(s.limits, thread));
  const entry = useMemo(() => entryForModel(known, model), [known, model]);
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
      failure={running ? undefined : thread.error?.class}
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
