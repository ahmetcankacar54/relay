import assert from "node:assert/strict";
import { mock, test } from "node:test";
import { clearMocks, mockIPC, mockWindows } from "@tauri-apps/api/mocks";
import { errorMessage } from "../src/data/error-message";
import {
  createTauriClient,
  homeDirFromDiagnostics,
} from "../src/sessions/client/tauri";
import { SessionsError } from "../src/sessions/client/types";
import {
  applyLegacyStorage,
  CHANNELS,
  EVENT_CHANNELS,
  LEGACY_STORAGE_CHANNEL,
  SEND_CHANNELS,
  tauriRelayApi,
  tauriSwitchApi,
} from "../src/data/tauri-bridge";

// The Tauri API reads `window.__TAURI_INTERNALS__`; Node's global object stands in for the window.
Object.assign(globalThis, { window: globalThis });

type Call = { cmd: string; args: Record<string, unknown> };

/** A fake Tauri runtime for the `main` webview: records every IPC call; listens settle on demand. */
function fakeTauri(
  reply: (cmd: string, args: Record<string, unknown>) => unknown = () => null,
  label = "main",
) {
  const calls: Call[] = [];
  const pendingListens: (() => void)[] = [];
  let holdListens = false;
  mockWindows(label);
  mockIPC((cmd, payload) => {
    const args = payload as Record<string, unknown>;
    calls.push({ cmd, args });
    if (cmd === "plugin:event|listen") {
      // The event id Tauri hands back; the fake reuses the callback id.
      if (!holdListens) return args.handler;
      // The project's lib predates Promise.withResolvers.
      return new Promise((resolve) =>
        pendingListens.push(() => resolve(args.handler)),
      );
    }
    if (cmd === "plugin:event|unlisten") return null;
    return reply(cmd, args);
  });
  const internals = (
    globalThis as unknown as {
      __TAURI_INTERNALS__: { runCallback(id: number, data: unknown): void };
    }
  ).__TAURI_INTERNALS__;
  return {
    calls,
    hold: () => (holdListens = true),
    settleListens: () => pendingListens.splice(0).forEach((settle) => settle()),
    /** Delivers an event to every listener registered for it, as the app's `emit_to` does. */
    emit(event: string, payload: unknown) {
      for (const call of calls)
        if (call.cmd === "plugin:event|listen" && call.args.event === event)
          internals.runCallback(call.args.handler as number, {
            event,
            id: call.args.handler,
            payload,
          });
    },
  };
}

const flush = () => new Promise((resolve) => setImmediate(resolve));

// The table against the app's handlers is checked in crates/relay-app/tests/channels.rs.
test("every bridge method has one channel and one kind of call, and the built APIs have exactly those methods", () => {
  const tables = [CHANNELS, SEND_CHANNELS, EVENT_CHANNELS].map(Object.keys);
  const methods = tables.flat();
  assert.equal(methods.length, 149);
  assert.equal(new Set(methods).size, methods.length, "a method in two tables");
  for (const channel of [CHANNELS, SEND_CHANNELS, EVENT_CHANNELS].flatMap(
    Object.values,
  ))
    assert.match(channel, /^relay:[a-z0-9-]+$/);
  assert.deepEqual(Object.keys(tauriRelayApi()).sort(), methods.sort());
  assert.deepEqual(Object.keys(tauriSwitchApi()).sort(), ["onScene", "ready"]);
});

test("a call goes through relay_invoke with its channel and arguments, and returns the reply", async () => {
  const fake = fakeTauri((_cmd, args) => ({ echoed: args.channel }));
  const api = tauriRelayApi();
  assert.deepEqual(await api.snapshot(), { echoed: "relay:snapshot" });
  await api.reopenLogin("acct", "attempt", "browser");
  await api.setAccountSwitchAt("acct", 80);
  assert.deepEqual(fake.calls, [
    { cmd: "relay_invoke", args: { channel: "relay:snapshot", args: [] } },
    {
      cmd: "relay_invoke",
      args: {
        channel: "relay:reopen-login",
        args: ["acct", "attempt", "browser"],
      },
    },
    {
      cmd: "relay_invoke",
      args: { channel: "relay:account-switch-at", args: ["acct", 80] },
    },
  ]);
  // Every invoke method reaches its own channel.
  fake.calls.length = 0;
  const methods = api as unknown as Record<
    string,
    (...args: unknown[]) => Promise<unknown>
  >;
  for (const method of Object.keys(CHANNELS)) await methods[method]("x");
  assert.deepEqual(
    fake.calls.map((call) => call.args.channel),
    Object.values(CHANNELS),
  );
  assert.ok(fake.calls.every((call) => call.cmd === "relay_invoke"));
  clearMocks();
});

