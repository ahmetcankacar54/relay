import test from "node:test";
import assert from "node:assert/strict";
import type { Envelope, Item, ThreadState } from "../shared/sessions";
import { createDemoClient } from "../src/sessions/client/demo";
import { SessionsError, type Batch } from "../src/sessions/client/types";

const MAX_OUTPUT = 64 * 1024;

function collectEnvelopes(client: ReturnType<typeof createDemoClient>) {
  const seen: Envelope[] = [];
  const waiters: Array<{
    pred: (env: Envelope) => boolean;
    resolve: (matched: Envelope[]) => void;
    reject: (err: Error) => void;
    timer: ReturnType<typeof setTimeout>;
    from: number;
  }> = [];

  const off = client.subscribe((batch: Batch) => {
    if (!Array.isArray(batch)) return;
    for (const env of batch) {
      seen.push(env);
      for (let i = waiters.length - 1; i >= 0; i--) {
        const w = waiters[i];
        if (w.pred(env)) {
          clearTimeout(w.timer);
          waiters.splice(i, 1);
          w.resolve(seen.slice(w.from));
        }
      }
    }
  });

  function waitFor(
    pred: (env: Envelope) => boolean,
    timeoutMs = 2000,
    from = 0,
  ): Promise<Envelope[]> {
    for (let i = from; i < seen.length; i++) {
      if (pred(seen[i])) return Promise.resolve(seen.slice(from, i + 1));
    }
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        const idx = waiters.findIndex((w) => w.timer === timer);
        if (idx >= 0) waiters.splice(idx, 1);
        reject(
          new Error(
            `timed out waiting for envelope; received ${seen.length} ops`,
          ),
        );
      }, timeoutMs);
      waiters.push({ pred, resolve, reject, timer, from });
    });
  }

  return {
    seen,
    waitFor,
    mark: () => seen.length,
    stop: off,
  };
}

function assertMonotone(
  envs: Envelope[],
  expectedEpoch: string,
  startSeq: number,
  initialPrev = 0,
) {
  let prev = initialPrev;
  for (let i = 0; i < envs.length; i++) {
    assert.equal(envs[i].epoch, expectedEpoch);
    assert.equal(envs[i].seq, startSeq + i);
    assert.equal(envs[i].prev, prev);
    prev = envs[i].seq;
  }
}

test("default demo client seeds two projects and threads across every state", async () => {
  const client = createDemoClient({ stepMs: 0 });
  try {
    const state = await client.call("state.get", {});
    assert.equal(state.projects.length, 2);
    const states = new Set<ThreadState>(state.threads.map((t) => t.state));
    for (const expected of [
      "idle",
      "queued",
      "running",
      "waiting-approval",
      "waiting-input",
      "failed",
      "interrupted",
    ] as const) {
      assert.ok(states.has(expected), `missing seeded state: ${expected}`);
    }
    const { agents } = await client.call("agents.get", {});
    assert.equal(agents.length, 3);
    assert.ok(agents.every((a) => a.available));
  } finally {
    client.shutdown();
  }
});

test("exact op sequence of a simple say turn and monotone cursor order", async () => {
  const client = createDemoClient({ stepMs: 1, seed: false });
  const other = createDemoClient({ stepMs: 1, seed: false });
  const sub = collectEnvelopes(client);
  try {
    const s0 = await client.call("state.get", {});
    assert.equal(s0.cursor.seq, 0);
    assert.ok(s0.cursor.epoch.length > 0);
    const otherState = await other.call("state.get", {});
    assert.notEqual(s0.cursor.epoch, otherState.cursor.epoch);

    const { project } = await client.call("project.add", {
      path: "/tmp/workspace",
    });
    const { thread } = await client.call("thread.create", {
      projectId: project.id,
      agent: "claude",
      model: "opus",
      effort: "medium",
      access: "edit",
    });

    const sent = await client.call("thread.send", {
      id: thread.id,
      clientMsgId: "m-say-1",
      text: "say hello world",
    });
    assert.equal(sent.queued, false);
    assert.equal(sent.message.id, "m-say-1");
    assert.equal(sent.message.state, "started");

    const envs = await sub.waitFor(
      (e) =>
        e.op === "thread-upsert" &&
        e.thread.id === thread.id &&
        e.thread.state === "idle" &&
        e.thread.turn === 1,
    );
    assertMonotone(envs, s0.cursor.epoch, 1);

    const after = await client.call("state.get", {});
    assert.equal(after.cursor.seq, envs[envs.length - 1].seq);

    // Exact 11-op sequence matching crates/relay-agents/tests/engine.rs:
    assert.equal(envs.length, 11);
    assert.equal(envs[0].op, "project-upsert");
    assert.equal(envs[1].op, "thread-upsert");
    assert.equal(envs[1].thread.state, "idle");
    assert.equal(envs[1].thread.turn, 0);

    assert.equal(envs[2].op, "thread-upsert");
    assert.equal(envs[2].thread.state, "running");
    assert.equal(envs[2].thread.turn, 1);
    assert.equal(envs[2].thread.error, undefined);

    assert.equal(envs[3].op, "item-upsert");
    assert.equal(envs[3].item.seq, 1);
    assert.equal(envs[3].item.turn, 1);
    assert.equal(envs[3].item.status, "completed");
    assert.equal(envs[3].item.type, "user-message");
    assert.equal(envs[3].item.text, "say hello world");
    assert.equal(envs[3].item.clientMsgId, "m-say-1");
    const userItemId = envs[3].item.id;

    assert.equal(envs[4].op, "thread-upsert");
    assert.ok(envs[4].thread.nativeId?.startsWith("fake-"));

    assert.equal(envs[5].op, "item-upsert");
    assert.equal(envs[5].item.seq, 2);
    assert.equal(envs[5].item.status, "in-progress");
    assert.equal(envs[5].item.type, "assistant-message");
    assert.equal(envs[5].item.text, "");
    const assistantId = envs[5].item.id;

    assert.equal(envs[6].op, "item-append");
    assert.equal(envs[6].itemId, assistantId);
    assert.equal(envs[6].field, "text");
    assert.equal(envs[6].chunk, "hello");

    assert.equal(envs[7].op, "item-append");
    assert.equal(envs[7].itemId, assistantId);
    assert.equal(envs[7].field, "text");
    assert.equal(envs[7].chunk, " world");

    assert.equal(envs[8].op, "item-upsert");
    assert.equal(envs[8].item.id, assistantId);
    assert.equal(envs[8].item.status, "completed");
    assert.equal(envs[8].item.type, "assistant-message");
    assert.equal(envs[8].item.text, "hello world");

    assert.equal(envs[9].op, "item-upsert");
    assert.equal(envs[9].item.seq, 3);
    assert.equal(envs[9].item.status, "completed");
    assert.equal(envs[9].item.type, "turn-summary");
    assert.equal(envs[9].item.steps, 0);
    assert.deepEqual(envs[9].item.files, []);

    assert.equal(envs[10].op, "thread-upsert");
    assert.equal(envs[10].thread.state, "idle");
    assert.equal(envs[10].thread.unread, true);
    assert.equal(envs[10].thread.error, undefined);

    const opened = await client.call("thread.open", { id: thread.id });
    assert.equal(opened.thread.state, "idle");
    assert.equal(opened.thread.unread, true);
    assert.equal(opened.items.length, 3);
    assert.equal(opened.items[0].id, userItemId);
    assert.equal(opened.items[1].id, assistantId);
    assert.equal(opened.items[2].type, "turn-summary");
  } finally {
    sub.stop();
    client.shutdown();
    other.shutdown();
  }
});

