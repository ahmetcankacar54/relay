import test from "node:test";
import assert from "node:assert/strict";
import { act, createElement, Fragment, type ReactElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { TooltipProvider } from "../src/components/ui/tooltip";
import { RelayContext, type Relay } from "../src/data/relay-context";
import { I18nContext } from "../src/data/i18n";
import {
  DEFAULT_SETTINGS,
  type RelaySettings,
  type SessionCliInfoAnswer,
  type SessionCliPathAnswer,
  type SettingsPatch,
  type Snapshot,
} from "../shared/types";
import { find, textOf, type Fake } from "./fake-dom";
import { i18nValue, testT } from "./i18n";
import { attr, collect, importWithDocument, mountRadixDom } from "./radix-dom";

// Radix decides when it is imported whether its layout effects run: the Settings page (its
// selects) loads with a document present, before anything else loads Radix in this process.
type Views = {
  Settings: typeof import("../src/pages/Settings").Settings;
  SessionsGroup: typeof import("../src/pages/settings/SessionSettings").SessionsGroup;
  SessionNotificationGroup: typeof import("../src/pages/settings/SessionSettings").SessionNotificationGroup;
  SessionCliRows: typeof import("../src/pages/settings/SessionSettings").SessionCliRows;
};
let viewsPromise: Promise<Views> | undefined;
function loadViews(): Promise<Views> {
  viewsPromise ??= importWithDocument(() =>
    Promise.all([
      import("../src/pages/Settings"),
      import("../src/pages/settings/SessionSettings"),
    ]),
  ).then(([page, sessions]) => ({
    Settings: page.Settings,
    SessionsGroup: sessions.SessionsGroup,
    SessionNotificationGroup: sessions.SessionNotificationGroup,
    SessionCliRows: sessions.SessionCliRows,
  }));
  return viewsPromise;
}

function relayFor(
  settings: RelaySettings,
  platform = "darwin",
  updates: SettingsPatch[] = [],
): Relay {
  return {
    api: {
      claudeLaunch: async () => ({ quicOff: false }),
      menuBarTitle: async () => ({ items: ["five-hour"] }),
      updateSettings: async (patch: SettingsPatch) => {
        updates.push(patch);
        return settings;
      },
    },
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
    data: {
      settings,
      usage: {},
      accounts: [],
      authFlows: [],
      diagnostics: { platform, version: "2.1.0" },
    } as unknown as Snapshot,
    accounts: [],
    version: "0.4.2",
    action: (async (_name: string, fn: () => Promise<unknown>) => (
      await fn(),
      true
    )) as Relay["action"],
  } as unknown as Relay;
}

const wrap = (node: ReactElement, relay: Relay, language: "tr" | "en") =>
  createElement(
    TooltipProvider,
    null,
    createElement(
      I18nContext.Provider,
      { value: i18nValue(language) },
      createElement(RelayContext.Provider, { value: relay }, node),
    ),
  );

const STORED: RelaySettings = {
  ...DEFAULT_SETTINGS,
  sessions: {
    defaultAccess: "read",
    notify: { approval: true, answer: false, failure: true, finished: true },
    notificationTitles: false,
    keepAwake: false,
    cliPaths: { codex: "/opt/codex/bin/codex" },
  },
};

/** A switch's state in static markup, whichever way round its attributes are. */
const checkedIn = (html: string) => (id: string) =>
  new RegExp(
    `id="${id}"[^>]*aria-checked="(true|false)"|aria-checked="(true|false)"[^>]*id="${id}"`,
  )
    .exec(html)
    ?.slice(1)
    .find(Boolean);

test("Settings has a Sessions section: the default access with what it does, agents that give each other work, the working copies' folder, keeping the Mac awake, and which events notify in one line", async () => {
  const { Settings } = await loadViews();
  const section = (tab: "oturumlar" | "genel", settings = DEFAULT_SETTINGS) =>
    renderToStaticMarkup(
      wrap(createElement(Settings, { tab }), relayFor(settings), "en"),
    );
  assert.doesNotMatch(section("genel"), /id="settings-sessions"/);
  const html = section("oturumlar");
  const group = html.slice(html.indexOf('id="settings-sessions"'));
  for (const re of [
    />Sessions</,
    /for="sessions-default-access"[^>]*>Default access for new sessions</,
    // The default for a store from before the settings: Can edit, as a new session started then.
    /id="sessions-default-access"[\s\S]*?>Can edit</,
    // The note of the chosen mode, in the access picker's words, for each agent.
    />Claude<\/dt><dd>Edits files and runs common file commands; asks before other commands\./,
    />Codex<\/dt><dd>Edits and runs commands inside the project and temporary folders; asks before reaching outside\./,
    />Antigravity<\/dt><dd>Edits files without asking; asks before commands, which start in its sandbox\./,
    /A project you already used keeps the access you chose there\./,
    // Right after what the default access does.
    /data-slot="default-access-notes"[\s\S]*>Agents can give each other work<[\s\S]*with no more access than the session has\.[\s\S]*>Folder for working copies</,
    />Keep this Mac awake while an agent works<[\s\S]*The display may still sleep\./,
    // Which events notify has its home with the other notifications: one line here, and the way there.
    />Notifications<[\s\S]*data-slot="sessions-notifying">Approvals, Questions,? and Failed turns<[\s\S]*href="#\/ayarlar\/bildirimler"/,
  ])
    assert.match(group, re);
  assert.equal(checkedIn(group)("sessions-keep-awake"), "true");
  assert.equal(checkedIn(group)("sessions-delegation"), "true");
  assert.doesNotMatch(group, /sessions-notify-|sessions-notification-titles/);
  // Where each CLI is has its home in Advanced only.
  assert.doesNotMatch(group, /Codex CLI|Antigravity CLI|Choose file/);
  const silent = section("oturumlar", {
    ...DEFAULT_SETTINGS,
    sessions: {
      notify: {
        approval: false,
        answer: false,
        failure: false,
        finished: false,
      },
    },
  });
  assert.match(silent, /data-slot="sessions-notifying">Off</);
});

test("the sessions' events are among the notifications, each with when it fires, and so is the title a notification shows", async () => {
  const { Settings } = await loadViews();
  const html = renderToStaticMarkup(
    wrap(
      createElement(Settings, { tab: "bildirimler" }),
      relayFor(DEFAULT_SETTINGS),
      "en",
    ),
  );
  const at = (id: string) => html.indexOf(`id="${id}"`);
  // After the accounts' events and before where the same events are posted.
  assert.ok(
    at("settings-session-notifications") > at("settings-notifications"),
  );
  assert.ok(
    at("settings-remote-notify") > at("settings-session-notifications"),
  );
  const group = html.slice(
    at("settings-session-notifications"),
    at("settings-remote-notify"),
  );
  for (const re of [
    />Sessions</,
    />Approvals<[\s\S]*Notifies you when an agent needs your approval\./,
    />Questions<[\s\S]*Notifies you when an agent asks you a question\./,
    />Failed turns<[\s\S]*Notifies you when a turn fails\./,
    />Finished turns<[\s\S]*Notifies you when a turn finishes\./,
    />Show session titles in notifications<[\s\S]*A title can be the first words of your message, and a notification may show on the lock screen\. Off, it names the agent instead\./,
  ])
    assert.match(group, re);
  // The switches read their defaults: every event but a finished turn.
  const checked = checkedIn(group);
  assert.equal(checked("sessions-notify-approval"), "true");
  assert.equal(checked("sessions-notify-answer"), "true");
  assert.equal(checked("sessions-notify-failure"), "true");
  assert.equal(checked("sessions-notify-finished"), "false");
  // Titles in notifications are on by default: what a notification said before the setting.
  assert.equal(checked("sessions-notification-titles"), "true");
});

test("the Sessions groups in Turkish use the glossary's words and show the stored choices", async () => {
  const { SessionsGroup, SessionNotificationGroup } = await loadViews();
  const html = [SessionsGroup, SessionNotificationGroup]
    .map((group) =>
      renderToStaticMarkup(wrap(createElement(group), relayFor(STORED), "tr")),
    )
    .join("");
  for (const re of [
    />Oturumlar</,
    />Yeni oturumların erişimi</,
    />Salt okunur</,
    /Daha önce kullandığın bir proje, orada seçtiğin erişimi korur\./,
    />Onaylar</,
    />Bir ajan çalışırken bu Mac’i uyanık tut</,
    />Ekran yine de uyuyabilir\.</,
    />Bildirimlerde oturum başlıklarını göster</,
  ])
    assert.match(html, re);
  assert.doesNotMatch(html, /kip/);
  assert.match(
    html,
    /id="sessions-notify-answer"[^>]*aria-checked="false"|aria-checked="false"[^>]*id="sessions-notify-answer"/,
  );
  assert.match(
    html,
    /id="sessions-notify-finished"[^>]*aria-checked="true"|aria-checked="true"[^>]*id="sessions-notify-finished"/,
  );
  assert.match(
    html,
    /id="sessions-keep-awake"[^>]*aria-checked="false"|aria-checked="false"[^>]*id="sessions-keep-awake"/,
  );
  assert.match(
    html,
    /id="sessions-notification-titles"[^>]*aria-checked="false"|aria-checked="false"[^>]*id="sessions-notification-titles"/,
  );
});

test("keeping the Mac awake is offered on macOS only", async () => {
  const { SessionsGroup } = await loadViews();
  const html = (platform: string) =>
    renderToStaticMarkup(
      wrap(
        createElement(SessionsGroup),
        relayFor(DEFAULT_SETTINGS, platform),
        "en",
      ),
    );
  assert.match(html("darwin"), /sessions-keep-awake/);
  for (const platform of ["linux", "win32", "preview"]) {
    assert.doesNotMatch(
      html(platform),
      /sessions-keep-awake|Keep this Mac awake/,
      platform,
    );
    assert.match(html(platform), /sessions-default-access/, platform);
  }
});

test("each control of the Sessions groups writes its setting and keeps the others as stored", async () => {
  const { SessionsGroup, SessionNotificationGroup } = await loadViews();
  const env = mountRadixDom();
  const updates: SettingsPatch[] = [];
  const { createRoot } = await import("react-dom/client");
  const root = createRoot(env.rootEl as unknown as Element);
  try {
    await act(async () =>
      root.render(
        wrap(
          createElement(
            Fragment,
            null,
            createElement(SessionsGroup),
            createElement(SessionNotificationGroup),
          ),
          relayFor(STORED, "darwin", updates),
          "en",
        ),
      ),
    );
    const byId = (id: string) => find(env.rootEl, (n) => attr(n, "id") === id)!;
    const stored = {
      defaultAccess: "read" as const,
      notify: { approval: true, answer: false, failure: true, finished: true },
      notificationTitles: false,
      keepAwake: false,
      // Never chosen in this store: on, and carried so.
      delegation: true,
    };
    // Every switch sends the whole group (a patch of `sessions` replaces it), never a CLI path.
    for (const [id, expected] of [
      [
        "sessions-notify-approval",
        { ...stored, notify: { ...stored.notify, approval: false } },
      ],
      [
        "sessions-notify-answer",
        { ...stored, notify: { ...stored.notify, answer: true } },
      ],
      [
        "sessions-notify-failure",
        { ...stored, notify: { ...stored.notify, failure: false } },
      ],
      [
        "sessions-notify-finished",
        { ...stored, notify: { ...stored.notify, finished: false } },
      ],
      ["sessions-notification-titles", { ...stored, notificationTitles: true }],
      ["sessions-keep-awake", { ...stored, keepAwake: true }],
      ["sessions-delegation", { ...stored, delegation: false }],
    ] as const) {
      updates.length = 0;
      await act(async () => env.dispatch(byId(id), "click", { detail: 1 }));
      assert.deepEqual(updates, [{ sessions: expected }], id);
    }
  } finally {
    await act(async () => root.unmount());
    env.uninstall();
  }
});

// The fake DOM cannot open a Radix select (its list is drawn in a portal it never mounts): the
// list and a choice made in it are proven in the browser (e2e/preview.spec.ts, "settings
// sessions"); here, the modes it lists and what a choice sends.
test("the default access select lists the four modes, never Full access, and a choice sends the whole group", async () => {
  const { DEFAULT_ACCESS_MODES, sessionsPatch } =
    await import("../src/pages/settings/SessionSettings");
  assert.deepEqual(DEFAULT_ACCESS_MODES, ["read", "ask", "edit", "auto"]);
  const stored = {
    defaultAccess: "read" as const,
    notify: { approval: true, answer: false, failure: true, finished: true },
    notificationTitles: true,
    keepAwake: false,
    delegation: true,
    cliPaths: { codex: "/opt/codex/bin/codex" },
  };
  assert.deepEqual(sessionsPatch(stored, { defaultAccess: "auto" }), {
    defaultAccess: "auto",
    notify: stored.notify,
    notificationTitles: true,
    keepAwake: false,
    delegation: true,
  });
  assert.deepEqual(sessionsPatch(stored, { keepAwake: true }), {
    defaultAccess: "read",
    notify: stored.notify,
    notificationTitles: true,
    keepAwake: true,
    delegation: true,
  });
  assert.deepEqual(sessionsPatch(stored, { delegation: false }), {
    defaultAccess: "read",
    notify: stored.notify,
    notificationTitles: true,
    keepAwake: false,
    delegation: false,
  });
  assert.deepEqual(sessionsPatch(stored, { notificationTitles: false }), {
    defaultAccess: "read",
    notify: stored.notify,
    notificationTitles: false,
    keepAwake: false,
    delegation: true,
  });
});

test("the note under the select follows the chosen mode", async () => {
  const { SessionsGroup } = await loadViews();
  const notes = (defaultAccess: "read" | "ask" | "edit" | "auto") => {
    const html = renderToStaticMarkup(
      wrap(
        createElement(SessionsGroup),
        relayFor({ ...DEFAULT_SETTINGS, sessions: { defaultAccess } }),
        "en",
      ),
    );
    return (
      /data-slot="default-access-notes"[^>]*>([\s\S]*?)<\/dl>/.exec(
        html,
      )?.[1] ?? ""
    );
  };
  const t = testT("en");
  for (const mode of ["read", "ask", "edit", "auto"] as const)
    for (const agent of ["claude", "codex", "antigravity"] as const)
      assert.ok(
        notes(mode).includes(t(`sessions.accessNote.${agent}.${mode}`)),
        `${agent} ${mode}`,
      );
  assert.doesNotMatch(notes("auto"), /plan mode/i);
});

/** A promise and the hand that settles it. */
function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((r) => (resolve = r));
  return { promise, resolve };
}

