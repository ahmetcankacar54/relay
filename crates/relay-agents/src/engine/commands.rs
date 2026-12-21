//! The commands a thread's turns left running in the background (a development server, a
//! watcher): how many there are, read from the agent when a turn ends and again every
//! [`COMMANDS_EVERY`] while there are any, kept on the thread ([`Thread::background_commands`]) and
//! sent like any other change of it; and `thread.stopCommands`, which ends them.
//!
//! Only a complete listing changes the count. One that fails (an error, a refusal or no answer
//! in time) keeps the count known before, and the thread is read again later, the wait doubling
//! from [`COMMANDS_EVERY`] up to [`COMMANDS_BACKOFF_MAX`] while reads keep failing. Each thread is
//! read on a thread of its own, at most [`COMMANDS_READS_AT_ONCE`] at a time: a slow read never
//! holds up the reads of other threads while fewer than that many run, and past that a due read
//! waits at most for one read to end (each asks the agent for at most a few seconds).
//!
//! While `thread.stopCommands` ends a thread's commands, no turn of that thread starts: a message
//! sent or resumed then waits, as for a free slot, until the commands are ended.
//!
//! [`Thread::background_commands`]: crate::model::Thread::background_commands

use std::collections::{HashMap, HashSet};
use std::thread;
use std::time::{Duration, Instant};

use crate::model::Caller;

use super::threads::load_visible_thread;
use super::turns::spawn_turn;
use super::{Core, Engine, EngineError, Forget, holders_of, map_store_err};

/// How often the commands of a thread that still has some are read again: they may end by
/// themselves.
pub const COMMANDS_EVERY: Duration = Duration::from_secs(5);
/// The longest wait before a thread whose reads keep failing is read again.
pub const COMMANDS_BACKOFF_MAX: Duration = Duration::from_secs(30);
/// The most reads of threads' commands that run at the same time.
pub const COMMANDS_READS_AT_ONCE: usize = 8;
/// Why `thread.stopCommands` does nothing while a turn runs: the turn's own Stop ends them.
pub const COMMANDS_TURN_RUNNING_TEXT: &str =
    "A turn is running in this session. Stop it to end its commands.";
/// Why `thread.stopCommands` did not end a thread's commands, when the agent says no more.
pub const COMMANDS_NOT_ENDED_TEXT: &str =
    "Relay could not end the commands this session left running.";

/// The threads whose commands are to be read, and when.
pub(super) struct CommandsBook {
    due: HashMap<String, Instant>,
    /// The threads read now, each on a thread of its own.
    reading: HashSet<String>,
    /// By thread, how many reads in a row failed.
    failures: HashMap<String, u32>,
    every: Duration,
    backoff_max: Duration,
    /// By thread, how many holds keep its turns from starting now: each `thread.stopCommands`
    /// that ends its commands, each `worktree.remove` that deletes its working copy, and each
    /// `restore.apply` that restores it ([`Ending`]).
    ending: HashMap<String, usize>,
    /// The threads whose last turn ended on an agent that keeps commands between turns
    /// ([`Provider::reports_background_commands`]) and whose commands were not listed completely
    /// since: what they left running is not known yet.
    unread: HashSet<String>,
}

impl Default for CommandsBook {
    fn default() -> Self {
        Self {
            due: HashMap::new(),
            reading: HashSet::new(),
            failures: HashMap::new(),
            every: COMMANDS_EVERY,
            backoff_max: COMMANDS_BACKOFF_MAX,
            ending: HashMap::new(),
            unread: HashSet::new(),
        }
    }
}

impl CommandsBook {
    /// When the timer must look at the book again: the earliest read due of a thread not read
    /// now, unless as many reads run as may (the end of one wakes the timer).
    pub(super) fn deadline(&self) -> Option<Instant> {
        if self.reading.len() >= COMMANDS_READS_AT_ONCE {
            return None;
        }
        self.due
            .iter()
            .filter(|(id, _)| !self.reading.contains(*id))
            .map(|(_, at)| *at)
            .min()
    }

    /// Whether `thread.stopCommands` ends thread `thread_id`'s commands now.
    pub(super) fn ending(&self, thread_id: &str) -> bool {
        self.ending.contains_key(thread_id)
    }

    /// Thread `thread_id`'s last turn has ended on an agent that keeps commands between turns:
    /// until the first complete listing after it, what it left running is not known.
    pub(super) fn mark_unread(&mut self, thread_id: &str) {
        self.unread.insert(thread_id.to_owned());
    }

    /// Whether what thread `thread_id`'s last turn left running is not known yet
    /// ([`CommandsBook::mark_unread`]).
    pub(super) fn unread(&self, thread_id: &str) -> bool {
        self.unread.contains(thread_id)
    }

