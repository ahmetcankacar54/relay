import test from "node:test";
import assert from "node:assert/strict";
import { act, createElement } from "react";
import { RelayContext, type Relay } from "../src/data/relay-context";
import { I18nContext } from "../src/data/i18n";
import {
  DEFAULT_REMOTE_NOTIFY,
  remoteNotifySettings,
  sessionTitleProjects,
} from "../shared/remote-notify";
import {
  DEFAULT_SETTINGS,
  type RelaySettings,
  type RemoteNotifySettings,
  type SettingsPatch,
  type Snapshot,
} from "../shared/types";
import type { Project } from "../shared/sessions";
import { textOf, type Fake } from "./fake-dom";
import { i18nValue } from "./i18n";
import { attr, collect, importWithDocument, mountRadixDom } from "./radix-dom";

// Radix decides when it is imported whether its layout effects run: the rows load with a
// document present, before anything else loads Radix in this process.
type Views = {
  remote: typeof import("../src/pages/settings/RemoteNotifySettings");
  TooltipProvider: typeof import("../src/components/ui/tooltip").TooltipProvider;
};
let viewsPromise: Promise<Views> | undefined;
function loadViews(): Promise<Views> {
  viewsPromise ??= importWithDocument(() =>
    Promise.all([
      import("../src/pages/settings/RemoteNotifySettings"),
      import("../src/components/ui/tooltip"),
    ]),
  ).then(([remote, tooltip]) => ({
    remote,
    TooltipProvider: tooltip.TooltipProvider,
  }));
  return viewsPromise;
}

/** The real timer, kept before anything can mock the timers: settling waits on it. */
const realSetTimeout = setTimeout;

const URL_SAVED = "https://ntfy.sh/relay-demo";
const PROJECTS: Project[] = [
  {
    id: "p-relay",
    path: "/Users/demo/code/relay",
    name: "relay",
    phone: false,
    createdAt: 1,
  },
  {
    id: "p-site",
    path: "/Users/demo/code/site",
    name: "site",
    phone: true,
    createdAt: 2,
  },
];
const ACCOUNT_EVENTS = {
  limit: true,
  reset: false,
  autoSwitch: true,
  signIn: true,
};

/** A group saved with a URL, the account events above, and `extra` over it. */
const group = (
  extra: Partial<RemoteNotifySettings> = {},
): RemoteNotifySettings => ({
  url: URL_SAVED,
  kind: "ntfy",
  events: { ...ACCOUNT_EVENTS },
  ...extra,
});

/** A Relay whose calls are recorded in `calls`. */
function relayFor(settings: RelaySettings) {
  const calls: unknown[][] = [];
  const api = {
    updateSettings: async (patch: SettingsPatch) => {
      calls.push(["updateSettings", patch]);
      return settings;
    },
    testRemoteNotify: async () => ({ ok: true, status: 200 }),
    sessionsCall: async (method: string, params: Record<string, unknown>) => {
      calls.push(["sessions", method, params]);
      if (method === "state.get")
        return {
          projects: structuredClone(PROJECTS),
          threads: [],
          cursor: { seq: 0 },
        };
      throw new Error(`unexpected ${method}`);
    },
    onSessions: () => () => {},
  } as unknown as Relay["api"];
  const relay = {
    api,
    settings,
    busy: "",
    desktop: {
      available: true,
      running: true,
      organizations: [],
      busy: false,
      recoveryRequired: false,
      errorRevision: 0,
    },
    data: { settings, accounts: [] } as unknown as Snapshot,
    accounts: [],
    action: (async (_name: string, fn: () => Promise<unknown>) => (
      await fn(),
      true
    )) as Relay["action"],
  } as unknown as Relay;
  return { relay, calls };
}

