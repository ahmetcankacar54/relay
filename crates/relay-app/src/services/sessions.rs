//! The local sessions engine (`relay-agents`): started once from boot, pushed to the main
//! window in batches, and ended cleanly at quit or data reset.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::TryRecvError;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use relay_agents::engine::{
    AccountInfo, Accounts, DefaultPolicy, Engine, OpenAccount, Subscription, SubscriptionEnded,
};
use relay_agents::env::Env;
use relay_agents::model::{Agent, Caller};
use relay_agents::provider::Provider;
use relay_agents::providers::fake::FakeProvider;
use relay_agents::store::Store;
use relay_core::process_lock::LockBy;
use relay_core::profile_lock::{ProfileLockError, ProfileLockKind, acquire_profile_lock};
use relay_core::shared::types::{Account, AccountProvider};
use relay_core::store::Store as AccountStore;
use serde_json::{Value, json};

use crate::services::desktop_lock::profile_locks;
use crate::state::{STATE, lock};

/// Step delay for `FakeProvider` when `RELAY_SESSIONS_FAKE` is enabled.
const FAKE_STEP: Duration = Duration::from_millis(150);
/// Maximum number of live envelopes sent in one `relay:sessions` event batch.
const MAX_BATCH: usize = 256;

struct Running {
    engine: Arc<Engine>,
    forwarder: Option<JoinHandle<()>>,
}

static SESSIONS: Mutex<Option<Running>> = Mutex::new(None);

fn fake_enabled() -> bool {
    std::env::var_os("RELAY_SESSIONS_FAKE").is_some_and(|v| !v.is_empty())
}

fn build_providers(fake: bool, env: &Env) -> HashMap<Agent, Arc<dyn Provider>> {
    if fake {
        let mut providers: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
        for agent in [Agent::Claude, Agent::Codex, Agent::Antigravity] {
            providers.insert(agent, Arc::new(FakeProvider::for_agent(agent, FAKE_STEP)));
        }
        return providers;
    }
    relay_agents::providers::installed(env)
}

/// Accounts exposed to the sessions engine from Relay's saved account store.
pub struct AppAccounts {
    store: Arc<AccountStore>,
    locks: PathBuf,
}

impl AppAccounts {
    pub fn new(store: Arc<AccountStore>, locks: PathBuf) -> Self {
        Self { store, locks }
    }
}

fn is_claude_account(account: &Account) -> bool {
    account.provider.unwrap_or(AccountProvider::Claude) == AccountProvider::Claude
}

impl Accounts for AppAccounts {
    fn list(&self, agent: Agent) -> Vec<AccountInfo> {
        if agent != Agent::Claude {
            return Vec::new();
        }
        self.store.with_state(|state| {
            state
                .accounts
                .iter()
                .filter(|account| is_claude_account(account))
                .map(|account| AccountInfo {
                    id: account.id.clone(),
                    name: account.name.clone(),
                })
                .collect()
        })
    }

    fn open(&self, agent: Agent, account_id: &str) -> Result<OpenAccount, String> {
        if agent != Agent::Claude {
            return Err("This agent does not use Relay accounts.".to_owned());
        }
        let account = self
            .store
            .account(account_id)
            .map_err(|_| "Account not found.".to_owned())?;
        if !is_claude_account(&account) {
            return Err("This account is not a Claude account.".to_owned());
        }
        let profile = self
            .store
            .profile(account_id)
            .map_err(|error| error.to_string())?;
        let guard = acquire_profile_lock(&self.locks, account_id, ProfileLockKind::Shared)
            .map_err(|error| match error {
                ProfileLockError::Busy(_) => {
                    "This account's Claude Code profile is busy.".to_owned()
                }
                other => other.to_string(),
            })?;
        Ok(OpenAccount {
            name: account.name,
            profile,
            guard: Box::new(guard),
        })
    }
}

fn open_engine(dir: &Path, fake: bool, accounts: Arc<dyn Accounts>) -> Result<Arc<Engine>, String> {
    let env: Env = std::env::vars().collect();
    open_engine_with_env(dir, fake, &env, accounts)
}

fn open_engine_with_env(
    dir: &Path,
    fake: bool,
    env: &Env,
    accounts: Arc<dyn Accounts>,
) -> Result<Arc<Engine>, String> {
    let store = Store::open(dir, LockBy::App).map_err(|error| error.to_string())?;
    let providers = build_providers(fake, env);
    Engine::with_policy_and_accounts(store, providers, Arc::new(DefaultPolicy), accounts)
        .map_err(|error| error.to_string())
}

