//! A local commit from the Changes panel: what is staged in a session's folder, staging and
//! unstaging listed files, and one commit of the staging area on whatever `HEAD` the folder has.
//! This is the git side; the engine decides who may ask and when (`engine::commit`).
//!
//! Every git call runs through the working copies' runner ([`Git`]): no hooks of any kind (not
//! even `reference-transaction`), no file-system monitor, no transport, no system or global
//! configuration, every filter driver emptied, its process group and one deadline for the whole
//! operation ([`COMMIT_TIME`]). The one exception is the first call of each operation, which
//! reads the owner's own settings ([`OWNER_SETTINGS`]) with the owner's configuration and runs
//! nothing but `git config`; five of them are then passed on to every later call (the owner's
//! attributes file among them, overriding the runner's, or git's default one when it exists), so
//! files are staged and listed as the owner's git would.
//!
//! A commit is made of the staging area exactly as git would commit it, and only as the owner was
//! shown it (the fingerprint of [`preview`]): `write-tree`, `commit-tree` with the owner's
//! identity and the owner's message, then `update-ref` of the branch the owner was shown (or of a
//! detached `HEAD`) from the commit the owner saw. Relay never runs `git commit`, never signs,
//! never pushes and never adds a line to the message. Neither a submodule (a gitlink) nor another
//! repository inside this one is ever staged or committed ([`Refusal::Nested`]).
//!
//! Paths given to git go NUL-separated on standard input where git allows it, read literally
//! (`GIT_LITERAL_PATHSPECS=1`). A file that looks like it holds a secret is never staged or
//! committed ([`is_secret_name`], [`holds_private_key`]); one git runs a filter for is never
//! staged. Nothing here holds the engine's lock.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::changes::{MAX_DIFF, parse_numstat};
use crate::env::{Env, env_get};
use crate::worktrees::{
    COPY_MOVED_TEXT, Git, MAX_SUBJECT_CHARS, NO_GIT_TEXT, NOT_A_REPOSITORY_TEXT, Ran, full_id,
    is_record, native_path, subject_of,
};

/// C1.
pub const COMMIT_DESKTOP_ONLY_TEXT: &str = "Commits are made only on the desktop.";
/// C2.
pub const COMMIT_BUSY_TEXT: &str = "Relay does not commit while a session in this folder runs or while commands it started still run.";
/// C3.
pub const UNRESOLVED_TEXT: &str =
    "The repository has unresolved conflicts. Resolve them with git first.";
/// C4.
pub const NO_IDENTITY_TEXT: &str =
    "git does not know your name and email. Set user.name and user.email in git, then check again.";
/// C5.
pub const SIGNS_TEXT: &str =
    "Your git signs commits, and Relay does not sign them. Commit with git.";
/// C6.
pub const COMMIT_CHANGED_TEXT: &str = "The files changed since you looked. Check them again.";
/// C7.
pub const NOTHING_STAGED_TEXT: &str = "Nothing is staged.";
/// C8.
pub const NO_MESSAGE_TEXT: &str = "Write a commit message.";
/// C9.
pub const MESSAGE_TOO_LONG_TEXT: &str = "The commit message is too long.";
/// C10.
pub const STAGED_SECRET_TEXT: &str =
    "A staged file looks like it holds a secret, so Relay does not commit it. Unstage it first.";
/// C11.
pub const SECRET_TEXT: &str = "Relay does not stage files that look like they hold secrets.";
/// C12.
pub const FILTERED_TEXT: &str =
    "Relay does not stage files that git filters, such as Git LFS files. Stage them with git.";
/// C13.
pub const TOO_MANY_TEXT: &str =
    "There are too many changes for Relay to show. Commit them with git.";
/// C14.
pub const NOT_COMMITTED_TEXT: &str = "Relay could not make the commit.";
/// C15.
pub const NOT_STAGED_TEXT: &str = "Relay could not change what is staged.";
/// C16.
pub const GIT_TOO_LONG_TEXT: &str = "git took too long, so Relay stopped.";
/// C17.
pub const LOCKED_TEXT: &str =
    "Another git command is using this repository. Try again in a moment.";
/// C18.
pub const NESTED_TEXT: &str =
    "Relay does not commit submodules or repositories inside this one. Commit them with git.";

/// How long one preview, stage or commit may take, from its first git call to its last.
pub const COMMIT_TIME: Duration = Duration::from_secs(60);
/// The most entries a listing may have.
pub const MAX_ENTRIES: usize = 2_000;
/// The most of the listing Relay reads.
pub const MAX_STATUS_LIST: usize = 2 * 1024 * 1024;
/// The longest message, after cleanup, in bytes.
pub const MAX_MESSAGE: usize = 64 * 1024;
/// How much of one file's staged content, and of its working-tree file, the secret check reads.
/// Every listed file is read so far, however many there are.
pub const SECRET_READ: usize = 64 * 1024;
/// How much of a staged file git calls binary is looked at for a NUL byte, as git itself does.
const BINARY_PROBE: usize = 8_000;
/// The most staged content one `git cat-file --batch` reads.
const BATCH: usize = 8 * 1024 * 1024;
/// How long the ref a commit updated may still be read once the operation's time ran out.
const READ_BACK: Duration = Duration::from_secs(5);
/// The owner's settings read before anything else, and no other: as `git config --get-regexp`
/// names them (section and key in lower case).
pub const OWNER_SETTINGS: &str = r"^(user\.(name|email)|commit\.gpgsign|core\.(autocrlf|eol|safecrlf|excludesfile|hookspath|attributesfile))$";
/// The owner's settings passed on as `-c` settings to every later call of an operation.
const PASSED_ON: [&str; 5] = [
    "core.autocrlf",
    "core.eol",
    "core.safecrlf",
    "core.excludesfile",
    "core.attributesfile",
];
/// The commit hooks git would run, in this order.
const HOOKS: [&str; 4] = [
    "pre-commit",
    "prepare-commit-msg",
    "commit-msg",
    "post-commit",
];
/// The most of the owner's settings, of a hooks path, of a remote listing and of the attributes
/// listing read.
const MAX_SMALL: usize = 256 * 1024;
/// The most of the line counts read: room for [`MAX_ENTRIES`] files with long paths.
const MAX_COUNTS: usize = 2 * 1024 * 1024;
/// Every name of a file that holds a secret, in lower case.
const SECRET_NAMES: [&str; 9] = [
    "id_rsa",
    "id_dsa",
    "id_ecdsa",
    "id_ed25519",
    "id_ecdsa_sk",
    "id_ed25519_sk",
    ".netrc",
    "_netrc",
    ".git-credentials",
];
/// Every ending of the name of a file that holds a secret, in lower case.
const SECRET_ENDINGS: [&str; 8] = [
    ".pem",
    ".key",
    ".p12",
    ".pfx",
    ".jks",
    ".keystore",
    ".ppk",
    ".kdbx",
];
/// The `.env.` files that hold examples, not secrets.
const ENV_EXAMPLES: [&str; 4] = [".env.example", ".env.sample", ".env.template", ".env.dist"];

/// Why a preview, a stage or a commit was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// S1.
    NotRepository,
    /// S6.
    NoGit,
    /// S11: the working copy's folder is no longer the copy Relay made.
    Moved,
    /// C3.
    Conflicts,
    /// C4.
    NoIdentity,
    /// C5.
    Signs,
    /// C6.
    Changed,
    /// C7.
    NothingStaged,
    /// C8.
    NoMessage,
    /// C9.
    MessageTooLong,
    /// C10.
    StagedSecret,
    /// C11.
    Secret,
    /// C12.
    Filtered,
    /// C13.
    TooMany,
    /// C14: git failed while the folder was read or the commit made.
    NotCommitted,
    /// C15.
    NotStaged,
    /// C16.
    TooLong,
    /// C17.
    Locked,
    /// C18: a gitlink is staged, or staging was asked of another repository inside this one.
    Nested,
}

impl Refusal {
    /// The engine's sentence for it.
    pub fn text(self) -> &'static str {
        match self {
            Refusal::NotRepository => NOT_A_REPOSITORY_TEXT,
            Refusal::NoGit => NO_GIT_TEXT,
            Refusal::Moved => COPY_MOVED_TEXT,
            Refusal::Conflicts => UNRESOLVED_TEXT,
            Refusal::NoIdentity => NO_IDENTITY_TEXT,
            Refusal::Signs => SIGNS_TEXT,
            Refusal::Changed => COMMIT_CHANGED_TEXT,
            Refusal::NothingStaged => NOTHING_STAGED_TEXT,
            Refusal::NoMessage => NO_MESSAGE_TEXT,
            Refusal::MessageTooLong => MESSAGE_TOO_LONG_TEXT,
            Refusal::StagedSecret => STAGED_SECRET_TEXT,
            Refusal::Secret => SECRET_TEXT,
            Refusal::Filtered => FILTERED_TEXT,
            Refusal::TooMany => TOO_MANY_TEXT,
            Refusal::NotCommitted => NOT_COMMITTED_TEXT,
            Refusal::NotStaged => NOT_STAGED_TEXT,
            Refusal::TooLong => GIT_TOO_LONG_TEXT,
            Refusal::Locked => LOCKED_TEXT,
            Refusal::Nested => NESTED_TEXT,
        }
    }
}

/// What is staged for a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Staged {
    Added,
    Modified,
    Deleted,
    Renamed,
}

