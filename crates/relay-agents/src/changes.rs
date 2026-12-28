//! What changed in a thread's project folder since its last commit, as git tells it. Only reads:
//! nothing here stages, commits or writes to the repository.
//!
//! Every doubt ends in "not shown", never in "read anyway": only a folder whose own `.git` is a
//! real directory, or a working copy git made of a repository whose own record leads back to it
//! ([`repository`]), is read; git runs with an environment and a configuration of its own (of the
//! owner's it takes only what says how files are read, [`owner::FILES`]: their line endings and
//! which ones they ignore), and a repository whose own configuration names anything git would run
//! (a filter, a diff command, hooks, an include) is not read at all.

use std::collections::HashMap;
use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use relay_core::fs_util::real_path;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::delegate::find_executable;
use crate::env::{Env, env_get};
use crate::owner::{self, Settings};
use crate::providers::provider_env;

/// How much of a folder's changes one answer carries.
pub const MAX_DIFF: usize = 300 * 1024;

/// How much of the status one answer carries, and how long git may take for the whole answer.
pub const MAX_STATUS: usize = 64 * 1024;
pub const GIT_TIME: Duration = Duration::from_secs(15);
/// How long git may take for [`read_summary`]: a header is not worth waiting longer for.
pub const SUMMARY_TIME: Duration = Duration::from_secs(5);

/// The most files one answer lists.
pub const MAX_FILES: usize = 2_000;
/// How much of the NUL-separated file list, and of the line counts, one answer reads: room for
/// [`MAX_FILES`] files with long paths.
pub const MAX_LIST: usize = 512 * 1024;
/// How much of the names in the repository's own configuration the check reads.
const MAX_CONFIG: usize = 64 * 1024;

/// Settings every reading git call gets: no file-system monitor, no hooks and no transport (with
/// [`git_env`]'s `GIT_ALLOW_PROTOCOL`, which a repository's own `protocol.<name>.allow` cannot
/// open again). Nor does `git diff` write to the index which files it found unchanged: it holds
/// `index.lock` for that, whatever `GIT_OPTIONAL_LOCKS` says, and an agent's own `git add` fails
/// meanwhile. Until some other git command writes it, each answer reads those files again.
const GUARDS: &[&str] = &[
    "-c",
    "core.fsmonitor=false",
    "-c",
    "core.hooksPath=/dev/null",
    "-c",
    "protocol.allow=never",
    "-c",
    "diff.autoRefreshIndex=false",
];
/// The diff's shape: plain text, nothing outside git run for it, submodules not entered.
const SHAPE: &[&str] = &[
    "--no-color",
    "--no-ext-diff",
    "--no-textconv",
    "--ignore-submodules=all",
];

/// What changed in a folder since its last commit.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Changes {
    /// The folder is itself a git repository.
    pub repository: bool,
    /// Its own configuration names something git would run, or it could not be checked:
    /// nothing was read.
    pub hidden: bool,
    /// The branch checked out in the folder, without `refs/heads/`; `None` when `HEAD` is
    /// detached or nothing was read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    pub files: Vec<ChangedFile>,
    /// Unified diff against `HEAD` (or against the empty tree when there is no commit yet).
    pub diff: String,
    /// A cap or the time limit cut something.
    pub truncated: bool,
}

/// How much changed in a folder since its last commit, and on which branch: what a session's
/// header says. Read as [`Changes`] are, without the patch.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangesSummary {
    /// The folder is itself a git repository, and was read.
    pub repository: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// Changed files git tracks.
    pub files: u32,
    /// New files git does not track yet. Never opened, so their lines are not counted.
    pub untracked: u32,
    pub added: u64,
    pub removed: u64,
    /// A cap or the time limit cut something: there is more than this says.
    pub truncated: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangedFile {
    /// Relative to the folder, as git prints it, with `/` separators.
    pub path: String,
    /// Where a renamed file was before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_path: Option<String>,
    pub status: ChangeStatus,
    /// Lines added; `None` for a binary file and for an untracked one (never opened).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub added: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub removed: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ChangeStatus {
    Added,
    Modified,
    Deleted,
    Renamed,
    Untracked,
}

impl Changes {
    fn outside() -> Self {
        Self::default()
    }

    fn hidden() -> Self {
        Self {
            repository: true,
            hidden: true,
            ..Self::default()
        }
    }
}

/// How one git call ended.
enum Run {
    /// It printed this (at most the cap) and ended well, or was ended because it printed more
    /// (`true`).
    Done(Vec<u8>, bool),
    /// It could not start, or failed, with this exit code when it had one.
    Failed(Option<i32>),
    /// The answer's time ran out.
    Late,
}

/// git on the repository of this very folder, with its git folder named outright
/// ([`repository`]), so that nothing above it, no other work tree and no submodule is looked at.
#[derive(Clone)]
struct Git {
    exe: PathBuf,
    env: Env,
    folder: PathBuf,
    git_dir: PathBuf,
    deadline: Instant,
    /// The owner's settings for files, for the command line ([`Git::owner_files`]).
    owner: Vec<String>,
}