fn forward_loop(engine: &Engine, mut sub: Subscription, mut emit: impl FnMut(Value)) {
    loop {
        let first = match sub.recv() {
            Ok(env) => env,
            Err(SubscriptionEnded::Lagged) => {
                sub = engine.subscribe(Caller::Desktop);
                emit(json!({ "resync": true }));
                continue;
            }
            Err(SubscriptionEnded::Closed) => break,
        };
        let mut batch = Vec::with_capacity(1);
        batch.push(first);
        while batch.len() < MAX_BATCH {
            match sub.try_recv() {
                Ok(env) => batch.push(env),
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => break,
            }
        }
        if let Ok(value) = serde_json::to_value(&batch) {
            emit(value);
        }
    }
}

/// Starts the local sessions engine once after the core is up. If the store is busy or cannot
/// be opened, Relay still starts with no engine and logs the reason.
pub fn start() {
    let mut slot = lock(&SESSIONS);
    if slot.is_some() {
        return;
    }
    let dir = STATE.paths().data_dir().join("sessions");
    let accounts: Arc<dyn Accounts> = Arc::new(AppAccounts::new(
        Arc::clone(&STATE.service().store),
        profile_locks(),
    ));
    let engine = match open_engine(&dir, fake_enabled(), accounts) {
        Ok(engine) => engine,
        Err(error) => {
            crate::services::errors::record_main_error("sessions", &error);
            return;
        }
    };
    let sub = engine.subscribe(Caller::Desktop);
    let thread_engine = Arc::clone(&engine);
    let forwarder = match std::thread::Builder::new()
        .name("relay-sessions".into())
        .spawn(move || {
            forward_loop(&thread_engine, sub, crate::events::sessions);
        }) {
        Ok(handle) => Some(handle),
        Err(error) => {
            crate::services::errors::record_main_error("sessions", &error.to_string());
            None
        }
    };
    *slot = Some(Running { engine, forwarder });
}

/// The running sessions engine, or `None` if it was not opened or has shut down.
pub fn engine() -> Option<Arc<Engine>> {
    lock(&SESSIONS).as_ref().map(|r| Arc::clone(&r.engine))
}

