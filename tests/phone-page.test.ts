import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { tFor } from "../shared/i18n/translate";
import "../shared/i18n/catalogs/all";
import {
  contentSecurityPolicy,
  phoneContentSecurityPolicy,
  withContentSecurityPolicy,
} from "../scripts/csp";
import { I18nContext } from "../src/data/i18n";
import {
  CODE_REFUSED_TEXT,
  MAX_DEVICE_NAME,
  addressWithoutCode,
  cleanCode,
  codeFromFragment,
  forgetKept,
  suggestedDeviceName,
} from "../src/phone/pairing";
import { followVisualViewport } from "../src/phone/viewport";
import { knownEngineText } from "../src/sessions/lib/engine-text";
import { arrangeList } from "../src/sessions/lib/threads";
import { i18nValue } from "./i18n";

const read = (file: string) =>
  readFileSync(new URL(`../${file}`, import.meta.url), "utf8");

/** A Rust string constant's value, with `\` line continuations joined as Rust joins them. */
function rustString(source: string, name: string): string {
  const match = new RegExp(
    `const ${name}: &str =\\s*"((?:[^"\\\\]|\\\\[\\s\\S])*)";`,
  ).exec(source);
  assert.ok(match, `${name} is not in the source`);
  return match[1].replace(/\\\n\s*/g, "");
}

/** The `message` of every `const X: Refusal = Refusal { … }` of the device gate, by name. */
function gateRefusals(): Record<string, string> {
  const source = read("crates/relay-agents/src/devices.rs");
  const found: Record<string, string> = {};
  for (const match of source.matchAll(
    /const (\w+): Refusal = Refusal \{\s*status: \d+,\s*message: "((?:[^"\\]|\\.)*)",\s*\};/g,
  ))
    found[match[1]] = match[2];
  return found;
}

test("the phone page's built policy is the engine's PAGE_POLICY, less what a meta tag cannot say", () => {
  const engine = rustString(
    read("crates/relay-agents/src/http.rs"),
    "PAGE_POLICY",
  );
  const directives = (policy: string) =>
    policy
      .split(";")
      .map((d) => d.trim())
      .filter((d) => d && !d.startsWith("frame-ancestors"))
      .sort();
  assert.deepEqual(
    directives(phoneContentSecurityPolicy("build")),
    directives(engine),
  );
  const built = phoneContentSecurityPolicy("build");
  assert.match(built, /(^|; )style-src 'self'(;|$)/);
  assert.ok(!built.includes("unsafe-inline"), built);
  assert.ok(!built.includes("5173"), built);
  // Development adds only the dev server's styles and socket.
  assert.equal(
    phoneContentSecurityPolicy("serve")
      .replace(" 'unsafe-inline'", "")
      .replace(" ws://127.0.0.1:5173", ""),
    built,
  );
});

