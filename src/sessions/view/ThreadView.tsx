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
  Folder,
  Info,
  MoreHorizontal,
} from "lucide-react";
import type {
  AccessMode,
  AccessOffer,
  Agent,
  ApprovalChoice,
  Item,
  Thread,
} from "../../../shared/sessions";
import { PlusIcon, SidebarIcon } from "@/components/icons";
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
import {
  Select,
  SelectContent,
  SelectItem,
  SelectSeparator,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import { Skeleton } from "@/components/ui/skeleton";
import { useI18n, type T } from "@/data/i18n";
import {
  createDraftWriter,
  loadDraft,
  newSessionDraftKey,
  threadDraftKey,
  type DraftWriter,
} from "../lib/drafts";
import { threadHistory } from "../lib/history";
import { MarkdownContent } from "../lib/markdown";
import {
  defaultAccessMode,
  findModelById,
  loadProjectDefaults,
  modelEfforts,
  resolveModelState,
  resolveTurnOptions,
  saveProjectDefaults,
} from "../lib/pickers";
import { isNearBottom } from "../lib/scroll";
import { isActiveThreadState } from "../lib/threads";
import {
  formatDuration,
  groupTimelineItems,
  noticeText,
} from "../lib/timeline";
import { useMediaQuery } from "../lib/use-media-query";
import {
  modelsCacheKey,
  useSessions,
  useSessionsStore,
  type PendingMessage,
} from "../store";
import { AccessPicker } from "./AccessPicker";
import { AccountPicker, AccountReadOnlyChip } from "./AccountPicker";
import { ApprovalCard } from "./ApprovalCard";
import { Composer } from "./Composer";
import { ComposerDock } from "./ComposerDock";
import { EffortPicker } from "./EffortPicker";
import { agentLabel } from "./labels";
import { ModelPicker } from "./ModelPicker";
import { QuestionCard } from "./QuestionCard";
import { SessionSpinner } from "./StateMark";
import { WorkGroup } from "./WorkGroup";

const ADD_PROJECT_VALUE = "__add_project__";
const EMPTY_PENDING: PendingMessage[] = [];
const EMPTY_ACCESS_OFFERS: readonly AccessOffer[] = [];

function isDocumentVisible(): boolean {
  if (typeof document === "undefined") return true;
  return document.visibilityState !== "hidden";
}

interface NewSessionOptions {
  agent?: Agent;
  model?: string;
  effort?: string;
  effortExplicit?: boolean;
  access?: AccessMode;
  returnAccess?: AccessMode;
}

interface ThreadDraftOptions {
  threadId: string;
  model?: string;
  effort?: string;
  effortExplicit?: boolean;
  access: AccessMode;
  returnAccess?: AccessMode;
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
  newSessionRequestKey?: number;
  composerRef?: RefObject<HTMLTextAreaElement | null>;
  submitActionRef?: RefObject<(() => void) | null>;
}

export function ThreadView({
  showListButton = false,
  onOpenList,
  initialProjectId,
  newSessionRequestKey,
  composerRef,
  submitActionRef,
}: ThreadViewProps = {}) {
  const { t } = useI18n();
  const store = useSessionsStore();
  const ready = useSessions((s) => s.ready);
  const openThreadId = useSessions((s) => s.openThreadId);
  const openThread = useSessions((s) => s.openThread);
  const threads = useSessions((s) => s.threads);
  const projects = useSessions((s) => s.projects);
  const agents = useSessions((s) => s.agents);
  const models = useSessions((s) => s.models);
  const accounts = useSessions((s) => s.accounts);
  const pending = useSessions((s) =>
    s.openThreadId
      ? (s.pending[s.openThreadId] ?? EMPTY_PENDING)
      : EMPTY_PENDING,
  );

  const isNarrow = useMediaQuery("(max-width: 719px)");

  // Fall back to `openThread.thread` so archiving the open thread when archived threads are hidden
  // never leaves the header blank.
  const thread: Thread | undefined = openThreadId
    ? (threads.find((candidate) => candidate.id === openThreadId) ??
      (openThread?.id === openThreadId ? openThread.thread : undefined))
    : undefined;
  const project = thread
    ? projects.find((candidate) => candidate.id === thread.projectId)
    : undefined;

  // New-session picker state (with per-project remembered defaults, never restoring "full").
  const [selectedProjectId, setSelectedProjectId] = useState(
    initialProjectId ?? "",
  );
  const effectiveProjectId =
    projects.find((p) => p.id === selectedProjectId)?.id ??
    projects[0]?.id ??
    "";
  const draftKey = openThreadId
    ? threadDraftKey(openThreadId)
    : effectiveProjectId
      ? newSessionDraftKey(effectiveProjectId)
      : undefined;

  const internalComposerRef = useRef<HTMLTextAreaElement | null>(null);
  const activeComposerRef = composerRef ?? internalComposerRef;

  const [draft, setDraft] = useState(() =>
    draftKey ? (loadDraft(draftKey) ?? "") : "",
  );
  const [composerError, setComposerError] = useState<string>();
  const [actionError, setActionError] = useState<string>();

  const draftRef = useRef(draft);
  const draftKeyRef = useRef<string | undefined>(draftKey);
  const sendingRef = useRef(false);
  const draftWriterRef = useRef<DraftWriter | null>(null);
  const pendingCaretEndRef = useRef<{ key: string; pos: number } | null>(
    draftKey && draft.length > 0 ? { key: draftKey, pos: draft.length } : null,
  );

  const getDraftWriter = useCallback((): DraftWriter => {
    if (!draftWriterRef.current) {
      draftWriterRef.current = createDraftWriter();
    }
    return draftWriterRef.current;
  }, []);

  useEffect(() => {
    draftRef.current = draft;
  }, [draft]);

  // Flush the previous draft immediately when leaving a thread/project, then restore the new one.
  useEffect(() => {
    if (draftKeyRef.current === draftKey) return;
    draftWriterRef.current?.flush();
    draftKeyRef.current = draftKey;
    const restored = draftKey ? (loadDraft(draftKey) ?? "") : "";
    draftRef.current = restored;
    setDraft(restored);
    setComposerError(undefined);
    pendingCaretEndRef.current =
      draftKey !== undefined ? { key: draftKey, pos: restored.length } : null;
  }, [draftKey]);

  // Put the caret at the end once a restored draft commits to the mounted textarea.
  useLayoutEffect(() => {
    const pendingCaret = pendingCaretEndRef.current;
    if (!pendingCaret || pendingCaret.key !== draftKey) return;
    const el = activeComposerRef.current;
    if (!el) return;
    if (draft.length !== pendingCaret.pos) return;
    pendingCaretEndRef.current = null;
    const pos = pendingCaret.pos;
    try {
      if (typeof el.setSelectionRange === "function") {
        el.setSelectionRange(pos, pos);
      } else {
        el.selectionStart = pos;
        el.selectionEnd = pos;
      }
    } catch {
      // Non-selectable textarea or minimal test DOM.
    }
  }, [draftKey, draft, thread, activeComposerRef]);

  // Flush any throttled draft write when the window hides/closes or the view unmounts.
  useEffect(() => {
    const flushDrafts = () => {
      draftWriterRef.current?.flush();
    };
    const onVisibilityChange = () => {
      if (
        typeof document !== "undefined" &&
        document.visibilityState === "hidden"
      ) {
        flushDrafts();
      }
    };
    if (typeof window !== "undefined") {
      window.addEventListener("pagehide", flushDrafts);
      window.addEventListener("beforeunload", flushDrafts);
    }
    if (typeof document !== "undefined") {
      document.addEventListener("visibilitychange", onVisibilityChange);
    }
    return () => {
      if (typeof window !== "undefined") {
        window.removeEventListener("pagehide", flushDrafts);
        window.removeEventListener("beforeunload", flushDrafts);
      }
      if (typeof document !== "undefined") {
        document.removeEventListener("visibilitychange", onVisibilityChange);
      }
      draftWriterRef.current?.dispose();
      draftWriterRef.current = null;
    };
  }, []);

  const handleComposerEdit = useCallback(
    (next: string) => {
      pendingCaretEndRef.current = null;
      draftRef.current = next;
      setDraft(next);
      setComposerError(undefined);
      if (draftKey) {
        getDraftWriter().schedule(draftKey, next);
      }
    },
    [draftKey, getDraftWriter],
  );

  const handleComposerHistoryChange = useCallback((next: string) => {
    pendingCaretEndRef.current = null;
    draftRef.current = next;
    setDraft(next);
    setComposerError(undefined);
  }, []);

  const [newOptions, setNewOptions] = useState<NewSessionOptions>({});
  const [selectedAccountByAgent, setSelectedAccountByAgent] = useState<
    Partial<Record<Agent, string>>
  >({});
  const [creating, setCreating] = useState(false);
  const restoredProjectKeyRef = useRef<string>("");

  // Open-thread picker state (keyed by thread id so incoming thread-upsert never overwrites edits
  // or restores one-shot "full" access after a message is sent).
  const [threadDraft, setThreadDraft] = useState<ThreadDraftOptions>();
  const initialThreadAccessOverrideRef = useRef(new Map<string, AccessMode>());

  // Dialogs: rename, remove confirmation, and external link confirmation.
  const [renameOpen, setRenameOpen] = useState(false);
  const [renameValue, setRenameValue] = useState("");
  const [removeOpen, setRemoveOpen] = useState(false);
  const [dialogBusy, setDialogBusy] = useState(false);
  const [pendingLink, setPendingLink] = useState<string | null>(null);

  // Shared approval/question submission locks, quiet error lines, drafts, and dock action flags.
  const approvalInFlightRef = useRef(new Set<string>());
  const [approvalLockedIds, setApprovalLockedIds] = useState<
    Record<string, true>
  >({});
  const [approvalErrors, setApprovalErrors] = useState<Record<string, string>>(
    {},
  );
  const questionInFlightRef = useRef(new Set<string>());
  const [questionLockedIds, setQuestionLockedIds] = useState<
    Record<string, true>
  >({});
  const [questionErrors, setQuestionErrors] = useState<Record<string, string>>(
    {},
  );
  const [questionDrafts, setQuestionDrafts] = useState<Record<string, string>>(
    {},
  );
  const [removingQueuedIds, setRemovingQueuedIds] = useState<
    Record<string, true>
  >({});
  const [resuming, setResuming] = useState(false);
  const [retryingFailure, setRetryingFailure] = useState(false);

  // Polite live region for the open thread's state transitions.
  const [liveAnnouncement, setLiveAnnouncement] = useState("");
  const prevThreadStateRef = useRef<{
    id?: string;
    state?: Thread["state"];
  }>({});
  const prevReadStateRef = useRef<{
    id?: string;
    unread?: boolean;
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
  }, [initialProjectId, newSessionRequestKey]);

  // Announce open thread state transitions politely (never on initial mount or thread switch).
  useEffect(() => {
    const prev = prevThreadStateRef.current;
    const nextId = thread?.id;
    const nextState = thread?.state;
    if (prev.id !== nextId) {
      setLiveAnnouncement("");
    } else if (nextId && prev.state && prev.state !== nextState) {
      if (nextState === "waiting-approval") {
        setLiveAnnouncement(t("sessions.stateWaitingApproval"));
      } else if (nextState === "waiting-input") {
        setLiveAnnouncement(t("sessions.stateWaitingInput"));
      } else if (nextState === "failed") {
        setLiveAnnouncement(t("sessions.announceFailed"));
      } else if (nextState === "idle" && isActiveThreadState(prev.state)) {
        setLiveAnnouncement(t("sessions.announceFinished"));
      } else if (nextState === "running") {
        setLiveAnnouncement("");
      }
    }
    prevThreadStateRef.current = { id: nextId, state: nextState };
  }, [thread?.id, thread?.state, t]);

  // While the page is visible, mark the open thread read when it is opened unread
  // and when its turn completes (transitions from read to unread while open).
  useEffect(() => {
    const nextId = thread?.id;
    const nextUnread = thread?.unread;
    const prev = prevReadStateRef.current;
    if (nextId && nextUnread === true && isDocumentVisible()) {
      const justOpened = prev.id !== nextId;
      const becameUnread = prev.id === nextId && prev.unread === false;
      if (justOpened || becameUnread) {
        void store.updateThread({ id: nextId, unread: false }).catch(() => {});
      }
    }
    prevReadStateRef.current = { id: nextId, unread: nextUnread };
  }, [store, thread?.id, thread?.unread]);

  const availableAgents = useMemo(
    () => agents.filter((a) => a.available),
    [agents],
  );

  // Restore remembered per-project choices (agent, model, effort, access — never "full")
  // whenever entering a new session or switching the selected project.
  const agentsLoaded = agents.length > 0;
  useEffect(() => {
    if (openThreadId) {
      restoredProjectKeyRef.current = "";
      return;
    }
    if (!effectiveProjectId || !agentsLoaded) return;
    const restoreKey = effectiveProjectId;
    if (restoredProjectKeyRef.current === restoreKey) return;
    restoredProjectKeyRef.current = restoreKey;

    const saved = loadProjectDefaults(effectiveProjectId);
    if (!saved) {
      setNewOptions({});
      return;
    }
    const savedAgentInfo = saved.agent
      ? availableAgents.find((a) => a.agent === saved.agent)
      : undefined;
    if (saved.agent && !savedAgentInfo) {
      setNewOptions({});
      return;
    }
    const targetAgentInfo = savedAgentInfo ?? availableAgents[0];
    const offeredAccess = targetAgentInfo?.capabilities.access ?? [];
    const restoredAccess =
      saved.access && offeredAccess.some((o) => o.mode === saved.access)
        ? saved.access
        : undefined;

    setNewOptions({
      agent: savedAgentInfo?.agent,
      model: saved.model,
      effort: saved.effort,
      effortExplicit: false,
      access: restoredAccess,
      returnAccess: undefined,
    });
  }, [openThreadId, effectiveProjectId, agentsLoaded, availableAgents]);

  const chosenAgentInfo =
    availableAgents.find((a) => a.agent === newOptions.agent) ??
    availableAgents[0] ??
    agents[0];
  const newAccessOffers = chosenAgentInfo?.capabilities.access ?? [];
  const fallbackNewNonFullAccess =
    defaultAccessMode(newAccessOffers) ?? newAccessOffers[0]?.mode;
  const effectiveNewAccess: AccessMode | undefined =
    (newOptions.access &&
    newAccessOffers.some((o) => o.mode === newOptions.access)
      ? newOptions.access
      : undefined) ?? fallbackNewNonFullAccess;
  const newReturnAccess: AccessMode | undefined =
    newOptions.returnAccess &&
    newOptions.returnAccess !== "full" &&
    newAccessOffers.some((o) => o.mode === newOptions.returnAccess)
      ? newOptions.returnAccess
      : fallbackNewNonFullAccess;

  const newSessionAgent =
    !openThreadId && chosenAgentInfo?.available
      ? chosenAgentInfo.agent
      : undefined;
  const newSessionSupportsAccounts = Boolean(
    !openThreadId && chosenAgentInfo?.capabilities.accounts,
  );
  const newSelectedAccountId = chosenAgentInfo
    ? selectedAccountByAgent[chosenAgentInfo.agent]
    : undefined;
  const newAccountsEntry = chosenAgentInfo
    ? accounts[chosenAgentInfo.agent]
    : undefined;
  const newSelectedAccount = newAccountsEntry?.accounts.find(
    (a) => a.id === newSelectedAccountId,
  );
  const newModelsAccountId = newSessionSupportsAccounts
    ? newSelectedAccount?.id
    : undefined;
  const newModelsEntry = chosenAgentInfo
    ? models[modelsCacheKey(chosenAgentInfo.agent, newModelsAccountId)]
    : undefined;

  const newModelState = useMemo(
    () =>
      resolveModelState({
        modelsEntry: newModelsEntry,
        selectedModelId: newOptions.model,
        selectedEffort: newOptions.effort,
        effortExplicit: newOptions.effortExplicit,
      }),
    [
      newModelsEntry,
      newOptions.model,
      newOptions.effort,
      newOptions.effortExplicit,
    ],
  );

  // Load accounts & models for the chosen new-session agent.
  useEffect(() => {
    if (!newSessionAgent) return;
    if (newSessionSupportsAccounts) {
      void store.loadAccounts(newSessionAgent).catch(() => {});
    }
    void store.loadModels(newSessionAgent, newModelsAccountId).catch(() => {});
  }, [store, newSessionAgent, newSessionSupportsAccounts, newModelsAccountId]);

  // Drop a saved effort not offered by the new-session model only after its list has loaded.
  useEffect(() => {
    if (openThreadId || !newModelState.shouldDropEffort) return;
    setNewOptions((prev) =>
      prev.effort !== undefined ? { ...prev, effort: undefined } : prev,
    );
  }, [openThreadId, newModelState.shouldDropEffort]);

  // Open-thread agent info, models, accounts, and per-thread composer draft options.
  const openAgent = thread?.agent;
  const openAccountId = thread?.accountId;
  const threadAgentInfo = openAgent
    ? agents.find((a) => a.agent === openAgent)
    : undefined;
  const threadAccessOffers =
    threadAgentInfo?.capabilities.access ?? EMPTY_ACCESS_OFFERS;
  const fallbackThreadNonFullAccess: AccessMode =
    defaultAccessMode(threadAccessOffers) ??
    (thread && thread.access !== "full" ? thread.access : "edit");

  const initialThreadDraft = useMemo<ThreadDraftOptions | undefined>(() => {
    if (!thread) return undefined;
    const pendingOverride = initialThreadAccessOverrideRef.current.get(
      thread.id,
    );
    let initialAccess: AccessMode;
    if (pendingOverride) {
      initialAccess = pendingOverride;
    } else if (thread.access === "full") {
      const remembered = loadProjectDefaults(thread.projectId)?.access;
      initialAccess =
        remembered && threadAccessOffers.some((o) => o.mode === remembered)
          ? remembered
          : fallbackThreadNonFullAccess;
    } else {
      initialAccess = thread.access;
    }
    return {
      threadId: thread.id,
      model: thread.model,
      effort: thread.effort,
      effortExplicit: false,
      access: initialAccess,
      returnAccess: undefined,
    };
  }, [thread, threadAccessOffers, fallbackThreadNonFullAccess]);

  const activeThreadDraft =
    thread && threadDraft?.threadId === thread.id
      ? threadDraft
      : initialThreadDraft;

  // Sync per-thread draft options once when a thread opens (consuming any one-shot override).
  useEffect(() => {
    if (!thread || !initialThreadDraft) return;
    if (threadDraft?.threadId === thread.id) return;
    initialThreadAccessOverrideRef.current.delete(thread.id);
    setThreadDraft(initialThreadDraft);
  }, [thread, initialThreadDraft, threadDraft?.threadId]);

  // Load models (and accounts for dot color consistency) for the open thread.
  const threadSupportsAccounts = Boolean(
    threadAgentInfo?.capabilities.accounts,
  );
  useEffect(() => {
    if (!openAgent) return;
    void store.loadModels(openAgent, openAccountId).catch(() => {});
    if (threadSupportsAccounts) {
      void store.loadAccounts(openAgent).catch(() => {});
    }
  }, [store, openAgent, openAccountId, threadSupportsAccounts]);

  const threadModelsEntry = openAgent
    ? models[modelsCacheKey(openAgent, openAccountId)]
    : undefined;
  const threadModelState = useMemo(
    () =>
      resolveModelState({
        modelsEntry: threadModelsEntry,
        selectedModelId: activeThreadDraft?.model,
        selectedEffort: activeThreadDraft?.effort,
        effortExplicit: activeThreadDraft?.effortExplicit,
      }),
    [
      threadModelsEntry,
      activeThreadDraft?.model,
      activeThreadDraft?.effort,
      activeThreadDraft?.effortExplicit,
    ],
  );

  // Drop a saved effort not offered by the open thread's model only after its list has loaded.
  useEffect(() => {
    if (!thread || !threadModelState.shouldDropEffort) return;
    setThreadDraft((prev) => {
      const base = prev?.threadId === thread.id ? prev : initialThreadDraft;
      if (!base || base.effort === undefined) return prev;
      return { ...base, effort: undefined };
    });
  }, [thread, threadModelState.shouldDropEffort, initialThreadDraft]);

  const requestNewSessionModels = useCallback(
    (agent: Agent) => {
      const info = agents.find((a) => a.agent === agent);
      const acctId = info?.capabilities.accounts
        ? selectedAccountByAgent[agent]
        : undefined;
      void store.loadModels(agent, acctId).catch(() => {});
    },
    [store, agents, selectedAccountByAgent],
  );

  const requestOpenThreadModels = useCallback(
    (agent: Agent) => {
      void store.loadModels(agent, openAccountId).catch(() => {});
    },
    [store, openAccountId],
  );

  const persistNewSessionDefaults = useCallback(
    (
      projectId: string,
      next: {
        agent?: Agent;
        model?: string;
        effort?: string;
        access?: AccessMode;
        previousAccess?: AccessMode;
      },
    ) => {
      if (!projectId) return;
      saveProjectDefaults(projectId, next);
    },
    [],
  );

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
  const history = useMemo(() => threadHistory(items), [items]);

  const running = thread ? isActiveThreadState(thread.state) : false;
  const showWorkingRow =
    thread?.state === "running" || thread?.state === "queued";
  const waitingApprovals = useMemo(
    () =>
      items
        .filter(
          (item): item is Extract<Item, { type: "approval" }> =>
            item.type === "approval" && item.status === "in-progress",
        )
        .sort((a, b) => a.seq - b.seq || a.createdAt - b.createdAt),
    [items],
  );
  const waitingQuestions = useMemo(
    () =>
      items
        .filter(
          (item): item is Extract<Item, { type: "question" }> =>
            item.type === "question" && item.status === "in-progress",
        )
        .sort((a, b) => a.seq - b.seq || a.createdAt - b.createdAt),
    [items],
  );
  const hasWaitingApproval = waitingApprovals.length > 0;

  const lastTurnUserMessage = useMemo(() => {
    if (!thread) return undefined;
    for (let i = items.length - 1; i >= 0; i--) {
      const item = items[i];
      if (item.type === "user-message" && item.turn === thread.turn) {
        return item;
      }
    }
    for (let i = items.length - 1; i >= 0; i--) {
      const item = items[i];
      if (item.type === "user-message") {
        return item;
      }
    }
    return undefined;
  }, [items, thread]);

  // Release submission locks once the engine returns the updated item (status !== "in-progress").
  useEffect(() => {
    if (!threadId) return;
    const waitingKeys = new Set<string>();
    for (const item of items) {
      if (
        (item.type === "approval" || item.type === "question") &&
        item.status === "in-progress"
      ) {
        waitingKeys.add(`${threadId}:${item.id}`);
      }
    }
    const prefix = `${threadId}:`;
    for (const key of [...approvalInFlightRef.current]) {
      if (key.startsWith(prefix) && !waitingKeys.has(key)) {
        approvalInFlightRef.current.delete(key);
      }
    }
    for (const key of [...questionInFlightRef.current]) {
      if (key.startsWith(prefix) && !waitingKeys.has(key)) {
        questionInFlightRef.current.delete(key);
      }
    }
    setApprovalLockedIds((prev) => {
      let changed = false;
      const next: Record<string, true> = {};
      for (const [key, value] of Object.entries(prev)) {
        if (key.startsWith(prefix) && !waitingKeys.has(key)) {
          changed = true;
        } else {
          next[key] = value;
        }
      }
      return changed ? next : prev;
    });
    setQuestionLockedIds((prev) => {
      let changed = false;
      const next: Record<string, true> = {};
      for (const [key, value] of Object.entries(prev)) {
        if (key.startsWith(prefix) && !waitingKeys.has(key)) {
          changed = true;
        } else {
          next[key] = value;
        }
      }
      return changed ? next : prev;
    });
  }, [threadId, items]);

  const handleDecideApproval = useCallback(
    async (itemId: string, choice: ApprovalChoice) => {
      if (!threadId) return;
      const key = `${threadId}:${itemId}`;
      if (approvalInFlightRef.current.has(key)) return;
      approvalInFlightRef.current.add(key);
      setApprovalLockedIds((prev) =>
        prev[key] ? prev : { ...prev, [key]: true },
      );
      setApprovalErrors((prev) => {
        if (!(key in prev)) return prev;
        const next = { ...prev };
        delete next[key];
        return next;
      });
      try {
        await store.answerApproval(threadId, itemId, choice);
      } catch {
        approvalInFlightRef.current.delete(key);
        setApprovalLockedIds((prev) => {
          if (!(key in prev)) return prev;
          const next = { ...prev };
          delete next[key];
          return next;
        });
        setApprovalErrors((prev) => ({
          ...prev,
          [key]: t("sessions.answerFailed"),
        }));
      }
    },
    [store, threadId, t],
  );

  const handleAnswerQuestion = useCallback(
    async (itemId: string, answer: string) => {
      if (!threadId) return;
      const trimmed = answer.trim();
      if (!trimmed) return;
      const key = `${threadId}:${itemId}`;
      if (questionInFlightRef.current.has(key)) return;
      questionInFlightRef.current.add(key);
      setQuestionLockedIds((prev) =>
        prev[key] ? prev : { ...prev, [key]: true },
      );
      setQuestionErrors((prev) => {
        if (!(key in prev)) return prev;
        const next = { ...prev };
        delete next[key];
        return next;
      });
      try {
        await store.answerQuestion(threadId, itemId, trimmed);
        setQuestionDrafts((prev) => {
          if (!(key in prev)) return prev;
          const next = { ...prev };
          delete next[key];
          return next;
        });
      } catch {
        questionInFlightRef.current.delete(key);
        setQuestionLockedIds((prev) => {
          if (!(key in prev)) return prev;
          const next = { ...prev };
          delete next[key];
          return next;
        });
        setQuestionErrors((prev) => ({
          ...prev,
          [key]: t("sessions.answerFailed"),
        }));
      }
    },
    [store, threadId, t],
  );

  const handleQuestionDraftChange = useCallback(
    (itemId: string, nextValue: string) => {
      if (!threadId) return;
      const key = `${threadId}:${itemId}`;
      setQuestionDrafts((prev) => ({ ...prev, [key]: nextValue }));
    },
    [threadId],
  );

  const handleRemoveQueued = useCallback(
    async (messageId: string) => {
      if (!threadId) return;
      setActionError(undefined);
      setRemovingQueuedIds((prev) =>
        prev[messageId] ? prev : { ...prev, [messageId]: true },
      );
      try {
        await store.removeQueued(threadId, messageId);
      } catch (error) {
        setActionError(error instanceof Error ? error.message : String(error));
      } finally {
        setRemovingQueuedIds((prev) => {
          if (!(messageId in prev)) return prev;
          const next = { ...prev };
          delete next[messageId];
          return next;
        });
      }
    },
    [store, threadId],
  );

  const handleTryAgainFailure = useCallback(async () => {
    if (
      !threadId ||
      !thread ||
      running ||
      !lastTurnUserMessage ||
      retryingFailure
    ) {
      return;
    }
    const draftOptions = activeThreadDraft ?? initialThreadDraft;
    const currentAccess = draftOptions?.access ?? fallbackThreadNonFullAccess;
    const turnOptions = resolveTurnOptions({
      modelsEntry: threadModelsEntry,
      selectedModelId: draftOptions?.model,
      selectedEffort: draftOptions?.effort,
      effortExplicit: draftOptions?.effortExplicit,
      access: currentAccess,
    });
    if (currentAccess === "full" && draftOptions) {
      const revertTo =
        draftOptions.returnAccess && draftOptions.returnAccess !== "full"
          ? draftOptions.returnAccess
          : fallbackThreadNonFullAccess;
      setThreadDraft({
        ...draftOptions,
        access: revertTo,
        returnAccess: undefined,
      });
    }
    setActionError(undefined);
    setRetryingFailure(true);
    try {
      await store.send(
        threadId,
        lastTurnUserMessage.text,
        turnOptions,
        lastTurnUserMessage.attachments,
      );
    } finally {
      setRetryingFailure(false);
    }
  }, [
    threadId,
    thread,
    running,
    lastTurnUserMessage,
    retryingFailure,
    activeThreadDraft,
    initialThreadDraft,
    fallbackThreadNonFullAccess,
    threadModelsEntry,
    store,
  ]);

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
    if (!threadId || !thread || !activeThreadDraft || sendingRef.current) {
      return;
    }
    const rawDraft = draft;
    const text = rawDraft.trim();
    if (!text) return;

    const sendThreadId = threadId;
    const sendKey = threadDraftKey(sendThreadId);
    const currentAccess = activeThreadDraft.access;
    const turnOptions = resolveTurnOptions({
      modelsEntry: threadModelsEntry,
      selectedModelId: activeThreadDraft.model,
      selectedEffort: activeThreadDraft.effort,
      effortExplicit: activeThreadDraft.effortExplicit,
      access: currentAccess,
    });

    sendingRef.current = true;
    setActionError(undefined);
    setComposerError(undefined);
    try {
      const result = await store.send(sendThreadId, text, turnOptions);
      if (!result.ok) {
        store.dismissPending(sendThreadId, result.clientMsgId);
        if (draftKeyRef.current === sendKey) {
          setComposerError(result.error);
        }
        return;
      }

      if (currentAccess === "full" && draftKeyRef.current === sendKey) {
        const revertTo =
          activeThreadDraft.returnAccess &&
          activeThreadDraft.returnAccess !== "full"
            ? activeThreadDraft.returnAccess
            : fallbackThreadNonFullAccess;
        setThreadDraft({
          ...activeThreadDraft,
          access: revertTo,
          returnAccess: undefined,
        });
      }

      getDraftWriter().clear(sendKey);
      if (draftKeyRef.current === sendKey && draftRef.current === rawDraft) {
        draftRef.current = "";
        setDraft("");
      }
    } finally {
      sendingRef.current = false;
    }
  }, [
    threadId,
    thread,
    activeThreadDraft,
    draft,
    threadModelsEntry,
    fallbackThreadNonFullAccess,
    getDraftWriter,
    store,
  ]);

  const handleSendNewSession = useCallback(async () => {
    const text = draft.trim();
    if (
      !text ||
      creating ||
      !effectiveProjectId ||
      !chosenAgentInfo ||
      !chosenAgentInfo.available ||
      !effectiveNewAccess
    ) {
      return;
    }
    if (chosenAgentInfo.capabilities.accounts && !newSelectedAccount) {
      return;
    }

    const turnOptions = resolveTurnOptions({
      modelsEntry: newModelsEntry,
      selectedModelId: newOptions.model,
      selectedEffort: newOptions.effort,
      effortExplicit: newOptions.effortExplicit,
      access: effectiveNewAccess,
    });

    const rememberedAccess =
      effectiveNewAccess === "full"
        ? (newReturnAccess ?? fallbackNewNonFullAccess)
        : effectiveNewAccess;

    persistNewSessionDefaults(effectiveProjectId, {
      agent: chosenAgentInfo.agent,
      model: newOptions.model,
      effort: newModelState.effectiveEffort,
      access: effectiveNewAccess,
      previousAccess: newReturnAccess ?? fallbackNewNonFullAccess,
    });

    const newKey = newSessionDraftKey(effectiveProjectId);
    setActionError(undefined);
    setComposerError(undefined);
    setCreating(true);
    try {
      const created = await store.createThread({
        projectId: effectiveProjectId,
        agent: chosenAgentInfo.agent,
        access: turnOptions.access,
        ...(turnOptions.model !== undefined
          ? { model: turnOptions.model }
          : {}),
        ...(turnOptions.effort !== undefined
          ? { effort: turnOptions.effort }
          : {}),
        ...(newSelectedAccount
          ? {
              accountId: newSelectedAccount.id,
              accountName: newSelectedAccount.name,
            }
          : {}),
      });
      if (effectiveNewAccess === "full" && rememberedAccess) {
        initialThreadAccessOverrideRef.current.set(
          created.id,
          rememberedAccess,
        );
        setNewOptions((prev) => ({
          ...prev,
          access: rememberedAccess,
          returnAccess: undefined,
        }));
      }
      getDraftWriter().clear(newKey);
      draftRef.current = "";
      setDraft("");
      await store.openThread(created.id);
      const result = await store.send(created.id, text, turnOptions);
      if (!result.ok) {
        store.dismissPending(created.id, result.clientMsgId);
        if (draftKeyRef.current === threadDraftKey(created.id)) {
          draftRef.current = text;
          setDraft(text);
          setComposerError(result.error);
        }
      }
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
    effectiveNewAccess,
    newSelectedAccount,
    newModelsEntry,
    newOptions.model,
    newOptions.effort,
    newOptions.effortExplicit,
    newReturnAccess,
    fallbackNewNonFullAccess,
    newModelState.effectiveEffort,
    persistNewSessionDefaults,
    getDraftWriter,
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
    if (!threadId || resuming) return;
    setActionError(undefined);
    setResuming(true);
    try {
      await store.resume(threadId);
    } catch (error) {
      setActionError(error instanceof Error ? error.message : String(error));
    } finally {
      setResuming(false);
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
    const requiresAccount = Boolean(chosenAgentInfo?.capabilities.accounts);
    const missingRequiredAccount = requiresAccount && !newSelectedAccount;
    const canSendNew = Boolean(
      !creating &&
      effectiveProjectId &&
      chosenAgentInfo?.available &&
      effectiveNewAccess &&
      !missingRequiredAccount,
    );

    const handleSelectNewModel = (
      agent: Agent,
      modelId: string | undefined,
    ) => {
      const agentInfo = agents.find((a) => a.agent === agent);
      const nextOffers = agentInfo?.capabilities.access ?? [];
      const switchingAgent = agent !== chosenAgentInfo?.agent;
      const prevNonFull =
        effectiveNewAccess === "full" ? newReturnAccess : effectiveNewAccess;
      const nextAccess = switchingAgent
        ? prevNonFull && nextOffers.some((o) => o.mode === prevNonFull)
          ? prevNonFull
          : defaultAccessMode(nextOffers)
        : effectiveNewAccess;
      const nextAccountId = agentInfo?.capabilities.accounts
        ? selectedAccountByAgent[agent]
        : undefined;
      const entry = models[modelsCacheKey(agent, nextAccountId)];
      let nextEffort = switchingAgent ? undefined : newOptions.effort;
      if (!switchingAgent && entry?.status === "ready") {
        const nextModel = modelId
          ? findModelById(entry.models, modelId)?.model
          : entry.models.find((m) => m.isDefault);
        const nextEfforts = nextModel ? modelEfforts(nextModel) : [];
        if (nextEffort && !nextEfforts.includes(nextEffort)) {
          nextEffort = undefined;
        }
      }

      setNewOptions({
        agent,
        model: modelId,
        effort: nextEffort,
        effortExplicit: true,
        access: nextAccess,
        returnAccess: switchingAgent ? undefined : newOptions.returnAccess,
      });

      persistNewSessionDefaults(effectiveProjectId, {
        agent,
        model: modelId,
        effort: nextEffort,
        access: nextAccess,
        previousAccess: switchingAgent
          ? undefined
          : (newReturnAccess ?? fallbackNewNonFullAccess),
      });
    };

    const handleSelectNewEffort = (effort: string | undefined) => {
      const baseModel =
        newOptions.model && newModelState.matched
          ? newModelState.matched.id
          : newOptions.model;
      setNewOptions((prev) => ({
        ...prev,
        model: baseModel,
        effort,
        effortExplicit: true,
      }));
      if (chosenAgentInfo) {
        persistNewSessionDefaults(effectiveProjectId, {
          agent: chosenAgentInfo.agent,
          model: baseModel,
          effort,
          access: effectiveNewAccess,
          previousAccess: newReturnAccess ?? fallbackNewNonFullAccess,
        });
      }
    };

    const handleSelectNewAccess = (mode: AccessMode) => {
      const priorNonFull =
        effectiveNewAccess && effectiveNewAccess !== "full"
          ? effectiveNewAccess
          : (newReturnAccess ?? fallbackNewNonFullAccess);
      setNewOptions((prev) => ({
        ...prev,
        access: mode,
        returnAccess: mode === "full" ? priorNonFull : undefined,
      }));
      if (chosenAgentInfo) {
        persistNewSessionDefaults(effectiveProjectId, {
          agent: chosenAgentInfo.agent,
          model: newOptions.model,
          effort: newModelState.effectiveEffort,
          access: mode,
          previousAccess: priorNonFull,
        });
      }
    };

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
                  <Select
                    value={effectiveProjectId}
                    disabled={creating || projects.length === 0}
                    onValueChange={(nextValue) => {
                      if (nextValue === ADD_PROJECT_VALUE) {
                        void handleAddProject();
                        return;
                      }
                      setSelectedProjectId(nextValue);
                    }}
                  >
                    <SelectTrigger
                      id="sessions-new-project"
                      size="sm"
                      aria-label={t("sessions.project")}
                      data-slot="project-select"
                      className="w-auto min-w-44 max-w-full"
                    >
                      <span className="flex min-w-0 items-center gap-1.5">
                        <Folder
                          aria-hidden="true"
                          className="size-3.5 shrink-0 text-muted-foreground"
                        />
                        <SelectValue
                          placeholder={t("sessions.chooseProject")}
                        />
                      </span>
                    </SelectTrigger>
                    <SelectContent position="popper">
                      {projects.map((proj) => (
                        <SelectItem key={proj.id} value={proj.id}>
                          {proj.name}
                        </SelectItem>
                      ))}
                      {canPickFolder && (
                        <>
                          <SelectSeparator />
                          <SelectItem value={ADD_PROJECT_VALUE}>
                            {t("sessions.addProjectOption")}
                          </SelectItem>
                        </>
                      )}
                    </SelectContent>
                  </Select>
                </div>

                <Composer
                  id="sessions-new-composer"
                  value={draft}
                  onChange={handleComposerEdit}
                  onSend={() => void handleSendNewSession()}
                  placeholder={t("sessions.askAnything")}
                  disabled={!canSendNew}
                  textareaRef={activeComposerRef}
                  error={composerError}
                  chips={
                    chosenAgentInfo ? (
                      <>
                        <ModelPicker
                          agents={agents}
                          selectedAgent={chosenAgentInfo.agent}
                          selectedModelId={newOptions.model}
                          allowAgentSwitch={true}
                          isNarrow={isNarrow}
                          disabled={creating}
                          modelsEntryFor={(agent) => {
                            const info = agents.find((a) => a.agent === agent);
                            const acctId = info?.capabilities.accounts
                              ? selectedAccountByAgent[agent]
                              : undefined;
                            return models[modelsCacheKey(agent, acctId)];
                          }}
                          accountNameFor={(agent) => {
                            const acctId = selectedAccountByAgent[agent];
                            if (!acctId) return undefined;
                            return accounts[agent]?.accounts.find(
                              (a) => a.id === acctId,
                            )?.name;
                          }}
                          onRequestModels={requestNewSessionModels}
                          onSelect={handleSelectNewModel}
                        />

                        {newModelState.showEffortChip && (
                          <EffortPicker
                            efforts={newModelState.availableEfforts}
                            value={newModelState.effectiveEffort}
                            isNarrow={isNarrow}
                            disabled={creating}
                            onSelect={handleSelectNewEffort}
                          />
                        )}

                        {effectiveNewAccess && (
                          <AccessPicker
                            agent={chosenAgentInfo.agent}
                            offers={newAccessOffers}
                            value={effectiveNewAccess}
                            returnMode={
                              newReturnAccess ??
                              fallbackNewNonFullAccess ??
                              effectiveNewAccess
                            }
                            isNarrow={isNarrow}
                            disabled={creating}
                            onSelect={handleSelectNewAccess}
                          />
                        )}

                        {chosenAgentInfo.capabilities.accounts && (
                          <AccountPicker
                            entry={newAccountsEntry}
                            selectedAccountId={newSelectedAccountId}
                            isNarrow={isNarrow}
                            disabled={creating}
                            onOpen={() => {
                              void store
                                .loadAccounts(chosenAgentInfo.agent)
                                .catch(() => {});
                            }}
                            onRetry={() => {
                              void store
                                .loadAccounts(chosenAgentInfo.agent)
                                .catch(() => {});
                            }}
                            onSelect={(account) => {
                              setSelectedAccountByAgent((prev) => ({
                                ...prev,
                                [chosenAgentInfo.agent]: account.id,
                              }));
                            }}
                            onOpenAccounts={
                              store.client.openPage
                                ? () => store.client.openPage?.("hesaplar")
                                : undefined
                            }
                          />
                        )}
                      </>
                    ) : null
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

  const currentThreadDraft: ThreadDraftOptions = activeThreadDraft ?? {
    threadId: thread.id,
    model: thread.model,
    effort: thread.effort,
    effortExplicit: false,
    access:
      thread.access === "full" ? fallbackThreadNonFullAccess : thread.access,
  };

  const handleSelectThreadModel = (
    _agent: Agent,
    modelId: string | undefined,
  ) => {
    let nextEffort = currentThreadDraft.effort;
    if (threadModelsEntry?.status === "ready") {
      const nextModel = modelId
        ? findModelById(threadModelsEntry.models, modelId)?.model
        : threadModelsEntry.models.find((m) => m.isDefault);
      const nextEfforts = nextModel ? modelEfforts(nextModel) : [];
      if (nextEffort && !nextEfforts.includes(nextEffort)) {
        nextEffort = undefined;
      }
    }
    setThreadDraft({
      ...currentThreadDraft,
      model: modelId,
      effort: nextEffort,
      effortExplicit: true,
    });
  };

  const handleSelectThreadEffort = (effort: string | undefined) => {
    const baseModel =
      currentThreadDraft.model && threadModelState.matched
        ? threadModelState.matched.id
        : currentThreadDraft.model;
    setThreadDraft({
      ...currentThreadDraft,
      model: baseModel,
      effort,
      effortExplicit: true,
    });
  };

  const handleSelectThreadAccess = (mode: AccessMode) => {
    const priorNonFull =
      currentThreadDraft.access !== "full"
        ? currentThreadDraft.access
        : (currentThreadDraft.returnAccess ?? fallbackThreadNonFullAccess);
    setThreadDraft({
      ...currentThreadDraft,
      access: mode,
      returnAccess: mode === "full" ? priorNonFull : undefined,
    });
  };

  const threadReturnMode: AccessMode =
    currentThreadDraft.returnAccess &&
    currentThreadDraft.returnAccess !== "full"
      ? currentThreadDraft.returnAccess
      : currentThreadDraft.access !== "full"
        ? currentThreadDraft.access
        : fallbackThreadNonFullAccess;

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

                case "approval": {
                  const key = `${activeThreadId}:${item.id}`;
                  return (
                    <ApprovalCard
                      key={item.id}
                      item={item}
                      placement="timeline"
                      primaryAction={false}
                      locked={Boolean(approvalLockedIds[key])}
                      error={approvalErrors[key]}
                      onDecide={(itemId, choice) =>
                        void handleDecideApproval(itemId, choice)
                      }
                    />
                  );
                }

                case "question": {
                  const key = `${activeThreadId}:${item.id}`;
                  return (
                    <QuestionCard
                      key={item.id}
                      item={item}
                      placement="timeline"
                      draft={questionDrafts[key] ?? ""}
                      onDraftChange={handleQuestionDraftChange}
                      locked={Boolean(questionLockedIds[key])}
                      error={questionErrors[key]}
                      onAnswer={(itemId, answer) =>
                        void handleAnswerQuestion(itemId, answer)
                      }
                    />
                  );
                }
              }
            })}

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

      <ComposerDock
        threadState={thread.state}
        running={running}
        error={thread.error}
        queued={queued}
        removingQueuedIds={removingQueuedIds}
        resuming={resuming}
        retryingFailure={retryingFailure}
        waitingApprovals={waitingApprovals}
        waitingQuestions={waitingQuestions}
        approvalLockedFor={(itemId) =>
          Boolean(approvalLockedIds[`${activeThreadId}:${itemId}`])
        }
        approvalErrorFor={(itemId) =>
          approvalErrors[`${activeThreadId}:${itemId}`]
        }
        onDecideApproval={(itemId, choice) =>
          void handleDecideApproval(itemId, choice)
        }
        questionDraftFor={(itemId) =>
          questionDrafts[`${activeThreadId}:${itemId}`] ?? ""
        }
        onQuestionDraftChange={handleQuestionDraftChange}
        questionLockedFor={(itemId) =>
          Boolean(questionLockedIds[`${activeThreadId}:${itemId}`])
        }
        questionErrorFor={(itemId) =>
          questionErrors[`${activeThreadId}:${itemId}`]
        }
        onAnswerQuestion={(itemId, answer) =>
          void handleAnswerQuestion(itemId, answer)
        }
        onRemoveQueued={(messageId) => void handleRemoveQueued(messageId)}
        onResume={() => void handleResume()}
        onOpenAccounts={
          store.client.openPage
            ? () => store.client.openPage?.("hesaplar")
            : undefined
        }
        onTryAgain={
          lastTurnUserMessage ? () => void handleTryAgainFailure() : undefined
        }
      />

      <div className="shrink-0 bg-background px-4 pt-2 pb-4 min-[720px]:px-6">
        <div className="mx-auto w-full max-w-[760px]">
          <Composer
            id="sessions-composer"
            value={draft}
            onChange={handleComposerEdit}
            onHistoryChange={handleComposerHistoryChange}
            onSend={() => void handleSendOpenThread()}
            onStop={() => void handleStop()}
            placeholder={t("sessions.messagePlaceholder")}
            running={running}
            sendVariant={hasWaitingApproval ? "outline" : "default"}
            textareaRef={activeComposerRef}
            history={history}
            historyKey={activeThreadId}
            error={composerError}
            chips={
              <>
                <ModelPicker
                  agents={agents}
                  selectedAgent={thread.agent}
                  selectedModelId={currentThreadDraft.model}
                  allowAgentSwitch={false}
                  isNarrow={isNarrow}
                  modelsEntryFor={(agent) =>
                    models[modelsCacheKey(agent, thread.accountId)]
                  }
                  accountNameFor={() => thread.accountName ?? thread.accountId}
                  onRequestModels={requestOpenThreadModels}
                  onSelect={handleSelectThreadModel}
                />

                {threadModelState.showEffortChip && (
                  <EffortPicker
                    efforts={threadModelState.availableEfforts}
                    value={threadModelState.effectiveEffort}
                    isNarrow={isNarrow}
                    onSelect={handleSelectThreadEffort}
                  />
                )}

                {threadAccessOffers.length > 0 && (
                  <AccessPicker
                    agent={thread.agent}
                    offers={threadAccessOffers}
                    value={currentThreadDraft.access}
                    returnMode={threadReturnMode}
                    isNarrow={isNarrow}
                    onSelect={handleSelectThreadAccess}
                  />
                )}

                {(threadSupportsAccounts || thread.agent === "claude") && (
                  <AccountReadOnlyChip
                    accountId={thread.accountId}
                    accountName={thread.accountName}
                    accounts={accounts[thread.agent]?.accounts}
                  />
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
