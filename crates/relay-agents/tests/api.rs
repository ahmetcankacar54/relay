#[path = "support/rights.rs"]
mod rights;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use relay_agents::api::{ApiCode, ApiError};
use relay_agents::engine::IMPORT_MESSAGES;
use relay_agents::engine::{
    AccountInfo, Accounts, COALESCE, Engine, EngineError, NewMessage, NewThread, OpenAccount,
    Policy, REPLAY, Replay, SUBSCRIPTION_QUEUE, Subscription, SubscriptionEnded,
};
use relay_agents::model::{
    AccessMode, AccessOffer, Agent, AppendField, Caller, Capabilities, Cursor, Enforcer, Envelope,
    FailureClass, Item, ItemKind, ItemStatus, Message, MessageState, Model, Op, Project, Thread,
    ThreadState, ToolKind, TurnOptions,
};
use relay_agents::provider::{
    ExternalMessage, ExternalSession, Provider, ProviderEvent, Sink, Stop, TurnEnd, TurnRequest,
};
use relay_agents::providers::fake::FakeProvider;
use relay_agents::store::Store;
use relay_core::process_lock::LockBy;
use serde_json::{Value, json};
use tempfile::tempdir;

const WAIT: Duration = Duration::from_secs(5);

fn desktop() -> Caller {
    Caller::Desktop
}

fn device(id: &str) -> Caller {
    Caller::Device { id: id.to_owned() }
}

fn claude_fake_providers() -> HashMap<Agent, Arc<dyn Provider>> {
    let mut map: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
    map.insert(
        Agent::Claude,
        Arc::new(FakeProvider::new(Duration::from_millis(2))),
    );
    map
}

fn new_engine(dir: &Path) -> Arc<Engine> {
    let store = Store::open(dir, LockBy::Cli).unwrap();
    rights::allowing(Engine::new(store, claude_fake_providers()).unwrap())
}

fn recv_until(
    sub: &Subscription,
    timeout: Duration,
    mut pred: impl FnMut(&Envelope) -> bool,
) -> Vec<Envelope> {
    let deadline = Instant::now() + timeout;
    let mut seen = Vec::new();
    loop {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            panic!("timed out waiting for expected envelope; received {seen:#?}");
        };
        match sub.recv_timeout(remaining) {
            Ok(env) => {
                let done = pred(&env);
                seen.push(env);
                if done {
                    return seen;
                }
            }
            Err(err) => {
                panic!("subscription ended ({err:?}) before predicate matched; received {seen:#?}")
            }
        }
    }
}

struct CountingModelsProvider {
    inner: FakeProvider,
    calls: Arc<Mutex<Vec<Option<String>>>>,
    offered: Vec<AccessMode>,
}

impl Provider for CountingModelsProvider {
    fn capabilities(&self) -> Capabilities {
        let mut caps = self.inner.capabilities();
        caps.access = self
            .offered
            .iter()
            .copied()
            .map(|mode| AccessOffer {
                mode,
                by: Enforcer::Sandbox,
            })
            .collect();
        caps
    }

    fn models(&self, account_id: Option<&str>) -> Vec<Model> {
        self.calls
            .lock()
            .unwrap()
            .push(account_id.map(str::to_owned));
        self.inner.models(account_id)
    }

    fn run_turn(&self, request: &TurnRequest, sink: &dyn Sink, stop: &Stop) -> TurnEnd {
        self.inner.run_turn(request, sink, stop)
    }
}

#[derive(Default)]
struct TogglePolicy {
    allow_accounts: Mutex<Vec<String>>,
    allow_full: AtomicBool,
}

impl TogglePolicy {
    fn new(allow_full: bool) -> Self {
        Self {
            allow_accounts: Mutex::new(Vec::new()),
            allow_full: AtomicBool::new(allow_full),
        }
    }

    fn set_account(&self, account_id: &str, allowed: bool) {
        let mut list = self.allow_accounts.lock().unwrap();
        if allowed {
            if !list.iter().any(|a| a == account_id) {
                list.push(account_id.to_owned());
            }
        } else {
            list.retain(|a| a != account_id);
        }
    }

    fn set_full(&self, allowed: bool) {
        self.allow_full.store(allowed, Ordering::SeqCst);
    }
}

impl Policy for TogglePolicy {
    fn account_on_phone(&self, account_id: &str) -> bool {
        self.allow_accounts
            .lock()
            .unwrap()
            .iter()
            .any(|a| a == account_id)
    }

    fn full_on_phone(&self, _device_id: &str) -> bool {
        self.allow_full.load(Ordering::SeqCst)
    }
}

#[test]
fn constants_and_api_error_wire_shape_match_spec() {
    assert_eq!(REPLAY, 4096);
    assert_eq!(SUBSCRIPTION_QUEUE, 2048);
    assert_eq!(COALESCE, Duration::from_millis(50));

    let cases = [
        (ApiCode::NotFound, "not-found"),
        (ApiCode::Forbidden, "forbidden"),
        (ApiCode::Invalid, "invalid"),
        (ApiCode::Busy, "busy"),
        (ApiCode::Internal, "internal"),
    ];
    for (code, wire) in cases {
        let err = ApiError {
            code,
            message: "Something happened.".to_owned(),
        };
        let value = serde_json::to_value(&err).unwrap();
        assert_eq!(
            value,
            json!({ "code": wire, "message": "Something happened." })
        );
        let decoded: ApiError = serde_json::from_value(value).unwrap();
        assert_eq!(decoded, err);
    }
}

#[test]
fn all_methods_happy_path_and_caching_through_call() {
    let tmp = tempdir().unwrap();
    let calls = Arc::new(Mutex::new(Vec::new()));
    let store = Store::open(tmp.path(), LockBy::Cli).unwrap();
    let mut providers: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
    providers.insert(
        Agent::Claude,
        Arc::new(CountingModelsProvider {
            inner: FakeProvider::new(Duration::from_millis(2)),
            calls: Arc::clone(&calls),
            offered: vec![AccessMode::Read, AccessMode::Ask, AccessMode::Edit],
        }),
    );
    let engine = rights::allowing(Engine::new(store, providers).unwrap());
    let sub = engine.subscribe(desktop());

    // 1. agents.get
    let agents_val = engine.call(&desktop(), "agents.get", json!({})).unwrap();
    let agents = agents_val["agents"].as_array().unwrap();
    assert_eq!(agents.len(), 3);
    let claude = agents.iter().find(|a| a["agent"] == "claude").unwrap();
    assert_eq!(claude["available"], true);
    assert_eq!(claude["capabilities"]["agent"], "claude");
    let codex = agents.iter().find(|a| a["agent"] == "codex").unwrap();
    assert_eq!(codex["available"], false);
    assert_eq!(codex["capabilities"]["access"].as_array().unwrap().len(), 0);
    let agy = agents.iter().find(|a| a["agent"] == "antigravity").unwrap();
    assert_eq!(agy["available"], false);

    // 2. models.get (cached per agent + accountId for engine's lifetime)
    let m1 = engine
        .call(&desktop(), "models.get", json!({ "agent": "claude" }))
        .unwrap();
    let m2 = engine
        .call(&desktop(), "models.get", json!({ "agent": "claude" }))
        .unwrap();
    assert_eq!(m1, m2);
    assert_eq!(m1["models"].as_array().unwrap().len(), 2);
    let _m_acct1 = engine
        .call(
            &desktop(),
            "models.get",
            json!({ "agent": "claude", "accountId": "acct-1" }),
        )
        .unwrap();
    let _m_acct2 = engine
        .call(
            &desktop(),
            "models.get",
            json!({ "agent": "claude", "accountId": "acct-1" }),
        )
        .unwrap();
    assert_eq!(
        *calls.lock().unwrap(),
        vec![None, Some("acct-1".to_owned())]
    );

    // 3. project.add
    let proj_dir = tmp.path().join("repo-a");
    std::fs::create_dir_all(&proj_dir).unwrap();
    let proj_res = engine
        .call(
            &desktop(),
            "project.add",
            json!({ "path": proj_dir.to_string_lossy() }),
        )
        .unwrap();
    let project: Project = serde_json::from_value(proj_res["project"].clone()).unwrap();
    assert_eq!(project.name, "repo-a");
    assert!(!project.phone);

    // 4. project.phone
    let phone_res = engine
        .call(
            &desktop(),
            "project.phone",
            json!({ "id": project.id, "on": true }),
        )
        .unwrap();
    let project: Project = serde_json::from_value(phone_res["project"].clone()).unwrap();
    assert!(project.phone);

    // 5. thread.create (access must be one the provider offers)
    let bad_access = engine
        .call(
            &desktop(),
            "thread.create",
            json!({
                "projectId": project.id,
                "agent": "claude",
                "access": "full",
            }),
        )
        .unwrap_err();
    assert_eq!(bad_access.code, ApiCode::Invalid);

    let thread_res = engine
        .call(
            &desktop(),
            "thread.create",
            json!({
                "projectId": project.id,
                "agent": "claude",
                "model": "fake-pro",
                "effort": "medium",
                "access": "edit",
                "title": "First",
            }),
        )
        .unwrap();
    let thread: Thread = serde_json::from_value(thread_res["thread"].clone()).unwrap();
    assert_eq!(thread.title, "First");
    assert_eq!(thread.access, AccessMode::Edit);
    assert_eq!(thread.account_id, None);

    // 6. state.get (with archived false/true)
    let state1 = engine.call(&desktop(), "state.get", json!({})).unwrap();
    assert_eq!(state1["projects"].as_array().unwrap().len(), 1);
    assert_eq!(state1["threads"].as_array().unwrap().len(), 1);
    let _cursor: Cursor = serde_json::from_value(state1["cursor"].clone()).unwrap();

    // 7. thread.update (including archiving)
    let updated_res = engine
        .call(
            &desktop(),
            "thread.update",
            json!({
                "id": thread.id,
                "title": "Renamed",
                "pinned": true,
                "archived": true,
                "unread": true,
            }),
        )
        .unwrap();
    let updated: Thread = serde_json::from_value(updated_res["thread"].clone()).unwrap();
    assert_eq!(updated.title, "Renamed");
    assert!(updated.pinned);
    assert!(updated.archived);
    assert!(updated.unread);

    let state_unarchived = engine
        .call(&desktop(), "state.get", json!({ "archived": false }))
        .unwrap();
    assert_eq!(state_unarchived["threads"].as_array().unwrap().len(), 0);
    let state_archived = engine
        .call(&desktop(), "state.get", json!({ "archived": true }))
        .unwrap();
    assert_eq!(state_archived["threads"].as_array().unwrap().len(), 1);

    // Unarchive before running turns.
    engine
        .call(
            &desktop(),
            "thread.update",
            json!({ "id": thread.id, "archived": false }),
        )
        .unwrap();

    // 8. thread.send with options differing from thread's own -> thread takes them as turn starts
    let send_res = engine
        .call(
            &desktop(),
            "thread.send",
            json!({
                "id": thread.id,
                "clientMsgId": "m-opts",
                "text": "ask bash\nquestion continue?\nsay all good",
                "options": { "model": "fake-fast", "access": "read" },
            }),
        )
        .unwrap();
    let sent_msg: Message = serde_json::from_value(send_res["message"].clone()).unwrap();
    assert_eq!(send_res["queued"], false);
    assert_eq!(sent_msg.options.access, AccessMode::Read);
    assert_eq!(sent_msg.options.model.as_deref(), Some("fake-fast"));

    // 9. approval.answer
    let wait_approval = recv_until(
        &sub,
        WAIT,
        |e| matches!(&e.op, Op::ThreadUpsert { thread: t } if t.id == thread.id && t.state == ThreadState::WaitingApproval),
    );
    let approval_id = wait_approval
        .iter()
        .find_map(|e| match &e.op {
            Op::ItemUpsert { item } if matches!(item.kind, ItemKind::Approval { .. }) => {
                Some(item.id.clone())
            }
            _ => None,
        })
        .unwrap();
    let ans_res = engine
        .call(
            &desktop(),
            "approval.answer",
            json!({
                "threadId": thread.id,
                "itemId": approval_id,
                "choice": "allow-once",
            }),
        )
        .unwrap();
    assert_eq!(ans_res, json!({}));

    // 10. question.answer
    let wait_question = recv_until(
        &sub,
        WAIT,
        |e| matches!(&e.op, Op::ThreadUpsert { thread: t } if t.id == thread.id && t.state == ThreadState::WaitingInput),
    );
    let question_id = wait_question
        .iter()
        .find_map(|e| match &e.op {
            Op::ItemUpsert { item } if matches!(item.kind, ItemKind::Question { .. }) => {
                Some(item.id.clone())
            }
            _ => None,
        })
        .unwrap();
    let q_res = engine
        .call(
            &desktop(),
            "question.answer",
            json!({
                "threadId": thread.id,
                "itemId": question_id,
                "answer": "yes",
            }),
        )
        .unwrap();
    assert_eq!(q_res, json!({}));

    recv_until(
        &sub,
        WAIT,
        |e| matches!(&e.op, Op::ThreadUpsert { thread: t } if t.id == thread.id && t.state == ThreadState::Idle && t.turn == 1),
    );

    // 11. thread.open + paging (before, limit, more)
    let open_all = engine
        .call(&desktop(), "thread.open", json!({ "id": thread.id }))
        .unwrap();
    let opened_thread: Thread = serde_json::from_value(open_all["thread"].clone()).unwrap();
    assert_eq!(opened_thread.access, AccessMode::Read);
    assert_eq!(opened_thread.model.as_deref(), Some("fake-fast"));
    assert_eq!(opened_thread.effort, None);
    let all_items: Vec<Item> = serde_json::from_value(open_all["items"].clone()).unwrap();
    assert!(all_items.len() >= 4);
    assert_eq!(open_all["more"], false);

    let page1 = engine
        .call(
            &desktop(),
            "thread.open",
            json!({ "id": thread.id, "limit": 2 }),
        )
        .unwrap();
    let page1_items: Vec<Item> = serde_json::from_value(page1["items"].clone()).unwrap();
    assert_eq!(page1_items.len(), 2);
    assert_eq!(page1["more"], true);
    assert_eq!(page1_items, all_items[all_items.len() - 2..]);

    let page2 = engine
        .call(
            &desktop(),
            "thread.open",
            json!({ "id": thread.id, "before": page1_items[0].seq, "limit": 200 }),
        )
        .unwrap();
    let page2_items: Vec<Item> = serde_json::from_value(page2["items"].clone()).unwrap();
    assert_eq!(page2["more"], false);
    assert_eq!(page2_items, all_items[..all_items.len() - 2]);

    // 12. thread.stop, queue.remove, thread.resume
    engine
        .call(
            &desktop(),
            "thread.send",
            json!({ "id": thread.id, "clientMsgId": "m-wait", "text": "wait" }),
        )
        .unwrap();
    recv_until(
        &sub,
        WAIT,
        |e| matches!(&e.op, Op::ThreadUpsert { thread: t } if t.id == thread.id && t.state == ThreadState::Running && t.turn == 2),
    );
    let q1 = engine
        .call(
            &desktop(),
            "thread.send",
            json!({ "id": thread.id, "clientMsgId": "m-drop", "text": "say drop" }),
        )
        .unwrap();
    assert_eq!(q1["queued"], true);
    let q2 = engine
        .call(
            &desktop(),
            "thread.send",
            json!({ "id": thread.id, "clientMsgId": "m-keep", "text": "say kept" }),
        )
        .unwrap();
    assert_eq!(q2["queued"], true);

    assert_eq!(
        engine
            .call(&desktop(), "thread.stop", json!({ "id": thread.id }))
            .unwrap(),
        json!({})
    );
    recv_until(
        &sub,
        WAIT,
        |e| matches!(&e.op, Op::ThreadUpsert { thread: t } if t.id == thread.id && t.state == ThreadState::Idle && t.turn == 2),
    );

    assert_eq!(
        engine
            .call(
                &desktop(),
                "queue.remove",
                json!({ "threadId": thread.id, "messageId": "m-drop" })
            )
            .unwrap(),
        json!({})
    );

    let open_queued = engine
        .call(&desktop(), "thread.open", json!({ "id": thread.id }))
        .unwrap();
    let queued_msgs: Vec<Message> = serde_json::from_value(open_queued["queued"].clone()).unwrap();
    assert_eq!(queued_msgs.len(), 1);
    assert_eq!(queued_msgs[0].id, "m-keep");

    assert_eq!(
        engine
            .call(&desktop(), "thread.resume", json!({ "id": thread.id }))
            .unwrap(),
        json!({})
    );
    recv_until(
        &sub,
        WAIT,
        |e| matches!(&e.op, Op::ThreadUpsert { thread: t } if t.id == thread.id && t.state == ThreadState::Idle && t.turn == 3),
    );

    // 13. thread.remove
    assert_eq!(
        engine
            .call(&desktop(), "thread.remove", json!({ "id": thread.id }))
            .unwrap(),
        json!({})
    );
    let missing = engine
        .call(&desktop(), "thread.open", json!({ "id": thread.id }))
        .unwrap_err();
    assert_eq!(missing.code, ApiCode::NotFound);

    // 14. project.remove
    assert_eq!(
        engine
            .call(&desktop(), "project.remove", json!({ "id": project.id }))
            .unwrap(),
        json!({})
    );
    let state_empty = engine.call(&desktop(), "state.get", json!({})).unwrap();
    assert_eq!(state_empty["projects"].as_array().unwrap().len(), 0);

    engine.shutdown();
}

