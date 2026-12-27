use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Weak};
use std::thread;
use std::time::Instant;

use relay_core::panic_containment::Contained;

use crate::model::{
    AccessMode, Caller, Failure, FailureClass, Item, ItemKind, ItemStatus, Message, MessageState,
    NoticeLevel, Op, Thread, ThreadState, TurnUsage,
};
use crate::provider::{
    ApprovalAnswer, Provider, ProviderEvent, Reply, Sink, Stop, TurnEnd, TurnFile, TurnRequest,
};
use crate::store::{EndedTurn, StartedTurn, Store, StoreError, TurnEnding};

use super::events::LiveItem;
use super::messages::{
    HELD_RESUMER_TEXT, confirmation_lost, full_started, halt_full, hold_queued_message, left_queue,
    needs_full_confirmation, peek_next_allowed_queued_message, take_next_allowed_queued_message,
};
use super::threads::load_visible_thread;
use super::{
    Core, Engine, EngineError, MAX_AUTO_TITLE_CHARS, STORAGE_ERROR_TEXT, Worker, map_store_err,
    same_provider,
};

pub(super) struct ActiveTurn {
    pub(super) token: u64,
    pub(super) turn: i64,
    pub(super) thread: Thread,
    pub(super) message_id: String,
    /// The access it runs with; `thread` never says full access.
    pub(super) access: AccessMode,
    /// The paired phone whose message it runs.
    pub(super) device: Option<String>,
    started_at: Instant,
    pub(super) stop: Stop,
    /// The owner's Stop was accepted for this turn: it ends as stopped whatever the provider
    /// reports afterwards.
    pub(super) stop_requested: bool,
    pub(super) stop_deadline: Option<Instant>,
    pub(super) keys: HashMap<String, String>,
    /// The turn's items kept in memory, by id; one that is done may be let go of
    /// ([`LIVE_ITEMS_BYTES`](super::LIVE_ITEMS_BYTES)) and is read back from the store if the
    /// provider changes it again.
    pub(super) items: HashMap<String, LiveItem>,
    pub(super) item_order: Vec<String>,
    /// The weights of `items` together.
    pub(super) live_bytes: usize,
    /// The tool calls let go of from `items`, with the paths of their diffs, for the summary.
    pub(super) shed_tools: HashMap<String, Vec<String>>,
    pub(super) pending_approvals: HashMap<String, Reply<ApprovalAnswer>>,
    pub(super) pending_questions: HashMap<String, Reply<String>>,
    pub(super) usage: Option<TurnUsage>,
}

pub(super) struct TurnLaunch {
    engine: Weak<Engine>,
    provider: Arc<dyn Provider>,
    thread_id: String,
    token: u64,
    request: TurnRequest,
    stop: Stop,
    /// The thread had a restore that could be undone until this turn started: its recovery
    /// point goes before the turn's start point is made.
    ends_undo: bool,
}

impl Engine {
    pub fn stop(&self, thread_id: &str) -> Result<(), EngineError> {
        self.stop_for(&Caller::Desktop, thread_id)
    }

    pub(crate) fn stop_for(&self, caller: &Caller, thread_id: &str) -> Result<(), EngineError> {
        let _activity = self.activity_scope();
        let mut wake = false;
        {
            let mut core = self.lock_core();
            let mut thread = load_visible_thread(&core, caller, thread_id)?;
            // Stop also takes away a continuation the thread waited for.
            if let Some(saved) = core.cancel_continuation(thread_id)? {
                thread = saved;
            }

            if let Some(token) = self.stop_running_locked(&mut core, thread_id) {
                // The work it waits for, or left going, ends with it.
                self.stop_given_locked(&mut core, thread_id, token, None);
                wake = true;
            } else if core.unwait(thread_id).is_some() {
                halt_full(&mut core, thread_id);
                thread.state = ThreadState::Idle;
                thread.updated_at = core.store()?.now();
                let saved = core.store()?.save_thread(&thread).map_err(map_store_err)?;
                core.emit_thread_upsert(saved);
                core.drop_stranded_work();
            }
        }
        if wake {
            self.wake_timer();
        }
        Ok(())
    }

