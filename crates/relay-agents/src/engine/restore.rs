//! Restore points of a session's working copy, as the engine keeps them: the points a turn's
//! worker makes before its agent runs and after ([`Engine::restore_point_at_start`],
//! [`Engine::restore_point_at_end`]), how long they are kept, and `restore.preview` and
//! `restore.apply`. All of it is the desktop's: a device is refused before anything else is
//! checked.
//!
//! The engine's lock is never held while git runs. A point is made outside it, never takes the
//! lock that makes or deletes working copies (a copy being made for another session must not
//! hold a turn's start), and never fails or stops a turn: one that cannot be made is kept as not
//! made, with why. While a point of a thread is being made, the thread is marked so
//! ([`Core::making_points`]) and cannot be restored. A restore takes the lock that makes or
//! deletes working copies, and holds the thread's turns back ([`Ending`]) while git works.
//!
//! Nothing is restored while anything of the thread, or of a project inside its copy
//! ([`Core::copy_writers`]), may still write there ([`Core::may_write`]): a worker of one of its
//! turns that has not returned, or commands its last turn left running that are not known yet.
//! Points that got old are let go of when a turn ends, and once more in the background when the
//! engine starts ([`Engine::drop_old_points_at_start`]).

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::env::Env;
use crate::model::{Caller, Thread, ThreadRestore};
use crate::restore::{
    self, Ask, NO_POINT_TEXT, NOTHING_TO_UNDO_TEXT, POINT_DROPPED_TEXT, POINT_TOO_LARGE_TEXT,
    PointKind, PointState, Preview, RESTORE_BUSY_TEXT, RESTORE_DESKTOP_ONLY_TEXT,
    RESTORE_WAITING_TEXT, Refusal, Target,
};
use crate::store::RestorePoint;
use crate::worktrees::{COPY_DELETED_TEXT, COPY_MOVED_TEXT, NO_COPY_TEXT};

use super::commands::Ending;
use super::threads::load_visible_thread;
use super::{Core, Engine, EngineError, map_store_err};

/// A sentence as the engine's refusal.
fn invalid(text: &str) -> EngineError {
    EngineError::Invalid(text.to_owned())
}

/// Working copies are the desktop's to restore.
fn desktop_only(caller: &Caller) -> Result<(), EngineError> {
    match caller {
        Caller::Desktop => Ok(()),
        Caller::Device { .. } => Err(EngineError::Forbidden(RESTORE_DESKTOP_ONLY_TEXT.to_owned())),
    }
}

/// How long a thread's points are kept: at most its last `turns` turns, and at most `age`.
#[derive(Clone, Copy, Debug)]
pub(super) struct Keep {
    turns: i64,
    age: Duration,
}

impl Default for Keep {
    fn default() -> Self {
        Keep {
            turns: restore::KEEP_TURNS,
            age: restore::KEEP_AGE,
        }
    }
}

/// What a preview or a restore of one thread works on, read under the engine's lock.
struct Asked {
    /// The copy's folder, resolved and checked.
    copy: PathBuf,
    /// The folder of git's record of the copy, as kept when it was made.
    record: PathBuf,
    /// The turn whose start it puts back, with that point's commit; `None` for the undo.
    target: Option<(i64, String)>,
    /// The point Relay last left the copy as: the target of the restore that can be undone, or
    /// the end point of the thread's last turn.
    left: Option<String>,
    /// An earlier restore can still be undone.
    undoable: bool,
    /// The threads that may write in the copy, whose turns are held back while it is restored.
    writers: Vec<String>,
}

impl Asked {
    fn ask<'a>(&'a self, thread: &'a str) -> Ask<'a> {
        Ask {
            copy: &self.copy,
            record: &self.record,
            thread,
            target: match &self.target {
                Some((turn, commit)) => Target::Start {
                    turn: *turn,
                    commit,
                },
                None => Target::Recovery,
            },
            left: self.left.as_deref(),
            keeps_recovery: self.undoable,
        }
    }
}

