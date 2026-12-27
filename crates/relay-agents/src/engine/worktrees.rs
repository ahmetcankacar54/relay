//! A session's own working copy, as the engine keeps it: where the host wants copies made
//! ([`Engine::set_worktree_folder`]), `worktree.base`, `thread.create` with a copy,
//! `worktree.inspect` and `worktree.remove`, and the folder a thread with a copy runs in
//! ([`Core::checked_thread_folder`]). All of it is the desktop's: a device is refused before
//! anything else is checked.
//!
//! The engine's lock is never held while git runs. Making a copy checks what `thread.create`
//! checks under the lock, lets go of it while git makes the copy, and takes it again to see that
//! the project is still there before the thread is saved; a copy whose thread could not be saved
//! is undone. Deleting one holds the thread's turns back ([`Ending`]) while git works. One copy
//! is made or deleted at a time.

use std::path::{Path, PathBuf};

use crate::env::Env;
use crate::model::{Caller, Project, Thread, ThreadWorktree};
use crate::restore;
use crate::store::{NewThread, NewWorktree, real_folder};
use crate::worktrees::{
    self, Base, COPIES_FOLDER_TEXT, COPY_BUSY_TEXT, COPY_CHANGED_TEXT, COPY_DELETED_TEXT,
    COPY_MOVED_TEXT, DESKTOP_ONLY_TEXT, Inspected, Made, NESTED_TEXT, NO_COPY_TEXT,
    NOT_DELETED_TEXT, NOT_MADE_TEXT, Plan, Refusal, WorkingCopy,
};

use super::commands::Ending;
use super::phone::{DATA_FOLDER_TEXT, overlaps, resolved};
use super::threads::load_visible_thread;
use super::{Core, Engine, EngineError, map_store_err, plain_model_and_effort};

/// Where no working copy may be made: inside any project's folder, or overlapping Relay's data
/// folders, each resolved when it was read.
struct Fence {
    projects: Vec<PathBuf>,
    data: Vec<PathBuf>,
}

impl Fence {
    /// Whether a copy may be made at `folder` (as given, resolved now).
    fn allows(&self, folder: &Path) -> bool {
        let folder = resolved(folder);
        !self
            .projects
            .iter()
            .any(|project| folder.starts_with(project))
            && !overlaps(&folder, &self.data)
    }
}

/// The folder a project's working copies go in, inside the working copies folder: the project's
/// folder name, or "project" when it has none that can be one.
fn project_dir_name(project: &Project) -> String {
    Path::new(&project.path)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty() && name != "." && name != "..")
        .unwrap_or_else(|| "project".to_owned())
}

/// A sentence as the engine's refusal.
fn invalid(text: &str) -> EngineError {
    EngineError::Invalid(text.to_owned())
}

/// The engine's refusal when a copy could not be looked at before it is deleted.
fn not_inspected(refusal: Refusal) -> EngineError {
    invalid(match refusal {
        Refusal::Nested => NESTED_TEXT,
        _ => NOT_DELETED_TEXT,
    })
}

/// Working copies are the desktop's to make, look at and delete.
fn desktop_only(caller: &Caller) -> Result<(), EngineError> {
    match caller {
        Caller::Desktop => Ok(()),
        Caller::Device { .. } => Err(EngineError::Forbidden(DESKTOP_ONLY_TEXT.to_owned())),
    }
}

impl Core {
    /// Where no working copy may be made now.
    fn fence(&self) -> Result<Fence, EngineError> {
        let projects = self
            .store()?
            .projects()
            .map_err(map_store_err)?
            .iter()
            .map(|project| resolved(Path::new(&project.path)))
            .collect();
        Ok(Fence {
            projects,
            data: self.data_folders.clone(),
        })
    }

    /// The folder `project`'s working copies go in (`<working copies folder>/<project name>`),
    /// when a working copies folder is set and that folder is one a copy may be made in;
    /// otherwise the sentence that says why not.
    fn copies_parent(&self, project: &Project) -> Result<(PathBuf, Fence), EngineError> {
        let Some(root) = self.worktree_folder.clone() else {
            return Err(invalid(NOT_MADE_TEXT));
        };
        let parent = root.join(project_dir_name(project));
        let fence = self.fence()?;
        if !fence.allows(&parent) {
            return Err(invalid(COPIES_FOLDER_TEXT));
        }
        Ok((parent, fence))
    }

