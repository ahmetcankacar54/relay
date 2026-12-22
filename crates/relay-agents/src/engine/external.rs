//! Sessions started elsewhere on this computer: listing the ones the agents keep for a project's
//! folder (`external.list`) and taking one over as a thread (`thread.import`). Both are for the
//! desktop only, and both ask the providers outside the engine's lock.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::delegate::is_session_id;
use crate::external::{EXTERNAL_PER_AGENT, IMPORT_MESSAGES, newest_first};
use crate::model::{
    AccessMode, Agent, Caller, Capabilities, ItemKind, MAX_TEXT, NoticeLevel, Op, Thread, capped,
};
use crate::provider::{ExternalMessage, ExternalSession, Provider};
use crate::store::{Imported, NewThread};

use super::turns::fallback_title;
use super::{ALL_AGENTS, Engine, EngineError, map_store_err, same_provider};

const DESKTOP_ONLY_TEXT: &str =
    "Sessions started elsewhere can be continued only on this computer.";
const UNREADABLE_TEXT: &str = "The agent's sessions could not be read.";
const NO_IMPORT_TEXT: &str = "This agent cannot continue a session started elsewhere.";
const NOT_A_SESSION_TEXT: &str = "That is not a session id.";

/// One conversation of `external.list`, with the thread that already carries it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ListedExternal {
    pub agent: Agent,
    pub session: ExternalSession,
    pub thread_id: Option<String>,
}

pub(crate) struct ExternalListing {
    pub sessions: Vec<ListedExternal>,
    pub failed: Vec<Agent>,
}

/// What `thread.import` is asked to take over. The ids come from the caller: nothing is created
/// before the agent's own record confirms them.
pub(crate) struct ImportRequest {
    pub project_id: String,
    pub agent: Agent,
    pub native_id: String,
    pub account_id: Option<String>,
}

/// The agent's name as the notice of an imported thread writes it.
fn agent_name(agent: Agent) -> &'static str {
    match agent {
        Agent::Claude => "Claude Code",
        Agent::Codex => "Codex",
        Agent::Antigravity => "Antigravity",
    }
}

pub(super) fn imported_text(agent: Agent) -> String {
    format!(
        "Earlier steps of this session are in {}. This thread shows messages only up to here.",
        agent_name(agent)
    )
}

fn imported_unread_text(agent: Agent) -> String {
    format!(
        "The earlier messages of this session could not be read. They are still in {}.",
        agent_name(agent)
    )
}

fn already_text(thread_id: &str) -> String {
    format!("This session is already a thread here ({thread_id}).")
}

fn require_desktop(caller: &Caller) -> Result<(), EngineError> {
    match caller {
        Caller::Desktop => Ok(()),
        Caller::Device { .. } => Err(EngineError::Forbidden(DESKTOP_ONLY_TEXT.to_owned())),
    }
}

/// The account a conversation of `agent` is keyed by: its account for an agent with accounts.
pub(super) fn account_key(caps: &Capabilities, account_id: Option<&str>) -> Option<String> {
    caps.accounts
        .then(|| account_id.map(str::to_owned))
        .flatten()
}

/// The access an imported thread starts with: `ask` when the agent offers it, else the first
/// mode it offers that is not `full`.
pub(super) fn import_access(caps: &Capabilities) -> AccessMode {
    let offered = |mode| caps.access.iter().any(|offer| offer.mode == mode);
    if offered(AccessMode::Ask) {
        return AccessMode::Ask;
    }
    caps.access
        .iter()
        .map(|offer| offer.mode)
        .find(|mode| *mode != AccessMode::Full)
        .unwrap_or(AccessMode::Ask)
}

