//! Work one thread's agent gives to another agent. Each piece is a turn of a **sub-session**: a
//! thread of its own under the one that gave it ([`Thread::parent_id`]), in the same folder, with
//! the same history, approvals and Stop as any other. The thread that gave it shows it as one item
//! ([`ItemKind::Delegation`]), and its agent gets the sub-session's last message back.
//!
//! The rules, whatever an agent asks for:
//! - Work gets at most the access of the turn that gives it, and never full access: that the owner
//!   confirms for one message of their own at a time.
//! - A turn a phone started gives work only where that phone could start a session itself.
//! - A sub-session gives no work on.
//! - Work goes on with the last sub-session of the same agent, so that its memory is of use,
//!   unless that one is busy or the agent asks for a new one. A busy one takes no more.
//! - Work ends with the turn that gave it when that one is stopped or fails, and when nothing
//!   would start it any more ([`Core::drop_stranded_work`]).

use serde_json::{Value, json};

use crate::calls::{self, Offer};
use crate::model::{
    AccessMode, Agent, Caller, Capabilities, ItemKind, ItemStatus, MAX_TEXT, Message, MessageState,
    Op, Thread, ThreadState, ToolKind, TurnOptions, capped, new_id,
};
use crate::store::NewThread;

use super::messages::{after_enqueue, full_started, left_queue};
use super::turns::{TurnLaunch, fallback_title};
use super::{ALL_AGENTS, Core, Engine, EngineError, map_store_err, plain_model_and_effort};

/// The most characters a task may have, as a message of the owner's.
const MAX_TASK_CHARS: usize = crate::api::MAX_SEND_CHARS;
const TASK_TOO_LONG_TEXT: &str =
    "The task is too long. Put the details in a file and name the file in the task.";
const NOTHING_GIVEN_TEXT: &str = "This session gave that sub-session no work.";
const SUB_BUSY_TEXT: &str = "That sub-session takes no work now: it is still at work, or messages of the owner's wait in it. Wait for it with delegate_result, or give this to a new one (session: \"new\").";
/// How many models of an agent its offer names.
const MODELS_NAMED: usize = 5;

/// Which sub-session does the work.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Which {
    /// The last one of the agent that is free, or a new one.
    Last,
    New,
    Id(String),
}

/// A piece of work an agent gives out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Work {
    pub(super) to: Agent,
    pub(super) task: String,
    pub(super) title: String,
    pub(super) which: Which,
    pub(super) read_only: bool,
    pub(super) model: Option<String>,
    pub(super) effort: Option<String>,
}

impl Work {
    /// Reads the arguments of `delegate`.
    pub(super) fn from_arguments(arguments: &Value) -> Result<Work, String> {
        let text = |key: &str| {
            arguments
                .get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|text| !text.is_empty())
        };
        let to = text("to")
            .and_then(|name| ALL_AGENTS.into_iter().find(|agent| agent.as_str() == name))
            .ok_or("`to` must name an agent.")?;
        let task = text("task").ok_or("`task` is required.")?;
        if task.chars().count() > MAX_TASK_CHARS {
            return Err(TASK_TOO_LONG_TEXT.to_owned());
        }
        Ok(Work {
            to,
            title: fallback_title(text("title").unwrap_or(task)),
            task: task.to_owned(),
            which: match text("session") {
                None => Which::Last,
                Some("new") => Which::New,
                Some(id) => Which::Id(id.to_owned()),
            },
            read_only: arguments.get("read_only").and_then(Value::as_bool) == Some(true),
            model: text("model").map(str::to_owned),
            effort: text("effort").map(str::to_owned),
        })
    }
}

/// Work given and not ended, kept by the id of the message that carries it to its sub-session.
pub(super) struct Given {
    parent_id: String,
    /// The turn that gave it.
    parent_token: u64,
    child_id: String,
    /// The parent's item that shows it.
    item_id: String,
}

