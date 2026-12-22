import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { guardFileDrops } from "../src/lib/file-drop-guard";

function drag(type: string, types: string[]) {
  return Object.assign(new Event(type, { cancelable: true }), {
    dataTransfer: { types },
  });
}

test("a file dragged over or dropped on the window is cancelled; other drags are left alone", () => {
  const window = new EventTarget();
  const undo = guardFileDrops(window);

  for (const type of ["dragover", "drop"]) {
    const file = drag(type, ["Files"]);
    window.dispatchEvent(file);
    assert.equal(file.defaultPrevented, true, `${type} of a file`);

    const text = drag(type, ["text/plain"]);
    window.dispatchEvent(text);
    assert.equal(text.defaultPrevented, false, `${type} of text`);
  }

  undo();
  const after = drag("drop", ["Files"]);
  window.dispatchEvent(after);
  assert.equal(after.defaultPrevented, false, "undone");
});

test("the main window's page puts the guard up for every page, before anything renders", () => {
  const main = readFileSync(
    new URL("../src/main.tsx", import.meta.url),
    "utf8",
  );
  const guard = main.indexOf("guardFileDrops();");
  assert.ok(guard > 0, "src/main.tsx calls guardFileDrops()");
  assert.ok(guard < main.indexOf("root.render("));
  // The Sessions composer no longer carries a guard of its own.
  const hook = readFileSync(
    new URL("../src/sessions/view/useComposerImages.ts", import.meta.url),
    "utf8",
  );
  assert.doesNotMatch(hook, /addEventListener\("dragover"/);
});
