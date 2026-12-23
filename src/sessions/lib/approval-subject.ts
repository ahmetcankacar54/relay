// What an approval asks for, in a few words: the title of its card and its line in the stream.
// The line only recalls it and allows nothing, so it may be short; where the approval is decided
// everything the agent sent is on screen (ApprovalParts).

import type { Item } from "../../../shared/sessions";
import { approvalFields } from "./approval-fields";
import { formatDisplayPath } from "./paths";

type Approval = Extract<Item, { type: "approval" }>;

/** `files`: it changes the files its diffs name. `command`: it runs a command. `other`: only the
 * tool's own name says what it does. */
export type ApprovalKind = "files" | "command" | "other";

/** What Claude Code and Codex call the tool that runs a command ("Shell (human command)" too). */
const COMMAND_TOOL = /^(?:bash|shell)(?: \([^()]*\))?$/i;

export function approvalKind(
  item: Pick<Approval, "tool" | "diffs">,
): ApprovalKind {
  if (item.diffs.length > 0) return "files";
  return COMMAND_TOOL.test(item.tool) ? "command" : "other";
}

/** A line shows no more of a text than this, whatever an agent sent, and its tooltip no more than
 * `TITLE_CHARS`. */
const SUBJECT_CHARS = 300;
const TITLE_CHARS = 2_000;

export interface ApprovalSubject {
  /** The tool's name, where the text beside it does not say what is done. */
  tool?: string;
  text: string;
  /** For the tooltip, where `text` is not all of it. */
  title?: string;
}

/**
 * The files an approval changes (written the short way, each once), the first line of its command,
 * or the tool's name with the first thing it was given.
 */
export function approvalSubject(
  item: Pick<Approval, "tool" | "detail" | "diffs">,
  projectPath?: string,
  homeDir?: string,
): ApprovalSubject {
  const kind = approvalKind(item);
  if (kind === "files") {
    const paths = [...new Set(item.diffs.map((diff) => diff.path))];
    const text = paths
      .map((path) => formatDisplayPath(path, projectPath, homeDir).display)
      .join(", ");
    return cut(text, paths.join("\n"));
  }
  const said = cut(firstWords(item.detail), item.detail.trim());
  if (!said.text) return { text: item.tool };
  return kind === "command" ? said : { tool: item.tool, ...said };
}

/** The first line that says something: a short field's value, or the start of the text. */
function firstWords(detail: string): string {
  const field = approvalFields(detail)?.fields[0];
  if (field) return field.value;
  const line = detail
    .split("\n")
    .map((part) => part.trim())
    .find((part) => part.length > 0);
  if (line === undefined) return "";
  // An opening bracket or a heading ("permissions:") says nothing without what follows it.
  return /^[[{]$|:$/.test(line)
    ? detail
        .slice(0, 2 * SUBJECT_CHARS)
        .replace(/\s+/g, " ")
        .trim()
    : line;
}

function cut(text: string, whole: string): ApprovalSubject {
  const shown = firstChars(text, SUBJECT_CHARS);
  return shown === whole
    ? { text: shown }
    : { text: shown, title: firstChars(whole, TITLE_CHARS) };
}

function firstChars(text: string, count: number): string {
  // A character is one or two code units: enough of them to know whether there are more.
  const chars = [...text.slice(0, 2 * count + 2)];
  return chars.length > count ? `${chars.slice(0, count).join("")}…` : text;
}
