//! Swapping an agent's provider while Relay runs (`Engine::set_provider`), `agents-changed`, and
//! what the host learns about running and waiting turns (`Engine::set_activity_listener`).
#[path = "support/rights.rs"]
mod rights;

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use relay_agents::api::ApiError;
use relay_agents::engine::{Activity, Engine, EngineError, NewMessage, NewThread, Subscription};
use relay_agents::model::{
    AccessMode, Agent, ApprovalChoice, Caller, Capabilities, Envelope, ItemKind, Model, Op,
    ThreadState,
};
use relay_agents::provider::{CapabilitiesChanged, Provider, Sink, Stop, TurnEnd, TurnRequest};
use relay_agents::providers::fake::FakeProvider;
use relay_agents::store::Store;
use relay_core::process_lock::LockBy;
use serde_json::json;
use tempfile::tempdir;

const WAIT: Duration = Duration::from_secs(5);

/// A fake Codex provider that keeps what was asked of it.
struct Probe {
    name: &'static str,
    inner: FakeProvider,
    /// How long a turn goes on after the fake has returned: a provider slow to end.
    linger: Duration,
    turns: Mutex<Vec<String>>,
    forgotten: Mutex<Vec<String>>,
    shutdowns: AtomicUsize,
    notify: Mutex<Option<CapabilitiesChanged>>,
}

impl Probe {
    fn new(name: &'static str) -> Arc<Probe> {
        Self::lingering(name, Duration::ZERO)
    }

    fn lingering(name: &'static str, linger: Duration) -> Arc<Probe> {
        Arc::new(Probe {
            name,
            inner: FakeProvider::for_agent(Agent::Codex, Duration::from_millis(5)),
            linger,
            turns: Mutex::new(Vec::new()),
            forgotten: Mutex::new(Vec::new()),
            shutdowns: AtomicUsize::new(0),
            notify: Mutex::new(None),
        })
    }

    fn turns(&self) -> Vec<String> {
        self.turns.lock().unwrap().clone()
    }

    fn forgotten(&self) -> Vec<String> {
        self.forgotten.lock().unwrap().clone()
    }

    fn shutdowns(&self) -> usize {
        self.shutdowns.load(Ordering::SeqCst)
    }
}

impl Provider for Probe {
    fn capabilities(&self) -> Capabilities {
        self.inner.capabilities()
    }

    fn on_capabilities_changed(&self, notify: CapabilitiesChanged) {
        *self.notify.lock().unwrap() = Some(notify);
    }

    fn models(&self, _account_id: Option<&str>) -> Vec<Model> {
        vec![Model {
            id: self.name.to_owned(),
            name: self.name.to_owned(),
            note: None,
            efforts: vec![],
            default_effort: None,
            is_default: true,
            variants: vec![],
            ..Model::default()
        }]
    }

    fn run_turn(&self, request: &TurnRequest, sink: &dyn Sink, stop: &Stop) -> TurnEnd {
        self.turns.lock().unwrap().push(request.message_id.clone());
        let end = self.inner.run_turn(request, sink, stop);
        std::thread::sleep(self.linger);
        end
    }

    fn forget_thread(&self, native_id: &str) {
        self.forgotten.lock().unwrap().push(native_id.to_owned());
    }

    fn shutdown(&self) {
        self.shutdowns.fetch_add(1, Ordering::SeqCst);
    }
}

fn engine_with(dir: &Path, codex: Option<Arc<dyn Provider>>) -> Arc<Engine> {
    let store = Store::open(dir, LockBy::Cli).unwrap();
    let mut providers: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
    if let Some(codex) = codex {
        providers.insert(Agent::Codex, codex);
    }
    rights::allowing(Engine::new(store, providers).unwrap())
}

fn codex_thread(engine: &Engine, root: &Path) -> String {
    let folder = root.join("workspace");
    std::fs::create_dir_all(&folder).unwrap();
    let project = engine.add_project(&folder).unwrap();
    engine
        .create_thread(NewThread {
            project_id: project.id,
            agent: Agent::Codex,
            account_id: None,
            account_name: None,
            native_id: None,
            title: "Swap".to_owned(),
            model: None,
            effort: None,
            access: AccessMode::Ask,
        })
        .unwrap()
        .id
}

