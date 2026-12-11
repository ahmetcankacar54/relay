// What the demo engine answers to `external.list` and `thread.import`, so the "Continue a
// session" dialog can be looked at in the plain preview:
//
// - the "relay" project: a handful of conversations, one per agent, one already a thread here
//   (it carries the seeded thread's native id), one that looks open in another program, and one
//   with a very long title;
// - the "storefront" project: a long list (to see it scroll inside the dialog) holding more Claude
//   conversations than are listed of one agent (so the dialog says only the most recent show),
//   and Codex named in `failed`;
// - any other project: nothing.

import type { Agent, ExternalSession } from "../../../shared/sessions";

export const DEMO_EXTERNAL_PROJECT = "demo-project-relay";
export const DEMO_EXTERNAL_LONG_PROJECT = "demo-project-storefront";
/** As the engine: at most this many conversations per agent. */
export const EXTERNAL_PER_AGENT = 50;
/** As the engine: an imported thread shows at most the last this many messages. */
export const IMPORT_MESSAGES = 200;

const MINUTE = 60_000;
const HOUR = 60 * MINUTE;
const DAY = 24 * HOUR;

export interface DemoExternalMessage {
  fromOwner: boolean;
  text: string;
}

interface DemoExternalEntry {
  agent: Agent;
  nativeId: string;
  title: string;
  /** How long ago it was last used. */
  ago: number;
  accountId?: string;
  accountName?: string;
  live: boolean;
}

const PERSONAL = {
  accountId: "demo-account-personal",
  accountName: "Personal",
};
const WORK = { accountId: "demo-account-work", accountName: "Work" };

const RELAY: readonly DemoExternalEntry[] = [
  {
    agent: "codex",
    nativeId: "ext-codex-flaky",
    title: "Fix the flaky continuation-lab test on Windows",
    ago: 1 * MINUTE,
    live: true,
  },
  {
    agent: "claude",
    nativeId: "ext-claude-notes",
    title: "Tidy the release notes for 0.28",
    ago: 5 * MINUTE,
    live: false,
    ...WORK,
  },
  {
    // The seeded "Add sessions client and store" thread carries this conversation already.
    agent: "claude",
    nativeId: "demo-native-1",
    title: "Add sessions client and store",
    ago: 2 * HOUR,
    live: false,
    ...PERSONAL,
  },
  {
    agent: "antigravity",
    nativeId: "ext-agy-phone",
    title: "Sketch the phone layout for the Sessions page",
    ago: 3 * HOUR,
    live: false,
  },
  {
    agent: "claude",
    nativeId: "ext-claude-long",
    title:
      "Go through every place the gateway retries a request and write down which of them can send the same prompt twice when the provider answers slowly, then propose one rule for all of them",
    ago: 2 * DAY,
    live: false,
    ...PERSONAL,
  },
];

const LONG_TOPICS = [
  "Rename the checkout steps",
  "Speed up the product grid",
  "Write tests for the cart totals",
  "Move the price formatting into one helper",
  "Check the image sizes on the product page",
  "Translate the empty states",
  "Find why the search box loses focus",
  "Add a skeleton to the order history",
];

function longList(): DemoExternalEntry[] {
  const entries: DemoExternalEntry[] = [];
  // 80: more Claude conversations (54) than the engine lists of one agent.
  for (let n = 0; n < 80; n++) {
    const agent: Agent = n % 3 === 2 ? "antigravity" : "claude";
    entries.push({
      agent,
      nativeId: `ext-storefront-${n + 1}`,
      title:
        n === 3
          ? "storefront/src/components/checkout/steps/ShippingAddressStepWithValidationAndAutocomplete.tsx"
          : `${LONG_TOPICS[n % LONG_TOPICS.length]} (${n + 1})`,
      ago: (n + 1) * 47 * MINUTE,
      live: n === 1,
      ...(agent === "claude" ? (n % 2 === 0 ? PERSONAL : WORK) : {}),
    });
  }
  return entries;
}

function entriesFor(projectId: string): readonly DemoExternalEntry[] {
  if (projectId === DEMO_EXTERNAL_PROJECT) return RELAY;
  if (projectId === DEMO_EXTERNAL_LONG_PROJECT) return longList();
  return [];
}

/** The conversations listed for a project, newest first, without `threadId`. */
export function demoExternalSessions(
  projectId: string,
  now: number,
): { sessions: ExternalSession[]; failed: Agent[] } {
  const perAgent = new Map<Agent, number>();
  const sessions: ExternalSession[] = [];
  for (const entry of [...entriesFor(projectId)].sort(
    (a, b) => a.ago - b.ago,
  )) {
    const count = perAgent.get(entry.agent) ?? 0;
    if (count >= EXTERNAL_PER_AGENT) continue;
    perAgent.set(entry.agent, count + 1);
    sessions.push({
      agent: entry.agent,
      nativeId: entry.nativeId,
      title: entry.title,
      updatedAt: now - entry.ago,
      ...(entry.accountId !== undefined ? { accountId: entry.accountId } : {}),
      ...(entry.accountName !== undefined
        ? { accountName: entry.accountName }
        : {}),
      live: entry.live,
    });
  }
  const failed: Agent[] =
    projectId === DEMO_EXTERNAL_LONG_PROJECT ? ["codex"] : [];
  return { sessions, failed };
}

/** The messages a listed conversation holds, oldest first; a few per conversation. */
export function demoExternalMessages(
  session: Pick<ExternalSession, "title">,
): DemoExternalMessage[] {
  return [
    { fromOwner: true, text: session.title },
    {
      fromOwner: false,
      text: "I read the files involved and wrote down a plan. Shall I start with the first step?",
    },
    { fromOwner: true, text: "Yes, go ahead." },
    {
      fromOwner: false,
      text: "Done with the first step. The rest is listed in the plan above.",
    },
  ];
}

/** The engine's notice under an imported thread's earlier messages. */
export function importedNoticeText(agent: Agent): string {
  const name =
    agent === "claude"
      ? "Claude Code"
      : agent === "codex"
        ? "Codex"
        : "Antigravity";
  return `Earlier steps of this session are in ${name}. This thread shows messages only up to here.`;
}
