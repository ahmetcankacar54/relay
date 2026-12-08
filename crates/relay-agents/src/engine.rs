//! Core session engine: owns threads, runs turns through providers, serializes store writes and
//! live operations in one order, handles approvals, queueing, stopping, recovery and shutdown.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::model::{
    Agent, AppendField, ApprovalChoice, Cursor, Envelope, Failure, FailureClass, Item, ItemKind,
    ItemStatus, MAX_OUTPUT, MAX_TEXT, Message, MessageState, NoticeLevel, Op, Project, Thread,
    ThreadState, TurnOptions, TurnUsage, capped, new_id,
};
use crate::provider::{
    ApprovalAnswer, Provider, ProviderEvent, Reply, Sink, Stop, TurnEnd, TurnFile, TurnRequest,
};
use crate::store::{Store, StoreError};

pub use crate::store::NewThread;

/// Maximum number of turns that may run at the same time across all threads.
pub const MAX_RUNNING: usize = 4;
/// How long the engine waits for a stopped provider turn to return before ending it itself.
pub const STOP_GRACE: Duration = Duration::from_secs(10);
/// Latest interval after which a streaming item is flushed to the store.
pub const FLUSH_EVERY: Duration = Duration::from_secs(2);

#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error("Not found")]
    NotFound,
    #[error("No provider registered for agent")]
    NoProvider,
    #[error("{0}")]
    Invalid(String),
    #[error("Item is not waiting for an answer")]
    NotWaiting,
    #[error(transparent)]
    Store(#[from] StoreError),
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

pub struct Subscription {
    rx: Receiver<Envelope>,
}

impl Subscription {
    pub fn recv_timeout(&self, timeout: Duration) -> Result<Envelope, RecvTimeoutError> {
        self.rx.recv_timeout(timeout)
    }

    pub fn try_recv(&self) -> Result<Envelope, TryRecvError> {
        self.rx.try_recv()
    }
}

struct LiveItem {
    item: Item,
    dirty_since: Option<Instant>,
}

struct ActiveTurn {
    token: u64,
    turn: i64,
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

struct Core {
    epoch: String,
    seq: u64,
    store: Option<Store>,
    providers: HashMap<Agent, Arc<dyn Provider>>,
    subscribers: Vec<Sender<Envelope>>,
    running: HashMap<String, ActiveTurn>,
    wait_queue: VecDeque<String>,
    removing: HashSet<String>,
    next_token: u64,
    stop_grace: Duration,
    flush_every: Duration,
    shutting_down: bool,
    timer_thread: Option<JoinHandle<()>>,
}

impl Core {
    fn new(store: Store, providers: HashMap<Agent, Arc<dyn Provider>>) -> Self {
        Self {
            epoch: new_id(),
            seq: 0,
            store: Some(store),
            providers,
            subscribers: Vec::new(),
            running: HashMap::new(),
            wait_queue: VecDeque::new(),
            removing: HashSet::new(),
            next_token: 1,
            stop_grace: STOP_GRACE,
            flush_every: FLUSH_EVERY,
            shutting_down: false,
            timer_thread: None,
        }
    }

    fn store(&self) -> Result<&Store, EngineError> {
        self.store
            .as_ref()
            .ok_or_else(|| EngineError::Invalid("engine is shut down".to_owned()))
    }

    fn emit(&mut self, op: Op) {
        self.seq += 1;
        let env = Envelope {
            epoch: self.epoch.clone(),
            seq: self.seq,
            op,
        };
        self.subscribers.retain(|tx| tx.send(env.clone()).is_ok());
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
            core.subscribers.clear();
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
    /// Creates a new engine, calling `store.recover()` once before anything else.
    pub fn new(store: Store, providers: HashMap<Agent, Arc<dyn Provider>>) -> Arc<Engine> {
        store.recover().expect("store recovery failed");
        let timer_notify = Arc::new((Mutex::new(0u64), Condvar::new()));
        let engine = Arc::new_cyclic(|me| Engine {
            self_weak: me.clone(),
            core: Mutex::new(Core::new(store, providers)),
            turn_done: Condvar::new(),
            timer_notify: Arc::clone(&timer_notify),
        });
        let timer_engine = Arc::downgrade(&engine);
        let handle = thread::Builder::new()
            .name("relay-engine-timer".to_owned())
            .spawn(move || timer_loop(timer_engine, timer_notify))
            .expect("spawn engine timer thread");
        engine.lock_core().timer_thread = Some(handle);
        engine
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

    /// Runs a closure against the underlying store under the engine's order lock.
    pub fn with_store<T>(
        &self,
        f: impl FnOnce(&Store) -> Result<T, StoreError>,
    ) -> Result<T, EngineError> {
        let core = self.lock_core();
        let store = core.store()?;
        f(store).map_err(map_store_err)
    }

    pub fn subscribe(&self) -> Subscription {
        let mut core = self.lock_core();
        let (tx, rx) = mpsc::channel();
        if !core.shutting_down {
            core.subscribers.push(tx);
        }
        Subscription { rx }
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
        if !existed {
            core.emit(Op::ProjectUpsert {
                project: project.clone(),
            });
        }
        Ok(project)
    }

    pub fn create_thread(&self, new: NewThread) -> Result<Thread, EngineError> {
        let mut core = self.lock_core();
        if !core.providers.contains_key(&new.agent) {
            return Err(EngineError::NoProvider);
        }
        let thread = core.store()?.create_thread(new).map_err(map_store_err)?;
        core.emit(Op::ThreadUpsert {
            thread: thread.clone(),
        });
        Ok(thread)
    }

    pub fn send(&self, thread_id: &str, message: NewMessage) -> Result<Sent, EngineError> {
        if message.id.trim().is_empty() {
            return Err(EngineError::Invalid(
                "message id must not be empty".to_owned(),
            ));
        }

        let (sent, launch) = {
            let mut core = self.lock_core();
            if core.removing.contains(thread_id) {
                return Err(EngineError::NotFound);
            }

            let mut thread = core
                .store()?
                .thread(thread_id)
                .map_err(map_store_err)?
                .ok_or(EngineError::NotFound)?;

            // Duplicate id check before mutating anything.
            if let Some(existing) = core.store()?.message(&message.id).map_err(map_store_err)? {
                if existing.thread_id != thread_id {
                    return Err(EngineError::Invalid(
                        "message id already belongs to another thread".to_owned(),
                    ));
                }
                let queued = existing.state == MessageState::Queued;
                return Ok(Sent {
                    message: existing,
                    queued,
                });
            }

            if !core.providers.contains_key(&thread.agent) {
                return Err(EngineError::NoProvider);
            }

            // Validate attachment ids belong to this thread.
            {
                let store = core.store()?;
                for att_id in &message.attachments {
                    let att = store
                        .attachment(att_id)
                        .map_err(map_store_err)?
                        .ok_or_else(|| {
                            EngineError::Invalid(format!("unknown attachment: {att_id}"))
                        })?;
                    if att.thread_id != thread_id {
                        return Err(EngineError::Invalid(format!(
                            "attachment {att_id} does not belong to thread {thread_id}"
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
                core.emit(Op::ThreadUpsert { thread: saved });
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
                core.emit(Op::ThreadUpsert { thread: saved });
                core.wait_queue.push_back(thread_id.to_owned());
                (
                    Sent {
                        message: stored_msg,
                        queued: true,
                    },
                    None,
                )
            } else {
                let queued_msgs = core.store()?.queued(thread_id).map_err(map_store_err)?;
                let next_msg = queued_msgs.into_iter().next().unwrap_or(stored_msg.clone());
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
                (sent, Some(launch))
            }
        };

        if let Some(launch) = launch {
            spawn_turn(launch);
        }
        Ok(sent)
    }

    pub fn stop(&self, thread_id: &str) -> Result<(), EngineError> {
        let mut wake = false;
        {
            let mut core = self.lock_core();
            let mut thread = core
                .store()?
                .thread(thread_id)
                .map_err(map_store_err)?
                .ok_or(EngineError::NotFound)?;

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
                core.emit(Op::ThreadUpsert { thread: saved });
            }
        }
        if wake {
            self.wake_timer();
        }
        Ok(())
    }

    pub fn resume(&self, thread_id: &str) -> Result<(), EngineError> {
        let launch = {
            let mut core = self.lock_core();
            if core.removing.contains(thread_id) {
                return Err(EngineError::NotFound);
            }
            let mut thread = core
                .store()?
                .thread(thread_id)
                .map_err(map_store_err)?
                .ok_or(EngineError::NotFound)?;

            if core.running.contains_key(thread_id)
                || core.wait_queue.iter().any(|id| id == thread_id)
            {
                return Ok(());
            }

            let queued = core.store()?.queued(thread_id).map_err(map_store_err)?;
            let Some(next_msg) = queued.into_iter().next() else {
                return Ok(());
            };

            if !core.providers.contains_key(&thread.agent) {
                return Err(EngineError::NoProvider);
            }

            if core.running.len() >= MAX_RUNNING {
                thread.state = ThreadState::Queued;
                thread.updated_at = core.store()?.now();
                let saved = core.store()?.save_thread(&thread).map_err(map_store_err)?;
                core.emit(Op::ThreadUpsert { thread: saved });
                core.wait_queue.push_back(thread_id.to_owned());
                None
            } else {
                let (_, launch) = start_turn_locked(&mut core, &self.self_weak, thread, next_msg)?;
                Some(launch)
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
        let mut core = self.lock_core();
        if core.removing.contains(thread_id) {
            return Err(EngineError::NotFound);
        }
        let mut thread = core
            .store()?
            .thread(thread_id)
            .map_err(map_store_err)?
            .ok_or(EngineError::NotFound)?;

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
                        EngineError::Invalid("approval choice is not in offered options".to_owned())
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
        core.emit(Op::ItemUpsert { item: saved_item });

        thread.state = next_state;
        thread.updated_at = core.store()?.now();
        let saved_thread = core.store()?.save_thread(&thread).map_err(map_store_err)?;
        core.emit(Op::ThreadUpsert {
            thread: saved_thread,
        });

        reply.send(ApprovalAnswer { option_id, choice });
        Ok(())
    }

    pub fn answer_question(
        &self,
        thread_id: &str,
        item_id: &str,
        answer: &str,
    ) -> Result<(), EngineError> {
        let mut core = self.lock_core();
        if core.removing.contains(thread_id) {
            return Err(EngineError::NotFound);
        }
        let mut thread = core
            .store()?
            .thread(thread_id)
            .map_err(map_store_err)?
            .ok_or(EngineError::NotFound)?;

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
        core.emit(Op::ItemUpsert { item: saved_item });

        thread.state = next_state;
        thread.updated_at = core.store()?.now();
        let saved_thread = core.store()?.save_thread(&thread).map_err(map_store_err)?;
        core.emit(Op::ThreadUpsert {
            thread: saved_thread,
        });

        reply.send(answer.to_owned());
        Ok(())
    }

    pub fn remove_queued(&self, thread_id: &str, message_id: &str) -> Result<(), EngineError> {
        let mut core = self.lock_core();
        if core.removing.contains(thread_id) {
            return Err(EngineError::NotFound);
        }
        let mut thread = core
            .store()?
            .thread(thread_id)
            .map_err(map_store_err)?
            .ok_or(EngineError::NotFound)?;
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
            core.emit(Op::ThreadUpsert { thread: saved });
        }
        Ok(())
    }

    pub fn update_thread(
        &self,
        thread_id: &str,
        patch: ThreadPatch,
    ) -> Result<Thread, EngineError> {
        let mut core = self.lock_core();
        if core.removing.contains(thread_id) {
            return Err(EngineError::NotFound);
        }
        let mut thread = core
            .store()?
            .thread(thread_id)
            .map_err(map_store_err)?
            .ok_or(EngineError::NotFound)?;

        if let Some(title) = patch.title {
            thread.title = title;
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
        core.emit(Op::ThreadUpsert {
            thread: saved.clone(),
        });
        Ok(saved)
    }

    pub fn remove_thread(&self, thread_id: &str) -> Result<(), EngineError> {
        let mut launches = Vec::new();
        {
            let mut core = self.lock_core();
            if core.removing.contains(thread_id) {
                return Err(EngineError::NotFound);
            }
            if core
                .store()?
                .thread(thread_id)
                .map_err(map_store_err)?
                .is_none()
            {
                return Err(EngineError::NotFound);
            }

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
            core.store()?
                .remove_thread(thread_id)
                .map_err(map_store_err)?;
            core.emit(Op::ThreadRemove {
                id: thread_id.to_owned(),
            });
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
            core.subscribers.clear();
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
                    let Ok(Some(mut thread)) = core.store.as_ref().unwrap().thread(thread_id)
                    else {
                        return;
                    };
                    if thread.native_id.as_deref() != Some(native_id.as_str()) {
                        thread.native_id = Some(native_id);
                        if let Ok(saved) = core.store.as_ref().unwrap().save_thread(&thread) {
                            core.emit(Op::ThreadUpsert { thread: saved });
                        }
                    }
                }
                ProviderEvent::Title(title) => {
                    if title.is_empty() {
                        return;
                    }
                    let Ok(Some(mut thread)) = core.store.as_ref().unwrap().thread(thread_id)
                    else {
                        return;
                    };
                    if thread.title.is_empty() {
                        thread.title = title;
                        if let Ok(saved) = core.store.as_ref().unwrap().save_thread(&thread) {
                            core.emit(Op::ThreadUpsert { thread: saved });
                        }
                    }
                }
                ProviderEvent::Started { key, kind } => {
                    let turn = core.running[thread_id].turn;
                    let kind = cap_item_kind(kind);
                    let Ok(item) = core.store.as_ref().unwrap().append_item(
                        thread_id,
                        turn,
                        kind,
                        ItemStatus::InProgress,
                    ) else {
                        return;
                    };
                    let active = core.running.get_mut(thread_id).unwrap();
                    active.keys.insert(key, item.id.clone());
                    active.item_order.push(item.id.clone());
                    active.items.insert(
                        item.id.clone(),
                        LiveItem {
                            item: item.clone(),
                            dirty_since: None,
                        },
                    );
                    core.emit(Op::ItemUpsert { item });
                }
                ProviderEvent::Updated { key, kind, status } => {
                    let kind = cap_item_kind(kind);
                    let updated_item = {
                        let active = core.running.get_mut(thread_id).unwrap();
                        let Some(item_id) = active.keys.get(&key).cloned() else {
                            return;
                        };
                        let Some(live) = active.items.get_mut(&item_id) else {
                            return;
                        };
                        live.item.kind = kind;
                        live.item.status = status;
                        live.dirty_since = None;
                        live.item.clone()
                    };
                    if let Ok(saved) = core.store.as_ref().unwrap().save_item(&updated_item) {
                        if let Some(live) = core
                            .running
                            .get_mut(thread_id)
                            .and_then(|a| a.items.get_mut(&saved.id))
                        {
                            live.item = saved.clone();
                        }
                        core.emit(Op::ItemUpsert { item: saved });
                    }
                }
                ProviderEvent::Append { key, field, chunk } => {
                    let flush_every = core.flush_every;
                    let (item_id, emitted, flush_item) = {
                        let active = core.running.get_mut(thread_id).unwrap();
                        let Some(item_id) = active.keys.get(&key).cloned() else {
                            return;
                        };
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
                                    live.dirty_since = Some(Instant::now());
                                    wake = true;
                                }
                                Some(since) if since.elapsed() >= flush_every => {
                                    live.dirty_since = None;
                                    flush_item = Some(live.item.clone());
                                }
                                Some(_) => {}
                            }
                        }
                        (item_id, emitted, flush_item)
                    };

                    if let Some(item_to_save) = flush_item
                        && let Ok(saved) = core.store.as_ref().unwrap().save_item(&item_to_save)
                        && let Some(live) = core
                            .running
                            .get_mut(thread_id)
                            .and_then(|a| a.items.get_mut(&saved.id))
                    {
                        live.item = saved;
                    }

                    if let Some(chunk) = emitted {
                        core.emit(Op::ItemAppend {
                            thread_id: thread_id.to_owned(),
                            item_id,
                            field,
                            chunk,
                        });
                    }
                }
                ProviderEvent::Approval {
                    key,
                    tool,
                    detail,
                    options,
                    reply,
                } => {
                    let turn = core.running[thread_id].turn;
                    let Ok(item) = core.store.as_ref().unwrap().append_item(
                        thread_id,
                        turn,
                        ItemKind::Approval {
                            tool,
                            detail,
                            options,
                            decision: None,
                        },
                        ItemStatus::InProgress,
                    ) else {
                        return;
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
                            },
                        );
                        if active.stop.is_set() {
                            // Turn is already stopping: drop `reply` immediately so provider unblocks.
                            true
                        } else {
                            active.pending_approvals.insert(item.id.clone(), reply);
                            false
                        }
                    };
                    core.emit(Op::ItemUpsert { item });
                    if !stopped
                        && let Ok(Some(mut thread)) = core.store.as_ref().unwrap().thread(thread_id)
                    {
                        thread.state = ThreadState::WaitingApproval;
                        thread.updated_at = core.store.as_ref().unwrap().now();
                        if let Ok(saved) = core.store.as_ref().unwrap().save_thread(&thread) {
                            core.emit(Op::ThreadUpsert { thread: saved });
                        }
                    }
                }
                ProviderEvent::Question {
                    key,
                    prompt,
                    choices,
                    reply,
                } => {
                    let turn = core.running[thread_id].turn;
                    let Ok(item) = core.store.as_ref().unwrap().append_item(
                        thread_id,
                        turn,
                        ItemKind::Question {
                            prompt,
                            choices,
                            answer: None,
                        },
                        ItemStatus::InProgress,
                    ) else {
                        return;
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
                            },
                        );
                        if active.stop.is_set() {
                            true
                        } else {
                            active.pending_questions.insert(item.id.clone(), reply);
                            false
                        }
                    };
                    core.emit(Op::ItemUpsert { item });
                    if !stopped
                        && let Ok(Some(mut thread)) = core.store.as_ref().unwrap().thread(thread_id)
                    {
                        thread.state = ThreadState::WaitingInput;
                        thread.updated_at = core.store.as_ref().unwrap().now();
                        if let Ok(saved) = core.store.as_ref().unwrap().save_thread(&thread) {
                            core.emit(Op::ThreadUpsert { thread: saved });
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
        if wake {
            self.wake_timer();
        }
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

        let mut active = core.running.remove(thread_id).unwrap();
        // Drop any waiting approval/question reply handles immediately.
        active.pending_approvals.clear();
        active.pending_questions.clear();

        if core.store.is_none() {
            self.turn_done.notify_all();
            return Vec::new();
        }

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
                    core.emit(Op::ItemUpsert { item: saved });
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
            core.emit(Op::ItemUpsert { item: summary });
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
            core.emit(Op::ItemUpsert { item: notice });
        }

        // Update thread state and activity time.
        if let Ok(Some(mut thread)) = core.store.as_ref().unwrap().thread(thread_id) {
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
            if let Ok(saved) = core.store.as_ref().unwrap().save_thread(&thread) {
                core.emit(Op::ThreadUpsert { thread: saved });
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
                    && let Ok((_, launch)) = start_turn_locked(
                        core,
                        &self.self_weak,
                        thread,
                        queued.into_iter().next().unwrap(),
                    )
                {
                    launches.push(launch);
                }
            } else if let Ok(Some(mut thread)) = core.store.as_ref().unwrap().thread(thread_id) {
                thread.state = ThreadState::Queued;
                thread.updated_at = core.store.as_ref().unwrap().now();
                if let Ok(saved) = core.store.as_ref().unwrap().save_thread(&thread) {
                    core.emit(Op::ThreadUpsert { thread: saved });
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
            let Ok(Some(thread)) = core.store.as_ref().unwrap().thread(&next_tid) else {
                continue;
            };
            let Ok(queued) = core.store.as_ref().unwrap().queued(&next_tid) else {
                continue;
            };
            let Some(next_msg) = queued.into_iter().next() else {
                continue;
            };
            if let Ok((_, launch)) = start_turn_locked(core, &self.self_weak, thread, next_msg) {
                launches.push(launch);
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

        // 1. Flush any streaming item whose dirty_since + flush_every has elapsed.
        let mut to_flush: Vec<(String, String, Item)> = Vec::new();
        for (tid, active) in core.running.iter_mut() {
            for (item_id, live) in active.items.iter_mut() {
                if let Some(since) = live.dirty_since
                    && now.saturating_duration_since(since) >= flush_every
                {
                    live.dirty_since = None;
                    to_flush.push((tid.clone(), item_id.clone(), live.item.clone()));
                }
            }
        }
        for (tid, item_id, item) in to_flush {
            if let Ok(saved) = core.store.as_ref().unwrap().save_item(&item)
                && let Some(live) = core
                    .running
                    .get_mut(&tid)
                    .and_then(|a| a.items.get_mut(&item_id))
            {
                live.item = saved;
            }
        }

        // 2. End any stopped turn whose stop_deadline has elapsed.
        let expired: Vec<(String, u64)> = core
            .running
            .iter()
            .filter(|(_, active)| active.stop_deadline.is_some_and(|d| d <= now))
            .map(|(tid, active)| (tid.clone(), active.token))
            .collect();
        let mut launches = Vec::new();
        for (tid, token) in expired {
            launches.extend(self.finish_turn_locked(&mut core, &tid, token, TurnEnd::Interrupted));
        }

        // 3. Compute the earliest remaining deadline across dirty items and stopping turns.
        let mut next_deadline: Option<Instant> = None;
        for active in core.running.values() {
            if let Some(deadline) = active.stop_deadline {
                next_deadline = Some(match next_deadline {
                    Some(cur) => cur.min(deadline),
                    None => deadline,
                });
            }
            for live in active.items.values() {
                if let Some(since) = live.dirty_since {
                    let due = since + flush_every;
                    next_deadline = Some(match next_deadline {
                        Some(cur) => cur.min(due),
                        None => due,
                    });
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
        let sink = TurnSink {
            engine: engine.clone(),
            thread_id: thread_id.clone(),
            token,
        };
        let end = provider.run_turn(&request, &sink, &stop);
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

fn start_turn_locked(
    core: &mut Core,
    engine_weak: &Weak<Engine>,
    mut thread: Thread,
    message: Message,
) -> Result<(Message, TurnLaunch), EngineError> {
    let provider = core
        .providers
        .get(&thread.agent)
        .cloned()
        .ok_or(EngineError::NoProvider)?;

    let (folder, files) = {
        let store = core.store()?;
        let project = store
            .projects()
            .map_err(map_store_err)?
            .into_iter()
            .find(|p| p.id == thread.project_id)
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
    thread.turn += 1;
    thread.error = None;
    thread.state = ThreadState::Running;
    thread.model = message.options.model.clone();
    thread.effort = message.options.effort.clone();
    thread.access = message.options.access;
    thread.updated_at = now;

    let saved_thread = core.store()?.save_thread(&thread).map_err(map_store_err)?;
    core.emit(Op::ThreadUpsert {
        thread: saved_thread.clone(),
    });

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
    core.emit(Op::ItemUpsert {
        item: user_item.clone(),
    });

    let started_msg = core
        .store()?
        .mark_started(&message.id, &user_item.id)
        .map_err(map_store_err)?;

    let token = core.next_token;
    core.next_token += 1;
    let stop = Stop::new();

    core.running.insert(
        saved_thread.id.clone(),
        ActiveTurn {
            token,
            turn: saved_thread.turn,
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
        options: started_msg.options.clone(),
        text: started_msg.text.clone(),
        files,
    };

    let launch = TurnLaunch {
        engine: engine_weak.clone(),
        provider,
        thread_id: saved_thread.id,
        token,
        request,
        stop,
    };

    Ok((started_msg, launch))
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
