import test from "node:test";
import type { TerminalStatus } from "../shared/terminal-identity";
import assert from "node:assert/strict";
import { act, createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { Accounts, AccountsEmpty } from "../src/pages/Accounts";
import { AccountDetail, accountFromHash, accountHash } from "../src/pages/accounts/AccountDetail";
import { AccountDetailBody, historyLine } from "../src/pages/accounts/account-detail/Body";
import { AddAccountSteps } from "../src/pages/accounts/AddAccountDialog";
import { AccountsTable } from "../src/pages/accounts/AccountsTable";
import { rowActions } from "../src/features/AccountActions";
import { AccountDetails, hasLimits } from "../src/features/AccountDetails";
import { RemoveAccountBody, removedNotice } from "../src/pages/accounts/RemoveAccountDialog";
import { accountPlan, filterAccounts, groupName, planLabel } from "../src/pages/accounts/accountLabels";
import { RelayContext, type Relay } from "../src/data/relay-context";
import { I18nContext } from "../src/data/i18n";
import { drawnGroups, drawnLines, lineOf } from "./account-lines";
import { i18nValue, testT } from "./i18n";
import { fakeDom } from "./fake-dom";
import { DEFAULT_SETTINGS, type Account, type AccountUsage, type AuthFlow, type ExtensionStatus, type Snapshot, type UsageIssue } from "../shared/types";

const NOW = Date.parse("2026-10-14T10:00:00Z");
const iso = (ms: number) => new Date(ms).toISOString();
const desktop = { accountUuid: "00000000-0000-4000-8000-000000000001", orgId: "00000000-0000-4000-8000-000000000002", savedAt: iso(NOW), email: "a@example.com" };
const a: Account = {
  id: "a", name: "Kişisel · Max", kind: "personal", group: "personal", color: "olive", createdAt: iso(NOW),
  planning: { plan: "max5", capacityWeight: 5 }, desktop,
  auth: { loggedIn: true, email: "a@example.com", checkedAt: iso(NOW) },
};
const b: Account = {
  id: "b", name: "Studio", kind: "personal", group: "personal", color: "blue", createdAt: iso(NOW),
  planning: { plan: "pro", capacityWeight: 1 },
};
const w: Account = {
  id: "w", name: "Şirket", kind: "work", group: "work:Ekip", color: "plum", createdAt: iso(NOW),
  planning: { plan: "team", capacityWeight: 3 },
  auth: { loggedIn: true, email: "deniz.kaya@vertex.com", orgName: "Vertex", checkedAt: iso(NOW) },
};
const usage: Record<string, AccountUsage> = {
  a: { accountId: "a", status: "ready", stale: false, checkedAt: iso(NOW - 60_000), fiveHour: { usedPercent: 38 }, sevenDay: { usedPercent: 78 } },
  w: { accountId: "w", status: "error", issue: "expired", stale: true },
};
const accounts = [a, b, w];

function relayFor(extra: Partial<Relay> = {}): Relay {
  return {
    api: {
      desktopHistorySummary: () => new Promise(() => {}),
      extensionStatus: async () => undefined,
      checkExtension: async () => undefined,
      terminalStatus: async () => undefined,
      checkTerminal: async () => undefined,
    },
    preview: false, error: "", notice: "", accounts, active: a, settings: DEFAULT_SETTINGS, busy: "",
    usageBusy: new Set<string>(), desktopBusy: false, hasUnclaimedDesktop: false, targetOrg: "", historyRevision: 0,
    desktop: { available: true, running: true, organizations: [], busy: false, recoveryRequired: false, errorRevision: 0, activeProfileId: "a" },
    data: { settings: DEFAULT_SETTINGS, usage, accounts, authFlows: [] } as unknown as Snapshot,
    requestDesktop() {}, setSetupId() {}, cancelDesktopRequest() {}, setOrg() {}, setNotice() {},
    startCli: async () => {}, refreshUsage: async () => {}, action: async () => {},
    ...extra,
  } as unknown as Relay;
}
const wrap = (relay: Relay, child: ReturnType<typeof createElement>) =>
  renderToStaticMarkup(
    createElement(
      I18nContext.Provider,
      { value: i18nValue("tr") },
      createElement(RelayContext.Provider, { value: relay }, child),
    ),
  );

test("filterAccounts matches name, email, organization and group and applies the filter", () => {
  assert.deepEqual(filterAccounts(accounts, "vertex", "all", "tr").map((x) => x.id), [w.id]);
  assert.deepEqual(filterAccounts(accounts, "ekip", "all", "tr").map((x) => x.id), [w.id]);
  assert.deepEqual(filterAccounts(accounts, "", "work", "tr").map((x) => x.id), [w.id]);
  assert.deepEqual(filterAccounts(accounts, "", "personal", "tr").map((x) => x.id), [a.id, b.id]);
  assert.deepEqual(filterAccounts(accounts, "", "connected", "tr").map((x) => x.id), [a.id]);
  assert.deepEqual(filterAccounts(accounts, "", "all", "tr").map((x) => x.id), [a.id, b.id, w.id]);
});

test("planLabel and groupName describe an account", () => {
  assert.equal(planLabel({ ...a, planning: { plan: "max5", capacityWeight: 5 } }), "Max 5×");
  assert.equal(planLabel({ ...a, planning: undefined }), undefined);
  const t = testT("tr");
  assert.equal(groupName(a, t), "Kişisel");
  assert.equal(groupName(w, t), "Ekip");
  assert.equal(groupName({ ...w, group: "work:w" }, t), "Ayrı çalışma alanı");
});

/** A reading taken a minute ago, so the account reads as fresh against the clock the list uses. */
const readNow = (value: AccountUsage): AccountUsage => ({ ...value, checkedAt: new Date(Date.now() - 60_000).toISOString() });

test("the accounts page lists every account by name with the limit that counts, and says nothing twice", () => {
  const html = wrap(relayFor({ data: { settings: DEFAULT_SETTINGS, usage: { ...usage, a: readNow(usage.a) }, accounts, authFlows: [] } as unknown as Snapshot }), createElement(Accounts));
  assert.match(html, /<h1[^>]*>Hesaplar/);
  assert.match(html, /Hesap ekle/);
  assert.match(html, /<input[^>]*type="search"[^>]*aria-label="Hesap ara"/);
  // Whose accounts they are is said once, before them.
  assert.deepEqual(drawnGroups(html), [{ provider: "claude", name: "Claude", open: true, names: ["Kişisel · Max", "Studio", "Şirket"] }]);
  const [active, studio, work] = drawnLines(html);
  // One limit, the fuller of the two, as a bar and a figure.
  assert.deepEqual([active.state, active.meter, active.figure], ["Kullanımda", "Hafta %78", "%78"]);
  assert.equal(active.html.match(/role="meter"/g)?.length, 1);
  // An account that cannot be used says why, and its step says what to do.
  for (const line of [studio, work]) assert.deepEqual([line.words, line.step?.words, line.figure], ["Uygulama girişi yok", "Girişi kaydet", ""]);
  // Its plan, its other limit, its connections and its e-mail are in its details and on its page.
  assert.doesNotMatch(html, /Max 5×|%38|Bağlantılar|a@example\.com|deniz\.kaya@vertex\.com|data-slot="badge"/);
  assert.match(html, /aria-label="Studio işlemleri"/);
});

test("an account that needs something offers that one step, in a word or two, named in full for assistive technology", () => {
  const critical: Account = { ...a, id: "k", name: "Yenilenecek" };
  const table = (list: Account[], language: "tr" | "en" = "tr", relay: Partial<Relay> = {}) =>
    renderToStaticMarkup(
      createElement(
        I18nContext.Provider,
        { value: i18nValue(language) },
        createElement(
          RelayContext.Provider,
          {
            value: relayFor({
              data: {
                settings: DEFAULT_SETTINGS,
                usage: { ...usage, a: readNow(usage.a), k: { accountId: "k", status: "error", issue: "expired", stale: true } },
                accounts: list,
                authFlows: [],
              } as unknown as Snapshot,
              ...relay,
            }),
          },
          createElement(AccountsTable, { accounts: list, open() {}, link() {} }),
        ),
      ),
    );
  const html = table([a, critical, b]);
  // Nothing wrong: its state, and no button but the ⋯ menu's.
  assert.equal(lineOf(html, "Kişisel · Max").step, undefined);
  assert.equal(lineOf(html, "Kişisel · Max").state, "Kullanımda");
  // A sign-in to renew: why in red where the figure's time would be, and the step.
  const crit = lineOf(html, "Yenilenecek");
  assert.deepEqual([crit.words, crit.wordsTone, crit.figure], ["Giriş gerekli", "crit", ""]);
  assert.deepEqual(crit.step, {
    words: "Bağla",
    label: "Bağla: Limit okuma girişini yenile · Yenilenecek",
    title: "Limit okuma girişini yenile",
    strong: false,
    disabled: false,
  });
  // No Claude app sign-in: said quietly, with the step that saves one.
  const off = lineOf(html, "Studio");
  assert.deepEqual([off.words, off.wordsTone, off.step?.words, off.step?.label], ["Uygulama girişi yok", undefined, "Girişi kaydet", "Girişi kaydet: Claude uygulaması girişini kaydet · Studio"]);
  // Both are asked for, so both show without the pointer.
  for (const line of [crit, off]) assert.equal(line.waits, false);
  // The step takes the menu item's disabled state.
  assert.equal(lineOf(table([critical], "tr", { busy: "x" }), "Yenilenecek").step?.disabled, true);
  // The words follow the language.
  const en = lineOf(table([critical], "en"), "Yenilenecek");
  assert.deepEqual([en.words, en.step?.words, en.step?.label], ["Sign-in needed", "Connect", "Connect: Renew usage sign-in · Yenilenecek"]);
});

/** An account's usage, as the relay's snapshot reports it. */
const usageOf = (id: string, issue?: UsageIssue, extra: Partial<AccountUsage> = {}): AccountUsage =>
  ({ accountId: id, status: issue ? "error" : "ready", stale: !!issue, issue, ...extra }) as AccountUsage;
const relayWithUsage = (id: string, value: AccountUsage | undefined, extra: Partial<Relay> = {}) =>
  relayFor({
    data: { settings: DEFAULT_SETTINGS, usage: { [id]: value }, accounts, authFlows: [] } as unknown as Snapshot,
    ...extra,
  });

test("the menu offers a prompting renewal only while the Keychain or the connection needs it", () => {
  const en = testT("en");
  const keys = (relay: Relay) => rowActions(a, relay, en, "en").map((x) => x.key);
  const renew = (relay: Relay, language: "tr" | "en" = "tr") =>
    rowActions(a, relay, testT(language), language).find((x) => x.key === "renew");
  for (const value of [undefined, usageOf("a"), usageOf("a", "expired"), usageOf("a", "scope"), usageOf("a", "rate-limited"), usageOf("a", "unavailable")])
    assert.ok(!keys(relayWithUsage("a", value)).includes("renew"), String(value?.issue));
  // Offered for a locked Keychain, with its own wording.
  const keychain = renew(relayWithUsage("a", usageOf("a", "keychain-locked")));
  assert.equal(keychain?.label, "Anahtarlık erişimine izin ver");
  assert.equal(renew(relayWithUsage("a", usageOf("a", "keychain-locked")), "en")?.label, "Allow Keychain access");
  // Offered for a connection to renew, however it is reported.
  for (const value of [usageOf("a", "renewal-required"), usageOf("a", undefined, { connectionRenewalRequired: true })]) {
    assert.equal(renew(relayWithUsage("a", value))?.label, "Yenilemeye izin ver");
    assert.equal(renew(relayWithUsage("a", value), "en")?.label, "Allow renewal");
  }
  // It sits with the sign-in items, before Refresh limits.
  assert.deepEqual(keys(relayWithUsage("a", usageOf("a", "renewal-required"))), [
    "open", "cli", "renew", "desktop-reconnect", "refresh", "remove",
  ]);
  // It asks the Keychain, where Refresh limits does not: the prompt is the fix.
  const calls: unknown[][] = [];
  const relay = relayWithUsage("a", usageOf("a", "keychain-locked"), {
    refreshUsage: async (...args: unknown[]) => void calls.push(args),
  } as Partial<Relay>);
  const items = rowActions(a, relay, testT("tr"), "tr");
  items.find((x) => x.key === "renew")!.run();
  items.find((x) => x.key === "refresh")!.run();
  assert.deepEqual(calls, [[a, true], [a]]);
  // It is disabled exactly when Refresh limits is.
  for (const usageBusy of [new Set<string>(), new Set(["a"])]) {
    const busy = rowActions(a, relayWithUsage("a", usageOf("a", "keychain-locked"), { usageBusy }), testT("tr"), "tr");
    assert.equal(busy.find((x) => x.key === "renew")?.disabled, usageBusy.has("a"));
    assert.equal(busy.find((x) => x.key === "renew")?.disabled, busy.find((x) => x.key === "refresh")?.disabled);
  }
});

test("a locked Keychain or a connection to renew is offered on the line, by account name", () => {
  const row = (value: AccountUsage, language: "tr" | "en" = "tr") =>
    drawnLines(
      renderToStaticMarkup(
        createElement(
          I18nContext.Provider,
          { value: i18nValue(language) },
          createElement(
            RelayContext.Provider,
            { value: relayWithUsage("a", value) },
            createElement(AccountsTable, { accounts: [a], open() {}, link() {} }),
          ),
        ),
      ),
    )[0];
  const keychain = row(usageOf("a", "keychain-locked"));
  assert.deepEqual([keychain.words, keychain.wordsTone], ["Anahtarlık izni", "warn"]);
  assert.deepEqual([keychain.step?.words, keychain.step?.label], ["Yenile", "Yenile: Anahtarlık erişimine izin ver · Kişisel · Max"]);
  const renewing = row(usageOf("a", "renewal-required"));
  assert.deepEqual([renewing.words, renewing.step?.words, renewing.step?.label], ["Yenilenmeli", "Yenile", "Yenilemeye izin ver · Kişisel · Max"]);
  const flagged = row(usageOf("a", undefined, { connectionRenewalRequired: true }), "en");
  assert.deepEqual([flagged.step?.words, flagged.step?.label], ["Renew", "Allow renewal · Kişisel · Max"]);
  // It is in use and has a step: both are said.
  assert.match(keychain.html, />Kullanımda</);
});

/** The drawn tree, read from the fake DOM. */
interface FakeNode {
  tagName: string;
  attributes: Map<string, string>;
  childNodes: FakeNode[];
}
const drawn = (node: FakeNode, found: FakeNode[] = []): FakeNode[] => {
  found.push(node);
  for (const child of node.childNodes) drawn(child, found);
  return found;
};

test("the inline fix button runs its action and does not also open the sheet", async () => {
  const critical: Account = { ...a, id: "k", name: "Yenilenecek" };
  const started: string[] = [];
  const opened: string[] = [];
  const relay = relayWithUsage("k", usageOf("k", "expired"), {
    accounts: [critical],
    startCli: async (account: Account) => (started.push(account.id), "ran" as const),
  } as Partial<Relay>);
  const dom = fakeDom();
  dom.install();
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
            { value: relay },
            createElement(AccountsTable, { accounts: [critical], open: (id) => void opened.push(id), link() {} }),
          ),
        ),
      ),
    );
    const all = drawn(dom.container as unknown as FakeNode);
    const fix = all.find((n) => n.tagName === "button" && n.attributes.get("data-size") === "xs");
    assert.ok(fix, "the inline fix button is drawn");
    assert.equal(fix.attributes.get("aria-label"), "Bağla: Limit okuma girişini yenile · Yenilenecek");
    await act(async () => dom.dispatch(fix, "click", { detail: 1 }));
    assert.deepEqual(started, ["k"], "it runs the row action");
    assert.deepEqual(opened, [], "and the click stops at the button");
    // The same click on the row itself opens the sheet, so the check above is not vacuous.
    const row = all.find((n) => n.attributes?.get("data-slot") === "list-row");
    assert.ok(row, "the row is drawn");
    await act(async () => dom.dispatch(row, "click", { detail: 1 }));
    assert.deepEqual(opened, ["k"]);
    assert.deepEqual(started, ["k"]);
    await act(async () => root.unmount());
  } finally {
    dom.uninstall();
  }
});