impl Git {
    /// `git status` in the given format, without the files the owner's git ignores: the first call
    /// that looks at files. When it fails with the owner's settings (an attributes file git ends
    /// with an error on), it and the calls after it are made without them.
    fn status(&mut self, format: &[&str], cap: usize) -> Run {
        let mut args = vec!["status"];
        args.extend(format);
        args.extend(["--untracked-files=all", "--ignore-submodules=all"]);
        match self.look(&args, cap) {
            Run::Failed(_) if !self.owner.is_empty() => {
                self.owner.clear();
                self.look(&args, cap)
            }
            run => run,
        }
    }

    /// Runs a call that looks at the work tree's files, as the owner's git reads them.
    fn look(&self, args: &[&str], cap: usize) -> Run {
        let mut settings = GUARDS.to_vec();
        settings.extend(self.owner.iter().map(String::as_str));
        self.run(&settings, args, cap)
    }

    /// The owner's settings for files ([`owner::FILES`]) as arguments for the command line. A value
    /// git ends with an error on is left out, and so is a file it cannot make a path of
    /// (`~nobody/ignore`): the calls they are passed to would fail. A configuration it cannot read
    /// counts as none; the files they ignore are listed then, never opened. An ignore or
    /// attributes file that is not named git finds where it looks by default ([`GIT_KEEP`]).
    fn owner_files(&self) -> Vec<String> {
        let own = Git {
            env: owner_env(&self.env),
            ..self.clone()
        };
        let config = ["config", "-z", "--get-regexp"];
        let paths = ["config", "-z", "--type=path", "--get-regexp"];
        let read =
            |kind: &[&str], pattern: &str| own.run(&[], &[kind, &[pattern]].concat(), MAX_CONFIG);
        let mut settings = match read(&paths, owner::FILES_PATTERN) {
            Run::Done(all, false) => Settings::parse(&all),
            // None of them is set.
            Run::Failed(Some(1)) => return Vec::new(),
            // One is no path git can make, or has no value: each kind by itself.
            _ => {
                let mut found = Settings::default();
                let [ignores, attributes] = owner::FILE_PATTERNS;
                for (kind, pattern) in [
                    (&config[..], owner::NO_FILE_PATTERN),
                    (&paths, ignores),
                    (&paths, attributes),
                ] {
                    if let Run::Done(some, false) = read(kind, pattern) {
                        found.0.extend(Settings::parse(&some).0);
                    }
                }
                found
            }
        };
        settings.drop_unreadable();
        let mut args = Vec::new();
        for (key, value) in settings.of(&owner::FILES) {
            args.push("-c".to_owned());
            args.push(match value {
                Some(value) => format!("{key}={value}"),
                None => key.to_owned(),
            });
        }
        args
    }

    /// Runs git with `settings` and `args`, reads at most `cap` bytes of what it prints and ends
    /// it. Every call shares the answer's one deadline.
    fn run(&self, settings: &[&str], args: &[&str], cap: usize) -> Run {
        let Some(left) = self
            .deadline
            .checked_duration_since(Instant::now())
            .filter(|left| !left.is_zero())
        else {
            return Run::Late;
        };
        let deadline = Instant::now() + left;
        let mut git_dir = OsString::from("--git-dir=");
        git_dir.push(&self.git_dir);
        let mut work_tree = OsString::from("--work-tree=");
        work_tree.push(&self.folder);
        let mut command = Command::new(&self.exe);
        command
            .arg(git_dir)
            .arg(work_tree)
            .arg("--no-pager")
            .args(settings)
            .args(args)
            .current_dir(&self.folder)
            .env_clear()
            .envs(&self.env)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        // In a group of its own, so whatever git starts ends with it.
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        let Ok(mut child) = command.spawn() else {
            return Run::Failed(None);
        };
        let Some(pipe) = child.stdout.take() else {
            end_group(&mut child);
            return Run::Failed(None);
        };
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = pipe.take(cap as u64 + 1).read_to_end(&mut bytes);
            let _ = tx.send(bytes);
        });
        let read = rx.recv_timeout(left).ok();
        let cut = read.as_ref().is_some_and(|bytes| bytes.len() > cap);
        // Whatever it still wanted to print is not wanted.
        if cut || read.is_none() {
            end_group(&mut child);
        }
        // The deadline covers git's whole run: one that is still running once its output ended
        // is ended at the deadline too.
        let done = loop {
            match child.try_wait() {
                Ok(Some(status)) => break Some(status),
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Ok(None) => {
                    end_group(&mut child);
                    break None;
                }
                Err(_) => {
                    end_group(&mut child);
                    break child.try_wait().ok().flatten();
                }
            }
        };
        let Some(mut bytes) = read else {
            return Run::Late;
        };
        if cut {
            bytes.truncate(cap);
            return Run::Done(bytes, true);
        }
        match done {
            Some(status) if status.success() => Run::Done(bytes, false),
            Some(status) => Run::Failed(status.code()),
            None => Run::Late,
        }
    }
}

