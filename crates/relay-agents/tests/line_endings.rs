//! A working copy in which the owner's own git writes files in other bytes than the repository
//! stores, with other line endings for one: what looking at it, deleting it and undoing a turn in
//! it make of them. The git side alone, with an owner's `HOME` for each test.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime};

use relay_agents::env::Env;
use relay_agents::restore::{self, Ask, PointKind, Target};
use relay_agents::worktrees::{self, Made, Plan, Refusal, WorkingCopy};
use tempfile::TempDir;

const LF: &str = "one\ntwo\nthree\n";
const CRLF: &str = "one\r\ntwo\r\nthree\r\n";
const THREAD: &str = "thread-1";

/// Settings with which the owner's git writes text files with CRLF line endings: Git for Windows'
/// default, and an attributes file of the owner's.
const AUTOCRLF: &str = "[core]\n\tautocrlf = true\n";
const ATTRIBUTES: &str = "[core]\n\tattributesFile = ~/attributes\n";
/// The owner's git ignores `*.mine` and `scratch/` everywhere.
const IGNORE: &str = "[core]\n\texcludesFile = ~/ignore\n";

/// A repository with `a.txt`, `b.txt` and `c.txt` of [`LF`], a working copy Relay made of it, and
/// an owner whose git is configured with `config`.
struct Case {
    dir: TempDir,
    env: Env,
    repo: PathBuf,
    base: String,
    made: Made,
}

impl Case {
    fn new(config: &str) -> Case {
        Case::in_repository(config, |_, _| {})
    }

