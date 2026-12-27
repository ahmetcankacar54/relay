//! Where the running turns' agents leave their calls ([`crate::calls`]). One thread looks at the
//! folders while a turn that can make a call runs, hands each call to [`delegation`], and answers
//! it once the work is done, the call has waited as long as it may, or its turn is over.
//!
//! [`delegation`]: super::delegation

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Weak;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::calls::{self, Answer, Call, CallFolder};
use crate::model::{AccessMode, Agent, Caller, Thread};
use crate::provider::AgentsServer;

use super::delegation::Work;
use super::turns::spawn_turn;
use super::{Core, Engine};

/// How often the folders are looked at.
const LOOK_EVERY: Duration = Duration::from_millis(150);
/// The longest a call of `agent` waits for work before it is answered with how the work stands:
/// well before its CLI gives up on the call, which would stop the work. Claude Code and Codex are
/// told how long to wait ([`AgentsServer::CALL_LIMIT`]); Antigravity gives up after three minutes,
/// whatever it is told.
fn longest_wait(agent: Agent) -> Duration {
    match agent {
        Agent::Antigravity => Duration::from_secs(150),
        Agent::Claude | Agent::Codex => Duration::from_secs(50 * 60),
    }
}
const OVER_TEXT: &str = "This turn is over.";

#[derive(Default)]
pub(super) struct Desk {
    /// The `relay` executable; no agent is offered anything before the host names it.
    relay: Option<PathBuf>,
    /// By thread, the folder its agent's calls come in. Kept from turn to turn: an agent that runs
    /// on between turns keeps its server too.
    pub(super) folders: HashMap<String, CallFolder>,
    /// A thread looks at them.
    staffed: bool,
}

/// A call whose answer waits for a sub-session.
struct Waiting {
    dir: PathBuf,
    call: String,
    giver: String,
    token: u64,
    child: String,
    until: Instant,
    /// It gave the work, so the work ends when nobody waits for it any more.
    gave: bool,
}

impl Core {
    /// The tool server for a turn of `thread` that `caller` started and that has `access`, offering
    /// what it may use now.
    pub(super) fn agents_server(
        &mut self,
        engine: &Weak<Engine>,
        thread: &Thread,
        access: AccessMode,
        caller: &Caller,
    ) -> Option<AgentsServer> {
        let command = self.desk.relay.clone()?;
        let offered = thread.parent_id.is_none() && self.policy.delegation();
        if offered {
            let offer = self.offer_for(thread, access, caller).ok()?;
            let kept = self.desk.folders.get(&thread.id);
            // One the system cleaned away is made again.
            if kept.is_none_or(|folder| folder.offer(&offer).is_err()) {
                let folder = CallFolder::create().ok()?;
                folder.offer(&offer).ok()?;
                self.desk.folders.insert(thread.id.clone(), folder);
            }
        }
        // A server from an earlier turn may still ask something: it hears that it may not.
        let dir = self.desk.folders.get(&thread.id)?.path().to_owned();
        if !self.desk.staffed {
            let engine = engine.clone();
            self.desk.staffed = std::thread::Builder::new()
                .name("relay-agents-desk".to_owned())
                .spawn(move || staff(&engine))
                .is_ok();
        }
        offered.then_some(AgentsServer { command, dir })
    }
}

fn staff(engine: &Weak<Engine>) {
    let mut waiting = Vec::new();
    loop {
        // Not kept while it sleeps, so that the engine can go.
        match engine.upgrade() {
            Some(engine) if engine.look_at_desk(&mut waiting) => {}
            _ => return,
        }
        std::thread::sleep(LOOK_EVERY);
    }
}

impl Engine {
    /// Names the `relay` executable that agents run to give each other work. Without it, or while
    /// [`Policy::delegation`](super::Policy::delegation) says no, they cannot.
    pub fn set_agents_command(&self, relay: Option<PathBuf>) {
        self.lock_core().desk.relay = relay;
    }

