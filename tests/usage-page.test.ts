import test from "node:test";
import { SwitchingPage } from "../src/pages/Settings";
import assert from "node:assert/strict";
import { act, createElement, type ReactElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { Usage, UsageStatisticsSection, WarningThreshold } from "../src/pages/Usage";
import { SummaryTiles } from "../src/pages/usage/SummaryTiles";
import { DailyChart } from "../src/pages/usage/DailyChart";
import { UsageHeatmap } from "../src/pages/usage/UsageHeatmap";
import { LimitHits } from "../src/pages/usage/LimitHits";
import { StatisticsHeader, agentsOf } from "../src/pages/usage/StatisticsHeader";
import { WeeklyLimits, weekTicks } from "../src/pages/usage/WeeklyLimits";
import {
  StatisticsRequests,
  STATISTICS_THROTTLE_MS,
  statisticsFailed,
  statisticsLoading,
} from "../src/pages/usage/useUsageStatistics";
import { errorMessage } from "../src/data/error-message";
import { RelayContext, type Relay } from "../src/data/relay-context";
import { I18nContext, type Language } from "../src/data/i18n";
import { DEFAULT_SETTINGS, type Account, type Snapshot } from "../shared/types";
import type { UsageStatisticsView, WeeklyHistory } from "../shared/usage-statistics-view";
import { TooltipProvider } from "../src/components/ui/tooltip";
import { fakeDom, readableText, textOf, type Fake } from "./fake-dom";
import { i18nValue } from "./i18n";

const NOW = Date.parse("2026-10-14T10:00:00Z");
const ZONE = "Europe/Istanbul";
const iso = (ms: number) => new Date(ms).toISOString();
const desktop = { accountUuid: "00000000-0000-4000-8000-000000000001", orgId: "00000000-0000-4000-8000-000000000002", savedAt: iso(NOW), email: "a@example.com" };
const a: Account = {
  id: "a", name: "Kişisel · Max", kind: "personal", group: "personal", color: "olive", createdAt: iso(NOW),
  planning: { plan: "max5", capacityWeight: 1 },
  desktop, auth: { loggedIn: true, email: "a@example.com", checkedAt: iso(NOW) },
};
const b: Account = {
  ...a, id: "b", name: "Vertex", planning: { plan: "team", capacityWeight: 8 },
  desktop: { ...desktop, email: "b@example.com" }, auth: { loggedIn: true, email: "b@example.com", checkedAt: iso(NOW) },
};
// Never connected: no usage identity.
const c: Account = { id: "c", name: "Studio", kind: "personal", group: "personal", color: "blue", createdAt: iso(NOW) };
const accounts = [a, b, c];
const settings = {
  ...DEFAULT_SETTINGS,
  planning: { ...DEFAULT_SETTINGS.planning, timeZone: ZONE },
};

const dates = Array.from({ length: 30 }, (_, i) =>
  new Date(Date.parse("2026-09-15T00:00:00Z") + i * 86_400_000).toISOString().slice(0, 10),
);
const heatmap = Array.from({ length: 7 }, () => Array<number>(24).fill(0));
heatmap[1][14] = 120;
heatmap[3][10] = 60;
const view: UsageStatisticsView = {
  range: 30,
  status: "available",
  coveragePercent: 83.4,
  totals: {
    proUnits: 1840.4,
    previousProUnits: 1643.2,
    windows: 96,
    hits: { fiveHour: 6, weekly: 1 },
    busiest: { weekday: 1, hour: 14, workShare: 71.2 },
    busiestWindow: { start: 13, end: 16 },
    periods: 18.4,
  },
  accounts: [
    { accountId: "a", name: "Kişisel · Max", plan: "Max 5×", proUnits: 1067.2, share: 58, averageFill: 71.3, idleDays: 2 },
    { accountId: "b", name: "Vertex", plan: "Team", proUnits: 496.8, share: 27, averageFill: 44, idleDays: 6 },
    { former: true, name: "Eski hesap", proUnits: 276.4, share: 15, idleDays: 1 },
  ],
  daily: dates.map((date): UsageStatisticsView["daily"][number] => ({
    date,
    byAccount:
      date === "2026-10-14" ? { a: 80, b: 40 }
      : date === "2026-10-12" ? { former: 20 }
      : date === "2026-10-09" ? { a: 240.4 }
      : {},
  })),
  heatmap,
  // Deliberately not newest first: the list sorts.
  hits: [
    { accountId: "b", name: "Vertex", kind: "five-hour", at: "2026-10-09T08:05:00.000Z", until: "2026-10-09T10:35:00.000Z" },
    { accountId: "a", name: "Kişisel · Max", kind: "five-hour", at: "2026-10-14T12:40:00.000Z", until: "2026-10-14T13:50:00.000Z" },
    { former: true, name: "Eski hesap", kind: "weekly", at: "2026-10-12T08:05:00.000Z" },
  ],
  insight: { id: "usageStatisticsView.fillsOnlyOfItsPeriods", params: { label: "Vertex (Team)", fill: 0.09 } },
};
const emptyView = (status: UsageStatisticsView["status"]): UsageStatisticsView => ({
  range: 30, status, coveragePercent: 0,
  totals: { proUnits: 0, windows: 0, hits: { fiveHour: 0, weekly: 0 } },
  accounts: [], daily: dates.map((date) => ({ date, byAccount: {} })),
  heatmap: Array.from({ length: 7 }, () => Array<number>(24).fill(0)), hits: [],
});

function relayFor(): Relay {
  return {
    api: {}, preview: false, error: "", notice: "", accounts, active: a, settings, busy: "",
    usageBusy: new Set<string>(), desktopBusy: false, hasUnclaimedDesktop: false, targetOrg: "", historyRevision: 0,
    desktop: { available: true, running: true, organizations: [], busy: false, recoveryRequired: false, errorRevision: 0, activeProfileId: "a" },
    data: {
      settings, usage: {}, accounts, authFlows: [], diagnostics: { platform: "darwin" },
    } as unknown as Snapshot,
    requestDesktop() {}, setSetupId() {}, cancelDesktopRequest() {}, setOrg() {}, setNotice() {},
    startCli: async () => {}, refreshUsage: async () => {}, action: async () => {}, setData() {},
  } as unknown as Relay;
}
/** The page inside the shell's providers: the sections' ⓘ tips need the tooltip provider, as in the shell. */
const tree = (child: ReactElement, language: Language = "tr") =>
  createElement(
    TooltipProvider,
    null,
    createElement(
      I18nContext.Provider,
      { value: i18nValue(language) },
      createElement(RelayContext.Provider, { value: relayFor() }, child),
    ),
  );
const render = (child: ReactElement, language: Language = "tr") => renderToStaticMarkup(tree(child, language));
const text = (html: string) => html.replace(/<[^>]+>/g, "").replace(/&#x27;/g, "’");

/** Thirty days of weeks up to `NOW`: a full one and one going on, an agent's, and one of two pools. */
const weekly: WeeklyHistory = {
  from: "2026-09-14T21:00:00.000Z",
  accounts: [
    {
      accountId: "a", name: "Kişisel · Max", average: 84,
      weeks: [
        { from: "2026-09-27T07:00:00.000Z", to: "2026-10-04T07:00:00.000Z", percent: 68 },
        { from: "2026-10-04T07:00:00.000Z", to: "2026-10-11T07:00:00.000Z", percent: 100, fullAt: "2026-10-09T09:30:00.000Z" },
        { from: "2026-10-11T07:00:00.000Z", to: "2026-10-18T07:00:00.000Z", percent: 31, open: true },
      ],
    },
    { accountId: "g", agent: "antigravity", name: "Google", pool: "Gemini", weeks: [{ from: "2026-10-10T00:00:00.000Z", to: "2026-10-17T00:00:00.000Z", percent: 4, open: true }] },
    { accountId: "o", agent: "codex", name: "OpenAI", average: 24, weeks: [{ from: "2026-10-05T00:00:00.000Z", to: "2026-10-06T08:00:00.000Z", percent: 24 }] },
  ],
};

test("summary tiles speak only of limits: full periods, periods started, hits and the busiest hours", () => {
  const html = text(render(createElement(SummaryTiles, { view })));
  assert.match(html, /Kullanılan18 dolu dönem/);
  assert.match(html, /önceki 30 güne göre \+%12/);
  assert.match(html, /Başlayan dönem96günde ortalama 3,2/);
  assert.match(html, /Limite takılma76 beş saatlik, 1 haftalık/);
  assert.match(html, /En yoğun saatler13:00–16:00çalışma saatlerinde %71/);
  assert.doesNotMatch(html, /Pro birimi|API karşılığı|token/);
  // How much of the range Relay could read, and what the numbers count, is behind the section's ⓘ, not on the page.
  const markup = render(createElement(SummaryTiles, { view }));
  assert.match(markup, /data-slot="summary-tiles"[\s\S]*?<h2[^>]*>Claude’un 5 saatlik limitleri<\/h2>[\s\S]*?aria-label="Nasıl çalışır"/);
  assert.doesNotMatch(html, /Bu aralığın %83 kadarında/);
  // The unit stays on one line in smaller type beside the large number.
  assert.match(render(createElement(SummaryTiles, { view })), /18 <span class="[^"]*whitespace-nowrap[^"]*">dolu dönem<\/span>/);
  const en = text(render(createElement(SummaryTiles, { view }), "en"));
  assert.match(en, /18 full periods/);
  assert.match(en, /\+12% vs the previous 30 days/);
  assert.match(en, /6 five-hour, 1 weekly/);
  assert.match(en, /71% in work hours/);
});

test("summary tiles explain a missing previous period and a range without one", () => {
  const noPrevious = { ...view, totals: { ...view.totals, previousProUnits: 0 } };
  assert.match(text(render(createElement(SummaryTiles, { view: noPrevious }))), /önceki 30 günde veri yok/);
  const ninety = { ...view, range: 90 as const, totals: { ...view.totals, previousProUnits: undefined } };
  const html = text(render(createElement(SummaryTiles, { view: ninety })));
  assert.match(html, /son 90 gün/);
  assert.doesNotMatch(html, /önceki/);
  const lower = { ...view, totals: { ...view.totals, previousProUnits: 2000 } };
  assert.match(text(render(createElement(SummaryTiles, { view: lower }))), /−%8/);
  assert.match(text(render(createElement(SummaryTiles, { view: lower }), "en")), /−8% vs the previous/);
});

test("each account's line has its periods, share, average fill and idle days under their names, then the insight", () => {
  const html = render(createElement(DailyChart, { view, accounts, zone: ZONE }));
  const plain = text(html.replace(/<style[\s\S]*?<\/style>/g, ""));
  assert.match(plain, /KullanılanPayOrt\. dolulukBoşta/);
  assert.match(plain, /Kişisel · Max · Max 5×320%58%712 gün/);
  // A Team plan says the weight it counts with; a former account has no plan and no fill.
  assert.match(plain, /Vertex · Team · 840%27%446 gün/);
  assert.match(plain, /Eski hesap20%15—1 gün/);
  assert.match(plain, /Vertex \(Team\) dönemlerinin ortalama yalnızca %9 kadarını dolduruyor\./);
  const en = text(render(createElement(DailyChart, { view, accounts, zone: ZONE }), "en"));
  assert.match(en, /Former account/);
  assert.match(en, /2 days/);
  assert.match(en, /1 day(?!s)/);
});

test("every account's weeks stand under its agent, in words too, with how full the finished ones got", () => {
  const html = render(createElement(WeeklyLimits, { history: weekly, range: 30, zone: ZONE, now: NOW }));
  const plain = text(html);
  assert.match(html, /data-slot="weekly-limits"[\s\S]*?<h2[^>]*>Haftalık limitler<\/h2>[\s\S]*?aria-label="Nasıl çalışır"/);
  // Claude's, Codex's, Antigravity's, whatever order they came in; a pool goes with its account.
  assert.match(plain, /OrtalamaClaudeKişisel · Max%84.*CodexOpenAI%24.*AntigravityGoogle · Gemini—/);
  assert.match(plain, /27 Eyl – 4 Eki: %68 doldu4 Eki – 11 Eki: %100 doldu · dolduğu an 9 Eki 12:3011 Eki – 18 Eki: %31 doldu · sürüyor/);
  // Each week is as long as it lasted and filled as far as it was used; one used up is marked.
  const weeks = [...html.matchAll(/data-slot="limit-week"( data-full="true")?[^>]*style="inset-inline-start:([\d.]+)%;width:([\d.]+)%"[\s\S]*?class="block[^"]*?(bg-crit|bg-meter)" style="width:(\d+)%"/g)]
    .map(([, full, start, width, tone, used]) => [!!full, Math.round(+start), Math.round(+width), tone, +used]);
  assert.deepEqual(weeks, [
    [false, 42, 24, "bg-meter", 68],
    [true, 66, 24, "bg-crit", 100],
    // The one going on ends today.
    [false, 89, 11, "bg-meter", 31],
    // Codex began a new one early.
    [false, 68, 5, "bg-meter", 24],
    [false, 85, 15, "bg-meter", 4],
  ]);
  assert.match(plain, /7 EkiBugün$/);
  const en = text(render(createElement(WeeklyLimits, { history: weekly, range: 30, zone: ZONE, now: NOW }), "en"));
  assert.match(en, /4 Oct – 11 Oct: filled to 100% · full on 9 Oct, 12:30/);
  const none = text(render(createElement(WeeklyLimits, { history: { ...weekly, accounts: [] }, range: 30, zone: ZONE, now: NOW })));
  assert.match(none, /Bu aralıkta haftalık limit okunmadı\./);
});

test("the dates under the weeks count back from today and keep clear of the start", () => {
  const day = 86_400_000;
  const dates = (now: number, range: number, zone = ZONE) => weekTicks(now - range * day, now, range, zone).map((tick) => tick.date);
  assert.deepEqual(dates(NOW, 7), ["2026-10-08", "2026-10-09", "2026-10-10", "2026-10-11", "2026-10-12", "2026-10-13"]);
  assert.deepEqual(dates(NOW, 30), ["2026-09-23", "2026-09-30", "2026-10-07"]);
  assert.deepEqual(dates(NOW, 90), ["2026-08-12", "2026-09-02", "2026-09-23"]);
  assert.deepEqual(weekTicks(NaN, NOW, 7, ZONE), []);
  // Half an hour into a day, two days after the clocks went forward: no date is left out.
  const spring = Date.parse("2026-03-30T22:30:00Z");
  assert.deepEqual(dates(spring, 7, "Europe/Berlin").slice(-3), ["2026-03-28", "2026-03-29", "2026-03-30"]);
  // And each stands at that time of its own date: 28 March 00:30 is an hour less than three days ago.
  const [eve] = weekTicks(spring - 7 * day, spring, 7, "Europe/Berlin").slice(-3);
  assert.equal(iso(spring - (1 - eve.at) * 7 * day), "2026-03-27T23:30:00.000Z");
});

test("an agent without a week still says when its limits were full, and one agent alone is no filter", () => {
  const codex: Account = { ...a, id: "o", name: "OpenAI", provider: "codex" };
  const hit = { accountId: "o", name: "OpenAI", kind: "five-hour" as const, at: "2026-10-12T08:00:00.000Z", until: "2026-10-12T10:00:00.000Z" };
  const shown = { ...view, status: "empty" as const, hits: [hit], weekly: { ...weekly, accounts: [] } };
  const page = (agent?: "codex") =>
    text(render(createElement(UsageStatisticsSection, { state: { view: shown, loading: false }, accounts: [...accounts, codex], agent, zone: ZONE })));
  assert.match(page("codex"), /Limite takılmalar.*OpenAI5 saatlik2 sa/);
  // Of every account Claude's own part follows, which has no data here.
  assert.match(page(), /Bu aralıkta haftalık limit okunmadı\..*Henüz veri yok/);
  assert.deepEqual(agentsOf([...accounts, codex]), ["claude", "codex"]);
  assert.deepEqual(agentsOf([codex]), ["codex"]);
});

/** The daily chart's days as its screen-reader list ("Günlük değerler", "Daily values") says them, one line each. */
const dayLines = (html: string) => {
  const list = html.slice(html.search(/aria-label="(Günlük değerler|Daily values)"/));
  return [...list.slice(0, list.indexOf("</ul>")).matchAll(/<li>([^<]*)<\/li>/g)].map((m) => m[1]);
};

test("the daily chart's curves are one quiet grey, and each day says its total and a limit hit", () => {
  // Recharts draws the curves and the pointer's day detail in the browser only; the page's markup carries
  // the series' colour and, for screen readers and as the chart's table, every day with its total and its hit.
  const html = render(createElement(DailyChart, { view, accounts, zone: ZONE }));
  for (const key of ["a", "b", "former"]) assert.match(html, new RegExp(`--color-${key}: var\\(--meter\\)`));
  assert.doesNotMatch(html, /--account-/);
  const days = dayLines(html);
  assert.equal(days.at(-1), "14 Ekim Çarşamba: 120 dolu dönem, limite takıldı");
  assert.equal(days[0], "15 Eylül Salı: 0 dolu dönem");
  assert.equal(dayLines(render(createElement(DailyChart, { view, accounts, zone: ZONE }), "en")).at(-1), "Wednesday 14 October: 120 full periods, limit hit");
});

test("the daily chart draws one labelled bar group per day, in full periods, and marks hit days", () => {
  const html = render(createElement(DailyChart, { view, accounts, zone: ZONE }));
  // One line per day in the chart's list, each in full periods.
  const days = dayLines(html);
  assert.equal(days.length, 30);
  for (const day of days) assert.match(day, /^[^:]+: [\d.,]+ dolu dönem(, limite takıldı)?$/);
  // The 9th, the 12th and the 14th had a limit hit.
  assert.deepEqual(days.filter((day) => day.endsWith(", limite takıldı")).map((day) => day.split(":")[0]), [
    "9 Ekim Cuma",
    "12 Ekim Pazartesi",
    "14 Ekim Çarşamba",
  ]);
  // Another agent's hit, on the 13th, is no day of these accounts'.
  const others = { ...view, hits: [...view.hits, { accountId: "g", name: "Google", kind: "weekly" as const, at: "2026-10-13T08:05:00.000Z" }] };
  assert.deepEqual(dayLines(render(createElement(DailyChart, { view: others, accounts, zone: ZONE }))), days);
  assert.match(html, /<section data-slot="daily-chart"[^>]*>[\s\S]*?<h2[^>]*>Günlük<\/h2>/);
  assert.doesNotMatch(html, /<title>/);
  assert.doesNotMatch(html, /data-slot="toggle-group"/);
  const en = dayLines(render(createElement(DailyChart, { view, accounts, zone: ZONE }), "en"));
  assert.ok(en.includes("Wednesday 14 October: 120 full periods, limit hit"), en.join("\n"));
});

test("the heatmap has 7 × 24 cells in five even steps, day and hour totals, and the busiest hours", () => {
  const html = render(createElement(UsageHeatmap, { view }));
  assert.equal((html.match(/data-step="\d"/g) ?? []).length, 168);
  assert.match(html, /role="img" aria-label="Gün ve saate göre kullanım\. En yoğun saatler 13:00–16:00\."/);
  assert.match(html, /data-step="5"[^>]*title="Sal 14:00 · en yoğun saate göre %100"|title="Sal 14:00 · en yoğun saate göre %100"[^>]*data-step="5"/);
  assert.match(html, /title="Pzt 03:00 · kullanım yok"/);
  assert.match(html, /data-slot="usage-heatmap"[^>]*>[\s\S]*?<h2[^>]*>Çalışma saatleri<\/h2>/);
  const plain = text(html);
  // The busiest hours and the share in work hours are the summary's tile, not a list under the grid.
  assert.doesNotMatch(html, /<dl/);
  assert.doesNotMatch(plain, /Çalışma saatlerinde%/);
  assert.doesNotMatch(plain, /Pro birimi|10–18/);
  // A range without use says so under the grid.
  assert.match(text(render(createElement(UsageHeatmap, { view: emptyView("available") }))), /Bu aralıkta kullanım yok\./);
});

test("limit hits are a table, newest first, with how long each stayed full", () => {
  const html = text(render(createElement(LimitHits, { view, zone: ZONE })));
  assert.match(html, /ZamanHesapLimitDolu kaldı/);
  const first = html.indexOf("14 Eki 15:40");
  const second = html.indexOf("12 Eki 11:05");
  const third = html.indexOf("9 Eki 11:05");
  assert.ok(first >= 0 && second > first && third > second, html);
  assert.match(html, /Kişisel · Max5 saatlik1 sa 10 dk/);
  assert.match(html, /Eski hesaphaftalıksürüyor/);
  const en = text(render(createElement(LimitHits, { view, zone: ZONE }), "en"));
  assert.match(en, /Former accountweeklyongoing/);
  const pool = { accountId: "g", name: "Google", pool: "Gemini", kind: "weekly" as const, at: "2026-10-13T08:05:00.000Z", until: "2026-10-14T08:05:00.000Z" };
  assert.match(text(render(createElement(LimitHits, { view: { ...view, hits: [pool] }, zone: ZONE }))), /Google · Geminihaftalık1 gün/);
  const quiet = text(render(createElement(LimitHits, { view: { ...view, hits: [] }, zone: ZONE })));
  assert.match(quiet, /Bu aralıkta limite takılma yok/);
});

test("the statistics section is limits only, in its order, with the explanation behind the summary's ⓘ", () => {
  const html = render(
    createElement(UsageStatisticsSection, { state: { view, loading: false }, accounts, zone: ZONE }),
  );
  // The summary, the days, the hits, then the working hours: each a titled section.
  const titlesOf = (html: string) => [...html.matchAll(/<h2[^>]*>([^<]+)<\/h2>/g)].map((m) => m[1]);
  const fiveHour = ["Claude’un 5 saatlik limitleri", "Günlük"];
  assert.deepEqual(titlesOf(html), [...fiveHour, "Limite takılmalar", "Çalışma saatleri"]);
  assert.match(text(html), /Kullanılan/);
  // How the numbers are made is the summary's ⓘ, not a disclosure at the bottom.
  assert.match(html, /data-slot="summary-tiles"[\s\S]*?aria-label="Nasıl çalışır"/);
  assert.doesNotMatch(html, /<details|Bu sayılar nasıl hesaplanıyor/);
  // With every agent's weeks, those and the hits come first.
  const section = (more: Partial<Parameters<typeof UsageStatisticsSection>[0]>) =>
    render(createElement(UsageStatisticsSection, { state: { view: { ...view, weekly }, loading: false }, accounts, zone: ZONE, ...more }));
  const all = ["Haftalık limitler", "Limite takılmalar", ...fiveHour, "Çalışma saatleri"];
  assert.deepEqual(titlesOf(section({})), all);
  assert.deepEqual(titlesOf(section({ agent: "claude" })), all);
  // Another agent's have no five-hour periods of Claude's under them, nor an empty notice of them.
  const codex: Account = { ...c, id: "o", name: "OpenAI", provider: "codex" };
  for (const only of [{ agent: "codex" as const }, { accountId: "o", accounts: [...accounts, codex] }]) {
    const html = section({ ...only, state: { view: { ...emptyView("empty"), weekly }, loading: false } });
    assert.deepEqual(titlesOf(html), ["Haftalık limitler", "Limite takılmalar"]);
    assert.doesNotMatch(text(html), /Henüz veri yok|Bu hesap için kullanım kaydı yok/);
  }
  assert.doesNotMatch(html, /API karşılığı \$/);
});

test("the statistics section shows the empty, unavailable, no-identity, loading and error states", () => {
  const section = (state: Parameters<typeof UsageStatisticsSection>[0]["state"], accountId?: string) =>
    text(render(createElement(UsageStatisticsSection, { state, accounts, zone: ZONE, accountId })));
  assert.match(section({ view: emptyView("empty"), loading: false }), /Henüz veri yok/);
  const unavailable = section({ view: emptyView("unavailable"), loading: false });
  assert.match(unavailable, /Kullanım geçmişi okunamadı/);
  assert.match(unavailable, /Canlı limitler çalışmaya devam eder/);
  assert.match(section({ view: emptyView("empty"), loading: false }, "c"), /Bu hesap için kullanım kaydı yok/);
  // A connected account with no rows yet is still "collecting".
  assert.match(section({ view: emptyView("empty"), loading: false }, "a"), /Henüz veri yok/);
  // A signed-out account keeps the history recorded under its identity.
  const signedOut: Account = { ...a, id: "d", name: "Signed out", auth: { ...a.auth!, loggedIn: false } };
  const withSignedOut = text(render(createElement(UsageStatisticsSection, {
    state: { view: emptyView("empty"), loading: false }, accounts: [...accounts, signedOut], zone: ZONE, accountId: "d",
  })));
  assert.match(withSignedOut, /Henüz veri yok/);
  assert.doesNotMatch(withSignedOut, /Bu hesap için kullanım kaydı yok/);
  assert.match(section({ loading: true }), /İstatistikler yükleniyor/);
  assert.match(section({ loading: false, error: "boom" }), /İstatistikler alınamadı/);
  // A failed refresh keeps the last view under a short alert.
  const stale = render(createElement(UsageStatisticsSection, { state: { view, loading: false, error: "boom" }, accounts, zone: ZONE }));
  assert.match(stale, /role="alert"[^>]*>.*İstatistikler yenilenemedi\..*boom/);
  assert.match(text(stale), /Çalışma saatleri/);
  assert.doesNotMatch(text(stale), /İstatistikler alınamadı/);
  for (const html of [section({ view: emptyView("empty"), loading: false }), section({ loading: true })])
    assert.doesNotMatch(html, /Çalışma saatleri|Limite takılmalar/);

  const en = (state: Parameters<typeof UsageStatisticsSection>[0]["state"], accountId?: string) =>
    text(render(createElement(UsageStatisticsSection, { state, accounts, zone: ZONE, accountId }), "en"));
  assert.match(en({ view: emptyView("empty"), loading: false }), /No data yet/);
  assert.match(en({ view: emptyView("unavailable"), loading: false }), /Cannot read the usage history/);
  assert.match(en({ view: emptyView("empty"), loading: false }, "c"), /No usage record for this account/);
});

test("the header offers 7/30/90 days and an account filter", () => {
  const html = render(
    createElement(StatisticsHeader, { range: 30, onRange() {}, filter: {}, onFilter() {}, accounts }),
  );
  const plain = text(html);
  for (const label of ["7 gün", "30 gün", "90 gün", "Tüm hesaplar"]) assert.match(plain, new RegExp(label));
  assert.match(html, /aria-checked="true"[^>]*>30 gün|data-state="on"[^>]*>30 gün/);
  const filtered = text(
    render(createElement(StatisticsHeader, { range: 7, onRange() {}, filter: { accountId: "b" }, onFilter() {}, accounts }), "en"),
  );
  assert.match(filtered, /Vertex/);
  assert.match(filtered, /7 days/);
  // An agent stands for all of its accounts.
  const codex: Account = { ...c, id: "o", name: "OpenAI", provider: "codex" };
  const header = createElement(StatisticsHeader, { range: 7, onRange() {}, filter: { agent: "codex" }, onFilter() {}, accounts: [...accounts, codex] });
  assert.match(text(render(header)), /Codex/);
});

test("Usage's limits page has the range and account filter, and no tabs", () => {
  const markup = render(createElement(Usage));
  const html = text(markup);
  assert.match(markup, /<h1[^>]*>Limit geçmişi<\/h1>/);
  assert.doesNotMatch(markup, /role="tab"/);
  assert.doesNotMatch(html, /Token ve ücretRozetler/);
  // History only: today's limits of every account are on the Overview, not a board here.
  assert.doesNotMatch(markup, /data-slot="limits-now"|>Şu an</);
  // The warnings moved to Settings → Notifications.
  assert.doesNotMatch(html, /Uyarılar/);
  assert.match(html, /30 gün/);
  assert.match(html, /Tüm hesaplar/);
  assert.match(html, /İstatistikler yükleniyor/);
  // Only the page's own section is drawn.
  assert.doesNotMatch(html, /Token kullanımı|Kayıp Eşya Bürosu|Limit uyarıları/);
  assert.match(render(createElement(Usage), "en"), /<h1[^>]*>Limit history<\/h1>/);
});

test("each Usage page draws its own section, and the range and account filter only with limits and tokens", async () => {
  for (const [section, shows, hides] of [
    ["limits", /İstatistikler yükleniyor/, /Token kullanımı|Rozet koleksiyonu/],
    ["lost", /Rozet koleksiyonu/, /30 gün|Tüm hesaplar/],
    // The token page names itself to assistive tech; on screen its loading line is what shows first.
    ["tokens", /Token kaydı yükleniyor/, /İstatistikler yükleniyor/],
  ] as const) {
    const dom = fakeDom({ localStorage: () => ({ getItem: () => null, setItem() {} }) });
    dom.install();
    readableText();
    const relay = {
      ...relayFor(),
      api: {
        usageStatistics: () => new Promise(() => {}),
        tokenUsage: () => new Promise(() => {}),
        lostFoundCollection: () => new Promise(() => {}),
        onChanged: () => () => {},
      },
    } as unknown as Relay;
    try {
      const { createRoot } = await import("react-dom/client");
      const root = createRoot(dom.container as unknown as Element);
      await act(async () =>
        root.render(
          createElement(
            I18nContext.Provider,
            { value: i18nValue("tr") },
            createElement(RelayContext.Provider, { value: relay }, createElement(Usage, { section })),
          ),
        ),
      );
      const shown = textOf(dom.container as unknown as Fake);
      assert.match(shown, shows, section);
      assert.doesNotMatch(shown, hides, section);
      await act(async () => root.unmount());
    } finally {
      dom.uninstall();
    }
  }
});

test("the warning threshold is phrased as what is used, for the stored values 80, 90 and 95", () => {
  const tr = text(render(createElement(WarningThreshold, { labelledBy: "x" })));
  for (const used of [80, 90, 95]) assert.match(tr, new RegExp(`%${used} kullanılınca`));
  assert.doesNotMatch(tr, /kalınca|Kalan yüzde/);
  const en = text(render(createElement(WarningThreshold, { labelledBy: "x" }), "en"));
  for (const used of [80, 90, 95]) assert.match(en, new RegExp(`At ${used}% used`));
  assert.doesNotMatch(en, /% remaining|% left|Remaining percentage/);
});

test("Settings calls the warning threshold's scope usage, not a window, in English", () => {
  const html = text(render(createElement(SwitchingPage), "en"));
  assert.match(html, /For the 5-hour and weekly periods\./);
  assert.doesNotMatch(html, /usage window/);
});

test("Usage leaves the refresh interval and suggestions to other pages", () => {
  const html = render(createElement(Usage));
  assert.doesNotMatch(html, /Limit yaklaşınca hesap öner/);
  assert.doesNotMatch(html, /Yenileme sıklığı|Otomatik yenileme/);
});

test("IPC errors lose Electron's remote-method prefix", () => {
  assert.equal(errorMessage(new Error("Error invoking remote method 'relay:usage-statistics': Error: Kayıt okunamadı")), "Kayıt okunamadı");
  assert.equal(errorMessage(new Error("Error invoking remote method 'relay:usage-statistics': TypeError: boom")), "boom");
  assert.equal(errorMessage("plain"), "plain");
  assert.equal(errorMessage(new Error("local")), "local");
});

test("statistics requests: only the latest response applies and changes refetch at most every 30 s", () => {
  const requests = new StatisticsRequests();
  assert.equal(requests.wait(5_000), 0);
  const first = requests.start(1_000);
  const second = requests.start(2_000);
  assert.equal(requests.current(first), false);
  assert.equal(requests.current(second), true);
  assert.equal(STATISTICS_THROTTLE_MS, 30_000);
  assert.equal(requests.wait(2_000), 30_000);
  assert.equal(requests.wait(22_000), 10_000);
  assert.equal(requests.wait(32_000), 0);
  assert.equal(requests.wait(60_000), 0);
});

test("statistics state keeps the last view while reloading and drops it after a failure", () => {
  const loaded = { view, loading: false };
  assert.deepEqual(statisticsLoading(loaded), { view, loading: true });
  const failed = statisticsFailed(new Error("Error invoking remote method 'relay:usage-statistics': Error: boom"));
  assert.deepEqual(failed, { loading: false, error: "boom" });
  // The error stays until the next response settles.
  assert.deepEqual(statisticsLoading(failed), { loading: true, error: "boom" });
  assert.deepEqual(statisticsFailed("down"), { loading: false, error: "down" });
});

const ninetyDays = Array.from({ length: 90 }, (_, i) =>
  new Date(Date.parse("2026-07-17T00:00:00Z") + i * 86_400_000).toISOString().slice(0, 10),
);
const ninety: UsageStatisticsView = {
  ...view,
  range: 90,
  daily: ninetyDays.map((date, i): UsageStatisticsView["daily"][number] => ({ date, byAccount: i >= 80 ? { a: 12_345 - i } : {} })),
  // Hits on three adjacent days.
  hits: ["2026-10-10T09:00:00.000Z", "2026-10-11T09:00:00.000Z", "2026-10-12T09:00:00.000Z"].map((at) => ({
    accountId: "a", name: "Kişisel · Max", kind: "five-hour" as const, at,
  })),
};

test("on a 90-day chart each hit day is marked on its own day, adjacent ones too", () => {
  // Recharts places the ▲ on its day's bar in the browser; the days list marks the same days, one each.
  const days = dayLines(render(createElement(DailyChart, { view: ninety, accounts, zone: ZONE })));
  assert.equal(days.length, 90);
  const hit = days.flatMap((day, i) => (day.endsWith(", limite takıldı") ? [i] : []));
  assert.deepEqual(hit.map((i) => days[i].split(":")[0]), ["10 Ekim Cumartesi", "11 Ekim Pazar", "12 Ekim Pazartesi"]);
  assert.deepEqual(hit, [hit[0], hit[0] + 1, hit[0] + 2]);
});

test("the daily chart writes five-digit days in full, with the thousands separator", () => {
  // The y labels are Recharts' (drawn in the browser) and use the same number format as these lines.
  const html = render(createElement(DailyChart, { view: ninety, accounts, zone: ZONE }));
  assert.ok(dayLines(html).includes("5 Ekim Pazartesi: 12.265 dolu dönem"), dayLines(html).slice(78, 82).join("\n"));
});

test("statistics cards reuse their number and date formatters", (t) => {
  render(createElement(UsageHeatmap, { view }));
  const numbers = t.mock.method(Intl, "NumberFormat");
  const dates = t.mock.method(Intl, "DateTimeFormat");
  render(createElement(UsageHeatmap, { view }));
  assert.equal(numbers.mock.callCount(), 0);
  assert.equal(dates.mock.callCount(), 0);
});

test("statistics messages carry the panda for their state, none while loading", () => {
  const scene = (state: Parameters<typeof UsageStatisticsSection>[0]["state"], accountId?: string) =>
    /data-scene="([^"]+)"/.exec(render(createElement(UsageStatisticsSection, { state, accounts, zone: ZONE, accountId })))?.[1];
  assert.equal(scene({ loading: false, error: "boom" }), "trouble");
  assert.equal(scene({ view: emptyView("unavailable"), loading: false }), "trouble");
  assert.equal(scene({ view: emptyView("empty"), loading: false }), "collecting");
  assert.equal(scene({ view: emptyView("empty"), loading: false }, "c"), "lookout");
  assert.equal(scene({ loading: false }), "lookout");
  assert.equal(scene({ loading: true }), undefined);
});

test("every statistics message panda is playful: a click on it plays a trick", () => {
  const html = (state: Parameters<typeof UsageStatisticsSection>[0]["state"], accountId?: string) =>
    render(createElement(UsageStatisticsSection, { state, accounts, zone: ZONE, accountId }));
  const playful = /<span data-playful="true" class="inline-block shrink-0 overflow-hidden" style="width:72px;height:72px"><svg[^>]*data-scene="([^"]+)"/;
  assert.equal(playful.exec(html({ loading: false, error: "boom" }))?.[1], "trouble");
  assert.equal(playful.exec(html({ view: emptyView("unavailable"), loading: false }))?.[1], "trouble");
  assert.equal(playful.exec(html({ view: emptyView("empty"), loading: false }))?.[1], "collecting");
  assert.equal(playful.exec(html({ view: emptyView("empty"), loading: false }, "c"))?.[1], "lookout");
  assert.equal(playful.exec(html({ loading: false }))?.[1], "lookout");
  // Loading draws no panda, and a statistics view has none to click.
  assert.doesNotMatch(html({ loading: true }), /data-playful/);
  assert.doesNotMatch(html({ view, loading: false }), /data-playful/);
});

test("the Limits tab's tiles and days never show tokens or the API value", () => {
  assert.doesNotMatch(text(render(createElement(SummaryTiles, { view }))), /API karşılığı|token/);
  assert.doesNotMatch(text(render(createElement(DailyChart, { view, accounts, zone: ZONE }))), /\$/);
});
