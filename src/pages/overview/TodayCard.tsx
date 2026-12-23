import { dayPlan, planContext } from "../../../shared/day-plan";
import { useAutomation } from "../../features/useAutomation";
import { localDate, wallTime } from "../../../shared/planning";
import { isWeekend } from "../../../shared/work-hours";
import { fallbackTempo } from "../../../shared/tempo";
import { Panda } from "@/components/Panda";
import { QuietSection } from "@/components/QuietSection";
import { Button } from "@/components/ui/button";
import { useI18n } from "@/data/i18n";
import { useRelay } from "@/data/relay-context";
import {
  dayTimeline,
  nextPlannedWindow,
  plannedSettings,
  todayLookout,
  accountTone,
} from "@/lib/day-timeline";
import { formatClock } from "@/lib/time";
import { cn } from "@/lib/utils";
import type { Destination } from "@/app/routes";

export function TodayCard({
  go,
  now,
}: {
  go: (to: Destination) => void;
  now: number;
}) {
  const relay = useRelay();
  const { t, language } = useI18n();
  const settings = relay.settings.planning;
  const zone = settings.timeZone;
  const accounts = relay.accounts;
  // The keeper's tempo, so the card shows the times the keeper starts.
  const tempo = relay.data?.planning?.tempo ?? fallbackTempo(settings);
  const { pct, intervals, rows, showNow } = dayTimeline({
    settings,
    accounts,
    usage: relay.data?.usage ?? {},
    now,
    tempo,
  });
  const planned = plannedSettings(settings, accounts);
  const unplanned = todayLookout(settings, accounts);
  const name = (id?: string) => accounts.find((a) => a.id === id)?.name ?? "—";
  const plannedToday = dayPlan(
    localDate(now, zone),
    planned,
    planContext(accounts, tempo),
  ).accounts.reduce((n, a) => n + a.windows.length, 0);
  const upcoming = nextPlannedWindow(
    settings,
    accounts,
    relay.data?.planning,
    now,
  );
  const clock = (time: number | string) => formatClock(time, language, zone);
  // Today's work hours (weekday or weekend), then how early start stands.
  const today = localDate(now, zone);
  const hours = isWeekend(today) ? settings.weekend : settings.weekday;
  const work = hours.enabled ? `${hours.start} – ${hours.end}` : t("todayCard.noWorkToday");
  const early = !planned.accounts.length
    ? t("todayCard.noAccountsInThePlan")
    : upcoming
      ? t("todayCard.nextStart", { clock: clock(upcoming.at), name: name(upcoming.accountId) })
      : t("todayCard.startsPlannedToday", { plannedToday });
  // How switching runs, at the end of the day's line.
  const automation = useAutomation(now);
  const switching =
    automation.mode === "off"
      ? t("todayCard.automaticSwitchingOff")
      : automation.mode === "after-exit"
        ? t("todayCard.switchingWhenTheClaudeAppQuits")
        : t("todayCard.switchingWhenTheLimitIsReached");
  // The hour axis under the rows; 24 is the day's end, wherever DST puts it.
  const ticks = ["00", "06", "12", "18", "24"].map((hour) => ({
    hour,
    at: hour === "24" ? 100 : pct(wallTime(today, `${hour}:00`, zone) ?? now),
  }));
  const nowLine = showNow && <div className="absolute -inset-y-1 w-0.5 rounded-full bg-brand" style={{ left: `${pct(now)}%` }} />;
  const span = (start: number, end: number) => ({
    left: `${pct(start)}%`,
    width: `${pct(end) - pct(start)}%`,
  });
  // One set of columns for the day, the accounts and the hours; a narrow page has no column for the words.
  const row = "col-span-full grid grid-cols-subgrid items-center";
  const words = "text-xs text-muted-foreground first-letter:uppercase";
  return (
    <QuietSection
      title={t("common.today")}
      slot="today"
      aside={
        <>
          <Button variant="ghost" size="xs" className="text-muted-foreground" onClick={() => go("gecis")}>
            {t("todayCard.switching2")}
          </Button>
          <Button variant="ghost" size="xs" className="text-muted-foreground" onClick={() => go("planlama")}>
            {t("todayCard.planning")}
          </Button>
        </>
      }
    >
      <div className="grid grid-cols-[7.5rem_minmax(0,1fr)] gap-x-4 gap-y-2.5 @3xl:grid-cols-[7.5rem_minmax(0,1fr)_fit-content(20rem)] @3xl:gap-x-6">
        <div className={row}>
          <span className="truncate text-sm tabular-nums" title={t("todayCard.work2")}>
            {work}
          </span>
          <div className="relative h-1 rounded-full bg-track">
            {intervals.map((i) => (
              <div
                key={i.start}
                title={`${clock(i.start)}–${clock(i.end)}`}
                className="absolute inset-y-0 rounded-full bg-meter"
                style={span(i.start, i.end)}
              />
            ))}
            {nowLine}
          </div>
          <span data-slot="today-switching" className={cn(words, "col-span-full @3xl:col-span-1 @3xl:truncate @3xl:text-end")}>
            {switching}
          </span>
        </div>
        {rows.map(({ account, windows }) => (
          <div key={account.id} className={row}>
            <span className="truncate text-xs text-muted-foreground" title={account.name}>
              {account.name}
            </span>
            <div className="relative h-1 rounded-full bg-track">
              {windows.map((w) => (
                <div
                  key={w.start}
                  title={`${clock(w.start)}–${clock(w.end)}`}
                  className={`absolute inset-y-0 rounded-full ${accountTone(account)}`}
                  style={span(w.start, w.end)}
                />
              ))}
              {nowLine}
            </div>
          </div>
        ))}
        {/* The hours, once there are starts to read off them. */}
        {rows.length > 0 && (
          <div aria-hidden="true" className={row}>
            <span />
            <div className="relative h-4 text-2xs text-muted-foreground tabular-nums">
              {ticks.map(({ hour, at }, index) => (
                <span
                  key={hour}
                  className={cn("absolute top-0", index === ticks.length - 1 ? "-translate-x-full" : index > 0 && "-translate-x-1/2")}
                  style={{ left: `${at}%` }}
                >
                  {hour}
                </span>
              ))}
            </div>
          </div>
        )}
        {/* Off, early start has nothing to say here; its page turns it on. */}
        {settings.autoStart && (
          <p data-slot="today-early-start" className={cn("col-span-full flex items-center gap-2", words)}>
            {unplanned && <Panda scene="lookout" size={32} playful />}
            <span className="inline-block first-letter:uppercase">{early}</span>
          </p>
        )}
      </div>
    </QuietSection>
  );
}
