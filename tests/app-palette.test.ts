// The command palette outside the Sessions page: what the app lists on every page, and the palette
// that ⌘K opens there.

import assert from "node:assert/strict";
import test from "node:test";
import { act, createElement } from "react";
import type { Project, Thread } from "../shared/sessions";
import type { Account, RelayAPI } from "../shared/types";
import { appCommands, type AppCommandsInput } from "../src/app/app-commands";
import { NAV_PAGES, SETTINGS_TABS, shortcutPage } from "../src/app/routes";
import { I18nContext } from "../src/data/i18n";
import {
  COMMAND_GROUPS,
  joinCommands,
  type CommandGroups,
  type CommandItem,
} from "../src/sessions/lib/commands";
import { textOf } from "./fake-dom";
import { i18nValue, testT } from "./i18n";
import { attr, collect, importWithDocument, mountRadixDom } from "./radix-dom";

const account = (id: string, name: string, more: Partial<Account> = {}) =>
  ({
    id,
    name,
    kind: "personal",
    group: id,
    color: "olive",
    createdAt: "2026-10-14T00:00:00Z",
    ...more,
  }) as Account;
const ACCOUNTS = [
  account("a1", "Vertex"),
  account("a2", "Alto", {
    auth: { loggedIn: true, email: "alto@example.com" } as Account["auth"],
  }),
  account("a3", "Alto · Codex", { provider: "codex" }),
];

/** What the app lists for `query`, with what its commands did in `did`. */
function list(query: string, more: Partial<AppCommandsInput> = {}) {
  const did: unknown[][] = [];
  const groups = appCommands({
    query,
    t: testT("en"),
    language: "en",
    mac: true,
    accounts: ACCOUNTS,
    canSwitchTo: (a) => a.id === "a2",
    sectionName: (tab) => `Section ${tab}`,
    go: (page) => did.push(["go", page]),
    onAccount: (id) => did.push(["account", id]),
    onAddAccount: () => did.push(["add"]),
    onRefresh: () => did.push(["refresh"]),
    onSwitch: (a) => did.push(["switch", a.id]),
    ...more,
  });
  return { groups, did };
}
const labels = (items: readonly CommandItem[] | undefined) =>
  (items ?? []).map((item) => item.label);
const run = (groups: CommandGroups, key: string) => {
  const item = COMMAND_GROUPS.flatMap((g) => groups[g] ?? []).find(
    (i) => i.key === key,
  );
  assert.ok(item, key);
  item.run?.();
};

test("with nothing typed the app lists its commands and every page, each with the key that opens it", () => {
  const { groups, did } = list("");
  assert.deepEqual(labels(groups.commands), ["Add account", "Refresh limits"]);
  assert.equal(groups.commands?.[1].shortcut?.text, "⌘R");
  assert.deepEqual(groups.accounts, []);
  assert.deepEqual(
    groups.pages?.map((item) => item.key),
    NAV_PAGES.map((page) => `page:${page}`),
  );
  // The key beside a page is the key that opens it.
  for (const item of groups.pages ?? []) {
    const key = item.shortcut!.text.replace("⌘", "");
    const opened = shortcutPage({ key, metaKey: true, ctrlKey: false });
    assert.equal(`page:${opened}`, item.key, item.label);
  }
  run(groups, "page:planlama");
  run(groups, "add-account");
  run(groups, "refresh");
  assert.deepEqual(did, [["go", "planlama"], ["add"], ["refresh"]]);
  // What leads elsewhere does not give the focus back to what was left; the refresh does.
  for (const item of [groups.commands![0], ...groups.pages!])
    assert.equal(item.movesFocus, true, item.label);
  assert.equal(groups.commands![1].movesFocus, undefined);
  // Off macOS the keys read as they are pressed there; with no account there is nothing to refresh.
  const elsewhere = list(" ", { mac: false, accounts: [] }).groups;
  assert.deepEqual(labels(elsewhere.commands), ["Add account"]);
  assert.deepEqual(elsewhere.pages?.at(-1)?.shortcut, {
    text: "Ctrl+,",
    aria: "Control+,",
  });
});

test("while no account can be added, Add account says why and does nothing", () => {
  const add = (more?: Partial<AppCommandsInput>) =>
    list("add", more).groups.commands!.map((c) => [c.label, c.detail, c.inert]);
  assert.deepEqual(add(), [["Add account", undefined, false]]);
  assert.deepEqual(add({ addBlocked: "Restore the backup first." }), [
    ["Add account", "Restore the backup first.", true],
  ]);
});