/// What `restore.preview` answers.
pub(crate) struct RestorePreview {
    /// The turn as asked; `None` for the undo.
    pub turn: Option<i64>,
    pub preview: Preview,
    /// The turns after `turn` whose changes the restore also undoes; 0 for the undo.
    pub later_turns: i64,
}

impl Core {
    /// Refuses a restore of thread `thread`'s working copy now: [`RESTORE_BUSY_TEXT`] while any of
    /// `writers` may write in it ([`Core::may_write`]); and for a restore to a turn (`to_turn`)
    /// [`RESTORE_WAITING_TEXT`] while a message of the thread is queued or waits for a free slot,
    /// or the thread continues by itself later: that turn would take the restore's undo away.
    fn restore_free(
        &self,
        thread: &Thread,
        writers: &[Thread],
        to_turn: bool,
    ) -> Result<(), EngineError> {
        if writers.iter().any(|writer| self.may_write(writer)) {
            return Err(EngineError::Busy(RESTORE_BUSY_TEXT.to_owned()));
        }
        if to_turn
            && (self.is_waiting(&thread.id)
                || thread.continue_at.is_some()
                || self.continuations.contains_key(&thread.id)
                || !self
                    .store()?
                    .queued(&thread.id)
                    .map_err(map_store_err)?
                    .is_empty())
        {
            return Err(EngineError::Busy(RESTORE_WAITING_TEXT.to_owned()));
        }
        Ok(())
    }

    /// The commit of thread `thread_id`'s point of `turn`, when it was made.
    fn made_point(
        &self,
        thread_id: &str,
        turn: i64,
        kind: PointKind,
    ) -> Result<Option<String>, EngineError> {
        Ok(self
            .store()?
            .restore_point(thread_id, turn, kind)
            .map_err(map_store_err)?
            .filter(|point| point.state == PointState::Made)
            .and_then(|point| point.commit))
    }

    /// What a preview or a restore of thread `thread_id` that `caller` may see works on, checked
    /// now: its copy ([`NO_COPY_TEXT`], [`COPY_DELETED_TEXT`]); nothing of it runs or waits
    /// ([`Core::restore_free`]); its folder is used as a turn would use it (the sentences of
    /// [`Core::checked_thread_folder`]); and the point to put back: the start point of `turn`
    /// ([`NO_POINT_TEXT`], [`POINT_TOO_LARGE_TEXT`], [`POINT_DROPPED_TEXT`]), or for the undo
    /// the restore that can be undone ([`NOTHING_TO_UNDO_TEXT`]).
    fn restore_asked(
        &self,
        caller: &Caller,
        thread_id: &str,
        turn: Option<i64>,
    ) -> Result<(Thread, Asked), EngineError> {
        let thread = load_visible_thread(self, caller, thread_id)?;
        let Some(worktree) = &thread.worktree else {
            return Err(invalid(NO_COPY_TEXT));
        };
        if worktree.removed {
            return Err(invalid(COPY_DELETED_TEXT));
        }
        let writers = self.copy_writers(&thread)?;
        self.restore_free(&thread, &writers, turn.is_some())?;
        let copy = self
            .checked_thread_folder(&thread, false)?
            .map_err(invalid)?;
        // The folder was just found to be the copy whose record this is.
        let record = self
            .copy_record(thread_id)?
            .ok_or_else(|| invalid(COPY_MOVED_TEXT))?;
        let store = self.store()?;
        let target = match turn {
            Some(turn) => {
                let point = if (1..=thread.turn).contains(&turn) {
                    store
                        .restore_point(thread_id, turn, PointKind::Start)
                        .map_err(map_store_err)?
                } else {
                    None
                };
                match point {
                    Some(RestorePoint {
                        state: PointState::Made,
                        commit: Some(commit),
                        ..
                    }) => Some((turn, commit)),
                    Some(RestorePoint {
                        state: PointState::TooLarge,
                        ..
                    }) => return Err(invalid(POINT_TOO_LARGE_TEXT)),
                    Some(_) => return Err(invalid(NO_POINT_TEXT)),
                    None if turn >= 1
                        && turn <= store.restore_dropped(thread_id).map_err(map_store_err)? =>
                    {
                        return Err(invalid(POINT_DROPPED_TEXT));
                    }
                    None => return Err(invalid(NO_POINT_TEXT)),
                }
            }
            None if thread.restore.is_none() => return Err(invalid(NOTHING_TO_UNDO_TEXT)),
            None => None,
        };
        let left = match thread.restore {
            Some(done) => self.made_point(thread_id, done.turn, PointKind::Start)?,
            None => self.made_point(thread_id, thread.turn, PointKind::End)?,
        };
        let undoable = thread.restore.is_some();
        Ok((
            thread,
            Asked {
                copy,
                record,
                target,
                left,
                undoable,
                writers: writers.into_iter().map(|writer| writer.id).collect(),
            },
        ))
    }
}

