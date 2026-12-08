import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ClipboardEvent,
} from "react";
import type { Capabilities } from "../../../shared/sessions";
import type { T } from "@/data/i18n";
import {
  IMAGES_PER_MESSAGE,
  agentImageLimit,
  checkImage,
  checkImageSize,
  imageDataUrl,
  imageLabel,
  megabytes,
  wholeNumber,
  type ImageRefusal,
} from "../lib/images";
import type { SessionsStore } from "../store";

/** At most this many images go up at once (the engine answers a third with `busy`). */
const MAX_UPLOADS = 2;

/** An image that passed the page's checks takes one of the five places. */
const TAKES_A_PLACE: ReadonlySet<string> = new Set([
  "held",
  "uploading",
  "ready",
]);
/** An image the message must wait for. */
const BUSY: ReadonlySet<string> = new Set(["checking", "uploading"]);

export type ComposerImageStatus =
  /** Being read and checked; it takes no place yet. */
  | "checking"
  /** Being added to the thread. */
  | "uploading"
  /** Read and checked, waiting for the thread a new session creates. */
  | "held"
  /** Added to the thread, unsent. */
  | "ready"
  /** Refused, by the page or by the engine. */
  | "failed";

export interface ComposerImage {
  key: string;
  /** A label only, shown as text. */
  name: string;
  status: ComposerImageStatus;
  /** A `data:` address built from the chosen bytes, once their type is known. */
  url?: string;
  attachmentId?: string;
  /** Why it was refused. */
  error?: string;
}

/** What the thread actions need from the images of the composer. */
export interface ThreadImagesBridge {
  /** The ids of the images added to the open thread. */
  readyIds(): string[];
  /** How many images would go with the message. */
  count(): number;
  /** The text a message of images only carries. */
  imageOnlyText: string;
  /** Why the message must wait: an image is still being added. */
  waitReason(): string | undefined;
  /** A message with these images was accepted: the row empties. */
  sent(ids: readonly string[]): void;
  /** A new session's thread exists: its held images are added to it. */
  uploadInto(threadId: string): Promise<{ ids: string[]; failed: boolean }>;
}

export function imageRefusalText(
  refusal: ImageRefusal,
  t: T,
  language: string,
): string {
  switch (refusal.kind) {
    case "type":
      return t("sessions.images.refusedType");
    case "header":
      return t("sessions.images.refusedHeader");
    case "size":
      return t("sessions.images.refusedSize", {
        size: megabytes(refusal.limit, language),
      });
    case "agent-size":
      return t("sessions.images.refusedAgentSize", {
        size: megabytes(refusal.limit, language),
      });
    case "side":
      return t("sessions.images.refusedSide", {
        max: wholeNumber(refusal.limit, language),
      });
    case "pixels":
      return t("sessions.images.refusedPixels", {
        max: wholeNumber(refusal.limit, language),
      });
    case "animated":
      return t("sessions.images.refusedAnimated");
    case "count":
      return t("sessions.images.refusedCount", {
        max: wholeNumber(refusal.limit, language),
      });
    case "no-images":
      return t("sessions.images.noImages");
  }
}

const errorText = (error: unknown) =>
  error instanceof Error ? error.message : String(error);

function hasFiles(event: DragEvent): boolean {
  const types = event.dataTransfer?.types;
  return Boolean(types && Array.from(types).includes("Files"));
}

export interface UseComposerImagesParams {
  store: SessionsStore;
  /** The open thread; none in a new session, where images are held until it exists. */
  threadId: string | undefined;
  /** The capabilities of the thread's agent, or of the agent a new session would use. */
  capabilities: Capabilities | undefined;
  t: T;
  language: string;
  /** An engine refusal in the page's own words where it has them. */
  describeError?: (message: string) => string;
}

/**
 * The images of the composer: chosen, pasted or dropped, checked here, added to the thread, sent
 * with the next message. They are not kept in a draft: leaving the thread removes them.
 */
