import test from "node:test";
import assert from "node:assert/strict";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { AccountsTable } from "../src/pages/accounts/AccountsTable";
import { groupAccounts, readAccountsView, workGroupKey, type AccountSort } from "../src/pages/accounts/accountGroups";
import { RelayContext, type Relay } from "../src/data/relay-context";
import { I18nContext } from "../src/data/i18n";
import { drawnGroups, drawnLines, slotOf } from "./account-lines";
import { i18nValue, testT } from "./i18n";
import { DEFAULT_SETTINGS, type Account, type AccountProvider, type AccountUsage, type Snapshot } from "../shared/types";

const NOW = Date.parse("2026-10-14T10:00:00Z");
const en = testT("en");

const account = (id: string, extra: Partial<Account> = {}): Account => ({
  id,
  name: id,
  kind: "work",
  group: "work:a",
  color: "olive",
  createdAt: new Date(NOW).toISOString(),
  ...extra,
});
const of = (provider: AccountProvider, id: string, group: string, extra: Partial<Account> = {}) => account(id, { provider, group, ...extra });

const sections = (accounts: Account[], o: { by?: "provider" | "workGroup" | "none"; sort?: AccountSort; usage?: Record<string, AccountUsage>; language?: string } = {}) =>
  groupAccounts(accounts, { by: o.by ?? "provider", sort: o.sort ?? "default", usage: o.usage ?? {}, now: NOW, language: o.language ?? "en", t: en });

test("by provider: accounts of one work group stay together, the groups in their own order, under one name", () => {
  const list = [of("claude", "c1", "work:b"), of("claude", "c2", "work:a"), of("codex", "x1", "work:a"), of("claude", "c3", "work:a")];
  assert.deepEqual(
    sections(list).map((s) => [s.key, s.label, s.provider, s.accounts.map((a) => a.id)]),
    [
      ["provider:claude", "Claude", "claude", ["c2", "c3", "c1"]],
      ["provider:codex", "Codex", "codex", ["x1"]],
    ],
  );
  // An account saved before providers existed is Claude's.
  assert.equal(sections([account("old")])[0].key, "provider:claude");
});

test("the accounts in use lead their group in its own order, and stay in place in a chosen one", () => {
  const list = [of("claude", "b", "work:a"), of("claude", "c", "work:a"), of("claude", "a", "work:a")];
  const order = (sort: AccountSort) =>
    groupAccounts(list, { by: "provider", sort, usage: {}, now: NOW, language: "en", t: en, inUse: new Set(["c"]) })[0].accounts.map((a) => a.id);
  assert.deepEqual(order("default"), ["c", "b", "a"]);
  assert.deepEqual(order("name"), ["a", "b", "c"]);
});

test("an account in its own workspace is 'separate' and its group comes last, after personal and the named ones", () => {
  const own = account("solo", { group: "work:solo" });
  assert.equal(workGroupKey(own), "separate");
  assert.equal(workGroupKey(account("p", { kind: "personal", group: "personal" })), "personal");
  assert.equal(workGroupKey(account("n", { group: "work:team" })), "work:team");
  const result = sections([own, account("n", { group: "work:team" }), account("p", { kind: "personal", group: "personal" })], { by: "workGroup" });
  assert.deepEqual(result.map((s) => [s.key, s.label]), [
    ["group:personal", "Personal"],
    ["group:work:team", "team"],
    ["group:separate", "Separate workspaces"],
  ]);
  // Under a provider the same order holds, without the names.
  assert.deepEqual(sections([own, account("n", { group: "work:team" })])[0].accounts.map((a) => a.id), ["n", "solo"]);
});

test("sort by name follows the language's collation", () => {
  const list = ["b", "Ä", "a"].map((name, i) => account(`n${i}`, { name }));
  const [only] = sections(list, { sort: "name", language: "de" });
  assert.deepEqual(only.accounts.map((a) => a.name), ["a", "Ä", "b"]);
});

