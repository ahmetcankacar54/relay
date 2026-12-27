//! A local commit from the Changes panel, as the engine allows it: `commit.preview`,
//! `commit.stage` and `commit.apply` on a thread's folder, as Changes reads it
//! ([`Core::checked_thread_folder`]). All of it is the desktop's: a device is refused before
//! anything else is checked.
//!
//! Nothing is staged or committed while anything may write in the folder ([`Core::may_write`]):
//! for a thread with a live working copy, the thread itself with its sub-sessions and every thread
//! without one of a project whose folder lies inside the copy ([`Core::copy_writers`], which
//! deleting and restoring a copy ask too); for a thread in its project's own folder, every thread without one of the
//! project and of every project whose folder lies inside that folder (a package of a monorepo added
//! as a project of its own) or holds it. While a stage or a commit runs, no turn of those threads
//! starts ([`Ending`], taken for each of them under the same lock that found them idle). The
//! engine's lock is never held while git runs. Nothing is kept in the store and no event goes out:
//! the page reads Changes again itself.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::commit::{
    self, COMMIT_BUSY_TEXT, COMMIT_DESKTOP_ONLY_TEXT, CommitPreview, Committed, Folder, Refusal,
};
use crate::env::Env;
use crate::model::{Caller, Thread};

use super::commands::Ending;
use super::phone::resolved;
use super::threads::load_visible_thread;
use super::{Core, Engine, EngineError, map_store_err};

/// Commits are the desktop's to make.
fn desktop_only(caller: &Caller) -> Result<(), EngineError> {
    match caller {
        Caller::Desktop => Ok(()),
        Caller::Device { .. } => Err(EngineError::Forbidden(COMMIT_DESKTOP_ONLY_TEXT.to_owned())),
    }
}

/// A refusal of the git side as the engine's.
fn refused(refusal: Refusal) -> EngineError {
    EngineError::Invalid(refusal.text().to_owned())
}

/// What a preview, a stage or a commit of one thread works on, read under the engine's lock.
struct Asked {
    /// The thread's folder, resolved and checked now.
    folder: PathBuf,
    /// For a working copy, the folder of git's record of it.
    record: Option<PathBuf>,
    /// The threads that may write in the folder.
    writers: Vec<String>,
}

impl Asked {
    fn folder(&self) -> Folder<'_> {
        Folder {
            path: &self.folder,
            record: self.record.as_deref(),
        }
    }
}

/// Whether `thread` has a working copy of its own that was not deleted.
fn has_live_copy(thread: &Thread) -> bool {
    thread
        .worktree
        .as_ref()
        .is_some_and(|worktree| !worktree.removed)
}

impl Core {
    /// The threads that run in no live working copy, of every project whose folder, resolved now or
    /// where it resolved when added, is one `counts` takes.
    fn threads_in(&self, counts: impl Fn(&Path) -> bool) -> Result<Vec<Thread>, EngineError> {
        let store = self.store()?;
        let mut projects = Vec::new();
        for project in store.projects().map_err(map_store_err)? {
            let recorded = store
                .project_real_path(&project.id)
                .map_err(map_store_err)?;
            if counts(&resolved(Path::new(&project.path)))
                || recorded.is_some_and(|recorded| counts(Path::new(&recorded)))
            {
                projects.push(project.id);
            }
        }
        let threads = store.threads(true).map_err(map_store_err)?;
        let copies: HashSet<String> = threads
            .iter()
            .filter(|thread| has_live_copy(thread))
            .map(|thread| thread.id.clone())
            .collect();
        Ok(threads
            .into_iter()
            .filter(|other| {
                projects.contains(&other.project_id)
                    && !copies.contains(other.parent_id.as_ref().unwrap_or(&other.id))
            })
            .collect())
    }

    /// The threads that may write in the live working copy of `thread`: `thread` itself with its
    /// sub-sessions, and every thread without a live copy of a project whose folder lies inside
    /// the copy.
    pub(super) fn copy_writers(&self, thread: &Thread) -> Result<Vec<Thread>, EngineError> {
        let mut writers = vec![thread.clone()];
        writers.extend(
            self.store()?
                .sub_threads(&thread.id)
                .map_err(map_store_err)?,
        );
        let real = self
            .store()?
            .worktree_real_path(&thread.id)
            .map_err(map_store_err)?;
        if let Some(real) = real {
            writers.extend(self.threads_in(|at| at.starts_with(&real))?);
        }
        Ok(writers)
    }

