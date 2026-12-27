import { ProviderLogo } from "@/components/ProviderLogo";
import { PageSection } from "@/components/PageSection";
import { useI18n } from "@/data/i18n";
import { AGENT_NAMES } from "@/lib/agents";
import { formatPercent } from "@/lib/meter";
import { cn } from "@/lib/utils";
import { FORMAT_LOCALE } from "../../../shared/i18n/locales";
import { localDate, wallTimeOrNext } from "../../../shared/planning";
import { TOKEN_AGENTS } from "../../../shared/token-usage-view";
import type {
  LimitWeek,
  WeeklyHistory,
  WeeklyLimits,
} from "../../../shared/usage-statistics-view";
import { formatDay } from "./format";

const DAY_MS = 86_400_000;
/** The dates under the weeks stand this many days apart, for a range of so many days. */
const TICK_DAYS: Record<number, number> = { 7: 1, 30: 7, 90: 21 };

/**
 * Dates (`YYYY-MM-DD` in `zone`) from the range's end back, as shares of its width; the first keeps
 * clear of the edge.
 */
export function weekTicks(
  from: number,
  now: number,
  range: number,
  zone: string,
): { at: number; date: string }[] {
  const step = TICK_DAYS[range] ?? 7;
  const today = Date.parse(`${localDate(now, zone)}T00:00:00Z`);
  const clock = new Intl.DateTimeFormat("en-GB", {
    hour: "2-digit",
    minute: "2-digit",
    timeZone: zone,
  });
  const ticks = [];
  const first = from + (step * DAY_MS) / 3;
  for (let back = step; now - back * DAY_MS > first; back += step) {
    // The same time of day so many dates ago: where the clocks changed a day is not 24 hours long.
    const date = new Date(today - back * DAY_MS).toISOString().slice(0, 10);
    const time =
      wallTimeOrNext(date, clock.format(now), zone) ?? now - back * DAY_MS;
    ticks.unshift({ at: (time - from) / (now - from), date });
  }
  return ticks;
}

/** One week: a meter as long as it lasted, filled as far as the limit was used; red once it was full. */
function Week({
  week,
  from,
  now,
  text,
}: {
  week: LimitWeek;
  from: number;
  now: number;
  text: string;
}) {
  const start = Math.max(from, Date.parse(week.from));
  const end = Math.min(now, Date.parse(week.to));
  const share = (time: number) => ((time - from) / (now - from)) * 100;
  if (end <= start) return null;
  const full = week.fullAt !== undefined;
  return (
    <span
      data-slot="limit-week"
      data-full={full || undefined}
      title={text}
      className="absolute inset-y-0 flex items-center px-0.5"
      style={{
        insetInlineStart: `${share(start)}%`,
        width: `${share(end) - share(start)}%`,
      }}
    >
      <span
        aria-hidden="true"
        className="h-1.5 w-full overflow-hidden rounded-full bg-track"
      >
        <span
          className={cn(
            "block h-full rounded-full",
            full ? "bg-crit" : "bg-meter",
          )}
          style={{ width: `${Math.min(100, week.percent)}%` }}
        />
      </span>
    </span>
  );
}

/**
 * How full every account's weekly limit got, week by week over the range: a meter for each week as
 * long as it lasted, whoever's it is. The agents' accounts stand under their names.
 */
