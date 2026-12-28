//! A local commit from the Changes panel, on real temporary repositories: the git side
//! (`relay_agents::commit`) with an owner's configuration of each test's own (its `HOME` and
//! `XDG_CONFIG_HOME`, passed in the environment), and `commit.preview`, `commit.stage` and
//! `commit.apply` through `Engine::call`.
//!
//! The engine reads this process's environment, so before any test runs git, one `HOME` (whose
//! `.gitconfig` names the owner) and one `XDG_CONFIG_HOME` are set for the whole binary, and one
//! `git` is placed first on `PATH`: a script that runs the real git. A `commit-tree` whose work
//! tree `<w>` has, beside it,
//! - `<w>.slow-commit`: marks `<w>.committing` and waits two seconds first;
//! - `<w>.move-head`: first points `HEAD` at the commit that file names, as another git command
//!   would between Relay's check and its `update-ref`;
//! - `<w>.switch-head`: first points `HEAD` at the branch that file names, as `git switch` would.
//!
//! An `update-ref` whose work tree has `<w>.fail-update` beside it updates the ref and then fails.
//! A `diff --text` whose work tree has `<w>.fail-text` beside it fails.
//! Every call whose work tree has `<w>.args` beside it adds its command line to that file.
//!
//! Windows runs no such script: there the real git runs, and the tests that need the script are
//! left out.

#[path = "support/rights.rs"]
mod rights;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use relay_agents::api::{ApiCode, ApiError, CommitApplyAnswer, CommitPreviewAnswer};
use relay_agents::commit::{
    self, COMMIT_BUSY_TEXT, COMMIT_CHANGED_TEXT, COMMIT_DESKTOP_ONLY_TEXT, CommitFile,
    CommitPreview, Folder, LOCKED_TEXT, MAX_MESSAGE, NESTED_TEXT, Refusal, Staged, Unstaged,
};
use relay_agents::engine::Engine;
use relay_agents::env::Env;
use relay_agents::model::{Agent, Caller, Capabilities, Model, Thread, ThreadState};
use relay_agents::provider::{Provider, Sink, Stop, TurnEnd, TurnRequest};
use relay_agents::providers::fake::FakeProvider;
use relay_agents::restore::RESTORE_BUSY_TEXT;
use relay_agents::store::Store;
use relay_agents::worktrees::{COPY_BUSY_TEXT, COPY_DELETED_TEXT, NOT_A_REPOSITORY_TEXT};
use relay_core::fs_util::real_path;
use relay_core::process_lock::LockBy;
use serde_json::{Value, json};
use tempfile::TempDir;

const WAIT: Duration = Duration::from_secs(30);
const NAME: &str = "Test Owner";
const EMAIL: &str = "owner@example.com";
const KEY_LINE: &str = "-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXktdjEAAAAA\n";

/// The real git, found before the script is put first on `PATH`.
fn real_git() -> &'static Path {
    static REAL: OnceLock<PathBuf> = OnceLock::new();
    REAL.get_or_init(|| {
        let env: Env = std::env::vars().collect();
        relay_agents::delegate::find_executable(&env, "git").expect("git is installed")
    })
}

/// Sets this binary's `HOME`, `XDG_CONFIG_HOME` and `PATH` once, before any test starts an
/// engine or a child process.
fn prepare() {
    static DONE: OnceLock<()> = OnceLock::new();
    DONE.get_or_init(|| {
        let root = tempfile::tempdir().unwrap().keep();
        let home = root.join("home");
        let xdg = root.join("xdg");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&xdg).unwrap();
        std::fs::write(
            home.join(".gitconfig"),
            format!("[user]\n\tname = {NAME}\n\temail = {EMAIL}\n"),
        )
        .unwrap();
        #[cfg(unix)]
        {
            let real = real_git().display().to_string();
            let bin = root.join("bin");
            std::fs::create_dir_all(&bin).unwrap();
            let script = bin.join("git");
            std::fs::write(
                &script,
                format!(
                    "#!/bin/sh\n\
                     for a in \"$@\"; do case \"$a\" in --work-tree=*) w=\"${{a#--work-tree=}}\";; esac; done\n\
                     if [ -n \"$w\" ] && [ -e \"$w.args\" ]; then printf '%s\\n' \"$*\" >> \"$w.args\"; fi\n\
                     case \" $* \" in *\" commit-tree \"*)\n\
                     if [ -e \"$w.slow-commit\" ]; then : > \"$w.committing\"; sleep 2; fi\n\
                     if [ -e \"$w.move-head\" ]; then '{real}' -C \"$w\" -c core.hooksPath=/dev/null \
                     update-ref HEAD \"$(cat \"$w.move-head\")\"; fi\n\
                     if [ -e \"$w.switch-head\" ]; then '{real}' -C \"$w\" -c core.hooksPath=/dev/null \
                     symbolic-ref HEAD \"refs/heads/$(cat \"$w.switch-head\")\"; fi;;\n\
                     *\" --text \"*) if [ -e \"$w.fail-text\" ]; then exit 1; fi;;\n\
                     *\" update-ref \"*) if [ -e \"$w.fail-update\" ]; then '{real}' \"$@\"; exit 1; fi;;\n\
                     esac\n\
                     exec '{real}' \"$@\"\n"
                ),
            )
            .unwrap();
            runnable(&script);
            let path = std::env::var("PATH").unwrap_or_default();
            // SAFETY: as below.
            unsafe { std::env::set_var("PATH", format!("{}:{path}", bin.display())) };
        }
        // SAFETY: set once, before this test binary starts an engine or any child process.
        unsafe {
            std::env::set_var("HOME", &home);
            std::env::set_var("XDG_CONFIG_HOME", &xdg);
        }
    });
}

/// Marks the script at `path` as one that can be run; Windows has no such mark.
fn runnable(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    #[cfg(not(unix))]
    let _ = path;
}

/// A test's own owner: a `HOME` whose `.gitconfig` is `config`, and an empty `XDG_CONFIG_HOME`.
struct Owner {
    dir: TempDir,
    env: Env,
}

impl Owner {
    fn new(config: &str) -> Owner {
        prepare();
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let xdg = dir.path().join("xdg");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&xdg).unwrap();
        std::fs::write(home.join(".gitconfig"), config).unwrap();
        let mut env: Env = std::env::vars().collect();
        env.insert("HOME".to_owned(), home.display().to_string());
        env.insert("XDG_CONFIG_HOME".to_owned(), xdg.display().to_string());
        Owner { dir, env }
    }

    /// An owner git knows by name and email.
    fn known() -> Owner {
        Owner::new(&identity())
    }

    fn home(&self) -> PathBuf {
        self.dir.path().join("home")
    }

    /// A repository at `<tmp>/<name>`, resolved, whose first commit has `a.txt` … `e.txt` and
    /// `old.txt`, on `main`.
    fn repo(&self, name: &str) -> PathBuf {
        let folder = self.dir.path().join(name);
        std::fs::create_dir_all(&folder).unwrap();
        let folder = real_path(&folder).unwrap();
        git(&folder, &["init", "-q"]);
        for file in ["a.txt", "b.txt", "c.txt", "d.txt", "e.txt", "old.txt"] {
            std::fs::write(folder.join(file), format!("{file}\nline two\n")).unwrap();
        }
        git(&folder, &["add", "-A"]);
        git(&folder, &["commit", "-q", "-m", "First commit"]);
        folder
    }

    /// A repository at `<tmp>/<name>` with no commit yet.
    fn empty_repo(&self, name: &str) -> PathBuf {
        let folder = self.dir.path().join(name);
        std::fs::create_dir_all(&folder).unwrap();
        let folder = real_path(&folder).unwrap();
        git(&folder, &["init", "-q"]);
        folder
    }

    fn preview(&self, folder: &Path) -> Result<CommitPreview, Refusal> {
        commit::preview(&at(folder), &self.env)
    }

    fn stage(
        &self,
        folder: &Path,
        paths: &[&str],
        staged: bool,
        fingerprint: &str,
    ) -> Result<CommitPreview, Refusal> {
        let paths: Vec<String> = paths.iter().map(|p| (*p).to_owned()).collect();
        commit::stage(&at(folder), &paths, staged, fingerprint, &self.env)
    }

    /// Stages `paths` from a fresh preview.
    fn stage_now(&self, folder: &Path, paths: &[&str], staged: bool) -> CommitPreview {
        let fingerprint = self.preview(folder).unwrap().fingerprint;
        self.stage(folder, paths, staged, &fingerprint).unwrap()
    }

    fn apply(
        &self,
        folder: &Path,
        message: &str,
        fingerprint: &str,
    ) -> Result<commit::Committed, Refusal> {
        commit::apply(&at(folder), message, fingerprint, &self.env)
    }
}

fn identity() -> String {
    format!("[user]\n\tname = {NAME}\n\temail = {EMAIL}\n")
}

fn at(folder: &Path) -> Folder<'_> {
    Folder {
        path: folder,
        record: None,
    }
}

/// The real git in `dir`, with no configuration but an identity of its own; its output.
fn git(dir: &Path, args: &[&str]) -> String {
    let done = git_command(dir, args);
    assert!(
        done.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&done.stderr)
    );
    String::from_utf8_lossy(&done.stdout).trim().to_owned()
}

fn git_command(dir: &Path, args: &[&str]) -> std::process::Output {
    Command::new(real_git())
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args([
            "-c",
            "init.defaultBranch=main",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap()
}

fn write(folder: &Path, path: &str, text: &str) {
    let path = folder.join(path);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn executable(path: &Path, script: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, script).unwrap();
    runnable(path);
}

/// `path` as a value in a git configuration file, or in a shell's command: with `/` between its
/// parts, since a `\` there starts an escape.
fn config_path(path: &Path) -> String {
    path.display().to_string().replace('\\', "/")
}

fn file<'a>(preview: &'a CommitPreview, path: &str) -> &'a CommitFile {
    preview
        .files
        .iter()
        .find(|file| file.path == path)
        .unwrap_or_else(|| panic!("{path} is not listed: {:?}", preview.files))
}

fn listed(preview: &CommitPreview, path: &str) -> bool {
    preview.files.iter().any(|file| file.path == path)
}

/// `(staged, unstaged)` of `path`.
fn parts(preview: &CommitPreview, path: &str) -> (Option<Staged>, Option<Unstaged>) {
    let file = file(preview, path);
    (file.staged, file.unstaged)
}

// The git side: a preview.