    /// The wait before the next read of a thread whose last `failures` reads failed in a row:
    /// [`COMMANDS_EVERY`] doubled for each failure after the first, at most
    /// [`COMMANDS_BACKOFF_MAX`].
    fn backoff(&self, failures: u32) -> Duration {
        let doubled = self
            .every
            .saturating_mul(1u32 << failures.saturating_sub(1).min(16));
        doubled.min(self.backoff_max)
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

    /// A read of thread `thread_id`'s commands failed: it is read again after a wait that grows
    /// with each failure in a row ([`CommandsBook::backoff`]).
    fn read_commands_later(&mut self, thread_id: &str) {
        let failures = self
            .commands
            .failures
            .entry(thread_id.to_owned())
            .or_insert(0);
        *failures = failures.saturating_add(1);
        let failures = *failures;
        let wait = self.commands.backoff(failures);
        self.commands
            .due
            .insert(thread_id.to_owned(), Instant::now() + wait);
    }

    /// The threads whose commands are due by `now` and are not read now, taken from the book and
    /// counted as read, as many as may be read at once; the caller reads them
    /// ([`Engine::read_commands_in_background`]).
    pub(super) fn take_due_commands(&mut self, now: Instant) -> Vec<String> {
        let room = COMMANDS_READS_AT_ONCE.saturating_sub(self.commands.reading.len());
        let mut due: Vec<(String, Instant)> = self
            .commands
            .due
            .iter()
            .filter(|(id, at)| **at <= now && !self.commands.reading.contains(*id))
            .map(|(id, at)| (id.clone(), *at))
            .collect();
        due.sort_by_key(|(_, at)| *at);
        due.truncate(room);
        let due: Vec<String> = due.into_iter().map(|(id, _)| id).collect();
        for id in &due {
            self.commands.due.remove(id);
            self.commands.reading.insert(id.clone());
        }
        due
    }
}

/// What a read of one thread's commands needs, taken under the engine's lock.
struct CommandsRead {
    /// Every provider that may hold them, each with the thread's native id ([`holders_of`]).
    holders: Vec<Forget>,
    /// The thread's turn when the read started: a read that a turn started after is not kept.
    turn: i64,
}

/// Keeps turns of a thread from starting while it lives ([`Ending::hold`]), and lets them start
/// again once dropped: while `thread.stopCommands` ends its commands, `worktree.remove` deletes
/// its working copy, or `restore.apply` restores it. Dropped outside the engine's lock.
pub(super) struct Ending<'a> {
    engine: &'a Engine,
    thread_id: String,
}

impl<'a> Ending<'a> {
    /// From now until the hold is dropped, no turn of thread `thread_id` starts: a message sent
    /// or resumed meanwhile waits, as for a free slot.
    pub(super) fn hold(engine: &'a Engine, core: &mut Core, thread_id: &str) -> Self {
        *core
            .commands
            .ending
            .entry(thread_id.to_owned())
            .or_insert(0) += 1;
        Ending {
            engine,
            thread_id: thread_id.to_owned(),
        }
    }
}

impl Drop for Ending<'_> {
    fn drop(&mut self) {
        let launches = {
            let mut core = self.engine.lock_core();
            if let Some(count) = core.commands.ending.get_mut(&self.thread_id) {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    core.commands.ending.remove(&self.thread_id);
                }
            }
            // A run that waited for the end of it, and what waited behind it, may start now.
            self.engine.launch_waiting_locked(&mut core)
        };
        for launch in launches {
            spawn_turn(launch);
        }
    }
}

impl Engine {
    /// Overrides how often the commands of a thread that has some are read again (defaults to
    /// [`COMMANDS_EVERY`]); the longest wait after failed reads becomes six times that. Intended
    /// for tests.
    pub fn set_commands_every(&self, every: Duration) {
        {
            let mut core = self.lock_core();
            core.commands.every = every;
            core.commands.backoff_max = every.saturating_mul(6);
        }
        self.wake_timer();
    }

    /// Reads the commands of each of `thread_ids` on a thread of its own; the end of each read
    /// lets the timer go on.
    pub(super) fn read_commands_in_background(&self, thread_ids: Vec<String>) {
        for id in thread_ids {
            let engine = self.self_weak.clone();
            let thread_id = id.clone();
            let spawned = thread::Builder::new()
                .name("relay-commands".to_owned())
                .spawn(move || {
                    if let Some(engine) = engine.upgrade() {
                        engine.read_commands(&thread_id);
                        engine.lock_core().commands.reading.remove(&thread_id);
                        engine.wake_timer();
                    }
                });
            if spawned.is_err() {
                // Read again later, as after a failed read.
                let mut core = self.lock_core();
                core.commands.reading.remove(&id);
                let every = core.commands.every;
                core.commands.due.insert(id, Instant::now() + every);
            }
        }
    }

