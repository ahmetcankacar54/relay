use std::collections::{HashSet, VecDeque};
use std::sync::mpsc::{RecvTimeoutError, TryRecvError};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::model::{Caller, Cursor, Envelope, Op, Thread};

use super::threads::load_visible_thread;
use super::{Core, Engine, EngineError, REPLAY, Replay, SUBSCRIPTION_QUEUE, SubscriptionEnded};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SubClose {
    Stopped,
    Lagged,
}

struct SubState {
    /// Each envelope with its weight ([`json_weight`] of its operation).
    queue: VecDeque<(Envelope, usize)>,
    /// The weights in `queue` together.
    bytes: usize,
    closed: Option<SubClose>,
    dropped: bool,
    last_seq: u64,
    waker: Option<std::task::Waker>,
}

impl SubState {
    fn pop(&mut self) -> Option<Envelope> {
        let (env, weight) = self.queue.pop_front()?;
        self.bytes = self.bytes.saturating_sub(weight);
        Some(env)
    }

    fn clear(&mut self) {
        self.queue.clear();
        self.bytes = 0;
    }
}

/// About how many bytes `value` takes as JSON, counted without building the text.
pub(super) fn json_weight(value: &impl serde::Serialize) -> usize {
    struct Count(usize);
    impl std::io::Write for Count {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 += bytes.len();
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut count = Count(0);
    let _ = serde_json::to_writer(&mut count, value);
    count.0
}

struct SubInner {
    state: Mutex<SubState>,
    cv: Condvar,
}

pub(super) struct SubscriberEntry {
    id: u64,
    caller: Caller,
    inner: Arc<SubInner>,
    /// The thread this subscriber has in view right now (`thread.focus`); forgotten with it.
    focus: Option<String>,
}

impl SubscriberEntry {
    fn is_dead(&self) -> bool {
        let st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        st.dropped || st.closed.is_some()
    }

    /// Queues `env` (of `weight` bytes, [`json_weight`]); a subscriber already holding
    /// [`SUBSCRIPTION_QUEUE`] envelopes, or past `budget` bytes with this one, is ended for
    /// lagging instead.
    fn push(&self, mut env: Envelope, weight: usize, budget: usize) -> bool {
        let (pushed, waker) = {
            let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.dropped || st.closed.is_some() {
                return false;
            }
            let over_budget = !st.queue.is_empty() && st.bytes + weight > budget;
            if st.queue.len() >= SUBSCRIPTION_QUEUE || over_budget {
                st.clear();
                st.closed = Some(SubClose::Lagged);
                self.inner.cv.notify_all();
                (false, st.waker.take())
            } else {
                env.prev = st.last_seq;
                st.last_seq = env.seq;
                st.bytes += weight;
                st.queue.push_back((env, weight));
                self.inner.cv.notify_one();
                (true, st.waker.take())
            }
        };
        if let Some(waker) = waker {
            waker.wake();
        }
        pushed
    }

    pub(super) fn close_stopped(&self, clear_queue: bool) {
        let waker = {
            let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            if clear_queue {
                st.clear();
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
    id: u64,
    inner: Arc<SubInner>,
}

impl Drop for Subscription {
    fn drop(&mut self) {
        let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        st.dropped = true;
        st.clear();
        st.waker = None;
    }
}

impl Subscription {
    /// This subscription's id, unique for the engine's life: what `thread.focus` is told by
    /// ([`Engine::call_from`]).
    pub fn id(&self) -> u64 {
        self.id
    }

    /// Blocks until the next envelope arrives or the subscription ends.
    pub fn recv(&self) -> Result<Envelope, SubscriptionEnded> {
        let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(env) = st.pop() {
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
        if let Some(env) = st.pop() {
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
            if let Some(env) = st.pop() {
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
        if let Some(env) = st.pop() {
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
            let batch: Vec<Envelope> = (0..count).filter_map(|_| st.pop()).collect();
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
pub(super) enum Audience {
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

pub(super) struct ReplayEntry {
    envelope: Envelope,
    audience: Audience,
    /// [`json_weight`] of its operation.
    weight: usize,
}

impl Core {
    /// Whether a live subscriber has thread `thread_id` in view right now (`thread.focus`).
    pub(super) fn in_focus(&self, thread_id: &str) -> bool {
        self.subscribers
            .iter()
            .any(|sub| sub.focus.as_deref() == Some(thread_id) && !sub.is_dead())
    }

    /// Whether the end of a turn of `thread_id`, or its waiting, leaves the thread as it was
    /// instead of marking it unread: someone has it in view, it is being removed, or Relay quits.
    pub(super) fn keeps_read(&self, thread_id: &str) -> bool {
        self.shutting_down || self.removing.contains(thread_id) || self.in_focus(thread_id)
    }

    pub(super) fn project_audience(&self, project_id: &str) -> Audience {
        if self.phone_projects.contains(project_id) {
            Audience::All {
                project_id: Some(project_id.to_owned()),
            }
        } else {
            Audience::DesktopOnly
        }
    }

    pub(super) fn emit_for_project(&mut self, project_id: &str, op: Op) {
        let audience = self.project_audience(project_id);
        self.emit_op(op, audience);
    }

    pub(super) fn emit_thread_upsert(&mut self, thread: Thread) {
        let audience = self.project_audience(&thread.project_id);
        self.emit_op(Op::ThreadUpsert { thread }, audience);
    }

    pub(super) fn emit_op(&mut self, op: Op, audience: Audience) {
        if audience != Audience::DevicesOnly
            && let Some(tid) = op_thread_id(&op)
            && !matches!(op, Op::ItemAppend { .. })
        {
            let tid = tid.to_owned();
            self.flush_coalesced_for_thread(&tid);
        }
        self.emit_raw(op, audience);
    }

    pub(super) fn emit_raw(&mut self, op: Op, audience: Audience) {
        self.seq += 1;
        let env = Envelope {
            epoch: self.epoch.clone(),
            seq: self.seq,
            prev: 0,
            op,
        };
        let weight = json_weight(&env.op);
        self.replay.push_back(ReplayEntry {
            envelope: env.clone(),
            audience: audience.clone(),
            weight,
        });
        self.replay_bytes += weight;
        // The oldest go past either bound; a cursor before them asks for a resync.
        while self.replay.len() > REPLAY
            || (self.replay.len() > 1 && self.replay_bytes > self.replay_budget)
        {
            let Some(oldest) = self.replay.pop_front() else {
                break;
            };
            self.replay_bytes = self.replay_bytes.saturating_sub(oldest.weight);
        }
        let budget = self.subscription_budget;
        self.subscribers.retain(|sub| {
            if !audience.matches_live(&sub.caller) {
                return !sub.is_dead();
            }
            sub.push(env.clone(), weight, budget)
        });
    }
}

impl Engine {
    /// Subscribes to live operations visible to `caller`.
    pub fn subscribe(&self, caller: Caller) -> Subscription {
        let mut core = self.lock_core();
        let inner = Arc::new(SubInner {
            state: Mutex::new(SubState {
                queue: VecDeque::new(),
                bytes: 0,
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
        core.next_subscription += 1;
        let id = core.next_subscription;
        if !core.shutting_down {
            core.subscribers.push(SubscriberEntry {
                id,
                caller,
                inner: Arc::clone(&inner),
                focus: None,
            });
        }
        Subscription { id, inner }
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

    /// `thread.focus`: the thread subscription `subscription` of `caller` has in view now, or
    /// none. The thread must be one `caller` may see. A subscription that ended, or another
    /// caller's, is left alone: its focus is gone with it.
    pub(crate) fn set_focus(
        &self,
        caller: &Caller,
        subscription: Option<u64>,
        thread_id: Option<&str>,
    ) -> Result<(), EngineError> {
        let mut core = self.lock_core();
        if let Some(id) = thread_id {
            load_visible_thread(&core, caller, id)?;
        }
        let Some(subscription) = subscription else {
            return Ok(());
        };
        if let Some(sub) = core
            .subscribers
            .iter_mut()
            .find(|sub| sub.id == subscription && sub.caller == *caller)
        {
            sub.focus = thread_id.map(str::to_owned);
        }
        Ok(())
    }

    /// Whether any live subscription has thread `thread_id` in view right now (`thread.focus`).
    pub fn in_focus(&self, thread_id: &str) -> bool {
        self.lock_core().in_focus(thread_id)
    }

    pub fn cursor(&self) -> Cursor {
        let core = self.lock_core();
        Cursor {
            epoch: core.epoch.clone(),
            seq: core.seq,
        }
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
        Op::ProjectUpsert { .. }
        | Op::ProjectRemove { .. }
        | Op::LimitsChanged { .. }
        | Op::AgentsChanged => None,
    }
}

pub(super) fn removal_audience(was_phone: bool) -> Audience {
    if was_phone {
        Audience::All { project_id: None }
    } else {
        Audience::DesktopOnly
    }
}