#[test]
fn a_preview_lists_what_is_staged_and_what_is_not() {
    let owner = Owner::known();
    let folder = owner.repo("app");
    write(&folder, "a.txt", "a.txt\nline two\nline three\n");
    write(&folder, "new.txt", "one\ntwo\n");
    write(&folder, "bin.dat", "\0\x01\x02binary\0");
    write(&folder, "e.txt", "e staged\n");
    git(&folder, &["add", "a.txt", "new.txt", "bin.dat", "e.txt"]);
    git(&folder, &["rm", "-q", "b.txt"]);
    git(&folder, &["mv", "old.txt", "renamed.txt"]);
    write(&folder, "e.txt", "e staged\nand not staged\n");
    write(&folder, "c.txt", "c changed, not staged\n");
    std::fs::remove_file(folder.join("d.txt")).unwrap();
    write(&folder, "u.txt", "untracked\n");

    let preview = owner.preview(&folder).unwrap();
    use Staged as S;
    use Unstaged as U;
    assert_eq!(parts(&preview, "new.txt"), (Some(S::Added), None));
    assert_eq!(parts(&preview, "a.txt"), (Some(S::Modified), None));
    assert_eq!(parts(&preview, "b.txt"), (Some(S::Deleted), None));
    assert_eq!(parts(&preview, "renamed.txt"), (Some(S::Renamed), None));
    assert_eq!(
        file(&preview, "renamed.txt").old_path.as_deref(),
        Some("old.txt")
    );
    assert!(!listed(&preview, "old.txt"));
    assert_eq!(parts(&preview, "c.txt"), (None, Some(U::Modified)));
    assert_eq!(parts(&preview, "d.txt"), (None, Some(U::Deleted)));
    assert_eq!(parts(&preview, "u.txt"), (None, Some(U::Untracked)));
    assert_eq!(
        parts(&preview, "e.txt"),
        (Some(S::Modified), Some(U::Modified))
    );

    // Counts are of the staged part; none for a binary file or with nothing staged.
    let counts = |path| {
        let file = file(&preview, path);
        (file.added, file.removed)
    };
    assert_eq!(counts("a.txt"), (Some(1), Some(0)));
    assert_eq!(counts("new.txt"), (Some(2), Some(0)));
    assert_eq!(counts("b.txt"), (Some(0), Some(2)));
    assert_eq!(counts("e.txt"), (Some(1), Some(2)));
    assert_eq!(counts("bin.dat"), (None, None));
    assert_eq!(counts("c.txt"), (None, None));
    assert_eq!(counts("u.txt"), (None, None));

    // The diff holds exactly the staged part, with Changes' prefixes.
    assert!(preview.diff.contains("diff --git a/a.txt b/a.txt"));
    assert!(preview.diff.contains("+line three"));
    assert!(preview.diff.contains("+e staged"));
    assert!(!preview.diff.contains("and not staged"));
    assert!(!preview.diff.contains("c changed"));
    assert!(!preview.diff.contains("untracked"));
    assert!(preview.diff.contains("rename from old.txt"));
    assert!(!preview.diff_cut);

    let head = git(&folder, &["rev-parse", "HEAD"]);
    let found = preview.head.clone().unwrap();
    assert_eq!(found.commit, head);
    assert_eq!(found.short, git(&folder, &["rev-parse", "--short", "HEAD"]));
    assert_eq!(found.subject, "First commit");
    assert_eq!(preview.branch.as_deref(), Some("main"));
    assert!(preview.default_branch);
    assert_eq!(
        (
            preview.identity.name.as_str(),
            preview.identity.email.as_str()
        ),
        (NAME, EMAIL)
    );
    assert!(preview.hooks.is_empty());

    // On the wire: what is absent or false is left out.
    let wire = serde_json::to_value(CommitPreviewAnswer {
        preview: preview.clone(),
    })
    .unwrap();
    let entry = |path: &str| {
        wire["preview"]["files"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["path"] == path)
            .unwrap()
            .as_object()
            .unwrap()
            .clone()
    };
    let keys = |path: &str| entry(path).keys().cloned().collect::<Vec<_>>();
    assert_eq!(keys("c.txt"), vec!["path", "unstaged"]);
    assert_eq!(keys("bin.dat"), vec!["path", "staged"]);
    assert_eq!(
        keys("renamed.txt"),
        vec!["path", "oldPath", "staged", "added", "removed"]
    );
    assert_eq!(entry("renamed.txt")["staged"], "renamed");
    assert_eq!(entry("u.txt")["unstaged"], "untracked");
    assert_eq!(wire["preview"]["defaultBranch"], true);
    assert!(wire["preview"].get("diffCut").is_none());
    assert_eq!(wire["preview"]["head"]["subject"], "First commit");
    assert_eq!(wire["preview"]["identity"]["email"], EMAIL);
    let back: CommitPreviewAnswer = serde_json::from_value(wire).unwrap();
    assert_eq!(back.preview, preview);
}

#[test]
fn a_long_staged_diff_is_cut_at_300_kb() {
    let owner = Owner::known();
    let folder = owner.repo("long");
    let line = "x".repeat(99) + "\n";
    write(&folder, "big.txt", &line.repeat(4_000));
    git(&folder, &["add", "big.txt"]);
    let preview = owner.preview(&folder).unwrap();
    assert!(preview.diff_cut);
    assert!(preview.diff.len() <= 300 * 1024);
    assert_eq!(file(&preview, "big.txt").added, Some(4_000));
    let wire = serde_json::to_value(&preview).unwrap();
    assert_eq!(wire["diffCut"], true);
}

#[test]
fn secrets_are_marked_by_name_and_by_content_but_never_through_a_link() {
    let owner = Owner::known();
    let folder = owner.repo("secrets");
    for name in [
        ".env",
        "config/.env.local",
        "certs/server.pem",
        "id_rsa",
        ".netrc",
        "store.P12",
    ] {
        write(&folder, name, "plain\n");
    }
    write(&folder, ".env.example", "plain\n");
    // Staged with a key, then written over without one: the staged content counts.
    write(&folder, "config.txt", KEY_LINE);
    git(&folder, &["add", "config.txt"]);
    write(&folder, "config.txt", "nothing here\n");
    // An untracked file with a key.
    write(&folder, "notes.txt", &format!("notes\n{KEY_LINE}"));
    // A link to a key outside the folder is not read.
    #[cfg(unix)]
    {
        let outside = owner.dir.path().join("outside.txt");
        std::fs::write(&outside, KEY_LINE).unwrap();
        std::os::unix::fs::symlink(&outside, folder.join("link.txt")).unwrap();
        assert!(!file(&owner.preview(&folder).unwrap(), "link.txt").secret);
    }
    write(&folder, "fine.txt", "-----BEGIN PUBLIC KEY-----\n");

    let preview = owner.preview(&folder).unwrap();
    for name in [
        ".env",
        "config/.env.local",
        "certs/server.pem",
        "id_rsa",
        ".netrc",
        "store.P12",
        "config.txt",
        "notes.txt",
    ] {
        assert!(file(&preview, name).secret, "{name}");
    }
    for name in [".env.example", "fine.txt"] {
        assert!(!file(&preview, name).secret, "{name}");
    }
    let wire = serde_json::to_value(&preview).unwrap();
    let files = wire["files"].as_array().unwrap();
    let of = |path: &str| files.iter().find(|f| f["path"] == path).unwrap();
    assert_eq!(of(".env")["secret"], true);
    assert!(of("fine.txt").get("secret").is_none());
}

#[test]
fn files_git_filters_are_marked() {
    let owner = Owner::known();
    let folder = owner.repo("filters");
    write(
        &folder,
        ".gitattributes",
        "*.psd filter=lfs diff=lfs -text\n",
    );
    write(&folder, "art.psd", "picture\n");
    write(&folder, "notes.txt", "text\n");
    let preview = owner.preview(&folder).unwrap();
    assert!(file(&preview, "art.psd").filtered);
    assert!(!file(&preview, "notes.txt").filtered);
    assert!(!file(&preview, ".gitattributes").filtered);
    let wire = serde_json::to_value(&preview).unwrap();
    for entry in wire["files"].as_array().unwrap() {
        assert_eq!(entry.get("filtered").is_some(), entry["path"] == "art.psd");
    }
}

#[test]
fn hooks_are_found_where_git_would_run_them() {
    let owner = Owner::known();
    let folder = owner.repo("hooks");
    let hooks = folder.join(".git/hooks");
    executable(&hooks.join("pre-commit"), "#!/bin/sh\nexit 0\n");
    executable(&hooks.join("post-commit"), "#!/bin/sh\nexit 0\n");
    // Not executable: git would not run it, but on Windows, where files have no such mark.
    std::fs::write(hooks.join("commit-msg"), "#!/bin/sh\nexit 0\n").unwrap();
    let preview = owner.preview(&folder).unwrap();
    if cfg!(windows) {
        assert_eq!(preview.hooks, ["pre-commit", "commit-msg", "post-commit"]);
    } else {
        assert_eq!(preview.hooks, ["pre-commit", "post-commit"]);
    }

    // The owner's `core.hooksPath` takes their place.
    let elsewhere = owner.dir.path().join("my-hooks");
    executable(&elsewhere.join("commit-msg"), "#!/bin/sh\nexit 0\n");
    executable(&elsewhere.join("prepare-commit-msg"), "#!/bin/sh\nexit 0\n");
    let with_path = Owner::new(&format!(
        "{}[core]\n\thooksPath = {}\n",
        identity(),
        config_path(&elsewhere)
    ));
    let preview = with_path.preview(&folder).unwrap();
    assert_eq!(preview.hooks, vec!["prepare-commit-msg", "commit-msg"]);

    // A relative one is taken from the folder.
    executable(&folder.join(".husky/pre-commit"), "#!/bin/sh\nexit 0\n");
    git(&folder, &["config", "core.hooksPath", ".husky"]);
    let preview = owner.preview(&folder).unwrap();
    assert_eq!(preview.hooks, vec!["pre-commit"]);
}

