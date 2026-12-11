//! Restore points of a session's working copy, and putting the copy back as one of them holds it.
//! This is the git side; the engine decides when points are made, who may restore and when
//! (`engine::restore`).
//!
//! A point is one commit object, built the way `git stash` builds one: `W`, the tree of the
//! copy's working tree (tracked and untracked files, ignored ones not); `I`, the tree of its
//! index (what is staged); `H`, its `HEAD`; then `C_I = commit-tree I -p H` and
//! `C = commit-tree W -p H -p C_I`. It is kept under `refs/relay/<thread>/<turn>/<start|end>` in
//! the repository's shared refs; the copy as it was just before the last restore is kept under
//! `refs/relay/<thread>/recovery`.
//!
//! The copy's real index is never written while a point is made: `W` and `I` are written through
//! copies of it, files of Relay's own in the system's temporary folder, named to git with
//! `GIT_INDEX_FILE` for one call at a time and deleted afterwards. Only a restore writes the copy:
//! after its fingerprint check passed, and after the copy as it was is kept as the recovery
//! point. A deletion never leaves the copy and never follows a link.
//!
//! Every git call runs through the working copies' runner ([`Git`]): its guards (no hooks,
//! filters, file-system monitor, global or system configuration), its environment, its process
//! group and one deadline for the whole operation. Nothing here holds the engine's lock.

use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use crate::changes::MAX_LIST;
use crate::env::Env;
use crate::model::new_id;
use crate::worktrees::{COPY_CHANGED_TEXT, Git, Ran, full_id};

/// T1: no point was made for the turn, or making it failed.
pub const NO_POINT_TEXT: &str = "There is no restore point for this turn.";
/// T1a.
pub const POINT_TOO_LARGE_TEXT: &str =
    "This turn's restore point was not made: its changes were too large.";
/// T1b.
pub const POINT_DROPPED_TEXT: &str = "This turn's restore point is no longer kept.";
/// T2.
pub const RESTORE_BUSY_TEXT: &str = "The working copy cannot be restored while the session runs or while commands it started still run.";
/// T3.
pub const COMMITS_MADE_TEXT: &str =
    "Commits were made since this turn. Relay does not undo commits.";
/// T4.
pub const CONFLICTS_TEXT: &str = "The working copy has unresolved conflicts.";
/// T5.
pub const TYPE_CHANGED_TEXT: &str =
    "A path changed between a file, a folder and a link, so Relay cannot put it back safely.";
/// T6: the same sentence as a working copy that changed before it is deleted (S12).
pub const RESTORE_CHANGED_TEXT: &str = COPY_CHANGED_TEXT;
/// T7.
pub const PART_WAY_TEXT: &str = "Relay could not put everything back. Undo the restore to go back.";
/// T7a.
pub const NO_WAY_BACK_TEXT: &str = "Relay could not keep a way back, so it changed nothing.";
/// T8.
pub const NOTHING_TO_UNDO_TEXT: &str = "There is nothing to undo.";
/// T9.
pub const RESTORE_DESKTOP_ONLY_TEXT: &str = "Working copies are restored only on the desktop.";

/// How long making one point may take, from its first git call to its last.
pub const POINT_TIME: Duration = Duration::from_secs(30);
/// How long a preview or a restore may take as a whole (it builds up to three points).
pub const RESTORE_TIME: Duration = Duration::from_secs(120);
/// A point is not made when the copy has more uncommitted entries than this.
pub const MAX_POINT_ENTRIES: usize = 5_000;
/// A point is not made when the files of its uncommitted entries hold more bytes than this.
pub const MAX_POINT_BYTES: u64 = 200 * 1024 * 1024;
/// The most paths a preview lists; the rest are counted.
pub const MAX_PATHS_SHOWN: usize = 500;
/// The most turns of a thread whose points are kept.
pub const KEEP_TURNS: i64 = 50;
/// How long a point is kept at most.
pub const KEEP_AGE: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// Who every point's commits name as author and committer.
const AUTHOR: [(&str, &str); 4] = [
    ("GIT_AUTHOR_NAME", "Relay"),
    ("GIT_AUTHOR_EMAIL", "relay@localhost"),
    ("GIT_COMMITTER_NAME", "Relay"),
    ("GIT_COMMITTER_EMAIL", "relay@localhost"),
];
/// The most of `git status` read for a point's limits: a listing past it is too large anyway.
const MAX_STATUS_LIST: usize = 16 * 1024 * 1024;
/// The most of a list of changed paths read for a preview or a restore.
const MAX_CHANGES_LIST: usize = 64 * 1024 * 1024;
/// What every point's refs start with.
const REF_ROOT: &str = "refs/relay/";

/// Whether a point is the copy before a turn's agent ran, or after.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PointKind {
    Start,
    End,
}

impl PointKind {
    pub fn as_str(self) -> &'static str {
        match self {
            PointKind::Start => "start",
            PointKind::End => "end",
        }
    }

    pub fn parse(text: &str) -> Option<PointKind> {
        match text {
            "start" => Some(PointKind::Start),
            "end" => Some(PointKind::End),
            _ => None,
        }
    }
}

