//! A session's own working copy, through `Engine::call` on real temporary repositories:
//! `worktree.base`, `thread.create` with `worktree`, the folder a turn and `changes.get` use,
//! `worktree.inspect` and `worktree.remove`.
//!
//! git is found on this process's `PATH`, so every test here shares one `git` placed first on it:
//! a script that runs the real git. A `worktree remove` whose project folder holds
//! - `.slow-remove` pauses first (it marks `.removing` there before);
//! - `.half-remove` runs, then says it failed, as git does when it removed the copy part way;
//! - `.take-branch` runs, then checks out the branch the file names in the project's folder, as
//!   another working copy would take the copy's branch at that moment.
//!
//! Windows runs no such script: there the real git runs, and the tests that need the script are
//! left out.

#[path = "support/rights.rs"]
mod rights;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use relay_agents::api::{ApiCode, ApiError};
use relay_agents::engine::{DATA_FOLDER_TEXT, Engine, EngineError};
use relay_agents::model::{Agent, Caller, Capabilities, Model, Thread, ThreadState};
use relay_agents::provider::{Provider, Sink, Stop, TurnEnd, TurnRequest};
use relay_agents::providers::fake::FakeProvider;
use relay_agents::store::Store;
use relay_agents::worktrees::{
    COPIES_FOLDER_TEXT, COPY_BUSY_TEXT, COPY_CHANGED_TEXT, COPY_DELETED_TEXT, COPY_MOVED_TEXT,
    DESKTOP_ONLY_TEXT, FILTERS_TEXT, NESTED_TEXT, NO_COMMIT_TEXT, NO_COPY_TEXT, NOT_A_COMMIT_TEXT,
    NOT_A_REPOSITORY_TEXT, NOT_DELETED_TEXT, NOT_MADE_TEXT, PARTIAL_CLONE_TEXT, SUBMODULES_TEXT,
};
use relay_core::fs_util::real_path;
use relay_core::process_lock::LockBy;
use serde_json::{Value, json};
use tempfile::TempDir;

const WAIT: Duration = Duration::from_secs(20);

/// The real git, found before the script is put first on `PATH`.
fn real_git() -> &'static Path {
    static REAL: OnceLock<PathBuf> = OnceLock::new();
    REAL.get_or_init(|| {
        let env: relay_agents::env::Env = std::env::vars().collect();
        relay_agents::delegate::find_executable(&env, "git").expect("git is installed")
    })
}

/// The folder of the shared `git` script, put first on `PATH` once, before any test starts an
/// engine or a child process.
#[cfg(unix)]
fn fake_git() -> &'static Path {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| {
        use std::os::unix::fs::PermissionsExt;
        let real = real_git().to_path_buf();
        let bin = tempfile::tempdir().unwrap().keep();
        let script = bin.join("git");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\nfor a in \"$@\"; do case \"$a\" in --work-tree=*) w=\"${{a#--work-tree=}}\";; esac; done\n\
                 case \" $* \" in *\" worktree remove \"*)\n\
                 if [ -e \"$w/.slow-remove\" ]; then : > \"$w/.removing\"; sleep 2; fi\n\
                 if [ -e \"$w/.half-remove\" ]; then '{real}' \"$@\"; exit 1; fi\n\
                 if [ -e \"$w/.take-branch\" ]; then '{real}' \"$@\"; s=$?; \
                 '{real}' -C \"$w\" checkout -q \"$(cat \"$w/.take-branch\")\"; exit $s; fi;;\n\
                 esac\n\
                 exec '{real}' \"$@\"\n",
                real = real.display()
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

/// The fake agent, remembering the folder each turn ran in; while held, a turn waits to be let go
/// (or stopped) before it runs. With `keeps`, it says that it keeps commands between turns (and
/// lists none).
struct Recorder {
    inner: FakeProvider,
    accounts: bool,
    seen: Mutex<Vec<PathBuf>>,
    held: Mutex<bool>,
    let_go: Condvar,
    keeps: AtomicBool,
}

impl Recorder {
    fn new(agent: Agent, accounts: bool) -> Self {
        Self {
            inner: FakeProvider::for_agent(agent, Duration::from_millis(2)),
            accounts,
            seen: Mutex::default(),
            held: Mutex::new(false),
            let_go: Condvar::new(),
            keeps: AtomicBool::new(false),
        }
    }

    fn hold(&self, on: bool) {
        *self.held.lock().unwrap() = on;
        self.let_go.notify_all();
    }

    fn seen(&self) -> Vec<PathBuf> {
        self.seen.lock().unwrap().clone()
    }
}

impl Provider for Recorder {
    fn capabilities(&self) -> Capabilities {
        let mut caps = self.inner.capabilities();
        caps.accounts = self.accounts;
        caps
    }
    fn models(&self, account_id: Option<&str>) -> Vec<Model> {
        self.inner.models(account_id)
    }
    fn run_turn(&self, request: &TurnRequest, sink: &dyn Sink, stop: &Stop) -> TurnEnd {
        self.seen.lock().unwrap().push(request.folder.clone());
        let mut held = self.held.lock().unwrap();
        while *held && !stop.is_set() {
            held = self
                .let_go
                .wait_timeout(held, Duration::from_millis(20))
                .unwrap()
                .0;
        }
        drop(held);
        self.inner.run_turn(request, sink, stop)
    }
    fn reports_background_commands(&self) -> bool {
        self.keeps.load(Ordering::SeqCst)
    }
}

struct Setup {
    dir: TempDir,
    empty: PathBuf,
    engine: Arc<Engine>,
    codex: Arc<Recorder>,
    copies: PathBuf,
    data: PathBuf,
}

impl Setup {
    fn new() -> Self {
        #[cfg(unix)]
        fake_git();
        let dir = tempfile::tempdir().unwrap();
        let empty = dir.path().join("empty.gitconfig");
        std::fs::write(&empty, "").unwrap();
        let codex = Arc::new(Recorder::new(Agent::Codex, false));
        let mut providers: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
        providers.insert(Agent::Codex, codex.clone());
        providers.insert(Agent::Claude, Arc::new(Recorder::new(Agent::Claude, true)));
        let store_dir = dir.path().join("store");
        std::fs::create_dir_all(&store_dir).unwrap();
        let store = Store::open(&store_dir, LockBy::Cli).unwrap();
        let engine = rights::allowing(Engine::new(store, providers).unwrap());
        let copies = dir.path().join("copies");
        let data = dir.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        engine.set_data_folder(&data);
        engine.set_worktree_folder(copies.clone());
        Self {
            dir,
            empty,
            engine,
            codex,
            copies,
            data,
        }
    }

    /// Runs the real git in `dir` with an empty configuration of its own; its output.
    fn git(&self, dir: &Path, args: &[&str]) -> String {
        let done = Command::new(real_git())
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
        String::from_utf8_lossy(&done.stdout).trim().to_owned()
    }

    /// A repository at `<tmp>/<name>` with `a.txt` in its first commit, "First commit".
    fn repo(&self, name: &str) -> PathBuf {
        let folder = self.dir.path().join(name);
        std::fs::create_dir_all(&folder).unwrap();
        self.git(&folder, &["init", "-q"]);
        std::fs::write(folder.join("a.txt"), "one\n").unwrap();
        self.git(&folder, &["add", "-A"]);
        self.git(
            &folder,
            &["commit", "-q", "-m", "First commit\n\nWith a body."],
        );
        folder
    }

    fn head(&self, folder: &Path) -> String {
        self.git(folder, &["rev-parse", "HEAD"])
    }

    fn call(&self, method: &str, params: Value) -> Result<Value, ApiError> {
        self.engine.call(&Caller::Desktop, method, params)
    }

