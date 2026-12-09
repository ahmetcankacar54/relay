use std::collections::HashSet;
use std::sync::Arc;
use std::time::Instant;

use crate::model::{
    AccessMode, AccountInfo, Agent, Caller, Capabilities, Cursor, Item, Model, Op, Thread,
};
use crate::provider::TurnEnd;
use crate::store::{NewThread, SearchHits, Store, StoreError};

use super::subscriptions::removal_audience;
use super::turns::spawn_turn;
use super::{
    ALL_AGENTS, AgentAvailability, Core, Engine, EngineError, ItemsPage, StateSnapshot,
    ThreadPatch, ThreadSnapshot, forget_of, forget_threads, map_store_err,
};

pub(super) struct CachedModels {
    models: Vec<Model>,
    fetched_at: Instant,
}

impl Engine {
    pub fn create_thread(&self, new: NewThread) -> Result<Thread, EngineError> {
        self.create_thread_inner(&Caller::Desktop, new, false)
    }

    pub(crate) fn create_thread_for(
        &self,
        caller: &Caller,
        new: NewThread,
    ) -> Result<Thread, EngineError> {
        self.create_thread_inner(caller, new, true)
    }

    fn create_thread_inner(
        &self,
        caller: &Caller,
        mut new: NewThread,
        validate_access: bool,
    ) -> Result<Thread, EngineError> {
        let mut core = self.lock_core();
        if core.removing_projects.contains(&new.project_id) {
            return Err(EngineError::NotFound);
        }
        let project = core
            .store()?
            .project(&new.project_id)
            .map_err(map_store_err)?
            .ok_or(EngineError::NotFound)?;

        if let Caller::Device { id: device_id } = caller {
            if !project.phone {
                return Err(EngineError::NotFound);
            }
            if let Some(account_id) = new.account_id.as_deref()
                && !core.policy.account_on_phone(account_id)
            {
                return Err(EngineError::Forbidden(
                    "This account is not allowed on a phone.".to_owned(),
                ));
            }
            if new.access == AccessMode::Full && !core.policy.full_on_phone(device_id) {
                return Err(EngineError::Forbidden(
                    "Full access is not allowed from this device.".to_owned(),
                ));
            }
        }

        let provider = core
            .providers
            .get(&new.agent)
            .cloned()
            .ok_or(EngineError::NoProvider)?;

        let caps = provider.capabilities();

        if validate_access && !caps.access.iter().any(|offer| offer.mode == new.access) {
            return Err(EngineError::Invalid(
                "Access mode is not offered by this agent.".to_owned(),
            ));
        }
        // Full access is confirmed for one message at a time; the thread keeps the agent's
        // ask mode instead.
        new.access = stored_access(&caps, new.access);

        if caps.accounts {
            let Some(account_id) = new.account_id.as_deref() else {
                return Err(EngineError::Invalid(
                    "This agent requires an account.".to_owned(),
                ));
            };
            let Some(info) = core
                .accounts
                .list(new.agent)
                .into_iter()
                .find(|account| account.id == account_id)
            else {
                return Err(EngineError::Invalid("Unknown account.".to_owned()));
            };
            new.account_name = Some(info.name);
        } else {
            if new.account_id.is_some() {
                return Err(EngineError::Invalid(
                    "This agent does not take an account.".to_owned(),
                ));
            }
            new.account_name = None;
        }

        let thread = core.store()?.create_thread(new).map_err(map_store_err)?;
        core.emit_for_project(
            &thread.project_id,
            Op::ThreadUpsert {
                thread: thread.clone(),
            },
        );
        Ok(thread)
    }

    pub(crate) fn state_get(
        &self,
        caller: &Caller,
        include_archived: bool,
    ) -> Result<StateSnapshot, EngineError> {
        let core = self.lock_core();
        let store = core.store()?;
        let mut projects = store.projects().map_err(map_store_err)?;
        let mut threads = store.threads(include_archived).map_err(map_store_err)?;
        if matches!(caller, Caller::Device { .. }) {
            projects.retain(|p| p.phone);
            let allowed_projects: HashSet<&str> = projects.iter().map(|p| p.id.as_str()).collect();
            threads.retain(|t| allowed_projects.contains(t.project_id.as_str()));
        }
        let cursor = Cursor {
            epoch: core.epoch.clone(),
            seq: core.seq,
        };
        Ok(StateSnapshot {
            projects,
            threads,
            cursor,
        })
    }

