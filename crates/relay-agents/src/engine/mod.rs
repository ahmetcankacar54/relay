//! Core session engine: owns threads, runs turns through providers, serializes store writes and
//! live operations in one order, handles approvals, queueing, stopping, recovery, caller policy,
//! replay, coalescing and shutdown.

mod activity;
mod agents;
mod answers;
mod attachments;
mod coalesce;
mod commands;
mod commit;
mod continuation;
mod delegation;
mod desk;
mod events;
mod external;
mod limits;
mod messages;
mod old_remote;
mod phone;
mod projects;
mod restore;
mod subscriptions;
mod threads;
mod turns;
mod worktrees;

use std::collections::{HashMap, HashSet, VecDeque};
use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::model::{
    AccessMode, Agent, Caller, Capabilities, Cursor, Envelope, Item, Message, Project, Thread,
    TurnOptions, new_id,
};
use crate::provider::{Provider, TurnEnd};
use crate::store::{Store, StoreError};

pub use crate::accounts::RelayAccounts;
pub use crate::external::{EXTERNAL_PER_AGENT, EXTERNAL_WAIT, IMPORT_MESSAGES};
pub use crate::model::AccountInfo;
pub use crate::provider::{Accounts, NoAccounts, OpenAccount};
pub use crate::store::NewThread;
pub use activity::{Activity, ActivityListener};
pub use attachments::{
    ATTACHMENT_SWEEP_EVERY, MAX_ATTACHMENTS_PER_MESSAGE, MAX_UNSENT_BYTES,
    MAX_UNSENT_BYTES_PER_DEVICE, MAX_UNSENT_PER_THREAD, UNSENT_MAX_AGE,
};
pub use commands::{
    COMMANDS_BACKOFF_MAX, COMMANDS_EVERY, COMMANDS_NOT_ENDED_TEXT, COMMANDS_READS_AT_ONCE,
    COMMANDS_TURN_RUNNING_TEXT,
};
pub use continuation::{
    CONTINUE_BUSY_TEXT, CONTINUE_CHECK_EVERY, CONTINUE_FAILED_CODE, CONTINUE_FAILED_TEXT,
    CONTINUE_GONE_TEXT, CONTINUE_NOT_NEXT_TEXT, CONTINUE_RETRY_GONE_TEXT, NOT_AT_LIMIT_TEXT,
    NOTHING_TO_CONTINUE_TEXT,
};
pub use limits::{LIMITS_EVERY, LIMITS_STALE_AFTER_MS};
pub use messages::{
    HELD_FULL_CONFIRMED_TEXT, HELD_FULL_TEXT, HELD_HIDDEN_TEXT, HELD_RESUMER_TEXT,
    HELD_UNCHECKED_TEXT, SENDER_GONE_TEXT,
};
pub use old_remote::{OLD_FAILED_CODE, OldRemoteImport};
pub use phone::{
    DATA_FOLDER_TEXT, FOLDER_MOVED_TEXT, INSIDE_DATA_FOLDER_TEXT, PHONE_DATA_FOLDER_TEXT,
    resolved as resolved_folder,
};
#[cfg(feature = "http")]
pub(crate) use subscriptions::Devices;
pub use subscriptions::Subscription;

pub(crate) use external::ImportRequest;

use activity::ActivityHub;
use coalesce::timer_loop;
use commands::CommandsBook;
use delegation::Given;
use desk::Desk;
use external::Listings;
use limits::{LimitsBook, LimitsWake};
use phone::PhoneThread;
use subscriptions::{ReplayEntry, SubscriberEntry};
use threads::CachedModels;
use turns::ActiveTurn;

