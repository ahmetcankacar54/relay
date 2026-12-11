use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{RecvTimeoutError, TryRecvError};
use std::sync::{Arc, Condvar, Mutex, Weak};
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
    /// Each envelope with its weight ([`json_weight`] of its operation) and whom among devices it
    /// is for, checked again as it goes out.
    queue: VecDeque<(Envelope, usize, Devices)>,
    /// The weights in `queue` together.
    bytes: usize,
    closed: Option<SubClose>,
    dropped: bool,
    waker: Option<std::task::Waker>,
}

impl SubState {
    fn pop(&mut self) -> Option<(Envelope, Devices)> {
        let (env, weight, devices) = self.queue.pop_front()?;
        self.bytes = self.bytes.saturating_sub(weight);
        Some((env, devices))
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
    /// The `seq` of the last envelope handed out, the next one's `prev`.
    delivered: AtomicU64,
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
    fn push(&self, env: Envelope, weight: usize, devices: Devices, budget: usize) -> bool {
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
                st.bytes += weight;
                st.queue.push_back((env, weight, devices));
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
    /// A device's: the engine and the device every envelope is checked against as it goes out.
    check: Option<(Weak<Engine>, Caller)>,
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

    /// What of `popped` goes out now, each with its `prev`: for a device only what it may get at
    /// this moment, and nothing once it lost its right to act. The engine's lock is taken here,
    /// never while this subscription's own is held.
    fn deliver(&self, popped: Vec<(Envelope, Devices)>) -> Vec<Envelope> {
        let mut out = match &self.check {
            None => popped.into_iter().map(|(env, _)| env).collect(),
            Some((engine, caller)) => match engine.upgrade() {
                Some(engine) => engine.deliverable(caller, popped),
                None => Vec::new(),
            },
        };
        for env in &mut out {
            env.prev = self.inner.delivered.swap(env.seq, Ordering::SeqCst);
        }
        out
    }

    /// Takes the next envelope that goes out, waiting at most until `deadline` (forever with
    /// `None`) for one. `Err(true)` when the subscription ended, `Err(false)` at the deadline.
    fn next_until(&self, deadline: Option<Instant>) -> Result<Envelope, bool> {
        loop {
            let popped = {
                let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                loop {
                    if let Some(entry) = st.pop() {
                        break entry;
                    }
                    if st.closed.is_some() {
                        return Err(true);
                    }
                    match deadline {
                        None => st = self.inner.cv.wait(st).unwrap_or_else(|e| e.into_inner()),
                        Some(deadline) => {
                            let Some(left) = deadline
                                .checked_duration_since(Instant::now())
                                .filter(|left| !left.is_zero())
                            else {
                                return Err(false);
                            };
                            st = self
                                .inner
                                .cv
                                .wait_timeout(st, left)
                                .unwrap_or_else(|e| e.into_inner())
                                .0;
                        }
                    }
                }
            };
            if let Some(env) = self.deliver(vec![popped]).pop() {
                return Ok(env);
            }
        }
    }

    fn ended(&self) -> SubscriptionEnded {
        let st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        match st.closed {
            Some(SubClose::Lagged) => SubscriptionEnded::Lagged,
            _ => SubscriptionEnded::Closed,
        }
    }

    /// Blocks until the next envelope arrives or the subscription ends.
    pub fn recv(&self) -> Result<Envelope, SubscriptionEnded> {
        self.next_until(None).map_err(|_| self.ended())
    }

    pub fn recv_timeout(&self, timeout: Duration) -> Result<Envelope, RecvTimeoutError> {
        self.next_until(Some(Instant::now() + timeout))
            .map_err(|ended| {
                if ended {
                    RecvTimeoutError::Disconnected
                } else {
                    RecvTimeoutError::Timeout
                }
            })
    }

    pub fn try_recv(&self) -> Result<Envelope, TryRecvError> {
        loop {
            let popped = {
                let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                match st.pop() {
                    Some(entry) => entry,
                    None if st.closed.is_some() => return Err(TryRecvError::Disconnected),
                    None => return Err(TryRecvError::Empty),
                }
            };
            if let Some(env) = self.deliver(vec![popped]).pop() {
                return Ok(env);
            }
        }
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
        loop {
            let popped: Vec<(Envelope, Devices)> = {
                let mut st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                if st.queue.is_empty() {
                    if let Some(reason) = st.closed {
                        return std::task::Poll::Ready(Err(match reason {
                            SubClose::Lagged => SubscriptionEnded::Lagged,
                            SubClose::Stopped => SubscriptionEnded::Closed,
                        }));
                    }
                    st.waker = Some(cx.waker().clone());
                    return std::task::Poll::Pending;
                }
                let count = st.queue.len().min(max.max(1));
                (0..count).filter_map(|_| st.pop()).collect()
            };
            let batch = self.deliver(popped);
            if !batch.is_empty() {
                return std::task::Poll::Ready(Ok(batch));
            }
        }
    }

    /// Returns `true` when the subscription was closed by shutdown or `drop_device` and has no
    /// buffered envelopes remaining.
    #[cfg(feature = "http")]
    pub(crate) fn is_stopped_empty(&self) -> bool {
        let st = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        st.closed == Some(SubClose::Stopped) && st.queue.is_empty()
    }
}

/// Whom among paired devices an operation is for. Checked as the operation is sent and again as
/// it goes out (live or replayed): it reaches a device only when both say yes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Devices {
    /// No device.
    None,
    /// Every device that keeps its right to act: what carries nothing devices may not see (the
    /// removal of what they saw, `agents-changed`).
    Always,
    /// About this thread: while devices may see it.
    Thread(String),
    /// About this project: while it is open to phones.
    Project(String),
    /// About the limits entry of this Claude account, or of a CLI (`None`): while the policy
    /// shows it to phones.
    Limits(Option<String>),
}

/// Who an operation is for: the desktop, and whom among devices.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Audience {
    pub(super) desktop: bool,
    pub(super) devices: Devices,
}