    /// The owner's Stop for the running turn of thread `thread_id`, when one runs: its token. The
    /// caller wakes the timer.
    pub(super) fn stop_running_locked(&self, core: &mut Core, thread_id: &str) -> Option<u64> {
        let stop_grace = core.stop_grace;
        let active = core.running.get_mut(thread_id)?;
        active.stop.set();
        active.stop_requested = true;
        active.pending_approvals.clear();
        active.pending_questions.clear();
        if active.stop_deadline.is_none() {
            active.stop_deadline = Some(Instant::now() + stop_grace);
        }
        Some(active.token)
    }

    pub(super) fn fail_turn_for_store_error_locked(
        &self,
        core: &mut Core,
        thread_id: &str,
        token: u64,
    ) -> Vec<TurnLaunch> {
        self.fail_turn_locked(
            core,
            thread_id,
            token,
            Failure {
                class: FailureClass::Unknown,
                text: STORAGE_ERROR_TEXT.to_owned(),
                resets_at: None,
            },
        )
    }

    /// Ends the running turn `token` of `thread_id` as failed with `failure`: its provider is
    /// told to stop, and what waits for the owner is dropped.
    pub(super) fn fail_turn_locked(
        &self,
        core: &mut Core,
        thread_id: &str,
        token: u64,
        failure: Failure,
    ) -> Vec<TurnLaunch> {
        if let Some(active) = core.running.get_mut(thread_id)
            && active.token == token
        {
            active.stop.set();
            active.pending_approvals.clear();
            active.pending_questions.clear();
        }
        self.finish_turn_locked(core, thread_id, token, TurnEnd::Failed(failure))
    }

    fn finish_turn(&self, thread_id: &str, token: u64, end: TurnEnd) {
        let _activity = self.activity_scope();
        let launches = {
            let mut core = self.lock_core();
            // A turn the owner stopped ends as stopped, even when the provider finished or
            // failed at the same moment: the queue must wait as after any stopped turn.
            let stopped = core
                .running
                .get(thread_id)
                .is_some_and(|active| active.token == token && active.stop_requested);
            let end = if stopped { TurnEnd::Interrupted } else { end };
            self.finish_turn_locked(&mut core, thread_id, token, end)
        };
        for launch in launches {
            spawn_turn(launch);
        }
    }

