// The demo's seed: two projects and threads in every state (idle, waiting for an approval and
// a question, running, failed, interrupted, queued, archived, with images, with sub-sessions), as
// a first run of the page shows them.

import type {
  ApprovalChoice,
  ItemKind,
  Message,
  Project,
  Thread,
} from "../../../shared/sessions";
import { DEMO_MODEL } from "./demo-agents";
import { demoMigrationApproval } from "./demo-approvals";
import { parkTurn, type ActiveTurn, type DemoState } from "./demo-engine";
import { demoTallPicture, demoWidePicture } from "./demo-images";
import type { DemoRecords } from "./demo-records";
import type { DemoTurns } from "./demo-turn";

export function seedDemoData(
  s: DemoState,
  records: DemoRecords,
  turns: DemoTurns,
): void {
  const {
    projects,
    threads,
    itemsByThread,
    messagesById,
    queuedByThread,
    running,
    attachments,
  } = s;
  const { appendItem } = records;
  const { waitStep, streamText, finishTurn } = turns;
  const now = Date.now();
  const pRelay: Project = {
    id: "demo-project-relay",
    path: "/Users/demo/projects/relay",
    name: "relay",
    phone: true,
    createdAt: now - 86_400_000,
  };
  const pStorefront: Project = {
    id: "demo-project-storefront",
    path: "/Users/demo/projects/storefront",
    name: "storefront",
    phone: false,
    createdAt: now - 43_200_000,
  };
  projects.set(pRelay.id, pRelay);
  projects.set(pStorefront.id, pStorefront);

  const addThread = (t: Thread) => {
    threads.set(t.id, t);
    itemsByThread.set(t.id, []);
    queuedByThread.set(t.id, []);
  };

  // 1. Idle (completed) thread with rich items and markdown.
  addThread({
    id: "demo-thread-idle",
    projectId: pRelay.id,
    agent: "claude",
    accountId: "demo-account-personal",
    accountName: "Personal",
    nativeId: "demo-native-1",
    title: "Add sessions client and store",
    model: DEMO_MODEL.claude,
    effort: "medium",
    access: "edit",
    state: "idle",
    unread: false,
    pinned: true,
    archived: false,
    turn: 1,
    createdAt: now - 3_600_000,
    updatedAt: now - 120_000,
  });
  appendItem(
    "demo-thread-idle",
    1,
    {
      type: "user-message",
      text: "Wire up the sessions store and run the checks.",
      attachments: [],
      clientMsgId: "seed-msg-1",
    },
    "completed",
    false,
  );
  appendItem(
    "demo-thread-idle",
    1,
    {
      type: "reasoning",
      text: "Checking the wire cursor rules before writing the store.",
      truncated: false,
    },
    "completed",
    false,
  );
  appendItem(
    "demo-thread-idle",
    1,
    {
      type: "tool-call",
      tool: "command",
      title: "npm test",
      input: "npm test",
      output: "$ npm test\nAll tests passed.\n",
      truncated: false,
      exitCode: 0,
      diffs: [],
    },
    "completed",
    false,
  );
  appendItem(
    "demo-thread-idle",
    1,
    {
      type: "tool-call",
      tool: "edit",
      title: "edit src/sessions/store/index.ts",
      input: "src/sessions/store/index.ts",
      truncated: false,
      diffs: [
        {
          path: "src/sessions/store/index.ts",
          patch:
            "--- a/src/sessions/store/index.ts\n+++ b/src/sessions/store/index.ts\n@@ -1 +1 @@\n-old\n+new\n",
          added: 1,
          removed: 1,
          exact: true,
        },
      ],
    },
    "completed",
    false,
  );
  appendItem(
    "demo-thread-idle",
    1,
    {
      type: "assistant-message",
      text: [
        "## Sessions client and store",
        "",
        "The client, store, and live subscription loop are wired up and all checks pass:",
        "",
        "- Envelopes apply in cursor order and trigger a resync if the epoch changes or a `prev` gap appears.",
        "- Pending messages reconcile by `clientMsgId` as soon as the persisted user item arrives.",
        "- Model and account lists cache per agent so a slow provider never blocks the others.",
        "",
        "| Layer | Module | Responsibility |",
        "| --- | --- | --- |",
        "| Transport | `src/sessions/client/tauri.ts` | Bridges Tauri calls and parses `ApiError` |",
        "| State | `src/sessions/store/store.ts` | Holds projects, threads, items, and caches |",
        "| View | `src/sessions/view/ThreadView.tsx` | Renders the timeline and composer pickers |",
        "",
        "```ts",
        "export function modelsCacheKey(agent: Agent, accountId?: string): string {",
        '  return `${agent}:${accountId ?? ""}`;',
        "}",
        "```",
      ].join("\n"),
      truncated: false,
    },
    "completed",
    false,
  );
  appendItem(
    "demo-thread-idle",
    1,
    {
      type: "turn-summary",
      durationMs: 4200,
      steps: 2,
      files: ["src/sessions/store/index.ts"],
    },
    "completed",
    false,
  );

  // 2. Waiting-approval thread (interactive in preview).
  addThread({
    id: "demo-thread-approval",
    projectId: pRelay.id,
    agent: "claude",
    accountId: "demo-account-personal",
    accountName: "Personal",
    nativeId: "demo-native-2",
    title: "Run database migration",
    model: DEMO_MODEL.claude,
    effort: "high",
    access: "ask",
    state: "waiting-approval",
    unread: false,
    pinned: false,
    archived: false,
    turn: 1,
    createdAt: now - 1_800_000,
    updatedAt: now - 60_000,
  });
  appendItem(
    "demo-thread-approval",
    1,
    {
      type: "user-message",
      text: "Apply the latest SQLite migration.",
      attachments: [],
      clientMsgId: "seed-msg-2",
    },
    "completed",
    false,
  );
  appendItem(
    "demo-thread-approval",
    1,
    {
      type: "approval",
      tool: "read",
      detail: "migrations/004.sql",
      diffs: [],
      options: [
        { id: "allow-once", choice: "allow-once" },
        { id: "deny", choice: "deny" },
      ],
      decision: "allow-once",
    },
    "completed",
    false,
  );
  // The agent asks to rewrite the migration, then to run it: two approvals wait at once.
  const migration = demoMigrationApproval(pRelay.path);
  const seedEditApproval = appendItem(
    "demo-thread-approval",
    1,
    {
      type: "approval",
      tool: migration.tool,
      detail: migration.detail,
      diffs: migration.diffs,
      options: [
        { id: "allow-once", choice: "allow-once" },
        { id: "allow-session", choice: "allow-session" },
        { id: "deny", choice: "deny" },
      ],
    },
    "in-progress",
    false,
  );
  const seedApproval = appendItem(
    "demo-thread-approval",
    1,
    {
      type: "approval",
      tool: "bash",
      detail: "sqlite3 relay.db < migrations/004.sql",
      diffs: [],
      options: [
        { id: "allow-once", choice: "allow-once" },
        { id: "allow-session", choice: "allow-session" },
        { id: "deny", choice: "deny" },
      ],
    },
    "in-progress",
    false,
  );
  s.nextToken += 1;
  const approvalActive: ActiveTurn = {
    token: s.nextToken,
    threadId: "demo-thread-approval",
    turn: 1,
    messageId: "seed-msg-2",
    startedAt: now - 60_000,
    stopped: false,
    timers: new Set(),
    stopWaiters: new Set(),
    itemIds: [seedEditApproval.id, seedApproval.id],
    pendingApprovals: new Map(),
    pendingQuestions: new Map(),
  };
  // A deny or a stop ends the turn; the turn completes once both are allowed.
  const settleSeedApproval =
    (tool: string) => (choice: ApprovalChoice | null) => {
      void waitStep(approvalActive).then((interrupted) => {
        if (choice === null || interrupted) {
          finishTurn("demo-thread-approval", approvalActive.token, {
            kind: "interrupted",
          });
        } else if (choice === "deny") {
          finishTurn("demo-thread-approval", approvalActive.token, {
            kind: "failed",
            failure: {
              class: "permission",
              text: `Permission denied for ${tool}`,
            },
          });
        } else if (approvalActive.pendingApprovals.size === 0) {
          streamText(approvalActive, "Migration applied cleanly.", false);
          finishTurn("demo-thread-approval", approvalActive.token, {
            kind: "completed",
          });
        }
      });
    };
  approvalActive.pendingApprovals.set(
    seedEditApproval.id,
    settleSeedApproval(migration.tool),
  );
  approvalActive.pendingApprovals.set(
    seedApproval.id,
    settleSeedApproval("bash"),
  );
  running.set("demo-thread-approval", approvalActive);

  // 3. Waiting-input thread (interactive in preview).
  addThread({
    id: "demo-thread-question",
    projectId: pRelay.id,
    agent: "codex",
    nativeId: "demo-native-3",
    title: "Choose cache backend",
    model: DEMO_MODEL.codex,
    access: "edit",
    state: "waiting-input",
    unread: false,
    pinned: false,
    archived: false,
    turn: 1,
    createdAt: now - 900_000,
    updatedAt: now - 45_000,
  });
  appendItem(
    "demo-thread-question",
    1,
    {
      type: "user-message",
      text: "Add a response cache for usage queries.",
      attachments: [],
      clientMsgId: "seed-msg-3",
    },
    "completed",
    false,
  );
  appendItem(
    "demo-thread-question",
    1,
    {
      type: "question",
      prompt: "How long should cached usage readings stay fresh?",
      choices: [],
      answer: "5 minutes",
    },
    "completed",
    false,
  );
  const seedQuestion = appendItem(
    "demo-thread-question",
    1,
    {
      type: "question",
      prompt: "Which cache backend should I use?",
      choices: ["SQLite", "In-memory"],
    },
    "in-progress",
    false,
  );
  s.nextToken += 1;
  const questionActive: ActiveTurn = {
    token: s.nextToken,
    threadId: "demo-thread-question",
    turn: 1,
    messageId: "seed-msg-3",
    startedAt: now - 45_000,
    stopped: false,
    timers: new Set(),
    stopWaiters: new Set(),
    itemIds: [seedQuestion.id],
    pendingApprovals: new Map(),
    pendingQuestions: new Map(),
  };
  questionActive.pendingQuestions.set(seedQuestion.id, (answer) => {
    void waitStep(questionActive).then((interrupted) => {
      if (answer === null || interrupted) {
        finishTurn("demo-thread-question", questionActive.token, {
          kind: "interrupted",
        });
      } else {
        streamText(questionActive, `Configured ${answer} cache.`, false);
        finishTurn("demo-thread-question", questionActive.token, {
          kind: "completed",
        });
      }
    });
  });
  running.set("demo-thread-question", questionActive);

  // 4. Running thread (parked until Stop so preview stays deterministic).
  addThread({
    id: "demo-thread-running",
    projectId: pRelay.id,
    agent: "antigravity",
    nativeId: "demo-native-4",
    title: "Scan workspace diagnostics",
    model: DEMO_MODEL.antigravity,
    access: "auto",
    state: "running",
    unread: false,
    pinned: false,
    archived: false,
    turn: 1,
    createdAt: now - 600_000,
    updatedAt: now - 15_000,
  });
  appendItem(
    "demo-thread-running",
    1,
    {
      type: "user-message",
      text: "Run workspace checks and report warnings.",
      attachments: [],
      clientMsgId: "seed-msg-4",
    },
    "completed",
    false,
  );
  const seedRunningTool = appendItem(
    "demo-thread-running",
    1,
    {
      type: "tool-call",
      tool: "command",
      title: "cargo test --workspace",
      input: "cargo test --workspace",
      output: "$ cargo test --workspace\nrunning...\n",
      truncated: false,
      diffs: [],
    },
    "in-progress",
    false,
  );
  const runningActive = parkTurn(
    s,
    threads.get("demo-thread-running")!,
    finishTurn,
  );
  runningActive.messageId = "seed-msg-4";
  runningActive.startedAt = now - 15_000;
  runningActive.itemIds.push(seedRunningTool.id);

  // 5. Unread idle thread in second project.
  addThread({
    id: "demo-thread-unread",
    projectId: pStorefront.id,
    agent: "codex",
    nativeId: "demo-native-5",
    title: "Review checkout layout",
    model: DEMO_MODEL.codex,
    access: "read",
    state: "idle",
    unread: true,
    pinned: false,
    archived: false,
    turn: 1,
    createdAt: now - 7_200_000,
    updatedAt: now - 300_000,
    // Its turn left a development server and a watcher running.
    backgroundCommands: 2,
  });
  appendItem(
    "demo-thread-unread",
    1,
    {
      type: "user-message",
      text: "Check spacing on the checkout summary.",
      attachments: [],
      clientMsgId: "seed-msg-5",
    },
    "completed",
    false,
  );
  appendItem(
    "demo-thread-unread",
    1,
    {
      type: "assistant-message",
      text: "The summary rows align cleanly down to 390 px with no horizontal overflow.",
      truncated: false,
    },
    "completed",
    false,
  );

  // 6. Failed threads covering usage-limit, signed-out, and transport errors.
  addThread({
    id: "demo-thread-failed",
    projectId: pStorefront.id,
    agent: "claude",
    accountId: "demo-account-work",
    accountName: "Work",
    title: "Generate product copy",
    model: DEMO_MODEL.claude,
    access: "edit",
    state: "failed",
    unread: false,
    pinned: false,
    archived: false,
    error: {
      class: "usage-limit",
      text: "Usage limit reached",
      resetsAt: now + 3_600_000,
    },
    turn: 1,
    createdAt: now - 5_400_000,
    updatedAt: now - 900_000,
  });
  appendItem(
    "demo-thread-failed",
    1,
    {
      type: "user-message",
      text: "Draft copy for the seasonal bundle.",
      attachments: [],
      clientMsgId: "seed-msg-6",
    },
    "completed",
    false,
  );

  // In the relay project, so that storefront holds no more than a project shows at first.
  addThread({
    id: "demo-thread-signed-out",
    projectId: pRelay.id,
    agent: "claude",
    accountId: "demo-account-work",
    accountName: "Work",
    title: "Summarize release notes",
    model: DEMO_MODEL.claude,
    access: "read",
    state: "failed",
    unread: false,
    pinned: false,
    archived: false,
    error: {
      class: "signed-out",
      text: "Signed out",
    },
    turn: 1,
    createdAt: now - 5_200_000,
    updatedAt: now - 840_000,
  });
  appendItem(
    "demo-thread-signed-out",
    1,
    {
      type: "user-message",
      text: "Summarize the changes since the last tag.",
      attachments: [],
      clientMsgId: "seed-msg-6b",
    },
    "completed",
    false,
  );

  addThread({
    id: "demo-thread-transport",
    projectId: pRelay.id,
    agent: "codex",
    title: "Check IPC reconnection",
    model: DEMO_MODEL.codex,
    access: "edit",
    state: "failed",
    unread: false,
    pinned: false,
    archived: false,
    error: {
      class: "transport",
      text: "Agent process exited unexpectedly.",
    },
    turn: 1,
    createdAt: now - 5_000_000,
    updatedAt: now - 780_000,
  });
  appendItem(
    "demo-thread-transport",
    1,
    {
      type: "user-message",
      text: "say Reconnected after retry.",
      attachments: [],
      clientMsgId: "seed-msg-6c",
    },
    "completed",
    false,
  );

  // 7. Interrupted thread: two finished turns that edited files, then a third that was stopped. It
  // runs in a working copy (demo-worktree.ts), so its messages offer Undo from here
  // (demo-restore.ts); no message of it waits, which would refuse that (T10).
  addThread({
    id: "demo-thread-interrupted",
    projectId: pStorefront.id,
    agent: "claude",
    accountId: "demo-account-personal",
    accountName: "Personal",
    title: "Refactor cart reducer",
    model: DEMO_MODEL.claude,
    access: "edit",
    state: "interrupted",
    unread: false,
    pinned: false,
    archived: false,
    turn: 3,
    createdAt: now - 4_800_000,
    updatedAt: now - 1_200_000,
  });
  const cartTurn = (
    turn: number,
    text: string,
    edits: Array<{ path: string; patch: string }>,
    reply: string,
  ) => {
    appendItem(
      "demo-thread-interrupted",
      turn,
      {
        type: "user-message",
        text,
        attachments: [],
        clientMsgId: `seed-msg-7-${turn}`,
      },
      "completed",
      false,
    );
    for (const edit of edits) {
      const lines = edit.patch.split("\n");
      appendItem(
        "demo-thread-interrupted",
        turn,
        {
          type: "tool-call",
          tool: "edit",
          title: `edit ${edit.path}`,
          input: edit.path,
          truncated: false,
          diffs: [
            {
              path: edit.path,
              patch: edit.patch,
              added: lines.filter((l) => /^\+(?!\+\+ )/.test(l)).length,
              removed: lines.filter((l) => /^-(?!-- )/.test(l)).length,
              exact: true,
            },
          ],
        },
        "completed",
        false,
      );
    }
    appendItem(
      "demo-thread-interrupted",
      turn,
      { type: "assistant-message", text: reply, truncated: false },
      "completed",
      false,
    );
    appendItem(
      "demo-thread-interrupted",
      turn,
      {
        type: "turn-summary",
        durationMs: 6400,
        steps: edits.length,
        files: edits.map((edit) => edit.path),
      },
      "completed",
      false,
    );
  };
  cartTurn(
    1,
    "Split the cart reducer into smaller actions.",
    [
      {
        path: "src/cart/actions.ts",
        patch: [
          "--- /dev/null",
          "+++ b/src/cart/actions.ts",
          "@@ -0,0 +1,3 @@",
          '+export const addItem = (id: string) => ({ type: "add", id }) as const;',
          '+export const removeItem = (id: string) => ({ type: "remove", id }) as const;',
          '+export const clearCart = () => ({ type: "clear" }) as const;',
          "",
        ].join("\n"),
      },
      {
        path: "src/cart/reducer.ts",
        patch: [
          "--- a/src/cart/reducer.ts",
          "+++ b/src/cart/reducer.ts",
          "@@ -1,4 +1,7 @@",
          '+import type { CartAction } from "./actions";',
          " export function cartReducer(state: Cart, action: CartAction): Cart {",
          '-  if (action.type === "add") return { ...state, items: [...state.items, action.id] };',
          "-  return state;",
          "+  switch (action.type) {",
          '+    case "add":',
          "+      return { ...state, items: [...state.items, action.id] };",
          "+  }",
          " }",
          "",
        ].join("\n"),
      },
    ],
    "The reducer now switches on each action, and the actions have their own module.",
  );
  cartTurn(
    2,
    "Move the totals into a selector.",
    [
      {
        path: "src/cart/selectors.ts",
        patch: [
          "--- /dev/null",
          "+++ b/src/cart/selectors.ts",
          "@@ -0,0 +1,2 @@",
          "+export const cartTotal = (cart: Cart) =>",
          "+  cart.items.reduce((sum, item) => sum + item.price, 0);",
          "",
        ].join("\n"),
      },
      {
        path: "src/cart/totals.ts",
        patch: [
          "--- a/src/cart/totals.ts",
          "+++ /dev/null",
          "@@ -1,2 +0,0 @@",
          "-export const total = (cart: Cart) =>",
          "-  cart.items.reduce((sum, item) => sum + item.price, 0);",
          "",
        ].join("\n"),
      },
    ],
    "The total is a selector now, and the old totals module is gone.",
  );
  appendItem(
    "demo-thread-interrupted",
    3,
    {
      type: "user-message",
      text: "Add tests for the new actions.",
      attachments: [],
      clientMsgId: "seed-msg-7",
    },
    "completed",
    false,
  );
  appendItem(
    "demo-thread-interrupted",
    3,
    {
      type: "notice",
      level: "info",
      code: "stopped",
      text: "Turn stopped.",
    },
    "completed",
    false,
  );

  // 7b. Stopped thread whose next waiting message asks for full access: Continue asks to
  // confirm full access again, and a new message is held until it runs or is removed.
  addThread({
    id: "demo-thread-full-waiting",
    projectId: pRelay.id,
    agent: "claude",
    accountId: "demo-account-personal",
    accountName: "Personal",
    title: "Clean build caches",
    model: DEMO_MODEL.claude,
    access: "ask",
    state: "interrupted",
    unread: false,
    pinned: false,
    archived: false,
    turn: 1,
    createdAt: now - 4_600_000,
    updatedAt: now - 1_000_000,
  });
  appendItem(
    "demo-thread-full-waiting",
    1,
    {
      type: "user-message",
      text: "List the cache folders under target/ and node_modules/.",
      attachments: [],
      clientMsgId: "seed-msg-7b",
    },
    "completed",
    false,
  );
  appendItem(
    "demo-thread-full-waiting",
    1,
    {
      type: "notice",
      level: "info",
      code: "stopped",
      text: "Turn stopped.",
    },
    "completed",
    false,
  );
  const fullWaitingMsg: Message = {
    id: "seed-msg-7b-queued",
    threadId: "demo-thread-full-waiting",
    text: "run cargo clean\nsay Cleaned the build caches; the next build starts fresh.",
    attachments: [],
    options: { model: DEMO_MODEL.claude, access: "full" },
    state: "queued",
    createdAt: now - 990_000,
  };
  messagesById.set(fullWaitingMsg.id, fullWaitingMsg);
  queuedByThread.get("demo-thread-full-waiting")!.push(fullWaitingMsg);

  // 8. Queued thread, on a model its agent does not list any more.
  const retiredModel = "gpt-5-astra";
  addThread({
    id: "demo-thread-queued",
    projectId: pStorefront.id,
    agent: "codex",
    title: "Update shipping rates",
    model: retiredModel,
    access: "edit",
    state: "queued",
    unread: false,
    pinned: false,
    archived: false,
    turn: 0,
    createdAt: now - 2_400_000,
    updatedAt: now - 180_000,
  });
  const queuedMsg: Message = {
    id: "seed-msg-8",
    threadId: "demo-thread-queued",
    text: "say Shipping rates updated.",
    attachments: [],
    options: { model: retiredModel, access: "edit" },
    state: "queued",
    createdAt: now - 180_000,
  };
  messagesById.set(queuedMsg.id, queuedMsg);
  queuedByThread.get("demo-thread-queued")!.push(queuedMsg);

  // 12. A message with images: a wide one and a tall one, both larger than the window.
  addThread({
    id: "demo-thread-images",
    projectId: pStorefront.id,
    agent: "codex",
    nativeId: "demo-native-12",
    title: "Match the login page to the mock-ups",
    model: DEMO_MODEL.codex,
    access: "edit",
    state: "idle",
    unread: false,
    pinned: false,
    archived: false,
    turn: 1,
    createdAt: now - 5_400_000,
    updatedAt: now - 1_800_000,
  });
  const seedImage = (name: string, bytes: Uint8Array): string => {
    const id = `demo-image-${attachments.size + 1}`;
    attachments.set(id, {
      attachment: {
        id,
        threadId: "demo-thread-images",
        name,
        mime: "image/png",
        bytes: bytes.length,
      },
      bytes,
      owners: new Set(["seed-msg-12"]),
    });
    return id;
  };
  appendItem(
    "demo-thread-images",
    1,
    {
      type: "user-message",
      text: "Make the login page match these two mock-ups.",
      attachments: [
        seedImage("login-desktop.png", demoWidePicture()),
        seedImage("login-phone.png", demoTallPicture()),
      ],
      clientMsgId: "seed-msg-12",
    },
    "completed",
    false,
  );
  appendItem(
    "demo-thread-images",
    1,
    {
      type: "assistant-message",
      text: "The card now keeps the mock-ups’ widths: a centred column on wide windows and full width on a phone.",
      truncated: false,
    },
    "completed",
    false,
  );

  // 13. A session whose agent gave work to two others: one built, one drew, and the first went on
  // with what the owner asked next.
  const cart: Thread = {
    id: "demo-thread-delegating",
    projectId: pStorefront.id,
    agent: "claude",
    accountId: "demo-account-personal",
    accountName: "Personal",
    nativeId: "demo-native-13",
    title: "Simplify the cart page",
    model: DEMO_MODEL.claude,
    effort: "xhigh",
    access: "edit",
    state: "idle",
    unread: false,
    pinned: false,
    archived: false,
    turn: 2,
    createdAt: now - 1_500_000,
    updatedAt: now - 600_000,
  };
  const build: Thread = {
    id: "demo-thread-sub-build",
    projectId: pStorefront.id,
    agent: "codex",
    nativeId: "demo-native-14",
    title: "Implementation",
    model: DEMO_MODEL.codex,
    effort: "high",
    access: "edit",
    state: "idle",
    unread: false,
    pinned: false,
    archived: false,
    turn: 2,
    createdAt: now - 1_480_000,
    updatedAt: now - 610_000,
    parentId: cart.id,
  };
  const draw: Thread = {
    id: "demo-thread-sub-draw",
    projectId: pStorefront.id,
    agent: "antigravity",
    nativeId: "demo-native-15",
    title: "Drawings",
    model: DEMO_MODEL.antigravity,
    access: "edit",
    state: "idle",
    unread: false,
    pinned: false,
    archived: false,
    turn: 1,
    createdAt: now - 1_479_000,
    updatedAt: now - 1_431_000,
    parentId: cart.id,
  };
  for (const thread of [cart, build, draw]) addThread(thread);
  /** An item that began and ended at those times. */
  const addAt = (
    threadId: string,
    turn: number,
    kind: ItemKind,
    from: number,
    to = from,
  ) => {
    const item = appendItem(threadId, turn, kind, "completed", false);
    item.createdAt = from;
    item.updatedAt = to;
  };
  /** A message of the owner's or of the agent that gave the work, and the answer to it. */
  const says = (
    threadId: string,
    turn: number,
    text: string,
    answer: string,
    from: number,
    to: number,
  ) => {
    addAt(
      threadId,
      turn,
      { type: "user-message", text, attachments: [] },
      from,
    );
    addAt(
      threadId,
      turn,
      { type: "assistant-message", text: answer, truncated: false },
      to,
    );
  };
  const given = (
    turn: number,
    child: Thread,
    work: { title: string; task: string; answer: string; continued: boolean },
    from: number,
    to: number,
  ) => {
    addAt(
      cart.id,
      turn,
      {
        type: "delegation",
        childId: child.id,
        agent: child.agent,
        ...work,
        ...(child.model ? { model: child.model } : {}),
        ...(child.effort ? { effort: child.effort } : {}),
        truncated: false,
      },
      from,
      to,
    );
    says(child.id, turn, work.task, work.answer, from, to);
  };
  says(
    cart.id,
    1,
    "The cart page is too crowded. Simplify it, then have it checked.",
    "My plan has three parts: one summary box, a folded coupon field and a single drawing for the empty cart. I give the code to **Codex** and the drawing to **Antigravity**.",
    now - 1_500_000,
    now - 1_485_000,
  );
  given(
    1,
    build,
    {
      title: "Implementation",
      task: "Merge the two summary boxes in `CartSummary.tsx` and fold the coupon field in `CouponField.tsx`. Run the cart tests and say what you changed.",
      answer:
        "**Done.** `CartSummary.tsx` holds the one summary box now, and `CouponField.tsx` opens on request. All 12 cart tests pass.",
      continued: false,
    },
    build.createdAt,
    build.createdAt + 192_000,
  );
  given(
    1,
    draw,
    {
      title: "Drawings",
      task: "Draw the empty cart as one line drawing, in the page's grey.",
      answer: "Added `empty-cart.svg`.",
      continued: false,
    },
    draw.createdAt,
    draw.updatedAt,
  );
  addAt(
    cart.id,
    2,
    {
      type: "user-message",
      text: "On a phone, show the coupon field open.",
      attachments: [],
    },
    now - 660_000,
  );
  given(
    2,
    build,
    {
      title: "Implementation",
      task: "Below 480 px the coupon field starts open. Leave the rest as it is.",
      answer: "The coupon field starts open below 480 px. The tests pass.",
      continued: true,
    },
    now - 652_000,
    build.updatedAt,
  );
  addAt(
    cart.id,
    2,
    {
      type: "assistant-message",
      text: "On a phone the coupon field is open from the start; everywhere else it stays folded.",
      truncated: false,
    },
    cart.updatedAt,
  );
}
