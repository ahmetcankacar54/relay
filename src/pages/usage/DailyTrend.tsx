import { useId, type ReactNode } from "react";
import { Area, AreaChart, CartesianGrid, ReferenceLine, XAxis, YAxis } from "recharts";
import type { CategoricalChartFunc } from "recharts/types/chart/types";
import { ChartContainer, ChartTooltip, type ChartConfig } from "@/components/ui/chart";
import { cn } from "@/lib/utils";

/** One line under the total: an account (or a row that is no account) and its period total. */
export interface TrendSeries {
  key: string;
  name: string;
  /** The period's total, written as the page writes values. */
  total: string;
  /** What stands after it, one for each of `columns`. */
  cells?: ReactNode[];
}

/** Lines that belong together under a name of their own, with what they add up to. */
export interface TrendGroup {
  key: string;
  name: ReactNode;
  total: string;
  series: TrendSeries[];
}

export interface TrendDay {
  date: string;
  total: number;
  /** A limit was hit that day: a red dot on the total. */
  hit?: boolean;
  /** Each series' value that day. */
  values: Record<string, number>;
}

/** What the small curves are drawn in: one grey, as each has its name beside it. */
const CURVE = "var(--meter)";

/**
 * A daily trend in two parts: the day's total as one calm curve (a red dot on a day with a limit
 * hit), then one small curve per account with its period total, under their agents' names when
 * `groups` are given. Pointing at a day marks it on every curve (the charts share a sync id) and the
 * tooltip says the breakdown. Shared by the Limit history and the Tokens page, so both read alike.
 */
