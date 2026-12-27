use std::collections::HashSet;
use std::path::Path;
use std::time::{Duration, Instant};

use crate::model::{Op, Project, Thread};
use crate::provider::TurnEnd;

use super::phone::{INSIDE_DATA_FOLDER_TEXT, PHONE_DATA_FOLDER_TEXT, parents_first};
use super::subscriptions::{Audience, removal_audience};
use super::turns::spawn_turn;
use super::{Core, Engine, EngineError, forget_of, forget_threads, map_store_err};

impl Engine {
    /// Looks which projects' folders are there now and keeps it ([`Project::missing`]). It looks
    /// before it takes the engine's lock: a disk that does not answer holds up only this call.
    pub(super) fn look_for_folders(&self) -> Result<(), EngineError> {
        let (projects, look) = {
            let mut core = self.lock_core();
            core.folder_looks += 1;
            let projects = core.store()?.projects().map_err(map_store_err)?;
            (projects, core.folder_looks)
        };
        let missing = projects
            .into_iter()
            .filter(|project| !Path::new(&project.path).is_dir())
            .map(|project| project.id)
            .collect();
        let mut core = self.lock_core();
        // One that began later and ended first saw the folders as they are now.
        if look > core.folders_seen {
            core.folders_seen = look;
            core.missing_folders = missing;
        }
        Ok(())
    }

    /// Adds the folder at `path` as a project, or answers the project it already is. A folder
    /// that is Relay's own data folder or lies inside it is refused: an agent working there could
    /// break Relay's own files. One that holds it is added (the owner's agents may run there); it
    /// is never opened to phones ([`Engine::set_project_phone`]).
    pub fn add_project(&self, path: &Path) -> Result<Project, EngineError> {
        let mut core = self.lock_core();
        if core.inside_data_folder(path) {
            return Err(EngineError::Invalid(INSIDE_DATA_FOLDER_TEXT.to_owned()));
        }
        let (project, existed) = {
            let store = core.store()?;
            let existing_ids: HashSet<String> = store
                .projects()
                .map_err(map_store_err)?
                .into_iter()
                .map(|p| p.id)
                .collect();
            let project = store.add_project(path).map_err(map_store_err)?;
            let existed = existing_ids.contains(&project.id);
            (project, existed)
        };
        if project.phone {
            core.phone_projects.insert(project.id.clone());
        }
        if !existed {
            core.emit_op(
                Op::ProjectUpsert {
                    project: project.clone(),
                },
                Audience::project(&project.id),
            );
        }
        Ok(project)
    }

    pub fn remove_project(&self, project_id: &str) -> Result<(), EngineError> {
        let _activity = self.activity_scope();
        let mut launches = Vec::new();
        let forget;
        let leftovers;
        {
            let mut core = self.lock_core();
            if core.removing_projects.contains(project_id) {
                return Err(EngineError::NotFound);
            }
            let project = core
                .store()?
                .project(project_id)
                .map_err(map_store_err)?
                .ok_or(EngineError::NotFound)?;

            let thread_ids: Vec<String> = core
                .store()?
                .threads(true)
                .map_err(map_store_err)?
                .into_iter()
                .filter(|t| t.project_id == project_id)
                .map(|t| t.id)
                .collect();

            core.removing_projects.insert(project_id.to_owned());
            let mut woke = false;
            let stop_grace = core.stop_grace;
            for tid in &thread_ids {
                core.removing.insert(tid.clone());
                core.unwait(tid);
                if let Some(active) = core.running.get_mut(tid) {
                    active.stop.set();
                    active.pending_approvals.clear();
                    active.pending_questions.clear();
                    if active.stop_deadline.is_none() {
                        active.stop_deadline = Some(Instant::now() + stop_grace);
                    }
                    woke = true;
                }
            }
            if woke {
                self.wake_timer();
            }

            // Wait for every running turn of this project to finish or hit its grace deadline.
            loop {
                let mut earliest: Option<Instant> = None;
                let mut expired: Vec<(String, u64)> = Vec::new();
                let now = Instant::now();
                let mut any_running = false;
                for tid in &thread_ids {
                    if let Some(active) = core.running.get(tid) {
                        any_running = true;
                        let deadline = active
                            .stop_deadline
                            .unwrap_or_else(|| now + core.stop_grace);
                        if deadline <= now {
                            expired.push((tid.clone(), active.token));
                        } else {
                            earliest = Some(match earliest {
                                Some(cur) => cur.min(deadline),
                                None => deadline,
                            });
                        }
                    }
                }
                for (tid, token) in expired {
                    launches.extend(self.finish_turn_locked(
                        &mut core,
                        &tid,
                        token,
                        TurnEnd::Interrupted,
                    ));
                }
                if !any_running || !thread_ids.iter().any(|tid| core.running.contains_key(tid)) {
                    break;
                }
                let wait_for = earliest
                    .map(|d| d.saturating_duration_since(Instant::now()))
                    .unwrap_or(Duration::from_millis(10));
                let (guard, _) = self
                    .turn_done
                    .wait_timeout(core, wait_for)
                    .unwrap_or_else(|e| e.into_inner());
                core = guard;
            }

            for tid in &thread_ids {
                core.settle_works_of(tid);
                core.removing.remove(tid);
            }
            core.removing_projects.remove(project_id);
            forget = thread_ids
                .iter()
                .flat_map(|tid| forget_of(&core, tid))
                .collect::<Vec<_>>();

            let remove_res = core
                .store()?
                .remove_project(project_id)
                .map_err(map_store_err);
            // Once its rows are gone the removal stands, also when a folder of images could not
            // be deleted: devices forget its threads and learn that they are gone all the same.
            leftovers = match remove_res {
                Ok(leftovers) => leftovers,
                Err(err) => {
                    drop(core);
                    for launch in launches {
                        spawn_turn(launch);
                    }
                    return Err(err);
                }
            };

            let was_phone = core.phone_projects.remove(project_id) || project.phone;
            for tid in thread_ids {
                core.fallback_titles.remove(&tid);
                core.held_said.remove(&tid);
                core.desk.folders.remove(&tid);
                let devices_saw_it = core.forget_on_phone(&tid);
                core.emit_op(
                    Op::ThreadRemove { id: tid },
                    removal_audience(devices_saw_it),
                );
            }
            core.emit_op(
                Op::ProjectRemove {
                    id: project_id.to_owned(),
                },
                removal_audience(was_phone),
            );
        }

        for launch in launches {
            spawn_turn(launch);
        }
        super::attachments::report_leftovers(&leftovers);
        // Its threads' turns have ended: their providers end what they still run for them.
        forget_threads(forget);
        Ok(())
    }

