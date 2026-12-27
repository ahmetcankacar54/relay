//! What a paired device may see: one rule behind every method, every operation of the stream and
//! of the replay, search, limits and files.
//!
//! A device may see a thread while its project is open to phones, its account (when it runs as
//! one) is open to phones ([`Policy::account_on_phone`]), it is not marked "not for phones"
//! ([`Thread::not_for_phones`]) and the device keeps its right to act ([`DeviceRights`]),
//! checked at the moment it acts; and a sub-session only while it may see the thread that gave it
//! its work, too. A thread it may not see answers exactly as one that does not exist.
//!
//! Besides, a project's folder must stay where it was: no project is, holds or lies inside
//! Relay's own data folder, and its folder is resolved again whenever it is used.
//!
//! [`DeviceRights`]: super::DeviceRights

use std::path::{Path, PathBuf};

use relay_core::fs_util::real_path;

use crate::model::{Caller, Op, Thread};
use crate::store::real_folder;

use super::subscriptions::{Audience, Devices};
use super::{Core, Engine, EngineError, Policy, map_store_err};

/// Why a folder is not used: it is, holds or lies inside Relay's own data folder.
pub const DATA_FOLDER_TEXT: &str = "This folder is Relay's own data folder, holds it or lies inside it, so Relay does not run sessions in it.";
/// Why a folder is not added as a project: it is Relay's own data folder or lies inside it.
pub const INSIDE_DATA_FOLDER_TEXT: &str =
    "This folder is Relay's own data folder or lies inside it, so it cannot be a project.";
/// Why a project is not opened to phones: its folder is, holds or lies inside Relay's own data
/// folder.
pub const PHONE_DATA_FOLDER_TEXT: &str = "This project's folder is Relay's own data folder, holds it or lies inside it, so it cannot be opened to phones.";
/// Why a project's folder is not used: it no longer leads where it led when it was added.
pub const FOLDER_MOVED_TEXT: &str = "This project's folder no longer leads where it led when the project was added, so Relay does not use it. Remove the project and add it again.";

/// The rule, on what it is decided by: the thread's project is open to phones, it is not marked
/// "not for phones", and its account, when it has one, is open to phones. (The device's own right
/// to act is asked beside it, once per call or batch.)
pub(super) fn phone_rule(
    policy: &dyn Policy,
    project_open: bool,
    not_for_phones: bool,
    account_id: Option<&str>,
) -> bool {
    project_open && !not_for_phones && account_id.is_none_or(|id| policy.account_on_phone(id))
}

/// A thread of a project open to phones, as the devices' view keeps it.
pub(super) struct PhoneThread {
    not_for_phones: bool,
    account_id: Option<String>,
    parent_id: Option<String>,
    /// Devices were last told that they see it.
    shown: bool,
}

/// `threads` with each sub-session after the thread it is under: whether devices see it depends on
/// that one's place in their view.
pub(super) fn parents_first(mut threads: Vec<Thread>) -> Vec<Thread> {
    threads.sort_by_key(|thread| thread.parent_id.is_some());
    threads
}

/// Whether a folder overlaps one of `data`: is one, holds one or lies inside one.
pub(super) fn overlaps(folder: &Path, data: &[PathBuf]) -> bool {
    data.iter()
        .any(|data| folder.starts_with(data) || data.starts_with(folder))
}

/// A folder as it resolves now, every link followed. One that does not exist (yet) resolves as its
/// longest existing ancestor, every link followed, with the rest appended as given: a folder not
/// made yet under a linked parent (`/var` is `/private/var`) is still seen where it would be.
pub fn resolved(folder: &Path) -> PathBuf {
    if let Ok(real) = real_path(folder) {
        return real;
    }
    let mut rest = Vec::new();
    let mut ancestor = folder;
    loop {
        let Some(name) = ancestor.file_name() else {
            // Nothing of it exists (or it ends in `..`): the path as given.
            return folder.to_path_buf();
        };
        rest.push(name.to_owned());
        let Some(parent) = ancestor.parent() else {
            return folder.to_path_buf();
        };
        ancestor = parent;
        if let Ok(mut real) = real_path(ancestor) {
            for name in rest.iter().rev() {
                real.push(name);
            }
            return real;
        }
    }
}

impl Core {
    /// Whether devices may see thread `id` now, from the devices' view (no store read): what
    /// every operation is checked against, as it is sent and as it goes out.
    pub(super) fn thread_on_phone(&self, id: &str) -> bool {
        self.phone_threads.get(id).is_some_and(|known| {
            phone_rule(
                self.policy.as_ref(),
                true,
                known.not_for_phones,
                known.account_id.as_deref(),
            ) && self.parent_on_phone(known.parent_id.as_deref())
        })
    }

