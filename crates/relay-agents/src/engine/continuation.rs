//! Continuing a thread by itself once the usage limit its last turn hit renews
//! (`thread.continueAt`, `thread.continueCancel`). The time is the renewal the failure named; it
//! is kept in the store ([`Continuation`]), so it survives a restart, with the paired device that
//! asked for it (none: the desktop) and exactly what it runs then: the waiting message that was
//! next when it was asked for (run as `thread.resume` runs it), or, when none waited, the message
//! whose turn hit the limit, sent again as "Try again" sends it (with the thread's own settings,
//! which never include full access). A full access confirmation given when it was asked for is
//! kept with it, and with nothing else: it goes when the continuation goes.
//!
//! At that time, in one step under the engine's lock, the engine checks that the continuation is
//! still the one due then, takes it from the timer's book and starts that run, as the one who
//! asked and under the same rules as then; nothing else runs. When that run must wait for a free
//! slot, the store keeps the continuation until the run starts (the start of a turn takes it away
//! in the same store transaction), so a restart before then runs it once more and never twice;
//! a message sent again is queued in the same store transaction that makes the continuation run
//! that message. What cannot run then (the message is gone, another one waits before it, the one
//! who asked may not run it) leaves a notice (`continue-failed`) saying why, and nothing runs.
//!
//! A later message, Stop, the start of any turn, the removal of the thread or
//! `thread.continueCancel` takes the continuation away, with a run of it that still waits.
//!
//! [`Continuation`]: crate::store::Continuation

use std::time::{Duration, Instant};

use crate::model::{
    AccessMode, Caller, FailureClass, ItemKind, ItemStatus, Message, MessageState, NoticeLevel, Op,
    Thread, ThreadState, TurnOptions, new_id,
};
use crate::store::{Continuation, ContinueTarget};

use super::messages::{
    FULL_NOT_ON_DEVICE_TEXT, RESUME_CHANGED_TEXT, RESUME_FULL_TEXT, confirm_full, full_started,
    needs_full_confirmation, peek_next_allowed_queued_message, take_next_allowed_queued_message,
};
use super::threads::{load_visible_thread, stored_access};
use super::turns::{TurnLaunch, spawn_turn, start_turn_locked};
use super::{Core, Engine, EngineError, map_store_err};

/// The longest the timer waits before it looks at the clock again while a thread waits to
/// continue: the wait is measured on a clock that stops while the computer sleeps, the time to
/// continue at on the wall clock.
pub const CONTINUE_CHECK_EVERY: Duration = Duration::from_secs(30);
/// How often a thread whose time has come looks again while it waits for the paired devices to be
/// known (a phone asked for it).
const CONTINUE_RETRY: Duration = Duration::from_secs(1);
/// Why `thread.continueAt` is refused: the last turn did not stop at a limit that names its renewal.
pub const NOT_AT_LIMIT_TEXT: &str =
    "This session did not stop at a usage limit that says when it renews.";
/// Why `thread.continueAt` is refused: nothing waits, and the last message cannot be sent again.
pub const NOTHING_TO_CONTINUE_TEXT: &str = "Nothing in this session waits to continue.";
/// The notice code of a continuation that could not run at its time; its text starts with
/// [`CONTINUE_FAILED_TEXT`] and gives the reason.
pub const CONTINUE_FAILED_CODE: &str = "continue-failed";
/// The start of that notice's text.
pub const CONTINUE_FAILED_TEXT: &str = "This session did not continue when its limit renewed.";
/// Why a continuation ran nothing: the waiting message it was to run no longer waits.
pub const CONTINUE_GONE_TEXT: &str = "The message it was to run no longer waits.";
/// Why a continuation ran nothing: another message now waits before the one it was to run.
pub const CONTINUE_NOT_NEXT_TEXT: &str = "Another message now waits before the one it was to run.";
/// Why a continuation ran nothing: the message whose turn hit the limit is no longer the last one
/// that ran.
pub const CONTINUE_RETRY_GONE_TEXT: &str =
    "The message whose turn hit the limit is no longer the last one that ran.";
/// Why a continuation ran nothing: the session was already running or waiting to run.
pub const CONTINUE_BUSY_TEXT: &str = "The session was already running.";