#[test]
fn the_default_branch_is_a_remote_s_head_or_else_main_or_master() {
    let owner = Owner::known();
    let folder = owner.repo("branches");
    assert!(owner.preview(&folder).unwrap().default_branch);
    git(&folder, &["checkout", "-q", "-b", "feature"]);
    let preview = owner.preview(&folder).unwrap();
    assert_eq!(preview.branch.as_deref(), Some("feature"));
    assert!(!preview.default_branch);
    git(&folder, &["checkout", "-q", "-b", "master"]);
    assert!(owner.preview(&folder).unwrap().default_branch);

    // A remote's `HEAD` names it.
    git(
        &folder,
        &["update-ref", "refs/remotes/origin/develop", "HEAD"],
    );
    git(
        &folder,
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/develop",
        ],
    );
    assert!(!owner.preview(&folder).unwrap().default_branch);
    git(&folder, &["checkout", "-q", "-b", "develop"]);
    assert!(owner.preview(&folder).unwrap().default_branch);

    // A detached `HEAD` has no branch.
    git(&folder, &["checkout", "-q", "--detach"]);
    let preview = owner.preview(&folder).unwrap();
    assert_eq!(preview.branch, None);
    assert!(!preview.default_branch);
    let wire = serde_json::to_value(&preview).unwrap();
    assert!(wire.get("branch").is_none());
    assert!(wire.get("defaultBranch").is_none());
}

#[test]
fn files_the_owner_ignores_in_their_own_excludes_file_are_not_listed() {
    let probe = Owner::known();
    let ignore = probe.home().join("ignore");
    std::fs::write(&ignore, "*.scratch\n").unwrap();
    let owner = Owner::new(&format!(
        "{}[core]\n\texcludesFile = {}\n",
        identity(),
        config_path(&ignore)
    ));
    let folder = owner.repo("excludes");
    write(&folder, "notes.scratch", "mine\n");
    write(&folder, "kept.txt", "listed\n");
    let preview = owner.preview(&folder).unwrap();
    assert!(!listed(&preview, "notes.scratch"));
    assert!(listed(&preview, "kept.txt"));
    // Without it, the file is listed.
    let preview = Owner::known().preview(&folder).unwrap();
    assert!(listed(&preview, "notes.scratch"));
}

#[test]
fn files_the_owner_ignores_in_git_s_default_file_are_not_listed_or_staged() {
    // git's default ignore file, in an `XDG_CONFIG_HOME` that is not `~/.config`.
    let owner = Owner::known();
    let xdg = owner.dir.path().join("xdg");
    write(&xdg, "git/ignore", "*.scratch\n");
    // The configuration beside it is not the runner's to read.
    write(&xdg, "git/config", "[core]\n\tbare = true\n");
    let folder = owner.repo("xdg-ignore");
    write(&folder, "notes.scratch", "mine\n");
    write(&folder, "kept.txt", "listed\n");
    let preview = owner.preview(&folder).unwrap();
    assert!(!listed(&preview, "notes.scratch"));
    assert!(listed(&preview, "kept.txt"));
    assert_eq!(
        owner.stage(&folder, &["notes.scratch"], true, &preview.fingerprint),
        Err(Refusal::Changed)
    );
}

#[test]
fn a_preview_refuses_conflicts_a_missing_identity_signing_and_too_many_files() {
    let owner = Owner::known();
    let folder = owner.repo("refusals");
    git(&folder, &["checkout", "-q", "-b", "other"]);
    write(&folder, "a.txt", "theirs\n");
    git(&folder, &["commit", "-q", "-am", "Theirs"]);
    git(&folder, &["checkout", "-q", "main"]);
    write(&folder, "a.txt", "ours\n");
    git(&folder, &["commit", "-q", "-am", "Ours"]);
    assert!(
        !git_command(&folder, &["merge", "-q", "other"])
            .status
            .success()
    );
    assert_eq!(owner.preview(&folder), Err(Refusal::Conflicts));
    assert_eq!(Refusal::Conflicts.text(), commit::UNRESOLVED_TEXT);
    git(&folder, &["merge", "--abort"]);
    assert!(owner.preview(&folder).is_ok());

    let nameless = Owner::new(&format!("[user]\n\tname = {NAME}\n"));
    assert_eq!(nameless.preview(&folder), Err(Refusal::NoIdentity));
    let empty_email = Owner::new(&format!("[user]\n\tname = {NAME}\n\temail =\n"));
    assert_eq!(empty_email.preview(&folder), Err(Refusal::NoIdentity));
    // The repository's own settings count too.
    git(&folder, &["config", "user.email", "repo@example.com"]);
    assert_eq!(
        nameless.preview(&folder).unwrap().identity.email,
        "repo@example.com"
    );
    git(&folder, &["config", "--unset", "user.email"]);

    let signs = Owner::new(&format!("{}[commit]\n\tgpgsign = true\n", identity()));
    assert_eq!(signs.preview(&folder), Err(Refusal::Signs));
    let unsigned = Owner::new(&format!("{}[commit]\n\tgpgsign = false\n", identity()));
    assert!(unsigned.preview(&folder).is_ok());

    // Through `XDG_CONFIG_HOME` too.
    let xdg_owner = Owner::new("");
    let xdg = PathBuf::from(&xdg_owner.env["XDG_CONFIG_HOME"]);
    write(&xdg, "git/config", &identity());
    assert!(xdg_owner.preview(&folder).is_ok());

    for i in 0..=commit::MAX_ENTRIES {
        std::fs::write(folder.join(format!("many-{i}.txt")), "x").unwrap();
    }
    assert_eq!(owner.preview(&folder), Err(Refusal::TooMany));
}

// The git side: staging and unstaging.

#[test]
fn staging_and_unstaging_move_exactly_the_paths_asked_read_literally() {
    let owner = Owner::known();
    let folder = owner.repo("stage");
    write(&folder, "a.txt", "changed\n");
    write(&folder, "c.txt", "changed too\n");
    std::fs::remove_file(folder.join("d.txt")).unwrap();
    write(&folder, "with space.txt", "spaced\n");
    write(&folder, "star[XY].txt", "a star\n");
    write(&folder, "starX.txt", "a glob would take this\n");

    let preview = owner.stage_now(
        &folder,
        &["a.txt", "d.txt", "with space.txt", "star[XY].txt"],
        true,
    );
    use Staged as S;
    use Unstaged as U;
    assert_eq!(parts(&preview, "a.txt"), (Some(S::Modified), None));
    assert_eq!(parts(&preview, "d.txt"), (Some(S::Deleted), None));
    assert_eq!(parts(&preview, "with space.txt"), (Some(S::Added), None));
    assert_eq!(parts(&preview, "star[XY].txt"), (Some(S::Added), None));
    assert_eq!(parts(&preview, "starX.txt"), (None, Some(U::Untracked)));
    assert_eq!(parts(&preview, "c.txt"), (None, Some(U::Modified)));

    let preview = owner.stage(
        &folder,
        &["a.txt", "d.txt", "star[XY].txt"],
        false,
        &preview.fingerprint,
    );
    let preview = preview.unwrap();
    assert_eq!(parts(&preview, "a.txt"), (None, Some(U::Modified)));
    assert_eq!(parts(&preview, "d.txt"), (None, Some(U::Deleted)));
    assert_eq!(parts(&preview, "star[XY].txt"), (None, Some(U::Untracked)));
    assert_eq!(parts(&preview, "with space.txt"), (Some(S::Added), None));
    assert_eq!(parts(&preview, "starX.txt"), (None, Some(U::Untracked)));

    // No path changes nothing.
    let same = owner
        .stage(&folder, &[], true, &preview.fingerprint)
        .unwrap();
    assert_eq!(same, preview);
    assert_eq!(parts(&same, "starX.txt"), (None, Some(U::Untracked)));
}

/// A repository at `folder` with one commit of `inside.txt`.
fn nested_repo(folder: &Path) {
    std::fs::create_dir_all(folder).unwrap();
    git(folder, &["init", "-q"]);
    write(folder, "inside.txt", "inside\n");
    git(folder, &["add", "-A"]);
    git(folder, &["commit", "-q", "-m", "Inside"]);
}

#[test]
fn staging_a_file_that_is_a_folder_now_stages_only_its_deletion() {
    let owner = Owner::known();
    for (name, asked) in [
        ("folder-alone", &["c.txt"][..]),
        ("folder-in-a-list", &["a.txt", "c.txt", "d.txt"]),
    ] {
        let folder = owner.repo(name);
        write(&folder, ".gitattributes", "*.bin filter=lfs\n");
        git(&folder, &["add", "-A"]);
        git(&folder, &["commit", "-q", "-m", "Attributes"]);
        write(&folder, "a.txt", "changed\n");
        // `c.txt` is a folder now, and `d.txt` another repository.
        std::fs::remove_file(folder.join("c.txt")).unwrap();
        write(&folder, "c.txt/.env", "TOKEN=made-up\n");
        write(&folder, "c.txt/large.bin", "picture\n");
        nested_repo(&folder.join("c.txt/inner"));
        std::fs::remove_file(folder.join("d.txt")).unwrap();
        nested_repo(&folder.join("d.txt"));

        owner.stage_now(&folder, asked, true);
        let staged = git(&folder, &["diff", "--cached", "--name-status"]);
        let wanted: Vec<String> = asked
            .iter()
            .map(|path| format!("{}\t{path}", if *path == "a.txt" { "M" } else { "D" }))
            .collect();
        assert_eq!(staged.lines().collect::<Vec<_>>(), wanted);
        assert!(!git(&folder, &["ls-files", "-s"]).contains("160000"));
        // And back: the entries `HEAD` has, whatever is on disk.
        owner.stage_now(&folder, asked, false);
        assert_eq!(git(&folder, &["diff", "--cached", "--name-status"]), "");
    }
}

#[test]
fn staging_and_unstaging_leave_what_a_folder_of_the_same_name_holds() {
    let owner = Owner::known();
    let folder = owner.repo("folder-swap");
    write(&folder, "d/one.txt", "one\n");
    write(&folder, "d/two.txt", "two\n");
    git(&folder, &["add", "-A"]);
    git(&folder, &["commit", "-q", "-m", "A folder"]);
    // A file takes the folder's place: staging it takes the folder's files out, as git does.
    std::fs::remove_dir_all(folder.join("d")).unwrap();
    write(&folder, "d", "a file\n");
    let preview = owner.stage_now(&folder, &["d"], true);
    assert_eq!(parts(&preview, "d"), (Some(Staged::Added), None));
    assert_eq!(parts(&preview, "d/one.txt"), (Some(Staged::Deleted), None));
    // Only the file is unstaged; what else is staged stays.
    let preview = owner.stage_now(&folder, &["d"], false);
    assert_eq!(parts(&preview, "d"), (None, Some(Unstaged::Untracked)));
    assert_eq!(parts(&preview, "d/one.txt"), (Some(Staged::Deleted), None));

    // Before the first commit.
    let folder = owner.empty_repo("folder-swap-fresh");
    write(&folder, "d/one.txt", "one\n");
    git(&folder, &["add", "-A"]);
    std::fs::remove_dir_all(folder.join("d")).unwrap();
    write(&folder, "d", "a file\n");
    let preview = owner.stage_now(&folder, &["d"], false);
    assert_eq!(parts(&preview, "d").0, None);
    assert_eq!(parts(&preview, "d/one.txt").0, Some(Staged::Added));
}

