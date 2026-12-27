use std::time::Instant;

use crate::delegate::is_model;
use crate::model::{
    AppendField, ApprovalChoice, ApprovalOption, Failure, FailureClass, FileDiff, Item, ItemKind,
    ItemStatus, MAX_DIFFS, MAX_OUTPUT, MAX_TEXT, NoticeLevel, Op, ThreadState, TurnUsage, capped,
};
use crate::provider::{ApprovalAnswer, ProviderEvent, Reply};

use super::coalesce::CoalesceState;
use super::delegation::is_own_call;
use super::subscriptions::{Audience, json_weight};
use super::turns::{ActiveTurn, TurnLaunch, active_thread_state, spawn_turn};
use super::{APPROVAL_EMPTY_TEXT, APPROVAL_NOT_SHOWN_TEXT, Core, Engine, LIVE_ITEMS_TEXT};
use crate::approval::Unshowable;

/// Which kind of waiting item a provider withdrew.
#[derive(Clone, Copy)]
enum Withdrawn {
    Approval,
    Question,
    /// An approval whose answer the CLI did not get, answered or not.
    NotDelivered,
}

pub(super) struct LiveItem {
    pub(super) item: Item,
    pub(super) dirty_since: Option<Instant>,
    pub(super) coalesce: CoalesceState,
    /// About how many bytes the item holds ([`json_weight`] of its kind), counted in the turn's
    /// [`ActiveTurn::live_bytes`].
    pub(super) weight: usize,
}

impl LiveItem {
    pub(super) fn new(item: Item) -> Self {
        Self {
            weight: json_weight(&item.kind),
            item,
            dirty_since: None,
            coalesce: CoalesceState::default(),
        }
    }
}

impl ActiveTurn {
    /// Keeps `live` as the turn's item `id`, counting its bytes.
    pub(super) fn keep_item(&mut self, id: String, live: LiveItem) {
        self.live_bytes += live.weight;
        if let Some(before) = self.items.insert(id, live) {
            self.live_bytes = self.live_bytes.saturating_sub(before.weight);
        }
    }

    /// The item's bytes changed to `weight`.
    fn reweigh(&mut self, id: &str, weight: usize) {
        if let Some(live) = self.items.get_mut(id) {
            self.live_bytes = self.live_bytes.saturating_sub(live.weight) + weight;
            live.weight = weight;
        }
    }

    /// Lets go of the oldest items that are done (no longer in progress, nothing of them unsaved
    /// or waiting for the owner: each is in the store as it is) until the items kept are within
    /// `budget` bytes. What the turn's summary needs of a tool call let go of is kept. Whether
    /// they are within it then.
    fn shed_done_items(&mut self, budget: usize) -> bool {
        if self.live_bytes <= budget {
            return true;
        }
        for id in &self.item_order {
            if self.live_bytes <= budget {
                break;
            }
            let done = self.items.get(id).is_some_and(|live| {
                live.item.status != ItemStatus::InProgress
                    && live.dirty_since.is_none()
                    && live.coalesce.pending_chunk.is_empty()
                    && !self.pending_approvals.contains_key(id)
                    && !self.pending_questions.contains_key(id)
            });
            if !done {
                continue;
            }
            let Some(live) = self.items.remove(id) else {
                continue;
            };
            self.live_bytes = self.live_bytes.saturating_sub(live.weight);
            if let ItemKind::ToolCall { diffs, .. } = &live.item.kind {
                self.shed_tools
                    .insert(id.clone(), diffs.iter().map(|d| d.path.clone()).collect());
            }
        }
        self.live_bytes <= budget
    }
}