    /// The threads that may write in `thread`'s folder: [`Core::copy_writers`] when it has a live
    /// working copy; otherwise every thread without one of its project and of every project whose
    /// folder lies inside its project's folder or holds it.
    fn commit_writers(&self, thread: &Thread) -> Result<Vec<Thread>, EngineError> {
        if has_live_copy(thread) {
            return self.copy_writers(thread);
        }
        let project = self
            .store()?
            .project(&thread.project_id)
            .map_err(map_store_err)?
            .ok_or(EngineError::NotFound)?;
        let folder = resolved(Path::new(&project.path));
        self.threads_in(|at| at.starts_with(&folder) || folder.starts_with(at))
    }

    /// Whether anything of `thread` may write in its folder now: a turn of it runs or stops, or
    /// its worker has not returned ([`Core::may_be_writing`]); `thread.stopCommands` ends its
    /// commands, or something else holds its turns back; it has background commands; or a
    /// restore point of it is being made.
    pub(super) fn may_write(&self, thread: &Thread) -> bool {
        self.may_be_writing(&thread.id)
            || self.commands.ending(&thread.id)
            || thread.background_commands > 0
            || self.making_points.contains_key(&thread.id)
    }

    /// What a preview, a stage or a commit of thread `thread_id` that `caller` may see works on,
    /// checked now: nothing that may write in its folder runs ([`COMMIT_BUSY_TEXT`]), and the
    /// folder is used as Changes uses it (the sentences of [`Core::checked_thread_folder`]).
    fn commit_asked(&self, caller: &Caller, thread_id: &str) -> Result<Asked, EngineError> {
        let thread = self.folder_owner(&load_visible_thread(self, caller, thread_id)?)?;
        let writers = self.commit_writers(&thread)?;
        if writers.iter().any(|writer| self.may_write(writer)) {
            return Err(EngineError::Busy(COMMIT_BUSY_TEXT.to_owned()));
        }
        let folder = self
            .checked_thread_folder(&thread, false)?
            .map_err(|why| EngineError::Invalid(why.to_owned()))?;
        let record = if has_live_copy(&thread) {
            self.copy_record(&thread.id)?
        } else {
            None
        };
        Ok(Asked {
            folder,
            record,
            writers: writers.into_iter().map(|writer| writer.id).collect(),
        })
    }
}

impl Engine {
    /// What [`Engine::commit_stage_for`] and [`Engine::commit_apply_for`] work on, with the
    /// turns of every thread that may write in the folder held back until the holds are dropped
    /// (outside the engine's lock).
    fn commit_held(
        &self,
        caller: &Caller,
        thread_id: &str,
    ) -> Result<(Asked, Vec<Ending<'_>>), EngineError> {
        let mut core = self.lock_core();
        let asked = core.commit_asked(caller, thread_id)?;
        // From here until git is done, no turn of those threads starts; what was checked cannot
        // change while the lock is held.
        let holds = asked
            .writers
            .iter()
            .map(|writer| Ending::hold(self, &mut core, writer))
            .collect();
        Ok((asked, holds))
    }

    /// `commit.preview`: what a commit of thread `thread_id`'s folder would hold now. git runs
    /// outside the engine's lock.
    pub(crate) fn commit_preview_for(
        &self,
        caller: &Caller,
        thread_id: &str,
        env: &Env,
    ) -> Result<CommitPreview, EngineError> {
        desktop_only(caller)?;
        let asked = self.lock_core().commit_asked(caller, thread_id)?;
        commit::preview(&asked.folder(), env).map_err(refused)
    }

    /// `commit.stage`: stages (`staged`) or unstages `paths` in thread `thread_id`'s folder,
    /// when it is still as the owner was shown it (`fingerprint`); then the preview read again.
    pub(crate) fn commit_stage_for(
        &self,
        caller: &Caller,
        thread_id: &str,
        paths: &[String],
        staged: bool,
        fingerprint: &str,
        env: &Env,
    ) -> Result<CommitPreview, EngineError> {
        desktop_only(caller)?;
        let (asked, holds) = self.commit_held(caller, thread_id)?;
        let outcome = commit::stage(&asked.folder(), paths, staged, fingerprint, env);
        // Turns of those threads may start again.
        drop(holds);
        outcome.map_err(refused)
    }

    /// `commit.apply`: commits what is staged in thread `thread_id`'s folder with `message`,
    /// when it is still as the owner was shown it (`fingerprint`).
    pub(crate) fn commit_apply_for(
        &self,
        caller: &Caller,
        thread_id: &str,
        message: &str,
        fingerprint: &str,
        env: &Env,
    ) -> Result<Committed, EngineError> {
        desktop_only(caller)?;
        let (asked, holds) = self.commit_held(caller, thread_id)?;
        let outcome = commit::apply(&asked.folder(), message, fingerprint, env);
        drop(holds);
        outcome.map_err(refused)
    }
}
