import assert from "node:assert/strict";
import test from "node:test";
import type { Project, Thread } from "../shared/sessions";
import {
  loadClosedProjects,
  saveClosedProjects,
} from "../src/sessions/lib/closed-projects";
import {
  arrangeList,
  hiddenMark,
  listedAgents,
  type ArrangeListInput,
} from "../src/sessions/lib/threads";

const project = (id: string, more: Partial<Project> = {}): Project => ({
  id,
  path: `/work/${id}`,
  name: id,
  createdAt: 0,
  phone: false,
  ...more,
});

let clock = 1_000;
const thread = (
  id: string,
  projectId: string,
  more: Partial<Thread> = {},
): Thread => ({
  id,
  projectId,
  agent: "claude",
  title: id,
  access: "edit",
  state: "idle",
  unread: false,
  pinned: false,
  archived: false,
  turn: 1,
  createdAt: 0,
  // Each one older than the last, so a list is in the order it is written in.
  updatedAt: (clock -= 1),
  ...more,
});

const many = (projectId: string, count: number) =>
  Array.from({ length: count }, (_, n) =>
    thread(`${projectId}-${n + 1}`, projectId),
  );

const arrange = (input: Partial<ArrangeListInput>) =>
  arrangeList({
    projects: [],
    threads: [],
    query: "",
    untitled: "Untitled",
    filter: {},
    closed: new Set(),
    unfolded: new Set(),
    openThreadId: undefined,
    ...input,
  });
const ids = (threads: readonly Thread[]) => threads.map((t) => t.id);

test("what waits for the owner stands first, from every project, and is listed once", () => {
  const list = arrange({
    projects: [project("relay"), project("shop")],
    threads: [
      thread("idle", "relay"),
      thread("asks", "shop", { state: "waiting-input" }),
      thread("pinned", "relay", { pinned: true }),
      thread("pinned-asks", "relay", {
        pinned: true,
        state: "waiting-approval",
      }),
    ],
  });
  assert.deepEqual(ids(list.waiting), ["asks", "pinned-asks"]);
  assert.deepEqual(ids(list.pinned), ["pinned"]);
  assert.deepEqual(
    list.groups.map((g) => [g.project.id, ids(g.shown), g.elsewhere]),
    [
      ["relay", ["idle"], true],
      ["shop", [], true],
    ],
  );
  assert.deepEqual(list.orderedIds, ["asks", "pinned-asks", "pinned", "idle"]);
  assert.deepEqual(list.visibleIds, list.orderedIds);
});

test("an open project shows its first five sessions and says how many more; one more alone is just shown", () => {
  const projects = [project("relay")];
  const twelve = arrange({ projects, threads: many("relay", 12) }).groups[0];
  assert.equal(twelve.shown.length, 5);
  assert.equal(twelve.hidden.length, 7);
  assert.equal(twelve.folds, true);

  const six = arrange({ projects, threads: many("relay", 6) }).groups[0];
  assert.equal(six.shown.length, 6);
  assert.equal(six.hidden.length, 0);
  assert.equal(six.folds, false);

  const all = arrange({
    projects,
    threads: many("relay", 12),
    unfolded: new Set(["relay"]),
  });
  assert.equal(all.groups[0].shown.length, 12);
  assert.equal(all.groups[0].folds, true, "it can show less again");
  assert.equal(all.visibleIds.length, 12);
});

test("the open session is always listed: under a closed project, and past the first five", () => {
  const projects = [project("relay"), project("shop")];
  const threads = [...many("relay", 12), ...many("shop", 3)];
  const list = arrange({
    projects,
    threads,
    closed: new Set(["shop"]),
    openThreadId: "shop-3",
  });
  assert.deepEqual(ids(list.groups[1].shown), ["shop-3"]);
  assert.deepEqual(ids(list.groups[1].hidden), ["shop-1", "shop-2"]);
  assert.equal(list.groups[1].closed, true);

  const folded = arrange({ projects, threads, openThreadId: "relay-9" });
  assert.deepEqual(ids(folded.groups[0].shown).slice(-2), [
    "relay-5",
    "relay-9",
  ]);
  assert.equal(folded.groups[0].hidden.length, 6);
  // The keys that go to the next session walk what is listed; the palette and the next session
  // after an archived one know them all.
  assert.equal(folded.visibleIds.length, 6 + 3);
  assert.equal(folded.orderedIds.length, 12 + 3);
});

