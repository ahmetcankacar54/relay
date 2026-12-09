import assert from "node:assert/strict";
import test from "node:test";
import { act, createElement, type ComponentType, type RefObject } from "react";
import type {
  AgentInfo,
  Item,
  Message,
  Project,
  SessionsMethods,
  Thread,
} from "../shared/sessions";
import { I18nContext } from "../src/data/i18n";
import {
  SessionsError,
  type Batch,
  type SessionsClient,
} from "../src/sessions/client/types";
import { SessionsProvider, createSessionsStore } from "../src/sessions/store";
import { fakeDom, find, readableText, textOf, type Fake } from "./fake-dom";
import { i18nValue } from "./i18n";

const NOW = Date.parse("2026-12-08T15:00:00Z");

const attr = (node: Fake | undefined, name: string) =>
  (node?.attributes as Map<string, string> | undefined)?.get(name);

const collect = (node: Fake, out: Fake[] = []): Fake[] => {
  out.push(node);
  for (const child of node.childNodes) collect(child, out);
  return out;
};

type LoadedViews = {
  SessionsPage: typeof import("../src/sessions/view/SessionsPage").SessionsPage;
  ThreadView: ComponentType<
    import("../src/sessions/view/ThreadView").ThreadViewProps
  >;
};
let viewsPromise: Promise<LoadedViews> | undefined;
function loadViews(): Promise<LoadedViews> {
  if (!viewsPromise) {
    const g = globalThis as Record<string, unknown>;
    const hadDoc = "document" in g;
    const hadWin = "window" in g;
    if (!hadDoc) g.document = { createElement() {} };
    if (!hadWin) g.window = { document: g.document };
    viewsPromise = Promise.all([
      import("../src/sessions/view/SessionsPage"),
      import("../src/sessions/view/ThreadView"),
    ]).then(([page, view]) => {
      if (!hadDoc) Reflect.deleteProperty(g, "document");
      if (!hadWin) Reflect.deleteProperty(g, "window");
      return { SessionsPage: page.SessionsPage, ThreadView: view.ThreadView };
    });
  }
  return viewsPromise;
}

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
  const domGlobals = {
    ResizeObserver: FakeResizeObserver,
    MutationObserver: FakeMutationObserver,
    DocumentFragment: FakeDocumentFragment,
    HTMLElement: fakeCtor,
    HTMLInputElement: FakeHTMLInputElement,
    Element: fakeCtor,
    Node: fakeCtor,
    SVGElement: class {},
    NodeFilter: nodeFilter,
  };
  Object.assign(globalThis, domGlobals);
  Object.assign(win, domGlobals);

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
    const seen = new Set<unknown>();
    for (const root of [rootEl, body]) {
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
        ...matching.filter((h) => h.capture),
        ...matching.filter((h) => !h.capture),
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
    uninstall() {
      for (const [key, value] of Object.entries(prevGlobal)) {
        if (value === undefined) Reflect.deleteProperty(globalThis, key);
        else (globalThis as Record<string, unknown>)[key] = value;
      }
      dom.uninstall();
    },
  };
}

