use crate::model::{ApprovalChoice, Caller, Item, ItemKind, ItemStatus, Op, Thread, ThreadState};
use crate::provider::ApprovalAnswer;

use super::threads::load_visible_thread;
use super::turns::active_thread_state;
use super::{Core, Engine, EngineError, map_store_err};

const NO_LONGER_OPEN_TEXT: &str = "This question is no longer open.";

impl Engine {
    pub fn answer_approval(
        &self,
        thread_id: &str,
        item_id: &str,
        choice: ApprovalChoice,
    ) -> Result<(), EngineError> {
        self.answer_approval_for(&Caller::Desktop, thread_id, item_id, choice)
    }

    pub(crate) fn answer_approval_for(
        &self,
        caller: &Caller,
        thread_id: &str,
        item_id: &str,
        choice: ApprovalChoice,
    ) -> Result<(), EngineError> {
        let _activity = self.activity_scope();
        let mut core = self.lock_core();
        let thread = load_visible_thread(&core, caller, thread_id)?;

        let option_id = {
            let active = core.running.get(thread_id).ok_or(EngineError::NotWaiting)?;
            if !active.pending_approvals.contains_key(item_id) {
                return Err(EngineError::NotWaiting);
            }
            let live = active.items.get(item_id).ok_or(EngineError::NotWaiting)?;
            match &live.item.kind {
                ItemKind::Approval { options, .. } => options
                    .iter()
                    .find(|o| o.choice == choice)
                    .map(|o| o.id.clone())
                    .ok_or_else(|| {
                        EngineError::Invalid(
                            "Approval choice is not one of the offered options.".to_owned(),
                        )
                    })?,
                _ => return Err(EngineError::NotWaiting),
            }
        };

        let reply = core
            .running
            .get_mut(thread_id)
            .and_then(|active| active.pending_approvals.remove(item_id))
            .ok_or(EngineError::NotWaiting)?;
        // The answer is saved only once the CLI's side has taken it: a card nobody waits for
        // any more is never shown as answered.
        let delivered = reply.send(ApprovalAnswer { option_id, choice });
        let (updated_item, next_state) = {
            let active = core
                .running
                .get_mut(thread_id)
                .ok_or(EngineError::NotWaiting)?;
            let live = active
                .items
                .get_mut(item_id)
                .ok_or(EngineError::NotWaiting)?;
            if delivered {
                if let ItemKind::Approval { decision, .. } = &mut live.item.kind {
                    *decision = Some(choice);
                }
                live.item.status = ItemStatus::Completed;
            } else {
                live.item.status = ItemStatus::Cancelled;
            }
            live.dirty_since = None;
            let item = live.item.clone();
            (item, active_thread_state(active))
        };

        save_answered(
            &mut core,
            thread,
            thread_id,
            item_id,
            updated_item,
            next_state,
        )?;
        if delivered {
            Ok(())
        } else {
            Err(EngineError::Invalid(NO_LONGER_OPEN_TEXT.to_owned()))
        }
    }

    pub fn answer_question(
        &self,
        thread_id: &str,
        item_id: &str,
        answer: &str,
    ) -> Result<(), EngineError> {
        self.answer_question_for(&Caller::Desktop, thread_id, item_id, answer)
    }

    pub(crate) fn answer_question_for(
        &self,
        caller: &Caller,
        thread_id: &str,
        item_id: &str,
        answer: &str,
    ) -> Result<(), EngineError> {
        let _activity = self.activity_scope();
        let mut core = self.lock_core();
        let thread = load_visible_thread(&core, caller, thread_id)?;

        let reply = {
            let active = core
                .running
                .get_mut(thread_id)
                .ok_or(EngineError::NotWaiting)?;
            if !active.items.contains_key(item_id) {
                return Err(EngineError::NotWaiting);
            }
            active
                .pending_questions
                .remove(item_id)
                .ok_or(EngineError::NotWaiting)?
        };
        let delivered = reply.send(answer.to_owned());
        let (updated_item, next_state) = {
            let active = core
                .running
                .get_mut(thread_id)
                .ok_or(EngineError::NotWaiting)?;
            let live = active
                .items
                .get_mut(item_id)
                .ok_or(EngineError::NotWaiting)?;
            if delivered {
                if let ItemKind::Question {
                    answer: ans_slot, ..
                } = &mut live.item.kind
                {
                    *ans_slot = Some(answer.to_owned());
                }
                live.item.status = ItemStatus::Completed;
            } else {
                live.item.status = ItemStatus::Cancelled;
            }
            live.dirty_since = None;
            let item = live.item.clone();
            (item, active_thread_state(active))
        };

        save_answered(
            &mut core,
            thread,
            thread_id,
            item_id,
            updated_item,
            next_state,
        )?;
        if delivered {
            Ok(())
        } else {
            Err(EngineError::Invalid(NO_LONGER_OPEN_TEXT.to_owned()))
        }
    }
}

/// Saves an approval or question item after its answer was sent (or found nobody waiting) and
/// works out the thread's state again.
fn save_answered(
    core: &mut Core,
    mut thread: Thread,
    thread_id: &str,
    item_id: &str,
    updated_item: Item,
    next_state: ThreadState,
) -> Result<(), EngineError> {
    let saved_item = core
        .store()?
        .save_item(&updated_item)
        .map_err(map_store_err)?;
    if let Some(live) = core
        .running
        .get_mut(thread_id)
        .and_then(|a| a.items.get_mut(item_id))
    {
        live.item = saved_item.clone();
    }
    core.emit_for_project(&thread.project_id, Op::ItemUpsert { item: saved_item });

    thread.state = next_state;
    thread.updated_at = core.store()?.now();
    let saved_thread = core.store()?.save_thread(&thread).map_err(map_store_err)?;
    if let Some(active) = core.running.get_mut(thread_id) {
        active.thread = saved_thread.clone();
    }
    core.emit_thread_upsert(saved_thread);
    Ok(())
}