test("typed words find a section of Settings by its name or as Settings, and open it", () => {
  const { groups, did } = list("telefon");
  assert.deepEqual(groups.commands, []);
  assert.deepEqual(
    groups.pages?.map((p) => [p.label, p.detail]),
    [["Section telefon", "Settings"]],
  );
  assert.equal(groups.pages?.[0].movesFocus, true);
  run(groups, "settings:telefon");
  assert.deepEqual(did, [["go", "ayarlar/telefon"]]);
  // "settings" is the page, and then everything in it.
  assert.deepEqual(
    list("settings").groups.pages?.map((p) => p.key),
    ["page:ayarlar", ...SETTINGS_TABS.map((tab) => `settings:${tab}`)],
  );
});

test("typed words find accounts as the Accounts page does, and offer the switch only to one that can be switched to", () => {
  const { groups, did } = list("alto");
  assert.deepEqual(labels(groups.commands), ["Switch to Alto"]);
  assert.deepEqual(
    groups.accounts?.map((a) => [a.label, a.provider]),
    [
      ["Alto", "claude"],
      ["Alto · Codex", "codex"],
    ],
  );
  run(groups, "account:a3");
  run(groups, "switch:a2");
  assert.deepEqual(did, [
    ["account", "a3"],
    ["switch", "a2"],
  ]);
  // The e-mail finds its account too; the account in use has no switch.
  assert.deepEqual(labels(list("alto@example").groups.accounts), ["Alto"]);
  const inUse = list("vertex").groups;
  assert.deepEqual(labels(inUse.accounts), ["Vertex"]);
  assert.deepEqual(inUse.commands, []);
  // Never a long list of one kind.
  const many = Array.from({ length: 20 }, (_, i) => account(`m${i}`, `M ${i}`));
  assert.equal(list("m ", { accounts: many }).groups.accounts?.length, 8);
});

test("items of several makers join by group, the first maker's first", () => {
  const item = (key: string): CommandItem => ({ key, label: key, words: [] });
  const joined = joinCommands(
    { commands: [item("own")], search: [item("s")] },
    { commands: [item("app")], pages: [item("p")] },
  );
  assert.deepEqual(
    COMMAND_GROUPS.map((group) => labels(joined[group])),
    [["own", "app"], ["p"], [], [], ["s"]],
  );
});

// ---------------------------------------------------------------- the palette

const NOW = Date.now();
const PROJECT: Project = {
  id: "p1",
  path: "/Users/alice/projects/docs",
  name: "docs",
  phone: false,
  createdAt: NOW,
};
const thread = (id: string, title: string, more: Partial<Thread> = {}) =>
  ({
    id,
    projectId: "p1",
    agent: "codex",
    title,
    access: "edit",
    state: "idle",
    unread: false,
    pinned: false,
    archived: false,
    turn: 1,
    createdAt: NOW,
    updatedAt: NOW,
    ...more,
  }) as Thread;

const view = importWithDocument(() => import("../src/app/AppPalette"));

/** The palette on a fake page; `answer` is what the sessions engine says when it is asked. */
async function mount(answer: () => Promise<unknown>) {
  const { AppPalette } = await view;
  const env = mountRadixDom();
  const calls: string[] = [];
  const api = {
    sessionsCall: async (method: string) => {
      calls.push(method);
      return answer();
    },
    onSessions: () => () => {},
  } as unknown as RelayAPI;
  // The fake window has no address: the palette's commands leave theirs here.
  const place = { hash: "" };
  Object.assign(globalThis.window, { location: place });
  const { createRoot } = await import("react-dom/client");
  const root = createRoot(env.rootEl as unknown as Element);
  await act(async () =>
    root.render(
      createElement(
        I18nContext.Provider,
        { value: i18nValue("en") },
        createElement(AppPalette, {
          api,
          platform: "darwin",
          commands: (query: string) => list(query).groups,
        }),
      ),
    ),
  );
  const settle = () =>
    act(async () => {
      for (let i = 0; i < 4; i += 1) await new Promise((r) => setTimeout(r, 2));
    });
  const slots = (name: string) =>
    collect(env.body).filter((n) => attr(n, "data-slot") === name);
  return {
    calls,
    settle,
    open: () => slots("command-palette").length > 0,
    active: () =>
      textOf(
        slots("command-palette-item").find(
          (n) => attr(n, "data-active") === "true",
        ),
      ).trim(),
    async key(key: string) {
      await act(async () => {
        env.dispatch(slots("command-palette-input")[0], "keydown", { key });
      });
    },
    items: () =>
      slots("command-palette-item").map((n) => [
        textOf(n).trim(),
        attr(n, "aria-disabled") === "true" ? "inert" : "",
      ]),
    async press(key: string, mods: { meta?: boolean; ctrl?: boolean }) {
      const event = Object.assign(new Event("keydown", { cancelable: true }), {
        key,
        metaKey: mods.meta ?? false,
        ctrlKey: mods.ctrl ?? false,
        altKey: false,
        shiftKey: false,
      });
      await act(async () => {
        (globalThis.window as unknown as EventTarget).dispatchEvent(event);
      });
      return event;
    },
    async type(value: string) {
      const input = slots("command-palette-input")[0];
      await act(async () => {
        Object.assign(input, { value });
        env.dispatch(input, "input");
      });
    },
    async run(command: string) {
      const item = slots("command-palette-item").find(
        (n) => attr(n, "data-command") === command,
      );
      assert.ok(item, command);
      await act(async () => {
        env.dispatch(item, "click", { detail: 1 });
      });
      await settle();
      return place.hash;
    },
    async done() {
      await act(async () => root.unmount());
      env.uninstall();
    },
  };
}

