/**
 * The account lists read back from their HTML as a person reads them: names, figures, words and steps.
 * Tests of the pages check these, so the markup and the classes that draw a line can change freely.
 */

/** Text as it is read: without tags, with the characters React escapes put back. */
export const readText = (html: string) =>
  html
    .replace(/<[^>]*>/g, "")
    .replaceAll("&#x27;", "'")
    .replaceAll("&quot;", '"')
    .replaceAll("&lt;", "<")
    .replaceAll("&gt;", ">")
    .replaceAll("&amp;", "&")
    .trim();

const attribute = (tag: string, name: string) => {
  const value = new RegExp(` ${name}="([^"]*)"`).exec(tag)?.[1];
  return value === undefined ? undefined : readText(value);
};

/** The element that carries `data-slot="name"`: its opening tag and what is inside it. */
export function slotOf(html: string, name: string, from = 0) {
  const at = html.indexOf(`data-slot="${name}"`, from);
  if (at < 0) return undefined;
  const start = html.lastIndexOf("<", at);
  const element = /^<([\w-]+)/.exec(html.slice(start))![1];
  const inner = html.indexOf(">", at) + 1;
  const tags = new RegExp(`<(/?)${element}\\b`, "g");
  tags.lastIndex = inner;
  let depth = 1;
  let end = html.length;
  for (let tag = tags.exec(html); tag; tag = tags.exec(html)) {
    depth += tag[1] ? -1 : 1;
    if (depth === 0) {
      end = tag.index;
      break;
    }
  }
  return { tag: html.slice(start, inner), html: html.slice(inner, end), at };
}

export interface DrawnStep {
  words: string;
  /** For assistive technology: the whole action and the account it is for. */
  label?: string;
  title?: string;
  /** The filled button: something asks for this step now. */
  strong: boolean;
  disabled: boolean;
}

function stepIn(html: string): DrawnStep | undefined {
  const button = /<button[^>]*>/.exec(html)?.[0];
  if (!button) return undefined;
  const from = html.indexOf(button);
  return {
    words: readText(html.slice(from, html.indexOf("</button>", from))),
    label: attribute(button, "aria-label"),
    title: attribute(button, "title"),
    strong: button.includes('data-variant="default"'),
    disabled: / disabled=""/.test(button),
  };
}

/** The colour of what a slot says, where it has one. */
const toneIn = (tag: string) =>
  /\btext-crit\b/.test(tag)
    ? "crit"
    : /\btext-warn-foreground\b/.test(tag)
      ? "warn"
      : undefined;

export interface DrawnLine {
  id?: string;
  name: string;
  /** Its one state ("Kullanımda"), or in the pool what needs saying. */
  state?: string;
  step?: DrawnStep;
  /** The step is only possible: it shows under the pointer or the focus. */
  waits: boolean;
  /** The limit that counts, as the figure and the bar's name say it. */
  figure: string;
  figureTone?: "warn" | "crit";
  meter?: string;
  /** An old reading, or an account out of play. */
  faded: boolean;
  words?: string;
  wordsTitle?: string;
  wordsTone?: "warn" | "crit";
  html: string;
}

