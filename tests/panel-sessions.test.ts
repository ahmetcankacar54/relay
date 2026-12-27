import test from "node:test";
import assert from "node:assert/strict";
import { act, createElement, type ReactElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import {
  PanelSessions,
  PanelSessionsView,
  SUMMARY_REFETCH_MS,
  useSessionsSummary,
  type SummaryClock,
} from "../src/panel/PanelSessions";
import {
  demoSessionsSummary,
  demoSummaryMayChange,
} from "../src/sessions/client/demo-summary";
import { RelayContext, type Relay } from "../src/data/relay-context";
import { I18nContext } from "../src/data/i18n";
import type { Project, Thread, ThreadState } from "../shared/sessions";
import type { SessionsSummary, SessionsSummaryRow } from "../shared/types";
import { fakeDom } from "./fake-dom";
import { i18nValue } from "./i18n";

const NOW = Date.parse("2026-11-18T09:30:00Z");
const MIN = 60_000;
const ID1 = "0f1e2d3c4b5a69788796a5b4c3d2e1f0";
const ID2 = "aaaaaaaabbbbbbbbccccccccdddddddd";

const row = (
  threadId: string,
  patch: Partial<SessionsSummaryRow> = {},
): SessionsSummaryRow => ({
  threadId,
  agent: "codex",
  project: "relay",
  title: "Fix the build",
  state: "waiting-approval",
  since: NOW - 5 * MIN,
  ...patch,
});

const summary = (
  patch: Partial<Extract<SessionsSummary, { available: true }>> = {},
): SessionsSummary => ({
  available: true,
  waiting: 0,
  stuck: 0,
  unread: 0,
  running: 0,
  rows: [],
  more: 0,
  ...patch,
});

const view = (value: SessionsSummary | undefined, locale: "en" | "tr" = "en") =>
  renderToStaticMarkup(
    createElement(
      I18nContext.Provider,
      { value: i18nValue(locale) },
      createElement(PanelSessionsView, {
        summary: value,
        now: NOW,
        onOpen() {},
        onMore() {},
      }),
    ),
  );

test("the panel's sessions are hidden while not available, not yet read, or when every count is 0", () => {
  assert.equal(view(undefined), "");
  assert.equal(view({ available: false }), "");
  assert.equal(view(summary()), "");
});

test("the counts line says each non-zero count with the Sessions page's marks", () => {
  const html = view(summary({ waiting: 2, stuck: 1, running: 3 }));
  assert.match(html, /data-slot="panel-sessions"/);
  assert.match(html, />Sessions</);
  const counts = html.slice(
    html.indexOf('data-slot="panel-sessions-counts"'),
    html.indexOf("</p>"),
  );
  assert.match(counts, /bg-warn[^>]*><\/span>2 need you/);
  assert.match(counts, /bg-crit[^>]*><\/span>1 failed/);
  assert.match(counts, /data-slot="session-spinner"[^>]*><\/span>3 working/);
  assert.doesNotMatch(counts, /unread/);
  // One of each, and the unread count with the page's unread dot.
  const one = view(summary({ waiting: 1, unread: 4 }));
  assert.match(one, /1 needs you/);
  assert.match(one, /bg-brand[^>]*><\/span>4 unread/);
  assert.doesNotMatch(one, /failed|working/);
  // Only running or only unread still shows the section, with no rows.
  assert.match(view(summary({ running: 1 })), /1 working/);
  assert.doesNotMatch(view(summary({ running: 1 })), /panel-session-row/);
  assert.match(view(summary({ waiting: 1 }), "tr"), /1 seni bekliyor/);
});

test("each row shows its state, title, agent, project, how long ago and an Open for that session", () => {
  const html = view(
    summary({
      waiting: 2,
      stuck: 1,
      rows: [
        row(ID1, { title: "Run database migration" }),
        row(ID2, {
          title: "  ",
          state: "waiting-input",
          agent: "claude",
          project: "",
          since: NOW - 3 * 3_600_000,
        }),
        row("cccccccccccccccccccccccccccccccc", {
          state: "failed",
          agent: "antigravity",
          since: NOW - 10_000,
        }),
      ],
    }),
  );
  const rows = html.split('data-slot="panel-session-row"').slice(1);
  assert.equal(rows.length, 3);
  // The full title is the tooltip of the cut one; the details are Agent · Project · time.
  assert.match(rows[0], /data-state-mark="waiting-approval"/);
  assert.match(
    rows[0],
    /title="Run database migration"[^>]*>Run database migration</,
  );
  assert.match(rows[0], />Codex · relay · 5m</);
  assert.match(rows[0], /aria-label="Open Run database migration"[^>]*>Open</);
  // An empty title is worded; a session with no project name leaves it out.
  assert.match(rows[1], /data-state-mark="waiting-input"/);
  assert.match(rows[1], />Untitled session</);
  assert.match(rows[1], />Claude · 3h</);
  assert.match(rows[1], /aria-label="Open Untitled session"/);
  assert.match(rows[2], /data-state-mark="failed"/);
  assert.match(rows[2], />Antigravity · relay · now</);
  // Every control is a button; no "more" without more.
  assert.equal(html.match(/<button/g)?.length, 3);
  assert.doesNotMatch(html, /more in Sessions/);
});

test("more sessions than the panel lists add one button that names how many", () => {
  const html = view(
    summary({ waiting: 7, rows: [ID1, ID2].map((id) => row(id)), more: 5 }),
  );
  assert.match(html, /<button[^>]*>\+5 more in Sessions<\/button>/);
  assert.match(
    view(summary({ waiting: 7, rows: [row(ID1)], more: 5 }), "tr"),
    /Oturumlar’da \+5 daha/,
  );
});

type Node = {
  tagName: string;
  attributes: Map<string, string>;
  childNodes: Node[];
};
const all = (n: Node): Node[] => [n, ...n.childNodes.flatMap(all)];
const wait = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

/** A panel API that answers `answers` in turn and lets the test show, hide and report changes. */
function fakeApi(answers: SessionsSummary[]) {
  const calls = { summary: 0, open: [] as string[], pages: [] as unknown[] };
  let visibility: ((shown: boolean) => void) | undefined;
  let changed: (() => void) | undefined;
  const api = {
    sessionsSummary: async () => {
      const answer = answers[Math.min(calls.summary, answers.length - 1)];
      calls.summary += 1;
      return answer;
    },
    onPanelVisibility: (callback: (shown: boolean) => void) => {
      visibility = callback;
      return () => (visibility = undefined);
    },
    onSessionsSummaryChanged: (callback: () => void) => {
      changed = callback;
      return () => (changed = undefined);
    },
    openSessionThread: async (id: string) => void calls.open.push(id),
    openPage: async (...args: unknown[]) => void calls.pages.push(args),
  };
  return {
    api,
    calls,
    show: (shown: boolean) => visibility?.(shown),
    change: () => changed?.(),
    listening: () => visibility !== undefined && changed !== undefined,
  };
}

async function mount(el: ReactElement, run: (root: Node) => Promise<void>) {
  const dom = fakeDom();
  dom.install();
  try {
    const { createRoot } = await import("react-dom/client");
    const root = createRoot(dom.container as unknown as Element);
    await act(async () => root.render(el));
    await run(dom.container as unknown as Node);
    await act(async () => root.unmount());
  } finally {
    dom.uninstall();
  }
}

const relayWith = (api: object) =>
  ({
    api,
    report: async (fn: () => Promise<unknown>) => {
      await fn();
    },
  }) as unknown as Relay;

test("Open passes the session's id, and the more button opens the Sessions page", async () => {
  const fake = fakeApi([
    summary({
      waiting: 6,
      rows: [row(ID1), row(ID2, { title: "Second" })],
      more: 4,
    }),
  ]);
  const dom = fakeDom();
  dom.install();
  try {
    const { createRoot } = await import("react-dom/client");
    const root = createRoot(dom.container as unknown as Element);
    await act(async () =>
      root.render(
        createElement(
          I18nContext.Provider,
          { value: i18nValue("en") },
          createElement(
            RelayContext.Provider,
            { value: relayWith(fake.api) },
            createElement(PanelSessions, { now: NOW }),
          ),
        ),
      ),
    );
    const buttons = () =>
      all(dom.container as unknown as Node).filter(
        (n) => n.tagName === "button",
      );
    const open = buttons().find(
      (n) => n.attributes.get("aria-label") === "Open Second",
    );
    assert.ok(open);
    await act(async () => dom.dispatch(open, "click", { detail: 1 }));
    assert.deepEqual(fake.calls.open, [ID2]);
    // React writes a lone text child as textContent, which the fake DOM does not keep: the one
    // link-styled button is "more".
    const more = buttons().find(
      (n) => n.attributes.get("data-variant") === "link",
    );
    assert.ok(more);
    await act(async () => dom.dispatch(more, "click", { detail: 1 }));
    assert.deepEqual(fake.calls.pages, [["oturumlar"]]);
    await act(async () => root.unmount());
    assert.equal(
      fake.listening(),
      false,
      "the unmount let go of both listeners",
    );
  } finally {
    dom.uninstall();
  }
});

test("the summary is read when the page loads, each time the panel is shown, and on a change the app reports", async () => {
  const waiting = summary({ waiting: 1, rows: [row(ID1)] });
  // The owner answered: the row leaves.
  const answered = summary({ running: 1 });
  const fake = fakeApi([waiting, waiting, answered, answered]);
  const el = createElement(
    I18nContext.Provider,
    { value: i18nValue("en") },
    createElement(
      RelayContext.Provider,
      { value: relayWith(fake.api) },
      createElement(PanelSessions, { now: NOW }),
    ),
  );
  await mount(el, async (root) => {
    const rows = () =>
      all(root).filter(
        (n) => n.attributes.get("data-slot") === "panel-session-row",
      ).length;
    assert.equal(fake.calls.summary, 1, "read once as the page loads");
    assert.equal(rows(), 1);
    // Shown: read at once.
    await act(async () => {
      await wait(SUMMARY_REFETCH_MS + 30);
      fake.show(true);
    });
    assert.equal(fake.calls.summary, 2);
    // A change the app reports is read, a moment later at most.
    await act(async () => {
      fake.change();
      fake.change();
      await wait(SUMMARY_REFETCH_MS + 30);
    });
    assert.equal(fake.calls.summary, 3);
    assert.equal(rows(), 0);
    assert.ok(
      all(root).some(
        (n) => n.attributes.get("data-slot") === "panel-sessions-counts",
      ),
    );
  });
});

/** Time the test moves by hand, with the timers it runs when they are due. */
function manualClock(start = 1_000) {
  let now = start;
  let next = 0;
  const timers = new Map<number, { at: number; run: () => void }>();
  const clock: SummaryClock = {
    now: () => now,
    setTimeout: (run, ms) => {
      next += 1;
      timers.set(next, { at: now + ms, run });
      return next;
    },
    clearTimeout: (handle) => void timers.delete(handle as number),
  };
  return {
    clock,
    pending: () => timers.size,
    advance(ms: number) {
      const end = now + ms;
      for (;;) {
        const due = [...timers.entries()]
          .filter(([, t]) => t.at <= end)
          .sort(([, a], [, b]) => a.at - b.at)[0];
        if (!due) break;
        timers.delete(due[0]);
        now = due[1].at;
        due[1].run();
      }
      now = end;
    },
  };
}

/** The hook alone, with a hand-moved clock. */
async function mountHook(
  fake: ReturnType<typeof fakeApi>,
  clock: SummaryClock,
  run: () => Promise<void>,
) {
  function Probe() {
    useSessionsSummary(fake.api, clock);
    return null;
  }
  await mount(createElement(Probe), run);
}

test("every change the app reports is read, even when the panel never heard it was shown", async () => {
  const fake = fakeApi([summary()]);
  const time = manualClock();
  await mountHook(fake, time.clock, async () => {
    assert.equal(fake.calls.summary, 1, "read once as the page loads");
    // No show event reached the page (it subscribed too late): a change is still read.
    time.advance(SUMMARY_REFETCH_MS);
    await act(async () => fake.change());
    assert.equal(fake.calls.summary, 2, "read at once: none for a while");
    time.advance(SUMMARY_REFETCH_MS * 4);
    await act(async () => fake.change());
    assert.equal(fake.calls.summary, 3);
    // Shown: read at once, as before.
    await act(async () => fake.show(true));
    assert.equal(fake.calls.summary, 4);
  });
});

test(`a burst of changes is read at most every ${SUMMARY_REFETCH_MS} ms, with one read after the last`, async () => {
  const fake = fakeApi([summary()]);
  const time = manualClock();
  await mountHook(fake, time.clock, async () => {
    assert.equal(fake.calls.summary, 1);
    // A change every 50 ms for a second: a debounce would never read until it stopped.
    for (let ms = 0; ms < 1_000; ms += 50) {
      await act(async () => fake.change());
      time.advance(50);
    }
    // 1,000 ms in steps of 150 ms: the reads keep coming during the burst.
    assert.ok(
      fake.calls.summary >= 1 + 6 && fake.calls.summary <= 1 + 8,
      String(fake.calls.summary),
    );
    const during = fake.calls.summary;
    // The last change is read once more after the burst, and then nothing is due.
    time.advance(SUMMARY_REFETCH_MS);
    assert.equal(fake.calls.summary, during + 1);
    assert.equal(time.pending(), 0);
    time.advance(SUMMARY_REFETCH_MS * 3);
    assert.equal(fake.calls.summary, during + 1);
  });
});

const thread = (
  id: string,
  state: ThreadState,
  updatedAt: number,
  patch: Partial<Thread> = {},
): Thread =>
  ({
    id,
    projectId: "p1",
    agent: "codex",
    title: `Thread ${id}`,
    access: "ask",
    state,
    unread: false,
    pinned: false,
    archived: false,
    turn: 1,
    createdAt: 1,
    updatedAt,
    ...patch,
  }) as Thread;

test("the preview reads its summary from the demo engine as the app does", () => {
  const projects = [
    {
      id: "p1",
      path: "/Users/demo/relay",
      name: "relay",
      phone: false,
      createdAt: 1,
    },
  ] as Project[];
  const threads = [
    thread("f-old", "failed", 5),
    thread("w-old", "waiting-input", 5),
    thread("f-new", "failed", 50),
    thread("w-new", "waiting-approval", 50),
    thread("w-b", "waiting-approval", 20),
    thread("w-a", "waiting-input", 20),
    thread("run", "running", 99),
    thread("q", "queued", 1),
    thread("u1", "idle", 1, { unread: true }),
    thread("u2", "interrupted", 1, { unread: true }),
    thread("u3", "failed", 1, { unread: true, archived: true }),
    thread("read", "idle", 1),
    thread("arch", "waiting-input", 1, { archived: true }),
  ];
  const got = demoSessionsSummary(projects, threads);
  assert.ok(got.available);
  assert.deepEqual(
    [got.waiting, got.stuck, got.unread, got.running, got.more],
    [4, 2, 2, 2, 1],
  );
  assert.deepEqual(
    got.rows.map((r) => r.threadId),
    ["w-new", "w-a", "w-b", "w-old", "f-new"],
  );
  assert.deepEqual(got.rows[0], {
    threadId: "w-new",
    agent: "codex",
    project: "relay",
    title: "Thread w-new",
    state: "waiting-approval",
    since: 50,
  });
  // Only a resync or a thread or project change can change it.
  assert.equal(demoSummaryMayChange({ resync: true }), true);
  assert.equal(
    demoSummaryMayChange([
      {
        epoch: "e",
        seq: 1,
        prev: 0,
        op: "item-append",
        threadId: "t",
        itemId: "i",
        field: "text",
        chunk: "x",
      },
    ]),
    false,
  );
  assert.equal(
    demoSummaryMayChange([
      { epoch: "e", seq: 1, prev: 0, op: "thread-remove", id: "t" },
    ]),
    true,
  );
});

test("a sub-session counts in the summary only while it waits for the owner", () => {
  const sub = { parentId: "p" };
  const got = demoSessionsSummary(
    [],
    [
      thread("p", "running", 9),
      thread("works", "running", 8, sub),
      thread("failed", "failed", 7, sub),
      thread("done", "idle", 6, { ...sub, unread: true }),
      thread("asks", "waiting-approval", 5, sub),
      thread("gone", "waiting-input", 4, { ...sub, archived: true }),
    ],
  );
  assert.ok(got.available);
  assert.deepEqual(
    [got.waiting, got.stuck, got.unread, got.running, got.more],
    [1, 0, 0, 1, 0],
  );
  assert.deepEqual(
    got.rows.map((r) => r.threadId),
    ["asks"],
  );
});
