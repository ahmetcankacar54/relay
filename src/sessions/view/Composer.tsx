import {
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type ClipboardEvent,
  type DragEvent,
  type FormEvent,
  type KeyboardEvent,
  type ReactNode,
  type RefObject,
} from "react";
import { ArrowUp, Paperclip, Square } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Textarea } from "@/components/ui/textarea";
import { useI18n } from "@/data/i18n";
import { cn } from "@/lib/utils";
import { engineText } from "../lib/engine-text";
import {
  stepHistoryDown,
  stepHistoryUp,
  type HistorySession,
} from "../lib/history";
import { IMAGE_ACCEPT } from "../lib/images";
import { ComposerMenus } from "./ComposerMenus";

/** 10 lines of 16 px body text (24 px line-height), or 12 of the compact 14 px, plus padding. */
const MAX_TEXTAREA_PX = 252;

function setCaret(el: HTMLTextAreaElement, position: number): void {
  const clamped = Math.max(0, Math.min(position, el.value.length));
  try {
    if (typeof el.setSelectionRange === "function") {
      el.setSelectionRange(clamped, clamped);
    } else {
      el.selectionStart = clamped;
      el.selectionEnd = clamped;
    }
  } catch {
    // Non-selectable textarea or minimal test DOM.
  }
}

/**
 * The chips row scrolls sideways when it is wider than the composer. A 24 px fade marks each edge
 * with more beyond it, and a chip reached by Tab scrolls clear of the fade (`scroll-px-6`). The
 * 3 px of padding (taken back by the margin) keep a focused chip's ring inside the row.
 */
const CHIPS_ROW_CLASS = [
  // `relative`: a chip's screen-reader text (absolutely placed) stays inside the scroller.
  "group/chips relative -m-[3px] flex min-w-0 flex-1 items-center gap-1.5 overflow-x-auto p-[3px] scroll-px-6",
  "data-[more-end]:[mask-image:linear-gradient(to_right,black_calc(100%-24px),transparent)]",
  "data-[more-start]:[mask-image:linear-gradient(to_left,black_calc(100%-24px),transparent)]",
  "data-[more-start]:data-[more-end]:[mask-image:linear-gradient(to_right,transparent,black_24px,black_calc(100%-24px),transparent)]",
].join(" ");

function toggleAttribute(el: HTMLElement, name: string, on: boolean): void {
  if (on) el.setAttribute(name, "");
  else el.removeAttribute(name);
}

/** Marks the edges of the row that have more beyond them. */
function markChipEdges(row: HTMLElement): void {
  const hidden = row.scrollWidth - row.clientWidth;
  const scrolled = Math.abs(row.scrollLeft);
  toggleAttribute(row, "data-more-start", hidden > 1 && scrolled > 1);
  toggleAttribute(row, "data-more-end", hidden > 1 && hidden - scrolled > 1);
}

/**
 * Fits the chips row: when the chips are wider than the row, it is `data-compact` (the model chip
 * then says less, the access chip has no icon and no chip its arrow; all keep their whole name for
 * screen readers); then its edges are marked. Measured with everything shown each time, so the row
 * goes back as soon as it fits.
 */
function fitChipsRow(row: HTMLElement | null): void {
  if (!row || typeof row.scrollWidth !== "number") return;
  row.removeAttribute("data-compact");
  toggleAttribute(row, "data-compact", row.scrollWidth > row.clientWidth + 1);
  markChipEdges(row);
}

/** Keeps the chips row fitted after each render, on resize, and its fade on scroll. */
function useChipsRow(rowRef: RefObject<HTMLDivElement | null>): void {
  useLayoutEffect(() => fitChipsRow(rowRef.current));
  useEffect(() => {
    const row = rowRef.current;
    if (!row || typeof row.addEventListener !== "function") return;
    const onScroll = () => markChipEdges(row);
    // A chip reached by Tab comes into view clear of the fades (the row's scroll padding).
    const onFocus = (event: FocusEvent) => {
      const target = event.target as HTMLElement | null;
      if (
        target &&
        target !== row &&
        typeof target.scrollIntoView === "function"
      ) {
        target.scrollIntoView({ block: "nearest", inline: "nearest" });
      }
    };
    row.addEventListener("scroll", onScroll, { passive: true });
    row.addEventListener("focusin", onFocus);
    const observer =
      typeof ResizeObserver === "undefined"
        ? undefined
        : new ResizeObserver(() => fitChipsRow(row));
    observer?.observe(row);
    return () => {
      row.removeEventListener("scroll", onScroll);
      row.removeEventListener("focusin", onFocus);
      observer?.disconnect();
    };
  }, [rowRef]);
}

