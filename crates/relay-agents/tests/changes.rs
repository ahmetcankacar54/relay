//! `changes::read` on real repositories made here: what it lists, and what it never reads or runs.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

use relay_agents::changes::{
    self, ChangeStatus, ChangedFile, Changes, ChangesSummary, MAX_DIFF, MAX_FILES,
};
use relay_agents::env::Env;
use tempfile::TempDir;

/// A temporary folder with an empty configuration file, so that git made by a test reads no
/// configuration of the computer's.
struct Scratch {
    dir: TempDir,
    empty: PathBuf,
}

impl Scratch {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let empty = dir.path().join("empty.gitconfig");
        std::fs::write(&empty, "").unwrap();
        Self { dir, empty }
    }

    fn path(&self, name: &str) -> PathBuf {
        let path = self.dir.path().join(name);
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    /// Runs git in `dir` as a test's own setup, with a fixed author and no outside configuration.
    fn git(&self, dir: &Path, args: &[&str]) {
        let done = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args([
                "-c",
                "init.defaultBranch=main",
                "-c",
                "protocol.file.allow=always",
            ])
            .args(args)
            .env("GIT_CONFIG_GLOBAL", &self.empty)
            .env("GIT_CONFIG_SYSTEM", &self.empty)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_DATE", "2026-01-01T00:00:00Z")
            .env("GIT_COMMITTER_DATE", "2026-01-01T00:00:00Z")
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .output()
            .unwrap();
        assert!(
            done.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&done.stderr)
        );
    }

    /// A repository with one commit of `files`.
    fn repo(&self, name: &str, files: &[(&str, &[u8])]) -> PathBuf {
        let repo = self.path(name);
        self.git(&repo, &["init", "-q"]);
        // No maintenance of its own in the background (a newer git starts one after a commit and
        // leaves `objects/maintenance.lock` for a moment), so the folder holds only what we did.
        self.git(&repo, &["config", "maintenance.auto", "false"]);
        self.git(&repo, &["config", "gc.auto", "0"]);
        for (file, content) in files {
            write(&repo.join(file), content);
        }
        self.git(&repo, &["add", "-A"]);
        self.git(&repo, &["commit", "-q", "--allow-empty", "-m", "first"]);
        repo
    }
}

fn write(path: &Path, content: &[u8]) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, content).unwrap();
}

/// Adds lines to the repository's own configuration file, as an agent writing there would.
fn configure(repo: &Path, text: &str) {
    use std::io::Write;
    let mut config = std::fs::OpenOptions::new()
        .append(true)
        .open(repo.join(".git/config"))
        .unwrap();
    writeln!(config, "{text}").unwrap();
}

/// `path` as a value in a git configuration file: with `/` between its parts, since a `\` there
/// starts an escape (a Windows path written as it is would make the whole file unreadable, and
/// the check would hide the repository for that reason instead of the setting's).
fn config_path(path: &Path) -> String {
    path.display().to_string().replace('\\', "/")
}

fn env() -> Env {
    std::env::vars().collect()
}

fn read(folder: &Path) -> Changes {
    changes::read(folder, &env())
}

fn file<'a>(changes: &'a Changes, path: &str) -> &'a ChangedFile {
    changes
        .files
        .iter()
        .find(|f| f.path == path)
        .unwrap_or_else(|| panic!("{path} not listed in {:#?}", changes.files))
}

fn summary(folder: &Path) -> ChangesSummary {
    changes::read_summary(folder, &env())
}

fn not_repository() -> Changes {
    Changes::default()
}

fn hidden() -> Changes {
    Changes {
        repository: true,
        hidden: true,
        ..Changes::default()
    }
}

