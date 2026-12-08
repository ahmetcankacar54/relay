import { useState, type FormEvent, type KeyboardEvent } from "react";
import type { ApprovalChoice, Item, Thread } from "../../../shared/sessions";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { useI18n, type T } from "@/data/i18n";
import { cn } from "@/lib/utils";
import { useSessions, useSessionsStore, type PendingMessage } from "../store";
import {
  agentLabel,
  approvalChoiceLabel,
  itemStatusLabel,
  planStatusLabel,
  threadStateLabel,
} from "./labels";

function isActiveState(state: Thread["state"]): boolean {
  return (
    state === "running" ||
    state === "waiting-approval" ||
    state === "waiting-input" ||
    state === "queued"
  );
}

function QuestionRow({
  item,
  threadId,
  t,
}: {
  item: Extract<Item, { type: "question" }>;
  threadId: string;
  t: T;
}) {
  const store = useSessionsStore();
  const [freeAnswer, setFreeAnswer] = useState("");
  const [busy, setBusy] = useState(false);

  async function submit(answer: string) {
    const trimmed = answer.trim();
    if (!trimmed) return;
    setBusy(true);
    try {
      await store.answerQuestion(threadId, item.id, trimmed);
      setFreeAnswer("");
    } finally {
      setBusy(false);
    }
  }

  return (
    <div className="flex flex-col gap-2">
      <p className="text-sm whitespace-pre-wrap break-words text-foreground">
        {item.prompt}
      </p>
      {item.status === "in-progress" ? (
        item.choices.length > 0 ? (
          <div className="flex flex-wrap gap-1.5">
            {item.choices.map((choice) => (
              <Button
                key={choice}
                type="button"
                variant="outline"
                size="sm"
                disabled={busy}
                onClick={() => void submit(choice)}
              >
                {choice}
              </Button>
            ))}
          </div>
        ) : (
          <form
            className="flex items-center gap-2"
            onSubmit={(e) => {
              e.preventDefault();
              void submit(freeAnswer);
            }}
          >
            <Input
              value={freeAnswer}
              onChange={(e) => setFreeAnswer(e.target.value)}
              placeholder={t("sessions.answerPlaceholder")}
              aria-label={t("sessions.answerPlaceholder")}
              disabled={busy}
            />
            <Button
              type="submit"
              variant="outline"
              size="sm"
              disabled={busy || !freeAnswer.trim()}
            >
              {t("sessions.send")}
            </Button>
          </form>
        )
      ) : item.answer !== undefined ? (
        <p className="text-xs text-muted-foreground">{item.answer}</p>
      ) : item.status === "cancelled" ? (
        <p className="text-xs text-muted-foreground">
          {t("sessions.noLongerNeeded")}
        </p>
      ) : null}
    </div>
  );
}

function ApprovalRow({
  item,
  threadId,
  t,
}: {
  item: Extract<Item, { type: "approval" }>;
  threadId: string;
  t: T;
}) {
  const store = useSessionsStore();
  const [busy, setBusy] = useState(false);

  async function decide(choice: ApprovalChoice) {
    setBusy(true);
    try {
      await store.answerApproval(threadId, item.id, choice);
    } finally {
      setBusy(false);
    }
  }

  return (
    <div className="flex flex-col gap-2">
      <div className="text-xs font-medium text-foreground">{item.tool}</div>
      <pre className="max-h-60 overflow-auto rounded-sm bg-muted p-2 font-mono text-2xs whitespace-pre-wrap break-words text-foreground">
        {item.detail}
      </pre>
      {item.status === "in-progress" ? (
        <div className="flex flex-wrap gap-1.5">
          {item.options.map((option) => (
            <Button
              key={option.id}
              type="button"
              variant={option.choice === "allow-once" ? "default" : "outline"}
              size="sm"
              disabled={busy}
              onClick={() => void decide(option.choice)}
            >
              {approvalChoiceLabel(option.choice, t)}
            </Button>
          ))}
        </div>
      ) : item.decision ? (
        <p className="text-xs text-muted-foreground">
          {approvalChoiceLabel(item.decision, t)}
        </p>
      ) : item.status === "cancelled" ? (
        <p className="text-xs text-muted-foreground">
          {t("sessions.noLongerNeeded")}
        </p>
      ) : null}
    </div>
  );
}

