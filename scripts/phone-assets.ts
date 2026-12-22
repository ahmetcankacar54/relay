import path from "node:path";
import type { Plugin, Rollup } from "vite";

/**
 * The list of the phone page's files, written next to the built page. The engine's server
 * (crates/relay-agents/src/assets.rs, `LIST_FILE` and `ListedAssets`) answers the phone exactly
 * these files and nothing else of the build.
 */
export const PHONE_LIST = "phone-assets.json";
/** The list's format: `LIST_VERSION` in crates/relay-agents/src/assets.rs. */
export const PHONE_LIST_VERSION = 1;

export interface PhoneFile {
  /** `assets/<name>` in the built page's folder; the server answers it at `/assets/<name>`. */
  path: string;
  /** The name carries a content hash, so the file may be kept long. */
  hashed: boolean;
}

export interface PhoneList {
  version: typeof PHONE_LIST_VERSION;
  /** The phone's entry page in the built page's folder; the server answers it at `/` and `/pair`. */
  entry: string;
  files: PhoneFile[];
}

/** A file name the server answers: `plain_name` in crates/relay-agents/src/assets.rs. */
const PLAIN_NAME = /^(?!\.)(?!.*\.\.)[A-Za-z0-9._-]{1,160}$/;

/** Whether the server would answer `file` (`assets/<plain name>`, no source map, no page). */
export function servable(file: string): boolean {
  const name = file.startsWith("assets/") ? file.slice("assets/".length) : "";
  return (
    PLAIN_NAME.test(name) && !name.endsWith(".map") && !name.endsWith(".html")
  );
}

/** The `src` and `href` values of an HTML text; the `url(...)` values of a CSS text. */
function references(text: string, kind: "html" | "css"): string[] {
  const pattern =
    kind === "html"
      ? /\s(?:src|href)\s*=\s*(?:"([^"]*)"|'([^']*)')/gi
      : /url\(\s*(?:"([^"]*)"|'([^']*)'|([^)'"\s]*))\s*\)/gi;
  return [...text.matchAll(pattern)].map(
    (match) => match[1] ?? match[2] ?? match[3] ?? "",
  );
}

/**
 * The file in the build that `reference` (made in `from`) names, or `null` for a `data:` URL or a
 * fragment. A reference to anything outside the build (another site, or a file the build did not
 * make) is an error: the phone page may load only its own files.
 */
function resolve(reference: string, from: string): string | null {
  const plain = reference.trim();
  if (plain === "" || plain.startsWith("#") || /^data:/i.test(plain))
    return null;
  if (/^[a-z][a-z0-9+.-]*:/i.test(plain) || plain.startsWith("//"))
    throw new Error(
      `${from} loads ${plain}: the phone page may load only its own files.`,
    );
  const bare = plain.replace(/[?#].*$/, "");
  const joined = bare.startsWith("/")
    ? path.posix.normalize(bare.slice(1))
    : path.posix.join(path.posix.dirname(from), bare);
  return decodeURIComponent(joined);
}

/**
 * The phone's files in `bundle`: everything `entry` (an HTML file of the build) loads, and what
 * those files load in turn (static and lazy scripts, styles, and the fonts, images and other
 * files scripts and styles use). `hashed` says whether a file's name carries a content hash.
 * Every file must be one the server answers; anything else fails the build.
 */
export function phoneFileList(
  bundle: Rollup.OutputBundle,
  entry: string,
  hashed: (file: Rollup.OutputChunk | Rollup.OutputAsset) => boolean,
): PhoneList {
  const page = bundle[entry];
  if (!page || page.type !== "asset")
    throw new Error(`The build made no ${entry}.`);
  const listed = new Set<string>();
  const queue: string[] = [];
  const add = (file: string | null, from: string) => {
    if (file === null || file === entry || listed.has(file)) return;
    if (!(file in bundle))
      throw new Error(
        `${from} loads ${file}, which the build did not make: the phone page may load only its own files.`,
      );
    listed.add(file);
    queue.push(file);
  };
  for (const reference of references(String(page.source), "html"))
    add(resolve(reference, entry), entry);
  while (queue.length > 0) {
    const name = queue.shift()!;
    const file = bundle[name];
    if (file.type === "chunk") {
      for (const imported of [...file.imports, ...file.dynamicImports])
        add(imported, name);
      for (const css of file.viteMetadata?.importedCss ?? []) add(css, name);
      for (const asset of file.viteMetadata?.importedAssets ?? [])
        add(asset, name);
    } else if (name.endsWith(".css")) {
      for (const reference of references(String(file.source), "css"))
        add(resolve(reference, name), name);
    }
  }
  const files = [...listed].sort().map((name) => {
    if (!servable(name))
      throw new Error(
        `The phone page needs ${name}, which the server does not answer: only plain names in assets/.`,
      );
    return { path: name, hashed: hashed(bundle[name]) };
  });
  return { version: PHONE_LIST_VERSION, entry, files };
}

/** Whether the output's naming puts a content hash in `file`'s name. */
export function hashedBy(
  output: Pick<
    Rollup.NormalizedOutputOptions,
    "entryFileNames" | "chunkFileNames" | "assetFileNames"
  >,
): (file: Rollup.OutputChunk | Rollup.OutputAsset) => boolean {
  return (file) => {
    const pattern =
      file.type === "asset"
        ? output.assetFileNames
        : file.isEntry
          ? output.entryFileNames
          : output.chunkFileNames;
    return typeof pattern === "string" && pattern.includes("[hash]");
  };
}

/** The HTML files a build's `input` names, relative to `root`. */
function inputFiles(input: Rollup.InputOption | undefined, root: string) {
  const files =
    typeof input === "string"
      ? [input]
      : Array.isArray(input)
        ? input
        : Object.values(input ?? {});
  return files.map((file) =>
    path.relative(root, path.resolve(root, file)).split(path.sep).join("/"),
  );
}

/** An asset's text, whether the bundle holds it as a string or as bytes. */
function assetText(file: Rollup.OutputAsset): string {
  return typeof file.source === "string"
    ? file.source
    : new TextDecoder().decode(file.source);
}

/** The `href` of the page's `<link rel="manifest">`, if it has one. */
function manifestHref(html: string): string | undefined {
  for (const [tag] of html.matchAll(/<link\b[^>]*>/gi)) {
    const rel = /\srel\s*=\s*(?:"([^"]*)"|'([^']*)')/i.exec(tag);
    const words = (rel?.[1] ?? rel?.[2] ?? "").toLowerCase().split(/\s+/);
    if (!words.includes("manifest")) continue;
    const href = /\shref\s*=\s*(?:"([^"]*)"|'([^']*)')/i.exec(tag);
    return href?.[1] ?? href?.[2];
  }
  return undefined;
}