    pub(crate) fn agents_get(&self) -> Result<Vec<AgentAvailability>, EngineError> {
        let core = self.lock_core();
        let _ = core.store()?;
        let mut out = Vec::with_capacity(ALL_AGENTS.len());
        for agent in ALL_AGENTS {
            match core.providers.get(&agent) {
                Some(provider) => out.push(AgentAvailability {
                    agent,
                    available: true,
                    capabilities: provider.capabilities(),
                }),
                None => out.push(AgentAvailability {
                    agent,
                    available: false,
                    capabilities: empty_capabilities(agent),
                }),
            }
        }
        Ok(out)
    }

    pub(crate) fn accounts_get(
        &self,
        caller: &Caller,
        agent: Agent,
    ) -> Result<Vec<AccountInfo>, EngineError> {
        let (accounts, policy) = {
            let core = self.lock_core();
            let _ = core.store()?;
            (Arc::clone(&core.accounts), Arc::clone(&core.policy))
        };
        let mut list = accounts.list(agent);
        if matches!(caller, Caller::Device { .. }) {
            list.retain(|account| policy.account_on_phone(&account.id));
        }
        Ok(list)
    }

    pub(crate) fn models_get(
        &self,
        caller: &Caller,
        agent: Agent,
        account_id: Option<String>,
    ) -> Result<Vec<Model>, EngineError> {
        let cache_key = (agent, account_id.clone());
        let now = Instant::now();
        let provider = {
            let core = self.lock_core();
            let _ = core.store()?;
            if matches!(caller, Caller::Device { .. })
                && let Some(id) = account_id.as_deref()
                && !core.policy.account_on_phone(id)
            {
                return Err(EngineError::Forbidden(
                    "This account is not allowed on a phone.".to_owned(),
                ));
            }
            if let Some(cached) = core.models_cache.get(&cache_key)
                && now.saturating_duration_since(cached.fetched_at) < core.models_ttl
            {
                return Ok(cached.models.clone());
            }
            core.providers
                .get(&agent)
                .cloned()
                .ok_or(EngineError::NoProvider)?
        };

        // Call the provider outside the engine order lock so CLI probes never stall turns.
        let fetched = provider.models(account_id.as_deref());

        let mut core = self.lock_core();
        let _ = core.store()?;
        // A list from a provider replaced meanwhile is answered but never kept.
        if !core
            .providers
            .get(&agent)
            .is_some_and(|current| super::same_provider(current, &provider))
        {
            return Ok(fetched);
        }
        if fetched.is_empty() {
            core.models_cache.remove(&cache_key);
            return Ok(fetched);
        }
        core.models_cache.insert(
            cache_key,
            CachedModels {
                models: fetched.clone(),
                fetched_at: Instant::now(),
            },
        );
        Ok(fetched)
    }

    pub(crate) fn open_thread_for(
        &self,
        caller: &Caller,
        thread_id: &str,
        page: ItemsPage,
        limit: usize,
    ) -> Result<ThreadSnapshot, EngineError> {
        let mut core = self.lock_core();
        let thread = load_visible_thread(&core, caller, thread_id)?;

        // Flush any buffered coalesced text for this thread before capturing `cursor`, so every
        // byte present in the in-memory `items` snapshot is at or below `cursor.seq`.
        core.flush_coalesced_for_thread(thread_id);

        let (mut items, more, more_after, queued) = {
            let store = core.store()?;
            let (items, more, more_after) =
                items_page(store, thread_id, &page, limit).map_err(map_store_err)?;
            let queued = store.queued(thread_id).map_err(map_store_err)?;
            (items, more, more_after, queued)
        };

        if let Some(active) = core.running.get(thread_id) {
            for item in &mut items {
                if let Some(live) = active.items.get(&item.id) {
                    *item = live.item.clone();
                }
            }
        }

        let cursor = Cursor {
            epoch: core.epoch.clone(),
            seq: core.seq,
        };
        Ok(ThreadSnapshot {
            thread,
            items,
            queued,
            more,
            more_after,
            cursor,
        })
    }

