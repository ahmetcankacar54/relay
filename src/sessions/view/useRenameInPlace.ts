import { useCallback, useEffect, useRef, useState } from "react";
import type { Thread } from "../../../shared/sessions";
import type { T } from "@/data/i18n";
import type { SessionsStore } from "../store";

/** The longest title a thread may be given here. */
export const TITLE_MAX_CHARS = 120;

const length = (text: string) => [...text].length;

/** Why a title cannot be saved, in the page's words; undefined when it can. */
export function titleProblem(title: string, t: T): string | undefined {
  const trimmed = title.trim();
  if (!trimmed) return t("sessions.renameEmpty");
  if (length(trimmed) > TITLE_MAX_CHARS)
    return t("sessions.renameTooLong", { max: TITLE_MAX_CHARS });
  return undefined;
}

export interface RenameInPlace {
  editing: boolean;
  value: string;
  error?: string;
  busy: boolean;
  /** Turns the title into a field; `returnFocus` runs when the field closes. */
  start: (returnFocus?: () => void) => void;
  change: (value: string) => void;
  /** Enter: saves a title that can be saved, refuses one that cannot (the field stays). */
  save: () => Promise<void>;
  /** Leaving the field: saves a changed title that can be saved, else closes it unchanged. */
  leave: () => void;
  /** Esc: closes the field unchanged. */
  cancel: () => void;
}

/**
 * Renaming the open thread in place, in its header: Enter saves, Esc cancels, an empty title or one
 * over 120 characters is refused with a line saying why.
 */
export function useRenameInPlace({
  store,
  thread,
  t,
  onError,
}: {
  store: SessionsStore;
  thread: Thread | undefined;
  t: T;
  /** A save that failed after the field closed (on leaving it). */
  onError?: (error: unknown, threadId: string) => void;
}): RenameInPlace {
  const [editing, setEditing] = useState(false);
  const [value, setValue] = useState("");
  const [error, setError] = useState<string>();
  const [busy, setBusy] = useState(false);
  const returnFocusRef = useRef<(() => void) | undefined>(undefined);
  /** Whether the field is open, as of now: a blur that comes after Esc or Enter changes nothing. */
  const openRef = useRef(false);
  const threadId = thread?.id;

  const close = useCallback((refocus: boolean) => {
    openRef.current = false;
    setEditing(false);
    setError(undefined);
    const back = returnFocusRef.current;
    returnFocusRef.current = undefined;
    if (refocus && back) requestAnimationFrame(back);
  }, []);

  // Another thread opened: its title is not being edited.
  useEffect(() => {
    openRef.current = false;
    setEditing(false);
    setError(undefined);
    setBusy(false);
    returnFocusRef.current = undefined;
  }, [threadId]);

  const start = useCallback(
    (returnFocus?: () => void) => {
      if (!thread) return;
      openRef.current = true;
      returnFocusRef.current = returnFocus;
      setValue(thread.title);
      setError(undefined);
      setEditing(true);
    },
    [thread],
  );

  const change = useCallback((next: string) => {
    setValue(next);
    setError(undefined);
  }, []);

  async function commit(fromLeave: boolean): Promise<void> {
    if (!thread || busy || !openRef.current) return;
    const problem = titleProblem(value, t);
    const trimmed = value.trim();
    if (problem) {
      if (fromLeave) close(false);
      else setError(problem);
      return;
    }
    if (trimmed === thread.title) {
      close(!fromLeave);
      return;
    }
    const id = thread.id;
    setBusy(true);
    if (fromLeave) close(false);
    try {
      await store.updateThread({ id, title: trimmed });
      if (!fromLeave && store.getSnapshot().openThreadId === id) close(true);
    } catch (failure) {
      if (store.getSnapshot().openThreadId !== id) return;
      if (fromLeave) onError?.(failure, id);
      else
        setError(failure instanceof Error ? failure.message : String(failure));
    } finally {
      setBusy(false);
    }
  }

  return {
    editing,
    value,
    error,
    busy,
    start,
    change,
    save: () => commit(false),
    leave: () => void commit(true),
    cancel: () => close(true),
  };
}
