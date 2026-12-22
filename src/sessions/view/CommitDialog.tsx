import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type KeyboardEvent,
} from "react";
import type { CommitFile, CommitPreview } from "../../../shared/sessions";
import { RefreshCw } from "lucide-react";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Skeleton } from "@/components/ui/skeleton";
import { Textarea } from "@/components/ui/textarea";
import { useI18n } from "@/data/i18n";
import { cn } from "@/lib/utils";
import {
  COMMIT_SENTENCES,
  boxClick,
  canCommit,
  isLongCommitMessage,
} from "../lib/commit";
import { engineText } from "../lib/engine-text";
import { isImeKey } from "../lib/keys";
import { SCROLL_FOCUS_CLASS, useScrollFocus } from "../lib/use-scroll-focus";
import { liveWorktree } from "../lib/worktree";
import { useSessions, useSessionsStore } from "../store";
import {
  CommitFiles,
  CommitHooks,
  CommitWarnings,
  StagedDiff,
} from "./CommitParts";
import { useReturnFocus } from "./useReturnFocus";

type Look =
  | { status: "loading" }
  | { status: "ready"; preview: CommitPreview }
  | { status: "refused"; message: string };

const errorText = (error: unknown) =>
  error instanceof Error ? error.message : String(error);

/** ⌘Enter, or Ctrl+Enter off macOS. */
function isCommitKey(event: KeyboardEvent): boolean {
  return (
    event.key === "Enter" &&
    (event.metaKey || event.ctrlKey) &&
    !event.altKey &&
    !event.shiftKey &&
    !isImeKey(event)
  );
}

/**
 * A local commit from the Changes panel (desktop only). It looks first (`commit.preview`): the
 * branch and its warnings, who commits, every file git lists with a box that stages or unstages
 * it (`commit.stage`, each answer the new look), what is staged as a diff, and the hooks Relay
 * does not run. Commit sends the message as typed with the look's fingerprint (`commit.apply`);
 * when the files changed since, the engine refuses, the dialog says so and looks again. A refused
 * look offers "Check again".
 */
export function CommitDialog({
  threadId,
  open,
  onClose,
}: {
  threadId: string;
  open: boolean;
  /** `committed`: the commit was made, and the dialog closes for it. */
  onClose: (committed: boolean) => void;
}) {
  const [busy, setBusy] = useState(false);
  const committedRef = useRef(false);
  const focus = useReturnFocus();
  useEffect(() => {
    if (open) setBusy(false);
  }, [open]);
  return (
    <Dialog
      open={open}
      onOpenChange={(next) => {
        if (!next && !busy) onClose(false);
      }}
    >
      <DialogContent
        data-slot="commit-dialog"
        aria-describedby={undefined}
        onOpenAutoFocus={(event) => {
          committedRef.current = false;
          // The dialog holds the focus while it looks; the look takes it once it is drawn.
          event.preventDefault();
          (event.target as HTMLElement | null)?.focus?.();
        }}
        onEscapeKeyDown={(event) => {
          if (busy || isImeKey(event)) event.preventDefault();
        }}
        onCloseAutoFocus={(event) => {
          if (committedRef.current) {
            // The panel gives the focus to the line that says what was committed.
            event.preventDefault();
            return;
          }
          focus.restore(event);
        }}
        className="flex max-h-[min(88dvh,56rem)] flex-col sm:max-w-[min(720px,calc(100%-2rem))]"
      >
        {/* Mounted with the content: each opening looks again from the start. */}
        <CommitBody
          threadId={threadId}
          busy={busy}
          setBusy={setBusy}
          onCommitted={() => {
            committedRef.current = true;
            onClose(true);
          }}
          onCancel={() => onClose(false)}
        />
      </DialogContent>
    </Dialog>
  );
}

