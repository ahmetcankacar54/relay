//! What the host learns about running turns, to keep the computer awake while an agent works:
//! told directly (not through the stream of operations, which a slow reader may skip), in order,
//! outside the engine's lock.

use std::sync::{Arc, MutexGuard};

use crate::provider::Provider;

use super::{Core, Engine, same_provider};

/// How many turns run, and how many of them only wait for the owner.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Activity {
    /// Turns whose worker runs: from the moment the turn starts until its provider has returned,
    /// however the turn ends (completed, failed, stopped, its thread removed).
    pub running: u32,
    /// Those of them with at least one approval or question open. The engine cannot tell whether
    /// the agent goes on with something else meanwhile, so a turn counts as waiting whenever it
    /// has one open.
    pub waiting: u32,
}

/// Told every change of [`Activity`].
pub type ActivityListener = Arc<dyn Fn(Activity) + Send + Sync>;

/// One delivery at a time, always of the latest [`Activity`]: a change made while a listener
/// runs (on any thread, the listener's own included) is delivered by the thread already
/// delivering, once its listener has returned.
#[derive(Default)]
pub(super) struct ActivityHub {
    listener: Option<ActivityListener>,
    /// What the listener was last told; `None` until it was told anything.
    last: Option<Activity>,
    /// A thread is delivering.
    delivering: bool,
    /// Something may have changed since the delivering thread last read the activity.
    again: bool,
}

/// Publishes the activity when dropped. Declared before the engine's lock is taken, it drops
/// after that lock is released.
pub(super) struct ActivityScope<'a>(&'a Engine);

impl Drop for ActivityScope<'_> {
    fn drop(&mut self) {
        self.0.publish_activity();
    }
}

impl Core {
    pub(super) fn activity(&self) -> Activity {
        let running = self.workers.len();
        let waiting = self
            .running
            .values()
            .filter(|active| {
                self.workers.contains_key(&active.token)
                    && (!active.pending_approvals.is_empty()
                        || !active.pending_questions.is_empty())
            })
            .count();
        Activity {
            running: u32::try_from(running).unwrap_or(u32::MAX),
            waiting: u32::try_from(waiting).unwrap_or(u32::MAX),
        }
    }

    /// Takes the providers that were replaced and on which no worker runs any more.
    pub(super) fn take_idle_retired(&mut self) -> Vec<Arc<dyn Provider>> {
        let (busy, idle): (Vec<_>, Vec<_>) = std::mem::take(&mut self.retiring)
            .into_iter()
            .partition(|(_, provider)| {
                self.workers
                    .values()
                    .any(|worker| same_provider(&worker.provider, provider))
            });
        self.retiring = busy;
        idle.into_iter().map(|(_, provider)| provider).collect()
    }
}

impl Engine {
    /// Tells `listener` the current [`Activity`] at once, then every change of it, in order, on
    /// the thread that made the change (or on the one already telling an earlier change), never
    /// under the engine's lock: the listener may call the engine.
    pub fn set_activity_listener(&self, listener: ActivityListener) {
        {
            let mut hub = self.lock_activity();
            hub.listener = Some(listener);
            hub.last = None;
        }
        self.publish_activity();
    }

    /// The current [`Activity`].
    pub fn activity(&self) -> Activity {
        self.lock_core().activity()
    }

    pub(super) fn activity_scope(&self) -> ActivityScope<'_> {
        ActivityScope(self)
    }

    /// Tells the listener the activity when it changed. Must not be called under the engine's
    /// lock.
    pub(super) fn publish_activity(&self) {
        {
            let mut hub = self.lock_activity();
            if hub.listener.is_none() {
                return;
            }
            hub.again = true;
            if hub.delivering {
                return;
            }
            hub.delivering = true;
        }
        loop {
            self.lock_activity().again = false;
            let now = self.lock_core().activity();
            let tell = {
                let mut hub = self.lock_activity();
                if hub.last == Some(now) {
                    None
                } else {
                    hub.last = Some(now);
                    hub.listener.clone()
                }
            };
            if let Some(listener) = tell {
                // A listener that panics never stops later deliveries.
                let _ =
                    relay_core::panic_containment::contain(std::panic::AssertUnwindSafe(|| {
                        listener(now)
                    }));
            }
            let mut hub = self.lock_activity();
            if !hub.again {
                hub.delivering = false;
                return;
            }
        }
    }

    /// The worker of the turn `token` has returned: it no longer runs, and a provider replaced
    /// while it ran is shut down when this was its last worker (outside the engine's lock).
    pub(super) fn worker_ended(&self, token: u64) {
        let _activity = self.activity_scope();
        let retired = {
            let mut core = self.lock_core();
            if core.workers.remove(&token).is_none() {
                return;
            }
            core.take_idle_retired()
        };
        for provider in retired {
            provider.shutdown();
        }
    }

    fn lock_activity(&self) -> MutexGuard<'_, ActivityHub> {
        self.activity.lock().unwrap_or_else(|e| e.into_inner())
    }
}