/// Marks a thread while one of its points is being made ([`Core::making_points`]), and unmarks it
/// when dropped (outside the engine's lock).
struct Making<'a> {
    engine: &'a Engine,
    thread_id: String,
}

impl<'a> Making<'a> {
    /// Marks thread `thread_id` while the turn `token` still runs; `None` once it does not.
    fn begin(engine: &'a Engine, thread_id: &str, token: u64) -> Option<Self> {
        let mut core = engine.lock_core();
        if !core
            .running
            .get(thread_id)
            .is_some_and(|active| active.token == token)
        {
            return None;
        }
        *core.making_points.entry(thread_id.to_owned()).or_insert(0) += 1;
        Some(Making {
            engine,
            thread_id: thread_id.to_owned(),
        })
    }
}

impl Drop for Making<'_> {
    fn drop(&mut self) {
        let mut core = self.engine.lock_core();
        if let Some(count) = core.making_points.get_mut(&self.thread_id) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                core.making_points.remove(&self.thread_id);
            }
        }
    }
}

impl Engine {
    /// Overrides how long a thread's restore points are kept: at most its last `turns` turns and
    /// at most `age` (defaults [`restore::KEEP_TURNS`] and [`restore::KEEP_AGE`]). Intended for
    /// tests.
    pub fn set_restore_keep(&self, turns: i64, age: Duration) {
        self.lock_core().restore_keep = Keep { turns, age };
    }

    /// The start point of turn `turn` (token `token`) of thread `thread_id`, whose working copy
    /// is at `copy` (resolved and checked as the turn started), made by the turn's worker before
    /// its agent runs. The undo of the last restore ends here: when the thread had one
    /// (`ends_undo`), its recovery point is deleted first. Never fails or stops the turn; a point
    /// that cannot be made is kept as not made.
    pub(super) fn restore_point_at_start(
        &self,
        thread_id: &str,
        token: u64,
        turn: i64,
        copy: &Path,
        ends_undo: bool,
    ) {
        let Some(_making) = Making::begin(self, thread_id, token) else {
            return;
        };
        let env: Env = std::env::vars().collect();
        if ends_undo {
            let _ = contained(|| restore::delete_recovery(copy, thread_id, &env));
        }
        let made = contained(|| restore::make_point(copy, thread_id, turn, PointKind::Start, &env))
            .unwrap_or(Err(PointState::Failed));
        self.keep_point(thread_id, turn, PointKind::Start, made);
    }

    /// The end point of turn `turn` of thread `thread_id`, made by the turn's worker after its
    /// agent's run returned and before the turn is finished, while the turn still runs; then the
    /// points that got old are let go of. Never fails the turn. A command the turn left running
    /// in the background may still write in the copy after this point.
    pub(super) fn restore_point_at_end(&self, thread_id: &str, token: u64, turn: i64, copy: &Path) {
        let Some(making) = Making::begin(self, thread_id, token) else {
            return;
        };
        let env: Env = std::env::vars().collect();
        let made = contained(|| restore::make_point(copy, thread_id, turn, PointKind::End, &env))
            .unwrap_or(Err(PointState::Failed));
        self.keep_point(thread_id, turn, PointKind::End, made);
        let _ = contained(|| self.drop_old_points(thread_id, copy, &env));
        drop(making);
    }

