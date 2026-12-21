import { useEffect, useState } from "react";
import { Check, Copy } from "lucide-react";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { useI18n } from "@/data/i18n";
import { cn } from "@/lib/utils";
import { SCROLL_FOCUS_CLASS, useScrollFocus } from "../lib/use-scroll-focus";
import { useReturnFocus } from "./useReturnFocus";

/** How long "Copied" stays before Copy reads Copy again. */
const COPIED_MS = 2000;

/** A turn's reverse patch, made by `reverseTurn` (lib/reverse-patch.ts); `leftOut` names each
 * edited file it leaves out, because Relay cannot reverse its edits exactly. */
export interface ReversePatchTarget {
  turn: number;
  patch: string;
  leftOut: readonly string[];
}

/** Files named in one sentence: the list separator of the page's language. */
function fileList(files: readonly string[], language: string): string {
  return files.join(/^(ja|zh)/.test(language) ? "、" : ", ");
}

/**
 * One unified patch that reverses every edit the agent reported in a turn, the last first, for a
 * thread in its project's own folder. It is shown and copied; Relay applies nothing.
 */
export function ReversePatchDialog({
  target,
  onClose,
}: {
  /** The turn and its patch; the dialog is closed without one. */
  target: ReversePatchTarget | undefined;
  onClose: () => void;
}) {
  const { t, language } = useI18n();
  const focus = useReturnFocus();
  const scrollFocus = useScrollFocus<HTMLPreElement>();
  const [copied, setCopied] = useState(false);
  const [failed, setFailed] = useState(false);
  // While it fades out, the dialog keeps showing what it was opened for.
  const [kept, setKept] = useState(target);
  if (target !== undefined && target !== kept) setKept(target);
  const shown = target ?? kept;
  const patch = shown?.patch ?? "";
  const leftOut = shown?.leftOut ?? [];
  const files = fileList(leftOut, language);

  useEffect(() => {
    setCopied(false);
    setFailed(false);
  }, [target]);

  useEffect(() => {
    if (!copied) return;
    const timer = setTimeout(() => setCopied(false), COPIED_MS);
    return () => clearTimeout(timer);
  }, [copied]);

  function copy() {
    setFailed(false);
    const clipboard =
      typeof navigator === "undefined" ? undefined : navigator.clipboard;
    if (typeof clipboard?.writeText !== "function") {
      setFailed(true);
      return;
    }
    clipboard.writeText(patch).then(
      () => setCopied(true),
      () => setFailed(true),
    );
  }

  return (
    <Dialog
      open={Boolean(target)}
      onOpenChange={(open) => {
        if (!open) onClose();
      }}
    >
      <DialogContent
        data-slot="reverse-patch-dialog"
        onCloseAutoFocus={focus.restore}
        className="flex flex-col sm:max-w-[min(720px,calc(100%-2rem))]"
      >
        <DialogHeader className="pr-8">
          <DialogTitle>{t("sessions.reversePatch.title")}</DialogTitle>
          <DialogDescription>
            {t(
              leftOut.length > 0
                ? "sessions.reversePatch.descriptionSome"
                : "sessions.reversePatch.description",
              { turn: shown?.turn ?? 0 },
            )}
          </DialogDescription>
        </DialogHeader>

        <pre
          ref={scrollFocus}
          data-slot="reverse-patch-text"
          translate="no"
          aria-label={t("sessions.reversePatch.title")}
          className={cn(
            "max-h-[50dvh] min-h-0 overflow-auto rounded-sm border border-border bg-card p-3 font-mono text-xs leading-relaxed whitespace-pre text-foreground",
            SCROLL_FOCUS_CLASS,
          )}
        >
          {patch}
        </pre>

        {leftOut.length > 0 && (
          <p
            data-slot="reverse-patch-left-out"
            className="text-sm break-words text-foreground"
          >
            {t("sessions.reversePatch.leftOut", { files })}
          </p>
        )}

        <p
          data-slot="reverse-patch-note"
          className="rounded-sm border border-warn/35 bg-warn/8 px-3 py-2 text-xs text-warn-foreground"
        >
          {t("sessions.reversePatch.note")}
        </p>

        {failed && (
          <p
            role="status"
            aria-live="polite"
            data-slot="reverse-patch-error"
            className="text-xs break-words text-crit"
          >
            {t("sessions.reversePatch.copyFailed")}
          </p>
        )}

        <DialogFooter>
          <Button type="button" variant="outline" onClick={onClose}>
            {t("common.close")}
          </Button>
          <Button type="button" data-slot="reverse-patch-copy" onClick={copy}>
            {copied ? (
              <Check aria-hidden="true" />
            ) : (
              <Copy aria-hidden="true" />
            )}
            <span>{copied ? t("sessions.copied") : t("sessions.copy")}</span>
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
