import test from "node:test";
import assert from "node:assert/strict";
import { act, createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { Overview } from "../src/pages/Overview";
import { ProviderBoard } from "../src/pages/overview/ProviderBoard";
import { TodayCard } from "../src/pages/overview/TodayCard";
import { ProviderPane, relayProviders } from "../src/features/Providers";
import { suggestedAccount, switchTarget } from "../shared/usage";
import { DesktopActionBody } from "../src/app/DesktopActionDialog";
import type { PageId } from "../src/app/routes";
import { columnOf, drawnInUse, drawnLines, lineOf, readText, slotOf } from "./account-lines";
import { fakeDom, find, readableText, textOf, type Fake } from "./fake-dom";
import { RelayContext, type Relay } from "../src/data/relay-context";
import { I18nContext } from "../src/data/i18n";
import { i18nValue } from "./i18n";
import { DEFAULT_PLANNING, DEFAULT_SETTINGS, type Account, type AccountUsage, type AuthFlow, type DesktopState, type Diagnostics, type Snapshot, type UsageIssue } from "../shared/types";

const NOW = Date.now();
const iso = (ms: number) => new Date(ms).toISOString();
const acct = (id: string, name: string, plan: "pro" | "max5", desktop = true): Account => ({
  id, name, kind: "personal", group: "personal", color: "olive", createdAt: iso(NOW),
  planning: { plan, capacityWeight: 1 },
  // Usage is read through the usage sign-in, so a healthy account has one.
  auth: { loggedIn: true, email: `${id}@example.com`, checkedAt: iso(NOW) },
  ...(desktop ? { desktop: { accountUuid: "00000000-0000-4000-8000-000000000001", orgId: "00000000-0000-4000-8000-000000000002", savedAt: iso(NOW), email: `${id}@example.com` } } : {}),
});
const use = (id: string, five: number, week: number, reset?: number): AccountUsage => ({
  accountId: id, status: "ready", stale: false, checkedAt: iso(NOW - 60_000),
  fiveHour: { usedPercent: five, ...(reset ? { resetsAt: iso(reset) } : {}) },
  sevenDay: { usedPercent: week, resetsAt: iso(NOW + 4 * 86_400_000) },
});

function relayFor(active: Account | undefined, accounts: Account[], usage: Record<string, AccountUsage>, extra: Partial<Relay> = {}): Relay {
  return {
    api: {},
    preview: false,
    error: "",
    notice: "",
    accounts,
    active,
    settings: DEFAULT_SETTINGS,
    busy: "",
    usageBusy: new Set<string>(),
    desktopBusy: false,
    hasUnclaimedDesktop: false,
    desktop: { available: true, running: true, organizations: [], busy: false, recoveryRequired: false, errorRevision: 0, activeProfileId: active?.id },
    data: { settings: DEFAULT_SETTINGS, usage, accounts, authFlows: [] } as unknown as Snapshot,
    requestDesktop() {},
    setSetupId() {},
    refreshUsage: async () => {},
    action: async () => {},
    ...extra,
  } as unknown as Relay;
}
const render = (relay: Relay) =>
  renderToStaticMarkup(
    createElement(
      I18nContext.Provider,
      { value: i18nValue("tr") },
      createElement(RelayContext.Provider, { value: relay }, createElement(Overview, { go: () => {}, now: NOW })),
    ),
  );

test("the Overview says who is in use and what is left, who comes next, and how the day runs", () => {
  const active = acct("active", "Kişisel · Max", "max5");
  const vertex = acct("vertex", "Vertex", "pro");
  const usage = {
    active: { ...use("active", 38, 78, NOW + 2 * 3_600_000), modelWindows: [{ key: "seven_day_opus", label: "Opus", usedPercent: 7 }] },
    vertex: use("vertex", 12, 31),
  };
  const html = render(relayFor(active, [active, vertex], usage, { suggestion: vertex }));
  // The account in use, by name: the fuller limit large, then the other one. Its plan and a model's
  // limit with room are in its details.
  const inUse = drawnInUse(html)!;
  assert.deepEqual([inUse.name, inUse.figure, inUse.figureTone, inUse.meter], ["Kişisel · Max", "%78kullanıldı", "warn", "Hafta %78"]);
  assert.deepEqual(inUse.lines, [["Haftalık limit", "4 gün sonra yenilenir"], ["5 saat", "%38"]]);
  assert.match(inUse.html, /<span class="sr-only">Kullanımda<\/span>/);
  assert.doesNotMatch(html, /Max 5×|Opus/);
  // No suggestion band: the suggested account comes first among the others, its switch filled.
  assert.doesNotMatch(html, /uyarı eşiğini geçti|Önerilen|Geçişi incele/);
  const [next, ...rest] = drawnLines(columnOf(html));
  assert.deepEqual(rest, []);
  assert.deepEqual([next.id, next.name, next.figure], ["vertex", "Vertex", "%31"]);
  assert.deepEqual([next.step?.words, next.step?.label, next.step?.strong, next.waits], ["Geç", "Vertex hesabına geç", true, false]);
  // Today: the hours and how switching runs. Early start is off, so it has nothing to say.
  assert.match(html, /<h2[^>]*>Bugün<\/h2>/);
  assert.equal(said(html, "today-switching"), "otomatik geçiş kapalı");
  assert.equal(slotOf(html, "today-early-start"), undefined);
  assert.doesNotMatch(html, />Otomasyon<\/h2>|Otomatik başlatma|Claude uygulaması kapanınca hazırla/);
  // Refresh, how old the figures are and bring-to-front live in the page header.
  assert.match(html, /<span[^>]*title="[^"]*güncellendi[^"]*">1 dk önce<\/span><button[^>]*aria-label="Limitleri yenile"/);
  assert.match(html, /<button[^>]*>Claude uygulamasını aç<\/button>/);
});

test("overview without an active account offers onboarding", () => {
  const emptyHtml = render(relayFor(undefined, [], {}));
  assert.match(emptyHtml, /İlk hesabını ekle/);
  assert.match(emptyHtml, /Her hesabı bir kez bağla\. Sonra buradan geç\./);
  assert.match(/<svg[^>]*data-scene="welcome"[^>]*>/.exec(emptyHtml)?.[0] ?? "", /width="88"/);
  assert.match(emptyHtml, /Hesap ekle/);
  assert.doesNotMatch(emptyHtml, /Henüz hesap yok/);
  assert.doesNotMatch(emptyHtml, /Başka hesap yok/);
  assert.doesNotMatch(emptyHtml, /CLAUDE UYGULAMASINDA AÇIK/);
});

test("before the first snapshot the accounts are placeholders, not the onboarding", () => {
  const html = render(relayFor(undefined, [], {}, { data: undefined }));
  assert.match(html, /data-slot="provider-board-skeleton" aria-busy="true"/);
  assert.doesNotMatch(html, /İlk hesabını ekle|Hesap ekle|data-scene=/);
});

/** What a slot says, as it is read. */
const said = (html: string, slot: string) => {
  const found = slotOf(html, slot);
  return found && readText(found.html);
};
/** Every "Geç" the Overview shows without the pointer or the focus. */
const offeredSwitches = (html: string) => drawnLines(html).filter((l) => l.step?.words === "Geç" && !l.waits);

/** Mounts the board, runs `act` on it, and returns where the page went. */
async function onBoard(relay: Relay, use: (container: Fake, click: (node: unknown) => Promise<void>) => Promise<void>): Promise<string> {
  const dom = fakeDom();
  dom.install();
  const location = { hash: "#/genel" };
  Object.assign(globalThis.window, { location });
  try {
    const { createRoot } = await import("react-dom/client");
    const root = createRoot(dom.container as unknown as Element);
    await act(async () =>
      root.render(
        createElement(
          I18nContext.Provider,
          { value: i18nValue("tr") },
          createElement(RelayContext.Provider, { value: relay }, createElement(ProviderBoard, { now: NOW })),
        ),
      ),
    );
    await use(dom.container as unknown as Fake, async (node) => {
      assert.ok(node, "the element is drawn");
      await act(async () => dom.dispatch(node as never, "click", { detail: 1 }));
    });
    await act(async () => root.unmount());
    return location.hash;
  } finally {
    dom.uninstall();
  }
}
const attributeOf = (node: Fake, name: string) => (node as { attributes?: Map<string, string> }).attributes?.get?.(name);
const byAttribute = (container: Fake, name: string, value: string) => find(container, (n) => attributeOf(n, name) === value);

test("an account without a Claude app sign-in offers to save it, on its own page, and no switch", async () => {
  const active = acct("active", "Kişisel · Max", "max5");
  const other = acct("other", "Studio", "pro", false);
  const setups: (string | undefined)[] = [];
  const relay = relayFor(active, [active, other], { active: use("active", 10, 10) }, { setSetupId: (id) => void setups.push(id) });
  const line = lineOf(render(relay), "Studio");
  assert.deepEqual([line.step?.words, line.waits], ["Girişi kaydet", false]);
  assert.equal(offeredSwitches(render(relay)).length, 0);
  // The step opens the account's page at the sign-in to save.
  assert.equal(await onBoard(relay, (c, click) => click(byAttribute(c, "aria-label", "Girişi kaydet: Claude uygulaması girişini kaydet · Studio"))), "#/hesaplar/other");
  assert.deepEqual(setups, ["other"]);
  // Anywhere else the line opens the page alone.
  assert.equal(await onBoard(relay, (c, click) => click(byAttribute(c, "data-account", "other"))), "#/hesaplar/other");
  assert.deepEqual(setups, ["other"]);
});

test("the Overview says how switching runs and leaves the choice to its page, and Today opens Planning", async () => {
  const active = acct("active", "Kişisel · Max", "max5");
  const accounts = [active, acct("other", "Vertex", "pro")];
  // The choice and its lock while a handoff runs live in Settings → Switching; the Overview only says it.
  for (const status of ["switching", "continuing", "watching"] as const) {
    const relay = relayFor(active, accounts, { active: use("active", 10, 10) });
    (relay.data as Snapshot).fleet = { enabled: true, status, sourceId: "active", targetId: "active" };
    const html = render(relay);
    assert.doesNotMatch(html, /id="automation-mode"|role="switch"|role="radio"/, status);
    assert.equal(said(html, "today-switching"), "geçiş: limit dolunca", status);
  }
  // Today's link opens its page.
  const opened: PageId[] = [];
  const dom = fakeDom();
  dom.install();
  readableText();
  try {
    const { createRoot } = await import("react-dom/client");
    const root = createRoot(dom.container as unknown as Element);
    await act(async () =>
      root.render(
        createElement(
          I18nContext.Provider,
          { value: i18nValue("tr") },
          createElement(
            RelayContext.Provider,
            { value: relayFor(active, accounts, { active: use("active", 10, 10) }) },
            createElement(TodayCard, { go: (page: string) => void opened.push(page as PageId), now: NOW }),
          ),
        ),
      ),
    );
    const link = find(dom.container as unknown as Fake, (n) => n.tagName === "button" && textOf(n).startsWith("Planlama"));
    assert.ok(link);
    await act(async () => dom.dispatch(link, "click", { detail: 1 }));
    assert.deepEqual(opened, ["planlama"]);
    await act(async () => root.unmount());
  } finally {
    dom.uninstall();
  }
});

test("the next account comes first: the suggested one with a filled switch, else the one Relay would choose", () => {
  const active = acct("active", "Kişisel · Max", "max5");
  const x = acct("x", "Xeno", "max5");
  const y = acct("y", "Yarn", "pro");
  const usage = { active: use("active", 40, 50), x: use("x", 30, 40), y: use("y", 5, 5) };
  // Nothing is near its limit: the account automatic switching would take leads, quietly.
  const chosen = switchTarget(active, [active, x, y], usage, DEFAULT_SETTINGS, NOW)!;
  const other = chosen.id === "x" ? y : x;
  const calm = drawnLines(render(relayFor(active, [active, x, y], usage)));
  assert.deepEqual(calm.map((l) => [l.name, l.step?.words, l.step?.strong, l.waits]), [
    [chosen.name, "Geç", false, false],
    [other.name, "Geç", false, true],
  ]);
  // Relay suggests one: that one leads whatever the others have, with the page's one filled switch.
  const due = drawnLines(render(relayFor(active, [active, x, y], usage, { suggestion: other })));
  assert.deepEqual(due.map((l) => [l.name, l.step?.strong, l.waits]), [
    [other.name, true, false],
    [chosen.name, false, true],
  ]);
});

test("every switch is disabled, and says why, while the Claude app is busy, pending or needs recovery", () => {
  const active = acct("active", "Kişisel · Max", "max5");
  const other = acct("other", "Vertex", "pro");
  const third = acct("third", "Alto", "pro");
  const usage = { active: use("active", 90, 10), other: use("other", 10, 10), third: use("third", 50, 10) };
  const board = (extra: Partial<Relay>) => render(relayFor(active, [active, other, third], usage, { suggestion: other, ...extra }));
  const free = board({});
  assert.deepEqual(drawnLines(free).map((l) => [l.name, l.step?.disabled]), [["Vertex", false], ["Alto", false]]);
  assert.equal(said(free, "switch-reason"), undefined);
  const recovery = { available: true, running: true, organizations: [], busy: false, recoveryRequired: true, errorRevision: 0, activeProfileId: "active" };
  for (const [extra, reason] of [
    [{ desktopBusy: true }, "Claude uygulamasında bir işlem sürüyor."],
    [{ pendingDesktop: other }, "Önce devam eden Claude uygulaması girişini tamamla veya iptal et."],
    [{ desktop: recovery }, "Önce Claude uygulaması yedeğini geri yükle."],
  ] as [Partial<Relay>, string][]) {
    const html = board(extra);
    // On the title of each, and once in words under the accounts.
    assert.deepEqual(drawnLines(html).map((l) => [l.step?.disabled, l.step?.title]), [[true, reason], [true, reason]], reason);
    assert.equal(said(html, "switch-reason"), reason);
  }
});

test("stale and unlinked accounts are never recommended", () => {
  const active = acct("active", "Kişisel · Max", "max5");
  const stale = acct("stale", "Stale", "pro");
  const unlinked = acct("unlinked", "Loose", "pro", false);
  // The account in use is past the warning threshold, so the app looks for another.
  const usage = {
    active: use("active", 95, 40),
    stale: { ...use("stale", 0, 0), checkedAt: iso(NOW - 3_600_000) },
    unlinked: use("unlinked", 0, 0),
  };
  // The suggestion the hero shows (useRelay's) passes over both; a fresh, linked account would be the one.
  assert.equal(suggestedAccount(active, [active, stale, unlinked], usage, DEFAULT_SETTINGS, NOW), undefined);
  const fresh = acct("fresh", "Fresh", "pro");
  assert.equal(suggestedAccount(active, [active, stale, unlinked, fresh], { ...usage, fresh: use("fresh", 0, 0) }, DEFAULT_SETTINGS, NOW)?.id, "fresh");
  const html = render(relayFor(active, [active, stale, unlinked], usage));
  assert.equal(offeredSwitches(html).length, 0);
  // An old reading keeps its figure, faded, and says how old it is; a fresh one is not faded.
  const old = lineOf(html, "Stale");
  assert.deepEqual([old.figure, old.faded], ["%0", true]);
  assert.match(old.html, /title="1 sa önce okundu"/);
  assert.equal(lineOf(html, "Loose").faded, false);
});

test("the account in use says what is wrong in place of a figure, with the step that mends it", () => {
  const active = acct("active", "Kişisel · Max", "max5");
  const failed = (issue: UsageIssue): AccountUsage => ({ accountId: "active", status: "error", stale: true, issue });
  const shown = (account: Account, usage: AccountUsage, extra: Partial<Relay> = {}) => {
    const found = drawnInUse(render(relayFor(account, [account], { active: usage }, extra)))!;
    return [found.words, found.wordsTitle, found.wordsTone, found.step?.words];
  };
  assert.deepEqual(shown(active, failed("expired")), ["Giriş gerekli", "Limit okuma girişi gerekli", "crit", "Bağla"]);
  assert.deepEqual(shown(active, failed("keychain-locked")), ["Anahtarlık izni", "Anahtarlık izni gerekli", "warn", "Yenile"]);
  assert.deepEqual(shown(active, failed("renewal-required")), ["Yenilenmeli", "Bağlantı yenilenmeli", "warn", "Yenile"]);
  // With the last figures still there they stay, and the step says what they need.
  const renewing = drawnInUse(render(relayFor(active, [active], { active: { ...use("active", 1, 1), connectionRenewalRequired: true } })))!;
  assert.deepEqual([renewing.figure, renewing.step?.words, renewing.step?.label], ["%1kullanıldı", "Yenile", "Yenilemeye izin ver · Kişisel · Max"]);
  const stale = { ...use("active", 1, 1), checkedAt: iso(NOW - 3_600_000) };
  const unsigned = drawnInUse(render(relayFor({ ...active, auth: undefined }, [{ ...active, auth: undefined }], { active: stale })))!;
  assert.deepEqual([unsigned.faded, unsigned.step?.words], [true, "Bağla"]);
  // A browser approval in progress has no step here: the words say it.
  const waiting = relayFor(active, [active], { active: stale });
  Object.assign(waiting.data as Snapshot, { authFlows: [{ id: "f", accountId: "active", status: "waiting" }] as unknown as AuthFlow[] });
  const approving = drawnInUse(render(waiting))!;
  assert.deepEqual([approving.lines[0][1], approving.step], ["Tarayıcıda onayla", undefined]);
  // Old but healthy: faded, with how old it is.
  const old = drawnInUse(render(relayFor(active, [active], { active: stale })))!;
  assert.deepEqual([old.faded, old.lines[0][1], old.step], [true, "1 sa önce okundu", undefined]);
  assert.equal(drawnInUse(render(relayFor(active, [active], { active: use("active", 1, 1) })))!.faded, false);
  // Another account's problem is on its line: why, and its step.
  const other = acct("other", "Vertex", "pro");
  const line = lineOf(render(relayFor(active, [active, other], { active: use("active", 10, 10), other: { ...failed("expired"), accountId: "other" } })), "Vertex");
  assert.deepEqual([line.figure, line.step?.words, line.waits], ["", "Bağla", false]);
});

test("onboarding with saved accounts but none open looks out instead of greeting", () => {
  const other = acct("other", "Studio", "pro");
  const html = render(relayFor(undefined, [other], {}, { hasUnclaimedDesktop: true }));
  assert.match(/<svg[^>]*data-scene="lookout"[^>]*>/.exec(html)?.[0] ?? "", /width="56"/);
  assert.doesNotMatch(html, /data-scene="welcome"|İlk hesabını ekle/);
  assert.match(html, /Claude uygulaması hesabı eşleştirilmedi/);
  // Every profile has a Claude app sign-in, so the button adds, as its click does.
  assert.match(html, /<button[^>]*>(?:(?!<\/button>)[\s\S])*?Hesap ekle<\/button>/);
  assert.doesNotMatch(html, /Hesabı eşleştir</);
});

test("today's card shows a lookout panda when automatic start has no planned account", () => {
  const active = acct("active", "Kişisel · Max", "max5");
  const usage = { active: use("active", 10, 10) };
  const settings = { ...DEFAULT_SETTINGS, planning: { ...DEFAULT_PLANNING, autoStart: true, accounts: [] } };
  const html = render(relayFor(active, [active], usage, { settings }));
  assert.equal(said(html, "today-early-start"), "plana hesap eklenmedi");
  assert.match(/<svg[^>]*data-scene="lookout"[^>]*>/.exec(html)?.[0] ?? "", /width="32"/);
  assert.doesNotMatch(render(relayFor(active, [active], usage)), /data-scene="lookout"/);
});

test("today's part names the day's work hours and how switching runs, with an hour axis under planned starts", () => {
  const active = acct("active", "Kişisel · Max", "max5");
  const usage = { active: use("active", 10, 10) };
  const at = (now: number, planning: Partial<typeof DEFAULT_PLANNING> = {}) => {
    const settings = { ...DEFAULT_SETTINGS, planning: { ...DEFAULT_PLANNING, weekday: { enabled: true, start: "09:00", end: "17:00" }, ...planning } };
    return renderToStaticMarkup(
      createElement(
        I18nContext.Provider,
        { value: i18nValue("tr") },
        createElement(
          RelayContext.Provider,
          { value: relayFor(active, [active], usage, { settings }) },
          createElement(Overview, { go: () => {}, now }),
        ),
      ),
    );
  };
  const work = (html: string) => readText(/<span[^>]*title="[^"]*çalışma[^"]*"[^>]*>([^<]*)<\/span>/i.exec(slotOf(html, "today")!.html)?.[1] ?? "");
  // A Friday noon in Istanbul: the weekday's hours.
  const friday = Date.parse("2026-10-23T09:00:00Z");
  assert.equal(work(at(friday)), "09:00 – 17:00");
  assert.equal(said(at(friday), "today-switching"), "otomatik geçiş kapalı");
  // Saturday: the weekend's hours, off by default.
  const saturday = Date.parse("2026-10-24T09:00:00Z");
  assert.equal(work(at(saturday)), "Bugün çalışma yok");
  assert.equal(work(at(saturday, { weekend: { enabled: true, start: "11:00", end: "15:00" } })), "11:00 – 15:00");
  // The axis, once there are starts to read off it: 00 06 12 18 24, at the day's quarters, the ends inside the track.
  assert.doesNotMatch(at(friday), />06<\/span>/);
  const axis = [...at(friday, { autoStart: true, accounts: [{ id: "active" }] }).matchAll(/<span class="absolute top-0([^"]*)" style="left:([\d.]+)%">(\d\d)<\/span>/g)].map(
    ([, shift, left, hour]) => `${hour}@${Number(left).toFixed(0)}${shift.trim() ? ` ${shift.trim()}` : ""}`,
  );
  assert.deepEqual(axis, ["00@0", "06@25 -translate-x-1/2", "12@50 -translate-x-1/2", "18@75 -translate-x-1/2", "24@100 -translate-x-full"]);
});

