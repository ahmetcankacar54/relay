import type { ReactNode } from "react";
import { ArrowDown, ArrowUp, Plus } from "lucide-react";
import { intentHash } from "@/app/routes";
import { AccountGroup, AccountNotice, AccountRow, AccountRows } from "@/components/AccountRow";
import { RiskNote } from "@/components/RiskConsent";
import { PageSection } from "@/components/PageSection";
import { Button } from "@/components/ui/button";
import { Switch } from "@/components/ui/switch";
import { AccountDetails, hasLimits } from "@/features/AccountDetails";
import { accountLimits, isFull, limitWhen, limitWords } from "@/lib/account-limits";
import { cn } from "@/lib/utils";
import { useI18n } from "@/data/i18n";
import { FORMAT_LOCALE, type Locale } from "../../../shared/i18n/locales";
import { macWording, usePlatform } from "@/data/platform";
import { useRelay } from "@/data/relay-context";
import { compactCount, moveWithinProvider, pickReasonLabel, quotaAtRisk, resetLabel, usd } from "@/lib/proxy-ui";
import type { AccountUsage, ProxyAccountStatus, ProxyStatus } from "../../../shared/types";
import { accountHash } from "../accounts/AccountDetail";
import type { Patch } from "./shared";
import type { T } from "../../../shared/i18n/translate";

/** The wall-clock time a wait of `minutes` ends at. */
function untilClock(minutes: number, language: Locale): string {
  return new Date(Date.now() + minutes * 60_000).toLocaleTimeString(FORMAT_LOCALE[language], {
    hour: "2-digit",
    minute: "2-digit",
  });
}

/** Why the gateway is leaving an account out, for the badge's tooltip. */
function waitingTitle(reason: "limit" | "auth" | "transient", t: T): string {
  if (reason === "auth")
    return t("poolCard.itsSignInWasRefusedOr");
  if (reason === "transient")
    return t("poolCard.anthropicIsBusyOrSomethingIn");
  return t("poolCard.aLimitWindowIsSpentIt");
}

/** An account's state in the pool, in a few words: a colour only where the user has to act. */
interface PoolNote {
  text: string;
  /** Marks the words for the page's tests and tools. */
  slot?: string;
  title?: string;
  crit?: boolean;
  /** Where the step that mends it is. */
  href?: string;
}

/**
 * What an account's state needs said: out of the pool, no sign-in, the gateway unable to read it,
 * billed, waiting, about to lose quota, last served. That a limit is used up its figure says.
 */
function poolNote(account: ProxyAccountStatus, mac: boolean, t: T, language: Locale): PoolNote | undefined {
  if (!account.inPool) return { text: t("poolCard.outOfPool") };
  if (!account.signedIn) return { text: t("poolCard.notSignedIn"), crit: true };
  // Saved, but the gateway could not read it: the page must not call the account ready.
  if (account.gatewaySignIn === "missing")
    return {
      text: t("poolCard.gatewayCanTReadSignIn"),
      slot: "gateway-sign-in",
      title: mac ? t("poolCard.theGatewayCouldNotReadThis") : t("poolCard.theGatewayCouldNotReadThis2"),
      crit: true,
      href: accountHash(account.id),
    };
  if (account.extraUsage?.kind === "billed") return { text: t("poolCard.extraUsage"), crit: true };
  if (account.waiting) {
    const when = resetLabel(account.waiting.minutes, t);
    return {
      text:
        account.waiting.reason === "auth"
          ? t("poolCard.renewingSignIn", { when })
          : account.waiting.reason === "transient"
            ? t("poolCard.shortPause", { when })
            : t("poolCard.atItsLimit", { when }),
      slot: "waiting",
      title: `${waitingTitle(account.waiting.reason, t)} ${t("poolCard.until", { untilClock: untilClock(account.waiting.minutes, language) })}`,
    };
  }
  const risk = quotaAtRisk(account);
  if (risk && (account.quotaPercent ?? 0) < 100)
    return {
      text: t("poolCard.expiring", { riskPercent: risk.percent }),
      slot: "at-risk",
      title: t("poolCard.theWeeklyLimitResetsInThe", { resetLabel: resetLabel(risk.minutes, t), riskPercent: risk.percent }),
    };
  if (account.gatewaySignIn === "expired")
    return { text: t("poolCard.renewingSignIn2"), slot: "gateway-sign-in", title: t("poolCard.itsSignInExpiredRelayRenews") };
  if (account.active) return { text: t("poolCard.lastRequest") };
  return undefined;
}

function Note({ note }: { note: PoolNote }): ReactNode {
  const props = { "data-slot": note.slot, title: note.title ?? note.text, className: cn("truncate", note.crit && "text-crit") };
  return note.href ? (
    <a href={note.href} {...props} className={cn(props.className, "rounded-xs underline-offset-2 outline-none hover:underline focus-visible:ring-[3px] focus-visible:ring-ring/50")}>
      {note.text}
    </a>
  ) : (
    <span {...props}>{note.text}</span>
  );
}