/// The access work gets from a turn that has `giver`: see the rules above. What the agent does not
/// offer becomes less, never more.
fn given_access(giver: AccessMode, read_only: bool, caps: &Capabilities) -> AccessMode {
    let offers = |mode: AccessMode| caps.access.iter().any(|offer| offer.mode == mode);
    let wanted = match giver {
        _ if read_only => AccessMode::Read,
        AccessMode::Full => AccessMode::Auto,
        mode => mode,
    };
    match wanted {
        AccessMode::Auto if !offers(AccessMode::Auto) && offers(AccessMode::Edit) => {
            AccessMode::Edit
        }
        mode if offers(mode) => mode,
        _ => AccessMode::Read,
    }
}

/// An agent as the others know it: its models' name and their maker.
fn known_as(agent: Agent) -> (&'static str, &'static str) {
    match agent {
        Agent::Claude => ("Claude", "Anthropic"),
        Agent::Codex => ("GPT", "OpenAI"),
        Agent::Antigravity => ("Gemini", "Google"),
    }
}

/// The first line of what an agent is told, which must say it all: Codex shows its model no more
/// of it (at most 250 characters) until that model looks for a tool.
fn in_short(others: &[&str]) -> String {
    let named = match others {
        [] => "another agent".to_owned(),
        [one] => (*one).to_owned(),
        [first @ .., last] => format!("{} or {last}", first.join(", ")),
    };
    format!(
        "Give work to {named} on this computer, in a sub-session the owner sees: when the owner names one, wants another opinion, or a part of the work suits it better. Tools: delegate, delegate_result."
    )
}

impl Core {
    /// Whether the work that item `item_id` shows has not ended.
    pub(super) fn work_goes_on(&self, item_id: &str) -> bool {
        self.given.values().any(|given| given.item_id == item_id)
    }

    /// Whether `sub` can take work now: it does nothing, and nothing waits in it that the owner
    /// left there and that the work would start.
    fn takes_work(&self, sub: &Thread) -> Result<bool, EngineError> {
        Ok(!self.running.contains_key(&sub.id)
            && !self.is_waiting(&sub.id)
            && !self.removing.contains(&sub.id)
            && self
                .store()?
                .queued(&sub.id)
                .map_err(map_store_err)?
                .is_empty())
    }

    /// The account work of `giver`'s agent runs as with `agent`, when that agent has accounts: the
    /// giver's own when it is the same agent, else the one the owner last used with it in the
    /// project, else the one its app is signed in with; each only while it is there, signed in and
    /// open to `caller`.
    fn account_for_work(
        &self,
        giver: &Thread,
        agent: Agent,
        caller: &Caller,
    ) -> Result<Option<String>, EngineError> {
        let known = self.accounts.list(agent);
        let open = |id: &String| {
            known
                .iter()
                .any(|account| account.id == *id && account.signed_in != Some(false))
                && (matches!(caller, Caller::Desktop) || self.policy.account_on_phone(id))
        };
        let own = giver.account_id.clone().filter(|_| giver.agent == agent);
        if let Some(id) = own.filter(open) {
            return Ok(Some(id));
        }
        let last = self
            .store()?
            .last_used(&giver.project_id, agent)
            .map_err(map_store_err)?
            .and_then(|thread| thread.account_id);
        Ok(last
            .filter(open)
            .or_else(|| self.accounts.in_use(agent).filter(open)))
    }