test("approval allow completes turn, double answer rejects, and deny fails with permission class", async () => {
  const client = createDemoClient({ stepMs: 1, seed: false });
  const sub = collectEnvelopes(client);
  try {
    const { project } = await client.call("project.add", { path: "/tmp/app" });
    const { thread: tAllow } = await client.call("thread.create", {
      projectId: project.id,
      agent: "claude",
      access: "ask",
      title: "Approve",
    });

    await client.call("thread.send", {
      id: tAllow.id,
      clientMsgId: "m-ask",
      text: "ask bash\nsay approved ok",
    });

    const waitEnvs = await sub.waitFor(
      (e) =>
        e.op === "thread-upsert" &&
        e.thread.id === tAllow.id &&
        e.thread.state === "waiting-approval",
    );
    const approvalEnv = waitEnvs.find(
      (e) => e.op === "item-upsert" && e.item.type === "approval",
    );
    assert.ok(approvalEnv && approvalEnv.op === "item-upsert");
    assert.equal(approvalEnv.item.status, "in-progress");
    const approvalId = approvalEnv.item.id;

    const mark = sub.mark();
    await client.call("approval.answer", {
      threadId: tAllow.id,
      itemId: approvalId,
      choice: "allow-once",
    });

    const rest = await sub.waitFor(
      (e) =>
        e.op === "thread-upsert" &&
        e.thread.id === tAllow.id &&
        e.thread.state === "idle" &&
        e.thread.turn === 1,
      2000,
      mark,
    );
    assert.ok(
      rest.some(
        (e) =>
          e.op === "item-upsert" &&
          e.item.id === approvalId &&
          e.item.status === "completed" &&
          e.item.type === "approval" &&
          e.item.decision === "allow-once",
      ),
    );
    assert.ok(
      rest.some(
        (e) =>
          e.op === "thread-upsert" &&
          e.thread.id === tAllow.id &&
          e.thread.state === "running",
      ),
    );

    const beforeDouble = (await client.call("state.get", {})).cursor.seq;
    await assert.rejects(
      () =>
        client.call("approval.answer", {
          threadId: tAllow.id,
          itemId: approvalId,
          choice: "deny",
        }),
      (err: unknown) => err instanceof SessionsError && err.code === "invalid",
    );
    assert.equal((await client.call("state.get", {})).cursor.seq, beforeDouble);

    // Deny fails the turn with FailureClass "permission" and never runs subsequent lines.
    const { thread: tDeny } = await client.call("thread.create", {
      projectId: project.id,
      agent: "claude",
      access: "ask",
      title: "Deny",
    });
    const denyMark = sub.mark();
    await client.call("thread.send", {
      id: tDeny.id,
      clientMsgId: "m-deny",
      text: "ask rm\nsay should not run",
    });
    const denyWait = await sub.waitFor(
      (e) =>
        e.op === "thread-upsert" &&
        e.thread.id === tDeny.id &&
        e.thread.state === "waiting-approval",
      2000,
      denyMark,
    );
    const denyApproval = denyWait.find(
      (e) =>
        e.op === "item-upsert" &&
        e.item.threadId === tDeny.id &&
        e.item.type === "approval",
    );
    assert.ok(denyApproval && denyApproval.op === "item-upsert");

    const afterDenyMark = sub.mark();
    await client.call("approval.answer", {
      threadId: tDeny.id,
      itemId: denyApproval.item.id,
      choice: "deny",
    });
    await sub.waitFor(
      (e) =>
        e.op === "thread-upsert" &&
        e.thread.id === tDeny.id &&
        e.thread.state === "failed",
      2000,
      afterDenyMark,
    );

    const openedDeny = await client.call("thread.open", { id: tDeny.id });
    assert.equal(openedDeny.thread.state, "failed");
    assert.equal(openedDeny.thread.error?.class, "permission");
    assert.equal(
      openedDeny.items.some((i) => i.type === "assistant-message"),
      false,
    );
  } finally {
    sub.stop();
    client.shutdown();
  }
});

