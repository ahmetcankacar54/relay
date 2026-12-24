import test from "node:test";
import assert from "node:assert/strict";
import {
  accountLimits,
  isFull,
  limitName,
  limitTitle,
  limitWhen,
  limitWords,
  MODEL_LIMIT_SHOWN,
} from "../src/lib/account-limits";
import { nextAccounts } from "../src/lib/next-account";
import { relayProviders } from "../src/features/Providers";
import { percentParts } from "../shared/percent";
import type { Relay } from "../src/data/relay-context";
import {
  DEFAULT_SETTINGS,
  type Account,
  type AccountUsage,
  type ModelWindow,
  type Snapshot,
} from "../shared/types";
import { testT } from "./i18n";

const NOW = Date.parse("2026-12-24T10:00:00Z");
const HOUR = 3_600_000;
const at = (hours: number) => new Date(NOW + hours * HOUR).toISOString();
const t = testT("tr");
const en = testT("en");

const read = (
  five: number,
  week: number,
  modelWindows?: ModelWindow[],
): AccountUsage => ({
  accountId: "a",
  status: "ready",
  stale: false,
  checkedAt: at(-0.1),
  fiveHour: { usedPercent: five, resetsAt: at(2) },
  sevenDay: { usedPercent: week, resetsAt: at(50) },
  ...(modelWindows ? { modelWindows } : {}),
});
const pool = (
  label: string,
  period: "five_hour" | "seven_day",
  usedPercent: number,
  hours: number,
): ModelWindow => ({
  key: `antigravity_${label}_${period}`,
  label,
  period,
  usedPercent,
  resetsAt: at(hours),
});
const pools = (...modelWindows: ModelWindow[]): AccountUsage => ({
  accountId: "g",
  status: "ready",
  stale: false,
  checkedAt: at(-0.1),
  modelWindows,
});

test("an account shows the limit that counts first, then its other window, then a model's own once it matters", () => {
  const fable = (usedPercent: number): ModelWindow => ({
    key: "seven_day_fable",
    label: "Fable",
    model: "fable",
    usedPercent,
    resetsAt: at(50),
  });
  const view = accountLimits(read(38, 78, [fable(100)]), NOW);
  assert.deepEqual(
    [view.shown, view.other, view.model].map(
      (l) => l && [limitName(l, t), l.usedPercent],
    ),
    [
      ["Hafta", 78],
      ["5 saat", 38],
      ["Fable", 100],
    ],
  );
  // The account's own limits have no name of their own; the model's is its name.
  assert.deepEqual([view.shown?.name, view.model?.name], [undefined, "Fable"]);
  // Below three quarters a model's limit stops nothing soon, so it waits in the details.
  assert.equal(
    accountLimits(read(1, 2, [fable(MODEL_LIMIT_SHOWN - 1)]), NOW).model,
    undefined,
  );
  assert.ok(accountLimits(read(1, 2, [fable(MODEL_LIMIT_SHOWN)]), NOW).model);
  // Nothing read: nothing shown.
  assert.deepEqual(accountLimits(undefined, NOW), {});
  assert.deepEqual(
    accountLimits(
      { accountId: "a", status: "error", stale: true, issue: "expired" },
      NOW,
    ),
    {},
  );
});

test("an Antigravity account shows its fullest pool, then its other pool, by name", () => {
  const two = accountLimits(
    pools(
      pool("Gemini", "five_hour", 20, 2),
      pool("Gemini", "seven_day", 98, 90),
      pool("Claude & GPT", "five_hour", 62, 3),
    ),
    NOW,
  );
  assert.deepEqual(
    [two.shown, two.other].map((l) => l && [l.name, l.period, l.usedPercent]),
    [
      ["Gemini", "seven_day", 98],
      ["Claude & GPT", "five_hour", 62],
    ],
  );
  // With one pool the second line is its other window, by its length: the pool was just named.
  const single = accountLimits(
    pools(
      pool("Gemini", "five_hour", 20, 2),
      pool("Gemini", "seven_day", 98, 90),
    ),
    NOW,
  );
  assert.equal(limitName(single.other!, t), "5 saat");
});

test("a limit says when it resets, and once used up when it opens: by the clock within a day, else by what is left", () => {
  const words = (usedPercent: number, hours?: number) =>
    limitWhen(
      {
        key: "five_hour",
        usedPercent,
        ...(hours === undefined ? {} : { resetsAt: at(hours) }),
      },
      NOW,
      t,
      "tr",
      "Europe/Istanbul",
    );
  assert.equal(words(40, 2), "2 sa sonra yenilenir");
  assert.equal(words(100, 2), "15:00’te açılır");
  assert.equal(words(100, 72), "3 gün sonra açılır");
  // Without a reset ahead there is nothing to say.
  assert.equal(words(40), undefined);
  assert.equal(words(100, -1), undefined);
  const limit = { key: "k", usedPercent: 100, resetsAt: at(2) };
  assert.equal(limitWhen(limit, NOW, en, "en", "UTC"), "Opens 12:00");
  assert.deepEqual(
    [isFull(limit), isFull({ ...limit, usedPercent: 99.9 })],
    [true, false],
  );
  // In a list a pool is named before the time; the account's own limit is told by the time alone.
  assert.equal(
    limitWords({ ...limit, name: "Gemini" }, "15:00’te açılır"),
    "Gemini · 15:00’te açılır",
  );
  assert.equal(limitWords({ ...limit, name: "Gemini" }, undefined), "Gemini");
  assert.equal(limitWords(limit, undefined), undefined);
  // In full, where there is room for it.
  assert.equal(limitTitle(limit, t), "5 saatlik limit");
  assert.equal(
    limitTitle({ ...limit, period: "seven_day" }, t),
    "Haftalık limit",
  );
  assert.equal(
    limitTitle({ ...limit, name: "Gemini", period: "seven_day" }, t),
    "Gemini · haftalık",
  );
});