    /// Whether devices may see the thread that gave a sub-session its work, from the devices'
    /// view; true for a thread that is no sub-session.
    pub(super) fn parent_on_phone(&self, parent_id: Option<&str>) -> bool {
        parent_id.is_none_or(|id| self.thread_on_phone(id))
    }

    /// Whether a device may see `thread` now, read from the store: what every method asks.
    pub(super) fn device_may_see(&self, thread: &Thread) -> Result<bool, EngineError> {
        let project_open = self
            .store()?
            .project(&thread.project_id)
            .map_err(map_store_err)?
            .is_some_and(|project| project.phone);
        let seen = phone_rule(
            self.policy.as_ref(),
            project_open,
            thread.not_for_phones,
            thread.account_id.as_deref(),
        );
        match &thread.parent_id {
            Some(parent_id) if seen => {
                let parent = self.store()?.thread(parent_id).map_err(map_store_err)?;
                parent.map_or(Ok(false), |parent| self.device_may_see(&parent))
            }
            _ => Ok(seen),
        }
    }

    /// Whether devices may get an operation sent for `devices` now.
    pub(super) fn devices_may_get(&self, devices: &Devices) -> bool {
        match devices {
            Devices::None => false,
            Devices::Always => true,
            Devices::Thread(id) => self.thread_on_phone(id),
            Devices::Project(id) => self.phone_projects.contains(id),
            Devices::Limits(account_id) => self.limits_on_phone(account_id.as_deref()),
        }
    }

    /// Whether devices see the limits entry of `account_id` (a Claude account), or of a CLI
    /// (`None`).
    pub(super) fn limits_on_phone(&self, account_id: Option<&str>) -> bool {
        match account_id {
            Some(id) => self.policy.account_on_phone(id),
            None => self.policy.cli_limits_on_phone(),
        }
    }

    /// Whether `caller` may get an operation sent for `audience` now. A device's right to act is
    /// asked by the caller of this, once for a whole batch.
    pub(super) fn may_get(&self, caller: &Caller, audience: &Audience) -> bool {
        match caller {
            Caller::Desktop => audience.desktop,
            Caller::Device { .. } => self.devices_may_get(&audience.devices),
        }
    }

    /// The ids of every thread devices may see now (the threads being removed left out).
    pub(super) fn phone_thread_ids(&self) -> Vec<String> {
        self.phone_threads
            .keys()
            .filter(|id| !self.removing.contains(*id) && self.thread_on_phone(id))
            .cloned()
            .collect()
    }

    /// Reads the devices' view from the store, as the engine starts: nobody has been told
    /// anything yet, so each thread counts as shown when the rule holds for it.
    pub(super) fn load_phone_view(&mut self) -> Result<(), EngineError> {
        let mut threads = self.store()?.threads(true).map_err(map_store_err)?;
        threads.retain(|thread| self.phone_projects.contains(&thread.project_id));
        for thread in parents_first(threads) {
            self.phone_threads.insert(
                thread.id.clone(),
                PhoneThread {
                    not_for_phones: thread.not_for_phones,
                    account_id: thread.account_id,
                    parent_id: thread.parent_id,
                    shown: false,
                },
            );
            let shown = self.thread_on_phone(&thread.id);
            if let Some(known) = self.phone_threads.get_mut(&thread.id) {
                known.shown = shown;
            }
        }
        Ok(())
    }

    /// Brings `thread`'s place in the devices' view up to date (its project's phone access as the
    /// engine knows it, its flag and its account) and returns whether devices saw it before and
    /// whether they see it now. The caller tells devices of a change: what it sends about the
    /// thread from now on reaches them only while they see it. Text still held back for the
    /// thread goes out first, to those who saw it until now.
    pub(super) fn place_on_phone(&mut self, thread: &Thread) -> (bool, bool) {
        let was = self
            .phone_threads
            .get(&thread.id)
            .is_some_and(|known| known.shown);
        let project_open = self.phone_projects.contains(&thread.project_id);
        let will = phone_rule(
            self.policy.as_ref(),
            project_open,
            thread.not_for_phones,
            thread.account_id.as_deref(),
        ) && self.parent_on_phone(thread.parent_id.as_deref());
        if was != will {
            self.flush_coalesced_for_thread(&thread.id);
        }
        if project_open {
            self.phone_threads.insert(
                thread.id.clone(),
                PhoneThread {
                    not_for_phones: thread.not_for_phones,
                    account_id: thread.account_id.clone(),
                    parent_id: thread.parent_id.clone(),
                    shown: will,
                },
            );
        } else {
            self.phone_threads.remove(&thread.id);
        }
        (was, will)
    }

