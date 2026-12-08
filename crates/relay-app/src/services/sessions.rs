//! The local sessions engine (`relay-agents`): started once from boot, pushed to the main
//! window in batches, and ended cleanly at quit or data reset.

use std::collections::HashMap;
use std::path::Path;
use std::sync::mpsc::TryRecvError;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use relay_agents::engine::{Engine, Subscription, SubscriptionEnded};
use relay_agents::model::{Agent, Caller};
use relay_agents::provider::Provider;
use relay_agents::providers::fake::FakeProvider;
use relay_agents::store::Store;
use relay_core::process_lock::LockBy;
use serde_json::{Value, json};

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

fn build_providers(fake: bool) -> HashMap<Agent, Arc<dyn Provider>> {
    let mut providers: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
    if fake {
        for agent in [Agent::Claude, Agent::Codex, Agent::Antigravity] {
            providers.insert(agent, Arc::new(FakeProvider::for_agent(agent, FAKE_STEP)));
        }
    }
    providers
}

fn open_engine(dir: &Path, fake: bool) -> Result<Arc<Engine>, String> {
    let store = Store::open(dir, LockBy::App).map_err(|error| error.to_string())?;
    let providers = build_providers(fake);
    Engine::new(store, providers).map_err(|error| error.to_string())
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
    let engine = match open_engine(&dir, fake_enabled()) {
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
    use relay_agents::engine::SUBSCRIPTION_QUEUE;
    use relay_core::process_lock::ProcessLock;

    #[test]
    fn busy_store_fails_gracefully_without_panicking() {
        let dir = tempfile::tempdir().unwrap();
        let store_dir = dir.path().join("sessions");
        std::fs::create_dir_all(&store_dir).unwrap();
        let holder = ProcessLock::new(store_dir.join("owner.lock"), LockBy::Cli);
        holder.try_acquire("sessions").unwrap();

        let err = open_engine(&store_dir, false)
            .err()
            .expect("busy store must refuse second owner");
        assert!(err.contains("Another Relay process owns the sessions store"));
        holder.release();
    }

    #[test]
    fn fake_providers_register_all_three_agents_with_matching_capabilities() {
        let dir = tempfile::tempdir().unwrap();
        let engine = open_engine(dir.path(), true).unwrap();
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
    fn default_providers_register_none_yet() {
        let dir = tempfile::tempdir().unwrap();
        let engine = open_engine(dir.path(), false).unwrap();
        let answer = engine
            .call(&Caller::Desktop, "agents.get", json!({}))
            .unwrap();
        let agents = answer["agents"].as_array().unwrap();
        assert!(agents.iter().all(|a| a["available"] == false));
        engine.shutdown();
    }

    #[test]
    fn forward_loop_batches_up_to_256_and_exits_on_shutdown() {
        let dir = tempfile::tempdir().unwrap();
        let engine = open_engine(dir.path(), false).unwrap();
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
        let engine = open_engine(dir.path(), true).unwrap();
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
}
