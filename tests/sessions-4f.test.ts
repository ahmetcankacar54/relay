// Stage 4f on the Sessions page: a session in a working copy of its own. The new session view's
// switch and where the copy would start, the copy's name, the header's chip, deleting the copy,
// what a thread whose copy was deleted can do, removing, the command palette, and Settings.

import assert from "node:assert/strict";
import test from "node:test";
import { act, createElement } from "react";
import type { SessionsMethods, WorktreeInspection } from "../shared/sessions";
import { tFor } from "../shared/i18n/translate";
import "../shared/i18n/catalogs/all";
import { en as EN } from "../shared/i18n/catalogs/en";
import type {
  SessionWorktreeFolder,
  SessionWorktreeFolderAnswer,
} from "../shared/types";
import { I18nContext } from "../src/data/i18n";
import type { Relay } from "../src/data/relay-context";
import { createDemoClient } from "../src/sessions/client/demo";
import {
  DEMO_BASE_COMMIT,
  DEMO_WORKTREE_THREAD,
} from "../src/sessions/client/demo-worktree";
import {
  SessionsError,
  type SessionsClient,
} from "../src/sessions/client/types";
import { continueCommand } from "../src/sessions/lib/continue-command";
import { engineText } from "../src/sessions/lib/engine-text";
import { paletteFolderEntries } from "../src/sessions/lib/palette";
import { PROJECT_DEFAULTS_STORAGE_KEY } from "../src/sessions/lib/pickers";
import {
  WORKTREE_SENTENCES,
  liveWorktree,
  worktreeDeleted,
  worktreeName,
} from "../src/sessions/lib/worktree";
import { find, textOf, type Fake } from "./fake-dom";
import { i18nValue, testT } from "./i18n";
import {
  attr,
  collect,
  importWithDocument,
  makeStorage,
  mountRadixDom,
} from "./radix-dom";

const en = tFor("en");
const tr = tFor("tr");

// ---------------------------------------------------------------- the copy's name

test("a working copy is named after the first message's first words: lower case, accents off, five words and 40 characters at most", () => {
  // Turkish: the dotless ı and the dotted İ both become i, the other letters lose their marks.
  assert.equal(
    worktreeName("Çalışma kopyasını İstanbul’da düzelt"),
    "calisma-kopyasini-istanbul-da-duzelt",
  );
  assert.equal(worktreeName("IŞIK ğüşöç"), "isik-gusoc");
  // Other accents.
  assert.equal(
    worktreeName("Café résumé naïve façade"),
    "cafe-resume-naive-facade",
  );
  // Symbols and spaces between words are one "-", none at either end.
  assert.equal(worktreeName("  Fix #42: the *header*!  "), "fix-42-the-header");
  assert.equal(worktreeName("a/b\\c"), "a-b-c");
  // At most five words.
  assert.equal(
    worktreeName("one two three four five six seven"),
    "one-two-three-four-five",
  );
  // At most 40 characters, never ending in "-".
  const long = worktreeName(
    "internationalization localization accessibility documentation",
  );
  assert.ok(long.length <= 40, long);
  assert.equal(long, "internationalization-localization-access");
  assert.equal(
    worktreeName("abcdefghijklmnopqrstuvwxyz0123456789abc def"),
    "abcdefghijklmnopqrstuvwxyz0123456789abc",
  );
  // Nothing left: empty (the engine names it "session").
  assert.equal(worktreeName(""), "");
  assert.equal(worktreeName("!!! ??? 🙂"), "");
  assert.equal(worktreeName("日本語のテキスト"), "");
});

test("a thread's copy is live until Relay deleted it", () => {
  const copy = { path: "/w/x", branch: "relay/x", base: "abc" };
  assert.deepEqual(liveWorktree({ worktree: copy }), copy);
  assert.equal(
    liveWorktree({ worktree: { ...copy, removed: true } }),
    undefined,
  );
  assert.equal(liveWorktree({}), undefined);
  assert.equal(worktreeDeleted({ worktree: { ...copy, removed: true } }), true);
  assert.equal(worktreeDeleted({ worktree: copy }), false);
  assert.equal(worktreeDeleted(undefined), false);
});

// ---------------------------------------------------------------- the engine's sentences

test("the engine's sentences S1–S18 about working copies read in the page's words, in English and in Turkish", () => {
  const keys: Record<keyof typeof WORKTREE_SENTENCES, keyof typeof EN> = {
    S1: "sessions.engine.worktreeNotRepository",
    S2: "sessions.engine.worktreeNoCommit",
    S3: "sessions.engine.worktreeSubmodules",
    S4: "sessions.engine.worktreeFilters",
    S5: "sessions.engine.worktreeFolderInside",
    S6: "sessions.engine.worktreeNoGit",
    S7: "sessions.engine.worktreeNotMade",
    S8: "sessions.engine.worktreeTooLong",
    S9: "sessions.engine.worktreeUnknownCommit",
    S10: "sessions.engine.worktreeDeleted",
    S11: "sessions.engine.worktreeMoved",
    S12: "sessions.engine.worktreeChanged",
    S13: "sessions.engine.worktreeBusy",
    S14: "sessions.engine.worktreeNotDeleted",
    S15: "sessions.engine.worktreeDesktopOnly",
    S16: "sessions.engine.worktreeNone",
    S17: "sessions.engine.worktreePartialClone",
    S18: "sessions.engine.worktreeNested",
  };
  // The contract's exact text.
  assert.equal(
    WORKTREE_SENTENCES.S17,
    "Relay does not make working copies of a partial clone.",
  );
  assert.equal(
    engineText(WORKTREE_SENTENCES.S17, en, "en"),
    "Relay does not make working copies of a partial clone.",
  );
  assert.equal(
    engineText(WORKTREE_SENTENCES.S17, tr, "tr"),
    "Relay, kısmi bir klonun çalışma kopyasını oluşturmaz.",
  );
  assert.equal(
    WORKTREE_SENTENCES.S5,
    "Working copies cannot be made inside a project's folder or Relay's data folder. Choose another folder for them in Settings.",
  );
  for (const [id, sentence] of Object.entries(WORKTREE_SENTENCES)) {
    const key = keys[id as keyof typeof WORKTREE_SENTENCES];
    assert.equal(engineText(sentence, en, "en"), en(key), id);
    const turkish = engineText(sentence, tr, "tr");
    assert.equal(turkish, tr(key), id);
    assert.notEqual(turkish, sentence, id);
    // As the engine may send it, with space around.
    assert.equal(engineText(` ${sentence}\n`, en, "en"), en(key), id);
  }
  assert.equal(
    engineText(WORKTREE_SENTENCES.S12, en, "en"),
    "The working copy changed since you looked. Check it again.",
  );
  assert.equal(
    engineText(WORKTREE_SENTENCES.S10, tr, "tr"),
    "Bu oturumun çalışma kopyası silindi.",
  );
  // A sentence that only starts like one stays as it came.
  const other = "This session's working copy was deleted. And more.";
  assert.equal(engineText(other, en, "en"), other);
});

