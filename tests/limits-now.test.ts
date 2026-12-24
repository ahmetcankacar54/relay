import test from "node:test";
import assert from "node:assert/strict";
import { act, createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { boardOrder, limitStanding } from "../src/lib/limit-standing";
import { ProviderBoard } from "../src/pages/overview/ProviderBoard";
import { RelayContext, type Relay } from "../src/data/relay-context";
import { I18nContext } from "../src/data/i18n";
import { columnOf, drawnInUse, drawnLines } from "./account-lines";
import { fakeDom, find, readableText, textOf, type Fake } from "./fake-dom";
import { i18nValue } from "./i18n";
import { DEFAULT_SETTINGS, type Account, type AccountUsage, type Snapshot } from "../shared/types";

const HOUR = 3_600_000;
const NOW = Date.UTC(2026, 10, 13, 23, 30);
const at = (h: number) => new Date(NOW + h * HOUR).toISOString();
const account = (id: string, extra: Partial<Account> = {}): Account => ({
  id,
  name: id,
  kind: "personal",
  group: "default",
  color: "#888",
  createdAt: "2026-11-01T00:00:00.000Z",
  ...extra,
});
const ready = (id: string, five: number, week: number, weekIn: number, extra: Partial<AccountUsage> = {}): AccountUsage => ({
  accountId: id,
  status: "ready",
  stale: false,
  fiveHour: { usedPercent: five, resetsAt: at(2) },
  sevenDay: { usedPercent: week, resetsAt: at(weekIn) },
  ...extra,
});

test("the board puts an expiring week first, open ones by their week's end, full ones after, unread last", () => {
  const usage: Record<string, AccountUsage> = {
    alto: ready("alto", 81, 27, 124),
    vertex: ready("vertex", 18, 80, 29.5),
    nova: ready("nova", 0, 0, 165),
    full: ready("full", 100, 50, 60),
  };
  const order = boardOrder([account("nova"), account("alto"), account("none"), account("full"), account("vertex")], usage, NOW);
  assert.deepEqual(order.map((a) => a.id), ["vertex", "alto", "nova", "full", "none"]);
  assert.deepEqual(limitStanding(usage.vertex, NOW), { kind: "expiring", endsAt: at(29.5), left: 20 });
  assert.deepEqual(limitStanding(usage.full, NOW), { kind: "full", opensAt: at(2) });
  assert.deepEqual(limitStanding(undefined, NOW), { kind: "unread" });
});

test("the Overview says per provider who is in use, large, and lists the others: the next one, then what needs a step", () => {
  const link = { accountUuid: "00000000-0000-4000-8000-000000000001", orgId: "00000000-0000-4000-8000-000000000002", savedAt: at(0) };
  const signedIn = { auth: { loggedIn: true, email: "x@example.com", checkedAt: at(0) }, desktop: link };
  const accounts = [
    account("full", { name: "Full", ...signedIn }),
    account("loose", { name: "Loose", auth: signedIn.auth }),
    account("alto", { name: "Alto", ...signedIn }),
    account("nova", { name: "Nova", ...signedIn }),
    account("vertex", { name: "Vertex", ...signedIn }),
    account("codex", { name: "Codex", provider: "codex", auth: { loggedIn: true, checkedAt: at(0), subscription: "plus" } }),
  ];
  const read = { checkedAt: at(0) };
  const usage: Record<string, AccountUsage> = {
    alto: ready("alto", 81, 27, 124, read),
    nova: ready("nova", 5, 10, 124, read),
    vertex: ready("vertex", 18, 80, 29.5, {
      ...read,
      modelWindows: [{ key: "seven_day_fable", label: "Fable", model: "fable", usedPercent: 100, resetsAt: at(29.5) }],
    }),
    codex: ready("codex", 27, 20, 140, read),
    full: ready("full", 100, 50, 60, read),
    loose: ready("loose", 1, 2, 100, read),
  };
  const relay = {
    api: {},
    accounts,
    active: accounts[4],
    suggestion: accounts[3],
    settings: DEFAULT_SETTINGS,
    usageBusy: new Set<string>(),
    desktop: { available: true, running: true, organizations: [], activeProfileId: "vertex" },
    data: { settings: DEFAULT_SETTINGS, accounts, usage, authFlows: [] } as unknown as Snapshot,
  } as unknown as Relay;
  const html = renderToStaticMarkup(
    createElement(
      I18nContext.Provider,
      { value: i18nValue("tr") },
      createElement(RelayContext.Provider, { value: relay }, createElement(ProviderBoard, { now: NOW })),
    ),
  );
  // The account in use: the limit that counts large, by its full name and with its reset, then the
  // other one, then a model's own once it is nearly used up.
  const use = drawnInUse(html)!;
  assert.deepEqual([use.name, use.figure, use.figureTone, use.meter], ["Vertex", "%80kullanıldı", "warn", "Hafta %80"]);
  assert.deepEqual(use.lines, [["Haftalık limit", "1 gün 5 sa sonra yenilenir"], ["5 saat", "%18"], ["Fable", "Dolu"]]);
  // The others: the suggested one first, then the one without a sign-in, then the rest in their own order.
  const others = drawnLines(columnOf(html));
  assert.deepEqual(others.map((l) => [l.name, l.step?.words, l.waits]), [
    ["Nova", "Geç", false],
    ["Loose", "Girişi kaydet", false],
    ["Full", "Geç", true],
    ["Alto", "Geç", true],
  ]);
  assert.deepEqual([others[0].step?.strong, others[3].figure, others[3].figureTone], [true, "%81", "warn"]);
  // A full one says when it opens where its share would be.
  assert.match(others[2].figure, /açılır$/);
  // Codex is a column of its own; with one account there is nothing under the one in use.
  const codex = drawnInUse(html, "codex")!;
  assert.deepEqual([codex.name, codex.figure, codex.figureTone, codex.lines], ["Codex", "%27kullanıldı", undefined, [["5 saatlik limit", "2 sa sonra yenilenir"], ["Hafta", "%20"]]]);
  assert.deepEqual(drawnLines(columnOf(html, "codex")), []);
});

test("the Overview lists at most five other accounts of a provider, and says how many more there are", () => {
  const many = (count: number) => {
    const accounts = Array.from({ length: count + 1 }, (_, i) => account(`a${i}`, { name: `A${i}` }));
    const relay = { accounts, active: accounts[0], settings: DEFAULT_SETTINGS, usageBusy: new Set<string>(), desktop: { running: true }, data: { accounts, usage: {}, authFlows: [] } } as unknown as Relay;
    const html = renderToStaticMarkup(createElement(I18nContext.Provider, { value: i18nValue("tr") }, createElement(RelayContext.Provider, { value: relay }, createElement(ProviderBoard, { now: NOW }))));
    return [drawnLines(html).length, /<a href="#\/hesaplar"[^>]*>([^<]*)<\/a>/.exec(html)?.[1]];
  };
  assert.deepEqual(many(5), [5, undefined]);
  // One more fits in the line that would say so.
  assert.deepEqual(many(6), [6, undefined]);
  assert.deepEqual(many(9), [5, "4 hesap daha"]);
});

test("the large figure is drawn the same after a change of language, and its parts have a key each", async () => {
  const accounts = [account("a0", { name: "A0" })];
  const relay = { accounts, active: accounts[0], settings: DEFAULT_SETTINGS, usageBusy: new Set<string>(), desktop: { running: true }, data: { accounts, usage: { a0: ready("a0", 45, 10, 100, { checkedAt: at(0) }) }, authFlows: [] } } as unknown as Relay;
  const dom = fakeDom();
  dom.install();
  readableText();
  const said: string[] = [];
  const error = console.error;
  console.error = (...words: unknown[]) => void said.push(String(words[0]));
  try {
    const { createRoot } = await import("react-dom/client");
    const root = createRoot(dom.container as unknown as Element);
    const figure = async (language: "de" | "tr") => {
      await act(async () => root.render(createElement(I18nContext.Provider, { value: i18nValue(language) }, createElement(RelayContext.Provider, { value: relay }, createElement(ProviderBoard, { now: NOW })))));
      const found = find(dom.container as unknown as Fake, (n) => (n as { attributes?: Map<string, string> }).attributes?.get?.("data-slot") === "hero-figure")!;
      return textOf(found.childNodes[0]);
    };
    // German has a space before its sign; Turkish puts the sign first, and no space is left over.
    assert.equal(await figure("de"), "45 %");
    assert.equal(await figure("tr"), "%45");
    assert.equal(await figure("de"), "45 %");
    assert.equal(await figure("tr"), "%45");
    assert.deepEqual(said.filter((words) => /key/.test(words)), []);
    await act(async () => root.unmount());
  } finally {
    console.error = error;
    dom.uninstall();
  }
});
