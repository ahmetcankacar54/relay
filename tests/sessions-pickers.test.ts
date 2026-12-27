import assert from "node:assert/strict";
import test from "node:test";
import { act, createElement, type FunctionComponent } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import type {
  AccountInfo,
  Agent,
  AgentInfo,
  Limits,
  Model,
  Op,
  Project,
  SessionsMethods,
  Thread,
  TurnOptions,
} from "../shared/sessions";
import { I18nContext } from "../src/data/i18n";
import { LOCALES } from "../shared/i18n/locales";
import { createDemoClient } from "../src/sessions/client/demo";
import { modelsFor } from "../src/sessions/client/demo-agents";
import {
  SessionsError,
  type Batch,
  type SessionsClient,
} from "../src/sessions/client/types";
import {
  PROJECT_DEFAULTS_STORAGE_KEY,
  findModelById,
  loadProjectDefaults,
  offeredEfforts,
  resolveModelState,
  resolveTurnOptions,
  saveProjectAccount,
  saveProjectDefaults,
  saveProjectWorktree,
  startingAccount,
} from "../src/sessions/lib/pickers";
import { SessionsProvider, createSessionsStore } from "../src/sessions/store";
import { effortLabel } from "../src/sessions/view/labels";
import type { ThreadViewProps } from "../src/sessions/view/ThreadView";
import { find, textOf, type Fake } from "./fake-dom";
import { i18nValue } from "./i18n";
import {
  attr,
  collect,
  importWithDocument,
  makeStorage,
  mountRadixDom,
} from "./radix-dom";

// `@radix-ui/react-use-layout-effect` checks `globalThis.document` once at module import time.
// Load Radix-backed view components lazily after `globalThis.document` exists.
type Views = {
  AccessPickerContent: typeof import("../src/sessions/view/AccessPicker").AccessPickerContent;
  AccountPickerContent: typeof import("../src/sessions/view/AccountPicker").AccountPickerContent;
  MarkdownContent: typeof import("../src/sessions/lib/markdown").MarkdownContent;
  ModelMenu: typeof import("../src/sessions/view/ModelMenu").ModelMenu;
  ModelMenuContent: typeof import("../src/sessions/view/ModelMenu").ModelMenuContent;
  modelMenuRows: typeof import("../src/sessions/view/ModelMenu").modelMenuRows;
  PickerSurface: typeof import("../src/sessions/view/PickerSurface").PickerSurface;
  ThreadView: typeof import("../src/sessions/view/ThreadView").ThreadView;
};

let viewsPromise: Promise<Views> | undefined;
function loadViews(): Promise<Views> {
  if (!viewsPromise) {
    viewsPromise = importWithDocument(() =>
      Promise.all([
        import("../src/sessions/view/AccessPicker"),
        import("../src/sessions/view/AccountPicker"),
        import("../src/sessions/lib/markdown"),
        import("../src/sessions/view/ModelMenu"),
        import("../src/sessions/view/PickerSurface"),
        import("../src/sessions/view/ThreadView"),
      ]),
    ).then(([access, account, markdown, model, surface, thread]) => ({
      AccessPickerContent: access.AccessPickerContent,
      AccountPickerContent: account.AccountPickerContent,
      MarkdownContent: markdown.MarkdownContent,
      ModelMenu: model.ModelMenu,
      ModelMenuContent: model.ModelMenuContent,
      modelMenuRows: model.modelMenuRows,
      PickerSurface: surface.PickerSurface,
      ThreadView: thread.ThreadView,
    }));
  }
  return viewsPromise;
}

const NOW = Date.parse("2026-12-08T16:00:00Z");

function makeProject(id: string, name = id): Project {
  return {
    id,
    path: `/tmp/${name}`,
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
    agent: "claude",
    title: id,
    access: "ask",
    state: "idle",
    unread: false,
    pinned: false,
    archived: false,
    turn: 1,
    createdAt: NOW - 60_000,
    updatedAt: NOW - 30_000,
    ...overrides,
  };
}

const CLAUDE_AGENT: AgentInfo = {
  agent: "claude",
  available: true,
  capabilities: {
    agent: "claude",
    access: [
      { mode: "read", by: "plan-mode" },
      { mode: "ask", by: "prompts" },
      { mode: "edit", by: "prompts" },
      { mode: "auto", by: "classifier" },
      { mode: "full", by: "none" },
      { mode: "refuse", by: "prompts" },
    ],
    images: false,
    imageMaxBytes: 0,
    questions: true,
    interrupt: true,
    steer: false,
    resume: true,
    import: false,
    accounts: true,
  },
};

const CODEX_AGENT: AgentInfo = {
  agent: "codex",
  available: true,
  capabilities: {
    agent: "codex",
    access: [
      { mode: "read", by: "sandbox" },
      { mode: "ask", by: "prompts" },
      { mode: "edit", by: "sandbox" },
      { mode: "auto", by: "classifier" },
      { mode: "full", by: "none" },
    ],
    images: false,
    imageMaxBytes: 0,
    questions: true,
    interrupt: true,
    steer: false,
    resume: true,
    import: false,
    accounts: false,
  },
};

const AGY_AGENT: AgentInfo = {
  agent: "antigravity",
  available: true,
  capabilities: {
    agent: "antigravity",
    access: [
      { mode: "read", by: "plan-mode" },
      { mode: "ask", by: "prompts" },
      { mode: "edit", by: "prompts" },
      { mode: "full", by: "none" },
    ],
    images: false,
    imageMaxBytes: 0,
    questions: true,
    interrupt: true,
    steer: false,
    resume: true,
    import: false,
    accounts: false,
  },
};