/// What is not staged for a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Unstaged {
    Modified,
    Deleted,
    Untracked,
}

/// One path `git status` lists in the folder, staged or not.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CommitFile {
    /// Relative to the folder, `/` separators.
    pub path: String,
    /// A staged rename's old path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_path: Option<String>,
    /// What is staged for it; absent when nothing is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub staged: Option<Staged>,
    /// What is not staged; absent when nothing is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unstaged: Option<Unstaged>,
    /// Lines added and removed by what is staged; absent for a binary file and when nothing is
    /// staged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub added: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub removed: Option<u32>,
    /// Its name or content looks like a secret: Relay never stages or commits it. Sent only
    /// when true.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub secret: bool,
    /// git runs a filter for it (such as Git LFS): Relay does not stage it. Sent only when true.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub filtered: bool,
    /// An untracked folder git lists as `dir/`: another repository inside this one, which Relay
    /// never stages. Sent only when true.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub nested: bool,
}

/// The commit `HEAD` names.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CommitHead {
    /// The full id.
    pub commit: String,
    /// As `git rev-parse --short` gives it.
    pub short: String,
    /// Its first line, cut at 200 characters with "…".
    pub subject: String,
}

/// Author and committer of a commit, from the owner's git settings.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CommitIdentity {
    pub name: String,
    pub email: String,
}

/// What a commit of the folder would hold now, as `commit.preview` answers it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CommitPreview {
    /// The checked-out branch without `refs/heads/`; absent when `HEAD` is detached.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// The branch is the repository's default branch. Sent only when true.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub default_branch: bool,
    /// The commit `HEAD` names; absent when the branch has no commit yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<CommitHead>,
    pub identity: CommitIdentity,
    /// Every listed path, in git's order.
    pub files: Vec<CommitFile>,
    /// The unified diff of what is staged (`HEAD` to the index), at most 300 KB.
    pub diff: String,
    /// The diff was cut at 300 KB. Sent only when true.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub diff_cut: bool,
    /// The commit hooks git would run in this folder, which Relay does not run.
    pub hooks: Vec<String>,
    /// Opaque; `commit.stage` and `commit.apply` must give it back.
    pub fingerprint: String,
}

/// The commit `commit.apply` made.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Committed {
    pub commit: String,
    pub short: String,
    pub subject: String,
    /// The branch it is on; absent when `HEAD` was detached.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
}

/// The folder an operation works in.
#[derive(Clone, Copy, Debug)]
pub struct Folder<'a> {
    /// The thread's folder, resolved and checked now: its project's, or its working copy's.
    pub path: &'a Path,
    /// For a working copy, the folder of git's record of it, as kept when it was made: git runs
    /// in the copy only while its record is this one.
    pub record: Option<&'a Path>,
}

/// What [`preview`] answers.
pub fn preview(folder: &Folder<'_>, env: &Env) -> Result<CommitPreview, Refusal> {
    let (git, settings) = open(folder, env, Instant::now() + COMMIT_TIME)?;
    Ok(look(&git, &settings)?.preview)
}

/// Stages (`staged`) or unstages the listed `paths` (each a listed `path` or `oldPath`) when the
/// folder is still as the owner was shown it (`fingerprint`); then what [`preview`] answers.
/// Checks first, in this order, before anything is written: conflicts, identity, signing, the
/// fingerprint and the paths ([`Refusal::Changed`]), then for staging no other repository inside
/// this one ([`Refusal::Nested`]), no secret ([`Refusal::Secret`]) and no filtered file
/// ([`Refusal::Filtered`]). Unstaging is allowed for every listed path.
pub fn stage(
    folder: &Folder<'_>,
    paths: &[String],
    staged: bool,
    fingerprint: &str,
    env: &Env,
) -> Result<CommitPreview, Refusal> {
    let failed = |refusal| match refusal {
        Refusal::NotCommitted => Refusal::NotStaged,
        other => other,
    };
    let (git, settings) = open(folder, env, Instant::now() + COMMIT_TIME).map_err(failed)?;
    let looked = look(&git, &settings).map_err(failed)?;
    if looked.preview.fingerprint != fingerprint {
        return Err(Refusal::Changed);
    }
    // What git is told: to stage, each path; to unstage, `HEAD`'s entry for each.
    let mut chosen: Vec<Vec<u8>> = Vec::new();
    let mut entries: Vec<&CommitFile> = Vec::new();
    for asked in paths {
        // Every listed entry of the path counts: git lists one path twice when its deletion is
        // staged and its file is back as untracked, and staging the path stages that file.
        let mut matched = false;
        for (file, entry) in looked.preview.files.iter().zip(&looked.entries) {
            let line = if file.path == *asked {
                if staged {
                    Some(entry.path.clone())
                } else {
                    entry.unstaged_path()
                }
            } else if file.old_path.as_deref() == Some(asked.as_str()) {
                // A staged rename's old path is gone from the staging area already: staging it
                // has nothing to do, unstaging puts it back.
                (!staged).then(|| entry.unstaged_old()).flatten()
            } else {
                continue;
            };
            matched = true;
            entries.push(file);
            if let Some(line) = line.filter(|line| !chosen.contains(line)) {
                chosen.push(line);
            }
        }
        if !matched {
            return Err(Refusal::Changed);
        }
    }
    if staged {
        if entries.iter().any(|file| file.nested) {
            return Err(Refusal::Nested);
        }
        if entries.iter().any(|file| file.secret) {
            return Err(Refusal::Secret);
        }
        if entries.iter().any(|file| file.filtered) {
            return Err(Refusal::Filtered);
        }
    }
    if chosen.is_empty() {
        return Ok(looked.preview);
    }
    let mut input = Vec::new();
    for line in &chosen {
        input.extend_from_slice(line);
        input.push(0);
    }
    // `update-index` takes each path as the one index entry it names, never as the folder of
    // others (`git add`, `reset` and `rm` do): a listed file that is a folder now, another
    // repository included, has its deletion staged and nothing of what the folder holds. It
    // converts line endings as `git add` does. `--replace`: a file where the index has a folder,
    // or the other way round, takes the place of those entries, as with `git add`.
    let args: &[&str] = if staged {
        &[
            "update-index",
            "--add",
            "--remove",
            "--replace",
            "-z",
            "--stdin",
        ]
    } else {
        &["update-index", "-z", "--index-info"]
    };
    let args: Vec<OsString> = args.iter().map(OsString::from).collect();
    match git.run_with(&args, 64 * 1024, &[], Some(&input)) {
        Ran::Ended(0, _) => {}
        Ran::Late => return Err(Refusal::TooLong),
        _ => return Err(locked_or(&git, Refusal::NotStaged)),
    }
    Ok(look(&git, &settings).map_err(failed)?.preview)
}

/// Commits what is staged, with `message` cleaned up ([`clean_message`]), when the folder is
/// still as the owner was shown it (`fingerprint`). Checks first, before anything is written:
/// conflicts, identity, signing, gitlinks, the message, the fingerprint, something staged, no
/// staged secret. Then `write-tree`, `commit-tree` with the owner's identity and `update-ref`,
/// from the commit the owner saw, of the branch the owner was shown, or of `HEAD` when it was and
/// still is detached: a ref that moved meanwhile changes nothing ([`Refusal::Changed`]). The ref
/// is read afterwards: when it names the new commit, that is the answer, whatever `update-ref`'s
/// end. The staging area is not written.
pub fn apply(
    folder: &Folder<'_>,
    message: &str,
    fingerprint: &str,
    env: &Env,
) -> Result<Committed, Refusal> {
    apply_until(
        folder,
        message,
        fingerprint,
        env,
        Instant::now() + COMMIT_TIME,
    )
}