const FOUND: SessionCliInfoAnswer = {
  codex: {
    path: "/Users/demo/.local/share/mise/installs/node/22.11.0/lib/node_modules/@openai/codex/bin/codex.js",
    chosen: false,
    found: true,
    version: "codex-cli 0.63.0",
  },
  antigravity: { chosen: false, found: false },
};

/** The two CLI rows on a fake DOM, with the calls they make recorded. */
async function cliRows(
  answers: SessionCliInfoAnswer[],
  pick: SessionCliPathAnswer | null = { saved: true },
) {
  const { SessionCliRows } = await loadViews();
  const env = mountRadixDom();
  const calls: unknown[][] = [];
  const reads: ReturnType<typeof deferred<SessionCliInfoAnswer>>[] = [];
  const api = {
    sessionsCliInfo: () => {
      calls.push(["info"]);
      const read = deferred<SessionCliInfoAnswer>();
      reads.push(read);
      return read.promise;
    },
    sessionsPickCli: async (agent: string) => {
      calls.push(["pick", agent]);
      return pick;
    },
    sessionsSetCliPath: async (agent: string, path: string | null) => {
      calls.push(["set", agent, path]);
      return { saved: true };
    },
  } as unknown as Relay["api"];
  const action = (async (_name: string, fn: () => Promise<unknown>) => (
    await fn(),
    true
  )) as Relay["action"];
  const { createRoot } = await import("react-dom/client");
  const root = createRoot(env.rootEl as unknown as Element);
  await act(async () =>
    root.render(
      wrap(
        createElement(SessionCliRows, {
          api,
          action,
          busy: "",
          t: testT("en"),
        }),
        relayFor(DEFAULT_SETTINGS),
        "en",
      ),
    ),
  );
  let next = 0;
  const answer = async () => {
    const read = reads.at(-1)!;
    await act(async () => {
      read.resolve(answers[Math.min(next, answers.length - 1)]);
      next += 1;
      await new Promise((r) => setTimeout(r, 0));
    });
  };
  const slot = (name: string, agent?: string) =>
    collect(env.rootEl)
      .filter((n) => attr(n, "data-slot") === name)
      .filter((n) => {
        if (!agent) return true;
        const described = attr(n, "aria-describedby");
        return described ? described === `sessions-cli-${agent}-label` : true;
      });
  const rowText = () => textOf(env.rootEl);
  return {
    env,
    calls,
    answer,
    slot,
    rowText,
    click: (node: Fake) =>
      act(async () => {
        env.dispatch(node, "click", { detail: 1 });
        await new Promise((r) => setTimeout(r, 0));
      }),
    done: async () => {
      await act(async () => root.unmount());
      env.uninstall();
    },
  };
}

