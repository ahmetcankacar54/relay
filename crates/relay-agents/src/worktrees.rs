//! A working copy of its own for a session: a git worktree Relay makes for that one session, on a
//! branch of its own (`relay/<name>`), outside the project's folder, and deletes again only as the
//! owner last saw it. This is the git side; the engine decides who may ask and when
//! (`engine::worktrees`).
//!
//! Every call here runs git with the environment of [`crate::changes`] (no system or global
//! configuration, a short list of kept variables, no credentials or agent sockets), in a process
//! group of its own that ends with it, under one deadline for the whole operation. Each call also
//! turns off on its own command line what could run a program of the owner's: hooks (husky's
//! `core.hooksPath` included, and hooks defined in configuration, event by event), the file-system
//! monitor, every transport, the global attributes file and automatic housekeeping, and it
//! empties every filter driver the repository's configuration names (and, in a copy, the drivers
//! its own `config.worktree` names). A partial clone never fetches what it lacks ([`git_env`]).
//! What says how the owner's git reads files is taken over where files are looked at, and runs
//! nothing ([`crate::owner`]); a copy is made without it, with the line endings the repository
//! asks for.
//! Every call names `Relay <relay@localhost>` as its author and committer unless it gives a name
//! of its own, so a reflog line git writes never carries the computer account's name and host. A
//! repository whose base commit (or `info/attributes`) asks for a filter, that has submodules or
//! any gitlink, or that is a partial clone, gets no working copy at all.
//!
//! A copy is known by the folder git keeps its record in (`<common>/worktrees/<id>`), kept when
//! it is made, and by a file Relay leaves in that record then ([`RECORD_MARK`]): a folder at its
//! place whose record is another one, or one git made again under the same name, is not the copy.
//!
//! Nothing here holds the engine's lock: the engine calls in only once it has let go of it.

use std::ffi::{OsStr, OsString};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use relay_core::fs_util::real_path;
use sha2::{Digest, Sha256};

use crate::changes::{GIT_TIME, MAX_LIST, Repository, end_group, git_env, owner_env, repository};
use crate::delegate::find_executable;
use crate::env::Env;
use crate::owner::{self, Settings};

/// S1: the project's folder has no repository Relay reads.
pub const NOT_A_REPOSITORY_TEXT: &str = "This project's folder is not a git repository.";
/// S2.
pub const NO_COMMIT_TEXT: &str = "This repository has no commit yet.";
/// S3.
pub const SUBMODULES_TEXT: &str =
    "Relay does not make working copies of a repository with submodules.";
/// S4.
pub const FILTERS_TEXT: &str =
    "Relay does not make working copies of a repository that uses filters, such as Git LFS.";
/// S5.
pub const COPIES_FOLDER_TEXT: &str = "Working copies cannot be made inside a project's folder or Relay's data folder. Choose another folder for them in Settings.";
/// S6.
pub const NO_GIT_TEXT: &str = "Relay could not find git.";
/// S7.
pub const NOT_MADE_TEXT: &str = "Relay could not make the working copy.";
/// S8.
pub const TOO_LONG_TEXT: &str = "Making the working copy took too long, so Relay stopped.";
/// S9.
pub const NOT_A_COMMIT_TEXT: &str = "That commit is not in this repository.";
/// S10.
pub const COPY_DELETED_TEXT: &str = "This session's working copy was deleted.";
/// S11.
pub const COPY_MOVED_TEXT: &str = "This session's working copy is no longer where it was made.";
/// S12.
pub const COPY_CHANGED_TEXT: &str = "The working copy changed since you looked. Check it again.";
/// S13.
pub const COPY_BUSY_TEXT: &str = "The working copy cannot be deleted while the session runs or while commands it started still run.";
/// S14.
pub const NOT_DELETED_TEXT: &str = "Relay could not delete the working copy.";
/// S15.
pub const DESKTOP_ONLY_TEXT: &str = "Working copies are made and deleted only on the desktop.";
/// S16.
pub const NO_COPY_TEXT: &str = "This session has no working copy.";
/// S17.
pub const PARTIAL_CLONE_TEXT: &str = "Relay does not make working copies of a partial clone.";
/// S18.
pub const NESTED_TEXT: &str = "This working copy holds another repository, so Relay does not delete it. Move or delete that repository first.";

/// How long making a working copy may take, from the first git call to the last.
pub const CREATE_TIME: Duration = Duration::from_secs(120);
/// How long deleting one may take.
pub const REMOVE_TIME: Duration = Duration::from_secs(60);
/// The most changed paths an inspection lists.
pub const MAX_FILES_SHOWN: usize = 20;
/// The most characters of a base commit's subject.
pub const MAX_SUBJECT_CHARS: usize = 200;
/// The most characters of a copy's name before it is made unique.
pub const MAX_NAME_CHARS: usize = 40;
/// The most names tried for one copy: `<name>`, `<name>-2`, … `<name>-99`.
pub const MAX_NAMES: usize = 99;
/// What every branch Relay makes for a copy starts with.
pub const BRANCH_PREFIX: &str = "relay/";
/// Why git keeps a copy locked: so `git worktree prune` never forgets it while its folder is away.
const LOCK_REASON: &str = "Made by Relay for one of its sessions";
/// The file Relay leaves in git's record of each working copy it makes. git names a record after
/// the copy's folder, so a copy removed by hand and another added at its place get a record of
/// the same name: that one does not have this file.
pub const RECORD_MARK: &str = "relay-copy";
/// The most of a commit object read for its subject, of `info/attributes`, and of the names a
/// configuration lists.
const MAX_OBJECT: usize = 256 * 1024;
/// The most of the listing of a tree read, a base commit's to find a gitlink for one: about 55
/// bytes and the path an entry, room for millions of files. A listing cut there refuses the copy.
pub(crate) const MAX_TREE_LIST: usize = 256 * 1024 * 1024;
/// The most ignored files and folders an inspection counts.
pub const MAX_IGNORED: usize = 1_000;
/// The most commits on no branch, tag or remote-tracking ref an inspection counts.
pub const MAX_LOST_COMMITS: usize = 1_000;
/// The most of the owner's settings read.
const MAX_OWNER: usize = 256 * 1024;

/// Why a working copy could not be looked at, made or deleted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// S1.
    NotRepository,
    /// S2.
    NoCommit,
    /// S3.
    Submodules,
    /// S4.
    Filters,
    /// S5.
    Overlap,
    /// S6.
    NoGit,
    /// S7: git failed, or what it made is not what was asked for.
    Failed,
    /// S8: the operation's time ran out.
    TooLong,
    /// S9.
    NotACommit,
    /// S17.
    PartialClone,
    /// S14, after git removed the copy part way and no longer lists it: the copy is gone as git
    /// sees it, though files of it may be left.
    HalfRemoved,
    /// S18: the copy holds another repository, whose commits deleting the copy would lose.
    Nested,
}

impl Refusal {
    /// The engine's sentence for it.
    pub fn text(self) -> &'static str {
        match self {
            Refusal::NotRepository => NOT_A_REPOSITORY_TEXT,
            Refusal::NoCommit => NO_COMMIT_TEXT,
            Refusal::Submodules => SUBMODULES_TEXT,
            Refusal::Filters => FILTERS_TEXT,
            Refusal::Overlap => COPIES_FOLDER_TEXT,
            Refusal::NoGit => NO_GIT_TEXT,
            Refusal::Failed => NOT_MADE_TEXT,
            Refusal::TooLong => TOO_LONG_TEXT,
            Refusal::NotACommit => NOT_A_COMMIT_TEXT,
            Refusal::PartialClone => PARTIAL_CLONE_TEXT,
            Refusal::HalfRemoved => NOT_DELETED_TEXT,
            Refusal::Nested => NESTED_TEXT,
        }
    }
}