test("a large figure keeps each language's order of sign and digits", () => {
  const drawn = (language: "tr" | "en" | "de") =>
    percentParts(45.4, language).map((p) =>
      p.digits ? p.text : `(${p.text})`,
    );
  assert.deepEqual(drawn("tr"), ["(%)", "45"]);
  assert.deepEqual(drawn("en"), ["45", "(%)"]);
  assert.equal(drawn("de")[0], "45");
  assert.equal(drawn("de").at(-1), "(%)");
});

const account = (id: string, extra: Partial<Account> = {}): Account => ({
  id,
  name: id,
  kind: "personal",
  group: "personal",
  color: "olive",
  createdAt: at(-999),
  auth: { loggedIn: true, checkedAt: at(-1) },
  desktop: {
    accountUuid: `uuid-${id}`,
    orgId: `org-${id}`,
    savedAt: at(-1),
  } as Account["desktop"],
  ...extra,
});

function nexts(
  accounts: Account[],
  usage: Record<string, AccountUsage>,
  extra: Partial<Relay> = {},
  data: Partial<Snapshot> = {},
) {
  const relay = {
    accounts,
    active: accounts[0],
    settings: DEFAULT_SETTINGS,
    desktop: {},
    data: { accounts, usage, authFlows: [], ...data },
    ...extra,
  } as unknown as Relay;
  return nextAccounts(relay, relayProviders(relay, NOW), NOW);
}

test("the next Claude account is the one automatic switching would take, due once Relay suggests one", () => {
  const [a, b, c] = ["a", "b", "c"].map((id) => account(id));
  const usage = { a: read(50, 50), b: read(5, 5), c: read(60, 60) };
  assert.deepEqual(nexts([a, b, c], usage).claude, { id: "b", due: false });
  assert.deepEqual(nexts([a, b, c], usage, { suggestion: c }).claude, {
    id: "c",
    due: true,
  });
  // Never one without a Claude app sign-in, one with an old reading, or one open in its own window.
  assert.equal(
    nexts([a, { ...b, desktop: undefined }], usage).claude,
    undefined,
  );
  assert.equal(
    nexts([a, b], { ...usage, b: { ...usage.b, checkedAt: at(-3) } }).claude,
    undefined,
  );
  const windows = {
    supported: true,
    enabled: true,
    open: [{ accountId: "b" }],
    others: 0,
  } as unknown as Snapshot["windows"];
  assert.equal(nexts([a, b], usage, {}, { windows }).claude, undefined);
});

test("the next Antigravity account is the roomiest whose app sign-in is kept, due once the one in use is nearly spent", () => {
  const google = ["g1", "g2", "g3"].map((id) =>
    account(id, { provider: "antigravity", desktop: undefined }),
  );
  const app = {
    installed: true,
    canOpen: true,
    canSwitch: true,
    accountId: "g1",
    saved: ["g1", "g2", "g3"],
  } as Snapshot["antigravity"];
  const usage = (inUse: number, g3: number) => ({
    g1: pools(pool("Gemini", "five_hour", inUse, 2)),
    g2: pools(pool("Gemini", "five_hour", 40, 2)),
    g3: pools(pool("Gemini", "five_hour", g3, 2)),
  });
  const next = (inUse: number, g3: number, antigravity = app) =>
    nexts(google, usage(inUse, g3), { active: undefined }, { antigravity })
      .antigravity;
  assert.deepEqual(next(50, 10), { id: "g3", due: false });
  assert.deepEqual(next(90, 10), { id: "g3", due: true });
  // Its sign-in is not kept: the next roomiest one whose is.
  assert.equal(next(90, 10, { ...app!, saved: ["g1", "g2"] })?.id, "g2");
  assert.equal(next(90, 10, { ...app!, saved: ["g1"] }), undefined);
});

test("the next Codex account is the gateway's own pick, and never asks for anything", () => {
  const codex = ["x1", "x2"].map((id) =>
    account(id, { provider: "codex", desktop: undefined }),
  );
  const proxyStatus = (pick: string) => ({
    running: true,
    accounts: [
      { id: "x1", provider: "codex", active: true, signedIn: true },
      { id: "x2", provider: "codex", active: false, signedIn: true },
    ],
    clients: [{ id: "codex", installed: true, bound: true, stale: false }],
    // The gateway sent its last request to x1, so that is the one in use.
    recent: [{ accountId: "x1", provider: "codex", at: NOW - 60_000 }],
    nextPick: { codex: { accountId: pick, reason: "room" } },
  });
  const next = (pick: string) =>
    nexts(codex, {}, {
      active: undefined,
      desktop: { proxyStatus: proxyStatus(pick) },
    } as unknown as Partial<Relay>).codex;
  assert.deepEqual(next("x2"), { id: "x2", due: false });
  // The one in use already is not a next one.
  assert.equal(next("x1"), undefined);
});
