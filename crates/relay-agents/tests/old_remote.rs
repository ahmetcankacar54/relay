//! The sessions of the old `relay remote` server come into the engine once (C3): each in the
//! project of its folder (added closed to phones), kept from phones also in an open project, its
//! old id recorded so a second run brings nothing in twice, and a session that cannot be read
//! skipped and counted.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use relay_agents::engine::{DeviceRights, Engine, OLD_FAILED_CODE, OldRemoteImport};
use relay_agents::model::{AccessMode, Agent, Caller, Capabilities, Model};
use relay_agents::provider::{Provider, Sink, Stop, TurnEnd, TurnRequest};
use relay_agents::providers::fake::FakeProvider;
use relay_agents::store::Store;
use relay_core::process_lock::LockBy;
use serde_json::{Value, json};
use tempfile::tempdir;

/// Claude as the app has it: run as an account.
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

/// Every device may act.
struct Rights;

impl DeviceRights for Rights {
    fn allowed(&self, _device_id: &str) -> bool {
        true
    }
}

fn providers() -> HashMap<Agent, Arc<dyn Provider>> {
    let step = Duration::from_millis(2);
    let mut map: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
    map.insert(
        Agent::Claude,
        Arc::new(WithAccounts(FakeProvider::for_agent(Agent::Claude, step))),
    );
    map.insert(
        Agent::Codex,
        Arc::new(FakeProvider::for_agent(Agent::Codex, step)),
    );
    map
}

