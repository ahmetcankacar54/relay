import { useState } from "react";
import type { Account } from "../../shared/types";
import type { StatisticsRange } from "../../shared/usage-statistics-view";
import type { TokenAgent } from "../../shared/token-usage-view";
import { historyIdentity } from "../../shared/usage-statistics";
import { Banner } from "@/components/Banner";
import { PageBody, PageFrame } from "@/app/PageFrame";
import { Card } from "@/components/ui/card";
import { Panda } from "@/components/Panda";
import { ToggleGroup, ToggleGroupItem } from "@/components/ui/toggle-group";
import { SectionHeading } from "@/components/SettingRow";
import { useI18n } from "@/data/i18n";
import { useRelay } from "@/data/relay-context";
import { agentOf } from "@/lib/agents";
import { formatPercent } from "@/lib/meter";
import type { PandaScene } from "@/mascot/scenes";
import { DailyChart } from "./usage/DailyChart";
import { LimitHits } from "./usage/LimitHits";
import { StatisticsHeader, agentsOf, type UsageFilter } from "./usage/StatisticsHeader";
import { SummaryTiles } from "./usage/SummaryTiles";
import { TokenUsage } from "./usage/TokenUsage";
import { LostFound } from "./usage/LostFound";
import { UsageHeatmap } from "./usage/UsageHeatmap";
import { WeeklyLimits } from "./usage/WeeklyLimits";
import {
  useUsageStatistics,
  type UsageStatisticsState,
} from "./usage/useUsageStatistics";

/** A card with one message instead of the statistics; the panda reflects the state. */
function StatisticsMessage({
  title,
  description,
  alert,
  scene,
}: {
  title: string;
  description: string;
  alert?: boolean;
  scene?: PandaScene;
}) {
  return (
    <Card padded role={alert ? "alert" : undefined}>
      <div className="flex items-center gap-4">
        {scene && <Panda scene={scene} size={72} playful />}
        <div className="min-w-0 flex-1">
          <SectionHeading title={title} description={description} />
        </div>
      </div>
    </Card>
  );
}

interface SectionProps {
  state: UsageStatisticsState;
  accounts: Account[];
  accountId?: string;
  /** Only this agent's accounts. */
  agent?: TokenAgent;
  zone: string;
}

/**
 * The statistics cards for a fetched view, or the state that replaces them.
 * A failed reload keeps the last view under a short alert.
 */
export function UsageStatisticsSection(props: SectionProps) {
  const { t } = useI18n();
  const { view, error } = props.state;
  if (error && !view)
    return (
      <StatisticsMessage
        alert
        scene="trouble"
        title={t("usage.cannotLoadTheStatistics")}
        description={error}
      />
    );
  if (!error) return <StatisticsContent {...props} />;
  return (
    <>
      <Banner tone="error" role="alert">
        <span>
          <b>
            {t("usage.cannotRefreshTheStatistics")}
          </b>{" "}
          {error}
        </span>
      </Banner>
      <StatisticsContent {...props} />
    </>
  );
}

/**
 * Every account's weeks and when a limit was full, whoever's it is; under them Claude's five-hour
 * periods, which its accounts are switched by.
 */
function StatisticsContent(props: SectionProps) {
  const { state, zone } = props;
  const { view, loading } = state;
  if (!view?.weekly) return <FiveHourStatistics {...props} />;
  return (
    <div className="grid gap-7" aria-busy={loading || undefined}>
      <WeeklyLimits history={view.weekly} range={view.range} zone={zone} />
      {/* Without a week to show, Claude's hits stand under its five-hour periods. */}
      {(view.weekly.accounts.length > 0 || !ofClaude(props)) && <LimitHits view={view} zone={zone} />}
      <FiveHourStatistics {...props} />
    </div>
  );
}

/** Whether the filter leaves any account of Claude's. */
const ofClaude = ({ accounts, accountId, agent }: Pick<SectionProps, "accounts" | "accountId" | "agent">) =>
  accountId === undefined
    ? agent === undefined || agent === "claude"
    : agentOf(accounts.find((a) => a.id === accountId) ?? {}) === "claude";

