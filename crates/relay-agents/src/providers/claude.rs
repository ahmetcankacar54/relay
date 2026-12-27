//! Claude Code provider backed by one `claude -p --output-format stream-json` process per turn.
//!
//! Runs the owner's installed `claude` CLI directly in the thread's Relay account profile folder
//! (`CLAUDE_CONFIG_DIR`) with `cli_environment` plus the A5 `PATH` rule. Permission questions flow
//! through `relay __approver` and the per-turn approval folder (`approval::ask_host` / `approval::visible`).

use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

use relay_core::sessions::{IndexedSession, assert_contained, scan_sessions};
use serde_json::{Map, Value, json};

use crate::approval;
use crate::calls;
use crate::delegate::{
    APPROVAL_DIR_ENV, APPROVAL_HOST_PID_ENV, APPROVAL_SERVER, APPROVAL_TOOL, APPROVAL_WAIT_ENV,
    Agent, end, is_model, is_session_id,
};
use crate::env::Env;
use crate::external;
use crate::model::{
    AccessMode, AccessOffer, AppendField, ApprovalChoice, ApprovalOption, Capabilities, Enforcer,
    Failure, FailureClass, FileDiff, ItemKind, ItemStatus, MAX_OUTPUT, MAX_TEXT, Model,
    NoticeLevel, PlanEntry, PlanStatus, ToolKind, TurnUsage, capped,
};
use crate::provider::{
    AccountInfo, Accounts, AgentsServer, ApprovalAnswer, ExternalMessage, ExternalSession,
    Provider, ProviderEvent, Reply, ReplyReceiver, Sink, Stop, TurnEnd, TurnRequest,
};
use crate::providers::claude_catalog::{self, Catalog, words};
use crate::providers::cli::{VERSION_WAIT, cli_version};
use crate::providers::diff::{
    REPLACES_FILE, TextKind, build_file_diff, exact_file_diff, may_replace_file, whole_file_diff,
};
use crate::providers::{HeldBytes, READER_WAIT, claude_env, join_until, push_kept};

/// Polling interval inside the turn loop for stdout lines, replies, and stop.
const LOOP_POLL: Duration = Duration::from_millis(15);
/// Minimum interval between scans of the per-turn approval folder on disk.
const APPROVAL_SCAN_EVERY: Duration = Duration::from_millis(100);
/// MCP tool-call timeout on the `relay_approval` server entry (24 hours, in ms).
const APPROVAL_MCP_TIMEOUT_MS: u64 = 24 * 60 * 60 * 1000;
/// How long `relay __approver` waits for an answer in host mode (24 hours minus 2 minutes, in s),
/// so the approver always gives up before Claude Code would abort the MCP call.
const APPROVAL_WAIT_SECS: u64 = 24 * 60 * 60 - 2 * 60;
/// How long to wait for `claude` to exit cleanly after printing its `result` line or closing stdout.
const EXIT_GRACE: Duration = Duration::from_secs(2);
/// Maximum length (in characters) of a tool call's serialized input to show on `ToolCall::input`.
const SHORT_INPUT_MAX_CHARS: usize = 1024;
/// How much of `claude`'s stderr goes back to the caller on a transport failure.
const ERROR_TAIL: usize = 800;
/// Maximum stderr bytes retained in memory while draining the child's stderr pipe.
const STDERR_KEEP_BYTES: usize = 64 * 1024;
/// Safety cap on a single line read from stdout so malformed output cannot exhaust memory.
const MAX_LINE_BYTES: usize = 32 * 1024 * 1024;
/// Lines read from `claude`'s stdout and not yet handled. A reader that is this far ahead waits,
/// which holds `claude` back through its pipe.
const STDOUT_QUEUE: usize = 256;
/// The most bytes of lines read from `claude`'s stdout and not yet handled; the reader waits past
/// it too. One line larger than this (up to [`MAX_LINE_BYTES`]) still goes when nothing else waits.
const STDOUT_QUEUE_BYTES: usize = 64 * 1024 * 1024;
/// How much of a tool call's streamed input is kept to read it once complete (as much as one
/// line may hold). A longer input is shown cut, from its start.
const INPUT_JSON_KEEP: usize = MAX_LINE_BYTES;

const CLAUDE_EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

const SIGNED_OUT_PHRASES: [&str; 4] = [
    "failed to authenticate",
    "claude auth login",
    "not logged in",
    "/login",
];

const MISSING_APPROVER_TEXT: &str =
    "The Relay permission approver is missing, so Claude Code cannot run.";
const MISSING_ACCOUNT_TEXT: &str = "Claude Code requires a Relay account.";
const EXTERNAL_NOT_IN_FOLDER_TEXT: &str =
    "Claude Code keeps no such session for this folder in that account.";
/// The largest image a Claude Code turn takes. Neither `claude --help` nor its documentation was
/// read here (Relay does not run `claude` outside a turn), so this is the figure the brief gives;
/// a guess to be checked live.
const CLAUDE_IMAGE_MAX_BYTES: u64 = 5 * 1024 * 1024;
const TRANSPORT_ENDED_TEXT: &str = "Claude Code stopped unexpectedly before the turn finished.";
const APPROVAL_NOT_DELIVERED_TEXT: &str =
    "Relay could not pass your answer to Claude Code. It will keep trying while this turn runs.";
const ALLOW_NOT_DELIVERED_TEXT: &str = "Relay could not pass your permission to Claude Code, so nothing was allowed and the turn ended.";

/// Private folder holding `<id>.request.json` and `<id>.decision` files for one turn. Whoever can
/// write there answers for the owner, so it lies where Relay keeps its own ([`TurnRequest::runs`]).
/// Removed automatically when the turn finishes or unwinds.
struct ApprovalDir {
    path: PathBuf,
}

impl ApprovalDir {
    fn create(runs: &Path) -> std::io::Result<Self> {
        relay_core::fs_util::create_private_dir_all(runs)?;
        for _ in 0..8 {
            let path = runs.join(format!("approvals-{}", uuid::Uuid::new_v4().simple()));
            match relay_core::fs_util::create_private_dir(&path) {
                Ok(()) => return Ok(Self { path }),
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(err) => return Err(err),
            }
        }
        Err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "Could not create a private approval folder for this turn.",
        ))
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for ApprovalDir {
    fn drop(&mut self) {
        // The folder is Relay's own: make it writable again first, in case a turn ended while
        // something had taken that away.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let _ = std::fs::set_permissions(&self.path, std::fs::Permissions::from_mode(0o700));
        }
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// Provider running Claude Code threads via one `claude -p` process per turn in the thread's
/// Relay account profile folder.
pub struct ClaudeProvider {
    exe: PathBuf,
    env: Env,
    approver: Option<PathBuf>,
    accounts: Arc<dyn Accounts>,
    shutting_down: AtomicBool,
    /// What `exe` calls its version, with the time its file was last changed.
    version: Mutex<Option<(Option<SystemTime>, String)>>,
}

/// What one account's profile says about models.
struct ProfileModels {
    config: Option<Value>,
    /// The model its settings name.
    named: Option<String>,
    catalog: Option<Catalog>,
}

impl ClaudeProvider {
    pub fn new(
        exe: PathBuf,
        env: Env,
        approver: Option<PathBuf>,
        accounts: Arc<dyn Accounts>,
    ) -> Self {
        Self {
            exe,
            env,
            approver,
            accounts,
            shutting_down: AtomicBool::new(false),
            version: Mutex::new(None),
        }
    }

    /// What this Claude Code calls its version, read again when its file changed.
    fn version(&self) -> Option<String> {
        let changed = std::fs::metadata(&self.exe)
            .and_then(|meta| meta.modified())
            .ok();
        let mut known = self
            .version
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((at, version)) = &*known
            && *at == changed
        {
            return Some(version.clone());
        }
        let mut env = self.env.clone();
        crate::providers::apply_cli_path(&mut env, &self.env, &self.exe);
        let version = cli_version(&self.exe, &env, VERSION_WAIT)?;
        *known = Some((changed, version.clone()));
        Some(version)
    }

    /// What `account_id`'s profile says about models, read while it is open; `None` when it cannot
    /// be opened.
    fn profile_models(&self, account_id: &str) -> Option<ProfileModels> {
        let opened = self.accounts.open(Agent::Claude, account_id).ok()?;
        let profile = &opened.profile;
        Some(ProfileModels {
            config: read_json(&profile.join(".claude.json")),
            named: named_model(&profile.join("settings.json")),
            catalog: claude_catalog::newest([(profile.as_path(), None)]),
        })
    }

    /// The account `account_id` names, when the seam lists it.
    fn listed_account(&self, account_id: Option<&str>) -> Option<AccountInfo> {
        let account_id = account_id.filter(|id| !id.is_empty())?;
        self.accounts
            .list(Agent::Claude)
            .into_iter()
            .find(|account| account.id == account_id)
    }

    /// The sessions `account`'s profile keeps whose folder is `folder`, with where each one's
    /// transcript lives. The profile is opened through the seam, as a turn opens it (so its lock
    /// is respected), and let go before this returns.
    fn sessions_of(
        &self,
        account: &AccountInfo,
        folder: &Path,
    ) -> Result<Vec<(ExternalSession, IndexedSession)>, String> {
        let opened = self.accounts.open(Agent::Claude, &account.id)?;
        let scan = scan_sessions(&opened.profile, &account.id, &[], &Default::default());
        let now = relay_core::clock::now_ms();
        let found = scan
            .sessions
            .into_iter()
            .filter(|session| {
                is_session_id(&session.id) && external::same_folder(&session.project_dir, folder)
            })
            .map(|session| {
                let meta = std::fs::metadata(&session.file).ok();
                let updated_at = meta
                    .as_ref()
                    .and_then(|meta| relay_core::fs_util::mtime_ms(meta).ok())
                    .map_or(0, |ms| ms as i64);
                // When the file that keeps it was made, where the system says.
                let created_at = meta
                    .and_then(|meta| meta.created().ok())
                    .and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok())
                    .map_or(0, |since| i64::try_from(since.as_millis()).unwrap_or(0));
                let listed = ExternalSession {
                    native_id: session.id.clone(),
                    title: crate::codex_app::one_line(&session.title),
                    updated_at,
                    created_at,
                    account_id: Some(account.id.clone()),
                    account_name: Some(account.name.clone()),
                    live: external::looks_live(updated_at, now),
                };
                (listed, session)
            })
            .collect();
        drop(opened);
        Ok(found)
    }
}