test("stop during wait and pending approval cancels items and appends stopped notice", async () => {
  const client = createDemoClient({ stepMs: 1, seed: false });
  const sub = collectEnvelopes(client);
  try {
    const { project } = await client.call("project.add", { path: "/tmp/stop" });
    const { thread } = await client.call("thread.create", {
      projectId: project.id,
      agent: "claude",
      access: "edit",
      title: "Stop",
    });

    await client.call("thread.send", {
      id: thread.id,
      clientMsgId: "m-wait",
      text: "wait",
    });
    await sub.waitFor(
      (e) =>
        e.op === "thread-upsert" &&
        e.thread.id === thread.id &&
        e.thread.state === "running" &&
        e.thread.turn === 1,
    );

    const stopMark1 = sub.mark();
    await client.call("thread.stop", { id: thread.id });
    const stopEnvs1 = await sub.waitFor(
      (e) =>
        e.op === "thread-upsert" &&
        e.thread.id === thread.id &&
        e.thread.state === "idle" &&
        e.thread.turn === 1,
      2000,
      stopMark1,
    );
    assert.ok(
      stopEnvs1.some(
        (e) =>
          e.op === "item-upsert" &&
          e.item.type === "notice" &&
          e.item.level === "info" &&
          e.item.code === "stopped",
      ),
    );

    // Stop during pending approval cancels the approval item.
    const askMark = sub.mark();
    await client.call("thread.send", {
      id: thread.id,
      clientMsgId: "m-ask",
      text: "ask bash",
    });
    const askWait = await sub.waitFor(
      (e) =>
        e.op === "thread-upsert" &&
        e.thread.id === thread.id &&
        e.thread.state === "waiting-approval",
      2000,
      askMark,
    );
    const approvalEnv = askWait.find(
      (e) => e.op === "item-upsert" && e.item.type === "approval",
    );
    assert.ok(approvalEnv && approvalEnv.op === "item-upsert");

    const stopMark2 = sub.mark();
    await client.call("thread.stop", { id: thread.id });
    await sub.waitFor(
      (e) =>
        e.op === "thread-upsert" &&
        e.thread.id === thread.id &&
        e.thread.state === "idle" &&
        e.thread.turn === 2,
      2000,
      stopMark2,
    );

    const opened = await client.call("thread.open", { id: thread.id });
    const approvalItem = opened.items.find((i) => i.id === approvalEnv.item.id);
    assert.equal(approvalItem?.status, "cancelled");
  } finally {
    sub.stop();
    client.shutdown();
  }
});