/// What became of a point: made, or not made and why.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PointState {
    Made,
    /// Past [`MAX_POINT_ENTRIES`] or [`MAX_POINT_BYTES`].
    TooLarge,
    /// The copy's index had unmerged entries.
    Conflicted,
    /// git failed, or ran past [`POINT_TIME`].
    Failed,
}

impl PointState {
    pub fn as_str(self) -> &'static str {
        match self {
            PointState::Made => "made",
            PointState::TooLarge => "too-large",
            PointState::Conflicted => "conflicted",
            PointState::Failed => "failed",
        }
    }

    pub fn parse(text: &str) -> Option<PointState> {
        match text {
            "made" => Some(PointState::Made),
            "too-large" => Some(PointState::TooLarge),
            "conflicted" => Some(PointState::Conflicted),
            "failed" => Some(PointState::Failed),
            _ => None,
        }
    }
}

/// Whether `thread` may name refs: only ASCII letters, digits, "-" and "_" (Relay's own ids are
/// hexadecimal), at most 128 of them. A thread whose id may not gets no points.
pub fn ref_safe(thread: &str) -> bool {
    !thread.is_empty()
        && thread.len() <= 128
        && thread
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// The ref of thread `thread`'s point of `turn`.
pub fn point_ref(thread: &str, turn: i64, kind: PointKind) -> String {
    format!("{REF_ROOT}{thread}/{turn}/{}", kind.as_str())
}

/// The ref of thread `thread`'s recovery point.
pub fn recovery_ref(thread: &str) -> String {
    format!("{REF_ROOT}{thread}/recovery")
}

/// Makes thread `thread`'s point of `turn` in the copy at `copy` (its folder, resolved and
/// checked) and keeps it under its ref: the commit `C`, or why it was not made. Takes at most
/// [`POINT_TIME`].
pub fn make_point(
    copy: &Path,
    thread: &str,
    turn: i64,
    kind: PointKind,
    env: &Env,
) -> Result<String, PointState> {
    if !ref_safe(thread) {
        return Err(PointState::Failed);
    }
    let git = Git::open(copy, env, Instant::now() + POINT_TIME).map_err(|_| PointState::Failed)?;
    let trees = point_trees(&git, true)?;
    let message = format!(
        "Relay restore point: session {thread}, {} of turn {turn}",
        kind.as_str()
    );
    let commit = commit_point(&git, &trees, &message).ok_or(PointState::Failed)?;
    if !set_ref(&git, &point_ref(thread, turn, kind), &commit) {
        return Err(PointState::Failed);
    }
    Ok(commit)
}

/// Deletes thread `thread`'s recovery point, if it has one; whether it is gone.
pub fn delete_recovery(copy: &Path, thread: &str, env: &Env) -> bool {
    if !ref_safe(thread) {
        return false;
    }
    let Ok(git) = Git::open(copy, env, Instant::now() + POINT_TIME) else {
        return false;
    };
    matches!(
        git.run(&["update-ref", "-d", &recovery_ref(thread)], 4096),
        Ran::Ended(0, _)
    )
}

/// Deletes thread `thread`'s points of every turn up to `upto` (all of its refs, its recovery
/// point too, with `None`) in the repository of `folder` (the copy, or the project's folder once
/// the copy is gone), in one `update-ref --stdin` batch; whether they are gone. Takes at most
/// [`POINT_TIME`].
pub fn delete_points(folder: &Path, thread: &str, upto: Option<i64>, env: &Env) -> bool {
    if !ref_safe(thread) {
        return false;
    }
    let Ok(git) = Git::open(folder, env, Instant::now() + POINT_TIME) else {
        return false;
    };
    let prefix = format!("{REF_ROOT}{thread}/");
    let listed = match git.run(
        &["for-each-ref", "--format=%(refname)", prefix.as_str()],
        MAX_LIST,
    ) {
        Ran::Ended(0, out) => String::from_utf8_lossy(&out).into_owned(),
        _ => return false,
    };
    let mut batch = String::new();
    for reference in listed.lines() {
        let Some(rest) = reference.strip_prefix(&prefix) else {
            continue;
        };
        let old = match upto {
            None => true,
            Some(upto) => rest
                .split_once('/')
                .and_then(|(turn, _)| turn.parse::<i64>().ok())
                .is_some_and(|turn| turn <= upto),
        };
        if old {
            batch.push_str("delete ");
            batch.push_str(reference);
            batch.push('\n');
        }
    }
    if batch.is_empty() {
        return true;
    }
    matches!(
        git.run_with(
            &["update-ref".into(), "--stdin".into()],
            4096,
            &[],
            Some(batch.as_bytes()),
        ),
        Ran::Ended(0, _)
    )
}

/// What a restore puts back: the start point of a turn, or the recovery point (the undo).
#[derive(Clone, Copy, Debug)]
pub enum Target<'a> {
    /// The start point of `turn`, as its row keeps it.
    Start { turn: i64, commit: &'a str },
    /// The copy as it was just before the last restore.
    Recovery,
}

/// What a preview or a restore works on.
#[derive(Clone, Copy, Debug)]
pub struct Ask<'a> {
    /// The copy's folder, resolved and checked now.
    pub copy: &'a Path,
    pub thread: &'a str,
    pub target: Target<'a>,
    /// The point Relay last left the copy as (the last end point, or the target of the last
    /// restore): a path that differs between it and now was changed outside the agent.
    pub left: Option<&'a str>,
}