test("today's card calls automatic start early start in both languages", () => {
  const active = acct("active", "Kişisel · Max", "max5");
  const vertex = acct("vertex", "Vertex", "pro");
  const usage = {
    active: use("active", 10, 10),
    vertex: use("vertex", 10, 10),
  };
  const settings = {
    ...DEFAULT_SETTINGS,
    planning: {
      ...DEFAULT_PLANNING,
      autoStart: true,
      accounts: [{ id: "active" }, { id: "vertex" }],
    },
  };
  const planning = {
    enabled: true,
    running: false,
    accounts: [],
    attempts: [],
    plannedToday: 2,
    next: { accountId: "vertex", at: iso(NOW + 3_600_000) },
  };
  const relay = relayFor(active, [active, vertex], usage, {
    settings,
    data: {
      settings,
      usage,
      accounts: [active, vertex],
      authFlows: [],
      planning,
    } as unknown as Snapshot,
  });
  const html = render(relay);
  assert.match(said(html, "today-early-start") ?? "", /^sonraki başlatma \d\d:\d\d Vertex$/);
  // With no automation card, Today's line is where the next start is said.
  assert.doesNotMatch(html, />Sonraki başlatma<\/span>|>Otomasyon<\/h2>/);
  assert.doesNotMatch(html, /Otomatik başlatma/);
  const en = renderToStaticMarkup(
    createElement(
      I18nContext.Provider,
      { value: i18nValue("en") },
      createElement(
        RelayContext.Provider,
        { value: relay },
        createElement(Overview, { go: () => {}, now: NOW }),
      ),
    ),
  );
  assert.equal(said(en, "today-switching"), "automatic switching off");
  assert.match(said(en, "today-early-start") ?? "", /^next start \d\d:\d\d Vertex$/);
  assert.doesNotMatch(en, /Automatic start/);
  const off = render(
    relayFor(active, [active], { active: use("active", 10, 10) }),
  );
  // Off, it has nothing to say on the Overview.
  assert.equal(said(off, "today-early-start"), undefined);
});