/// The commit a working copy of a project would start from: its folder's `HEAD`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Base {
    /// The full id.
    pub commit: String,
    /// The id as git abbreviates it.
    pub short: String,
    /// The commit's first line, at most [`MAX_SUBJECT_CHARS`], cut with "…".
    pub subject: String,
    /// The branch checked out in the folder, without `refs/heads/`; `None` when `HEAD` is
    /// detached.
    pub branch: Option<String>,
}

/// A working copy Relay made.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Made {
    /// Its folder, as Relay named it to git.
    pub path: PathBuf,
    /// `relay/<name>`.
    pub branch: String,
    /// Where its folder resolved once made, every link followed: a turn runs there only while it
    /// still resolves there.
    pub real: PathBuf,
    /// The folder of git's record of it (`<common>/worktrees/<id>`), resolved: a folder at its
    /// place is the copy only while its record is this one.
    pub record: PathBuf,
}

/// What a working copy holds now, for the owner to decide whether to delete it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Inspected {
    /// Its folder is still there and is still the working copy Relay made of the project's
    /// repository.
    pub exists: bool,
    /// Its uncommitted changes, as `git status --porcelain` lists them (untracked files too,
    /// ignored ones not); 0 when it does not exist.
    pub changed: usize,
    /// The status listing was cut, so `changed` counts only part of the changes.
    pub changed_more: bool,
    /// The first [`MAX_FILES_SHOWN`] of their paths, relative to the copy.
    pub files: Vec<String>,
    /// Its ignored files and folders (a folder counted once), at most [`MAX_IGNORED`]: deleting
    /// the copy deletes them too.
    pub ignored: usize,
    /// It has more ignored entries than `ignored` counts.
    pub ignored_more: bool,
    /// The commits its `HEAD` holds that no branch, tag or remote-tracking ref of the repository
    /// holds, at most [`MAX_LOST_COMMITS`]: they are lost with the copy.
    pub lost_commits: usize,
    /// False only when its branch still points at its base: deleting the copy then deletes the
    /// branch too, and nothing is lost.
    pub keeps_branch: bool,
    /// Changes whenever `exists`, the status lines, the size or time of change of a changed path,
    /// the ignored listing, the copy's `HEAD`, `lost_commits`, the branch's tip or whether another
    /// working copy has the branch checked out do.
    pub fingerprint: String,
}

/// A working copy Relay made, as the engine keeps it.
#[derive(Clone, Copy, Debug)]
pub struct WorkingCopy<'a> {
    /// The project's folder, as checked now.
    pub project: &'a Path,
    /// Where the copy's folder resolved when it was made.
    pub real: &'a Path,
    /// The folder of git's record of it, as kept when it was made ([`Made::record`]); `None` for
    /// a copy made before Relay kept it, whose record could not be found again: no folder is
    /// taken for that copy.
    pub record: Option<&'a Path>,
    pub branch: &'a str,
    pub base: &'a str,
}

/// What [`create`] makes.
pub struct Plan<'a> {
    /// The project's folder, as checked now.
    pub project: &'a Path,
    /// `<working copies folder>/<project name>`: made first when it is not there yet.
    pub parent: &'a Path,
    /// The full id of the commit the copy starts from.
    pub base: &'a str,
    /// The copy's name ([`copy_name`]), made unique here.
    pub name: &'a str,
    /// Whether a copy may be made at this folder (as given), asked once its parent exists: not
    /// inside any project's folder, clear of Relay's data folders.
    pub allowed: &'a dyn Fn(&Path) -> bool,
}

/// A copy's name from the page's hint: ASCII letters in lower case, then only `[a-z0-9-]` kept
/// (any other character becomes "-"), a run of "-" made one, none at either end, at most
/// [`MAX_NAME_CHARS`]; "session" when nothing is left.
pub fn copy_name(hint: Option<&str>) -> String {
    let mut name = String::new();
    for c in hint.unwrap_or_default().chars() {
        let c = c.to_ascii_lowercase();
        let c = if c.is_ascii_lowercase() || c.is_ascii_digit() {
            c
        } else {
            '-'
        };
        if c == '-' && (name.is_empty() || name.ends_with('-')) {
            continue;
        }
        name.push(c);
    }
    let mut name: String = name
        .trim_matches('-')
        .chars()
        .take(MAX_NAME_CHARS)
        .collect();
    while name.ends_with('-') {
        name.pop();
    }
    if name.is_empty() {
        "session".to_owned()
    } else {
        name
    }
}

