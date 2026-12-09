import { AlertCircle } from "lucide-react";
import { LimitLine } from "@/components/LimitLine";
import { ProviderLogo } from "@/components/ProviderLogo";
import { Button } from "@/components/ui/button";
import { useI18n } from "@/data/i18n";
import { formatRelative } from "@/lib/time";
import {
  activeHit,
  hitText,
  resetIso,
  windowLabel,
  windowPeriod,
  type LimitsSlot,
} from "../lib/limits";
import { agentLabel } from "./labels";

/**
 * One entry of the Limits popover, drawn as the Overview's meter rows are: the provider's logo and
 * name, the account (or the CLI's own label), then each window as the app's limit line. A CLI
 * entry says it is the CLI's sign-in; an old reading says so and fades; a signed-out Claude
 * account hides its figures and points to Accounts.
 */
function LimitsBlock({
  slot,
  now,
  onOpenAccounts,
}: {
  slot: LimitsSlot;
  now: number;
  onOpenAccounts?: () => void;
}) {
  const { t, language } = useI18n();
  const entry = slot.entry;
  const signedOut = entry?.signedIn === false;
  const windows = signedOut ? [] : (entry?.windows ?? []);
  // An old reading is said only where there are figures it is about.
  const stale = Boolean(entry?.stale) && windows.length > 0;
  const cli = entry ? entry.source === "cli" : slot.agent !== "claude";
  const hit = signedOut ? undefined : activeHit(entry, now);
  return (
    <section
      data-slot="limits-block"
      data-agent={slot.agent}
      data-key={slot.key}
      data-stale={stale ? "" : undefined}
      data-signed-out={signedOut ? "" : undefined}
      data-hit={hit ? "" : undefined}
      aria-label={
        slot.name
          ? `${agentLabel(slot.agent, t)} · ${slot.name}`
          : agentLabel(slot.agent, t)
      }
      className="grid gap-2 px-3 py-3"
    >
      <div className="grid gap-0.5">
        <div className="flex min-w-0 items-center gap-1.5 text-sm">
          <ProviderLogo provider={slot.agent} />
          <span className="shrink-0 font-medium">
            {agentLabel(slot.agent, t)}
          </span>
          {slot.name && (
            <span
              data-slot="limits-block-name"
              title={slot.name}
              className="min-w-0 truncate text-muted-foreground"
            >
              · {slot.name}
            </span>
          )}
        </div>
        {cli && (
          <p
            data-slot="limits-block-cli"
            className="text-xs text-muted-foreground"
          >
            {t("sessions.limits.cliSignedIn")}
          </p>
        )}
      </div>
      {signedOut && (
        <div
          data-slot="limits-block-signed-out"
          className="flex min-w-0 flex-wrap items-center justify-between gap-2"
        >
          <p className="text-xs text-warn-foreground">
            {t("sessions.limits.signInEnded")}
          </p>
          {onOpenAccounts ? (
            <Button
              type="button"
              variant="outline"
              size="xs"
              data-slot="limits-renew"
              onClick={onOpenAccounts}
            >
              {t("sessions.limits.renewInAccounts")}
            </Button>
          ) : (
            <p
              data-slot="limits-renew-mac"
              className="text-xs text-muted-foreground"
            >
              {t("sessions.limits.renewOnMac")}
            </p>
          )}
        </div>
      )}
      {hit && (
        <p
          data-slot="limits-block-hit"
          className="flex min-w-0 items-start gap-1.5 text-xs text-crit"
        >
          <AlertCircle aria-hidden="true" className="mt-px size-3.5 shrink-0" />
          <span className="min-w-0 break-words">
            {hitText(hit, now, language, t)}
          </span>
        </p>
      )}
      {stale && (
        <p
          data-slot="limits-block-stale"
          className="text-xs text-warn-foreground"
        >
          {entry?.asOf !== undefined
            ? t("sessions.limits.outOfDate", {
                formatRelative: formatRelative(
                  new Date(entry.asOf).toISOString(),
                  now,
                  language,
                ),
              })
            : t("sessions.limits.outOfDateShort")}
        </p>
      )}
      {windows.length > 0 ? (
        <div data-slot="limits-block-windows" className="grid gap-2">
          {windows.map((window, index) => (
            <LimitLine
              key={`${window.id}:${index}`}
              label={windowLabel(window, t)}
              usedPercent={window.usedPercent}
              resetsAt={resetIso(window)}
              period={windowPeriod(window)}
              now={now}
              t={t}
              faded={stale}
            />
          ))}
        </div>
      ) : (
        !signedOut &&
        !hit && (
          <p
            data-slot="limits-block-empty"
            className="text-xs text-muted-foreground"
          >
            {t("sessions.limits.notKnown")}
          </p>
        )
      )}
    </section>
  );
}

/**
 * The entries in use, one block each, in the row's order (Claude, Codex, Antigravity). The limits
 * of the other accounts have their home on the Accounts page: one line says so when there are any.
 */
export function LimitsPanel({
  slots,
  now,
  others = false,
  onOpenAccounts,
}: {
  slots: readonly LimitsSlot[];
  now: number;
  /** The engine reports entries no session here runs on. */
  others?: boolean;
  onOpenAccounts?: () => void;
}) {
  const { t } = useI18n();
  return (
    <div data-slot="limits-panel" className="divide-y divide-border">
      {slots.map((slot) => (
        <LimitsBlock
          key={slot.key}
          slot={slot}
          now={now}
          onOpenAccounts={onOpenAccounts}
        />
      ))}
      {others && (
        <div
          data-slot="limits-others"
          className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1 px-3 py-2.5 text-xs text-muted-foreground"
        >
          <span className="min-w-0">{t("sessions.limits.others")}</span>
          {onOpenAccounts && (
            <Button
              type="button"
              variant="link"
              size="xs"
              data-slot="limits-others-open"
              onClick={onOpenAccounts}
              className="h-auto px-0 text-xs"
            >
              {t("sessions.openAccounts")}
            </Button>
          )}
        </div>
      )}
    </div>
  );
}