function ItemRow({
  item,
  threadId,
  t,
}: {
  item: Item;
  threadId: string;
  t: T;
}) {
  switch (item.type) {
    case "user-message":
      return (
        <div className="rounded-md border bg-muted px-3 py-2">
          <div className="mb-1 text-2xs font-medium text-muted-foreground">
            {t("sessions.roleYou")}
          </div>
          <p className="text-sm whitespace-pre-wrap break-words text-foreground">
            {item.text}
          </p>
        </div>
      );

    case "assistant-message":
      return (
        <div className="rounded-md border bg-card px-3 py-2">
          <div className="mb-1 text-2xs font-medium text-muted-foreground">
            {t("sessions.roleAgent")}
          </div>
          <p className="text-sm whitespace-pre-wrap break-words text-foreground">
            {item.text}
          </p>
          {item.truncated && (
            <p className="mt-1 text-2xs text-muted-foreground">
              {t("sessions.outputCut")}
            </p>
          )}
        </div>
      );

    case "reasoning":
      return (
        <div className="rounded-md border bg-card px-3 py-2">
          <div className="mb-1 text-2xs font-medium text-muted-foreground">
            {t("sessions.roleThinking")}
          </div>
          <p className="text-xs whitespace-pre-wrap break-words text-muted-foreground">
            {item.text}
          </p>
          {item.truncated && (
            <p className="mt-1 text-2xs text-muted-foreground">
              {t("sessions.outputCut")}
            </p>
          )}
        </div>
      );

    case "tool-call":
      return (
        <div className="rounded-md border bg-card px-3 py-2">
          <div className="mb-1 flex items-center justify-between gap-2 text-2xs text-muted-foreground">
            <span className="font-medium">{t("sessions.roleTool")}</span>
            <span>{itemStatusLabel(item.status, t)}</span>
          </div>
          <div className="font-mono text-xs break-words text-foreground">
            {item.title}
          </div>
          {item.output !== undefined && item.output.length > 0 && (
            <pre className="mt-2 max-h-60 overflow-auto rounded-sm bg-muted p-2 font-mono text-2xs whitespace-pre-wrap break-words text-foreground">
              {item.output}
            </pre>
          )}
          {item.truncated && (
            <p className="mt-1 text-2xs text-muted-foreground">
              {t("sessions.outputCut")}
            </p>
          )}
        </div>
      );

    case "plan":
      return (
        <div className="rounded-md border bg-card px-3 py-2">
          <div className="mb-1 text-2xs font-medium text-muted-foreground">
            {t("sessions.rolePlan")}
          </div>
          <ul className="flex flex-col gap-1 text-xs text-foreground">
            {item.entries.map((entry, idx) => (
              <li
                key={`${item.id}-${idx}`}
                className="flex items-baseline gap-2"
              >
                <span className="shrink-0 text-2xs text-muted-foreground">
                  {planStatusLabel(entry.status, t)}
                </span>
                <span className="min-w-0 break-words">{entry.text}</span>
              </li>
            ))}
          </ul>
        </div>
      );

    case "approval":
      return (
        <div className="rounded-md border bg-card px-3 py-2">
          <div className="mb-1 text-2xs font-medium text-muted-foreground">
            {t("sessions.roleApproval")}
          </div>
          <ApprovalRow item={item} threadId={threadId} t={t} />
        </div>
      );

    case "question":
      return (
        <div className="rounded-md border bg-card px-3 py-2">
          <div className="mb-1 text-2xs font-medium text-muted-foreground">
            {t("sessions.roleQuestion")}
          </div>
          <QuestionRow item={item} threadId={threadId} t={t} />
        </div>
      );

    case "notice":
      return (
        <div
          className={cn(
            "rounded-md border px-3 py-2 text-xs",
            item.level === "error"
              ? "border-destructive/30 bg-destructive/10 text-destructive"
              : item.level === "warning"
                ? "border-warn/30 bg-warn/10 text-warn-foreground"
                : "bg-card text-muted-foreground",
          )}
        >
          <span className="mr-2 font-medium">{t("sessions.roleNotice")}</span>
          <span className="whitespace-pre-wrap break-words">{item.text}</span>
        </div>
      );

    case "turn-summary":
      return (
        <p className="text-2xs text-muted-foreground">
          {t("sessions.turnSummary", {
            seconds: Math.max(0, Math.round(item.durationMs / 1000)),
            steps: item.steps,
            files: item.files.length,
          })}
        </p>
      );
  }
}

