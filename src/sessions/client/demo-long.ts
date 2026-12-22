// `long <n>`: a session of `n` items, to measure how the page opens and scrolls a long one. Its
// turns hold what real ones do: the owner's message, the agent's reasoning, a command with its
// output, a file read, an edit with its diff, an answer with a list and a code block, and the
// turn's summary.

import type { ItemKind } from "../../../shared/sessions";

/** The items of a long session, in order, with the turn each belongs to. */
export function longSessionItems(
  count: number,
): Array<{ turn: number; kind: ItemKind }> {
  const items: Array<{ turn: number; kind: ItemKind }> = [];
  for (let turn = 1; items.length < count; turn += 1) {
    const file = `src/module-${turn % 40}/part-${turn}.ts`;
    const turnItems: ItemKind[] = [
      {
        type: "user-message",
        text: `Step ${turn}: look at ${file} and tidy the error handling there.`,
        attachments: [],
      },
      {
        type: "reasoning",
        text: `The handler in ${file} swallows the error. It should pass it up with its cause.`,
        truncated: false,
      },
      {
        type: "tool-call",
        tool: "command",
        title: `npm test -- part-${turn}`,
        input: `npm test -- part-${turn}`,
        output: Array.from(
          { length: 12 },
          (_, line) => `  ✓ part ${turn} case ${line + 1} (${line + 3} ms)`,
        ).join("\n"),
        truncated: false,
        exitCode: 0,
        diffs: [],
      },
      {
        type: "tool-call",
        tool: "read",
        title: `Read ${file}`,
        input: file,
        truncated: false,
        diffs: [],
      },
      {
        type: "tool-call",
        tool: "edit",
        title: `Edit ${file}`,
        input: file,
        truncated: false,
        diffs: [
          {
            path: file,
            patch: [
              `@@ -${turn},4 +${turn},4 @@`,
              ` export async function run${turn}() {`,
              `-  try { await step(); } catch {}`,
              `+  try {`,
              `+    await step();`,
              `+  } catch (cause) { throw new Error("step ${turn} failed", { cause }); }`,
              ` }`,
            ].join("\n"),
            added: 3,
            removed: 1,
          },
        ],
      },
      {
        type: "assistant-message",
        text: [
          `Step ${turn} is done. In \`${file}\`:`,
          "",
          "- the error now carries its cause,",
          "- the tests of the part pass.",
          "",
          "```ts",
          `throw new Error("step ${turn} failed", { cause });`,
          "```",
        ].join("\n"),
        truncated: false,
      },
      {
        type: "turn-summary",
        durationMs: 4_000 + (turn % 9) * 700,
        steps: 3,
        files: [file],
      },
    ];
    for (const kind of turnItems) {
      if (items.length === count) break;
      items.push({ turn, kind });
    }
  }
  return items;
}