#[test]
fn a_staged_rename_is_unstaged_with_both_its_paths() {
    let owner = Owner::known();
    let folder = owner.repo("rename");
    git(&folder, &["mv", "old.txt", "new.txt"]);
    let preview = owner.stage_now(&folder, &["new.txt", "old.txt"], false);
    assert_eq!(parts(&preview, "old.txt"), (None, Some(Unstaged::Deleted)));
    assert_eq!(
        parts(&preview, "new.txt"),
        (None, Some(Unstaged::Untracked))
    );
    // Staged again, by both paths: the rename comes back.
    let preview = owner.stage(&folder, &["new.txt", "old.txt"], true, &preview.fingerprint);
    let preview = preview.unwrap();
    let renamed = file(&preview, "new.txt");
    assert_eq!(renamed.staged, Some(Staged::Renamed));
    assert_eq!(renamed.old_path.as_deref(), Some("old.txt"));
    // Its old path alone has nothing more to stage.
    let preview = owner.stage(&folder, &["old.txt"], true, &preview.fingerprint);
    let preview = preview.unwrap();
    assert_eq!(file(&preview, "new.txt").staged, Some(Staged::Renamed));
}

#[test]
fn unstaging_works_before_the_first_commit() {
    let owner = Owner::known();
    let folder = owner.empty_repo("fresh");
    write(&folder, "first.txt", "one\n");
    write(&folder, "second.txt", "two\n");
    git(&folder, &["add", "-A"]);
    let preview = owner.preview(&folder).unwrap();
    assert_eq!(preview.head, None);
    assert_eq!(preview.branch.as_deref(), Some("main"));
    assert_eq!(file(&preview, "first.txt").added, Some(1));
    assert!(preview.diff.contains("+one"));
    let preview = owner.stage(&folder, &["first.txt"], false, &preview.fingerprint);
    let preview = preview.unwrap();
    assert_eq!(
        parts(&preview, "first.txt"),
        (None, Some(Unstaged::Untracked))
    );
    assert_eq!(parts(&preview, "second.txt"), (Some(Staged::Added), None));

    // A file whose staged content differs from its working-tree file (a mixed box) is unstaged
    // too, though git's own `rm --cached` would refuse it.
    write(&folder, "second.txt", "two, changed\n");
    let preview = owner.preview(&folder).unwrap();
    assert_eq!(
        parts(&preview, "second.txt"),
        (Some(Staged::Added), Some(Unstaged::Modified))
    );
    let preview = owner
        .stage(&folder, &["second.txt"], false, &preview.fingerprint)
        .unwrap();
    assert_eq!(
        parts(&preview, "second.txt"),
        (None, Some(Unstaged::Untracked))
    );
    assert_eq!(
        std::fs::read_to_string(folder.join("second.txt")).unwrap(),
        "two, changed\n",
        "the working-tree file is untouched"
    );
}

#[test]
fn a_secret_file_whose_only_change_is_its_deletion_can_be_staged_and_committed() {
    let owner = Owner::known();
    let folder = owner.repo("secret-gone");
    write(&folder, ".env", "TOKEN=x\n");
    write(&folder, "deploy.pem", "certificate\n");
    git(&folder, &["add", "-A"]);
    git(&folder, &["commit", "-q", "-m", "Secrets by mistake"]);
    std::fs::remove_file(folder.join(".env")).unwrap();
    git(&folder, &["rm", "-q", "--cached", "deploy.pem"]);
    let preview = owner.preview(&folder).unwrap();
    // `.env` is deleted in the working tree only; `deploy.pem` is staged as deleted, and its
    // file, still there, is listed again as untracked content: that one is a secret.
    assert_eq!(parts(&preview, ".env"), (None, Some(Unstaged::Deleted)));
    assert!(!file(&preview, ".env").secret);
    let pem: Vec<&CommitFile> = preview
        .files
        .iter()
        .filter(|file| file.path == "deploy.pem")
        .collect();
    assert!(
        pem.iter()
            .any(|file| file.staged == Some(Staged::Deleted) && !file.secret),
        "{pem:?}"
    );
    assert!(
        pem.iter()
            .any(|file| file.unstaged == Some(Unstaged::Untracked) && file.secret),
        "{pem:?}"
    );
    let preview = owner
        .stage(&folder, &[".env"], true, &preview.fingerprint)
        .unwrap();
    assert_eq!(parts(&preview, ".env"), (Some(Staged::Deleted), None));
    let done = owner
        .apply(&folder, "Remove the secrets", &preview.fingerprint)
        .unwrap();
    let tree = git(&folder, &["ls-tree", "--name-only", &done.commit]);
    assert!(!tree.lines().any(|name| name == ".env"), "{tree}");
    assert!(!tree.lines().any(|name| name == "deploy.pem"), "{tree}");
    // The file left in the working tree is still never staged.
    let preview = owner.preview(&folder).unwrap();
    assert_eq!(
        owner.stage(&folder, &["deploy.pem"], true, &preview.fingerprint),
        Err(Refusal::Secret)
    );
}

#[test]
fn a_key_that_is_taken_out_can_be_staged_and_one_that_is_put_in_cannot() {
    let owner = Owner::known();
    let folder = owner.repo("keys");
    write(&folder, "gone.txt", KEY_LINE);
    write(&folder, "edited.txt", &format!("before\n{KEY_LINE}"));
    git(&folder, &["add", "-A"]);
    git(&folder, &["commit", "-q", "-m", "Keys by mistake"]);
    std::fs::remove_file(folder.join("gone.txt")).unwrap();
    write(&folder, "edited.txt", "before\n");
    let preview = owner.stage_now(&folder, &["gone.txt", "edited.txt"], true);
    assert!(preview.files.iter().all(|file| !file.secret));
    owner
        .apply(&folder, "Take the keys out", &preview.fingerprint)
        .unwrap();

    // Staged, whatever the working-tree file holds: not committed, nor staged anew.
    write(&folder, "a.txt", KEY_LINE);
    git(&folder, &["add", "a.txt"]);
    write(&folder, "a.txt", "clean again\n");
    let preview = owner.preview(&folder).unwrap();
    assert!(file(&preview, "a.txt").secret);
    assert_eq!(
        owner.apply(&folder, "With a key", &preview.fingerprint),
        Err(Refusal::StagedSecret)
    );
    assert_eq!(
        owner.stage(&folder, &["a.txt"], true, &preview.fingerprint),
        Err(Refusal::Secret)
    );
}

#[test]
fn a_replacement_of_a_staged_object_hides_nothing() {
    let owner = Owner::known();
    let folder = owner.repo("replaced");
    write(&folder, "a.txt", KEY_LINE);
    git(&folder, &["add", "a.txt"]);
    let key = git(&folder, &["rev-parse", ":a.txt"]);
    write(&folder, "a.txt", "harmless\n");
    let harmless = git(&folder, &["hash-object", "-w", "a.txt"]);
    git(&folder, &["replace", &key, &harmless]);
    let preview = owner.preview(&folder).unwrap();
    assert!(
        preview.diff.contains("+-----BEGIN OPENSSH"),
        "{}",
        preview.diff
    );
    assert_eq!(
        owner.apply(&folder, "Replaced", &preview.fingerprint),
        Err(Refusal::StagedSecret)
    );
}

#[test]
fn staging_converts_line_endings_as_the_owner_s_git_does() {
    let owner = Owner::new(&format!("{}[core]\n\tautocrlf = input\n", identity()));
    let folder = owner.repo("crlf");
    write(&folder, "crlf.txt", "one\r\ntwo\r\n");
    owner.stage_now(&folder, &["crlf.txt"], true);
    assert_eq!(git(&folder, &["cat-file", "-p", ":crlf.txt"]), "one\ntwo");
    let raw = git_command(&folder, &["cat-file", "-p", ":crlf.txt"]).stdout;
    assert_eq!(raw, b"one\ntwo\n");
}

#[test]
fn staging_refuses_what_changed_unlisted_paths_secrets_and_filtered_files() {
    let owner = Owner::known();
    let folder = owner.repo("guards");
    write(&folder, "a.txt", "changed\n");
    write(&folder, ".env", "TOKEN=made-up\n");
    write(&folder, ".gitattributes", "*.psd filter=lfs\n");
    write(&folder, "art.psd", "picture\n");
    let preview = owner.preview(&folder).unwrap();

    // A path that is not listed.
    assert_eq!(
        owner.stage(&folder, &["b.txt"], true, &preview.fingerprint),
        Err(Refusal::Changed)
    );
    assert_eq!(
        owner.stage(&folder, &["../a.txt"], true, &preview.fingerprint),
        Err(Refusal::Changed)
    );
    assert_eq!(
        owner.stage(&folder, &[".env"], true, &preview.fingerprint),
        Err(Refusal::Secret)
    );
    assert_eq!(
        owner.stage(&folder, &["a.txt", "art.psd"], true, &preview.fingerprint),
        Err(Refusal::Filtered)
    );
    // Nothing of it was staged.
    let now = owner.preview(&folder).unwrap();
    assert!(now.files.iter().all(|file| file.staged.is_none()));
    assert_eq!(now.fingerprint, preview.fingerprint);

    // A file written again after the preview.
    write(&folder, "a.txt", "changed again, longer\n");
    assert_eq!(
        owner.stage(&folder, &["a.txt"], true, &preview.fingerprint),
        Err(Refusal::Changed)
    );
    assert_eq!(Refusal::Changed.text(), COMMIT_CHANGED_TEXT);

    // A secret staged elsewhere can be unstaged.
    git(&folder, &["add", ".env"]);
    let preview = owner.preview(&folder).unwrap();
    assert_eq!(file(&preview, ".env").staged, Some(Staged::Added));
    let preview = owner.stage(&folder, &[".env"], false, &preview.fingerprint);
    assert_eq!(
        parts(&preview.unwrap(), ".env"),
        (None, Some(Unstaged::Untracked))
    );
}

