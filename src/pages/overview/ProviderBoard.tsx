import { ProviderLogo } from "@/components/ProviderLogo";
import { DetailsCard, useDetailsCard } from "@/components/DetailsCard";
import { navigateAccounts } from "@/components/AccountRow";
import { Skeleton } from "@/components/ui/skeleton";
import { useI18n } from "@/data/i18n";
import { useRelay } from "@/data/relay-context";
import { AccountDetails, hasLimits } from "@/features/AccountDetails";
import {
  AntigravitySteps,
  antigravityAccountState,
} from "@/features/AntigravityAccount";
import { noCurrent, PROVIDER_NAMES } from "@/features/Providers";
import { useAccountLines, type AccountLine } from "@/features/useAccountLines";
import {
  isFull,
  limitName,
  limitTitle,
  type ShownLimit,
} from "@/lib/account-limits";
import { formatPercent, meterFill, meterTone, usedWord } from "@/lib/meter";
import type { ProviderView } from "@/lib/provider-view";
import { cn } from "@/lib/utils";
import { limitHeadline } from "../../../shared/quota-windows";
import { percentParts } from "../../../shared/percent";
import type { Account } from "../../../shared/types";
import { accountHash } from "../accounts/AccountDetail";

/** How many of a provider's other accounts are listed here; the Accounts page has them all. */
const OTHERS_SHOWN = 5;

const TONES = {
  ok: "",
  warn: "text-warn-foreground",
  crit: "text-crit",
  none: "",
} as const;

const open = (id: string) => {
  window.location.hash = accountHash(id);
};

/** An account's name as the way to its page: the board's one keyboard stop per account. */
function Name({
  line,
  className,
  ...details
}: { line: AccountLine; className: string } & Pick<
  React.ComponentProps<"button">,
  "onFocus" | "onBlur"
>) {
  const { account } = line;
  return (
    <button
      type="button"
      data-list-nav=""
      title={account.name}
      onClick={(e) => {
        e.stopPropagation();
        open(account.id);
      }}
      className={cn(
        "min-w-0 max-w-full truncate rounded-xs text-start outline-none focus-visible:ring-[3px] focus-visible:ring-ring/50",
        className,
      )}
      {...details}
    >
      {account.name}
    </button>
  );
}

/** The share used, large, its sign quieter than its digits and the word that says what it is. */
function Figure({ limit, old }: { limit: ShownLimit; old: boolean }) {
  const { t, language } = useI18n();
  const colour = TONES[meterTone(limit.usedPercent)];
  return (
    <p
      data-slot="hero-figure"
      className={cn(
        "flex h-14 items-end gap-2.5 pb-1 whitespace-nowrap",
        colour,
        old && "opacity-60",
      )}
    >
      {isFull(limit) ? (
        // The word is longer in some languages than a narrow column is wide.
        <span className="text-[clamp(1.75rem,17cqi,2.625rem)] leading-none font-medium tracking-[-0.035em]">
          {t("common.full")}
        </span>
      ) : (
        <>
          <span className="shrink-0 text-[3.125rem] leading-none font-medium tracking-[-0.045em] tabular-nums">
            {percentParts(limit.usedPercent, language).map((part, at) =>
              part.digits ? (
                part.text
              ) : (
                // By its place: German has a space and a sign.
                <span
                  key={at}
                  className="text-[0.7em] font-light tracking-normal text-muted-foreground"
                >
                  {part.text}
                </span>
              ),
            )}
          </span>
          <span className="min-w-0 truncate pb-1 text-sm text-muted-foreground">
            {usedWord(language)}
          </span>
        </>
      )}
    </p>
  );
}

/** Another limit of the account in use, on a line of its own. */
function Other({ limit }: { limit: ShownLimit }) {
  const { t, language } = useI18n();
  return (
    <p className="flex justify-between gap-3">
      <span className="truncate">{limitName(limit, t)}</span>
      <span
        className={cn(
          "text-foreground tabular-nums",
          TONES[meterTone(limit.usedPercent)],
        )}
      >
        {isFull(limit)
          ? t("common.full")
          : formatPercent(limit.usedPercent, language)}
      </span>
    </p>
  );
}

