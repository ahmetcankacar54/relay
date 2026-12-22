import { useRef, useState, type KeyboardEvent, type MouseEvent } from "react";
import type { Thread } from "../../../shared/sessions";
import type { SessionsStore } from "../store";
import type { RowMenuAction, RowMenuTarget } from "./ThreadRowMenu";

const errorText = (error: unknown) =>
  error instanceof Error ? error.message : String(error);

/** Whether a key opens a row's menu: Shift+F10, or the menu key. */
export const opensMenu = (event: KeyboardEvent) =>
  (event.key === "F10" && event.shiftKey) || event.key === "ContextMenu";

/**
 * A thread row's menu and what its actions do: the same actions as the thread's header, for any
 * row. Rename hands over to the header (the thread opens with its title as a field). Whatever
 * opened from a row gives focus back to it when it closes, or to the row that took its place.
 */
export function useRowActions({
  store,
  threads,
  onRename,
  order,
  refocusRow,
  onError,
}: {
  store: SessionsStore;
  threads: readonly Thread[];
  onRename?: (thread: Thread, returnFocus: () => void) => void;
  /** The list's rows in order, as they are now. */
  order: () => readonly string[];
  /** Focus to that row, or to the row that took its place in `order` once it is gone. */
  refocusRow: (threadId: string, order: readonly string[]) => void;
  onError: (message: string | undefined) => void;
}) {
  const [menu, setMenu] = useState<{
    threadId: string;
    x: number;
    y: number;
  }>();
  const [removing, setRemoving] = useState<Thread>();
  const [deletingWorktree, setDeletingWorktree] = useState<Thread>();
  /** The row whose menu opened last and the list's order then: focus goes back there. */
  const lastRef = useRef<{ id: string; order: readonly string[] }>(undefined);

  const menuThread = menu
    ? threads.find((thread) => thread.id === menu.threadId)
    : undefined;
  const target: RowMenuTarget | undefined =
    menu && menuThread
      ? { thread: menuThread, x: menu.x, y: menu.y }
      : undefined;

  function remember(thread: Thread) {
    const last = { id: thread.id, order: order() };
    lastRef.current = last;
    return last;
  }

  function back(last = lastRef.current) {
    if (last) refocusRow(last.id, last.order);
  }

  function openAt(thread: Thread, x: number, y: number) {
    remember(thread);
    setMenu({ threadId: thread.id, x, y });
  }

  const rowProps = (thread: Thread) => ({
    onContextMenu(event: MouseEvent<HTMLAnchorElement>) {
      event.preventDefault();
      openAt(thread, event.clientX, event.clientY);
    },
    /** True when the key was the row's own: the menu, or F2 to rename. */
    handleKey(event: KeyboardEvent<HTMLAnchorElement>): boolean {
      if (opensMenu(event)) {
        event.preventDefault();
        const box = event.currentTarget.getBoundingClientRect?.();
        openAt(thread, (box?.left ?? 0) + 8, box?.bottom ?? 0);
        return true;
      }
      if (event.key === "F2" && onRename) {
        event.preventDefault();
        const last = remember(thread);
        onRename(thread, () => back(last));
        return true;
      }
      return false;
    },
  });

  function run(action: RowMenuAction, thread: Thread) {
    onError(undefined);
    const last =
      lastRef.current?.id === thread.id ? lastRef.current : remember(thread);
    // An action that only changes the row (it may move, or leave the list) gives focus back once
    // the row is drawn again.
    const settle = (done: Promise<unknown>) =>
      done.then(
        () => back(last),
        (error: unknown) => {
          onError(errorText(error));
          back(last);
        },
      );
    switch (action) {
      case "rename":
        onRename?.(thread, () => back(last));
        return;
      case "pin":
        void settle(
          store.updateThread({ id: thread.id, pinned: !thread.pinned }),
        );
        return;
      case "unread":
        void settle(store.markUnread(thread.id));
        return;
      case "archive":
        void settle(
          store.updateThread({ id: thread.id, archived: !thread.archived }),
        );
        return;
      case "remove":
        setRemoving(thread);
        return;
      case "delete-worktree":
        setDeletingWorktree(thread);
        return;
    }
  }

  return {
    target,
    rowProps,
    run,
    /** `refocus`: the menu closed without an action that took focus elsewhere. */
    closeMenu(refocus: boolean) {
      setMenu(undefined);
      if (refocus) back();
    },
    removing,
    closeRemove: () => setRemoving(undefined),
    /** The thread whose working copy the Delete dialog asks about. */
    deletingWorktree,
    closeDeleteWorktree: () => setDeletingWorktree(undefined),
    /** The Remove dialog closed (cancelled, or the thread removed): focus back to the row. */
    afterRemove: () => back(),
  };
}