    /// Lets go once, on a thread of its own and outside the engine's lock, of the restore points
    /// that got old while Relay was closed or their sessions were idle: for every session with a
    /// live working copy whose folder is still the copy, as the end of a turn does. Called when
    /// the engine starts.
    pub(super) fn drop_old_points_at_start(&self) {
        let engine = self.self_weak.clone();
        let spawned = std::thread::Builder::new()
            .name("relay-restore-points".to_owned())
            .spawn(move || {
                let copies: Vec<(String, PathBuf)> = {
                    let Some(engine) = engine.upgrade() else {
                        return;
                    };
                    let core = engine.lock_core();
                    let Ok(store) = core.store() else {
                        return;
                    };
                    let Ok(threads) = store.threads(true) else {
                        return;
                    };
                    threads
                        .iter()
                        .filter(|thread| {
                            thread
                                .worktree
                                .as_ref()
                                .is_some_and(|worktree| !worktree.removed)
                                && store
                                    .restore_points(&thread.id)
                                    .is_ok_and(|points| !points.is_empty())
                        })
                        .filter_map(|thread| match core.checked_thread_folder(thread, false) {
                            Ok(Ok(folder)) => Some((thread.id.clone(), folder)),
                            _ => None,
                        })
                        .collect()
                };
                let env: Env = std::env::vars().collect();
                for (thread_id, folder) in copies {
                    let Some(engine) = engine.upgrade() else {
                        return;
                    };
                    if engine.lock_core().shutting_down {
                        return;
                    }
                    let _ = contained(|| engine.drop_old_points(&thread_id, &folder, &env));
                }
            });
        if let Err(err) = spawned {
            eprintln!("Relay could not look for old restore points: {err}");
        }
    }

    /// Keeps what became of a point in the store; a store that refuses is only logged.
    fn keep_point(
        &self,
        thread_id: &str,
        turn: i64,
        kind: PointKind,
        made: Result<String, PointState>,
    ) {
        let core = self.lock_core();
        let Ok(store) = core.store() else {
            return;
        };
        let (commit, state) = match made {
            Ok(commit) => (Some(commit), PointState::Made),
            Err(state) => (None, state),
        };
        let point = RestorePoint {
            thread_id: thread_id.to_owned(),
            turn,
            kind,
            commit,
            state,
            at: store.now(),
        };
        if let Err(err) = store.save_restore_point(&point) {
            eprintln!("Relay could not keep a restore point of session {thread_id}: {err}");
        }
    }

    /// Lets go of thread `thread_id`'s points that got old: those of turns before its last
    /// [`Keep::turns`], and of turns whose points are older than [`Keep::age`]. Their refs go in
    /// one batch first; their rows only once the refs are gone.
    fn drop_old_points(&self, thread_id: &str, copy: &Path, env: &Env) {
        let upto = {
            let core = self.lock_core();
            let Ok(store) = core.store() else {
                return;
            };
            let (Ok(Some(thread)), Ok(points)) =
                (store.thread(thread_id), store.restore_points(thread_id))
            else {
                return;
            };
            let keep = core.restore_keep;
            let oldest = store.now() - i64::try_from(keep.age.as_millis()).unwrap_or(i64::MAX);
            let by_age = points
                .iter()
                .filter(|point| point.at < oldest)
                .map(|point| point.turn)
                .max()
                .unwrap_or(0);
            let upto = (thread.turn - keep.turns).max(by_age);
            if !points.iter().any(|point| point.turn <= upto) {
                return;
            }
            upto
        };
        if !restore::delete_points(copy, thread_id, Some(upto), env) {
            eprintln!("Relay could not delete the old restore points of session {thread_id}.");
            return;
        }
        let core = self.lock_core();
        if let Ok(store) = core.store() {
            let _ = store.drop_restore_points(thread_id, upto);
        }
    }