function CommitBody({
  threadId,
  busy,
  setBusy,
  onCommitted,
  onCancel,
}: {
  threadId: string;
  busy: boolean;
  setBusy: (busy: boolean) => void;
  onCommitted: () => void;
  onCancel: () => void;
}) {
  const { t, language } = useI18n();
  const store = useSessionsStore();
  const liveCopy = useSessions((s) => {
    const thread =
      s.threads.find((candidate) => candidate.id === threadId) ??
      (s.openThread?.id === threadId ? s.openThread.thread : undefined);
    return liveWorktree(thread) !== undefined;
  });
  const [look, setLook] = useState<Look>({ status: "loading" });
  /** A look asked for again while the last one stays shown (after C6). */
  const [reading, setReading] = useState(false);
  const [error, setError] = useState<string>();
  const [message, setMessage] = useState("");
  /** The last look asked for: an earlier one's answer is dropped. */
  const lookRef = useRef(0);
  const messageRef = useRef<HTMLTextAreaElement | null>(null);
  const firstBoxRef = useRef<HTMLInputElement | null>(null);
  const errorRef = useRef<HTMLParagraphElement | null>(null);
  const focusedRef = useRef(false);
  const scrollFocus = useScrollFocus<HTMLDivElement>();

  const lookAgain = useCallback(() => {
    const n = ++lookRef.current;
    setReading(true);
    store.previewCommit(threadId).then(
      (preview) => {
        if (n !== lookRef.current) return;
        setReading(false);
        setLook({ status: "ready", preview });
      },
      (failure: unknown) => {
        if (n !== lookRef.current) return;
        setReading(false);
        setError(undefined);
        setLook({ status: "refused", message: errorText(failure) });
      },
    );
  }, [store, threadId]);

  useEffect(() => {
    lookAgain();
    return () => {
      lookRef.current += 1;
    };
  }, [lookAgain]);

  const preview = look.status === "ready" ? look.preview : undefined;

  // The focus starts in the message when something is staged, else on the first box.
  useEffect(() => {
    if (!preview || focusedRef.current) return;
    focusedRef.current = true;
    const staged = preview.files.some((file) => file.staged !== undefined);
    const target =
      staged || !firstBoxRef.current ? messageRef.current : firstBoxRef.current;
    target?.focus?.();
  }, [preview]);

  useEffect(() => {
    if (error) errorRef.current?.scrollIntoView?.({ block: "nearest" });
  }, [error]);

  /** A refusal: said above the list; C6 looks again, so what is shown is what the engine has. */
  function refused(failure: unknown) {
    const text = errorText(failure);
    setError(text);
    if (text.trim() === COMMIT_SENTENCES.C6) lookAgain();
  }

  /** A call or a look in flight: every box and Commit wait for it. */
  const waiting = busy || reading;

  async function move(paths: string[], staged: boolean) {
    if (!preview || waiting) return;
    setBusy(true);
    setError(undefined);
    try {
      const next = await store.stageCommit(
        threadId,
        paths,
        staged,
        preview.fingerprint,
      );
      lookRef.current += 1;
      setLook({ status: "ready", preview: next });
    } catch (failure) {
      refused(failure);
    } finally {
      setBusy(false);
    }
  }

  function toggle(file: CommitFile) {
    const click = boxClick(file);
    if (click) void move(click.paths, click.staged);
  }

  const enabled = preview ? canCommit(preview.files, message, waiting) : false;
  /** Over 64 KB after cleanup: the engine would refuse it (C9), so it is said under the message. */
  const tooLong = useMemo(() => isLongCommitMessage(message), [message]);

  async function commit() {
    if (!preview || !enabled) return;
    setBusy(true);
    setError(undefined);
    try {
      await store.applyCommit(threadId, message, preview.fingerprint);
      setBusy(false);
      onCommitted();
    } catch (failure) {
      setBusy(false);
      refused(failure);
    }
  }

  const title = preview
    ? preview.branch !== undefined
      ? t("sessions.commit.title", { branch: preview.branch })
      : t("sessions.commit.titleDetached")
    : t("sessions.commit.titleDetached");

  return (
    <div
      className="flex min-h-0 flex-1 flex-col gap-3"
      onKeyDown={(event) => {
        if (!isCommitKey(event)) return;
        event.preventDefault();
        void commit();
      }}
    >
      <DialogHeader className="pr-8">
        <DialogTitle className="min-w-0 break-words">{title}</DialogTitle>
      </DialogHeader>

      {look.status === "loading" ? (
        <div
          aria-busy="true"
          data-slot="commit-loading"
          className="flex flex-col gap-1.5"
        >
          <span role="status" className="sr-only">
            {t("sessions.commit.loading")}
          </span>
          <Skeleton className="h-3.5 w-3/4" />
          <Skeleton className="h-3.5 w-1/2" />
          <Skeleton className="h-3.5 w-2/3" />
        </div>
      ) : look.status === "refused" ? (
        <div className="flex min-w-0 flex-col items-start gap-2">
          <p
            role="status"
            data-slot="commit-refused"
            className="max-w-full text-sm break-words text-crit"
          >
            {engineText(look.message, t, language)}
          </p>
          {/* Stays enabled while it looks, so it keeps the focus; a click then does nothing. */}
          <Button
            type="button"
            variant="outline"
            size="sm"
            data-slot="commit-check-again"
            aria-busy={reading || undefined}
            onClick={() => {
              if (!reading) lookAgain();
            }}
          >
            <RefreshCw
              aria-hidden="true"
              className={cn(reading && "motion-safe:animate-spin")}
            />
            {t("sessions.worktree.checkAgain")}
          </Button>
        </div>
      ) : (
        <div
          ref={scrollFocus}
          role="region"
          aria-label={title}
          data-slot="commit-look"
          className={cn(
            "-mx-1 flex min-h-0 flex-1 flex-col gap-3 overflow-y-auto px-1",
            SCROLL_FOCUS_CLASS,
          )}
        >
          <CommitWarnings preview={look.preview} liveCopy={liveCopy} t={t} />
          <p
            data-slot="commit-identity"
            className="text-xs break-words text-muted-foreground"
          >
            {t("sessions.commit.identity", {
              who: `${look.preview.identity.name} <${look.preview.identity.email}>`,
            })}
          </p>
          {error && (
            <p
              ref={errorRef}
              role="status"
              aria-live="polite"
              data-slot="commit-error"
              className="text-xs break-words text-crit"
            >
              {engineText(error, t, language)}
            </p>
          )}
          {look.preview.files.length === 0 ? (
            <p data-slot="commit-nothing" className="text-sm text-foreground">
              {t("sessions.commit.nothing")}
            </p>
          ) : (
            <>
              <CommitFiles
                files={look.preview.files}
                busy={waiting}
                onToggle={toggle}
                onToggleAll={(click) => void move(click.paths, click.staged)}
                firstBoxRef={(element) => {
                  firstBoxRef.current = element;
                }}
                t={t}
              />
              <StagedDiff preview={look.preview} t={t} />
            </>
          )}
          <CommitHooks hooks={look.preview.hooks} t={t} />
        </div>
      )}

      {look.status === "ready" && look.preview.files.length > 0 && (
        <div className="flex shrink-0 flex-col gap-1.5">
          <label
            htmlFor={`commit-message-${threadId}`}
            className="text-xs font-medium text-foreground"
          >
            {t("sessions.commit.message")}
          </label>
          <Textarea
            id={`commit-message-${threadId}`}
            ref={messageRef}
            data-slot="commit-message"
            value={message}
            required
            aria-keyshortcuts="Meta+Enter Control+Enter"
            aria-invalid={tooLong || undefined}
            aria-describedby={
              tooLong ? `commit-message-long-${threadId}` : undefined
            }
            spellCheck
            onChange={(event) => setMessage(event.target.value)}
            className="max-h-40 min-h-20 resize-none font-mono text-xs"
          />
          {tooLong && (
            <p
              id={`commit-message-long-${threadId}`}
              data-slot="commit-message-long"
              className="text-xs break-words text-crit"
            >
              {engineText(COMMIT_SENTENCES.C9, t, language)}
            </p>
          )}
        </div>
      )}

      <p data-slot="commit-note" className="text-xs text-muted-foreground">
        {t("sessions.commit.note")}
      </p>

      <DialogFooter>
        <Button
          type="button"
          variant="outline"
          disabled={busy}
          onClick={onCancel}
        >
          {t("sessions.cancel")}
        </Button>
        <Button
          type="button"
          data-slot="commit-confirm"
          disabled={!enabled}
          aria-keyshortcuts="Meta+Enter Control+Enter"
          onClick={() => void commit()}
        >
          {t("sessions.commit.confirm")}
        </Button>
      </DialogFooter>
    </div>
  );
}
