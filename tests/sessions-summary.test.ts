// What a session's header says of its folder: the branch and the counts, and when they are read.
import assert from "node:assert/strict";
import test from "node:test";
import type { Changes, ChangesSummary, Thread } from "../shared/sessions";
import type { SessionsClient } from "../src/sessions/client/types";
import {
  createChangesController,
  withoutThreadChanges,
  type ChangesSlice,
} from "../src/sessions/store/changes";
import {
  SUMMARY_DELAY_MS,
  SUMMARY_REFRESH_MS,
  summaryOf,
} from "../src/sessions/store/summary";

const summary = (more: Partial<ChangesSummary> = {}): ChangesSummary => ({
  repository: true,
  branch: "main",
  files: 1,
  untracked: 0,
  added: 20,
  removed: 1,
  truncated: false,
  ...more,
});

const whole = (more: Partial<Changes> = {}): Changes => ({
  repository: true,
  hidden: false,
  branch: "main",
  files: [
    { path: "a.ts", status: "modified", added: 3, removed: 2 },
    { path: "b.ts", status: "added", added: 4, removed: 0 },
    { path: "logo.png", status: "modified" },
    { path: "new.ts", status: "untracked" },
  ],
  diff: "",
  truncated: false,
  ...more,
});

const thread = (id: string, more: Partial<Thread> = {}): Thread => ({
  id,
  projectId: "p1",
  agent: "claude",
  title: id,
  access: "edit",
  state: "idle",
  unread: false,
  pinned: false,
  archived: false,
  turn: 1,
  createdAt: 0,
  updatedAt: 0,
  ...more,
});

/** The controller on a state, a clock and a client the test drives. */
function setup(threads = [thread("t1"), thread("t2"), thread("t3")]) {
  let state: ChangesSlice = {
    threads,
    changes: {},
    changesOpen: {},
    summaries: {},
  };
  let now = 1_000_000;
  let timers: { at: number; run: () => void }[] = [];
  const asked: {
    method: string;
    threadId: string;
    answer: (result: ChangesSummary | Changes) => Promise<void>;
    fail: () => Promise<void>;
  }[] = [];
  const settled = () => new Promise<void>((resolve) => setImmediate(resolve));
  const client = {
    call: (method: string, params: { threadId: string }) =>
      new Promise((resolve, reject) => {
        asked.push({
          method,
          threadId: params.threadId,
          answer: (result) => (resolve(result), settled()),
          fail: () => (reject(new Error("offline")), settled()),
        });
      }),
  } as unknown as SessionsClient;
  const changes = createChangesController({
    client,
    clock: {
      now: () => now,
      setTimeout: (run, ms) => {
        const timer = { at: now + ms, run };
        timers.push(timer);
        return timer;
      },
      clearTimeout: (handle) => {
        timers = timers.filter((timer) => timer !== handle);
      },
    },
    getState: () => state,
    setState: (next) => {
      state = next;
    },
    live: () => true,
  });
  let seq = 0;
  const envelope = () => ({ epoch: "e", prev: seq, seq: (seq += 1) });
  return {
    changes,
    asked,
    known: (id = "t1") => state.summaries[id],
    state: () => state,
    set: (next: ChangesSlice) => {
      state = next;
    },
    calls: () => asked.map((call) => `${call.method} ${call.threadId}`),
    advance(ms: number) {
      now += ms;
      const due = timers.filter((timer) => timer.at <= now);
      timers = timers.filter((timer) => timer.at > now);
      for (const timer of due) timer.run();
    },
    pending: () => timers.length,
    open(id: string) {
      state = { ...state, openThreadId: id };
      changes.threadOpened(id);
    },
    /** The thread as the engine sends it, and the store after applying it. */
    turn(id: string, more: Partial<Thread>) {
      const before = state;
      const next = { ...thread(id), ...more };
      changes.observe(
        { ...envelope(), op: "thread-upsert", thread: next },
        before,
      );
      state = {
        ...state,
        threads: state.threads.map((t) => (t.id === id ? next : t)),
      };
      changes.flush();
    },
    edited(id: string, step: string) {
      changes.observe(
        {
          ...envelope(),
          op: "item-upsert",
          item: {
            id: step,
            threadId: id,
            seq,
            turn: 1,
            status: "completed",
            type: "tool-call",
            tool: "edit",
            title: "Edit",
            truncated: false,
            diffs: [],
            createdAt: 0,
            updatedAt: 0,
          },
        },
        state,
      );
      changes.flush();
    },
  };
}