    /// [`Case::new`] with what `ready` does in the repository before its first commit.
    fn in_repository(config: &str, ready: impl FnOnce(&Env, &Path)) -> Case {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("attributes"), "*.txt text eol=crlf\n").unwrap();
        std::fs::write(home.join("ignore"), "*.mine\nscratch/\n").unwrap();
        let owner = "[user]\n\tname = Test Owner\n\temail = owner@example.com\n";
        std::fs::write(home.join(".gitconfig"), format!("{owner}{config}")).unwrap();
        let mut env: Env = std::env::vars().collect();
        env.insert("HOME".to_owned(), home.display().to_string());
        env.remove("XDG_CONFIG_HOME");
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let repo = relay_core::fs_util::real_path(&repo).unwrap();
        for file in ["a.txt", "b.txt", "c.txt"] {
            std::fs::write(repo.join(file), LF).unwrap();
        }
        git(&env, &repo, &["init", "-q"]);
        ready(&env, &repo);
        git(&env, &repo, &["add", "--ignore-removal", "."]);
        git(&env, &repo, &["commit", "-q", "-m", "First"]);
        let base = git(&env, &repo, &["rev-parse", "HEAD"]).trim().to_owned();
        let plan = Plan {
            project: &repo,
            parent: &dir.path().join("copies"),
            base: &base,
            name: "work",
            allowed: &|_| true,
        };
        let made = worktrees::create(&plan, &env).unwrap();
        Case {
            dir,
            env,
            repo,
            base,
            made,
        }
    }

    fn copy(&self) -> WorkingCopy<'_> {
        WorkingCopy {
            project: &self.repo,
            real: &self.made.real,
            record: Some(&self.made.record),
            branch: &self.made.branch,
            base: &self.base,
        }
    }

    fn at(&self, file: &str) -> PathBuf {
        self.made.real.join(file)
    }

    fn read(&self, file: &str) -> String {
        std::fs::read_to_string(self.at(file)).unwrap()
    }

    fn write(&self, file: &str, text: &str) {
        std::fs::write(self.at(file), text).unwrap();
    }

    /// The owner's git, in the copy.
    fn git(&self, args: &[&str]) -> String {
        git(&self.env, &self.made.real, args)
    }

    /// The owner's git writes `b.txt` again, with its line endings, as `git restore` and
    /// `git stash` do.
    fn written_by_the_owner_s_git(&self) {
        self.write("b.txt", "something else\n");
        self.git(&["checkout", "-q", "--", "b.txt"]);
        assert_eq!(self.read("b.txt"), CRLF);
        self.settled("b.txt");
    }

    /// The owner's git calls `file` unchanged and remembers it so, though it is on disk in other
    /// bytes than it stores: it does not read the file again to tell.
    fn settled(&self, file: &str) {
        // Older than the index git writes now: one of the same second is read again.
        let earlier = SystemTime::now() - Duration::from_secs(60);
        relay_core::fs_util::set_times(&self.at(file), earlier).unwrap();
        // Two letters for each file: what is staged, and what is changed since.
        let status = self.git(&["status", "--porcelain"]);
        assert!(status.lines().all(|l| l.as_bytes()[1] == b' '), "{status}");
        let plain = ["-c", "core.autocrlf=false", "-c", "core.attributesFile="];
        let unread = self.git(&[&plain[..], &["diff-files", "--name-only", "--", file]].concat());
        assert_eq!(unread, "", "git remembers {file}");
    }

    /// Every file of the copy with its bytes.
    fn files(&self) -> BTreeMap<String, Vec<u8>> {
        std::fs::read_dir(&self.made.real)
            .unwrap()
            .map(|entry| entry.unwrap())
            .filter(|entry| entry.file_name() != ".git")
            .map(|entry| {
                let name = entry.file_name().to_string_lossy().into_owned();
                (name, std::fs::read(entry.path()).unwrap())
            })
            .collect()
    }

    /// `turn` changes the copy, is undone, and the undo is undone: each time every file has the
    /// bytes it had, and what is changed is what `turn` changed.
    fn undoes(&self, what: &str, turn: impl FnOnce()) {
        let point = |kind| {
            restore::make_point(&self.made.real, THREAD, 1, kind, &self.env)
                .unwrap_or_else(|state| panic!("{what}: {state:?}"))
        };
        let before = self.files();
        let start = point(PointKind::Start);
        turn();
        let after = self.files();
        let end = point(PointKind::End);
        let changed: Vec<&String> = before
            .keys()
            .chain(after.keys().filter(|file| !before.contains_key(*file)))
            .filter(|file| before.get(*file) != after.get(*file))
            .collect();
        let to_start = Target::Start {
            turn: 1,
            commit: &start,
        };
        for (target, left, wanted) in [
            (to_start, &end, &before),
            (Target::Recovery, &start, &after),
        ] {
            let ask = Ask {
                copy: &self.made.real,
                record: &self.made.record,
                thread: THREAD,
                target,
                left: Some(left),
                keeps_recovery: false,
            };
            let shown = restore::preview(&ask, &self.env).unwrap();
            let mut paths: Vec<&String> = shown.paths.iter().map(|p| &p.path).collect();
            paths.sort_by_key(|path| changed.iter().position(|file| file == path));
            assert_eq!(paths, changed, "{what}");
            let done = restore::apply(&ask, &shown.fingerprint, || true, &self.env);
            assert_eq!(done, Ok(()), "{what}");
            let now = self.files();
            for (file, bytes) in wanted {
                assert_eq!(now.get(file), Some(bytes), "{what}: {file}");
            }
            assert_eq!(now.len(), wanted.len(), "{what}: {:?}", now.keys());
        }
    }
}

/// The owner's git in `dir`, with their own configuration only; its output.
fn git(env: &Env, dir: &Path, args: &[&str]) -> String {
    git_with(env, dir, args, "")
}

/// [`git`] with `input` to read.
fn git_with(env: &Env, dir: &Path, args: &[&str], input: &str) -> String {
    let mut child = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env_clear()
        .envs(env)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // git may end before it has read everything; how it ended is looked at below.
    let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
    let done = child.wait_with_output().unwrap();
    assert!(
        done.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&done.stderr)
    );
    String::from_utf8_lossy(&done.stdout).into_owned()
}

/// `path` with `/` between its parts, as the shell git runs a filter with takes it.
fn slashes(path: &Path) -> String {
    path.display().to_string().replace('\\', "/")
}