impl Core {
    /// Takes away thread `thread_id`'s continuation, with the full access confirmation it kept
    /// and a run of it that waits for a free slot (the thread is then idle again), and sends the
    /// thread: the thread as saved, or `None` when it had none.
    pub(super) fn cancel_continuation(
        &mut self,
        thread_id: &str,
    ) -> Result<Option<Thread>, EngineError> {
        self.continuations.remove(thread_id);
        let waited = self
            .wait_queue
            .iter()
            .position(|w| w.thread_id == thread_id && w.continuation.is_some())
            .and_then(|pos| self.wait_queue.remove(pos))
            .is_some();
        let store = self.store()?;
        let Some(mut thread) = store.thread(thread_id).map_err(map_store_err)? else {
            return Ok(None);
        };
        let had = thread.continue_at.is_some();
        let queued = thread.state == ThreadState::Queued && !self.is_waiting(thread_id);
        if !had && !waited && !queued {
            return Ok(None);
        }
        if had {
            thread = store
                .set_continuation(thread_id, None)
                .map_err(map_store_err)?;
        }
        if queued {
            thread.state = ThreadState::Idle;
            thread.updated_at = store.now();
            thread = store.save_thread(&thread).map_err(map_store_err)?;
        }
        self.emit_thread_upsert(thread.clone());
        Ok(Some(thread))
    }

    /// Thread `thread_id`'s continuation could not run, for `err`: it is taken away, and the
    /// thread says why.
    pub(super) fn continuation_failed(&mut self, thread_id: &str, err: EngineError) {
        let _ = self.cancel_continuation(thread_id);
        let Ok(Some(thread)) = self
            .store()
            .and_then(|store| store.thread(thread_id).map_err(map_store_err))
        else {
            return;
        };
        let reason = crate::api::engine_error(err).message;
        let text = format!("{CONTINUE_FAILED_TEXT} {reason}");
        let notice = self.store().and_then(|store| {
            store
                .append_item(
                    &thread.id,
                    thread.turn,
                    ItemKind::Notice {
                        level: NoticeLevel::Warning,
                        code: CONTINUE_FAILED_CODE.to_owned(),
                        text,
                    },
                    ItemStatus::Completed,
                )
                .map_err(map_store_err)
        });
        if let Ok(item) = notice {
            self.emit_for_thread(Op::ItemUpsert { item });
        }
    }

    /// When the timer must look at the continuations again: the earliest, at most
    /// [`CONTINUE_CHECK_EVERY`] from now; one whose time has come and still waits (for the paired
    /// devices to be known) in [`CONTINUE_RETRY`].
    pub(super) fn continuations_deadline(&self, now: i64, instant: Instant) -> Option<Instant> {
        let wait = self
            .continuations
            .values()
            .map(|at| match u64::try_from(at.saturating_sub(now)) {
                Ok(left) if left > 0 => Duration::from_millis(left),
                _ => CONTINUE_RETRY,
            })
            .min()?;
        Some(instant + wait.min(CONTINUE_CHECK_EVERY))
    }

    /// The message of `thread`'s last turn, when that turn failed and its message may be sent
    /// again.
    fn failed_message(&self, thread: &Thread) -> Result<Option<Message>, EngineError> {
        let last = self
            .store()?
            .last_started(&thread.id)
            .map_err(map_store_err)?;
        Ok(last.filter(|message| message.state == MessageState::Failed))
    }
}

/// The usage limit's renewal `thread`'s last turn stopped at.
fn renewal(thread: &Thread) -> Option<i64> {
    match (&thread.state, &thread.error) {
        (ThreadState::Failed, Some(failure)) if failure.class == FailureClass::UsageLimit => {
            failure.resets_at
        }
        _ => None,
    }
}

/// Who asked for `continuation`.
fn caller_of(continuation: &Continuation) -> Caller {
    match &continuation.by {
        Some(id) => Caller::Device { id: id.clone() },
        None => Caller::Desktop,
    }
}