test("phone.html gets the phone's policy and the windows keep theirs", () => {
  const html = read("phone.html");
  const built = withContentSecurityPolicy(html, "build", "phone.html");
  assert.ok(built.includes(`content="${phoneContentSecurityPolicy("build")}"`));
  assert.equal(built.match(/Content-Security-Policy/g)?.length, 1);
  // The meta tag never names what only a header can say.
  assert.ok(!built.includes("frame-ancestors"));
  const index = withContentSecurityPolicy(
    read("index.html"),
    "build",
    "index.html",
  );
  assert.ok(index.includes(`content="${contentSecurityPolicy("build")}"`));
  // The phone page has no inline script or style, and links its manifest and icons.
  assert.doesNotMatch(
    html,
    /<style|\sstyle=|<script>|<script(?![^>]*\ssrc=)[^>]*>/,
  );
  assert.match(
    html,
    /<link rel="manifest" href="\/src\/phone\/manifest\.webmanifest"/,
  );
  assert.match(html, /<link rel="apple-touch-icon" href="\/assets\/icons\//);
  assert.match(html, /name="apple-mobile-web-app-capable" content="yes"/);
  assert.match(html, /viewport-fit=cover/);
  assert.match(html, /<html[^>]*\sdata-phone[\s>]/);
  assert.match(html, /<html[^>]*\sdata-strict-styles[\s>]/);
});

test("vite builds the phone entry next to the windows", () => {
  const config = read("vite.config.ts");
  assert.ok(config.includes("./phone.html"));
  assert.match(config, /phoneAssetsPlugin\(\{ entry: "phone\.html" \}\)/);
  // Radix's scroll lock goes through the stand-in that adds no `<style>` element.
  assert.match(
    config,
    /"react-style-singleton": fileURLToPath\(\s*new URL\("\.\/src\/lib\/style-singleton\.ts"/,
  );
});

test("the web manifest names the app, opens standalone at the page and uses the app's icons", () => {
  const manifest = JSON.parse(read("src/phone/manifest.webmanifest")) as {
    name: string;
    display: string;
    start_url: string;
    scope: string;
    icons: { src: string; sizes: string }[];
  };
  assert.equal(manifest.name, "Relay");
  assert.equal(manifest.display, "standalone");
  assert.equal(manifest.start_url, "/");
  assert.equal(manifest.scope, "/");
  const html = read("phone.html");
  for (const icon of manifest.icons) {
    assert.match(icon.src, /^\.\.\/\.\.\/assets\/icons\/app-\d+\.png$/);
    // The build follows the page's links only: each icon is linked from the page too.
    assert.ok(html.includes(icon.src.replace("../..", "")), icon.src);
  }
});

test("a code comes from the fragment once, cleaned, and the address keeps no trace of it", () => {
  assert.equal(
    codeFromFragment("#3f2a9c1d0b7e4a5c6d8e"),
    "3f2a9c1d0b7e4a5c6d8e",
  );
  assert.equal(codeFromFragment("#%203F2A%20"), "3f2a");
  assert.equal(codeFromFragment(""), undefined);
  assert.equal(codeFromFragment("#"), undefined);
  assert.equal(codeFromFragment("#a/b"), undefined);
  assert.equal(codeFromFragment("#%E0%A4%A"), undefined);
  assert.equal(codeFromFragment(`#${"a".repeat(200)}`)?.length, 64);
  assert.equal(cleanCode(" AB cd\n"), "abcd");
  assert.equal(addressWithoutCode({ pathname: "/pair", search: "" }), "/");
  assert.equal(
    addressWithoutCode({ pathname: "/phone.html", search: "?demo" }),
    "/phone.html?demo",
  );
  assert.equal(addressWithoutCode({ pathname: "/", search: "" }), "/");
});

test("the device's name is suggested from the browser", () => {
  const iphone =
    "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Mobile/15E148 Safari/604.1";
  const ipadDesktop =
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Safari/605.1.15";
  const android =
    "Mozilla/5.0 (Linux; Android 15; Pixel 9) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0 Mobile Safari/537.36";
  assert.equal(suggestedDeviceName(iphone, 5, "Phone"), "iPhone");
  assert.equal(suggestedDeviceName(ipadDesktop, 5, "Phone"), "iPad");
  assert.equal(suggestedDeviceName(ipadDesktop, 0, "Phone"), "Phone");
  assert.equal(suggestedDeviceName(android, 5, "Phone"), "Android");
  assert.equal(suggestedDeviceName("", 0, "Telefon"), "Telefon");
  assert.equal(
    MAX_DEVICE_NAME,
    Number(
      /pub const MAX_DEVICE_NAME: usize = (\d+);/.exec(
        read("crates/relay-agents/src/devices.rs"),
      )?.[1],
    ),
  );
});

test("a page that is not paired forgets what it kept, also when a storage refuses", () => {
  const cleared: string[] = [];
  const storage = (name: string, fails = false) =>
    ({
      clear() {
        if (fails) throw new Error("SecurityError");
        cleared.push(name);
      },
    }) as unknown as Storage;
  forgetKept([
    storage("local"),
    undefined,
    storage("broken", true),
    storage("session"),
  ]);
  assert.deepEqual(cleared, ["local", "session"]);
});

test("a device removed while a draft is being typed keeps nothing: the Sessions page goes first, then the storage is cleared", async () => {
  const { act, useRef } = await import("react");
  const { attr, collect, importWithDocument, makeStorage, mountRadixDom } =
    await import("./radix-dom");
  const { PhoneApp } = await importWithDocument(
    () => import("../src/phone/PhoneApp"),
  );
  const { useThreadDraft } =
    await import("../src/sessions/view/useThreadDraft");
  const { DRAFTS_STORAGE_KEY } = await import("../src/sessions/lib/drafts");
  type Connection = import("../src/sessions/client/types").Connection;
  type SessionsClient = import("../src/sessions/client/types").SessionsClient;

  // The device's stream: the engine says "unpaired" when the Mac removed the device.
  let connection: Connection = "open";
  const listeners = new Set<(next: Connection) => void>();
  const client = {
    connection: {
      get: () => connection,
      subscribe(listener: (next: Connection) => void) {
        listeners.add(listener);
        return () => listeners.delete(listener);
      },
    },
  } as unknown as SessionsClient;
  // A stand-in Sessions page with the real draft keeping: it writes a draft being typed back to
  // the storage as it unmounts.
  let type: (text: string) => void = () => {};
  function Drafting() {
    const composer = useRef<HTMLTextAreaElement | null>(null);
    const draft = useThreadDraft({
      draftKey: "t1",
      thread: undefined,
      activeComposerRef: composer,
    });
    type = draft.handleComposerEdit;
    return createElement("p", { "data-slot": "drafting" }, draft.draft);
  }

  const storage = makeStorage();
  const env = mountRadixDom({ storage });
  const forget = () => storage.clear();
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
          createElement(PhoneApp, {
            makeClient: () => client,
            pair: () => Promise.reject(new Error("not in this test")),
            forget,
            client,
            sessions: Drafting,
          }),
        ),
      );
    });
    const slot = (name: string) =>
      collect(env.rootEl).filter((n) => attr(n, "data-slot") === name);
    assert.equal(slot("drafting").length, 1);
    // Typed twice within the half second between writes: the second is still waiting to be
    // written when the device is removed.
    await act(async () => type("Payroll"));
    assert.match(storage.getItem(DRAFTS_STORAGE_KEY) ?? "", /Payroll/);
    await act(async () => type("Payroll numbers for March"));
    assert.doesNotMatch(storage.getItem(DRAFTS_STORAGE_KEY) ?? "", /March/);

    await act(async () => {
      connection = "unpaired";
      for (const listener of [...listeners]) listener("unpaired");
    });
    assert.equal(slot("drafting").length, 0, "the Sessions page went");
    assert.equal(slot("phone-gone").length, 1, "it asks to pair again");
    assert.equal(storage.length, 0, "nothing is left in the storage");
    assert.equal(storage.getItem(DRAFTS_STORAGE_KEY), null);
  } finally {
    if (root) await act(async () => root!.unmount());
    env.uninstall();
  }
});