/// Maximum number of turns that may run at the same time across all threads but sub-sessions.
pub const MAX_RUNNING: usize = 4;
/// The same for the sub-sessions together. Counted apart, so that turns which wait for work they
/// gave never keep it from starting.
pub const MAX_RUNNING_SUBS: usize = 4;
/// Maximum number of messages one thread may hold waiting; a send beyond it is refused.
pub const MAX_QUEUED_PER_THREAD: usize = 50;
/// How long the engine waits for a stopped provider turn to return before ending it itself.
pub const STOP_GRACE: Duration = Duration::from_secs(10);
/// How long removing a thread waits for its provider to end what it still runs for it
/// ([`Provider::forget_thread`]); the provider goes on in the background after that.
pub const FORGET_WAIT: Duration = Duration::from_secs(3);
/// Latest interval after which a streaming item is flushed to the store.
pub const FLUSH_EVERY: Duration = Duration::from_secs(2);
/// Number of recent envelopes kept in memory for cursor replay via [`Engine::since`].
pub const REPLAY: usize = 4096;
/// The most bytes (as JSON) the envelopes kept for replay hold together; the oldest go past it.
pub const REPLAY_BYTES: usize = 64 * 1024 * 1024;
/// Maximum unread envelopes buffered per [`Subscription`] before it is ended for lagging.
pub const SUBSCRIPTION_QUEUE: usize = 2048;
/// The most bytes (as JSON) of unread envelopes one [`Subscription`] holds; past it, it is ended
/// for lagging as past [`SUBSCRIPTION_QUEUE`].
pub const SUBSCRIPTION_BYTES: usize = 64 * 1024 * 1024;
/// The most bytes (as JSON) of items one running turn keeps in memory. Past it, the oldest items
/// that are done (each already saved as it is) are let go of; when the items still in progress
/// alone are past it, the turn fails with [`LIVE_ITEMS_TEXT`].
pub const LIVE_ITEMS_BYTES: usize = 32 * 1024 * 1024;
const LIVE_ITEMS_TEXT: &str = "The agent kept more unfinished output going at once than Relay holds, so the turn was stopped.";
/// Window within which consecutive `ItemAppend` chunks for one item are merged.
pub const COALESCE: Duration = Duration::from_millis(50);
/// How long a non-empty model list is cached before asking the provider again.
pub const MODELS_CACHE_TTL: Duration = Duration::from_secs(10 * 60);

const STORAGE_ERROR_TEXT: &str = "Relay could not save this session.";
/// The most an approval may show: the bytes of its `detail` plus the bytes of every diff's path and
/// patch, once hidden characters are written out ([`crate::approval::visible`]). An action over it
/// is refused without asking, since the owner could not read all of it.
pub const MAX_APPROVAL_SHOWN: usize = 64 * 1024;
const APPROVAL_NOT_SHOWN_TEXT: &str = "The agent asked to do something too large to show in full, so Relay refused it without asking. Choose \u{201c}Can edit\u{201d} for a message to let it make large changes without asking.";
const APPROVAL_EMPTY_TEXT: &str =
    "The agent asked for permission without saying what for, so Relay refused it without asking.";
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
    /// What was asked cannot be done while something of the thread still runs; the sentence
    /// says what.
    #[error("{0}")]
    Busy(String),
    #[error("Item is not waiting for an answer")]
    NotWaiting,
    #[error("Sessions engine is shut down")]
    ShutDown,
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Store(#[from] StoreError),
}

/// Host policy deciding what paired phones may do beyond project phone visibility. Every answer
/// defaults to "no". When an answer changes, tell the engine ([`Engine::phone_policy_changed`]).
pub trait Policy: Send + Sync {
    /// Whether threads and limits of the Relay account `account_id` are open to phones.
    fn account_on_phone(&self, _account_id: &str) -> bool {
        false
    }
    /// Whether the paired device `device_id` may use full access.
    fn full_on_phone(&self, _device_id: &str) -> bool {
        false
    }
    /// Whether a paired phone sees the limits of the accounts the Codex and Antigravity CLIs are
    /// signed in with (they name those accounts).
    fn cli_limits_on_phone(&self) -> bool {
        false
    }
    /// The access new sessions start with when their project has no remembered choice (the
    /// owner's "Default access for new sessions"); `None` when the host names none.
    fn default_access(&self) -> Option<AccessMode> {
        None
    }
    /// Whether a session's agent may give work to the other agents.
    fn delegation(&self) -> bool {
        false
    }
}