test("the onboarding and the today lookout pandas are playful, the welcome and the lookouts alike", () => {
  const playful = (scene: string, size: number) =>
    new RegExp(`<span data-playful="true" class="inline-block shrink-0 overflow-hidden" style="width:${size}px;height:${size}px"><svg[^>]*data-scene="${scene}"`);
  // The welcome (no account yet) is 88 px and the pairing lookout 56 px.
  assert.match(render(relayFor(undefined, [], {})), playful("welcome", 88));
  assert.match(render(relayFor(undefined, [acct("other", "Studio", "pro")], {}, { hasUnclaimedDesktop: true })), playful("lookout", 56));
  // Today's lookout is 32 px.
  const active = acct("active", "Kişisel · Max", "max5");
  const usage = { active: use("active", 10, 10) };
  const settings = { ...DEFAULT_SETTINGS, planning: { ...DEFAULT_PLANNING, autoStart: true, accounts: [] } };
  assert.match(render(relayFor(active, [active], usage, { settings })), playful("lookout", 32));
  // An overview with an account open and a plan has no panda to click.
  assert.doesNotMatch(render(relayFor(active, [active], usage)), /data-playful/);
});

test("how switching runs is set in text-xs, and nothing on the Overview in 11 px", () => {
  const active = acct("active", "Kişisel · Max", "max5");
  const html = render(relayFor(active, [active, acct("other", "Vertex", "pro")], { active: use("active", 10, 10) }));
  assert.match(slotOf(html, "today-switching")!.tag, /\btext-xs\b/);
  assert.doesNotMatch(html, /text-\[11px\]/);
});