test("every refusal of the device gate and the removed device's sentence are worded in the page's languages", () => {
  const refusals = gateRefusals();
  // The gate's refusals a phone can see (devices.rs); a missing one fails here.
  assert.deepEqual(Object.keys(refusals).sort(), [
    "CODE_REFUSED",
    "FILES_BUSY",
    "NOT_PAIRED",
    "NOT_SERVED",
    "NO_NAME",
    "OTHER_SITE",
  ]);
  assert.equal(refusals.CODE_REFUSED, CODE_REFUSED_TEXT);
  const deviceGone = rustString(
    read("crates/relay-agents/src/engine/mod.rs"),
    "DEVICE_GONE_TEXT",
  );
  const en = tFor("en");
  const tr = tFor("tr");
  for (const sentence of [...Object.values(refusals), deviceGone]) {
    for (const [language, t] of [
      ["en", en],
      ["tr", tr],
      ["ja", tFor("ja")],
    ] as const) {
      const worded = knownEngineText(sentence, t, language);
      assert.ok(worded, `${language}: ${sentence}`);
      assert.ok(!worded.startsWith("sessions."), worded);
    }
  }
  assert.equal(
    knownEngineText(deviceGone, tr, "tr"),
    "Bu cihaz artık eşleştirilmiş değil.",
  );
  assert.equal(
    knownEngineText(refusals.CODE_REFUSED, tr, "tr"),
    "Bu eşleştirme kodu artık geçerli değil.",
  );
  assert.equal(
    knownEngineText(refusals.OTHER_SITE, en, "en"),
    "This request did not come from Relay’s page.",
  );
});

