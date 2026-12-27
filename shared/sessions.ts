/** Shared session wire types mirrored from `crates/relay-agents/src/model.rs`. */

export type Agent = "claude" | "codex" | "antigravity";

export type AccessMode = "read" | "ask" | "edit" | "auto" | "full" | "refuse";

export type ThreadState =
  | "idle"
  | "queued"
  | "running"
  | "waiting-approval"
  | "waiting-input"
  | "failed"
  | "interrupted";

export type FailureClass =
  | "usage-limit"
  | "signed-out"
  | "provider"
  | "transport"
  | "permission"
  | "validation"
  | "unknown";

export interface Failure {
  class: FailureClass;
  text: string;
  resetsAt?: number;
}

export interface Project {
  id: string;
  path: string;
  name: string;
  phone: boolean;
  createdAt: number;
  /** Its folder was not there when the engine last looked. Present only when so. */
  missing?: boolean;
}

export interface Thread {
  id: string;
  projectId: string;
  agent: Agent;
  accountId?: string;
  accountName?: string;
  nativeId?: string;
  title: string;
  model?: string;
  effort?: string;
  access: AccessMode;
  state: ThreadState;
  unread: boolean;
  pinned: boolean;
  archived: boolean;
  error?: Failure;
  turn: number;
  createdAt: number;
  updatedAt: number;
  /** Kept from paired phones although its project is open to them (C1a-2): an imported session
   * starts so, and the desktop sets and clears it with `thread.update`. Present only when set,
   * and only on the desktop: a phone never receives a thread that has it. */
  notForPhones?: boolean;
  /** How many commands the thread's last turn left running in the background (a development
   * server, a watcher), as the agent last said: Codex reports them. Absent when none is known; the
   * engine reads it again every 5 s while it is above 0 (a reading that fails keeps it, and the
   * next one waits longer, up to 30 s), and `thread.stopCommands` ends them. */
  backgroundCommands?: number;
  /** Unix ms at which the thread continues by itself (`thread.continueAt`): the renewal of the
   * usage limit its last turn hit. A later message, Stop, the start of any turn, the thread's
   * removal or `thread.continueCancel` takes it away. */
  continueAt?: number;
  /** The working copy Relay made for this thread (R4f): a git worktree outside the project's
   * folder, on its own branch, where every turn runs. Absent for a thread that runs in its
   * project's folder. */
  worktree?: ThreadWorktree;
  /** The last restore of its working copy, while it can be undone (until its next turn starts)
   * (R4g). Absent when there is nothing to undo. Devices receive it too, and never act on it. */
  restore?: ThreadRestore;
  /** The thread whose agent gave this one its work: it is a sub-session of that one, shown under
   * it, and is kept from phones, archived and removed with it. */
  parentId?: string;
}

/** A thread's last restore of its working copy (R4g). */
export interface ThreadRestore {
  /** The copy was put back as it was before this turn. */
  turn: number;
  /** When, Unix ms. */
  at: number;
  /** The restore stopped part way (T7): the copy is not all the way back. Sent only when true. */
  partial?: true;
}

/** How a path changes when the working copy is put back (R4g), from the copy as it is now. */
export type RestoreChange =
  /** The file comes back. */
  | "back"
  /** Its content or mode goes back. */
  | "changed"
  /** It is deleted: the target does not have it. */
  | "gone";

/** One path a restore changes (R4g). */
export interface RestorePath {
  path: string;
  change: RestoreChange;
  /** It also differs between the thread's last end point and now: it was changed outside the
   * agent since its last turn. Sent only when true. */
  outside?: true;
}

/** What putting the working copy back would change (`restore.preview`, R4g). */
export interface RestorePreview {
  /** As asked; absent for the undo of the last restore. */
  turn?: number;
  /** At most the first 500. */
  paths: RestorePath[];
  /** Paths beyond the first 500, not listed. */
  more: number;
  /** What is staged changes too. */
  staged: boolean;
  /** Turns after `turn` whose changes this also undoes (0 for the undo). */
  laterTurns: number;
  /** Opaque: `restore.apply` gives it back, and is refused when the copy changed since. */
  fingerprint: string;
}

