//! Agents that give each other work, over scripted agents: `call <tool> <json>` in a message makes
//! the agent that runs it call one of Relay's own tools.

#[path = "support/rights.rs"]
mod rights;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use relay_agents::calls;
use relay_agents::engine::{Engine, MAX_RUNNING, MAX_RUNNING_SUBS, NewThread, Policy};
use relay_agents::model::{
    AccessMode, Agent, Caller, Capabilities, Item, ItemKind, ItemStatus, Model, Op, Thread,
    ThreadState,
};
use relay_agents::provider::{
    AccountInfo, Accounts, OpenAccount, Provider, Sink, Stop, TurnEnd, TurnRequest,
};
use relay_agents::providers::fake::FakeProvider;
use relay_agents::store::Store;
use relay_core::fs_util::real_path;
use relay_core::process_lock::LockBy;
use serde_json::{Value, json};
use tempfile::TempDir;

const PHONE: &str = "phone-1";

/// The scripted agent, which keeps what each of its turns was offered and allowed.
struct Agent1 {
    fake: FakeProvider,
    agent: Agent,
    seen: Arc<Mutex<Vec<Seen>>>,
}

#[derive(Clone, Debug)]
struct Seen {
    thread: String,
    access: AccessMode,
    folder: PathBuf,
    /// The folder of its calls, and what it was offered there.
    calls: Option<PathBuf>,
    offer: Option<calls::Offer>,
}

impl Provider for Agent1 {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            accounts: self.agent == Agent::Claude,
            ..self.fake.capabilities()
        }
    }
    fn models(&self, account_id: Option<&str>) -> Vec<Model> {
        self.fake.models(account_id)
    }
    fn run_turn(&self, request: &TurnRequest, sink: &dyn Sink, stop: &Stop) -> TurnEnd {
        self.seen.lock().unwrap().push(Seen {
            thread: request.thread.id.clone(),
            access: request.options.access,
            folder: request.folder.clone(),
            calls: request.agents.as_ref().map(|agents| agents.dir.clone()),
            offer: request
                .agents
                .as_ref()
                .map(|agents| calls::offered(&agents.dir)),
        });
        self.fake.run_turn(request, sink, stop)
    }
}

/// Two Claude accounts, and the one its app is signed in with.
#[derive(Default)]
struct People {
    in_use: Mutex<Option<String>>,
    signed_out: Mutex<HashSet<String>>,
    /// The profile of every account is in use elsewhere.
    busy: AtomicBool,
}

impl Accounts for People {
    fn list(&self, agent: Agent) -> Vec<AccountInfo> {
        let out = self.signed_out.lock().unwrap();
        ["alto", "vertex"]
            .into_iter()
            .filter(|_| agent == Agent::Claude)
            .map(|id| AccountInfo {
                id: id.to_owned(),
                name: id.to_uppercase(),
                signed_in: Some(!out.contains(id)),
            })
            .collect()
    }
    fn open(&self, _agent: Agent, account_id: &str) -> Result<OpenAccount, String> {
        if self.busy.load(Ordering::SeqCst) {
            return Err("This account's Claude Code profile is busy.".to_owned());
        }
        Ok(OpenAccount {
            name: account_id.to_owned(),
            profile: PathBuf::from("/nowhere"),
            guard: Box::new(()),
        })
    }
    fn in_use(&self, _agent: Agent) -> Option<String> {
        self.in_use.lock().unwrap().clone()
    }
}

/// What the owner chose in the settings.
#[derive(Default)]
struct Choices {
    off: AtomicBool,
    on_phone: Mutex<HashSet<String>>,
}

struct Chosen(Arc<Choices>);

impl Policy for Chosen {
    fn delegation(&self) -> bool {
        !self.0.off.load(Ordering::SeqCst)
    }
    fn account_on_phone(&self, account_id: &str) -> bool {
        self.0.on_phone.lock().unwrap().contains(account_id)
    }
    fn full_on_phone(&self, _device_id: &str) -> bool {
        true
    }
}

struct World {
    tmp: TempDir,
    engine: Arc<Engine>,
    seen: Arc<Mutex<Vec<Seen>>>,
    people: Arc<People>,
    choices: Arc<Choices>,
    project: String,
}

impl World {
    fn new() -> World {
        World::at(tempfile::tempdir().unwrap())
    }

