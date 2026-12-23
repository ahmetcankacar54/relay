//! What a paired device may see and do (C1a-2): one rule behind every method of `api.rs`, the
//! stream and the replay, search, limits and files. A thread a device may not see answers exactly
//! as one that does not exist, through every door.

#[path = "support/images.rs"]
mod images;

use std::collections::{HashMap, HashSet};
#[cfg(unix)]
use std::path::Path;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use relay_agents::api::{ApiCode, METHODS};
use relay_agents::engine::{
    AccountInfo, Accounts, DeviceRights, Engine, NewMessage, NewThread, OpenAccount, Policy,
    Replay, Subscription, ThreadPatch,
};
// The tests of folder links (made with a Unix call) read these.
#[cfg(unix)]
use relay_agents::engine::{
    DATA_FOLDER_TEXT, FOLDER_MOVED_TEXT, INSIDE_DATA_FOLDER_TEXT, PHONE_DATA_FOLDER_TEXT,
};
use relay_agents::model::{
    AccessMode, Agent, Caller, Capabilities, Cursor, Envelope, ItemKind, Limits, MessageState,
    Model, Op, ThreadState,
};
use relay_agents::provider::{Provider, Sink, Stop, TurnEnd, TurnRequest};
use relay_agents::providers::fake::FakeProvider;
use relay_agents::store::Store;
use relay_core::process_lock::LockBy;
use serde_json::{Value, json};
use tempfile::{TempDir, tempdir};

const WAIT: Duration = Duration::from_secs(5);
const OPEN_ACCOUNT: &str = "acct-open";
const CLOSED_ACCOUNT: &str = "acct-closed";
const PHONE: &str = "phone-1";
const GONE: &str = "phone-gone";

fn desktop() -> Caller {
    Caller::Desktop
}

fn device(id: &str) -> Caller {
    Caller::Device { id: id.to_owned() }
}

/// What the host says phones may see; the test changes it as the owner would in Settings.
#[derive(Default)]
struct Toggle {
    open: Mutex<HashSet<String>>,
    full: AtomicBool,
    cli: AtomicBool,
}

impl Toggle {
    fn set_account(&self, id: &str, on: bool) {
        let mut open = self.open.lock().unwrap();
        if on {
            open.insert(id.to_owned());
        } else {
            open.remove(id);
        }
    }
}

impl Policy for Toggle {
    fn account_on_phone(&self, account_id: &str) -> bool {
        self.open.lock().unwrap().contains(account_id)
    }
    fn full_on_phone(&self, _device_id: &str) -> bool {
        self.full.load(Ordering::SeqCst)
    }
    fn cli_limits_on_phone(&self) -> bool {
        self.cli.load(Ordering::SeqCst)
    }
}

/// Every device may act until it is removed.
#[derive(Default)]
struct Rights {
    gone: Mutex<HashSet<String>>,
}

impl DeviceRights for Rights {
    fn allowed(&self, device_id: &str) -> bool {
        !self.gone.lock().unwrap().contains(device_id)
    }
}

/// Two made-up Claude accounts; their figures are made up too.
struct TwoAccounts {
    profile: PathBuf,
}

impl Accounts for TwoAccounts {
    fn list(&self, agent: Agent) -> Vec<AccountInfo> {
        if agent != Agent::Claude {
            return Vec::new();
        }
        [OPEN_ACCOUNT, CLOSED_ACCOUNT]
            .into_iter()
            .map(|id| AccountInfo {
                id: id.to_owned(),
                name: format!("Name of {id}"),
                signed_in: Some(true),
            })
            .collect()
    }
    fn open(&self, _agent: Agent, account_id: &str) -> Result<OpenAccount, String> {
        Ok(OpenAccount {
            name: format!("Name of {account_id}"),
            profile: self.profile.clone(),
            guard: Box::new(()),
        })
    }
    fn limits(&self, agent: Agent, account_id: Option<&str>) -> Option<Limits> {
        let mut limits = Limits::empty(
            agent,
            if account_id.is_some() {
                relay_agents::model::LimitSource::Account
            } else {
                relay_agents::model::LimitSource::Cli
            },
            account_id.map(str::to_owned),
        );
        limits.as_of = Some(1);
        Some(limits)
    }
}

/// The fake provider as an agent that runs as accounts (Claude Code).
struct WithAccounts(FakeProvider);

impl Provider for WithAccounts {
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

fn providers() -> HashMap<Agent, Arc<dyn Provider>> {
    let step = Duration::from_millis(2);
    let mut map: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
    map.insert(
        Agent::Claude,
        Arc::new(WithAccounts(
            FakeProvider::for_agent(Agent::Claude, step).with_images(1024 * 1024),
        )),
    );
    map.insert(
        Agent::Codex,
        Arc::new(FakeProvider::for_agent(Agent::Codex, step).with_images(1024 * 1024)),
    );
    map
}

fn recv_until(sub: &Subscription, mut pred: impl FnMut(&Envelope) -> bool) -> Vec<Envelope> {
    let deadline = Instant::now() + WAIT;
    let mut seen = Vec::new();
    loop {
        let left = deadline
            .checked_duration_since(Instant::now())
            .unwrap_or_else(|| panic!("nothing matched; received {seen:#?}"));
        let env = sub
            .recv_timeout(left)
            .unwrap_or_else(|err| panic!("ended ({err:?}); received {seen:#?}"));
        let done = pred(&env);
        seen.push(env);
        if done {
            return seen;
        }
    }
}

/// Everything `sub` holds now.
fn drain(sub: &Subscription) -> Vec<Envelope> {
    let mut out = Vec::new();
    while let Ok(env) = sub.recv_timeout(Duration::from_millis(100)) {
        out.push(env);
    }
    out
}

/// A world with a project open to phones and one closed, two accounts (one open to phones), and
/// a thread of each kind a device may not see, each with a turn, an image and a message.
struct World {
    _tmp: TempDir,
    engine: Arc<Engine>,
    policy: Arc<Toggle>,
    rights: Arc<Rights>,
    open_project: String,
    closed_project: String,
    open_dir: PathBuf,
    /// A thread a device sees.
    visible: String,
    /// (a) in a project closed to phones.
    in_closed_project: String,
    /// (b) a Claude thread in the open project whose account is closed to phones.
    closed_account: String,
    /// (c) in the open project, marked "not for phones".
    flagged: String,
    /// An image of each thread, and the owner's first message in it.
    images: HashMap<String, String>,
    messages: HashMap<String, String>,
    desk: Subscription,
    phone: Subscription,
    start: Cursor,
}

impl World {
    fn new() -> Self {
        let tmp = tempdir().unwrap();
        let store = Store::open(&tmp.path().join("sessions"), LockBy::Cli).unwrap();
        let policy = Arc::new(Toggle::default());
        policy.set_account(OPEN_ACCOUNT, true);
        let accounts = Arc::new(TwoAccounts {
            profile: tmp.path().join("profile"),
        });
        let engine =
            Engine::with_policy_and_accounts(store, providers(), policy.clone(), accounts).unwrap();
        let rights = Arc::new(Rights::default());
        engine.set_device_rights(rights.clone());
        let start = engine.cursor();
        let desk = engine.subscribe(desktop());
        let phone = engine.subscribe(device(PHONE));

        let open_dir = tmp.path().join("open");
        let closed_dir = tmp.path().join("closed");
        std::fs::create_dir_all(&open_dir).unwrap();
        std::fs::create_dir_all(&closed_dir).unwrap();
        let open_project = engine.add_project(&open_dir).unwrap().id;
        engine.set_project_phone(&open_project, true).unwrap();
        let closed_project = engine.add_project(&closed_dir).unwrap().id;

        let mut world = Self {
            _tmp: tmp,
            engine,
            policy,
            rights,
            open_project,
            closed_project,
            open_dir,
            visible: String::new(),
            in_closed_project: String::new(),
            closed_account: String::new(),
            flagged: String::new(),
            images: HashMap::new(),
            messages: HashMap::new(),
            desk,
            phone,
            start,
        };
        let (open, closed) = (world.open_project.clone(), world.closed_project.clone());
        world.visible = world.thread(&open, Agent::Codex, None, "Visible");
        world.in_closed_project = world.thread(&closed, Agent::Codex, None, "Closed project");
        world.closed_account =
            world.thread(&open, Agent::Claude, Some(CLOSED_ACCOUNT), "Closed account");
        world.flagged = world.thread(&open, Agent::Codex, None, "Flagged");
        world
            .engine
            .update_thread(
                &world.flagged,
                ThreadPatch {
                    not_for_phones: Some(true),
                    ..Default::default()
                },
            )
            .unwrap();
        for thread in [
            world.visible.clone(),
            world.in_closed_project.clone(),
            world.closed_account.clone(),
            world.flagged.clone(),
        ] {
            world.turn(&thread, "say a needle in this thread");
            let image = world
                .engine
                .with_store(|s| s.add_attachment(&thread, "made-up.png", "image/png", b"made-up"))
                .unwrap()
                .id;
            world.images.insert(thread.clone(), image);
            let first = world
                .engine
                .with_store(|s| s.items(&thread, None, 10))
                .unwrap()
                .into_iter()
                .find(|item| matches!(item.kind, ItemKind::UserMessage { .. }))
                .unwrap()
                .id;
            world.messages.insert(thread, first);
        }
        // The flagged thread was shown to devices until it was marked: what they got of the
        // setting up is left behind, and the walk starts from here.
        drain(&world.phone);
        world.start = world.engine.cursor();
        world
    }