// ---------------------------------------------------------------- palette and terminal

const COPY = {
  path: "/Users/demo/Relay Worktrees/docs/fix-the-header",
  branch: "relay/fix-the-header",
  base: DEMO_BASE_COMMIT,
};

test("the continue command goes to the working copy's folder, and there is none once it was deleted", () => {
  const thread = {
    agent: "codex" as const,
    nativeId: "0199aa-77",
    worktree: COPY,
  };
  assert.equal(
    continueCommand(thread, { path: "/Users/demo/docs" }),
    "cd '/Users/demo/Relay Worktrees/docs/fix-the-header' && codex resume 0199aa-77",
  );
  assert.equal(
    continueCommand(
      {
        agent: "claude",
        nativeId: "5f1c",
        accountId: "acc-1",
        worktree: { ...COPY, path: "/w/plain" },
      },
      { path: "/Users/demo/docs" },
    ),
    "cd /w/plain && relay run acc-1 -- --resume 5f1c",
  );
  assert.equal(
    continueCommand(
      { ...thread, worktree: { ...COPY, removed: true } },
      { path: "/Users/demo/docs" },
    ),
    undefined,
  );
  // Without a copy, the project's folder as before.
  assert.equal(
    continueCommand({ agent: "codex", nativeId: "1" }, { path: "/p" }),
    "cd /p && codex resume 1",
  );
});

test("the palette's folder entries name the working copy and carry the thread's id while it is there", () => {
  const live = paletteFolderEntries(
    { id: "t1", worktree: COPY },
    { mac: true, terminal: true },
  );
  assert.deepEqual(live, [
    {
      key: "finder",
      how: "finder",
      label: "sessions.palette.openWorktreeInFinder",
      threadId: "t1",
    },
    {
      key: "terminal",
      how: "terminal",
      label: "sessions.palette.openWorktreeInTerminal",
      threadId: "t1",
    },
  ]);
  assert.equal(en(live[0]!.label), "Show the working copy’s folder in Finder");
  assert.deepEqual(
    paletteFolderEntries(
      { id: "t1", worktree: COPY },
      { mac: false, terminal: false },
    ),
    [
      {
        key: "finder",
        how: "finder",
        label: "sessions.palette.openWorktreeInFileManager",
        threadId: "t1",
      },
    ],
  );
  // Deleted, or none: the project's folder, with no thread id.
  for (const thread of [
    { id: "t1", worktree: { ...COPY, removed: true as const } },
    { id: "t1" },
  ]) {
    assert.deepEqual(
      paletteFolderEntries(thread, { mac: true, terminal: true }),
      [
        {
          key: "finder",
          how: "finder",
          label: "sessions.palette.openInFinder",
        },
        {
          key: "terminal",
          how: "terminal",
          label: "sessions.palette.openInTerminal",
        },
      ],
    );
  }
});

// ---------------------------------------------------------------- the demo engine

test("the demo engine answers a base, refuses storefront (S3), makes a copy with a new thread and deletes it as the contract says", async () => {
  const demo = createDemoClient({ stepMs: 0 });
  try {
    const { base } = await demo.call("worktree.base", {
      projectId: "demo-project-relay",
    });
    assert.equal(base.commit, DEMO_BASE_COMMIT);
    assert.equal(base.branch, "main");
    assert.equal(base.folder, "/Users/demo/Relay Worktrees/relay");
    await assert.rejects(
      demo.call("worktree.base", { projectId: "demo-project-storefront" }),
      (error) =>
        error instanceof SessionsError &&
        error.code === "invalid" &&
        error.message === WORKTREE_SENTENCES.S3,
    );
    // A commit that is not the project's: S9; nothing made.
    await assert.rejects(
      demo.call("thread.create", {
        projectId: "demo-project-relay",
        agent: "codex",
        access: "edit",
        worktree: { base: "0".repeat(40) },
      }),
      (error) =>
        error instanceof Error && error.message === WORKTREE_SENTENCES.S9,
    );
    const first = await demo.call("thread.create", {
      projectId: "demo-project-relay",
      agent: "codex",
      access: "edit",
      worktree: { base: base.commit, name: "fix the header!" },
    });
    assert.deepEqual(first.thread.worktree, {
      path: "/Users/demo/Relay Worktrees/relay/fix-the-header",
      branch: "relay/fix-the-header",
      base: base.commit,
    });
    // The same name again: made unique.
    const second = await demo.call("thread.create", {
      projectId: "demo-project-relay",
      agent: "codex",
      access: "edit",
      worktree: { base: base.commit, name: "fix-the-header" },
    });
    assert.equal(second.thread.worktree?.branch, "relay/fix-the-header-2");
    const unnamed = await demo.call("thread.create", {
      projectId: "demo-project-relay",
      agent: "codex",
      access: "edit",
      worktree: { base: base.commit },
    });
    assert.equal(unnamed.thread.worktree?.branch, "relay/session");

    // A copy just made: clean, nothing ignored, nothing on no branch.
    const fresh = await demo.call("worktree.inspect", {
      threadId: first.thread.id,
    });
    assert.equal(fresh.worktree.changed, 0);
    assert.equal(fresh.worktree.changedMore, undefined);
    assert.equal(fresh.worktree.ignored, 0);
    assert.equal(fresh.worktree.ignoredMore, undefined);
    assert.equal(fresh.worktree.lostCommits, 0);

    // The seeded copy: three changes from a cut listing, three ignored entries, two commits on no
    // branch, its branch kept.
    const { worktree } = await demo.call("worktree.inspect", {
      threadId: DEMO_WORKTREE_THREAD,
    });
    assert.equal(worktree.exists, true);
    assert.equal(worktree.changed, 3);
    assert.equal(worktree.changedMore, true);
    assert.equal(worktree.files.length, 3);
    assert.equal(worktree.ignored, 3);
    assert.equal(worktree.ignoredMore, undefined);
    assert.equal(worktree.lostCommits, 2);
    assert.equal(worktree.keepsBranch, true);
    await assert.rejects(
      demo.call("worktree.remove", {
        threadId: DEMO_WORKTREE_THREAD,
        fingerprint: "stale",
      }),
      (error) =>
        error instanceof Error && error.message === WORKTREE_SENTENCES.S12,
    );
    const { thread } = await demo.call("worktree.remove", {
      threadId: DEMO_WORKTREE_THREAD,
      fingerprint: worktree.fingerprint,
    });
    assert.equal(thread.worktree?.removed, true);
    await assert.rejects(
      demo.call("worktree.inspect", { threadId: DEMO_WORKTREE_THREAD }),
      (error) =>
        error instanceof Error && error.message === WORKTREE_SENTENCES.S10,
    );
    await assert.rejects(
      demo.call("worktree.inspect", { threadId: "demo-thread-idle" }),
      (error) =>
        error instanceof Error && error.message === WORKTREE_SENTENCES.S16,
    );
    // A thread whose copy was deleted sends nothing.
    await assert.rejects(
      demo.call("thread.send", {
        id: DEMO_WORKTREE_THREAD,
        clientMsgId: "m-1",
        text: "hello",
      }),
      (error) =>
        error instanceof Error && error.message === WORKTREE_SENTENCES.S10,
    );
  } finally {
    demo.shutdown();
  }
  // A device is refused before anything else (S15).
  const phone = createDemoClient({ stepMs: 0, desktop: false });
  try {
    await assert.rejects(
      phone.call("worktree.base", { projectId: "demo-project-relay" }),
      (error) =>
        error instanceof SessionsError &&
        error.code === "forbidden" &&
        error.message === WORKTREE_SENTENCES.S15,
    );
  } finally {
    phone.shutdown();
  }
});

