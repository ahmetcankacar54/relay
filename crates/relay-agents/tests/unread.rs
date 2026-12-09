//! The unread mark (B6a): the engine sets it when a turn ends (completed, failed, or stopped by
//! itself) or starts waiting for the owner, unless a subscriber has the thread in focus
//! (`thread.focus`); `thread.update` clears it.
#[path = "support/rights.rs"]
mod rights;

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use relay_agents::api::ApiCode;
use relay_agents::engine::{Engine, Subscription};
use relay_agents::model::{Agent, Caller, Capabilities, Envelope, Model, Op, Thread, ThreadState};
use relay_agents::provider::{Provider, Sink, Stop, TurnEnd, TurnRequest};
use relay_agents::providers::fake::FakeProvider;
use relay_agents::store::Store;
use relay_core::process_lock::LockBy;
use serde_json::{Value, json};
use tempfile::tempdir;

const WAIT: Duration = Duration::from_secs(5);

/// Ends every turn as interrupted by itself, as a CLI that went away does.
struct GoneProvider;

impl Provider for GoneProvider {
    fn capabilities(&self) -> Capabilities {
        let mut caps = FakeProvider::new(Duration::ZERO).capabilities();
        caps.agent = Agent::Codex;
        caps
    }

    fn models(&self, _: Option<&str>) -> Vec<Model> {
        Vec::new()
    }

    fn run_turn(&self, _request: &TurnRequest, _sink: &dyn Sink, _stop: &Stop) -> TurnEnd {
        TurnEnd::Interrupted
    }
}

fn new_engine(dir: &Path) -> Arc<Engine> {
    let store = Store::open(dir, LockBy::Cli).unwrap();
    let mut providers: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
    providers.insert(
        Agent::Claude,
        Arc::new(FakeProvider::new(Duration::from_millis(2))),
    );
    providers.insert(Agent::Codex, Arc::new(GoneProvider));
    rights::allowing(Engine::new(store, providers).unwrap())
}

struct Setup {
    _dir: tempfile::TempDir,
    _project_dir: tempfile::TempDir,
    engine: Arc<Engine>,
    project_id: String,
}

impl Drop for Setup {
    fn drop(&mut self) {
        self.engine.shutdown();
    }
}

fn setup() -> Setup {
    let dir = tempdir().unwrap();
    let project_dir = tempdir().unwrap();
    let engine = new_engine(dir.path());
    engine.set_stop_grace(Duration::from_millis(200));
    let project_id = engine.add_project(project_dir.path()).unwrap().id;
    Setup {
        _dir: dir,
        _project_dir: project_dir,
        engine,
        project_id,
    }
}