/// What happens to one path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    /// The file comes back.
    Back,
    /// Its content or mode goes back.
    Changed,
    /// It is deleted: the target does not have it.
    Gone,
}

impl Change {
    pub fn as_str(self) -> &'static str {
        match self {
            Change::Back => "back",
            Change::Changed => "changed",
            Change::Gone => "gone",
        }
    }
}

/// One path a restore changes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PathChange {
    /// Relative to the copy.
    pub path: String,
    pub change: Change,
    /// It also differs between the point Relay last left the copy as and now.
    pub outside: bool,
}

/// What a restore would do now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Preview {
    /// Every path it changes, in git's order.
    pub paths: Vec<PathChange>,
    /// What is staged changes too.
    pub staged: bool,
    /// What [`apply`] must be given: it changes nothing when the copy changed since.
    pub fingerprint: String,
}

/// Why a preview or a restore was refused, or how a restore ended part way.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// T1b: the point's ref is gone, or leads elsewhere.
    Dropped,
    /// T8.
    NothingToUndo,
    /// T3.
    Commits,
    /// T4.
    Conflicts,
    /// T5.
    Types,
    /// T6.
    Changed,
    /// T7a: also when the copy could not be read before anything was touched.
    NoWayBack,
    /// T7: the copy was changed part way.
    PartWay,
}

impl Refusal {
    /// The engine's sentence for it.
    pub fn text(self) -> &'static str {
        match self {
            Refusal::Dropped => POINT_DROPPED_TEXT,
            Refusal::NothingToUndo => NOTHING_TO_UNDO_TEXT,
            Refusal::Commits => COMMITS_MADE_TEXT,
            Refusal::Conflicts => CONFLICTS_TEXT,
            Refusal::Types => TYPE_CHANGED_TEXT,
            Refusal::Changed => RESTORE_CHANGED_TEXT,
            Refusal::NoWayBack => NO_WAY_BACK_TEXT,
            Refusal::PartWay => PART_WAY_TEXT,
        }
    }
}

/// What a restore would do now ([`Preview`]): a "now" point of the copy (its objects may stay
/// unreferenced) compared with the target. Takes at most [`RESTORE_TIME`].
pub fn preview(ask: &Ask<'_>, env: &Env) -> Result<Preview, Refusal> {
    let git = open(ask, env)?;
    let plan = plan(&git, ask)?;
    let outside = ask
        .left
        .and_then(|left| changed_since(&git, left, &plan.now.w))
        .unwrap_or_default();
    let paths = plan
        .changes
        .iter()
        .map(|(path, change)| PathChange {
            path: path.clone(),
            change: *change,
            outside: outside.contains(path),
        })
        .collect();
    Ok(Preview {
        paths,
        staged: plan.now.i != plan.target.i,
        fingerprint: plan.fingerprint,
    })
}

/// Puts the copy back as the target holds it, when it is still as the owner was shown
/// (`fingerprint`, from [`preview`]); [`Refusal::Changed`] otherwise, before anything is
/// touched. Unless this is the undo, the copy as it is now is kept as the recovery point first
/// ([`Refusal::NoWayBack`] and nothing touched when it cannot be). Then the files that come back
/// or change are written from the target, the files it does not have are deleted (never through
/// a link, never outside the copy), the folders that emptied are removed, and the index is set
/// to the target's. The copy is then read again: it must equal the target, else
/// [`Refusal::PartWay`] (the recovery point stays). An undo that succeeded deletes the recovery
/// point. Takes at most [`RESTORE_TIME`].
pub fn apply(ask: &Ask<'_>, fingerprint: &str, env: &Env) -> Result<(), Refusal> {
    let git = open(ask, env)?;
    let plan = plan(&git, ask)?;
    if plan.fingerprint != fingerprint {
        return Err(Refusal::Changed);
    }
    if matches!(ask.target, Target::Start { .. }) {
        let message = format!(
            "Relay recovery point: session {}, before a restore",
            ask.thread
        );
        let kept = commit_point(&git, &plan.now, &message)
            .is_some_and(|commit| set_ref(&git, &recovery_ref(ask.thread), &commit));
        if !kept {
            return Err(Refusal::NoWayBack);
        }
    }
    // From here on the copy changes: whatever fails leaves it part way.
    write_back(&git, &plan).ok_or(Refusal::PartWay)?;
    let root = std::fs::canonicalize(git.folder()).map_err(|_| Refusal::PartWay)?;
    let mut failed = false;
    for (path, change) in &plan.changes {
        if *change == Change::Gone {
            match delete_path(&root, path) {
                Ok(()) => remove_emptied(&root, path),
                Err(_) => failed = true,
            }
        }
    }
    if failed {
        return Err(Refusal::PartWay);
    }
    if !matches!(
        git.run(&["read-tree", &plan.target.i], 4096),
        Ran::Ended(0, _)
    ) {
        return Err(Refusal::PartWay);
    }
    // The stat cache of the index git just wrote, so the files are not read again each time; it
    // says nothing when it fails.
    let _ = git.run(&["update-index", "-q", "--refresh"], MAX_LIST);
    match point_trees(&git, false) {
        Ok(now) if now.w == plan.target.w && now.i == plan.target.i => {}
        _ => return Err(Refusal::PartWay),
    }
    if matches!(ask.target, Target::Recovery) {
        let _ = git.run(
            &["update-ref", "-d", &recovery_ref(ask.thread), &plan.commit],
            4096,
        );
    }
    Ok(())
}