    /// What `giver`'s agent is offered in a turn that `caller` started and that has `access`: the
    /// agents that can work for it, and the tools to give them work and to wait for it.
    pub(super) fn offer_for(
        &self,
        giver: &Thread,
        access: AccessMode,
        caller: &Caller,
    ) -> Result<Offer, EngineError> {
        let mut names = Vec::new();
        let mut others = Vec::new();
        let mut lines = Vec::new();
        for agent in ALL_AGENTS {
            let Some(provider) = self.providers.get(&agent) else {
                continue;
            };
            let account = if provider.capabilities().accounts {
                let Some(id) = self.account_for_work(giver, agent, caller)? else {
                    continue;
                };
                Some(id)
            } else {
                None
            };
            let (name, maker) = known_as(agent);
            let mut line = format!("- {}: {name}, by {maker}", agent.as_str());
            // Only a list that is known already: asking for one takes seconds.
            if let Some(known) = self.models_cache.get(&(agent, account)) {
                let models: Vec<&str> = known
                    .models()
                    .iter()
                    .filter(|model| !model.older && model.needs_version.is_none())
                    .map(|model| model.id.as_str())
                    .take(MODELS_NAMED)
                    .collect();
                if !models.is_empty() {
                    line.push_str(&format!(" (models: {})", models.join(", ")));
                }
            }
            names.push(agent.as_str());
            lines.push(line);
            if agent != giver.agent {
                others.push(name);
            }
        }
        let roster = lines.join("\n");
        Ok(Offer {
            instructions: format!(
                "{}\nWho can work for you:\n{roster}\n\
                 The agent works in this folder, with no more access than you have. Its sub-session remembers what it did: more work for the same agent goes on there, unless you ask for a new one. Nothing reaches you after your turn ends, so first wait for what you need.",
                in_short(&others)
            ),
            tools: vec![
                json!({
                    "name": calls::GIVE,
                    "description": format!(
                        "Give a task to another agent on this computer and get its last message back. It works in this folder, in a sub-session of this session.\n{roster}"
                    ),
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "to": { "type": "string", "enum": names },
                            "task": { "type": "string", "description": "The whole brief, in plain language: what to do and where, what to leave alone, how to check it, and what to report. The agent has not seen this conversation." },
                            "title": { "type": "string", "description": "Two to five words that name the work, in the language the owner writes in." },
                            "session": { "type": "string", "description": "Left out: the last sub-session of that agent goes on with this task and remembers its earlier work. \"new\": a new one, for work that has nothing to do with it. Or the id of a sub-session, from an earlier answer." },
                            "read_only": { "type": "boolean", "description": "The agent may read and changes nothing: for a review or a question." },
                            "model": { "type": "string", "description": "Left out: the one the owner last used with that agent here." },
                            "effort": { "type": "string", "description": "How hard the model thinks, such as \"medium\" or \"high\"." },
                            "background": { "type": "boolean", "description": "Answer at once, to give out several tasks or to go on yourself; then wait with delegate_result." },
                        },
                        "required": ["to", "task", "title"],
                    },
                    // From a turn that may only read, so may the work: an agent that plans may
                    // still ask another one.
                    "annotations": { "readOnlyHint": access == AccessMode::Read, "destructiveHint": false },
                }),
                json!({
                    "name": calls::RESULT,
                    "description": "Wait for the work a sub-session is doing, and get its last message.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "session": { "type": "string", "description": "The id `delegate` gave." },
                            "wait_seconds": { "type": "integer", "description": "Answer after this long at the latest. Left out: wait until it is done." },
                        },
                        "required": ["session"],
                    },
                    "annotations": { "readOnlyHint": true },
                }),
            ],
        })
    }

    /// The sub-session of `giver` that `work` goes on with; `None` when it starts a new one.
    fn sub_session_for(
        &self,
        giver: &Thread,
        work: &Work,
        caller: &Caller,
    ) -> Result<Option<Thread>, EngineError> {
        let mut subs = self
            .store()?
            .sub_threads(&giver.id)
            .map_err(map_store_err)?;
        if matches!(caller, Caller::Device { .. }) {
            // One a phone may not see is to it as one that is not there.
            let mut open = Vec::new();
            for sub in subs {
                if self.device_may_see(&sub)? {
                    open.push(sub);
                }
            }
            subs = open;
        }
        match &work.which {
            Which::New => Ok(None),
            Which::Id(id) => match subs.into_iter().find(|sub| sub.id == *id) {
                Some(sub) if sub.agent != work.to => Err(EngineError::Invalid(format!(
                    "That sub-session is {}'s, not {}'s.",
                    sub.agent.as_str(),
                    work.to.as_str()
                ))),
                Some(sub) if self.takes_work(&sub)? => Ok(Some(sub)),
                Some(_) => Err(EngineError::Invalid(SUB_BUSY_TEXT.to_owned())),
                None => Err(EngineError::Invalid(NOTHING_GIVEN_TEXT.to_owned())),
            },
            Which::Last => {
                // One the owner put away stays there.
                subs.retain(|sub| sub.agent == work.to && (giver.archived || !sub.archived));
                subs.sort_by_key(|sub| std::cmp::Reverse(sub.updated_at));
                for sub in subs {
                    if self.takes_work(&sub)? {
                        return Ok(Some(sub));
                    }
                }
                Ok(None)
            }
        }
    }

    /// The message `message_id` ended, or never will run: when it carried work, the item of the
    /// thread that gave it ends as it did.
    pub(super) fn settle_work(&mut self, message_id: &str) {
        let Some(given) = self.given.remove(message_id) else {
            return;
        };
        // Also while Relay quits, when `Core::store` answers nothing any more.
        let Some(store) = self.store.as_ref() else {
            return;
        };
        let state = store.message(message_id).ok().flatten().map(|m| m.state);
        let child = store.thread(&given.child_id).ok().flatten();
        let (status, said) = match (state, child) {
            (Some(MessageState::Completed), Some(child)) => (
                ItemStatus::Completed,
                store.last_words(&child.id, child.turn).ok().flatten(),
            ),
            (Some(MessageState::Failed), Some(child)) => {
                (ItemStatus::Failed, child.error.map(|failure| failure.text))
            }
            _ => (ItemStatus::Cancelled, None),
        };
        let Ok(Some(mut item)) = store.item(&given.item_id) else {
            return;
        };
        item.status = status;
        if let ItemKind::Delegation {
            answer, truncated, ..
        } = &mut item.kind
        {
            *answer = said.map(|said| {
                let (said, cut) = capped(&said, MAX_TEXT);
                *truncated |= cut;
                said
            });
        }
        if let Ok(item) = store.save_item(&item) {
            self.emit_for_thread(Op::ItemUpsert { item });
        }
    }

    /// Settles all work of sub-session `child_id`: it is about to go.
    pub(super) fn settle_works_of(&mut self, child_id: &str) {
        let of_it: Vec<String> = self
            .given
            .iter()
            .filter(|(_, given)| given.child_id == child_id)
            .map(|(message_id, _)| message_id.clone())
            .collect();
        for message_id in of_it {
            self.settle_work(&message_id);
        }
    }

    /// The item of the last work `giver_id` gave its sub-session `child_id`.
    pub(super) fn last_work(&self, giver_id: &str, child_id: &str) -> Result<String, EngineError> {
        self.store()?
            .last_delegation(giver_id, child_id)
            .map_err(map_store_err)?
            .map(|item| item.id)
            .ok_or_else(|| EngineError::Invalid(NOTHING_GIVEN_TEXT.to_owned()))
    }

    /// How the work that item `item_id` shows stands, as the agent that gave it is told.
    pub(super) fn work_report(&self, item_id: &str) -> Result<Value, EngineError> {
        let store = self.store()?;
        let item = store
            .item(item_id)
            .map_err(map_store_err)?
            .ok_or(EngineError::NotFound)?;
        let ItemKind::Delegation {
            child_id,
            agent,
            answer,
            ..
        } = item.kind
        else {
            return Err(EngineError::NotFound);
        };
        let mut report = json!({ "session": child_id, "agent": agent.as_str() });
        let (status, said) = match item.status {
            ItemStatus::Completed => ("finished", "answer"),
            ItemStatus::Failed => ("failed", "error"),
            ItemStatus::InProgress if self.work_goes_on(item_id) => {
                let child = store.thread(&child_id).map_err(map_store_err)?;
                report["status"] = json!(match child.map(|child| child.state) {
                    Some(ThreadState::Queued) => "waiting for its turn to start",
                    Some(ThreadState::WaitingApproval) => "waiting for the owner's approval",
                    Some(ThreadState::WaitingInput) => "waiting for the owner's answer",
                    _ => "working",
                });
                report["next"] = json!("Wait for it with delegate_result.");
                return Ok(report);
            }
            // Or its end could not be saved.
            ItemStatus::Cancelled | ItemStatus::InProgress => ("stopped", ""),
        };
        report["status"] = json!(status);
        if let Some(text) = answer.filter(|_| !said.is_empty()) {
            report[said] = json!(text);
        }
        Ok(report)
    }
}