    fn at(tmp: TempDir) -> World {
        let seen: Arc<Mutex<Vec<Seen>>> = Arc::default();
        let agents = [Agent::Claude, Agent::Codex, Agent::Antigravity];
        let providers: HashMap<Agent, Arc<dyn Provider>> = agents
            .into_iter()
            .map(|agent| {
                let provider: Arc<dyn Provider> = Arc::new(Agent1 {
                    fake: FakeProvider::for_agent(agent, Duration::ZERO),
                    agent,
                    seen: Arc::clone(&seen),
                });
                (agent, provider)
            })
            .collect();
        let people = Arc::new(People::default());
        let choices = Arc::new(Choices::default());
        // Whoever of an engine before this one still works lets go of its store in a moment.
        let deadline = Instant::now() + Duration::from_secs(10);
        let store = loop {
            match Store::open(&tmp.path().join("sessions"), LockBy::Cli) {
                Ok(store) => break store,
                Err(error) => assert!(Instant::now() < deadline, "{error}"),
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        let engine = Engine::with_policy_and_accounts(
            store,
            providers,
            Arc::new(Chosen(Arc::clone(&choices))),
            Arc::clone(&people) as Arc<dyn Accounts>,
        )
        .unwrap();
        engine.set_agents_command(Some(PathBuf::from("/opt/relay")));
        let mut world = World {
            engine: rights::allowing(engine),
            tmp,
            seen,
            people,
            choices,
            project: String::new(),
        };
        world.project = world.add_project("shop");
        world
    }

    fn add_project(&self, name: &str) -> String {
        let folder = self.tmp.path().join(name);
        std::fs::create_dir_all(&folder).unwrap();
        self.engine.add_project(&folder).unwrap().id
    }

    fn thread(&self, agent: Agent, account: Option<&str>) -> Thread {
        self.thread_in(&self.project, agent, account)
    }

    fn thread_in(&self, project: &str, agent: Agent, account: Option<&str>) -> Thread {
        self.engine
            .create_thread(NewThread {
                project_id: project.to_owned(),
                agent,
                account_id: account.map(str::to_owned),
                account_name: None,
                native_id: None,
                title: "Parent".to_owned(),
                model: None,
                effort: None,
                access: AccessMode::Edit,
            })
            .unwrap()
    }

    fn call(&self, caller: &Caller, method: &str, params: Value) -> Value {
        self.engine
            .call(caller, method, params)
            .unwrap_or_else(|error| panic!("{method}: {error:?}"))
    }

    fn start_as(&self, caller: &Caller, thread: &Thread, access: AccessMode, text: &str) {
        self.call(
            caller,
            "thread.send",
            json!({ "id": thread.id, "clientMsgId": relay_agents::model::new_id(), "text": text,
                    "options": { "access": access } }),
        );
    }

    fn start(&self, thread: &Thread, text: &str) {
        self.start_as(&Caller::Desktop, thread, AccessMode::Edit, text);
    }

    /// Sends `text` and waits for the turn's end.
    fn run(&self, thread: &Thread, text: &str) -> Thread {
        self.start(thread, text);
        self.ended(&thread.id)
    }

    fn get(&self, id: &str) -> Option<Thread> {
        self.engine.with_store(|store| store.thread(id)).unwrap()
    }

    fn until<T>(&self, what: &str, mut found: impl FnMut() -> Option<T>) -> T {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if let Some(found) = found() {
                return found;
            }
            assert!(Instant::now() < deadline, "never came: {what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn ended(&self, id: &str) -> Thread {
        self.until("the end of a turn", || {
            self.get(id).filter(|thread| {
                matches!(thread.state, ThreadState::Idle | ThreadState::Failed) && thread.turn > 0
            })
        })
    }

    fn subs(&self, parent: &Thread) -> Vec<Thread> {
        self.engine
            .with_store(|store| store.sub_threads(&parent.id))
            .unwrap()
    }

    fn items(&self, thread: &Thread) -> Vec<Item> {
        self.engine
            .with_store(|store| store.items(&thread.id, None, 500))
            .unwrap()
    }

    /// The work the thread shows, as its title, whether it went on, how it stands and its answer.
    fn given(&self, thread: &Thread) -> Vec<(String, bool, ItemStatus, Option<String>)> {
        self.items(thread)
            .into_iter()
            .filter_map(|item| match item.kind {
                ItemKind::Delegation {
                    title,
                    continued,
                    answer,
                    ..
                } => Some((title, continued, item.status, answer)),
                _ => None,
            })
            .collect()
    }

    /// What the agent was told of each of its calls, in order.
    fn told(&self, thread: &Thread) -> Vec<Value> {
        self.items(thread)
            .into_iter()
            .filter_map(|item| match item.kind {
                ItemKind::AssistantMessage { text, .. } => {
                    Some(serde_json::from_str(&text).unwrap_or(Value::String(text)))
                }
                _ => None,
            })
            .collect()
    }

    fn queued(&self, thread: &Thread) -> usize {
        let queued = self.engine.with_store(|store| store.queued(&thread.id));
        queued.unwrap().len()
    }

    /// Every slot of the sub-sessions is taken, until the thread this returns is stopped.
    fn fill_the_slots(&self) -> Thread {
        let filler = self.thread(Agent::Codex, None);
        let more = json!({ "session": "new", "background": true });
        let mut lines = vec![give_with("antigravity", "wait", more); MAX_RUNNING_SUBS];
        lines.push("wait".into());
        self.start(&filler, &lines.join("\n"));
        self.until("the slots are taken", || {
            let subs = self.subs(&filler);
            let running = subs.iter().filter(|sub| sub.state == ThreadState::Running);
            (running.count() == MAX_RUNNING_SUBS).then_some(())
        });
        filler
    }

    fn seen_of(&self, thread: &Thread) -> Seen {
        let seen = self.seen.lock().unwrap();
        let of_it = seen.iter().rev().find(|seen| seen.thread == thread.id);
        of_it.expect("a turn of it").clone()
    }
}

/// A call as the agent's own tool server makes it, from another process: what gives it up, and
/// its answer.
fn call_in(
    dir: &std::path::Path,
    tool: &str,
    arguments: Value,
) -> (Arc<AtomicBool>, std::thread::JoinHandle<calls::Answer>) {
    let cancel = Arc::new(AtomicBool::new(false));
    let (dir, given_up) = (dir.to_owned(), Arc::clone(&cancel));
    let call = calls::Call {
        tool: tool.to_owned(),
        arguments,
    };
    let answer = std::thread::spawn(move || calls::call(&dir, &call, &given_up, &|| false));
    (cancel, answer)
}

fn give(to: &str, task: &str) -> String {
    give_with(to, task, json!({}))
}

fn give_with(to: &str, task: &str, more: Value) -> String {
    let mut arguments = json!({ "to": to, "task": task, "title": format!("Work for {to}") });
    for (key, value) in more.as_object().unwrap() {
        arguments[key] = value.clone();
    }
    format!("call delegate {arguments}")
}

#[test]
fn work_is_done_in_a_sub_session_and_its_last_words_come_back() {
    let world = World::new();
    let parent = world.thread(Agent::Claude, Some("alto"));
    let ended = world.run(&parent, &give("codex", "say looking\nsay the cart is done"));
    assert_eq!(ended.state, ThreadState::Idle);

    let [sub] = &world.subs(&parent)[..] else {
        panic!("one sub-session");
    };
    assert_eq!(sub.parent_id.as_deref(), Some(parent.id.as_str()));
    assert_eq!(
        (sub.agent, sub.title.as_str()),
        (Agent::Codex, "Work for codex")
    );
    assert_eq!((sub.state, sub.turn), (ThreadState::Idle, 1));
    // The agent that gave the work reads it, not the owner; its own turn is news as ever.
    assert!(!sub.unread && ended.unread);

    // One item for the work, none for the call, and the answer for the agent.
    let done = Some("the cart is done".to_owned());
    assert_eq!(
        world.given(&parent),
        [("Work for codex".into(), false, ItemStatus::Completed, done)]
    );
    assert!(
        !world
            .items(&parent)
            .iter()
            .any(|item| matches!(item.kind, ItemKind::ToolCall { .. }))
    );
    assert_eq!(
        world.told(&parent),
        [
            json!({ "session": sub.id, "agent": "codex", "status": "finished", "answer": "the cart is done" })
        ]
    );
}

#[test]
fn more_work_goes_on_where_the_agent_worked_before() {
    let world = World::new();
    let parent = world.thread(Agent::Claude, Some("alto"));
    let twice = [
        give("codex", "say one"),
        give("antigravity", "say two"),
        give("codex", "say three"),
    ];
    world.run(&parent, &twice.join("\n"));
    world.run(&parent, &give("codex", "say four"));
    let subs = world.subs(&parent);
    assert_eq!(
        subs.iter()
            .map(|sub| (sub.agent, sub.turn))
            .collect::<Vec<_>>(),
        [(Agent::Codex, 3), (Agent::Antigravity, 1)]
    );
    let went_on: Vec<bool> = world.given(&parent).iter().map(|given| given.1).collect();
    assert_eq!(went_on, [false, false, true, true]);

    // Unrelated work starts anew when the agent says so, and an id names one of its own.
    world.run(
        &parent,
        &give_with("codex", "say five", json!({ "session": "new" })),
    );
    world.run(
        &parent,
        &give_with("codex", "say six", json!({ "session": subs[0].id })),
    );
    let turns: Vec<i64> = world.subs(&parent).iter().map(|sub| sub.turn).collect();
    assert_eq!(turns, [4, 1, 1]);
    let other = world.thread(Agent::Codex, None);
    world.run(
        &other,
        &give_with("codex", "say no", json!({ "session": subs[0].id })),
    );
    assert_eq!(
        world.told(&other),
        [json!("This session gave that sub-session no work.")]
    );
    assert!(world.subs(&other).is_empty());
}

#[test]
fn work_gets_no_more_access_than_the_turn_that_gives_it() {
    let world = World::new();
    for (giver, gets) in [
        (AccessMode::Read, AccessMode::Read),
        (AccessMode::Ask, AccessMode::Ask),
        (AccessMode::Full, AccessMode::Auto),
    ] {
        let parent = world.thread(Agent::Codex, None);
        world.start_as(
            &Caller::Desktop,
            &parent,
            giver,
            &give("antigravity", "say ok"),
        );
        world.ended(&parent.id);
        let sub = world.subs(&parent).remove(0);
        assert_eq!(world.seen_of(&sub).access, gets, "{giver:?}");
        // Only a turn that may read says so of its tool: an agent that plans may still ask.
        let offer = world.seen_of(&parent).offer.unwrap();
        assert_eq!(
            offer.tools[0]["annotations"]["readOnlyHint"],
            giver == AccessMode::Read
        );
    }
    let parent = world.thread(Agent::Codex, None);
    world.run(
        &parent,
        &give_with("antigravity", "say ok", json!({ "read_only": true })),
    );
    assert_eq!(
        world.seen_of(&world.subs(&parent)[0]).access,
        AccessMode::Read
    );
}

#[test]
fn claude_works_as_the_account_the_owner_last_used_in_the_project() {
    let world = World::new();
    *world.people.in_use.lock().unwrap() = Some("alto".into());
    let account = |parent: &Thread| {
        world.run(parent, &give("claude", "say ok"));
        world
            .subs(parent)
            .first()
            .and_then(|sub| sub.account_id.clone())
    };
    let gpt = |project: &str| world.thread_in(project, Agent::Codex, None);
    // Never used here: the one its app is signed in with.
    assert_eq!(account(&gpt(&world.project)).as_deref(), Some("alto"));
    // Used here: that one, and work Claude did in between chooses nothing.
    let own = world.thread(Agent::Claude, Some("vertex"));
    world.run(&own, "say hello");
    assert_eq!(account(&gpt(&world.project)).as_deref(), Some("vertex"));
    assert_eq!(account(&gpt(&world.project)).as_deref(), Some("vertex"));
    // A Claude session's own account before both.
    let alto = world.thread(Agent::Claude, Some("alto"));
    assert_eq!(account(&alto).as_deref(), Some("alto"));

    // One that is signed out is no choice; with none left Claude is not offered, and says why.
    world
        .people
        .signed_out
        .lock()
        .unwrap()
        .insert("alto".into());
    let parent = gpt(&world.add_project("other"));
    assert_eq!(account(&parent), None);
    let offer = world.seen_of(&parent).offer.unwrap();
    assert_eq!(
        offer.tools[0]["inputSchema"]["properties"]["to"]["enum"],
        json!(["codex", "antigravity"])
    );
    assert!(!offer.instructions.to_lowercase().contains("claude"));
    assert!(
        offer
            .instructions
            .starts_with("Give work to Gemini on this computer")
    );
    let said = world.told(&parent)[0].to_string();
    assert!(said.contains("claude has no signed-in account"), "{said}");
}

#[test]
fn turns_that_wait_for_their_work_never_keep_it_from_starting() {
    let world = World::new();
    let parents: Vec<Thread> = (0..MAX_RUNNING)
        .map(|_| world.thread(Agent::Codex, None))
        .collect();
    for parent in &parents {
        world.start(parent, &give("antigravity", "say ok"));
    }
    for parent in &parents {
        world.ended(&parent.id);
        assert_eq!(world.given(parent)[0].2, ItemStatus::Completed);
    }
}

#[test]
fn stop_ends_the_work_that_runs_and_the_work_that_waits() {
    let world = World::new();
    let parent = world.thread(Agent::Codex, None);
    let more = json!({ "session": "new", "background": true });
    let mut lines: Vec<String> = (0..MAX_RUNNING_SUBS + 2)
        .map(|_| give_with("antigravity", "wait", more.clone()))
        .collect();
    lines.push("wait".into());
    world.start(&parent, &lines.join("\n"));
    let states =
        || -> Vec<ThreadState> { world.subs(&parent).iter().map(|sub| sub.state).collect() };
    world.until("the last one waits", || {
        (states()
            .iter()
            .filter(|state| **state == ThreadState::Queued)
            .count()
            == 2)
            .then_some(())
    });
    assert_eq!(world.told(&parent)[0]["status"], "working");
    assert_eq!(
        world.told(&parent).last().unwrap()["status"],
        "waiting for its turn to start"
    );

    world.engine.stop(&parent.id).unwrap();
    world.until("all of it stops", || {
        states()
            .iter()
            .all(|state| *state == ThreadState::Idle)
            .then_some(())
    });
    world.ended(&parent.id);
    let given = world.given(&parent);
    assert_eq!(given.len(), MAX_RUNNING_SUBS + 2);
    assert!(
        given.iter().all(|given| given.2 == ItemStatus::Cancelled),
        "{given:?}"
    );
    // The two that waited never ran, and never will.
    let turns: i64 = world.subs(&parent).iter().map(|sub| sub.turn).sum();
    assert_eq!(turns, MAX_RUNNING_SUBS as i64);
    for sub in world.subs(&parent) {
        assert!(
            world
                .engine
                .with_store(|store| store.queued(&sub.id))
                .unwrap()
                .is_empty()
        );
    }
}

#[test]
fn work_in_the_background_is_asked_for_later() {
    let world = World::new();
    let parent = world.thread(Agent::Codex, None);
    world.run(
        &parent,
        &give_with("antigravity", "say ready", json!({ "background": true })),
    );
    let sub = world.subs(&parent).remove(0);
    world.ended(&sub.id);
    // It ended after the turn that gave it, whose item says so all the same.
    assert_eq!(world.given(&parent)[0].2, ItemStatus::Completed);
    let ask = json!({ "session": sub.id });
    world.run(&parent, &format!("call delegate_result {ask}"));
    assert_eq!(world.told(&parent)[1]["answer"], "ready");
    // One that goes on is waited for only as long as the agent says.
    let more = json!({ "background": true });
    let ask = json!({ "session": sub.id, "wait_seconds": 0 });
    let lines = [
        give_with("antigravity", "wait", more),
        format!("call delegate_result {ask}"),
    ];
    world.run(&parent, &lines.join("\n"));
    assert_eq!(world.told(&parent).last().unwrap()["status"], "working");
}

#[test]
fn a_failure_is_told_and_a_sub_session_gives_no_work_on() {
    let world = World::new();
    let parent = world.thread(Agent::Codex, None);
    world.run(&parent, &give("antigravity", "fail usage-limit"));
    assert_eq!(world.told(&parent)[0]["status"], "failed");
    assert_eq!(world.told(&parent)[0]["error"], "Usage limit reached");
    assert_eq!(world.given(&parent)[0].2, ItemStatus::Failed);

    world.run(&parent, &give("antigravity", &give("codex", "say no")));
    let sub = world.subs(&parent).remove(0);
    assert!(world.seen_of(&sub).offer.is_none());
    // Relay gave it no tools: a call of a server that only has the name is shown as any other.
    assert!(world.items(&sub).iter().any(|item| matches!(
        &item.kind,
        ItemKind::ToolCall { title, .. } if title == "relay_agents.delegate"
    )));
    assert_eq!(world.told(&parent)[1]["status"], "failed");
    assert!(world.subs(&sub).is_empty());
}

#[test]
fn work_that_cannot_start_or_that_the_owner_takes_away_keeps_nobody_waiting() {
    let world = World::new();
    *world.people.in_use.lock().unwrap() = Some("alto".into());
    let parent = world.thread(Agent::Codex, None);
    world.people.busy.store(true, Ordering::SeqCst);
    world.run(&parent, &give("claude", "say no"));
    let why = "This account's Claude Code profile is busy.";
    assert_eq!(world.told(&parent)[0]["error"], why);
    let given = world.given(&parent);
    assert_eq!(
        (given[0].2, given[0].3.as_deref()),
        (ItemStatus::Failed, Some(why))
    );
    // The agent that gave it was told: it is no news for the owner.
    assert!(!world.subs(&parent)[0].unread);

    // Work that waits for a slot, taken out of its queue on the page.
    let more = json!({ "session": "new", "background": true });
    let mut lines: Vec<String> = (0..MAX_RUNNING_SUBS)
        .map(|_| give_with("antigravity", "wait", more.clone()))
        .collect();
    lines.push(give_with("codex", "say never", json!({ "session": "new" })));
    world.start(&parent, &lines.join("\n"));
    let last = world.until("the one that waits", || {
        let sub = world.subs(&parent).pop()?;
        (sub.agent == Agent::Codex && sub.state == ThreadState::Queued).then_some(sub)
    });
    let queued = world.engine.with_store(|store| store.queued(&last.id));
    let message = queued.unwrap().remove(0);
    world.engine.remove_queued(&last.id, &message.id).unwrap();
    world.ended(&parent.id);
    assert_eq!(world.told(&parent).last().unwrap()["status"], "stopped");
    assert_eq!(world.get(&last.id).unwrap().turn, 0);

    // The same by Stop, in the sub-session; the first ones still hold the slots.
    let other = world.thread(Agent::Codex, None);
    world.start(&other, &give("antigravity", "say never"));
    let sub = world.until("it waits", || {
        let sub = world.subs(&other).pop()?;
        (sub.state == ThreadState::Queued).then_some(sub)
    });
    world.engine.stop(&sub.id).unwrap();
    world.ended(&other.id);
    assert_eq!(world.told(&other)[0]["status"], "stopped");
    assert_eq!((world.queued(&sub), world.subs(&other)[0].turn), (0, 0));
}

#[test]
fn work_never_starts_what_the_owner_left_waiting_in_a_sub_session() {
    let world = World::new();
    let parent = world.thread(Agent::Codex, None);
    world.run(&parent, &give("antigravity", "say one"));
    let sub = world.subs(&parent).remove(0);
    let stands = |state: ThreadState| {
        world.until("its state", || {
            (world.get(&sub.id)?.state == state).then_some(())
        });
    };
    let there = give_with("antigravity", "say no", json!({ "session": sub.id }));
    // The owner writes there: it is busy, and after Stop what they wrote last still waits.
    world.start(&sub, "wait");
    stands(ThreadState::Running);
    world.start(&sub, "say later");
    for state in [ThreadState::Running, ThreadState::Idle] {
        world.run(&parent, &there);
        let said = world.told(&parent).pop().unwrap().to_string();
        assert!(said.contains("takes no work now"), "{said}");
        if state == ThreadState::Running {
            world.engine.stop(&sub.id).unwrap();
            stands(ThreadState::Idle);
        }
    }
    world.run(&parent, &give("antigravity", "say two"));
    assert_eq!(world.told(&parent).last().unwrap()["answer"], "two");
    assert_eq!((world.queued(&sub), world.subs(&parent).len()), (1, 2));

    // Nor does it go on in one the owner put away.
    let second = world.subs(&parent).pop().unwrap();
    let away = json!({ "id": second.id, "archived": true });
    world.call(&Caller::Desktop, "thread.update", away);
    world.run(&parent, &give("antigravity", "say three"));
    assert_eq!(world.subs(&parent).len(), 3);
}

#[test]
fn each_call_is_answered_with_its_own_work() {
    let world = World::new();
    let parent = world.thread(Agent::Codex, None);
    world.start(&parent, "say hello\nwait");
    let dir = world.until("the turn", || {
        let seen = world.seen.lock().unwrap();
        seen.last().and_then(|seen| seen.calls.clone())
    });
    let work = |task: &str, more: Value| {
        let mut work = json!({ "to": "antigravity", "task": task, "title": "Look" });
        for (key, value) in more.as_object().unwrap() {
            work[key] = value.clone();
        }
        call_in(&dir, "delegate", work).1
    };
    let first = work("say one", json!({}));
    world.until("its end", || {
        (world.given(&parent).first()?.2 == ItemStatus::Completed).then_some(())
    });
    // The folder is looked at every 150 ms: the first call is most likely not answered yet.
    let sub = world.subs(&parent).remove(0);
    let second = work("say two", json!({ "session": sub.id }));
    assert_eq!(first.join().unwrap().unwrap()["answer"], "one");
    assert_eq!(second.join().unwrap().unwrap()["answer"], "two");
    world.engine.stop(&parent.id).unwrap();
}

#[test]
fn work_ends_when_its_agent_gives_up_the_call_that_gave_it() {
    let world = World::new();
    let parent = world.thread(Agent::Codex, None);
    world.start(&parent, "say hello\nwait");
    let seen = world.until("the turn", || {
        let seen = world.seen.lock().unwrap();
        seen.last().and_then(|seen| seen.calls.clone())
    });
    let call = |tool: &str, arguments: Value| call_in(&seen, tool, arguments);
    let work = json!({ "to": "antigravity", "task": "wait", "title": "Look" });
    let (cancel, answer) = call("delegate", work);
    let sub = world.until("the work", || {
        world
            .subs(&parent)
            .pop()
            .filter(|sub| sub.state == ThreadState::Running)
    });
    // Giving up only the wait for it leaves it going.
    let (late, waits) = call("delegate_result", json!({ "session": sub.id }));
    std::thread::sleep(Duration::from_millis(400));
    late.store(true, Ordering::SeqCst);
    assert!(waits.join().unwrap().is_err());
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(world.get(&sub.id).unwrap().state, ThreadState::Running);

    cancel.store(true, Ordering::SeqCst);
    assert!(answer.join().unwrap().is_err());
    world.ended(&sub.id);
    world.until("the item", || {
        (world.given(&parent)[0].2 == ItemStatus::Cancelled).then_some(())
    });
    // A tool it has not, and a sub-session it has not.
    let (_, unknown) = call("reboot", json!({}));
    assert!(unknown.join().unwrap().unwrap_err().contains("reboot"));
    let (_, nobody) = call("delegate_result", json!({ "session": "someone" }));
    assert!(nobody.join().unwrap().is_err());
    world.engine.stop(&parent.id).unwrap();
}

#[test]
fn the_host_looks_for_the_agents_before_a_turn_starts_whoever_starts_it() {
    let world = World::new();
    let looks = Arc::new(Mutex::new(0));
    world.engine.set_look_for_agents({
        let looks = Arc::clone(&looks);
        Arc::new(move || *looks.lock().unwrap() += 1)
    });
    let since = |before: usize| *looks.lock().unwrap() - before;
    world.call(
        &Caller::Desktop,
        "project.phone",
        json!({ "id": world.project, "on": true }),
    );
    let parent = world.thread(Agent::Codex, None);
    world.run(&parent, "say hello");
    assert_eq!(since(0), 1);
    // From a phone, and for work an agent gives.
    let phone = Caller::Device { id: PHONE.into() };
    world.start_as(
        &phone,
        &parent,
        AccessMode::Edit,
        &give("antigravity", "say ok"),
    );
    world.ended(&parent.id);
    assert_eq!(since(1), 2);
    world.call(&Caller::Desktop, "state.get", json!({}));
    assert_eq!(since(3), 0);
}

#[test]
fn nothing_is_offered_while_the_owner_has_it_turned_off() {
    let world = World::new();
    let parent = world.thread(Agent::Codex, None);
    world.run(&parent, "say hello");
    assert!(world.seen_of(&parent).offer.is_some());
    world.choices.off.store(true, Ordering::SeqCst);
    world.run(&parent, "say hello");
    assert!(world.seen_of(&parent).offer.is_none());
}

#[test]
fn a_session_takes_its_sub_sessions_with_it() {
    let world = World::new();
    let parent = world.thread(Agent::Codex, None);
    world.run(&parent, &give("antigravity", "say ok"));
    let update = |patch: Value| {
        let mut params = json!({ "id": parent.id });
        for (key, value) in patch.as_object().unwrap() {
            params[key] = value.clone();
        }
        world.call(&Caller::Desktop, "thread.update", params);
        world.subs(&parent).remove(0)
    };
    assert!(update(json!({ "archived": true })).archived);
    assert!(!update(json!({ "archived": false })).archived);
    assert!(update(json!({ "notForPhones": true })).not_for_phones);
    // One made later is kept from phones too.
    world.run(&parent, &give("codex", "say ok"));
    assert!(world.subs(&parent)[1].not_for_phones);

    // Removed with it, also while they work.
    world.start(&parent, &give("antigravity", "wait"));
    let sub = world.subs(&parent).remove(0);
    world.until("it works", || {
        (world.get(&sub.id)?.state == ThreadState::Running).then_some(())
    });
    world.call(
        &Caller::Desktop,
        "thread.remove",
        json!({ "id": parent.id }),
    );
    assert!(world.get(&parent.id).is_none() && world.get(&sub.id).is_none());
    assert!(world.subs(&parent).is_empty());
}

#[test]
fn a_removed_sub_session_leaves_its_work_stopped() {
    let world = World::new();
    let parent = world.thread(Agent::Codex, None);
    world.start(&parent, &give("antigravity", "wait"));
    let sub = world.until("the sub-session", || world.subs(&parent).pop());
    world.until("it works", || {
        (world.get(&sub.id)?.state == ThreadState::Running).then_some(())
    });
    world.engine.remove_thread(&sub.id).unwrap();
    world.ended(&parent.id);
    assert_eq!(world.given(&parent)[0].2, ItemStatus::Cancelled);
    assert_eq!(world.told(&parent)[0]["status"], "stopped");
}

#[test]
fn a_phones_turn_gives_work_only_where_the_phone_could_start_a_session() {
    let world = World::new();
    let phone = Caller::Device { id: PHONE.into() };
    *world.people.in_use.lock().unwrap() = Some("alto".into());
    let desktop = &Caller::Desktop;
    world.call(
        desktop,
        "project.phone",
        json!({ "id": world.project, "on": true }),
    );
    let parent = world.thread(Agent::Codex, None);
    world.start_as(&phone, &parent, AccessMode::Edit, &give("claude", "say ok"));
    world.ended(&parent.id);
    assert!(world.subs(&parent).is_empty());

    world.choices.on_phone.lock().unwrap().insert("alto".into());
    world.start_as(&phone, &parent, AccessMode::Edit, &give("claude", "say ok"));
    world.ended(&parent.id);
    let sub = world.subs(&parent).remove(0);
    assert_eq!(sub.account_id.as_deref(), Some("alto"));
    let message = world.engine.with_store(|store| store.last_started(&sub.id));
    assert_eq!(message.unwrap().unwrap().device.as_deref(), Some(PHONE));
    let state = world.call(&phone, "state.get", json!({}));
    assert_eq!(state["threads"].as_array().unwrap().len(), 2);
}

#[test]
fn work_that_waited_when_relay_quit_or_crashed_does_not_start_when_it_opens_again() {
    for crash in [false, true] {
        let world = World::new();
        let filler = world.fill_the_slots();
        let parent = world.thread(Agent::Codex, None);
        world.start(&parent, &give("codex", "say old"));
        let sub = world.until("it waits", || {
            let sub = world.subs(&parent).pop()?;
            (sub.state == ThreadState::Queued).then_some(sub)
        });
        if !crash {
            world.engine.shutdown();
        }
        let World { tmp, engine, .. } = world;
        drop(engine);
        // What a crash leaves of the running turns' files is nobody's.
        let left = tmp.path().join("sessions/runs/calls-left");
        std::fs::create_dir_all(&left).unwrap();
        let world = World::at(tmp);
        assert!(!left.exists());
        for thread in [&filler, &parent] {
            let given = world.given(thread);
            assert!(given.iter().all(|given| given.2 == ItemStatus::Cancelled));
        }
        assert_eq!(world.queued(&sub), 0, "crash: {crash}");
        // The next work is all that runs there.
        world.run(&parent, &give("codex", "say new"));
        assert_eq!(world.told(&sub), [json!("new")]);
    }
}

#[test]
fn calls_come_through_a_folder_of_relays_own_that_stays_the_same() {
    let world = World::new();
    let parent = world.thread(Agent::Codex, None);
    world.run(&parent, &give("antigravity", "say one"));
    // Not among the temporary files, where a sandboxed agent of another session may write.
    let folder = world.seen_of(&parent).calls.unwrap();
    assert!(folder.starts_with(world.tmp.path().join("sessions")));
    // Codex keeps the server it was given at first: should the folder go, it comes back there.
    std::fs::remove_dir_all(&folder).unwrap();
    world.run(&parent, &give("antigravity", "say two"));
    assert_eq!(world.told(&parent)[1]["answer"], "two");
    assert_eq!(world.seen_of(&parent).calls.unwrap(), folder);
}

#[test]
fn a_phone_sees_a_sub_session_only_while_it_sees_the_session_above_it() {
    let world = World::new();
    let phone = Caller::Device { id: PHONE.into() };
    let desktop = &Caller::Desktop;
    let open_project = |on: bool| {
        let project = json!({ "id": world.project, "on": on });
        world.call(desktop, "project.phone", project);
    };
    open_project(true);
    // Claude works as an account that is closed to phones, GPT as none that could be.
    let parent = world.thread(Agent::Claude, Some("vertex"));
    world.run(&parent, &give("codex", "say ok"));
    let sub = world.subs(&parent).remove(0);
    let sees = || -> HashSet<String> {
        let state = world.call(&phone, "state.get", json!({}));
        let threads = state["threads"].as_array().unwrap().iter();
        threads
            .map(|thread| thread["id"].as_str().unwrap().to_owned())
            .collect()
    };
    assert!(sees().is_empty());
    let send = json!({ "id": sub.id, "clientMsgId": "m1", "text": "say hi" });
    let refused = world.engine.call(&phone, "thread.send", send).unwrap_err();
    assert_eq!(serde_json::to_value(refused.code).unwrap(), "not-found");

    // Whatever opens or closes the one above opens or closes it, for a page that listens too.
    let both = HashSet::from([parent.id.clone(), sub.id.clone()]);
    let heard = world.engine.subscribe(phone.clone());
    let told = |arrive: bool| {
        let mut ids = HashSet::new();
        world.until("both told", || {
            while let Ok(envelope) = heard.recv_timeout(Duration::from_millis(1)) {
                match envelope.op {
                    Op::ThreadUpsert { thread } if arrive => ids.insert(thread.id),
                    Op::ThreadRemove { id } if !arrive => ids.insert(id),
                    _ => false,
                };
            }
            (ids == both).then_some(())
        });
        let now = if arrive { both.clone() } else { HashSet::new() };
        assert_eq!(sees(), now);
    };
    let account = |on: bool| {
        let mut open = world.choices.on_phone.lock().unwrap();
        if on {
            open.insert("vertex".into());
        } else {
            open.clear();
        }
        drop(open);
        world.engine.phone_policy_changed();
    };
    let keep = |on: bool| {
        let update = json!({ "id": parent.id, "notForPhones": on });
        world.call(desktop, "thread.update", update);
    };
    account(true);
    told(true);
    account(false);
    told(false);
    account(true);
    told(true);
    keep(true);
    told(false);
    keep(false);
    told(true);
    open_project(false);
    told(false);
    open_project(true);
    told(true);
}

#[test]
fn work_cut_short_by_a_quit_is_stopped_and_can_go_on_after_it() {
    let world = World::new();
    let parent = world.thread(Agent::Codex, None);
    world.run(&parent, &give("antigravity", "say one"));
    world.start(&parent, &give("antigravity", "wait"));
    world.until("it works", || {
        (world.subs(&parent)[0].state == ThreadState::Running).then_some(())
    });
    // As in a crash: nothing is said goodbye to.
    let World { tmp, engine, .. } = world;
    drop(engine);
    let world = World::at(tmp);
    let statuses: Vec<ItemStatus> = world.given(&parent).iter().map(|given| given.2).collect();
    assert_eq!(statuses, [ItemStatus::Completed, ItemStatus::Cancelled]);
    world.run(&parent, &give("antigravity", "say two"));
    assert_eq!(world.subs(&parent).len(), 1);
    assert!(world.given(&parent)[2].1);
}

fn git(folder: &Path, arguments: &[&str]) {
    let done = std::process::Command::new("git")
        .current_dir(folder)
        .args(["-c", "commit.gpgsign=false"])
        .args(arguments)
        .output()
        .unwrap();
    assert!(done.status.success(), "git {arguments:?}: {done:?}");
}

#[test]
fn work_is_done_in_the_working_copy_of_the_session_that_gives_it() {
    let world = World::new();
    let folder = world.tmp.path().join("shop");
    git(&folder, &["init", "-q", "-b", "main"]);
    // The computer may have no name of its own for commits.
    git(&folder, &["config", "user.name", "A"]);
    git(&folder, &["config", "user.email", "a@example.com"]);
    std::fs::write(folder.join("cart.txt"), "cart\n").unwrap();
    git(&folder, &["add", "."]);
    git(&folder, &["commit", "-q", "-m", "first"]);
    world
        .engine
        .set_worktree_folder(world.tmp.path().join("copies"));
    let desktop = &Caller::Desktop;
    let base = world.call(
        desktop,
        "worktree.base",
        json!({ "projectId": world.project }),
    );
    let made = world.call(
        desktop,
        "thread.create",
        json!({ "projectId": world.project, "agent": "codex", "access": "edit",
                "worktree": { "base": base["base"]["commit"], "name": "cart" } }),
    );
    let parent: Thread = serde_json::from_value(made["thread"].clone()).unwrap();
    let copy = real_path(Path::new(&parent.worktree.as_ref().unwrap().path)).unwrap();
    // As git and the agents' CLIs take it: on Windows without the `\\?\` `canonicalize` begins with.
    assert!(!copy.to_string_lossy().starts_with(r"\\?\"), "{copy:?}");
    world.run(&parent, &give("antigravity", "say ok"));
    let sub = world.subs(&parent).remove(0);
    assert_eq!(world.seen_of(&sub).folder, copy);
    // What Changes shows of it is the copy too.
    std::fs::write(copy.join("cart.txt"), "changed\n").unwrap();
    let changes = world.call(desktop, "changes.get", json!({ "threadId": sub.id }));
    assert_eq!(changes["files"][0]["path"], "cart.txt");

    // While the sub-session may write there nothing takes the copy away or commits it.
    let seen = world.call(
        desktop,
        "worktree.inspect",
        json!({ "threadId": parent.id }),
    );
    world.call(
        desktop,
        "thread.send",
        json!({ "id": sub.id, "clientMsgId": "own", "text": "wait" }),
    );
    let refused = |method: &str, params: Value| {
        let error = world.engine.call(desktop, method, params).unwrap_err();
        serde_json::to_value(error.code).unwrap()
    };
    let remove = json!({ "threadId": parent.id, "fingerprint": seen["worktree"]["fingerprint"] });
    assert_eq!(refused("worktree.remove", remove.clone()), "busy");
    assert_eq!(
        refused("commit.preview", json!({ "threadId": parent.id })),
        "busy"
    );
    assert_eq!(
        refused(
            "restore.preview",
            json!({ "threadId": parent.id, "turn": 1 })
        ),
        "busy"
    );
    // The project's own folder is nothing to it.
    let beside = world.thread(Agent::Codex, None);
    world.call(desktop, "commit.preview", json!({ "threadId": beside.id }));

    world.engine.stop(&sub.id).unwrap();
    world.ended(&sub.id);
    // Its worker counts as writing there for a moment longer.
    world.until("the copy is deleted", || {
        let removed = world
            .engine
            .call(desktop, "worktree.remove", remove.clone());
        removed.ok()
    });
    assert!(!copy.exists());
    // Without the copy it has nowhere to work.
    world.call(
        desktop,
        "thread.send",
        json!({ "id": sub.id, "clientMsgId": "late", "text": "say hello" }),
    );
    let failed = world.until("the refusal", || {
        world.get(&sub.id).filter(|sub| sub.error.is_some())
    });
    assert!(failed.error.unwrap().text.contains("working copy"));
}