#[test]
fn a_copy_is_looked_at_and_deleted_as_the_owner_s_git_reads_it() {
    for config in [AUTOCRLF, ATTRIBUTES] {
        let case = Case::new(config);
        case.written_by_the_owner_s_git();
        // Written again as it was, so that git has to read it.
        case.write("b.txt", CRLF);
        let found = worktrees::inspect(&case.copy(), &case.env).unwrap();
        assert_eq!((found.changed, found.files), (0, vec![]), "{config}");
        // Not by force: git looks for changes itself once more.
        worktrees::remove(&case.copy(), false, found.keeps_branch, &case.env).unwrap();
        assert!(!case.made.real.exists(), "{config}");
    }
}

#[test]
fn a_copy_with_only_what_the_owner_ignores_is_deleted() {
    let case = Case::new(IGNORE);
    case.write("notes.mine", "the owner's\n");
    let found = worktrees::inspect(&case.copy(), &case.env).unwrap();
    assert_eq!((found.changed, found.ignored), (0, 1));
    worktrees::remove(&case.copy(), false, found.keeps_branch, &case.env).unwrap();
    assert!(!case.made.real.exists());
}

/// An ignored folder is deleted with the copy; not one that is a repository, whose commits may be
/// nowhere else, whoever ignores it.
#[test]
fn a_repository_in_an_ignored_folder_keeps_the_copy() {
    let by_the_project = |_: &Env, repo: &Path| {
        std::fs::write(repo.join(".gitignore"), "scratch/\n").unwrap();
    };
    for case in [Case::new(IGNORE), Case::in_repository("", by_the_project)] {
        let scratch = case.at("scratch");
        std::fs::create_dir_all(&scratch).unwrap();
        std::fs::write(scratch.join("work.txt"), LF).unwrap();
        let found = worktrees::inspect(&case.copy(), &case.env).unwrap();
        assert_eq!((found.changed, found.ignored), (0, 1));
        git(&case.env, &scratch, &["init", "-q"]);
        let found = worktrees::inspect(&case.copy(), &case.env);
        assert_eq!(found, Err(Refusal::Nested));
    }
}

/// git looks for changes itself before it deletes a copy that has none: in the copy, with the
/// copy's own configuration.
#[test]
fn deleting_a_copy_runs_no_filter_its_own_configuration_names() {
    let by_the_owner = |case: &Case| {
        let file = case.dir.path().join("home").join("attributes");
        std::fs::write(file, "*.txt filter=evil\n").unwrap();
    };
    let by_a_commit = |case: &Case| {
        case.write(".gitattributes", "*.txt filter=evil\n");
        case.git(&["add", "-A"]);
        case.git(&["commit", "-q", "-m", "Attributes"]);
    };
    for (config, named) in [
        (ATTRIBUTES, &by_the_owner as &dyn Fn(&Case)),
        ("", &by_a_commit),
    ] {
        let case = Case::new(config);
        named(&case);
        let marker = case.dir.path().join("filter-ran");
        let command = format!("sh -c 'echo ran >> \"{}\"; cat'", slashes(&marker));
        case.git(&["config", "core.repositoryFormatVersion", "1"]);
        case.git(&["config", "extensions.worktreeConfig", "true"]);
        case.git(&["config", "--worktree", "filter.evil.clean", &command]);
        // Written again as it was: git reads it, through the filter.
        case.write("a.txt", LF);
        case.git(&["status", "--porcelain"]);
        assert!(marker.exists(), "the filter is not set up to run");
        std::fs::remove_file(&marker).unwrap();
        case.write("a.txt", LF);

        let found = worktrees::inspect(&case.copy(), &case.env).unwrap();
        assert_eq!(found.changed, 0, "{config}");
        worktrees::remove(&case.copy(), false, found.keeps_branch, &case.env).unwrap();
        assert!(!case.made.real.exists(), "{config}");
        assert!(!marker.exists(), "{config}: a filter ran");
    }
}

