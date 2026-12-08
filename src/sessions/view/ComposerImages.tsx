import { AlertCircle, ImageOff, Info, X } from "lucide-react";
import { Button } from "@/components/ui/button";
import type { T } from "@/data/i18n";
import { cn } from "@/lib/utils";
import { SessionSpinner } from "./StateMark";
import type { ComposerImage } from "./useComposerImages";

/** The chosen images as 56 px thumbnails above the text. Names are text only. */
export function ComposerImageRow({
  images,
  onRemove,
  t,
}: {
  images: readonly ComposerImage[];
  onRemove: (key: string) => void;
  t: T;
}) {
  if (images.length === 0) return null;
  return (
    <ul
      data-slot="composer-images"
      aria-label={t("sessions.images.toSend")}
      className="flex flex-wrap gap-2 px-3 pt-3"
    >
      {images.map((image) => {
        const failed = image.status === "failed";
        const busy =
          image.status === "checking" || image.status === "uploading";
        return (
          <li
            key={image.key}
            data-slot="composer-image"
            data-status={image.status}
            title={image.name}
            className="relative size-14 shrink-0"
          >
            <div
              className={cn(
                "flex size-14 items-center justify-center overflow-hidden rounded-md border border-border bg-muted",
                failed && "border-crit ring-1 ring-crit",
              )}
            >
              {image.url ? (
                <img
                  src={image.url}
                  alt={image.name}
                  draggable={false}
                  className={cn(
                    "size-full object-cover",
                    (failed || busy) && "opacity-50",
                  )}
                />
              ) : busy ? null : (
                <ImageOff
                  aria-hidden="true"
                  className="size-5 text-muted-foreground"
                />
              )}
            </div>
            {busy && (
              <span
                data-slot="composer-image-uploading"
                className="absolute inset-0 flex items-center justify-center"
              >
                <SessionSpinner className="size-4" />
                <span className="sr-only">
                  {t("sessions.images.adding", { name: image.name })}
                </span>
              </span>
            )}
            {failed && (
              <span
                data-slot="composer-image-failed"
                className="absolute bottom-1 left-1 flex rounded-full bg-background text-crit"
              >
                <AlertCircle aria-hidden="true" className="size-3.5" />
                <span className="sr-only">{image.error}</span>
              </span>
            )}
            <Button
              type="button"
              variant="outline"
              size="icon-xs"
              data-slot="composer-image-remove"
              aria-label={t("sessions.images.remove", { name: image.name })}
              onClick={() => onRemove(image.key)}
              className="absolute -top-2 -right-2 size-5 rounded-full bg-background shadow-none dark:bg-background"
            >
              <X aria-hidden="true" className="size-3" />
            </Button>
          </li>
        );
      })}
    </ul>
  );
}

/** Under the composer: each refused image's name and reason, and a note for the whole set. */
export function ComposerImageLines({
  images,
  notice,
  t,
}: {
  images: readonly ComposerImage[];
  notice?: string;
  t: T;
}) {
  const failed = images.filter((image) => image.status === "failed");
  if (failed.length === 0 && !notice) return null;
  return (
    <div className="mt-1.5 flex flex-col gap-0.5">
      {failed.length > 0 && (
        <ul
          role="alert"
          data-slot="composer-image-errors"
          className="flex flex-col gap-0.5"
        >
          {failed.map((image) => (
            <li
              key={image.key}
              data-slot="composer-image-error"
              className="flex items-start gap-1.5 text-xs text-crit"
            >
              <AlertCircle
                aria-hidden="true"
                className="mt-0.5 size-3.5 shrink-0"
              />
              <span className="min-w-0 break-words">
                {t("sessions.images.refusal", {
                  name: image.name,
                  reason: image.error ?? "",
                })}
              </span>
            </li>
          ))}
        </ul>
      )}
      {notice && (
        <p
          role="status"
          data-slot="composer-image-notice"
          className="flex items-start gap-1.5 text-xs text-muted-foreground"
        >
          <Info aria-hidden="true" className="mt-0.5 size-3.5 shrink-0" />
          <span className="min-w-0 break-words">{notice}</span>
        </p>
      )}
    </div>
  );
}