/// Whether `text` is a full commit id: 40 (SHA-1) or 64 (SHA-256) lowercase hexadecimal
/// characters.
pub fn is_full_id(text: &str) -> bool {
    matches!(text.len(), 40 | 64)
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The commit a working copy of the repository at `folder` would start from, and whether one may
/// be made of it at all: [`Refusal::NoCommit`], [`Refusal::Submodules`], [`Refusal::Filters`]
/// and the rest are said here, before the owner asks for one. Takes at most
/// [`GIT_TIME`](crate::changes::GIT_TIME).
pub fn base(folder: &Path, env: &Env) -> Result<Base, Refusal> {
    let git = Git::open(folder, env, Instant::now() + GIT_TIME)?;
    // Time running out here is git failing, not a copy taking too long.
    let late = |refusal| match refusal {
        Refusal::TooLong => Refusal::Failed,
        other => other,
    };
    let commit = match git.run(&["rev-parse", "--verify", "--quiet", "HEAD^{commit}"], 256) {
        Ran::Ended(0, out) => full_id(&out).ok_or(Refusal::Failed)?,
        Ran::Ended(..) => return Err(Refusal::NoCommit),
        other => return Err(late(other.refusal())),
    };
    git.gates(&commit).map_err(late)?;
    let short = match git.run(&["rev-parse", "--short", &commit], 256) {
        Ran::Ended(0, out) => String::from_utf8_lossy(&out).trim().to_owned(),
        other => return Err(late(other.refusal())),
    };
    let subject = match git.run(&["cat-file", "commit", &commit], MAX_OBJECT) {
        Ran::Ended(0, out) | Ran::Cut(out) => subject_of(&out),
        other => return Err(late(other.refusal())),
    };
    let branch = match git.run(&["symbolic-ref", "--quiet", "HEAD"], 1024) {
        Ran::Ended(0, out) => String::from_utf8_lossy(&out)
            .trim()
            .strip_prefix("refs/heads/")
            .map(str::to_owned),
        Ran::Ended(..) => None,
        other => return Err(late(other.refusal())),
    };
    Ok(Base {
        commit,
        short,
        subject,
        branch,
    })
}

/// Makes a working copy of the repository at `plan.project`, locked, on the new branch
/// `relay/<name>` at `plan.base`, in `plan.parent`. Before git writes anything: the base must be
/// a commit of the repository ([`Refusal::NotACommit`]), the gates of [`base`] must pass for it,
/// and the copy's folder must not exist yet and be one `plan.allowed` lets through
/// ([`Refusal::Overlap`]). What git made is checked to lead back to the repository. A copy git
/// refused, or that ran out of [`CREATE_TIME`] ([`Refusal::TooLong`]), is undone ([`undo`]).
pub fn create(plan: &Plan<'_>, env: &Env) -> Result<Made, Refusal> {
    if !is_full_id(plan.base) {
        return Err(Refusal::NotACommit);
    }
    let mut git = Git::open(plan.project, env, Instant::now() + CREATE_TIME)?;
    git.take_long_paths_as_owner();
    let named = format!("{}^{{commit}}", plan.base);
    match git.run(&["rev-parse", "--verify", "--quiet", &named], 256) {
        Ran::Ended(0, out) if full_id(&out).as_deref() == Some(plan.base) => {}
        Ran::Ended(..) => return Err(Refusal::NotACommit),
        other => return Err(other.refusal()),
    }
    git.gates(plan.base)?;
    if std::fs::create_dir_all(plan.parent).is_err() || !plan.parent.is_dir() {
        return Err(Refusal::Failed);
    }
    let (folder, branch) = git.free_name(plan.parent, plan.name)?;
    if !(plan.allowed)(&folder) {
        return Err(Refusal::Overlap);
    }
    let mut add: Vec<OsString> = ["worktree", "add", "--lock", "--reason", LOCK_REASON, "-b"]
        .into_iter()
        .map(OsString::from)
        .collect();
    add.push(branch.clone().into());
    add.push(folder.clone().into_os_string());
    add.push(plan.base.into());
    let added = git.run_os(&add, 64 * 1024);
    let ended = match added {
        Ran::Ended(0, _) => {
            let made = real_path(&folder)
                .ok()
                .and_then(|real| Some((record_of(&real)?, real)))
                .filter(|(record, _)| mark_record(record));
            match made {
                Some((record, real)) if git.holds(&real, Some(&record)) => {
                    return Ok(Made {
                        path: folder,
                        branch,
                        real,
                        record,
                    });
                }
                _ => Refusal::Failed,
            }
        }
        other => other.refusal(),
    };
    undo(plan.project, &folder, &branch, plan.base, env);
    Err(ended)
}

/// Undoes a copy [`create`] made: unlocks it and removes it by force, then deletes its branch
/// only while it still points at `base`. Whatever is left behind is logged with its folder and
/// branch; git never deletes a folder it does not know as a copy of the repository.
pub fn undo(project: &Path, folder: &Path, branch: &str, base: &str, env: &Env) {
    let ok = match Git::open(project, env, Instant::now() + REMOVE_TIME) {
        Ok(mut git) => {
            git.take_long_paths_as_owner();
            let path = folder.as_os_str();
            let _ = git.run_os(&["worktree".into(), "unlock".into(), path.into()], 4096);
            let removed = matches!(
                git.run_os(
                    &[
                        "worktree".into(),
                        "remove".into(),
                        "--force".into(),
                        "--force".into(),
                        path.into(),
                    ],
                    4096,
                ),
                Ran::Ended(0, _)
            ) || std::fs::symlink_metadata(folder).is_err();
            let reference = format!("refs/heads/{branch}");
            let deleted = matches!(
                git.run(&["update-ref", "--no-deref", "-d", &reference, base], 4096),
                Ran::Ended(0, _)
            ) || !git.has_ref(&reference);
            removed && deleted
        }
        Err(_) => false,
    };
    if !ok {
        eprintln!(
            "Relay could not undo the working copy it made at {} (branch {branch}).",
            folder.display()
        );
    }
}

/// What the copy holds now ([`Inspected`]). Takes at most
/// [`GIT_TIME`](crate::changes::GIT_TIME); `Err` when git could not read it, or when another
/// repository is inside it ([`Refusal::Nested`]). A file is changed, or ignored, when the owner's
/// git says so ([`Git::look_as_owner`]).
pub fn inspect(copy: &WorkingCopy<'_>, env: &Env) -> Result<Inspected, Refusal> {
    let mut git = Git::open(copy.project, env, Instant::now() + GIT_TIME)?;
    git.look_as_owner()?;
    git.look(copy)
}

/// Deletes the copy: unlocks it and lets git remove it, by force only when `force` (it has
/// changes the owner saw) or when its folder is gone (git then only forgets its entry). Without
/// force git looks for changes once more, and is told what an inspection is, so that it sees no
/// more than the owner did. Anything at the copy's place that is not the copy (another record, or
/// a copy whose record Relay does not know) is refused before git runs: git finds a copy by its
/// path. Then, unless `keep_branch` (what the owner was shown: [`Inspected::keeps_branch`]), its
/// branch is deleted, only while it still points at its base, and only while no other working copy
/// has it checked out, asked again right before. A copy git would not remove is locked again; one
/// git removed part way and no longer knows ([`Refusal::HalfRemoved`]) is not. Takes at most
/// [`REMOVE_TIME`].
pub fn remove(
    copy: &WorkingCopy<'_>,
    force: bool,
    keep_branch: bool,
    env: &Env,
) -> Result<(), Refusal> {
    let mut git = Git::open(copy.project, env, Instant::now() + REMOVE_TIME)?;
    git.look_as_owner()?;
    let exists = git.holds(copy.real, copy.record);
    if !exists && std::fs::symlink_metadata(copy.real).is_ok() {
        return Err(Refusal::Failed);
    }
    if exists {
        git.empty_filters_of(copy.real)?;
    }
    let path = copy.real.as_os_str();
    let _ = git.run_os(&["worktree".into(), "unlock".into(), path.into()], 4096);
    let mut args: Vec<OsString> = vec!["worktree".into(), "remove".into()];
    if force || !exists {
        args.push("--force".into());
    }
    args.push(path.into());
    if !matches!(git.run_os(&args, 4096), Ran::Ended(0, _)) {
        // git deletes the copy's record even when deleting its files stopped part way: the copy
        // is gone as git sees it. Without a known record nothing can be told.
        if copy
            .record
            .is_some_and(|record| std::fs::symlink_metadata(record).is_err())
        {
            return Err(Refusal::HalfRemoved);
        }
        if git.holds(copy.real, copy.record) {
            let _ = git.run_os(
                &[
                    "worktree".into(),
                    "lock".into(),
                    "--reason".into(),
                    LOCK_REASON.into(),
                    path.into(),
                ],
                4096,
            );
        }
        return Err(Refusal::Failed);
    }
    if keep_branch {
        return Ok(());
    }
    let reference = format!("refs/heads/{}", copy.branch);
    // Another working copy may have taken the branch since the owner looked: it stays then.
    if git.checked_out_elsewhere(&reference, copy.real) {
        return Ok(());
    }
    if !matches!(
        git.run(
            &["update-ref", "--no-deref", "-d", &reference, copy.base],
            4096
        ),
        Ran::Ended(0, _)
    ) && git.tip(&reference).as_deref() == Some(copy.base)
    {
        eprintln!(
            "Relay deleted a working copy but could not delete its branch {}.",
            copy.branch
        );
    }
    Ok(())
}

/// Whether the folder `copy` is the working copy of the repository of the folder `project` whose
/// record is `record` (as [`Made::record`] kept it): the copy's pointer and its record lead to
/// each other ([`repository`]), that record is `record`, and it is one of the project's
/// repository. Reads files only; runs no git.
pub fn is_copy_of(copy: &Path, project: &Path, record: &Path) -> bool {
    let common_of = |folder: &Path| match repository(folder) {
        Repository::At { git_dir, common } => {
            Some((real_path(&git_dir).ok()?, real_path(&common).ok()?))
        }
        _ => None,
    };
    match (common_of(copy), common_of(project)) {
        (Some((git_dir, copy_common)), Some((_, project_common))) => {
            git_dir != copy_common && copy_common == project_common && is_record(&git_dir, record)
        }
        _ => false,
    }
}

/// Whether the git folder `git_dir` of a working copy is the record `record` Relay made: it
/// resolves to it, and Relay's mark is in it ([`RECORD_MARK`], a regular file).
pub fn is_record(git_dir: &Path, record: &Path) -> bool {
    real_path(git_dir).ok().as_deref() == Some(record)
        && std::fs::symlink_metadata(record.join(RECORD_MARK)).is_ok_and(|meta| meta.is_file())
}

/// Leaves Relay's mark in the record `record` of a copy it made ([`RECORD_MARK`]), as a new file
/// (never through a link); whether it is there now as Relay's.
pub fn mark_record(record: &Path) -> bool {
    let mark = record.join(RECORD_MARK);
    match relay_core::fs_util::create_new_private(&mark) {
        Ok(mut file) => file.write_all(LOCK_REASON.as_bytes()).is_ok(),
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
            std::fs::symlink_metadata(&mark).is_ok_and(|meta| meta.is_file())
        }
        Err(_) => false,
    }
}

