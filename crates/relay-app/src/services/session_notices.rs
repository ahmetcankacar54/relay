//! System notifications for the sessions, raised by the app from the engine's stream (the page
//! raises none), so they come while the main window is closed: a thread started waiting for an
//! approval or an answer, failed, or finished a turn. Each kind has its switch in Settings →
//! Notifications, read when a notification is about to be raised.
//!
//! A notification says only the thread's title (cut to [`MAX_TITLE_CHARS`], hidden characters
//! written out by [`approval::visible`]) and the kind of event: never a tool's name, a question's
//! text or an error's text, since the system shows it on the lock screen. A title can be the
//! first words of a prompt: with "Show session titles in notifications" (in the same place) off,
//! the agent's name stands in its place, and nothing of the thread is said. None is raised for a
//! thread the main window has in view while it is the front window, more than one per thread and
//! kind every [`RAISE_EVERY`], or for a thread that was removed. A click shows the main window on
//! the Sessions page with that thread open (`#/oturumlar/<thread id>`).
//!
//! The forwarder may be told to resync (it fell behind): the notices keep, per thread, the state
//! they last saw, and from a fresh snapshot raise what the difference calls for (a thread now
//! waiting that was not, one that failed). "Finished" is never raised from a snapshot alone.
//!
//! The same moment is also posted to the owner's ntfy topic or webhook (Settings →
//! Notifications), when a URL is saved and that event's own switch there is on. Such a post
//! leaves this Mac, so it says only the kind of event ("A session needs your approval"), in the
//! app's language; the thread's title, cleaned as above, is added only for a project the owner
//! listed under "Include the session's title", and never for a session the owner kept from phones
//! (a topic is usually read on the phone), as the engine holds the session when the post is built
//! (each try of it), not as the event said. It is held back as the local notification is
//! (while the main window has the thread in view, and by the same [`RAISE_EVERY`] per thread and
//! kind), whether or not the local switch is on. With the owner's "Link to the phone page" on, a
//! post also carries the phone page's root (`https://<tailnet name>/`, never a session's address)
//! while the phone server answers this Mac's tailnet name. Like the title, the link is asked for
//! again each time the post is built ([`link_still_allowed`]): a post queued, or retried, after
//! the owner turned the link off or the phone server stopped answering that name goes without it.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use relay_agents::approval;
use relay_agents::model::{Agent, Envelope, ItemKind, Op, Thread, ThreadState};
use relay_core::remote_notify::{RemoteEventName, RemoteNotice, phone_page_link};
use relay_core::shared::remote_notify::RemoteSessionChoices;
use relay_core::shared::routes::{Destination, PageId, ThreadId};
use relay_core::shared::session_settings::SessionNotifyChoices;

use crate::services::keep_awake::Clock;

/// At most one notification per thread and kind in this time.
pub const RAISE_EVERY: Duration = Duration::from_secs(10);
/// A notification's title holds at most this many characters of the thread's title.
pub const MAX_TITLE_CHARS: usize = 80;

/// What a notification is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NoticeKind {
    /// The thread waits for an approval.
    Approval,
    /// The thread waits for an answer to a question.
    Answer,
    /// The thread's turn failed.
    Failure,
    /// The thread's turn completed.
    Finished,
}

impl NoticeKind {
    /// The catalog message a notification of this kind says: the words the Sessions page uses
    /// for the same state, in every language already.
    pub fn message_id(self) -> &'static str {
        match self {
            NoticeKind::Approval => "sessions.stateWaitingApproval",
            NoticeKind::Answer => "sessions.stateWaitingInput",
            NoticeKind::Failure => "sessions.stateFailed",
            NoticeKind::Finished => "sessions.announceFinished",
        }
    }

    /// The catalog message a post to the owner's ntfy topic or webhook says: the kind of event
    /// alone, never which session.
    pub fn remote_message_id(self) -> &'static str {
        match self {
            NoticeKind::Approval => "remoteNotify.sessionApproval",
            NoticeKind::Answer => "remoteNotify.sessionAnswer",
            NoticeKind::Failure => "remoteNotify.sessionFailure",
            NoticeKind::Finished => "remoteNotify.sessionFinished",
        }
    }

    /// The event a post of this kind is.
    pub fn remote_event(self) -> RemoteEventName {
        match self {
            NoticeKind::Approval => RemoteEventName::SessionApproval,
            NoticeKind::Answer => RemoteEventName::SessionQuestion,
            NoticeKind::Failure => RemoteEventName::SessionFailed,
            NoticeKind::Finished => RemoteEventName::SessionFinished,
        }
    }

    /// Whether the owner's switches let this kind through.
    pub fn allowed(self, choices: SessionNotifyChoices) -> bool {
        match self {
            NoticeKind::Approval => choices.approval,
            NoticeKind::Answer => choices.answer,
            NoticeKind::Failure => choices.failure,
            NoticeKind::Finished => choices.finished,
        }
    }
}

/// What the notices need from the app; tests give a recorder.
pub trait NoticeHost {
    /// The four switches as they are now.
    fn choices(&self) -> SessionNotifyChoices;
    /// Whether a notification shows the thread's title ("Show session titles in notifications").
    fn notification_titles(&self) -> bool;
    /// The agent's name, as the Sessions page says it: a notification's title in place of the
    /// thread's when titles are not shown.
    fn agent_name(&self, agent: Agent) -> String;
    /// Whether the main window is the front window and has thread `thread_id` in view.
    fn in_view(&self, thread_id: &str) -> bool;
    /// The words for `kind` ([`NoticeKind::message_id`]), in the app's language.
    fn kind_text(&self, kind: NoticeKind) -> String;
    /// The title of a thread that has none yet.
    fn untitled(&self) -> String;
    /// Shows a notification; a click opens `action` (a destination of `routes.ts`).
    fn post(&self, title: String, body: String, action: String);
    /// The remote notifications' choices for the sessions as they are now (every event off
    /// without a saved URL).
    fn remote(&self) -> RemoteSessionChoices;
    /// The words a post of `kind` says ([`NoticeKind::remote_message_id`]), in the app's language.
    fn remote_text(&self, kind: NoticeKind) -> String;
    /// The tailnet name the phone server answers now, if it does.
    fn phone_name(&self) -> Option<String>;
    /// Whether thread `thread_id` is kept from phones now, as the engine holds it (not as the
    /// event that raised the notice said); a thread the engine no longer has counts as kept.
    fn kept_from_phones(&self, thread_id: &str) -> bool;
    /// Posts `notice`, about thread `thread_id`, to the owner's ntfy topic or webhook. A title it
    /// carries goes only while the thread is still not kept from phones when the post is built.
    fn post_remote(&self, notice: RemoteNotice, thread_id: &str);
}

/// What was last seen of a thread.
#[derive(Clone, Copy, Debug)]
struct Seen {
    state: ThreadState,
    turn: i64,
    /// The turn running now was stopped (its "stopped" notice came): its end is no finish.
    stopped: bool,
}