/// Why a path is not deleted ([`delete_path`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeleteRefusal {
    /// Empty, or absolute.
    NotRelative,
    /// It has an empty, "." or ".." component.
    BadComponent,
    /// It names a git folder (`.git`, in any case).
    GitFolder,
    /// Its parent resolves outside the copy.
    Outside,
    /// It is a folder.
    Folder,
    /// The file system refused.
    Failed,
}

/// Deletes the file or link at `path` (relative, as git lists it) in the copy whose real folder
/// is `root`, when it is there: only a path with no empty, "." or ".." component and no `.git`
/// one, whose parent resolves inside `root`. A link is removed as a link, never followed; a
/// folder is never removed.
pub fn delete_path(root: &Path, path: &str) -> Result<(), DeleteRefusal> {
    if path.is_empty() || path.starts_with('/') || Path::new(path).is_absolute() {
        return Err(DeleteRefusal::NotRelative);
    }
    for part in path.split('/') {
        if part.is_empty() || part == "." || part == ".." {
            return Err(DeleteRefusal::BadComponent);
        }
        if part.eq_ignore_ascii_case(".git") {
            return Err(DeleteRefusal::GitFolder);
        }
    }
    // As the file system reads it too: no root, prefix or parent component.
    if !Path::new(path)
        .components()
        .all(|part| matches!(part, Component::Normal(_)))
    {
        return Err(DeleteRefusal::BadComponent);
    }
    let (parent, name) = path.rsplit_once('/').unwrap_or(("", path));
    let parent = match std::fs::canonicalize(root.join(parent)) {
        Ok(parent) => parent,
        // Nothing is there to delete.
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(_) => return Err(DeleteRefusal::Failed),
    };
    if !parent.starts_with(root) {
        return Err(DeleteRefusal::Outside);
    }
    let target = parent.join(name);
    match std::fs::symlink_metadata(&target) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(DeleteRefusal::Failed),
        Ok(meta) if meta.is_dir() => Err(DeleteRefusal::Folder),
        Ok(_) => std::fs::remove_file(&target).map_err(|_| DeleteRefusal::Failed),
    }
}

/// Removes the folders above `path` in the copy whose real folder is `root` that its deletion
/// emptied, nearest first: each only while it is a real folder there (no link on the way) and
/// empty. A folder the target has holds one of the target's files, which is written back first,
/// so it is never empty here.
fn remove_emptied(root: &Path, path: &str) {
    let mut folder = Path::new(path).parent();
    while let Some(relative) = folder.filter(|f| !f.as_os_str().is_empty()) {
        let full = root.join(relative);
        if std::fs::canonicalize(&full).ok().as_deref() != Some(full.as_path())
            || std::fs::remove_dir(&full).is_err()
        {
            return;
        }
        folder = relative.parent();
    }
}

/// A point's trees and the commit it was made on (`HEAD`).
#[derive(Clone, Debug, PartialEq, Eq)]
struct Trees {
    /// The working tree.
    w: String,
    /// The index.
    i: String,
    /// `HEAD`.
    h: String,
}

/// What a preview found, and what a restore then does.
struct Plan {
    /// The target's commit `C`.
    commit: String,
    target: Trees,
    now: Trees,
    /// Every path that differs between now and the target, in git's order.
    changes: Vec<(String, Change)>,
    fingerprint: String,
}

/// git in the copy, for a preview or a restore; a copy git cannot be opened in changes nothing.
fn open(ask: &Ask<'_>, env: &Env) -> Result<Git, Refusal> {
    if !ref_safe(ask.thread) {
        return Err(Refusal::NoWayBack);
    }
    Git::open(ask.copy, env, Instant::now() + RESTORE_TIME).map_err(|_| Refusal::NoWayBack)
}