test("a send goes through relay_send and returns nothing", async () => {
  const fake = fakeTauri();
  const api = tauriRelayApi();
  assert.equal(api.terminalResize("run", 120, 40), undefined);
  api.terminalWrite("run", "ls\r");
  api.setPanelHeight(480);
  api.closePanel();
  tauriSwitchApi().ready();
  await flush();
  assert.deepEqual(fake.calls, [
    {
      cmd: "relay_send",
      args: { channel: "relay:resize", args: ["run", 120, 40] },
    },
    {
      cmd: "relay_send",
      args: { channel: "relay:write", args: ["run", "ls\r"] },
    },
    { cmd: "relay_send", args: { channel: "relay:panel-size", args: [480] } },
    { cmd: "relay_send", args: { channel: "relay:panel-close", args: [] } },
    { cmd: "relay_send", args: { channel: "relay:switch-ready", args: [] } },
  ]);
  clearMocks();
});

test("a listener hears its own window's events with the sent arguments, until it unsubscribes", async () => {
  const fake = fakeTauri(undefined, "panel");
  const api = tauriRelayApi();
  const navigate = mock.fn();
  const visibility = mock.fn();
  const off = api.onNavigate(navigate);
  api.onPanelVisibility(visibility);
  await flush();
  const listens = fake.calls.filter(
    (call) => call.cmd === "plugin:event|listen",
  );
  assert.deepEqual(
    listens.map((call) => [call.args.event, call.args.target]),
    [
      ["relay:navigate", { kind: "Webview", label: "panel" }],
      ["relay:panel-visibility", { kind: "Webview", label: "panel" }],
    ],
  );
  fake.emit("relay:navigate", ["usage", "plan"]);
  assert.deepEqual(
    navigate.mock.calls.map((call) => call.arguments),
    [["usage", "plan"]],
  );
  // The preload hands the panel a strict boolean.
  fake.emit("relay:panel-visibility", ["yes"]);
  fake.emit("relay:panel-visibility", [true]);
  assert.deepEqual(
    visibility.mock.calls.map((call) => call.arguments),
    [[false], [true]],
  );

  off();
  off();
  await flush();
  const unlistens = fake.calls.filter(
    (call) => call.cmd === "plugin:event|unlisten",
  );
  assert.deepEqual(
    unlistens.map((call) => call.args),
    [{ event: "relay:navigate", eventId: listens[0].args.handler }],
  );
  const warn = mock.method(console, "warn", () => {});
  fake.emit("relay:navigate", ["overview"]);
  warn.mock.restore();
  assert.equal(navigate.mock.callCount(), 1);
  clearMocks();
});

test("an unsubscribe before the listener registers unlistens once it does", async () => {
  const fake = fakeTauri();
  fake.hold();
  const changed = mock.fn();
  const off = tauriRelayApi().onChanged(changed);
  off();
  await flush();
  assert.equal(
    fake.calls.filter((call) => call.cmd === "plugin:event|unlisten").length,
    0,
  );
  fake.settleListens();
  await flush();
  assert.deepEqual(
    fake.calls
      .filter((call) => call.cmd === "plugin:event|unlisten")
      .map((call) => call.args.event),
    ["relay:changed"],
  );
  clearMocks();
});

test("a call made after a subscribe reaches the app after the listener registers", async () => {
  // The switch window subscribes, then says it is ready; the app answers with the story at once.
  const fake = fakeTauri(undefined, "switch");
  fake.hold();
  const scene = mock.fn();
  const api = tauriSwitchApi();
  api.onScene(scene);
  api.ready();
  await flush();
  assert.deepEqual(
    fake.calls.map((call) => call.cmd),
    ["plugin:event|listen"],
  );
  fake.settleListens();
  await flush();
  assert.deepEqual(
    fake.calls.map((call) => call.cmd),
    ["plugin:event|listen", "relay_send"],
  );
  fake.emit("relay:switch-scene", [{ step: "start" }]);
  assert.deepEqual(
    scene.mock.calls.map((call) => call.arguments),
    [[{ step: "start" }]],
  );
  clearMocks();
});

test("a refused call rejects with the Error Electron gives, which errorMessage reads the same way", async () => {
  fakeTauri(() => Promise.reject("Account not found."));
  const error = await tauriRelayApi()
    .removeAccount("missing")
    .then(
      () => assert.fail("resolved"),
      (rejected: unknown) => rejected,
    );
  assert.ok(error instanceof Error);
  assert.equal(
    error.message,
    "Error invoking remote method 'relay:remove-account': Error: Account not found.",
  );
  assert.equal(errorMessage(error), "Account not found.");
  clearMocks();
});