impl Seen {
    fn of(thread: &Thread) -> Self {
        Self {
            state: thread.state,
            turn: thread.turn,
            stopped: false,
        }
    }
}

/// A turn works, or waits for the owner, in this state.
fn active(state: ThreadState) -> bool {
    matches!(
        state,
        ThreadState::Running | ThreadState::WaitingApproval | ThreadState::WaitingInput
    )
}

/// The kind a change from `before` to `thread` raises, if any. `live`: seen on the stream, where
/// a finished turn can be told; never from a snapshot. A sub-session raises one only when it waits
/// for the owner: how it ended is for the agent that gave it its work.
fn change(before: Option<Seen>, thread: &Thread, live: bool) -> Option<NoticeKind> {
    let was = before.map(|seen| seen.state);
    let kind = match thread.state {
        ThreadState::WaitingApproval if was != Some(ThreadState::WaitingApproval) => {
            Some(NoticeKind::Approval)
        }
        ThreadState::WaitingInput if was != Some(ThreadState::WaitingInput) => {
            Some(NoticeKind::Answer)
        }
        // A failure of a later turn is a new one, even when the thread had failed before.
        ThreadState::Failed
            if was != Some(ThreadState::Failed)
                || before.is_some_and(|s| s.turn != thread.turn) =>
        {
            Some(NoticeKind::Failure)
        }
        ThreadState::Idle
            if live && before.is_some_and(|seen| active(seen.state) && !seen.stopped) =>
        {
            Some(NoticeKind::Finished)
        }
        _ => None,
    };
    kind.filter(|kind| {
        thread.parent_id.is_none() || matches!(kind, NoticeKind::Approval | NoticeKind::Answer)
    })
}

/// The notices' memory: the threads as last seen, the removed ones, and when each thread and kind
/// last raised one.
pub struct SessionNotices<C: Clock> {
    clock: C,
    seen: HashMap<String, Seen>,
    removed: HashSet<String>,
    raised: HashMap<(String, NoticeKind), Instant>,
}

impl<C: Clock> SessionNotices<C> {
    pub fn new(clock: C) -> Self {
        Self {
            clock,
            seen: HashMap::new(),
            removed: HashSet::new(),
            raised: HashMap::new(),
        }
    }

    /// The threads as they are when the stream starts: nothing is raised for them.
    pub fn seed(&mut self, threads: &[Thread]) {
        self.seen = threads
            .iter()
            .map(|thread| (thread.id.clone(), Seen::of(thread)))
            .collect();
    }

    /// Operations of the stream, in order.
    pub fn observe(&mut self, host: &dyn NoticeHost, envelopes: &[Envelope]) {
        for envelope in envelopes {
            match &envelope.op {
                Op::ThreadUpsert { thread } => {
                    if self.removed.contains(&thread.id) {
                        continue;
                    }
                    let before = self.seen.get(&thread.id).copied();
                    let mut seen = Seen::of(thread);
                    // A turn's "stopped" notice comes before the thread's end.
                    seen.stopped = before.is_some_and(|b| b.stopped) && active(thread.state);
                    self.seen.insert(thread.id.clone(), seen);
                    if let Some(kind) = change(before, thread, true) {
                        self.raise(host, thread, kind);
                    }
                }
                Op::ItemUpsert { item } => {
                    if let ItemKind::Notice { code, .. } = &item.kind
                        && code == "stopped"
                        && let Some(seen) = self.seen.get_mut(&item.thread_id)
                    {
                        seen.stopped = true;
                    }
                }
                Op::ThreadRemove { id } => self.forget(id),
                _ => {}
            }
        }
    }

    /// After a resync: `threads` is a fresh snapshot (archived threads included). What changed
    /// since the threads were last seen raises a notification, but a finished turn never does; a
    /// thread missing from it is gone.
    pub fn resync(&mut self, host: &dyn NoticeHost, threads: &[Thread]) {
        let now: HashSet<&str> = threads.iter().map(|thread| thread.id.as_str()).collect();
        let gone: Vec<String> = self
            .seen
            .keys()
            .filter(|id| !now.contains(id.as_str()))
            .cloned()
            .collect();
        for id in gone {
            self.forget(&id);
        }
        for thread in threads {
            if self.removed.contains(&thread.id) {
                continue;
            }
            let before = self.seen.get(&thread.id).copied();
            self.seen.insert(thread.id.clone(), Seen::of(thread));
            if let Some(kind) = change(before, thread, false) {
                self.raise(host, thread, kind);
            }
        }
    }

    fn forget(&mut self, thread_id: &str) {
        self.seen.remove(thread_id);
        self.raised.retain(|(id, _), _| id != thread_id);
        self.removed.insert(thread_id.to_owned());
    }

    fn raise(&mut self, host: &dyn NoticeHost, thread: &Thread, kind: NoticeKind) {
        let local = kind.allowed(host.choices());
        let remote = host.remote();
        let to_remote = kind.allowed(remote.events);
        if !(local || to_remote) || host.in_view(&thread.id) {
            return;
        }
        let now = self.clock.now();
        let key = (thread.id.clone(), kind);
        if self
            .raised
            .get(&key)
            .is_some_and(|at| now.saturating_duration_since(*at) < RAISE_EVERY)
        {
            return;
        }
        self.raised.insert(key, now);
        if local {
            let title = if host.notification_titles() {
                notice_title(&thread.title).unwrap_or_else(|| host.untitled())
            } else {
                host.agent_name(thread.agent)
            };
            host.post(title, host.kind_text(kind), thread_action(&thread.id));
        }
        if to_remote {
            // A topic is usually read on the phone: a session kept from phones never sends its
            // title, whatever its project allows. Whether it is kept is read from the engine now,
            // not from the event: the owner may have kept it from phones since.
            let title = (remote.titles(&thread.project_id) && !host.kept_from_phones(&thread.id))
                .then(|| notice_title(&thread.title))
                .flatten();
            // The phone page's root only: which session it was is never in the link.
            let click = remote
                .phone_link
                .then(|| host.phone_name())
                .flatten()
                .and_then(|name| phone_page_link(&name));
            host.post_remote(
                remote_notice(kind, host.remote_text(kind), title, click),
                &thread.id,
            );
        }
    }
}

/// Whether a session's post queued with `link` may still carry it when it is built (each try):
/// only while "Link to the phone page" is still on and the phone server still answers the name
/// the link was made from. Asked again as the title is ([`NoticeHost::kept_from_phones`]); once
/// it is refused the post goes without its link.
pub fn link_still_allowed(
    remote: &RemoteSessionChoices,
    answered: Option<&str>,
    link: &str,
) -> bool {
    remote.phone_link && answered.and_then(phone_page_link).as_deref() == Some(link)
}

/// A session's post to the owner's ntfy topic or webhook: `text`, the kind of event, as its title,
/// the session's `title` (already cleaned by [`notice_title`]) only when given, and `click`, the
/// phone page's root, only when given. No account, thread id, tool, question or error goes with it.
pub fn remote_notice(
    kind: NoticeKind,
    text: String,
    title: Option<String>,
    click: Option<String>,
) -> RemoteNotice {
    RemoteNotice {
        event: kind.remote_event(),
        account_name: None,
        window: None,
        used_percent: None,
        resets_at: None,
        title: text,
        message: String::new(),
        session_title: title,
        click,
    }
}

