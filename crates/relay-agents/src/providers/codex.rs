//! Codex provider backed by one long-lived `codex app-server` JSON-RPC process.
//!
//! Protocol verified against `codex-cli 0.167.0` (`codex app-server generate-ts`, and
//! `generate-json-schema --experimental` for the experimental API this client opts into).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, TryRecvError, TrySendError};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use relay_core::clock::now_ms;
use serde_json::{Map, Value, json};

use crate::codex_app::{self, Asked, error_text, one_line};
use crate::delegate::{is_effort, is_model, is_session_id};
use crate::env::Env;
use crate::external;
use crate::model::{
    AccessMode, AccessOffer, Agent, AppendField, ApprovalChoice, ApprovalOption, BackgroundCommand,
    Capabilities, Enforcer, Failure, FailureClass, FileDiff, ItemKind, ItemStatus, LimitSource,
    LimitWindow, Limits, MAX_OUTPUT, MAX_TEXT, Model, NoticeLevel, PlanEntry, PlanStatus, ToolKind,
    TurnUsage,
};
use crate::provider::{
    AgentsServer, ApprovalAnswer, ExternalMessage, ExternalSession, LimitsChanged, Provider,
    ProviderEvent, Reply, ReplyReceiver, Sink, Stop, TurnEnd, TurnRequest,
};
use crate::providers::diff::{TextKind, exact_file_diff, whole_file_diff};
use crate::providers::rpc::{Dialect, Incoming, RpcClient, RpcError, stop_cuts_writes};
use crate::providers::{HeldBytes, push_kept};

/// How long `initialize` may take on a newly started app-server.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(30);
/// The largest image a Codex turn takes. The app server's schema (`LocalImageUserInput`, codex
/// 0.167.0) names no limit, so this is the engine's own; the largest size it takes is still to be
/// checked live. Seen live (codex-cli 0.167.0, 2026-12-09): a red PNG kept under its attachment
/// id, with no extension, was read as an image ("Red"), so Codex takes the type from the bytes.
const CODEX_IMAGE_MAX_BYTES: u64 = crate::images::MAX_IMAGE_BYTES;
/// How long `thread/start` or `thread/resume` may take.
const THREAD_TIMEOUT: Duration = Duration::from_secs(120);
/// How long `turn/start` may take to acknowledge the turn.
const TURN_START_TIMEOUT: Duration = Duration::from_secs(60);
/// How long `model/list` may take per page.
const MODELS_TIMEOUT: Duration = Duration::from_secs(30);
/// How long the read of the owner's configuration may keep the model list waiting: it is a local
/// file, and the list is of use without it.
const CONFIG_TIMEOUT: Duration = Duration::from_secs(3);
/// Maximum pages fetched from `model/list`.
const MODEL_PAGES: usize = 20;
/// How long a stop may take on the server: the wait for `turn/completed` after `turn/interrupt`
/// and the clean of the commands the turn left running, together.
pub const DEFAULT_INTERRUPT_TIMEOUT: Duration = Duration::from_secs(8);
/// The part of the interrupt limit (one in this many) kept for the clean: the wait for the turn
/// to end on the server stops that much earlier.
const CLEAN_SHARE_DIVISOR: u32 = 4;
/// Longest wait for the clean of a removed thread's commands.
const FORGET_CLEAN_TIMEOUT: Duration = Duration::from_secs(2);
/// Ends the commands (Codex calls them background terminals) a thread started. Needs the
/// experimental API.
const CLEAN_METHOD: &str = "thread/backgroundTerminals/clean";
/// Lists the commands a thread left running (`{ data: [{ itemId, processId, command, cwd, osPid,
/// cpuPercent, rssKb }], nextCursor }`, probed live with codex-cli 0.167.0). Needs the
/// experimental API.
const LIST_METHOD: &str = "thread/backgroundTerminals/list";
/// Longest wait for the list of a thread's commands, all its pages together.
const LIST_TIMEOUT: Duration = Duration::from_secs(2);
/// The most pages of that list read, should the server never say there are no more.
const LIST_PAGES: usize = 10;
/// How long the app-server may sit idle with no running turns before being ended.
pub const DEFAULT_IDLE_TIMEOUT: Duration = Duration::from_secs(15 * 60);
/// Polling interval inside the turn loop for non-blocking prompt answers and stop checks.
const LOOP_POLL: Duration = Duration::from_millis(10);
/// Polling interval inside the dispatcher thread reading from the RPC queue.
const DISPATCH_POLL: Duration = Duration::from_millis(100);
/// Server messages routed to one turn and not yet handled. A dispatcher that is this far ahead
/// waits, which holds the app-server back through its pipe.
const TURN_QUEUE: usize = 256;
/// The most bytes (as the lines came) of server messages routed to one turn and not yet taken by
/// it; the dispatcher waits past it, as past [`TURN_QUEUE`].
const TURN_QUEUE_BYTES: usize = 64 * 1024 * 1024;
/// How many interrupt limits a new turn of a thread waits for the worker of its previous turn
/// (which the engine may have ended before its worker returned) to finish, its clean included:
/// that worker needs at most one limit after it was told to stop.
const PREVIOUS_TURN_WAIT_FACTOR: u32 = 2;
const PREVIOUS_TURN_BUSY_TEXT: &str =
    "Codex is still ending this session's previous turn. Try again in a moment.";

/// How long listing Codex's sessions, or reading one back, may take in all.
const BROWSE_TIMEOUT: Duration = Duration::from_secs(20);
const LIST_FAILED_TEXT: &str = "Codex could not list its sessions.";
const READ_FAILED_TEXT: &str = "Codex could not read this session.";
const NOT_IN_FOLDER_TEXT: &str = "Codex keeps no such session for this folder.";

const TRANSPORT_ENDED_TEXT: &str = "Codex stopped unexpectedly before the turn finished.";
const SIGN_IN_REFUSED_MSG: &str = "Relay does not handle sign-in or credentials.";
const NO_ALLOW_DECISION_TEXT: &str =
    "Codex asked for an approval that offered no way to allow it, so Relay declined it.";
/// The notice of a stopped turn whose commands could not be ended: the clean failed, and the
/// server, which other sessions still use, was left running. The engine reads the thread's
/// commands when the turn ends, so the header shows the command with its Stop once that read
/// lists it. Its wording is the page's (`sessions.noticeStopLeftRunning`).
const STOP_LEFT_RUNNING_TEXT: &str = "Codex may still be running a command this session started: Relay could not end it. Stop it from the session's header when it shows there.";
/// Why `thread.stopCommands` did not end a thread's commands: the clean failed, and the server,
/// which other sessions still use, was left running.
pub const COMMANDS_NOT_ENDED_TEXT: &str =
    "Relay could not end the commands this session left running in Codex.";
const ANSWER_NOT_DELIVERED_TEXT: &str =
    "Relay could not pass your answer to Codex, so nothing was allowed and the turn ended.";
const FILE_CHANGE_NOT_SHOWN_TEXT: &str = "Codex asked to change files in a way Relay cannot show in full, so Relay refused it without asking.";
/// The fields of a file change approval request Relay knows: the ids and time say nothing about
/// what is allowed, `availableDecisions` gives the choices, `reason` and `grantRoot` are shown.
/// A request with any other field (not null) is refused unasked: it could allow more than shown.
const FILE_APPROVAL_FIELDS: &[&str] = &[
    "threadId",
    "turnId",
    "itemId",
    "approvalId",
    "startedAtMs",
    "availableDecisions",
    "reason",
    "grantRoot",
];

/// Why a wait for an answer ended without one.
enum Unanswered {
    /// Stop was set or the provider shuts down.
    Stopped,
    Rpc(RpcError),
}

/// Server messages routed to one active turn by `threadId`.
enum ServerMsg {
    Notification {
        method: String,
        params: Value,
    },
    Request {
        id: Value,
        method: String,
        params: Value,
    },
    Closed,
}

/// How did a clean of a thread's commands end.
enum Cleaned {
    Done,
    /// The server is closed, which ends its commands.
    ServerGone,
    /// Refused, unanswered in time, or not sent.
    Failed,
}

/// The turns running on one app-server.
#[derive(Default)]
struct RunningTurns {
    count: usize,
}

struct SessionInner {
    rpc: RpcClient,
    loaded_threads: Mutex<HashSet<String>>,
    turns: Arc<TurnRegistry>,
    running: Mutex<RunningTurns>,
    /// By thread, how many commands it left running on this server as last listed completely
    /// (0 once a clean of them was done). A thread not here was never listed.
    commands_read: Mutex<HashMap<String, usize>>,
    /// Removed threads whose commands are not known to be ended yet
    /// ([`CodexProvider::end_removed`]).
    to_end: Mutex<HashSet<String>>,
    /// The server does not know [`LIST_METHOD`], so it can never list a thread's commands.
    cannot_list: AtomicBool,
}

/// The turn registered for each thread of one server: at most one, from before its `turn/start`
/// until its worker is done with the thread (its clean included).
#[derive(Default)]
struct TurnRegistry {
    queues: Mutex<HashMap<String, TurnQueue>>,
    /// Told whenever a registration goes.
    gone: Condvar,
    /// The identity the last registration got.
    last: AtomicU64,
}

/// Where the dispatcher hands a running turn its server messages: each with the size of the line
/// it came as, held to [`TURN_QUEUE`] messages and [`TURN_QUEUE_BYTES`] bytes.
#[derive(Clone)]
struct TurnQueue {
    /// Which registration this is: only it takes itself away.
    id: u64,
    tx: mpsc::SyncSender<(ServerMsg, usize)>,
    held: HeldBytes,
}

/// Why a turn could not register for its thread.
#[derive(Debug, PartialEq, Eq)]
enum Unregistered {
    /// The turn was stopped while it waited.
    Stopped,
    /// The previous turn of the thread still held it at the end of the wait.
    Busy,
}

/// A running turn's end of its [`TurnQueue`].
struct TurnInbox {
    rx: mpsc::Receiver<(ServerMsg, usize)>,
    held: HeldBytes,
}

impl TurnInbox {
    fn recv_timeout(&self, wait: Duration) -> Result<ServerMsg, RecvTimeoutError> {
        let (msg, size) = self.rx.recv_timeout(wait)?;
        self.held.release(size);
        Ok(msg)
    }
}

impl SessionInner {
    fn is_thread_loaded(&self, id: &str) -> bool {
        self.loaded_threads
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(id)
    }

    fn mark_thread_loaded(&self, id: &str) {
        self.loaded_threads
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id.to_owned());
    }

    fn unmark_thread_loaded(&self, id: &str) {
        self.loaded_threads
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id);
    }

    fn running(&self) -> std::sync::MutexGuard<'_, RunningTurns> {
        self.running.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn to_end(&self) -> std::sync::MutexGuard<'_, HashSet<String>> {
        self.to_end.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Thread `id` has `count` commands left running on this server, as listed or cleaned now.
    fn commands_were(&self, id: &str, count: usize) {
        self.commands_read
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id.to_owned(), count);
    }

    /// Whether work of another thread than `thread_id` may still go on on this server: a turn
    /// beyond the caller's `own`, or a thread it holds that left commands running as last listed
    /// (one never listed may have some). A removed thread whose commands are to end is no work.
    fn others_busy(&self, thread_id: &str, own: usize) -> bool {
        if self.running().count > own {
            return true;
        }
        let loaded = self
            .loaded_threads
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let to_end = self.to_end().clone();
        let read = self.commands_read.lock().unwrap_or_else(|e| e.into_inner());
        loaded
            .iter()
            .filter(|id| id.as_str() != thread_id && !to_end.contains(*id))
            .any(|id| read.get(id).is_none_or(|count| *count > 0))
    }
}

impl TurnRegistry {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, TurnQueue>> {
        self.queues.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The queue of the turn registered for `thread_id`.
    fn queue(&self, thread_id: &str) -> Option<TurnQueue> {
        self.lock().get(thread_id).cloned()
    }

    /// Takes every registration away (the server closed), and lets the turns waiting go on.
    fn drain(&self) -> Vec<TurnQueue> {
        let queues = self.lock().drain().map(|(_, queue)| queue).collect();
        self.gone.notify_all();
        queues
    }

    /// Registers a turn of `thread_id`. While another turn of the thread is registered (its
    /// worker still ending it), this waits for that one to go, at most `wait`, and never takes
    /// its place: past the wait it is [`Unregistered::Busy`], and [`Unregistered::Stopped`] as
    /// soon as `stopped` says so.
    fn register(
        self: &Arc<Self>,
        thread_id: &str,
        wait: Duration,
        stopped: impl Fn() -> bool,
    ) -> Result<(TurnInbox, TurnRegistration), Unregistered> {
        let deadline = Instant::now() + wait;
        let mut turns = self.lock();
        while turns.contains_key(thread_id) {
            if stopped() {
                return Err(Unregistered::Stopped);
            }
            let Some(left) = deadline.checked_duration_since(Instant::now()) else {
                return Err(Unregistered::Busy);
            };
            turns = self
                .gone
                .wait_timeout(turns, left.min(LOOP_POLL))
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        let id = self.last.fetch_add(1, Ordering::Relaxed) + 1;
        let (tx, rx) = mpsc::sync_channel(TURN_QUEUE);
        let held = HeldBytes::default();
        turns.insert(
            thread_id.to_owned(),
            TurnQueue {
                id,
                tx,
                held: held.clone(),
            },
        );
        Ok((
            TurnInbox {
                rx,
                held: held.clone(),
            },
            TurnRegistration {
                registry: Arc::clone(self),
                thread_id: thread_id.to_owned(),
                id,
                held,
            },
        ))
    }
}

/// A turn's hold on its thread's server messages. Dropped, it takes away its own registration
/// only (never one made after it), and a turn waiting for the thread goes on.
struct TurnRegistration {
    registry: Arc<TurnRegistry>,
    thread_id: String,
    id: u64,
    held: HeldBytes,
}

impl TurnRegistration {
    /// The turn takes no more messages: what the server still sends for its thread is dropped
    /// and its requests are cancelled, while the thread stays the turn's until it is dropped.
    fn close(&self) {
        // A dispatcher waiting for room in this turn's queue gives up.
        self.held.close();
    }
}

impl Drop for TurnRegistration {
    fn drop(&mut self) {
        {
            let mut turns = self.registry.lock();
            if turns
                .get(&self.thread_id)
                .is_some_and(|queue| queue.id == self.id)
            {
                turns.remove(&self.thread_id);
            }
        }
        self.close();
        self.registry.gone.notify_all();
    }
}

struct ServerSession {
    inner: Arc<SessionInner>,
    dispatcher: Mutex<Option<JoinHandle<()>>>,
}

impl ServerSession {
    fn close(&self) {
        self.inner.rpc.close();
        let current = thread::current().id();
        // Taken in its own statement so the lock is released before the join: the dispatcher
        // may be closing this session itself.
        let dispatcher = self
            .dispatcher
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(handle) = dispatcher
            && handle.thread().id() != current
        {
            let _ = handle.join();
        }
    }