    /// `restore.preview`: what putting thread `thread_id`'s working copy back as it was before
    /// turn `turn` would do now, or undoing the last restore without `turn`. git runs outside the
    /// engine's lock.
    pub(crate) fn restore_preview_for(
        &self,
        caller: &Caller,
        thread_id: &str,
        turn: Option<i64>,
        env: &Env,
    ) -> Result<RestorePreview, EngineError> {
        desktop_only(caller)?;
        let (thread, asked) = self.lock_core().restore_asked(caller, thread_id, turn)?;
        let preview = restore::preview(&asked.ask(thread_id), env).map_err(refused)?;
        Ok(RestorePreview {
            turn,
            preview,
            later_turns: turn.map_or(0, |turn| thread.turn - turn),
        })
    }

    /// `restore.apply`: puts thread `thread_id`'s working copy back as it was before turn `turn`,
    /// or undoes the last restore without `turn`, when it is still as the owner was shown
    /// (`fingerprint`). Everything the preview checks is checked again while the thread's turns
    /// are held back; git then runs outside the engine's lock. A restore that is done, or done
    /// part way (marked [`ThreadRestore::partial`]), can be undone (`thread.restore`); an undo
    /// that is done clears it, and one done part way keeps it, marked as part way, so it can be
    /// tried again. It is kept as part way before the copy is first changed, so that Relay ending
    /// in the middle never leaves a changed copy without its undo.
    pub(crate) fn restore_apply_for(
        &self,
        caller: &Caller,
        thread_id: &str,
        turn: Option<i64>,
        fingerprint: &str,
        env: &Env,
    ) -> Result<Thread, EngineError> {
        desktop_only(caller)?;
        let _one_at_a_time = self.lock_worktree_git();
        let (thread, asked, holds) = {
            let mut core = self.lock_core();
            let (thread, asked) = core.restore_asked(caller, thread_id, turn)?;
            // From here until git is done, no turn of those threads starts; nothing it checked
            // can change while the lock is held.
            let holds: Vec<Ending<'_>> = asked
                .writers
                .iter()
                .map(|writer| Ending::hold(self, &mut core, writer))
                .collect();
            (thread, asked, holds)
        };
        // The restore that can be undone from now on, `partial` or done; `None` when it was undone.
        let keep = |core: &Core, partial: Option<bool>| {
            let store = core.store()?;
            let undone = thread.restore.map(|restore| restore.turn);
            let restore = turn
                .or(undone)
                .zip(partial)
                .map(|(turn, partial)| ThreadRestore {
                    turn,
                    at: store.now(),
                    partial,
                });
            store
                .set_thread_restore(thread_id, restore)
                .map_err(map_store_err)
        };
        let outcome = restore::apply(
            &asked.ask(thread_id),
            fingerprint,
            || keep(&self.lock_core(), Some(true)).is_ok(),
            env,
        );
        let ended = match (&outcome, turn) {
            (Ok(()), None) => Some(None),
            (Ok(()), Some(_)) => Some(Some(false)),
            (Err(Refusal::PartWay), _) => Some(Some(true)),
            // Refused before anything was changed or kept.
            _ => None,
        };
        let saved = ended.map(|partial| {
            let mut core = self.lock_core();
            let thread = keep(&core, partial)?;
            core.emit_thread_upsert(thread.clone());
            Ok::<Thread, EngineError>(thread)
        });
        // Turns of those threads may start again.
        drop(holds);
        outcome.map_err(refused)?;
        saved.unwrap_or(Err(EngineError::NotFound))
    }
}

/// A refusal of the git side as the engine's.
fn refused(refusal: Refusal) -> EngineError {
    invalid(refusal.text())
}

/// Runs `f`, a panic in it contained to it: `None` then.
fn contained<R>(f: impl FnOnce() -> R) -> Option<R> {
    relay_core::panic_containment::contain(std::panic::AssertUnwindSafe(f)).ok()
}
