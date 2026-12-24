// Stage 4c on the Sessions page: the command palette (⌘K), the list's search on ⌘F, the command
// that continues a session in a terminal, and opening a project's folder.

import assert from "node:assert/strict";
import test from "node:test";
import { act, createElement } from "react";
import type {
  AgentInfo,
  Project,
  SessionsMethods,
  Thread,
} from "../shared/sessions";
import type { SessionFolderApp } from "../shared/types";
import { I18nContext } from "../src/data/i18n";
import {
  continueCommand,
  shellQuote,
} from "../src/sessions/lib/continue-command";
import {
  filterPalette,
  nextWaitingThreadId,
  paletteMatches,
  paletteSessions,
} from "../src/sessions/lib/palette";
import {
  SessionsError,
  type Batch,
  type SessionsClient,
} from "../src/sessions/client/types";
import { createTauriClient } from "../src/sessions/client/tauri";
import type { CommandGroups } from "../src/sessions/lib/commands";
import type { SessionsRequest } from "../src/sessions/view/SessionsPage";
import { engineText } from "../src/sessions/lib/engine-text";
import { tFor } from "../shared/i18n/translate";
import "../shared/i18n/catalogs/all";
import { textOf, type Fake } from "./fake-dom";
import { i18nValue } from "./i18n";
import { attr, collect, importWithDocument, mountRadixDom } from "./radix-dom";

const NOW = Date.now();

function makeProject(id: string, name: string): Project {
  return {
    id,
    path: `/Users/alice/projects/${name}`,
    name,
    phone: false,
    createdAt: NOW - 86_400_000,
  };
}

function makeThread(
  id: string,
  projectId: string,
  overrides: Partial<Thread> = {},
): Thread {
  return {
    id,
    projectId,
    agent: "codex",
    title: id,
    access: "edit",
    state: "idle",
    unread: false,
    pinned: false,
    archived: false,
    turn: 1,
    createdAt: NOW - 3_600_000,
    updatedAt: NOW - 60_000,
    ...overrides,
  };
}

// ---------------------------------------------------------------- the continue command

test("a word from data is quoted for zsh and bash only when the shell would read it otherwise", () => {
  // Plain words stay as they are.
  assert.equal(shellQuote("plain"), "plain");
  assert.equal(
    shellQuote("/Users/demo/relay_2.0/a-b+c=d,e:f@g%h"),
    "/Users/demo/relay_2.0/a-b+c=d,e:f@g%h",
  );
  // A quote inside a word, a space, shell syntax, a non-ASCII name, an empty word.
  assert.equal(shellQuote("it's"), "'it'\\''s'");
  assert.equal(shellQuote("my docs"), "'my docs'");
  assert.equal(shellQuote('$HOME `x` "y"'), "'$HOME `x` \"y\"'");
  assert.equal(shellQuote("Kişisel"), "'Kişisel'");
  assert.equal(shellQuote(""), "''");
});

test("the continue command: Codex resumes, with the chosen CLI when there is one", () => {
  const thread = { agent: "codex" as const, nativeId: "0199aa-77" };
  // A folder that needs no quotes is written as it is; the fixed words never are quoted.
  assert.equal(
    continueCommand(thread, { path: "/Users/demo/relay" }),
    "cd /Users/demo/relay && codex resume 0199aa-77",
  );
  const project = { path: "/Users/demo/my docs" };
  assert.equal(
    continueCommand(thread, project),
    "cd '/Users/demo/my docs' && codex resume 0199aa-77",
  );
  assert.equal(
    continueCommand(thread, project, "/opt/homebrew/bin/codex"),
    "cd '/Users/demo/my docs' && /opt/homebrew/bin/codex resume 0199aa-77",
  );
  assert.equal(
    continueCommand(thread, project, "/Applications/My Tools/codex"),
    "cd '/Users/demo/my docs' && '/Applications/My Tools/codex' resume 0199aa-77",
  );
  // A blank chosen path is none.
  assert.equal(
    continueCommand(thread, project, "  "),
    "cd '/Users/demo/my docs' && codex resume 0199aa-77",
  );
});

const ACCOUNT_ID = "3f2c8a51-7d4e-4b1a-9c6f-0e8d2b7a4c19";

