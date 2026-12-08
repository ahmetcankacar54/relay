use crate::model::{ApprovalChoice, Caller, ItemKind, ItemStatus, Op};
use crate::provider::ApprovalAnswer;

use super::threads::load_visible_thread;
use super::turns::active_thread_state;
use super::{Engine, EngineError, map_store_err};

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
        let mut core = self.lock_core();
        let mut thread = load_visible_thread(&core, caller, thread_id)?;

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

        let (reply, updated_item, next_state) = {
            let active = core
                .running
                .get_mut(thread_id)
                .ok_or(EngineError::NotWaiting)?;
            let reply = active
                .pending_approvals
                .remove(item_id)
                .ok_or(EngineError::NotWaiting)?;
            let live = active
                .items
                .get_mut(item_id)
                .ok_or(EngineError::NotWaiting)?;
            if let ItemKind::Approval { decision, .. } = &mut live.item.kind {
                *decision = Some(choice);
            }
            live.item.status = ItemStatus::Completed;
            live.dirty_since = None;
            let item = live.item.clone();
            let next_state = active_thread_state(active);
            (reply, item, next_state)
        };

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

        reply.send(ApprovalAnswer { option_id, choice });
        Ok(())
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
        let mut core = self.lock_core();
        let mut thread = load_visible_thread(&core, caller, thread_id)?;

        let (reply, updated_item, next_state) = {
            let active = core
                .running
                .get_mut(thread_id)
                .ok_or(EngineError::NotWaiting)?;
            let reply = active
                .pending_questions
                .remove(item_id)
                .ok_or(EngineError::NotWaiting)?;
            let live = active
                .items
                .get_mut(item_id)
                .ok_or(EngineError::NotWaiting)?;
            if let ItemKind::Question {
                answer: ans_slot, ..
            } = &mut live.item.kind
            {
                *ans_slot = Some(answer.to_owned());
            }
            live.item.status = ItemStatus::Completed;
            live.dirty_since = None;
            let item = live.item.clone();
            let next_state = active_thread_state(active);
            (reply, item, next_state)
        };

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

        reply.send(answer.to_owned());
        Ok(())
    }
}