    fn register_turn(
        &self,
        thread_id: &str,
        wait: Duration,
        stopped: impl Fn() -> bool,
    ) -> Result<(TurnInbox, TurnRegistration), Unregistered> {
        let registered = self.inner.turns.register(thread_id, wait, stopped);
        if registered.is_ok() {
            // The turn may leave commands running: what was last listed of them says nothing now.
            self.inner
                .commands_read
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(thread_id);
            // A removed session brought back to Relay keeps what it runs from now on.
            self.inner.to_end().remove(thread_id);
        }
        registered
    }
}

impl Drop for ServerSession {
    fn drop(&mut self) {
        self.close();
    }
}

struct ProviderState {
    server: Option<Arc<ServerSession>>,
    active_ops: usize,
    idle_since: Option<Instant>,
    shutting_down: bool,
}

struct ProviderShared {
    state: Mutex<ProviderState>,
    cv: Condvar,
    idle_timeout: Duration,
    /// What the app server last said about the limits of the account Codex is signed in with.
    limits: Mutex<CodexLimits>,
    /// Told when `limits` changed.
    limits_changed: Mutex<Option<LimitsChanged>>,
}

/// One limit as the app server reported it (`RateLimitSnapshot`, codex-cli 0.167.0): its two
/// windows, each kept until a later update names it again (updates are sparse).
#[derive(Clone, Debug, Default)]
struct CodexLimit {
    /// `limitId`; `None` (or `codex`) is Codex's own limit.
    id: Option<String>,
    name: Option<String>,
    primary: Option<LimitWindow>,
    secondary: Option<LimitWindow>,
}

/// The rate limits and sign-in the app server reported, as last seen. Nothing before the first
/// turn: the app server is never started only to ask.
#[derive(Clone, Debug, Default)]
struct CodexLimits {
    limits: Vec<CodexLimit>,
    /// `planType`, the CLI's own label of the account.
    plan: Option<String>,
    /// `authMode` of the last `account/updated`.
    auth_mode: Option<String>,
    signed_in: Option<bool>,
    as_of: Option<i64>,
}

impl CodexLimits {
    /// The account may have changed: its figures are dropped.
    fn drop_figures(&mut self) {
        self.limits.clear();
        self.as_of = None;
    }

    /// Takes one notification from the app server; whether what it says changed.
    fn take(&mut self, method: &str, params: &Value, now: i64) -> bool {
        let before = self.entry();
        match method {
            "account/rateLimits/updated" => {
                let Some(snapshot) = params.get("rateLimits").filter(|s| s.is_object()) else {
                    return false;
                };
                let plan = snapshot
                    .get("planType")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                if plan.is_some() && self.plan.is_some() && plan != self.plan {
                    self.drop_figures();
                }
                if plan.is_some() {
                    self.plan = plan;
                }
                let id = snapshot
                    .get("limitId")
                    .and_then(Value::as_str)
                    .filter(|id| !id.is_empty() && *id != "codex")
                    .map(str::to_owned);
                let name = snapshot
                    .get("limitName")
                    .and_then(Value::as_str)
                    .filter(|name| !name.trim().is_empty())
                    .map(|name| one_line(name.trim()));
                let index = match self.limits.iter().position(|limit| limit.id == id) {
                    Some(index) => index,
                    None => {
                        self.limits.push(CodexLimit {
                            id: id.clone(),
                            ..CodexLimit::default()
                        });
                        self.limits.len() - 1
                    }
                };
                let limit = &mut self.limits[index];
                if name.is_some() {
                    limit.name = name;
                }
                for (slot, kept) in [
                    ("primary", &mut limit.primary),
                    ("secondary", &mut limit.secondary),
                ] {
                    if let Some(window) = snapshot.get(slot).and_then(|w| {
                        rate_window(w, id.as_deref(), limit_name(&limit.name, &id), slot)
                    }) {
                        *kept = Some(window);
                    }
                }
                // Codex's own limit first, then the others in the order they came.
                self.limits.sort_by_key(|limit| limit.id.is_some());
                self.signed_in = Some(true);
                self.as_of = Some(now);
            }
            "account/updated" => {
                let auth_mode = params
                    .get("authMode")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let plan = params
                    .get("planType")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let other_mode = self.auth_mode.is_some() && auth_mode != self.auth_mode;
                let other_plan = plan.is_some() && self.plan.is_some() && plan != self.plan;
                if auth_mode.is_none() || other_mode || other_plan {
                    self.drop_figures();
                }
                self.signed_in = Some(auth_mode.is_some());
                self.auth_mode = auth_mode;
                if plan.is_some() || self.signed_in == Some(false) {
                    self.plan = plan;
                }
            }
            // A new sign-in: whoever it is, the old figures are not theirs.
            "account/login/completed" => {
                if params.get("success").and_then(Value::as_bool) == Some(false) {
                    return false;
                }
                self.drop_figures();
                self.plan = None;
            }
            _ => return false,
        }
        self.entry() != before
    }

    fn entry(&self) -> Limits {
        let mut entry = Limits::empty(Agent::Codex, LimitSource::Cli, None);
        entry.name = self.plan.clone();
        entry.signed_in = self.signed_in;
        entry.as_of = self.as_of;
        entry.windows = self
            .limits
            .iter()
            .flat_map(|limit| [limit.primary.clone(), limit.secondary.clone()])
            .flatten()
            .collect();
        entry
    }
}

/// The words a limit other than Codex's own goes by: its name, else its id.
fn limit_name(name: &Option<String>, id: &Option<String>) -> Option<String> {
    name.clone().or_else(|| id.clone())
}

/// One `RateLimitWindow` (`usedPercent`, `windowDurationMins`, `resetsAt` in Unix seconds) as a
/// limit window: Codex's own five-hour and weekly windows by their known ids, any other under
/// the limit's own id and words.
fn rate_window(
    raw: &Value,
    limit_id: Option<&str>,
    limit_name: Option<String>,
    slot: &str,
) -> Option<LimitWindow> {
    let used = raw.get("usedPercent").and_then(Value::as_f64)?;
    let minutes = raw.get("windowDurationMins").and_then(Value::as_i64);
    let resets_at = raw
        .get("resetsAt")
        .and_then(Value::as_i64)
        .filter(|at| *at > 0)
        .map(|seconds| seconds.saturating_mul(1000));
    let known = match minutes {
        Some(300) => Some(("five-hour", "5h")),
        Some(10_080) => Some(("weekly", "weekly")),
        _ => None,
    };
    let (id, label) = match (limit_id, known) {
        (None, Some((id, label))) => (id.to_owned(), label.to_owned()),
        (None, None) => (
            format!("codex-{slot}"),
            minutes.map_or_else(|| slot.to_owned(), |m| format!("{m} min")),
        ),
        (Some(limit), known) => {
            let words = limit_name.unwrap_or_else(|| limit.to_owned());
            match known {
                Some((id, label)) => (format!("{limit}-{id}"), format!("{words} ({label})")),
                None => (
                    format!("{limit}-{slot}"),
                    minutes.map_or_else(|| words.clone(), |m| format!("{words} ({m} min)")),
                ),
            }
        }
    };
    Some(LimitWindow {
        id,
        label,
        used_percent: used.clamp(0.0, 100.0),
        resets_at,
        model: None,
    })
}

impl ProviderShared {
    /// Takes an account notification of the app server, and tells the engine when it changed
    /// what [`Provider::limits`] says.
    fn take_account_note(&self, method: &str, params: &Value) {
        let changed =
            self.limits
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take(method, params, now_ms());
        if !changed {
            return;
        }
        let notify = self
            .limits_changed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(notify) = notify {
            notify();
        }
    }
    fn clear_server_if_same(&self, target: &Arc<SessionInner>) {
        let removed = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let matches = state
                .server
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(&current.inner, target));
            if matches {
                state.idle_since = None;
                state.server.take()
            } else {
                None
            }
        };
        if let Some(old) = removed {
            old.close();
        }
    }
}

struct ActiveOpGuard {
    shared: Arc<ProviderShared>,
    /// For a turn: the server it is counted as running on.
    turn_on: Option<Arc<ServerSession>>,
}

impl ActiveOpGuard {
    /// Counts an operation on `server`, and a running turn when `turn`. Called with the state
    /// lock held, so a decision to close the server sees every turn that may use it.
    fn new(
        shared: &Arc<ProviderShared>,
        state: &mut ProviderState,
        server: &Arc<ServerSession>,
        turn: bool,
    ) -> Self {
        state.active_ops += 1;
        state.idle_since = None;
        if turn {
            server.inner.running().count += 1;
        }
        Self {
            shared: Arc::clone(shared),
            turn_on: turn.then(|| Arc::clone(server)),
        }
    }
}

impl Drop for ActiveOpGuard {
    fn drop(&mut self) {
        {
            let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            state.active_ops = state.active_ops.saturating_sub(1);
            if state.active_ops == 0 && state.server.is_some() {
                state.idle_since = Some(Instant::now());
                self.shared.cv.notify_all();
            }
        }
        if let Some(server) = self.turn_on.take() {
            let mut running = server.inner.running();
            running.count = running.count.saturating_sub(1);
        }
    }
}

/// Provider running Codex threads through one shared, lazily started `codex app-server`.
pub struct CodexProvider {
    exe: PathBuf,
    env: Env,
    interrupt_timeout: Duration,
    start_lock: Mutex<()>,
    shared: Arc<ProviderShared>,
    reaper: Mutex<Option<JoinHandle<()>>>,
}

impl CodexProvider {
    pub fn new(exe: PathBuf, env: Env) -> Self {
        Self::with_timeouts(exe, env, DEFAULT_INTERRUPT_TIMEOUT, DEFAULT_IDLE_TIMEOUT)
    }

    /// Creates a provider with custom interrupt and idle timeouts (primarily for tests).
    pub fn with_timeouts(
        exe: PathBuf,
        env: Env,
        interrupt_timeout: Duration,
        idle_timeout: Duration,
    ) -> Self {
        Self {
            exe,
            env,
            interrupt_timeout,
            start_lock: Mutex::new(()),
            shared: Arc::new(ProviderShared {
                state: Mutex::new(ProviderState {
                    server: None,
                    active_ops: 0,
                    idle_since: None,
                    shutting_down: false,
                }),
                cv: Condvar::new(),
                idle_timeout,
                limits: Mutex::new(CodexLimits::default()),
                limits_changed: Mutex::new(None),
            }),
            reaper: Mutex::new(None),
        }
    }

    fn ensure_reaper_started(&self) {
        let mut slot = self.reaper.lock().unwrap_or_else(|e| e.into_inner());
        if slot.is_some() {
            return;
        }
        let shared = Arc::clone(&self.shared);
        if let Ok(handle) = thread::Builder::new()
            .name("relay-codex-idle".to_owned())
            .spawn(move || idle_reaper_loop(shared))
        {
            *slot = Some(handle);
        }
    }

    /// The running server, or a new one. `turn` counts the caller as a turn running on it.
    fn acquire_server(
        &self,
        stop: Option<&Stop>,
        turn: bool,
    ) -> Result<(Arc<ServerSession>, ActiveOpGuard), String> {
        // Fast path: reuse an already-running, healthy server.
        {
            let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.shutting_down {
                return Err("Codex provider is shut down.".to_owned());
            }
            if let Some(server) = state.server.as_ref().filter(|s| !s.inner.rpc.is_closed()) {
                let server = Arc::clone(server);
                let guard = ActiveOpGuard::new(&self.shared, &mut state, &server, turn);
                return Ok((server, guard));
            }
        }

        // Cold start path: serialize startup so concurrent callers share one app-server.
        let _start_guard = self.start_lock.lock().unwrap_or_else(|e| e.into_inner());
        let stale = {
            let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.shutting_down {
                return Err("Codex provider is shut down.".to_owned());
            }
            if let Some(server) = state.server.as_ref().filter(|s| !s.inner.rpc.is_closed()) {
                let server = Arc::clone(server);
                let guard = ActiveOpGuard::new(&self.shared, &mut state, &server, turn);
                return Ok((server, guard));
            }
            state.server.take()
        };
        if let Some(old) = stale {
            old.close();
        }

        let session = self.start_server(stop)?;
        self.ensure_reaper_started();

        let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.shutting_down {
            drop(state);
            session.close();
            return Err("Codex provider is shut down.".to_owned());
        }
        state.server = Some(Arc::clone(&session));
        let guard = ActiveOpGuard::new(&self.shared, &mut state, &session, turn);
        Ok((session, guard))
    }

    fn start_server(&self, stop: Option<&Stop>) -> Result<Arc<ServerSession>, String> {
        let cwd = std::env::temp_dir();
        let args = vec!["app-server".to_owned()];
        let rpc = RpcClient::spawn(&self.exe, &args, &cwd, self.env.clone(), Dialect::Bare)
            .map_err(|err| format!("Could not start Codex app-server: {err}"))?;

        // The experimental API is what offers `thread/backgroundTerminals/clean`, so a stopped
        // turn can end the commands it started.
        let init_params = json!({
            "clientInfo": {
                "name": "relay",
                "title": "Relay",
                "version": env!("CARGO_PKG_VERSION"),
            },
            "capabilities": { "experimentalApi": true },
        });
        match self.call(&rpc, "initialize", init_params, HANDSHAKE_TIMEOUT, stop) {
            Ok(_) => {}
            Err(Unanswered::Stopped) => {
                rpc.close();
                return Err("Codex app-server start was stopped.".to_owned());
            }
            Err(Unanswered::Rpc(err)) => {
                rpc.close();
                return Err(format!("Codex app-server handshake failed: {err}"));
            }
        }
        if let Err(err) = rpc.notify("initialized", Value::Null) {
            rpc.close();
            return Err(format!("Codex app-server initialized notify failed: {err}"));
        }

        let inner = Arc::new(SessionInner {
            rpc,
            loaded_threads: Mutex::new(HashSet::new()),
            turns: Arc::default(),
            running: Mutex::new(RunningTurns::default()),
            commands_read: Mutex::new(HashMap::new()),
            to_end: Mutex::default(),
            cannot_list: AtomicBool::new(false),
        });

        let dispatch_inner = Arc::clone(&inner);
        let dispatch_shared = Arc::clone(&self.shared);
        let handle = thread::Builder::new()
            .name("relay-codex-dispatch".to_owned())
            .spawn(move || dispatch_loop(dispatch_inner, dispatch_shared))
            .map_err(|err| {
                inner.rpc.close();
                format!("Could not start Codex protocol dispatcher: {err}")
            })?;

        Ok(Arc::new(ServerSession {
            inner,
            dispatcher: Mutex::new(Some(handle)),
        }))
    }

    fn reset_server(&self, server: &Arc<ServerSession>) {
        self.shared.clear_server_if_same(&server.inner);
        server.close();
    }

    /// The part of the interrupt limit kept for the clean after a stopped turn.
    fn clean_share(&self) -> Duration {
        self.interrupt_timeout / CLEAN_SHARE_DIVISOR
    }