/// Whether a paired device may still act: asked at the moment each of its calls is carried out,
/// before an image of it is committed, and before a message it queued starts. One answer per
/// device, which turns `false` once and stays so when the device is removed.
pub trait DeviceRights: Send + Sync {
    fn allowed(&self, device_id: &str) -> bool;
    /// Whether the paired devices are known yet. Until they are, `allowed` is `false` for every
    /// device, yet says nothing about whether a phone is still paired: a message a phone queued
    /// waits instead of failing.
    fn known(&self) -> bool {
        true
    }
}

/// What a device that was removed is told when it still tries to act.
pub const DEVICE_GONE_TEXT: &str = "This device is not paired any more.";

/// Default policy: no account is open to phones, no device may use full access, and phones see no
/// CLI limits.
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
    /// Keep the thread from paired phones ([`Thread::not_for_phones`]); the desktop's only.
    pub not_for_phones: Option<bool>,
}

/// A thread that waits for a free slot ([`MAX_RUNNING`]) or for `thread.stopCommands` to end its
/// commands, and who asked for its run.
pub(super) struct Waiting {
    pub(super) thread_id: String,
    /// It is a sub-session, and waits for a slot of theirs ([`MAX_RUNNING_SUBS`]).
    pub(super) sub: bool,
    /// Who asked for the run (`thread.resume`, a send, a continuation): their rights are asked
    /// again when it would start. `None`: nobody in particular (the thread's queue going on after
    /// a completed turn).
    pub(super) by: Option<Caller>,
    /// The time of the continuation this run is, when it is one ([`continuation`]): it starts
    /// only the message that continuation runs, and only while it is still there.
    pub(super) continuation: Option<i64>,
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
    /// Earlier items exist than the page holds.
    pub more: bool,
    /// Later items exist than the page holds: only a page `after` or `around` says so.
    pub more_after: bool,
    pub cursor: Cursor,
}

/// Which page of a thread's items `thread.open` answers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ItemsPage {
    /// The newest items.
    Latest,
    /// The page that ends just before this `seq`.
    Before(i64),
    /// The page that starts just after this `seq`.
    After(i64),
    /// The page that holds this item.
    Around(String),
}

/// The turns quitting or updating Relay would end, as [`Engine::busy_turns`] answers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BusyTurns {
    /// Turns that run as the owner sees them: started and not ended yet (a turn the engine has
    /// ended whose provider is still returning is not counted).
    pub running: usize,
    /// Those of them with at least one approval or question waiting for the owner.
    pub waiting: usize,
}

pub(crate) struct AgentAvailability {
    pub agent: Agent,
    pub available: bool,
    pub capabilities: Capabilities,
}

/// A turn's worker while it runs ([`Core::workers`]).
pub(super) struct Worker {
    /// The provider it runs on.
    pub(super) provider: Arc<dyn Provider>,
    /// The thread whose turn it runs.
    pub(super) thread_id: String,
}

