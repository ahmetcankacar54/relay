use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Weak};
use std::thread;
use std::time::Instant;

use crate::model::{
    AccessMode, Caller, Failure, FailureClass, ItemKind, ItemStatus, Message, MessageState,
    NoticeLevel, Op, Thread, ThreadState, TurnUsage,
};
use crate::provider::{
    ApprovalAnswer, Provider, ProviderEvent, Reply, Sink, Stop, TurnEnd, TurnFile, TurnRequest,
};

use super::events::LiveItem;
use super::messages::take_next_allowed_queued_message;
use super::threads::load_visible_thread;
use super::{
    Core, Engine, EngineError, MAX_AUTO_TITLE_CHARS, MAX_RUNNING, STORAGE_ERROR_TEXT, map_store_err,
};

pub(super) struct ActiveTurn {
    pub(super) token: u64,
    pub(super) turn: i64,
    pub(super) project_id: String,
    pub(super) thread: Thread,
    message_id: String,
    started_at: Instant,
    pub(super) stop: Stop,
    /// The owner's Stop was accepted for this turn: it ends as stopped whatever the provider
    /// reports afterwards.
    pub(super) stop_requested: bool,
    pub(super) stop_deadline: Option<Instant>,
    pub(super) keys: HashMap<String, String>,
    pub(super) items: HashMap<String, LiveItem>,
    pub(super) item_order: Vec<String>,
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
}

impl Engine {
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
                active.stop_requested = true;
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

    pub(super) fn fail_turn_for_store_error_locked(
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

pub(super) fn spawn_turn(launch: TurnLaunch) {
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

    let (folder, files, native_record) = {
        let store = core.store()?;
        let project = store
            .project(&thread.project_id)
            .map_err(map_store_err)?
            .ok_or(EngineError::NotFound)?;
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
        (PathBuf::from(project.path), files, native_record)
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
    // Full access is confirmed per message and lasts for that turn only: it never becomes the
    // thread's access.
    if message.options.access != AccessMode::Full {
        thread.access = message.options.access;
    }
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
            stop_requested: false,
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
        native_record,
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