/// A turn that changes a file Relay wrote, with LF line endings, one the owner's git wrote, with
/// CRLF ones, or both.
#[test]
fn a_restore_puts_back_the_line_endings_that_were_there() {
    for (config, changed) in [
        (AUTOCRLF, &["a.txt"][..]),
        (AUTOCRLF, &["b.txt"]),
        (AUTOCRLF, &["a.txt", "b.txt"]),
        (ATTRIBUTES, &["a.txt", "b.txt"]),
    ] {
        let case = Case::new(config);
        case.written_by_the_owner_s_git();
        assert_eq!(case.read("a.txt"), LF);
        case.undoes(&format!("{config}: {changed:?}"), || {
            for file in changed {
                case.write(file, &case.read(file).replace("two", "TWO"));
            }
        });
        // The owner's git agrees on what is changed now.
        let status = case.git(&["status", "--porcelain"]);
        assert_eq!(status.lines().count(), changed.len(), "{status}");
    }
}

/// git stores `b.txt` in other bytes than the file has in the copy of `case`, and calls it
/// unchanged. A turn that leaves the file alone is undone as a whole, and one that changes it
/// gives it back.
fn is_kept(what: &str, case: &Case) {
    let status = case.git(&["status", "--porcelain"]);
    case.undoes(&format!("{what}, another file"), || {
        case.write("a.txt", "changed\n");
    });
    // The owner's git goes on calling the file what it did.
    let now = case.git(&["status", "--porcelain"]);
    assert_eq!(now, format!(" M a.txt\n{status}"), "{what}");
    case.undoes(&format!("{what}, the file"), || {
        case.write("b.txt", "changed\n");
    });
}

/// The owner's git stores `text`, the content of `b.txt`, as `stored`.
fn commit(case: &Case, text: &str, stored: &str) {
    case.write("b.txt", text);
    case.git(&["add", "-A"]);
    case.git(&["commit", "-q", "-m", "Stored", "--allow-empty"]);
    assert_eq!(case.git(&["show", "HEAD:b.txt"]), stored);
    case.settled("b.txt");
}

#[test]
fn a_restore_keeps_a_file_the_owner_s_git_added_with_other_line_endings() {
    // `input` only converts what git stores.
    let case = Case::new("[core]\n\tautocrlf = input\n\tsafecrlf = false\n");
    commit(&case, CRLF, LF);
    is_kept("committed", &case);

    let case = Case::new(AUTOCRLF);
    case.write("b.txt", &CRLF.replace("two", "2"));
    case.git(&["add", "b.txt"]);
    case.settled("b.txt");
    is_kept("staged", &case);
}

#[test]
fn a_restore_keeps_a_file_git_would_not_convert_any_more() {
    let case = Case::new(AUTOCRLF);
    case.written_by_the_owner_s_git();
    case.git(&["config", "core.autocrlf", "false"]);
    is_kept("turned off", &case);

    // The repository's own setting, and then its attributes against it.
    let case = Case::in_repository("", |env, repo| {
        git(env, repo, &["config", "core.autocrlf", "true"]);
    });
    assert_eq!(case.read("b.txt"), CRLF);
    for file in ["a.txt", "b.txt", "c.txt"] {
        case.settled(file);
    }
    case.write(".gitattributes", "* -text\n");
    case.git(&["add", ".gitattributes"]);
    case.git(&["commit", "-q", "-m", "No text"]);
    is_kept("no text file", &case);
}

/// What a filter does only the owner's git knows: Relay's runs none. The repository calls every
/// file text as well, with the line endings Relay wrote: without `eol=lf` Windows has CRLF ones.
#[test]
fn a_restore_keeps_what_a_filter_stores_otherwise() {
    // As Git LFS does.
    let point = "\tclean = \"cat > /dev/null; echo pointer\"\n";
    let case = Case::new(&format!("[filter \"point\"]\n{point}"));
    case.write(".gitattributes", "* text=auto eol=lf\nb.txt filter=point\n");
    commit(&case, "the content\n", "pointer\n");
    is_kept("pointer", &case);

    // As nbstripout does, here named by the owner's attributes file alone.
    let strip = "\tclean = sed /output/d\n";
    let case = Case::new(&format!("{ATTRIBUTES}[filter \"strip\"]\n{strip}"));
    let attributes = case.dir.path().join("home").join("attributes");
    std::fs::write(attributes, "b.txt filter=strip\n").unwrap();
    case.write(".gitattributes", "* text=auto eol=lf\n");
    commit(&case, "one\noutput\ntwo\n", "one\ntwo\n");
    is_kept("stripped", &case);
}