struct Core {
    epoch: String,
    seq: u64,
    store: Option<Store>,
    providers: HashMap<Agent, Arc<dyn Provider>>,
    policy: Arc<dyn Policy>,
    accounts: Arc<dyn Accounts>,
    /// Each paired device's right to act ([`Engine::set_device_rights`]). While none is set no
    /// device may act.
    device_rights: Option<Arc<dyn DeviceRights>>,
    /// The projects whose folder was not there at the last look ([`Engine::look_for_folders`]).
    missing_folders: HashSet<String>,
    /// How many looks have begun, and which of them `missing_folders` is from.
    folder_looks: u64,
    folders_seen: u64,
    phone_projects: HashSet<String>,
    /// The threads of projects open to phones, as devices see them ([`phone`]).
    phone_threads: HashMap<String, PhoneThread>,
    /// The folders no project may be, hold or lie inside: the host's data folder
    /// ([`Engine::set_data_folder`]), resolved.
    data_folders: Vec<PathBuf>,
    /// The folder working copies are made in ([`Engine::set_worktree_folder`]); none until the
    /// host names one.
    worktree_folder: Option<PathBuf>,
    /// By thread, the waiting message the thread last said it holds back ([`messages`]), so it
    /// says so once.
    held_said: HashMap<String, String>,
    /// The message a send has just queued while it may start at once: its leaving the queue is
    /// not told, since nobody saw it waiting.
    quiet_start: Option<String>,
    models_cache: HashMap<(Agent, Option<String>), CachedModels>,
    models_ttl: Duration,
    replay: VecDeque<ReplayEntry>,
    /// The bytes of the envelopes in `replay`, and the most they may be ([`REPLAY_BYTES`]).
    replay_bytes: usize,
    replay_budget: usize,
    /// The most bytes one subscriber holds unread ([`SUBSCRIPTION_BYTES`]).
    subscription_budget: usize,
    /// The most bytes of items one running turn keeps ([`LIVE_ITEMS_BYTES`]).
    live_items_budget: usize,
    subscribers: Vec<SubscriberEntry>,
    /// By paired device, the `seq` of the first snapshot or stream it was given in this epoch: a
    /// replay never gives it anything older, and a device not here must take a snapshot
    /// ([`Engine::since`]). Kept in memory only, as the epoch is.
    device_floors: HashMap<String, u64>,
    /// The id the last subscription got.
    next_subscription: u64,
    running: HashMap<String, ActiveTurn>,
    /// Each turn's worker, by the turn's token: from the moment the turn is started until its
    /// worker has returned, however the turn ended (the engine may end a stopped turn before its
    /// provider returns, and the old worker may still write in the thread's folder meanwhile).
    workers: HashMap<u64, Worker>,
    /// Providers [`Engine::set_provider`] replaced while workers still ran on them, with their
    /// agent: each is shut down once its last worker has returned.
    retiring: Vec<(Agent, Arc<dyn Provider>)>,
    wait_queue: VecDeque<Waiting>,
    /// By thread, the waiting messages that ask for full access and may start without a new
    /// confirmation: the owner chose full access for them when sending, or confirmed it again,
    /// and their queue has not halted since (`messages::halt_full`). Kept in memory only: after
    /// a restart every waiting full-access message needs a new confirmation. Each confirmation
    /// names the paired device that made it (`None`: the desktop); a device's counts only while
    /// that device keeps its right to act and may use full access, asked when the message would
    /// start.
    full_confirmed: HashMap<String, HashMap<String, Option<String>>>,
    removing: HashSet<String>,
    removing_projects: HashSet<String>,
    fallback_titles: HashSet<String>,
    next_token: u64,
    stop_grace: Duration,
    flush_every: Duration,
    coalesce: Duration,
    shutting_down: bool,
    timer_thread: Option<JoinHandle<()>>,
    /// How often old unsent images are swept, and when next.
    sweep_every: Duration,
    next_sweep: Instant,
    /// How long `external.list` waits for each agent.
    external_wait: Duration,
    /// What is known of each limits entry, and what was last sent about it.
    limits: LimitsBook,
    /// The threads whose commands left running are to be read, and when ([`commands`]).
    commands: CommandsBook,
    /// By thread, the time (Unix ms) it continues by itself ([`continuation`]), as the store
    /// keeps it; checked against the store when it comes.
    continuations: HashMap<String, i64>,
    /// By thread, how many of its restore points are being made now ([`restore`]): it cannot be
    /// restored meanwhile.
    making_points: HashMap<String, usize>,
    /// The work agents gave to others that has not ended ([`delegation`]), by the id of the
    /// message that carries it.
    given: HashMap<String, Given>,
    desk: Desk,
    /// The host's look for the agents' CLIs ([`Engine::set_look_for_agents`]).
    look_for_agents: Option<Arc<dyn Fn() + Send + Sync>>,
    /// How long restore points are kept ([`Engine::set_restore_keep`]).
    restore_keep: restore::Keep,
}