test("the continue command: Claude runs through relay run with the account's profile, named by its stable id", () => {
  // The id, never the name: a rename (and another account taking the old name) cannot change
  // which profile it runs, and a name that begins with a dash cannot read as an option.
  assert.equal(
    continueCommand(
      {
        agent: "claude",
        nativeId: "3f2c",
        accountId: ACCOUNT_ID,
        accountName: "Vertex 2 · Claude",
      } as Parameters<typeof continueCommand>[0],
      { path: "/Users/demo/my docs" },
    ),
    `cd '/Users/demo/my docs' && relay run ${ACCOUNT_ID} -- --resume 3f2c`,
  );
  assert.equal(
    continueCommand(
      {
        agent: "claude",
        nativeId: "5f1c",
        accountId: ACCOUNT_ID,
        accountName: "--help",
      } as Parameters<typeof continueCommand>[0],
      { path: "/Users/alice/it's here" },
    ),
    `cd '/Users/alice/it'\\''s here' && relay run ${ACCOUNT_ID} -- --resume 5f1c`,
  );
  // An id from data is quoted when the shell would read it otherwise.
  assert.equal(
    continueCommand(
      { agent: "claude", nativeId: "5f1c", accountId: "a b" },
      { path: "/Users/demo/relay" },
    ),
    "cd /Users/demo/relay && relay run 'a b' -- --resume 5f1c",
  );
});

test("the continue command is left out with no session id, no account id, no project or Antigravity", () => {
  const project = { path: "/p" };
  assert.equal(continueCommand({ agent: "codex" }, project), undefined);
  assert.equal(
    continueCommand({ agent: "codex", nativeId: " " }, project),
    undefined,
  );
  // A Claude thread with only its account's name has no command: the name is not stable.
  assert.equal(
    continueCommand(
      { agent: "claude", nativeId: "5f1c", accountName: "Work" } as Parameters<
        typeof continueCommand
      >[0],
      project,
    ),
    undefined,
  );
  assert.equal(
    continueCommand({ agent: "claude", nativeId: "5f1c" }, project),
    undefined,
  );
  assert.equal(
    continueCommand(
      { agent: "claude", nativeId: "5f1c", accountId: " " },
      project,
    ),
    undefined,
  );
  assert.equal(
    continueCommand(
      { agent: "claude", nativeId: "5f1c", accountId: "-x" },
      project,
    ),
    undefined,
  );
  assert.equal(
    continueCommand({ agent: "codex", nativeId: "1" }, undefined),
    undefined,
  );
  assert.equal(
    continueCommand({ agent: "antigravity", nativeId: "1" }, project),
    undefined,
  );
});

// ---------------------------------------------------------------- filtering and order

test("the palette filters as the page's search folds text", () => {
  assert.equal(paletteMatches(["Archive this session"], ""), true);
  assert.equal(paletteMatches(["Archive this session"], "  ARCH "), true);
  assert.equal(paletteMatches(["İmage upload"], "image"), true);
  assert.equal(paletteMatches(["ımage upload"], "IMAGE"), true);
  assert.equal(paletteMatches(["Show changes"], "archive"), false);
  const items = [
    { key: "a", words: ["New session"] },
    { key: "b", words: ["Show changes", "Hide changes"] },
    { key: "c", words: ["Archive this session"] },
  ];
  assert.deepEqual(
    filterPalette(items, "session").map((i) => i.key),
    ["a", "c"],
  );
  assert.deepEqual(
    filterPalette(items, "hide").map((i) => i.key),
    ["b"],
  );
  assert.deepEqual(
    filterPalette(items, "").map((i) => i.key),
    ["a", "b", "c"],
  );
});

test("the palette's sessions match titles and project names in the list's order, at most 8, none with nothing typed", () => {
  const projects = [makeProject("p1", "Docs"), makeProject("p2", "Site")];
  const threads = [
    makeThread("a", "p1", { title: "Write the guide" }),
    makeThread("b", "p2", { title: "Fix the header" }),
    makeThread("c", "p2", { title: "" }),
  ];
  const order = ["c", "b", "a"];
  assert.deepEqual(
    paletteSessions(order, threads, projects, "", "Untitled session"),
    [],
  );
  assert.deepEqual(
    paletteSessions(order, threads, projects, "site", "Untitled").map(
      (t) => t.id,
    ),
    ["c", "b"],
  );
  assert.deepEqual(
    paletteSessions(order, threads, projects, "GUIDE", "Untitled").map(
      (t) => t.id,
    ),
    ["a"],
  );
  assert.deepEqual(
    paletteSessions(order, threads, projects, "untitled", "Untitled").map(
      (t) => t.id,
    ),
    ["c"],
  );
  // A thread the list does not show (not in its order) is not offered.
  assert.deepEqual(
    paletteSessions(["a"], threads, projects, "site", "Untitled"),
    [],
  );
  const many = Array.from({ length: 12 }, (_, i) =>
    makeThread(`m${i}`, "p1", { title: `Task ${i}` }),
  );
  const found = paletteSessions(
    many.map((t) => t.id),
    many,
    projects,
    "task",
    "Untitled",
  );
  assert.equal(found.length, 8);
  assert.deepEqual(
    found.map((t) => t.id),
    many.slice(0, 8).map((t) => t.id),
  );
});