/// Everything a preview checks, in its order: the target's ref still leads to its commit
/// ([`Refusal::Dropped`], [`Refusal::NothingToUndo`]); a "now" point can be built
/// ([`Refusal::Conflicts`]; for a restore it must be one that could be kept as the recovery
/// point, else [`Refusal::NoWayBack`]); no commit was made since ([`Refusal::Commits`]); no
/// path changes type, and nothing the owner was not shown sits where a file comes back
/// ([`Refusal::Types`]).
fn plan(git: &Git, ask: &Ask<'_>) -> Result<Plan, Refusal> {
    let (reference, expected) = match ask.target {
        Target::Start { turn, commit } => {
            (point_ref(ask.thread, turn, PointKind::Start), Some(commit))
        }
        Target::Recovery => (recovery_ref(ask.thread), None),
    };
    let missing = match ask.target {
        Target::Start { .. } => Refusal::Dropped,
        Target::Recovery => Refusal::NothingToUndo,
    };
    let commit = match git.run(&["rev-parse", "--verify", "--quiet", &reference], 256) {
        Ran::Ended(0, out) => full_id(&out).ok_or(missing)?,
        Ran::Ended(..) => return Err(missing),
        _ => return Err(Refusal::NoWayBack),
    };
    if expected.is_some_and(|expected| expected != commit) {
        return Err(Refusal::Dropped);
    }
    let target = point_of(git, &commit).ok_or(missing)?;
    let limits = matches!(ask.target, Target::Start { .. });
    let now = match point_trees(git, limits) {
        Ok(now) => now,
        Err(PointState::Conflicted) => return Err(Refusal::Conflicts),
        Err(_) => return Err(Refusal::NoWayBack),
    };
    if now.h != target.h {
        return Err(Refusal::Commits);
    }
    let changes = differences(git, &now.w, &target.w)?;
    check_types(git.folder(), &changes)?;
    let mut hash = Sha256::new();
    hash.update(b"relay-restore");
    for part in [
        reference.as_str(),
        commit.as_str(),
        now.w.as_str(),
        now.i.as_str(),
        now.h.as_str(),
    ] {
        hash.update([0]);
        hash.update(part.as_bytes());
    }
    let fingerprint = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    Ok(Plan {
        commit,
        target,
        now,
        changes,
        fingerprint,
    })
}

/// The trees of the point `commit`: `C^{tree}`, `C^2^{tree}` and `C^1`.
fn point_of(git: &Git, commit: &str) -> Option<Trees> {
    let w = format!("{commit}^{{tree}}");
    let i = format!("{commit}^2^{{tree}}");
    let h = format!("{commit}^1^{{commit}}");
    match git.run(&["rev-parse", &w, &i, &h], 1024) {
        Ran::Ended(0, out) => {
            let text = String::from_utf8_lossy(&out);
            let mut ids = text.lines().map(|line| full_id(line.as_bytes()));
            Some(Trees {
                w: ids.next()??,
                i: ids.next()??,
                h: ids.next()??,
            })
        }
        _ => None,
    }
}

/// The paths that differ from the tree `now` to the tree `target`, with what a restore does to
/// each. A path whose type changes (git's "T": between a file, a link and a submodule) is
/// [`Refusal::Types`]; a list git could not give in full is [`Refusal::NoWayBack`].
fn differences(git: &Git, now: &str, target: &str) -> Result<Vec<(String, Change)>, Refusal> {
    let out = match git.run(
        &[
            "diff-tree",
            "-r",
            "-z",
            "--no-renames",
            "--name-status",
            now,
            target,
        ],
        MAX_CHANGES_LIST,
    ) {
        Ran::Ended(0, out) => out,
        _ => return Err(Refusal::NoWayBack),
    };
    let mut fields = out.split(|b| *b == 0);
    let mut changes = Vec::new();
    while let Some(status) = fields.next() {
        if status.is_empty() {
            continue;
        }
        let path = fields
            .next()
            .and_then(|path| String::from_utf8(path.to_vec()).ok())
            .filter(|path| !path.is_empty())
            .ok_or(Refusal::NoWayBack)?;
        let change = match status.first() {
            Some(b'A') => Change::Back,
            Some(b'D') => Change::Gone,
            Some(b'M') => Change::Changed,
            Some(b'T') => return Err(Refusal::Types),
            _ => return Err(Refusal::NoWayBack),
        };
        changes.push((path, change));
    }
    Ok(changes)
}

/// [`Refusal::Types`] when a restore would turn a path between a file, a link and a folder
/// beyond the type changes git reports ([`differences`]): a path that comes back under one that
/// goes, or goes under one that comes back (a file in one tree where the other has a folder);
/// or, on disk, anything at a path that comes back (an ignored file or folder, or one that
/// differs from it only in case) or a file or link where one of its folders would be.
fn check_types(copy: &Path, changes: &[(String, Change)]) -> Result<(), Refusal> {
    let back: HashSet<&str> = changes
        .iter()
        .filter(|(_, change)| *change == Change::Back)
        .map(|(path, _)| path.as_str())
        .collect();
    let gone: HashSet<&str> = changes
        .iter()
        .filter(|(_, change)| *change == Change::Gone)
        .map(|(path, _)| path.as_str())
        .collect();
    let above = |path: &str| {
        let mut folders = Vec::new();
        let mut at = path;
        while let Some((folder, _)) = at.rsplit_once('/') {
            folders.push(folder.to_owned());
            at = folder;
        }
        folders
    };
    for path in &back {
        if above(path)
            .iter()
            .any(|folder| gone.contains(folder.as_str()))
        {
            return Err(Refusal::Types);
        }
    }
    for path in &gone {
        if above(path)
            .iter()
            .any(|folder| back.contains(folder.as_str()))
        {
            return Err(Refusal::Types);
        }
    }
    for path in &back {
        for folder in above(path).iter().rev() {
            match std::fs::symlink_metadata(copy.join(folder)) {
                Ok(meta) if meta.is_dir() => {}
                Err(err) if err.kind() == io::ErrorKind::NotFound => break,
                _ => return Err(Refusal::Types),
            }
        }
        match std::fs::symlink_metadata(copy.join(path)) {
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            _ => return Err(Refusal::Types),
        }
    }
    Ok(())
}