/** The pool's providers in the order every list shows them. */
const POOL_PROVIDERS = ["claude", "codex", "antigravity", "gemini"] as const;
const POOL_PROVIDER_NAMES: Record<(typeof POOL_PROVIDERS)[number], string> = {
  claude: "Claude",
  codex: "Codex",
  antigravity: "Antigravity",
  gemini: "Gemini",
};

/** A window the gateway reports in minutes, as the time it resets. */
const resetAt = (minutes: number | undefined, now: number) =>
  minutes === undefined ? undefined : new Date(now + minutes * 60_000).toISOString();

/**
 * An account's limits, for its line and its details alike. The gateway routes by Relay's own readings
 * and its answers' limits go into them, so they come first, with their source, their age and the moment
 * they reset. The figures in its status stand in until the first snapshot is here.
 */
const reading = (account: ProxyAccountStatus, usage: AccountUsage | undefined, now: number): AccountUsage =>
  usage && hasLimits(usage)
    ? usage
    : {
        accountId: account.id,
        status: "ready",
        stale: false,
        ...(account.fiveHourPercent === undefined
          ? {}
          : { fiveHour: { usedPercent: account.fiveHourPercent, resetsAt: resetAt(account.fiveHourResetMinutes, now) } }),
        ...(account.weeklyPercent === undefined
          ? {}
          : { sevenDay: { usedPercent: account.weeklyPercent, resetsAt: resetAt(account.weeklyResetMinutes, now) } }),
      };

/**
 * The pool: every account under its provider, in the order the gateway uses them, each with the limit
 * that counts and a switch that takes it out of the pool without removing it from Relay. What it
 * served is in its details.
 */