test("the CLI rows read the versions when shown: checking, then found with its path and not found", async () => {
  const s = await cliRows([FOUND]);
  try {
    // One read, at once; both rows check, with the word for screen readers only.
    assert.deepEqual(s.calls, [["info"]]);
    const checking = s.slot("cli-checking");
    assert.equal(checking.length, 2);
    for (const node of checking) {
      assert.equal(attr(node, "role"), "status");
      assert.equal(textOf(node).trim(), "Checking…");
      assert.ok(
        collect(node).some(
          (n) =>
            /\bsr-only\b/.test(attr(n, "class") ?? "") &&
            textOf(n) === "Checking…",
        ),
      );
    }
    await s.answer();
    assert.equal(s.slot("cli-checking").length, 0);
    const text = s.rowText();
    assert.match(
      text,
      /Codex CLI[\s\S]*codex-cli 0\.63\.0[\s\S]*Antigravity CLI[\s\S]*Not found/,
    );
    // The path in use: cut in the middle, the whole path its tooltip.
    const [path] = s.slot("cli-path");
    assert.equal(attr(path, "title"), FOUND.codex.path);
    assert.match(textOf(path), /^\/Users\/demo\/.*…\/.*codex\.js$/);
    assert.ok([...textOf(path)].length <= 44);
    assert.match(attr(path, "class") ?? "", /font-mono/);
    // Found by Relay: nothing to clear.
    assert.equal(s.slot("cli-use-found").length, 0);
  } finally {
    await s.done();
  }
});

