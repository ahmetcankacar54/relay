//! The commands a thread's turns left running in the background (a development server, a
//! watcher): how many there are, read from the agent when a turn ends and again every
//! [`COMMANDS_EVERY`] while there are any, kept on the thread ([`Thread::background_commands`]) and
//! sent like any other change of it; and `thread.stopCommands`, which ends them.
//!
//! [`Thread::background_commands`]: crate::model::Thread::background_commands

use std::collections::HashMap;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use crate::model::Caller;
use crate::provider::Provider;

use super::threads::load_visible_thread;
use super::{Core, Engine, EngineError, map_store_err};

/// How often the commands of a thread that still has some are read again: they may end by
/// themselves.
pub const COMMANDS_EVERY: Duration = Duration::from_secs(5);
/// Why `thread.stopCommands` does nothing while a turn runs: the turn's own Stop ends them.
pub const COMMANDS_TURN_RUNNING_TEXT: &str =
    "A turn is running in this session. Stop it to end its commands.";

/// The threads whose commands are to be read, and when.
pub(super) struct CommandsBook {
    due: HashMap<String, Instant>,
    /// A read runs now, on a thread of its own.
    reading: bool,
    every: Duration,
}

impl Default for CommandsBook {
    fn default() -> Self {
        Self {
            due: HashMap::new(),
            reading: false,
            every: COMMANDS_EVERY,
        }
    }
}

impl CommandsBook {
    /// When the timer must look at the book again: the earliest read due, unless one runs (it
    /// wakes the timer when it is over).
    pub(super) fn deadline(&self) -> Option<Instant> {
        if self.reading {
            return None;
        }
        self.due.values().min().copied()
    }
}

impl Core {
    /// Thread `thread_id`'s commands are read as soon as the timer gets to it (the caller wakes
    /// the timer).
    pub(super) fn read_commands_soon(&mut self, thread_id: &str) {
        self.commands
            .due
            .insert(thread_id.to_owned(), Instant::now());
    }

    /// The threads whose commands are due by `now`, taken from the book, when no read runs; the
    /// caller reads them ([`Engine::read_commands`]).
    pub(super) fn take_due_commands(&mut self, now: Instant) -> Vec<String> {
        if self.commands.reading {
            return Vec::new();
        }
        let due: Vec<String> = self
            .commands
            .due
            .iter()
            .filter(|(_, at)| **at <= now)
            .map(|(id, _)| id.clone())
            .collect();
        for id in &due {
            self.commands.due.remove(id);
        }
        if !due.is_empty() {
            self.commands.reading = true;
        }
        due
    }
}

/// What a read of one thread's commands needs, taken under the engine's lock.
struct CommandsRead {
    provider: Arc<dyn Provider>,
    native_id: Option<String>,
    /// The thread's turn when the read started: a read that a turn started after is not kept.
    turn: i64,
}

impl Engine {
    /// Overrides how often the commands of a thread that has some are read again (defaults to
    /// [`COMMANDS_EVERY`]). Intended for tests.
    pub fn set_commands_every(&self, every: Duration) {
        self.lock_core().commands.every = every;
        self.wake_timer();
    }

    /// Reads the commands of `thread_ids` on a thread of its own, then lets the timer go on.
    pub(super) fn read_commands_in_background(&self, thread_ids: Vec<String>) {
        let engine = self.self_weak.clone();
        let spawned = thread::Builder::new()
            .name("relay-commands".to_owned())
            .spawn(move || {
                if let Some(engine) = engine.upgrade() {
                    for id in &thread_ids {
                        engine.read_commands(id);
                    }
                    engine.lock_core().commands.reading = false;
                    engine.wake_timer();
                }
            });
        if spawned.is_err() {
            self.lock_core().commands.reading = false;
        }
    }

    /// Reads how many commands thread `thread_id` left running and keeps it on the thread (sent
    /// when it changed). Nothing is read while a turn of it runs: that turn's end reads it. While
    /// some run, the next read is due in [`COMMANDS_EVERY`]. The agent is asked outside the
    /// engine's lock.
    pub(super) fn read_commands(&self, thread_id: &str) {
        let read = {
            let core = self.lock_core();
            if core.running.contains_key(thread_id) {
                return;
            }
            let Ok(Some(thread)) = core
                .store()
                .and_then(|store| store.thread(thread_id).map_err(super::map_store_err))
            else {
                return;
            };
            let Some(provider) = core.providers.get(&thread.agent).cloned() else {
                return;
            };
            CommandsRead {
                provider,
                native_id: thread.native_id.filter(|id| !id.is_empty()),
                turn: thread.turn,
            }
        };
        let count = match read.native_id.as_deref() {
            Some(native_id) => {
                let listed =
                    relay_core::panic_containment::contain(std::panic::AssertUnwindSafe(|| {
                        read.provider.background_commands(native_id)
                    }))
                    .unwrap_or_default();
                u32::try_from(listed.len()).unwrap_or(u32::MAX)
            }
            None => 0,
        };
        let mut core = self.lock_core();
        if core.running.contains_key(thread_id) || core.removing.contains(thread_id) {
            return;
        }
        let Ok(Some(thread)) = core
            .store()
            .and_then(|store| store.thread(thread_id).map_err(super::map_store_err))
        else {
            return;
        };
        if thread.turn != read.turn {
            return;
        }
        if thread.background_commands != count
            && let Ok(saved) = core.store().and_then(|store| {
                store
                    .set_background_commands(thread_id, count)
                    .map_err(map_store_err)
            })
        {
            core.emit_thread_upsert(saved);
        }
        if count > 0 {
            let every = core.commands.every;
            core.commands
                .due
                .insert(thread_id.to_owned(), Instant::now() + every);
        }
    }

    /// `thread.stopCommands`: ends the commands thread `thread_id`'s turns left running, then reads
    /// them again. A device may for a thread it may see. Refused while a turn of it runs (its Stop
    /// ends them).
    pub(crate) fn stop_commands_for(
        &self,
        caller: &Caller,
        thread_id: &str,
    ) -> Result<(), EngineError> {
        let (provider, native_id) = {
            let core = self.lock_core();
            let thread = load_visible_thread(&core, caller, thread_id)?;
            if core.running.contains_key(thread_id)
                || core.wait_queue.iter().any(|id| id == thread_id)
            {
                return Err(EngineError::Invalid(COMMANDS_TURN_RUNNING_TEXT.to_owned()));
            }
            let provider = core
                .providers
                .get(&thread.agent)
                .cloned()
                .ok_or(EngineError::NoProvider)?;
            (provider, thread.native_id.filter(|id| !id.is_empty()))
        };
        if let Some(native_id) = native_id {
            let _ = relay_core::panic_containment::contain(std::panic::AssertUnwindSafe(|| {
                provider.stop_commands(&native_id);
            }));
        }
        self.read_commands(thread_id);
        Ok(())
    }
}