    /// [`Core::place_on_phone`], telling devices at once: a thread that left their view is removed
    /// for them, one that entered it arrives as new. The desktop is told nothing here.
    pub(super) fn show_on_phone(&mut self, thread: &Thread) {
        match self.place_on_phone(thread) {
            (true, false) => self.emit_op(
                Op::ThreadRemove {
                    id: thread.id.clone(),
                },
                Audience::devices_only(),
            ),
            (false, true) => self.emit_op(
                Op::ThreadUpsert {
                    thread: thread.clone(),
                },
                Audience::devices_thread(&thread.id),
            ),
            _ => {}
        }
    }

    /// Thread `id` is gone: it leaves the devices' view. Returns whether devices saw it, so its
    /// removal reaches them too.
    pub(super) fn forget_on_phone(&mut self, id: &str) -> bool {
        let shown = self.thread_on_phone(id);
        self.phone_threads.remove(id);
        shown
    }

    /// The policy may have changed: every thread and limits entry whose place in the devices'
    /// view changed is removed for them, or arrives as new.
    pub(super) fn refresh_phone_view(&mut self) {
        let changed: Vec<(String, bool)> = self
            .phone_threads
            .iter()
            .filter_map(|(id, known)| {
                let now = self.thread_on_phone(id);
                (now != known.shown).then(|| (id.clone(), now))
            })
            .collect();
        for (id, now) in changed {
            if now {
                let thread = self.store().ok().and_then(|store| store.thread(&id).ok());
                let Some(Some(thread)) = thread else {
                    continue;
                };
                self.flush_coalesced_for_thread(&id);
                if let Some(known) = self.phone_threads.get_mut(&id) {
                    known.shown = true;
                }
                self.emit_op(Op::ThreadUpsert { thread }, Audience::devices_thread(&id));
            } else {
                self.flush_coalesced_for_thread(&id);
                if let Some(known) = self.phone_threads.get_mut(&id) {
                    known.shown = false;
                }
                // The thread's ending turn and its unread focus are no business of devices now.
                self.emit_op(Op::ThreadRemove { id }, Audience::devices_only());
            }
        }
        self.refresh_phone_limits();
    }

    /// The folder of project `project_id` as it resolves now, when it still leads where it led
    /// when the project was added and, for a device (`for_device`), is not, holds or lies inside
    /// Relay's own data folder; otherwise the sentence that says why it is not used. A project
    /// that had nothing recorded records where it leads now.
    pub(super) fn checked_folder(
        &self,
        project_id: &str,
        for_device: bool,
    ) -> Result<Result<PathBuf, &'static str>, EngineError> {
        let store = self.store()?;
        let project = store
            .project(project_id)
            .map_err(map_store_err)?
            .ok_or(EngineError::NotFound)?;
        let Some(now) = real_folder(Path::new(&project.path)) else {
            return Ok(Err(FOLDER_MOVED_TEXT));
        };
        match store.project_real_path(project_id).map_err(map_store_err)? {
            Some(recorded) if recorded != now => return Ok(Err(FOLDER_MOVED_TEXT)),
            Some(_) => {}
            None => store
                .set_project_real_path(project_id, &now)
                .map_err(map_store_err)?,
        }
        let now = PathBuf::from(now);
        if for_device && overlaps(&now, &self.data_folders) {
            return Ok(Err(DATA_FOLDER_TEXT));
        }
        Ok(Ok(now))
    }

    /// Whether `folder` (as given, resolved now) is, holds or lies inside Relay's own data
    /// folder.
    pub(super) fn overlaps_data_folder(&self, folder: &Path) -> bool {
        overlaps(&resolved(folder), &self.data_folders)
    }

    /// Whether `folder` (as given, resolved now) is Relay's own data folder or lies inside it.
    pub(super) fn inside_data_folder(&self, folder: &Path) -> bool {
        let folder = resolved(folder);
        self.data_folders
            .iter()
            .any(|data| folder.starts_with(data))
    }
}

impl Engine {
    /// The folder of project `project_id` for the desktop to show or open, checked as the start
    /// of a turn checks it: resolved now, every link followed, and only while it still leads where
    /// it led when the project was added. A folder that moved, or is gone, is
    /// [`EngineError::Invalid`] with [`FOLDER_MOVED_TEXT`]; a project the engine does not have is
    /// [`EngineError::NotFound`]. The desktop's only: it says nothing of what a phone may see.
    pub fn checked_project_folder(&self, project_id: &str) -> Result<PathBuf, EngineError> {
        self.lock_core()
            .checked_folder(project_id, false)?
            .map_err(|why| EngineError::Invalid(why.to_owned()))
    }