test("queued message auto-starts after completed turn, pauses after failed or stopped, and runs on resume", async () => {
  const client = createDemoClient({ stepMs: 1, seed: false });
  const sub = collectEnvelopes(client);
  try {
    const { project } = await client.call("project.add", {
      path: "/tmp/queue",
    });
    const { thread } = await client.call("thread.create", {
      projectId: project.id,
      agent: "claude",
      access: "edit",
      title: "Queue",
    });

    // 1. Auto-start after completed turn.
    await client.call("thread.send", {
      id: thread.id,
      clientMsgId: "m-1",
      text: "question first?",
    });
    const wait1 = await sub.waitFor(
      (e) =>
        e.op === "thread-upsert" &&
        e.thread.id === thread.id &&
        e.thread.state === "waiting-input",
    );
    const q1 = wait1.find(
      (e) => e.op === "item-upsert" && e.item.type === "question",
    );
    assert.ok(q1 && q1.op === "item-upsert");

    const s2 = await client.call("thread.send", {
      id: thread.id,
      clientMsgId: "m-2",
      text: "say second",
    });
    assert.equal(s2.queued, true);

    // Duplicate send with same clientMsgId changes nothing.
    const dupSeq = (await client.call("state.get", {})).cursor.seq;
    const dup = await client.call("thread.send", {
      id: thread.id,
      clientMsgId: "m-2",
      text: "say overwritten",
    });
    assert.equal(dup.queued, true);
    assert.equal(dup.message.text, "say second");
    assert.equal((await client.call("state.get", {})).cursor.seq, dupSeq);

    const afterQ1 = sub.mark();
    await client.call("question.answer", {
      threadId: thread.id,
      itemId: q1.item.id,
      answer: "yes",
    });
    await sub.waitFor(
      (e) =>
        e.op === "thread-upsert" &&
        e.thread.id === thread.id &&
        e.thread.state === "idle" &&
        e.thread.turn === 2,
      2000,
      afterQ1,
    );

    const openAfter2 = await client.call("thread.open", { id: thread.id });
    assert.equal(openAfter2.queued.length, 0);
    assert.ok(
      openAfter2.items.some(
        (i) => i.type === "assistant-message" && i.text === "second",
      ),
    );

    // 2. After a failed turn, queued messages wait until queue.remove + thread.resume.
    const m3Mark = sub.mark();
    await client.call("thread.send", {
      id: thread.id,
      clientMsgId: "m-3",
      text: "question fail-gate?\nfail usage-limit",
    });
    const wait2 = await sub.waitFor(
      (e) =>
        e.op === "thread-upsert" &&
        e.thread.id === thread.id &&
        e.thread.state === "waiting-input" &&
        e.thread.turn === 3,
      2000,
      m3Mark,
    );
    const q2 = wait2.find(
      (e) => e.op === "item-upsert" && e.item.type === "question",
    );
    assert.ok(q2 && q2.op === "item-upsert");

    assert.equal(
      (
        await client.call("thread.send", {
          id: thread.id,
          clientMsgId: "m-4",
          text: "say drop-me",
        })
      ).queued,
      true,
    );
    assert.equal(
      (
        await client.call("thread.send", {
          id: thread.id,
          clientMsgId: "m-5",
          text: "say resume-me",
        })
      ).queued,
      true,
    );

    const failMark = sub.mark();
    await client.call("question.answer", {
      threadId: thread.id,
      itemId: q2.item.id,
      answer: "yes",
    });
    await sub.waitFor(
      (e) =>
        e.op === "thread-upsert" &&
        e.thread.id === thread.id &&
        e.thread.state === "failed" &&
        e.thread.turn === 3,
      2000,
      failMark,
    );

    const failedOpen = await client.call("thread.open", { id: thread.id });
    assert.equal(failedOpen.thread.error?.class, "usage-limit");
    assert.ok(failedOpen.thread.error?.resetsAt !== undefined);
    assert.deepEqual(
      failedOpen.queued.map((m) => m.id),
      ["m-4", "m-5"],
    );

    await client.call("queue.remove", {
      threadId: thread.id,
      messageId: "m-4",
    });
    await assert.rejects(
      () =>
        client.call("queue.remove", {
          threadId: thread.id,
          messageId: "m-4",
        }),
      (err: unknown) =>
        err instanceof SessionsError && err.code === "not-found",
    );

    const resumeMark = sub.mark();
    await client.call("thread.resume", { id: thread.id });
    await sub.waitFor(
      (e) =>
        e.op === "thread-upsert" &&
        e.thread.id === thread.id &&
        e.thread.state === "idle" &&
        e.thread.turn === 4,
      2000,
      resumeMark,
    );

    const resumedOpen = await client.call("thread.open", { id: thread.id });
    assert.equal(resumedOpen.thread.error, undefined);
    assert.equal(resumedOpen.queued.length, 0);
    assert.ok(
      resumedOpen.items.some(
        (i) => i.type === "assistant-message" && i.text === "resume-me",
      ),
    );

    // 3. After a stopped turn, queued messages also pause until resume.
    const stopQMark = sub.mark();
    await client.call("thread.send", {
      id: thread.id,
      clientMsgId: "m-6",
      text: "wait",
    });
    await sub.waitFor(
      (e) =>
        e.op === "thread-upsert" &&
        e.thread.id === thread.id &&
        e.thread.state === "running" &&
        e.thread.turn === 5,
      2000,
      stopQMark,
    );
    assert.equal(
      (
        await client.call("thread.send", {
          id: thread.id,
          clientMsgId: "m-7",
          text: "say after-stop",
        })
      ).queued,
      true,
    );
    const stopDoneMark = sub.mark();
    await client.call("thread.stop", { id: thread.id });
    await sub.waitFor(
      (e) =>
        e.op === "thread-upsert" &&
        e.thread.id === thread.id &&
        e.thread.state === "idle" &&
        e.thread.turn === 5,
      2000,
      stopDoneMark,
    );
    assert.equal(
      (await client.call("thread.open", { id: thread.id })).queued.length,
      1,
    );

    const resume2Mark = sub.mark();
    await client.call("thread.resume", { id: thread.id });
    await sub.waitFor(
      (e) =>
        e.op === "thread-upsert" &&
        e.thread.id === thread.id &&
        e.thread.state === "idle" &&
        e.thread.turn === 6,
      2000,
      resume2Mark,
    );
  } finally {
    sub.stop();
    client.shutdown();
  }
});