/** Every account line of a list, in the order it is read. */
export function drawnLines(html: string): DrawnLine[] {
  const lines: DrawnLine[] = [];
  for (
    let row = slotOf(html, "list-row");
    row;
    row = slotOf(html, "list-row", row.at + 1)
  ) {
    const inner = row.html;
    const figure = slotOf(inner, "row-figure");
    const words = slotOf(inner, "row-words");
    const step = slotOf(inner, "row-step");
    const state = slotOf(inner, "row-state");
    const name =
      /<button[^>]*data-list-nav=""[^>]*>/.exec(inner)?.[0] ??
      /<span[^>]* title="[^"]*"[^>]*>/.exec(inner)?.[0] ??
      "";
    lines.push({
      id: attribute(row.tag, "data-account"),
      name: attribute(name, "title") ?? "",
      ...(state && readText(state.html) ? { state: readText(state.html) } : {}),
      ...(step ? { step: stepIn(step.html) } : {}),
      waits: !!step && step.tag.includes("data-waits"),
      figure: figure ? readText(figure.html) : "",
      ...(figure && toneIn(figure.tag)
        ? { figureTone: toneIn(figure.tag) }
        : {}),
      meter: attribute(
        /<[^>]*role="meter"[^>]*>/.exec(inner)?.[0] ?? "",
        "aria-label",
      ),
      faded: !!figure && /\bopacity-60\b/.test(figure.tag),
      ...(words && readText(words.html) ? { words: readText(words.html) } : {}),
      wordsTitle: words && attribute(words.tag, "title"),
      ...(words && toneIn(words.tag) ? { wordsTone: toneIn(words.tag) } : {}),
      html: inner,
    });
  }
  return lines;
}

/** The line of one account, by its name. */
export const lineOf = (html: string, name: string) => {
  const line = drawnLines(html).find((l) => l.name === name);
  if (!line) throw new Error(`No line for ${name}`);
  return line;
};

export interface DrawnGroup {
  provider?: string;
  name: string;
  /** Undefined where the name does not open and close its lines. */
  open?: boolean;
  names: string[];
}

/** Whose accounts a list shows, with the names under each owner. */
export function drawnGroups(html: string): DrawnGroup[] {
  const groups: DrawnGroup[] = [];
  for (
    let section = slotOf(html, "list-section");
    section;
    section = slotOf(html, "list-section", section.at + 1)
  ) {
    const owner = slotOf(section.html, "list-group")!;
    const expanded = attribute(owner.tag, "aria-expanded");
    groups.push({
      provider: attribute(owner.tag, "data-provider"),
      name: readText(owner.html),
      ...(expanded ? { open: expanded === "true" } : {}),
      names: drawnLines(section.html).map((l) => l.name),
    });
  }
  return groups;
}

/** The account in use on the Overview, by provider. */
export function drawnInUse(html: string, provider = "claude") {
  const column = columnOf(html, provider);
  const use = column && slotOf(column, "account-in-use");
  if (!use) return undefined;
  const inner = use.html;
  const figure = slotOf(inner, "hero-figure");
  const words = slotOf(inner, "hero-words");
  return {
    id: attribute(use.tag, "data-account"),
    name:
      attribute(
        /<button[^>]*data-list-nav=""[^>]*>/.exec(inner)?.[0] ?? "",
        "title",
      ) ?? "",
    figure: figure && readText(figure.html),
    figureTone: figure && toneIn(figure.tag),
    faded: !!figure && /\bopacity-60\b/.test(figure.tag),
    meter: attribute(
      /<[^>]*role="meter"[^>]*>/.exec(inner)?.[0] ?? "",
      "aria-label",
    ),
    /** In place of a figure: why there is none. */
    words: words && readText(words.html),
    wordsTitle: words && attribute(words.tag, "title"),
    wordsTone: words && toneIn(words.tag),
    /** The lines under the bar: the limit with its time, then the others, each as its parts. */
    lines: [
      ...inner.matchAll(
        /<p class="flex[^"]*justify-between[^"]*">([\s\S]*?)<\/p>/g,
      ),
    ].map((p) =>
      [...p[1].matchAll(/<span[^>]*>([^<]*)<\/span>/g)].map((s) =>
        readText(s[1]),
      ),
    ),
    step: stepIn(inner.slice(inner.indexOf("</button>") + 1)),
    html: inner,
  };
}

/** One provider's column of the Overview. */
export function columnOf(html: string, provider = "claude"): string {
  const start = html.indexOf(`<section data-provider="${provider}"`);
  return start < 0 ? "" : html.slice(start, html.indexOf("</section>", start));
}
