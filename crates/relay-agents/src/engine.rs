//! Core session engine: owns threads, runs turns through providers, serializes store writes and
//! live operations in one order, handles approvals, queueing, stopping, recovery, caller policy,
//! replay, coalescing and shutdown.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{RecvTimeoutError, TryRecvError};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::model::{
    AccessMode, Agent, AppendField, ApprovalChoice, Caller, Capabilities, Cursor, Envelope,
    Failure, FailureClass, Item, ItemKind, ItemStatus, MAX_OUTPUT, MAX_TEXT, Message, MessageState,
    Model, NoticeLevel, Op, Project, Thread, ThreadState, TurnOptions, TurnUsage, capped, new_id,
};
use crate::provider::{
    ApprovalAnswer, Provider, ProviderEvent, Reply, Sink, Stop, TurnEnd, TurnFile, TurnRequest,
};
use crate::store::{Store, StoreError};

pub use crate::accounts::RelayAccounts;
pub use crate::model::AccountInfo;
pub use crate::provider::{Accounts, NoAccounts, OpenAccount};
pub use crate::store::NewThread;

/// Maximum number of turns that may run at the same time across all threads.
pub const MAX_RUNNING: usize = 4;
/// How long the engine waits for a stopped provider turn to return before ending it itself.
pub const STOP_GRACE: Duration = Duration::from_secs(10);
/// Latest interval after which a streaming item is flushed to the store.
pub const FLUSH_EVERY: Duration = Duration::from_secs(2);
/// Number of recent envelopes kept in memory for cursor replay via [`Engine::since`].
pub const REPLAY: usize = 4096;
/// Maximum unread envelopes buffered per [`Subscription`] before it is ended for lagging.
pub const SUBSCRIPTION_QUEUE: usize = 2048;
/// Window within which consecutive `ItemAppend` chunks for one item are merged.
pub const COALESCE: Duration = Duration::from_millis(50);
/// How long a non-empty model list is cached before asking the provider again.
pub const MODELS_CACHE_TTL: Duration = Duration::from_secs(10 * 60);

const STORAGE_ERROR_TEXT: &str = "Relay could not save this session.";
const APPROVAL_NOT_SHOWN_TEXT: &str =
    "An action was refused because it could not be shown in full.";
const ALL_AGENTS: [Agent; 3] = [Agent::Claude, Agent::Codex, Agent::Antigravity];
const MAX_AUTO_TITLE_CHARS: usize = 80;

#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error("Not found")]
    NotFound,
    #[error("{0}")]
    Forbidden(String),
    #[error("No provider registered for agent")]
    NoProvider,
    #[error("{0}")]
    Invalid(String),
    #[error("Item is not waiting for an answer")]
    NotWaiting,
    #[error("Sessions engine is shut down")]
    ShutDown,
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Store(#[from] StoreError),
}

/// Host policy deciding what paired phones may do beyond project phone visibility.
pub trait Policy: Send + Sync {
    fn account_on_phone(&self, _account_id: &str) -> bool {
        false
    }
    fn full_on_phone(&self, _device_id: &str) -> bool {
        true
    }
}

/// Default policy: accounts are not allowed on phones, full access is allowed.
#[derive(Clone, Copy, Debug, Default)]
pub struct DefaultPolicy;

impl Policy for DefaultPolicy {}

/// Answer to [`Engine::since`].
#[derive(Clone, Debug, PartialEq)]
pub enum Replay {
    Events(Vec<Envelope>),
    Resync,
}

/// Why a [`Subscription`] ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubscriptionEnded {
    /// The subscriber fell more than [`SUBSCRIPTION_QUEUE`] envelopes behind.
    Lagged,
    /// The engine shut down or the device was dropped.
    Closed,
}