/// The items of an imported thread's history, each with the time the agent's record gives it
/// (Unix ms, when it does): its messages, oldest first, each capped as an item is (an empty one
/// is left out), then the notice (no time: it is written now). With no messages read, only the
/// notice that says so.
fn history(
    agent: Agent,
    messages: Result<Vec<ExternalMessage>, String>,
) -> Vec<(ItemKind, Option<i64>)> {
    let mut items = Vec::new();
    let notice = match messages {
        Ok(messages) => {
            let skip = messages.len().saturating_sub(IMPORT_MESSAGES);
            for message in messages.into_iter().skip(skip) {
                if message.text.trim().is_empty() {
                    continue;
                }
                let (text, truncated) = capped(&message.text, MAX_TEXT);
                let at = message.at.filter(|at| *at > 0);
                items.push((
                    if message.from_owner {
                        ItemKind::UserMessage {
                            text,
                            attachments: Vec::new(),
                            client_msg_id: None,
                        }
                    } else {
                        ItemKind::AssistantMessage { text, truncated }
                    },
                    at,
                ));
            }
            ItemKind::Notice {
                level: NoticeLevel::Info,
                code: "imported".to_owned(),
                text: imported_text(agent),
            }
        }
        Err(_) => ItemKind::Notice {
            level: NoticeLevel::Warning,
            code: "imported-unread".to_owned(),
            text: imported_unread_text(agent),
        },
    };
    items.push((notice, None));
    items
}

/// The times of a thread brought in from elsewhere, from the record's own (`created_at` and
/// `updated_at`, Unix ms, 0 when it does not say), and of each of its items, the notice of the
/// import last: created when the conversation started (the record's start, or its first message
/// read, whichever is earlier), last active at the later of its last message read and the
/// record's last change. A message's time may be only when its turn started (Codex dates both
/// the owner's and the agent's words of a turn by the turn's start), so it never makes the
/// conversation look older than its record says. An item without a time of its own takes the
/// time of the one before it (the first ones the thread's start); the notice is written `now`.
/// With nothing known, `now`.
///
/// Antigravity gives no times on this path (neither the record's start nor its messages'): such a
/// thread is created and last active at the record's last change, and every message takes that
/// time.
pub(super) fn import_times(
    created_at: i64,
    updated_at: i64,
    history: Vec<(ItemKind, Option<i64>)>,
    now: i64,
) -> ((i64, i64), Vec<(ItemKind, i64)>) {
    let messages = history.len().saturating_sub(1);
    let first = history.iter().take(messages).find_map(|(_, at)| *at);
    let last = history.iter().take(messages).rev().find_map(|(_, at)| *at);
    let listed = |at: i64| (at > 0).then_some(at);
    let created = [listed(created_at), first]
        .into_iter()
        .flatten()
        .min()
        .or(listed(updated_at))
        .unwrap_or(now);
    let updated = [last, listed(updated_at)]
        .into_iter()
        .flatten()
        .max()
        .unwrap_or(created)
        .max(created);
    let mut before = created;
    let items = history
        .into_iter()
        .enumerate()
        .map(|(index, (kind, at))| {
            if index >= messages {
                return (kind, now);
            }
            let at = at.unwrap_or(before);
            before = at;
            (kind, at)
        })
        .collect();
    ((created, updated), items)
}

/// The title of an imported thread: the agent's, cut as a thread's own title is, else the first
/// words of the owner's first message.
pub(super) fn import_title(title: &str, items: &[(ItemKind, Option<i64>)]) -> String {
    let title = fallback_title(title);
    if !title.is_empty() {
        return title;
    }
    items
        .iter()
        .find_map(|(item, _)| match item {
            ItemKind::UserMessage { text, .. } => Some(fallback_title(text)),
            _ => None,
        })
        .unwrap_or_default()
}

/// What a listing of an agent's sessions answered.
type Listed = Result<Vec<ExternalSession>, String>;

/// One listing of an agent's sessions for a folder: running, or done with its answer.
pub(super) struct ListingRun {
    folder: PathBuf,
    provider: Arc<dyn Provider>,
    answer: Mutex<Option<Listed>>,
    done: Condvar,
}