test("while a search shows every match, the section headers are labels and leave the saved closed set alone", async () => {
  const stored: Record<string, string> = { "relay.accounts.collapsed": JSON.stringify(["provider:claude"]) };
  const writes: string[] = [];
  const dom = fakeDom({
    localStorage: () => ({ getItem: (key: string) => stored[key] ?? null, setItem: (key: string) => void writes.push(key) }),
  });
  dom.install();
  Object.assign(globalThis.window, { location: { hash: "" } });
  Object.assign(globalThis.document, { querySelector: () => null });
  try {
    const { createRoot } = await import("react-dom/client");
    const root = createRoot(dom.container as unknown as Element);
    await act(async () =>
      root.render(
        createElement(
          I18nContext.Provider,
          { value: i18nValue("tr") },
          createElement(RelayContext.Provider, { value: relayFor() }, createElement(Accounts)),
        ),
      ),
    );
    const headers = () => drawn(dom.container as unknown as FakeNode).filter((n) => n.attributes?.get("data-slot") === "list-group");
    const rows = () => drawn(dom.container as unknown as FakeNode).filter((n) => n.attributes?.get("data-slot") === "list-row");
    // Closed and not searching: the provider's name is a button and its accounts are not drawn.
    assert.equal(headers()[0]?.tagName, "button");
    assert.equal(rows().length, 0);
    const input = drawn(dom.container as unknown as FakeNode).find((n) => n.tagName === "input" && n.attributes.get("aria-label") === "Hesap ara");
    assert.ok(input, "the search field is drawn");
    await act(async () => {
      // React reads a text field's `type` property, which the fake keeps only as an attribute.
      Object.assign(input, { type: input.attributes.get("type") ?? "text", value: "Stu" });
      dom.dispatch(input, "input");
    });
    // The match shows, its closed section opened for it, and no header is a button that could close it.
    assert.equal(rows().length, 1);
    assert.ok(headers().length > 0);
    for (const header of headers()) assert.equal(header.tagName, "div");
    for (const header of headers()) await act(async () => dom.dispatch(header, "click", { detail: 1 }));
    assert.deepEqual(writes, []);
    await act(async () => root.unmount());
  } finally {
    dom.uninstall();
  }
});