    fn thread(&self, project: &str, agent: Agent, account: Option<&str>, title: &str) -> String {
        self.engine
            .create_thread(NewThread {
                project_id: project.to_owned(),
                agent,
                account_id: account.map(str::to_owned),
                account_name: None,
                native_id: None,
                title: title.to_owned(),
                model: None,
                effort: None,
                access: AccessMode::Edit,
            })
            .unwrap()
            .id
    }

    /// Runs one turn from the desktop and waits for its end.
    fn turn(&self, thread: &str, text: &str) {
        let id = format!("m-{}", relay_agents::model::new_id());
        self.engine
            .send(
                thread,
                NewMessage {
                    id,
                    text: text.to_owned(),
                    attachments: Vec::new(),
                    options: None,
                    device: None,
                },
            )
            .unwrap();
        recv_until(&self.desk, |env| {
            matches!(&env.op, Op::ThreadUpsert { thread: t }
                if t.id == thread && t.state == ThreadState::Idle && t.turn > 0)
        });
    }

    fn hidden(&self) -> [(&'static str, String); 3] {
        [
            ("a project closed to phones", self.in_closed_project.clone()),
            ("an account closed to phones", self.closed_account.clone()),
            ("marked not for phones", self.flagged.clone()),
        ]
    }

    /// The ids nothing a device gets may name.
    fn secrets(&self) -> Vec<String> {
        vec![
            self.in_closed_project.clone(),
            self.closed_account.clone(),
            self.flagged.clone(),
            self.closed_project.clone(),
            CLOSED_ACCOUNT.to_owned(),
        ]
    }

    fn project_of(&self, thread: &str) -> &str {
        if thread == self.in_closed_project {
            &self.closed_project
        } else {
            &self.open_project
        }
    }
}

/// What a device's call must answer.
#[derive(Debug, PartialEq)]
enum Expect {
    NotFound,
    Forbidden,
    /// It answers, without anything of the thread (checked by the caller).
    Answers,
}

/// Each way `method` can be called about `thread`, as a device would call it, and what it must
/// answer when the device may not see `thread`.
fn cases(w: &World, method: &str, thread: &str) -> Vec<(Value, Expect)> {
    let image = &w.images[thread];
    let item = &w.messages[thread];
    let png = base64::engine::general_purpose::STANDARD.encode(images::png(2, 2));
    let project = w.project_of(thread);
    let one = |params: Value, expect| vec![(params, expect)];
    match method {
        "state.get" => one(json!({ "archived": true }), Expect::Answers),
        "agents.get" => one(json!({}), Expect::Answers),
        "accounts.get" => one(json!({ "agent": "claude" }), Expect::Answers),
        "models.get" => one(
            json!({ "agent": "claude", "accountId": CLOSED_ACCOUNT }),
            Expect::NotFound,
        ),
        "project.add" => one(
            json!({ "path": w.open_dir.to_string_lossy() }),
            Expect::Forbidden,
        ),
        "project.remove" => one(json!({ "id": project }), Expect::Forbidden),
        "project.phone" => one(json!({ "id": project, "on": true }), Expect::Forbidden),
        "thread.create" => {
            // A working copy is the desktop's to make, in any project.
            let copy = (
                json!({ "projectId": project, "agent": "codex", "access": "edit",
                        "worktree": { "base": "0".repeat(40), "name": "from-a-phone" } }),
                Expect::Forbidden,
            );
            if thread == w.closed_account {
                vec![
                    (
                        json!({ "projectId": project, "agent": "claude",
                                "accountId": CLOSED_ACCOUNT, "access": "edit" }),
                        Expect::NotFound,
                    ),
                    copy,
                ]
            } else if thread == w.in_closed_project {
                vec![
                    (
                        json!({ "projectId": project, "agent": "codex", "access": "edit" }),
                        Expect::NotFound,
                    ),
                    copy,
                ]
            } else {
                // A thread marked "not for phones" is not a place to create one: only the copy,
                // refused before anything is looked at.
                vec![copy]
            }
        }
        "thread.open" => vec![
            (json!({ "id": thread }), Expect::NotFound),
            (json!({ "id": thread, "before": 5 }), Expect::NotFound),
            (json!({ "id": thread, "after": 0 }), Expect::NotFound),
            (json!({ "id": thread, "around": item }), Expect::NotFound),
        ],
        "thread.focus" => one(json!({ "id": thread }), Expect::NotFound),
        "search" => one(json!({ "query": "needle" }), Expect::Answers),
        "thread.send" => vec![
            (
                json!({ "id": thread, "clientMsgId": "walk-1", "text": "say from the phone" }),
                Expect::NotFound,
            ),
            (
                json!({ "id": thread, "clientMsgId": "walk-2", "text": "say with an image",
                        "attachments": [image] }),
                Expect::NotFound,
            ),
        ],
        "thread.stop" => one(json!({ "id": thread }), Expect::NotFound),
        "thread.resume" => vec![
            (json!({ "id": thread }), Expect::NotFound),
            (
                json!({ "id": thread, "full": true, "messageId": "m" }),
                Expect::NotFound,
            ),
        ],
        "thread.continueAt" => vec![
            (json!({ "id": thread }), Expect::NotFound),
            (
                json!({ "id": thread, "full": true, "messageId": "m" }),
                Expect::NotFound,
            ),
        ],
        "thread.continueCancel" => one(json!({ "id": thread }), Expect::NotFound),
        "thread.stopCommands" => one(json!({ "id": thread }), Expect::NotFound),
        "thread.remove" => one(json!({ "id": thread }), Expect::NotFound),
        "thread.update" => one(
            json!({ "id": thread, "title": "Renamed by a phone" }),
            Expect::NotFound,
        ),
        "approval.answer" => one(
            json!({ "threadId": thread, "itemId": item, "choice": "allow-once" }),
            Expect::NotFound,
        ),
        "question.answer" => one(
            json!({ "threadId": thread, "itemId": item, "answer": "yes" }),
            Expect::NotFound,
        ),
        "queue.remove" => one(
            json!({ "threadId": thread, "messageId": "m" }),
            Expect::NotFound,
        ),
        "attachment.add" => one(
            json!({ "threadId": thread, "name": "a.png", "data": png }),
            Expect::NotFound,
        ),
        "attachment.get" => one(json!({ "id": image }), Expect::NotFound),
        "attachment.remove" => one(json!({ "id": image }), Expect::NotFound),
        "external.list" => one(json!({ "projectId": project }), Expect::Forbidden),
        "thread.import" => one(
            json!({ "projectId": project, "agent": "codex", "nativeId": "n-1" }),
            Expect::Forbidden,
        ),
        "limits.get" => one(json!({ "refresh": true }), Expect::Answers),
        "changes.get" | "changes.summary" => one(json!({ "threadId": thread }), Expect::NotFound),
        // Working copies are the desktop's alone: a device is refused before anything is looked
        // at, a thread it may see or not.
        "worktree.base" => one(json!({ "projectId": project }), Expect::Forbidden),
        "worktree.inspect" => one(json!({ "threadId": thread }), Expect::Forbidden),
        "worktree.remove" => one(
            json!({ "threadId": thread, "fingerprint": "f" }),
            Expect::Forbidden,
        ),
        // So are their restores.
        "restore.preview" => vec![
            (json!({ "threadId": thread }), Expect::Forbidden),
            (json!({ "threadId": thread, "turn": 1 }), Expect::Forbidden),
        ],
        "restore.apply" => vec![
            (
                json!({ "threadId": thread, "fingerprint": "f" }),
                Expect::Forbidden,
            ),
            (
                json!({ "threadId": thread, "turn": 1, "fingerprint": "f" }),
                Expect::Forbidden,
            ),
        ],
        // So are commits, staging and unstaging included.
        "commit.preview" => one(json!({ "threadId": thread }), Expect::Forbidden),
        "commit.stage" => vec![
            (
                json!({ "threadId": thread, "paths": ["a.txt"], "staged": true,
                        "fingerprint": "f" }),
                Expect::Forbidden,
            ),
            (
                json!({ "threadId": thread, "paths": ["a.txt"], "staged": false,
                        "fingerprint": "f" }),
                Expect::Forbidden,
            ),
        ],
        "commit.apply" => one(
            json!({ "threadId": thread, "message": "Fix it", "fingerprint": "f" }),
            Expect::Forbidden,
        ),
        other => panic!("the walk has no case for {other}: add one"),
    }
}

/// Whether `value` (an answer or an envelope, as JSON) names any of `secrets`.
fn names_any(value: &impl serde::Serialize, secrets: &[String]) -> Option<String> {
    let text = serde_json::to_string(value).unwrap();
    secrets.iter().find(|s| text.contains(s.as_str())).cloned()
}

#[test]
fn the_walk_every_method_answers_a_device_as_if_a_hidden_thread_did_not_exist() {
    let w = World::new();
    let phone = device(PHONE);
    let secrets = w.secrets();
    // The walk knows every method: a new one without a case fails here.
    for method in METHODS {
        let _ = cases(&w, method, &w.flagged);
    }

    for (why, thread) in w.hidden() {
        for method in METHODS {
            for (params, expect) in cases(&w, method, &thread) {
                let answer = w.engine.call(&phone, method, params.clone());
                match expect {
                    Expect::NotFound | Expect::Forbidden => {
                        let err = answer.expect_err(&format!("{method} {params} ({why})"));
                        let code = if expect == Expect::NotFound {
                            ApiCode::NotFound
                        } else {
                            ApiCode::Forbidden
                        };
                        assert_eq!(err.code, code, "{method} {params} ({why}): {err:?}");
                        assert_eq!(names_any(&err, &secrets), None, "{method} ({why})");
                        if code == ApiCode::NotFound {
                            // Exactly as a thread that does not exist.
                            assert_eq!(err.message, "Not found.", "{method} ({why})");
                        }
                    }
                    Expect::Answers => {
                        let value = answer.unwrap_or_else(|err| panic!("{method} ({why}): {err}"));
                        assert_eq!(
                            names_any(&value, &secrets),
                            None,
                            "{method} ({why}) answered {value}"
                        );
                    }
                }
            }
        }
    }
    // The device does see the visible thread, in the open project.
    let state = w.engine.call(&phone, "state.get", json!({})).unwrap();
    let ids: Vec<&str> = state["threads"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["id"].as_str().unwrap())
        .collect();
    assert!(ids.contains(&w.visible.as_str()));
    let found = w
        .engine
        .call(&phone, "search", json!({ "query": "needle" }))
        .unwrap();
    assert_eq!(found["threads"], json!([]));
    // The owner's message and the agent's answer, both of the visible thread.
    let messages = found["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 2);
    assert!(messages.iter().all(|m| m["threadId"] == w.visible.as_str()));

    // (d) A removed device: every method is refused, about any thread, seen or not.
    w.rights.gone.lock().unwrap().insert(GONE.to_owned());
    let gone = device(GONE);
    for method in METHODS {
        for thread in [w.visible.clone(), w.flagged.clone()] {
            let walked = cases(&w, method, &thread);
            let params = walked
                .into_iter()
                .next()
                .map(|(params, _)| params)
                .unwrap_or_else(|| json!({}));
            let err = w.engine.call(&gone, method, params).unwrap_err();
            assert_eq!(err.code, ApiCode::Forbidden, "{method}");
        }
    }
    assert!(w.engine.attachment_limit_for(&gone, &w.visible).is_err());

    // The desktop's walk: everything works as before on the same threads.
    for (why, thread) in w.hidden() {
        for method in METHODS {
            // Removing the thread comes last; the project's own switches would change who sees it.
            if matches!(
                *method,
                "thread.remove" | "project.remove" | "project.phone"
            ) {
                continue;
            }
            for (params, _) in cases(&w, method, &thread) {
                if let Err(err) = w.engine.call(&desktop(), method, params.clone()) {
                    assert!(
                        !matches!(err.code, ApiCode::NotFound | ApiCode::Forbidden)
                            || *method == "queue.remove"
                            || (*method == "thread.open" && params.get("before").is_some()),
                        "desktop {method} {params} ({why}): {err:?}"
                    );
                }
            }
        }
        w.engine
            .call(&desktop(), "thread.remove", json!({ "id": thread }))
            .unwrap();
    }

    // Nothing of it reached the device's stream, nor its replay.
    for env in drain(&w.phone) {
        assert_eq!(names_any(&env, &secrets), None, "streamed {env:?}");
    }
    match w.engine.since(&phone, &w.start) {
        Replay::Events(events) => {
            assert!(!events.is_empty());
            for env in events {
                assert_eq!(names_any(&env, &secrets), None, "replayed {env:?}");
            }
        }
        Replay::Resync => panic!("the replay still holds everything"),
    }
    // While the desktop got all of it.
    let desk: Vec<Envelope> = drain(&w.desk);
    assert!(names_any(&desk, std::slice::from_ref(&w.flagged)).is_some());
    w.engine.shutdown();
}

#[test]
fn closing_a_project_an_account_or_marking_a_thread_removes_it_from_a_device_at_once_and_opening_brings_it_back()
 {
    let w = World::new();
    let phone = device(PHONE);
    let sees = |thread: &str| -> bool {
        let state = w.engine.call(&phone, "state.get", json!({})).unwrap();
        state["threads"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["id"] == thread)
    };
    drain(&w.phone);
    let removed = |thread: &str| {
        recv_until(
            &w.phone,
            |env| matches!(&env.op, Op::ThreadRemove { id } if id == thread),
        );
    };
    let arrived = |thread: &str| {
        recv_until(
            &w.phone,
            |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.id == thread),
        );
    };

    // The flag.
    let visible = w.visible.clone();
    let flag = |on: bool| {
        w.engine
            .update_thread(
                &visible,
                ThreadPatch {
                    not_for_phones: Some(on),
                    ..Default::default()
                },
            )
            .unwrap()
    };
    assert!(sees(&visible));
    assert!(flag(true).not_for_phones);
    removed(&visible);
    assert!(!sees(&visible));
    // The desktop learns the flag; a device cannot set it.
    assert_eq!(
        w.engine
            .call(
                &phone,
                "thread.update",
                json!({ "id": w.visible, "notForPhones": false })
            )
            .unwrap_err()
            .code,
        ApiCode::NotFound
    );
    assert!(!flag(false).not_for_phones);
    arrived(&visible);
    assert!(sees(&visible));
    // An update meanwhile reaches the device again.
    w.turn(&visible, "say back again");
    recv_until(
        &w.phone,
        |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.id == visible && t.state == ThreadState::Idle && t.turn == 2),
    );