impl Provider for ClaudeProvider {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            agent: Agent::Claude,
            access: vec![
                AccessOffer {
                    mode: AccessMode::Read,
                    by: Enforcer::PlanMode,
                },
                AccessOffer {
                    mode: AccessMode::Ask,
                    by: Enforcer::Prompts,
                },
                AccessOffer {
                    mode: AccessMode::Edit,
                    by: Enforcer::Prompts,
                },
                AccessOffer {
                    mode: AccessMode::Auto,
                    by: Enforcer::Classifier,
                },
                AccessOffer {
                    mode: AccessMode::Full,
                    by: Enforcer::None,
                },
                AccessOffer {
                    mode: AccessMode::Refuse,
                    by: Enforcer::Prompts,
                },
            ],
            // With images a turn reads one user message from stdin (`--input-format stream-json`).
            images: true,
            image_max_bytes: CLAUDE_IMAGE_MAX_BYTES,
            questions: false,
            interrupt: true,
            steer: false,
            resume: true,
            import: true,
            accounts: true,
        }
    }

    /// The sessions of every account's profile whose folder is `folder`. An account whose profile
    /// cannot be opened is skipped; only when none could be read and one failed is it an error.
    fn external_sessions(
        &self,
        folder: &Path,
        limit: usize,
    ) -> Result<Vec<ExternalSession>, String> {
        let mut sessions = Vec::new();
        let mut failed = None;
        for account in self.accounts.list(Agent::Claude) {
            match self.sessions_of(&account, folder) {
                Ok(found) => sessions.extend(found.into_iter().map(|(session, _)| session)),
                Err(reason) => failed = Some(reason),
            }
        }
        if let (true, Some(reason)) = (sessions.is_empty(), failed) {
            return Err(reason);
        }
        external::newest_first(&mut sessions, limit);
        Ok(sessions)
    }

    fn external_session(
        &self,
        folder: &Path,
        native_id: &str,
        account_id: Option<&str>,
    ) -> Result<Option<ExternalSession>, String> {
        let Some(account) = self.listed_account(account_id) else {
            return Ok(None);
        };
        Ok(self
            .sessions_of(&account, folder)?
            .into_iter()
            .map(|(session, _)| session)
            .find(|session| session.native_id == native_id))
    }

    fn external_messages(
        &self,
        folder: &Path,
        native_id: &str,
        account_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<ExternalMessage>, String> {
        let account = self
            .listed_account(account_id)
            .ok_or_else(|| EXTERNAL_NOT_IN_FOLDER_TEXT.to_owned())?;
        // The profile stays open, under its lock, while the transcript is read.
        let opened = self.accounts.open(Agent::Claude, &account.id)?;
        let scan = scan_sessions(&opened.profile, &account.id, &[], &Default::default());
        let session = scan
            .sessions
            .into_iter()
            .find(|session| {
                session.id == native_id && external::same_folder(&session.project_dir, folder)
            })
            .ok_or_else(|| EXTERNAL_NOT_IN_FOLDER_TEXT.to_owned())?;
        let messages =
            transcript_last(&session, limit, external::IMPORT_MESSAGE_CHARS).map_err(|err| {
                format!("Claude Code's record of this session could not be read: {err}")
            });
        drop(opened);
        messages
    }

    /// The models Claude itself lists for the account, every version of them: the list Claude Code
    /// keeps in its profile, or the one the Claude app keeps for the same organization, whichever
    /// is newer. The default is marked where its `settings.json` names a model.
    ///
    /// Without an account (a new session whose account is not chosen yet), and for one with no
    /// list of its own, the newest list there is, so the model and its effort can be chosen first;
    /// with none at all, the short names, which every account takes.
    fn models(&self, account_id: Option<&str>) -> Vec<Model> {
        let account_id = account_id.filter(|id| !id.is_empty());
        let mut own = None;
        if let Some(account_id) = account_id {
            match self.profile_models(account_id) {
                Some(read) => own = Some(read),
                None => return Vec::new(),
            }
        }
        let others: Vec<ProfileModels> = self
            .accounts
            .list(Agent::Claude)
            .iter()
            .filter(|account| Some(account.id.as_str()) != account_id)
            .filter_map(|account| self.profile_models(&account.id))
            .collect();
        // They all run on this Claude Code: what one of them was told it is too old for holds for
        // every one.
        let updates: Vec<(String, String)> = own
            .iter()
            .chain(&others)
            .filter_map(|read| read.config.as_ref())
            .flat_map(claude_catalog::updates)
            .collect();
        let (config, named, listed) = own.map_or((None, None, None), |read| {
            (read.config, read.named, read.catalog)
        });
        let app = crate::env::env_get(&self.env, "HOME")
            .or_else(|| crate::env::env_get(&self.env, "USERPROFILE"))
            .filter(|home| !home.is_empty())
            .map(|home| Path::new(home).join(".claude"));
        let app_list =
            |organization: Option<&str>| claude_catalog::newest([(app.as_deref()?, organization)]);
        let organization = config
            .as_ref()
            .and_then(|config| config["oauthAccount"]["organizationUuid"].as_str())
            .filter(|id| !id.is_empty());
        let catalog =
            claude_catalog::later_of([listed, organization.and_then(|id| app_list(Some(id)))])
                .or_else(|| {
                    claude_catalog::later_of(
                        others
                            .into_iter()
                            .map(|read| read.catalog)
                            .chain([app_list(None)]),
                    )
                });
        let mut models = match catalog {
            Some(catalog) => catalog.models(&updates, || self.version()),
            None => claude_models(config.as_slice()),
        };
        if let Some(named) = named {
            mark_claude_default(&mut models, &named);
        }
        models
    }

    fn mark_default(&self, models: &mut Vec<Model>, ran: &str) {
        mark_claude_default(models, ran);
    }

    fn run_turn(&self, request: &TurnRequest, sink: &dyn Sink, stop: &Stop) -> TurnEnd {
        if stop.is_set() {
            return TurnEnd::Interrupted;
        }
        if self.shutting_down.load(Ordering::SeqCst) {
            return TurnEnd::Failed(Failure {
                class: FailureClass::Transport,
                text: "Claude Code provider is shut down.".to_owned(),
                resets_at: None,
            });
        }
        // With images the owner's message goes to stdin as one stream-json user message; without
        // them nothing changes (the text goes after `--`).
        let stdin_message = if request.files.is_empty() {
            None
        } else {
            match user_message_line(request) {
                Ok(line) => Some(line),
                Err(failure) => return TurnEnd::Failed(failure),
            }
        };
        let Some(account) = request.account.as_deref() else {
            return TurnEnd::Failed(Failure {
                class: FailureClass::Validation,
                text: MISSING_ACCOUNT_TEXT.to_owned(),
                resets_at: None,
            });
        };
        let needs_approver = request.options.access != AccessMode::Read;
        let approver = if needs_approver {
            match self.approver.as_deref() {
                Some(path) => Some(path),
                None => {
                    return TurnEnd::Failed(Failure {
                        class: FailureClass::Provider,
                        text: MISSING_APPROVER_TEXT.to_owned(),
                        resets_at: None,
                    });
                }
            }
        } else {
            None
        };

        let approval_dir = if needs_approver {
            match ApprovalDir::create(&request.runs) {
                Ok(dir) => Some(dir),
                Err(err) => {
                    return TurnEnd::Failed(Failure {
                        class: FailureClass::Transport,
                        text: format!("Could not prepare permission folder: {err}"),
                        resets_at: None,
                    });
                }
            }
        } else {
            None
        };

        let args = build_args(
            request,
            approver,
            approval_dir.as_ref().map(ApprovalDir::path),
        );
        let env = claude_env(&account.profile, &self.env, &self.exe);

        let mut child = match spawn_claude(
            &self.exe,
            &args,
            &request.folder,
            env,
            stdin_message.is_some(),
        ) {
            Ok(child) => child,
            Err(err) => {
                return TurnEnd::Failed(Failure {
                    class: FailureClass::Transport,
                    text: format!("Could not start Claude Code: {err}"),
                    resets_at: None,
                });
            }
        };

        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let (stdout_tx, rx) = mpsc::sync_channel::<StdoutMsg>(STDOUT_QUEUE);
        let held = HeldBytes::default();
        let stdout_rx = StdoutInbox {
            rx,
            held: held.clone(),
        };
        let stdout_handle = thread::spawn(move || read_stdout_lines(stdout, stdout_tx, held));
        let stderr_tail = Arc::new(Mutex::new(String::new()));
        let stderr_sink = Arc::clone(&stderr_tail);
        let stderr_handle = thread::spawn(move || drain_stderr(stderr, stderr_sink));
        let mut readers = vec![stdout_handle, stderr_handle];
        // Written on a thread of its own: `claude` may read it slowly, or not at all before it
        // fails. Closing stdin afterwards tells it the message is whole; ending its process group
        // ends the write.
        if let (Some(line), Some(mut stdin)) = (stdin_message, child.stdin.take()) {
            readers.push(thread::spawn(move || {
                use std::io::Write as _;
                let _ = stdin
                    .write_all(line.as_bytes())
                    .and_then(|()| stdin.flush());
            }));
        }

        let mut state = TurnState::new(account.name.clone(), request.folder.clone());
        // Nothing but Claude Code itself chooses the model of a new session whose turn names none:
        // a resumed session keeps its own, and a project's settings speak for that project alone.
        let unset = |value: Option<&str>| value.is_none_or(str::is_empty);
        state.own_model = unset(request.options.model.as_deref())
            && unset(request.thread.native_id.as_deref())
            && ["settings.json", "settings.local.json"]
                .iter()
                .all(|file| named_model(&request.folder.join(".claude").join(file)).is_none());
        let mut seen_approvals: HashSet<String> = HashSet::new();
        let mut pending_approvals: Vec<PendingApproval> = Vec::new();
        let mut undelivered = Undelivered::default();
        let mut last_approval_scan: Option<Instant> = None;
        let mut last_plain_line: Option<String> = None;

        let outcome: Option<TurnEnd> = loop {
            if stop.is_set() {
                if let Some(dir) = approval_dir.as_ref() {
                    deny_all_approvals(dir.path(), &mut pending_approvals);
                }
                end(&mut child);
                release_readers(stdout_rx, readers);
                return TurnEnd::Interrupted;
            }

            if let Some(dir) = approval_dir.as_ref() {
                poll_pending_approvals(dir.path(), &mut pending_approvals, &mut undelivered, sink);
                let should_scan =
                    last_approval_scan.is_none_or(|prev| prev.elapsed() >= APPROVAL_SCAN_EVERY);
                if should_scan {
                    last_approval_scan = Some(Instant::now());
                    undelivered.retry(dir.path());
                    withdraw_missing_approvals(dir.path(), &mut pending_approvals, sink);
                    scan_approval_dir(
                        dir.path(),
                        &request.folder,
                        &mut seen_approvals,
                        &mut pending_approvals,
                        &mut undelivered,
                        sink,
                    );
                }
                // The owner allowed something Claude Code could not be told: its card is
                // withdrawn, and the turn ends rather than wait for an answer that never comes.
                if undelivered.allow_failed {
                    deny_all_approvals(dir.path(), &mut pending_approvals);
                    end(&mut child);
                    release_readers(stdout_rx, readers);
                    return TurnEnd::Failed(Failure {
                        class: FailureClass::Transport,
                        text: ALLOW_NOT_DELIVERED_TEXT.to_owned(),
                        resets_at: None,
                    });
                }
            }

            match stdout_rx.recv_timeout(LOOP_POLL) {
                Ok(StdoutMsg::Line(line)) => {
                    if let Some(end) = process_line(&mut state, &line, &mut last_plain_line, sink) {
                        break Some(end);
                    }
                    // Drain any immediately queued lines while remaining responsive to `stop`.
                    let mut drained_end = None;
                    while !stop.is_set() {
                        match stdout_rx.try_recv() {
                            Ok(StdoutMsg::Line(next_line)) => {
                                if let Some(end) =
                                    process_line(&mut state, &next_line, &mut last_plain_line, sink)
                                {
                                    drained_end = Some(end);
                                    break;
                                }
                            }
                            Ok(StdoutMsg::Eof) | Err(TryRecvError::Disconnected) => {
                                drained_end = None;
                                break;
                            }
                            Err(TryRecvError::Empty) => break,
                        }
                    }
                    if let Some(end) = drained_end {
                        break Some(end);
                    }
                }
                Ok(StdoutMsg::Eof) | Err(RecvTimeoutError::Disconnected) => {
                    break None;
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
        };

        if let Some(dir) = approval_dir.as_ref() {
            if !stop.is_set() {
                poll_pending_approvals(dir.path(), &mut pending_approvals, &mut undelivered, sink);
                withdraw_missing_approvals(dir.path(), &mut pending_approvals, sink);
            }
            deny_all_approvals(dir.path(), &mut pending_approvals);
        }

        if stop.is_set() && outcome.is_none() {
            end(&mut child);
            release_readers(stdout_rx, readers);
            return TurnEnd::Interrupted;
        }

        wait_or_end(&mut child, stop, EXIT_GRACE);
        release_readers(stdout_rx, readers);

        if let Some(mut turn_end) = outcome {
            if let TurnEnd::Failed(ref mut failure) = turn_end
                && failure.text.is_empty()
            {
                let stderr_text = stderr_tail
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                let fallback = tail(&stderr_text, ERROR_TAIL);
                failure.text = if fallback.is_empty() {
                    "Claude Code failed to finish the turn.".to_owned()
                } else {
                    fallback
                };
            }
            return turn_end;
        }

        if stop.is_set() {
            return TurnEnd::Interrupted;
        }

        let stderr_text = stderr_tail
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let err_tail = tail(&stderr_text, ERROR_TAIL);
        let text = if !err_tail.is_empty() {
            err_tail
        } else if let Some(plain) = last_plain_line.as_deref() {
            let t = tail(plain, ERROR_TAIL);
            if t.is_empty() {
                TRANSPORT_ENDED_TEXT.to_owned()
            } else {
                t
            }
        } else {
            TRANSPORT_ENDED_TEXT.to_owned()
        };
        TurnEnd::Failed(classify_failure(
            &Value::Null,
            &text,
            &state.account_name,
            state.last_rate_limit_resets_at,
            FailureClass::Transport,
        ))
    }

    fn shutdown(&self) {
        self.shutting_down.store(true, Ordering::SeqCst);
    }
}

fn permission_mode_for(access: AccessMode) -> &'static str {
    match access {
        AccessMode::Read => "plan",
        AccessMode::Ask => "manual",
        AccessMode::Edit => "acceptEdits",
        AccessMode::Auto => "auto",
        AccessMode::Full => "bypassPermissions",
        AccessMode::Refuse => "dontAsk",
    }
}

fn build_args(
    request: &TurnRequest,
    approver: Option<&Path>,
    approval_dir: Option<&Path>,
) -> Vec<String> {
    let mut args: Vec<String> = vec![
        "-p".to_owned(),
        "--output-format".to_owned(),
        "stream-json".to_owned(),
        "--verbose".to_owned(),
        "--include-partial-messages".to_owned(),
    ];
    if let Some(model) = request.options.model.as_deref().filter(|s| !s.is_empty()) {
        args.extend(["--model".to_owned(), model.to_owned()]);
    }
    if let Some(effort) = request.options.effort.as_deref().filter(|s| !s.is_empty()) {
        args.extend(["--effort".to_owned(), effort.to_owned()]);
    }
    if let Some(native_id) = request
        .thread
        .native_id
        .as_deref()
        .filter(|s| !s.is_empty())
    {
        args.extend(["--resume".to_owned(), native_id.to_owned()]);
    }
    if !request.files.is_empty() {
        args.extend(["--input-format".to_owned(), "stream-json".to_owned()]);
    }
    let mut servers = Map::new();
    let mut about_tools = Vec::new();
    if let (Some(approver), Some(dir)) = (approver, approval_dir) {
        let server = json!({
            "command": approver.to_string_lossy(),
            "args": ["__approver"],
            "timeout": APPROVAL_MCP_TIMEOUT_MS,
            "env": {
                APPROVAL_DIR_ENV: dir.to_string_lossy(),
                APPROVAL_WAIT_ENV: APPROVAL_WAIT_SECS.to_string(),
                // The approver stops waiting once this process is gone.
                APPROVAL_HOST_PID_ENV: std::process::id().to_string(),
            },
        });
        servers.insert(APPROVAL_SERVER.to_owned(), server);
        about_tools.extend([
            "--permission-prompt-tool".to_owned(),
            format!("mcp__{APPROVAL_SERVER}__{APPROVAL_TOOL}"),
        ]);
    }
    if let Some(agents) = &request.agents {
        let server = json!({
            "command": agents.command.to_string_lossy(),
            "args": agents.args(),
            "timeout": AgentsServer::CALL_LIMIT.as_millis() as u64,
            "env": agents.env().into_iter().collect::<HashMap<_, _>>(),
            // Its tools are there from the start, not only once Claude Code searched for them.
            "alwaysLoad": true,
        });
        servers.insert(calls::SERVER.to_owned(), server);
        // Each by its whole name: a rule for the server would speak for one that only starts so.
        let own =
            [calls::GIVE, calls::RESULT].map(|tool| format!("mcp__{}__{tool}", calls::SERVER));
        about_tools.extend(["--allowedTools".to_owned(), own.join(",")]);
    }
    if !servers.is_empty() {
        args.extend([
            "--mcp-config".to_owned(),
            json!({ "mcpServers": servers }).to_string(),
        ]);
        args.extend(about_tools);
    }
    // The permission mode comes after `--mcp-config` (which accepts multiple values, as
    // `--allowedTools` does), and the
    // owner's text comes last after `--` so a leading dash is never parsed as an option. With
    // images the text goes to stdin instead, beside them.
    args.extend([
        "--permission-mode".to_owned(),
        permission_mode_for(request.options.access).to_owned(),
    ]);
    if request.files.is_empty() {
        args.extend(["--".to_owned(), request.text.clone()]);
    }
    args
}

/// The owner's message with its images as one stream-json line for `claude`'s stdin: a text block
/// with the text exactly as written, then one base64 image block per file, in order. The type of
/// each image is read again from its own first bytes; nothing is resized or re-encoded.
fn user_message_line(request: &TurnRequest) -> Result<String, Failure> {
    use base64::Engine as _;

    let mut content = Vec::with_capacity(1 + request.files.len());
    if !request.text.is_empty() {
        content.push(json!({ "type": "text", "text": request.text }));
    }
    for file in &request.files {
        let bytes =
            crate::images::read_stored(&file.path, CLAUDE_IMAGE_MAX_BYTES).map_err(|err| {
                Failure {
                    class: FailureClass::Validation,
                    text: format!("Could not read the image {}: {err}.", file.name),
                    resets_at: None,
                }
            })?;
        let Some(kind) = crate::images::detect(&bytes) else {
            return Err(Failure {
                class: FailureClass::Validation,
                text: format!("{} is not a PNG, JPEG, GIF or WebP image.", file.name),
                resets_at: None,
            });
        };
        content.push(json!({
            "type": "image",
            "source": {
                "type": "base64",
                "media_type": kind.mime(),
                "data": base64::engine::general_purpose::STANDARD.encode(&bytes),
            },
        }));
    }
    let message = json!({
        "type": "user",
        "message": { "role": "user", "content": content },
        "parent_tool_use_id": null,
    });
    Ok(format!("{message}\n"))
}

fn spawn_claude(
    exe: &Path,
    args: &[String],
    cwd: &Path,
    env: Env,
    with_stdin: bool,
) -> std::io::Result<Child> {
    let mut command = Command::new(exe);
    command
        .args(args)
        .current_dir(cwd)
        .env_clear()
        .envs(env)
        .stdin(if with_stdin {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    command.spawn()
}

/// Gives `claude` up to `grace` to exit by itself, then ends its whole process group, always: a
/// program it started may still run and hold its output open.
fn wait_or_end(child: &mut Child, stop: &Stop, grace: Duration) {
    let deadline = Instant::now() + grace;
    while matches!(child.try_wait(), Ok(None)) && !stop.is_set() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(20));
    }
    end(child);
}

/// After the process group has ended: stops reading `claude`'s output (a reader waiting on a full
/// queue gives up at once) and waits for the readers at most [`READER_WAIT`].
fn release_readers(stdout_rx: StdoutInbox, readers: Vec<JoinHandle<()>>) {
    stdout_rx.held.close();
    drop(stdout_rx);
    join_until(readers, Instant::now() + READER_WAIT);
}

enum StdoutMsg {
    Line(String),
    Eof,
}

/// The turn's end of the lines read from `claude`'s stdout: at most [`STDOUT_QUEUE`] lines and
/// [`STDOUT_QUEUE_BYTES`] bytes are read ahead of the one handled.
struct StdoutInbox {
    rx: mpsc::Receiver<StdoutMsg>,
    held: HeldBytes,
}

impl StdoutInbox {
    fn took(&self, msg: &StdoutMsg) {
        if let StdoutMsg::Line(line) = msg {
            self.held.release(line.len());
        }
    }

    fn recv_timeout(&self, wait: Duration) -> Result<StdoutMsg, RecvTimeoutError> {
        let msg = self.rx.recv_timeout(wait)?;
        self.took(&msg);
        Ok(msg)
    }

    fn try_recv(&self) -> Result<StdoutMsg, TryRecvError> {
        let msg = self.rx.try_recv()?;
        self.took(&msg);
        Ok(msg)
    }
}

fn read_stdout_lines(
    stdout: Option<std::process::ChildStdout>,
    tx: mpsc::SyncSender<StdoutMsg>,
    held: HeldBytes,
) {
    let Some(stdout) = stdout else {
        let _ = tx.send(StdoutMsg::Eof);
        return;
    };
    let mut reader = BufReader::new(stdout);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        let mut oversized = false;
        let mut hit_eof = false;
        loop {
            let available = match reader.fill_buf() {
                Ok([]) => {
                    hit_eof = true;
                    break;
                }
                Ok(chunk) => chunk,
                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => {
                    hit_eof = true;
                    break;
                }
            };
            if let Some(pos) = available.iter().position(|&b| b == b'\n') {
                if !oversized && buf.len().saturating_add(pos) <= MAX_LINE_BYTES {
                    buf.extend_from_slice(&available[..pos]);
                } else {
                    oversized = true;
                }
                reader.consume(pos + 1);
                break;
            }
            let len = available.len();
            if !oversized && buf.len().saturating_add(len) <= MAX_LINE_BYTES {
                buf.extend_from_slice(available);
            } else {
                oversized = true;
            }
            reader.consume(len);
        }
        if hit_eof && buf.is_empty() && !oversized {
            break;
        }
        if !oversized {
            if buf.last() == Some(&b'\r') {
                buf.pop();
            }
            let line = String::from_utf8_lossy(&buf).into_owned();
            // Past the bytes read ahead, the reader waits, which holds `claude` back.
            if !held.reserve(line.len(), STDOUT_QUEUE_BYTES, || false)
                || tx.send(StdoutMsg::Line(line)).is_err()
            {
                return;
            }
        }
        if hit_eof {
            break;
        }
    }
    let _ = tx.send(StdoutMsg::Eof);
}