test("script words think, run, edit, big and thread.open paging work as in Rust", async () => {
  const client = createDemoClient({ stepMs: 0, seed: false });
  const sub = collectEnvelopes(client);
  try {
    const { project } = await client.call("project.add", {
      path: "/tmp/scripts",
    });
    const { thread } = await client.call("thread.create", {
      projectId: project.id,
      agent: "codex",
      access: "edit",
      title: "Steps",
    });

    await client.call("thread.send", {
      id: thread.id,
      clientMsgId: "m-steps",
      text: "think deep thought\nrun echo hi\nedit src/main.rs\nplain fallback",
    });
    await sub.waitFor(
      (e) =>
        e.op === "thread-upsert" &&
        e.thread.id === thread.id &&
        e.thread.state === "idle" &&
        e.thread.turn === 1,
    );

    const opened = await client.call("thread.open", { id: thread.id });
    assert.equal(opened.items.length, 6);
    assert.equal(opened.items[1].type, "reasoning");
    assert.equal(opened.items[1].text, "deep thought");
    assert.equal(opened.items[2].type, "tool-call");
    assert.equal(opened.items[2].tool, "command");
    assert.equal(opened.items[2].exitCode, 0);
    assert.equal(opened.items[2].output, "$ echo hi\nrunning...\ndone\n");
    assert.equal(opened.items[3].type, "tool-call");
    assert.equal(opened.items[3].tool, "edit");
    assert.equal(opened.items[3].diffs[0]?.path, "src/main.rs");
    assert.equal(opened.items[4].type, "assistant-message");
    assert.equal(opened.items[4].text, "plain fallback");
    assert.equal(opened.items[5].type, "turn-summary");
    assert.equal(opened.items[5].steps, 2);
    assert.deepEqual(opened.items[5].files, ["src/main.rs"]);

    // Paging with limit + before.
    const page1 = await client.call("thread.open", { id: thread.id, limit: 2 });
    assert.equal(page1.items.length, 2);
    assert.equal(page1.more, true);
    assert.deepEqual(page1.items, opened.items.slice(-2));
    const page2 = await client.call("thread.open", {
      id: thread.id,
      before: page1.items[0].seq,
      limit: 200,
    });
    assert.equal(page2.more, false);
    assert.deepEqual(page2.items, opened.items.slice(0, -2));

    // big 100 caps output at 64 KiB and marks truncated.
    const bigMark = sub.mark();
    await client.call("thread.send", {
      id: thread.id,
      clientMsgId: "m-big",
      text: "big 100",
    });
    await sub.waitFor(
      (e) =>
        e.op === "thread-upsert" &&
        e.thread.id === thread.id &&
        e.thread.state === "idle" &&
        e.thread.turn === 2,
      2000,
      bigMark,
    );
    const openBig = await client.call("thread.open", { id: thread.id });
    const bigTool = openBig.items.find(
      (i) => i.type === "tool-call" && i.title === "big 100",
    );
    assert.ok(bigTool && bigTool.type === "tool-call");
    assert.equal(bigTool.status, "completed");
    assert.equal(bigTool.output?.length, MAX_OUTPUT);
    assert.equal(bigTool.truncated, true);
  } finally {
    sub.stop();
    client.shutdown();
  }
});

test("demo client tracks prev per subscriber independently and works without crypto.randomUUID", async () => {
  const original = crypto.randomUUID;
  Object.defineProperty(crypto, "randomUUID", {
    configurable: true,
    value: undefined,
  });
  const client = createDemoClient({ stepMs: 0, seed: false });
  const subA = collectEnvelopes(client);
  try {
    const { project } = await client.call("project.add", { path: "/tmp/p1" });
    // subA receives seq 1 with prev 0.
    assert.deepEqual(
      subA.seen.map((e) => [e.seq, e.prev]),
      [[1, 0]],
    );

    // subB subscribes after seq 1; its first envelope must carry prev 0 while subA carries prev 1.
    const subB = collectEnvelopes(client);
    try {
      await client.call("thread.create", {
        projectId: project.id,
        agent: "claude",
        access: "read",
      });
      await client.call("project.phone", { id: project.id, on: true });

      assert.deepEqual(
        subA.seen.map((e) => [e.seq, e.prev]),
        [
          [1, 0],
          [2, 1],
          [3, 2],
        ],
      );
      assert.deepEqual(
        subB.seen.map((e) => [e.seq, e.prev]),
        [
          [2, 0],
          [3, 2],
        ],
      );
    } finally {
      subB.stop();
    }
  } finally {
    subA.stop();
    client.shutdown();
    Object.defineProperty(crypto, "randomUUID", {
      configurable: true,
      value: original,
    });
  }
});

const FULL_REFUSAL =
  "The next message asks for full access. Confirm full access again to run it.";
const refusedForFull = (error: unknown) =>
  error instanceof SessionsError &&
  error.code === "invalid" &&
  error.message === FULL_REFUSAL;
const refusedAsChanged = (error: unknown) =>
  error instanceof SessionsError &&
  error.code === "invalid" &&
  error.message === "The waiting message changed; look at it again.";

