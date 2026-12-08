import { useLayoutEffect, useRef, useState } from "react";
import type { Item, Message, Thread } from "../../../shared/sessions";
import { isNearBottom } from "../lib/scroll";
import type { PendingMessage, SessionsStore } from "../store";

export interface UseThreadScrollParams {
  store: SessionsStore;
  threadId: string | undefined;
  threadState: Thread["state"] | undefined;
  items: readonly Item[];
  pending: readonly PendingMessage[];
  queued: readonly Message[];
}

export function useThreadScroll({
  store,
  threadId,
  threadState,
  items,
  pending,
  queued,
}: UseThreadScrollParams) {
  // Timeline sticky-bottom scrolling & "Jump to latest" pill state.
  const scrollerRef = useRef<HTMLDivElement | null>(null);
  const atBottomRef = useRef(true);
  const [showJumpPill, setShowJumpPill] = useState(false);
  const prependAnchorRef = useRef<{
    scrollHeight: number;
    scrollTop: number;
  } | null>(null);
  const prevScrollContextRef = useRef<{
    threadId?: string;
    firstItemId?: string;
    tailSig?: string;
  }>({});

  const lastItem = items[items.length - 1];
  const firstItemId = items[0]?.id;
  const lastItemContentLen = lastItem
    ? "text" in lastItem
      ? lastItem.text.length
      : "output" in lastItem
        ? (lastItem.output?.length ?? 0)
        : 0
    : 0;
  const tailSig = `${items.length}:${lastItem?.id ?? ""}:${lastItem?.status ?? ""}:${lastItemContentLen}:${pending.length}:${queued.length}:${threadState ?? ""}`;

  useLayoutEffect(() => {
    const el = scrollerRef.current;
    if (!el || !threadId) {
      prevScrollContextRef.current = { threadId };
      return;
    }

    const prev = prevScrollContextRef.current;

    if (prev.threadId !== threadId) {
      atBottomRef.current = true;
      setShowJumpPill(false);
      prependAnchorRef.current = null;
      if (typeof el.scrollHeight === "number") {
        el.scrollTop = el.scrollHeight;
      }
      prevScrollContextRef.current = { threadId, firstItemId, tailSig };
      return;
    }

    if (prependAnchorRef.current && prev.firstItemId !== firstItemId) {
      const anchor = prependAnchorRef.current;
      prependAnchorRef.current = null;
      if (typeof el.scrollHeight === "number") {
        el.scrollTop =
          anchor.scrollTop + (el.scrollHeight - anchor.scrollHeight);
      }
      prevScrollContextRef.current = { threadId, firstItemId, tailSig };
      return;
    }

    if (prev.tailSig !== tailSig) {
      if (atBottomRef.current) {
        if (typeof el.scrollHeight === "number") {
          el.scrollTop = el.scrollHeight;
        }
      } else {
        setShowJumpPill(true);
      }
    }

    prevScrollContextRef.current = { threadId, firstItemId, tailSig };
  }, [threadId, firstItemId, tailSig]);

  function handleTimelineScroll() {
    const el = scrollerRef.current;
    if (!el) return;
    const near = isNearBottom(el);
    atBottomRef.current = near;
    if (near) {
      setShowJumpPill(false);
    }
  }

  function jumpToLatest() {
    const el = scrollerRef.current;
    if (el && typeof el.scrollHeight === "number") {
      el.scrollTop = el.scrollHeight;
    }
    atBottomRef.current = true;
    setShowJumpPill(false);
  }

  function handleLoadEarlier() {
    const el = scrollerRef.current;
    if (el) {
      prependAnchorRef.current = {
        scrollHeight: el.scrollHeight,
        scrollTop: el.scrollTop,
      };
    }
    void store.loadEarlier();
  }

  return {
    scrollerRef,
    showJumpPill,
    handleTimelineScroll,
    jumpToLatest,
    handleLoadEarlier,
  };
}

export type ThreadScrollState = ReturnType<typeof useThreadScroll>;
