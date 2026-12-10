//! Continuing a thread by itself once the usage limit its last turn hit renews
//! (`thread.continueAt`, `thread.continueCancel`), with an injected clock: what runs then (the next
//! waiting message, else the message that hit the limit again), what takes the continuation away,
//! a restart, and a paired device that asked for it and is gone by then.
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use relay_agents::api::ApiCode;
use relay_agents::engine::{
    CONTINUE_FAILED_CODE, CONTINUE_FAILED_TEXT, DeviceRights, Engine, NOT_AT_LIMIT_TEXT,
    NOTHING_TO_CONTINUE_TEXT, NewThread, Policy, Subscription,
};
use relay_agents::model::{
    AccessMode, Agent, Caller, Capabilities, Envelope, Failure, FailureClass, ItemKind,
    MessageState, Model, Op, Thread, ThreadState,
};
use relay_agents::provider::{Provider, ProviderEvent, Sink, Stop, TurnEnd, TurnRequest};
use relay_agents::providers::fake::FakeProvider;
use relay_agents::store::Store;
use relay_core::clock::now_ms;
use relay_core::process_lock::LockBy;
use serde_json::{Value, json};
use tempfile::{TempDir, tempdir};

const WAIT: Duration = Duration::from_secs(10);

/// One clock offset per test, so each moves only its own engine's time.
static OFFSETS: [AtomicI64; 8] = [const { AtomicI64::new(0) }; 8];

fn clock<const N: usize>() -> i64 {
    now_ms() + OFFSETS[N].load(Ordering::SeqCst)
}

/// The fake agent, with two more lines: `limit <ms>` fails at a usage limit that renews at that
/// Unix ms while the clock is before it (and says "renewed" after), and `slow-limit <ms>` does the
/// same after a third of a second. Every text it runs is kept.
struct Limited {
    inner: FakeProvider,
    clock: fn() -> i64,
    runs: Mutex<Vec<String>>,
}

impl Limited {
    fn new(clock: fn() -> i64) -> Arc<Self> {
        Arc::new(Self {
            inner: FakeProvider::for_agent(Agent::Codex, Duration::from_millis(2)),
            clock,
            runs: Mutex::new(Vec::new()),
        })
    }

    fn runs(&self) -> Vec<String> {
        self.runs.lock().unwrap().clone()
    }
}

impl Provider for Limited {
    fn capabilities(&self) -> Capabilities {
        self.inner.capabilities()
    }

    fn models(&self, account_id: Option<&str>) -> Vec<Model> {
        self.inner.models(account_id)
    }

    fn run_turn(&self, request: &TurnRequest, sink: &dyn Sink, stop: &Stop) -> TurnEnd {
        self.runs.lock().unwrap().push(request.text.clone());
        let limited = request
            .text
            .strip_prefix("limit ")
            .map(|rest| (rest, false))
            .or_else(|| {
                request
                    .text
                    .strip_prefix("slow-limit ")
                    .map(|rest| (rest, true))
            });
        let Some((rest, slow)) = limited else {
            return self.inner.run_turn(request, sink, stop);
        };
        if slow && stop.wait(Duration::from_millis(300)) {
            return TurnEnd::Interrupted;
        }
        let renews: i64 = rest.trim().parse().unwrap();
        sink.event(ProviderEvent::NativeId("limited-1".to_owned()));
        if (self.clock)() < renews {
            return TurnEnd::Failed(Failure {
                class: FailureClass::UsageLimit,
                text: "Usage limit reached".to_owned(),
                resets_at: Some(renews),
            });
        }
        let mut renewed = request.clone();
        renewed.text = "say renewed".to_owned();
        self.inner.run_turn(&renewed, sink, stop)
    }
}

/// Phones may use full access; a device is allowed until it is put in `gone`.
#[derive(Default)]
struct Phones {
    gone: Mutex<HashSet<String>>,
    full: AtomicBool,
}

impl DeviceRights for Phones {
    fn allowed(&self, device_id: &str) -> bool {
        !self.gone.lock().unwrap().contains(device_id)
    }
}

struct Open(Arc<Phones>);

impl Policy for Open {
    fn full_on_phone(&self, _device_id: &str) -> bool {
        self.0.full.load(Ordering::SeqCst)
    }
}

struct World {
    tmp: TempDir,
    engine: Arc<Engine>,
    provider: Arc<Limited>,
    phones: Arc<Phones>,
    desk: Subscription,
    thread: String,
}

fn open(
    dir: &TempDir,
    clock: fn() -> i64,
    provider: &Arc<Limited>,
    phones: &Arc<Phones>,
) -> Arc<Engine> {
    let store = Store::open_with(&dir.path().join("sessions"), LockBy::Cli, clock).unwrap();
    let mut providers: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
    providers.insert(Agent::Codex, Arc::clone(provider) as Arc<dyn Provider>);
    let engine = Engine::with_policy_and_accounts(
        store,
        providers,
        Arc::new(Open(Arc::clone(phones))),
        Arc::new(relay_agents::engine::NoAccounts),
    )
    .unwrap();
    engine.set_device_rights(Arc::clone(phones) as Arc<dyn DeviceRights>);
    engine
}

