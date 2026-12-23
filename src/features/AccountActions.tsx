import { Fragment, type MouseEvent } from "react";
import {
  AppWindow,
  ArrowLeftRight,
  ArrowUpRight,
  Globe2,
  KeyRound,
  Monitor,
  Pencil,
  RefreshCw,
  Trash2,
  X,
  type LucideIcon,
} from "lucide-react";
import { Badge } from "@/components/ui/badge";
import {
  DropdownMenuItem,
  DropdownMenuSeparator,
} from "@/components/ui/dropdown-menu";
import type { Language, T } from "@/data/i18n";
import { keychainWords } from "@/data/platform";
import type { Relay } from "@/data/relay-context";
import { limitFull, pendingFlow, windowAccounts } from "@/data/selectors";
import { isClaudeAccount, renewalIssue } from "@/lib/account-health";
import { fullLimitNote } from "@/lib/account-row";
import { cn } from "@/lib/utils";
import { offerAfter, type PrankApi } from "@/pranks/PrankStage";
import type { Account } from "../../shared/types";

/**
 * Says an account runs in its own Claude window, beside the main Claude. `compact`, in a list, shows
 * the icon alone, so a narrow row keeps the account's name.
 */
export function WindowBadge({
  t,
  compact = false,
}: {
  t: T;
  compact?: boolean;
}) {
  const label = t("accountsTable.separateWindow");
  return (
    <Badge
      variant="outline"
      data-slot="window-badge"
      className={cn("shrink-0 gap-1 text-2xs", compact ? "px-1" : "px-1.5")}
      title={t("accountsTable.openInASeparateClaudeWindow")}
    >
      <AppWindow className="size-3" />
      {compact ? <span className="sr-only">{label}</span> : label}
    </Badge>
  );
}

export interface RowAction {
  key:
    | "switch"
    | "open"
    | "window"
    | "window-show"
    | "window-close"
    | "cli"
    | "renew"
    | "desktop-reconnect"
    | "desktop-link"
    | "refresh"
    | "edit"
    | "remove";
  label: string;
  icon: LucideIcon;
  disabled: boolean;
  run: () => void;
  /** Said under the label: why the item is disabled, or what to know before choosing it. */
  note?: string;
  /** "warn": a switch to an account whose limit is full; "destructive": the removal. */
  tone?: "warn" | "destructive";
}

