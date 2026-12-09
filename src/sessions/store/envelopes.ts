// Envelopes and cursors: how an envelope relates to a cursor, and what it does to the open
// thread.

import type { Cursor, Envelope, Item } from "../../../shared/sessions";
import type { OpenThreadState } from "./store";

/**
 * Decides how an envelope relates to a cursor: another epoch means resync; `seq` at or below the
 * cursor means ignore; `prev` above the cursor means an envelope was lost (resync); otherwise
 * apply regardless of how far `seq` jumped.
 */
export function classifyEnvelope(
  cursor: Cursor,
  env: Envelope,
): "apply" | "ignore" | "resync" {
  if (env.epoch !== cursor.epoch) return "resync";
  if (env.seq <= cursor.seq) return "ignore";
  if (env.prev !== undefined && env.prev > cursor.seq) return "resync";
  return "apply";
}

export function upsertById<T extends { id: string }>(
  list: readonly T[],
  next: T,
): T[] {
  const idx = list.findIndex((item) => item.id === next.id);
  if (idx < 0) return [...list, next];
  const copy = [...list];
  copy[idx] = next;
  return copy;
}

export function upsertItemSorted(items: readonly Item[], next: Item): Item[] {
  const idx = items.findIndex((item) => item.id === next.id);
  if (idx >= 0) {
    const copy = [...items];
    copy[idx] = next;
    return copy;
  }
  if (items.length === 0 || items[items.length - 1].seq <= next.seq) {
    return [...items, next];
  }
  const copy = [...items];
  const insertAt = copy.findIndex((item) => item.seq > next.seq);
  copy.splice(insertAt < 0 ? copy.length : insertAt, 0, next);
  return copy;
}

export function applyAppendToItems(
  items: readonly Item[],
  itemId: string,
  field: "text" | "output",
  chunk: string,
): Item[] | undefined {
  const idx = items.findIndex((item) => item.id === itemId);
  if (idx < 0) return undefined;
  const item = items[idx];
  if (
    field === "text" &&
    (item.type === "assistant-message" || item.type === "reasoning")
  ) {
    const copy = [...items];
    copy[idx] = { ...item, text: item.text + chunk };
    return copy;
  }
  if (field === "output" && item.type === "tool-call") {
    const copy = [...items];
    copy[idx] = { ...item, output: (item.output ?? "") + chunk };
    return copy;
  }
  return undefined;
}

export function applyOpenOp(
  open: OpenThreadState,
  env: Envelope,
): OpenThreadState {
  const nextCursor: Cursor = { epoch: env.epoch, seq: env.seq };
  switch (env.op) {
    case "item-upsert": {
      if (env.item.threadId !== open.id) {
        return { ...open, cursor: nextCursor };
      }
      const last = open.items[open.items.length - 1];
      if (
        open.moreAfter &&
        (!last || env.item.seq > last.seq) &&
        !open.items.some((item) => item.id === env.item.id)
      ) {
        // Newer than the loaded window: it comes with "Show later".
        return { ...open, cursor: nextCursor };
      }
      const items = upsertItemSorted(open.items, env.item);
      const clientMsgId =
        env.item.type === "user-message" ? env.item.clientMsgId : undefined;
      const queued = clientMsgId
        ? open.queued.filter((m) => m.id !== clientMsgId)
        : open.queued;
      return { ...open, items, queued, cursor: nextCursor };
    }
    case "item-append": {
      if (env.threadId !== open.id) {
        return { ...open, cursor: nextCursor };
      }
      // Append for an item the store does not hold is ignored (comes whole on next snapshot/upsert).
      const nextItems = applyAppendToItems(
        open.items,
        env.itemId,
        env.field,
        env.chunk,
      );
      return nextItems
        ? { ...open, items: nextItems, cursor: nextCursor }
        : { ...open, cursor: nextCursor };
    }
    case "thread-upsert": {
      if (env.thread.id !== open.id) {
        return { ...open, cursor: nextCursor };
      }
      return { ...open, thread: env.thread, cursor: nextCursor };
    }
    case "item-remove": {
      if (env.threadId !== open.id) {
        return { ...open, cursor: nextCursor };
      }
      return {
        ...open,
        items: open.items.filter((i) => i.id !== env.itemId),
        cursor: nextCursor,
      };
    }
    default:
      return { ...open, cursor: nextCursor };
  }
}