/// What a continuation `caller` asks for on `thread` will run, checked as `thread.resume` checks
/// it now: the next waiting message (a device that may not use full access never continues one
/// that asks for it; full access must be confirmed for it now, `full_for`), else the message
/// whose turn failed, sent again. With whether full access was confirmed for it.
fn scheduled_target(
    core: &Core,
    caller: &Caller,
    thread: &Thread,
    full_for: Option<&str>,
) -> Result<(ContinueTarget, bool), EngineError> {
    match peek_next_allowed_queued_message(core, thread)? {
        // A message a phone queued that may not run now: the caller learns why.
        Some((_, Some(held))) => Err(EngineError::Invalid(held.to_owned())),
        Some((next, None)) => {
            let full = next.options.access == AccessMode::Full;
            if let Caller::Device { id } = caller
                && full
                && !core.policy.full_on_phone(id)
            {
                return Err(EngineError::Forbidden(FULL_NOT_ON_DEVICE_TEXT.to_owned()));
            }
            match full_for {
                Some(confirmed) if confirmed == next.id && full => {}
                Some(_) => return Err(EngineError::Invalid(RESUME_CHANGED_TEXT.to_owned())),
                None if full && needs_full_confirmation(core, &next) => {
                    return Err(EngineError::Invalid(RESUME_FULL_TEXT.to_owned()));
                }
                None => {}
            }
            Ok((ContinueTarget::Waiting(next.id), full))
        }
        None => {
            if full_for.is_some() {
                return Err(EngineError::Invalid(RESUME_CHANGED_TEXT.to_owned()));
            }
            let failed = core
                .failed_message(thread)?
                .ok_or_else(|| EngineError::Invalid(NOTHING_TO_CONTINUE_TEXT.to_owned()))?;
            Ok((ContinueTarget::Retry(failed.id), false))
        }
    }
}

impl Engine {
    /// `thread.continueAt`: thread `thread_id` continues by itself when the usage limit its last
    /// turn hit renews, as `caller`. Refused unless that turn stopped at a limit naming its
    /// renewal, and unless what would run then may run now (`full_for` confirms full access for
    /// the next waiting message, as `thread.resume` does; that confirmation lasts as long as the
    /// continuation). A renewal already past continues at once, in the same step. The thread as
    /// it is now.
    pub(crate) fn continue_at_for(
        &self,
        caller: &Caller,
        thread_id: &str,
        full_for: Option<&str>,
    ) -> Result<Thread, EngineError> {
        let launch = {
            let mut core = self.lock_core();
            let thread = load_visible_thread(&core, caller, thread_id)?;
            let at = renewal(&thread)
                .ok_or_else(|| EngineError::Invalid(NOT_AT_LIMIT_TEXT.to_owned()))?;
            if !core.providers.contains_key(&thread.agent) {
                return Err(EngineError::NoProvider);
            }
            let (target, full) = scheduled_target(&core, caller, &thread, full_for)?;
            let continuation = Continuation {
                thread_id: thread_id.to_owned(),
                at,
                by: match caller {
                    Caller::Desktop => None,
                    Caller::Device { id } => Some(id.clone()),
                },
                target,
                full,
            };
            let saved = core
                .store()?
                .set_continuation(thread_id, Some(&continuation))
                .map_err(map_store_err)?;
            core.continuations.insert(thread_id.to_owned(), at);
            if at > core.store()?.now() {
                core.emit_thread_upsert(saved.clone());
                drop(core);
                self.wake_timer();
                return Ok(saved);
            }
            // The renewal is past already: it continues now, in this same step.
            self.dispatch_continuation_locked(&mut core, &continuation)?
        };
        if let Some(launch) = launch {
            spawn_turn(launch);
        }
        let core = self.lock_core();
        core.store()?
            .thread(thread_id)
            .map_err(map_store_err)?
            .ok_or(EngineError::NotFound)
    }

    /// `thread.continueCancel`: thread `thread_id` no longer continues by itself. The thread as it
    /// is now.
    pub(crate) fn continue_cancel_for(
        &self,
        caller: &Caller,
        thread_id: &str,
    ) -> Result<Thread, EngineError> {
        let mut core = self.lock_core();
        let thread = load_visible_thread(&core, caller, thread_id)?;
        Ok(core.cancel_continuation(thread_id)?.unwrap_or(thread))
    }

    /// Runs each continuation whose time (Unix ms `now`) has come, each in one step under the
    /// engine's lock ([`Engine::dispatch_continuation_locked`]); one that cannot run leaves a
    /// notice saying why. One a paired device asked for, or behind a message a phone sent, waits
    /// while the paired devices are not known yet. The turns to launch.
    pub(super) fn run_due_continuations_locked(
        &self,
        core: &mut Core,
        now: i64,
    ) -> Vec<TurnLaunch> {
        let due: Vec<(String, i64)> = core
            .continuations
            .iter()
            .filter(|(_, at)| **at <= now)
            .map(|(id, at)| (id.clone(), *at))
            .collect();
        let mut launches = Vec::new();
        for (thread_id, at) in due {
            // A store that cannot be read now leaves it waiting.
            let Ok(found) = core
                .store()
                .and_then(|store| store.continuation(&thread_id).map_err(map_store_err))
            else {
                continue;
            };
            let Some(continuation) = found else {
                core.continuations.remove(&thread_id);
                continue;
            };
            if continuation.at != at {
                core.continuations.insert(thread_id, continuation.at);
                continue;
            }
            if !core.device_rights_known()
                && (continuation.by.is_some() || phone_message_next(core, &thread_id))
            {
                continue;
            }
            match self.dispatch_continuation_locked(core, &continuation) {
                Ok(launch) => launches.extend(launch),
                Err(err) => core.continuation_failed(&thread_id, err),
            }
        }
        launches
    }

