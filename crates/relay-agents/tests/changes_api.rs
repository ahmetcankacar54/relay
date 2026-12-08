//! `changes.get` through `Engine::call`: who may ask, and that git runs outside the engine's lock.
//! git is found on this process's `PATH`, so every test here shares one `git` placed first on it:
//! a script that runs the real git, after a pause in the first call (the configuration check)
//! when the work tree holds a `.slow` file.

#![cfg(unix)]

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use relay_agents::api::ApiCode;
use relay_agents::engine::{Engine, Subscription};
use relay_agents::model::{Agent, Caller, Op, ThreadState};
use relay_agents::provider::Provider;
use relay_agents::providers::fake::FakeProvider;
use relay_agents::store::Store;
use relay_core::process_lock::LockBy;
use serde_json::{Value, json};
use tempfile::TempDir;

const SLOW: Duration = Duration::from_secs(3);

/// The folder of the shared `git` script, put first on `PATH` once, before any test starts an
/// engine or a child process.
fn fake_git() -> &'static Path {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| {
        use std::os::unix::fs::PermissionsExt;
        let env: relay_agents::env::Env = std::env::vars().collect();
        let real = relay_agents::delegate::find_executable(&env, "git").expect("git is installed");
        let bin = tempfile::tempdir().unwrap().keep();
        let script = bin.join("git");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\nfor a in \"$@\"; do case \"$a\" in --work-tree=*) w=\"${{a#--work-tree=}}\";; esac; done\n\
                 case \" $* \" in *\" config \"*) if [ -e \"$w/.slow\" ]; then sleep {}; fi;; esac\n\
                 exec '{}' \"$@\"\n",
                SLOW.as_secs(),
                real.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let path = std::env::var("PATH").unwrap_or_default();
        // SAFETY: set once, before this test binary starts an engine or any child process.
        unsafe { std::env::set_var("PATH", format!("{}:{path}", bin.display())) };
        bin
    })
}

struct Setup {
    dir: TempDir,
    empty: PathBuf,
    engine: Arc<Engine>,
}

impl Setup {
    fn new() -> Self {
        fake_git();
        let dir = tempfile::tempdir().unwrap();
        let empty = dir.path().join("empty.gitconfig");
        std::fs::write(&empty, "").unwrap();
        let mut providers: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
        providers.insert(
            Agent::Claude,
            Arc::new(FakeProvider::new(Duration::from_millis(2))),
        );
        let store_dir = dir.path().join("store");
        std::fs::create_dir_all(&store_dir).unwrap();
        let store = Store::open(&store_dir, LockBy::Cli).unwrap();
        let engine = Engine::new(store, providers).unwrap();
        Self { dir, empty, engine }
    }

    fn git(&self, dir: &Path, args: &[&str]) {
        let done = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args(["-c", "init.defaultBranch=main"])
            .args(args)
            .env("GIT_CONFIG_GLOBAL", &self.empty)
            .env("GIT_CONFIG_SYSTEM", &self.empty)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
        assert!(
            done.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&done.stderr)
        );
    }

    /// A project whose folder is a repository with `a.txt` changed since its commit, and one
    /// thread in it.
    fn thread(&self, name: &str) -> (String, String, PathBuf) {
        let folder = self.dir.path().join(name);
        std::fs::create_dir_all(&folder).unwrap();
        self.git(&folder, &["init", "-q"]);
        std::fs::write(folder.join("a.txt"), "one\n").unwrap();
        std::fs::write(folder.join("old.txt"), "1\n2\n3\n4\n").unwrap();
        self.git(&folder, &["add", "-A"]);
        self.git(&folder, &["commit", "-q", "-m", "first"]);
        std::fs::write(folder.join("a.txt"), "one\ntwo\n").unwrap();
        self.git(&folder, &["mv", "old.txt", "new.txt"]);
        let project = self
            .call(
                &Caller::Desktop,
                "project.add",
                json!({ "path": folder.display().to_string() }),
            )
            .unwrap();
        let project_id = project["project"]["id"].as_str().unwrap().to_owned();
        let thread = self
            .call(
                &Caller::Desktop,
                "thread.create",
                json!({ "projectId": project_id, "agent": "claude", "access": "ask" }),
            )
            .unwrap();
        let thread_id = thread["thread"]["id"].as_str().unwrap().to_owned();
        (project_id, thread_id, folder)
    }

    fn call(&self, caller: &Caller, method: &str, params: Value) -> Result<Value, ApiCode> {
        self.engine
            .call(caller, method, params)
            .map_err(|err| err.code)
    }
}