/// A thread's title as a notification shows it: hidden characters written out, at most
/// [`MAX_TITLE_CHARS`] characters (the last one `…` when cut); `None` when it has none.
pub fn notice_title(title: &str) -> Option<String> {
    let shown = approval::visible(title);
    if shown.is_empty() {
        return None;
    }
    if shown.chars().count() <= MAX_TITLE_CHARS {
        return Some(shown);
    }
    let mut cut: String = shown.chars().take(MAX_TITLE_CHARS - 1).collect();
    cut.push('…');
    Some(cut)
}

/// The catalog message of `agent`'s name: the words the Sessions page says it with.
pub fn agent_message_id(agent: Agent) -> &'static str {
    match agent {
        Agent::Claude => "sessions.agentClaude",
        Agent::Codex => "sessions.agentCodex",
        Agent::Antigravity => "sessions.agentAntigravity",
    }
}

/// What a click on a thread's notification opens: the Sessions page with the thread open
/// (`oturumlar/<thread id>`), or the Sessions page alone for an id the engine would never make.
pub fn thread_action(thread_id: &str) -> String {
    ThreadId::parse(thread_id)
        .map_or(Destination::Page(PageId::Oturumlar), |thread| {
            Destination::SessionsThread(thread)
        })
        .as_string()
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::sync::{Arc, Mutex};

    use relay_agents::model::{AccessMode, Agent, Item, ItemStatus, NoticeLevel};
    use relay_core::remote_notify::{
        Fetch, RemoteDeps, RemoteNotifier, RemoteRequest, ntfy_request,
    };
    use relay_core::shared::remote_notify::remote_session_choices;
    use relay_core::shared::routes::{intent_hash, sessions_thread};
    use relay_core::shared::session_settings::DEFAULT_SESSION_NOTIFY;
    use relay_core::shared::types::{RemoteNotifyEvents, RemoteNotifyKind, RemoteNotifySettings};
    use relay_i18n::{Args, Locale};

    use super::*;

    const T1: &str = "0f1e2d3c4b5a69788796a5b4c3d2e1f0";
    const T2: &str = "aaaaaaaabbbbbbbbccccccccdddddddd";

    #[derive(Clone)]
    struct TestClock(Arc<Mutex<Instant>>);

    impl TestClock {
        fn new() -> Self {
            Self(Arc::new(Mutex::new(Instant::now())))
        }

        fn advance(&self, by: Duration) {
            *self.0.lock().unwrap() += by;
        }
    }

    impl Clock for TestClock {
        fn now(&self) -> Instant {
            *self.0.lock().unwrap()
        }
    }

    /// The app's side, recorded: what was posted here and to the owner's ntfy topic or webhook,
    /// the switches and what is in view.
    struct Recorder {
        posted: RefCell<Vec<(String, String, String)>>,
        choices: RefCell<SessionNotifyChoices>,
        in_view: RefCell<Option<String>>,
        /// The saved `remoteNotify` group; `None` as in a registry without one.
        remote: RefCell<Option<RemoteNotifySettings>>,
        remote_posted: RefCell<Vec<RemoteNotice>>,
        /// The threads the engine keeps from phones now.
        kept: RefCell<HashSet<String>>,
        /// The thread each remote post was about.
        remote_threads: RefCell<Vec<String>>,
        /// "Show session titles in notifications".
        titles: RefCell<bool>,
        /// The tailnet name the phone server answers.
        phone_name: RefCell<Option<String>>,
    }

    impl Recorder {
        fn new() -> Self {
            Self {
                posted: RefCell::new(Vec::new()),
                choices: RefCell::new(DEFAULT_SESSION_NOTIFY),
                in_view: RefCell::new(None),
                remote: RefCell::new(None),
                remote_posted: RefCell::new(Vec::new()),
                kept: RefCell::new(HashSet::new()),
                remote_threads: RefCell::new(Vec::new()),
                titles: RefCell::new(true),
                phone_name: RefCell::new(None),
            }
        }

        fn take(&self) -> Vec<(String, String, String)> {
            std::mem::take(&mut *self.posted.borrow_mut())
        }

        fn take_remote(&self) -> Vec<RemoteNotice> {
            std::mem::take(&mut *self.remote_posted.borrow_mut())
        }

        /// Every local switch off, so what is posted remotely is seen alone.
        fn local_off(&self) {
            *self.choices.borrow_mut() = SessionNotifyChoices {
                approval: false,
                answer: false,
                failure: false,
                finished: false,
            };
        }
    }

    impl NoticeHost for Recorder {
        fn choices(&self) -> SessionNotifyChoices {
            *self.choices.borrow()
        }

        fn notification_titles(&self) -> bool {
            *self.titles.borrow()
        }

        fn agent_name(&self, agent: Agent) -> String {
            relay_i18n::translate(Locale::En, agent_message_id(agent), &Args::new())
        }

        fn phone_name(&self) -> Option<String> {
            self.phone_name.borrow().clone()
        }

        fn in_view(&self, thread_id: &str) -> bool {
            self.in_view.borrow().as_deref() == Some(thread_id)
        }

        fn kind_text(&self, kind: NoticeKind) -> String {
            relay_i18n::translate(Locale::En, kind.message_id(), &Args::new())
        }

        fn untitled(&self) -> String {
            relay_i18n::translate(Locale::En, "sessions.untitled", &Args::new())
        }

        fn post(&self, title: String, body: String, action: String) {
            self.posted.borrow_mut().push((title, body, action));
        }

        fn remote(&self) -> RemoteSessionChoices {
            remote_session_choices(self.remote.borrow().as_ref())
        }

        fn remote_text(&self, kind: NoticeKind) -> String {
            relay_i18n::translate(Locale::En, kind.remote_message_id(), &Args::new())
        }

        fn kept_from_phones(&self, thread_id: &str) -> bool {
            self.kept.borrow().contains(thread_id)
        }

        fn post_remote(&self, notice: RemoteNotice, thread_id: &str) {
            self.remote_posted.borrow_mut().push(notice);
            self.remote_threads.borrow_mut().push(thread_id.to_owned());
        }
    }

    fn thread(id: &str, title: &str, state: ThreadState, turn: i64) -> Thread {
        Thread {
            id: id.to_owned(),
            project_id: "p".to_owned(),
            agent: Agent::Codex,
            account_id: None,
            account_name: None,
            native_id: None,
            title: title.to_owned(),
            model: None,
            effort: None,
            access: AccessMode::Ask,
            state,
            unread: false,
            pinned: false,
            archived: false,
            error: None,
            turn,
            created_at: 1,
            updated_at: 1,
            not_for_phones: false,
            background_commands: 0,
            continue_at: None,
            worktree: None,
            restore: None,
            parent_id: None,
        }
    }

    fn env(op: Op) -> Envelope {
        Envelope {
            epoch: "e".to_owned(),
            seq: 1,
            prev: 0,
            op,
        }
    }

    fn upsert(id: &str, title: &str, state: ThreadState, turn: i64) -> Envelope {
        env(Op::ThreadUpsert {
            thread: thread(id, title, state, turn),
        })
    }

    fn stopped_notice(thread_id: &str) -> Envelope {
        env(Op::ItemUpsert {
            item: Item {
                id: "n".to_owned(),
                thread_id: thread_id.to_owned(),
                seq: 9,
                turn: 1,
                status: ItemStatus::Completed,
                kind: ItemKind::Notice {
                    level: NoticeLevel::Info,
                    code: "stopped".to_owned(),
                    text: "Turn stopped.".to_owned(),
                },
                created_at: 1,
                updated_at: 1,
            },
        })
    }

    fn notices() -> (SessionNotices<TestClock>, TestClock, Recorder) {
        let clock = TestClock::new();
        let mut notices = SessionNotices::new(clock.clone());
        notices.seed(&[thread(T1, "Fix the build", ThreadState::Idle, 0)]);
        (notices, clock, Recorder::new())
    }

    fn post(title: &str, body: &str, id: &str) -> (String, String, String) {
        (title.to_owned(), body.to_owned(), format!("oturumlar/{id}"))
    }

    #[test]
    fn each_kind_says_the_title_and_the_kind_only_and_opens_the_thread() {
        let (mut notices, clock, host) = notices();
        host.choices.borrow_mut().finished = true;
        let running = upsert(T1, "Fix the build", ThreadState::Running, 1);
        notices.observe(
            &host,
            &[
                running.clone(),
                upsert(T1, "Fix the build", ThreadState::WaitingApproval, 1),
                running.clone(),
                upsert(T1, "Fix the build", ThreadState::WaitingInput, 1),
                running.clone(),
                upsert(T1, "Fix the build", ThreadState::Idle, 1),
                upsert(T1, "Fix the build", ThreadState::Running, 2),
                upsert(T1, "Fix the build", ThreadState::Failed, 2),
            ],
        );
        assert_eq!(
            host.take(),
            vec![
                post("Fix the build", "Needs approval", T1),
                post("Fix the build", "Needs an answer", T1),
                post("Fix the build", "The agent finished", T1),
                post("Fix the build", "Failed", T1),
            ]
        );
        // The thread fails again on a later turn: a new failure, once the time is up.
        clock.advance(RAISE_EVERY);
        notices.observe(
            &host,
            &[
                upsert(T1, "Fix the build", ThreadState::Failed, 3),
                upsert(T1, "Fix the build", ThreadState::Failed, 3),
            ],
        );
        assert_eq!(host.take(), vec![post("Fix the build", "Failed", T1)]);
    }

    #[test]
    fn a_sub_session_says_only_that_it_waits_for_the_owner() {
        let (mut notices, _clock, host) = notices();
        host.choices.borrow_mut().finished = true;
        let sub = |state: ThreadState, turn: i64| {
            let mut thread = thread(T1, "Cart summary", state, turn);
            thread.parent_id = Some(T2.to_owned());
            env(Op::ThreadUpsert { thread })
        };
        notices.observe(
            &host,
            &[
                sub(ThreadState::Running, 1),
                sub(ThreadState::WaitingApproval, 1),
                sub(ThreadState::Running, 1),
                sub(ThreadState::Idle, 1),
                sub(ThreadState::Running, 2),
                sub(ThreadState::Failed, 2),
            ],
        );
        assert_eq!(
            host.take(),
            vec![post("Cart summary", "Needs approval", T1)]
        );
    }

    #[test]
    fn the_click_shows_the_main_window_at_the_thread_s_address() {
        let action = thread_action(T1);
        assert_eq!(action, format!("oturumlar/{T1}"));
        // As the main window's `open_page` turns it into its address, and the page reads it.
        let hash = intent_hash(Destination::parse(&action).unwrap(), None);
        assert_eq!(hash, format!("#/oturumlar/{T1}"));
        assert_eq!(sessions_thread(&hash).unwrap().as_str(), T1);
        assert_eq!(thread_action("demo-thread"), "oturumlar");
    }

    #[test]
    fn the_title_is_cut_and_its_hidden_characters_written_out() {
        let long = "a".repeat(200);
        let cut = notice_title(&long).unwrap();
        assert_eq!(cut.chars().count(), MAX_TITLE_CHARS);
        assert!(cut.ends_with('…'));
        assert_eq!(notice_title(&"b".repeat(80)).unwrap(), "b".repeat(80));
        let sneaky = notice_title("Pay \u{202e}gnp.exe").unwrap();
        assert!(!sneaky.contains('\u{202e}'), "{sneaky}");
        assert_eq!(sneaky, approval::visible("Pay \u{202e}gnp.exe"));
        assert_eq!(notice_title(""), None);

        let (mut notices, _clock, host) = notices();
        notices.observe(
            &host,
            &[
                upsert(T2, "", ThreadState::Running, 1),
                upsert(T2, "", ThreadState::WaitingApproval, 1),
            ],
        );
        assert_eq!(
            host.take(),
            vec![post("Untitled session", "Needs approval", T2)]
        );
    }

    #[test]
    fn one_per_thread_and_kind_every_ten_seconds() {
        let (mut notices, clock, host) = notices();
        let waiting = |id: &str| upsert(id, "T", ThreadState::WaitingApproval, 1);
        let running = |id: &str| upsert(id, "T", ThreadState::Running, 1);
        notices.observe(&host, &[running(T1), waiting(T1), running(T1), waiting(T1)]);
        // Another thread, and another kind of the same thread, are not held back.
        notices.observe(
            &host,
            &[
                running(T2),
                waiting(T2),
                upsert(T1, "T", ThreadState::WaitingInput, 1),
            ],
        );
        assert_eq!(
            host.take(),
            vec![
                post("T", "Needs approval", T1),
                post("T", "Needs approval", T2),
                post("T", "Needs an answer", T1),
            ]
        );
        clock.advance(RAISE_EVERY - Duration::from_millis(1));
        notices.observe(&host, &[running(T1), waiting(T1)]);
        assert!(host.take().is_empty());
        clock.advance(Duration::from_millis(1));
        notices.observe(&host, &[running(T1), waiting(T1)]);
        assert_eq!(host.take(), vec![post("T", "Needs approval", T1)]);
    }

    #[test]
    fn none_while_the_front_window_has_the_thread_in_view() {
        let (mut notices, _clock, host) = notices();
        *host.in_view.borrow_mut() = Some(T1.to_owned());
        notices.observe(
            &host,
            &[
                upsert(T1, "T", ThreadState::Running, 1),
                upsert(T1, "T", ThreadState::WaitingApproval, 1),
                upsert(T2, "U", ThreadState::Running, 1),
                upsert(T2, "U", ThreadState::WaitingApproval, 1),
            ],
        );
        // Another thread is raised; one held back while in view does not count against later.
        assert_eq!(host.take(), vec![post("U", "Needs approval", T2)]);
        *host.in_view.borrow_mut() = None;
        notices.observe(
            &host,
            &[
                upsert(T1, "T", ThreadState::Running, 1),
                upsert(T1, "T", ThreadState::WaitingApproval, 1),
            ],
        );
        assert_eq!(host.take(), vec![post("T", "Needs approval", T1)]);
    }

    #[test]
    fn the_four_switches_decide_with_finished_off_by_default() {
        let all = [
            (ThreadState::WaitingApproval, NoticeKind::Approval),
            (ThreadState::WaitingInput, NoticeKind::Answer),
            (ThreadState::Failed, NoticeKind::Failure),
            (ThreadState::Idle, NoticeKind::Finished),
        ];
        for (state, kind) in all {
            for on in [false, true] {
                let (mut notices, _clock, host) = notices();
                {
                    let mut choices = host.choices.borrow_mut();
                    match kind {
                        NoticeKind::Approval => choices.approval = on,
                        NoticeKind::Answer => choices.answer = on,
                        NoticeKind::Failure => choices.failure = on,
                        NoticeKind::Finished => choices.finished = on,
                    }
                }
                notices.observe(
                    &host,
                    &[
                        upsert(T1, "T", ThreadState::Running, 1),
                        upsert(T1, "T", state, 1),
                    ],
                );
                assert_eq!(host.take().len(), usize::from(on), "{kind:?} {on}");
            }
        }
        // As the settings read without a choice: finished is off, the others on.
        assert!(!NoticeKind::Finished.allowed(DEFAULT_SESSION_NOTIFY));
        for kind in [
            NoticeKind::Approval,
            NoticeKind::Answer,
            NoticeKind::Failure,
        ] {
            assert!(kind.allowed(DEFAULT_SESSION_NOTIFY));
        }
        // The switches are read when a notification is raised, not once.
        let (mut notices, clock, host) = notices();
        host.choices.borrow_mut().approval = false;
        notices.observe(
            &host,
            &[
                upsert(T1, "T", ThreadState::Running, 1),
                upsert(T1, "T", ThreadState::WaitingApproval, 1),
            ],
        );
        host.choices.borrow_mut().approval = true;
        clock.advance(RAISE_EVERY);
        notices.observe(
            &host,
            &[
                upsert(T1, "T", ThreadState::Running, 1),
                upsert(T1, "T", ThreadState::WaitingApproval, 1),
            ],
        );
        assert_eq!(host.take(), vec![post("T", "Needs approval", T1)]);
    }

    #[test]
    fn a_stopped_turn_and_a_queued_thread_put_back_are_no_finish() {
        let (mut notices, _clock, host) = notices();
        host.choices.borrow_mut().finished = true;
        notices.observe(
            &host,
            &[
                upsert(T1, "T", ThreadState::Running, 1),
                stopped_notice(T1),
                upsert(T1, "T", ThreadState::Idle, 1),
                upsert(T1, "T", ThreadState::Queued, 1),
                upsert(T1, "T", ThreadState::Idle, 1),
            ],
        );
        assert!(host.take().is_empty());
        // The next turn that completes is a finish again.
        notices.observe(
            &host,
            &[
                upsert(T1, "T", ThreadState::Running, 2),
                upsert(T1, "T", ThreadState::Idle, 2),
            ],
        );
        assert_eq!(host.take(), vec![post("T", "The agent finished", T1)]);
    }

    #[test]
    fn none_for_a_removed_thread() {
        let (mut notices, _clock, host) = notices();
        notices.observe(
            &host,
            &[
                upsert(T1, "T", ThreadState::Running, 1),
                env(Op::ThreadRemove { id: T1.to_owned() }),
                upsert(T1, "T", ThreadState::WaitingApproval, 1),
                upsert(T1, "T", ThreadState::Failed, 1),
            ],
        );
        assert!(host.take().is_empty());
        notices.resync(&host, &[thread(T1, "T", ThreadState::Failed, 2)]);
        assert!(host.take().is_empty());
    }

    #[test]
    fn a_resync_raises_what_the_difference_calls_for_but_never_a_finish() {
        let (mut notices, _clock, host) = notices();
        host.choices.borrow_mut().finished = true;
        notices.seed(&[
            thread(T1, "T", ThreadState::Running, 1),
            thread(T2, "U", ThreadState::Running, 1),
        ]);
        // Missed on the stream: T1 waits for an approval, T2 finished, a new thread failed.
        let t3 = "33333333333333333333333333333333";
        notices.resync(
            &host,
            &[
                thread(T1, "T", ThreadState::WaitingApproval, 1),
                thread(T2, "U", ThreadState::Idle, 1),
                thread(t3, "V", ThreadState::Failed, 1),
            ],
        );
        assert_eq!(
            host.take(),
            vec![post("T", "Needs approval", T1), post("V", "Failed", t3),]
        );
        // The same snapshot again raises nothing; what the stream says next goes on from it.
        notices.resync(
            &host,
            &[
                thread(T1, "T", ThreadState::WaitingApproval, 1),
                thread(T2, "U", ThreadState::Idle, 1),
                thread(t3, "V", ThreadState::Failed, 1),
            ],
        );
        assert!(host.take().is_empty());
        notices.observe(&host, &[upsert(T2, "U", ThreadState::WaitingInput, 2)]);
        assert_eq!(host.take(), vec![post("U", "Needs an answer", T2)]);
        // A thread the snapshot no longer holds was removed.
        notices.resync(&host, &[thread(T1, "T", ThreadState::WaitingApproval, 1)]);
        notices.observe(&host, &[upsert(T2, "U", ThreadState::Failed, 3)]);
        assert!(host.take().is_empty());
    }

    #[test]
    fn the_seed_raises_nothing() {
        let clock = TestClock::new();
        let host = Recorder::new();
        let mut notices = SessionNotices::new(clock);
        notices.seed(&[thread(T1, "T", ThreadState::Failed, 4)]);
        notices.observe(&host, &[upsert(T1, "T", ThreadState::Failed, 4)]);
        assert!(host.take().is_empty());
    }

    const NTFY: &str = "https://ntfy.sh/relay-demo";

    /// A saved `remoteNotify` group with a URL, the sessions' events as given and the projects
    /// whose posts carry the session's title.
    fn remote_group(
        url: Option<&str>,
        events: SessionNotifyChoices,
        title_projects: &[&str],
    ) -> RemoteNotifySettings {
        RemoteNotifySettings {
            url: url.map(str::to_owned),
            kind: RemoteNotifyKind::Ntfy,
            events: RemoteNotifyEvents {
                limit: true,
                reset: true,
                auto_switch: true,
                sign_in: true,
                session_approval: Some(events.approval),
                session_answer: Some(events.answer),
                session_failure: Some(events.failure),
                session_finished: Some(events.finished),
            },
            session_title_projects: (!title_projects.is_empty())
                .then(|| title_projects.iter().map(|id| (*id).to_owned()).collect()),
            phone_link: None,
        }
    }

    const ALL_ON: SessionNotifyChoices = SessionNotifyChoices {
        approval: true,
        answer: true,
        failure: true,
        finished: true,
    };

    /// What a recorded post says: its event, its title and the session's title.
    fn said(notices: &[RemoteNotice]) -> Vec<(RemoteEventName, String, Option<String>)> {
        notices
            .iter()
            .map(|n| {
                assert_eq!(n.account_name, None);
                assert_eq!(n.message, "");
                (n.event, n.title.clone(), n.session_title.clone())
            })
            .collect()
    }

    /// Each of the four moments, once, on T1.
    fn every_kind() -> Vec<Envelope> {
        let running = upsert(T1, "Fix the build", ThreadState::Running, 1);
        vec![
            running.clone(),
            upsert(T1, "Fix the build", ThreadState::WaitingApproval, 1),
            running.clone(),
            upsert(T1, "Fix the build", ThreadState::WaitingInput, 1),
            running.clone(),
            upsert(T1, "Fix the build", ThreadState::Idle, 1),
            upsert(T1, "Fix the build", ThreadState::Running, 2),
            upsert(T1, "Fix the build", ThreadState::Failed, 2),
        ]
    }

    #[test]
    fn each_event_goes_out_once_saying_only_its_kind_when_its_remote_switch_is_on() {
        let (mut notices, clock, host) = notices();
        // The local switches are off: the remote ones decide on their own.
        host.local_off();
        *host.remote.borrow_mut() = Some(remote_group(Some(NTFY), ALL_ON, &[]));
        notices.observe(&host, &every_kind());
        assert!(host.take().is_empty());
        assert_eq!(
            said(&host.take_remote()),
            vec![
                (
                    RemoteEventName::SessionApproval,
                    "A session needs your approval".to_owned(),
                    None
                ),
                (
                    RemoteEventName::SessionQuestion,
                    "A session asked a question".to_owned(),
                    None
                ),
                (
                    RemoteEventName::SessionFinished,
                    "A session’s turn finished".to_owned(),
                    None
                ),
                (
                    RemoteEventName::SessionFailed,
                    "A session’s turn failed".to_owned(),
                    None
                ),
            ]
        );
        // The same rate limit as the local notification: the same moments again within it post
        // nothing, after it they post again.
        notices.observe(&host, &every_kind());
        assert!(host.take_remote().is_empty());
        clock.advance(RAISE_EVERY);
        notices.observe(&host, &every_kind());
        assert_eq!(host.take_remote().len(), 4);
        // Both on: one local notification and one post per moment, under one rate limit.
        *host.choices.borrow_mut() = ALL_ON;
        clock.advance(RAISE_EVERY);
        notices.observe(&host, &every_kind());
        assert_eq!(host.take().len(), 4);
        assert_eq!(host.take_remote().len(), 4);
    }

    #[test]
    fn each_remote_switch_decides_alone_and_nothing_goes_out_when_off_or_without_a_url() {
        let only = |kind: NoticeKind| SessionNotifyChoices {
            approval: kind == NoticeKind::Approval,
            answer: kind == NoticeKind::Answer,
            failure: kind == NoticeKind::Failure,
            finished: kind == NoticeKind::Finished,
        };
        for kind in [
            NoticeKind::Approval,
            NoticeKind::Answer,
            NoticeKind::Failure,
            NoticeKind::Finished,
        ] {
            let (mut notices, _clock, host) = notices();
            *host.remote.borrow_mut() = Some(remote_group(Some(NTFY), only(kind), &[]));
            notices.observe(&host, &every_kind());
            let posted = host.take_remote();
            assert_eq!(posted.len(), 1, "{kind:?}");
            assert_eq!(posted[0].event, kind.remote_event());
        }
        let off = SessionNotifyChoices {
            approval: false,
            answer: false,
            failure: false,
            finished: false,
        };
        let old_registry: RemoteNotifySettings = serde_json::from_value(serde_json::json!({
            "url": NTFY,
            "kind": "ntfy",
            "events": { "limit": true, "reset": true, "autoSwitch": true, "signIn": true }
        }))
        .unwrap();
        for group in [
            None,
            Some(remote_group(Some(NTFY), off, &["p"])),
            Some(remote_group(None, ALL_ON, &["p"])),
            Some(remote_group(
                Some("http://example.com/relay"),
                ALL_ON,
                &["p"],
            )),
            Some(old_registry),
        ] {
            let (mut notices, _clock, host) = notices();
            *host.remote.borrow_mut() = group.clone();
            notices.observe(&host, &every_kind());
            assert!(host.take_remote().is_empty(), "{group:?}");
            // The local notifications go on as before.
            assert_eq!(host.take().len(), 3, "{group:?}");
        }
    }

    #[test]
    fn nothing_goes_out_while_the_owner_looks_at_that_session() {
        let (mut notices, _clock, host) = notices();
        *host.remote.borrow_mut() = Some(remote_group(Some(NTFY), ALL_ON, &[]));
        *host.in_view.borrow_mut() = Some(T1.to_owned());
        notices.observe(
            &host,
            &[
                upsert(T1, "T", ThreadState::Running, 1),
                upsert(T1, "T", ThreadState::WaitingApproval, 1),
                upsert(T2, "U", ThreadState::Running, 1),
                upsert(T2, "U", ThreadState::WaitingApproval, 1),
            ],
        );
        // Only the session not in view.
        assert_eq!(host.take_remote().len(), 1);
        *host.in_view.borrow_mut() = None;
        notices.observe(
            &host,
            &[
                upsert(T1, "T", ThreadState::Running, 1),
                upsert(T1, "T", ThreadState::WaitingApproval, 1),
            ],
        );
        assert_eq!(host.take_remote().len(), 1);
    }

    #[test]
    fn the_session_s_title_goes_only_for_a_project_that_has_it_on_and_cleaned() {
        let sneaky = format!("Pay \u{202e}gnp.exe {}", "a".repeat(200));
        let waiting = |title: &str| {
            [
                upsert(T1, title, ThreadState::Running, 1),
                upsert(T1, title, ThreadState::WaitingApproval, 1),
            ]
        };
        let posted = |title: &str, projects: &[&str]| {
            let (mut notices, _clock, host) = notices();
            *host.remote.borrow_mut() = Some(remote_group(Some(NTFY), ALL_ON, projects));
            notices.observe(&host, &waiting(title));
            host.take_remote()
        };
        // The thread's project ("p") listed: its title, cleaned and cut as a local title is.
        let listed = posted(&sneaky, &["other", "p"]);
        let title = listed[0].session_title.clone().unwrap();
        assert_eq!(Some(title.clone()), notice_title(&sneaky));
        assert!(!title.contains('\u{202e}'), "{title}");
        assert_eq!(title.chars().count(), MAX_TITLE_CHARS);
        assert_eq!(listed[0].title, "A session needs your approval");
        // A session with no title yet: the kind alone, never "Untitled session".
        assert_eq!(posted("", &["p"])[0].session_title, None);
        // Only another project listed (one removed from the engine, say): the kind alone.
        assert_eq!(posted("Fix the build", &["gone"])[0].session_title, None);
        assert_eq!(posted("Fix the build", &[])[0].session_title, None);
    }

    #[test]
    fn a_session_kept_from_phones_never_sends_its_title_even_in_a_listed_project() {
        let kept = |state: ThreadState| {
            env(Op::ThreadUpsert {
                thread: Thread {
                    not_for_phones: true,
                    ..thread(T1, "Payroll export", state, 1)
                },
            })
        };
        let (mut notices, _clock, host) = notices();
        *host.remote.borrow_mut() = Some(remote_group(Some(NTFY), ALL_ON, &["p"]));
        host.kept.borrow_mut().insert(T1.to_owned());
        notices.observe(
            &host,
            &[
                kept(ThreadState::Running),
                kept(ThreadState::WaitingApproval),
            ],
        );
        // The post still goes out, with the kind of event alone.
        assert_eq!(
            said(&host.take_remote()),
            vec![(
                RemoteEventName::SessionApproval,
                "A session needs your approval".to_owned(),
                None
            )]
        );
        // The local notification on this Mac keeps the title.
        assert_eq!(
            host.take(),
            vec![post("Payroll export", "Needs approval", T1)]
        );
        // Another session of the same project, not kept from phones, still sends its title.
        notices.observe(
            &host,
            &[
                upsert(T2, "Fix the build", ThreadState::Running, 1),
                upsert(T2, "Fix the build", ThreadState::WaitingApproval, 1),
            ],
        );
        assert_eq!(
            host.take_remote()[0].session_title.as_deref(),
            Some("Fix the build")
        );
        assert_eq!(*host.remote_threads.borrow(), [T1, T2]);
    }

    /// Whether a session is kept from phones is read from the engine when the post is built, not
    /// from the event that raised it: an event queued before the owner kept the session from
    /// phones sends no title, and one queued before the owner showed it again sends it.
    #[test]
    fn a_post_asks_the_engine_whether_the_session_is_kept_from_phones_now() {
        let (mut notices, clock, host) = notices();
        *host.remote.borrow_mut() = Some(remote_group(Some(NTFY), ALL_ON, &["p"]));
        // The events still say it is shown on phones; the engine keeps it from them now.
        host.kept.borrow_mut().insert(T1.to_owned());
        notices.observe(
            &host,
            &[
                upsert(T1, "Payroll export", ThreadState::Running, 1),
                upsert(T1, "Payroll export", ThreadState::WaitingApproval, 1),
            ],
        );
        assert_eq!(host.take_remote()[0].session_title, None);

        // Shown on phones again since an event that still says kept.
        host.kept.borrow_mut().clear();
        clock.advance(RAISE_EVERY);
        let kept = |state: ThreadState| {
            env(Op::ThreadUpsert {
                thread: Thread {
                    not_for_phones: true,
                    ..thread(T1, "Payroll export", state, 2)
                },
            })
        };
        notices.observe(
            &host,
            &[
                kept(ThreadState::Running),
                kept(ThreadState::WaitingApproval),
            ],
        );
        assert_eq!(
            host.take_remote()[0].session_title.as_deref(),
            Some("Payroll export")
        );
    }

    #[test]
    fn a_post_goes_through_the_ntfy_sender_in_the_app_s_language() {
        // The generic texts exist in every language, and Turkish has its own.
        for kind in [
            NoticeKind::Approval,
            NoticeKind::Answer,
            NoticeKind::Failure,
            NoticeKind::Finished,
        ] {
            let en = relay_i18n::translate(Locale::En, kind.remote_message_id(), &Args::new());
            let tr = relay_i18n::translate(Locale::Tr, kind.remote_message_id(), &Args::new());
            assert!(!en.is_empty() && en != kind.remote_message_id(), "{kind:?}");
            assert!(!tr.is_empty() && tr != en, "{kind:?}");
        }
        // A stand-in fetch: what Relay's ntfy sender would post, recorded, never sent.
        let calls: Arc<Mutex<Vec<(String, RemoteRequest)>>> = Arc::default();
        let fetch: Fetch = Arc::new({
            let calls = Arc::clone(&calls);
            move |req| {
                calls
                    .lock()
                    .unwrap()
                    .push((req.url.to_string(), req.request.clone()));
                Ok(200)
            }
        });
        let group = remote_group(Some(NTFY), ALL_ON, &["p"]);
        let notifier = RemoteNotifier::new(
            RemoteDeps {
                fetch: Some(fetch),
                ..RemoteDeps::new(|| "0.0.0".into())
            },
            move || Some(group.clone()),
        );
        let text = relay_i18n::translate(
            Locale::Tr,
            NoticeKind::Failure.remote_message_id(),
            &Args::new(),
        );
        let notice = remote_notice(
            NoticeKind::Failure,
            text,
            Some("Fix the build".into()),
            None,
        );
        let handle = notifier.notify(notice.clone()).expect("posted");
        handle.join().unwrap();
        let calls = calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        let (url, request) = &calls[0];
        let (headers, body) = (&request.headers, &request.body);
        assert_eq!(url, NTFY);
        assert_eq!(body, "Fix the build");
        // The Turkish kind of event as the title, as ntfy's request is built (RFC 2047 encoded,
        // being outside ASCII), with the event's tags.
        assert_eq!(headers, &ntfy_request(&notice).headers);
        let title = headers.iter().find(|(k, _)| k == "Title").unwrap();
        assert!(title.1.starts_with("=?UTF-8?B?"), "{}", title.1);
        let tags = headers.iter().find(|(k, _)| k == "Tags").unwrap();
        assert_eq!(tags.1, "x,relay");
    }

    #[test]
    fn with_titles_off_a_notification_says_the_agent_and_the_kind_and_nothing_of_the_thread() {
        let (mut notices, clock, host) = notices();
        *host.titles.borrow_mut() = false;
        host.choices.borrow_mut().finished = true;
        notices.observe(&host, &every_kind());
        let posted = host.take();
        assert_eq!(
            posted,
            vec![
                post("Codex", "Needs approval", T1),
                post("Codex", "Needs an answer", T1),
                post("Codex", "The agent finished", T1),
                post("Codex", "Failed", T1),
            ]
        );
        for (title, body, _) in &posted {
            assert!(
                !title.contains("Fix") && !body.contains("Fix"),
                "{title} {body}"
            );
        }
        // A thread without a title yet: the agent's name too, never "Untitled session".
        let claude = |state: ThreadState| {
            env(Op::ThreadUpsert {
                thread: Thread {
                    agent: Agent::Claude,
                    ..thread(T2, "", state, 1)
                },
            })
        };
        notices.observe(
            &host,
            &[
                claude(ThreadState::Running),
                claude(ThreadState::WaitingApproval),
            ],
        );
        assert_eq!(host.take(), vec![post("Claude", "Needs approval", T2)]);
        // On again (the default): the thread's title, as before.
        *host.titles.borrow_mut() = true;
        clock.advance(RAISE_EVERY);
        notices.observe(
            &host,
            &[
                upsert(T1, "Fix the build", ThreadState::Running, 3),
                upsert(T1, "Fix the build", ThreadState::WaitingApproval, 3),
            ],
        );
        assert_eq!(
            host.take(),
            vec![post("Fix the build", "Needs approval", T1)]
        );
    }

    #[test]
    fn the_local_titles_switch_leaves_the_remote_posts_to_their_own_rule() {
        let (mut notices, _clock, host) = notices();
        *host.titles.borrow_mut() = false;
        *host.remote.borrow_mut() = Some(remote_group(Some(NTFY), ALL_ON, &["p"]));
        notices.observe(
            &host,
            &[
                upsert(T1, "Fix the build", ThreadState::Running, 1),
                upsert(T1, "Fix the build", ThreadState::WaitingApproval, 1),
            ],
        );
        assert_eq!(host.take(), vec![post("Codex", "Needs approval", T1)]);
        assert_eq!(
            said(&host.take_remote()),
            vec![(
                RemoteEventName::SessionApproval,
                "A session needs your approval".to_owned(),
                Some("Fix the build".to_owned())
            )]
        );
    }

    #[test]
    fn every_agent_s_name_is_in_every_language() {
        for agent in [Agent::Claude, Agent::Codex, Agent::Antigravity] {
            for locale in [Locale::En, Locale::Tr, Locale::Ja] {
                let name = relay_i18n::translate(locale, agent_message_id(agent), &Args::new());
                assert!(
                    !name.is_empty() && name != agent_message_id(agent),
                    "{agent:?}"
                );
            }
        }
    }

    #[test]
    fn a_post_links_to_the_phone_page_only_when_turned_on_and_the_server_answers_its_name() {
        const NAME: &str = "mac.tail-1234.ts.net";
        let link = |on: Option<bool>, name: Option<&str>| {
            let (mut notices, _clock, host) = notices();
            host.local_off();
            *host.remote.borrow_mut() = Some(RemoteNotifySettings {
                phone_link: on,
                ..remote_group(Some(NTFY), ALL_ON, &[])
            });
            *host.phone_name.borrow_mut() = name.map(str::to_owned);
            notices.observe(&host, &every_kind());
            let posted = host.take_remote();
            assert_eq!(posted.len(), 4);
            let clicks: Vec<Option<String>> = posted.into_iter().map(|n| n.click).collect();
            assert!(clicks.windows(2).all(|w| w[0] == w[1]), "{clicks:?}");
            clicks[0].clone()
        };
        // On, with the name answered: the phone page's root, and nothing of the session.
        let on = link(Some(true), Some(NAME)).expect("a link");
        assert_eq!(on, format!("https://{NAME}/"));
        assert!(!on.contains(T1) && !on.contains("oturumlar"), "{on}");
        // Off (the default), or on without a name answered: no link.
        assert_eq!(link(None, Some(NAME)), None);
        assert_eq!(link(Some(false), Some(NAME)), None);
        assert_eq!(link(Some(true), None), None);
        // A name that is not a plain DNS name never becomes a link.
        for bad in ["evil.example/x?y=1", "a b.ts.net", "", "-x.ts.net", "mac"] {
            assert_eq!(link(Some(true), Some(bad)), None, "{bad}");
        }
        // Without a URL nothing goes out at all, link or not.
        let (mut notices, _clock, host) = notices();
        *host.remote.borrow_mut() = Some(RemoteNotifySettings {
            phone_link: Some(true),
            ..remote_group(None, ALL_ON, &[])
        });
        *host.phone_name.borrow_mut() = Some(NAME.to_owned());
        notices.observe(&host, &every_kind());
        assert!(host.take_remote().is_empty());
    }

    /// A post is queued with the link; before each try the app asks again whether "Link to the
    /// phone page" is on and the phone server answers the name it links to. A retry after the
    /// owner turned the link off, or after the server stopped answering that name, goes without
    /// it; the post itself still goes.
    #[test]
    fn a_retry_after_the_link_was_turned_off_goes_without_it() {
        use relay_core::remote_notify::{LinkCheck, SessionChecks, post_remote_notice_checked};

        const NAME: &str = "mac.tail-1234.ts.net";
        let link = phone_page_link(NAME).unwrap();
        let on = |phone_link: Option<bool>| {
            remote_session_choices(Some(&RemoteNotifySettings {
                phone_link,
                ..remote_group(Some(NTFY), ALL_ON, &[])
            }))
        };
        assert!(link_still_allowed(&on(Some(true)), Some(NAME), &link));
        assert!(!link_still_allowed(&on(Some(false)), Some(NAME), &link));
        assert!(!link_still_allowed(&on(None), Some(NAME), &link));
        assert!(!link_still_allowed(&on(Some(true)), None, &link));
        assert!(!link_still_allowed(
            &on(Some(true)),
            Some("other.tail-1234.ts.net"),
            &link
        ));

        // The settings and the answered name as the app holds them, changed between the tries.
        type Now = (Option<bool>, Option<&'static str>);
        let cases: [Now; 2] = [(Some(false), Some(NAME)), (Some(true), None)];
        for between in cases {
            let now: Arc<Mutex<Now>> = Arc::new(Mutex::new((Some(true), Some(NAME))));
            let check: LinkCheck = Arc::new({
                let now = Arc::clone(&now);
                move |link: &str| {
                    let (phone_link, name) = *now.lock().unwrap();
                    link_still_allowed(&on(phone_link), name, link)
                }
            });
            let calls: Arc<Mutex<Vec<RemoteRequest>>> = Arc::default();
            let fetch: Fetch = Arc::new({
                let calls = Arc::clone(&calls);
                move |req| {
                    let mut calls = calls.lock().unwrap();
                    calls.push(req.request.clone());
                    Ok(if calls.len() == 1 { 503 } else { 200 })
                }
            });
            let deps = RemoteDeps {
                fetch: Some(fetch),
                sleep: Some(Arc::new({
                    let now = Arc::clone(&now);
                    move |_| *now.lock().unwrap() = between
                })),
                ..RemoteDeps::new(|| "0.0.0".into())
            };
            let notice = remote_notice(
                NoticeKind::Approval,
                "A session needs your approval".into(),
                None,
                Some(link.clone()),
            );
            post_remote_notice_checked(
                relay_core::remote_notify::RemoteTarget {
                    url: Some(NTFY),
                    kind: RemoteNotifyKind::Ntfy,
                },
                &notice,
                &deps,
                &SessionChecks {
                    title_allowed: None,
                    link_allowed: Some(check),
                },
            );
            let calls = calls.lock().unwrap();
            assert_eq!(calls.len(), 2, "{between:?}");
            assert_eq!(calls[0].header("Click"), Some(link.as_str()));
            assert_eq!(calls[1].header("Click"), None, "{between:?}");
        }
    }
}
