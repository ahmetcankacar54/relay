//! The sessions of the old `relay remote` server (its `remote/sessions.json`), brought in once:
//! each becomes a thread in the project of its folder, with its messages as text items and the
//! notice of an imported thread, kept from phones also in a project open to them. The old id is
//! recorded with the thread in one transaction ([`Store::import_old_remote_session`]), so running
//! it again brings nothing in twice. A session that cannot be read is skipped and counted.
//!
//! [`Store::import_old_remote_session`]: crate::store::Store::import_old_remote_session

use std::path::Path;

use serde::Deserialize;
use serde_json::Value;

use crate::delegate::{is_effort, is_model, is_session_id};
use crate::model::{AccessMode, Agent, ItemKind, MAX_TEXT, NoticeLevel, Op, capped};
use crate::store::{Imported, NewThread};

use super::external::{account_key, import_access, import_times, import_title, imported_text};
use super::{Engine, EngineError, map_store_err};

/// The most messages the old server kept for one session; only the newest are brought in.
const OLD_MESSAGES: usize = 400;
/// The longest old session id taken; the old server made 12 characters.
const OLD_ID_MAX: usize = 128;
/// The notice that stands for a turn of the old server that failed, with its own words.
pub const OLD_FAILED_CODE: &str = "turn-failed";

/// What [`Engine::import_old_remote_sessions`] did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OldRemoteImport {
    /// Sessions that became new threads.
    pub imported: usize,
    /// Sessions that could not be read (or whose folder may not be a project); left out.
    pub skipped: usize,
    /// Sessions whose conversation a thread already carried: recorded against that thread,
    /// nothing brought in.
    pub already: usize,
}

/// What became of one old session.
enum OldOutcome {
    /// It became a new thread.
    Imported,
    /// A thread already carries its conversation: recorded against it.
    Already,
    /// It was brought in by an earlier run.
    Before,
}

/// One session as the old server wrote it. What the new store has no place for (the images sent,
/// the agent's steps, whether a turn was running) is left behind in the old file.
#[derive(Deserialize)]
struct OldSession {
    id: String,
    agent: Agent,
    #[serde(default)]
    account_id: Option<String>,
    #[serde(default)]
    account: Option<String>,
    folder: String,
    #[serde(default)]
    read_only: bool,
    #[serde(default)]
    title: String,
    #[serde(default)]
    native: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    effort: Option<String>,
    /// Unix ms of its last change; 0 when the file does not say.
    #[serde(default)]
    updated_at: i64,
    messages: Vec<OldMessage>,
}

#[derive(Deserialize)]
struct OldMessage {
    role: String,
    text: String,
    /// Unix ms it was written; 0 when the file does not say.
    #[serde(default)]
    at: i64,
}

/// A session that can be brought in: an id, an absolute folder.
fn readable(value: Value) -> Option<OldSession> {
    let session: OldSession = serde_json::from_value(value).ok()?;
    let id_fits = !session.id.trim().is_empty() && session.id.len() <= OLD_ID_MAX;
    (id_fits && Path::new(&session.folder).is_absolute()).then_some(session)
}

/// The items of an old session: its newest messages in order (the owner's, the agent's, and a
/// failed turn's words as a notice), each capped as an item is and with its own time where it has
/// one, an empty one left out; then the notice of an imported thread.
fn old_items(agent: Agent, messages: Vec<OldMessage>) -> Vec<(ItemKind, Option<i64>)> {
    let skip = messages.len().saturating_sub(OLD_MESSAGES);
    let mut items = Vec::new();
    for message in messages.into_iter().skip(skip) {
        if message.text.trim().is_empty() {
            continue;
        }
        let (text, truncated) = capped(&message.text, MAX_TEXT);
        let at = (message.at > 0).then_some(message.at);
        let item = match message.role.as_str() {
            "user" => ItemKind::UserMessage {
                text,
                attachments: Vec::new(),
                client_msg_id: None,
            },
            "agent" => ItemKind::AssistantMessage { text, truncated },
            "error" => ItemKind::Notice {
                level: NoticeLevel::Warning,
                code: OLD_FAILED_CODE.to_owned(),
                text,
            },
            _ => continue,
        };
        items.push((item, at));
    }
    let notice = ItemKind::Notice {
        level: NoticeLevel::Info,
        code: "imported".to_owned(),
        text: imported_text(agent),
    };
    items.push((notice, None));
    items
}

impl Engine {
    /// Brings in the sessions of the old `relay remote` server, `text` being its `sessions.json`
    /// (a list of sessions). Text that is not such a list counts as one session that could not
    /// be read. A failure of the store ends the run with the error: what was brought in so far is
    /// recorded, so a later run goes on where this one stopped.
    pub fn import_old_remote_sessions(&self, text: &str) -> Result<OldRemoteImport, EngineError> {
        let mut done = OldRemoteImport::default();
        let Ok(sessions) = relay_core::lenient_json::from_str::<Vec<Value>>(text) else {
            done.skipped = 1;
            return Ok(done);
        };
        for value in sessions {
            let Some(session) = readable(value) else {
                done.skipped += 1;
                continue;
            };
            match self.import_old_remote_session(session) {
                Ok(OldOutcome::Imported) => done.imported += 1,
                Ok(OldOutcome::Already) => done.already += 1,
                Ok(OldOutcome::Before) => {}
                // A folder that may not be a project, or one removed meanwhile.
                Err(EngineError::Invalid(_) | EngineError::NotFound) => done.skipped += 1,
                Err(error) => return Err(error),
            }
        }
        Ok(done)
    }

