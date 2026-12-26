import { localDate } from "../../../shared/planning";
import type { Account } from "../../../shared/types";
import type { UsageStatisticsView } from "../../../shared/usage-statistics-view";
import { PageSection } from "@/components/PageSection";
import { useI18n } from "@/data/i18n";
import { formatPercent } from "@/lib/meter";
import { DailyTrend } from "./DailyTrend";
import { formatDay, formatDayLong, formatNumber, formatPeriods, rowKey, rowName, type StatisticsRow } from "./format";

/** The plan's name; a Team plan also shows the capacity weight it is counted with. */
function planName(row: StatisticsRow, accounts: Account[]) {
  if (!row.plan) return;
  const planning = accounts.find((a) => a.id === row.accountId)?.planning;
  return planning?.plan === "team" ? `${row.plan} · ${planning.capacityWeight}` : row.plan;
}

/**
 * Full 5-hour periods used per local day, marked on days with a limit hit; pointing at a day details
 * it. Under the total each account has its curve, the periods it used, its share of them (by plan),
 * how full its finished ones got and the days it sat idle.
 */
export function DailyChart({
  view,
  accounts,
  zone,
}: {
  view: UsageStatisticsView;
  accounts: Account[];
  zone: string;
}) {
  const { t, language } = useI18n();
  const percent = (value: number | undefined) => formatPercent(value, language);
  // The other agents' hits are listed with these accounts', but fell in no period of theirs.
  const own = new Set(view.accounts.map(rowKey));
  const hitDays = new Set(
    view.hits
      .filter((hit) => own.has(rowKey(hit)))
      .map((hit) => localDate(Date.parse(hit.at), zone)),
  );
  // Unweighted periods; a view from an older main without them keeps Pro units.
  const days = view.daily.map((day) => {
    const values = day.periods ?? day.byAccount;
    return {
      date: day.date,
      total: Object.values(values).reduce((a, b) => a + b, 0),
      parts: view.accounts
        .map((row) => ({ key: rowKey(row), name: rowName(row, t), value: values[rowKey(row)] ?? 0 }))
        .filter((part) => part.value > 0),
    };
  });
  const series = view.accounts.map((row) => {
    const key = rowKey(row);
    const used = days.reduce((sum, day) => sum + (day.parts.find((p) => p.key === key)?.value ?? 0), 0);
    return {
      key,
      name: [rowName(row, t), planName(row, accounts)].filter(Boolean).join(" · "),
      total: formatNumber(used, language),
      cells: [
        percent(row.share),
        percent(row.averageFill),
        t("accountBalance.days", { rowIdleDays: row.idleDays }),
      ],
    };
  });
  return (
    <PageSection title={t("dailyChart.daily")} slot="daily-chart">
      <div className="grid gap-2">
        <DailyTrend
          slot="daily-trend"
          days={days.map((day) => ({
            date: day.date,
            total: day.total,
            hit: hitDays.has(day.date) && day.total > 0,
            values: Object.fromEntries(day.parts.map((part) => [part.key, part.value])),
          }))}
          groups={[{ key: "accounts", name: "", total: "", series }]}
          columns={[
            t("summaryTiles.used"),
            t("accountBalance.share"),
            t("accountBalance.avgFill"),
            t("accountBalance.idle"),
          ]}
          totalLabel={t("dailyChart.limit")}
          tickDay={(d) => formatDay(d, language)}
          tickValue={(v) => formatNumber(v, language)}
          axisWidth={44}
          tooltip={(date) => {
            const day = days.find((d) => d.date === date);
            if (!day) return null;
            return (
              <div className="grid min-w-44 gap-1 rounded-lg border bg-popover px-3 py-2 text-xs text-popover-foreground shadow-md">
                <div className="font-semibold">
                  {formatDayLong(day.date, language)}
                  {hitDays.has(day.date) && <span className="font-normal text-crit"> · ▲ {t("dailyChart.limitHit")}</span>}
                </div>
                <div className="flex items-baseline justify-between gap-4 border-b pb-1">
                  <span className="text-muted-foreground">{t("common.total")}</span>
                  <b className="tabular-nums">{formatNumber(day.total, language)}</b>
                </div>
                <ul className="grid gap-1">
                  {day.parts.map((part) => (
                    <li key={part.key} className="flex items-center gap-2">
                      <span className="min-w-0 flex-1 truncate text-muted-foreground">{part.name}</span>
                      <span className="tabular-nums">{formatNumber(part.value, language)}</span>
                    </li>
                  ))}
                </ul>
              </div>
            );
          }}
        />
        {view.insight && (
          <p className="border-t pt-2 text-sm text-muted-foreground">{t(view.insight.id, view.insight.params)}</p>
        )}
        {/* The same days as a list, for screen readers and as the chart's table view. */}
        <ul className="sr-only" aria-label={t("dailyChart.dailyValues")}>
          {days.map((day) => (
            <li key={day.date}>
              {t("dailyChart.dayValue", { day: formatDayLong(day.date, language), value: formatPeriods(day.total, language, t), hit: hitDays.has(day.date) ? "yes" : "no" })}
            </li>
          ))}
        </ul>
      </div>
    </PageSection>
  );
}