test("the page's box follows the visible part of the screen and marks the on-screen keyboard", () => {
  const listeners = new Map<string, () => void>();
  const viewport = {
    height: 844,
    offsetTop: 0,
    addEventListener: (type: string, listener: () => void) =>
      listeners.set(type, listener),
    removeEventListener: (type: string) => listeners.delete(type),
  };
  const properties = new Map<string, string>();
  const attributes = new Set<string>();
  const root = {
    style: {
      setProperty: (name: string, value: string) => properties.set(name, value),
      removeProperty: (name: string) => properties.delete(name),
    },
    toggleAttribute: (name: string, on: boolean) =>
      on ? attributes.add(name) : attributes.delete(name),
    removeAttribute: (name: string) => attributes.delete(name),
  } as unknown as HTMLElement;
  const stop = followVisualViewport(viewport, root, () => 844);
  assert.equal(properties.get("--phone-height"), "844px");
  assert.equal(properties.get("--phone-top"), "0px");
  assert.equal(attributes.has("data-keyboard"), false);
  // The keyboard comes up: the visible part is shorter, and Safari scrolls it a little.
  viewport.height = 508.4;
  viewport.offsetTop = 12;
  listeners.get("resize")!();
  assert.equal(properties.get("--phone-height"), "508px");
  assert.equal(properties.get("--phone-top"), "12px");
  assert.equal(attributes.has("data-keyboard"), true);
  stop();
  assert.equal(listeners.size, 0);
  assert.equal(properties.size, 0);
  assert.equal(attributes.size, 0);
});

test("Radix's scroll lock rules go in as an adopted style sheet, never a style element", async () => {
  const g = globalThis as Record<string, unknown>;
  const created: string[] = [];
  class FakeSheet {
    text = "";
    replaceSync(text: string) {
      this.text = text;
    }
  }
  const fakeDocument = {
    adoptedStyleSheets: [] as FakeSheet[],
    createElement: (tag: string) => {
      created.push(tag);
      return {};
    },
  };
  const before = { document: g.document, CSSStyleSheet: g.CSSStyleSheet };
  g.document = fakeDocument;
  g.CSSStyleSheet = FakeSheet;
  try {
    const { stylesheetSingleton } = await import("../src/lib/style-singleton");
    const sheet = stylesheetSingleton();
    sheet.add("body[data-scroll-locked]{overflow:hidden!important}");
    sheet.add("ignored while the first holds");
    assert.equal(fakeDocument.adoptedStyleSheets.length, 1);
    assert.equal(
      fakeDocument.adoptedStyleSheets[0].text,
      "body[data-scroll-locked]{overflow:hidden!important}",
    );
    sheet.remove();
    assert.equal(fakeDocument.adoptedStyleSheets.length, 1);
    sheet.remove();
    assert.equal(fakeDocument.adoptedStyleSheets.length, 0);
    assert.deepEqual(created, []);
  } finally {
    g.document = before.document;
    g.CSSStyleSheet = before.CSSStyleSheet;
    if (before.document === undefined) Reflect.deleteProperty(g, "document");
    if (before.CSSStyleSheet === undefined)
      Reflect.deleteProperty(g, "CSSStyleSheet");
  }
});