/// The paths that differ between the working tree of point `left` and the tree `now`; `None`
/// when git could not tell (the point is gone).
fn changed_since(git: &Git, left: &str, now: &str) -> Option<HashSet<String>> {
    let tree = format!("{left}^{{tree}}");
    match git.run(
        &[
            "diff-tree",
            "-r",
            "-z",
            "--no-renames",
            "--name-only",
            &tree,
            now,
        ],
        MAX_CHANGES_LIST,
    ) {
        Ran::Ended(0, out) => Some(
            out.split(|b| *b == 0)
                .filter(|path| !path.is_empty())
                .map(|path| String::from_utf8_lossy(path).into_owned())
                .collect(),
        ),
        _ => None,
    }
}

/// Writes every path that comes back or changes from the target's working tree: an index of
/// Relay's own read from it, then `checkout-index` for exactly those paths. `None` when git
/// failed.
fn write_back(git: &Git, plan: &Plan) -> Option<()> {
    let mut input = Vec::new();
    for (path, change) in &plan.changes {
        if *change != Change::Gone {
            input.extend_from_slice(path.as_bytes());
            input.push(0);
        }
    }
    if input.is_empty() {
        return Some(());
    }
    let index = TempIndex::new();
    let with = [("GIT_INDEX_FILE", index.path.as_os_str())];
    if !matches!(
        git.run_with(&os(&["read-tree", &plan.target.w]), 4096, &with, None),
        Ran::Ended(0, _)
    ) {
        return None;
    }
    matches!(
        git.run_with(
            &os(&["checkout-index", "-f", "-z", "--stdin"]),
            MAX_LIST,
            &with,
            Some(&input),
        ),
        Ran::Ended(0, _)
    )
    .then_some(())
}

/// The trees of the copy now, written through copies of its index (its real index is never
/// written). With `limits`, a copy past [`MAX_POINT_ENTRIES`] or [`MAX_POINT_BYTES`] is
/// [`PointState::TooLarge`] before anything is written.
fn point_trees(git: &Git, limits: bool) -> Result<Trees, PointState> {
    let index = git.git_dir().join("index");
    let for_w = TempIndex::copy_of(&index).map_err(|_| PointState::Failed)?;
    let for_i = TempIndex::copy_of(&index).map_err(|_| PointState::Failed)?;
    let with_w = [("GIT_INDEX_FILE", for_w.path.as_os_str())];
    let with_i = [("GIT_INDEX_FILE", for_i.path.as_os_str())];
    if limits {
        let status = match git.run_with(
            &os(&[
                "status",
                "--porcelain=v1",
                "-z",
                "--untracked-files=all",
                "--ignore-submodules=all",
            ]),
            MAX_STATUS_LIST,
            &with_w,
            None,
        ) {
            Ran::Ended(0, out) => out,
            Ran::Cut(_) => return Err(PointState::TooLarge),
            _ => return Err(PointState::Failed),
        };
        let paths = status_paths(&status);
        if paths.len() > MAX_POINT_ENTRIES {
            return Err(PointState::TooLarge);
        }
        let mut bytes: u64 = 0;
        for path in &paths {
            // Only looked at, never read.
            if let Ok(meta) = std::fs::symlink_metadata(git.folder().join(path))
                && meta.is_file()
            {
                bytes = bytes.saturating_add(meta.len());
            }
        }
        if bytes > MAX_POINT_BYTES {
            return Err(PointState::TooLarge);
        }
    }
    let i = match git.run_with(&os(&["write-tree"]), 256, &with_i, None) {
        Ran::Ended(0, out) => full_id(&out).ok_or(PointState::Failed)?,
        Ran::Ended(..) => {
            return Err(
                match git.run_with(&os(&["ls-files", "-u", "-z"]), 4096, &with_i, None) {
                    Ran::Ended(0, out) | Ran::Cut(out) if !out.is_empty() => PointState::Conflicted,
                    _ => PointState::Failed,
                },
            );
        }
        _ => return Err(PointState::Failed),
    };
    if !matches!(
        git.run_with(&os(&["add", "-A"]), MAX_LIST, &with_w, None),
        Ran::Ended(0, _)
    ) {
        return Err(PointState::Failed);
    }
    let w = match git.run_with(&os(&["write-tree"]), 256, &with_w, None) {
        Ran::Ended(0, out) => full_id(&out).ok_or(PointState::Failed)?,
        _ => return Err(PointState::Failed),
    };
    let h = match git.run(&["rev-parse", "--verify", "--quiet", "HEAD^{commit}"], 256) {
        Ran::Ended(0, out) => full_id(&out).ok_or(PointState::Failed)?,
        _ => return Err(PointState::Failed),
    };
    Ok(Trees { w, i, h })
}

