//! Codex provider backed by one long-lived `codex app-server` JSON-RPC process.
//!
//! Protocol verified against `codex-cli 0.167.0` (`codex app-server generate-ts`).

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::mpsc::{self, RecvTimeoutError, TrySendError};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

use crate::codex_app::{error_text, one_line};
use crate::delegate::{is_effort, is_model};
use crate::env::Env;
use crate::model::{
    AccessMode, AccessOffer, Agent, AppendField, ApprovalChoice, ApprovalOption, Capabilities,
    Enforcer, Failure, FailureClass, FileDiff, ItemKind, ItemStatus, MAX_OUTPUT, MAX_TEXT, Model,
    NoticeLevel, PlanEntry, PlanStatus, ToolKind, TurnUsage,
};
use crate::provider::{
    ApprovalAnswer, Provider, ProviderEvent, Reply, ReplyReceiver, Sink, Stop, TurnEnd, TurnRequest,
};
use crate::providers::push_kept;
use crate::providers::rpc::{Dialect, Incoming, RpcClient, RpcError};

/// How long `initialize` may take on a newly started app-server.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(30);
/// How long `thread/start` or `thread/resume` may take.
const THREAD_TIMEOUT: Duration = Duration::from_secs(120);
/// How long `turn/start` may take to acknowledge the turn.
const TURN_START_TIMEOUT: Duration = Duration::from_secs(60);
/// How long `model/list` may take per page.
const MODELS_TIMEOUT: Duration = Duration::from_secs(30);
/// Maximum pages fetched from `model/list`.
const MODEL_PAGES: usize = 20;
/// How long to wait for `turn/completed` after sending `turn/interrupt` before ending the server.
pub const DEFAULT_INTERRUPT_TIMEOUT: Duration = Duration::from_secs(8);
/// How long the app-server may sit idle with no running turns before being ended.
pub const DEFAULT_IDLE_TIMEOUT: Duration = Duration::from_secs(15 * 60);
/// Polling interval inside the turn loop for non-blocking prompt answers and stop checks.
const LOOP_POLL: Duration = Duration::from_millis(10);
/// Polling interval inside the dispatcher thread reading from the RPC queue.
const DISPATCH_POLL: Duration = Duration::from_millis(100);
/// Server messages routed to one turn and not yet handled. A dispatcher that is this far ahead
/// waits, which holds the app-server back through its pipe.
const TURN_QUEUE: usize = 256;

const TRANSPORT_ENDED_TEXT: &str = "Codex stopped unexpectedly before the turn finished.";
const SIGN_IN_REFUSED_MSG: &str = "Relay does not handle sign-in or credentials.";
const NO_ALLOW_DECISION_TEXT: &str =
    "Codex asked for an approval that offered no way to allow it, so Relay declined it.";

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

struct SessionInner {
    rpc: RpcClient,
    loaded_threads: Mutex<HashSet<String>>,
    turns: Mutex<HashMap<String, mpsc::SyncSender<ServerMsg>>>,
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

    fn register_turn(
        self: &Arc<Self>,
        thread_id: &str,
    ) -> (mpsc::Receiver<ServerMsg>, TurnRegistration) {
        let (tx, rx) = mpsc::sync_channel(TURN_QUEUE);
        self.turns
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(thread_id.to_owned(), tx);
        (
            rx,
            TurnRegistration {
                session: Arc::clone(self),
                thread_id: thread_id.to_owned(),
            },
        )
    }
}

struct TurnRegistration {
    session: Arc<SessionInner>,
    thread_id: String,
}

impl Drop for TurnRegistration {
    fn drop(&mut self) {
        self.session
            .turns
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.thread_id);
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

