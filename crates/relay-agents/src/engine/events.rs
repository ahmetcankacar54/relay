use std::time::Instant;

use crate::model::{
    AppendField, ApprovalChoice, ApprovalOption, FileDiff, Item, ItemKind, ItemStatus, MAX_DIFFS,
    MAX_OUTPUT, MAX_TEXT, NoticeLevel, Op, ThreadState, TurnUsage, capped,
};
use crate::provider::{ApprovalAnswer, ProviderEvent, Reply};

use super::coalesce::CoalesceState;
use super::turns::{TurnLaunch, active_thread_state, spawn_turn};
use super::{APPROVAL_EMPTY_TEXT, APPROVAL_NOT_SHOWN_TEXT, Core, Engine};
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
        let (turn, project_id) = {
            let active = &core.running[thread_id];
            (active.turn, active.project_id.clone())
        };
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
        active.items.insert(
            item.id.clone(),
            LiveItem {
                item: item.clone(),
                dirty_since: None,
                coalesce: CoalesceState::default(),
            },
        );
        core.emit_for_project(&project_id, Op::ItemUpsert { item });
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
        let (updated_item, project_id) = {
            let active = core.running.get_mut(thread_id).unwrap();
            let project_id = active.project_id.clone();
            let Some(item_id) = active.keys.get(&key).cloned() else {
                return;
            };
            let Some(live) = active.items.get_mut(&item_id) else {
                return;
            };
            live.item.kind = kind;
            live.item.status = status;
            live.dirty_since = None;
            (live.item.clone(), project_id)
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
                core.emit_for_project(&project_id, Op::ItemUpsert { item: saved });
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

        let (emitted, flush_item, project_id) = {
            let active = core.running.get_mut(thread_id).unwrap();
            let project_id = active.project_id.clone();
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
            (emitted, flush_item, project_id)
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
            let audience = core.project_audience(&project_id);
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
        let (turn, project_id) = {
            let active = &core.running[thread_id];
            (active.turn, active.project_id.clone())
        };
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
                    core.emit_for_project(&project_id, Op::ItemUpsert { item: notice });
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
                active.items.insert(
                    item.id.clone(),
                    LiveItem {
                        item: item.clone(),
                        dirty_since: None,
                        coalesce: CoalesceState::default(),
                    },
                );
                if active.stop.is_set() {
                    true
                } else {
                    active.pending_approvals.insert(item.id.clone(), reply);
                    false
                }
            };
            core.emit_for_project(&project_id, Op::ItemUpsert { item });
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
            let project_id = active.project_id.clone();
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
                Some((project_id, item_id, updated_item, next_state))
            })
        };
        if let Some((project_id, item_id, updated_item, next_state)) = withdrawn {
            match core.store.as_ref().unwrap().save_item(&updated_item) {
                Ok(saved_item) => {
                    if let Some(live) = core
                        .running
                        .get_mut(thread_id)
                        .and_then(|a| a.items.get_mut(&item_id))
                    {
                        live.item = saved_item.clone();
                    }
                    core.emit_for_project(&project_id, Op::ItemUpsert { item: saved_item });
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
        let (turn, project_id) = {
            let active = &core.running[thread_id];
            (active.turn, active.project_id.clone())
        };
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
            active.items.insert(
                item.id.clone(),
                LiveItem {
                    item: item.clone(),
                    dirty_since: None,
                    coalesce: CoalesceState::default(),
                },
            );
            if active.stop.is_set() {
                true
            } else {
                active.pending_questions.insert(item.id.clone(), reply);
                false
            }
        };
        core.emit_for_project(&project_id, Op::ItemUpsert { item });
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
        cut = true;
    }
    cut
}