/** The rows on a fake DOM, their calls recorded, every first read answered. */
async function mountRows(remoteNotify?: RemoteNotifySettings) {
  const views = await loadViews();
  const env = mountRadixDom();
  const { relay, calls } = relayFor({ ...DEFAULT_SETTINGS, remoteNotify });
  const { createRoot } = await import("react-dom/client");
  const root = createRoot(env.rootEl as unknown as Element);
  const settle = () =>
    act(async () => {
      for (let i = 0; i < 3; i++)
        await new Promise((r) => realSetTimeout(r, 2));
    });
  await act(async () =>
    root.render(
      createElement(
        views.TooltipProvider,
        null,
        createElement(
          I18nContext.Provider,
          { value: i18nValue("en") },
          createElement(
            RelayContext.Provider,
            { value: relay },
            createElement(views.remote.RemoteNotifyRows),
          ),
        ),
      ),
    ),
  );
  await settle();
  const all = () => collect(env.body);
  const byId = (id: string) => all().find((n) => attr(n, "id") === id);
  const slot = (name: string) =>
    all().filter((n) => attr(n, "data-slot") === name);
  /** The last group `updateSettings` was asked to save. */
  const saved = () =>
    (
      calls.filter(([name]) => name === "updateSettings").at(-1)?.[1] as
        SettingsPatch | undefined
    )?.remoteNotify;
  return {
    calls,
    byId,
    slot,
    saved,
    text: () => textOf(env.body),
    /** Ticks or clears a native checkbox, as a click does. */
    tick: async (node: Fake | undefined, on: boolean) => {
      assert.ok(node, "the checkbox is drawn");
      await act(async () => {
        Object.assign(node, { checked: on });
        env.dispatch(node, "click", { detail: 1 });
      });
      await settle();
    },
    click: async (node: Fake | undefined) => {
      assert.ok(node, "the control is drawn");
      await act(async () => env.dispatch(node, "click", { detail: 1 }));
      await settle();
    },
    done: async () => {
      await act(async () => root.unmount());
      env.uninstall();
    },
  };
}

const SESSION_KEYS = [
  "sessionApproval",
  "sessionAnswer",
  "sessionFailure",
  "sessionFinished",
] as const;

test("a registry without the sessions' events reads all four as off, and no project with the title", () => {
  assert.deepEqual(
    remoteNotifySettings(DEFAULT_SETTINGS),
    DEFAULT_REMOTE_NOTIFY,
  );
  const old = remoteNotifySettings({ remoteNotify: group() });
  for (const key of SESSION_KEYS) assert.equal(old.events[key], false, key);
  assert.deepEqual(old.sessionTitleProjects, []);
  assert.equal(old.events.limit, true);
  assert.equal(old.events.reset, false);
});

test("each session switch writes its event and keeps the others, the URL and the kind", async () => {
  for (const key of SESSION_KEYS) {
    const g = await mountRows(
      group({ events: { ...ACCOUNT_EVENTS, sessionFinished: true } }),
    );
    try {
      const box = g.byId(`remote-notify-${key}`);
      const on = key !== "sessionFinished";
      await g.tick(box, on);
      assert.deepEqual(g.saved(), {
        url: URL_SAVED,
        kind: "ntfy",
        events: {
          ...ACCOUNT_EVENTS,
          sessionApproval: false,
          sessionAnswer: false,
          sessionFailure: false,
          sessionFinished: true,
          [key]: on,
        },
      });
    } finally {
      await g.done();
    }
  }
});

test("the sessions' switches are off by default, wait for a URL and say a topic or webhook is no paired device", async () => {
  const g = await mountRows();
  try {
    for (const key of SESSION_KEYS) {
      const box = g.byId(`remote-notify-${key}`);
      assert.ok(box, key);
      assert.equal(box.checked, false, key);
    }
    const sessions = g.slot("remote-notify-sessions")[0];
    const fieldset = collect(sessions).find((n) => n.tagName === "fieldset");
    assert.ok(fieldset && attr(fieldset, "disabled") !== undefined);
    assert.match(
      textOf(sessions),
      /An ntfy topic or a webhook is not a paired device: removing a device does not stop these posts\. Only turning them off here does\./,
    );
    assert.match(
      textOf(sessions),
      /Approvals.*Questions.*Failed turns.*Finished turns/,
    );
    // No session event on: no project list, and the projects are not read.
    assert.equal(g.slot("remote-notify-titles").length, 0);
    assert.equal(g.calls.filter(([name]) => name === "sessions").length, 0);
  } finally {
    await g.done();
  }
});