function FiveHourStatistics(props: SectionProps) {
  const { state, accounts, accountId, zone } = props;
  const { t } = useI18n();
  const { view, loading } = state;
  if (view && !ofClaude(props)) return null;
  const selected = accounts.find((a) => a.id === accountId);
  if (selected && ofClaude(props) && !historyIdentity(selected))
    return (
      <StatisticsMessage
        scene="lookout"
        title={t("usage.noUsageRecordForThisAccount")}
        description={t("usage.relayRecordsUsageAfterItReads")}
      />
    );
  if (!view)
    return (
      <StatisticsMessage
        scene={loading ? undefined : "lookout"}
        title={t("usage.statistics")}
        description={
          loading
            ? t("usage.relayLoadsTheStatistics")
            : t("usage.noStatistics")
        }
      />
    );
  if (view.status === "unavailable")
    return (
      <StatisticsMessage
        scene="trouble"
        title={t("usage.cannotReadTheUsageHistory")}
        description={t("usage.liveLimitsStillWork")}
      />
    );
  if (view.status === "empty")
    return (
      <StatisticsMessage
        scene="collecting"
        title={t("usage.noDataYet")}
        description={t("usage.relayCollectsStatisticsWhileItIs")}
      />
    );
  return (
    <div data-slot="five-hour-statistics" className="grid gap-7" aria-busy={loading || undefined}>
      <SummaryTiles view={view} />
      <DailyChart view={view} accounts={accounts} zone={zone} />
      {/* With the weeks of every agent shown, their hits stand under those. */}
      {!view.weekly?.accounts.length && <LimitHits view={view} zone={zone} />}
      <UsageHeatmap view={view} />
    </div>
  );
}

/** The Limits page: the statistics of its range and filter. */
function LimitsPage({ range, ...props }: Omit<SectionProps, "state"> & { range: StatisticsRange }) {
  const state = useUsageStatistics(range, props.accountId, props.agent);
  return <UsageStatisticsSection {...props} state={state} />;
}

/** Usage's three pages in the sidebar; each draws only its own section, so a token scan runs only on its page. */
export type UsageSection = "limits" | "tokens" | "lost";

/**
 * The range and account filter, shared by the limits and tokens pages and kept while the window is
 * open, so going from one page to the other keeps the same view.
 */
let lastFilter: { range: StatisticsRange; chosen: UsageFilter } = { range: 30, chosen: {} };

/**
 * The warning threshold as a segmented control, off while warnings are; Settings → Notifications
 * shows it. `short` drops the "kullanılınca" for a narrow row.
 */
export function WarningThreshold({
  labelledBy,
  short,
}: {
  labelledBy: string;
  short?: boolean;
}) {
  const { api, settings, busy, desktop, action } = useRelay();
  const { t, language } = useI18n();
  const disabled = !!busy || !!desktop?.busy;
  return (
    <ToggleGroup
      type="single"
      variant="outline"
      size="sm"
      aria-labelledby={labelledBy}
      value={String(settings.usageWarningPercent)}
      disabled={disabled || !settings.usageWarnings}
      onValueChange={(v) =>
        v &&
        void action("settings", () =>
          api.updateSettings({
            usageWarningPercent: Number(
              v,
            ) as typeof settings.usageWarningPercent,
          }),
        )
      }
    >
      {[80, 90, 95].map((n) => (
        <ToggleGroupItem key={n} value={String(n)}>
          {short
            ? formatPercent(n, language)
            : t("usage.atUsed", { percent: formatPercent(n, language) })}
        </ToggleGroupItem>
      ))}
    </ToggleGroup>
  );
}

/**
 * One of Usage's pages: the limit statistics, the token counts, or the panda's pin collection. The
 * range and account filter belong to the first two and show only there.
 */
export function Usage({ section = "limits" }: { section?: UsageSection }) {
  const { accounts, settings } = useRelay();
  const { t } = useI18n();
  const [range, setRangeState] = useState<StatisticsRange>(lastFilter.range);
  const [chosen, setChosenState] = useState<UsageFilter>(lastFilter.chosen);
  const setRange = (next: StatisticsRange) => {
    lastFilter = { ...lastFilter, range: next };
    setRangeState(next);
  };
  const setChosen = (next: UsageFilter) => {
    lastFilter = { ...lastFilter, chosen: next };
    setChosenState(next);
  };
  // A deleted account falls back to all accounts, and so does an agent that is no choice any more:
  // it has none left, or is the only one.
  const agents = agentsOf(accounts);
  const filter: UsageFilter = accounts.some((a) => a.id === chosen.accountId)
    ? { accountId: chosen.accountId }
    : chosen.agent && agents.length > 1 && agents.includes(chosen.agent)
      ? { agent: chosen.agent }
      : {};
  const filtered = section === "limits" || section === "tokens";
  const title =
    section === "tokens"
      ? t("usage.tokensAndCost")
      : section === "lost"
        ? t("usage.pins")
        : t("usage.limitHistory");
  return (
    <PageFrame
      title={title}
      actions={
        filtered ? (
          <StatisticsHeader
            range={range}
            onRange={setRange}
            filter={filter}
            onFilter={setChosen}
            accounts={accounts}
          />
        ) : undefined
      }
    >
      <PageBody className="pb-5">
        {/* History only: today's limits of every account are on the Overview. */}
        {section === "limits" && (
          <LimitsPage
            accounts={accounts}
            {...filter}
            range={range}
            zone={settings.planning.timeZone}
          />
        )}
        {section === "tokens" && <TokenUsage range={range} {...filter} />}
        {section === "lost" && <LostFound />}
      </PageBody>
    </PageFrame>
  );
}