// A friend's first minutes: no Claude app or CLI found yet, Code never opened, no account.
const firstRun = (extra: { desktop?: Partial<DesktopState>; diagnostics?: Partial<Diagnostics>; accounts?: Account[] } = {}) => {
  const accounts = extra.accounts ?? [];
  return relayFor(undefined, accounts, {}, {
    desktop: { available: true, running: false, organizations: [], busy: false, recoveryRequired: false, errorRevision: 0, ...extra.desktop },
    data: {
      settings: DEFAULT_SETTINGS, usage: {}, accounts, authFlows: [],
      // The CLI step exists only off macOS: there the Claude app's sign-in reads the limits.
      diagnostics: { platform: "linux", dataDir: "/tmp", desktopSupported: false, executable: undefined, error: "Claude Code bulunamadı.", ...extra.diagnostics },
    } as unknown as Snapshot,
  });
};
const renderIn = (language: "tr" | "en", relay: Relay) =>
  renderToStaticMarkup(
    createElement(
      I18nContext.Provider,
      { value: i18nValue(language) },
      createElement(RelayContext.Provider, { value: relay }, createElement(Overview, { go: () => {}, now: NOW })),
    ),
  );
const checklist = (html: string) => slotOf(html, "setup")?.html ?? "";
const codeOpenNoCli = (diagnostics: Partial<Diagnostics> = {}) =>
  firstRun({
    desktop: { currentAccountUuid: "00000000-0000-4000-8000-000000000001", organizations: ["00000000-0000-4000-8000-000000000002"] },
    diagnostics,
  });
