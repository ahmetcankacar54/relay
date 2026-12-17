import assert from "node:assert/strict";
import test from "node:test";
import type { Model, Project, Thread } from "../shared/sessions";
import { filterModels } from "../src/sessions/lib/pickers";
import { foldForSearch, searchMatches } from "../src/sessions/lib/search-fold";
import { filterThreads, groupThreads } from "../src/sessions/lib/threads";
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
  assert.deepEqual(
    groupThreads(projects, threads, "IMAGE", "Untitled").orderedIds,
    ["t1"],
  );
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