#[test]
fn staging_says_when_another_git_command_holds_the_index() {
    let owner = Owner::known();
    let folder = owner.repo("locked");
    write(&folder, "a.txt", "changed\n");
    let preview = owner.preview(&folder).unwrap();
    std::fs::write(folder.join(".git/index.lock"), "").unwrap();
    let refused = owner.stage(&folder, &["a.txt"], true, &preview.fingerprint);
    assert_eq!(refused, Err(Refusal::Locked));
    assert_eq!(Refusal::Locked.text(), LOCKED_TEXT);
    std::fs::remove_file(folder.join(".git/index.lock")).unwrap();
    assert_eq!(parts(&owner.preview(&folder).unwrap(), "a.txt").0, None);
}

// The git side: the commit.

#[test]
fn a_commit_holds_the_staging_area_with_the_owner_s_identity_and_message() {
    let owner = Owner::known();
    let folder = owner.repo("commit");
    write(&folder, "a.txt", "changed\n");
    write(&folder, "c.txt", "not staged\n");
    write(&folder, "new.txt", "added\n");
    git(&folder, &["add", "a.txt", "new.txt"]);
    let old = git(&folder, &["rev-parse", "HEAD"]);
    let tree = git(&folder, &["write-tree"]);
    let preview = owner.preview(&folder).unwrap();

    let message = "\n  Fix the thing  \r\n\n\n\nWith a body.\t\n# kept\n\n";
    let made = owner.apply(&folder, message, &preview.fingerprint).unwrap();
    assert_eq!(git(&folder, &["rev-parse", "HEAD"]), made.commit);
    assert_eq!(git(&folder, &["rev-parse", "refs/heads/main"]), made.commit);
    assert_eq!(git(&folder, &["rev-parse", "HEAD^{tree}"]), tree);
    assert_eq!(git(&folder, &["rev-parse", "HEAD^"]), old);
    assert_eq!(
        git(&folder, &["log", "-1", "--format=%an|%ae|%cn|%ce"]),
        format!("{NAME}|{EMAIL}|{NAME}|{EMAIL}")
    );
    let object = git_command(&folder, &["cat-file", "commit", "HEAD"]).stdout;
    let object = String::from_utf8(object).unwrap();
    assert_eq!(
        object.split_once("\n\n").unwrap().1,
        "  Fix the thing\n\nWith a body.\n# kept\n"
    );
    assert_eq!(made.subject, "  Fix the thing");
    assert_eq!(made.short, git(&folder, &["rev-parse", "--short", "HEAD"]));
    assert_eq!(made.branch.as_deref(), Some("main"));
    // git keeps a reflog line with its runs of spaces made one, as for its own commits.
    assert_eq!(
        git(
            &folder,
            &["reflog", "-1", "--format=%gs", "refs/heads/main"]
        ),
        "commit: Fix the thing"
    );
    assert_eq!(
        git(&folder, &["reflog", "-1", "--format=%gs", "HEAD"]),
        "commit: Fix the thing"
    );
    // The staging area is as it was: it matches the new commit, and what was not staged is still
    // not.
    assert_eq!(git(&folder, &["diff", "--cached", "--name-only"]), "");
    assert_eq!(git(&folder, &["write-tree"]), tree);
    let after = owner.preview(&folder).unwrap();
    assert_eq!(after.files.len(), 1);
    assert_eq!(parts(&after, "c.txt"), (None, Some(Unstaged::Modified)));
    // Nothing was signed.
    assert!(!object.contains("gpgsig"));

    let wire = serde_json::to_value(CommitApplyAnswer { commit: made }).unwrap();
    assert_eq!(
        wire["commit"]
            .as_object()
            .unwrap()
            .keys()
            .collect::<Vec<_>>(),
        vec!["commit", "short", "subject", "branch"]
    );
}

#[test]
fn the_first_commit_of_a_branch_and_a_commit_on_a_detached_head() {
    let owner = Owner::known();
    let folder = owner.empty_repo("first");
    write(&folder, "first.txt", "one\n");
    git(&folder, &["add", "-A"]);
    let preview = owner.preview(&folder).unwrap();
    let made = owner.apply(&folder, "Start", &preview.fingerprint).unwrap();
    assert_eq!(git(&folder, &["rev-parse", "refs/heads/main"]), made.commit);
    assert!(
        !git_command(&folder, &["rev-parse", "--verify", "--quiet", "HEAD^"])
            .status
            .success()
    );
    assert_eq!(
        git(
            &folder,
            &["reflog", "-1", "--format=%gs", "refs/heads/main"]
        ),
        "commit (initial): Start"
    );

    git(&folder, &["checkout", "-q", "--detach"]);
    write(&folder, "first.txt", "two\n");
    git(&folder, &["add", "-A"]);
    let preview = owner.preview(&folder).unwrap();
    assert_eq!(preview.branch, None);
    let detached = owner
        .apply(&folder, "On no branch", &preview.fingerprint)
        .unwrap();
    assert_eq!(detached.branch, None);
    assert_eq!(git(&folder, &["rev-parse", "HEAD"]), detached.commit);
    assert_eq!(git(&folder, &["rev-parse", "HEAD^"]), made.commit);
    assert_eq!(git(&folder, &["rev-parse", "refs/heads/main"]), made.commit);
    let wire = serde_json::to_value(&detached).unwrap();
    assert!(wire.get("branch").is_none());
}

#[test]
fn no_hook_runs() {
    let owner = Owner::known();
    let folder = owner.repo("no-hooks");
    let marks = owner.dir.path().join("marks");
    std::fs::create_dir_all(&marks).unwrap();
    for hook in [
        "pre-commit",
        "prepare-commit-msg",
        "commit-msg",
        "post-commit",
        "reference-transaction",
        "post-index-change",
    ] {
        executable(
            &folder.join(".git/hooks").join(hook),
            &format!("#!/bin/sh\n: > '{}/{hook}'\n", config_path(&marks)),
        );
    }
    write(&folder, "a.txt", "changed\n");
    let preview = owner.stage_now(&folder, &["a.txt"], true);
    assert_eq!(
        preview.hooks,
        vec![
            "pre-commit",
            "prepare-commit-msg",
            "commit-msg",
            "post-commit"
        ]
    );
    owner
        .apply(&folder, "Hooks stay quiet", &preview.fingerprint)
        .unwrap();
    assert_eq!(
        git(&folder, &["log", "-1", "--format=%s"]),
        "Hooks stay quiet"
    );
    let left: Vec<_> = std::fs::read_dir(&marks).unwrap().collect();
    assert!(left.is_empty(), "{left:?}");
}

#[test]
fn a_commit_refuses_what_changed_since_the_preview_and_changes_nothing() {
    let owner = Owner::known();
    let folder = owner.repo("changed");
    write(&folder, "a.txt", "changed\n");
    git(&folder, &["add", "a.txt"]);
    let preview = owner.preview(&folder).unwrap();

    // A file written after the preview.
    write(&folder, "a.txt", "changed once more\n");
    assert_eq!(
        owner.apply(&folder, "Too late", &preview.fingerprint),
        Err(Refusal::Changed)
    );
    write(&folder, "a.txt", "changed\n");

    // `HEAD` moved after the preview.
    let preview = owner.preview(&folder).unwrap();
    let elsewhere = git(
        &folder,
        &[
            "commit-tree",
            "HEAD^{tree}",
            "-p",
            "HEAD",
            "-m",
            "Elsewhere",
        ],
    );
    git(&folder, &["update-ref", "HEAD", &elsewhere]);
    let head = git(&folder, &["rev-parse", "HEAD"]);
    let index = git(&folder, &["write-tree"]);
    assert_eq!(
        owner.apply(&folder, "Too late", &preview.fingerprint),
        Err(Refusal::Changed)
    );
    assert_eq!(git(&folder, &["rev-parse", "HEAD"]), head);
    assert_eq!(git(&folder, &["write-tree"]), index);

    // `HEAD` moved between Relay's check and its `update-ref`.
    #[cfg(unix)]
    {
        let preview = owner.preview(&folder).unwrap();
        let before = git(&folder, &["rev-parse", "HEAD^"]);
        let marker = PathBuf::from(format!("{}.move-head", folder.display()));
        std::fs::write(&marker, &before).unwrap();
        let raced = owner.apply(&folder, "Raced", &preview.fingerprint);
        std::fs::remove_file(&marker).unwrap();
        assert_eq!(raced, Err(Refusal::Changed));
        assert_eq!(git(&folder, &["rev-parse", "HEAD"]), before);
        assert_eq!(git(&folder, &["write-tree"]), index);
        assert_ne!(git(&folder, &["log", "-1", "--format=%s"]), "Raced");
    }
}

#[test]
fn a_commit_needs_something_staged_a_message_and_no_staged_secret() {
    let owner = Owner::known();
    let folder = owner.repo("needs");
    write(&folder, "a.txt", "changed\n");
    let preview = owner.preview(&folder).unwrap();
    assert_eq!(
        owner.apply(&folder, "Nothing", &preview.fingerprint),
        Err(Refusal::NothingStaged)
    );

    git(&folder, &["add", "a.txt"]);
    let preview = owner.preview(&folder).unwrap();
    assert_eq!(
        owner.apply(&folder, "  \n\t\n\r\n ", &preview.fingerprint),
        Err(Refusal::NoMessage)
    );
    let long = "x".repeat(MAX_MESSAGE + 1);
    assert_eq!(
        owner.apply(&folder, &long, &preview.fingerprint),
        Err(Refusal::MessageTooLong)
    );
    // The message is checked before the fingerprint.
    assert_eq!(owner.apply(&folder, "", "stale"), Err(Refusal::NoMessage));

    write(&folder, "id_ed25519", "not really\n");
    git(&folder, &["add", "id_ed25519"]);
    let preview = owner.preview(&folder).unwrap();
    assert_eq!(
        owner.apply(&folder, "With a key", &preview.fingerprint),
        Err(Refusal::StagedSecret)
    );
    let head = git(&folder, &["rev-parse", "HEAD"]);
    assert_eq!(
        git(&folder, &["log", "-1", "--format=%s", &head]),
        "First commit"
    );
}

// The git side: what the gate C review found.