/// Ends the sessions engine and joins its forwarder thread; safe to call more than once.
pub fn shutdown() {
    let Some(running) = lock(&SESSIONS).take() else {
        return;
    };
    running.engine.shutdown();
    if let Some(handle) = running.forwarder
        && handle.thread().id() != std::thread::current().id()
    {
        let _ = handle.join();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use relay_agents::engine::{NoAccounts, SUBSCRIPTION_QUEUE};
    use relay_core::process_lock::ProcessLock;
    use relay_core::shared::types::{AccountKind, CreateAccount};
    use relay_core::store::StoreOptions;

    fn no_accounts() -> Arc<dyn Accounts> {
        Arc::new(NoAccounts)
    }

    #[test]
    fn busy_store_fails_gracefully_without_panicking() {
        let dir = tempfile::tempdir().unwrap();
        let store_dir = dir.path().join("sessions");
        std::fs::create_dir_all(&store_dir).unwrap();
        let holder = ProcessLock::new(store_dir.join("owner.lock"), LockBy::Cli);
        holder.try_acquire("sessions").unwrap();

        let err = open_engine(&store_dir, false, no_accounts())
            .err()
            .expect("busy store must refuse second owner");
        assert!(err.contains("Another Relay process owns the sessions store"));
        holder.release();
    }

    #[test]
    fn fake_providers_register_all_three_agents_with_matching_capabilities() {
        let dir = tempfile::tempdir().unwrap();
        let engine = open_engine(dir.path(), true, no_accounts()).unwrap();
        let answer = engine
            .call(&Caller::Desktop, "agents.get", json!({}))
            .unwrap();
        let agents = answer["agents"].as_array().unwrap();
        assert_eq!(agents.len(), 3);
        for expected in ["claude", "codex", "antigravity"] {
            let entry = agents
                .iter()
                .find(|a| a["agent"] == expected)
                .unwrap_or_else(|| panic!("missing agent {expected}"));
            assert_eq!(entry["available"], true);
            assert_eq!(entry["capabilities"]["agent"], expected);
        }
        engine.shutdown();
    }

    #[test]
    fn default_providers_register_installed_clis_without_starting_them() {
        let dir = tempfile::tempdir().unwrap();
        let bin_dir = dir.path().join("bin");
        std::fs::create_dir_all(&bin_dir).unwrap();
        let marker = dir.path().join("codex-started");
        let fake_codex = bin_dir.join(if cfg!(windows) { "codex.cmd" } else { "codex" });
        std::fs::write(
            &fake_codex,
            format!("#!/bin/sh\ntouch \"{}\"\n", marker.display()),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&fake_codex, std::fs::Permissions::from_mode(0o755)).unwrap();
        }

        let env = Env::from([("PATH".to_owned(), bin_dir.to_string_lossy().into_owned())]);
        let engine = open_engine_with_env(dir.path(), false, &env, no_accounts()).unwrap();
        let answer = engine
            .call(&Caller::Desktop, "agents.get", json!({}))
            .unwrap();
        let agents = answer["agents"].as_array().unwrap();
        let codex = agents.iter().find(|a| a["agent"] == "codex").unwrap();
        assert_eq!(codex["available"], true);
        assert_eq!(codex["capabilities"]["images"], true);
        assert_eq!(codex["capabilities"]["questions"], true);
        assert_eq!(codex["capabilities"]["interrupt"], true);
        assert_eq!(codex["capabilities"]["steer"], false);
        assert_eq!(codex["capabilities"]["resume"], true);
        assert_eq!(codex["capabilities"]["import"], false);
        assert_eq!(codex["capabilities"]["accounts"], false);

        for other in ["claude", "antigravity"] {
            let entry = agents.iter().find(|a| a["agent"] == other).unwrap();
            assert_eq!(entry["available"], false);
        }
        assert!(
            !marker.exists(),
            "installed() must not start codex app-server at boot"
        );
        engine.shutdown();
    }

    #[test]
    fn forward_loop_batches_up_to_256_and_exits_on_shutdown() {
        let dir = tempfile::tempdir().unwrap();
        let engine = open_engine(dir.path(), false, no_accounts()).unwrap();
        let sub = engine.subscribe(Caller::Desktop);

        // Emit 300 distinct operations before starting the forwarder so they are all ready.
        let projects_root = tempfile::tempdir().unwrap();
        for i in 0..300 {
            let p = projects_root.path().join(format!("p-{i}"));
            std::fs::create_dir(&p).unwrap();
            engine.add_project(&p).unwrap();
        }
        engine.shutdown();

        let mut batches = Vec::new();
        forward_loop(&engine, sub, |batch| batches.push(batch));

        assert_eq!(batches.len(), 2);
        assert_eq!(batches[0].as_array().unwrap().len(), MAX_BATCH);
        assert_eq!(batches[1].as_array().unwrap().len(), 300 - MAX_BATCH);
    }

    #[test]
    fn forward_loop_resubscribes_and_sends_resync_when_lagged() {
        let dir = tempfile::tempdir().unwrap();
        let engine = open_engine(dir.path(), true, no_accounts()).unwrap();
        let sub = engine.subscribe(Caller::Desktop);

        let project_dir = tempfile::tempdir().unwrap();
        let project = engine.add_project(project_dir.path()).unwrap();
        let thread = engine
            .call(
                &Caller::Desktop,
                "thread.create",
                json!({
                    "projectId": project.id,
                    "agent": "codex",
                    "access": "ask"
                }),
            )
            .unwrap()["thread"]["id"]
            .as_str()
            .unwrap()
            .to_owned();

        // Push more than SUBSCRIPTION_QUEUE operations so `sub` ends with Lagged.
        for i in 0..=SUBSCRIPTION_QUEUE {
            engine
                .call(
                    &Caller::Desktop,
                    "thread.update",
                    json!({ "id": thread, "title": format!("t-{i}") }),
                )
                .unwrap();
        }

        let batches = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&batches);
        let thread_engine = Arc::clone(&engine);
        let handle = std::thread::spawn(move || {
            forward_loop(&thread_engine, sub, move |batch| {
                sink.lock().unwrap().push(batch);
            });
        });

        // Wait until the resync marker has been sent (after re-subscribing).
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            if batches
                .lock()
                .unwrap()
                .iter()
                .any(|b| *b == json!({ "resync": true }))
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }

        // A new operation after lag is delivered on the new subscription.
        engine
            .call(
                &Caller::Desktop,
                "thread.update",
                json!({ "id": thread, "title": "after-resync" }),
            )
            .unwrap();

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            if batches.lock().unwrap().len() >= 2 {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }

        engine.shutdown();
        handle.join().unwrap();

        let seen = batches.lock().unwrap();
        assert_eq!(seen[0], json!({ "resync": true }));
        let delivered = seen[1..]
            .iter()
            .filter_map(Value::as_array)
            .flatten()
            .any(|env| env["thread"]["title"] == "after-resync");
        assert!(delivered, "expected post-resync update in {seen:?}");
    }

    #[test]
    fn shutdown_is_safe_to_call_twice() {
        shutdown();
        shutdown();
        assert!(engine().is_none());
    }

    #[test]
    fn app_accounts_lists_only_claude_accounts_and_exposes_them_via_engine() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(AccountStore::open(home.path(), StoreOptions::default()).unwrap());
        let claude = store
            .create(&CreateAccount {
                name: "Claude Primary".to_owned(),
                kind: AccountKind::Personal,
                group: None,
                provider: Some(AccountProvider::Claude),
            })
            .unwrap();
        let legacy_claude = store
            .create(&CreateAccount {
                name: "Claude Legacy".to_owned(),
                kind: AccountKind::Work,
                group: None,
                provider: None,
            })
            .unwrap();
        // Simulate a legacy saved record whose `provider` field was omitted (`None`).
        store
            .update(|state| {
                if let Some(account) = state.accounts.iter_mut().find(|a| a.id == legacy_claude.id)
                {
                    account.provider = None;
                }
            })
            .unwrap();
        let _codex = store
            .create(&CreateAccount {
                name: "Codex Account".to_owned(),
                kind: AccountKind::Personal,
                group: None,
                provider: Some(AccountProvider::Codex),
            })
            .unwrap();
        let _agy = store
            .create(&CreateAccount {
                name: "Antigravity Account".to_owned(),
                kind: AccountKind::Personal,
                group: None,
                provider: Some(AccountProvider::Antigravity),
            })
            .unwrap();

        let locks = home.path().join("profiles").join(".locks");
        let accounts = Arc::new(AppAccounts::new(Arc::clone(&store), locks));

        let expected = vec![
            AccountInfo {
                id: claude.id.clone(),
                name: "Claude Primary".to_owned(),
            },
            AccountInfo {
                id: legacy_claude.id.clone(),
                name: "Claude Legacy".to_owned(),
            },
        ];
        assert_eq!(accounts.list(Agent::Claude), expected);
        assert!(accounts.list(Agent::Codex).is_empty());
        assert!(accounts.list(Agent::Antigravity).is_empty());

        let sessions_dir = home.path().join("sessions");
        let engine = open_engine(&sessions_dir, false, accounts).unwrap();
        let claude_res = engine
            .call(
                &Caller::Desktop,
                "accounts.get",
                json!({ "agent": "claude" }),
            )
            .unwrap();
        let got: Vec<AccountInfo> = serde_json::from_value(claude_res["accounts"].clone()).unwrap();
        assert_eq!(got, expected);

        let codex_res = engine
            .call(
                &Caller::Desktop,
                "accounts.get",
                json!({ "agent": "codex" }),
            )
            .unwrap();
        assert_eq!(codex_res["accounts"], json!([]));
        engine.shutdown();
    }

    #[test]
    fn app_accounts_open_returns_profile_holds_shared_lock_until_drop_and_reports_busy() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(AccountStore::open(home.path(), StoreOptions::default()).unwrap());
        let claude = store
            .create(&CreateAccount {
                name: "Claude Work".to_owned(),
                kind: AccountKind::Work,
                group: None,
                provider: Some(AccountProvider::Claude),
            })
            .unwrap();
        let codex = store
            .create(&CreateAccount {
                name: "Codex Account".to_owned(),
                kind: AccountKind::Personal,
                group: None,
                provider: Some(AccountProvider::Codex),
            })
            .unwrap();

        let locks = home.path().join("profiles").join(".locks");
        let accounts = AppAccounts::new(Arc::clone(&store), locks.clone());

        // Non-Claude agents and non-Claude or missing accounts are refused.
        assert!(accounts.open(Agent::Codex, &claude.id).is_err());
        assert!(accounts.open(Agent::Antigravity, &claude.id).is_err());
        assert!(accounts.open(Agent::Claude, &codex.id).is_err());
        assert!(
            accounts
                .open(Agent::Claude, &uuid::Uuid::new_v4().to_string())
                .is_err()
        );

        // Opening a Claude account returns its profile folder and holds a shared profile lock.
        let opened = accounts.open(Agent::Claude, &claude.id).unwrap();
        assert_eq!(opened.name, "Claude Work");
        assert_eq!(opened.profile, store.profile(&claude.id).unwrap());

        // While the guard is held, another shared open succeeds, but an exclusive lock is refused.
        let second = accounts.open(Agent::Claude, &claude.id).unwrap();
        assert!(matches!(
            acquire_profile_lock(&locks, &claude.id, ProfileLockKind::Exclusive),
            Err(ProfileLockError::Busy(_))
        ));

        // Dropping the first guard keeps the lock held via the second; dropping both releases it.
        drop(opened);
        assert!(matches!(
            acquire_profile_lock(&locks, &claude.id, ProfileLockKind::Exclusive),
            Err(ProfileLockError::Busy(_))
        ));
        drop(second);

        let exclusive = acquire_profile_lock(&locks, &claude.id, ProfileLockKind::Exclusive)
            .expect("exclusive lock must succeed once all guards drop");

        // While an exclusive lock is held, `open` fails with the plain busy sentence.
        let err = accounts
            .open(Agent::Claude, &claude.id)
            .expect_err("open must fail while profile is exclusively locked");
        assert_eq!(err, "This account's Claude Code profile is busy.");

        drop(exclusive);
    }
}