function PendingRow({
  entry,
  onRetry,
  t,
}: {
  entry: PendingMessage;
  onRetry(): void;
  t: T;
}) {
  return (
    <div className="rounded-md border border-dashed bg-muted/60 px-3 py-2">
      <div className="mb-1 flex items-center justify-between gap-2 text-2xs text-muted-foreground">
        <span className="font-medium">{t("sessions.roleYou")}</span>
        {entry.status === "sending" && <span>{t("sessions.sending")}</span>}
      </div>
      <p className="text-sm whitespace-pre-wrap break-words text-foreground">
        {entry.text}
      </p>
      {entry.status === "failed" && (
        <div className="mt-2 flex flex-wrap items-center gap-2">
          <span role="alert" className="text-xs text-destructive">
            {entry.error}
          </span>
          <Button type="button" variant="outline" size="xs" onClick={onRetry}>
            {t("sessions.retry")}
          </Button>
        </div>
      )}
    </div>
  );
}

const EMPTY_PENDING: PendingMessage[] = [];

export function ThreadView() {
  const { t } = useI18n();
  const store = useSessionsStore();
  const openThreadId = useSessions((s) => s.openThreadId);
  const openThread = useSessions((s) => s.openThread);
  const threads = useSessions((s) => s.threads);
  const projects = useSessions((s) => s.projects);
  const pending = useSessions((s) =>
    s.openThreadId
      ? (s.pending[s.openThreadId] ?? EMPTY_PENDING)
      : EMPTY_PENDING,
  );

  const [draft, setDraft] = useState("");
  const [actionError, setActionError] = useState<string>();

  const thread = openThreadId
    ? threads.find((candidate) => candidate.id === openThreadId)
    : undefined;
  const project = thread
    ? projects.find((candidate) => candidate.id === thread.projectId)
    : undefined;

  if (!openThreadId || !thread) {
    return (
      <section className="flex h-full min-w-0 flex-1 flex-col bg-background">
        <div data-tauri-drag-region="deep" className="h-13 shrink-0 border-b" />
        <div className="flex flex-1 items-center justify-center p-6">
          <p className="text-sm text-muted-foreground">
            {t("sessions.selectThread")}
          </p>
        </div>
      </section>
    );
  }

  const threadId = thread.id;
  const items = openThread?.id === threadId ? openThread.items : [];
  const queued = openThread?.id === threadId ? openThread.queued : [];
  const hasWaitingApproval = items.some(
    (item) => item.type === "approval" && item.status === "in-progress",
  );
  const running = isActiveState(thread.state);
  const canResume =
    queued.length > 0 &&
    thread.state !== "running" &&
    thread.state !== "waiting-approval" &&
    thread.state !== "waiting-input";

  async function submitMessage(event?: FormEvent) {
    event?.preventDefault();
    const text = draft.trim();
    if (!text) return;
    setActionError(undefined);
    setDraft("");
    await store.send(threadId, text);
  }

  function handleKeyDown(event: KeyboardEvent<HTMLTextAreaElement>) {
    if (
      event.key === "Enter" &&
      !event.shiftKey &&
      !event.nativeEvent.isComposing
    ) {
      event.preventDefault();
      void submitMessage();
    }
  }

  async function handleStop() {
    setActionError(undefined);
    try {
      await store.stop(threadId);
    } catch (error) {
      setActionError(error instanceof Error ? error.message : String(error));
    }
  }

  async function handleResume() {
    setActionError(undefined);
    try {
      await store.resume(threadId);
    } catch (error) {
      setActionError(error instanceof Error ? error.message : String(error));
    }
  }

  return (
    <section className="flex h-full min-h-0 min-w-0 flex-1 flex-col bg-background">
      <header
        data-tauri-drag-region="deep"
        className="flex h-13 shrink-0 items-center justify-between gap-3 border-b px-6 max-sm:px-4"
      >
        <div className="min-w-0">
          <h2 className="truncate text-sm font-semibold text-foreground">
            {thread.title || t("sessions.untitled")}
          </h2>
          <p className="truncate text-2xs text-muted-foreground">
            {project
              ? `${project.name} · ${agentLabel(thread.agent, t)}`
              : agentLabel(thread.agent, t)}
          </p>
        </div>
        <div data-tauri-drag-region="false" className="shrink-0">
          <Badge
            variant={
              thread.state === "failed"
                ? "destructive"
                : thread.state === "waiting-approval" ||
                    thread.state === "waiting-input"
                  ? "warn"
                  : "secondary"
            }
          >
            {threadStateLabel(thread.state, t)}
          </Badge>
        </div>
      </header>

      <div className="min-h-0 flex-1 overflow-y-auto">
        <div className="mx-auto flex w-full max-w-[760px] flex-col gap-3 px-6 py-4 max-sm:px-4">
          {(actionError ?? openThread?.error) && (
            <div
              role="alert"
              className="rounded-sm border border-destructive/30 bg-destructive/10 px-3 py-2 text-xs text-destructive"
            >
              {actionError ?? openThread?.error}
            </div>
          )}

          {openThread?.loading && items.length === 0 && (
            <p className="text-xs text-muted-foreground">
              {t("sessions.loading")}
            </p>
          )}

          {openThread?.more && (
            <div>
              <Button
                type="button"
                variant="outline"
                size="sm"
                disabled={openThread.loadingMore}
                onClick={() => void store.loadEarlier()}
              >
                {t("sessions.showEarlier")}
              </Button>
            </div>
          )}

          {items.map((item) => (
            <ItemRow key={item.id} item={item} threadId={threadId} t={t} />
          ))}

          {queued.map((msg) => (
            <div
              key={msg.id}
              className="flex flex-col gap-1.5 rounded-md border bg-muted/60 px-3 py-2"
            >
              <div className="flex items-center justify-between gap-2">
                <Badge variant="secondary">{t("sessions.queued")}</Badge>
                <Button
                  type="button"
                  variant="ghost"
                  size="xs"
                  onClick={() => void store.removeQueued(threadId, msg.id)}
                >
                  {t("sessions.remove")}
                </Button>
              </div>
              <p className="text-sm whitespace-pre-wrap break-words text-foreground">
                {msg.text}
              </p>
            </div>
          ))}

          {canResume && (
            <div>
              <Button
                type="button"
                variant="outline"
                size="sm"
                onClick={() => void handleResume()}
              >
                {t("sessions.resume")}
              </Button>
            </div>
          )}

          {pending.map((entry) => (
            <PendingRow
              key={entry.clientMsgId}
              entry={entry}
              onRetry={() => void store.retrySend(threadId, entry.clientMsgId)}
              t={t}
            />
          ))}
        </div>
      </div>

      {thread.error && (
        <div className="shrink-0 border-t border-destructive/30 bg-destructive/10 px-6 py-2 max-sm:px-4">
          <div className="mx-auto flex w-full max-w-[760px] flex-wrap items-center justify-between gap-2">
            <p role="alert" className="text-xs text-destructive">
              {thread.error.text}
            </p>
            {thread.error.class === "signed-out" && store.client.openPage && (
              <Button
                type="button"
                variant="outline"
                size="xs"
                onClick={() => store.client.openPage?.("hesaplar")}
              >
                {t("sessions.openAccounts")}
              </Button>
            )}
          </div>
        </div>
      )}

      <div className="shrink-0 border-t bg-background px-6 py-3 max-sm:px-4">
        <form
          onSubmit={(e) => void submitMessage(e)}
          className="mx-auto flex w-full max-w-[760px] flex-col gap-2"
        >
          <label htmlFor="sessions-composer" className="sr-only">
            {t("sessions.message")}
          </label>
          <textarea
            id="sessions-composer"
            rows={2}
            value={draft}
            onChange={(e) => setDraft(e.target.value)}
            onKeyDown={handleKeyDown}
            placeholder={t("sessions.messagePlaceholder")}
            className="w-full resize-none rounded-md border border-input bg-control px-3 py-2 text-sm text-foreground placeholder:text-muted-foreground outline-none focus-visible:border-ring focus-visible:ring-[3px] focus-visible:ring-ring/50"
          />
          <div className="flex items-center justify-end gap-2">
            {running && (
              <Button
                type="button"
                variant="outline"
                size="sm"
                onClick={() => void handleStop()}
              >
                {t("sessions.stop")}
              </Button>
            )}
            <Button
              type="submit"
              variant={hasWaitingApproval ? "outline" : "default"}
              size="sm"
              disabled={!draft.trim()}
            >
              {t("sessions.send")}
            </Button>
          </div>
        </form>
      </div>
    </section>
  );
}
