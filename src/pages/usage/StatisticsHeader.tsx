import type { TokenAgent } from "../../../shared/token-usage-view";
import type { Account } from "../../../shared/types";
import type { StatisticsRange } from "../../../shared/usage-statistics-view";
import { OptionSelect } from "@/components/SettingRow";
import { ToggleGroup, ToggleGroupItem } from "@/components/ui/toggle-group";
import { useI18n } from "@/data/i18n";
import { AGENT_NAMES, agentOf } from "@/lib/agents";
import { TOKEN_AGENTS } from "../../../shared/token-usage-view";

const RANGES: StatisticsRange[] = [7, 30, 90];
const ALL = "all";

/** What the usage pages are narrowed to: one account, or every account of one agent. */
export interface UsageFilter {
  accountId?: string;
  agent?: TokenAgent;
}

/** Whether `value` names an agent rather than an account. */
const isAgent = (value: string): value is TokenAgent =>
  (TOKEN_AGENTS as string[]).includes(value);

/** The agents that have accounts; one of several can be chosen. */
export const agentsOf = (accounts: Account[]) =>
  TOKEN_AGENTS.filter((agent) => accounts.some((a) => agentOf(a) === agent));

/**
 * The accounts to choose from: with those of more than one agent each stands under its agent, which
 * can be chosen too.
 */
function choices(accounts: Account[]) {
  const agents = agentsOf(accounts);
  const option = (a: Account, indent = false) => ({ value: a.id, label: a.name, indent });
  if (agents.length < 2) return accounts.map((a) => option(a));
  return [
    ...agents.flatMap((agent) => [
      { value: agent as string, label: AGENT_NAMES[agent] },
      ...accounts.filter((a) => agentOf(a) === agent).map((a) => option(a, true)),
    ]),
    ...accounts.filter((a) => agentOf(a) === undefined).map((a) => option(a)),
  ];
}

/** Period (7/30/90 days) and the account or agent the statistics are of. */
export function StatisticsHeader({
  range,
  onRange,
  filter,
  onFilter,
  accounts,
}: {
  range: StatisticsRange;
  onRange: (range: StatisticsRange) => void;
  filter: UsageFilter;
  onFilter: (filter: UsageFilter) => void;
  accounts: Account[];
}) {
  const { t } = useI18n();
  return (
    <div className="flex flex-wrap items-center gap-2">
      <ToggleGroup
        type="single"
        variant="outline"
        size="sm"
        aria-label={t("statisticsHeader.range")}
        value={String(range)}
        onValueChange={(v) => v && onRange(Number(v) as StatisticsRange)}
      >
        {RANGES.map((n) => (
          <ToggleGroupItem key={n} value={String(n)}>
            {t("statisticsHeader.days", { n })}
          </ToggleGroupItem>
        ))}
      </ToggleGroup>
      <label htmlFor="usage-account" className="sr-only">
        {t("common.account")}
      </label>
      <OptionSelect
        id="usage-account"
        value={filter.accountId ?? filter.agent ?? ALL}
        options={[{ value: ALL, label: t("statisticsHeader.allAccounts") }, ...choices(accounts)]}
        onChange={(v) => onFilter(v === ALL ? {} : isAgent(v) ? { agent: v } : { accountId: v })}
        className="max-w-56"
      />
    </div>
  );
}