test("accountPlan names a Claude account's tier, else its subscription, else nothing", () => {
  const plan = (account: Account) => {
    const found = accountPlan(account);
    return found && { label: found.label, source: found.source };
  };
  // The plan picked for planning wins over the subscription word.
  assert.deepEqual(plan({ ...a, auth: { ...a.auth!, subscription: "team" } }), { label: "Max 5×", source: "chosen" });
  // The tier read from the sign-in is detected.
  assert.deepEqual(plan({ ...a, auth: { ...a.auth!, plan: "max5" } }), { label: "Max 5×", source: "detected" });
  // Without one, the subscription the usage sign-in reported.
  const unplanned = (subscription?: string): Account => ({ ...a, planning: undefined, auth: { ...a.auth!, subscription } });
  assert.deepEqual(plan(unplanned("max")), { label: "Max", source: "detected" });
  assert.deepEqual(plan(unplanned("pro")), { label: "Pro", source: "detected" });
  assert.deepEqual(plan(unplanned("team")), { label: "Team", source: "detected" });
  assert.deepEqual(plan(unplanned("enterprise")), { label: "Enterprise", source: "detected" });
  assert.deepEqual(plan(unplanned("custom")), { label: "Custom", source: "detected" });
  // An "unknown" plan is not a plan.
  assert.deepEqual(plan({ ...unplanned("max"), planning: { plan: "unknown", capacityWeight: 1 } }), { label: "Max", source: "detected" });
  // Neither known.
  assert.equal(accountPlan(unplanned(undefined)), undefined);
  assert.equal(accountPlan(unplanned("unknown")), undefined);
  assert.equal(accountPlan({ ...a, planning: undefined, auth: undefined }), undefined);
});

test("an account's details say its plan, else its subscription, else its provider, with its work group and every limit", () => {
  const read = readNow({ ...usage.a, modelWindows: [{ key: "seven_day_fable", label: "Fable", model: "fable", usedPercent: 100 }] } as AccountUsage);
  const details = (account: Account, language: "tr" | "en" = "tr", value: AccountUsage | undefined = read) =>
    renderToStaticMarkup(
      createElement(I18nContext.Provider, { value: i18nValue(language) }, createElement(AccountDetails, { account, usage: value, now: Date.now() })),
    );
  const head = (html: string) => [...html.matchAll(/<p class="[^"]*justify-between[^"]*"><span[^>]*>([^<]*)<\/span><span[^>]*>([^<]*)<\/span>/g)].flatMap((m) => m.slice(1));
  assert.deepEqual(head(details(a)), ["Max 5×", "Kişisel"]);
  assert.deepEqual(head(details({ ...w, planning: undefined, auth: { ...w.auth!, subscription: "team" } })), ["Team", "Ekip"]);
  assert.deepEqual(head(details({ ...b, planning: undefined })), ["Claude", "Kişisel"]);
  // Its sign-in, which tells two accounts with like names apart: blurred in Private mode.
  assert.match(details(a), /data-private="hidden"[^>]*>[\s\S]*?>a@example\.com</);
  assert.match(details(w), /deniz\.kaya@vertex\.com · Vertex/);
  // Every limit by name, a model's own too, the used-up one in red.
  const limits = (html: string) => [...html.matchAll(/data-slot="limit-detail"[^>]*><span[^>]*>([^<]*)<\/span><span[^>]*>[^<]*<\/span><span class="([^"]*)">([^<]*)<\/span>/g)].map((m) => [m[1], m[3], /text-crit/.test(m[2])]);
  assert.deepEqual(limits(details(a)), [["5 saat", "%38", false], ["Hafta", "%78", false], ["Fable · haftalık", "Dolu", true]]);
  assert.deepEqual(limits(details(a, "en")).map((l) => l.slice(0, 2)), [["5 hours", "38%"], ["Week", "78%"], ["Fable · weekly", "Full"]]);
  // Without a reading there is nothing to open: no line has details then.
  assert.equal(hasLimits(undefined), false);
  assert.equal(hasLimits({ accountId: "a", status: "error", stale: true, issue: "expired" }), false);
  assert.equal(hasLimits(read), true);
});

test("the accounts page shows the empty state", () => {
  const html = wrap(relayFor({ accounts: [], active: undefined }), createElement(Accounts));
  assert.match(html, /<h3[^>]*>Henüz hesap yok<\/h3>/);
  assert.match(html, /Önce Claude uygulamasında açık hesabı ekle\./);
  assert.match(html, /data-scene="welcome"/);
});

test("an account page lives at #/hesaplar/<id>", () => {
  assert.equal(accountHash("a b"), "#/hesaplar/a%20b");
  assert.equal(accountFromHash("#/hesaplar/a%20b"), "a b");
  assert.equal(accountFromHash("#/hesaplar"), undefined);
  assert.equal(accountFromHash("#/hesaplar?ekle"), undefined);
  assert.equal(accountFromHash("#/genel"), undefined);
  // A malformed escape is no account, not a thrown URIError.
  assert.equal(accountFromHash("#/hesaplar/%E0%A4%A"), undefined);
  assert.equal(accountFromHash("#/hesaplar/%"), undefined);
});

test("each connection keeps its refresh button left of its action, in shared columns, with a plain check", () => {
  const html = wrap(relayFor(), createElement(AccountDetailBody, { account: a, now: NOW }));
  // One grid for the list; each row is a subgrid of it, so the columns line up across rows.
  assert.match(html, /data-slot="connection-list" class="grid grid-cols-\[auto_minmax\(0,1fr\)_auto_auto\]/);
  const rows = html.split('data-slot="connection"').slice(1);
  assert.ok(rows.length >= 2);
  for (const row of rows) {
    assert.match(row, /grid-cols-subgrid/);
    assert.ok(row.indexOf('data-slot="connection-refresh"') < row.indexOf('data-slot="connection-action"'));
  }
  // The usage sign-in row: the refresh button, then Renew.
  const usage = rows.find((r) => r.includes("Limit okuma girişi")) ?? "";
  assert.match(usage, /data-slot="connection-refresh"[^>]*><button[^>]*aria-label="Limit okuma girişini doğrula"[\s\S]*data-slot="connection-action"[^>]*><button[^>]*>Yenile<\/button>/);
  // The leading check has no ground of its own.
  const mark = /<span aria-hidden="true" class="([^"]*)"/.exec(rows[0])?.[1] ?? "";
  assert.match(mark, /size-5/);
  assert.doesNotMatch(mark, /bg-/);
});

test("the account page shows identity, usage, the connections and a closed history", () => {
  const html = wrap(relayFor(), createElement(AccountDetailBody, { account: a, now: NOW }));
  assert.match(html, /a@example.com/);
  // Three sections, each titled above its card; the plan is set on the Planning page, not here.
  assert.deepEqual([...html.matchAll(/<h2[^>]*>([^<]*)<\/h2>/g)].map((m) => m[1]), ["Limitler", "Bağlantılar", "Hesap"]);
  assert.doesNotMatch(html, /<h2[^>]*>Planlama<\/h2>/);
  assert.match(html, /<dt[^>]*>Planda<\/dt><dd[^>]*><a href="#\/planlama"[^>]*>Evet · Planlama ›<\/a>/);
  // The limits read as lines: name, percent and a meter.
  assert.match(html, /role="meter" aria-label="5 saat %38"/);
  assert.match(html, /role="meter" aria-label="Hafta %78"/);
  // The connections are always shown, each one line: its name (what it is for on hover), state and action.
  assert.match(html, /data-slot="connections"/);
  assert.match(html, /<span[^>]*title="Claude uygulamasını bu hesapla açar\.">Claude uygulaması<\/span>/);
  assert.match(html, />Yenile…<\/button>/);
  assert.match(html, /<span[^>]*title="Limitleri okur\.">Limit okuma girişi<\/span>/);
  assert.match(html, /aria-label="Limit okuma girişini doğrula"/);
  // Secondary buttons are outline.
  assert.match(html, /<button[^>]*data-variant="outline"[^>]*>Yenile…<\/button>/);
  assert.match(html, /<h2[^>]*>Bağlantılar<\/h2><div[^>]*><span[^>]*>2 \/ 2 hazır<\/span>/);
  // History is a disclosure that starts closed, saying whether it is shared.
  assert.equal(disclosureState(html, "Code geçmişi"), "false");
  assert.match(html, /data-slot="disclosure-summary"[^>]*>paylaşılmıyor</);
  // There is no status strip: the header says it.
  assert.doesNotMatch(html, /data-slot="account-status"/);
  assert.doesNotMatch(html, /Desktop girişi|tarayıcı girişi|Tarayıcı girişi/);
});