fn msg(id: &str, text: &str) -> NewMessage {
    NewMessage {
        id: id.to_owned(),
        text: text.to_owned(),
        attachments: vec![],
        options: None,
        device: None,
    }
}

fn recv_until(sub: &Subscription, mut pred: impl FnMut(&Envelope) -> bool) -> Vec<Envelope> {
    let deadline = Instant::now() + WAIT;
    let mut seen = Vec::new();
    loop {
        let left = deadline
            .checked_duration_since(Instant::now())
            .unwrap_or_else(|| panic!("timed out; received {seen:#?}"));
        let env = sub
            .recv_timeout(left)
            .unwrap_or_else(|e| panic!("subscription ended ({e:?}); received {seen:#?}"));
        let done = pred(&env);
        seen.push(env);
        if done {
            return seen;
        }
    }
}

fn wait_for(what: &str, mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + WAIT;
    while !check() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn thread_state_is(thread_id: &str, state: ThreadState) -> impl FnMut(&Envelope) -> bool + '_ {
    move |env| matches!(&env.op, Op::ThreadUpsert { thread } if thread.id == thread_id && thread.state == state)
}

/// The approval item a thread waits on.
fn open_approval(sub: &Subscription, thread_id: &str) -> String {
    recv_until(
        sub,
        thread_state_is(thread_id, ThreadState::WaitingApproval),
    )
    .iter()
    .find_map(|env| match &env.op {
        Op::ItemUpsert { item } if matches!(item.kind, ItemKind::Approval { .. }) => {
            Some(item.id.clone())
        }
        _ => None,
    })
    .expect("approval item")
}

fn as_provider(probe: &Arc<Probe>) -> Arc<dyn Provider> {
    Arc::clone(probe) as Arc<dyn Provider>
}

#[test]
fn a_running_turn_ends_on_its_provider_and_the_next_one_runs_on_the_new() {
    let root = tempdir().unwrap();
    let old = Probe::new("old");
    let new = Probe::new("new");
    let engine = engine_with(root.path(), Some(as_provider(&old)));
    let thread_id = codex_thread(&engine, root.path());
    let sub = engine.subscribe(Caller::Desktop);

    engine
        .send(&thread_id, msg("m-1", "ask bash\nsay done"))
        .unwrap();
    let approval = open_approval(&sub, &thread_id);

    engine.set_provider(Agent::Codex, Some(as_provider(&new)));
    recv_until(&sub, |env| env.op == Op::AgentsChanged);
    // Its turn still waits for the owner: the old provider is not shut down.
    assert_eq!(old.shutdowns(), 0);
    assert!(new.notify.lock().unwrap().is_some());

    engine
        .answer_approval(&thread_id, &approval, ApprovalChoice::AllowOnce)
        .unwrap();
    recv_until(&sub, thread_state_is(&thread_id, ThreadState::Idle));
    // Shut down once its last turn has ended.
    wait_for("the old provider's shutdown", || old.shutdowns() == 1);

    engine.send(&thread_id, msg("m-2", "say again")).unwrap();
    recv_until(&sub, thread_state_is(&thread_id, ThreadState::Idle));
    assert_eq!(old.turns(), vec!["m-1".to_owned()]);
    assert_eq!(new.turns(), vec!["m-2".to_owned()]);

    engine.shutdown();
    assert_eq!(
        old.shutdowns(),
        1,
        "the replaced provider is shut down once"
    );
    assert_eq!(new.shutdowns(), 1);
}