/// Ends `child` and everything in its process group at once, and reaps it.
pub(crate) fn end_group(child: &mut std::process::Child) {
    #[cfg(unix)]
    {
        let group = child.id() as libc::pid_t;
        // SAFETY: killpg only sends a signal; the group is the one this child was started in.
        unsafe { libc::killpg(group, libc::SIGKILL) };
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Whether a folder may be read, and the git to read it with.
enum Gate {
    NotRepository,
    Hidden,
    Open(Git),
}

/// The only inherited variables git gets: where it runs, who for, and how it prints. Nothing
/// else reaches it: no credential or token (`GH_TOKEN`, `AWS_SESSION_TOKEN`), no agent socket
/// (`SSH_AUTH_SOCK`), no helper (`GIT_ASKPASS`, `SSH_ASKPASS`).
const GIT_KEEP: &[&str] = &[
    "PATH",
    "HOME",
    // Where git's default ignore file is when it is not in `HOME`; no configuration is read from it
    // (`GIT_CONFIG_GLOBAL`).
    "XDG_CONFIG_HOME",
    "USER",
    "LOGNAME",
    "LANG",
    "TZ",
    "TMPDIR",
    "TEMP",
    "TMP",
    "SYSTEMROOT",
    "WINDIR",
    "COMSPEC",
    "PATHEXT",
];

/// The environment git runs with: the providers' child rule (the usual folders before the
/// inherited `PATH`), of that only [`GIT_KEEP`] and the `LC_*` settings, and no system or global
/// configuration, so no filter, alias, credential or other helper of the owner's runs either.
/// `HOME` is left as it is; on Windows, where it is usually not set, it is what the owner's git
/// makes of it ([`windows_home`]).
pub(crate) fn git_env(env: &Env, exe: &Path) -> Env {
    let mut out: Env = provider_env(env, exe)
        .into_iter()
        .filter(|(key, _)| {
            let key = key.to_ascii_uppercase();
            GIT_KEEP.contains(&key.as_str()) || key.starts_with("LC_")
        })
        .collect();
    if cfg!(windows)
        && env_get(&out, "HOME").is_none()
        && let Some(home) = windows_home(env, |home| Path::new(home).is_dir())
    {
        out.insert("HOME".to_owned(), home);
    }
    for (key, value) in [
        ("GIT_CONFIG_NOSYSTEM", "1"),
        ("GIT_CONFIG_GLOBAL", "/dev/null"),
        ("GIT_OPTIONAL_LOCKS", "0"),
        ("GIT_TERMINAL_PROMPT", "0"),
        // A partial clone never fetches an object it lacks (git 2.44, and the 2.39.4 and later
        // maintenance releases): that would run a transport, and the credential helper it asks.
        ("GIT_NO_LAZY_FETCH", "1"),
        // No transport at all, on any git version: a list that names no protocol. It overrides
        // every `protocol.allow` and `protocol.<name>.allow`, a repository's own included.
        ("GIT_ALLOW_PROTOCOL", ""),
        // An object is read as it is stored, as a commit records it: a replacement under
        // `refs/replace/` would show other content than what is committed.
        ("GIT_NO_REPLACE_OBJECTS", "1"),
    ] {
        out.insert(key.to_owned(), value.to_owned());
    }
    out
}

/// [`git_env`]'s environment with the owner's system and global configuration read again: only for
/// a `git config` call, which runs no program of theirs.
pub(crate) fn owner_env(env: &Env) -> Env {
    let mut own = env.clone();
    own.remove("GIT_CONFIG_GLOBAL");
    own.remove("GIT_CONFIG_NOSYSTEM");
    own
}

/// The `HOME` Git for Windows gives itself when none is set: `HOMEDRIVE` and `HOMEPATH` together
/// when that is a folder (`is_dir`), else `USERPROFILE`.
fn windows_home(env: &Env, is_dir: impl Fn(&str) -> bool) -> Option<String> {
    let set = |name: &str| env_get(env, name).filter(|value| !value.is_empty());
    set("HOMEDRIVE")
        .zip(set("HOMEPATH"))
        .map(|(drive, path)| format!("{drive}{path}"))
        .filter(|home| is_dir(home))
        .or_else(|| set("USERPROFILE").map(str::to_owned))
}

/// A setting in the repository's own configuration that makes git run something, or reach for
/// configuration this check did not see. Names come as git prints them: section and key in
/// lower case.
fn runs_something(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name.starts_with("filter.")
        || name.starts_with("include.")
        || name.starts_with("includeif.")
        || (name.starts_with("diff.")
            && (name.ends_with(".textconv") || name.ends_with(".command")))
        || matches!(
            name.as_str(),
            "core.fsmonitor" | "core.hookspath" | "core.sshcommand"
        )
}

/// The most a `.git` file that points to a working copy's record may hold.
const MAX_POINTER: u64 = 4 * 1024;
/// The most one of the files of a working copy's record (`gitdir`, `commondir`) may hold.
const MAX_RECORD: u64 = 4 * 1024;

/// The repository of a folder, as git is pointed at it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Repository {
    /// The folder has no `.git` of its own.
    None,
    /// It has one that is not read: a link, a submodule's pointer, a pointer elsewhere, or a
    /// record that does not lead back.
    Hidden,
    /// Its git folder (what `--git-dir` names) and the repository's common folder: both its own
    /// `.git` for a repository, `<common>/worktrees/<id>` and `<common>` for a working copy git
    /// made of one.
    At { git_dir: PathBuf, common: PathBuf },
}

/// The repository of `folder` (as given): its own `.git` when that is a real directory;
/// otherwise, when `.git` is a file, only a working copy whose pointer and whose repository's
/// record lead to each other:
///
/// 1. `.git` is a regular file (not a link) of at most 4 KB whose first line is
///    `gitdir: <path>` (relative to the folder when relative), and that path resolves to
///    `<common>/worktrees/<id>`, a real directory, with `<common>` a real directory too;
/// 2. in that record, the `gitdir` file resolves to this folder's `.git`, and the `commondir`
///    file, which must be there, to `<common>` (both relative to the record when relative, as
///    git 2.48 and later may write them). git writes both for every working copy it makes;
///    without `commondir` it would take the record itself as the common folder.
///
/// Anything else is [`Repository::Hidden`]: a submodule's pointer, one that leads elsewhere, or a
/// record that does not lead back. A folder with no `.git` is [`Repository::None`].
pub(crate) fn repository(folder: &Path) -> Repository {
    let dot_git = folder.join(".git");
    let meta = match std::fs::symlink_metadata(&dot_git) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Repository::None,
        Err(_) => return Repository::Hidden,
        Ok(meta) => meta,
    };
    if meta.file_type().is_dir() {
        return Repository::At {
            git_dir: dot_git.clone(),
            common: dot_git,
        };
    }
    if !meta.file_type().is_file() || meta.len() > MAX_POINTER {
        return Repository::Hidden;
    }
    linked(folder, &dot_git).unwrap_or(Repository::Hidden)
}