/** Images in the message: the paperclip, paste and drop, and what to show above and under the text. */
export interface ComposerAttach {
  /** The agent takes images; otherwise paste and drop only say it does not. */
  enabled: boolean;
  /** Files are being dragged over the page. */
  dragging: boolean;
  /** Images that go with the message: Send works without text. */
  count: number;
  /** Why Send waits (an image is still being added). */
  waitReason?: string;
  onFiles: (files: readonly File[]) => void;
  onPaste: (event: ClipboardEvent<HTMLTextAreaElement>) => void;
  /** The thumbnails, above the text. */
  above?: ReactNode;
  /** Their refusals and notes, under the composer. */
  below?: ReactNode;
}

function draggedFiles(event: DragEvent): boolean {
  const types = event.dataTransfer?.types;
  return Boolean(types && Array.from(types).includes("Files"));
}

export interface ComposerProps {
  id?: string;
  value: string;
  onChange: (next: string) => void;
  /** Called when Up/Down recalls a history entry or returns to the pre-history draft. */
  onHistoryChange?: (next: string) => void;
  onSend: () => void;
  onStop?: () => void;
  placeholder: string;
  disabled?: boolean;
  running?: boolean;
  sendVariant?: "default" | "outline";
  textareaRef?: RefObject<HTMLTextAreaElement | null>;
  chips?: ReactNode;
  /** Sent user messages for this thread, newest first (at most 50). */
  history?: readonly string[];
  /** Changes when switching threads so active history browsing resets. */
  historyKey?: string;
  /** Engine refusal or send error sentence shown directly under the composer. */
  error?: string;
  /** Images in the message; absent where the composer takes none. */
  attach?: ComposerAttach;
  /** One slim line above the chips row: a limit that is used up, or a sign-in that ended. */
  limitLine?: ReactNode;
  /** The account an open session runs as: beside Send, so it never scrolls away with the chips. */
  account?: ReactNode;
  /** Comments on lines that go with the message: Send works without text. */
  comments?: number;
  /** A wide window's size: smaller text and chips. Never on a phone, whose browser zooms the page
   * into a field with small text. */
  compact?: boolean;
}

/** How long a tap on a paperclip that opens nothing shows why. */
const EXPLAIN_MS = 4_000;