    fn register_turn(&self, thread_id: &str) -> (mpsc::Receiver<ServerMsg>, TurnRegistration) {
        self.inner.register_turn(thread_id)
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
}

impl ProviderShared {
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
}

impl Drop for ActiveOpGuard {
    fn drop(&mut self) {
        let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        state.active_ops = state.active_ops.saturating_sub(1);
        if state.active_ops == 0 && state.server.is_some() {
            state.idle_since = Some(Instant::now());
            self.shared.cv.notify_all();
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

    fn acquire_server(
        &self,
        stop: Option<&Stop>,
    ) -> Result<(Arc<ServerSession>, ActiveOpGuard), String> {
        // Fast path: reuse an already-running, healthy server.
        {
            let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.shutting_down {
                return Err("Codex provider is shut down.".to_owned());
            }
            if let Some(server) = state.server.as_ref().filter(|s| !s.inner.rpc.is_closed()) {
                let server = Arc::clone(server);
                state.active_ops += 1;
                state.idle_since = None;
                return Ok((
                    server,
                    ActiveOpGuard {
                        shared: Arc::clone(&self.shared),
                    },
                ));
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
                state.active_ops += 1;
                state.idle_since = None;
                return Ok((
                    server,
                    ActiveOpGuard {
                        shared: Arc::clone(&self.shared),
                    },
                ));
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
        state.active_ops += 1;
        state.idle_since = None;
        Ok((
            session,
            ActiveOpGuard {
                shared: Arc::clone(&self.shared),
            },
        ))
    }

    fn start_server(&self, stop: Option<&Stop>) -> Result<Arc<ServerSession>, String> {
        let cwd = std::env::temp_dir();
        let args = vec!["app-server".to_owned()];
        let rpc = RpcClient::spawn(&self.exe, &args, &cwd, self.env.clone(), Dialect::Bare)
            .map_err(|err| format!("Could not start Codex app-server: {err}"))?;

        let init_params = json!({
            "clientInfo": {
                "name": "relay",
                "title": "Relay",
                "version": env!("CARGO_PKG_VERSION"),
            }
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
            turns: Mutex::new(HashMap::new()),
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
        let mut pending = rpc.start_request(method, params).map_err(Unanswered::Rpc)?;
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
            RpcError::Closed(_) | RpcError::Io(_) | RpcError::Timeout(_) => {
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
            questions: true,
            interrupt: true,
            steer: false,
            resume: true,
            import: false,
            accounts: false,
        }
    }

    fn models(&self, _account_id: Option<&str>) -> Vec<Model> {
        let Ok((server, _guard)) = self.acquire_server(None) else {
            return Vec::new();
        };

        let mut models = Vec::new();
        let mut cursor: Option<String> = None;

        for _ in 0..MODEL_PAGES {
            let params = match &cursor {
                Some(c) => json!({ "cursor": c }),
                None => json!({}),
            };
            let result = match server
                .inner
                .rpc
                .request("model/list", params, MODELS_TIMEOUT)
            {
                Ok(res) => res,
                Err(err) => {
                    if !matches!(err, RpcError::Server { .. }) {
                        self.reset_server(&server);
                    }
                    return Vec::new();
                }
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

        models
    }

    fn run_turn(&self, request: &TurnRequest, sink: &dyn Sink, stop: &Stop) -> TurnEnd {
        if stop.is_set() {
            return TurnEnd::Interrupted;
        }

        let Some(access) = access_overrides(request.options.access) else {
            return TurnEnd::Failed(Failure {
                class: FailureClass::Validation,
                text: "Codex does not support refuse access mode.".to_owned(),
                resets_at: None,
            });
        };

        let (server, _op_guard) = match self.acquire_server(Some(stop)) {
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
                let params = json!({
                    "threadId": existing,
                    "cwd": folder,
                    "excludeTurns": true,
                });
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
                let params = json!({ "cwd": folder });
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

        // Register before `turn/start` so early notifications are buffered and never lost.
        let (rx, _turn_reg) = server.register_turn(&native_id);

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
        if interrupt_deadline.is_some() && !state.turn_id.is_empty() {
            send_interrupt_async(
                Arc::clone(&server.inner),
                state.thread_id.clone(),
                state.turn_id.clone(),
                self.interrupt_timeout,
            );
        }

        loop {
            if stop.is_set() && interrupt_deadline.is_none() {
                interrupt_deadline = Some(Instant::now() + self.interrupt_timeout);
                // Cancel any waiting prompts immediately so the server can unwind the turn.
                state.cancel_all_prompts(&server.inner.rpc);
                if !state.turn_id.is_empty() {
                    send_interrupt_async(
                        Arc::clone(&server.inner),
                        state.thread_id.clone(),
                        state.turn_id.clone(),
                        self.interrupt_timeout,
                    );
                }
            }

            if let Some(deadline) = interrupt_deadline
                && Instant::now() >= deadline
            {
                self.reset_server(&server);
                return TurnEnd::Interrupted;
            }

            // Poll owner replies without blocking the protocol reader or turn loop.
            state.poll_prompts(&server.inner.rpc, sink, stop.is_set());

            let wait = match interrupt_deadline {
                Some(deadline) => deadline
                    .saturating_duration_since(Instant::now())
                    .min(LOOP_POLL),
                None => LOOP_POLL,
            };

            match rx.recv_timeout(wait) {
                Ok(ServerMsg::Notification { method, params }) => {
                    if let Some(end) = state.handle_notification(&method, &params, sink) {
                        return end;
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
                    self.reset_server(&server);
                    return if interrupt_deadline.is_some() {
                        TurnEnd::Interrupted
                    } else {
                        TurnEnd::Failed(Failure {
                            class: FailureClass::Transport,
                            text: TRANSPORT_ENDED_TEXT.to_owned(),
                            resets_at: None,
                        })
                    };
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
    }

    fn shutdown(&self) {
        let server = {
            let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            state.shutting_down = true;
            state.idle_since = None;
            self.shared.cv.notify_all();
            state.server.take()
        };
        if let Some(server) = server {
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
        match inner.rpc.next(DISPATCH_POLL) {
            Incoming::Timeout => continue,
            Incoming::Closed(_) => {
                let senders: Vec<mpsc::SyncSender<ServerMsg>> = inner
                    .turns
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .drain()
                    .map(|(_, tx)| tx)
                    .collect();
                for tx in senders {
                    // A turn whose queue is full learns it from the queue ending instead.
                    let _ = tx.try_send(ServerMsg::Closed);
                }
                shared.clear_server_if_same(&inner);
                return;
            }
            Incoming::Notification { method, params } => {
                if method == "thread/closed"
                    && let Some(tid) = params.get("threadId").and_then(Value::as_str)
                {
                    inner.unmark_thread_loaded(tid);
                }
                if let Some(tid) = params.get("threadId").and_then(Value::as_str) {
                    let tx = inner
                        .turns
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .get(tid)
                        .cloned();
                    if let Some(tx) = tx {
                        deliver(&inner, &tx, ServerMsg::Notification { method, params });
                    }
                }
            }
            Incoming::Request { id, method, params } => match method.as_str() {
                "account/chatgptAuthTokens/refresh" | "attestation/generate" => {
                    let _ = inner.rpc.respond_error(id, -32601, SIGN_IN_REFUSED_MSG);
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
                        .and_then(|tid| {
                            inner
                                .turns
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .get(tid)
                                .cloned()
                        });
                    if let Some(tx) = routed {
                        let request = ServerMsg::Request {
                            id: id.clone(),
                            method: method.clone(),
                            params,
                        };
                        if !deliver(&inner, &tx, request) {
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

/// Hands `msg` to a turn. While the turn's queue is full this waits, which holds the server back
/// through its pipe; it gives up when the turn has ended or the client is closed. Whether the
/// turn got it.
fn deliver(inner: &SessionInner, tx: &mpsc::SyncSender<ServerMsg>, mut msg: ServerMsg) -> bool {
    loop {
        match tx.try_send(msg) {
            Ok(()) => return true,
            Err(TrySendError::Disconnected(_)) => return false,
            Err(TrySendError::Full(back)) => {
                if inner.rpc.is_closed() {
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

fn send_interrupt_async(
    inner: Arc<SessionInner>,
    thread_id: String,
    turn_id: String,
    timeout: Duration,
) {
    let _ = thread::Builder::new()
        .name("relay-codex-interrupt".to_owned())
        .spawn(move || {
            let _ = inner.rpc.request(
                "turn/interrupt",
                json!({ "threadId": thread_id, "turnId": turn_id }),
                timeout,
            );
        });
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
    /// A command or file change approval; `options` are the choices offered for it.
    DecisionApproval {
        rpc_id: Value,
        options: Vec<ApprovalOption>,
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
    file_changes: HashMap<String, String>,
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

    fn poll_prompts(&mut self, rpc: &RpcClient, sink: &dyn Sink, stopped: bool) {
        if stopped {
            self.cancel_all_prompts(rpc);
            return;
        }

        let prompts = std::mem::take(&mut self.pending_prompts);
        let mut still_pending = Vec::with_capacity(prompts.len());

        for prompt in prompts {
            match prompt {
                PendingPrompt::DecisionApproval {
                    rpc_id,
                    options,
                    rx,
                } => match rx.recv_timeout(Duration::ZERO) {
                    Ok(answer) => {
                        let decision = options
                            .iter()
                            .find(|opt| opt.choice == answer.choice)
                            .map_or_else(|| approval_decision(answer.choice), |opt| &opt.id);
                        let _ = rpc.respond(rpc_id, json!({ "decision": decision }));
                    }
                    Err(RecvTimeoutError::Disconnected) => {
                        let _ = rpc.respond(rpc_id, json!({ "decision": "cancel" }));
                    }
                    Err(RecvTimeoutError::Timeout) => {
                        still_pending.push(PendingPrompt::DecisionApproval {
                            rpc_id,
                            options,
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
                        let _ = rpc.respond(rpc_id, response);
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
                    let patch = change["diff"].as_str().unwrap_or_default().to_owned();
                    let (added, removed) = count_diff_lines(&patch);
                    if !path.is_empty() {
                        paths.push(path.clone());
                    }
                    diffs.push(FileDiff {
                        path,
                        patch,
                        added,
                        removed,
                    });
                }
                if !paths.is_empty() {
                    self.file_changes.insert(id.to_owned(), paths.join("\n"));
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
        let reason = params["reason"].as_str().unwrap_or_default();

        match method {
            "item/commandExecution/requestApproval" => {
                let network = &params["networkApprovalContext"];
                let (tool, action) = if let Some(host) = network["host"].as_str() {
                    let protocol = network["protocol"].as_str().unwrap_or_default();
                    (
                        "Network".to_owned(),
                        format!("{protocol} {host}").trim().to_owned(),
                    )
                } else {
                    let command = params["command"]
                        .as_str()
                        .or_else(|| self.commands.get(item_id).map(String::as_str))
                        .unwrap_or_default();
                    let tool = match params["kind"].as_str() {
                        None | Some("") | Some("command") => "Shell".to_owned(),
                        Some("writeStdin") => "Input to running command".to_owned(),
                        Some("humanCommand") => "Shell (human command)".to_owned(),
                        Some(other) => format!("Shell ({other})"),
                    };
                    (tool, command.to_owned())
                };
                let cwd = params["cwd"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let action_with_cwd = match (action.trim(), cwd) {
                    (a, Some(folder)) if !a.is_empty() => format!("{a}\nFolder: {folder}"),
                    (_, Some(folder)) => format!("Folder: {folder}"),
                    (a, None) => a.to_owned(),
                };
                let detail = join_detail(&action_with_cwd, reason);
                self.ask_decision(id, tool, detail, params, rpc, sink);
            }
            "item/fileChange/requestApproval" => {
                let mut action = self.file_changes.get(item_id).cloned().unwrap_or_default();
                if let Some(root) = params["grantRoot"].as_str().filter(|r| !r.is_empty()) {
                    if action.is_empty() {
                        action = format!("Anywhere under: {root}");
                    } else {
                        action = format!("{action}\n\nAnd anywhere under: {root}");
                    }
                }
                let detail = join_detail(&action, reason);
                self.ask_decision(id, "Edit files".to_owned(), detail, params, rpc, sink);
            }
            "item/permissions/requestApproval" => {
                let requested_permissions = params["permissions"].clone();
                let action = serde_json::to_string_pretty(&requested_permissions)
                    .unwrap_or_else(|_| requested_permissions.to_string());
                let detail = join_detail(&action, reason);
                let (reply, rx) = Reply::pair();
                sink.event(ProviderEvent::Approval {
                    key: approval_key(&id),
                    tool: "Permissions".to_owned(),
                    detail,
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
        detail: String,
        params: &Value,
        rpc: &RpcClient,
        sink: &dyn Sink,
    ) {
        let options = offered_approval_options(params);
        if !options.iter().any(|opt| opt.choice != ApprovalChoice::Deny) {
            let decline = options
                .iter()
                .find(|opt| opt.choice == ApprovalChoice::Deny)
                .map_or("decline", |opt| opt.id.as_str());
            let _ = rpc.respond(id.clone(), json!({ "decision": decline }));
            let key = format!("notice:{id}");
            let notice = ItemKind::Notice {
                level: NoticeLevel::Warning,
                code: "approval-not-shown".to_owned(),
                text: NO_ALLOW_DECISION_TEXT.to_owned(),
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
            return;
        }
        let (reply, rx) = Reply::pair();
        sink.event(ProviderEvent::Approval {
            key: approval_key(&id),
            tool,
            detail,
            options: options.clone(),
            reply,
        });
        self.pending_prompts.push(PendingPrompt::DecisionApproval {
            rpc_id: id,
            options,
            rx,
        });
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

/// The choices an approval offers: the server's `availableDecisions` mapped to ours, leaving
/// out any decision we have no word for (`cancel` stands for no only when `decline` is not
/// offered). A request without the list gets the usual three.
fn offered_approval_options(params: &Value) -> Vec<ApprovalOption> {
    let Some(decisions) = params.get("availableDecisions").and_then(Value::as_array) else {
        return standard_approval_options();
    };
    let offered: Vec<&str> = decisions.iter().filter_map(Value::as_str).collect();
    let mut options = Vec::new();
    for (word, choice) in [
        ("accept", ApprovalChoice::AllowOnce),
        ("acceptForSession", ApprovalChoice::AllowSession),
        ("decline", ApprovalChoice::Deny),
    ] {
        if offered.contains(&word) {
            options.push(ApprovalOption {
                id: word.to_owned(),
                choice,
            });
        }
    }
    if !offered.contains(&"decline") && offered.contains(&"cancel") {
        options.push(ApprovalOption {
            id: "cancel".to_owned(),
            choice: ApprovalChoice::Deny,
        });
    }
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

fn join_detail(action: &str, reason: &str) -> String {
    match (action.trim(), reason.trim()) {
        (a, "") => a.to_owned(),
        ("", r) => r.to_owned(),
        (a, r) => format!("{a}\n\n{r}"),
    }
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