test("the pairing screen fills in the code it was given, suggests a name, and says when the device is not paired any more", async () => {
  const { PairScreen } = await import("../src/phone/PairScreen");
  const render = (language: "en" | "tr", gone: boolean, initialCode?: string) =>
    renderToStaticMarkup(
      createElement(
        I18nContext.Provider,
        { value: i18nValue(language) },
        createElement(PairScreen, {
          initialCode,
          gone,
          pair: () => Promise.reject(new Error("not in this test")),
          onPaired: () => {},
        }),
      ),
    );
  const html = render("en", false, "3f2a9c1d0b7e4a5c6d8e");
  assert.match(html, /<h1[^>]*>Pair this device<\/h1>/);
  assert.match(
    html,
    /data-slot="phone-pair-code"[^>]*value="3f2a9c1d0b7e4a5c6d8e"/,
  );
  assert.match(
    html,
    /autoComplete="one-time-code"|autocomplete="one-time-code"/,
  );
  // Outside a phone's browser the suggestion is the catalog's.
  assert.match(html, /data-slot="phone-pair-name"[^>]*value="Phone"/);
  assert.match(html, /maxLength="60"|maxlength="60"/);
  assert.doesNotMatch(html, /data-slot="phone-gone"/);
  assert.match(html, /<button[^>]*type="submit"[^>]*>Pair<\/button>/);

  const empty = render("tr", true);
  assert.match(empty, /data-slot="phone-pair-code"[^>]*value=""/);
  assert.match(empty, /data-slot="phone-pair-name"[^>]*value="Telefon"/);
  assert.match(
    empty,
    /data-slot="phone-gone"[^>]*>Bu cihaz artık eşleştirilmiş değil\.</,
  );
  // Nothing to pair with yet: the button waits for a code.
  assert.match(empty, /<button[^>]*disabled=""[^>]*>Eşleştir<\/button>/);
});

test("on the desktop a project open to phones carries a phone mark that says so to screen readers; a phone shows no mark and no project menu", async () => {
  const { ProjectSections } =
    await import("../src/sessions/view/ProjectSections");
  const project = (id: string, phone: boolean) => ({
    id,
    path: `/tmp/${id}`,
    name: id,
    phone,
    createdAt: 0,
  });
  const view = {
    closed: new Set<string>(),
    setClosed: () => {},
    unfolded: new Set<string>(),
    setUnfolded: () => {},
    filter: {},
    setFilter: () => {},
  };
  const render = (desktop: boolean) =>
    renderToStaticMarkup(
      createElement(
        I18nContext.Provider,
        { value: i18nValue("en") },
        createElement(ProjectSections, {
          arranged: arrangeList({
            projects: [project("open", true), project("closed", false)],
            threads: [],
            query: "",
            untitled: "Untitled",
            openThreadId: undefined,
            ...view,
          }),
          view,
          narrowed: false,
          roomy: false,
          registerRow: () => {},
          onWalk: () => {},
          focusRow: () => {},
          canContinue: false,
          canRemove: desktop,
          showPhoneMark: desktop,
          t: tFor("en"),
          renderThreadRow: () => null,
          startNewSession: () => {},
          onContinue: () => {},
          onRemoveProject: () => {},
        }),
      ),
    );
  const desktop = render(true);
  const marks = desktop.match(/data-slot="project-phone-mark"/g) ?? [];
  assert.equal(marks.length, 1);
  assert.match(
    desktop,
    /data-project-id="open"[\s\S]*data-slot="project-phone-mark" title="Open to phones"[\s\S]*<span class="sr-only">Open to phones<\/span>[\s\S]*data-project-id="closed"/,
  );
  assert.match(desktop, /aria-label="open actions"/);
  const phone = render(false);
  assert.doesNotMatch(phone, /project-phone-mark/);
  assert.doesNotMatch(phone, /aria-label="[^"]* actions"/);
});