/// [`apply`] with `deadline` for the whole operation.
fn apply_until(
    folder: &Folder<'_>,
    message: &str,
    fingerprint: &str,
    env: &Env,
    deadline: Instant,
) -> Result<Committed, Refusal> {
    let (git, settings) = open(folder, env, deadline)?;
    let looked = look(&git, &settings)?;
    let message = clean_message(message);
    if message.is_empty() {
        return Err(Refusal::NoMessage);
    }
    if message.len() > MAX_MESSAGE {
        return Err(Refusal::MessageTooLong);
    }
    if looked.preview.fingerprint != fingerprint {
        return Err(Refusal::Changed);
    }
    let files = &looked.preview.files;
    if !files.iter().any(|file| file.staged.is_some()) {
        return Err(Refusal::NothingStaged);
    }
    if files
        .iter()
        .any(|file| file.staged.is_some() && file.secret)
    {
        return Err(Refusal::StagedSecret);
    }
    let failed = |ran: Ran| match ran {
        Ran::Late => Refusal::TooLong,
        _ => locked_or(&git, Refusal::NotCommitted),
    };
    let tree = match git.run(&["write-tree"], 256) {
        Ran::Ended(0, out) => full_id(&out).ok_or(Refusal::NotCommitted)?,
        other => return Err(failed(other)),
    };
    // What was just written is what the owner was shown: the staging area (and the files) did
    // not change between the check and `write-tree`.
    if status(&git)? != looked.status {
        return Err(Refusal::Changed);
    }
    let old = looked.preview.head.as_ref().map(|head| head.commit.clone());
    if let Some(old) = &old {
        let named = format!("{old}^{{tree}}");
        match git.run(&["rev-parse", "--verify", "--quiet", &named], 256) {
            Ran::Ended(0, out) if full_id(&out).as_deref() == Some(tree.as_str()) => {
                return Err(Refusal::NothingStaged);
            }
            Ran::Ended(0, _) => {}
            other => return Err(failed(other)),
        }
    }
    let identity = &looked.preview.identity;
    let name = OsStr::new(&identity.name);
    let email = OsStr::new(&identity.email);
    // The commit's author and committer, and the name the reflog lines of `update-ref` carry.
    let who = [
        ("GIT_AUTHOR_NAME", name),
        ("GIT_AUTHOR_EMAIL", email),
        ("GIT_COMMITTER_NAME", name),
        ("GIT_COMMITTER_EMAIL", email),
    ];
    let mut args: Vec<OsString> = vec!["commit-tree".into(), tree.into()];
    if let Some(old) = &old {
        args.push("-p".into());
        args.push(old.into());
    }
    // Never signed, whatever the repository's own configuration says.
    args.push("--no-gpg-sign".into());
    let commit = match git.run_with(&args, 256, &who, Some(message.as_bytes())) {
        Ran::Ended(0, out) => full_id(&out).ok_or(Refusal::NotCommitted)?,
        other => return Err(failed(other)),
    };
    let subject = cut_subject(message.lines().next().unwrap_or_default());
    let reflog = match &old {
        Some(_) => format!("commit: {subject}"),
        None => format!("commit (initial): {subject}"),
    };
    let expected = old.clone().unwrap_or_else(|| "0".repeat(commit.len()));
    let mut args: Vec<OsString> = vec!["update-ref".into(), "-m".into(), reflog.into()];
    let target = match &looked.target {
        // The branch the owner was shown, wherever `HEAD` points now; git still writes `HEAD`'s
        // reflog while `HEAD` points at it.
        Some(target) => target.clone(),
        None => {
            // Still detached: a `HEAD` that points at a branch now is not what was shown.
            match git.run(&["symbolic-ref", "-q", "HEAD"], 4096) {
                Ran::Ended(1, _) => {}
                Ran::Ended(0, _) => return Err(Refusal::Changed),
                other => return Err(failed(other)),
            }
            // `HEAD` itself, never a branch it might point at by now.
            args.push("--no-deref".into());
            "HEAD".to_owned()
        }
    };
    args.extend([
        OsString::from(&target),
        OsString::from(&commit),
        OsString::from(expected),
    ]);
    let updated = git.run_with(&args, 4096, &who, None);
    // What the ref names now decides, also when `update-ref` ended badly or late after it was
    // written.
    let after = git.until(Instant::now() + READ_BACK);
    // `None` when it could not be read; `Some(None)` when it does not exist.
    let now = match after.run(&["rev-parse", "--verify", "--quiet", &target], 256) {
        Ran::Ended(0, out) => full_id(&out).map(Some),
        Ran::Ended(1, _) => Some(None),
        _ => None,
    };
    match now {
        Some(Some(now)) if now == commit => {}
        Some(now) if now != old => return Err(Refusal::Changed),
        _ => {
            return Err(match updated {
                Ran::Late => Refusal::TooLong,
                _ => locked_or(&git, Refusal::NotCommitted),
            });
        }
    }
    let short = match after.run(&["rev-parse", "--short", &commit], 256) {
        Ran::Ended(0, out) => String::from_utf8_lossy(&out).trim().to_owned(),
        _ => commit.chars().take(7).collect(),
    };
    Ok(Committed {
        commit,
        short,
        subject,
        branch: looked.preview.branch,
    })
}

