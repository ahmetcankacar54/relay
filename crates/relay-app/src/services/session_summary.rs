//! The sessions summary the menu bar panel shows: how many sessions wait for the owner, failed,
//! finished unread and work now, and the sessions that wait or failed (the first
//! [`MAX_ROWS`], in the Sessions list's order). The app reads it from the engine as the desktop
//! (`state.get`, archived threads left out) for the panel's `relay:sessions-summary`; the panel
//! never calls the engine itself.
//!
//! [`SummaryWatch`] decides, from the batches the sessions forwarder reads, when the summary may
//! have changed, so the panel is told to read it again (`relay:sessions-summary-changed`). It
//! keeps per thread only what the summary reads of it, as a few numbers.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};

use relay_agents::model::{Agent, Envelope, Op, Project, Thread, ThreadState};
use serde::Serialize;

/// The panel lists at most this many sessions; the rest are counted in `more`.
pub const MAX_ROWS: usize = 5;

/// A session the panel lists: one that waits for the owner or failed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SummaryRow {
    pub thread_id: String,
    pub agent: Agent,
    /// The project's name; empty when the engine has no such project.
    pub project: String,
    /// As the thread has it; the panel words an empty one.
    pub title: String,
    pub state: ThreadState,
    /// The thread's `updatedAt` (Unix ms).
    pub since: i64,
}

/// What the panel shows of the sessions.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionsSummary {
    /// Waiting for an approval or an answer.
    pub waiting: usize,
    /// Failed.
    pub stuck: usize,
    /// Finished (idle or stopped midway) and not read.
    pub unread: usize,
    /// Working or queued.
    pub running: usize,
    /// The waiting and failed sessions, at most [`MAX_ROWS`], in the Sessions list's order.
    pub rows: Vec<SummaryRow>,
    /// How many more waiting and failed sessions there are than `rows` holds.
    pub more: usize,
}

/// Where a thread goes in the summary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Count {
    Waiting,
    Stuck,
    Unread,
    Running,
    None,
}

/// A sub-session counts only while it waits for the owner: the rest of it is part of the session
/// that gave it its work.
fn count_of(thread: &Thread) -> Count {
    if thread.archived {
        return Count::None;
    }
    match thread.state {
        ThreadState::WaitingApproval | ThreadState::WaitingInput => Count::Waiting,
        _ if thread.parent_id.is_some() => Count::None,
        ThreadState::Failed => Count::Stuck,
        ThreadState::Running | ThreadState::Queued => Count::Running,
        ThreadState::Idle | ThreadState::Interrupted if thread.unread => Count::Unread,
        ThreadState::Idle | ThreadState::Interrupted => Count::None,
    }
}

/// The Sessions list's rank of a state (`threadSortPriority` in src/sessions/lib/threads.ts):
/// waiting first, then working, then the rest.
fn sort_priority(state: ThreadState) -> u8 {
    match state {
        ThreadState::WaitingApproval | ThreadState::WaitingInput => 0,
        ThreadState::Running | ThreadState::Queued => 1,
        _ => 2,
    }
}

/// The summary of `threads` (archived ones are left out), with their projects' names.
pub fn summarize(projects: &[Project], threads: &[Thread]) -> SessionsSummary {
    let names: HashMap<&str, &str> = projects
        .iter()
        .map(|project| (project.id.as_str(), project.name.as_str()))
        .collect();
    let mut summary = SessionsSummary::default();
    let mut listed: Vec<&Thread> = Vec::new();
    for thread in threads {
        match count_of(thread) {
            Count::Waiting => summary.waiting += 1,
            Count::Stuck => summary.stuck += 1,
            Count::Unread => summary.unread += 1,
            Count::Running => summary.running += 1,
            Count::None => {}
        }
        if matches!(count_of(thread), Count::Waiting | Count::Stuck) {
            listed.push(thread);
        }
    }
    // As `sortThreads`: by rank, the latest change first, then by id.
    listed.sort_by(|a, b| {
        sort_priority(a.state)
            .cmp(&sort_priority(b.state))
            .then(b.updated_at.cmp(&a.updated_at))
            .then(a.id.cmp(&b.id))
    });
    summary.more = listed.len().saturating_sub(MAX_ROWS);
    summary.rows = listed
        .into_iter()
        .take(MAX_ROWS)
        .map(|thread| SummaryRow {
            thread_id: thread.id.clone(),
            agent: thread.agent,
            project: names
                .get(thread.project_id.as_str())
                .map(|name| (*name).to_owned())
                .unwrap_or_default(),
            title: thread.title.clone(),
            state: thread.state,
            since: thread.updated_at,
        })
        .collect();
    summary
}