test("words and a filter show every match, whatever is closed or folded, and only the projects that have one", () => {
  const projects = [project("relay"), project("shop"), project("empty")];
  const threads = [
    ...many("relay", 12),
    thread("codex-1", "shop", { agent: "codex" }),
    thread("codex-2", "shop", { agent: "codex", unread: true }),
    thread("asks", "relay", { state: "waiting-approval" }),
  ];
  const closed = new Set(["relay", "shop"]);
  const found = arrange({ projects, threads, closed, query: "relay-" });
  assert.deepEqual(
    found.groups.map((g) => [g.project.id, g.shown.length, g.closed, g.folds]),
    [["relay", 12, false, false]],
  );
  assert.deepEqual(ids(found.waiting), [], "words leave out what waits too");

  const codex = arrange({
    projects,
    threads,
    closed,
    filter: { agent: "codex" },
  });
  assert.deepEqual(
    codex.groups.map((g) => [g.project.id, ids(g.shown)]),
    [["shop", ["codex-1", "codex-2"]]],
  );
  assert.deepEqual(ids(codex.waiting), ["asks"], "a filter hides no waiting");

  const unread = arrange({ projects, threads, filter: { state: "unread" } });
  assert.deepEqual(unread.visibleIds, ["asks", "codex-2"]);
  const none = arrange({
    projects,
    threads,
    filter: { agent: "antigravity", state: "failed" },
  });
  assert.equal(none.matches, 0);
});

test("the filter offers every agent with a session listed, and the one it is set to", () => {
  const own = [thread("a", "p1"), thread("b", "p1")];
  assert.deepEqual(listedAgents(own), ["claude"]);
  // An archived session a search found, or a message's, may be the only one of its agent.
  const found = thread("old", "p1", { agent: "codex", archived: true });
  assert.deepEqual(listedAgents([found, ...own]), ["claude", "codex"]);
  // Set to an agent that is no longer listed: its row stays, or nothing would say what is chosen.
  assert.deepEqual(listedAgents(own, "antigravity"), ["claude", "antigravity"]);
  assert.deepEqual(listedAgents([]), []);
});

test("what a closed project hides is said by its most telling mark: a failure not seen yet, then unread, then working", () => {
  const p = "relay";
  const failedUnseen = thread("f", p, { state: "failed", unread: true });
  const failedSeen = thread("s", p, { state: "failed" });
  const unread = thread("u", p, { unread: true });
  const working = thread("w", p, { state: "running" });
  assert.equal(hiddenMark([working, unread, failedUnseen]), "failed");
  assert.equal(hiddenMark([working, unread, failedSeen]), "unread");
  assert.equal(hiddenMark([failedSeen, working]), "working");
  assert.equal(hiddenMark([failedSeen, thread("i", p)]), undefined);
});

test("closed projects are remembered; what is stored and cannot be read closes nothing", () => {
  const kept = new Map<string, string>();
  const storage = {
    getItem: (key: string) => kept.get(key) ?? null,
    setItem: (key: string, value: string) => void kept.set(key, value),
  } as unknown as Storage;
  assert.deepEqual([...loadClosedProjects(storage)], []);
  saveClosedProjects(new Set(["shop", "relay"]), storage);
  assert.deepEqual([...loadClosedProjects(storage)].sort(), ["relay", "shop"]);
  const [key] = kept.keys();
  for (const bad of ["{", '"relay"', "[1,null]", "null"]) {
    kept.set(key, bad);
    assert.deepEqual([...loadClosedProjects(storage)], []);
  }
});