    /// Asks the server to end the commands `thread_id` left running and waits for its answer
    /// until `deadline`, or until the provider shuts down (which closes the server).
    fn clean_terminals(
        &self,
        server: &Arc<ServerSession>,
        thread_id: &str,
        deadline: Instant,
    ) -> Cleaned {
        let left = deadline.saturating_duration_since(Instant::now());
        let answer = request_in_background(
            &server.inner,
            CLEAN_METHOD,
            json!({ "threadId": thread_id }),
            left,
        );
        loop {
            if self.shutting_down() {
                return Cleaned::ServerGone;
            }
            let Some(left) = deadline.checked_duration_since(Instant::now()) else {
                return Cleaned::Failed;
            };
            match answer.recv_timeout(left.min(LOOP_POLL)) {
                Ok(Ok(_)) => {
                    server.inner.commands_were(thread_id, 0);
                    return Cleaned::Done;
                }
                Ok(Err(RpcError::Closed(_) | RpcError::Io(_))) if server.inner.rpc.is_closed() => {
                    return Cleaned::ServerGone;
                }
                Ok(Err(_)) | Err(RecvTimeoutError::Disconnected) => return Cleaned::Failed,
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
    }

    /// After a clean of thread `thread_id`'s commands failed: closes `server` now (which ends its
    /// commands) only when no other work goes on on it: no turn beyond the caller's `own`, and no
    /// other thread it holds with commands left running as last listed (or never listed). Else
    /// the server, shared with other threads, is left as it is: never closed, never taken out of
    /// use. Whether it was closed.
    fn close_if_alone(&self, server: &Arc<ServerSession>, thread_id: &str, own: usize) -> bool {
        {
            // Under the state lock: a turn that starts on the server is counted before it runs.
            let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            if server.inner.others_busy(thread_id, own) {
                return false;
            }
            // A later turn starts a new server and resumes its thread.
            if state
                .server
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(&current.inner, &server.inner))
            {
                state.server = None;
                state.idle_since = None;
            }
        }
        server.close();
        true
    }

    /// Ends the commands a turn that was stopped left running in its thread, with the fallback
    /// when that cannot be done.
    fn clean_after_stop(
        &self,
        server: &Arc<ServerSession>,
        thread_id: &str,
        deadline: Instant,
        sink: &dyn Sink,
    ) {
        match self.clean_terminals(server, thread_id, deadline) {
            Cleaned::Done => {}
            Cleaned::ServerGone => self.reset_server(server),
            Cleaned::Failed => {
                if !self.close_if_alone(server, thread_id, 1) {
                    let key = "notice:stop-left-running".to_owned();
                    let notice = ItemKind::Notice {
                        level: NoticeLevel::Warning,
                        code: "stop-left-running".to_owned(),
                        text: STOP_LEFT_RUNNING_TEXT.to_owned(),
                    };
                    sink.event(ProviderEvent::Started {
                        key: key.clone(),
                        kind: notice.clone(),
                    });
                    sink.event(ProviderEvent::Updated {
                        key,
                        kind: notice,
                        status: ItemStatus::Completed,
                    });
                }
            }
        }
    }

    /// Sends `turn/interrupt` without blocking the turn loop on the write.
    fn send_interrupt(
        &self,
        server: &Arc<ServerSession>,
        state: &TurnState,
    ) -> mpsc::Receiver<Result<Value, RpcError>> {
        request_in_background(
            &server.inner,
            "turn/interrupt",
            json!({ "threadId": state.thread_id, "turnId": state.turn_id }),
            self.interrupt_timeout,
        )
    }

    /// Follows a started turn to its end. `interrupt_deadline` is set when Stop came before the
    /// turn's id did, with `interrupt` the `turn/interrupt` already sent.
    #[allow(clippy::too_many_arguments)]
    fn drive_turn(
        &self,
        server: &Arc<ServerSession>,
        rx: &TurnInbox,
        state: &mut TurnState,
        sink: &dyn Sink,
        stop: &Stop,
        mut interrupt_deadline: Option<Instant>,
        mut interrupt: Option<mpsc::Receiver<Result<Value, RpcError>>>,
    ) -> TurnEnding {
        // Whether the server answered `turn/interrupt` (even with an error: it is responsive).
        let mut interrupt_answered = false;
        loop {
            if stop.is_set() && interrupt_deadline.is_none() {
                interrupt_deadline = Some(Instant::now() + self.interrupt_timeout);
                // Cancel any waiting prompts immediately so the server can unwind the turn.
                state.cancel_all_prompts(&server.inner.rpc);
                if !state.turn_id.is_empty() {
                    interrupt = Some(self.send_interrupt(server, state));
                }
            }

            if let Some(answer) = &interrupt {
                match answer.try_recv() {
                    Ok(result) => {
                        interrupt_answered = matches!(result, Ok(_) | Err(RpcError::Server { .. }));
                        interrupt = None;
                    }
                    Err(TryRecvError::Disconnected) => interrupt = None,
                    Err(TryRecvError::Empty) => {}
                }
            }

            // The wait for the turn to end leaves the last part of the limit to the clean.
            let wait_until = interrupt_deadline
                .map(|deadline| deadline.checked_sub(self.clean_share()).unwrap_or(deadline));
            if let (Some(deadline), Some(until)) = (interrupt_deadline, wait_until)
                && Instant::now() >= until
            {
                if interrupt_answered {
                    // The server took the interrupt but never said the turn ended: still end the
                    // commands the turn started.
                    return TurnEnding {
                        end: TurnEnd::Interrupted,
                        clean_by: Some(deadline),
                    };
                }
                self.reset_server(server);
                return TurnEnding {
                    end: TurnEnd::Interrupted,
                    clean_by: None,
                };
            }

            // Poll owner replies without blocking the protocol reader or turn loop. An answer that
            // could not be written to the server ends the turn: nothing more can be written to
            // it, and the owner's card is no longer shown as answered.
            if let Some(failure) = state.poll_prompts(&server.inner.rpc, sink, stop.is_set()) {
                self.reset_server(server);
                return TurnEnding {
                    end: TurnEnd::Failed(failure),
                    clean_by: None,
                };
            }

            let wait = match wait_until {
                Some(until) => until
                    .saturating_duration_since(Instant::now())
                    .min(LOOP_POLL),
                None => LOOP_POLL,
            };

            let polled = rx.recv_timeout(wait);
            match polled {
                Ok(ServerMsg::Notification { method, params }) => {
                    if let Some(end) = state.handle_notification(&method, &params, sink) {
                        // A turn that ends after Stop, however it ends, has its commands ended.
                        return TurnEnding {
                            end,
                            clean_by: interrupt_deadline,
                        };
                    }
                }
                Ok(ServerMsg::Request { id, method, params }) => {
                    state.handle_request(
                        id,
                        &method,
                        &params,
                        &server.inner.rpc,
                        sink,
                        stop.is_set(),
                    );
                }
                Ok(ServerMsg::Closed) | Err(RecvTimeoutError::Disconnected) => {
                    let closed = matches!(polled, Ok(ServerMsg::Closed));
                    // A closed server has ended its commands. A queue that is gone is never a
                    // reason to end the server: other turns may run on it (one that did close is
                    // let go by its dispatcher).
                    if closed {
                        self.reset_server(server);
                    }
                    let end = if interrupt_deadline.is_some() {
                        TurnEnd::Interrupted
                    } else {
                        TurnEnd::Failed(Failure {
                            class: FailureClass::Transport,
                            text: TRANSPORT_ENDED_TEXT.to_owned(),
                            resets_at: None,
                        })
                    };
                    return TurnEnding {
                        end,
                        clean_by: None,
                    };
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
    }

    /// The server that holds thread `native_id`, when one runs and is still open.
    fn servers_holding(&self, native_id: &str) -> Vec<Arc<ServerSession>> {
        let state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.shutting_down {
            return Vec::new();
        }
        state
            .server
            .iter()
            .filter(|s| !s.inner.rpc.is_closed() && s.inner.is_thread_loaded(native_id))
            .map(Arc::clone)
            .collect()
    }

    /// Ends the commands thread `native_id` left running on the server that holds it. Where the
    /// clean cannot be done, the server is closed (which ends its commands) only when no other
    /// work goes on on it ([`Self::close_if_alone`]); otherwise the commands are not ended
    /// (`Err`).
    fn end_commands(&self, native_id: &str) -> Result<(), ()> {
        let held: Vec<(Arc<ServerSession>, ActiveOpGuard)> = {
            let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.shutting_down {
                return Ok(());
            }
            // Without a server, or on one that never held the thread, nothing of it runs.
            let servers: Vec<Arc<ServerSession>> = state
                .server
                .iter()
                .filter(|s| !s.inner.rpc.is_closed() && s.inner.is_thread_loaded(native_id))
                .map(Arc::clone)
                .collect();
            servers
                .into_iter()
                .map(|server| {
                    let guard = ActiveOpGuard::new(&self.shared, &mut state, &server, false);
                    (server, guard)
                })
                .collect()
        };
        let deadline = Instant::now() + self.interrupt_timeout.min(FORGET_CLEAN_TIMEOUT);
        let mut ended = Ok(());
        for (server, _op_guard) in held {
            match self.clean_terminals(&server, native_id, deadline) {
                Cleaned::Done => {}
                Cleaned::ServerGone => self.reset_server(&server),
                Cleaned::Failed => {
                    if !self.close_if_alone(&server, native_id, 0) {
                        ended = Err(());
                    }
                }
            }
        }
        ended
    }

    /// Ends the commands of the removed threads that still wait for it on the running server. Where
    /// a clean fails, the server is closed when no other work goes on on it, else the thread waits
    /// for the next call: when a turn ends, and when the engine reads a thread's commands.
    fn end_removed(&self) {
        let server = {
            let state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            state.server.clone()
        };
        let Some(server) = server else {
            return;
        };
        let waiting = server.inner.to_end().clone();
        let deadline = Instant::now() + self.interrupt_timeout.min(FORGET_CLEAN_TIMEOUT);
        for native_id in waiting {
            match self.clean_terminals(&server, &native_id, deadline) {
                Cleaned::Done => {
                    server.inner.to_end().remove(&native_id);
                }
                Cleaned::ServerGone => return self.reset_server(&server),
                Cleaned::Failed => {
                    if self.close_if_alone(&server, &native_id, 0) {
                        return;
                    }
                }
            }
        }
    }

    fn shutting_down(&self) -> bool {
        self.shared
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .shutting_down
    }

    /// Sends `method` and waits up to `timeout` for its answer; the wait also ends when `stop` is
    /// set or the provider shuts down.
    fn call(
        &self,
        rpc: &RpcClient,
        method: &str,
        params: Value,
        timeout: Duration,
        stop: Option<&Stop>,
    ) -> Result<Value, Unanswered> {
        let mut pending = rpc.start_request(method, params).map_err(|err| match err {
            RpcError::Stopped => Unanswered::Stopped,
            other => Unanswered::Rpc(other),
        })?;
        let deadline = Instant::now() + timeout;
        loop {
            if stop.is_some_and(Stop::is_set) || self.shutting_down() {
                return Err(Unanswered::Stopped);
            }
            let Some(left) = deadline.checked_duration_since(Instant::now()) else {
                return pending
                    .try_recv()
                    .unwrap_or_else(|| Err(RpcError::Timeout(method.to_owned())))
                    .map_err(Unanswered::Rpc);
            };
            if let Some(answer) = pending.wait_timeout(left.min(LOOP_POLL)) {
                return answer.map_err(Unanswered::Rpc);
            }
        }
    }

    /// Runs `read` with requests to the running app server (one is started when there is none),
    /// all of them within [`BROWSE_TIMEOUT`]. A server whose output ended is let go, as after a
    /// turn; one that is only slow is kept, since turns may be running on it.
    fn browse<T>(
        &self,
        unreadable: &str,
        read: impl FnOnce(&mut dyn FnMut(&str, Value) -> Asked) -> Option<T>,
    ) -> Result<T, String> {
        let (server, _guard) = self.acquire_server(None, false)?;
        let deadline = Instant::now() + BROWSE_TIMEOUT;
        let mut gone = false;
        let mut call = |method: &str, params: Value| {
            if gone {
                return Asked::Failed;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            match self.call(&server.inner.rpc, method, params, left, None) {
                Ok(result) => Asked::Answer(result),
                Err(Unanswered::Rpc(RpcError::Server { .. })) => Asked::Refused,
                Err(Unanswered::Rpc(RpcError::Closed(_) | RpcError::Io(_))) => {
                    gone = true;
                    Asked::Failed
                }
                Err(_) => Asked::Failed,
            }
        };
        let read = read(&mut call);
        if gone {
            self.reset_server(&server);
        }
        read.ok_or_else(|| unreadable.to_owned())
    }

    /// One read for the model list, on the server turns may be running on: one that is gone is not
    /// used again, one that is only slow is kept.
    fn read(
        &self,
        server: &Arc<ServerSession>,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Option<Value> {
        match server.inner.rpc.request(method, params, timeout) {
            Ok(answer) => Some(answer),
            Err(RpcError::Server { .. } | RpcError::Timeout(_)) => None,
            Err(_) => {
                self.reset_server(server);
                None
            }
        }
    }

    fn fail_rpc(&self, server: &Arc<ServerSession>, err: RpcError, fallback: &str) -> TurnEnd {
        match err {
            RpcError::Server { message, data, .. } => {
                let text = if message.trim().is_empty() {
                    fallback.to_owned()
                } else {
                    message
                };
                TurnEnd::Failed(classify_error_message(&text, data.as_ref()))
            }
            // A write the turn's Stop cut short leaves a message that may still be written: the
            // server is not used again.
            RpcError::Closed(_) | RpcError::Io(_) | RpcError::Timeout(_) | RpcError::Stopped => {
                self.reset_server(server);
                TurnEnd::Failed(Failure {
                    class: FailureClass::Transport,
                    text: TRANSPORT_ENDED_TEXT.to_owned(),
                    resets_at: None,
                })
            }
        }
    }
}

impl Drop for CodexProvider {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl Provider for CodexProvider {
    /// What the app server last said about the rate limits of the account Codex is signed in
    /// with (`account/rateLimits/updated`, which it sends while turns run): nothing before the
    /// first turn.
    fn limits(&self) -> Option<Limits> {
        Some(
            self.shared
                .limits
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .entry(),
        )
    }

    fn on_limits_changed(&self, notify: LimitsChanged) {
        *self
            .shared
            .limits_changed
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(notify);
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            agent: Agent::Codex,
            access: vec![
                AccessOffer {
                    mode: AccessMode::Read,
                    by: Enforcer::Sandbox,
                },
                AccessOffer {
                    mode: AccessMode::Ask,
                    by: Enforcer::Prompts,
                },
                AccessOffer {
                    mode: AccessMode::Edit,
                    by: Enforcer::Sandbox,
                },
                AccessOffer {
                    mode: AccessMode::Auto,
                    by: Enforcer::Classifier,
                },
                AccessOffer {
                    mode: AccessMode::Full,
                    by: Enforcer::None,
                },
            ],
            images: true,
            // `turn/start` takes an image as a `localImage` input item (a path the app server
            // reads); its schema names no size limit, so this is the engine's own.
            image_max_bytes: CODEX_IMAGE_MAX_BYTES,
            questions: true,
            interrupt: true,
            steer: false,
            resume: true,
            import: true,
            accounts: false,
        }
    }

    fn external_sessions(
        &self,
        folder: &Path,
        limit: usize,
    ) -> Result<Vec<ExternalSession>, String> {
        let listed = self.browse(LIST_FAILED_TEXT, |call| {
            codex_app::list_threads(call, Some(folder), limit)
        })?;
        let mut sessions = external::of_folder(listed, folder, now_ms());
        external::newest_first(&mut sessions, limit);
        Ok(sessions)
    }

    fn external_session(
        &self,
        folder: &Path,
        native_id: &str,
        account_id: Option<&str>,
    ) -> Result<Option<ExternalSession>, String> {
        if account_id.is_some() || !is_session_id(native_id) {
            return Ok(None);
        }
        let found = self.browse(LIST_FAILED_TEXT, |call| {
            codex_app::find_thread(call, native_id, folder)
        })?;
        let Some((listed, created_at)) = found else {
            return Ok(None);
        };
        Ok(external::of_folder(vec![listed], folder, now_ms())
            .pop()
            .map(|session| ExternalSession {
                created_at,
                ..session
            }))
    }

    fn external_messages(
        &self,
        folder: &Path,
        native_id: &str,
        account_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<ExternalMessage>, String> {
        if account_id.is_some() || !is_session_id(native_id) {
            return Err(NOT_IN_FOLDER_TEXT.to_owned());
        }
        let said = self.browse(READ_FAILED_TEXT, |call| {
            // Read only when the server's own record puts it in this folder.
            match codex_app::find_thread(call, native_id, folder)? {
                Some(_) => {
                    codex_app::read_messages(call, native_id, limit, external::IMPORT_MESSAGE_CHARS)
                        .map(Some)
                }
                None => Some(None),
            }
        })?;
        let said = said.ok_or_else(|| NOT_IN_FOLDER_TEXT.to_owned())?;
        Ok(said
            .into_iter()
            .map(|said| ExternalMessage {
                from_owner: said.owner,
                text: said.text,
                at: said.at,
            })
            .collect())
    }

    fn models(&self, _account_id: Option<&str>) -> Vec<Model> {
        let Ok((server, _guard)) = self.acquire_server(None, false) else {
            return Vec::new();
        };

        let mut models = Vec::new();
        let mut cursor: Option<String> = None;

        for _ in 0..MODEL_PAGES {
            let params = match &cursor {
                Some(c) => json!({ "cursor": c }),
                None => json!({}),
            };
            let Some(result) = self.read(&server, "model/list", params, MODELS_TIMEOUT) else {
                return Vec::new();
            };
            for entry in result["data"].as_array().into_iter().flatten() {
                if let Some(model) = map_model(entry) {
                    models.push(model);
                }
            }
            cursor = result["nextCursor"]
                .as_str()
                .filter(|c| !c.is_empty())
                .map(str::to_owned);
            if cursor.is_none() {
                break;
            }
        }

        // The list's default is what someone with no configuration gets; the owner's own names the
        // model Codex really starts on. Nothing else is taken from the answer. Without one (a Codex
        // that does not know the call, or is slow) the list's own default stands.
        let config = self.read(&server, "config/read", json!({}), CONFIG_TIMEOUT);
        if let Some(named) = config.as_ref().and_then(|c| c["config"]["model"].as_str()) {
            for model in &mut models {
                model.is_default = model.id == named;
            }
        }
        models
    }

    fn run_turn(&self, request: &TurnRequest, sink: &dyn Sink, stop: &Stop) -> TurnEnd {
        if stop.is_set() {
            return TurnEnd::Interrupted;
        }
        // Dropped last, once the turn no longer counts as running on its server.
        let _removed = EndRemoved(self);
        // Every write this turn makes to the app server stops waiting at Stop.
        let _writes = stop_cuts_writes(stop);

        let Some(access) = access_overrides(request.options.access) else {
            return TurnEnd::Failed(Failure {
                class: FailureClass::Validation,
                text: "Codex does not support refuse access mode.".to_owned(),
                resets_at: None,
            });
        };

        let (server, _op_guard) = match self.acquire_server(Some(stop), true) {
            Ok(pair) => pair,
            Err(_) if stop.is_set() => return TurnEnd::Interrupted,
            Err(text) => {
                return TurnEnd::Failed(Failure {
                    class: FailureClass::Transport,
                    text,
                    resets_at: None,
                });
            }
        };

        if stop.is_set() {
            return TurnEnd::Interrupted;
        }

        let folder = request.folder.to_string_lossy().into_owned();
        let native_id = match request
            .thread
            .native_id
            .as_deref()
            .filter(|s| !s.is_empty())
        {
            Some(existing) if server.inner.is_thread_loaded(existing) => existing.to_owned(),
            Some(existing) => {
                let params = with_agents(
                    json!({
                        "threadId": existing,
                        "cwd": folder,
                        "excludeTurns": true,
                    }),
                    request,
                );
                match self.call(
                    &server.inner.rpc,
                    "thread/resume",
                    params,
                    THREAD_TIMEOUT,
                    Some(stop),
                ) {
                    Ok(res) => {
                        let id = res
                            .pointer("/thread/id")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .unwrap_or(existing)
                            .to_owned();
                        server.inner.mark_thread_loaded(&id);
                        id
                    }
                    Err(Unanswered::Stopped) => return TurnEnd::Interrupted,
                    Err(Unanswered::Rpc(err)) => {
                        return self.fail_rpc(&server, err, "Codex could not resume this thread.");
                    }
                }
            }
            None => {
                let params = with_agents(json!({ "cwd": folder }), request);
                match self.call(
                    &server.inner.rpc,
                    "thread/start",
                    params,
                    THREAD_TIMEOUT,
                    Some(stop),
                ) {
                    Ok(res) => {
                        let Some(id) = res
                            .pointer("/thread/id")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                        else {
                            return TurnEnd::Failed(Failure {
                                class: FailureClass::Provider,
                                text: "Codex did not return a thread id.".to_owned(),
                                resets_at: None,
                            });
                        };
                        server.inner.mark_thread_loaded(id);
                        sink.event(ProviderEvent::NativeId(id.to_owned()));
                        id.to_owned()
                    }
                    Err(Unanswered::Stopped) => return TurnEnd::Interrupted,
                    Err(Unanswered::Rpc(err)) => {
                        return self.fail_rpc(&server, err, "Codex could not start a new thread.");
                    }
                }
            }
        };

        if stop.is_set() {
            return TurnEnd::Interrupted;
        }

        // Register before `turn/start` so early notifications are buffered and never lost. The
        // worker of the thread's previous turn may still be ending it (the engine can end a turn
        // before its worker returns): this one waits for it, its clean included, and never takes
        // its place.
        let wait = self.interrupt_timeout * PREVIOUS_TURN_WAIT_FACTOR;
        let (rx, turn_reg) = match server
            .register_turn(&native_id, wait, || stop.is_set() || self.shutting_down())
        {
            Ok(registered) => registered,
            Err(Unregistered::Stopped) => return TurnEnd::Interrupted,
            Err(Unregistered::Busy) => {
                return TurnEnd::Failed(Failure {
                    class: FailureClass::Provider,
                    text: PREVIOUS_TURN_BUSY_TEXT.to_owned(),
                    resets_at: None,
                });
            }
        };

        let mut turn_params = Map::new();
        turn_params.insert("threadId".to_owned(), json!(native_id));
        turn_params.insert("input".to_owned(), build_turn_input(request));
        if !request.message_id.is_empty() {
            turn_params.insert("clientUserMessageId".to_owned(), json!(request.message_id));
        }
        turn_params.insert("cwd".to_owned(), json!(folder));
        turn_params.insert("sandboxPolicy".to_owned(), access.sandbox_policy);
        turn_params.insert("approvalPolicy".to_owned(), json!(access.approval_policy));
        turn_params.insert(
            "approvalsReviewer".to_owned(),
            json!(access.approvals_reviewer),
        );
        if let Some(model) = request.options.model.as_deref().filter(|m| !m.is_empty()) {
            turn_params.insert("model".to_owned(), json!(model));
        }
        if let Some(effort) = request.options.effort.as_deref().filter(|e| !e.is_empty()) {
            turn_params.insert("effort".to_owned(), json!(effort));
        }

        // A turn stopped while `turn/start` is unanswered still waits for its id (within the
        // interrupt deadline) so the server can be told to interrupt it; a server that does not
        // answer by then is ended.
        let mut interrupt_deadline: Option<Instant> = None;
        let mut turn_start = match server
            .inner
            .rpc
            .start_request("turn/start", Value::Object(turn_params))
        {
            Ok(pending) => pending,
            // Stopped while waiting for room to write: a server that does not read is let go.
            Err(RpcError::Stopped) => {
                self.reset_server(&server);
                return TurnEnd::Interrupted;
            }
            Err(err) => return self.fail_rpc(&server, err, "Codex could not start the turn."),
        };
        let answer_deadline = Instant::now() + TURN_START_TIMEOUT;
        let turn_id = loop {
            if interrupt_deadline.is_none() && (stop.is_set() || self.shutting_down()) {
                interrupt_deadline = Some(Instant::now() + self.interrupt_timeout);
            }
            match turn_start.wait_timeout(LOOP_POLL) {
                Some(Ok(res)) => {
                    break res
                        .pointer("/turn/id")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                }
                Some(Err(_)) if interrupt_deadline.is_some() => {
                    self.reset_server(&server);
                    return TurnEnd::Interrupted;
                }
                Some(Err(err)) => {
                    return self.fail_rpc(&server, err, "Codex could not start the turn.");
                }
                None => {}
            }
            let now = Instant::now();
            if interrupt_deadline.is_some_and(|deadline| now >= deadline) {
                self.reset_server(&server);
                return TurnEnd::Interrupted;
            }
            if now >= answer_deadline {
                return self.fail_rpc(
                    &server,
                    RpcError::Timeout("turn/start".to_owned()),
                    "Codex could not start the turn.",
                );
            }
        };
        drop(turn_start);

        let mut state = TurnState::new(native_id, turn_id);
        let mut interrupt = None;
        if interrupt_deadline.is_some() && !state.turn_id.is_empty() {
            interrupt = Some(self.send_interrupt(&server, &state));
        }

        let ending = self.drive_turn(
            &server,
            &rx,
            &mut state,
            sink,
            stop,
            interrupt_deadline,
            interrupt,
        );
        // The turn has returned: what the server still sends for its thread (the commands the
        // clean ends complete as failed) is dropped quietly, and its requests are cancelled. The
        // thread stays this turn's until its clean is done, so a next turn of it never has its
        // commands ended by this clean.
        drop(rx);
        turn_reg.close();
        if let Some(deadline) = ending.clean_by {
            self.clean_after_stop(&server, &state.thread_id, deadline, sink);
        }
        drop(turn_reg);
        ending.end
    }

    /// Ends the commands a removed thread left running, so nothing it started outlives it. When
    /// they cannot be ended now because other work goes on on the server, they are tried again
    /// when a turn ends there and whenever a thread's commands are read
    /// ([`CodexProvider::end_removed`]).
    fn forget_thread(&self, native_id: &str) {
        for server in self.servers_holding(native_id) {
            server.inner.to_end().insert(native_id.to_owned());
        }
        self.end_removed();
    }

    /// The commands thread `native_id` left running on the server that holds it. Asking is not
    /// counted as use of a server: the idle limit still closes it, which ends its commands, as
    /// before. `None` when the server could not list them completely (it refuses the request, or
    /// does not answer every page within [`LIST_TIMEOUT`]); none from a server that does not know
    /// the method; without a server that holds the thread, nothing of it runs. Removed threads
    /// whose commands could not be ended are tried again here.
    fn background_commands(&self, native_id: &str) -> Option<Vec<BackgroundCommand>> {
        let servers = self.servers_holding(native_id);
        let deadline = Instant::now() + LIST_TIMEOUT;
        let listed = servers
            .iter()
            .map(|server| list_terminals(server, native_id, deadline))
            .collect::<Option<Vec<_>>>();
        self.end_removed();
        listed.map(|lists| lists.into_iter().flatten().collect())
    }

    /// Codex keeps the commands a turn started running on its server between turns.
    fn reports_background_commands(&self) -> bool {
        true
    }

    /// Ends the commands thread `native_id` left running, as the removal of the thread does. When
    /// the clean fails and other sessions still work on the server, the commands are left and
    /// [`COMMANDS_NOT_ENDED_TEXT`] says so.
    fn stop_commands(&self, native_id: &str) -> Result<(), String> {
        self.end_commands(native_id)
            .map_err(|()| COMMANDS_NOT_ENDED_TEXT.to_owned())
    }

    fn shutdown(&self) {
        let servers: Vec<Arc<ServerSession>> = {
            let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            state.shutting_down = true;
            state.idle_since = None;
            self.shared.cv.notify_all();
            state.server.take().into_iter().collect()
        };
        for server in servers {
            server.close();
        }
        let current = thread::current().id();
        if let Some(handle) = self.reaper.lock().unwrap_or_else(|e| e.into_inner()).take()
            && handle.thread().id() != current
        {
            let _ = handle.join();
        }
    }
}

fn idle_reaper_loop(shared: Arc<ProviderShared>) {
    let mut state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        if state.shutting_down {
            return;
        }
        if state.server.is_none() || state.active_ops > 0 {
            state = shared.cv.wait(state).unwrap_or_else(|e| e.into_inner());
            continue;
        }
        let idle_since = state.idle_since.unwrap_or_else(Instant::now);
        let deadline = idle_since + shared.idle_timeout;
        let now = Instant::now();
        if now >= deadline {
            let expired = state.server.take();
            state.idle_since = None;
            drop(state);
            if let Some(server) = expired {
                server.close();
            }
            state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
            continue;
        }
        let (next_state, _) = shared
            .cv
            .wait_timeout(state, deadline - now)
            .unwrap_or_else(|e| e.into_inner());
        state = next_state;
    }
}

fn dispatch_loop(inner: Arc<SessionInner>, shared: Arc<ProviderShared>) {
    loop {
        let (incoming, size) = inner.rpc.next_sized(DISPATCH_POLL);
        match incoming {
            Incoming::Timeout => continue,
            Incoming::Closed(_) => {
                for queue in inner.turns.drain() {
                    // A turn whose queue is full learns it from the queue ending instead.
                    let _ = queue.tx.try_send((ServerMsg::Closed, 0));
                }
                shared.clear_server_if_same(&inner);
                return;
            }
            Incoming::Notification { method, params } => {
                // The account's rate limits and sign-in come with no thread id: they are the
                // provider's, not a turn's.
                if method.starts_with("account/") {
                    shared.take_account_note(&method, &params);
                    continue;
                }
                if method == "thread/closed"
                    && let Some(tid) = params.get("threadId").and_then(Value::as_str)
                {
                    inner.unmark_thread_loaded(tid);
                }
                if let Some(tid) = params.get("threadId").and_then(Value::as_str) {
                    if let Some(queue) = inner.turns.queue(tid) {
                        deliver(
                            &inner,
                            &queue,
                            ServerMsg::Notification { method, params },
                            size,
                        );
                    }
                }
            }
            Incoming::Request { id, method, params } => match method.as_str() {
                "account/chatgptAuthTokens/refresh" | "attestation/generate" => {
                    let _ = inner.rpc.respond_error(id, -32601, SIGN_IN_REFUSED_MSG);
                }
                // Part of the experimental API: the server reads the time from the client.
                "currentTime/read" => {
                    let _ = inner
                        .rpc
                        .respond(id, json!({ "currentTimeAt": unix_seconds() }));
                }
                "mcpServer/elicitation/request" => {
                    let _ = inner.rpc.respond(
                        id,
                        json!({ "action": "decline", "content": null, "_meta": null }),
                    );
                }
                "item/commandExecution/requestApproval"
                | "item/fileChange/requestApproval"
                | "item/permissions/requestApproval"
                | "item/tool/requestUserInput" => {
                    let routed = params
                        .get("threadId")
                        .and_then(Value::as_str)
                        .and_then(|tid| inner.turns.queue(tid));
                    if let Some(queue) = routed {
                        let request = ServerMsg::Request {
                            id: id.clone(),
                            method: method.clone(),
                            params,
                        };
                        if !deliver(&inner, &queue, request, size) {
                            respond_cancelled(&inner.rpc, id, &method);
                        }
                    } else {
                        respond_cancelled(&inner.rpc, id, &method);
                    }
                }
                _ => {
                    let _ = inner.rpc.respond_error(
                        id,
                        -32601,
                        &format!("{method} is not supported by this client."),
                    );
                }
            },
        }
    }
}

/// Hands `msg` (which came as a line of `size` bytes) to a turn. While the turn's queue is full,
/// by count or by bytes, this waits, which holds the server back through its pipe; it gives up
/// when the turn has ended or the client is closed. Whether the turn got it.
fn deliver(inner: &SessionInner, queue: &TurnQueue, mut msg: ServerMsg, size: usize) -> bool {
    if !queue
        .held
        .reserve(size, TURN_QUEUE_BYTES, || inner.rpc.is_closed())
    {
        return false;
    }
    loop {
        match queue.tx.try_send((msg, size)) {
            Ok(()) => return true,
            Err(TrySendError::Disconnected(_)) => {
                queue.held.release(size);
                return false;
            }
            Err(TrySendError::Full((back, _))) => {
                if inner.rpc.is_closed() {
                    queue.held.release(size);
                    return false;
                }
                msg = back;
                thread::sleep(Duration::from_millis(1));
            }
        }
    }
}

fn respond_cancelled(rpc: &RpcClient, id: Value, method: &str) {
    let payload = match method {
        "item/permissions/requestApproval" => json!({ "permissions": {}, "scope": "turn" }),
        "item/tool/requestUserInput" => json!({ "answers": {} }),
        _ => json!({ "decision": "cancel" }),
    };
    let _ = rpc.respond(id, payload);
}

/// How a turn ended, and until when the commands it started may be cleaned (set when it ended
/// because Stop was set).
struct TurnEnding {
    end: TurnEnd,
    clean_by: Option<Instant>,
}

/// Ends the commands of removed threads ([`CodexProvider::end_removed`]) when dropped.
struct EndRemoved<'a>(&'a CodexProvider);

impl Drop for EndRemoved<'_> {
    fn drop(&mut self) {
        self.0.end_removed();
    }
}

/// Whether `err` says that the server has no method `method`: JSON-RPC's own code, or Codex's
/// answer to a request it cannot read (code -32600, "Invalid request: unknown variant `<method>`,
/// expected one of ...").
fn unknown_method(err: &RpcError, method: &str) -> bool {
    matches!(err, RpcError::Server { code, message, .. }
        if *code == -32601 || message.contains(&format!("unknown variant `{method}`")))
}

/// The commands thread `thread_id` left running on `server`, all pages of them, asked until
/// `deadline`; kept on the server as last listed. `None` when the server refuses the request,
/// closes or does not answer in time, on any page: only a complete listing counts. A server that
/// does not know the method is not asked again: it lists none.
fn list_terminals(
    server: &Arc<ServerSession>,
    thread_id: &str,
    deadline: Instant,
) -> Option<Vec<BackgroundCommand>> {
    if server.inner.cannot_list.load(Ordering::Relaxed) {
        return Some(Vec::new());
    }
    let mut out = Vec::new();
    let mut cursor = Value::Null;
    let mut complete = false;
    for _ in 0..LIST_PAGES {
        let mut params = json!({ "threadId": thread_id });
        if !cursor.is_null() {
            params["cursor"] = cursor;
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return None;
        }
        let answer = request_in_background(&server.inner, LIST_METHOD, params, left);
        let result = match answer.recv_timeout(left) {
            Ok(Ok(result)) => result,
            Ok(Err(err)) if unknown_method(&err, LIST_METHOD) => {
                server.inner.cannot_list.store(true, Ordering::Relaxed);
                return Some(Vec::new());
            }
            _ => return None,
        };
        out.extend(
            result["data"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|terminal| BackgroundCommand {
                    command: terminal["command"]
                        .as_str()
                        .map(one_line)
                        .unwrap_or_default(),
                    cwd: terminal["cwd"].as_str().unwrap_or_default().to_owned(),
                }),
        );
        cursor = result["nextCursor"].clone();
        if cursor.is_null() {
            complete = true;
            break;
        }
    }
    // A server that never says there are no more pages gave an incomplete list.
    if !complete {
        return None;
    }
    server.inner.commands_were(thread_id, out.len());
    Some(out)
}

/// Sends `method` from a thread of its own, so a write to a server that stopped reading never
/// blocks the caller; the answer (or why there is none) arrives on the returned channel. A thread
/// that could not be started gives a channel that is already disconnected.
fn request_in_background(
    inner: &Arc<SessionInner>,
    method: &'static str,
    params: Value,
    timeout: Duration,
) -> mpsc::Receiver<Result<Value, RpcError>> {
    let (tx, rx) = mpsc::channel();
    let inner = Arc::clone(inner);
    let _ = thread::Builder::new()
        .name("relay-codex-request".to_owned())
        .spawn(move || {
            let _ = tx.send(inner.rpc.request(method, params, timeout));
        });
    rx
}

/// The current time for `currentTime/read`, in whole Unix seconds.
fn unix_seconds() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

struct AccessOverrides {
    sandbox_policy: Value,
    approval_policy: &'static str,
    approvals_reviewer: &'static str,
}

fn access_overrides(access: AccessMode) -> Option<AccessOverrides> {
    let workspace_write = || {
        json!({
            "type": "workspaceWrite",
            "writableRoots": [],
            "networkAccess": false,
            "excludeTmpdirEnvVar": false,
            "excludeSlashTmp": false,
        })
    };
    Some(match access {
        AccessMode::Read => AccessOverrides {
            sandbox_policy: json!({ "type": "readOnly", "networkAccess": false }),
            approval_policy: "never",
            approvals_reviewer: "user",
        },
        AccessMode::Ask => AccessOverrides {
            sandbox_policy: workspace_write(),
            approval_policy: "untrusted",
            approvals_reviewer: "user",
        },
        AccessMode::Edit => AccessOverrides {
            sandbox_policy: workspace_write(),
            approval_policy: "on-request",
            approvals_reviewer: "user",
        },
        AccessMode::Auto => AccessOverrides {
            sandbox_policy: workspace_write(),
            approval_policy: "on-request",
            approvals_reviewer: "auto_review",
        },
        AccessMode::Full => AccessOverrides {
            sandbox_policy: json!({ "type": "dangerFullAccess" }),
            approval_policy: "never",
            approvals_reviewer: "user",
        },
        AccessMode::Refuse => return None,
    })
}

/// `params` of `thread/start` or `thread/resume`, with the tool server that lets the thread's agent
/// give work to others. Codex keeps the server as long as it holds the thread, and gives none to a
/// thread it holds already: one that ran while the owner had this turned off gets it when Relay
/// opens again.
fn with_agents(mut params: Value, request: &TurnRequest) -> Value {
    if let Some(agents) = &request.agents {
        let server = json!({
            "command": agents.command.to_string_lossy(),
            "args": agents.args(),
            "env": agents.env().into_iter().collect::<HashMap<_, _>>(),
            "tool_timeout_sec": AgentsServer::CALL_LIMIT.as_secs(),
            // Codex asks before a tool that is not said to be fine, or refuses it unasked.
            "default_tools_approval_mode": "approve",
        });
        params["config"] = json!({ "mcp_servers": { crate::calls::SERVER: server } });
    }
    params
}

fn build_turn_input(request: &TurnRequest) -> Value {
    let mut input = Vec::with_capacity(1 + request.files.len());
    if !request.text.is_empty() || request.files.is_empty() {
        input.push(json!({
            "type": "text",
            "text": request.text,
            "text_elements": [],
        }));
    }
    for file in &request.files {
        input.push(json!({
            "type": "localImage",
            "path": file.path.to_string_lossy(),
        }));
    }
    Value::Array(input)
}

/// One question of a `requestUserInput` request.
struct UserQuestion {
    id: String,
    prompt: String,
    choices: Vec<String>,
}

enum PendingPrompt {
    /// A command or file change approval; `options` are the choices offered for it. A file
    /// change approval names its item (`file_item`): it allows that item's changes as shown, and
    /// is withdrawn and declined when they change while it waits.
    DecisionApproval {
        rpc_id: Value,
        options: Vec<ApprovalOption>,
        file_item: Option<String>,
        rx: ReplyReceiver<ApprovalAnswer>,
    },
    PermissionsApproval {
        rpc_id: Value,
        requested_permissions: Value,
        rx: ReplyReceiver<ApprovalAnswer>,
    },
    /// Asks the request's questions one after another; the reply carries every answer.
    UserInput {
        rpc_id: Value,
        questions: Vec<UserQuestion>,
        current: usize,
        answers: Map<String, Value>,
        rx: ReplyReceiver<String>,
    },
}

impl PendingPrompt {
    fn rpc_id(&self) -> &Value {
        match self {
            PendingPrompt::DecisionApproval { rpc_id, .. }
            | PendingPrompt::PermissionsApproval { rpc_id, .. }
            | PendingPrompt::UserInput { rpc_id, .. } => rpc_id,
        }
    }

    /// Tells the engine the CLI no longer waits for this prompt's answer.
    fn withdraw(&self, sink: &dyn Sink) {
        match self {
            PendingPrompt::DecisionApproval { rpc_id, .. }
            | PendingPrompt::PermissionsApproval { rpc_id, .. } => {
                sink.event(ProviderEvent::ApprovalWithdrawn {
                    key: approval_key(rpc_id),
                });
            }
            PendingPrompt::UserInput {
                rpc_id, current, ..
            } => {
                sink.event(ProviderEvent::QuestionWithdrawn {
                    key: question_key(rpc_id, *current),
                });
            }
        }
    }

    fn send_cancel(self, rpc: &RpcClient) {
        match self {
            PendingPrompt::DecisionApproval { rpc_id, .. } => {
                let _ = rpc.respond(rpc_id, json!({ "decision": "cancel" }));
            }
            PendingPrompt::PermissionsApproval { rpc_id, .. } => {
                let _ = rpc.respond(rpc_id, json!({ "permissions": {}, "scope": "turn" }));
            }
            PendingPrompt::UserInput { rpc_id, .. } => {
                let _ = rpc.respond(rpc_id, json!({ "answers": {} }));
            }
        }
    }
}

/// A provider's own copy of streamed text, kept only up to what the engine keeps of the item.
#[derive(Default)]
struct Kept {
    text: String,
    cut: bool,
}

impl Kept {
    fn push(&mut self, chunk: &str, max: usize) {
        push_kept(&mut self.text, &mut self.cut, chunk, max);
    }

    fn into_parts(self) -> (String, bool) {
        (self.text, self.cut)
    }
}

struct TurnState {
    thread_id: String,
    turn_id: String,
    started_keys: HashSet<String>,
    commands: HashMap<String, String>,
    /// The `changes` of each file change item that has started and not completed, as the server
    /// last sent them: what an approval for that item allows.
    file_changes: HashMap<String, Value>,
    /// File change items whose changes changed (or that ended) while an approval for them
    /// waited: those approvals are withdrawn before any answer is passed on.
    changed_file_items: Vec<String>,
    // What was streamed of an item, kept only to finish it when its completion carries no text.
    streamed_text: HashMap<String, Kept>,
    streamed_reasoning: HashMap<String, Kept>,
    streamed_output: HashMap<String, Kept>,
    pending_prompts: Vec<PendingPrompt>,
    last_error: Option<Value>,
}

impl TurnState {
    fn new(thread_id: String, turn_id: String) -> Self {
        Self {
            thread_id,
            turn_id,
            started_keys: HashSet::new(),
            commands: HashMap::new(),
            file_changes: HashMap::new(),
            changed_file_items: Vec::new(),
            streamed_text: HashMap::new(),
            streamed_reasoning: HashMap::new(),
            streamed_output: HashMap::new(),
            pending_prompts: Vec::new(),
            last_error: None,
        }
    }

    fn matches_thread(&self, params: &Value) -> bool {
        params.get("threadId").and_then(Value::as_str) == Some(self.thread_id.as_str())
    }

    fn matches_turn(&self, params: &Value) -> bool {
        if !self.matches_thread(params) {
            return false;
        }
        if self.turn_id.is_empty() {
            return true;
        }
        params.get("turnId").and_then(Value::as_str) == Some(self.turn_id.as_str())
    }

    fn cancel_all_prompts(&mut self, rpc: &RpcClient) {
        for prompt in self.pending_prompts.drain(..) {
            prompt.send_cancel(rpc);
        }
    }

    /// Passes the owner's answers on to the server. An approval answer the server could not be
    /// sent is withdrawn (its card no longer says what was decided) and fails the turn: the
    /// answer is the failure to end it with.
    fn poll_prompts(&mut self, rpc: &RpcClient, sink: &dyn Sink, stopped: bool) -> Option<Failure> {
        if stopped {
            self.cancel_all_prompts(rpc);
            return None;
        }
        self.withdraw_changed_file_approvals(rpc, sink);

        let prompts = std::mem::take(&mut self.pending_prompts);
        let mut still_pending = Vec::with_capacity(prompts.len());
        let mut failed = None;

        for prompt in prompts {
            match prompt {
                PendingPrompt::DecisionApproval {
                    rpc_id,
                    options,
                    file_item,
                    rx,
                } => match rx.recv_timeout(Duration::ZERO) {
                    Ok(answer) => {
                        let decision = options
                            .iter()
                            .find(|opt| opt.choice == answer.choice)
                            .map_or_else(|| approval_decision(answer.choice), |opt| &opt.id);
                        let key = approval_key(&rpc_id);
                        if rpc
                            .respond(rpc_id, json!({ "decision": decision }))
                            .is_err()
                        {
                            sink.event(ProviderEvent::ApprovalNotDelivered { key });
                            failed = Some(answer_not_delivered());
                        }
                    }
                    Err(RecvTimeoutError::Disconnected) => {
                        let _ = rpc.respond(rpc_id, json!({ "decision": "cancel" }));
                    }
                    Err(RecvTimeoutError::Timeout) => {
                        still_pending.push(PendingPrompt::DecisionApproval {
                            rpc_id,
                            options,
                            file_item,
                            rx,
                        });
                    }
                },
                PendingPrompt::PermissionsApproval {
                    rpc_id,
                    requested_permissions,
                    rx,
                } => match rx.recv_timeout(Duration::ZERO) {
                    Ok(answer) => {
                        let response = permissions_response(answer.choice, &requested_permissions);
                        let key = approval_key(&rpc_id);
                        if rpc.respond(rpc_id, response).is_err() {
                            sink.event(ProviderEvent::ApprovalNotDelivered { key });
                            failed = Some(answer_not_delivered());
                        }
                    }
                    Err(RecvTimeoutError::Disconnected) => {
                        let _ = rpc.respond(rpc_id, json!({ "permissions": {}, "scope": "turn" }));
                    }
                    Err(RecvTimeoutError::Timeout) => {
                        still_pending.push(PendingPrompt::PermissionsApproval {
                            rpc_id,
                            requested_permissions,
                            rx,
                        });
                    }
                },
                PendingPrompt::UserInput {
                    rpc_id,
                    questions,
                    current,
                    mut answers,
                    rx,
                } => match rx.recv_timeout(Duration::ZERO) {
                    Ok(answer) => {
                        answers.insert(
                            questions[current].id.clone(),
                            json!({ "answers": [answer] }),
                        );
                        let next = current + 1;
                        if next < questions.len() {
                            let rx = ask_user_question(&rpc_id, &questions, next, sink);
                            still_pending.push(PendingPrompt::UserInput {
                                rpc_id,
                                questions,
                                current: next,
                                answers,
                                rx,
                            });
                        } else {
                            let _ = rpc.respond(rpc_id, json!({ "answers": answers }));
                        }
                    }
                    // A question left unanswered declines the whole request.
                    Err(RecvTimeoutError::Disconnected) => {
                        let _ = rpc.respond(rpc_id, json!({ "answers": {} }));
                    }
                    Err(RecvTimeoutError::Timeout) => {
                        still_pending.push(PendingPrompt::UserInput {
                            rpc_id,
                            questions,
                            current,
                            answers,
                            rx,
                        });
                    }
                },
            }
        }

        self.pending_prompts = still_pending;
        failed
    }

    /// Every file change approval still waiting whose item changed since its card was shown is
    /// withdrawn and declined: the card no longer shows what an allow would allow. The agent asks
    /// again if it still needs to.
    fn withdraw_changed_file_approvals(&mut self, rpc: &RpcClient, sink: &dyn Sink) {
        if self.changed_file_items.is_empty() {
            return;
        }
        let changed = std::mem::take(&mut self.changed_file_items);
        let prompts = std::mem::take(&mut self.pending_prompts);
        for prompt in prompts {
            match prompt {
                PendingPrompt::DecisionApproval {
                    rpc_id,
                    file_item: Some(item),
                    rx,
                    ..
                } if changed.contains(&item) => {
                    // An answer already given was for the changes as they were: it is not
                    // passed on either.
                    let key = approval_key(&rpc_id);
                    sink.event(if rx.recv_timeout(Duration::ZERO).is_ok() {
                        ProviderEvent::ApprovalNotDelivered { key }
                    } else {
                        ProviderEvent::ApprovalWithdrawn { key }
                    });
                    let _ = rpc.respond(rpc_id, json!({ "decision": "decline" }));
                }
                other => self.pending_prompts.push(other),
            }
        }
    }

    /// Notes that the changes of file change item `id` are not the ones last seen, so an approval
    /// waiting for it is withdrawn ([`TurnState::withdraw_changed_file_approvals`]).
    fn file_item_changed(&mut self, id: &str) {
        let waiting = self.pending_prompts.iter().any(|prompt| {
            matches!(prompt, PendingPrompt::DecisionApproval { file_item: Some(item), .. } if item == id)
        });
        if waiting && !self.changed_file_items.iter().any(|item| item == id) {
            self.changed_file_items.push(id.to_owned());
        }
    }

    fn handle_notification(
        &mut self,
        method: &str,
        params: &Value,
        sink: &dyn Sink,
    ) -> Option<TurnEnd> {
        match method {
            "turn/started" => {
                if self.turn_id.is_empty()
                    && self.matches_thread(params)
                    && let Some(id) = params.pointer("/turn/id").and_then(Value::as_str)
                {
                    self.turn_id = id.to_owned();
                }
            }
            "turn/completed" => {
                if !self.matches_thread(params) {
                    return None;
                }
                let turn = &params["turn"];
                if !self.turn_id.is_empty()
                    && turn.get("id").and_then(Value::as_str) != Some(self.turn_id.as_str())
                {
                    return None;
                }
                return Some(match turn["status"].as_str().unwrap_or_default() {
                    "completed" => TurnEnd::Completed,
                    "interrupted" => TurnEnd::Interrupted,
                    _ => {
                        let err = if !turn["error"].is_null() {
                            &turn["error"]
                        } else if let Some(saved) = &self.last_error {
                            saved
                        } else {
                            &Value::Null
                        };
                        TurnEnd::Failed(classify_turn_error(err))
                    }
                });
            }
            "thread/name/updated" => {
                if self.matches_thread(params)
                    && let Some(name) = params
                        .get("threadName")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                {
                    sink.event(ProviderEvent::Title(name.to_owned()));
                }
            }
            "serverRequest/resolved" => {
                // The server no longer waits for this request: its card must not stay open.
                if self.matches_thread(params)
                    && let Some(req_id) = params.get("requestId")
                {
                    let prompts = std::mem::take(&mut self.pending_prompts);
                    for prompt in prompts {
                        if prompt.rpc_id() == req_id {
                            prompt.withdraw(sink);
                        } else {
                            self.pending_prompts.push(prompt);
                        }
                    }
                }
            }
            "error" => {
                if self.matches_turn(params) && params["willRetry"] != true {
                    self.last_error = Some(params["error"].clone());
                }
            }
            "item/started" => {
                if !self.matches_turn(params) {
                    return None;
                }
                self.handle_item(&params["item"], false, sink);
            }
            "item/fileChange/patchUpdated" => {
                // An approval for this item allows the changes as they are now; one already
                // waiting showed others, so it is withdrawn.
                if self.matches_turn(params)
                    && let Some(item_id) = params["itemId"].as_str()
                    && let Some(known) = self.file_changes.get(item_id)
                    && *known != params["changes"]
                {
                    self.file_changes
                        .insert(item_id.to_owned(), params["changes"].clone());
                    self.file_item_changed(item_id);
                }
            }
            "item/completed" => {
                if !self.matches_turn(params) {
                    return None;
                }
                self.handle_item(&params["item"], true, sink);
            }
            "item/agentMessage/delta" => {
                if !self.matches_turn(params) {
                    return None;
                }
                let item_id = params.get("itemId").and_then(Value::as_str)?;
                let delta = params["delta"].as_str().unwrap_or_default();
                if delta.is_empty() {
                    return None;
                }
                if self.started_keys.insert(item_id.to_owned()) {
                    sink.event(ProviderEvent::Started {
                        key: item_id.to_owned(),
                        kind: ItemKind::AssistantMessage {
                            text: String::new(),
                            truncated: false,
                        },
                    });
                }
                self.streamed_text
                    .entry(item_id.to_owned())
                    .or_default()
                    .push(delta, MAX_TEXT);
                sink.event(ProviderEvent::Append {
                    key: item_id.to_owned(),
                    field: AppendField::Text,
                    chunk: delta.to_owned(),
                });
            }
            "item/reasoning/summaryTextDelta" | "item/reasoning/textDelta" => {
                if !self.matches_turn(params) {
                    return None;
                }
                let item_id = params.get("itemId").and_then(Value::as_str)?;
                let delta = params["delta"].as_str().unwrap_or_default();
                if delta.is_empty() {
                    return None;
                }
                if self.started_keys.insert(item_id.to_owned()) {
                    sink.event(ProviderEvent::Started {
                        key: item_id.to_owned(),
                        kind: ItemKind::Reasoning {
                            text: String::new(),
                            truncated: false,
                        },
                    });
                }
                self.streamed_reasoning
                    .entry(item_id.to_owned())
                    .or_default()
                    .push(delta, MAX_TEXT);
                sink.event(ProviderEvent::Append {
                    key: item_id.to_owned(),
                    field: AppendField::Text,
                    chunk: delta.to_owned(),
                });
            }
            "item/commandExecution/outputDelta" => {
                if !self.matches_turn(params) {
                    return None;
                }
                let item_id = params.get("itemId").and_then(Value::as_str)?;
                let delta = params["delta"].as_str().unwrap_or_default();
                if delta.is_empty() {
                    return None;
                }
                if self.started_keys.insert(item_id.to_owned()) {
                    let cmd = self.commands.get(item_id).cloned().unwrap_or_default();
                    sink.event(ProviderEvent::Started {
                        key: item_id.to_owned(),
                        kind: ItemKind::ToolCall {
                            tool: ToolKind::Command,
                            title: cmd.clone(),
                            input: (!cmd.is_empty()).then_some(cmd),
                            output: None,
                            truncated: false,
                            exit_code: None,
                            diffs: vec![],
                        },
                    });
                }
                self.streamed_output
                    .entry(item_id.to_owned())
                    .or_default()
                    .push(delta, MAX_OUTPUT);
                sink.event(ProviderEvent::Append {
                    key: item_id.to_owned(),
                    field: AppendField::Output,
                    chunk: delta.to_owned(),
                });
            }
            "turn/plan/updated" => {
                if !self.matches_turn(params) {
                    return None;
                }
                let entries: Vec<PlanEntry> = params["plan"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|step| PlanEntry {
                        text: step["step"].as_str().unwrap_or_default().to_owned(),
                        status: match step["status"].as_str().unwrap_or_default() {
                            "inProgress" => PlanStatus::InProgress,
                            "completed" => PlanStatus::Completed,
                            _ => PlanStatus::Pending,
                        },
                    })
                    .collect();
                let key = if self.turn_id.is_empty() {
                    "turn-plan".to_owned()
                } else {
                    format!("turn-plan:{}", self.turn_id)
                };
                let kind = ItemKind::Plan { entries };
                if self.started_keys.insert(key.clone()) {
                    sink.event(ProviderEvent::Started { key, kind });
                } else {
                    sink.event(ProviderEvent::Updated {
                        key,
                        kind,
                        status: ItemStatus::InProgress,
                    });
                }
            }
            "thread/tokenUsage/updated" => {
                if !self.matches_turn(params) {
                    return None;
                }
                if let Some(usage) = map_usage(&params["tokenUsage"]) {
                    sink.event(ProviderEvent::Usage(usage));
                }
            }
            _ => {}
        }
        None
    }

    fn handle_item(&mut self, item: &Value, completed: bool, sink: &dyn Sink) {
        let Some(kind_name) = item.get("type").and_then(Value::as_str) else {
            return;
        };
        if kind_name == "userMessage" {
            return;
        }
        let Some(id) = item
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            return;
        };

        let Some((kind, status)) = self.map_thread_item(kind_name, id, item, completed) else {
            return;
        };

        let key = id.to_owned();
        if completed {
            if self.started_keys.insert(key.clone()) {
                sink.event(ProviderEvent::Started {
                    key: key.clone(),
                    kind: kind.clone(),
                });
            }
            sink.event(ProviderEvent::Updated { key, kind, status });
        } else if self.started_keys.insert(key.clone()) {
            sink.event(ProviderEvent::Started { key, kind });
        } else {
            sink.event(ProviderEvent::Updated {
                key,
                kind,
                status: ItemStatus::InProgress,
            });
        }
    }

    fn map_thread_item(
        &mut self,
        kind_name: &str,
        id: &str,
        item: &Value,
        completed: bool,
    ) -> Option<(ItemKind, ItemStatus)> {
        match kind_name {
            "agentMessage" => {
                let raw = item["text"].as_str().unwrap_or_default();
                let kept = if completed {
                    self.streamed_text.remove(id)
                } else {
                    None
                };
                let (text, truncated) = if raw.is_empty() {
                    kept.map(Kept::into_parts).unwrap_or_default()
                } else {
                    (raw.to_owned(), false)
                };
                Some((
                    ItemKind::AssistantMessage { text, truncated },
                    ItemStatus::Completed,
                ))
            }
            "reasoning" => {
                let summary = join_str_array(&item["summary"]);
                let content = join_str_array(&item["content"]);
                let kept = if completed {
                    self.streamed_reasoning.remove(id)
                } else {
                    None
                };
                let (combined, truncated) = match (summary.is_empty(), content.is_empty()) {
                    (false, false) => (format!("{summary}\n\n{content}"), false),
                    (false, true) => (summary, false),
                    (true, false) => (content, false),
                    (true, true) => kept.map(Kept::into_parts).unwrap_or_default(),
                };
                Some((
                    ItemKind::Reasoning {
                        text: combined,
                        truncated,
                    },
                    ItemStatus::Completed,
                ))
            }
            "commandExecution" => {
                let command = item["command"].as_str().unwrap_or_default().to_owned();
                if !command.is_empty() {
                    self.commands.insert(id.to_owned(), command.clone());
                }
                let exit_code = item
                    .get("exitCode")
                    .and_then(Value::as_i64)
                    .and_then(|code| i32::try_from(code).ok());
                let kept = if completed {
                    self.streamed_output.remove(id)
                } else {
                    None
                };
                let (output, truncated) = match item.get("aggregatedOutput").and_then(Value::as_str)
                {
                    Some(full) => (Some(full.to_owned()), false),
                    None => match kept {
                        Some(kept) => {
                            let (text, cut) = kept.into_parts();
                            (Some(text), cut)
                        }
                        None => (None, false),
                    },
                };
                let status = map_exec_status(item["status"].as_str(), exit_code);
                Some((
                    ItemKind::ToolCall {
                        tool: ToolKind::Command,
                        title: command.clone(),
                        input: Some(command),
                        output,
                        truncated,
                        exit_code,
                        diffs: vec![],
                    },
                    status,
                ))
            }
            "fileChange" => {
                let mut diffs = Vec::new();
                let mut paths = Vec::new();
                for change in item["changes"].as_array().into_iter().flatten() {
                    let path = change["path"].as_str().unwrap_or_default().to_owned();
                    let text = change["diff"].as_str().unwrap_or_default();
                    if !path.is_empty() {
                        paths.push(path.clone());
                    }
                    let kind = &change["kind"];
                    diffs.push(match kind["type"].as_str() {
                        // A new or deleted file comes as its whole text.
                        Some("add") => whole_file_diff(&path, None, Some(text)),
                        Some("delete") => whole_file_diff(&path, Some(text), None),
                        known => {
                            let (added, removed) = count_diff_lines(text);
                            // A moved file is not given back by its patch, and a patch that is
                            // not a whole one of this file cannot be reversed.
                            let moved = kind["move_path"].as_str().is_some_and(|p| !p.is_empty());
                            let exact = known == Some("update")
                                && !moved
                                && patch_of_file(text, &path, &Value::Null);
                            FileDiff {
                                path,
                                patch: text.to_owned(),
                                added,
                                removed,
                                exact,
                            }
                        }
                    });
                }
                // An approval waiting for this item is withdrawn when the item ends or its
                // changes are not the ones it showed.
                if completed {
                    self.file_changes.remove(id);
                    self.file_item_changed(id);
                } else {
                    let changed = self
                        .file_changes
                        .get(id)
                        .is_some_and(|known| *known != item["changes"]);
                    self.file_changes
                        .insert(id.to_owned(), item["changes"].clone());
                    if changed {
                        self.file_item_changed(id);
                    }
                }
                let title = if paths.is_empty() {
                    "Edit files".to_owned()
                } else {
                    format!("Edit {}", paths.join(", "))
                };
                let input = (!paths.is_empty()).then(|| paths.join("\n"));
                let status = map_exec_status(item["status"].as_str(), None);
                Some((
                    ItemKind::ToolCall {
                        tool: ToolKind::Edit,
                        title,
                        input,
                        output: None,
                        truncated: false,
                        exit_code: None,
                        diffs,
                    },
                    status,
                ))
            }
            "mcpToolCall" => {
                let server = item["server"].as_str().unwrap_or_default();
                let tool = item["tool"].as_str().unwrap_or_default();
                let title = match (server.is_empty(), tool.is_empty()) {
                    (false, false) => format!("{server}.{tool}"),
                    (false, true) => server.to_owned(),
                    (true, false) => tool.to_owned(),
                    (true, true) => "mcp".to_owned(),
                };
                let input = (!item["arguments"].is_null()).then(|| item["arguments"].to_string());
                let output = item
                    .pointer("/error/message")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .or_else(|| extract_mcp_result(&item["result"]));
                let status =
                    map_simple_tool_status(item["status"].as_str(), item["error"].is_object());
                Some((
                    ItemKind::ToolCall {
                        tool: ToolKind::Mcp,
                        title,
                        input,
                        output,
                        truncated: false,
                        exit_code: None,
                        diffs: vec![],
                    },
                    status,
                ))
            }
            "dynamicToolCall" => {
                let namespace = item["namespace"].as_str().unwrap_or_default();
                let tool = item["tool"].as_str().unwrap_or_default();
                let title = if namespace.is_empty() {
                    if tool.is_empty() {
                        "mcp".to_owned()
                    } else {
                        tool.to_owned()
                    }
                } else {
                    format!("{namespace}.{tool}")
                };
                let input = (!item["arguments"].is_null()).then(|| item["arguments"].to_string());
                let output = extract_dynamic_output(&item["contentItems"]);
                let failed = item["success"] == false;
                let status = map_simple_tool_status(item["status"].as_str(), failed);
                Some((
                    ItemKind::ToolCall {
                        tool: ToolKind::Mcp,
                        title,
                        input,
                        output,
                        truncated: false,
                        exit_code: None,
                        diffs: vec![],
                    },
                    status,
                ))
            }
            "webSearch" => {
                let query = item["query"].as_str().unwrap_or_default();
                let action_text = extract_web_search_action(&item["action"]);
                let title = if !query.is_empty() {
                    query.to_owned()
                } else if !action_text.is_empty() {
                    action_text.clone()
                } else {
                    "Web search".to_owned()
                };
                let input = if !query.is_empty() {
                    Some(query.to_owned())
                } else if !action_text.is_empty() {
                    Some(action_text)
                } else {
                    None
                };
                let output = item["results"]
                    .as_array()
                    .filter(|arr| !arr.is_empty())
                    .and_then(|arr| serde_json::to_string(arr).ok());
                Some((
                    ItemKind::ToolCall {
                        tool: ToolKind::Search,
                        title,
                        input,
                        output,
                        truncated: false,
                        exit_code: None,
                        diffs: vec![],
                    },
                    ItemStatus::Completed,
                ))
            }
            "collabAgentToolCall" => {
                let title = item["tool"].as_str().unwrap_or("subagent").to_owned();
                let input = item["prompt"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                let output = item["agentsStates"]
                    .as_object()
                    .filter(|m| !m.is_empty())
                    .and_then(|m| serde_json::to_string(m).ok());
                let status = match item["status"].as_str().unwrap_or_default() {
                    "inProgress" => ItemStatus::InProgress,
                    "failed" => ItemStatus::Failed,
                    "interrupted" => ItemStatus::Cancelled,
                    _ => ItemStatus::Completed,
                };
                Some((
                    ItemKind::ToolCall {
                        tool: ToolKind::Subagent,
                        title,
                        input,
                        output,
                        truncated: false,
                        exit_code: None,
                        diffs: vec![],
                    },
                    status,
                ))
            }
            "subAgentActivity" => {
                let kind = item["kind"].as_str().unwrap_or("subagent");
                let agent_path = item["agentPath"].as_str().unwrap_or_default();
                let title = if agent_path.is_empty() {
                    kind.to_owned()
                } else {
                    format!("{agent_path} ({kind})")
                };
                let input = item["agentThreadId"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                let status = if kind == "interrupted" {
                    ItemStatus::Cancelled
                } else {
                    ItemStatus::Completed
                };
                Some((
                    ItemKind::ToolCall {
                        tool: ToolKind::Subagent,
                        title,
                        input,
                        output: None,
                        truncated: false,
                        exit_code: None,
                        diffs: vec![],
                    },
                    status,
                ))
            }
            "plan" => {
                let text = item["text"].as_str().unwrap_or_default().trim();
                let entries = if text.is_empty() {
                    Vec::new()
                } else {
                    vec![PlanEntry {
                        text: text.to_owned(),
                        status: if completed {
                            PlanStatus::Completed
                        } else {
                            PlanStatus::InProgress
                        },
                    }]
                };
                Some((ItemKind::Plan { entries }, ItemStatus::Completed))
            }
            "contextCompaction" => Some((
                ItemKind::Notice {
                    level: NoticeLevel::Info,
                    code: "compacted".to_owned(),
                    text: "Context compacted.".to_owned(),
                },
                ItemStatus::Completed,
            )),
            // Unknown item types are skipped, never an error.
            _ => None,
        }
    }

    fn handle_request(
        &mut self,
        id: Value,
        method: &str,
        params: &Value,
        rpc: &RpcClient,
        sink: &dyn Sink,
        stopped: bool,
    ) {
        if stopped || !self.matches_turn(params) {
            respond_cancelled(rpc, id, method);
            return;
        }

        let item_id = params["itemId"].as_str().unwrap_or_default();
        match method {
            "item/commandExecution/requestApproval" => {
                let network = params
                    .get("networkApprovalContext")
                    .filter(|n| n.is_object());
                let tool = if network.is_some() {
                    "Network".to_owned()
                } else {
                    match params["kind"].as_str() {
                        None | Some("") | Some("command") => "Shell".to_owned(),
                        Some("writeStdin") => "Input to running command".to_owned(),
                        Some("humanCommand") => "Shell (human command)".to_owned(),
                        Some(other) => format!("Shell ({other})"),
                    }
                };
                let command = params["command"]
                    .as_str()
                    .or_else(|| self.commands.get(item_id).map(String::as_str))
                    .map(str::trim)
                    .filter(|c| !c.is_empty());
                // What is allowed is the command, or the network access it asks for: with neither
                // there is nothing to show, and the engine refuses the request without asking.
                let detail = if command.is_none() && network.is_none() {
                    String::new()
                } else {
                    command_approval_detail(command, params)
                };
                self.ask_decision(id, tool, (detail, Vec::new()), params, rpc, sink);
            }
            "item/fileChange/requestApproval" => {
                let tool = "Edit files".to_owned();
                // The changes of the item it asks about. Unknown changes cannot be shown, whatever
                // else the request says: the engine refuses an approval with nothing to show.
                let Some(changes) = self.file_changes.get(item_id) else {
                    self.ask_decision(id, tool, (String::new(), Vec::new()), params, rpc, sink);
                    return;
                };
                // A change that is not whole (an update whose patch is empty or is not a patch of
                // the file it names), or a request with a field Relay does not show, is refused
                // unasked: allowing it could allow more than the card shows.
                let unknown_field = params.as_object().is_some_and(|fields| {
                    fields.iter().any(|(name, value)| {
                        !value.is_null() && !FILE_APPROVAL_FIELDS.contains(&name.as_str())
                    })
                });
                match approval_changes(changes) {
                    Some((moves, diffs)) if !unknown_field => {
                        let mut parts = moves;
                        parts.extend(labelled_fields(params, &["grantRoot", "reason"]));
                        let item = Some(item_id.to_owned());
                        self.ask_file_decision(
                            id,
                            tool,
                            (parts.join("\n"), diffs),
                            item,
                            params,
                            rpc,
                            sink,
                        );
                    }
                    _ => decline_with_notice(id, FILE_CHANGE_NOT_SHOWN_TEXT, rpc, sink),
                }
            }
            "item/permissions/requestApproval" => {
                let requested_permissions = params["permissions"].clone();
                let detail = match requested_permissions_text(&requested_permissions) {
                    Some(asked) => {
                        let mut parts = vec![format!("permissions:\n{asked}")];
                        parts.extend(labelled_fields(params, &["cwd", "environmentId", "reason"]));
                        parts.join("\n")
                    }
                    // Nothing is asked for: nothing to show, refused without asking.
                    None => String::new(),
                };
                let (reply, rx) = Reply::pair();
                sink.event(ProviderEvent::Approval {
                    key: approval_key(&id),
                    tool: "Permissions".to_owned(),
                    detail,
                    diffs: Vec::new(),
                    options: standard_approval_options(),
                    reply,
                });
                self.pending_prompts
                    .push(PendingPrompt::PermissionsApproval {
                        rpc_id: id,
                        requested_permissions,
                        rx,
                    });
            }
            "item/tool/requestUserInput" => {
                let questions: Vec<UserQuestion> = params["questions"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|question| UserQuestion {
                        id: question["id"].as_str().unwrap_or_default().to_owned(),
                        prompt: question["question"]
                            .as_str()
                            .filter(|s| !s.is_empty())
                            .or_else(|| question["header"].as_str())
                            .unwrap_or_default()
                            .to_owned(),
                        choices: question["options"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(|opt| opt["label"].as_str().map(str::to_owned))
                            .collect(),
                    })
                    .collect();
                if questions.is_empty() {
                    let _ = rpc.respond(id, json!({ "answers": {} }));
                    return;
                }
                let rx = ask_user_question(&id, &questions, 0, sink);
                self.pending_prompts.push(PendingPrompt::UserInput {
                    rpc_id: id,
                    questions,
                    current: 0,
                    answers: Map::new(),
                    rx,
                });
            }
            _ => {
                let _ = rpc.respond_error(
                    id,
                    -32601,
                    &format!("{method} is not supported by this client."),
                );
            }
        }
    }
}

impl TurnState {
    /// Shows a command or file change approval with exactly the decisions the server offers.
    /// When none of them allows anything, the request is declined at once with a notice.
    fn ask_decision(
        &mut self,
        id: Value,
        tool: String,
        shown: (String, Vec<FileDiff>),
        params: &Value,
        rpc: &RpcClient,
        sink: &dyn Sink,
    ) {
        self.ask_file_decision(id, tool, shown, None, params, rpc, sink);
    }

    /// [`TurnState::ask_decision`] for the changes of file change item `file_item`, when it names
    /// one: the approval is withdrawn if they change while it waits.
    #[allow(clippy::too_many_arguments)]
    fn ask_file_decision(
        &mut self,
        id: Value,
        tool: String,
        (detail, diffs): (String, Vec<FileDiff>),
        file_item: Option<String>,
        params: &Value,
        rpc: &RpcClient,
        sink: &dyn Sink,
    ) {
        let options = offered_approval_options(params);
        if !options.iter().any(|opt| opt.choice != ApprovalChoice::Deny) {
            decline_with_notice(id, NO_ALLOW_DECISION_TEXT, rpc, sink);
            return;
        }
        let (reply, rx) = Reply::pair();
        sink.event(ProviderEvent::Approval {
            key: approval_key(&id),
            tool,
            detail,
            diffs,
            options: options.clone(),
            reply,
        });
        self.pending_prompts.push(PendingPrompt::DecisionApproval {
            rpc_id: id,
            options,
            file_item,
            rx,
        });
    }
}

/// Declines a command or file change request at once, without asking, and says why in a notice.
fn decline_with_notice(id: Value, text: &str, rpc: &RpcClient, sink: &dyn Sink) {
    let _ = rpc.respond(id.clone(), json!({ "decision": "decline" }));
    let key = format!("notice:{id}");
    let notice = ItemKind::Notice {
        level: NoticeLevel::Warning,
        code: "approval-not-shown".to_owned(),
        text: text.to_owned(),
    };
    sink.event(ProviderEvent::Started {
        key: key.clone(),
        kind: notice.clone(),
    });
    sink.event(ProviderEvent::Updated {
        key,
        kind: notice,
        status: ItemStatus::Completed,
    });
}

/// How a turn ends when an approval answer could not be written to the server.
fn answer_not_delivered() -> Failure {
    Failure {
        class: FailureClass::Transport,
        text: ANSWER_NOT_DELIVERED_TEXT.to_owned(),
        resets_at: None,
    }
}

fn approval_key(rpc_id: &Value) -> String {
    format!("approval:{rpc_id}")
}

/// The first question keeps the request's own key; later ones get their place added.
fn question_key(rpc_id: &Value, index: usize) -> String {
    if index == 0 {
        format!("question:{rpc_id}")
    } else {
        format!("question:{rpc_id}:{index}")
    }
}

/// Shows question `index` of a `requestUserInput` request and returns where its answer arrives.
fn ask_user_question(
    rpc_id: &Value,
    questions: &[UserQuestion],
    index: usize,
    sink: &dyn Sink,
) -> ReplyReceiver<String> {
    let question = &questions[index];
    let (reply, rx) = Reply::pair();
    sink.event(ProviderEvent::Question {
        key: question_key(rpc_id, index),
        prompt: question.prompt.clone(),
        choices: question.choices.clone(),
        reply,
    });
    rx
}

/// The choices a command or file change approval offers. To allow: only what the server's
/// `availableDecisions` names (`accept`, `acceptForSession`; never a decision that would change
/// the owner's Codex rules for good, such as `acceptWithExecpolicyAmendment`). To deny: always
/// `decline`, which both responses take (the server accepts it even when its list leaves it out)
/// and which lets the turn go on; `cancel` would end the whole turn, and the owner has Stop for
/// that. A request without the list gets the usual three.
fn offered_approval_options(params: &Value) -> Vec<ApprovalOption> {
    let Some(decisions) = params.get("availableDecisions").and_then(Value::as_array) else {
        return standard_approval_options();
    };
    let offered: Vec<&str> = decisions.iter().filter_map(Value::as_str).collect();
    let mut options = Vec::new();
    for (word, choice) in [
        ("accept", ApprovalChoice::AllowOnce),
        ("acceptForSession", ApprovalChoice::AllowSession),
    ] {
        if offered.contains(&word) {
            options.push(ApprovalOption {
                id: word.to_owned(),
                choice,
            });
        }
    }
    options.push(ApprovalOption {
        id: "decline".to_owned(),
        choice: ApprovalChoice::Deny,
    });
    options
}

fn standard_approval_options() -> Vec<ApprovalOption> {
    vec![
        ApprovalOption {
            id: "accept".to_owned(),
            choice: ApprovalChoice::AllowOnce,
        },
        ApprovalOption {
            id: "acceptForSession".to_owned(),
            choice: ApprovalChoice::AllowSession,
        },
        ApprovalOption {
            id: "decline".to_owned(),
            choice: ApprovalChoice::Deny,
        },
    ]
}

fn approval_decision(choice: ApprovalChoice) -> &'static str {
    match choice {
        ApprovalChoice::AllowOnce => "accept",
        ApprovalChoice::AllowSession => "acceptForSession",
        ApprovalChoice::Deny => "decline",
    }
}

/// Builds a `PermissionsRequestApprovalResponse` (`{ permissions, scope }`) conforming to
/// `codex-cli 0.167.0`: `GrantedPermissionProfile` omits null fields.
fn permissions_response(choice: ApprovalChoice, requested: &Value) -> Value {
    let mut granted = Map::new();
    if let Some(obj) = requested.as_object() {
        for key in ["network", "fileSystem"] {
            if let Some(val) = obj.get(key)
                && !val.is_null()
            {
                granted.insert(key.to_owned(), val.clone());
            }
        }
    }
    match choice {
        ApprovalChoice::AllowOnce => json!({ "permissions": granted, "scope": "turn" }),
        ApprovalChoice::AllowSession => json!({ "permissions": granted, "scope": "session" }),
        ApprovalChoice::Deny => json!({ "permissions": {}, "scope": "turn" }),
    }
}

/// The permissions a request names (the fields that are set), as pretty JSON; `None` when it
/// names none.
fn requested_permissions_text(value: &Value) -> Option<String> {
    let set: Map<String, Value> = value
        .as_object()?
        .iter()
        .filter(|(_, v)| !v.is_null())
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    if set.is_empty() {
        return None;
    }
    let set = Value::Object(set);
    Some(serde_json::to_string_pretty(&set).unwrap_or_else(|_| set.to_string()))
}

/// The request's `fields` that are set, each on its own line under the server's own name: a text
/// as it is, anything else as JSON. `environmentId: local` is left out: it says the action runs
/// on this computer, as every action Relay is asked about does; any other environment is shown.
fn labelled_fields(params: &Value, fields: &[&str]) -> Vec<String> {
    fields
        .iter()
        .filter_map(|name| {
            let shown = match params.get(*name)? {
                Value::Null => return None,
                Value::String(text) if text.trim().is_empty() => return None,
                Value::String(text) if *name == "environmentId" && text == "local" => return None,
                Value::String(text) => text.trim().to_owned(),
                other => other.to_string(),
            };
            Some(format!("{name}: {shown}"))
        })
        .collect()
}

/// A command approval's text: the command and its folder, the extra permissions it asks for, and
/// every other field of the request that says what is being allowed, under the server's own
/// names (`networkApprovalContext`, `environmentId` unless it is `local`, `reason`). Left out:
/// the ids and the time
/// (`itemId`, `approvalId`, `threadId`, `turnId`, `startedAtMs`), the decisions
/// (`availableDecisions`, honoured as the choices), the server's own reading of the command
/// (`commandActions`), and the rule changes it proposes (`proposedExecpolicyAmendment`,
/// `proposedNetworkPolicyAmendments`), which only a decision Relay never sends would apply.
/// `kind` is shown in the tool's name.
fn command_approval_detail(command: Option<&str>, params: &Value) -> String {
    let cwd = params["cwd"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let action = match (command, cwd) {
        (Some(command), Some(folder)) => format!("{command}\nFolder: {folder}"),
        (Some(command), None) => command.to_owned(),
        (None, Some(folder)) => format!("Folder: {folder}"),
        (None, None) => String::new(),
    };
    let mut sections = vec![action];
    // With the experimental API a command may ask for more permissions at once; allowing it
    // grants them, so they are shown.
    if let Some(extra) = requested_permissions_text(&params["additionalPermissions"]) {
        sections.push(format!("Also asks for these permissions:\n{extra}"));
    }
    sections.push(
        labelled_fields(
            params,
            &["networkApprovalContext", "environmentId", "reason"],
        )
        .join("\n"),
    );
    sections
        .into_iter()
        .filter(|section| !section.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// What an approval for a file change item shows: the moves its changes make (`move_path`, the
/// server's own name) and one diff per change. A new or deleted file comes as its whole text and
/// gets an exact diff; an update comes as the server's unified diff and is passed on unchanged.
/// `None` when the item has no change, or a change lacks its path or its text, or is of a kind
/// this client does not know, or is an update whose patch is not a whole patch of its file
/// ([`patch_of_file`]; a move alone may have none): then the change cannot be shown.
fn approval_changes(changes: &Value) -> Option<(Vec<String>, Vec<FileDiff>)> {
    let changes = changes.as_array().filter(|c| !c.is_empty())?;
    let mut moves = Vec::new();
    let mut diffs = Vec::with_capacity(changes.len());
    for change in changes {
        let path = change["path"].as_str().filter(|p| !p.is_empty())?;
        let text = change["diff"].as_str()?;
        let kind = &change["kind"];
        diffs.push(match kind["type"].as_str()? {
            "add" => exact_file_diff(path, None, Some(text), TextKind::File),
            "delete" => exact_file_diff(path, Some(text), None, TextKind::File),
            "update" => {
                // The server's patch is what is allowed: it must be whole and of this file. Only
                // a move may come with no patch (the move is shown below).
                let moved = kind["move_path"].as_str().is_some_and(|p| !p.is_empty());
                if !(text.is_empty() && moved) && !patch_of_file(text, path, &kind["move_path"]) {
                    return None;
                }
                let (added, removed) = count_diff_lines(text);
                FileDiff {
                    path: path.to_owned(),
                    patch: text.to_owned(),
                    added,
                    removed,
                    exact: false,
                }
            }
            _ => return None,
        });
        if let Some(to) = kind["move_path"].as_str().filter(|p| !p.is_empty()) {
            moves.push(format!("{path}\nmove_path: {to}"));
        }
    }
    Some((moves, diffs))
}

/// Whether `patch` is a whole unified diff of the file at `path` (moved to `move_path`, when that
/// names a path) that changes something: one or more hunks, each holding exactly the lines its
/// header counts, with at least one added or removed line, and nothing else but one `---`/`+++`
/// header pair before the first hunk that names that file. Anything else (another file, a second
/// file, a cut hunk, stray lines) could allow more or other than the card shows.
fn patch_of_file(patch: &str, path: &str, move_path: &Value) -> bool {
    let names = |header: &str, also: Option<&str>| {
        let name = header
            .strip_prefix("a/")
            .or_else(|| header.strip_prefix("b/"))
            .unwrap_or(header);
        let names_one = |file: &str| {
            !name.is_empty()
                && (name == file
                    || file
                        .strip_suffix(name)
                        .is_some_and(|rest| rest.ends_with('/')))
        };
        names_one(path) || also.is_some_and(names_one)
    };
    let moved_to = move_path.as_str().filter(|p| !p.is_empty());

    let mut lines = patch.lines().peekable();
    let mut hunks = 0usize;
    let mut header = false;
    let mut changes = false;
    while let Some(line) = lines.next() {
        if let Some(old_name) = line.strip_prefix("--- ") {
            let Some(new_name) = lines.next().and_then(|l| l.strip_prefix("+++ ")) else {
                return false;
            };
            // Only one header pair, and only before the first hunk.
            if header || hunks > 0 || !names(old_name, None) || !names(new_name, moved_to) {
                return false;
            }
            header = true;
            continue;
        }
        let Some((mut old_left, mut new_left)) = hunk_counts(line) else {
            return false;
        };
        while old_left > 0 || new_left > 0 {
            let Some(body) = lines.next() else {
                return false;
            };
            let (old, new) = match body.as_bytes().first() {
                Some(b' ') | None => (1, 1),
                Some(b'-') => (1, 0),
                Some(b'+') => (0, 1),
                Some(b'\\') => (0, 0),
                Some(_) => return false,
            };
            changes |= old != new;
            let (Some(o), Some(n)) = (old_left.checked_sub(old), new_left.checked_sub(new)) else {
                return false;
            };
            (old_left, new_left) = (o, n);
        }
        // "\ No newline at end of file" after a hunk's last line.
        while lines.next_if(|l| l.starts_with('\\')).is_some() {}
        hunks += 1;
    }
    hunks > 0 && changes
}

/// The old and new line counts of a hunk header (`@@ -a[,b] +c[,d] @@…`).
fn hunk_counts(line: &str) -> Option<(usize, usize)> {
    let rest = line.strip_prefix("@@ -")?;
    let (old, rest) = rest.split_once(" +")?;
    let (new, rest) = rest.split_once(' ')?;
    if !rest.starts_with("@@") {
        return None;
    }
    let count = |range: &str| -> Option<usize> {
        match range.split_once(',') {
            Some((start, count)) => {
                start.parse::<usize>().ok()?;
                count.parse().ok()
            }
            None => range.parse::<usize>().ok().map(|_| 1),
        }
    };
    Some((count(old)?, count(new)?))
}

fn join_str_array(value: &Value) -> String {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn map_exec_status(status: Option<&str>, exit_code: Option<i32>) -> ItemStatus {
    match status.unwrap_or_default() {
        "inProgress" => ItemStatus::InProgress,
        "failed" => ItemStatus::Failed,
        "declined" => ItemStatus::Cancelled,
        "completed" => ItemStatus::Completed,
        _ => {
            if exit_code.is_some_and(|c| c != 0) {
                ItemStatus::Failed
            } else {
                ItemStatus::Completed
            }
        }
    }
}

fn map_simple_tool_status(status: Option<&str>, failed: bool) -> ItemStatus {
    match status.unwrap_or_default() {
        "inProgress" => ItemStatus::InProgress,
        "failed" => ItemStatus::Failed,
        "completed" => {
            if failed {
                ItemStatus::Failed
            } else {
                ItemStatus::Completed
            }
        }
        _ => {
            if failed {
                ItemStatus::Failed
            } else {
                ItemStatus::Completed
            }
        }
    }
}

fn count_diff_lines(patch: &str) -> (u32, u32) {
    let mut added = 0u32;
    let mut removed = 0u32;
    for line in patch.lines() {
        if line.starts_with('+') && !line.starts_with("+++") {
            added = added.saturating_add(1);
        } else if line.starts_with('-') && !line.starts_with("---") {
            removed = removed.saturating_add(1);
        }
    }
    (added, removed)
}

fn extract_mcp_result(result: &Value) -> Option<String> {
    if result.is_null() {
        return None;
    }
    if let Some(items) = result["content"].as_array() {
        let texts: Vec<&str> = items
            .iter()
            .filter_map(|item| item.get("text").and_then(Value::as_str))
            .collect();
        if !texts.is_empty() {
            return Some(texts.join("\n"));
        }
    }
    Some(result.to_string())
}

fn extract_dynamic_output(items: &Value) -> Option<String> {
    let arr = items.as_array()?;
    let texts: Vec<&str> = arr
        .iter()
        .filter_map(|item| item.get("text").and_then(Value::as_str))
        .collect();
    if texts.is_empty() {
        (!arr.is_empty()).then(|| items.to_string())
    } else {
        Some(texts.join("\n"))
    }
}

fn extract_web_search_action(action: &Value) -> String {
    match action["type"].as_str().unwrap_or_default() {
        "search" => action["query"]
            .as_str()
            .map(str::to_owned)
            .or_else(|| {
                action["queries"]
                    .as_array()
                    .and_then(|q| q.first())
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .unwrap_or_default(),
        "openPage" => action["url"].as_str().unwrap_or_default().to_owned(),
        "findInPage" => {
            let pattern = action["pattern"].as_str().unwrap_or_default();
            let url = action["url"].as_str().unwrap_or_default();
            match (pattern.is_empty(), url.is_empty()) {
                (false, false) => format!("{pattern} ({url})"),
                (false, true) => pattern.to_owned(),
                (true, false) => url.to_owned(),
                (true, true) => String::new(),
            }
        }
        _ => String::new(),
    }
}

fn map_usage(usage: &Value) -> Option<TurnUsage> {
    if !usage.is_object() {
        return None;
    }
    let total = &usage["total"];
    let last = &usage["last"];
    let input_tokens = total["inputTokens"]
        .as_i64()
        .or_else(|| last["inputTokens"].as_i64());
    let output_tokens = total["outputTokens"]
        .as_i64()
        .or_else(|| last["outputTokens"].as_i64());
    let context_used = last["totalTokens"]
        .as_i64()
        .or_else(|| total["totalTokens"].as_i64());
    let context_size = usage["modelContextWindow"].as_i64();
    Some(TurnUsage {
        input_tokens,
        output_tokens,
        context_used,
        context_size,
    })
}

fn map_model(entry: &Value) -> Option<Model> {
    if entry["hidden"] == true {
        return None;
    }
    let id = entry["model"].as_str().or_else(|| entry["id"].as_str())?;
    if !is_model(id) {
        return None;
    }
    let raw_name = one_line(entry["displayName"].as_str().unwrap_or_default());
    let name = if raw_name.is_empty() {
        id.to_owned()
    } else {
        raw_name
    };
    let raw_note = one_line(entry["description"].as_str().unwrap_or_default());
    let note = (!raw_note.is_empty()).then_some(raw_note);
    let efforts: Vec<String> = entry["supportedReasoningEfforts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|opt| opt["reasoningEffort"].as_str())
        .filter(|e| is_effort(e))
        .map(str::to_owned)
        .collect();
    let default_effort = entry["defaultReasoningEffort"]
        .as_str()
        .filter(|e| is_effort(e))
        .map(str::to_owned);
    let is_default = entry["isDefault"] == true;
    Some(Model {
        id: id.to_owned(),
        name,
        note,
        efforts,
        default_effort,
        is_default,
        variants: Vec::new(),
        ..Model::default()
    })
}

fn classify_turn_error(error: &Value) -> Failure {
    let text = error_text(error, "The turn failed.");
    let info = &error["codexErrorInfo"];
    let info_tag = info.as_str().or_else(|| {
        info.as_object()
            .and_then(|obj| obj.keys().next())
            .map(String::as_str)
    });
    let http_status = info
        .as_object()
        .and_then(|obj| obj.values().next())
        .and_then(|v| v.get("httpStatusCode"))
        .and_then(Value::as_i64);
    let resets_at = extract_resets_at(error).or_else(|| extract_resets_at(info));

    let lower = text.to_ascii_lowercase();
    let is_usage_limit = matches!(info_tag, Some("usageLimitExceeded" | "rateLimitExceeded"))
        || http_status == Some(429)
        || lower.contains("usage limit")
        || lower.contains("rate limit")
        || lower.contains("quota exceeded");

    if is_usage_limit {
        return Failure {
            class: FailureClass::UsageLimit,
            text,
            resets_at,
        };
    }

    let is_signed_out = matches!(info_tag, Some("unauthorized"))
        || http_status == Some(401)
        || lower.contains("sign in")
        || lower.contains("signed out")
        || lower.contains("not logged in")
        || lower.contains("login required")
        || lower.contains("unauthorized")
        || lower.contains("authentication failed");

    if is_signed_out {
        return Failure {
            class: FailureClass::SignedOut,
            text,
            resets_at: None,
        };
    }

    Failure {
        class: FailureClass::Provider,
        text,
        resets_at: None,
    }
}

fn classify_error_message(message: &str, data: Option<&Value>) -> Failure {
    if let Some(data) = data
        && data.is_object()
    {
        let mut synthetic = data.clone();
        if synthetic.get("message").is_none() {
            synthetic["message"] = json!(message);
        }
        return classify_turn_error(&synthetic);
    }
    classify_turn_error(&json!({ "message": message }))
}

fn extract_resets_at(value: &Value) -> Option<i64> {
    let direct = value
        .get("resetsAt")
        .or_else(|| value.get("resets_at"))
        .and_then(parse_timestamp_ms);
    if direct.is_some() {
        return direct;
    }
    if let Some(obj) = value.as_object() {
        for child in obj.values() {
            if let Some(ts) = child
                .get("resetsAt")
                .or_else(|| child.get("resets_at"))
                .and_then(parse_timestamp_ms)
            {
                return Some(ts);
            }
        }
    }
    None
}

fn parse_timestamp_ms(value: &Value) -> Option<i64> {
    let raw = match value {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64))?,
        _ => return None,
    };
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

#[cfg(test)]
mod tests {
    use super::*;

    const NO_WAIT: Duration = Duration::ZERO;

    fn notify(queue: &TurnQueue, text: &str) {
        queue
            .tx
            .try_send((
                ServerMsg::Notification {
                    method: text.to_owned(),
                    params: Value::Null,
                },
                0,
            ))
            .unwrap();
    }

    fn method_of(inbox: &TurnInbox) -> String {
        match inbox.recv_timeout(Duration::from_secs(1)) {
            Ok(ServerMsg::Notification { method, .. }) => method,
            _ => panic!("no notification"),
        }
    }

    #[test]
    fn a_registration_is_never_replaced_and_takes_away_only_itself() {
        let registry = Arc::new(TurnRegistry::default());
        let (first_inbox, first) = registry.register("t", NO_WAIT, || false).unwrap();

        // A second turn of the thread does not take its place: past its wait it is busy, and a
        // stopped one says so.
        assert_eq!(
            registry
                .register("t", Duration::from_millis(30), || false)
                .err(),
            Some(Unregistered::Busy)
        );
        assert_eq!(
            registry
                .register("t", Duration::from_secs(5), || true)
                .err(),
            Some(Unregistered::Stopped)
        );
        notify(&registry.queue("t").unwrap(), "to-first");
        assert_eq!(method_of(&first_inbox), "to-first");

        // Closed, the first still holds the thread; another thread is free.
        first.close();
        assert!(registry.queue("t").is_some());
        let (_other_inbox, _other) = registry.register("u", NO_WAIT, || false).unwrap();

        // A turn waiting for the thread goes on once the first is dropped.
        let waiting = {
            let registry = Arc::clone(&registry);
            thread::spawn(move || {
                registry
                    .register("t", Duration::from_secs(5), || false)
                    .unwrap()
            })
        };
        thread::sleep(Duration::from_millis(50));
        assert!(!waiting.is_finished(), "the second turn did not wait");
        drop(first);
        let (second_inbox, second) = waiting.join().unwrap();
        notify(&registry.queue("t").unwrap(), "to-second");
        assert_eq!(method_of(&second_inbox), "to-second");

        // A registration taken away (the server closed) and dropped later never takes away the
        // one made after it.
        assert_eq!(registry.drain().len(), 2);
        let (third_inbox, _third) = registry.register("t", NO_WAIT, || false).unwrap();
        drop(second);
        notify(
            &registry.queue("t").expect("the third is still there"),
            "to-third",
        );
        assert_eq!(method_of(&third_inbox), "to-third");
    }
}