fn hash_of(text: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

/// What the summary reads of a thread: its count, and for a listed one what its row shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Read {
    count: Count,
    /// For a listed thread: its state, title, project and `updatedAt` (they order and word its
    /// row); `None` for the others.
    row: Option<(ThreadState, u64, u64, i64)>,
}

impl Read {
    fn of(thread: &Thread) -> Self {
        let count = count_of(thread);
        let row = matches!(count, Count::Waiting | Count::Stuck).then(|| {
            (
                thread.state,
                hash_of(&thread.title),
                hash_of(&thread.project_id),
                thread.updated_at,
            )
        });
        Self { count, row }
    }
}

/// When the summary may have changed: a thread was added or removed, a thread changed what the
/// summary reads of it, a project was renamed or removed, or the stream started again from a
/// snapshot. Item and text changes never change it.
#[derive(Default)]
pub struct SummaryWatch {
    threads: HashMap<String, Read>,
    /// Each project's name, as a hash.
    projects: HashMap<String, u64>,
}

impl SummaryWatch {
    pub fn new() -> Self {
        Self::default()
    }

    /// The threads as they are when the stream starts (archived ones included).
    pub fn seed(&mut self, threads: &[Thread]) {
        self.threads = threads
            .iter()
            .map(|thread| (thread.id.clone(), Read::of(thread)))
            .collect();
    }

    /// Operations of the stream, in order; true when the panel should read the summary again.
    pub fn observe(&mut self, batch: &[Envelope]) -> bool {
        let mut changed = false;
        for envelope in batch {
            match &envelope.op {
                Op::ThreadUpsert { thread } => {
                    let now = Read::of(thread);
                    if self.threads.insert(thread.id.clone(), now) != Some(now) {
                        changed = true;
                    }
                }
                Op::ThreadRemove { id } => {
                    self.threads.remove(id);
                    changed = true;
                }
                Op::ProjectUpsert { project } => {
                    let name = hash_of(&project.name);
                    // A project seen first is new: no thread of it was listed under its name.
                    if let Some(before) = self.projects.insert(project.id.clone(), name)
                        && before != name
                    {
                        changed = true;
                    }
                }
                Op::ProjectRemove { id } => {
                    self.projects.remove(id);
                    changed = true;
                }
                _ => {}
            }
        }
        changed
    }

    /// After a resync: `threads` is a fresh snapshot (archived threads included). The panel is
    /// always told: what changed while the stream fell behind is not known.
    pub fn resync(&mut self, threads: &[Thread]) -> bool {
        self.seed(threads);
        self.projects.clear();
        true
    }
}

#[cfg(test)]
mod tests {
    use relay_agents::model::{AccessMode, AppendField, Item, ItemKind, ItemStatus};

    use super::*;

    const T1: &str = "0f1e2d3c4b5a69788796a5b4c3d2e1f0";
    const T2: &str = "aaaaaaaabbbbbbbbccccccccdddddddd";
    const T3: &str = "1111111122222222333333334444444a";

