//! Typed JSON request door shared by every host (desktop IPC and paired phones over HTTP).

use std::fmt;
use std::path::Path;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use base64::Engine as _;

use crate::commit::{COMMIT_DESKTOP_ONLY_TEXT, CommitPreview, Committed};
use crate::engine::{
    Engine, EngineError, ImportRequest, ItemsPage, NewMessage, NewThread, ThreadPatch,
};
use crate::env::Env;
use crate::images::{ImageRefusal, MAX_IMAGE_BYTES};
use crate::model::{
    AccessMode, AccountInfo, Agent, ApprovalChoice, Attachment, Caller, Capabilities, Cursor, Item,
    Limits, Message, Model, Project, Thread, TurnOptions,
};
use crate::restore::{Change, MAX_PATHS_SHOWN, RESTORE_DESKTOP_ONLY_TEXT};
use crate::search::{MAX_QUERY_CHARS, SEARCH_LIMIT};
use crate::store::{MessageHit, StoreError};
use crate::worktrees::DESKTOP_ONLY_TEXT;

/// Default number of items returned by `thread.open`.
pub const DEFAULT_OPEN_LIMIT: usize = 200;
/// Maximum number of items returned by `thread.open`.
pub const MAX_OPEN_LIMIT: usize = 500;
/// Maximum character count accepted for `thread.send` text.
pub const MAX_SEND_CHARS: usize = 20_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ApiCode {
    NotFound,
    Forbidden,
    Invalid,
    Busy,
    Internal,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiError {
    pub code: ApiCode,
    pub message: String,
}

impl ApiError {
    pub fn not_found(message: impl Into<String>) -> Self {
        Self {
            code: ApiCode::NotFound,
            message: message.into(),
        }
    }

    pub fn forbidden(message: impl Into<String>) -> Self {
        Self {
            code: ApiCode::Forbidden,
            message: message.into(),
        }
    }

    pub fn invalid(message: impl Into<String>) -> Self {
        Self {
            code: ApiCode::Invalid,
            message: message.into(),
        }
    }

    pub fn busy(message: impl Into<String>) -> Self {
        Self {
            code: ApiCode::Busy,
            message: message.into(),
        }
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self {
            code: ApiCode::Internal,
            message: message.into(),
        }
    }
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for ApiError {}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct EmptyParams {}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StateGetParams {
    #[serde(default)]
    archived: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct StateGetAnswer {
    projects: Vec<Project>,
    threads: Vec<Thread>,
    cursor: Cursor,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AgentEntry {
    agent: Agent,
    available: bool,
    capabilities: Capabilities,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AgentsGetAnswer {
    agents: Vec<AgentEntry>,
    /// The access new sessions start with when their project has no remembered choice; left out
    /// when the host names none, and for a device that may not use it.
    #[serde(skip_serializing_if = "Option::is_none")]
    default_access: Option<AccessMode>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AccountsGetParams {
    agent: Agent,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AccountsGetAnswer {
    accounts: Vec<AccountInfo>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ModelsGetParams {
    agent: Agent,
    #[serde(default)]
    account_id: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ModelsGetAnswer {
    models: Vec<Model>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ProjectAddParams {
    path: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ProjectAnswer {
    project: Project,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct IdParams {
    id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ThreadResumeParams {
    id: String,
    /// The owner confirmed full access again for the waiting message `message_id`.
    #[serde(default)]
    full: bool,
    /// The waiting message the confirmation is for. Without it `full` confirms nothing.
    #[serde(default)]
    message_id: Option<String>,
}

/// `thread.continueAt`: as `thread.resume`, the owner may confirm full access again for the
/// waiting message `message_id` that would run then.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ThreadContinueAtParams {
    id: String,
    #[serde(default)]
    full: bool,
    #[serde(default)]
    message_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ProjectPhoneParams {
    id: String,
    on: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ThreadCreateParams {
    project_id: String,
    agent: Agent,
    #[serde(default)]
    account_id: Option<String>,
    #[serde(default)]
    account_name: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    effort: Option<String>,
    access: AccessMode,
    #[serde(default)]
    title: Option<String>,
    /// The thread runs in a working copy of its own, made now. The desktop's only.
    #[serde(default)]
    worktree: Option<NewWorktreeParam>,
}

/// `thread.create`'s `worktree`: the commit the copy starts from (a full id, as
/// `worktree.base` gave it) and a hint for its name.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct NewWorktreeParam {
    base: String,
    #[serde(default)]
    name: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ProjectIdParams {
    project_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ThreadIdParams {
    thread_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WorktreeRemoveParams {
    thread_id: String,
    fingerprint: String,
}

/// The commit a working copy would start from, as `worktree.base` answers it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorktreeBase {
    /// The full id of the project folder's `HEAD` commit.
    pub commit: String,
    /// That id as git abbreviates it.
    pub short: String,
    /// The commit's first line, at most 200 characters.
    pub subject: String,
    /// The branch checked out in the project's folder; absent when `HEAD` is detached.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// The folder the copy would be made in: `<working copies folder>/<project name>`.
    pub folder: String,
}

/// The answer to `worktree.base`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorktreeBaseAnswer {
    pub base: WorktreeBase,
}

/// A thread's working copy as `worktree.inspect` finds it now.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorktreeState {
    pub path: String,
    pub branch: String,
    pub base: String,
    /// Its folder is still there and still a working copy of the project's repository.
    pub exists: bool,
    /// Its uncommitted changes, untracked files included; 0 when it does not exist.
    pub changed: usize,
    /// The status listing was cut, so `changed` counts only part of the changes. Sent only when
    /// true.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub changed_more: bool,
    /// The first 20 of their paths, relative to the copy.
    pub files: Vec<String>,
    /// Its ignored files and folders (a folder counted once), at most 1,000: deleting the copy
    /// deletes them too.
    pub ignored: usize,
    /// It has more ignored entries than `ignored` counts. Sent only when true.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ignored_more: bool,
    /// Commits its `HEAD` holds that no branch, tag or remote-tracking ref holds, at most 1,000:
    /// they are lost with the copy.
    pub lost_commits: usize,
    /// Deleting the copy keeps its branch: false only while the branch still points at `base`.
    pub keeps_branch: bool,
    /// What `worktree.remove` must be given: it deletes nothing when the copy changed since.
    pub fingerprint: String,
}

/// The answer to `worktree.inspect`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorktreeInspectAnswer {
    pub worktree: WorktreeState,
}

/// `restore.preview`: without `turn`, the undo of the last restore.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RestorePreviewParams {
    thread_id: String,
    #[serde(default)]
    turn: Option<i64>,
}

/// `restore.apply`: `turn` as in the preview, and the preview's fingerprint.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RestoreApplyParams {
    thread_id: String,
    #[serde(default)]
    turn: Option<i64>,
    fingerprint: String,
}

/// What a restore does to one path, from the copy as it is now to the point it puts back.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RestoreChange {
    /// The file comes back.
    Back,
    /// Its content or mode goes back.
    Changed,
    /// The file is deleted: the point does not have it.
    Gone,
}

/// One path a restore changes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RestorePath {
    pub path: String,
    pub change: RestoreChange,
    /// It was also changed outside the agent since its last turn. Sent only when true.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub outside: bool,
}

/// What a restore would do now, as `restore.preview` answers it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RestorePreview {
    /// The turn as asked; absent for the undo.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<i64>,
    /// The first 500 paths it changes.
    pub paths: Vec<RestorePath>,
    /// The paths beyond those, not listed.
    pub more: usize,
    /// What is staged changes too.
    pub staged: bool,
    /// The turns after `turn` whose changes it also undoes; 0 for the undo.
    pub later_turns: i64,
    /// What `restore.apply` must be given: it changes nothing when the copy changed since.
    pub fingerprint: String,
}

/// The answer to `restore.preview`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RestorePreviewAnswer {
    pub preview: RestorePreview,
}

/// `commit.stage`: the listed paths to stage (`staged`) or unstage, and the preview's
/// fingerprint.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CommitStageParams {
    thread_id: String,
    paths: Vec<String>,
    staged: bool,
    fingerprint: String,
}

/// `commit.apply`: the owner's message and the preview's fingerprint.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CommitApplyParams {
    thread_id: String,
    message: String,
    fingerprint: String,
}

/// The answer to `commit.preview` and `commit.stage`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CommitPreviewAnswer {
    pub preview: CommitPreview,
}

/// The answer to `commit.apply`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CommitApplyAnswer {
    pub commit: Committed,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ThreadAnswer {
    thread: Thread,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ThreadOpenParams {
    id: String,
    #[serde(default)]
    before: Option<i64>,
    #[serde(default)]
    after: Option<i64>,
    #[serde(default)]
    around: Option<String>,
    #[serde(default)]
    limit: Option<usize>,
}

/// The answer to `thread.open`: a page of the thread's items, oldest first.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ThreadOpenAnswer {
    pub thread: Thread,
    pub items: Vec<Item>,
    pub queued: Vec<Message>,
    /// Earlier items exist than the page holds.
    pub more: bool,
    /// Later items exist than the page holds: only a page `after` a `seq` or `around` an item
    /// says so.
    pub more_after: bool,
    pub cursor: Cursor,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ThreadFocusParams {
    /// Present, `null` when nothing is in view.
    #[serde(deserialize_with = "Option::deserialize")]
    id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SearchParams {
    query: String,
    #[serde(default)]
    limit: Option<usize>,
}

/// A user or assistant message `search` found.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SearchMessage {
    pub thread_id: String,
    pub item_id: String,
    /// Up to 160 characters around the first match, on one line: text an agent may have written.
    pub snippet: String,
    /// When the item was written, Unix ms.
    pub at: i64,
}

impl From<MessageHit> for SearchMessage {
    fn from(hit: MessageHit) -> Self {
        Self {
            thread_id: hit.thread_id,
            item_id: hit.item_id,
            snippet: hit.snippet,
            at: hit.at,
        }
    }
}

/// The answer to `search`: the ids of the threads whose titles hold the words, and the messages
/// that do, each newest first.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SearchAnswer {
    pub threads: Vec<String>,
    pub messages: Vec<SearchMessage>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct TurnOptionsParam {
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    effort: Option<String>,
    access: AccessMode,
}

impl From<TurnOptionsParam> for TurnOptions {
    fn from(param: TurnOptionsParam) -> Self {
        Self {
            model: param.model,
            effort: param.effort,
            access: param.access,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ThreadSendParams {
    id: String,
    client_msg_id: String,
    text: String,
    #[serde(default)]
    attachments: Vec<String>,
    #[serde(default)]
    options: Option<TurnOptionsParam>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ThreadSendAnswer {
    message: Message,
    queued: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ThreadUpdateParams {
    id: String,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    pinned: Option<bool>,
    #[serde(default)]
    archived: Option<bool>,
    #[serde(default)]
    unread: Option<bool>,
    /// The desktop's only: keep the thread from paired phones.
    #[serde(default)]
    not_for_phones: Option<bool>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ApprovalAnswerParams {
    thread_id: String,
    item_id: String,
    choice: ApprovalChoice,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct QuestionAnswerParams {
    thread_id: String,
    item_id: String,
    answer: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AttachmentAddParams {
    thread_id: String,
    name: String,
    /// The image, base64.
    data: String,
}

/// A device paired with `POST /api/v2/pair`: its id and the name it was given.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PairedDevice {
    pub id: String,
    pub name: String,
}

/// The answer to `POST /api/v2/pair`; the device's cookie comes in `Set-Cookie` only.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PairAnswer {
    pub device: PairedDevice,
}

/// The answer to `attachment.add` (and to `POST /api/v2/attachments`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AttachmentAnswer {
    pub attachment: Attachment,
}

/// The answer to `attachment.get`: the image and its bytes, base64.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AttachmentDataAnswer {
    pub attachment: Attachment,
    pub data: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ExternalListParams {
    project_id: String,
}

/// One conversation of `external.list`: one an agent keeps for the project's folder, started
/// outside Relay. Its title is text another program wrote.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExternalEntry {
    pub agent: Agent,
    pub native_id: String,
    pub title: String,
    /// Unix ms.
    pub updated_at: i64,
    /// Claude only: the account the conversation was found under.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_name: Option<String>,
    /// Looks open in another program right now.
    pub live: bool,
    /// The thread that already carries it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<String>,
}

/// The answer to `external.list`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExternalListAnswer {
    pub sessions: Vec<ExternalEntry>,
    /// The agents whose conversations could not be read in time.
    pub failed: Vec<Agent>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ThreadImportParams {
    project_id: String,
    agent: Agent,
    native_id: String,
    #[serde(default)]
    account_id: Option<String>,
}

/// The answer to `thread.import`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ThreadImportAnswer {
    pub thread: Thread,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct LimitsGetParams {
    #[serde(default)]
    refresh: bool,
}

/// The answer to `limits.get`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LimitsGetAnswer {
    pub limits: Vec<Limits>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct QueueRemoveParams {
    thread_id: String,
    message_id: String,
}

/// Every method [`Engine::call`] answers, in one place: a method not named here is unknown, so a
/// new one cannot be served without being listed (the device walk in `tests/phone_view.rs` covers
/// each of them).
pub const METHODS: &[&str] = &[
    "state.get",
    "agents.get",
    "accounts.get",
    "models.get",
    "project.add",
    "project.remove",
    "project.phone",
    "thread.create",
    "thread.open",
    "thread.focus",
    "search",
    "thread.send",
    "thread.stop",
    "thread.resume",
    "thread.continueAt",
    "thread.continueCancel",
    "thread.stopCommands",
    "thread.remove",
    "thread.update",
    "approval.answer",
    "question.answer",
    "queue.remove",
    "attachment.add",
    "attachment.get",
    "attachment.remove",
    "external.list",
    "thread.import",
    "limits.get",
    "changes.get",
    "changes.summary",
    "worktree.base",
    "worktree.inspect",
    "worktree.remove",
    "restore.preview",
    "restore.apply",
    "commit.preview",
    "commit.stage",
    "commit.apply",
];

impl Engine {
    /// What `read` finds in the folder of a thread `caller` may see (`changes.get`,
    /// `changes.summary`).
    fn read_changes<T>(
        &self,
        caller: &Caller,
        thread_id: &str,
        read: fn(&Path, &Env) -> T,
    ) -> Result<T, ApiError> {
        // The folder is resolved again now and must still lead where it led when the project was
        // added, clear of Relay's own data folder.
        let folder = self
            .changes_folder_for(caller, thread_id)
            .map_err(map_engine_err)?;
        // git runs outside the engine's lock: a slow repository must not hold up a turn.
        let env: Env = std::env::vars().collect();
        let found = read(&folder, &env);
        // A device asks again before the answer goes out: one that lost its right, or the thread,
        // meanwhile gets what it would have got before git ran.
        self.fence_thread_answer(caller, thread_id)
            .map_err(map_engine_err)?;
        Ok(found)
    }

    /// Handles one JSON request on behalf of `caller`, enforcing visibility and policy rules. A
    /// caller that names no subscription is never in focus: its `thread.focus` changes nothing.
    pub fn call(&self, caller: &Caller, method: &str, params: Value) -> Result<Value, ApiError> {
        self.call_from(caller, None, method, params)
    }

    /// [`Engine::call`] from the caller that reads `subscription` ([`Subscription::id`]): its
    /// `thread.focus` tells what that subscription has in view.
    ///
    /// [`Subscription::id`]: crate::engine::Subscription::id
    pub fn call_from(
        &self,
        caller: &Caller,
        subscription: Option<u64>,
        method: &str,
        params: Value,
    ) -> Result<Value, ApiError> {
        // A device asks its right at the moment the call is carried out, also when its body was
        // still arriving as the device was removed.
        if !self.device_allowed(caller) {
            if let Caller::Device { id } = caller {
                self.drop_device(id);
            }
            return Err(ApiError::forbidden(crate::engine::DEVICE_GONE_TEXT));
        }
        if !METHODS.contains(&method) {
            return Err(ApiError::invalid(format!("Unknown method: {method}.")));
        }
        // What a new turn runs on, and the models it offers.
        if matches!(
            method,
            "models.get" | "thread.create" | "thread.send" | "thread.resume" | "thread.continueAt"
        ) {
            self.look_for_agents();
        }
        match method {
            "state.get" => {
                let p: StateGetParams = parse_params(method, params)?;
                let snap = self.state_get(caller, p.archived).map_err(map_engine_err)?;
                to_json(StateGetAnswer {
                    projects: snap.projects,
                    threads: snap.threads,
                    cursor: snap.cursor,
                })
            }
            "agents.get" => {
                let _: EmptyParams = parse_params(method, params)?;
                let (agents, default_access) = self.agents_get(caller).map_err(map_engine_err)?;
                let agents = agents
                    .into_iter()
                    .map(|a| AgentEntry {
                        agent: a.agent,
                        available: a.available,
                        capabilities: a.capabilities,
                    })
                    .collect();
                to_json(AgentsGetAnswer {
                    agents,
                    default_access,
                })
            }
            "accounts.get" => {
                let p: AccountsGetParams = parse_params(method, params)?;
                let accounts = self.accounts_get(caller, p.agent).map_err(map_engine_err)?;
                to_json(AccountsGetAnswer { accounts })
            }
            "models.get" => {
                let p: ModelsGetParams = parse_params(method, params)?;
                let models = self
                    .models_get(caller, p.agent, p.account_id)
                    .map_err(map_engine_err)?;
                to_json(ModelsGetAnswer { models })
            }
            "project.add" => {
                let p: ProjectAddParams = parse_params(method, params)?;
                require_desktop(caller, "Only the desktop app may add projects.")?;
                let path = Path::new(&p.path);
                if !path.is_absolute() {
                    return Err(ApiError::invalid(
                        "Project path must be absolute and point to an existing folder.",
                    ));
                }
                match std::fs::metadata(path) {
                    Ok(meta) if meta.is_dir() => {}
                    _ => {
                        return Err(ApiError::invalid(
                            "Project path must be absolute and point to an existing folder.",
                        ));
                    }
                }
                let project = self.add_project(path).map_err(map_engine_err)?;
                to_json(ProjectAnswer { project })
            }
            "project.remove" => {
                let p: IdParams = parse_params(method, params)?;
                require_desktop(caller, "Only the desktop app may remove projects.")?;
                self.remove_project(&p.id).map_err(map_engine_err)?;
                Ok(json!({}))
            }
            "project.phone" => {
                let p: ProjectPhoneParams = parse_params(method, params)?;
                require_desktop(
                    caller,
                    "Only the desktop app may change phone access for projects.",
                )?;
                let project = self
                    .set_project_phone(&p.id, p.on)
                    .map_err(map_engine_err)?;
                to_json(ProjectAnswer { project })
            }
            "thread.create" => {
                let p: ThreadCreateParams = parse_params(method, params)?;
                let new = NewThread {
                    project_id: p.project_id,
                    agent: p.agent,
                    account_id: p.account_id,
                    account_name: p.account_name,
                    native_id: None,
                    title: p.title.unwrap_or_default(),
                    model: p.model,
                    effort: p.effort,
                    access: p.access,
                };
                let thread = match p.worktree {
                    None => self.create_thread_for(caller, new),
                    Some(worktree) => {
                        require_desktop(caller, DESKTOP_ONLY_TEXT)?;
                        // git makes the copy outside the engine's lock.
                        let env: Env = std::env::vars().collect();
                        self.create_thread_in_copy(
                            caller,
                            new,
                            &worktree.base,
                            worktree.name.as_deref(),
                            &env,
                        )
                    }
                }
                .map_err(map_engine_err)?;
                to_json(ThreadAnswer { thread })
            }
            "thread.open" => {
                let p: ThreadOpenParams = parse_params(method, params)?;
                let limit = p.limit.unwrap_or(DEFAULT_OPEN_LIMIT);
                if limit == 0 || limit > MAX_OPEN_LIMIT {
                    return Err(ApiError::invalid("Limit must be between 1 and 500."));
                }
                let page = match (p.before, p.after, p.around) {
                    (None, None, None) => ItemsPage::Latest,
                    (Some(seq), None, None) => ItemsPage::Before(seq),
                    (None, Some(seq), None) => ItemsPage::After(seq),
                    (None, None, Some(item_id)) => ItemsPage::Around(item_id),
                    _ => {
                        return Err(ApiError::invalid(
                            "Give at most one of before, after and around.",
                        ));
                    }
                };
                let snap = self
                    .open_thread_for(caller, &p.id, page, limit)
                    .map_err(map_engine_err)?;
                to_json(ThreadOpenAnswer {
                    thread: snap.thread,
                    items: snap.items,
                    queued: snap.queued,
                    more: snap.more,
                    more_after: snap.more_after,
                    cursor: snap.cursor,
                })
            }
            "thread.focus" => {
                let p: ThreadFocusParams = parse_params(method, params)?;
                self.set_focus(caller, subscription, p.id.as_deref())
                    .map_err(map_engine_err)?;
                Ok(json!({}))
            }
            "search" => {
                let p: SearchParams = parse_params(method, params)?;
                if p.query.chars().count() > MAX_QUERY_CHARS {
                    return Err(ApiError::invalid(
                        "The search must be at most 200 characters.",
                    ));
                }
                let limit = p.limit.unwrap_or(SEARCH_LIMIT);
                if limit == 0 || limit > SEARCH_LIMIT {
                    return Err(ApiError::invalid("Limit must be between 1 and 50."));
                }
                let hits = self
                    .search_for(caller, &p.query, limit)
                    .map_err(map_engine_err)?;
                to_json(SearchAnswer {
                    threads: hits.threads,
                    messages: hits.messages.into_iter().map(SearchMessage::from).collect(),
                })
            }
            "thread.send" => {
                let p: ThreadSendParams = parse_params(method, params)?;
                let char_count = p.text.chars().count();
                if char_count == 0 || char_count > MAX_SEND_CHARS {
                    return Err(ApiError::invalid(
                        "Message text must be between 1 and 20000 characters.",
                    ));
                }
                let sent = self
                    .send_for(
                        caller,
                        &p.id,
                        NewMessage {
                            id: p.client_msg_id,
                            text: p.text,
                            attachments: p.attachments,
                            options: p.options.map(TurnOptions::from),
                            device: None,
                        },
                    )
                    .map_err(map_engine_err)?;
                to_json(ThreadSendAnswer {
                    message: sent.message,
                    queued: sent.queued,
                })
            }
            "thread.stop" => {
                let p: IdParams = parse_params(method, params)?;
                self.stop_for(caller, &p.id).map_err(map_engine_err)?;
                Ok(json!({}))
            }
            "thread.resume" => {
                let p: ThreadResumeParams = parse_params(method, params)?;
                let full_for = p.message_id.as_deref().filter(|_| p.full);
                self.resume_for(caller, &p.id, full_for)
                    .map_err(map_engine_err)?;
                Ok(json!({}))
            }
            "thread.continueAt" => {
                let p: ThreadContinueAtParams = parse_params(method, params)?;
                let full_for = p.message_id.as_deref().filter(|_| p.full);
                let thread = self
                    .continue_at_for(caller, &p.id, full_for)
                    .map_err(map_engine_err)?;
                to_json(ThreadAnswer { thread })
            }
            "thread.continueCancel" => {
                let p: IdParams = parse_params(method, params)?;
                let thread = self
                    .continue_cancel_for(caller, &p.id)
                    .map_err(map_engine_err)?;
                to_json(ThreadAnswer { thread })
            }
            "thread.stopCommands" => {
                let p: IdParams = parse_params(method, params)?;
                self.stop_commands_for(caller, &p.id)
                    .map_err(map_engine_err)?;
                Ok(json!({}))
            }
            "thread.remove" => {
                let p: IdParams = parse_params(method, params)?;
                self.remove_thread_for(caller, &p.id)
                    .map_err(map_engine_err)?;
                Ok(json!({}))
            }
            "thread.update" => {
                let p: ThreadUpdateParams = parse_params(method, params)?;
                let thread = self
                    .update_thread_for(
                        caller,
                        &p.id,
                        ThreadPatch {
                            title: p.title,
                            pinned: p.pinned,
                            archived: p.archived,
                            unread: p.unread,
                            not_for_phones: p.not_for_phones,
                        },
                    )
                    .map_err(map_engine_err)?;
                to_json(ThreadAnswer { thread })
            }
            "approval.answer" => {
                let p: ApprovalAnswerParams = parse_params(method, params)?;
                self.answer_approval_for(caller, &p.thread_id, &p.item_id, p.choice)
                    .map_err(map_engine_err)?;
                Ok(json!({}))
            }
            "question.answer" => {
                let p: QuestionAnswerParams = parse_params(method, params)?;
                self.answer_question_for(caller, &p.thread_id, &p.item_id, &p.answer)
                    .map_err(map_engine_err)?;
                Ok(json!({}))
            }
            "queue.remove" => {
                let p: QueueRemoveParams = parse_params(method, params)?;
                self.remove_queued_for(caller, &p.thread_id, &p.message_id)
                    .map_err(map_engine_err)?;
                Ok(json!({}))
            }
            "attachment.add" => {
                let p: AttachmentAddParams = parse_params(method, params)?;
                // Refused before decoding when even the base64 is larger than any image may be.
                if p.data.len() as u64 > MAX_IMAGE_BYTES.div_ceil(3) * 4 + 4 {
                    return Err(ApiError::invalid(ImageRefusal::Size.text()));
                }
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(p.data.as_bytes())
                    .map_err(|_| ApiError::invalid("The image data is not valid base64."))?;
                let attachment = self
                    .add_attachment_for(caller, &p.thread_id, &p.name, &bytes)
                    .map_err(map_engine_err)?;
                to_json(AttachmentAnswer { attachment })
            }
            "attachment.get" => {
                let p: IdParams = parse_params(method, params)?;
                let (attachment, bytes) =
                    self.attachment_for(caller, &p.id).map_err(map_engine_err)?;
                to_json(AttachmentDataAnswer {
                    attachment,
                    data: base64::engine::general_purpose::STANDARD.encode(bytes),
                })
            }
            "attachment.remove" => {
                let p: IdParams = parse_params(method, params)?;
                self.remove_attachment_for(caller, &p.id)
                    .map_err(map_engine_err)?;
                Ok(json!({}))
            }
            "external.list" => {
                let p: ExternalListParams = parse_params(method, params)?;
                // The agents are asked outside the engine's lock.
                let listing = self
                    .external_list(caller, &p.project_id)
                    .map_err(map_engine_err)?;
                to_json(ExternalListAnswer {
                    sessions: listing
                        .sessions
                        .into_iter()
                        .map(|listed| ExternalEntry {
                            agent: listed.agent,
                            native_id: listed.session.native_id,
                            title: listed.session.title,
                            updated_at: listed.session.updated_at,
                            account_id: listed.session.account_id,
                            account_name: listed.session.account_name,
                            live: listed.session.live,
                            thread_id: listed.thread_id,
                        })
                        .collect(),
                    failed: listing.failed,
                })
            }
            "thread.import" => {
                let p: ThreadImportParams = parse_params(method, params)?;
                let thread = self
                    .import_thread_for(
                        caller,
                        ImportRequest {
                            project_id: p.project_id,
                            agent: p.agent,
                            native_id: p.native_id,
                            account_id: p.account_id,
                        },
                    )
                    .map_err(map_engine_err)?;
                to_json(ThreadImportAnswer { thread })
            }
            "limits.get" => {
                let p: LimitsGetParams = parse_params(method, params)?;
                // The host's and the providers' figures are read outside the engine's lock.
                let limits = self.limits_get(caller, p.refresh).map_err(map_engine_err)?;
                to_json(LimitsGetAnswer { limits })
            }
            "changes.get" => {
                let p: ThreadIdParams = parse_params(method, params)?;
                to_json(self.read_changes(caller, &p.thread_id, crate::changes::read)?)
            }
            "changes.summary" => {
                let p: ThreadIdParams = parse_params(method, params)?;
                to_json(self.read_changes(caller, &p.thread_id, crate::changes::read_summary)?)
            }
            "worktree.base" => {
                // A device is refused before anything else is checked.
                require_desktop(caller, DESKTOP_ONLY_TEXT)?;
                let p: ProjectIdParams = parse_params(method, params)?;
                // git runs outside the engine's lock.
                let env: Env = std::env::vars().collect();
                let (base, folder) = self
                    .worktree_base_for(caller, &p.project_id, &env)
                    .map_err(map_engine_err)?;
                to_json(WorktreeBaseAnswer {
                    base: WorktreeBase {
                        commit: base.commit,
                        short: base.short,
                        subject: base.subject,
                        branch: base.branch,
                        folder: folder.to_string_lossy().into_owned(),
                    },
                })
            }
            "worktree.inspect" => {
                require_desktop(caller, DESKTOP_ONLY_TEXT)?;
                let p: ThreadIdParams = parse_params(method, params)?;
                let env: Env = std::env::vars().collect();
                let (worktree, found) = self
                    .worktree_inspect_for(caller, &p.thread_id, &env)
                    .map_err(map_engine_err)?;
                to_json(WorktreeInspectAnswer {
                    worktree: WorktreeState {
                        path: worktree.path,
                        branch: worktree.branch,
                        base: worktree.base,
                        exists: found.exists,
                        changed: found.changed,
                        changed_more: found.changed_more,
                        files: found.files,
                        ignored: found.ignored,
                        ignored_more: found.ignored_more,
                        lost_commits: found.lost_commits,
                        keeps_branch: found.keeps_branch,
                        fingerprint: found.fingerprint,
                    },
                })
            }
            "worktree.remove" => {
                require_desktop(caller, DESKTOP_ONLY_TEXT)?;
                let p: WorktreeRemoveParams = parse_params(method, params)?;
                let env: Env = std::env::vars().collect();
                let thread = self
                    .worktree_remove_for(caller, &p.thread_id, &p.fingerprint, &env)
                    .map_err(map_engine_err)?;
                to_json(ThreadAnswer { thread })
            }
            "restore.preview" => {
                // A device is refused before anything else is checked.
                require_desktop(caller, RESTORE_DESKTOP_ONLY_TEXT)?;
                let p: RestorePreviewParams = parse_params(method, params)?;
                // git runs outside the engine's lock.
                let env: Env = std::env::vars().collect();
                let found = self
                    .restore_preview_for(caller, &p.thread_id, p.turn, &env)
                    .map_err(map_engine_err)?;
                let all = found.preview.paths;
                let more = all.len().saturating_sub(MAX_PATHS_SHOWN);
                let paths = all
                    .into_iter()
                    .take(MAX_PATHS_SHOWN)
                    .map(|path| RestorePath {
                        path: path.path,
                        change: match path.change {
                            Change::Back => RestoreChange::Back,
                            Change::Changed => RestoreChange::Changed,
                            Change::Gone => RestoreChange::Gone,
                        },
                        outside: path.outside,
                    })
                    .collect();
                to_json(RestorePreviewAnswer {
                    preview: RestorePreview {
                        turn: found.turn,
                        paths,
                        more,
                        staged: found.preview.staged,
                        later_turns: found.later_turns,
                        fingerprint: found.preview.fingerprint,
                    },
                })
            }
            "restore.apply" => {
                require_desktop(caller, RESTORE_DESKTOP_ONLY_TEXT)?;
                let p: RestoreApplyParams = parse_params(method, params)?;
                let env: Env = std::env::vars().collect();
                let thread = self
                    .restore_apply_for(caller, &p.thread_id, p.turn, &p.fingerprint, &env)
                    .map_err(map_engine_err)?;
                to_json(ThreadAnswer { thread })
            }
            "commit.preview" => {
                // A device is refused before anything else is checked.
                require_desktop(caller, COMMIT_DESKTOP_ONLY_TEXT)?;
                let p: ThreadIdParams = parse_params(method, params)?;
                // git runs outside the engine's lock.
                let env: Env = std::env::vars().collect();
                let preview = self
                    .commit_preview_for(caller, &p.thread_id, &env)
                    .map_err(map_engine_err)?;
                to_json(CommitPreviewAnswer { preview })
            }
            "commit.stage" => {
                require_desktop(caller, COMMIT_DESKTOP_ONLY_TEXT)?;
                let p: CommitStageParams = parse_params(method, params)?;
                let env: Env = std::env::vars().collect();
                let preview = self
                    .commit_stage_for(
                        caller,
                        &p.thread_id,
                        &p.paths,
                        p.staged,
                        &p.fingerprint,
                        &env,
                    )
                    .map_err(map_engine_err)?;
                to_json(CommitPreviewAnswer { preview })
            }
            "commit.apply" => {
                require_desktop(caller, COMMIT_DESKTOP_ONLY_TEXT)?;
                let p: CommitApplyParams = parse_params(method, params)?;
                let env: Env = std::env::vars().collect();
                let commit = self
                    .commit_apply_for(caller, &p.thread_id, &p.message, &p.fingerprint, &env)
                    .map_err(map_engine_err)?;
                to_json(CommitApplyAnswer { commit })
            }
            _ => Err(ApiError::invalid(format!("Unknown method: {method}."))),
        }
    }
}

fn require_desktop(caller: &Caller, message: &str) -> Result<(), ApiError> {
    match caller {
        Caller::Desktop => Ok(()),
        Caller::Device { .. } => Err(ApiError::forbidden(message)),
    }
}

fn parse_params<T: DeserializeOwned>(method: &str, params: Value) -> Result<T, ApiError> {
    serde_json::from_value(params)
        .map_err(|err| ApiError::invalid(format!("Invalid parameters for {method}: {err}.")))
}

fn to_json<T: Serialize>(value: T) -> Result<Value, ApiError> {
    serde_json::to_value(value)
        .map_err(|err| ApiError::internal(format!("Failed to serialize response: {err}.")))
}

/// The answer a host gives for an engine error, as every method gives it.
pub fn engine_error(err: EngineError) -> ApiError {
    map_engine_err(err)
}

fn map_engine_err(err: EngineError) -> ApiError {
    match err {
        EngineError::NotFound => ApiError::not_found("Not found."),
        EngineError::Forbidden(msg) => ApiError::forbidden(msg),
        EngineError::NoProvider => ApiError::invalid("No provider is registered for this agent."),
        EngineError::Invalid(msg) => ApiError::invalid(msg),
        EngineError::Busy(msg) => ApiError::busy(msg),
        EngineError::NotWaiting => ApiError::invalid("That item is not waiting for an answer."),
        EngineError::ShutDown => ApiError::busy("The sessions engine is shut down."),
        EngineError::Store(StoreError::Busy(_)) => ApiError::busy("The sessions store is busy."),
        EngineError::Store(StoreError::NotFound(_)) => ApiError::not_found("Not found."),
        EngineError::Io(err) => ApiError::internal(format!("Internal I/O error: {err}.")),
        EngineError::Store(err) => ApiError::internal(format!("Internal store error: {err}.")),
    }
}