impl Engine {
    pub(super) fn handle_event(&self, thread_id: &str, token: u64, event: ProviderEvent) {
        // An approval or a question opened or withdrawn changes what waits for the owner.
        let _activity = self.activity_scope();
        let mut wake = false;
        let mut launches = Vec::new();
        {
            let mut core = self.lock_core();
            if core.shutting_down
                || !core
                    .running
                    .get(thread_id)
                    .is_some_and(|active| active.token == token)
            {
                return;
            }
            if core.store.is_none() {
                return;
            }

            match event {
                ProviderEvent::NativeId(native_id) => {
                    self.handle_native_id(&mut core, thread_id, token, native_id, &mut launches);
                }
                ProviderEvent::Title(title) => {
                    self.handle_title(&mut core, thread_id, token, title, &mut launches);
                }
                ProviderEvent::Started { key, kind } => {
                    self.handle_started(&mut core, thread_id, token, key, kind, &mut launches);
                }
                ProviderEvent::Updated { key, kind, status } => {
                    self.handle_updated(
                        &mut core,
                        thread_id,
                        token,
                        key,
                        kind,
                        status,
                        &mut launches,
                    );
                }
                ProviderEvent::Append { key, field, chunk } => {
                    self.handle_append(
                        &mut core,
                        thread_id,
                        token,
                        key,
                        field,
                        chunk,
                        &mut wake,
                        &mut launches,
                    );
                }
                ProviderEvent::Approval {
                    key,
                    tool,
                    detail,
                    diffs,
                    options,
                    reply,
                } => {
                    self.handle_approval(
                        &mut core,
                        thread_id,
                        token,
                        key,
                        tool,
                        (detail, diffs),
                        options,
                        reply,
                        &mut launches,
                    );
                }
                ProviderEvent::NativeRecord(record) => {
                    self.handle_native_record(&mut core, thread_id, token, record, &mut launches);
                }
                ProviderEvent::ApprovalWithdrawn { key } => {
                    self.handle_withdrawn(
                        &mut core,
                        thread_id,
                        token,
                        key,
                        Withdrawn::Approval,
                        &mut launches,
                    );
                }
                ProviderEvent::ApprovalNotDelivered { key } => {
                    self.handle_withdrawn(
                        &mut core,
                        thread_id,
                        token,
                        key,
                        Withdrawn::NotDelivered,
                        &mut launches,
                    );
                }
                ProviderEvent::QuestionWithdrawn { key } => {
                    self.handle_withdrawn(
                        &mut core,
                        thread_id,
                        token,
                        key,
                        Withdrawn::Question,
                        &mut launches,
                    );
                }
                ProviderEvent::Question {
                    key,
                    prompt,
                    choices,
                    reply,
                } => {
                    self.handle_question(
                        &mut core,
                        thread_id,
                        token,
                        key,
                        prompt,
                        choices,
                        reply,
                        &mut launches,
                    );
                }
                ProviderEvent::Usage(usage) => {
                    Self::handle_usage(&mut core, thread_id, usage);
                }
                ProviderEvent::DefaultModel(model) => {
                    Self::handle_default_model(&mut core, thread_id, &model);
                }
            }
        }
        for launch in launches {
            spawn_turn(launch);
        }
        if wake {
            self.wake_timer();
        }
    }

    fn handle_native_id(
        &self,
        core: &mut Core,
        thread_id: &str,
        token: u64,
        native_id: String,
        launches: &mut Vec<TurnLaunch>,
    ) {
        let mut thread = match core.store.as_ref().unwrap().thread(thread_id) {
            Ok(Some(t)) => t,
            Ok(None) => return,
            Err(_) => {
                launches.extend(self.fail_turn_for_store_error_locked(core, thread_id, token));
                return;
            }
        };
        if thread.native_id.as_deref() != Some(native_id.as_str()) {
            thread.native_id = Some(native_id);
            match core.store.as_ref().unwrap().save_thread(&thread) {
                Ok(saved) => {
                    if let Some(active) = core.running.get_mut(thread_id) {
                        active.thread = saved.clone();
                    }
                    core.emit_thread_upsert(saved);
                }
                Err(_) => {
                    launches.extend(self.fail_turn_for_store_error_locked(core, thread_id, token));
                }
            }
        }
    }

    /// The model the agent chose by itself for a new session is kept (it outlives a restart), and
    /// a change drops the agent's model list, here and on every page, so the next one marks it. A
    /// store that cannot keep it does not end the turn: only the mark is missing.
    fn handle_default_model(core: &mut Core, thread_id: &str, model: &str) {
        let Some(active) = core.running.get(thread_id).filter(|_| is_model(model)) else {
            return;
        };
        let (agent, account_id) = (active.thread.agent, active.thread.account_id.clone());
        let store = core.store.as_ref().unwrap();
        if !matches!(
            store.keep_default_model(agent, account_id.as_deref(), model),
            Ok(true)
        ) {
            return;
        }
        core.models_cache.remove(&(agent, account_id));
        core.emit_op(Op::AgentsChanged, Audience::all());
    }