/// The message as git's `whitespace` cleanup leaves it: trailing spaces, tabs and carriage
/// returns cut from each line; leading and trailing empty lines dropped; a run of empty lines
/// made one; one newline at the end. Lines starting with `#` are kept. Empty when nothing is
/// left.
pub fn clean_message(message: &str) -> String {
    let mut out = String::new();
    let mut gap = false;
    for line in message.split('\n') {
        let line = line.trim_end_matches([' ', '\t', '\r']);
        if line.is_empty() {
            gap = !out.is_empty();
            continue;
        }
        if gap {
            out.push('\n');
            gap = false;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// A commit's subject: `line` cut at [`MAX_SUBJECT_CHARS`] characters with "…".
pub fn cut_subject(line: &str) -> String {
    if line.chars().count() <= MAX_SUBJECT_CHARS {
        return line.to_owned();
    }
    let mut cut: String = line.chars().take(MAX_SUBJECT_CHARS - 1).collect();
    cut.push('…');
    cut
}

/// Whether the last part of `path` names a file that holds a secret (any case): `.env` or
/// `.env.<anything>` but the example ones; a key or keystore by its ending; or a key, `.netrc`
/// or `.git-credentials` by its whole name.
pub fn is_secret_name(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path).to_lowercase();
    if name == ".env" || (name.starts_with(".env.") && !ENV_EXAMPLES.contains(&name.as_str())) {
        return true;
    }
    SECRET_NAMES.contains(&name.as_str())
        || SECRET_ENDINGS.iter().any(|ending| name.ends_with(ending))
}

/// Whether `bytes` hold a line with `-----BEGIN ` followed by `PRIVATE KEY-----` (any words
/// between).
pub fn holds_private_key(bytes: &[u8]) -> bool {
    const BEGIN: &[u8] = b"-----BEGIN ";
    const END: &[u8] = b"PRIVATE KEY-----";
    let mut from = 0;
    while let Some(at) = find(&bytes[from..], BEGIN) {
        let start = from + at + BEGIN.len();
        let end = bytes[start..]
            .iter()
            .position(|b| *b == b'\n')
            .map_or(bytes.len(), |n| start + n);
        if find(&bytes[start..end], END).is_some() {
            return true;
        }
        from = start;
    }
    false
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// Reads git's boolean as git does: no value, `true`, `yes`, `on` or a number other than 0 is
/// true. A value git could not read counts as true, so a commit is never made unsigned that the
/// owner's git would refuse or sign.
fn git_bool(value: Option<&str>) -> bool {
    let Some(value) = value else {
        return true;
    };
    let value = value.trim().to_ascii_lowercase();
    if value.is_empty() || matches!(value.as_str(), "false" | "no" | "off") {
        return false;
    }
    let digits = value.trim_end_matches(['k', 'm', 'g']);
    let digits = digits
        .strip_prefix(['-', '+'])
        .unwrap_or(digits)
        .trim_start_matches('0');
    !(digits.is_empty() && value.trim_start_matches(['-', '+']).starts_with('0'))
}

/// `GIT_LITERAL_PATHSPECS=1`, for every call that takes paths.
fn literal() -> (&'static str, &'static OsStr) {
    ("GIT_LITERAL_PATHSPECS", OsStr::new("1"))
}

/// The owner's settings ([`OWNER_SETTINGS`]): each key's last value, `None` for a key set
/// without one.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Settings(BTreeMap<String, Option<String>>);

impl Settings {
    /// From `git config -z --get-regexp`: `key\nvalue\0`, or `key\0` for a key with no value.
    fn parse(bytes: &[u8]) -> Settings {
        let mut out = BTreeMap::new();
        let mut entries: Vec<&[u8]> = bytes.split(|b| *b == 0).collect();
        entries.pop();
        for entry in entries {
            let entry = String::from_utf8_lossy(entry);
            match entry.split_once('\n') {
                Some((key, value)) => out.insert(key.to_owned(), Some(value.to_owned())),
                None => out.insert(entry.into_owned(), None),
            };
        }
        Settings(out)
    }

    fn get(&self, key: &str) -> Option<Option<&str>> {
        self.0.get(key).map(Option::as_deref)
    }

    /// A key set to text that is not empty.
    fn text(&self, key: &str) -> Option<&str> {
        self.get(key).flatten().filter(|value| !value.is_empty())
    }

    fn identity(&self) -> Option<CommitIdentity> {
        Some(CommitIdentity {
            name: self.text("user.name")?.to_owned(),
            email: self.text("user.email")?.to_owned(),
        })
    }

    fn signs(&self) -> bool {
        self.get("commit.gpgsign").is_some_and(git_bool)
    }

    fn passed_on(&self) -> Vec<(&str, Option<&str>)> {
        PASSED_ON
            .iter()
            .filter_map(|key| Some((*key, self.get(key)?)))
            .collect()
    }
}

/// git on the folder until `deadline`, with the owner's settings read first and those passed on
/// added: when the owner names no attributes file, git's default one ([`default_attributes`])
/// when it exists.
fn open(folder: &Folder<'_>, env: &Env, deadline: Instant) -> Result<(Git, Settings), Refusal> {
    let mut git = Git::open(folder.path, env, deadline).map_err(|refusal| match refusal {
        crate::worktrees::Refusal::NotRepository => Refusal::NotRepository,
        crate::worktrees::Refusal::NoGit => Refusal::NoGit,
        crate::worktrees::Refusal::TooLong => Refusal::TooLong,
        _ => Refusal::NotCommitted,
    })?;
    if folder
        .record
        .is_some_and(|record| !is_record(git.git_dir(), record))
    {
        return Err(Refusal::Moved);
    }
    let settings = owner_settings(&git)?;
    let mut passed = settings.passed_on();
    let default = default_attributes(git.env());
    if settings.get("core.attributesfile").is_none() {
        if let Some(default) = &default {
            passed.push(("core.attributesfile", Some(default.as_str())));
        }
    }
    git.add_settings(&passed);
    Ok((git, settings))
}

/// git's own place for the owner's attributes file when `core.attributesFile` is not set:
/// `$XDG_CONFIG_HOME/git/attributes`, or `$HOME/.config/git/attributes` without one; only when a
/// file is there.
fn default_attributes(env: &Env) -> Option<String> {
    let base = match env_get(env, "XDG_CONFIG_HOME").filter(|xdg| !xdg.is_empty()) {
        Some(xdg) => PathBuf::from(xdg),
        None => Path::new(env_get(env, "HOME").filter(|home| !home.is_empty())?).join(".config"),
    };
    let path = base.join("git").join("attributes");
    std::fs::metadata(&path)
        .ok()
        .filter(std::fs::Metadata::is_file)?;
    path.to_str().map(str::to_owned)
}

/// The owner's settings, read with the owner's own configuration ([`Git::owner_config`]).
fn owner_settings(git: &Git) -> Result<Settings, Refusal> {
    match git.owner_config(&["-z", "--get-regexp", OWNER_SETTINGS], MAX_SMALL) {
        Ran::Ended(0, out) => Ok(Settings::parse(&out)),
        // None of them is set.
        Ran::Ended(1, _) => Ok(Settings::default()),
        Ran::Late => Err(Refusal::TooLong),
        _ => Err(Refusal::NotCommitted),
    }
}

/// `refusal`, or [`Refusal::Locked`] when the staging area's lock is in the git folder now.
fn locked_or(git: &Git, refusal: Refusal) -> Refusal {
    if std::fs::symlink_metadata(git.git_dir().join("index.lock")).is_ok() {
        Refusal::Locked
    } else {
        refusal
    }
}

/// The commit `HEAD` names; `None` when the branch has no commit yet.
fn head_commit(git: &Git) -> Result<Option<String>, Refusal> {
    match git.run(&["rev-parse", "--verify", "--quiet", "HEAD^{commit}"], 256) {
        Ran::Ended(0, out) => full_id(&out).map(Some).ok_or(Refusal::NotCommitted),
        Ran::Ended(1, _) => Ok(None),
        Ran::Late => Err(Refusal::TooLong),
        _ => Err(Refusal::NotCommitted),
    }
}

/// The listing: `git status --porcelain=v2 -z`, every untracked file, no submodule, staged
/// renames found. Past [`MAX_STATUS_LIST`]: [`Refusal::TooMany`].
fn status(git: &Git) -> Result<Vec<u8>, Refusal> {
    match git.run(
        &[
            "status",
            "--porcelain=v2",
            "-z",
            "--untracked-files=all",
            "--ignore-submodules=all",
            "--renames",
        ],
        MAX_STATUS_LIST,
    ) {
        Ran::Ended(0, out) => Ok(out),
        Ran::Cut(_) => Err(Refusal::TooMany),
        Ran::Late => Err(Refusal::TooLong),
        _ => Err(Refusal::NotCommitted),
    }
}

/// One listed path as git named it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Entry {
    /// Its path's bytes.
    path: Vec<u8>,
    /// A staged rename's old path's bytes.
    old: Option<Vec<u8>>,
    /// The object id of its staged content, when it has a file's content staged.
    blob: Option<String>,
    /// The mode and object id `HEAD` has for it (for a staged rename, for its old path), all
    /// zeros when `HEAD` does not have it; `None` for an untracked file.
    head: Option<(String, String)>,
}

impl Entry {
    /// The line of `update-index --index-info` that puts its path back as `HEAD` has it: removed
    /// from the staging area when `HEAD` does not have it. `None` for an untracked file.
    fn unstaged_path(&self) -> Option<Vec<u8>> {
        let (mode, id) = self.head.as_ref()?;
        // What `HEAD` has is a rename's old path: its new one is not in `HEAD`.
        let mode = if self.old.is_some() { "0" } else { mode };
        Some(index_line(mode, id, &self.path))
    }

    /// The same for a staged rename's old path.
    fn unstaged_old(&self) -> Option<Vec<u8>> {
        let (mode, id) = self.head.as_ref()?;
        Some(index_line(mode, id, self.old.as_deref()?))
    }
}

/// `<mode> <id>\t<path>`; a mode of zeros removes the path.
fn index_line(mode: &str, id: &str, path: &[u8]) -> Vec<u8> {
    let mut line = format!("{mode} {id}\t").into_bytes();
    line.extend_from_slice(path);
    line
}

/// The listing read: its files, with what git named for each, and whether any is unmerged.
struct Listing {
    files: Vec<CommitFile>,
    entries: Vec<Entry>,
    unmerged: bool,
    /// Entries past [`MAX_ENTRIES`] were left out.
    more: bool,
}

/// Reads `git status --porcelain=v2 -z`: `1 XY sub mH mI mW hH hI path`, `2 XY sub mH mI mW hH
/// hI Xscore path` and its old path as the next field, `u XY …` for an unmerged path, `? path`.
fn parse_status(bytes: &[u8]) -> Listing {
    let mut listing = Listing {
        files: Vec::new(),
        entries: Vec::new(),
        unmerged: false,
        more: false,
    };
    let mut fields: Vec<&[u8]> = bytes.split(|b| *b == 0).collect();
    fields.pop();
    let mut fields = fields.into_iter();
    while let Some(field) = fields.next() {
        let (kind, words) = match field.first() {
            Some(b'1') => (b'1', 8),
            Some(b'2') => (b'2', 9),
            Some(b'?') => (b'?', 1),
            Some(b'u') => {
                listing.unmerged = true;
                continue;
            }
            _ => continue,
        };
        let mut parts = field.splitn(words + 1, |b| *b == b' ');
        let head: Vec<&[u8]> = parts.by_ref().take(words).collect();
        // With a path, every word before it is there.
        let Some(path) = parts.next() else {
            continue;
        };
        let old = if kind == b'2' { fields.next() } else { None };
        if listing.files.len() == MAX_ENTRIES {
            listing.more = true;
            continue;
        }
        let (staged, unstaged, blob, in_head) = if kind == b'?' {
            (None, Some(Unstaged::Untracked), None, None)
        } else {
            let xy = head.get(1).copied().unwrap_or_default();
            let (x, y) = (
                xy.first().copied().unwrap_or(b'.'),
                xy.get(1).copied().unwrap_or(b'.'),
            );
            let staged = match x {
                b'A' | b'C' => Some(Staged::Added),
                b'M' | b'T' => Some(Staged::Modified),
                b'D' => Some(Staged::Deleted),
                b'R' => Some(Staged::Renamed),
                _ => None,
            };
            let unstaged = match y {
                b'M' | b'T' => Some(Unstaged::Modified),
                b'D' => Some(Unstaged::Deleted),
                b'A' | b'R' | b'C' => Some(Unstaged::Untracked),
                _ => None,
            };
            let word = |at: usize| String::from_utf8_lossy(head[at]).into_owned();
            // Only what is staged: an entry with nothing staged carries `HEAD`'s own content.
            let blob = matches!(
                staged,
                Some(Staged::Added | Staged::Modified | Staged::Renamed)
            )
            .then(|| word(7))
            .filter(|_| head[4] != b"160000");
            // For a copy, what git names of `HEAD` is the file it was copied from.
            let mode = if x == b'C' { "0".to_owned() } else { word(3) };
            (staged, unstaged, blob, Some((mode, word(6))))
        };
        let renamed = staged == Some(Staged::Renamed);
        let old = old.filter(|_| renamed);
        // git lists another repository inside this one as an untracked folder.
        let nested = kind == b'?' && path.ends_with(b"/");
        listing.files.push(CommitFile {
            path: String::from_utf8_lossy(path).into_owned(),
            old_path: old.map(|old| String::from_utf8_lossy(old).into_owned()),
            staged,
            unstaged,
            added: None,
            removed: None,
            secret: false,
            filtered: false,
            nested,
        });
        listing.entries.push(Entry {
            path: path.to_vec(),
            old: old.map(<[u8]>::to_vec),
            blob,
            head: in_head,
        });
    }
    listing
}

/// What one look at the folder found.
struct Looked {
    preview: CommitPreview,
    /// What git named for each of `preview.files`.
    entries: Vec<Entry>,
    /// The listing as git printed it.
    status: Vec<u8>,
    /// The ref `HEAD` points at, in full (`refs/heads/<branch>`); `None` when it is detached.
    target: Option<String>,
}

/// Reads everything a preview answers, refusing in this order: an unmerged path
/// ([`Refusal::Conflicts`]), a listing too long ([`Refusal::TooMany`]), no identity
/// ([`Refusal::NoIdentity`]), signing ([`Refusal::Signs`]), a staged gitlink
/// ([`Refusal::Nested`]).
fn look(git: &Git, settings: &Settings) -> Result<Looked, Refusal> {
    let status = status(git)?;
    let listing = parse_status(&status);
    if listing.unmerged {
        return Err(Refusal::Conflicts);
    }
    if listing.more {
        return Err(Refusal::TooMany);
    }
    let identity = settings.identity().ok_or(Refusal::NoIdentity)?;
    if settings.signs() {
        return Err(Refusal::Signs);
    }
    if staged_gitlinks(git)? {
        return Err(Refusal::Nested);
    }
    let Listing {
        mut files, entries, ..
    } = listing;
    let head = match head_commit(git)? {
        Some(commit) => Some(head_of(git, commit)?),
        None => None,
    };
    let target = match git.run(&["symbolic-ref", "-q", "HEAD"], 4096) {
        Ran::Ended(0, out) => Some(String::from_utf8_lossy(&out).trim().to_owned()),
        Ran::Ended(1, _) => None,
        other => return Err(ran_refusal(other)),
    };
    // Without `refs/heads/`.
    let branch = target.as_deref().map(|target| {
        target
            .strip_prefix("refs/heads/")
            .unwrap_or(target)
            .to_owned()
    });
    let default_branch = match &branch {
        Some(branch) => is_default_branch(git, branch)?,
        None => false,
    };
    let counts = staged_counts(git)?;
    for file in &mut files {
        if let Some((added, removed)) = counts.get(&file.path).filter(|_| file.staged.is_some()) {
            file.added = *added;
            file.removed = *removed;
        }
    }
    let scanned = scan_blobs(git, &entries)?;
    let (mut diff, mut diff_cut) = staged_diff(git)?;
    // Staged content git calls binary only because an attribute says so (`-diff`, `binary`):
    // shown as text, with its counts.
    let mut as_text: Vec<&[u8]> = Vec::new();
    let mut shown: Vec<usize> = Vec::new();
    for (index, (file, entry)) in files.iter().zip(&entries).enumerate() {
        let binary = file.staged.is_some()
            && counts.get(&file.path) == Some(&(None, None))
            && entry
                .blob
                .as_ref()
                .and_then(|blob| scanned.get(blob))
                .is_some_and(|scan| scan.text);
        if binary {
            shown.push(index);
            as_text.push(&entry.path);
            as_text.extend(entry.old.as_deref());
        }
    }
    if !as_text.is_empty() {
        // git's line counts ignore `--text` for such a file: they are taken from the patch.
        let (patch, cut) = text_patch(git, &as_text)?;
        let counts = count_patch(&patch, cut);
        for index in &shown {
            if let Some((added, removed)) = counts.get(&files[*index].path) {
                files[*index].added = Some(*added);
                files[*index].removed = Some(*removed);
            }
        }
        if !diff_cut {
            let room = MAX_DIFF.saturating_sub(diff.len());
            let shown = &patch[..patch.len().min(room)];
            diff.push_str(&String::from_utf8_lossy(shown));
            diff_cut = cut || shown.len() < patch.len();
        }
    }
    let filtered = filtered(git, &entries)?;
    let secrets = secrets(&files, &entries, &scanned, git.folder());
    for (index, file) in files.iter_mut().enumerate() {
        file.filtered = filtered.contains(&index);
        file.secret = secrets.contains(&index);
    }
    let hooks = hooks(git, settings)?;
    let fingerprint = fingerprint(
        git.folder(),
        settings,
        head.as_ref(),
        branch.as_deref(),
        &status,
        &files,
        &entries,
        &hooks,
    );
    Ok(Looked {
        preview: CommitPreview {
            branch,
            default_branch,
            head,
            identity,
            files,
            diff,
            diff_cut,
            hooks,
            fingerprint,
        },
        entries,
        status,
        target,
    })
}

fn ran_refusal(ran: Ran) -> Refusal {
    match ran {
        Ran::Late => Refusal::TooLong,
        _ => Refusal::NotCommitted,
    }
}

/// `commit` with its short id and subject.
fn head_of(git: &Git, commit: String) -> Result<CommitHead, Refusal> {
    let short = match git.run(&["rev-parse", "--short", &commit], 256) {
        Ran::Ended(0, out) => String::from_utf8_lossy(&out).trim().to_owned(),
        other => return Err(ran_refusal(other)),
    };
    let subject = match git.run(&["cat-file", "commit", &commit], MAX_SMALL) {
        Ran::Ended(0, out) | Ran::Cut(out) => subject_of(&out),
        other => return Err(ran_refusal(other)),
    };
    Ok(CommitHead {
        commit,
        short,
        subject,
    })
}

/// Whether `branch` is the repository's default branch: the one some remote's `HEAD` points at;
/// when no remote has a `HEAD`, `main` or `master`.
fn is_default_branch(git: &Git, branch: &str) -> Result<bool, Refusal> {
    let out = match git.run(
        &[
            "for-each-ref",
            "--format=%(refname)%00%(symref)",
            "refs/remotes/",
        ],
        MAX_SMALL,
    ) {
        Ran::Ended(0, out) | Ran::Cut(out) => out,
        other => return Err(ran_refusal(other)),
    };
    let text = String::from_utf8_lossy(&out);
    let mut defaults = Vec::new();
    for line in text.lines() {
        let Some((name, target)) = line.split_once('\0') else {
            continue;
        };
        let Some(remote) = name
            .strip_prefix("refs/remotes/")
            .and_then(|rest| rest.strip_suffix("/HEAD"))
        else {
            continue;
        };
        if let Some(default) = target
            .strip_prefix("refs/remotes/")
            .and_then(|rest| rest.strip_prefix(remote))
            .and_then(|rest| rest.strip_prefix('/'))
        {
            defaults.push(default.to_owned());
        }
    }
    Ok(if defaults.is_empty() {
        matches!(branch, "main" | "master")
    } else {
        defaults.iter().any(|default| default == branch)
    })
}

/// The diff's shape, as Changes reads it: plain text, nothing outside git run for it,
/// submodules not entered, the usual prefixes; `HEAD` to the staging area, renames found.
const STAGED_DIFF: &[&str] = &[
    "diff",
    "--cached",
    "-M",
    "--no-color",
    "--no-ext-diff",
    "--no-textconv",
    "--ignore-submodules=all",
    "--src-prefix=a/",
    "--dst-prefix=b/",
];

/// Lines added and removed, by path; `None` for a binary file.
type Counts = HashMap<String, (Option<u32>, Option<u32>)>;

/// The most of paths one call names on its command line, each counted by [`arg_size`]: Windows
/// takes 32,767 UTF-16 code units for the whole command.
const MAX_ARGS: usize = if cfg!(windows) { 24_000 } else { 128 * 1024 };

/// What a path takes on the command line: its bytes and their end.
fn arg_size(path: &[u8]) -> usize {
    if cfg!(windows) {
        windows_arg_size(path)
    } else {
        path.len() + 1
    }
}

/// The most UTF-16 code units a path takes on a Windows command line: a space, two quotes, and an
/// escape for each quote and backslash in it.
fn windows_arg_size(path: &[u8]) -> usize {
    let text = String::from_utf8_lossy(path);
    let escaped = text.matches(['"', '\\']).count();
    text.encode_utf16().count() + escaped + 3
}

/// `paths` in groups of at most `most` in all, each path counted by `size_of`; one larger than that
/// is a group of its own.
fn path_groups<'a>(
    paths: &[&'a [u8]],
    most: usize,
    size_of: fn(&[u8]) -> usize,
) -> Vec<Vec<&'a [u8]>> {
    let mut groups: Vec<Vec<&[u8]>> = Vec::new();
    let mut size = 0;
    for path in paths {
        if groups.is_empty() || size + size_of(path) > most {
            groups.push(Vec::new());
            size = 0;
        }
        size += size_of(path);
        groups.last_mut().expect("a group").push(path);
    }
    groups
}

/// `args`, then `--` and `paths` when there are any.
fn with_paths(args: &[&str], paths: &[&[u8]]) -> Vec<OsString> {
    let mut out: Vec<OsString> = args.iter().map(OsString::from).collect();
    if !paths.is_empty() {
        out.push("--".into());
        out.extend(paths.iter().map(|path| native_path(path).into_os_string()));
    }
    out
}

/// Lines added and removed by what is staged, by path.
fn staged_counts(git: &Git) -> Result<Counts, Refusal> {
    let args: Vec<&str> = STAGED_DIFF
        .iter()
        .chain(&["--numstat", "-z"])
        .copied()
        .collect();
    match git.run(&args, MAX_COUNTS) {
        Ran::Ended(0, out) | Ran::Cut(out) => Ok(parse_numstat(&out)),
        other => Err(ran_refusal(other)),
    }
}

/// The diff of what is staged, at most [`MAX_DIFF`], and whether it was cut.
fn staged_diff(git: &Git) -> Result<(String, bool), Refusal> {
    match git.run(STAGED_DIFF, MAX_DIFF) {
        Ran::Ended(0, out) => Ok((String::from_utf8_lossy(&out).into_owned(), false)),
        Ran::Cut(out) => Ok((String::from_utf8_lossy(&out).into_owned(), true)),
        other => Err(ran_refusal(other)),
    }
}

/// The most of the text diff of the files git calls binary by an attribute read, for their counts.
const MAX_TEXT_PATCH: usize = 16 * 1024 * 1024;

/// The diff of what is staged for `paths` only, read as text (`--text`) whatever their attributes
/// say, at most [`MAX_TEXT_PATCH`] in all, and whether it was cut. Files git could not give it for
/// are left out: they are listed without lines.
fn text_patch(git: &Git, paths: &[&[u8]]) -> Result<(Vec<u8>, bool), Refusal> {
    let args: Vec<&str> = STAGED_DIFF.iter().chain(&["--text"]).copied().collect();
    let mut patch: Vec<u8> = Vec::new();
    for group in path_groups(paths, MAX_ARGS, arg_size) {
        let left = MAX_TEXT_PATCH.saturating_sub(patch.len());
        if left == 0 {
            return Ok((patch, true));
        }
        match git.run_with(&with_paths(&args, &group), left, &[literal()], None) {
            Ran::Ended(0, out) => patch.extend(out),
            Ran::Cut(out) => {
                patch.extend(out);
                return Ok((patch, true));
            }
            Ran::Late => return Err(Refusal::TooLong),
            _ => {}
        }
    }
    Ok((patch, false))
}

/// Lines added and removed in each file of a unified diff, by its new path (`+++ b/<path>`, as git
/// writes and quotes it), counted hunk by hunk from their headers' lengths. A file the diff ends
/// in when it was `cut` is left out.
fn count_patch(patch: &[u8], cut: bool) -> HashMap<String, (u32, u32)> {
    let mut counts = HashMap::new();
    let mut current: Option<(String, u32, u32)> = None;
    // Lines of the hunk still to come: old side, new side.
    let mut left = (0u32, 0u32);
    for line in patch.split(|b| *b == b'\n') {
        if left != (0, 0) {
            match line.first() {
                Some(b'+') => left.1 = left.1.saturating_sub(1),
                Some(b'-') => left.0 = left.0.saturating_sub(1),
                Some(b'\\') => continue,
                _ => {
                    left.0 = left.0.saturating_sub(1);
                    left.1 = left.1.saturating_sub(1);
                }
            }
            if let Some((_, added, removed)) = &mut current {
                match line.first() {
                    Some(b'+') => *added += 1,
                    Some(b'-') => *removed += 1,
                    _ => {}
                }
            }
            continue;
        }
        if line.starts_with(b"diff --git ") {
            if let Some((path, added, removed)) = current.take() {
                counts.insert(path, (added, removed));
            }
        } else if let Some(name) = line.strip_prefix(b"+++ ") {
            // git ends a name that has a space in it with a TAB.
            let name = name.strip_suffix(b"\t").unwrap_or(name);
            current = git_unquote(name)
                .and_then(|name| name.strip_prefix("b/").map(str::to_owned))
                .map(|path| (path, 0, 0));
        } else if let Some(header) = line.strip_prefix(b"@@ -") {
            left = hunk_lengths(header).unwrap_or((0, 0));
        }
    }
    if let Some((path, added, removed)) = current.filter(|_| !cut) {
        counts.insert(path, (added, removed));
    }
    counts
}

/// The old and new lengths of a hunk from its header after `@@ -`: `a[,b] +c[,d] @@…`, a length
/// left out being 1.
fn hunk_lengths(header: &[u8]) -> Option<(u32, u32)> {
    let text = std::str::from_utf8(header.split(|b| *b == b'@').next()?).ok()?;
    let mut sides = text.split_whitespace();
    let length = |side: &str| -> Option<u32> {
        match side.split_once(',') {
            Some((_, length)) => length.parse().ok(),
            None => side.parse::<u32>().ok().map(|_| 1),
        }
    };
    let old = length(sides.next()?)?;
    let new = length(sides.next()?.strip_prefix('+')?)?;
    Some((old, new))
}

/// A name as git writes it in a diff: as it is, or in double quotes with C escapes (`\\`, `\"`,
/// `\t`, `\n`, … and `\ooo` octal bytes).
fn git_unquote(name: &[u8]) -> Option<String> {
    let Some(inner) = name
        .strip_prefix(b"\"")
        .and_then(|rest| rest.strip_suffix(b"\""))
    else {
        return String::from_utf8(name.to_vec()).ok();
    };
    let mut out = Vec::new();
    let mut bytes = inner.iter().copied();
    while let Some(b) = bytes.next() {
        if b != b'\\' {
            out.push(b);
            continue;
        }
        let escaped = bytes.next()?;
        out.push(match escaped {
            b'a' => 7,
            b'b' => 8,
            b't' => b'\t',
            b'n' => b'\n',
            b'v' => 11,
            b'f' => 12,
            b'r' => b'\r',
            b'0'..=b'7' => {
                let mut value = u32::from(escaped - b'0');
                for _ in 0..2 {
                    let digit = bytes.next()?;
                    if !(b'0'..=b'7').contains(&digit) {
                        return None;
                    }
                    value = value * 8 + u32::from(digit - b'0');
                }
                u8::try_from(value).ok()?
            }
            other => other,
        });
    }
    String::from_utf8(out).ok()
}

/// Whether the staging area differs from `HEAD` (or, before the first commit, from nothing) in
/// any gitlink (mode 160000 on either side), which the listing and the diff do not show: `git
/// diff --cached --raw` with every submodule seen. A listing longer than Relay reads:
/// [`Refusal::TooMany`].
fn staged_gitlinks(git: &Git) -> Result<bool, Refusal> {
    let out = match git.run(
        &[
            "diff",
            "--cached",
            "--raw",
            "-z",
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
            "--ignore-submodules=none",
        ],
        MAX_COUNTS,
    ) {
        Ran::Ended(0, out) => out,
        Ran::Cut(_) => return Err(Refusal::TooMany),
        other => return Err(ran_refusal(other)),
    };
    // Each change: `:<old mode> <new mode> <old id> <new id> <status>` and its path, NUL-ended.
    Ok(out
        .split(|b| *b == 0)
        .filter_map(|field| field.strip_prefix(b":"))
        .any(|header| {
            header
                .split(|b| *b == b' ')
                .take(2)
                .any(|mode| mode == b"160000")
        }))
}

/// The indexes of the entries git runs a filter for: `git check-attr -z --stdin filter` gives
/// them any value but `unspecified` and `unset`.
fn filtered(git: &Git, entries: &[Entry]) -> Result<HashSet<usize>, Refusal> {
    if entries.is_empty() {
        return Ok(HashSet::new());
    }
    let mut input = Vec::new();
    for entry in entries {
        input.extend_from_slice(&entry.path);
        input.push(0);
    }
    let args: Vec<OsString> = ["check-attr", "-z", "--stdin", "filter"]
        .iter()
        .map(OsString::from)
        .collect();
    let out = match git.run_with(&args, MAX_STATUS_LIST, &[literal()], Some(&input)) {
        Ran::Ended(0, out) => out,
        other => return Err(ran_refusal(other)),
    };
    let by_path: HashMap<&[u8], usize> = entries
        .iter()
        .enumerate()
        .map(|(index, entry)| (entry.path.as_slice(), index))
        .collect();
    let fields: Vec<&[u8]> = out.split(|b| *b == 0).collect();
    let mut found = HashSet::new();
    for triple in fields.chunks_exact(3) {
        let (path, value) = (triple[0], triple[2]);
        if value == b"unspecified" || value == b"unset" {
            continue;
        }
        if let Some(index) = by_path.get(path) {
            found.insert(*index);
        }
    }
    Ok(found)
}

/// Whether staging or committing `file` would put content of it into the repository: something
/// other than its deletion is staged or not staged. A file whose only change is its deletion
/// takes content out, so a secret's name alone does not stop it.
fn carries_content(file: &CommitFile) -> bool {
    matches!(
        file.staged,
        Some(Staged::Added | Staged::Modified | Staged::Renamed)
    ) || matches!(
        file.unstaged,
        Some(Unstaged::Modified | Unstaged::Untracked)
    )
}

/// What the start of one staged blob holds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Scanned {
    /// A private key's first line, in its first [`SECRET_READ`] ([`holds_private_key`]).
    key: bool,
    /// No NUL byte in its first [`BINARY_PROBE`]: text, as git itself tells.
    text: bool,
}