    /// The folder a turn of `thread` runs in, `changes.get` reads and the app opens, checked now;
    /// otherwise the sentence that says why it is not used. The project's folder must pass
    /// [`Core::checked_folder`] first. A thread with a working copy then runs in the copy, never
    /// in the project's folder: only while it was not deleted ([`COPY_DELETED_TEXT`]), its folder
    /// resolves now where it resolved when it was made, and it is still the working copy of the
    /// project's repository that Relay made, known by git's record of it
    /// ([`Core::copy_record`]; [`COPY_MOVED_TEXT`], also for a copy whose record is not known);
    /// for a device (`for_device`), while it does not overlap Relay's data folder
    /// ([`DATA_FOLDER_TEXT`]). A sub-session runs where the thread it belongs to does. The folder
    /// comes as resolved.
    pub(super) fn checked_thread_folder(
        &self,
        thread: &Thread,
        for_device: bool,
    ) -> Result<Result<PathBuf, &'static str>, EngineError> {
        let project = match self.checked_folder(&thread.project_id, for_device)? {
            Ok(folder) => folder,
            Err(why) => return Ok(Err(why)),
        };
        let thread = &self.folder_owner(thread)?;
        let Some(worktree) = &thread.worktree else {
            return Ok(Ok(project));
        };
        if worktree.removed {
            return Ok(Err(COPY_DELETED_TEXT));
        }
        let recorded = self
            .store()?
            .worktree_real_path(&thread.id)
            .map_err(map_store_err)?;
        let now = real_folder(Path::new(&worktree.path));
        let (Some(recorded), Some(now)) = (recorded, now) else {
            return Ok(Err(COPY_MOVED_TEXT));
        };
        if recorded != now {
            return Ok(Err(COPY_MOVED_TEXT));
        }
        let now = PathBuf::from(now);
        let Some(record) = self.copy_record(&thread.id)? else {
            return Ok(Err(COPY_MOVED_TEXT));
        };
        if !worktrees::is_copy_of(&now, &project, &record) {
            return Ok(Err(COPY_MOVED_TEXT));
        }
        if for_device && overlaps(&now, &self.data_folders) {
            return Ok(Err(DATA_FOLDER_TEXT));
        }
        Ok(Ok(now))
    }

    /// The thread whose folder `thread` runs in: its own, or, for a sub-session, the one it belongs
    /// to.
    pub(super) fn folder_owner(&self, thread: &Thread) -> Result<Thread, EngineError> {
        let owner = match &thread.parent_id {
            Some(id) => self.store()?.thread(id).map_err(map_store_err)?,
            None => None,
        };
        Ok(owner.unwrap_or_else(|| thread.clone()))
    }

    /// The folder of git's record of thread `thread_id`'s working copy, as kept when it was made;
    /// `None` when it has none, or when it was made before Relay kept it and could not be found
    /// again.
    pub(super) fn copy_record(&self, thread_id: &str) -> Result<Option<PathBuf>, EngineError> {
        Ok(self
            .store()?
            .worktree_record(thread_id)
            .map_err(map_store_err)?
            .map(PathBuf::from))
    }

    /// What `worktree.inspect` and `worktree.remove` work on, for a thread `caller` may see: its
    /// copy (refused with [`NO_COPY_TEXT`] when it has none, [`COPY_DELETED_TEXT`] when it was
    /// deleted), the project's folder as checked now, where the copy resolved when made, and the
    /// folder of git's record of it ([`Core::copy_record`]).
    fn copy_of(&self, caller: &Caller, thread_id: &str) -> Result<CopyOf, EngineError> {
        let thread = load_visible_thread(self, caller, thread_id)?;
        let Some(worktree) = thread.worktree.clone() else {
            return Err(invalid(NO_COPY_TEXT));
        };
        if worktree.removed {
            return Err(invalid(COPY_DELETED_TEXT));
        }
        let project = self
            .checked_folder(&thread.project_id, false)?
            .map_err(invalid)?;
        let real = self
            .store()?
            .worktree_real_path(thread_id)
            .map_err(map_store_err)?
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(&worktree.path));
        let record = self.copy_record(thread_id)?;
        Ok(CopyOf {
            thread,
            worktree,
            project,
            real,
            record,
        })
    }
}

/// What [`Core::copy_of`] finds.
struct CopyOf {
    thread: Thread,
    worktree: ThreadWorktree,
    /// The project's folder, as checked now.
    project: PathBuf,
    /// Where the copy resolved when it was made.
    real: PathBuf,
    /// The folder of git's record of it, when known.
    record: Option<PathBuf>,
}