impl Audience {
    pub(super) fn desktop_only() -> Self {
        Self {
            desktop: true,
            devices: Devices::None,
        }
    }

    /// The desktop and every device: what carries nothing devices may not see.
    pub(super) fn all() -> Self {
        Self {
            desktop: true,
            devices: Devices::Always,
        }
    }

    /// Devices only: the removal of what just left their view.
    pub(super) fn devices_only() -> Self {
        Self {
            desktop: false,
            devices: Devices::Always,
        }
    }

    /// About thread `id`: the desktop, and devices while they may see it.
    pub(super) fn thread(id: &str) -> Self {
        Self {
            desktop: true,
            devices: Devices::Thread(id.to_owned()),
        }
    }

    /// Devices only, while they may see thread `id`: its arrival in their view.
    pub(super) fn devices_thread(id: &str) -> Self {
        Self {
            desktop: false,
            devices: Devices::Thread(id.to_owned()),
        }
    }

    /// About project `id`: the desktop, and devices while it is open to phones.
    pub(super) fn project(id: &str) -> Self {
        Self {
            desktop: true,
            devices: Devices::Project(id.to_owned()),
        }
    }

    /// About a limits entry: the desktop, and devices while the policy shows it to them.
    pub(super) fn limits(account_id: Option<&str>) -> Self {
        Self {
            desktop: true,
            devices: Devices::Limits(account_id.map(str::to_owned)),
        }
    }