/** A thread's working copy (R4f). */
export interface ThreadWorktree {
  /** The working copy's folder, absolute, as Relay made it. */
  path: string;
  /** The branch Relay made for it: "relay/<name>". */
  branch: string;
  /** The full id of the commit it started from. */
  base: string;
  /** Relay deleted it (`worktree.remove`). Sent only when true. */
  removed?: true;
}

/** Where a new working copy of a project would start (`worktree.base`). */
export interface WorktreeBase {
  /** The full id of the project folder's `HEAD` commit. */
  commit: string;
  /** That id as git abbreviates it. */
  short: string;
  /** The commit's first line, at most 200 characters, cut with "…". */
  subject: string;
  /** The branch checked out in the project's folder; absent when `HEAD` is detached. */
  branch?: string;
  /** The folder the copy would be made in: `<working copies folder>/<project name>`. */
  folder: string;
}

/** What deleting a thread's working copy would lose (`worktree.inspect`). */
export interface WorktreeInspection {
  path: string;
  branch: string;
  base: string;
  /** The folder is still there and still a working copy of the project's repository. */
  exists: boolean;
  /** How many uncommitted changes it has (tracked and untracked, not ignored); 0 when gone. */
  changed: number;
  /** The first 20 of those paths, relative to the copy. */
  files: string[];
  /** The status listing was cut, so `changed` counts only part of the changes. Sent only when
   * true. */
  changedMore?: true;
  /** Ignored files and folders in the copy (a folder counted once). Deleting the copy deletes
   * them too. */
  ignored: number;
  /** More ignored entries than `ignored` counts (the listing was cut). Sent only when true. */
  ignoredMore?: true;
  /** Commits the copy's `HEAD` holds that no branch, tag or remote-tracking ref holds: they are
   * lost with the copy. At most 1,000. */
  lostCommits: number;
  /** False only when the branch still points at `base`: it goes with the copy then. */
  keepsBranch: boolean;
  /** Opaque: `worktree.remove` sends it back, and is refused when the copy changed since. */
  fingerprint: string;
}

/** One path `git status` lists in the thread's folder, staged or not (`commit.preview`, R4h). */
export interface CommitFile {
  /** Relative to the folder, `/` separators. */
  path: string;
  /** A staged rename's old path. */
  oldPath?: string;
  /** What is staged for it; absent when nothing is. */
  staged?: "added" | "modified" | "deleted" | "renamed";
  /** What is not staged; absent when nothing is. */
  unstaged?: "modified" | "deleted" | "untracked";
  /** Lines added and removed by what is staged; absent for a binary file and when nothing is
   * staged. */
  added?: number;
  removed?: number;
  /** Its name or content looks like a secret: Relay never stages or commits it. */
  secret?: true;
  /** git runs a filter for it (such as Git LFS): Relay does not stage it. */
  filtered?: true;
  /** An untracked folder git lists as one entry (`dir/`): another git repository inside this
   * one. Relay never stages it (C18). */
  nested?: true;
}

/** What a commit from the thread's folder would hold (`commit.preview`, R4h). */
export interface CommitPreview {
  /** The checked-out branch without `refs/heads/`; absent when `HEAD` is detached. */
  branch?: string;
  /** The branch is the repository's default branch. */
  defaultBranch?: true;
  /** The commit `HEAD` names; absent when the branch has no commit yet. */
  head?: { commit: string; short: string; subject: string };
  /** Author and committer of the commit, from the owner's git settings. */
  identity: { name: string; email: string };
  /** Every listed path, in git's order. */
  files: CommitFile[];
  /** The unified diff of what is staged (`HEAD` to the index), at most 300 KB. */
  diff: string;
  /** The diff was cut at 300 KB. */
  diffCut?: true;
  /** The commit hooks git would run in this folder, which Relay does not run. */
  hooks: string[];
  /** Opaque; `commit.stage` and `commit.apply` must give it back. */
  fingerprint: string;
}