    pub(super) fn finish_turn_locked(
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
        let mark = UnreadMark {
            // Work given to it is for the agent that gave it to read.
            keeps_read: core.keeps_read(thread_id) || core.given.contains_key(&active.message_id),
            stopped_by_owner: active.stop_requested,
        };
        // Drop any waiting approval/question reply handles immediately.
        active.pending_approvals.clear();
        active.pending_questions.clear();

        if core.store.is_none() {
            self.turn_done.notify_all();
            return Vec::new();
        }

        // The items still in progress, the turn summary, the message's end and the thread are
        // saved in one step, and published only once saved. When that fails, the turn fails with
        // the store sentence instead.
        let mut end = end;
        let base_thread = match core.store.as_ref().unwrap().thread(thread_id) {
            Ok(Some(t)) => Some(t),
            Ok(None) => None,
            Err(_) => Some(active.thread.clone()),
        };
        if let Some(base_thread) = base_thread {
            let store = core.store.as_ref().unwrap();
            let mut saved = save_turn_end(store, &active, &base_thread, &end, mark);
            if matches!(saved, Err(ref err) if !matches!(err, StoreError::NotFound(_))) {
                end = TurnEnd::Failed(Failure {
                    class: FailureClass::Unknown,
                    text: STORAGE_ERROR_TEXT.to_owned(),
                    resets_at: None,
                });
                saved = save_turn_end(store, &active, &base_thread, &end, mark);
            }
            match saved {
                Ok(ended) => {
                    for item in ended.items.into_iter().chain(ended.appended) {
                        core.emit_for_thread(Op::ItemUpsert { item });
                    }
                    core.emit_thread_upsert(ended.thread);
                }
                Err(StoreError::NotFound(_)) => {}
                Err(_) => {
                    // Nothing of the end could be saved: the page still learns that the turn is
                    // over; the store ends it as interrupted when Relay starts again.
                    let thread = ended_thread(&base_thread, &end, store.now(), mark);
                    core.emit_thread_upsert(thread);
                }
            }
        }
        core.settle_work(&active.message_id);
        let completed_turn = matches!(end, TurnEnd::Completed);
        if !completed_turn {
            self.stop_given_locked(core, thread_id, token, None);
        }
        // A turn that failed or was stopped halts its queue: a waiting message that asks for
        // full access needs the owner's confirmation again before it runs.
        if !completed_turn {
            halt_full(core, thread_id);
        }
        // A turn that hit a limit or found its account signed out says so beside the session
        // before the next reading does.
        if let TurnEnd::Failed(failure) = &end {
            // A turn of a provider replaced while it ran says nothing about the CLI that runs
            // the agent's turns now.
            let current = core.workers.get(&token).is_none_or(|worker| {
                core.providers
                    .get(&active.thread.agent)
                    .is_some_and(|now| same_provider(now, &worker.provider))
            });
            core.limits_turn_failed(&active.thread, failure, current);
        }

        self.turn_done.notify_all();

        let mut launches = Vec::new();
        if core.shutting_down {
            return launches;
        }

        // What the turn left running in the background is read now, outside the lock. Until that
        // read comes back, an agent that keeps commands between turns may still be writing in
        // the thread's folder.
        if !core.removing.contains(thread_id) {
            let keeps_commands = core
                .workers
                .get(&token)
                .map(|worker| &worker.provider)
                .or_else(|| core.providers.get(&active.thread.agent))
                .is_some_and(|provider| provider.reports_background_commands());
            if keeps_commands {
                core.commands.mark_unread(thread_id);
            }
            core.read_commands_soon(thread_id);
            self.wake_timer();
        }

        // Rule 7: after a completed turn, this thread's next queued message runs automatically.
        if completed_turn
            && !core.removing.contains(thread_id)
            && let Ok(queued) = core.store.as_ref().unwrap().queued(thread_id)
            && !queued.is_empty()
        {
            let sub = active.thread.parent_id.is_some();
            if core.slot_free(sub) && !core.wait_queue.iter().any(|waiting| waiting.sub == sub) {
                // A message that asks for full access and waited across a halt stays waiting
                // for the owner's confirmation; the thread is idle with its queue.
                if let Ok(Some(thread)) = core.store.as_ref().unwrap().thread(thread_id)
                    && let Ok(Some(next_msg)) = take_next_allowed_queued_message(core, &thread)
                    && !needs_full_confirmation(core, &next_msg)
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
                core.wait_for_slot(&thread, None, None);
            }
        }

        launches.extend(self.launch_waiting_locked(core));
        launches
    }