    /// One look at the desk; false when nobody can call any more.
    fn look_at_desk(&self, waiting: &mut Vec<Waiting>) -> bool {
        let folders: Vec<(String, u64, PathBuf)> = {
            let mut core = self.lock_core();
            let folders: Vec<_> = core
                .running
                .iter()
                .filter_map(|(id, active)| {
                    let folder = core.desk.folders.get(id)?;
                    Some((id.clone(), active.token, folder.path().to_owned()))
                })
                .collect();
            if core.shutting_down || (folders.is_empty() && waiting.is_empty()) {
                core.desk.staffed = false;
                return false;
            }
            folders
        };
        for (giver, token, dir) in folders {
            let arrived = calls::arrived(&dir);
            for (call_id, call) in arrived.calls {
                match self.take_call(&giver, token, &call) {
                    Ok((child, wait, gave)) => waiting.push(Waiting {
                        dir: dir.clone(),
                        call: call_id,
                        giver: giver.clone(),
                        token,
                        child,
                        until: Instant::now() + wait,
                        gave,
                    }),
                    Err(why) => calls::answer(&dir, &call_id, &Err(why)),
                }
            }
            for call_id in arrived.cancelled {
                let Some(at) = waiting.iter().position(|w| w.call == call_id) else {
                    continue;
                };
                let given_up = waiting.swap_remove(at);
                if given_up.gave {
                    let _activity = self.activity_scope();
                    let mut core = self.lock_core();
                    self.stop_given_locked(&mut core, &giver, token, Some(&given_up.child));
                }
            }
        }
        waiting.retain(|call| {
            let answer = self.answer_for(call);
            if let Some(answer) = &answer {
                calls::answer(&call.dir, &call.call, answer);
            }
            answer.is_none()
        });
        true
    }

    /// Does what a call of turn `token` of thread `giver` asks for: the sub-session its answer
    /// waits for, for how long at most, and whether it gave the work. The error is for the agent.
    fn take_call(
        &self,
        giver: &str,
        token: u64,
        call: &Call,
    ) -> Result<(String, Duration, bool), String> {
        let argument = |name: &str| call.arguments.get(name);
        let longest = {
            let core = self.lock_core();
            let active = core.running.get(giver).ok_or(OVER_TEXT)?;
            longest_wait(active.thread.agent)
        };
        match call.tool.as_str() {
            "delegate" => {
                let work = Work::from_arguments(&call.arguments)?;
                self.look_for_agents();
                let given = {
                    let mut core = self.lock_core();
                    self.give_work_locked(&mut core, giver, token, work)
                };
                let (child, launch) = given.map_err(|error| error.to_string())?;
                if let Some(launch) = launch {
                    spawn_turn(launch);
                }
                let background = argument("background").and_then(Value::as_bool) == Some(true);
                let wait = if background { Duration::ZERO } else { longest };
                Ok((child, wait, true))
            }
            "delegate_result" => {
                let child = argument("session")
                    .and_then(Value::as_str)
                    .ok_or("`session` is required.")?;
                self.lock_core()
                    .work_report(giver, child)
                    .map_err(|error| error.to_string())?;
                let wait = argument("wait_seconds")
                    .and_then(Value::as_u64)
                    .map_or(longest, Duration::from_secs);
                Ok((child.to_owned(), wait.min(longest), false))
            }
            other => Err(format!("Relay has no tool called {other}.")),
        }
    }

    /// The answer to `call`, once there is one.
    fn answer_for(&self, call: &Waiting) -> Option<Answer> {
        let core = self.lock_core();
        let goes_on = core
            .running
            .get(&call.giver)
            .is_some_and(|active| active.token == call.token);
        if !goes_on {
            return Some(Err(OVER_TEXT.to_owned()));
        }
        if core.does_given_work(&call.child) && Instant::now() < call.until {
            return None;
        }
        Some(
            core.work_report(&call.giver, &call.child)
                .map(|(report, _)| report)
                .map_err(|error| error.to_string()),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_call_is_answered_before_its_cli_gives_up_on_it() {
        // Antigravity 1.6.4 ends a tool call after three minutes (seen live 2026-12-27).
        let gives_up = |agent| match agent {
            Agent::Antigravity => Duration::from_secs(180),
            Agent::Claude | Agent::Codex => AgentsServer::CALL_LIMIT,
        };
        for agent in [Agent::Claude, Agent::Codex, Agent::Antigravity] {
            assert!(longest_wait(agent) + LOOK_EVERY * 100 < gives_up(agent));
        }
    }
}