    fn thread(id: &str, state: ThreadState, updated_at: i64) -> Thread {
        Thread {
            id: id.to_owned(),
            project_id: "p1".to_owned(),
            agent: Agent::Codex,
            account_id: None,
            account_name: None,
            native_id: None,
            title: format!("Thread {id}"),
            model: None,
            effort: None,
            access: AccessMode::Ask,
            state,
            unread: false,
            pinned: false,
            archived: false,
            error: None,
            turn: 1,
            created_at: 1,
            updated_at,
            not_for_phones: false,
            background_commands: 0,
            continue_at: None,
            worktree: None,
            restore: None,
            parent_id: None,
        }
    }

    fn project(id: &str, name: &str) -> Project {
        Project {
            id: id.to_owned(),
            path: format!("/Users/demo/{name}"),
            name: name.to_owned(),
            phone: false,
            created_at: 1,
            missing: false,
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

    fn upsert(thread: Thread) -> Envelope {
        env(Op::ThreadUpsert { thread })
    }

    fn with(mut thread: Thread, change: impl FnOnce(&mut Thread)) -> Thread {
        change(&mut thread);
        thread
    }

    #[test]
    fn each_state_is_counted_where_the_panel_says_it() {
        let threads = vec![
            thread("a1", ThreadState::WaitingApproval, 10),
            thread("a2", ThreadState::WaitingInput, 10),
            thread("a3", ThreadState::Failed, 10),
            thread("a4", ThreadState::Running, 10),
            thread("a5", ThreadState::Queued, 10),
            with(thread("a6", ThreadState::Idle, 10), |t| t.unread = true),
            with(thread("a7", ThreadState::Interrupted, 10), |t| {
                t.unread = true
            }),
            thread("a8", ThreadState::Idle, 10),
            thread("a9", ThreadState::Interrupted, 10),
        ];
        let summary = summarize(&[], &threads);
        assert_eq!(
            (
                summary.waiting,
                summary.stuck,
                summary.unread,
                summary.running
            ),
            (2, 1, 2, 2)
        );
        assert_eq!(summary.rows.len(), 3);
        assert_eq!(summary.more, 0);
    }

    #[test]
    fn a_sub_session_counts_only_while_it_waits_for_the_owner() {
        let threads = [
            ThreadState::WaitingApproval,
            ThreadState::Failed,
            ThreadState::Running,
            ThreadState::Queued,
            ThreadState::Idle,
        ]
        .into_iter()
        .enumerate()
        .map(|(n, state)| {
            with(thread(&format!("t{n}"), state, 1), |t| {
                t.parent_id = Some("parent".to_owned());
                t.unread = true;
            })
        })
        .collect::<Vec<_>>();
        let summary = summarize(&[], &threads);
        assert_eq!(
            (
                summary.waiting,
                summary.stuck,
                summary.unread,
                summary.running
            ),
            (1, 0, 0, 0)
        );
        assert_eq!(summary.rows.len(), 1);
    }

    #[test]
    fn unread_counts_only_a_finished_turn() {
        // Unread while it waits, fails or works: counted there, not as unread.
        let threads = [
            ThreadState::WaitingApproval,
            ThreadState::WaitingInput,
            ThreadState::Failed,
            ThreadState::Running,
            ThreadState::Queued,
        ]
        .into_iter()
        .enumerate()
        .map(|(n, state)| with(thread(&format!("t{n}"), state, 1), |t| t.unread = true))
        .collect::<Vec<_>>();
        let summary = summarize(&[], &threads);
        assert_eq!(summary.unread, 0);
        assert_eq!((summary.waiting, summary.stuck, summary.running), (2, 1, 2));
    }

    #[test]
    fn archived_threads_are_left_out() {
        let threads: Vec<Thread> = [
            ThreadState::WaitingApproval,
            ThreadState::Failed,
            ThreadState::Running,
            ThreadState::Idle,
        ]
        .into_iter()
        .enumerate()
        .map(|(n, state)| {
            with(thread(&format!("t{n}"), state, 1), |t| {
                t.archived = true;
                t.unread = true;
            })
        })
        .collect();
        assert_eq!(summarize(&[], &threads), SessionsSummary::default());
    }

    #[test]
    fn rows_are_the_waiting_and_failed_threads_in_the_sessions_list_order() {
        let threads = vec![
            thread("f-old", ThreadState::Failed, 5),
            thread("w-old", ThreadState::WaitingInput, 5),
            thread("f-new", ThreadState::Failed, 50),
            thread("w-new", ThreadState::WaitingApproval, 50),
            // Same moment: by id.
            thread("w-b", ThreadState::WaitingApproval, 20),
            thread("w-a", ThreadState::WaitingInput, 20),
            thread("run", ThreadState::Running, 99),
        ];
        let summary = summarize(&[project("p1", "relay")], &threads);
        let order: Vec<&str> = summary
            .rows
            .iter()
            .map(|row| row.thread_id.as_str())
            .collect();
        assert_eq!(order, ["w-new", "w-a", "w-b", "w-old", "f-new"]);
        assert_eq!(summary.more, 1);
        let first = &summary.rows[0];
        assert_eq!(
            first,
            &SummaryRow {
                thread_id: "w-new".to_owned(),
                agent: Agent::Codex,
                project: "relay".to_owned(),
                title: "Thread w-new".to_owned(),
                state: ThreadState::WaitingApproval,
                since: 50,
            }
        );
    }

    #[test]
    fn at_most_five_rows_and_the_rest_counted_as_more() {
        let threads: Vec<Thread> = (0..12)
            .map(|n| thread(&format!("t{n:02}"), ThreadState::Failed, n))
            .collect();
        let summary = summarize(&[], &threads);
        assert_eq!(summary.rows.len(), MAX_ROWS);
        assert_eq!(summary.more, 7);
        assert_eq!(summary.stuck, 12);
        // The latest first.
        assert_eq!(summary.rows[0].thread_id, "t11");
        let five: Vec<Thread> = threads.into_iter().take(5).collect();
        let summary = summarize(&[], &five);
        assert_eq!((summary.rows.len(), summary.more), (5, 0));
    }

    #[test]
    fn a_row_names_its_project_and_keeps_an_empty_title() {
        let threads = vec![
            with(thread(T1, ThreadState::WaitingInput, 1), |t| {
                t.title = String::new();
                t.project_id = "p2".to_owned();
                t.agent = Agent::Claude;
            }),
            with(thread(T2, ThreadState::Failed, 1), |t| {
                t.project_id = "gone".to_owned();
            }),
        ];
        let summary = summarize(&[project("p1", "relay"), project("p2", "site")], &threads);
        assert_eq!(summary.rows[0].project, "site");
        assert_eq!(summary.rows[0].title, "");
        assert_eq!(summary.rows[0].agent, Agent::Claude);
        assert_eq!(summary.rows[1].project, "");
    }

    #[test]
    fn the_summary_is_written_as_the_panel_reads_it() {
        let summary = summarize(
            &[project("p1", "relay")],
            &[thread(T1, ThreadState::WaitingApproval, 7)],
        );
        assert_eq!(
            serde_json::to_value(&summary).unwrap(),
            serde_json::json!({
                "waiting": 1,
                "stuck": 0,
                "unread": 0,
                "running": 0,
                "rows": [{
                    "threadId": T1,
                    "agent": "codex",
                    "project": "relay",
                    "title": format!("Thread {T1}"),
                    "state": "waiting-approval",
                    "since": 7,
                }],
                "more": 0,
            })
        );
    }

    fn watch() -> SummaryWatch {
        let mut watch = SummaryWatch::new();
        watch.seed(&[
            thread(T1, ThreadState::Idle, 1),
            thread(T2, ThreadState::Running, 1),
        ]);
        watch.observe(&[env(Op::ProjectUpsert {
            project: project("p1", "relay"),
        })]);
        watch
    }

    #[test]
    fn a_change_the_summary_reads_tells_the_panel() {
        let base = thread(T1, ThreadState::Idle, 1);
        let cases: Vec<(&str, Thread)> = vec![
            (
                "waits",
                with(base.clone(), |t| t.state = ThreadState::WaitingApproval),
            ),
            (
                "fails",
                with(base.clone(), |t| t.state = ThreadState::Failed),
            ),
            (
                "works",
                with(base.clone(), |t| t.state = ThreadState::Running),
            ),
            ("is unread", with(base.clone(), |t| t.unread = true)),
        ];
        for (what, now) in cases {
            let mut watch = watch();
            assert!(watch.observe(&[upsert(now)]), "{what}");
        }
        // A listed thread's title, project, moment and kind of wait are on its row.
        let waiting = with(base.clone(), |t| t.state = ThreadState::WaitingApproval);
        for (what, now) in [
            ("title", with(waiting.clone(), |t| t.title = "New".into())),
            (
                "project",
                with(waiting.clone(), |t| t.project_id = "p2".into()),
            ),
            ("moment", with(waiting.clone(), |t| t.updated_at = 9)),
            (
                "kind of wait",
                with(waiting.clone(), |t| t.state = ThreadState::WaitingInput),
            ),
            ("archived", with(waiting.clone(), |t| t.archived = true)),
        ] {
            let mut watch = watch();
            assert!(watch.observe(&[upsert(waiting.clone())]));
            assert!(watch.observe(&[upsert(now)]), "{what}");
        }
        // Added, removed, a project renamed or removed.
        let mut watch = watch();
        assert!(watch.observe(&[upsert(thread(T3, ThreadState::Idle, 1))]));
        assert!(watch.observe(&[env(Op::ThreadRemove { id: T3.into() })]));
        assert!(watch.observe(&[env(Op::ProjectUpsert {
            project: project("p1", "relay-app"),
        })]));
        assert!(watch.observe(&[env(Op::ProjectRemove { id: "p1".into() })]));
        // A resync always does.
        assert!(watch.resync(&[]));
    }

    #[test]
    fn what_the_summary_does_not_read_tells_nothing() {
        let mut watch = watch();
        let idle = thread(T1, ThreadState::Idle, 1);
        let running = thread(T2, ThreadState::Running, 1);
        // The same thread again, or fields the summary does not read.
        assert!(!watch.observe(&[upsert(idle.clone())]));
        assert!(!watch.observe(&[upsert(with(idle.clone(), |t| {
            t.pinned = true;
            t.turn = 4;
            t.updated_at = 99;
            t.title = "Renamed while not listed".into();
            t.model = Some("o3".into());
        }))]));
        // A working thread's moment and title are on no row.
        assert!(!watch.observe(&[upsert(with(running.clone(), |t| {
            t.updated_at = 50;
            t.title = "Still working".into();
        }))]));
        // A turn's items and text.
        assert!(!watch.observe(&[
            env(Op::ItemUpsert {
                item: Item {
                    id: "i".into(),
                    thread_id: T2.into(),
                    seq: 1,
                    turn: 1,
                    status: ItemStatus::InProgress,
                    kind: ItemKind::Notice {
                        level: relay_agents::model::NoticeLevel::Info,
                        code: "x".into(),
                        text: "x".into(),
                    },
                    created_at: 1,
                    updated_at: 1,
                },
            }),
            env(Op::ItemAppend {
                thread_id: T2.into(),
                item_id: "i".into(),
                field: AppendField::Text,
                chunk: "more".into(),
            }),
            env(Op::ItemRemove {
                thread_id: T2.into(),
                item_id: "i".into(),
            }),
        ]));
        // A project seen for the first time, or again with the same name.
        assert!(!watch.observe(&[env(Op::ProjectUpsert {
            project: project("p2", "site"),
        })]));
        assert!(!watch.observe(&[env(Op::ProjectUpsert {
            project: with_phone(project("p1", "relay")),
        })]));
    }

    fn with_phone(mut project: Project) -> Project {
        project.phone = true;
        project
    }
}
