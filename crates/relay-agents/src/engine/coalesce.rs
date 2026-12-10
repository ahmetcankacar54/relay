use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::time::Instant;

use crate::model::{AppendField, Caller, Item, Op};
use crate::provider::TurnEnd;

use super::attachments::{remove_files, unsent_cutoff};
use super::subscriptions::Audience;
use super::turns::{TurnLaunch, spawn_turn};
use super::{Core, Engine};

#[derive(Default)]
pub(super) struct CoalesceState {
    pub(super) last_emit: Option<Instant>,
    pub(super) pending_field: Option<AppendField>,
    pub(super) pending_chunk: String,
    pub(super) flush_at: Option<Instant>,
}

impl Core {
    pub(super) fn flush_coalesced_for_thread(&mut self, thread_id: &str) {
        let now = Instant::now();
        let pending: Vec<(String, AppendField, String)> = {
            let Some(active) = self.running.get_mut(thread_id) else {
                return;
            };
            let mut out = Vec::new();
            for item_id in &active.item_order {
                if let Some(live) = active.items.get_mut(item_id)
                    && !live.coalesce.pending_chunk.is_empty()
                    && let Some(field) = live.coalesce.pending_field.take()
                {
                    let chunk = std::mem::take(&mut live.coalesce.pending_chunk);
                    live.coalesce.flush_at = None;
                    live.coalesce.last_emit = Some(now);
                    out.push((item_id.clone(), field, chunk));
                }
            }
            if out.is_empty() {
                return;
            }
            out
        };
        let audience = Audience::thread(thread_id);
        for (item_id, field, chunk) in pending {
            self.emit_raw(
                Op::ItemAppend {
                    thread_id: thread_id.to_owned(),
                    item_id,
                    field,
                    chunk,
                },
                audience.clone(),
            );
        }
    }

    pub(super) fn flush_coalesced_other_items(&mut self, thread_id: &str, keep_item_id: &str) {
        let now = Instant::now();
        let pending: Vec<(String, AppendField, String)> = {
            let Some(active) = self.running.get_mut(thread_id) else {
                return;
            };
            let mut out = Vec::new();
            for item_id in &active.item_order {
                if item_id == keep_item_id {
                    continue;
                }
                if let Some(live) = active.items.get_mut(item_id)
                    && !live.coalesce.pending_chunk.is_empty()
                    && let Some(field) = live.coalesce.pending_field.take()
                {
                    let chunk = std::mem::take(&mut live.coalesce.pending_chunk);
                    live.coalesce.flush_at = None;
                    live.coalesce.last_emit = Some(now);
                    out.push((item_id.clone(), field, chunk));
                }
            }
            if out.is_empty() {
                return;
            }
            out
        };
        let audience = Audience::thread(thread_id);
        for (item_id, field, chunk) in pending {
            self.emit_raw(
                Op::ItemAppend {
                    thread_id: thread_id.to_owned(),
                    item_id,
                    field,
                    chunk,
                },
                audience.clone(),
            );
        }
    }

    fn flush_due_coalesced(&mut self, now: Instant) {
        let mut to_emit: Vec<(String, String, AppendField, String)> = Vec::new();
        for (tid, active) in self.running.iter_mut() {
            for item_id in &active.item_order {
                if let Some(live) = active.items.get_mut(item_id)
                    && !live.coalesce.pending_chunk.is_empty()
                    && live.coalesce.flush_at.is_some_and(|due| due <= now)
                    && let Some(field) = live.coalesce.pending_field.take()
                {
                    let chunk = std::mem::take(&mut live.coalesce.pending_chunk);
                    live.coalesce.flush_at = None;
                    live.coalesce.last_emit = Some(now);
                    to_emit.push((tid.clone(), item_id.clone(), field, chunk));
                }
            }
        }
        for (thread_id, item_id, field, chunk) in to_emit {
            let audience = Audience::thread(&thread_id);
            self.emit_raw(
                Op::ItemAppend {
                    thread_id,
                    item_id,
                    field,
                    chunk,
                },
                audience,
            );
        }
    }
}

