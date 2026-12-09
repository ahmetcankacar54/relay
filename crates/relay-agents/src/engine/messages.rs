use std::sync::Weak;

use crate::model::{
    AccessMode, Caller, ItemKind, ItemStatus, Message, MessageState, NoticeLevel, Op, Thread,
    ThreadState, TurnOptions,
};

use super::threads::{load_visible_thread, stored_access};
use super::turns::{TurnLaunch, spawn_turn, start_turn_locked};
use super::{
    Core, Engine, EngineError, MAX_ATTACHMENTS_PER_MESSAGE, MAX_QUEUED_PER_THREAD, MAX_RUNNING,
    NewMessage, Sent, map_store_err,
};

const RESUME_FULL_TEXT: &str =
    "The next message asks for full access. Confirm full access again to run it.";
const RESUME_CHANGED_TEXT: &str = "The waiting message changed; look at it again.";
const QUEUE_FULL_TEXT: &str =
    "A session can hold at most 50 waiting messages. Wait for some of them to run, or remove some.";

impl Engine {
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
            let thread = load_visible_thread(&core, caller, thread_id)?;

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

            // A message carries at most five images, each once, each of this thread. One that
            // another message of this thread carries is fine: "Try again" sends a failed message
            // once more with its images. The message takes them in the transaction that queues it.
            if message.attachments.len() > MAX_ATTACHMENTS_PER_MESSAGE {
                return Err(EngineError::Invalid(format!(
                    "A message can carry at most {MAX_ATTACHMENTS_PER_MESSAGE} images."
                )));
            }
            {
                let mut seen = std::collections::HashSet::new();
                if !message.attachments.iter().all(|id| seen.insert(id)) {
                    return Err(EngineError::Invalid(
                        "A message cannot carry the same image twice.".to_owned(),
                    ));
                }
            }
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

            // A thread holds at most `MAX_QUEUED_PER_THREAD` waiting messages: each keeps its
            // images until it runs or is removed.
            if core
                .store()?
                .queued(thread_id)
                .map_err(map_store_err)?
                .len()
                >= MAX_QUEUED_PER_THREAD
            {
                return Err(EngineError::Invalid(QUEUE_FULL_TEXT.to_owned()));
            }

            // A send to a thread that runs nothing starts the oldest waiting message. When that is
            // an older one that asks for full access, it needs the owner's confirmation again
            // (`thread.resume` with `full` and its id), so the send is refused and nothing is
            // queued.
            if !core.running.contains_key(thread_id)
                && !core.wait_queue.iter().any(|id| id == thread_id)
                && peek_next_allowed_queued_message(&core, &thread)?
                    .is_some_and(|next| needs_full_confirmation(&core, &next))
            {
                return Err(EngineError::Invalid(RESUME_FULL_TEXT.to_owned()));
            }

            // A message without options takes the thread's settings, which never include full
            // access (a thread stored before that rule keeps its agent's ask mode instead).
            let options = message.options.unwrap_or_else(|| TurnOptions {
                model: thread.model.clone(),
                effort: thread.effort.clone(),
                access: stored_access(&provider.capabilities(), thread.access),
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
            // The owner chose full access for this very message just now: it starts without a
            // new confirmation, unless its queue halts before it runs.
            if stored_msg.options.access == AccessMode::Full {
                confirm_full(&mut core, thread_id, &stored_msg.id);
            }

            // From here on the message is stored, and the send has succeeded whatever follows: a
            // later step that fails leaves the message waiting (or failed, when its start
            // failed). The answer says which, so the page never sends it again as new.
            let launch = after_enqueue(&mut core, &self.self_weak, thread, now);
            let current = core
                .store()
                .ok()
                .and_then(|store| store.message(&stored_msg.id).ok().flatten())
                .unwrap_or(stored_msg);
            let queued = current.state == MessageState::Queued;
            (
                Sent {
                    message: current,
                    queued,
                },
                launch,
            )
        };

        if let Some(launch) = launch {
            spawn_turn(launch);
        }
        Ok(sent)
    }

    /// Runs the thread's next waiting message. A message that asks for full access is refused
    /// here; `thread.resume` with `full: true` and the message's id confirms it again.
    pub fn resume(&self, thread_id: &str) -> Result<(), EngineError> {
        self.resume_for(&Caller::Desktop, thread_id, None)
    }