    /// `search`: the titles and messages holding `query` that `caller` may see (a device only
    /// threads in projects open to phones; nobody a thread being removed), newest first, at most
    /// `limit` of each. Archived threads are searched too.
    pub(crate) fn search_for(
        &self,
        caller: &Caller,
        query: &str,
        limit: usize,
    ) -> Result<SearchHits, EngineError> {
        // The query runs on the store's read-only connection, outside the engine's lock.
        let (searcher, hidden) = {
            let core = self.lock_core();
            let hidden: Vec<String> = core.removing.iter().cloned().collect();
            (core.store()?.searcher(), hidden)
        };
        let phone_only = matches!(caller, Caller::Device { .. });
        searcher
            .search(query, limit, phone_only, &hidden)
            .map_err(map_store_err)
    }

    pub fn update_thread(
        &self,
        thread_id: &str,
        patch: ThreadPatch,
    ) -> Result<Thread, EngineError> {
        self.update_thread_for(&Caller::Desktop, thread_id, patch)
    }

    pub(crate) fn update_thread_for(
        &self,
        caller: &Caller,
        thread_id: &str,
        patch: ThreadPatch,
    ) -> Result<Thread, EngineError> {
        let mut core = self.lock_core();
        let mut thread = load_visible_thread(&core, caller, thread_id)?;

        if let Some(title) = patch.title {
            thread.title = title;
            core.fallback_titles.remove(thread_id);
        }
        if let Some(pinned) = patch.pinned {
            thread.pinned = pinned;
        }
        if let Some(archived) = patch.archived {
            thread.archived = archived;
        }
        if let Some(unread) = patch.unread {
            thread.unread = unread;
        }
        // Leave `thread.updated_at` untouched (Rule 12).
        let saved = core.store()?.save_thread(&thread).map_err(map_store_err)?;
        if let Some(active) = core.running.get_mut(thread_id) {
            active.thread = saved.clone();
        }
        core.emit_for_project(
            &saved.project_id,
            Op::ThreadUpsert {
                thread: saved.clone(),
            },
        );
        Ok(saved)
    }

    /// The thread `caller` may see: not one being removed, and for a device only one in a project
    /// open to phones.
    pub(crate) fn visible_thread(
        &self,
        caller: &Caller,
        thread_id: &str,
    ) -> Result<Thread, EngineError> {
        load_visible_thread(&self.lock_core(), caller, thread_id)
    }

    pub fn remove_thread(&self, thread_id: &str) -> Result<(), EngineError> {
        self.remove_thread_for(&Caller::Desktop, thread_id)
    }

    pub(crate) fn remove_thread_for(
        &self,
        caller: &Caller,
        thread_id: &str,
    ) -> Result<(), EngineError> {
        let _activity = self.activity_scope();
        let mut launches = Vec::new();
        let forget;
        {
            let mut core = self.lock_core();
            let thread = load_visible_thread(&core, caller, thread_id)?;
            let project_id = thread.project_id;

            core.removing.insert(thread_id.to_owned());
            if let Some(pos) = core.wait_queue.iter().position(|id| id == thread_id) {
                core.wait_queue.remove(pos);
            }
            super::messages::halt_full(&mut core, thread_id);

            let stop_grace = core.stop_grace;
            if let Some(active) = core.running.get_mut(thread_id) {
                active.stop.set();
                active.pending_approvals.clear();
                active.pending_questions.clear();
                if active.stop_deadline.is_none() {
                    active.stop_deadline = Some(Instant::now() + stop_grace);
                }
                self.wake_timer();
            }

            // Wait for the running turn to finish or hit its grace deadline.
            while let Some((token, deadline)) = core
                .running
                .get(thread_id)
                .map(|a| (a.token, a.stop_deadline))
            {
                let deadline = deadline.unwrap_or_else(|| Instant::now() + core.stop_grace);
                let now = Instant::now();
                if deadline <= now {
                    launches.extend(self.finish_turn_locked(
                        &mut core,
                        thread_id,
                        token,
                        TurnEnd::Interrupted,
                    ));
                    break;
                }
                let (guard, _) = self
                    .turn_done
                    .wait_timeout(core, deadline - now)
                    .unwrap_or_else(|e| e.into_inner());
                core = guard;
            }

            core.removing.remove(thread_id);
            forget = forget_of(&core, thread_id);
            let remove_res = core
                .store()?
                .remove_thread(thread_id)
                .map_err(map_store_err);
            if let Err(err) = remove_res {
                drop(core);
                for launch in launches {
                    spawn_turn(launch);
                }
                return Err(err);
            }
            core.fallback_titles.remove(thread_id);
            let was_phone = core.phone_projects.contains(&project_id);
            core.emit_op(
                Op::ThreadRemove {
                    id: thread_id.to_owned(),
                },
                removal_audience(was_phone),
            );
        }

        for launch in launches {
            spawn_turn(launch);
        }
        // Its turn has ended: the provider ends whatever it still runs for the thread.
        forget_threads(forget);
        Ok(())
    }
}

