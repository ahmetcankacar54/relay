// The images of the open thread's messages, loaded with `attachment.get` when a message comes near
// the view and kept in memory for that thread only. A tile holds its image while it is near the
// view; an image someone holds is never dropped. Past the byte budget, the images nobody holds go,
// the one used longest ago first, and load again when they are needed.
//
// A tile draws a thumbnail: a copy scaled once per image to the tile's size, on a canvas, made
// from the bytes off the page's main thread. The full picture (a `data:` address) is drawn only by
// the larger view: a photo of 8 megapixels decoded and drawn at full size in every tile is what
// made a thread of such photos stall as it scrolled.

import {
  IMAGE_MIME,
  base64ToBytes,
  detectImageType,
  imageDataUrl,
} from "../lib/images";
import type { SessionsClient } from "../client/types";

/** What the open thread's images may hold in memory: their bytes and their thumbnails' pixels. */
export const IMAGE_CACHE_BYTES = 30 * 1024 * 1024;

/** At most this many `attachment.get` calls on their way at once (an answer can be 14 MB). */
export const IMAGE_LOADS_AT_ONCE = 2;

/** The longest side of a tile's picture, in CSS pixels. */
export const THUMBNAIL_SIDE = 120;

/** An image's picture scaled to its tile: `canvas` in device pixels, drawn at `width` × `height`. */
export interface ImageThumbnail {
  canvas: HTMLCanvasElement;
  /** In CSS pixels. */
  width: number;
  height: number;
}

/** Makes an image's thumbnail from its bytes; nothing when the picture cannot be decoded. */
export type ThumbnailMaker = (
  bytes: Uint8Array,
) => Promise<ImageThumbnail | undefined>;

export type MessageImage =
  | { status: "loading" }
  | {
      status: "ready";
      name: string;
      /**
       * The full picture as a `data:` address, made the first time it is asked for: by the larger
       * view, or by a tile where there is no thumbnail.
       */
      picture: () => string;
      /** What a tile draws; absent where none could be made (the tile draws `picture`). */
      thumbnail?: ImageThumbnail;
      /** How many bytes the image has. */
      bytes: number;
    }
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

/**
 * A thumbnail from an image's bytes: decoded and scaled by the browser away from the main thread
 * (`createImageBitmap` from a `Blob`, which has no address), then drawn once on a canvas of the
 * tile's size in device pixels.
 */
export async function makeImageThumbnail(
  bytes: Uint8Array,
): Promise<ImageThumbnail | undefined> {
  const type = detectImageType(bytes);
  if (!type) return undefined;
  const full = await createImageBitmap(
    new Blob([bytes as Uint8Array<ArrayBuffer>], { type: IMAGE_MIME[type] }),
  );
  try {
    const fit = Math.min(1, THUMBNAIL_SIDE / Math.max(full.width, full.height));
    const width = Math.max(1, Math.round(full.width * fit));
    const height = Math.max(1, Math.round(full.height * fit));
    const scale = Math.min(3, Math.max(1, globalThis.devicePixelRatio || 1));
    const canvas = document.createElement("canvas");
    canvas.width = Math.min(full.width, Math.round(width * scale));
    canvas.height = Math.min(full.height, Math.round(height * scale));
    const small = await createImageBitmap(full, {
      resizeWidth: canvas.width,
      resizeHeight: canvas.height,
      resizeQuality: "medium",
    });
    try {
      const context = canvas.getContext("2d");
      if (!context) return undefined;
      context.drawImage(small, 0, 0, canvas.width, canvas.height);
    } finally {
      small.close();
    }
    return { canvas, width, height };
  } finally {
    full.close();
  }
}

/** Thumbnails where the page can make them: a browser with `createImageBitmap` and a canvas. */
function defaultThumbnailMaker(): ThumbnailMaker | undefined {
  return typeof createImageBitmap === "function" &&
    typeof document !== "undefined"
    ? makeImageThumbnail
    : undefined;
}

export function createImageCache({
  client,
  maxBytes = IMAGE_CACHE_BYTES,
  loadsAtOnce = IMAGE_LOADS_AT_ONCE,
  makeThumbnail = defaultThumbnailMaker(),
}: {
  client: SessionsClient;
  maxBytes?: number;
  loadsAtOnce?: number;
  /** Where none is given and none can be made, a tile draws the full picture. */
  makeThumbnail?: ThumbnailMaker;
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
    if (entry?.status !== "ready") return 0;
    const thumbnail = entry.thumbnail?.canvas;
    return (
      entry.bytes + (thumbnail ? thumbnail.width * thumbnail.height * 4 : 0)
    );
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

  /** What an answer of `attachment.get` makes of an image: its picture, and its thumbnail. */
  async function settle(
    attachment: { name?: unknown } | undefined,
    data: unknown,
  ): Promise<MessageImage> {
    const name =
      typeof attachment?.name === "string" ? attachment.name : undefined;
    const decoded = typeof data === "string" ? base64ToBytes(data) : undefined;
    const failed: MessageImage = {
      status: "failed",
      ...(name !== undefined ? { name } : {}),
    };
    // Drawn only from bytes the page holds, with the type they say they are.
    if (!decoded || !detectImageType(decoded) || name === undefined) {
      return failed;
    }
    let url: string | undefined;
    const ready = {
      status: "ready" as const,
      name,
      bytes: decoded.length,
      picture: () => (url ??= imageDataUrl(decoded) ?? ""),
    };
    if (!makeThumbnail) return ready;
    // Where the browser could not make one, the tile draws the full picture, as it would without.
    const thumbnail = await makeThumbnail(decoded).catch(() => undefined);
    return thumbnail ? { ...ready, thumbnail } : ready;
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
      // The thumbnail is made within the load's turn: at most `loadsAtOnce` pictures are decoded
      // at once.
      client
        .call("attachment.get", { id })
        .then(
          ({ attachment, data }) => settle(attachment, data),
          (): MessageImage => ({ status: "failed" }),
        )
        .then((entry) => {
          if (generation !== startedIn) return;
          inFlight -= 1;
          if (entries.has(id)) {
            put(id, entry);
            trim();
            notify();
          }
          pump();
        });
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