/// There Relay's git converts as the owner's does: it wrote every file with CRLF line endings.
#[test]
fn a_repository_that_has_git_convert_by_itself_is_restored_as_git_writes_it() {
    let by_attributes = |_: &Env, repo: &Path| {
        std::fs::write(repo.join(".gitattributes"), "*.txt text eol=crlf\n").unwrap();
    };
    let by_setting = |env: &Env, repo: &Path| {
        git(env, repo, &["config", "core.autocrlf", "true"]);
    };
    for (what, case) in [
        ("attributes", Case::in_repository(AUTOCRLF, by_attributes)),
        ("setting", Case::in_repository(AUTOCRLF, by_setting)),
    ] {
        assert_eq!(case.read("a.txt"), CRLF, "{what}");
        case.undoes(what, || case.write("a.txt", &CRLF.replace("two", "TWO")));
    }
}

/// What a turn says about line endings holds for no file of the point it is undone to.
#[test]
fn a_turn_that_adds_attributes_is_undone_without_them() {
    let case = Case::new("");
    case.undoes("added", || {
        case.write(".gitattributes", "*.txt text eol=crlf\n");
        case.write("a.txt", &CRLF.replace("two", "TWO"));
        std::fs::remove_file(case.at("c.txt")).unwrap();
    });
}

/// More files than a point takes changes, each on disk with CRLF line endings, as "fix the line
/// endings" leaves them: the owner's git calls them unchanged.
#[test]
fn files_the_owner_s_git_wrote_are_no_changes_a_point_has_too_many_of() {
    let many = restore::MAX_POINT_ENTRIES + 1;
    let case = Case::in_repository(AUTOCRLF, |env, repo| {
        let stored = git(env, repo, &["hash-object", "-w", "a.txt"]);
        let entry = |n| format!("100644 {}\tmany/{n}.txt\n", stored.trim());
        let entries: String = (0..many).map(entry).collect();
        git_with(env, repo, &["update-index", "--index-info"], &entries);
        // The repository's own setting, while the copy is made.
        git(env, repo, &["config", "core.autocrlf", "true"]);
    });
    let earlier = SystemTime::now() - Duration::from_secs(60);
    for n in 0..many {
        relay_core::fs_util::set_times(&case.at(&format!("many/{n}.txt")), earlier).unwrap();
    }
    case.settled("many/0.txt");
    git(
        &case.env,
        &case.repo,
        &["config", "--unset", "core.autocrlf"],
    );
    let point = restore::make_point(&case.made.real, THREAD, 1, PointKind::Start, &case.env);
    let held = format!("{}:many/0.txt", point.unwrap());
    assert_eq!(case.git(&["cat-file", "blob", &held]), CRLF);
}

/// A path longer than the 260 characters Windows takes by itself, in the repository and in the
/// copy, for an owner whose git takes it.
#[cfg(windows)]
#[test]
fn long_paths_are_read_and_written_when_the_owner_s_git_does() {
    let long = vec!["folder".repeat(9); 5].join("/") + "/a.txt";
    let case = Case::in_repository("[core]\n\tlongpaths = true\n", |_, repo| {
        let file = repo.join(&long);
        assert!(file.as_os_str().len() > 260);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, LF).unwrap();
    });
    assert_eq!(case.read(&long), LF);
    case.write(&long, &LF.replace("two", "TWO"));
    let changes = relay_agents::changes::read(&case.made.real, &case.env);
    let files: Vec<_> = changes.files.iter().map(|f| (&f.path, f.added)).collect();
    assert_eq!(files, [(&long, Some(1))], "{changes:?}");
    case.write(&long, LF);
    let found = worktrees::inspect(&case.copy(), &case.env).unwrap();
    assert_eq!((found.changed, found.files), (0, vec![]));
    worktrees::remove(&case.copy(), false, found.keeps_branch, &case.env).unwrap();
    assert!(!case.made.real.exists());
}