/// The paths of the entries of `git status --porcelain=v1 -z`: `XY path`, followed by the old
/// path for a rename or a copy (one entry, its new path).
fn status_paths(bytes: &[u8]) -> Vec<String> {
    let mut fields = bytes.split(|b| *b == 0);
    let mut paths = Vec::new();
    while let Some(entry) = fields.next() {
        if entry.len() < 4 || entry[2] != b' ' {
            continue;
        }
        if entry[..2].iter().any(|c| matches!(c, b'R' | b'C')) {
            let _old = fields.next();
        }
        paths.push(String::from_utf8_lossy(&entry[3..]).into_owned());
    }
    paths
}

/// The commits of a point: `C_I = commit-tree I -p H`, then `C = commit-tree W -p H -p C_I`,
/// by Relay, never signed; `C`'s id.
fn commit_point(git: &Git, trees: &Trees, message: &str) -> Option<String> {
    let staged = commit_tree(git, &trees.i, &[&trees.h], message)?;
    commit_tree(git, &trees.w, &[&trees.h, &staged], message)
}

fn commit_tree(git: &Git, tree: &str, parents: &[&str], message: &str) -> Option<String> {
    let mut args: Vec<OsString> = os(&["commit-tree", "--no-gpg-sign"]);
    for parent in parents {
        args.push("-p".into());
        args.push((*parent).into());
    }
    args.push("-m".into());
    args.push(message.into());
    args.push(tree.into());
    let author: Vec<(&str, &OsStr)> = AUTHOR
        .iter()
        .map(|(key, value)| (*key, OsStr::new(*value)))
        .collect();
    match git.run_with(&args, 256, &author, None) {
        Ran::Ended(0, out) => full_id(&out),
        _ => None,
    }
}

/// Points `reference` at `commit`; whether it does.
fn set_ref(git: &Git, reference: &str, commit: &str) -> bool {
    matches!(
        git.run(&["update-ref", reference, commit], 4096),
        Ran::Ended(0, _)
    )
}

fn os(args: &[&str]) -> Vec<OsString> {
    args.iter().map(OsString::from).collect()
}

/// An index file of Relay's own, in the system's temporary folder under a name no one else
/// uses; deleted (with the lock git may leave beside it) when dropped.
struct TempIndex {
    path: PathBuf,
}

impl TempIndex {
    /// A name only: git makes the file when it first writes it.
    fn new() -> TempIndex {
        TempIndex {
            path: std::env::temp_dir().join(format!("relay-index-{}", new_id())),
        }
    }

    /// A copy of the index at `index`, readable by its owner only, with the index's own time of
    /// change: git trusts a file whose size and time match its entry unless that time is not
    /// before the index's, so a copy with a newer time would hide a file changed in the same
    /// second as it was last staged. A missing index gives none (git starts from an empty one).
    fn copy_of(index: &Path) -> io::Result<TempIndex> {
        let temp = TempIndex::new();
        let mut source = match std::fs::File::open(index) {
            Ok(source) => source,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(temp),
            Err(err) => return Err(err),
        };
        let modified = source.metadata()?.modified()?;
        let mut copy = relay_core::fs_util::create_new_private(&temp.path)?;
        io::copy(&mut source, &mut copy)?;
        copy.set_modified(modified)?;
        Ok(temp)
    }
}

impl Drop for TempIndex {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
        let mut lock = self.path.clone().into_os_string();
        lock.push(".lock");
        let _ = std::fs::remove_file(PathBuf::from(lock));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A copy's real folder with `inside/file.txt`, and a folder outside it with `secret.txt`.
    fn copy_and_outside() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let copy = root.join("copy");
        let outside = root.join("outside");
        std::fs::create_dir_all(copy.join("inside")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(copy.join("inside/file.txt"), "x").unwrap();
        std::fs::write(outside.join("secret.txt"), "keep").unwrap();
        (dir, copy, outside)
    }

    #[test]
    fn a_file_inside_the_copy_is_deleted_and_a_missing_one_is_already_gone() {
        let (_dir, copy, _) = copy_and_outside();
        assert_eq!(delete_path(&copy, "inside/file.txt"), Ok(()));
        assert!(!copy.join("inside/file.txt").exists());
        assert_eq!(delete_path(&copy, "inside/file.txt"), Ok(()));
        assert_eq!(delete_path(&copy, "nowhere/file.txt"), Ok(()));
    }

    #[test]
    fn an_absolute_or_empty_path_is_refused() {
        let (_dir, copy, outside) = copy_and_outside();
        let absolute = outside.join("secret.txt");
        assert_eq!(
            delete_path(&copy, absolute.to_str().unwrap()),
            Err(DeleteRefusal::NotRelative)
        );
        assert_eq!(delete_path(&copy, ""), Err(DeleteRefusal::NotRelative));
        assert!(absolute.exists());
    }

    #[test]
    fn a_path_with_a_dot_dot_dot_or_empty_component_is_refused() {
        let (_dir, copy, outside) = copy_and_outside();
        for path in [
            "../outside/secret.txt",
            "inside/../../outside/secret.txt",
            "inside//file.txt",
            "./inside/file.txt",
            "inside/file.txt/",
        ] {
            assert_eq!(
                delete_path(&copy, path),
                Err(DeleteRefusal::BadComponent),
                "{path}"
            );
        }
        assert!(outside.join("secret.txt").exists());
        assert!(copy.join("inside/file.txt").exists());
    }