fn drain_stderr(stderr: Option<std::process::ChildStderr>, out: Arc<Mutex<String>>) {
    let Some(mut stderr) = stderr else {
        return;
    };
    let mut kept: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        match stderr.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                kept.extend_from_slice(&chunk[..n]);
                if kept.len() > STDERR_KEEP_BYTES {
                    let drop_n = kept.len() - STDERR_KEEP_BYTES;
                    kept.drain(..drop_n);
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    let text = String::from_utf8_lossy(&kept).into_owned();
    *out.lock().unwrap_or_else(|e| e.into_inner()) = text;
}

fn tail(text: &str, max: usize) -> String {
    let text = text.trim();
    let skip = text.chars().count().saturating_sub(max);
    text.chars().skip(skip).collect()
}

struct PendingApproval {
    ask_id: String,
    key: String,
    showable: bool,
    rx: ReplyReceiver<ApprovalAnswer>,
}

#[derive(Clone, Copy)]
enum ApprovalDecision {
    Allow,
    Deny,
    Unshown,
}

fn decision_for_reply(
    reply: Result<ApprovalAnswer, RecvTimeoutError>,
    showable: bool,
) -> Option<ApprovalDecision> {
    match reply {
        Ok(answer) => Some(if answer.choice != ApprovalChoice::Deny {
            ApprovalDecision::Allow
        } else if !showable {
            ApprovalDecision::Unshown
        } else {
            ApprovalDecision::Deny
        }),
        Err(RecvTimeoutError::Disconnected) => Some(if !showable {
            ApprovalDecision::Unshown
        } else {
            ApprovalDecision::Deny
        }),
        Err(RecvTimeoutError::Timeout) => None,
    }
}

/// Writes the answer for `ask_id`. Returns `false` when it could not be written.
fn write_approval_decision(dir: &Path, ask_id: &str, decision: ApprovalDecision) -> bool {
    let word = match decision {
        ApprovalDecision::Allow => "allow",
        ApprovalDecision::Deny => "deny",
        ApprovalDecision::Unshown => "unshown",
    };
    let temp = dir.join(format!(".{ask_id}.answer"));
    let dest = dir.join(format!("{ask_id}.decision"));
    let written = std::fs::write(&temp, word).and_then(|()| std::fs::rename(&temp, dest));
    if written.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    written.is_ok()
}

/// Answers that could not be written for the approver yet. A refusal is tried again on every scan
/// while the turn runs, as long as its question is still there. An allow that cannot be written
/// is never left on its card as allowed: the card is withdrawn and the turn fails
/// ([`Undelivered::allow_failed`]).
#[derive(Default)]
struct Undelivered {
    decisions: Vec<(String, ApprovalDecision)>,
    noticed: bool,
    allow_failed: bool,
}

impl Undelivered {
    fn deliver(&mut self, dir: &Path, ask_id: &str, decision: ApprovalDecision, sink: &dyn Sink) {
        if write_approval_decision(dir, ask_id, decision) {
            return;
        }
        if matches!(decision, ApprovalDecision::Allow) {
            sink.event(ProviderEvent::ApprovalNotDelivered {
                key: format!("approval:{ask_id}"),
            });
            self.allow_failed = true;
            return;
        }
        self.decisions.push((ask_id.to_owned(), decision));
        if !self.noticed {
            self.noticed = true;
            let kind = ItemKind::Notice {
                level: NoticeLevel::Warning,
                code: "approval-not-delivered".to_owned(),
                text: APPROVAL_NOT_DELIVERED_TEXT.to_owned(),
            };
            let key = "notice:approval-not-delivered".to_owned();
            sink.event(ProviderEvent::Started {
                key: key.clone(),
                kind: kind.clone(),
            });
            sink.event(ProviderEvent::Updated {
                key,
                kind,
                status: ItemStatus::Completed,
            });
        }
    }

    fn retry(&mut self, dir: &Path) {
        self.decisions.retain(|(ask_id, decision)| {
            dir.join(format!("{ask_id}.request.json")).is_file()
                && !write_approval_decision(dir, ask_id, *decision)
        });
    }
}

fn poll_pending_approvals(
    dir: &Path,
    pending: &mut Vec<PendingApproval>,
    undelivered: &mut Undelivered,
    sink: &dyn Sink,
) {
    let mut still_pending = Vec::with_capacity(pending.len());
    for entry in pending.drain(..) {
        match decision_for_reply(entry.rx.recv_timeout(Duration::ZERO), entry.showable) {
            Some(decision) => undelivered.deliver(dir, &entry.ask_id, decision, sink),
            None => still_pending.push(entry),
        }
    }
    *pending = still_pending;
}

fn withdraw_missing_approvals(dir: &Path, pending: &mut Vec<PendingApproval>, sink: &dyn Sink) {
    let mut still_pending = Vec::with_capacity(pending.len());
    for entry in pending.drain(..) {
        if !dir.join(format!("{}.request.json", entry.ask_id)).is_file() {
            sink.event(ProviderEvent::ApprovalWithdrawn { key: entry.key });
        } else {
            still_pending.push(entry);
        }
    }
    *pending = still_pending;
}

fn deny_all_approvals(dir: &Path, pending: &mut Vec<PendingApproval>) {
    for entry in pending.drain(..) {
        let decision = if entry.showable {
            ApprovalDecision::Deny
        } else {
            ApprovalDecision::Unshown
        };
        write_approval_decision(dir, &entry.ask_id, decision);
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let Some(ask_id) = name.strip_suffix(".request.json") else {
            continue;
        };
        if is_session_id(ask_id) && !dir.join(format!("{ask_id}.decision")).exists() {
            write_approval_decision(dir, ask_id, ApprovalDecision::Deny);
        }
    }
}

fn scan_approval_dir(
    dir: &Path,
    folder: &Path,
    seen: &mut HashSet<String>,
    pending: &mut Vec<PendingApproval>,
    undelivered: &mut Undelivered,
    sink: &dyn Sink,
) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.ends_with(".request.json"))
        })
        .collect();
    files.sort_by_key(|file| {
        let modified = std::fs::metadata(file).and_then(|m| m.modified()).ok();
        (modified, file.clone())
    });

    for file in files {
        let Some(name) = file.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let Some(ask_id) = name.strip_suffix(".request.json") else {
            continue;
        };
        if !is_session_id(ask_id)
            || seen.contains(ask_id)
            || dir.join(format!("{ask_id}.decision")).exists()
        {
            continue;
        }
        let Ok(raw) = std::fs::read_to_string(&file) else {
            continue;
        };
        let Ok(question) = serde_json::from_str::<Value>(&raw) else {
            // Writer may still be flushing; retry on the next tick.
            continue;
        };
        seen.insert(ask_id.to_owned());

        // The tool and the whole action, as they came: the engine writes hidden characters out
        // (once: written out twice, a text would read as another) and refuses without asking
        // what it cannot show in full. An input the approver had to cut, or one that is not
        // JSON, has nothing that can be shown.
        let tool = question["tool"].as_str().unwrap_or_default().to_owned();
        let (detail, diffs) = match question["input"].as_str() {
            Some(text) if text.len() <= approval::MAX_APPROVAL_SHOWN => {
                match serde_json::from_str::<Value>(text) {
                    Ok(input) => tool_approval(&tool, &input, folder),
                    Err(_) => (String::new(), Vec::new()),
                }
            }
            _ => (String::new(), Vec::new()),
        };
        let showable = approval::shown_whole(
            &approval::visible(&detail),
            &approval::visible_diffs(diffs.clone()),
        );
        let key = format!("approval:{ask_id}");
        let (reply, rx) = Reply::pair();
        sink.event(ProviderEvent::Approval {
            key: key.clone(),
            tool,
            detail,
            diffs,
            options: vec![
                ApprovalOption {
                    id: "allow".to_owned(),
                    choice: ApprovalChoice::AllowOnce,
                },
                ApprovalOption {
                    id: "deny".to_owned(),
                    choice: ApprovalChoice::Deny,
                },
            ],
            reply,
        });

        // If the engine answered synchronously (e.g. refused an empty/oversized action), write
        // the decision immediately without waiting for the next poll tick.
        match decision_for_reply(rx.recv_timeout(Duration::ZERO), showable) {
            Some(decision) => undelivered.deliver(dir, ask_id, decision, sink),
            None => pending.push(PendingApproval {
                ask_id: ask_id.to_owned(),
                key,
                showable,
                rx,
            }),
        }
    }
}

