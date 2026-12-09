use std::collections::HashSet;
use std::path::Path;
use std::time::{Duration, Instant};

use crate::model::{Op, Project, Thread};
use crate::provider::TurnEnd;

use super::subscriptions::{Audience, removal_audience};
use super::turns::spawn_turn;
use super::{Engine, EngineError, forget_of, forget_threads, map_store_err};

impl Engine {
    pub fn add_project(&self, path: &Path) -> Result<Project, EngineError> {
        let mut core = self.lock_core();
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
            core.emit_for_project(
                &project.id,
                Op::ProjectUpsert {
                    project: project.clone(),
                },
            );
        }
        Ok(project)
    }

    pub fn remove_project(&self, project_id: &str) -> Result<(), EngineError> {
        let _activity = self.activity_scope();
        let mut launches = Vec::new();
        let forget;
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
                if let Some(pos) = core.wait_queue.iter().position(|id| id == tid) {
                    core.wait_queue.remove(pos);
                }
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
            if let Err(err) = remove_res {
                drop(core);
                for launch in launches {
                    spawn_turn(launch);
                }
                return Err(err);
            }

            let was_phone = core.phone_projects.remove(project_id) || project.phone;
            let audience = removal_audience(was_phone);
            for tid in thread_ids {
                core.fallback_titles.remove(&tid);
                core.emit_op(Op::ThreadRemove { id: tid }, audience.clone());
            }
            core.emit_op(
                Op::ProjectRemove {
                    id: project_id.to_owned(),
                },
                audience,
            );
        }

        for launch in launches {
            spawn_turn(launch);
        }
        // Its threads' turns have ended: their providers end what they still run for them.
        forget_threads(forget);
        Ok(())
    }

    pub fn set_project_phone(&self, project_id: &str, on: bool) -> Result<Project, EngineError> {
        let mut core = self.lock_core();
        if core.removing_projects.contains(project_id) {
            return Err(EngineError::NotFound);
        }
        let existing = core
            .store()?
            .project(project_id)
            .map_err(map_store_err)?
            .ok_or(EngineError::NotFound)?;

        if existing.phone == on {
            if on {
                core.phone_projects.insert(existing.id.clone());
            } else {
                core.phone_projects.remove(&existing.id);
            }
            return Ok(existing);
        }

        let threads: Vec<Thread> = core
            .store()?
            .threads(true)
            .map_err(map_store_err)?
            .into_iter()
            .filter(|t| t.project_id == project_id)
            .collect();

        if on {
            // Flush pre-existing coalesced text while `phone` is still off so devices do not
            // receive partial chunks from before they saw the thread.
            for thread in &threads {
                core.flush_coalesced_for_thread(&thread.id);
            }
            let project = core
                .store()?
                .set_project_phone(project_id, true)
                .map_err(map_store_err)?;
            core.phone_projects.insert(project.id.clone());
            let audience = Audience::All {
                project_id: Some(project.id.clone()),
            };
            core.emit_op(
                Op::ProjectUpsert {
                    project: project.clone(),
                },
                audience.clone(),
            );
            for thread in threads {
                core.emit_op(Op::ThreadUpsert { thread }, audience.clone());
            }
            Ok(project)
        } else {
            let project = core
                .store()?
                .set_project_phone(project_id, false)
                .map_err(map_store_err)?;
            core.phone_projects.remove(project_id);
            core.emit_op(
                Op::ProjectUpsert {
                    project: project.clone(),
                },
                Audience::DesktopOnly,
            );
            for thread in threads {
                core.emit_op(Op::ThreadRemove { id: thread.id }, Audience::DevicesOnly);
            }
            core.emit_op(
                Op::ProjectRemove {
                    id: project.id.clone(),
                },
                Audience::DevicesOnly,
            );
            Ok(project)
        }
    }
}
