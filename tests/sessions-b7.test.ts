import assert from "node:assert/strict";
import test from "node:test";
import { act, createElement } from "react";
import type {
  AccessMode,
  ChangesSummary,
  AgentInfo,
  Project,
  SessionsMethods,
  Thread,
} from "../shared/sessions";
import { I18nContext } from "../src/data/i18n";
import { createDemoClient } from "../src/sessions/client/demo";
import { createTauriClient } from "../src/sessions/client/tauri";
import {
  SessionsError,
  type Batch,
  type Connection,
  type ConnectionSource,
  type SessionsClient,
  type SessionsPageLink,
} from "../src/sessions/client/types";
import { saveProjectDefaults } from "../src/sessions/lib/pickers";
import { SessionsProvider, createSessionsStore } from "../src/sessions/store";
import type { RelayAPI, SessionAccess } from "../shared/types";
import { find, textOf, type Fake } from "./fake-dom";
import { i18nValue } from "./i18n";
import {
  attr,
  collect,
  importWithDocument,
  makeStorage,
  mountRadixDom,
} from "./radix-dom";

// Radix decides when it is imported whether its layout effects run: the views load with a
// document present, before anything else loads Radix in this process.
type Views = {
  ThreadView: typeof import("../src/sessions/view/ThreadView").ThreadView;
  ThreadList: typeof import("../src/sessions/view/ThreadList").ThreadList;
};
let viewsPromise: Promise<Views> | undefined;
function loadViews(): Promise<Views> {
  viewsPromise ??= importWithDocument(() =>
    Promise.all([
      import("../src/sessions/view/ThreadView"),
      import("../src/sessions/view/ThreadList"),
    ]),
  ).then(([view, list]) => ({
    ThreadView: view.ThreadView,
    ThreadList: list.ThreadList,
  }));
  return viewsPromise;
}

const NOW = Date.parse("2026-12-09T10:00:00Z");

function makeProject(id: string): Project {
  return { id, path: `/tmp/${id}`, name: id, phone: false, createdAt: NOW };
}

function makeThread(id: string, overrides: Partial<Thread> = {}): Thread {
  return {
    id,
    projectId: "p1",
    agent: "codex",
    title: id,
    access: "edit",
    state: "idle",
    unread: false,
    pinned: false,
    archived: false,
    turn: 1,
    createdAt: NOW,
    updatedAt: NOW,
    ...overrides,
  };
}

function makeAgent(
  agent: AgentInfo["agent"],
  modes: AccessMode[],
  images = false,
): AgentInfo {
  return {
    agent,
    available: true,
    capabilities: {
      agent,
      access: modes.map((mode) => ({ mode, by: "prompts" as const })),
      images,
      imageMaxBytes: images ? 5 * 1024 * 1024 : 0,
      questions: true,
      interrupt: true,
      steer: false,
      resume: true,
      import: false,
      accounts: false,
    },
  };
}