#[test]
fn each_kind_of_change_is_listed_with_its_status_and_counts() {
    let s = Scratch::new();
    let repo = s.repo(
        "repo",
        &[
            ("modified.txt", b"one\ntwo\nthree\n"),
            ("deleted.txt", b"a\nb\n"),
            ("before.txt", b"1\n2\n3\n4\n5\n6\n7\n8\n"),
            ("with space.txt", b"x\n"),
            ("image.bin", b"\0\x01\x02binary\0"),
        ],
    );
    write(&repo.join("modified.txt"), b"one\nTWO\nthree\nfour\n");
    std::fs::remove_file(repo.join("deleted.txt")).unwrap();
    s.git(&repo, &["mv", "before.txt", "after.txt"]);
    write(&repo.join("after.txt"), b"1\n2\n3\n4\n5\n6\n7\n8\n9\n");
    write(&repo.join("added.txt"), b"new\nfile\n");
    s.git(&repo, &["add", "added.txt"]);
    write(&repo.join("untracked.txt"), b"never\nopened\n");
    write(&repo.join("with space.txt"), b"x\ny\n");
    write(&repo.join("dir/çay ü.txt"), b"tea\n");
    s.git(&repo, &["add", "dir/çay ü.txt"]);
    write(&repo.join("image.bin"), b"\0\x03\x04other\0");

    let changes = read(&repo);
    assert!(changes.repository && !changes.hidden && !changes.truncated);
    let expect = |path: &str, status, old: Option<&str>, added, removed| {
        let f = file(&changes, path);
        assert_eq!(
            (f.status, f.old_path.as_deref(), f.added, f.removed),
            (status, old, added, removed),
            "{path}"
        );
    };
    expect(
        "modified.txt",
        ChangeStatus::Modified,
        None,
        Some(2),
        Some(1),
    );
    expect("deleted.txt", ChangeStatus::Deleted, None, Some(0), Some(2));
    expect(
        "after.txt",
        ChangeStatus::Renamed,
        Some("before.txt"),
        Some(1),
        Some(0),
    );
    expect("added.txt", ChangeStatus::Added, None, Some(2), Some(0));
    expect("untracked.txt", ChangeStatus::Untracked, None, None, None);
    expect(
        "with space.txt",
        ChangeStatus::Modified,
        None,
        Some(1),
        Some(0),
    );
    expect("dir/çay ü.txt", ChangeStatus::Added, None, Some(1), Some(0));
    expect("image.bin", ChangeStatus::Modified, None, None, None);
    assert_eq!(changes.files.len(), 8, "{:#?}", changes.files);
    assert!(changes.diff.contains("+TWO"), "{}", changes.diff);
    assert!(changes.diff.contains("rename from before.txt"));
    assert!(changes.diff.contains("+tea"));
    assert!(
        !changes.diff.contains("never"),
        "an untracked file was read"
    );
}

#[test]
fn a_summary_names_the_branch_and_counts_what_the_list_counts() {
    let s = Scratch::new();
    let repo = s.repo(
        "app",
        &[
            ("edit.txt", b"one\ntwo\n"),
            ("gone.txt", b"a\nb\nc\n"),
            ("logo.png", b"\0\x01"),
        ],
    );
    let clean = summary(&repo);
    assert_eq!(
        clean,
        ChangesSummary {
            repository: true,
            branch: Some("main".to_owned()),
            ..ChangesSummary::default()
        }
    );

    write(&repo.join("edit.txt"), b"one\n2\nthree\n");
    std::fs::remove_file(repo.join("gone.txt")).unwrap();
    write(&repo.join("logo.png"), b"\0\x02");
    // New, staged or not: only what git tracks has its lines counted.
    write(&repo.join("staged.txt"), b"x\n");
    s.git(&repo, &["add", "staged.txt"]);
    write(&repo.join("new.txt"), b"many\nlines\nhere\n");
    write(&repo.join("folder/a.txt"), b"a\n");
    write(&repo.join("folder/b.txt"), b"b\n");
    s.git(&repo, &["checkout", "-q", "-b", "fix/header"]);
    let found = summary(&repo);
    assert_eq!(
        found,
        ChangesSummary {
            repository: true,
            branch: Some("fix/header".to_owned()),
            files: 4,
            untracked: 3,
            added: 3,
            removed: 4,
            truncated: false,
        }
    );
    // The panel's answer says the same branch and the same files.
    let whole = read(&repo);
    assert_eq!(whole.branch.as_deref(), Some("fix/header"));
    assert_eq!(whole.files.len() as u32, found.files + found.untracked);

    // No branch is checked out: none is named.
    s.git(&repo, &["checkout", "-q", "--detach"]);
    assert_eq!(summary(&repo).branch, None);
    assert_eq!(read(&repo).branch, None);
    assert_eq!(summary(&repo).files, 4);
}