/// What an approval shows for a Claude Code tool and its raw `input`: the text (`detail`) and the
/// file changes as exact diffs. Together they hold the whole input: the shell tool shows its
/// command (and a line when it runs in the background or has a time limit); the file tools show
/// their texts as diffs and every other field as indented JSON; any other tool, or a file tool
/// whose input lacks a field it needs, shows its whole input as indented JSON. The edit tools'
/// texts are parts of a file ([`TextKind::Part`]); `Write`'s content is a whole file, and when a
/// file may be at its path already (a relative path is taken from `folder`), the text starts with
/// [`REPLACES_FILE`].
pub(crate) fn tool_approval(tool: &str, input: &Value, folder: &Path) -> (String, Vec<FileDiff>) {
    let whole = || serde_json::to_string_pretty(input).unwrap_or_default();
    let text =
        |value: &Value, field: &str| value.get(field).and_then(Value::as_str).map(str::to_owned);
    let without = |value: &Value, fields: &[&str]| {
        let mut rest = value.clone();
        if let Some(map) = rest.as_object_mut() {
            for field in fields {
                map.remove(*field);
            }
        }
        rest
    };
    let pretty = |value: &Value| serde_json::to_string_pretty(value).unwrap_or_default();
    match tool {
        "Bash" => {
            // A field beyond these could change what the command may do (running it outside the
            // sandbox, say): then the whole input is shown.
            const SHOWN: [&str; 4] = ["command", "description", "run_in_background", "timeout"];
            let other = input.as_object().is_some_and(|fields| {
                fields
                    .iter()
                    .any(|(name, value)| !SHOWN.contains(&name.as_str()) && !value.is_null())
            });
            let Some(command) = text(input, "command").filter(|_| !other) else {
                return (whole(), Vec::new());
            };
            let mut notes = Vec::new();
            if input.get("run_in_background").and_then(Value::as_bool) == Some(true) {
                notes.push("Runs in the background.".to_owned());
            }
            if let Some(timeout) = input.get("timeout").filter(|t| !t.is_null()) {
                notes.push(format!("Time limit: {timeout} ms."));
            }
            if notes.is_empty() {
                (command, Vec::new())
            } else {
                (format!("{command}\n{}", notes.join(" ")), Vec::new())
            }
        }
        "Edit" => match (
            text(input, "file_path"),
            text(input, "old_string"),
            text(input, "new_string"),
        ) {
            (Some(path), Some(old), Some(new)) => (
                pretty(&without(input, &["old_string", "new_string"])),
                vec![exact_file_diff(
                    &path,
                    Some(&old),
                    Some(&new),
                    TextKind::Part,
                )],
            ),
            _ => (whole(), Vec::new()),
        },
        "MultiEdit" => {
            let (Some(path), Some(edits)) = (
                text(input, "file_path"),
                input.get("edits").and_then(Value::as_array),
            ) else {
                return (whole(), Vec::new());
            };
            let mut diffs = Vec::with_capacity(edits.len());
            let mut rest_edits = Vec::with_capacity(edits.len());
            for edit in edits {
                let (Some(old), Some(new)) = (text(edit, "old_string"), text(edit, "new_string"))
                else {
                    return (whole(), Vec::new());
                };
                diffs.push(exact_file_diff(
                    &path,
                    Some(&old),
                    Some(&new),
                    TextKind::Part,
                ));
                rest_edits.push(without(edit, &["old_string", "new_string"]));
            }
            let mut rest = input.clone();
            rest["edits"] = Value::Array(rest_edits);
            (pretty(&rest), diffs)
        }
        "Write" => match (text(input, "file_path"), text(input, "content")) {
            (Some(path), Some(content)) => {
                let rest = pretty(&without(input, &["content"]));
                // The content is the whole file; a file that is there now (or may be) is said to
                // be replaced, without reading it.
                let detail = if may_replace_file(folder, &path) {
                    format!("{REPLACES_FILE}\n{rest}")
                } else {
                    rest
                };
                (
                    detail,
                    vec![exact_file_diff(&path, None, Some(&content), TextKind::File)],
                )
            }
            _ => (whole(), Vec::new()),
        },
        _ => (whole(), Vec::new()),
    }
}

fn process_line(
    state: &mut TurnState,
    line: &str,
    last_plain_line: &mut Option<String>,
    sink: &dyn Sink,
) -> Option<TurnEnd> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    let Ok(event) = serde_json::from_str::<Value>(trimmed) else {
        *last_plain_line = Some(trimmed.to_owned());
        return None;
    };
    if !event.is_object() {
        return None;
    }
    state.handle_event(&event, sink)
}

#[derive(Clone, Debug, PartialEq)]
struct ToolBlockState {
    key: String,
    tool_use_id: String,
    name: String,
    tool: ToolKind,
    title: String,
    input_json: String,
    /// The streamed input grew past [`INPUT_JSON_KEEP`]: only its start is kept and shown.
    input_cut: bool,
    input_text: Option<String>,
    output: Option<String>,
    diffs: Vec<FileDiff>,
    /// Whether no file was at the path the call names when its input was first seen, before it
    /// ran; unknown until then.
    makes_file: Option<bool>,
    status: ItemStatus,
}

impl ToolBlockState {
    fn to_item_kind(&self) -> ItemKind {
        ItemKind::ToolCall {
            tool: self.tool,
            title: self.title.clone(),
            input: self.input_text.clone(),
            output: self.output.clone(),
            truncated: self.input_cut,
            exit_code: None,
            diffs: self.diffs.clone(),
        }
    }

    /// Takes the call's whole input; a relative path in it is taken from `folder`.
    fn apply_input(&mut self, value: &Value, folder: &Path) {
        if self.makes_file.is_none() && matches!(self.name.as_str(), "Write" | "Edit" | "MultiEdit")
        {
            self.makes_file =
                pick_str(value, &["file_path", "path"]).map(|path| !may_replace_file(folder, path));
        }
        let mapped = map_tool_input(&self.name, value, self.makes_file == Some(true));
        self.input_cut = false;
        self.tool = mapped.tool;
        self.title = mapped.title;
        self.input_text = mapped.input;
        self.diffs = mapped.diffs;
    }
}

enum BlockState {
    // `text` is kept up to what the engine keeps of an item; `cut` says something was left out.
    Text {
        key: String,
        text: String,
        cut: bool,
        completed: bool,
    },
    Thinking {
        key: String,
        text: String,
        cut: bool,
        completed: bool,
    },
    ToolUse(ToolBlockState),
    TodoWrite {
        input_json: String,
        cut: bool,
    },
}

struct TurnState {
    account_name: String,
    /// The folder the turn runs in.
    folder: PathBuf,
    reported_native_id: Option<String>,
    current_message_id: Option<String>,
    next_synth_msg: u64,
    blocks: HashMap<(String, usize), BlockState>,
    tool_use_keys: HashMap<String, (String, usize)>,
    todo_tool_ids: HashSet<String>,
    plan_started: bool,
    last_plan: Option<Vec<PlanEntry>>,
    last_context_used: Option<i64>,
    last_rate_limit_resets_at: Option<i64>,
    /// Claude Code chooses the turn's model by itself, and has not said which yet.
    own_model: bool,
}

impl TurnState {
    fn new(account_name: String, folder: PathBuf) -> Self {
        Self {
            account_name,
            folder,
            reported_native_id: None,
            current_message_id: None,
            next_synth_msg: 0,
            blocks: HashMap::new(),
            tool_use_keys: HashMap::new(),
            todo_tool_ids: HashSet::new(),
            plan_started: false,
            last_plan: None,
            last_context_used: None,
            last_rate_limit_resets_at: None,
            own_model: false,
        }
    }

    fn next_message_id(&mut self) -> String {
        self.next_synth_msg += 1;
        format!("anon-{}", self.next_synth_msg)
    }

    fn next_free_index(&self, msg_id: &str, start: usize) -> usize {
        let mut idx = start;
        while self.blocks.contains_key(&(msg_id.to_owned(), idx)) {
            idx += 1;
        }
        idx
    }

    fn report_native_id(&mut self, sid: Option<&str>, sink: &dyn Sink) {
        let Some(sid) = sid.filter(|s| !s.is_empty()) else {
            return;
        };
        if self.reported_native_id.as_deref() != Some(sid) {
            self.reported_native_id = Some(sid.to_owned());
            sink.event(ProviderEvent::NativeId(sid.to_owned()));
        }
    }

    fn handle_event(&mut self, event: &Value, sink: &dyn Sink) -> Option<TurnEnd> {
        // Sub-agent messages carry a non-null `parent_tool_use_id` and are skipped.
        if event
            .get("parent_tool_use_id")
            .is_some_and(|v| !v.is_null() && v.as_str() != Some(""))
        {
            return None;
        }

        match event.get("type").and_then(Value::as_str)? {
            "system" => {
                if event.get("subtype").and_then(Value::as_str) == Some("init") {
                    self.report_native_id(event.get("session_id").and_then(Value::as_str), sink);
                    if self.own_model
                        && let Some(model) = event.get("model").and_then(Value::as_str)
                    {
                        self.own_model = false;
                        sink.event(ProviderEvent::DefaultModel(model.to_owned()));
                    }
                }
                None
            }
            "rate_limit_event" => {
                if let Some(ts) = event
                    .get("rate_limit_info")
                    .or_else(|| event.get("rateLimitInfo"))
                    .and_then(extract_resets_at)
                    .or_else(|| extract_resets_at(event))
                {
                    self.last_rate_limit_resets_at = Some(ts);
                }
                None
            }
            "stream_event" => {
                self.handle_stream_event(&event["event"], sink);
                None
            }
            "assistant" => {
                self.handle_assistant(event, sink);
                None
            }
            "user" => {
                self.handle_user(event, sink);
                None
            }
            "result" => Some(self.handle_result(event, sink)),
            _ => None,
        }
    }