    /// One old session: whether it became a new thread, a thread already carries its
    /// conversation, or it was brought in before.
    fn import_old_remote_session(&self, old: OldSession) -> Result<OldOutcome, EngineError> {
        // Brought in before: its project is not added again (the owner may have removed it).
        let recorded = self
            .lock_core()
            .store()?
            .old_remote_thread(&old.id)
            .map_err(map_store_err)?;
        if recorded.is_some() {
            return Ok(OldOutcome::Before);
        }
        // The project of its folder, added closed to phones when it is not there; a folder that
        // is or lies inside Relay's own data folder is refused.
        let project = self.add_project(Path::new(&old.folder))?;

        let mut core = self.lock_core();
        if core.removing_projects.contains(&project.id) {
            return Err(EngineError::NotFound);
        }
        let caps = core.providers.get(&old.agent).map(|p| p.capabilities());
        let offered = |mode: AccessMode| {
            caps.as_ref()
                .is_some_and(|caps| caps.access.iter().any(|offer| offer.mode == mode))
        };
        // Never more than the import of a session started elsewhere gives: read only stays so.
        let access = match &caps {
            _ if old.read_only && offered(AccessMode::Read) => AccessMode::Read,
            Some(caps) => import_access(caps),
            None if old.read_only => AccessMode::Read,
            None => AccessMode::Ask,
        };
        let account_id = match &caps {
            Some(caps) => account_key(caps, old.account_id.as_deref()),
            None => old
                .account_id
                .clone()
                .filter(|_| old.agent == Agent::Claude),
        };
        let account_name = account_id.is_some().then(|| old.account.clone()).flatten();
        let items = old_items(old.agent, old.messages);
        let title = import_title(&old.title, &items);
        // With the times it had there, so it takes its place among the threads by its real age.
        let now = core.store()?.now();
        let (times, items) = import_times(0, old.updated_at, items, now);
        let named = |name: Option<String>, fits: fn(&str) -> bool| name.filter(|n| fits(n));
        let imported = core
            .store()?
            .import_old_remote_session(
                &old.id,
                NewThread {
                    project_id: project.id,
                    agent: old.agent,
                    account_id,
                    account_name,
                    native_id: old.native.filter(|id| is_session_id(id)),
                    title,
                    model: named(old.model, is_model),
                    effort: named(old.effort, is_effort),
                    access,
                },
                times,
                items,
            )
            .map_err(map_store_err)?;
        match imported {
            Some(Imported::Created { thread, items }) => {
                let thread = *thread;
                // It starts "not for phones", also in a project open to them.
                core.place_on_phone(&thread);
                core.emit_thread_upsert(thread);
                for item in items {
                    core.emit_for_thread(Op::ItemUpsert { item });
                }
                Ok(OldOutcome::Imported)
            }
            Some(Imported::Exists(_)) => Ok(OldOutcome::Already),
            // Recorded meanwhile by another run.
            None => Ok(OldOutcome::Before),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(role: &str, text: &str, at: i64) -> OldMessage {
        OldMessage {
            role: role.to_owned(),
            text: text.to_owned(),
            at,
        }
    }

    #[test]
    fn an_old_session_s_messages_become_text_items_ending_with_the_imported_notice() {
        let items = old_items(
            Agent::Codex,
            vec![
                message("user", "Fix the tests", 5),
                message("agent", "Done.", 6),
                message("error", "The turn failed.", 0),
                message("agent", "  ", 7),
                message("tool", "unknown role", 8),
            ],
        );
        let (items, times): (Vec<_>, Vec<_>) = items.into_iter().unzip();
        // Its own time where the old server wrote one; the notice is Relay's, written now.
        assert_eq!(times, vec![Some(5), Some(6), None, None]);
        assert!(matches!(&items[0], ItemKind::UserMessage { text, .. } if text == "Fix the tests"));
        assert!(
            matches!(&items[1], ItemKind::AssistantMessage { text, truncated: false } if text == "Done.")
        );
        assert!(matches!(
            &items[2],
            ItemKind::Notice { level: NoticeLevel::Warning, code, text }
                if code == OLD_FAILED_CODE && text == "The turn failed."
        ));
        assert_eq!(
            items[3],
            ItemKind::Notice {
                level: NoticeLevel::Info,
                code: "imported".to_owned(),
                text: imported_text(Agent::Codex),
            }
        );

        // Only the newest messages the old server could have kept.
        let many = (0..OLD_MESSAGES + 3)
            .map(|n| message("user", &format!("m{n}"), 1))
            .collect();
        let items = old_items(Agent::Claude, many);
        assert_eq!(items.len(), OLD_MESSAGES + 1);
        assert!(matches!(&items[0].0, ItemKind::UserMessage { text, .. } if text == "m3"));
    }

    #[test]
    fn a_session_without_an_id_an_agent_or_an_absolute_folder_cannot_be_read() {
        // An absolute folder on this system: on Windows one names its drive.
        let folder = if cfg!(windows) {
            r"C:\work\app"
        } else {
            "/work/app"
        };
        let base = serde_json::json!({
            "id": "abc123", "agent": "codex", "folder": folder, "messages": [],
        });
        assert!(readable(base.clone()).is_some());
        for broken in [
            serde_json::json!({ "id": "", "agent": "codex", "folder": folder, "messages": [] }),
            serde_json::json!({ "id": "x".repeat(OLD_ID_MAX + 1), "agent": "codex", "folder": folder, "messages": [] }),
            serde_json::json!({ "id": "a", "agent": "gemini", "folder": folder, "messages": [] }),
            serde_json::json!({ "id": "a", "agent": "codex", "folder": "work/app", "messages": [] }),
            serde_json::json!({ "id": "a", "agent": "codex", "folder": folder }),
            serde_json::json!("not a session"),
        ] {
            assert!(readable(broken.clone()).is_none(), "{broken}");
        }
    }
}
