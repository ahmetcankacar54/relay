//! Undoing turns in a session's own working copy, through `Engine::call` on real temporary
//! repositories: the restore points a turn makes, how long they are kept, `restore.preview` and
//! `restore.apply`.
//!
//! git is found on this process's `PATH`, so every test here shares one `git` placed first on it:
//! a script that runs the real git, and that a file beside a copy's folder (never inside it, so
//! the copy itself is as the test made it) steers:
//! - `<copy>.slow-point`: `add -A` marks `<copy>.adding` and waits two seconds first;
//! - `<copy>.fail-point`: `commit-tree` fails;
//! - `<copy>.slow-write`: `checkout-index` marks `<copy>.writing` and waits a second first;
//! - `<copy>.swap`: after `checkout-index`, the copy's folder `sub` is moved away and a link to
//!   the folder the file names takes its place.
//!
//! This process's `HOME` is the tests' own too: its `.gitconfig` names an ignore file that lists
//! `.env`.
//!
//! Windows runs no such script: there the real git runs, and the tests that need the script are
//! left out.

#[path = "support/rights.rs"]
mod rights;

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use relay_agents::api::{ApiCode, ApiError};
use relay_agents::engine::Engine;
use relay_agents::model::{Agent, Caller, Capabilities, Model, Thread, ThreadState};
use relay_agents::provider::{Provider, Sink, Stop, TurnEnd, TurnRequest};
use relay_agents::providers::fake::FakeProvider;
use relay_agents::restore::{
    COMMITS_MADE_TEXT, CONFLICTS_TEXT, NO_POINT_TEXT, NO_WAY_BACK_TEXT, NOTHING_TO_UNDO_TEXT,
    PART_WAY_TEXT, POINT_DROPPED_TEXT, POINT_TOO_LARGE_TEXT, PointKind, PointState,
    RESTORE_BUSY_TEXT, RESTORE_CHANGED_TEXT, RESTORE_DESKTOP_ONLY_TEXT, RESTORE_WAITING_TEXT,
    TYPE_CHANGED_TEXT,
};
use relay_agents::store::{Continuation, ContinueTarget, RestorePoint, Store};
use relay_agents::worktrees::{COPY_BUSY_TEXT, COPY_DELETED_TEXT, COPY_MOVED_TEXT, NO_COPY_TEXT};
use relay_core::fs_util::real_path;
use relay_core::process_lock::LockBy;
use serde_json::{Value, json};
use tempfile::TempDir;

const WAIT: Duration = Duration::from_secs(30);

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
fn fake_git() -> &'static Path {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| {
        let bin = tempfile::tempdir().unwrap().keep();
        let home = bin.join("home");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("ignore"), ".env\n").unwrap();
        std::fs::write(
            home.join(".gitconfig"),
            "[core]\n\texcludesFile = ~/ignore\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let real = real_git().display().to_string();
            let script = bin.join("git");
            std::fs::write(
                &script,
                format!(
                    "#!/bin/sh\n\
                     for a in \"$@\"; do case \"$a\" in --work-tree=*) w=\"${{a#--work-tree=}}\";; esac; done\n\
                     case \" $* \" in\n\
                     *\" add -A \"*) if [ -e \"$w.slow-point\" ]; then : > \"$w.adding\"; sleep 2; fi;;\n\
                     *\" commit-tree \"*) if [ -e \"$w.fail-point\" ]; then exit 1; fi;;\n\
                     *\" checkout-index \"*) \
                     if [ -e \"$w.slow-write\" ]; then : > \"$w.writing\"; sleep 1; fi\n\
                     if [ -e \"$w.swap\" ]; then '{real}' \"$@\"; s=$?; \
                     mv \"$w/sub\" \"$w.sub-moved\"; ln -s \"$(cat \"$w.swap\")\" \"$w/sub\"; exit $s; fi;;\n\
                     esac\n\
                     exec '{real}' \"$@\"\n"
                ),
            )
            .unwrap();
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
            let path = std::env::var("PATH").unwrap_or_default();
            // SAFETY: as below.
            unsafe { std::env::set_var("PATH", format!("{}:{path}", bin.display())) };
        }
        // SAFETY: set once, before this test binary starts an engine or any child process.
        unsafe {
            std::env::set_var("HOME", &home);
            std::env::remove_var("XDG_CONFIG_HOME");
        }
        bin
    })
}

/// The fake agent, remembering the folder each turn ran in; while held, a turn waits to be let go
/// (or stopped, unless `stubborn`) before it runs, so a test can change the copy as the agent
/// would. With `keeps`, it says that it keeps commands between turns; while `unlisted`, it cannot
/// list them.
struct Recorder {
    inner: FakeProvider,
    seen: Mutex<Vec<PathBuf>>,
    held: Mutex<bool>,
    let_go: Condvar,
    stubborn: AtomicBool,
    keeps: AtomicBool,
    unlisted: AtomicBool,
}

impl Recorder {
    fn new(agent: Agent) -> Self {
        Self {
            inner: FakeProvider::for_agent(agent, Duration::from_millis(2)),
            seen: Mutex::default(),
            held: Mutex::new(false),
            let_go: Condvar::new(),
            stubborn: AtomicBool::new(false),
            keeps: AtomicBool::new(false),
            unlisted: AtomicBool::new(false),
        }
    }

    fn hold(&self, on: bool) {
        *self.held.lock().unwrap() = on;
        self.let_go.notify_all();
    }

    fn runs(&self) -> usize {
        self.seen.lock().unwrap().len()
    }
}