/** The commit `commit.apply` made (R4h). */
export interface CommitResult {
  commit: string;
  short: string;
  subject: string;
  /** Absent when `HEAD` is detached. */
  branch?: string;
}

export type ItemStatus = "in-progress" | "completed" | "failed" | "cancelled";

export type ToolKind =
  | "command"
  | "edit"
  | "read"
  | "search"
  | "fetch"
  | "mcp"
  | "subagent"
  | "think"
  | "other";

export interface FileDiff {
  path: string;
  patch: string;
  added: number;
  removed: number;
  /** True only when `patch` is a unified diff of the whole change at the file's real line numbers,
   * with correct `---`/`+++` sides, so that reversing it restores the file exactly. Sent only when
   * true; when in doubt the engine leaves it out. The reverse patch uses only exact diffs. */
  exact?: boolean;
}

export type PlanStatus = "pending" | "in-progress" | "completed";

export interface PlanEntry {
  text: string;
  status: PlanStatus;
}

export type ApprovalChoice = "allow-once" | "allow-session" | "deny";

export interface ApprovalOption {
  id: string;
  choice: ApprovalChoice;
}

export type NoticeLevel = "info" | "warning" | "error";

export interface TurnUsage {
  inputTokens?: number;
  outputTokens?: number;
  contextUsed?: number;
  contextSize?: number;
}

export type ItemKind =
  | {
      type: "user-message";
      text: string;
      attachments: string[];
      clientMsgId?: string;
    }
  | {
      type: "assistant-message";
      text: string;
      truncated: boolean;
    }
  | {
      type: "reasoning";
      text: string;
      truncated: boolean;
    }
  | {
      type: "tool-call";
      tool: ToolKind;
      title: string;
      input?: string;
      output?: string;
      truncated: boolean;
      exitCode?: number;
      diffs: FileDiff[];
    }
  | {
      type: "plan";
      entries: PlanEntry[];
    }
  | {
      type: "approval";
      tool: string;
      detail: string;
      /** The file changes the action makes, as exact diffs (empty when no file text changes). */
      diffs: FileDiff[];
      options: ApprovalOption[];
      decision?: ApprovalChoice;
    }
  | {
      type: "question";
      prompt: string;
      choices: string[];
      answer?: string;
    }
  | {
      type: "notice";
      level: NoticeLevel;
      code: string;
      text: string;
    }
  | {
      type: "turn-summary";
      durationMs: number;
      steps: number;
      files: string[];
      usage?: TurnUsage;
    }
  | {
      /** Work the thread's agent gave to another agent, which does it in a sub-session. In
       * progress until that sub-session's turn ends, also past the end of the turn it was given
       * in; it ends as that turn did. */
      type: "delegation";
      /** The sub-session. */
      childId: string;
      agent: Agent;
      /** What the work is called. */
      title: string;
      /** The brief, as the agent wrote it. */
      task: string;
      /** The sub-session had worked before and goes on with this. */
      continued: boolean;
      model?: string;
      effort?: string;
      /** The sub-session's last message; for a failed item, why it did not finish. */
      answer?: string;
      /** `task` or `answer` was cut. */
      truncated: boolean;
    };

export interface ItemBase {
  id: string;
  threadId: string;
  seq: number;
  turn: number;
  status: ItemStatus;
  createdAt: number;
  updatedAt: number;
}

export type Item = ItemBase & ItemKind;

export type MessageState =
  "queued" | "started" | "completed" | "failed" | "interrupted" | "removed";

export interface TurnOptions {
  model?: string;
  effort?: string;
  access: AccessMode;
}

export interface Message {
  id: string;
  threadId: string;
  text: string;
  attachments: string[];
  options: TurnOptions;
  state: MessageState;
  itemId?: string;
  device?: string;
  createdAt: number;
  startedAt?: number;
  endedAt?: number;
}

export interface Attachment {
  id: string;
  threadId: string;
  name: string;
  mime: string;
  bytes: number;
}

export type Enforcer =
  "plan-mode" | "sandbox" | "prompts" | "classifier" | "none";

