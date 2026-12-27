import { foldForSearch } from "./search-fold";

/** What stands around words in Markdown and is not words itself, outside code. */
const MARKS: readonly (readonly [RegExp, string])[] = [
  // Images and links: their words.
  [/!?\[([^\]]*)\]\([^)\s]*(?:\s+"[^"]*")?\)/g, "$1"],
  // At a line's start: headings, quotes, list marks and their check boxes; a line that is a rule or
  // the one under a table's head.
  [/^[ \t]*(?:>[ \t]?)+/gm, ""],
  [/^[ \t]*(?:[-*_][ \t]*){3,}$/gm, ""],
  [/^[ \t]*\|?[ \t]*:?-+:?[ \t]*(?:\|[ \t]*:?-+:?[ \t]*)*\|?[ \t]*$/gm, ""],
  [/^[ \t]*#{1,6}[ \t]+/gm, ""],
  [/^[ \t]*(?:[-*+]|\d{1,9}[.)])[ \t]+(?:\[[ xX]\][ \t]+)?/gm, ""],
  // Bold, italic and struck words; never the stars and lines inside a name (`src/**`, `a_b_c`).
  // (No lookbehind: a phone's older browser would not read this file at all.)
  [/(\*\*|~~)(\S|\S.*?\S)\1/g, "$2"],
  [/(^|[^\p{L}\p{N}_])(__?)(\S|\S.*?\S)\2(?![\p{L}\p{N}_])/gu, "$1$3"],
  [
    /(^|[^\p{L}\p{N}*/])\*([^\s*]|[^\s*][^*\n]*?[^\s*])\*(?![\p{L}\p{N}*/])/gu,
    "$1$2",
  ],
];

/** At most this many characters of a text are read for its first words. */
const PLAIN_READ = 2_000;
/** Holds the place of a piece of code: a character no text has a use for. */
const CODE_AT = "\uE000";

/**
 * The first words of a Markdown text on one line, for a place that shows only a line or two of it:
 * without the marks, the words of code as they are. (The whole text is drawn by lib/markdown.tsx.)
 */
export function plainWords(markdown: string): string {
  const code: string[] = [];
  const words = MARKS.reduce(
    (text, [mark, by]) => text.replace(mark, by),
    markdown
      .slice(0, PLAIN_READ)
      .replace(/^[ \t]*(?:```|~~~).*$/gm, "")
      // Taken out while the marks go, so what looks like one in code stays.
      .replace(/`([^`\n]+)`/g, (_, inside: string) => {
        code.push(inside);
        return CODE_AT;
      }),
  );
  return words
    .replace(/^[ \t]*\|.*$/gm, (row) => row.replace(/\|/g, " "))
    .replaceAll(CODE_AT, () => code.shift() ?? "")
    .replace(/\s+/g, " ")
    .trim();
}

/** A piece of a search snippet, and whether it is where the words were found. */
export interface SnippetPart {
  text: string;
  match: boolean;
}

/**
 * Splits a snippet where the searched words are, compared as the engine does (a plain
 * substring, both folded by `foldForSearch`). Counted in characters, so a match never cuts an emoji
 * in half. The parts are drawn as text nodes: a snippet is text an agent or a file wrote.
 */
export function snippetParts(snippet: string, words: string): SnippetPart[] {
  const chars = [...snippet];
  const lower = chars.map(foldForSearch);
  const needle = [...words.trim()].map(foldForSearch);
  if (needle.length === 0 || chars.length === 0) {
    return snippet ? [{ text: snippet, match: false }] : [];
  }
  const parts: SnippetPart[] = [];
  let plainFrom = 0;
  let i = 0;
  while (i + needle.length <= lower.length) {
    let hit = true;
    for (let k = 0; k < needle.length; k += 1) {
      if (lower[i + k] !== needle[k]) {
        hit = false;
        break;
      }
    }
    if (!hit) {
      i += 1;
      continue;
    }
    if (i > plainFrom) {
      parts.push({ text: chars.slice(plainFrom, i).join(""), match: false });
    }
    parts.push({
      text: chars.slice(i, i + needle.length).join(""),
      match: true,
    });
    i += needle.length;
    plainFrom = i;
  }
  if (plainFrom < chars.length) {
    parts.push({ text: chars.slice(plainFrom).join(""), match: false });
  }
  return parts;
}

/**
 * The parts with at most `lead` characters kept before the first match (an ellipsis marks the cut),
 * so the match is on the first of the two lines a result row shows.
 */
export function leadTrimmed(
  parts: readonly SnippetPart[],
  lead: number,
): SnippetPart[] {
  const first = parts[0];
  if (!first || first.match || parts.length < 2) return [...parts];
  const chars = [...first.text];
  if (chars.length <= lead) return [...parts];
  const kept = chars
    .slice(chars.length - lead)
    .join("")
    .replace(/^\S*\s/, "");
  return [
    { text: `…${kept || chars.slice(-lead).join("")}`, match: false },
    ...parts.slice(1),
  ];
}