impl Engine {
    /// Gives `work` out for the running turn `token` of thread `giver_id`: the item that shows it,
    /// and the turn to launch.
    pub(super) fn give_work_locked(
        &self,
        core: &mut Core,
        giver_id: &str,
        token: u64,
        mut work: Work,
    ) -> Result<(String, Option<TurnLaunch>), EngineError> {
        let (giver, turn, giver_access, device) = core
            .running
            .get(giver_id)
            .filter(|active| {
                active.token == token && !active.stop.is_set() && !core.removing.contains(giver_id)
            })
            .map(|active| {
                (
                    active.thread.clone(),
                    active.turn,
                    active.access,
                    active.device.clone(),
                )
            })
            .ok_or_else(|| EngineError::Invalid("This turn is over.".to_owned()))?;
        if !core.policy.delegation() || giver.parent_id.is_some() {
            return Err(EngineError::Forbidden(
                "The owner does not let agents give each other work.".to_owned(),
            ));
        }
        let caller = match &device {
            Some(id) => Caller::Device { id: id.clone() },
            None => Caller::Desktop,
        };
        let caps = core
            .providers
            .get(&work.to)
            .ok_or_else(|| {
                EngineError::Invalid(format!("{} is not installed here.", work.to.as_str()))
            })?
            .capabilities();
        let access = given_access(giver_access, work.read_only, &caps);
        (work.model, work.effort) = plain_model_and_effort(work.model.take(), work.effort.take())?;

        let earlier = core.sub_session_for(&giver, &work, &caller)?;
        // A model the agent names comes with its own effort; else both are what the owner last
        // used, or what the sub-session worked with.
        let habits = match &earlier {
            Some(sub) => Some(sub.clone()),
            None => core
                .store()?
                .last_used(&giver.project_id, work.to)
                .map_err(map_store_err)?,
        };
        let model = work
            .model
            .clone()
            .or_else(|| habits.as_ref().and_then(|thread| thread.model.clone()));
        let effort = work.effort.clone().or_else(|| {
            habits
                .filter(|thread| thread.model == model)
                .and_then(|thread| thread.effort)
        });
        let continued = earlier.is_some();
        let child = match earlier {
            Some(sub) => sub,
            None => {
                let account_id = if caps.accounts {
                    let id = core.account_for_work(&giver, work.to, &caller)?;
                    Some(id.ok_or_else(|| {
                        EngineError::Invalid(format!(
                            "{} has no signed-in account to work with here. The owner chooses one by starting a session with it in this project.",
                            work.to.as_str()
                        ))
                    })?)
                } else {
                    None
                };
                let mut new = NewThread {
                    project_id: giver.project_id.clone(),
                    agent: work.to,
                    account_id,
                    account_name: None,
                    native_id: None,
                    title: work.title.clone(),
                    model: model.clone(),
                    effort: effort.clone(),
                    access,
                };
                core.check_new_thread(&caller, &mut new, false)?;
                let child = core
                    .store()?
                    .create_sub_thread(new, &giver.id)
                    .map_err(map_store_err)?;
                core.place_on_phone(&child);
                core.emit_thread_upsert(child.clone());
                child
            }
        };

        let now = core.store()?.now();
        let message = Message {
            id: new_id(),
            thread_id: child.id.clone(),
            text: work.task.clone(),
            attachments: Vec::new(),
            options: TurnOptions {
                model: model.clone(),
                effort: effort.clone(),
                access,
            },
            state: MessageState::Queued,
            item_id: None,
            device,
            created_at: now,
            started_at: None,
            ended_at: None,
        };
        let message = core.store()?.enqueue_work(message).map_err(map_store_err)?;
        let shown = core.store()?.append_item(
            &giver.id,
            turn,
            ItemKind::Delegation {
                child_id: child.id.clone(),
                agent: work.to,
                title: work.title,
                task: work.task,
                continued,
                model,
                effort,
                answer: None,
                truncated: false,
            },
            ItemStatus::InProgress,
        );
        let item = match shown {
            Ok(item) => item,
            Err(error) => {
                // Work nobody sees is not done.
                let _ = core.store()?.remove_queued(&child.id, &message.id);
                return Err(map_store_err(error));
            }
        };
        core.given.insert(
            message.id.clone(),
            Given {
                parent_id: giver.id,
                parent_token: token,
                child_id: child.id.clone(),
                item_id: item.id.clone(),
            },
        );
        let item_id = item.id.clone();
        core.emit_for_thread(Op::ItemUpsert { item });
        // Nobody saw it wait when it starts at once.
        core.quiet_start = Some(message.id.clone());
        let launch = after_enqueue(core, &self.self_weak, child, now, &caller);
        core.quiet_start = None;
        core.drop_stranded_work();
        if let Ok(Some(message)) = core
            .store()
            .and_then(|store| store.message(&message.id).map_err(map_store_err))
            && message.state == MessageState::Queued
        {
            core.emit_for_thread(Op::QueueUpsert { message });
        }
        Ok((item_id, launch))
    }