// A second account with its Claude app sign-in saved, so it can be switched to; `a` stays the active one.
const c: Account = { ...a, id: "c", name: "Üçüncü" };
const relayOf = (extra: Partial<Relay> = {}, usageFor: Record<string, AccountUsage> = {}, authFlows: unknown[] = []) =>
  relayFor({
    data: { settings: DEFAULT_SETTINGS, usage: { ...usage, ...usageFor }, accounts: [...accounts, c], authFlows } as unknown as Snapshot,
    accounts: [...accounts, c],
    ...extra,
  });
const sheetFor = (account: Account, extra: Partial<Relay> = {}, usageFor: Record<string, AccountUsage> = {}, authFlows: unknown[] = []) =>
  wrap(relayOf(extra, usageFor, authFlows), createElement(AccountDetailBody, { account, now: NOW }));
/** The page header: the name, the health pill and the actions. */
const headerOf = (account: Account, extra: Partial<Relay> = {}, usageFor: Record<string, AccountUsage> = {}, authFlows: unknown[] = []) => {
  const html = wrap(
    relayOf(extra, usageFor, authFlows),
    createElement(AccountDetail, { account, back() {} }),
  );
  return html.slice(html.indexOf("<header"), html.indexOf("</header>"));
};
/** The page header's primary actions: buttons other than Back and the ⋯ menu. */
const primaryButtons = (header: string) =>
  (header.match(/<button[^>]*>(?:(?!<\/button>).)*<\/button>/g) ?? []).filter(
    (b) => !/aria-haspopup="menu"/.test(b) && !/>Hesaplar<\/button>$/.test(b),
  );
const disclosureState = (html: string, title: string) =>
  new RegExp(`<button[^>]*aria-expanded="(true|false)"[^>]*><span[^>]*>${title}</span>`).exec(html)?.[1];
const expiredC: Record<string, AccountUsage> = { c: { accountId: "c", status: "error", issue: "expired", stale: true } };

/** A status label's tone, title and words. */
const statusOf = (html: string) =>
  /data-slot="status-label" data-tone="(\w+)" title="([^"]*)"[^>]*><span[^>]*><\/span><span[^>]*>([^<]*)<\/span>/.exec(html)?.slice(1);