    /// Devices only, while the policy shows them the entry.
    pub(super) fn devices_limits(account_id: Option<&str>) -> Self {
        Self {
            desktop: false,
            devices: Devices::Limits(account_id.map(str::to_owned)),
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
    /// `caller` is given a snapshot or a stream that starts at the current `seq`: for a device,
    /// the first such `seq` of this epoch is what a replay never goes before.
    pub(super) fn given_from_now(&mut self, caller: &Caller) {
        if let Caller::Device { id } = caller {
            let seq = self.seq;
            self.device_floors.entry(id.clone()).or_insert(seq);
        }
    }

    /// Whether a replay after `cursor` may be given to `caller`: a device only after the first
    /// snapshot or stream it was given in this epoch; one given none must take a snapshot.
    fn replay_allowed(&self, caller: &Caller, cursor: &Cursor) -> bool {
        match caller {
            Caller::Desktop => true,
            Caller::Device { id } => self
                .device_floors
                .get(id)
                .is_some_and(|floor| cursor.seq >= *floor),
        }
    }

    /// Whether a live subscriber has thread `thread_id` in view right now (`thread.focus`): a
    /// device's counts only while it may see the thread.
    pub(super) fn in_focus(&self, thread_id: &str) -> bool {
        self.subscribers.iter().any(|sub| {
            sub.focus.as_deref() == Some(thread_id)
                && !sub.is_dead()
                && (sub.caller == Caller::Desktop
                    || (self.device_allowed(&sub.caller) && self.thread_on_phone(thread_id)))
        })
    }

    /// Whether the end of a turn of `thread_id`, or its waiting, leaves the thread as it was
    /// instead of marking it unread: someone has it in view, it is being removed, or Relay quits.
    pub(super) fn keeps_read(&self, thread_id: &str) -> bool {
        self.shutting_down || self.removing.contains(thread_id) || self.in_focus(thread_id)
    }

    /// Sends `op`, which is about one thread (its thread, an item, an append, a queued message):
    /// to the desktop, and to devices while they may see that thread.
    pub(super) fn emit_for_thread(&mut self, op: Op) {
        let audience = match op_thread_id(&op) {
            Some(id) => Audience::thread(id),
            None => Audience::desktop_only(),
        };
        self.emit_op(op, audience);
    }

    pub(super) fn emit_thread_upsert(&mut self, thread: Thread) {
        self.emit_for_thread(Op::ThreadUpsert { thread });
    }

    pub(super) fn emit_op(&mut self, op: Op, audience: Audience) {
        if audience.desktop
            && let Some(tid) = op_thread_id(&op)
            && !matches!(op, Op::ItemAppend { .. })
        {
            let tid = tid.to_owned();
            self.flush_coalesced_for_thread(&tid);
        }
        self.emit_raw(op, audience);
    }

    /// Sends `op` to `audience`: devices get it only when they may at this moment, and nothing
    /// is sent when nobody may get it.
    pub(super) fn emit_raw(&mut self, op: Op, mut audience: Audience) {
        if !self.devices_may_get(&audience.devices) {
            audience.devices = Devices::None;
        }
        if !audience.desktop && audience.devices == Devices::None {
            return;
        }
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
            let for_it = match sub.caller {
                Caller::Desktop => audience.desktop,
                Caller::Device { .. } => audience.devices != Devices::None,
            };
            if !for_it {
                return !sub.is_dead();
            }
            sub.push(env.clone(), weight, audience.devices.clone(), budget)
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
                waker: None,
            }),
            cv: Condvar::new(),
            delivered: AtomicU64::new(0),
        });
        let check = match &caller {
            Caller::Desktop => None,
            Caller::Device { .. } => Some((self.self_weak.clone(), caller.clone())),
        };
        core.next_subscription += 1;
        let id = core.next_subscription;
        if !core.shutting_down {
            core.given_from_now(&caller);
            core.subscribers.push(SubscriberEntry {
                id,
                caller,
                inner: Arc::clone(&inner),
                focus: None,
            });
        }
        Subscription { id, inner, check }
    }

    /// What of `popped` device `caller` may get now: nothing once it lost its right to act
    /// (asked once for the whole batch), and of the rest only what the rule lets it see now.
    pub(crate) fn deliverable(
        &self,
        caller: &Caller,
        popped: Vec<(Envelope, Devices)>,
    ) -> Vec<Envelope> {
        if !self.device_allowed(caller) {
            // Its streams end at once, this one with them.
            if let Caller::Device { id } = caller {
                self.drop_device(id);
            }
            return Vec::new();
        }
        let core = self.lock_core();
        popped
            .into_iter()
            .filter(|(_, devices)| core.devices_may_get(devices))
            .map(|(env, _)| env)
            .collect()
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

    /// Returns all buffered envelopes after `cursor` visible to `caller` now, or
    /// [`Replay::Resync`] if the epoch differs or any envelope after `cursor` has already left
    /// the replay buffer. A device that lost its right to act gets nothing. A device is replayed
    /// nothing older than the first snapshot or stream it was given in this epoch: one given none
    /// yet, or whose cursor lies before that, gets [`Replay::Resync`].
    pub fn since(&self, caller: &Caller, cursor: &Cursor) -> Replay {
        let Some((events, _)) = self.since_scoped(caller, cursor) else {
            return Replay::Resync;
        };
        let mut prev = cursor.seq;
        Replay::Events(
            events
                .into_iter()
                .map(|(mut env, _)| {
                    env.prev = prev;
                    prev = env.seq;
                    env
                })
                .collect(),
        )
    }

    /// [`Engine::since`] before it is sent: each envelope `caller` may get now with whom among
    /// devices it is for (to be checked again as it goes out, [`Engine::deliverable`]), and the
    /// `seq` the replay covers up to; `None` when the caller must take a new snapshot.
    pub(crate) fn since_scoped(
        &self,
        caller: &Caller,
        cursor: &Cursor,
    ) -> Option<(Vec<(Envelope, Devices)>, u64)> {
        let allowed = self.device_allowed(caller);
        let core = self.lock_core();
        if cursor.epoch != core.epoch || cursor.seq > core.seq {
            return None;
        }
        // A removal must never name what a device never saw: nothing from before it came in.
        if !core.replay_allowed(caller, cursor) {
            return None;
        }
        if cursor.seq == core.seq {
            return Some((Vec::new(), core.seq));
        }
        let oldest = core.replay.front()?;
        if oldest.envelope.seq > cursor.seq.saturating_add(1) {
            return None;
        }
        let events = core
            .replay
            .iter()
            .filter(|entry| {
                allowed && entry.envelope.seq > cursor.seq && core.may_get(caller, &entry.audience)
            })
            .map(|entry| (entry.envelope.clone(), entry.audience.devices.clone()))
            .collect();
        Some((events, core.seq))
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
        Op::ItemAppend { thread_id, .. }
        | Op::ItemRemove { thread_id, .. }
        | Op::QueueRemove { thread_id, .. } => Some(thread_id.as_str()),
        Op::QueueUpsert { message } => Some(message.thread_id.as_str()),
        Op::ProjectUpsert { .. }
        | Op::ProjectRemove { .. }
        | Op::LimitsChanged { .. }
        | Op::AgentsChanged => None,
    }
}

/// Who the removal of something is for: the desktop, and devices when they saw it.
pub(super) fn removal_audience(devices_saw_it: bool) -> Audience {
    if devices_saw_it {
        Audience::all()
    } else {
        Audience::desktop_only()
    }
}