export interface AccessOffer {
  mode: AccessMode;
  by: Enforcer;
}

export interface Capabilities {
  agent: Agent;
  access: AccessOffer[];
  images: boolean;
  /** The largest single image this agent takes, in bytes (0 when `images` is false). */
  imageMaxBytes: number;
  questions: boolean;
  interrupt: boolean;
  steer: boolean;
  resume: boolean;
  import: boolean;
  accounts: boolean;
}

export interface ModelVariant {
  effort: string;
  id: string;
}

export interface Model {
  id: string;
  name: string;
  note?: string;
  efforts: string[];
  defaultEffort?: string;
  isDefault: boolean;
  variants: ModelVariant[];
  /** An earlier version, which the vendor lists after its current ones. */
  older?: boolean;
  /**
   * The version of the agent's CLI the model needs, when the one here is before it: the model is
   * listed, and cannot be chosen until the CLI is updated.
   */
  needsVersion?: string;
}

export interface Cursor {
  epoch: string;
  seq: number;
}

export type AppendField = "text" | "output";

/** Where a limits entry's account comes from (B5a): a Relay account the session runs as, or
 * whoever the agent's own CLI is signed in as (Relay does not choose that account). */
export type LimitSource = "account" | "cli";

/** One limit window of an entry, worded neutrally: the page decides the words. */
export interface LimitWindow {
  /** "five-hour", "weekly", or the vendor's own key. */
  id: string;
  /** The vendor's own words, for a window with no known id. */
  label: string;
  /** 0 to 100. */
  usedPercent: number;
  /** Unix ms. */
  resetsAt?: number;
  /** The one model it holds for ("fable", "opus"); absent for a limit of every model's. */
  model?: string;
}

/** How much of each limit one account (or CLI sign-in) has used, and whether it is signed in. */
export interface Limits {
  agent: Agent;
  source: LimitSource;
  accountId?: string;
  /** The account's name; for `cli` the CLI's own label when it gives one. */
  name?: string;
  /** Absent when unknown. */
  signedIn?: boolean;
  windows: LimitWindow[];
  /** Unix ms the numbers were read. */
  asOf?: number;
  /** Older than 15 minutes, or the last read failed. */
  stale: boolean;
  /** The last turn on this entry failed because a limit was reached (Unix ms). The engine takes
   * it away when it reads figures that are not full, or once `resetsAt` has passed. */
  hit?: { at: number; resetsAt?: number };
}

export type Op =
  | { op: "thread-upsert"; thread: Thread }
  | { op: "thread-remove"; id: string }
  | { op: "project-upsert"; project: Project }
  | { op: "project-remove"; id: string }
  | { op: "item-upsert"; item: Item }
  | {
      op: "item-append";
      threadId: string;
      itemId: string;
      field: AppendField;
      chunk: string;
    }
  | { op: "item-remove"; threadId: string; itemId: string }
  /** An entry's numbers, sign-in state or `stale` flag changed (B5a). With `removed`, the entry is
   * gone (its account was removed, or its agent's CLI is no longer there): `limits` then only
   * names it (`agent`, `source`, `accountId`) and the page drops it (G6b). */
  | { op: "limits-changed"; limits: Limits; removed?: true }
  /** Which agents are there, or what one of them can do, changed: read `agents.get` again (B7). */
  | { op: "agents-changed" }
  /** A message waits in its thread's queue, sent from this page or another (C1a-2). */
  | { op: "queue-upsert"; message: Message }
  /** A message left its thread's queue: it started, was removed, or failed before it ran
   * (C1a-2). */
  | { op: "queue-remove"; threadId: string; messageId: string };

export interface EnvelopeBase {
  epoch: string;
  seq: number;
  /** The `seq` of the envelope this subscriber was sent just before this one (`0` when there was none). */
  prev: number;
}

export type Envelope = EnvelopeBase & Op;

export type ApiCode =
  "not-found" | "forbidden" | "invalid" | "busy" | "internal";

export interface ApiError {
  code: ApiCode;
  message: string;
}

export interface AgentInfo {
  agent: Agent;
  available: boolean;
  capabilities: Capabilities;
}