    fn handle_native_record(
        &self,
        core: &mut Core,
        thread_id: &str,
        token: u64,
        record: String,
        launches: &mut Vec<TurnLaunch>,
    ) {
        if core
            .store
            .as_ref()
            .unwrap()
            .set_native_record(thread_id, &record)
            .is_err()
        {
            launches.extend(self.fail_turn_for_store_error_locked(core, thread_id, token));
        }
    }

    fn handle_title(
        &self,
        core: &mut Core,
        thread_id: &str,
        token: u64,
        title: String,
        launches: &mut Vec<TurnLaunch>,
    ) {
        if title.is_empty() {
            return;
        }
        let mut thread = match core.store.as_ref().unwrap().thread(thread_id) {
            Ok(Some(t)) => t,
            Ok(None) => return,
            Err(_) => {
                launches.extend(self.fail_turn_for_store_error_locked(core, thread_id, token));
                return;
            }
        };
        let can_replace = thread.title.is_empty() || core.fallback_titles.contains(thread_id);
        if can_replace {
            core.fallback_titles.remove(thread_id);
            if thread.title != title {
                thread.title = title;
                match core.store.as_ref().unwrap().save_thread(&thread) {
                    Ok(saved) => {
                        if let Some(active) = core.running.get_mut(thread_id) {
                            active.thread = saved.clone();
                        }
                        core.emit_thread_upsert(saved);
                    }
                    Err(_) => {
                        launches
                            .extend(self.fail_turn_for_store_error_locked(core, thread_id, token));
                    }
                }
            }
        }
    }

    fn handle_started(
        &self,
        core: &mut Core,
        thread_id: &str,
        token: u64,
        key: String,
        kind: ItemKind,
        launches: &mut Vec<TurnLaunch>,
    ) {
        if is_own_call(&kind) {
            return;
        }
        let turn = core.running[thread_id].turn;
        let kind = cap_item_kind(kind);
        let item = match core.store.as_ref().unwrap().append_item(
            thread_id,
            turn,
            kind,
            ItemStatus::InProgress,
        ) {
            Ok(item) => item,
            Err(_) => {
                launches.extend(self.fail_turn_for_store_error_locked(core, thread_id, token));
                return;
            }
        };
        let active = core.running.get_mut(thread_id).unwrap();
        active.keys.insert(key, item.id.clone());
        active.item_order.push(item.id.clone());
        active.keep_item(item.id.clone(), LiveItem::new(item.clone()));
        core.emit_for_thread(Op::ItemUpsert { item });
        self.keep_live_budget(core, thread_id, token, launches);
    }