    // The account: the owner closes it in Settings and the host tells the engine.
    let claude = w.thread(&w.open_project, Agent::Claude, Some(OPEN_ACCOUNT), "Claude");
    arrived(&claude);
    w.policy.set_account(OPEN_ACCOUNT, false);
    // Before the engine is told, nothing of it goes out any more.
    assert!(!sees(&claude));
    w.engine.phone_policy_changed();
    removed(&claude);
    w.policy.set_account(OPEN_ACCOUNT, true);
    w.engine.phone_policy_changed();
    arrived(&claude);
    assert!(sees(&claude));

    // The project.
    w.engine.set_project_phone(&w.open_project, false).unwrap();
    removed(&visible);
    assert!(!sees(&visible) && !sees(&claude));
    w.engine.set_project_phone(&w.open_project, true).unwrap();
    arrived(&visible);
    assert!(sees(&visible) && sees(&claude));
    // The thread marked "not for phones" stays away when its project opens again.
    assert!(!sees(&w.flagged));
    w.engine.shutdown();
}

#[test]
fn a_hidden_thread_with_many_matches_changes_nothing_in_a_devices_search() {
    let w = World::new();
    let phone = device(PHONE);
    let ask = |limit: usize| {
        w.engine
            .call(
                &phone,
                "search",
                json!({ "query": "needle", "limit": limit }),
            )
            .unwrap()
    };
    let before: Vec<Value> = (1..=3).map(ask).collect();
    // Many newer matches in every kind of hidden thread, and in titles.
    for (_, thread) in w.hidden() {
        w.engine
            .update_thread(
                &thread,
                ThreadPatch {
                    title: Some("needle needle".to_owned()),
                    ..Default::default()
                },
            )
            .unwrap();
        for n in 0..12 {
            w.engine
                .with_store(|s| {
                    s.append_item(
                        &thread,
                        1,
                        ItemKind::AssistantMessage {
                            text: format!("needle {n} needle"),
                            truncated: false,
                        },
                        relay_agents::model::ItemStatus::Completed,
                    )
                })
                .unwrap();
        }
    }
    let after: Vec<Value> = (1..=3).map(ask).collect();
    assert_eq!(before, after);
    assert_eq!(after[2]["messages"].as_array().unwrap().len(), 2);
    // The desktop finds them.
    let desk = w
        .engine
        .call(
            &desktop(),
            "search",
            json!({ "query": "needle", "limit": 50 }),
        )
        .unwrap();
    assert!(desk["messages"].as_array().unwrap().len() > 30);
    w.engine.shutdown();
}

#[test]
fn a_device_sees_only_the_limits_the_policy_opens_and_reads_nothing_else() {
    let w = World::new();
    let phone = device(PHONE);
    let entries = |caller: &Caller| -> Vec<(String, Option<String>)> {
        let answer = w
            .engine
            .call(caller, "limits.get", json!({ "refresh": true }))
            .unwrap();
        answer["limits"]
            .as_array()
            .unwrap()
            .iter()
            .map(|l| {
                (
                    l["source"].as_str().unwrap().to_owned(),
                    l["accountId"].as_str().map(str::to_owned),
                )
            })
            .collect()
    };
    assert_eq!(
        entries(&phone),
        vec![("account".to_owned(), Some(OPEN_ACCOUNT.to_owned()))]
    );
    w.policy.cli.store(true, Ordering::SeqCst);
    assert_eq!(entries(&phone).len(), 2);
    assert_eq!(entries(&desktop()).len(), 3);
    // Closing the account sends its removal to devices, and nothing of it afterwards.
    drain(&w.phone);
    w.policy.set_account(OPEN_ACCOUNT, false);
    w.engine.phone_policy_changed();
    recv_until(&w.phone, |env| {
        matches!(&env.op, Op::LimitsChanged { limits, removed: true }
            if limits.account_id.as_deref() == Some(OPEN_ACCOUNT))
    });
    assert_eq!(entries(&phone), vec![("cli".to_owned(), None)]);
    w.engine.shutdown();
}

#[test]
fn seeing_a_thread_is_not_leave_to_start_a_full_message_or_touch_anothers_unsent_image() {
    let w = World::new();
    let phone = device(PHONE);
    let thread = w.visible.clone();
    // The desktop queues a full-access message behind a running turn, then the queue halts.
    w.engine
        .send(
            &thread,
            NewMessage {
                id: "m-wait".to_owned(),
                text: "question go on?".to_owned(),
                attachments: Vec::new(),
                options: None,
                device: None,
            },
        )
        .unwrap();
    recv_until(
        &w.desk,
        |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.id == thread && t.state == ThreadState::WaitingInput),
    );
    w.engine
        .send(
            &thread,
            NewMessage {
                id: "m-full".to_owned(),
                text: "say full".to_owned(),
                attachments: Vec::new(),
                options: Some(relay_agents::model::TurnOptions {
                    model: None,
                    effort: None,
                    access: AccessMode::Full,
                }),
                device: None,
            },
        )
        .unwrap();
    w.engine.stop(&thread).unwrap();
    recv_until(
        &w.desk,
        |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.id == thread && t.state == ThreadState::Idle),
    );
    // A phone without full access can neither confirm nor start it.
    for params in [
        json!({ "id": thread }),
        json!({ "id": thread, "full": true, "messageId": "m-full" }),
    ] {
        let err = w.engine.call(&phone, "thread.resume", params).unwrap_err();
        assert_eq!(err.code, ApiCode::Forbidden);
    }
    assert_eq!(
        w.engine
            .with_store(|s| s.message("m-full"))
            .unwrap()
            .unwrap()
            .state,
        MessageState::Queued
    );
    // The queue is shared state: every page learns of it (the phone too).
    assert!(drain(&w.phone).iter().any(|env| matches!(&env.op,
        Op::QueueUpsert { message } if message.id == "m-full")));

    // The desktop's unsent image is not the phone's to read, remove or send.
    let image = w.images[&thread].clone();
    for (method, params) in [
        ("attachment.get", json!({ "id": image })),
        ("attachment.remove", json!({ "id": image })),
    ] {
        let err = w.engine.call(&phone, method, params).unwrap_err();
        assert_eq!(err.code, ApiCode::NotFound, "{method}");
    }
    let err = w
        .engine
        .call(
            &phone,
            "thread.send",
            json!({ "id": thread, "clientMsgId": "m-img", "text": "say hi", "attachments": [image] }),
        )
        .unwrap_err();
    assert_eq!(err.code, ApiCode::Invalid);
    // Its own image is.
    let png = base64::engine::general_purpose::STANDARD.encode(images::png(2, 2));
    let own = w
        .engine
        .call(
            &phone,
            "attachment.add",
            json!({ "threadId": thread, "name": "mine.png", "data": png }),
        )
        .unwrap();
    let own_id = own["attachment"]["id"].as_str().unwrap();
    w.engine
        .call(&phone, "attachment.get", json!({ "id": own_id }))
        .unwrap();
    w.engine
        .call(&phone, "attachment.remove", json!({ "id": own_id }))
        .unwrap();
    w.engine.shutdown();
}