fn phone() -> Caller {
    Caller::Device {
        id: "phone-1".to_owned(),
    }
}

#[test]
fn the_desktop_gets_the_changes_of_a_thread_s_folder() {
    let s = Setup::new();
    let (_, thread_id, _) = s.thread("app");
    let answer = s
        .call(
            &Caller::Desktop,
            "changes.get",
            json!({ "threadId": thread_id }),
        )
        .unwrap();
    assert_eq!(answer["repository"], true);
    assert_eq!(answer["hidden"], false);
    assert_eq!(answer["truncated"], false);
    assert_eq!(
        answer["files"],
        json!([
            { "path": "a.txt", "status": "modified", "added": 1, "removed": 0 },
            { "path": "new.txt", "oldPath": "old.txt", "status": "renamed", "added": 0, "removed": 0 },
        ])
    );
    assert!(answer["diff"].as_str().unwrap().contains("+two"));
}

#[test]
fn a_device_gets_them_only_in_a_project_open_to_phones() {
    let s = Setup::new();
    let (project_id, thread_id, _) = s.thread("app");
    let ask = |caller: &Caller| s.call(caller, "changes.get", json!({ "threadId": thread_id }));
    assert_eq!(ask(&phone()), Err(ApiCode::NotFound));
    s.call(
        &Caller::Desktop,
        "project.phone",
        json!({ "id": project_id, "on": true }),
    )
    .unwrap();
    assert_eq!(ask(&phone()).unwrap()["repository"], true);
    s.call(
        &Caller::Desktop,
        "project.phone",
        json!({ "id": project_id, "on": false }),
    )
    .unwrap();
    assert_eq!(ask(&phone()), Err(ApiCode::NotFound));
}

#[test]
fn an_unknown_thread_is_not_found_and_odd_parameters_are_refused() {
    let s = Setup::new();
    for caller in [Caller::Desktop, phone()] {
        assert_eq!(
            s.call(&caller, "changes.get", json!({ "threadId": "nope" })),
            Err(ApiCode::NotFound)
        );
    }
    assert_eq!(
        s.call(&Caller::Desktop, "changes.get", json!({ "id": "nope" })),
        Err(ApiCode::Invalid)
    );
    assert_eq!(
        s.call(
            &Caller::Desktop,
            "changes.get",
            json!({ "threadId": "nope", "path": "/" })
        ),
        Err(ApiCode::Invalid)
    );
}

fn wait_idle(sub: &Subscription, thread_id: &str, deadline: Instant) {
    loop {
        let left = deadline
            .checked_duration_since(Instant::now())
            .expect("the turn did not end in time");
        let envelope = sub
            .recv_timeout(left)
            .expect("the turn did not end in time");
        if matches!(&envelope.op, Op::ThreadUpsert { thread }
            if thread.id == thread_id && thread.state == ThreadState::Idle && thread.turn == 1)
        {
            return;
        }
    }
}

#[test]
fn a_turn_is_not_held_up_while_git_runs() {
    let s = Setup::new();
    let (_, thread_id, folder) = s.thread("slow");
    std::fs::write(folder.join(".slow"), "").unwrap();
    let sub = s.engine.subscribe(Caller::Desktop);

    let started = Instant::now();
    let engine = Arc::clone(&s.engine);
    let asked = thread_id.clone();
    let reading = std::thread::spawn(move || {
        engine.call(
            &Caller::Desktop,
            "changes.get",
            json!({ "threadId": asked }),
        )
    });
    std::thread::sleep(Duration::from_millis(300));
    s.call(
        &Caller::Desktop,
        "thread.send",
        json!({ "id": thread_id, "clientMsgId": "m-1", "text": "say hello while git runs" }),
    )
    .unwrap();
    let state = s.call(&Caller::Desktop, "state.get", json!({})).unwrap();
    assert_eq!(state["threads"].as_array().unwrap().len(), 1);
    wait_idle(
        &sub,
        &thread_id,
        started + SLOW - Duration::from_millis(500),
    );
    assert!(
        !reading.is_finished(),
        "git ended before the turn; the test proves nothing"
    );

    let answer = reading.join().unwrap().unwrap();
    assert!(started.elapsed() >= SLOW);
    assert_eq!(answer["repository"], true);
    assert_eq!(answer["hidden"], false);
    assert_eq!(answer["truncated"], false);
}