export function Composer({
  id = "sessions-composer",
  value,
  onChange,
  onHistoryChange,
  onSend,
  onStop,
  placeholder,
  disabled = false,
  running = false,
  sendVariant = "default",
  textareaRef,
  chips,
  history,
  historyKey,
  error,
  attach,
  limitLine,
  account,
  comments = 0,
  compact = false,
}: ComposerProps) {
  const { t, language } = useI18n();
  const internalRef = useRef<HTMLTextAreaElement | null>(null);
  const fileInputRef = useRef<HTMLInputElement | null>(null);
  const chipsRef = useRef<HTMLDivElement | null>(null);
  useChipsRow(chipsRef);
  const composingRef = useRef(false);
  const historySessionRef = useRef<HistorySession | null>(null);
  const lastRecalledRef = useRef<string | null>(null);
  const prevHistoryKeyRef = useRef<string | undefined>(historyKey);
  const pendingCaretRef = useRef<number | null>(null);
  const ref = textareaRef ?? internalRef;
  // A tap shows why the paperclip opens nothing: a touch screen has no hover to show it.
  const [explainAttach, setExplainAttach] = useState(false);
  useEffect(() => {
    if (!explainAttach) return;
    const timer = setTimeout(() => setExplainAttach(false), EXPLAIN_MS);
    return () => clearTimeout(timer);
  }, [explainAttach]);

  useEffect(() => {
    if (prevHistoryKeyRef.current !== historyKey) {
      prevHistoryKeyRef.current = historyKey;
      historySessionRef.current = null;
      lastRecalledRef.current = null;
      return;
    }
    if (
      historySessionRef.current !== null &&
      lastRecalledRef.current !== value
    ) {
      historySessionRef.current = null;
      lastRecalledRef.current = null;
    }
  }, [historyKey, value]);

  const waitReason = attach?.waitReason;
  const canSend =
    (Boolean(value.trim()) || (attach?.count ?? 0) > 0 || comments > 0) &&
    !disabled &&
    !waitReason;
  const showDropTarget = Boolean(attach?.dragging && attach.enabled);

  useLayoutEffect(() => {
    const el = ref.current;
    if (!el || !el.style) return;
    el.style.height = "auto";
    if (typeof el.scrollHeight === "number" && el.scrollHeight > 0) {
      el.style.height = `${Math.min(el.scrollHeight, MAX_TEXTAREA_PX)}px`;
    }
  }, [value, ref]);

  useLayoutEffect(() => {
    const caret = pendingCaretRef.current;
    if (caret === null) return;
    const el = ref.current;
    if (!el) return;
    pendingCaretRef.current = null;
    setCaret(el, caret);
  }, [value, ref]);

  function handleSubmit(event: FormEvent) {
    event.preventDefault();
    if (!canSend) return;
    onSend();
  }

  function handleKeyDown(event: KeyboardEvent<HTMLTextAreaElement>) {
    if (
      event.nativeEvent?.isComposing ||
      event.keyCode === 229 ||
      composingRef.current
    ) {
      return;
    }
    if (
      event.key === "Enter" &&
      !event.shiftKey &&
      !event.altKey &&
      !event.metaKey &&
      !event.ctrlKey
    ) {
      event.preventDefault();
      // A key that is held down sends nothing: it may have been pressed on what had the focus before.
      if (canSend && !event.repeat) onSend();
      return;
    }
    if (event.key === "Enter" && (event.metaKey || event.ctrlKey)) {
      event.preventDefault();
      if (canSend && !event.repeat) onSend();
      return;
    }

    if (
      (event.key === "ArrowUp" || event.key === "ArrowDown") &&
      !event.shiftKey &&
      !event.altKey &&
      !event.metaKey &&
      !event.ctrlKey
    ) {
      const target = event.currentTarget;
      const activeSession =
        prevHistoryKeyRef.current === historyKey &&
        (historySessionRef.current === null ||
          lastRecalledRef.current === value)
          ? historySessionRef.current
          : null;
      const step =
        event.key === "ArrowUp"
          ? history && history.length > 0
            ? stepHistoryUp({
                session: activeSession,
                value,
                history,
                selectionStart: target.selectionStart,
                selectionEnd: target.selectionEnd,
              })
            : undefined
          : stepHistoryDown({
              session: activeSession,
              value,
              selectionStart: target.selectionStart,
              selectionEnd: target.selectionEnd,
            });
      if (!step) return;
      event.preventDefault();
      historySessionRef.current = step.session;
      lastRecalledRef.current = step.session ? step.value : null;
      if (step.value !== value) {
        pendingCaretRef.current = step.caret;
        (onHistoryChange ?? onChange)(step.value);
      } else {
        setCaret(target, step.caret);
      }
    }
  }

  function handleDragOver(event: DragEvent<HTMLFormElement>) {
    if (!attach || !draggedFiles(event)) return;
    event.preventDefault();
    if (event.dataTransfer) {
      event.dataTransfer.dropEffect = attach.enabled ? "copy" : "none";
    }
  }

  function handleDrop(event: DragEvent<HTMLFormElement>) {
    if (!attach || !draggedFiles(event)) return;
    event.preventDefault();
    attach.onFiles(Array.from(event.dataTransfer.files));
  }

  return (
    <>
      <form
        onSubmit={handleSubmit}
        onDragOver={attach ? handleDragOver : undefined}
        onDrop={attach ? handleDrop : undefined}
        data-slot="composer"
        data-density={compact ? "compact" : undefined}
        data-drop-target={showDropTarget ? "" : undefined}
        className={cn(
          "@container/composer relative flex flex-col rounded-lg border border-input bg-control focus-within:border-ring focus-within:ring-[3px] focus-within:ring-ring/50",
          showDropTarget && "border-dashed border-ring",
        )}
      >
        {showDropTarget && (
          <div
            data-slot="composer-drop-hint"
            className="pointer-events-none absolute inset-0 z-10 flex items-center justify-center rounded-lg bg-control/90 text-sm text-muted-foreground"
          >
            {t("sessions.images.dropHere")}
          </div>
        )}
        {attach?.above}
        <label htmlFor={id} className="sr-only">
          {t("sessions.message")}
        </label>
        <Textarea
          ref={ref}
          id={id}
          rows={1}
          value={value}
          onChange={(event) => {
            historySessionRef.current = null;
            lastRecalledRef.current = null;
            onChange(event.target.value);
          }}
          onKeyDown={handleKeyDown}
          onCompositionStart={() => {
            composingRef.current = true;
          }}
          onCompositionEnd={() => {
            composingRef.current = false;
          }}
          onPaste={attach?.onPaste}
          placeholder={placeholder}
          className="max-h-[252px] min-h-10 resize-none overflow-y-auto border-0 bg-transparent px-3 pt-2.5 pb-1 text-base shadow-none focus-visible:border-transparent focus-visible:ring-0 dark:bg-transparent"
        />
        {limitLine}
        <div className="flex items-center justify-between gap-2 px-2 pb-2 pt-1">
          {attach && (
            <>
              <input
                ref={fileInputRef}
                type="file"
                accept={IMAGE_ACCEPT}
                multiple
                hidden
                tabIndex={-1}
                aria-hidden="true"
                data-slot="composer-file-input"
                onChange={(event) => {
                  const files = Array.from(event.target.files ?? []);
                  // The same file can be chosen again after it was removed.
                  event.target.value = "";
                  attach.onFiles(files);
                }}
              />
              {attach.enabled ? (
                <span className="shrink-0" title={t("sessions.images.attach")}>
                  <Button
                    type="button"
                    variant="ghost"
                    size="icon-sm"
                    data-slot="composer-attach"
                    aria-label={t("sessions.images.attach")}
                    onClick={() => fileInputRef.current?.click()}
                    // Tinted as the chips beside it are.
                    className="hover:bg-foreground/8 dark:hover:bg-foreground/8"
                  >
                    <Paperclip aria-hidden="true" className="size-4" />
                  </Button>
                </span>
              ) : (
                // The agent takes no images: the paperclip stays in the Tab order, opens nothing,
                // and says why: to screen readers as its description, on screen while it is
                // hovered or has the keyboard's focus, and for a few seconds after a tap.
                <span className="relative shrink-0">
                  <Button
                    type="button"
                    variant="ghost"
                    size="icon-sm"
                    data-slot="composer-attach"
                    aria-label={t("sessions.images.attach")}
                    aria-disabled="true"
                    aria-describedby={`${id}-attach-reason`}
                    onClick={(event) => {
                      event.preventDefault();
                      setExplainAttach(true);
                    }}
                    onBlur={() => setExplainAttach(false)}
                    className="peer opacity-50 hover:bg-transparent active:bg-transparent"
                  >
                    <Paperclip aria-hidden="true" className="size-4" />
                  </Button>
                  <span
                    id={`${id}-attach-reason`}
                    role="tooltip"
                    data-slot="composer-attach-reason"
                    className={cn(
                      "pointer-events-none absolute bottom-full left-0 z-20 mb-1.5 hidden w-max max-w-60 rounded-sm border bg-popover px-2 py-1 text-xs text-popover-foreground shadow-md peer-hover:block peer-focus-visible:block",
                      explainAttach && "block",
                    )}
                  >
                    {t("sessions.images.noImages")}
                  </span>
                </span>
              )}
            </>
          )}
          <div
            ref={chipsRef}
            data-slot="composer-chips"
            className={CHIPS_ROW_CLASS}
          >
            <ComposerMenus>{chips}</ComposerMenus>
          </div>
          {account}
          <div className="flex shrink-0 items-center gap-1.5">
            {running && onStop && (
              <Button
                type="button"
                variant="outline"
                size="icon-sm"
                onClick={onStop}
                aria-label={t("sessions.stop")}
                title={t("sessions.stop")}
                data-slot="composer-stop"
              >
                <Square aria-hidden="true" className="size-3 fill-current" />
              </Button>
            )}
            <span
              className="inline-flex"
              data-slot="composer-send-wrap"
              title={waitReason}
            >
              <Button
                type="submit"
                variant={sendVariant}
                size="icon-sm"
                disabled={!canSend}
                aria-label={t("sessions.send")}
                data-slot="composer-send"
              >
                <ArrowUp aria-hidden="true" className="size-4" />
              </Button>
            </span>
          </div>
        </div>
      </form>
      {attach?.below}
      {error && (
        <p
          role="alert"
          data-slot="composer-error"
          className="mt-1.5 break-words text-xs text-crit"
        >
          {engineText(error, t, language)}
        </p>
      )}
    </>
  );
}