impl CopyOf {
    fn copy(&self) -> WorkingCopy<'_> {
        WorkingCopy {
            project: &self.project,
            real: &self.real,
            record: self.record.as_deref(),
            branch: &self.worktree.branch,
            base: &self.worktree.base,
        }
    }
}

impl Engine {
    /// Names the folder working copies are made in (`<folder>/<project name>/<name>`): the
    /// host's, as the owner chose it or its default. Until one is set, `worktree.base` and
    /// `thread.create` with a working copy answer [`NOT_MADE_TEXT`]; a folder that is not
    /// absolute is none.
    pub fn set_worktree_folder(&self, folder: PathBuf) {
        self.lock_core().worktree_folder = folder.is_absolute().then_some(folder);
    }

    /// The folder of thread `thread_id` for the desktop to show or open, checked as the start of
    /// a turn checks it ([`Core::checked_thread_folder`]): its working copy's when it has one that
    /// was not deleted, else its project's. A folder that is not used is
    /// [`EngineError::Invalid`] with the sentence that says why; a thread the engine does not
    /// have is [`EngineError::NotFound`]. The desktop's only.
    pub fn checked_thread_folder(&self, thread_id: &str) -> Result<PathBuf, EngineError> {
        let core = self.lock_core();
        let thread = load_visible_thread(&core, &Caller::Desktop, thread_id)?;
        core.checked_thread_folder(&thread, false)?.map_err(invalid)
    }

    /// `worktree.base`: the commit a working copy of project `project_id` would start from, and
    /// the folder it would be made in. git runs outside the engine's lock.
    pub(crate) fn worktree_base_for(
        &self,
        caller: &Caller,
        project_id: &str,
        env: &Env,
    ) -> Result<(Base, PathBuf), EngineError> {
        desktop_only(caller)?;
        let (folder, parent) = {
            let core = self.lock_core();
            if core.removing_projects.contains(project_id) {
                return Err(EngineError::NotFound);
            }
            let project = core
                .store()?
                .project(project_id)
                .map_err(map_store_err)?
                .ok_or(EngineError::NotFound)?;
            let folder = core.checked_folder(project_id, false)?.map_err(invalid)?;
            let (parent, _) = core.copies_parent(&project)?;
            (folder, parent)
        };
        let base = worktrees::base(&folder, env).map_err(|refusal| invalid(refusal.text()))?;
        Ok((base, parent))
    }

    /// `thread.create` with a working copy: every check of `thread.create` first, under the lock
    /// and before any git runs; then, outside it, the copy on the new branch `relay/<name>` at
    /// `base` ([`worktrees::create`]); then, under the lock again, the thread with its copy, while
    /// the project is still there. A copy whose thread is not saved is undone.
    pub(crate) fn create_thread_in_copy(
        &self,
        caller: &Caller,
        mut new: NewThread,
        base: &str,
        name: Option<&str>,
        env: &Env,
    ) -> Result<Thread, EngineError> {
        desktop_only(caller)?;
        (new.model, new.effort) = plain_model_and_effort(new.model.take(), new.effort.take())?;
        let _one_at_a_time = self.lock_worktree_git();
        let (folder, parent, fence) = {
            let core = self.lock_core();
            let project = core.check_new_thread(caller, &mut new, true)?;
            let folder = core.checked_folder(&project.id, false)?.map_err(invalid)?;
            let (parent, fence) = core.copies_parent(&project)?;
            (folder, parent, fence)
        };
        let name = worktrees::copy_name(name);
        let allowed = |folder: &Path| fence.allows(folder);
        let made = worktrees::create(
            &Plan {
                project: &folder,
                parent: &parent,
                base,
                name: &name,
                allowed: &allowed,
            },
            env,
        )
        .map_err(|refusal| invalid(refusal.text()))?;

        let saved = self.save_thread_in_copy(new, &made, base);
        // Undone outside the engine's lock.
        if saved.is_err() {
            worktrees::undo(&folder, &made.path, &made.branch, base, env);
        }
        saved
    }