/// The folder of git's record of the working copy at `folder` (`<common>/worktrees/<id>`),
/// resolved, when `folder` is a working copy whose pointer and record lead to each other
/// ([`repository`]); `None` for anything else, a repository's own folder included.
pub fn record_of(folder: &Path) -> Option<PathBuf> {
    match repository(folder) {
        Repository::At { git_dir, common } if git_dir != common => real_path(&git_dir).ok(),
        _ => None,
    }
}

/// Whether a line of a `.gitattributes` file names a filter driver: any of its words starts with
/// `filter=` (a pattern that does is counted too, as `git grep` counts it below).
fn names_filter(line: &str) -> bool {
    line.split_whitespace()
        .any(|word| word.starts_with("filter="))
}

/// The pattern [`names_filter`] is to `git grep -E`.
const FILTER_PATTERN: &str = "(^|[[:space:]])filter=";

/// The full id at the start of git's output, when it is one.
pub(crate) fn full_id(out: &[u8]) -> Option<String> {
    let id = String::from_utf8_lossy(out).trim().to_owned();
    is_full_id(&id).then_some(id)
}

/// The first line of a commit's message from `git cat-file commit`: what follows the headers and
/// the empty line after them; cut to [`MAX_SUBJECT_CHARS`] with "…".
pub(crate) fn subject_of(object: &[u8]) -> String {
    let text = String::from_utf8_lossy(object);
    let message = text.split_once("\n\n").map(|(_, m)| m).unwrap_or_default();
    let line = message.lines().next().unwrap_or_default().trim_end();
    if line.chars().count() <= MAX_SUBJECT_CHARS {
        return line.to_owned();
    }
    let mut cut: String = line.chars().take(MAX_SUBJECT_CHARS - 1).collect();
    cut.push('…');
    cut
}

/// The paths of the entries of `git status --porcelain=v1 -z`, as git wrote them: `XY path`,
/// followed by the old path for a rename or a copy (one entry, its new path). What follows the
/// last NUL is either nothing or an entry a cap cut, and is left out.
pub(crate) fn status_paths(bytes: &[u8]) -> Vec<&[u8]> {
    let mut fields: Vec<&[u8]> = bytes.split(|b| *b == 0).collect();
    fields.pop();
    let mut paths = Vec::new();
    let mut fields = fields.into_iter();
    while let Some(entry) = fields.next() {
        if entry.len() < 4 || entry[2] != b' ' {
            continue;
        }
        if entry[..2].iter().any(|c| matches!(c, b'R' | b'C')) {
            let _old = fields.next();
        }
        paths.push(&entry[3..]);
    }
    paths
}

/// A path git wrote, as the file system names it: its bytes as they are on Unix (a name that is
/// not UTF-8 included), read as UTF-8 elsewhere, where git writes UTF-8.
pub(crate) fn native_path(bytes: &[u8]) -> PathBuf {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        PathBuf::from(OsStr::from_bytes(bytes))
    }
    #[cfg(not(unix))]
    {
        PathBuf::from(String::from_utf8_lossy(bytes).into_owned())
    }
}

/// The entries of `git status --porcelain=v1 -z` and the first [`MAX_FILES_SHOWN`] of their
/// paths ([`status_paths`]).
fn status_entries(bytes: &[u8]) -> (usize, Vec<String>) {
    let paths = status_paths(bytes);
    let files = paths
        .iter()
        .take(MAX_FILES_SHOWN)
        .map(|path| String::from_utf8_lossy(path).into_owned())
        .collect();
    (paths.len(), files)
}

/// The entries of a NUL-separated listing (what follows the last NUL left out: nothing, or an
/// entry a cap cut).
fn listed_entries(bytes: &[u8]) -> usize {
    bytes.split(|b| *b == 0).count().saturating_sub(1)
}

/// What an inspection reads inside a copy that exists.
#[derive(Default)]
struct Inside {
    /// `git status --porcelain=v1 -z`, cut at [`MAX_LIST`] (`status_cut`).
    status: Vec<u8>,
    status_cut: bool,
    /// Its ignored files and folders, NUL-separated, cut at [`MAX_LIST`] (`ignored_cut`).
    ignored: Vec<u8>,
    ignored_cut: bool,
    /// Its `HEAD`.
    head: String,
    /// The commits of its `HEAD` on no branch, tag or remote-tracking ref, at most
    /// [`MAX_LOST_COMMITS`].
    lost: usize,
}

/// What `inside` (git on a copy, [`Git::inside`]) reads for an inspection; [`Refusal::Nested`] when
/// another repository is in the copy. git lists one as an untracked folder, without what it holds;
/// or, once it was added, as a gitlink of the index, which the status leaves out (a copy starts
/// from a commit without any: [`Git::gates`]); or, when it is ignored, as any ignored folder. What
/// lies deeper in an ignored folder is not looked at.
fn look_inside(inside: &Git) -> Result<Inside, Refusal> {
    let (status, status_cut) = match inside.run(
        &[
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--ignore-submodules=all",
        ],
        MAX_LIST,
    ) {
        Ran::Ended(0, out) => (out, false),
        Ran::Cut(out) => (out, true),
        other => return Err(other.refusal()),
    };
    let added = match inside.run(&["ls-files", "-s", "-z"], MAX_TREE_LIST) {
        Ran::Ended(0, out) => out,
        other => return Err(other.refusal()),
    };
    // Each entry: `<mode> <id> <stage>\t<path>`.
    let mut gitlinks = added
        .split(|b| *b == 0)
        .filter(|entry| entry.starts_with(b"160000 "))
        .filter_map(|entry| entry.splitn(2, |b| *b == b'\t').nth(1));
    if status_paths(&status)
        .iter()
        .any(|path| path.ends_with(b"/"))
        || gitlinks.any(|path| {
            let dot_git = inside.folder().join(native_path(path)).join(".git");
            std::fs::symlink_metadata(dot_git).is_ok()
        })
    {
        return Err(Refusal::Nested);
    }
    let (ignored, ignored_cut) = match inside.run(
        &[
            "ls-files",
            "-z",
            "--others",
            "--ignored",
            "--exclude-standard",
            "--directory",
        ],
        MAX_LIST,
    ) {
        Ran::Ended(0, out) => (out, false),
        Ran::Cut(out) => (out, true),
        other => return Err(other.refusal()),
    };
    let is_repository = |folder: &[u8]| {
        let folder = inside.folder().join(native_path(folder));
        std::fs::symlink_metadata(folder.join(".git")).is_ok()
    };
    if ignored
        .split(|b| *b == 0)
        .any(|entry| entry.ends_with(b"/") && is_repository(entry))
    {
        return Err(Refusal::Nested);
    }
    let most = format!("--max-count={MAX_LOST_COMMITS}");
    let lost = match inside.run(
        &[
            "rev-list",
            "--count",
            &most,
            "HEAD",
            "--not",
            "--branches",
            "--tags",
            "--remotes",
        ],
        256,
    ) {
        Ran::Ended(0, out) => String::from_utf8_lossy(&out)
            .trim()
            .parse::<usize>()
            .map_err(|_| Refusal::Failed)?,
        other => return Err(other.refusal()),
    };
    Ok(Inside {
        status,
        status_cut,
        ignored,
        ignored_cut,
        head: inside.tip("HEAD").unwrap_or_default(),
        lost,
    })
}