test("a waiting message that asks for full access: resume needs full, a send behind it is refused and not queued, and it starts by itself after a completed turn", async () => {
  const client = createDemoClient({ stepMs: 1, seed: false });
  const sub = collectEnvelopes(client);
  try {
    const { project } = await client.call("project.add", {
      path: "/tmp/full",
    });
    const { thread } = await client.call("thread.create", {
      projectId: project.id,
      agent: "claude",
      access: "edit",
      title: "Full",
    });

    // A full-access message waits behind a running turn; the turn is stopped.
    await client.call("thread.send", {
      id: thread.id,
      clientMsgId: "m-wait",
      text: "wait",
    });
    await sub.waitFor(
      (e) =>
        e.op === "thread-upsert" &&
        e.thread.id === thread.id &&
        e.thread.state === "running",
    );
    const queuedFull = await client.call("thread.send", {
      id: thread.id,
      clientMsgId: "m-full",
      text: "say full ran",
      options: { access: "full" },
    });
    assert.equal(queuedFull.queued, true);
    const stopMark = sub.mark();
    await client.call("thread.stop", { id: thread.id });
    await sub.waitFor(
      (e) =>
        e.op === "thread-upsert" &&
        e.thread.id === thread.id &&
        e.thread.state === "idle",
      2000,
      stopMark,
    );

    // A new message would start the waiting one: refused, and nothing is queued.
    await assert.rejects(
      client.call("thread.send", {
        id: thread.id,
        clientMsgId: "m-after",
        text: "say after",
      }),
      refusedForFull,
    );
    let opened = await client.call("thread.open", { id: thread.id });
    assert.deepEqual(
      opened.queued.map((m) => m.id),
      ["m-full"],
    );

    // Resume without the confirmation is refused, and so is one that names no message or
    // another one; confirmed for the waiting message, it runs.
    await assert.rejects(
      client.call("thread.resume", { id: thread.id }),
      refusedForFull,
    );
    await assert.rejects(
      client.call("thread.resume", { id: thread.id, full: true }),
      refusedForFull,
    );
    await assert.rejects(
      client.call("thread.resume", {
        id: thread.id,
        full: true,
        messageId: "m-other",
      }),
      refusedAsChanged,
    );
    const resumeMark = sub.mark();
    await client.call("thread.resume", {
      id: thread.id,
      full: true,
      messageId: queuedFull.message.id,
    });
    await sub.waitFor(
      (e) =>
        e.op === "item-upsert" &&
        e.item.threadId === thread.id &&
        e.item.type === "assistant-message" &&
        e.item.status === "completed" &&
        e.item.text === "full ran",
      2000,
      resumeMark,
    );
    opened = await client.call("thread.open", { id: thread.id });
    assert.equal(opened.queued.length, 0);

    // Without a stop in between, a waiting full-access message starts by itself.
    const autoMark = sub.mark();
    await client.call("thread.send", {
      id: thread.id,
      clientMsgId: "m-first",
      text: "say one two three four",
    });
    const auto = await client.call("thread.send", {
      id: thread.id,
      clientMsgId: "m-auto-full",
      text: "say auto full ran",
      options: { access: "full" },
    });
    assert.equal(auto.queued, true);
    await sub.waitFor(
      (e) =>
        e.op === "item-upsert" &&
        e.item.threadId === thread.id &&
        e.item.type === "assistant-message" &&
        e.item.status === "completed" &&
        e.item.text === "auto full ran",
      2000,
      autoMark,
    );
  } finally {
    sub.stop();
    client.shutdown();
  }
});

test("the seeded stopped thread waits with a full-access message: resume and a new send are refused until it is confirmed", async () => {
  const client = createDemoClient({ stepMs: 0 });
  try {
    const opened = await client.call("thread.open", {
      id: "demo-thread-full-waiting",
    });
    assert.equal(opened.thread.state, "interrupted");
    assert.equal(opened.queued[0]?.options.access, "full");
    await assert.rejects(
      client.call("thread.resume", { id: "demo-thread-full-waiting" }),
      refusedForFull,
    );
    await assert.rejects(
      client.call("thread.send", {
        id: "demo-thread-full-waiting",
        clientMsgId: "m-new",
        text: "say new",
      }),
      refusedForFull,
    );
    await client.call("thread.resume", {
      id: "demo-thread-full-waiting",
      full: true,
      messageId: opened.queued[0].id,
    });
    const after = await client.call("thread.open", {
      id: "demo-thread-full-waiting",
    });
    assert.equal(after.queued.length, 0);
    assert.equal(after.thread.state, "running");
  } finally {
    client.shutdown();
  }
});

test("ask edit and ask edits wait with approvals that carry diffs, plain ask carries none, and a seeded thread waits with an edit", async () => {
  const client = createDemoClient({ stepMs: 1 });
  const sub = collectEnvelopes(client);
  try {
    const seeded = await client.call("thread.open", {
      id: "demo-thread-approval",
    });
    assert.ok(
      seeded.items.some(
        (i) =>
          i.type === "approval" &&
          i.status === "in-progress" &&
          (i.diffs?.length ?? 0) > 0,
      ),
      "a seeded approval waits with a file change",
    );

    const { project } = await client.call("project.add", { path: "/tmp/ask" });
    const approvals: Item[] = [];
    for (const word of ["ask edit", "ask edits", "ask bash"]) {
      const { thread } = await client.call("thread.create", {
        projectId: project.id,
        agent: "claude",
        access: "ask",
        title: word,
      });
      const mark = sub.mark();
      await client.call("thread.send", {
        id: thread.id,
        clientMsgId: `m-${word}`,
        text: word,
      });
      const envs = await sub.waitFor(
        (e) =>
          e.op === "thread-upsert" &&
          e.thread.id === thread.id &&
          e.thread.state === "waiting-approval",
        2000,
        mark,
      );
      const env = envs.find(
        (e) => e.op === "item-upsert" && e.item.type === "approval",
      );
      assert.ok(env && env.op === "item-upsert");
      approvals.push(env.item);
      await client.call("thread.stop", { id: thread.id });
    }

    const [edit, edits, bash] = approvals.map((item) => {
      assert.ok(item.type === "approval");
      return item;
    });
    assert.equal(edit.tool, "Edit");
    assert.equal(edit.diffs?.length, 1);
    assert.match(
      edit.detail,
      /"file_path": "\/tmp\/ask\/src\/sessions\/lib\/retry\.ts"/,
    );
    assert.match(edit.detail, /"replace_all": false/);
    const diff = edit.diffs![0];
    const lines = diff.patch.split("\n");
    assert.ok(lines.length > 40, "long enough to scroll in the card");
    assert.ok(lines.includes("\\ No newline at end of file"));
    assert.equal(
      diff.added,
      lines.filter((l) => l.startsWith("+") && !l.startsWith("+++")).length,
    );
    assert.equal(edits.diffs?.length, 3);
    assert.deepEqual(bash.diffs, [], "an action that changes no file's text");
    assert.equal(bash.detail, "Allow bash?");
  } finally {
    sub.stop();
    client.shutdown();
  }
});

