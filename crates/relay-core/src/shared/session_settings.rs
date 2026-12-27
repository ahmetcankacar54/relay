//! Port of `shared/session-settings.ts`.

use serde::{Deserialize, Serialize};

use super::types::{RelaySettings, SessionAccess, SessionCliPaths, SessionSettings};

/// `next` (the settings after a patch) with the CLI paths `before` kept. A settings patch never
/// changes them: it cannot carry them, and patching the group must not drop them. Only the
/// Sessions settings' own calls, which check the file, set them.
pub fn keep_cli_paths(before: &RelaySettings, next: &mut RelaySettings) {
    let kept = before.sessions.as_ref().and_then(|s| s.cli_paths.clone());
    match next.sessions.as_mut() {
        Some(sessions) => sessions.cli_paths = kept,
        None if kept.is_some() => {
            next.sessions = Some(SessionSettings {
                cli_paths: kept,
                ..SessionSettings::default()
            });
        }
        None => {}
    }
}

/// `next` (the settings after a patch) with the working copies folder `before` kept, as
/// [`keep_cli_paths`] keeps the CLI paths: a patch can neither set nor drop it. Only the Sessions
/// settings' own calls, which check the folder, set it.
pub fn keep_worktree_folder(before: &RelaySettings, next: &mut RelaySettings) {
    let kept = before
        .sessions
        .as_ref()
        .and_then(|s| s.worktree_folder.clone());
    match next.sessions.as_mut() {
        Some(sessions) => sessions.worktree_folder = kept,
        None if kept.is_some() => {
            next.sessions = Some(SessionSettings {
                worktree_folder: kept,
                ..SessionSettings::default()
            });
        }
        None => {}
    }
}

/// `Required<SessionNotifySettings>`: every session event with its choice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionNotifyChoices {
    pub approval: bool,
    pub answer: bool,
    pub failure: bool,
    pub finished: bool,
}

/// Every session setting with its choice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionChoices {
    pub default_access: SessionAccess,
    pub notify: SessionNotifyChoices,
    /// A session's notification on this Mac shows its thread's title.
    pub notification_titles: bool,
    pub keep_awake: bool,
    /// A session's agent may give work to the owner's other agents.
    pub delegation: bool,
    pub cli_paths: SessionCliPaths,
    /// The working copies folder the owner chose; `None` for the default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_folder: Option<String>,
}

/// A notification when a session needs the owner (an approval, an answer) or fails, none when it
/// just finishes.
pub const DEFAULT_SESSION_NOTIFY: SessionNotifyChoices = SessionNotifyChoices {
    approval: true,
    answer: true,
    failure: true,
    finished: false,
};

/// What a registry from before the Sessions settings reads as: a new session that can edit (as
/// one started before the setting existed), the notifications above with the thread's title in
/// them, the Mac kept awake while an agent works, agents that may give each other work, and the
/// CLIs Relay finds. A stored access word
/// that is not offered is another matter: it reads as `ask` ([`SessionAccess::read`]).
pub fn default_session_settings() -> SessionChoices {
    SessionChoices {
        default_access: SessionAccess::Edit,
        notify: DEFAULT_SESSION_NOTIFY,
        notification_titles: true,
        keep_awake: true,
        delegation: true,
        cli_paths: SessionCliPaths::default(),
        worktree_folder: None,
    }
}

/// The saved choices over the defaults: a registry from before the settings, or a missing key,
/// reads as the default; an empty CLI path as none.
pub fn session_settings(sessions: Option<&SessionSettings>) -> SessionChoices {
    let d = default_session_settings();
    let Some(s) = sessions else { return d };
    let notify = s.notify.unwrap_or_default();
    let cli_paths = s.cli_paths.clone().unwrap_or_default();
    let path = |p: Option<String>| p.filter(|p| !p.is_empty());
    SessionChoices {
        default_access: s.default_access.unwrap_or(d.default_access),
        notify: SessionNotifyChoices {
            approval: notify.approval.unwrap_or(d.notify.approval),
            answer: notify.answer.unwrap_or(d.notify.answer),
            failure: notify.failure.unwrap_or(d.notify.failure),
            finished: notify.finished.unwrap_or(d.notify.finished),
        },
        notification_titles: s.notification_titles.unwrap_or(d.notification_titles),
        keep_awake: s.keep_awake.unwrap_or(d.keep_awake),
        delegation: s.delegation.unwrap_or(d.delegation),
        cli_paths: SessionCliPaths {
            codex: path(cli_paths.codex),
            antigravity: path(cli_paths.antigravity),
        },
        worktree_folder: path(s.worktree_folder.clone()),
    }
}