#[test]
fn submodules_and_repositories_inside_this_one_are_never_staged_or_committed() {
    let owner = Owner::known();
    let folder = owner.repo("gitlinks");
    let inner = folder.join("inner");
    std::fs::create_dir_all(&inner).unwrap();
    git(&inner, &["init", "-q"]);
    write(&inner, "s.txt", "inside\n");
    git(&inner, &["add", "-A"]);
    git(&inner, &["commit", "-q", "-m", "Inside"]);
    write(&folder, "a.txt", "changed\n");

    // Untracked, git lists it as a folder: marked, and never staged, alone or with other paths.
    let preview = owner.preview(&folder).unwrap();
    let nested = file(&preview, "inner/");
    assert!(nested.nested);
    assert_eq!(nested.unstaged, Some(Unstaged::Untracked));
    assert!(!file(&preview, "a.txt").nested);
    let wire = serde_json::to_value(&preview).unwrap();
    for entry in wire["files"].as_array().unwrap() {
        assert_eq!(entry.get("nested").is_some(), entry["path"] == "inner/");
    }
    let index = git(&folder, &["write-tree"]);
    for paths in [&["inner/"][..], &["a.txt", "inner/"]] {
        assert_eq!(
            owner.stage(&folder, paths, true, &preview.fingerprint),
            Err(Refusal::Nested)
        );
    }
    assert_eq!(git(&folder, &["write-tree"]), index);
    assert_eq!(Refusal::Nested.text(), NESTED_TEXT);

    // Staged with git, it is a gitlink, which the listing does not show: nothing goes on.
    git(&folder, &["add", "inner"]);
    let head = git(&folder, &["rev-parse", "HEAD"]);
    let index = git(&folder, &["write-tree"]);
    assert_eq!(owner.preview(&folder), Err(Refusal::Nested));
    assert_eq!(
        owner.stage(&folder, &["a.txt"], true, &preview.fingerprint),
        Err(Refusal::Nested)
    );
    assert_eq!(
        owner.apply(&folder, "With a gitlink", &preview.fingerprint),
        Err(Refusal::Nested)
    );
    assert_eq!(git(&folder, &["rev-parse", "HEAD"]), head);
    assert_eq!(git(&folder, &["write-tree"]), index);
}

#[test]
fn a_secret_renamed_away_from_its_name_is_still_a_secret() {
    let owner = Owner::known();
    let folder = owner.repo("renamed-secret");
    write(&folder, ".env", "TOKEN=made-up\n");
    git(&folder, &["add", ".env"]);
    git(&folder, &["commit", "-q", "-m", "Env"]);
    git(&folder, &["mv", ".env", "notes.txt"]);
    let preview = owner.preview(&folder).unwrap();
    let notes = file(&preview, "notes.txt");
    assert_eq!(notes.staged, Some(Staged::Renamed));
    assert_eq!(notes.old_path.as_deref(), Some(".env"));
    assert!(notes.secret);
    assert_eq!(
        owner.apply(&folder, "Renamed", &preview.fingerprint),
        Err(Refusal::StagedSecret)
    );
}

#[test]
fn every_listed_file_is_checked_by_content_however_many_large_ones_come_first() {
    let owner = Owner::known();
    let folder = owner.repo("many-large");
    let large = "x".repeat(300 * 1024);
    for i in 0..130 {
        write(&folder, &format!("big/{i:03}.txt"), &large);
    }
    git(&folder, &["add", "big"]);
    // Listed after every staged file.
    write(&folder, "zz/late.txt", &format!("late\n{KEY_LINE}"));
    let preview = owner.preview(&folder).unwrap();
    assert_eq!(file(&preview, "big/000.txt").staged, Some(Staged::Added));
    assert!(!file(&preview, "big/129.txt").secret);
    assert!(file(&preview, "zz/late.txt").secret);
}

#[test]
fn the_owner_s_attributes_file_counts() {
    // Named by `core.attributesFile`: a filter there marks the file.
    let owner = Owner::known();
    let attributes = owner.dir.path().join("my-attributes");
    std::fs::write(&attributes, "*.psd filter=lfs diff=lfs -text\n").unwrap();
    std::fs::write(
        owner.home().join(".gitconfig"),
        format!(
            "{}[core]\n\tattributesFile = {}\n",
            identity(),
            config_path(&attributes)
        ),
    )
    .unwrap();
    let folder = owner.repo("owner-attributes");
    write(&folder, "art.psd", "picture\n");
    write(&folder, "notes.txt", "text\n");
    let preview = owner.preview(&folder).unwrap();
    assert!(file(&preview, "art.psd").filtered);
    assert!(!file(&preview, "notes.txt").filtered);
    assert_eq!(
        owner.stage(&folder, &["art.psd"], true, &preview.fingerprint),
        Err(Refusal::Filtered)
    );

    // Not set: git's own place for it, in the owner's `XDG_CONFIG_HOME`.
    let owner = Owner::known();
    write(
        &owner.dir.path().join("xdg"),
        "git/attributes",
        "*.txt text eol=lf\n",
    );
    let folder = owner.repo("default-attributes");
    write(&folder, "crlf.txt", "one\r\ntwo\r\n");
    owner.stage_now(&folder, &["crlf.txt"], true);
    let raw = git_command(&folder, &["cat-file", "-p", ":crlf.txt"]).stdout;
    assert_eq!(raw, b"one\ntwo\n");
}

/// A partial clone of a new repository of `owner`'s, made without a checkout: every file of its
/// `HEAD` is a staged deletion whose content it does not have.
fn partial_clone(owner: &Owner, name: &str) -> PathBuf {
    let origin = owner.repo(&format!("{name}-origin"));
    git(&origin, &["config", "uploadpack.allowFilter", "true"]);
    git(
        &origin,
        &["config", "uploadpack.allowAnySHA1InWant", "true"],
    );
    let folder = owner.dir.path().join(name);
    git(
        owner.dir.path(),
        &[
            "clone",
            "-q",
            "--no-checkout",
            "--filter=blob:none",
            &format!("file://{}", config_path(&origin)),
            &folder.display().to_string(),
        ],
    );
    real_path(&folder).unwrap()
}

#[test]
fn no_git_call_reaches_a_transport_in_a_partial_clone() {
    let owner = Owner::known();
    let marks = owner.dir.path().join("marks");
    std::fs::create_dir_all(&marks).unwrap();
    // A remote over ssh runs the repository's own ssh command; the repository may also allow ssh
    // itself, which a default rule on the command line does not overrule.
    for (name, allowed) in [("over-ssh", None), ("over-ssh-allowed", Some("ssh"))] {
        let folder = partial_clone(&owner, name);
        git(
            &folder,
            &["config", "remote.origin.url", "ssh://example.invalid/x"],
        );
        let mark = marks.join(name);
        git(
            &folder,
            &[
                "config",
                "core.sshCommand",
                &format!("touch '{}'; false", config_path(&mark)),
            ],
        );
        if let Some(protocol) = allowed {
            git(
                &folder,
                &["config", &format!("protocol.{protocol}.allow"), "always"],
            );
        }
        let _ = owner.preview(&folder);
        let _ = owner.stage(&folder, &["a.txt"], false, "stale");
        let _ = owner.apply(&folder, "Fetched", "stale");
        let _ = relay_agents::changes::read(&folder, &owner.env);
    }
    // A local remote runs the repository's own upload-pack command, and Changes reads such a
    // repository.
    for (name, allowed) in [("over-file", None), ("over-file-allowed", Some("file"))] {
        let folder = partial_clone(&owner, name);
        let mark = marks.join(name);
        git(
            &folder,
            &[
                "config",
                "remote.origin.uploadpack",
                &format!("touch '{}'; git-upload-pack", config_path(&mark)),
            ],
        );
        if let Some(protocol) = allowed {
            git(
                &folder,
                &["config", &format!("protocol.{protocol}.allow"), "always"],
            );
        }
        let _ = relay_agents::changes::read(&folder, &owner.env);
        let _ = owner.preview(&folder);
        let _ = owner.stage(&folder, &["a.txt"], false, "stale");
        let _ = owner.apply(&folder, "Fetched", "stale");
    }
    let left: Vec<_> = std::fs::read_dir(&marks)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert!(left.is_empty(), "{left:?}");
}

#[cfg(unix)]
#[test]
fn every_guarded_git_call_turns_hooks_and_transports_off() {
    let owner = Owner::known();
    let folder = owner.repo("guarded");
    let log = PathBuf::from(format!("{}.args", folder.display()));
    std::fs::write(&log, "").unwrap();
    write(&folder, "a.txt", "changed\n");
    let preview = owner.stage_now(&folder, &["a.txt"], true);
    owner
        .apply(&folder, "Guarded", &preview.fingerprint)
        .unwrap();
    let lines = std::fs::read_to_string(&log).unwrap();
    std::fs::remove_file(&log).unwrap();
    let mut guarded = 0;
    for line in lines.lines() {
        // The two calls that only read, without the guards (which they would list).
        if line.contains(" config -z --get-regexp ") || line.contains(" rev-parse --git-path hooks")
        {
            continue;
        }
        guarded += 1;
        for setting in [
            "core.hooksPath=/dev/null",
            "protocol.allow=never",
            "hook.reference-transaction.enabled=false",
            "hook.post-index-change.enabled=false",
            "hook.post-checkout.enabled=false",
            "hook.pre-auto-gc.enabled=false",
            "hook.pre-commit.enabled=false",
            "hook.prepare-commit-msg.enabled=false",
            "hook.commit-msg.enabled=false",
            "hook.post-commit.enabled=false",
        ] {
            assert!(
                line.contains(&format!("-c {setting} ")),
                "{setting}: {line}"
            );
        }
    }
    assert!(guarded > 10, "{lines}");
}

#[cfg(unix)]
#[test]
fn a_commit_lands_on_the_branch_the_owner_was_shown() {
    let owner = Owner::known();
    let folder = owner.repo("pinned");
    let old = git(&folder, &["rev-parse", "HEAD"]);
    git(&folder, &["branch", "other"]);
    write(&folder, "a.txt", "changed\n");
    git(&folder, &["add", "a.txt"]);
    let preview = owner.preview(&folder).unwrap();
    assert_eq!(preview.branch.as_deref(), Some("main"));
    // `HEAD` is switched to another branch at the same commit between the check and `update-ref`.
    let marker = PathBuf::from(format!("{}.switch-head", folder.display()));
    std::fs::write(&marker, "other").unwrap();
    let made = owner.apply(&folder, "Pinned", &preview.fingerprint);
    std::fs::remove_file(&marker).unwrap();
    let made = made.unwrap();
    assert_eq!(made.branch.as_deref(), Some("main"));
    assert_eq!(git(&folder, &["rev-parse", "refs/heads/main"]), made.commit);
    assert_eq!(git(&folder, &["rev-parse", "refs/heads/other"]), old);
    assert_eq!(git(&folder, &["symbolic-ref", "HEAD"]), "refs/heads/other");
}