test("external.list answers the relay project's conversations, a long list with Codex failed for storefront, and nothing elsewhere", async () => {
  const client = createDemoClient({ stepMs: 0 });
  try {
    const relay = await client.call("external.list", {
      projectId: "demo-project-relay",
    });
    assert.deepEqual(relay.failed, []);
    assert.equal(relay.sessions.length, 5);
    assert.deepEqual(
      new Set(relay.sessions.map((s) => s.agent)),
      new Set(["claude", "codex", "antigravity"]),
    );
    const times = relay.sessions.map((s) => s.updatedAt);
    assert.deepEqual(
      times,
      [...times].sort((a, b) => b - a),
      "newest first",
    );
    const here = relay.sessions.filter((s) => s.threadId);
    assert.equal(here.length, 1);
    assert.equal(here[0].threadId, "demo-thread-idle");
    assert.equal(here[0].nativeId, "demo-native-1");
    assert.equal(relay.sessions.filter((s) => s.live).length, 1);
    for (const session of relay.sessions) {
      assert.equal(
        session.accountId !== undefined,
        session.agent === "claude",
        "only Claude names an account",
      );
    }

    const storefront = await client.call("external.list", {
      projectId: "demo-project-storefront",
    });
    assert.deepEqual(storefront.failed, ["codex"]);
    assert.ok(storefront.sessions.length > 40);
    assert.ok(storefront.sessions.every((s) => s.agent !== "codex"));

    const { project } = await client.call("project.add", {
      path: "/tmp/elsewhere",
    });
    assert.deepEqual(
      await client.call("external.list", { projectId: project.id }),
      { sessions: [], failed: [] },
    );
    await assert.rejects(
      client.call("external.list", { projectId: "nope" }),
      (error: unknown) =>
        error instanceof SessionsError && error.code === "not-found",
    );
  } finally {
    client.shutdown();
  }
});

test("thread.import creates the thread with its messages and the notice, refuses a second import, an unknown one and a device", async () => {
  const client = createDemoClient({ stepMs: 0 });
  const device = createDemoClient({ stepMs: 0, desktop: false });
  const sub = collectEnvelopes(client);
  try {
    assert.equal(client.desktop, true);
    assert.equal(device.desktop, false);
    const { sessions } = await client.call("external.list", {
      projectId: "demo-project-relay",
    });
    const notes = sessions.find((s) => s.nativeId === "ext-claude-notes")!;
    const { thread } = await client.call("thread.import", {
      projectId: "demo-project-relay",
      agent: notes.agent,
      nativeId: notes.nativeId,
      accountId: notes.accountId,
    });
    assert.equal(thread.nativeId, "ext-claude-notes");
    assert.equal(thread.title, notes.title);
    assert.equal(thread.accountId, "demo-account-work");
    assert.equal(thread.accountName, "Work");
    assert.equal(thread.access, "ask");
    assert.equal(thread.state, "idle");
    assert.equal(thread.turn, 0);
    await sub.waitFor(
      (env) => env.op === "thread-upsert" && env.thread.id === thread.id,
    );

    const opened = await client.call("thread.open", { id: thread.id });
    assert.deepEqual(
      opened.items.map((item) => item.type),
      [
        "user-message",
        "assistant-message",
        "user-message",
        "assistant-message",
        "notice",
      ],
    );
    assert.ok(opened.items.every((item) => item.turn === 0));
    assert.ok(opened.items.every((item) => item.status === "completed"));
    const notice = opened.items.at(-1)!;
    assert.ok(notice.type === "notice");
    assert.equal(notice.code, "imported");
    assert.equal(
      notice.text,
      "Earlier steps of this session are in Claude Code. This thread shows messages only up to here.",
    );

    // Listed again, it carries the thread; a second import is refused and names it.
    const again = await client.call("external.list", {
      projectId: "demo-project-relay",
    });
    assert.equal(
      again.sessions.find((s) => s.nativeId === "ext-claude-notes")?.threadId,
      thread.id,
    );
    await assert.rejects(
      client.call("thread.import", {
        projectId: "demo-project-relay",
        agent: "claude",
        nativeId: "ext-claude-notes",
        accountId: "demo-account-work",
      }),
      (error: unknown) =>
        error instanceof SessionsError &&
        error.code === "invalid" &&
        error.message.includes(thread.id),
    );
    // The same id under another account is not the conversation listed: not found.
    await assert.rejects(
      client.call("thread.import", {
        projectId: "demo-project-relay",
        agent: "claude",
        nativeId: "ext-claude-notes",
        accountId: "demo-account-personal",
      }),
      (error: unknown) =>
        error instanceof SessionsError && error.code === "not-found",
    );
    await assert.rejects(
      client.call("thread.import", {
        projectId: "demo-project-relay",
        agent: "codex",
        nativeId: "not-listed",
      }),
      (error: unknown) =>
        error instanceof SessionsError && error.code === "not-found",
    );
    for (const call of [
      () => device.call("external.list", { projectId: "demo-project-relay" }),
      () =>
        device.call("thread.import", {
          projectId: "demo-project-relay",
          agent: "codex",
          nativeId: "ext-codex-flaky",
        }),
    ]) {
      await assert.rejects(
        call(),
        (error: unknown) =>
          error instanceof SessionsError && error.code === "forbidden",
      );
    }
  } finally {
    sub.stop();
    client.shutdown();
    device.shutdown();
  }
});

