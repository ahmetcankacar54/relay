import { Fragment, useState, type ReactNode } from "react";
import { MoreHorizontal } from "lucide-react";
import { AccountNotice, AccountRow } from "@/components/AccountRow";
import { StepButton } from "@/components/StepButton";
import { Button } from "@/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { useI18n, type T } from "@/data/i18n";
import { useRelay } from "@/data/relay-context";
import { pendingFlow, windowAccounts } from "@/data/selectors";
import { accountHealth, type AccountHealth } from "@/lib/account-health";
import {
  accountLimits,
  limitWhen,
  limitWords,
  type AccountLimitView,
} from "@/lib/account-limits";
import { nextAccounts, type NextAccount } from "@/lib/next-account";
import { blockReason, desktopBlock } from "@/lib/onboarding";
import { inUseIds } from "@/lib/provider-view";
import { formatRelative } from "@/lib/time";
import { usePrank } from "@/pranks/PrankStage";
import { freshUsage } from "../../shared/usage";
import type { Account, AccountUsage } from "../../shared/types";
import { accountProvider } from "../pages/accounts/accountLabels";
import {
  itemHandlers,
  RowActionItems,
  rowActions,
  WindowBadge,
  type RowAction,
} from "./AccountActions";
import { AccountDetails, hasLimits } from "./AccountDetails";
import {
  AntigravityAction,
  AntigravityPrompt,
  antigravityAccountState,
  type AntigravityAsk,
} from "./AntigravityAccount";
import { relayProviders } from "./Providers";

/** What a page says of one account: a line of a list, or the account in use drawn large. */
export interface AccountLine {
  account: Account;
  usage?: AccountUsage;
  health: AccountHealth;
  limits: AccountLimitView;
  /** An old reading: its figures are quieter, and `words` say when it was made. */
  old: boolean;
  /** When the limit resets or opens, how old the reading is, or why there is no figure. */
  words?: string;
  /** The words name what is wrong and no step mends it: they come before any figure. */
  said: boolean;
  tone?: "warn" | "crit";
  inUse: boolean;
  next?: NextAccount;
  /** The one step to take, and whether something asks for it or it only waits to be wanted. */
  step?: ReactNode;
  waits: boolean;
  /** The step mends the account (a sign-in, an old reading): it is listed before the healthy ones. */
  asks: boolean;
  actions: RowAction[];
}

/** A fix in one or two words; its menu item keeps the full label. */
function shortFix(key: RowAction["key"], t: T): string | undefined {
  if (key === "desktop-link") return t("common.saveSignIn");
  if (key === "cli") return t("common.connect");
  if (key === "renew") return t("accountsTable.renew");
  return undefined;
}

/**
 * Every account as the pages show it, by one set of rules: which limit counts, who is in use and who
 * comes next, what is wrong and the one step that mends it. `prompt` is what an Antigravity step asks
 * next, under its account.
 */