impl Scanned {
    fn of(bytes: &[u8]) -> Scanned {
        Scanned {
            key: holds_private_key(bytes),
            text: !bytes[..bytes.len().min(BINARY_PROBE)].contains(&0),
        }
    }
}

/// The indexes of the files that look like they hold a secret: by the name of their path or, for
/// a staged rename, of their old path ([`is_secret_name`]), unless their only change is their
/// deletion ([`carries_content`]); or by content ([`holds_private_key`]): the first
/// [`SECRET_READ`] of their staged content (`scanned`), or of their working-tree file in `folder`,
/// read only as a regular file. Every listed file is checked.
fn secrets(
    files: &[CommitFile],
    entries: &[Entry],
    scanned: &HashMap<String, Scanned>,
    folder: &Path,
) -> HashSet<usize> {
    let mut found = HashSet::new();
    for (index, (file, entry)) in files.iter().zip(entries).enumerate() {
        let named = std::iter::once(file.path.as_str())
            .chain(file.old_path.as_deref())
            .any(is_secret_name);
        if named && carries_content(file) {
            found.insert(index);
            continue;
        }
        let staged = entry
            .blob
            .as_ref()
            .and_then(|blob| scanned.get(blob))
            .is_some_and(|scan| scan.key);
        if staged
            || read_regular(&folder.join(native_path(&entry.path)))
                .is_some_and(|bytes| holds_private_key(&bytes))
        {
            found.insert(index);
        }
    }
    found
}

