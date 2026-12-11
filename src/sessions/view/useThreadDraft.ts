import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type RefObject,
} from "react";
import type { Thread } from "../../../shared/sessions";
import { createDraftWriter, loadDraft, type DraftWriter } from "../lib/drafts";

export interface UseThreadDraftParams {
  draftKey: string | undefined;
  thread: Thread | undefined;
  activeComposerRef: RefObject<HTMLTextAreaElement | null>;
}

export function useThreadDraft({
  draftKey,
  thread,
  activeComposerRef,
}: UseThreadDraftParams) {
  const [draft, setDraft] = useState(() =>
    draftKey ? (loadDraft(draftKey) ?? "") : "",
  );
  const [composerError, setComposerError] = useState<string>();

  const draftRef = useRef(draft);
  const draftKeyRef = useRef<string | undefined>(draftKey);
  const draftWriterRef = useRef<DraftWriter | null>(null);
  const pendingCaretEndRef = useRef<{ key: string; pos: number } | null>(
    draftKey && draft.length > 0 ? { key: draftKey, pos: draft.length } : null,
  );

  const getDraftWriter = useCallback((): DraftWriter => {
    if (!draftWriterRef.current) {
      draftWriterRef.current = createDraftWriter();
    }
    return draftWriterRef.current;
  }, []);

  useEffect(() => {
    draftRef.current = draft;
  }, [draft]);

  // Flush the previous draft immediately when leaving a thread/project, then restore the new one.
  useEffect(() => {
    if (draftKeyRef.current === draftKey) return;
    draftWriterRef.current?.flush();
    draftKeyRef.current = draftKey;
    const restored = draftKey ? (loadDraft(draftKey) ?? "") : "";
    draftRef.current = restored;
    setDraft(restored);
    setComposerError(undefined);
    pendingCaretEndRef.current =
      draftKey !== undefined ? { key: draftKey, pos: restored.length } : null;
  }, [draftKey]);

  // Put the caret at the end once a restored draft commits to the mounted textarea.
  useLayoutEffect(() => {
    const pendingCaret = pendingCaretEndRef.current;
    if (!pendingCaret || pendingCaret.key !== draftKey) return;
    const el = activeComposerRef.current;
    if (!el) return;
    if (draft.length !== pendingCaret.pos) return;
    pendingCaretEndRef.current = null;
    const pos = pendingCaret.pos;
    try {
      if (typeof el.setSelectionRange === "function") {
        el.setSelectionRange(pos, pos);
      } else {
        el.selectionStart = pos;
        el.selectionEnd = pos;
      }
    } catch {
      // Non-selectable textarea or minimal test DOM.
    }
  }, [draftKey, draft, thread, activeComposerRef]);

  // Flush any throttled draft write when the window hides/closes or the view unmounts.
  useEffect(() => {
    const flushDrafts = () => {
      draftWriterRef.current?.flush();
    };
    const onVisibilityChange = () => {
      if (
        typeof document !== "undefined" &&
        document.visibilityState === "hidden"
      ) {
        flushDrafts();
      }
    };
    if (typeof window !== "undefined") {
      window.addEventListener("pagehide", flushDrafts);
      window.addEventListener("beforeunload", flushDrafts);
    }
    if (typeof document !== "undefined") {
      document.addEventListener("visibilitychange", onVisibilityChange);
    }
    return () => {
      if (typeof window !== "undefined") {
        window.removeEventListener("pagehide", flushDrafts);
        window.removeEventListener("beforeunload", flushDrafts);
      }
      if (typeof document !== "undefined") {
        document.removeEventListener("visibilitychange", onVisibilityChange);
      }
      draftWriterRef.current?.dispose();
      draftWriterRef.current = null;
    };
  }, []);

  const handleComposerEdit = useCallback(
    (next: string) => {
      pendingCaretEndRef.current = null;
      draftRef.current = next;
      setDraft(next);
      setComposerError(undefined);
      if (draftKey) {
        getDraftWriter().schedule(draftKey, next);
      }
    },
    [draftKey, getDraftWriter],
  );

  const handleComposerHistoryChange = useCallback((next: string) => {
    pendingCaretEndRef.current = null;
    draftRef.current = next;
    setDraft(next);
    setComposerError(undefined);
  }, []);

  const restoreDraft = useCallback(
    (key: string, text: string, error?: string) => {
      draftWriterRef.current?.flush();
      draftKeyRef.current = key;
      draftRef.current = text;
      setDraft(text);
      setComposerError(error);
      pendingCaretEndRef.current = { key, pos: text.length };
      getDraftWriter().schedule(key, text);
    },
    [getDraftWriter],
  );

  return {
    draft,
    setDraft,
    composerError,
    setComposerError,
    draftRef,
    draftKeyRef,
    getDraftWriter,
    handleComposerEdit,
    handleComposerHistoryChange,
    restoreDraft,
  };
}

export type ThreadDraftState = ReturnType<typeof useThreadDraft>;