impl ListingRun {
    fn is_done(&self) -> bool {
        self.answer
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
    }

    fn finish(&self, listed: Listed) {
        *self.answer.lock().unwrap_or_else(|e| e.into_inner()) = Some(listed);
        self.done.notify_all();
    }

    /// Its answer once it has one, waiting at most until `deadline` (forever with none).
    fn wait_until(&self, deadline: Option<Instant>) -> Option<Listed> {
        let mut answer = self.answer.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(listed) = answer.as_ref() {
                return Some(listed.clone());
            }
            answer = match deadline {
                Some(deadline) => {
                    let left = deadline.checked_duration_since(Instant::now())?;
                    self.done
                        .wait_timeout(answer, left)
                        .unwrap_or_else(|e| e.into_inner())
                        .0
                }
                None => self.done.wait(answer).unwrap_or_else(|e| e.into_inner()),
            };
        }
    }
}

/// The listing each agent runs, so it runs at most one at a time: `external.list` called again
/// while one runs for the same folder (with the same provider) is answered with it; for another
/// folder, its own listing starts once that one is over.
#[derive(Default)]
pub(super) struct Listings {
    runs: Mutex<HashMap<Agent, Arc<ListingRun>>>,
}

impl Listings {
    /// The listing of `agent`'s sessions for `folder` to wait for: the one running, or a new one.
    fn run(
        self: &Arc<Self>,
        agent: Agent,
        provider: Arc<dyn Provider>,
        folder: &Path,
    ) -> Arc<ListingRun> {
        let mut runs = self.runs.lock().unwrap_or_else(|e| e.into_inner());
        let running = runs.get(&agent).filter(|run| !run.is_done()).cloned();
        if let Some(run) = &running
            && run.folder == folder
            && same_provider(&run.provider, &provider)
        {
            return Arc::clone(run);
        }
        let run = Arc::new(ListingRun {
            folder: folder.to_path_buf(),
            provider,
            answer: Mutex::new(None),
            done: Condvar::new(),
        });
        runs.insert(agent, Arc::clone(&run));
        drop(runs);

        let listings = Arc::clone(self);
        let this = Arc::clone(&run);
        let spawned = thread::Builder::new()
            .name("relay-external-list".to_owned())
            .spawn(move || {
                // The agent's listing before this one ends first.
                if let Some(before) = running {
                    before.wait_until(None);
                }
                let listed =
                    relay_core::panic_containment::contain(std::panic::AssertUnwindSafe(|| {
                        this.provider
                            .external_sessions(&this.folder, EXTERNAL_PER_AGENT)
                    }))
                    .unwrap_or_else(|_| Err(UNREADABLE_TEXT.to_owned()));
                this.finish(listed);
                listings.forget(agent, &this);
            });
        if spawned.is_err() {
            run.finish(Err(UNREADABLE_TEXT.to_owned()));
            self.forget(agent, &run);
        }
        run
    }

    fn forget(&self, agent: Agent, run: &Arc<ListingRun>) {
        let mut runs = self.runs.lock().unwrap_or_else(|e| e.into_inner());
        if runs
            .get(&agent)
            .is_some_and(|known| Arc::ptr_eq(known, run))
        {
            runs.remove(&agent);
        }
    }
}

impl Engine {
    /// Overrides how long `external.list` waits for each agent (defaults to
    /// [`crate::external::EXTERNAL_WAIT`]). Intended for tests.
    pub fn set_external_wait(&self, wait: Duration) {
        self.lock_core().external_wait = wait;
    }