/// The start of every staged blob of `entries`, by id ([`Scanned`]): the first [`SECRET_READ`] of
/// each, the ones that fit whole read by `git cat-file --batch` at most [`BATCH`] at a time, each
/// larger one by a `git cat-file blob` of its own, cut. A blob git does not have is left out.
fn scan_blobs(git: &Git, entries: &[Entry]) -> Result<HashMap<String, Scanned>, Refusal> {
    let mut ids: Vec<&str> = entries
        .iter()
        .filter_map(|entry| entry.blob.as_deref())
        .collect();
    ids.sort_unstable();
    ids.dedup();
    let sizes = blob_sizes(git, &ids)?;
    let mut scanned = HashMap::new();
    let mut batch: Vec<(&str, u64)> = Vec::new();
    let mut batched = 0;
    for id in ids {
        let Some(size) = sizes.get(id).copied() else {
            continue;
        };
        if size as usize > SECRET_READ {
            match git.run(&["cat-file", "blob", id], SECRET_READ) {
                Ran::Ended(0, out) | Ran::Cut(out) => {
                    scanned.insert(id.to_owned(), Scanned::of(&out));
                }
                Ran::Late => return Err(Refusal::TooLong),
                _ => {}
            }
            continue;
        }
        if batched + size as usize > BATCH {
            read_batch(git, &batch, &mut scanned)?;
            batch.clear();
            batched = 0;
        }
        batch.push((id, size));
        batched += size as usize;
    }
    read_batch(git, &batch, &mut scanned)?;
    Ok(scanned)
}

