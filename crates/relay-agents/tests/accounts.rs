#[path = "support/rights.rs"]
mod rights;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use relay_agents::api::ApiCode;
use relay_agents::engine::{
    AccountInfo, Accounts, DefaultPolicy, Engine, OpenAccount, Policy, Subscription,
};
use relay_agents::model::{
    AccessMode, AccessOffer, Agent, Caller, Capabilities, Enforcer, Envelope, Failure,
    FailureClass, MessageState, Model, Op, Thread, ThreadState,
};
use relay_agents::provider::{Provider, Sink, Stop, TurnEnd, TurnRequest};
use relay_agents::providers::fake::FakeProvider;
use relay_agents::store::Store;
use relay_core::process_lock::LockBy;
use serde_json::json;
use tempfile::tempdir;

const WAIT: Duration = Duration::from_secs(5);

fn desktop() -> Caller {
    Caller::Desktop
}

fn device(id: &str) -> Caller {
    Caller::Device { id: id.to_owned() }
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

struct DropFlag(Arc<AtomicBool>);

impl Drop for DropFlag {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

struct TestAccounts {
    claude_accounts: Mutex<Vec<AccountInfo>>,
    profiles_root: PathBuf,
    open_error: Mutex<Option<String>>,
    guards: Mutex<Vec<Arc<AtomicBool>>>,
}

impl TestAccounts {
    fn new(profiles_root: PathBuf, accounts: Vec<(&str, &str)>) -> Self {
        Self {
            claude_accounts: Mutex::new(
                accounts
                    .into_iter()
                    .map(|(id, name)| AccountInfo {
                        id: id.to_owned(),
                        name: name.to_owned(),
                        signed_in: None,
                    })
                    .collect(),
            ),
            profiles_root,
            open_error: Mutex::new(None),
            guards: Mutex::new(Vec::new()),
        }
    }

    fn set_open_error(&self, error: Option<&str>) {
        *self.open_error.lock().unwrap() = error.map(str::to_owned);
    }

    fn remove_account(&self, id: &str) {
        self.claude_accounts
            .lock()
            .unwrap()
            .retain(|account| account.id != id);
    }

    fn guards(&self) -> Vec<Arc<AtomicBool>> {
        self.guards.lock().unwrap().clone()
    }
}

impl Accounts for TestAccounts {
    fn list(&self, agent: Agent) -> Vec<AccountInfo> {
        if agent == Agent::Claude {
            self.claude_accounts.lock().unwrap().clone()
        } else {
            Vec::new()
        }
    }

    fn open(&self, agent: Agent, account_id: &str) -> Result<OpenAccount, String> {
        if agent != Agent::Claude {
            return Err("This agent does not use Relay accounts.".to_owned());
        }
        if let Some(err) = self.open_error.lock().unwrap().clone() {
            return Err(err);
        }
        let account = self
            .claude_accounts
            .lock()
            .unwrap()
            .iter()
            .find(|a| a.id == account_id)
            .cloned()
            .ok_or_else(|| "Account not found.".to_owned())?;
        let dropped = Arc::new(AtomicBool::new(false));
        self.guards.lock().unwrap().push(Arc::clone(&dropped));
        Ok(OpenAccount {
            name: account.name,
            profile: self.profiles_root.join(&account.id),
            guard: Box::new(DropFlag(dropped)),
        })
    }
}

struct AllowOneAccountPolicy {
    allowed: String,
}

impl Policy for AllowOneAccountPolicy {
    fn account_on_phone(&self, account_id: &str) -> bool {
        account_id == self.allowed
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ObservedTurn {
    account_name: Option<String>,
    account_profile: Option<PathBuf>,
    guard_dropped_during_turn: Option<bool>,
}

struct AccountCheckingProvider {
    agent: Agent,
    uses_accounts: bool,
    accounts: Arc<TestAccounts>,
    calls: Arc<AtomicUsize>,
    observed: Arc<Mutex<Vec<ObservedTurn>>>,
    entered: Arc<(Mutex<usize>, Condvar)>,
}

impl AccountCheckingProvider {
    fn new(agent: Agent, uses_accounts: bool, accounts: Arc<TestAccounts>) -> Self {
        Self {
            agent,
            uses_accounts,
            accounts,
            calls: Arc::new(AtomicUsize::new(0)),
            observed: Arc::new(Mutex::new(Vec::new())),
            entered: Arc::new((Mutex::new(0), Condvar::new())),
        }
    }

    fn wait_entered(&self, expected: usize) {
        let (lock, cv) = &*self.entered;
        let mut count = lock.lock().unwrap();
        let deadline = Instant::now() + WAIT;
        while *count < expected {
            let remaining = deadline
                .checked_duration_since(Instant::now())
                .expect("timed out waiting for provider to enter run_turn");
            let (guard, res) = cv.wait_timeout(count, remaining).unwrap();
            count = guard;
            if res.timed_out() && *count < expected {
                panic!("timed out waiting for provider to enter run_turn");
            }
        }
    }
}

impl Provider for AccountCheckingProvider {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            agent: self.agent,
            access: vec![
                AccessOffer {
                    mode: AccessMode::Read,
                    by: Enforcer::PlanMode,
                },
                AccessOffer {
                    mode: AccessMode::Edit,
                    by: Enforcer::Prompts,
                },
            ],
            images: false,
            image_max_bytes: 0,
            questions: false,
            interrupt: true,
            steer: false,
            resume: true,
            import: false,
            accounts: self.uses_accounts,
        }
    }

    fn models(&self, _account_id: Option<&str>) -> Vec<Model> {
        Vec::new()
    }

    fn run_turn(&self, request: &TurnRequest, _sink: &dyn Sink, stop: &Stop) -> TurnEnd {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let latest_guard = self.accounts.guards().last().cloned();
        self.observed.lock().unwrap().push(ObservedTurn {
            account_name: request.account.as_ref().map(|a| a.name.clone()),
            account_profile: request.account.as_ref().map(|a| a.profile.clone()),
            guard_dropped_during_turn: latest_guard.map(|g| g.load(Ordering::SeqCst)),
        });
        {
            let (lock, cv) = &*self.entered;
            *lock.lock().unwrap() += 1;
            cv.notify_all();
        }
        match request.text.trim() {
            "ok" => TurnEnd::Completed,
            "fail" => TurnEnd::Failed(Failure {
                class: FailureClass::Provider,
                text: "Simulated failure.".to_owned(),
                resets_at: None,
            }),
            "wait" => {
                while !stop.wait(Duration::from_secs(60)) {}
                TurnEnd::Interrupted
            }
            "panic" => panic!("simulated provider panic"),
            _ => TurnEnd::Completed,
        }
    }
}

fn add_project(engine: &Engine, dir: &std::path::Path) -> String {
    std::fs::create_dir_all(dir).unwrap();
    engine
        .call(
            &desktop(),
            "project.add",
            json!({ "path": dir.to_string_lossy() }),
        )
        .unwrap()["project"]["id"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[test]
fn accounts_get_lists_all_for_desktop_and_filters_by_policy_for_device() {
    let tmp = tempdir().unwrap();
    let store = Store::open(tmp.path(), LockBy::Cli).unwrap();
    let accounts = Arc::new(TestAccounts::new(
        tmp.path().join("profiles"),
        vec![("acct-1", "Personal"), ("acct-2", "Work")],
    ));
    let policy = Arc::new(AllowOneAccountPolicy {
        allowed: "acct-2".to_owned(),
    });
    let mut providers: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
    providers.insert(
        Agent::Claude,
        Arc::new(AccountCheckingProvider::new(
            Agent::Claude,
            true,
            Arc::clone(&accounts),
        )),
    );
    let engine = rights::allowing(
        Engine::with_policy_and_accounts(store, providers, policy, accounts).unwrap(),
    );

    // Desktop gets all accounts for Claude, empty for Codex.
    let desktop_claude = engine
        .call(&desktop(), "accounts.get", json!({ "agent": "claude" }))
        .unwrap();
    let desktop_list: Vec<AccountInfo> =
        serde_json::from_value(desktop_claude["accounts"].clone()).unwrap();
    assert_eq!(
        desktop_list,
        vec![
            AccountInfo {
                id: "acct-1".to_owned(),
                name: "Personal".to_owned(),
                signed_in: None,
            },
            AccountInfo {
                id: "acct-2".to_owned(),
                name: "Work".to_owned(),
                signed_in: None,
            },
        ]
    );

    let desktop_codex = engine
        .call(&desktop(), "accounts.get", json!({ "agent": "codex" }))
        .unwrap();
    assert_eq!(desktop_codex["accounts"], json!([]));

    // Device gets only the account allowed by Policy::account_on_phone.
    let phone = device("iphone-1");
    let phone_claude = engine
        .call(&phone, "accounts.get", json!({ "agent": "claude" }))
        .unwrap();
    let phone_list: Vec<AccountInfo> =
        serde_json::from_value(phone_claude["accounts"].clone()).unwrap();
    assert_eq!(
        phone_list,
        vec![AccountInfo {
            id: "acct-2".to_owned(),
            name: "Work".to_owned(),
            signed_in: None,
        }]
    );

    // Parameter validation rejects unknown fields and missing agent.
    assert_eq!(
        engine
            .call(
                &desktop(),
                "accounts.get",
                json!({ "agent": "claude", "extra": 1 })
            )
            .unwrap_err()
            .code,
        ApiCode::Invalid
    );
    assert_eq!(
        engine
            .call(&desktop(), "accounts.get", json!({}))
            .unwrap_err()
            .code,
        ApiCode::Invalid
    );

    engine.shutdown();

    // After shutdown, accounts.get returns Busy.
    assert_eq!(
        engine
            .call(&desktop(), "accounts.get", json!({ "agent": "claude" }))
            .unwrap_err()
            .code,
        ApiCode::Busy
    );
}

#[test]
fn engine_new_has_no_accounts() {
    let tmp = tempdir().unwrap();
    let store = Store::open(tmp.path(), LockBy::Cli).unwrap();
    let mut providers: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
    providers.insert(
        Agent::Claude,
        Arc::new(FakeProvider::for_agent(Agent::Claude, Duration::ZERO)),
    );
    let engine = rights::allowing(Engine::new(store, providers).unwrap());

    for agent in ["claude", "codex", "antigravity"] {
        let answer = engine
            .call(&desktop(), "accounts.get", json!({ "agent": agent }))
            .unwrap();
        assert_eq!(answer["accounts"], json!([]));
    }

    engine.shutdown();
}

#[test]
fn thread_create_validates_account_rules_for_agents_with_and_without_accounts() {
    let tmp = tempdir().unwrap();
    let store = Store::open(tmp.path(), LockBy::Cli).unwrap();
    let accounts = Arc::new(TestAccounts::new(
        tmp.path().join("profiles"),
        vec![("acct-1", "Personal"), ("acct-2", "Work")],
    ));
    let mut providers: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
    providers.insert(
        Agent::Claude,
        Arc::new(AccountCheckingProvider::new(
            Agent::Claude,
            true,
            Arc::clone(&accounts),
        )),
    );
    providers.insert(
        Agent::Codex,
        Arc::new(AccountCheckingProvider::new(
            Agent::Codex,
            false,
            Arc::clone(&accounts),
        )),
    );
    let engine = rights::allowing(
        Engine::with_policy_and_accounts(store, providers, Arc::new(DefaultPolicy), accounts)
            .unwrap(),
    );
    let project_id = add_project(&engine, &tmp.path().join("repo"));

    // Agent with accounts: missing accountId -> Invalid.
    assert_eq!(
        engine
            .call(
                &desktop(),
                "thread.create",
                json!({
                    "projectId": project_id,
                    "agent": "claude",
                    "access": "edit",
                })
            )
            .unwrap_err()
            .code,
        ApiCode::Invalid
    );

    // Agent with accounts: unknown accountId -> Invalid.
    assert_eq!(
        engine
            .call(
                &desktop(),
                "thread.create",
                json!({
                    "projectId": project_id,
                    "agent": "claude",
                    "accountId": "acct-nope",
                    "access": "edit",
                })
            )
            .unwrap_err()
            .code,
        ApiCode::Invalid
    );

    // Agent with accounts: valid accountId succeeds and takes accountName from list, not caller.
    let claude_res = engine
        .call(
            &desktop(),
            "thread.create",
            json!({
                "projectId": project_id,
                "agent": "claude",
                "accountId": "acct-1",
                "accountName": "Spoofed Name",
                "access": "edit",
            }),
        )
        .unwrap();
    let claude_thread: Thread = serde_json::from_value(claude_res["thread"].clone()).unwrap();
    assert_eq!(claude_thread.account_id.as_deref(), Some("acct-1"));
    assert_eq!(claude_thread.account_name.as_deref(), Some("Personal"));

    let claude_res_2 = engine
        .call(
            &desktop(),
            "thread.create",
            json!({
                "projectId": project_id,
                "agent": "claude",
                "accountId": "acct-2",
                "access": "read",
            }),
        )
        .unwrap();
    let claude_thread_2: Thread = serde_json::from_value(claude_res_2["thread"].clone()).unwrap();
    assert_eq!(claude_thread_2.account_id.as_deref(), Some("acct-2"));
    assert_eq!(claude_thread_2.account_name.as_deref(), Some("Work"));

    // Agent without accounts: supplying accountId -> Invalid.
    assert_eq!(
        engine
            .call(
                &desktop(),
                "thread.create",
                json!({
                    "projectId": project_id,
                    "agent": "codex",
                    "accountId": "acct-1",
                    "access": "edit",
                })
            )
            .unwrap_err()
            .code,
        ApiCode::Invalid
    );

    // Agent without accounts: omitting accountId succeeds (and clears any caller accountName).
    let codex_res = engine
        .call(
            &desktop(),
            "thread.create",
            json!({
                "projectId": project_id,
                "agent": "codex",
                "accountName": "Ignored",
                "access": "edit",
            }),
        )
        .unwrap();
    let codex_thread: Thread = serde_json::from_value(codex_res["thread"].clone()).unwrap();
    assert_eq!(codex_thread.account_id, None);
    assert_eq!(codex_thread.account_name, None);

    engine.shutdown();
}

#[test]
fn turn_gets_opened_account_and_drops_guard_on_complete_fail_stop_and_panic() {
    let tmp = tempdir().unwrap();
    let profiles_root = tmp.path().join("profiles");
    let store = Store::open(tmp.path(), LockBy::Cli).unwrap();
    let accounts = Arc::new(TestAccounts::new(
        profiles_root.clone(),
        vec![("acct-1", "Personal")],
    ));
    let claude_provider = Arc::new(AccountCheckingProvider::new(
        Agent::Claude,
        true,
        Arc::clone(&accounts),
    ));
    let codex_provider = Arc::new(AccountCheckingProvider::new(
        Agent::Codex,
        false,
        Arc::clone(&accounts),
    ));
    let mut providers: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
    providers.insert(
        Agent::Claude,
        Arc::clone(&claude_provider) as Arc<dyn Provider>,
    );
    providers.insert(
        Agent::Codex,
        Arc::clone(&codex_provider) as Arc<dyn Provider>,
    );
    let engine = rights::allowing(
        Engine::with_policy_and_accounts(
            store,
            providers,
            Arc::new(DefaultPolicy),
            Arc::clone(&accounts) as Arc<dyn Accounts>,
        )
        .unwrap(),
    );
    let project_id = add_project(&engine, &tmp.path().join("repo"));
    let sub = engine.subscribe(desktop());

    let claude_tid = engine
        .call(
            &desktop(),
            "thread.create",
            json!({
                "projectId": project_id,
                "agent": "claude",
                "accountId": "acct-1",
                "access": "edit",
            }),
        )
        .unwrap()["thread"]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // 1. Completed turn: provider sees account and live guard; guard drops when turn ends.
    engine
        .call(
            &desktop(),
            "thread.send",
            json!({ "id": claude_tid, "clientMsgId": "m-ok", "text": "ok" }),
        )
        .unwrap();
    recv_until(
        &sub,
        WAIT,
        |e| matches!(&e.op, Op::ThreadUpsert { thread: t } if t.id == claude_tid && t.state == ThreadState::Idle && t.turn == 1),
    );
    assert_eq!(accounts.guards().len(), 1);
    assert!(accounts.guards()[0].load(Ordering::SeqCst));

    // 2. Failed turn: guard drops when turn fails.
    engine
        .call(
            &desktop(),
            "thread.send",
            json!({ "id": claude_tid, "clientMsgId": "m-fail", "text": "fail" }),
        )
        .unwrap();
    recv_until(
        &sub,
        WAIT,
        |e| matches!(&e.op, Op::ThreadUpsert { thread: t } if t.id == claude_tid && t.state == ThreadState::Failed && t.turn == 2),
    );
    assert_eq!(accounts.guards().len(), 2);
    assert!(accounts.guards()[1].load(Ordering::SeqCst));

    // 3. Stopped turn: guard stays held while running and drops when stopped.
    engine
        .call(
            &desktop(),
            "thread.send",
            json!({ "id": claude_tid, "clientMsgId": "m-wait", "text": "wait" }),
        )
        .unwrap();
    claude_provider.wait_entered(3);
    assert_eq!(accounts.guards().len(), 3);
    assert!(
        !accounts.guards()[2].load(Ordering::SeqCst),
        "guard must remain held while turn is running"
    );
    engine
        .call(&desktop(), "thread.stop", json!({ "id": claude_tid }))
        .unwrap();
    recv_until(
        &sub,
        WAIT,
        |e| matches!(&e.op, Op::ThreadUpsert { thread: t } if t.id == claude_tid && t.state == ThreadState::Idle && t.turn == 3),
    );
    assert!(accounts.guards()[2].load(Ordering::SeqCst));

    // 4. Panicking provider: guard still drops when turn fails.
    engine
        .call(
            &desktop(),
            "thread.send",
            json!({ "id": claude_tid, "clientMsgId": "m-panic", "text": "panic" }),
        )
        .unwrap();
    recv_until(
        &sub,
        WAIT,
        |e| matches!(&e.op, Op::ThreadUpsert { thread: t } if t.id == claude_tid && t.state == ThreadState::Failed && t.turn == 4),
    );
    assert_eq!(accounts.guards().len(), 4);
    assert!(accounts.guards()[3].load(Ordering::SeqCst));

    let expected_profile = profiles_root.join("acct-1");
    let observed = claude_provider.observed.lock().unwrap().clone();
    assert_eq!(observed.len(), 4);
    for turn in observed {
        assert_eq!(turn.account_name.as_deref(), Some("Personal"));
        assert_eq!(
            turn.account_profile.as_deref(),
            Some(expected_profile.as_path())
        );
        assert_eq!(turn.guard_dropped_during_turn, Some(false));
    }

    // 5. Thread without account gets request.account == None.
    let codex_tid = engine
        .call(
            &desktop(),
            "thread.create",
            json!({
                "projectId": project_id,
                "agent": "codex",
                "access": "edit",
            }),
        )
        .unwrap()["thread"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    engine
        .call(
            &desktop(),
            "thread.send",
            json!({ "id": codex_tid, "clientMsgId": "m-codex", "text": "ok" }),
        )
        .unwrap();
    recv_until(
        &sub,
        WAIT,
        |e| matches!(&e.op, Op::ThreadUpsert { thread: t } if t.id == codex_tid && t.state == ThreadState::Idle && t.turn == 1),
    );
    let codex_obs = codex_provider.observed.lock().unwrap().clone();
    assert_eq!(codex_obs.len(), 1);
    assert_eq!(codex_obs[0].account_name, None);
    assert_eq!(codex_obs[0].account_profile, None);

    engine.shutdown();
}

#[test]
fn account_open_failure_ends_turn_failed_without_calling_provider_and_detects_removed_account() {
    let tmp = tempdir().unwrap();
    let store = Store::open(tmp.path(), LockBy::Cli).unwrap();
    let accounts = Arc::new(TestAccounts::new(
        tmp.path().join("profiles"),
        vec![("acct-1", "Personal")],
    ));
    let claude_provider = Arc::new(AccountCheckingProvider::new(
        Agent::Claude,
        true,
        Arc::clone(&accounts),
    ));
    let mut providers: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
    providers.insert(
        Agent::Claude,
        Arc::clone(&claude_provider) as Arc<dyn Provider>,
    );
    let engine = rights::allowing(
        Engine::with_policy_and_accounts(
            store,
            providers,
            Arc::new(DefaultPolicy),
            Arc::clone(&accounts) as Arc<dyn Accounts>,
        )
        .unwrap(),
    );
    let project_id = add_project(&engine, &tmp.path().join("repo"));
    let sub = engine.subscribe(desktop());

    let tid = engine
        .call(
            &desktop(),
            "thread.create",
            json!({
                "projectId": project_id,
                "agent": "claude",
                "accountId": "acct-1",
                "access": "edit",
            }),
        )
        .unwrap()["thread"]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // 1. Account still exists in list, but opening fails (e.g. busy profile) -> class `provider`.
    accounts.set_open_error(Some("This account's Claude Code profile is busy."));
    let sent_busy = engine
        .call(
            &desktop(),
            "thread.send",
            json!({ "id": tid, "clientMsgId": "m-busy", "text": "ok" }),
        )
        .unwrap();
    assert_eq!(sent_busy["queued"], false);
    assert_eq!(sent_busy["message"]["state"], "failed");

    let busy_envs = recv_until(
        &sub,
        WAIT,
        |e| matches!(&e.op, Op::ThreadUpsert { thread: t } if t.id == tid && t.state == ThreadState::Failed && t.turn == 1),
    );
    let busy_thread = busy_envs
        .iter()
        .rev()
        .find_map(|e| match &e.op {
            Op::ThreadUpsert { thread: t } if t.id == tid => Some(t.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(
        busy_thread.error,
        Some(Failure {
            class: FailureClass::Provider,
            text: "This account's Claude Code profile is busy.".to_owned(),
            resets_at: None,
        })
    );
    assert_eq!(
        engine
            .with_store(|s| s.message("m-busy"))
            .unwrap()
            .unwrap()
            .state,
        MessageState::Failed
    );
    assert_eq!(claude_provider.calls.load(Ordering::SeqCst), 0);

    // 2. Account removed from list after thread was created -> class `signed-out`.
    accounts.set_open_error(None);
    accounts.remove_account("acct-1");
    let sent_gone = engine
        .call(
            &desktop(),
            "thread.send",
            json!({ "id": tid, "clientMsgId": "m-gone", "text": "ok" }),
        )
        .unwrap();
    assert_eq!(sent_gone["queued"], false);
    assert_eq!(sent_gone["message"]["state"], "failed");

    let gone_envs = recv_until(
        &sub,
        WAIT,
        |e| matches!(&e.op, Op::ThreadUpsert { thread: t } if t.id == tid && t.state == ThreadState::Failed && t.turn == 2),
    );
    let gone_thread = gone_envs
        .iter()
        .rev()
        .find_map(|e| match &e.op {
            Op::ThreadUpsert { thread: t } if t.id == tid => Some(t.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(
        gone_thread.error,
        Some(Failure {
            class: FailureClass::SignedOut,
            text: "Account not found.".to_owned(),
            resets_at: None,
        })
    );
    assert_eq!(
        engine
            .with_store(|s| s.message("m-gone"))
            .unwrap()
            .unwrap()
            .state,
        MessageState::Failed
    );
    assert_eq!(claude_provider.calls.load(Ordering::SeqCst), 0);

    engine.shutdown();
}

#[test]
fn models_get_enforces_phone_account_policy_even_when_cached() {
    struct AccountModelsProvider;
    impl Provider for AccountModelsProvider {
        fn capabilities(&self) -> Capabilities {
            Capabilities {
                agent: Agent::Claude,
                access: vec![AccessOffer {
                    mode: AccessMode::Read,
                    by: Enforcer::PlanMode,
                }],
                images: false,
                image_max_bytes: 0,
                questions: false,
                interrupt: true,
                steer: false,
                resume: true,
                import: false,
                accounts: true,
            }
        }
        fn models(&self, account_id: Option<&str>) -> Vec<Model> {
            let Some(account_id) = account_id else {
                return Vec::new();
            };
            vec![Model {
                id: format!("model-for-{account_id}"),
                name: format!("Model {account_id}"),
                note: None,
                efforts: Vec::new(),
                default_effort: None,
                is_default: false,
                variants: Vec::new(),
                ..Model::default()
            }]
        }
        fn run_turn(&self, _request: &TurnRequest, _sink: &dyn Sink, _stop: &Stop) -> TurnEnd {
            TurnEnd::Completed
        }
    }

    let tmp = tempdir().unwrap();
    let store = Store::open(tmp.path(), LockBy::Cli).unwrap();
    let accounts = Arc::new(TestAccounts::new(
        tmp.path().join("profiles"),
        vec![("acct-1", "Personal"), ("acct-2", "Work")],
    ));
    let policy = Arc::new(AllowOneAccountPolicy {
        allowed: "acct-2".to_owned(),
    });
    let mut providers: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
    providers.insert(Agent::Claude, Arc::new(AccountModelsProvider));
    providers.insert(
        Agent::Codex,
        Arc::new(FakeProvider::for_agent(Agent::Codex, Duration::ZERO)),
    );
    let engine = rights::allowing(
        Engine::with_policy_and_accounts(store, providers, policy, accounts).unwrap(),
    );

    // Desktop can fetch models for any account (warms the cache for acct-1).
    let desktop_m1 = engine
        .call(
            &desktop(),
            "models.get",
            json!({ "agent": "claude", "accountId": "acct-1" }),
        )
        .unwrap();
    assert_eq!(desktop_m1["models"][0]["id"], "model-for-acct-1");

    // To a device asking for a disallowed account, the account is not there, even though its
    // models are cached.
    let phone = device("iphone-1");
    let err = engine
        .call(
            &phone,
            "models.get",
            json!({ "agent": "claude", "accountId": "acct-1" }),
        )
        .unwrap_err();
    assert_eq!(err.code, ApiCode::NotFound);

    // Device asking for an allowed account succeeds.
    let phone_m2 = engine
        .call(
            &phone,
            "models.get",
            json!({ "agent": "claude", "accountId": "acct-2" }),
        )
        .unwrap();
    assert_eq!(phone_m2["models"][0]["id"], "model-for-acct-2");

    // Device asking for models without an accountId (e.g. Codex, or Claude empty) still works.
    let phone_codex = engine
        .call(&phone, "models.get", json!({ "agent": "codex" }))
        .unwrap();
    assert!(!phone_codex["models"].as_array().unwrap().is_empty());

    let phone_claude_none = engine
        .call(&phone, "models.get", json!({ "agent": "claude" }))
        .unwrap();
    assert_eq!(phone_claude_none["models"], json!([]));

    engine.shutdown();
}
