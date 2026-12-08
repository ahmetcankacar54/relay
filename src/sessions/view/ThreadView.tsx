import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type FormEvent,
  type RefObject,
} from "react";
import {
  AlertCircle,
  AlertTriangle,
  ArrowDown,
  Info,
  MoreHorizontal,
} from "lucide-react";
import type {
  AccessMode,
  AccountInfo,
  Agent,
  ApprovalChoice,
  Item,
  Thread,
} from "../../../shared/sessions";
import { PlusIcon, SidebarIcon } from "@/components/icons";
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
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { Input } from "@/components/ui/input";
import { Skeleton } from "@/components/ui/skeleton";
import { useI18n, type T } from "@/data/i18n";
import { cn } from "@/lib/utils";
import { MarkdownContent } from "../lib/markdown";
import { isNearBottom } from "../lib/scroll";
import { isActiveThreadState } from "../lib/threads";
import {
  formatDuration,
  groupTimelineItems,
  noticeText,
} from "../lib/timeline";
import {
  modelsCacheKey,
  useSessions,
  useSessionsStore,
  type PendingMessage,
} from "../store";
import { Composer } from "./Composer";
import {
  accessModeLabel,
  agentLabel,
  approvalChoiceLabel,
  failureBannerText,
} from "./labels";
import { SessionSpinner } from "./StateMark";
import { WorkGroup } from "./WorkGroup";

const ADD_PROJECT_VALUE = "__add_project__";
const EMPTY_PENDING: PendingMessage[] = [];

const selectClass =
  "h-7 max-w-full rounded-sm border border-input bg-control px-2 text-xs text-foreground outline-none focus-visible:border-ring focus-visible:ring-[3px] focus-visible:ring-ring/50 disabled:opacity-50";

const chipClass =
  "inline-flex h-6 shrink-0 items-center rounded-sm bg-secondary px-2 text-2xs font-medium text-muted-foreground";

/** Plain approval card (final design is package A10). */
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
    <div
      data-slot="approval-card"
      className="rounded-lg border border-border bg-card px-3 py-2.5"
    >
      <div className="mb-1 text-2xs font-medium text-muted-foreground">
        {t("sessions.roleApproval")}
      </div>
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
    </div>
  );
}

/** Plain question card (final design is package A10). */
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
    <div
      data-slot="question-card"
      className="rounded-lg border border-border bg-card px-3 py-2.5"
    >
      <div className="mb-1 text-2xs font-medium text-muted-foreground">
        {t("sessions.roleQuestion")}
      </div>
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
              onSubmit={(event) => {
                event.preventDefault();
                void submit(freeAnswer);
              }}
            >
              <Input
                value={freeAnswer}
                onChange={(event) => setFreeAnswer(event.target.value)}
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
    </div>
  );
}

function NoticeRow({
  item,
  t,
}: {
  item: Extract<Item, { type: "notice" }>;
  t: T;
}) {
  const text = noticeText(item, t);
  if (item.level === "error") {
    return (
      <div
        data-slot="notice-row"
        data-level="error"
        role="alert"
        className="flex items-start gap-2 rounded-lg border border-destructive/30 bg-destructive/8 px-3 py-2 text-xs text-crit"
      >
        <AlertCircle aria-hidden="true" className="mt-0.5 size-4 shrink-0" />
        <span className="min-w-0 whitespace-pre-wrap break-words">{text}</span>
      </div>
    );
  }
  if (item.level === "warning") {
    return (
      <div
        data-slot="notice-row"
        data-level="warning"
        className="flex items-start gap-2 rounded-lg border border-warn/35 bg-warn/8 px-3 py-2 text-xs text-warn-foreground"
      >
        <AlertTriangle aria-hidden="true" className="mt-0.5 size-4 shrink-0" />
        <span className="min-w-0 whitespace-pre-wrap break-words">{text}</span>
      </div>
    );
  }
  return (
    <div
      data-slot="notice-row"
      data-level="info"
      className="flex items-center gap-2 text-xs text-muted-foreground"
    >
      <Info aria-hidden="true" className="size-3.5 shrink-0" />
      <span className="min-w-0 whitespace-pre-wrap break-words">{text}</span>
    </div>
  );
}

function PendingRow({
  entry,
  onRetry,
  t,
}: {
  entry: PendingMessage;
  onRetry: () => void;
  t: T;
}) {
  return (
    <div className="flex justify-end">
      <div className="max-w-[85%] rounded-lg border border-dashed border-border bg-muted/60 px-3.5 py-2.5">
        <p className="text-sm whitespace-pre-wrap break-words text-foreground">
          {entry.text}
        </p>
        {entry.status === "sending" && (
          <p className="mt-1 text-2xs text-muted-foreground">
            {t("sessions.sending")}
          </p>
        )}
        {entry.status === "failed" && (
          <div className="mt-2 flex flex-wrap items-center gap-2">
            <span role="alert" className="text-xs text-crit">
              {entry.error}
            </span>
            <Button type="button" variant="outline" size="xs" onClick={onRetry}>
              {t("sessions.retry")}
            </Button>
          </div>
        )}
      </div>
    </div>
  );
}