impl Engine {
    /// One pass of the timer: whether it should end, when it is due again, the turns to start,
    /// the files of swept unsent images to remove, the threads whose commands to read and the
    /// threads to continue (each done outside the engine's lock).
    fn tick_maintenance(&self) -> Tick {
        let mut core = self.lock_core();
        if core.shutting_down || core.store.is_none() {
            return Tick {
                stop: true,
                ..Tick::default()
            };
        }

        // 0. Sweep unsent images older than a day, once every `sweep_every`. Only rows go here;
        //    their files are removed by the caller after the lock is released.
        let mut swept = Vec::new();
        if Instant::now() >= core.next_sweep {
            let store = core.store.as_ref().unwrap();
            if let Ok(paths) = store.sweep_unsent(unsent_cutoff(store)) {
                swept = paths;
            }
            core.next_sweep = Instant::now() + core.sweep_every;
        }

        let now = Instant::now();
        let flush_every = core.flush_every;

        // 1. Flush any coalesced ItemAppend whose coalesce window elapsed.
        core.flush_due_coalesced(now);

        // 2. Flush any streaming item whose dirty_since + flush_every has elapsed.
        let mut to_flush: Vec<(String, u64, String, Item)> = Vec::new();
        for (tid, active) in core.running.iter_mut() {
            for (item_id, live) in active.items.iter_mut() {
                if let Some(since) = live.dirty_since
                    && now.saturating_duration_since(since) >= flush_every
                {
                    live.dirty_since = None;
                    to_flush.push((
                        tid.clone(),
                        active.token,
                        item_id.clone(),
                        live.item.clone(),
                    ));
                }
            }
        }
        let mut store_failed: Vec<(String, u64)> = Vec::new();
        for (tid, token, item_id, item) in to_flush {
            match core.store.as_ref().unwrap().save_item(&item) {
                Ok(saved) => {
                    if let Some(live) = core
                        .running
                        .get_mut(&tid)
                        .and_then(|a| a.items.get_mut(&item_id))
                    {
                        live.item = saved;
                    }
                }
                Err(_) => {
                    store_failed.push((tid, token));
                }
            }
        }

        let mut launches = Vec::new();
        for (tid, token) in store_failed {
            launches.extend(self.fail_turn_for_store_error_locked(&mut core, &tid, token));
        }

        // 3. End any stopped turn whose stop_deadline has elapsed.
        let expired: Vec<(String, u64)> = core
            .running
            .iter()
            .filter(|(_, active)| active.stop_deadline.is_some_and(|d| d <= now))
            .map(|(tid, active)| (tid.clone(), active.token))
            .collect();
        for (tid, token) in expired {
            launches.extend(self.finish_turn_locked(&mut core, &tid, token, TurnEnd::Interrupted));
        }

        // 4. Send the limits changes held back until now, and what time alone changed.
        let limits_due = core.tick_limits(now);

        // 5. The commands to read, and the threads whose time to continue has come.
        let commands = core.take_due_commands(now);
        let wall = core.store.as_ref().unwrap().now();
        let continuations = core.take_due_continuations(wall);

        // 6. Compute the earliest remaining deadline across dirty items, coalescing buffers,
        //    stopping turns, limits entries, commands to read and threads to continue.
        let mut next_deadline: Option<Instant> = Some(core.next_sweep);
        if let Some(due) = limits_due {
            next_deadline = min_deadline(next_deadline, due);
        }
        if let Some(due) = core.commands.deadline() {
            next_deadline = min_deadline(next_deadline, due);
        }
        if let Some(due) = core.continuations_deadline(wall, now) {
            next_deadline = min_deadline(next_deadline, due);
        }
        for active in core.running.values() {
            if let Some(deadline) = active.stop_deadline {
                next_deadline = min_deadline(next_deadline, deadline);
            }
            for live in active.items.values() {
                if let Some(since) = live.dirty_since {
                    next_deadline = min_deadline(next_deadline, since + flush_every);
                }
                if let Some(flush_at) = live.coalesce.flush_at {
                    next_deadline = min_deadline(next_deadline, flush_at);
                }
            }
        }

        Tick {
            stop: false,
            deadline: next_deadline,
            launches,
            swept,
            commands,
            continuations,
        }
    }
}

/// What one pass of the timer leaves to do outside the engine's lock.
#[derive(Default)]
struct Tick {
    stop: bool,
    deadline: Option<Instant>,
    launches: Vec<TurnLaunch>,
    swept: Vec<PathBuf>,
    commands: Vec<String>,
    continuations: Vec<(String, Caller)>,
}

pub(super) fn timer_loop(engine_weak: Weak<Engine>, notify: Arc<(Mutex<u64>, Condvar)>) {
    let mut next_deadline: Option<Instant> = None;
    let mut observed_gen = 0u64;
    loop {
        {
            let (lock, cv) = &*notify;
            let gen_guard = lock.lock().unwrap_or_else(|e| e.into_inner());
            if *gen_guard == observed_gen {
                match next_deadline {
                    Some(deadline) => {
                        if let Some(wait_for) = deadline.checked_duration_since(Instant::now()) {
                            drop(cv.wait_timeout(gen_guard, wait_for));
                        }
                    }
                    None => {
                        drop(cv.wait(gen_guard));
                    }
                }
            }
        }

        observed_gen = *notify.0.lock().unwrap_or_else(|e| e.into_inner());
        let Some(engine) = engine_weak.upgrade() else {
            return;
        };
        let Tick {
            stop: stop_loop,
            deadline,
            launches,
            swept,
            commands,
            continuations,
        } = engine.tick_maintenance();
        // A turn the engine ended or failed here no longer waits for the owner.
        engine.publish_activity();
        if !commands.is_empty() {
            engine.read_commands_in_background(commands);
        }
        engine.run_continuations(continuations);
        // Drop the strong Engine reference BEFORE sleeping so dropping the caller's Arc<Engine>
        // can immediately tear down the engine without being kept alive by this timer thread.
        drop(engine);

        remove_files(&swept);
        for launch in launches {
            spawn_turn(launch);
        }
        if stop_loop {
            return;
        }
        next_deadline = deadline;
    }
}

fn min_deadline(current: Option<Instant>, candidate: Instant) -> Option<Instant> {
    Some(match current {
        Some(cur) => cur.min(candidate),
        None => candidate,
    })
}
