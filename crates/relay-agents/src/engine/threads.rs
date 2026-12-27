use std::collections::HashSet;
use std::sync::Arc;
use std::time::Instant;

use crate::model::{
    AccessMode, AccountInfo, Agent, Caller, Capabilities, Cursor, Item, Model, Op, Project, Thread,
};
use crate::provider::TurnEnd;
use crate::store::{NewThread, SearchHits, Store, StoreError};

use super::subscriptions::{Audience, removal_audience};
use super::turns::spawn_turn;
use super::{
    ALL_AGENTS, AgentAvailability, Core, Engine, EngineError, ItemsPage, StateSnapshot,
    ThreadPatch, ThreadSnapshot, forget_of, forget_threads, map_store_err, plain_model_and_effort,
};

pub(super) struct CachedModels {
    models: Vec<Model>,
    fetched_at: Instant,
}

impl CachedModels {
    pub(super) fn models(&self) -> &[Model] {
        &self.models
    }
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
        // The model and the effort a thread keeps are plain names, whoever creates it.
        (new.model, new.effort) = plain_model_and_effort(new.model.take(), new.effort.take())?;
        let mut core = self.lock_core();
        core.check_new_thread(caller, &mut new, validate_access)?;
        let thread = core.store()?.create_thread(new).map_err(map_store_err)?;
        core.place_on_phone(&thread);
        core.emit_thread_upsert(thread.clone());
        Ok(thread)
    }

    pub(crate) fn state_get(
        &self,
        caller: &Caller,
        include_archived: bool,
    ) -> Result<StateSnapshot, EngineError> {
        if !self.device_allowed(caller) {
            return Err(EngineError::Forbidden(super::DEVICE_GONE_TEXT.to_owned()));
        }
        self.look_for_folders()?;
        let mut core = self.lock_core();
        // Asked again: a slow disk may have taken long enough for the device to be removed.
        if !core.device_allowed(caller) {
            return Err(EngineError::Forbidden(super::DEVICE_GONE_TEXT.to_owned()));
        }
        let store = core.store()?;
        let mut projects: Vec<Project> = store
            .projects()
            .map_err(map_store_err)?
            .into_iter()
            .map(|project| core.with_missing(project))
            .collect();
        let mut threads = store.threads(include_archived).map_err(map_store_err)?;
        if matches!(caller, Caller::Device { .. }) {
            projects.retain(|p| p.phone);
            let open: HashSet<&str> = projects.iter().map(|p| p.id.as_str()).collect();
            threads.retain(|t| {
                super::phone::phone_rule(
                    core.policy.as_ref(),
                    open.contains(t.project_id.as_str()),
                    t.not_for_phones,
                    t.account_id.as_deref(),
                ) && core.parent_on_phone(t.parent_id.as_deref())
                    && !core.removing.contains(&t.id)
            });
        }
        core.given_from_now(caller);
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

    /// The agents, and the access new sessions start with when their project has no remembered
    /// choice ([`super::Policy::default_access`]): for a device only when it may use that mode.
    pub(crate) fn agents_get(
        &self,
        caller: &Caller,
    ) -> Result<(Vec<AgentAvailability>, Option<AccessMode>), EngineError> {
        let core = self.lock_core();
        let _ = core.store()?;
        let default_access = core.policy.default_access().filter(|mode| match caller {
            Caller::Desktop => true,
            Caller::Device { id } => *mode != AccessMode::Full || core.policy.full_on_phone(id),
        });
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
        Ok((out, default_access))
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
            // An account closed to phones is to a device as one that is not there.
            if matches!(caller, Caller::Device { .. })
                && let Some(id) = account_id.as_deref()
                && (!core.policy.account_on_phone(id)
                    || !core.accounts.list(agent).iter().any(|a| a.id == id))
            {
                return Err(EngineError::NotFound);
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
        let mut fetched = provider.models(account_id.as_deref());
        // An account that cannot be read now (Relay holds its profile while it renews the sign-in)
        // is offered what every account takes, for this answer only.
        let read = !fetched.is_empty();
        if !read && account_id.is_some() {
            fetched = provider.models(None);
        }

        let mut core = self.lock_core();
        // Where the list says no default, the model the agent last chose by itself is it.
        let ran = core
            .store()?
            .default_model(agent, account_id.as_deref())
            .map_err(map_store_err)?;
        if let Some(ran) = ran
            && !fetched.iter().any(|model| model.is_default)
        {
            provider.mark_default(&mut fetched, &ran);
        }
        // A list from a provider replaced meanwhile is answered but never kept.
        if !core
            .providers
            .get(&agent)
            .is_some_and(|current| super::same_provider(current, &provider))
        {
            return Ok(fetched);
        }
        if !read {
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

        core.given_from_now(caller);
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
    /// the threads the rule lets it see, left out inside the query before the order, the limit
    /// and the snippets; nobody a thread being removed), newest first, at most `limit` of each.
    /// Archived threads are searched too.
    pub(crate) fn search_for(
        &self,
        caller: &Caller,
        query: &str,
        limit: usize,
    ) -> Result<SearchHits, EngineError> {
        if !self.device_allowed(caller) {
            return Err(EngineError::Forbidden(super::DEVICE_GONE_TEXT.to_owned()));
        }
        // The query runs on the store's read-only connection, outside the engine's lock.
        let (searcher, hidden, only) = {
            let core = self.lock_core();
            let hidden: Vec<String> = core.removing.iter().cloned().collect();
            let only = match caller {
                Caller::Desktop => None,
                Caller::Device { .. } => Some(core.phone_thread_ids()),
            };
            (core.store()?.searcher(), hidden, only)
        };
        let mut hits = searcher
            .search(query, limit, only.as_deref(), &hidden)
            .map_err(map_store_err)?;
        // A device asks again before the answer goes out: what it may no longer see is left out.
        let ids: HashSet<&str> = hits
            .threads
            .iter()
            .map(String::as_str)
            .chain(hits.messages.iter().map(|hit| hit.thread_id.as_str()))
            .collect();
        let seen: HashSet<String> = self
            .fence_answer(caller, ids)?
            .into_iter()
            .map(str::to_owned)
            .collect();
        hits.threads.retain(|id| seen.contains(id));
        hits.messages.retain(|hit| seen.contains(&hit.thread_id));
        Ok(hits)
    }

    /// Fences an answer built outside the engine's lock (`search`, `attachment.get`,
    /// `changes.get`, `changes.summary`): after the work and before the answer goes out, a device
    /// asks again whether it keeps its right to act and which of `thread_ids` it may still see.
    /// One that lost its right is refused ([`super::DEVICE_GONE_TEXT`]); a thread it may no longer
    /// see is left out of the answer, which then says what it says of a thread that does not
    /// exist. The desktop keeps every one.
    pub(crate) fn fence_answer<'a>(
        &self,
        caller: &Caller,
        thread_ids: impl IntoIterator<Item = &'a str>,
    ) -> Result<HashSet<&'a str>, EngineError> {
        if matches!(caller, Caller::Desktop) {
            return Ok(thread_ids.into_iter().collect());
        }
        let core = self.lock_core();
        if !core.device_allowed(caller) {
            return Err(EngineError::Forbidden(super::DEVICE_GONE_TEXT.to_owned()));
        }
        // As `load_visible_thread` sees each one, the device's right asked once for them all.
        let mut seen = HashSet::new();
        for id in thread_ids {
            if core.removing.contains(id) {
                continue;
            }
            let Some(thread) = core.store()?.thread(id).map_err(map_store_err)? else {
                continue;
            };
            if core.device_may_see(&thread)? {
                seen.insert(id);
            }
        }
        Ok(seen)
    }

    /// [`Engine::fence_answer`] for an answer about thread `thread_id` only: `NotFound` when
    /// `caller` may no longer see it.
    pub(crate) fn fence_thread_answer(
        &self,
        caller: &Caller,
        thread_id: &str,
    ) -> Result<(), EngineError> {
        if self.fence_answer(caller, [thread_id])?.is_empty() {
            return Err(EngineError::NotFound);
        }
        Ok(())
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
        // Whether phones may see a thread is the owner's to say, on this computer.
        if patch.not_for_phones.is_some() && !matches!(caller, Caller::Desktop) {
            return Err(EngineError::Forbidden(
                "Only the desktop app may change phone access for sessions.".to_owned(),
            ));
        }

        if let Some(not_for_phones) = patch.not_for_phones {
            thread.not_for_phones = not_for_phones;
        }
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
        let saved = core.save_changed(&thread)?;
        // Its sub-sessions are archived and kept from phones with it.
        if patch.archived.is_some() || patch.not_for_phones.is_some() {
            for mut sub in core
                .store()?
                .sub_threads(thread_id)
                .map_err(map_store_err)?
            {
                sub.archived = patch.archived.unwrap_or(sub.archived);
                sub.not_for_phones = patch.not_for_phones.unwrap_or(sub.not_for_phones);
                core.save_changed(&sub)?;
            }
        }
        Ok(saved)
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
        let subs = {
            let mut core = self.lock_core();
            load_visible_thread(&core, caller, thread_id)?;
            let subs = core
                .store()?
                .sub_threads(thread_id)
                .map_err(map_store_err)?;
            // From here on it gives no more work, and what it gave stops with it, all at once.
            core.removing.insert(thread_id.to_owned());
            if let Some(token) = self.stop_running_locked(&mut core, thread_id) {
                self.stop_given_locked(&mut core, thread_id, token, None);
            }
            subs
        };
        let removed = subs
            .iter()
            .try_for_each(|sub| match self.remove_checked(&sub.id) {
                // The owner removed that one meanwhile.
                Err(EngineError::NotFound) => Ok(()),
                removed => removed,
            })
            .and_then(|()| self.remove_checked(thread_id));
        if removed.is_err() {
            self.lock_core().removing.remove(thread_id);
        }
        removed
    }

    /// Removes thread `thread_id`, whatever may see it, once its running turn has ended.
    fn remove_checked(&self, thread_id: &str) -> Result<(), EngineError> {
        let mut launches = Vec::new();
        let forget;
        let leftovers;
        {
            let mut core = self.lock_core();
            core.removing.insert(thread_id.to_owned());
            core.unwait(thread_id);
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

            core.settle_works_of(thread_id);
            core.removing.remove(thread_id);
            forget = forget_of(&core, thread_id);
            let remove_res = core
                .store()?
                .remove_thread(thread_id)
                .map_err(map_store_err);
            // Once its rows are gone the removal stands, also when its folder of images could
            // not be deleted: devices forget it and learn that it is gone all the same.
            leftovers = match remove_res {
                Ok(leftovers) => leftovers,
                Err(err) => {
                    drop(core);
                    for launch in launches {
                        spawn_turn(launch);
                    }
                    return Err(err);
                }
            };
            core.fallback_titles.remove(thread_id);
            core.held_said.remove(thread_id);
            core.continuations.remove(thread_id);
            core.desk.folders.remove(thread_id);
            let devices_saw_it = core.forget_on_phone(thread_id);
            core.emit_op(
                Op::ThreadRemove {
                    id: thread_id.to_owned(),
                },
                removal_audience(devices_saw_it),
            );
        }

        for launch in launches {
            spawn_turn(launch);
        }
        super::attachments::report_leftovers(&leftovers);
        // Its turn has ended: the provider ends whatever it still runs for the thread.
        forget_threads(forget);
        Ok(())
    }
}

impl Core {
    /// Saves what the owner changed of `thread` (its place in the lists stays) and tells it.
    fn save_changed(&mut self, thread: &Thread) -> Result<Thread, EngineError> {
        // Leave `thread.updated_at` untouched (Rule 12).
        let saved = self.store()?.save_thread(thread).map_err(map_store_err)?;
        if let Some(active) = self.running.get_mut(&saved.id) {
            active.thread = saved.clone();
        }
        // A thread that left the devices' view is removed for them after the desktop learns of
        // the change; one that entered it arrives with the change itself.
        let (was, now) = self.place_on_phone(&saved);
        self.emit_thread_upsert(saved.clone());
        if was && !now {
            self.emit_op(
                Op::ThreadRemove {
                    id: saved.id.clone(),
                },
                Audience::devices_only(),
            );
        }
        Ok(saved)
    }

    /// Every check `thread.create` makes before anything is stored, for `caller`: the project is
    /// there (and, for a device, open to it), the agent is, its access mode is offered (when
    /// `validate_access`), and its account is one it has. `new` comes out as it is kept: the
    /// access a thread may keep, the account's name. Answers the project.
    pub(super) fn check_new_thread(
        &self,
        caller: &Caller,
        new: &mut NewThread,
        validate_access: bool,
    ) -> Result<Project, EngineError> {
        if self.removing_projects.contains(&new.project_id) {
            return Err(EngineError::NotFound);
        }
        let project = self
            .store()?
            .project(&new.project_id)
            .map_err(map_store_err)?
            .ok_or(EngineError::NotFound)?;

        if let Caller::Device { id: device_id } = caller {
            if !self.device_allowed(caller) {
                return Err(EngineError::Forbidden(super::DEVICE_GONE_TEXT.to_owned()));
            }
            // A project or an account closed to phones is to a device as one that is not there.
            if !project.phone {
                return Err(EngineError::NotFound);
            }
            if let Some(account_id) = new.account_id.as_deref()
                && !self.policy.account_on_phone(account_id)
            {
                return Err(EngineError::NotFound);
            }
            if new.access == AccessMode::Full && !self.policy.full_on_phone(device_id) {
                return Err(EngineError::Forbidden(
                    "Full access is not allowed from this device.".to_owned(),
                ));
            }
        }

        let provider = self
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
            let Some(info) = self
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
        Ok(project)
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

/// The thread `caller` may see at this moment: not one being removed, and for a device one the
/// rule lets it see ([`super::phone`]). A thread a device may not see is not found, exactly as
/// one that does not exist; a device that lost its right to act is refused.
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
    if matches!(caller, Caller::Device { .. }) && !core.device_may_see(&thread)? {
        return Err(EngineError::NotFound);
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