function makeScriptedClient(config: {
  projects?: Project[];
  threads?: Thread[];
  agents?: AgentInfo[];
  accountsByAgent?: Partial<Record<Agent, AccountInfo[]>>;
  /** The accounts are answered only once this settles. */
  accountsAfter?: Promise<void>;
  limits?: Limits[];
  modelsHandler?: (
    agent: Agent,
    accountId?: string,
  ) => Promise<Model[]> | Model[];
}) {
  let seq = 1;
  const listeners = new Set<(batch: Batch) => void>();
  const threads = new Map((config.threads ?? []).map((t) => [t.id, { ...t }]));
  const projects = config.projects ?? [makeProject("p1", "relay")];
  const agents = config.agents ?? [CLAUDE_AGENT, CODEX_AGENT, AGY_AGENT];
  const createdThreads: Array<SessionsMethods["thread.create"]["params"]> = [];
  const sentMessages: Array<{
    threadId: string;
    text: string;
    options?: TurnOptions;
  }> = [];
  const modelsCalls: Array<{ agent: Agent; accountId?: string }> = [];

  const push = (op: Op) => {
    seq += 1;
    for (const listener of [...listeners]) {
      listener([{ epoch: "e1", seq, prev: seq - 1, ...op }]);
    }
  };
  const emitThread = (thread: Thread) => push({ op: "thread-upsert", thread });

  const client: SessionsClient = {
    async call<M extends keyof SessionsMethods>(
      method: M,
      params: SessionsMethods[M]["params"],
    ): Promise<SessionsMethods[M]["result"]> {
      switch (method) {
        case "state.get":
          return {
            projects,
            threads: [...threads.values()],
            cursor: { epoch: "e1", seq },
          } as SessionsMethods[M]["result"];

        case "agents.get":
          return { agents } as SessionsMethods[M]["result"];

        case "accounts.get": {
          const p = params as SessionsMethods["accounts.get"]["params"];
          await config.accountsAfter;
          return {
            accounts: config.accountsByAgent?.[p.agent] ?? [],
          } as SessionsMethods[M]["result"];
        }

        case "limits.get":
          return {
            limits: config.limits ?? [],
          } as SessionsMethods[M]["result"];

        case "models.get": {
          const p = params as SessionsMethods["models.get"]["params"];
          modelsCalls.push({ agent: p.agent, accountId: p.accountId });
          const models = config.modelsHandler
            ? await config.modelsHandler(p.agent, p.accountId)
            : [];
          return { models } as SessionsMethods[M]["result"];
        }

        case "thread.create": {
          const p = params as SessionsMethods["thread.create"]["params"];
          createdThreads.push(p);
          const created: Thread = {
            id: `t-created-${createdThreads.length}`,
            projectId: p.projectId,
            agent: p.agent,
            ...(p.accountId ? { accountId: p.accountId } : {}),
            ...(p.accountName ? { accountName: p.accountName } : {}),
            title: p.title ?? "",
            ...(p.model ? { model: p.model } : {}),
            ...(p.effort ? { effort: p.effort } : {}),
            access: p.access,
            state: "idle",
            unread: false,
            pinned: false,
            archived: false,
            turn: 0,
            createdAt: NOW,
            updatedAt: NOW,
          };
          threads.set(created.id, created);
          emitThread(created);
          return { thread: created } as SessionsMethods[M]["result"];
        }

        case "thread.open": {
          const p = params as SessionsMethods["thread.open"]["params"];
          const thread = threads.get(p.id);
          if (!thread) throw new SessionsError("not-found", "Not found.");
          return {
            thread,
            items: [],
            queued: [],
            more: false,
            cursor: { epoch: "e1", seq },
          } as SessionsMethods[M]["result"];
        }

        case "thread.send": {
          const p = params as SessionsMethods["thread.send"]["params"];
          sentMessages.push({
            threadId: p.id,
            text: p.text,
            options: p.options,
          });
          const existing = threads.get(p.id);
          if (existing && p.options) {
            // Mirror real engine behavior: engine persists the sent turn's access/model/effort on thread.
            const updated: Thread = {
              ...existing,
              access: p.options.access,
              ...(p.options.model !== undefined
                ? { model: p.options.model }
                : {}),
              ...(p.options.effort !== undefined
                ? { effort: p.options.effort }
                : {}),
              turn: existing.turn + 1,
              updatedAt: NOW + 1000,
            };
            threads.set(p.id, updated);
            emitThread(updated);
          }
          return {
            queued: false,
            message: {
              id: p.clientMsgId,
              threadId: p.id,
              text: p.text,
              attachments: [],
              options: p.options ?? { access: "edit" },
              state: "started",
              createdAt: NOW,
            },
          } as SessionsMethods[M]["result"];
        }

        default:
          return {} as SessionsMethods[M]["result"];
      }
    },
    addAttachment: () => Promise.reject(new Error("No images in this test.")),
    subscribe(listener) {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
  };

  return { client, createdThreads, sentMessages, modelsCalls, push };
}

test("access picker shows each agent's own mode notes (never another's) and falls back to enforcer alone for unmapped pairs", async () => {
  const { AccessPickerContent } = await loadViews();
  const renderPicker = (
    locale: "en" | "tr",
    agent: Agent,
    offers: AgentInfo["capabilities"]["access"],
    value: AgentInfo["capabilities"]["access"][number]["mode"],
  ) =>
    renderToStaticMarkup(
      createElement(
        I18nContext.Provider,
        { value: i18nValue(locale) },
        createElement(AccessPickerContent, {
          agent,
          offers,
          value,
          onChoose() {},
        }),
      ),
    );

  // Claude: all 6 offered modes, Claude's own notes, none of Codex's or Antigravity's.
  const claudeEn = renderPicker(
    "en",
    "claude",
    CLAUDE_AGENT.capabilities.access,
    "read",
  );
  assert.equal((claudeEn.match(/data-slot="access-option"/g) ?? []).length, 6);
  assert.match(
    claudeEn,
    /Plan mode: reads and plans, edits no file\. Commands its safety check approves can still run · Enforced by plan mode/,
  );
  assert.match(
    claudeEn,
    /Asks before edits, commands and network access · Enforced by approval prompts/,
  );
  assert.match(
    claudeEn,
    /Edits files and runs common file commands; asks before other commands · Enforced by approval prompts/,
  );
  assert.match(
    claudeEn,
    /Works without asking; its safety check reviews each action · Enforced by the agent’s classifier/,
  );
  assert.match(
    claudeEn,
    /Runs any command and changes any file, without asking · No restrictions enforced/,
  );
  assert.match(
    claudeEn,
    /Runs what your Claude Code settings already allow; refuses the rest without asking · Enforced by approval prompts/,
  );
  assert.doesNotMatch(
    claudeEn,
    /temporary folders|reading included|Codex itself|sandbox blocks every change|in its own folder|sandbox that cannot write|cannot write outside it/,
  );

  // Codex: only Codex's 5 offered modes ("refuse" absent), Codex's own notes, none of Claude's or Antigravity's.
  const codexEn = renderPicker(
    "en",
    "codex",
    CODEX_AGENT.capabilities.access,
    "edit",
  );
  assert.equal((codexEn.match(/data-slot="access-option"/g) ?? []).length, 5);
  assert.doesNotMatch(codexEn, /Refuse without asking/);
  assert.doesNotMatch(codexEn, /data-access-mode="refuse"/);
  assert.match(codexEn, /Read only/);
  assert.match(
    codexEn,
    /Reads and answers; its sandbox blocks every change · Enforced by the sandbox/,
  );
  assert.match(codexEn, /Ask first/);
  assert.match(
    codexEn,
    /Asks before every command and edit, reading included · Enforced by approval prompts/,
  );
  assert.match(codexEn, /Can edit/);
  assert.match(
    codexEn,
    /Edits and runs commands inside the project and temporary folders; asks before reaching outside · Enforced by the sandbox/,
  );
  assert.match(codexEn, /Auto/);
  assert.match(
    codexEn,
    /As Can edit, and Codex itself reviews requests to reach outside, without asking you · Enforced by the agent’s classifier/,
  );
  assert.match(codexEn, /Full access/);
  assert.match(
    codexEn,
    /Runs any command and changes any file, without asking · No restrictions enforced/,
  );
  assert.doesNotMatch(
    codexEn,
    /safety check|Claude Code settings|common file commands|in its own folder|sandbox that cannot write|cannot write outside it/,
  );

  // Antigravity: all 5 offered modes, Antigravity's own notes, none of Claude's or Codex's.
  const agyOffers: AgentInfo["capabilities"]["access"] = [
    { mode: "read", by: "plan-mode" },
    { mode: "ask", by: "prompts" },
    { mode: "edit", by: "prompts" },
    { mode: "auto", by: "sandbox" },
    { mode: "full", by: "none" },
  ];
  const agyEn = renderPicker("en", "antigravity", agyOffers, "edit");
  assert.equal((agyEn.match(/data-slot="access-option"/g) ?? []).length, 5);
  assert.match(
    agyEn,
    /Plan mode: reads and writes a plan in its own folder; changes nothing in the project · Enforced by plan mode/,
  );
  assert.match(
    agyEn,
    /Asks before edits and commands\. Commands start in a sandbox that cannot write; it asks again to run one outside it · Enforced by approval prompts/,
  );
  assert.match(
    agyEn,
    /Edits files without asking; asks before commands, which start in its sandbox · Enforced by approval prompts/,
  );
  assert.match(
    agyEn,
    /Edits and runs commands in the project without asking; cannot write outside it · Enforced by the sandbox/,
  );
  assert.match(
    agyEn,
    /Runs any command and changes any file, without asking · No restrictions enforced/,
  );
  assert.doesNotMatch(
    agyEn,
    /safety check|Claude Code settings|common file commands|temporary folders|reading included|Codex itself|sandbox blocks every change/,
  );

  // An unmapped (agent, mode) pair shows only the enforcer note and never borrows another agent's sentence.
  const unmappedEn = renderPicker(
    "en",
    "codex",
    [{ mode: "refuse", by: "prompts" }],
    "refuse",
  );
  assert.match(unmappedEn, />Enforced by approval prompts<\/p>/);
  assert.doesNotMatch(unmappedEn, / · /);
  assert.doesNotMatch(unmappedEn, /Claude Code settings/);

  // Turkish mode names and per-agent notes.
  const claudeTr = renderPicker(
    "tr",
    "claude",
    CLAUDE_AGENT.capabilities.access,
    "read",
  );
  assert.match(claudeTr, /Salt okunur/);
  assert.match(
    claudeTr,
    /Plan modu: okur ve planlar, dosya düzenlemez\. Güvenlik denetiminin onayladığı komutlar yine çalışabilir · Plan modu uygular/,
  );
  assert.match(claudeTr, /Önce sor/);
  assert.match(claudeTr, /Düzenleyebilir/);
  assert.match(claudeTr, /Otomatik/);
  assert.match(claudeTr, /Tam erişim/);
  assert.match(claudeTr, /Sormadan reddet/);
  assert.match(
    claudeTr,
    /Claude Code ayarlarının zaten izin verdiğini çalıştırır; gerisini sormadan reddeder · Onay istemleri uygular/,
  );
  assert.doesNotMatch(claudeTr, /geçici klasörler|kendi klasörüne/);

  const codexTr = renderPicker(
    "tr",
    "codex",
    CODEX_AGENT.capabilities.access,
    "edit",
  );
  assert.match(
    codexTr,
    /Okur ve yanıtlar; sandbox&#x27;ı her değişikliği engeller · Korumalı alan uygular/,
  );
  assert.match(
    codexTr,
    /Düzenleyebilir gibi; dışarı çıkma isteklerini sana sormadan Codex kendisi inceler · /,
  );
  assert.doesNotMatch(codexTr, /Güvenlik denetimi|kendi klasörüne/);

  const agyTr = renderPicker("tr", "antigravity", agyOffers, "ask");
  assert.match(
    agyTr,
    /Plan modu: okur ve kendi klasörüne bir plan yazar; projede hiçbir şeyi değiştirmez · Plan modu uygular/,
  );
  assert.match(
    agyTr,
    /Komutlar yazamayan bir sandbox&#x27;ta başlar; dışında çalıştırmak için yeniden sorar · /,
  );
  assert.doesNotMatch(agyTr, /Güvenlik denetimi|geçici klasörler/);
});

test("Full access opens a confirm dialog with Cancel focused, applies to one message only, and returns to earlier mode", async () => {
  const project = makeProject("p1", "relay");
  const thread = makeThread("t1", project.id, {
    agent: "codex",
    access: "ask",
    model: "codex-1",
  });
  const script = makeScriptedClient({
    projects: [project],
    threads: [thread],
    modelsHandler: () => [
      {
        id: "codex-1",
        name: "Codex 1",
        efforts: [],
        isDefault: true,
        variants: [],
      },
    ],
  });
  const store = createSessionsStore(script.client);
  await store.start();
  await store.openThread(thread.id);

  const env = mountRadixDom();
  const { ThreadView } = await loadViews();
  let root: { unmount(): void } | undefined;
  try {
    const { createRoot } = await import("react-dom/client");
    const mounted = createRoot(env.rootEl as unknown as Element);
    root = mounted;
    await act(async () => {
      mounted.render(
        createElement(
          I18nContext.Provider,
          { value: i18nValue("en") },
          createElement(SessionsProvider, { store }, createElement(ThreadView)),
        ),
      );
    });

    const accessChip = () =>
      find(env.body, (n) => attr(n, "data-slot") === "access-chip")!;
    const textarea = () => find(env.body, (n) => n.tagName === "textarea")!;

    assert.equal(attr(accessChip(), "data-access-mode"), "ask");
    assert.match(textOf(accessChip()), /Ask first/);

    // 1. Open access picker, click "Full access" -> confirm dialog opens, mode is STILL "ask".
    await act(async () => {
      env.dispatch(accessChip(), "click", { detail: 1 });
    });
    const fullOption = () =>
      find(
        env.body,
        (n) =>
          attr(n, "data-slot") === "access-option" &&
          attr(n, "data-access-mode") === "full",
      );
    assert.ok(fullOption(), "Full access option rendered");
    assert.match(
      textOf(
        find(env.body, (n) => attr(n, "data-slot") === "picker-applies-note"),
      ),
      /Applies from your next message/,
    );

    await act(async () => {
      env.dispatch(fullOption()!, "click", { detail: 1 });
    });

    const dialog = () =>
      find(env.body, (n) => attr(n, "data-slot") === "full-access-dialog");
    const cancelBtn = () =>
      find(env.body, (n) => attr(n, "data-slot") === "full-access-cancel");
    const confirmBtn = () =>
      find(env.body, (n) => attr(n, "data-slot") === "full-access-confirm");

    assert.ok(dialog(), "Full access confirm dialog opened");
    assert.equal(attr(accessChip(), "data-access-mode"), "ask");
    // Confirm button MUST NOT be the default-focused one; Cancel IS focused.
    assert.equal(env.activeElement(), cancelBtn());
    assert.notEqual(env.activeElement(), confirmBtn());

    // 2. Cancelling leaves mode on "ask".
    await act(async () => {
      env.dispatch(cancelBtn()!, "click", { detail: 1 });
    });
    assert.equal(dialog(), undefined);
    assert.equal(attr(accessChip(), "data-access-mode"), "ask");

    // 3. Open picker again, choose "Full access", confirm -> chip becomes "full".
    await act(async () => {
      env.dispatch(accessChip(), "click", { detail: 1 });
    });
    await act(async () => {
      env.dispatch(fullOption()!, "click", { detail: 1 });
    });
    assert.ok(dialog(), "Confirm dialog opens every time");
    await act(async () => {
      env.dispatch(confirmBtn()!, "click", { detail: 1 });
    });
    assert.equal(attr(accessChip(), "data-access-mode"), "full");

    // 4. Send message 1 -> sends access: "full", and chip immediately returns to "ask"
    // even though the engine pushes thread-upsert with access: "full".
    await act(async () => {
      Object.assign(textarea(), { value: "First risky command" });
      env.dispatch(textarea(), "input");
    });
    await act(async () => {
      env.dispatch(textarea(), "keydown", { key: "Enter" });
    });
    assert.equal(script.sentMessages.length, 1);
    assert.equal(script.sentMessages[0].options?.access, "full");
    assert.equal(attr(accessChip(), "data-access-mode"), "ask");

    // 5. Send message 2 -> uses the earlier mode ("ask"), NOT "full".
    await act(async () => {
      Object.assign(textarea(), { value: "Second normal message" });
      env.dispatch(textarea(), "input");
    });
    await act(async () => {
      env.dispatch(textarea(), "keydown", { key: "Enter" });
    });
    assert.equal(script.sentMessages.length, 2);
    assert.equal(script.sentMessages[1].options?.access, "ask");

    // 6. Choosing Full access again still requires confirmation.
    await act(async () => {
      env.dispatch(accessChip(), "click", { detail: 1 });
    });
    await act(async () => {
      env.dispatch(fullOption()!, "click", { detail: 1 });
    });
    assert.ok(dialog(), "Confirm dialog opens again on subsequent selection");
  } finally {
    if (root) await act(async () => root!.unmount());
    env.uninstall();
    store.dispose();
  }
});

test("a model with variants is one row and sends the variant's id for the chosen effort", async () => {
  const variantModel: Model = {
    id: "gemini-pro",
    name: "Gemini Pro",
    note: "Reasoning model with variant ids",
    efforts: ["low", "high"],
    defaultEffort: "low",
    isDefault: false,
    variants: [
      { effort: "low", id: "gemini-pro-low" },
      { effort: "high", id: "gemini-pro-high" },
    ],
  };

  // Pure turn option resolution checks.
  const entry = { status: "ready" as const, models: [variantModel] };
  assert.deepEqual(
    resolveTurnOptions({
      modelsEntry: entry,
      selectedModelId: "gemini-pro",
      selectedEffort: "high",
      access: "edit",
    }),
    { model: "gemini-pro-high", access: "edit" },
  );
  assert.deepEqual(
    resolveTurnOptions({
      modelsEntry: entry,
      selectedModelId: "gemini-pro",
      selectedEffort: "low",
      access: "edit",
    }),
    { model: "gemini-pro-low", access: "edit" },
  );
  // A thread previously saved with a variant id resolves back to the parent model and effort.
  const fromSavedVariant = resolveModelState({
    modelsEntry: entry,
    selectedModelId: "gemini-pro-high",
  });
  assert.equal(fromSavedVariant.matched?.id, "gemini-pro");
  assert.equal(fromSavedVariant.effectiveEffort, "high");
  assert.equal(fromSavedVariant.isMissingModel, false);

  // Full UI flow on an existing thread.
  const project = makeProject("p1", "relay");
  const thread = makeThread("t-var", project.id, {
    agent: "antigravity",
    access: "edit",
  });
  const script = makeScriptedClient({
    projects: [project],
    threads: [thread],
    modelsHandler: () => [
      {
        id: "fast",
        name: "Fast",
        efforts: [],
        isDefault: true,
        variants: [],
      },
      variantModel,
    ],
  });
  const store = createSessionsStore(script.client);
  await store.start();
  await store.openThread(thread.id);

  const env = mountRadixDom();
  const { ThreadView } = await loadViews();
  let root: { unmount(): void } | undefined;
  try {
    const { createRoot } = await import("react-dom/client");
    const mounted = createRoot(env.rootEl as unknown as Element);
    root = mounted;
    await act(async () => {
      mounted.render(
        createElement(
          I18nContext.Provider,
          { value: i18nValue("en") },
          createElement(SessionsProvider, { store }, createElement(ThreadView)),
        ),
      );
    });

    const modelChip = () =>
      find(env.body, (n) => attr(n, "data-slot") === "model-chip")!;
    // Initially no model chosen -> the chip names the one that is the default.
    assert.match(textOf(modelChip()), /Fast/);

    // Open the menu: Gemini Pro is ONE row (not two variant rows), and an open session's agent is
    // not there to change.
    await act(async () => {
      env.dispatch(modelChip(), "click", { detail: 1 });
    });
    assert.equal(
      find(env.body, (n) => attr(n, "data-slot") === "model-menu-agent"),
      undefined,
    );

    const modelRows = collect(env.body).filter(
      (n) => attr(n, "data-slot") === "model-row",
    );
    const geminiRows = modelRows.filter((n) =>
      textOf(n).includes("Gemini Pro"),
    );
    assert.equal(geminiRows.length, 1);

    // Choose Gemini Pro -> the chip shows it, and its efforts are there in the same menu.
    await act(async () => {
      env.dispatch(geminiRows[0], "click", { detail: 1 });
    });
    assert.match(textOf(modelChip()), /Gemini Pro\s+Default effort/);
    const highOpt = find(
      env.body,
      (n) =>
        attr(n, "data-slot") === "effort-option" &&
        attr(n, "data-effort") === "high",
    );
    assert.ok(highOpt, "High effort option rendered");
    await act(async () => {
      env.dispatch(highOpt, "click", { detail: 1 });
    });

    // Send message -> wire receives the high variant's id!
    const textarea = find(env.body, (n) => n.tagName === "textarea")!;
    await act(async () => {
      Object.assign(textarea, { value: "Solve this carefully" });
      env.dispatch(textarea, "input");
    });
    await act(async () => {
      env.dispatch(textarea, "keydown", { key: "Enter" });
    });

    assert.equal(script.sentMessages.length, 1);
    assert.equal(script.sentMessages[0].options?.model, "gemini-pro-high");
    assert.equal(script.sentMessages[0].options?.effort, undefined);
  } finally {
    if (root) await act(async () => root!.unmount());
    env.uninstall();
    store.dispose();
  }
});

test("loading agent shows three skeletons while another agent's list is usable, late arrival updates in place, and failed list retries", async () => {
  let resolveClaude!: (models: Model[]) => void;
  const claudePending = new Promise<Model[]>((resolve) => {
    resolveClaude = resolve;
  });
  let agyCalls = 0;

  const project = makeProject("p1", "relay");
  const script = makeScriptedClient({
    projects: [project],
    accountsByAgent: { claude: [{ id: "a1", name: "Personal" }] },
    modelsHandler: (agent) => {
      if (agent === "claude") return claudePending;
      if (agent === "codex") {
        return [
          {
            id: "codex-pro",
            name: "Codex Pro",
            note: "Fast coding model",
            efforts: ["low", "high"],
            defaultEffort: "low",
            isDefault: true,
            variants: [],
          },
          {
            id: "codex-mini",
            name: "Codex Mini",
            note: "Lightweight model",
            efforts: [],
            isDefault: false,
            variants: [],
          },
        ];
      }
      agyCalls += 1;
      // Asked for when the menu opens, and again when its agent is chosen.
      if (agyCalls <= 2) {
        return Promise.reject(new SessionsError("internal", "CLI timed out"));
      }
      return [
        {
          id: "agy-one",
          name: "Agy One",
          efforts: [],
          isDefault: true,
          variants: [],
        },
      ];
    },
  });
  const store = createSessionsStore(script.client);
  await store.start();

  const env = mountRadixDom();
  const { ThreadView } = await loadViews();
  let root: { unmount(): void } | undefined;
  try {
    const { createRoot } = await import("react-dom/client");
    const mounted = createRoot(env.rootEl as unknown as Element);
    root = mounted;
    await act(async () => {
      mounted.render(
        createElement(
          I18nContext.Provider,
          { value: i18nValue("en") },
          createElement(SessionsProvider, { store }, createElement(ThreadView)),
        ),
      );
    });

    const modelChip = () =>
      find(env.body, (n) => attr(n, "data-slot") === "model-chip")!;

    // Open the menu in a new session -> asks for the models of all 3 agents, each on its own.
    await act(async () => {
      env.dispatch(modelChip(), "click", { detail: 1 });
      await Promise.resolve();
    });

    // Claude is still loading -> 3 skeleton rows shown!
    const skeletons = () =>
      collect(env.body).filter(
        (n) => attr(n, "data-slot") === "model-skeleton",
      );
    assert.equal(skeletons().length, 3);

    // Change to Codex while Claude is STILL pending -> its models are usable at once, and it is
    // the session's agent from then on.
    const agentBtn = (agent: Agent) =>
      find(
        env.body,
        (n) =>
          attr(n, "data-slot") === "model-menu-agent" &&
          attr(n, "data-agent") === agent,
      )!;
    await act(async () => {
      env.dispatch(agentBtn("codex"), "click", { detail: 1 });
    });
    assert.equal(skeletons().length, 0);
    assert.equal(attr(modelChip(), "data-agent"), "codex");
    assert.equal(attr(agentBtn("codex"), "aria-checked"), "true");
    const codexText = textOf(
      find(env.body, (n) => attr(n, "data-slot") === "model-menu-content"),
    );
    assert.match(codexText, /Codex Pro/);
    assert.match(codexText, /Codex Mini/);

    // A short list has no filter field until something is typed.
    const filterInput = () =>
      find(env.body, (n) => attr(n, "data-slot") === "model-menu-filter")!;
    assert.equal(filterInput(), undefined);
    await act(async () => {
      const row = find(env.body, (n) => attr(n, "data-slot") === "model-row")!;
      env.dispatch(row, "keydown", { key: "m" });
    });
    await act(async () => {
      Object.assign(filterInput(), { value: "mini" });
      env.dispatch(filterInput(), "input");
    });
    const filteredRows = collect(env.body).filter(
      (n) => attr(n, "data-slot") === "model-row",
    );
    assert.equal(filteredRows.length, 1);
    assert.match(textOf(filteredRows[0]), /Codex Mini/);

    // Switch to Antigravity -> failed list shows Retry, clicking Retry loads it in place.
    await act(async () => {
      env.dispatch(agentBtn("antigravity"), "click", { detail: 1 });
    });
    // What was typed for the other agent's models went with them.
    assert.equal(filterInput(), undefined);
    const retryBtn = find(
      env.body,
      (n) => attr(n, "data-slot") === "models-retry",
    );
    assert.ok(retryBtn, "Retry button shown for failed agent");
    await act(async () => {
      env.dispatch(retryBtn, "click", { detail: 1 });
      await Promise.resolve();
    });
    assert.match(
      textOf(
        find(env.body, (n) => attr(n, "data-slot") === "model-menu-content"),
      ),
      /Agy One/,
    );

    const focusedAgent = () =>
      attr(env.activeElement() ?? undefined, "data-agent");
    // On to Claude with the arrow, while still pending -> its list appears in place, and the keys
    // stay on the agents: a list that arrives late takes no focus.
    await act(async () => {
      env.dispatch(agentBtn("antigravity"), "keydown", { key: "ArrowRight" });
    });
    assert.equal(skeletons().length, 3);
    assert.equal(focusedAgent(), "claude");
    await act(async () => {
      resolveClaude([
        {
          id: "claude-sonnet",
          name: "Claude Sonnet",
          note: "Everyday work",
          efforts: ["low", "high"],
          defaultEffort: "low",
          isDefault: true,
          variants: [],
        },
      ]);
      await claudePending;
    });
    assert.equal(skeletons().length, 0);
    assert.match(
      textOf(
        find(env.body, (n) => attr(n, "data-slot") === "model-menu-content"),
      ),
      /Claude Sonnet/,
    );

    assert.equal(focusedAgent(), "claude");

    // It is the default, so it says so itself: there is no "Default" line beside it.
    const claudeRows = collect(env.body).filter(
      (n) => attr(n, "data-slot") === "model-row",
    );
    assert.equal(claudeRows.length, 1);
    assert.equal(attr(claudeRows[0], "aria-selected"), "true");
    assert.match(textOf(modelChip()), /Claude Sonnet\s+Default effort/);
  } finally {
    if (root) await act(async () => root!.unmount());
    env.uninstall();
    store.dispose();
  }
});

test("a saved model missing from the loaded list is kept, marked Not in the list, and not silently replaced", async () => {
  const project = makeProject("p1", "relay");
  const thread = makeThread("t-missing", project.id, {
    agent: "codex",
    model: "retired-codex-v1",
    access: "edit",
  });
  let resolveModels!: (models: Model[]) => void;
  const pendingModels = new Promise<Model[]>((resolve) => {
    resolveModels = resolve;
  });

  const script = makeScriptedClient({
    projects: [project],
    threads: [thread],
    modelsHandler: () => pendingModels,
  });
  const store = createSessionsStore(script.client);
  await store.start();
  await store.openThread(thread.id);

  const env = mountRadixDom();
  const { ThreadView } = await loadViews();
  let root: { unmount(): void } | undefined;
  try {
    const { createRoot } = await import("react-dom/client");
    const mounted = createRoot(env.rootEl as unknown as Element);
    root = mounted;
    await act(async () => {
      mounted.render(
        createElement(
          I18nContext.Provider,
          { value: i18nValue("en") },
          createElement(SessionsProvider, { store }, createElement(ThreadView)),
        ),
      );
    });

    const modelChip = () =>
      find(env.body, (n) => attr(n, "data-slot") === "model-chip")!;

    // While loading: shows saved model id as-is, not yet flagged missing.
    assert.match(textOf(modelChip()), /retired-codex-v1/);
    assert.equal(attr(modelChip(), "data-model-missing"), undefined);

    // Resolve models without "retired-codex-v1".
    await act(async () => {
      resolveModels([
        {
          id: "codex-2",
          name: "Codex 2",
          efforts: [],
          isDefault: true,
          variants: [],
        },
      ]);
      await pendingModels;
    });

    // Kept as-is and marked "Not in the list" on the chip and inside the picker.
    assert.match(textOf(modelChip()), /retired-codex-v1/);
    assert.match(textOf(modelChip()), /Not in the list/);
    assert.equal(attr(modelChip(), "data-model-missing"), "true");

    await act(async () => {
      env.dispatch(modelChip(), "click", { detail: 1 });
    });
    const missingRow = find(
      env.body,
      (n) =>
        attr(n, "data-slot") === "model-row" &&
        attr(n, "data-model-kind") === "missing",
    );
    assert.ok(missingRow, "Missing model row shown in picker");
    assert.match(textOf(missingRow), /retired-codex-v1/);
    assert.match(textOf(missingRow), /Not in the list/);

    // Sending without changing keeps the saved model id untouched.
    const textarea = find(env.body, (n) => n.tagName === "textarea")!;
    await act(async () => {
      Object.assign(textarea, { value: "Keep my saved model" });
      env.dispatch(textarea, "input");
    });
    await act(async () => {
      env.dispatch(textarea, "keydown", { key: "Enter" });
    });
    assert.equal(script.sentMessages[0].options?.model, "retired-codex-v1");
  } finally {
    if (root) await act(async () => root!.unmount());
    env.uninstall();
    store.dispose();
  }
});

test("efforts are hidden for a model without them, and an unsupported saved effort is dropped only after the list loads", async () => {
  const project = makeProject("p1", "relay");
  const thread = makeThread("t-effort", project.id, {
    agent: "codex",
    model: "codex-fast",
    effort: "high",
    access: "edit",
  });
  let resolveModels!: (models: Model[]) => void;
  const pendingModels = new Promise<Model[]>((resolve) => {
    resolveModels = resolve;
  });

  const script = makeScriptedClient({
    projects: [project],
    threads: [thread],
    modelsHandler: () => pendingModels,
  });
  const store = createSessionsStore(script.client);
  await store.start();
  await store.openThread(thread.id);

  const env = mountRadixDom();
  const { ThreadView } = await loadViews();
  let root: { unmount(): void } | undefined;
  try {
    const { createRoot } = await import("react-dom/client");
    const mounted = createRoot(env.rootEl as unknown as Element);
    root = mounted;
    await act(async () => {
      mounted.render(
        createElement(
          I18nContext.Provider,
          { value: i18nValue("en") },
          createElement(SessionsProvider, { store }, createElement(ThreadView)),
        ),
      );
    });

    const textarea = () => find(env.body, (n) => n.tagName === "textarea")!;
    const effortChip = () =>
      find(env.body, (n) => attr(n, "data-slot") === "model-chip-effort");

    // Before models finish loading: saved effort "high" has NOT been dropped yet.
    await act(async () => {
      Object.assign(textarea(), { value: "Before models load" });
      env.dispatch(textarea(), "input");
    });
    await act(async () => {
      env.dispatch(textarea(), "keydown", { key: "Enter" });
    });
    assert.equal(script.sentMessages[0].options?.effort, "high");

    // Now the agent's model list resolves: "codex-fast" has no efforts!
    await act(async () => {
      resolveModels([
        {
          id: "codex-fast",
          name: "Codex Fast",
          efforts: [],
          isDefault: false,
          variants: [],
        },
        {
          id: "codex-pro",
          name: "Codex Pro",
          efforts: ["low", "medium"],
          defaultEffort: "low",
          isDefault: true,
          variants: [],
        },
      ]);
      await pendingModels;
    });

    // Effort picker is hidden for a model without efforts, and the unsupported saved effort is now dropped.
    assert.equal(effortChip(), undefined);
    await act(async () => {
      Object.assign(textarea(), { value: "After models load" });
      env.dispatch(textarea(), "input");
    });
    await act(async () => {
      env.dispatch(textarea(), "keydown", { key: "Enter" });
    });
    assert.equal(script.sentMessages[1].options?.effort, undefined);
  } finally {
    if (root) await act(async () => root!.unmount());
    env.uninstall();
    store.dispose();
  }
});

test("an account is required for an agent with accounts, and hidden for agents without accounts", async () => {
  const project = makeProject("p1", "relay");
  const script = makeScriptedClient({
    projects: [project],
    accountsByAgent: {
      claude: [
        { id: "acc-personal", name: "Personal" },
        { id: "acc-work", name: "Work" },
      ],
    },
    modelsHandler: () => [
      {
        id: "m1",
        name: "Model 1",
        efforts: [],
        isDefault: true,
        variants: [],
      },
    ],
  });
  const store = createSessionsStore(script.client);
  await store.start();

  const env = mountRadixDom();
  const { ThreadView } = await loadViews();
  let root: { unmount(): void } | undefined;
  try {
    const { createRoot } = await import("react-dom/client");
    const mounted = createRoot(env.rootEl as unknown as Element);
    root = mounted;
    await act(async () => {
      mounted.render(
        createElement(
          I18nContext.Provider,
          { value: i18nValue("en") },
          createElement(SessionsProvider, { store }, createElement(ThreadView)),
        ),
      );
      await Promise.resolve();
    });

    const accountChip = () =>
      find(env.body, (n) => attr(n, "data-slot") === "account-chip");
    const sendBtn = () =>
      find(env.body, (n) => attr(n, "data-slot") === "composer-send")!;
    const textarea = () => find(env.body, (n) => n.tagName === "textarea")!;

    // Claude is first agent -> requires an account -> chip says "Choose an account".
    assert.ok(accountChip(), "Account chip shown for Claude");
    assert.match(textOf(accountChip()), /Choose an account/);

    // Typing a message does NOT enable Send until an account is chosen.
    await act(async () => {
      Object.assign(textarea(), { value: "Hello Claude" });
      env.dispatch(textarea(), "input");
    });
    assert.equal(attr(sendBtn(), "disabled"), "");
    await act(async () => {
      env.dispatch(textarea(), "keydown", { key: "Enter" });
    });
    assert.equal(script.createdThreads.length, 0);

    // Open Account picker -> shows both accounts with colour dots, reserved meta slot, and account-specific footer note.
    await act(async () => {
      env.dispatch(accountChip()!, "click", { detail: 1 });
    });
    const accountPickerNote = find(
      env.body,
      (n) => attr(n, "data-slot") === "picker-applies-note",
    );
    assert.match(
      textOf(accountPickerNote),
      /A session keeps the account it starts with\./,
    );
    assert.doesNotMatch(
      textOf(accountPickerNote),
      /Applies from your next message/,
    );
    const accountRows = collect(env.body).filter(
      (n) => attr(n, "data-slot") === "account-row",
    );
    assert.equal(accountRows.length, 2);
    assert.ok(
      find(
        accountRows[1],
        (n) => attr(n, "data-slot") === "account-row-figures",
      ),
      "The two figures' place in an account's line",
    );

    // Choose "Work" -> chip shows "Work", Send becomes enabled, and sending passes accountId/accountName.
    await act(async () => {
      env.dispatch(accountRows[1], "click", { detail: 1 });
    });
    assert.match(textOf(accountChip()), /Work/);
    assert.equal(attr(sendBtn(), "disabled"), undefined);

    await act(async () => {
      env.dispatch(textarea(), "keydown", { key: "Enter" });
      await Promise.resolve();
    });
    assert.equal(script.createdThreads.length, 1);
    assert.equal(script.createdThreads[0].accountId, "acc-work");
    assert.equal(script.createdThreads[0].accountName, "Work");

    // Returning to a new session and switching to Codex (accounts: false) hides the account chip
    // and allows sending without choosing an account.
    await act(async () => {
      store.closeThread();
    });
    const modelChip = () =>
      find(env.body, (n) => attr(n, "data-slot") === "model-chip")!;
    await act(async () => {
      env.dispatch(modelChip(), "click", { detail: 1 });
      await Promise.resolve();
    });
    const codexAgentBtn = find(
      env.body,
      (n) =>
        attr(n, "data-slot") === "model-menu-agent" &&
        attr(n, "data-agent") === "codex",
    )!;
    await act(async () => {
      env.dispatch(codexAgentBtn, "click", { detail: 1 });
      await Promise.resolve();
    });
    assert.equal(accountChip(), undefined);
    await act(async () => {
      Object.assign(textarea(), { value: "Hello Codex" });
      env.dispatch(textarea(), "input");
    });
    assert.equal(attr(sendBtn(), "disabled"), undefined);
  } finally {
    if (root) await act(async () => root!.unmount());
    env.uninstall();
    store.dispose();
  }
});

test("remembered choices per project restore agent/model/effort/access and never store or restore full access", async () => {
  const storage = makeStorage();

  // 1. Storage sanitizer unit checks: saving "full" stores the mode before it.
  saveProjectDefaults(
    "p1",
    {
      agent: "codex",
      model: "codex-pro",
      effort: "high",
      access: "full",
      previousAccess: "ask",
    },
    storage,
  );
  assert.deepEqual(loadProjectDefaults("p1", storage), {
    agent: "codex",
    model: "codex-pro",
    effort: "high",
    access: "ask",
  });

  // Even if raw storage contains "full", loadProjectDefaults refuses to restore it.
  storage.setItem(
    PROJECT_DEFAULTS_STORAGE_KEY,
    JSON.stringify({ p2: { agent: "codex", access: "full" } }),
  );
  assert.deepEqual(loadProjectDefaults("p2", storage), {
    agent: "codex",
  });

  // 2. End-to-end new-session flow: confirm full access, send, verify new thread & next new session use "ask".
  storage.clear();
  const project = makeProject("p1", "relay");
  const script = makeScriptedClient({
    projects: [project],
    agents: [CODEX_AGENT, CLAUDE_AGENT],
    modelsHandler: () => [
      {
        id: "codex-pro",
        name: "Codex Pro",
        efforts: ["low", "high"],
        defaultEffort: "low",
        isDefault: true,
        variants: [],
      },
    ],
  });
  const store = createSessionsStore(script.client);
  await store.start();

  const env = mountRadixDom({ storage });
  const { ThreadView } = await loadViews();
  let root: { unmount(): void } | undefined;
  try {
    const { createRoot } = await import("react-dom/client");
    const mounted = createRoot(env.rootEl as unknown as Element);
    root = mounted;
    await act(async () => {
      mounted.render(
        createElement(
          I18nContext.Provider,
          { value: i18nValue("en") },
          createElement(SessionsProvider, { store }, createElement(ThreadView)),
        ),
      );
      await Promise.resolve();
    });

    const accessChip = () =>
      find(env.body, (n) => attr(n, "data-slot") === "access-chip")!;
    const modelChip = () =>
      find(env.body, (n) => attr(n, "data-slot") === "model-chip")!;
    const effortChip = () =>
      find(env.body, (n) => attr(n, "data-slot") === "model-chip-effort")!;

    // Pick model "Codex Pro", effort "High", access "Ask first", then arm "Full access".
    await act(async () => {
      env.dispatch(modelChip(), "click", { detail: 1 });
    });
    const codexProRow = find(
      env.body,
      (n) =>
        attr(n, "data-slot") === "model-row" &&
        attr(n, "data-model-id") === "codex-pro",
    )!;
    await act(async () => {
      env.dispatch(codexProRow, "click", { detail: 1 });
    });
    const highOpt = find(
      env.body,
      (n) =>
        attr(n, "data-slot") === "effort-option" &&
        attr(n, "data-effort") === "high",
    )!;
    await act(async () => {
      env.dispatch(highOpt, "click", { detail: 1 });
    });

    await act(async () => {
      env.dispatch(accessChip(), "click", { detail: 1 });
    });
    const askOpt = find(
      env.body,
      (n) =>
        attr(n, "data-slot") === "access-option" &&
        attr(n, "data-access-mode") === "ask",
    )!;
    await act(async () => {
      env.dispatch(askOpt, "click", { detail: 1 });
    });
    assert.equal(attr(accessChip(), "data-access-mode"), "ask");

    // Now choose Full access and confirm.
    await act(async () => {
      env.dispatch(accessChip(), "click", { detail: 1 });
    });
    const fullOpt = find(
      env.body,
      (n) =>
        attr(n, "data-slot") === "access-option" &&
        attr(n, "data-access-mode") === "full",
    )!;
    await act(async () => {
      env.dispatch(fullOpt, "click", { detail: 1 });
    });
    const confirmBtn = find(
      env.body,
      (n) => attr(n, "data-slot") === "full-access-confirm",
    )!;
    await act(async () => {
      env.dispatch(confirmBtn, "click", { detail: 1 });
    });
    assert.equal(attr(accessChip(), "data-access-mode"), "full");

    // Send -> creates thread & sends with "full", then opened thread returns to "ask".
    const textarea = find(env.body, (n) => n.tagName === "textarea")!;
    await act(async () => {
      Object.assign(textarea, { value: "Run full once" });
      env.dispatch(textarea, "input");
    });
    await act(async () => {
      env.dispatch(textarea, "keydown", { key: "Enter" });
      await Promise.resolve();
      await Promise.resolve();
    });
    assert.equal(script.sentMessages[0].options?.access, "full");
    assert.equal(attr(accessChip(), "data-access-mode"), "ask");

    // Return to New Session -> restores codex, Codex Pro, High, and "ask" (never "full")!
    await act(async () => {
      store.closeThread();
    });
    assert.equal(attr(modelChip(), "data-agent"), "codex");
    assert.match(textOf(modelChip()), /Codex Pro/);
    assert.match(textOf(effortChip()), /High/);
    assert.equal(attr(accessChip(), "data-access-mode"), "ask");
    assert.equal(loadProjectDefaults("p1", storage)?.access, "ask");
  } finally {
    if (root) await act(async () => root!.unmount());
    env.uninstall();
    store.dispose();
  }
});

test("pickers use Popover on wide windows and bottom Sheet below 720 px with the next-message note", async () => {
  for (const isNarrow of [false, true]) {
    const env = mountRadixDom({ narrow: isNarrow });
    const { PickerSurface } = await loadViews();
    let root: { unmount(): void } | undefined;
    try {
      const { createRoot } = await import("react-dom/client");
      const mounted = createRoot(env.rootEl as unknown as Element);
      root = mounted;
      await act(async () => {
        mounted.render(
          createElement(
            I18nContext.Provider,
            { value: i18nValue("en") },
            createElement(
              PickerSurface,
              {
                open: true,
                onOpenChange() {},
                isNarrow,
                title: "Effort",
                appliesNote: "Applies from your next message",
                slot: "effort-picker",
                trigger: createElement("button", { type: "button" }, "Effort"),
              },
              "Low, High",
            ),
          ),
        );
      });

      const surface = find(
        env.body,
        (n) => attr(n, "data-picker") === "effort-picker",
      );
      assert.ok(
        surface,
        `picker surface rendered (narrow=${String(isNarrow)})`,
      );
      assert.equal(
        attr(surface, "data-picker-mode"),
        isNarrow ? "sheet" : "popover",
      );
      assert.match(textOf(surface), /Applies from your next message/);
    } finally {
      if (root) await act(async () => root!.unmount());
      env.uninstall();
    }
  }
});

test("account picker renders colour dots and reserved metadata space, and demo client answers accounts.get with markdown seed", async () => {
  const { AccountPickerContent, MarkdownContent, ModelMenuContent } =
    await loadViews();
  const html = renderToStaticMarkup(
    createElement(
      I18nContext.Provider,
      { value: i18nValue("en") },
      createElement(AccountPickerContent, {
        entry: {
          status: "ready",
          accounts: [
            { id: "a1", name: "Personal" },
            { id: "a2", name: "Work" },
          ],
        },
        selectedAccountId: "a1",
        onSelect() {},
        onRetry() {},
      }),
    ),
  );
  assert.match(html, /bg-account-terra/);
  assert.match(html, /bg-account-olive/);
  // Nothing read of them yet: a dash under each heading.
  assert.equal(
    (html.match(/data-slot="account-row-figures"/g) ?? []).length,
    2,
  );
  assert.equal((html.match(/—/g) ?? []).length, 4);
  assert.match(html, /Personal/);
  assert.match(html, /Work/);

  // An open session keeps its agent: the menu holds its models and efforts alone.
  const modelsEntry = { status: "ready" as const, models: claudeList("") };
  const fixedModelHtml = renderToStaticMarkup(
    createElement(
      I18nContext.Provider,
      { value: i18nValue("en") },
      createElement(ModelMenuContent, {
        agents: [CLAUDE_AGENT, CODEX_AGENT, AGY_AGENT],
        selectedAgent: "claude",
        modelState: resolveModelState({ modelsEntry }),
        allowAgentSwitch: false,
        isNarrow: false,
        modelsEntryFor: () => modelsEntry,
        onRequestModels() {},
        onSelectModel() {},
        onSelectEffort() {},
        onClose() {},
      }),
    ),
  );
  assert.doesNotMatch(fixedModelHtml, /model-menu-agent|Codex/);
  assert.match(fixedModelHtml, /data-model-id="sonnet"/);
  assert.match(fixedModelHtml, /data-effort="xhigh"/);

  // Demo client answers accounts.get and seeds a rich markdown answer.
  const demo = createDemoClient({ stepMs: 0 });
  try {
    const claudeAccounts = await demo.call("accounts.get", { agent: "claude" });
    assert.ok(claudeAccounts.accounts.length >= 2);
    const codexAccounts = await demo.call("accounts.get", { agent: "codex" });
    assert.deepEqual(codexAccounts.accounts, []);
    const agyAccounts = await demo.call("accounts.get", {
      agent: "antigravity",
    });
    assert.deepEqual(agyAccounts.accounts, []);

    const opened = await demo.call("thread.open", { id: "demo-thread-idle" });
    const answer = opened.items.find((i) => i.type === "assistant-message");
    assert.ok(answer && answer.type === "assistant-message");
    const mdHtml = renderToStaticMarkup(
      createElement(
        I18nContext.Provider,
        { value: i18nValue("en") },
        createElement(MarkdownContent, { text: answer.text }),
      ),
    );
    assert.match(mdHtml, /<h[23]\b/);
    assert.match(mdHtml, /<ul\b/);
    assert.match(mdHtml, /<table\b/);
    assert.match(mdHtml, /data-slot="markdown-code"/);
    assert.match(mdHtml, />ts</);
  } finally {
    demo.shutdown();
  }
});

test("the model chip says the real model and effort, one word for what nobody can name, and its name holds what is on screen", async () => {
  const { ModelMenu } = await loadViews();
  const known = claudeList(" 5.5").map((m) => ({
    ...m,
    isDefault: m.id === "opus",
  }));
  const chipText = async (
    locale: "en" | "tr",
    models: Model[],
    model?: string,
    effort?: string,
  ) => {
    const modelsEntry = { status: "ready" as const, models };
    const env = mountRadixDom();
    const { createRoot } = await import("react-dom/client");
    const root = createRoot(env.rootEl as unknown as Element);
    try {
      await act(async () => {
        root.render(
          createElement(
            I18nContext.Provider,
            { value: i18nValue(locale) },
            createElement(ModelMenu, {
              agents: [CLAUDE_AGENT],
              selectedAgent: "claude",
              selectedModelId: model,
              modelState: resolveModelState({
                modelsEntry,
                selectedModelId: model,
                selectedEffort: effort,
              }),
              allowAgentSwitch: false,
              isNarrow: false,
              modelsEntryFor: () => modelsEntry,
              onRequestModels() {},
              onSelectModel() {},
              onSelectEffort() {},
            }),
          ),
        );
      });
      const chip = find(
        env.body,
        (n) => attr(n, "data-slot") === "model-chip",
      )!;
      // The word a row too narrow shows instead is not on screen here.
      const spans = collect(chip).filter(
        (n) => !(attr(n, "class") ?? "").startsWith("hidden"),
      );
      const seen = spans
        .filter((n) => n.childNodes.every((c) => c.childNodes.length === 0))
        .map((n) => textOf(n).trim())
        .filter(Boolean)
        .join(" ");
      const name = attr(chip, "aria-label")!;
      assert.ok(name.includes(seen), `"${name}" holds "${seen}"`);
      return seen;
    } finally {
      await act(async () => root.unmount());
      env.uninstall();
    }
  };
  // Nobody chose, nobody can name it: said once.
  assert.equal(
    await chipText("en", claudeList("")),
    "Default model and effort",
  );
  assert.equal(
    await chipText("tr", claudeList("")),
    "Varsayılan model ve düzey",
  );
  assert.equal(
    await chipText("en", claudeList(""), undefined, "high"),
    "Default model High",
  );
  // The default is known: its own name, although nobody chose it.
  assert.equal(await chipText("en", known), "Opus 5.5 Default effort");
  assert.equal(
    await chipText("tr", known, "sonnet", "high"),
    "Sonnet 5.5 Yüksek",
  );
  // No efforts: no word about them.
  assert.equal(await chipText("en", known, "haiku"), "Haiku 5.5");
  assert.equal(await chipText("en", known, "gone"), "gone Not in the list");
});

/** The new session view, mounted on a scripted client, with what these tests press and read. */
async function mountNewSession(
  script: ReturnType<typeof makeScriptedClient>,
  storage: Storage = makeStorage(),
) {
  const store = createSessionsStore(script.client);
  await store.start();
  const env = mountRadixDom({ storage });
  const { ThreadView } = await loadViews();
  const { createRoot } = await import("react-dom/client");
  const root = createRoot(env.rootEl as unknown as Element);
  const settle = async () => {
    for (let turn = 0; turn < 6; turn++) await Promise.resolve();
  };
  const render = (projectId?: string, key = 0) =>
    act(async () => {
      root.render(
        createElement(
          I18nContext.Provider,
          { value: i18nValue("en") },
          createElement(
            SessionsProvider,
            { store },
            createElement(ThreadView as FunctionComponent<ThreadViewProps>, {
              initialProjectId: projectId,
              newSessionRequestKey: key,
            }),
          ),
        ),
      );
      await settle();
    });
  const slot = (name: string, more: (n: Fake) => boolean = () => true) =>
    find(env.body, (n) => attr(n, "data-slot") === name && more(n));
  const press = (node: Fake | undefined) =>
    act(async () => {
      assert.ok(node, "the control to press is on the page");
      env.dispatch(node, "click", { detail: 1 });
      await settle();
    });
  await render();
  return {
    store,
    env,
    render,
    slot,
    press,
    account: () => textOf(slot("account-chip")).trim(),
    async pickAccount(id: string) {
      await press(slot("account-chip"));
      await press(
        slot("account-row", (n) => attr(n, "data-account-id") === id),
      );
    },
    async send(text: string) {
      const textarea = find(env.body, (n) => n.tagName === "textarea")!;
      await act(async () => {
        Object.assign(textarea, { value: text });
        env.dispatch(textarea, "input");
      });
      await act(async () => {
        env.dispatch(textarea, "keydown", { key: "Enter" });
        await settle();
      });
    },
    async unmount() {
      await act(async () => root.unmount());
      env.uninstall();
      store.dispose();
    },
  };
}

const CLAUDE_EFFORTS = ["low", "medium", "high", "xhigh", "max"];
/** Claude Code's list as the engine answers it: no model is said to be the default. */
const claudeList = (version: string): Model[] =>
  (
    [
      ["opus", "Opus", CLAUDE_EFFORTS],
      ["sonnet", "Sonnet", CLAUDE_EFFORTS],
      ["haiku", "Haiku", []],
    ] as const
  ).map(([id, name, efforts]) => ({
    id,
    name: `${name}${version}`,
    efforts: [...efforts],
    isDefault: false,
    variants: [],
  }));
/**
 * What Claude Code offers where it keeps no list: the short names, with their versions once an
 * account is chosen, and Fable then by its full name.
 */
const shortNames = (accountId?: string): Model[] => {
  const version = accountId ? " 5.5" : "";
  const fable = {
    efforts: [...CLAUDE_EFFORTS],
    isDefault: false,
    variants: [],
  };
  return [
    ...claudeList(version),
    accountId
      ? { ...fable, id: "claude-fable-5-2", name: "Fable 5.2" }
      : { ...fable, id: "fable", name: "Fable" },
  ];
};
const TWO_ACCOUNTS: AccountInfo[] = [
  { id: "acc-personal", name: "Personal" },
  { id: "acc-work", name: "Work" },
];

test("offered efforts: the model's own, the marked default's, or with none marked every one that needs no model", () => {
  const claude = claudeList("");
  assert.deepEqual(offeredEfforts(claude, undefined), CLAUDE_EFFORTS);
  assert.deepEqual(offeredEfforts(claude, "opus"), CLAUDE_EFFORTS);
  assert.deepEqual(offeredEfforts(claude, "haiku"), []);
  // A model the list does not hold: nothing is known of it.
  assert.deepEqual(offeredEfforts(claude, "gone"), []);
  // The default is marked: its efforts, also when it takes none.
  const marked = claude.map((m) => ({ ...m, isDefault: m.id === "haiku" }));
  assert.deepEqual(offeredEfforts(marked, undefined), []);
  // Efforts that are part of a model's id (Antigravity) need the model first.
  const levels: Model[] = [
    {
      id: "neon-high",
      name: "Neon",
      efforts: ["low", "high"],
      isDefault: false,
      variants: [
        { effort: "low", id: "neon-low" },
        { effort: "high", id: "neon-high" },
      ],
    },
  ];
  assert.deepEqual(offeredEfforts(levels, undefined), []);
  assert.deepEqual(offeredEfforts(levels, "neon-low"), ["low", "high"]);
  assert.deepEqual(offeredEfforts([], undefined), []);
});

test("a Claude model is found by either of its names, the short one only for the version its label says", () => {
  const found = (models: Model[], id: string) =>
    findModelById(models, id)?.listed.id;
  // Without an account the short names, and no versions; with one, Fable by its full name.
  const early = shortNames();
  const own = shortNames("acc-1");
  assert.equal(found(own, "fable"), "claude-fable-5-2");
  assert.equal(found(early, "claude-fable-5-2"), "fable");
  assert.equal(found(early, "claude-opus-4-8"), "opus");
  assert.equal(found(own, "claude-opus-5-5"), "opus");
  assert.equal(found(own, "claude-haiku-5-5-20261001"), "haiku");
  assert.equal(found(own, "claude-opus-4-8"), undefined);
  assert.equal(found(own, "claude-fable-5-1"), undefined);
  assert.equal(found(own, "opusplan"), undefined);
  assert.equal(found(modelsFor("codex"), "gpt-6.3"), undefined);

  // Found by the other name, it is still sent as it was chosen: a list that says no version (the
  // account was busy) never moves a session to another one. It is shown with its version, too.
  const sent = (models: Model[], selectedModelId: string) =>
    resolveTurnOptions({
      modelsEntry: { status: "ready", models },
      selectedModelId,
      selectedEffort: "high",
      access: "edit",
    });
  for (const [models, id] of [
    [early, "claude-opus-4-8"],
    [early, "claude-fable-5-2"],
    [own, "claude-opus-5-5"],
    [own, "fable"],
  ] as const) {
    assert.deepEqual(sent(models, id), {
      model: id,
      effort: "high",
      access: "edit",
    });
  }
  const shown = (models: Model[], id: string) =>
    findModelById(models, id)?.model.name;
  assert.equal(shown(early, "claude-opus-4-8"), "Opus 4.8");
  assert.equal(shown(own, "claude-opus-5-5"), "Opus 5.5");
  assert.equal(shown(own, "fable"), "Fable 5.2");
  assert.equal(shown(early, "opus"), "Opus");
});

test("every effort an agent offers in the sample lists has a name in every language", () => {
  const efforts = new Set(
    (["claude", "codex", "antigravity"] as const).flatMap((agent) =>
      modelsFor(agent).flatMap((model) => model.efforts),
    ),
  );
  assert.ok(efforts.has("ultra"));
  for (const id of LOCALES) {
    const { t } = i18nValue(id);
    const names = [...efforts].map((effort) => effortLabel(effort, t));
    // The engine's own word ("ultra") is what an effort without a name falls back to.
    for (const name of names) assert.ok(!efforts.has(name), `${id}: ${name}`);
    assert.equal(new Set(names).size, efforts.size, `${id}: ${names}`);
  }
});

test("Claude's effort is chosen before a model and before an account, and goes with the first message", async () => {
  const script = makeScriptedClient({
    agents: [CLAUDE_AGENT],
    accountsByAgent: { claude: TWO_ACCOUNTS },
    modelsHandler: (_agent, accountId) => claudeList(accountId ? " 5.5" : ""),
  });
  const page = await mountNewSession(script);
  try {
    assert.match(page.account(), /Choose an account/);
    assert.match(textOf(page.slot("model-chip")), /Default/);
    // No account, no model, no default the engine knows of: the levels are there to choose from.
    await page.press(page.slot("model-chip"));
    const offered = collect(page.env.body)
      .filter((n) => attr(n, "data-slot") === "effort-option")
      .map((n) => attr(n, "data-effort"));
    assert.deepEqual(offered, ["__default__", ...CLAUDE_EFFORTS]);
    await page.press(
      page.slot("effort-option", (n) => attr(n, "data-effort") === "high"),
    );
    assert.match(textOf(page.slot("model-chip-effort")), /High/);

    // Choosing the account reads its own list, and the level stays chosen.
    await page.pickAccount("acc-personal");
    assert.match(page.account(), /Personal/);
    assert.match(textOf(page.slot("model-chip-effort")), /High/);
    // "Default" pressed again keeps it too: the level does not hang on a model.
    await page.press(page.slot("model-chip"));
    await page.press(
      page.slot("model-row", (n) => attr(n, "data-model-kind") === "default"),
    );
    assert.match(textOf(page.slot("model-chip-effort")), /High/);

    await page.send("Hello");
    assert.equal(script.createdThreads.length, 1);
    assert.equal(script.createdThreads[0].effort, "high");
    assert.equal(script.createdThreads[0].model, undefined);
    assert.equal(script.createdThreads[0].accountId, "acc-personal");
    assert.deepEqual(script.sentMessages[0].options, {
      effort: "high",
      access: "edit",
    });
  } finally {
    await page.unmount();
  }
});

test("a model and an effort chosen before the account stay chosen when the account names the model in full", async () => {
  const script = makeScriptedClient({
    agents: [CLAUDE_AGENT],
    accountsByAgent: { claude: TWO_ACCOUNTS },
    modelsHandler: (agent, accountId) =>
      agent === "claude" ? shortNames(accountId) : modelsFor(agent),
  });
  const page = await mountNewSession(script);
  try {
    await page.press(page.slot("model-chip"));
    await page.press(
      page.slot("model-row", (n) => attr(n, "data-model-id") === "fable"),
    );
    await page.press(
      page.slot("effort-option", (n) => attr(n, "data-effort") === "high"),
    );
    await page.pickAccount("acc-personal");
    assert.match(textOf(page.slot("model-chip")), /^\s*Fable 5\.2\s+High\s*$/);
    assert.match(textOf(page.slot("model-chip-effort")), /High/);
    // Its row in the account's list is the chosen one, and another effort leaves the model alone.
    await page.press(page.slot("model-chip"));
    assert.equal(
      attr(
        page.slot("model-row", (n) => attr(n, "aria-selected") === "true"),
        "data-model-id",
      ),
      "claude-fable-5-2",
    );
    await page.press(
      page.slot("effort-option", (n) => attr(n, "data-effort") === "max"),
    );
    await page.send("Hello");
    assert.equal(script.createdThreads[0].model, "fable");
    assert.equal(script.sentMessages[0].options?.model, "fable");
    assert.equal(script.sentMessages[0].options?.effort, "max");
  } finally {
    await page.unmount();
  }
});

test("the model list has a Default line only while nobody can name the default, and in an open session only while it has no model", async () => {
  const { modelMenuRows } = await loadViews();
  const { t } = i18nValue("en");
  const rows = (
    models: Model[],
    selectedModelId: string | undefined,
    newSession: boolean,
  ) =>
    modelMenuRows({ models, selectedModelId, newSession, t }).map(
      (row) => `${row.selected ? "*" : ""}${row.key}`,
    );
  const early = shortNames("acc-1");
  const known = early.map((m) => ({ ...m, isDefault: m.id === "opus" }));
  const ids = ["opus", "sonnet", "haiku", "claude-fable-5-2"];
  assert.deepEqual(rows(early, undefined, true), ["*__default__", ...ids]);
  // A session on Sonnet goes on with it when no model is named: Default would not mean the default.
  assert.deepEqual(rows(early, "sonnet", false), [
    "opus",
    "*sonnet",
    ...ids.slice(2),
  ]);
  assert.deepEqual(rows(early, undefined, false)[0], "*__default__");
  // Known, the default says so itself, and is what a session nobody chose a model for shows.
  assert.deepEqual(rows(known, undefined, true), ["*opus", ...ids.slice(1)]);
  assert.deepEqual(rows(known, "fable", true), [
    ...ids.slice(0, 3),
    "*claude-fable-5-2",
  ]);
  assert.deepEqual(rows(known, "gone", true), ["*missing:gone", ...ids]);
});

test("a list with earlier versions shows them all under their own heading, and one this Claude Code is too old for is read, not chosen", async () => {
  const listed = modelsFor("claude").map((model, index) =>
    index === 0 ? { ...model, needsVersion: "2.1.354" } : model,
  );
  // A short name chosen before stands for the newest version that runs here, not the one that
  // does not.
  assert.equal(findModelById(listed, "opus")?.listed.id, "claude-opus-5");
  assert.equal(
    findModelById(modelsFor("claude"), "opus")?.listed.id,
    "claude-opus-5-5",
  );

  const script = makeScriptedClient({
    agents: [CLAUDE_AGENT],
    accountsByAgent: { claude: [TWO_ACCOUNTS[0]] },
    modelsHandler: () => listed,
  });
  const page = await mountNewSession(script);
  const rows = () =>
    collect(page.env.body).filter((n) => attr(n, "data-slot") === "model-row");
  const row = (id: string) =>
    page.slot("model-row", (n) => attr(n, "data-model-id") === id);
  try {
    await page.press(page.slot("model-chip"));
    assert.deepEqual(
      rows().map((n) => attr(n, "data-model-id")),
      ["__default__", ...listed.map((model) => model.id)],
    );
    assert.equal(page.slot("model-menu-more"), undefined);
    assert.equal(page.slot("model-menu-filter"), undefined);
    // The heading stands before the first earlier version, and is no option of the list.
    const order = collect(page.env.body)
      .map((n) =>
        attr(n, "data-slot") === "model-menu-older"
          ? textOf(n)
          : attr(n, "data-model-id"),
      )
      .filter(Boolean);
    assert.equal(order[order.indexOf("Earlier versions") + 1], "claude-opus-5");

    const blocked = row("claude-opus-5-5");
    assert.equal(attr(blocked, "aria-disabled"), "true");
    assert.match(textOf(blocked), /Opus 5\.5\s*needs an update/);
    assert.match(attr(blocked, "title") ?? "", /Needs Claude Code 2\.1\.354/);
    await page.press(blocked);
    assert.match(textOf(page.slot("model-chip")), /^\s*Default/);
    assert.ok(row("claude-opus-5"), "the menu stays open");

    await page.press(row("claude-opus-5"));
    await page.press(
      page.slot("effort-option", (n) => attr(n, "data-effort") === "high"),
    );
    assert.match(textOf(page.slot("model-chip")), /^\s*Opus 5\s+High\s*$/);
    await page.send("Hello");
    assert.equal(script.createdThreads[0].model, "claude-opus-5");
  } finally {
    await page.unmount();
  }
});

test("a long model list shows its first five and the rest on request, or at once when the chosen one is among them", async () => {
  const script = makeScriptedClient({
    agents: [CODEX_AGENT],
    modelsHandler: (agent) => modelsFor(agent),
  });
  const page = await mountNewSession(script);
  const shown = () =>
    collect(page.env.body)
      .filter((n) => attr(n, "data-slot") === "model-row")
      .map((n) => attr(n, "data-model-id"));
  try {
    const all = modelsFor("codex").map((m) => m.id);
    await page.press(page.slot("model-chip"));
    assert.deepEqual(shown(), all.slice(0, 5));
    assert.match(textOf(page.slot("model-menu-more")), /4 more models/);
    await page.press(page.slot("model-menu-more"));
    assert.deepEqual(shown(), all);
    assert.equal(page.slot("model-menu-more"), undefined);
    // Its efforts are there; the one the list recommends says so, and none is chosen yet.
    const recommended = page.slot(
      "effort-option",
      (n) => attr(n, "data-effort") === "medium",
    );
    assert.match(textOf(recommended), /Medium\s*recommended/);
    await page.press(
      page.slot("model-row", (n) => attr(n, "data-model-id") === all[7]),
    );
    await page.press(
      page.slot("effort-option", (n) => attr(n, "data-effort") === "max"),
    );
    assert.match(textOf(page.slot("model-chip")), /GPT-6-Luna\s+Max/);
    await page.press(page.slot("model-chip"));
    assert.deepEqual(shown(), all);
  } finally {
    await page.unmount();
  }
});

test("changing to another agent and back keeps what each was given; another project starts with its own", async () => {
  const script = makeScriptedClient({
    projects: [makeProject("p1", "relay"), makeProject("p2", "storefront")],
    agents: [CLAUDE_AGENT, CODEX_AGENT],
    accountsByAgent: { claude: [TWO_ACCOUNTS[0]] },
    modelsHandler: (agent, accountId) =>
      agent === "claude" ? shortNames(accountId) : modelsFor(agent),
  });
  const page = await mountNewSession(script);
  const agent = (id: Agent) =>
    page.press(
      page.slot("model-menu-agent", (n) => attr(n, "data-agent") === id),
    );
  const chip = () =>
    textOf(page.slot("model-chip")).replace(/\s+/g, " ").trim();
  try {
    await page.render("p1", 1);
    await page.press(page.slot("model-chip"));
    await page.press(
      page.slot("model-row", (n) => attr(n, "data-model-id") === "sonnet"),
    );
    await page.press(
      page.slot("effort-option", (n) => attr(n, "data-effort") === "xhigh"),
    );
    assert.equal(chip(), "Sonnet 5.5 Extra high");
    // Choosing an effort closed the menu: nothing more is to be chosen in it.
    assert.equal(page.slot("model-menu-content"), undefined);

    await page.press(page.slot("model-chip"));
    await agent("codex");
    assert.equal(chip(), "GPT-6.3-Astra Default effort");
    await agent("claude");
    assert.equal(chip(), "Sonnet 5.5 Extra high");
    // Haiku takes no effort: chosen, it closes the menu at once.
    await page.press(
      page.slot("model-row", (n) => attr(n, "data-model-id") === "haiku"),
    );
    assert.equal(page.slot("model-menu-content"), undefined);
    assert.equal(chip(), "Haiku 5.5");

    await page.render("p2", 2);
    await page.press(page.slot("model-chip"));
    await agent("codex");
    await agent("claude");
    assert.match(chip(), /^Default model and effort/);
  } finally {
    await page.unmount();
  }
});

test("an account whose sign-in ends after its first session is not replaced by another one in the next", async () => {
  const limits = (accountId: string, signedIn: boolean): Limits => ({
    agent: "claude",
    source: "account",
    accountId,
    signedIn,
    windows: [],
    stale: false,
  });
  const script = makeScriptedClient({
    agents: [CLAUDE_AGENT],
    accountsByAgent: { claude: TWO_ACCOUNTS },
    modelsHandler: () => claudeList(" 5.5"),
    limits: [limits("acc-personal", true), limits("acc-work", false)],
  });
  const page = await mountNewSession(script);
  try {
    // The only one signed in, so chosen by itself; the session sent makes it the project's.
    assert.match(page.account(), /Personal/);
    await page.send("Hello");
    assert.equal(script.createdThreads[0].accountId, "acc-personal");
    await act(async () => {
      script.push({ op: "limits-changed", limits: limits("acc-work", true) });
      script.push({
        op: "limits-changed",
        limits: limits("acc-personal", false),
      });
      page.store.closeThread();
    });
    assert.match(page.account(), /Choose an account/);
  } finally {
    await page.unmount();
  }
});

test("an open model picker reads an account's own list once the accounts are known", async () => {
  let arrive = () => {};
  const script = makeScriptedClient({
    agents: [CODEX_AGENT, CLAUDE_AGENT],
    accountsByAgent: { claude: [TWO_ACCOUNTS[0]] },
    accountsAfter: new Promise((resolve) => {
      arrive = resolve;
    }),
    modelsHandler: () => claudeList(""),
  });
  const page = await mountNewSession(script);
  try {
    await page.press(page.slot("model-chip"));
    const asked = () =>
      script.modelsCalls
        .filter((call) => call.agent === "claude")
        .map((call) => call.accountId);
    assert.deepEqual(asked(), [undefined]);
    await act(async () => {
      arrive();
      for (let turn = 0; turn < 8; turn++) await Promise.resolve();
    });
    assert.deepEqual(asked(), [undefined, "acc-personal"]);
  } finally {
    await page.unmount();
  }
});

test("a new session starts as the account its project used last, never as one that cannot run", async () => {
  const signedOut = (id: string) => id === "acc-work";
  const none = () => false;
  assert.equal(startingAccount(TWO_ACCOUNTS, none, "acc-work")?.name, "Work");
  // Removed, or its sign-in ended: the owner chooses, although one other account is left.
  assert.equal(startingAccount(TWO_ACCOUNTS, none, "acc-gone"), undefined);
  assert.equal(startingAccount(TWO_ACCOUNTS, signedOut, "acc-work"), undefined);
  // Nothing remembered: the only one there is to use, else the owner chooses.
  assert.equal(
    startingAccount(TWO_ACCOUNTS, signedOut, undefined)?.name,
    "Personal",
  );
  assert.equal(startingAccount(TWO_ACCOUNTS, none, undefined), undefined);

  const storage = makeStorage();
  const config = {
    projects: [makeProject("p1", "relay"), makeProject("p2", "storefront")],
    agents: [CLAUDE_AGENT, CODEX_AGENT],
    accountsByAgent: { claude: TWO_ACCOUNTS },
    modelsHandler: () => claudeList(" 5.5"),
  };
  // Picked in one project, it is carried to a project that never had one, and remembered there
  // once a session is sent.
  const first = await mountNewSession(makeScriptedClient(config), storage);
  try {
    await first.render("p1", 1);
    await first.pickAccount("acc-work");
    await first.render("p2", 2);
    assert.match(first.account(), /Work/);
    assert.equal(loadProjectDefaults("p2", storage)?.accounts, undefined);
    await first.pickAccount("acc-personal");
    await first.render("p1", 3);
    assert.match(first.account(), /Work/);
  } finally {
    await first.unmount();
  }
  // The page opened again: each project's own account, also after its other choices were saved.
  saveProjectDefaults("p1", { agent: "claude", access: "ask" }, storage);
  const again = await mountNewSession(makeScriptedClient(config), storage);
  try {
    await again.render("p1", 1);
    assert.match(again.account(), /Work/);
    await again.render("p2", 2);
    assert.match(again.account(), /Personal/);
  } finally {
    await again.unmount();
  }
  // Its sign-in ended meanwhile, as the limits say.
  const ended = await mountNewSession(
    makeScriptedClient({
      ...config,
      limits: [
        {
          agent: "claude",
          source: "account",
          accountId: "acc-work",
          signedIn: false,
          windows: [],
          stale: false,
        },
      ],
    }),
    storage,
  );
  try {
    await ended.render("p1", 1);
    assert.match(ended.account(), /Choose an account/);
  } finally {
    await ended.unmount();
  }
  // The only account: chosen by itself, and remembered with the session sent.
  const single = makeStorage();
  const script = makeScriptedClient({
    ...config,
    accountsByAgent: { claude: [TWO_ACCOUNTS[0]] },
  });
  const only = await mountNewSession(script, single);
  try {
    assert.match(only.account(), /Personal/);
    await only.send("Hello");
    assert.equal(script.createdThreads[0].accountId, "acc-personal");
    assert.deepEqual(loadProjectDefaults("p1", single)?.accounts, {
      claude: "acc-personal",
    });
  } finally {
    await only.unmount();
  }
});

test("a project's account and working copy switch survive its other choices, and odd stored values are left out", () => {
  const storage = makeStorage();
  saveProjectAccount("p1", "claude", "acc-1", storage);
  saveProjectWorktree("p1", true, storage);
  saveProjectDefaults("p1", { agent: "codex", effort: "ultra" }, storage);
  saveProjectWorktree("p1", false, storage);
  assert.deepEqual(loadProjectDefaults("p1", storage), {
    agent: "codex",
    effort: "ultra",
    accounts: { claude: "acc-1" },
  });
  storage.setItem(
    PROJECT_DEFAULTS_STORAGE_KEY,
    JSON.stringify({
      p2: { accounts: { claude: 5, codex: "", gemini: "x" } },
      p3: { accounts: "acc-1", agent: "claude" },
    }),
  );
  assert.equal(loadProjectDefaults("p2", storage), undefined);
  assert.deepEqual(loadProjectDefaults("p3", storage), { agent: "claude" });
});

test("a project whose folder is gone is not started in: another is offered first, and with no other the page says why", async () => {
  const gone = { ...makeProject("p1", "old-work"), missing: true };
  const config = { agents: [CODEX_AGENT], modelsHandler: () => [] };
  const page = await mountNewSession(
    makeScriptedClient({
      ...config,
      projects: [gone, makeProject("p2", "relay")],
    }),
  );
  try {
    assert.match(textOf(page.slot("project-select")), /relay/);
    assert.equal(page.slot("project-folder-gone"), undefined);
  } finally {
    await page.unmount();
  }

  const script = makeScriptedClient({ ...config, projects: [gone] });
  const alone = await mountNewSession(script);
  try {
    assert.match(
      textOf(alone.slot("project-folder-gone")),
      /\/tmp\/old-work is not there\. Bring the folder back, or remove the project\./,
    );
    await alone.send("Hello");
    assert.equal(script.createdThreads.length, 0);
    assert.equal(attr(alone.slot("composer-send"), "disabled"), "");
  } finally {
    await alone.unmount();
  }
});