export function WeeklyLimits({
  history,
  range,
  zone,
  now = Date.now(),
}: {
  history: WeeklyHistory;
  range: number;
  zone: string;
  now?: number;
}) {
  const { t, language } = useI18n();
  const from = Date.parse(history.from);
  const day = new Intl.DateTimeFormat(FORMAT_LOCALE[language], {
    day: "numeric",
    month: "short",
    timeZone: zone,
  });
  const at = new Intl.DateTimeFormat(FORMAT_LOCALE[language], {
    day: "numeric",
    month: "short",
    hour: "2-digit",
    minute: "2-digit",
    timeZone: zone,
  });
  const weekText = (week: LimitWeek) =>
    [
      t("weeklyLimits.week", {
        from: day.format(Date.parse(week.from)),
        to: day.format(Date.parse(week.to)),
        percent: formatPercent(week.percent, language),
      }),
      week.fullAt &&
        t("weeklyLimits.fullAt", { time: at.format(Date.parse(week.fullAt)) }),
      week.open && t("limitHits.ongoing"),
    ]
      .filter(Boolean)
      .join(" · ");
  const groups = TOKEN_AGENTS.map((agent) => ({
    agent,
    rows: history.accounts.filter((row) => (row.agent ?? "claude") === agent),
  })).filter((group) => group.rows.length > 0);
  const row = (limits: WeeklyLimits) => {
    const name = limits.pool ? `${limits.name} · ${limits.pool}` : limits.name;
    return (
      <li
        key={`${limits.accountId}-${limits.pool ?? ""}`}
        data-slot="weekly-limits-row"
        className="col-span-full grid min-h-9 grid-cols-subgrid items-center"
      >
        {/* Two pools of one account differ in their names alone: in a narrow page the account's gives way. */}
        <span className="flex min-w-0 whitespace-pre" title={name}>
          <span className="min-w-0 truncate">{limits.name}</span>
          {limits.pool && (
            <span className="shrink-0 text-muted-foreground">
              {" "}
              · {limits.pool}
            </span>
          )}
        </span>
        <span className="relative h-full">
          {limits.weeks.map((week) => (
            <Week
              key={week.from}
              week={week}
              from={from}
              now={now}
              text={weekText(week)}
            />
          ))}
        </span>
        <span className="text-end font-medium tabular-nums">
          {limits.average === undefined ? (
            <span className="font-normal text-muted-foreground">—</span>
          ) : (
            formatPercent(limits.average, language)
          )}
        </span>
        {/* The same weeks in words, for screen readers. */}
        <ul className="sr-only">
          {limits.weeks.map((week) => (
            <li key={week.from}>{weekText(week)}</li>
          ))}
        </ul>
      </li>
    );
  };
  return (
    <PageSection
      title={t("weeklyLimits.weeklyLimits")}
      slot="weekly-limits"
      info={t("weeklyLimits.howItWorks")}
    >
      {groups.length === 0 ? (
        <p className="text-sm text-muted-foreground">
          {t("weeklyLimits.noneRead")}
        </p>
      ) : (
        <div className="grid grid-cols-[minmax(0,11rem)_minmax(0,1fr)_auto] gap-x-4 text-sm @4xl:grid-cols-[8.5rem_fit-content(18rem)_minmax(0,1fr)_auto] @4xl:gap-x-5">
          <div
            aria-hidden="true"
            className="col-span-full grid grid-cols-subgrid text-xs text-muted-foreground"
          >
            <span className="col-start-3 text-end @4xl:col-start-4">
              {t("weeklyLimits.average")}
            </span>
          </div>
          {groups.map((group) => (
            <section
              key={group.agent}
              aria-label={AGENT_NAMES[group.agent]}
              className="col-span-full grid grid-cols-subgrid border-t py-1"
            >
              <span className="col-span-full flex h-9 items-center gap-2 font-medium @4xl:col-span-1">
                <ProviderLogo provider={group.agent} />
                {AGENT_NAMES[group.agent]}
              </span>
              <ul className="col-span-full grid grid-cols-subgrid @4xl:col-span-3">
                {group.rows.map(row)}
              </ul>
            </section>
          ))}
          <div
            aria-hidden="true"
            className="col-span-full grid grid-cols-subgrid border-t pt-1 text-xs text-muted-foreground"
          >
            <span className="relative col-start-2 h-4 @4xl:col-start-3">
              {weekTicks(from, now, range, zone).map((tick) => (
                <span
                  key={tick.date}
                  className="absolute -translate-x-1/2 whitespace-nowrap tabular-nums"
                  style={{ insetInlineStart: `${tick.at * 100}%` }}
                >
                  {formatDay(tick.date, language)}
                </span>
              ))}
              <span className="absolute end-0 whitespace-nowrap">
                {t("common.today")}
              </span>
            </span>
          </div>
        </div>
      )}
    </PageSection>
  );
}
