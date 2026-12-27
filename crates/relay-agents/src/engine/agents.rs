//! Which provider runs an agent's turns: swapped while Relay runs (a CLI path chosen in Settings),
//! and what everyone subscribed learns when the agents change.

use std::sync::Arc;

use crate::model::{Agent, Op};
use crate::provider::{CapabilitiesChanged, Provider};

use super::subscriptions::Audience;
use super::{Engine, same_provider};

impl Engine {
    /// Names what the host does before a turn may start or an agent's models are read, whoever
    /// asks (the desktop, a phone, another agent): it looks again which CLIs there are and tells
    /// ([`Engine::set_provider`]), since one may have been updated and its old copy removed.
    /// Called outside the engine's lock.
    pub fn set_look_for_agents(&self, look: Arc<dyn Fn() + Send + Sync>) {
        self.lock_core().look_for_agents = Some(look);
    }

    pub(crate) fn look_for_agents(&self) {
        let look = self.lock_core().look_for_agents.clone();
        if let Some(look) = look {
            look();
        }
    }

    /// Makes `provider` run the future turns of `agent`; `None` leaves the agent without one, so
    /// its next turn fails as for an agent that is not installed.
    ///
    /// A turn of the agent that is running, starting or waiting for an answer keeps the provider
    /// it started with. The provider replaced is shut down once its last such turn has ended, or
    /// at once when it has none, outside the engine's lock; until then a removed thread's session
    /// is also forgotten there. The agent's cached models are dropped, and every subscriber is
    /// sent `agents-changed`. The limits entry of the agent's CLI is read again from the new
    /// provider, with nothing of the old one's kept.
    pub fn set_provider(&self, agent: Agent, provider: Option<Arc<dyn Provider>>) {
        if let Some(new) = &provider {
            new.on_capabilities_changed(self.capabilities_notifier());
            new.on_limits_changed(self.limits_notifier(agent));
        }
        let shut_down: Vec<Arc<dyn Provider>> = {
            let mut core = self.lock_core();
            if core.shutting_down || core.store.is_none() {
                // Nothing runs on a provider that arrives while the engine ends.
                provider.into_iter().collect()
            } else {
                let old = match provider {
                    Some(new) => {
                        // A provider that comes back is no longer on its way out.
                        core.retiring.retain(|(_, p)| !same_provider(p, &new));
                        core.providers.insert(agent, new)
                    }
                    None => core.providers.remove(&agent),
                };
                core.models_cache.retain(|(cached, _), _| *cached != agent);
                core.emit_op(Op::AgentsChanged, Audience::all());
                match old {
                    Some(old)
                        if !core.providers.values().any(|p| same_provider(p, &old))
                            && !core.retiring.iter().any(|(_, p)| same_provider(p, &old)) =>
                    {
                        if core
                            .workers
                            .values()
                            .any(|worker| same_provider(&worker.provider, &old))
                        {
                            core.retiring.push((agent, old));
                            Vec::new()
                        } else {
                            vec![old]
                        }
                    }
                    _ => Vec::new(),
                }
            }
        };
        for provider in shut_down {
            provider.shutdown();
        }
        // The CLI's entry keeps nothing of the old CLI's sign-in: Codex starts empty again, and
        // Antigravity shows what the new one reads.
        self.limits_provider_replaced(agent);
    }

    /// What a provider calls when its capabilities changed by themselves.
    pub(super) fn capabilities_notifier(&self) -> CapabilitiesChanged {
        let engine = self.self_weak.clone();
        Arc::new(move || {
            if let Some(engine) = engine.upgrade() {
                engine.agents_changed();
            }
        })
    }

    fn agents_changed(&self) {
        let mut core = self.lock_core();
        if core.shutting_down || core.store.is_none() {
            return;
        }
        core.emit_op(Op::AgentsChanged, Audience::all());
    }
}