    /// Stops the work that turn `token` of thread `giver_id` gave and that has not ended; with
    /// `item_id`, only what that item shows.
    pub(super) fn stop_given_locked(
        &self,
        core: &mut Core,
        giver_id: &str,
        token: u64,
        item_id: Option<&str>,
    ) {
        let going: Vec<(String, String)> = core
            .given
            .iter()
            .filter(|(_, given)| {
                given.parent_id == giver_id
                    && given.parent_token == token
                    && item_id.is_none_or(|id| given.item_id == id)
            })
            .map(|(message_id, given)| (message_id.clone(), given.child_id.clone()))
            .collect();
        for (message_id, child_id) in going {
            let runs = core
                .running
                .get(&child_id)
                .is_some_and(|active| active.message_id == message_id);
            if runs {
                self.stop_running_locked(core, &child_id);
            } else {
                core.drop_waiting_work(&child_id, &message_id);
            }
        }
        self.wake_timer();
    }
}

impl Core {
    /// Takes all work that has not started out of the queues: Relay quits, and nobody would wait
    /// for it when it opens again.
    pub(super) fn drop_all_waiting_work(&mut self) {
        let waiting: Vec<(String, String)> = self
            .given
            .iter()
            .filter(|(message_id, given)| {
                self.running
                    .get(&given.child_id)
                    .is_none_or(|active| active.message_id != **message_id)
            })
            .map(|(message_id, given)| (given.child_id.clone(), message_id.clone()))
            .collect();
        for (child_id, message_id) in waiting {
            self.drop_waiting_work(&child_id, &message_id);
        }
    }