#[test]
fn a_summary_of_a_repository_without_a_commit_names_its_branch() {
    let s = Scratch::new();
    let repo = s.path("fresh");
    s.git(&repo, &["init", "-q"]);
    write(&repo.join("a.txt"), b"one\ntwo\n");
    s.git(&repo, &["add", "a.txt"]);
    assert_eq!(
        summary(&repo),
        ChangesSummary {
            repository: true,
            branch: Some("main".to_owned()),
            files: 1,
            added: 2,
            ..ChangesSummary::default()
        }
    );
}

#[test]
fn a_folder_that_is_not_read_has_no_summary() {
    let s = Scratch::new();
    assert_eq!(summary(&s.path("plain")), ChangesSummary::default());
    let repo = s.repo("filtered", &[("a.txt", b"one\n")]);
    write(&repo.join("a.txt"), b"two\n");
    configure(&repo, "[filter \"x\"]\n\tclean = touch ran");
    assert_eq!(read(&repo), hidden());
    assert_eq!(summary(&repo), ChangesSummary::default());
}

#[test]
fn a_repository_without_a_commit_shows_the_work_tree() {
    let s = Scratch::new();
    let repo = s.path("fresh");
    s.git(&repo, &["init", "-q"]);
    write(&repo.join("a.txt"), b"one\n");
    s.git(&repo, &["add", "a.txt"]);
    write(&repo.join("a.txt"), b"one\ntwo\n");
    let changes = read(&repo);
    assert!(changes.repository && !changes.hidden);
    assert_eq!(file(&changes, "a.txt").status, ChangeStatus::Added);
    assert!(changes.diff.contains("+two"), "{}", changes.diff);
}

#[test]
fn a_staged_file_in_a_repository_without_a_commit_shows_its_patch_and_counts() {
    let s = Scratch::new();
    let repo = s.path("fresh");
    s.git(&repo, &["init", "-q"]);
    write(&repo.join("staged.txt"), b"one\ntwo\n");
    s.git(&repo, &["add", "staged.txt"]);
    write(&repo.join("loose.txt"), b"not added\n");
    let changes = read(&repo);
    assert!(changes.repository && !changes.hidden && !changes.truncated);
    let staged = file(&changes, "staged.txt");
    assert_eq!(staged.status, ChangeStatus::Added);
    assert_eq!((staged.added, staged.removed), (Some(2), Some(0)));
    assert!(
        changes.diff.contains("+++ b/staged.txt"),
        "{}",
        changes.diff
    );
    assert!(changes.diff.contains("+one\n+two"), "{}", changes.diff);
    // An untracked file is listed, never opened.
    assert_eq!(file(&changes, "loose.txt").status, ChangeStatus::Untracked);
    assert!(!changes.diff.contains("not added"));
}

