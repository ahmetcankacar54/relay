/** Words of a model's id that are written in capitals or not at all as an id writes them. */
const WORDS: Record<string, string> = { gpt: "GPT", oss: "OSS" };
const word = (part: string) =>
  WORDS[part] ?? part.charAt(0).toUpperCase() + part.slice(1);

/**
 * A model as its maker calls it: "claude-opus-5-5" → "Opus 5.5", "claude-3-5-sonnet-20241022" →
 * "Sonnet 3.5", "gpt-6.3-astra" → "GPT-6.3 Astra", "gemini-4-neon" → "Gemini 4 Neon"; a date is
 * dropped; anything else as it is.
 */
export function modelName(model: string) {
  const maker = /^(gpt|gemini)-(.+)$/.exec(
    model.replace(/-\d{4}-?\d{2}-?\d{2}$/, ""),
  );
  if (maker) {
    const parts = maker[2].split("-");
    return maker[1] === "gpt"
      ? [`GPT-${word(parts[0])}`, ...parts.slice(1).map(word)].join(" ")
      : ["Gemini", ...parts.map(word)].join(" ");
  }
  // The model Codex checks its own steps with.
  if (model.startsWith("codex-")) return word(model).replaceAll("-", " ");
  if (!model.startsWith("claude-")) return model;
  const parts = model.slice("claude-".length).split("-");
  const family = parts.findIndex((part) => /^[a-z]+$/i.test(part));
  if (family < 0) return model;
  const numbers = (list: string[]) =>
    list.filter((part) => /^\d{1,2}$/.test(part));
  const after = numbers(parts.slice(family + 1));
  const version = after.length ? after : numbers(parts.slice(0, family));
  const name = word(parts[family]);
  return version.length ? `${name} ${version.join(".")}` : name;
}