test("sessionsCall goes through relay:sessions-call and keeps ApiError JSON text on rejection", async () => {
  const fake = fakeTauri((_cmd, args) => ({
    projects: [],
    threads: [],
    cursor: { epoch: "e1", seq: 0 },
    echoed: args.channel,
  }));
  const api = tauriRelayApi();
  const reply = await api.sessionsCall("state.get", { archived: false });
  assert.deepEqual(reply, {
    projects: [],
    threads: [],
    cursor: { epoch: "e1", seq: 0 },
    echoed: "relay:sessions-call",
  });
  assert.deepEqual(fake.calls, [
    {
      cmd: "relay_invoke",
      args: {
        channel: "relay:sessions-call",
        args: ["state.get", { archived: false }],
      },
    },
  ]);
  clearMocks();

  const busy = JSON.stringify({
    code: "busy",
    message: "Sessions are not available in this Relay process.",
  });
  fakeTauri(() => Promise.reject(busy));
  const error = await tauriRelayApi()
    .sessionsCall("state.get", {})
    .then(
      () => assert.fail("resolved"),
      (rejected: unknown) => rejected,
    );
  assert.equal(errorMessage(error), busy);
  clearMocks();
});

test("onSessions listens on relay:sessions and delivers batches and resync until unsubscribed", async () => {
  const fake = fakeTauri(undefined, "main");
  const api = tauriRelayApi();
  const received: unknown[] = [];
  const off = api.onSessions((batch) => received.push(batch));
  await flush();
  const listens = fake.calls.filter(
    (call) => call.cmd === "plugin:event|listen",
  );
  assert.deepEqual(
    listens.map((call) => [call.args.event, call.args.target]),
    [["relay:sessions", { kind: "Webview", label: "main" }]],
  );
  const ops = [{ epoch: "e1", seq: 1, op: "project-remove", id: "p1" }];
  fake.emit("relay:sessions", [ops]);
  fake.emit("relay:sessions", [{ resync: true }]);
  assert.deepEqual(received, [ops, { resync: true }]);

  off();
  await flush();
  const warn = mock.method(console, "warn", () => {});
  fake.emit("relay:sessions", [[{ epoch: "e1", seq: 2 }]]);
  warn.mock.restore();
  assert.equal(received.length, 2);
  clearMocks();
});

test("createTauriClient wraps sessionsCall, parses bridged ApiError JSON into SessionsError, forwards batches, pickFolder and openPage", async () => {
  const fake = fakeTauri((_cmd, args) => {
    if (args.channel === "relay:sessions-call") {
      const [method] = args.args as [string, Record<string, unknown>];
      if (method === "state.get")
        return { projects: [], threads: [], cursor: { epoch: "e1", seq: 0 } };
      if (method === "thread.open")
        return Promise.reject(
          JSON.stringify({ code: "not-found", message: "Not found." }),
        );
      if (method === "thread.stop")
        return Promise.reject("Plain unexpected crash");
    }
    if (args.channel === "relay:pick-folder") return null;
    return null;
  });

  const navigated: string[] = [];
  const client = createTauriClient(tauriRelayApi(), (page) =>
    navigated.push(page),
  );

  assert.equal(typeof client.openExternal, "function");
  assert.equal(client.desktop, true, "the app's own window is the desktop");
  client.openExternal?.("https://example.com/docs");
  await flush();
  assert.ok(
    fake.calls.some(
      (call) =>
        call.cmd === "relay_invoke" &&
        call.args.channel === "relay:sessions-open-link" &&
        JSON.stringify(call.args.args) ===
          JSON.stringify(["https://example.com/docs"]),
    ),
  );
  assert.equal(await client.pickFolder?.(), undefined);
  client.openPage?.("hesaplar");
  assert.deepEqual(navigated, ["hesaplar"]);

  const state = await client.call("state.get", {});
  assert.deepEqual(state, {
    projects: [],
    threads: [],
    cursor: { epoch: "e1", seq: 0 },
  });

  await assert.rejects(
    () => client.call("thread.open", { id: "missing" }),
    (err: unknown) => {
      assert.ok(err instanceof SessionsError);
      assert.equal(err.code, "not-found");
      assert.equal(err.message, "Not found.");
      return true;
    },
  );

  await assert.rejects(
    () => client.call("thread.stop", { id: "x" }),
    (err: unknown) => {
      assert.ok(err instanceof SessionsError);
      assert.equal(err.code, "internal");
      assert.match(err.message, /Plain unexpected crash/);
      return true;
    },
  );

  const batches: unknown[] = [];
  const off = client.subscribe((batch) => batches.push(batch));
  await flush();
  const ops = [{ epoch: "e1", seq: 1, op: "project-remove", id: "p1" }];
  fake.emit("relay:sessions", [ops]);
  fake.emit("relay:sessions", [{ resync: true }]);
  assert.deepEqual(batches, [ops, { resync: true }]);
  off();
  await flush();
  clearMocks();
});