fn ids(list: &Value) -> HashSet<String> {
    list.as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["id"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn old_sessions_come_in_once_kept_from_phones_with_unreadable_ones_counted() {
    let tmp = tempdir().unwrap();
    let data = tmp.path().join("Relay");
    let open = tmp.path().join("open-project");
    let fresh = tmp.path().join("new-project");
    for folder in [&data.join("remote"), &open, &fresh] {
        std::fs::create_dir_all(folder).unwrap();
    }
    let store = Store::open(&data.join("sessions"), LockBy::Cli).unwrap();
    let engine = Engine::new(store, providers()).unwrap();
    engine.set_device_rights(Arc::new(Rights));
    engine.set_data_folder(&data);
    let open_project = engine.add_project(&open).unwrap();
    engine.set_project_phone(&open_project.id, true).unwrap();

    let old = json!([
        {
            "id": "old-codex", "agent": "codex", "folder": open, "read_only": false,
            "title": "Fix the tests", "native": "codex-native-1", "running": true,
            "model": "fake-pro", "effort": "high", "access": "full", "updated_at": 5_000,
            "messages": [
                { "role": "user", "text": "Fix the tests", "at": 1_000, "files": ["/tmp/a.png"] },
                { "role": "agent", "text": "Done.", "at": 2_000, "steps": [{ "kind": "tool", "text": "ls" }] },
                { "role": "error", "text": "Stopped with a problem.", "at": 3_000 },
            ],
        },
        {
            "id": "old-claude", "agent": "claude", "account_id": "acct-1", "account": "Personal",
            "folder": fresh, "read_only": true, "title": "", "updated_at": 6_000,
            "messages": [{ "role": "user", "text": "Read the README\nand more" }],
        },
        // Relay's own data folder is never a project.
        {
            "id": "old-data", "agent": "codex", "folder": data.join("remote"), "read_only": false,
            "title": "Inside", "updated_at": 7, "messages": [],
        },
        // Not a session the old server could have written.
        { "id": "old-broken", "agent": "codex" },
        // The same session twice: once is enough.
        {
            "id": "old-codex", "agent": "codex", "folder": open, "read_only": false,
            "title": "Again", "updated_at": 8, "messages": [],
        },
        // Another old session of a conversation a thread already carries: nothing comes in, and
        // it is counted as already here.
        {
            "id": "old-codex-copy", "agent": "codex", "folder": open, "read_only": false,
            "title": "Copy", "native": "codex-native-1", "updated_at": 9,
            "messages": [{ "role": "user", "text": "Not brought in", "at": 1 }],
        },
    ])
    .to_string();

    let done = engine.import_old_remote_sessions(&old).unwrap();
    assert_eq!(
        done,
        OldRemoteImport {
            imported: 2,
            skipped: 2,
            already: 1,
        }
    );

    // The new folder became a project, closed to phones; the open one stays open.
    let desk = engine
        .call(&Caller::Desktop, "state.get", json!({}))
        .unwrap();
    let projects = desk["projects"].as_array().unwrap();
    assert_eq!(projects.len(), 2, "{projects:?}");
    let added = projects
        .iter()
        .find(|p| p["path"] == json!(fresh))
        .expect("the new folder's project");
    assert_eq!(added["phone"], false);
    assert!(
        projects
            .iter()
            .any(|p| p["id"] == json!(open_project.id) && p["phone"] == true)
    );

    // Both threads are kept from phones, also the one in the open project.
    let threads = desk["threads"].as_array().unwrap();
    assert_eq!(threads.len(), 2);
    assert!(threads.iter().all(|t| t["notForPhones"] == true));
    let phone = Caller::Device {
        id: "phone-1".to_owned(),
    };
    let seen = engine.call(&phone, "state.get", json!({})).unwrap();
    assert_eq!(seen["threads"], json!([]));

    // The Codex session: its own conversation, model and effort; ask first, never full access.
    let codex = threads.iter().find(|t| t["agent"] == "codex").unwrap();
    assert_eq!(codex["projectId"], json!(open_project.id));
    assert_eq!(codex["title"], "Fix the tests");
    assert_eq!(codex["nativeId"], "codex-native-1");
    assert_eq!(codex["model"], "fake-pro");
    assert_eq!(codex["effort"], "high");
    assert_eq!(codex["access"], "ask");
    let opened = engine
        .call(
            &Caller::Desktop,
            "thread.open",
            json!({ "id": codex["id"] }),
        )
        .unwrap();
    let items = opened["items"].as_array().unwrap();
    assert_eq!(items.len(), 4, "{items:?}");
    assert_eq!(items[0]["type"], "user-message");
    assert_eq!(items[0]["text"], "Fix the tests");
    assert_eq!(items[1]["type"], "assistant-message");
    assert_eq!(items[1]["text"], "Done.");
    assert_eq!(items[2]["type"], "notice");
    assert_eq!(items[2]["code"], OLD_FAILED_CODE);
    assert_eq!(items[3]["code"], "imported");
    // It keeps the times it had there, and so its place among the other threads.
    assert_eq!(codex["createdAt"], 1_000);
    assert_eq!(codex["updatedAt"], 5_000);
    let written: Vec<i64> = items[..3]
        .iter()
        .map(|item| item["createdAt"].as_i64().unwrap())
        .collect();
    assert_eq!(written, vec![1_000, 2_000, 3_000]);

    // The Claude session keeps its account and stays read only; its title is its first words.
    let claude = threads.iter().find(|t| t["agent"] == "claude").unwrap();
    assert_eq!(claude["projectId"], added["id"]);
    assert_eq!(claude["accountId"], "acct-1");
    assert_eq!(claude["accountName"], "Personal");
    assert_eq!(claude["access"], json!(AccessMode::Read.as_str()));
    assert_eq!(claude["title"], "Read the README");
    // A message with no time of its own: the session's last change stands for both.
    assert_eq!(claude["createdAt"], 6_000);
    assert_eq!(claude["updatedAt"], 6_000);

    // A second run brings nothing in, and does not add back a project the owner removed.
    let before = ids(&desk["threads"]);
    engine
        .call(
            &Caller::Desktop,
            "project.remove",
            json!({ "id": added["id"] }),
        )
        .unwrap();
    let again = engine.import_old_remote_sessions(&old).unwrap();
    assert_eq!(again.imported, 0);
    // The copy was recorded against the thread the first time: it is not counted again.
    assert_eq!(again.already, 0);
    let desk = engine
        .call(&Caller::Desktop, "state.get", json!({}))
        .unwrap();
    assert_eq!(desk["projects"].as_array().unwrap().len(), 1);
    let after = ids(&desk["threads"]);
    assert!(after.is_subset(&before));
    assert_eq!(after.len(), 1);

    // Text that is not a list of sessions counts as one that could not be read.
    assert_eq!(
        engine.import_old_remote_sessions("{ not json").unwrap(),
        OldRemoteImport {
            imported: 0,
            skipped: 1,
            already: 0,
        }
    );
    assert_eq!(
        engine.import_old_remote_sessions("[]").unwrap(),
        OldRemoteImport::default()
    );
    engine.shutdown();
}
