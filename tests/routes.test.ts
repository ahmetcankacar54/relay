import test from "node:test";
import assert from "node:assert/strict";
import { NAV_PAGES, PAGES, SETTINGS_TABS, parseRoute, routeHash, settingsTab, shortcutPage } from "../src/app/routes";

test("hashes map to the sidebar's pages; former Settings tabs open their pages, unknown ones the overview", () => {
  // Another window may still name every page id.
  assert.deepEqual(PAGES, ["genel", "oturumlar", "hesaplar", "proxy", "kullanim", "tokenlar", "rozetler", "planlama", "gecis", "ayarlar"]);
  assert.deepEqual(NAV_PAGES, ["genel", "oturumlar", "hesaplar", "gecis", "planlama", "kullanim", "tokenlar", "rozetler", "proxy", "ayarlar"]);
  for (const page of NAV_PAGES) assert.equal(parseRoute(routeHash(page)), page);
  assert.equal(parseRoute("#/oturumlar"), "oturumlar");
  assert.equal(parseRoute(""), "genel");
  assert.equal(parseRoute("#/yok"), "genel");
  assert.equal(parseRoute("#/planlama?x=1"), "planlama");
  assert.equal(parseRoute("#/gecis"), "gecis");
  // Links from older builds and notices to the former Settings tabs land on the pages.
  for (const tab of ["gecis", "otomasyon", "tasinanlar"])
    assert.equal(parseRoute(`#/ayarlar/${tab}`), "gecis", tab);
  assert.equal(parseRoute("#/ayarlar/planlama"), "planlama");
  assert.equal(parseRoute("#/ayarlar/gelismis"), "ayarlar");
});

test("the gateway is a top-level page; the old Settings link and tab hash land on it", () => {
  assert.ok((PAGES as readonly string[]).includes("proxy"));
  assert.ok((NAV_PAGES as readonly string[]).includes("proxy"));
  assert.equal(parseRoute("#/proxy"), "proxy");
  assert.equal(parseRoute("#/ayarlar/proxy"), "proxy");
  assert.equal(parseRoute("#/ayarlar/proxy?x=1"), "proxy");
  assert.equal(parseRoute(routeHash("proxy")), "proxy");
  // Settings itself still opens Settings, and an unknown tab still opens its first tab.
  assert.equal(parseRoute("#/ayarlar/gelismis"), "ayarlar");
  assert.equal(settingsTab("#/ayarlar/proxy"), "genel");
});

test("Settings' tab comes from the hash, a former tab's new tab, or the first", () => {
  assert.deepEqual(SETTINGS_TABS, ["genel", "oturumlar", "telefon", "bildirimler", "kisayollar", "araclar", "gelismis"]);
  // Each has an address of its own, inside Settings: a tab named as a page is no page.
  for (const tab of SETTINGS_TABS) {
    assert.equal(settingsTab(routeHash(`ayarlar/${tab}`)), tab);
    assert.equal(parseRoute(routeHash(`ayarlar/${tab}`)), "ayarlar", tab);
  }
  // The address everything but Advanced had while it was one tab.
  assert.equal(settingsTab("#/ayarlar/genel"), "genel");
  assert.equal(settingsTab("#/ayarlar/gelismis"), "gelismis");
  assert.equal(settingsTab("#/ayarlar"), "genel");
  assert.equal(settingsTab("#/ayarlar/yok"), "genel");
  assert.equal(settingsTab("#/ayarlar/gorunum"), "genel");
  assert.equal(routeHash("ayarlar/gelismis"), "#/ayarlar/gelismis");
});