#[test]
fn a_session_brought_in_from_elsewhere_starts_not_for_phones() {
    let tmp = tempdir().unwrap();
    let folder = tmp.path().join("project");
    std::fs::create_dir_all(&folder).unwrap();
    let store = Store::open(&tmp.path().join("sessions"), LockBy::Cli).unwrap();
    let project = store.add_project(&folder).unwrap().id;
    store.set_project_phone(&project, true).unwrap();
    let imported = store
        .import_thread(
            NewThread {
                project_id: project.clone(),
                agent: Agent::Codex,
                account_id: None,
                account_name: None,
                native_id: Some("elsewhere-1".to_owned()),
                title: "From elsewhere".to_owned(),
                model: None,
                effort: None,
                access: AccessMode::Ask,
            },
            Vec::new(),
        )
        .unwrap();
    let relay_agents::store::Imported::Created { thread, .. } = imported else {
        panic!("not imported");
    };
    assert!(thread.not_for_phones);
    let engine = Engine::new(store, providers()).unwrap();
    engine.set_device_rights(Arc::new(Rights::default()));
    let phone = device(PHONE);
    let state = engine.call(&phone, "state.get", json!({})).unwrap();
    assert_eq!(state["threads"], json!([]));
    assert_eq!(
        engine
            .call(&phone, "thread.open", json!({ "id": thread.id }))
            .unwrap_err()
            .code,
        ApiCode::NotFound
    );
    // The desktop sees it, says so on the wire, and opens it to phones.
    let desk = engine.call(&desktop(), "state.get", json!({})).unwrap();
    assert_eq!(desk["threads"][0]["notForPhones"], true);
    engine
        .call(
            &desktop(),
            "thread.update",
            json!({ "id": thread.id, "notForPhones": false }),
        )
        .unwrap();
    engine
        .call(&phone, "thread.open", json!({ "id": thread.id }))
        .unwrap();
    engine.shutdown();
}

