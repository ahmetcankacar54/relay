use std::sync::Weak;

use crate::model::{
    AccessMode, Caller, ItemKind, ItemStatus, Message, MessageState, NoticeLevel, Op, Thread,
    ThreadState, TurnOptions,
};

use super::threads::{load_visible_thread, stored_access};
use super::turns::{TurnLaunch, spawn_turn, start_turn_locked};
use super::{
    Core, Engine, EngineError, MAX_ATTACHMENTS_PER_MESSAGE, MAX_QUEUED_PER_THREAD, NewMessage,
    Sent, map_store_err, plain_model_and_effort,
};

pub(super) const RESUME_FULL_TEXT: &str =
    "The next message asks for full access. Confirm full access again to run it.";
pub(super) const RESUME_CHANGED_TEXT: &str = "The waiting message changed; look at it again.";
const QUEUE_FULL_TEXT: &str =
    "A session can hold at most 50 waiting messages. Wait for some of them to run, or remove some.";
pub(super) const FULL_NOT_ON_DEVICE_TEXT: &str = "Full access is not allowed from this device.";
/// Why a message a phone queued waits and does not run: the session is not open to phones now.
pub const HELD_HIDDEN_TEXT: &str = "A message sent from a phone waits here and does not run, because this session is not open to phones now. Remove it, or open the session to phones again.";
/// Why a message a phone queued waits and does not run: it asks for full access, which that
/// phone may not use now.
pub const HELD_FULL_TEXT: &str = "A message sent from a phone asks for full access, which that phone may not use now, so it waits here and does not run. Remove it, or let that phone use full access.";
/// Why a message that asks for full access waits and does not run although it may: its full
/// access was confirmed from a phone (the message itself written on this computer, or on another
/// phone) that is not paired any more or may not use full access now. Notice code
/// `held-full-confirmed`.
pub const HELD_FULL_CONFIRMED_TEXT: &str = "A message whose full access was confirmed from a phone waits here and does not run, because that phone may not use full access now. Confirm full access on this computer, or remove the message.";
/// Why a message a phone queued waits and does not run: Relay cannot check yet whether that phone
/// is still paired (phone access has not started since Relay opened).
pub const HELD_UNCHECKED_TEXT: &str = "A message sent from a phone waits here and does not run, because Relay cannot check yet that the phone is still paired. Continue the session once phone access is on, or remove it.";
/// Why a waiting message does not start although a phone asked to run it (`thread.resume`, a send
/// or a continuation, waiting for a free slot): when it would start, that phone is not paired any
/// more, may not see the session now, or may not use the full access the message asks for. Notice
/// code `held-resumer`.
pub const HELD_RESUMER_TEXT: &str = "A phone asked this session to go on, but that phone may not run its waiting message now, so the message waits here. Continue the session on this computer, or remove the message.";
/// Why a message a phone queued failed without running: the phone is not paired any more.
pub const SENDER_GONE_TEXT: &str =
    "The phone that sent a waiting message is not paired any more, so the message did not run.";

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
        // The model and the effort a message names are plain names, whoever sends it.
        if let Some(options) = message.options.as_mut() {
            (options.model, options.effort) =
                plain_model_and_effort(options.model.take(), options.effort.take())?;
        }

        let (sent, launch) = {
            let mut core = self.lock_core();
            // For a device: the rule, which covers the thread's project and account.
            let thread = load_visible_thread(&core, caller, thread_id)?;

            if let Caller::Device { id: device_id } = caller {
                let effective_access = message
                    .options
                    .as_ref()
                    .map_or(thread.access, |opts| opts.access);
                if effective_access == AccessMode::Full && !core.policy.full_on_phone(device_id) {
                    return Err(EngineError::Forbidden(FULL_NOT_ON_DEVICE_TEXT.to_owned()));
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
                    // Another caller's unsent image is to a device as one that is not there.
                    if super::attachments::device_may_touch(store, caller, att_id).is_err() {
                        return Err(EngineError::Invalid(format!(
                            "Unknown attachment: {att_id}."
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
            // A device that may not use full access never starts a waiting message that asks for
            // it, also one the desktop queued.
            if !core.running.contains_key(thread_id)
                && !core.is_waiting(thread_id)
                && let Some((next, None)) = peek_next_allowed_queued_message(&core, &thread)?
            {
                if needs_full_confirmation(&core, &next) {
                    return Err(EngineError::Invalid(RESUME_FULL_TEXT.to_owned()));
                }
                if let Caller::Device { id: device_id } = caller
                    && next.options.access == AccessMode::Full
                    && !core.policy.full_on_phone(device_id)
                {
                    return Err(EngineError::Forbidden(FULL_NOT_ON_DEVICE_TEXT.to_owned()));
                }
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
            // A later message takes the place of a continuation the thread waited for (the send
            // stands even when that cannot be saved: the start of its turn takes it away too).
            let thread = if thread.continue_at.is_some() {
                core.cancel_continuation(thread_id)
                    .ok()
                    .flatten()
                    .unwrap_or(thread)
            } else {
                thread
            };
            // The owner chose full access for this very message just now: it starts without a
            // new confirmation, unless its queue halts before it runs.
            if stored_msg.options.access == AccessMode::Full {
                confirm_full(&mut core, thread_id, &stored_msg.id, caller);
            }

            // From here on the message is stored, and the send has succeeded whatever follows: a
            // later step that fails leaves the message waiting (or failed, when its start
            // failed). The answer says which, so the page never sends it again as new.
            // A message that starts (or fails to) at once was never seen waiting: nobody is told
            // that it left the queue.
            core.quiet_start = Some(stored_msg.id.clone());
            let launch = after_enqueue(&mut core, &self.self_weak, thread, now, caller);
            core.quiet_start = None;
            let current = core
                .store()
                .ok()
                .and_then(|store| store.message(&stored_msg.id).ok().flatten())
                .unwrap_or(stored_msg);
            let queued = current.state == MessageState::Queued;
            // Every page with the thread learns that it waits, whoever sent it.
            if queued {
                core.emit_for_thread(Op::QueueUpsert {
                    message: current.clone(),
                });
            }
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

            if core.running.contains_key(thread_id) || core.is_waiting(thread_id) {
                return Ok(());
            }
            if !core.providers.contains_key(&thread.agent) {
                return Err(EngineError::NoProvider);
            }
            check_resume(&mut core, caller, &thread, full_for)?;

            let Some(next_msg) = take_next_allowed_queued_message(&mut core, &thread)? else {
                return Ok(());
            };
            // The same message as looked at above: taking refuses only the ones before it.
            if needs_full_confirmation(&core, &next_msg) {
                return Err(EngineError::Invalid(RESUME_CHANGED_TEXT.to_owned()));
            }
            // The thread goes on now: a continuation it waited for is taken away (the start of a
            // turn would take it too).
            if thread.continue_at.is_some()
                && let Some(saved) = core.cancel_continuation(thread_id)?
            {
                thread = saved;
            }

            if !core.may_start_now(&thread) {
                thread.state = ThreadState::Queued;
                thread.updated_at = core.store()?.now();
                let saved = core.store()?.save_thread(&thread).map_err(map_store_err)?;
                core.emit_thread_upsert(saved);
                core.wait_for_slot(&thread, Some(caller.clone()), None);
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
        left_queue(&mut core, thread_id, message_id);
        core.settle_work(message_id);

        if thread.state == ThreadState::Queued
            && core
                .store()?
                .queued(thread_id)
                .map_err(map_store_err)?
                .is_empty()
        {
            // A continuation whose run waited has nothing left to run: it says so.
            if core
                .unwait(thread_id)
                .is_some_and(|waiting| waiting.continuation.is_some())
            {
                core.continuation_failed(
                    thread_id,
                    EngineError::Invalid(super::continuation::CONTINUE_GONE_TEXT.to_owned()),
                );
                return Ok(());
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
pub(super) fn after_enqueue(
    core: &mut Core,
    engine_weak: &Weak<Engine>,
    mut thread: Thread,
    now: i64,
    by: &Caller,
) -> Option<TurnLaunch> {
    let thread_id = thread.id.clone();
    let already_running = core.running.contains_key(&thread_id);
    let already_waiting = core.is_waiting(&thread_id);

    if already_running || already_waiting {
        thread.updated_at = now;
        if let Ok(saved) = save_thread(core, &thread) {
            core.emit_thread_upsert(saved);
        }
        None
    } else if !core.may_start_now(&thread) {
        thread.state = ThreadState::Queued;
        thread.updated_at = now;
        if let Ok(saved) = save_thread(core, &thread) {
            core.emit_thread_upsert(saved);
        }
        // It waits for a free slot even when its state could not be saved.
        core.wait_for_slot(&thread, Some(by.clone()), None);
        None
    } else {
        match take_next_allowed_queued_message(core, &thread) {
            // A message that asks for full access starts only once confirmed (a confirmation
            // kept with a continuation this send took away no longer counts).
            Ok(Some(next_msg)) if !needs_full_confirmation(core, &next_msg) => {
                start_turn_locked(core, engine_weak, thread, next_msg)
                    .ok()
                    .and_then(|(_, launch)| launch)
            }
            _ => None,
        }
    }
}

/// What `thread.resume` checks before it takes the thread's next waiting message, on behalf of
/// `caller`: the message is not held back, a device may use full access when it asks for it, and
/// full access is confirmed for it (`full_for` confirms it now). The next waiting message, if
/// any.
pub(super) fn check_resume(
    core: &mut Core,
    caller: &Caller,
    thread: &Thread,
    full_for: Option<&str>,
) -> Result<Option<Message>, EngineError> {
    let next = match peek_next_allowed_queued_message(core, thread)? {
        // A message a phone queued that may not run now: the caller learns why.
        Some((_, Some(held))) => return Err(EngineError::Invalid(held.to_owned())),
        Some((next, None)) => Some(next),
        None => None,
    };
    // Seeing a thread is not leave to start what it holds: a device that may not use full
    // access never starts a message that asks for it, also one the desktop queued.
    if let Caller::Device { id: device_id } = caller
        && next
            .as_ref()
            .is_some_and(|next| next.options.access == AccessMode::Full)
        && !core.policy.full_on_phone(device_id)
    {
        return Err(EngineError::Forbidden(FULL_NOT_ON_DEVICE_TEXT.to_owned()));
    }
    if let Some(confirmed) = full_for {
        match next.as_ref() {
            Some(next) if next.id == confirmed && next.options.access == AccessMode::Full => {
                confirm_full(core, &thread.id, confirmed, caller);
            }
            _ => return Err(EngineError::Invalid(RESUME_CHANGED_TEXT.to_owned())),
        }
    } else if next
        .as_ref()
        .is_some_and(|next| needs_full_confirmation(core, next))
    {
        return Err(EngineError::Invalid(RESUME_FULL_TEXT.to_owned()));
    }
    Ok(next)
}

fn save_thread(core: &Core, thread: &Thread) -> Result<Thread, EngineError> {
    core.store()?.save_thread(thread).map_err(map_store_err)
}

/// Whether `message` may start only once the owner confirms full access for it again: it asks
/// for full access and was not confirmed since its queue last halted, or the paired device that
/// confirmed it is not paired any more or may not use full access now ([`confirmation_lost`]).
pub(super) fn needs_full_confirmation(core: &Core, message: &Message) -> bool {
    if message.options.access != AccessMode::Full {
        return false;
    }
    match core
        .full_confirmed
        .get(&message.thread_id)
        .and_then(|ids| ids.get(&message.id))
    {
        None => true,
        Some(by) => !confirmation_counts(core, by.as_deref()),
    }
}

/// Whether a confirmation of full access made by `by` (a paired device's id; `None`: the
/// desktop) still counts now: the desktop's always, a device's while that device keeps its right
/// to act and may use full access.
pub(super) fn confirmation_counts(core: &Core, by: Option<&str>) -> bool {
    let Some(device_id) = by else {
        return true;
    };
    core.device_allowed(&Caller::Device {
        id: device_id.to_owned(),
    }) && core.policy.full_on_phone(device_id)
}

/// Whether `message` was confirmed for full access by a paired device whose confirmation no
/// longer counts ([`confirmation_counts`]).
pub(super) fn confirmation_lost(core: &Core, message: &Message) -> bool {
    message.options.access == AccessMode::Full
        && core
            .full_confirmed
            .get(&message.thread_id)
            .and_then(|ids| ids.get(&message.id))
            .is_some_and(|by| !confirmation_counts(core, by.as_deref()))
}

/// `caller` confirmed full access for this waiting message: the confirmation remembers which
/// paired device made it, if any.
pub(super) fn confirm_full(core: &mut Core, thread_id: &str, message_id: &str, caller: &Caller) {
    let by = match caller {
        Caller::Desktop => None,
        Caller::Device { id } => Some(id.clone()),
    };
    core.full_confirmed
        .entry(thread_id.to_owned())
        .or_default()
        .insert(message_id.to_owned(), by);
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

/// A message left its thread's queue (it started, was removed, or failed before it ran): every
/// page with the thread learns it, and the thread no longer holds it back.
pub(super) fn left_queue(core: &mut Core, thread_id: &str, message_id: &str) {
    if core.held_said.get(thread_id).map(String::as_str) == Some(message_id) {
        core.held_said.remove(thread_id);
    }
    if core.quiet_start.as_deref() == Some(message_id) {
        return;
    }
    core.emit_for_thread(Op::QueueRemove {
        thread_id: thread_id.to_owned(),
        message_id: message_id.to_owned(),
    });
}

/// What may become of a waiting message now.
enum Verdict {
    /// It may start.
    Run,
    /// A phone queued it and may not start it now: it stays waiting, and the queue with it.
    Hold(&'static str),
    /// The phone that queued it is not paired any more: it fails without running.
    Fail,
}

/// A waiting message of the desktop may start; one a phone queued is checked again against the
/// rule and that phone's rights and policy at the moment it would start.
fn verdict(core: &Core, thread: &Thread, message: &Message) -> Result<Verdict, EngineError> {
    let Some(device_id) = message.device.as_deref() else {
        return Ok(Verdict::Run);
    };
    // Before the host installed the devices' rights, or before they could read the paired
    // devices once, nothing tells whether the phone is still paired: the message waits, it is
    // never failed for that.
    if !core.device_rights_known() {
        return Ok(Verdict::Hold(HELD_UNCHECKED_TEXT));
    }
    // A phone removed since it queued the message will never come back to it.
    if !core.device_allowed(&Caller::Device {
        id: device_id.to_owned(),
    }) {
        return Ok(Verdict::Fail);
    }
    if !core.device_may_see(thread)? {
        return Ok(Verdict::Hold(HELD_HIDDEN_TEXT));
    }
    if message.options.access == AccessMode::Full && !core.policy.full_on_phone(device_id) {
        return Ok(Verdict::Hold(HELD_FULL_TEXT));
    }
    Ok(Verdict::Run)
}

/// Adds a notice to `thread` and sends it.
fn notice(core: &mut Core, thread: &Thread, code: &str, text: &str) -> Result<(), EngineError> {
    let notice = core
        .store()?
        .append_item(
            &thread.id,
            thread.turn,
            ItemKind::Notice {
                level: NoticeLevel::Warning,
                code: code.to_owned(),
                text: text.to_owned(),
            },
            ItemStatus::Completed,
        )
        .map_err(map_store_err)?;
    core.emit_for_thread(Op::ItemUpsert { item: notice });
    Ok(())
}

/// A message whose phone is not paired any more fails without running, and the thread says why.
fn reject_queued_message(
    core: &mut Core,
    thread: &Thread,
    message: &Message,
) -> Result<(), EngineError> {
    core.store()?
        .mark_ended(&message.id, MessageState::Failed)
        .map_err(map_store_err)?;
    full_started(core, &thread.id, &message.id);
    left_queue(core, &thread.id, &message.id);
    core.settle_work(&message.id);
    notice(core, thread, "sender-gone", SENDER_GONE_TEXT)
}

/// The thread holds back `message`, which a phone queued, for `why`: it says so once. Work an
/// agent gave ends instead: nobody would let it go on.
pub(super) fn hold_queued_message(
    core: &mut Core,
    thread: &Thread,
    message: &Message,
    why: &'static str,
) -> Result<(), EngineError> {
    if core.given.contains_key(&message.id) {
        core.drop_waiting_work(&thread.id, &message.id);
        return Ok(());
    }
    if core.held_said.get(&thread.id) == Some(&message.id) {
        return Ok(());
    }
    core.held_said.insert(thread.id.clone(), message.id.clone());
    let code = match why {
        HELD_FULL_TEXT => "held-full",
        HELD_FULL_CONFIRMED_TEXT => "held-full-confirmed",
        HELD_UNCHECKED_TEXT => "held-unchecked",
        HELD_RESUMER_TEXT => "held-resumer",
        _ => "held-hidden",
    };
    notice(core, thread, code, why)
}

/// The waiting message that would start next, and why it may not when a phone queued it and may
/// not start it now; without failing the ones that will never run.
pub(super) fn peek_next_allowed_queued_message(
    core: &Core,
    thread: &Thread,
) -> Result<Option<(Message, Option<&'static str>)>, EngineError> {
    let queued = core.store()?.queued(&thread.id).map_err(map_store_err)?;
    for msg in queued {
        match verdict(core, thread, &msg)? {
            Verdict::Run => return Ok(Some((msg, None))),
            Verdict::Hold(why) => return Ok(Some((msg, Some(why)))),
            Verdict::Fail => {}
        }
    }
    Ok(None)
}

/// The waiting message that starts next. One whose phone is not paired any more fails on the way;
/// one a phone queued that may not start now stops the queue there (`None`), and the thread says
/// why. So does one whose full access was confirmed by a paired device that is not paired any
/// more or may not use full access now ([`HELD_FULL_CONFIRMED_TEXT`]): that confirmation is gone,
/// and it needs a new one.
pub(super) fn take_next_allowed_queued_message(
    core: &mut Core,
    thread: &Thread,
) -> Result<Option<Message>, EngineError> {
    let queued = core.store()?.queued(&thread.id).map_err(map_store_err)?;
    for msg in queued {
        match verdict(core, thread, &msg)? {
            // The message may run itself (written here, or on a phone that may use full access):
            // only the confirmation, made on another phone, no longer counts.
            Verdict::Run if confirmation_lost(core, &msg) => {
                full_started(core, &thread.id, &msg.id);
                hold_queued_message(core, thread, &msg, HELD_FULL_CONFIRMED_TEXT)?;
                return Ok(None);
            }
            Verdict::Run => return Ok(Some(msg)),
            Verdict::Hold(why) => {
                hold_queued_message(core, thread, &msg, why)?;
                return Ok(None);
            }
            Verdict::Fail => reject_queued_message(core, thread, &msg)?,
        }
    }
    Ok(None)
}