test("the projects with “Include the session’s title” show only while a session event is on", async () => {
  const off = await mountRows(group());
  try {
    assert.equal(off.slot("remote-notify-titles").length, 0);
    assert.doesNotMatch(off.text(), /Include the session’s title/);
  } finally {
    await off.done();
  }
  for (const key of SESSION_KEYS) {
    const g = await mountRows(
      group({
        events: { ...ACCOUNT_EVENTS, [key]: true },
        sessionTitleProjects: ["p-site"],
      }),
    );
    try {
      const part = g.slot("remote-notify-titles")[0];
      assert.ok(part, key);
      assert.match(textOf(part), /Include the session’s title/);
      assert.match(
        textOf(part),
        /Without it, a post says only what happened, never which session\./,
      );
      assert.equal(g.slot("remote-notify-title-project").length, 2);
      // Each project's switch is named by the heading and the project.
      const relay = g.byId("remote-notify-title-p-relay");
      const site = g.byId("remote-notify-title-p-site");
      assert.equal(attr(relay, "aria-checked"), "false");
      assert.equal(attr(site, "aria-checked"), "true");
      assert.equal(
        attr(relay, "aria-labelledby"),
        "remote-notify-titles remote-notify-title-p-relay-name",
      );
      assert.deepEqual(
        g.calls.filter(([name]) => name === "sessions"),
        [["sessions", "state.get", {}]],
      );
    } finally {
      await g.done();
    }
  }
});

test("a project's switch writes the list, dropping projects the engine no longer has", async () => {
  const events = { ...ACCOUNT_EVENTS, sessionApproval: true };
  const g = await mountRows(
    group({ events, sessionTitleProjects: ["p-gone", "p-site"] }),
  );
  try {
    await g.click(g.byId("remote-notify-title-p-relay"));
    const after = g.saved();
    assert.deepEqual(after?.sessionTitleProjects, ["p-site", "p-relay"]);
    assert.equal(after?.events.sessionApproval, true);
    assert.equal(after?.url, URL_SAVED);
  } finally {
    await g.done();
  }
  // Turning the last one off writes no list at all.
  const last = await mountRows(
    group({ events, sessionTitleProjects: ["p-site"] }),
  );
  try {
    await last.click(last.byId("remote-notify-title-p-site"));
    const after = last.saved();
    assert.ok(after);
    assert.equal("sessionTitleProjects" in after, false);
  } finally {
    await last.done();
  }
  assert.deepEqual(sessionTitleProjects(["a", "b"], ["b"], "c", true), [
    "b",
    "c",
  ]);
  assert.deepEqual(sessionTitleProjects(["a", "b"], ["a", "b"], "a", false), [
    "b",
  ]);
});

test("the link to the phone page is off by default, says what it shows, and writes itself only when on", async () => {
  assert.equal(remoteNotifySettings(DEFAULT_SETTINGS).phoneLink, false);
  assert.equal(
    remoteNotifySettings({ remoteNotify: group() }).phoneLink,
    false,
  );
  const g = await mountRows(group());
  try {
    const box = g.byId("remote-notify-phone-link");
    assert.ok(box);
    assert.equal(box.checked, false);
    const part = g.slot("remote-notify-phone-link")[0];
    assert.match(textOf(part), /Link to the phone page/);
    assert.match(
      textOf(part),
      /The link shows this Mac’s Tailscale name to the ntfy server or the webhook’s receiver\./,
    );
    // Next to the sessions' events, under the same URL rule.
    assert.ok(collect(g.slot("remote-notify-sessions")[0]).includes(box));
    await g.tick(box, true);
    assert.deepEqual(g.saved(), {
      url: URL_SAVED,
      kind: "ntfy",
      events: {
        ...ACCOUNT_EVENTS,
        sessionApproval: false,
        sessionAnswer: false,
        sessionFailure: false,
        sessionFinished: false,
      },
      phoneLink: true,
    });
  } finally {
    await g.done();
  }
  // Turned off, the key goes: a group without it reads the same.
  const on = await mountRows(group({ phoneLink: true }));
  try {
    const box = on.byId("remote-notify-phone-link");
    assert.equal(box?.checked, true);
    await on.tick(box, false);
    const after = on.saved();
    assert.ok(after);
    assert.equal("phoneLink" in after, false);
  } finally {
    await on.done();
  }
});
