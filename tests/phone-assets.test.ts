import assert from "node:assert/strict";
import {
  existsSync,
  mkdtempSync,
  readFileSync,
  readdirSync,
  rmSync,
} from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { build, type Rollup } from "vite";
import {
  PHONE_LIST,
  linkManifestIcons,
  phoneAssetsPlugin,
  phoneFileList,
  servable,
  type PhoneList,
} from "../scripts/phone-assets";

const fixture = fileURLToPath(
  new URL("./fixtures/phone-page/", import.meta.url),
);

/** Builds the fixture (a stand-in phone entry and a desktop entry) into a fresh folder. */
async function buildFixture(inputs: string[]): Promise<string> {
  const outDir = mkdtempSync(path.join(tmpdir(), "relay-phone-assets-"));
  await build({
    root: fixture,
    configFile: false,
    logLevel: "silent",
    base: "./",
    plugins: [phoneAssetsPlugin({ entry: "phone.html" })],
    build: {
      outDir,
      emptyOutDir: true,
      // Source maps are made, and small files are not inlined, so both are in the build.
      sourcemap: true,
      assetsInlineLimit: 0,
      rollupOptions: {
        input: Object.fromEntries(
          inputs.map((name) => [name, path.join(fixture, `${name}.html`)]),
        ),
      },
    },
  });
  return outDir;
}

const filesIn = (dir: string) =>
  readdirSync(path.join(dir, "assets")).map((name) => `assets/${name}`);

test("the list names the phone entry's files and nothing else of the build", async () => {
  const outDir = await buildFixture(["phone", "desktop"]);
  try {
    const list = JSON.parse(
      readFileSync(path.join(outDir, PHONE_LIST), "utf8"),
    ) as PhoneList;
    assert.equal(list.version, 1);
    assert.equal(list.entry, "phone.html");
    assert.deepEqual(Object.keys(list).sort(), ["entry", "files", "version"]);
    const listed = list.files.map((file) => file.path);
    for (const file of list.files) {
      assert.deepEqual(Object.keys(file).sort(), ["hashed", "path"]);
      assert.ok(existsSync(path.join(outDir, file.path)), file.path);
      assert.ok(servable(file.path), file.path);
      // Vite names every file it makes with a content hash.
      assert.equal(file.hashed, true, file.path);
    }
    const kinds = (pattern: RegExp) =>
      listed.filter((name) => pattern.test(name)).length;
    // The entry's script, the shared module and the lazy one; its style, font and icon.
    assert.equal(kinds(/^assets\/phone-[^/]+\.js$/), 1, listed.join(", "));
    assert.equal(kinds(/^assets\/lazy-[^/]+\.js$/), 1, listed.join(", "));
    assert.equal(kinds(/^assets\/shared-[^/]+\.js$/), 1, listed.join(", "));
    assert.equal(kinds(/\.css$/), 1, listed.join(", "));
    assert.equal(kinds(/^assets\/font-[^/]+\.woff2$/), 1, listed.join(", "));
    assert.equal(kinds(/^assets\/icon-[^/]+\.png$/), 1, listed.join(", "));
    assert.equal(listed.length, 6, listed.join(", "));
    // The desktop's files, the source maps and the pages are in the build but not on the list.
    const built = filesIn(outDir);
    for (const absent of built.filter((name) => !listed.includes(name))) {
      assert.match(absent, /desktop|\.map$/, absent);
    }
    assert.ok(built.some((name) => name.endsWith(".map")));
    assert.ok(built.some((name) => /desktop-[^/]+\.js$/.test(name)));
    assert.ok(built.some((name) => /desktop-[^/]+\.png$/.test(name)));
    assert.ok(!listed.some((name) => /desktop|\.map$|\.html$/.test(name)));
    // Every file the phone's page names is on the list.
    const page = readFileSync(path.join(outDir, "phone.html"), "utf8");
    for (const [, reference] of page.matchAll(/(?:src|href)="\.\/([^"]+)"/g))
      assert.ok(listed.includes(reference), reference);
  } finally {
    rmSync(outDir, { recursive: true, force: true });
  }
});