#[cfg(unix)]
#[test]
fn a_commit_git_made_is_answered_even_when_update_ref_then_fails() {
    let owner = Owner::known();
    let folder = owner.repo("failed-update");
    write(&folder, "a.txt", "changed\n");
    git(&folder, &["add", "a.txt"]);
    let preview = owner.preview(&folder).unwrap();
    let marker = PathBuf::from(format!("{}.fail-update", folder.display()));
    std::fs::write(&marker, "").unwrap();
    let made = owner.apply(&folder, "Made anyway", &preview.fingerprint);
    std::fs::remove_file(&marker).unwrap();
    let made = made.unwrap();
    assert_eq!(git(&folder, &["rev-parse", "HEAD"]), made.commit);
    assert_eq!(made.subject, "Made anyway");
}

/// The last line of the reflog file at `path` in `folder`'s git folder.
fn last_reflog_line(folder: &Path, path: &str) -> String {
    let text = std::fs::read_to_string(folder.join(".git/logs").join(path)).unwrap();
    text.lines().last().unwrap().to_owned()
}

#[test]
fn reflog_lines_name_the_identity_the_owner_was_shown() {
    let owner = Owner::known();
    let folder = owner.repo("reflog");
    write(&folder, "a.txt", "changed\n");
    let preview = owner.stage_now(&folder, &["a.txt"], true);
    owner.apply(&folder, "Named", &preview.fingerprint).unwrap();
    for log in ["HEAD", "refs/heads/main"] {
        let line = last_reflog_line(&folder, log);
        assert!(
            line.contains(&format!(" {NAME} <{EMAIL}> ")) && line.ends_with("\tcommit: Named"),
            "{log}: {line}"
        );
    }
    // Detached: `HEAD`'s own reflog.
    git(&folder, &["checkout", "-q", "--detach"]);
    write(&folder, "b.txt", "changed\n");
    let preview = owner.stage_now(&folder, &["b.txt"], true);
    owner
        .apply(&folder, "Detached", &preview.fingerprint)
        .unwrap();
    let line = last_reflog_line(&folder, "HEAD");
    assert!(line.contains(&format!(" {NAME} <{EMAIL}> ")), "{line}");
}

#[test]
fn content_git_calls_binary_by_an_attribute_is_shown() {
    let owner = Owner::known();
    let folder = owner.repo("not-diffed");
    write(&folder, ".git/info/attributes", "* -diff\n");
    write(&folder, "a.txt", "a.txt\nchanged line\n");
    std::fs::write(folder.join("real.bin"), b"\x00\x01made-up binary\x00\n").unwrap();
    git(&folder, &["add", "a.txt", "real.bin"]);
    let preview = owner.preview(&folder).unwrap();
    let text = file(&preview, "a.txt");
    assert_eq!((text.added, text.removed), (Some(1), Some(1)));
    assert!(
        preview.diff.contains("\n+changed line\n"),
        "{}",
        preview.diff
    );
    assert!(preview.diff.contains("\n-line two\n"), "{}", preview.diff);
    assert!(!preview.diff_cut);
    let binary = file(&preview, "real.bin");
    assert_eq!(binary.staged, Some(Staged::Added));
    assert_eq!((binary.added, binary.removed), (None, None));
    assert!(!preview.diff.contains("made-up binary"), "{}", preview.diff);
}

#[test]
fn text_git_calls_binary_is_counted_whatever_its_name_and_listed_when_git_fails() {
    let owner = Owner::known();
    let folder = owner.repo("binary-names");
    write(&folder, ".git/info/attributes", "* binary\n");
    let names = ["my file.dat", "çay.dat", "çay bardağı.dat"];
    for name in names {
        write(&folder, name, "one\ntwo\n");
    }
    let preview = owner.stage_now(&folder, &names, true);
    for name in names {
        let file = file(&preview, name);
        assert_eq!((file.added, file.removed), (Some(2), Some(0)), "{name}");
    }

    // git cannot give their text: they are listed without lines, and can still be unstaged.
    #[cfg(unix)]
    {
        std::fs::write(format!("{}.fail-text", folder.display()), "").unwrap();
        let preview = owner.preview(&folder).unwrap();
        for name in names {
            let file = file(&preview, name);
            assert_eq!(file.staged, Some(Staged::Added));
            assert_eq!((file.added, file.removed), (None, None), "{name}");
        }
        owner
            .stage(&folder, &names, false, &preview.fingerprint)
            .unwrap();
    }
}

// The engine.

/// The fake agent; while held, a turn waits to be let go (or stopped) before it runs.
struct Recorder {
    inner: FakeProvider,
    runs: AtomicUsize,
    held: Mutex<bool>,
    let_go: Condvar,
}

impl Recorder {
    fn new() -> Self {
        Self {
            inner: FakeProvider::for_agent(Agent::Codex, Duration::from_millis(2)),
            runs: AtomicUsize::new(0),
            held: Mutex::new(false),
            let_go: Condvar::new(),
        }
    }

    fn hold(&self, on: bool) {
        *self.held.lock().unwrap() = on;
        self.let_go.notify_all();
    }