test("a whole answer in short: lines of what git tracks, new files apart, nothing for a folder that is not read", () => {
  assert.deepEqual(summaryOf(whole()), {
    repository: true,
    branch: "main",
    files: 3,
    untracked: 1,
    added: 7,
    removed: 2,
    truncated: false,
  });
  for (const unread of [
    whole({ hidden: true, files: [] }),
    whole({ repository: false, files: [] }),
  ]) {
    const short = summaryOf(unread);
    assert.equal(short.repository, false);
    assert.equal(short.branch, undefined);
    assert.equal(short.files + short.untracked, 0);
  }
});

test("a session's folder is read a moment after it is opened, and only the one that stays open", async () => {
  const run = setup();
  run.open("t1");
  run.advance(SUMMARY_DELAY_MS - 1);
  run.open("t2");
  run.open("t3");
  assert.deepEqual(run.calls(), []);
  run.advance(SUMMARY_DELAY_MS);
  assert.deepEqual(run.calls(), ["changes.summary t3"]);
  await run.asked[0].answer(summary());
  assert.deepEqual(run.known("t3"), summary());
  assert.equal(run.pending(), 0, "nothing is left to run");
});

test("a turn that ends is read at once, also when a read was on its way; edits and a window looked at again at most every 10 s", async () => {
  const run = setup([thread("t1", { state: "running" })]);
  run.open("t1");
  run.advance(SUMMARY_DELAY_MS);
  await run.asked[0].answer(summary({ files: 0, added: 0, removed: 0 }));

  run.edited("t1", "e1");
  run.edited("t1", "e2");
  run.changes.lookedAt();
  assert.equal(run.asked.length, 1, "not yet");
  run.advance(SUMMARY_REFRESH_MS - 1);
  assert.equal(run.asked.length, 1);
  run.advance(1);
  assert.equal(run.asked.length, 2, "one read for all of it");

  // The turn ends while that read runs: it may have missed the last edit.
  run.edited("t1", "e3");
  run.turn("t1", { state: "idle" });
  assert.equal(run.asked.length, 2);
  await run.asked[1].answer(summary({ added: 5 }));
  assert.equal(run.known()?.added, 5);
  assert.equal(run.asked.length, 3, "read again at once");
  await run.asked[2].answer(summary({ added: 9 }));
  assert.equal(run.known()?.added, 9);

  // Another session's turn is not the header's to read.
  run.turn("t1", { state: "running" });
  run.set({ ...run.state(), openThreadId: "t2" });
  run.turn("t1", { state: "idle" });
  assert.equal(run.asked.length, 3);
});

test("with the panel open its whole answer says it, and nothing is read twice", async () => {
  const run = setup();
  run.open("t1");
  run.changes.setOpen("t1", true);
  run.advance(SUMMARY_DELAY_MS);
  assert.deepEqual(run.calls(), ["changes.get t1"]);
  await run.asked[0].answer(whole());
  assert.deepEqual(run.known(), summaryOf(whole()));

  run.changes.lookedAt();
  run.turn("t1", { state: "running" });
  run.turn("t1", { state: "idle" });
  assert.deepEqual(run.calls(), ["changes.get t1", "changes.get t1"]);
  await run.asked[1].answer(whole());

  // Closed, the next read comes when the last answer is old enough.
  run.changes.setOpen("t1", false);
  assert.equal(run.asked.length, 2);
  run.advance(SUMMARY_REFRESH_MS);
  assert.equal(run.calls().at(-1), "changes.summary t1");
});

test("of two reads on their way the header says the one begun later, whichever answers last", async () => {
  // The panel opens while the header's own read runs: its whole answer is the newer one.
  const opening = setup();
  opening.open("t1");
  opening.advance(SUMMARY_DELAY_MS);
  opening.changes.setOpen("t1", true);
  assert.deepEqual(opening.calls(), ["changes.summary t1", "changes.get t1"]);
  const newer = whole({ branch: "relay/new" });
  await opening.asked[1].answer(newer);
  await opening.asked[0].answer(summary({ added: 99 }));
  assert.deepEqual(opening.known(), summaryOf(newer));

  // An older one that fails takes nothing away.
  const failing = setup();
  failing.open("t1");
  failing.advance(SUMMARY_DELAY_MS);
  failing.changes.setOpen("t1", true);
  await failing.asked[1].answer(newer);
  await failing.asked[0].fail();
  assert.deepEqual(failing.known(), summaryOf(newer));

  // The panel closes while its read runs: the header's own is the newer one now.
  const closing = setup();
  closing.open("t1");
  closing.changes.setOpen("t1", true);
  closing.changes.setOpen("t1", false);
  closing.advance(SUMMARY_DELAY_MS);
  assert.deepEqual(closing.calls(), ["changes.get t1", "changes.summary t1"]);
  await closing.asked[1].answer(summary({ branch: "relay/new", added: 9 }));
  await closing.asked[0].answer(whole());
  assert.deepEqual(closing.known(), summary({ branch: "relay/new", added: 9 }));
  assert.equal(closing.state().changes.t1.status, "ready", "the panel has it");
  // It says nothing of when the header was last read.
  closing.advance(SUMMARY_REFRESH_MS);
  closing.changes.lookedAt();
  assert.equal(closing.asked.length, 3);
});