#[cfg(unix)]
#[test]
fn the_time_limit_covers_gits_whole_run_and_ends_all_it_started() {
    let alive = |pid: &str| {
        Command::new("/bin/kill")
            .args(["-0", pid])
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap()
            .success()
    };
    let s = Scratch::new();
    let real = real_git();
    let limit = Duration::from_secs(3);
    for (name, lingers) in [
        // Its output ends, and it goes on running.
        (
            "quiet",
            "exec >/dev/null; sleep 30 & echo $! >> '{pids}'; wait",
        ),
        // A command it started holds its output open.
        ("holding", "sleep 30 & echo $! >> '{pids}'; wait"),
    ] {
        let repo = s.repo(name, &[("a.txt", b"one\n")]);
        write(&repo.join("a.txt"), b"two\n");
        let pids = s.dir.path().join(format!("{name}.pids"));
        let case = format!(
            "*\" diff \"*) {};;",
            lingers.replace("{pids}", &pids.display().to_string())
        );
        let slow = fake_git(&s, name, &real, &case);
        let started = std::time::Instant::now();
        let changes = changes::read_within(&repo, &slow, limit);
        assert!(
            started.elapsed() < limit + Duration::from_millis(1_500),
            "{name}: {:?}",
            started.elapsed()
        );
        assert!(
            changes.repository && !changes.hidden && changes.truncated,
            "{name}: {changes:?}"
        );
        assert_eq!(file(&changes, "a.txt").status, ChangeStatus::Modified);
        let started: Vec<String> = std::fs::read_to_string(&pids)
            .unwrap()
            .lines()
            .map(|pid| pid.trim().to_owned())
            .collect();
        assert!(!started.is_empty(), "{name}");
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while started.iter().any(|pid| alive(pid)) {
            assert!(
                std::time::Instant::now() < deadline,
                "{name}: what git started outlived it"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

#[test]
fn only_a_folder_that_is_itself_a_repository_is_read() {
    let s = Scratch::new();
    assert_eq!(read(&s.path("plain")), not_repository());
    assert_eq!(read(&s.path("missing/folder")), not_repository());

    let parent = s.repo("parent", &[("secret.txt", b"above\n")]);
    write(&parent.join("secret.txt"), b"changed above\n");
    let inside = parent.join("inside");
    write(&inside.join("a.txt"), b"x\n");
    assert_eq!(read(&inside), not_repository());

    // A `.git` file pointing at a repository elsewhere, as a linked work tree has.
    let linked = s.path("linked");
    write(
        &linked.join(".git"),
        format!("gitdir: {}\n", parent.join(".git").display()).as_bytes(),
    );
    assert_eq!(read(&linked), hidden());
}

#[cfg(unix)]
#[test]
fn a_git_folder_that_is_a_symbolic_link_is_not_followed() {
    let s = Scratch::new();
    let elsewhere = s.repo("elsewhere", &[("a.txt", b"one\n")]);
    write(&elsewhere.join("a.txt"), b"two\n");
    let folder = s.path("folder");
    std::os::unix::fs::symlink(elsewhere.join(".git"), folder.join(".git")).unwrap();
    assert_eq!(read(&folder), hidden());
}

#[test]
fn a_repository_whose_own_configuration_runs_something_is_not_read() {
    let s = Scratch::new();
    let marker = s.dir.path().join("ran");
    let touch = format!("touch '{}'", config_path(&marker));
    let empty = config_path(&s.empty);
    let settings = [
        format!("[filter \"x\"]\n\tclean = {touch}; cat\n\tsmudge = {touch}; cat"),
        format!("[diff \"x\"]\n\ttextconv = {touch}; cat"),
        format!("[diff \"x\"]\n\tcommand = {touch}"),
        format!("[core]\n\tfsmonitor = {touch}"),
        "[core]\n\thooksPath = hooks-elsewhere".to_owned(),
        format!("[core]\n\tsshCommand = {touch}"),
        format!("[include]\n\tpath = {empty}"),
        format!("[includeIf \"gitdir:/\"]\n\tpath = {empty}"),
    ];
    for (n, setting) in settings.iter().enumerate() {
        let repo = s.repo(&format!("r{n}"), &[("a.txt", b"one\n")]);
        write(&repo.join(".gitattributes"), b"* filter=x diff=x\n");
        write(&repo.join("a.txt"), b"two\n");
        configure(&repo, setting);
        assert_eq!(read(&repo), hidden(), "{setting}");
        assert!(!marker.exists(), "{setting} was run");
    }
}

#[cfg(unix)]
#[test]
fn a_check_that_fails_is_cut_or_runs_late_hides_the_repository() {
    let s = Scratch::new();
    let repo = s.repo("repo", &[("a.txt", b"one\n")]);
    write(&repo.join("a.txt"), b"two\n");

    // Too many names to read whole.
    let many: String = (0..2_000)
        .map(|n| format!("[x \"{n:0>40}\"]\n\tk = v\n"))
        .collect();
    configure(&repo, &many);
    assert_eq!(read(&repo), hidden());

    let repo = s.repo("other", &[("a.txt", b"one\n")]);
    write(&repo.join("a.txt"), b"two\n");
    let real = real_git();
    let failing = fake_git(&s, "failing", &real, r#"*" config "*) exit 1;;"#);
    assert_eq!(changes::read(&repo, &failing), hidden());
    let slow = fake_git(&s, "slow", &real, r#"*" config "*) sleep 5;;"#);
    let started = std::time::Instant::now();
    assert_eq!(
        changes::read_within(&repo, &slow, Duration::from_millis(800)),
        hidden()
    );
    assert!(started.elapsed() < Duration::from_secs(4));
}

#[cfg(unix)]
#[test]
fn one_time_limit_covers_the_whole_answer() {
    let s = Scratch::new();
    let repo = s.repo("repo", &[("a.txt", b"one\n")]);
    write(&repo.join("a.txt"), b"two\n");
    let real = real_git();
    // Each `diff` call takes a while; together they take longer than the answer may. The limit
    // leaves seconds for the quick calls before them, so a busy machine still gets the list.
    let slow = fake_git(&s, "slow", &real, r#"*" diff "*) sleep 3;;"#);
    let limit = Duration::from_secs(5);
    let started = std::time::Instant::now();
    let changes = changes::read_within(&repo, &slow, limit);
    assert!(started.elapsed() < limit + Duration::from_millis(2_500));
    assert!(changes.repository && !changes.hidden && changes.truncated);
    assert_eq!(file(&changes, "a.txt").status, ChangeStatus::Modified);
    assert_eq!(changes.diff, "");
}

#[test]
fn submodules_and_nested_repositories_are_not_entered() {
    let s = Scratch::new();
    let marker = s.dir.path().join("ran");
    let lib = s.repo("lib", &[("lib.txt", b"lib\n")]);
    let repo = s.repo("repo", &[("a.txt", b"one\n")]);
    s.git(
        &repo,
        &["submodule", "add", "-q", lib.to_str().unwrap(), "sub"],
    );
    s.git(&repo, &["commit", "-q", "-m", "sub"]);
    write(&repo.join("sub/lib.txt"), b"changed inside\n");
    // A nested repository, never added, whose own filter would leave the marker.
    let nested = repo.join("nested");
    std::fs::create_dir_all(&nested).unwrap();
    s.git(&nested, &["init", "-q"]);
    write(&nested.join("inner.txt"), b"inner\n");
    write(&nested.join(".gitattributes"), b"* filter=x\n");
    configure(
        &nested,
        &format!(
            "[filter \"x\"]\n\tclean = touch '{}'; cat",
            config_path(&marker)
        ),
    );

    let changes = read(&repo);
    assert!(changes.repository && !changes.hidden);
    let paths: Vec<&str> = changes.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(paths, vec!["nested/"], "{changes:#?}");
    assert!(!changes.diff.contains("changed inside"));
    assert!(!marker.exists(), "the nested repository's filter was run");
}

#[test]
fn a_diff_over_the_cap_is_cut() {
    let s = Scratch::new();
    let repo = s.repo("repo", &[("big.txt", b"start\n")]);
    let line = "x".repeat(99);
    let big: String = (0..(MAX_DIFF / 100 + 100))
        .map(|n| format!("{line}{}\n", n % 10))
        .collect();
    write(&repo.join("big.txt"), big.as_bytes());
    let changes = read(&repo);
    assert!(changes.truncated);
    assert!(changes.diff.len() <= MAX_DIFF);
    assert!(changes.diff.len() > MAX_DIFF - 4096);
    assert_eq!(file(&changes, "big.txt").status, ChangeStatus::Modified);
}

#[test]
fn more_files_than_the_list_holds_are_cut() {
    let s = Scratch::new();
    let repo = s.repo("repo", &[]);
    for n in 0..=MAX_FILES {
        write(&repo.join(format!("f{n:04}.txt")), b"");
    }
    let changes = read(&repo);
    assert_eq!(changes.files.len(), MAX_FILES);
    assert!(changes.truncated);
}

#[cfg(unix)]
#[test]
fn hooks_external_diffs_and_outside_settings_are_never_run() {
    use std::os::unix::fs::PermissionsExt;
    let s = Scratch::new();
    let marker = s.dir.path().join("ran");
    let script = s.dir.path().join("mark.sh");
    write(
        &script,
        format!("#!/bin/sh\ntouch '{}'\n", marker.display()).as_bytes(),
    );
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let repo = s.repo("repo", &[("a.txt", b"one\n"), ("b.txt", b"same\n")]);
    for hook in ["post-index-change", "pre-commit", "post-checkout"] {
        let path = repo.join(".git/hooks").join(hook);
        std::fs::copy(&script, &path).unwrap();
    }
    // The index is out of date for b.txt, so a status that wrote it would run the hook.
    std::thread::sleep(Duration::from_millis(1_100));
    write(&repo.join("b.txt"), b"same\n");
    write(&repo.join("a.txt"), b"two\n");
    configure(&repo, &format!("[diff]\n\texternal = {}", script.display()));
    // Configuration and variables of the computer's: none of them is used.
    let global = s.dir.path().join("global.gitconfig");
    write(
        &global,
        format!(
            "[filter \"x\"]\n\tclean = {0}\n[diff]\n\texternal = {0}\n[core]\n\tfsmonitor = {0}\n",
            script.display()
        )
        .as_bytes(),
    );
    write(&repo.join(".gitattributes"), b"* filter=x\n");
    let mut env = env();
    env.insert("GIT_CONFIG_GLOBAL".into(), global.display().to_string());
    env.insert("GIT_EXTERNAL_DIFF".into(), script.display().to_string());
    env.insert("GIT_CONFIG_COUNT".into(), "1".into());
    env.insert("GIT_CONFIG_KEY_0".into(), "core.fsmonitor".into());
    env.insert("GIT_CONFIG_VALUE_0".into(), script.display().to_string());

    let changes = changes::read(&repo, &env);
    assert!(changes.repository && !changes.hidden, "{changes:#?}");
    assert!(changes.diff.contains("+two"), "{}", changes.diff);
    assert!(
        !marker.exists(),
        "a hook, a diff driver or a filter was run"
    );
}

/// What the owner's git ignores is no change here either. Their `core.excludesFile` counts, read from
/// their own configuration; one that git cannot read hides nothing, and no repository.
#[test]
fn files_the_owner_ignores_in_their_own_excludes_file_are_not_listed() {
    let s = Scratch::new();
    let repo = s.repo("repo", &[("a.txt", b"one\n")]);
    write(&repo.join("a.txt"), b"two\n");
    write(&repo.join("docs/kept.md"), b"listed\n");
    write(&repo.join("docs/notes.mine"), b"the owner's\n");
    let home = s.path("home");
    write(&home.join("ignore"), b"*.mine\n");
    let mut env = env();
    env.insert("HOME".into(), home.display().to_string());
    env.remove("XDG_CONFIG_HOME");
    let listed = |config: &[u8]| -> Vec<String> {
        write(&home.join(".gitconfig"), config);
        let changes = changes::read(&repo, &env);
        assert!(changes.repository && !changes.hidden, "{changes:#?}");
        changes.files.into_iter().map(|file| file.path).collect()
    };
    let all = ["a.txt", "docs/kept.md", "docs/notes.mine"];
    assert_eq!(listed(b"[core]\n\texcludesFile = ~/ignore\n"), all[..2]);
    // Beside a key without a value, and beside a file git makes no path of.
    for other in ["autocrlf", "attributesFile = ~nobody-here/attributes"] {
        let config = format!("[core]\n\t{other}\n\texcludesFile = ~/ignore\n");
        assert_eq!(listed(config.as_bytes()), all[..2], "{other}");
    }
    assert_eq!(listed(b""), all);
    assert_eq!(listed(b"[core\n"), all);
    assert_eq!(
        listed(b"[core]\n\texcludesFile = ~nobody-here/ignore\n"),
        all
    );
}

/// Files the owner's git wrote with CRLF line endings, as Git for Windows does by default, are read
/// as that git reads them: the endings are no change, in the list, the counts or the patch.
#[test]
fn line_endings_the_owner_s_git_writes_are_no_change() {
    let s = Scratch::new();
    let lines: String = (1..=100).map(|n| format!("line {n}\n")).collect();
    let files = [("a.txt", lines.as_bytes()), ("b.txt", lines.as_bytes())];
    let origin = s.repo("origin", &files);
    let repo = s.dir.path().join("clone");
    let from_to = [origin.to_str().unwrap(), repo.to_str().unwrap()];
    s.git(
        s.dir.path(),
        &[
            "-c",
            "core.autocrlf=true",
            "clone",
            "-q",
            from_to[0],
            from_to[1],
        ],
    );
    let crlf = lines.replace('\n', "\r\n");
    assert_eq!(std::fs::read_to_string(repo.join("a.txt")).unwrap(), crlf);
    let home = s.path("home");
    write(&home.join("attributes"), b"*.txt text eol=crlf\n");
    let mut env = env();
    env.insert("HOME".into(), home.display().to_string());
    env.remove("XDG_CONFIG_HOME");
    let shown = |config: &str| {
        write(&home.join(".gitconfig"), config.as_bytes());
        let changes = changes::read(&repo, &env);
        assert!(
            changes.repository && !changes.hidden,
            "{config}: {changes:#?}"
        );
        let files: Vec<_> = changes
            .files
            .iter()
            .map(|file| (file.path.clone(), file.added, file.removed))
            .collect();
        let summary = changes::read_summary(&repo, &env);
        assert_eq!(summary.files as usize, files.len(), "{config}: {summary:?}");
        (files, changes.diff)
    };
    let converting = [
        "[core]\n\tautocrlf = true\n",
        // Set without a value, it is on.
        "[core]\n\tautocrlf\n",
        "[core]\n\tattributesFile = ~/attributes\n",
        // One that git makes no path of takes none of the others with it.
        "[core]\n\tautocrlf = true\n\texcludesFile = ~nobody-here/ignore\n",
    ];
    // As cloned, and with a file written again as it was, which git then has to read.
    for config in converting {
        assert_eq!(shown(config), (vec![], String::new()), "{config}");
    }
    write(&repo.join("b.txt"), crlf.as_bytes());
    let edited = crlf.replace("line 50\r\n", "line fifty\r\n");
    write(&repo.join("a.txt"), edited.as_bytes());
    for config in converting {
        let (files, diff) = shown(config);
        let one = ("a.txt".to_owned(), Some(1), Some(1));
        assert_eq!(files, [one], "{config}");
        assert!(
            diff.contains("\n-line 50\n+line fifty\n"),
            "{config}: {diff}"
        );
        assert!(!diff.contains('\r'), "{config}: {diff}");
    }
    // A git that converts nothing sees every line changed; and so it is with a value git cannot
    // read, which hides nothing.
    let all = |path: &str| (path.to_owned(), Some(100), Some(100));
    for value in ["false", "maybe", "\"true \"", "3g"] {
        let (files, _) = shown(&format!("[core]\n\tautocrlf = {value}\n"));
        assert_eq!(files, [all("a.txt"), all("b.txt")], "{value}");
    }
    // Nor does an attributes file git ends with an error on.
    write(&home.join("attributes"), b"*.txt working-tree-encoding\n");
    let (files, _) = shown("[core]\n\tautocrlf = true\n\tattributesFile = ~/attributes\n");
    assert_eq!(files, [all("a.txt"), all("b.txt")]);
}

#[cfg(unix)]
#[test]
fn an_untracked_symbolic_link_out_of_the_folder_is_listed_not_read() {
    let s = Scratch::new();
    let outside = s.dir.path().join("outside.txt");
    write(&outside, b"SECRET OUTSIDE\n");
    let repo = s.repo("repo", &[("a.txt", b"one\n")]);
    std::os::unix::fs::symlink(&outside, repo.join("link.txt")).unwrap();
    let changes = read(&repo);
    let link = file(&changes, "link.txt");
    assert_eq!(link.status, ChangeStatus::Untracked);
    assert_eq!((link.added, link.removed), (None, None));
    assert!(!changes.diff.contains("SECRET"));
}

#[test]
fn a_computer_without_git_has_no_repository() {
    let s = Scratch::new();
    let repo = s.repo("repo", &[("a.txt", b"one\n")]);
    let empty = s.path("no-bin");
    let env = Env::from([
        ("PATH".to_owned(), empty.display().to_string()),
        ("HOME".to_owned(), empty.display().to_string()),
    ]);
    // The usual folders are looked in too; only where none has git is there no repository.
    let found = relay_agents::delegate::find_executable(&env, "git");
    if found.is_none() {
        assert_eq!(changes::read(&repo, &env), not_repository());
    }
}

/// Also where git had to read files to know that they are unchanged, as when an agent took its edit
/// back. `git diff` writes that down by itself, and an agent's `git add` fails while it does.
#[test]
fn reading_writes_nothing_to_the_repository() {
    let s = Scratch::new();
    let (text, image): (&[u8], &[u8]) = (b"one\n", b"\x89PNG\0one");
    let repo = s.repo(
        "repo",
        &[("a.txt", text), ("b.txt", text), ("c.png", image)],
    );
    write(&repo.join("a.txt"), b"two\n");
    let earlier = SystemTime::now() - Duration::from_secs(3600);
    for (name, content) in [("b.txt", text), ("c.png", image)] {
        write(&repo.join(name), content);
        relay_core::fs_util::set_times(&repo.join(name), earlier).unwrap();
    }
    let before = snapshot(&repo.join(".git"));
    let changes = read(&repo);
    assert_eq!(snapshot(&repo.join(".git")), before);
    let listed: Vec<_> = changes.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(listed, ["a.txt"]);
    assert_eq!(
        changes.diff.matches("diff --git").count(),
        1,
        "{}",
        changes.diff
    );
}

/// Every file under `dir` with its length and change time.
fn snapshot(dir: &Path) -> Vec<(PathBuf, u64, SystemTime)> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let entry = entry.unwrap();
            let meta = entry.metadata().unwrap();
            if meta.is_dir() {
                stack.push(entry.path());
            } else {
                out.push((entry.path(), meta.len(), meta.modified().unwrap()));
            }
        }
    }
    out.sort();
    out
}

#[cfg(unix)]
fn real_git() -> PathBuf {
    relay_agents::delegate::find_executable(&env(), "git").expect("git is installed")
}

/// An environment whose `git` is a script that does `case` first, then runs the real git.
#[cfg(unix)]
fn fake_git(s: &Scratch, name: &str, real: &Path, case: &str) -> Env {
    use std::os::unix::fs::PermissionsExt;
    let bin = s.path(name);
    let script = bin.join("git");
    write(
        &script,
        format!(
            "#!/bin/sh\ncase \" $* \" in\n{case}\nesac\nexec '{}' \"$@\"\n",
            real.display()
        )
        .as_bytes(),
    );
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    // A process another test starts at the moment the script is written may hold it open for
    // writing until it runs its own program ("text file busy"): wait until it can be run.
    for _ in 0..100 {
        match Command::new(&script)
            .arg("--version")
            .stdout(std::process::Stdio::null())
            .status()
        {
            Err(error) if error.raw_os_error() == Some(libc::ETXTBSY) => {
                std::thread::sleep(Duration::from_millis(20));
            }
            _ => break,
        }
    }
    let mut env = env();
    let path = env.get("PATH").cloned().unwrap_or_default();
    env.insert("PATH".into(), format!("{}:{path}", bin.display()));
    env
}