test("sort by five-hour use puts the least used first and unknown usage last", () => {
  const list = [account("unread"), account("high"), account("low")];
  const usage: Record<string, AccountUsage> = {
    high: { accountId: "high", status: "ready", stale: false, fiveHour: { usedPercent: 80 } },
    low: { accountId: "low", status: "ready", stale: false, fiveHour: { usedPercent: 10 } },
  };
  const [only] = sections(list, { sort: "usage", usage });
  assert.deepEqual(only.accounts.map((a) => a.id), ["low", "high", "unread"]);
});

test("sort by five-hour use reads a window whose reset has passed as empty, as its row shows it", () => {
  const list = [account("half"), account("reset")];
  const usage: Record<string, AccountUsage> = {
    half: { accountId: "half", status: "ready", stale: false, fiveHour: { usedPercent: 40, resetsAt: new Date(NOW + 3_600_000).toISOString() } },
    reset: { accountId: "reset", status: "ready", stale: false, fiveHour: { usedPercent: 95, resetsAt: new Date(NOW - 60_000).toISOString() } },
  };
  const [only] = sections(list, { sort: "usage", usage });
  assert.deepEqual(only.accounts.map((a) => a.id), ["reset", "half"]);
});

test("no grouping is one headerless section in input order", () => {
  const list = [of("codex", "x", "work:a"), of("claude", "c", "work:b")];
  assert.deepEqual(sections(list, { by: "none" }).map((s) => [s.key, s.label, s.accounts.map((a) => a.id)]), [["all", "", ["x", "c"]]]);
});

test("the stored view falls back to defaults for missing or broken values", () => {
  const stored = (values: Record<string, string>) => readAccountsView((key) => values[key] ?? null);
  assert.deepEqual(stored({}), { groupBy: "provider", sort: "default", collapsed: [] });
  assert.deepEqual(stored({ "relay.accounts.collapsed": "{not json", "relay.accounts.groupBy": "planet" }).collapsed, []);
  assert.deepEqual(stored({ "relay.accounts.collapsed": "{\"a\":1}" }).collapsed, []);
  assert.deepEqual(stored({ "relay.accounts.groupBy": "planet", "relay.accounts.sort": "random" }), { groupBy: "provider", sort: "default", collapsed: [] });
  assert.deepEqual(
    stored({ "relay.accounts.groupBy": "workGroup", "relay.accounts.sort": "name", "relay.accounts.collapsed": "[\"provider:codex\", 3]" }),
    { groupBy: "workGroup", sort: "name", collapsed: ["provider:codex"] },
  );
  assert.deepEqual(readAccountsView(() => {
    throw new Error("no storage");
  }), { groupBy: "provider", sort: "default", collapsed: [] });
  // A closed work group from an older view is dropped: work groups under a provider have no heading now.
  assert.deepEqual(
    stored({ "relay.accounts.collapsed": "[\"provider:claude\", \"provider:claude/group:work:a\", \"group:work:a\"]" }).collapsed,
    ["provider:claude", "group:work:a"],
  );
});

const relayFor = (accounts: Account[]): Relay =>
  ({
    api: { extensionStatus: async () => undefined, checkExtension: async () => undefined, terminalStatus: async () => undefined, checkTerminal: async () => undefined },
    preview: false, error: "", notice: "", accounts, active: undefined, settings: DEFAULT_SETTINGS, busy: "",
    usageBusy: new Set<string>(), desktopBusy: false, hasUnclaimedDesktop: false, targetOrg: "", historyRevision: 0,
    desktop: { available: true, running: false, organizations: [], busy: false, recoveryRequired: false, errorRevision: 0 },
    data: { settings: DEFAULT_SETTINGS, usage: {}, accounts, authFlows: [] } as unknown as Snapshot,
    requestDesktop() {}, setSetupId() {}, cancelDesktopRequest() {}, setOrg() {}, setNotice() {},
    startCli: async () => {}, refreshUsage: async () => {}, action: async () => {},
  }) as unknown as Relay;