export interface AccountInfo {
  id: string;
  name: string;
}

/** Mirrored from `crates/relay-agents/src/changes.rs`. */
export type ChangeStatus =
  "added" | "modified" | "deleted" | "renamed" | "untracked";

export interface ChangedFile {
  /** Relative to the project folder, as git prints it, with `/` separators. */
  path: string;
  /** Where a renamed file was before; present only for a renamed file. */
  oldPath?: string;
  status: ChangeStatus;
  /** Lines added; absent for a binary file and for an untracked one (never opened). */
  added?: number;
  /** Lines removed; absent for a binary file and for an untracked one (never opened). */
  removed?: number;
}

/** What changed in a thread's project folder since its last commit. */
export interface Changes {
  /** The folder is itself a git repository. */
  repository: boolean;
  /** Its own configuration names something git would run, or could not be checked: nothing was read. */
  hidden: boolean;
  /** The branch checked out in the folder; absent when `HEAD` is detached or nothing was read. */
  branch?: string;
  files: ChangedFile[];
  /** Unified diff against `HEAD` (or of the work tree when there is no `HEAD`). */
  diff: string;
  /** A cap or the time limit cut something. */
  truncated: boolean;
}

/** How much changed in a thread's folder since its last commit, and on which branch. */
export interface ChangesSummary {
  /** The folder is itself a git repository, and was read. */
  repository: boolean;
  /** As `Changes.branch`. */
  branch?: string;
  /** Changed files git tracks. */
  files: number;
  /** New files git does not track yet: never opened, so their lines are not counted. */
  untracked: number;
  added: number;
  removed: number;
  /** A cap or the time limit cut something: there is more than this says. */
  truncated: boolean;
}

/** A conversation an agent keeps for a project's folder, started outside this page (B4a). */
export interface ExternalSession {
  agent: Agent;
  /** The agent's own id for the conversation. */
  nativeId: string;
  /** The agent's title, or the first words of the first message. */
  title: string;
  /** Unix ms. */
  updatedAt: number;
  /** Claude only: the account the conversation was found under. */
  accountId?: string;
  accountName?: string;
  /** Looks open in another program right now. */
  live: boolean;
  /** Present when the conversation already is a thread here. */
  threadId?: string;
}

/** A user or assistant message that holds the words searched for (B6a). */
export interface SearchMessage {
  threadId: string;
  itemId: string;
  /** Up to 160 characters around the first match, on one line: text an agent may have written. */
  snippet: string;
  /** Unix ms: when the item was written. */
  at: number;
}

/** What `POST /api/v2/pair` takes: the one-time code (from the address's fragment, never sent in a
 * request line) and the device's name (cut to 60 characters). */
export interface PairParams {
  code: string;
  name: string;
}

/** A device just paired (C1a-1). */
export interface PairedDevice {
  id: string;
  name: string;
}

/** The `result` of `POST /api/v2/pair`; the device's cookie comes in `Set-Cookie` only
 * (`HttpOnly`, never readable by the page). */
export interface PairAnswer {
  device: PairedDevice;
}

