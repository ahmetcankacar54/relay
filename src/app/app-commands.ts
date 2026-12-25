// What the command palette lists on every page: the app's own commands, its pages with the sections
// of Settings, and the accounts. The Sessions page's palette has the same (src/pages/Sessions.tsx).

import type { Locale, T } from "@/data/i18n";
import {
  commandShortcut,
  type CommandGroups,
  type CommandItem,
} from "@/sessions/lib/commands";
import { filterPalette } from "@/sessions/lib/palette";
import { filterAccounts } from "@/pages/accounts/accountLabels";
import type { Account } from "../../shared/types";
import {
  NAV_PAGES,
  SETTINGS_TABS,
  type Destination,
  type SettingsTab,
} from "./routes";
import { PAGE_NAMES } from "./page-names";

/** At most this many accounts show. */
const ACCOUNT_MAX = 8;

export interface AppCommandsInput {
  /** The typed words. */
  query: string;
  t: T;
  language: Locale;
  mac: boolean;
  accounts: readonly Account[];
  /** Whether the Claude app can be moved to an account now. */
  canSwitchTo: (account: Account) => boolean;
  /** A Settings section's name. */
  sectionName: (tab: SettingsTab) => string;
  go: (page: Destination) => void;
  onAccount: (id: string) => void;
  /** Why no account can be added now; the command then says so and does nothing. */
  addBlocked?: string;
  onAddAccount: () => void;
  onRefresh: () => void;
  /** Asks first, as every other Switch does. */
  onSwitch: (account: Account) => void;
}

/**
 * With nothing typed, the commands and the pages. Typed words also find the sections of Settings,
 * the accounts (as the Accounts page's search does) and the switch to each that can be switched to.
 *
 * What leads to another place moves the focus: given back to where it was, it would stand on what was
 * left, and on a section's name in Settings it would open that section again.
 */
export function appCommands({
  query,
  t,
  language,
  mac,
  accounts,
  canSwitchTo,
  sectionName,
  go,
  onAccount,
  addBlocked,
  onAddAccount,
  onRefresh,
  onSwitch,
}: AppCommandsInput): CommandGroups {
  const typed = query.trim().length > 0;
  const add = t("common.addAccount");
  const refresh = t("common.refreshLimits");
  const commands: CommandItem[] = [
    {
      key: "add-account",
      label: add,
      words: [add],
      detail: addBlocked,
      inert: addBlocked !== undefined,
      movesFocus: true,
      run: onAddAccount,
    },
  ];
  if (accounts.length > 0)
    commands.push({
      key: "refresh",
      label: refresh,
      words: [refresh],
      shortcut: commandShortcut("R", mac),
      run: onRefresh,
    });
  if (typed)
    for (const account of accounts.filter(canSwitchTo)) {
      const label = t("accountList.switchTo2", { accountName: account.name });
      commands.push({
        key: `switch:${account.id}`,
        label,
        words: [label],
        movesFocus: true,
        run: () => onSwitch(account),
      });
    }

  const settings = t(PAGE_NAMES.ayarlar);
  const pages: CommandItem[] = NAV_PAGES.map((page, index) => {
    const label = t(PAGE_NAMES[page]);
    return {
      key: `page:${page}`,
      label,
      words: [label],
      // As the pages' own keys (`shortcutPage`): in the sidebar's order, a comma for Settings.
      shortcut: commandShortcut(
        page === "ayarlar" ? "," : String(index + 1),
        mac,
      ),
      movesFocus: true,
      run: () => go(page),
    };
  });
  if (typed)
    for (const tab of SETTINGS_TABS) {
      const label = sectionName(tab);
      pages.push({
        key: `settings:${tab}`,
        label,
        words: [label, `${settings} ${label}`],
        detail: settings,
        movesFocus: true,
        run: () => go(`ayarlar/${tab}`),
      });
    }

  return {
    commands: filterPalette(commands, query),
    pages: filterPalette(pages, query),
    accounts: typed
      ? filterAccounts([...accounts], query, "all", language)
          .slice(0, ACCOUNT_MAX)
          .map((account) => ({
            key: `account:${account.id}`,
            label: account.name,
            words: [],
            provider: account.provider ?? "claude",
            movesFocus: true,
            run: () => onAccount(account.id),
          }))
      : [],
  };
}