    /// Starts waiting threads oldest-first while slots remain free. A thread whose commands
    /// `thread.stopCommands` ends now keeps its place. Who asked for a thread's run is asked
    /// again: a paired device that may no longer run its next message ([`resumer_lost`]) starts
    /// nothing, and the message waits as a held one does. A continuation's run starts only the
    /// message it runs, as it would have at its time.
    pub(super) fn launch_waiting_locked(&self, core: &mut Core) -> Vec<TurnLaunch> {
        let mut launches = Vec::new();
        if core.shutting_down || core.store.is_none() {
            return launches;
        }
        while let Some(waiting) = core
            .wait_queue
            .iter()
            .position(|next| core.slot_free(next.sub) && !core.commands.ending(&next.thread_id))
            .and_then(|at| core.wait_queue.remove(at))
        {
            let next_tid = waiting.thread_id.clone();
            if core.removing.contains(&next_tid) || core.running.contains_key(&next_tid) {
                continue;
            }
            let Ok(Some(mut thread)) = core.store.as_ref().unwrap().thread(&next_tid) else {
                continue;
            };
            if let Some(at) = waiting.continuation {
                match self.launch_waiting_continuation(core, thread, at, waiting.by) {
                    Ok(launch) => launches.extend(launch),
                    Err(err) => core.continuation_failed(&next_tid, err),
                }
                continue;
            }
            if let Some(by) = &waiting.by
                && let Ok(Some(next)) = resumer_lost(core, by, &thread)
            {
                let _ = hold_queued_message(core, &thread, &next, HELD_RESUMER_TEXT);
                halt_full(core, &next_tid);
                if thread.state == ThreadState::Queued {
                    thread.state = ThreadState::Idle;
                    thread.updated_at = core.store.as_ref().unwrap().now();
                    if let Ok(saved) = core.store.as_ref().unwrap().save_thread(&thread) {
                        core.emit_thread_upsert(saved);
                    }
                }
                continue;
            }
            match take_next_allowed_queued_message(core, &thread) {
                Ok(Some(next_msg)) if !needs_full_confirmation(core, &next_msg) => {
                    if let Ok((_, Some(launch))) =
                        start_turn_locked(core, &self.self_weak, thread, next_msg)
                    {
                        launches.push(launch);
                    }
                }
                // Nothing to run, or a message that asks for full access and needs the owner's
                // confirmation again (the one confirmed was removed while it waited): the
                // thread is idle with its queue.
                Ok(_) => {
                    halt_full(core, &next_tid);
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
        core.drop_stranded_work();
        launches
    }
}

/// The waiting message of `thread` that `by` (who asked for its run) may no longer start, when
/// that is so: `by` is a paired device that is not paired any more, may not see the thread now,
/// or may not use the full access the message asks for. The desktop may always.
fn resumer_lost(core: &Core, by: &Caller, thread: &Thread) -> Result<Option<Message>, EngineError> {
    let Caller::Device { id } = by else {
        return Ok(None);
    };
    let Some((next, held)) = peek_next_allowed_queued_message(core, thread)? else {
        return Ok(None);
    };
    // What taking the message holds back or fails by itself (a phone's own message, one held for
    // its sender, a full access confirmation that no longer counts), it says so with its own
    // notice.
    if held.is_some()
        || next.device.as_deref() == Some(id.as_str())
        || confirmation_lost(core, &next)
    {
        return Ok(None);
    }
    let lost = !core.device_allowed(by)
        || !core.device_may_see(thread)?
        || (next.options.access == AccessMode::Full && !core.policy.full_on_phone(id));
    Ok(lost.then_some(next))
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

/// Tells the engine that a turn's worker has returned, whichever way it ends: dropped last in the
/// worker, or with the worker's closure when its thread could not be started.
struct WorkerEnd {
    engine: Weak<Engine>,
    token: u64,
}

impl Drop for WorkerEnd {
    fn drop(&mut self) {
        if let Some(engine) = self.engine.upgrade() {
            engine.worker_ended(self.token);
        }
    }
}

/// Fails the turn when its provider panics. While armed, the worker's thread is contained
/// ([`Contained`]): such a panic unwinds only this thread and Relay goes on. Disarmed once the
/// provider returned, so a panic after that ends Relay like any other.
struct PanicGuard {
    engine: Weak<Engine>,
    thread_id: String,
    token: u64,
    armed: Option<Contained>,
}

impl Drop for PanicGuard {
    fn drop(&mut self) {
        if self.armed.is_some()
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

pub(super) fn spawn_turn(launch: TurnLaunch) {
    let TurnLaunch {
        engine,
        provider,
        thread_id,
        token,
        request,
        stop,
        ends_undo,
    } = launch;
    let thread_name = format!("relay-turn-{token}");
    let fallback_engine = engine.clone();
    let fallback_tid = thread_id.clone();
    let worker = WorkerEnd {
        engine: engine.clone(),
        token,
    };

    let spawn_res = thread::Builder::new().name(thread_name).spawn(move || {
        // Bound first, so it drops last: after the turn was finished, even by a panic.
        let _worker = worker;
        let mut guard = PanicGuard {
            engine: engine.clone(),
            thread_id: thread_id.clone(),
            token,
            armed: Some(Contained::enter()),
        };
        // Bind `request` after `guard` so its `OpenAccount` guard drops before `PanicGuard::drop`
        // notifies the engine if the provider panics.
        let request = request;
        let sink = TurnSink {
            engine: engine.clone(),
            thread_id: thread_id.clone(),
            token,
        };
        // A thread with a live working copy gets a restore point before its agent runs and one
        // after: in the copy's folder as checked when the turn started, outside the engine's lock.
        // The end point is made once the agent's run returned; a command it left running in the
        // background may still write in the copy after that.
        let copy = request
            .thread
            .worktree
            .as_ref()
            .is_some_and(|worktree| !worktree.removed)
            .then(|| (request.folder.clone(), request.thread.turn));
        if let Some((folder, turn)) = &copy
            && let Some(engine) = engine.upgrade()
        {
            engine.restore_point_at_start(&thread_id, token, *turn, folder, ends_undo);
        }
        // Stop pressed while the start point was made: the agent never runs.
        let ran = copy.is_none() || !stop.is_set();
        let end = if ran {
            provider.run_turn(&request, &sink, &stop)
        } else {
            TurnEnd::Interrupted
        };
        drop(request);
        guard.armed = None;
        if let Some(engine) = engine.upgrade() {
            if ran && let Some((folder, turn)) = &copy {
                engine.restore_point_at_end(&thread_id, token, *turn, folder);
            }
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
    // The turn's worker counts as running from now on: the host learns it.
    if let Some(engine) = fallback_engine.upgrade() {
        engine.publish_activity();
    }
}

/// Saves the end of `active`'s turn as `end` in one step: every item still in progress (waiting
/// approvals and questions are always cancelled), the turn summary, a notice when it was stopped,
/// the message's end and the thread.
fn save_turn_end(
    store: &Store,
    active: &ActiveTurn,
    base_thread: &Thread,
    end: &TurnEnd,
    mark: UnreadMark,
) -> Result<EndedTurn, StoreError> {
    let default_end_status = if matches!(end, TurnEnd::Completed) {
        ItemStatus::Completed
    } else {
        ItemStatus::Cancelled
    };
    let items: Vec<Item> = active
        .item_order
        .iter()
        .filter_map(|item_id| active.items.get(item_id))
        .filter(|live| live.item.status == ItemStatus::InProgress)
        .map(|live| {
            let mut item = live.item.clone();
            item.status = match item.kind {
                ItemKind::Approval { .. } | ItemKind::Question { .. } => ItemStatus::Cancelled,
                _ => default_end_status,
            };
            item
        })
        .collect();

    let duration_ms = i64::try_from(active.started_at.elapsed().as_millis()).unwrap_or(i64::MAX);
    let mut steps: u32 = 0;
    let mut files: Vec<String> = Vec::new();
    let mut seen_files: HashSet<String> = HashSet::new();
    for item_id in &active.item_order {
        let paths: Vec<&String> = match active.items.get(item_id) {
            Some(live) => match &live.item.kind {
                ItemKind::ToolCall { diffs, .. } => diffs.iter().map(|d| &d.path).collect(),
                _ => continue,
            },
            // A tool call let go of from memory still counts, with the files it changed.
            None => match active.shed_tools.get(item_id) {
                Some(paths) => paths.iter().collect(),
                None => continue,
            },
        };
        steps = steps.saturating_add(1);
        for path in paths {
            if seen_files.insert(path.clone()) {
                files.push(path.clone());
            }
        }
    }
    let mut appended = vec![ItemKind::TurnSummary {
        duration_ms,
        steps,
        files,
        usage: active.usage.clone(),
    }];
    if matches!(end, TurnEnd::Interrupted) {
        appended.push(ItemKind::Notice {
            level: NoticeLevel::Info,
            code: "stopped".to_owned(),
            text: "Turn stopped.".to_owned(),
        });
    }

    let message_state = match end {
        TurnEnd::Completed => MessageState::Completed,
        TurnEnd::Failed(_) => MessageState::Failed,
        TurnEnd::Interrupted => MessageState::Interrupted,
    };
    let thread = ended_thread(base_thread, end, store.now(), mark);
    store.end_turn(TurnEnding {
        thread: &thread,
        turn: active.turn,
        message_id: &active.message_id,
        message_state,
        items: &items,
        appended,
    })
}

/// Whether the end of a turn marks its thread unread: when it completed, failed, or stopped
/// without the owner's Stop, unless the thread keeps read ([`Core::keeps_read`]).
#[derive(Clone, Copy, Debug)]
struct UnreadMark {
    keeps_read: bool,
    stopped_by_owner: bool,
}

impl UnreadMark {
    fn marks(self, end: &TurnEnd) -> bool {
        !self.keeps_read
            && match end {
                TurnEnd::Completed | TurnEnd::Failed(_) => true,
                TurnEnd::Interrupted => !self.stopped_by_owner,
            }
    }
}

/// `thread` as a turn that ended as `end` leaves it. Its unread mark is set as `mark` says, and
/// otherwise left as it was.
fn ended_thread(thread: &Thread, end: &TurnEnd, now: i64, mark: UnreadMark) -> Thread {
    let mut thread = thread.clone();
    if mark.marks(end) {
        thread.unread = true;
    }
    match end {
        TurnEnd::Completed => {
            thread.state = ThreadState::Idle;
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
    thread.updated_at = now;
    thread
}

/// Ends a turn that never reached its provider: the message and the thread are saved as failed in
/// one step, and published once saved. `shown`: the page was told the turn started, so it learns
/// that it failed even when the store cannot save that.
fn fail_turn_start_locked(
    core: &mut Core,
    mut thread: Thread,
    message_id: &str,
    failure: Failure,
    shown: bool,
) -> Option<Message> {
    core.limits_turn_failed(&thread, &failure, true);
    halt_full(core, &thread.id);
    thread.state = ThreadState::Failed;
    thread.error = Some(failure);
    // A turn that failed before it reached its agent ended as failed, like any other.
    if !core.keeps_read(&thread.id) && !core.given.contains_key(message_id) {
        thread.unread = true;
    }
    let Ok(store) = core.store() else {
        return None;
    };
    thread.updated_at = store.now();
    let turn = thread.turn;
    match store.end_turn(TurnEnding {
        thread: &thread,
        turn,
        message_id,
        message_state: MessageState::Failed,
        items: &[],
        appended: Vec::new(),
    }) {
        Ok(ended) => {
            left_queue(core, &thread.id, message_id);
            core.emit_thread_upsert(ended.thread);
            core.settle_work(message_id);
            Some(ended.message)
        }
        Err(_) => {
            if shown {
                core.emit_thread_upsert(thread);
            }
            core.settle_work(message_id);
            None
        }
    }
}

pub(super) fn start_turn_locked(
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
    // The message starts now: a confirmation of full access it had is used up, and so is a
    // continuation the thread waited for (the store takes it away with the start).
    full_started(core, &thread.id, &message.id);
    core.continuations.remove(&thread.id);

    // The project's folder is resolved again: one that no longer leads where it led when the
    // project was added runs nothing, nor one that overlaps Relay's own data folder for a message
    // a phone sent. A thread with a working copy runs in the copy, checked the same way, never in
    // the project's folder. The provider runs in the folder as resolved and checked here, never
    // in the stored path, which a link changed meanwhile could lead elsewhere.
    let folder = match core.checked_thread_folder(&thread, message.device.is_some())? {
        Ok(folder) => folder,
        Err(why) => {
            let failure = Failure {
                class: FailureClass::Validation,
                text: why.to_owned(),
                resets_at: None,
            };
            let ended = fail_turn_start_locked(core, thread, &message.id, failure, true);
            return Ok((ended.unwrap_or(message), None));
        }
    };

    let (files, native_record, runs) = {
        let store = core.store()?;
        let native_record = store.native_record(&thread.id).map_err(map_store_err)?;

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
        (files, native_record, store.runs_folder())
    };

    let now = core.store()?.now();
    let before = thread.clone();
    // The store takes the undo of the last restore away with the start.
    let ends_undo = thread.restore.is_some();
    let is_first_turn = thread.turn == 0;
    thread.turn += 1;
    let mut fallback_titled = false;
    if is_first_turn && thread.title.is_empty() {
        let title = fallback_title(&message.text);
        if !title.is_empty() {
            thread.title = title;
            fallback_titled = true;
        }
    }
    thread.error = None;
    thread.state = ThreadState::Running;
    thread.model = message.options.model.clone();
    thread.effort = message.options.effort.clone();
    // Full access is confirmed per message and lasts for that turn only: it never becomes the
    // thread's access.
    if message.options.access != AccessMode::Full {
        thread.access = message.options.access;
    }
    thread.updated_at = now;

    // The thread, the owner's item and the message's start are saved in one step and published
    // only once saved. When that fails nothing of the start was saved, and the turn fails with
    // the store sentence (a crash at that point leaves the message waiting, with no item).
    let user_message = ItemKind::UserMessage {
        text: message.text.clone(),
        attachments: message.attachments.clone(),
        client_msg_id: Some(message.id.clone()),
    };
    let started = match core.store()?.start_turn(&thread, &message.id, user_message) {
        Ok(started) => started,
        Err(err) => {
            fail_turn_start_locked(
                core,
                before,
                &message.id,
                Failure {
                    class: FailureClass::Unknown,
                    text: STORAGE_ERROR_TEXT.to_owned(),
                    resets_at: None,
                },
                false,
            );
            return Err(map_store_err(err));
        }
    };
    let StartedTurn {
        thread: saved_thread,
        item: user_item,
        message: started_msg,
    } = started;
    if fallback_titled {
        core.fallback_titles.insert(saved_thread.id.clone());
    }
    left_queue(core, &saved_thread.id, &started_msg.id);
    core.emit_thread_upsert(saved_thread.clone());
    core.emit_for_thread(Op::ItemUpsert { item: user_item });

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
                let ended = fail_turn_start_locked(core, saved_thread, &message.id, failure, true);
                return Ok((ended.unwrap_or(started_msg), None));
            }
        },
        None => None,
    };

    let token = core.next_token;
    core.next_token += 1;
    let stop = Stop::new();
    // From here on the turn is launched: its worker counts as running until it has returned.
    core.workers.insert(
        token,
        Worker {
            provider: Arc::clone(&provider),
            thread_id: saved_thread.id.clone(),
        },
    );

    core.running.insert(
        saved_thread.id.clone(),
        ActiveTurn {
            token,
            turn: saved_thread.turn,

            thread: saved_thread.clone(),
            message_id: started_msg.id.clone(),
            access: started_msg.options.access,
            device: started_msg.device.clone(),
            started_at: Instant::now(),
            stop: stop.clone(),
            stop_requested: false,
            stop_deadline: None,
            keys: HashMap::new(),
            items: HashMap::new(),
            item_order: Vec::new(),
            live_bytes: 0,
            shed_tools: HashMap::new(),
            pending_approvals: HashMap::new(),
            pending_questions: HashMap::new(),
            usage: None,
        },
    );

    let started_by = match &started_msg.device {
        Some(id) => Caller::Device { id: id.clone() },
        None => Caller::Desktop,
    };
    let access = started_msg.options.access;
    let agents = core.agents_server(engine_weak, &saved_thread, access, &started_by);
    let request = TurnRequest {
        thread: saved_thread.clone(),
        folder,
        message_id: started_msg.id.clone(),
        options: started_msg.options.clone(),
        text: started_msg.text.clone(),
        files,
        account: open_account,
        native_record,
        agents,
        runs,
    };

    let launch = TurnLaunch {
        engine: engine_weak.clone(),
        provider,
        thread_id: saved_thread.id,
        token,
        request,
        stop,
        ends_undo,
    };

    Ok((started_msg, Some(launch)))
}

pub(super) fn active_thread_state(active: &ActiveTurn) -> ThreadState {
    if !active.pending_approvals.is_empty() {
        ThreadState::WaitingApproval
    } else if !active.pending_questions.is_empty() {
        ThreadState::WaitingInput
    } else {
        ThreadState::Running
    }
}

/// First non-empty line of a turn's message, trimmed and cut to at most 80 characters on a word
/// boundary where possible.
pub(super) fn fallback_title(text: &str) -> String {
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