test("a build without the phone entry writes no list", async () => {
  const outDir = await buildFixture(["desktop"]);
  try {
    assert.ok(existsSync(path.join(outDir, "desktop.html")));
    assert.ok(!existsSync(path.join(outDir, PHONE_LIST)));
  } finally {
    rmSync(outDir, { recursive: true, force: true });
  }
});

/** A bundle with only the entry page, whose HTML is `html`, and `others`. */
function bundleOf(
  html: string,
  others: Record<string, string> = {},
): Rollup.OutputBundle {
  const asset = (fileName: string, source: string) =>
    ({ type: "asset", fileName, source }) as unknown as Rollup.OutputAsset;
  const bundle: Rollup.OutputBundle = {
    "phone.html": asset("phone.html", html),
  };
  for (const [name, source] of Object.entries(others))
    bundle[name] = asset(name, source);
  return bundle;
}

test("a page that loads anything but its own files fails the build", () => {
  const list = (html: string, others?: Record<string, string>) =>
    phoneFileList(bundleOf(html, others), "phone.html", () => true);
  // Its own files are listed, also when a style names a font.
  assert.deepEqual(
    list(
      `<link rel="stylesheet" href="./assets/a-1.css"><img src="data:image/png;base64,AA">`,
      {
        "assets/a-1.css": `@font-face{src:url(./f-2.woff2)}`,
        "assets/f-2.woff2": "font",
      },
    ).files.map((file) => file.path),
    ["assets/a-1.css", "assets/f-2.woff2"],
  );
  // Another site, a file the build did not make (a public file), one outside assets/.
  assert.throws(
    () => list(`<script src="https://cdn.example/x.js"></script>`),
    /only its own files/,
  );
  assert.throws(
    () => list(`<script src="//cdn.example/x.js"></script>`),
    /only its own files/,
  );
  assert.throws(
    () => list(`<link rel="icon" href="/favicon.ico">`),
    /did not make/,
  );
  assert.throws(
    () => list(`<script src="./app.js"></script>`, { "app.js": "x" }),
    /does not answer/,
  );
  assert.throws(
    () =>
      list(`<script src="./assets/sub/app.js"></script>`, {
        "assets/sub/app.js": "x",
      }),
    /does not answer/,
  );
  assert.throws(
    () => list(`<a href="./assets/x.js.map"></a>`, { "assets/x.js.map": "{}" }),
    /does not answer/,
  );
  assert.throws(
    () => phoneFileList(bundleOf(""), "remote.html", () => true),
    /no remote\.html/,
  );
});

test("only plain names in assets/ are files the server answers", () => {
  for (const file of [
    "assets/a-AbCd1234.js",
    "assets/x.woff2",
    "assets/pt-BR-CdHxD95e.js",
  ])
    assert.ok(servable(file), file);
  for (const file of [
    "a.js",
    "assets/",
    "assets/.env",
    "assets/a/b.js",
    "assets/a..b.js",
    "assets/a.js.map",
    "assets/page.html",
    "assets/a b.js",
    "assets/a%2Fb.js",
  ])
    assert.ok(!servable(file), file);
});

test("vite lists the phone's files when the app's build has its entry", () => {
  const config = readFileSync(
    new URL("../vite.config.ts", import.meta.url),
    "utf8",
  );
  assert.match(config, /phoneAssetsPlugin\(\{ entry: "phone\.html" \}\)/);
});