/// Both checks of [`repository`] for a `.git` file; `None` when either fails.
fn linked(folder: &Path, dot_git: &Path) -> Option<Repository> {
    let pointer = small_file(dot_git, MAX_POINTER)?;
    let target = first_line(&pointer)?.strip_prefix("gitdir: ")?;
    if target.is_empty() {
        return None;
    }
    let record = real_path(&folder.join(target)).ok()?;
    if !record.is_dir() {
        return None;
    }
    let worktrees = record.parent()?;
    if worktrees.file_name()? != "worktrees" {
        return None;
    }
    let common = worktrees.parent()?.to_path_buf();
    if !common.is_dir() {
        return None;
    }
    // The repository's own record of where this copy is leads back to this very `.git`.
    let recorded = small_file(&record.join("gitdir"), MAX_RECORD)?;
    let recorded = first_line(&recorded)?;
    let back = real_path(&record.join(recorded)).ok()?;
    if back != real_path(dot_git).ok()? {
        return None;
    }
    // Without a `commondir` file git takes the record itself as the common folder, not the
    // folder two levels up: such a record is not read.
    let named = small_file(&record.join("commondir"), MAX_RECORD)?;
    let named = first_line(&named)?;
    if real_path(&record.join(named)).ok()? != common {
        return None;
    }
    Some(Repository::At {
        git_dir: record,
        common,
    })
}

/// The first line of `text`, without its line ending; `None` when it is empty.
fn first_line(text: &str) -> Option<&str> {
    let line = text.lines().next()?.trim_end_matches('\r');
    (!line.is_empty()).then_some(line)
}