    fn runs(&self) -> usize {
        self.runs.load(Ordering::SeqCst)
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
        self.runs.fetch_add(1, Ordering::SeqCst);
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
}

struct Setup {
    owner: Owner,
    engine: Arc<Engine>,
    codex: Arc<Recorder>,
}

impl Setup {
    fn new() -> Self {
        let owner = Owner::known();
        let codex = Arc::new(Recorder::new());
        let mut providers: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
        providers.insert(Agent::Codex, codex.clone());
        let store_dir = owner.dir.path().join("store");
        std::fs::create_dir_all(&store_dir).unwrap();
        let store = Store::open(&store_dir, LockBy::Cli).unwrap();
        let engine = rights::allowing(Engine::new(store, providers).unwrap());
        let data = owner.dir.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        engine.set_data_folder(&data);
        engine.set_worktree_folder(owner.dir.path().join("copies"));
        Self {
            owner,
            engine,
            codex,
        }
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

    fn thread(&self, project: &str) -> String {
        self.call(
            "thread.create",
            json!({ "projectId": project, "agent": "codex", "access": "edit" }),
        )
        .unwrap()["thread"]["id"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    /// A session with a working copy of `folder`'s `HEAD`: its id and the copy's folder.
    fn copy_thread(&self, project: &str, folder: &Path) -> (String, PathBuf) {
        let base = git(folder, &["rev-parse", "HEAD"]);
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
        let real = real_path(Path::new(&thread.worktree.as_ref().unwrap().path)).unwrap();
        (thread.id, real)
    }

    fn stored(&self, id: &str) -> Thread {
        self.engine
            .with_store(|store| store.thread(id))
            .unwrap()
            .unwrap()
    }

    fn send(&self, thread: &str, id: &str) {
        self.call(
            "thread.send",
            json!({ "id": thread, "clientMsgId": id, "text": "say hi" }),
        )
        .unwrap();
    }

    fn wait_until(&self, what: &str, done: impl Fn() -> bool) {
        let deadline = Instant::now() + WAIT;
        while !done() {
            assert!(Instant::now() < deadline, "waited too long for {what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn idle(&self, thread: &str) {
        self.wait_until("an idle thread", || {
            self.stored(thread).state == ThreadState::Idle
        });
    }

    fn preview(&self, thread: &str) -> Result<Value, ApiError> {
        self.call("commit.preview", json!({ "threadId": thread }))
            .map(|answer| answer["preview"].clone())
    }

    fn stage(&self, thread: &str, paths: &[&str], fingerprint: &Value) -> Result<Value, ApiError> {
        self.call(
            "commit.stage",
            json!({ "threadId": thread, "paths": paths, "staged": true,
                    "fingerprint": fingerprint }),
        )
        .map(|answer| answer["preview"].clone())
    }

    fn apply(&self, thread: &str, message: &str, fingerprint: &Value) -> Result<Value, ApiError> {
        self.call(
            "commit.apply",
            json!({ "threadId": thread, "message": message, "fingerprint": fingerprint }),
        )
        .map(|answer| answer["commit"].clone())
    }
}

impl Drop for Setup {
    fn drop(&mut self) {
        self.codex.hold(false);
        self.engine.shutdown();
    }
}

fn refused(answer: Result<Value, ApiError>, code: ApiCode, text: &str) {
    let err = answer.expect_err(text);
    assert_eq!((err.code, err.message.as_str()), (code, text));
}

#[test]
fn through_the_engine_a_preview_a_stage_and_a_commit() {
    let s = Setup::new();
    let folder = s.owner.repo("engine");
    let project = s.project(&folder);
    let thread = s.thread(&project);
    write(&folder, "a.txt", "changed\n");

    let preview = s.preview(&thread).unwrap();
    assert_eq!(preview["branch"], "main");
    assert_eq!(preview["identity"]["name"], NAME);
    assert_eq!(preview["files"][0]["path"], "a.txt");
    let preview = s
        .stage(&thread, &["a.txt"], &preview["fingerprint"])
        .unwrap();
    assert_eq!(preview["files"][0]["staged"], "modified");
    let made = s
        .apply(&thread, "Change a", &preview["fingerprint"])
        .unwrap();
    assert_eq!(made["subject"], "Change a");
    assert_eq!(made["branch"], "main");
    assert_eq!(git(&folder, &["rev-parse", "HEAD"]), made["commit"]);
    let preview = s.preview(&thread).unwrap();
    assert_eq!(preview["files"], json!([]));

    // A fingerprint that is not the folder's now.
    refused(
        s.stage(&thread, &["a.txt"], &json!("stale")),
        ApiCode::Invalid,
        COMMIT_CHANGED_TEXT,
    );
    // Unknown parameters are refused.
    assert_eq!(
        s.call(
            "commit.preview",
            json!({ "threadId": thread, "extra": true })
        )
        .unwrap_err()
        .code,
        ApiCode::Invalid
    );
}

#[test]
fn a_device_is_refused_before_anything_is_looked_at() {
    let s = Setup::new();
    let folder = s.owner.repo("device");
    let project = s.project(&folder);
    let thread = s.thread(&project);
    let phone = Caller::Device {
        id: "phone-1".to_owned(),
    };
    for (method, params) in [
        ("commit.preview", json!({ "threadId": thread })),
        (
            "commit.stage",
            json!({ "threadId": thread, "paths": ["a.txt"], "staged": true, "fingerprint": "f" }),
        ),
        (
            "commit.apply",
            json!({ "threadId": thread, "message": "m", "fingerprint": "f" }),
        ),
        // Even about a thread that does not exist, or with parameters that are not read.
        ("commit.preview", json!({ "threadId": "nope" })),
        ("commit.apply", json!({})),
    ] {
        refused(
            s.engine.call(&phone, method, params),
            ApiCode::Forbidden,
            COMMIT_DESKTOP_ONLY_TEXT,
        );
    }
}

#[test]
fn a_folder_with_no_repository_or_a_deleted_copy_is_refused() {
    let s = Setup::new();
    let plain = s.owner.dir.path().join("plain");
    std::fs::create_dir_all(&plain).unwrap();
    let project = s.project(&plain);
    let thread = s.thread(&project);
    refused(s.preview(&thread), ApiCode::Invalid, NOT_A_REPOSITORY_TEXT);

    let folder = s.owner.repo("copied");
    let project = s.project(&folder);
    let (copy, real) = s.copy_thread(&project, &folder);
    // A session in its own working copy commits there, on the copy's branch.
    write(&real, "a.txt", "in the copy\n");
    let preview = s.preview(&copy).unwrap();
    assert_eq!(preview["branch"], "relay/work");
    assert!(preview.get("defaultBranch").is_none());
    let preview = s.stage(&copy, &["a.txt"], &preview["fingerprint"]).unwrap();
    let made = s
        .apply(&copy, "In the copy", &preview["fingerprint"])
        .unwrap();
    assert_eq!(git(&real, &["rev-parse", "HEAD"]), made["commit"]);
    assert_eq!(
        git(&folder, &["rev-parse", "refs/heads/relay/work"]),
        made["commit"]
    );
    assert_ne!(git(&folder, &["rev-parse", "HEAD"]), made["commit"]);

    let inspected = s
        .call("worktree.inspect", json!({ "threadId": copy }))
        .unwrap();
    s.call(
        "worktree.remove",
        json!({ "threadId": copy, "fingerprint": inspected["worktree"]["fingerprint"] }),
    )
    .unwrap();
    refused(s.preview(&copy), ApiCode::Invalid, COPY_DELETED_TEXT);
}

#[test]
fn nothing_is_staged_or_committed_while_a_session_may_write_in_the_folder() {
    let s = Setup::new();
    let folder = s.owner.repo("busy");
    let project = s.project(&folder);
    let thread = s.thread(&project);
    let other = s.thread(&project);
    let (copy, real) = s.copy_thread(&project, &folder);
    write(&folder, "a.txt", "changed\n");
    write(&real, "a.txt", "changed in the copy\n");
    let fingerprint = s.preview(&thread).unwrap()["fingerprint"].clone();

    // A turn of the thread itself.
    s.codex.hold(true);
    s.send(&thread, "m-1");
    s.wait_until("the turn", || s.codex.runs() == 1);
    refused(s.preview(&thread), ApiCode::Busy, COMMIT_BUSY_TEXT);
    refused(
        s.stage(&thread, &["a.txt"], &fingerprint),
        ApiCode::Busy,
        COMMIT_BUSY_TEXT,
    );
    refused(
        s.apply(&thread, "Now", &fingerprint),
        ApiCode::Busy,
        COMMIT_BUSY_TEXT,
    );
    // Another session in the same folder is held up by it too.
    refused(s.preview(&other), ApiCode::Busy, COMMIT_BUSY_TEXT);
    // A session in its own working copy is not.
    let preview = s.preview(&copy).unwrap();
    let preview = s.stage(&copy, &["a.txt"], &preview["fingerprint"]).unwrap();
    assert_eq!(preview["files"][0]["staged"], "modified");
    s.codex.hold(false);
    s.idle(&thread);

    // A turn of another session of the project, in the project's folder.
    s.codex.hold(true);
    s.send(&other, "m-2");
    s.wait_until("the other turn", || s.codex.runs() == 2);
    refused(
        s.stage(&thread, &["a.txt"], &fingerprint),
        ApiCode::Busy,
        COMMIT_BUSY_TEXT,
    );
    // The working copy's session is not held up by it.
    assert!(s.preview(&copy).is_ok());
    s.codex.hold(false);
    s.idle(&other);

    // A turn in the working copy does not hold up the project's folder.
    s.codex.hold(true);
    s.send(&copy, "m-3");
    s.wait_until("the copy's turn", || s.codex.runs() == 3);
    refused(s.preview(&copy), ApiCode::Busy, COMMIT_BUSY_TEXT);
    assert!(s.preview(&thread).is_ok());
    s.codex.hold(false);
    s.idle(&copy);
    assert!(s.preview(&thread).is_ok());
}

#[cfg(unix)]
#[test]
fn a_message_sent_while_a_commit_runs_waits_for_it() {
    let s = Setup::new();
    let folder = s.owner.repo("held");
    let project = s.project(&folder);
    let thread = s.thread(&project);
    write(&folder, "a.txt", "changed\n");
    let preview = s.preview(&thread).unwrap();
    let preview = s
        .stage(&thread, &["a.txt"], &preview["fingerprint"])
        .unwrap();
    let fingerprint = preview["fingerprint"].clone();

    let slow = PathBuf::from(format!("{}.slow-commit", folder.display()));
    let committing = PathBuf::from(format!("{}.committing", folder.display()));
    std::fs::write(&slow, "").unwrap();
    let engine = s.engine.clone();
    let id = thread.clone();
    let applying = std::thread::spawn(move || {
        engine.call(
            &Caller::Desktop,
            "commit.apply",
            json!({ "threadId": id, "message": "Held", "fingerprint": fingerprint }),
        )
    });
    s.wait_until("git making the commit", || committing.exists());
    s.send(&thread, "m-1");
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(s.codex.runs(), 0, "a turn started while the commit ran");
    assert!(!applying.is_finished());
    let made = applying.join().unwrap().unwrap();
    std::fs::remove_file(&slow).unwrap();
    assert_eq!(made["commit"]["subject"], "Held");
    s.wait_until("the turn after the commit", || s.codex.runs() == 1);
    s.idle(&thread);
}

#[test]
fn a_session_of_a_project_inside_the_folder_holds_a_commit_there() {
    let s = Setup::new();
    let folder = s.owner.repo("monorepo");
    let package = folder.join("packages/a");
    write(&package, "index.txt", "package\n");
    let project = s.project(&folder);
    let thread = s.thread(&project);
    let inner_project = s.project(&package);
    let inner = s.thread(&inner_project);
    write(&folder, "a.txt", "changed\n");
    let fingerprint = s.preview(&thread).unwrap()["fingerprint"].clone();

    s.codex.hold(true);
    s.send(&inner, "m-1");
    s.wait_until("the package's turn", || s.codex.runs() == 1);
    refused(s.preview(&thread), ApiCode::Busy, COMMIT_BUSY_TEXT);
    refused(
        s.stage(&thread, &["a.txt"], &fingerprint),
        ApiCode::Busy,
        COMMIT_BUSY_TEXT,
    );
    refused(
        s.apply(&thread, "Now", &fingerprint),
        ApiCode::Busy,
        COMMIT_BUSY_TEXT,
    );
    s.codex.hold(false);
    s.idle(&inner);
    assert!(s.preview(&thread).is_ok());
}

#[test]
fn a_session_of_a_project_that_holds_the_repository_holds_a_commit_there() {
    let s = Setup::new();
    let folder = s.owner.repo("parent/repo");
    let project = s.project(&folder);
    let thread = s.thread(&project);
    let parent_project = s.project(folder.parent().unwrap());
    let parent = s.thread(&parent_project);
    write(&folder, "a.txt", "changed\n");
    let fingerprint = s.preview(&thread).unwrap()["fingerprint"].clone();

    s.codex.hold(true);
    s.send(&parent, "m-1");
    s.wait_until("the parent's turn", || s.codex.runs() == 1);
    refused(
        s.stage(&thread, &["a.txt"], &fingerprint),
        ApiCode::Busy,
        COMMIT_BUSY_TEXT,
    );
    s.codex.hold(false);
    s.idle(&parent);
    s.wait_until("a free folder", || s.preview(&thread).is_ok());
}

#[test]
fn a_session_of_a_project_inside_a_working_copy_holds_the_copy() {
    let s = Setup::new();
    let folder = s.owner.repo("copied-package");
    write(&folder, "packages/a/index.txt", "package\n");
    git(&folder, &["add", "-A"]);
    git(&folder, &["commit", "-q", "-m", "Package"]);
    let project = s.project(&folder);
    let (copy, real) = s.copy_thread(&project, &folder);
    let inner_project = s.project(&real.join("packages/a"));
    let inner = s.thread(&inner_project);
    // A turn of the copy's own, to have a point to restore.
    s.send(&copy, "m-1");
    let restore = json!({ "threadId": copy, "turn": 1 });
    s.wait_until("the point of the copy's turn", || {
        s.call("restore.preview", restore.clone()).is_ok()
    });
    let found = s
        .call("worktree.inspect", json!({ "threadId": copy }))
        .unwrap();
    let remove = json!({ "threadId": copy, "fingerprint": found["worktree"]["fingerprint"] });

    s.codex.hold(true);
    s.send(&inner, "m-2");
    s.wait_until("the package's turn", || s.codex.runs() == 2);
    refused(s.preview(&copy), ApiCode::Busy, COMMIT_BUSY_TEXT);
    refused(
        s.call("restore.preview", restore.clone()),
        ApiCode::Busy,
        RESTORE_BUSY_TEXT,
    );
    refused(
        s.call("worktree.remove", remove.clone()),
        ApiCode::Busy,
        COPY_BUSY_TEXT,
    );
    s.codex.hold(false);
    s.idle(&inner);
    s.wait_until("a free copy", || s.preview(&copy).is_ok());
    s.call("restore.preview", restore).unwrap();
    s.call("worktree.remove", remove).unwrap();
    assert!(!real.exists());
}

#[test]
fn a_working_copy_s_branch_names_relay_in_its_reflog() {
    let s = Setup::new();
    let folder = s.owner.repo("copy-reflog");
    let project = s.project(&folder);
    let (_copy, _real) = s.copy_thread(&project, &folder);
    let line = last_reflog_line(&folder, "refs/heads/relay/work");
    assert!(line.contains(" Relay <relay@localhost> "), "{line}");
}