test("⌘K opens the palette on any page: the sessions are read then, and open on their page", async () => {
  // The engine's answer waits until the test lets it come.
  let answer = () => {};
  let reading = Promise.resolve();
  const hold = () => {
    reading = new Promise<void>((resolve) => (answer = resolve));
  };
  hold();
  const p = await mount(async () => {
    await reading;
    return {
      projects: [PROJECT],
      threads: [
        thread("t1", "Write the guide"),
        thread("t2", "Answer me", { state: "waiting-input" }),
      ],
      cursor: { epoch: "e", seq: 1 },
    };
  });
  try {
    // Nothing is read before it is asked for, and Ctrl+K stays the text field's on a Mac.
    assert.equal((await p.press("k", { ctrl: true })).defaultPrevented, false);
    assert.deepEqual([p.open(), p.calls], [false, []]);
    assert.equal((await p.press("k", { meta: true })).defaultPrevented, true);
    assert.equal(p.open(), true);
    // What waits is not known until the sessions are read: its line stands, and does nothing.
    assert.deepEqual(p.items().slice(0, 4), [
      ["New session", ""],
      ["Next session waiting for you", "inert"],
      ["Add account", ""],
      ["Refresh limits⌘R", ""],
    ]);
    answer();
    await p.settle();
    assert.deepEqual(p.calls, ["state.get"]);
    assert.deepEqual(p.items()[1], ["Next session waiting for you", ""]);
    assert.match(await p.run("next-waiting"), /#\/oturumlar\?ac=t2$/);
    assert.equal(p.open(), false);

    await p.press("k", { meta: true });
    await p.settle();
    await p.type("guide");
    assert.deepEqual(p.items(), [
      ["Write the guide · docs", ""],
      ["Search the sessions for “guide”", ""],
    ]);
    assert.match(await p.run("search"), /#\/oturumlar\?ara=guide$/);
    // Each opening starts over, with the sessions read again: what waited before may be answered.
    hold();
    await p.press("k", { meta: true });
    assert.deepEqual(p.items().slice(0, 2), [
      ["New session", ""],
      ["Next session waiting for you", "inert"],
    ]);
    answer();
    await p.settle();
    assert.deepEqual(p.items()[1], ["Next session waiting for you", ""]);
    assert.equal(p.calls.length, 3);
    assert.match(await p.run("new"), /#\/oturumlar\?yeni$/);
  } finally {
    await p.done();
  }
});

test("sessions that arrive late do not put another item under the one chosen", async () => {
  let answer = () => {};
  const read = new Promise<void>((resolve) => (answer = resolve));
  const p = await mount(async () => {
    await read;
    return {
      projects: [PROJECT],
      threads: [thread("t1", "Alto's notes")],
      cursor: { epoch: "e", seq: 1 },
    };
  });
  try {
    await p.press("k", { meta: true });
    await p.type("alto");
    assert.equal(p.active(), "Switch to Alto");
    // Up from the first is the last: the search, under which the sessions will come.
    await p.key("ArrowUp");
    assert.equal(p.active(), "Search the sessions for “alto”");
    answer();
    await p.settle();
    assert.ok(p.items().some(([label]) => label === "Alto's notes · docs"));
    assert.equal(p.active(), "Search the sessions for “alto”");
    // More typed words start at the first again.
    await p.type("alto'");
    assert.equal(p.active(), "Alto's notes · docs");
  } finally {
    await p.done();
  }
});

test("where the sessions cannot be read the palette still lists the rest, and says nothing of which one waits", async () => {
  const p = await mount(async () => {
    throw new Error("The sessions engine is not running.");
  });
  try {
    await p.press("k", { meta: true });
    await p.settle();
    assert.deepEqual(
      p
        .items()
        .slice(0, 3)
        .map(([label]) => label),
      ["New session", "Add account", "Refresh limits⌘R"],
    );
    await p.type("alto");
    assert.deepEqual(
      p.items().map(([label]) => label),
      [
        "Switch to Alto",
        "Alto",
        "Alto · Codex",
        "Search the sessions for “alto”",
      ],
    );
  } finally {
    await p.done();
  }
});