test("command-number shortcuts open pages in sidebar order and command-comma opens settings", () => {
  const key = (k: string, metaKey = true) => ({ key: k, metaKey, ctrlKey: false });
  assert.equal(shortcutPage(key("1")), "genel");
  assert.equal(shortcutPage(key("2")), "oturumlar");
  assert.equal(shortcutPage(key("3")), "hesaplar");
  // Switching and Planning sit under Accounts; the gateway's page comes after the usage pages.
  assert.equal(shortcutPage(key("4")), "gecis");
  assert.equal(shortcutPage(key("8")), "rozetler");
  assert.equal(shortcutPage(key("9")), "proxy");
  assert.equal(shortcutPage(key(",")), "ayarlar");
  assert.equal(shortcutPage(key("0")), undefined);
  assert.equal(shortcutPage(key("1", false)), undefined);
  assert.equal(shortcutPage({ key: "2", metaKey: false, ctrlKey: true }), "oturumlar");
  assert.equal(shortcutPage({ key: "3", metaKey: false, ctrlKey: true }), "hesaplar");
});

test("the add intent can name a provider; anything else is ignored", async () => {
  const { addAccountHash, parseIntent } = await import("../src/app/routes");
  assert.equal(addAccountHash(), "#/hesaplar?ekle");
  assert.equal(addAccountHash("codex"), "#/hesaplar?ekle=codex");
  assert.deepEqual(parseIntent("ekle=codex"), ["ekle", "codex"]);
  assert.deepEqual(parseIntent("ekle"), ["ekle", undefined]);
  assert.deepEqual(parseIntent("ekle=gemini"), ["ekle", undefined]);
  assert.equal(parseRoute(addAccountHash("antigravity")), "hesaplar");
});

test("a thread's address is the Sessions page's with the thread id after it; anything else opens no thread", async () => {
  const { sessionsThread, sessionsThreadHash } = await import("../src/app/routes");
  const id = "0f1e2d3c4b5a69788796a5b4c3d2e1f0";
  assert.equal(sessionsThreadHash(id), `#/oturumlar/${id}`);
  assert.equal(parseRoute(sessionsThreadHash(id)), "oturumlar");
  assert.equal(sessionsThread(sessionsThreadHash(id)), id);
  assert.equal(sessionsThread(`#/oturumlar/${id}?x=1`), id);
  assert.equal(sessionsThread("#/oturumlar"), undefined);
  assert.equal(sessionsThread("#/oturumlar/"), undefined);
  // Only the engine's 32 lowercase hexadecimal characters.
  assert.equal(sessionsThread("#/oturumlar/demo-thread-idle"), undefined);
  assert.equal(sessionsThread(`#/oturumlar/${id}0`), undefined);
  assert.equal(sessionsThread(`#/oturumlar/${id.toUpperCase()}`), undefined);
  assert.equal(sessionsThread("#/oturumlar/<script>"), undefined);
  // Another page with an id after it is not a thread's address.
  assert.equal(sessionsThread(`#/hesaplar/${id}`), undefined);
  assert.equal(sessionsThread(`#/ayarlar/${id}`), undefined);
});

test("an address can ask the Sessions page for a thread, a new session or a search, and anything else asks for nothing", async () => {
  const { newSessionHash, sessionsAsk, sessionsOpenHash, sessionsSearchHash, sessionsThreadHash } = await import("../src/app/routes");
  const id = "0f1e2d3c4b5a69788796a5b4c3d2e1f0";
  assert.deepEqual(sessionsAsk(sessionsThreadHash(id)), { id });
  assert.deepEqual(sessionsAsk(sessionsOpenHash("demo-thread-idle")), { id: "demo-thread-idle" });
  assert.deepEqual(sessionsAsk(newSessionHash()), { start: true });
  // Words come back as they were typed, whatever an address makes of them.
  for (const words of ["checkout", "a=b&c?d#e/f", "çalışma kopyası 100%", "“ön bellek”"])
    assert.deepEqual(sessionsAsk(sessionsSearchHash(words)), { search: words }, words);
  for (const hash of [newSessionHash(), sessionsSearchHash("a?b"), sessionsOpenHash(id)])
    assert.equal(parseRoute(hash), "oturumlar", hash);
  for (const hash of ["", "#/oturumlar", "#/oturumlar?", "#/oturumlar?ara", "#/oturumlar?ara=", "#/oturumlar?ac=", "#/oturumlar?ara=%E0%A4%A", "#/oturumlar?x=1", "#/hesaplar?yeni", "#/hesaplar?ekle"])
    assert.equal(sessionsAsk(hash), undefined, hash);
});
