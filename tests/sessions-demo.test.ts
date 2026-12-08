import test from "node:test";
import assert from "node:assert/strict";
import type { Envelope, ThreadState } from "../shared/sessions";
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
      model: "fake-pro",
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
