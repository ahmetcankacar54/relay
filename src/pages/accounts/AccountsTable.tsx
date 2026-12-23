import { AccountGroup, AccountRows } from "@/components/AccountRow";
import { useI18n } from "@/data/i18n";
import { useRelay } from "@/data/relay-context";
import { useExtensionStatus } from "@/data/useExtension";
import { useTerminalStatus } from "@/data/useTerminal";
import { useAccountLines } from "@/features/useAccountLines";
import type { Account } from "../../../shared/types";
import { groupAccounts, type AccountGroupBy, type AccountSort } from "./accountGroups";

/** Every account as a line, under whose accounts they are. */
export function AccountsTable({
  accounts,
  groupBy = "provider",
  sort = "default",
  collapsed = [],
  toggle,
  open,
  link,
  remove,
  edit,
}: {
  accounts: Account[];
  groupBy?: AccountGroupBy;
  sort?: AccountSort;
  /** Keys of the groups whose lines are closed. */
  collapsed?: readonly string[];
  /** Opens or closes a group; without it the names are not buttons. */
  toggle?: (key: string) => void;
  /** Opens the account's page. */
  open: (id: string) => void;
  /** Starts Desktop setup for an account that has no saved Desktop sign-in. */
  link: (id: string) => void;
  /** Asks to remove an account (the confirmation dialog). */
  remove?: (id: string) => void;
  /** Opens an account's name, type and group for editing. */
  edit?: (id: string) => void;
}) {
  const relay = useRelay();
  const { t, language } = useI18n();
  // Opening the list also checks the extension, so an account signed in to it gets linked.
  useExtensionStatus({ check: true });
  useTerminalStatus({ check: true });
  const now = Date.now();
  const { inUse, row } = useAccountLines({ now, link, remove, edit });
  const sections = groupAccounts(accounts, { by: groupBy, sort, usage: relay.data?.usage ?? {}, now, language, t, inUse });
  const labelled = groupBy !== "none";
  return (
    <AccountRows label={t("common.accounts")} slot="accounts-list" labelled={labelled}>
      {labelled
        ? sections.map((s) => (
            <AccountGroup
              key={s.key}
              id={`accounts-${s.key}`}
              provider={s.provider}
              name={s.label}
              count={s.accounts.length}
              open={!collapsed.includes(s.key)}
              onToggle={toggle && (() => toggle(s.key))}
            >
              {s.accounts.map((a) => row(a, open))}
            </AccountGroup>
          ))
        : sections.flatMap((s) => s.accounts).map((a) => row(a, open))}
    </AccountRows>
  );
}
