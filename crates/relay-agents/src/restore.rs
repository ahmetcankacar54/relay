//! Restore points of a session's working copy, and putting the copy back as one of them holds it.
//! This is the git side; the engine decides when points are made, who may restore and when
//! (`engine::restore`).
//!
//! A point is one commit object, built the way `git stash` builds one: `W`, the tree of the
//! copy's working tree (tracked and untracked files, ignored ones not); `I`, the tree of its
//! index (what is staged); `H`, its `HEAD`; then `C_I = commit-tree I -p H` and
//! `C = commit-tree W -p H -p C_I`. It is kept under `refs/relay/<thread>/<turn>/<start|end>` in
//! the repository's shared refs; the copy as it was just before the last restore, or before the
//! first of several in a row, is kept under `refs/relay/<thread>/recovery`.
//!
//! The copy's real index is never written while a point is made: `I` and then `W` are written
//! through one copy of it, a file of Relay's own in the system's temporary folder, named to git
//! with `GIT_INDEX_FILE` and deleted afterwards. Only a restore writes the copy: after its
//! fingerprint check passed, and after the copy as it was is kept as the recovery point. A
//! deletion never leaves the copy and never follows a link ([`Root`]).
//!
//! What a point holds is what git stores: a file the repository has git convert (line endings by
//! its own `core.autocrlf` or the `text` and `eol` attributes) is kept as git converts it, so two
//! copies whose files differ only that way have the same point, and putting one back writes the
//! file as git writes it. The owner's settings convert nothing here: a point keeps the bytes that
//! are on disk and puts them back, the LF line endings of the files Relay wrote as well as the
//! CRLF ones of those the owner's git wrote since (Git for Windows is installed with
//! `core.autocrlf=true`), and the content of a file for which their git stores a pointer (Git LFS).
//! git remembers such a file as unchanged; that is dropped in the copy of the index first, so that
//! it is read ([`of_other_size`]). Every flag of the index that hides a file from `git add` is
//! cleared there too (`assume-unchanged`); a copy git checks out only in part (a sparse checkout,
//! or any `skip-worktree` entry) gets no point at all.
//!
//! Every ref Relay writes or deletes is named itself, never the ref a symbolic one leads to
//! (`update-ref --no-deref`): a symbolic ref planted under `refs/relay/` moves no branch.
//!
//! Every git call runs through the working copies' runner ([`Git`]): its guards (no hooks,
//! filters, file-system monitor, global or system configuration), its environment, its process
//! group and one deadline for the whole operation. Of the owner's configuration only what it
//! ignores is passed on ([`Git::ignore_as_owner`]): a file the owner's git ignores is in no point,
//! and a restore never touches it. Nothing here holds the engine's lock.

use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

use relay_core::fs_util::real_path;
use sha2::{Digest, Sha256};

use crate::changes::MAX_LIST;
use crate::env::Env;
use crate::model::new_id;
use crate::worktrees::{
    COPY_CHANGED_TEXT, Git, MAX_TREE_LIST, Ran, full_id, is_record, native_path, record_of,
    status_paths,
};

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
/// T10: only for a restore to a turn; the undo does not wait for a message.
pub const RESTORE_WAITING_TEXT: &str = "The working copy cannot be restored while a message of this session waits to run. Remove the message, or cancel its continuation, first.";

/// How long making one point may take, from its first git call to its last.
pub const POINT_TIME: Duration = Duration::from_secs(30);
/// How long a preview or a restore may take as a whole (it builds up to three points).
pub const RESTORE_TIME: Duration = Duration::from_secs(120);
/// A point is not made when the copy has more uncommitted entries than this.
pub const MAX_POINT_ENTRIES: usize = 5_000;
/// A point is not made when the files of its uncommitted entries, with those that git stores in
/// other bytes ([`of_other_size`]), hold more bytes than this.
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
    let mut git =
        Git::open(copy, env, Instant::now() + POINT_TIME).map_err(|_| PointState::Failed)?;
    git.ignore_as_owner().map_err(|_| PointState::Failed)?;
    let trees = point_trees(&git, true, &[])?;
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
        git.run(
            &["update-ref", "--no-deref", "-d", &recovery_ref(thread)],
            4096
        ),
        Ran::Ended(0, _)
    )
}

