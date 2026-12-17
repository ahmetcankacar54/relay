// What the demo engine answers to `limits.get`, so that every state of the Limits row, its
// popover, the composer's line and the account picker can be seen without a real engine.

import type { Agent, Limits } from "../../../shared/sessions";

const MINUTE = 60_000;
const HOUR = 60 * MINUTE;
const DAY = 24 * HOUR;

/**
 * The sample entries: Personal near its five-hour limit, Work signed out, Codex with two windows,
 * Antigravity read long ago (stale). Without the sample data nothing has been read yet.
 */
export function demoLimits(
  now: number,
  seeded: boolean,
  claudeAccounts: readonly { id: string; name: string }[],
): Limits[] {
  if (!seeded) {
    return [
      ...claudeAccounts.map((account): Limits => ({
        agent: "claude",
        source: "account",
        accountId: account.id,
        name: account.name,
        signedIn: true,
        windows: [],
        stale: false,
      })),
      { agent: "codex", source: "cli", windows: [], stale: false },
      { agent: "antigravity", source: "cli", windows: [], stale: false },
    ];
  }
  return claudeAccounts
    .map((account, index): Limits => {
      if (index === 0) {
        return {
          agent: "claude",
          source: "account",
          accountId: account.id,
          name: account.name,
          signedIn: true,
          windows: [
            {
              id: "five-hour",
              label: "5-hour",
              usedPercent: 86,
              resetsAt: now + HOUR + 40 * MINUTE,
            },
            {
              id: "weekly",
              label: "Weekly",
              usedPercent: 41,
              resetsAt: now + 3 * DAY + 5 * HOUR,
            },
          ],
          asOf: now - MINUTE,
          stale: false,
        };
      }
      return {
        agent: "claude",
        source: "account",
        accountId: account.id,
        name: account.name,
        signedIn: false,
        windows: [],
        asOf: now - 2 * DAY,
        stale: true,
      };
    })
    .concat([
      {
        agent: "codex",
        source: "cli",
        name: "Plus",
        signedIn: true,
        windows: [
          {
            id: "five-hour",
            label: "5h",
            usedPercent: 34,
            resetsAt: now + 3 * HOUR + 12 * MINUTE,
          },
          {
            id: "weekly",
            label: "weekly",
            usedPercent: 58,
            resetsAt: now + 5 * DAY,
          },
        ],
        asOf: now - 4 * MINUTE,
        stale: false,
      },
      {
        agent: "antigravity",
        source: "cli",
        signedIn: true,
        windows: [
          {
            id: "gemini-pro",
            label: "Gemini Pro",
            usedPercent: 72,
            resetsAt: now + 9 * HOUR,
          },
          {
            id: "gemini-flash",
            label: "Gemini Flash",
            usedPercent: 15,
            resetsAt: now + 9 * HOUR,
          },
        ],
        asOf: now - 20 * MINUTE,
        stale: true,
      },
    ]);
}

/**
 * The entry a scripted `limit` line changes: the thread's Claude account, or its agent's CLI.
 * `limit` alone puts its five-hour window at 96 %; `limit <n>` at n %; `limit hit` marks that the
 * last message hit a limit (renewing in an hour); `limit clear` takes that mark away.
 */
export function limitWord(
  list: readonly Limits[],
  agent: Agent,
  accountId: string | undefined,
  argument: string,
  now: number,
): Limits | undefined {
  const entry = list.find((candidate) =>
    agent === "claude"
      ? candidate.agent === "claude" && candidate.accountId === accountId
      : candidate.agent === agent,
  );
  if (!entry) return undefined;
  if (argument === "hit") {
    // As the engine after a turn that failed on a usage limit naming its renewal.
    return { ...entry, hit: { at: now, resetsAt: now + HOUR } };
  }
  if (argument === "clear") {
    const cleared = { ...entry };
    delete cleared.hit;
    return cleared;
  }
  const parsed = Number.parseFloat(argument);
  const used = Number.isFinite(parsed) ? parsed : 96;
  const others = entry.windows.filter((window) => window.id !== "five-hour");
  return {
    ...entry,
    signedIn: entry.signedIn === false ? false : true,
    windows: [
      {
        id: "five-hour",
        label: "5-hour",
        usedPercent: used,
        resetsAt: now + HOUR,
      },
      ...others,
    ],
    asOf: now,
    stale: false,
  };
}

/**
 * Entries at the edges, for checking the layout (`limit stress`): many accounts, very long names,
 * an entry with five windows, figures at 0, 100 and above 100, and a renewal already past.
 */
export function stressLimits(now: number): Limits[] {
  const long =
    "A very long account name that goes on and on past any column it could fit in";
  const accounts: Limits[] = Array.from({ length: 12 }, (_, index) => ({
    agent: "claude",
    source: "account",
    accountId: `stress-account-${index + 1}`,
    name: index % 3 === 0 ? `${long} ${index + 1}` : `Account ${index + 1}`,
    signedIn: index !== 4,
    windows: [
      {
        id: "five-hour",
        label: "5-hour",
        usedPercent: [0, 100, 140, 50][index % 4],
        resetsAt: index === 3 ? now - HOUR : now + 2 * HOUR,
      },
      {
        id: "weekly",
        label: "Weekly",
        usedPercent: (index * 9) % 101,
        resetsAt: now + 4 * DAY,
      },
    ],
    asOf: now - index * MINUTE,
    stale: index % 5 === 2,
  }));
  return [
    ...accounts,
    {
      agent: "codex",
      source: "cli",
      name: long,
      signedIn: true,
      windows: [
        {
          id: "five-hour",
          label: "5h",
          usedPercent: 99.6,
          resetsAt: now + 30 * MINUTE,
        },
        {
          id: "weekly",
          label: "weekly",
          usedPercent: 100,
          resetsAt: now + 6 * DAY,
        },
        { id: "code-review", label: "Code review", usedPercent: 0 },
        {
          id: "cloud-tasks",
          label: `Cloud tasks with ${long}`,
          usedPercent: 120,
          resetsAt: now + DAY,
        },
        {
          id: "past",
          label: "Renewed already",
          usedPercent: 90,
          resetsAt: now - MINUTE,
        },
      ],
      asOf: now,
      stale: false,
    },
    {
      agent: "antigravity",
      source: "cli",
      windows: [],
      stale: true,
    },
  ];
}