test("next session waiting for you: in the list's order after the open one, wrapping around", () => {
  const threads = [
    makeThread("a", "p", { state: "idle" }),
    makeThread("b", "p", { state: "waiting-input" }),
    makeThread("c", "p", { state: "running" }),
    makeThread("d", "p", { state: "waiting-approval" }),
    makeThread("e", "p", { state: "failed" }),
  ];
  const order = ["a", "b", "c", "d", "e"];
  assert.equal(nextWaitingThreadId(order, threads, "a"), "b");
  assert.equal(nextWaitingThreadId(order, threads, "b"), "d");
  assert.equal(nextWaitingThreadId(order, threads, "c"), "d");
  // Past the end, it wraps around to the first that waits.
  assert.equal(nextWaitingThreadId(order, threads, "d"), "b");
  assert.equal(nextWaitingThreadId(order, threads, "e"), "b");
  // Nothing open, or one the list does not show: the first that waits.
  assert.equal(nextWaitingThreadId(order, threads, undefined), "b");
  assert.equal(nextWaitingThreadId(order, threads, "gone"), "b");
  // The list's order, not the threads': "d" comes first here.
  assert.equal(nextWaitingThreadId(["d", "a", "b"], threads, undefined), "d");
  // The open one alone waits: it comes back to it.
  const alone = [
    makeThread("a", "p"),
    makeThread("b", "p", { state: "waiting-input" }),
  ];
  assert.equal(nextWaitingThreadId(["a", "b"], alone, "b"), "b");
  // None waits; a waiting thread the list does not show is not one.
  assert.equal(
    nextWaitingThreadId(["a"], [makeThread("a", "p")], "a"),
    undefined,
  );
  assert.equal(nextWaitingThreadId(["a"], alone, "a"), undefined);
});

// ---------------------------------------------------------------- the client

test("the desktop client opens a folder through the app and gives back its plain sentence", async () => {
  const opened: Array<[string, SessionFolderApp]> = [];
  const base = {
    sessionsCall: async () => ({}),
    onSessions: () => () => {},
    pickFolder: async () => null,
    sessionsOpenLink: async () => {},
  };
  const client = createTauriClient(
    {
      ...base,
      sessionsOpenFolder: async (projectId, how) => {
        opened.push([projectId, how]);
        if (how === "terminal") {
          throw new Error(
            "Error invoking remote method 'relay:sessions-open-folder': Error: Relay could not open Terminal.",
          );
        }
      },
    },
    undefined,
    { platform: () => "darwin", codexPath: () => "/bin/codex" },
  );
  assert.equal(client.platform, "darwin");
  assert.equal(client.codexPath, "/bin/codex");
  await client.openFolder?.("p1", "finder");
  await assert.rejects(client.openFolder!("p1", "terminal"), (error) => {
    assert.ok(error instanceof Error);
    assert.equal(error.message, "Relay could not open Terminal.");
    return true;
  });
  assert.deepEqual(opened, [
    ["p1", "finder"],
    ["p1", "terminal"],
  ]);
  // An API without the channel (an older bridge, a test's) leaves the folder items out.
  assert.equal(createTauriClient(base).openFolder, undefined);
});

// ---------------------------------------------------------------- the page

const views = importWithDocument(
  () => import("../src/sessions/view/SessionsPage"),
);

function makeAgent(agent: AgentInfo["agent"]): AgentInfo {
  return {
    agent,
    available: true,
    capabilities: {
      agent,
      access: [{ mode: "edit", by: "sandbox" }],
      images: false,
      imageMaxBytes: 0,
      questions: true,
      interrupt: true,
      steer: false,
      resume: true,
      import: false,
      accounts: agent === "claude",
    },
  };
}

interface PageOptions {
  desktop?: boolean;
  platform?: string;
  codexPath?: string;
  openFolder?: (projectId: string, how: SessionFolderApp) => Promise<void>;
  threads?: Thread[];
  /** What the app lists on every page. */
  appCommands?: (query: string) => CommandGroups;
}

