//! Shared session model types and wire shapes for Relay agents.

use serde::{Deserialize, Serialize};

pub use crate::delegate::Agent;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AccessMode {
    Read,
    Ask,
    Edit,
    Auto,
    Full,
    Refuse,
}

impl AccessMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            AccessMode::Read => "read",
            AccessMode::Ask => "ask",
            AccessMode::Edit => "edit",
            AccessMode::Auto => "auto",
            AccessMode::Full => "full",
            AccessMode::Refuse => "refuse",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "read" => Some(AccessMode::Read),
            "ask" => Some(AccessMode::Ask),
            "edit" => Some(AccessMode::Edit),
            "auto" => Some(AccessMode::Auto),
            "full" => Some(AccessMode::Full),
            "refuse" => Some(AccessMode::Refuse),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ThreadState {
    Idle,
    Queued,
    Running,
    WaitingApproval,
    WaitingInput,
    Failed,
    Interrupted,
}

impl ThreadState {
    pub const fn as_str(self) -> &'static str {
        match self {
            ThreadState::Idle => "idle",
            ThreadState::Queued => "queued",
            ThreadState::Running => "running",
            ThreadState::WaitingApproval => "waiting-approval",
            ThreadState::WaitingInput => "waiting-input",
            ThreadState::Failed => "failed",
            ThreadState::Interrupted => "interrupted",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "idle" => Some(ThreadState::Idle),
            "queued" => Some(ThreadState::Queued),
            "running" => Some(ThreadState::Running),
            "waiting-approval" => Some(ThreadState::WaitingApproval),
            "waiting-input" => Some(ThreadState::WaitingInput),
            "failed" => Some(ThreadState::Failed),
            "interrupted" => Some(ThreadState::Interrupted),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FailureClass {
    UsageLimit,
    SignedOut,
    Provider,
    Transport,
    Permission,
    Validation,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Failure {
    pub class: FailureClass,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets_at: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Project {
    pub id: String,
    pub path: String,
    pub name: String,
    pub phone: bool,
    pub created_at: i64,
    /// Its folder was not there when the engine last looked (as it answered this). Not kept.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub missing: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Thread {
    pub id: String,
    pub project_id: String,
    pub agent: Agent,
    /// Relay account; Claude threads only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    /// Kept so a thread still reads well after its account is removed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_name: Option<String>,
    /// The CLI's own session id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_id: Option<String>,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    pub access: AccessMode,
    pub state: ThreadState,
    pub unread: bool,
    pub pinned: bool,
    pub archived: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<Failure>,
    /// Turns started so far.
    pub turn: i64,
    pub created_at: i64,
    pub updated_at: i64,
    /// Kept from paired phones even when its project is open to them: an imported session starts
    /// so, and the desktop sets and clears it (`thread.update`). Sent only when set, and only to
    /// the desktop: a device never receives a thread that has it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub not_for_phones: bool,
    /// How many commands its last turn left running in the background (a development server, a
    /// watcher), as the agent last said; 0, and not sent, when none is known. Read when a turn
    /// ends and again while it is above 0; `thread.stopCommands` ends them.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub background_commands: u32,
    /// Unix ms at which the thread continues by itself (`thread.continueAt`): the renewal of the
    /// usage limit its last turn hit. Kept across restarts; a later message, Stop, a start of
    /// any turn or `thread.continueCancel` takes it away.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continue_at: Option<i64>,
    /// The working copy Relay made for this thread alone (`thread.create` with `worktree`): its
    /// turns run there, never in the project's folder. Kept after the copy is deleted, marked so.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<ThreadWorktree>,
    /// The last restore of its working copy (`restore.apply`), while it can be undone: until its
    /// next turn starts. Absent when there is nothing to undo. Devices receive it too.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restore: Option<ThreadRestore>,
    /// The thread whose agent gave this one its work: it is a sub-session of that one, runs in
    /// its folder, and is kept from phones, archived and removed with it. A sub-session's agent
    /// gives no work on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
}

/// A restore of a thread's working copy that can be undone.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadRestore {
    /// The turn the copy was put back to the start of.
    pub turn: i64,
    /// When, in Unix ms.
    pub at: i64,
    /// The restore stopped part way: the copy is not as it was before `turn`, and only the undo
    /// puts it back. Sent only when true.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub partial: bool,
}

/// A thread's working copy: a git worktree Relay made for it on a branch of its own.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadWorktree {
    /// The copy's folder, absolute, as Relay made it.
    pub path: String,
    /// The branch Relay made for it: `relay/<name>`.
    pub branch: String,
    /// The full id of the commit it started from.
    pub base: String,
    /// Relay deleted it (`worktree.remove`). Sent only when true.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub removed: bool,
}

fn is_zero(value: &u32) -> bool {
    *value == 0
}

/// A command a thread's turn left running in the background, as the agent lists it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackgroundCommand {
    /// The command line, as the agent shows it.
    pub command: String,
    /// The folder it runs in; empty when the agent does not say.
    pub cwd: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ItemStatus {
    InProgress,
    Completed,
    Failed,
    Cancelled,
}

impl ItemStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            ItemStatus::InProgress => "in-progress",
            ItemStatus::Completed => "completed",
            ItemStatus::Failed => "failed",
            ItemStatus::Cancelled => "cancelled",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "in-progress" => Some(ItemStatus::InProgress),
            "completed" => Some(ItemStatus::Completed),
            "failed" => Some(ItemStatus::Failed),
            "cancelled" => Some(ItemStatus::Cancelled),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ToolKind {
    Command,
    Edit,
    Read,
    Search,
    Fetch,
    Mcp,
    Subagent,
    Think,
    Other,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileDiff {
    pub path: String,
    pub patch: String,
    pub added: u32,
    pub removed: u32,
    /// `patch` is a unified diff of the whole change at the file's real line numbers, with
    /// `/dev/null` only for a file really made or deleted: reversing it gives the file back. Sent
    /// only when true; when in doubt it is false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub exact: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PlanStatus {
    Pending,
    InProgress,
    Completed,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanEntry {
    pub text: String,
    pub status: PlanStatus,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ApprovalChoice {
    AllowOnce,
    AllowSession,
    Deny,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalOption {
    /// What the CLI wants back.
    pub id: String,
    pub choice: ApprovalChoice,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum NoticeLevel {
    Info,
    Warning,
    Error,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnUsage {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_tokens: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_used: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_size: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum ItemKind {
    UserMessage {
        text: String,
        attachments: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        client_msg_id: Option<String>,
    },
    AssistantMessage {
        text: String,
        truncated: bool,
    },
    Reasoning {
        text: String,
        truncated: bool,
    },
    ToolCall {
        tool: ToolKind,
        title: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        input: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        output: Option<String>,
        truncated: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        exit_code: Option<i32>,
        diffs: Vec<FileDiff>,
    },
    Plan {
        entries: Vec<PlanEntry>,
    },
    Approval {
        tool: String,
        detail: String,
        /// The file changes the action makes, as exact diffs; empty when it changes no file text.
        /// Always sent; an item stored before the field existed reads as empty.
        #[serde(default)]
        diffs: Vec<FileDiff>,
        options: Vec<ApprovalOption>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        decision: Option<ApprovalChoice>,
    },
    Question {
        prompt: String,
        choices: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        answer: Option<String>,
    },
    Notice {
        level: NoticeLevel,
        code: String,
        text: String,
    },
    TurnSummary {
        duration_ms: i64,
        steps: u32,
        files: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        usage: Option<TurnUsage>,
    },
    /// Work the thread's agent gave to another agent, which does it in a sub-session
    /// ([`Thread::parent_id`]). In progress until that sub-session's turn ends, also past the end
    /// of the turn it was given in; it ends as that turn did.
    Delegation {
        /// The sub-session.
        child_id: String,
        agent: Agent,
        /// What the work is called.
        title: String,
        /// The brief, as the agent wrote it.
        task: String,
        /// The sub-session had worked before and goes on with this.
        continued: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        effort: Option<String>,
        /// The sub-session's last message; for a failed item, why it did not finish.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        answer: Option<String>,
        /// `task` or `answer` was cut.
        truncated: bool,
    },
}

impl ItemKind {
    pub const fn tag(&self) -> &'static str {
        match self {
            ItemKind::UserMessage { .. } => "user-message",
            ItemKind::AssistantMessage { .. } => "assistant-message",
            ItemKind::Reasoning { .. } => "reasoning",
            ItemKind::ToolCall { .. } => "tool-call",
            ItemKind::Plan { .. } => "plan",
            ItemKind::Approval { .. } => "approval",
            ItemKind::Question { .. } => "question",
            ItemKind::Notice { .. } => "notice",
            ItemKind::TurnSummary { .. } => "turn-summary",
            ItemKind::Delegation { .. } => "delegation",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Item {
    pub id: String,
    pub thread_id: String,
    /// Place in its thread; the store gives it, starting at 1.
    pub seq: i64,
    pub turn: i64,
    pub status: ItemStatus,
    #[serde(flatten)]
    pub kind: ItemKind,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MessageState {
    Queued,
    Started,
    Completed,
    Failed,
    Interrupted,
    /// Taken out of the queue by the owner before it ran. Kept so a late resend with the same id
    /// is answered with it instead of being queued again.
    Removed,
}

impl MessageState {
    pub const fn as_str(self) -> &'static str {
        match self {
            MessageState::Queued => "queued",
            MessageState::Started => "started",
            MessageState::Completed => "completed",
            MessageState::Failed => "failed",
            MessageState::Interrupted => "interrupted",
            MessageState::Removed => "removed",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "queued" => Some(MessageState::Queued),
            "started" => Some(MessageState::Started),
            "completed" => Some(MessageState::Completed),
            "failed" => Some(MessageState::Failed),
            "interrupted" => Some(MessageState::Interrupted),
            "removed" => Some(MessageState::Removed),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnOptions {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    pub access: AccessMode,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Message {
    /// The client's own id for this send; the same id is never stored twice.
    pub id: String,
    pub thread_id: String,
    pub text: String,
    pub attachments: Vec<String>,
    pub options: TurnOptions,
    pub state: MessageState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_id: Option<String>,
    /// The paired phone that sent it; none when sent on the desktop.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
    pub created_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Attachment {
    pub id: String,
    pub thread_id: String,
    pub name: String,
    pub mime: String,
    pub bytes: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Enforcer {
    PlanMode,
    Sandbox,
    Prompts,
    Classifier,
    None,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccessOffer {
    pub mode: AccessMode,
    pub by: Enforcer,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Capabilities {
    pub agent: Agent,
    pub access: Vec<AccessOffer>,
    pub images: bool,
    /// The largest single image this agent takes, in bytes: 0 when `images` is false, never above
    /// [`crate::images::MAX_IMAGE_BYTES`].
    pub image_max_bytes: u64,
    pub questions: bool,
    pub interrupt: bool,
    pub steer: bool,
    pub resume: bool,
    pub import: bool,
    pub accounts: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountInfo {
    pub id: String,
    pub name: String,
    /// Whether the account is signed in, as the host knows it; `None` when it does not know. Not
    /// sent with `accounts.get`: the page reads it from `limits.get`.
    #[serde(skip)]
    pub signed_in: Option<bool>,
}

/// Where a limits entry's account comes from: a Relay account a session runs as, or whoever the
/// agent's own CLI is signed in as (Relay does not choose that account).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LimitSource {
    Account,
    Cli,
}

/// One limit window of an entry, worded neutrally: the page decides the words.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LimitWindow {
    /// `five-hour`, `weekly`, or the vendor's own key.
    pub id: String,
    /// The vendor's own words, for a window with no known id.
    pub label: String,
    /// 0 to 100.
    pub used_percent: f64,
    /// Unix ms.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets_at: Option<i64>,
    /// The one model it holds for (`fable`, `opus`); none for a limit of every model's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

/// The last turn on an entry failed because a limit was reached.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LimitHit {
    /// Unix ms the turn failed.
    pub at: i64,
    /// Unix ms, when the failure named its renewal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets_at: Option<i64>,
}

/// How much of each limit one account (or a CLI's sign-in) has used, and whether it is signed in.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Limits {
    pub agent: Agent,
    pub source: LimitSource,
    /// The Relay account; `account` entries only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    /// The account's name; for `cli` the CLI's own label when it gives one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// `None` when unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signed_in: Option<bool>,
    pub windows: Vec<LimitWindow>,
    /// Unix ms the numbers were read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub as_of: Option<i64>,
    /// Older than 15 minutes, or the last read failed.
    pub stale: bool,
    /// The last turn on this entry failed because a limit was reached. It never changes `windows`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hit: Option<LimitHit>,
}

impl Limits {
    /// An entry with nothing read yet.
    pub fn empty(agent: Agent, source: LimitSource, account_id: Option<String>) -> Self {
        Self {
            agent,
            source,
            account_id,
            name: None,
            signed_in: None,
            windows: Vec::new(),
            as_of: None,
            stale: false,
            hit: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelVariant {
    pub effort: String,
    pub id: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Model {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    pub efforts: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_effort: Option<String>,
    pub is_default: bool,
    /// When the effort is part of the model id.
    pub variants: Vec<ModelVariant>,
    /// An earlier version, which the vendor lists after its current ones.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub older: bool,
    /// The version of the agent's CLI the model needs, when the one here is before it: the model
    /// is listed, and cannot be chosen until the CLI is updated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub needs_version: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Cursor {
    pub epoch: String,
    pub seq: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AppendField {
    Text,
    Output,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "kebab-case", rename_all_fields = "camelCase")]
pub enum Op {
    ThreadUpsert {
        thread: Thread,
    },
    ThreadRemove {
        id: String,
    },
    ProjectUpsert {
        project: Project,
    },
    ProjectRemove {
        id: String,
    },
    ItemUpsert {
        item: Item,
    },
    ItemAppend {
        thread_id: String,
        item_id: String,
        field: AppendField,
        chunk: String,
    },
    ItemRemove {
        thread_id: String,
        item_id: String,
    },
    /// An entry's numbers, sign-in state or `stale` flag changed; or, with `removed`, the entry is
    /// gone (its account was removed, or its agent's CLI is no longer there): `limits` then only
    /// names it (agent, source and account id) and says nothing else.
    LimitsChanged {
        limits: Limits,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        removed: bool,
    },
    /// Which agents are there, or what one of them can do, changed: read `agents.get` again.
    AgentsChanged,
    /// A message waits in its thread's queue: it was queued, from this page or another.
    QueueUpsert {
        message: Message,
    },
    /// A message left its thread's queue: it started, was removed, or failed before it ran.
    QueueRemove {
        thread_id: String,
        message_id: String,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Envelope {
    pub epoch: String,
    pub seq: u64,
    pub prev: u64,
    #[serde(flatten)]
    pub op: Op,
}

/// Who asks. Not sent over the wire: the host sets it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Caller {
    Desktop,
    Device { id: String },
}

/// A tool call's output limit; its input has the same one.
pub const MAX_OUTPUT: usize = 64 * 1024;
/// The limit of all the diffs of one tool call together (their file list is always complete).
pub const MAX_DIFFS: usize = 256 * 1024;
/// Any other text limit of one item.
pub const MAX_TEXT: usize = 256 * 1024;

/// Generates a new UUID v4 identifier in simple (32-hex-char) form.
pub fn new_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

/// `text` cut to at most `max` bytes on a character boundary, and whether it was cut.
pub fn capped(text: &str, max: usize) -> (String, bool) {
    if text.len() <= max {
        return (text.to_owned(), false);
    }
    let mut end = max;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    (text[..end].to_owned(), true)
}