    /// Runs `continuation`, as the store keeps it now, in one step under the engine's lock: it
    /// is taken from the timer's book, and its run starts, or waits for a free slot while the
    /// store keeps the continuation until it starts. Only its own target runs: nothing when that
    /// is gone, another message waits before it, or the one who asked may not run it now; then
    /// the continuation is taken away and the reason comes back.
    fn dispatch_continuation_locked(
        &self,
        core: &mut Core,
        continuation: &Continuation,
    ) -> Result<Option<TurnLaunch>, EngineError> {
        core.continuations.remove(&continuation.thread_id);
        let ran = self.dispatch_checked(core, continuation);
        if ran.is_err() {
            let _ = core.cancel_continuation(&continuation.thread_id);
        }
        ran
    }

    fn dispatch_checked(
        &self,
        core: &mut Core,
        continuation: &Continuation,
    ) -> Result<Option<TurnLaunch>, EngineError> {
        let thread_id = continuation.thread_id.as_str();
        let caller = caller_of(continuation);
        let thread = load_visible_thread(core, &caller, thread_id)?;
        if core.running.contains_key(thread_id) || core.is_waiting(thread_id) {
            return Err(EngineError::Invalid(CONTINUE_BUSY_TEXT.to_owned()));
        }
        let provider = core
            .providers
            .get(&thread.agent)
            .cloned()
            .ok_or(EngineError::NoProvider)?;
        let message_id = match &continuation.target {
            ContinueTarget::Waiting(message_id) => message_id.clone(),
            ContinueTarget::Retry(failed_id) => {
                let failed = core
                    .failed_message(&thread)?
                    .filter(|failed| failed.id == *failed_id)
                    .ok_or_else(|| EngineError::Invalid(CONTINUE_RETRY_GONE_TEXT.to_owned()))?;
                if peek_next_allowed_queued_message(core, &thread)?.is_some() {
                    return Err(EngineError::Invalid(CONTINUE_NOT_NEXT_TEXT.to_owned()));
                }
                let now = core.store()?.now();
                let again = Message {
                    id: new_id(),
                    thread_id: thread_id.to_owned(),
                    text: failed.text,
                    attachments: failed.attachments,
                    options: TurnOptions {
                        model: thread.model.clone(),
                        effort: thread.effort.clone(),
                        access: stored_access(&provider.capabilities(), thread.access),
                    },
                    state: MessageState::Queued,
                    item_id: None,
                    device: continuation.by.clone(),
                    created_at: now,
                    started_at: None,
                    ended_at: None,
                };
                // Queued, and made the continuation's run, in one store transaction.
                let queued = core
                    .store()?
                    .take_retry_continuation(thread_id, continuation.at, failed_id, again)
                    .map_err(map_store_err)?
                    .ok_or_else(|| EngineError::Invalid(CONTINUE_RETRY_GONE_TEXT.to_owned()))?;
                // Nobody saw it wait when it starts at once.
                core.quiet_start = Some(queued.id.clone());
                queued.id
            }
        };
        let launched = self.launch_continuation(
            core,
            thread,
            continuation.at,
            &caller,
            &message_id,
            continuation.full,
        );
        if core.quiet_start.take().is_some()
            && let Ok(Some(message)) = core
                .store()
                .and_then(|store| store.message(&message_id).map_err(map_store_err))
            && message.state == MessageState::Queued
        {
            core.emit_for_thread(Op::QueueUpsert { message });
        }
        launched
    }

