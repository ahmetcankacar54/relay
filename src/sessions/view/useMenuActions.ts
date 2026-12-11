// The thread menu's actions on the open thread: pin, archive, mark as unread, and (the desktop's
// only) show on phones or keep from them.

import type { Thread } from "../../../shared/sessions";
import type { SessionsStore } from "../store";
import type { ThreadActionKind } from "./useThreadActions";

export function useMenuActions({
  store,
  thread,
  reportActionError,
  clearActionErrorFor,
}: {
  store: SessionsStore;
  thread: Thread | undefined;
  reportActionError: (
    action: ThreadActionKind,
    error: unknown,
    forThreadId?: string,
  ) => void;
  clearActionErrorFor: (action: ThreadActionKind) => void;
}) {
  async function handleTogglePin() {
    if (!thread) return;
    const targetThreadId = thread.id;
    try {
      await store.updateThread({ id: targetThreadId, pinned: !thread.pinned });
      clearActionErrorFor("pin");
    } catch (error) {
      reportActionError("pin", error, targetThreadId);
    }
  }

  async function handleToggleArchive() {
    if (!thread) return;
    const targetThreadId = thread.id;
    try {
      await store.updateThread({
        id: targetThreadId,
        archived: !thread.archived,
      });
      clearActionErrorFor("archive");
    } catch (error) {
      reportActionError("archive", error, targetThreadId);
    }
  }

  async function handleMarkUnread() {
    if (!thread) return;
    const targetThreadId = thread.id;
    try {
      await store.markUnread(targetThreadId);
      clearActionErrorFor("unread");
    } catch (error) {
      reportActionError("unread", error, targetThreadId);
    }
  }

  /** The desktop's only: shows the thread on paired phones again, or keeps it from them. */
  async function handleTogglePhones() {
    if (!thread) return;
    const targetThreadId = thread.id;
    try {
      await store.updateThread({
        id: targetThreadId,
        notForPhones: !thread.notForPhones,
      });
      clearActionErrorFor("phones");
    } catch (error) {
      reportActionError("phones", error, targetThreadId);
    }
  }

  return {
    handleTogglePin,
    handleToggleArchive,
    handleMarkUnread,
    handleTogglePhones,
  };
}