/// The items of `page` of thread `thread_id` (at most `limit`, which is at least 1, oldest
/// first), whether earlier items exist than it holds, and whether later ones do (said only for a
/// page after a `seq` or around an item). A page around an item the thread does not hold is
/// not found.
fn items_page(
    store: &Store,
    thread_id: &str,
    page: &ItemsPage,
    limit: usize,
) -> Result<(Vec<Item>, bool, bool), StoreError> {
    let limit = limit.max(1);
    match page {
        ItemsPage::Latest | ItemsPage::Before(_) => {
            let before = match page {
                ItemsPage::Before(seq) => Some(*seq),
                _ => None,
            };
            let mut items = store.items(thread_id, before, limit.saturating_add(1))?;
            let more = items.len() > limit;
            if more {
                let excess = items.len() - limit;
                items.drain(..excess);
            }
            Ok((items, more, false))
        }
        ItemsPage::After(seq) => {
            let from = seq.saturating_add(1);
            let mut items = store.items_from(thread_id, from, limit.saturating_add(1))?;
            let more_after = items.len() > limit;
            items.truncate(limit);
            let more = store.has_items_before(thread_id, from)?;
            Ok((items, more, more_after))
        }
        ItemsPage::Around(item_id) => {
            let seq = store
                .item_seq(thread_id, item_id)?
                .ok_or(StoreError::NotFound("item"))?;
            // Up to a page on either side; the item itself starts `later`.
            let earlier = store.items(thread_id, Some(seq), limit)?;
            let later = store.items_from(thread_id, seq, limit.saturating_add(1))?;
            // The item sits in the middle of the page, unless one side runs out first.
            let half = (limit - 1) / 2;
            let take_after = later.len().min(limit - half.min(earlier.len()));
            let take_before = earlier.len().min(limit - take_after);
            let more = earlier.len() > take_before;
            let more_after = later.len() > take_after;
            let mut items = earlier[earlier.len() - take_before..].to_vec();
            items.extend(later.into_iter().take(take_after));
            Ok((items, more, more_after))
        }
    }
}

pub(super) fn load_visible_thread(
    core: &Core,
    caller: &Caller,
    thread_id: &str,
) -> Result<Thread, EngineError> {
    if !core.device_allowed(caller) {
        return Err(EngineError::Forbidden(super::DEVICE_GONE_TEXT.to_owned()));
    }
    if core.removing.contains(thread_id) {
        return Err(EngineError::NotFound);
    }
    let thread = core
        .store()?
        .thread(thread_id)
        .map_err(map_store_err)?
        .ok_or(EngineError::NotFound)?;
    if matches!(caller, Caller::Device { .. }) {
        let visible = core
            .store()?
            .project(&thread.project_id)
            .map_err(map_store_err)?
            .is_some_and(|p| p.phone);
        if !visible {
            return Err(EngineError::NotFound);
        }
    }
    Ok(thread)
}

/// The access a thread may keep: never `full`. Full becomes the agent's `ask` mode, or the first
/// mode it offers that is not `full` when it offers no `ask`.
pub(super) fn stored_access(caps: &Capabilities, access: AccessMode) -> AccessMode {
    if access != AccessMode::Full {
        return access;
    }
    if caps
        .access
        .iter()
        .any(|offer| offer.mode == AccessMode::Ask)
    {
        return AccessMode::Ask;
    }
    caps.access
        .iter()
        .map(|offer| offer.mode)
        .find(|mode| *mode != AccessMode::Full)
        .unwrap_or(AccessMode::Ask)
}

fn empty_capabilities(agent: Agent) -> Capabilities {
    Capabilities {
        agent,
        access: Vec::new(),
        images: false,
        image_max_bytes: 0,
        questions: false,
        interrupt: false,
        steer: false,
        resume: false,
        import: false,
        accounts: false,
    }
}