#[test]
fn a_devices_without_rights_and_without_a_policy_fail_closed() {
    let tmp = tempdir().unwrap();
    let store = Store::open(&tmp.path().join("sessions"), LockBy::Cli).unwrap();
    let engine = Engine::new(store, providers()).unwrap();
    // No rights set: no device acts, nor gets anything on a stream.
    let phone = device(PHONE);
    let sub = engine.subscribe(phone.clone());
    let err = engine.call(&phone, "state.get", json!({})).unwrap_err();
    assert_eq!(err.code, ApiCode::Forbidden);
    let folder = tmp.path().join("p");
    std::fs::create_dir_all(&folder).unwrap();
    let project = engine.add_project(&folder).unwrap();
    engine.set_project_phone(&project.id, true).unwrap();
    assert!(sub.recv_timeout(Duration::from_millis(200)).is_err());
    // The default policy lets no phone use full access.
    engine.set_device_rights(Arc::new(Rights::default()));
    let err = engine
        .call(
            &phone,
            "thread.create",
            json!({ "projectId": project.id, "agent": "codex", "access": "full" }),
        )
        .unwrap_err();
    assert_eq!(err.code, ApiCode::Forbidden);
    engine.shutdown();
}

#[cfg(unix)]
fn link(target: &Path, at: &Path) {
    let _ = std::fs::remove_file(at);
    std::os::unix::fs::symlink(target, at).unwrap();
}

#[cfg(unix)]
#[test]
fn relays_data_folder_is_no_project_one_that_holds_it_never_opens_to_phones_and_a_moved_link_runs_nothing()
 {
    let w = World::new();
    let data = w._tmp.path().join("relay-data");
    let inside = data.join("remote");
    std::fs::create_dir_all(&inside).unwrap();
    w.engine.set_data_folder(&data);
    // It, and a folder inside it: refused as projects, also to the desktop.
    for folder in [data.clone(), inside.clone()] {
        let err = w.engine.add_project(&folder).unwrap_err();
        assert_eq!(err.to_string(), INSIDE_DATA_FOLDER_TEXT, "{folder:?}");
        let err = w
            .engine
            .call(
                &desktop(),
                "project.add",
                json!({ "path": folder.to_string_lossy() }),
            )
            .unwrap_err();
        assert_eq!(err.message, INSIDE_DATA_FOLDER_TEXT);
    }
    // Through a link, too.
    let to_data = w._tmp.path().join("to-data");
    link(&data, &to_data);
    assert!(w.engine.add_project(&to_data).is_err());

    // A folder that holds it (as a home folder does) is the desktop's to work in...
    let holds = w
        .engine
        .call(
            &desktop(),
            "project.add",
            json!({ "path": w._tmp.path().to_string_lossy() }),
        )
        .unwrap();
    let holds = holds["project"]["id"].as_str().unwrap().to_owned();
    let home_thread = w.thread(&holds, Agent::Codex, None, "Home");
    w.turn(&home_thread, "say at home");
    // ...but it is never opened to phones, and stays closed.
    let err = w
        .engine
        .call(
            &desktop(),
            "project.phone",
            json!({ "id": holds, "on": true }),
        )
        .unwrap_err();
    assert_eq!(err.message, PHONE_DATA_FOLDER_TEXT);
    let stored = w.engine.with_store(|s| s.project(&holds)).unwrap().unwrap();
    assert!(!stored.phone);
    // Opened anyway (through the store, as an older Relay could have): a phone's turn there is
    // refused when it would run, and so are its changes.
    w.engine
        .with_store(|s| s.set_project_phone(&holds, true))
        .unwrap();
    let phone = device(PHONE);
    let sent = w
        .engine
        .call(
            &phone,
            "thread.send",
            json!({ "id": home_thread, "clientMsgId": "m-home", "text": "say no" }),
        )
        .unwrap();
    assert_eq!(sent["message"]["state"], "failed");
    let stored = w
        .engine
        .with_store(|s| s.thread(&home_thread))
        .unwrap()
        .unwrap();
    assert_eq!(stored.error.unwrap().text, DATA_FOLDER_TEXT);
    let err = w
        .engine
        .call(&phone, "changes.get", json!({ "threadId": home_thread }))
        .unwrap_err();
    assert_eq!(err.message, DATA_FOLDER_TEXT);
    w.engine
        .with_store(|s| s.set_project_phone(&holds, false))
        .unwrap();

    // A project added through a link that is moved later runs nothing, and shows no changes.
    let a = w._tmp.path().join("work-a");
    let b = w._tmp.path().join("work-b");
    std::fs::create_dir_all(&a).unwrap();
    std::fs::create_dir_all(&b).unwrap();
    let via = w._tmp.path().join("work");
    link(&a, &via);
    let project = w.engine.add_project(&via).unwrap().id;
    w.engine.set_project_phone(&project, true).unwrap();
    let thread = w.thread(&project, Agent::Codex, None, "Linked");
    w.turn(&thread, "say before the move");
    link(&b, &via);
    let sent = w
        .engine
        .call(
            &phone,
            "thread.send",
            json!({ "id": thread, "clientMsgId": "m-moved", "text": "say after" }),
        )
        .unwrap();
    assert_eq!(sent["message"]["state"], "failed");
    let stored = w.engine.with_store(|s| s.thread(&thread)).unwrap().unwrap();
    assert_eq!(stored.state, ThreadState::Failed);
    assert_eq!(stored.error.unwrap().text, FOLDER_MOVED_TEXT);
    let err = w
        .engine
        .call(&phone, "changes.get", json!({ "threadId": thread }))
        .unwrap_err();
    assert_eq!(err.message, FOLDER_MOVED_TEXT);
    // Back where it led: it runs again.
    link(&a, &via);
    w.turn(&thread, "say after it came back");

    // A project opened to phones before its folder came to hold the data folder is closed to
    // them as the data folder is named: devices learn that it and its thread are gone.
    let holder = w._tmp.path().join("holder");
    std::fs::create_dir_all(&holder).unwrap();
    let project = w.engine.add_project(&holder).unwrap().id;
    w.engine.set_project_phone(&project, true).unwrap();
    let thread = w.thread(&project, Agent::Codex, None, "Holder");
    drain(&w.phone);
    std::fs::create_dir_all(holder.join("data")).unwrap();
    w.engine.set_data_folder(&holder.join("data"));
    let stored = w
        .engine
        .with_store(|s| s.project(&project))
        .unwrap()
        .unwrap();
    assert!(!stored.phone);
    let told = drain(&w.phone);
    assert!(
        told.iter()
            .any(|env| matches!(&env.op, Op::ProjectRemove { id } if *id == project)),
        "{told:#?}"
    );
    assert!(
        told.iter()
            .any(|env| matches!(&env.op, Op::ThreadRemove { id } if *id == thread)),
        "{told:#?}"
    );
    let err = w
        .engine
        .call(
            &phone,
            "thread.send",
            json!({ "id": thread, "clientMsgId": "m-closed", "text": "say no" }),
        )
        .unwrap_err();
    assert_eq!(err.code, ApiCode::NotFound);
    // Opened anyway through the store: still nothing a phone sends runs there.
    w.engine
        .with_store(|s| s.set_project_phone(&project, true))
        .unwrap();
    let sent = w
        .engine
        .call(
            &phone,
            "thread.send",
            json!({ "id": thread, "clientMsgId": "m-data", "text": "say no" }),
        )
        .unwrap();
    assert_eq!(sent["message"]["state"], "failed");
    let stored = w.engine.with_store(|s| s.thread(&thread)).unwrap().unwrap();
    assert_eq!(stored.error.unwrap().text, DATA_FOLDER_TEXT);
    w.engine.shutdown();
}

