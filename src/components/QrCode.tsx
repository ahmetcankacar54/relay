import { useMemo } from "react";
import { encodeQr, qrToSvgPath } from "@/lib/qr";
import { cn } from "@/lib/utils";

/**
 * A QR code of `text`, drawn by the encoder in `src/lib/qr.ts`: dark modules on white in both
 * colour schemes (a scanner needs that contrast), with its quiet zone. Text too long for a QR
 * code draws nothing.
 */
export function QrCode({
  text,
  label,
  className,
}: {
  text: string;
  /** What the code holds, for screen readers. */
  label: string;
  className?: string;
}) {
  const drawn = useMemo(() => {
    try {
      return qrToSvgPath(encodeQr(text));
    } catch {
      return undefined;
    }
  }, [text]);
  if (!drawn) return null;
  return (
    <svg
      role="img"
      aria-label={label}
      data-slot="qr-code"
      viewBox={drawn.viewBox}
      shapeRendering="crispEdges"
      className={cn(
        "size-40 shrink-0 rounded-md border bg-qr-light",
        className,
      )}
    >
      <path d={drawn.path} className="fill-qr-dark" />
    </svg>
  );
}
