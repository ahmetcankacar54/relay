// An approval's text as labelled lines (`Path: …`), as Codex's fields already read, when the
// input an agent sent is one flat object of short text values (an Antigravity edit's
// `{ "Path": "…" }`). What is shown is what is allowed: the lines say exactly what the text says,
// every field and every character, or the text is drawn as it came.

/**
 * The sentence the engine writes before the input of a whole file that may replace one that is
 * there (`REPLACES_FILE` in `crates/relay-agents/src/providers/diff.rs`). With several files it
 * follows each path: `<path>: <sentence>`.
 */
export const REPLACES_FILE_SENTENCE =
  "Replaces the file that is there now; what it holds now is not shown.";

/** A value longer than this reads better as the indented text it came as. */
export const SHORT_VALUE_CHARS = 240;

/** A field's name: a word of letters, digits and underscores, as the agents name them. */
const FIELD_NAME = /^[A-Za-z_][A-Za-z0-9_]{0,63}$/;

/**
 * Characters a labelled line could not show as they are: control and format characters (line
 * breaks, tabs, bidirectional marks, zero-width characters) and line or paragraph separators.
 */
const HIDDEN = /[\p{Cc}\p{Cf}\p{Zl}\p{Zp}]/u;

export interface ApprovalField {
  name: string;
  value: string;
}

export interface ApprovalFields {
  /** Lines the engine wrote before the input (its sentence about a replaced file), as they are. */
  lead: string[];
  fields: ApprovalField[];
}

function isLeadLine(line: string): boolean {
  return (
    line === REPLACES_FILE_SENTENCE ||
    (line.endsWith(`: ${REPLACES_FILE_SENTENCE}`) &&
      line.length > REPLACES_FILE_SENTENCE.length + 2)
  );
}

function isShortText(value: unknown): value is string {
  return (
    typeof value === "string" &&
    value.length > 0 &&
    value.length <= SHORT_VALUE_CHARS &&
    value.trim() === value &&
    !HIDDEN.test(value)
  );
}

/**
 * The fields of an approval's text when it is one flat object of short text values, indented as
 * the engine writes it (two spaces), optionally after the engine's sentence about a replaced file.
 * Anything else (another shape, a value that is not short text, a name or an escape the lines
 * could not say exactly, a repeated name) answers undefined, and the text is drawn as it came.
 */
export function approvalFields(detail: string): ApprovalFields | undefined {
  const lines = detail.split("\n");
  const start = lines.indexOf("{");
  if (start < 0) return undefined;
  const lead = lines.slice(0, start);
  if (!lead.every(isLeadLine)) return undefined;
  const json = lines.slice(start).join("\n");
  let parsed: unknown;
  try {
    parsed = JSON.parse(json);
  } catch {
    return undefined;
  }
  if (typeof parsed !== "object" || parsed === null || Array.isArray(parsed)) {
    return undefined;
  }
  const entries = Object.entries(parsed as Record<string, unknown>);
  if (entries.length === 0) return undefined;
  if (
    !entries.every(
      ([name, value]) => FIELD_NAME.test(name) && isShortText(value),
    )
  ) {
    return undefined;
  }
  // Written again, the object must be the very text that came: a repeated name (which parsing
  // would fold into one), names in another order, or another way of writing a character all
  // leave the text as it came.
  if (JSON.stringify(parsed, null, 2) !== json) return undefined;
  return {
    lead,
    fields: entries.map(([name, value]) => ({ name, value: value as string })),
  };
}