/// The text of a regular file (not a link) of at most `max` bytes; `None` otherwise.
fn small_file(path: &Path, max: u64) -> Option<String> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.file_type().is_file() || meta.len() > max {
        return None;
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(max + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > max {
        return None;
    }
    String::from_utf8(bytes).ok()
}

/// Only a folder whose repository is its own `.git`, or a working copy whose record leads back to
/// it ([`repository`]), is read; a link, a submodule's pointer or one that points elsewhere is
/// not. The check of the repository's own configuration comes before anything else and must
/// succeed to count.
fn open(folder: &Path, env: &Env, deadline: Instant) -> Gate {
    let git_dir = match repository(folder) {
        Repository::None => return Gate::NotRepository,
        Repository::Hidden => return Gate::Hidden,
        Repository::At { git_dir, .. } => git_dir,
    };
    // A computer without git has no repositories to show.
    let Some(exe) = find_executable(env, "git") else {
        return Gate::NotRepository;
    };
    let mut git = Git {
        env: git_env(env, &exe),
        exe,
        folder: folder.to_path_buf(),
        git_dir,
        deadline,
        owner: Vec::new(),
    };
    // Every name git would read here (the system and global configuration are off), and none
    // of our own settings, so that one the repository names itself is seen.
    let names = git.run(
        &[],
        &["config", "--list", "--no-includes", "--name-only"],
        MAX_CONFIG,
    );
    match names {
        Run::Done(names, false)
            if !String::from_utf8_lossy(&names)
                .lines()
                .any(|name| runs_something(name.trim())) =>
        {
            git.owner = git.owner_files();
            Gate::Open(git)
        }
        _ => Gate::Hidden,
    }
}

/// What changed in `folder` since its last commit, finding and running git with `env`.
pub fn read(folder: &Path, env: &Env) -> Changes {
    read_within(folder, env, GIT_TIME)
}

/// As [`read`], with `limit` for the whole answer instead of [`GIT_TIME`].
pub fn read_within(folder: &Path, env: &Env, limit: Duration) -> Changes {
    let mut git = match open(folder, env, Instant::now() + limit) {
        Gate::NotRepository => return Changes::outside(),
        Gate::Hidden => return Changes::hidden(),
        Gate::Open(git) => git,
    };
    let (mut out, base) = match list(&mut git) {
        Listed::Whole(out, base) => (out, base),
        Listed::Ended(out) => return out,
    };
    let patch: Vec<&str> = against(&base).collect();
    match git.look(&patch, MAX_DIFF) {
        Run::Done(bytes, cut) => {
            out.diff = String::from_utf8_lossy(&bytes).into_owned();
            out.truncated |= cut;
        }
        Run::Failed(_) => return Changes::hidden(),
        Run::Late => return late(out),
    }
    out
}

/// The branch and the counts of `folder`, without its patch, within [`SUMMARY_TIME`]. A folder
/// that is no repository, or one that is not read, answers `repository: false`.
pub fn read_summary(folder: &Path, env: &Env) -> ChangesSummary {
    let Gate::Open(mut git) = open(folder, env, Instant::now() + SUMMARY_TIME) else {
        return ChangesSummary::default();
    };
    let (Listed::Whole(changes, _) | Listed::Ended(changes)) = list(&mut git);
    if changes.hidden {
        return ChangesSummary::default();
    }
    let mut out = ChangesSummary {
        repository: true,
        branch: changes.branch,
        truncated: changes.truncated,
        ..ChangesSummary::default()
    };
    for file in &changes.files {
        if file.status == ChangeStatus::Untracked {
            out.untracked += 1;
        } else {
            out.files += 1;
            out.added += u64::from(file.added.unwrap_or(0));
            out.removed += u64::from(file.removed.unwrap_or(0));
        }
    }
    out
}

/// What [`list`] found.
enum Listed {
    /// Everything but the patch, and what the work tree was compared with.
    Whole(Changes, String),
    /// The answer as it stands: nothing was read, or the time ran out.
    Ended(Changes),
}

/// The arguments of `git diff` against `base`, in the shape every diff here has.
fn against(base: &str) -> impl Iterator<Item = &str> {
    ["diff", base]
        .into_iter()
        .chain(SHAPE.iter().copied())
        .chain(["--find-renames"])
}

/// The branch and the files of an open repository, with their counts.
fn list(git: &mut Git) -> Listed {
    let hidden = || Listed::Ended(Changes::hidden());
    let mut out = Changes {
        repository: true,
        ..Changes::default()
    };
    // A detached `HEAD` ends it with an error: no branch.
    match git.run(GUARDS, &["symbolic-ref", "--quiet", "HEAD"], 1024) {
        Run::Done(bytes, false) => {
            out.branch = String::from_utf8_lossy(&bytes)
                .trim()
                .strip_prefix("refs/heads/")
                .map(str::to_owned);
        }
        Run::Done(..) | Run::Failed(_) => {}
        Run::Late => return Listed::Ended(late(out)),
    }
    let has_head = match git.run(
        GUARDS,
        &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"],
        256,
    ) {
        Run::Done(..) => true,
        Run::Failed(_) => false,
        Run::Late => return Listed::Ended(late(out)),
    };
    match git.status(&["--porcelain=v1", "-z"], MAX_LIST) {
        Run::Done(bytes, cut) => {
            let (files, more) = parse_status(&bytes);
            out.files = files;
            out.truncated |= cut || more;
        }
        Run::Failed(_) => return hidden(),
        Run::Late => return Listed::Ended(late(out)),
    }

    // Without a commit yet, the work tree is compared with the empty tree, so what is staged
    // shows as added, with its patch and counts (a plain `git diff` would compare it with the
    // index and show nothing of it).
    let base = if has_head {
        "HEAD".to_owned()
    } else {
        match git.run(GUARDS, &["hash-object", "-t", "tree", "--stdin"], 256) {
            Run::Done(bytes, false) => {
                let id = String::from_utf8_lossy(&bytes).trim().to_owned();
                if id.is_empty() || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return hidden();
                }
                id
            }
            Run::Late => return Listed::Ended(late(out)),
            _ => return hidden(),
        }
    };
    let numstat: Vec<&str> = against(&base).chain(["--numstat", "-z"]).collect();
    match git.look(&numstat, MAX_LIST) {
        Run::Done(bytes, cut) => {
            let counts = parse_numstat(&bytes);
            for file in &mut out.files {
                if file.status == ChangeStatus::Untracked {
                    continue;
                }
                if let Some((added, removed)) = counts.get(&file.path) {
                    file.added = *added;
                    file.removed = *removed;
                }
            }
            out.truncated |= cut;
        }
        Run::Failed(_) => return hidden(),
        Run::Late => return Listed::Ended(late(out)),
    }
    Listed::Whole(out, base)
}

