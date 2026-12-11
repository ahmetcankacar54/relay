// The demo engine's records: the operations it sends to subscribers, the items of each thread
// (added, updated and streamed into), and the images a thread holds.

import type {
  AppendField,
  Attachment,
  Cursor,
  Envelope,
  Item,
  ItemKind,
  ItemStatus,
  Op,
  Thread,
} from "../../../shared/sessions";
import {
  IMAGES_PER_MESSAGE,
  agentImageLimit,
  checkImage,
  imageLabel,
  type ImageRefusal,
} from "../lib/images";
import { capabilitiesFor } from "./demo-agents";
import {
  MAX_OUTPUT,
  MAX_TEXT,
  clone,
  newId,
  type DemoState,
} from "./demo-engine";
import { SessionsError } from "./types";

/** At most this many unsent images per thread, as the engine. */
const MAX_UNSENT_PER_THREAD = 40;

/** The engine's sentence for an image it refuses. */
function imageRefusalSentence(refusal: ImageRefusal): string {
  const mb = (bytes: number) =>
    `${Math.round((bytes / (1024 * 1024)) * 10) / 10} MB`;
  switch (refusal.kind) {
    case "type":
      return "Only PNG, JPEG, GIF and WebP images can be added.";
    case "header":
      return "The image could not be read.";
    case "size":
      return `An image can be at most ${mb(refusal.limit)}.`;
    case "agent-size":
      return `This agent takes images of at most ${mb(refusal.limit)}.`;
    case "side":
      return `An image can be at most ${refusal.limit} pixels on a side.`;
    case "pixels":
      return `An image can have at most ${refusal.limit} pixels.`;
    case "animated":
      return "Animated images cannot be added.";
    case "count":
      return `A message can carry at most ${refusal.limit} images.`;
    case "no-images":
      return "This agent does not take images.";
  }
}