#[derive(Clone, Debug, PartialEq)]
pub struct NewMessage {
    pub id: String,
    pub text: String,
    pub attachments: Vec<String>,
    pub options: Option<TurnOptions>,
    pub device: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Sent {
    pub message: Message,
    pub queued: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ThreadPatch {
    pub title: Option<String>,
    pub pinned: Option<bool>,
    pub archived: Option<bool>,
    pub unread: Option<bool>,
}

pub(crate) struct StateSnapshot {
    pub projects: Vec<Project>,
    pub threads: Vec<Thread>,
    pub cursor: Cursor,
}

pub(crate) struct ThreadSnapshot {
    pub thread: Thread,
    pub items: Vec<Item>,
    pub queued: Vec<Message>,
    pub more: bool,
    pub cursor: Cursor,
}

pub(crate) struct AgentAvailability {
    pub agent: Agent,
    pub available: bool,
    pub capabilities: Capabilities,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SubClose {
    Stopped,
    Lagged,
}

struct SubState {
    queue: VecDeque<Envelope>,
    closed: Option<SubClose>,
    dropped: bool,
    last_seq: u64,
    waker: Option<std::task::Waker>,
}

struct SubInner {
    state: Mutex<SubState>,
    cv: Condvar,
}

struct SubscriberEntry {
    caller: Caller,
    inner: Arc<SubInner>,
}

impl SubscriberEntry {
    fn is_dead(&self) -> bool {
        let st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        st.dropped || st.closed.is_some()
    }

    fn push(&self, mut env: Envelope) -> bool {
        let (pushed, waker) = {
            let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.dropped || st.closed.is_some() {
                return false;
            }
            if st.queue.len() >= SUBSCRIPTION_QUEUE {
                st.queue.clear();
                st.closed = Some(SubClose::Lagged);
                self.inner.cv.notify_all();
                (false, st.waker.take())
            } else {
                env.prev = st.last_seq;
                st.last_seq = env.seq;
                st.queue.push_back(env);
                self.inner.cv.notify_one();
                (true, st.waker.take())
            }
        };
        if let Some(waker) = waker {
            waker.wake();
        }
        pushed
    }

    fn close_stopped(&self, clear_queue: bool) {
        let waker = {
            let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            if clear_queue {
                st.queue.clear();
            }
            if st.closed.is_none() {
                st.closed = Some(SubClose::Stopped);
                self.inner.cv.notify_all();
            }
            st.waker.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }
}

pub struct Subscription {
    inner: Arc<SubInner>,
}

impl Drop for Subscription {
    fn drop(&mut self) {
        let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        st.dropped = true;
        st.queue.clear();
        st.waker = None;
    }
}

impl Subscription {
    /// Blocks until the next envelope arrives or the subscription ends.
    pub fn recv(&self) -> Result<Envelope, SubscriptionEnded> {
        let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(env) = st.queue.pop_front() {
                return Ok(env);
            }
            if let Some(reason) = st.closed {
                return Err(match reason {
                    SubClose::Lagged => SubscriptionEnded::Lagged,
                    SubClose::Stopped => SubscriptionEnded::Closed,
                });
            }
            st = self.inner.cv.wait(st).unwrap_or_else(|e| e.into_inner());
        }
    }

    pub fn recv_timeout(&self, timeout: Duration) -> Result<Envelope, RecvTimeoutError> {
        let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(env) = st.queue.pop_front() {
            return Ok(env);
        }
        if st.closed.is_some() {
            return Err(RecvTimeoutError::Disconnected);
        }
        let deadline = Instant::now() + timeout;
        loop {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return Err(RecvTimeoutError::Timeout);
            };
            let (guard, wait_res) = self
                .inner
                .cv
                .wait_timeout(st, remaining)
                .unwrap_or_else(|e| e.into_inner());
            st = guard;
            if let Some(env) = st.queue.pop_front() {
                return Ok(env);
            }
            if st.closed.is_some() {
                return Err(RecvTimeoutError::Disconnected);
            }
            if wait_res.timed_out() {
                return Err(RecvTimeoutError::Timeout);
            }
        }
    }

    pub fn try_recv(&self) -> Result<Envelope, TryRecvError> {
        let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(env) = st.queue.pop_front() {
            return Ok(env);
        }
        if st.closed.is_some() {
            return Err(TryRecvError::Disconnected);
        }
        Err(TryRecvError::Empty)
    }

    /// Returns `true` if this subscription was ended because it fell behind [`SUBSCRIPTION_QUEUE`].
    pub fn lagged(&self) -> bool {
        let st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        st.closed == Some(SubClose::Lagged)
    }

    /// Polls for up to `max` ready envelopes without blocking an OS thread, waking `cx` when
    /// more arrive or the subscription ends.
    #[cfg(feature = "http")]
    pub(crate) fn poll_batch(
        &self,
        cx: &mut std::task::Context<'_>,
        max: usize,
    ) -> std::task::Poll<Result<Vec<Envelope>, SubscriptionEnded>> {
        let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        if !st.queue.is_empty() {
            let count = st.queue.len().min(max.max(1));
            let batch: Vec<Envelope> = st.queue.drain(..count).collect();
            return std::task::Poll::Ready(Ok(batch));
        }
        if let Some(reason) = st.closed {
            return std::task::Poll::Ready(Err(match reason {
                SubClose::Lagged => SubscriptionEnded::Lagged,
                SubClose::Stopped => SubscriptionEnded::Closed,
            }));
        }
        st.waker = Some(cx.waker().clone());
        std::task::Poll::Pending
    }

    /// Returns `true` when the subscription was closed by shutdown or `drop_device` and has no
    /// buffered envelopes remaining.
    #[cfg(feature = "http")]
    pub(crate) fn is_stopped_empty(&self) -> bool {
        let st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        st.closed == Some(SubClose::Stopped) && st.queue.is_empty()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Audience {
    /// Visible to desktop only.
    DesktopOnly,
    /// Visible to devices only (e.g. removals when a project's `phone` flag turns off).
    DevicesOnly,
    /// Visible to desktop and devices. When `project_id` is `Some`, replay for a device only
    /// includes it while that project still has `phone` on.
    All { project_id: Option<String> },
}

impl Audience {
    fn matches_live(&self, caller: &Caller) -> bool {
        match (self, caller) {
            (Audience::DesktopOnly, Caller::Desktop) => true,
            (Audience::DesktopOnly, Caller::Device { .. }) => false,
            (Audience::DevicesOnly, Caller::Desktop) => false,
            (Audience::DevicesOnly, Caller::Device { .. }) => true,
            (Audience::All { .. }, _) => true,
        }
    }

    fn matches_replay(&self, caller: &Caller, phone_projects: &HashSet<String>) -> bool {
        match (self, caller) {
            (Audience::DesktopOnly, Caller::Desktop) => true,
            (Audience::DesktopOnly, Caller::Device { .. }) => false,
            (Audience::DevicesOnly, Caller::Desktop) => false,
            (Audience::DevicesOnly, Caller::Device { .. }) => true,
            (Audience::All { .. }, Caller::Desktop) => true,
            (Audience::All { project_id: None }, Caller::Device { .. }) => true,
            (
                Audience::All {
                    project_id: Some(pid),
                },
                Caller::Device { .. },
            ) => phone_projects.contains(pid),
        }
    }
}

struct ReplayEntry {
    envelope: Envelope,
    audience: Audience,
}

#[derive(Default)]
struct CoalesceState {
    last_emit: Option<Instant>,
    pending_field: Option<AppendField>,
    pending_chunk: String,
    flush_at: Option<Instant>,
}

struct LiveItem {
    item: Item,
    dirty_since: Option<Instant>,
    coalesce: CoalesceState,
}

struct ActiveTurn {
    token: u64,
    turn: i64,
    project_id: String,
    thread: Thread,
    message_id: String,
    started_at: Instant,
    stop: Stop,
    stop_deadline: Option<Instant>,
    keys: HashMap<String, String>,
    items: HashMap<String, LiveItem>,
    item_order: Vec<String>,
    pending_approvals: HashMap<String, Reply<ApprovalAnswer>>,
    pending_questions: HashMap<String, Reply<String>>,
    usage: Option<TurnUsage>,
}

struct TurnLaunch {
    engine: Weak<Engine>,
    provider: Arc<dyn Provider>,
    thread_id: String,
    token: u64,
    request: TurnRequest,
    stop: Stop,
}

struct CachedModels {
    models: Vec<Model>,
    fetched_at: Instant,
}

struct Core {
    epoch: String,
    seq: u64,
    store: Option<Store>,
    providers: HashMap<Agent, Arc<dyn Provider>>,
    policy: Arc<dyn Policy>,
    accounts: Arc<dyn Accounts>,
    phone_projects: HashSet<String>,
    models_cache: HashMap<(Agent, Option<String>), CachedModels>,
    models_ttl: Duration,
    replay: VecDeque<ReplayEntry>,
    subscribers: Vec<SubscriberEntry>,
    running: HashMap<String, ActiveTurn>,
    wait_queue: VecDeque<String>,
    removing: HashSet<String>,
    removing_projects: HashSet<String>,
    fallback_titles: HashSet<String>,
    next_token: u64,
    stop_grace: Duration,
    flush_every: Duration,
    coalesce: Duration,
    shutting_down: bool,
    timer_thread: Option<JoinHandle<()>>,
}

impl Core {
    fn new(
        store: Store,
        providers: HashMap<Agent, Arc<dyn Provider>>,
        policy: Arc<dyn Policy>,
        accounts: Arc<dyn Accounts>,
        phone_projects: HashSet<String>,
    ) -> Self {
        Self {
            epoch: new_id(),
            seq: 0,
            store: Some(store),
            providers,
            policy,
            accounts,
            phone_projects,
            models_cache: HashMap::new(),
            models_ttl: MODELS_CACHE_TTL,
            replay: VecDeque::new(),
            subscribers: Vec::new(),
            running: HashMap::new(),
            wait_queue: VecDeque::new(),
            removing: HashSet::new(),
            removing_projects: HashSet::new(),
            fallback_titles: HashSet::new(),
            next_token: 1,
            stop_grace: STOP_GRACE,
            flush_every: FLUSH_EVERY,
            coalesce: COALESCE,
            shutting_down: false,
            timer_thread: None,
        }
    }

    fn store(&self) -> Result<&Store, EngineError> {
        if self.shutting_down {
            return Err(EngineError::ShutDown);
        }
        self.store.as_ref().ok_or(EngineError::ShutDown)
    }

    fn project_audience(&self, project_id: &str) -> Audience {
        if self.phone_projects.contains(project_id) {
            Audience::All {
                project_id: Some(project_id.to_owned()),
            }
        } else {
            Audience::DesktopOnly
        }
    }

    fn emit_for_project(&mut self, project_id: &str, op: Op) {
        let audience = self.project_audience(project_id);
        self.emit_op(op, audience);
    }

    fn emit_thread_upsert(&mut self, thread: Thread) {
        let audience = self.project_audience(&thread.project_id);
        self.emit_op(Op::ThreadUpsert { thread }, audience);
    }

    fn emit_op(&mut self, op: Op, audience: Audience) {
        if audience != Audience::DevicesOnly
            && let Some(tid) = op_thread_id(&op)
            && !matches!(op, Op::ItemAppend { .. })
        {
            let tid = tid.to_owned();
            self.flush_coalesced_for_thread(&tid);
        }
        self.emit_raw(op, audience);
    }

    fn emit_raw(&mut self, op: Op, audience: Audience) {
        self.seq += 1;
        let env = Envelope {
            epoch: self.epoch.clone(),
            seq: self.seq,
            prev: 0,
            op,
        };
        self.replay.push_back(ReplayEntry {
            envelope: env.clone(),
            audience: audience.clone(),
        });
        while self.replay.len() > REPLAY {
            self.replay.pop_front();
        }
        self.subscribers.retain(|sub| {
            if !audience.matches_live(&sub.caller) {
                return !sub.is_dead();
            }
            sub.push(env.clone())
        });
    }

    fn flush_coalesced_for_thread(&mut self, thread_id: &str) {
        let now = Instant::now();
        let (project_id, pending): (String, Vec<(String, AppendField, String)>) = {
            let Some(active) = self.running.get_mut(thread_id) else {
                return;
            };
            let mut out = Vec::new();
            for item_id in &active.item_order {
                if let Some(live) = active.items.get_mut(item_id)
                    && !live.coalesce.pending_chunk.is_empty()
                    && let Some(field) = live.coalesce.pending_field.take()
                {
                    let chunk = std::mem::take(&mut live.coalesce.pending_chunk);
                    live.coalesce.flush_at = None;
                    live.coalesce.last_emit = Some(now);
                    out.push((item_id.clone(), field, chunk));
                }
            }
            if out.is_empty() {
                return;
            }
            (active.project_id.clone(), out)
        };
        let audience = self.project_audience(&project_id);
        for (item_id, field, chunk) in pending {
            self.emit_raw(
                Op::ItemAppend {
                    thread_id: thread_id.to_owned(),
                    item_id,
                    field,
                    chunk,
                },
                audience.clone(),
            );
        }
    }

    fn flush_coalesced_other_items(&mut self, thread_id: &str, keep_item_id: &str) {
        let now = Instant::now();
        let (project_id, pending): (String, Vec<(String, AppendField, String)>) = {
            let Some(active) = self.running.get_mut(thread_id) else {
                return;
            };
            let mut out = Vec::new();
            for item_id in &active.item_order {
                if item_id == keep_item_id {
                    continue;
                }
                if let Some(live) = active.items.get_mut(item_id)
                    && !live.coalesce.pending_chunk.is_empty()
                    && let Some(field) = live.coalesce.pending_field.take()
                {
                    let chunk = std::mem::take(&mut live.coalesce.pending_chunk);
                    live.coalesce.flush_at = None;
                    live.coalesce.last_emit = Some(now);
                    out.push((item_id.clone(), field, chunk));
                }
            }
            if out.is_empty() {
                return;
            }
            (active.project_id.clone(), out)
        };
        let audience = self.project_audience(&project_id);
        for (item_id, field, chunk) in pending {
            self.emit_raw(
                Op::ItemAppend {
                    thread_id: thread_id.to_owned(),
                    item_id,
                    field,
                    chunk,
                },
                audience.clone(),
            );
        }
    }

    fn flush_due_coalesced(&mut self, now: Instant) {
        let mut to_emit: Vec<(String, String, String, AppendField, String)> = Vec::new();
        for (tid, active) in self.running.iter_mut() {
            for item_id in &active.item_order {
                if let Some(live) = active.items.get_mut(item_id)
                    && !live.coalesce.pending_chunk.is_empty()
                    && live.coalesce.flush_at.is_some_and(|due| due <= now)
                    && let Some(field) = live.coalesce.pending_field.take()
                {
                    let chunk = std::mem::take(&mut live.coalesce.pending_chunk);
                    live.coalesce.flush_at = None;
                    live.coalesce.last_emit = Some(now);
                    to_emit.push((
                        active.project_id.clone(),
                        tid.clone(),
                        item_id.clone(),
                        field,
                        chunk,
                    ));
                }
            }
        }
        for (project_id, thread_id, item_id, field, chunk) in to_emit {
            let audience = self.project_audience(&project_id);
            self.emit_raw(
                Op::ItemAppend {
                    thread_id,
                    item_id,
                    field,
                    chunk,
                },
                audience,
            );
        }
    }
}

pub struct Engine {
    self_weak: Weak<Engine>,
    core: Mutex<Core>,
    turn_done: Condvar,
    timer_notify: Arc<(Mutex<u64>, Condvar)>,
}

impl Drop for Engine {
    fn drop(&mut self) {
        // Dropping without calling `shutdown()` simulates an abrupt exit (for crash recovery):
        // release the store immediately without mutating mid-turn rows, and signal background
        // threads so they exit cleanly.
        {
            let mut core = self.lock_core();
            core.shutting_down = true;
            for sub in core.subscribers.drain(..) {
                sub.close_stopped(false);
            }
            for active in core.running.values_mut() {
                active.stop.set();
                active.pending_approvals.clear();
                active.pending_questions.clear();
            }
            let _ = core.store.take();
        }
        self.wake_timer();
    }
}

impl Engine {
    /// Creates a new engine with the default [`Policy`] and no [`Accounts`], calling
    /// `store.recover()` once first.
    pub fn new(
        store: Store,
        providers: HashMap<Agent, Arc<dyn Provider>>,
    ) -> Result<Arc<Engine>, EngineError> {
        Self::with_policy_and_accounts(
            store,
            providers,
            Arc::new(DefaultPolicy),
            Arc::new(NoAccounts),
        )
    }

    /// Creates a new engine with a custom [`Policy`] and [`Accounts`], calling `store.recover()`
    /// once first.
    pub fn with_policy_and_accounts(
        store: Store,
        providers: HashMap<Agent, Arc<dyn Provider>>,
        policy: Arc<dyn Policy>,
        accounts: Arc<dyn Accounts>,
    ) -> Result<Arc<Engine>, EngineError> {
        store.recover().map_err(map_store_err)?;
        let phone_projects: HashSet<String> = store
            .projects()
            .map_err(map_store_err)?
            .into_iter()
            .filter(|p| p.phone)
            .map(|p| p.id)
            .collect();
        let timer_notify = Arc::new((Mutex::new(0u64), Condvar::new()));
        let engine = Arc::new_cyclic(|me| Engine {
            self_weak: me.clone(),
            core: Mutex::new(Core::new(
                store,
                providers,
                policy,
                accounts,
                phone_projects,
            )),
            turn_done: Condvar::new(),
            timer_notify: Arc::clone(&timer_notify),
        });
        let timer_engine = Arc::downgrade(&engine);
        let handle = thread::Builder::new()
            .name("relay-engine-timer".to_owned())
            .spawn(move || timer_loop(timer_engine, timer_notify))?;
        engine.lock_core().timer_thread = Some(handle);
        Ok(engine)
    }

    /// Overrides the stop grace timeout (defaults to [`STOP_GRACE`]). Intended for tests.
    pub fn set_stop_grace(&self, grace: Duration) {
        {
            let mut core = self.lock_core();
            core.stop_grace = grace;
        }
        self.wake_timer();
    }

    /// Overrides the streaming item flush interval (defaults to [`FLUSH_EVERY`]). Intended for tests.
    pub fn set_flush_every(&self, every: Duration) {
        {
            let mut core = self.lock_core();
            core.flush_every = every;
        }
        self.wake_timer();
    }

    /// Overrides how long cached model lists are kept (defaults to [`MODELS_CACHE_TTL`]). Intended
    /// for tests.
    pub fn set_models_ttl(&self, ttl: Duration) {
        self.lock_core().models_ttl = ttl;
    }

    /// Runs a closure against the underlying store under the engine's order lock.
    pub fn with_store<T>(
        &self,
        f: impl FnOnce(&Store) -> Result<T, StoreError>,
    ) -> Result<T, EngineError> {
        let core = self.lock_core();
        let store = core.store()?;
        f(store).map_err(map_store_err)
    }

    /// Subscribes to live operations visible to `caller`.
    pub fn subscribe(&self, caller: Caller) -> Subscription {
        let mut core = self.lock_core();
        let inner = Arc::new(SubInner {
            state: Mutex::new(SubState {
                queue: VecDeque::new(),
                closed: if core.shutting_down {
                    Some(SubClose::Stopped)
                } else {
                    None
                },
                dropped: false,
                last_seq: 0,
                waker: None,
            }),
            cv: Condvar::new(),
        });
        if !core.shutting_down {
            core.subscribers.push(SubscriberEntry {
                caller,
                inner: Arc::clone(&inner),
            });
        }
        Subscription { inner }
    }

    /// Ends every active subscription belonging to device `id` at once.
    pub fn drop_device(&self, id: &str) {
        let mut core = self.lock_core();
        core.subscribers.retain(|sub| {
            if matches!(&sub.caller, Caller::Device { id: sub_id } if sub_id == id) {
                sub.close_stopped(true);
                false
            } else {
                !sub.is_dead()
            }
        });
    }

    /// Returns all buffered envelopes after `cursor` visible to `caller`, or [`Replay::Resync`]
    /// if the epoch differs or any envelope after `cursor` has already left the replay buffer.
    pub fn since(&self, caller: &Caller, cursor: &Cursor) -> Replay {
        let core = self.lock_core();
        if cursor.epoch != core.epoch || cursor.seq > core.seq {
            return Replay::Resync;
        }
        if cursor.seq == core.seq {
            return Replay::Events(Vec::new());
        }
        let Some(oldest) = core.replay.front() else {
            return Replay::Resync;
        };
        if oldest.envelope.seq > cursor.seq.saturating_add(1) {
            return Replay::Resync;
        }
        let mut prev = cursor.seq;
        let events = core
            .replay
            .iter()
            .filter(|entry| {
                entry.envelope.seq > cursor.seq
                    && entry.audience.matches_replay(caller, &core.phone_projects)
            })
            .map(|entry| {
                let mut env = entry.envelope.clone();
                env.prev = prev;
                prev = env.seq;
                env
            })
            .collect();
        Replay::Events(events)
    }

    pub fn cursor(&self) -> Cursor {
        let core = self.lock_core();
        Cursor {
            epoch: core.epoch.clone(),
            seq: core.seq,
        }
    }

    pub fn add_project(&self, path: &Path) -> Result<Project, EngineError> {
        let mut core = self.lock_core();
        let (project, existed) = {
            let store = core.store()?;
            let existing_ids: HashSet<String> = store
                .projects()
                .map_err(map_store_err)?
                .into_iter()
                .map(|p| p.id)
                .collect();
            let project = store.add_project(path).map_err(map_store_err)?;
            let existed = existing_ids.contains(&project.id);
            (project, existed)
        };
        if project.phone {
            core.phone_projects.insert(project.id.clone());
        }
        if !existed {
            core.emit_for_project(
                &project.id,
                Op::ProjectUpsert {
                    project: project.clone(),
                },
            );
        }
        Ok(project)
    }

    pub fn remove_project(&self, project_id: &str) -> Result<(), EngineError> {
        let mut launches = Vec::new();
        {
            let mut core = self.lock_core();
            if core.removing_projects.contains(project_id) {
                return Err(EngineError::NotFound);
            }
            let project = core
                .store()?
                .project(project_id)
                .map_err(map_store_err)?
                .ok_or(EngineError::NotFound)?;

            let thread_ids: Vec<String> = core
                .store()?
                .threads(true)
                .map_err(map_store_err)?
                .into_iter()
                .filter(|t| t.project_id == project_id)
                .map(|t| t.id)
                .collect();

            core.removing_projects.insert(project_id.to_owned());
            let mut woke = false;
            let stop_grace = core.stop_grace;
            for tid in &thread_ids {
                core.removing.insert(tid.clone());
                if let Some(pos) = core.wait_queue.iter().position(|id| id == tid) {
                    core.wait_queue.remove(pos);
                }
                if let Some(active) = core.running.get_mut(tid) {
                    active.stop.set();
                    active.pending_approvals.clear();
                    active.pending_questions.clear();
                    if active.stop_deadline.is_none() {
                        active.stop_deadline = Some(Instant::now() + stop_grace);
                    }
                    woke = true;
                }
            }
            if woke {
                self.wake_timer();
            }

            // Wait for every running turn of this project to finish or hit its grace deadline.
            loop {
                let mut earliest: Option<Instant> = None;
                let mut expired: Vec<(String, u64)> = Vec::new();
                let now = Instant::now();
                let mut any_running = false;
                for tid in &thread_ids {
                    if let Some(active) = core.running.get(tid) {
                        any_running = true;
                        let deadline = active
                            .stop_deadline
                            .unwrap_or_else(|| now + core.stop_grace);
                        if deadline <= now {
                            expired.push((tid.clone(), active.token));
                        } else {
                            earliest = Some(match earliest {
                                Some(cur) => cur.min(deadline),
                                None => deadline,
                            });
                        }
                    }
                }
                for (tid, token) in expired {
                    launches.extend(self.finish_turn_locked(
                        &mut core,
                        &tid,
                        token,
                        TurnEnd::Interrupted,
                    ));
                }
                if !any_running || !thread_ids.iter().any(|tid| core.running.contains_key(tid)) {
                    break;
                }
                let wait_for = earliest
                    .map(|d| d.saturating_duration_since(Instant::now()))
                    .unwrap_or(Duration::from_millis(10));
                let (guard, _) = self
                    .turn_done
                    .wait_timeout(core, wait_for)
                    .unwrap_or_else(|e| e.into_inner());
                core = guard;
            }

            for tid in &thread_ids {
                core.removing.remove(tid);
            }
            core.removing_projects.remove(project_id);

            let remove_res = core
                .store()?
                .remove_project(project_id)
                .map_err(map_store_err);
            if let Err(err) = remove_res {
                drop(core);
                for launch in launches {
                    spawn_turn(launch);
                }
                return Err(err);
            }

            let was_phone = core.phone_projects.remove(project_id) || project.phone;
            let audience = removal_audience(was_phone);
            for tid in thread_ids {
                core.fallback_titles.remove(&tid);
                core.emit_op(Op::ThreadRemove { id: tid }, audience.clone());
            }
            core.emit_op(
                Op::ProjectRemove {
                    id: project_id.to_owned(),
                },
                audience,
            );
        }

        for launch in launches {
            spawn_turn(launch);
        }
        Ok(())
    }

    pub fn set_project_phone(&self, project_id: &str, on: bool) -> Result<Project, EngineError> {
        let mut core = self.lock_core();
        if core.removing_projects.contains(project_id) {
            return Err(EngineError::NotFound);
        }
        let existing = core
            .store()?
            .project(project_id)
            .map_err(map_store_err)?
            .ok_or(EngineError::NotFound)?;

        if existing.phone == on {
            if on {
                core.phone_projects.insert(existing.id.clone());
            } else {
                core.phone_projects.remove(&existing.id);
            }
            return Ok(existing);
        }

        let threads: Vec<Thread> = core
            .store()?
            .threads(true)
            .map_err(map_store_err)?
            .into_iter()
            .filter(|t| t.project_id == project_id)
            .collect();

        if on {
            // Flush pre-existing coalesced text while `phone` is still off so devices do not
            // receive partial chunks from before they saw the thread.
            for thread in &threads {
                core.flush_coalesced_for_thread(&thread.id);
            }
            let project = core
                .store()?
                .set_project_phone(project_id, true)
                .map_err(map_store_err)?;
            core.phone_projects.insert(project.id.clone());
            let audience = Audience::All {
                project_id: Some(project.id.clone()),
            };
            core.emit_op(
                Op::ProjectUpsert {
                    project: project.clone(),
                },
                audience.clone(),
            );
            for thread in threads {
                core.emit_op(Op::ThreadUpsert { thread }, audience.clone());
            }
            Ok(project)
        } else {
            let project = core
                .store()?
                .set_project_phone(project_id, false)
                .map_err(map_store_err)?;
            core.phone_projects.remove(project_id);
            core.emit_op(
                Op::ProjectUpsert {
                    project: project.clone(),
                },
                Audience::DesktopOnly,
            );
            for thread in threads {
                core.emit_op(Op::ThreadRemove { id: thread.id }, Audience::DevicesOnly);
            }
            core.emit_op(
                Op::ProjectRemove {
                    id: project.id.clone(),
                },
                Audience::DevicesOnly,
            );
            Ok(project)
        }
    }

    pub fn create_thread(&self, new: NewThread) -> Result<Thread, EngineError> {
        self.create_thread_inner(&Caller::Desktop, new, false)
    }

    pub(crate) fn create_thread_for(
        &self,
        caller: &Caller,
        new: NewThread,
    ) -> Result<Thread, EngineError> {
        self.create_thread_inner(caller, new, true)
    }

    fn create_thread_inner(
        &self,
        caller: &Caller,
        mut new: NewThread,
        validate_access: bool,
    ) -> Result<Thread, EngineError> {
        let mut core = self.lock_core();
        if core.removing_projects.contains(&new.project_id) {
            return Err(EngineError::NotFound);
        }
        let project = core
            .store()?
            .project(&new.project_id)
            .map_err(map_store_err)?
            .ok_or(EngineError::NotFound)?;

        if let Caller::Device { id: device_id } = caller {
            if !project.phone {
                return Err(EngineError::NotFound);
            }
            if let Some(account_id) = new.account_id.as_deref()
                && !core.policy.account_on_phone(account_id)
            {
                return Err(EngineError::Forbidden(
                    "This account is not allowed on a phone.".to_owned(),
                ));
            }
            if new.access == AccessMode::Full && !core.policy.full_on_phone(device_id) {
                return Err(EngineError::Forbidden(
                    "Full access is not allowed from this device.".to_owned(),
                ));
            }
        }

        let provider = core
            .providers
            .get(&new.agent)
            .cloned()
            .ok_or(EngineError::NoProvider)?;

        let caps = provider.capabilities();

        if validate_access && !caps.access.iter().any(|offer| offer.mode == new.access) {
            return Err(EngineError::Invalid(
                "Access mode is not offered by this agent.".to_owned(),
            ));
        }

        if caps.accounts {
            let Some(account_id) = new.account_id.as_deref() else {
                return Err(EngineError::Invalid(
                    "This agent requires an account.".to_owned(),
                ));
            };
            let Some(info) = core
                .accounts
                .list(new.agent)
                .into_iter()
                .find(|account| account.id == account_id)
            else {
                return Err(EngineError::Invalid("Unknown account.".to_owned()));
            };
            new.account_name = Some(info.name);
        } else {
            if new.account_id.is_some() {
                return Err(EngineError::Invalid(
                    "This agent does not take an account.".to_owned(),
                ));
            }
            new.account_name = None;
        }

        let thread = core.store()?.create_thread(new).map_err(map_store_err)?;
        core.emit_for_project(
            &thread.project_id,
            Op::ThreadUpsert {
                thread: thread.clone(),
            },
        );
        Ok(thread)
    }

    pub(crate) fn state_get(
        &self,
        caller: &Caller,
        include_archived: bool,
    ) -> Result<StateSnapshot, EngineError> {
        let core = self.lock_core();
        let store = core.store()?;
        let mut projects = store.projects().map_err(map_store_err)?;
        let mut threads = store.threads(include_archived).map_err(map_store_err)?;
        if matches!(caller, Caller::Device { .. }) {
            projects.retain(|p| p.phone);
            let allowed_projects: HashSet<&str> = projects.iter().map(|p| p.id.as_str()).collect();
            threads.retain(|t| allowed_projects.contains(t.project_id.as_str()));
        }
        let cursor = Cursor {
            epoch: core.epoch.clone(),
            seq: core.seq,
        };
        Ok(StateSnapshot {
            projects,
            threads,
            cursor,
        })
    }

    pub(crate) fn agents_get(&self) -> Result<Vec<AgentAvailability>, EngineError> {
        let core = self.lock_core();
        let _ = core.store()?;
        let mut out = Vec::with_capacity(ALL_AGENTS.len());
        for agent in ALL_AGENTS {
            match core.providers.get(&agent) {
                Some(provider) => out.push(AgentAvailability {
                    agent,
                    available: true,
                    capabilities: provider.capabilities(),
                }),
                None => out.push(AgentAvailability {
                    agent,
                    available: false,
                    capabilities: empty_capabilities(agent),
                }),
            }
        }
        Ok(out)
    }

    pub(crate) fn accounts_get(
        &self,
        caller: &Caller,
        agent: Agent,
    ) -> Result<Vec<AccountInfo>, EngineError> {
        let (accounts, policy) = {
            let core = self.lock_core();
            let _ = core.store()?;
            (Arc::clone(&core.accounts), Arc::clone(&core.policy))
        };
        let mut list = accounts.list(agent);
        if matches!(caller, Caller::Device { .. }) {
            list.retain(|account| policy.account_on_phone(&account.id));
        }
        Ok(list)
    }

    pub(crate) fn models_get(
        &self,
        caller: &Caller,
        agent: Agent,
        account_id: Option<String>,
    ) -> Result<Vec<Model>, EngineError> {
        let cache_key = (agent, account_id.clone());
        let now = Instant::now();
        let provider = {
            let core = self.lock_core();
            let _ = core.store()?;
            if matches!(caller, Caller::Device { .. })
                && let Some(id) = account_id.as_deref()
                && !core.policy.account_on_phone(id)
            {
                return Err(EngineError::Forbidden(
                    "This account is not allowed on a phone.".to_owned(),
                ));
            }
            if let Some(cached) = core.models_cache.get(&cache_key)
                && now.saturating_duration_since(cached.fetched_at) < core.models_ttl
            {
                return Ok(cached.models.clone());
            }
            core.providers
                .get(&agent)
                .cloned()
                .ok_or(EngineError::NoProvider)?
        };

        // Call the provider outside the engine order lock so CLI probes never stall turns.
        let fetched = provider.models(account_id.as_deref());

        let mut core = self.lock_core();
        let _ = core.store()?;
        if fetched.is_empty() {
            core.models_cache.remove(&cache_key);
            return Ok(fetched);
        }
        core.models_cache.insert(
            cache_key,
            CachedModels {
                models: fetched.clone(),
                fetched_at: Instant::now(),
            },
        );
        Ok(fetched)
    }

    pub(crate) fn open_thread_for(
        &self,
        caller: &Caller,
        thread_id: &str,
        before: Option<i64>,
        limit: usize,
    ) -> Result<ThreadSnapshot, EngineError> {
        let mut core = self.lock_core();
        let thread = load_visible_thread(&core, caller, thread_id)?;

        // Flush any buffered coalesced text for this thread before capturing `cursor`, so every
        // byte present in the in-memory `items` snapshot is at or below `cursor.seq`.
        core.flush_coalesced_for_thread(thread_id);

        let fetch_limit = limit.saturating_add(1);
        let (mut items, queued) = {
            let store = core.store()?;
            let items = store
                .items(thread_id, before, fetch_limit)
                .map_err(map_store_err)?;
            let queued = store.queued(thread_id).map_err(map_store_err)?;
            (items, queued)
        };

        let more = items.len() > limit;
        if more {
            let excess = items.len() - limit;
            items.drain(..excess);
        }

        if let Some(active) = core.running.get(thread_id) {
            for item in &mut items {
                if let Some(live) = active.items.get(&item.id) {
                    *item = live.item.clone();
                }
            }
        }

        let cursor = Cursor {
            epoch: core.epoch.clone(),
            seq: core.seq,
        };
        Ok(ThreadSnapshot {
            thread,
            items,
            queued,
            more,
            cursor,
        })
    }

    pub fn send(&self, thread_id: &str, message: NewMessage) -> Result<Sent, EngineError> {
        self.send_inner(&Caller::Desktop, thread_id, message, false, false)
    }

    pub(crate) fn send_for(
        &self,
        caller: &Caller,
        thread_id: &str,
        message: NewMessage,
    ) -> Result<Sent, EngineError> {
        self.send_inner(caller, thread_id, message, true, true)
    }

    fn send_inner(
        &self,
        caller: &Caller,
        thread_id: &str,
        mut message: NewMessage,
        validate_access: bool,
        set_device_from_caller: bool,
    ) -> Result<Sent, EngineError> {
        if message.id.trim().is_empty() {
            return Err(EngineError::Invalid(
                "Message id must not be empty.".to_owned(),
            ));
        }

        let (sent, launch) = {
            let mut core = self.lock_core();
            let mut thread = load_visible_thread(&core, caller, thread_id)?;

            if let Caller::Device { id: device_id } = caller {
                if let Some(account_id) = thread.account_id.as_deref()
                    && !core.policy.account_on_phone(account_id)
                {
                    return Err(EngineError::Forbidden(
                        "This account is not allowed on a phone.".to_owned(),
                    ));
                }
                let effective_access = message
                    .options
                    .as_ref()
                    .map_or(thread.access, |opts| opts.access);
                if effective_access == AccessMode::Full && !core.policy.full_on_phone(device_id) {
                    return Err(EngineError::Forbidden(
                        "Full access is not allowed from this device.".to_owned(),
                    ));
                }
                if set_device_from_caller {
                    message.device = Some(device_id.clone());
                }
            } else if set_device_from_caller {
                message.device = None;
            }

            // Duplicate id check before mutating anything.
            if let Some(existing) = core.store()?.message(&message.id).map_err(map_store_err)? {
                if existing.thread_id != thread_id {
                    return Err(EngineError::Invalid(
                        "Message id already belongs to another thread.".to_owned(),
                    ));
                }
                let queued = existing.state == MessageState::Queued;
                return Ok(Sent {
                    message: existing,
                    queued,
                });
            }

            let provider = core
                .providers
                .get(&thread.agent)
                .cloned()
                .ok_or(EngineError::NoProvider)?;

            if validate_access
                && let Some(opts) = message.options.as_ref()
                && !provider
                    .capabilities()
                    .access
                    .iter()
                    .any(|offer| offer.mode == opts.access)
            {
                return Err(EngineError::Invalid(
                    "Access mode is not offered by this agent.".to_owned(),
                ));
            }

            // Validate attachment ids belong to this thread.
            {
                let store = core.store()?;
                for att_id in &message.attachments {
                    let att = store
                        .attachment(att_id)
                        .map_err(map_store_err)?
                        .ok_or_else(|| {
                            EngineError::Invalid(format!("Unknown attachment: {att_id}."))
                        })?;
                    if att.thread_id != thread_id {
                        return Err(EngineError::Invalid(format!(
                            "Attachment {att_id} does not belong to thread {thread_id}."
                        )));
                    }
                }
            }

            let options = message.options.unwrap_or_else(|| TurnOptions {
                model: thread.model.clone(),
                effort: thread.effort.clone(),
                access: thread.access,
            });
            let now = core.store()?.now();
            let to_store = Message {
                id: message.id,
                thread_id: thread_id.to_owned(),
                text: message.text,
                attachments: message.attachments,
                options,
                state: MessageState::Queued,
                item_id: None,
                device: message.device,
                created_at: now,
                started_at: None,
                ended_at: None,
            };

            let (stored_msg, inserted) = core.store()?.enqueue(to_store).map_err(map_store_err)?;
            if !inserted {
                let queued = stored_msg.state == MessageState::Queued;
                return Ok(Sent {
                    message: stored_msg,
                    queued,
                });
            }

            let already_running = core.running.contains_key(thread_id);
            let already_waiting = core.wait_queue.iter().any(|id| id == thread_id);

            if already_running || already_waiting {
                thread.updated_at = now;
                let saved = core.store()?.save_thread(&thread).map_err(map_store_err)?;
                core.emit_thread_upsert(saved);
                (
                    Sent {
                        message: stored_msg,
                        queued: true,
                    },
                    None,
                )
            } else if core.running.len() >= MAX_RUNNING {
                thread.state = ThreadState::Queued;
                thread.updated_at = now;
                let saved = core.store()?.save_thread(&thread).map_err(map_store_err)?;
                core.emit_thread_upsert(saved);
                core.wait_queue.push_back(thread_id.to_owned());
                (
                    Sent {
                        message: stored_msg,
                        queued: true,
                    },
                    None,
                )
            } else if let Some(next_msg) = take_next_allowed_queued_message(&mut core, &thread)? {
                let (started_msg, launch) =
                    start_turn_locked(&mut core, &self.self_weak, thread, next_msg)?;
                let sent = if started_msg.id == stored_msg.id {
                    Sent {
                        message: started_msg,
                        queued: false,
                    }
                } else {
                    Sent {
                        message: stored_msg,
                        queued: true,
                    }
                };
                (sent, launch)
            } else {
                let current_msg = core
                    .store()?
                    .message(&stored_msg.id)
                    .map_err(map_store_err)?
                    .unwrap_or(stored_msg);
                (
                    Sent {
                        message: current_msg,
                        queued: false,
                    },
                    None,
                )
            }
        };

        if let Some(launch) = launch {
            spawn_turn(launch);
        }
        Ok(sent)
    }

    pub fn stop(&self, thread_id: &str) -> Result<(), EngineError> {
        self.stop_for(&Caller::Desktop, thread_id)
    }

    pub(crate) fn stop_for(&self, caller: &Caller, thread_id: &str) -> Result<(), EngineError> {
        let mut wake = false;
        {
            let mut core = self.lock_core();
            let mut thread = load_visible_thread(&core, caller, thread_id)?;

            let stop_grace = core.stop_grace;
            if let Some(active) = core.running.get_mut(thread_id) {
                active.stop.set();
                active.pending_approvals.clear();
                active.pending_questions.clear();
                if active.stop_deadline.is_none() {
                    active.stop_deadline = Some(Instant::now() + stop_grace);
                }
                wake = true;
            } else if let Some(pos) = core.wait_queue.iter().position(|id| id == thread_id) {
                core.wait_queue.remove(pos);
                thread.state = ThreadState::Idle;
                thread.updated_at = core.store()?.now();
                let saved = core.store()?.save_thread(&thread).map_err(map_store_err)?;
                core.emit_thread_upsert(saved);
            }
        }
        if wake {
            self.wake_timer();
        }
        Ok(())
    }

    pub fn resume(&self, thread_id: &str) -> Result<(), EngineError> {
        self.resume_for(&Caller::Desktop, thread_id)
    }

    pub(crate) fn resume_for(&self, caller: &Caller, thread_id: &str) -> Result<(), EngineError> {
        let launch = {
            let mut core = self.lock_core();
            let mut thread = load_visible_thread(&core, caller, thread_id)?;

            if core.running.contains_key(thread_id)
                || core.wait_queue.iter().any(|id| id == thread_id)
            {
                return Ok(());
            }

            let Some(next_msg) = take_next_allowed_queued_message(&mut core, &thread)? else {
                return Ok(());
            };

            if !core.providers.contains_key(&thread.agent) {
                return Err(EngineError::NoProvider);
            }

            if core.running.len() >= MAX_RUNNING {
                thread.state = ThreadState::Queued;
                thread.updated_at = core.store()?.now();
                let saved = core.store()?.save_thread(&thread).map_err(map_store_err)?;
                core.emit_thread_upsert(saved);
                core.wait_queue.push_back(thread_id.to_owned());
                None
            } else {
                let (_, launch) = start_turn_locked(&mut core, &self.self_weak, thread, next_msg)?;
                launch
            }
        };

        if let Some(launch) = launch {
            spawn_turn(launch);
        }
        Ok(())
    }

    pub fn answer_approval(
        &self,
        thread_id: &str,
        item_id: &str,
        choice: ApprovalChoice,
    ) -> Result<(), EngineError> {
        self.answer_approval_for(&Caller::Desktop, thread_id, item_id, choice)
    }

    pub(crate) fn answer_approval_for(
        &self,
        caller: &Caller,
        thread_id: &str,
        item_id: &str,
        choice: ApprovalChoice,
    ) -> Result<(), EngineError> {
        let mut core = self.lock_core();
        let mut thread = load_visible_thread(&core, caller, thread_id)?;

        let option_id = {
            let active = core.running.get(thread_id).ok_or(EngineError::NotWaiting)?;
            if !active.pending_approvals.contains_key(item_id) {
                return Err(EngineError::NotWaiting);
            }
            let live = active.items.get(item_id).ok_or(EngineError::NotWaiting)?;
            match &live.item.kind {
                ItemKind::Approval { options, .. } => options
                    .iter()
                    .find(|o| o.choice == choice)
                    .map(|o| o.id.clone())
                    .ok_or_else(|| {
                        EngineError::Invalid(
                            "Approval choice is not one of the offered options.".to_owned(),
                        )
                    })?,
                _ => return Err(EngineError::NotWaiting),
            }
        };

        let (reply, updated_item, next_state) = {
            let active = core
                .running
                .get_mut(thread_id)
                .ok_or(EngineError::NotWaiting)?;
            let reply = active
                .pending_approvals
                .remove(item_id)
                .ok_or(EngineError::NotWaiting)?;
            let live = active
                .items
                .get_mut(item_id)
                .ok_or(EngineError::NotWaiting)?;
            if let ItemKind::Approval { decision, .. } = &mut live.item.kind {
                *decision = Some(choice);
            }
            live.item.status = ItemStatus::Completed;
            live.dirty_since = None;
            let item = live.item.clone();
            let next_state = active_thread_state(active);
            (reply, item, next_state)
        };

        let saved_item = core
            .store()?
            .save_item(&updated_item)
            .map_err(map_store_err)?;
        if let Some(live) = core
            .running
            .get_mut(thread_id)
            .and_then(|a| a.items.get_mut(item_id))
        {
            live.item = saved_item.clone();
        }
        core.emit_for_project(&thread.project_id, Op::ItemUpsert { item: saved_item });

        thread.state = next_state;
        thread.updated_at = core.store()?.now();
        let saved_thread = core.store()?.save_thread(&thread).map_err(map_store_err)?;
        if let Some(active) = core.running.get_mut(thread_id) {
            active.thread = saved_thread.clone();
        }
        core.emit_thread_upsert(saved_thread);

        reply.send(ApprovalAnswer { option_id, choice });
        Ok(())
    }

    pub fn answer_question(
        &self,
        thread_id: &str,
        item_id: &str,
        answer: &str,
    ) -> Result<(), EngineError> {
        self.answer_question_for(&Caller::Desktop, thread_id, item_id, answer)
    }

    pub(crate) fn answer_question_for(
        &self,
        caller: &Caller,
        thread_id: &str,
        item_id: &str,
        answer: &str,
    ) -> Result<(), EngineError> {
        let mut core = self.lock_core();
        let mut thread = load_visible_thread(&core, caller, thread_id)?;

        let (reply, updated_item, next_state) = {
            let active = core
                .running
                .get_mut(thread_id)
                .ok_or(EngineError::NotWaiting)?;
            let reply = active
                .pending_questions
                .remove(item_id)
                .ok_or(EngineError::NotWaiting)?;
            let live = active
                .items
                .get_mut(item_id)
                .ok_or(EngineError::NotWaiting)?;
            if let ItemKind::Question {
                answer: ans_slot, ..
            } = &mut live.item.kind
            {
                *ans_slot = Some(answer.to_owned());
            }
            live.item.status = ItemStatus::Completed;
            live.dirty_since = None;
            let item = live.item.clone();
            let next_state = active_thread_state(active);
            (reply, item, next_state)
        };

        let saved_item = core
            .store()?
            .save_item(&updated_item)
            .map_err(map_store_err)?;
        if let Some(live) = core
            .running
            .get_mut(thread_id)
            .and_then(|a| a.items.get_mut(item_id))
        {
            live.item = saved_item.clone();
        }
        core.emit_for_project(&thread.project_id, Op::ItemUpsert { item: saved_item });

        thread.state = next_state;
        thread.updated_at = core.store()?.now();
        let saved_thread = core.store()?.save_thread(&thread).map_err(map_store_err)?;
        if let Some(active) = core.running.get_mut(thread_id) {
            active.thread = saved_thread.clone();
        }
        core.emit_thread_upsert(saved_thread);

        reply.send(answer.to_owned());
        Ok(())
    }

    pub fn remove_queued(&self, thread_id: &str, message_id: &str) -> Result<(), EngineError> {
        self.remove_queued_for(&Caller::Desktop, thread_id, message_id)
    }

    pub(crate) fn remove_queued_for(
        &self,
        caller: &Caller,
        thread_id: &str,
        message_id: &str,
    ) -> Result<(), EngineError> {
        let mut core = self.lock_core();
        let mut thread = load_visible_thread(&core, caller, thread_id)?;
        core.store()?
            .remove_queued(thread_id, message_id)
            .map_err(map_store_err)?;

        if thread.state == ThreadState::Queued
            && core
                .store()?
                .queued(thread_id)
                .map_err(map_store_err)?
                .is_empty()
        {
            if let Some(pos) = core.wait_queue.iter().position(|id| id == thread_id) {
                core.wait_queue.remove(pos);
            }
            thread.state = ThreadState::Idle;
            thread.updated_at = core.store()?.now();
            let saved = core.store()?.save_thread(&thread).map_err(map_store_err)?;
            core.emit_thread_upsert(saved);
        }
        Ok(())
    }

    pub fn update_thread(
        &self,
        thread_id: &str,
        patch: ThreadPatch,
    ) -> Result<Thread, EngineError> {
        self.update_thread_for(&Caller::Desktop, thread_id, patch)
    }

    pub(crate) fn update_thread_for(
        &self,
        caller: &Caller,
        thread_id: &str,
        patch: ThreadPatch,
    ) -> Result<Thread, EngineError> {
        let mut core = self.lock_core();
        let mut thread = load_visible_thread(&core, caller, thread_id)?;

        if let Some(title) = patch.title {
            thread.title = title;
            core.fallback_titles.remove(thread_id);
        }
        if let Some(pinned) = patch.pinned {
            thread.pinned = pinned;
        }
        if let Some(archived) = patch.archived {
            thread.archived = archived;
        }
        if let Some(unread) = patch.unread {
            thread.unread = unread;
        }
        // Leave `thread.updated_at` untouched (Rule 12).
        let saved = core.store()?.save_thread(&thread).map_err(map_store_err)?;
        if let Some(active) = core.running.get_mut(thread_id) {
            active.thread = saved.clone();
        }
        core.emit_for_project(
            &saved.project_id,
            Op::ThreadUpsert {
                thread: saved.clone(),
            },
        );
        Ok(saved)
    }

    pub fn remove_thread(&self, thread_id: &str) -> Result<(), EngineError> {
        self.remove_thread_for(&Caller::Desktop, thread_id)
    }

    pub(crate) fn remove_thread_for(
        &self,
        caller: &Caller,
        thread_id: &str,
    ) -> Result<(), EngineError> {
        let mut launches = Vec::new();
        {
            let mut core = self.lock_core();
            let thread = load_visible_thread(&core, caller, thread_id)?;
            let project_id = thread.project_id;

            core.removing.insert(thread_id.to_owned());
            if let Some(pos) = core.wait_queue.iter().position(|id| id == thread_id) {
                core.wait_queue.remove(pos);
            }

            let stop_grace = core.stop_grace;
            if let Some(active) = core.running.get_mut(thread_id) {
                active.stop.set();
                active.pending_approvals.clear();
                active.pending_questions.clear();
                if active.stop_deadline.is_none() {
                    active.stop_deadline = Some(Instant::now() + stop_grace);
                }
                self.wake_timer();
            }

            // Wait for the running turn to finish or hit its grace deadline.
            while let Some((token, deadline)) = core
                .running
                .get(thread_id)
                .map(|a| (a.token, a.stop_deadline))
            {
                let deadline = deadline.unwrap_or_else(|| Instant::now() + core.stop_grace);
                let now = Instant::now();
                if deadline <= now {
                    launches.extend(self.finish_turn_locked(
                        &mut core,
                        thread_id,
                        token,
                        TurnEnd::Interrupted,
                    ));
                    break;
                }
                let (guard, _) = self
                    .turn_done
                    .wait_timeout(core, deadline - now)
                    .unwrap_or_else(|e| e.into_inner());
                core = guard;
            }

            core.removing.remove(thread_id);
            let remove_res = core
                .store()?
                .remove_thread(thread_id)
                .map_err(map_store_err);
            if let Err(err) = remove_res {
                drop(core);
                for launch in launches {
                    spawn_turn(launch);
                }
                return Err(err);
            }
            core.fallback_titles.remove(thread_id);
            let was_phone = core.phone_projects.contains(&project_id);
            core.emit_op(
                Op::ThreadRemove {
                    id: thread_id.to_owned(),
                },
                removal_audience(was_phone),
            );
        }

        for launch in launches {
            spawn_turn(launch);
        }
        Ok(())
    }

    pub fn shutdown(&self) {
        let providers: Vec<Arc<dyn Provider>> = {
            let mut core = self.lock_core();
            if core.shutting_down {
                return;
            }
            core.shutting_down = true;
            core.wait_queue.clear();

            let stop_grace = core.stop_grace;
            let now = Instant::now();
            for active in core.running.values_mut() {
                active.stop.set();
                active.pending_approvals.clear();
                active.pending_questions.clear();
                if active.stop_deadline.is_none() {
                    active.stop_deadline = Some(now + stop_grace);
                }
            }
            self.wake_timer();

            while !core.running.is_empty() {
                let now = Instant::now();
                let expired: Vec<(String, u64)> = core
                    .running
                    .iter()
                    .filter(|(_, a)| a.stop_deadline.is_some_and(|d| d <= now))
                    .map(|(tid, a)| (tid.clone(), a.token))
                    .collect();
                for (tid, token) in expired {
                    let _ = self.finish_turn_locked(&mut core, &tid, token, TurnEnd::Interrupted);
                }
                if core.running.is_empty() {
                    break;
                }
                let earliest = core
                    .running
                    .values()
                    .filter_map(|a| a.stop_deadline)
                    .min()
                    .unwrap_or_else(|| now + core.stop_grace);
                let wait_for = earliest.saturating_duration_since(Instant::now());
                let (guard, _) = self
                    .turn_done
                    .wait_timeout(core, wait_for)
                    .unwrap_or_else(|e| e.into_inner());
                core = guard;
            }

            unique_providers(&core.providers)
        };

        for provider in providers {
            provider.shutdown();
        }

        let (store, timer_thread) = {
            let mut core = self.lock_core();
            for sub in core.subscribers.drain(..) {
                sub.close_stopped(false);
            }
            (core.store.take(), core.timer_thread.take())
        };
        self.wake_timer();
        if let Some(handle) = timer_thread {
            let _ = handle.join();
        }
        drop(store);
    }

    fn lock_core(&self) -> MutexGuard<'_, Core> {
        self.core.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn wake_timer(&self) {
        let (lock, cv) = &*self.timer_notify;
        let mut generation = lock.lock().unwrap_or_else(|e| e.into_inner());
        *generation = generation.wrapping_add(1);
        cv.notify_all();
    }

    fn handle_event(&self, thread_id: &str, token: u64, event: ProviderEvent) {
        let mut wake = false;
        let mut launches = Vec::new();
        {
            let mut core = self.lock_core();
            if core.shutting_down
                || !core
                    .running
                    .get(thread_id)
                    .is_some_and(|active| active.token == token)
            {
                return;
            }
            if core.store.is_none() {
                return;
            }

            match event {
                ProviderEvent::NativeId(native_id) => {
                    let mut thread = match core.store.as_ref().unwrap().thread(thread_id) {
                        Ok(Some(t)) => t,
                        Ok(None) => return,
                        Err(_) => {
                            launches.extend(
                                self.fail_turn_for_store_error_locked(&mut core, thread_id, token),
                            );
                            drop(core);
                            for launch in launches {
                                spawn_turn(launch);
                            }
                            return;
                        }
                    };
                    if thread.native_id.as_deref() != Some(native_id.as_str()) {
                        thread.native_id = Some(native_id);
                        match core.store.as_ref().unwrap().save_thread(&thread) {
                            Ok(saved) => {
                                if let Some(active) = core.running.get_mut(thread_id) {
                                    active.thread = saved.clone();
                                }
                                core.emit_thread_upsert(saved);
                            }
                            Err(_) => {
                                launches.extend(
                                    self.fail_turn_for_store_error_locked(
                                        &mut core, thread_id, token,
                                    ),
                                );
                            }
                        }
                    }
                }
                ProviderEvent::Title(title) => {
                    if title.is_empty() {
                        return;
                    }
                    let mut thread = match core.store.as_ref().unwrap().thread(thread_id) {
                        Ok(Some(t)) => t,
                        Ok(None) => return,
                        Err(_) => {
                            launches.extend(
                                self.fail_turn_for_store_error_locked(&mut core, thread_id, token),
                            );
                            drop(core);
                            for launch in launches {
                                spawn_turn(launch);
                            }
                            return;
                        }
                    };
                    let can_replace =
                        thread.title.is_empty() || core.fallback_titles.contains(thread_id);
                    if can_replace {
                        core.fallback_titles.remove(thread_id);
                        if thread.title != title {
                            thread.title = title;
                            match core.store.as_ref().unwrap().save_thread(&thread) {
                                Ok(saved) => {
                                    if let Some(active) = core.running.get_mut(thread_id) {
                                        active.thread = saved.clone();
                                    }
                                    core.emit_thread_upsert(saved);
                                }
                                Err(_) => {
                                    launches.extend(self.fail_turn_for_store_error_locked(
                                        &mut core, thread_id, token,
                                    ));
                                }
                            }
                        }
                    }
                }
                ProviderEvent::Started { key, kind } => {
                    let (turn, project_id) = {
                        let active = &core.running[thread_id];
                        (active.turn, active.project_id.clone())
                    };
                    let kind = cap_item_kind(kind);
                    let item = match core.store.as_ref().unwrap().append_item(
                        thread_id,
                        turn,
                        kind,
                        ItemStatus::InProgress,
                    ) {
                        Ok(item) => item,
                        Err(_) => {
                            launches.extend(
                                self.fail_turn_for_store_error_locked(&mut core, thread_id, token),
                            );
                            drop(core);
                            for launch in launches {
                                spawn_turn(launch);
                            }
                            return;
                        }
                    };
                    let active = core.running.get_mut(thread_id).unwrap();
                    active.keys.insert(key, item.id.clone());
                    active.item_order.push(item.id.clone());
                    active.items.insert(
                        item.id.clone(),
                        LiveItem {
                            item: item.clone(),
                            dirty_since: None,
                            coalesce: CoalesceState::default(),
                        },
                    );
                    core.emit_for_project(&project_id, Op::ItemUpsert { item });
                }
                ProviderEvent::Updated { key, kind, status } => {
                    let kind = cap_item_kind(kind);
                    let (updated_item, project_id) = {
                        let active = core.running.get_mut(thread_id).unwrap();
                        let project_id = active.project_id.clone();
                        let Some(item_id) = active.keys.get(&key).cloned() else {
                            return;
                        };
                        let Some(live) = active.items.get_mut(&item_id) else {
                            return;
                        };
                        live.item.kind = kind;
                        live.item.status = status;
                        live.dirty_since = None;
                        (live.item.clone(), project_id)
                    };
                    match core.store.as_ref().unwrap().save_item(&updated_item) {
                        Ok(saved) => {
                            if let Some(live) = core
                                .running
                                .get_mut(thread_id)
                                .and_then(|a| a.items.get_mut(&saved.id))
                            {
                                live.item = saved.clone();
                            }
                            core.emit_for_project(&project_id, Op::ItemUpsert { item: saved });
                        }
                        Err(_) => {
                            launches.extend(
                                self.fail_turn_for_store_error_locked(&mut core, thread_id, token),
                            );
                        }
                    }
                }
                ProviderEvent::Append { key, field, chunk } => {
                    let flush_every = core.flush_every;
                    let coalesce = core.coalesce;
                    let now = Instant::now();

                    let Some(item_id) = core
                        .running
                        .get(thread_id)
                        .and_then(|a| a.keys.get(&key))
                        .cloned()
                    else {
                        return;
                    };

                    // Keep order across items within the same thread.
                    core.flush_coalesced_other_items(thread_id, &item_id);

                    let (emitted, flush_item, project_id) = {
                        let active = core.running.get_mut(thread_id).unwrap();
                        let project_id = active.project_id.clone();
                        let Some(live) = active.items.get_mut(&item_id) else {
                            return;
                        };
                        let (emitted, changed) = match (field, &mut live.item.kind) {
                            (
                                AppendField::Text,
                                ItemKind::AssistantMessage { text, truncated }
                                | ItemKind::Reasoning { text, truncated },
                            ) => append_capped(text, truncated, &chunk, MAX_TEXT),
                            (
                                AppendField::Output,
                                ItemKind::ToolCall {
                                    output, truncated, ..
                                },
                            ) => {
                                let buf = output.get_or_insert_with(String::new);
                                append_capped(buf, truncated, &chunk, MAX_OUTPUT)
                            }
                            _ => return,
                        };
                        let mut flush_item = None;
                        if changed {
                            match live.dirty_since {
                                None => {
                                    live.dirty_since = Some(now);
                                    wake = true;
                                }
                                Some(since)
                                    if now.saturating_duration_since(since) >= flush_every =>
                                {
                                    live.dirty_since = None;
                                    flush_item = Some(live.item.clone());
                                }
                                Some(_) => {}
                            }
                        }
                        (emitted, flush_item, project_id)
                    };

                    if let Some(item_to_save) = flush_item {
                        match core.store.as_ref().unwrap().save_item(&item_to_save) {
                            Ok(saved) => {
                                if let Some(live) = core
                                    .running
                                    .get_mut(thread_id)
                                    .and_then(|a| a.items.get_mut(&saved.id))
                                {
                                    live.item = saved;
                                }
                            }
                            Err(_) => {
                                launches.extend(
                                    self.fail_turn_for_store_error_locked(
                                        &mut core, thread_id, token,
                                    ),
                                );
                                drop(core);
                                for launch in launches {
                                    spawn_turn(launch);
                                }
                                return;
                            }
                        }
                    }

                    if let Some(chunk) = emitted {
                        let mut to_emit: Vec<(AppendField, String)> = Vec::new();
                        if let Some(live) = core
                            .running
                            .get_mut(thread_id)
                            .and_then(|a| a.items.get_mut(&item_id))
                        {
                            if !live.coalesce.pending_chunk.is_empty()
                                && live.coalesce.pending_field != Some(field)
                                && let Some(prev_field) = live.coalesce.pending_field.take()
                            {
                                let prev_chunk = std::mem::take(&mut live.coalesce.pending_chunk);
                                live.coalesce.flush_at = None;
                                live.coalesce.last_emit = Some(now);
                                to_emit.push((prev_field, prev_chunk));
                            }

                            if !live.coalesce.pending_chunk.is_empty() {
                                live.coalesce.pending_chunk.push_str(&chunk);
                                if live.coalesce.flush_at.is_some_and(|due| now >= due)
                                    && let Some(f) = live.coalesce.pending_field.take()
                                {
                                    let c = std::mem::take(&mut live.coalesce.pending_chunk);
                                    live.coalesce.flush_at = None;
                                    live.coalesce.last_emit = Some(now);
                                    to_emit.push((f, c));
                                }
                            } else {
                                let quiet = live.coalesce.last_emit.is_none_or(|last| {
                                    now.saturating_duration_since(last) >= coalesce
                                });
                                if quiet {
                                    live.coalesce.last_emit = Some(now);
                                    to_emit.push((field, chunk));
                                } else {
                                    let last = live.coalesce.last_emit.unwrap();
                                    live.coalesce.pending_field = Some(field);
                                    live.coalesce.pending_chunk.push_str(&chunk);
                                    live.coalesce.flush_at = Some(last + coalesce);
                                    wake = true;
                                }
                            }
                        }
                        let audience = core.project_audience(&project_id);
                        for (f, c) in to_emit {
                            core.emit_raw(
                                Op::ItemAppend {
                                    thread_id: thread_id.to_owned(),
                                    item_id: item_id.clone(),
                                    field: f,
                                    chunk: c,
                                },
                                audience.clone(),
                            );
                        }
                    }
                }
                ProviderEvent::Approval {
                    key,
                    tool,
                    detail,
                    options,
                    reply,
                } => {
                    let (turn, project_id) = {
                        let active = &core.running[thread_id];
                        (active.turn, active.project_id.clone())
                    };
                    let tool = crate::approval::visible(&tool);
                    let detail = crate::approval::visible(&detail);
                    if !crate::approval::showable(&detail) {
                        if let Some(deny) = options
                            .iter()
                            .find(|opt| opt.choice == ApprovalChoice::Deny)
                        {
                            reply.send(ApprovalAnswer {
                                option_id: deny.id.clone(),
                                choice: ApprovalChoice::Deny,
                            });
                        } else {
                            drop(reply);
                        }
                        match core.store.as_ref().unwrap().append_item(
                            thread_id,
                            turn,
                            ItemKind::Notice {
                                level: NoticeLevel::Warning,
                                code: "approval-not-shown".to_owned(),
                                text: APPROVAL_NOT_SHOWN_TEXT.to_owned(),
                            },
                            ItemStatus::Completed,
                        ) {
                            Ok(notice) => {
                                core.emit_for_project(&project_id, Op::ItemUpsert { item: notice });
                            }
                            Err(_) => {
                                launches.extend(
                                    self.fail_turn_for_store_error_locked(
                                        &mut core, thread_id, token,
                                    ),
                                );
                            }
                        }
                    } else {
                        let item =
                            match core.store.as_ref().unwrap().append_item(
                                thread_id,
                                turn,
                                ItemKind::Approval {
                                    tool,
                                    detail,
                                    options,
                                    decision: None,
                                },
                                ItemStatus::InProgress,
                            ) {
                                Ok(item) => item,
                                Err(_) => {
                                    drop(reply);
                                    launches.extend(self.fail_turn_for_store_error_locked(
                                        &mut core, thread_id, token,
                                    ));
                                    drop(core);
                                    for launch in launches {
                                        spawn_turn(launch);
                                    }
                                    return;
                                }
                            };
                        let stopped = {
                            let active = core.running.get_mut(thread_id).unwrap();
                            active.keys.insert(key, item.id.clone());
                            active.item_order.push(item.id.clone());
                            active.items.insert(
                                item.id.clone(),
                                LiveItem {
                                    item: item.clone(),
                                    dirty_since: None,
                                    coalesce: CoalesceState::default(),
                                },
                            );
                            if active.stop.is_set() {
                                true
                            } else {
                                active.pending_approvals.insert(item.id.clone(), reply);
                                false
                            }
                        };
                        core.emit_for_project(&project_id, Op::ItemUpsert { item });
                        if !stopped {
                            match core.store.as_ref().unwrap().thread(thread_id) {
                                Ok(Some(mut thread)) => {
                                    thread.state = ThreadState::WaitingApproval;
                                    thread.updated_at = core.store.as_ref().unwrap().now();
                                    match core.store.as_ref().unwrap().save_thread(&thread) {
                                        Ok(saved) => {
                                            if let Some(active) = core.running.get_mut(thread_id) {
                                                active.thread = saved.clone();
                                            }
                                            core.emit_thread_upsert(saved);
                                        }
                                        Err(_) => {
                                            launches.extend(self.fail_turn_for_store_error_locked(
                                                &mut core, thread_id, token,
                                            ));
                                        }
                                    }
                                }
                                Ok(None) => {}
                                Err(_) => {
                                    launches.extend(self.fail_turn_for_store_error_locked(
                                        &mut core, thread_id, token,
                                    ));
                                }
                            }
                        }
                    }
                }
                ProviderEvent::ApprovalWithdrawn { key } => {
                    let withdrawn = {
                        let active = core.running.get_mut(thread_id).unwrap();
                        let project_id = active.project_id.clone();
                        active.keys.get(&key).cloned().and_then(|item_id| {
                            let reply = active.pending_approvals.remove(&item_id)?;
                            drop(reply);
                            let updated_item = active.items.get_mut(&item_id).map(|live| {
                                live.item.status = ItemStatus::Cancelled;
                                live.dirty_since = None;
                                live.item.clone()
                            })?;
                            let next_state = active_thread_state(active);
                            Some((project_id, item_id, updated_item, next_state))
                        })
                    };
                    if let Some((project_id, item_id, updated_item, next_state)) = withdrawn {
                        match core.store.as_ref().unwrap().save_item(&updated_item) {
                            Ok(saved_item) => {
                                if let Some(live) = core
                                    .running
                                    .get_mut(thread_id)
                                    .and_then(|a| a.items.get_mut(&item_id))
                                {
                                    live.item = saved_item.clone();
                                }
                                core.emit_for_project(
                                    &project_id,
                                    Op::ItemUpsert { item: saved_item },
                                );
                                match core.store.as_ref().unwrap().thread(thread_id) {
                                    Ok(Some(mut thread)) => {
                                        thread.state = next_state;
                                        thread.updated_at = core.store.as_ref().unwrap().now();
                                        match core.store.as_ref().unwrap().save_thread(&thread) {
                                            Ok(saved) => {
                                                if let Some(active) =
                                                    core.running.get_mut(thread_id)
                                                {
                                                    active.thread = saved.clone();
                                                }
                                                core.emit_thread_upsert(saved);
                                            }
                                            Err(_) => {
                                                launches.extend(
                                                    self.fail_turn_for_store_error_locked(
                                                        &mut core, thread_id, token,
                                                    ),
                                                );
                                            }
                                        }
                                    }
                                    Ok(None) => {}
                                    Err(_) => {
                                        launches.extend(self.fail_turn_for_store_error_locked(
                                            &mut core, thread_id, token,
                                        ));
                                    }
                                }
                            }
                            Err(_) => {
                                launches.extend(
                                    self.fail_turn_for_store_error_locked(
                                        &mut core, thread_id, token,
                                    ),
                                );
                            }
                        }
                    }
                }
                ProviderEvent::Question {
                    key,
                    prompt,
                    choices,
                    reply,
                } => {
                    let (turn, project_id) = {
                        let active = &core.running[thread_id];
                        (active.turn, active.project_id.clone())
                    };
                    let item = match core.store.as_ref().unwrap().append_item(
                        thread_id,
                        turn,
                        ItemKind::Question {
                            prompt,
                            choices,
                            answer: None,
                        },
                        ItemStatus::InProgress,
                    ) {
                        Ok(item) => item,
                        Err(_) => {
                            drop(reply);
                            launches.extend(
                                self.fail_turn_for_store_error_locked(&mut core, thread_id, token),
                            );
                            drop(core);
                            for launch in launches {
                                spawn_turn(launch);
                            }
                            return;
                        }
                    };
                    let stopped = {
                        let active = core.running.get_mut(thread_id).unwrap();
                        active.keys.insert(key, item.id.clone());
                        active.item_order.push(item.id.clone());
                        active.items.insert(
                            item.id.clone(),
                            LiveItem {
                                item: item.clone(),
                                dirty_since: None,
                                coalesce: CoalesceState::default(),
                            },
                        );
                        if active.stop.is_set() {
                            true
                        } else {
                            active.pending_questions.insert(item.id.clone(), reply);
                            false
                        }
                    };
                    core.emit_for_project(&project_id, Op::ItemUpsert { item });
                    if !stopped {
                        match core.store.as_ref().unwrap().thread(thread_id) {
                            Ok(Some(mut thread)) => {
                                thread.state = ThreadState::WaitingInput;
                                thread.updated_at = core.store.as_ref().unwrap().now();
                                match core.store.as_ref().unwrap().save_thread(&thread) {
                                    Ok(saved) => {
                                        if let Some(active) = core.running.get_mut(thread_id) {
                                            active.thread = saved.clone();
                                        }
                                        core.emit_thread_upsert(saved);
                                    }
                                    Err(_) => {
                                        launches.extend(self.fail_turn_for_store_error_locked(
                                            &mut core, thread_id, token,
                                        ));
                                    }
                                }
                            }
                            Ok(None) => {}
                            Err(_) => {
                                launches.extend(
                                    self.fail_turn_for_store_error_locked(
                                        &mut core, thread_id, token,
                                    ),
                                );
                            }
                        }
                    }
                }
                ProviderEvent::Usage(usage) => {
                    if let Some(active) = core.running.get_mut(thread_id) {
                        active.usage = Some(usage);
                    }
                }
            }
        }
        for launch in launches {
            spawn_turn(launch);
        }
        if wake {
            self.wake_timer();
        }
    }

    fn fail_turn_for_store_error_locked(
        &self,
        core: &mut Core,
        thread_id: &str,
        token: u64,
    ) -> Vec<TurnLaunch> {
        if let Some(active) = core.running.get_mut(thread_id)
            && active.token == token
        {
            active.stop.set();
            active.pending_approvals.clear();
            active.pending_questions.clear();
        }
        self.finish_turn_locked(
            core,
            thread_id,
            token,
            TurnEnd::Failed(Failure {
                class: FailureClass::Unknown,
                text: STORAGE_ERROR_TEXT.to_owned(),
                resets_at: None,
            }),
        )
    }

    fn finish_turn(&self, thread_id: &str, token: u64, end: TurnEnd) {
        let launches = {
            let mut core = self.lock_core();
            self.finish_turn_locked(&mut core, thread_id, token, end)
        };
        for launch in launches {
            spawn_turn(launch);
        }
    }

    fn finish_turn_locked(
        &self,
        core: &mut Core,
        thread_id: &str,
        token: u64,
        end: TurnEnd,
    ) -> Vec<TurnLaunch> {
        if !core
            .running
            .get(thread_id)
            .is_some_and(|active| active.token == token)
        {
            return Vec::new();
        }

        // Flush any buffered coalesced text before ending the turn so order is kept.
        core.flush_coalesced_for_thread(thread_id);

        let mut active = core.running.remove(thread_id).unwrap();
        // Drop any waiting approval/question reply handles immediately.
        active.pending_approvals.clear();
        active.pending_questions.clear();

        if core.store.is_none() {
            self.turn_done.notify_all();
            return Vec::new();
        }

        let project_id = active.project_id.clone();
        let completed_turn = matches!(end, TurnEnd::Completed);
        let default_end_status = if completed_turn {
            ItemStatus::Completed
        } else {
            ItemStatus::Cancelled
        };

        // Finalize every item still InProgress; waiting approvals/questions are always cancelled.
        for item_id in &active.item_order {
            if let Some(live) = active.items.get_mut(item_id)
                && live.item.status == ItemStatus::InProgress
            {
                live.item.status = match live.item.kind {
                    ItemKind::Approval { .. } | ItemKind::Question { .. } => ItemStatus::Cancelled,
                    _ => default_end_status,
                };
                live.dirty_since = None;
                if let Ok(saved) = core.store.as_ref().unwrap().save_item(&live.item) {
                    live.item = saved.clone();
                    core.emit_for_project(&project_id, Op::ItemUpsert { item: saved });
                }
            }
        }

        // Build and store TurnSummary.
        let duration_ms =
            i64::try_from(active.started_at.elapsed().as_millis()).unwrap_or(i64::MAX);
        let mut steps: u32 = 0;
        let mut files: Vec<String> = Vec::new();
        let mut seen_files: HashSet<String> = HashSet::new();
        for item_id in &active.item_order {
            if let Some(live) = active.items.get(item_id)
                && let ItemKind::ToolCall { diffs, .. } = &live.item.kind
            {
                steps = steps.saturating_add(1);
                for diff in diffs {
                    if seen_files.insert(diff.path.clone()) {
                        files.push(diff.path.clone());
                    }
                }
            }
        }
        if let Ok(summary) = core.store.as_ref().unwrap().append_item(
            thread_id,
            active.turn,
            ItemKind::TurnSummary {
                duration_ms,
                steps,
                files,
                usage: active.usage.take(),
            },
            ItemStatus::Completed,
        ) {
            core.emit_for_project(&project_id, Op::ItemUpsert { item: summary });
        }

        // Mark message ended.
        let msg_state = match &end {
            TurnEnd::Completed => MessageState::Completed,
            TurnEnd::Failed(_) => MessageState::Failed,
            TurnEnd::Interrupted => MessageState::Interrupted,
        };
        let _ = core
            .store
            .as_ref()
            .unwrap()
            .mark_ended(&active.message_id, msg_state);

        // Add Notice(info, "stopped") on Interrupted.
        if matches!(end, TurnEnd::Interrupted)
            && let Ok(notice) = core.store.as_ref().unwrap().append_item(
                thread_id,
                active.turn,
                ItemKind::Notice {
                    level: NoticeLevel::Info,
                    code: "stopped".to_owned(),
                    text: "Turn stopped.".to_owned(),
                },
                ItemStatus::Completed,
            )
        {
            core.emit_for_project(&project_id, Op::ItemUpsert { item: notice });
        }

        // Update thread state and activity time. Fall back to in-memory thread snapshot if the
        // store is failing so subscribers still observe the Failed state.
        let thread_opt = match core.store.as_ref().unwrap().thread(thread_id) {
            Ok(Some(t)) => Some(t),
            Ok(None) => None,
            Err(_) => Some(active.thread.clone()),
        };
        if let Some(mut thread) = thread_opt {
            match &end {
                TurnEnd::Completed => {
                    thread.state = ThreadState::Idle;
                    thread.unread = true;
                    thread.error = None;
                }
                TurnEnd::Failed(failure) => {
                    thread.state = ThreadState::Failed;
                    thread.error = Some(failure.clone());
                }
                TurnEnd::Interrupted => {
                    thread.state = ThreadState::Idle;
                    thread.error = None;
                }
            }
            thread.updated_at = core.store.as_ref().unwrap().now();
            match core.store.as_ref().unwrap().save_thread(&thread) {
                Ok(saved) => {
                    core.emit_thread_upsert(saved);
                }
                Err(_) => {
                    core.emit_for_project(&project_id, Op::ThreadUpsert { thread });
                }
            }
        }

        self.turn_done.notify_all();

        let mut launches = Vec::new();
        if core.shutting_down {
            return launches;
        }

        // Rule 7: after a completed turn, this thread's next queued message runs automatically.
        if completed_turn
            && !core.removing.contains(thread_id)
            && let Ok(queued) = core.store.as_ref().unwrap().queued(thread_id)
            && !queued.is_empty()
        {
            if core.wait_queue.is_empty() && core.running.len() < MAX_RUNNING {
                if let Ok(Some(thread)) = core.store.as_ref().unwrap().thread(thread_id)
                    && let Ok(Some(next_msg)) = take_next_allowed_queued_message(core, &thread)
                    && let Ok((_, Some(launch))) =
                        start_turn_locked(core, &self.self_weak, thread, next_msg)
                {
                    launches.push(launch);
                }
            } else if let Ok(Some(mut thread)) = core.store.as_ref().unwrap().thread(thread_id) {
                thread.state = ThreadState::Queued;
                thread.updated_at = core.store.as_ref().unwrap().now();
                if let Ok(saved) = core.store.as_ref().unwrap().save_thread(&thread) {
                    core.emit_thread_upsert(saved);
                }
                if !core.wait_queue.iter().any(|id| id == thread_id) {
                    core.wait_queue.push_back(thread_id.to_owned());
                }
            }
        }

        // Start waiting threads oldest-first while slots remain free.
        while core.running.len() < MAX_RUNNING {
            let Some(next_tid) = core.wait_queue.pop_front() else {
                break;
            };
            if core.removing.contains(&next_tid) || core.running.contains_key(&next_tid) {
                continue;
            }
            let Ok(Some(mut thread)) = core.store.as_ref().unwrap().thread(&next_tid) else {
                continue;
            };
            match take_next_allowed_queued_message(core, &thread) {
                Ok(Some(next_msg)) => {
                    if let Ok((_, Some(launch))) =
                        start_turn_locked(core, &self.self_weak, thread, next_msg)
                    {
                        launches.push(launch);
                    }
                }
                Ok(None) => {
                    if thread.state == ThreadState::Queued {
                        thread.state = ThreadState::Idle;
                        thread.updated_at = core.store.as_ref().unwrap().now();
                        if let Ok(saved) = core.store.as_ref().unwrap().save_thread(&thread) {
                            core.emit_thread_upsert(saved);
                        }
                    }
                }
                Err(_) => {}
            }
        }

        launches
    }

    fn tick_maintenance(&self) -> (bool, Option<Instant>, Vec<TurnLaunch>) {
        let mut core = self.lock_core();
        if core.shutting_down || core.store.is_none() {
            return (true, None, Vec::new());
        }

        let now = Instant::now();
        let flush_every = core.flush_every;

        // 1. Flush any coalesced ItemAppend whose coalesce window elapsed.
        core.flush_due_coalesced(now);

        // 2. Flush any streaming item whose dirty_since + flush_every has elapsed.
        let mut to_flush: Vec<(String, u64, String, Item)> = Vec::new();
        for (tid, active) in core.running.iter_mut() {
            for (item_id, live) in active.items.iter_mut() {
                if let Some(since) = live.dirty_since
                    && now.saturating_duration_since(since) >= flush_every
                {
                    live.dirty_since = None;
                    to_flush.push((
                        tid.clone(),
                        active.token,
                        item_id.clone(),
                        live.item.clone(),
                    ));
                }
            }
        }
        let mut store_failed: Vec<(String, u64)> = Vec::new();
        for (tid, token, item_id, item) in to_flush {
            match core.store.as_ref().unwrap().save_item(&item) {
                Ok(saved) => {
                    if let Some(live) = core
                        .running
                        .get_mut(&tid)
                        .and_then(|a| a.items.get_mut(&item_id))
                    {
                        live.item = saved;
                    }
                }
                Err(_) => {
                    store_failed.push((tid, token));
                }
            }
        }

        let mut launches = Vec::new();
        for (tid, token) in store_failed {
            launches.extend(self.fail_turn_for_store_error_locked(&mut core, &tid, token));
        }

        // 3. End any stopped turn whose stop_deadline has elapsed.
        let expired: Vec<(String, u64)> = core
            .running
            .iter()
            .filter(|(_, active)| active.stop_deadline.is_some_and(|d| d <= now))
            .map(|(tid, active)| (tid.clone(), active.token))
            .collect();
        for (tid, token) in expired {
            launches.extend(self.finish_turn_locked(&mut core, &tid, token, TurnEnd::Interrupted));
        }

        // 4. Compute the earliest remaining deadline across dirty items, coalescing buffers,
        //    and stopping turns.
        let mut next_deadline: Option<Instant> = None;
        for active in core.running.values() {
            if let Some(deadline) = active.stop_deadline {
                next_deadline = min_deadline(next_deadline, deadline);
            }
            for live in active.items.values() {
                if let Some(since) = live.dirty_since {
                    next_deadline = min_deadline(next_deadline, since + flush_every);
                }
                if let Some(flush_at) = live.coalesce.flush_at {
                    next_deadline = min_deadline(next_deadline, flush_at);
                }
            }
        }

        (false, next_deadline, launches)
    }
}

struct TurnSink {
    engine: Weak<Engine>,
    thread_id: String,
    token: u64,
}

impl Sink for TurnSink {
    fn event(&self, event: ProviderEvent) {
        if let Some(engine) = self.engine.upgrade() {
            engine.handle_event(&self.thread_id, self.token, event);
        }
    }
}

struct PanicGuard {
    engine: Weak<Engine>,
    thread_id: String,
    token: u64,
    armed: bool,
}

impl Drop for PanicGuard {
    fn drop(&mut self) {
        if self.armed
            && let Some(engine) = self.engine.upgrade()
        {
            engine.finish_turn(
                &self.thread_id,
                self.token,
                TurnEnd::Failed(Failure {
                    class: FailureClass::Provider,
                    text: "Provider panicked while running turn".to_owned(),
                    resets_at: None,
                }),
            );
        }
    }
}

fn spawn_turn(launch: TurnLaunch) {
    let TurnLaunch {
        engine,
        provider,
        thread_id,
        token,
        request,
        stop,
    } = launch;
    let thread_name = format!("relay-turn-{token}");
    let fallback_engine = engine.clone();
    let fallback_tid = thread_id.clone();

    let spawn_res = thread::Builder::new().name(thread_name).spawn(move || {
        let mut guard = PanicGuard {
            engine: engine.clone(),
            thread_id: thread_id.clone(),
            token,
            armed: true,
        };
        // Bind `request` after `guard` so its `OpenAccount` guard drops before `PanicGuard::drop`
        // notifies the engine if the provider panics.
        let request = request;
        let sink = TurnSink {
            engine: engine.clone(),
            thread_id: thread_id.clone(),
            token,
        };
        let end = provider.run_turn(&request, &sink, &stop);
        drop(request);
        guard.armed = false;
        if let Some(engine) = engine.upgrade() {
            engine.finish_turn(&thread_id, token, end);
        }
    });

    if let Err(err) = spawn_res
        && let Some(engine) = fallback_engine.upgrade()
    {
        engine.finish_turn(
            &fallback_tid,
            token,
            TurnEnd::Failed(Failure {
                class: FailureClass::Provider,
                text: format!("Failed to start turn worker thread: {err}"),
                resets_at: None,
            }),
        );
    }
}

fn timer_loop(engine_weak: Weak<Engine>, notify: Arc<(Mutex<u64>, Condvar)>) {
    let mut next_deadline: Option<Instant> = None;
    let mut observed_gen = 0u64;
    loop {
        {
            let (lock, cv) = &*notify;
            let gen_guard = lock.lock().unwrap_or_else(|e| e.into_inner());
            if *gen_guard == observed_gen {
                match next_deadline {
                    Some(deadline) => {
                        if let Some(wait_for) = deadline.checked_duration_since(Instant::now()) {
                            drop(cv.wait_timeout(gen_guard, wait_for));
                        }
                    }
                    None => {
                        drop(cv.wait(gen_guard));
                    }
                }
            }
        }

        observed_gen = *notify.0.lock().unwrap_or_else(|e| e.into_inner());
        let Some(engine) = engine_weak.upgrade() else {
            return;
        };
        let (stop_loop, deadline, launches) = engine.tick_maintenance();
        // Drop the strong Engine reference BEFORE sleeping so dropping the caller's Arc<Engine>
        // can immediately tear down the engine without being kept alive by this timer thread.
        drop(engine);

        for launch in launches {
            spawn_turn(launch);
        }
        if stop_loop {
            return;
        }
        next_deadline = deadline;
    }
}

fn load_visible_thread(
    core: &Core,
    caller: &Caller,
    thread_id: &str,
) -> Result<Thread, EngineError> {
    if core.removing.contains(thread_id) {
        return Err(EngineError::NotFound);
    }
    let thread = core
        .store()?
        .thread(thread_id)
        .map_err(map_store_err)?
        .ok_or(EngineError::NotFound)?;
    if matches!(caller, Caller::Device { .. }) {
        let visible = core
            .store()?
            .project(&thread.project_id)
            .map_err(map_store_err)?
            .is_some_and(|p| p.phone);
        if !visible {
            return Err(EngineError::NotFound);
        }
    }
    Ok(thread)
}

fn is_queued_message_allowed(
    core: &Core,
    thread: &Thread,
    message: &Message,
) -> Result<bool, EngineError> {
    let Some(device_id) = message.device.as_deref() else {
        return Ok(true);
    };
    let phone_on = core
        .store()?
        .project(&thread.project_id)
        .map_err(map_store_err)?
        .is_some_and(|p| p.phone);
    if !phone_on {
        return Ok(false);
    }
    if let Some(account_id) = thread.account_id.as_deref()
        && !core.policy.account_on_phone(account_id)
    {
        return Ok(false);
    }
    if message.options.access == AccessMode::Full && !core.policy.full_on_phone(device_id) {
        return Ok(false);
    }
    Ok(true)
}

fn reject_queued_message(
    core: &mut Core,
    thread: &Thread,
    message: &Message,
) -> Result<(), EngineError> {
    core.store()?
        .mark_ended(&message.id, MessageState::Failed)
        .map_err(map_store_err)?;
    let notice = core
        .store()?
        .append_item(
            &thread.id,
            thread.turn,
            ItemKind::Notice {
                level: NoticeLevel::Warning,
                code: "not-allowed".to_owned(),
                text: "Queued message was not allowed to run.".to_owned(),
            },
            ItemStatus::Completed,
        )
        .map_err(map_store_err)?;
    core.emit_for_project(&thread.project_id, Op::ItemUpsert { item: notice });
    Ok(())
}

fn take_next_allowed_queued_message(
    core: &mut Core,
    thread: &Thread,
) -> Result<Option<Message>, EngineError> {
    let queued = core.store()?.queued(&thread.id).map_err(map_store_err)?;
    for msg in queued {
        if is_queued_message_allowed(core, thread, &msg)? {
            return Ok(Some(msg));
        }
        reject_queued_message(core, thread, &msg)?;
    }
    Ok(None)
}

fn fail_turn_start_locked(
    core: &mut Core,
    mut thread: Thread,
    message_id: &str,
    failure: Failure,
) -> Option<Message> {
    thread.state = ThreadState::Failed;
    thread.error = Some(failure);
    let project_id = thread.project_id.clone();
    let mut ended_msg = None;
    if let Ok(store) = core.store() {
        thread.updated_at = store.now();
        ended_msg = store.mark_ended(message_id, MessageState::Failed).ok();
        match store.save_thread(&thread) {
            Ok(saved) => {
                core.emit_for_project(&project_id, Op::ThreadUpsert { thread: saved });
            }
            Err(_) => {
                core.emit_for_project(&project_id, Op::ThreadUpsert { thread });
            }
        }
    }
    ended_msg
}

fn start_turn_locked(
    core: &mut Core,
    engine_weak: &Weak<Engine>,
    mut thread: Thread,
    message: Message,
) -> Result<(Message, Option<TurnLaunch>), EngineError> {
    let provider = core
        .providers
        .get(&thread.agent)
        .cloned()
        .ok_or(EngineError::NoProvider)?;

    let (folder, files) = {
        let store = core.store()?;
        let project = store
            .project(&thread.project_id)
            .map_err(map_store_err)?
            .ok_or(EngineError::NotFound)?;

        let mut files = Vec::with_capacity(message.attachments.len());
        for att_id in &message.attachments {
            let att = store
                .attachment(att_id)
                .map_err(map_store_err)?
                .ok_or(EngineError::NotFound)?;
            let path = store.attachment_path(att_id).map_err(map_store_err)?;
            files.push(TurnFile {
                path,
                name: att.name,
                mime: att.mime,
            });
        }
        (PathBuf::from(project.path), files)
    };

    let now = core.store()?.now();
    let is_first_turn = thread.turn == 0;
    thread.turn += 1;
    if is_first_turn && thread.title.is_empty() {
        let title = fallback_title(&message.text);
        if !title.is_empty() {
            thread.title = title;
            core.fallback_titles.insert(thread.id.clone());
        }
    }
    thread.error = None;
    thread.state = ThreadState::Running;
    thread.model = message.options.model.clone();
    thread.effort = message.options.effort.clone();
    thread.access = message.options.access;
    thread.updated_at = now;

    let saved_thread = core.store()?.save_thread(&thread).map_err(map_store_err)?;
    core.emit_for_project(
        &saved_thread.project_id,
        Op::ThreadUpsert {
            thread: saved_thread.clone(),
        },
    );

    let start_result: Result<Message, EngineError> = (|| {
        let user_item = core
            .store()?
            .append_item(
                &saved_thread.id,
                saved_thread.turn,
                ItemKind::UserMessage {
                    text: message.text.clone(),
                    attachments: message.attachments.clone(),
                    client_msg_id: Some(message.id.clone()),
                },
                ItemStatus::Completed,
            )
            .map_err(map_store_err)?;
        core.emit_for_project(
            &saved_thread.project_id,
            Op::ItemUpsert {
                item: user_item.clone(),
            },
        );

        let started_msg = core
            .store()?
            .mark_started(&message.id, &user_item.id)
            .map_err(map_store_err)?;
        Ok(started_msg)
    })();

    let started_msg = match start_result {
        Ok(msg) => msg,
        Err(err) => {
            // The thread was already saved as Running: do not leave it Running without a turn.
            fail_turn_start_locked(
                core,
                saved_thread,
                &message.id,
                Failure {
                    class: FailureClass::Unknown,
                    text: err.to_string(),
                    resets_at: None,
                },
            );
            return Err(err);
        }
    };

    let open_account = match saved_thread.account_id.as_deref() {
        Some(account_id) => match core.accounts.open(saved_thread.agent, account_id) {
            Ok(opened) => Some(Arc::new(opened)),
            Err(reason) => {
                let exists = core
                    .accounts
                    .list(saved_thread.agent)
                    .iter()
                    .any(|account| account.id == account_id);
                let failure = Failure {
                    class: if exists {
                        FailureClass::Provider
                    } else {
                        FailureClass::SignedOut
                    },
                    text: reason,
                    resets_at: None,
                };
                let ended = fail_turn_start_locked(core, saved_thread, &message.id, failure);
                return Ok((ended.unwrap_or(started_msg), None));
            }
        },
        None => None,
    };

    let token = core.next_token;
    core.next_token += 1;
    let stop = Stop::new();

    core.running.insert(
        saved_thread.id.clone(),
        ActiveTurn {
            token,
            turn: saved_thread.turn,
            project_id: saved_thread.project_id.clone(),
            thread: saved_thread.clone(),
            message_id: started_msg.id.clone(),
            started_at: Instant::now(),
            stop: stop.clone(),
            stop_deadline: None,
            keys: HashMap::new(),
            items: HashMap::new(),
            item_order: Vec::new(),
            pending_approvals: HashMap::new(),
            pending_questions: HashMap::new(),
            usage: None,
        },
    );

    let request = TurnRequest {
        thread: saved_thread.clone(),
        folder,
        message_id: started_msg.id.clone(),
        options: started_msg.options.clone(),
        text: started_msg.text.clone(),
        files,
        account: open_account,
    };

    let launch = TurnLaunch {
        engine: engine_weak.clone(),
        provider,
        thread_id: saved_thread.id,
        token,
        request,
        stop,
    };

    Ok((started_msg, Some(launch)))
}

fn active_thread_state(active: &ActiveTurn) -> ThreadState {
    if !active.pending_approvals.is_empty() {
        ThreadState::WaitingApproval
    } else if !active.pending_questions.is_empty() {
        ThreadState::WaitingInput
    } else {
        ThreadState::Running
    }
}

fn empty_capabilities(agent: Agent) -> Capabilities {
    Capabilities {
        agent,
        access: Vec::new(),
        images: false,
        questions: false,
        interrupt: false,
        steer: false,
        resume: false,
        import: false,
        accounts: false,
    }
}

fn op_thread_id(op: &Op) -> Option<&str> {
    match op {
        Op::ThreadUpsert { thread } => Some(thread.id.as_str()),
        Op::ThreadRemove { id } => Some(id.as_str()),
        Op::ItemUpsert { item } => Some(item.thread_id.as_str()),
        Op::ItemAppend { thread_id, .. } | Op::ItemRemove { thread_id, .. } => {
            Some(thread_id.as_str())
        }
        Op::ProjectUpsert { .. } | Op::ProjectRemove { .. } => None,
    }
}

fn removal_audience(was_phone: bool) -> Audience {
    if was_phone {
        Audience::All { project_id: None }
    } else {
        Audience::DesktopOnly
    }
}

fn min_deadline(current: Option<Instant>, candidate: Instant) -> Option<Instant> {
    Some(match current {
        Some(cur) => cur.min(candidate),
        None => candidate,
    })
}

fn append_capped(
    buf: &mut String,
    truncated: &mut bool,
    chunk: &str,
    max: usize,
) -> (Option<String>, bool) {
    if chunk.is_empty() || *truncated {
        return (None, false);
    }
    if buf.len() >= max {
        *truncated = true;
        return (None, true);
    }
    let remaining = max - buf.len();
    if chunk.len() <= remaining {
        buf.push_str(chunk);
        (Some(chunk.to_owned()), true)
    } else {
        let (kept, _) = capped(chunk, remaining);
        *truncated = true;
        if kept.is_empty() {
            (None, true)
        } else {
            buf.push_str(&kept);
            (Some(kept), true)
        }
    }
}

fn cap_item_kind(mut kind: ItemKind) -> ItemKind {
    match &mut kind {
        ItemKind::AssistantMessage { text, truncated }
        | ItemKind::Reasoning { text, truncated } => {
            if text.len() > MAX_TEXT {
                let (cut, was_cut) = capped(text, MAX_TEXT);
                if was_cut {
                    *text = cut;
                    *truncated = true;
                }
            }
        }
        ItemKind::ToolCall {
            output, truncated, ..
        } => {
            if let Some(out) = output
                && out.len() > MAX_OUTPUT
            {
                let (cut, was_cut) = capped(out, MAX_OUTPUT);
                if was_cut {
                    *out = cut;
                    *truncated = true;
                }
            }
        }
        _ => {}
    }
    kind
}

fn unique_providers(map: &HashMap<Agent, Arc<dyn Provider>>) -> Vec<Arc<dyn Provider>> {
    let mut seen: HashSet<*const ()> = HashSet::new();
    let mut out = Vec::new();
    for provider in map.values() {
        let ptr = Arc::as_ptr(provider) as *const ();
        if seen.insert(ptr) {
            out.push(Arc::clone(provider));
        }
    }
    out
}

fn map_store_err(err: StoreError) -> EngineError {
    match err {
        StoreError::NotFound(_) => EngineError::NotFound,
        other => EngineError::Store(other),
    }
}

/// First non-empty line of a turn's message, trimmed and cut to at most 80 characters on a word
/// boundary where possible.
fn fallback_title(text: &str) -> String {
    let Some(line) = text.lines().map(str::trim).find(|line| !line.is_empty()) else {
        return String::new();
    };
    let Some((cut_byte, next_char)) = line.char_indices().nth(MAX_AUTO_TITLE_CHARS) else {
        return line.to_owned();
    };
    let prefix = &line[..cut_byte];
    if next_char.is_whitespace() {
        return prefix.trim_end().to_owned();
    }
    if let Some(ws_idx) = prefix.rfind(char::is_whitespace) {
        let trimmed = prefix[..ws_idx].trim_end();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    prefix.trim_end().to_owned()
}