    fn handle_stream_event(&mut self, inner: &Value, sink: &dyn Sink) {
        let Some(kind) = inner.get("type").and_then(Value::as_str) else {
            return;
        };
        match kind {
            "message_start" => {
                let msg = &inner["message"];
                let msg_id = msg
                    .get("id")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .unwrap_or_else(|| self.next_message_id());
                self.current_message_id = Some(msg_id);
                if let Some(ctx) = extract_context_used(&msg["usage"]) {
                    self.last_context_used = Some(ctx);
                }
            }
            "content_block_start" => {
                let Some(index) = inner.get("index").and_then(Value::as_u64) else {
                    return;
                };
                let index = index as usize;
                let block = &inner["content_block"];
                let msg_id = match self.current_message_id.clone() {
                    Some(id) => id,
                    None => {
                        let id = self.next_message_id();
                        self.current_message_id = Some(id.clone());
                        id
                    }
                };
                let slot = (msg_id.clone(), index);
                let key = block_key(&msg_id, index);

                match block.get("type").and_then(Value::as_str) {
                    Some("text") => {
                        let (initial, cut) = capped(
                            block
                                .get("text")
                                .and_then(Value::as_str)
                                .unwrap_or_default(),
                            MAX_TEXT,
                        );
                        self.blocks.entry(slot).or_insert_with(|| {
                            sink.event(ProviderEvent::Started {
                                key: key.clone(),
                                kind: ItemKind::AssistantMessage {
                                    text: initial.clone(),
                                    truncated: cut,
                                },
                            });
                            BlockState::Text {
                                key,
                                text: initial,
                                cut,
                                completed: false,
                            }
                        });
                    }
                    Some("thinking") => {
                        let (initial, cut) = capped(
                            block
                                .get("thinking")
                                .and_then(Value::as_str)
                                .unwrap_or_default(),
                            MAX_TEXT,
                        );
                        self.blocks.entry(slot).or_insert_with(|| {
                            sink.event(ProviderEvent::Started {
                                key: key.clone(),
                                kind: ItemKind::Reasoning {
                                    text: initial.clone(),
                                    truncated: cut,
                                },
                            });
                            BlockState::Thinking {
                                key,
                                text: initial,
                                cut,
                                completed: false,
                            }
                        });
                    }
                    Some("tool_use") => {
                        let name = block
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned();
                        let tool_use_id = block
                            .get("id")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned();

                        if name == "TodoWrite" {
                            if !tool_use_id.is_empty() {
                                self.todo_tool_ids.insert(tool_use_id);
                            }
                            self.blocks.insert(
                                slot,
                                BlockState::TodoWrite {
                                    input_json: String::new(),
                                    cut: false,
                                },
                            );
                            return;
                        }

                        if !self.blocks.contains_key(&slot) {
                            let initial_input = block.get("input").unwrap_or(&Value::Null);
                            let mut tool_state = ToolBlockState {
                                key: key.clone(),
                                tool_use_id: tool_use_id.clone(),
                                name: name.clone(),
                                tool: map_tool_kind(&name),
                                title: if name.is_empty() {
                                    "tool".to_owned()
                                } else {
                                    name.clone()
                                },
                                input_json: String::new(),
                                input_cut: false,
                                input_text: None,
                                output: None,
                                diffs: Vec::new(),
                                makes_file: None,
                                status: ItemStatus::InProgress,
                            };
                            if !is_empty_object(initial_input) {
                                tool_state.apply_input(initial_input, &self.folder);
                            }
                            let kind = tool_state.to_item_kind();
                            if !tool_use_id.is_empty() {
                                self.tool_use_keys.insert(tool_use_id, slot.clone());
                            }
                            self.blocks.insert(slot, BlockState::ToolUse(tool_state));
                            sink.event(ProviderEvent::Started { key, kind });
                        }
                    }
                    _ => {}
                }
            }
            "content_block_delta" => {
                let Some(index) = inner.get("index").and_then(Value::as_u64) else {
                    return;
                };
                let Some(msg_id) = self.current_message_id.clone() else {
                    return;
                };
                let slot = (msg_id, index as usize);
                let delta = &inner["delta"];
                let Some(delta_type) = delta.get("type").and_then(Value::as_str) else {
                    return;
                };
                let Some(block) = self.blocks.get_mut(&slot) else {
                    return;
                };
                match (delta_type, block) {
                    ("text_delta", BlockState::Text { key, text, cut, .. }) => {
                        if let Some(chunk) = delta
                            .get("text")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                        {
                            push_kept(text, cut, chunk, MAX_TEXT);
                            sink.event(ProviderEvent::Append {
                                key: key.clone(),
                                field: AppendField::Text,
                                chunk: chunk.to_owned(),
                            });
                        }
                    }
                    ("thinking_delta", BlockState::Thinking { key, text, cut, .. }) => {
                        if let Some(chunk) = delta
                            .get("thinking")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                        {
                            push_kept(text, cut, chunk, MAX_TEXT);
                            sink.event(ProviderEvent::Append {
                                key: key.clone(),
                                field: AppendField::Text,
                                chunk: chunk.to_owned(),
                            });
                        }
                    }
                    ("input_json_delta", BlockState::ToolUse(tool_state)) => {
                        if let Some(partial) = delta.get("partial_json").and_then(Value::as_str) {
                            push_kept(
                                &mut tool_state.input_json,
                                &mut tool_state.input_cut,
                                partial,
                                INPUT_JSON_KEEP,
                            );
                        }
                    }
                    ("input_json_delta", BlockState::TodoWrite { input_json, cut }) => {
                        if let Some(partial) = delta.get("partial_json").and_then(Value::as_str) {
                            push_kept(input_json, cut, partial, INPUT_JSON_KEEP);
                        }
                    }
                    _ => {}
                }
            }
            "content_block_stop" => {
                let Some(index) = inner.get("index").and_then(Value::as_u64) else {
                    return;
                };
                let Some(msg_id) = self.current_message_id.clone() else {
                    return;
                };
                let slot = (msg_id, index as usize);
                let todo_payload = match self.blocks.get_mut(&slot) {
                    Some(BlockState::Text {
                        key,
                        text,
                        cut,
                        completed,
                    }) => {
                        *completed = true;
                        sink.event(ProviderEvent::Updated {
                            key: key.clone(),
                            kind: ItemKind::AssistantMessage {
                                text: text.clone(),
                                truncated: *cut,
                            },
                            status: ItemStatus::Completed,
                        });
                        None
                    }
                    Some(BlockState::Thinking {
                        key,
                        text,
                        cut,
                        completed,
                    }) => {
                        *completed = true;
                        sink.event(ProviderEvent::Updated {
                            key: key.clone(),
                            kind: ItemKind::Reasoning {
                                text: text.clone(),
                                truncated: *cut,
                            },
                            status: ItemStatus::Completed,
                        });
                        None
                    }
                    Some(BlockState::ToolUse(tool_state)) => {
                        // The streamed input is needed only until here.
                        let input_json = std::mem::take(&mut tool_state.input_json);
                        if tool_state.input_cut {
                            tool_state.input_text = Some(capped(&input_json, MAX_OUTPUT).0);
                        } else if !input_json.is_empty()
                            && let Ok(parsed) = serde_json::from_str::<Value>(&input_json)
                        {
                            tool_state.apply_input(&parsed, &self.folder);
                        }
                        sink.event(ProviderEvent::Updated {
                            key: tool_state.key.clone(),
                            kind: tool_state.to_item_kind(),
                            status: tool_state.status,
                        });
                        None
                    }
                    Some(BlockState::TodoWrite { input_json, .. }) => (!input_json.is_empty())
                        .then(|| serde_json::from_str::<Value>(input_json).ok())
                        .flatten(),
                    None => None,
                };
                if let Some(payload) = todo_payload {
                    self.apply_todo_write(&payload, sink);
                }
            }
            _ => {}
        }
    }

    fn handle_assistant(&mut self, event: &Value, sink: &dyn Sink) {
        let message = &event["message"];
        if let Some(ctx) = extract_context_used(&message["usage"]) {
            self.last_context_used = Some(ctx);
        }
        let msg_id = message
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| self.next_message_id());

        let Some(blocks) = message.get("content").and_then(Value::as_array) else {
            return;
        };

        for (index, block) in blocks.iter().enumerate() {
            match block.get("type").and_then(Value::as_str) {
                Some("text") => {
                    let final_text = block
                        .get("text")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    let slot = self.resolve_text_slot(&msg_id, index, false);
                    let key = block_key(&slot.0, slot.1);
                    let (final_text, final_cut) = capped(&final_text, MAX_TEXT);
                    if let Some(BlockState::Text {
                        key,
                        text,
                        cut,
                        completed,
                    }) = self.blocks.get_mut(&slot)
                    {
                        if !*completed || *text != final_text || *cut != final_cut {
                            *text = final_text;
                            *cut = final_cut;
                            *completed = true;
                            sink.event(ProviderEvent::Updated {
                                key: key.clone(),
                                kind: ItemKind::AssistantMessage {
                                    text: text.clone(),
                                    truncated: *cut,
                                },
                                status: ItemStatus::Completed,
                            });
                        }
                    } else {
                        self.blocks.insert(
                            slot,
                            BlockState::Text {
                                key: key.clone(),
                                text: final_text.clone(),
                                cut: final_cut,
                                completed: true,
                            },
                        );
                        sink.event(ProviderEvent::Started {
                            key: key.clone(),
                            kind: ItemKind::AssistantMessage {
                                text: final_text.clone(),
                                truncated: final_cut,
                            },
                        });
                        sink.event(ProviderEvent::Updated {
                            key,
                            kind: ItemKind::AssistantMessage {
                                text: final_text,
                                truncated: final_cut,
                            },
                            status: ItemStatus::Completed,
                        });
                    }
                }
                Some("thinking") => {
                    let final_text = block
                        .get("thinking")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    let slot = self.resolve_text_slot(&msg_id, index, true);
                    let key = block_key(&slot.0, slot.1);
                    let (final_text, final_cut) = capped(&final_text, MAX_TEXT);
                    if let Some(BlockState::Thinking {
                        key,
                        text,
                        cut,
                        completed,
                    }) = self.blocks.get_mut(&slot)
                    {
                        if !*completed || *text != final_text || *cut != final_cut {
                            *text = final_text;
                            *cut = final_cut;
                            *completed = true;
                            sink.event(ProviderEvent::Updated {
                                key: key.clone(),
                                kind: ItemKind::Reasoning {
                                    text: text.clone(),
                                    truncated: *cut,
                                },
                                status: ItemStatus::Completed,
                            });
                        }
                    } else {
                        self.blocks.insert(
                            slot,
                            BlockState::Thinking {
                                key: key.clone(),
                                text: final_text.clone(),
                                cut: final_cut,
                                completed: true,
                            },
                        );
                        sink.event(ProviderEvent::Started {
                            key: key.clone(),
                            kind: ItemKind::Reasoning {
                                text: final_text.clone(),
                                truncated: final_cut,
                            },
                        });
                        sink.event(ProviderEvent::Updated {
                            key,
                            kind: ItemKind::Reasoning {
                                text: final_text,
                                truncated: final_cut,
                            },
                            status: ItemStatus::Completed,
                        });
                    }
                }
                Some("tool_use") => {
                    let name = block
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    let tool_use_id = block
                        .get("id")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    let input_val = block.get("input").unwrap_or(&Value::Null);

                    if name == "TodoWrite" {
                        if !tool_use_id.is_empty() {
                            self.todo_tool_ids.insert(tool_use_id);
                        }
                        self.apply_todo_write(input_val, sink);
                        continue;
                    }

                    let slot = if !tool_use_id.is_empty()
                        && let Some(existing) = self.tool_use_keys.get(&tool_use_id).cloned()
                    {
                        existing
                    } else {
                        let direct = (msg_id.clone(), index);
                        match self.blocks.get(&direct) {
                            None | Some(BlockState::ToolUse(_)) => direct,
                            Some(_) => (msg_id.clone(), self.next_free_index(&msg_id, index)),
                        }
                    };

                    let key = block_key(&slot.0, slot.1);
                    if let Some(BlockState::ToolUse(existing)) = self.blocks.get_mut(&slot) {
                        if existing.tool_use_id.is_empty() && !tool_use_id.is_empty() {
                            existing.tool_use_id = tool_use_id.clone();
                        }
                        if !tool_use_id.is_empty() {
                            self.tool_use_keys.insert(tool_use_id, slot.clone());
                        }
                        let before = existing.to_item_kind();
                        existing.apply_input(input_val, &self.folder);
                        let after = existing.to_item_kind();
                        if before != after {
                            sink.event(ProviderEvent::Updated {
                                key: existing.key.clone(),
                                kind: after,
                                status: existing.status,
                            });
                        }
                    } else {
                        let mut tool_state = ToolBlockState {
                            key: key.clone(),
                            tool_use_id: tool_use_id.clone(),
                            name: name.clone(),
                            tool: map_tool_kind(&name),
                            title: if name.is_empty() {
                                "tool".to_owned()
                            } else {
                                name.clone()
                            },
                            input_json: String::new(),
                            input_cut: false,
                            input_text: None,
                            output: None,
                            diffs: Vec::new(),
                            makes_file: None,
                            status: ItemStatus::InProgress,
                        };
                        tool_state.apply_input(input_val, &self.folder);
                        let kind = tool_state.to_item_kind();
                        if !tool_use_id.is_empty() {
                            self.tool_use_keys.insert(tool_use_id, slot.clone());
                        }
                        self.blocks.insert(slot, BlockState::ToolUse(tool_state));
                        sink.event(ProviderEvent::Started { key, kind });
                    }
                }
                _ => {}
            }
        }
    }

    /// Resolves the `(msg_id, index)` slot for a `text` or `thinking` block inside an `assistant`
    /// message. Uses `(msg_id, index)` directly when empty or matching the same block kind; if
    /// Claude emitted separate single-block `assistant` lines sharing one `message.id`, matches an
    /// existing block of the same kind in that message or allocates the next free index.
    fn resolve_text_slot(&self, msg_id: &str, index: usize, is_thinking: bool) -> (String, usize) {
        let direct = (msg_id.to_owned(), index);
        let matches_kind = |state: &BlockState| match state {
            BlockState::Thinking { .. } => is_thinking,
            BlockState::Text { .. } => !is_thinking,
            _ => false,
        };
        match self.blocks.get(&direct) {
            None => direct,
            Some(existing) if matches_kind(existing) => direct,
            Some(_) => {
                if let Some((slot, _)) = self
                    .blocks
                    .iter()
                    .filter(|((mid, _), st)| mid == msg_id && matches_kind(st))
                    .min_by_key(|((_, idx), _)| *idx)
                {
                    slot.clone()
                } else {
                    (msg_id.to_owned(), self.next_free_index(msg_id, index))
                }
            }
        }
    }

    fn handle_user(&mut self, event: &Value, sink: &dyn Sink) {
        let Some(blocks) = event.pointer("/message/content").and_then(Value::as_array) else {
            return;
        };
        for block in blocks {
            if block.get("type").and_then(Value::as_str) != Some("tool_result") {
                continue;
            }
            let Some(tool_use_id) = block
                .get("tool_use_id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            if self.todo_tool_ids.contains(tool_use_id) {
                continue;
            }
            let Some(slot) = self.tool_use_keys.get(tool_use_id).cloned() else {
                continue;
            };
            let is_error = block.get("is_error").and_then(Value::as_bool) == Some(true);
            let output = extract_tool_result_output(block.get("content"));
            if let Some(BlockState::ToolUse(tool_state)) = self.blocks.get_mut(&slot) {
                if output.is_some() {
                    tool_state.output = output;
                }
                tool_state.status = if is_error {
                    ItemStatus::Failed
                } else {
                    ItemStatus::Completed
                };
                sink.event(ProviderEvent::Updated {
                    key: tool_state.key.clone(),
                    kind: tool_state.to_item_kind(),
                    status: tool_state.status,
                });
            }
        }
    }

    fn apply_todo_write(&mut self, input: &Value, sink: &dyn Sink) {
        let Some(todos) = input.get("todos").and_then(Value::as_array) else {
            return;
        };
        let entries: Vec<PlanEntry> = todos
            .iter()
            .map(|entry| PlanEntry {
                text: entry["content"]
                    .as_str()
                    .or_else(|| entry["text"].as_str())
                    .or_else(|| entry["step"].as_str())
                    .unwrap_or_default()
                    .to_owned(),
                status: match entry["status"].as_str().unwrap_or_default() {
                    "in_progress" | "inProgress" => PlanStatus::InProgress,
                    "completed" => PlanStatus::Completed,
                    _ => PlanStatus::Pending,
                },
            })
            .collect();
        if self.last_plan.as_ref() == Some(&entries) {
            return;
        }
        self.last_plan = Some(entries.clone());
        let key = "plan".to_owned();
        let kind = ItemKind::Plan { entries };
        if !self.plan_started {
            self.plan_started = true;
            sink.event(ProviderEvent::Started { key, kind });
        } else {
            sink.event(ProviderEvent::Updated {
                key,
                kind,
                status: ItemStatus::InProgress,
            });
        }
    }

    fn handle_result(&mut self, event: &Value, sink: &dyn Sink) -> TurnEnd {
        self.report_native_id(event.get("session_id").and_then(Value::as_str), sink);
        if let Some(usage) = extract_result_usage(event, self.last_context_used) {
            sink.event(ProviderEvent::Usage(usage));
        }

        let is_error = event.get("is_error").and_then(Value::as_bool) == Some(true)
            || event
                .get("subtype")
                .and_then(Value::as_str)
                .is_some_and(|s| s.starts_with("error"));

        if !is_error {
            return TurnEnd::Completed;
        }

        let text = extract_result_error_text(event);
        TurnEnd::Failed(classify_failure(
            event,
            &text,
            &self.account_name,
            self.last_rate_limit_resets_at,
            FailureClass::Provider,
        ))
    }
}

