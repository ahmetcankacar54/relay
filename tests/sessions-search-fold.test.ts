import assert from "node:assert/strict";
import test from "node:test";
import type { Envelope, Model, Project, Thread } from "../shared/sessions";
import type { SessionsClient } from "../src/sessions/client/types";
import { filterModels } from "../src/sessions/lib/pickers";
import { foldForSearch, searchMatches } from "../src/sessions/lib/search-fold";
import { plainWords, snippetParts } from "../src/sessions/lib/snippet";
import { arrangeList, filterThreads } from "../src/sessions/lib/threads";
import {
  createSearchController,
  EMPTY_SEARCH,
  type SearchSlice,
} from "../src/sessions/store/search";
import { filterExternalSessions } from "../src/sessions/view/useContinueSession";

test("every search folds text as the engine does, whatever the page's language", () => {
  for (const word of ["Image", "IMAGE", "ımage", "İmage", "image"]) {
    assert.equal(foldForSearch(word), "image", word);
  }
  assert.equal(foldForSearch("IŞIK"), "işik");
  assert.equal(foldForSearch("ışık"), "işik");
  assert.ok(searchMatches("Image upload fix", "image"));
  assert.ok(searchMatches("image upload fix", "IMAGE"));
  assert.ok(searchMatches("İmage upload fix", "ımage"));
  assert.ok(searchMatches("anything", ""));
});

const thread = (id: string, title: string): Thread =>
  ({
    id,
    title,
    projectId: "p1",
    pinned: false,
    state: "idle",
    updatedAt: 1,
  }) as unknown as Thread;

test("the thread list finds a title with a capital I from a lowercase search", () => {
  const threads = [
    thread("t1", "Image upload fix"),
    thread("t2", "IŞIK ayarı"),
    thread("t3", "Other work"),
  ];
  assert.deepEqual(
    filterThreads(threads, "image", "Untitled").map((t) => t.id),
    ["t1"],
  );
  assert.deepEqual(
    filterThreads(threads, "ışık", "Untitled").map((t) => t.id),
    ["t2"],
  );
  const projects = [{ id: "p1", name: "One" } as unknown as Project];
  const found = arrangeList({
    projects,
    threads,
    query: "IMAGE",
    untitled: "Untitled",
    filter: {},
    closed: new Set(),
    unfolded: new Set(),
    openThreadId: undefined,
  });
  assert.deepEqual(found.orderedIds, ["t1"]);
});

test("the model picker and the continue dialog fold their search the same way", () => {
  const models = [
    { id: "image-1", name: "Image One" },
    { id: "text-1", name: "Text" },
  ] as unknown as Model[];
  assert.deepEqual(
    filterModels(models, "ımage").map((m) => m.id),
    ["image-1"],
  );
  const sessions = [
    { title: "Image upload fix" },
    { title: "Something else" },
  ] as unknown as Parameters<typeof filterExternalSessions>[0];
  assert.deepEqual(
    filterExternalSessions(sessions, "upload İMAGE").map((s) => s.title),
    ["Image upload fix"],
  );
});

test("a snippet marks what the engine found, a dotted or dotless capital I included", () => {
  const marked = (snippet: string, words: string) =>
    snippetParts(snippet, words)
      .filter((part) => part.match)
      .map((part) => part.text);
  assert.deepEqual(marked("Bir IŞIK yandı", "ışık"), ["IŞIK"]);
  assert.deepEqual(marked("İstanbul ve istanbul", "istanbul"), [
    "İstanbul",
    "istanbul",
  ]);
  assert.deepEqual(marked("Image upload fix", "image"), ["Image"]);
  assert.deepEqual(marked("Something else", "image"), []);
});

test("shown results are asked for again when a title that now holds the words folds to them", async () => {
  let now = 0;
  const timers = new Map<number, () => void>();
  const asked: string[] = [];
  let state = { threads: [], search: EMPTY_SEARCH } as SearchSlice;
  const search = createSearchController<SearchSlice>({
    client: {
      call: (method: string, params: { query?: string }) => {
        if (method === "search") asked.push(params.query ?? "");
        return Promise.resolve({ threads: [], messages: [] });
      },
    } as unknown as SessionsClient,
    clock: {
      now: () => now,
      setTimeout: (run: () => void) => {
        timers.set(timers.size + 1, run);
        return timers.size;
      },
      clearTimeout: (id: unknown) => void timers.delete(id as number),
    },
    getState: () => state,
    setState: (next) => {
      state = next;
    },
    live: () => true,
  });
  const fire = async () => {
    const due = [...timers.values()];
    timers.clear();
    now += 5_000;
    for (const run of due) run();
    await new Promise((done) => setImmediate(done));
  };
  search.setQuery("istanbul");
  await fire();
  assert.deepEqual(asked, ["istanbul"]);

  const upsert = (title: string) =>
    ({ op: "thread-upsert", thread: thread("t9", title) }) as Envelope;
  search.observe(upsert("Something else"));
  await fire();
  assert.deepEqual(asked, ["istanbul"]);
  search.observe(upsert("İstanbul gezisi"));
  await fire();
  assert.deepEqual(asked, ["istanbul", "istanbul"]);
});

test("a text's first words are shown without its Markdown marks, and names with stars and lines stay whole", () => {
  for (const [markdown, words] of [
    [
      "## Done\n\n- **Merged** the `CartSummary.tsx` box\n- [x] ran _tests_, see [notes](https://a.b/c)",
      "Done Merged the CartSummary.tsx box ran tests, see notes",
    ],
    ["src/**/*.ts, a_b_c and 2 * 3 * 4", "src/**/*.ts, a_b_c and 2 * 3 * 4"],
    ["*really* ~~no~~ __bold__ `**kept**`", "really no bold **kept**"],
    ["**bold with `code` in** it", "bold with code in it"],
    ["```ts\nconst a = 1;\n```\nThen done.", "const a = 1; Then done."],
    ["| a | b |\n| --- | :-: |\n| 1 | 2 |\n\nls | wc", "a b 1 2 ls | wc"],
    ["1. one\n2) two\n> quote\n---\nend", "one two quote end"],
    ["  \n", ""],
  ] as const) {
    assert.equal(plainWords(markdown), words);
  }
});