function WorkingRow({ startedAt, t }: { startedAt: number; t: T }) {
  const [nowMs, setNowMs] = useState(() => Date.now());

  useEffect(() => {
    setNowMs(Date.now());
    const timer = setInterval(() => setNowMs(Date.now()), 1000);
    return () => clearInterval(timer);
  }, [startedAt]);

  const elapsedMs = Math.max(0, nowMs - startedAt);
  return (
    <div
      data-slot="working-row"
      className="flex items-center gap-2 text-xs text-muted-foreground"
    >
      <SessionSpinner />
      <span>{t("sessions.stateRunning")}</span>
      <span className="tabular-nums">{formatDuration(elapsedMs, t)}</span>
    </div>
  );
}

export interface ThreadViewProps {
  showListButton?: boolean;
  onOpenList?: () => void;
  initialProjectId?: string;
  composerRef?: RefObject<HTMLTextAreaElement | null>;
  submitActionRef?: RefObject<(() => void) | null>;
}

export function ThreadView({
  showListButton = false,
  onOpenList,
  initialProjectId,
  composerRef,
  submitActionRef,
}: ThreadViewProps = {}) {
  const { t, language } = useI18n();
  const store = useSessionsStore();
  const ready = useSessions((s) => s.ready);
  const openThreadId = useSessions((s) => s.openThreadId);
  const openThread = useSessions((s) => s.openThread);
  const threads = useSessions((s) => s.threads);
  const projects = useSessions((s) => s.projects);
  const agents = useSessions((s) => s.agents);
  const models = useSessions((s) => s.models);
  const pending = useSessions((s) =>
    s.openThreadId
      ? (s.pending[s.openThreadId] ?? EMPTY_PENDING)
      : EMPTY_PENDING,
  );

  // Fall back to `openThread.thread` so archiving the open thread when archived threads are hidden
  // never leaves the header blank.
  const thread: Thread | undefined = openThreadId
    ? (threads.find((candidate) => candidate.id === openThreadId) ??
      (openThread?.id === openThreadId ? openThread.thread : undefined))
    : undefined;
  const project = thread
    ? projects.find((candidate) => candidate.id === thread.projectId)
    : undefined;

  const [draft, setDraft] = useState("");
  const [actionError, setActionError] = useState<string>();

  // New-session form state (plain selects until package A9).
  const [selectedProjectId, setSelectedProjectId] = useState(
    initialProjectId ?? "",
  );
  const [selectedAgent, setSelectedAgent] = useState<Agent | "">("");
  const [selectedAccess, setSelectedAccess] = useState<AccessMode | "">("");
  const [selectedAccountId, setSelectedAccountId] = useState("");
  const [agentAccounts, setAgentAccounts] = useState<AccountInfo[]>([]);
  const [creating, setCreating] = useState(false);

  // Dialogs: rename, remove confirmation, and external link confirmation.
  const [renameOpen, setRenameOpen] = useState(false);
  const [renameValue, setRenameValue] = useState("");
  const [removeOpen, setRemoveOpen] = useState(false);
  const [dialogBusy, setDialogBusy] = useState(false);
  const [pendingLink, setPendingLink] = useState<string | null>(null);

  // Polite live region for the open thread's state transitions.
  const [liveAnnouncement, setLiveAnnouncement] = useState("");
  const prevThreadStateRef = useRef<{
    id?: string;
    state?: Thread["state"];
  }>({});

  // Timeline sticky-bottom scrolling & "Jump to latest" pill state.
  const scrollerRef = useRef<HTMLDivElement | null>(null);
  const atBottomRef = useRef(true);
  const [showJumpPill, setShowJumpPill] = useState(false);
  const prependAnchorRef = useRef<{
    scrollHeight: number;
    scrollTop: number;
  } | null>(null);
  const prevScrollContextRef = useRef<{
    threadId?: string;
    firstItemId?: string;
    tailSig?: string;
  }>({});

  useEffect(() => {
    if (initialProjectId) {
      setSelectedProjectId(initialProjectId);
    }
  }, [initialProjectId]);

  // Announce open thread state transitions politely (never on initial mount or thread switch).
  useEffect(() => {
    const prev = prevThreadStateRef.current;
    const nextId = thread?.id;
    const nextState = thread?.state;
    if (
      nextId &&
      prev.id === nextId &&
      prev.state &&
      prev.state !== nextState
    ) {
      if (nextState === "waiting-approval") {
        setLiveAnnouncement(t("sessions.stateWaitingApproval"));
      } else if (nextState === "waiting-input") {
        setLiveAnnouncement(t("sessions.stateWaitingInput"));
      } else if (nextState === "idle" && isActiveThreadState(prev.state)) {
        setLiveAnnouncement(t("sessions.announceFinished"));
      }
    }
    prevThreadStateRef.current = { id: nextId, state: nextState };
  }, [thread?.id, thread?.state, t]);

  // Load models for the open thread so read-only Model & Effort chips show real names/availability.
  const openAgent = thread?.agent;
  const openAccountId = thread?.accountId;
  useEffect(() => {
    if (!openAgent) return;
    void store.loadModels(openAgent, openAccountId).catch(() => {});
  }, [store, openAgent, openAccountId]);

  const availableAgents = useMemo(
    () => agents.filter((a) => a.available),
    [agents],
  );
  const effectiveProjectId =
    projects.find((p) => p.id === selectedProjectId)?.id ??
    projects[0]?.id ??
    "";
  const chosenAgentInfo =
    availableAgents.find((a) => a.agent === selectedAgent) ??
    availableAgents[0];
  const accessOffers = chosenAgentInfo?.capabilities.access ?? [];
  const effectiveAccess =
    accessOffers.find((o) => o.mode === selectedAccess)?.mode ??
    accessOffers[0]?.mode ??
    "";

  // Load selectable accounts for new sessions when the chosen agent exposes accounts.
  const newSessionAgent = !openThreadId ? chosenAgentInfo?.agent : undefined;
  const newSessionSupportsAccounts = Boolean(
    !openThreadId && chosenAgentInfo?.capabilities.accounts,
  );
  useEffect(() => {
    if (!newSessionAgent || !newSessionSupportsAccounts) {
      setAgentAccounts([]);
      return;
    }
    let cancelled = false;
    void store.client.call("accounts.get", { agent: newSessionAgent }).then(
      (res) => {
        if (!cancelled) setAgentAccounts(res.accounts);
      },
      () => {
        if (!cancelled) setAgentAccounts([]);
      },
    );
    return () => {
      cancelled = true;
    };
  }, [store.client, newSessionAgent, newSessionSupportsAccounts]);

  const effectiveAccount =
    agentAccounts.find((a) => a.id === selectedAccountId) ?? agentAccounts[0];

  const threadId = thread?.id;
  const items = useMemo(
    () => (threadId && openThread?.id === threadId ? openThread.items : []),
    [threadId, openThread],
  );
  const queued = useMemo(
    () => (threadId && openThread?.id === threadId ? openThread.queued : []),
    [threadId, openThread],
  );
  const entries = useMemo(
    () => (thread ? groupTimelineItems(items, thread) : []),
    [items, thread],
  );

  const running = thread ? isActiveThreadState(thread.state) : false;
  const showWorkingRow =
    thread?.state === "running" || thread?.state === "queued";
  const hasWaitingApproval = items.some(
    (item) => item.type === "approval" && item.status === "in-progress",
  );
  const canResume = Boolean(
    thread &&
    queued.length > 0 &&
    thread.state !== "running" &&
    thread.state !== "waiting-approval" &&
    thread.state !== "waiting-input",
  );

  const lastItem = items[items.length - 1];
  const firstItemId = items[0]?.id;
  const lastItemContentLen = lastItem
    ? "text" in lastItem
      ? lastItem.text.length
      : "output" in lastItem
        ? (lastItem.output?.length ?? 0)
        : 0
    : 0;
  const tailSig = `${items.length}:${lastItem?.id ?? ""}:${lastItem?.status ?? ""}:${lastItemContentLen}:${pending.length}:${queued.length}:${thread?.state ?? ""}`;

  useLayoutEffect(() => {
    const el = scrollerRef.current;
    if (!el || !threadId) {
      prevScrollContextRef.current = { threadId };
      return;
    }

    const prev = prevScrollContextRef.current;

    if (prev.threadId !== threadId) {
      atBottomRef.current = true;
      setShowJumpPill(false);
      prependAnchorRef.current = null;
      if (typeof el.scrollHeight === "number") {
        el.scrollTop = el.scrollHeight;
      }
      prevScrollContextRef.current = { threadId, firstItemId, tailSig };
      return;
    }

    if (prependAnchorRef.current && prev.firstItemId !== firstItemId) {
      const anchor = prependAnchorRef.current;
      prependAnchorRef.current = null;
      if (typeof el.scrollHeight === "number") {
        el.scrollTop =
          anchor.scrollTop + (el.scrollHeight - anchor.scrollHeight);
      }
      prevScrollContextRef.current = { threadId, firstItemId, tailSig };
      return;
    }

    if (prev.tailSig !== tailSig) {
      if (atBottomRef.current) {
        if (typeof el.scrollHeight === "number") {
          el.scrollTop = el.scrollHeight;
        }
      } else {
        setShowJumpPill(true);
      }
    }

    prevScrollContextRef.current = { threadId, firstItemId, tailSig };
  }, [threadId, firstItemId, tailSig]);

  function handleTimelineScroll() {
    const el = scrollerRef.current;
    if (!el) return;
    const near = isNearBottom(el);
    atBottomRef.current = near;
    if (near) {
      setShowJumpPill(false);
    }
  }

  function jumpToLatest() {
    const el = scrollerRef.current;
    if (el && typeof el.scrollHeight === "number") {
      el.scrollTop = el.scrollHeight;
    }
    atBottomRef.current = true;
    setShowJumpPill(false);
  }

  function handleLoadEarlier() {
    const el = scrollerRef.current;
    if (el) {
      prependAnchorRef.current = {
        scrollHeight: el.scrollHeight,
        scrollTop: el.scrollTop,
      };
    }
    void store.loadEarlier();
  }

  const handleSendOpenThread = useCallback(async () => {
    if (!threadId || running) return;
    const text = draft.trim();
    if (!text) return;
    setActionError(undefined);
    setDraft("");
    await store.send(threadId, text);
  }, [threadId, running, draft, store]);

  const handleSendNewSession = useCallback(async () => {
    const text = draft.trim();
    if (
      !text ||
      creating ||
      !effectiveProjectId ||
      !chosenAgentInfo ||
      !effectiveAccess
    ) {
      return;
    }
    setActionError(undefined);
    setCreating(true);
    try {
      const created = await store.createThread({
        projectId: effectiveProjectId,
        agent: chosenAgentInfo.agent,
        access: effectiveAccess,
        ...(effectiveAccount
          ? {
              accountId: effectiveAccount.id,
              accountName: effectiveAccount.name,
            }
          : {}),
      });
      setDraft("");
      await store.openThread(created.id);
      await store.send(created.id, text);
    } catch (error) {
      setActionError(error instanceof Error ? error.message : String(error));
    } finally {
      setCreating(false);
    }
  }, [
    draft,
    creating,
    effectiveProjectId,
    chosenAgentInfo,
    effectiveAccess,
    effectiveAccount,
    store,
  ]);

  useEffect(() => {
    if (!submitActionRef) return;
    submitActionRef.current = () => {
      if (threadId) void handleSendOpenThread();
      else void handleSendNewSession();
    };
    return () => {
      submitActionRef.current = null;
    };
  }, [submitActionRef, threadId, handleSendOpenThread, handleSendNewSession]);

  async function handleStop() {
    if (!threadId) return;
    setActionError(undefined);
    try {
      await store.stop(threadId);
    } catch (error) {
      setActionError(error instanceof Error ? error.message : String(error));
    }
  }

  async function handleResume() {
    if (!threadId) return;
    setActionError(undefined);
    try {
      await store.resume(threadId);
    } catch (error) {
      setActionError(error instanceof Error ? error.message : String(error));
    }
  }

  async function handleAddProject() {
    if (!store.client.pickFolder) return;
    setActionError(undefined);
    setCreating(true);
    try {
      const picked = await store.client.pickFolder();
      if (picked) {
        const added = await store.addProject(picked);
        setSelectedProjectId(added.id);
      }
    } catch (error) {
      setActionError(error instanceof Error ? error.message : String(error));
    } finally {
      setCreating(false);
    }
  }

  async function handleRenameSubmit(event: FormEvent) {
    event.preventDefault();
    if (!thread) return;
    const trimmed = renameValue.trim();
    if (!trimmed) return;
    setDialogBusy(true);
    setActionError(undefined);
    try {
      await store.updateThread({ id: thread.id, title: trimmed });
      setRenameOpen(false);
    } catch (error) {
      setActionError(error instanceof Error ? error.message : String(error));
    } finally {
      setDialogBusy(false);
    }
  }

  async function handleTogglePin() {
    if (!thread) return;
    setActionError(undefined);
    try {
      await store.updateThread({ id: thread.id, pinned: !thread.pinned });
    } catch (error) {
      setActionError(error instanceof Error ? error.message : String(error));
    }
  }

  async function handleToggleArchive() {
    if (!thread) return;
    setActionError(undefined);
    try {
      await store.updateThread({ id: thread.id, archived: !thread.archived });
    } catch (error) {
      setActionError(error instanceof Error ? error.message : String(error));
    }
  }

  async function handleConfirmRemove() {
    if (!thread) return;
    setDialogBusy(true);
    setActionError(undefined);
    try {
      await store.removeThread(thread.id);
      setRemoveOpen(false);
    } catch (error) {
      setActionError(error instanceof Error ? error.message : String(error));
    } finally {
      setDialogBusy(false);
    }
  }

  const canOpenLinks = Boolean(store.client.openExternal);
  const handleRequestOpenLink = useCallback((url: string) => {
    setPendingLink(url);
  }, []);
  const onOpenLink = canOpenLinks ? handleRequestOpenLink : undefined;

  const listButton =
    showListButton && onOpenList ? (
      <Button
        type="button"
        variant="ghost"
        size="icon-sm"
        data-tauri-drag-region="false"
        aria-label={t("sessions.openList")}
        onClick={onOpenList}
        className="shrink-0"
      >
        <SidebarIcon className="size-4" />
      </Button>
    ) : null;

  const sharedOverlays = (
    <>
      <h1 className="sr-only">{t("sessions.title")}</h1>
      <div
        role="status"
        aria-live="polite"
        aria-atomic="true"
        data-slot="sessions-live-region"
        className="sr-only"
      >
        {liveAnnouncement}
      </div>
      <Dialog
        open={pendingLink !== null}
        onOpenChange={(open) => {
          if (!open) setPendingLink(null);
        }}
      >
        <DialogContent>
          <DialogHeader>
            <DialogTitle>{t("sessions.openLinkTitle")}</DialogTitle>
            <DialogDescription className="sr-only">
              {pendingLink ?? ""}
            </DialogDescription>
          </DialogHeader>
          {pendingLink && (
            <p
              data-slot="open-link-url"
              className="break-all rounded-sm border border-border bg-muted px-3 py-2 font-mono text-xs text-foreground"
            >
              {pendingLink}
            </p>
          )}
          <DialogFooter>
            <Button
              type="button"
              variant="outline"
              onClick={() => setPendingLink(null)}
            >
              {t("sessions.cancel")}
            </Button>
            <Button
              type="button"
              variant="default"
              onClick={() => {
                if (pendingLink) {
                  store.client.openExternal?.(pendingLink);
                }
                setPendingLink(null);
              }}
            >
              {t("sessions.open")}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </>
  );

  // New session view (when no thread is open).
  if (!openThreadId) {
    const canPickFolder = Boolean(store.client.pickFolder);
    return (
      <section
        data-slot="thread-column"
        className="flex h-full min-h-0 min-w-0 flex-1 flex-col bg-background"
      >
        {sharedOverlays}
        <header
          data-tauri-drag-region="deep"
          className="flex h-13 shrink-0 items-center gap-2 border-b border-border px-4 min-[720px]:px-6"
        >
          {listButton}
        </header>

        <div className="flex min-h-0 flex-1 flex-col items-center justify-center overflow-y-auto px-4 py-6 min-[720px]:px-6">
          <div className="flex w-full max-w-[760px] flex-col gap-4">
            <h2 className="text-center text-xl font-semibold text-foreground">
              {t("sessions.newSessionHeading")}
            </h2>

            {actionError && (
              <div
                role="alert"
                className="rounded-lg border border-destructive/30 bg-destructive/8 px-3 py-2 text-xs text-crit"
              >
                {actionError}
              </div>
            )}

            {ready && projects.length === 0 ? (
              <div className="flex flex-col items-center gap-3 py-4 text-center">
                <p className="text-sm text-muted-foreground">
                  {t("sessions.noProjects")}
                </p>
                {canPickFolder && (
                  <Button
                    type="button"
                    variant="outline"
                    disabled={creating}
                    onClick={() => void handleAddProject()}
                  >
                    <PlusIcon className="size-4" />
                    <span>{t("sessions.addProject")}</span>
                  </Button>
                )}
              </div>
            ) : (
              <>
                <div className="flex items-center justify-center gap-2">
                  <label
                    htmlFor="sessions-new-project"
                    className="text-xs font-medium text-muted-foreground"
                  >
                    {t("sessions.project")}
                  </label>
                  <select
                    id="sessions-new-project"
                    className={cn(selectClass, "w-auto min-w-44")}
                    value={effectiveProjectId}
                    disabled={creating || projects.length === 0}
                    onChange={(event) => {
                      if (event.target.value === ADD_PROJECT_VALUE) {
                        void handleAddProject();
                        return;
                      }
                      setSelectedProjectId(event.target.value);
                    }}
                  >
                    {projects.map((proj) => (
                      <option key={proj.id} value={proj.id}>
                        {proj.name}
                      </option>
                    ))}
                    {canPickFolder && (
                      <option value={ADD_PROJECT_VALUE}>
                        {t("sessions.addProjectOption")}
                      </option>
                    )}
                  </select>
                </div>

                <Composer
                  id="sessions-new-composer"
                  value={draft}
                  onChange={setDraft}
                  onSend={() => void handleSendNewSession()}
                  placeholder={t("sessions.askAnything")}
                  disabled={
                    creating ||
                    !effectiveProjectId ||
                    !chosenAgentInfo ||
                    !effectiveAccess
                  }
                  textareaRef={composerRef}
                  chips={
                    <>
                      <select
                        aria-label={t("sessions.agent")}
                        className={selectClass}
                        value={chosenAgentInfo?.agent ?? ""}
                        disabled={creating || availableAgents.length === 0}
                        onChange={(event) => {
                          setSelectedAgent(event.target.value as Agent);
                          setSelectedAccess("");
                          setSelectedAccountId("");
                        }}
                      >
                        {agents.map((info) => (
                          <option
                            key={info.agent}
                            value={info.agent}
                            disabled={!info.available}
                          >
                            {info.available
                              ? agentLabel(info.agent, t)
                              : t("sessions.agentUnavailable", {
                                  agent: agentLabel(info.agent, t),
                                })}
                          </option>
                        ))}
                      </select>

                      <select
                        aria-label={t("sessions.access")}
                        className={selectClass}
                        value={effectiveAccess}
                        disabled={creating || accessOffers.length === 0}
                        onChange={(event) =>
                          setSelectedAccess(event.target.value as AccessMode)
                        }
                      >
                        {accessOffers.map((offer) => (
                          <option key={offer.mode} value={offer.mode}>
                            {accessModeLabel(offer.mode, t)}
                          </option>
                        ))}
                      </select>

                      {chosenAgentInfo?.capabilities.accounts &&
                        agentAccounts.length > 0 && (
                          <select
                            aria-label={t("sessions.account")}
                            className={selectClass}
                            value={effectiveAccount?.id ?? ""}
                            disabled={creating}
                            onChange={(event) =>
                              setSelectedAccountId(event.target.value)
                            }
                          >
                            {agentAccounts.map((account) => (
                              <option key={account.id} value={account.id}>
                                {account.name}
                              </option>
                            ))}
                          </select>
                        )}
                    </>
                  }
                />
              </>
            )}
          </div>
        </div>
      </section>
    );
  }

  // Loading state while opening a thread whose metadata has not yet arrived.
  if (!thread) {
    return (
      <section
        data-slot="thread-column"
        className="flex h-full min-h-0 min-w-0 flex-1 flex-col bg-background"
      >
        {sharedOverlays}
        <header
          data-tauri-drag-region="deep"
          className="flex h-13 shrink-0 items-center gap-3 border-b border-border px-4 min-[720px]:px-6"
        >
          {listButton}
          <Skeleton className="h-4 w-48" />
        </header>
        <div className="mx-auto flex w-full max-w-[760px] flex-1 flex-col gap-4 px-4 py-4 min-[720px]:px-6">
          <Skeleton className="h-12 w-2/3 self-end" />
          <Skeleton className="h-24 w-full" />
        </div>
      </section>
    );
  }

  const activeThreadId = thread.id;
  const headerSubtitle = [
    project?.name,
    agentLabel(thread.agent, t),
    thread.agent === "claude" ? thread.accountName : undefined,
    thread.archived ? t("sessions.archived") : undefined,
  ]
    .filter(Boolean)
    .join(" · ");

  // Model & effort read-only chips for the open thread (pickers are package A9).
  const modelsEntry = models[modelsCacheKey(thread.agent, thread.accountId)];
  const chosenModel =
    modelsEntry?.models.find((m) => m.id === thread.model) ??
    modelsEntry?.models.find((m) => m.isDefault);
  const modelChipLabel =
    chosenModel?.name ?? thread.model ?? t("sessions.default");
  const showEffortChip = chosenModel
    ? chosenModel.efforts.length > 0
    : Boolean(thread.effort);
  const effortChipLabel =
    thread.effort ?? chosenModel?.defaultEffort ?? t("sessions.default");

  // Elapsed start timestamp for the active turn's Working row.
  const turnUserMsg = [...items]
    .reverse()
    .find((item) => item.type === "user-message" && item.turn === thread.turn);
  const turnStartedAt = turnUserMsg?.createdAt ?? thread.updatedAt;

  return (
    <section
      data-slot="thread-column"
      className="flex h-full min-h-0 min-w-0 flex-1 flex-col bg-background"
    >
      {sharedOverlays}

      <header
        data-slot="thread-header"
        data-tauri-drag-region="deep"
        className="flex h-13 shrink-0 items-center justify-between gap-3 border-b border-border px-4 min-[720px]:px-6"
      >
        <div className="flex min-w-0 flex-1 items-center gap-2">
          {listButton}
          <div className="min-w-0 flex-1">
            <h2 className="truncate text-sm font-semibold text-foreground">
              {thread.title || t("sessions.untitled")}
            </h2>
            <p className="truncate text-xs text-muted-foreground">
              {headerSubtitle}
            </p>
          </div>
        </div>

        <div
          data-tauri-drag-region="false"
          className="flex shrink-0 items-center gap-1"
        >
          <DropdownMenu>
            <DropdownMenuTrigger asChild>
              <Button
                type="button"
                variant="ghost"
                size="icon-sm"
                aria-label={t("sessions.threadActions")}
              >
                <MoreHorizontal className="size-4" />
              </Button>
            </DropdownMenuTrigger>
            <DropdownMenuContent align="end">
              <DropdownMenuItem
                onSelect={() => {
                  setRenameValue(thread.title);
                  setRenameOpen(true);
                }}
              >
                {t("sessions.rename")}
              </DropdownMenuItem>
              <DropdownMenuItem onSelect={() => void handleTogglePin()}>
                {thread.pinned ? t("sessions.unpin") : t("sessions.pin")}
              </DropdownMenuItem>
              <DropdownMenuItem onSelect={() => void handleToggleArchive()}>
                {thread.archived
                  ? t("sessions.unarchive")
                  : t("sessions.archive")}
              </DropdownMenuItem>
              <DropdownMenuSeparator />
              <DropdownMenuItem
                variant="destructive"
                onSelect={() => setRemoveOpen(true)}
              >
                {t("sessions.remove")}
              </DropdownMenuItem>
            </DropdownMenuContent>
          </DropdownMenu>
        </div>
      </header>

      <div className="relative flex min-h-0 flex-1 flex-col">
        <div
          ref={scrollerRef}
          data-slot="timeline-scroller"
          onScroll={handleTimelineScroll}
          className="min-h-0 flex-1 overflow-y-auto"
        >
          <div className="mx-auto flex w-full max-w-[760px] flex-col gap-4 px-4 py-4 min-[720px]:px-6">
            {(actionError ?? openThread?.error) && (
              <div
                role="alert"
                className="rounded-lg border border-destructive/30 bg-destructive/8 px-3 py-2 text-xs text-crit"
              >
                {actionError ?? openThread?.error}
              </div>
            )}

            {openThread?.loading && items.length === 0 && (
              <div className="flex flex-col gap-4" aria-busy="true">
                <Skeleton className="h-12 w-2/3 self-end" />
                <Skeleton className="h-20 w-full" />
              </div>
            )}

            {openThread?.more && (
              <div className="flex justify-center">
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  disabled={openThread.loadingMore}
                  onClick={handleLoadEarlier}
                >
                  {t("sessions.showEarlier")}
                </Button>
              </div>
            )}

            {entries.map((entry) => {
              if (entry.kind === "work-group") {
                return <WorkGroup key={entry.id} entry={entry} />;
              }
              const item = entry.item;
              switch (item.type) {
                case "user-message":
                  return (
                    <div
                      key={item.id}
                      data-slot="user-message"
                      className="flex justify-end"
                    >
                      <div className="max-w-[85%] rounded-lg border border-border bg-muted px-3.5 py-2.5 text-sm whitespace-pre-wrap break-words text-foreground">
                        {item.text}
                      </div>
                    </div>
                  );

                case "assistant-message":
                  return (
                    <div
                      key={item.id}
                      data-slot="assistant-message"
                      className="min-w-0"
                    >
                      <MarkdownContent
                        text={item.text}
                        onOpenLink={onOpenLink}
                      />
                      {item.truncated && (
                        <p
                          data-slot="output-cut"
                          className="mt-1 text-2xs text-muted-foreground"
                        >
                          {t("sessions.outputCut")}
                        </p>
                      )}
                    </div>
                  );

                case "notice":
                  return <NoticeRow key={item.id} item={item} t={t} />;

                case "approval":
                  return (
                    <ApprovalRow
                      key={item.id}
                      item={item}
                      threadId={activeThreadId}
                      t={t}
                    />
                  );

                case "question":
                  return (
                    <QuestionRow
                      key={item.id}
                      item={item}
                      threadId={activeThreadId}
                      t={t}
                    />
                  );
              }
            })}

            {queued.map((msg) => (
              <div key={msg.id} className="flex justify-end">
                <div className="flex max-w-[85%] flex-col gap-1.5 rounded-lg border border-border bg-muted/60 px-3.5 py-2.5">
                  <div className="flex items-center justify-between gap-2">
                    <Badge variant="secondary">{t("sessions.queued")}</Badge>
                    <Button
                      type="button"
                      variant="ghost"
                      size="xs"
                      onClick={() =>
                        void store.removeQueued(activeThreadId, msg.id)
                      }
                    >
                      {t("sessions.remove")}
                    </Button>
                  </div>
                  <p className="text-sm whitespace-pre-wrap break-words text-foreground">
                    {msg.text}
                  </p>
                </div>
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
                onRetry={() =>
                  void store.retrySend(activeThreadId, entry.clientMsgId)
                }
                t={t}
              />
            ))}

            {showWorkingRow && <WorkingRow startedAt={turnStartedAt} t={t} />}
          </div>
        </div>

        {showJumpPill && (
          <div className="pointer-events-none absolute inset-x-0 bottom-3 flex justify-center">
            <Button
              type="button"
              variant="outline"
              size="sm"
              data-slot="jump-to-latest"
              onClick={jumpToLatest}
              className="pointer-events-auto rounded-full bg-control px-3 text-xs shadow-none"
            >
              <ArrowDown aria-hidden="true" className="size-3.5" />
              <span>{t("sessions.jumpToLatest")}</span>
            </Button>
          </div>
        )}
      </div>

      {thread.error && (
        <div
          data-slot="failure-banner"
          className="shrink-0 border-t border-destructive/30 bg-destructive/8 px-4 py-2 min-[720px]:px-6"
        >
          <div className="mx-auto flex w-full max-w-[760px] flex-wrap items-center justify-between gap-2">
            <p role="alert" className="text-xs text-crit">
              {failureBannerText(thread.error, language, t)}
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

      <div className="shrink-0 bg-background px-4 pt-2 pb-4 min-[720px]:px-6">
        <div className="mx-auto w-full max-w-[760px]">
          <Composer
            id="sessions-composer"
            value={draft}
            onChange={setDraft}
            onSend={() => void handleSendOpenThread()}
            onStop={() => void handleStop()}
            placeholder={t("sessions.messagePlaceholder")}
            running={running}
            sendVariant={hasWaitingApproval ? "outline" : "default"}
            textareaRef={composerRef}
            chips={
              <>
                <span data-slot="composer-chip" className={chipClass}>
                  {modelChipLabel}
                </span>
                {showEffortChip && (
                  <span data-slot="composer-chip" className={chipClass}>
                    {effortChipLabel}
                  </span>
                )}
                <span data-slot="composer-chip" className={chipClass}>
                  {accessModeLabel(thread.access, t)}
                </span>
                {thread.agent === "claude" &&
                  (thread.accountName || thread.accountId) && (
                    <span data-slot="composer-chip" className={chipClass}>
                      {thread.accountName ?? thread.accountId}
                    </span>
                  )}
              </>
            }
          />
        </div>
      </div>

      <Dialog open={renameOpen} onOpenChange={setRenameOpen}>
        <DialogContent>
          <form onSubmit={(event) => void handleRenameSubmit(event)}>
            <DialogHeader>
              <DialogTitle>{t("sessions.renameTitle")}</DialogTitle>
            </DialogHeader>
            <div className="py-3">
              <label htmlFor="sessions-rename-input" className="sr-only">
                {t("sessions.sessionTitle")}
              </label>
              <Input
                id="sessions-rename-input"
                value={renameValue}
                onChange={(event) => setRenameValue(event.target.value)}
                disabled={dialogBusy}
                autoFocus
              />
            </div>
            <DialogFooter>
              <Button
                type="button"
                variant="outline"
                disabled={dialogBusy}
                onClick={() => setRenameOpen(false)}
              >
                {t("sessions.cancel")}
              </Button>
              <Button
                type="submit"
                variant="default"
                disabled={dialogBusy || !renameValue.trim()}
              >
                {t("sessions.save")}
              </Button>
            </DialogFooter>
          </form>
        </DialogContent>
      </Dialog>

      <Dialog open={removeOpen} onOpenChange={setRemoveOpen}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>{t("sessions.removeTitle")}</DialogTitle>
            <DialogDescription>{t("sessions.removeConfirm")}</DialogDescription>
          </DialogHeader>
          <DialogFooter>
            <Button
              type="button"
              variant="outline"
              disabled={dialogBusy}
              onClick={() => setRemoveOpen(false)}
            >
              {t("sessions.cancel")}
            </Button>
            <Button
              type="button"
              variant="destructive"
              disabled={dialogBusy}
              onClick={() => void handleConfirmRemove()}
            >
              {t("sessions.remove")}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </section>
  );
}