export function createDemoRecords(s: DemoState) {
  const {
    epoch,
    threads,
    itemsByThread,
    nextItemSeq,
    attachments,
    subscribers,
  } = s;

  /** As the engine (B6a): a thread whose turn ended or that waits for the owner is marked unread,
   * unless it is in view right now. */
  function unreadUnlessInView(thread: Thread): Thread {
    return s.focused === thread.id ? thread : { ...thread, unread: true };
  }

  function cursor(): Cursor {
    return { epoch, seq: s.seq };
  }

  function emit(op: Op): void {
    s.seq += 1;
    for (const sub of [...subscribers]) {
      if (!subscribers.has(sub)) continue;
      const envelope: Envelope = {
        epoch,
        seq: s.seq,
        prev: sub.lastSentSeq,
        ...op,
      };
      sub.lastSentSeq = s.seq;
      sub.listener([clone(envelope)]);
    }
  }

  /** One way in for both `attachment.add` and `addAttachment`, with the engine's rules. */
  function addImage(
    threadId: string,
    name: string,
    bytes: Uint8Array,
  ): Attachment {
    const thread = threads.get(threadId);
    if (!thread) throw new SessionsError("not-found", "Not found.");
    const check = checkImage(
      bytes,
      agentImageLimit(
        capabilitiesFor(thread.agent, s.images.get(thread.agent)),
      ),
    );
    if (!check.ok) {
      throw new SessionsError("invalid", imageRefusalSentence(check.refusal));
    }
    const unsent = [...attachments.values()].filter(
      (stored) =>
        stored.attachment.threadId === threadId && stored.owners.size === 0,
    ).length;
    if (unsent >= MAX_UNSENT_PER_THREAD) {
      throw new SessionsError(
        "invalid",
        `A session can hold at most ${MAX_UNSENT_PER_THREAD} unsent images.`,
      );
    }
    const attachment: Attachment = {
      id: newId(),
      threadId,
      name: imageLabel(
        name,
        `image.${check.info.type === "jpeg" ? "jpg" : check.info.type}`,
      ),
      mime: check.info.mime,
      bytes: bytes.length,
    };
    attachments.set(attachment.id, {
      attachment,
      bytes: bytes.slice(),
      owners: new Set(),
    });
    return clone(attachment);
  }

  /** Gives a message its images, refusing as `thread.send` does in the engine. */
  function checkSendAttachments(
    threadId: string,
    ids: readonly string[],
  ): void {
    if (ids.length > IMAGES_PER_MESSAGE) {
      throw new SessionsError(
        "invalid",
        imageRefusalSentence({ kind: "count", limit: IMAGES_PER_MESSAGE }),
      );
    }
    for (const id of ids) {
      const stored = attachments.get(id);
      if (!stored) throw new SessionsError("not-found", "Not found.");
      if (stored.attachment.threadId !== threadId) {
        throw new SessionsError(
          "invalid",
          "An image belongs to another session.",
        );
      }
      // One that another message of this thread already carries may go again (Try again).
    }
  }

  function dropThreadAttachments(threadId: string): void {
    for (const [id, stored] of attachments) {
      if (stored.attachment.threadId === threadId) attachments.delete(id);
    }
  }

  function freeMessageAttachments(messageId: string): void {
    for (const stored of attachments.values()) {
      stored.owners.delete(messageId);
    }
  }

  function appendItem(
    threadId: string,
    turn: number,
    kind: ItemKind,
    status: ItemStatus,
    emitOp = true,
  ): Item {
    const now = Date.now();
    const itemSeq = (nextItemSeq.get(threadId) ?? 0) + 1;
    nextItemSeq.set(threadId, itemSeq);
    const item: Item = {
      id: newId(),
      threadId,
      seq: itemSeq,
      turn,
      status,
      createdAt: now,
      updatedAt: now,
      ...kind,
    };
    const list = itemsByThread.get(threadId) ?? [];
    list.push(item);
    itemsByThread.set(threadId, list);
    if (emitOp) emit({ op: "item-upsert", item });
    return item;
  }

  function updateItem(
    threadId: string,
    itemId: string,
    updater: (item: Item) => Item,
    emitOp = true,
  ): Item | undefined {
    const list = itemsByThread.get(threadId);
    if (!list) return undefined;
    const idx = list.findIndex((i) => i.id === itemId);
    if (idx < 0) return undefined;
    const next = { ...updater(list[idx]), updatedAt: Date.now() };
    list[idx] = next;
    if (emitOp) emit({ op: "item-upsert", item: next });
    return next;
  }

  function appendChunk(
    threadId: string,
    itemId: string,
    field: AppendField,
    chunk: string,
  ): void {
    const list = itemsByThread.get(threadId);
    if (!list) return;
    const idx = list.findIndex((i) => i.id === itemId);
    if (idx < 0) return;
    const item = list[idx];
    const cap = field === "output" ? MAX_OUTPUT : MAX_TEXT;

    if (
      field === "text" &&
      (item.type === "assistant-message" || item.type === "reasoning")
    ) {
      if (item.truncated) return;
      const room = cap - item.text.length;
      if (room <= 0) {
        list[idx] = { ...item, truncated: true };
        return;
      }
      const slice = chunk.length > room ? chunk.slice(0, room) : chunk;
      const truncated = chunk.length > room;
      list[idx] = {
        ...item,
        text: item.text + slice,
        truncated: item.truncated || truncated,
        updatedAt: Date.now(),
      };
      if (slice.length > 0) {
        emit({ op: "item-append", threadId, itemId, field, chunk: slice });
      }
    } else if (field === "output" && item.type === "tool-call") {
      if (item.truncated) return;
      const current = item.output ?? "";
      const room = cap - current.length;
      if (room <= 0) {
        list[idx] = { ...item, truncated: true };
        return;
      }
      const slice = chunk.length > room ? chunk.slice(0, room) : chunk;
      const truncated = chunk.length > room;
      list[idx] = {
        ...item,
        output: current + slice,
        truncated: item.truncated || truncated,
        updatedAt: Date.now(),
      };
      if (slice.length > 0) {
        emit({ op: "item-append", threadId, itemId, field, chunk: slice });
      }
    }
  }

  return {
    unreadUnlessInView,
    cursor,
    emit,
    addImage,
    checkSendAttachments,
    dropThreadAttachments,
    freeMessageAttachments,
    appendItem,
    updateItem,
    appendChunk,
  };
}

export type DemoRecords = ReturnType<typeof createDemoRecords>;