#[test]
fn a_provider_without_turns_is_shut_down_at_once_and_none_leaves_the_agent_out() {
    let root = tempdir().unwrap();
    let old = Probe::new("old");
    let engine = engine_with(root.path(), Some(as_provider(&old)));
    let thread_id = codex_thread(&engine, root.path());
    let sub = engine.subscribe(Caller::Desktop);

    engine.set_provider(Agent::Codex, None);
    assert_eq!(old.shutdowns(), 1);
    recv_until(&sub, |env| env.op == Op::AgentsChanged);

    let agents = engine
        .call(&Caller::Desktop, "agents.get", json!({}))
        .unwrap();
    let codex = agents["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["agent"] == "codex")
        .unwrap()
        .clone();
    assert_eq!(codex["available"], false);

    // The next turn fails as for an agent that is not installed.
    assert!(matches!(
        engine.send(&thread_id, msg("m-none", "say hi")),
        Err(EngineError::NoProvider)
    ));
    assert_eq!(
        engine
            .call(
                &Caller::Desktop,
                "thread.send",
                json!({ "id": thread_id, "clientMsgId": "m-none-2", "text": "say hi" }),
            )
            .unwrap_err(),
        ApiError::invalid("No provider is registered for this agent.")
    );
    assert!(old.turns().is_empty());

    engine.shutdown();
    assert_eq!(old.shutdowns(), 1);
}

#[test]
fn the_agents_cached_models_are_dropped_and_a_changed_capability_is_told() {
    let root = tempdir().unwrap();
    let old = Probe::new("old");
    let new = Probe::new("new");
    let engine = engine_with(root.path(), Some(as_provider(&old)));
    let models = |engine: &Engine| {
        engine
            .call(&Caller::Desktop, "models.get", json!({ "agent": "codex" }))
            .unwrap()["models"][0]["id"]
            .clone()
    };
    assert_eq!(models(&engine), json!("old"));
    // Cached for ten minutes...
    assert_eq!(models(&engine), json!("old"));
    // ...but not across a swap.
    engine.set_provider(Agent::Codex, Some(as_provider(&new)));
    assert_eq!(models(&engine), json!("new"));

    // A provider that says its capabilities changed by themselves: everyone subscribed learns it.
    let desktop = engine.subscribe(Caller::Desktop);
    let phone = engine.subscribe(Caller::Device {
        id: "phone-1".to_owned(),
    });
    let notify = new.notify.lock().unwrap().clone().expect("notifier");
    notify();
    recv_until(&desktop, |env| env.op == Op::AgentsChanged);
    recv_until(&phone, |env| env.op == Op::AgentsChanged);
    // The providers the engine started with get a notifier too.
    assert!(old.notify.lock().unwrap().is_some());
    engine.shutdown();
}

#[test]
fn a_thread_removed_while_the_replaced_provider_ends_its_turn_is_forgotten_there_too() {
    let root = tempdir().unwrap();
    // The old provider takes a while to end a stopped turn; the engine ends it first.
    let old = Probe::lingering("old", Duration::from_millis(400));
    let new = Probe::new("new");
    let engine = engine_with(root.path(), Some(as_provider(&old)));
    engine.set_stop_grace(Duration::from_millis(50));
    let thread_id = codex_thread(&engine, root.path());
    let sub = engine.subscribe(Caller::Desktop);

    engine.send(&thread_id, msg("m-wait", "wait")).unwrap();
    recv_until(
        &sub,
        |env| matches!(&env.op, Op::ThreadUpsert { thread } if thread.id == thread_id && thread.native_id.is_some()),
    );
    engine.set_provider(Agent::Codex, Some(as_provider(&new)));
    assert_eq!(old.shutdowns(), 0);

    engine.remove_thread(&thread_id).unwrap();
    assert_eq!(old.forgotten(), vec!["fake-1".to_owned()]);
    assert_eq!(new.forgotten(), vec!["fake-1".to_owned()]);
    wait_for("the old provider's shutdown", || old.shutdowns() == 1);
    engine.shutdown();
    assert_eq!(old.shutdowns(), 1);
}

/// What a listener was told, in order.
#[derive(Default)]
struct Told(Mutex<Vec<Activity>>);

impl Told {
    fn all(&self) -> Vec<Activity> {
        self.0.lock().unwrap().clone()
    }

    fn last(&self) -> Activity {
        *self.0.lock().unwrap().last().expect("told at least once")
    }
}

fn act(running: u32, waiting: u32) -> Activity {
    Activity { running, waiting }
}

/// A listener that also reads the engine back, as a host may: it must never be called under the
/// engine's lock.
fn listen(engine: &Arc<Engine>) -> Arc<Told> {
    let told = Arc::new(Told::default());
    let sink = Arc::clone(&told);
    let weak: Weak<Engine> = Arc::downgrade(engine);
    engine.set_activity_listener(Arc::new(move |activity| {
        if let Some(engine) = weak.upgrade() {
            let _ = engine.activity();
            let _ = engine.cursor();
        }
        sink.0.lock().unwrap().push(activity);
    }));
    told
}

fn wait_told(told: &Told, expected: Activity) {
    wait_for(&format!("{expected:?}"), || told.last() == expected);
}

#[test]
fn activity_counts_turns_from_their_start_to_their_end_however_they_end() {
    let root = tempdir().unwrap();
    let probe = Probe::new("codex");
    let engine = engine_with(root.path(), Some(as_provider(&probe)));
    let told = listen(&engine);
    // Told once, right after it was set.
    assert_eq!(told.all(), vec![act(0, 0)]);

    let folder = root.path().join("workspace");
    std::fs::create_dir_all(&folder).unwrap();
    let project = engine.add_project(&folder).unwrap();
    let thread = |title: &str| {
        engine
            .create_thread(NewThread {
                project_id: project.id.clone(),
                agent: Agent::Codex,
                account_id: None,
                account_name: None,
                native_id: None,
                title: title.to_owned(),
                model: None,
                effort: None,
                access: AccessMode::Ask,
            })
            .unwrap()
            .id
    };
    let (a, b, c) = (thread("a"), thread("b"), thread("c"));

    // A turn that completes, one that is stopped and one that fails.
    engine.send(&a, msg("m-a", "say one\nsay two")).unwrap();
    engine.send(&b, msg("m-b", "wait")).unwrap();
    engine.send(&c, msg("m-c", "say x\nfail provider")).unwrap();
    wait_for("the turns to start", || {
        told.all().iter().any(|a| a.running >= 2)
    });
    engine.stop(&b).unwrap();
    wait_told(&told, act(0, 0));
    let all = told.all();
    assert!(all.iter().all(|a| a.waiting == 0), "{all:?}");
    assert!(
        all.windows(2).all(|w| w[0] != w[1]),
        "only changes: {all:?}"
    );

    // A removed thread's turn.
    let d = thread("d");
    engine.send(&d, msg("m-d", "wait")).unwrap();
    wait_told(&told, act(1, 0));
    engine.remove_thread(&d).unwrap();
    wait_told(&told, act(0, 0));
    engine.shutdown();
}

#[test]
fn a_turn_waits_while_an_approval_or_a_question_is_open_and_works_again_once_answered() {
    let root = tempdir().unwrap();
    let probe = Probe::new("codex");
    let engine = engine_with(root.path(), Some(as_provider(&probe)));
    let thread_id = codex_thread(&engine, root.path());
    let sub = engine.subscribe(Caller::Desktop);
    let told = listen(&engine);

    engine
        .send(&thread_id, msg("m-1", "ask bash\nquestion more?\nsay done"))
        .unwrap();
    let approval = open_approval(&sub, &thread_id);
    wait_told(&told, act(1, 1));
    engine
        .answer_approval(&thread_id, &approval, ApprovalChoice::AllowOnce)
        .unwrap();
    let question = recv_until(&sub, thread_state_is(&thread_id, ThreadState::WaitingInput))
        .iter()
        .find_map(|env| match &env.op {
            Op::ItemUpsert { item } if matches!(item.kind, ItemKind::Question { .. }) => {
                Some(item.id.clone())
            }
            _ => None,
        })
        .expect("question item");
    wait_told(&told, act(1, 1));
    engine
        .answer_question(&thread_id, &question, "yes")
        .unwrap();
    recv_until(&sub, thread_state_is(&thread_id, ThreadState::Idle));
    wait_told(&told, act(0, 0));
    let all = told.all();
    let waits = all.iter().filter(|a| **a == act(1, 1)).count();
    assert_eq!(waits, 2, "{all:?}");
    // Between the approval and the question it worked again.
    let first_wait = all.iter().position(|a| *a == act(1, 1)).unwrap();
    assert_eq!(all[first_wait + 1], act(1, 0), "{all:?}");

    // A waiting turn that is stopped no longer waits.
    engine.send(&thread_id, msg("m-2", "ask bash")).unwrap();
    open_approval(&sub, &thread_id);
    wait_told(&told, act(1, 1));
    engine.stop(&thread_id).unwrap();
    wait_told(&told, act(0, 0));
    engine.shutdown();
}