    /// Opens a project to phones, or closes it. A project whose folder (resolved now) is, holds
    /// or lies inside Relay's own data folder is never opened: phones must not reach Relay's
    /// files.
    pub fn set_project_phone(&self, project_id: &str, on: bool) -> Result<Project, EngineError> {
        let mut core = self.lock_core();
        if core.removing_projects.contains(project_id) {
            return Err(EngineError::NotFound);
        }
        let existing = core
            .store()?
            .project(project_id)
            .map_err(map_store_err)?
            .map(|project| core.with_missing(project))
            .ok_or(EngineError::NotFound)?;
        if on && core.overlaps_data_folder(Path::new(&existing.path)) {
            return Err(EngineError::Invalid(PHONE_DATA_FOLDER_TEXT.to_owned()));
        }

        if existing.phone == on {
            if on {
                core.phone_projects.insert(existing.id.clone());
            } else {
                core.phone_projects.remove(&existing.id);
            }
            return Ok(existing);
        }
        if !on {
            return core.close_to_phones(project_id);
        }

        let threads = core.project_threads(project_id)?;
        // Flush pre-existing coalesced text while `phone` is still off so devices do not
        // receive partial chunks from before they saw the thread.
        for thread in &threads {
            core.flush_coalesced_for_thread(&thread.id);
        }
        let project = core
            .store()?
            .set_project_phone(project_id, true)
            .map(|project| core.with_missing(project))
            .map_err(map_store_err)?;
        core.phone_projects.insert(project.id.clone());
        core.emit_op(
            Op::ProjectUpsert {
                project: project.clone(),
            },
            Audience::project(&project.id),
        );
        // Each thread the rule lets devices see arrives for them as new.
        for thread in parents_first(threads) {
            core.show_on_phone(&thread);
        }
        Ok(project)
    }
}

impl Core {
    /// `project` with whether its folder was there at the last look. Nothing is looked for here:
    /// closing a project to phones never waits for a disk.
    pub(super) fn with_missing(&self, mut project: Project) -> Project {
        project.missing = self.missing_folders.contains(&project.id);
        project
    }

    /// Every thread of project `project_id`, archived ones too.
    fn project_threads(&self, project_id: &str) -> Result<Vec<Thread>, EngineError> {
        Ok(self
            .store()?
            .threads(true)
            .map_err(map_store_err)?
            .into_iter()
            .filter(|t| t.project_id == project_id)
            .collect())
    }

    /// Closes project `project_id` to phones: the desktop learns the change, and devices that saw
    /// it and its threads learn that they are gone.
    pub(super) fn close_to_phones(&mut self, project_id: &str) -> Result<Project, EngineError> {
        let threads = self.project_threads(project_id)?;
        let project = self
            .store()?
            .set_project_phone(project_id, false)
            .map(|project| self.with_missing(project))
            .map_err(map_store_err)?;
        self.phone_projects.remove(project_id);
        self.emit_op(
            Op::ProjectUpsert {
                project: project.clone(),
            },
            Audience::desktop_only(),
        );
        // Each thread devices saw is removed for them.
        for thread in threads {
            self.show_on_phone(&thread);
        }
        self.emit_op(
            Op::ProjectRemove {
                id: project.id.clone(),
            },
            Audience::devices_only(),
        );
        Ok(project)
    }
}
