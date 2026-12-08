import {
  useEffect,
  useLayoutEffect,
  useRef,
  type FormEvent,
  type KeyboardEvent,
  type ReactNode,
  type RefObject,
} from "react";
import { ArrowUp, Square } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Textarea } from "@/components/ui/textarea";
import { useI18n } from "@/data/i18n";
import {
  stepHistoryDown,
  stepHistoryUp,
  type HistorySession,
} from "../lib/history";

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
}: ComposerProps) {
  const { t } = useI18n();
  const internalRef = useRef<HTMLTextAreaElement | null>(null);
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

  const canSend = Boolean(value.trim()) && !disabled;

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

  return (
    <>
      <form
        onSubmit={handleSubmit}
        data-slot="composer"
        className="flex flex-col rounded-lg border border-input bg-control focus-within:border-ring focus-within:ring-[3px] focus-within:ring-ring/50"
      >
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
          placeholder={placeholder}
          className="max-h-[252px] min-h-10 resize-none overflow-y-auto border-0 bg-transparent px-3 pt-2.5 pb-1 text-sm shadow-none focus-visible:border-transparent focus-visible:ring-0 dark:bg-transparent"
        />
        <div className="flex items-center justify-between gap-2 px-2 pb-2 pt-1">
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
          </div>
        </div>
      </form>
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