impl World {
    fn new(clock: fn() -> i64) -> Self {
        let tmp = tempdir().unwrap();
        let provider = Limited::new(clock);
        let phones = Arc::new(Phones::default());
        let engine = open(&tmp, clock, &provider, &phones);
        let desk = engine.subscribe(Caller::Desktop);
        let folder = tmp.path().join("work");
        std::fs::create_dir_all(&folder).unwrap();
        let project = engine.add_project(&folder).unwrap().id;
        engine.set_project_phone(&project, true).unwrap();
        let thread = engine
            .create_thread(NewThread {
                project_id: project,
                agent: Agent::Codex,
                account_id: None,
                account_name: None,
                native_id: None,
                title: "Limited".to_owned(),
                model: None,
                effort: None,
                access: AccessMode::Edit,
            })
            .unwrap()
            .id;
        Self {
            tmp,
            engine,
            provider,
            phones,
            desk,
            thread,
        }
    }

    fn send(&self, caller: &Caller, id: &str, text: &str) -> Value {
        self.engine
            .call(
                caller,
                "thread.send",
                json!({ "id": self.thread, "clientMsgId": id, "text": text }),
            )
            .unwrap()
    }

    fn thread(&self) -> Thread {
        self.engine
            .with_store(|s| s.thread(&self.thread))
            .unwrap()
            .unwrap()
    }

    /// Waits for the thread to be sent in a state `done` takes.
    fn until(&self, what: &str, done: impl Fn(&Thread) -> bool) -> Vec<Envelope> {
        until(
            &self.desk,
            what,
            |env| matches!(&env.op, Op::ThreadUpsert { thread } if thread.id == self.thread && done(thread)),
        )
    }

    fn failed_at_limit(&self, renews: i64) {
        self.until("the limit", |t| {
            t.state == ThreadState::Failed
                && t.error.as_ref().and_then(|e| e.resets_at) == Some(renews)
        });
    }

    fn continue_at(&self, caller: &Caller) -> Result<Thread, relay_agents::api::ApiError> {
        self.engine
            .call(caller, "thread.continueAt", json!({ "id": self.thread }))
            .map(|answer| serde_json::from_value(answer["thread"].clone()).unwrap())
    }
}

fn until(sub: &Subscription, what: &str, mut done: impl FnMut(&Envelope) -> bool) -> Vec<Envelope> {
    let deadline = Instant::now() + WAIT;
    let mut seen = Vec::new();
    loop {
        let left = deadline
            .checked_duration_since(Instant::now())
            .unwrap_or_else(|| panic!("no {what}; received {seen:#?}"));
        let env = sub
            .recv_timeout(left)
            .unwrap_or_else(|err| panic!("no {what} ({err:?}); received {seen:#?}"));
        let found = done(&env);
        seen.push(env);
        if found {
            return seen;
        }
    }
}

fn completed_once_more(t: &Thread) -> bool {
    t.state == ThreadState::Idle && t.turn == 2 && t.error.is_none()
}

#[test]
fn a_thread_stopped_at_a_limit_continues_by_itself_when_it_renews() {
    let w = World::new(clock::<0>);
    let renews = clock::<0>() + 600;
    w.send(&Caller::Desktop, "m-1", &format!("limit {renews}"));
    w.failed_at_limit(renews);

    let thread = w.continue_at(&Caller::Desktop).unwrap();
    assert_eq!(thread.continue_at, Some(renews));
    // Every page learns when it continues.
    w.until("the continuation", |t| t.continue_at == Some(renews));

    // At the renewal the message that hit the limit is sent again, and this time it runs.
    let seen = w.until("the second turn", completed_once_more);
    assert!(
        seen.iter().any(|env| matches!(&env.op, Op::ThreadUpsert { thread } if thread.id == w.thread && thread.continue_at.is_none() && thread.state == ThreadState::Failed)),
        "the continuation is taken away before it runs: {seen:#?}"
    );
    assert!(clock::<0>() >= renews);
    let runs = w.provider.runs();
    assert_eq!(
        runs,
        vec![format!("limit {renews}"), format!("limit {renews}")]
    );
    let thread = w.thread();
    assert_eq!(thread.continue_at, None);
    // The first message stays failed; a new one, with the same words, completed.
    assert_eq!(
        w.engine
            .with_store(|s| s.message("m-1"))
            .unwrap()
            .unwrap()
            .state,
        MessageState::Failed
    );
    let last = w
        .engine
        .with_store(|s| s.last_started(&w.thread))
        .unwrap()
        .unwrap();
    assert_ne!(last.id, "m-1");
    assert_eq!(last.text, format!("limit {renews}"));
    assert_eq!(last.state, MessageState::Completed);
    assert!(
        w.engine
            .with_store(|s| s.continuations())
            .unwrap()
            .is_empty()
    );
    w.engine.shutdown();
}