impl Core {
    fn new(
        store: Store,
        providers: HashMap<Agent, Arc<dyn Provider>>,
        policy: Arc<dyn Policy>,
        accounts: Arc<dyn Accounts>,
        phone_projects: HashSet<String>,
        timer: Arc<(Mutex<u64>, Condvar)>,
    ) -> Self {
        let continuations = store
            .continuations()
            .unwrap_or_default()
            .into_iter()
            .map(|c| (c.thread_id, c.at))
            .collect();
        Self {
            epoch: new_id(),
            seq: 0,
            store: Some(store),
            providers,
            policy,
            accounts,
            device_rights: None,
            missing_folders: HashSet::new(),
            folder_looks: 0,
            folders_seen: 0,
            phone_projects,
            phone_threads: HashMap::new(),
            data_folders: Vec::new(),
            worktree_folder: None,
            held_said: HashMap::new(),
            quiet_start: None,
            models_cache: HashMap::new(),
            models_ttl: MODELS_CACHE_TTL,
            replay: VecDeque::new(),
            replay_bytes: 0,
            replay_budget: REPLAY_BYTES,
            subscription_budget: SUBSCRIPTION_BYTES,
            live_items_budget: LIVE_ITEMS_BYTES,
            subscribers: Vec::new(),
            device_floors: HashMap::new(),
            next_subscription: 0,
            running: HashMap::new(),
            workers: HashMap::new(),
            retiring: Vec::new(),
            wait_queue: VecDeque::new(),
            full_confirmed: HashMap::new(),
            removing: HashSet::new(),
            removing_projects: HashSet::new(),
            fallback_titles: HashSet::new(),
            next_token: 1,
            stop_grace: STOP_GRACE,
            flush_every: FLUSH_EVERY,
            coalesce: COALESCE,
            shutting_down: false,
            timer_thread: None,
            sweep_every: ATTACHMENT_SWEEP_EVERY,
            next_sweep: Instant::now() + ATTACHMENT_SWEEP_EVERY,
            external_wait: crate::external::EXTERNAL_WAIT,
            limits: LimitsBook::new(timer),
            commands: CommandsBook::default(),
            continuations,
            making_points: HashMap::new(),
            given: HashMap::new(),
            desk: Desk::default(),
            look_for_agents: None,
            restore_keep: restore::Keep::default(),
        }
    }

    /// Whether `caller` may act now: the desktop always, a device while it keeps its right (none
    /// while no rights are set).
    pub(super) fn device_allowed(&self, caller: &Caller) -> bool {
        match (caller, &self.device_rights) {
            (Caller::Desktop, _) => true,
            (Caller::Device { id }, Some(rights)) => rights.allowed(id),
            (Caller::Device { .. }, None) => false,
        }
    }

    /// Whether a device's right can be checked now: [`DeviceRights`] are installed and know the
    /// paired devices ([`DeviceRights::known`]). Until then a message a phone queued waits
    /// instead of failing.
    pub(super) fn device_rights_known(&self) -> bool {
        self.device_rights
            .as_ref()
            .is_some_and(|rights| rights.known())
    }

    /// Whether something of thread `thread_id` may still write in its folder: a turn of it runs
    /// or stops, a worker of one of its turns has not returned yet (even after its turn was
    /// ended), or the commands its last turn left running are not known yet ([`commands`]).
    pub(super) fn may_be_writing(&self, thread_id: &str) -> bool {
        self.running.contains_key(thread_id)
            || self
                .workers
                .values()
                .any(|worker| worker.thread_id == thread_id)
            || self.commands.unread(thread_id)
    }

    /// Whether thread `thread_id` waits for a free slot.
    pub(super) fn is_waiting(&self, thread_id: &str) -> bool {
        self.wait_queue.iter().any(|w| w.thread_id == thread_id)
    }

    /// Thread `thread_id` no longer waits for a free slot: its wait, when it had one.
    pub(super) fn unwait(&mut self, thread_id: &str) -> Option<Waiting> {
        let pos = self
            .wait_queue
            .iter()
            .position(|w| w.thread_id == thread_id)?;
        self.wait_queue.remove(pos)
    }

    /// `thread` waits for a free slot, last, as `by` asked (see [`Waiting`]); a thread that waits
    /// already keeps its place.
    pub(super) fn wait_for_slot(
        &mut self,
        thread: &Thread,
        by: Option<Caller>,
        continuation: Option<i64>,
    ) {
        if self.is_waiting(&thread.id) {
            return;
        }
        self.wait_queue.push_back(Waiting {
            thread_id: thread.id.clone(),
            sub: thread.parent_id.is_some(),
            by,
            continuation,
        });
    }