fn late(mut out: Changes) -> Changes {
    out.truncated = true;
    out
}

/// The old phone page's answer: git's short status and the diff as text. Finds and runs git
/// with this process's environment.
pub fn summary(folder: &Path) -> Value {
    let env: Env = std::env::vars().collect();
    let mut git = match open(folder, &env, Instant::now() + GIT_TIME) {
        Gate::NotRepository => return json!({ "repository": false }),
        Gate::Hidden => return json!({ "repository": true, "hidden": true }),
        Gate::Open(git) => git,
    };
    let status = git.status(&["--short"], MAX_STATUS);
    let Run::Done(status, status_cut) = status else {
        return json!({ "repository": false });
    };
    let against_head: Vec<&str> = ["diff", "HEAD"].iter().chain(SHAPE).copied().collect();
    let unstaged: Vec<&str> = ["diff"].iter().chain(SHAPE).copied().collect();
    let (diff, diff_cut) = match git.look(&against_head, MAX_DIFF) {
        Run::Done(bytes, cut) => (bytes, cut),
        Run::Failed(_) => match git.look(&unstaged, MAX_DIFF) {
            Run::Done(bytes, cut) => (bytes, cut),
            Run::Failed(_) | Run::Late => Default::default(),
        },
        Run::Late => Default::default(),
    };
    json!({
        "repository": true,
        "status": String::from_utf8_lossy(&status),
        "diff": String::from_utf8_lossy(&diff),
        "truncated": status_cut || diff_cut,
    })
}

