import assert from "node:assert/strict";
import test from "node:test";
import { act, createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import type {
  AccountInfo,
  Agent,
  AgentInfo,
  Model,
  Project,
  SessionsMethods,
  Thread,
  TurnOptions,
} from "../shared/sessions";
import { I18nContext } from "../src/data/i18n";
import { createDemoClient } from "../src/sessions/client/demo";
import {
  SessionsError,
  type Batch,
  type SessionsClient,
} from "../src/sessions/client/types";
import {
  PROJECT_DEFAULTS_STORAGE_KEY,
  loadProjectDefaults,
  resolveModelState,
  resolveTurnOptions,
  saveProjectDefaults,
} from "../src/sessions/lib/pickers";
import { SessionsProvider, createSessionsStore } from "../src/sessions/store";
import { fakeDom, find, readableText, textOf, type Fake } from "./fake-dom";
import { i18nValue } from "./i18n";

// `@radix-ui/react-use-layout-effect` checks `globalThis.document` once at module import time.
// Load Radix-backed view components lazily after `globalThis.document` exists.
type Views = {
  AccessPickerContent: typeof import("../src/sessions/view/AccessPicker").AccessPickerContent;
  AccountPickerContent: typeof import("../src/sessions/view/AccountPicker").AccountPickerContent;
  EffortPicker: typeof import("../src/sessions/view/EffortPicker").EffortPicker;
  EffortPickerContent: typeof import("../src/sessions/view/EffortPicker").EffortPickerContent;
  MarkdownContent: typeof import("../src/sessions/lib/markdown").MarkdownContent;
  ModelPickerContent: typeof import("../src/sessions/view/ModelPicker").ModelPickerContent;
  PickerSurface: typeof import("../src/sessions/view/PickerSurface").PickerSurface;
  ThreadView: typeof import("../src/sessions/view/ThreadView").ThreadView;
};

let viewsPromise: Promise<Views> | undefined;
function loadViews(): Promise<Views> {
  if (!viewsPromise) {
    const g = globalThis as Record<string, unknown>;
    const hadDoc = "document" in g;
    const hadWin = "window" in g;
    if (!hadDoc) {
      g.document = { createElement() {} };
    }
    if (!hadWin) {
      g.window = { document: g.document };
    }
    viewsPromise = Promise.all([
      import("../src/sessions/view/AccessPicker"),
      import("../src/sessions/view/AccountPicker"),
      import("../src/sessions/view/EffortPicker"),
      import("../src/sessions/lib/markdown"),
      import("../src/sessions/view/ModelPicker"),
      import("../src/sessions/view/PickerSurface"),
      import("../src/sessions/view/ThreadView"),
    ]).then(([access, account, effort, markdown, model, surface, thread]) => {
      if (!hadDoc) Reflect.deleteProperty(g, "document");
      if (!hadWin) Reflect.deleteProperty(g, "window");
      return {
        AccessPickerContent: access.AccessPickerContent,
        AccountPickerContent: account.AccountPickerContent,
        EffortPicker: effort.EffortPicker,
        EffortPickerContent: effort.EffortPickerContent,
        MarkdownContent: markdown.MarkdownContent,
        ModelPickerContent: model.ModelPickerContent,
        PickerSurface: surface.PickerSurface,
        ThreadView: thread.ThreadView,
      };
    });
  }
  return viewsPromise;
}

const NOW = Date.parse("2026-12-08T16:00:00Z");

const attr = (node: Fake | undefined, name: string) =>
  (node?.attributes as Map<string, string> | undefined)?.get(name);

const collect = (node: Fake, out: Fake[] = []): Fake[] => {
  out.push(node);
  for (const child of node.childNodes) collect(child, out);
  return out;
};

function makeStorage(): Storage {
  const map = new Map<string, string>();
  return {
    get length() {
      return map.size;
    },
    clear() {
      map.clear();
    },
    getItem(key: string) {
      return map.get(key) ?? null;
    },
    key(index: number) {
      return [...map.keys()][index] ?? null;
    },
    removeItem(key: string) {
      map.delete(key);
    },
    setItem(key: string, value: string) {
      map.set(key, String(value));
    },
  };
}

/**
 * Installs `fakeDom` with the minimal portal/focus/ResizeObserver/localStorage hooks
 * Radix Popover, Dialog, Sheet, and ToggleGroup touch when mounted interactively.
 */
function mountDom(options: { narrow?: boolean; storage?: Storage } = {}) {
  const storage = options.storage ?? makeStorage();
  const dom = fakeDom({ localStorage: () => storage });
  dom.install();
  readableText();

  const doc = globalThis.document as unknown as Record<string, unknown>;
  const win = globalThis.window as unknown as Record<string, unknown>;
  const createElementOrig = doc.createElement as (tag: string) => Fake;

  let activeEl: Fake | null = null;
  const enhance = (el: Fake): Fake => {
    if (typeof el.focus !== "function") {
      el.focus = () => {
        activeEl = el;
      };
      el.blur = () => {
        if (activeEl === el) activeEl = null;
      };
      el.contains = (other: Fake | null) => {
        for (let cur = other; cur; cur = (cur.parentNode as Fake) ?? null) {
          if (cur === el) return true;
        }
        return false;
      };
      el.getAttribute = (name: string) =>
        (el.attributes as Map<string, string>).get(name) ?? null;
      el.hasAttribute = (name: string) =>
        (el.attributes as Map<string, string>).has(name);
      el.matches = () => false;
      el.querySelector = () => null;
      el.querySelectorAll = () => [];
      Object.defineProperty(el, "children", {
        configurable: true,
        get: () =>
          (el.childNodes as Fake[]).filter((child) => child.nodeType === 1),
      });
      Object.defineProperty(el, "parentElement", {
        configurable: true,
        get: () => el.parentNode ?? null,
      });
      el.remove = () => {
        const parent = el.parentNode as
          { removeChild?: (c: Fake) => void } | null | undefined;
        parent?.removeChild?.(el);
      };
      el.insertAdjacentElement = (position: string, inserted: Fake) => {
        if (position === "afterbegin") {
          (el.insertBefore as (c: Fake, b: Fake | null) => Fake)(
            inserted,
            el.childNodes[0] ?? null,
          );
        } else {
          (el.appendChild as (c: Fake) => Fake)(inserted);
        }
        return inserted;
      };
      el.dispatchEvent = (event: { type: string }) => {
        const listeners =
          (el.listeners as
            | Array<{ type: string; listener: (e: unknown) => void }>
            | undefined) ?? [];
        for (const entry of [...listeners]) {
          if (entry.type === event.type) entry.listener(event);
        }
        return true;
      };
    }
    return el;
  };

  doc.createElement = (tag: string) => enhance(createElementOrig(tag));
  const head = enhance(createElementOrig("head"));
  const body = enhance(createElementOrig("body"));
  const rootEl = enhance(dom.container as unknown as Fake);
  (body.appendChild as (c: Fake) => void)(rootEl);

  Object.defineProperty(doc, "head", { configurable: true, value: head });
  Object.defineProperty(doc, "body", { configurable: true, value: body });
  doc.getElementsByTagName = (tag: string) => {
    const lower = tag.toLowerCase();
    if (lower === "head") return [head];
    if (lower === "body") return [body];
    return collect(body).filter((n) => n.tagName === lower);
  };
  doc.createDocumentFragment = () => enhance(createElementOrig("#fragment"));
  Object.defineProperty(doc, "activeElement", {
    configurable: true,
    get: () => activeEl ?? body,
  });
  doc.contains = (other: Fake | null) =>
    (body.contains as (n: Fake | null) => boolean)(other);
  doc.querySelector = (selector: string) => {
    if (selector.includes("dialog")) {
      return (
        collect(body).find((n) => {
          const role = attr(n, "role");
          return role === "dialog" || role === "alertdialog";
        }) ?? null
      );
    }
    return null;
  };
  doc.querySelectorAll = () => [];
  doc.createTreeWalker = (
    root: Fake,
    _whatToShow?: number,
    filter?: { acceptNode?: (node: Fake) => number } | ((node: Fake) => number),
  ) => {
    const accept = typeof filter === "function" ? filter : filter?.acceptNode;
    const nodes = collect(root)
      .slice(1)
      .filter((n) => n.nodeType === 1 && (!accept || accept(n) === 1));
    let idx = -1;
    return {
      currentNode: root,
      nextNode() {
        idx += 1;
        if (idx >= nodes.length) return null;
        this.currentNode = nodes[idx];
        return this.currentNode;
      },
    };
  };

  win.matchMedia = (query: string) => ({
    matches: options.narrow === true && query.includes("719"),
    addEventListener() {},
    removeEventListener() {},
  });

  const prevGlobal = {
    ResizeObserver: (globalThis as Record<string, unknown>).ResizeObserver,
    MutationObserver: (globalThis as Record<string, unknown>).MutationObserver,
    DocumentFragment: (globalThis as Record<string, unknown>).DocumentFragment,
    HTMLElement: (globalThis as Record<string, unknown>).HTMLElement,
    HTMLInputElement: (globalThis as Record<string, unknown>).HTMLInputElement,
    Element: (globalThis as Record<string, unknown>).Element,
    Node: (globalThis as Record<string, unknown>).Node,
    SVGElement: (globalThis as Record<string, unknown>).SVGElement,
    NodeFilter: (globalThis as Record<string, unknown>).NodeFilter,
  };

  class FakeResizeObserver {
    observe() {}
    unobserve() {}
    disconnect() {}
  }
  class FakeMutationObserver {
    observe() {}
    disconnect() {}
    takeRecords() {
      return [];
    }
  }
  class FakeDocumentFragment {
    readonly nodeType = 11;
    readonly ownerDocument = doc;
    readonly childNodes: Fake[] = [];
    get firstChild() {
      return this.childNodes[0] ?? null;
    }
    get lastChild() {
      return this.childNodes[this.childNodes.length - 1] ?? null;
    }
    appendChild(child: Fake) {
      return this.insertBefore(child, null);
    }
    insertBefore(child: Fake, before: Fake | null) {
      const parent = child.parentNode as
        { removeChild?: (c: Fake) => void } | null | undefined;
      parent?.removeChild?.(child);
      const idx = before ? this.childNodes.indexOf(before) : -1;
      this.childNodes.splice(idx >= 0 ? idx : this.childNodes.length, 0, child);
      child.parentNode = this;
      return child;
    }
    removeChild(child: Fake) {
      const idx = this.childNodes.indexOf(child);
      if (idx >= 0) this.childNodes.splice(idx, 1);
      child.parentNode = null;
      return child;
    }
    set textContent(_: string) {
      for (const c of this.childNodes) c.parentNode = null;
      this.childNodes.length = 0;
    }
    addEventListener() {}
    removeEventListener() {}
  }
  class FakeHTMLInputElement {}

  const fakeCtor = (rootEl as unknown as { constructor: unknown }).constructor;
  const nodeFilter = {
    SHOW_ELEMENT: 1,
    FILTER_ACCEPT: 1,
    FILTER_REJECT: 2,
    FILTER_SKIP: 3,
  };
  Object.assign(globalThis, {
    ResizeObserver: FakeResizeObserver,
    MutationObserver: FakeMutationObserver,
    DocumentFragment: FakeDocumentFragment,
    HTMLElement: fakeCtor,
    HTMLInputElement: FakeHTMLInputElement,
    Element: fakeCtor,
    Node: fakeCtor,
    SVGElement: class {},
    NodeFilter: nodeFilter,
  });
  Object.assign(win, {
    ResizeObserver: FakeResizeObserver,
    MutationObserver: FakeMutationObserver,
    DocumentFragment: FakeDocumentFragment,
    HTMLElement: fakeCtor,
    HTMLInputElement: FakeHTMLInputElement,
    Element: fakeCtor,
    Node: fakeCtor,
    SVGElement: class {},
    NodeFilter: nodeFilter,
  });

  // Dispatch helper that bubbles through BOTH the app container and Radix's document.body portals.
  const dispatch = (
    target: Fake,
    type: string,
    init: Record<string, unknown> = {},
  ) => {
    const event = {
      type,
      target,
      currentTarget: target,
      relatedTarget: null,
      timeStamp: 0,
      defaultPrevented: false,
      preventDefault() {
        this.defaultPrevented = true;
      },
      stopPropagation() {},
      ...init,
    };
    const roots = [rootEl, body];
    const seen = new Set<unknown>();
    for (const root of roots) {
      const listeners =
        (root.listeners as
          | Array<{
              type: string;
              listener: (e: unknown) => void;
              capture: boolean;
            }>
          | undefined) ?? [];
      const matching = listeners.filter((l) => l.type === type);
      for (const l of [
        ...matching.filter((m) => m.capture),
        ...matching.filter((m) => !m.capture),
      ]) {
        if (seen.has(l.listener)) continue;
        seen.add(l.listener);
        l.listener(event);
      }
    }
  };

  return {
    dom,
    body,
    rootEl,
    storage,
    dispatch,
    activeElement: () => activeEl,
    uninstall() {
      dom.uninstall();
      for (const [k, v] of Object.entries(prevGlobal)) {
        if (v === undefined) {
          Reflect.deleteProperty(globalThis, k);
        } else {
          (globalThis as Record<string, unknown>)[k] = v;
        }
      }
    },
  };
}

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

  const emitThread = (thread: Thread) => {
    seq += 1;
    for (const listener of [...listeners]) {
      listener([
        {
          epoch: "e1",
          seq,
          prev: seq - 1,
          op: "thread-upsert",
          thread,
        },
      ]);
    }
  };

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
          return {
            accounts: config.accountsByAgent?.[p.agent] ?? [],
          } as SessionsMethods[M]["result"];
        }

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

  return { client, createdThreads, sentMessages, modelsCalls };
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
    /Plan mode: reads and plans, edits no file\. Commands its safety check approves can still run\. · Enforced by plan mode/,
  );
  assert.match(
    claudeEn,
    /Asks before edits, commands and network access\. · Enforced by approval prompts/,
  );
  assert.match(
    claudeEn,
    /Edits files and runs common file commands; asks before other commands\. · Enforced by approval prompts/,
  );
  assert.match(
    claudeEn,
    /Works without asking; its safety check reviews each action\. · Enforced by the agent’s classifier/,
  );
  assert.match(
    claudeEn,
    /Runs any command and changes any file, without asking\. · No restrictions enforced/,
  );
  assert.match(
    claudeEn,
    /Runs what your Claude Code settings already allow; refuses the rest without asking\. · Enforced by approval prompts/,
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
    /Reads and answers; its sandbox blocks every change\. · Enforced by the sandbox/,
  );
  assert.match(codexEn, /Ask first/);
  assert.match(
    codexEn,
    /Asks before every command and edit, reading included\. · Enforced by approval prompts/,
  );
  assert.match(codexEn, /Can edit/);
  assert.match(
    codexEn,
    /Edits and runs commands inside the project and temporary folders; asks before reaching outside\. · Enforced by the sandbox/,
  );
  assert.match(codexEn, /Auto/);
  assert.match(
    codexEn,
    /As Can edit, and Codex itself reviews requests to reach outside, without asking you\. · Enforced by the agent’s classifier/,
  );
  assert.match(codexEn, /Full access/);
  assert.match(
    codexEn,
    /Runs any command and changes any file, without asking\. · No restrictions enforced/,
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
    /Plan mode: reads and writes a plan in its own folder; changes nothing in the project\. · Enforced by plan mode/,
  );
  assert.match(
    agyEn,
    /Asks before edits and commands\. Commands start in a sandbox that cannot write; it asks again to run one outside it\. · Enforced by approval prompts/,
  );
  assert.match(
    agyEn,
    /Edits files without asking; asks before commands, which start in its sandbox\. · Enforced by approval prompts/,
  );
  assert.match(
    agyEn,
    /Edits and runs commands in the project without asking; cannot write outside it\. · Enforced by the sandbox/,
  );
  assert.match(
    agyEn,
    /Runs any command and changes any file, without asking\. · No restrictions enforced/,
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
    /Plan modu: okur ve planlar, dosya düzenlemez\. Güvenlik denetiminin onayladığı komutlar yine çalışabilir\. · Plan modu uygular/,
  );
  assert.match(claudeTr, /Önce sor/);
  assert.match(claudeTr, /Düzenleyebilir/);
  assert.match(claudeTr, /Otomatik/);
  assert.match(claudeTr, /Tam erişim/);
  assert.match(claudeTr, /Sormadan reddet/);
  assert.match(
    claudeTr,
    /Claude Code ayarlarının zaten izin verdiğini çalıştırır; gerisini sormadan reddeder\./,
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
    /Okur ve yanıtlar; sandbox&#x27;ı her değişikliği engeller\. · Korumalı alan uygular/,
  );
  assert.match(
    codexTr,
    /Düzenleyebilir gibi; dışarı çıkma isteklerini sana sormadan Codex kendisi inceler\./,
  );
  assert.doesNotMatch(codexTr, /Güvenlik denetimi|kendi klasörüne/);

  const agyTr = renderPicker("tr", "antigravity", agyOffers, "ask");
  assert.match(
    agyTr,
    /Plan modu: okur ve kendi klasörüne bir plan yazar; projede hiçbir şeyi değiştirmez\. · Plan modu uygular/,
  );
  assert.match(
    agyTr,
    /Komutlar yazamayan bir sandbox&#x27;ta başlar; dışında çalıştırmak için yeniden sorar\./,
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

  const env = mountDom();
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

  const env = mountDom();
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
    // Initially no model chosen -> chip says "Default".
    assert.match(textOf(modelChip()), /Default/);

    // Open model picker: Gemini Pro is ONE row (not two variant rows), and agent column shows only Antigravity.
    await act(async () => {
      env.dispatch(modelChip(), "click", { detail: 1 });
    });
    const agentRows = collect(env.body).filter(
      (n) => attr(n, "data-slot") === "model-picker-agent",
    );
    assert.equal(agentRows.length, 1);
    assert.equal(attr(agentRows[0], "data-agent"), "antigravity");

    const modelRows = collect(env.body).filter(
      (n) => attr(n, "data-slot") === "model-row",
    );
    const geminiRows = modelRows.filter((n) =>
      textOf(n).includes("Gemini Pro"),
    );
    assert.equal(geminiRows.length, 1);

    // Choose Gemini Pro -> model chip shows "Gemini Pro" and effort chip appears.
    await act(async () => {
      env.dispatch(geminiRows[0], "click", { detail: 1 });
    });
    assert.match(textOf(modelChip()), /Gemini Pro/);

    const effortChip = () =>
      find(env.body, (n) => attr(n, "data-slot") === "effort-chip");
    assert.ok(effortChip(), "Effort chip shown for variant model");

    // Open effort picker and choose "High".
    await act(async () => {
      env.dispatch(effortChip()!, "click", { detail: 1 });
    });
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
      if (agyCalls === 1) {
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

  const env = mountDom();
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

    // Open Model picker in new session -> triggers independent models.get for all 3 agents.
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

    // Switch to Codex in the left column while Claude is STILL pending -> Codex's models are immediately usable!
    const agentBtn = (agent: Agent) =>
      find(
        env.body,
        (n) =>
          attr(n, "data-slot") === "model-picker-agent" &&
          attr(n, "data-agent") === agent,
      )!;
    await act(async () => {
      env.dispatch(agentBtn("codex"), "click", { detail: 1 });
    });
    assert.equal(skeletons().length, 0);
    const codexText = textOf(
      find(env.body, (n) => attr(n, "data-slot") === "model-picker-content"),
    );
    assert.match(codexText, /Codex Pro/);
    assert.match(codexText, /Codex Mini/);

    // Typing filters and Enter chooses via keyboard!
    const searchInput = () =>
      find(env.body, (n) => attr(n, "data-slot") === "model-picker-search")!;
    await act(async () => {
      Object.assign(searchInput(), { value: "mini" });
      env.dispatch(searchInput(), "input");
    });
    const filteredRows = collect(env.body).filter(
      (n) => attr(n, "data-slot") === "model-row",
    );
    assert.equal(filteredRows.length, 1);
    assert.match(textOf(filteredRows[0]), /Codex Mini/);

    // Switch to Antigravity -> failed list shows Retry, clicking Retry loads it in place.
    await act(async () => {
      Object.assign(searchInput(), { value: "" });
      env.dispatch(searchInput(), "input");
      env.dispatch(agentBtn("antigravity"), "click", { detail: 1 });
    });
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
        find(env.body, (n) => attr(n, "data-slot") === "model-picker-content"),
      ),
      /Agy One/,
    );

    // Switch back to Claude while still pending -> resolve Claude's promise while picker is open -> appears in place!
    await act(async () => {
      env.dispatch(agentBtn("claude"), "click", { detail: 1 });
    });
    assert.equal(skeletons().length, 3);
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
        find(env.body, (n) => attr(n, "data-slot") === "model-picker-content"),
      ),
      /Claude Sonnet/,
    );

    // ArrowDown from Default to Claude Sonnet and Enter chooses it!
    await act(async () => {
      env.dispatch(searchInput(), "keydown", { key: "ArrowDown" });
    });
    await act(async () => {
      env.dispatch(searchInput(), "keydown", { key: "Enter" });
    });
    assert.match(textOf(modelChip()), /Claude Sonnet/);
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

  const env = mountDom();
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

  const env = mountDom();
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
      find(env.body, (n) => attr(n, "data-slot") === "effort-chip");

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

  const env = mountDom();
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
      find(accountRows[1], (n) => attr(n, "data-slot") === "account-row-meta"),
      "Reserved metadata slot in account row",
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
        attr(n, "data-slot") === "model-picker-agent" &&
        attr(n, "data-agent") === "codex",
    )!;
    await act(async () => {
      env.dispatch(codexAgentBtn, "click", { detail: 1 });
      await Promise.resolve();
    });
    const defaultRow = find(
      env.body,
      (n) =>
        attr(n, "data-slot") === "model-row" &&
        attr(n, "data-model-kind") === "default",
    )!;
    await act(async () => {
      env.dispatch(defaultRow, "click", { detail: 1 });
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

  const env = mountDom({ storage });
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
      find(env.body, (n) => attr(n, "data-slot") === "effort-chip")!;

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

    await act(async () => {
      env.dispatch(effortChip(), "click", { detail: 1 });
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
    const env = mountDom({ narrow: isNarrow });
    const { PickerSurface, EffortPickerContent } = await loadViews();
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
              createElement(EffortPickerContent, {
                efforts: ["low", "high"],
                value: "low",
                onSelect() {},
              }),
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
  const { AccountPickerContent, MarkdownContent, ModelPickerContent } =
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
  assert.match(html, /data-slot="account-row-meta"/);
  assert.match(html, /Personal/);
  assert.match(html, /Work/);

  // ModelPickerContent renders single agent column when switching is disallowed.
  const fixedModelHtml = renderToStaticMarkup(
    createElement(
      I18nContext.Provider,
      { value: i18nValue("en") },
      createElement(ModelPickerContent, {
        agents: [CLAUDE_AGENT, CODEX_AGENT, AGY_AGENT],
        selectedAgent: "claude",
        allowAgentSwitch: false,
        isNarrow: false,
        modelsEntryFor: () => ({ status: "ready" as const, models: [] }),
        accountNameFor: () => "Personal",
        onRequestModels() {},
        onSelect() {},
      }),
    ),
  );
  assert.equal(
    (fixedModelHtml.match(/data-slot="model-picker-agent"/g) ?? []).length,
    1,
  );
  assert.match(fixedModelHtml, /Personal/);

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

test("effort chip accessible name contains its visible text in order", async () => {
  const { EffortPicker } = await loadViews();
  const cases = [
    {
      locale: "en" as const,
      value: undefined,
      isNarrow: false,
      expected: "Effort Default",
    },
    {
      locale: "en" as const,
      value: "high",
      isNarrow: true,
      expected: "Effort High",
    },
    {
      locale: "tr" as const,
      value: undefined,
      isNarrow: false,
      expected: "Düşünme düzeyi Varsayılan",
    },
    {
      locale: "tr" as const,
      value: "high",
      isNarrow: true,
      expected: "Düşünme düzeyi Yüksek",
    },
  ];

  const rawVisibleText = (node: Fake): string => {
    if (attr(node, "aria-hidden") === "true") return "";
    const n = node as { data?: string; textContent?: string };
    const own =
      (n.data ?? "") + (typeof n.textContent === "string" ? n.textContent : "");
    return (own + node.childNodes.map(rawVisibleText).join("")).replace(
      /\u00a0/g,
      " ",
    );
  };

  for (const { locale, value, isNarrow, expected } of cases) {
    const env = mountDom({ narrow: isNarrow });
    let root: { unmount(): void } | undefined;
    try {
      const { createRoot } = await import("react-dom/client");
      const mounted = createRoot(env.rootEl as unknown as Element);
      root = mounted;
      await act(async () => {
        mounted.render(
          createElement(
            I18nContext.Provider,
            { value: i18nValue(locale) },
            createElement(EffortPicker, {
              efforts: ["low", "medium", "high"],
              value,
              isNarrow,
              onSelect() {},
            }),
          ),
        );
      });

      const chip = find(
        env.body,
        (n) => attr(n, "data-slot") === "effort-chip",
      );
      assert.ok(
        chip,
        `effort chip rendered (${locale}, value=${String(value)})`,
      );

      const visibleText = rawVisibleText(chip).replace(/\s+/g, " ").trim();
      const ariaLabel = attr(chip, "aria-label")?.replace(/\s+/g, " ").trim();
      const accessibleName = ariaLabel || visibleText;

      assert.ok(
        accessibleName
          .toLocaleLowerCase(locale)
          .includes(visibleText.toLocaleLowerCase(locale)),
        `expected accessible name "${accessibleName}" to contain visible text "${visibleText}"`,
      );
      assert.equal(visibleText, expected);
      assert.ok(
        accessibleName
          .toLocaleLowerCase(locale)
          .includes(expected.toLocaleLowerCase(locale)),
        `expected accessible name "${accessibleName}" to contain "${expected}"`,
      );
    } finally {
      if (root) await act(async () => root!.unmount());
      env.uninstall();
    }
  }
});