// ---------------------------------------------------------------- the page

const views = importWithDocument(
  () => import("../src/sessions/view/SessionsPage"),
);

type Intercept = (
  method: keyof SessionsMethods,
  params: unknown,
  /** The demo engine's own answer. */
  pass: () => Promise<unknown>,
) => Promise<unknown> | undefined;

/** The Sessions page over the seeded demo engine; `intercept` answers a call in its place. */
async function mountPage(
  options: {
    desktop?: boolean;
    intercept?: Intercept;
    language?: "en" | "tr";
    /** The relay project's remembered choices (Codex by default). */
    remembered?: Record<string, unknown>;
  } = {},
) {
  const { SessionsPage } = await views;
  const demo = createDemoClient({
    stepMs: 0,
    desktop: options.desktop ?? true,
  });
  const calls: Array<{ method: string; params: unknown }> = [];
  const folders: unknown[][] = [];
  const client: SessionsClient = {
    desktop: options.desktop ?? true,
    platform: "darwin",
    ...(options.desktop === false
      ? {}
      : {
          openFolder: async (...args: unknown[]) => {
            folders.push(args);
          },
        }),
    async call<M extends keyof SessionsMethods>(
      method: M,
      params: SessionsMethods[M]["params"],
    ): Promise<SessionsMethods[M]["result"]> {
      calls.push({ method, params });
      const answer = options.intercept?.(method, params, () =>
        demo.call(method, params),
      );
      if (answer !== undefined) {
        return (await answer) as SessionsMethods[M]["result"];
      }
      return demo.call(method, params);
    },
    addAttachment: (id, file) => demo.addAttachment(id, file),
    subscribe: (listener) => demo.subscribe(listener),
  };
  // A new session of the relay project starts with Codex (Claude would first ask for an account).
  const storage = makeStorage();
  storage.setItem(
    PROJECT_DEFAULTS_STORAGE_KEY,
    JSON.stringify({
      "demo-project-relay": options.remembered ?? { agent: "codex" },
    }),
  );
  const env = mountRadixDom({ storage });
  const { createRoot } = await import("react-dom/client");
  const root = createRoot(env.rootEl as unknown as Element);
  const settle = () =>
    act(async () => {
      for (let i = 0; i < 8; i += 1) {
        await new Promise((resolve) => setTimeout(resolve, 2));
      }
    });
  await act(async () => {
    root.render(
      createElement(
        I18nContext.Provider,
        { value: i18nValue(options.language ?? "en") },
        createElement(SessionsPage, { client }),
      ),
    );
  });
  await settle();

  const all = (name: string, within: Fake = env.body) =>
    collect(within).filter((n) => attr(n, "data-slot") === name);
  const slot = (name: string, within: Fake = env.body) => all(name, within)[0];
  const click = async (node: Fake | undefined) => {
    assert.ok(node, "a node to click");
    await act(async () => {
      env.dispatch(node, "click", { detail: 1 });
    });
    await settle();
  };
  /** Chooses where the new session works, in the menu under the composer. */
  const choosePlace = async (place: "project" | "copy") => {
    await click(slot("where-chip"));
    await click(
      all("where-option").find((n) => attr(n, "data-where") === place),
    );
  };
  const place = () => attr(slot("where-chip"), "data-where");
  const textarea = () => find(env.rootEl, (n) => n.tagName === "textarea")!;
  const dialog = () => find(env.body, (n) => attr(n, "role") === "dialog");
  return {
    demo,
    env,
    calls,
    folders,
    storage,
    all,
    slot,
    click,
    choosePlace,
    place,
    settle,
    dialog,
    methodCalls: (method: string) =>
      calls.filter((c) => c.method === method).map((c) => c.params),
    send: () => slot("composer-send", env.rootEl)!,
    async type(value: string) {
      await act(async () => {
        Object.assign(textarea(), { value });
        env.dispatch(textarea(), "input");
      });
    },
    async enter() {
      await act(async () => {
        env.dispatch(textarea(), "keydown", { key: "Enter" });
        await Promise.resolve();
      });
      await settle();
    },
    async openThread(id: string) {
      const row = all("thread-row").find(
        (n) => attr(n, "data-thread-id") === id,
      );
      assert.ok(row, `row ${id}`);
      await click(row);
    },
    async openHeaderMenu() {
      const trigger = find(
        env.rootEl,
        (n) => attr(n, "aria-label") === "Session actions",
      );
      assert.ok(trigger, "the header's menu");
      await act(async () => {
        env.dispatch(trigger, "pointerdown", {
          button: 0,
          ctrlKey: false,
          pointerType: "mouse",
        });
      });
      await settle();
    },
    async openRowMenu(id: string) {
      const row = all("thread-row").find(
        (n) => attr(n, "data-thread-id") === id,
      );
      assert.ok(row, `row ${id}`);
      await act(async () => {
        env.dispatch(row, "contextmenu", { clientX: 20, clientY: 20 });
      });
      await settle();
    },
    menuItems: () =>
      collect(env.body)
        .filter((n) => attr(n, "role") === "menuitem")
        .map((n) => textOf(n).trim()),
    async choose(label: string) {
      const item = collect(env.body).find(
        (n) => attr(n, "role") === "menuitem" && textOf(n).trim() === label,
      );
      assert.ok(item, `${label} in the menu`);
      await click(item);
    },
    button(label: string, within: Fake = env.body) {
      return collect(within).find(
        (n) => n.tagName === "button" && textOf(n).trim() === label,
      );
    },
    async unmount() {
      await act(async () => root.unmount());
      env.uninstall();
      demo.shutdown();
    },
  };
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (error: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

test("new session: it works in the project's folder at first and names its branch; in a separate copy it reads the base again and shows it, then Send makes the thread at that commit with the message's name", async () => {
  const inFolder = {
    commit: "0ddba110ddba110ddba110ddba110ddba110ddba",
    short: "0ddba11",
    subject: "Before",
    branch: "topic/header",
    folder: "/Users/demo/Relay Worktrees/relay",
  };
  let reads = 0;
  const base = deferred<SessionsMethods["worktree.base"]["result"]>();
  const create = deferred<void>();
  const page = await mountPage({
    intercept(method, _params, pass) {
      if (method === "worktree.base")
        return ++reads === 1
          ? Promise.resolve({ base: inFolder })
          : base.promise;
      if (method === "thread.create") return create.promise.then(pass);
      return undefined;
    },
  });
  try {
    assert.equal(page.place(), "project");
    assert.match(textOf(page.slot("where-chip")), /In the project’s folder/);
    assert.match(textOf(page.slot("project-branch")), /topic\/header/);
    assert.equal(page.slot("worktree-base"), undefined);

    await page.choosePlace("copy");
    assert.equal(page.place(), "copy");
    assert.match(textOf(page.slot("where-chip")), /In a separate working copy/);
    assert.equal(page.slot("project-branch"), undefined);
    // Read again: a copy starts at the commit there is now, never at one read before.
    assert.deepEqual(page.methodCalls("worktree.base"), [
      { projectId: "demo-project-relay" },
      { projectId: "demo-project-relay" },
    ]);
    assert.equal(
      textOf(page.slot("worktree-reading")).trim(),
      "Reading the project’s current commit…",
    );
    // Remembered for the project.
    const saved = JSON.parse(
      page.storage.getItem(PROJECT_DEFAULTS_STORAGE_KEY)!,
    ) as Record<string, Record<string, unknown>>;
    assert.equal(saved["demo-project-relay"]?.worktree, true);
    assert.equal(saved["demo-project-relay"]?.agent, "codex");

    // While reading, nothing can be sent.
    await page.type("Fix the İstanbul header, then the footer and the nav");
    await page.settle();
    assert.equal(attr(page.send(), "disabled"), "");

    const shown = {
      commit: "c0ffee00c0ffee00c0ffee00c0ffee00c0ffee00",
      short: "c0ffee0",
      subject: "Tidy the header",
      branch: "main",
      folder: "/Users/demo/Relay Worktrees/relay",
    };
    await act(async () => base.resolve({ base: shown }));
    await page.settle();
    const line = page.slot("worktree-commit")!;
    assert.match(textOf(line), /main/);
    assert.equal(textOf(page.slot("worktree-short")), "c0ffee0");
    assert.equal(textOf(page.slot("worktree-subject")), "Tidy the header");
    // The subject can be focused; its whole text is there on hover or focus.
    assert.equal(attr(page.slot("worktree-subject"), "tabindex"), "0");
    assert.equal(textOf(page.slot("worktree-subject-full")), "Tidy the header");
    assert.equal(
      textOf(page.slot("worktree-made-in")),
      "Made in /Users/demo/Relay Worktrees/relay. Ignored files, such as .env, are not copied.",
    );
    assert.equal(attr(page.send(), "disabled"), undefined);

    // Send: the thread is made at exactly the commit shown, named after the first words.
    await page.enter();
    assert.deepEqual(
      (page.methodCalls("thread.create")[0] as { worktree?: unknown }).worktree,
      { base: shown.commit, name: "fix-the-istanbul-header-then" },
    );
    const making = page.slot("worktree-making")!;
    assert.equal(attr(making, "role"), "status");
    assert.equal(attr(making, "aria-live"), "polite");
    assert.equal(textOf(making).trim(), "Making the working copy…");
  } finally {
    create.resolve();
    await page.unmount();
  }
});

test("new session: a refused base says the engine's sentence in the page's words, and Send stays disabled until it works in the folder", async () => {
  const page = await mountPage({
    intercept(method) {
      if (method === "worktree.base") {
        return Promise.reject(
          new SessionsError("invalid", WORKTREE_SENTENCES.S4),
        );
      }
      return undefined;
    },
  });
  try {
    await page.type("Fix the header");
    await page.settle();
    assert.equal(attr(page.send(), "disabled"), undefined);
    // The folder's branch is not known then, and nothing is said about it.
    assert.equal(page.slot("project-branch"), undefined);
    assert.equal(page.slot("worktree-refused"), undefined);
    await page.choosePlace("copy");
    const refused = page.slot("worktree-refused")!;
    assert.equal(attr(refused, "role"), "alert");
    assert.equal(
      textOf(refused),
      "Relay does not make working copies of a repository that uses filters, such as Git LFS.",
    );
    assert.equal(page.slot("worktree-made-in"), undefined);
    assert.equal(attr(page.send(), "disabled"), "");
    // Check again reads once more.
    const again = page.slot("worktree-check-again")!;
    assert.equal(attr(again, "aria-label"), "Check again");
    await page.click(again);
    assert.equal(page.methodCalls("worktree.base").length, 3);
    // In the folder: Send is back, and no copy is asked for.
    await page.choosePlace("project");
    assert.equal(page.slot("worktree-base"), undefined);
    assert.equal(attr(page.send(), "disabled"), undefined);
    await page.enter();
    const created = page.methodCalls("thread.create")[0] as {
      worktree?: unknown;
    };
    assert.ok(created, "the thread was made");
    assert.equal("worktree" in created, false);
  } finally {
    await page.unmount();
  }
});

test("new session: a refused create shows in the action error banner and the draft stays", async () => {
  const page = await mountPage({
    intercept(method) {
      if (method === "thread.create") {
        return Promise.reject(
          new SessionsError("invalid", WORKTREE_SENTENCES.S8),
        );
      }
      return undefined;
    },
  });
  try {
    await page.choosePlace("copy");
    await page.type("Fix the header");
    await page.settle();
    await page.enter();
    assert.match(
      textOf(page.slot("action-error-banner")),
      /Making the working copy took too long, so Relay stopped\./,
    );
    const textarea = find(page.env.rootEl, (n) => n.tagName === "textarea")!;
    assert.equal(
      (textarea as unknown as { value: string }).value,
      "Fix the header",
    );
    assert.equal(textOf(page.slot("worktree-making")).trim(), "");
  } finally {
    await page.unmount();
  }
});

test("new session: a project whose last one worked in a copy opens so and reads its base; the folder chosen, that is remembered", async () => {
  const page = await mountPage({
    remembered: { agent: "codex", worktree: true },
  });
  try {
    assert.equal(page.place(), "copy");
    assert.deepEqual(page.methodCalls("worktree.base"), [
      { projectId: "demo-project-relay" },
    ]);
    assert.equal(attr(page.slot("worktree-base"), "data-status"), "ready");
    assert.match(textOf(page.slot("worktree-commit")), /4f9c2e1/);
    await page.choosePlace("project");
    const saved = JSON.parse(
      page.storage.getItem(PROJECT_DEFAULTS_STORAGE_KEY)!,
    ) as Record<string, Record<string, unknown>>;
    assert.deepEqual(saved["demo-project-relay"], { agent: "codex" });
  } finally {
    await page.unmount();
  }
});

test("the header shows the copy's chip, with its folder in the name, and 'Working copy deleted' once Relay deleted it", async () => {
  const page = await mountPage();
  try {
    await page.openThread(DEMO_WORKTREE_THREAD);
    const chip = page.slot("worktree-chip")!;
    assert.ok(chip);
    assert.equal(attr(chip, "role"), "img");
    assert.equal(
      attr(chip, "aria-label"),
      "Working copy on the branch relay/split-the-cart-reducer, in /Users/demo/Relay Worktrees/storefront/split-the-cart-reducer",
    );
    assert.equal(attr(chip, "title"), attr(chip, "aria-label"));
    assert.match(textOf(chip), /relay\/split-the-cart-reducer/);
    // A thread without a copy has no chip.
    await page.openThread("demo-thread-idle");
    assert.equal(page.slot("worktree-chip"), undefined);
  } finally {
    await page.unmount();
  }
});

/** The page with the seeded copy's inspect and remove answered by `answers`. */
async function deletePage(answers: {
  inspect: Array<WorktreeInspection | Error>;
  remove?: Array<Error | undefined>;
}) {
  let inspects = 0;
  let removes = 0;
  const page = await mountPage({
    intercept(method) {
      if (method === "worktree.inspect") {
        const next =
          answers.inspect[Math.min(inspects, answers.inspect.length - 1)]!;
        inspects += 1;
        return next instanceof Error
          ? Promise.reject(next)
          : Promise.resolve({ worktree: next });
      }
      if (method === "worktree.remove" && answers.remove) {
        const next = answers.remove[removes];
        removes += 1;
        if (next) return Promise.reject(next);
      }
      return undefined;
    },
  });
  await page.openThread(DEMO_WORKTREE_THREAD);
  await page.openHeaderMenu();
  await page.choose("Delete working copy…");
  return page;
}

const SEEDED: WorktreeInspection = {
  path: "/Users/demo/Relay Worktrees/storefront/split-the-cart-reducer",
  branch: "relay/split-the-cart-reducer",
  base: DEMO_BASE_COMMIT,
  exists: true,
  changed: 0,
  files: [],
  ignored: 0,
  lostCommits: 0,
  keepsBranch: false,
  // The demo engine's own, so its remove goes through.
  fingerprint: `${DEMO_WORKTREE_THREAD}:0`,
};

test("delete dialog: a clean copy says its branch goes with it; Delete sends the fingerprint and closes", async () => {
  const page = await deletePage({ inspect: [SEEDED], remove: [undefined] });
  try {
    const dialog = page.slot("delete-worktree-dialog")!;
    assert.ok(dialog, "the dialog opened");
    assert.match(textOf(dialog), /Delete the working copy\?/);
    assert.equal(textOf(page.slot("delete-worktree-folder")), SEEDED.path);
    assert.equal(textOf(page.slot("delete-worktree-branch")), SEEDED.branch);
    assert.equal(page.slot("delete-worktree-changes"), undefined);
    assert.equal(
      textOf(page.slot("delete-worktree-branch-fate")),
      "The branch relay/split-the-cart-reducer has no new commits and goes with it.",
    );
    await page.click(page.slot("delete-worktree-confirm"));
    assert.deepEqual(page.methodCalls("worktree.remove"), [
      { threadId: DEMO_WORKTREE_THREAD, fingerprint: SEEDED.fingerprint },
    ]);
    assert.equal(page.slot("delete-worktree-dialog"), undefined, "closed");
  } finally {
    await page.unmount();
  }
});

test("delete dialog: with changes it lists them and says how many more; Delete closes it and the copy reads deleted", async () => {
  const files = Array.from({ length: 20 }, (_, i) => `src/file-${i}.ts`);
  const page = await mountPage({
    intercept(method) {
      if (method === "worktree.inspect") {
        return Promise.resolve({
          worktree: {
            ...SEEDED,
            changed: 25,
            files,
            keepsBranch: true,
          },
        });
      }
      return undefined;
    },
  });
  try {
    await page.openThread(DEMO_WORKTREE_THREAD);
    await page.openHeaderMenu();
    await page.choose("Delete working copy…");
    const changes = page.slot("delete-worktree-changes")!;
    assert.match(textOf(changes), /^25 uncommitted changes will be lost:/);
    assert.equal(
      collect(page.slot("delete-worktree-files")!).filter(
        (n) => n.tagName === "li",
      ).length,
      20,
    );
    assert.equal(textOf(page.slot("delete-worktree-more")), "and 5 more");
    assert.equal(
      textOf(page.slot("delete-worktree-branch-fate")),
      "The branch relay/split-the-cart-reducer stays, with its commits.",
    );
    const confirm = page.slot("delete-worktree-confirm")!;
    assert.equal(textOf(confirm).trim(), "Delete working copy");
    await page.click(confirm);
    assert.equal(page.slot("delete-worktree-dialog"), undefined, "closed");
    assert.deepEqual(page.methodCalls("worktree.remove"), [
      {
        threadId: DEMO_WORKTREE_THREAD,
        fingerprint: `${DEMO_WORKTREE_THREAD}:0`,
      },
    ]);
    // After deletion: the chip says so, the composer says why and Send stays disabled.
    const chip = page.slot("worktree-chip")!;
    assert.equal(attr(chip, "data-removed"), "true");
    assert.equal(attr(chip, "aria-label"), "Working copy deleted");
    assert.equal(
      textOf(page.slot("composer-worktree-deleted")).trim(),
      "This session’s working copy was deleted.",
    );
    await page.type("one more thing");
    await page.settle();
    assert.equal(attr(page.send(), "disabled"), "");
    await page.enter();
    assert.equal(page.methodCalls("thread.send").length, 0);
    // The menu no longer offers to delete it; Archive and Remove stay.
    await page.openHeaderMenu();
    const items = page.menuItems();
    assert.ok(!items.includes("Delete working copy…"), JSON.stringify(items));
    assert.ok(items.includes("Archive") && items.includes("Remove"));
  } finally {
    await page.unmount();
  }
});

test("once the copy is deleted, Changes says so instead of showing the deleted copy's last diff, and the header counts no files", async () => {
  const page = await mountPage();
  try {
    await page.openThread(DEMO_WORKTREE_THREAD);
    await page.click(page.slot("changes-button")!);
    await page.settle();
    assert.ok(page.slot("changes-panel"), "the panel is open");
    assert.equal(page.slot("changes-worktree-deleted"), undefined);

    await page.openHeaderMenu();
    await page.choose("Delete working copy…");
    await page.settle();
    await page.click(page.slot("delete-worktree-confirm")!);
    await page.settle();

    assert.equal(
      textOf(page.slot("changes-worktree-deleted")).trim(),
      "This session’s working copy was deleted.",
    );
    assert.equal(page.slot("changes-failed"), undefined);
    assert.equal(page.slot("changes-file"), undefined);
    assert.equal(page.slot("changes-count"), undefined);
  } finally {
    await page.unmount();
  }
});

test("delete dialog: it says the ignored entries that go too, the commits on no branch as a warning, and a cut listing as “or more”", async () => {
  const files = Array.from({ length: 20 }, (_, i) => `src/file-${i}.ts`);
  const page = await deletePage({
    inspect: [
      {
        ...SEEDED,
        changed: 5000,
        files,
        changedMore: true,
        ignored: 1000,
        ignoredMore: true,
        lostCommits: 2,
        keepsBranch: true,
      },
    ],
  });
  try {
    assert.match(
      textOf(page.slot("delete-worktree-changes")),
      /^5,000 or more uncommitted changes will be lost:/,
    );
    assert.equal(
      textOf(page.slot("delete-worktree-ignored")),
      "1,000 or more ignored files or folders, such as .env or node_modules, are deleted too.",
    );
    const lost = page.slot("delete-worktree-lost-commits")!;
    assert.equal(
      textOf(lost),
      "2 commits that are on no branch are lost with it.",
    );
    // A warning, in the tone of the dialog's other destructive text.
    assert.match(attr(lost, "class") ?? "", /\btext-crit\b/);
    assert.doesNotMatch(
      attr(page.slot("delete-worktree-ignored")!, "class") ?? "",
      /\btext-crit\b/,
    );
  } finally {
    await page.unmount();
  }

  // One of each, without the cut: the singular forms, and no "or more".
  const one = await deletePage({
    inspect: [
      {
        ...SEEDED,
        changed: 1,
        files: ["notes.md"],
        ignored: 1,
        lostCommits: 1,
      },
    ],
  });
  try {
    assert.match(
      textOf(one.slot("delete-worktree-changes")),
      /^1 uncommitted change will be lost:/,
    );
    assert.equal(
      textOf(one.slot("delete-worktree-ignored")),
      "1 ignored file or folder, such as .env or node_modules, is deleted too.",
    );
    assert.equal(
      textOf(one.slot("delete-worktree-lost-commits")),
      "1 commit that is on no branch is lost with it.",
    );
  } finally {
    await one.unmount();
  }

  // Nothing ignored and nothing on no branch: neither line.
  const clean = await deletePage({ inspect: [SEEDED] });
  try {
    assert.equal(clean.slot("delete-worktree-ignored"), undefined);
    assert.equal(clean.slot("delete-worktree-lost-commits"), undefined);
  } finally {
    await clean.unmount();
  }
});

test("the delete dialog's new lines take the plural forms of each language", () => {
  const ru = tFor("ru");
  const pl = tFor("pl");
  assert.equal(
    ru("sessions.worktree.lostCommits", { count: 1 }),
    "Вместе с ней теряется 1 коммит, которого нет ни в одной ветке.",
  );
  assert.equal(
    ru("sessions.worktree.lostCommits", { count: 3 }),
    "Вместе с ней теряются 3 коммита, которых нет ни в одной ветке.",
  );
  assert.equal(
    ru("sessions.worktree.lostCommits", { count: 5 }),
    "Вместе с ней теряются 5 коммитов, которых нет ни в одной ветке.",
  );
  assert.equal(
    pl("sessions.worktree.ignoredDeleted", { count: 2 }),
    "Usunięte zostaną też 2 ignorowane pliki lub foldery, takie jak .env lub node_modules.",
  );
  assert.equal(
    pl("sessions.worktree.ignoredDeleted", { count: 5 }),
    "Usuniętych zostanie też 5 ignorowanych plików lub folderów, takich jak .env lub node_modules.",
  );
  // Turkish has one form, and says "at least" for a cut listing.
  assert.equal(
    tr("sessions.worktree.changesLostMore", { count: 20 }),
    "Commit’lenmemiş en az 20 değişiklik kaybolacak:",
  );
  assert.equal(
    tr("sessions.worktree.lostCommits", { count: 2 }),
    "Hiçbir dalda olmayan 2 commit de onunla birlikte kaybolur.",
  );
});

test("delete dialog: a folder already gone says Relay forgets it", async () => {
  const page = await deletePage({
    inspect: [{ ...SEEDED, exists: false, changed: 0, files: [] }],
  });
  try {
    assert.equal(
      textOf(page.slot("delete-worktree-gone")),
      "Its folder is already gone. Relay forgets it.",
    );
    assert.equal(page.slot("delete-worktree-changes"), undefined);
  } finally {
    await page.unmount();
  }
});

test("delete dialog: S12 says so and looks again; S13 and S14 say so and keep the dialog", async () => {
  const changed = {
    ...SEEDED,
    changed: 1,
    files: ["notes.md"],
    fingerprint: "f-2",
  };
  const page = await deletePage({
    inspect: [SEEDED, changed],
    remove: [
      new SessionsError("invalid", WORKTREE_SENTENCES.S12),
      new SessionsError("busy", WORKTREE_SENTENCES.S13),
      new SessionsError("invalid", WORKTREE_SENTENCES.S14),
    ],
  });
  try {
    assert.equal(page.methodCalls("worktree.inspect").length, 1);
    await page.click(page.slot("delete-worktree-confirm"));
    assert.equal(
      textOf(page.slot("delete-worktree-error")),
      "The working copy changed since you looked. Check it again.",
    );
    // Looked at again: the new look is shown, and Delete sends its fingerprint.
    assert.equal(page.methodCalls("worktree.inspect").length, 2);
    assert.match(
      textOf(page.slot("delete-worktree-changes")),
      /^1 uncommitted change will be lost:/,
    );
    await page.click(page.slot("delete-worktree-confirm"));
    assert.equal(
      textOf(page.slot("delete-worktree-error")),
      "The working copy cannot be deleted while the session runs or while commands it started still run.",
    );
    assert.ok(page.slot("delete-worktree-dialog"), "kept");
    await page.click(page.slot("delete-worktree-confirm"));
    assert.equal(
      textOf(page.slot("delete-worktree-error")),
      "Relay could not delete the working copy.",
    );
    assert.ok(page.slot("delete-worktree-dialog"), "kept");
    assert.equal(page.methodCalls("worktree.inspect").length, 2);
    assert.deepEqual(
      page
        .methodCalls("worktree.remove")
        .map((p) => (p as { fingerprint: string }).fingerprint),
      [SEEDED.fingerprint, "f-2", "f-2"],
    );
  } finally {
    await page.unmount();
  }
});

test("the list row's menu offers to delete the copy, next to Archive and Remove; Remove says the copy stays", async () => {
  const page = await mountPage();
  try {
    await page.openRowMenu(DEMO_WORKTREE_THREAD);
    const items = page.menuItems();
    assert.ok(items.includes("Delete working copy…"), JSON.stringify(items));
    assert.ok(items.indexOf("Delete working copy…") < items.indexOf("Remove"));
    await page.choose("Remove");
    assert.equal(
      textOf(page.slot("remove-worktree-stays")),
      "Its working copy stays at /Users/demo/Relay Worktrees/storefront/split-the-cart-reducer, with the branch relay/split-the-cart-reducer.",
    );
    // A thread with no copy: neither.
    await page.click(page.button("Cancel"));
    await page.openRowMenu("demo-thread-idle");
    assert.ok(!page.menuItems().includes("Delete working copy…"));
  } finally {
    await page.unmount();
  }
});

test("removing a project with a live copy says the copies stay in their folders", async () => {
  const page = await mountPage();
  try {
    const menu = (projectName: string) =>
      collect(page.env.body).find(
        (n) =>
          n.tagName === "button" &&
          attr(n, "aria-label")?.includes(projectName) === true &&
          attr(n, "aria-haspopup") === "menu",
      );
    const trigger = menu("storefront");
    assert.ok(trigger, "the project's menu");
    await act(async () => {
      page.env.dispatch(trigger, "pointerdown", {
        button: 0,
        ctrlKey: false,
        pointerType: "mouse",
      });
    });
    await page.settle();
    const remove = page.menuItems().find((label) => /^Remove/.test(label));
    assert.ok(remove, JSON.stringify(page.menuItems()));
    await page.choose(remove);
    assert.equal(
      textOf(page.slot("remove-project-worktrees")),
      "The working copies of its sessions stay in their folders.",
    );
  } finally {
    await page.unmount();
  }
});

test("removing a project whose only live copy belongs to an archived session says it too", async () => {
  let archived = false;
  const page = await mountPage({
    intercept: (method, params, pass) =>
      method === "state.get"
        ? pass().then((answer) => {
            // The engine leaves archived sessions out unless they are asked for.
            const state = answer as SessionsMethods["state.get"]["result"];
            const all =
              (params as SessionsMethods["state.get"]["params"]).archived ===
              true;
            if (all) archived = true;
            return {
              ...state,
              threads: state.threads.flatMap((thread) =>
                !thread.worktree
                  ? [thread]
                  : all
                    ? [{ ...thread, archived: true }]
                    : [],
              ),
            };
          })
        : undefined,
  });
  try {
    const trigger = collect(page.env.body).find(
      (n) =>
        n.tagName === "button" &&
        attr(n, "aria-label")?.includes("storefront") === true &&
        attr(n, "aria-haspopup") === "menu",
    );
    assert.ok(trigger, "the project's menu");
    await act(async () => {
      page.env.dispatch(trigger, "pointerdown", {
        button: 0,
        ctrlKey: false,
        pointerType: "mouse",
      });
    });
    await page.settle();
    assert.equal(archived, false, "asked only when the dialog opens");
    await page.choose(page.menuItems().find((l) => /^Remove/.test(l))!);
    assert.equal(
      textOf(page.slot("remove-project-worktrees")),
      "The working copies of its sessions stay in their folders.",
    );
  } finally {
    await page.unmount();
  }
});

test("the palette opens the working copy's folder by the thread's id", async () => {
  const written: string[] = [];
  const navigatorObject = globalThis.navigator as unknown as Record<
    string,
    unknown
  >;
  const before = Object.getOwnPropertyDescriptor(navigatorObject, "clipboard");
  Object.defineProperty(navigatorObject, "clipboard", {
    configurable: true,
    value: { writeText: async (text: string) => void written.push(text) },
  });
  const page = await mountPage();
  try {
    await page.openThread(DEMO_WORKTREE_THREAD);
    const win = globalThis.window as unknown as EventTarget;
    const press = async () => {
      await act(async () => {
        win.dispatchEvent(
          Object.assign(new Event("keydown", { cancelable: true }), {
            key: "k",
            metaKey: true,
            ctrlKey: false,
            altKey: false,
            shiftKey: false,
          }),
        );
      });
      await page.settle();
    };
    await press();
    const labels = page
      .all("command-palette-item")
      .map((n) => textOf(n).trim());
    assert.ok(
      labels.includes("Show the working copy’s folder in Finder"),
      JSON.stringify(labels),
    );
    assert.ok(labels.includes("Open the working copy’s folder in Terminal"));
    assert.ok(!labels.some((l) => l.includes("project’s folder")));
    const item = page
      .all("command-palette-item")
      .find(
        (n) =>
          textOf(n).trim() === "Open the working copy’s folder in Terminal",
      );
    await page.click(item);
    assert.deepEqual(page.folders, [
      ["demo-project-storefront", "terminal", DEMO_WORKTREE_THREAD],
    ]);
  } finally {
    await page.unmount();
    if (before) Object.defineProperty(navigatorObject, "clipboard", before);
    else Reflect.deleteProperty(navigatorObject, "clipboard");
  }
});

test("a device page offers neither the choice of place nor deleting a copy, and shows the chip only", async () => {
  const page = await mountPage({ desktop: false });
  try {
    assert.equal(page.slot("where-chip"), undefined);
    assert.equal(page.slot("worktree-choice"), undefined);
    assert.equal(page.slot("worktree-making"), undefined);
    await page.openThread(DEMO_WORKTREE_THREAD);
    assert.ok(page.slot("worktree-chip"), "the chip shows");
    await page.openHeaderMenu();
    assert.ok(!page.menuItems().includes("Delete working copy…"));
    await page.openRowMenu(DEMO_WORKTREE_THREAD);
    assert.ok(!page.menuItems().includes("Delete working copy…"));
    assert.equal(page.methodCalls("worktree.base").length, 0);
    assert.equal(page.methodCalls("worktree.inspect").length, 0);
  } finally {
    await page.unmount();
  }
});

// ---------------------------------------------------------------- Settings

type SettingsViews = {
  WorktreeFolderRow: typeof import("../src/pages/settings/SessionSettings").WorktreeFolderRow;
};
let settingsViews: Promise<SettingsViews> | undefined;
function loadSettings(): Promise<SettingsViews> {
  settingsViews ??= importWithDocument(
    () => import("../src/pages/settings/SessionSettings"),
  ).then((m) => ({ WorktreeFolderRow: m.WorktreeFolderRow }));
  return settingsViews;
}

async function folderRow(
  folders: SessionWorktreeFolder[],
  answers: {
    pick?: SessionWorktreeFolderAnswer | null;
    set?: SessionWorktreeFolderAnswer;
  } = {},
) {
  const { WorktreeFolderRow } = await loadSettings();
  const env = mountRadixDom();
  const calls: unknown[][] = [];
  let reads = 0;
  const api = {
    sessionsWorktreeFolder: async () => {
      calls.push(["folder"]);
      return folders[Math.min(reads++, folders.length - 1)];
    },
    sessionsPickWorktreeFolder: async () => {
      calls.push(["pick"]);
      return answers.pick === undefined ? { saved: true } : answers.pick;
    },
    sessionsSetWorktreeFolder: async (path: string | null) => {
      calls.push(["set", path]);
      return answers.set ?? { saved: true };
    },
  } as unknown as Relay["api"];
  const action = (async (_name: string, fn: () => Promise<unknown>) => (
    await fn(),
    true
  )) as Relay["action"];
  const { createRoot } = await import("react-dom/client");
  const root = createRoot(env.rootEl as unknown as Element);
  const settle = () =>
    act(async () => {
      for (let i = 0; i < 4; i += 1) await new Promise((r) => setTimeout(r, 0));
    });
  await act(async () =>
    root.render(
      createElement(
        I18nContext.Provider,
        { value: i18nValue("en") },
        createElement(WorktreeFolderRow, {
          api,
          action,
          busy: "",
          t: testT("en"),
        }),
      ),
    ),
  );
  await settle();
  const slot = (name: string) =>
    collect(env.rootEl).find((n) => attr(n, "data-slot") === name);
  return {
    calls,
    slot,
    text: () => textOf(env.rootEl),
    click: async (node: Fake | undefined) => {
      assert.ok(node);
      await act(async () => {
        env.dispatch(node, "click", { detail: 1 });
      });
      await settle();
    },
    done: async () => {
      await act(async () => root.unmount());
      env.uninstall();
    },
  };
}

test("Settings: the working copies' folder row shows the default, and Choose… keeps a folder and reads it again", async () => {
  const s = await folderRow([
    { path: "/Users/demo/Relay Worktrees", chosen: false },
    { path: "/Volumes/Work/copies", chosen: true },
  ]);
  try {
    assert.deepEqual(s.calls, [["folder"]]);
    assert.match(s.text(), /Folder for working copies/);
    assert.match(
      s.text(),
      /New sessions in a separate working copy are made here, in a folder per project\./,
    );
    assert.equal(
      textOf(s.slot("worktree-folder-path")),
      "/Users/demo/Relay Worktrees",
    );
    assert.equal(
      attr(s.slot("worktree-folder-path"), "title"),
      "/Users/demo/Relay Worktrees",
    );
    // The default: nothing to go back to.
    assert.equal(s.slot("worktree-folder-default"), undefined);
    const choose = s.slot("worktree-folder-choose")!;
    assert.equal(textOf(choose).trim(), "Choose…");
    await s.click(choose);
    assert.deepEqual(s.calls, [["folder"], ["pick"], ["folder"]]);
    assert.equal(
      textOf(s.slot("worktree-folder-path")),
      "/Volumes/Work/copies",
    );
    assert.equal(s.slot("worktree-folder-refused"), undefined);
  } finally {
    await s.done();
  }
});

test("Settings: a chosen folder offers Use the default, which sets none", async () => {
  const s = await folderRow([
    { path: "/Volumes/Work/copies", chosen: true },
    { path: "/Users/demo/Relay Worktrees", chosen: false },
  ]);
  try {
    const back = s.slot("worktree-folder-default")!;
    assert.equal(textOf(back).trim(), "Use the default");
    await s.click(back);
    assert.deepEqual(s.calls, [["folder"], ["set", null], ["folder"]]);
    assert.equal(s.slot("worktree-folder-default"), undefined);
  } finally {
    await s.done();
  }
});

test("Settings: each refusal of a folder is said in the page's own words, and nothing is read again", async () => {
  for (const [refused, sentence] of [
    ["not-absolute", "Choose a full path."],
    ["data-folder", "Relay’s own data folder cannot hold working copies."],
    ["not-a-folder", "That is a file, not a folder."],
  ] as const) {
    const s = await folderRow(
      [{ path: "/Users/demo/Relay Worktrees", chosen: false }],
      { pick: { saved: false, refused } },
    );
    try {
      await s.click(s.slot("worktree-folder-choose"));
      const said = s.slot("worktree-folder-refused")!;
      assert.equal(attr(said, "role"), "alert", refused);
      assert.equal(textOf(said).trim(), sentence, refused);
      assert.deepEqual(s.calls, [["folder"], ["pick"]], refused);
    } finally {
      await s.done();
    }
  }
  // Nothing chosen in the dialog: nothing said.
  const none = await folderRow(
    [{ path: "/Users/demo/Relay Worktrees", chosen: false }],
    { pick: null },
  );
  try {
    await none.click(none.slot("worktree-folder-choose"));
    assert.equal(none.slot("worktree-folder-refused"), undefined);
    assert.deepEqual(none.calls, [["folder"], ["pick"]]);
  } finally {
    await none.done();
  }
});