/** The account in use: the one thing a column says first, by its size alone. */
function InUse({ line, now }: { line: AccountLine; now: number }) {
  const { t, language } = useI18n();
  const { shown, other, model } = line.limits;
  const card = useDetailsCard(hasLimits(line.usage));
  return (
    <div
      data-slot="account-in-use"
      data-account={line.account.id}
      {...card.line}
      onClick={() => open(line.account.id)}
      className="@container relative grid cursor-pointer grid-cols-[minmax(0,1fr)]"
    >
      <Name
        line={line}
        className="text-[1.1875rem] leading-6 font-semibold tracking-[-0.012em]"
        {...card.name}
      />
      {/* Said by its size to the eye. */}
      <span className="sr-only">{t("accountStatus.inUse")}</span>
      {shown ? (
        <>
          <Figure limit={shown} old={line.old} />
          <div
            role="meter"
            aria-label={`${limitName(shown, t)} ${isFull(shown) ? t("common.full") : formatPercent(shown.usedPercent, language)}`}
            aria-valuemin={0}
            aria-valuemax={100}
            aria-valuenow={Math.round(shown.usedPercent)}
            className={cn(
              "mt-2.5 mb-3 h-1 rounded-full bg-track",
              line.old && "opacity-60",
            )}
          >
            <div
              className={cn(
                "h-full rounded-full",
                meterTone(shown.usedPercent) === "ok"
                  ? "bg-foreground"
                  : meterFill(shown.usedPercent),
              )}
              style={{ width: `${Math.min(100, shown.usedPercent)}%` }}
            />
          </div>
          <div className="grid gap-1 text-xs text-muted-foreground">
            {/* Side by side while both fit; the time goes under the name before either is cut. */}
            <p className="flex flex-wrap justify-between gap-x-3">
              <span className="whitespace-nowrap">{limitTitle(shown, t)}</span>
              {line.words && (
                <span
                  className={cn(
                    "whitespace-nowrap",
                    isFull(shown) &&
                      !line.old &&
                      !line.said &&
                      "text-foreground",
                    line.tone && TONES[line.tone],
                  )}
                >
                  {line.words}
                </span>
              )}
            </p>
            {other && <Other limit={other} />}
            {model && <Other limit={model} />}
          </div>
        </>
      ) : (
        // No figure to show: why, in the same place, as large as words can be.
        <p
          data-slot="hero-words"
          title={line.health.label}
          className={cn(
            "flex h-14 items-center text-xl tracking-[-0.01em]",
            line.tone ? TONES[line.tone] : "text-muted-foreground",
          )}
        >
          {line.health.tone === "ok" ? t("common.ready") : line.health.short}
        </p>
      )}
      {/* The step that mends it; one that only could be taken is in its page and its menu. */}
      {line.asks && (
        <span className="mt-3 flex" onClick={(e) => e.stopPropagation()}>
          {line.step}
        </span>
      )}
      <DetailsCard card={card}>
        {hasLimits(line.usage) && (
          <AccountDetails account={line.account} usage={line.usage} now={now} />
        )}
      </DetailsCard>
    </div>
  );
}