#[test]
fn a_queued_phone_message_waits_while_its_thread_is_closed_and_fails_when_its_phone_is_removed() {
    let w = World::new();
    let phone = device(PHONE);
    let thread = w.visible.clone();
    let send = |id: &str, text: &str| {
        w.engine
            .call(
                &phone,
                "thread.send",
                json!({ "id": thread, "clientMsgId": id, "text": text }),
            )
            .unwrap()
    };
    // Behind a turn that waits for an answer.
    send("m-first", "question carry on?");
    let asked = recv_until(
        &w.desk,
        |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.id == thread && t.state == ThreadState::WaitingInput),
    );
    let question = asked
        .iter()
        .find_map(|env| match &env.op {
            Op::ItemUpsert { item } if matches!(item.kind, ItemKind::Question { .. }) => {
                Some(item.id.clone())
            }
            _ => None,
        })
        .unwrap();
    assert_eq!(send("m-held", "say held")["queued"], true);
    w.engine.set_project_phone(&w.open_project, false).unwrap();
    w.engine.answer_question(&thread, &question, "yes").unwrap();
    recv_until(
        &w.desk,
        |env| matches!(&env.op, Op::ItemUpsert { item } if matches!(&item.kind, ItemKind::Notice { code, .. } if code == "held-hidden")),
    );
    let held = w
        .engine
        .with_store(|s| s.message("m-held"))
        .unwrap()
        .unwrap();
    assert_eq!(held.state, MessageState::Queued);

    // Its phone is removed: the next time the queue moves, it fails with the reason.
    w.engine.set_project_phone(&w.open_project, true).unwrap();
    w.rights.gone.lock().unwrap().insert(PHONE.to_owned());
    w.engine.resume(&thread).unwrap();
    recv_until(
        &w.desk,
        |env| matches!(&env.op, Op::ItemUpsert { item } if matches!(&item.kind, ItemKind::Notice { code, .. } if code == "sender-gone")),
    );
    let failed = w
        .engine
        .with_store(|s| s.message("m-held"))
        .unwrap()
        .unwrap();
    assert_eq!(failed.state, MessageState::Failed);
    assert!(
        w.engine
            .with_store(|s| s.queued(&thread))
            .unwrap()
            .is_empty()
    );
    w.engine.shutdown();
}

#[cfg(unix)]
fn thread_ids(list: &Value) -> HashSet<String> {
    list.as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["id"].as_str().unwrap().to_owned())
        .collect()
}

fn plain(id: &str, text: &str) -> NewMessage {
    NewMessage {
        id: id.to_owned(),
        text: text.to_owned(),
        attachments: Vec::new(),
        options: None,
        device: None,
    }
}

fn full(id: &str, text: &str) -> NewMessage {
    NewMessage {
        options: Some(relay_agents::model::TurnOptions {
            model: None,
            effort: None,
            access: AccessMode::Full,
        }),
        ..plain(id, text)
    }
}

fn running(env: &Envelope, thread: &str) -> bool {
    matches!(&env.op, Op::ThreadUpsert { thread: t } if t.id == thread && t.state == ThreadState::Running)
}