/// The size of each of the blobs `ids`, by id (`git cat-file --batch-check`); one git does not
/// have is left out.
fn blob_sizes(git: &Git, ids: &[&str]) -> Result<HashMap<String, u64>, Refusal> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let input: String = ids.iter().map(|id| format!("{id}\n")).collect();
    let args = [OsString::from("cat-file"), OsString::from("--batch-check")];
    let out = match git.run_with(&args, MAX_STATUS_LIST, &[], Some(input.as_bytes())) {
        Ran::Ended(0, out) => out,
        other => return Err(ran_refusal(other)),
    };
    let mut sizes = HashMap::new();
    for line in String::from_utf8_lossy(&out).lines() {
        let mut words = line.split(' ');
        if let (Some(id), Some("blob"), Some(size)) = (words.next(), words.next(), words.next()) {
            if let Ok(size) = size.parse::<u64>() {
                sizes.insert(id.to_owned(), size);
            }
        }
    }
    Ok(sizes)
}

/// Reads the blobs `batch` (id, size), each whole, in one `git cat-file --batch`, into `scanned`.
fn read_batch(
    git: &Git,
    batch: &[(&str, u64)],
    scanned: &mut HashMap<String, Scanned>,
) -> Result<(), Refusal> {
    if batch.is_empty() {
        return Ok(());
    }
    let input: String = batch.iter().map(|(id, _)| format!("{id}\n")).collect();
    let cap = batch
        .iter()
        .map(|(id, size)| *size as usize + id.len() + 32)
        .sum::<usize>();
    let args = [OsString::from("cat-file"), OsString::from("--batch")];
    let out = match git.run_with(&args, cap, &[], Some(input.as_bytes())) {
        Ran::Ended(0, out) | Ran::Cut(out) => out,
        other => return Err(ran_refusal(other)),
    };
    // Each object: `<id> <type> <size>\n<content>\n`; one git does not have: `<id> missing\n`.
    let mut at = 0;
    while at < out.len() {
        let Some(end) = out[at..].iter().position(|b| *b == b'\n') else {
            break;
        };
        let header = String::from_utf8_lossy(&out[at..at + end]).into_owned();
        at += end + 1;
        let mut words = header.split(' ');
        let (Some(id), Some(_), Some(size)) = (words.next(), words.next(), words.next()) else {
            continue;
        };
        let Ok(size) = size.parse::<usize>() else {
            continue;
        };
        let content = &out[at..(at + size).min(out.len())];
        scanned.insert(id.to_owned(), Scanned::of(content));
        at += size + 1;
    }
    Ok(())
}

/// The first [`SECRET_READ`] bytes of the regular file at `path`, never through a link.
fn read_regular(path: &Path) -> Option<Vec<u8>> {
    if !std::fs::symlink_metadata(path).ok()?.is_file() {
        return None;
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC);
    }
    let file = options.open(path).ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(SECRET_READ as u64).read_to_end(&mut bytes).ok()?;
    Some(bytes)
}

/// The commit hooks git would run in the folder ([`HOOKS`], in order): a regular file of that
/// name in the owner's `core.hooksPath` (a relative one taken from the folder, `~/` from `HOME`)
/// or, when it is not set, in `git rev-parse --git-path hooks`; on Unix, an executable one.
fn hooks(git: &Git, settings: &Settings) -> Result<Vec<String>, Refusal> {
    let dir = match settings.text("core.hookspath") {
        Some(path) => match (path.strip_prefix("~/"), env_get(git.env(), "HOME")) {
            (Some(rest), Some(home)) => Path::new(home).join(rest),
            _ => git.folder().join(path),
        },
        None => {
            // Without the guards: the one that turns hooks off would be the answer.
            let args = [
                OsString::from("rev-parse"),
                OsString::from("--git-path"),
                OsString::from("hooks"),
            ];
            match git.run_plain(&args, MAX_SMALL, git.env()) {
                Ran::Ended(0, out) => git.folder().join(native_path(
                    String::from_utf8_lossy(&out).trim_end().as_bytes(),
                )),
                other => return Err(ran_refusal(other)),
            }
        }
    };
    Ok(HOOKS
        .iter()
        .filter(|name| is_hook(&dir.join(name)))
        .map(|name| (*name).to_owned())
        .collect())
}

/// Whether git would run the file at `path` as a hook: a regular file (a link to one
/// included); on Unix, executable.
fn is_hook(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.is_file() && meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        meta.is_file()
    }
}