    /// The thread of [`Engine::create_thread_in_copy`], saved with the copy git just made, while
    /// its project is still there and is not being removed ([`EngineError::NotFound`]). A thread
    /// the store could not save is [`NOT_MADE_TEXT`].
    fn save_thread_in_copy(
        &self,
        new: NewThread,
        made: &Made,
        base: &str,
    ) -> Result<Thread, EngineError> {
        let mut core = self.lock_core();
        if core.removing_projects.contains(&new.project_id)
            || core
                .store()?
                .project(&new.project_id)
                .map_err(map_store_err)?
                .is_none()
        {
            return Err(EngineError::NotFound);
        }
        let worktree = NewWorktree {
            path: made.path.to_string_lossy().into_owned(),
            branch: made.branch.clone(),
            base: base.to_owned(),
            real_path: made.real.to_string_lossy().into_owned(),
            record: made.record.to_string_lossy().into_owned(),
        };
        let thread = core
            .store()?
            .create_thread_in(new, &worktree)
            .map_err(|_| invalid(NOT_MADE_TEXT))?;
        core.place_on_phone(&thread);
        core.emit_thread_upsert(thread.clone());
        Ok(thread)
    }

    /// `worktree.inspect`: what thread `thread_id`'s working copy holds now. git runs outside the
    /// engine's lock; one that cannot read the copy is refused with [`NOT_DELETED_TEXT`], a copy
    /// that holds another repository with [`NESTED_TEXT`].
    pub(crate) fn worktree_inspect_for(
        &self,
        caller: &Caller,
        thread_id: &str,
        env: &Env,
    ) -> Result<(ThreadWorktree, Inspected), EngineError> {
        desktop_only(caller)?;
        let found = self.lock_core().copy_of(caller, thread_id)?;
        let inspected = worktrees::inspect(&found.copy(), env).map_err(not_inspected)?;
        Ok((found.worktree, inspected))
    }

    /// `worktree.remove`: deletes thread `thread_id`'s working copy as the owner last saw it
    /// (`fingerprint`, from `worktree.inspect`), and marks it deleted. Refused while the thread, or
    /// one of a project inside the copy ([`Core::copy_writers`]), may write there
    /// ([`Core::may_write`]; [`COPY_BUSY_TEXT`]); when it holds another repository
    /// ([`NESTED_TEXT`]); when the copy changed since
    /// ([`COPY_CHANGED_TEXT`], nothing is deleted); and when git fails ([`NOT_DELETED_TEXT`], the
    /// thread is not marked, unless git removed the copy part way and no longer knows it: it is
    /// marked then, since it is gone as git sees it). While git works no turn of those threads
    /// starts. The thread stays, with its history; the restore points of the copy go with it
    /// ([`crate::restore`]).
    pub(crate) fn worktree_remove_for(
        &self,
        caller: &Caller,
        thread_id: &str,
        fingerprint: &str,
        env: &Env,
    ) -> Result<Thread, EngineError> {
        desktop_only(caller)?;
        let _one_at_a_time = self.lock_worktree_git();
        let (found, holds) = {
            let mut core = self.lock_core();
            let found = core.copy_of(caller, thread_id)?;
            let writers = core.copy_writers(&found.thread)?;
            if writers.iter().any(|writer| core.may_write(writer)) {
                return Err(EngineError::Busy(COPY_BUSY_TEXT.to_owned()));
            }
            let holds: Vec<Ending<'_>> = writers
                .iter()
                .map(|writer| Ending::hold(self, &mut core, &writer.id))
                .collect();
            (found, holds)
        };
        let copy = found.copy();
        let fresh = worktrees::inspect(&copy, env).map_err(not_inspected)?;
        if fresh.fingerprint != fingerprint {
            return Err(invalid(COPY_CHANGED_TEXT));
        }
        // By force only over the changes the owner saw, and the branch kept or deleted as they were
        // told: the fingerprint says both are as shown.
        let removed = worktrees::remove(&copy, fresh.changed > 0, fresh.keeps_branch, env);
        let half_removed = removed == Err(Refusal::HalfRemoved);
        if removed.is_err() && !half_removed {
            return Err(invalid(NOT_DELETED_TEXT));
        }
        // The copy is gone: so are its restore points, refs and rows (the rows with the mark
        // below). Refs that could not be deleted are only logged; the deletion still counts.
        let project = &found.project;
        if !restore::delete_points(project, thread_id, None, env) {
            eprintln!(
                "Relay deleted a working copy but could not delete its restore points (refs/relay/{thread_id}/)."
            );
        }
        let saved = {
            let mut core = self.lock_core();
            let saved = core
                .store()?
                .set_worktree_removed(thread_id)
                .map_err(map_store_err)?;
            core.emit_thread_upsert(saved.clone());
            saved
        };
        // Turns of those threads may start again (and fail: the copy was deleted).
        drop(holds);
        if half_removed {
            return Err(invalid(NOT_DELETED_TEXT));
        }
        Ok(saved)
    }
}