interface ManifestIcon {
  src?: unknown;
}

/**
 * Points the icons of the web manifest `entry` links at the files the build made of them. The
 * manifest is written with its icons' source paths (relative to the manifest's own source file),
 * which is what the dev server answers; the build copies it as it is, so its icons would name
 * files that are not there. Each icon must be a file of the build that the page itself links
 * (an icon or apple-touch-icon): the list follows the page's links, never the manifest's. The
 * rewritten manifest is emitted again under a name with the hash of its new content, and the
 * page names that one. Does nothing when the page links no manifest.
 */
export function linkManifestIcons(
  bundle: Rollup.OutputBundle,
  entry: string,
  emit: (source: string) => string,
): void {
  const page = bundle[entry];
  if (!page || page.type !== "asset") return;
  const html = assetText(page);
  const href = manifestHref(html);
  if (href === undefined) return;
  const built = resolve(href, entry);
  const manifest = built === null ? undefined : bundle[built];
  if (!built || !manifest || manifest.type !== "asset")
    throw new Error(
      `${entry} links the web manifest ${href}, which the build did not make.`,
    );
  const source = manifest.originalFileNames[0];
  if (!source)
    throw new Error(`The build does not say where ${built} came from.`);
  const parsed = JSON.parse(assetText(manifest)) as { icons?: ManifestIcon[] };
  const bySource = new Map<string, string>();
  for (const file of Object.values(bundle)) {
    if (file.type !== "asset") continue;
    for (const original of file.originalFileNames)
      bySource.set(original, file.fileName);
  }
  const linked = new Set(
    references(html, "html").map((reference) => resolve(reference, entry)),
  );
  for (const icon of parsed.icons ?? []) {
    if (typeof icon.src !== "string")
      throw new Error(`An icon of ${source} has no src.`);
    const from = path.posix.normalize(
      path.posix.join(path.posix.dirname(source), icon.src),
    );
    const file = bySource.get(from);
    if (!file || !linked.has(file))
      throw new Error(
        `${source} names the icon ${icon.src}, which ${entry} does not link: link it from the page too.`,
      );
    icon.src = path.posix.relative(path.posix.dirname(built), file);
  }
  const renamed = emit(`${JSON.stringify(parsed, null, 2)}\n`);
  if (renamed === built) return;
  delete bundle[built];
  page.source = html.split(built).join(renamed);
  // Vite counts the page's own files as assets its entry script uses: they now use the new one.
  for (const file of Object.values(bundle)) {
    const used =
      file.type === "chunk" ? file.viteMetadata?.importedAssets : undefined;
    if (used?.delete(built)) used.add(renamed);
  }
}

/**
 * Writes {@link PHONE_LIST} when the build includes the phone's entry page `entry` (relative to
 * the project's root); a build without it writes no list, and the server then answers no page.
 * Before the list is made, the icons of the page's web manifest are pointed at the built files
 * ({@link linkManifestIcons}).
 */
export function phoneAssetsPlugin(options: { entry: string }): Plugin {
  let root = process.cwd();
  let building = false;
  return {
    name: "relay-phone-assets",
    apply: "build",
    enforce: "post",
    configResolved(config) {
      root = config.root;
    },
    buildStart(input) {
      building = inputFiles(input.input, root).includes(options.entry);
    },
    generateBundle: {
      order: "post",
      handler(output, bundle) {
        if (!building) return;
        linkManifestIcons(bundle, options.entry, (source) =>
          this.getFileName(
            this.emitFile({
              type: "asset",
              name: "manifest.webmanifest",
              source,
            }),
          ),
        );
        const list = phoneFileList(bundle, options.entry, hashedBy(output));
        this.emitFile({
          type: "asset",
          fileName: PHONE_LIST,
          source: `${JSON.stringify(list, null, 2)}\n`,
        });
      },
    },
  };
}