#[test]
fn invalid_method_unknown_fields_and_param_validation_return_invalid() {
    let tmp = tempdir().unwrap();
    let engine = new_engine(tmp.path());

    // Unknown method
    let err = engine
        .call(&desktop(), "no.such.method", json!({}))
        .unwrap_err();
    assert_eq!(err.code, ApiCode::Invalid);
    assert!(!err.message.is_empty());

    // Unknown fields
    assert_eq!(
        engine
            .call(&desktop(), "agents.get", json!({ "extra": 1 }))
            .unwrap_err()
            .code,
        ApiCode::Invalid
    );
    assert_eq!(
        engine
            .call(
                &desktop(),
                "state.get",
                json!({ "archived": false, "bogus": true })
            )
            .unwrap_err()
            .code,
        ApiCode::Invalid
    );
    assert_eq!(
        engine
            .call(&desktop(), "state.get", json!(null))
            .unwrap_err()
            .code,
        ApiCode::Invalid
    );

    // project.add requires absolute existing folder
    assert_eq!(
        engine
            .call(
                &desktop(),
                "project.add",
                json!({ "path": "relative/folder" })
            )
            .unwrap_err()
            .code,
        ApiCode::Invalid
    );
    let missing_dir = tmp.path().join("does-not-exist");
    assert_eq!(
        engine
            .call(
                &desktop(),
                "project.add",
                json!({ "path": missing_dir.to_string_lossy() })
            )
            .unwrap_err()
            .code,
        ApiCode::Invalid
    );
    let file_path = tmp.path().join("not-a-dir.txt");
    std::fs::write(&file_path, b"hi").unwrap();
    assert_eq!(
        engine
            .call(
                &desktop(),
                "project.add",
                json!({ "path": file_path.to_string_lossy() })
            )
            .unwrap_err()
            .code,
        ApiCode::Invalid
    );

    let proj_dir = tmp.path().join("valid-proj");
    std::fs::create_dir_all(&proj_dir).unwrap();
    let proj_id = engine
        .call(
            &desktop(),
            "project.add",
            json!({ "path": proj_dir.to_string_lossy() }),
        )
        .unwrap()["project"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let tid = engine
        .call(
            &desktop(),
            "thread.create",
            json!({ "projectId": proj_id, "agent": "claude", "access": "edit" }),
        )
        .unwrap()["thread"]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // thread.open limit bounds
    assert_eq!(
        engine
            .call(&desktop(), "thread.open", json!({ "id": tid, "limit": 0 }))
            .unwrap_err()
            .code,
        ApiCode::Invalid
    );
    assert_eq!(
        engine
            .call(
                &desktop(),
                "thread.open",
                json!({ "id": tid, "limit": 501 })
            )
            .unwrap_err()
            .code,
        ApiCode::Invalid
    );

    // thread.send text bounds and unknown field inside options
    assert_eq!(
        engine
            .call(
                &desktop(),
                "thread.send",
                json!({ "id": tid, "clientMsgId": "m-empty", "text": "" })
            )
            .unwrap_err()
            .code,
        ApiCode::Invalid
    );
    assert_eq!(
        engine
            .call(
                &desktop(),
                "thread.send",
                json!({ "id": tid, "clientMsgId": "m-too-long", "text": "a".repeat(20_001) })
            )
            .unwrap_err()
            .code,
        ApiCode::Invalid
    );
    assert_eq!(
        engine
            .call(
                &desktop(),
                "thread.send",
                json!({
                    "id": tid,
                    "clientMsgId": "m-bad-opt",
                    "text": "hi",
                    "options": { "access": "edit", "extra": 1 }
                })
            )
            .unwrap_err()
            .code,
        ApiCode::Invalid
    );

    engine.shutdown();
}

#[test]
fn device_visibility_forbidden_methods_and_project_phone_stream_transitions() {
    let tmp = tempdir().unwrap();
    let engine = new_engine(tmp.path());

    let p1_dir = tmp.path().join("p1");
    let p2_dir = tmp.path().join("p2");
    std::fs::create_dir_all(&p1_dir).unwrap();
    std::fs::create_dir_all(&p2_dir).unwrap();

    let phone = device("iphone-1");
    let phone_sub = engine.subscribe(phone.clone());
    let desktop_sub = engine.subscribe(desktop());

    // Devices cannot call project.add, project.remove or project.phone -> Forbidden.
    for (method, params) in [
        ("project.add", json!({ "path": p1_dir.to_string_lossy() })),
        ("project.remove", json!({ "id": "nonexistent" })),
        ("project.phone", json!({ "id": "nonexistent", "on": true })),
    ] {
        let err = engine.call(&phone, method, params).unwrap_err();
        assert_eq!(
            err.code,
            ApiCode::Forbidden,
            "expected Forbidden for {method}"
        );
    }

    // Desktop adds two projects (both phone=false) and threads in each.
    let p1: Project = serde_json::from_value(
        engine
            .call(
                &desktop(),
                "project.add",
                json!({ "path": p1_dir.to_string_lossy() }),
            )
            .unwrap()["project"]
            .clone(),
    )
    .unwrap();
    let p2: Project = serde_json::from_value(
        engine
            .call(
                &desktop(),
                "project.add",
                json!({ "path": p2_dir.to_string_lossy() }),
            )
            .unwrap()["project"]
            .clone(),
    )
    .unwrap();
    let t1: Thread = serde_json::from_value(
        engine
            .call(
                &desktop(),
                "thread.create",
                json!({ "projectId": p1.id, "agent": "claude", "access": "edit", "title": "Hidden" }),
            )
            .unwrap()["thread"]
            .clone(),
    )
    .unwrap();
    let t2: Thread = serde_json::from_value(
        engine
            .call(
                &desktop(),
                "thread.create",
                json!({ "projectId": p2.id, "agent": "claude", "access": "edit", "title": "PhoneProj" }),
            )
            .unwrap()["thread"]
            .clone(),
    )
    .unwrap();

    // Phone subscription saw NOTHING for phone=false projects/threads.
    assert!(phone_sub.try_recv().is_err());

    // Phone state.get sees nothing; every method targeting hidden project/thread returns NotFound.
    let phone_state = engine.call(&phone, "state.get", json!({})).unwrap();
    assert_eq!(phone_state["projects"].as_array().unwrap().len(), 0);
    assert_eq!(phone_state["threads"].as_array().unwrap().len(), 0);

    for (method, params) in [
        (
            "thread.create",
            json!({ "projectId": p1.id, "agent": "claude", "access": "edit" }),
        ),
        ("thread.open", json!({ "id": t1.id })),
        (
            "thread.send",
            json!({ "id": t1.id, "clientMsgId": "m-hide", "text": "hello" }),
        ),
        ("thread.stop", json!({ "id": t1.id })),
        ("thread.resume", json!({ "id": t1.id })),
        ("thread.remove", json!({ "id": t1.id })),
        ("thread.update", json!({ "id": t1.id, "title": "nope" })),
        (
            "approval.answer",
            json!({ "threadId": t1.id, "itemId": "x", "choice": "deny" }),
        ),
        (
            "question.answer",
            json!({ "threadId": t1.id, "itemId": "x", "answer": "yes" }),
        ),
        (
            "queue.remove",
            json!({ "threadId": t1.id, "messageId": "x" }),
        ),
    ] {
        let err = engine.call(&phone, method, params).unwrap_err();
        assert_eq!(
            err.code,
            ApiCode::NotFound,
            "expected NotFound for {method}"
        );
    }

    // Turn p2.phone ON -> device receives ProjectUpsert(p2) and ThreadUpsert(t2).
    engine
        .call(
            &desktop(),
            "project.phone",
            json!({ "id": p2.id, "on": true }),
        )
        .unwrap();
    let on_envs = recv_until(
        &phone_sub,
        WAIT,
        |e| matches!(&e.op, Op::ThreadUpsert { thread } if thread.id == t2.id),
    );
    assert_eq!(on_envs.len(), 2);
    assert!(
        matches!(&on_envs[0].op, Op::ProjectUpsert { project } if project.id == p2.id && project.phone)
    );
    assert!(matches!(&on_envs[1].op, Op::ThreadUpsert { thread } if thread.id == t2.id));

    let phone_state_on = engine.call(&phone, "state.get", json!({})).unwrap();
    assert_eq!(phone_state_on["projects"].as_array().unwrap().len(), 1);
    assert_eq!(phone_state_on["threads"].as_array().unwrap().len(), 1);

    // Drain desktop sub up to now.
    while desktop_sub.try_recv().is_ok() {}

    // Turn p2.phone OFF -> device receives ThreadRemove(t2) and ProjectRemove(p2),
    // while desktop receives ProjectUpsert(phone=false) and NO removals.
    engine
        .call(
            &desktop(),
            "project.phone",
            json!({ "id": p2.id, "on": false }),
        )
        .unwrap();
    let off_envs = recv_until(
        &phone_sub,
        WAIT,
        |e| matches!(&e.op, Op::ProjectRemove { id } if id == &p2.id),
    );
    assert_eq!(off_envs.len(), 2);
    assert_eq!(off_envs[0].op, Op::ThreadRemove { id: t2.id.clone() });
    assert_eq!(off_envs[1].op, Op::ProjectRemove { id: p2.id.clone() });

    let desktop_env = desktop_sub.recv_timeout(WAIT).unwrap();
    assert!(matches!(
        desktop_env.op,
        Op::ProjectUpsert { ref project } if project.id == p2.id && !project.phone
    ));
    assert!(desktop_sub.try_recv().is_err());

    // Now t2 is NotFound for the phone again.
    assert_eq!(
        engine
            .call(&phone, "thread.open", json!({ "id": t2.id }))
            .unwrap_err()
            .code,
        ApiCode::NotFound
    );

    engine.shutdown();
}

#[test]
fn policy_rules_account_and_full_on_phone_and_queued_device_message_refusals() {
    struct AccountsFakeProvider(FakeProvider);
    impl Provider for AccountsFakeProvider {
        fn capabilities(&self) -> Capabilities {
            let mut caps = self.0.capabilities();
            caps.accounts = true;
            caps
        }
        fn models(&self, account_id: Option<&str>) -> Vec<Model> {
            self.0.models(account_id)
        }
        fn run_turn(&self, request: &TurnRequest, sink: &dyn Sink, stop: &Stop) -> TurnEnd {
            self.0.run_turn(request, sink, stop)
        }
    }

    struct StaticAccounts {
        profile: PathBuf,
    }
    impl Accounts for StaticAccounts {
        fn list(&self, agent: Agent) -> Vec<AccountInfo> {
            if agent == Agent::Claude {
                vec![AccountInfo {
                    id: "acct-secret".to_owned(),
                    name: "Secret".to_owned(),
                    signed_in: None,
                }]
            } else {
                Vec::new()
            }
        }
        fn open(&self, agent: Agent, account_id: &str) -> Result<OpenAccount, String> {
            if agent == Agent::Claude && account_id == "acct-secret" {
                Ok(OpenAccount {
                    name: "Secret".to_owned(),
                    profile: self.profile.clone(),
                    guard: Box::new(()),
                })
            } else {
                Err("Unknown account.".to_owned())
            }
        }
    }

    let tmp = tempdir().unwrap();
    let policy = Arc::new(TogglePolicy::new(false));
    let store = Store::open(tmp.path(), LockBy::Cli).unwrap();
    let mut providers: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
    providers.insert(
        Agent::Claude,
        Arc::new(AccountsFakeProvider(FakeProvider::for_agent(
            Agent::Claude,
            Duration::from_millis(2),
        ))),
    );
    providers.insert(
        Agent::Codex,
        Arc::new(FakeProvider::for_agent(
            Agent::Codex,
            Duration::from_millis(2),
        )),
    );
    let accounts = Arc::new(StaticAccounts {
        profile: tmp.path().join("profile-secret"),
    });
    let engine = rights::allowing(
        Engine::with_policy_and_accounts(store, providers, policy.clone(), accounts).unwrap(),
    );

    let proj_dir = tmp.path().join("proj");
    std::fs::create_dir_all(&proj_dir).unwrap();
    let proj_id = engine
        .call(
            &desktop(),
            "project.add",
            json!({ "path": proj_dir.to_string_lossy() }),
        )
        .unwrap()["project"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    engine
        .call(
            &desktop(),
            "project.phone",
            json!({ "id": proj_id, "on": true }),
        )
        .unwrap();

    let phone = device("phone-1");

    // 1. account_on_phone defaults false (not in allow list): to the phone the account and its
    // threads are not there, on create, open and send.
    assert_eq!(
        engine
            .call(
                &phone,
                "thread.create",
                json!({
                    "projectId": proj_id,
                    "agent": "claude",
                    "accountId": "acct-secret",
                    "access": "edit"
                })
            )
            .unwrap_err()
            .code,
        ApiCode::NotFound
    );
    let acct_tid = engine
        .call(
            &desktop(),
            "thread.create",
            json!({
                "projectId": proj_id,
                "agent": "claude",
                "accountId": "acct-secret",
                "access": "edit"
            }),
        )
        .unwrap()["thread"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        engine
            .call(&phone, "thread.open", json!({ "id": acct_tid }))
            .unwrap_err()
            .code,
        ApiCode::NotFound
    );
    assert_eq!(
        engine
            .call(
                &phone,
                "thread.send",
                json!({ "id": acct_tid, "clientMsgId": "m-acct-no", "text": "say hi" })
            )
            .unwrap_err()
            .code,
        ApiCode::NotFound
    );

    // 2. full_on_phone is false -> Forbidden for full access on create & send.
    assert_eq!(
        engine
            .call(
                &phone,
                "thread.create",
                json!({ "projectId": proj_id, "agent": "codex", "access": "full" })
            )
            .unwrap_err()
            .code,
        ApiCode::Forbidden
    );
    let edit_tid = engine
        .call(
            &phone,
            "thread.create",
            json!({ "projectId": proj_id, "agent": "codex", "access": "edit" }),
        )
        .unwrap()["thread"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        engine
            .call(
                &phone,
                "thread.send",
                json!({
                    "id": edit_tid,
                    "clientMsgId": "m-full-no",
                    "text": "say hi",
                    "options": { "access": "full" }
                })
            )
            .unwrap_err()
            .code,
        ApiCode::Forbidden
    );

    // 3. A queued device message is held, never started, after `project.phone` turns off.
    let desktop_sub = engine.subscribe(desktop());
    let send1 = engine
        .call(
            &phone,
            "thread.send",
            json!({ "id": edit_tid, "clientMsgId": "m-hold", "text": "question hold?" }),
        )
        .unwrap();
    let msg1: Message = serde_json::from_value(send1["message"].clone()).unwrap();
    assert_eq!(msg1.device.as_deref(), Some("phone-1"));

    let q_envs = recv_until(
        &desktop_sub,
        WAIT,
        |e| matches!(&e.op, Op::ThreadUpsert { thread: t } if t.id == edit_tid && t.state == ThreadState::WaitingInput),
    );
    let q_id = q_envs
        .iter()
        .find_map(|e| match &e.op {
            Op::ItemUpsert { item } if matches!(item.kind, ItemKind::Question { .. }) => {
                Some(item.id.clone())
            }
            _ => None,
        })
        .unwrap();

    // Queue a second message from the phone while the first turn is running.
    let send2 = engine
        .call(
            &phone,
            "thread.send",
            json!({ "id": edit_tid, "clientMsgId": "m-revoked-phone", "text": "say should not run" }),
        )
        .unwrap();
    assert_eq!(send2["queued"], true);
    let msg2: Message = serde_json::from_value(send2["message"].clone()).unwrap();
    assert_eq!(msg2.device.as_deref(), Some("phone-1"));

    // Turn project.phone OFF before turn 1 completes.
    engine
        .call(
            &desktop(),
            "project.phone",
            json!({ "id": proj_id, "on": false }),
        )
        .unwrap();

    // Desktop finishes turn 1 -> the queued phone message stays waiting, and the thread says why.
    engine
        .call(
            &desktop(),
            "question.answer",
            json!({ "threadId": edit_tid, "itemId": q_id, "answer": "yes" }),
        )
        .unwrap();
    recv_until(
        &desktop_sub,
        WAIT,
        |e| matches!(&e.op, Op::ItemUpsert { item } if matches!(&item.kind, ItemKind::Notice { code, .. } if code == "held-hidden")),
    );

    let held_msg = engine
        .with_store(|s| s.message("m-revoked-phone"))
        .unwrap()
        .unwrap();
    assert_eq!(held_msg.state, MessageState::Queued);
    let stored_thread = engine.with_store(|s| s.thread(&edit_tid)).unwrap().unwrap();
    assert_eq!(stored_thread.turn, 1);
    assert_eq!(stored_thread.state, ThreadState::Idle);
    assert_eq!(engine.with_store(|s| s.queued(&edit_tid)).unwrap().len(), 1);
    // The desktop's Continue is told why and starts nothing.
    let err = engine
        .call(&desktop(), "thread.resume", json!({ "id": edit_tid }))
        .unwrap_err();
    assert_eq!(err.message, relay_agents::engine::HELD_HIDDEN_TEXT);

    // 4. A queued device message is held when `full_on_phone` flips to false before it starts.
    engine
        .call(
            &desktop(),
            "project.phone",
            json!({ "id": proj_id, "on": true }),
        )
        .unwrap();
    policy.set_full(true);
    policy.set_account("acct-secret", true);

    engine
        .call(
            &phone,
            "thread.send",
            json!({
                "id": acct_tid,
                "clientMsgId": "m-acct-hold",
                "text": "question gate?"
            }),
        )
        .unwrap();
    let q2_envs = recv_until(
        &desktop_sub,
        WAIT,
        |e| matches!(&e.op, Op::ThreadUpsert { thread: t } if t.id == acct_tid && t.state == ThreadState::WaitingInput),
    );
    let q2_id = q2_envs
        .iter()
        .find_map(|e| match &e.op {
            Op::ItemUpsert { item } if matches!(item.kind, ItemKind::Question { .. }) => {
                Some(item.id.clone())
            }
            _ => None,
        })
        .unwrap();

    let send_full = engine
        .call(
            &phone,
            "thread.send",
            json!({
                "id": acct_tid,
                "clientMsgId": "m-revoked-policy",
                "text": "say revoked full",
                "options": { "access": "full" }
            }),
        )
        .unwrap();
    assert_eq!(send_full["queued"], true);

    // Revoke full_on_phone before turn completes.
    policy.set_full(false);
    engine
        .call(
            &desktop(),
            "question.answer",
            json!({ "threadId": acct_tid, "itemId": q2_id, "answer": "yes" }),
        )
        .unwrap();
    recv_until(
        &desktop_sub,
        WAIT,
        |e| matches!(&e.op, Op::ItemUpsert { item } if item.thread_id == acct_tid && matches!(&item.kind, ItemKind::Notice { code, .. } if code == "held-full")),
    );
    assert_eq!(
        engine
            .with_store(|s| s.message("m-revoked-policy"))
            .unwrap()
            .unwrap()
            .state,
        MessageState::Queued
    );
    assert_eq!(
        engine
            .with_store(|s| s.thread(&acct_tid))
            .unwrap()
            .unwrap()
            .turn,
        1
    );

    engine.shutdown();
}

#[test]
fn drop_device_ends_only_that_devices_subscriptions_at_once() {
    let tmp = tempdir().unwrap();
    let engine = new_engine(tmp.path());

    let proj_dir = tmp.path().join("proj");
    std::fs::create_dir_all(&proj_dir).unwrap();
    let proj_id = engine
        .call(
            &desktop(),
            "project.add",
            json!({ "path": proj_dir.to_string_lossy() }),
        )
        .unwrap()["project"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    engine
        .call(
            &desktop(),
            "project.phone",
            json!({ "id": proj_id, "on": true }),
        )
        .unwrap();

    let sub_a = engine.subscribe(device("dev-a"));
    let sub_b = engine.subscribe(device("dev-b"));
    let sub_desktop = engine.subscribe(desktop());

    // Block a thread waiting on dev-a's subscription and drop dev-a.
    let waiter = std::thread::spawn(move || {
        let res = sub_a.recv();
        (res, sub_a.lagged())
    });

    engine.drop_device("dev-a");

    let (res, lagged) = waiter.join().unwrap();
    assert_eq!(res, Err(SubscriptionEnded::Closed));
    assert!(!lagged);

    // dev-b and desktop still receive new events.
    engine
        .call(
            &desktop(),
            "thread.create",
            json!({ "projectId": proj_id, "agent": "claude", "access": "edit" }),
        )
        .unwrap();
    assert!(matches!(
        sub_b.recv_timeout(WAIT).unwrap().op,
        Op::ThreadUpsert { .. }
    ));
    assert!(matches!(
        sub_desktop.recv_timeout(WAIT).unwrap().op,
        Op::ThreadUpsert { .. }
    ));

    engine.shutdown();
}

struct MidTurnStreamProvider {
    mid_reached: Arc<(Mutex<bool>, Condvar)>,
    proceed: Arc<(Mutex<bool>, Condvar)>,
}

impl Provider for MidTurnStreamProvider {
    fn capabilities(&self) -> Capabilities {
        FakeProvider::new(Duration::ZERO).capabilities()
    }

    fn models(&self, _: Option<&str>) -> Vec<Model> {
        vec![]
    }

    fn run_turn(&self, _request: &TurnRequest, sink: &dyn Sink, _stop: &Stop) -> TurnEnd {
        sink.event(ProviderEvent::Started {
            key: "msg".to_owned(),
            kind: ItemKind::AssistantMessage {
                text: String::new(),
                truncated: false,
            },
        });
        for i in 0..25 {
            sink.event(ProviderEvent::Append {
                key: "msg".to_owned(),
                field: AppendField::Text,
                chunk: format!("pre{i} "),
            });
        }

        // Notify test that mid-turn streaming is in progress (note: FLUSH_EVERY is 2s so SQLite
        // still holds empty text while memory holds all 25 chunks and coalescing buffer is hot!).
        {
            let (lock, cv) = &*self.mid_reached;
            *lock.lock().unwrap() = true;
            cv.notify_all();
        }
        {
            let (lock, cv) = &*self.proceed;
            let mut ok = lock.lock().unwrap();
            while !*ok {
                ok = cv.wait(ok).unwrap();
            }
        }

        let mut full = (0..25).map(|i| format!("pre{i} ")).collect::<String>();
        for i in 0..25 {
            let chunk = format!("post{i} ");
            full.push_str(&chunk);
            sink.event(ProviderEvent::Append {
                key: "msg".to_owned(),
                field: AppendField::Text,
                chunk,
            });
        }
        sink.event(ProviderEvent::Updated {
            key: "msg".to_owned(),
            kind: ItemKind::AssistantMessage {
                text: full,
                truncated: false,
            },
            status: ItemStatus::Completed,
        });
        TurnEnd::Completed
    }
}

fn apply_op_to_thread_view(thread: &mut Thread, items: &mut Vec<Item>, op: &Op) {
    match op {
        Op::ThreadUpsert { thread: t } if t.id == thread.id => {
            *thread = t.clone();
        }
        Op::ItemUpsert { item } if item.thread_id == thread.id => {
            if let Some(existing) = items.iter_mut().find(|i| i.id == item.id) {
                *existing = item.clone();
            } else {
                items.push(item.clone());
                items.sort_by_key(|i| i.seq);
            }
        }
        Op::ItemAppend {
            thread_id,
            item_id,
            field,
            chunk,
        } if thread_id == &thread.id => {
            if let Some(item) = items.iter_mut().find(|i| i.id == *item_id) {
                match (field, &mut item.kind) {
                    (
                        AppendField::Text,
                        ItemKind::AssistantMessage { text, .. } | ItemKind::Reasoning { text, .. },
                    ) => text.push_str(chunk),
                    (AppendField::Output, ItemKind::ToolCall { output, .. }) => {
                        output.get_or_insert_with(String::new).push_str(chunk);
                    }
                    _ => {}
                }
            }
        }
        Op::ItemRemove { thread_id, item_id } if thread_id == &thread.id => {
            items.retain(|i| i.id != *item_id);
        }
        _ => {}
    }
}

#[test]
fn mid_turn_snapshot_with_cursor_matches_later_snapshot_exactly() {
    let tmp = tempdir().unwrap();
    let mid_reached = Arc::new((Mutex::new(false), Condvar::new()));
    let proceed = Arc::new((Mutex::new(false), Condvar::new()));
    let store = Store::open(tmp.path(), LockBy::Cli).unwrap();
    let mut providers: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
    providers.insert(
        Agent::Claude,
        Arc::new(MidTurnStreamProvider {
            mid_reached: Arc::clone(&mid_reached),
            proceed: Arc::clone(&proceed),
        }),
    );
    let engine = rights::allowing(Engine::new(store, providers).unwrap());

    let proj_dir = tmp.path().join("proj");
    std::fs::create_dir_all(&proj_dir).unwrap();
    let proj_id = engine
        .call(
            &desktop(),
            "project.add",
            json!({ "path": proj_dir.to_string_lossy() }),
        )
        .unwrap()["project"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let tid = engine
        .call(
            &desktop(),
            "thread.create",
            json!({ "projectId": proj_id, "agent": "claude", "access": "edit" }),
        )
        .unwrap()["thread"]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    engine
        .call(
            &desktop(),
            "thread.send",
            json!({ "id": tid, "clientMsgId": "m-mid", "text": "go" }),
        )
        .unwrap();

    // Wait until provider has streamed 25 chunks and paused mid-turn.
    {
        let (lock, cv) = &*mid_reached;
        let mut ready = lock.lock().unwrap();
        while !*ready {
            let (guard, res) = cv.wait_timeout(ready, WAIT).unwrap();
            assert!(!res.timed_out(), "provider did not reach mid-turn");
            ready = guard;
        }
    }

    // Second client subscribes, then opens the thread mid-turn.
    let client2_sub = engine.subscribe(desktop());
    let mid_open = engine
        .call(&desktop(), "thread.open", json!({ "id": tid }))
        .unwrap();
    let mut c2_thread: Thread = serde_json::from_value(mid_open["thread"].clone()).unwrap();
    let mut c2_items: Vec<Item> = serde_json::from_value(mid_open["items"].clone()).unwrap();
    let c2_cursor: Cursor = serde_json::from_value(mid_open["cursor"].clone()).unwrap();

    // Verify in-memory streaming text was overlaid (not empty SQLite text!).
    let expected_pre: String = (0..25).map(|i| format!("pre{i} ")).collect();
    let streaming_item = c2_items
        .iter()
        .find(|i| matches!(i.kind, ItemKind::AssistantMessage { .. }))
        .expect("assistant item in mid-turn snapshot");
    assert_eq!(streaming_item.status, ItemStatus::InProgress);
    assert!(matches!(
        &streaming_item.kind,
        ItemKind::AssistantMessage { text, truncated: false } if text == &expected_pre
    ));

    // Release provider to stream the second half and finish the turn.
    {
        let (lock, cv) = &*proceed;
        *lock.lock().unwrap() = true;
        cv.notify_all();
    }

    // Apply ONLY operations strictly after c2_cursor.seq until the turn returns to Idle.
    let mut applied_after_cursor = 0usize;
    let envs = recv_until(
        &client2_sub,
        WAIT,
        |e| matches!(&e.op, Op::ThreadUpsert { thread: t } if t.id == tid && t.state == ThreadState::Idle && t.turn == 1),
    );
    for env in &envs {
        assert_eq!(env.epoch, c2_cursor.epoch);
        if env.seq > c2_cursor.seq {
            applied_after_cursor += 1;
            apply_op_to_thread_view(&mut c2_thread, &mut c2_items, &env.op);
        }
    }
    assert!(applied_after_cursor > 0);

    // Ask again later and assert exact state equality!
    let final_open = engine
        .call(&desktop(), "thread.open", json!({ "id": tid }))
        .unwrap();
    let final_thread: Thread = serde_json::from_value(final_open["thread"].clone()).unwrap();
    let final_items: Vec<Item> = serde_json::from_value(final_open["items"].clone()).unwrap();

    assert_eq!(c2_thread, final_thread);
    assert_eq!(c2_items, final_items);

    engine.shutdown();
}

#[test]
fn replay_since_events_resync_after_5000_ops_and_other_epoch_and_lagging_subscription() {
    let tmp = tempdir().unwrap();
    let engine = new_engine(tmp.path());

    let proj_dir = tmp.path().join("proj");
    std::fs::create_dir_all(&proj_dir).unwrap();
    let proj_id = engine
        .call(
            &desktop(),
            "project.add",
            json!({ "path": proj_dir.to_string_lossy() }),
        )
        .unwrap()["project"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let tid = engine
        .call(
            &desktop(),
            "thread.create",
            json!({ "projectId": proj_id, "agent": "claude", "access": "edit" }),
        )
        .unwrap()["thread"]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // Another epoch -> Resync.
    let other_epoch = Cursor {
        epoch: "different-epoch".to_owned(),
        seq: 0,
    };
    assert_eq!(engine.since(&desktop(), &other_epoch), Replay::Resync);

    // Current cursor -> empty Events. A device comes in here too: a replay starts at its snapshot.
    let c0 = engine.cursor();
    engine
        .call(&device("dev-1"), "state.get", json!({}))
        .unwrap();
    assert_eq!(engine.since(&desktop(), &c0), Replay::Events(vec![]));

    // A few ops -> since returns exact events; device sees nothing while phone=false.
    for i in 0..5 {
        engine
            .call(
                &desktop(),
                "thread.update",
                json!({ "id": tid, "title": format!("T-{i}") }),
            )
            .unwrap();
    }
    match engine.since(&desktop(), &c0) {
        Replay::Events(evs) => {
            assert_eq!(evs.len(), 5);
            assert_eq!(evs[0].seq, c0.seq + 1);
            assert_eq!(evs[4].seq, c0.seq + 5);
        }
        Replay::Resync => panic!("expected Replay::Events"),
    }
    assert_eq!(engine.since(&device("dev-1"), &c0), Replay::Events(vec![]));

    // Lagging subscription: keep a desktop subscription without reading while pushing 5000 ops.
    let lagging_sub = engine.subscribe(desktop());
    let healthy_sub = engine.subscribe(desktop());
    let c_before_5000 = engine.cursor();

    for i in 0..5000 {
        engine
            .call(
                &desktop(),
                "thread.update",
                json!({ "id": tid, "title": format!("Bulk-{i}") }),
            )
            .unwrap();
        // Keep healthy_sub drained so it never lags.
        while healthy_sub.try_recv().is_ok() {}
    }

    // Cursor from before 5000 ops has fallen out of the 4096-entry REPLAY buffer -> Resync.
    assert_eq!(engine.since(&desktop(), &c_before_5000), Replay::Resync);

    // A cursor within the last 4096 ops still replays cleanly.
    let c_recent = Cursor {
        epoch: c_before_5000.epoch.clone(),
        seq: engine.cursor().seq - 10,
    };
    match engine.since(&desktop(), &c_recent) {
        Replay::Events(evs) => assert_eq!(evs.len(), 10),
        Replay::Resync => panic!("expected Replay::Events for recent cursor"),
    }

    // The unread subscription (> 2048 ops) ended for lagging, NOT engine stop.
    assert!(lagging_sub.lagged());
    assert_eq!(lagging_sub.recv(), Err(SubscriptionEnded::Lagged));

    // The drained subscription is still alive until shutdown, when it ends as Closed (not Lagged).
    assert!(!healthy_sub.lagged());
    engine.shutdown();
    assert!(!healthy_sub.lagged());
    assert_eq!(healthy_sub.recv(), Err(SubscriptionEnded::Closed));
}

struct CoalesceBurstProvider {
    words: usize,
    hold_after_burst: Option<Arc<(Mutex<bool>, Condvar)>>,
}

impl Provider for CoalesceBurstProvider {
    fn capabilities(&self) -> Capabilities {
        FakeProvider::new(Duration::ZERO).capabilities()
    }

    fn models(&self, _: Option<&str>) -> Vec<Model> {
        vec![]
    }

    fn run_turn(&self, _request: &TurnRequest, sink: &dyn Sink, _stop: &Stop) -> TurnEnd {
        sink.event(ProviderEvent::Started {
            key: "burst".to_owned(),
            kind: ItemKind::AssistantMessage {
                text: String::new(),
                truncated: false,
            },
        });
        for i in 0..self.words {
            let chunk = if i == 0 {
                format!("w{i}")
            } else {
                format!(" w{i}")
            };
            sink.event(ProviderEvent::Append {
                key: "burst".to_owned(),
                field: AppendField::Text,
                chunk,
            });
        }

        if let Some(gate) = &self.hold_after_burst {
            let (lock, cv) = &**gate;
            let mut released = lock.lock().unwrap();
            while !*released {
                released = cv.wait(released).unwrap();
            }
        }

        // Emit another item for this thread right after the burst: it MUST NOT overtake the text.
        sink.event(ProviderEvent::Started {
            key: "after-burst".to_owned(),
            kind: ItemKind::ToolCall {
                tool: ToolKind::Read,
                title: "follow-up".to_owned(),
                input: None,
                output: None,
                truncated: false,
                exit_code: None,
                diffs: vec![],
            },
        });
        TurnEnd::Completed
    }
}

#[test]
fn coalescing_merges_200_chunks_and_preserves_thread_order() {
    let tmp = tempdir().unwrap();
    let store = Store::open(tmp.path(), LockBy::Cli).unwrap();
    let mut providers: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
    providers.insert(
        Agent::Claude,
        Arc::new(CoalesceBurstProvider {
            words: 200,
            hold_after_burst: None,
        }),
    );
    let engine = rights::allowing(Engine::new(store, providers).unwrap());

    let proj_dir = tmp.path().join("proj");
    std::fs::create_dir_all(&proj_dir).unwrap();
    let proj_id = engine
        .call(
            &desktop(),
            "project.add",
            json!({ "path": proj_dir.to_string_lossy() }),
        )
        .unwrap()["project"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let tid = engine
        .call(
            &desktop(),
            "thread.create",
            json!({ "projectId": proj_id, "agent": "claude", "access": "edit" }),
        )
        .unwrap()["thread"]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let sub = engine.subscribe(desktop());
    engine
        .call(
            &desktop(),
            "thread.send",
            json!({ "id": tid, "clientMsgId": "m-burst", "text": "go" }),
        )
        .unwrap();

    let envs = recv_until(
        &sub,
        WAIT,
        |e| matches!(&e.op, Op::ThreadUpsert { thread: t } if t.id == tid && t.state == ThreadState::Idle && t.turn == 1),
    );

    let mut append_indices = Vec::new();
    let mut joined = String::new();
    let mut first_chunk = None;
    let mut tool_upsert_idx = None;
    let mut assistant_done_idx = None;

    for (idx, env) in envs.iter().enumerate() {
        match &env.op {
            Op::ItemAppend { chunk, .. } => {
                if first_chunk.is_none() {
                    first_chunk = Some(chunk.clone());
                }
                append_indices.push(idx);
                joined.push_str(chunk);
            }
            Op::ItemUpsert { item } if matches!(item.kind, ItemKind::ToolCall { .. }) => {
                if tool_upsert_idx.is_none() {
                    tool_upsert_idx = Some(idx);
                }
            }
            Op::ItemUpsert { item }
                if matches!(item.kind, ItemKind::AssistantMessage { .. })
                    && item.status == ItemStatus::Completed =>
            {
                assistant_done_idx = Some(idx);
            }
            _ => {}
        }
    }

    let expected: String = (0..200)
        .map(|i| {
            if i == 0 {
                format!("w{i}")
            } else {
                format!(" w{i}")
            }
        })
        .collect();
    assert_eq!(first_chunk.as_deref(), Some("w0"));
    assert_eq!(joined, expected);
    // 200 chunks sent without pause must arrive as far fewer ItemAppend operations.
    assert!(
        append_indices.len() <= 10,
        "expected coalesced appends, got {}",
        append_indices.len()
    );
    // No later operation of the thread may overtake the text.
    let last_append = *append_indices.last().unwrap();
    assert!(last_append < tool_upsert_idx.unwrap());
    assert!(last_append < assistant_done_idx.unwrap());

    engine.shutdown();
}

#[test]
fn coalescing_flushes_pending_chunks_after_coalesce_window_without_other_events() {
    let tmp = tempdir().unwrap();
    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let store = Store::open(tmp.path(), LockBy::Cli).unwrap();
    let mut providers: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
    providers.insert(
        Agent::Claude,
        Arc::new(CoalesceBurstProvider {
            words: 50,
            hold_after_burst: Some(Arc::clone(&gate)),
        }),
    );
    let engine = rights::allowing(Engine::new(store, providers).unwrap());

    let proj_dir = tmp.path().join("proj");
    std::fs::create_dir_all(&proj_dir).unwrap();
    let proj_id = engine
        .call(
            &desktop(),
            "project.add",
            json!({ "path": proj_dir.to_string_lossy() }),
        )
        .unwrap()["project"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let tid = engine
        .call(
            &desktop(),
            "thread.create",
            json!({ "projectId": proj_id, "agent": "claude", "access": "edit" }),
        )
        .unwrap()["thread"]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let sub = engine.subscribe(desktop());
    engine
        .call(
            &desktop(),
            "thread.send",
            json!({ "id": tid, "clientMsgId": "m-timer-coalesce", "text": "go" }),
        )
        .unwrap();

    let expected: String = (0..50)
        .map(|i| {
            if i == 0 {
                format!("w{i}")
            } else {
                format!(" w{i}")
            }
        })
        .collect();

    // Without releasing the turn, all 50 chunks must arrive via the 50ms coalesce timer.
    let mut joined = String::new();
    let mut append_count = 0usize;
    recv_until(&sub, WAIT, |e| {
        if let Op::ItemAppend { chunk, .. } = &e.op {
            append_count += 1;
            joined.push_str(chunk);
        }
        joined == expected
    });
    assert!(
        append_count < 10,
        "expected timer-coalesced appends, got {append_count}"
    );

    // Release turn cleanly.
    {
        let (lock, cv) = &*gate;
        *lock.lock().unwrap() = true;
        cv.notify_all();
    }
    recv_until(
        &sub,
        WAIT,
        |e| matches!(&e.op, Op::ThreadUpsert { thread: t } if t.id == tid && t.state == ThreadState::Idle),
    );
    engine.shutdown();
}

#[test]
fn engine_new_returns_error_when_store_recover_fails() {
    let tmp = tempdir().unwrap();
    let store = Store::open(tmp.path(), LockBy::Cli).unwrap();
    store.fail_writes_after(0, 1);
    let err = match Engine::new(store, claude_fake_providers()) {
        Ok(_) => panic!("expected Engine::new to fail when store.recover() fails"),
        Err(err) => err,
    };
    assert!(matches!(err, EngineError::Store(_)));
}

struct FailMidTurnProvider {
    started_gate: Arc<(Mutex<bool>, Condvar)>,
    emit_next_gate: Arc<(Mutex<bool>, Condvar)>,
    observed_stop: Arc<AtomicBool>,
}

impl Provider for FailMidTurnProvider {
    fn capabilities(&self) -> Capabilities {
        FakeProvider::new(Duration::ZERO).capabilities()
    }

    fn models(&self, _: Option<&str>) -> Vec<Model> {
        vec![]
    }

    fn run_turn(&self, _request: &TurnRequest, sink: &dyn Sink, stop: &Stop) -> TurnEnd {
        sink.event(ProviderEvent::Started {
            key: "first".to_owned(),
            kind: ItemKind::AssistantMessage {
                text: String::new(),
                truncated: false,
            },
        });
        {
            let (lock, cv) = &*self.started_gate;
            *lock.lock().unwrap() = true;
            cv.notify_all();
        }
        {
            let (lock, cv) = &*self.emit_next_gate;
            let mut ready = lock.lock().unwrap();
            while !*ready {
                ready = cv.wait(ready).unwrap();
            }
        }
        // Trigger a store write (append_item) while the store is failing.
        sink.event(ProviderEvent::Started {
            key: "second-fails-store".to_owned(),
            kind: ItemKind::AssistantMessage {
                text: "boom".to_owned(),
                truncated: false,
            },
        });
        if stop.wait(WAIT) {
            self.observed_stop.store(true, Ordering::SeqCst);
            TurnEnd::Interrupted
        } else {
            TurnEnd::Completed
        }
    }
}

#[test]
fn mid_turn_store_error_fails_turn_stops_provider_and_leaves_thread_failed() {
    let tmp = tempdir().unwrap();
    let started_gate = Arc::new((Mutex::new(false), Condvar::new()));
    let emit_next_gate = Arc::new((Mutex::new(false), Condvar::new()));
    let observed_stop = Arc::new(AtomicBool::new(false));
    let store = Store::open(tmp.path(), LockBy::Cli).unwrap();
    let mut providers: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
    providers.insert(
        Agent::Claude,
        Arc::new(FailMidTurnProvider {
            started_gate: Arc::clone(&started_gate),
            emit_next_gate: Arc::clone(&emit_next_gate),
            observed_stop: Arc::clone(&observed_stop),
        }),
    );
    let engine = rights::allowing(Engine::new(store, providers).unwrap());

    let proj_dir = tmp.path().join("proj");
    std::fs::create_dir_all(&proj_dir).unwrap();
    let proj_id = engine
        .call(
            &desktop(),
            "project.add",
            json!({ "path": proj_dir.to_string_lossy() }),
        )
        .unwrap()["project"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let tid = engine
        .call(
            &desktop(),
            "thread.create",
            json!({ "projectId": proj_id, "agent": "claude", "access": "edit" }),
        )
        .unwrap()["thread"]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let sub = engine.subscribe(desktop());
    engine
        .call(
            &desktop(),
            "thread.send",
            json!({ "id": tid, "clientMsgId": "m-store-fail", "text": "go" }),
        )
        .unwrap();

    {
        let (lock, cv) = &*started_gate;
        let mut ready = lock.lock().unwrap();
        while !*ready {
            let (guard, res) = cv.wait_timeout(ready, WAIT).unwrap();
            assert!(!res.timed_out());
            ready = guard;
        }
    }

    // Fail the next store write (the provider's second `Started` event).
    engine
        .with_store(|s| {
            s.fail_writes_after(0, 1);
            Ok(())
        })
        .unwrap();

    {
        let (lock, cv) = &*emit_next_gate;
        *lock.lock().unwrap() = true;
        cv.notify_all();
    }

    let envs = recv_until(
        &sub,
        WAIT,
        |e| matches!(&e.op, Op::ThreadUpsert { thread: t } if t.id == tid && t.state == ThreadState::Failed),
    );
    let failed_env_thread = envs
        .iter()
        .rev()
        .find_map(|e| match &e.op {
            Op::ThreadUpsert { thread } if thread.id == tid => Some(thread.clone()),
            _ => None,
        })
        .unwrap();
    let err = failed_env_thread.error.expect("thread failure");
    assert_eq!(err.class, FailureClass::Unknown);
    assert_eq!(err.text, "Relay could not save this session.");

    // Provider must have been told to stop.
    let deadline = Instant::now() + WAIT;
    while !observed_stop.load(Ordering::SeqCst) {
        assert!(
            Instant::now() < deadline,
            "provider was not stopped on mid-turn store error"
        );
        std::thread::sleep(Duration::from_millis(5));
    }

    // Stored thread and message reflect the failure.
    let stored = engine.with_store(|s| s.thread(&tid)).unwrap().unwrap();
    assert_eq!(stored.state, ThreadState::Failed);
    let stored_err = stored.error.unwrap();
    assert_eq!(stored_err.class, FailureClass::Unknown);
    assert_eq!(stored_err.text, "Relay could not save this session.");
    assert_eq!(
        engine
            .with_store(|s| s.message("m-store-fail"))
            .unwrap()
            .unwrap()
            .state,
        MessageState::Failed
    );

    engine.shutdown();
}

#[test]
fn partway_turn_start_failure_marks_thread_and_message_failed() {
    let tmp = tempdir().unwrap();
    let engine = new_engine(tmp.path());

    let proj_dir = tmp.path().join("proj");
    std::fs::create_dir_all(&proj_dir).unwrap();
    let proj_id = engine
        .call(
            &desktop(),
            "project.add",
            json!({ "path": proj_dir.to_string_lossy() }),
        )
        .unwrap()["project"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let tid = engine
        .call(
            &desktop(),
            "thread.create",
            json!({ "projectId": proj_id, "agent": "claude", "access": "edit" }),
        )
        .unwrap()["thread"]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let sub = engine.subscribe(desktop());

    // During `thread.send`:
    //   write 0 = enqueue(message)
    //   write 1 = start_turn(thread Running, UserMessage item, message started)  <-- fails here
    //   write 2 = the failed start (message and thread Failed) succeeds.
    engine
        .with_store(|s| {
            s.fail_writes_after(1, 1);
            Ok(())
        })
        .unwrap();

    // The message was stored, so the send succeeded: the answer says that it failed to start,
    // and the page never sends it again as a new message.
    let answer = engine
        .call(
            &desktop(),
            "thread.send",
            json!({ "id": tid, "clientMsgId": "m-partway", "text": "say hi" }),
        )
        .unwrap();
    assert_eq!(answer["message"]["id"], "m-partway");
    assert_eq!(answer["message"]["state"], "failed");
    assert_eq!(answer["queued"], false);

    let stored_thread = engine.with_store(|s| s.thread(&tid)).unwrap().unwrap();
    assert_eq!(stored_thread.state, ThreadState::Failed);
    let reason = stored_thread.error.expect("failure reason on thread");
    assert_eq!(reason.text, "Relay could not save this session.");
    assert_eq!(stored_thread.turn, 0);
    assert!(
        engine
            .with_store(|s| s.items(&tid, None, 10))
            .unwrap()
            .is_empty()
    );

    let stored_msg = engine
        .with_store(|s| s.message("m-partway"))
        .unwrap()
        .unwrap();
    assert_eq!(stored_msg.state, MessageState::Failed);

    // The stream shows the failure, and never a start that was not saved.
    let envs = recv_until(
        &sub,
        WAIT,
        |e| matches!(&e.op, Op::ThreadUpsert { thread: t } if t.id == tid && t.state == ThreadState::Failed),
    );
    assert!(!envs.iter().any(|e| matches!(
        &e.op,
        Op::ThreadUpsert { thread: t } if t.id == tid && t.state == ThreadState::Running
    ) || matches!(&e.op, Op::ItemUpsert { .. })));

    engine.shutdown();
}

#[test]
fn periodic_flush_store_error_mid_turn_fails_and_stops_provider() {
    struct StreamHoldAndTrackStop {
        observed_stop: Arc<AtomicBool>,
        appended: Arc<AtomicUsize>,
    }

    impl Provider for StreamHoldAndTrackStop {
        fn capabilities(&self) -> Capabilities {
            FakeProvider::new(Duration::ZERO).capabilities()
        }

        fn models(&self, _: Option<&str>) -> Vec<Model> {
            vec![]
        }

        fn run_turn(&self, _request: &TurnRequest, sink: &dyn Sink, stop: &Stop) -> TurnEnd {
            sink.event(ProviderEvent::Started {
                key: "s".to_owned(),
                kind: ItemKind::AssistantMessage {
                    text: String::new(),
                    truncated: false,
                },
            });
            sink.event(ProviderEvent::Append {
                key: "s".to_owned(),
                field: AppendField::Text,
                chunk: "dirty text".to_owned(),
            });
            self.appended.fetch_add(1, Ordering::SeqCst);
            if stop.wait(WAIT) {
                self.observed_stop.store(true, Ordering::SeqCst);
                TurnEnd::Interrupted
            } else {
                TurnEnd::Completed
            }
        }
    }

    let tmp = tempdir().unwrap();
    let observed_stop = Arc::new(AtomicBool::new(false));
    let appended = Arc::new(AtomicUsize::new(0));
    let store = Store::open(tmp.path(), LockBy::Cli).unwrap();
    let mut providers: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
    providers.insert(
        Agent::Claude,
        Arc::new(StreamHoldAndTrackStop {
            observed_stop: Arc::clone(&observed_stop),
            appended: Arc::clone(&appended),
        }),
    );
    let engine = rights::allowing(Engine::new(store, providers).unwrap());
    engine.set_flush_every(Duration::from_millis(60));

    let proj_dir = tmp.path().join("proj");
    std::fs::create_dir_all(&proj_dir).unwrap();
    let proj_id = engine
        .call(
            &desktop(),
            "project.add",
            json!({ "path": proj_dir.to_string_lossy() }),
        )
        .unwrap()["project"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let tid = engine
        .call(
            &desktop(),
            "thread.create",
            json!({ "projectId": proj_id, "agent": "claude", "access": "edit" }),
        )
        .unwrap()["thread"]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let sub = engine.subscribe(desktop());
    engine
        .call(
            &desktop(),
            "thread.send",
            json!({ "id": tid, "clientMsgId": "m-flush-fail", "text": "go" }),
        )
        .unwrap();

    recv_until(&sub, WAIT, |e| matches!(&e.op, Op::ItemAppend { .. }));
    // Arm store failure before the 60ms background flush fires.
    engine
        .with_store(|s| {
            s.fail_writes_after(0, 1);
            Ok(())
        })
        .unwrap();

    recv_until(
        &sub,
        WAIT,
        |e| matches!(&e.op, Op::ThreadUpsert { thread: t } if t.id == tid && t.state == ThreadState::Failed),
    );
    let deadline = Instant::now() + WAIT;
    while !observed_stop.load(Ordering::SeqCst) {
        assert!(Instant::now() < deadline, "provider not stopped");
        std::thread::sleep(Duration::from_millis(5));
    }
    let stored = engine.with_store(|s| s.thread(&tid)).unwrap().unwrap();
    assert_eq!(stored.state, ThreadState::Failed);
    assert_eq!(
        stored.error.as_ref().map(|e| (e.class, e.text.as_str())),
        Some((FailureClass::Unknown, "Relay could not save this session."))
    );

    engine.shutdown();
}

#[test]
fn thread_send_accepts_20000_multibyte_chars_and_rejects_20001() {
    let tmp = tempdir().unwrap();
    let engine = new_engine(tmp.path());

    let proj_dir = tmp.path().join("proj");
    std::fs::create_dir_all(&proj_dir).unwrap();
    let proj_id = engine
        .call(
            &desktop(),
            "project.add",
            json!({ "path": proj_dir.to_string_lossy() }),
        )
        .unwrap()["project"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let tid = engine
        .call(
            &desktop(),
            "thread.create",
            json!({ "projectId": proj_id, "agent": "claude", "access": "edit" }),
        )
        .unwrap()["thread"]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // 20_000 multibyte chars (> 20_000 bytes) must be accepted.
    let ok_text = "ğ".repeat(20_000);
    assert!(ok_text.len() > 20_000);
    let res: Value = engine
        .call(
            &desktop(),
            "thread.send",
            json!({ "id": tid, "clientMsgId": "m-20k", "text": ok_text }),
        )
        .unwrap();
    assert_eq!(res["message"]["id"], "m-20k");

    // 20_001 chars must be rejected as Invalid.
    let too_long = "ğ".repeat(20_001);
    let err = engine
        .call(
            &desktop(),
            "thread.send",
            json!({ "id": tid, "clientMsgId": "m-20k1", "text": too_long }),
        )
        .unwrap_err();
    assert_eq!(err.code, ApiCode::Invalid);

    engine.shutdown();
}

#[test]
fn default_policy_blocks_accounts_and_full_access_on_phone() {
    let tmp = tempdir().unwrap();
    let engine = new_engine(tmp.path());

    let proj_dir = tmp.path().join("proj");
    std::fs::create_dir_all(&proj_dir).unwrap();
    let proj_id = engine
        .call(
            &desktop(),
            "project.add",
            json!({ "path": proj_dir.to_string_lossy() }),
        )
        .unwrap()["project"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    engine
        .call(
            &desktop(),
            "project.phone",
            json!({ "id": proj_id, "on": true }),
        )
        .unwrap();

    let phone = device("iphone-default");
    // Default Policy::full_on_phone is false: a phone never uses full access unless the host
    // says so.
    let err = engine
        .call(
            &phone,
            "thread.create",
            json!({ "projectId": proj_id, "agent": "claude", "access": "full" }),
        )
        .unwrap_err();
    assert_eq!(err.code, ApiCode::Forbidden);
    let thread = engine
        .call(
            &phone,
            "thread.create",
            json!({ "projectId": proj_id, "agent": "claude", "access": "edit" }),
        )
        .unwrap();
    let err = engine
        .call(
            &phone,
            "thread.send",
            json!({
                "id": thread["thread"]["id"],
                "clientMsgId": "m-full",
                "text": "hi",
                "options": { "access": "full" }
            }),
        )
        .unwrap_err();
    assert_eq!(err.code, ApiCode::Forbidden);

    // Default Policy::account_on_phone is false: to a phone, the account is not there.
    let err = engine
        .call(
            &phone,
            "thread.create",
            json!({
                "projectId": proj_id,
                "agent": "claude",
                "accountId": "acct-1",
                "access": "edit"
            }),
        )
        .unwrap_err();
    assert_eq!(err.code, ApiCode::NotFound);

    engine.shutdown();
}

#[test]
fn project_remove_stops_running_turn_and_routes_removals_by_phone_flag() {
    let tmp = tempdir().unwrap();
    let engine = new_engine(tmp.path());

    let p_vis_dir = tmp.path().join("vis");
    let p_hid_dir = tmp.path().join("hid");
    std::fs::create_dir_all(&p_vis_dir).unwrap();
    std::fs::create_dir_all(&p_hid_dir).unwrap();

    let p_vis = engine
        .call(
            &desktop(),
            "project.add",
            json!({ "path": p_vis_dir.to_string_lossy() }),
        )
        .unwrap()["project"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    engine
        .call(
            &desktop(),
            "project.phone",
            json!({ "id": p_vis, "on": true }),
        )
        .unwrap();
    let t_vis = engine
        .call(
            &desktop(),
            "thread.create",
            json!({ "projectId": p_vis, "agent": "claude", "access": "edit" }),
        )
        .unwrap()["thread"]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let p_hid = engine
        .call(
            &desktop(),
            "project.add",
            json!({ "path": p_hid_dir.to_string_lossy() }),
        )
        .unwrap()["project"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let t_hid = engine
        .call(
            &desktop(),
            "thread.create",
            json!({ "projectId": p_hid, "agent": "claude", "access": "edit" }),
        )
        .unwrap()["thread"]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let desk_sub = engine.subscribe(desktop());
    let phone_sub = engine.subscribe(device("phone-rm"));

    // Start a waiting turn inside the phone-visible project.
    engine
        .call(
            &desktop(),
            "thread.send",
            json!({ "id": t_vis, "clientMsgId": "m-wait-rm", "text": "wait" }),
        )
        .unwrap();
    recv_until(
        &desk_sub,
        WAIT,
        |e| matches!(&e.op, Op::ThreadUpsert { thread: t } if t.id == t_vis && t.state == ThreadState::Running),
    );
    while phone_sub.try_recv().is_ok() {}

    // Remove phone-visible project -> stops running turn, phone receives ThreadRemove + ProjectRemove.
    engine
        .call(&desktop(), "project.remove", json!({ "id": p_vis }))
        .unwrap();
    let phone_rm = recv_until(
        &phone_sub,
        WAIT,
        |e| matches!(&e.op, Op::ProjectRemove { id } if id == &p_vis),
    );
    assert!(
        phone_rm
            .iter()
            .any(|e| e.op == Op::ThreadRemove { id: t_vis.clone() })
    );

    // Remove hidden project -> phone receives NOTHING.
    engine
        .call(&desktop(), "project.remove", json!({ "id": p_hid }))
        .unwrap();
    recv_until(
        &desk_sub,
        WAIT,
        |e| matches!(&e.op, Op::ProjectRemove { id } if id == &p_hid),
    );
    assert!(phone_sub.try_recv().is_err());
    assert!(engine.with_store(|s| s.thread(&t_hid)).unwrap().is_none());

    engine.shutdown();
}

#[test]
fn replay_since_for_device_omits_hidden_project_updates_and_delivers_phone_off_removals() {
    let tmp = tempdir().unwrap();
    let engine = new_engine(tmp.path());

    let proj_dir = tmp.path().join("proj");
    std::fs::create_dir_all(&proj_dir).unwrap();
    let proj_id = engine
        .call(
            &desktop(),
            "project.add",
            json!({ "path": proj_dir.to_string_lossy() }),
        )
        .unwrap()["project"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    engine
        .call(
            &desktop(),
            "project.phone",
            json!({ "id": proj_id, "on": true }),
        )
        .unwrap();
    let tid = engine
        .call(
            &desktop(),
            "thread.create",
            json!({ "projectId": proj_id, "agent": "claude", "access": "edit" }),
        )
        .unwrap()["thread"]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // The device's own snapshot: a replay starts no earlier.
    let snapshot = engine
        .call(&device("dev-1"), "state.get", json!({}))
        .unwrap();
    let cursor_while_on: Cursor = serde_json::from_value(snapshot["cursor"].clone()).unwrap();

    // Update thread while phone is on, then turn phone off.
    engine
        .call(
            &desktop(),
            "thread.update",
            json!({ "id": tid, "title": "Secret after off" }),
        )
        .unwrap();
    engine
        .call(
            &desktop(),
            "project.phone",
            json!({ "id": proj_id, "on": false }),
        )
        .unwrap();

    match engine.since(&device("dev-1"), &cursor_while_on) {
        Replay::Events(evs) => {
            assert!(!evs.iter().any(|e| matches!(&e.op, Op::ThreadUpsert { .. })));
            assert!(
                evs.iter()
                    .any(|e| e.op == Op::ThreadRemove { id: tid.clone() })
            );
            assert!(evs.iter().any(|e| e.op
                == Op::ProjectRemove {
                    id: proj_id.clone()
                }));
        }
        Replay::Resync => panic!("expected Replay::Events"),
    }

    engine.shutdown();
}

#[test]
fn queued_message_options_apply_to_thread_when_its_turn_starts() {
    let tmp = tempdir().unwrap();
    let engine = new_engine(tmp.path());

    let proj_dir = tmp.path().join("proj");
    std::fs::create_dir_all(&proj_dir).unwrap();
    let proj_id = engine
        .call(
            &desktop(),
            "project.add",
            json!({ "path": proj_dir.to_string_lossy() }),
        )
        .unwrap()["project"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let tid = engine
        .call(
            &desktop(),
            "thread.create",
            json!({
                "projectId": proj_id,
                "agent": "claude",
                "model": "fake-pro",
                "effort": "medium",
                "access": "edit"
            }),
        )
        .unwrap()["thread"]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let sub = engine.subscribe(desktop());
    engine
        .call(
            &desktop(),
            "thread.send",
            json!({ "id": tid, "clientMsgId": "m-1", "text": "question hold?" }),
        )
        .unwrap();
    let q_envs = recv_until(
        &sub,
        WAIT,
        |e| matches!(&e.op, Op::ThreadUpsert { thread: t } if t.id == tid && t.state == ThreadState::WaitingInput),
    );
    let q_id = q_envs
        .iter()
        .find_map(|e| match &e.op {
            Op::ItemUpsert { item } if matches!(item.kind, ItemKind::Question { .. }) => {
                Some(item.id.clone())
            }
            _ => None,
        })
        .unwrap();

    // Queue second message with different options: thread keeps old options while queued.
    let sent2 = engine
        .call(
            &desktop(),
            "thread.send",
            json!({
                "id": tid,
                "clientMsgId": "m-2",
                "text": "say switched",
                "options": { "model": "fake-fast", "access": "read" }
            }),
        )
        .unwrap();
    assert_eq!(sent2["queued"], true);
    let mid_thread = engine.with_store(|s| s.thread(&tid)).unwrap().unwrap();
    assert_eq!(mid_thread.access, AccessMode::Edit);
    assert_eq!(mid_thread.model.as_deref(), Some("fake-pro"));

    // Finish turn 1 -> turn 2 starts and thread takes the queued message's options.
    engine
        .call(
            &desktop(),
            "question.answer",
            json!({ "threadId": tid, "itemId": q_id, "answer": "yes" }),
        )
        .unwrap();
    recv_until(
        &sub,
        WAIT,
        |e| matches!(&e.op, Op::ThreadUpsert { thread: t } if t.id == tid && t.state == ThreadState::Idle && t.turn == 2),
    );
    let final_thread = engine.with_store(|s| s.thread(&tid)).unwrap().unwrap();
    assert_eq!(final_thread.access, AccessMode::Read);
    assert_eq!(final_thread.model.as_deref(), Some("fake-fast"));
    assert_eq!(final_thread.effort, None);

    engine.shutdown();
}

// ---- Sessions started elsewhere (B4a) ----

/// What a provider's own record of sessions started elsewhere holds, set by the test. Turns are
/// the fake's; the native id each turn was given is kept.
struct ElsewhereProvider {
    inner: FakeProvider,
    listing: Result<Vec<ExternalSession>, String>,
    /// The messages of each conversation; one missing cannot be read.
    messages: HashMap<String, Vec<ExternalMessage>>,
    /// While set, listing waits for a word on it (or for its sender to go).
    hold: Option<Mutex<std::sync::mpsc::Receiver<()>>>,
    /// The folder each call was given.
    folders: Mutex<Vec<PathBuf>>,
    turn_natives: Mutex<Vec<Option<String>>>,
}

impl ElsewhereProvider {
    fn new(agent: Agent, listing: Result<Vec<ExternalSession>, String>) -> Self {
        Self {
            inner: FakeProvider::for_agent(agent, Duration::from_millis(1)),
            listing,
            messages: HashMap::new(),
            hold: None,
            folders: Mutex::new(Vec::new()),
            turn_natives: Mutex::new(Vec::new()),
        }
    }
}

impl Provider for ElsewhereProvider {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            import: true,
            ..self.inner.capabilities()
        }
    }

    fn models(&self, account_id: Option<&str>) -> Vec<Model> {
        self.inner.models(account_id)
    }

    fn run_turn(&self, request: &TurnRequest, sink: &dyn Sink, stop: &Stop) -> TurnEnd {
        self.turn_natives
            .lock()
            .unwrap()
            .push(request.thread.native_id.clone());
        self.inner.run_turn(request, sink, stop)
    }

    fn external_sessions(
        &self,
        folder: &Path,
        _limit: usize,
    ) -> Result<Vec<ExternalSession>, String> {
        self.folders.lock().unwrap().push(folder.to_path_buf());
        if let Some(hold) = &self.hold {
            let _ = hold.lock().unwrap().recv();
        }
        self.listing.clone()
    }

    fn external_session(
        &self,
        folder: &Path,
        native_id: &str,
        _account_id: Option<&str>,
    ) -> Result<Option<ExternalSession>, String> {
        self.folders.lock().unwrap().push(folder.to_path_buf());
        Ok(self
            .listing
            .clone()?
            .into_iter()
            .find(|s| s.native_id == native_id))
    }

    fn external_messages(
        &self,
        _folder: &Path,
        native_id: &str,
        _account_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<ExternalMessage>, String> {
        assert_eq!(limit, IMPORT_MESSAGES);
        self.messages
            .get(native_id)
            .cloned()
            .ok_or_else(|| "unreadable".to_owned())
    }
}

fn elsewhere(native_id: &str, title: &str, updated_at: i64) -> ExternalSession {
    ExternalSession {
        native_id: native_id.to_owned(),
        title: title.to_owned(),
        updated_at,
        created_at: 0,
        account_id: None,
        account_name: None,
        live: false,
    }
}

#[test]
fn an_agent_runs_one_listing_at_a_time_and_a_call_again_is_answered_with_it() {
    let tmp = tempdir().unwrap();
    let store = Store::open(&tmp.path().join("store"), LockBy::Cli).unwrap();
    let (release, held) = std::sync::mpsc::channel::<()>();
    let mut codex =
        ElsewhereProvider::new(Agent::Codex, Ok(vec![elsewhere("ext-1", "Listed", 1_000)]));
    codex.hold = Some(Mutex::new(held));
    let codex = Arc::new(codex);
    let mut providers: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
    providers.insert(Agent::Codex, Arc::clone(&codex) as Arc<dyn Provider>);
    let engine = rights::allowing(Engine::new(store, providers).unwrap());
    engine.set_external_wait(Duration::from_millis(200));

    let project = |name: &str| {
        let folder = tmp.path().join(name);
        std::fs::create_dir_all(&folder).unwrap();
        engine
            .call(
                &desktop(),
                "project.add",
                json!({ "path": folder.to_string_lossy() }),
            )
            .unwrap()["project"]["id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let (first, second) = (project("one"), project("two"));
    let list = |project_id: &str| {
        engine
            .call(
                &desktop(),
                "external.list",
                json!({ "projectId": project_id }),
            )
            .unwrap()
    };
    let asked = || codex.folders.lock().unwrap().len();

    // The listing does not answer within the wait: the agent is named, and it goes on.
    assert_eq!(list(&first)["failed"], json!(["codex"]));
    assert_eq!(asked(), 1);
    // Asked again meanwhile, for the same folder or another: no second listing starts.
    assert_eq!(list(&first)["failed"], json!(["codex"]));
    assert_eq!(list(&second)["failed"], json!(["codex"]));
    assert_eq!(asked(), 1);

    // Once it is over, the other folder's listing runs, and then a call answers at once.
    drop(release);
    let deadline = Instant::now() + Duration::from_secs(10);
    while asked() < 2 {
        assert!(Instant::now() < deadline, "the second listing never ran");
        std::thread::sleep(Duration::from_millis(10));
    }
    let listed = list(&first);
    assert_eq!(listed["failed"], json!([]));
    assert_eq!(listed["sessions"][0]["nativeId"], "ext-1");
    engine.shutdown();
}

#[test]
fn sessions_started_elsewhere_are_listed_and_imported_on_the_desktop_only() {
    let tmp = tempdir().unwrap();
    let store = Store::open(&tmp.path().join("store"), LockBy::Cli).unwrap();
    let folder = tmp.path().join("repo");
    std::fs::create_dir_all(&folder).unwrap();

    let mut codex = ElsewhereProvider::new(
        Agent::Codex,
        Ok(vec![
            elsewhere("ext-old", "", 1_000),
            ExternalSession {
                live: true,
                ..elsewhere("ext-new", "Fix the build", 3_000)
            },
            elsewhere("ext-unread", "Cannot be read", 2_000),
        ]),
    );
    let long = "y".repeat(relay_agents::model::MAX_TEXT + 10);
    codex.messages.insert(
        "ext-old".to_owned(),
        vec![
            ExternalMessage {
                from_owner: true,
                text: "  Add a login form\nwith two fields".to_owned(),
                at: None,
            },
            ExternalMessage {
                from_owner: false,
                text: long,
                at: Some(5),
            },
            ExternalMessage {
                from_owner: true,
                text: "Thanks".to_owned(),
                at: None,
            },
        ],
    );
    let codex = Arc::new(codex);
    let agy = Arc::new(ElsewhereProvider::new(
        Agent::Antigravity,
        Err("agy is broken".to_owned()),
    ));
    let (release, held) = std::sync::mpsc::channel::<()>();
    let mut claude = ElsewhereProvider::new(Agent::Claude, Ok(vec![elsewhere("c-1", "x", 9)]));
    claude.hold = Some(Mutex::new(held));
    let claude = Arc::new(claude);

    let mut providers: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
    providers.insert(Agent::Codex, Arc::clone(&codex) as Arc<dyn Provider>);
    providers.insert(Agent::Antigravity, Arc::clone(&agy) as Arc<dyn Provider>);
    providers.insert(Agent::Claude, Arc::clone(&claude) as Arc<dyn Provider>);
    let engine = rights::allowing(Engine::new(store, providers).unwrap());
    engine.set_external_wait(Duration::from_millis(300));
    let sub = engine.subscribe(desktop());

    let project_id = engine
        .call(
            &desktop(),
            "project.add",
            json!({ "path": folder.to_string_lossy() }),
        )
        .unwrap()["project"]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // A paired device may neither list nor import, even in a project open to phones.
    engine
        .call(
            &desktop(),
            "project.phone",
            json!({ "id": project_id, "on": true }),
        )
        .unwrap();
    for (method, params) in [
        ("external.list", json!({ "projectId": project_id })),
        (
            "thread.import",
            json!({ "projectId": project_id, "agent": "codex", "nativeId": "ext-old" }),
        ),
    ] {
        let err = engine.call(&device("phone-1"), method, params).unwrap_err();
        assert_eq!(err.code, ApiCode::Forbidden, "{method}");
    }
    assert!(codex.folders.lock().unwrap().is_empty());

    // One agent fails and one never answers: the other still answers, newest first, and both
    // are named.
    let started = Instant::now();
    let listed = engine
        .call(
            &desktop(),
            "external.list",
            json!({ "projectId": project_id }),
        )
        .unwrap();
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(listed["failed"], json!(["claude", "antigravity"]));
    let ids: Vec<&str> = listed["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["nativeId"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["ext-new", "ext-unread", "ext-old"]);
    assert_eq!(
        listed["sessions"][0],
        json!({
            "agent": "codex", "nativeId": "ext-new", "title": "Fix the build",
            "updatedAt": 3_000, "live": true,
        })
    );
    let project_path = engine
        .with_store(|s| s.project(&project_id))
        .unwrap()
        .unwrap()
        .path;
    assert_eq!(
        codex.folders.lock().unwrap().as_slice(),
        [PathBuf::from(&project_path)]
    );

    // Taken over: the messages as completed items of turn 0, cut as items are, then the notice.
    let imported = engine
        .call(
            &desktop(),
            "thread.import",
            json!({ "projectId": project_id, "agent": "codex", "nativeId": "ext-old" }),
        )
        .unwrap();
    let thread: Thread = serde_json::from_value(imported["thread"].clone()).unwrap();
    assert_eq!(thread.native_id.as_deref(), Some("ext-old"));
    assert_eq!(thread.agent, Agent::Codex);
    assert_eq!(thread.title, "Add a login form");
    assert_eq!(thread.access, AccessMode::Ask);
    assert_eq!((thread.turn, thread.state), (0, ThreadState::Idle));
    let opened = engine
        .call(&desktop(), "thread.open", json!({ "id": thread.id }))
        .unwrap();
    let items: Vec<Item> = serde_json::from_value(opened["items"].clone()).unwrap();
    assert_eq!(items.len(), 4);
    assert!(
        items
            .iter()
            .all(|i| i.turn == 0 && i.status == ItemStatus::Completed)
    );
    assert!(matches!(
        &items[0].kind,
        ItemKind::UserMessage { text, client_msg_id: None, .. } if text == "  Add a login form\nwith two fields"
    ));
    assert!(matches!(
        &items[1].kind,
        ItemKind::AssistantMessage { text, truncated: true } if text.len() == relay_agents::model::MAX_TEXT
    ));
    assert!(matches!(&items[2].kind, ItemKind::UserMessage { text, .. } if text == "Thanks"));
    assert_eq!(
        items[3].kind,
        ItemKind::Notice {
            level: relay_agents::model::NoticeLevel::Info,
            code: "imported".to_owned(),
            text: "Earlier steps of this session are in Codex. This thread shows messages only up to here.".to_owned(),
        }
    );
    recv_until(&sub, WAIT, |e| {
        matches!(&e.op, Op::ItemUpsert { item } if item.thread_id == thread.id
            && matches!(&item.kind, ItemKind::Notice { code, .. } if code == "imported"))
    });

    // The same conversation again is refused with the thread that carries it; the listing names it.
    let again = engine
        .call(
            &desktop(),
            "thread.import",
            json!({ "projectId": project_id, "agent": "codex", "nativeId": "ext-old" }),
        )
        .unwrap_err();
    assert_eq!(again.code, ApiCode::Invalid);
    assert!(again.message.contains(&thread.id), "{}", again.message);
    let listed = engine
        .call(
            &desktop(),
            "external.list",
            json!({ "projectId": project_id }),
        )
        .unwrap();
    let old = listed["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["nativeId"] == "ext-old")
        .unwrap();
    assert_eq!(old["threadId"], thread.id.as_str());

    // What the agent cannot find for this folder is not created; an account is refused for an
    // agent without accounts, and an id that is no session id is refused before it is asked.
    for (params, code) in [
        (
            json!({ "projectId": project_id, "agent": "codex", "nativeId": "ext-gone" }),
            ApiCode::NotFound,
        ),
        (
            json!({ "projectId": project_id, "agent": "antigravity", "nativeId": "ext-old" }),
            ApiCode::NotFound,
        ),
        (
            json!({ "projectId": project_id, "agent": "codex", "nativeId": "ext-new", "accountId": "a" }),
            ApiCode::Invalid,
        ),
        (
            json!({ "projectId": project_id, "agent": "codex", "nativeId": "../etc" }),
            ApiCode::Invalid,
        ),
        (
            json!({ "projectId": "nope", "agent": "codex", "nativeId": "ext-new" }),
            ApiCode::NotFound,
        ),
    ] {
        let err = engine
            .call(&desktop(), "thread.import", params.clone())
            .unwrap_err();
        assert_eq!(err.code, code, "{params}");
    }
    assert_eq!(engine.with_store(|s| s.threads(true)).unwrap().len(), 1);

    // Messages that cannot be read: the thread is still made, with the notice that says so.
    let unread = engine
        .call(
            &desktop(),
            "thread.import",
            json!({ "projectId": project_id, "agent": "codex", "nativeId": "ext-unread" }),
        )
        .unwrap();
    let unread_id = unread["thread"]["id"].as_str().unwrap().to_owned();
    assert_eq!(unread["thread"]["title"], "Cannot be read");
    let unread_items = engine
        .call(&desktop(), "thread.open", json!({ "id": unread_id }))
        .unwrap()["items"]
        .clone();
    let unread_items: Vec<Item> = serde_json::from_value(unread_items).unwrap();
    assert!(matches!(
        unread_items.as_slice(),
        [Item { kind: ItemKind::Notice { level: relay_agents::model::NoticeLevel::Warning, code, .. }, .. }]
            if code == "imported-unread"
    ));

    // The next message continues the conversation in place: its turn is given the native id.
    engine
        .call(
            &desktop(),
            "thread.send",
            json!({ "id": thread.id, "clientMsgId": "m-after-import", "text": "go on" }),
        )
        .unwrap();
    recv_until(&sub, WAIT, |e| {
        matches!(&e.op, Op::ThreadUpsert { thread: t }
            if t.id == thread.id && t.state == ThreadState::Idle && t.turn == 1)
    });
    assert_eq!(
        codex.turn_natives.lock().unwrap().as_slice(),
        [Some("ext-old".to_owned())]
    );
    let after = engine
        .with_store(|s| s.thread(&thread.id))
        .unwrap()
        .unwrap();
    assert_eq!(after.title, "Add a login form");
    assert_eq!(after.native_id.as_deref(), Some("ext-old"));

    // The agent that never answered is let go.
    drop(release);
    engine.shutdown();
}

/// A project open to phones, added on the desktop: its id.
fn phone_project(engine: &Engine, dir: &Path) -> String {
    let project = engine.add_project(dir).unwrap();
    engine.set_project_phone(&project.id, true).unwrap();
    project.id
}

#[test]
fn a_model_or_effort_that_is_not_a_plain_name_is_refused_for_every_caller_before_it_is_kept() {
    let tmp = tempdir().unwrap();
    let engine = new_engine(&tmp.path().join("store"));
    let project = phone_project(&engine, tmp.path());
    let phone = device("iphone-names");
    let long_model = "m".repeat(65);
    let bad_models = [
        "--dangerously-skip-permissions",
        "gpt 5",
        "a;b",
        long_model.as_str(),
    ];
    let bad_efforts = ["--max", "x", "HIGH", "much-too-high", "thirteen-char"];

    for caller in [desktop(), phone.clone()] {
        let create = |model: Option<&str>, effort: Option<&str>| {
            engine.call(
                &caller,
                "thread.create",
                json!({
                    "projectId": project, "agent": "claude", "access": "edit",
                    "model": model, "effort": effort,
                }),
            )
        };
        for model in bad_models {
            let err = create(Some(model), None).unwrap_err();
            assert_eq!(
                (err.code, err.message.as_str()),
                (ApiCode::Invalid, "That is not a model name."),
                "{model}"
            );
        }
        for effort in bad_efforts {
            let err = create(None, Some(effort)).unwrap_err();
            assert_eq!(
                (err.code, err.message.as_str()),
                (ApiCode::Invalid, "That is not an effort level."),
                "{effort}"
            );
        }
        assert!(engine.with_store(|s| s.threads(true)).unwrap().is_empty());

        // A plain name is kept as it is, trimmed; an empty one is the CLI's own default.
        let thread =
            create(Some(" claude-opus-4-5[1m] "), Some("xhigh")).unwrap()["thread"].clone();
        assert_eq!(thread["model"], "claude-opus-4-5[1m]");
        assert_eq!(thread["effort"], "xhigh");
        let plain = create(Some(""), Some(" ")).unwrap()["thread"].clone();
        assert!(plain.get("model").is_none_or(Value::is_null), "{plain}");
        assert!(plain.get("effort").is_none_or(Value::is_null), "{plain}");
        let id = thread["id"].as_str().unwrap().to_owned();

        let send = |n: usize, model: &str, effort: &str| {
            engine.call(
                &caller,
                "thread.send",
                json!({
                    "id": id, "clientMsgId": format!("m-{n}"), "text": "hi",
                    "options": { "model": model, "effort": effort, "access": "edit" },
                }),
            )
        };
        for (n, model) in bad_models.iter().enumerate() {
            let err = send(n, model, "high").unwrap_err();
            assert_eq!(err.message, "That is not a model name.", "{model}");
        }
        for (n, effort) in bad_efforts.iter().enumerate() {
            let err = send(n, "claude-sonnet-4-5", effort).unwrap_err();
            assert_eq!(err.message, "That is not an effort level.", "{effort}");
        }
        assert!(engine.with_store(|s| s.message("m-0")).unwrap().is_none());
        for thread in engine.with_store(|s| s.threads(true)).unwrap() {
            engine.remove_thread(&thread.id).unwrap();
        }
    }

    // The engine's own calls on the desktop follow the same rule.
    let err = engine
        .create_thread(NewThread {
            project_id: project.clone(),
            agent: Agent::Claude,
            account_id: None,
            account_name: None,
            native_id: None,
            title: "Direct".to_owned(),
            model: Some("-m evil".to_owned()),
            effort: None,
            access: AccessMode::Edit,
        })
        .unwrap_err();
    assert_eq!(err.to_string(), "That is not a model name.");
    let thread = engine
        .create_thread(NewThread {
            project_id: project,
            agent: Agent::Claude,
            account_id: None,
            account_name: None,
            native_id: None,
            title: "Direct".to_owned(),
            model: None,
            effort: None,
            access: AccessMode::Edit,
        })
        .unwrap();
    let err = engine
        .send(
            &thread.id,
            NewMessage {
                id: "m-direct".to_owned(),
                text: "hi".to_owned(),
                attachments: Vec::new(),
                options: Some(TurnOptions {
                    model: None,
                    effort: Some("--yolo".to_owned()),
                    access: AccessMode::Edit,
                }),
                device: None,
            },
        )
        .unwrap_err();
    assert_eq!(err.to_string(), "That is not an effort level.");
    assert!(
        engine
            .with_store(|s| s.message("m-direct"))
            .unwrap()
            .is_none()
    );
    engine.shutdown();
}

/// Names the owner's default access for new sessions, and lets devices use full access or not.
struct DefaultAccessPolicy {
    default: Option<AccessMode>,
    full: bool,
}

impl Policy for DefaultAccessPolicy {
    fn full_on_phone(&self, _device_id: &str) -> bool {
        self.full
    }
    fn default_access(&self) -> Option<AccessMode> {
        self.default
    }
}

#[test]
fn agents_get_names_the_default_access_to_every_caller_that_may_use_it() {
    let answer = |default: Option<AccessMode>, full: bool, caller: &Caller| {
        let tmp = tempdir().unwrap();
        let store = Store::open(tmp.path(), LockBy::Cli).unwrap();
        let engine = rights::allowing(
            Engine::with_policy_and_accounts(
                store,
                claude_fake_providers(),
                Arc::new(DefaultAccessPolicy { default, full }),
                Arc::new(relay_agents::engine::NoAccounts),
            )
            .unwrap(),
        );
        let got = engine.call(caller, "agents.get", json!({})).unwrap();
        engine.shutdown();
        assert_eq!(got["agents"].as_array().unwrap().len(), 3);
        got.get("defaultAccess").cloned()
    };
    let phone = device("iphone-default-access");
    assert_eq!(answer(None, true, &desktop()), None);
    assert_eq!(answer(None, true, &phone), None);
    assert_eq!(
        answer(Some(AccessMode::Edit), false, &desktop()),
        Some(json!("edit"))
    );
    assert_eq!(
        answer(Some(AccessMode::Edit), false, &phone),
        Some(json!("edit"))
    );
    assert_eq!(
        answer(Some(AccessMode::Full), false, &desktop()),
        Some(json!("full"))
    );
    // A device that may not use full access is not told to start in it.
    assert_eq!(answer(Some(AccessMode::Full), false, &phone), None);
    assert_eq!(
        answer(Some(AccessMode::Full), true, &phone),
        Some(json!("full"))
    );
}

#[test]
fn busy_turns_counts_the_running_turns_and_those_waiting_for_the_owner() {
    let tmp = tempdir().unwrap();
    let engine = new_engine(&tmp.path().join("store"));
    let project = engine.add_project(tmp.path()).unwrap();
    let sub = engine.subscribe(desktop());
    let thread = |title: &str| {
        engine
            .create_thread(NewThread {
                project_id: project.id.clone(),
                agent: Agent::Claude,
                account_id: None,
                account_name: None,
                native_id: None,
                title: title.to_owned(),
                model: None,
                effort: None,
                access: AccessMode::Edit,
            })
            .unwrap()
            .id
    };
    let send = |thread: &str, id: &str, text: &str| {
        engine
            .send(
                thread,
                NewMessage {
                    id: id.to_owned(),
                    text: text.to_owned(),
                    attachments: Vec::new(),
                    options: None,
                    device: None,
                },
            )
            .unwrap();
    };
    let busy =
        |running: usize, waiting: usize| relay_agents::engine::BusyTurns { running, waiting };
    assert_eq!(engine.busy_turns(), busy(0, 0));

    let working = thread("Working");
    send(&working, "m-wait", "wait");
    recv_until(
        &sub,
        WAIT,
        |e| matches!(&e.op, Op::ThreadUpsert { thread: t } if t.id == working && t.state == ThreadState::Running),
    );
    assert_eq!(engine.busy_turns(), busy(1, 0));

    let asking = thread("Asking");
    send(&asking, "m-ask", "question Go on?");
    let question = recv_until(
        &sub,
        WAIT,
        |e| matches!(&e.op, Op::ItemUpsert { item } if matches!(item.kind, ItemKind::Question { .. })),
    );
    let Some(Op::ItemUpsert { item }) = question.last().map(|e| &e.op) else {
        unreachable!()
    };
    assert_eq!(engine.busy_turns(), busy(2, 1));

    engine
        .call(
            &desktop(),
            "question.answer",
            json!({ "threadId": asking, "itemId": item.id, "answer": "yes" }),
        )
        .unwrap();
    engine.stop(&working).unwrap();
    let until = Instant::now() + WAIT;
    while engine.busy_turns() != busy(0, 0) {
        assert!(Instant::now() < until, "{:?}", engine.busy_turns());
        std::thread::sleep(Duration::from_millis(10));
    }
    engine.shutdown();
}