fn block_key(msg_id: &str, index: usize) -> String {
    format!("msg:{msg_id}:{index}")
}

fn is_empty_object(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Object(map) => map.is_empty(),
        _ => false,
    }
}

fn map_tool_kind(name: &str) -> ToolKind {
    match name {
        "Bash" => ToolKind::Command,
        "Edit" | "MultiEdit" | "Write" | "NotebookEdit" => ToolKind::Edit,
        "Read" => ToolKind::Read,
        "Grep" | "Glob" | "WebSearch" => ToolKind::Search,
        "WebFetch" => ToolKind::Fetch,
        "Task" | "Agent" => ToolKind::Subagent,
        other if other.starts_with("mcp__") => ToolKind::Mcp,
        _ => ToolKind::Other,
    }
}

struct MappedTool {
    tool: ToolKind,
    title: String,
    input: Option<String>,
    diffs: Vec<FileDiff>,
}

/// A tool call as the timeline shows it. `makes_file`: no file was at the path it names before it
/// ran.
fn map_tool_input(name: &str, input: &Value, makes_file: bool) -> MappedTool {
    let tool = map_tool_kind(name);
    let fallback_title = || {
        if name.is_empty() {
            "tool".to_owned()
        } else {
            name.to_owned()
        }
    };

    match name {
        "Bash" => {
            let cmd = input
                .get("command")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            MappedTool {
                tool,
                title: cmd.map(str::to_owned).unwrap_or_else(fallback_title),
                input: cmd.map(str::to_owned),
                diffs: Vec::new(),
            }
        }
        "Edit" => {
            let path = pick_str(input, &["file_path", "path"]);
            let old = input.get("old_string").and_then(Value::as_str);
            let new = input.get("new_string").and_then(Value::as_str);
            let diffs = path
                .and_then(|p| edit_diff(p, old, new, makes_file))
                .into_iter()
                .collect::<Vec<_>>();
            MappedTool {
                tool,
                title: path.map(str::to_owned).unwrap_or_else(fallback_title),
                input: if diffs.is_empty() {
                    short_raw_input(input)
                } else {
                    None
                },
                diffs,
            }
        }
        "MultiEdit" => {
            let path = pick_str(input, &["file_path", "path"]);
            let diffs = match (path, input.get("edits").and_then(Value::as_array)) {
                (Some(p), Some(edits)) => combine_multi_edit_diffs(p, edits, makes_file),
                _ => Vec::new(),
            };
            MappedTool {
                tool,
                title: path.map(str::to_owned).unwrap_or_else(fallback_title),
                input: if diffs.is_empty() {
                    short_raw_input(input)
                } else {
                    None
                },
                diffs,
            }
        }
        "Write" => {
            let path = pick_str(input, &["file_path", "path"]);
            let content = input.get("content").and_then(Value::as_str);
            let diffs = match (path, content) {
                (Some(p), Some(c)) if makes_file => vec![whole_file_diff(p, None, Some(c))],
                // What the file held is not known: its new lines are shown, never as a new file.
                (Some(p), Some(c)) => vec![build_file_diff(p, Some(""), Some(c))],
                _ => Vec::new(),
            };
            MappedTool {
                tool,
                title: path.map(str::to_owned).unwrap_or_else(fallback_title),
                input: if diffs.is_empty() {
                    short_raw_input(input)
                } else {
                    None
                },
                diffs,
            }
        }
        "NotebookEdit" => {
            let path = pick_str(input, &["notebook_path", "file_path", "path"]);
            let old = input.get("old_source").and_then(Value::as_str);
            let new = input.get("new_source").and_then(Value::as_str);
            // A cell's text changes in a notebook that stays, as for an edit.
            let diffs = match (path, old, new) {
                (Some(p), old, Some(new)) => {
                    vec![build_file_diff(p, Some(old.unwrap_or_default()), Some(new))]
                }
                (Some(p), Some(old), None) => vec![build_file_diff(p, Some(old), Some(""))],
                _ => Vec::new(),
            };
            MappedTool {
                tool,
                title: path.map(str::to_owned).unwrap_or_else(fallback_title),
                input: if diffs.is_empty() {
                    short_raw_input(input)
                } else {
                    None
                },
                diffs,
            }
        }
        "Read" => {
            let path = pick_str(input, &["file_path", "path"]);
            MappedTool {
                tool,
                title: path.map(str::to_owned).unwrap_or_else(fallback_title),
                input: short_raw_input(input),
                diffs: Vec::new(),
            }
        }
        "Grep" | "Glob" => {
            let pattern = pick_str(input, &["pattern", "path"]);
            MappedTool {
                tool,
                title: pattern.map(str::to_owned).unwrap_or_else(fallback_title),
                input: short_raw_input(input),
                diffs: Vec::new(),
            }
        }
        "WebFetch" => {
            let url = pick_str(input, &["url"]);
            MappedTool {
                tool,
                title: url.map(str::to_owned).unwrap_or_else(fallback_title),
                input: short_raw_input(input),
                diffs: Vec::new(),
            }
        }
        "WebSearch" => {
            let query = pick_str(input, &["query"]);
            MappedTool {
                tool,
                title: query.map(str::to_owned).unwrap_or_else(fallback_title),
                input: short_raw_input(input),
                diffs: Vec::new(),
            }
        }
        "Task" | "Agent" => {
            let desc = pick_str(input, &["description", "prompt"]);
            MappedTool {
                tool,
                title: desc.map(str::to_owned).unwrap_or_else(fallback_title),
                input: short_raw_input(input),
                diffs: Vec::new(),
            }
        }
        _ => MappedTool {
            tool,
            title: fallback_title(),
            input: short_raw_input(input),
            diffs: Vec::new(),
        },
    }
}

/// The diff of one edit. It changes text of a file that stays: an empty or missing side is empty
/// text of that file, never the file made or deleted; but an edit of nothing (an empty
/// `old_string`) where no file is makes the file.
fn edit_diff(
    path: &str,
    old: Option<&str>,
    new: Option<&str>,
    makes_file: bool,
) -> Option<FileDiff> {
    match (old, new) {
        (Some(""), Some(new)) if makes_file => Some(whole_file_diff(path, None, Some(new))),
        (None, None) => None,
        (old, new) => Some(build_file_diff(
            path,
            Some(old.unwrap_or_default()),
            Some(new.unwrap_or_default()),
        )),
    }
}

fn combine_multi_edit_diffs(path: &str, edits: &[Value], makes_file: bool) -> Vec<FileDiff> {
    // Only the first edit can make the file, and only alone is it the whole change.
    let makes_file = makes_file && edits.len() == 1;
    let mut parts: Vec<FileDiff> = edits
        .iter()
        .filter_map(|edit| {
            let old = edit.get("old_string").and_then(Value::as_str);
            let new = edit.get("new_string").and_then(Value::as_str);
            edit_diff(path, old, new, makes_file)
        })
        .collect();
    if parts.is_empty() {
        return Vec::new();
    }
    if parts.len() == 1 {
        return parts;
    }

    let header = format!("--- a/{path}\n+++ b/{path}\n");
    let mut combined_patch = String::new();
    let mut added = 0u32;
    let mut removed = 0u32;
    let mut wrote_header = false;

    for diff in parts.drain(..) {
        added = added.saturating_add(diff.added);
        removed = removed.saturating_add(diff.removed);
        if diff.patch.is_empty() {
            continue;
        }
        if let Some(body) = diff.patch.strip_prefix(&header) {
            if !wrote_header {
                combined_patch.push_str(&header);
                wrote_header = true;
            }
            combined_patch.push_str(body);
        } else {
            if !combined_patch.is_empty() && !combined_patch.ends_with('\n') {
                combined_patch.push('\n');
            }
            combined_patch.push_str(&diff.patch);
        }
    }

    vec![FileDiff {
        path: path.to_owned(),
        patch: combined_patch,
        added,
        removed,
        exact: false,
    }]
}

fn pick_str<'a>(value: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter()
        .find_map(|key| value.get(*key).and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn short_raw_input(raw: &Value) -> Option<String> {
    match raw {
        Value::Null => None,
        Value::String(text) => (!text.is_empty() && text.chars().count() <= SHORT_INPUT_MAX_CHARS)
            .then(|| text.clone()),
        Value::Object(map) if map.is_empty() => None,
        Value::Array(arr) if arr.is_empty() => None,
        other => {
            let text = serde_json::to_string(other).ok()?;
            (!text.is_empty() && text.chars().count() <= SHORT_INPUT_MAX_CHARS).then_some(text)
        }
    }
}

fn extract_tool_result_output(content: Option<&Value>) -> Option<String> {
    match content? {
        Value::String(s) => Some(s.clone()),
        Value::Array(items) => {
            let texts: Vec<&str> = items
                .iter()
                .filter_map(|item| {
                    if item
                        .get("type")
                        .and_then(Value::as_str)
                        .is_none_or(|t| t == "text")
                    {
                        item.get("text").and_then(Value::as_str)
                    } else {
                        None
                    }
                })
                .collect();
            if !texts.is_empty() {
                Some(texts.join("\n"))
            } else if !items.is_empty() {
                Some(Value::Array(items.clone()).to_string())
            } else {
                None
            }
        }
        Value::Null => None,
        other => Some(other.to_string()),
    }
}

fn sum_prompt_tokens(usage: &Value) -> Option<i64> {
    if !usage.is_object() {
        return None;
    }
    let input = usage.get("input_tokens").and_then(Value::as_i64);
    let cache_read = usage.get("cache_read_input_tokens").and_then(Value::as_i64);
    let cache_create = usage
        .get("cache_creation_input_tokens")
        .and_then(Value::as_i64);
    if input.is_none() && cache_read.is_none() && cache_create.is_none() {
        return None;
    }
    Some(
        input
            .unwrap_or(0)
            .saturating_add(cache_read.unwrap_or(0))
            .saturating_add(cache_create.unwrap_or(0)),
    )
}

fn extract_context_used(usage: &Value) -> Option<i64> {
    sum_prompt_tokens(usage)
}

fn extract_result_usage(event: &Value, last_context_used: Option<i64>) -> Option<TurnUsage> {
    let usage = &event["usage"];
    let mut input_tokens = sum_prompt_tokens(usage);
    let mut output_tokens = usage.get("output_tokens").and_then(Value::as_i64);
    let mut context_size: Option<i64> = None;

    if let Some(model_usage) = event.get("modelUsage").and_then(Value::as_object) {
        let mut model_in: Option<i64> = None;
        let mut model_out: Option<i64> = None;
        for entry in model_usage.values() {
            if let Some(window) = entry
                .get("contextWindow")
                .or_else(|| entry.get("context_window"))
                .and_then(Value::as_i64)
                .filter(|&w| w > 0)
            {
                context_size = Some(context_size.map_or(window, |cur| cur.max(window)));
            }
            let e_in = entry.get("inputTokens").and_then(Value::as_i64);
            let e_read = entry.get("cacheReadInputTokens").and_then(Value::as_i64);
            let e_create = entry
                .get("cacheCreationInputTokens")
                .and_then(Value::as_i64);
            if e_in.is_some() || e_read.is_some() || e_create.is_some() {
                let total = e_in
                    .unwrap_or(0)
                    .saturating_add(e_read.unwrap_or(0))
                    .saturating_add(e_create.unwrap_or(0));
                model_in = Some(model_in.unwrap_or(0).saturating_add(total));
            }
            if let Some(e_out) = entry.get("outputTokens").and_then(Value::as_i64) {
                model_out = Some(model_out.unwrap_or(0).saturating_add(e_out));
            }
        }
        if input_tokens.is_none() {
            input_tokens = model_in;
        }
        if output_tokens.is_none() {
            output_tokens = model_out;
        }
    }

    let context_used = usage
        .get("context_used")
        .or_else(|| usage.get("contextUsed"))
        .and_then(Value::as_i64)
        .or(last_context_used);

    if input_tokens.is_none()
        && output_tokens.is_none()
        && context_used.is_none()
        && context_size.is_none()
    {
        return None;
    }
    Some(TurnUsage {
        input_tokens,
        output_tokens,
        context_used,
        context_size,
    })
}

fn extract_result_error_text(event: &Value) -> String {
    if let Some(text) = event
        .get("result")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return text.to_owned();
    }
    if let Some(errors) = event.get("errors").and_then(Value::as_array) {
        let joined: Vec<&str> = errors
            .iter()
            .filter_map(|e| {
                e.as_str()
                    .or_else(|| e.get("message").and_then(Value::as_str))
            })
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        if !joined.is_empty() {
            return joined.join("\n");
        }
    }
    if let Some(text) = event
        .get("error")
        .and_then(|e| {
            e.as_str()
                .or_else(|| e.get("message").and_then(Value::as_str))
        })
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return text.to_owned();
    }
    String::new()
}