export function useAccountLines({
  now,
  link,
  remove,
  edit,
}: {
  now: number;
  /** Starts Desktop setup for an account that has no saved Desktop sign-in. */
  link: (id: string) => void;
  /** Asks to remove an account (the confirmation dialog). */
  remove?: (id: string) => void;
  /** Opens an account's name, type and group for editing. */
  edit?: (id: string) => void;
}) {
  const relay = useRelay();
  const prank = usePrank();
  const { t, language } = useI18n();
  const { data, desktop, active, settings } = relay;
  const [ask, setAsk] = useState<AntigravityAsk>();
  const antigravity = data?.antigravity;
  const views = relayProviders(relay, now);
  const inUse = inUseIds(views);
  const nexts = Object.values(nextAccounts(relay, views, now));
  const inWindows = windowAccounts(data);
  // Why no switch can start now, in the words of the add-account wizard's lock.
  const locked = blockReason(desktopBlock(relay), t);

  const line = (a: Account): AccountLine => {
    const usage = data?.usage[a.id];
    const waiting = pendingFlow(
      data?.authFlows?.find((f) => f.accountId === a.id),
    );
    const health = accountHealth(
      a,
      usage,
      {
        active: a.id === active?.id,
        desktopRunning: !!desktop?.running,
        waiting,
        platform: data?.diagnostics?.platform,
        language,
      },
      t,
    );
    const limits = accountLimits(usage, now);
    const next = nexts.find((n) => n.id === a.id);
    const actions = rowActions(a, relay, t, language, link, {
      remove,
      edit,
      now,
    });
    const old = !!usage && !!limits.shown && !freshUsage(usage, now);
    const wrong = health.tone !== "ok" && !health.limit;
    // First what mends the account, then a fresh reading of an old one, then the switch.
    const fix =
      wrong && health.fix
        ? actions.find((x) => x.key === health.fix)
        : undefined;
    const refresh =
      wrong &&
      !waiting &&
      !health.fix &&
      (usage?.stale || usage?.status === "error")
        ? actions.find((x) => x.key === "refresh")
        : undefined;
    // A step says what it mends. Without one (a browser approval, a pause, a signed-out account) the words do.
    const said = wrong && !fix && !refresh;
    const switchTo =
      !fix && !refresh && !inWindows.has(a.id)
        ? actions.find((x) => x.key === "switch")
        : undefined;
    const google =
      !fix && !refresh && a.provider === "antigravity"
        ? antigravityAccountState(antigravity, a.id)
        : undefined;
    const step = fix ? (
      <StepButton
        words={shortFix(fix.key, t) ?? fix.label}
        name={`${fix.label} · ${a.name}`}
        title={fix.label}
        disabled={fix.disabled}
        onClick={() => fix.run()}
      />
    ) : refresh ? (
      <StepButton
        words={t("accountsTable.refresh")}
        name={`${refresh.label} · ${a.name}`}
        title={refresh.label}
        disabled={refresh.disabled}
        onClick={() => refresh.run()}
      />
    ) : switchTo ? (
      <StepButton
        words={t("common.switch")}
        name={t("activeAccountCard.switchTo", { suggestionName: a.name })}
        // Why it cannot start now, or that the account's limit is full and when it opens.
        title={
          (switchTo.disabled ? locked : undefined) ??
          switchTo.note ??
          switchTo.label
        }
        strong={next?.due}
        disabled={switchTo.disabled}
        onClick={(e) => itemHandlers(switchTo, prank).onClick?.(e)}
      />
    ) : google === "saved" || google === "unsaved" ? (
      <AntigravityAction
        account={a}
        onAsk={setAsk}
        primary={next?.due}
        quiet="soft"
      />
    ) : undefined;
    const readAt = usage?.checkedAt;
    return {
      account: a,
      ...(usage ? { usage } : {}),
      health,
      limits,
      old,
      words:
        said || !limits.shown
          ? health.short
          : old
            ? readAt &&
              t("accountRow.read2", {
                age: formatRelative(readAt, now, language),
              })
            : limitWhen(
                limits.shown,
                now,
                t,
                language,
                settings.planning.timeZone,
              ),
      said,
      // A read that failed is quiet: offline, every account would shout, and its step says what to do.
      ...((said || (fix && !limits.shown)) &&
      (health.tone === "warn" || health.tone === "crit")
        ? { tone: health.tone }
        : {}),
      inUse: inUse.has(a.id),
      ...(next ? { next } : {}),
      ...(step ? { step } : {}),
      waits: !next && (!!switchTo || google === "saved"),
      asks: !!fix || !!refresh || google === "unsaved",
      actions,
    };
  };

  const promptOn = (id: string) =>
    ask
      ? ask.accountId === id
      : antigravity?.busy
        ? antigravity.signInFor === id ||
          (antigravity.busy === "switching" &&
            antigravity.result?.accountId === id)
        : antigravity?.result?.accountId === id;
  const prompt = (a: Account): ReactNode =>
    a.provider === "antigravity" && promptOn(a.id) ? (
      <AntigravityPrompt
        ask={ask}
        onClose={() => setAsk(undefined)}
        now={now}
        size="sm"
      />
    ) : null;

  /** The account as a line of an `AccountRows` list, with its menu. */
  const row = (a: Account, open: (id: string) => void): ReactNode => {
    const l = line(a);
    const asked = prompt(a);
    const { shown } = l.limits;
    return (
      // One key for the line and its question: accounts that change places keep the focus and an open card.
      <Fragment key={a.id}>
        <AccountRow
          name={a.name}
          provider={accountProvider(a)}
          tags={inWindows.has(a.id) && <WindowBadge t={t} compact />}
          onOpen={() => open(a.id)}
          state={l.inUse ? t("accountStatus.inUse") : undefined}
          step={l.step}
          waits={l.waits}
          limit={shown}
          words={
            shown && !l.old && !l.said ? limitWords(shown, l.words) : l.words
          }
          tone={l.tone}
          faded={l.old}
          details={
            hasLimits(l.usage) && (
              <AccountDetails account={a} usage={l.usage} now={now} />
            )
          }
          data={{ "data-account": a.id }}
          end={
            <DropdownMenu>
              <DropdownMenuTrigger asChild>
                <Button
                  variant="ghost"
                  size="icon-sm"
                  className="text-muted-foreground opacity-0 transition-opacity group-hover/row:opacity-100 focus-visible:opacity-100 data-[state=open]:opacity-100 [@media(hover:none)]:opacity-100"
                  aria-label={t("accountsTable.actions", { aName: a.name })}
                >
                  <MoreHorizontal />
                </Button>
              </DropdownMenuTrigger>
              <DropdownMenuContent align="end" data-density="compact">
                <RowActionItems actions={l.actions} prank={prank} />
              </DropdownMenuContent>
            </DropdownMenu>
          }
        />
        {asked && <AccountNotice>{asked}</AccountNotice>}
      </Fragment>
    );
  };

  return { views, inUse, line, row, prompt, locked };
}
