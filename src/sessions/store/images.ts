// The images of the open thread's messages, loaded with `attachment.get` when a message comes near
// the view and kept in memory for that thread only. A tile holds its image while it is near the
// view; an image someone holds is never dropped. Past the byte budget, the images nobody holds go,
// the one used longest ago first, and load again when they are needed.

import { base64ToBytes, imageDataUrl } from "../lib/images";
import type { SessionsClient } from "../client/types";

/** What the open thread's images may hold in memory, counted as the `data:` addresses' length. */
export const IMAGE_CACHE_BYTES = 30 * 1024 * 1024;

/** At most this many `attachment.get` calls on their way at once (an answer can be 14 MB). */
export const IMAGE_LOADS_AT_ONCE = 2;

export type MessageImage =
  | { status: "loading" }
  | { status: "ready"; name: string; url: string }
  | { status: "failed"; name?: string };

export interface DrawnSize {
  width: number;
  height: number;
}

export interface ImageCache {
  /** What is known of an image; nothing until it is held, or after it was dropped. */
  get(id: string): MessageImage | undefined;
  /**
   * Holds an image while it is in use, loading it when it is not in memory. The answer lets go of
   * it; letting go twice does nothing.
   */
  hold(id: string): () => void;
  /** The size an image was drawn at, kept when the picture itself is dropped. */
  drawnSize(id: string): DrawnSize | undefined;
  setDrawnSize(id: string, size: DrawnSize): void;
  subscribe(listener: () => void): () => void;
  /** Forgets every image (another thread opened); answers still on their way are dropped. */
  clear(): void;
  /** The bytes in memory now. */
  heldBytes(): number;
  /** How many `attachment.get` calls are on their way. */
  loading(): number;
}

export function createImageCache({
  client,
  maxBytes = IMAGE_CACHE_BYTES,
  loadsAtOnce = IMAGE_LOADS_AT_ONCE,
}: {
  client: SessionsClient;
  maxBytes?: number;
  loadsAtOnce?: number;
}): ImageCache {
  /** In the order they were last used, oldest first. */
  const entries = new Map<string, MessageImage>();
  /** How many hold each image now. */
  const holds = new Map<string, number>();
  const sizes = new Map<string, DrawnSize>();
  /** Images waiting for their turn to load, oldest first. */
  const waiting: string[] = [];
  const listeners = new Set<() => void>();
  let inFlight = 0;
  let bytes = 0;
  let generation = 0;

  function notify(): void {
    for (const listener of [...listeners]) listener();
  }

  function sizeOf(entry: MessageImage | undefined): number {
    return entry?.status === "ready" ? entry.url.length : 0;
  }

  function isHeld(id: string): boolean {
    return (holds.get(id) ?? 0) > 0;
  }

  /** Moves an image to the end: the last to be dropped. */
  function touch(id: string): void {
    const entry = entries.get(id);
    if (!entry) return;
    entries.delete(id);
    entries.set(id, entry);
  }

  function put(id: string, entry: MessageImage): void {
    bytes -= sizeOf(entries.get(id));
    entries.delete(id);
    entries.set(id, entry);
    bytes += sizeOf(entry);
  }

  /** Over the budget, drops the pictures nobody holds, the one used longest ago first. */
  function trim(): boolean {
    let dropped = false;
    for (const [id, entry] of entries) {
      if (bytes <= maxBytes) break;
      if (entry.status !== "ready" || isHeld(id)) continue;
      entries.delete(id);
      bytes -= sizeOf(entry);
      dropped = true;
    }
    return dropped;
  }

  function pump(): void {
    while (inFlight < loadsAtOnce && waiting.length > 0) {
      const id = waiting.shift()!;
      if (!isHeld(id)) {
        // Let go of before its turn came: nothing to load.
        if (entries.get(id)?.status === "loading") {
          entries.delete(id);
          notify();
        }
        continue;
      }
      inFlight += 1;
      const startedIn = generation;
      client.call("attachment.get", { id }).then(
        ({ attachment, data }) => {
          if (generation !== startedIn) return;
          inFlight -= 1;
          if (entries.has(id)) {
            const name =
              typeof attachment?.name === "string"
                ? attachment.name
                : undefined;
            const decoded =
              typeof data === "string" ? base64ToBytes(data) : undefined;
            // Drawn only from bytes the page holds, with the type they say they are.
            const url = decoded ? imageDataUrl(decoded) : undefined;
            put(
              id,
              url && name !== undefined
                ? { status: "ready", name, url }
                : { status: "failed", ...(name !== undefined ? { name } : {}) },
            );
            trim();
            notify();
          }
          pump();
        },
        () => {
          if (generation !== startedIn) return;
          inFlight -= 1;
          if (entries.has(id)) {
            put(id, { status: "failed" });
            notify();
          }
          pump();
        },
      );
    }
  }

  function hold(id: string): () => void {
    const heldIn = generation;
    const firstHold = !isHeld(id);
    holds.set(id, (holds.get(id) ?? 0) + 1);
    // A load that failed is tried once more when the image is held again after nobody held it
    // (its tile comes near the view again), never while it stays held.
    const retry = firstHold && entries.get(id)?.status === "failed";
    if (entries.has(id) && !retry) {
      touch(id);
    } else {
      put(id, { status: "loading" });
      waiting.push(id);
      notify();
      pump();
    }
    let released = false;
    return () => {
      if (released || generation !== heldIn) return;
      released = true;
      const left = (holds.get(id) ?? 1) - 1;
      if (left > 0) {
        holds.set(id, left);
        return;
      }
      holds.delete(id);
      // Let go of now: the most recently used, so the last of the free ones to go.
      touch(id);
      if (trim()) notify();
    };
  }

  return {
    get: (id) => entries.get(id),
    hold,
    drawnSize: (id) => sizes.get(id),
    setDrawnSize(id, size) {
      if (size.width > 0 && size.height > 0) sizes.set(id, size);
    },
    subscribe(listener) {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    clear() {
      generation += 1;
      inFlight = 0;
      waiting.length = 0;
      holds.clear();
      sizes.clear();
      if (entries.size === 0) return;
      entries.clear();
      bytes = 0;
      notify();
    },
    heldBytes: () => bytes,
    loading: () => inFlight,
  };
}