export function PoolCard({
  status,
  disabled,
  onConfigure,
}: {
  status: ProxyStatus;
  disabled: boolean;
  onConfigure: (patch: Patch) => Promise<boolean>;
}) {
  const { t, language } = useI18n();
  const relay = useRelay();
  const locale = FORMAT_LOCALE[language];
  const mac = macWording(usePlatform());
  const accounts = status.accounts;
  const excluded = accounts.filter((a) => !a.inPool).map((a) => a.id);
  const strict = status.routingStrategy === "strict-priority";
  const now = Date.now();
  const move = (id: string, by: -1 | 1) => void onConfigure({ accountOrder: moveWithinProvider(accounts, id, by) });
  const setInPool = (id: string, on: boolean) =>
    void onConfigure({
      excludedAccountIds: on ? excluded.filter((x) => x !== id) : [...excluded, id],
    });
  const groups = POOL_PROVIDERS.flatMap((provider) => {
    const own = accounts.filter((a) => (a.provider ?? "claude") === provider);
    return own.length ? [{ provider, own }] : [];
  });
  return (
    <PageSection
      slot="pool"
      title={t("poolCard.pool")}
      info={
        strict
          ? t("poolCard.accountsAreUsedInThisOrder")
          : t("poolCard.eachRequestGoesToAnAccount")
      }
    >
      {accounts.length ? (
        <>
          <AccountRows label={t("poolCard.accountsInThePool")} slot="pool-accounts" labelled>
            {groups.map(({ provider, own }) => (
              <AccountGroup key={provider} id={`pool-${provider}`} provider={provider} name={POOL_PROVIDER_NAMES[provider]} count={own.length}>
                {/* Google forbids Antigravity sign-ins in other software outright: say so where they join the pool. */}
                {provider === "antigravity" && (
                  <AccountNotice className="pt-0 pb-2 text-xs text-muted-foreground">
                    <RiskNote id="antigravity-gateway" slot="antigravity-risk" />
                  </AccountNotice>
                )}
                {own.map((account, index) => {
                  const known = relay.accounts.find((a) => a.id === account.id);
                  const usage = reading(account, relay.data?.usage[account.id], now);
                  const { shown } = accountLimits(usage, now);
                  const note = poolNote(account, mac, t, language);
                  const cache = account.tokens?.cacheRead;
                  const served = [
                    account.requests ? t("poolCard.requests", { accountRequests: account.requests }) : undefined,
                    cache ? t("poolCard.cache", { compactCount: compactCount(cache, locale) }) : undefined,
                    account.percentCost ? t("poolCard.n1", { usd: usd(account.percentCost.dollars, locale) }) : undefined,
                  ].filter(Boolean);
                  // At this pace the five hours are used up before they reset; said while nothing is yet.
                  const fullBy = account.fullAt && !(shown && isFull(shown))
                    ? t("poolCard.fullBy", {
                        clock: new Date(account.fullAt).toLocaleTimeString(locale, { hour: "2-digit", minute: "2-digit" }),
                      })
                    : undefined;
                  const words = shown
                    ? limitWords(shown, limitWhen(shown, now, t, language, relay.settings.planning.timeZone))
                    : t(provider === "claude" ? "poolCard.notReadYet" : "poolCard.notReadable");
                  return (
                    <AccountRow
                      key={account.id}
                      name={account.name}
                      provider={provider}
                      onOpen={() => {
                        window.location.hash = accountHash(account.id);
                      }}
                      quiet={!account.inPool}
                      state={note && <Note note={note} />}
                      limit={shown}
                      words={fullBy ?? words}
                      wordsTitle={
                        fullBy
                          ? t("poolCard.atTheLastHalfHourS")
                          : shown
                            ? undefined
                            : t(provider === "claude" ? "poolCard.limitsNotReadYet" : "poolCard.relayCannotReadThisProviderS")
                      }
                      tone={fullBy ? "warn" : undefined}
                      details={
                        known && (
                          <AccountDetails account={known} usage={usage} now={now}>
                            {(served.length > 0 || account.live) && (
                              <div className="grid gap-1 border-t pt-3 text-muted-foreground">
                                {served.length > 0 && <span className="tabular-nums">{served.join(" · ")}</span>}
                                {account.percentCost && (
                                  <span className="text-2xs">
                                    {t("poolCard.n1OfThe5HourLimit", { usd: usd(account.percentCost.dollars, locale), percentCostWindows: account.percentCost.windows })}
                                  </span>
                                )}
                                {account.live && <span className="text-2xs">{t("poolCard.thePercentsAreFromTheLimit")}</span>}
                              </div>
                            )}
                          </AccountDetails>
                        )
                      }
                      data={{
                        "data-account": account.id,
                        "data-in-pool": String(account.inPool),
                        ...(account.active ? { "data-active": "true" } : {}),
                      }}
                      end={
                        <>
                          {/* The order is set once and left: its arrows come with the pointer or the focus, over the end of the line. */}
                          <span className="absolute end-full me-2 flex rounded-md bg-popover opacity-0 shadow-sm transition-opacity group-hover/row:opacity-100 focus-within:opacity-100 [@media(hover:none)]:opacity-100">
                            <Button
                              variant="ghost"
                              size="icon-xs"
                              className="text-muted-foreground"
                              disabled={disabled || index === 0}
                              aria-label={t("poolCard.moveUp", { accountName: account.name })}
                              onClick={() => move(account.id, -1)}
                            >
                              <ArrowUp />
                            </Button>
                            <Button
                              variant="ghost"
                              size="icon-xs"
                              className="text-muted-foreground"
                              disabled={disabled || index === own.length - 1}
                              aria-label={t("poolCard.moveDown", { accountName: account.name })}
                              onClick={() => move(account.id, 1)}
                            >
                              <ArrowDown />
                            </Button>
                          </span>
                          <Switch
                            checked={account.inPool}
                            disabled={disabled}
                            aria-label={t("poolCard.inThePool", { accountName: account.name })}
                            onCheckedChange={(on) => setInPool(account.id, on)}
                          />
                        </>
                      }
                    />
                  );
                })}
              </AccountGroup>
            ))}
          </AccountRows>
          {status.nextPick && (
            <p data-slot="next-pick" className="border-t pt-3 text-xs text-muted-foreground" data-density="reading">
              {Object.entries(status.nextPick).map(([provider, pick], _index, all) => {
                const nameOf = (id: string) => accounts.find((a) => a.id === id)?.name ?? "?";
                const skipped = pick.nearlyFull?.length
                  ? t("poolCard.nearTheLimitPassedOver", { join: pick.nearlyFull.map(nameOf).join(", ") })
                  : "";
                const who = all.length > 1 ? `${provider === "claude" ? "Claude" : provider === "codex" ? "Codex" : "Antigravity"}: ` : "";
                return (
                  <span key={provider} className="block">
                    {who}
                    {t("poolCard.aNewSessionNow")}
                    <span className="font-medium text-foreground">{nameOf(pick.accountId)}</span>
                    {` (${pickReasonLabel(pick.reason, t)})${skipped}`}
                    {pick.byModel?.map((scoped) => (
                      <span key={scoped.model} className="block">
                        {t("poolCard.aSession", { scopedLabel: scoped.label })}
                        <span className="font-medium text-foreground">
                          {scoped.accountId ? nameOf(scoped.accountId) : t("poolCard.noneItsLimitIsSpentEverywhere")}
                        </span>
                      </span>
                    ))}
                  </span>
                );
              })}
            </p>
          )}
        </>
      ) : (
        <div className="grid justify-items-start gap-2 py-1">
          <p className="text-sm text-muted-foreground">{t("poolCard.thePoolIsEmptyAddAn")}</p>
          <Button asChild size="sm">
            <a href={intentHash("hesaplar", "ekle")}>
              <Plus />
              {t("common.addAccount")}
            </a>
          </Button>
        </div>
      )}
    </PageSection>
  );
}