/// How one git call ended.
pub(crate) enum Ran {
    /// It ended by itself with this code, having printed this.
    Ended(i32, Vec<u8>),
    /// It printed more than was wanted: this much was kept, and it was ended.
    Cut(Vec<u8>),
    /// It could not start, or was ended by a signal.
    Failed,
    /// The operation's time ran out, and it was ended.
    Late,
}

impl Ran {
    /// The refusal for a call that did not end as wanted.
    pub(crate) fn refusal(&self) -> Refusal {
        match self {
            Ran::Late => Refusal::TooLong,
            _ => Refusal::Failed,
        }
    }
}

/// git on one repository, as every call here runs it (see the module): its git folder named
/// outright, its work tree the folder it was opened on, one deadline for the whole operation, and
/// on each command line the settings that keep the owner's programs from running. Restore points
/// ([`crate::restore`]) run through it too.
#[derive(Clone)]
pub(crate) struct Git {
    exe: PathBuf,
    env: Env,
    /// The project's folder.
    folder: PathBuf,
    git_dir: PathBuf,
    /// The repository's common folder, resolved.
    common: PathBuf,
    deadline: Instant,
    /// `-c` settings every call gets.
    guards: Vec<OsString>,
    /// The owner's attributes file, for a call that asks for it ([`Git::with_owner_attributes`]).
    owner_attributes: Option<String>,
}

/// The settings every call gets, before the filter drivers are emptied. `core.hooksPath` turns
/// off the hooks of the hooks folder; `hook.<event>.enabled=false` turns off every hook of that
/// event, those defined in configuration too (`hook.<name>.command`, which `core.hooksPath` does
/// not stop), for each event a command Relay runs or a commit can fire (a git that does not know
/// these keys ignores them). `protocol.allow=never` keeps every transport closed, with
/// [`git_env`]'s `GIT_ALLOW_PROTOCOL`, which a repository's own `protocol.<name>.allow` cannot
/// open again.
pub(crate) const GUARDS: &[&str] = &[
    "core.hooksPath=/dev/null",
    "hook.reference-transaction.enabled=false",
    "hook.post-index-change.enabled=false",
    "hook.post-checkout.enabled=false",
    "hook.pre-auto-gc.enabled=false",
    "hook.pre-commit.enabled=false",
    "hook.prepare-commit-msg.enabled=false",
    "hook.commit-msg.enabled=false",
    "hook.post-commit.enabled=false",
    "core.fsmonitor=false",
    "core.attributesFile=/dev/null",
    "protocol.allow=never",
    "gc.auto=0",
    "submodule.recurse=false",
];

/// The author and committer of every call that names none of its own: git writes them in the
/// reflog lines of the refs it changes (a working copy's new branch, for one).
const RELAY_IDENTITY: [(&str, &str); 4] = [
    ("GIT_AUTHOR_NAME", "Relay"),
    ("GIT_AUTHOR_EMAIL", "relay@localhost"),
    ("GIT_COMMITTER_NAME", "Relay"),
    ("GIT_COMMITTER_EMAIL", "relay@localhost"),
];

impl Git {
    /// git on the repository of `folder` ([`repository`]), with `deadline` for the operation.
    pub(crate) fn open(folder: &Path, env: &Env, deadline: Instant) -> Result<Git, Refusal> {
        let (git_dir, common) = match repository(folder) {
            Repository::At { git_dir, common } => (git_dir, common),
            Repository::None | Repository::Hidden => return Err(Refusal::NotRepository),
        };
        let common = real_path(&common).map_err(|_| Refusal::NotRepository)?;
        let exe = find_executable(env, "git").ok_or(Refusal::NoGit)?;
        let mut env = git_env(env, &exe);
        // No system attributes file either (the global one is off on each command line).
        env.insert("GIT_ATTR_NOSYSTEM".to_owned(), "1".to_owned());
        // Never the computer account's name and host; a call that names its own overrides it.
        for (key, value) in RELAY_IDENTITY {
            env.insert(key.to_owned(), value.to_owned());
        }
        let mut git = Git {
            exe,
            env,
            folder: folder.to_path_buf(),
            git_dir,
            common,
            deadline,
            guards: Vec::new(),
            owner_attributes: None,
        };
        for guard in GUARDS {
            git.guards.push("-c".into());
            git.guards.push((*guard).into());
        }
        git.empty_filters()?;
        Ok(git)
    }

    /// git on the working copy at `folder` (resolved), whose git folder is `git_dir`: this
    /// repository's guards, and the filter drivers the copy's own configuration names emptied
    /// too (its `config.worktree`, which git reads only with the copy's git folder).
    pub(crate) fn inside(&self, folder: &Path, git_dir: PathBuf) -> Result<Git, Refusal> {
        let mut inside = Git {
            exe: self.exe.clone(),
            env: self.env.clone(),
            folder: folder.to_path_buf(),
            git_dir,
            common: self.common.clone(),
            deadline: self.deadline,
            guards: self.guards.clone(),
            owner_attributes: self.owner_attributes.clone(),
        };
        inside.empty_filters()?;
        Ok(inside)
    }

    /// Empties every filter driver the repository's configuration names (as read with this git
    /// folder), on each later command line: a driver whose commands are empty runs nothing. A
    /// driver whose name cannot be written as a setting is [`Refusal::Filters`].
    fn empty_filters(&mut self) -> Result<(), Refusal> {
        let names = match self.run(
            &["config", "--name-only", "--get-regexp", "^filter\\."],
            MAX_OBJECT,
        ) {
            Ran::Ended(0, out) => out,
            // None named.
            Ran::Ended(1, _) => return Ok(()),
            other => return Err(other.refusal()),
        };
        let names = String::from_utf8(names).map_err(|_| Refusal::Filters)?;
        let mut drivers: Vec<&str> = Vec::new();
        for name in names.lines().filter(|name| !name.is_empty()) {
            let driver = name
                .strip_prefix("filter.")
                .and_then(|rest| rest.rsplit_once('.'))
                .map(|(driver, _)| driver)
                .ok_or(Refusal::Filters)?;
            if driver.is_empty() || driver.contains(['=', '\n', '\0']) {
                return Err(Refusal::Filters);
            }
            if !drivers.contains(&driver) {
                drivers.push(driver);
            }
        }
        for driver in drivers {
            // Emptied already: the settings of the command line are listed too.
            let emptied = OsString::from(format!("filter.{driver}.clean="));
            if self.guards.contains(&emptied) {
                continue;
            }
            for (key, value) in [
                ("clean", ""),
                ("smudge", ""),
                ("process", ""),
                ("required", "false"),
            ] {
                self.guards.push("-c".into());
                self.guards
                    .push(format!("filter.{driver}.{key}={value}").into());
            }
        }
        Ok(())
    }

