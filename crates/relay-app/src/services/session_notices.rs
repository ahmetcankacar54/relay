//! System notifications for the sessions, raised by the app from the engine's stream (the page
//! raises none), so they come while the main window is closed: a thread started waiting for an
//! approval or an answer, failed, or finished a turn. Each kind has its switch in Settings →
//! Sessions, read when a notification is about to be raised.
//!
//! A notification says only the thread's title (cut to [`MAX_TITLE_CHARS`], hidden characters
//! written out by [`approval::visible`]) and the kind of event: never a tool's name, a question's
//! text or an error's text, since the system shows it on the lock screen. None is raised for a
//! thread the main window has in view while it is the front window, more than one per thread and
//! kind every [`RAISE_EVERY`], or for a thread that was removed. A click shows the main window on
//! the Sessions page with that thread open (`#/oturumlar/<thread id>`).
//!
//! The forwarder may be told to resync (it fell behind): the notices keep, per thread, the state
//! they last saw, and from a fresh snapshot raise what the difference calls for (a thread now
//! waiting that was not, one that failed). "Finished" is never raised from a snapshot alone.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use relay_agents::approval;
use relay_agents::model::{Envelope, ItemKind, Op, Thread, ThreadState};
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
    /// Whether the main window is the front window and has thread `thread_id` in view.
    fn in_view(&self, thread_id: &str) -> bool;
    /// The words for `kind` ([`NoticeKind::message_id`]), in the app's language.
    fn kind_text(&self, kind: NoticeKind) -> String;
    /// The title of a thread that has none yet.
    fn untitled(&self) -> String;
    /// Shows a notification; a click opens `action` (a destination of `routes.ts`).
    fn post(&self, title: String, body: String, action: String);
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
/// a finished turn can be told; never from a snapshot.
fn change(before: Option<Seen>, thread: &Thread, live: bool) -> Option<NoticeKind> {
    let was = before.map(|seen| seen.state);
    match thread.state {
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
    }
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
        if !kind.allowed(host.choices()) || host.in_view(&thread.id) {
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
        let title = notice_title(&thread.title).unwrap_or_else(|| host.untitled());
        host.post(title, host.kind_text(kind), thread_action(&thread.id));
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
    use relay_core::shared::routes::{intent_hash, sessions_thread};
    use relay_core::shared::session_settings::DEFAULT_SESSION_NOTIFY;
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

    /// The app's side, recorded: what was posted, the switches and what is in view.
    struct Recorder {
        posted: RefCell<Vec<(String, String, String)>>,
        choices: RefCell<SessionNotifyChoices>,
        in_view: RefCell<Option<String>>,
    }

    impl Recorder {
        fn new() -> Self {
            Self {
                posted: RefCell::new(Vec::new()),
                choices: RefCell::new(DEFAULT_SESSION_NOTIFY),
                in_view: RefCell::new(None),
            }
        }

        fn take(&self) -> Vec<(String, String, String)> {
            std::mem::take(&mut *self.posted.borrow_mut())
        }
    }

    impl NoticeHost for Recorder {
        fn choices(&self) -> SessionNotifyChoices {
            *self.choices.borrow()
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
}