    /// Ends the work that nothing would start any more: its sub-session neither works nor waits
    /// for a slot, because the owner stopped it there, the message may not run now or its agent's
    /// CLI is gone. Nobody would tell the agent that waits for it.
    pub(super) fn drop_stranded_work(&mut self) {
        let stranded: Vec<(String, String)> = self
            .given
            .iter()
            .filter(|(_, given)| {
                !self.running.contains_key(&given.child_id) && !self.is_waiting(&given.child_id)
            })
            .map(|(message_id, given)| (given.child_id.clone(), message_id.clone()))
            .collect();
        for (child_id, message_id) in stranded {
            self.drop_waiting_work(&child_id, &message_id);
        }
    }

    /// Takes work that has not started out of its sub-session's queue.
    pub(super) fn drop_waiting_work(&mut self, child_id: &str, message_id: &str) {
        let Some(store) = self.store.as_ref() else {
            return;
        };
        let _ = store.remove_queued(child_id, message_id);
        let empty = store.queued(child_id).is_ok_and(|queued| queued.is_empty());
        full_started(self, child_id, message_id);
        left_queue(self, child_id, message_id);
        if empty {
            self.unwait(child_id);
        }
        if !self.running.contains_key(child_id) && !self.is_waiting(child_id) {
            let store = self.store.as_ref().expect("checked above");
            if let Ok(Some(mut child)) = store.thread(child_id)
                && child.state == ThreadState::Queued
            {
                child.state = ThreadState::Idle;
                child.updated_at = store.now();
                if let Ok(saved) = store.save_thread(&child) {
                    self.emit_thread_upsert(saved);
                }
            }
        }
        self.settle_work(message_id);
    }