/** The demo's sample session that gave work, and what its last delegation says. */
const GIVER = "demo-thread-delegating";
type Work = Extract<Item, { type: "delegation" }>;

test("a seeded session gave work to two others: its conversation has each piece as it ended, and their conversations have it too", async () => {
  const client = createDemoClient({ stepMs: 0 });
  try {
    const { threads } = await client.call("state.get", {});
    const subs = threads.filter((t) => t.parentId === GIVER);
    assert.deepEqual(
      subs.map((t) => t.agent),
      ["codex", "antigravity"],
    );
    const { items } = await client.call("thread.open", { id: GIVER });
    const works = items.filter((i): i is Work => i.type === "delegation");
    assert.deepEqual(
      works.map((w) => [w.childId, w.status, w.continued]),
      [
        [subs[0].id, "completed", false],
        [subs[1].id, "completed", false],
        [subs[0].id, "completed", true],
      ],
    );
    for (const work of works) {
      assert.ok(work.updatedAt > work.createdAt);
      const child = await client.call("thread.open", { id: work.childId });
      const texts = child.items.map((i) => ("text" in i ? i.text : ""));
      assert.ok(texts.includes(work.task) && texts.includes(work.answer!));
    }
  } finally {
    client.shutdown();
  }
});

test("a message with the word delegate gives work to a sub-session, a second one goes on with the same, and its end is the item's", async () => {
  const client = createDemoClient({ stepMs: 0, seed: false });
  const seen = collectEnvelopes(client);
  const send = async (id: string, text: string) => {
    const from = seen.mark();
    await client.call("thread.send", { id, clientMsgId: `m${from}`, text });
    await seen.waitFor(
      (e) =>
        e.op === "thread-upsert" &&
        e.thread.id === id &&
        e.thread.state === "idle",
      2000,
      from,
    );
    const { items } = await client.call("thread.open", { id });
    return items.filter((i): i is Work => i.type === "delegation").at(-1)!;
  };
  try {
    const { project } = await client.call("project.add", { path: "/tmp/shop" });
    const { thread } = await client.call("thread.create", {
      projectId: project.id,
      agent: "claude",
      access: "full",
    });
    const first = await send(thread.id, "delegate the coupon field");
    assert.equal(first.status, "completed");
    assert.equal(first.title, "The coupon field");
    assert.equal(first.agent, "codex");
    assert.equal(first.continued, false);
    assert.match(first.answer!, /tests pass/);

    const failed = await send(thread.id, "Delegate the totals\nfail provider");
    assert.equal(failed.childId, first.childId);
    assert.equal(failed.continued, true);
    assert.equal(failed.status, "failed");
    assert.equal(failed.answer, "Provider error");

    const { threads } = await client.call("state.get", {});
    const sub = threads.find((t) => t.id === first.childId)!;
    assert.equal(threads.length, 2);
    assert.equal(sub.parentId, thread.id);
    assert.equal(sub.turn, 2);
    assert.notEqual(sub.access, "full");
    // A sub-session gives no work on: there the word is a message as any other.
    await send(sub.id, "delegate this");
    assert.equal((await client.call("state.get", {})).threads.length, 2);
  } finally {
    seen.stop();
    client.shutdown();
  }
});

test("Stop on the session that waits for its work stops the sub-session; archiving and removing take its sub-sessions along", async () => {
  const client = createDemoClient({ stepMs: 0 });
  const seen = collectEnvelopes(client);
  try {
    await client.call("thread.send", {
      id: GIVER,
      clientMsgId: "m1",
      text: "delegate the empty cart\nask Bash",
    });
    await seen.waitFor(
      (e) =>
        e.op === "thread-upsert" &&
        e.thread.parentId === GIVER &&
        e.thread.state === "waiting-approval",
    );
    await client.call("thread.stop", { id: GIVER });
    const ops = await seen.waitFor(
      (e) =>
        e.op === "item-upsert" &&
        e.item.type === "delegation" &&
        e.item.status === "cancelled",
    );
    assert.ok(ops.length > 0);
    const state = async () =>
      (await client.call("state.get", {})).threads.filter(
        (t) => t.id === GIVER || t.parentId === GIVER,
      );
    assert.deepEqual(
      (await state()).map((t) => t.state),
      ["idle", "idle", "idle"],
    );

    await client.call("thread.update", { id: GIVER, archived: true });
    assert.equal((await state()).length, 0);
    await client.call("thread.update", { id: GIVER, archived: false });
    assert.equal((await state()).length, 3);
    const from = seen.mark();
    await client.call("thread.remove", { id: GIVER });
    assert.equal((await state()).length, 0);
    assert.equal(
      seen.seen.slice(from).filter((e) => e.op === "thread-remove").length,
      3,
    );
  } finally {
    seen.stop();
    client.shutdown();
  }
});