    /// Empties the filter drivers that only the own configuration of the working copy at `folder`
    /// names, for a call here that has git look at that copy's files.
    fn empty_filters_of(&mut self, folder: &Path) -> Result<(), Refusal> {
        if let Repository::At { git_dir, .. } = repository(folder) {
            self.guards = self.inside(folder, git_dir)?.guards;
        }
        Ok(())
    }

    /// The gates of a copy of `commit`: not a partial clone (`extensions.partialClone` or any
    /// `remote.<name>.promisor` set: [`Refusal::PartialClone`]); no submodules, neither a
    /// `.gitmodules` nor any gitlink (mode 160000) in the commit's tree ([`Refusal::Submodules`];
    /// a listing cut at [`MAX_TREE_LIST`] is [`Refusal::Failed`]); and no filter asked
    /// for by any `.gitattributes` of the commit, at any depth (macros included), or by the
    /// repository's `info/attributes` ([`Refusal::Filters`]). The attributes files are found by
    /// `git grep` on the commit with a pathspec, without listing the whole tree.
    fn gates(&self, commit: &str) -> Result<(), Refusal> {
        match self.run(
            &[
                "config",
                "--name-only",
                "--get-regexp",
                "^(extensions\\.partialclone|remote\\..*\\.promisor)$",
            ],
            4096,
        ) {
            Ran::Ended(1, _) => {}
            Ran::Ended(0, _) | Ran::Cut(_) => return Err(Refusal::PartialClone),
            other => return Err(other.refusal()),
        }
        match self.run(
            &["ls-tree", "--name-only", commit, "--", ".gitmodules"],
            4096,
        ) {
            Ran::Ended(0, out) if out.iter().all(u8::is_ascii_whitespace) => {}
            Ran::Ended(0, _) | Ran::Cut(_) => return Err(Refusal::Submodules),
            other => return Err(other.refusal()),
        }
        // Each entry: `<mode> <type> <id>\t<path>` (`--format` needs git 2.36).
        match self.run(&["ls-tree", "-r", "-z", commit], MAX_TREE_LIST) {
            Ran::Ended(0, out)
                if out
                    .split(|b| *b == 0)
                    .any(|entry| entry.starts_with(b"160000 ")) =>
            {
                return Err(Refusal::Submodules);
            }
            Ran::Ended(0, _) => {}
            Ran::Cut(_) => return Err(Refusal::Failed),
            other => return Err(other.refusal()),
        }
        match self.run(
            &[
                "grep",
                "-l",
                "-E",
                "-e",
                FILTER_PATTERN,
                commit,
                "--",
                ".gitattributes",
                ":(glob)**/.gitattributes",
            ],
            4096,
        ) {
            Ran::Ended(0, _) | Ran::Cut(_) => return Err(Refusal::Filters),
            Ran::Ended(1, _) => {}
            other => return Err(other.refusal()),
        }
        let info = self.common.join("info").join("attributes");
        match std::fs::File::open(&info) {
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(_) => Err(Refusal::Failed),
            Ok(file) => {
                let mut bytes = Vec::new();
                file.take(MAX_OBJECT as u64 + 1)
                    .read_to_end(&mut bytes)
                    .map_err(|_| Refusal::Failed)?;
                if bytes.len() > MAX_OBJECT {
                    return Err(Refusal::Failed);
                }
                if String::from_utf8_lossy(&bytes).lines().any(names_filter) {
                    return Err(Refusal::Filters);
                }
                Ok(())
            }
        }
    }

    /// The first of `<name>`, `<name>-2`, … `<name>-99` whose folder in `parent` and whose branch
    /// `relay/<…>` do not exist yet: the folder and the branch.
    fn free_name(&self, parent: &Path, name: &str) -> Result<(PathBuf, String), Refusal> {
        for n in 1..=MAX_NAMES {
            let candidate = if n == 1 {
                name.to_owned()
            } else {
                format!("{name}-{n}")
            };
            let folder = parent.join(&candidate);
            if std::fs::symlink_metadata(&folder).is_ok() {
                continue;
            }
            let branch = format!("{BRANCH_PREFIX}{candidate}");
            if self.has_ref(&format!("refs/heads/{branch}")) {
                continue;
            }
            if Instant::now() >= self.deadline {
                return Err(Refusal::TooLong);
            }
            return Ok((folder, branch));
        }
        Err(Refusal::Failed)
    }

    /// The folder it works in: the work tree every call names.
    pub(crate) fn folder(&self) -> &Path {
        &self.folder
    }

    /// The git folder every call names: `<common>/worktrees/<id>` for a working copy, whose
    /// `index` is the copy's own.
    pub(crate) fn git_dir(&self) -> &Path {
        &self.git_dir
    }

    /// Whether `reference` exists (a failed read counts as existing, so it is never taken).
    fn has_ref(&self, reference: &str) -> bool {
        !matches!(
            self.run(&["rev-parse", "--verify", "--quiet", reference], 256),
            Ran::Ended(1, _)
        )
    }

    /// The commit `reference` points at, when it can be read.
    pub(crate) fn tip(&self, reference: &str) -> Option<String> {
        match self.run(&["rev-parse", "--verify", "--quiet", reference], 256) {
            Ran::Ended(0, out) => full_id(&out),
            _ => None,
        }
    }

    /// Whether the folder at `real` is still the working copy of this repository whose record is
    /// `record`: it resolves to itself, its pointer and the repository's record lead to each
    /// other, and that record is `record`. A copy whose record is not known is never held.
    fn holds(&self, real: &Path, record: Option<&Path>) -> bool {
        let Some(record) = record else {
            return false;
        };
        if real_path(real).ok().as_deref() != Some(real) {
            return false;
        }
        match repository(real) {
            Repository::At { git_dir, common } => {
                git_dir != common
                    && real_path(&common).ok() == Some(self.common.clone())
                    && is_record(&git_dir, record)
            }
            _ => false,
        }
    }