export function DailyTrend({
  days,
  groups,
  columns = [],
  totalLabel,
  tickDay,
  tickValue,
  tooltip,
  onPick,
  marked,
  axisWidth = 40,
  children,
  slot,
}: {
  days: TrendDay[];
  /** The lines under the total; with one group its name is left out. */
  groups: TrendGroup[];
  /** Names over the lines' figures, the total's first; a narrow page then drops the curves. */
  columns?: string[];
  /** The total's name in the tooltip config ("Dolu dönem", "Token"). */
  totalLabel: string;
  tickDay: (date: string) => string;
  tickValue: (value: number) => string;
  /** The hover box: gets the day pointed at. */
  tooltip: (date: string | undefined) => ReactNode;
  /** A day was clicked. */
  onPick?: (date: string) => void;
  /** A day held out (the panda's): a line marks it. */
  marked?: string;
  axisWidth?: number;
  /** Extra pieces inside the total's chart (a watcher of its geometry). */
  children?: ReactNode;
  slot?: string;
}) {
  // One id per instance: the gradients and the hover sync never meet another chart's.
  const id = `trend${useId().replace(/[^a-zA-Z0-9_-]/g, "")}`;
  // A day without a value for a series is zero, so its curve runs on instead of breaking.
  const data = days.map((day) => ({
    date: day.date,
    total: day.total,
    hit: day.hit,
    ...Object.fromEntries(
      groups.flatMap((group) => group.series).map((s) => [s.key, day.values[s.key] ?? 0]),
    ),
  }));
  const named = groups.length > 1;
  const wide = columns.length > 0;
  const totalConfig: ChartConfig = { total: { label: totalLabel, color: "var(--meter)" } };
  const click: CategoricalChartFunc | undefined = onPick
    ? (state) => {
        const label = state?.activeLabel;
        if (label !== undefined) onPick(String(label));
      }
    : undefined;
  return (
    <div data-slot={slot ?? "daily-trend"} className="grid gap-3">
      <ChartContainer config={totalConfig} className="aspect-auto h-36 w-full">
        <AreaChart data={data} margin={{ top: 8, right: 6, bottom: 0, left: 0 }} syncId={id} accessibilityLayer onClick={click}>
          <defs>
            <linearGradient id={`${id}-total`} x1="0" y1="0" x2="0" y2="1">
              <stop offset="0%" stopColor="var(--color-total)" stopOpacity={0.32} />
              <stop offset="100%" stopColor="var(--color-total)" stopOpacity={0.02} />
            </linearGradient>
          </defs>
          <CartesianGrid vertical={false} strokeDasharray="3 3" />
          <XAxis dataKey="date" tickLine={false} axisLine={false} tickMargin={6} minTickGap={28} tickFormatter={tickDay} />
          <YAxis tickLine={false} axisLine={false} width={axisWidth} tickFormatter={tickValue} />
          <ChartTooltip cursor={{ stroke: "var(--border)" }} content={({ active, label }) => (active ? tooltip(label === undefined ? undefined : String(label)) : null)} />
          {marked && <ReferenceLine x={marked} stroke="var(--primary)" strokeWidth={1.5} />}
          <Area
            dataKey="total"
            type="monotone"
            stroke="var(--color-total)"
            strokeWidth={2}
            fill={`url(#${id}-total)`}
            isAnimationActive={false}
            activeDot={{ r: 4, fill: "var(--color-total)", stroke: "var(--background)", strokeWidth: 2 }}
            // A day with a limit hit: a red dot on the curve, ringed by the page so it stands off it.
            dot={(props: { cx?: number; cy?: number; index?: number; payload?: { hit?: boolean } }) =>
              props.payload?.hit && props.cx !== undefined && props.cy !== undefined ? (
                <circle key={props.index} cx={props.cx} cy={props.cy} r={3.5} fill="var(--crit)" stroke="var(--background)" strokeWidth={2} />
              ) : (
                <g key={props.index} />
              )
            }
          />
          {children}
        </AreaChart>
      </ChartContainer>
      {data.length > 0 && groups.some((group) => group.series.length > 0) && (
        // One grid for every line, so the curves start and end together whatever their figures.
        <div
          data-slot="trend-series"
          className={cn("grid items-center gap-x-4 text-sm", !wide && "border-t pt-2 grid-cols-[minmax(0,10rem)_minmax(0,1fr)_auto] @2xl:grid-cols-[minmax(0,14rem)_minmax(0,1fr)_auto]")}
          style={wide ? { gridTemplateColumns: `minmax(0,14rem) minmax(0,1fr) repeat(${columns.length}, auto)` } : undefined}
        >
          {wide && (
            <div className="col-span-full grid grid-cols-subgrid pb-1 text-xs text-muted-foreground">
              {columns.map((column, i) => (
                <span key={column} className={cn("text-end", i === 0 && "col-start-3")}>{column}</span>
              ))}
            </div>
          )}
          {groups.map((group) => (
            <div key={group.key} role="group" data-slot="trend-group" className="col-span-full grid grid-cols-subgrid items-center not-first:mt-2 not-first:border-t not-first:pt-2">
              {named && (
                <div className="col-span-full grid min-h-8 grid-cols-subgrid items-center">
                  <span className="col-span-2 min-w-0 truncate font-medium">{group.name}</span>
                  <b className="text-end font-semibold tabular-nums">{group.total}</b>
                </div>
              )}
              <ul className="contents">
                {group.series.map((s) => (
                  <li key={s.key} className="col-span-full grid min-h-8 grid-cols-subgrid items-center">
                    <span className={cn("min-w-0 truncate text-muted-foreground", named && "ps-6")} title={s.name}>{s.name}</span>
                    <ChartContainer config={{ [s.key]: { label: s.name, color: CURVE } }} className={cn("aspect-auto h-6 w-full", wide && "invisible @2xl:visible")}>
                      <AreaChart data={data} margin={{ top: 3, right: 6, bottom: 2, left: 0 }} syncId={id}>
                        <YAxis hide domain={[0, "dataMax"]} />
                        {/* The cursor follows the total's; the breakdown is in the total's tooltip. */}
                        <ChartTooltip cursor={{ stroke: "var(--border)" }} content={() => null} />
                        <Area
                          dataKey={s.key}
                          type="monotone"
                          stroke={`var(--color-${s.key})`}
                          strokeWidth={1.25}
                          fill={`var(--color-${s.key})`}
                          fillOpacity={0.08}
                          isAnimationActive={false}
                          activeDot={{ r: 2.5, fill: `var(--color-${s.key})`, stroke: "var(--background)", strokeWidth: 1.5 }}
                        />
                      </AreaChart>
                    </ChartContainer>
                    <span className="text-end text-muted-foreground tabular-nums">{s.total}</span>
                    {s.cells?.map((cell, i) => (
                      <span key={columns[i + 1]} className="text-end text-muted-foreground tabular-nums">{cell}</span>
                    ))}
                  </li>
                ))}
              </ul>
            </div>
          ))}
        </div>
      )}
    </div>
  );
}