    /// Whether a turn of `thread` may start now: a slot is free and no `thread.stopCommands` ends
    /// its commands ([`commands`]).
    pub(super) fn may_start_now(&self, thread: &Thread) -> bool {
        self.slot_free(thread.parent_id.is_some()) && !self.commands.ending(&thread.id)
    }

    /// Whether a slot is free, for a sub-session (`sub`) or for any other thread.
    pub(super) fn slot_free(&self, sub: bool) -> bool {
        let taken = self
            .running
            .values()
            .filter(|active| active.thread.parent_id.is_some() == sub)
            .count();
        taken < if sub { MAX_RUNNING_SUBS } else { MAX_RUNNING }
    }

    fn store(&self) -> Result<&Store, EngineError> {
        if self.shutting_down {
            return Err(EngineError::ShutDown);
        }
        self.store.as_ref().ok_or(EngineError::ShutDown)
    }
}

pub struct Engine {
    self_weak: Weak<Engine>,
    core: Mutex<Core>,
    turn_done: Condvar,
    timer_notify: Arc<(Mutex<u64>, Condvar)>,
    /// What the host is told about running and waiting turns ([`Engine::set_activity_listener`]).
    activity: Mutex<ActivityHub>,
    /// One read of the limits sources at a time, kept until what it read is in the book, so an
    /// older reading never lands after a newer one. Taken before `core`, never while holding it.
    limits_reads: Mutex<()>,
    /// The agents whose providers told that their limits changed, not read yet.
    limits_wake: Mutex<LimitsWake>,
    /// The listing of sessions started elsewhere each agent runs, at most one at a time.
    listings: Arc<Listings>,
    /// One working copy made or deleted at a time ([`worktrees`]). Taken before `core`, never
    /// while holding it; git runs while it is held, `core` never is.
    worktree_git: Mutex<()>,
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
    /// `store.recover()` once first and sweeping the images left unsent.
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
        // What turns a crash cut short passed through files is nobody's now.
        let _ = std::fs::remove_dir_all(store.runs_folder());
        // Images left unsent for a day, and files and rows that lost each other, go before
        // anyone is served.
        attachments::sweep_at_start(&store);
        let phone_projects: HashSet<String> = store
            .projects()
            .map_err(map_store_err)?
            .into_iter()
            .filter(|p| p.phone)
            .map(|p| p.id)
            .collect();
        let timer_notify = Arc::new((Mutex::new(0u64), Condvar::new()));
        let mut core = Core::new(
            store,
            providers,
            policy,
            accounts,
            phone_projects,
            Arc::clone(&timer_notify),
        );
        core.load_phone_view()?;
        let engine = Arc::new_cyclic(|me| Engine {
            self_weak: me.clone(),
            core: Mutex::new(core),
            turn_done: Condvar::new(),
            timer_notify: Arc::clone(&timer_notify),
            activity: Mutex::new(ActivityHub::default()),
            limits_reads: Mutex::new(()),
            limits_wake: Mutex::new(LimitsWake::default()),
            listings: Arc::new(Listings::default()),
            worktree_git: Mutex::new(()),
        });
        // Every provider may say that its capabilities changed; the page learns it as
        // `agents-changed`.
        let notify = engine.capabilities_notifier();
        let providers = unique_providers(&engine.lock_core().providers);
        for provider in providers {
            provider.on_capabilities_changed(Arc::clone(&notify));
        }
        // And that what its CLI says about limits changed: the page learns it as `limits-changed`.
        let by_agent: Vec<(Agent, Arc<dyn Provider>)> = engine
            .lock_core()
            .providers
            .iter()
            .map(|(agent, provider)| (*agent, Arc::clone(provider)))
            .collect();
        for (agent, provider) in by_agent {
            provider.on_limits_changed(engine.limits_notifier(agent));
        }
        let timer_engine = Arc::downgrade(&engine);
        let handle = thread::Builder::new()
            .name("relay-engine-timer".to_owned())
            .spawn(move || timer_loop(timer_engine, timer_notify))?;
        engine.lock_core().timer_thread = Some(handle);
        // A thread whose time to continue passed while Relay was closed continues at once.
        engine.wake_timer();
        // Restore points that got old while Relay was closed go, in the background.
        engine.drop_old_points_at_start();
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