test("the working copies' folder goes through its three channels, and the open-folder channel carries a thread's id only when there is one", async () => {
  const fake = fakeTauri((_cmd, args) => {
    if (args.channel === "relay:sessions-worktree-folder")
      return { path: "/Users/demo/Relay Worktrees", chosen: false };
    if (args.channel === "relay:sessions-set-worktree-folder")
      return (args.args as unknown[])[0] === null
        ? { saved: true }
        : { saved: false, refused: "data-folder" };
    return null;
  });
  const api = tauriRelayApi();
  assert.deepEqual(await api.sessionsWorktreeFolder(), {
    path: "/Users/demo/Relay Worktrees",
    chosen: false,
  });
  assert.equal(await api.sessionsPickWorktreeFolder(), null);
  assert.deepEqual(
    await api.sessionsSetWorktreeFolder(
      "/Users/demo/Library/Application Support/Relay/x",
    ),
    { saved: false, refused: "data-folder" },
  );
  assert.deepEqual(await api.sessionsSetWorktreeFolder(null), { saved: true });
  const client = createTauriClient(api);
  await client.openFolder?.("p1", "finder");
  await client.openFolder?.("p1", "terminal", "t1");
  assert.deepEqual(
    fake.calls
      .filter((call) => call.cmd === "relay_invoke")
      .map((call) => call.args),
    [
      { channel: "relay:sessions-worktree-folder", args: [] },
      { channel: "relay:sessions-pick-worktree-folder", args: [] },
      {
        channel: "relay:sessions-set-worktree-folder",
        args: ["/Users/demo/Library/Application Support/Relay/x"],
      },
      { channel: "relay:sessions-set-worktree-folder", args: [null] },
      { channel: "relay:sessions-open-folder", args: ["p1", "finder"] },
      {
        channel: "relay:sessions-open-folder",
        args: ["p1", "terminal", "t1"],
      },
    ],
  );
  clearMocks();
});

test("Electron's saved window preferences fill only the keys this webview lacks", async () => {
  const stored = new Map([["relay.language", "tr"]]);
  Object.defineProperty(globalThis, "localStorage", {
    configurable: true,
    value: {
      getItem: (key: string) => stored.get(key) ?? null,
      setItem: (key: string, value: string) => void stored.set(key, value),
    },
  });
  let legacy: unknown = {
    "relay.language": "de",
    "relay.private": "off",
    "relay.sidebar-size": '{"width":240}',
    "relay.not-a-string": 3,
  };
  const fake = fakeTauri(() => legacy);
  await applyLegacyStorage();
  assert.deepEqual(fake.calls, [
    {
      cmd: "relay_invoke",
      args: { channel: LEGACY_STORAGE_CHANNEL, args: [] },
    },
  ]);
  assert.deepEqual(Object.fromEntries(stored), {
    "relay.language": "tr",
    "relay.private": "off",
    "relay.sidebar-size": '{"width":240}',
  });
  // After the first launch the app has nothing more to hand over.
  legacy = null;
  await applyLegacyStorage();
  assert.equal(stored.size, 3);
  clearMocks();
});

test("homeDirFromDiagnostics derives home folder on macOS, Linux and Windows and createTauriClient exposes homeDir", () => {
  assert.equal(
    homeDirFromDiagnostics({
      platform: "darwin",
      dataDir: "/Users/alice/Library/Application Support/Relay",
    }),
    "/Users/alice",
  );
  assert.equal(
    homeDirFromDiagnostics({
      platform: "linux",
      dataDir: "/home/alice/.config/Relay",
    }),
    "/home/alice",
  );
  assert.equal(
    homeDirFromDiagnostics({
      platform: "win32",
      dataDir: "C:\\Users\\alice\\AppData\\Roaming\\Relay",
    }),
    "C:\\Users\\alice",
  );
  assert.equal(
    homeDirFromDiagnostics({
      platform: "preview",
      dataDir: "Masaüstü uygulamasında yerel olarak saklanır",
    }),
    undefined,
  );
  assert.equal(
    homeDirFromDiagnostics({
      platform: "darwin",
      dataDir: "/tmp/custom-relay-home",
    }),
    undefined,
  );

  fakeTauri();
  let currentHome: string | undefined = "/Users/alice";
  const client = createTauriClient(tauriRelayApi(), undefined, {
    homeDir: () => currentHome,
  });
  assert.equal(client.homeDir, "/Users/alice");
  currentHome = "/Users/bob";
  assert.equal(client.homeDir, "/Users/bob");
  const withoutHome = createTauriClient(tauriRelayApi());
  assert.equal(withoutHome.homeDir, undefined);
  clearMocks();
});