impl Provider for Recorder {
    fn capabilities(&self) -> Capabilities {
        self.inner.capabilities()
    }
    fn models(&self, account_id: Option<&str>) -> Vec<Model> {
        self.inner.models(account_id)
    }
    fn run_turn(&self, request: &TurnRequest, sink: &dyn Sink, stop: &Stop) -> TurnEnd {
        self.seen.lock().unwrap().push(request.folder.clone());
        let mut held = self.held.lock().unwrap();
        while *held && (!stop.is_set() || self.stubborn.load(Ordering::SeqCst)) {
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
    fn background_commands(
        &self,
        _native_id: &str,
    ) -> Option<Vec<relay_agents::model::BackgroundCommand>> {
        (!self.unlisted.load(Ordering::SeqCst)).then(Vec::new)
    }
}

struct Setup {
    dir: TempDir,
    empty: PathBuf,
    engine: Arc<Engine>,
    codex: Arc<Recorder>,
    sent: AtomicUsize,
}

/// A repository, its project, and a session with a working copy of its `HEAD`.
struct Copy {
    folder: PathBuf,
    thread: String,
    /// The copy's folder, resolved.
    real: PathBuf,
    branch: String,
}

impl Copy {
    fn path(&self, path: &str) -> PathBuf {
        self.real.join(path)
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.path(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn read(&self, path: &str) -> String {
        std::fs::read_to_string(self.path(path)).unwrap()
    }

    /// A file beside the copy's folder that steers the `git` script.
    #[cfg(unix)]
    fn marker(&self, name: &str) -> PathBuf {
        PathBuf::from(format!("{}.{name}", self.real.display()))
    }

    /// `ro/f.txt` cannot be written until what this answers is dropped.
    fn stuck(&self) -> Stuck {
        Stuck::new(self.path("ro/f.txt"))
    }
}

/// Keeps a file from being written: read-only, in a read-only folder; on Windows open in another
/// program, which lets others only read it.
struct Stuck {
    #[cfg(unix)]
    file: PathBuf,
    #[cfg(windows)]
    _open: std::fs::File,
}

impl Stuck {
    #[cfg(unix)]
    fn new(file: PathBuf) -> Self {
        Self::allow(&file, 0o444, 0o555);
        Self { file }
    }

    #[cfg(windows)]
    fn new(file: PathBuf) -> Self {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ: u32 = 1;
        let mut options = std::fs::OpenOptions::new();
        let options = options.read(true).share_mode(FILE_SHARE_READ);
        Self {
            _open: options.open(file).unwrap(),
        }
    }

    #[cfg(unix)]
    fn allow(file: &Path, of_file: u32, of_folder: u32) {
        use std::os::unix::fs::PermissionsExt;
        let set = |path: &Path, mode| {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        set(file, of_file);
        set(file.parent().unwrap(), of_folder);
    }
}

#[cfg(unix)]
impl Drop for Stuck {
    fn drop(&mut self) {
        Self::allow(&self.file, 0o644, 0o755);
    }
}

impl Setup {
    fn new() -> Self {
        fake_git();
        let dir = tempfile::tempdir().unwrap();
        let empty = dir.path().join("empty.gitconfig");
        std::fs::write(&empty, "").unwrap();
        let codex = Arc::new(Recorder::new(Agent::Codex));
        let mut providers: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
        providers.insert(Agent::Codex, codex.clone());
        let store_dir = dir.path().join("store");
        std::fs::create_dir_all(&store_dir).unwrap();
        let store = Store::open(&store_dir, LockBy::Cli).unwrap();
        let engine = rights::allowing(Engine::new(store, providers).unwrap());
        let data = dir.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        engine.set_data_folder(&data);
        engine.set_worktree_folder(dir.path().join("copies"));
        Self {
            dir,
            empty,
            engine,
            codex,
            sent: AtomicUsize::new(0),
        }
    }

    fn git_command(&self, dir: &Path, args: &[&str]) -> std::process::Output {
        Command::new(real_git())
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args(["-c", "init.defaultBranch=main"])
            .args(args)
            .env("GIT_CONFIG_GLOBAL", &self.empty)
            .env("GIT_CONFIG_SYSTEM", &self.empty)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap()
    }

    /// Runs the real git in `dir` with an empty configuration of its own; its output.
    fn git(&self, dir: &Path, args: &[&str]) -> String {
        let done = self.git_command(dir, args);
        assert!(
            done.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&done.stderr)
        );
        String::from_utf8_lossy(&done.stdout).trim().to_owned()
    }

    /// Whether git succeeds in `dir`.
    fn git_ok(&self, dir: &Path, args: &[&str]) -> bool {
        self.git_command(dir, args).status.success()
    }

    /// A repository at `<tmp>/<name>` whose first commit has `a.txt`, `b.txt`, `ro/f.txt` and a
    /// `.gitignore` that ignores `*.log`.
    fn repo(&self, name: &str) -> PathBuf {
        let folder = self.dir.path().join(name);
        std::fs::create_dir_all(folder.join("ro")).unwrap();
        self.git(&folder, &["init", "-q"]);
        std::fs::write(folder.join("a.txt"), "one\n").unwrap();
        std::fs::write(folder.join("b.txt"), "bee\n").unwrap();
        std::fs::write(folder.join("ro/f.txt"), "one\n").unwrap();
        std::fs::write(folder.join(".gitignore"), "*.log\n").unwrap();
        self.git(&folder, &["add", "-A"]);
        self.git(&folder, &["commit", "-q", "-m", "First commit"]);
        folder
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

    fn with_copy(&self, name: &str) -> Copy {
        let folder = self.repo(name);
        let project = self.project(&folder);
        let base = self.git(&folder, &["rev-parse", "HEAD"]);
        let thread: Thread = serde_json::from_value(
            self.call(
                "thread.create",
                json!({ "projectId": project, "agent": "codex", "access": "edit",
                        "worktree": { "base": base, "name": "work" } }),
            )
            .unwrap()["thread"]
                .clone(),
        )
        .unwrap();
        let worktree = thread.worktree.unwrap();
        Copy {
            folder,
            thread: thread.id,
            real: real_path(Path::new(&worktree.path)).unwrap(),
            branch: worktree.branch,
        }
    }

    fn thread(&self, id: &str) -> Thread {
        self.engine
            .with_store(|store| store.thread(id))
            .unwrap()
            .unwrap()
    }

    fn points(&self, id: &str) -> Vec<RestorePoint> {
        self.engine
            .with_store(|store| store.restore_points(id))
            .unwrap()
    }

    fn send(&self, thread: &str) {
        let n = self.sent.fetch_add(1, Ordering::Relaxed);
        self.call(
            "thread.send",
            json!({ "id": thread, "clientMsgId": format!("m-{n}"), "text": "say hi" }),
        )
        .unwrap();
    }

    /// Waits until `done` holds.
    fn wait_until(&self, what: &str, done: impl Fn() -> bool) {
        let deadline = Instant::now() + WAIT;
        while !done() {
            assert!(Instant::now() < deadline, "waited too long for {what}");
            std::thread::sleep(Duration::from_millis(10));
        }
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

    /// One turn of thread `id`, in which `edit` changes the copy as the agent would: after the
    /// turn's start point, before its end point. Waits until the turn ended.
    fn turn(&self, id: &str, edit: impl FnOnce()) -> Thread {
        let before = self.thread(id).turn;
        let ran = self.codex.runs();
        self.codex.hold(true);
        self.send(id);
        self.wait_until("the agent to run", || self.codex.runs() > ran);
        edit();
        self.codex.hold(false);
        let thread = self.wait_for(id, |t| {
            t.turn == before + 1
                && !matches!(
                    t.state,
                    ThreadState::Running | ThreadState::Queued | ThreadState::WaitingApproval
                )
        });
        assert_eq!(thread.state, ThreadState::Idle, "{thread:?}");
        // The turn's worker returns just after its turn ended; until then nothing is restored.
        self.wait_until("the turn's worker to return", || {
            self.engine.activity().running == 0
        });
        thread
    }

    fn preview(&self, thread: &str, turn: Option<i64>) -> Result<Value, ApiError> {
        let mut params = json!({ "threadId": thread });
        if let Some(turn) = turn {
            params["turn"] = json!(turn);
        }
        self.call("restore.preview", params)
            .map(|answer| answer["preview"].clone())
    }

    fn apply(
        &self,
        thread: &str,
        turn: Option<i64>,
        fingerprint: &str,
    ) -> Result<Thread, ApiError> {
        let mut params = json!({ "threadId": thread, "fingerprint": fingerprint });
        if let Some(turn) = turn {
            params["turn"] = json!(turn);
        }
        self.call("restore.apply", params)
            .map(|answer| serde_json::from_value(answer["thread"].clone()).unwrap())
    }

    /// Previews and then restores, as the page does.
    fn restore(&self, thread: &str, turn: Option<i64>) -> Result<Thread, ApiError> {
        let preview = self.preview(thread, turn)?;
        self.apply(thread, turn, preview["fingerprint"].as_str().unwrap())
    }

    /// The refs of thread `thread`'s restore points in the repository of `folder`.
    fn refs(&self, folder: &Path, thread: &str) -> Vec<String> {
        let prefix = format!("refs/relay/{thread}/");
        let listed = self.git(folder, &["for-each-ref", "--format=%(refname)", &prefix]);
        listed
            .lines()
            .map(|line| line.trim_start_matches(&prefix).to_owned())
            .collect()
    }

    /// What `restore.preview` lists, as `(path, change, outside)`.
    fn listed(preview: &Value) -> Vec<(String, String, bool)> {
        let mut paths: Vec<(String, String, bool)> = preview["paths"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| {
                (
                    p["path"].as_str().unwrap().to_owned(),
                    p["change"].as_str().unwrap().to_owned(),
                    p.get("outside").is_some_and(|o| o == &json!(true)),
                )
            })
            .collect();
        paths.sort();
        paths
    }

    /// Every file and link of the copy (not its `.git`), with its content or where it leads.
    fn files(copy: &Copy) -> BTreeMap<String, String> {
        fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, String>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let entry = entry.unwrap();
                let path = entry.path();
                let name = path.strip_prefix(root).unwrap().display().to_string();
                if name == ".git" {
                    continue;
                }
                let meta = std::fs::symlink_metadata(&path).unwrap();
                if meta.file_type().is_symlink() {
                    let to = std::fs::read_link(&path).unwrap();
                    out.insert(name, format!("-> {}", to.display()));
                } else if meta.is_dir() {
                    walk(root, &path, out);
                } else {
                    out.insert(name, std::fs::read_to_string(&path).unwrap_or_default());
                }
            }
        }
        let mut out = BTreeMap::new();
        walk(&copy.real, &copy.real, &mut out);
        out
    }

    /// What is staged in the copy, and how its files differ from it.
    fn status(&self, copy: &Copy) -> (String, String) {
        (
            self.git(&copy.real, &["diff", "--cached", "--name-status"]),
            self.git(
                &copy.real,
                &["status", "--porcelain", "--untracked-files=all"],
            ),
        )
    }
}

impl Drop for Setup {
    fn drop(&mut self) {
        self.codex.hold(false);
        self.engine.shutdown();
    }
}

fn refused(answer: Result<impl std::fmt::Debug, ApiError>, code: ApiCode, text: &str) {
    let err = answer.expect_err(text);
    assert_eq!((err.code, err.message.as_str()), (code, text));
}

fn point(points: &[RestorePoint], turn: i64, kind: PointKind) -> Option<&RestorePoint> {
    points.iter().find(|p| p.turn == turn && p.kind == kind)
}

#[test]
fn a_turn_of_a_session_with_a_copy_makes_a_start_and_an_end_point() {
    let s = Setup::new();
    let c = s.with_copy("app");
    // A staged change, then a further change of the same file; an untracked file; an ignored
    // one.
    c.write("a.txt", "staged\n");
    s.git(&c.real, &["add", "a.txt"]);
    c.write("a.txt", "worktree\n");
    c.write("new.txt", "untracked\n");
    c.write("x.log", "ignored\n");
    let admin = PathBuf::from(s.git(&c.real, &["rev-parse", "--absolute-git-dir"]));
    let index = std::fs::read(admin.join("index")).unwrap();
    let head = s.git(&c.real, &["rev-parse", "HEAD"]);

    s.turn(&c.thread, || {
        // Making the start point wrote nothing to the real index.
        assert_eq!(std::fs::read(admin.join("index")).unwrap(), index);
    });
    // Nor did the end point.
    assert_eq!(std::fs::read(admin.join("index")).unwrap(), index);

    let points = s.points(&c.thread);
    assert_eq!(points.len(), 2, "{points:?}");
    let mut refs = s.refs(&c.folder, &c.thread);
    refs.sort();
    assert_eq!(refs, ["1/end", "1/start"]);
    for kind in [PointKind::Start, PointKind::End] {
        let made = point(&points, 1, kind).unwrap();
        assert_eq!(made.state, PointState::Made);
        let commit = made.commit.clone().unwrap();
        let reference = format!("refs/relay/{}/1/{}", c.thread, kind.as_str());
        assert_eq!(s.git(&c.folder, &["rev-parse", &reference]), commit);
        // `C`'s parents are `H` and `C_I`; `C_I`'s is `H`.
        let parents = s.git(&c.folder, &["rev-list", "--parents", "-n", "1", &commit]);
        let parents: Vec<&str> = parents.split_whitespace().collect();
        assert_eq!(parents.len(), 3, "{parents:?}");
        assert_eq!(parents[1], head);
        let staged = parents[2];
        assert_eq!(
            s.git(&c.folder, &["rev-list", "--parents", "-n", "1", staged]),
            format!("{staged} {head}")
        );
        // `W` holds the untracked file, not the ignored one, and the file as it is.
        let tree = s.git(&c.folder, &["ls-tree", "-r", "--name-only", &commit]);
        assert!(tree.lines().any(|l| l == "new.txt"), "{tree}");
        assert!(!tree.lines().any(|l| l == "x.log"), "{tree}");
        assert_eq!(
            s.git(&c.folder, &["show", &format!("{commit}:a.txt")]),
            "worktree"
        );
        // `I` holds the staged change.
        assert_eq!(
            s.git(&c.folder, &["show", &format!("{staged}:a.txt")]),
            "staged"
        );
        let object = s.git(&c.folder, &["cat-file", "commit", &commit]);
        assert!(
            object.contains("\nauthor Relay <relay@localhost> "),
            "{object}"
        );
        assert!(
            object.contains("\ncommitter Relay <relay@localhost> "),
            "{object}"
        );
    }
}

#[test]
fn no_point_is_made_for_a_session_without_a_copy() {
    let s = Setup::new();
    let folder = s.repo("plain");
    let project = s.project(&folder);
    let thread: Thread = serde_json::from_value(
        s.call(
            "thread.create",
            json!({ "projectId": project, "agent": "codex", "access": "edit" }),
        )
        .unwrap()["thread"]
            .clone(),
    )
    .unwrap();
    s.turn(&thread.id, || {});
    assert!(s.points(&thread.id).is_empty());
    assert_eq!(s.git(&folder, &["for-each-ref", "refs/relay/"]), "");
    refused(
        s.preview(&thread.id, Some(1)),
        ApiCode::Invalid,
        NO_COPY_TEXT,
    );
}

#[test]
fn a_copy_past_either_limit_gets_no_point_and_its_turn_still_runs() {
    let s = Setup::new();
    let c = s.with_copy("app");
    // More than 5,000 entries.
    for i in 0..5_001 {
        c.write(&format!("many/f{i}.txt"), "x");
    }
    s.turn(&c.thread, || {});
    assert_eq!(s.codex.runs(), 1);
    let points = s.points(&c.thread);
    for kind in [PointKind::Start, PointKind::End] {
        let not_made = point(&points, 1, kind).unwrap();
        assert_eq!(
            (not_made.state, not_made.commit.as_deref()),
            (PointState::TooLarge, None)
        );
    }
    assert!(s.refs(&c.folder, &c.thread).is_empty());
    refused(
        s.preview(&c.thread, Some(1)),
        ApiCode::Invalid,
        POINT_TOO_LARGE_TEXT,
    );

    // More than 200 MB, in one file that is never read (sparse here).
    std::fs::remove_dir_all(c.path("many")).unwrap();
    let big = std::fs::File::create(c.path("big.bin")).unwrap();
    big.set_len(201 * 1024 * 1024).unwrap();
    drop(big);
    s.turn(&c.thread, || {});
    assert_eq!(s.codex.runs(), 2);
    let points = s.points(&c.thread);
    assert_eq!(
        point(&points, 2, PointKind::Start).unwrap().state,
        PointState::TooLarge
    );
    std::fs::remove_file(c.path("big.bin")).unwrap();
}

#[cfg(unix)]
#[test]
fn a_point_that_cannot_be_made_never_stops_the_turn() {
    let s = Setup::new();
    let c = s.with_copy("app");
    std::fs::write(c.marker("fail-point"), "").unwrap();
    s.turn(&c.thread, || {});
    assert_eq!(s.codex.runs(), 1);
    let points = s.points(&c.thread);
    for kind in [PointKind::Start, PointKind::End] {
        assert_eq!(point(&points, 1, kind).unwrap().state, PointState::Failed);
    }
    refused(
        s.preview(&c.thread, Some(1)),
        ApiCode::Invalid,
        NO_POINT_TEXT,
    );
    std::fs::remove_file(c.marker("fail-point")).unwrap();
}

#[cfg(unix)]
#[test]
fn stop_while_the_start_point_is_made_ends_the_turn_without_running_the_agent() {
    let s = Setup::new();
    let c = s.with_copy("app");
    std::fs::write(c.marker("slow-point"), "").unwrap();
    s.send(&c.thread);
    s.wait_until("the start point", || c.marker("adding").exists());
    // While a point is made the copy cannot be restored.
    refused(
        s.preview(&c.thread, Some(1)),
        ApiCode::Busy,
        RESTORE_BUSY_TEXT,
    );
    s.call("thread.stop", json!({ "id": c.thread })).unwrap();
    std::fs::remove_file(c.marker("slow-point")).unwrap();
    let thread = s.wait_for(&c.thread, |t| t.state != ThreadState::Running);
    assert_eq!((thread.state, thread.turn), (ThreadState::Idle, 1));
    assert_eq!(s.codex.runs(), 0, "the agent ran");
    let points = s.points(&c.thread);
    assert_eq!(
        point(&points, 1, PointKind::Start).unwrap().state,
        PointState::Made
    );
    assert!(point(&points, 1, PointKind::End).is_none(), "{points:?}");
}

#[test]
fn a_preview_lists_what_comes_back_changes_and_goes_and_what_changed_outside() {
    let s = Setup::new();
    let c = s.with_copy("app");
    s.turn(&c.thread, || {
        c.write("a.txt", "two\n");
        std::fs::remove_file(c.path("b.txt")).unwrap();
        c.write("c.txt", "sea\n");
    });
    let preview = s.preview(&c.thread, Some(1)).unwrap();
    assert_eq!(
        Setup::listed(&preview),
        [
            ("a.txt".to_owned(), "changed".to_owned(), false),
            ("b.txt".to_owned(), "back".to_owned(), false),
            ("c.txt".to_owned(), "gone".to_owned(), false),
        ]
    );
    assert_eq!(preview["turn"], json!(1));
    assert_eq!(preview["more"], json!(0));
    assert_eq!(preview["staged"], json!(false));
    assert_eq!(preview["laterTurns"], json!(0));
    assert!(
        preview["fingerprint"]
            .as_str()
            .is_some_and(|f| !f.is_empty())
    );
    // The same copy gives the same fingerprint.
    assert_eq!(
        s.preview(&c.thread, Some(1)).unwrap()["fingerprint"],
        preview["fingerprint"]
    );

    // Changed by hand since the agent's last turn.
    c.write("a.txt", "by hand\n");
    c.write("e.txt", "by hand\n");
    let preview = s.preview(&c.thread, Some(1)).unwrap();
    assert_eq!(
        Setup::listed(&preview),
        [
            ("a.txt".to_owned(), "changed".to_owned(), true),
            ("b.txt".to_owned(), "back".to_owned(), false),
            ("c.txt".to_owned(), "gone".to_owned(), false),
            ("e.txt".to_owned(), "gone".to_owned(), true),
        ]
    );
    std::fs::remove_file(c.path("e.txt")).unwrap();

    // A later turn is undone too; staging something changes what is staged.
    s.turn(&c.thread, || {});
    s.git(&c.real, &["add", "a.txt"]);
    let preview = s.preview(&c.thread, Some(1)).unwrap();
    assert_eq!(preview["laterTurns"], json!(1));
    assert_eq!(preview["staged"], json!(true));
    assert_eq!(
        s.preview(&c.thread, Some(2)).unwrap()["laterTurns"],
        json!(0)
    );
}

#[test]
fn a_preview_lists_500_paths_and_counts_the_rest() {
    let s = Setup::new();
    let c = s.with_copy("app");
    s.turn(&c.thread, || {
        for i in 0..600 {
            c.write(&format!("made/f{i:03}.txt"), "x");
        }
    });
    let preview = s.preview(&c.thread, Some(1)).unwrap();
    let paths = preview["paths"].as_array().unwrap();
    assert_eq!(paths.len(), 500);
    assert_eq!(preview["more"], json!(100));
    assert!(paths.iter().all(|p| p["change"] == "gone"));
}

#[test]
fn a_preview_refuses_what_cannot_be_put_back() {
    let s = Setup::new();
    let c = s.with_copy("app");

    // T8, T1: nothing to undo, no point of a turn that never ran.
    refused(
        s.preview(&c.thread, None),
        ApiCode::Invalid,
        NOTHING_TO_UNDO_TEXT,
    );
    refused(
        s.preview(&c.thread, Some(1)),
        ApiCode::Invalid,
        NO_POINT_TEXT,
    );
    s.turn(&c.thread, || {});
    refused(
        s.preview(&c.thread, Some(0)),
        ApiCode::Invalid,
        NO_POINT_TEXT,
    );
    refused(
        s.preview(&c.thread, Some(2)),
        ApiCode::Invalid,
        NO_POINT_TEXT,
    );
    s.preview(&c.thread, Some(1)).unwrap();

    // T9: a device, before anything is looked at.
    let phone = Caller::Device {
        id: "phone-1".to_owned(),
    };
    for method in ["restore.preview", "restore.apply"] {
        refused(
            s.engine
                .call(&phone, method, json!({ "threadId": c.thread })),
            ApiCode::Forbidden,
            RESTORE_DESKTOP_ONLY_TEXT,
        );
    }

    // T2: while a turn runs, or commands it started still run.
    s.codex.hold(true);
    s.send(&c.thread);
    s.wait_until("the agent to run", || s.codex.runs() == 2);
    refused(
        s.preview(&c.thread, Some(1)),
        ApiCode::Busy,
        RESTORE_BUSY_TEXT,
    );
    // Its commands are read once it ended: only then is a count set here not read over.
    s.codex.keeps.store(true, Ordering::SeqCst);
    s.codex.hold(false);
    s.wait_for(&c.thread, |t| t.state == ThreadState::Idle);
    s.wait_until("the commands to be read", || {
        s.preview(&c.thread, Some(1)).is_ok()
    });
    s.codex.keeps.store(false, Ordering::SeqCst);
    s.engine
        .with_store(|store| store.set_background_commands(&c.thread, 1))
        .unwrap();
    refused(
        s.preview(&c.thread, Some(1)),
        ApiCode::Busy,
        RESTORE_BUSY_TEXT,
    );
    s.engine
        .with_store(|store| store.set_background_commands(&c.thread, 0))
        .unwrap();

    // T1b: a point whose ref is gone.
    s.git(
        &c.folder,
        &[
            "update-ref",
            "-d",
            &format!("refs/relay/{}/2/start", c.thread),
        ],
    );
    refused(
        s.preview(&c.thread, Some(2)),
        ApiCode::Invalid,
        POINT_DROPPED_TEXT,
    );

    // T3: a commit since.
    c.write("a.txt", "committed\n");
    s.git(&c.real, &["commit", "-q", "-am", "By hand"]);
    refused(
        s.preview(&c.thread, Some(1)),
        ApiCode::Invalid,
        COMMITS_MADE_TEXT,
    );

    // T4: unresolved conflicts.
    s.git(&c.real, &["checkout", "-q", "-b", "side", "HEAD~1"]);
    c.write("a.txt", "side\n");
    s.git(&c.real, &["commit", "-q", "-am", "Side"]);
    s.git(&c.real, &["checkout", "-q", &c.branch]);
    assert!(!s.git_ok(&c.real, &["merge", "-q", "side"]));
    refused(
        s.preview(&c.thread, Some(1)),
        ApiCode::Invalid,
        CONFLICTS_TEXT,
    );
    s.git(&c.real, &["merge", "--abort"]);

    // S11: the copy moved.
    let moved = c.real.with_file_name("moved");
    std::fs::rename(&c.real, &moved).unwrap();
    refused(
        s.preview(&c.thread, Some(1)),
        ApiCode::Invalid,
        COPY_MOVED_TEXT,
    );
    std::fs::rename(&moved, &c.real).unwrap();

    // S10: the copy was deleted.
    let found = s
        .call("worktree.inspect", json!({ "threadId": c.thread }))
        .unwrap();
    s.call(
        "worktree.remove",
        json!({ "threadId": c.thread, "fingerprint": found["worktree"]["fingerprint"] }),
    )
    .unwrap();
    refused(
        s.preview(&c.thread, Some(1)),
        ApiCode::Invalid,
        COPY_DELETED_TEXT,
    );
}

#[test]
fn a_path_that_changes_between_a_file_a_folder_and_a_link_is_refused() {
    let s = Setup::new();
    // A file turned into a folder.
    let c = s.with_copy("folder");
    s.turn(&c.thread, || {
        std::fs::remove_file(c.path("a.txt")).unwrap();
        c.write("a.txt/inner.txt", "inner\n");
    });
    refused(
        s.preview(&c.thread, Some(1)),
        ApiCode::Invalid,
        TYPE_CHANGED_TEXT,
    );
    // A file turned into a link.
    #[cfg(unix)]
    {
        let c = s.with_copy("link");
        s.turn(&c.thread, || {
            std::fs::remove_file(c.path("a.txt")).unwrap();
            std::os::unix::fs::symlink("b.txt", c.path("a.txt")).unwrap();
        });
        refused(
            s.preview(&c.thread, Some(1)),
            ApiCode::Invalid,
            TYPE_CHANGED_TEXT,
        );
    }
    // An ignored file where a file would come back.
    let c = s.with_copy("ignored");
    s.turn(&c.thread, || {
        std::fs::remove_file(c.path("b.txt")).unwrap();
    });
    s.git(
        &c.real,
        &["rm", "-q", "--cached", "--ignore-unmatch", "b.txt"],
    );
    std::fs::write(c.path(".gitignore"), "*.log\nb.txt\n").unwrap();
    c.write("b.txt", "ignored now\n");
    refused(
        s.preview(&c.thread, Some(1)),
        ApiCode::Invalid,
        TYPE_CHANGED_TEXT,
    );
    assert_eq!(c.read("b.txt"), "ignored now\n");
}

#[test]
fn a_restore_puts_the_copy_and_its_index_back_and_the_undo_puts_it_all_back_again() {
    let s = Setup::new();
    let c = s.with_copy("app");
    c.write("c.txt", "staged sea\n");
    s.git(&c.real, &["add", "c.txt"]);
    c.write("x.log", "ignored\n");
    let before = (Setup::files(&c), s.status(&c));

    s.turn(&c.thread, || {
        c.write("a.txt", "two\n");
        std::fs::remove_file(c.path("b.txt")).unwrap();
        c.write("d.txt", "dee\n");
        s.git(&c.real, &["add", "d.txt"]);
        s.git(&c.real, &["rm", "-q", "--cached", "c.txt"]);
    });
    let after = (Setup::files(&c), s.status(&c));
    assert_ne!(before, after);

    let preview = s.preview(&c.thread, Some(1)).unwrap();
    assert_eq!(preview["staged"], json!(true));
    assert_eq!(
        Setup::listed(&preview),
        [
            ("a.txt".to_owned(), "changed".to_owned(), false),
            ("b.txt".to_owned(), "back".to_owned(), false),
            ("d.txt".to_owned(), "gone".to_owned(), false),
        ]
    );
    let thread = s
        .apply(&c.thread, Some(1), preview["fingerprint"].as_str().unwrap())
        .unwrap();
    // The files, what is staged and the ignored file are as before the turn.
    assert_eq!((Setup::files(&c), s.status(&c)), before);
    let restore = thread.restore.unwrap();
    assert_eq!((restore.turn, restore.partial), (1, false));
    // A restore that is done says nothing of being part way.
    let sent = s.call("thread.open", json!({ "id": c.thread })).unwrap();
    assert_eq!(sent["thread"]["restore"]["turn"], json!(1));
    assert!(sent["thread"]["restore"].get("partial").is_none(), "{sent}");
    assert_eq!(s.thread(&c.thread).restore, Some(restore));
    // The recovery point holds the copy as it was just before.
    let recovery = format!("refs/relay/{}/recovery", c.thread);
    assert_eq!(
        s.git(&c.folder, &["show", &format!("{recovery}:a.txt")]),
        "two"
    );
    assert_eq!(
        s.git(&c.folder, &["show", &format!("{recovery}^2:d.txt")]),
        "dee"
    );

    // The undo.
    let undo = s.preview(&c.thread, None).unwrap();
    assert!(undo.get("turn").is_none(), "{undo}");
    assert_eq!(undo["laterTurns"], json!(0));
    assert_eq!(
        Setup::listed(&undo),
        [
            ("a.txt".to_owned(), "changed".to_owned(), false),
            ("b.txt".to_owned(), "gone".to_owned(), false),
            ("d.txt".to_owned(), "back".to_owned(), false),
        ]
    );
    let thread = s
        .apply(&c.thread, None, undo["fingerprint"].as_str().unwrap())
        .unwrap();
    assert_eq!((Setup::files(&c), s.status(&c)), after);
    assert_eq!(thread.restore, None);
    assert_eq!(s.thread(&c.thread).restore, None);
    assert!(!s.git_ok(&c.folder, &["rev-parse", "--verify", "--quiet", &recovery]));
    refused(
        s.preview(&c.thread, None),
        ApiCode::Invalid,
        NOTHING_TO_UNDO_TEXT,
    );
}

#[test]
fn a_restore_changes_nothing_when_the_copy_changed_while_a_turn_runs_or_without_a_way_back() {
    let s = Setup::new();
    let c = s.with_copy("app");
    s.turn(&c.thread, || c.write("a.txt", "two\n"));
    let preview = s.preview(&c.thread, Some(1)).unwrap();
    let fingerprint = preview["fingerprint"].as_str().unwrap().to_owned();

    // T6: the copy changed since the preview, or the fingerprint is not the preview's.
    c.write("b.txt", "changed since\n");
    let files = Setup::files(&c);
    refused(
        s.apply(&c.thread, Some(1), &fingerprint),
        ApiCode::Invalid,
        RESTORE_CHANGED_TEXT,
    );
    refused(
        s.apply(&c.thread, Some(1), "not-it"),
        ApiCode::Invalid,
        RESTORE_CHANGED_TEXT,
    );
    assert_eq!(Setup::files(&c), files);
    c.write("b.txt", "bee\n");

    // T2: while a turn runs.
    s.codex.hold(true);
    s.send(&c.thread);
    s.wait_until("the agent to run", || s.codex.runs() == 2);
    let files = Setup::files(&c);
    refused(
        s.apply(&c.thread, Some(1), &fingerprint),
        ApiCode::Busy,
        RESTORE_BUSY_TEXT,
    );
    assert_eq!(Setup::files(&c), files);
    s.codex.hold(false);
    s.wait_for(&c.thread, |t| t.state == ThreadState::Idle);
    s.wait_until("the turn's worker to return", || {
        s.engine.activity().running == 0
    });

    // T7a: the recovery point cannot be written (another git command holds its ref).
    let refs = PathBuf::from(s.git(&c.folder, &["rev-parse", "--absolute-git-dir"]))
        .join("refs/relay")
        .join(&c.thread);
    let lock = refs.join("recovery.lock");
    std::fs::write(&lock, "").unwrap();
    let preview = s.preview(&c.thread, Some(1)).unwrap();
    let files = Setup::files(&c);
    let status = s.status(&c);
    let refusal = s.apply(&c.thread, Some(1), preview["fingerprint"].as_str().unwrap());
    std::fs::remove_file(&lock).unwrap();
    refused(refusal, ApiCode::Invalid, NO_WAY_BACK_TEXT);
    assert_eq!((Setup::files(&c), s.status(&c)), (files, status));
    assert_eq!(s.thread(&c.thread).restore, None);
}

#[cfg(unix)]
#[test]
fn a_deletion_never_follows_a_link_out_of_the_copy() {
    let s = Setup::new();
    let c = s.with_copy("app");
    s.turn(&c.thread, || {
        c.write("a.txt", "two\n");
        c.write("sub/f.txt", "the agent's\n");
    });
    let outside = s.dir.path().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("f.txt"), "keep\n").unwrap();
    let preview = s.preview(&c.thread, Some(1)).unwrap();
    assert!(Setup::listed(&preview).contains(&("sub/f.txt".to_owned(), "gone".to_owned(), false)));
    // Between writing back and deleting, `sub` becomes a link to a folder outside the copy.
    std::fs::write(c.marker("swap"), outside.display().to_string()).unwrap();
    refused(
        s.apply(&c.thread, Some(1), preview["fingerprint"].as_str().unwrap()),
        ApiCode::Invalid,
        PART_WAY_TEXT,
    );
    std::fs::remove_file(c.marker("swap")).unwrap();
    assert_eq!(
        std::fs::read_to_string(outside.join("f.txt")).unwrap(),
        "keep\n"
    );
    assert!(
        std::fs::symlink_metadata(c.path("sub"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
    // Part way, it can be undone.
    let restore = s.thread(&c.thread).restore.unwrap();
    assert_eq!((restore.turn, restore.partial), (1, true));
}

#[test]
fn a_restore_that_fails_part_way_says_so_and_can_be_undone() {
    let s = Setup::new();
    let c = s.with_copy("app");
    s.turn(&c.thread, || {
        c.write("a.txt", "two\n");
        c.write("ro/f.txt", "two\n");
        c.write("new.txt", "new\n");
    });
    let after = (Setup::files(&c), s.status(&c));
    // A file that cannot be written back.
    let stuck = c.stuck();
    let refusal = s.restore(&c.thread, Some(1));
    drop(stuck);
    refused(refusal, ApiCode::Invalid, PART_WAY_TEXT);
    let restore = s.thread(&c.thread).restore.unwrap();
    assert_eq!((restore.turn, restore.partial), (1, true));
    // The page is told it stopped part way.
    let sent = s.call("thread.open", json!({ "id": c.thread })).unwrap();
    assert_eq!(sent["thread"]["restore"]["partial"], json!(true));
    assert!(s.git_ok(
        &c.folder,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("refs/relay/{}/recovery", c.thread)
        ]
    ));

    // The undo puts back what the restore did change.
    s.restore(&c.thread, None).unwrap();
    assert_eq!((Setup::files(&c), s.status(&c)), after);
    assert_eq!(s.thread(&c.thread).restore, None);
}

#[test]
fn the_next_turn_ends_the_undo() {
    let s = Setup::new();
    let c = s.with_copy("app");
    s.turn(&c.thread, || c.write("a.txt", "two\n"));
    let thread = s.restore(&c.thread, Some(1)).unwrap();
    assert!(thread.restore.is_some());
    let recovery = format!("refs/relay/{}/recovery", c.thread);
    assert!(s.git_ok(&c.folder, &["rev-parse", "--verify", "--quiet", &recovery]));

    let thread = s.turn(&c.thread, || {});
    assert_eq!(thread.restore, None);
    assert!(!s.git_ok(&c.folder, &["rev-parse", "--verify", "--quiet", &recovery]));
    refused(
        s.preview(&c.thread, None),
        ApiCode::Invalid,
        NOTHING_TO_UNDO_TEXT,
    );
    // The restore left the copy as before turn 1, which turn 2 started from.
    assert_eq!(c.read("a.txt"), "one\n");
}

#[test]
fn points_past_the_kept_turns_lose_their_refs_and_rows() {
    let s = Setup::new();
    s.engine
        .set_restore_keep(2, Duration::from_secs(30 * 24 * 60 * 60));
    let c = s.with_copy("app");
    for n in 1..=4 {
        s.turn(&c.thread, || c.write("a.txt", &format!("{n}\n")));
    }
    let kept: Vec<i64> = s.points(&c.thread).iter().map(|p| p.turn).collect();
    assert_eq!(kept, [3, 3, 4, 4]);
    let mut refs = s.refs(&c.folder, &c.thread);
    refs.sort();
    assert_eq!(refs, ["3/end", "3/start", "4/end", "4/start"]);
    for turn in [1, 2] {
        refused(
            s.preview(&c.thread, Some(turn)),
            ApiCode::Invalid,
            POINT_DROPPED_TEXT,
        );
    }
    s.preview(&c.thread, Some(3)).unwrap();
}

#[test]
fn deleting_the_copy_deletes_its_restore_points() {
    let s = Setup::new();
    let c = s.with_copy("app");
    s.turn(&c.thread, || c.write("a.txt", "two\n"));
    s.restore(&c.thread, Some(1)).unwrap();
    assert_eq!(s.refs(&c.folder, &c.thread).len(), 3);
    let found = s
        .call("worktree.inspect", json!({ "threadId": c.thread }))
        .unwrap();
    let thread: Thread = serde_json::from_value(
        s.call(
            "worktree.remove",
            json!({ "threadId": c.thread, "fingerprint": found["worktree"]["fingerprint"] }),
        )
        .unwrap()["thread"]
            .clone(),
    )
    .unwrap();
    assert!(thread.worktree.unwrap().removed);
    assert_eq!(thread.restore, None);
    assert!(s.refs(&c.folder, &c.thread).is_empty());
    assert!(s.points(&c.thread).is_empty());
}

#[cfg(unix)]
#[test]
fn a_deletion_never_walks_through_a_folder_swapped_for_a_link_back_into_the_copy() {
    let s = Setup::new();
    let c = s.with_copy("app");
    // Not the agent's: there before its turn and after.
    c.write("other/f.txt", "keep\n");
    s.turn(&c.thread, || {
        c.write("a.txt", "two\n");
        c.write("sub/f.txt", "the agent's\n");
    });
    let preview = s.preview(&c.thread, Some(1)).unwrap();
    assert!(Setup::listed(&preview).contains(&("sub/f.txt".to_owned(), "gone".to_owned(), false)));
    // Between writing back and deleting, `sub` becomes a link to the copy's own `other`: the
    // file to delete would be `other/f.txt` through it.
    std::fs::write(c.marker("swap"), c.path("other").display().to_string()).unwrap();
    refused(
        s.apply(&c.thread, Some(1), preview["fingerprint"].as_str().unwrap()),
        ApiCode::Invalid,
        PART_WAY_TEXT,
    );
    std::fs::remove_file(c.marker("swap")).unwrap();
    assert_eq!(c.read("other/f.txt"), "keep\n");
}

#[test]
fn a_symbolic_ref_planted_under_refs_relay_never_moves_a_branch() {
    let s = Setup::new();
    let c = s.with_copy("app");
    let main = s.git(&c.folder, &["rev-parse", "refs/heads/main"]);
    let plant = |name: &str| {
        let reference = format!("refs/relay/{}/{name}", c.thread);
        s.git(&c.folder, &["symbolic-ref", &reference, "refs/heads/main"]);
        reference
    };
    let start = plant("1/start");
    let end = plant("1/end");
    let recovery = plant("recovery");

    // The points of a turn, and the recovery point of a restore, are written as refs of their
    // own.
    s.turn(&c.thread, || c.write("a.txt", "two\n"));
    s.restore(&c.thread, Some(1)).unwrap();
    assert_eq!(s.git(&c.folder, &["rev-parse", "refs/heads/main"]), main);
    for reference in [&start, &end, &recovery] {
        assert!(
            !s.git_ok(&c.folder, &["symbolic-ref", "-q", reference]),
            "{reference} is still symbolic"
        );
    }
    let point = s.git(&c.folder, &["rev-parse", &start]);
    assert_ne!(point, main);

    // Deleting the copy deletes the refs themselves, never the branch one leads to.
    let old = plant("0/end");
    let found = s
        .call("worktree.inspect", json!({ "threadId": c.thread }))
        .unwrap();
    s.call(
        "worktree.remove",
        json!({ "threadId": c.thread, "fingerprint": found["worktree"]["fingerprint"] }),
    )
    .unwrap();
    assert!(!s.git_ok(&c.folder, &["rev-parse", "--verify", "--quiet", &old]));
    assert!(s.refs(&c.folder, &c.thread).is_empty());
    assert_eq!(s.git(&c.folder, &["rev-parse", "refs/heads/main"]), main);
}

#[test]
fn nothing_is_restored_or_deleted_while_an_old_worker_or_its_commands_may_still_write() {
    let s = Setup::new();
    s.engine.set_stop_grace(Duration::from_millis(100));
    s.engine.set_commands_every(Duration::from_millis(50));
    let c = s.with_copy("app");
    s.turn(&c.thread, || c.write("a.txt", "two\n"));
    let remove = |s: &Setup| {
        let found = s
            .call("worktree.inspect", json!({ "threadId": c.thread }))
            .unwrap();
        s.call(
            "worktree.remove",
            json!({ "threadId": c.thread, "fingerprint": found["worktree"]["fingerprint"] }),
        )
    };

    // A worker that does not stop when asked: its turn is ended after the grace, the worker
    // still runs.
    s.codex.stubborn.store(true, Ordering::SeqCst);
    s.codex.hold(true);
    s.send(&c.thread);
    s.wait_until("the agent to run", || s.codex.runs() == 2);
    s.call("thread.stop", json!({ "id": c.thread })).unwrap();
    s.wait_for(&c.thread, |t| t.state == ThreadState::Idle);
    assert_eq!(s.engine.activity().running, 1);
    refused(
        s.preview(&c.thread, Some(1)),
        ApiCode::Busy,
        RESTORE_BUSY_TEXT,
    );
    refused(remove(&s), ApiCode::Busy, COPY_BUSY_TEXT);
    s.codex.hold(false);
    s.wait_until("the worker to return", || s.engine.activity().running == 0);
    s.codex.stubborn.store(false, Ordering::SeqCst);
    s.preview(&c.thread, Some(1)).unwrap();

    // An agent that keeps commands between turns, and whose commands could not be listed since
    // the last turn ended: what they write is not known.
    s.codex.keeps.store(true, Ordering::SeqCst);
    s.codex.unlisted.store(true, Ordering::SeqCst);
    s.turn(&c.thread, || {});
    std::thread::sleep(Duration::from_millis(200));
    refused(
        s.preview(&c.thread, Some(1)),
        ApiCode::Busy,
        RESTORE_BUSY_TEXT,
    );
    refused(remove(&s), ApiCode::Busy, COPY_BUSY_TEXT);
    // Listed at last: none run.
    s.codex.unlisted.store(false, Ordering::SeqCst);
    s.wait_until("the commands to be listed", || {
        s.preview(&c.thread, Some(1)).is_ok()
    });
    remove(&s).unwrap();
}

#[test]
fn a_restore_waits_while_a_message_of_the_session_waits() {
    let s = Setup::new();
    let c = s.with_copy("app");
    s.turn(&c.thread, || c.write("a.txt", "two\n"));
    let preview = s.preview(&c.thread, Some(1)).unwrap();
    // A turn runs, a message waits behind it; the turn is stopped, so the message stays.
    s.codex.hold(true);
    s.send(&c.thread);
    s.wait_until("the agent to run", || s.codex.runs() == 2);
    s.send(&c.thread);
    s.call("thread.stop", json!({ "id": c.thread })).unwrap();
    s.wait_for(&c.thread, |t| t.state == ThreadState::Idle);
    s.codex.hold(false);
    s.wait_until("the worker to return", || s.engine.activity().running == 0);
    let queued = s
        .engine
        .with_store(|store| store.queued(&c.thread))
        .unwrap();
    assert_eq!(queued.len(), 1);
    refused(
        s.preview(&c.thread, Some(1)),
        ApiCode::Busy,
        RESTORE_WAITING_TEXT,
    );
    refused(
        s.apply(&c.thread, Some(1), preview["fingerprint"].as_str().unwrap()),
        ApiCode::Busy,
        RESTORE_WAITING_TEXT,
    );
    s.call(
        "queue.remove",
        json!({ "threadId": c.thread, "messageId": queued[0].id }),
    )
    .unwrap();

    // A message that goes out by itself later waits too.
    let later = Continuation {
        thread_id: c.thread.clone(),
        at: i64::MAX,
        by: None,
        target: ContinueTarget::Retry(queued[0].id.clone()),
        full: false,
    };
    let continues = |later: Option<&Continuation>| {
        s.engine
            .with_store(|store| store.set_continuation(&c.thread, later))
            .unwrap();
    };
    continues(Some(&later));
    refused(
        s.preview(&c.thread, Some(1)),
        ApiCode::Busy,
        RESTORE_WAITING_TEXT,
    );
    continues(None);
    s.restore(&c.thread, Some(1)).unwrap();
    // The undo does not wait for it.
    continues(Some(&later));
    s.restore(&c.thread, None).unwrap();
    assert_eq!(c.read("a.txt"), "two\n");
}

#[test]
fn a_second_restore_keeps_the_way_back_to_before_the_first() {
    let s = Setup::new();
    let c = s.with_copy("app");
    s.turn(&c.thread, || c.write("a.txt", "two\n"));
    s.turn(&c.thread, || c.write("a.txt", "three\n"));
    c.write("mine.txt", "written by hand\n");
    let before = (Setup::files(&c), s.status(&c));
    s.restore(&c.thread, Some(2)).unwrap();
    assert_eq!(c.read("a.txt"), "two\n");
    let thread = s.restore(&c.thread, Some(1)).unwrap();
    assert_eq!(thread.restore.unwrap().turn, 1);
    assert_eq!(c.read("a.txt"), "one\n");

    let thread = s.restore(&c.thread, None).unwrap();
    assert_eq!((Setup::files(&c), s.status(&c)), before);
    assert_eq!(thread.restore, None);
}

#[cfg(unix)]
#[test]
fn a_restore_is_on_record_as_part_way_before_it_changes_the_copy() {
    let s = Setup::new();
    let c = s.with_copy("app");
    s.turn(&c.thread, || c.write("a.txt", "two\n"));
    let preview = s.preview(&c.thread, Some(1)).unwrap();
    std::fs::write(c.marker("slow-write"), "").unwrap();
    std::thread::scope(|scope| {
        let applying =
            scope.spawn(|| s.apply(&c.thread, Some(1), preview["fingerprint"].as_str().unwrap()));
        s.wait_until("git writing the files", || c.marker("writing").exists());
        // Relay ending here would find this when it starts again, with the recovery point.
        assert_eq!(c.read("a.txt"), "two\n");
        let restore = s.thread(&c.thread).restore.unwrap();
        assert_eq!((restore.turn, restore.partial), (1, true));
        assert!(
            s.refs(&c.folder, &c.thread)
                .contains(&"recovery".to_owned())
        );
        let done = applying.join().unwrap().unwrap().restore.unwrap();
        assert_eq!((done.turn, done.partial), (1, false));
    });
}

#[test]
fn what_the_owner_s_git_ignores_is_in_no_point_and_no_restore_touches_it() {
    let s = Setup::new();
    let c = s.with_copy("app");
    s.turn(&c.thread, || {
        c.write("a.txt", "two\n");
        // Made during the turn: a restore that counted it would delete it.
        c.write(".env", "TOKEN=made-up\n");
    });
    let points = s.points(&c.thread);
    let end = point(&points, 1, PointKind::End).unwrap().commit.clone();
    let held = s.git(&c.folder, &["ls-tree", "-r", "--name-only", &end.unwrap()]);
    assert!(!held.lines().any(|path| path == ".env"), "{held}");
    let preview = s.preview(&c.thread, Some(1)).unwrap();
    assert_eq!(
        Setup::listed(&preview),
        [("a.txt".to_owned(), "changed".to_owned(), false)]
    );
    s.restore(&c.thread, Some(1)).unwrap();
    assert_eq!(c.read(".env"), "TOKEN=made-up\n");
    // Counted as ignored where the copy is looked at before it is deleted.
    let found = s
        .call("worktree.inspect", json!({ "threadId": c.thread }))
        .unwrap();
    assert_eq!(found["worktree"]["ignored"], 1);
    assert_eq!(found["worktree"]["changed"], 0);
    // And git, which looks for changes itself, deletes it with that.
    s.call(
        "worktree.remove",
        json!({ "threadId": c.thread, "fingerprint": found["worktree"]["fingerprint"] }),
    )
    .unwrap();
    assert!(!c.real.exists());
}

#[test]
fn a_repository_made_in_the_copy_during_a_turn_stops_its_restore() {
    let s = Setup::new();
    let c = s.with_copy("app");
    s.turn(&c.thread, || {
        c.write("a.txt", "two\n");
        c.write("vendor/lib/lib.txt", "lib\n");
        let inner = c.path("vendor/lib");
        s.git(&inner, &["init", "-q"]);
        s.git(&inner, &["add", "-A"]);
        s.git(&inner, &["commit", "-q", "-m", "Cloned"]);
    });
    refused(
        s.preview(&c.thread, Some(1)),
        ApiCode::Invalid,
        TYPE_CHANGED_TEXT,
    );
    assert_eq!(c.read("a.txt"), "two\n");
    assert_eq!(c.read("vendor/lib/lib.txt"), "lib\n");
    assert_eq!(s.refs(&c.folder, &c.thread), ["1/end", "1/start"]);
}

#[test]
fn a_path_ignored_since_the_preview_is_still_compared_and_the_undo_takes_it_away() {
    let s = Setup::new();
    let c = s.with_copy("app");
    // The owner's, there before the turn; the agent deletes it.
    c.write("notes.txt", "mine\n");
    s.turn(&c.thread, || {
        std::fs::remove_file(c.path("notes.txt")).unwrap();
        c.write("a.txt", "two\n");
    });
    let preview = s.preview(&c.thread, Some(1)).unwrap();
    assert!(Setup::listed(&preview).contains(&("notes.txt".to_owned(), "back".to_owned(), false)));
    // Ignored from now on, by the repository's own exclude file.
    let exclude = c.folder.join(".git/info/exclude");
    std::fs::create_dir_all(exclude.parent().unwrap()).unwrap();
    std::fs::write(&exclude, "notes.txt\n").unwrap();
    let thread = s
        .apply(&c.thread, Some(1), preview["fingerprint"].as_str().unwrap())
        .unwrap();
    assert_eq!(thread.restore.map(|r| r.partial), Some(false));
    assert_eq!(c.read("notes.txt"), "mine\n");

    // The undo takes away what the restore put back, ignored or not.
    let undo = s.preview(&c.thread, None).unwrap();
    assert!(Setup::listed(&undo).contains(&("notes.txt".to_owned(), "gone".to_owned(), false)));
    s.apply(&c.thread, None, undo["fingerprint"].as_str().unwrap())
        .unwrap();
    assert!(!c.path("notes.txt").exists());
    assert_eq!(c.read("a.txt"), "two\n");
    assert_eq!(s.thread(&c.thread).restore, None);
}

#[test]
fn an_undo_that_stops_part_way_says_so() {
    let s = Setup::new();
    let c = s.with_copy("app");
    s.turn(&c.thread, || c.write("ro/f.txt", "two\n"));
    s.restore(&c.thread, Some(1)).unwrap();
    assert_eq!(c.read("ro/f.txt"), "one\n");
    // The undo cannot write the agent's file back.
    let stuck = c.stuck();
    let refusal = s.restore(&c.thread, None);
    drop(stuck);
    refused(refusal, ApiCode::Invalid, PART_WAY_TEXT);
    let restore = s.thread(&c.thread).restore.unwrap();
    assert_eq!((restore.turn, restore.partial), (1, true));
    // Tried again, it is done.
    s.restore(&c.thread, None).unwrap();
    assert_eq!(c.read("ro/f.txt"), "two\n");
    assert_eq!(s.thread(&c.thread).restore, None);
}

#[test]
fn a_file_marked_assume_unchanged_is_still_read_and_a_sparse_copy_gets_no_point() {
    let s = Setup::new();
    let c = s.with_copy("app");
    s.git(&c.real, &["update-index", "--assume-unchanged", "a.txt"]);
    s.turn(&c.thread, || c.write("a.txt", "two\n"));
    let preview = s.preview(&c.thread, Some(1)).unwrap();
    assert_eq!(
        Setup::listed(&preview),
        [("a.txt".to_owned(), "changed".to_owned(), false)]
    );
    s.apply(&c.thread, Some(1), preview["fingerprint"].as_str().unwrap())
        .unwrap();
    assert_eq!(c.read("a.txt"), "one\n");

    // A copy git checks out only in part: its points could not hold what is on disk.
    let sparse = s.with_copy("sparse");
    s.git(&sparse.real, &["update-index", "--skip-worktree", "b.txt"]);
    s.turn(&sparse.thread, || sparse.write("a.txt", "two\n"));
    let points = s.points(&sparse.thread);
    assert_eq!(
        point(&points, 1, PointKind::Start).map(|p| p.state),
        Some(PointState::Failed)
    );
    refused(
        s.preview(&sparse.thread, Some(1)),
        ApiCode::Invalid,
        NO_POINT_TEXT,
    );
    s.git(
        &sparse.real,
        &["update-index", "--no-skip-worktree", "b.txt"],
    );
    s.git(&sparse.folder, &["config", "core.sparseCheckout", "true"]);
    s.turn(&sparse.thread, || sparse.write("a.txt", "three\n"));
    refused(
        s.preview(&sparse.thread, Some(2)),
        ApiCode::Invalid,
        NO_POINT_TEXT,
    );
}

#[test]
fn a_restore_leaves_no_mark_of_the_turn_in_the_index() {
    let s = Setup::new();
    let c = s.with_copy("app");
    c.write("empty.txt", "");
    s.git(&c.real, &["add", "empty.txt"]);
    s.git(&c.real, &["commit", "-q", "-m", "Empty"]);
    s.turn(&c.thread, || {
        c.write("a.txt", "two\n");
        s.git(&c.real, &["update-index", "--assume-unchanged", "a.txt"]);
        // No longer in the index, but named there: git stores it as it does an empty file.
        s.git(&c.real, &["rm", "-q", "--cached", "empty.txt"]);
        s.git(&c.real, &["add", "-N", "empty.txt"]);
    });
    s.restore(&c.thread, Some(1)).unwrap();
    assert_eq!(c.read("a.txt"), "one\n");
    assert_eq!(s.git(&c.real, &["status", "--porcelain"]), "");
    let marked = s.git(&c.real, &["ls-files", "-v"]);
    assert!(marked.lines().all(|l| l.starts_with("H ")), "{marked}");
}

#[test]
fn a_name_that_comes_back_beside_one_that_differs_only_in_case_is_refused() {
    let s = Setup::new();
    let c = s.with_copy("app");
    c.write("Notes.txt", "mine\n");
    s.turn(&c.thread, || {
        std::fs::remove_file(c.path("Notes.txt")).unwrap();
        c.write("notes.txt", "the agent's\n");
    });
    let files = Setup::files(&c);
    refused(
        s.preview(&c.thread, Some(1)),
        ApiCode::Invalid,
        TYPE_CHANGED_TEXT,
    );
    assert_eq!(Setup::files(&c), files);
}

#[test]
fn points_that_got_old_while_relay_was_closed_go_when_it_starts() {
    let s = Setup::new();
    let c = s.with_copy("app");
    s.turn(&c.thread, || c.write("a.txt", "two\n"));
    assert_eq!(s.refs(&c.folder, &c.thread).len(), 2);
    s.engine.shutdown();

    // Made long ago, as the store keeps them.
    let store_dir = s.dir.path().join("store");
    let store = Store::open(&store_dir, LockBy::Cli).unwrap();
    for mut point in store.restore_points(&c.thread).unwrap() {
        point.at = 1;
        store.save_restore_point(&point).unwrap();
    }
    let mut providers: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
    providers.insert(Agent::Codex, s.codex.clone());
    let engine = rights::allowing(Engine::new(store, providers).unwrap());
    s.wait_until("the old points to go", || {
        engine
            .with_store(|store| store.restore_points(&c.thread))
            .unwrap()
            .is_empty()
    });
    assert!(s.refs(&c.folder, &c.thread).is_empty());
    refused(
        engine.call(
            &Caller::Desktop,
            "restore.preview",
            json!({ "threadId": c.thread, "turn": 1 }),
        ),
        ApiCode::Invalid,
        POINT_DROPPED_TEXT,
    );
    engine.shutdown();
}
