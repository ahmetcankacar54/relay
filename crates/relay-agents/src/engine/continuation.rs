//! Continuing a thread by itself once the usage limit its last turn hit renews
//! (`thread.continueAt`, `thread.continueCancel`). The time is the renewal the failure named; it
//! is kept in the store ([`Thread::continue_at`]), so it survives a restart, with the paired
//! device that asked for it (none: the desktop). At that time the engine continues the thread as
//! that caller, under the same rules as then: the next waiting message runs as `thread.resume`
//! runs it, or, when none waits, the message whose turn hit the limit is sent again as "Try
//! again" sends it (with the thread's own settings, which never include full access). What cannot
//! run then leaves a notice (`continue-failed`) saying why. A later message, Stop, the start of any
//! turn, the removal of the thread or `thread.continueCancel` takes the continuation away.
//!
//! [`Thread::continue_at`]: crate::model::Thread::continue_at

use std::time::{Duration, Instant};

use crate::model::{
    Caller, FailureClass, ItemKind, ItemStatus, Message, MessageState, NoticeLevel, Op, Thread,
    ThreadState, new_id,
};

use super::messages::check_resume;
use super::threads::load_visible_thread;
use super::{Core, Engine, EngineError, NewMessage, map_store_err};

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

impl Core {
    /// Takes away thread `thread_id`'s continuation and sends the thread: the thread as saved, or
    /// `None` when it had none.
    pub(super) fn cancel_continuation(
        &mut self,
        thread_id: &str,
    ) -> Result<Option<Thread>, EngineError> {
        self.continuations.remove(thread_id);
        let store = self.store()?;
        let had = store
            .thread(thread_id)
            .map_err(map_store_err)?
            .is_some_and(|thread| thread.continue_at.is_some());
        if !had {
            return Ok(None);
        }
        let saved = store
            .set_continuation(thread_id, None)
            .map_err(map_store_err)?;
        self.emit_thread_upsert(saved.clone());
        Ok(Some(saved))
    }

    /// The threads whose time to continue has come (Unix ms `now`), each with who asked, taken
    /// away from the book and the store (the thread is sent without it). One a paired device asked
    /// for waits while the paired devices are not known yet.
    pub(super) fn take_due_continuations(&mut self, now: i64) -> Vec<(String, Caller)> {
        let due: Vec<(String, i64)> = self
            .continuations
            .iter()
            .filter(|(_, at)| **at <= now)
            .map(|(id, at)| (id.clone(), *at))
            .collect();
        if due.is_empty() {
            return Vec::new();
        }
        // Read once; a store that cannot be read now leaves every one waiting.
        let Ok(stored) = self
            .store()
            .and_then(|store| store.continuations().map_err(map_store_err))
        else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for (id, at) in due {
            let found = stored.iter().find(|(tid, _, _)| *tid == id).cloned();
            let Some((_, stored_at, by)) = found else {
                self.continuations.remove(&id);
                continue;
            };
            if stored_at != at {
                self.continuations.insert(id, stored_at);
                continue;
            }
            if by.is_some() && !self.device_rights_known() {
                continue;
            }
            if self.cancel_continuation(&id).is_err() {
                continue;
            }
            let caller = match by {
                Some(id) => Caller::Device { id },
                None => Caller::Desktop,
            };
            out.push((id, caller));
        }
        out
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

impl Engine {
    /// `thread.continueAt`: thread `thread_id` continues by itself when the usage limit its last
    /// turn hit renews, as `caller`. Refused unless that turn stopped at a limit naming its
    /// renewal, and unless what would run then may run now (`full_for` confirms full access for
    /// the next waiting message, as `thread.resume` does). A renewal already past continues at
    /// once. The thread as it is now.
    pub(crate) fn continue_at_for(
        &self,
        caller: &Caller,
        thread_id: &str,
        full_for: Option<&str>,
    ) -> Result<Thread, EngineError> {
        {
            let mut core = self.lock_core();
            let thread = load_visible_thread(&core, caller, thread_id)?;
            let at = renewal(&thread)
                .ok_or_else(|| EngineError::Invalid(NOT_AT_LIMIT_TEXT.to_owned()))?;
            if !core.providers.contains_key(&thread.agent) {
                return Err(EngineError::NoProvider);
            }
            let next = check_resume(&mut core, caller, &thread, full_for)?;
            if next.is_none() && core.failed_message(&thread)?.is_none() {
                return Err(EngineError::Invalid(NOTHING_TO_CONTINUE_TEXT.to_owned()));
            }
            let now = core.store()?.now();
            if at > now {
                let by = match caller {
                    Caller::Desktop => None,
                    Caller::Device { id } => Some(id.as_str()),
                };
                let saved = core
                    .store()?
                    .set_continuation(thread_id, Some((at, by)))
                    .map_err(map_store_err)?;
                core.continuations.insert(thread_id.to_owned(), at);
                core.emit_thread_upsert(saved.clone());
                drop(core);
                self.wake_timer();
                return Ok(saved);
            }
        }
        // The renewal is past already: it continues now.
        self.continue_now(caller, thread_id)?;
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

    /// Continues thread `thread_id` now, as `caller`: its next waiting message runs as
    /// `thread.resume` runs it; when none waits, the message whose turn failed is sent again
    /// with the thread's own settings.
    fn continue_now(&self, caller: &Caller, thread_id: &str) -> Result<(), EngineError> {
        let retry = {
            let core = self.lock_core();
            let thread = load_visible_thread(&core, caller, thread_id)?;
            let waiting = !core
                .store()?
                .queued(thread_id)
                .map_err(map_store_err)?
                .is_empty();
            if waiting {
                None
            } else {
                Some(
                    core.failed_message(&thread)?
                        .ok_or_else(|| EngineError::Invalid(NOTHING_TO_CONTINUE_TEXT.to_owned()))?,
                )
            }
        };
        match retry {
            None => self.resume_for(caller, thread_id, None),
            Some(failed) => self
                .send_for(
                    caller,
                    thread_id,
                    NewMessage {
                        id: new_id(),
                        text: failed.text,
                        attachments: failed.attachments,
                        options: None,
                        device: None,
                    },
                )
                .map(|_| ()),
        }
    }

    /// Continues each thread whose time has come, as the one who asked; one that cannot gets a
    /// notice saying why. Called by the timer, outside the engine's lock.
    pub(super) fn run_continuations(&self, due: Vec<(String, Caller)>) {
        for (thread_id, caller) in due {
            if let Err(err) = self.continue_now(&caller, &thread_id) {
                let mut core = self.lock_core();
                let Ok(Some(thread)) = core
                    .store()
                    .and_then(|store| store.thread(&thread_id).map_err(map_store_err))
                else {
                    continue;
                };
                let reason = crate::api::engine_error(err).message;
                let text = format!("{CONTINUE_FAILED_TEXT} {reason}");
                let notice = core.store().and_then(|store| {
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
                    core.emit_for_thread(Op::ItemUpsert { item });
                }
            }
        }
    }
}
