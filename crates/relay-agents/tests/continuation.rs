//! Continuing a thread by itself once the usage limit its last turn hit renews
//! (`thread.continueAt`, `thread.continueCancel`), with an injected clock: what runs then (the next
//! waiting message, else the message that hit the limit again, and only that), what takes the
//! continuation away (and the full access confirmed with it), a restart, races with the timer, and
//! a paired device that asked for it, or for a resume waiting for a free slot, and is gone by
//! then.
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
static OFFSETS: [AtomicI64; 16] = [const { AtomicI64::new(0) }; 16];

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
    let engine = open_without_rights(dir, clock, provider, phones);
    engine.set_device_rights(Arc::clone(phones) as Arc<dyn DeviceRights>);
    engine
}

/// As the app opens the engine, before it says which devices are paired.
fn open_without_rights(
    dir: &TempDir,
    clock: fn() -> i64,
    provider: &Arc<Limited>,
    phones: &Arc<Phones>,
) -> Arc<Engine> {
    // An engine dropped just before may still be letting its store go (a turn's worker ending).
    let deadline = Instant::now() + WAIT;
    let store = loop {
        match Store::open_with(&dir.path().join("sessions"), LockBy::Cli, clock) {
            Ok(store) => break store,
            Err(err) if Instant::now() < deadline => {
                let _ = err;
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(err) => panic!("the store did not open: {err}"),
        }
    };
    let mut providers: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
    providers.insert(Agent::Codex, Arc::clone(provider) as Arc<dyn Provider>);
    Engine::with_policy_and_accounts(
        store,
        providers,
        Arc::new(Open(Arc::clone(phones))),
        Arc::new(relay_agents::engine::NoAccounts),
    )
    .unwrap()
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

    // At the renewal the message that hit the limit is sent again, and this time it runs: the
    // continuation goes with the start of that turn, in the same step.
    let seen = w.until("the second turn", completed_once_more);
    assert!(
        seen.iter().any(|env| matches!(&env.op, Op::ThreadUpsert { thread } if thread.id == w.thread && thread.continue_at.is_none() && thread.state == ThreadState::Running)),
        "the continuation is taken away when its run starts: {seen:#?}"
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

// ---- Only what was scheduled runs, once ----

impl World {
    /// Sends `text` to a new thread of the same project, as the desktop.
    fn other_thread(&self, title: &str) -> String {
        let project = self
            .engine
            .with_store(|s| s.thread(&self.thread))
            .unwrap()
            .unwrap()
            .project_id;
        self.engine
            .create_thread(NewThread {
                project_id: project,
                agent: Agent::Codex,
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
    }

    /// Fills every slot with a turn that runs until it is stopped: the threads.
    fn fill_slots(&self) -> Vec<String> {
        (0..relay_agents::engine::MAX_RUNNING)
            .map(|n| {
                let id = self.other_thread(&format!("Busy {n}"));
                self.engine
                    .call(
                        &Caller::Desktop,
                        "thread.send",
                        json!({ "id": id, "clientMsgId": format!("busy-{n}"), "text": "wait" }),
                    )
                    .unwrap();
                until(&self.desk, "a busy turn", |env| {
                    matches!(&env.op, Op::ThreadUpsert { thread } if thread.id == id && thread.state == ThreadState::Running)
                });
                id
            })
            .collect()
    }

    fn notices(&self, wanted: &str) -> Vec<String> {
        let snapshot = self
            .engine
            .call(
                &Caller::Desktop,
                "thread.open",
                json!({ "id": self.thread }),
            )
            .unwrap();
        snapshot["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|item| item["type"] == "notice" && item["code"] == wanted)
            .map(|item| item["text"].as_str().unwrap().to_owned())
            .collect()
    }

    fn message_state(&self, id: &str) -> MessageState {
        self.engine
            .with_store(|s| s.message(id))
            .unwrap()
            .unwrap()
            .state
    }

    /// Waits for the `continue-failed` notice of the thread.
    fn until_continue_failed(&self) -> String {
        let seen = until(&self.desk, "the continue-failed notice", |env| {
            matches!(&env.op, Op::ItemUpsert { item } if item.thread_id == self.thread
                && matches!(&item.kind, ItemKind::Notice { code, .. } if code == CONTINUE_FAILED_CODE))
        });
        seen.iter()
            .rev()
            .find_map(|env| match &env.op {
                Op::ItemUpsert { item } => match &item.kind {
                    ItemKind::Notice { code, text, .. } if code == CONTINUE_FAILED_CODE => {
                        Some(text.clone())
                    }
                    _ => None,
                },
                _ => None,
            })
            .unwrap()
    }

    /// The clock jumps to past `renews` (as after the computer slept); the timer looks again.
    fn pass(&self, offset: &AtomicI64, renews: i64, now: fn() -> i64) {
        offset.fetch_add(renews - now() + 1_000, Ordering::SeqCst);
        self.engine
            .set_device_rights(Arc::clone(&self.phones) as Arc<dyn DeviceRights>);
    }
}

/// A continuation runs the message that was next when it was asked for, and nothing else: when
/// that message was removed, or another one waits before it, nothing runs and the thread says why.
#[test]
fn a_continuation_runs_its_own_message_or_nothing() {
    let w = World::new(clock::<7>);
    let renews = clock::<7>() + 3_600_000;
    w.send(&Caller::Desktop, "m-1", &format!("slow-limit {renews}"));
    assert_eq!(w.send(&Caller::Desktop, "m-2", "say two")["queued"], true);
    assert_eq!(w.send(&Caller::Desktop, "m-3", "say three")["queued"], true);
    w.failed_at_limit(renews);
    w.continue_at(&Caller::Desktop).unwrap();

    // The message it is to run is removed: at the renewal, the next one does not run instead.
    w.engine
        .call(
            &Caller::Desktop,
            "queue.remove",
            json!({ "threadId": w.thread, "messageId": "m-2" }),
        )
        .unwrap();
    w.pass(&OFFSETS[7], renews, clock::<7>);
    let text = w.until_continue_failed();
    assert_eq!(
        text,
        format!(
            "{CONTINUE_FAILED_TEXT} {}",
            relay_agents::engine::CONTINUE_GONE_TEXT
        )
    );
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(w.provider.runs(), vec![format!("slow-limit {renews}")]);
    assert_eq!(w.message_state("m-3"), MessageState::Queued);
    assert_eq!(w.thread().continue_at, None);
    w.engine.shutdown();
}

#[test]
fn a_continuation_whose_message_is_no_longer_next_runs_nothing() {
    let w = World::new(clock::<8>);
    let renews = clock::<8>() + 3_600_000;
    w.send(&Caller::Desktop, "m-1", &format!("slow-limit {renews}"));
    assert_eq!(w.send(&Caller::Desktop, "m-2", "say two")["queued"], true);
    assert_eq!(w.send(&Caller::Desktop, "m-3", "say three")["queued"], true);
    w.failed_at_limit(renews);
    w.continue_at(&Caller::Desktop).unwrap();

    // The queue is reordered behind the engine's back: another message now waits first.
    let db = rusqlite::Connection::open(w.tmp.path().join("sessions").join("sessions.db")).unwrap();
    db.execute("UPDATE messages SET queue_pos = -1 WHERE id = 'm-3'", [])
        .unwrap();
    drop(db);
    w.pass(&OFFSETS[8], renews, clock::<8>);
    let text = w.until_continue_failed();
    assert_eq!(
        text,
        format!(
            "{CONTINUE_FAILED_TEXT} {}",
            relay_agents::engine::CONTINUE_NOT_NEXT_TEXT
        )
    );
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(w.provider.runs(), vec![format!("slow-limit {renews}")]);
    assert_eq!(w.message_state("m-2"), MessageState::Queued);
    assert_eq!(w.message_state("m-3"), MessageState::Queued);
    w.engine.shutdown();
}

/// Cancel and the timer never both win: once a Cancel is answered while the thread has not
/// started its run, the run never happens.
#[test]
fn a_cancel_racing_the_timer_never_runs_after_it_is_accepted() {
    let w = World::new(clock::<9>);
    let mut turn = 0;
    for round in 0..15 {
        let renews = clock::<9>() + 3_600_000;
        w.send(
            &Caller::Desktop,
            &format!("m-{round}"),
            &format!("limit {renews}"),
        );
        turn += 1;
        w.until("the limit", |t| {
            t.turn == turn && t.state == ThreadState::Failed
        });
        w.continue_at(&Caller::Desktop).unwrap();
        let runs_before = w.provider.runs().len();
        // The clock passes the renewal and the timer is woken, while Cancel is asked again and
        // again.
        OFFSETS[9].fetch_add(3_600_000 + 1_000, Ordering::SeqCst);
        w.engine
            .set_device_rights(Arc::clone(&w.phones) as Arc<dyn DeviceRights>);
        let mut accepted_before_run = false;
        let deadline = Instant::now() + Duration::from_millis(200);
        while Instant::now() < deadline {
            let answer = w
                .engine
                .call(
                    &Caller::Desktop,
                    "thread.continueCancel",
                    json!({ "id": w.thread }),
                )
                .unwrap();
            let t: Thread = serde_json::from_value(answer["thread"].clone()).unwrap();
            if t.turn == turn {
                assert_eq!(t.continue_at, None);
                accepted_before_run = true;
            } else {
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(150));
        let ran = w.provider.runs().len() > runs_before;
        assert!(
            !(accepted_before_run && ran),
            "round {round}: a Cancel was accepted before the run, and it ran anyway"
        );
        if ran {
            turn += 1;
            w.until("the run", |t| {
                t.turn == turn && t.state != ThreadState::Running
            });
        }
    }
    w.engine.shutdown();
}

/// A second `thread.continueAt` whose renewal is past, while the timer runs the first one, never
/// makes the message run twice.
#[test]
fn a_past_due_second_continue_at_never_runs_the_message_twice() {
    let w = World::new(clock::<10>);
    let mut turn = 0;
    for round in 0..10 {
        let renews = clock::<10>() + 3_600_000;
        w.send(
            &Caller::Desktop,
            &format!("m-{round}"),
            &format!("limit {renews}"),
        );
        turn += 1;
        w.until("the limit", |t| {
            t.turn == turn && t.state == ThreadState::Failed
        });
        w.continue_at(&Caller::Desktop).unwrap();
        let runs_before = w.provider.runs().len();
        OFFSETS[10].fetch_add(3_600_000 + 1_000, Ordering::SeqCst);
        // The timer is woken while the owner asks again, past the renewal.
        w.engine
            .set_device_rights(Arc::clone(&w.phones) as Arc<dyn DeviceRights>);
        let _ = w.continue_at(&Caller::Desktop);
        turn += 1;
        w.until("the run", |t| {
            t.turn == turn && t.state == ThreadState::Idle
        });
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(
            w.provider.runs().len(),
            runs_before + 1,
            "round {round}: the message ran more than once"
        );
        assert_eq!(w.thread().turn, turn);
    }
    w.engine.shutdown();
}

/// The run of a continuation that waits for a free slot is kept by the store until it starts: a
/// restart then runs the message sent again once, never twice and never not at all.
#[test]
fn a_restart_while_the_continuation_waits_for_a_slot_runs_it_once() {
    let w = World::new(clock::<11>);
    let renews = clock::<11>() + 3_600_000;
    w.send(&Caller::Desktop, "m-1", &format!("limit {renews}"));
    w.failed_at_limit(renews);
    w.continue_at(&Caller::Desktop).unwrap();
    let busy = w.fill_slots();
    assert_eq!(busy.len(), 4);

    // At the renewal every slot is taken: the message is sent again and waits.
    w.pass(&OFFSETS[11], renews, clock::<11>);
    w.until("the wait for a slot", |t| t.state == ThreadState::Queued);
    let queued = w.engine.with_store(|s| s.queued(&w.thread)).unwrap();
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0].text, format!("limit {renews}"));

    // Relay ends abruptly.
    let World {
        tmp,
        engine,
        provider,
        phones,
        desk,
        thread,
    } = w;
    drop(desk);
    drop(engine);
    let engine = open(&tmp, clock::<11>, &provider, &phones);
    let deadline = Instant::now() + WAIT;
    loop {
        let t = engine.with_store(|s| s.thread(&thread)).unwrap().unwrap();
        if t.turn == 2 && t.state == ThreadState::Idle {
            assert_eq!(t.continue_at, None);
            break;
        }
        assert!(Instant::now() < deadline, "it did not continue: {t:#?}");
        std::thread::sleep(Duration::from_millis(20));
    }
    std::thread::sleep(Duration::from_millis(300));
    let again = provider
        .runs()
        .iter()
        .filter(|text| **text == format!("limit {renews}"))
        .count();
    assert_eq!(again, 2, "{:?}", provider.runs());
    assert!(engine.with_store(|s| s.queued(&thread)).unwrap().is_empty());
    assert!(engine.with_store(|s| s.continuations()).unwrap().is_empty());
    engine.shutdown();
}

/// Full access confirmed when a continuation was asked for lasts as long as the continuation:
/// cancelled, it is gone, and a later resume must confirm it again.
#[test]
fn cancelling_a_continuation_takes_its_full_access_confirmation_away() {
    let w = World::new(clock::<12>);
    let renews = clock::<12>() + 3_600_000;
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
    w.engine
        .call(
            &Caller::Desktop,
            "thread.continueAt",
            json!({ "id": w.thread, "full": true, "messageId": "m-full" }),
        )
        .unwrap();
    w.engine
        .call(
            &Caller::Desktop,
            "thread.continueCancel",
            json!({ "id": w.thread }),
        )
        .unwrap();

    // A resume without a new confirmation is refused, and nothing runs.
    let err = w
        .engine
        .call(&Caller::Desktop, "thread.resume", json!({ "id": w.thread }))
        .unwrap_err();
    assert_eq!(err.code, ApiCode::Invalid);
    assert_eq!(
        err.message,
        "The next message asks for full access. Confirm full access again to run it."
    );
    // So is a new message, which would start it.
    let err = w
        .engine
        .call(
            &Caller::Desktop,
            "thread.send",
            json!({ "id": w.thread, "clientMsgId": "m-later", "text": "say later" }),
        )
        .unwrap_err();
    assert_eq!(err.code, ApiCode::Invalid);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(w.provider.runs(), vec![format!("slow-limit {renews}")]);
    assert_eq!(w.message_state("m-full"), MessageState::Queued);

    // Stop takes it away too.
    w.engine
        .call(
            &Caller::Desktop,
            "thread.continueAt",
            json!({ "id": w.thread, "full": true, "messageId": "m-full" }),
        )
        .unwrap();
    w.engine
        .call(&Caller::Desktop, "thread.stop", json!({ "id": w.thread }))
        .unwrap();
    let err = w
        .engine
        .call(&Caller::Desktop, "thread.resume", json!({ "id": w.thread }))
        .unwrap_err();
    assert_eq!(err.code, ApiCode::Invalid);
    w.engine.shutdown();
}

/// A resume a phone asked for that waits for a free slot starts only while that phone may still
/// run the message: once it is removed, the message waits as a held one does.
#[test]
fn a_resume_waiting_for_a_slot_does_not_start_once_its_phone_is_gone() {
    let w = World::new(clock::<13>);
    let phone = Caller::Device {
        id: "phone-1".to_owned(),
    };
    // A message written on this computer waits behind a stopped turn.
    w.send(&Caller::Desktop, "m-1", "wait");
    w.until("the turn", |t| t.state == ThreadState::Running);
    assert_eq!(
        w.send(&Caller::Desktop, "m-2", "say queued")["queued"],
        true
    );
    w.engine
        .call(&Caller::Desktop, "thread.stop", json!({ "id": w.thread }))
        .unwrap();
    w.until("the stop", |t| t.state == ThreadState::Idle && t.turn == 1);
    let busy = w.fill_slots();

    // The phone resumes it: it waits for a slot.
    w.engine
        .call(&phone, "thread.resume", json!({ "id": w.thread }))
        .unwrap();
    w.until("the wait", |t| t.state == ThreadState::Queued);
    // The phone is removed; then a slot frees.
    w.phones.gone.lock().unwrap().insert("phone-1".to_owned());
    w.engine
        .call(&Caller::Desktop, "thread.stop", json!({ "id": busy[0] }))
        .unwrap();
    until(&w.desk, "the held notice", |env| {
        matches!(&env.op, Op::ItemUpsert { item } if item.thread_id == w.thread
            && matches!(&item.kind, ItemKind::Notice { code, .. } if code == "held-resumer"))
    });
    std::thread::sleep(Duration::from_millis(200));
    assert!(!w.provider.runs().contains(&"say queued".to_owned()));
    assert_eq!(w.message_state("m-2"), MessageState::Queued);
    assert_eq!(w.thread().state, ThreadState::Idle);
    assert_eq!(
        w.notices("held-resumer"),
        vec![relay_agents::engine::HELD_RESUMER_TEXT.to_owned()]
    );

    // On this computer it runs.
    w.engine
        .call(&Caller::Desktop, "thread.resume", json!({ "id": w.thread }))
        .unwrap();
    w.until("the message to run", |t| {
        t.turn == 2 && t.state == ThreadState::Idle
    });
    assert!(w.provider.runs().contains(&"say queued".to_owned()));
    w.engine.shutdown();
}

/// A continuation due when Relay starts, whose message a phone sent, waits until the paired
/// devices are known; it is not taken away for that.
#[test]
fn a_due_continuation_of_a_phones_message_waits_for_the_paired_devices() {
    let w = World::new(clock::<14>);
    let renews = clock::<14>() + 3_600_000;
    w.send(&Caller::Desktop, "m-1", &format!("slow-limit {renews}"));
    let phone = Caller::Device {
        id: "phone-1".to_owned(),
    };
    assert_eq!(w.send(&phone, "m-2", "say after")["queued"], true);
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

    OFFSETS[14].fetch_add(2 * 3_600_000, Ordering::SeqCst);
    let engine = open_without_rights(&tmp, clock::<14>, &provider, &phones);
    let read = || engine.with_store(|s| s.thread(&thread)).unwrap().unwrap();
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(read().continue_at, Some(renews));
    engine.set_device_rights(Arc::clone(&phones) as Arc<dyn DeviceRights>);
    let deadline = Instant::now() + WAIT;
    while !completed_once_more(&read()) {
        assert!(Instant::now() < deadline, "it did not continue");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(read().continue_at, None);
    assert_eq!(provider.runs().last().unwrap(), "say after");
    engine.shutdown();
}

/// A continuation whose turn cannot start (its folder is gone) is over, and the thread says why.
#[test]
fn a_continuation_whose_folder_is_gone_is_taken_away() {
    let w = World::new(clock::<15>);
    let renews = clock::<15>() + 800;
    w.send(&Caller::Desktop, "m-1", &format!("limit {renews}"));
    w.failed_at_limit(renews);
    w.continue_at(&Caller::Desktop).unwrap();
    std::fs::remove_dir_all(w.tmp.path().join("work")).unwrap();

    until(&w.desk, "the notice", |env| {
        matches!(&env.op, Op::ItemUpsert { item } if matches!(&item.kind,
            ItemKind::Notice { code, .. } if code == CONTINUE_FAILED_CODE))
    });
    let thread = w.thread();
    assert_eq!(thread.state, ThreadState::Failed);
    assert_eq!(thread.continue_at, None);
    let why = thread.error.unwrap().text;
    assert_eq!(
        w.notices(CONTINUE_FAILED_CODE),
        vec![format!("{CONTINUE_FAILED_TEXT} {why}")]
    );
    assert!(
        w.engine
            .with_store(|s| s.continuations())
            .unwrap()
            .is_empty()
    );
    assert_eq!(w.provider.runs().len(), 1);
    w.engine.shutdown();
}