    /// `full_for`: the caller confirmed full access again for this waiting message. It runs only
    /// while it is still the next waiting message and asks for full access; otherwise the call is
    /// refused and nothing starts.
    pub(crate) fn resume_for(
        &self,
        caller: &Caller,
        thread_id: &str,
        full_for: Option<&str>,
    ) -> Result<(), EngineError> {
        let launch = {
            let mut core = self.lock_core();
            let mut thread = load_visible_thread(&core, caller, thread_id)?;

            if core.running.contains_key(thread_id)
                || core.wait_queue.iter().any(|id| id == thread_id)
            {
                return Ok(());
            }
            if !core.providers.contains_key(&thread.agent) {
                return Err(EngineError::NoProvider);
            }

            let next = peek_next_allowed_queued_message(&core, &thread)?;
            if let Some(confirmed) = full_for {
                match next.as_ref() {
                    Some(next)
                        if next.id == confirmed && next.options.access == AccessMode::Full =>
                    {
                        confirm_full(&mut core, thread_id, confirmed);
                    }
                    _ => return Err(EngineError::Invalid(RESUME_CHANGED_TEXT.to_owned())),
                }
            } else if next
                .as_ref()
                .is_some_and(|next| needs_full_confirmation(&core, next))
            {
                return Err(EngineError::Invalid(RESUME_FULL_TEXT.to_owned()));
            }

            let Some(next_msg) = take_next_allowed_queued_message(&mut core, &thread)? else {
                return Ok(());
            };
            // The same message as looked at above: taking refuses only the ones before it.
            if needs_full_confirmation(&core, &next_msg) {
                return Err(EngineError::Invalid(RESUME_CHANGED_TEXT.to_owned()));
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
        full_started(&mut core, thread_id, message_id);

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
}

/// What follows a message a send has just stored: the thread's update, and the start of its next
/// waiting message when it runs nothing. Nothing here fails the send: a step that fails leaves
/// the message waiting, or failed when its start failed.
fn after_enqueue(
    core: &mut Core,
    engine_weak: &Weak<Engine>,
    mut thread: Thread,
    now: i64,
) -> Option<TurnLaunch> {
    let thread_id = thread.id.clone();
    let already_running = core.running.contains_key(&thread_id);
    let already_waiting = core.wait_queue.iter().any(|id| *id == thread_id);

    if already_running || already_waiting {
        thread.updated_at = now;
        if let Ok(saved) = save_thread(core, &thread) {
            core.emit_thread_upsert(saved);
        }
        None
    } else if core.running.len() >= MAX_RUNNING {
        thread.state = ThreadState::Queued;
        thread.updated_at = now;
        if let Ok(saved) = save_thread(core, &thread) {
            core.emit_thread_upsert(saved);
        }
        // It waits for a free slot even when its state could not be saved.
        core.wait_queue.push_back(thread_id);
        None
    } else {
        match take_next_allowed_queued_message(core, &thread) {
            Ok(Some(next_msg)) => start_turn_locked(core, engine_weak, thread, next_msg)
                .ok()
                .and_then(|(_, launch)| launch),
            _ => None,
        }
    }
}

fn save_thread(core: &Core, thread: &Thread) -> Result<Thread, EngineError> {
    core.store()?.save_thread(thread).map_err(map_store_err)
}

/// Whether `message` may start only once the owner confirms full access for it again: it asks
/// for full access and was not confirmed since its queue last halted.
pub(super) fn needs_full_confirmation(core: &Core, message: &Message) -> bool {
    message.options.access == AccessMode::Full
        && !core
            .full_confirmed
            .get(&message.thread_id)
            .is_some_and(|ids| ids.contains(&message.id))
}

/// The owner confirmed full access for this waiting message.
fn confirm_full(core: &mut Core, thread_id: &str, message_id: &str) {
    core.full_confirmed
        .entry(thread_id.to_owned())
        .or_default()
        .insert(message_id.to_owned());
}

/// The thread's queue halted (a turn failed or was stopped, a start failed, a wait for a slot was
/// stopped, the thread is removed): every waiting message that asks for full access needs a new
/// confirmation before it runs.
pub(super) fn halt_full(core: &mut Core, thread_id: &str) {
    core.full_confirmed.remove(thread_id);
}

/// A message started or left the queue: its confirmation is used up.
pub(super) fn full_started(core: &mut Core, thread_id: &str, message_id: &str) {
    if let Some(ids) = core.full_confirmed.get_mut(thread_id) {
        ids.remove(message_id);
        if ids.is_empty() {
            core.full_confirmed.remove(thread_id);
        }
    }
}

fn is_queued_message_allowed(
    core: &Core,
    thread: &Thread,
    message: &Message,
) -> Result<bool, EngineError> {
    let Some(device_id) = message.device.as_deref() else {
        return Ok(true);
    };
    // A device removed since it queued the message does not start it.
    if !core.device_allowed(&Caller::Device {
        id: device_id.to_owned(),
    }) {
        return Ok(false);
    }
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
    full_started(core, &thread.id, &message.id);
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

/// The waiting message that would start next, without refusing the ones that may not run.
fn peek_next_allowed_queued_message(
    core: &Core,
    thread: &Thread,
) -> Result<Option<Message>, EngineError> {
    let queued = core.store()?.queued(&thread.id).map_err(map_store_err)?;
    for msg in queued {
        if is_queued_message_allowed(core, thread, &msg)? {
            return Ok(Some(msg));
        }
    }
    Ok(None)
}

pub(super) fn take_next_allowed_queued_message(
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