    /// Keeps the items of the turn within its byte budget ([`ActiveTurn::shed_done_items`]); when
    /// the items still in progress alone are past it, the turn fails with the reason.
    pub(super) fn keep_live_budget(
        &self,
        core: &mut Core,
        thread_id: &str,
        token: u64,
        launches: &mut Vec<TurnLaunch>,
    ) {
        let budget = core.live_items_budget;
        let within = core
            .running
            .get_mut(thread_id)
            .filter(|active| active.token == token)
            .is_none_or(|active| active.shed_done_items(budget));
        if !within {
            launches.extend(self.fail_turn_locked(
                core,
                thread_id,
                token,
                Failure {
                    class: FailureClass::Provider,
                    text: LIVE_ITEMS_TEXT.to_owned(),
                    resets_at: None,
                },
            ));
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_updated(
        &self,
        core: &mut Core,
        thread_id: &str,
        token: u64,
        key: String,
        kind: ItemKind,
        status: ItemStatus,
        launches: &mut Vec<TurnLaunch>,
    ) {
        let kind = cap_item_kind(kind);
        let Some(item_id) = core
            .running
            .get(thread_id)
            .and_then(|active| active.keys.get(&key))
            .cloned()
        else {
            return;
        };
        if !bring_back(core, thread_id, &item_id) {
            return;
        }
        let updated_item = {
            let active = core.running.get_mut(thread_id).unwrap();
            let weight = json_weight(&kind);
            let Some(live) = active.items.get_mut(&item_id) else {
                return;
            };
            live.item.kind = kind;
            live.item.status = status;
            live.dirty_since = None;
            let item = live.item.clone();
            active.reweigh(&item_id, weight);
            item
        };
        match core.store.as_ref().unwrap().save_item(&updated_item) {
            Ok(saved) => {
                if let Some(live) = core
                    .running
                    .get_mut(thread_id)
                    .and_then(|a| a.items.get_mut(&saved.id))
                {
                    live.item = saved.clone();
                }
                core.emit_for_thread(Op::ItemUpsert { item: saved });
                self.keep_live_budget(core, thread_id, token, launches);
            }
            Err(_) => {
                launches.extend(self.fail_turn_for_store_error_locked(core, thread_id, token));
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_append(
        &self,
        core: &mut Core,
        thread_id: &str,
        token: u64,
        key: String,
        field: AppendField,
        chunk: String,
        wake: &mut bool,
        launches: &mut Vec<TurnLaunch>,
    ) {
        let flush_every = core.flush_every;
        let coalesce = core.coalesce;
        let now = Instant::now();

        let Some(item_id) = core
            .running
            .get(thread_id)
            .and_then(|a| a.keys.get(&key))
            .cloned()
        else {
            return;
        };

        // Keep order across items within the same thread.
        core.flush_coalesced_other_items(thread_id, &item_id);
        if !bring_back(core, thread_id, &item_id) {
            return;
        }

        let (emitted, flush_item) = {
            let active = core.running.get_mut(thread_id).unwrap();
            let Some(live) = active.items.get_mut(&item_id) else {
                return;
            };
            let (emitted, changed) = match (field, &mut live.item.kind) {
                (
                    AppendField::Text,
                    ItemKind::AssistantMessage { text, truncated }
                    | ItemKind::Reasoning { text, truncated },
                ) => append_capped(text, truncated, &chunk, MAX_TEXT),
                (
                    AppendField::Output,
                    ItemKind::ToolCall {
                        output, truncated, ..
                    },
                ) => {
                    let buf = output.get_or_insert_with(String::new);
                    append_capped(buf, truncated, &chunk, MAX_OUTPUT)
                }
                _ => return,
            };
            let grew = if changed {
                emitted.as_ref().map_or(0, String::len)
            } else {
                0
            };
            live.weight += grew;
            let mut flush_item = None;
            if changed {
                match live.dirty_since {
                    None => {
                        live.dirty_since = Some(now);
                        *wake = true;
                    }
                    Some(since) if now.saturating_duration_since(since) >= flush_every => {
                        live.dirty_since = None;
                        flush_item = Some(live.item.clone());
                    }
                    Some(_) => {}
                }
            }
            active.live_bytes += grew;
            (emitted, flush_item)
        };

        if let Some(item_to_save) = flush_item {
            match core.store.as_ref().unwrap().save_item(&item_to_save) {
                Ok(saved) => {
                    if let Some(live) = core
                        .running
                        .get_mut(thread_id)
                        .and_then(|a| a.items.get_mut(&saved.id))
                    {
                        live.item = saved;
                    }
                }
                Err(_) => {
                    launches.extend(self.fail_turn_for_store_error_locked(core, thread_id, token));
                    return;
                }
            }
        }

        if let Some(chunk) = emitted {
            let mut to_emit: Vec<(AppendField, String)> = Vec::new();
            if let Some(live) = core
                .running
                .get_mut(thread_id)
                .and_then(|a| a.items.get_mut(&item_id))
            {
                if !live.coalesce.pending_chunk.is_empty()
                    && live.coalesce.pending_field != Some(field)
                    && let Some(prev_field) = live.coalesce.pending_field.take()
                {
                    let prev_chunk = std::mem::take(&mut live.coalesce.pending_chunk);
                    live.coalesce.flush_at = None;
                    live.coalesce.last_emit = Some(now);
                    to_emit.push((prev_field, prev_chunk));
                }

                if !live.coalesce.pending_chunk.is_empty() {
                    live.coalesce.pending_chunk.push_str(&chunk);
                    if live.coalesce.flush_at.is_some_and(|due| now >= due)
                        && let Some(f) = live.coalesce.pending_field.take()
                    {
                        let c = std::mem::take(&mut live.coalesce.pending_chunk);
                        live.coalesce.flush_at = None;
                        live.coalesce.last_emit = Some(now);
                        to_emit.push((f, c));
                    }
                } else {
                    let quiet = live
                        .coalesce
                        .last_emit
                        .is_none_or(|last| now.saturating_duration_since(last) >= coalesce);
                    if quiet {
                        live.coalesce.last_emit = Some(now);
                        to_emit.push((field, chunk));
                    } else {
                        let last = live.coalesce.last_emit.unwrap();
                        live.coalesce.pending_field = Some(field);
                        live.coalesce.pending_chunk.push_str(&chunk);
                        live.coalesce.flush_at = Some(last + coalesce);
                        *wake = true;
                    }
                }
            }
            let audience = super::subscriptions::Audience::thread(thread_id);
            for (f, c) in to_emit {
                core.emit_raw(
                    Op::ItemAppend {
                        thread_id: thread_id.to_owned(),
                        item_id: item_id.clone(),
                        field: f,
                        chunk: c,
                    },
                    audience.clone(),
                );
            }
            self.keep_live_budget(core, thread_id, token, launches);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_approval(
        &self,
        core: &mut Core,
        thread_id: &str,
        token: u64,
        key: String,
        tool: String,
        (detail, diffs): (String, Vec<FileDiff>),
        options: Vec<ApprovalOption>,
        reply: Reply<ApprovalAnswer>,
        launches: &mut Vec<TurnLaunch>,
    ) {
        let turn = core.running[thread_id].turn;
        // Shown equals allowed: the text and the diffs reach the owner whole, with hidden
        // characters written out, or the action is refused without asking. No cap of the
        // timeline's steps (`cap_item_kind`) ever touches an approval.
        let tool = crate::approval::visible(&tool);
        let detail = crate::approval::visible(&detail);
        let diffs = crate::approval::visible_diffs(diffs);
        if let Some(why) = crate::approval::unshowable(&detail, &diffs) {
            let text = match why {
                Unshowable::Nothing => APPROVAL_EMPTY_TEXT,
                Unshowable::TooLarge => APPROVAL_NOT_SHOWN_TEXT,
            };
            if let Some(deny) = options
                .iter()
                .find(|opt| opt.choice == ApprovalChoice::Deny)
            {
                reply.send(ApprovalAnswer {
                    option_id: deny.id.clone(),
                    choice: ApprovalChoice::Deny,
                });
            } else {
                drop(reply);
            }
            match core.store.as_ref().unwrap().append_item(
                thread_id,
                turn,
                ItemKind::Notice {
                    level: NoticeLevel::Warning,
                    code: "approval-not-shown".to_owned(),
                    text: text.to_owned(),
                },
                ItemStatus::Completed,
            ) {
                Ok(notice) => {
                    core.emit_for_thread(Op::ItemUpsert { item: notice });
                }
                Err(_) => {
                    launches.extend(self.fail_turn_for_store_error_locked(core, thread_id, token));
                }
            }
        } else {
            let item = match core.store.as_ref().unwrap().append_item(
                thread_id,
                turn,
                ItemKind::Approval {
                    tool,
                    detail,
                    diffs,
                    options,
                    decision: None,
                },
                ItemStatus::InProgress,
            ) {
                Ok(item) => item,
                Err(_) => {
                    drop(reply);
                    launches.extend(self.fail_turn_for_store_error_locked(core, thread_id, token));
                    return;
                }
            };
            let stopped = {
                let active = core.running.get_mut(thread_id).unwrap();
                active.keys.insert(key, item.id.clone());
                active.item_order.push(item.id.clone());
                active.keep_item(item.id.clone(), LiveItem::new(item.clone()));
                if active.stop.is_set() {
                    true
                } else {
                    active.pending_approvals.insert(item.id.clone(), reply);
                    false
                }
            };
            core.emit_for_thread(Op::ItemUpsert { item });
            if !stopped {
                match core.store.as_ref().unwrap().thread(thread_id) {
                    Ok(Some(mut thread)) => {
                        thread.state = ThreadState::WaitingApproval;
                        thread.updated_at = core.store.as_ref().unwrap().now();
                        // Waiting for the owner marks the thread unread unless it is in view.
                        if !core.keeps_read(thread_id) {
                            thread.unread = true;
                        }
                        match core.store.as_ref().unwrap().save_thread(&thread) {
                            Ok(saved) => {
                                if let Some(active) = core.running.get_mut(thread_id) {
                                    active.thread = saved.clone();
                                }
                                core.emit_thread_upsert(saved);
                            }
                            Err(_) => {
                                launches.extend(
                                    self.fail_turn_for_store_error_locked(core, thread_id, token),
                                );
                            }
                        }
                    }
                    Ok(None) => {}
                    Err(_) => {
                        launches
                            .extend(self.fail_turn_for_store_error_locked(core, thread_id, token));
                    }
                }
            }
        }
    }

    fn handle_withdrawn(
        &self,
        core: &mut Core,
        thread_id: &str,
        token: u64,
        key: String,
        what: Withdrawn,
        launches: &mut Vec<TurnLaunch>,
    ) {
        let withdrawn = {
            let active = core.running.get_mut(thread_id).unwrap();
            active.keys.get(&key).cloned().and_then(|item_id| {
                match what {
                    Withdrawn::Approval => drop(active.pending_approvals.remove(&item_id)?),
                    // Also an approval the owner already answered, whose answer the CLI never
                    // got: its card no longer says what was decided.
                    Withdrawn::NotDelivered => {
                        if active.pending_approvals.remove(&item_id).is_none() {
                            let live = active.items.get_mut(&item_id)?;
                            match &mut live.item.kind {
                                ItemKind::Approval { decision, .. }
                                    if live.item.status == ItemStatus::Completed =>
                                {
                                    *decision = None;
                                }
                                _ => return None,
                            }
                        }
                    }
                    Withdrawn::Question => drop(active.pending_questions.remove(&item_id)?),
                }
                let updated_item = active.items.get_mut(&item_id).map(|live| {
                    live.item.status = ItemStatus::Cancelled;
                    live.dirty_since = None;
                    live.item.clone()
                })?;
                let next_state = active_thread_state(active);
                Some((item_id, updated_item, next_state))
            })
        };
        if let Some((item_id, updated_item, next_state)) = withdrawn {
            match core.store.as_ref().unwrap().save_item(&updated_item) {
                Ok(saved_item) => {
                    if let Some(live) = core
                        .running
                        .get_mut(thread_id)
                        .and_then(|a| a.items.get_mut(&item_id))
                    {
                        live.item = saved_item.clone();
                    }
                    core.emit_for_thread(Op::ItemUpsert { item: saved_item });
                    match core.store.as_ref().unwrap().thread(thread_id) {
                        Ok(Some(mut thread)) => {
                            thread.state = next_state;
                            thread.updated_at = core.store.as_ref().unwrap().now();
                            match core.store.as_ref().unwrap().save_thread(&thread) {
                                Ok(saved) => {
                                    if let Some(active) = core.running.get_mut(thread_id) {
                                        active.thread = saved.clone();
                                    }
                                    core.emit_thread_upsert(saved);
                                }
                                Err(_) => {
                                    launches.extend(
                                        self.fail_turn_for_store_error_locked(
                                            core, thread_id, token,
                                        ),
                                    );
                                }
                            }
                        }
                        Ok(None) => {}
                        Err(_) => {
                            launches.extend(
                                self.fail_turn_for_store_error_locked(core, thread_id, token),
                            );
                        }
                    }
                }
                Err(_) => {
                    launches.extend(self.fail_turn_for_store_error_locked(core, thread_id, token));
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_question(
        &self,
        core: &mut Core,
        thread_id: &str,
        token: u64,
        key: String,
        prompt: String,
        choices: Vec<String>,
        reply: Reply<String>,
        launches: &mut Vec<TurnLaunch>,
    ) {
        let turn = core.running[thread_id].turn;
        let item = match core.store.as_ref().unwrap().append_item(
            thread_id,
            turn,
            ItemKind::Question {
                prompt,
                choices,
                answer: None,
            },
            ItemStatus::InProgress,
        ) {
            Ok(item) => item,
            Err(_) => {
                drop(reply);
                launches.extend(self.fail_turn_for_store_error_locked(core, thread_id, token));
                return;
            }
        };
        let stopped = {
            let active = core.running.get_mut(thread_id).unwrap();
            active.keys.insert(key, item.id.clone());
            active.item_order.push(item.id.clone());
            active.keep_item(item.id.clone(), LiveItem::new(item.clone()));
            if active.stop.is_set() {
                true
            } else {
                active.pending_questions.insert(item.id.clone(), reply);
                false
            }
        };
        core.emit_for_thread(Op::ItemUpsert { item });
        if !stopped {
            match core.store.as_ref().unwrap().thread(thread_id) {
                Ok(Some(mut thread)) => {
                    thread.state = ThreadState::WaitingInput;
                    thread.updated_at = core.store.as_ref().unwrap().now();
                    // Waiting for the owner marks the thread unread unless it is in view.
                    if !core.keeps_read(thread_id) {
                        thread.unread = true;
                    }
                    match core.store.as_ref().unwrap().save_thread(&thread) {
                        Ok(saved) => {
                            if let Some(active) = core.running.get_mut(thread_id) {
                                active.thread = saved.clone();
                            }
                            core.emit_thread_upsert(saved);
                        }
                        Err(_) => {
                            launches.extend(
                                self.fail_turn_for_store_error_locked(core, thread_id, token),
                            );
                        }
                    }
                }
                Ok(None) => {}
                Err(_) => {
                    launches.extend(self.fail_turn_for_store_error_locked(core, thread_id, token));
                }
            }
        }
    }

    fn handle_usage(core: &mut Core, thread_id: &str, usage: TurnUsage) {
        if let Some(active) = core.running.get_mut(thread_id) {
            active.usage = Some(usage);
        }
    }
}

/// Makes sure the running turn of `thread_id` keeps its item `item_id` in memory: one let go of
/// ([`ActiveTurn::shed_done_items`]) is read back from the store, where it is as it was. Whether
/// the turn has it now.
fn bring_back(core: &mut Core, thread_id: &str, item_id: &str) -> bool {
    let Some(active) = core.running.get(thread_id) else {
        return false;
    };
    if active.items.contains_key(item_id) {
        return true;
    }
    let Some(Ok(Some(item))) = core.store.as_ref().map(|store| store.item(item_id)) else {
        return false;
    };
    let Some(active) = core.running.get_mut(thread_id) else {
        return false;
    };
    active.shed_tools.remove(item_id);
    active.keep_item(item_id.to_owned(), LiveItem::new(item));
    true
}

fn append_capped(
    buf: &mut String,
    truncated: &mut bool,
    chunk: &str,
    max: usize,
) -> (Option<String>, bool) {
    if chunk.is_empty() || *truncated {
        return (None, false);
    }
    if buf.len() >= max {
        *truncated = true;
        return (None, true);
    }
    let remaining = max - buf.len();
    if chunk.len() <= remaining {
        buf.push_str(chunk);
        (Some(chunk.to_owned()), true)
    } else {
        let (kept, _) = capped(chunk, remaining);
        *truncated = true;
        if kept.is_empty() {
            (None, true)
        } else {
            buf.push_str(&kept);
            (Some(kept), true)
        }
    }
}

fn cap_item_kind(mut kind: ItemKind) -> ItemKind {
    match &mut kind {
        ItemKind::AssistantMessage { text, truncated }
        | ItemKind::Reasoning { text, truncated } => {
            if text.len() > MAX_TEXT {
                let (cut, was_cut) = capped(text, MAX_TEXT);
                if was_cut {
                    *text = cut;
                    *truncated = true;
                }
            }
        }
        ItemKind::ToolCall {
            input,
            output,
            truncated,
            diffs,
            ..
        } => {
            for text in [input, output].into_iter().flatten() {
                if text.len() > MAX_OUTPUT {
                    let (cut, was_cut) = capped(text, MAX_OUTPUT);
                    if was_cut {
                        *text = cut;
                        *truncated = true;
                    }
                }
            }
            if cap_diffs(diffs) {
                *truncated = true;
            }
        }
        _ => {}
    }
    kind
}

/// Cuts the patches of one item's diffs so that together they fit [`MAX_DIFFS`]: a patch that
/// does not fit is cut after its last whole line that does, and the ones after it are left empty.
/// Every diff stays, with its path and line counts. Whether anything was cut.
fn cap_diffs(diffs: &mut [FileDiff]) -> bool {
    let mut room = MAX_DIFFS;
    let mut cut = false;
    for diff in diffs {
        if diff.patch.len() <= room {
            room -= diff.patch.len();
            continue;
        }
        let (head, _) = capped(&diff.patch, room);
        let whole_lines = head.rfind('\n').map_or(0, |end| end + 1);
        diff.patch.truncate(whole_lines);
        room -= diff.patch.len();
        // What is left of the patch is not the whole change.
        diff.exact = false;
        cut = true;
    }
    cut
}