test("Check again reads once, showing its own row checking", async () => {
  const s = await cliRows([FOUND]);
  try {
    await s.answer();
    const [again] = s.slot("cli-check-again", "antigravity");
    assert.equal(attr(again, "aria-label"), "Check again");
    await s.click(again);
    assert.deepEqual(s.calls, [["info"], ["info"]]);
    // Only the row asked shows it checking; both buttons wait for the answer.
    assert.equal(s.slot("cli-checking").length, 1);
    assert.equal(attr(s.slot("cli-check-again", "codex")[0], "disabled"), "");
    await s.answer();
    assert.equal(s.slot("cli-checking").length, 0);
    assert.deepEqual(s.calls, [["info"], ["info"]]);
  } finally {
    await s.done();
  }
});

test("a CLI chosen by hand offers to go back to the one Relay finds, and says when the change is used", async () => {
  const chosen: SessionCliInfoAnswer = {
    ...FOUND,
    antigravity: {
      path: "/opt/agy/bin/agy",
      chosen: true,
      found: true,
      version: "agy 1.4.2",
    },
  };
  const s = await cliRows([chosen, FOUND]);
  try {
    await s.answer();
    const use = s.slot("cli-use-found");
    assert.equal(use.length, 1);
    assert.equal(textOf(use[0]).trim(), "Use the one Relay finds");
    assert.equal(s.slot("cli-changed").length, 0);
    await s.click(use[0]);
    assert.deepEqual(s.calls.slice(1), [
      ["set", "antigravity", null],
      ["info"],
    ]);
    const [said] = s.slot("cli-changed");
    assert.equal(textOf(said).trim(), "Used from the next message on.");
    assert.equal(attr(said, "role"), "status");
    await s.answer();
    assert.equal(s.slot("cli-use-found").length, 0);
    assert.match(s.rowText(), /Antigravity CLI[\s\S]*Not found/);
  } finally {
    await s.done();
  }
});