fn classify_failure(
    event: &Value,
    text: &str,
    account_name: &str,
    last_rate_limit_resets_at: Option<i64>,
    fallback_class: FailureClass,
) -> Failure {
    let lower = text.to_ascii_lowercase();
    if SIGNED_OUT_PHRASES.iter().any(|w| lower.contains(w)) {
        return Failure {
            class: FailureClass::SignedOut,
            text: format!(
                "Claude Code is no longer signed in as \"{account_name}\". Renew it on the Accounts page."
            ),
            resets_at: None,
        };
    }

    let structured_limit = [
        event.get("subtype").and_then(Value::as_str),
        event.get("error").and_then(Value::as_str),
        event.pointer("/error/type").and_then(Value::as_str),
        event.get("errorType").and_then(Value::as_str),
        event.pointer("/apiError/type").and_then(Value::as_str),
    ]
    .into_iter()
    .flatten()
    .any(|tag| {
        matches!(
            tag,
            "rate_limit" | "rate_limit_error" | "rate-limit" | "usage_limit" | "error_rate_limit"
        )
    });

    let text_limit = lower.contains("usage limit")
        || lower.contains("rate limit")
        || lower.contains("rate-limit")
        || lower.contains("rate_limit")
        || lower.contains("hit your limit")
        || lower.contains("limit reached")
        || lower.contains("session limit")
        || lower.contains("weekly limit")
        || lower.contains("5-hour limit")
        || lower.contains("quota exceeded")
        || lower.contains("too many requests");

    if structured_limit || text_limit {
        let resets_at = extract_resets_at(event).or(last_rate_limit_resets_at);
        return Failure {
            class: FailureClass::UsageLimit,
            text: text.to_owned(),
            resets_at,
        };
    }

    Failure {
        class: fallback_class,
        text: text.to_owned(),
        resets_at: None,
    }
}

fn extract_resets_at(value: &Value) -> Option<i64> {
    for key in ["resets_at", "resetsAt", "reset_at", "resetAt"] {
        if let Some(ts) = value.get(key).and_then(parse_timestamp_ms) {
            return Some(ts);
        }
    }
    for nested in ["rate_limit_info", "rateLimitInfo", "error", "usage"] {
        if let Some(child) = value.get(nested) {
            for key in ["resets_at", "resetsAt", "reset_at", "resetAt"] {
                if let Some(ts) = child.get(key).and_then(parse_timestamp_ms) {
                    return Some(ts);
                }
            }
        }
    }
    None
}

/// The largest transcript read back, as `relay_core::sessions` reads them.
const MAX_TRANSCRIPT_BYTES: u64 = 128 * 1024 * 1024;
/// A line of a transcript longer than this is skipped, as `relay_core::sessions` skips it.
const MAX_TRANSCRIPT_LINE_BYTES: usize = 3 * 2 * 1024 * 1024;

/// The last `limit` messages of a Claude Code transcript, oldest first, each cut to `max_chars`
/// characters, with the time its record names (`timestamp`). The messages are the ones
/// `relay_core::sessions::read_transcript_last` reads: the user's and the assistant's text, not
/// meta or side-chain records. The transcript must still lie inside its profile, with no link on
/// the way to it, and be a regular file: the file read is the one that was checked
/// ([`open_transcript`]), and at most [`MAX_TRANSCRIPT_BYTES`] of it are read, however it grows.
fn transcript_last(
    session: &IndexedSession,
    limit: usize,
    max_chars: usize,
) -> Result<Vec<ExternalMessage>, relay_core::sessions::SessionError> {
    let file = open_transcript(&session.root, &session.file)?;
    transcript_messages(file, MAX_TRANSCRIPT_BYTES, limit, max_chars)
}

/// Opens transcript `file` of the profile at `root` for reading, never through a link at its last
/// part (`O_NOFOLLOW`), and only when the opened file is a regular file that is the very file at
/// `file`, checked to lie inside `root` with no link on the way after it was opened: its device
/// and inode are those of the path's entry.
fn open_transcript(
    root: &Path,
    file: &Path,
) -> Result<std::fs::File, relay_core::sessions::SessionError> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // A link at the last part fails to open; a pipe never blocks the open.
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let opened = match options.open(file) {
        Ok(opened) => opened,
        #[cfg(unix)]
        Err(err) if err.raw_os_error() == Some(libc::ELOOP) => {
            return Err(relay_core::sessions::SessionError::SymbolicLink);
        }
        Err(err) => return Err(err.into()),
    };
    checked_transcript(root, file, opened)
}

/// `opened`, when it is a regular file and the very file at `file` (same device and inode),
/// which lies inside `root` with no link on the way, as checked now.
fn checked_transcript(
    root: &Path,
    file: &Path,
    opened: std::fs::File,
) -> Result<std::fs::File, relay_core::sessions::SessionError> {
    use relay_core::fs_util::FileId;
    use relay_core::sessions::SessionError;

    if !opened.metadata()?.is_file() {
        return Err(SessionError::UnsupportedRecord);
    }
    assert_contained(root, file)?;
    if FileId::of_file(&opened)? != FileId::of_path(file)? {
        return Err(SessionError::OutsideProfile);
    }
    Ok(opened)
}

/// The messages [`transcript_last`] keeps, read from `file`: at most `cap` bytes of it are read,
/// and a transcript longer than that is [`PreviewLimit`], however long it was when it was opened.
///
/// [`PreviewLimit`]: relay_core::sessions::SessionError::PreviewLimit
fn transcript_messages(
    file: impl Read,
    cap: u64,
    limit: usize,
    max_chars: usize,
) -> Result<Vec<ExternalMessage>, relay_core::sessions::SessionError> {
    let mut reader = BufReader::with_capacity(64 * 1024, file.take(cap.saturating_add(1)));
    let mut total: u64 = 0;
    let mut messages = std::collections::VecDeque::new();
    let mut line = Vec::new();
    loop {
        line.clear();
        let read = (&mut reader)
            .take(MAX_TRANSCRIPT_LINE_BYTES as u64 + 1)
            .read_until(b'\n', &mut line)?;
        if read == 0 {
            break;
        }
        total = total.saturating_add(read as u64);
        if total > cap {
            return Err(relay_core::sessions::SessionError::PreviewLimit);
        }
        if line.len() > MAX_TRANSCRIPT_LINE_BYTES && !line.ends_with(b"\n") {
            // Too long: the rest of the line is skipped.
            let mut rest = Vec::new();
            loop {
                rest.clear();
                let more = (&mut reader)
                    .take(MAX_TRANSCRIPT_LINE_BYTES as u64)
                    .read_until(b'\n', &mut rest)?;
                total = total.saturating_add(more as u64);
                if total > cap {
                    return Err(relay_core::sessions::SessionError::PreviewLimit);
                }
                if more == 0 || rest.ends_with(b"\n") {
                    break;
                }
            }
            continue;
        }
        let Ok(row) = relay_core::lenient_json::from_slice::<Value>(&line) else {
            continue;
        };
        let from_owner = match row.get("type").and_then(Value::as_str) {
            Some("user") => true,
            Some("assistant") => false,
            _ => continue,
        };
        let flagged = |key: &str| {
            row.get(key)
                .is_some_and(relay_core::desktop_files::js_truthy)
        };
        if flagged("isMeta") || flagged("isSidechain") {
            continue;
        }
        let text = transcript_text(&row);
        if text.is_empty() || limit == 0 {
            continue;
        }
        messages.push_back(ExternalMessage {
            from_owner,
            text: text.chars().take(max_chars).collect(),
            at: row.get("timestamp").and_then(parse_timestamp_ms),
        });
        if messages.len() > limit {
            messages.pop_front();
        }
    }
    Ok(messages.into())
}