/// The whole fields of NUL-separated output: what follows the last NUL is either nothing or an
/// entry the cap cut, and is dropped.
fn fields(bytes: &[u8]) -> Vec<&[u8]> {
    let mut fields: Vec<&[u8]> = bytes.split(|b| *b == 0).collect();
    fields.pop();
    fields
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// The status of a file against `HEAD`, from the index (`x`) and work tree (`y`) letters of
/// `git status --porcelain`. `None`: nothing changed against `HEAD` (added, then deleted again).
fn status_of(x: u8, y: u8) -> Option<ChangeStatus> {
    Some(match (x, y) {
        (b'?', b'?') => ChangeStatus::Untracked,
        (b'A', b'D') => return None,
        _ if x == b'R' || y == b'R' => ChangeStatus::Renamed,
        _ if x == b'D' || y == b'D' => ChangeStatus::Deleted,
        _ if x == b'A' || x == b'C' || y == b'A' || y == b'C' => ChangeStatus::Added,
        _ => ChangeStatus::Modified,
    })
}

/// Files from `git status --porcelain=v1 -z`: `XY path`, followed by the old path for a rename
/// or a copy. The flag: there were more than [`MAX_FILES`].
fn parse_status(bytes: &[u8]) -> (Vec<ChangedFile>, bool) {
    let mut files = Vec::new();
    let mut fields = fields(bytes).into_iter();
    while let Some(entry) = fields.next() {
        if entry.len() < 4 || entry[2] != b' ' {
            continue;
        }
        let (x, y) = (entry[0], entry[1]);
        let old_path = if [x, y].iter().any(|c| matches!(c, b'R' | b'C')) {
            match fields.next() {
                Some(old) => Some(text(old)),
                None => break,
            }
        } else {
            None
        };
        let Some(status) = status_of(x, y) else {
            continue;
        };
        if files.len() == MAX_FILES {
            return (files, true);
        }
        files.push(ChangedFile {
            path: text(&entry[3..]),
            old_path: old_path.filter(|_| status == ChangeStatus::Renamed),
            status,
            added: None,
            removed: None,
        });
    }
    (files, false)
}

/// Lines added and removed per path from `git diff --numstat -z`: `added\tremoved\tpath`, or
/// `added\tremoved\t` followed by the old and the new path for a rename; `-` for a binary file.
pub(crate) fn parse_numstat(bytes: &[u8]) -> HashMap<String, (Option<u32>, Option<u32>)> {
    let number = |field: &[u8]| std::str::from_utf8(field).ok()?.parse::<u32>().ok();
    let mut counts = HashMap::new();
    let mut fields = fields(bytes).into_iter();
    while let Some(head) = fields.next() {
        let mut parts = head.splitn(3, |b| *b == b'\t');
        let (Some(added), Some(removed), Some(path)) = (parts.next(), parts.next(), parts.next())
        else {
            break;
        };
        let path = if path.is_empty() {
            match (fields.next(), fields.next()) {
                (Some(_old), Some(new)) => new,
                _ => break,
            }
        } else {
            path
        };
        counts.insert(text(path), (number(added), number(removed)));
    }
    counts
}

/// A partial clone without a checkout, for the tests of the guards: every file of its `HEAD` is a
/// staged deletion whose content it does not have, and its local remote runs a command that
/// leaves a mark when git reaches it.
#[cfg(all(test, unix))]
pub(crate) mod partial_clone {
    use std::path::{Path, PathBuf};
    use std::process::Command;

    use crate::env::Env;

    fn git(dir: &Path, args: &[&str]) {
        let env: Env = std::env::vars().collect();
        let exe = crate::delegate::find_executable(&env, "git").expect("git is installed");
        let done = Command::new(exe)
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
            .unwrap();
        assert!(
            done.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&done.stderr)
        );
    }

    /// The clone at `<root>/<name>` and the mark its remote would leave; with `allowed`, the
    /// clone's own configuration allows that protocol outright.
    pub(crate) fn make(root: &Path, name: &str, allowed: Option<&str>) -> (PathBuf, PathBuf) {
        let origin = root.join(format!("{name}-origin"));
        std::fs::create_dir_all(&origin).unwrap();
        git(&origin, &["init", "-q"]);
        std::fs::write(origin.join("a.txt"), "one\n").unwrap();
        git(&origin, &["add", "-A"]);
        git(&origin, &["commit", "-q", "-m", "One"]);
        git(&origin, &["config", "uploadpack.allowFilter", "true"]);
        git(
            &origin,
            &["config", "uploadpack.allowAnySHA1InWant", "true"],
        );
        let folder = root.join(name);
        git(
            root,
            &[
                "clone",
                "-q",
                "--no-checkout",
                "--filter=blob:none",
                &format!("file://{}", origin.display()),
                &folder.display().to_string(),
            ],
        );
        let mark = root.join(format!("{name}.mark"));
        git(
            &folder,
            &[
                "config",
                "remote.origin.uploadpack",
                &format!("touch '{}'; git-upload-pack", mark.display()),
            ],
        );
        if let Some(protocol) = allowed {
            git(
                &folder,
                &["config", &format!("protocol.{protocol}.allow"), "always"],
            );
        }
        (std::fs::canonicalize(folder).unwrap(), mark)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_entries_with_renames_and_odd_names_are_read_whole() {
        let out =
            b" M a.txt\0R  new name.txt\0old\nname.txt\0?? caf\xc3\xa9.txt\0AD gone\0 D del\0?? cu";
        let (files, more) = parse_status(out);
        assert!(!more);
        let shown: Vec<(&str, Option<&str>, ChangeStatus)> = files
            .iter()
            .map(|f| (f.path.as_str(), f.old_path.as_deref(), f.status))
            .collect();
        assert_eq!(
            shown,
            vec![
                ("a.txt", None, ChangeStatus::Modified),
                ("new name.txt", Some("old\nname.txt"), ChangeStatus::Renamed),
                ("café.txt", None, ChangeStatus::Untracked),
                ("del", None, ChangeStatus::Deleted),
            ]
        );
    }

    #[test]
    fn a_rename_cut_before_its_old_path_is_dropped() {
        let (files, _) = parse_status(b" M a\0R  b\0");
        assert_eq!(files.len(), 1);
    }

    #[test]
    fn numstat_reads_counts_binaries_and_renames() {
        let out = b"3\t1\ta.txt\0-\t-\tbin.dat\x002\t0\t\0old.txt\0new.txt\0";
        let counts = parse_numstat(out);
        assert_eq!(counts["a.txt"], (Some(3), Some(1)));
        assert_eq!(counts["bin.dat"], (None, None));
        assert_eq!(counts["new.txt"], (Some(2), Some(0)));
        assert!(!counts.contains_key("old.txt"));
    }

    #[test]
    fn settings_that_run_something_are_seen_in_any_case() {
        for name in [
            "filter.lfs.clean",
            "include.path",
            "includeIf.gitdir:/x/.path",
            "diff.pdf.textconv",
            "diff.x.command",
            "core.fsmonitor",
            "core.hooksPath",
            "core.sshCommand",
        ] {
            assert!(runs_something(name), "{name}");
        }
        for name in [
            "core.bare",
            "diff.renames",
            "user.name",
            "remote.origin.url",
        ] {
            assert!(!runs_something(name), "{name}");
        }
    }

    #[test]
    fn git_runs_without_inherited_git_variables_or_outside_configuration() {
        let env = Env::from([
            ("PATH".to_owned(), "/usr/bin".to_owned()),
            ("HOME".to_owned(), "/Users/me".to_owned()),
            ("GIT_DIR".to_owned(), "/elsewhere".to_owned()),
            ("GIT_EXTERNAL_DIFF".to_owned(), "/bin/evil".to_owned()),
            ("Git_Config_Parameters".to_owned(), "'x.y=z'".to_owned()),
            ("ANTHROPIC_API_KEY".to_owned(), "secret".to_owned()),
            ("GH_TOKEN".to_owned(), "made-up".to_owned()),
            ("AWS_SESSION_TOKEN".to_owned(), "made-up".to_owned()),
            ("SSH_AUTH_SOCK".to_owned(), "/tmp/agent.sock".to_owned()),
            ("SSH_ASKPASS".to_owned(), "/bin/askpass".to_owned()),
            ("GIT_ASKPASS".to_owned(), "/bin/askpass".to_owned()),
            ("LC_ALL".to_owned(), "C".to_owned()),
        ]);
        let built = git_env(&env, Path::new("/usr/bin/git"));
        for gone in [
            "GH_TOKEN",
            "AWS_SESSION_TOKEN",
            "SSH_AUTH_SOCK",
            "SSH_ASKPASS",
            "GIT_ASKPASS",
        ] {
            assert!(!built.contains_key(gone), "{gone}");
        }
        assert_eq!(built["LC_ALL"], "C");
        assert!(!built.contains_key("GIT_DIR"));
        assert!(!built.contains_key("GIT_EXTERNAL_DIFF"));
        assert!(!built.contains_key("Git_Config_Parameters"));
        assert!(!built.contains_key("ANTHROPIC_API_KEY"));
        assert_eq!(built["HOME"], "/Users/me");
        assert_eq!(built["GIT_CONFIG_NOSYSTEM"], "1");
        assert_eq!(built["GIT_CONFIG_GLOBAL"], "/dev/null");
        assert_eq!(built["GIT_OPTIONAL_LOCKS"], "0");
        assert_eq!(built["GIT_TERMINAL_PROMPT"], "0");
        assert_eq!(built["GIT_ALLOW_PROTOCOL"], "");
        assert_eq!(built["GIT_NO_REPLACE_OBJECTS"], "1");
    }

    #[test]
    fn windows_home_is_the_home_drive_s_folder_or_else_the_profile() {
        let mut env = Env::from([
            ("HOMEDRIVE".to_owned(), "H:".to_owned()),
            ("HOMEPATH".to_owned(), r"\home\me".to_owned()),
            ("USERPROFILE".to_owned(), r"C:\Users\me".to_owned()),
        ]);
        let home = |env: &Env, there: bool| windows_home(env, |_| there);
        assert_eq!(home(&env, true).as_deref(), Some(r"H:\home\me"));
        assert_eq!(home(&env, false).as_deref(), Some(r"C:\Users\me"));
        env.remove("HOMEPATH");
        assert_eq!(home(&env, true).as_deref(), Some(r"C:\Users\me"));
        env.remove("USERPROFILE");
        assert_eq!(home(&env, true), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_missing_object_never_starts_a_transport_even_where_git_would_fetch_it() {
        let root = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(root.path()).unwrap();
        let env: Env = std::env::vars().collect();
        // Without the guards and with lazy fetching left on, git reaches the remote: the clone
        // really lacks what the diff reads.
        let (folder, mark) = partial_clone::make(&root, "control", None);
        let Gate::Open(mut git) = open(&folder, &env, Instant::now() + GIT_TIME) else {
            panic!("the clone is read");
        };
        git.env.remove("GIT_NO_LAZY_FETCH");
        git.env.remove("GIT_ALLOW_PROTOCOL");
        let _ = git.run(&[], &["diff", "HEAD", "--numstat"], MAX_LIST);
        assert!(mark.exists());
        // With them, on a git that would still fetch lazily, it does not: also where the
        // repository allows the protocol itself.
        for (name, allowed) in [("plain", None), ("allowed", Some("file"))] {
            let (folder, mark) = partial_clone::make(&root, name, allowed);
            let Gate::Open(mut git) = open(&folder, &env, Instant::now() + GIT_TIME) else {
                panic!("the clone is read");
            };
            git.env.remove("GIT_NO_LAZY_FETCH");
            let _ = git.run(GUARDS, &["diff", "HEAD", "--numstat"], MAX_LIST);
            assert!(!mark.exists(), "{name}");
            let _ = read(&folder, &env);
            assert!(!mark.exists(), "{name}");
        }
    }
}