#[test]
fn the_next_waiting_message_runs_first_and_is_not_sent_twice() {
    let w = World::new(clock::<1>);
    let renews = clock::<1>() + 700;
    w.send(&Caller::Desktop, "m-1", &format!("slow-limit {renews}"));
    // While it runs, another message waits behind it.
    assert_eq!(w.send(&Caller::Desktop, "m-2", "say after")["queued"], true);
    w.failed_at_limit(renews);
    assert_eq!(
        w.continue_at(&Caller::Desktop).unwrap().continue_at,
        Some(renews)
    );

    w.until("the waiting message to run", completed_once_more);
    assert_eq!(
        w.provider.runs(),
        vec![format!("slow-limit {renews}"), "say after".to_owned()]
    );
    assert_eq!(
        w.engine
            .with_store(|s| s.message("m-2"))
            .unwrap()
            .unwrap()
            .state,
        MessageState::Completed
    );
    w.engine.shutdown();
}

#[test]
fn a_later_message_stop_removal_or_cancel_take_the_continuation_away() {
    let w = World::new(clock::<2>);
    let renews = clock::<2>() + 3_600_000;
    w.send(&Caller::Desktop, "m-1", &format!("limit {renews}"));
    w.failed_at_limit(renews);

    // Cancelled by the owner.
    assert_eq!(
        w.continue_at(&Caller::Desktop).unwrap().continue_at,
        Some(renews)
    );
    let answer = w
        .engine
        .call(
            &Caller::Desktop,
            "thread.continueCancel",
            json!({ "id": w.thread }),
        )
        .unwrap();
    assert!(answer["thread"].get("continueAt").is_none(), "{answer}");
    assert_eq!(w.thread().continue_at, None);
    w.until("the cancel", |t| t.continue_at.is_none());

    // Stop takes it away.
    w.continue_at(&Caller::Desktop).unwrap();
    w.engine
        .call(&Caller::Desktop, "thread.stop", json!({ "id": w.thread }))
        .unwrap();
    assert_eq!(w.thread().continue_at, None);
    assert!(
        w.engine
            .with_store(|s| s.continuations())
            .unwrap()
            .is_empty()
    );

    // A later message does too, and runs at once (it hits the limit again).
    w.continue_at(&Caller::Desktop).unwrap();
    w.send(&Caller::Desktop, "m-2", &format!("limit {renews}"));
    w.until("the later message", |t| {
        t.turn == 2 && t.state == ThreadState::Failed
    });
    assert_eq!(w.thread().continue_at, None);

    // A thread whose turn did not stop at a limit naming its renewal cannot be continued so.
    w.send(&Caller::Desktop, "m-3", "say fine");
    w.until("a completed turn", |t| {
        t.turn == 3 && t.state == ThreadState::Idle
    });
    let err = w.continue_at(&Caller::Desktop).unwrap_err();
    assert_eq!(err.code, ApiCode::Invalid);
    assert_eq!(err.message, NOT_AT_LIMIT_TEXT);

    // Removal takes it with the thread.
    w.send(&Caller::Desktop, "m-4", &format!("limit {renews}"));
    w.until("the limit again", |t| {
        t.turn == 4 && t.state == ThreadState::Failed
    });
    w.continue_at(&Caller::Desktop).unwrap();
    w.engine.remove_thread(&w.thread).unwrap();
    assert!(
        w.engine
            .with_store(|s| s.continuations())
            .unwrap()
            .is_empty()
    );
    w.engine.shutdown();
}