/// A hash that changes whenever the owner's settings, `HEAD`, the branch, the listing (which
/// holds the staged content's object ids), the size and time of change of a listed path's
/// working-tree file (read without following a link), the marks or the hooks do.
#[allow(clippy::too_many_arguments)]
fn fingerprint(
    folder: &Path,
    settings: &Settings,
    head: Option<&CommitHead>,
    branch: Option<&str>,
    status: &[u8],
    files: &[CommitFile],
    entries: &[Entry],
    hooks: &[String],
) -> String {
    let mut hash = Sha256::new();
    for (key, value) in &settings.0 {
        hash.update(key.as_bytes());
        match value {
            Some(value) => {
                hash.update(b"=");
                hash.update(value.as_bytes());
            }
            None => hash.update(b"-"),
        }
        hash.update([0]);
    }
    hash.update([1]);
    hash.update(head.map(|head| head.commit.as_str()).unwrap_or_default());
    hash.update([0]);
    match branch {
        Some(branch) => {
            hash.update(b"b:");
            hash.update(branch.as_bytes());
        }
        None => hash.update(b"detached"),
    }
    hash.update([1]);
    hash.update(status);
    hash.update([1]);
    for (file, entry) in files.iter().zip(entries) {
        for path in std::iter::once(&entry.path).chain(&entry.old) {
            match std::fs::symlink_metadata(folder.join(native_path(path))) {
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
            hash.update([0]);
        }
        hash.update([u8::from(file.secret), u8::from(file.filtered)]);
    }
    hash.update([1]);
    for hook in hooks {
        hash.update(hook.as_bytes());
        hash.update([0]);
    }
    hash.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_is_cleaned_up_as_git_s_whitespace_mode_does() {
        assert_eq!(clean_message("Subject"), "Subject\n");
        assert_eq!(
            clean_message("\n\n  \nSubject  \t\r\n\n\n\nBody line \n# kept\n\n\n"),
            "Subject\n\nBody line\n# kept\n"
        );
        assert_eq!(
            clean_message("a\r\n\r\n\r\nb\r\n"),
            "a\n\nb\n",
            "carriage returns are cut and empty lines made one"
        );
        assert_eq!(
            clean_message("  leading spaces kept"),
            "  leading spaces kept\n"
        );
        assert_eq!(clean_message("#only a comment"), "#only a comment\n");
        assert_eq!(clean_message(""), "");
        assert_eq!(clean_message(" \n\t\n\r\n  "), "");
    }

    #[test]
    fn a_subject_is_cut_at_200_characters() {
        assert_eq!(cut_subject("Short"), "Short");
        let exact = "é".repeat(200);
        assert_eq!(cut_subject(&exact), exact);
        let cut = cut_subject(&"é".repeat(201));
        assert_eq!(cut.chars().count(), 200);
        assert!(cut.ends_with('…'));
    }

    #[test]
    fn secret_names_are_seen_in_any_case_and_examples_are_not() {
        for path in [
            ".env",
            "app/.ENV",
            ".env.local",
            "config/.env.production",
            "certs/server.pem",
            "a/b/Private.KEY",
            "store.p12",
            "store.pfx",
            "release.jks",
            "android.keystore",
            "putty.ppk",
            "vault.kdbx",
            "id_rsa",
            "home/.ssh/id_ed25519",
            "id_dsa",
            "id_ecdsa",
            "id_ecdsa_sk",
            "id_ed25519_sk",
            ".netrc",
            "_netrc",
            ".git-credentials",
        ] {
            assert!(is_secret_name(path), "{path}");
        }
        for path in [
            ".env.example",
            "app/.env.sample",
            ".env.template",
            ".env.DIST",
            "id_rsa.pub",
            "environment.rs",
            "keys.txt",
            "my.env",
            "pem",
        ] {
            assert!(!is_secret_name(path), "{path}");
        }
    }

    #[test]
    fn a_private_key_line_is_found_with_any_words_between() {
        assert!(holds_private_key(b"-----BEGIN PRIVATE KEY-----\nabc"));
        assert!(holds_private_key(
            b"x\n-----BEGIN OPENSSH PRIVATE KEY-----\n"
        ));
        assert!(holds_private_key(
            b"key = \"-----BEGIN RSA PRIVATE KEY-----\\nMII\""
        ));
        assert!(!holds_private_key(b"-----BEGIN PUBLIC KEY-----\n"));
        assert!(!holds_private_key(
            b"-----BEGIN CERTIFICATE-----\nPRIVATE KEY-----\n"
        ));
        assert!(!holds_private_key(b"-----BEGIN"));
        assert!(!holds_private_key(b""));
    }

    #[test]
    fn booleans_are_read_as_git_reads_them() {
        for value in [
            None,
            Some("true"),
            Some("YES"),
            Some("on"),
            Some("1"),
            Some("2k"),
            Some("x"),
        ] {
            assert!(git_bool(value), "{value:?}");
        }
        for value in [
            Some("false"),
            Some("No"),
            Some("off"),
            Some("0"),
            Some("00"),
            Some(""),
        ] {
            assert!(!git_bool(value), "{value:?}");
        }
    }

    #[test]
    fn settings_keep_the_last_value_and_keys_without_one() {
        let settings = Settings::parse(
            b"user.name\nFirst\0user.name\nSecond Name\0user.email\na@b.c\0commit.gpgsign\0core.autocrlf\ninput\0",
        );
        let identity = settings.identity().unwrap();
        assert_eq!(identity.name, "Second Name");
        assert_eq!(identity.email, "a@b.c");
        assert!(settings.signs());
        assert_eq!(settings.passed_on(), vec![("core.autocrlf", Some("input"))]);
        assert!(
            Settings::parse(b"user.name\nx\0user.email\n\0")
                .identity()
                .is_none()
        );
        assert!(!Settings::default().signs());
    }

    #[test]
    fn the_listing_reads_every_kind_of_entry() {
        let zero = "0".repeat(40);
        let blob = "a".repeat(40);
        let out = format!(
            "1 A. N... 000000 100644 100644 {zero} {blob} new file.txt\0\
             1 MM N... 100644 100644 100644 {blob} {blob} both\0\
             1 D. N... 100644 000000 000000 {blob} {zero} gone\0\
             2 R. N... 100644 100644 100644 {blob} {blob} R100 to\0from\0\
             1 .D N... 100644 100644 000000 {blob} {blob} deleted\0\
             1 .A N... 000000 000000 100644 {zero} {zero} intent\0\
             ? untracked\0"
        );
        let listing = parse_status(out.as_bytes());
        assert!(!listing.unmerged && !listing.more);
        type Row<'a> = (&'a str, Option<&'a str>, Option<Staged>, Option<Unstaged>);
        let shown: Vec<Row<'_>> = listing
            .files
            .iter()
            .map(|f| (f.path.as_str(), f.old_path.as_deref(), f.staged, f.unstaged))
            .collect();
        assert_eq!(
            shown,
            vec![
                ("new file.txt", None, Some(Staged::Added), None),
                (
                    "both",
                    None,
                    Some(Staged::Modified),
                    Some(Unstaged::Modified)
                ),
                ("gone", None, Some(Staged::Deleted), None),
                ("to", Some("from"), Some(Staged::Renamed), None),
                ("deleted", None, None, Some(Unstaged::Deleted)),
                ("intent", None, None, Some(Unstaged::Untracked)),
                ("untracked", None, None, Some(Unstaged::Untracked)),
            ]
        );
        assert_eq!(listing.entries[0].blob.as_deref(), Some(blob.as_str()));
        assert_eq!(listing.entries[2].blob, None);
        assert_eq!(listing.entries[3].old.as_deref(), Some(&b"from"[..]));
        assert_eq!(listing.entries[6].blob, None);

        let conflicted = parse_status(
            format!("u UU N... 100644 100644 100644 100644 {blob} {blob} {blob} c\0").as_bytes(),
        );
        assert!(conflicted.unmerged);

        let many: String = (0..=MAX_ENTRIES).map(|i| format!("? f{i}\0")).collect();
        let listing = parse_status(many.as_bytes());
        assert!(listing.more);
        assert_eq!(listing.files.len(), MAX_ENTRIES);
    }

    /// A commit's `update-ref` that writes the ref and then runs past the operation's time.
    #[cfg(unix)]
    #[test]
    fn a_commit_update_ref_wrote_is_answered_even_when_it_ran_late() {
        use std::os::unix::fs::PermissionsExt;
        use std::process::Command;

        let process: Env = std::env::vars().collect();
        let real = crate::delegate::find_executable(&process, "git").expect("git is installed");
        let root = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(root.path()).unwrap();
        let git = |dir: &Path, args: &[&str]| {
            let done = Command::new(&real)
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
            assert!(done.status.success(), "git {args:?}");
            String::from_utf8_lossy(&done.stdout).trim().to_owned()
        };
        let folder = root.join("repo");
        std::fs::create_dir_all(&folder).unwrap();
        git(&folder, &["init", "-q"]);
        std::fs::write(folder.join("a.txt"), "one\n").unwrap();
        git(&folder, &["add", "-A"]);
        git(&folder, &["commit", "-q", "-m", "One"]);
        std::fs::write(folder.join("a.txt"), "two\n").unwrap();
        git(&folder, &["add", "-A"]);
        let home = root.join("home");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(
            home.join(".gitconfig"),
            "[user]\n\tname = Late Owner\n\temail = late@example.com\n",
        )
        .unwrap();
        let bin = root.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let script = bin.join("git");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\ncase \" $* \" in *\" update-ref \"*) '{0}' \"$@\"; sleep 30;; esac\n\
                 exec '{0}' \"$@\"\n",
                real.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut env = process.clone();
        env.insert("HOME".to_owned(), home.display().to_string());
        env.insert(
            "XDG_CONFIG_HOME".to_owned(),
            root.join("xdg").display().to_string(),
        );
        env.insert(
            "PATH".to_owned(),
            format!(
                "{}:{}",
                bin.display(),
                env_get(&process, "PATH").unwrap_or_default()
            ),
        );
        let at = Folder {
            path: &folder,
            record: None,
        };
        let shown = preview(&at, &env).unwrap();
        let started = Instant::now();
        let made = apply_until(
            &at,
            "Late",
            &shown.fingerprint,
            &env,
            Instant::now() + Duration::from_secs(3),
        )
        .unwrap();
        assert!(started.elapsed() >= Duration::from_secs(2));
        assert_eq!(git(&folder, &["rev-parse", "HEAD"]), made.commit);
        assert_eq!(made.subject, "Late");
        assert_eq!(made.branch.as_deref(), Some("main"));
    }

    #[test]
    fn paths_are_grouped_to_fit_on_one_command_line() {
        let paths: [&[u8]; 4] = [b"aaaa", b"bbbb", b"cc", b"dddddddddddd"];
        assert_eq!(
            path_groups(&paths, 10, |path| path.len() + 1),
            [vec![paths[0], paths[1]], vec![paths[2]], vec![paths[3]]]
        );
        // What Windows counts: UTF-16 code units, with a space, two quotes and escapes.
        assert_eq!(windows_arg_size(b"a b.txt"), 10);
        assert_eq!(windows_arg_size("çay😀".as_bytes()), 8);
        assert_eq!(windows_arg_size(br#"q"\"#), 8);
        let long = vec![b'x'; 200];
        let many: Vec<&[u8]> = vec![&long; 2_000];
        let groups = path_groups(&many, 24_000, windows_arg_size);
        assert_eq!(groups.iter().map(Vec::len).sum::<usize>(), 2_000);
        assert!(groups.iter().all(|group| group.len() * 203 <= 24_000));
    }

    #[test]
    fn a_patch_s_lines_are_counted_by_file_and_quoted_names_read() {
        let patch = b"diff --git a/a.txt b/a.txt\n\
index 1..2 100644\n\
--- a/a.txt\n\
+++ b/a.txt\n\
@@ -1,3 +1,3 @@\n\
 a\n\
--- not a header\n\
+++ not a header either\n\
 c\n\
diff --git \"a/t\\tb\" \"b/t\\tb\"\n\
--- /dev/null\n\
+++ \"b/t\\tb\\303\\251\"\n\
@@ -0,0 +1 @@\n\
+new\n\
\\ No newline at end of file\n";
        // git ends a name with a space in it with a TAB, quoted or not.
        let spaced = b"--- a/my file\t\n+++ b/my file\t\n@@ -0,0 +1 @@\n+x\n\
diff --git x y\n+++ \"b/\\303\\251 e\"\t\n@@ -0,0 +1 @@\n+x\n";
        let counts = count_patch(spaced, false);
        assert_eq!((counts["my file"], counts["é e"]), ((1, 0), (1, 0)));

        let counts = count_patch(patch, false);
        assert_eq!(counts["a.txt"], (1, 1));
        assert_eq!(counts["t\tbé"], (1, 0));
        assert_eq!(counts.len(), 2);
        // The file a cut diff ends in is not counted.
        let counts = count_patch(patch, true);
        assert_eq!(counts.len(), 1);
        assert_eq!(hunk_lengths(b"12 +7,0 @@ fn x"), Some((1, 0)));
        assert_eq!(git_unquote(b"plain name"), Some("plain name".to_owned()));
        assert_eq!(git_unquote(b"\"q\\\"\\\\\""), Some("q\"\\".to_owned()));
    }
}