/** A bundle as Vite leaves it for the phone's entry: the page, its script, its icons, its manifest. */
function manifestBundle(manifest: object, pageLinks: string) {
  const asset = (
    fileName: string,
    source: string,
    originalFileNames: string[] = [],
  ) =>
    ({
      type: "asset",
      fileName,
      source,
      originalFileNames,
      names: [],
      originalFileName: originalFileNames[0] ?? null,
      name: undefined,
      needsCodeReference: false,
    }) as unknown as Rollup.OutputAsset;
  const importedAssets = new Set([
    "assets/app-256-Aa.png",
    "assets/manifest-Old.webmanifest",
  ]);
  return {
    importedAssets,
    bundle: {
      "phone.html": asset(
        "phone.html",
        `<head>${pageLinks}<link rel="manifest" href="./assets/manifest-Old.webmanifest" /></head>`,
      ),
      "assets/phone-Js.js": {
        type: "chunk",
        fileName: "assets/phone-Js.js",
        imports: [],
        dynamicImports: [],
        viteMetadata: { importedCss: new Set(), importedAssets },
      } as unknown as Rollup.OutputChunk,
      "assets/app-256-Aa.png": asset("assets/app-256-Aa.png", "png", [
        "assets/icons/app-256.png",
      ]),
      "assets/app-512-Bb.png": asset("assets/app-512-Bb.png", "png", [
        "assets/icons/app-512.png",
      ]),
      "assets/manifest-Old.webmanifest": asset(
        "assets/manifest-Old.webmanifest",
        JSON.stringify(manifest),
        ["src/phone/manifest.webmanifest"],
      ),
    } as Rollup.OutputBundle,
  };
}

test("the manifest's icons point at the built icons the page links, under a name of its new content", () => {
  const manifest = {
    name: "Relay",
    icons: [{ src: "../../assets/icons/app-256.png", sizes: "256x256" }],
  };
  const { bundle, importedAssets } = manifestBundle(
    manifest,
    '<link rel="apple-touch-icon" href="./assets/app-256-Aa.png" />',
  );
  const emitted: string[] = [];
  linkManifestIcons(bundle, "phone.html", (source) => {
    emitted.push(source);
    const fileName = "assets/manifest-New.webmanifest";
    bundle[fileName] = {
      type: "asset",
      fileName,
      source,
      originalFileNames: [],
    } as unknown as Rollup.OutputAsset;
    return fileName;
  });
  assert.equal(emitted.length, 1);
  assert.deepEqual(JSON.parse(emitted[0]), {
    name: "Relay",
    icons: [{ src: "app-256-Aa.png", sizes: "256x256" }],
  });
  assert.equal(bundle["assets/manifest-Old.webmanifest"], undefined);
  const page = String((bundle["phone.html"] as Rollup.OutputAsset).source);
  assert.match(page, /href="\.\/assets\/manifest-New\.webmanifest"/);
  assert.doesNotMatch(page, /manifest-Old/);
  assert.deepEqual([...importedAssets].sort(), [
    "assets/app-256-Aa.png",
    "assets/manifest-New.webmanifest",
  ]);
  // The list then names the new manifest and the linked icon, and not the old manifest.
  const list = phoneFileList(bundle, "phone.html", () => true);
  assert.deepEqual(
    list.files.map((file) => file.path),
    ["assets/app-256-Aa.png", "assets/manifest-New.webmanifest"],
  );
});

test("a manifest icon the page does not link fails the build: the list follows the page's links only", () => {
  const { bundle } = manifestBundle(
    { icons: [{ src: "../../assets/icons/app-512.png" }] },
    '<link rel="apple-touch-icon" href="./assets/app-256-Aa.png" />',
  );
  assert.throws(
    () => linkManifestIcons(bundle, "phone.html", () => "unused"),
    /does not link: link it from the page too/,
  );
  // A page with no manifest is left as it is.
  const plain = {
    "phone.html": {
      type: "asset",
      fileName: "phone.html",
      source: "<head></head>",
      originalFileNames: [],
    },
  } as unknown as Rollup.OutputBundle;
  linkManifestIcons(plain, "phone.html", () => assert.fail("nothing to emit"));
  assert.equal(
    (plain["phone.html"] as Rollup.OutputAsset).source,
    "<head></head>",
  );
});