impl Setup {
    fn thread(&self, agent: &str) -> String {
        self.engine
            .call(
                &Caller::Desktop,
                "thread.create",
                json!({ "projectId": self.project_id, "agent": agent, "access": "ask" }),
            )
            .unwrap()["thread"]["id"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    fn send(&self, thread_id: &str, text: &str) {
        self.engine
            .call(
                &Caller::Desktop,
                "thread.send",
                json!({ "id": thread_id, "clientMsgId": relay_agents::model::new_id(), "text": text }),
            )
            .unwrap();
    }

    fn get(&self, thread_id: &str) -> Thread {
        self.engine
            .with_store(|store| store.thread(thread_id))
            .unwrap()
            .unwrap()
    }

    fn focus(&self, sub: Option<&Subscription>, thread_id: Option<&str>) -> Result<Value, ApiCode> {
        self.engine
            .call_from(
                &Caller::Desktop,
                sub.map(Subscription::id),
                "thread.focus",
                json!({ "id": thread_id }),
            )
            .map_err(|err| err.code)
    }

    fn mark_read(&self, thread_id: &str) {
        let answer = self
            .engine
            .call(
                &Caller::Desktop,
                "thread.update",
                json!({ "id": thread_id, "unread": false }),
            )
            .unwrap();
        assert_eq!(answer["thread"]["unread"], false);
    }
}

/// Waits on `sub` until thread `thread_id` reaches `state` after its turn `turn` started.
fn wait_state(sub: &Subscription, thread_id: &str, turn: i64, state: ThreadState) -> Thread {
    let deadline = Instant::now() + WAIT;
    let mut seen: Vec<Envelope> = Vec::new();
    loop {
        let left = deadline
            .checked_duration_since(Instant::now())
            .unwrap_or_else(|| panic!("no {state:?} for {thread_id}; saw {seen:#?}"));
        let env = sub.recv_timeout(left).expect("subscription ended");
        if let Op::ThreadUpsert { thread } = &env.op
            && thread.id == thread_id
            && thread.turn == turn
            && thread.state == state
        {
            return thread.clone();
        }
        seen.push(env);
    }
}

#[test]
fn a_completed_failed_or_self_stopped_turn_marks_the_thread_unread() {
    let s = setup();
    let watch = s.engine.subscribe(Caller::Desktop);

    let done = s.thread("claude");
    assert!(!s.get(&done).unread);
    s.send(&done, "say hello");
    let ended = wait_state(&watch, &done, 1, ThreadState::Idle);
    assert!(ended.unread, "the page learns it with the thread");
    assert!(s.get(&done).unread);

    let failed = s.thread("claude");
    s.send(&failed, "fail provider");
    assert!(wait_state(&watch, &failed, 1, ThreadState::Failed).unread);

    let gone = s.thread("codex");
    s.send(&gone, "anything");
    let ended = wait_state(&watch, &gone, 1, ThreadState::Idle);
    assert!(ended.unread, "a turn that stopped by itself marks it");

    // `thread.update` clears it, and sets it by hand.
    s.mark_read(&done);
    assert!(!s.get(&done).unread);
    s.engine
        .call(
            &Caller::Desktop,
            "thread.update",
            json!({ "id": done, "unread": true }),
        )
        .unwrap();
    assert!(s.get(&done).unread);
}

#[test]
fn the_owner_s_stop_leaves_the_mark_alone() {
    let s = setup();
    let watch = s.engine.subscribe(Caller::Desktop);
    let thread = s.thread("claude");
    s.send(&thread, "wait");
    wait_state(&watch, &thread, 1, ThreadState::Running);
    s.engine
        .call(&Caller::Desktop, "thread.stop", json!({ "id": thread }))
        .unwrap();
    assert!(!wait_state(&watch, &thread, 1, ThreadState::Idle).unread);
}

#[test]
fn waiting_for_an_approval_or_an_answer_marks_it() {
    let s = setup();
    let watch = s.engine.subscribe(Caller::Desktop);

    let approval = s.thread("claude");
    s.send(&approval, "ask Bash");
    assert!(wait_state(&watch, &approval, 1, ThreadState::WaitingApproval).unread);

    let question = s.thread("claude");
    s.send(&question, "question Which one?");
    assert!(wait_state(&watch, &question, 1, ThreadState::WaitingInput).unread);
}

#[test]
fn nothing_is_marked_while_a_subscriber_has_the_thread_in_focus() {
    let s = setup();
    let watch = s.engine.subscribe(Caller::Desktop);
    let page = s.engine.subscribe(Caller::Desktop);
    let thread = s.thread("claude");

    assert_eq!(s.focus(Some(&page), Some(&thread)), Ok(json!({})));
    assert!(s.engine.in_focus(&thread));
    s.send(&thread, "say one");
    assert!(!wait_state(&watch, &thread, 1, ThreadState::Idle).unread);
    s.send(&thread, "ask Bash");
    assert!(!wait_state(&watch, &thread, 2, ThreadState::WaitingApproval).unread);
    s.engine
        .call(&Caller::Desktop, "thread.stop", json!({ "id": thread }))
        .unwrap();
    wait_state(&watch, &thread, 2, ThreadState::Idle);

    // Out of view: marked again.
    assert_eq!(s.focus(Some(&page), None), Ok(json!({})));
    assert!(!s.engine.in_focus(&thread));
    s.send(&thread, "say two");
    assert!(wait_state(&watch, &thread, 3, ThreadState::Idle).unread);
    s.mark_read(&thread);

    // In view again, and then the subscriber ends: its focus goes with it.
    s.focus(Some(&page), Some(&thread)).unwrap();
    s.send(&thread, "say three");
    assert!(!wait_state(&watch, &thread, 4, ThreadState::Idle).unread);
    drop(page);
    assert!(!s.engine.in_focus(&thread));
    s.send(&thread, "say four");
    assert!(wait_state(&watch, &thread, 5, ThreadState::Idle).unread);
}

#[test]
fn focus_belongs_to_one_subscription_of_one_caller() {
    let s = setup();
    let watch = s.engine.subscribe(Caller::Desktop);
    let thread = s.thread("claude");

    // A call that names no subscription is never in focus.
    assert_eq!(s.focus(None, Some(&thread)), Ok(json!({})));
    assert!(!s.engine.in_focus(&thread));

    // A device cannot set the desktop's subscription, nor see a thread outside phone projects.
    let device = Caller::Device {
        id: "phone-1".to_owned(),
    };
    let err = s
        .engine
        .call_from(
            &device,
            Some(watch.id()),
            "thread.focus",
            json!({ "id": thread }),
        )
        .unwrap_err();
    assert_eq!(err.code, ApiCode::NotFound);
    s.engine
        .call_from(
            &device,
            Some(watch.id()),
            "thread.focus",
            json!({ "id": null }),
        )
        .unwrap();
    assert!(!s.engine.in_focus(&thread));

    // An unknown thread is not found; the id must be given, `null` when nothing is in view.
    assert_eq!(
        s.focus(Some(&watch), Some("0000000000000000000000000000dead")),
        Err(ApiCode::NotFound)
    );
    let err = s
        .engine
        .call_from(
            &Caller::Desktop,
            Some(watch.id()),
            "thread.focus",
            json!({}),
        )
        .unwrap_err();
    assert_eq!(err.code, ApiCode::Invalid);

    // Each subscription has its own id.
    let other = s.engine.subscribe(Caller::Desktop);
    assert_ne!(other.id(), watch.id());
    s.focus(Some(&other), Some(&thread)).unwrap();
    assert!(s.engine.in_focus(&thread));
    s.focus(Some(&watch), None).unwrap();
    assert!(
        s.engine.in_focus(&thread),
        "the other subscription still has it"
    );
}