test("a restore or a commit takes the counts away at once, keeps the branch, and an answer from before it is dropped", async () => {
  const run = setup();
  run.open("t1");
  run.advance(SUMMARY_DELAY_MS);
  await run.asked[0].answer(summary({ branch: "relay/fix" }));

  run.advance(SUMMARY_REFRESH_MS);
  run.changes.lookedAt();
  assert.equal(run.asked.length, 2, "a read is on its way");
  run.turn("t1", { restore: { turn: 1, at: 5 } });
  assert.deepEqual(
    run.known(),
    summary({ branch: "relay/fix", files: 0, added: 0, removed: 0 }),
  );
  assert.equal(run.asked.length, 3, "read again at once");
  await run.asked[1].answer(summary({ added: 99 }));
  assert.equal(run.known()?.added, 0, "the late answer is dropped");
  await run.asked[2].answer(summary({ branch: "relay/fix", added: 2 }));
  assert.equal(run.known()?.added, 2);

  // `commit.apply` goes the same way.
  run.changes.invalidate("t1");
  assert.equal(run.known()?.added, 0);
  assert.equal(run.asked.length, 4);

  // Missed in a gap, while the first read of all was on its way: that one is of before it too.
  const first = setup();
  first.open("t1");
  first.advance(SUMMARY_DELAY_MS);
  const before = first.state();
  const restored = thread("t1", { restore: { turn: 1, at: 5 } });
  first.set({ ...before, threads: [restored, ...before.threads.slice(1)] });
  first.changes.resynced(before);
  assert.equal(first.asked.length, 2, "read again at once");
  await first.asked[0].answer(summary({ added: 99 }));
  assert.equal(first.known(), undefined, "the late answer is dropped");
  await first.asked[1].answer(summary({ added: 2 }));
  assert.equal(first.known()?.added, 2);
});

test("an answer for a session that is not there any more is not kept, one for a session that is being opened is", async () => {
  const run = setup();
  run.open("t1");
  run.advance(SUMMARY_DELAY_MS);
  // Another is opened, and a snapshot lacks the first (archived elsewhere, say).
  run.open("t2");
  run.set({ ...run.state(), threads: [thread("t2")] });
  await run.asked[0].answer(summary());
  assert.deepEqual(run.state().summaries, {});

  // An archived one that a search found: the list does not hold it, nor has the engine sent it yet.
  run.open("t9");
  run.advance(SUMMARY_DELAY_MS);
  await run.asked[1].answer(summary({ branch: "old" }));
  assert.deepEqual(run.known("t9"), summary({ branch: "old" }));
});

test("a read that fails says nothing more; a deleted copy is not read, and a removed session leaves nothing", async () => {
  const run = setup();
  run.open("t1");
  run.advance(SUMMARY_DELAY_MS);
  await run.asked[0].answer(summary());
  run.turn("t1", { state: "running" });
  run.turn("t1", { state: "idle" });
  await run.asked[1].fail();
  assert.equal(run.known(), undefined);

  const worktree = { path: "/c", branch: "relay/fix", base: "a" };
  run.turn("t2", { worktree: { ...worktree, removed: true } });
  run.open("t2");
  run.advance(SUMMARY_DELAY_MS + SUMMARY_REFRESH_MS);
  assert.equal(run.asked.length, 2);

  run.open("t3");
  run.changes.forget("t3");
  run.advance(SUMMARY_DELAY_MS);
  assert.equal(run.asked.length, 2, "its read never starts");
  const held = { ...run.state(), summaries: { t3: summary(), t1: summary() } };
  assert.deepEqual(Object.keys(withoutThreadChanges(held, "t3").summaries), [
    "t1",
  ]);
  run.changes.dispose();
  assert.equal(run.pending(), 0);
});