    /// Reads how many commands thread `thread_id` left running and keeps it on the thread (sent
    /// when it changed). Nothing is read while a turn of it runs: that turn's end reads it. While
    /// some run, the next read is due in [`COMMANDS_EVERY`]. A read that could not list them
    /// completely changes nothing, and the next one is due after a longer wait (see the module).
    /// The agent's provider and every replaced one that still runs are asked, outside the engine's
    /// lock, and the count is their sum; without any, nothing of the thread runs any more. A store
    /// that cannot be read now is tried again like a failed read.
    pub(super) fn read_commands(&self, thread_id: &str) {
        let read = {
            let mut core = self.lock_core();
            if core.running.contains_key(thread_id) {
                return;
            }
            let thread = match core
                .store()
                .and_then(|store| store.thread(thread_id).map_err(map_store_err))
            {
                Ok(Some(thread)) => thread,
                Ok(None) => return,
                Err(_) => return core.read_commands_later(thread_id),
            };
            CommandsRead {
                holders: holders_of(&core, &thread),
                turn: thread.turn,
            }
        };
        let listed = read
            .holders
            .iter()
            .map(|(provider, native_id)| {
                relay_core::panic_containment::contain(std::panic::AssertUnwindSafe(|| {
                    provider.background_commands(native_id)
                }))
                .ok()
                .flatten()
                .map(|listed| u32::try_from(listed.len()).unwrap_or(u32::MAX))
            })
            .try_fold(0u32, |sum, count| Some(sum.saturating_add(count?)));
        let mut core = self.lock_core();
        if core.running.contains_key(thread_id) || core.removing.contains(thread_id) {
            return;
        }
        let thread = match core
            .store()
            .and_then(|store| store.thread(thread_id).map_err(map_store_err))
        {
            Ok(Some(thread)) => thread,
            Ok(None) => return,
            Err(_) => return core.read_commands_later(thread_id),
        };
        if thread.turn != read.turn {
            return;
        }
        let Some(count) = listed else {
            // The count known before stays, and the thread is read again later.
            return core.read_commands_later(thread_id);
        };
        if thread.background_commands != count {
            let saved = core.store().and_then(|store| {
                store
                    .set_background_commands(thread_id, count)
                    .map_err(map_store_err)
            });
            match saved {
                Ok(saved) => core.emit_thread_upsert(saved),
                Err(_) => return core.read_commands_later(thread_id),
            }
        }
        core.commands.failures.remove(thread_id);
        core.commands.unread.remove(thread_id);
        if count > 0 {
            let every = core.commands.every;
            core.commands
                .due
                .insert(thread_id.to_owned(), Instant::now() + every);
        } else {
            core.commands.due.remove(thread_id);
        }
    }

    /// `thread.stopCommands`: ends the commands thread `thread_id`'s turns left running, then reads
    /// them again. A device may for a thread it may see. Refused while a turn of it runs (its Stop
    /// ends them); while they are ended no turn of the thread starts. Every provider that may hold
    /// some is asked, as for a read, and all must end them; without any, none run. When the agent
    /// could not end them, the answer says so in one sentence, and the count stays as read again.
    pub(crate) fn stop_commands_for(
        &self,
        caller: &Caller,
        thread_id: &str,
    ) -> Result<(), EngineError> {
        let (holders, ending) = {
            let mut core = self.lock_core();
            let thread = load_visible_thread(&core, caller, thread_id)?;
            if core.running.contains_key(thread_id) || core.is_waiting(thread_id) {
                return Err(EngineError::Invalid(COMMANDS_TURN_RUNNING_TEXT.to_owned()));
            }
            // From here until the commands are ended, no turn of the thread starts.
            let ending = Ending::hold(self, &mut core, thread_id);
            (holders_of(&core, &thread), ending)
        };
        let mut ended = Ok(());
        for (provider, native_id) in holders {
            let stopped =
                relay_core::panic_containment::contain(std::panic::AssertUnwindSafe(|| {
                    provider.stop_commands(&native_id)
                }))
                .unwrap_or_else(|_| Err(COMMANDS_NOT_ENDED_TEXT.to_owned()));
            ended = ended.and(stopped);
        }
        drop(ending);
        self.read_commands(thread_id);
        ended.map_err(EngineError::Invalid)
    }
}