function makeProject(id: string, name = id, projectPath?: string): Project {
  return {
    id,
    path: projectPath ?? `/Users/alice/projects/${name}`,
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

function makeAgent(agent: AgentInfo["agent"] = "claude"): AgentInfo {
  return {
    agent,
    available: true,
    capabilities: {
      agent,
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
}

interface ScriptOptions {
  projects: Project[];
  threads?: Thread[];
  itemsByThread?: Record<string, Item[]>;
  queuedByThread?: Record<string, Message[]>;
  homeDir?: string;
  onCreate?: (
    params: SessionsMethods["thread.create"]["params"],
    nextId: string,
  ) => Promise<Thread> | Thread;
  onSend?: (
    params: SessionsMethods["thread.send"]["params"],
  ) =>
    | Promise<SessionsMethods["thread.send"]["result"]>
    | SessionsMethods["thread.send"]["result"];
  onUpdate?: (
    params: SessionsMethods["thread.update"]["params"],
  ) => Promise<Thread> | Thread;
  onRemove?: (
    params: SessionsMethods["thread.remove"]["params"],
  ) => Promise<void> | void;
  onStop?: (
    params: SessionsMethods["thread.stop"]["params"],
  ) => Promise<void> | void;
  onResume?: (
    params: SessionsMethods["thread.resume"]["params"],
  ) => Promise<void> | void;
  onRemoveQueued?: (
    params: SessionsMethods["queue.remove"]["params"],
  ) => Promise<void> | void;
}

function makeScriptedClient(opts: ScriptOptions) {
  let seq = 1;
  let createdCount = 0;
  const listeners = new Set<(batch: Batch) => void>();
  const threads = new Map((opts.threads ?? []).map((t) => [t.id, { ...t }]));
  const itemsByThread = new Map<string, Item[]>(
    Object.entries(opts.itemsByThread ?? {}).map(([k, v]) => [k, [...v]]),
  );
  const queuedByThread = new Map<string, Message[]>(
    Object.entries(opts.queuedByThread ?? {}).map(([k, v]) => [k, [...v]]),
  );

  const createCalls: Array<SessionsMethods["thread.create"]["params"]> = [];
  const sendCalls: Array<SessionsMethods["thread.send"]["params"]> = [];

  const emit = (op: Batch) => {
    for (const listener of [...listeners]) listener(op);
  };

  const client: SessionsClient = {
    ...(opts.homeDir !== undefined ? { homeDir: opts.homeDir } : {}),
    async call<M extends keyof SessionsMethods>(
      method: M,
      params: SessionsMethods[M]["params"],
    ): Promise<SessionsMethods[M]["result"]> {
      switch (method) {
        case "state.get":
          return {
            projects: opts.projects,
            threads: [...threads.values()],
            cursor: { epoch: "e1", seq },
          } as SessionsMethods[M]["result"];
        case "agents.get":
          return {
            agents: [makeAgent("claude")],
          } as SessionsMethods[M]["result"];
        case "models.get":
          return {
            models: [
              {
                id: "fake-pro",
                name: "Fake Pro",
                efforts: ["low", "high"],
                defaultEffort: "low",
                isDefault: true,
                variants: [],
              },
            ],
          } as SessionsMethods[M]["result"];
        case "thread.create": {
          const p = params as SessionsMethods["thread.create"]["params"];
          createCalls.push(p);
          const id = `created-${++createdCount}`;
          const created = opts.onCreate
            ? await opts.onCreate(p, id)
            : makeThread(id, p.projectId, {
                agent: p.agent,
                access: p.access,
                title: "",
                turn: 0,
              });
          threads.set(created.id, created);
          seq += 1;
          emit([
            {
              epoch: "e1",
              seq,
              prev: seq - 1,
              op: "thread-upsert",
              thread: created,
            },
          ]);
          return { thread: created } as SessionsMethods[M]["result"];
        }
        case "thread.open": {
          const p = params as SessionsMethods["thread.open"]["params"];
          const thread = threads.get(p.id);
          if (!thread) throw new SessionsError("not-found", "Not found.");
          return {
            thread,
            items: itemsByThread.get(p.id) ?? [],
            queued: [...(queuedByThread.get(p.id) ?? [])],
            more: false,
            cursor: { epoch: "e1", seq },
          } as SessionsMethods[M]["result"];
        }
        case "thread.send": {
          const p = params as SessionsMethods["thread.send"]["params"];
          sendCalls.push(p);
          if (opts.onSend) {
            return (await opts.onSend(p)) as SessionsMethods[M]["result"];
          }
          const msg: Message = {
            id: p.clientMsgId,
            threadId: p.id,
            text: p.text,
            attachments: p.attachments ?? [],
            options: p.options ?? { access: "edit" },
            state: "started",
            createdAt: NOW,
          };
          return {
            queued: false,
            message: msg,
          } as SessionsMethods[M]["result"];
        }
        case "thread.update": {
          const p = params as SessionsMethods["thread.update"]["params"];
          const existing = threads.get(p.id);
          if (!existing) throw new SessionsError("not-found", "Not found.");
          const updated = opts.onUpdate
            ? await opts.onUpdate(p)
            : {
                ...existing,
                ...(p.title !== undefined ? { title: p.title } : {}),
                ...(p.pinned !== undefined ? { pinned: p.pinned } : {}),
                ...(p.archived !== undefined ? { archived: p.archived } : {}),
                ...(p.unread !== undefined ? { unread: p.unread } : {}),
              };
          threads.set(p.id, updated);
          seq += 1;
          emit([
            {
              epoch: "e1",
              seq,
              prev: seq - 1,
              op: "thread-upsert",
              thread: updated,
            },
          ]);
          return { thread: updated } as SessionsMethods[M]["result"];
        }
        case "thread.remove": {
          const p = params as SessionsMethods["thread.remove"]["params"];
          if (opts.onRemove) await opts.onRemove(p);
          threads.delete(p.id);
          seq += 1;
          emit([
            { epoch: "e1", seq, prev: seq - 1, op: "thread-remove", id: p.id },
          ]);
          return {} as SessionsMethods[M]["result"];
        }
        case "thread.stop": {
          const p = params as SessionsMethods["thread.stop"]["params"];
          if (opts.onStop) await opts.onStop(p);
          return {} as SessionsMethods[M]["result"];
        }
        case "thread.resume": {
          const p = params as SessionsMethods["thread.resume"]["params"];
          if (opts.onResume) await opts.onResume(p);
          return {} as SessionsMethods[M]["result"];
        }
        case "queue.remove": {
          const p = params as SessionsMethods["queue.remove"]["params"];
          if (opts.onRemoveQueued) await opts.onRemoveQueued(p);
          const list = queuedByThread.get(p.threadId) ?? [];
          queuedByThread.set(
            p.threadId,
            list.filter((m) => m.id !== p.messageId),
          );
          return {} as SessionsMethods[M]["result"];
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

  return { client, createCalls, sendCalls };
}

test("G3 #1: two new-session submits in the same tick create one thread and send one message", async () => {
  const { ThreadView } = await loadViews();
  const p = makeProject("p1", "relay");

  let resolveCreate!: (thread: Thread) => void;
  const script = makeScriptedClient({
    projects: [p],
    onCreate: (params, id) =>
      new Promise<Thread>((resolve) => {
        resolveCreate = resolve;
        void params;
        void id;
      }),
  });

  const store = createSessionsStore(script.client);
  await store.start();

  const env = mountDom();
  let root: { unmount(): void } | undefined;
  const submitActionRef: RefObject<(() => void) | null> = { current: null };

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
            SessionsProvider,
            { store },
            createElement(ThreadView, { submitActionRef }),
          ),
        ),
      );
    });

    const textarea = find(env.rootEl, (n) => n.tagName === "textarea")!;
    assert.ok(textarea, "new-session composer rendered");

    await act(async () => {
      Object.assign(textarea, { value: "Start one session" });
      env.dom.dispatch(textarea, "input");
    });

    // Fire two submits synchronously in the same tick before React commits `creating`.
    await act(async () => {
      submitActionRef.current?.();
      submitActionRef.current?.();
      resolveCreate(
        makeThread("created-1", p.id, {
          agent: "claude",
          access: "edit",
          title: "",
          turn: 0,
        }),
      );
      await new Promise((resolve) => setTimeout(resolve, 0));
    });

    assert.equal(script.createCalls.length, 1);
    assert.equal(script.sendCalls.length, 1);
  } finally {
    if (root) await act(async () => root!.unmount());
    env.uninstall();
    store.dispose();
  }
});

test("G3 #2: a first message that fails immediately stays in the new thread composer and shows the error", async () => {
  const { ThreadView } = await loadViews();
  const p = makeProject("p1", "relay");

  const script = makeScriptedClient({
    projects: [p],
    onSend: () => {
      throw new SessionsError("busy", "Provider is temporarily busy.");
    },
  });

  const store = createSessionsStore(script.client);
  await store.start();

  const env = mountDom();
  let root: { unmount(): void } | undefined;
  const submitActionRef: RefObject<(() => void) | null> = { current: null };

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
            SessionsProvider,
            { store },
            createElement(ThreadView, { submitActionRef }),
          ),
        ),
      );
    });

    const textarea = () => find(env.rootEl, (n) => n.tagName === "textarea")!;
    await act(async () => {
      Object.assign(textarea(), { value: "Keep this first message" });
      env.dom.dispatch(textarea(), "input");
    });

    // Trigger submit and await the immediate create -> open -> send-failure chain inside one act()
    // so React has not yet run passive effects for the newly opened thread when send fails.
    let sendSettled!: () => void;
    const sendDone = new Promise<void>((resolve) => {
      sendSettled = resolve;
    });
    const origCall = script.client.call;
    script.client.call = async (method, params) => {
      try {
        return await origCall(method, params);
      } finally {
        if (method === "thread.send") sendSettled();
      }
    };

    await act(async () => {
      submitActionRef.current?.();
      await sendDone;
      await Promise.resolve();
      await Promise.resolve();
    });

    assert.equal(store.getSnapshot().openThreadId, "created-1");
    assert.equal(attr(textarea(), "id"), "sessions-composer");
    assert.equal(textarea().value, "Keep this first message");
    const errNode = find(
      env.rootEl,
      (n) => attr(n, "data-slot") === "composer-error",
    );
    assert.ok(errNode, "composer-error rendered on immediate failure");
    assert.equal(textOf(errNode), "Provider is temporarily busy.");
  } finally {
    if (root) await act(async () => root!.unmount());
    env.uninstall();
    store.dispose();
  }
});