test("Choose file keeps a good file, and says each refusal in the page's own words", async () => {
  const good = await cliRows([FOUND], { saved: true });
  try {
    await good.answer();
    await good.click(good.slot("cli-choose", "codex")[0]);
    assert.deepEqual(good.calls.slice(1), [["pick", "codex"], ["info"]]);
    assert.match(good.rowText(), /Used from the next message on\./);
    assert.equal(good.slot("cli-refused").length, 0);
  } finally {
    await good.done();
  }
  // Nothing chosen in the dialog: nothing said, nothing read again.
  const none = await cliRows([FOUND], null);
  try {
    await none.answer();
    await none.click(none.slot("cli-choose", "codex")[0]);
    assert.deepEqual(none.calls.slice(1), [["pick", "codex"]]);
    assert.equal(
      none.slot("cli-changed").length + none.slot("cli-refused").length,
      0,
    );
  } finally {
    await none.done();
  }
  for (const [refused, sentence] of [
    ["not-found", "There is no file at that path."],
    ["not-a-file", "That is a folder or an app. Choose the CLI file itself."],
    ["not-runnable", "That file cannot be run. Choose the CLI file itself."],
  ] as const) {
    const s = await cliRows([FOUND], { saved: false, refused });
    try {
      await s.answer();
      await s.click(s.slot("cli-choose", "antigravity")[0]);
      const [said] = s.slot("cli-refused");
      assert.equal(attr(said, "role"), "alert", refused);
      assert.equal(textOf(said).trim(), sentence, refused);
      assert.equal(s.slot("cli-changed").length, 0, refused);
      // Not read again: nothing changed.
      assert.deepEqual(s.calls.slice(1), [["pick", "antigravity"]], refused);
    } finally {
      await s.done();
    }
  }
});

test("Advanced lists Codex and Antigravity right after Claude Code CLI, whose row is unchanged", async () => {
  const { Settings } = await loadViews();
  const relay = relayFor(DEFAULT_SETTINGS);
  const html = renderToStaticMarkup(
    wrap(createElement(Settings, { tab: "gelismis" }), relay, "en"),
  );
  assert.match(
    html,
    /Claude Code CLI<\/label>(?:(?!<button)[\s\S])*?2\.1\.0(?:(?!<button)[\s\S])*?<button[^>]*>Choose file<\/button>(?:(?!<label)[\s\S])*<label[^>]*><span id="sessions-cli-codex-label">Codex CLI<\/span><\/label>[\s\S]*?<span id="sessions-cli-antigravity-label">Antigravity CLI<\/span>/,
  );
  assert.ok(
    html.indexOf("Antigravity CLI") < html.indexOf("Diagnostics files"),
  );
});