    /// The conversations the agents that can import keep for the project's folder, newest first
    /// across agents, at most [`EXTERNAL_PER_AGENT`] of each. An agent that fails, or does not
    /// answer within the wait, is named in `failed` and the others still answer.
    pub(crate) fn external_list(
        &self,
        caller: &Caller,
        project_id: &str,
    ) -> Result<ExternalListing, EngineError> {
        require_desktop(caller)?;
        let (folder, providers, wait) = {
            let core = self.lock_core();
            if core.removing_projects.contains(project_id) {
                return Err(EngineError::NotFound);
            }
            let project = core
                .store()?
                .project(project_id)
                .map_err(map_store_err)?
                .ok_or(EngineError::NotFound)?;
            let providers: Vec<(Agent, Arc<dyn Provider>, Capabilities)> = ALL_AGENTS
                .iter()
                .filter_map(|agent| {
                    let provider = core.providers.get(agent)?;
                    let caps = provider.capabilities();
                    caps.import.then(|| (*agent, Arc::clone(provider), caps))
                })
                .collect();
            (PathBuf::from(project.path), providers, core.external_wait)
        };

        // Each agent is asked on a thread of its own, one listing at a time ([`Listings`]); one
        // that is still reading when the wait is over is left to finish by itself, and a later
        // call for the same folder is answered with it.
        let mut runs = Vec::new();
        let mut caps_of = HashMap::new();
        for (agent, provider, caps) in providers {
            caps_of.insert(agent, caps);
            runs.push((agent, self.listings.run(agent, provider, &folder)));
        }
        let deadline = Instant::now() + wait;
        let mut failed = Vec::new();
        let mut sessions = Vec::new();
        for (agent, run) in runs {
            match run.wait_until(Some(deadline)) {
                Some(Ok(mut listed)) => {
                    newest_first(&mut listed, EXTERNAL_PER_AGENT);
                    sessions.extend(listed.into_iter().map(|session| (agent, session)));
                }
                _ => failed.push(agent),
            }
        }
        failed.sort_by_key(|agent| ALL_AGENTS.iter().position(|a| a == agent));

        let core = self.lock_core();
        let store = core.store()?;
        let mut listed = Vec::with_capacity(sessions.len());
        for (agent, session) in sessions {
            let key = caps_of
                .get(&agent)
                .and_then(|caps| account_key(caps, session.account_id.as_deref()));
            let thread_id = store
                .thread_for_native(agent, &session.native_id, key.as_deref())
                .map_err(map_store_err)?;
            listed.push(ListedExternal {
                agent,
                session,
                thread_id,
            });
        }
        listed.sort_by_key(|listed| std::cmp::Reverse(listed.session.updated_at));
        Ok(ExternalListing {
            sessions: listed,
            failed,
        })
    }