/// A desktop full-access message waits for a slot after `PHONE` confirmed it, and `lose` takes
/// that phone's full access away (or the phone itself) before a slot frees: the message, written
/// on the desktop, waits with the sentence about a confirmation made from a phone.
fn a_phone_confirmed_full_launch(lose: impl Fn(&World)) {
    let w = World::new();
    w.policy.full.store(true, Ordering::SeqCst);
    let phone = device(PHONE);
    let thread = w.visible.clone();
    // The desktop queues a full-access message behind a running turn, then the queue halts: it
    // needs a new confirmation.
    w.engine.send(&thread, plain("m-wait", "wait")).unwrap();
    recv_until(&w.desk, |env| running(env, &thread));
    assert!(
        w.engine
            .send(&thread, full("m-full", "say full"))
            .unwrap()
            .queued
    );
    w.engine.stop(&thread).unwrap();
    recv_until(
        &w.desk,
        |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.id == thread && t.state == ThreadState::Idle),
    );
    // Every slot is taken.
    let busy: Vec<String> = (0..relay_agents::engine::MAX_RUNNING)
        .map(|n| {
            let t = w.thread(&w.open_project, Agent::Codex, None, &format!("Busy {n}"));
            w.engine
                .send(&t, plain(&format!("m-busy-{n}"), "wait"))
                .unwrap();
            recv_until(&w.desk, |env| running(env, &t));
            t
        })
        .collect();
    // The phone, which may use full access, confirms it: it waits for a slot.
    w.engine
        .call(
            &phone,
            "thread.resume",
            json!({ "id": thread, "full": true, "messageId": "m-full" }),
        )
        .unwrap();
    let waiting = w.engine.with_store(|s| s.thread(&thread)).unwrap().unwrap();
    assert_eq!(waiting.state, ThreadState::Queued);

    lose(&w);
    w.engine.stop(&busy[0]).unwrap();
    let seen = recv_until(&w.desk, |env| {
        matches!(&env.op, Op::ItemUpsert { item } if item.thread_id == thread
            && matches!(&item.kind, ItemKind::Notice { code, text, .. }
                if code == "held-full-confirmed"
                    && text == relay_agents::engine::HELD_FULL_CONFIRMED_TEXT))
    });
    assert!(
        !seen.iter().any(|env| running(env, &thread)),
        "the message started: {seen:#?}"
    );
    let held = w
        .engine
        .with_store(|s| s.message("m-full"))
        .unwrap()
        .unwrap();
    assert_eq!(held.state, MessageState::Queued);
    let idle = w.engine.with_store(|s| s.thread(&thread)).unwrap().unwrap();
    assert_eq!(idle.state, ThreadState::Idle);
    // It needs a new confirmation: a plain resume is refused, the desktop's confirmation runs it.
    let err = w.engine.resume(&thread).unwrap_err();
    assert_eq!(
        err.to_string(),
        "The next message asks for full access. Confirm full access again to run it."
    );
    w.engine
        .call(
            &desktop(),
            "thread.resume",
            json!({ "id": thread, "full": true, "messageId": "m-full" }),
        )
        .unwrap();
    recv_until(
        &w.desk,
        |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.id == thread && t.state == ThreadState::Idle && t.turn == 3),
    );
    let ran = w
        .engine
        .with_store(|s| s.message("m-full"))
        .unwrap()
        .unwrap();
    assert_eq!(ran.state, MessageState::Completed);
    w.engine.shutdown();
}

#[test]
fn a_full_launch_a_phone_confirmed_waits_again_once_that_phone_may_not_use_full_access() {
    a_phone_confirmed_full_launch(|w| w.policy.full.store(false, Ordering::SeqCst));
}

#[test]
fn a_full_launch_a_phone_confirmed_waits_again_once_that_phone_is_removed() {
    a_phone_confirmed_full_launch(|w| {
        w.rights.gone.lock().unwrap().insert(PHONE.to_owned());
    });
}

/// Answers yes `left` more times, then no; without a count, always yes.
#[derive(Default)]
struct Countdown(Mutex<Option<usize>>);

impl Countdown {
    fn set(&self, left: Option<usize>) {
        *self.0.lock().unwrap() = left;
    }

    fn ask(&self) -> bool {
        let mut left = self.0.lock().unwrap();
        match left.as_mut() {
            None => true,
            Some(0) => false,
            Some(n) => {
                *n -= 1;
                true
            }
        }
    }
}

/// `PHONE` keeps its right for as long as its countdown says.
struct CountdownRights(Arc<Countdown>);

impl DeviceRights for CountdownRights {
    fn allowed(&self, device_id: &str) -> bool {
        device_id != PHONE || self.0.ask()
    }
}

/// `OPEN_ACCOUNT` is open to phones for as long as its countdown says.
struct CountdownPolicy(Arc<Countdown>);

impl Policy for CountdownPolicy {
    fn account_on_phone(&self, account_id: &str) -> bool {
        account_id == OPEN_ACCOUNT && self.0.ask()
    }
}

#[test]
fn search_an_image_and_changes_ask_again_before_their_answer_goes_out() {
    let tmp = tempdir().unwrap();
    let store = Store::open(&tmp.path().join("sessions"), LockBy::Cli).unwrap();
    let rights = Arc::new(Countdown::default());
    let open = Arc::new(Countdown::default());
    let engine = Engine::with_policy_and_accounts(
        store,
        providers(),
        Arc::new(CountdownPolicy(open.clone())),
        Arc::new(TwoAccounts {
            profile: tmp.path().join("profile"),
        }),
    )
    .unwrap();
    engine.set_device_rights(Arc::new(CountdownRights(rights.clone())));
    let folder = tmp.path().join("work");
    std::fs::create_dir_all(&folder).unwrap();
    let project = engine.add_project(&folder).unwrap().id;
    engine.set_project_phone(&project, true).unwrap();
    let thread = engine
        .create_thread(NewThread {
            project_id: project,
            agent: Agent::Claude,
            account_id: Some(OPEN_ACCOUNT.to_owned()),
            account_name: None,
            native_id: None,
            title: "A needle in the title".to_owned(),
            model: None,
            effort: None,
            access: AccessMode::Edit,
        })
        .unwrap()
        .id;
    let phone = device(PHONE);
    let png = base64::engine::general_purpose::STANDARD.encode(images::png(2, 2));
    let image = engine
        .call(
            &phone,
            "attachment.add",
            json!({ "threadId": thread, "name": "mine.png", "data": png }),
        )
        .unwrap()["attachment"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let cases = [
        ("search", json!({ "query": "needle" })),
        ("attachment.get", json!({ "id": image })),
        ("changes.get", json!({ "threadId": thread })),
        ("changes.summary", json!({ "threadId": thread })),
    ];
    let found = |answer: &Value| {
        answer["threads"]
            .as_array()
            .unwrap()
            .iter()
            .any(|id| id == &json!(thread))
    };

    for (method, params) in &cases {
        // Each call asks the device's right twice before its work, and once more after it.
        rights.set(Some(3));
        let answer = engine.call(&phone, method, params.clone());
        rights.set(None);
        let answer = answer.unwrap_or_else(|err| panic!("{method}: {err:?}"));
        if *method == "search" {
            assert!(found(&answer), "{answer}");
        }
        // The device is removed while the answer is built: it gets nothing of it.
        rights.set(Some(2));
        let err = engine.call(&phone, method, params.clone());
        rights.set(None);
        let err = err.expect_err(method);
        assert_eq!(err.code, ApiCode::Forbidden, "{method}");
        assert_eq!(
            err.message,
            relay_agents::engine::DEVICE_GONE_TEXT,
            "{method}"
        );

        // The thread's account is closed to phones while the answer is built: the answer is the
        // one for a thread that does not exist. (Its visibility is asked once before the work.)
        open.set(Some(2));
        let answer = engine.call(&phone, method, params.clone());
        open.set(None);
        answer.unwrap_or_else(|err| panic!("{method}: {err:?}"));
        open.set(Some(1));
        let answer = engine.call(&phone, method, params.clone());
        open.set(None);
        if *method == "search" {
            let answer = answer.unwrap();
            assert!(!found(&answer), "{answer}");
            assert_eq!(answer["messages"], json!([]), "{answer}");
        } else {
            let err = answer.expect_err(method);
            assert_eq!(err.code, ApiCode::NotFound, "{method}");
        }
    }
    engine.shutdown();
}

/// The fake Codex, remembering the folder each turn ran in.
#[cfg(unix)]
struct Folders {
    inner: FakeProvider,
    seen: Mutex<Vec<PathBuf>>,
}

#[cfg(unix)]
impl Provider for Folders {
    fn capabilities(&self) -> Capabilities {
        self.inner.capabilities()
    }
    fn models(&self, account_id: Option<&str>) -> Vec<Model> {
        self.inner.models(account_id)
    }
    fn run_turn(&self, request: &TurnRequest, sink: &dyn Sink, stop: &Stop) -> TurnEnd {
        self.seen.lock().unwrap().push(request.folder.clone());
        self.inner.run_turn(request, sink, stop)
    }
}

#[cfg(unix)]
#[test]
fn a_turn_runs_in_the_folder_that_was_checked_not_in_the_path_as_stored() {
    let tmp = tempdir().unwrap();
    let store = Store::open(&tmp.path().join("sessions"), LockBy::Cli).unwrap();
    let folders = Arc::new(Folders {
        inner: FakeProvider::for_agent(Agent::Codex, Duration::from_millis(2)),
        seen: Mutex::default(),
    });
    let mut map: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
    map.insert(Agent::Codex, folders.clone());
    let engine = Engine::new(store, map).unwrap();
    let real = tmp.path().join("work-a");
    std::fs::create_dir_all(&real).unwrap();
    let via = tmp.path().join("work");
    link(&real, &via);
    let project = engine.add_project(&via).unwrap();
    assert_eq!(Path::new(&project.path), via);
    let thread = engine
        .create_thread(NewThread {
            project_id: project.id,
            agent: Agent::Codex,
            account_id: None,
            account_name: None,
            native_id: None,
            title: "Linked".to_owned(),
            model: None,
            effort: None,
            access: AccessMode::Edit,
        })
        .unwrap()
        .id;
    let desk = engine.subscribe(desktop());
    engine.send(&thread, plain("m-1", "say hi")).unwrap();
    recv_until(
        &desk,
        |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.id == thread && t.state == ThreadState::Idle && t.turn == 1),
    );
    // The provider got the folder as it was resolved and checked, not the link: a link
    // retargeted after the check cannot lead the turn elsewhere.
    assert_eq!(
        *folders.seen.lock().unwrap(),
        vec![std::fs::canonicalize(&real).unwrap()]
    );
    engine.shutdown();
}