    /// Whether `kind` is the CLI's own line for a call of the tools above in thread `thread_id`:
    /// the item of the work itself says more, so that line is not kept. A server of the owner's
    /// that only has the name is none of Relay's.
    pub(super) fn is_own_call(&self, thread_id: &str, kind: &ItemKind) -> bool {
        let ItemKind::ToolCall {
            tool: ToolKind::Mcp,
            title,
            ..
        } = kind
        else {
            return false;
        };
        // As Claude Code names a server's tool, and as Codex and Antigravity do.
        let named = title
            .strip_prefix("mcp__")
            .and_then(|name| name.split_once("__"))
            .or_else(|| title.split_once('.'));
        named.is_some_and(|(server, tool)| calls::is_own(server, tool))
            && self.desk.folders.contains_key(thread_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{AccessOffer, Enforcer};

    fn caps(modes: &[AccessMode]) -> Capabilities {
        Capabilities {
            agent: Agent::Codex,
            access: modes
                .iter()
                .map(|&mode| AccessOffer {
                    mode,
                    by: Enforcer::None,
                })
                .collect(),
            images: false,
            image_max_bytes: 0,
            questions: false,
            interrupt: true,
            steer: false,
            resume: true,
            import: false,
            accounts: false,
        }
    }

    #[test]
    fn work_never_gets_more_access_than_its_giver_and_never_full_access() {
        use AccessMode::{Ask, Auto, Edit, Full, Read, Refuse};
        let all = caps(&[Read, Ask, Edit, Auto, Full, Refuse]);
        for (giver, gets) in [
            (Read, Read),
            (Ask, Ask),
            (Edit, Edit),
            (Auto, Auto),
            (Full, Auto),
            (Refuse, Refuse),
        ] {
            assert_eq!(given_access(giver, false, &all), gets, "{giver:?}");
            assert_eq!(given_access(giver, true, &all), Read, "{giver:?}");
        }
        // What an agent does not offer becomes less.
        let few = caps(&[Read, Edit]);
        assert_eq!(given_access(Full, false, &few), Edit);
        assert_eq!(given_access(Auto, false, &few), Edit);
        assert_eq!(given_access(Ask, false, &few), Read);
        assert_eq!(given_access(Refuse, false, &few), Read);
    }

    #[test]
    fn the_first_line_an_agent_is_told_says_it_all() {
        assert!(in_short(&["Claude", "Gemini"]).starts_with("Give work to Claude or Gemini on"));
        let long = in_short(&["Claude", "GPT", "Gemini"]);
        assert!(long.starts_with("Give work to Claude, GPT or Gemini on"));
        assert!(long.len() <= 247, "{}", long.len());
        assert!(!long.contains('\n') && long.contains("delegate"));
        assert!(in_short(&[]).starts_with("Give work to another agent on"));
    }

    #[test]
    fn a_task_names_its_agent_and_says_what_to_do() {
        let read = |arguments: Value| Work::from_arguments(&arguments);
        assert!(read(json!({ "to": "gemini", "task": "x" })).is_err());
        assert!(read(json!({ "to": "claude", "task": "  " })).is_err());
        assert!(read(json!({ "to": "claude", "task": "x".repeat(20_001) })).is_err());
        let work = read(json!({ "to": "claude", "task": "Review src/cart.\nSay what is wrong." }))
            .unwrap();
        assert_eq!((work.to, work.which), (Agent::Claude, Which::Last));
        // Without a title, the brief's first line.
        assert_eq!(work.title, "Review src/cart.");
        let work = read(json!({ "to": "codex", "task": "x", "title": "Cart", "session": "new", "read_only": true })).unwrap();
        assert_eq!(
            (work.title.as_str(), work.which, work.read_only),
            ("Cart", Which::New, true)
        );
        let work = read(json!({ "to": "codex", "task": "x", "session": "abc" })).unwrap();
        assert_eq!(work.which, Which::Id("abc".into()));
    }
}
