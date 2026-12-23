/**
 * `fakeDom` plus the portal, focus, ResizeObserver and localStorage hooks Radix Dialog, Popover
 * and Collapsible touch when mounted interactively (the same set the G3 and picker tests install),
 * and a `dispatch` that reaches listeners on the app's root and on Radix's `document.body` portals.
 */
import { fakeDom, readableText, type Fake } from "./fake-dom";

export const attr = (node: Fake | undefined, name: string) =>
  (node?.attributes as Map<string, string> | undefined)?.get(name);

export const collect = (node: Fake, out: Fake[] = []): Fake[] => {
  out.push(node);
  for (const child of node.childNodes) collect(child, out);
  return out;
};

/**
 * Loads modules with a `document` present: Radix decides when it is imported whether its layout
 * effects run, so views that open dialogs must be imported this way, before anything else loads
 * Radix in the test's process.
 */
export async function importWithDocument<T>(
  load: () => Promise<T>,
): Promise<T> {
  const g = globalThis as Record<string, unknown>;
  const hadDoc = "document" in g;
  const hadWin = "window" in g;
  if (!hadDoc) g.document = { createElement() {} };
  if (!hadWin) g.window = { document: g.document };
  try {
    return await load();
  } finally {
    if (!hadDoc) Reflect.deleteProperty(g, "document");
    if (!hadWin) Reflect.deleteProperty(g, "window");
  }
}

export function makeStorage(): Storage {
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

export function mountRadixDom(
  options: { narrow?: boolean; storage?: Storage } = {},
) {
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
  /** As in a browser, an element that is taken off the page has the focus no more. */
  const focusedEl = () =>
    activeEl && (body.contains as (n: Fake) => boolean)(activeEl)
      ? activeEl
      : null;
  Object.defineProperty(doc, "activeElement", {
    configurable: true,
    get: () => focusedEl() ?? body,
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

  /** Runs the listeners React and Radix put on the root and on `document.body` for an event. */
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

  /** Presses a key on the document, where Radix listens for Escape. */
  const pressKey = (key: string) => {
    const event = Object.assign(new Event("keydown", { cancelable: true }), {
      key,
    });
    (doc.dispatchEvent as (event: Event) => boolean)(event);
  };

  return {
    dom,
    body,
    rootEl,
    storage,
    dispatch,
    pressKey,
    /** The element that has focus, or null (where `document.activeElement` would say body). */
    activeElement: focusedEl,
    uninstall() {
      for (const [key, value] of Object.entries(prevGlobal)) {
        if (value === undefined) Reflect.deleteProperty(globalThis, key);
        else (globalThis as Record<string, unknown>)[key] = value;
      }
      dom.uninstall();
    },
  };
}