    /// Overrides the byte budgets of what the engine holds in memory: the envelopes kept for
    /// replay, the unread envelopes of each subscriber and the items of each running turn
    /// (defaults [`REPLAY_BYTES`], [`SUBSCRIPTION_BYTES`] and [`LIVE_ITEMS_BYTES`]). Intended for
    /// tests.
    pub fn set_memory_budgets(&self, replay: usize, subscription: usize, live_items: usize) {
        let mut core = self.lock_core();
        core.replay_budget = replay;
        core.subscription_budget = subscription;
        core.live_items_budget = live_items;
    }

    /// Overrides how long cached model lists are kept (defaults to [`MODELS_CACHE_TTL`]). Intended
    /// for tests.
    pub fn set_models_ttl(&self, ttl: Duration) {
        self.lock_core().models_ttl = ttl;
    }

    /// Sets what every path asks before a paired device acts ([`DeviceRights`]).
    pub fn set_device_rights(&self, rights: Arc<dyn DeviceRights>) {
        self.lock_core().device_rights = Some(rights);
        // A continuation a phone asked for may wait for them.
        self.wake_timer();
    }

    /// Whether `caller` may act now: the desktop always, a device while it keeps its right (none
    /// while no rights are set). The rights are asked outside the engine's lock.
    pub fn device_allowed(&self, caller: &Caller) -> bool {
        let Caller::Device { id } = caller else {
            return true;
        };
        let rights = self.lock_core().device_rights.clone();
        rights.is_some_and(|rights| rights.allowed(id))
    }