const PROJECTS = [makeProject("p1", "docs"), makeProject("p2", "site")];
const THREADS = [
  makeThread("t1", "p1", {
    title: "Write the guide",
    nativeId: "019a-docs",
    updatedAt: NOW - 1000,
  }),
  makeThread("t2", "p1", {
    title: "Answer the question",
    state: "waiting-input",
  }),
  makeThread("t3", "p2", {
    title: "Review the release",
    state: "waiting-approval",
  }),
  makeThread("t4", "p2", {
    title: "Tidy the header",
    agent: "claude",
    accountId: "3f2c8a51-7d4e-4b1a-9c6f-0e8d2b7a4c19",
    accountName: "Work",
    nativeId: "5f1c",
  }),
];

async function mountPage(options: PageOptions = {}) {
  const { SessionsPage } = await views;
  let seq = 1;
  const threads = new Map(
    (options.threads ?? THREADS).map((thread) => [thread.id, { ...thread }]),
  );
  const listeners = new Set<(batch: Batch) => void>();
  const updates: Array<SessionsMethods["thread.update"]["params"]> = [];
  const folders: Array<[string, SessionFolderApp]> = [];
  const client: SessionsClient = {
    desktop: options.desktop ?? true,
    ...(options.platform ? { platform: options.platform } : {}),
    ...(options.codexPath ? { codexPath: options.codexPath } : {}),
    ...(options.desktop === false
      ? {}
      : {
          openFolder: async (projectId: string, how: SessionFolderApp) => {
            folders.push([projectId, how]);
            await options.openFolder?.(projectId, how);
          },
        }),
    async call<M extends keyof SessionsMethods>(
      method: M,
      params: SessionsMethods[M]["params"],
    ): Promise<SessionsMethods[M]["result"]> {
      const answer = (value: unknown) => value as SessionsMethods[M]["result"];
      switch (method) {
        case "state.get":
          return answer({
            projects: PROJECTS,
            threads: [...threads.values()],
            cursor: { epoch: "e1", seq },
          });
        case "agents.get":
          return answer({
            agents: [makeAgent("claude"), makeAgent("codex")],
          });
        case "models.get":
          return answer({ models: [] });
        case "accounts.get":
          return answer({ accounts: [] });
        case "limits.get":
          return answer({ limits: [] });
        case "thread.open": {
          const p = params as SessionsMethods["thread.open"]["params"];
          const thread = threads.get(p.id);
          if (!thread) throw new SessionsError("not-found", "Not found.");
          return answer({
            thread,
            items: [],
            queued: [],
            more: false,
            cursor: { epoch: "e1", seq },
          });
        }
        case "thread.update": {
          const p = params as SessionsMethods["thread.update"]["params"];
          updates.push(p);
          const updated = { ...threads.get(p.id)!, ...p } as Thread;
          threads.set(p.id, updated);
          seq += 1;
          for (const listener of [...listeners]) {
            listener([
              {
                epoch: "e1",
                seq,
                prev: seq - 1,
                op: "thread-upsert",
                thread: updated,
              },
            ]);
          }
          return answer({ thread: updated });
        }
        case "worktree.base":
          throw new SessionsError("invalid", "This folder has no git.");
        default:
          return answer({});
      }
    },
    addAttachment: () => Promise.reject(new Error("No images here.")),
    subscribe(listener) {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
  };

  const env = mountRadixDom();
  const { createRoot } = await import("react-dom/client");
  const root = createRoot(env.rootEl as unknown as Element);
  const settle = () =>
    act(async () => {
      for (let i = 0; i < 6; i += 1) {
        await new Promise((resolve) => setTimeout(resolve, 5));
      }
    });
  const render = (request?: SessionsRequest) =>
    act(async () => {
      root.render(
        createElement(
          I18nContext.Provider,
          { value: i18nValue("en") },
          createElement(SessionsPage, {
            client,
            request,
            appCommands: options.appCommands,
          }),
        ),
      );
    });
  await render();
  await settle();

  const all = (slot: string) =>
    collect(env.body).filter((n) => attr(n, "data-slot") === slot);
  const slot = (name: string) => all(name)[0];
  // ⌘F selects the field's words: the fake field has no selection to make.
  const searchField = slot("thread-search");
  assert.ok(searchField, "the list's search field");
  searchField.select = () => {};
  const palette = () => slot("command-palette");
  const input = () => slot("command-palette-input");
  const items = () => all("command-palette-item");
  const labels = () => items().map((n) => textOf(n).trim());
  const activeLabel = () =>
    textOf(items().find((n) => attr(n, "data-active") === "true")).trim();
  const win = globalThis.window as unknown as EventTarget;
  const press = async (
    key: string,
    mods: { meta?: boolean; ctrl?: boolean; shift?: boolean } = {},
  ) => {
    const event = Object.assign(new Event("keydown", { cancelable: true }), {
      key,
      metaKey: mods.meta ?? false,
      ctrlKey: mods.ctrl ?? false,
      altKey: false,
      shiftKey: mods.shift ?? false,
    });
    await act(async () => {
      win.dispatchEvent(event);
    });
    await settle();
    return event;
  };
  return {
    env,
    client,
    updates,
    folders,
    settle,
    slot,
    palette,
    input,
    items,
    labels,
    activeLabel,
    press,
    /** Asks the page as an address does: a notification's click, another page's palette. */
    async request(request: SessionsRequest) {
      await render(request);
      await settle();
    },
    async openThread(id: string) {
      const row = all("thread-row").find(
        (n) => attr(n, "data-thread-id") === id,
      );
      assert.ok(row, `row ${id}`);
      await act(async () => {
        env.dispatch(row, "click", { detail: 1 });
      });
      await settle();
    },
    async type(value: string) {
      await act(async () => {
        Object.assign(input(), { value });
        env.dispatch(input(), "input");
      });
      await settle();
    },
    async key(key: string, init: Record<string, unknown> = {}) {
      await act(async () => {
        env.dispatch(input(), "keydown", { key, ...init });
      });
      await settle();
    },
    /** Escape as the dialog hears it (on the document). */
    escape(init: Record<string, unknown> = {}) {
      document.dispatchEvent(
        Object.assign(new Event("keydown", { cancelable: true }), {
          key: "Escape",
          ...init,
        }),
      );
    },
    async run(label: string) {
      const item = items().find((n) => textOf(n).trim() === label);
      assert.ok(item, `${label} in ${JSON.stringify(labels())}`);
      await act(async () => {
        env.dispatch(item, "click", { detail: 1 });
      });
      await settle();
    },
    header: () => textOf(slot("thread-header")),
    async unmount() {
      await act(async () => root.unmount());
      env.uninstall();
    },
  };
}

test("⌘K opens the palette with its field focused; typing filters, the arrows move, Enter runs", async () => {
  const page = await mountPage({ platform: "darwin" });
  try {
    assert.equal(page.palette(), undefined);
    const event = await page.press("k", { meta: true });
    assert.equal(event.defaultPrevented, true);
    assert.ok(page.palette(), "the palette opened");
    assert.equal(attr(page.palette(), "role"), "dialog");
    assert.equal(page.env.activeElement(), page.input());
    // ARIA: a combobox that controls a listbox, the active option named by id.
    const input = page.input()!;
    const list = page.slot("command-palette-list")!;
    assert.equal(attr(input, "role"), "combobox");
    assert.equal(attr(list, "role"), "listbox");
    assert.equal(attr(input, "aria-controls"), attr(list, "id"));
    assert.equal(
      attr(input, "aria-activedescendant"),
      attr(page.items()[0], "id"),
    );
    // Nothing open: New session (with its key) and the next waiting session.
    assert.deepEqual(page.labels(), [
      "New session⌘N",
      "Next session waiting for you",
    ]);
    assert.equal(attr(page.items()[0], "aria-keyshortcuts"), "Meta+N");

    await page.type("review");
    assert.deepEqual(page.labels(), [
      "Review the release · site",
      "Search the sessions for “review”⌘F",
    ]);
    assert.equal(page.activeLabel(), "Review the release · site");
    await page.key("ArrowDown");
    assert.match(page.activeLabel(), /^Search the sessions/);
    assert.equal(
      attr(input, "aria-activedescendant"),
      attr(page.items()[1], "id"),
    );
    // Down wraps to the first, Up back to the last.
    await page.key("ArrowDown");
    assert.equal(page.activeLabel(), "Review the release · site");
    await page.key("ArrowUp");
    assert.match(page.activeLabel(), /^Search the sessions/);
    await page.key("ArrowUp");

    // A project's name finds its sessions too, folded.
    await page.type("SİTE");
    assert.deepEqual(
      page.labels().filter((l) => l.endsWith(" · site")),
      ["Review the release · site", "Tidy the header · site"],
    );
    await page.type("review");
    await page.key("Enter");
    assert.equal(page.palette(), undefined, "Enter ran and closed it");
    assert.match(page.header(), /Review the release/);
  } finally {
    await page.unmount();
  }
});

test("Escape closes the palette and gives the focus back; ⌘K closes it too", async () => {
  const page = await mountPage();
  try {
    const field = page.slot("thread-search")!;
    await act(async () => {
      (field.focus as () => void)();
    });
    await page.press("k", { meta: true });
    assert.equal(page.env.activeElement(), page.input());
    await act(async () => {
      page.env.pressKey("Escape");
    });
    await page.settle();
    assert.equal(page.palette(), undefined);
    assert.equal(page.env.activeElement(), field, "focus back on the search");

    await page.press("k", { ctrl: true });
    assert.ok(page.palette(), "Ctrl+K opens it as well");
    await page.press("k", { meta: true });
    assert.equal(page.palette(), undefined, "⌘K closes it");
    assert.equal(page.env.activeElement(), field);
  } finally {
    await page.unmount();
  }
});

test("⌘F focuses the list's search; neither ⌘F nor ⌘K does anything while a dialog is open", async () => {
  const page = await mountPage();
  try {
    const field = page.slot("thread-search")!;
    const event = await page.press("f", { meta: true });
    assert.equal(event.defaultPrevented, true);
    assert.equal(page.env.activeElement(), field);

    await act(async () => {
      (field.blur as () => void)();
    });
    const other = (document.createElement as (tag: string) => Fake)("div");
    (other.setAttribute as (name: string, value: string) => void)(
      "role",
      "dialog",
    );
    (page.env.body.appendChild as (child: Fake) => void)(other);
    const k = await page.press("k", { meta: true });
    const f = await page.press("f", { meta: true });
    assert.equal(page.palette(), undefined);
    assert.equal(k.defaultPrevented, false);
    assert.equal(f.defaultPrevented, false);
    assert.notEqual(page.env.activeElement(), field);
  } finally {
    await page.unmount();
  }
});

test("Search the sessions for “…” puts the words into the list's search and focuses it", async () => {
  const page = await mountPage();
  try {
    await page.press("k", { meta: true });
    await page.type("guide");
    await page.run("Search the sessions for “guide”⌘F");
    assert.equal(page.palette(), undefined);
    const field = page.slot("thread-search")!;
    assert.equal(
      attr(field, "value") ?? (field as { value?: string }).value,
      "guide",
    );
    assert.equal(page.env.activeElement(), field);
  } finally {
    await page.unmount();
  }
});

test("the page's palette also has what the app lists on every page: its commands after the page's own, then its pages", async () => {
  const went: string[] = [];
  const item = (key: string) => ({
    key,
    label: key,
    words: [key],
    run: () => went.push(key),
  });
  const asked: string[] = [];
  const page = await mountPage({
    appCommands: (query) => {
      asked.push(query);
      return { commands: [item("Add account")], pages: [item("Usage")] };
    },
  });
  try {
    await page.openThread("t1");
    await page.press("k", { meta: true });
    const labels = page.labels();
    assert.equal(labels[0], "New session⌘N");
    assert.ok(labels.indexOf("Archive this session") > 0);
    assert.deepEqual(labels.slice(-2), ["Add account", "Usage"]);
    await page.type("review");
    assert.equal(asked.at(-1), "review", "the app is asked for the words");
    await page.run("Usage");
    assert.deepEqual(went, ["Usage"]);
    assert.equal(page.palette(), undefined);
  } finally {
    await page.unmount();
  }
});

test("another page can ask for a new session, or for words to search the list for", async () => {
  const page = await mountPage();
  try {
    await page.openThread("t1");
    assert.match(page.header(), /Write the guide/);
    await page.request({ search: "release", key: 1 });
    const field = page.slot("thread-search")!;
    assert.equal((field as { value?: string }).value, "release");
    assert.equal(page.env.activeElement(), field);
    assert.match(page.header(), /Write the guide/, "the open one stays open");
    await page.request({ start: true, key: 2 });
    assert.equal(page.slot("thread-header"), undefined);
    assert.ok(page.slot("composer"), "a new session's composer");
    // The same key is the same request: it is not asked again.
    await page.openThread("t3");
    await page.request({ start: true, key: 2 });
    assert.match(page.header(), /Review the release/);
  } finally {
    await page.unmount();
  }
});

test("with a session open: archive, changes, the folder in Finder and Terminal, and the continue command", async () => {
  const written: string[] = [];
  const navigatorObject = globalThis.navigator as unknown as Record<
    string,
    unknown
  >;
  const before = Object.getOwnPropertyDescriptor(navigatorObject, "clipboard");
  Object.defineProperty(navigatorObject, "clipboard", {
    configurable: true,
    value: {
      writeText: async (text: string) => {
        written.push(text);
      },
    },
  });
  const page = await mountPage({
    platform: "darwin",
    codexPath: "/opt/codex",
  });
  try {
    await page.openThread("t1");
    await page.press("k", { meta: true });
    assert.deepEqual(page.labels(), [
      "New session⌘N",
      "Next session waiting for you",
      "Archive this session",
      "Show changes",
      // A commit from the thread's Changes (R4h): the desktop, with nothing read that rules it out.
      "Commit…",
      "Show the project’s folder in Finder",
      "Open the project’s folder in Terminal",
      "Copy the command that continues this session in a terminal",
    ]);

    await page.run("Open the project’s folder in Terminal");
    assert.deepEqual(page.folders, [["p1", "terminal"]]);

    await page.press("k", { meta: true });
    await page.run(
      "Copy the command that continues this session in a terminal",
    );
    assert.deepEqual(written, [
      "cd /Users/alice/projects/docs && /opt/codex resume 019a-docs",
    ]);
    assert.match(textOf(page.slot("command-palette-notice")), /Copied/);

    await page.press("k", { meta: true });
    await page.run("Show changes");
    await page.press("k", { meta: true });
    assert.ok(page.labels().includes("Hide changes"));
    await page.run("Archive this session");
    assert.deepEqual(page.updates, [{ id: "t1", archived: true }]);
  } finally {
    await page.unmount();
    if (before) Object.defineProperty(navigatorObject, "clipboard", before);
    else Reflect.deleteProperty(navigatorObject, "clipboard");
  }
});

test("Next session waiting for you opens the next one, and says when nothing waits", async () => {
  const page = await mountPage();
  try {
    await page.openThread("t1");
    await page.press("k", { meta: true });
    // In the order of the list, where they stand first.
    await page.run("Next session waiting for you");
    assert.match(page.header(), /Answer the question/);
    await page.press("k", { meta: true });
    await page.run("Next session waiting for you");
    assert.match(page.header(), /Review the release/);
  } finally {
    await page.unmount();
  }
  const quiet = await mountPage({ threads: [THREADS[0]!] });
  try {
    await quiet.press("k", { meta: true });
    const item = quiet
      .items()
      .find((n) => textOf(n).trim() === "Nothing waits for you");
    assert.ok(item, JSON.stringify(quiet.labels()));
    assert.equal(attr(item, "aria-disabled"), "true");
    await quiet.run("Nothing waits for you");
    assert.ok(quiet.palette(), "it does nothing, and the palette stays");
  } finally {
    await quiet.unmount();
  }
});

test("off macOS the folder opens in the file manager and Terminal is left out; a refusal shows its sentence", async () => {
  const page = await mountPage({
    platform: "linux",
    openFolder: async () => {
      throw new Error("Relay could not check the project folder.");
    },
  });
  try {
    await page.openThread("t4");
    await page.press("k", { ctrl: true });
    const labels = page.labels();
    assert.ok(labels.includes("New sessionCtrl+N"), JSON.stringify(labels));
    assert.ok(labels.includes("Show the project’s folder in the file manager"));
    assert.ok(!labels.some((l) => l.includes("Terminal")));
    assert.ok(!labels.some((l) => l.includes("Finder")));
    // A Claude session with an account and an id: its command is offered (no clipboard here,
    // so it is left out).
    assert.ok(!labels.some((l) => l.startsWith("Copy")));
    await page.run("Show the project’s folder in the file manager");
    assert.deepEqual(page.folders, [["p2", "finder"]]);
    const notice = page.slot("command-palette-notice");
    assert.match(textOf(notice), /Relay could not check the project folder\./);
  } finally {
    await page.unmount();
  }
});

test("the app's sentences about a project's folder read in the page's words", () => {
  const tr = tFor("tr");
  const sentences = [
    ["This project is no longer in Relay.", "projectGone"],
    ["Relay could not check the project folder.", "folderNotChecked"],
    ["Relay could not open the project folder.", "folderNotOpened"],
  ] as const;
  for (const [sentence, key] of sentences) {
    assert.equal(engineText(sentence, tr, "tr"), tr(`sessions.palette.${key}`));
    assert.notEqual(tr(`sessions.palette.${key}`), sentence);
  }
  assert.equal(
    engineText("Sessions are not available in this Relay process.", tr, "tr"),
    tr("sessions.engine.notAvailable"),
  );
});

test("keys of an input method do nothing in the palette: the confirming Enter in either order, the arrows, and Escape", async () => {
  const page = await mountPage();
  try {
    await page.press("k", { meta: true });
    await page.type("review");
    const first = page.activeLabel();
    // The arrows move in the candidate window (229); Enter confirms: before `compositionend`
    // (`isComposing`), or after it as WebKit sends it (229 alone).
    await page.key("ArrowDown", { keyCode: 229 });
    assert.equal(page.activeLabel(), first);
    await page.key("Enter", { isComposing: true });
    await page.key("Enter", { keyCode: 229 });
    assert.ok(page.palette(), "nothing ran");
    await act(async () => page.escape({ keyCode: 229 }));
    await page.settle();
    assert.ok(page.palette(), "Escape cancelled the composition only");
    await page.key("Enter", { keyCode: 13 });
    assert.equal(page.palette(), undefined);
    assert.match(page.header(), /Review the release/);
  } finally {
    await page.unmount();
  }
});

test("on macOS only ⌘ opens the palette and the search; Ctrl+K and Ctrl+F stay the text field's. Elsewhere Ctrl does", async () => {
  const mac = await mountPage({ platform: "darwin" });
  try {
    for (const key of ["k", "f"]) {
      const event = await mac.press(key, { ctrl: true });
      assert.equal(event.defaultPrevented, false, `Ctrl+${key}`);
      const both = await mac.press(key, { ctrl: true, meta: true });
      assert.equal(both.defaultPrevented, false, `Ctrl+⌘${key}`);
    }
    assert.ok(!mac.palette());
    assert.equal((await mac.press("f", { meta: true })).defaultPrevented, true);
    await mac.press("k", { meta: true });
    assert.ok(mac.palette());
  } finally {
    await mac.unmount();
  }
  const linux = await mountPage({ platform: "linux" });
  try {
    assert.equal(
      (await linux.press("f", { ctrl: true })).defaultPrevented,
      true,
    );
    await linux.press("k", { ctrl: true });
    assert.ok(linux.palette());
  } finally {
    await linux.unmount();
  }
});

test("the palette closes when another thread opens behind it, so no command acts on that thread", async () => {
  const page = await mountPage();
  try {
    await page.openThread("t1");
    await page.press("k", { meta: true });
    assert.ok(
      page.labels().includes("Archive this session"),
      `${page.labels()}`,
    );
    await page.request({ id: "t4", key: 1 });
    assert.match(page.header(), /Tidy the header/);
    assert.ok(!page.palette(), "it closed");
    assert.equal(page.updates.length, 0);
    await page.press("k", { meta: true });
    assert.ok(page.palette(), "it opens again on the new thread");
  } finally {
    await page.unmount();
  }
});

test("the continue command is not offered on Windows, whose shells do not read it", async () => {
  const navigatorObject = globalThis.navigator as unknown as Record<
    string,
    unknown
  >;
  const before = Object.getOwnPropertyDescriptor(navigatorObject, "clipboard");
  Object.defineProperty(navigatorObject, "clipboard", {
    configurable: true,
    value: { writeText: async () => {} },
  });
  try {
    for (const platform of ["win32", "linux"]) {
      const page = await mountPage({ platform });
      try {
        await page.openThread("t1");
        await page.press("k", { ctrl: true });
        assert.equal(
          page
            .items()
            .some((item) => attr(item, "data-command") === "continue"),
          platform === "linux",
          platform,
        );
      } finally {
        await page.unmount();
      }
    }
  } finally {
    if (before) Object.defineProperty(navigatorObject, "clipboard", before);
    else Reflect.deleteProperty(navigatorObject, "clipboard");
  }
});

test("no palette on the phone page", async () => {
  const page = await mountPage({ desktop: false });
  try {
    const event = await page.press("k", { meta: true });
    assert.equal(page.palette(), undefined);
    assert.equal(event.defaultPrevented, false);
    // The list's search still moves to ⌘F there.
    await page.press("f", { meta: true });
    assert.equal(page.env.activeElement(), page.slot("thread-search"));
  } finally {
    await page.unmount();
  }
});
