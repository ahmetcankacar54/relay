import { useEffect, useId, useRef, type KeyboardEvent } from "react";
import type {
  ExternalSession,
  Project,
  Thread,
} from "../../../shared/sessions";
import { SearchIcon } from "@/components/icons";
import { ProviderLogo } from "@/components/ProviderLogo";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Skeleton } from "@/components/ui/skeleton";
import { useI18n, type T } from "@/data/i18n";
import { cn } from "@/lib/utils";
import { engineText } from "../lib/engine-text";
import { formatDisplayPath } from "../lib/paths";
import { formatShortRelativeTime } from "../lib/threads";
import { EmptyState } from "./EmptyState";
import { agentLabel } from "./labels";
import { SessionSpinner } from "./StateMark";
import { useReturnFocus } from "./useReturnFocus";
import {
  EXTERNAL_PER_AGENT,
  externalSessionKey,
  useContinueSession,
} from "./useContinueSession";

/** The folder under the title is cut in the middle past this many characters. */
const FOLDER_MAX_CHARS = 44;
const MINUTE_MS = 60_000;

export interface ContinueSessionDialogProps {
  /** The project to list conversations for; `undefined` closes the dialog. */
  project: Project | undefined;
  homeDir?: string;
  onClose: () => void;
  /** A thread was opened: the imported one, or the one a conversation already is. */
  onOpened: (thread: Thread | undefined) => void;
}

/** "5m ago · Personal": when it was last used and, for Claude, the account. */
function metaLine(session: ExternalSession, nowMs: number, t: T): string {
  const time =
    nowMs - session.updatedAt < MINUTE_MS
      ? t("sessions.timeNow")
      : t("sessions.elsewhere.ago", {
          time: formatShortRelativeTime(session.updatedAt, nowMs, t),
        });
  return session.agent === "claude" && session.accountName
    ? `${time} · ${session.accountName}`
    : time;
}

/**
 * Lists the conversations the agents keep for a project's folder and continues one here: a
 * search by title, one row per conversation, Up and Down to move, Enter to choose. One that is
 * already a thread opens that thread; one that looks open in another program asks first.
 */