/** Another account: its name and its one figure, or when it opens; the step to it comes before the figure. */
function Another({ line, now }: { line: AccountLine; now: number }) {
  const { t, language } = useI18n();
  const { shown } = line.limits;
  const card = useDetailsCard(hasLimits(line.usage));
  // A used-up limit is said by when it opens, unless the reading is too old to tell.
  const opens = !!shown && isFull(shown) && !line.old && !!line.words;
  const share =
    shown && !line.said && !opens
      ? isFull(shown)
        ? t("common.full")
        : formatPercent(shown.usedPercent, language)
      : undefined;
  // Without a share, why: unless the step beside it says so.
  const figure = share ?? (opens || !line.asks ? line.words : undefined);
  return (
    <div
      data-slot="list-row"
      data-account={line.account.id}
      {...card.line}
      onClick={() => open(line.account.id)}
      className="group/row relative flex min-h-9.5 cursor-pointer items-center gap-3 before:pointer-events-none before:absolute before:-inset-x-3 before:inset-y-px before:rounded-md hover:before:bg-foreground/4"
    >
      {/* The name keeps room to be read: a long step ends in "…" before it does. */}
      <span className="relative flex min-w-18 flex-1">
        <Name line={line} className="text-sm" {...card.name} />
      </span>
      {line.step && (
        <span
          data-slot="row-step"
          data-waits={line.waits || undefined}
          onClick={(e) => e.stopPropagation()}
          className={cn(
            "relative flex max-w-32 min-w-0 @[17rem]/column:max-w-42",
            // Until it is wanted it takes no room from the name, though a screen reader finds it.
            line.waits &&
              "sr-only group-hover/row:not-sr-only focus-within:not-sr-only [@media(hover:none)]:not-sr-only",
          )}
        >
          {line.step}
        </span>
      )}
      {figure && (
        <span
          data-slot="row-figure"
          title={line.words}
          className={cn(
            "relative shrink-0 text-end whitespace-nowrap tabular-nums",
            shown && share
              ? cn(
                  "text-sm",
                  TONES[meterTone(shown.usedPercent)],
                  line.old && "opacity-60",
                )
              : "text-xs text-muted-foreground",
            line.tone && TONES[line.tone],
            // In a narrow column the step alone: it has to be taken before the rest matters. A time
            // takes more room than a share.
            line.asks &&
              (share
                ? "@max-[17rem]/column:hidden"
                : "@max-[21rem]/column:hidden"),
          )}
        >
          {figure}
        </span>
      )}
      <DetailsCard card={card}>
        {hasLimits(line.usage) && (
          <AccountDetails account={line.account} usage={line.usage} now={now} />
        )}
      </DetailsCard>
    </div>
  );
}

/**
 * Now, per provider: the account in use with the limit that decides, large; under it the others, the
 * one that comes next first, then what needs a step, then the rest in their own order.
 */