export function useComposerImages({
  store,
  threadId,
  capabilities,
  t,
  language,
  describeError,
}: UseComposerImagesParams) {
  const [images, setImages] = useState<ComposerImage[]>([]);
  const [notice, setNotice] = useState<string>();
  const [dragging, setDragging] = useState(false);

  const imagesRef = useRef<ComposerImage[]>([]);
  const bytesRef = useRef(new Map<string, Uint8Array>());
  const readsRef = useRef(new Map<string, Promise<void>>());
  const queueRef = useRef<
    Array<{ key: string; threadId: string; done: () => void }>
  >([]);
  const activeRef = useRef(0);
  const seqRef = useRef(0);
  /** Files are decided one after another, in the order they were chosen. */
  const chainRef = useRef<Promise<void>>(Promise.resolve());
  /** The thread the images belong to; a new session's are claimed by the thread it creates. */
  const ownerRef = useRef<string | undefined>(threadId);

  const limit = agentImageLimit(capabilities);
  const limitRef = useRef(limit);
  limitRef.current = limit;
  const describeRef = useRef(describeError);
  describeRef.current = describeError;
  const tRef = useRef({ t, language });
  tRef.current = { t, language };

  const refusal = useCallback(
    (kind: ImageRefusal) =>
      imageRefusalText(kind, tRef.current.t, tRef.current.language),
    [],
  );

  const commit = useCallback((next: ComposerImage[]) => {
    imagesRef.current = next;
    setImages(next);
  }, []);

  const patch = useCallback(
    (key: string, change: Partial<ComposerImage>) => {
      if (!imagesRef.current.some((image) => image.key === key)) return;
      commit(
        imagesRef.current.map((image) =>
          image.key === key ? { ...image, ...change } : image,
        ),
      );
    },
    [commit],
  );

  const removeRemote = useCallback(
    (id: string) => {
      store.client.call("attachment.remove", { id }).catch(() => {});
    },
    [store],
  );

  const pump = useCallback(() => {
    while (activeRef.current < MAX_UPLOADS && queueRef.current.length > 0) {
      const job = queueRef.current.shift()!;
      const bytes = bytesRef.current.get(job.key);
      const image = imagesRef.current.find((each) => each.key === job.key);
      if (!bytes || !image) {
        job.done();
        continue;
      }
      activeRef.current += 1;
      store.client
        .addAttachment(job.threadId, { name: image.name, bytes })
        .then(
          (attachment) => {
            const kept =
              ownerRef.current === job.threadId &&
              imagesRef.current.some((each) => each.key === job.key);
            if (!kept) {
              // Removed, or the thread was left, while it went up.
              removeRemote(attachment.id);
              return;
            }
            bytesRef.current.delete(job.key);
            patch(job.key, { status: "ready", attachmentId: attachment.id });
          },
          (error: unknown) => {
            if (ownerRef.current !== job.threadId) return;
            const message = errorText(error);
            patch(job.key, {
              status: "failed",
              error: describeRef.current?.(message) ?? message,
            });
          },
        )
        .finally(() => {
          activeRef.current -= 1;
          job.done();
          pump();
        });
    }
  }, [store, patch, removeRemote]);

  const enqueue = useCallback(
    (key: string, owner: string) =>
      new Promise<void>((done) => {
        queueRef.current.push({ key, threadId: owner, done });
        pump();
      }),
    [pump],
  );

  /**
   * Decides one checked file, in the order the files were chosen: a refused one is shown with its
   * reason and takes no place; a valid one takes a place if one is free, or is left out with a note.
   */
  const decide = useCallback(
    async (
      key: string,
      reading: Promise<ArrayBuffer>,
      owner: string | undefined,
    ) => {
      let bytes: Uint8Array;
      try {
        bytes = new Uint8Array(await reading);
      } catch {
        patch(key, { status: "failed", error: refusal({ kind: "header" }) });
        return;
      }
      if (!imagesRef.current.some((image) => image.key === key)) return;
      const check = checkImage(bytes, limitRef.current);
      if (!check.ok) {
        patch(key, { status: "failed", error: refusal(check.refusal) });
        return;
      }
      const taken = imagesRef.current.filter((image) =>
        TAKES_A_PLACE.has(image.status),
      ).length;
      if (taken >= IMAGES_PER_MESSAGE) {
        commit(imagesRef.current.filter((image) => image.key !== key));
        setNotice(refusal({ kind: "count", limit: IMAGES_PER_MESSAGE }));
        return;
      }
      bytesRef.current.set(key, bytes);
      if (owner === undefined || ownerRef.current !== owner) {
        patch(key, { status: "held", url: imageDataUrl(bytes) });
        return;
      }
      patch(key, { status: "uploading", url: imageDataUrl(bytes) });
      // The upload goes on its own; the next file's turn does not wait for it.
      void enqueue(key, owner);
    },
    [commit, enqueue, patch, refusal],
  );

  const addFiles = useCallback(
    (files: readonly File[]) => {
      if (files.length === 0) return;
      if (limitRef.current <= 0) {
        setNotice(refusal({ kind: "no-images" }));
        return;
      }
      setNotice(undefined);
      const owner = ownerRef.current;
      const added: ComposerImage[] = [];
      const reads: Array<[string, Promise<ArrayBuffer>]> = [];
      for (const file of files) {
        seqRef.current += 1;
        const key = `image-${seqRef.current}`;
        const name = imageLabel(
          file.name,
          tRef.current.t("sessions.images.unnamed"),
        );
        // A file too large is refused before it is read.
        const sized = checkImageSize(file.size, limitRef.current);
        if (sized) {
          added.push({ key, name, status: "failed", error: refusal(sized) });
          continue;
        }
        added.push({ key, name, status: "checking" });
        reads.push([key, file.arrayBuffer()]);
      }
      commit([...imagesRef.current, ...added]);
      for (const [key, reading] of reads) {
        // The files are read at once; each is decided after the ones chosen before it.
        const decided = chainRef.current
          .then(() => decide(key, reading, owner))
          .finally(() => {
            readsRef.current.delete(key);
          });
        chainRef.current = decided.catch(() => {});
        readsRef.current.set(key, decided);
      }
    },
    [commit, decide, refusal],
  );

  const remove = useCallback(
    (key: string) => {
      const image = imagesRef.current.find((each) => each.key === key);
      if (!image) return;
      if (image.status === "ready" && image.attachmentId) {
        removeRemote(image.attachmentId);
      }
      bytesRef.current.delete(key);
      commit(imagesRef.current.filter((each) => each.key !== key));
      setNotice(undefined);
    },
    [commit, removeRemote],
  );

  /** Lets go of every image; those added to the thread are removed from it. */
  const discard = useCallback(() => {
    for (const image of imagesRef.current) {
      if (image.status === "ready" && image.attachmentId) {
        removeRemote(image.attachmentId);
      }
    }
    for (const job of queueRef.current.splice(0)) job.done();
    bytesRef.current.clear();
    commit([]);
    setNotice(undefined);
  }, [commit, removeRemote]);

  // Leaving the thread (or the new session) asks nothing and removes its images.
  useEffect(() => {
    if (ownerRef.current === threadId) return;
    discard();
    ownerRef.current = threadId;
  }, [threadId, discard]);

  // Leaving the page does the same.
  useEffect(() => {
    return () => {
      for (const image of imagesRef.current) {
        if (image.status === "ready" && image.attachmentId) {
          removeRemote(image.attachmentId);
        }
      }
      imagesRef.current = [];
    };
  }, [removeRemote]);

  // While files are dragged over the page the composer says where to drop them. (A drop anywhere
  // else is cancelled for the whole window: src/lib/file-drop-guard.ts.)
  useEffect(() => {
    if (typeof window === "undefined") return;
    let depth = 0;
    const enter = (event: DragEvent) => {
      if (!hasFiles(event)) return;
      depth += 1;
      setDragging(true);
    };
    const leave = (event: DragEvent) => {
      if (!hasFiles(event)) return;
      depth = Math.max(0, depth - 1);
      if (depth === 0) setDragging(false);
    };
    const end = () => {
      depth = 0;
      setDragging(false);
    };
    window.addEventListener("dragenter", enter);
    window.addEventListener("dragleave", leave);
    window.addEventListener("drop", end);
    window.addEventListener("dragend", end);
    return () => {
      window.removeEventListener("dragenter", enter);
      window.removeEventListener("dragleave", leave);
      window.removeEventListener("drop", end);
      window.removeEventListener("dragend", end);
    };
  }, []);

  /** Images pasted into the text; text on the clipboard wins over a picture of it. */
  const handlePaste = useCallback(
    (event: ClipboardEvent<HTMLTextAreaElement>) => {
      const data = event.clipboardData;
      const files = data?.files ? Array.from(data.files) : [];
      if (files.length === 0 || data.getData("text/plain")) return;
      event.preventDefault();
      addFiles(files);
    },
    [addFiles],
  );

  const uploading = images.some((image) => BUSY.has(image.status));
  const waitText = t("sessions.images.waitForUpload");

  const bridge = useMemo<ThreadImagesBridge>(
    () => ({
      readyIds: () =>
        imagesRef.current.flatMap((image) =>
          image.status === "ready" && image.attachmentId
            ? [image.attachmentId]
            : [],
        ),
      count: () =>
        imagesRef.current.filter((image) => image.status !== "failed").length,
      imageOnlyText: t("sessions.images.imageOnly"),
      waitReason: () =>
        imagesRef.current.some((image) => BUSY.has(image.status))
          ? waitText
          : undefined,
      sent: (ids) => {
        // Images chosen while the message went out stay for the next one.
        for (const key of [...bytesRef.current.keys()]) {
          if (
            !imagesRef.current.some(
              (image) => image.key === key && BUSY.has(image.status),
            )
          ) {
            bytesRef.current.delete(key);
          }
        }
        commit(
          imagesRef.current.filter(
            (image) =>
              BUSY.has(image.status) ||
              (image.status === "ready" &&
                image.attachmentId !== undefined &&
                !ids.includes(image.attachmentId)),
          ),
        );
        setNotice(undefined);
      },
      uploadInto: async (owner) => {
        ownerRef.current = owner;
        await Promise.all([...readsRef.current.values()]);
        const held = imagesRef.current
          .filter((image) => image.status === "held")
          .map((image) => image.key);
        commit(
          imagesRef.current.map((image) =>
            held.includes(image.key)
              ? { ...image, status: "uploading" as const }
              : image,
          ),
        );
        await Promise.all(held.map((key) => enqueue(key, owner)));
        const now = imagesRef.current;
        return {
          ids: now.flatMap((image) =>
            image.status === "ready" && image.attachmentId
              ? [image.attachmentId]
              : [],
          ),
          failed: now.some(
            (image) => held.includes(image.key) && image.status === "failed",
          ),
        };
      },
    }),
    [t, waitText, commit, enqueue],
  );

  return {
    images,
    /** Whether this agent takes images at all. */
    enabled: limit > 0,
    notice,
    dragging,
    uploading,
    waitReason: uploading ? waitText : undefined,
    /** Images that would go with the message (not the refused ones). */
    count: images.filter((image) => image.status !== "failed").length,
    addFiles,
    remove,
    handlePaste,
    bridge,
  };
}

export type ComposerImagesState = ReturnType<typeof useComposerImages>;