export function ContinueSessionDialog({
  project,
  homeDir,
  onClose,
  onOpened,
}: ContinueSessionDialogProps) {
  const { t, language } = useI18n();
  const state = useContinueSession({ project, language, onOpened });
  const listboxId = useId();
  const searchRef = useRef<HTMLInputElement | null>(null);
  const focus = useReturnFocus();
  const cancelRef = useRef<HTMLButtonElement | null>(null);
  const rowRefs = useRef(new Map<number, HTMLButtonElement>());
  const busy = state.importingKey !== undefined;
  const nowMs = Date.now();

  // Keep the active row in view inside the list's own scroller.
  useEffect(() => {
    rowRefs.current
      .get(state.activeIndex)
      ?.scrollIntoView?.({ block: "nearest" });
  }, [state.activeIndex]);

  // Focus follows the step: Cancel on the confirm, the search field on the list (again once an
  // import that was refused lets go of it).
  const confirming = state.confirming;
  useEffect(() => {
    if (confirming) cancelRef.current?.focus();
    else if (!busy) searchRef.current?.focus();
  }, [confirming, busy]);

  function handleSearchKeyDown(event: KeyboardEvent<HTMLInputElement>) {
    const moves: Record<string, "next" | "previous" | "first" | "last"> = {
      ArrowDown: "next",
      ArrowUp: "previous",
      PageDown: "last",
      PageUp: "first",
    };
    const to = moves[event.key];
    if (to) {
      event.preventDefault();
      state.move(to);
      return;
    }
    if (event.key === "Enter" && !event.nativeEvent.isComposing) {
      event.preventDefault();
      state.choose(state.rows[state.activeIndex]);
    }
  }

  const folder = project
    ? formatDisplayPath(project.path, undefined, homeDir, FOLDER_MAX_CHARS)
    : undefined;
  /** Whether the list of sessions is on screen: the field controls it only then. */
  const listShown =
    state.status !== "loading" &&
    state.status !== "error" &&
    state.rows.length > 0;
  const activeOptionId =
    listShown && state.activeIndex >= 0
      ? `${listboxId}-${state.activeIndex}`
      : undefined;

  return (
    <Dialog
      open={project !== undefined}
      onOpenChange={(open) => {
        if (!open) onClose();
      }}
    >
      <DialogContent
        data-slot="continue-dialog"
        onEscapeKeyDown={(event) => {
          // Esc on the confirm goes back to the list, not out of the dialog.
          if (state.confirming) {
            event.preventDefault();
            state.cancelConfirm();
          }
        }}
        onOpenAutoFocus={(event) => {
          event.preventDefault();
          searchRef.current?.focus();
        }}
        onCloseAutoFocus={focus.restore}
        className="flex max-h-[min(40rem,calc(100dvh-2rem))] w-full max-w-[calc(100%-1rem)] flex-col gap-3 overflow-hidden sm:max-w-[calc(100%-1rem)] min-[720px]:w-[560px]"
      >
        <DialogHeader className="min-w-0 pr-8">
          <DialogTitle className="text-base">
            {t("sessions.elsewhere.title")}
          </DialogTitle>
          <DialogDescription
            data-slot="continue-project"
            className="flex min-w-0 items-baseline gap-1.5 text-xs"
          >
            <span className="shrink-0 font-medium">{project?.name}</span>
            <span
              data-slot="continue-folder"
              title={folder?.tooltip ?? folder?.full}
              className="min-w-0 truncate"
            >
              {folder?.display}
            </span>
          </DialogDescription>
        </DialogHeader>

        {confirming ? (
          <div data-slot="continue-confirm" className="flex flex-col gap-3">
            <p className="text-sm text-foreground">
              {t("sessions.elsewhere.liveConfirm")}
            </p>
            <div className="flex min-w-0 items-start gap-2.5 rounded-sm border border-border bg-muted px-3 py-2">
              <span className="mt-0.5 shrink-0">
                <ProviderLogo provider={confirming.agent} size="lg" />
              </span>
              <span className="line-clamp-2 min-w-0 text-xs break-words text-foreground">
                {confirming.title || t("sessions.untitled")}
              </span>
            </div>
            <DialogFooter>
              <Button
                ref={cancelRef}
                type="button"
                variant="outline"
                data-slot="continue-confirm-cancel"
                onClick={state.cancelConfirm}
              >
                {t("sessions.cancel")}
              </Button>
              <Button
                type="button"
                data-slot="continue-confirm-accept"
                onClick={state.confirm}
              >
                {t("sessions.elsewhere.continueHere")}
              </Button>
            </DialogFooter>
          </div>
        ) : (
          <>
            <div className="relative shrink-0">
              <SearchIcon
                aria-hidden="true"
                className="pointer-events-none absolute top-1/2 left-2.5 size-3.5 -translate-y-1/2 text-muted-foreground"
              />
              <Input
                ref={searchRef}
                type="search"
                role="combobox"
                aria-expanded={listShown}
                aria-controls={listShown ? listboxId : undefined}
                aria-activedescendant={activeOptionId}
                aria-label={t("sessions.elsewhere.search")}
                placeholder={t("sessions.elsewhere.search")}
                value={state.query}
                disabled={busy}
                onChange={(event) => state.setQuery(event.target.value)}
                onKeyDown={handleSearchKeyDown}
                data-slot="continue-search"
                className="h-8 pl-8 pr-2 text-xs shadow-none"
              />
            </div>

            {/* `relative`: the rows' screen-reader text is placed in the list, not in the
                dialog, which would otherwise hold (and could be scrolled to) the list's height. */}
            <div
              data-slot="continue-scroller"
              className="relative -mx-1 min-h-0 flex-1 overflow-y-auto px-1"
            >
              {state.status === "loading" ? (
                <div
                  aria-busy="true"
                  data-slot="continue-loading"
                  className="flex flex-col gap-1"
                >
                  {[0, 1, 2].map((n) => (
                    <div
                      key={n}
                      data-slot="continue-skeleton"
                      className="flex items-start gap-2.5 px-2.5 py-2"
                    >
                      <Skeleton className="size-4 shrink-0 rounded-sm" />
                      <div className="flex min-w-0 flex-1 flex-col gap-1.5">
                        <Skeleton className="h-3.5 w-3/4" />
                        <Skeleton className="h-3 w-1/3" />
                      </div>
                    </div>
                  ))}
                </div>
              ) : state.status === "error" ? (
                <div
                  data-slot="continue-error"
                  className="flex flex-col items-center gap-2 px-3 py-6 text-center"
                >
                  <p className="text-xs text-muted-foreground">
                    {t("sessions.elsewhere.loadFailed")}
                  </p>
                  <Button
                    type="button"
                    variant="outline"
                    size="xs"
                    data-slot="continue-retry"
                    onClick={state.retry}
                  >
                    {t("sessions.retry")}
                  </Button>
                </div>
              ) : state.sessions.length === 0 ? (
                <EmptyState slot="continue-empty">
                  {t("sessions.elsewhere.empty")}
                </EmptyState>
              ) : state.rows.length === 0 ? (
                <p className="px-3 py-6 text-center text-xs text-muted-foreground">
                  {t("sessions.noMatches")}
                </p>
              ) : (
                <div
                  id={listboxId}
                  role="listbox"
                  aria-label={t("sessions.elsewhere.list")}
                  aria-busy={busy || undefined}
                  inert={busy}
                  data-slot="continue-list"
                  className="flex flex-col gap-0.5"
                >
                  {state.rows.map((session, index) => {
                    const key = externalSessionKey(session);
                    const active = index === state.activeIndex;
                    const importing = state.importingKey === key;
                    return (
                      <button
                        key={key}
                        ref={(el) => {
                          if (el) rowRefs.current.set(index, el);
                          else rowRefs.current.delete(index);
                        }}
                        id={`${listboxId}-${index}`}
                        type="button"
                        role="option"
                        tabIndex={-1}
                        aria-selected={active}
                        data-slot="continue-row"
                        data-agent={session.agent}
                        data-native-id={session.nativeId}
                        data-active={active ? "true" : undefined}
                        data-here={session.threadId ? "true" : undefined}
                        data-live={session.live ? "true" : undefined}
                        onPointerMove={(event) => {
                          // Only a pointer that really moved: the list scrolling under a still
                          // pointer (Up, Down) must not take the active row away from the keys.
                          if (event.movementX === 0 && event.movementY === 0) {
                            return;
                          }
                          if (index !== state.activeIndex) {
                            state.setActiveIndex(index);
                          }
                        }}
                        onClick={() => state.choose(session)}
                        className={cn(
                          "flex w-full min-w-0 items-start gap-2.5 rounded-sm px-2.5 py-2 text-left transition-colors outline-none hover:bg-accent focus-visible:ring-[3px] focus-visible:ring-ring/50",
                          active && "bg-accent text-accent-foreground",
                          busy && !importing && "opacity-60",
                        )}
                      >
                        <span className="mt-0.5 shrink-0">
                          <ProviderLogo provider={session.agent} size="lg" />
                        </span>
                        <span className="flex min-w-0 flex-1 flex-col gap-0.5">
                          <span
                            data-slot="continue-title"
                            className="line-clamp-2 text-xs font-medium break-words text-foreground"
                          >
                            {session.title || t("sessions.untitled")}
                          </span>
                          <span className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1 text-2xs text-muted-foreground">
                            <span className="sr-only">
                              {agentLabel(session.agent, t)}
                            </span>
                            <span
                              data-slot="continue-meta"
                              className="min-w-0 truncate"
                            >
                              {metaLine(session, nowMs, t)}
                            </span>
                            {session.threadId && (
                              <Badge
                                variant="secondary"
                                data-slot="continue-here"
                              >
                                {t("sessions.elsewhere.alreadyHere")}
                              </Badge>
                            )}
                            {session.live && !session.threadId && (
                              <Badge
                                variant="warn"
                                data-slot="continue-live"
                                title={t(
                                  "sessions.elsewhere.openElsewhereNote",
                                )}
                              >
                                {t("sessions.elsewhere.openElsewhere")}
                                <span className="sr-only">
                                  {` ${t("sessions.elsewhere.openElsewhereNote")}`}
                                </span>
                              </Badge>
                            )}
                          </span>
                        </span>
                        {importing && (
                          <span
                            data-slot="continue-importing"
                            className="mt-0.5 flex shrink-0 items-center"
                          >
                            <SessionSpinner />
                            <span className="sr-only">
                              {t("sessions.elsewhere.adding")}
                            </span>
                          </span>
                        )}
                      </button>
                    );
                  })}
                </div>
              )}
            </div>

            {state.status === "ready" && state.capped.length > 0 && (
              <p
                data-slot="continue-capped"
                className="shrink-0 text-2xs text-muted-foreground"
              >
                {t("sessions.elsewhere.capped", { max: EXTERNAL_PER_AGENT })}
              </p>
            )}

            {state.status === "ready" && state.failed.length > 0 && (
              <div
                data-slot="continue-failed"
                className="flex shrink-0 items-center justify-between gap-3 border-t border-border pt-2.5"
              >
                <div className="flex min-w-0 flex-col gap-0.5">
                  {state.failed.map((agent) => (
                    <p key={agent} className="text-2xs text-muted-foreground">
                      {t("sessions.elsewhere.failed", {
                        agent: agentLabel(agent, t),
                      })}
                    </p>
                  ))}
                </div>
                <Button
                  type="button"
                  variant="outline"
                  size="xs"
                  disabled={busy}
                  data-slot="continue-retry"
                  onClick={state.retry}
                >
                  {t("sessions.retry")}
                </Button>
              </div>
            )}

            {state.refusal && (
              <p
                role="status"
                data-slot="continue-refusal"
                className="shrink-0 text-xs break-words text-crit"
              >
                {engineText(state.refusal, t, language)}
              </p>
            )}
          </>
        )}
      </DialogContent>
    </Dialog>
  );
}
