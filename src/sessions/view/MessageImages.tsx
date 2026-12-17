import {
  useCallback,
  useEffect,
  useRef,
  useState,
  useSyncExternalStore,
} from "react";
import { ImageOff } from "lucide-react";
import {
  Dialog,
  DialogContent,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Skeleton } from "@/components/ui/skeleton";
import { useI18n } from "@/data/i18n";
import { cn } from "@/lib/utils";
import { useSessionsStore, type MessageImage as Loaded } from "../store";
import type { ImageThumbnail } from "../store/images";
import { useReturnFocus } from "./useReturnFocus";

/** How far outside the view a message's images start loading, and are let go of beyond. */
const NEAR_VIEW_MARGIN = "400px 0px";

interface OpenedImage {
  id: string;
  name: string;
  url: string;
}

/** A sent message's images under its text, at up to 120 px; a click opens one larger. */
export function MessageImages({ ids }: { ids: readonly string[] }) {
  const { t } = useI18n();
  const store = useSessionsStore();
  const [opened, setOpened] = useState<OpenedImage>();
  const openedId = opened?.id;
  const focus = useReturnFocus();

  // The larger view holds its image too while it is open.
  useEffect(() => {
    if (openedId === undefined) return;
    return store.images.hold(openedId);
  }, [store, openedId]);

  if (ids.length === 0) return null;
  return (
    <>
      <ul
        data-slot="message-images"
        aria-label={t("sessions.images.inMessage")}
        className="flex max-w-[85%] flex-wrap justify-end gap-2"
      >
        {ids.map((id) => (
          <MessageImageTile key={id} id={id} onOpen={setOpened} />
        ))}
      </ul>
      <Dialog
        open={opened !== undefined}
        onOpenChange={(open) => {
          if (!open) setOpened(undefined);
        }}
      >
        {opened && (
          <DialogContent
            data-slot="image-dialog"
            aria-describedby={undefined}
            onCloseAutoFocus={focus.restore}
            showCloseButton={false}
            className="w-fit max-w-[calc(100vw-2rem)] sm:max-w-[calc(100vw-2rem)]"
          >
            <DialogHeader>
              <DialogTitle
                data-slot="image-dialog-name"
                className="min-w-0 truncate text-sm"
              >
                {opened.name}
              </DialogTitle>
            </DialogHeader>
            <img
              src={opened.url}
              alt={opened.name}
              data-slot="image-dialog-picture"
              className="mx-auto block h-auto max-h-[calc(100dvh-10rem)] w-auto max-w-full rounded-md object-contain"
            />
            <DialogFooter showCloseButton />
          </DialogContent>
        )}
      </Dialog>
    </>
  );
}

function MessageImageTile({
  id,
  onOpen,
}: {
  id: string;
  onOpen: (image: OpenedImage) => void;
}) {
  const { t } = useI18n();
  const store = useSessionsStore();
  const entry: Loaded | undefined = useSyncExternalStore(
    store.images.subscribe,
    () => store.images.get(id),
    () => store.images.get(id),
  );
  const ref = useRef<HTMLLIElement | null>(null);
  const [near, setNear] = useState(false);

  // Near the view or not, in both directions; where that cannot be watched, near at once.
  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    if (typeof IntersectionObserver === "undefined") {
      setNear(true);
      return;
    }
    const observer = new IntersectionObserver(
      (records) => {
        const last = records[records.length - 1];
        if (last) setNear(last.isIntersecting);
      },
      { rootMargin: NEAR_VIEW_MARGIN },
    );
    observer.observe(el);
    return () => observer.disconnect();
  }, []);

  // Held while near the view: the cache never drops an image in use.
  useEffect(() => {
    if (!near) return;
    return store.images.hold(id);
  }, [near, store, id]);

  /** The size the tile was drawn at, which its placeholder keeps when the picture is let go of. */
  const keepDrawnSize = useCallback(() => {
    const box = ref.current?.getBoundingClientRect();
    if (box) {
      store.images.setDrawnSize(id, {
        width: Math.round(box.width),
        height: Math.round(box.height),
      });
    }
  }, [store, id]);

  // Not drawn now: the placeholder keeps the size it was drawn at, so nothing moves.
  const drawn = store.images.drawnSize(id);
  const placeholderSize = drawn
    ? { width: drawn.width, height: drawn.height }
    : undefined;

  return (
    <li
      ref={ref}
      data-slot="message-image"
      data-status={entry?.status ?? "idle"}
    >
      {entry?.status === "ready" ? (
        <button
          type="button"
          data-slot="message-image-open"
          aria-label={t("sessions.images.open", { name: entry.name })}
          title={entry.name}
          onClick={() => onOpen({ id, name: entry.name, url: entry.picture() })}
          className="block overflow-hidden rounded-md border border-border bg-muted outline-none focus-visible:ring-[3px] focus-visible:ring-ring/50"
        >
          {entry.thumbnail ? (
            <Thumbnail thumbnail={entry.thumbnail} onDrawn={keepDrawnSize} />
          ) : (
            <img
              src={entry.picture()}
              alt={entry.name}
              draggable={false}
              data-slot="message-image-picture"
              onLoad={keepDrawnSize}
              className="block max-h-[120px] max-w-[120px] object-contain"
            />
          )}
        </button>
      ) : entry?.status === "failed" ? (
        <div
          role="img"
          aria-label={
            entry.name
              ? `${entry.name}: ${t("sessions.images.couldNotLoad")}`
              : t("sessions.images.couldNotLoad")
          }
          data-slot="message-image-failed"
          className="flex size-[120px] flex-col items-center justify-center gap-1 rounded-md border border-dashed border-border p-2 text-center text-2xs text-muted-foreground"
        >
          <ImageOff aria-hidden="true" className="size-4 shrink-0" />
          {entry.name && (
            <span className="w-full truncate font-medium text-foreground">
              {entry.name}
            </span>
          )}
          <span>{t("sessions.images.couldNotLoad")}</span>
        </div>
      ) : (
        // Far from the view the placeholder stays still: nothing on screen moves for it.
        <Skeleton
          data-slot="message-image-loading"
          data-near={near ? "true" : "false"}
          style={placeholderSize}
          className={cn(
            "rounded-md",
            !placeholderSize && "size-[120px]",
            !near && "animate-none",
          )}
        />
      )}
    </li>
  );
}

/**
 * A tile's picture: the image's thumbnail, made once and copied onto this canvas, drawn at its
 * size in CSS pixels. The button around it carries the image's name.
 */
function Thumbnail({
  thumbnail,
  onDrawn,
}: {
  thumbnail: ImageThumbnail;
  onDrawn: () => void;
}) {
  const ref = useRef<HTMLCanvasElement | null>(null);
  useEffect(() => {
    const canvas = ref.current;
    const context = canvas?.getContext("2d");
    if (!canvas || !context) return;
    context.clearRect(0, 0, canvas.width, canvas.height);
    context.drawImage(thumbnail.canvas, 0, 0);
    onDrawn();
  }, [thumbnail, onDrawn]);
  return (
    <canvas
      ref={ref}
      aria-hidden="true"
      data-slot="message-image-picture"
      width={thumbnail.canvas.width}
      height={thumbnail.canvas.height}
      style={{ width: thumbnail.width, height: thumbnail.height }}
      className="block"
    />
  );
}