test("G3 #2 (race): fast first-send failure restores text and error even when send fails before draftKey effect runs", async () => {
  const { useThreadDraft } =
    await import("../src/sessions/view/useThreadDraft");
  const { useComposerOptions } =
    await import("../src/sessions/view/useComposerOptions");
  const { useThreadActions } =
    await import("../src/sessions/view/useThreadActions");
  const { newSessionDraftKey, threadDraftKey } =
    await import("../src/sessions/lib/drafts");

  const p = makeProject("p1", "relay");
  const created = makeThread("created-fast", p.id, {
    agent: "claude",
    access: "edit",
    title: "",
    turn: 0,
  });

  const script = makeScriptedClient({
    projects: [p],
    onCreate: () => created,
    onSend: () => {
      throw new SessionsError("busy", "Immediate refusal");
    },
  });
  const baseStore = createSessionsStore(script.client);
  await baseStore.start();

  // Hold React notification until after `handleSendNewSession` settles so `useThreadDraft`'s
  // effect for the new `draftKey` is guaranteed not to have run when `store.send` fails.
  const listeners = new Set<() => void>();
  let holdNotifications = false;
  let dirty = false;
  const offBase = baseStore.subscribe(() => {
    if (holdNotifications) {
      dirty = true;
      return;
    }
    for (const l of [...listeners]) l();
  });
  const store = {
    ...baseStore,
    subscribe(listener: () => void) {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
  };

  const env = mountDom();
  let root: { unmount(): void } | undefined;
  let latestDraft = "";
  let latestError: string | undefined;
  let triggerSend!: () => Promise<void>;
  let editDraft!: (next: string) => void;

  function Harness() {
    const snap = store.getSnapshot();
    const openThreadId = snap.openThreadId;
    const thread = openThreadId
      ? snap.threads.find((t) => t.id === openThreadId)
      : undefined;
    const draftKey = openThreadId
      ? threadDraftKey(openThreadId)
      : newSessionDraftKey(p.id);
    const composerRef: RefObject<HTMLTextAreaElement | null> = {
      current: null,
    };
    const draftState = useThreadDraft({
      draftKey,
      thread,
      activeComposerRef: composerRef,
    });
    const composerOptions = useComposerOptions({
      store,
      openThreadId,
      thread,
      effectiveProjectId: p.id,
      agents: snap.agents,
      models: snap.models,
      accounts: snap.accounts,
    });
    const actions = useThreadActions({
      store,
      threadId: thread?.id,
      thread,
      running: false,
      effectiveProjectId: p.id,
      setSelectedProjectId: () => {},
      lastTurnUserMessage: undefined,
      draftState,
      composerOptions,
    });
    latestDraft = draftState.draft;
    latestError = draftState.composerError;
    triggerSend = actions.handleSendNewSession;
    editDraft = draftState.handleComposerEdit;
    return createElement("div", null, draftState.draft);
  }

  function Root() {
    const [, setTick] = useState(0);
    useEffect(() => store.subscribe(() => setTick((n) => n + 1)), []);
    return createElement(Harness);
  }

  const { useState, useEffect } = await import("react");

  try {
    const { createRoot } = await import("react-dom/client");
    const mounted = createRoot(env.rootEl as unknown as Element);
    root = mounted;
    await act(async () => {
      mounted.render(createElement(Root));
    });

    await act(async () => {
      editDraft("Do not lose this prompt");
    });
    assert.equal(latestDraft, "Do not lose this prompt");

    // Hold store notifications during create -> open -> immediate-send-failure so `useEffect`
    // has NOT yet seen the new `draftKey` when `store.send` returns `{ ok: false }`.
    holdNotifications = true;
    await act(async () => {
      await triggerSend();
    });
    // Now flush the deferred store update so `useThreadDraft`'s `useEffect([draftKey])` runs.
    holdNotifications = false;
    await act(async () => {
      if (dirty) {
        dirty = false;
        for (const l of [...listeners]) l();
      }
    });

    assert.equal(store.getSnapshot().openThreadId, "created-fast");
    assert.equal(latestDraft, "Do not lose this prompt");
    assert.equal(latestError, "Immediate refusal");
  } finally {
    offBase();
    if (root) await act(async () => root!.unmount());
    env.uninstall();
    baseStore.dispose();
  }
});

test("G3 #3: refused retry keeps banner, shows composer error, guards concurrent clicks, and preserves Full access until accepted", async () => {
  const { ThreadView } = await loadViews();
  const p = makeProject("p1", "relay");
  const thread = makeThread("t1", p.id, {
    state: "failed",
    access: "edit",
    turn: 1,
    error: { class: "transport", text: "Connection dropped" },
  });
  const userItem: Item = {
    id: "u1",
    threadId: "t1",
    seq: 1,
    turn: 1,
    status: "completed",
    type: "user-message",
    text: "Run tests",
    attachments: [],
    clientMsgId: "old-msg",
    createdAt: NOW - 5_000,
    updatedAt: NOW - 5_000,
  };

  let nextBehavior: "reject" | "defer-accept" = "reject";
  let resolveDeferred!: (res: SessionsMethods["thread.send"]["result"]) => void;
  const script = makeScriptedClient({
    projects: [p],
    threads: [thread],
    itemsByThread: { t1: [userItem] },
    onSend: (params) => {
      if (nextBehavior === "reject") {
        throw new SessionsError("busy", "Still disconnected.");
      }
      return new Promise((resolve) => {
        resolveDeferred = resolve;
        void params;
      });
    },
  });

  const store = createSessionsStore(script.client);
  await store.start();
  await store.openThread("t1");

  const env = mountDom();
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

    // Choose Full access via the AccessPicker + confirm dialog.
    const accessChip = () =>
      find(env.rootEl, (n) => attr(n, "data-slot") === "access-chip")!;
    assert.ok(accessChip(), "access chip rendered");
    assert.match(textOf(accessChip()), /Can edit/);

    await act(async () => {
      env.dispatch(accessChip(), "click", { detail: 1 });
    });
    const fullOption = find(
      env.body,
      (n) =>
        attr(n, "data-slot") === "access-option" &&
        attr(n, "data-access-mode") === "full",
    )!;
    assert.ok(fullOption, "Full access option rendered");
    await act(async () => {
      env.dispatch(fullOption, "click", { detail: 1 });
    });
    const confirmFullBtn = find(
      env.body,
      (n) => attr(n, "data-slot") === "full-access-confirm",
    )!;
    assert.ok(confirmFullBtn, "Full access confirm button rendered");
    await act(async () => {
      env.dispatch(confirmFullBtn, "click", { detail: 1 });
    });
    assert.match(textOf(accessChip()), /Full access/);

    // 1. Refused retry: banner stays, composer-error shows, Full access is STILL chosen.
    const retryBtn = () =>
      find(env.rootEl, (n) => attr(n, "data-slot") === "failure-action-retry")!;
    assert.ok(retryBtn(), "Try again button rendered");

    await act(async () => {
      env.dom.dispatch(retryBtn(), "click", { detail: 1 });
      await new Promise((resolve) => setTimeout(resolve, 0));
    });

    assert.equal(script.sendCalls.length, 1);
    assert.equal(script.sendCalls[0].options?.access, "full");
    assert.ok(
      find(env.rootEl, (n) => attr(n, "data-slot") === "failure-banner"),
      "failure banner remains after refused retry",
    );
    const errNode = find(
      env.rootEl,
      (n) => attr(n, "data-slot") === "composer-error",
    );
    assert.ok(errNode, "composer-error shown after refused retry");
    assert.equal(textOf(errNode), "Still disconnected.");
    assert.equal(
      store.getSnapshot().pending["t1"]?.length ?? 0,
      0,
      "refused retry does not leave failed pending message in timeline",
    );
    assert.match(
      textOf(accessChip()),
      /Full access/,
      "Full access stays chosen after refused retry",
    );

    // 2. Two clicks in the same tick while a retry is in flight, plus a composer submit: only one send fires.
    nextBehavior = "defer-accept";
    const composerTextarea = find(
      env.rootEl,
      (n) => attr(n, "id") === "sessions-composer",
    )!;
    await act(async () => {
      Object.assign(composerTextarea, { value: "Concurrent composer send" });
      env.dom.dispatch(composerTextarea, "input");
    });
    await act(async () => {
      const btn = retryBtn();
      env.dom.dispatch(btn, "click", { detail: 1 });
      env.dom.dispatch(btn, "click", { detail: 1 });
      env.dom.dispatch(composerTextarea, "keydown", { key: "Enter" });
    });
    assert.equal(
      script.sendCalls.length,
      2,
      "second click and concurrent composer send while retry runs both do nothing",
    );
    assert.equal(script.sendCalls[1].options?.access, "full");
    // While in flight, Full access has NOT been given up yet.
    assert.match(
      textOf(accessChip()),
      /Full access/,
      "Full access is not given up before send answers",
    );

    // 3. Once the retry is accepted, Full access resets to the previous non-full mode ("Can edit").
    await act(async () => {
      resolveDeferred({
        queued: false,
        message: {
          id: script.sendCalls[1].clientMsgId,
          threadId: "t1",
          text: "Run tests",
          attachments: [],
          options: { access: "full" },
          state: "started",
          createdAt: NOW,
        },
      });
      await new Promise((resolve) => setTimeout(resolve, 0));
    });

    assert.match(
      textOf(accessChip()),
      /Can edit/,
      "Full access resets after accepted retry",
    );
    assert.equal(
      find(env.rootEl, (n) => attr(n, "data-slot") === "composer-error"),
      undefined,
      "composer-error cleared on accepted retry",
    );
  } finally {
    if (root) await act(async () => root!.unmount());
    env.uninstall();
    store.dispose();
  }
});