    /// The turns that run now, and how many of them wait for an approval or a question: one look
    /// at what the engine holds in memory, with no I/O, for the host to ask before it quits or
    /// updates.
    pub fn busy_turns(&self) -> BusyTurns {
        let core = self.lock_core();
        BusyTurns {
            running: core.running.len(),
            waiting: core
                .running
                .values()
                .filter(|active| {
                    !active.pending_approvals.is_empty() || !active.pending_questions.is_empty()
                })
                .count(),
        }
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

    pub fn shutdown(&self) {
        // Every waiting approval and question is dropped below: the host learns it at the end.
        let _activity = self.activity_scope();
        let providers: Vec<Arc<dyn Provider>> = {
            let mut core = self.lock_core();
            if core.shutting_down {
                return;
            }
            core.shutting_down = true;
            core.drop_all_waiting_work();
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

            // A provider replaced while its last turns ran ends now with the others.
            let mut providers = unique_providers(&core.providers);
            for (_, retired) in std::mem::take(&mut core.retiring) {
                if !providers.iter().any(|p| same_provider(p, &retired)) {
                    providers.push(retired);
                }
            }
            providers
        };

        for provider in providers {
            provider.shutdown();
        }

        let (store, timer_thread) = {
            let mut core = self.lock_core();
            for sub in core.subscribers.drain(..) {
                sub.close_stopped(false);
            }
            core.desk.folders.clear();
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

    /// The turn to make or delete a working copy; never taken while holding `core`.
    fn lock_worktree_git(&self) -> MutexGuard<'_, ()> {
        self.worktree_git.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn wake_timer(&self) {
        wake(&self.timer_notify);
    }
}

/// Wakes the engine's timer so it looks at its deadlines again. Safe to call with the engine's
/// lock held: the timer never holds this one while it waits for that one.
fn wake(timer: &(Mutex<u64>, Condvar)) {
    let (lock, cv) = timer;
    let mut generation = lock.lock().unwrap_or_else(|e| e.into_inner());
    *generation = generation.wrapping_add(1);
    cv.notify_all();
}

/// A provider that may hold a thread, and the thread's native id.
type Forget = (Arc<dyn Provider>, String);

/// What a removed thread's providers must forget ([`holders_of`]).
fn forget_of(core: &Core, thread_id: &str) -> Vec<Forget> {
    // Read again: the native id may have been set during the turn that just ended.
    let Some(thread) = core
        .store()
        .ok()
        .and_then(|store| store.thread(thread_id).ok().flatten())
    else {
        return Vec::new();
    };
    holders_of(core, &thread)
}

/// Who may hold `thread`'s session, when it has a native id: the agent's provider, and every
/// provider [`Engine::set_provider`] replaced for that agent whose last turns still run (it may
/// hold the session until it is shut down).
fn holders_of(core: &Core, thread: &Thread) -> Vec<Forget> {
    let Some(native_id) = thread.native_id.as_ref().filter(|id| !id.is_empty()) else {
        return Vec::new();
    };
    let mut providers: Vec<Arc<dyn Provider>> = Vec::new();
    let current = core.providers.get(&thread.agent).into_iter();
    let retiring = core
        .retiring
        .iter()
        .filter(|(agent, _)| *agent == thread.agent)
        .map(|(_, provider)| provider);
    for provider in current.chain(retiring) {
        if !providers.iter().any(|p| same_provider(p, provider)) {
            providers.push(Arc::clone(provider));
        }
    }
    providers
        .into_iter()
        .map(|provider| (provider, native_id.clone()))
        .collect()
}

/// Asks each provider to forget its removed thread, all at once, each on a thread of its own,
/// and waits for them at most [`FORGET_WAIT`]. A provider that panics or blocks never fails or
/// holds the removal beyond that. Called outside the engine's lock.
fn forget_threads(list: Vec<Forget>) {
    if list.is_empty() {
        return;
    }
    let deadline = Instant::now() + FORGET_WAIT;
    let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
    let mut started = 0usize;
    for (provider, native_id) in list {
        let done = done_tx.clone();
        let spawned = thread::Builder::new()
            .name("relay-forget-thread".to_owned())
            .spawn(move || {
                let _ =
                    relay_core::panic_containment::contain(std::panic::AssertUnwindSafe(|| {
                        provider.forget_thread(&native_id);
                    }));
                let _ = done.send(());
            });
        if spawned.is_ok() {
            started += 1;
        }
    }
    drop(done_tx);
    for _ in 0..started {
        let left = deadline.saturating_duration_since(Instant::now());
        if done_rx.recv_timeout(left).is_err() {
            return;
        }
    }
}

/// Whether `a` and `b` are the same provider (compared by address, not by vtable).
fn same_provider(a: &Arc<dyn Provider>, b: &Arc<dyn Provider>) -> bool {
    std::ptr::eq(Arc::as_ptr(a) as *const (), Arc::as_ptr(b) as *const ())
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

const NOT_A_MODEL_TEXT: &str = "That is not a model name.";
const NOT_AN_EFFORT_TEXT: &str = "That is not an effort level.";

/// A model and an effort as a thread or a waiting message keeps them: each a plain name as the
/// CLIs take it ([`crate::delegate::is_model`], [`crate::delegate::is_effort`], which bound their
/// length), trimmed; an empty one is the CLI's own default (`None`). Anything else is refused
/// before anything is stored, as the old phone server refused it.
fn plain_model_and_effort(
    model: Option<String>,
    effort: Option<String>,
) -> Result<(Option<String>, Option<String>), EngineError> {
    fn plain(
        name: Option<String>,
        fits: fn(&str) -> bool,
        refusal: &str,
    ) -> Result<Option<String>, EngineError> {
        match name.as_deref().map(str::trim) {
            None | Some("") => Ok(None),
            Some(name) if fits(name) => Ok(Some(name.to_owned())),
            Some(_) => Err(EngineError::Invalid(refusal.to_owned())),
        }
    }
    Ok((
        plain(model, crate::delegate::is_model, NOT_A_MODEL_TEXT)?,
        plain(effort, crate::delegate::is_effort, NOT_AN_EFFORT_TEXT)?,
    ))
}

fn map_store_err(err: StoreError) -> EngineError {
    match err {
        StoreError::NotFound(_) => EngineError::NotFound,
        other => EngineError::Store(other),
    }
}
