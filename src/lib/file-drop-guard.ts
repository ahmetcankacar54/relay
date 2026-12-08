// The main window lets file drags reach its page (crates/relay-app/src/windows/main.rs turns
// Tauri's own handling off, so the Sessions composer can take dropped images). A file dropped
// anywhere without a drop target would then make the webview open that file in place of the app:
// for a drag that carries files, `dragover` and `drop` are cancelled on the window, on every page.
// Drop targets still take the files in their own handlers, which run first.

type Target = Pick<EventTarget, "addEventListener" | "removeEventListener">;

function carriesFiles(event: Event): boolean {
  const types = (event as DragEvent).dataTransfer?.types;
  return Boolean(types && Array.from(types).includes("Files"));
}

/** Cancels file drags and drops on `target` (the window by default); the answer undoes it. */
export function guardFileDrops(target: Target = window): () => void {
  const cancel = (event: Event) => {
    if (carriesFiles(event)) event.preventDefault();
  };
  target.addEventListener("dragover", cancel);
  target.addEventListener("drop", cancel);
  return () => {
    target.removeEventListener("dragover", cancel);
    target.removeEventListener("drop", cancel);
  };
}