const item = (html: string, key: string) =>
  [...html.matchAll(/<li([^>]*data-step="([^"]+)"[^>]*)>([\s\S]*?)<\/li>/g)]
    .filter((m) => m[2] === key)
    .map((m) => m[1] + m[3])[0] ?? "";

test("a first run lists the prerequisites, each with a mark, a reason and an action; the CLI waits for Code", () => {
  const html = render(firstRun({ desktop: { available: false } }));
  const list = checklist(html);
  assert.ok(list, "the checklist renders");
  const app = item(list, "desktop");
  assert.match(app, /data-met="false"/);
  assert.match(app, /Claude uygulaması/);
  assert.match(app, /Relay için Claude uygulaması gerekir\./);
  assert.match(app, /<a[^>]*href="https:\/\/claude\.ai\/download"[^>]*target="_blank"[^>]*>İndir<\/a>/);
  // Opening Code makes the Claude app download its own Claude Code: no CLI row before it.
  assert.equal(item(list, "cli"), "");
  const code = item(list, "code");
  assert.match(code, /data-met="false"/);
  assert.match(code, /Code sekmesi açıldı/);
  assert.match(code, /Claude uygulamasında sol menüden Code’u bir kez aç\./);
  const cli = item(checklist(render(codeOpenNoCli())), "cli");
  assert.match(cli, /data-met="false"/);
  assert.match(cli, /Claude Code CLI/);
  assert.match(cli, /Bulunamadı/);
  assert.match(cli, /Limitleri okumak için gerekir\./);
  assert.match(cli, /<a[^>]*href="https:\/\/docs\.anthropic\.com\/en\/docs\/claude-code\/setup"[^>]*target="_blank"/);
  assert.match(cli, /<button[^>]*>Dosyayı seç<\/button>/);
});

test("met steps fold into one done line, then the list guides to the accounts and hides once Relay can switch", () => {
  const partial = checklist(render(firstRun()));
  // The Claude app found: folded into the done line, with no Download link.
  assert.equal(item(partial, "desktop"), "");
  assert.match(item(partial, "done"), /Claude uygulaması/);
  assert.doesNotMatch(partial, /İndir/);
  // With the Claude app there, the Code step opens Claude on Code.
  assert.match(item(partial, "code"), /<button[^>]*>Code’u aç<\/button>/);
  assert.match(item(checklist(render(firstRun({ desktop: { running: true } }))), "code"), /<button[^>]*>Code’u aç<\/button>/);
  const codeOpen = {
    desktop: { currentAccountUuid: "00000000-0000-4000-8000-000000000001", organizations: ["00000000-0000-4000-8000-000000000002"] },
    diagnostics: { executable: "/usr/local/bin/claude", version: "2.1.300 (Claude Code)", error: undefined },
  };
  // The prerequisites met, the list goes on: the accounts (one step for both), then when to switch.
  const ready = checklist(render(firstRun(codeOpen)));
  assert.match(item(ready, "done"), /Claude uygulaması · Code sekmesi açıldı/);
  assert.equal(item(ready, "first"), "");
  assert.equal(item(ready, "second"), "");
  // The fixture is Linux: "this computer", not "this Mac".
  assert.match(item(ready, "accounts"), /data-met="false"[\s\S]*Hesaplarını ekle[\s\S]*0 \/ 2[\s\S]*bu bilgisayarda bulunan hesapları tek seferde ekler/);
  // No account yet: the welcome card above holds the only Add account; the later step waits.
  assert.doesNotMatch(item(ready, "accounts"), /<button/);
  assert.doesNotMatch(item(ready, "mode"), /<button/);
  // One account: the step offers its own Add account.
  const one = checklist(render(firstRun({ ...codeOpen, accounts: [acct("one", "Kişisel", "pro")] })));
  assert.match(item(one, "accounts"), /1 \/ 2[\s\S]*Bir hesap daha gerekiyor[\s\S]*<button[^>]*>Hesap ekle<\/button>/);
  // Two accounts: when to switch, with Choose; on macOS the extension is optional.
  const two = [acct("one", "Kişisel", "pro"), acct("two", "Vertex", "pro")];
  const pair = checklist(render(firstRun({ ...codeOpen, accounts: two, diagnostics: { ...codeOpen.diagnostics, platform: "darwin" } })));
  assert.match(item(pair, "done"), /Hesaplarını ekle/);
  assert.match(item(pair, "mode"), /Ne zaman geçileceğini seç[\s\S]*<button[^>]*>Seç<\/button>/);
  assert.match(item(pair, "extension"), /İsteğe bağlı/);
  // A mode chosen on Windows: only the optional open at login is left, with Turn on and Skip.
  const done = firstRun({ ...codeOpen, accounts: two, diagnostics: { ...codeOpen.diagnostics, platform: "win32" } });
  done.settings = { ...done.settings, autoSwitchMode: "after-exit" };
  assert.match(
    item(checklist(render(done)), "login"),
    /Relay’i oturum açılınca başlat[\s\S]*İsteğe bağlı[\s\S]*Planlama, otomatik geçiş ve ağ geçidi yalnızca Relay açıkken çalışır\.[\s\S]*<button[^>]*>Aç<\/button>[\s\S]*<button[^>]*>Atla<\/button>/,
  );
  // Open at login on as well: nothing left to say.
  done.settings = { ...done.settings, launchAtLogin: true };
  assert.equal(checklist(render(done)), "");
  // Linux offers the optional extension step as macOS does.
  const linux = firstRun({ ...codeOpen, accounts: two, diagnostics: { ...codeOpen.diagnostics, platform: "linux" } });
  linux.settings = { ...linux.settings, autoSwitchMode: "after-exit" };
  assert.match(item(checklist(render(linux)), "extension"), /İsteğe bağlı/);
  // Until both snapshots arrive, nothing is ticked or crossed.
  const loading = relayFor(undefined, [], {});
  assert.equal(checklist(render(loading)), "");
});

test("an outdated CLI names the version found and the minimum", () => {
  const cli = item(checklist(render(codeOpenNoCli({ executable: "/usr/local/bin/claude", version: "2.1.200 (Claude Code)", error: undefined }))), "cli");
  assert.match(cli, /data-met="false"/);
  assert.match(cli, /2\.1\.200 \(Claude Code\) · 2\.1\.296 veya üstü gerekir/);
  // A CLI the Claude app accepts but that cannot read limits is not ticked.
  const between = item(checklist(render(codeOpenNoCli({ executable: "/usr/local/bin/claude", version: "2.1.290 (Claude Code)", error: undefined }))), "cli");
  assert.match(between, /data-met="false"/);
  assert.match(between, /2\.1\.290 \(Claude Code\) · 2\.1\.296 veya üstü gerekir/);
});

test("the CLI's Choose file reuses the Settings picker", async () => {
  const calls: string[] = [];
  const relay = firstRun();
  relay.action = (async (name: string, fn: () => Promise<unknown>) => {
    calls.push(name);
    await fn();
    return true;
  }) as Relay["action"];
  relay.api = { pickExecutable: async () => void calls.push("pick") } as unknown as Relay["api"];
  const { chooseCliFile } = await import("../src/features/CliSetup");
  chooseCliFile(relay);
  await new Promise((r) => setImmediate(r));
  assert.deepEqual(calls, ["executable", "pick"]);
});

test("the checklist speaks English with the glossary names", () => {
  const html = renderIn("en", firstRun({ desktop: { available: false } }));
  const cli = renderIn("en", codeOpenNoCli());
  assert.match(html, /Set up Relay/);
  assert.match(html, /Claude app/);
  assert.match(html, /Relay needs the Claude app\./);
  assert.match(html, />Download<\/a>/);
  assert.match(cli, /Relay uses it to read the limits\./);
  assert.match(cli, />Choose file<\/button>/);
  assert.match(html, /Code tab opened/);
  assert.match(html, /Open Code one time from the Claude app sidebar/);
});

test("with no account, the overview offers the first one once and hides Today and automation", () => {
  const html = render(firstRun());
  // The greeting's button is the only offer; the empty accounts card is not shown.
  assert.equal(html.match(/>Hesap ekle<\/button>/g)?.length, 1);
  assert.doesNotMatch(html, /Henüz hesap yok/);
  assert.doesNotMatch(html, /Başka hesap yok/);
  assert.doesNotMatch(html, /Planlama →/);
  assert.doesNotMatch(html, /Otomatik geçiş/);
  assert.doesNotMatch(html, /Otomasyon/);
  const en = renderIn("en", firstRun());
  assert.equal(en.match(/>Add account<\/button>/g)?.length, 1);
});

test("Today shows from one connected account and says how switching runs; there is no automation card", () => {
  const one = acct("one", "Kişisel", "pro");
  const loose = acct("loose", "Studio", "pro", false);
  const two = acct("two", "Vertex", "pro");
  const usage = { one: use("one", 10, 10) };
  const single = render(relayFor(one, [one, loose], usage));
  const pair = render(relayFor(one, [one, two], usage));
  for (const html of [single, pair]) {
    assert.match(html, /Planlama →/);
    assert.equal(said(html, "today-switching"), "otomatik geçiş kapalı");
    assert.doesNotMatch(html, />Otomasyon<\/h2>|>Otomatik geçiş</);
  }
  // Without a Claude app sign-in there is no day to plan.
  assert.doesNotMatch(render(relayFor(loose, [loose], {})), /Planlama →/);
});

test("the welcome says what to do first, in both languages", () => {
  assert.match(render(firstRun()), /İlk hesabını ekle<\/div><p[^>]*>Her hesabı bir kez bağla\. Sonra buradan geç\.<\/p>/);
  assert.match(renderIn("en", firstRun()), /Add your first account<\/div><p[^>]*>Connect each account one time\. Then switch here\.<\/p>/);
});

const welcomeButton = (html: string) => {
  const card = html.slice(0, html.indexOf('data-slot="setup"'));
  const button = /<button[^>]*>(?:(?!<\/button>)[\s\S])*?Hesap ekle<\/button>/.exec(card)?.[0] ?? "";
  return { button, after: card.slice(card.indexOf(button) + button.length) };
};

test("the welcome button says why it is disabled, next to it", () => {
  const reason = (html: string) => {
    const { button, after } = welcomeButton(html);
    assert.match(button, /disabled=""/);
    return after;
  };
  assert.match(reason(render(firstRun({ desktop: { available: false } }))), /^<p[^>]*>Claude uygulaması bulunamadı; önce onu kur\.<\/p>/);
  assert.match(reason(render(firstRun({ desktop: { recoveryRequired: true } }))), /^<p[^>]*>Önce Claude uygulaması yedeğini geri yükle\.<\/p>/);
  const busy = firstRun();
  busy.desktopBusy = true;
  assert.match(reason(render(busy)), /^<p[^>]*>Claude uygulamasında bir işlem sürüyor\.<\/p>/);
  // Enabled, it explains nothing.
  const idle = welcomeButton(render(firstRun()));
  assert.doesNotMatch(idle.button, /disabled=""/);
  assert.doesNotMatch(idle.after, /^<p/);
});

test("with no profile yet, an unlinked Claude sign-in is added, not linked", () => {
  const relay = firstRun({ desktop: { currentAccountUuid: "00000000-0000-4000-8000-000000000001" } });
  relay.hasUnclaimedDesktop = true;
  const html = render(relay);
  assert.match(html, /İlk hesabını ekle/);
  assert.match(html, /<button[^>]*>(?:(?!<\/button>)[\s\S])*?Hesap ekle<\/button>/);
  assert.doesNotMatch(html, /Hesabı eşleştir/);
});

test("the suggestion's Geç is the one that shows, filled; it asks for the switch and leaves the page", async () => {
  const active = acct("active", "Kişisel · Max", "max5");
  const vertex = acct("vertex", "Vertex", "pro");
  const alto = acct("alto", "Alto", "pro");
  const studio = acct("studio", "Studio", "pro", false);
  const usage = { active: use("active", 90, 40), vertex: use("vertex", 0, 10), alto: use("alto", 30, 24) };
  const requested: string[] = [];
  const relay = relayFor(active, [active, vertex, alto, studio], usage, {
    suggestion: vertex,
    requestDesktop: (account: Account, kind: string) => void requested.push(`${account.id}:${kind}`),
  });
  const html = render(relay);
  assert.deepEqual(offeredSwitches(html).map((l) => [l.name, l.step?.strong]), [["Vertex", true]]);
  // The next one, then the one that needs a step, then the rest.
  assert.deepEqual(drawnLines(html).map((l) => l.name), ["Vertex", "Studio", "Alto"]);
  // A press on a Geç, the waiting one too, asks for that switch and does not open the account.
  const press = (label: string) => onBoard(relay, (c, click) => click(byAttribute(c, "aria-label", label)));
  assert.equal(await press("Vertex hesabına geç"), "#/genel");
  assert.equal(await press("Alto hesabına geç"), "#/genel");
  assert.deepEqual(requested, ["vertex:switch", "alto:switch"]);
});

test("a full account's row says when its limit opens and leads to its page, and the review says when it opens", async () => {
  const active = acct("active", "Kişisel · Max", "max5");
  const full = acct("full", "Dolu", "pro");
  const usage = { active: use("active", 10, 10), full: use("full", 100, 40, NOW + 90 * 60_000) };
  const relay = relayFor(active, [active, full], usage);
  const line = lineOf(render(relay), "Dolu");
  // When it opens stands where its share would, not dimmed.
  assert.match(line.figure, /^\d\d:\d\d’[a-zıi]+ açılır$/);
  assert.equal(line.faded, false);
  // Its line leads to its page, whose switch says the same (the Accounts tests check it).
  assert.equal(await onBoard(relay, (c, click) => click(byAttribute(c, "data-account", "full"))), "#/hesaplar/full");
  // The review before the switch says the limit is full and when it opens.
  const review = renderToStaticMarkup(
    createElement(
      I18nContext.Provider,
      { value: i18nValue("tr") },
      createElement(
        RelayContext.Provider,
        { value: relayFor(active, [active, full], usage, { desktopRequest: { accountId: "full", kind: "switch" } }) },
        createElement(DesktopActionBody),
      ),
    ),
  );
  assert.match(review, /data-slot="switch-full-limit"[^>]*>Bu hesabın limiti dolu; [^<]+ açılır \(1 sa 30 dk sonra\)\. O zamana kadar bu hesapla yeni mesaj gönderemezsin\.</);
  const plain = renderToStaticMarkup(
    createElement(
      I18nContext.Provider,
      { value: i18nValue("tr") },
      createElement(
        RelayContext.Provider,
        { value: relayFor(active, [active, full], { ...usage, full: use("full", 20, 40) }, { desktopRequest: { accountId: "full", kind: "switch" } }) },
        createElement(DesktopActionBody),
      ),
    ),
  );
  assert.doesNotMatch(plain, /switch-full-limit/);
});

test("the other accounts show one figure each: an old one faded, a full one by when it opens, an unread one in words", () => {
  const active = acct("active", "Kişisel · Max", "max5");
  const accounts = [active, ...["Fresh", "Old", "None", "Full", "Spent"].map((name) => acct(name.toLowerCase(), name, "pro"))];
  const usage = {
    active: use("active", 10, 10),
    fresh: use("fresh", 20, 30),
    old: { ...use("old", 20, 30), checkedAt: iso(NOW - 2 * 3_600_000) },
    full: use("full", 100, 30, NOW + 3_600_000),
    spent: { ...use("spent", 100, 30, NOW + 3_600_000), checkedAt: iso(NOW - 2 * 3_600_000) },
  };
  const html = render(relayFor(active, accounts, usage));
  const line = (name: string) => lineOf(html, name);
  assert.deepEqual([line("Fresh").figure, line("Fresh").faded], ["%30", false]);
  assert.deepEqual([line("Old").figure, line("Old").faded], ["%30", true]);
  assert.match(line("Full").figure, /açılır$/);
  // Too old to say when it opens: that it was used up, faded, not how old the reading is alone.
  assert.deepEqual([line("Spent").figure, line("Spent").figureTone, line("Spent").faded], ["Dolu", "crit", true]);
  assert.equal(line("None").figure, "Okunmadı");
  // The one to switch to first, then the rest as they are kept.
  assert.deepEqual(drawnLines(html).map((l) => l.name), ["Fresh", "Old", "None", "Full", "Spent"]);
});

test("the account in use says when Claude is closed, and when its limit is used up", () => {
  const active = acct("active", "Kişisel", "max5");
  const usage = { active: use("active", 10, 10) };
  assert.doesNotMatch(columnOf(render(relayFor(active, [active], usage))), /Claude kapalı/);
  const closed = render(relayFor(active, [active], usage, {
    desktop: { available: true, running: false, organizations: [], busy: false, recoveryRequired: false, errorRevision: 0, activeProfileId: "active" },
  }));
  // Beside the provider's name, before any limit; the figures stay.
  assert.match(columnOf(closed), /<h2[^>]*><svg[\s\S]*?<\/svg>Claude<span[^>]*>Claude kapalı<\/span><\/h2>/);
  assert.equal(drawnInUse(closed)?.figure, "%10kullanıldı");
  // Used up: the word in place of the figure, and when it opens.
  const spent = drawnInUse(render(relayFor(active, [active], { active: use("active", 100, 40, NOW + 3_600_000) })))!;
  assert.deepEqual([spent.figure, spent.figureTone, spent.meter], ["Dolu", "crit", "5 saat Dolu"]);
  assert.equal(spent.lines[0][0], "5 saatlik limit");
  assert.match(spent.lines[0][1], /^\d\d:\d\d’[a-zıi]+ açılır$/);
  assert.deepEqual(spent.lines[1], ["Hafta", "%40"]);
});

test("the Overview lists Antigravity's accounts on the board: the account the app uses, its pools, and the move to another", () => {
  const active = acct("active", "Kişisel · Max", "max5");
  const google = (id: string, name: string): Account => ({
    id, name, kind: "personal", group: "personal", color: "blue", createdAt: iso(NOW), provider: "antigravity",
    auth: { loggedIn: true, email: `${id}@example.com`, checkedAt: iso(NOW) },
  });
  const g1 = google("g1", "AG 1");
  const g2 = google("g2", "AG 2");
  const models = (carbon: number): AccountUsage => ({
    accountId: "", status: "ready", stale: false, checkedAt: iso(NOW - 60_000),
    fiveHour: { usedPercent: 0, resetsAt: iso(NOW + 5 * 3_600_000) },
    modelWindows: [
      { key: "antigravity_gemini_4_carbon_high", label: "Gemini 4 Carbon (High)", usedPercent: carbon, resetsAt: iso(NOW + 25 * 60_000) },
      { key: "antigravity_gemini_4_argon", label: "Gemini 4 Argon", usedPercent: 0, resetsAt: iso(NOW + 5 * 3_600_000) },
    ],
  });
  const usage = { active: use("active", 10, 10), g1: models(100), g2: models(6) };
  const withApp = (antigravity: Snapshot["antigravity"]) => {
    const relay = relayFor(active, [active, g1, g2], usage);
    relay.data = { ...relay.data!, antigravity };
    return relay;
  };
  const column = (html: string) => columnOf(html, "antigravity").replaceAll("&#x27;", "'");
  const plainRelay = withApp({ installed: true, canOpen: false, accountId: "g1" });
  const plain = render(plainRelay);
  // The account the app uses is the column's own; its spent pool leads, with when it opens, the other pool under it.
  const inUse = drawnInUse(plain, "antigravity")!;
  assert.deepEqual([inUse.name, inUse.figure, inUse.figureTone, inUse.lines[0][0]], ["AG 1", "Dolu", "crit", "Gemini 4 Carbon (High)"]);
  assert.match(inUse.lines[0][1], /açılır$/);
  assert.deepEqual(inUse.lines[1], ["Gemini 4 Argon", "%0"]);
  // The other account by its own fullest pool, never the roomiest as "%0".
  const other = lineOf(plain, "AG 2");
  assert.equal(other.figure, "%6");
  // Not on macOS Relay cannot move the app: no button here. Under the accounts, as in the tray's pane, the steps by hand.
  assert.equal(other.step, undefined);
  assert.match(column(plain), /Antigravity'de hesap menüsünden çıkış yap/);
  const pane = renderToStaticMarkup(
    createElement(
      I18nContext.Provider,
      { value: i18nValue("tr") },
      createElement(
        RelayContext.Provider,
        { value: plainRelay },
        createElement(ProviderPane, { view: relayProviders(plainRelay, NOW).find((v) => v.id === "antigravity")!, now: NOW }),
      ),
    ),
  ).replaceAll("&#x27;", "'");
  assert.match(pane, /Antigravity'de hesap menüsünden çıkış yap/);
  // The Antigravity accounts are not among Claude's.
  assert.doesNotMatch(columnOf(plain), /data-account="g\d"/);
  // On macOS with both sign-ins kept: the other account's one button moves the app there, filled since this one is spent.
  const onMac = (state: Partial<NonNullable<Snapshot["antigravity"]>>) => render(withApp({ installed: true, canOpen: true, canSwitch: true, accountId: "g1", ...state }));
  const saved = onMac({ saved: ["g1", "g2"] });
  const go = lineOf(saved, "AG 2");
  assert.deepEqual([go.step?.words, go.step?.label, go.step?.strong, go.waits], ["Geç", "Antigravity'yi AG 2 hesabına geçir", true, false]);
  assert.doesNotMatch(column(saved), /hesap menüsünden çıkış yap/);
  assert.equal(lineOf(onMac({ saved: ["g1"] }), "AG 2").step?.words, "Girişi kaydet");
  const done = column(onMac({ accountId: "g2", saved: ["g1", "g2"], result: { kind: "switched", accountId: "g2", agyRunning: 1, at: NOW - 1000 } }));
  assert.match(done, /data-slot="antigravity-result"[^>]*>AG 2 hesabına geçildi · açık 1 agy eski hesapta, yeniden başlat/);
  const failed = column(onMac({ saved: ["g1", "g2"], result: { kind: "failed", accountId: "g2", reason: "still-running", at: NOW - 1000 } }));
  assert.match(failed, /Antigravity kapanmadı/);
});