test("G3 #4: dialog action errors stay inside the dialog; non-dialog action errors appear dismissible above the composer and clear on success or thread switch", async () => {
  const { ThreadView } = await loadViews();
  const p = makeProject("p1", "relay");
  const t1 = makeThread("t1", p.id, {
    title: "First thread",
    state: "running",
  });
  const t2 = makeThread("t2", p.id, { title: "Second thread", state: "idle" });
  const queuedMsg: Message = {
    id: "q1",
    threadId: "t1",
    text: "Queued follow-up",
    attachments: [],
    options: { access: "edit" },
    state: "queued",
    createdAt: NOW,
  };

  let failRename = true;
  let failRemove = true;
  let failStop = true;
  let failRemoveQueued = true;

  const script = makeScriptedClient({
    projects: [p],
    threads: [t1, t2],
    queuedByThread: { t1: [queuedMsg] },
    onUpdate: (params) => {
      if (params.title !== undefined && failRename) {
        throw new SessionsError("invalid", "Title cannot be saved.");
      }
      return {
        ...t1,
        ...(params.title !== undefined ? { title: params.title } : {}),
        ...(params.pinned !== undefined ? { pinned: params.pinned } : {}),
      };
    },
    onRemove: () => {
      if (failRemove)
        throw new SessionsError("busy", "Cannot remove while busy.");
    },
    onStop: () => {
      if (failStop) throw new SessionsError("busy", "Stop request failed.");
    },
    onRemoveQueued: () => {
      if (failRemoveQueued) {
        throw new SessionsError("busy", "Could not remove queued message.");
      }
    },
  });

  const store = createSessionsStore(script.client);
  await store.start();
  await store.openThread("t1");

  const env = mountDom();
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

    const timeline = () =>
      find(env.rootEl, (n) => attr(n, "data-slot") === "timeline-scroller")!;
    const dock = () =>
      find(env.rootEl, (n) => attr(n, "data-slot") === "composer-dock");
    const liveRegion = () =>
      find(env.rootEl, (n) => attr(n, "data-slot") === "sessions-live-region")!;
    const openHeaderMenu = async () => {
      const trigger = find(
        env.rootEl,
        (n) => attr(n, "aria-label") === "Session actions",
      )!;
      assert.ok(trigger, "thread actions menu trigger rendered");
      await act(async () => {
        env.dispatch(trigger, "pointerdown", {
          button: 0,
          ctrlKey: false,
          pointerType: "mouse",
        });
      });
    };

    // 1. Rename happens in place in the header: a refused title keeps the field and says why in
    // the header (not in the timeline or the dock).
    await openHeaderMenu();
    const renameMenuItem = find(
      env.body,
      (n) => attr(n, "role") === "menuitem" && textOf(n).trim() === "Rename",
    )!;
    assert.ok(renameMenuItem, "Rename menu item rendered");
    await act(async () => {
      env.dispatch(renameMenuItem, "click", { detail: 1 });
    });

    const renameField = () =>
      find(env.rootEl, (n) => attr(n, "data-slot") === "rename-field");
    assert.ok(renameField(), "the title became a field");
    await act(async () => {
      // React reads a field's `type` to know it is a text field; the fake DOM sets no property.
      Object.assign(renameField()!, { type: "text", value: "Renamed thread" });
      env.dom.dispatch(renameField()!, "input");
    });
    await act(async () => {
      env.dom.dispatch(renameField()!, "keydown", { key: "Enter" });
      await new Promise((resolve) => setTimeout(resolve, 0));
    });

    assert.ok(renameField(), "the field stays after the engine refused");
    const renameErr = find(
      env.rootEl,
      (n) => attr(n, "data-slot") === "rename-error",
    );
    assert.ok(renameErr, "error shown in the header");
    assert.equal(textOf(renameErr), "Title cannot be saved.");
    assert.equal(attr(renameErr, "role"), "status");
    assert.doesNotMatch(
      textOf(timeline()),
      /Title cannot be saved/,
      "rename error not drawn in timeline",
    );
    assert.equal(
      find(env.rootEl, (n) => attr(n, "data-slot") === "action-error-banner"),
      undefined,
      "rename error not drawn in composer dock",
    );
    assert.equal(
      collect(env.body).filter(
        (n) =>
          (attr(n, "role") === "status" || attr(n, "role") === "alert") &&
          textOf(n).includes("Title cannot be saved."),
      ).length,
      1,
      "exactly one polite live-region announcement for rename error",
    );

    // Esc closes the field unchanged, then Remove's dialog fails.
    await act(async () => {
      env.dom.dispatch(renameField()!, "keydown", { key: "Escape" });
    });
    assert.equal(renameField(), undefined, "the field closed");

    await openHeaderMenu();
    const removeMenuItem = find(
      env.body,
      (n) => attr(n, "role") === "menuitem" && textOf(n).trim() === "Remove",
    )!;
    assert.ok(removeMenuItem, "Remove menu item rendered");
    await act(async () => {
      env.dispatch(removeMenuItem, "click", { detail: 1 });
    });

    const removeDialog = () =>
      find(env.body, (n) => attr(n, "role") === "dialog");
    assert.ok(removeDialog(), "Remove dialog opened");
    const confirmRemoveBtn = find(
      removeDialog()!,
      (n) => n.tagName === "button" && textOf(n).trim() === "Remove",
    )!;
    await act(async () => {
      env.dispatch(confirmRemoveBtn, "click", { detail: 1 });
      await new Promise((resolve) => setTimeout(resolve, 0));
    });

    assert.ok(removeDialog(), "Remove dialog stays open after failure");
    const removeErr = find(
      removeDialog()!,
      (n) => attr(n, "data-slot") === "remove-dialog-error",
    );
    assert.ok(removeErr, "error shown inside remove dialog");
    assert.equal(textOf(removeErr), "Cannot remove while busy.");
    assert.equal(attr(removeErr, "role"), "status");
    assert.doesNotMatch(
      textOf(timeline()),
      /Cannot remove while busy/,
      "remove error not drawn in timeline",
    );

    // Close remove dialog.
    const cancelRemove = find(
      removeDialog()!,
      (n) => n.tagName === "button" && textOf(n).trim() === "Cancel",
    )!;
    await act(async () => {
      env.dispatch(cancelRemove, "click", { detail: 1 });
    });

    // 2. Non-dialog action failure (stop): appears above composer in composer-dock as dismissible error banner with one polite live region.
    const stopBtn = () =>
      find(env.rootEl, (n) => attr(n, "data-slot") === "composer-stop")!;
    assert.ok(stopBtn(), "Stop button rendered");

    await act(async () => {
      env.dispatch(stopBtn(), "click", { detail: 1 });
      await new Promise((resolve) => setTimeout(resolve, 0));
    });

    const actionBanner = () =>
      find(env.rootEl, (n) => attr(n, "data-slot") === "action-error-banner");
    assert.ok(actionBanner(), "action error banner rendered");
    assert.ok(
      dock() &&
        find(dock()!, (n) => attr(n, "data-slot") === "action-error-banner"),
      "action error banner lives inside composer-dock above composer",
    );
    assert.match(textOf(actionBanner()), /Stop request failed\./);
    assert.doesNotMatch(
      textOf(timeline()),
      /Stop request failed/,
      "stop error not drawn at top of timeline",
    );
    const bannerBox = find(
      actionBanner()!,
      (n) => attr(n, "data-tone") === "error",
    );
    assert.ok(bannerBox, "action error uses error banner tone");
    assert.equal(
      attr(bannerBox, "role"),
      "status",
      "action error banner uses polite live region",
    );
    assert.equal(
      textOf(liveRegion()),
      "",
      "error is not duplicated in sessions-live-region",
    );
    assert.equal(
      collect(env.body).filter(
        (n) =>
          (attr(n, "role") === "status" || attr(n, "role") === "alert") &&
          textOf(n).includes("Stop request failed."),
      ).length,
      1,
      "exactly one polite live-region announcement for stop error",
    );

    // Dismissing the banner removes it.
    const dismissBtn = find(
      actionBanner()!,
      (n) => n.tagName === "button" && attr(n, "aria-label") === "Dismiss",
    )!;
    assert.ok(dismissBtn, "dismiss button rendered on action error banner");
    await act(async () => {
      env.dispatch(dismissBtn, "click", { detail: 1 });
    });
    assert.equal(actionBanner(), undefined, "action error banner dismissed");

    // Failing again, then succeeding on the SAME action clears the banner.
    await act(async () => {
      env.dispatch(stopBtn(), "click", { detail: 1 });
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    assert.ok(actionBanner(), "stop error re-appeared");
    failStop = false;
    await act(async () => {
      env.dispatch(stopBtn(), "click", { detail: 1 });
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    assert.equal(
      actionBanner(),
      undefined,
      "action error clears when same action next succeeds",
    );

    // Failing removeQueued shows error; an unrelated action (pin) succeeding does NOT clear it; switching threads clears it.
    const removeQueuedBtn = find(
      env.rootEl,
      (n) => attr(n, "data-slot") === "queued-remove",
    )!;
    assert.ok(removeQueuedBtn, "queued remove button rendered");
    await act(async () => {
      env.dispatch(removeQueuedBtn, "click", { detail: 1 });
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    assert.ok(actionBanner(), "removeQueued error shown in dock");
    assert.match(textOf(actionBanner()), /Could not remove queued message\./);

    await openHeaderMenu();
    const pinMenuItem = find(
      env.body,
      (n) => attr(n, "role") === "menuitem" && textOf(n).trim() === "Pin",
    )!;
    assert.ok(pinMenuItem, "Pin menu item rendered");
    await act(async () => {
      env.dispatch(pinMenuItem, "click", { detail: 1 });
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    assert.ok(
      actionBanner(),
      "different action succeeding does not hide earlier removeQueued error",
    );

    // Switching threads clears the action error banner.
    await act(async () => {
      await store.openThread("t2");
    });
    assert.equal(
      actionBanner(),
      undefined,
      "action error disappears when switching threads",
    );
    failRename = false;
    failRemove = false;
    failRemoveQueued = false;
  } finally {
    if (root) await act(async () => root!.unmount());
    env.uninstall();
    store.dispose();
  }
});

test("G3 #5: SessionsPage remembers open thread across unmount/remount, clears removed threads, clears on New session, and honors explicit choice", async () => {
  const { SessionsPage } = await loadViews();
  const {
    LAST_THREAD_STORAGE_KEY,
    loadLastThreadId,
    saveLastThreadId,
    clearLastThreadId,
  } = await import("../src/sessions/lib/last-thread");

  assert.equal(LAST_THREAD_STORAGE_KEY, "relay.sessions.lastThread.v1");

  // Throwing storage fails quietly, matching drafts and project defaults.
  const brokenStorage: Storage = {
    length: 0,
    clear() {
      throw new Error("denied");
    },
    getItem() {
      throw new Error("denied");
    },
    key() {
      throw new Error("denied");
    },
    removeItem() {
      throw new Error("denied");
    },
    setItem() {
      throw new Error("quota");
    },
  };
  assert.equal(loadLastThreadId(brokenStorage), undefined);
  assert.doesNotThrow(() => saveLastThreadId("t1", brokenStorage));
  assert.doesNotThrow(() => clearLastThreadId(brokenStorage));

  const storage = makeStorage();
  const p = makeProject("p1", "relay");
  const t1 = makeThread("t1", p.id, { title: "Waiting approval thread" });
  const t2 = makeThread("t2", p.id, { title: "Explicit choice thread" });

  const mountPage = async (
    client: SessionsClient,
    initialThreadId?: string,
  ) => {
    const env = mountDom({ storage });
    const { createRoot } = await import("react-dom/client");
    const root = createRoot(env.rootEl as unknown as Element);
    await act(async () => {
      root.render(
        createElement(
          I18nContext.Provider,
          { value: i18nValue("en") },
          createElement(SessionsPage, { client, initialThreadId }),
        ),
      );
      await new Promise((resolve) => setTimeout(resolve, 10));
    });
    return {
      env,
      async unmount() {
        await act(async () => root.unmount());
        env.uninstall();
      },
    };
  };

  // 1. Mount, open t1, unmount, mount again -> t1 is open.
  const script1 = makeScriptedClient({ projects: [p], threads: [t1, t2] });
  const page1 = await mountPage(script1.client);
  try {
    const row1 = find(
      page1.env.rootEl,
      (n) =>
        attr(n, "data-slot") === "thread-row" &&
        attr(n, "data-thread-id") === "t1",
    )!;
    assert.ok(row1, "t1 row rendered");
    await act(async () => {
      page1.env.dispatch(row1, "click", { detail: 1 });
      await new Promise((resolve) => setTimeout(resolve, 10));
    });
    assert.equal(storage.getItem(LAST_THREAD_STORAGE_KEY), "t1");
    assert.ok(
      find(page1.env.rootEl, (n) => attr(n, "data-slot") === "thread-header"),
      "t1 header rendered",
    );
  } finally {
    await page1.unmount();
  }

  const script2 = makeScriptedClient({ projects: [p], threads: [t1, t2] });
  const page2 = await mountPage(script2.client);
  try {
    const header = find(
      page2.env.rootEl,
      (n) => attr(n, "data-slot") === "thread-header",
    );
    assert.ok(header, "remembered thread opened on remount");
    assert.match(textOf(header), /Waiting approval thread/);

    // 2. Choosing "New session" clears the entry; remounting opens nothing.
    const newSessionBtn = find(
      page2.env.rootEl,
      (n) => n.tagName === "button" && textOf(n).includes("New session"),
    )!;
    assert.ok(newSessionBtn, "New session button rendered");
    await act(async () => {
      page2.env.dispatch(newSessionBtn, "click", { detail: 1 });
      await new Promise((resolve) => setTimeout(resolve, 10));
    });
    assert.equal(storage.getItem(LAST_THREAD_STORAGE_KEY), null);
  } finally {
    await page2.unmount();
  }

  const script3 = makeScriptedClient({ projects: [p], threads: [t1, t2] });
  const page3 = await mountPage(script3.client);
  try {
    assert.equal(
      find(page3.env.rootEl, (n) => attr(n, "data-slot") === "thread-header"),
      undefined,
      "remount after New session opens nothing",
    );
    assert.ok(
      find(page3.env.rootEl, (n) => attr(n, "id") === "sessions-new-composer"),
      "new session composer shown",
    );
  } finally {
    await page3.unmount();
  }

  // 3. A removed thread in storage opens nothing and removes the stale entry.
  storage.setItem(LAST_THREAD_STORAGE_KEY, "t-removed");
  const script4 = makeScriptedClient({ projects: [p], threads: [t1, t2] });
  const page4 = await mountPage(script4.client);
  try {
    assert.equal(
      find(page4.env.rootEl, (n) => attr(n, "data-slot") === "thread-header"),
      undefined,
      "removed thread is not opened",
    );
    assert.equal(
      storage.getItem(LAST_THREAD_STORAGE_KEY),
      null,
      "stale removed thread id is cleared from storage",
    );
  } finally {
    await page4.unmount();
  }

  // 4. An explicit choice at mount (initialThreadId) wins over stored lastThread.
  storage.setItem(LAST_THREAD_STORAGE_KEY, "t1");
  const script5 = makeScriptedClient({ projects: [p], threads: [t1, t2] });
  const page5 = await mountPage(script5.client, "t2");
  try {
    const header = find(
      page5.env.rootEl,
      (n) => attr(n, "data-slot") === "thread-header",
    );
    assert.ok(header, "explicit initialThreadId opened");
    assert.match(textOf(header), /Explicit choice thread/);
    assert.equal(storage.getItem(LAST_THREAD_STORAGE_KEY), "t2");
  } finally {
    await page5.unmount();
  }
});

test("G3 #6: paths inside project show relative, paths outside show real path with ~ and middle shortening, never ../, and folded summary counts outside files apart", async () => {
  const { formatDisplayPath, formatStepTitle, partitionProjectFiles } =
    await import("../src/sessions/lib/paths");
  const { ThreadView } = await loadViews();

  const deepProject =
    "/Users/alice/Documents/GitHub/cc-switch/.claude/worktrees/relay-mcp";
  const home = "/Users/alice";
  const longOutside =
    "/Users/alice/.gemini/antigravity-cli/brain/d408bef1-3e14-4cea-8059-74a1dfb62186/implementation_plan.md";

  // 1. Relative path inside project.
  const relIn = formatDisplayPath(
    "src/sessions/view/WorkGroup.tsx",
    deepProject,
    home,
  );
  assert.equal(relIn.outside, false);
  assert.equal(relIn.display, "src/sessions/view/WorkGroup.tsx");

  // 2. Absolute path inside project.
  const absIn = formatDisplayPath(
    `${deepProject}/src/sessions/lib/timeline.ts`,
    deepProject,
    home,
  );
  assert.equal(absIn.outside, false);
  assert.equal(absIn.display, "src/sessions/lib/timeline.ts");

  // Sibling folder with matching string prefix is outside.
  const sibling = formatDisplayPath(
    `${deepProject}-other/notes.md`,
    deepProject,
    home,
  );
  assert.equal(sibling.outside, true);
  assert.match(sibling.display, /^~\//);

  // 3. Absolute path outside with known home folder.
  const outWithHome = formatDisplayPath(longOutside, deepProject, home);
  assert.equal(outWithHome.outside, true);
  assert.match(outWithHome.display, /^~\/\.gemini\//);
  assert.match(outWithHome.display, /…/);
  assert.match(outWithHome.display, /implementation_plan\.md$/);
  assert.ok(outWithHome.display.length <= 56);
  assert.equal(outWithHome.tooltip, longOutside);

  // Short path under home does not get shortened, and sibling home prefix is not replaced with ~.
  const shortHome = formatDisplayPath("/Users/alice/.zshrc", deepProject, home);
  assert.equal(shortHome.outside, true);
  assert.equal(shortHome.display, "~/.zshrc");
  assert.equal(shortHome.tooltip, "/Users/alice/.zshrc");

  const otherUser = formatDisplayPath(
    "/Users/alice2/.zshrc",
    deepProject,
    home,
  );
  assert.equal(otherUser.outside, true);
  assert.equal(otherUser.display, "/Users/alice2/.zshrc");

  // 4. Path outside without known home folder stays absolute.
  const outNoHome = formatDisplayPath(longOutside, deepProject, undefined);
  assert.equal(outNoHome.outside, true);
  assert.match(outNoHome.display, /^\/Users\/alice\//);
  assert.doesNotMatch(outNoHome.display, /^~/);
  assert.match(outNoHome.display, /…/);
  assert.match(outNoHome.display, /implementation_plan\.md$/);
  assert.equal(outNoHome.tooltip, longOutside);

  // 5. Path climbing out with ../ (exact Antigravity shape).
  const climbed = formatDisplayPath(
    "../../../../../../.gemini/antigravity-cli/brain/d408bef1-3e14-4cea-8059-74a1dfb62186/implementation_plan.md",
    deepProject,
    home,
  );
  assert.equal(climbed.outside, true);
  assert.doesNotMatch(climbed.display, /\.\.\//);
  assert.match(climbed.display, /^~\/\.gemini\//);
  assert.match(climbed.display, /implementation_plan\.md$/);
  assert.equal(climbed.tooltip, longOutside);

  // Climbing past root clamps at /.
  const pastRoot = formatDisplayPath(
    "../../../../../../../../../../etc/hosts",
    deepProject,
    home,
  );
  assert.equal(pastRoot.outside, true);
  assert.equal(pastRoot.display, "/etc/hosts");
  assert.doesNotMatch(pastRoot.display, /\.\.\//);

  // Climbing out and back into the project resolves relative inside.
  const roundtrip = formatDisplayPath(
    "../relay-mcp/src/index.ts",
    deepProject,
    home,
  );
  assert.equal(roundtrip.outside, false);
  assert.equal(roundtrip.display, "src/index.ts");

  // Step title formatting: file steps reformat paths, commands/URLs stay untouched.
  const editedTitle = formatStepTitle(
    "Edit ../../../../../../.gemini/antigravity-cli/brain/d408bef1-3e14-4cea-8059-74a1dfb62186/implementation_plan.md",
    "edit",
    deepProject,
    home,
  );
  assert.doesNotMatch(editedTitle.text, /\.\.\//);
  assert.match(
    editedTitle.text,
    /^Edit ~\/\.gemini\/.*….*implementation_plan\.md$/,
  );
  assert.ok(editedTitle.tooltip?.includes(longOutside));

  const cmdTitle = formatStepTitle(
    "git log main..HEAD",
    "command",
    deepProject,
    home,
  );
  assert.equal(cmdTitle.text, "git log main..HEAD");
  assert.equal(cmdTitle.tooltip, undefined);

  const partition = partitionProjectFiles(
    [
      "src/a.ts",
      `${deepProject}/src/b.ts`,
      "src/c.ts",
      "../../../../../../.gemini/antigravity-cli/brain/d408bef1-3e14-4cea-8059-74a1dfb62186/implementation_plan.md",
    ],
    deepProject,
  );
  assert.equal(partition.inside.length, 3);
  assert.equal(partition.outside.length, 1);

  // 6. Rendered ThreadView / WorkGroup check (with homeDir and without homeDir).
  const p = makeProject("p1", "relay-mcp", deepProject);
  const t1 = makeThread("t1", p.id, { state: "idle", turn: 1 });
  const climbedRel =
    "../../../../../../.gemini/antigravity-cli/brain/d408bef1-3e14-4cea-8059-74a1dfb62186/implementation_plan.md";
  const items: Item[] = [
    {
      id: "u1",
      threadId: "t1",
      seq: 1,
      turn: 1,
      status: "completed",
      type: "user-message",
      text: "Update files",
      attachments: [],
      createdAt: NOW - 20_000,
      updatedAt: NOW - 20_000,
    },
    {
      id: "tc-in",
      threadId: "t1",
      seq: 2,
      turn: 1,
      status: "completed",
      type: "tool-call",
      tool: "edit",
      title: `${deepProject}/src/b.ts`,
      truncated: false,
      diffs: [
        {
          path: `${deepProject}/src/b.ts`,
          patch: "@@ -1 +1 @@\n-old\n+new\n",
          added: 1,
          removed: 1,
        },
      ],
      createdAt: NOW - 15_000,
      updatedAt: NOW - 15_000,
    },
    {
      id: "tc-out",
      threadId: "t1",
      seq: 3,
      turn: 1,
      status: "completed",
      type: "tool-call",
      tool: "edit",
      title: `edit ${climbedRel}`,
      truncated: false,
      diffs: [
        {
          path: climbedRel,
          patch: "@@ -1 +1 @@\n-plan\n+plan v2\n",
          added: 1,
          removed: 1,
        },
      ],
      createdAt: NOW - 10_000,
      updatedAt: NOW - 10_000,
    },
    {
      id: "ts1",
      threadId: "t1",
      seq: 4,
      turn: 1,
      status: "completed",
      type: "turn-summary",
      durationMs: 12_000,
      steps: 4,
      files: ["src/a.ts", `${deepProject}/src/b.ts`, "src/c.ts", climbedRel],
      createdAt: NOW - 8_000,
      updatedAt: NOW - 8_000,
    },
    {
      id: "a1",
      threadId: "t1",
      seq: 5,
      turn: 1,
      status: "completed",
      type: "assistant-message",
      text: "Done.",
      truncated: false,
      createdAt: NOW - 5_000,
      updatedAt: NOW - 5_000,
    },
  ];

  const scriptWithHome = makeScriptedClient({
    projects: [p],
    threads: [t1],
    itemsByThread: { t1: items },
    homeDir: home,
  });
  const storeWithHome = createSessionsStore(scriptWithHome.client);
  await storeWithHome.start();
  await storeWithHome.openThread("t1");

  const env = mountDom();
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
            SessionsProvider,
            { store: storeWithHome },
            createElement(ThreadView),
          ),
        ),
      );
    });

    const workGroup = find(
      env.rootEl,
      (n) => attr(n, "data-slot") === "work-group",
    )!;
    assert.ok(workGroup, "work group rendered");
    const summaryTrigger = find(workGroup, (n) => n.tagName === "button")!;
    assert.equal(
      textOf(summaryTrigger),
      "Worked for 12 s · 4 steps · 3 files · 1 outside the project",
    );

    // Expand work group and both steps.
    await act(async () => {
      env.dispatch(summaryTrigger, "click", { detail: 1 });
    });

    const stepRows = collect(workGroup).filter(
      (n) => attr(n, "data-slot") === "step-row",
    );
    assert.equal(stepRows.length, 2);
    const inTrigger = find(stepRows[0], (n) => n.tagName === "button")!;
    const outTrigger = find(stepRows[1], (n) => n.tagName === "button")!;
    assert.match(textOf(inTrigger), /src\/b\.ts/);
    assert.doesNotMatch(textOf(inTrigger), /\/Users\/alice/);
    assert.doesNotMatch(textOf(outTrigger), /\.\.\//);
    assert.match(
      textOf(outTrigger),
      /~\/\.gemini\/.*….*implementation_plan\.md/,
    );

    await act(async () => {
      env.dispatch(inTrigger, "click", { detail: 1 });
      env.dispatch(outTrigger, "click", { detail: 1 });
    });

    const diffPaths = collect(workGroup).filter(
      (n) => attr(n, "data-slot") === "diff-path",
    );
    assert.equal(diffPaths.length, 2);
    assert.equal(textOf(diffPaths[0]), "src/b.ts");
    assert.doesNotMatch(textOf(diffPaths[1]), /\.\.\//);
    assert.match(
      textOf(diffPaths[1]),
      /^~\/\.gemini\/.*….*implementation_plan\.md$/,
    );
    assert.equal(attr(diffPaths[1], "title"), longOutside);
  } finally {
    if (root) await act(async () => root!.unmount());
    env.uninstall();
    storeWithHome.dispose();
  }

  // Also check without homeDir (stays absolute, no ~) and with only outside files in turn-summary.
  const onlyOutsideItems: Item[] = [
    items[0],
    items[2],
    {
      id: "ts-out-only",
      threadId: "t1",
      seq: 4,
      turn: 1,
      status: "completed",
      type: "turn-summary",
      durationMs: 5_000,
      steps: 1,
      files: [climbedRel],
      createdAt: NOW - 8_000,
      updatedAt: NOW - 8_000,
    },
    items[4],
  ];
  const scriptNoHome = makeScriptedClient({
    projects: [p],
    threads: [t1],
    itemsByThread: { t1: onlyOutsideItems },
  });
  const storeNoHome = createSessionsStore(scriptNoHome.client);
  await storeNoHome.start();
  await storeNoHome.openThread("t1");
  const env2 = mountDom();
  let root2: { unmount(): void } | undefined;
  try {
    const { createRoot } = await import("react-dom/client");
    const mounted = createRoot(env2.rootEl as unknown as Element);
    root2 = mounted;
    await act(async () => {
      mounted.render(
        createElement(
          I18nContext.Provider,
          { value: i18nValue("en") },
          createElement(
            SessionsProvider,
            { store: storeNoHome },
            createElement(ThreadView),
          ),
        ),
      );
    });
    const wg = find(env2.rootEl, (n) => attr(n, "data-slot") === "work-group")!;
    const wgTrigger = find(wg, (n) => n.tagName === "button")!;
    assert.equal(
      textOf(wgTrigger),
      "Worked for 5 s · 1 step · 1 outside the project",
    );
    await act(async () => {
      env2.dispatch(wgTrigger, "click", { detail: 1 });
    });
    const stepBtn = find(
      find(wg, (n) => attr(n, "data-slot") === "step-row")!,
      (n) => n.tagName === "button",
    )!;
    assert.doesNotMatch(textOf(stepBtn), /~/);
    assert.doesNotMatch(textOf(stepBtn), /\.\.\//);
    assert.match(
      textOf(stepBtn),
      /\/Users\/alice\/.*….*implementation_plan\.md/,
    );
  } finally {
    if (root2) await act(async () => root2!.unmount());
    env2.uninstall();
    storeNoHome.dispose();
  }
});

test("G3-fix1 #1 & #2: only edit/read step titles rewrite paths, and tooltips appear only when they differ from shown text", async () => {
  const { formatDisplayPath, formatStepTitle } =
    await import("../src/sessions/lib/paths");

  const project = "/Users/alice/work/shop";
  const home = "/Users/alice";
  const longOutside =
    "/Users/alice/.gemini/antigravity-cli/brain/d408bef1-3e14-4cea-8059-74a1dfb62186/implementation_plan.md";

  // #1: edit and read titles rewrite paths.
  const editInside = formatStepTitle(
    `${project}/src/app.ts`,
    "edit",
    project,
    home,
  );
  assert.equal(editInside.text, "src/app.ts");
  assert.equal(editInside.tooltip, undefined);

  const readOutsideLong = formatStepTitle(
    `Read ${longOutside}`,
    "read",
    project,
    home,
  );
  assert.match(
    readOutsideLong.text,
    /^Read ~\/\.gemini\/.*….*implementation_plan\.md$/,
  );
  assert.equal(readOutsideLong.tooltip, `Read ${longOutside}`);

  // #1: search, subagent (agent), mcp and other (tool) titles containing paths stay untouched with no tooltip.
  const sentenceWithPath =
    "Explore the repo at /Users/alice/work/shop and report";
  const longSentenceWithOutside = `Inspect ${longOutside} and summarize changes`;

  for (const kind of [
    "command",
    "search",
    "fetch",
    "mcp",
    "subagent",
    "think",
    "other",
  ] as const) {
    const a = formatStepTitle(sentenceWithPath, kind, project, home);
    assert.equal(a.text, sentenceWithPath, `${kind} keeps sentence unchanged`);
    assert.equal(a.tooltip, undefined, `${kind} produces no tooltip`);

    const b = formatStepTitle(longSentenceWithOutside, kind, project, home);
    assert.equal(
      b.text,
      longSentenceWithOutside,
      `${kind} keeps outside path sentence unchanged`,
    );
    assert.equal(b.tooltip, undefined, `${kind} produces no tooltip`);
  }

  // #2: short paths outside the project shown verbatim have NO tooltip; shortened or ~ paths have full path tooltip.
  const shortEtc = formatDisplayPath("/etc/hosts", project, home);
  assert.equal(shortEtc.outside, true);
  assert.equal(shortEtc.display, "/etc/hosts");
  assert.equal(shortEtc.tooltip, undefined);

  const climbedEtc = formatDisplayPath(
    "../../../../../../etc/hosts",
    project,
    home,
  );
  assert.equal(climbedEtc.outside, true);
  assert.equal(climbedEtc.display, "/etc/hosts");
  assert.equal(climbedEtc.tooltip, undefined);

  const shortNoHome = formatDisplayPath("/tmp/notes.md", project, undefined);
  assert.equal(shortNoHome.outside, true);
  assert.equal(shortNoHome.display, "/tmp/notes.md");
  assert.equal(shortNoHome.tooltip, undefined);

  const editShortOutside = formatStepTitle(
    "Edit /etc/hosts",
    "edit",
    project,
    home,
  );
  assert.equal(editShortOutside.text, "Edit /etc/hosts");
  assert.equal(editShortOutside.tooltip, undefined);

  const readShortOutside = formatStepTitle("/etc/hosts", "read", project, home);
  assert.equal(readShortOutside.text, "/etc/hosts");
  assert.equal(readShortOutside.tooltip, undefined);

  const shortenedOutside = formatDisplayPath(longOutside, project, home);
  assert.notEqual(shortenedOutside.display, shortenedOutside.full);
  assert.equal(shortenedOutside.tooltip, longOutside);

  const shortenedNoHome = formatDisplayPath(longOutside, project, undefined);
  assert.notEqual(shortenedNoHome.display, shortenedNoHome.full);
  assert.equal(shortenedNoHome.tooltip, longOutside);
});