    /// [`inspect`] with this repository.
    fn look(&self, copy: &WorkingCopy<'_>) -> Result<Inspected, Refusal> {
        let exists = self.holds(copy.real, copy.record);
        let found = if exists {
            let Repository::At { git_dir, .. } = repository(copy.real) else {
                return Err(Refusal::Failed);
            };
            look_inside(&self.inside(copy.real, git_dir)?)?
        } else {
            Inside::default()
        };
        let reference = format!("refs/heads/{}", copy.branch);
        let tip = self.tip(&reference);
        // Another working copy of the repository on this branch keeps it: deleting it would leave
        // that copy on a branch that is gone.
        let elsewhere = self.checked_out_elsewhere(&reference, copy.real);
        let (changed, files) = status_entries(&found.status);
        let ignored_listed = listed_entries(&found.ignored);
        let mut hash = Sha256::new();
        hash.update(if exists { b"1" } else { b"0" });
        hash.update(if elsewhere { b"e" } else { b"-" });
        for part in [
            found.head.as_bytes(),
            tip.as_deref().unwrap_or_default().as_bytes(),
            found.lost.to_string().as_bytes(),
        ] {
            hash.update([0]);
            hash.update(part);
        }
        hash.update([0]);
        hash.update(&found.status);
        // A changed file written again keeps its status line: its size and time of change tell.
        for path in status_paths(&found.status) {
            hash.update([0]);
            match std::fs::symlink_metadata(copy.real.join(native_path(path))) {
                Ok(meta) => {
                    let at = meta
                        .modified()
                        .ok()
                        .and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok())
                        .map_or(0, |at| at.as_nanos());
                    hash.update(format!("{}:{at}", meta.len()).as_bytes());
                }
                Err(_) => hash.update(b"-"),
            }
        }
        hash.update([0]);
        hash.update(&found.ignored);
        let fingerprint: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
        Ok(Inspected {
            exists,
            changed,
            changed_more: found.status_cut,
            files,
            ignored: ignored_listed.min(MAX_IGNORED),
            ignored_more: found.ignored_cut || ignored_listed > MAX_IGNORED,
            lost_commits: found.lost,
            keeps_branch: elsewhere || tip.as_deref() != Some(copy.base),
            fingerprint,
        })
    }

    /// Whether a working copy of this repository other than the one at `except` has `reference`
    /// checked out, as `git worktree list` says; a list git could not give counts as yes, so the
    /// branch is kept.
    fn checked_out_elsewhere(&self, reference: &str, except: &Path) -> bool {
        // One line a field: `-z` needs git 2.36. A path with a line break in it is not read as
        // ours, so the branch is kept.
        let out = match self.run(&["worktree", "list", "--porcelain"], MAX_LIST) {
            Ran::Ended(0, out) => out,
            _ => return true,
        };
        let ours =
            |listed: &Path| listed == except || real_path(listed).ok().as_deref() == Some(except);
        let mut current: Option<PathBuf> = None;
        for field in out.split(|b| *b == b'\n') {
            let field = String::from_utf8_lossy(field);
            if let Some(path) = field.strip_prefix("worktree ") {
                current = Some(PathBuf::from(path));
            } else if field.strip_prefix("branch ") == Some(reference)
                && !current.as_deref().is_some_and(ours)
            {
                return true;
            }
        }
        false
    }

    /// This runner with `deadline` for its later calls instead: for a read that must still be
    /// made once the operation's time ran out, such as of the ref a commit updated.
    pub(crate) fn until(&self, deadline: Instant) -> Git {
        Git {
            deadline,
            ..self.clone()
        }
    }

    /// `git config` with `args`, read with the owner's own configuration (system, global and the
    /// repository's, includes followed): the runner's environment without what turns the system and
    /// global configuration off.
    pub(crate) fn owner_config(&self, args: &[&str], cap: usize) -> Ran {
        let own = owner_env(&self.env);
        let args: Vec<OsString> = std::iter::once(&"config")
            .chain(args)
            .map(OsString::from)
            .collect();
        self.run_plain(&args, cap, &own)
    }

    /// The owner's settings that `pattern` names ([`Git::owner_config`]). When they name no
    /// attributes file, git's default one stands for it, where there is one: the guards turn
    /// that off.
    pub(crate) fn owner_settings(&self, pattern: &str) -> Result<Settings, Ran> {
        let mut settings = match self.owner_config(&["-z", "--get-regexp", pattern], MAX_OWNER) {
            Ran::Ended(0, out) => Settings::parse(&out),
            // None of them is set.
            Ran::Ended(1, _) => Settings::default(),
            other => return Err(other),
        };
        settings.name_default_attributes(&self.env);
        Ok(settings)
    }

    /// The owner's settings for files ([`owner::FILES`]), without the values git ends with an
    /// error on.
    fn owner_files(&self) -> Result<Settings, Refusal> {
        let mut settings = self
            .owner_settings(owner::FILES_PATTERN)
            .map_err(|ran| ran.refusal())?;
        settings.drop_unreadable();
        Ok(settings)
    }

    /// From now on this runner looks at files as the owner's git does ([`owner::FILES`]).
    fn look_as_owner(&mut self) -> Result<(), Refusal> {
        let settings = self.owner_files()?;
        self.add_settings(&settings.of(&owner::FILES));
        Ok(())
    }

    /// From now on this runner ignores what the owner's git ignores: their `core.excludesFile`,
    /// passed on to every later call. Without one git reads its default file itself, in the
    /// `XDG_CONFIG_HOME` or `HOME` of [`git_env`]. It goes on reading and writing every file as it
    /// is, whatever line endings the owner's git would give it.
    pub(crate) fn ignore_as_owner(&mut self) -> Result<(), Refusal> {
        let settings = self.owner_files()?;
        self.add_settings(&settings.of(&["core.excludesfile", "core.longpaths"]));
        self.owner_attributes = settings.text("core.attributesfile").map(str::to_owned);
        Ok(())
    }

    /// This runner with the owner's attributes file too, for a call that only asks what their git
    /// makes of a file; `None` when they have none. Known only after [`Git::ignore_as_owner`].
    pub(crate) fn with_owner_attributes(&self) -> Option<Git> {
        let file = self.owner_attributes.as_deref()?;
        let mut git = self.clone();
        git.add_settings(&[("core.attributesfile", Some(file))]);
        Some(git)
    }

    /// From now on this runner takes paths longer than Windows does by itself, when the owner's git
    /// does (`core.longpaths`). Elsewhere there is no such limit, and nothing is read.
    fn take_long_paths_as_owner(&mut self) {
        if cfg!(windows)
            && let Ok(settings) = self.owner_files()
        {
            self.add_settings(&settings.of(&["core.longpaths"]));
        }
    }

    /// The environment every call runs with.
    pub(crate) fn env(&self) -> &Env {
        &self.env
    }

    /// Adds `-c <key>=<value>` (`-c <key>` for a key set without a value) for each of `settings`
    /// to every later call of this runner, after the guards: such as the owner's own
    /// `core.autocrlf`, so that files are staged as the owner's git stages them. Coming later, a
    /// key given here overrides a guard of the same key: only the owner's `core.attributesFile`
    /// is ever given so ([`owner::FILES`]), which runs no program.
    pub(crate) fn add_settings(&mut self, settings: &[(&str, Option<&str>)]) {
        for (key, value) in settings {
            self.guards.push("-c".into());
            self.guards.push(match value {
                Some(value) => format!("{key}={value}").into(),
                None => (*key).into(),
            });
        }
    }

    pub(crate) fn run(&self, args: &[&str], cap: usize) -> Ran {
        let args: Vec<OsString> = args.iter().map(OsString::from).collect();
        self.run_os(&args, cap)
    }

    /// Runs git with the guards and `args`, reads at most `cap` bytes of what it prints, and ends
    /// it (and all it started) when it prints more or the deadline comes.
    pub(crate) fn run_os(&self, args: &[OsString], cap: usize) -> Ran {
        self.run_with(args, cap, &[], None)
    }

    /// [`Git::run_os`] with `extra` added to the environment of this call only (such as
    /// `GIT_INDEX_FILE`, so git works on an index of Relay's own), and with `input` written to
    /// its standard input when given (closed at once otherwise).
    pub(crate) fn run_with(
        &self,
        args: &[OsString],
        cap: usize,
        extra: &[(&str, &OsStr)],
        input: Option<&[u8]>,
    ) -> Ran {
        self.spawn(args, cap, true, &self.env, extra, input)
    }

    /// A call that only reads, such as `git config` reading the owner's own settings: run as
    /// [`Git::run_os`] is (its git folder, work tree, process group and deadline), but with none
    /// of the guards on its command line, which it would list as settings, and with `env` as its
    /// whole environment. Only for a git command that runs no program of the owner's.
    pub(crate) fn run_plain(&self, args: &[OsString], cap: usize, env: &Env) -> Ran {
        self.spawn(args, cap, false, env, &[], None)
    }

    fn spawn(
        &self,
        args: &[OsString],
        cap: usize,
        guarded: bool,
        env: &Env,
        extra: &[(&str, &OsStr)],
        input: Option<&[u8]>,
    ) -> Ran {
        let Some(left) = self
            .deadline
            .checked_duration_since(Instant::now())
            .filter(|left| !left.is_zero())
        else {
            return Ran::Late;
        };
        let mut git_dir = OsString::from("--git-dir=");
        git_dir.push(&self.git_dir);
        let mut work_tree = OsString::from("--work-tree=");
        work_tree.push(&self.folder);
        let guards: &[OsString] = if guarded { &self.guards } else { &[] };
        let mut command = Command::new(&self.exe);
        command
            .arg(git_dir)
            .arg(work_tree)
            .arg("--no-pager")
            .args(guards)
            .args(args)
            .current_dir(&self.folder)
            .env_clear()
            .envs(env)
            .envs(extra.iter().copied())
            .stdin(if input.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        // In a group of its own, so whatever git starts ends with it.
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        let Ok(mut child) = command.spawn() else {
            return Ran::Failed;
        };
        let Some(pipe) = child.stdout.take() else {
            end_group(&mut child);
            return Ran::Failed;
        };
        // Written on a thread of its own, so a git that prints before it has read everything
        // never waits on Relay; the pipe closes once all of it is written (or git is ended).
        if let (Some(bytes), Some(mut stdin)) = (input, child.stdin.take()) {
            let bytes = bytes.to_vec();
            std::thread::spawn(move || {
                let _ = stdin.write_all(&bytes);
            });
        }
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = pipe.take(cap as u64 + 1).read_to_end(&mut bytes);
            let _ = tx.send(bytes);
        });
        let read = rx.recv_timeout(left).ok();
        let cut = read.as_ref().is_some_and(|bytes| bytes.len() > cap);
        if cut || read.is_none() {
            end_group(&mut child);
        }
        let deadline = self.deadline;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break Some(status),
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                _ => {
                    end_group(&mut child);
                    break None;
                }
            }
        };
        let Some(mut bytes) = read else {
            return Ran::Late;
        };
        if cut {
            bytes.truncate(cap);
            return Ran::Cut(bytes);
        }
        match status.and_then(|status| status.code()) {
            Some(code) => Ran::Ended(code, bytes),
            None if status.is_none() => Ran::Late,
            None => Ran::Failed,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_keeps_lowercase_letters_digits_and_single_dashes() {
        assert_eq!(copy_name(Some("fix-the-login")), "fix-the-login");
        assert_eq!(
            copy_name(Some("  Fix the LOGIN bug!! ")),
            "fix-the-login-bug"
        );
        assert_eq!(copy_name(Some("çok--güzel_iş")), "ok-g-zel-i");
        assert_eq!(copy_name(Some("---")), "session");
        assert_eq!(copy_name(Some("")), "session");
        assert_eq!(copy_name(None), "session");
        let long = "a".repeat(39) + "-bcd";
        assert_eq!(copy_name(Some(&long)), "a".repeat(39));
        assert_eq!(copy_name(Some(&"x".repeat(80))), "x".repeat(40));
    }

    #[test]
    fn only_full_lowercase_ids_are_commits() {
        assert!(is_full_id(&"a".repeat(40)));
        assert!(is_full_id(&"0".repeat(64)));
        assert!(!is_full_id(&"A".repeat(40)));
        assert!(!is_full_id(&"a".repeat(39)));
        assert!(!is_full_id("HEAD"));
        assert!(!is_full_id(&format!("{}^", "a".repeat(39))));
    }

    #[test]
    fn a_subject_is_the_first_line_of_the_message_cut_at_200() {
        let object = b"tree 1\nparent 2\nauthor a\ncommitter c\n\nFirst line\n\nBody\n";
        assert_eq!(subject_of(object), "First line");
        let long = format!("tree 1\n\n{}\n", "é".repeat(300));
        let cut = subject_of(long.as_bytes());
        assert_eq!(cut.chars().count(), MAX_SUBJECT_CHARS);
        assert!(cut.ends_with('…'));
        assert_eq!(subject_of(b"tree 1\n\n"), "");
    }

    #[test]
    fn filter_words_are_seen_in_patterns_and_macros_alike() {
        assert!(names_filter("*.psd filter=lfs diff=lfs merge=lfs -text"));
        assert!(names_filter("[attr]big\tfilter=lfs"));
        assert!(names_filter("filter=x"));
        assert!(!names_filter("*.txt text eol=lf"));
        assert!(!names_filter("*.bin -filter !filter myfilter=x"));
    }

    #[test]
    fn status_entries_count_renames_once_and_list_twenty() {
        let (count, files) = status_entries(b" M a\0R  b\0old\0?? c\0");
        assert_eq!(count, 3);
        assert_eq!(files, ["a", "b", "c"]);
        let many: Vec<u8> = (0..30)
            .flat_map(|i| format!("?? f{i}\0").into_bytes())
            .collect();
        let (count, files) = status_entries(&many);
        assert_eq!(count, 30);
        assert_eq!(files.len(), MAX_FILES_SHOWN);
    }

    #[cfg(unix)]
    #[test]
    fn a_missing_object_never_starts_a_transport_even_where_git_would_fetch_it() {
        use crate::changes::partial_clone;
        let root = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(root.path()).unwrap();
        let env: Env = std::env::vars().collect();
        let args: Vec<OsString> = ["diff", "--cached", "--numstat"]
            .iter()
            .map(OsString::from)
            .collect();
        // Without the guards and with lazy fetching left on, git reaches the remote.
        let (folder, mark) = partial_clone::make(&root, "control", None);
        let git = Git::open(&folder, &env, Instant::now() + Duration::from_secs(30)).unwrap();
        let mut open_env = git.env().clone();
        open_env.remove("GIT_NO_LAZY_FETCH");
        open_env.remove("GIT_ALLOW_PROTOCOL");
        let _ = git.run_plain(&args, MAX_LIST, &open_env);
        assert!(mark.exists());
        // The guards alone keep it closed, also where the repository allows the protocol itself;
        // and with the environment's `GIT_ALLOW_PROTOCOL` alone too.
        for (name, allowed) in [("plain", None), ("allowed", Some("file"))] {
            let (folder, mark) = partial_clone::make(&root, name, allowed);
            let mut git =
                Git::open(&folder, &env, Instant::now() + Duration::from_secs(30)).unwrap();
            git.env.remove("GIT_NO_LAZY_FETCH");
            let _ = git.run_os(&args, MAX_LIST);
            assert!(!mark.exists(), "{name}");
            let _ = git.run_plain(&args, MAX_LIST, &git.env.clone());
            assert!(!mark.exists(), "{name}");
        }
    }

    #[test]
    fn every_guarded_call_turns_off_hooks_of_every_kind_and_transports() {
        for setting in [
            "core.hooksPath=/dev/null",
            "hook.reference-transaction.enabled=false",
            "hook.post-index-change.enabled=false",
            "hook.post-checkout.enabled=false",
            "hook.pre-auto-gc.enabled=false",
            "hook.pre-commit.enabled=false",
            "hook.prepare-commit-msg.enabled=false",
            "hook.commit-msg.enabled=false",
            "hook.post-commit.enabled=false",
            "protocol.allow=never",
        ] {
            assert!(GUARDS.contains(&setting), "{setting}");
        }
    }
}