test("the page header shows the status and one primary action, with the rest in its menu", () => {
  // A fix wins: the fix's row-action label. The page header has room, so it says the reason itself
  // (the list says the few words, the reason as their title), in the same tone.
  const crit = headerOf(c, {}, expiredC);
  assert.deepEqual(statusOf(crit), ["crit", "Limit okuma girişi gerekli", "Limit okuma girişi gerekli"]);
  assert.equal(primaryButtons(crit).length, 1);
  assert.match(primaryButtons(crit)[0], />Limit okuma girişini yenile<\/button>$/);
  assert.match(crit, /aria-label="Üçüncü işlemleri"/);
  assert.match(crit, />Hesaplar<\/button>/);
  // The header shows the account's dot, not a letter avatar, and one chip with the provider and plan.
  assert.match(crit, /<span aria-hidden="true" class="[^"]*rounded-full[^"]*bg-account-olive/);
  assert.match(crit, /data-slot="badge"[^>]*data-provider="claude"[^>]*>.*Claude<span[^>]*>· Max 5×<\/span><\/span>/);
  // No Proxy button in the header.
  assert.doesNotMatch(crit, />Proxy</);
  const unlinked = headerOf(b);
  assert.deepEqual(statusOf(unlinked), ["off", "Claude uygulaması girişi yok", "Claude uygulaması girişi yok"]);
  assert.match(primaryButtons(unlinked)[0], />Claude uygulaması girişini kaydet<\/button>$/);
  // No fix and not the active account: switch.
  const ready = headerOf(c, {}, { c: readNow({ ...usage.a, accountId: "c" }) });
  assert.deepEqual(statusOf(ready), ["ok", "Hazır", "Hazır"]);
  assert.equal(primaryButtons(ready).length, 1);
  assert.match(primaryButtons(ready)[0], />Geç<\/button>$/);
  // A pending approval has no fix either, so it offers the switch.
  const waiting = headerOf(c, {}, {}, [{ accountId: "c", status: "waiting" }]);
  assert.match(waiting, /Tarayıcıda onayla/);
  assert.match(primaryButtons(waiting)[0], />Geç<\/button>$/);
  // No fix and the account in use: nothing to do.
  const active = headerOf(a, {}, { a: readNow(usage.a) });
  assert.deepEqual(statusOf(active), ["ok", "Kullanımda", "Kullanımda"]);
  assert.equal(primaryButtons(active).length, 0);
  // The list says the same in fewer words.
  const listed = lineOf(wrap(relayOf({}, expiredC), createElement(AccountsTable, { accounts: [c], open() {}, link() {} })), "Üçüncü");
  assert.deepEqual([listed.words, listed.wordsTone], ["Giriş gerekli", "crit"]);
});

test("a problem is said by the header's status; the usage row agrees with it, and there is no strip", () => {
  const header = (usageFor: Record<string, AccountUsage>) => statusOf(headerOf(c, {}, usageFor));
  const keychain = sheetFor(c, {}, { c: usageOf("c", "keychain-locked") });
  assert.deepEqual(header({ c: usageOf("c", "keychain-locked") }), ["warn", "Anahtarlık izni gerekli", "Anahtarlık izni gerekli"]);
  const renewing = sheetFor(c, {}, { c: usageOf("c", "renewal-required") });
  assert.deepEqual(header({ c: usageOf("c", "renewal-required") })?.slice(1), ["Bağlantı yenilenmeli", "Bağlantı yenilenmeli"]);
  assert.deepEqual(header(expiredC)?.slice(1), ["Limit okuma girişi gerekli", "Limit okuma girişi gerekli"]);
  // The strip under the header is gone: the header says it once.
  for (const html of [keychain, renewing, sheetFor(c, {}, expiredC), sheetFor(b)]) assert.doesNotMatch(html, /data-slot="account-status"/);
  // The usage row says what the header says, not "Bağlı" under a green dot.
  const usageRow = (html: string) =>
    /Limit okuma girişi<\/span><span[^>]*><span[^>]*class="[^"]*(bg-\w+)[^"]*"[^>]*><\/span><span[^>]*>([^<]*)/.exec(html);
  assert.deepEqual(usageRow(renewing)?.slice(1), ["bg-warn", "Yenilenmeli"]);
  assert.doesNotMatch(renewing, />Bağlı</);
  assert.deepEqual(usageRow(keychain)?.slice(1), ["bg-warn", "Bağlı · Anahtarlık izni gerekli"]);
  assert.deepEqual(usageRow(sheetFor(c, {}, expiredC))?.slice(1), ["bg-crit", "Gerekli"]);
  // A connection reported only by the flag reads the same.
  assert.equal(usageRow(sheetFor(c, {}, { c: usageOf("c", undefined, { connectionRenewalRequired: true }) }))?.[2], "Yenilenmeli");
  const healthy = usageRow(sheetFor(c, {}, { c: usageOf("c") }));
  assert.deepEqual(healthy?.slice(1), ["bg-ok", "Bağlı"]);
});

test("this account's sign-in flow shows inside its usage row, and only there", () => {
  const failed = { id: "f", accountId: "a", status: "failed", error: "Sign-in failed badly" } as unknown as AuthFlow;
  const withFlow = sheetFor(a, { flow: failed, flowAccount: a });
  assert.match(withFlow, /Sign-in failed badly/);
  // The page frame does not draw it a second time.
  const page = wrap(relayOf({ flow: failed, flowAccount: a }), createElement(AccountDetail, { account: a, back() {} }));
  assert.equal(page.match(/Sign-in failed badly/g)?.length, 1);
  // Another account's flow is not drawn in this one.
  assert.doesNotMatch(sheetFor(a, { flow: { ...failed, accountId: "b" } as unknown as AuthFlow, flowAccount: b }), /Sign-in failed badly/);
});

test("the Claude app setup opens under its row for this account only", () => {
  const healthy = { c: { ...usage.a, accountId: "c" } };
  const setup = /aria-label="Claude uygulaması girişi"/;
  assert.doesNotMatch(sheetFor(c, {}, healthy), setup);
  assert.match(sheetFor(c, { setupId: "c" }, healthy), setup);
  assert.doesNotMatch(sheetFor(c, { setupId: "b" }, healthy), setup);
  const relay = relayFor({ setupId: "b" });
  const html = wrap(relay, createElement(AccountDetailBody, { account: b, now: NOW }));
  assert.match(html, setup);
  assert.match(html, /Bu hesaba geçmek için Claude uygulaması girişini bir kez kaydet\./);
  assert.match(html, />Girişi kaydet<\/button>/);
  assert.doesNotMatch(html, /Yerel Code geçmişi/);
});

test("sign-ins of two different accounts are said on the page and fixed from its header", () => {
  const mismatched: Account = { ...a, auth: { loggedIn: true, accountUuid: "other", checkedAt: iso(NOW) } };
  const html = wrap(relayFor(), createElement(AccountDetailBody, { account: mismatched, now: NOW }));
  assert.match(
    html,
    /Claude uygulaması girişi ile limit okuma girişi farklı hesaplara ait\. Limit okuma girişini bu profilin hesabıyla yenile\./,
  );
  const head = headerOf(mismatched);
  assert.deepEqual(statusOf(head), ["crit", "Limit okuma girişi gerekli", "Limit okuma girişi gerekli"]);
  assert.match(primaryButtons(head)[0], />Limit okuma girişi yap<\/button>$/);
});

test("an account whose sign-ins belong to different accounts asks for the usage sign-in in the list", () => {
  const mismatched: Account = { ...c, auth: { loggedIn: true, email: "c@example.com", accountUuid: "other", checkedAt: iso(NOW) } };
  const line = lineOf(
    wrap(
      relayFor({ accounts: [mismatched], data: { settings: DEFAULT_SETTINGS, usage: { c: readNow({ ...usage.a, accountId: "c" }) }, accounts: [mismatched], authFlows: [] } as unknown as Snapshot }),
      createElement(AccountsTable, { accounts: [mismatched], open() {}, link() {} }),
    ),
    "Üçüncü",
  );
  // Its last figures stay; the step says what they rest on has to change.
  assert.deepEqual([line.figure, line.step?.words, line.step?.label], ["%78", "Bağla", "Bağla: Limit okuma girişini yenile · Üçüncü"]);
});

test("row actions follow the Desktop link state and the switch lock", () => {
  const t = testT("tr");
  const labels = (acct: Account, relay: Relay) => rowActions(acct, relay, t, "tr").map((x) => x.label);
  const relay = relayFor();
  assert.deepEqual(labels(a, relay), [
    "Claude uygulamasını aç",
    "Limit okuma girişini yenile",
    "Claude uygulaması girişini yenile…",
    "Limitleri yenile",
    "Hesabı kaldır",
  ]);
  assert.deepEqual(labels(b, relay), [
    "Limit okuma girişi yap",
    "Claude uygulaması girişini kaydet",
    "Limitleri yenile",
    "Hesabı kaldır",
  ]);
  const unlinkedActive = { ...a, desktop: undefined };
  const labelsUnlinked = labels(unlinkedActive, relayFor({ active: unlinkedActive }));
  assert.ok(!labelsUnlinked.includes("Claude uygulamasını aç"));
  assert.ok(labelsUnlinked.includes("Claude uygulaması girişini kaydet"));
  const linked = { ...b, id: "c", desktop };
  assert.ok(labels(linked, relay).includes("Geç"));
  for (const extra of [
    { desktopBusy: true },
    { pendingDesktop: b },
    { desktop: { available: true, running: true, organizations: [], busy: false, recoveryRequired: true, errorRevision: 0, activeProfileId: "a" } },
  ] as Partial<Relay>[]) {
    const r = relayFor(extra);
    const open = rowActions(a, r, t, "tr").find((x) => x.label === "Claude uygulamasını aç");
    const sw = rowActions(linked, r, t, "tr").find((x) => x.label === "Geç");
    assert.equal(open?.disabled, true, JSON.stringify(Object.keys(extra)));
    assert.equal(sw?.disabled, true);
  }
  assert.equal(rowActions(a, relay, t, "tr").find((x) => x.label === "Claude uygulamasını aç")?.disabled, false);
});

test("the accounts empty state looks out when a filter hides every account", () => {
  const html = wrap(relayFor(), createElement(AccountsEmpty, { hasAccounts: true }));
  assert.match(html, /data-scene="lookout"/);
  assert.match(html, /Eşleşen hesap yok/);
  assert.doesNotMatch(html, /data-scene="welcome"/);
});

test("the accounts empty state's panda is playful, the greeting and the lookout alike", () => {
  const playful = (scene: string) =>
    new RegExp(`<span data-playful="true" class="inline-block shrink-0 overflow-hidden" style="width:72px;height:72px"><svg[^>]*data-scene="${scene}"`);
  assert.match(wrap(relayFor(), createElement(AccountsEmpty, { hasAccounts: false })), playful("welcome"));
  assert.match(wrap(relayFor(), createElement(AccountsEmpty, { hasAccounts: true })), playful("lookout"));
  // And on the page itself, with no accounts at all.
  assert.match(wrap(relayFor({ accounts: [], active: undefined }), createElement(Accounts)), playful("welcome"));
  // A page with accounts has no panda to click.
  assert.doesNotMatch(wrap(relayFor(), createElement(Accounts)), /data-playful/);
});

// The old Desktop / connection / CLI wording must not come back next to the two sign-in names.
const OLD_TR =
  /Desktop bağlantı|Desktop’a bağla|Desktop ve limit|kullanım bağlantı|CLI bağlantı|Limit bağlantısı|Desktop girişi|tarayıcı girişi|Desktop ilk kurulumu/i;
const OLD_EN =
  /Desktop connection|Connect Desktop|Link to Desktop|Desktop sign-in|browser sign-in|usage connection|limit connection|CLI connection|First Desktop setup/i;

test("no view mixes the old Desktop and connection wording with the two sign-in names", () => {
  const issues: UsageIssue[] = [
    "connect-cli",
    "credentials-missing",
    "renewal-required",
    "expired",
    "scope",
    "identity-mismatch",
  ];
  const render = (
    language: "tr" | "en",
    relay: Relay,
    child: ReturnType<typeof createElement>,
  ) =>
    renderToStaticMarkup(
      createElement(
        I18nContext.Provider,
        { value: i18nValue(language) },
        createElement(RelayContext.Provider, { value: relay }, child),
      ),
    );
  for (const [language, forbidden] of [
    ["tr", OLD_TR],
    ["en", OLD_EN],
  ] as const) {
    const views: [string, string][] = [
      ["accounts page", render(language, relayFor(), createElement(Accounts))],
      [
        "accounts page, unclaimed Desktop",
        render(
          language,
          relayFor({ hasUnclaimedDesktop: true }),
          createElement(Accounts),
        ),
      ],
      [
        "sheet, saved",
        render(
          language,
          relayFor(),
          createElement(AccountDetailBody, { account: a, now: NOW }),
        ),
      ],
      [
        "sheet, mismatch",
        render(
          language,
          relayFor(),
          createElement(AccountDetailBody, {
            account: {
              ...a,
              auth: {
                loggedIn: true,
                accountUuid: "other",
                checkedAt: iso(NOW),
              },
            },
            now: NOW,
          }),
        ),
      ],
      [
        "sheet, first sign-in open",
        render(
          language,
          relayFor({ setupId: "b" }),
          createElement(AccountDetailBody, { account: b, now: NOW }),
        ),
      ],
      [
        "sheet, sign-in pending",
        render(
          language,
          relayFor({ pendingDesktop: b }),
          createElement(AccountDetailBody, { account: b, now: NOW }),
        ),
      ],
      ...[1, 2, 3].map((step): [string, string] => [
        `add dialog, step ${step}`,
        render(
          language,
          relayFor(),
          createElement(AddAccountSteps, {
            close() {},
            initial: { step: step as 1 | 2 | 3, id: "b" },
          }),
        ),
      ]),
      ...issues.map((issue): [string, string] => [
        `sheet, usage issue ${issue}`,
        render(
          language,
          relayFor({
            data: {
              settings: DEFAULT_SETTINGS,
              usage: {
                b: { accountId: "b", status: "error", issue, stale: true },
              },
              accounts,
              authFlows: [],
            } as unknown as Snapshot,
          }),
          createElement(AccountDetailBody, {
            account: {
              ...b,
              auth: {
                loggedIn: true,
                email: "b@example.com",
                checkedAt: iso(NOW),
              },
            },
            now: NOW,
          }),
        ),
      ]),
    ];
    for (const [name, html] of views)
      assert.doesNotMatch(html, forbidden, `${language}: ${name}`);
  }
});

test("the connections count only what a switch needs; the extension and the terminal are optional", () => {
  const brave = { app: "brave", profile: "Default", name: "Kişisel", opened: true } as const;
  const extension = (over: Partial<ExtensionStatus> = {}): ExtensionStatus => ({
    setting: { mode: "restart" },
    instances: [brave],
    target: brave,
    saved: [{ accountUuid: desktop.accountUuid, savedAt: iso(NOW) }],
    ...over,
  });
  // The terminal is off here; the test after this one counts it.
  const mac = (extensionStatus?: ExtensionStatus, platform = "darwin", terminalStatus: TerminalStatus = { mode: "off", saved: [] }) =>
    wrap(
      relayFor({
        data: { settings: DEFAULT_SETTINGS, usage, accounts, authFlows: [], diagnostics: { platform } } as unknown as Snapshot,
      }),
      createElement(AccountDetailBody, { account: a, now: NOW, extensionStatus, terminalStatus }),
    );
  const count = (html: string) => /<h2[^>]*>Bağlantılar<\/h2><div[^>]*><span[^>]*>([^<]*)<\/span>/.exec(html)?.[1];
  // The Claude app sign-in and the usage sign-in: the same count with or without the optional rows.
  assert.equal(count(mac(extension())), "2 / 2 hazır");
  assert.equal(count(mac(extension({ saved: [] }))), "2 / 2 hazır");
  assert.equal(count(mac()), "2 / 2 hazır");
  assert.equal(count(mac(extension({ setting: { mode: "off" } }))), "2 / 2 hazır");
  assert.equal(count(mac(extension(), "win32")), "2 / 2 hazır");
  const saved = { mode: "follow", saved: [{ accountUuid: desktop.accountUuid, orgId: desktop.orgId, savedAt: iso(NOW), parked: true }] } as TerminalStatus;
  assert.equal(count(mac(extension(), "darwin", saved)), "2 / 2 hazır");
  // The optional rows say so, and keep their own steps behind a closed "how to connect" line.
  const missing = mac(extension(), "darwin", { mode: "follow", saved: [] });
  assert.equal(count(missing), "2 / 2 hazır");
  assert.equal(missing.match(/>isteğe bağlı</g)?.length, 2);
  const terminal = missing.slice(missing.lastIndexOf('data-slot="connection"'));
  assert.match(terminal, /title="Bu hesaba o da geçer\.">Terminal<\/span><span[^>]*>isteğe bağlı<\/span>/);
  assert.equal(disclosureState(terminal, "Nasıl bağlanır\\?"), "false");
  assert.doesNotMatch(terminal, /“Bağla”ya bas/);
  assert.match(terminal, /<button[^>]*data-variant="outline"[^>]*>.*Bağla<\/button>/);
  assert.doesNotMatch(mac(extension(), "win32"), />isteğe bağlı</);
});

test("the closed Code history row says whether, and with how many accounts, it is shared", () => {
  const t = testT("tr");
  const en = testT("en");
  assert.equal(historyLine(0, "same-group", t), "paylaşılmıyor");
  assert.equal(historyLine(2, "same-group", t), "aynı gruptaki 2 hesapla paylaşılıyor");
  assert.equal(historyLine(2, "all", t), "2 hesapla paylaşılıyor");
  assert.equal(historyLine(1, "same-group", en), "shared with 1 account in the same group");
  assert.equal(historyLine(0, "off", en), "not shared");
  // On the page: `c` is in `a`'s group with a saved Claude app sign-in, so the next merge brings its history.
  const summary = (html: string) => /data-slot="disclosure-summary"[^>]*>([^<]*)</.exec(html)?.[1];
  assert.equal(summary(sheetFor(a)), "aynı gruptaki 1 hesapla paylaşılıyor");
  assert.equal(summary(sheetFor(a, { settings: { ...DEFAULT_SETTINGS, desktopHistoryTransfer: "off" } })), "paylaşılmıyor");
});

/** A table of `a` (active), `c` and `b`, with `c` suggested unless said otherwise. */
const suggestedTable = (extra: Partial<Relay> = {}, usageFor: Record<string, AccountUsage> = {}, language: "tr" | "en" = "tr") =>
  renderToStaticMarkup(
    createElement(
      I18nContext.Provider,
      { value: i18nValue(language) },
      createElement(
        RelayContext.Provider,
        { value: relayOf({ suggestion: c, ...extra }, { a: readNow(usage.a), c: readNow({ ...usage.a, accountId: "c" }), ...usageFor }) },
        createElement(AccountsTable, { accounts: [a, c, b], open() {}, link() {} }),
      ),
    ),
  );
const rowsOf = drawnLines;

test("the suggested account's switch is the filled one; the next account's shows quietly and any other's waits for the pointer", () => {
  const [active, suggested, unlinked] = rowsOf(suggestedTable());
  assert.deepEqual([active, suggested, unlinked].map((l) => l.step?.words), [undefined, "Geç", "Girişi kaydet"]);
  assert.deepEqual([suggested.step?.strong, suggested.waits, suggested.step?.label], [true, false, "Üçüncü hesabına geç"]);
  // Not suggested yet, but the one automatic switching would choose: its switch shows, not filled.
  const next = rowsOf(suggestedTable({ suggestion: undefined }))[1];
  assert.deepEqual([next.step?.words, next.step?.strong, next.waits], ["Geç", false, false]);
  // Another account that could be switched to: nothing asks for it, so its button waits for the pointer or the focus.
  const fuller: Account = { ...c, id: "f", name: "Alto" };
  const relay = relayOf({}, { a: readNow(usage.a), c: readNow({ ...usage.a, accountId: "c", sevenDay: { usedPercent: 10 } }), f: readNow({ ...usage.a, accountId: "f" }) });
  const lines = rowsOf(wrap({ ...relay, accounts: [...relay.accounts, fuller] }, createElement(AccountsTable, { accounts: [a, c, fuller], open() {}, link() {} })));
  assert.deepEqual(lines.map((l) => [l.name, l.step?.words, l.waits]), [["Kişisel · Max", undefined, false], ["Üçüncü", "Geç", false], ["Alto", "Geç", true]]);
  // It takes the switch lock, and says why.
  const locked = rowsOf(suggestedTable({ desktopBusy: true }))[1].step;
  assert.deepEqual([locked?.disabled, locked?.title], [true, "Claude uygulamasında bir işlem sürüyor."]);
  const en = rowsOf(suggestedTable({}, {}, "en"))[1].step;
  assert.deepEqual([en?.words, en?.label], ["Switch", "Switch to Üçüncü"]);
});

test("an old reading is quieter, says how old it is, and offers to read again", () => {
  const checkedAt = new Date(Date.now() - 2 * 3_600_000 - 60_000).toISOString();
  const stale = { c: { accountId: "c", status: "ready", stale: true, checkedAt, fiveHour: { usedPercent: 20 } } as AccountUsage };
  const old = rowsOf(suggestedTable({ suggestion: undefined }, stale))[1];
  assert.deepEqual([old.figure, old.faded, old.words, old.wordsTone], ["%20", true, "2 sa önce okundu", undefined]);
  assert.deepEqual(old.step, { words: "Yenile", label: "Limitleri yenile · Üçüncü", title: "Limitleri yenile", strong: false, disabled: false });
  const en = rowsOf(suggestedTable({ suggestion: undefined }, stale, "en"))[1];
  assert.deepEqual([en.words, en.step?.words, en.step?.label], ["Read 2 h ago", "Refresh", "Refresh limits · Üçüncü"]);
  // A fresh reading has neither.
  const fresh = rowsOf(suggestedTable({ suggestion: undefined }))[1];
  assert.deepEqual([fresh.faded, fresh.step?.words], [false, "Geç"]);
  // It takes Refresh limits' busy state.
  assert.equal(rowsOf(suggestedTable({ suggestion: undefined, usageBusy: new Set(["c"]) }, stale))[1].step?.disabled, true);
});

test("a read that failed with no limits kept says so, quietly, and never as an old reading or an empty bar", () => {
  const failed = { c: { accountId: "c", status: "error", stale: true, issue: "unavailable" } as AccountUsage };
  const line = rowsOf(suggestedTable({ suggestion: undefined }, failed))[1];
  assert.deepEqual([line.figure, line.meter, line.words, line.wordsTone, line.step?.words], ["", undefined, "Okunamadı", undefined, "Yenile"]);
  assert.doesNotMatch(line.html, /bg-track/);
  assert.equal(rowsOf(suggestedTable({ suggestion: undefined }, failed, "en"))[1].words, "Could not be read");
  // Its page says it in full; with limits kept they are old there too.
  assert.deepEqual(statusOf(headerOf(c, {}, failed))?.slice(1), ["Limitler okunamadı", "Limitler okunamadı"]);
  const kept = { c: { ...failed.c, checkedAt: new Date(Date.now() - 7_200_000).toISOString(), fiveHour: { usedPercent: 5 } } as AccountUsage };
  assert.deepEqual(statusOf(headerOf(c, {}, kept))?.slice(1), ["Limit verisi eski", "Limit verisi eski"]);
});

test("the inline switch and refresh run the ⋯ menu's own actions, without opening the account", async () => {
  const checkedAt = new Date(Date.now() - 3_600_000).toISOString();
  const switched: [string, string][] = [];
  const refreshed: string[] = [];
  const opened: string[] = [];
  const relay = relayOf(
    {
      suggestion: c,
      requestDesktop: (account: Account, kind: string) => void switched.push([account.id, kind]),
      refreshUsage: async (account: Account) => void refreshed.push(account.id),
    } as Partial<Relay>,
    { c: { ...usage.a, accountId: "c" }, b: { accountId: "b", status: "ready", stale: true, checkedAt } as AccountUsage },
  );
  const dom = fakeDom();
  dom.install();
  try {
    const { createRoot } = await import("react-dom/client");
    const root = createRoot(dom.container as unknown as Element);
    const linkedB: Account = { ...b, desktop, auth: { loggedIn: true, email: "b@example.com", checkedAt } };
    await act(async () =>
      root.render(
        createElement(
          I18nContext.Provider,
          { value: i18nValue("tr") },
          createElement(
            RelayContext.Provider,
            { value: relay },
            createElement(AccountsTable, { accounts: [c, linkedB], open: (id) => void opened.push(id), link() {} }),
          ),
        ),
      ),
    );
    const buttons = drawn(dom.container as unknown as FakeNode).filter(
      (n) => n.tagName === "button" && n.attributes.get("data-size") === "xs",
    );
    const by = (label: string) => buttons.find((n) => n.attributes.get("aria-label") === label);
    const go = by("Üçüncü hesabına geç");
    const refresh = by("Limitleri yenile · Studio");
    assert.ok(go && refresh, "both inline buttons are drawn");
    await act(async () => dom.dispatch(go, "click", { detail: 1 }));
    await act(async () => dom.dispatch(refresh, "click", { detail: 1 }));
    assert.deepEqual(switched, [["c", "switch"]]);
    assert.deepEqual(refreshed, ["b"]);
    assert.deepEqual(opened, []);
    await act(async () => root.unmount());
  } finally {
    dom.uninstall();
  }
});

test("accounts that change places are moved, not drawn anew, so the focus and an open card stay", async () => {
  const dom = fakeDom();
  dom.install();
  try {
    const { createRoot } = await import("react-dom/client");
    const root = createRoot(dom.container as unknown as Element);
    const show = (active: Account) =>
      act(async () =>
        root.render(
          createElement(
            I18nContext.Provider,
            { value: i18nValue("tr") },
            createElement(RelayContext.Provider, { value: relayOf({ active }) }, createElement(AccountsTable, { accounts: [a, c], open() {}, link() {} })),
          ),
        ),
      );
    const lines = () => drawn(dom.container as unknown as FakeNode).filter((n) => n.attributes?.get("data-slot") === "list-row");
    await show(a);
    const before = lines();
    assert.deepEqual(before.map((n) => n.attributes.get("data-account")), ["a", "c"]);
    // The account in use leads its group: after a switch the two change places.
    await show(c);
    const after = lines();
    assert.deepEqual(after.map((n) => n.attributes.get("data-account")), ["c", "a"]);
    assert.ok(after[0] === before[1] && after[1] === before[0], "the same elements, in the other order");
    await act(async () => root.unmount());
  } finally {
    dom.uninstall();
  }
});

test("what mends an account comes before the switch to it, and without a step the words say what is wrong", () => {
  const [, critical] = rowsOf(suggestedTable({}, { c: { accountId: "c", status: "error", issue: "expired", stale: true } }));
  assert.deepEqual([critical.words, critical.step?.words], ["Giriş gerekli", "Bağla"]);
  // One visible step a line, whatever is suggested.
  assert.equal(critical.html.match(/data-size="xs"/g)?.length, 1);
  // A browser approval in progress has no step here: the words say it, before the limit's own time.
  const relay = relayOf({}, { c: readNow({ ...usage.a, accountId: "c", sevenDay: { usedPercent: 78, resetsAt: new Date(Date.now() + 86_400_000).toISOString() } }) }, [{ id: "f", accountId: "c", status: "waiting" }]);
  const waiting = lineOf(wrap(relay, createElement(AccountsTable, { accounts: [a, c], open() {}, link() {} })), "Üçüncü");
  assert.deepEqual([waiting.figure, waiting.words, waiting.wordsTone], ["%78", "Tarayıcıda onayla", "warn"]);
});

test("a limit's words say when it resets, and once it is used up when it opens", () => {
  const at = (ms: number) => new Date(Date.now() + ms).toISOString();
  const HOUR = 3_600_000;
  const line = (value: Partial<AccountUsage>, language: "tr" | "en" = "tr") => rowsOf(suggestedTable({ suggestion: undefined }, { c: readNow({ accountId: "c", status: "ready", stale: false, ...value } as AccountUsage) }, language))[1];
  assert.equal(line({ fiveHour: { usedPercent: 40, resetsAt: at(2 * HOUR) }, sevenDay: { usedPercent: 10, resetsAt: at(48 * HOUR) } }).words, "2 sa sonra yenilenir");
  // Both used up: the account works again only when the later one opens, so that is the one shown.
  const both = line({ fiveHour: { usedPercent: 100, resetsAt: at(2 * HOUR) }, sevenDay: { usedPercent: 100, resetsAt: at(72 * HOUR + 60_000) } });
  assert.deepEqual([both.figure, both.figureTone, both.meter, both.words], ["Dolu", "crit", "Hafta Dolu", "3 gün sonra açılır"]);
  // Within a day by the clock.
  assert.match(line({ fiveHour: { usedPercent: 100, resetsAt: at(2 * HOUR) }, sevenDay: { usedPercent: 40 } }).words ?? "", /^\d\d:\d\d’[a-z]+ açılır$/);
  assert.equal(line({ fiveHour: { usedPercent: 100, resetsAt: at(2 * HOUR) }, sevenDay: { usedPercent: 100, resetsAt: at(72 * HOUR + 60_000) } }, "en").words, "Opens in 3 d");
  // A colour from three quarters on, and none below.
  assert.deepEqual([40, 75, 90].map((usedPercent) => line({ fiveHour: { usedPercent } }).figureTone), [undefined, "warn", "crit"]);
});

test("a search that matches nothing is named and can be cleared", () => {
  const html = wrap(relayFor(), createElement(AccountsEmpty, { hasAccounts: true, query: " stu ", clearQuery() {} }));
  assert.match(html, /<h3[^>]*>“stu” ile eşleşen hesap yok<\/h3>/);
  assert.match(html, /<button[^>]*data-variant="link"[^>]*>Aramayı temizle<\/button>/);
  assert.doesNotMatch(html, /Aramayı veya filtreyi değiştir/);
  const en = renderToStaticMarkup(
    createElement(
      I18nContext.Provider,
      { value: i18nValue("en") },
      createElement(RelayContext.Provider, { value: relayFor() }, createElement(AccountsEmpty, { hasAccounts: true, query: "stu", clearQuery() {} })),
    ),
  );
  assert.match(en, /No accounts match “stu”/);
  assert.match(en, />Clear search<\/button>/);
  // Only a filter hides them: the general lookout, nothing to clear.
  const filtered = wrap(relayFor(), createElement(AccountsEmpty, { hasAccounts: true, query: "", clearQuery() {} }));
  assert.match(filtered, /Eşleşen hesap yok/);
  assert.doesNotMatch(filtered, /Aramayı temizle/);
});

test("the menu offers to remove an account, except the one open in the Claude app, and says why", () => {
  const t = testT("tr");
  const asked: string[] = [];
  const removeOf = (acct: Account, relay: Relay) =>
    rowActions(acct, relay, t, "tr", undefined, { remove: (id) => asked.push(id) }).find((x) => x.key === "remove")!;
  const relay = relayOf();
  // The active account cannot go: switch first.
  const active = removeOf(a, relay);
  assert.equal(active.label, "Hesabı kaldır");
  assert.equal(active.tone, "destructive");
  assert.equal(active.disabled, true);
  assert.equal(active.note, "Önce başka bir hesaba geç");
  // Another account can; choosing it asks (the dialog), it does not remove.
  const other = removeOf(c, relay);
  assert.equal(other.disabled, false);
  assert.equal(other.note, undefined);
  other.run();
  assert.deepEqual(asked, ["c"]);
  // Main refuses these too; the menu says so first.
  for (const [extra, note] of [
    [{ desktopBusy: true }, "Claude uygulamasında bir işlem sürüyor"],
    [{ pendingDesktop: c }, "Önce Claude uygulaması girişini tamamla ya da iptal et"],
  ] as [Partial<Relay>, string][]) {
    const item = removeOf(c, relayOf(extra));
    assert.equal(item.disabled, true, note);
    assert.equal(item.note, note);
  }
  const pending = { id: "f", accountId: "c", status: "waiting" };
  assert.equal(removeOf(c, relayOf({}, {}, [pending])).note, "Önce limit okuma girişini tamamla ya da iptal et");
  const running = relayOf();
  (running.data as { runs?: unknown[] }).runs = [{ accountId: "c", status: "running" }];
  assert.equal(removeOf(c, running).note, "Önce çalışan oturumu durdur");
  // In English too.
  const en = rowActions(a, relay, testT("en"), "en").find((x) => x.key === "remove")!;
  assert.equal(en.label, "Remove account");
  assert.equal(en.note, "Switch to another account first");
});

test("the remove dialog says what goes and what stays, and removes only on confirm", async () => {
  const removed: string[] = [];
  const notices: string[] = [];
  const calls: string[] = [];
  const relay = relayOf({
    api: { removeAccount: async (id: string) => (calls.push(id), { signedOut: true }) } as unknown as Relay["api"],
    action: async (_key: string, fn: () => Promise<unknown>) => (await fn(), true),
    setNotice: (text: string) => void notices.push(text),
  });
  const body = () => createElement(RemoveAccountBody, { account: c, close() {}, removed: (id: string) => void removed.push(id) });
  const html = wrap(relay, body());
  // The question, then the two lists.
  assert.match(html, /Üçüncü Relay’den kaldırılsın mı\?/);
  assert.match(html, /data-slot="remove-goes".*Silinir.*Kayıtlı Claude uygulaması girişi.*Limit okuma girişi ve terminal oturumları.*Tarayıcı eklentisi girişi/);
  assert.match(html, /data-slot="remove-stays".*Kalır.*Claude uygulamasının kendi verisi.*Kullanım geçmişi ve token sayıları/);
  assert.match(html, /<button[^>]*data-variant="ghost"[^>]*>Vazgeç<\/button><button[^>]*data-variant="destructive"[^>]*>.*Hesabı kaldır<\/button>/);
  assert.equal(calls.length, 0);
  // Confirming removes through the API, says so, and lets the page go back.
  const dom = fakeDom();
  dom.install();
  try {
    const { createRoot } = await import("react-dom/client");
    const root = createRoot(dom.container as unknown as Element);
    await act(async () =>
      root.render(
        createElement(
          I18nContext.Provider,
          { value: i18nValue("tr") },
          createElement(RelayContext.Provider, { value: relay }, body()),
        ),
      ),
    );
    type Node = { tagName?: string; attributes: Map<string, string>; childNodes: Node[] };
    const all = (n: Node, found: Node[] = []): Node[] => {
      found.push(n);
      for (const child of n.childNodes) all(child, found);
      return found;
    };
    const button = all(dom.container as unknown as Node).find(
      (n) => n.tagName === "button" && n.attributes.get("data-variant") === "destructive",
    );
    assert.ok(button);
    await act(async () => dom.dispatch(button as never, "click", { detail: 1 }));
    await act(async () => {});
    assert.deepEqual(calls, ["c"]);
    assert.deepEqual(removed, ["c"]);
    assert.deepEqual(notices, ["Üçüncü kaldırıldı."]);
    await act(async () => root.unmount());
  } finally {
    dom.uninstall();
  }
  // A usage sign-in left signed in is said.
  assert.equal(
    removedNotice("Üçüncü", { signedOut: false }, testT("tr")),
    "Üçüncü kaldırıldı. Limit okuma girişinden çıkış yapılamadı; Anahtarlık’taki kaydı kalabilir.",
  );
  assert.equal(removedNotice("C", {}, testT("en")), "Removed C.");
});

test("a full account keeps its switch, quieter, saying when its limit opens", () => {
  const t = testT("tr");
  const full = (now: number): Record<string, AccountUsage> => ({
    c: {
      accountId: "c", status: "ready", stale: false, checkedAt: iso(now - 60_000),
      fiveHour: { usedPercent: 100, resetsAt: iso(now + 90 * 60_000) },
      sevenDay: { usedPercent: 40, resetsAt: iso(now + 3 * 86_400_000) },
    },
  });
  const zone = DEFAULT_SETTINGS.planning.timeZone;
  const opens = new Intl.DateTimeFormat("tr-TR", { timeZone: zone, hour: "2-digit", minute: "2-digit", hourCycle: "h23" }).format(NOW + 90 * 60_000);
  const sw = rowActions(c, relayOf({}, full(NOW)), t, "tr", undefined, { now: NOW }).find((x) => x.key === "switch")!;
  assert.equal(sw.disabled, false);
  assert.equal(sw.tone, "warn");
  assert.match(sw.note ?? "", new RegExp(`^Limit dolu · ${opens}’[a-z]+ açılır \\(1 sa 30 dk\\)$`));
  // An account with room has a plain switch.
  const plain = rowActions(c, relayOf(), t, "tr", undefined, { now: NOW }).find((x) => x.key === "switch")!;
  assert.equal(plain.tone, undefined);
  assert.equal(plain.note, undefined);
  // The account's page: the switch is still its primary action, quieter (outline), the note in its title.
  const header = headerOf(c, {}, full(Date.now()));
  const [primary] = primaryButtons(header);
  assert.match(primary, /^<button[^>]*data-variant="outline"/);
  assert.match(primary, /title="Limit dolu · [^"]+ açılır \([^"]+\)"/);
  assert.match(primary, />Geç<\/button>$/);
  assert.doesNotMatch(header, /data-slot="switch-note"/);
  // The header's status says the limit is full and when it opens.
  assert.deepEqual(statusOf(header)?.slice(0, 1), ["crit"]);
  assert.match(statusOf(header)?.[2] ?? "", /^Dolu · 1 sa (29|30) dk$/);
  // An account with room keeps the filled switch, without a title.
  const [roomy] = primaryButtons(headerOf(c, {}, { c: readNow({ ...usage.a, accountId: "c" }) }));
  assert.match(roomy, /^<button[^>]*data-variant="default"/);
  assert.doesNotMatch(roomy, /title=/);
});

test("separate windows: the menu opens one, then offers it forward or closed, and holds the switch", () => {
  const en = testT("en");
  const windows = (open: string[], enabled = true) =>
    relayFor({
      data: {
        settings: DEFAULT_SETTINGS, usage, accounts, authFlows: [],
        windows: { supported: true, enabled, open: open.map((accountId) => ({ accountId })), others: 0 },
      } as unknown as Snapshot,
      active: w,
    } as Partial<Relay>);
  const keys = (relay: Relay) => rowActions(a, relay, en, "en").map((x) => x.key);
  assert.ok(!keys(windows([], false)).some((key) => key.startsWith("window")));
  // Turned off with a window open: it can still be brought forward and closed.
  assert.deepEqual(keys(windows(["a"], false)).slice(0, 3), ["switch", "window-show", "window-close"]);
  assert.deepEqual(keys(windows([])).slice(0, 2), ["switch", "window"]);
  const open = rowActions(a, windows(["a"]), en, "en");
  assert.deepEqual(open.map((x) => x.key).slice(0, 3), ["switch", "window-show", "window-close"]);
  const sw = open.find((x) => x.key === "switch")!;
  assert.equal(sw.disabled, true);
  assert.equal(sw.note, "Close its separate window first");
  assert.equal(open.find((x) => x.key === "remove")!.disabled, true);
  assert.equal(open.find((x) => x.key === "desktop-reconnect")!.disabled, true);
  // The main Claude's own account is never offered a window.
  assert.ok(!rowActions(w, windows([]), en, "en").some((x) => x.key.startsWith("window")));
  // Its calls go to the window API.
  const calls: string[] = [];
  const relay = windows(["a"]);
  (relay as any).action = async (_key: string, fn: () => Promise<unknown>) => fn();
  (relay as any).api = { ...relay.api, openWindow: async (id: string) => void calls.push(`open:${id}`), closeWindow: async (id: string) => void calls.push(`close:${id}`) };
  for (const item of rowActions(a, relay, en, "en")) if (item.key.startsWith("window")) item.run();
  assert.deepEqual(calls, ["open:a", "close:a"]);
});