#[test]
fn a_replay_gives_a_device_nothing_from_before_it_came_in() {
    let w = World::new();
    let early = w.start.clone();
    // A thread devices see is removed before a new phone comes in.
    let gone = w.thread(&w.open_project, Agent::Codex, None, "Gone before");
    w.engine.remove_thread(&gone).unwrap();
    let newcomer = device("phone-new");

    // Given nothing in this epoch yet: it takes a snapshot first, whatever its cursor.
    assert_eq!(w.engine.since(&newcomer, &early), Replay::Resync);
    let snapshot = w.engine.call(&newcomer, "state.get", json!({})).unwrap();
    let cursor: Cursor = serde_json::from_value(snapshot["cursor"].clone()).unwrap();
    // Nothing from before its snapshot, though the replay still holds it.
    assert_eq!(w.engine.since(&newcomer, &early), Replay::Resync);
    let later = w.thread(&w.open_project, Agent::Codex, None, "Later");
    let Replay::Events(events) = w.engine.since(&newcomer, &cursor) else {
        panic!("a replay after its snapshot");
    };
    assert!(events.iter().all(|env| env.seq > cursor.seq), "{events:#?}");
    assert!(
        names_any(&events, std::slice::from_ref(&gone)).is_none(),
        "{events:#?}"
    );
    assert!(
        events
            .iter()
            .any(|env| matches!(&env.op, Op::ThreadUpsert { thread } if thread.id == later))
    );

    // The phone that came in first still replays from its own start, removal included.
    let Replay::Events(events) = w.engine.since(&device(PHONE), &early) else {
        panic!("a replay for the first phone");
    };
    assert!(
        events
            .iter()
            .any(|env| matches!(&env.op, Op::ThreadRemove { id } if *id == gone))
    );
    w.engine.shutdown();
}

#[test]
fn a_hidden_threads_failed_turn_leaves_a_limits_entry_devices_see_as_it_was() {
    let w = World::new();
    w.policy.cli.store(true, Ordering::SeqCst);
    w.engine.set_limits_every(Duration::ZERO);
    let fail = |thread: &str, id: &str| {
        w.engine
            .send(thread, plain(id, "fail usage-limit"))
            .unwrap();
        recv_until(
            &w.desk,
            |env| matches!(&env.op, Op::ThreadUpsert { thread: t } if t.id == thread && t.state == ThreadState::Failed),
        );
    };
    let hit = |envs: &[Envelope]| {
        envs.iter().any(|env| {
            matches!(&env.op, Op::LimitsChanged { limits, .. }
                if limits.account_id.is_none() && limits.hit.is_some())
        })
    };
    drain(&w.phone);
    // A thread in a project closed to phones hits the Codex CLI's limit, which devices see: the
    // entry stays as it was, so nothing tells them when that turn ran.
    fail(&w.in_closed_project, "m-hidden-limit");
    let told = drain(&w.phone);
    assert!(!hit(&told), "{told:#?}");
    let seen = w
        .engine
        .call(&device(PHONE), "limits.get", json!({}))
        .unwrap();
    assert!(
        seen["limits"]
            .as_array()
            .unwrap()
            .iter()
            .all(|limits| limits["hit"].is_null()),
        "{seen}"
    );
    // A thread devices see marks it as hit.
    fail(&w.visible, "m-visible-limit");
    recv_until(&w.phone, |env| hit(std::slice::from_ref(env)));
    w.engine.shutdown();
}

#[cfg(unix)]
#[test]
fn a_removal_whose_images_cannot_be_deleted_still_reaches_devices_and_the_next_start_sweeps_them() {
    use std::os::unix::fs::PermissionsExt;
    let w = World::new();
    let phone = device(PHONE);
    let sessions = w._tmp.path().join("sessions");
    let attachments = sessions.join("attachments");
    let lock = |thread: &str, locked: bool| {
        let mode = if locked { 0o500 } else { 0o700 };
        std::fs::set_permissions(
            attachments.join(thread),
            std::fs::Permissions::from_mode(mode),
        )
        .unwrap();
    };
    drain(&w.phone);

    // The visible thread's folder of images cannot be emptied as it is removed.
    lock(&w.visible, true);
    let removed = w.engine.remove_thread(&w.visible);
    lock(&w.visible, false);
    removed.unwrap();
    recv_until(
        &w.phone,
        |env| matches!(&env.op, Op::ThreadRemove { id } if *id == w.visible),
    );
    let snapshot = w.engine.call(&phone, "state.get", json!({})).unwrap();
    assert!(!thread_ids(&snapshot["threads"]).contains(&w.visible));
    let err = w
        .engine
        .call(&phone, "thread.open", json!({ "id": w.visible }))
        .unwrap_err();
    assert_eq!(err.code, ApiCode::NotFound);
    assert!(attachments.join(&w.visible).exists());

    // Nor can one of the open project's threads' as the project is removed.
    lock(&w.closed_account, true);
    let removed = w.engine.remove_project(&w.open_project);
    lock(&w.closed_account, false);
    removed.unwrap();
    recv_until(
        &w.phone,
        |env| matches!(&env.op, Op::ProjectRemove { id } if *id == w.open_project),
    );
    let snapshot = w.engine.call(&phone, "state.get", json!({})).unwrap();
    assert_eq!(snapshot["projects"], json!([]));
    assert_eq!(snapshot["threads"], json!([]));
    assert!(attachments.join(&w.closed_account).exists());
    w.engine.shutdown();

    // The next start sweeps what they held, and them.
    let store = Store::open(&sessions, LockBy::Cli).unwrap();
    let engine = Engine::new(store, providers()).unwrap();
    assert!(!attachments.join(&w.visible).exists());
    assert!(!attachments.join(&w.closed_account).exists());
    engine.shutdown();
}