export function ProviderBoard({ now }: { now: number }) {
  const relay = useRelay();
  const { t } = useI18n();
  const { views, line, prompt, locked } = useAccountLines({
    now,
    // Its sign-in is saved on the account's page: that page opens at the step.
    link: (id) => {
      relay.setSetupId(id);
      open(id);
    },
  });
  // Until the first snapshot the board holds placeholders, not an empty Overview.
  if (relay.data === undefined)
    return (
      <div
        data-slot="provider-board-skeleton"
        aria-busy="true"
        className="grid gap-3 @2xl:grid-cols-3 @2xl:gap-16"
      >
        {[0, 1, 2].map((n) => (
          <Skeleton key={n} className="h-36" />
        ))}
      </div>
    );
  if (!views.length) return null;
  const usage = relay.data.usage ?? {};
  const app = relay.data.antigravity;
  const column = (view: ProviderView) => {
    const current = view.current && line(view.current);
    const others = view.accounts
      .filter((a) => a.id !== view.current?.id)
      .map((a, at) => ({ a, at, l: line(a) }))
      .sort(
        (x, y) =>
          Number(!!y.l.next) - Number(!!x.l.next) ||
          Number(y.l.asks) - Number(x.l.asks) ||
          x.at - y.at,
      );
    const shown =
      others.length > OTHERS_SHOWN + 1 ? others.slice(0, OTHERS_SHOWN) : others;
    const asked = view.accounts.map((a) => prompt(a)).find(Boolean);
    // Why the next account's switch is held, once under the accounts; it is on each button's title too.
    const held =
      view.id === "claude" && others.some((o) => o.l.next) ? locked : undefined;
    return (
      <section
        key={view.id}
        data-provider={view.id}
        aria-label={PROVIDER_NAMES[view.id]}
        className={cn(
          "relative grid min-w-0 grid-cols-[minmax(0,1fr)] content-start",
          // A line in the gap, between columns beside each other or above one under another.
          "border-t pt-6 first:border-t-0 first:pt-0 @2xl:border-t-0 @2xl:pt-0 @2xl:not-first:before:absolute @2xl:not-first:before:inset-y-0 @2xl:not-first:before:-left-(--half-gap) @2xl:not-first:before:w-px @2xl:not-first:before:bg-border",
          views.length === 1 &&
            others.length > 0 &&
            "@2xl:grid-cols-2 @2xl:gap-x-16",
        )}
      >
        <div className="grid grid-cols-[minmax(0,1fr)] content-start">
          <h2 className="mb-3 flex items-center gap-2 text-xs text-muted-foreground">
            <ProviderLogo provider={view.id} />
            {PROVIDER_NAMES[view.id]}
            {/* Closed, the Claude app uses no account: that is the state, before any limit. */}
            {view.id === "claude" && current && !relay.desktop?.running && (
              <span className="ms-auto">{t("common.claudeClosed")}</span>
            )}
          </h2>
          {current ? (
            <InUse line={current} now={now} />
          ) : (
            <p className="flex min-h-14 items-center text-sm text-muted-foreground">
              {noCurrent(view, t)}
            </p>
          )}
        </div>
        {(others.length > 0 || asked) && (
          <div
            className={cn(
              "@container/column mt-5 border-t pt-2",
              views.length === 1 && "@2xl:mt-0 @2xl:border-t-0 @2xl:pt-7",
            )}
          >
            {asked}
            {shown.map(({ a, l }) => (
              <Another key={a.id} line={l} now={now} />
            ))}
            {others.length > shown.length && (
              <a
                href="#/hesaplar"
                className="flex min-h-9.5 items-center rounded-xs text-xs text-muted-foreground outline-none hover:text-foreground focus-visible:ring-[3px] focus-visible:ring-ring/50"
              >
                {t("accounts.moreAccounts", {
                  count: others.length - shown.length,
                })}
              </a>
            )}
            {held && (
              <p
                data-slot="switch-reason"
                className="pt-1 text-xs text-muted-foreground"
              >
                {held}
              </p>
            )}
            {view.id === "antigravity" && handMove(view.accounts, view)}
          </div>
        )}
      </section>
    );
  };
  // Where Relay cannot move the Antigravity app (Windows, Linux) and the account it uses is nearly
  // spent: the steps to move it by hand to the roomiest other account, as the tray shows them.
  const handMove = (accounts: Account[], view: ProviderView) => {
    if ((view.head?.usedPercent ?? 0) < 90 || !app?.installed) return null;
    const roomiest = accounts
      .filter((a) => a.id !== view.current?.id)
      .map((a) => ({
        a,
        used: limitHeadline(usage[a.id], now)?.usedPercent ?? 100,
      }))
      .sort((x, y) => x.used - y.used)[0];
    if (
      !roomiest ||
      roomiest.used >= 90 ||
      antigravityAccountState(app, roomiest.a.id) !== "unavailable"
    )
      return null;
    return (
      <div className="pt-2">
        <AntigravitySteps target={roomiest.a} size="sm" />
      </div>
    );
  };
  return (
    <div
      data-slot="provider-board"
      data-density="reading"
      role="group"
      aria-label={t("accountsBoard.allAccounts")}
      onKeyDown={navigateAccounts}
      className={cn(
        "grid gap-y-6 [--half-gap:1.375rem] @2xl:gap-x-11 @4xl:[--half-gap:2rem] @4xl:gap-x-16",
        views.length === 2 && "@2xl:grid-cols-2",
        views.length > 2 && "@2xl:grid-cols-3",
      )}
    >
      {views.map(column)}
    </div>
  );
}