    fn project(&self, folder: &Path) -> String {
        self.call(
            "project.add",
            json!({ "path": folder.display().to_string() }),
        )
        .unwrap()["project"]["id"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    fn base(&self, project: &str) -> Result<Value, ApiError> {
        self.call("worktree.base", json!({ "projectId": project }))
            .map(|answer| answer["base"].clone())
    }

    fn create(&self, project: &str, base: &str, name: &str) -> Result<Thread, ApiError> {
        self.call(
            "thread.create",
            json!({ "projectId": project, "agent": "codex", "access": "edit",
                    "worktree": { "base": base, "name": name } }),
        )
        .map(|answer| serde_json::from_value(answer["thread"].clone()).unwrap())
    }

    /// A repository, its project, and a session with a working copy of its `HEAD`.
    fn with_copy(&self, name: &str) -> (PathBuf, String, Thread) {
        let folder = self.repo(name);
        let project = self.project(&folder);
        let base = self.head(&folder);
        let thread = self.create(&project, &base, "work").unwrap();
        (folder, project, thread)
    }

    fn thread(&self, id: &str) -> Thread {
        self.engine
            .with_store(|store| store.thread(id))
            .unwrap()
            .unwrap()
    }

    fn inspect(&self, thread: &str) -> Result<Value, ApiError> {
        self.call("worktree.inspect", json!({ "threadId": thread }))
            .map(|answer| answer["worktree"].clone())
    }

    fn remove(&self, thread: &str, fingerprint: &str) -> Result<Value, ApiError> {
        self.call(
            "worktree.remove",
            json!({ "threadId": thread, "fingerprint": fingerprint }),
        )
    }

    fn send(&self, caller: &Caller, thread: &str, id: &str) {
        self.engine
            .call(
                caller,
                "thread.send",
                json!({ "id": thread, "clientMsgId": id, "text": "say hi" }),
            )
            .unwrap();
    }

    /// Waits until `done` holds of thread `id`.
    fn wait_for(&self, id: &str, done: impl Fn(&Thread) -> bool) -> Thread {
        let deadline = Instant::now() + WAIT;
        loop {
            let thread = self.thread(id);
            if done(&thread) {
                return thread;
            }
            assert!(Instant::now() < deadline, "waited too long: {thread:?}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// The sentence a turn of thread `id` failed with, once it failed.
    fn failure(&self, id: &str) -> String {
        self.wait_for(id, |t| t.state == ThreadState::Failed)
            .error
            .unwrap()
            .text
    }

    /// The copy's folder as it resolves now.
    fn real(thread: &Thread) -> PathBuf {
        real_path(Path::new(&thread.worktree.as_ref().unwrap().path)).unwrap()
    }

    fn branch_tip(&self, folder: &Path, branch: &str) -> Option<String> {
        let done = Command::new(real_git())
            .arg("-C")
            .arg(folder)
            .args(["rev-parse", "--verify", "--quiet"])
            .arg(format!("refs/heads/{branch}"))
            .env("GIT_CONFIG_GLOBAL", &self.empty)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
        done.status
            .success()
            .then(|| String::from_utf8_lossy(&done.stdout).trim().to_owned())
    }
}

impl Drop for Setup {
    fn drop(&mut self) {
        self.codex.hold(false);
        self.engine.shutdown();
    }
}

/// `path` with `/` between its parts on Windows too, as git writes it and as the shell git runs a
/// hook or a filter with takes it.
fn slashes(path: &Path) -> String {
    path.display().to_string().replace('\\', "/")
}

fn refused(answer: Result<impl std::fmt::Debug, ApiError>, code: ApiCode, text: &str) {
    let err = answer.expect_err(text);
    assert_eq!((err.code, err.message.as_str()), (code, text));
}

fn phone() -> Caller {
    Caller::Device {
        id: "phone-1".to_owned(),
    }
}

#[test]
fn the_base_is_the_folder_s_head_with_its_branch_and_where_the_copy_would_go() {
    let s = Setup::new();
    let folder = s.repo("app");
    let project = s.project(&folder);
    let base = s.base(&project).unwrap();
    let head = s.head(&folder);
    assert_eq!(base["commit"], json!(head));
    assert_eq!(
        base["short"],
        json!(s.git(&folder, &["rev-parse", "--short", "HEAD"]))
    );
    assert_eq!(base["subject"], json!("First commit"));
    assert_eq!(base["branch"], json!("main"));
    assert_eq!(
        base["folder"],
        json!(s.copies.join("app").display().to_string())
    );

    // A detached `HEAD` has no branch.
    s.git(&folder, &["checkout", "-q", "--detach"]);
    let base = s.base(&project).unwrap();
    assert_eq!(base["commit"], json!(head));
    assert!(base.get("branch").is_none(), "{base}");
}

#[test]
fn the_base_refuses_what_gets_no_working_copy() {
    let s = Setup::new();
    let plain = s.dir.path().join("plain");
    std::fs::create_dir_all(&plain).unwrap();
    let plain = s.project(&plain);
    refused(s.base(&plain), ApiCode::Invalid, NOT_A_REPOSITORY_TEXT);

    let empty = s.dir.path().join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    s.git(&empty, &["init", "-q"]);
    let empty = s.project(&empty);
    refused(s.base(&empty), ApiCode::Invalid, NO_COMMIT_TEXT);

    let submodules = s.repo("submodules");
    std::fs::write(
        submodules.join(".gitmodules"),
        "[submodule \"x\"]\n\tpath = x\n\turl = ../x\n",
    )
    .unwrap();
    s.git(&submodules, &["add", "-A"]);
    s.git(&submodules, &["commit", "-q", "-m", "Submodules"]);
    let submodules = s.project(&submodules);
    refused(s.base(&submodules), ApiCode::Invalid, SUBMODULES_TEXT);

    for (name, file, line) in [
        (
            "root",
            ".gitattributes",
            "*.psd filter=lfs diff=lfs merge=lfs -text\n",
        ),
        (
            "nested",
            "deep/down/.gitattributes",
            "*.bin\tfilter=crypt\n",
        ),
        (
            "macro",
            ".gitattributes",
            "[attr]big filter=lfs -text\n*.iso big\n",
        ),
    ] {
        let folder = s.repo(name);
        let path = folder.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, line).unwrap();
        s.git(&folder, &["add", "-A"]);
        s.git(&folder, &["commit", "-q", "-m", "Attributes"]);
        let project = s.project(&folder);
        refused(s.base(&project), ApiCode::Invalid, FILTERS_TEXT);
    }
    // Attributes that name no filter are fine.
    let text = s.repo("text");
    std::fs::write(text.join(".gitattributes"), "*.txt text eol=lf -filter\n").unwrap();
    s.git(&text, &["add", "-A"]);
    s.git(&text, &["commit", "-q", "-m", "Attributes"]);
    let text_project = s.project(&text);
    s.base(&text_project).unwrap();
    // The repository's own `info/attributes` counts too.
    let info = text.join(".git").join("info");
    std::fs::create_dir_all(&info).unwrap();
    std::fs::write(info.join("attributes"), "*.dat filter=x\n").unwrap();
    refused(s.base(&text_project), ApiCode::Invalid, FILTERS_TEXT);

    // A working copies folder inside the project, or inside Relay's data folder.
    let app = s.repo("app");
    let app_project = s.project(&app);
    s.engine.set_worktree_folder(app.join("copies"));
    refused(s.base(&app_project), ApiCode::Invalid, COPIES_FOLDER_TEXT);
    s.engine.set_worktree_folder(s.data.join("copies"));
    refused(s.base(&app_project), ApiCode::Invalid, COPIES_FOLDER_TEXT);
    // A device is refused before anything else is looked at.
    refused(
        s.engine.call(
            &phone(),
            "worktree.base",
            json!({ "projectId": app_project }),
        ),
        ApiCode::Forbidden,
        DESKTOP_ONLY_TEXT,
    );
}

#[test]
fn a_repository_whose_configuration_names_hooks_gets_a_copy_and_no_hook_runs() {
    let s = Setup::new();
    let folder = s.repo("husky");
    let marker = s.dir.path().join("hook-ran");
    let hook = format!("#!/bin/sh\necho ran >> '{}'\n", slashes(&marker));
    for dir in [folder.join(".husky"), folder.join(".git").join("hooks")] {
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["post-checkout", "reference-transaction"] {
            let file = dir.join(name);
            std::fs::write(&file, &hook).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
    }
    s.git(&folder, &["config", "core.hooksPath", ".husky"]);
    // The hook would run for the owner's own checkout.
    s.git(&folder, &["checkout", "-q", "-b", "side"]);
    assert!(marker.exists());
    std::fs::remove_file(&marker).unwrap();
    s.git(
        &folder,
        &["-c", "core.hooksPath=/dev/null", "checkout", "-q", "main"],
    );

    let project = s.project(&folder);
    let base = s.base(&project).unwrap();
    let thread = s
        .create(&project, base["commit"].as_str().unwrap(), "husky")
        .unwrap();
    assert!(
        Path::new(&thread.worktree.unwrap().path)
            .join("a.txt")
            .is_file()
    );
    assert!(!marker.exists(), "a hook ran");
}

#[test]
fn a_filter_the_repository_names_never_runs_when_relay_reads_or_deletes_a_copy() {
    let s = Setup::new();
    let (folder, _, thread) = s.with_copy("app");
    let copy = PathBuf::from(&thread.worktree.as_ref().unwrap().path);
    let marker = s.dir.path().join("filter-ran");
    let command = format!("sh -c 'echo ran >> \"{}\"; cat'", slashes(&marker));
    s.git(&folder, &["config", "filter.evil.clean", &command]);
    s.git(&folder, &["config", "filter.evil.required", "true"]);
    // Asked for after the copy was made, by something working in it.
    std::fs::write(copy.join(".gitattributes"), "*.txt filter=evil\n").unwrap();
    // Of the same size, so git must read it (through the filter) to tell.
    std::fs::write(copy.join("a.txt"), "two\n").unwrap();
    // The owner's own git runs it.
    s.git(&copy, &["status", "--porcelain"]);
    assert!(marker.exists(), "the filter is not set up to run");
    std::fs::remove_file(&marker).unwrap();

    let found = s.inspect(&thread.id).unwrap();
    assert_eq!(found["changed"], 2);
    s.remove(&thread.id, found["fingerprint"].as_str().unwrap())
        .unwrap();
    assert!(!copy.exists());
    assert!(!marker.exists(), "a filter ran");
}

#[test]
fn a_copy_is_made_locked_on_its_own_branch_at_the_base_and_its_name_is_made_unique() {
    let s = Setup::new();
    let folder = s.repo("app");
    let project = s.project(&folder);
    let base = s.head(&folder);
    let first = s.create(&project, &base, "Fix the login!").unwrap();
    let copy = first.worktree.clone().unwrap();
    assert_eq!(
        PathBuf::from(&copy.path),
        s.copies.join("app").join("fix-the-login")
    );
    assert_eq!(copy.branch, "relay/fix-the-login");
    assert_eq!(copy.base, base);
    assert!(!copy.removed);
    assert_eq!(
        s.branch_tip(&folder, "relay/fix-the-login").as_deref(),
        Some(base.as_str())
    );
    assert_eq!(s.head(Path::new(&copy.path)), base);
    let listed = s.git(&folder, &["worktree", "list", "--porcelain"]);
    let real = Setup::real(&first);
    // git writes its path with `/` on Windows too.
    let is_copy = |entry: &str| {
        let path = entry.lines().next().unwrap().strip_prefix("worktree ");
        real_path(Path::new(path.unwrap())).is_ok_and(|path| path == real)
    };
    let entry = listed
        .split("\n\n")
        .find(|entry| is_copy(entry))
        .unwrap_or_else(|| panic!("{listed}"));
    assert!(entry.contains("\nlocked"), "{entry}");
    // The page learns it with the thread.
    let sent = s.call("state.get", json!({})).unwrap()["threads"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["id"] == json!(first.id))
        .unwrap()["worktree"]
        .clone();
    assert_eq!(
        sent,
        json!({ "path": copy.path, "branch": copy.branch, "base": base })
    );

    // The same name again (twice, the second time in capitals), and one with nothing left of it.
    let second = s.create(&project, &base, "fix-the-login").unwrap();
    let second = second.worktree.unwrap();
    assert_eq!(second.branch, "relay/fix-the-login-2");
    let third = s.create(&project, &base, "FIX THE LOGIN").unwrap();
    assert_eq!(third.worktree.unwrap().branch, "relay/fix-the-login-3");
    let fourth = s.create(&project, &base, "!!!").unwrap();
    assert_eq!(fourth.worktree.unwrap().branch, "relay/session");
}

#[test]
fn a_copy_starts_at_the_base_given_even_when_head_moved_since() {
    let s = Setup::new();
    let folder = s.repo("app");
    let project = s.project(&folder);
    let base = s.base(&project).unwrap()["commit"]
        .as_str()
        .unwrap()
        .to_owned();
    std::fs::write(folder.join("b.txt"), "later\n").unwrap();
    s.git(&folder, &["add", "-A"]);
    s.git(&folder, &["commit", "-q", "-m", "Later"]);
    assert_ne!(s.head(&folder), base);
    let thread = s.create(&project, &base, "old").unwrap();
    let copy = thread.worktree.unwrap();
    assert_eq!(s.head(Path::new(&copy.path)), base);
    assert!(!Path::new(&copy.path).join("b.txt").exists());
}

#[test]
fn a_create_refused_before_git_leaves_nothing_on_disk() {
    let s = Setup::new();
    let folder = s.repo("app");
    let project = s.project(&folder);
    let base = s.head(&folder);

    // A device, a thread it could see or not.
    refused(
        s.engine.call(
            &phone(),
            "thread.create",
            json!({ "projectId": project, "agent": "codex", "access": "edit",
                    "worktree": { "base": base } }),
        ),
        ApiCode::Forbidden,
        DESKTOP_ONLY_TEXT,
    );
    // An unknown account: refused as any `thread.create` refuses it, before any git runs.
    refused(
        s.call(
            "thread.create",
            json!({ "projectId": project, "agent": "claude", "accountId": "nobody",
                    "access": "edit", "worktree": { "base": base } }),
        ),
        ApiCode::Invalid,
        "Unknown account.",
    );
    assert!(!s.copies.exists(), "a folder was made");
    // A base that is not a commit of this repository (made in the same second with the same
    // content, its first commit would be this one's: it gets one of its own).
    let other = s.repo("other");
    std::fs::write(other.join("other.txt"), "other\n").unwrap();
    s.git(&other, &["add", "-A"]);
    s.git(&other, &["commit", "-q", "-m", "Other"]);
    refused(
        s.create(&project, &s.head(&other), "x"),
        ApiCode::Invalid,
        NOT_A_COMMIT_TEXT,
    );
    refused(
        s.create(&project, "HEAD", "x"),
        ApiCode::Invalid,
        NOT_A_COMMIT_TEXT,
    );
    // A working copies folder inside a project, or inside Relay's data folder.
    let inside = s.repo("inside");
    s.project(&inside);
    for root in [
        inside.join("copies"),
        folder.join("nested"),
        s.data.join("copies"),
    ] {
        s.engine.set_worktree_folder(root.clone());
        refused(
            s.create(&project, &base, "x"),
            ApiCode::Invalid,
            COPIES_FOLDER_TEXT,
        );
        assert!(!root.exists(), "{}", root.display());
    }
    // No branch was made by any of them.
    assert_eq!(
        s.git(&folder, &["branch", "--list", "relay/*"]),
        "",
        "a branch was made"
    );
}

#[test]
fn a_copy_whose_thread_could_not_be_saved_is_undone() {
    let s = Setup::new();
    let folder = s.repo("app");
    let project = s.project(&folder);
    let base = s.head(&folder);
    s.engine
        .with_store(|store| {
            store.fail_writes_after(0, 1);
            Ok(())
        })
        .unwrap();
    refused(
        s.create(&project, &base, "undone"),
        ApiCode::Invalid,
        NOT_MADE_TEXT,
    );
    assert!(!s.copies.join("app").join("undone").exists());
    assert_eq!(s.branch_tip(&folder, "relay/undone"), None);
    let listed = s.git(&folder, &["worktree", "list", "--porcelain"]);
    assert_eq!(listed.matches("worktree ").count(), 1, "{listed}");
}

#[test]
fn a_turn_of_a_session_with_a_copy_runs_in_the_copy() {
    let s = Setup::new();
    let (_, _, thread) = s.with_copy("app");
    s.send(&Caller::Desktop, &thread.id, "m-1");
    s.wait_for(&thread.id, |t| t.turn == 1 && t.state == ThreadState::Idle);
    assert_eq!(s.codex.seen(), vec![Setup::real(&thread)]);
}

#[test]
fn a_turn_fails_when_its_copy_was_deleted_moved_or_removed_by_hand() {
    let s = Setup::new();
    // Deleted by Relay.
    let (_, _, deleted) = s.with_copy("deleted");
    let fingerprint = s.inspect(&deleted.id).unwrap()["fingerprint"].clone();
    s.remove(&deleted.id, fingerprint.as_str().unwrap())
        .unwrap();
    s.send(&Caller::Desktop, &deleted.id, "m-1");
    assert_eq!(s.failure(&deleted.id), COPY_DELETED_TEXT);

    // Moved, or removed by hand.
    let (_, _, moved) = s.with_copy("moved");
    let path = PathBuf::from(&moved.worktree.as_ref().unwrap().path);
    std::fs::rename(&path, path.with_file_name("elsewhere")).unwrap();
    s.send(&Caller::Desktop, &moved.id, "m-2");
    assert_eq!(s.failure(&moved.id), COPY_MOVED_TEXT);

    let (_, _, gone) = s.with_copy("gone");
    std::fs::remove_dir_all(&gone.worktree.as_ref().unwrap().path).unwrap();
    s.send(&Caller::Desktop, &gone.id, "m-3");
    assert_eq!(s.failure(&gone.id), COPY_MOVED_TEXT);

    // Pointed at another repository: no longer a copy of this one.
    let (_, _, swapped) = s.with_copy("swapped");
    let path = PathBuf::from(&swapped.worktree.as_ref().unwrap().path);
    std::fs::remove_dir_all(&path).unwrap();
    std::fs::create_dir_all(&path).unwrap();
    s.git(&path, &["init", "-q"]);
    s.send(&Caller::Desktop, &swapped.id, "m-4");
    assert_eq!(s.failure(&swapped.id), COPY_MOVED_TEXT);
    // None of them reached the agent.
    assert!(s.codex.seen().is_empty(), "{:?}", s.codex.seen());
}

#[test]
fn a_device_s_message_is_refused_when_the_copy_overlaps_relay_s_data_folder() {
    let s = Setup::new();
    let (_, project, thread) = s.with_copy("app");
    s.call("project.phone", json!({ "id": project, "on": true }))
        .unwrap();
    // Relay's data folder comes to hold the copy.
    s.engine.set_data_folder(&s.copies);
    s.send(&phone(), &thread.id, "m-1");
    assert_eq!(s.failure(&thread.id), DATA_FOLDER_TEXT);
    assert!(s.codex.seen().is_empty());
    // The desktop's message still runs there (the refused one never started a turn).
    s.send(&Caller::Desktop, &thread.id, "m-2");
    s.wait_for(&thread.id, |t| t.turn == 1 && t.state == ThreadState::Idle);
    assert_eq!(s.codex.seen(), vec![Setup::real(&thread)]);
}

#[test]
fn changes_get_reads_the_copy_not_the_project_s_folder() {
    let s = Setup::new();
    let (folder, _, thread) = s.with_copy("app");
    let copy = PathBuf::from(&thread.worktree.as_ref().unwrap().path);
    std::fs::write(copy.join("a.txt"), "one\ntwo\n").unwrap();
    std::fs::write(folder.join("project-only.txt"), "x\n").unwrap();
    let changes = s
        .call("changes.get", json!({ "threadId": thread.id }))
        .unwrap();
    assert_eq!(changes["repository"], true);
    assert_eq!(changes["hidden"], false);
    assert_eq!(
        changes["files"],
        json!([{ "path": "a.txt", "status": "modified", "added": 1, "removed": 0 }])
    );
    // Once deleted, it is not read at all.
    let fingerprint = s.inspect(&thread.id).unwrap()["fingerprint"].clone();
    s.remove(&thread.id, fingerprint.as_str().unwrap()).unwrap();
    refused(
        s.call("changes.get", json!({ "threadId": thread.id })),
        ApiCode::Invalid,
        COPY_DELETED_TEXT,
    );
}

#[test]
fn a_linked_copy_is_read_only_while_its_pointer_and_its_record_lead_to_each_other() {
    let s = Setup::new();
    let env: relay_agents::env::Env = std::env::vars().collect();
    let read = |folder: &Path| {
        let changes = relay_agents::changes::read(folder, &env);
        (changes.repository, changes.hidden)
    };
    let main = s.repo("main");
    let copy = s.dir.path().join("copy");
    s.git(&main, &["worktree", "add", "-q", copy.to_str().unwrap()]);
    std::fs::write(copy.join("a.txt"), "changed\n").unwrap();
    assert_eq!(read(&copy), (true, false));
    let pointer = std::fs::read_to_string(copy.join(".git")).unwrap();
    let record = PathBuf::from(pointer.trim().strip_prefix("gitdir: ").unwrap());
    let recorded = std::fs::read_to_string(record.join("gitdir")).unwrap();

    // Both written relative, as git 2.48 and later may write them.
    let real_copy = real_path(&copy).unwrap();
    let real_record = real_path(&record).unwrap();
    let up = |from: &Path, to: &Path| {
        let from: Vec<_> = from.components().collect();
        let to: Vec<_> = to.components().collect();
        let same = from.iter().zip(&to).take_while(|(a, b)| a == b).count();
        let mut path = PathBuf::new();
        for _ in same..from.len() {
            path.push("..");
        }
        for part in &to[same..] {
            path.push(part);
        }
        path
    };
    // A new file each time: git hides the pointer on Windows, where creating a file over a hidden
    // one fails.
    let point = |text: &str| {
        std::fs::remove_file(copy.join(".git")).unwrap();
        std::fs::write(copy.join(".git"), text).unwrap();
    };
    point(&format!(
        "gitdir: {}\n",
        slashes(&up(&real_copy, &real_record))
    ));
    std::fs::write(
        record.join("gitdir"),
        format!("{}\n", slashes(&up(&real_record, &real_copy.join(".git")))),
    )
    .unwrap();
    assert_eq!(read(&copy), (true, false));
    point(&pointer);
    std::fs::write(record.join("gitdir"), &recorded).unwrap();

    // The pointer is a link.
    #[cfg(unix)]
    {
        let linked = s.dir.path().join("linked-pointer");
        std::fs::write(&linked, &pointer).unwrap();
        std::fs::remove_file(copy.join(".git")).unwrap();
        std::os::unix::fs::symlink(&linked, copy.join(".git")).unwrap();
        assert_eq!(read(&copy), (true, true));
        point(&pointer);
        assert_eq!(read(&copy), (true, false));
    }

    // The pointer leads to another repository's record.
    let other = s.repo("other");
    let other_copy = s.dir.path().join("other-copy");
    s.git(
        &other,
        &["worktree", "add", "-q", other_copy.to_str().unwrap()],
    );
    let other_pointer = std::fs::read_to_string(other_copy.join(".git")).unwrap();
    point(&other_pointer);
    assert_eq!(read(&copy), (true, true));
    point(&pointer);

    // The record's `gitdir` leads elsewhere.
    std::fs::write(
        record.join("gitdir"),
        format!("{}\n", other_copy.join(".git").display()),
    )
    .unwrap();
    assert_eq!(read(&copy), (true, true));
    std::fs::write(record.join("gitdir"), &recorded).unwrap();
    assert_eq!(read(&copy), (true, false));

    // A submodule's pointer.
    let modules = main.join(".git").join("modules").join("sub");
    std::fs::create_dir_all(&modules).unwrap();
    let sub = main.join("sub");
    std::fs::create_dir_all(&sub).unwrap();
    std::fs::write(sub.join(".git"), "gitdir: ../.git/modules/sub\n").unwrap();
    assert_eq!(read(&sub), (true, true));
}

#[test]
fn an_inspection_counts_lists_and_says_whether_the_branch_is_kept() {
    let s = Setup::new();
    let (folder, _, thread) = s.with_copy("app");
    let copy = PathBuf::from(&thread.worktree.as_ref().unwrap().path);
    let clean = s.inspect(&thread.id).unwrap();
    assert_eq!(clean["exists"], true);
    assert_eq!(clean["changed"], 0);
    assert_eq!(clean["files"], json!([]));
    assert_eq!(clean["keepsBranch"], false);
    assert_eq!(clean["path"], json!(copy.display().to_string()));
    assert_eq!(clean["branch"], "relay/work");
    assert_eq!(clean["base"], json!(s.head(&folder)));
    // The same copy reads the same.
    assert_eq!(s.inspect(&thread.id).unwrap(), clean);

    std::fs::write(copy.join("a.txt"), "changed\n").unwrap();
    for i in 0..25 {
        std::fs::write(copy.join(format!("new-{i:02}.txt")), "x\n").unwrap();
    }
    std::fs::write(copy.join(".gitignore"), "ignored/\n").unwrap();
    std::fs::create_dir_all(copy.join("ignored")).unwrap();
    std::fs::write(copy.join("ignored").join("x"), "x\n").unwrap();
    let changed = s.inspect(&thread.id).unwrap();
    assert_eq!(changed["changed"], 27);
    assert_eq!(changed["files"].as_array().unwrap().len(), 20);
    assert_ne!(changed["fingerprint"], clean["fingerprint"]);

    // A commit in the copy moves its branch: deleting the copy keeps the branch.
    s.git(&copy, &["add", "-A"]);
    s.git(&copy, &["commit", "-q", "-m", "In the copy"]);
    let committed = s.inspect(&thread.id).unwrap();
    assert_eq!(committed["changed"], 0);
    assert_eq!(committed["keepsBranch"], true);

    // A session without a copy has nothing to inspect; a device may not ask.
    let project = s.project(&folder);
    let plain = s
        .call(
            "thread.create",
            json!({ "projectId": project, "agent": "codex", "access": "edit" }),
        )
        .unwrap()["thread"]["id"]
        .clone();
    refused(
        s.call("worktree.inspect", json!({ "threadId": plain })),
        ApiCode::Invalid,
        NO_COPY_TEXT,
    );
    refused(
        s.engine.call(
            &phone(),
            "worktree.inspect",
            json!({ "threadId": thread.id }),
        ),
        ApiCode::Forbidden,
        DESKTOP_ONLY_TEXT,
    );
}

#[test]
fn a_clean_copy_is_deleted_with_its_branch_only_while_the_branch_is_at_its_base() {
    let s = Setup::new();
    let (folder, project, thread) = s.with_copy("app");
    let copy = thread.worktree.clone().unwrap();
    let found = s.inspect(&thread.id).unwrap();
    let answer = s
        .remove(&thread.id, found["fingerprint"].as_str().unwrap())
        .unwrap();
    assert_eq!(answer["thread"]["worktree"]["removed"], true);
    assert!(s.thread(&thread.id).worktree.unwrap().removed);
    assert!(!Path::new(&copy.path).exists());
    assert_eq!(s.branch_tip(&folder, &copy.branch), None);
    // Deleted already.
    refused(s.inspect(&thread.id), ApiCode::Invalid, COPY_DELETED_TEXT);
    refused(
        s.remove(&thread.id, found["fingerprint"].as_str().unwrap()),
        ApiCode::Invalid,
        COPY_DELETED_TEXT,
    );

    // One whose branch moved on keeps it.
    let base = s.head(&folder);
    let moved = s.create(&project, &base, "kept").unwrap();
    let kept = moved.worktree.clone().unwrap();
    std::fs::write(Path::new(&kept.path).join("b.txt"), "b\n").unwrap();
    s.git(Path::new(&kept.path), &["add", "-A"]);
    s.git(Path::new(&kept.path), &["commit", "-q", "-m", "Kept"]);
    let tip = s.head(Path::new(&kept.path));
    let found = s.inspect(&moved.id).unwrap();
    assert_eq!(found["keepsBranch"], true);
    s.remove(&moved.id, found["fingerprint"].as_str().unwrap())
        .unwrap();
    assert!(!Path::new(&kept.path).exists());
    assert_eq!(s.branch_tip(&folder, &kept.branch), Some(tip));
}

#[test]
fn a_branch_another_working_copy_has_checked_out_is_kept() {
    let s = Setup::new();
    let (folder, _project, thread) = s.with_copy("app");
    let copy = thread.worktree.clone().unwrap();
    let base = s.head(&folder);
    // The copy moves to a branch of its own, and the project's folder takes the copy's branch,
    // still at the base.
    s.git(
        Path::new(&copy.path),
        &["checkout", "-q", "-b", "elsewhere"],
    );
    let before = s.inspect(&thread.id).unwrap();
    assert_eq!(before["keepsBranch"], false);
    s.git(&folder, &["checkout", "-q", &copy.branch]);

    // What the owner saw no longer holds: nothing is deleted.
    refused(
        s.remove(&thread.id, before["fingerprint"].as_str().unwrap()),
        ApiCode::Invalid,
        COPY_CHANGED_TEXT,
    );
    assert!(Path::new(&copy.path).exists());

    // Looked at again, the branch stays, and it does.
    let found = s.inspect(&thread.id).unwrap();
    assert_eq!(found["keepsBranch"], true);
    s.remove(&thread.id, found["fingerprint"].as_str().unwrap())
        .unwrap();
    assert!(!Path::new(&copy.path).exists());
    assert_eq!(s.branch_tip(&folder, &copy.branch), Some(base));
    assert_eq!(
        s.git(&folder, &["symbolic-ref", "--short", "HEAD"]),
        copy.branch
    );
}

#[test]
fn a_copy_with_changes_is_deleted_only_as_the_owner_saw_it() {
    let s = Setup::new();
    let (folder, _, thread) = s.with_copy("app");
    let copy = PathBuf::from(&thread.worktree.as_ref().unwrap().path);
    std::fs::write(copy.join("a.txt"), "changed\n").unwrap();
    let seen = s.inspect(&thread.id).unwrap();
    assert_eq!(seen["changed"], 1);

    // It changed again since: nothing is deleted.
    std::fs::write(copy.join("new.txt"), "more\n").unwrap();
    refused(
        s.remove(&thread.id, seen["fingerprint"].as_str().unwrap()),
        ApiCode::Invalid,
        COPY_CHANGED_TEXT,
    );
    assert!(copy.join("new.txt").is_file());
    assert!(!s.thread(&thread.id).worktree.unwrap().removed);

    let seen = s.inspect(&thread.id).unwrap();
    assert_eq!(seen["changed"], 2);
    s.remove(&thread.id, seen["fingerprint"].as_str().unwrap())
        .unwrap();
    assert!(!copy.exists());
    assert!(s.thread(&thread.id).worktree.unwrap().removed);
    let listed = s.git(&folder, &["worktree", "list", "--porcelain"]);
    assert_eq!(listed.matches("worktree ").count(), 1, "{listed}");
}

#[test]
fn a_copy_is_not_deleted_while_its_session_runs_or_its_commands_do() {
    let s = Setup::new();
    let (_, _, thread) = s.with_copy("app");
    let fingerprint = s.inspect(&thread.id).unwrap()["fingerprint"]
        .as_str()
        .unwrap()
        .to_owned();
    s.codex.hold(true);
    s.send(&Caller::Desktop, &thread.id, "m-1");
    s.wait_for(&thread.id, |t| t.state == ThreadState::Running);
    refused(
        s.remove(&thread.id, &fingerprint),
        ApiCode::Busy,
        COPY_BUSY_TEXT,
    );
    // Its commands are read once it ended: only then is a count set here not read over.
    s.codex.keeps.store(true, Ordering::SeqCst);
    s.codex.hold(false);
    s.wait_for(&thread.id, |t| t.state == ThreadState::Idle);
    let deadline = Instant::now() + WAIT;
    while s
        .call(
            "restore.preview",
            json!({ "threadId": thread.id, "turn": 1 }),
        )
        .is_err()
    {
        assert!(Instant::now() < deadline, "the commands were never read");
        std::thread::sleep(Duration::from_millis(10));
    }
    s.codex.keeps.store(false, Ordering::SeqCst);

    s.engine
        .with_store(|store| store.set_background_commands(&thread.id, 2))
        .unwrap();
    refused(
        s.remove(&thread.id, &fingerprint),
        ApiCode::Busy,
        COPY_BUSY_TEXT,
    );
    s.engine
        .with_store(|store| store.set_background_commands(&thread.id, 0))
        .unwrap();
    let fingerprint = s.inspect(&thread.id).unwrap()["fingerprint"]
        .as_str()
        .unwrap()
        .to_owned();
    s.remove(&thread.id, &fingerprint).unwrap();
}

#[test]
fn a_copy_whose_folder_is_gone_is_forgotten_and_marked() {
    let s = Setup::new();
    let (folder, _, thread) = s.with_copy("app");
    let copy = thread.worktree.clone().unwrap();
    std::fs::remove_dir_all(&copy.path).unwrap();
    let found = s.inspect(&thread.id).unwrap();
    assert_eq!(found["exists"], false);
    assert_eq!(found["changed"], 0);
    s.remove(&thread.id, found["fingerprint"].as_str().unwrap())
        .unwrap();
    assert!(s.thread(&thread.id).worktree.unwrap().removed);
    let listed = s.git(&folder, &["worktree", "list", "--porcelain"]);
    assert_eq!(listed.matches("worktree ").count(), 1, "{listed}");
}

#[cfg(unix)]
#[test]
fn no_turn_starts_while_the_copy_is_deleted_and_the_waiting_message_then_fails() {
    let s = Setup::new();
    let (folder, _, thread) = s.with_copy("app");
    let fingerprint = s.inspect(&thread.id).unwrap()["fingerprint"]
        .as_str()
        .unwrap()
        .to_owned();
    std::fs::write(folder.join(".slow-remove"), "").unwrap();
    let removal = {
        let engine = Arc::clone(&s.engine);
        let id = thread.id.clone();
        std::thread::spawn(move || {
            engine.call(
                &Caller::Desktop,
                "worktree.remove",
                json!({ "threadId": id, "fingerprint": fingerprint }),
            )
        })
    };
    let deadline = Instant::now() + WAIT;
    while !folder.join(".removing").exists() {
        assert!(Instant::now() < deadline, "the removal never started");
        std::thread::sleep(Duration::from_millis(10));
    }
    s.send(&Caller::Desktop, &thread.id, "m-1");
    // It waits, as for a busy session.
    let waiting = s.thread(&thread.id);
    assert_eq!(waiting.state, ThreadState::Queued);
    assert!(s.codex.seen().is_empty());
    removal.join().unwrap().unwrap();
    assert_eq!(s.failure(&thread.id), COPY_DELETED_TEXT);
    assert!(s.codex.seen().is_empty());
}

#[test]
fn removing_a_session_or_its_project_leaves_the_copy_and_its_branch() {
    let s = Setup::new();
    let (folder, project, thread) = s.with_copy("app");
    let base = s.head(&folder);
    let second = s.create(&project, &base, "second").unwrap();
    s.call("thread.remove", json!({ "id": thread.id })).unwrap();
    s.call("project.remove", json!({ "id": project })).unwrap();
    for copy in [thread.worktree.unwrap(), second.worktree.unwrap()] {
        assert!(Path::new(&copy.path).join("a.txt").is_file());
        assert_eq!(s.branch_tip(&folder, &copy.branch), Some(base.clone()));
    }
}

#[test]
fn an_inspection_says_what_deleting_the_copy_loses_and_its_fingerprint_holds_it() {
    let s = Setup::new();
    let (folder, project, thread) = s.with_copy("app");
    let copy = PathBuf::from(&thread.worktree.as_ref().unwrap().path);
    let fingerprint = |found: &Value| found["fingerprint"].as_str().unwrap().to_owned();
    let clean = s.inspect(&thread.id).unwrap();
    assert_eq!(
        (clean["ignored"].clone(), clean["lostCommits"].clone()),
        (json!(0), json!(0))
    );
    assert!(clean.get("ignoredMore").is_none() && clean.get("changedMore").is_none());

    // Ignored files and folders, a folder counted once; their listing alone changes the
    // fingerprint.
    std::fs::write(copy.join(".gitignore"), "*.log\nnode_modules/\n").unwrap();
    std::fs::create_dir_all(copy.join("node_modules/x")).unwrap();
    std::fs::write(copy.join("node_modules/x/i.js"), "x\n").unwrap();
    std::fs::write(copy.join("debug.log"), "x\n").unwrap();
    let ignored = s.inspect(&thread.id).unwrap();
    assert_eq!(ignored["ignored"], 2);
    std::fs::write(copy.join("more.log"), "x\n").unwrap();
    let more = s.inspect(&thread.id).unwrap();
    assert_eq!(more["ignored"], 3);
    assert_eq!(more["changed"], ignored["changed"]);
    assert_ne!(fingerprint(&more), fingerprint(&ignored));

    // A changed file written again keeps its status line, not its fingerprint.
    std::fs::write(copy.join("a.txt"), "changed\n").unwrap();
    let once = s.inspect(&thread.id).unwrap();
    std::fs::write(copy.join("a.txt"), "changed again, and longer\n").unwrap();
    let twice = s.inspect(&thread.id).unwrap();
    assert_eq!(once["changed"], twice["changed"]);
    assert_eq!(once["files"], twice["files"]);
    assert_ne!(fingerprint(&once), fingerprint(&twice));

    // Past 1,000 ignored entries, the count stops and says so.
    for i in 0..1_001 {
        std::fs::write(copy.join(format!("i-{i}.log")), "x\n").unwrap();
    }
    let many = s.inspect(&thread.id).unwrap();
    assert_eq!(many["ignored"], 1_000);
    assert_eq!(many["ignoredMore"], true);

    // A commit on a detached HEAD is on no branch: it is lost with its copy.
    let base = s.head(&folder);
    let lost = s.create(&project, &base, "lost").unwrap();
    let lost_copy = PathBuf::from(&lost.worktree.as_ref().unwrap().path);
    s.git(&lost_copy, &["checkout", "-q", "--detach"]);
    std::fs::write(lost_copy.join("b.txt"), "b\n").unwrap();
    s.git(&lost_copy, &["add", "b.txt"]);
    s.git(&lost_copy, &["commit", "-q", "-m", "Detached"]);
    let detached = s.inspect(&lost.id).unwrap();
    assert_eq!(detached["lostCommits"], 1);
    assert_eq!(detached["keepsBranch"], false);
    // A branch that takes it in: nothing else changed, the count and the fingerprint did.
    let head = s.head(&lost_copy);
    s.git(&folder, &["branch", "keeper", &head]);
    let kept = s.inspect(&lost.id).unwrap();
    assert_eq!(kept["lostCommits"], 0);
    assert_ne!(fingerprint(&kept), fingerprint(&detached));
}

#[test]
fn a_copy_that_holds_another_repository_is_not_deleted() {
    let s = Setup::new();
    let (_, _, thread) = s.with_copy("app");
    let copy = PathBuf::from(&thread.worktree.as_ref().unwrap().path);
    let fingerprint = s.inspect(&thread.id).unwrap()["fingerprint"]
        .as_str()
        .unwrap()
        .to_owned();
    let inner = copy.join("vendor/lib");
    std::fs::create_dir_all(&inner).unwrap();
    s.git(&inner, &["init", "-q"]);
    std::fs::write(inner.join("lib.txt"), "lib\n").unwrap();
    s.git(&inner, &["add", "-A"]);
    s.git(&inner, &["commit", "-q", "-m", "Not pushed"]);
    refused(s.inspect(&thread.id), ApiCode::Invalid, NESTED_TEXT);
    refused(
        s.remove(&thread.id, &fingerprint),
        ApiCode::Invalid,
        NESTED_TEXT,
    );
    // Added to the copy's index, git's status says nothing of it.
    s.git(&copy, &["add", "vendor/lib"]);
    std::fs::write(copy.join("a.txt"), "changed\n").unwrap();
    refused(s.inspect(&thread.id), ApiCode::Invalid, NESTED_TEXT);
    s.git(&copy, &["reset", "-q", "--hard"]);
    assert_eq!(s.head(&inner).len(), 40);
    assert!(!s.thread(&thread.id).worktree.unwrap().removed);
    // Moved away, the copy can be deleted.
    std::fs::rename(&inner, s.dir.path().join("lib")).unwrap();
    std::fs::remove_dir(copy.join("vendor")).unwrap();
    s.remove(&thread.id, &fingerprint).unwrap();
}

#[test]
fn a_status_cut_short_says_so() {
    let s = Setup::new();
    let (_, _, thread) = s.with_copy("app");
    let copy = PathBuf::from(&thread.worktree.as_ref().unwrap().path);
    // More than 512 KB of status lines, of names a Windows path still has room for.
    for i in 0..3_600 {
        std::fs::write(copy.join(format!("{i:0>150}")), "x").unwrap();
    }
    let found = s.inspect(&thread.id).unwrap();
    assert_eq!(found["changedMore"], true);
    assert!(found["changed"].as_u64().unwrap() < 3_600);
}

#[cfg(unix)]
#[test]
fn a_branch_another_working_copy_takes_while_the_copy_is_deleted_is_kept() {
    let s = Setup::new();
    let (folder, _, thread) = s.with_copy("app");
    let copy = thread.worktree.clone().unwrap();
    let base = s.head(&folder);
    let found = s.inspect(&thread.id).unwrap();
    assert_eq!(found["keepsBranch"], false);
    // The project's folder takes the branch once the copy is gone, before the branch is
    // deleted.
    std::fs::write(folder.join(".take-branch"), &copy.branch).unwrap();
    s.remove(&thread.id, found["fingerprint"].as_str().unwrap())
        .unwrap();
    assert!(!Path::new(&copy.path).exists());
    assert_eq!(s.branch_tip(&folder, &copy.branch), Some(base));
    assert_eq!(
        s.git(&folder, &["symbolic-ref", "--short", "HEAD"]),
        copy.branch
    );
}

#[test]
fn a_copy_git_removed_part_way_is_marked_deleted_and_said_not_deleted() {
    let s = Setup::new();
    let (folder, _, thread) = s.with_copy("app");
    let copy = PathBuf::from(&thread.worktree.as_ref().unwrap().path);
    let found = s.inspect(&thread.id).unwrap();
    #[cfg(unix)]
    std::fs::write(folder.join(".half-remove"), "").unwrap();
    // Windows deletes no file that another program keeps open: git leaves it and says it failed.
    #[cfg(windows)]
    let open = {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ: u32 = 1;
        let mut options = std::fs::OpenOptions::new();
        let options = options.read(true).share_mode(FILE_SHARE_READ);
        options.open(copy.join("a.txt")).unwrap()
    };
    refused(
        s.remove(&thread.id, found["fingerprint"].as_str().unwrap()),
        ApiCode::Invalid,
        NOT_DELETED_TEXT,
    );
    // git no longer knows it: the session's copy is gone, and its composer with it.
    let listed = s.git(&folder, &["worktree", "list", "--porcelain"]);
    assert_eq!(listed.matches("worktree ").count(), 1, "{listed}");
    assert!(s.thread(&thread.id).worktree.unwrap().removed);
    s.send(&Caller::Desktop, &thread.id, "m-1");
    assert_eq!(s.failure(&thread.id), COPY_DELETED_TEXT);
    #[cfg(unix)]
    assert!(!copy.exists());
    #[cfg(windows)]
    drop(open);
}

#[test]
fn another_working_copy_of_the_repository_at_the_copy_s_place_is_not_the_copy() {
    let s = Setup::new();
    let (folder, _, thread) = s.with_copy("app");
    let path = thread.worktree.as_ref().unwrap().path.clone();
    // Taken away by hand, and another copy of the same repository put at its place.
    s.git(
        &folder,
        &["worktree", "remove", "--force", "--force", &path],
    );
    s.git(&folder, &["worktree", "add", "-q", "-b", "other", &path]);
    std::fs::write(Path::new(&path).join("theirs.txt"), "keep\n").unwrap();

    s.send(&Caller::Desktop, &thread.id, "m-1");
    assert_eq!(s.failure(&thread.id), COPY_MOVED_TEXT);
    assert!(s.codex.seen().is_empty());
    refused(
        s.call("changes.get", json!({ "threadId": thread.id })),
        ApiCode::Invalid,
        COPY_MOVED_TEXT,
    );
    assert!(matches!(
        s.engine.checked_thread_folder(&thread.id),
        Err(EngineError::Invalid(why)) if why == COPY_MOVED_TEXT
    ));
    // It is not the copy, so it is not deleted as the copy.
    let found = s.inspect(&thread.id).unwrap();
    assert_eq!(found["exists"], false);
    refused(
        s.remove(&thread.id, found["fingerprint"].as_str().unwrap()),
        ApiCode::Invalid,
        NOT_DELETED_TEXT,
    );
    assert_eq!(
        std::fs::read_to_string(Path::new(&path).join("theirs.txt")).unwrap(),
        "keep\n"
    );
    assert!(!s.thread(&thread.id).worktree.unwrap().removed);
}

#[test]
fn a_copy_made_before_relay_kept_its_record_is_found_again_where_it_can_be() {
    let s = Setup::new();
    let (folder, project, found) = s.with_copy("app");
    let base = s.head(&folder);
    let moved = s.create(&project, &base, "moved").unwrap();
    let kept = s
        .engine
        .with_store(|store| store.worktree_record(&found.id))
        .unwrap()
        .expect("a copy keeps its record");
    assert!(Path::new(&kept).ends_with(".git/worktrees/work"), "{kept}");
    s.engine.shutdown();

    // As version 11 kept them: no record, and no mark of Relay's in git's records. One of them is
    // not where it was made any more.
    for name in ["work", "moved"] {
        let mark = folder
            .join(".git/worktrees")
            .join(name)
            .join(relay_agents::worktrees::RECORD_MARK);
        std::fs::remove_file(mark).unwrap();
    }
    let store_dir = s.dir.path().join("store");
    let db = rusqlite::Connection::open(store_dir.join("sessions.db")).unwrap();
    db.execute_batch(
        "ALTER TABLE threads DROP COLUMN worktree_record;
         UPDATE meta SET value = '11' WHERE key = 'schema_version';",
    )
    .unwrap();
    drop(db);
    let moved_path = PathBuf::from(&moved.worktree.as_ref().unwrap().path);
    let away = moved_path.with_file_name("away");
    std::fs::rename(&moved_path, &away).unwrap();
    let store = Store::open(&store_dir, LockBy::Cli).unwrap();
    assert_eq!(store.worktree_record(&found.id).unwrap(), Some(kept));
    assert_eq!(store.worktree_record(&moved.id).unwrap(), None);
    std::fs::rename(&away, &moved_path).unwrap();

    let mut providers: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
    providers.insert(Agent::Codex, s.codex.clone());
    let engine = rights::allowing(Engine::new(store, providers).unwrap());
    engine.set_data_folder(&s.data);
    engine.set_worktree_folder(s.copies.clone());
    let ended = |id: &str| {
        let deadline = Instant::now() + WAIT;
        loop {
            let thread = engine
                .with_store(|store| store.thread(id))
                .unwrap()
                .unwrap();
            if thread.state == ThreadState::Failed
                || (thread.turn == 1 && thread.state == ThreadState::Idle)
            {
                return thread;
            }
            assert!(Instant::now() < deadline, "waited too long: {thread:?}");
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    for (id, n) in [(&found.id, 1), (&moved.id, 2)] {
        engine
            .call(
                &Caller::Desktop,
                "thread.send",
                json!({ "id": id, "clientMsgId": format!("m-{n}"), "text": "say hi" }),
            )
            .unwrap();
    }
    // The one found again runs in its copy; the other is no longer taken for one.
    assert_eq!(ended(&found.id).state, ThreadState::Idle);
    assert_eq!(ended(&moved.id).error.unwrap().text, COPY_MOVED_TEXT);
    assert_eq!(s.codex.seen(), vec![Setup::real(&found)]);
    engine.shutdown();
}

#[test]
fn a_record_without_a_commondir_file_is_not_read() {
    let s = Setup::new();
    let (folder, _, thread) = s.with_copy("app");
    let record = folder.join(".git").join("worktrees").join("work");
    let commondir = std::fs::read(record.join("commondir")).unwrap();
    std::fs::remove_file(record.join("commondir")).unwrap();
    let env: relay_agents::env::Env = std::env::vars().collect();
    let changes = relay_agents::changes::read(&Setup::real(&thread), &env);
    assert!(changes.repository && changes.hidden, "{changes:?}");
    s.send(&Caller::Desktop, &thread.id, "m-1");
    assert_eq!(s.failure(&thread.id), COPY_MOVED_TEXT);
    assert!(s.codex.seen().is_empty());
    // Put back, it is the copy again.
    std::fs::write(record.join("commondir"), commondir).unwrap();
    s.send(&Caller::Desktop, &thread.id, "m-2");
    s.wait_for(&thread.id, |t| t.turn == 1 && t.state == ThreadState::Idle);
    assert_eq!(s.codex.seen(), vec![Setup::real(&thread)]);
}

#[test]
fn a_gitlink_without_a_gitmodules_file_gets_no_copy() {
    let s = Setup::new();
    let folder = s.repo("app");
    let head = s.head(&folder);
    let gitlink = format!("160000,{head},vendor/lib");
    s.git(
        &folder,
        &["update-index", "--add", "--cacheinfo", gitlink.as_str()],
    );
    s.git(&folder, &["commit", "-q", "-m", "A gitlink"]);
    let project = s.project(&folder);
    refused(s.base(&project), ApiCode::Invalid, SUBMODULES_TEXT);
    let commit = s.head(&folder);
    refused(
        s.create(&project, &commit, "work"),
        ApiCode::Invalid,
        SUBMODULES_TEXT,
    );
}

#[test]
fn a_filter_only_the_copy_s_own_configuration_names_never_runs() {
    let s = Setup::new();
    let (folder, _, thread) = s.with_copy("app");
    let copy = PathBuf::from(&thread.worktree.as_ref().unwrap().path);
    let marker = s.dir.path().join("filter-ran");
    let command = format!("sh -c 'echo ran >> \"{}\"; cat'", slashes(&marker));
    s.git(&folder, &["config", "core.repositoryFormatVersion", "1"]);
    s.git(&folder, &["config", "extensions.worktreeConfig", "true"]);
    s.git(
        &copy,
        &["config", "--worktree", "filter.evil.clean", &command],
    );
    s.git(
        &copy,
        &["config", "--worktree", "filter.evil.required", "true"],
    );
    std::fs::write(copy.join(".gitattributes"), "*.txt filter=evil\n").unwrap();
    // Of the same size, so git must read it (through the filter) to tell.
    std::fs::write(copy.join("a.txt"), "two\n").unwrap();
    // The owner's own git runs it in the copy, and only there.
    s.git(&folder, &["status", "--porcelain"]);
    assert!(!marker.exists());
    s.git(&copy, &["status", "--porcelain"]);
    assert!(marker.exists(), "the filter is not set up to run");
    std::fs::remove_file(&marker).unwrap();

    let found = s.inspect(&thread.id).unwrap();
    assert_eq!(found["changed"], 2);
    assert!(!marker.exists(), "a filter ran");
    s.remove(&thread.id, found["fingerprint"].as_str().unwrap())
        .unwrap();
    assert!(!marker.exists(), "a filter ran");
}

#[test]
fn a_partial_clone_gets_no_copy() {
    let s = Setup::new();
    let folder = s.repo("app");
    let project = s.project(&folder);
    let base = s.head(&folder);
    s.git(&folder, &["config", "remote.origin.promisor", "true"]);
    refused(s.base(&project), ApiCode::Invalid, PARTIAL_CLONE_TEXT);
    refused(
        s.create(&project, &base, "work"),
        ApiCode::Invalid,
        PARTIAL_CLONE_TEXT,
    );
    s.git(&folder, &["config", "--unset", "remote.origin.promisor"]);
    s.git(&folder, &["config", "extensions.partialClone", "origin"]);
    refused(s.base(&project), ApiCode::Invalid, PARTIAL_CLONE_TEXT);
    assert!(!s.copies.join("app").join("work").exists());
}