/** A client whose `agents.get` answers what `agents` holds at the time; batches are pushed by hand. */
function scriptedClient(
  config: {
    threads?: Thread[];
    agents?: AgentInfo[];
    defaultAccess?: SessionAccess;
    /** What the engine's `agents.get` answers as `defaultAccess` (a phone's page reads it there). */
    engineDefaultAccess?: AccessMode;
    /** The stream's connection, for a client that has one (HTTP). */
    connection?: ConnectionSource;
    openPage?: (page: SessionsPageLink) => void;
  } = {},
) {
  let seq = 1;
  const listeners = new Set<(batch: Batch) => void>();
  const calls: string[] = [];
  const state = {
    agents: config.agents ?? [
      makeAgent("codex", ["read", "ask", "edit", "auto", "full"]),
    ],
    agentsGate: undefined as Promise<void> | undefined,
    /** The next `agents.get` fails. */
    agentsFail: false,
    engineDefaultAccess: config.engineDefaultAccess,
    /** What `models.get` names its one model after (the CLI in use), and a hold on its answer. */
    cli: "old",
    modelsGate: undefined as Promise<void> | undefined,
  };
  const threads = config.threads ?? [];
  /** The `changes.summary` calls that wait for their answer. */
  const summaries: ((summary: ChangesSummary) => void)[] = [];
  const client: SessionsClient = {
    async call<M extends keyof SessionsMethods>(
      method: M,
      params: SessionsMethods[M]["params"],
    ): Promise<SessionsMethods[M]["result"]> {
      calls.push(method);
      switch (method) {
        case "state.get":
          return {
            projects: [makeProject("p1")],
            threads,
            cursor: { epoch: "e1", seq },
          } as SessionsMethods[M]["result"];
        case "agents.get": {
          const answer = state.agents;
          if (state.agentsFail) {
            state.agentsFail = false;
            throw new SessionsError("internal", "No agents now.");
          }
          const defaultAccess = state.engineDefaultAccess;
          if (state.agentsGate) await state.agentsGate;
          return (
            defaultAccess
              ? { agents: answer, defaultAccess }
              : { agents: answer }
          ) as SessionsMethods[M]["result"];
        }
        case "thread.open": {
          const id = (params as { id: string }).id;
          const thread = threads.find((t) => t.id === id);
          if (!thread) throw new SessionsError("not-found", "Not found.");
          return {
            thread,
            items: [],
            queued: [],
            more: false,
            cursor: { epoch: "e1", seq },
          } as SessionsMethods[M]["result"];
        }
        case "changes.summary":
          return new Promise<ChangesSummary>((resolve) => {
            summaries.push(resolve);
          }) as Promise<SessionsMethods[M]["result"]>;
        case "models.get": {
          const id = `${state.cli}-model`;
          if (state.modelsGate) await state.modelsGate;
          return {
            models: [
              {
                id,
                name: id,
                efforts: [],
                isDefault: true,
                variants: [],
              },
            ],
          } as SessionsMethods[M]["result"];
        }
        default:
          return {} as SessionsMethods[M]["result"];
      }
    },
    addAttachment: () => Promise.reject(new Error("No images in this test.")),
    subscribe(listener) {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    ...(config.defaultAccess ? { defaultAccess: config.defaultAccess } : {}),
    ...(config.connection ? { connection: config.connection } : {}),
    ...(config.openPage ? { openPage: config.openPage } : {}),
  };
  return {
    client,
    calls,
    state,
    threads,
    summaries,
    /** The engine's `agents-changed`, in one batch `count` times. */
    agentsChanged(count = 1) {
      const batch = Array.from({ length: count }, () => {
        seq += 1;
        return {
          epoch: "e1",
          seq,
          prev: seq - 1,
          op: "agents-changed" as const,
        };
      });
      for (const listener of [...listeners]) listener(batch);
    },
    /**
     * An envelope that follows one the page never got (the forwarder skipped ahead): the store
     * reads everything again.
     */
    gap() {
      seq += 2;
      const batch = [
        {
          epoch: "e1",
          seq,
          prev: seq - 1,
          op: "agents-changed" as const,
        },
      ];
      for (const listener of [...listeners]) listener(batch);
    },
  };
}

const tick = () =>
  act(async () => {
    for (let i = 0; i < 4; i++) await new Promise((r) => setTimeout(r, 0));
  });

test("the list's foot has Session settings… where the client can open pages, and it opens Settings → Sessions", async () => {
  const { ThreadList } = await loadViews();
  for (const withPages of [true, false]) {
    const opened: SessionsPageLink[] = [];
    const script = scriptedClient(
      withPages ? { openPage: (page) => opened.push(page) } : {},
    );
    const store = createSessionsStore(script.client);
    await store.start();
    const env = mountRadixDom();
    const { createRoot } = await import("react-dom/client");
    const root = createRoot(env.rootEl as unknown as Element);
    try {
      await act(async () =>
        root.render(
          createElement(
            I18nContext.Provider,
            { value: i18nValue("en") },
            createElement(
              SessionsProvider,
              { store },
              createElement(ThreadList),
            ),
          ),
        ),
      );
      const settings = find(
        env.rootEl,
        (n) => attr(n, "data-slot") === "session-settings",
      );
      if (!withPages) {
        assert.equal(settings, undefined);
        continue;
      }
      assert.equal(attr(settings, "aria-label"), "Session settings…");
      await act(async () => env.dispatch(settings!, "click", { detail: 1 }));
      assert.deepEqual(opened, ["ayarlar/oturumlar"]);
    } finally {
      await act(async () => root.unmount());
      env.uninstall();
      store.dispose();
    }
  }
});

test("the Tauri client opens Settings → Sessions through the shell and reads the default access on each use", () => {
  const went: string[] = [];
  let access: SessionAccess | undefined = "read";
  const api = {
    sessionsCall: async () => ({}),
    onSessions: () => () => {},
    pickFolder: async () => null,
    sessionsOpenLink: async () => {},
  } as unknown as Pick<
    RelayAPI,
    "sessionsCall" | "onSessions" | "pickFolder" | "sessionsOpenLink"
  >;
  const client = createTauriClient(api, (page) => went.push(page), {
    defaultAccess: () => access,
  });
  client.openPage?.("ayarlar/oturumlar");
  assert.deepEqual(went, ["ayarlar/oturumlar"]);
  assert.equal(client.defaultAccess, "read");
  // A change of the setting is seen without building the client again.
  access = "auto";
  assert.equal(client.defaultAccess, "auto");
  access = undefined;
  assert.equal(client.defaultAccess, undefined);
  // Without the setting the client has none, and the page keeps its own default.
  assert.equal(createTauriClient(api).defaultAccess, undefined);
});

/** The new-session view with `client`, and the mode its access chip shows. */
async function newSessionAccess(
  client: SessionsClient,
  storage = makeStorage(),
): Promise<string | undefined> {
  const { ThreadView } = await loadViews();
  const store = createSessionsStore(client);
  await store.start();
  const env = mountRadixDom({ storage });
  const { createRoot } = await import("react-dom/client");
  const root = createRoot(env.rootEl as unknown as Element);
  try {
    await act(async () =>
      root.render(
        createElement(
          I18nContext.Provider,
          { value: i18nValue("en") },
          createElement(SessionsProvider, { store }, createElement(ThreadView)),
        ),
      ),
    );
    await tick();
    const chip = find(env.body, (n) => attr(n, "data-slot") === "access-chip");
    return attr(chip, "data-access-mode");
  } finally {
    await act(async () => root.unmount());
    env.uninstall();
    store.dispose();
  }
}

test("a new session starts with the owner's default access; a project's remembered choice wins over it", async () => {
  const all: AccessMode[] = ["read", "ask", "edit", "auto", "full"];
  // Without a setting (the HTTP client, the demo): the page's own default, as before.
  assert.equal(await newSessionAccess(scriptedClient().client), "edit");
  for (const mode of ["read", "ask", "edit", "auto"] as const) {
    assert.equal(
      await newSessionAccess(
        scriptedClient({
          defaultAccess: mode,
          agents: [makeAgent("codex", all)],
        }).client,
      ),
      mode,
    );
  }
  // A project used before keeps its choice.
  const storage = makeStorage();
  saveProjectDefaults("p1", { agent: "codex", access: "read" }, storage);
  assert.equal(
    await newSessionAccess(
      scriptedClient({ defaultAccess: "auto" }).client,
      storage,
    ),
    "read",
  );
  // An agent that does not offer the chosen mode gets the fallback a remembered mode it does not
  // offer gets.
  assert.equal(
    await newSessionAccess(
      scriptedClient({
        defaultAccess: "auto",
        agents: [makeAgent("antigravity", ["read", "ask", "edit", "full"])],
      }).client,
    ),
    "edit",
  );
});

test("a phone's new session starts with the owner's default access the engine answers; the client's own setting wins over it", async () => {
  const all: AccessMode[] = ["read", "ask", "edit", "auto", "full"];
  // The phone's client has no setting of its own: the engine's answer is the owner's choice.
  for (const mode of ["read", "ask", "auto"] as const) {
    assert.equal(
      await newSessionAccess(
        scriptedClient({
          engineDefaultAccess: mode,
          agents: [makeAgent("codex", all)],
        }).client,
      ),
      mode,
    );
  }
  // The desktop's own setting is read live and wins.
  assert.equal(
    await newSessionAccess(
      scriptedClient({
        defaultAccess: "read",
        engineDefaultAccess: "auto",
        agents: [makeAgent("codex", all)],
      }).client,
    ),
    "read",
  );
});

test("a stream that opens again reads the agents again: a phone learns a new default access without a reload", async () => {
  let now: Connection = "open";
  const heard = new Set<(next: Connection) => void>();
  const connection: ConnectionSource = {
    get: () => now,
    subscribe(listener) {
      heard.add(listener);
      return () => heard.delete(listener);
    },
  };
  const move = (next: Connection) => {
    now = next;
    for (const listener of [...heard]) listener(next);
  };
  const script = scriptedClient({ engineDefaultAccess: "edit", connection });
  const store = createSessionsStore(script.client);
  const agentsCalls = () =>
    script.calls.filter((c) => c === "agents.get").length;
  try {
    await store.start();
    assert.equal(store.getSnapshot().defaultAccess, "edit");
    assert.equal(agentsCalls(), 1);
    // The owner chose another default; the host ended the phone's stream, which comes back.
    script.state.engineDefaultAccess = "auto";
    move("reconnecting");
    await tick();
    assert.equal(agentsCalls(), 1);
    move("open");
    await tick();
    assert.equal(agentsCalls(), 2);
    assert.equal(store.getSnapshot().defaultAccess, "auto");
    // An engine that names none leaves the page its own default.
    script.state.engineDefaultAccess = undefined;
    move("reconnecting");
    move("open");
    await tick();
    assert.equal(store.getSnapshot().defaultAccess, undefined);
  } finally {
    store.dispose();
  }
  // A disposed store no longer listens.
  assert.equal(heard.size, 0);
});

test("agents-changed reads the agents again and replaces them, keeping the open thread", async () => {
  const script = scriptedClient({ threads: [makeThread("t1")] });
  const store = createSessionsStore(script.client);
  try {
    await store.start();
    await store.openThread("t1");
    const before = store.getSnapshot();
    assert.equal(before.agents[0].capabilities.images, false);
    const agentsCalls = () =>
      script.calls.filter((c) => c === "agents.get").length;
    assert.equal(agentsCalls(), 1);

    script.state.agents = [
      makeAgent("codex", ["read", "ask", "edit", "auto", "full"], true),
      makeAgent("antigravity", ["read", "ask", "edit", "full"]),
    ];
    // Three in one batch read the agents once.
    script.agentsChanged(3);
    await tick();
    assert.equal(agentsCalls(), 2);
    const after = store.getSnapshot();
    assert.deepEqual(
      after.agents.map((a) => [a.agent, a.capabilities.images]),
      [
        ["codex", true],
        ["antigravity", false],
      ],
    );
    assert.equal(after.openThreadId, "t1");
    assert.equal(after.openThread?.id, "t1");
    assert.equal(after.openThread?.thread, before.openThread?.thread);
    assert.equal(after.openThread?.items, before.openThread?.items);
    assert.deepEqual(after.threads, before.threads);
    assert.equal(after.cursor?.seq, (before.cursor?.seq ?? 0) + 3);

    // An older answer does not land over a newer one; a failed read keeps what is there.
    let release!: () => void;
    script.state.agentsGate = new Promise((r) => (release = r));
    script.state.agents = [makeAgent("codex", ["read"], false)];
    script.agentsChanged();
    script.state.agentsGate = undefined;
    script.state.agents = [makeAgent("codex", ["read", "ask"], true)];
    script.agentsChanged();
    await tick();
    release();
    await tick();
    assert.deepEqual(
      store.getSnapshot().agents[0].capabilities.access.map((o) => o.mode),
      ["read", "ask"],
    );
  } finally {
    store.dispose();
  }
});

test("a session that went in a gap takes along what its header said, and an answer still on its way", async () => {
  const said: ChangesSummary = {
    repository: true,
    branch: "main",
    files: 1,
    untracked: 0,
    added: 2,
    removed: 0,
    truncated: false,
  };
  const script = scriptedClient({
    threads: [makeThread("t1"), makeThread("t2"), makeThread("t3")],
  });
  const store = createSessionsStore(script.client);
  await store.start();
  try {
    const reads = async (count: number) => {
      for (let i = 0; i < 100 && script.summaries.length < count; i++)
        await new Promise((r) => setTimeout(r, 10));
      assert.equal(script.summaries.length, count);
    };
    await store.openThread("t1");
    await reads(1);
    script.summaries[0](said);
    await store.openThread("t2");
    await reads(2);
    const { summaries } = store.getSnapshot();
    assert.deepEqual(summaries, { t1: said });

    // Both are gone, t2 while it is open and its folder is being read; no removal ever came.
    script.threads.splice(0, 2);
    script.gap();
    for (let i = 0; i < 100 && store.getSnapshot().threads.length > 1; i++)
      await new Promise((r) => setTimeout(r, 10));
    assert.deepEqual(store.getSnapshot().summaries, {});
    script.summaries[1](said);
    await new Promise((r) => setTimeout(r, 0));
    assert.deepEqual(store.getSnapshot().summaries, {});
  } finally {
    store.dispose();
  }
});

test("a resync reads the agents again every time: an agents-changed lost in a gap is not missed", async () => {
  const script = scriptedClient({ threads: [makeThread("t1")] });
  const store = createSessionsStore(script.client);
  const agentsCalls = () =>
    script.calls.filter((c) => c === "agents.get").length;
  try {
    await store.start();
    await store.openThread("t1");
    assert.equal(agentsCalls(), 1);
    assert.equal(store.getSnapshot().agents[0].capabilities.images, false);

    // The `agents-changed` was lost; the next envelope shows the gap and the store resyncs.
    script.state.agents = [
      makeAgent("codex", ["read", "ask", "edit", "auto", "full"], true),
    ];
    script.gap();
    await tick();
    assert.equal(agentsCalls(), 2);
    assert.equal(store.getSnapshot().agents[0].capabilities.images, true);
    assert.equal(store.getSnapshot().openThreadId, "t1");

    // A read that fails keeps the agents held, and the page carries on.
    script.state.agentsFail = true;
    script.gap();
    await tick();
    assert.equal(agentsCalls(), 3);
    assert.equal(store.getSnapshot().agents[0].capabilities.images, true);
    assert.equal(store.getSnapshot().error, undefined);
    assert.equal(store.getSnapshot().ready, true);

    // The same counter as `agents-changed`: an older read that answers last does not land.
    let release!: () => void;
    script.state.agentsGate = new Promise((r) => (release = r));
    script.state.agents = [makeAgent("codex", ["read"])];
    script.agentsChanged();
    script.state.agentsGate = undefined;
    script.state.agents = [makeAgent("codex", ["read", "ask"], true)];
    script.gap();
    await tick();
    release();
    await tick();
    assert.deepEqual(
      store.getSnapshot().agents[0].capabilities.access.map((o) => o.mode),
      ["read", "ask"],
    );
  } finally {
    store.dispose();
  }
});

test("agents-changed drops every agent's model lists, so a picker reads them again; a list asked for before is not kept", async () => {
  const script = scriptedClient();
  const store = createSessionsStore(script.client);
  const modelsCalls = () =>
    script.calls.filter((c) => c === "models.get").length;
  const modelIds = (key: string) =>
    store.getSnapshot().models[key]?.models.map((m) => m.id);
  try {
    await store.start();
    await store.loadModels("codex");
    await store.loadModels("claude");
    assert.deepEqual(modelIds("codex:"), ["old-model"]);
    assert.deepEqual(modelIds("claude:"), ["old-model"]);
    // Held: asked again, the page does not call.
    await store.loadModels("codex");
    assert.equal(modelsCalls(), 2);

    // One in flight when the agents change.
    let release!: () => void;
    script.state.modelsGate = new Promise((r) => (release = r));
    const inFlight = store.loadModels("antigravity");
    assert.equal(store.getSnapshot().models["antigravity:"]?.status, "loading");

    script.state.cli = "new";
    script.agentsChanged();
    assert.deepEqual(store.getSnapshot().models, {});
    script.state.modelsGate = undefined;
    release();
    await inFlight;
    await tick();
    // The old CLI's answer is not kept.
    assert.equal(store.getSnapshot().models["antigravity:"], undefined);

    // The next ask reads the new CLI's list.
    assert.deepEqual(await store.loadModels("codex"), [
      {
        id: "new-model",
        name: "new-model",
        efforts: [],
        isDefault: true,
        variants: [],
      },
    ]);
    assert.deepEqual(modelIds("codex:"), ["new-model"]);
    assert.equal(modelsCalls(), 4);
  } finally {
    store.dispose();
  }
});

test("the paperclip follows agents-changed at once, and the open thread keeps its draft", async () => {
  const { ThreadView } = await loadViews();
  // The demo engine: its `images <agent> on|off` script word changes what an agent takes and
  // sends `agents-changed`, as the engine does when a provider's capabilities change.
  const demo = createDemoClient({ stepMs: 0, seed: false });
  const { project } = await demo.call("project.add", { path: "/tmp/b7" });
  const make = async () =>
    (
      await demo.call("thread.create", {
        projectId: project.id,
        agent: "codex",
        access: "edit",
      })
    ).thread;
  const open = await make();
  const other = await make();
  const store = createSessionsStore(demo);
  await store.start();
  await store.openThread(open.id);
  const env = mountRadixDom();
  const { createRoot } = await import("react-dom/client");
  const root = createRoot(env.rootEl as unknown as Element);
  try {
    await act(async () =>
      root.render(
        createElement(
          I18nContext.Provider,
          { value: i18nValue("en") },
          createElement(SessionsProvider, { store }, createElement(ThreadView)),
        ),
      ),
    );
    const attach = () =>
      find(env.rootEl, (n) => attr(n, "data-slot") === "composer-attach")!;
    const textarea = () => find(env.rootEl, (n) => n.tagName === "textarea")!;
    assert.equal(attr(attach(), "aria-disabled"), undefined);
    await act(async () => {
      Object.assign(textarea(), { value: "Half a thought" });
      env.dispatch(textarea(), "input");
    });

    /** Plays a script in the other thread, so the open one keeps what was typed. */
    const play = async (script: string) => {
      await act(async () => {
        await demo.call("thread.send", {
          id: other.id,
          clientMsgId: crypto.randomUUID(),
          text: script,
        });
      });
      await tick();
    };

    await play("images codex off");
    assert.equal(attr(attach(), "aria-disabled"), "true");
    const reason = collect(env.rootEl).find(
      (n) => attr(n, "id") === attr(attach(), "aria-describedby"),
    );
    assert.equal(textOf(reason), "This agent does not take images.");
    assert.equal(store.getSnapshot().openThreadId, open.id);
    assert.equal(
      (textarea() as Fake & { value?: string }).value,
      "Half a thought",
    );

    await play("images codex on");
    assert.equal(attr(attach(), "aria-disabled"), undefined);
    assert.equal(
      (textarea() as Fake & { value?: string }).value,
      "Half a thought",
    );
  } finally {
    await act(async () => root.unmount());
    env.uninstall();
    store.dispose();
    demo.shutdown();
  }
});