    #[test]
    fn a_git_folder_is_never_a_path_to_delete() {
        let (_dir, copy, _) = copy_and_outside();
        std::fs::write(copy.join(".git"), "gitdir: x").unwrap();
        assert_eq!(delete_path(&copy, ".git"), Err(DeleteRefusal::GitFolder));
        assert_eq!(
            delete_path(&copy, "inside/.GIT/config"),
            Err(DeleteRefusal::GitFolder)
        );
        assert!(copy.join(".git").exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_path_under_a_link_that_leads_outside_the_copy_is_refused() {
        let (_dir, copy, outside) = copy_and_outside();
        std::os::unix::fs::symlink(&outside, copy.join("away")).unwrap();
        assert_eq!(
            delete_path(&copy, "away/secret.txt"),
            Err(DeleteRefusal::Outside)
        );
        assert!(outside.join("secret.txt").exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_link_is_removed_as_a_link_and_never_followed() {
        let (_dir, copy, outside) = copy_and_outside();
        std::os::unix::fs::symlink(outside.join("secret.txt"), copy.join("to-file")).unwrap();
        std::os::unix::fs::symlink(&outside, copy.join("to-folder")).unwrap();
        assert_eq!(delete_path(&copy, "to-file"), Ok(()));
        assert_eq!(delete_path(&copy, "to-folder"), Ok(()));
        assert!(std::fs::symlink_metadata(copy.join("to-file")).is_err());
        assert!(std::fs::symlink_metadata(copy.join("to-folder")).is_err());
        assert_eq!(
            std::fs::read_to_string(outside.join("secret.txt")).unwrap(),
            "keep"
        );
    }

    #[test]
    fn a_folder_is_never_removed() {
        let (_dir, copy, _) = copy_and_outside();
        assert_eq!(delete_path(&copy, "inside"), Err(DeleteRefusal::Folder));
        std::fs::create_dir(copy.join("empty")).unwrap();
        assert_eq!(delete_path(&copy, "empty"), Err(DeleteRefusal::Folder));
        assert!(copy.join("inside/file.txt").exists());
        assert!(copy.join("empty").is_dir());
    }

    #[cfg(unix)]
    #[test]
    fn emptied_folders_go_up_to_the_first_that_is_not_empty_and_never_through_a_link() {
        let (_dir, copy, outside) = copy_and_outside();
        std::fs::create_dir_all(copy.join("a/b/c")).unwrap();
        std::fs::write(copy.join("a/keep.txt"), "k").unwrap();
        remove_emptied(&copy, "a/b/c/gone.txt");
        assert!(!copy.join("a/b").exists());
        assert!(copy.join("a/keep.txt").exists());
        std::fs::create_dir(outside.join("empty")).unwrap();
        std::os::unix::fs::symlink(&outside, copy.join("away")).unwrap();
        remove_emptied(&copy, "away/empty/gone.txt");
        assert!(outside.join("empty").is_dir());
    }

    #[test]
    fn a_file_where_a_folder_was_or_anything_where_a_file_comes_back_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let changes = |list: &[(&str, Change)]| -> Vec<(String, Change)> {
            list.iter().map(|(p, c)| ((*p).to_owned(), *c)).collect()
        };
        assert_eq!(
            check_types(
                dir.path(),
                &changes(&[("x", Change::Gone), ("x/y", Change::Back)])
            ),
            Err(Refusal::Types)
        );
        assert_eq!(
            check_types(
                dir.path(),
                &changes(&[("x", Change::Back), ("x/y", Change::Gone)])
            ),
            Err(Refusal::Types)
        );
        // Something the owner was not shown where a file comes back, or under it.
        std::fs::write(dir.path().join("ignored.log"), "").unwrap();
        assert_eq!(
            check_types(dir.path(), &changes(&[("ignored.log", Change::Back)])),
            Err(Refusal::Types)
        );
        assert_eq!(
            check_types(dir.path(), &changes(&[("ignored.log/x", Change::Back)])),
            Err(Refusal::Types)
        );
        assert_eq!(
            check_types(
                dir.path(),
                &changes(&[("new/deep/f", Change::Back), ("old", Change::Gone)])
            ),
            Ok(())
        );
    }

    #[test]
    fn status_paths_take_the_new_path_of_a_rename_once() {
        assert_eq!(
            status_paths(b" M a\0R  b\0old\0?? c d\0"),
            ["a", "b", "c d"]
        );
    }

    #[test]
    fn only_plain_ids_name_refs() {
        assert!(ref_safe("0123abcdef"));
        assert!(ref_safe("a-b_c"));
        assert!(!ref_safe(""));
        assert!(!ref_safe("a/b"));
        assert!(!ref_safe("a..b"));
        assert!(!ref_safe(&"a".repeat(129)));
        assert_eq!(
            point_ref("t1", 3, PointKind::Start),
            "refs/relay/t1/3/start"
        );
        assert_eq!(recovery_ref("t1"), "refs/relay/t1/recovery");
    }
}