export interface SessionsMethods {
  "state.get": {
    params: { archived?: boolean };
    result: { projects: Project[]; threads: Thread[]; cursor: Cursor };
  };
  "agents.get": {
    params: Record<string, never>;
    /** `defaultAccess`: the access a new session starts with where its project has no remembered
     * choice (the owner's setting); absent when the host names none, and for a device when it
     * may not use that mode. */
    result: { agents: AgentInfo[]; defaultAccess?: AccessMode };
  };
  "accounts.get": {
    params: { agent: Agent };
    result: { accounts: AccountInfo[] };
  };
  "models.get": {
    params: { agent: Agent; accountId?: string };
    result: { models: Model[] };
  };
  "project.add": {
    params: { path: string };
    result: { project: Project };
  };
  "project.remove": {
    params: { id: string };
    result: Record<string, never>;
  };
  "project.phone": {
    params: { id: string; on: boolean };
    result: { project: Project };
  };
  "thread.create": {
    params: {
      projectId: string;
      agent: Agent;
      accountId?: string;
      accountName?: string;
      model?: string;
      effort?: string;
      access: AccessMode;
      title?: string;
      /** Desktop only: the thread runs in a new working copy made at `base` (a full commit id,
       * as `worktree.base` gave it); `name` is a hint for its name. */
      worktree?: { base: string; name?: string };
    };
    result: { thread: Thread };
  };
  "thread.open": {
    /** `before`: the page that ends just before that `seq`. `after`: the page that starts just
     * after it. `around`: the page that holds that item (B6a), to open a thread at a search result.
     * At most one of the three. */
    params: {
      id: string;
      before?: number;
      after?: number;
      around?: string;
      limit?: number;
    };
    result: {
      thread: Thread;
      items: Item[];
      queued: Message[];
      /** Earlier items exist than the page holds. */
      more: boolean;
      /** Later items exist than the page holds: only an `around` or `after` page can say so;
       * absent reads as `false` (the page ends at the newest item). */
      moreAfter?: boolean;
      cursor: Cursor;
    };
  };
  "thread.send": {
    params: {
      id: string;
      clientMsgId: string;
      text: string;
      attachments?: string[];
      options?: TurnOptions;
    };
    result: { message: Message; queued: boolean };
  };
  "thread.stop": {
    params: { id: string };
    result: Record<string, never>;
  };
  "thread.resume": {
    /** `full` with `messageId`: the owner confirmed full access again for that waiting message,
     * the one the page showed. The engine runs it only while it is still the first waiting message
     * and asks for full access; otherwise it refuses with `invalid` ("The waiting message changed;
     * look at it again."). Without `messageId`, `full` confirms nothing, and a first waiting
     * message that asks for full access is refused. */
    params: { id: string; full?: boolean; messageId?: string };
    result: Record<string, never>;
  };
  /** The thread continues by itself when the usage limit its last turn hit renews, as the caller.
   * Refused (`invalid`) unless that turn stopped at a limit naming its renewal ("This session did
   * not stop at a usage limit that says when it renews.") and something can run then ("Nothing in
   * this session waits to continue."). `full` with `messageId` confirms full access again for the
   * waiting message that would run, as `thread.resume` does; that confirmation lasts as long as
   * the continuation. At its time it runs exactly what would have run when it was asked for, once:
   * when that message is gone or no longer next, nothing runs and a `continue-failed` notice says
   * why. A renewal already past continues at once. */
  "thread.continueAt": {
    params: { id: string; full?: boolean; messageId?: string };
    result: { thread: Thread };
  };
  /** The thread no longer continues by itself. */
  "thread.continueCancel": {
    params: { id: string };
    result: { thread: Thread };
  };
  /** Ends the commands the thread's last turn left running; refused while a turn runs or waits
   * ("A turn is running in this session. Stop it to end its commands."), and `invalid` with one
   * sentence when the agent could not end them without ending other sessions' work. No turn of the
   * thread starts meanwhile: a message sent then waits. */
  "thread.stopCommands": {
    params: { id: string };
    result: Record<string, never>;
  };
  "thread.remove": {
    params: { id: string };
    result: Record<string, never>;
  };
  /** The thread this subscriber has in view right now, or `null` (B6a): the engine does not mark a
   * thread unread while a subscriber has it in focus. */
  "thread.focus": {
    params: { id: string | null };
    result: Record<string, never>;
  };
  /** Titles and messages holding the words (B6a): a plain substring after lower-casing, at most 50
   * of each, newest first; a query under three characters searches titles only. */
  search: {
    params: { query: string; limit?: number };
    result: { threads: string[]; messages: SearchMessage[] };
  };
  "thread.update": {
    params: {
      id: string;
      title?: string;
      pinned?: boolean;
      archived?: boolean;
      unread?: boolean;
      /** The desktop's only: keep the thread from paired phones (a phone is refused). */
      notForPhones?: boolean;
    };
    result: { thread: Thread };
  };
  "approval.answer": {
    params: { threadId: string; itemId: string; choice: ApprovalChoice };
    result: Record<string, never>;
  };
  "question.answer": {
    params: { threadId: string; itemId: string; answer: string };
    result: Record<string, never>;
  };
  "queue.remove": {
    params: { threadId: string; messageId: string };
    result: Record<string, never>;
  };
  "changes.get": {
    params: { threadId: string };
    result: Changes;
  };
  /** What the thread's header says of it: no file and no line of the diff is sent. */
  "changes.summary": {
    params: { threadId: string };
    result: ChangesSummary;
  };
  /** The conversations the agents keep for a project's folder, newest first; desktop only.
   * An agent that could not be read is named in `failed` and the rest still answer. */
  "external.list": {
    params: { projectId: string };
    result: { sessions: ExternalSession[]; failed: Agent[] };
  };
  /** Takes one of those conversations over as a thread with its earlier messages; desktop only.
   * Refused (`invalid`) when a thread for that conversation exists. */
  "thread.import": {
    params: {
      projectId: string;
      agent: Agent;
      nativeId: string;
      accountId?: string;
    };
    result: { thread: Thread };
  };
  /** Adds an image to a thread, unsent until a `thread.send` names it. `data` is base64. Over
   * HTTP an image goes to `POST /attachments` instead, with its bytes as the body. */
  "attachment.add": {
    params: { threadId: string; name: string; data: string };
    result: { attachment: Attachment };
  };
  /** An image's bytes, base64, for the page to draw. */
  "attachment.get": {
    params: { id: string };
    result: { attachment: Attachment; data: string };
  };
  /** Removes an image no message owns. */
  "attachment.remove": {
    params: { id: string };
    result: Record<string, never>;
  };
  /** Every Claude account the caller may use, then Codex and Antigravity when installed. Without
   * `refresh` it answers what is known and starts nothing; with it, a source whose last read is
   * old may read again, and its new numbers arrive later as a `limits-changed` operation. */
  "limits.get": {
    params: { refresh?: boolean };
    result: { limits: Limits[] };
  };
  /** Where a working copy of the project would start, and the folder it would be made in;
   * desktop only (R4f). */
  "worktree.base": {
    params: { projectId: string };
    result: { base: WorktreeBase };
  };
  /** What deleting the thread's working copy would lose; desktop only. */
  "worktree.inspect": {
    params: { threadId: string };
    result: { worktree: WorktreeInspection };
  };
  /** Deletes the thread's working copy as the inspect that gave `fingerprint` showed it (refused
   * when it changed since); the thread stays, with `worktree.removed`. Desktop only. */
  "worktree.remove": {
    params: { threadId: string; fingerprint: string };
    result: { thread: Thread };
  };
  /** What putting the thread's working copy back as it was before `turn` would change; without
   * `turn`, what undoing the last restore would change. Desktop only (R4g). */
  "restore.preview": {
    params: { threadId: string; turn?: number };
    result: { preview: RestorePreview };
  };
  /** Puts the working copy back as the preview that gave `fingerprint` showed it (refused when it
   * changed since); without `turn`, undoes the last restore. Desktop only (R4g). */
  "restore.apply": {
    params: { threadId: string; turn?: number; fingerprint: string };
    result: { thread: Thread };
  };
  /** What a commit from the thread's folder would hold. Desktop only (R4h). */
  "commit.preview": {
    params: { threadId: string };
    result: { preview: CommitPreview };
  };
  /** Stages (`staged: true`) or unstages listed paths, when the folder is still as the preview
   * that gave `fingerprint` showed it; answers the preview read again. Desktop only (R4h). */
  "commit.stage": {
    params: {
      threadId: string;
      paths: string[];
      staged: boolean;
      fingerprint: string;
    };
    result: { preview: CommitPreview };
  };
  /** Commits what is staged with the owner's message, when the folder is still as the preview
   * that gave `fingerprint` showed it. Nothing is pushed. Desktop only (R4h). */
  "commit.apply": {
    params: { threadId: string; message: string; fingerprint: string };
    result: { commit: CommitResult };
  };
}