const render = (accounts: Account[], props: Partial<Parameters<typeof AccountsTable>[0]>) =>
  renderToStaticMarkup(
    createElement(
      I18nContext.Provider,
      { value: i18nValue("en") },
      createElement(
        RelayContext.Provider,
        { value: relayFor(accounts) },
        createElement(AccountsTable, { accounts, open() {}, link() {}, ...props }),
      ),
    ),
  );

test("a closed group's name says so and how many it holds, and its accounts are not drawn; the others stay open", () => {
  const list = [of("claude", "c1", "work:a"), of("codex", "x1", "work:a"), of("codex", "x2", "work:a")];
  const html = render(list, { collapsed: ["provider:codex"], toggle() {} });
  assert.deepEqual(
    drawnGroups(html).map((g) => [g.name, g.open, g.names]),
    [
      ["Claude", true, ["c1"]],
      ["Codex", false, []],
    ],
  );
  // The name points at what it opens, which is there closed too.
  const id = /data-provider="codex"[^>]*aria-controls="([^"]+)"/.exec(html)?.[1];
  assert.match(html, new RegExp(`<div id="${id}" role="group" aria-label="Codex"[^>]*><p[^>]*>2 accounts</p></div>`));
  // Without a way to close them the names are not buttons.
  assert.equal(slotOf(render(list, {}), "list-group")?.tag.startsWith("<div"), true);
});

test("a line opens through its name, the one keyboard stop, and no work group is said twice", () => {
  const list = [of("claude", "c1", "work:a"), of("claude", "c2", "work:b")];
  const html = render(list, { toggle() {} });
  assert.doesNotMatch(slotOf(html, "list-row")!.tag, /role="button"|tabindex/);
  const [first] = drawnLines(html);
  assert.match(first.html, /<button type="button" data-list-nav="" title="c1" aria-describedby="[^"]+"[^>]*>c1<\/button>/);
  // One owner above them all: the work group is in an account's details, or groups the list when chosen.
  assert.deepEqual(drawnGroups(html).map((g) => g.name), ["Claude"]);
  assert.deepEqual(drawnGroups(render(list, { groupBy: "workGroup" })).map((g) => [g.name, g.names]), [["a", ["c1"]], ["b", ["c2"]]]);
});

test("a line carries its provider's mark wherever no heading names the provider", () => {
  const list = [of("codex", "x1", "work:a"), of("claude", "c1", "work:a")];
  const marks = (groupBy: "provider" | "workGroup" | "none") =>
    drawnLines(render(list, { groupBy, toggle() {} })).map((l) => [l.name, /data-slot="provider-logo" data-provider="(\w+)"/.exec(l.html)?.[1]]);
  // A work group may hold accounts of several providers, and its heading names none.
  assert.deepEqual(marks("workGroup"), [["x1", "codex"], ["c1", "claude"]]);
  assert.deepEqual(marks("none"), [["x1", "codex"], ["c1", "claude"]]);
  assert.deepEqual(marks("provider"), [["c1", undefined], ["x1", undefined]]);
  assert.doesNotMatch(render(list, { groupBy: "none" }), /data-slot="list-group"/);
});

test("a chosen order runs across a provider's work groups, since no heading separates them", () => {
  // Two work groups: by name, "Alpha" (group b) comes before "Zulu" (group a) though group a sorts first.
  const list = [of("claude", "z", "work:a", { name: "Zulu" }), of("claude", "a", "work:b", { name: "Alpha" })];
  const ids = (html: string) => [...html.matchAll(/data-account="([^"]+)"/g)].map((m) => m[1]);
  assert.deepEqual(ids(render(list, { sort: "name" })), ["a", "z"]);
  // In the default order the groups keep their own order.
  assert.deepEqual(ids(render(list, {})), ["z", "a"]);
});