    /// Tells the engine that the host's answer to what phones may see changed: an account opened
    /// or closed to phones ([`Policy::account_on_phone`]), or the CLIs' limits shown to phones or
    /// not ([`Policy::cli_limits_on_phone`]). Every device's view follows at once: a thread or a
    /// limits entry that left it is removed for devices, one that entered it arrives as new.
    /// Until this is called, what the policy closed is already kept from devices; only the removal
    /// waits for it.
    pub fn phone_policy_changed(&self) {
        self.lock_core().refresh_phone_view();
    }

    /// Names Relay's own data folder (the host's: it holds the paired devices, the accounts and
    /// this store): no project may be it, hold it or lie inside it, for any caller, and a project
    /// whose folder comes to overlap it is not used. A host that serves paired devices names it
    /// before it serves them; it may name more than one.
    ///
    /// A project open to phones whose folder (resolved now) is, holds or lies inside it, opened
    /// before this rule or before its folder came to overlap, is closed to phones here: devices
    /// learn that it and its threads are gone.
    pub fn set_data_folder(&self, folder: &Path) {
        let folder = resolved(folder);
        let mut core = self.lock_core();
        if !core.data_folders.contains(&folder) {
            core.data_folders.push(folder);
        }
        let open: Vec<(String, String)> = match core
            .store()
            .and_then(|store| store.projects().map_err(map_store_err))
        {
            Ok(projects) => projects
                .into_iter()
                .filter(|project| project.phone)
                .map(|project| (project.id, project.path))
                .collect(),
            Err(err) => {
                eprintln!(
                    "Relay could not check which projects open to phones overlap its data folder: {err}"
                );
                return;
            }
        };
        for (id, path) in open {
            if core.overlaps_data_folder(Path::new(&path))
                && let Err(err) = core.close_to_phones(&id)
            {
                eprintln!(
                    "Relay could not close a project whose folder overlaps its data folder to phones: {err}"
                );
            }
        }
    }
}

impl Engine {
    /// The folder `changes.get` and `changes.summary` read: the one a turn of a thread `caller`
    /// may see runs in, resolved again now ([`Core::checked_thread_folder`]): its working copy's
    /// when it has one, else its project's. A folder that no longer leads where it led, or (for a device) overlaps Relay's
    /// own data folder, is refused with the sentence that says why.
    pub(crate) fn changes_folder_for(
        &self,
        caller: &Caller,
        thread_id: &str,
    ) -> Result<PathBuf, EngineError> {
        let core = self.lock_core();
        let thread = super::threads::load_visible_thread(&core, caller, thread_id)?;
        let for_device = matches!(caller, Caller::Device { .. });
        core.checked_thread_folder(&thread, for_device)?
            .map_err(|why| EngineError::Invalid(why.to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_resolves_as_git_takes_it_made_or_not() {
        let tmp = tempfile::tempdir().unwrap();
        let real = resolved(tmp.path());
        // Windows's own way to write it, which git does not know.
        assert!(!real.to_string_lossy().starts_with(r"\\?\"), "{real:?}");
        let later = Path::new("later").join("work");
        assert_eq!(resolved(&tmp.path().join(&later)), real.join(&later));
    }

    // Folder links are made with a Unix call.
    #[cfg(unix)]
    #[test]
    fn a_folder_not_made_yet_under_a_linked_parent_resolves_where_it_would_be() {
        let tmp = tempfile::tempdir().unwrap();
        let real = real_path(tmp.path()).unwrap().join("real");
        std::fs::create_dir_all(&real).unwrap();
        let link = tmp.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();

        // It exists: every link followed.
        assert_eq!(resolved(&link), real);
        // It does not exist yet, one or more levels down: the linked parent is still followed.
        assert_eq!(resolved(&link.join("data")), real.join("data"));
        assert_eq!(
            resolved(&link.join("data").join("sessions")),
            real.join("data").join("sessions")
        );
        // So a folder made later inside it is seen inside it from the start.
        let data = vec![resolved(&link.join("data"))];
        std::fs::create_dir_all(real.join("data").join("work")).unwrap();
        assert!(overlaps(&resolved(&link.join("data").join("work")), &data));
        // A path that cannot be followed is taken as given.
        let odd = link.join("missing").join("..");
        assert_eq!(resolved(&odd), odd);
    }
}
