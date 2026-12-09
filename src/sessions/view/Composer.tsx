import {
  useEffect,
  useLayoutEffect,
  useRef,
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
import {
  stepHistoryDown,
  stepHistoryUp,
  type HistorySession,
} from "../lib/history";
import { IMAGE_ACCEPT } from "../lib/images";

/** 10 lines of 16 px body text (24 px line-height) plus vertical padding. */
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
  /** One slim line above the chips row (the thread's limit running low, or its sign-in ended). */
  limitLine?: ReactNode;
}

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
}: ComposerProps) {
  const { t } = useI18n();
  const internalRef = useRef<HTMLTextAreaElement | null>(null);
  const fileInputRef = useRef<HTMLInputElement | null>(null);
  const composingRef = useRef(false);
  const historySessionRef = useRef<HistorySession | null>(null);
  const lastRecalledRef = useRef<string | null>(null);
  const prevHistoryKeyRef = useRef<string | undefined>(historyKey);
  const pendingCaretRef = useRef<number | null>(null);
  const ref = textareaRef ?? internalRef;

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
    (Boolean(value.trim()) || (attach?.count ?? 0) > 0) &&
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
      if (canSend) onSend();
      return;
    }
    if (event.key === "Enter" && (event.metaKey || event.ctrlKey)) {
      event.preventDefault();
      if (canSend) onSend();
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
        data-drop-target={showDropTarget ? "" : undefined}
        className={cn(
          "relative flex flex-col rounded-lg border border-input bg-control focus-within:border-ring focus-within:ring-[3px] focus-within:ring-ring/50",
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
          className="max-h-[252px] min-h-10 resize-none overflow-y-auto border-0 bg-transparent px-3 pt-2.5 pb-1 text-sm shadow-none focus-visible:border-transparent focus-visible:ring-0 dark:bg-transparent"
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
              <span
                className="shrink-0"
                title={
                  attach.enabled
                    ? t("sessions.images.attach")
                    : t("sessions.images.noImages")
                }
              >
                <Button
                  type="button"
                  variant="ghost"
                  size="icon-sm"
                  data-slot="composer-attach"
                  aria-label={t("sessions.images.attach")}
                  disabled={!attach.enabled}
                  onClick={() => fileInputRef.current?.click()}
                >
                  <Paperclip aria-hidden="true" className="size-4" />
                </Button>
              </span>
            </>
          )}
          <div
            data-slot="composer-chips"
            className="flex min-w-0 flex-1 items-center gap-1.5 overflow-x-auto"
          >
            {chips}
          </div>
          <div className="flex shrink-0 items-center gap-1.5">
            {running && onStop && (
              <Button
                type="button"
                variant="outline"
                size="sm"
                onClick={onStop}
                data-slot="composer-stop"
              >
                <Square aria-hidden="true" className="size-3 fill-current" />
                <span>{t("sessions.stop")}</span>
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
          {error}
        </p>
      )}
    </>
  );
}