/// The text of a transcript record's message: its content when that is text, else its text parts
/// joined by new lines.
fn transcript_text(row: &Value) -> String {
    match row.get("message").and_then(|m| m.get("content")) {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter(|c| c.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|c| c.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn parse_timestamp_ms(value: &Value) -> Option<i64> {
    match value {
        Value::Number(n) => {
            let raw = n.as_i64().or_else(|| n.as_f64().map(|f| f as i64))?;
            normalize_unix_ms(raw)
        }
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return None;
            }
            if let Ok(raw) = trimmed.parse::<i64>() {
                return normalize_unix_ms(raw);
            }
            let parsed = relay_core::shared::types::js::date_parse(trimmed);
            if parsed.is_finite() && parsed > 0.0 {
                Some(parsed as i64)
            } else {
                None
            }
        }
        _ => None,
    }
}

fn normalize_unix_ms(raw: i64) -> Option<i64> {
    if raw <= 0 {
        return None;
    }
    // Values below 100 billion are Unix seconds; convert to Unix milliseconds.
    if raw < 100_000_000_000 {
        raw.checked_mul(1000)
    } else {
        Some(raw)
    }
}

/// The models Claude Code offers where it keeps no list ([`claude_catalog`]): the newest of each
/// kind by its short name, then the ones it was told of for the account (kept in the profile's
/// `.claude.json`), in the vendor's own words.
pub fn claude_models(configs: &[Value]) -> Vec<Model> {
    let efforts: Vec<String> = CLAUDE_EFFORTS.iter().map(|e| (*e).to_owned()).collect();
    let mut offered: Vec<Model> = Vec::new();
    for config in configs {
        for option in config["additionalModelOptionsCache"]
            .as_array()
            .into_iter()
            .flatten()
            // One that needs a newer Claude Code is no model's name to run.
            .filter(|option| option["disabled"] != true)
        {
            let Some(id) = option["value"].as_str().filter(|id| is_model(id)) else {
                continue;
            };
            if offered.iter().any(|m| m.id == id) {
                continue;
            }
            let name = words(&option["label"], 60);
            let note = words(&option["description"], 160);
            offered.push(Model {
                id: id.to_owned(),
                name: if name.is_empty() { id.to_owned() } else { name },
                note: (!note.is_empty()).then_some(note),
                efforts: efforts.clone(),
                ..Model::default()
            });
        }
    }

    // The newest version of each kind Claude Code knows, for the short names' labels.
    let known: Vec<(&str, Vec<u32>)> = configs
        .iter()
        .filter_map(|c| c["additionalModelCostsCache"].as_object())
        .flat_map(|costs| costs.keys())
        .filter_map(|id| kind_and_version(id))
        .collect();
    let newest = |kind: &str| {
        known
            .iter()
            .filter(|(of, _)| *of == kind)
            .map(|(_, version)| version)
            .max()
    };

    let mut models = Vec::new();
    for kind in ["opus", "sonnet", "haiku", "fable"] {
        // A kind the account is offered by its full name is listed so, once.
        let prefix = format!("claude-{kind}");
        if offered.iter().any(|m| m.id.starts_with(&prefix)) {
            continue;
        }
        let version = newest(kind).map(Vec::as_slice).unwrap_or_default();
        models.push(Model {
            id: kind.to_owned(),
            name: claude_label(kind, version),
            efforts: if takes_effort(kind, version) {
                efforts.clone()
            } else {
                Vec::new()
            },
            ..Model::default()
        });
    }
    models.extend(offered);
    models
}

/// A full Claude model name taken apart: `claude-opus-5-5` is `opus` and 5.5;
/// `claude-haiku-4-5-20251001`, whose last part is a date, `haiku` and 4.5.
fn kind_and_version(id: &str) -> Option<(&str, Vec<u32>)> {
    let (kind, rest) = id.strip_prefix("claude-")?.split_once('-')?;
    let version: Vec<u32> = rest
        .split('-')
        .filter(|part| part.len() < 8)
        .map(|part| part.parse().ok())
        .collect::<Option<_>>()?;
    (!version.is_empty() && version.len() <= 2).then_some((kind, version))
}

/// Whether a model lets its effort be chosen: Haiku did not before 5.5. No version is the newest.
fn takes_effort(kind: &str, version: &[u32]) -> bool {
    kind != "haiku" || version.is_empty() || *version >= [5, 5][..]
}

/// A kind and its version as they read on the page: "Opus 5.5", or "Opus" with no version known.
fn claude_label(kind: &str, version: &[u32]) -> String {
    let mut label: String = kind
        .chars()
        .enumerate()
        .map(|(at, c)| if at == 0 { c.to_ascii_uppercase() } else { c })
        .collect();
    for (at, part) in version.iter().enumerate() {
        label.push(if at == 0 { ' ' } else { '.' });
        label.push_str(&part.to_string());
    }
    label
}

/// Marks the model Claude Code calls `name` as the default. In a list of short names one stands
/// for the version its label says and no other; in a list of full ones, for the newest of its kind
/// that this Claude Code runs. A model the list does not hold (an older version, `opusplan`) joins
/// it: `--model` takes its name as well.
fn mark_claude_default(models: &mut Vec<Model>, name: &str) {
    // `[1m]` asks for the wide context, which the versions the short names stand for have anyway.
    let plain = |id: &str| id.strip_suffix("[1m]").unwrap_or(id).to_owned();
    let wanted = plain(name);
    let full = kind_and_version(&wanted);
    let label = full.as_ref().map(|(kind, v)| claude_label(kind, v));
    let listed = models.iter().position(|m| plain(&m.id) == wanted);
    let short = || {
        let (kind, _) = full.as_ref()?;
        models
            .iter()
            .position(|m| m.id == *kind && Some(&m.name) == label.as_ref())
    };
    let newest_here = || {
        models.iter().position(|m| {
            m.needs_version.is_none()
                && kind_and_version(&plain(&m.id)).is_some_and(|(kind, _)| kind == wanted)
        })
    };
    if let Some(at) = listed.or_else(short).or_else(newest_here) {
        models[at].is_default = true;
        return;
    }
    let effort = full
        .as_ref()
        .is_none_or(|(kind, version)| takes_effort(kind, version));
    models.push(Model {
        id: name.to_owned(),
        name: label.unwrap_or_else(|| name.to_owned()),
        efforts: CLAUDE_EFFORTS
            .iter()
            .filter(|_| effort)
            .map(|effort| (*effort).to_owned())
            .collect(),
        is_default: true,
        ..Model::default()
    });
}

/// The model a Claude Code `settings.json` names (its `env` first, as Claude Code reads it);
/// `None` when it leaves the choice to the account ("default") or names none.
fn named_model(settings: &Path) -> Option<String> {
    let settings = read_json(settings)?;
    let name = [&settings["env"]["ANTHROPIC_MODEL"], &settings["model"]]
        .into_iter()
        .filter_map(Value::as_str)
        .map(str::trim)
        .find(|name| !name.is_empty())?;
    (name != "default" && is_model(name)).then(|| name.to_owned())
}

/// The JSON in `file`; `None` when it is not there or cannot be read.
fn read_json(file: &Path) -> Option<Value> {
    let text = std::fs::read_to_string(file).ok()?;
    relay_core::lenient_json::from_str(&text).ok()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::providers::diff::rebuild;

    /// The input rebuilt from what the approval shows: the text read back as JSON (after the line
    /// saying a file is replaced, if any), with the texts the diffs hold put back where the tool
    /// keeps them.
    fn rebuilt(tool: &str, detail: &str, diffs: &[FileDiff]) -> Value {
        let json_text = detail
            .strip_prefix(REPLACES_FILE)
            .map_or(detail, |rest| rest.strip_prefix('\n').unwrap());
        let mut input: Value = serde_json::from_str(json_text).unwrap();
        match tool {
            "Edit" => {
                let (old, new) = rebuild(&diffs[0].patch, TextKind::Part);
                assert_eq!(diffs[0].path, input["file_path"]);
                input["old_string"] = json!(old.unwrap());
                input["new_string"] = json!(new.unwrap());
            }
            "MultiEdit" => {
                assert_eq!(diffs.len(), input["edits"].as_array().unwrap().len());
                for (index, diff) in diffs.iter().enumerate() {
                    assert_eq!(diff.path, input["file_path"]);
                    let (old, new) = rebuild(&diff.patch, TextKind::Part);
                    input["edits"][index]["old_string"] = json!(old.unwrap());
                    input["edits"][index]["new_string"] = json!(new.unwrap());
                }
            }
            "Write" => {
                let (old, new) = rebuild(&diffs[0].patch, TextKind::File);
                assert_eq!(old, None);
                assert_eq!(diffs[0].path, input["file_path"]);
                input["content"] = json!(new.unwrap());
            }
            _ => unreachable!(),
        }
        input
    }

    #[test]
    fn each_file_tool_can_be_rebuilt_from_its_text_and_diffs() {
        let inputs = [
            (
                "Edit",
                json!({ "file_path": "src/a.rs", "old_string": "fn a() {}\n", "new_string": "fn a() {\n    b();\n}", "replace_all": true }),
            ),
            (
                "Edit",
                json!({ "file_path": "win.txt", "old_string": "one\r\ntwo\r\n", "new_string": "one\r\n2\r\n" }),
            ),
            (
                "MultiEdit",
                json!({ "file_path": "src/b.rs", "edits": [
                    { "old_string": "x", "new_string": "y", "replace_all": true },
                    { "old_string": "keep\nold\n", "new_string": "keep\nnew\n" },
                    { "old_string": "", "new_string": "" },
                ] }),
            ),
            (
                "Write",
                json!({ "file_path": "notes.md", "content": "# Notes\r\n\nno final newline" }),
            ),
            ("Write", json!({ "file_path": "empty.txt", "content": "" })),
            (
                "Write",
                json!({ "file_path": "there.md", "content": "new text\n" }),
            ),
        ];
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("there.md"), "old text\n").unwrap();
        for (tool, input) in inputs {
            let (detail, diffs) = tool_approval(tool, &input, folder.path());
            assert!(!diffs.is_empty(), "{tool}: {detail}");
            for text in ["old_string", "new_string", "content"] {
                assert!(!detail.contains(&format!("\"{text}\"")), "{tool}: {detail}");
            }
            assert_eq!(rebuilt(tool, &detail, &diffs), input, "{tool}");
        }

        // An edit's texts are parts of a file: no "No newline" mark on the ordinary edit.
        let edit =
            json!({ "file_path": "a", "old_string": "x", "new_string": "y", "replace_all": true });
        let (detail, diffs) = tool_approval("Edit", &edit, folder.path());
        assert!(detail.contains("\"replace_all\": true"), "{detail}");
        assert_eq!(
            diffs[0].patch,
            "--- a/a\n+++ b/a\n@@ -1,1 +1,1 @@\n-x\n+y\n"
        );
        // The flags stay with what they belong to.
        let multi = json!({ "file_path": "f", "edits": [
            { "old_string": "a", "new_string": "b" },
            { "old_string": "c", "new_string": "d", "replace_all": true },
        ] });
        let (detail, _) = tool_approval("MultiEdit", &multi, folder.path());
        let shown: Value = serde_json::from_str(&detail).unwrap();
        assert_eq!(shown["edits"], json!([{}, { "replace_all": true }]));
    }

    #[test]
    fn a_write_over_a_file_that_is_there_says_so_without_reading_it() {
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("there.md"), "what it holds now").unwrap();
        let write = |path: &str| {
            tool_approval(
                "Write",
                &json!({ "file_path": path, "content": "new\n" }),
                folder.path(),
            )
        };
        // A file that is there, by a relative and by an absolute path.
        let (detail, diffs) = write("there.md");
        assert_eq!(
            detail,
            format!("{REPLACES_FILE}\n{{\n  \"file_path\": \"there.md\"\n}}")
        );
        assert!(!diffs[0].patch.contains("what it holds now"));
        let absolute = folder.path().join("there.md");
        assert!(
            write(absolute.to_str().unwrap())
                .0
                .starts_with(REPLACES_FILE)
        );
        // Nothing there: no line.
        assert_eq!(
            write("missing.md").0,
            "{\n  \"file_path\": \"missing.md\"\n}"
        );
    }

    #[test]
    fn other_tools_and_incomplete_file_tools_show_their_whole_input() {
        let pretty = |v: &Value| serde_json::to_string_pretty(v).unwrap();
        let folder = Path::new("/nowhere");
        // An unknown tool with a `command` field shows every field.
        let other = json!({ "command": "status", "server": "prod", "force": true });
        assert_eq!(
            tool_approval("mcp__deploy__run", &other, folder),
            (pretty(&other), vec![])
        );
        // A file tool without a field it needs.
        let edit = json!({ "file_path": "a.rs", "old_string": "x" });
        assert_eq!(
            tool_approval("Edit", &edit, folder),
            (pretty(&edit), vec![])
        );
        let multi = json!({ "file_path": "a.rs", "edits": [{ "old_string": "x" }] });
        assert_eq!(
            tool_approval("MultiEdit", &multi, folder),
            (pretty(&multi), vec![])
        );
        let write = json!({ "content": "x" });
        assert_eq!(
            tool_approval("Write", &write, folder),
            (pretty(&write), vec![])
        );

        // The shell tool: its command, and a line when it runs in the background or has a limit.
        let bash = |input: Value| tool_approval("Bash", &input, folder).0;
        assert_eq!(
            bash(json!({ "command": "cargo test", "description": "Run tests" })),
            "cargo test"
        );
        assert_eq!(
            bash(json!({ "command": "npm run dev", "run_in_background": true })),
            "npm run dev\nRuns in the background."
        );
        assert_eq!(
            bash(json!({ "command": "sleep 5", "timeout": 600000, "run_in_background": true })),
            "sleep 5\nRuns in the background. Time limit: 600000 ms."
        );
        // A field that may change what the command can do shows the whole input.
        let unsandboxed = json!({ "command": "ls", "dangerouslyDisableSandbox": true });
        assert_eq!(bash(unsandboxed.clone()), pretty(&unsandboxed));
        let odd = json!({ "cmd": "ls" });
        assert_eq!(bash(odd.clone()), pretty(&odd));
    }

    /// A record line of a transcript, as Claude Code writes the owner's message.
    fn owner_line(text: &str) -> String {
        format!(
            "{}\n",
            json!({ "type": "user", "message": { "role": "user", "content": text } })
        )
    }

    /// At most the cap is read from the opened file, even when it grows past it after it was
    /// opened and checked: the cap is on the handle, not on the size seen before.
    #[test]
    fn a_transcript_that_grows_past_the_cap_after_it_was_opened_is_refused() {
        use relay_core::sessions::SessionError;
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("session.jsonl");
        std::fs::write(&file, owner_line("hello")).unwrap();
        let cap = 4096;

        let opened = open_transcript(root.path(), &file).unwrap();
        let read = transcript_messages(opened, cap, 10, 100).unwrap();
        assert_eq!(read.len(), 1);
        assert_eq!(read[0].text, "hello");

        let opened = open_transcript(root.path(), &file).unwrap();
        // It grows after the open: many more records than the cap holds.
        let mut more = std::fs::OpenOptions::new()
            .append(true)
            .open(&file)
            .unwrap();
        for _ in 0..200 {
            std::io::Write::write_all(&mut more, owner_line(&"x".repeat(100)).as_bytes()).unwrap();
        }
        drop(more);
        assert!(std::fs::metadata(&file).unwrap().len() > cap);
        assert!(matches!(
            transcript_messages(opened, cap, 10, 100),
            Err(SessionError::PreviewLimit)
        ));
        // A line longer than the cap, skipped in parts, is counted too.
        let long = format!("{}\n", "y".repeat(MAX_TRANSCRIPT_LINE_BYTES * 2));
        assert!(matches!(
            transcript_messages(long.as_bytes(), cap, 10, 100),
            Err(SessionError::PreviewLimit)
        ));
    }

    /// A transcript that is a link (even one inside the profile), or not a regular file, is never
    /// opened; one replaced after it was opened is not the file whose place was checked.
    #[cfg(unix)]
    #[test]
    fn a_linked_irregular_or_replaced_transcript_is_never_read() {
        use relay_core::sessions::SessionError;
        let root = tempfile::tempdir().unwrap();
        let real = root.path().join("real.jsonl");
        std::fs::write(&real, owner_line("hello")).unwrap();
        let link = root.path().join("link.jsonl");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        assert!(matches!(
            open_transcript(root.path(), &link),
            Err(SessionError::SymbolicLink)
        ));

        let folder = root.path().join("folder.jsonl");
        std::fs::create_dir(&folder).unwrap();
        assert!(matches!(
            open_transcript(root.path(), &folder),
            Err(SessionError::UnsupportedRecord)
        ));

        // The file at the path is replaced between the open and the check.
        let opened = std::fs::File::open(&real).unwrap();
        let other = root.path().join("other.jsonl");
        std::fs::write(&other, owner_line("elsewhere")).unwrap();
        std::fs::rename(&other, &real).unwrap();
        assert!(matches!(
            checked_transcript(root.path(), &real, opened),
            Err(SessionError::OutsideProfile)
        ));
        let opened = std::fs::File::open(&real).unwrap();
        assert!(checked_transcript(root.path(), &real, opened).is_ok());
    }
}
