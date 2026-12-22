import { foldForSearch } from "./search-fold";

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