    /// Takes a conversation started elsewhere over as a thread. The agent must find it again by
    /// its id (for Claude, under that account) and its own record must put it in the project's
    /// folder; otherwise nothing is created (`NotFound`). Its last messages become completed
    /// items of turn 0, followed by a notice; when they cannot be read the thread is still made,
    /// with a notice that says so. The check for a thread that already carries it and the
    /// creation are one transaction.
    pub(crate) fn import_thread_for(
        &self,
        caller: &Caller,
        request: ImportRequest,
    ) -> Result<Thread, EngineError> {
        require_desktop(caller)?;
        let ImportRequest {
            project_id,
            agent,
            native_id,
            account_id,
        } = request;
        if !is_session_id(&native_id) {
            return Err(EngineError::Invalid(NOT_A_SESSION_TEXT.to_owned()));
        }

        let (folder, provider, caps, account_name) = {
            let core = self.lock_core();
            if core.removing_projects.contains(&project_id) {
                return Err(EngineError::NotFound);
            }
            let project = core
                .store()?
                .project(&project_id)
                .map_err(map_store_err)?
                .ok_or(EngineError::NotFound)?;
            let provider = core
                .providers
                .get(&agent)
                .cloned()
                .ok_or(EngineError::NoProvider)?;
            let caps = provider.capabilities();
            if !caps.import {
                return Err(EngineError::Invalid(NO_IMPORT_TEXT.to_owned()));
            }
            let account_name = if caps.accounts {
                let Some(id) = account_id.as_deref() else {
                    return Err(EngineError::Invalid(
                        "This agent requires an account.".to_owned(),
                    ));
                };
                let Some(info) = core
                    .accounts
                    .list(agent)
                    .into_iter()
                    .find(|account| account.id == id)
                else {
                    return Err(EngineError::Invalid("Unknown account.".to_owned()));
                };
                Some(info.name)
            } else {
                if account_id.is_some() {
                    return Err(EngineError::Invalid(
                        "This agent does not take an account.".to_owned(),
                    ));
                }
                None
            };
            // Refused early, before the agent is asked; checked again when the thread is made.
            if let Some(existing) = core
                .store()?
                .thread_for_native(agent, &native_id, account_id.as_deref())
                .map_err(map_store_err)?
            {
                return Err(EngineError::Invalid(already_text(&existing)));
            }
            (PathBuf::from(project.path), provider, caps, account_name)
        };

        // The agent is asked outside the engine's lock.
        let found = provider
            .external_session(&folder, &native_id, account_id.as_deref())
            .ok()
            .flatten()
            .filter(|found| found.native_id == native_id)
            .ok_or(EngineError::NotFound)?;
        let messages =
            provider.external_messages(&folder, &native_id, account_id.as_deref(), IMPORT_MESSAGES);
        let history = history(agent, messages);
        let title = import_title(&found.title, &history);

        let mut core = self.lock_core();
        if core.removing_projects.contains(&project_id) {
            return Err(EngineError::NotFound);
        }
        // The thread and its messages keep the conversation's own times.
        let now = core.store()?.now();
        let (times, items) = import_times(found.created_at, found.updated_at, history, now);
        let imported = core
            .store()?
            .import_thread_at(
                NewThread {
                    project_id,
                    agent,
                    account_id: account_key(&caps, account_id.as_deref()),
                    account_name,
                    native_id: Some(native_id),
                    title,
                    model: None,
                    effort: None,
                    access: import_access(&caps),
                },
                times,
                items,
            )
            .map_err(map_store_err)?;
        match imported {
            Imported::Exists(existing) => Err(EngineError::Invalid(already_text(&existing))),
            Imported::Created { thread, items } => {
                let thread = *thread;
                // It starts "not for phones", also in a project open to them.
                core.place_on_phone(&thread);
                core.emit_thread_upsert(thread.clone());
                for item in items {
                    core.emit_for_thread(Op::ItemUpsert { item });
                }
                Ok(thread)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(from_owner: bool, text: &str) -> ExternalMessage {
        ExternalMessage {
            from_owner,
            text: text.to_owned(),
            at: None,
        }
    }

    #[test]
    fn history_keeps_the_last_messages_in_order_capped_and_ends_with_the_notice() {
        let mut messages: Vec<ExternalMessage> = (0..IMPORT_MESSAGES + 5)
            .map(|n| message(n % 2 == 0, &format!("m{n}")))
            .collect();
        messages.push(message(false, "  "));
        messages.push(message(false, &"x".repeat(MAX_TEXT + 1)));
        let items: Vec<ItemKind> = history(Agent::Codex, Ok(messages))
            .into_iter()
            .map(|(kind, _)| kind)
            .collect();
        // 200 kept, the blank one left out, then the notice.
        assert_eq!(items.len(), IMPORT_MESSAGES);
        assert!(matches!(&items[0], ItemKind::AssistantMessage { text, .. } if text == "m7"));
        assert!(matches!(&items[1], ItemKind::UserMessage { text, .. } if text == "m8"));
        assert!(matches!(
            &items[items.len() - 2],
            ItemKind::AssistantMessage { text, truncated: true } if text.len() == MAX_TEXT
        ));
        assert_eq!(
            items.last(),
            Some(&ItemKind::Notice {
                level: NoticeLevel::Info,
                code: "imported".to_owned(),
                text: "Earlier steps of this session are in Codex. This thread shows messages only up to here.".to_owned(),
            })
        );

        let unread = history(Agent::Claude, Err("gone".to_owned()));
        assert!(matches!(
            unread.as_slice(),
            [(ItemKind::Notice { level: NoticeLevel::Warning, code, .. }, None)] if code == "imported-unread"
        ));
    }

    fn session(created_at: i64, updated_at: i64) -> ExternalSession {
        ExternalSession {
            native_id: "n-1".to_owned(),
            title: String::new(),
            updated_at,
            created_at,
            account_id: None,
            account_name: None,
            live: false,
        }
    }

    fn timed(from_owner: bool, text: &str, at: Option<i64>) -> ExternalMessage {
        ExternalMessage {
            from_owner,
            text: text.to_owned(),
            at,
        }
    }

    #[test]
    fn an_imported_thread_takes_the_times_of_its_conversation() {
        let now = 9_000;
        let times = |found: &ExternalSession, messages: Vec<ExternalMessage>| {
            let history = history(Agent::Codex, Ok(messages));
            let (thread, items) = import_times(found.created_at, found.updated_at, history, now);
            (
                thread,
                items.into_iter().map(|(_, at)| at).collect::<Vec<_>>(),
            )
        };
        // Every message dated: created at the first, last active at the last when the record
        // says no later change; the notice now.
        let dated = vec![
            timed(true, "a", Some(1_000)),
            timed(false, "b", Some(1_500)),
            timed(true, "c", Some(2_000)),
        ];
        assert_eq!(
            times(&session(0, 1_800), dated.clone()),
            ((1_000, 2_000), vec![1_000, 1_500, 2_000, now])
        );
        // The record's own start comes first when it is earlier than the first message read, and
        // its last change when it is later than the last message read.
        assert_eq!(times(&session(500, 3_000), dated).0, (500, 3_000));
        // A long turn: Codex dates both its messages by the turn's start, so they never make the
        // conversation look older than its record's last change.
        let one_turn = vec![
            timed(true, "a", Some(1_000)),
            timed(false, "b", Some(1_000)),
        ];
        assert_eq!(
            times(&session(1_000, 5_000), one_turn),
            ((1_000, 5_000), vec![1_000, 1_000, now])
        );
        // A message without a time takes the one before it; the first ones the start.
        let gaps = vec![
            timed(true, "a", None),
            timed(false, "b", Some(1_500)),
            timed(true, "c", None),
        ];
        assert_eq!(
            times(&session(800, 1_200), gaps),
            ((800, 1_500), vec![800, 1_500, 1_500, now])
        );
        // No message dated (Antigravity): the record's last change for both.
        let undated = vec![timed(true, "a", None), timed(false, "b", None)];
        assert_eq!(
            times(&session(0, 3_000), undated),
            ((3_000, 3_000), vec![3_000, 3_000, now])
        );
        // Nothing known at all: now.
        assert_eq!(
            times(&session(0, 0), vec![timed(true, "a", None)]),
            ((now, now), vec![now, now])
        );
        // Nothing read: only the notice, now; the thread keeps the record's times.
        let unread = history(Agent::Claude, Err("gone".to_owned()));
        let (thread, items) = import_times(700, 3_000, unread, now);
        assert_eq!(thread, (700, 3_000));
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].1, now);
    }

    #[test]
    fn the_title_is_the_agents_cut_as_a_threads_or_the_first_words_of_the_owner() {
        let items = [
            ItemKind::AssistantMessage {
                text: "Hello".to_owned(),
                truncated: false,
            },
            ItemKind::UserMessage {
                text: "\n  Fix the login form\nand more".to_owned(),
                attachments: Vec::new(),
                client_msg_id: None,
            },
        ]
        .map(|kind| (kind, None));
        assert_eq!(import_title("Named", &items), "Named");
        assert_eq!(import_title("  ", &items), "Fix the login form");
        let long = "word ".repeat(40);
        assert!(import_title(&long, &items).chars().count() <= 80);
        assert_eq!(import_title("", &[]), "");
    }
}