    /// The run of a continuation (due at `at`, asked for by `caller`) of `thread`: its waiting
    /// message `message_id` starts, only while it is the thread's next and `caller` may run it
    /// (`full`: full access was confirmed for it with the continuation). Without a free slot, or
    /// while `thread.stopCommands` ends the thread's commands, it waits (the store keeps the
    /// continuation).
    fn launch_continuation(
        &self,
        core: &mut Core,
        mut thread: Thread,
        at: i64,
        caller: &Caller,
        message_id: &str,
        full: bool,
    ) -> Result<Option<TurnLaunch>, EngineError> {
        let next = match peek_next_allowed_queued_message(core, &thread)? {
            Some((next, None)) if next.id == message_id => next,
            Some((next, Some(held))) if next.id == message_id => {
                return Err(EngineError::Invalid(held.to_owned()));
            }
            Some(_) if queued(core, message_id)? => {
                return Err(EngineError::Invalid(CONTINUE_NOT_NEXT_TEXT.to_owned()));
            }
            _ => return Err(EngineError::Invalid(CONTINUE_GONE_TEXT.to_owned())),
        };
        if next.options.access == AccessMode::Full {
            if let Caller::Device { id } = caller
                && !core.policy.full_on_phone(id)
            {
                return Err(EngineError::Forbidden(FULL_NOT_ON_DEVICE_TEXT.to_owned()));
            }
            if !full {
                return Err(EngineError::Invalid(RESUME_FULL_TEXT.to_owned()));
            }
        }
        if !core.may_start_now(&thread.id) {
            thread.state = ThreadState::Queued;
            thread.updated_at = core.store()?.now();
            let saved = core.store()?.save_thread(&thread).map_err(map_store_err)?;
            core.emit_thread_upsert(saved);
            core.wait_for_slot(&thread.id, Some(caller.clone()), Some(at));
            return Ok(None);
        }
        // The confirmation kept with the continuation counts for this start only.
        if next.options.access == AccessMode::Full {
            confirm_full(core, &thread.id, &next.id, caller);
        }
        match take_next_allowed_queued_message(core, &thread)? {
            Some(taken) if taken.id == next.id => {
                let thread_id = thread.id.clone();
                let (_, launch) = start_turn_locked(core, &self.self_weak, thread, taken)?;
                // A start refused before the turn began (its folder is gone) left the
                // continuation in the store: it is over, for the reason the turn failed.
                if launch.is_none()
                    && core
                        .store()?
                        .continuation(&thread_id)
                        .map_err(map_store_err)?
                        .is_some()
                {
                    let why = core
                        .store()?
                        .thread(&thread_id)
                        .map_err(map_store_err)?
                        .and_then(|thread| thread.error)
                        .map(|failure| failure.text)
                        .unwrap_or_default();
                    return Err(EngineError::Invalid(why));
                }
                Ok(launch)
            }
            _ => {
                full_started(core, &thread.id, &next.id);
                Err(EngineError::Invalid(CONTINUE_NOT_NEXT_TEXT.to_owned()))
            }
        }
    }

    /// The run of a continuation that waited for a free slot, now that one is free: only while
    /// the store still keeps that continuation (due at `at`, running a waiting message), as the
    /// one who asked, checked again now.
    pub(super) fn launch_waiting_continuation(
        &self,
        core: &mut Core,
        thread: Thread,
        at: i64,
        by: Option<Caller>,
    ) -> Result<Option<TurnLaunch>, EngineError> {
        let Some(continuation) = core
            .store()?
            .continuation(&thread.id)
            .map_err(map_store_err)?
            .filter(|c| c.at == at)
        else {
            return Err(EngineError::Invalid(CONTINUE_GONE_TEXT.to_owned()));
        };
        let ContinueTarget::Waiting(message_id) = &continuation.target else {
            return Err(EngineError::Invalid(CONTINUE_GONE_TEXT.to_owned()));
        };
        let caller = by.unwrap_or_else(|| caller_of(&continuation));
        let thread = load_visible_thread(core, &caller, &thread.id)?;
        self.launch_continuation(core, thread, at, &caller, message_id, continuation.full)
    }
}

/// Whether the message thread `thread_id` runs next came from a phone that cannot be checked yet:
/// asked while the paired devices are not known.
fn phone_message_next(core: &Core, thread_id: &str) -> bool {
    core.store()
        .and_then(|store| store.queued(thread_id).map_err(map_store_err))
        .is_ok_and(|queued| queued.first().is_some_and(|next| next.device.is_some()))
}

/// Whether message `message_id` still waits.
fn queued(core: &Core, message_id: &str) -> Result<bool, EngineError> {
    Ok(core
        .store()?
        .message(message_id)
        .map_err(map_store_err)?
        .is_some_and(|message| message.state == MessageState::Queued))
}