/// Deletes thread `thread`'s points of every turn up to `upto` (all of its refs, its recovery
/// point too, with `None`) in the repository of `folder` (the copy, or the project's folder once
/// the copy is gone), in one `update-ref --no-deref --stdin` batch; whether they are gone. Takes
/// at most [`POINT_TIME`].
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
            &["update-ref".into(), "--no-deref".into(), "--stdin".into()],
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
    /// The folder of git's record of the copy, as kept when it was made: git is run in `copy`
    /// only while its record is this one.
    pub record: &'a Path,
    pub thread: &'a str,
    pub target: Target<'a>,
    /// The point Relay last left the copy as (the last end point, or the target of the last
    /// restore): a path that differs between it and now was changed outside the agent.
    pub left: Option<&'a str>,
    /// An earlier restore can still be undone: the recovery point it kept stays as it is.
    pub keeps_recovery: bool,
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
/// touched. The copy's folder must still resolve to the folder the plan checked, with the same
/// record, and it is opened then ([`Root`]); [`Refusal::NoWayBack`] and nothing touched
/// otherwise. Unless this is the undo, or an earlier restore's recovery point is still there to go
/// back to ([`Ask::keeps_recovery`]), the copy as it is now is kept as the recovery point next
/// ([`Refusal::NoWayBack`] and nothing touched when it cannot be). `before_change` is called then,
/// right before the copy is first changed, to put the restore on record; when it says no, nothing
/// is touched ([`Refusal::NoWayBack`]), and any refusal after it is [`Refusal::PartWay`]. Then the
/// files that come back or change are written from the target (`.gitattributes` files before any
/// other), the files it does not have are deleted from the folder opened (never through a link,
/// never outside it), the folders that emptied are removed, and the index is set to the target's.
/// The copy is then read again, the paths that came back included even when ignored now: it must
/// equal the target, else [`Refusal::PartWay`] (the recovery point stays). An undo that succeeded
/// deletes the recovery point. Takes at most [`RESTORE_TIME`].
pub fn apply(
    ask: &Ask<'_>,
    fingerprint: &str,
    before_change: impl FnOnce() -> bool,
    env: &Env,
) -> Result<(), Refusal> {
    let git = open(ask, env)?;
    let plan = plan(&git, ask)?;
    if plan.fingerprint != fingerprint {
        return Err(Refusal::Changed);
    }
    let root = match Root::open(ask.copy) {
        Ok(root) if record_of(ask.copy).is_some_and(|record| is_record(&record, ask.record)) => {
            root
        }
        _ => return Err(Refusal::NoWayBack),
    };
    let keeps = ask.keeps_recovery && git.tip(&recovery_ref(ask.thread)).is_some();
    if matches!(ask.target, Target::Start { .. }) && !keeps {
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
    if !before_change() {
        return Err(Refusal::NoWayBack);
    }
    // From here on the copy changes: whatever fails leaves it part way. The attributes files come
    // first: git writes the others as those on disk say.
    let (attributes, others): (Vec<_>, Vec<_>) = plan.changes.iter().partition(|(path, _)| {
        let name = path.rsplit('/').next().unwrap_or(path);
        name.eq_ignore_ascii_case(".gitattributes")
    });
    for changes in [attributes, others] {
        put_back(&git, &root, &plan.target.w, &changes).ok_or(Refusal::PartWay)?;
    }
    // What git remembers of each file that stays is kept: one it calls unchanged although it is on
    // disk in other bytes than git stores ([`of_other_size`]) goes on being so. An entry that is
    // only meant to be added (`git add -N`) would stay too; the tree the index makes now is without
    // it.
    clear_flags(&git, &[]).map_err(|_| Refusal::PartWay)?;
    for tree in [&plan.now.i, &plan.target.i] {
        if !matches!(
            git.run(&["read-tree", "-i", "--reset", tree], 4096),
            Ran::Ended(0, _)
        ) {
            return Err(Refusal::PartWay);
        }
    }
    // The stat cache of the files just written, so that they are not read again each time; it
    // says nothing when it fails.
    let _ = git.run(&["update-index", "-q", "--refresh"], MAX_LIST);
    // Every path that came back is read again even when it is ignored now: one ignored meanwhile
    // is still compared.
    let written: Vec<String> = plan
        .changes
        .iter()
        .filter(|(_, change)| *change != Change::Gone)
        .map(|(path, _)| path.clone())
        .collect();
    match point_trees(&git, false, &written) {
        Ok(now) if now.w == plan.target.w && now.i == plan.target.i => {}
        _ => return Err(Refusal::PartWay),
    }
    if matches!(ask.target, Target::Recovery) {
        let _ = git.run(
            &[
                "update-ref",
                "--no-deref",
                "-d",
                &recovery_ref(ask.thread),
                &plan.commit,
            ],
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
    /// Its parent resolves outside the copy (Windows).
    Outside,
    /// A link is on the way to it (Unix).
    Link,
    /// It is a folder.
    Folder,
    /// The file system refused.
    Failed,
}

/// A copy's real folder, opened for its deletions once a restore has checked it.
///
/// On Unix the folder is held open: each deletion walks from it to the path's parent one folder
/// at a time (`openat` with `O_NOFOLLOW | O_DIRECTORY`), removes the file from that parent
/// (`unlinkat`), and then removes the folders it emptied the same way (`AT_REMOVEDIR`). A folder
/// swapped for a link at any time is never walked through, so no deletion can be led out of the
/// folder opened, whatever else changes meanwhile.
///
/// Elsewhere (Windows) the folder is kept by its path, and each deletion checks as before that
/// the path's parent resolves inside it, then deletes by path: a folder swapped for a link
/// between that check and the deletion is not caught.
pub struct Root {
    #[cfg(not(unix))]
    path: PathBuf,
    #[cfg(unix)]
    fd: std::os::fd::OwnedFd,
}

impl Root {
    /// Opens the folder at `path`, which must be resolved already (no link anywhere on it): it is
    /// refused when it no longer resolves to itself, when it is a link, or when what was opened
    /// is not what is at `path` now.
    pub fn open(path: &Path) -> io::Result<Root> {
        let moved = || io::Error::other("the folder no longer resolves to itself");
        if real_path(path)? != path {
            return Err(moved());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
            let file = std::fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
                .open(path)?;
            let opened = file.metadata()?;
            let there = std::fs::symlink_metadata(path)?;
            if (opened.dev(), opened.ino()) != (there.dev(), there.ino())
                || real_path(path)? != path
            {
                return Err(moved());
            }
            Ok(Root { fd: file.into() })
        }
        #[cfg(not(unix))]
        {
            if !std::fs::symlink_metadata(path)?.is_dir() {
                return Err(moved());
            }
            Ok(Root {
                path: path.to_path_buf(),
            })
        }
    }
}

/// Deletes the file or link at `path` (relative, as git lists it) in the copy opened as `root`,
/// when it is there, and then the folders above it that this left empty, nearest first: only a
/// path with no empty, "." or ".." component and no `.git` one. A link is removed as a link,
/// never followed, and no link is walked through on the way ([`Root`]); a folder is never removed
/// as the path itself. A folder the target has holds one of the target's files, which is written
/// back first, so it is never one left empty here.
pub fn delete_path(root: &Root, path: &str) -> Result<(), DeleteRefusal> {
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
    #[cfg(unix)]
    {
        at::delete(root, path)
    }
    #[cfg(not(unix))]
    {
        delete_by_path(&root.path, path)
    }
}

/// [`delete_path`] from a folder held open, one folder at a time (Unix).
#[cfg(unix)]
mod at {
    use std::ffi::CString;
    use std::io;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};

    use super::{DeleteRefusal, Root};

    /// What is at `name` in the folder `dir`, never following a link.
    fn stat_at(dir: RawFd, name: &CString) -> io::Result<libc::stat> {
        let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
        // SAFETY: `name` is NUL-terminated and `stat` has room for what fstatat writes.
        let done = unsafe {
            libc::fstatat(
                dir,
                name.as_ptr(),
                stat.as_mut_ptr(),
                libc::AT_SYMLINK_NOFOLLOW,
            )
        };
        if done == 0 {
            // SAFETY: fstatat succeeded, so it wrote the whole struct.
            Ok(unsafe { stat.assume_init() })
        } else {
            Err(io::Error::last_os_error())
        }
    }

    fn is_kind(stat: &libc::stat, kind: libc::mode_t) -> bool {
        (stat.st_mode & libc::S_IFMT) == kind
    }

    /// The folder `name` in the folder `dir`, opened only when it is a real folder (not a link).
    fn open_dir_at(dir: RawFd, name: &CString) -> io::Result<OwnedFd> {
        // SAFETY: `name` is NUL-terminated; the descriptor returned is owned below.
        let fd = unsafe {
            libc::openat(
                dir,
                name.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        if fd < 0 {
            Err(io::Error::last_os_error())
        } else {
            // SAFETY: `fd` was just opened and nothing else owns it.
            Ok(unsafe { OwnedFd::from_raw_fd(fd) })
        }
    }

    fn unlink_at(dir: RawFd, name: &CString, flags: libc::c_int) -> io::Result<()> {
        // SAFETY: `name` is NUL-terminated.
        if unsafe { libc::unlinkat(dir, name.as_ptr(), flags) } == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }

    pub(super) fn delete(root: &Root, path: &str) -> Result<(), DeleteRefusal> {
        let mut names = Vec::new();
        for part in path.split('/') {
            names.push(CString::new(part).map_err(|_| DeleteRefusal::BadComponent)?);
        }
        let Some(name) = names.pop() else {
            return Err(DeleteRefusal::NotRelative);
        };
        // The folders walked into, each with its name in the one before it.
        let mut walked: Vec<OwnedFd> = Vec::new();
        for folder in &names {
            let dir = walked
                .last()
                .map_or(root.fd.as_raw_fd(), |fd| fd.as_raw_fd());
            match open_dir_at(dir, folder) {
                Ok(fd) => walked.push(fd),
                // Nothing is there to delete.
                Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
                Err(_) => {
                    return Err(match stat_at(dir, folder) {
                        Ok(stat) if is_kind(&stat, libc::S_IFLNK) => DeleteRefusal::Link,
                        _ => DeleteRefusal::Failed,
                    });
                }
            }
        }
        let dir = walked
            .last()
            .map_or(root.fd.as_raw_fd(), |fd| fd.as_raw_fd());
        match stat_at(dir, &name) {
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(_) => return Err(DeleteRefusal::Failed),
            Ok(stat) if is_kind(&stat, libc::S_IFDIR) => return Err(DeleteRefusal::Folder),
            Ok(_) => unlink_at(dir, &name, 0).map_err(|_| DeleteRefusal::Failed)?,
        }
        // The folders this left empty, nearest first, each removed from the folder it was opened
        // in: one that is not empty (or no longer a folder) ends it.
        for at in (0..walked.len()).rev() {
            let parent = if at == 0 {
                root.fd.as_raw_fd()
            } else {
                walked[at - 1].as_raw_fd()
            };
            if unlink_at(parent, &names[at], libc::AT_REMOVEDIR).is_err() {
                break;
            }
        }
        Ok(())
    }
}

/// [`delete_path`] by path (Windows): the parent must resolve inside `root` when it is looked at.
#[cfg(not(unix))]
fn delete_by_path(root: &Path, path: &str) -> Result<(), DeleteRefusal> {
    let (parent, name) = path.rsplit_once('/').unwrap_or(("", path));
    let parent = match real_path(&root.join(parent)) {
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
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(_) => return Err(DeleteRefusal::Failed),
        Ok(meta) if meta.is_dir() => return Err(DeleteRefusal::Folder),
        Ok(_) => std::fs::remove_file(&target).map_err(|_| DeleteRefusal::Failed)?,
    }
    // The folders it emptied, nearest first: each only while it is a real folder there (no link
    // on the way) and empty.
    let mut folder = Path::new(path).parent();
    while let Some(relative) = folder.filter(|f| !f.as_os_str().is_empty()) {
        let full = root.join(relative);
        if real_path(&full).ok().as_deref() != Some(full.as_path())
            || std::fs::remove_dir(&full).is_err()
        {
            break;
        }
        folder = relative.parent();
    }
    Ok(())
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

/// git in the copy, for a preview or a restore, only while the copy's record is the one Relay
/// made ([`Ask::record`]); a copy git cannot be opened in changes nothing.
fn open(ask: &Ask<'_>, env: &Env) -> Result<Git, Refusal> {
    if !ref_safe(ask.thread) {
        return Err(Refusal::NoWayBack);
    }
    let mut git =
        Git::open(ask.copy, env, Instant::now() + RESTORE_TIME).map_err(|_| Refusal::NoWayBack)?;
    if !is_record(git.git_dir(), ask.record) {
        return Err(Refusal::NoWayBack);
    }
    git.ignore_as_owner().map_err(|_| Refusal::NoWayBack)?;
    Ok(git)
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
    // For the undo, the paths the restore wrote back are read even when they are ignored now:
    // one it put back that is ignored meanwhile is still taken away.
    let restored = match (ask.target, ask.left) {
        (Target::Recovery, Some(left)) => restored_paths(git, &target.w, left)?,
        _ => Vec::new(),
    };
    let now = match point_trees(git, limits, &restored) {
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
/// each. A path whose type changes (git's "T": between a file, a link and a submodule), or that is
/// another repository on either side (a gitlink, mode 160000: a point holds its commit, not its
/// files), is [`Refusal::Types`]; a list git could not give in full is [`Refusal::NoWayBack`].
fn differences(git: &Git, now: &str, target: &str) -> Result<Vec<(String, Change)>, Refusal> {
    let out = match git.run(
        &[
            "diff-tree",
            "-r",
            "-z",
            "--no-renames",
            "--raw",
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
    // Each change: `:<old mode> <new mode> <old id> <new id> <status>` and its path.
    while let Some(header) = fields.next() {
        if header.is_empty() {
            continue;
        }
        let words: Vec<&[u8]> = header.split(|b| *b == b' ').collect();
        let [old, new, _, _, status] = words[..] else {
            return Err(Refusal::NoWayBack);
        };
        if old == b":160000" || new == b"160000" {
            return Err(Refusal::Types);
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
/// differs from it only in case) or a file or link where one of its folders would be. Names that
/// a file system may take for one another are refused too ([`check_cases`]).
fn check_types(copy: &Path, changes: &[(String, Change)]) -> Result<(), Refusal> {
    check_cases(copy, changes)?;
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

/// [`Refusal::Types`] when two paths that come back differ only in letter case, or when one that
/// comes back, or one of its folders, differs only in letter case from a name in the copy now:
/// on a file system that does not tell case apart, git would write one over the other, or into
/// the other's folder.
fn check_cases(copy: &Path, changes: &[(String, Change)]) -> Result<(), Refusal> {
    let mut back: HashMap<String, &str> = HashMap::new();
    for (path, change) in changes {
        if *change != Change::Back {
            continue;
        }
        if let Some(other) = back.insert(path.to_lowercase(), path)
            && other != path
        {
            return Err(Refusal::Types);
        }
    }
    // The names in each folder of the copy looked at, by folder: read once.
    let mut listed: HashMap<PathBuf, Vec<String>> = HashMap::new();
    for path in back.values() {
        let mut folder = copy.to_path_buf();
        for part in path.split('/') {
            if !listed.contains_key(&folder) {
                // Nothing is there yet, below this either; anything else than a folder on the
                // way is refused by the checks of types.
                if !std::fs::symlink_metadata(&folder).is_ok_and(|meta| meta.is_dir()) {
                    break;
                }
                let names = match std::fs::read_dir(&folder) {
                    Ok(entries) => entries
                        .filter_map(Result::ok)
                        .map(|entry| entry.file_name().to_string_lossy().into_owned())
                        .collect(),
                    Err(_) => return Err(Refusal::Types),
                };
                listed.insert(folder.clone(), names);
            }
            let names = &listed[&folder];
            let folded = part.to_lowercase();
            if names
                .iter()
                .any(|name| name != part && name.to_lowercase() == folded)
            {
                return Err(Refusal::Types);
            }
            folder.push(part);
        }
    }
    Ok(())
}

/// The paths a restore to the point `restored` wrote back over the copy as the tree `before`
/// held it: those that differ between the two and that `restored` has, as they are on disk now
/// (a file or a link, never a folder). A list git could not give is [`Refusal::NoWayBack`].
fn restored_paths(git: &Git, before: &str, restored: &str) -> Result<Vec<String>, Refusal> {
    let tree = format!("{restored}^{{tree}}");
    let out = match git.run(
        &[
            "diff-tree",
            "-r",
            "-z",
            "--no-renames",
            "--name-status",
            before,
            &tree,
        ],
        MAX_CHANGES_LIST,
    ) {
        Ran::Ended(0, out) => out,
        _ => return Err(Refusal::NoWayBack),
    };
    let mut fields = out.split(|b| *b == 0);
    let mut paths = Vec::new();
    while let Some(status) = fields.next() {
        if status.is_empty() {
            continue;
        }
        let path = fields
            .next()
            .and_then(|path| String::from_utf8(path.to_vec()).ok())
            .filter(|path| !path.is_empty())
            .ok_or(Refusal::NoWayBack)?;
        if status.first() == Some(&b'D') {
            continue;
        }
        if std::fs::symlink_metadata(git.folder().join(&path)).is_ok_and(|meta| !meta.is_dir()) {
            paths.push(path);
        }
    }
    Ok(paths)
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

/// Writes the files of `changes` that come back or change from the working tree `tree`, then
/// deletes those it does not have. `None` when any of it failed.
fn put_back(git: &Git, root: &Root, tree: &str, changes: &[&(String, Change)]) -> Option<()> {
    write_back(git, tree, changes)?;
    let mut failed = false;
    for (path, change) in changes {
        if *change == Change::Gone && delete_path(root, path).is_err() {
            failed = true;
        }
    }
    (!failed).then_some(())
}

/// Writes every path of `changes` that comes back or changes from the working tree `tree`: an
/// index of Relay's own read from it, then `checkout-index` for exactly those paths. `None` when
/// git failed.
fn write_back(git: &Git, tree: &str, changes: &[&(String, Change)]) -> Option<()> {
    let mut input = Vec::new();
    for (path, change) in changes {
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
        git.run_with(&os(&["read-tree", tree]), 4096, &with, None),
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

/// The trees of the copy now, written through one copy of its index (its real index is never
/// written): `I` first, as the index holds it; then, with what hides files from `git add` cleared
/// ([`clear_flags`], [`forget`]), `W` from `add -A`, and from `add -f` of each path of `force`
/// (paths that must be read even when they are ignored now). With `limits`, a copy past
/// [`MAX_POINT_ENTRIES`] or [`MAX_POINT_BYTES`] is [`PointState::TooLarge`] before its files are
/// added.
fn point_trees(git: &Git, limits: bool, force: &[String]) -> Result<Trees, PointState> {
    let index = TempIndex::copy_of(&git.git_dir().join("index")).map_err(|_| PointState::Failed)?;
    let with = [("GIT_INDEX_FILE", index.path.as_os_str())];
    let i = match git.run_with(&os(&["write-tree"]), 256, &with, None) {
        Ran::Ended(0, out) => full_id(&out).ok_or(PointState::Failed)?,
        Ran::Ended(..) => {
            return Err(
                match git.run_with(&os(&["ls-files", "-u", "-z"]), 4096, &with, None) {
                    Ran::Ended(0, out) | Ran::Cut(out) if !out.is_empty() => PointState::Conflicted,
                    _ => PointState::Failed,
                },
            );
        }
        _ => return Err(PointState::Failed),
    };
    clear_flags(git, &with)?;
    let converted = of_other_size(git, &i)?;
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
            &with,
            None,
        ) {
            Ran::Ended(0, out) => out,
            Ran::Cut(_) => return Err(PointState::TooLarge),
            _ => return Err(PointState::Failed),
        };
        let changed = status_paths(&status);
        if changed.len() > MAX_POINT_ENTRIES {
            return Err(PointState::TooLarge);
        }
        let mut read: HashSet<&[u8]> = changed.into_iter().collect();
        read.extend(converted.iter().map(|file| file.path.as_slice()));
        let mut bytes: u64 = 0;
        for path in read {
            // Only looked at, never read; by the name git wrote, UTF-8 or not.
            if let Ok(meta) = std::fs::symlink_metadata(git.folder().join(native_path(path)))
                && meta.is_file()
            {
                bytes = bytes.saturating_add(meta.len());
            }
        }
        if bytes > MAX_POINT_BYTES {
            return Err(PointState::TooLarge);
        }
    }
    forget(git, &with, &converted)?;
    if !matches!(
        git.run_with(&os(&["add", "-A"]), MAX_LIST, &with, None),
        Ran::Ended(0, _)
    ) {
        return Err(PointState::Failed);
    }
    if !force.is_empty() {
        let mut input = Vec::new();
        for path in force {
            input.extend_from_slice(path.as_bytes());
            input.push(0);
        }
        let literal = [
            ("GIT_INDEX_FILE", index.path.as_os_str()),
            ("GIT_LITERAL_PATHSPECS", OsStr::new("1")),
        ];
        if !matches!(
            git.run_with(
                &os(&["add", "-f", "--pathspec-from-file=-", "--pathspec-file-nul"]),
                MAX_LIST,
                &literal,
                Some(&input),
            ),
            Ran::Ended(0, _)
        ) {
            return Err(PointState::Failed);
        }
    }
    let w = match git.run_with(&os(&["write-tree"]), 256, &with, None) {
        Ran::Ended(0, out) => full_id(&out).ok_or(PointState::Failed)?,
        _ => return Err(PointState::Failed),
    };
    let h = match git.run(&["rev-parse", "--verify", "--quiet", "HEAD^{commit}"], 256) {
        Ran::Ended(0, out) => full_id(&out).ok_or(PointState::Failed)?,
        _ => return Err(PointState::Failed),
    };
    Ok(Trees { w, i, h })
}

/// Readies the index named in `with` (the copy's own without one) for `git add`: a copy git checks
/// out only in part (`core.sparseCheckout`, or any `skip-worktree` entry) is
/// [`PointState::Failed`], since its point could not hold what is on disk; and every
/// `assume-unchanged` entry (shown in lower case by `ls-files -v`) has that flag cleared, so
/// `add -A` reads its file.
fn clear_flags(git: &Git, with: &[(&str, &OsStr)]) -> Result<(), PointState> {
    match git.run(&["config", "--bool", "--get", "core.sparseCheckout"], 256) {
        Ran::Ended(0, out) if String::from_utf8_lossy(&out).trim() == "true" => {
            return Err(PointState::Failed);
        }
        Ran::Ended(0 | 1, _) => {}
        _ => return Err(PointState::Failed),
    }
    let listed = match git.run_with(&os(&["ls-files", "-v", "-z"]), MAX_CHANGES_LIST, with, None) {
        Ran::Ended(0, out) => out,
        _ => return Err(PointState::Failed),
    };
    let mut assumed = Vec::new();
    for entry in listed.split(|b| *b == 0).filter(|entry| !entry.is_empty()) {
        let (Some(tag), Some(b' ')) = (entry.first(), entry.get(1)) else {
            return Err(PointState::Failed);
        };
        if matches!(tag, b'S' | b's') {
            return Err(PointState::Failed);
        }
        if tag.is_ascii_lowercase() {
            assumed.extend_from_slice(&entry[2..]);
            assumed.push(0);
        }
    }
    if assumed.is_empty() {
        return Ok(());
    }
    match git.run_with(
        &os(&["update-index", "-z", "--no-assume-unchanged", "--stdin"]),
        MAX_LIST,
        with,
        Some(&assumed),
    ) {
        Ran::Ended(0, _) => Ok(()),
        _ => Err(PointState::Failed),
    }
}

/// A file that is on disk in another size than git stores it.
struct OtherSize {
    /// `<mode> <id>`, as the index has it.
    entry: String,
    path: Vec<u8>,
    /// How many bytes git stores, and how many are on disk.
    stored: u64,
    on_disk: u64,
}

/// The files of `tree`, what the index holds, that are on disk in another size. Most were changed
/// since, which git finds by itself. The rest it calls unchanged: the owner's git converted them as
/// it wrote or added them, and only it knows how (their `core.autocrlf` or attributes file, or a
/// filter such as Git LFS). A file to which a filter gives other bytes, but as many, is not seen.
fn of_other_size(git: &Git, tree: &str) -> Result<Vec<OtherSize>, PointState> {
    let listed = match git.run(&["ls-tree", "-r", "-l", "-z", tree], MAX_TREE_LIST) {
        Ran::Ended(0, out) => out,
        _ => return Err(PointState::Failed),
    };
    let mut files = Vec::new();
    // Each entry: `<mode> <type> <id> <size>\t<path>`, the size padded with spaces.
    for entry in listed.split(|b| *b == 0).filter(|entry| !entry.is_empty()) {
        let tab = entry.iter().position(|b| *b == b'\t');
        let (head, path) = entry.split_at(tab.ok_or(PointState::Failed)?);
        let (head, path) = (String::from_utf8_lossy(head), &path[1..]);
        let words: Vec<&str> = head.split_whitespace().collect();
        // Files only, not links.
        let [mode @ ("100644" | "100755"), _, id, size] = words[..] else {
            continue;
        };
        let stored: u64 = size.parse().map_err(|_| PointState::Failed)?;
        if let Ok(meta) = std::fs::symlink_metadata(git.folder().join(native_path(path)))
            && meta.is_file()
            && meta.len() != stored
        {
            files.push(OtherSize {
                entry: format!("{mode} {id}"),
                path: path.to_vec(),
                stored,
                on_disk: meta.len(),
            });
        }
    }
    leave_out_converted(git, &mut files);
    Ok(files)
}

/// What decides how git converts a file, as `check-attr` is asked for it: first its line endings
/// (`crlf` is the older name of `text`), then the rest.
const CONVERSIONS: [&str; 6] = [
    "text",
    "crlf",
    "eol",
    "ident",
    "working-tree-encoding",
    "filter",
];

/// Leaves out of `files` those of which git stores nothing else when it reads them again: the
/// repository has it turn their CRLF line endings into LF ones, by its attributes or its own
/// `core.autocrlf`, and the owner's git converts them no other way. On Windows that is every text
/// file of a repository with `* text=auto`. A file of which git does not tell stays: it is read.
fn leave_out_converted(git: &Git, files: &mut Vec<OtherSize>) {
    // Line endings make a file at most twice as large; anything else is another conversion.
    let by_endings =
        |file: &OtherSize| file.on_disk > file.stored && file.on_disk <= 2 * file.stored;
    let mut paths = Vec::new();
    for file in files.iter().filter(|file| by_endings(file)) {
        paths.extend_from_slice(&file.path);
        paths.push(0);
    }
    if paths.is_empty() {
        return;
    }
    let mut args = os(&["check-attr", "-z", "--stdin"]);
    args.extend(os(&CONVERSIONS));
    let ask = |git: &Git| match git.run_with(&args, MAX_TREE_LIST, &[], Some(&paths)) {
        Ran::Ended(0, out) => Some(out),
        _ => None,
    };
    let Some(here) = ask(git) else { return };
    // An attributes file of the owner's may name a filter of theirs, for one.
    let theirs = match git.with_owner_attributes().map(|theirs| ask(&theirs)) {
        Some(Some(theirs)) => theirs,
        Some(None) => return,
        None => here.clone(),
    };
    // The repository's own setting, for the files of which its attributes say nothing.
    let own = match git.run(&["config", "--bool", "--get", "core.autocrlf"], 256) {
        Ran::Ended(0, out) => out.trim_ascii() == b"true",
        // `input`, which is no boolean, converts what is stored.
        Ran::Ended(code, _) => code != 1,
        _ => return,
    };
    // For each path, one after the other as asked: the path, an attribute and its value.
    let (here, theirs): (Vec<&[u8]>, Vec<&[u8]>) = (
        here.split(|b| *b == 0).collect(),
        theirs.split(|b| *b == 0).collect(),
    );
    let each = 3 * CONVERSIONS.len();
    let converted: HashSet<&[u8]> = here
        .chunks_exact(each)
        .zip(theirs.chunks_exact(each))
        .filter(|(here, theirs)| {
            let values: Vec<&[u8]> = here.iter().skip(2).step_by(3).copied().collect();
            here == theirs && converts_endings(&values, own)
        })
        .map(|(here, _)| here[0])
        .collect();
    files.retain(|file| !(by_endings(file) && converted.contains(file.path.as_slice())));
}

/// Whether git turns CRLF line endings into LF ones, and runs no filter, when it reads a file for
/// which [`CONVERSIONS`] have these `values`; `own` for one of which they say nothing.
fn converts_endings(values: &[&[u8]], own: bool) -> bool {
    let [text, crlf, eol, .., filter] = values else {
        return false;
    };
    let is_text = |value: &[u8]| match value {
        b"unset" => Some(false),
        b"set" | b"auto" | b"input" => Some(true),
        _ => None,
    };
    // `eol` alone makes a text file of one.
    let by_eol = matches!(*eol, b"lf" | b"crlf");
    matches!(*filter, b"unspecified" | b"unset")
        && is_text(text)
            .or_else(|| is_text(crlf))
            .unwrap_or(by_eol || own)
}

/// Drops what the copy of the index named in `with` remembers of `files`, so that `git add` reads
/// them.
fn forget(git: &Git, with: &[(&str, &OsStr)], files: &[OtherSize]) -> Result<(), PointState> {
    if files.is_empty() {
        return Ok(());
    }
    // As `update-index --index-info` reads it: `<mode> <id>\t<path>`.
    let mut input = Vec::new();
    for file in files {
        input.extend_from_slice(file.entry.as_bytes());
        input.push(b'\t');
        input.extend_from_slice(&file.path);
        input.push(0);
    }
    let args = os(&["update-index", "-z", "--index-info"]);
    match git.run_with(&args, MAX_LIST, with, Some(&input)) {
        Ran::Ended(0, _) => Ok(()),
        _ => Err(PointState::Failed),
    }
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

/// Points `reference` itself at `commit` (a symbolic ref there is replaced, never followed);
/// whether it does.
fn set_ref(git: &Git, reference: &str, commit: &str) -> bool {
    matches!(
        git.run(&["update-ref", "--no-deref", reference, commit], 4096),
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
        let root = real_path(dir.path()).unwrap();
        let copy = root.join("copy");
        let outside = root.join("outside");
        std::fs::create_dir_all(copy.join("inside")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(copy.join("inside/file.txt"), "x").unwrap();
        std::fs::write(outside.join("secret.txt"), "keep").unwrap();
        (dir, copy, outside)
    }

    fn root(copy: &Path) -> Root {
        Root::open(copy).unwrap()
    }

    #[test]
    fn line_endings_are_converted_as_the_attributes_say_and_else_as_the_setting_does() {
        const NOTHING: &str = "unspecified";
        // `text`, `crlf`, `eol` and `filter`, and whether git converts then: without the
        // repository's own `core.autocrlf`, and with it.
        for (said, converts) in [
            ([NOTHING; 4], [false, true]),
            (["auto", NOTHING, NOTHING, NOTHING], [true, true]),
            (["set", NOTHING, "crlf", NOTHING], [true, true]),
            (["unset", NOTHING, "crlf", NOTHING], [false, false]),
            (["unset", "set", NOTHING, NOTHING], [false, false]),
            ([NOTHING, "input", NOTHING, NOTHING], [true, true]),
            ([NOTHING, "unset", "lf", NOTHING], [false, false]),
            ([NOTHING, NOTHING, "lf", NOTHING], [true, true]),
            ([NOTHING, NOTHING, "other", NOTHING], [false, true]),
            (["auto", NOTHING, NOTHING, "lfs"], [false, false]),
            (["auto", NOTHING, NOTHING, "unset"], [true, true]),
        ] {
            let [text, crlf, eol, filter] = said;
            let values = [text, crlf, eol, NOTHING, NOTHING, filter].map(str::as_bytes);
            assert_eq!(values.len(), CONVERSIONS.len());
            let found = [false, true].map(|own| converts_endings(&values, own));
            assert_eq!(found, converts, "{said:?}");
        }
    }

    #[test]
    fn a_file_inside_the_copy_is_deleted_and_a_missing_one_is_already_gone() {
        let (_dir, copy, _) = copy_and_outside();
        std::fs::write(copy.join("inside/other.txt"), "y").unwrap();
        let root = root(&copy);
        assert_eq!(delete_path(&root, "inside/file.txt"), Ok(()));
        assert!(!copy.join("inside/file.txt").exists());
        assert!(copy.join("inside/other.txt").exists());
        assert_eq!(delete_path(&root, "inside/file.txt"), Ok(()));
        assert_eq!(delete_path(&root, "nowhere/file.txt"), Ok(()));
    }

    #[test]
    fn an_absolute_or_empty_path_is_refused() {
        let (_dir, copy, outside) = copy_and_outside();
        let root = root(&copy);
        let absolute = outside.join("secret.txt");
        assert_eq!(
            delete_path(&root, absolute.to_str().unwrap()),
            Err(DeleteRefusal::NotRelative)
        );
        assert_eq!(delete_path(&root, ""), Err(DeleteRefusal::NotRelative));
        assert!(absolute.exists());
    }

    #[test]
    fn a_path_with_a_dot_dot_dot_or_empty_component_is_refused() {
        let (_dir, copy, outside) = copy_and_outside();
        let root = root(&copy);
        for path in [
            "../outside/secret.txt",
            "inside/../../outside/secret.txt",
            "inside//file.txt",
            "./inside/file.txt",
            "inside/file.txt/",
        ] {
            assert_eq!(
                delete_path(&root, path),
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
        let root = root(&copy);
        assert_eq!(delete_path(&root, ".git"), Err(DeleteRefusal::GitFolder));
        assert_eq!(
            delete_path(&root, "inside/.GIT/config"),
            Err(DeleteRefusal::GitFolder)
        );
        assert!(copy.join(".git").exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_path_under_a_link_is_refused_wherever_the_link_leads() {
        let (_dir, copy, outside) = copy_and_outside();
        std::os::unix::fs::symlink(&outside, copy.join("away")).unwrap();
        // A link that leads back inside the copy is not walked through either.
        std::os::unix::fs::symlink(copy.join("inside"), copy.join("back")).unwrap();
        let root = root(&copy);
        assert_eq!(
            delete_path(&root, "away/secret.txt"),
            Err(DeleteRefusal::Link)
        );
        assert_eq!(
            delete_path(&root, "back/file.txt"),
            Err(DeleteRefusal::Link)
        );
        assert!(outside.join("secret.txt").exists());
        assert!(copy.join("inside/file.txt").exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_swapped_for_a_link_after_the_copy_was_opened_leads_nowhere() {
        let (_dir, copy, outside) = copy_and_outside();
        std::fs::write(outside.join("file.txt"), "keep").unwrap();
        let root = root(&copy);
        std::fs::rename(copy.join("inside"), copy.with_file_name("moved")).unwrap();
        std::os::unix::fs::symlink(&outside, copy.join("inside")).unwrap();
        assert_eq!(
            delete_path(&root, "inside/file.txt"),
            Err(DeleteRefusal::Link)
        );
        assert_eq!(
            std::fs::read_to_string(outside.join("file.txt")).unwrap(),
            "keep"
        );
        // And the copy's own folder: once opened, a deletion stays in the folder opened even
        // when a link takes its place.
        std::fs::remove_file(copy.join("inside")).unwrap();
        std::fs::create_dir(copy.join("inside")).unwrap();
        std::fs::write(copy.join("inside/file.txt"), "x").unwrap();
        let root = Root::open(&copy).unwrap();
        let away = copy.with_file_name("copy-away");
        std::fs::rename(&copy, &away).unwrap();
        std::os::unix::fs::symlink(&outside, &copy).unwrap();
        std::fs::create_dir(outside.join("inside")).unwrap();
        std::fs::write(outside.join("inside/file.txt"), "keep").unwrap();
        assert_eq!(delete_path(&root, "inside/file.txt"), Ok(()));
        assert!(!away.join("inside/file.txt").exists());
        assert_eq!(
            std::fs::read_to_string(outside.join("inside/file.txt")).unwrap(),
            "keep"
        );
        // A folder that no longer resolves to itself is not opened.
        assert!(Root::open(&copy).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_link_is_removed_as_a_link_and_never_followed() {
        let (_dir, copy, outside) = copy_and_outside();
        std::os::unix::fs::symlink(outside.join("secret.txt"), copy.join("to-file")).unwrap();
        std::os::unix::fs::symlink(&outside, copy.join("to-folder")).unwrap();
        let root = root(&copy);
        assert_eq!(delete_path(&root, "to-file"), Ok(()));
        assert_eq!(delete_path(&root, "to-folder"), Ok(()));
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
        std::fs::create_dir(copy.join("empty")).unwrap();
        let root = root(&copy);
        assert_eq!(delete_path(&root, "inside"), Err(DeleteRefusal::Folder));
        assert_eq!(delete_path(&root, "empty"), Err(DeleteRefusal::Folder));
        assert!(copy.join("inside/file.txt").exists());
        assert!(copy.join("empty").is_dir());
    }

    #[test]
    fn emptied_folders_go_up_to_the_first_that_is_not_empty() {
        let (_dir, copy, _) = copy_and_outside();
        std::fs::create_dir_all(copy.join("a/b/c")).unwrap();
        std::fs::write(copy.join("a/b/c/gone.txt"), "g").unwrap();
        std::fs::write(copy.join("a/keep.txt"), "k").unwrap();
        let root = root(&copy);
        assert_eq!(delete_path(&root, "a/b/c/gone.txt"), Ok(()));
        assert!(!copy.join("a/b").exists());
        assert!(copy.join("a/keep.txt").exists());
        assert!(copy.is_dir());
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
    fn names_that_differ_only_in_case_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let changes = |list: &[(&str, Change)]| -> Vec<(String, Change)> {
            list.iter().map(|(p, c)| ((*p).to_owned(), *c)).collect()
        };
        // Two that come back.
        assert_eq!(
            check_types(
                dir.path(),
                &changes(&[("Readme.md", Change::Back), ("README.md", Change::Back)])
            ),
            Err(Refusal::Types)
        );
        // One that comes back, and a folder or a file there now.
        std::fs::create_dir(dir.path().join("docs")).unwrap();
        std::fs::write(dir.path().join("docs/Notes.txt"), "").unwrap();
        assert_eq!(
            check_types(dir.path(), &changes(&[("Docs/a.txt", Change::Back)])),
            Err(Refusal::Types)
        );
        assert_eq!(
            check_types(dir.path(), &changes(&[("docs/notes.txt", Change::Back)])),
            Err(Refusal::Types)
        );
        assert_eq!(
            check_types(dir.path(), &changes(&[("docs/other.txt", Change::Back)])),
            Ok(())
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
