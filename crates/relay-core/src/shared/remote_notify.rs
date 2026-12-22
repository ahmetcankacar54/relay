//! Port of `shared/remote-notify.ts`.

use url::Url;

use super::model_prices::js_trim;
use super::session_settings::SessionNotifyChoices;
use super::types::{RemoteNotifyEvents, RemoteNotifyKind, RemoteNotifySettings};

/// `DEFAULT_REMOTE_NOTIFY`: every account event on and ntfy picked, before a URL is saved. The
/// sessions' events stay off until the owner turns each on.
pub const DEFAULT_REMOTE_NOTIFY_KIND: RemoteNotifyKind = RemoteNotifyKind::Ntfy;
pub const DEFAULT_REMOTE_NOTIFY_EVENTS: RemoteNotifyEvents = RemoteNotifyEvents {
    limit: true,
    reset: true,
    auto_switch: true,
    sign_in: true,
    session_approval: None,
    session_answer: None,
    session_failure: None,
    session_finished: None,
};

/// The most projects whose sessions' posts may carry the session's title.
pub const MAX_SESSION_TITLE_PROJECTS: usize = 500;
/// The longest project id that list keeps (the engine's are 32 characters).
pub const SESSION_PROJECT_ID_MAX: usize = 64;

/// The saved choices over the defaults; a missing group reads as the default.
pub fn remote_notify_settings(saved: Option<&RemoteNotifySettings>) -> RemoteNotifySettings {
    match saved {
        Some(saved) => saved.clone(),
        None => RemoteNotifySettings {
            url: None,
            kind: DEFAULT_REMOTE_NOTIFY_KIND,
            events: DEFAULT_REMOTE_NOTIFY_EVENTS,
            session_title_projects: None,
            phone_link: None,
        },
    }
}

/// The sessions' four events as `events` holds them: a missing one is off.
pub fn remote_session_events(events: &RemoteNotifyEvents) -> SessionNotifyChoices {
    SessionNotifyChoices {
        approval: events.session_approval.unwrap_or(false),
        answer: events.session_answer.unwrap_or(false),
        failure: events.session_failure.unwrap_or(false),
        finished: events.session_finished.unwrap_or(false),
    }
}

/// What a session's event posts now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteSessionChoices {
    /// Each event, on only while a URL Relay may post to is saved and its switch is on.
    pub events: SessionNotifyChoices,
    /// The projects whose sessions' posts carry the session's title.
    pub title_projects: Vec<String>,
    /// Each post links to the phone page, when the phone server answers this Mac's tailnet name.
    pub phone_link: bool,
}

impl RemoteSessionChoices {
    /// Whether a post about a session of `project_id` may carry the session's title.
    pub fn titles(&self, project_id: &str) -> bool {
        self.title_projects.iter().any(|id| id == project_id)
    }
}

/// The sessions' remote choices from the saved `remoteNotify` group: every event off without a
/// URL Relay may post to, and in a registry from before the sessions' events.
pub fn remote_session_choices(saved: Option<&RemoteNotifySettings>) -> RemoteSessionChoices {
    let settings = remote_notify_settings(saved);
    let events = if remote_notify_url(settings.url.as_deref()).is_some() {
        remote_session_events(&settings.events)
    } else {
        remote_session_events(&RemoteNotifyEvents::default())
    };
    RemoteSessionChoices {
        events,
        title_projects: settings.session_title_projects.unwrap_or_default(),
        phone_link: settings.phone_link.unwrap_or(false),
    }
}

/// Hosts plain http may reach: a self-hosted ntfy on this computer, never one across a network.
const LOCAL_HOSTS: [&str; 3] = ["localhost", "127.0.0.1", "[::1]"];
pub const REMOTE_NOTIFY_URL_MAX: usize = 2_000;

/// The URL Relay may post events to, or `None`: https anywhere, http only to this computer. A
/// URL with a user name or password is refused.
pub fn remote_notify_url(raw: Option<&str>) -> Option<Url> {
    let text = js_trim(raw?);
    if text.is_empty() || text.encode_utf16().count() > REMOTE_NOTIFY_URL_MAX {
        return None;
    }
    let url = Url::parse(text).ok()?;
    let hostname = url.host_str().unwrap_or("");
    if !url.username().is_empty()
        || url.password().is_some_and(|p| !p.is_empty())
        || hostname.is_empty()
    {
        return None;
    }
    match url.scheme() {
        "https" => Some(url),
        "http" if LOCAL_HOSTS.contains(&hostname) => Some(url),
        _ => None,
    }
}