#[test]
fn a_continuation_survives_a_restart_and_one_whose_time_passed_runs_at_once() {
    let w = World::new(clock::<3>);
    let renews = clock::<3>() + 3_600_000;
    w.send(&Caller::Desktop, "m-1", &format!("limit {renews}"));
    w.failed_at_limit(renews);
    w.continue_at(&Caller::Desktop).unwrap();
    w.engine.shutdown();
    drop(w.desk);
    let World {
        tmp,
        provider,
        phones,
        thread,
        ..
    } = w;

    // Relay is closed past the renewal.
    OFFSETS[3].fetch_add(2 * 3_600_000, Ordering::SeqCst);
    let engine = open(&tmp, clock::<3>, &provider, &phones);
    let deadline = Instant::now() + WAIT;
    loop {
        let t = engine.with_store(|s| s.thread(&thread)).unwrap().unwrap();
        if completed_once_more(&t) {
            assert_eq!(t.continue_at, None);
            break;
        }
        assert!(Instant::now() < deadline, "it did not continue: {t:#?}");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(provider.runs().len(), 2);
    engine.shutdown();
}

#[test]
fn a_renewal_already_past_continues_at_once_and_nothing_to_continue_is_refused() {
    let w = World::new(clock::<4>);
    let renews = clock::<4>() + 3_600_000;
    w.send(&Caller::Desktop, "m-1", &format!("limit {renews}"));
    w.failed_at_limit(renews);
    OFFSETS[4].fetch_add(2 * 3_600_000, Ordering::SeqCst);
    let thread = w.continue_at(&Caller::Desktop).unwrap();
    assert_eq!(thread.continue_at, None);
    w.until("the second turn", completed_once_more);

    // With nothing waiting and no failed message to send again, there is nothing to continue.
    let renews = clock::<4>() + 3_600_000;
    w.send(&Caller::Desktop, "m-2", &format!("limit {renews}"));
    w.until("the limit", |t| {
        t.turn == 3 && t.state == ThreadState::Failed
    });
    w.engine
        .with_store(|s| s.mark_ended("m-2", MessageState::Completed))
        .unwrap();
    let err = w.continue_at(&Caller::Desktop).unwrap_err();
    assert_eq!(err.message, NOTHING_TO_CONTINUE_TEXT);
    w.engine.shutdown();
}

#[test]
fn a_phone_that_asked_continues_as_itself_and_once_it_is_gone_the_thread_says_why() {
    let w = World::new(clock::<5>);
    let phone = Caller::Device {
        id: "phone-1".to_owned(),
    };
    let renews = clock::<5>() + 3_600_000;
    w.send(&phone, "m-1", &format!("limit {renews}"));
    w.failed_at_limit(renews);
    assert_eq!(w.continue_at(&phone).unwrap().continue_at, Some(renews));
    // The phone may also take it away, and ask again.
    w.engine
        .call(&phone, "thread.continueCancel", json!({ "id": w.thread }))
        .unwrap();
    assert_eq!(w.thread().continue_at, None);
    w.continue_at(&phone).unwrap();

    // The phone is removed before the renewal.
    w.phones.gone.lock().unwrap().insert("phone-1".to_owned());
    OFFSETS[5].fetch_add(2 * 3_600_000, Ordering::SeqCst);
    // The clock jumped (as after the computer slept): the timer looks again within its check.
    w.engine
        .set_device_rights(Arc::clone(&w.phones) as Arc<dyn DeviceRights>);
    let seen = until(&w.desk, "the notice", |env| {
        matches!(&env.op, Op::ItemUpsert { item } if item.thread_id == w.thread
            && matches!(&item.kind, ItemKind::Notice { code, .. } if code == CONTINUE_FAILED_CODE))
    });
    let text = seen
        .iter()
        .find_map(|env| match &env.op {
            Op::ItemUpsert { item } => match &item.kind {
                ItemKind::Notice { code, text, .. } if code == CONTINUE_FAILED_CODE => {
                    Some(text.clone())
                }
                _ => None,
            },
            _ => None,
        })
        .unwrap();
    assert_eq!(
        text,
        format!(
            "{CONTINUE_FAILED_TEXT} {}",
            relay_agents::engine::DEVICE_GONE_TEXT
        )
    );
    assert_eq!(w.provider.runs().len(), 1);
    let thread = w.thread();
    assert_eq!(thread.continue_at, None);
    assert_eq!(thread.state, ThreadState::Failed);
    w.engine.shutdown();
}

#[test]
fn a_phone_may_not_continue_what_asks_for_full_access_it_may_not_use() {
    let w = World::new(clock::<6>);
    let phone = Caller::Device {
        id: "phone-1".to_owned(),
    };
    let renews = clock::<6>() + 3_600_000;
    w.send(&Caller::Desktop, "m-1", &format!("slow-limit {renews}"));
    w.engine
        .call(
            &Caller::Desktop,
            "thread.send",
            json!({ "id": w.thread, "clientMsgId": "m-full", "text": "say full",
                    "options": { "access": "full" } }),
        )
        .unwrap();
    w.failed_at_limit(renews);
    // The waiting message asks for full access: a phone that may not use it may not continue it.
    let err = w.continue_at(&phone).unwrap_err();
    assert_eq!(err.code, ApiCode::Forbidden);
    // The desktop must confirm it again, as for `thread.resume`.
    let err = w.continue_at(&Caller::Desktop).unwrap_err();
    assert_eq!(err.code, ApiCode::Invalid);
    let thread = w
        .engine
        .call(
            &Caller::Desktop,
            "thread.continueAt",
            json!({ "id": w.thread, "full": true, "messageId": "m-full" }),
        )
        .unwrap();
    assert_eq!(thread["thread"]["continueAt"], renews);
    w.engine.shutdown();
}