/** Menu items for an account row, in display order. Pure so it can be tested. */
export function rowActions(
  a: Account,
  relay: Relay,
  t: T,
  language: Language,
  link: (id: string) => void = () => {},
  options: {
    /** Asks to remove the account (the confirmation dialog). */
    remove?: (id: string) => void;
    /** Opens the account's name, type and group for editing. */
    edit?: (id: string) => void;
    now?: number;
  } = {},
): RowAction[] {
  const { desktop, desktopBusy, pendingDesktop } = relay;
  const { now = Date.now() } = options;
  const isActive = a.id === relay.active?.id;
  const switchBlocked =
    desktopBusy || !!pendingDesktop || !!desktop?.recoveryRequired;
  const authFlow = relay.data?.authFlows.find((f) => f.accountId === a.id);
  // A full account can still be switched to; the item is tinted and says when it opens.
  const full = limitFull(relay.data?.usage[a.id], now);
  const windows = relay.data?.windows;
  // Its own window holds its sign-in: the main Claude cannot take it over until it closes.
  const inWindow = windowAccounts(relay.data).has(a.id);
  const windowNote = t("accountsTable.closeItsSeparateWindowFirst");
  const items: RowAction[] = [];
  // Codex and Antigravity accounts feed the gateway: the Claude app, its windows and Claude Code sign-in do not apply.
  const claude = isClaudeAccount(a);
  if (claude && a.desktop && !isActive)
    items.push({
      key: "switch",
      label: t("common.switch"),
      icon: ArrowLeftRight,
      disabled: switchBlocked || inWindow,
      run: () => relay.requestDesktop(a, "switch"),
      ...(inWindow
        ? { note: windowNote }
        : full && {
            tone: "warn" as const,
            note: fullLimitNote(
              full.availableAt,
              t,
              language,
              relay.settings.planning.timeZone,
              now,
            ),
          }),
    });
  // An open window can always be brought forward or closed, even once the feature is turned off.
  if (
    claude &&
    a.desktop &&
    !isActive &&
    windows?.supported &&
    (windows.enabled || inWindow)
  )
    items.push(
      ...(inWindow
        ? [
            {
              key: "window-show" as const,
              label: t("accountsTable.bringItsWindowForward"),
              icon: AppWindow,
              disabled: false,
              run: () =>
                void relay.action(`window:${a.id}`, () =>
                  relay.api.openWindow(a.id),
                ),
            },
            {
              key: "window-close" as const,
              label: t("accountsTable.closeItsWindow"),
              icon: X,
              disabled: desktopBusy,
              run: () =>
                void relay.action(`window:${a.id}`, () =>
                  relay.api.closeWindow(a.id),
                ),
            },
          ]
        : [
            {
              key: "window" as const,
              label: t("accountsTable.openInASeparateWindow"),
              icon: AppWindow,
              disabled: switchBlocked,
              run: () =>
                void relay.action(`window:${a.id}`, () =>
                  relay.api.openWindow(a.id),
                ),
            },
          ]),
    );
  if (claude && a.desktop && isActive)
    items.push({
      key: "open",
      label: t("accountsTable.openTheClaudeApp"),
      icon: ArrowUpRight,
      disabled: switchBlocked,
      run: () =>
        void relay.action(`open:${a.id}`, () => relay.api.openDesktop()),
    });
  if (claude)
    items.push({
      key: "cli",
      label: a.auth?.email
        ? t("common.renewUsageSignIn")
        : t("common.signInToReadUsage"),
      icon: Globe2,
      disabled: !!relay.busy || pendingFlow(authFlow),
      run: () => void relay.startCli(a),
    });
  // Only a refresh that may prompt clears these, so it is its own item, apart from "Refresh limits".
  const renewal = renewalIssue(relay.data?.usage[a.id]);
  if (claude && renewal)
    items.push({
      key: "renew",
      label:
        renewal === "keychain-locked"
          ? keychainWords(relay.data?.diagnostics?.platform, t).allow
          : t("common.allowRenewal"),
      icon: KeyRound,
      disabled: relay.usageBusy.has(a.id),
      run: () => void relay.refreshUsage(a, true),
    });
  if (claude)
    items.push(
      a.desktop
        ? {
            key: "desktop-reconnect",
            label: t("accountsTable.renewClaudeAppSignIn"),
            icon: Monitor,
            disabled: desktopBusy || !!pendingDesktop || inWindow,
            ...(inWindow && { note: windowNote }),
            run: () => relay.requestDesktop(a, "reconnect"),
          }
        : {
            key: "desktop-link",
            label: t("common.saveClaudeAppSignIn"),
            icon: Monitor,
            disabled:
              desktopBusy ||
              !desktop?.available ||
              !!pendingDesktop ||
              !!desktop?.recoveryRequired,
            run: () => link(a.id),
          },
    );
  items.push({
    key: "refresh",
    label: t("common.refreshLimits"),
    icon: RefreshCw,
    disabled: relay.usageBusy.has(a.id),
    run: () => void relay.refreshUsage(a),
  });
  if (options.edit)
    items.push({
      key: "edit",
      label: t("accountsTable.editNameAndType"),
      icon: Pencil,
      disabled: !!relay.busy,
      run: () => options.edit?.(a.id),
    });
  // Main refuses the same; the menu says why before it is chosen.
  const running = relay.data?.runs?.some(
    (r) => r.accountId === a.id && r.status === "running",
  );
  const removeBlock = isActive
    ? t("accountsTable.switchToAnotherAccountFirst")
    : inWindow
      ? t("accountsTable.closeItsSeparateWindowFirst")
      : pendingDesktop?.id === a.id
        ? t("accountsTable.finishOrCancelItsClaudeApp")
        : pendingFlow(authFlow)
          ? t("accountsTable.finishOrCancelItsUsageSign")
          : running
            ? t("accountsTable.stopItsActiveSessionFirst")
            : desktopBusy
              ? t("accountsTable.aClaudeAppActionIsIn")
              : undefined;
  items.push({
    key: "remove",
    label: t("accountsTable.removeAccount"),
    icon: Trash2,
    tone: "destructive",
    disabled: !!removeBlock,
    ...(removeBlock && { note: removeBlock }),
    run: () => options.remove?.(a.id),
  });
  return items;
}

/**
 * The ⋯ menu's items, for the table row and the account page alike: the sign-in items, then
 * Refresh limits and the removal, each after a separator. A note goes under its label.
 */
export function RowActionItems({
  actions,
  prank,
}: {
  actions: RowAction[];
  prank: PrankApi;
}) {
  return actions.map(
    ({ key, label, icon: Icon, disabled, run, note, tone }) => (
      <Fragment key={key}>
        {(key === "refresh" || key === "remove") && <DropdownMenuSeparator />}
        <DropdownMenuItem
          disabled={disabled}
          variant={tone === "destructive" ? "destructive" : "default"}
          data-tone={tone}
          className={cn(
            tone === "warn" &&
              "text-warn-foreground focus:text-warn-foreground",
          )}
          {...itemHandlers({ key, disabled, run }, prank)}
        >
          <Icon className={cn(tone === "warn" && "text-warn")} />
          {note ? (
            <span className="grid">
              <span>{label}</span>
              <span className="text-xs text-muted-foreground">{note}</span>
            </span>
          ) : (
            label
          )}
        </DropdownMenuItem>
      </Fragment>
    ),
  );
}

/**
 * What choosing a menu item does. Every item runs from `onSelect`, except the switch: Radix runs an
 * item's own `onClick` before its `onSelect`, so a click that only offered the prank would offer
 * before it switched. The switch item therefore switches from its click, through `offerAfter`, which
 * runs it first and offers after. Radix sends a mouse click, Enter and Space, and a release over the
 * item all through that click, and still closes the menu once it has run.
 */
export function itemHandlers(
  { key, disabled, run }: Pick<RowAction, "key" | "disabled" | "run">,
  prank: PrankApi,
): {
  onSelect?: () => void;
  onClick?: (event: MouseEvent<Element>) => void;
} {
  if (key !== "switch") return { onSelect: run };
  // A disabled switch item does nothing: it neither switches nor offers.
  if (disabled) return {};
  return { onClick: (e) => offerAfter(prank, "nibble-cursor", e, run) };
}
