//! Durable SQLite store for Relay agent projects, threads, items, messages and attachments.

use std::collections::HashSet;
use std::ffi::OsString;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use relay_core::clock::now_ms;
use relay_core::fs_util::{create_new_private, create_private_dir_all, set_mode};
use relay_core::process_lock::{LockBy, LockInfo, ProcessLock, ProcessLockError};
use rusqlite::{
    Connection, OpenFlags, OptionalExtension, Row, Transaction, TransactionBehavior, params,
};

use crate::model::{
    AccessMode, Agent, Attachment, Failure, Item, ItemKind, ItemStatus, Message, MessageState,
    Project, Thread, ThreadRestore, ThreadState, ThreadWorktree, TurnOptions, new_id,
};
use crate::restore::{PointKind, PointState};
use crate::search::{
    MIN_MESSAGE_QUERY_CHARS, fts_phrase, item_text, searchable, snippet as snippet_around,
};

pub const SCHEMA_VERSION: i64 = 13;

/// A migration step to a version; it gets the time it runs at.
type Migration = (i64, fn(&Transaction<'_>, i64) -> Result<(), StoreError>);

const MIGRATIONS: &[Migration] = &[
    (1, migrate_v1),
    (2, migrate_v2),
    (3, migrate_v3),
    (4, migrate_v4),
    (5, migrate_v5),
    (6, migrate_v6),
    (7, migrate_v7),
    (8, migrate_v8),
    (9, migrate_v9),
    (10, migrate_v10),
    (11, migrate_v11),
    (12, migrate_v12),
    (13, migrate_v13),
];

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("Another Relay process owns the sessions store (pid {}).", .0.pid)]
    Busy(LockInfo),
    #[error(
        "The sessions store schema version {found} is newer than supported version {supported}."
    )]
    Newer { found: i64, supported: i64 },
    #[error("Not found: {0}")]
    NotFound(&'static str),
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Sql(#[from] rusqlite::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error("Corrupt store data: {0}")]
    Corrupt(String),
    /// Adding an attachment would go over one of its budgets; nothing was added.
    #[error("Over the attachment budget: {0:?}")]
    OverBudget(Budget),
    /// The attachment is carried by a message, so it cannot be removed.
    #[error("The attachment belongs to a message")]
    Owned,
}

/// The budget of unsent attachments an add would go over.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Budget {
    /// Unsent attachments of one thread, by count.
    Thread,
    /// Unsent attachments of the whole store, by bytes.
    Store,
    /// Unsent attachments added by one paired device, by bytes.
    Device,
}

/// The limits [`Store::insert_attachment`] checks, all over unsent attachments only.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AttachmentBudgets {
    pub per_thread: i64,
    pub total_bytes: i64,
    pub per_device_bytes: i64,
}

/// An attachment whose file is already written at [`Store::attachment_file`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewAttachment<'a> {
    pub id: &'a str,
    pub thread_id: &'a str,
    pub name: &'a str,
    pub mime: &'a str,
    pub bytes: i64,
    /// The paired device that added it; none for the desktop.
    pub device: Option<&'a str>,
}

/// What [`Store::sweep_orphans`] removed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OrphanSweep {
    /// Attachment rows whose file was gone.
    pub rows: usize,
    /// Files under the attachments folder with no row.
    pub files: usize,
}

/// The working copy a new thread runs in ([`Store::create_thread_in`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewWorktree {
    /// Its folder, as Relay made it.
    pub path: String,
    /// `relay/<name>`.
    pub branch: String,
    /// The full id of the commit it started from.
    pub base: String,
    /// Where its folder resolved once made, every link followed.
    pub real_path: String,
    /// The folder of git's record of it (`<common>/worktrees/<id>`), resolved once made.
    pub record: String,
}

/// A restore point of a thread's working copy, as the store keeps it beside its ref
/// ([`crate::restore`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RestorePoint {
    pub thread_id: String,
    pub turn: i64,
    pub kind: PointKind,
    /// The commit `C`, when it was made.
    pub commit: Option<String>,
    pub state: PointState,
    /// When it was made or given up on, Unix ms.
    pub at: i64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct NewThread {
    pub project_id: String,
    pub agent: Agent,
    pub account_id: Option<String>,
    pub account_name: Option<String>,
    pub native_id: Option<String>,
    pub title: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub access: AccessMode,
}

/// What [`Store::import_thread`] did.
#[derive(Clone, Debug, PartialEq)]
pub enum Imported {
    /// The new thread and its items, in order.
    Created {
        thread: Box<Thread>,
        items: Vec<Item>,
    },
    /// A thread already carries that conversation: its id. Nothing was written.
    Exists(String),
}

/// What a thread that continues by itself runs at its time ([`Store::set_continuation`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ContinueTarget {
    /// The waiting message with this id runs, as `thread.resume` runs it.
    Waiting(String),
    /// The message with this id, whose turn hit the limit, is sent again with the thread's own
    /// settings.
    Retry(String),
}

/// A thread's continuation as the store keeps it: when, who asked (`by`, a paired device; none:
/// the desktop), exactly what runs then, and whether full access was confirmed for it when it
/// was asked for (that confirmation lasts as long as the continuation, never beyond).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Continuation {
    pub thread_id: String,
    pub at: i64,
    pub by: Option<String>,
    pub target: ContinueTarget,
    pub full: bool,
}

/// What [`Store::start_turn`] saved.
#[derive(Clone, Debug, PartialEq)]
pub struct StartedTurn {
    pub thread: Thread,
    pub item: Item,
    pub message: Message,
}

/// The end of a turn, saved by [`Store::end_turn`].
#[derive(Clone, Debug)]
pub struct TurnEnding<'a> {
    /// The thread as it is saved: its state, error, unread mark and activity time.
    pub thread: &'a Thread,
    /// The turn the new items belong to.
    pub turn: i64,
    pub message_id: &'a str,
    pub message_state: MessageState,
    /// Items of the turn still to be saved.
    pub items: &'a [Item],
    /// New completed items, appended in this order (the turn summary, a notice).
    pub appended: Vec<ItemKind>,
}

/// What [`Store::end_turn`] saved.
#[derive(Clone, Debug, PartialEq)]
pub struct EndedTurn {
    pub items: Vec<Item>,
    pub appended: Vec<Item>,
    pub message: Message,
    pub thread: Thread,
}

/// A user or assistant message [`Store::search`] found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MessageHit {
    pub thread_id: String,
    pub item_id: String,
    /// Up to [`crate::search::SNIPPET_CHARS`] characters around the first match, on one line.
    pub snippet: String,
    /// When the item was written, Unix ms.
    pub at: i64,
}

/// What [`Store::search`] found: thread ids by title, and messages, newest first.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SearchHits {
    pub threads: Vec<String>,
    pub messages: Vec<MessageHit>,
}

/// A thread's folder of images that a removal could not delete once the thread's rows were gone
/// ([`Store::remove_thread`], [`Store::remove_project`]). The removal itself stands; the sweep
/// as a store is opened by the engine ([`Store::sweep_orphans`]) removes the files the folder
/// still holds, and the folder once it is empty.
#[derive(Debug)]
pub struct Leftover {
    pub path: PathBuf,
    pub error: io::Error,
}

struct LockGuard(ProcessLock);

impl Drop for LockGuard {
    fn drop(&mut self) {
        self.0.release();
    }
}

/// Test seam failing a number of operations with a synthetic I/O error after skipping some.
#[derive(Default)]
struct FaultHook {
    // Fast path: unset while no fault is armed.
    armed: AtomicBool,
    left: Mutex<Option<(usize, usize)>>,
}

impl FaultHook {
    fn arm(&self, skip: usize, count: usize) {
        let mut left = self.left.lock().unwrap_or_else(|e| e.into_inner());
        if count == 0 {
            *left = None;
            self.armed.store(false, Ordering::Release);
        } else {
            *left = Some((skip, count));
            self.armed.store(true, Ordering::Release);
        }
    }

    fn check(&self) -> Result<(), StoreError> {
        if !self.armed.load(Ordering::Acquire) {
            return Ok(());
        }
        let mut left = self.left.lock().unwrap_or_else(|e| e.into_inner());
        let Some((skip, count)) = left.as_mut() else {
            self.armed.store(false, Ordering::Release);
            return Ok(());
        };
        if *skip > 0 {
            *skip -= 1;
            return Ok(());
        }
        if *count > 0 {
            *count -= 1;
            if *count == 0 {
                *left = None;
                self.armed.store(false, Ordering::Release);
            }
            return Err(StoreError::Io(io::Error::other(
                "injected store write failure",
            )));
        }
        *left = None;
        self.armed.store(false, Ordering::Release);
        Ok(())
    }
}

pub struct Store {
    dir: PathBuf,
    clock: fn() -> i64,
    // Test seams for injecting write failures: before a write transaction, and between the
    // steps of a turn's start or end.
    write_faults: FaultHook,
    step_faults: FaultHook,
    // Test seam: milliseconds every write transaction waits first.
    write_delay_ms: AtomicU64,
    // Declared before `_lock` so SQLite closes before `owner.lock` is released.
    conn: Mutex<Connection>,
    /// A read-only connection of its own for `search` ([`Store::searcher`]).
    searcher: Searcher,
    _lock: LockGuard,
}

/// Searches the store over a read-only connection of its own: a search reads beside the writes
/// (the database is in WAL mode) and needs neither the store's connection nor the engine's lock.
#[derive(Clone)]
pub struct Searcher {
    conn: Arc<Mutex<Connection>>,
}

impl Searcher {
    /// The titles and messages holding `query`, as [`Store::search`] answers them.
    pub fn search(
        &self,
        query: &str,
        limit: usize,
        only: Option<&[String]>,
        hidden: &[String],
    ) -> Result<SearchHits, StoreError> {
        let mut conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let tx = conn.transaction_with_behavior(TransactionBehavior::Deferred)?;
        let hits = search_in(&tx, query, limit, only, hidden)?;
        tx.commit()?;
        Ok(hits)
    }
}

impl Store {
    pub fn open(dir: &Path, by: LockBy) -> Result<Store, StoreError> {
        Store::open_with(dir, by, now_ms)
    }

    pub fn open_with(dir: &Path, by: LockBy, clock: fn() -> i64) -> Result<Store, StoreError> {
        create_private_dir_all(dir)?;
        set_mode(dir, 0o700)?;

        let lock = ProcessLock::new(dir.join("owner.lock"), by);
        match lock.try_acquire("sessions") {
            Ok(()) => {}
            Err(ProcessLockError::Busy(busy)) => return Err(StoreError::Busy(busy.holder)),
            Err(ProcessLockError::Io(err)) => return Err(StoreError::Io(err)),
        }
        let lock = LockGuard(lock);

        let db_path = dir.join("sessions.db");
        // Create the db file privately before SQLite opens it so `-wal` and `-shm` inherit 0600.
        match create_new_private(&db_path) {
            Ok(_file) => {}
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(StoreError::Io(err)),
        }
        set_mode(&db_path, 0o600)?;

        let mut conn = Connection::open(&db_path)?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA foreign_keys = ON;
             PRAGMA synchronous = NORMAL;",
        )?;

        migrate(&mut conn, clock())?;
        tighten_sqlite_sidecars(&db_path)?;
        let reader = Connection::open_with_flags(
            &db_path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;

        Ok(Store {
            dir: dir.to_path_buf(),
            clock,
            write_faults: FaultHook::default(),
            step_faults: FaultHook::default(),
            write_delay_ms: AtomicU64::new(0),
            conn: Mutex::new(conn),
            searcher: Searcher {
                conn: Arc::new(Mutex::new(reader)),
            },
            _lock: lock,
        })
    }

    /// Test seam: after skipping `skip` write transactions, fail the next `count` write
    /// transactions with a synthetic I/O error. Pass `count == 0` to clear.
    #[doc(hidden)]
    pub fn fail_writes_after(&self, skip: usize, count: usize) {
        self.write_faults.arm(skip, count);
    }

    /// Test seam: after skipping `skip` steps of [`Store::start_turn`] and [`Store::end_turn`]
    /// (each statement of them is one step, the last one just before the commit), fail the next
    /// `count` steps with a synthetic I/O error. Pass `count == 0` to clear.
    #[doc(hidden)]
    pub fn fail_steps_after(&self, skip: usize, count: usize) {
        self.step_faults.arm(skip, count);
    }

    /// Test seam: every later write transaction waits `delay` first, as on a slow disk.
    #[doc(hidden)]
    pub fn slow_writes(&self, delay: Duration) {
        let ms = u64::try_from(delay.as_millis()).unwrap_or(u64::MAX);
        self.write_delay_ms.store(ms, Ordering::Release);
    }

    fn check_write_failure(&self) -> Result<(), StoreError> {
        let delay = self.write_delay_ms.load(Ordering::Acquire);
        if delay > 0 {
            std::thread::sleep(Duration::from_millis(delay));
        }
        self.write_faults.check()
    }

    pub fn now(&self) -> i64 {
        (self.clock)()
    }

    /// The folder for what running turns pass through files. It lies here, not among the
    /// temporary files, where every agent whose sandbox lets it write may leave some.
    pub fn runs_folder(&self) -> PathBuf {
        self.dir.join("runs")
    }

    fn lock_conn(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn with_tx<T>(
        &self,
        behavior: TransactionBehavior,
        body: impl FnOnce(&Transaction<'_>) -> Result<T, StoreError>,
    ) -> Result<T, StoreError> {
        if matches!(behavior, TransactionBehavior::Immediate) {
            self.check_write_failure()?;
        }
        let mut conn = self.lock_conn();
        let tx = conn.transaction_with_behavior(behavior)?;
        let result = body(&tx)?;
        tx.commit()?;
        Ok(result)
    }

    pub fn add_project(&self, path: impl AsRef<Path>) -> Result<Project, StoreError> {
        let (clean_path, name) = normalize_project_path(path.as_ref());
        self.with_tx(TransactionBehavior::Immediate, |tx| {
            if let Some(existing) = tx
                .query_row(
                    "SELECT id, path, name, phone, created_at FROM projects WHERE path = ?1",
                    [&clean_path],
                    row_to_project,
                )
                .optional()?
            {
                return Ok(existing);
            }
            // Where the path leads now: a turn refuses a folder that later leads elsewhere.
            let real_path = real_folder(Path::new(&clean_path));
            let project = Project {
                id: new_id(),
                path: clean_path,
                name,
                phone: false,
                created_at: (self.clock)(),
                missing: false,
            };
            tx.execute(
                "INSERT INTO projects (id, path, name, phone, created_at, real_path)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    project.id,
                    project.path,
                    project.name,
                    project.phone,
                    project.created_at,
                    real_path
                ],
            )?;
            Ok(project)
        })
    }

    pub fn project(&self, id: &str) -> Result<Option<Project>, StoreError> {
        self.with_tx(TransactionBehavior::Deferred, |tx| {
            tx.query_row(
                "SELECT id, path, name, phone, created_at FROM projects WHERE id = ?1",
                [id],
                row_to_project,
            )
            .optional()
            .map_err(StoreError::Sql)
        })
    }

    pub fn projects(&self) -> Result<Vec<Project>, StoreError> {
        self.with_tx(TransactionBehavior::Deferred, |tx| {
            let mut stmt = tx.prepare(
                "SELECT id, path, name, phone, created_at
                 FROM projects
                 ORDER BY created_at ASC, id ASC",
            )?;
            let rows = stmt.query_map([], row_to_project)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(StoreError::Sql)
        })
    }

    /// The folder project `id`'s path led to when it was added (resolved, every link followed);
    /// `None` when it could not be resolved then.
    pub fn project_real_path(&self, id: &str) -> Result<Option<String>, StoreError> {
        self.with_tx(TransactionBehavior::Deferred, |tx| {
            tx.query_row(
                "SELECT real_path FROM projects WHERE id = ?1",
                [id],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()?
            .ok_or(StoreError::NotFound("project"))
        })
    }

    /// Records where project `id`'s path leads, for a project that had nothing recorded.
    pub fn set_project_real_path(&self, id: &str, real_path: &str) -> Result<(), StoreError> {
        self.with_tx(TransactionBehavior::Immediate, |tx| {
            let changed = tx.execute(
                "UPDATE projects SET real_path = ?2 WHERE id = ?1 AND real_path IS NULL",
                params![id, real_path],
            )?;
            if changed == 0 {
                ensure_project_exists(tx, id)?;
            }
            Ok(())
        })
    }

    pub fn set_project_phone(&self, id: &str, phone: bool) -> Result<Project, StoreError> {
        self.with_tx(TransactionBehavior::Immediate, |tx| {
            let changed = tx.execute(
                "UPDATE projects SET phone = ?2 WHERE id = ?1",
                params![id, phone],
            )?;
            if changed == 0 {
                return Err(StoreError::NotFound("project"));
            }
            tx.query_row(
                "SELECT id, path, name, phone, created_at FROM projects WHERE id = ?1",
                [id],
                row_to_project,
            )
            .map_err(StoreError::Sql)
        })
    }

    /// Removes a project with its threads. Once their rows are gone the removal stands: the
    /// folders of images it could not delete then come back as [`Leftover`]s, not as an error.
    pub fn remove_project(&self, id: &str) -> Result<Vec<Leftover>, StoreError> {
        self.check_write_failure()?;
        let mut conn = self.lock_conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let thread_ids = {
            let mut stmt = tx.prepare("SELECT id FROM threads WHERE project_id = ?1")?;
            let rows = stmt.query_map([id], |row| row.get::<_, String>(0))?;
            rows.collect::<Result<Vec<_>, _>>()?
        };
        let changed = tx.execute("DELETE FROM projects WHERE id = ?1", [id])?;
        if changed == 0 {
            return Err(StoreError::NotFound("project"));
        }
        tx.commit()?;
        Ok(thread_ids
            .iter()
            .filter_map(|thread_id| remove_dir_if_present(&self.thread_attachments_dir(thread_id)))
            .collect())
    }

    pub fn create_thread(&self, new_thread: NewThread) -> Result<Thread, StoreError> {
        self.with_tx(TransactionBehavior::Immediate, |tx| {
            let now = (self.clock)();
            insert_thread_tx(tx, (now, now), new_thread, false)
        })
    }

    /// [`Store::create_thread`] for a thread that runs in the working copy `worktree` Relay just
    /// made for it, kept with the thread in the same step.
    pub fn create_thread_in(
        &self,
        new_thread: NewThread,
        worktree: &NewWorktree,
    ) -> Result<Thread, StoreError> {
        self.with_tx(TransactionBehavior::Immediate, |tx| {
            let now = (self.clock)();
            let mut thread = insert_thread_tx(tx, (now, now), new_thread, false)?;
            tx.execute(
                "UPDATE threads SET worktree_path = ?2, worktree_branch = ?3, worktree_base = ?4,
                        worktree_removed = 0, worktree_real_path = ?5, worktree_record = ?6
                 WHERE id = ?1",
                params![
                    thread.id,
                    worktree.path,
                    worktree.branch,
                    worktree.base,
                    worktree.real_path,
                    worktree.record
                ],
            )?;
            thread.worktree = Some(ThreadWorktree {
                path: worktree.path.clone(),
                branch: worktree.branch.clone(),
                base: worktree.base.clone(),
                removed: false,
            });
            Ok(thread)
        })
    }

    /// [`Store::create_thread`] for a sub-session of thread `parent_id`, which it is kept from
    /// phones with.
    pub fn create_sub_thread(
        &self,
        new_thread: NewThread,
        parent_id: &str,
    ) -> Result<Thread, StoreError> {
        self.with_tx(TransactionBehavior::Immediate, |tx| {
            let now = (self.clock)();
            let parent = load_thread(tx, parent_id)?.ok_or(StoreError::NotFound("thread"))?;
            let mut thread = insert_thread_tx(tx, (now, now), new_thread, parent.not_for_phones)?;
            tx.execute(
                "UPDATE threads SET parent_id = ?2 WHERE id = ?1",
                [&thread.id, parent_id],
            )?;
            thread.parent_id = Some(parent.id);
            Ok(thread)
        })
    }

    /// The sub-sessions of thread `parent_id`, in the order they were made.
    pub fn sub_threads(&self, parent_id: &str) -> Result<Vec<Thread>, StoreError> {
        self.with_tx(TransactionBehavior::Deferred, |tx| {
            let mut stmt = tx.prepare(
                "SELECT id FROM threads WHERE parent_id = ?1 ORDER BY created_at, rowid",
            )?;
            let ids = stmt
                .query_map([parent_id], |row| row.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?;
            ids.iter()
                .filter_map(|id| load_thread(tx, id).transpose())
                .collect()
        })
    }

    /// The thread of `agent` that was last used in project `project_id`, archived ones too, and
    /// no sub-session: what the owner chose for that agent there.
    pub fn last_used(&self, project_id: &str, agent: Agent) -> Result<Option<Thread>, StoreError> {
        self.with_tx(TransactionBehavior::Deferred, |tx| {
            let id: Option<String> = tx
                .query_row(
                    "SELECT id FROM threads
                     WHERE project_id = ?1 AND agent = ?2 AND parent_id IS NULL
                     ORDER BY updated_at DESC, rowid DESC LIMIT 1",
                    [project_id, agent.as_str()],
                    |row| row.get(0),
                )
                .optional()?;
            match id {
                Some(id) => load_thread(tx, &id),
                None => Ok(None),
            }
        })
    }

    /// The last work thread `parent_id` gave to its sub-session `child_id`.
    pub fn last_delegation(
        &self,
        parent_id: &str,
        child_id: &str,
    ) -> Result<Option<Item>, StoreError> {
        self.with_tx(TransactionBehavior::Deferred, |tx| {
            let mut stmt = tx.prepare(
                "SELECT id, thread_id, seq, turn, status, kind_json, created_at, updated_at
                 FROM items
                 WHERE thread_id = ?1 AND kind_type = 'delegation'
                 ORDER BY seq DESC",
            )?;
            let mut rows = stmt.query([parent_id])?;
            while let Some(row) = rows.next()? {
                let item = row_to_item(row)?;
                if matches!(&item.kind, ItemKind::Delegation { child_id: of, .. } if of == child_id)
                {
                    return Ok(Some(item));
                }
            }
            Ok(None)
        })
    }

    /// The agent's last message in turn `turn` of thread `thread_id`.
    pub fn last_words(&self, thread_id: &str, turn: i64) -> Result<Option<String>, StoreError> {
        self.with_tx(TransactionBehavior::Deferred, |tx| {
            let mut stmt = tx.prepare(
                "SELECT kind_json FROM items
                 WHERE thread_id = ?1 AND turn = ?2 AND kind_type = 'assistant-message'
                 ORDER BY seq DESC",
            )?;
            let mut rows = stmt.query(params![thread_id, turn])?;
            while let Some(row) = rows.next()? {
                if let ItemKind::AssistantMessage { text, .. } =
                    serde_json::from_str(&row.get::<_, String>(0)?)?
                    && !text.trim().is_empty()
                {
                    return Ok(Some(text));
                }
            }
            Ok(None)
        })
    }

    /// Where thread `id`'s working copy resolved when it was made (every link followed); `None`
    /// for a thread without one. Never sent: a turn's check compares against it.
    pub fn worktree_real_path(&self, id: &str) -> Result<Option<String>, StoreError> {
        self.with_tx(TransactionBehavior::Deferred, |tx| {
            tx.query_row(
                "SELECT worktree_real_path FROM threads WHERE id = ?1",
                [id],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()?
            .ok_or(StoreError::NotFound("thread"))
        })
    }

    /// The folder of git's record of thread `id`'s working copy, as kept when it was made (or found
    /// again when the store was moved to version 12); `None` for a thread without one, or for a
    /// copy made before whose record could not be found. Never sent.
    pub fn worktree_record(&self, id: &str) -> Result<Option<String>, StoreError> {
        self.with_tx(TransactionBehavior::Deferred, |tx| {
            tx.query_row(
                "SELECT worktree_record FROM threads WHERE id = ?1",
                [id],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()?
            .ok_or(StoreError::NotFound("thread"))
        })
    }

    /// Marks thread `id`'s working copy as deleted ([`ThreadWorktree::removed`]), and lets go of
    /// its restore points and of a restore that could be undone ([`Thread::restore`]): they were
    /// of the copy. Nothing else of the thread changes. [`Store::save_thread`] never changes its
    /// working copy.
    pub fn set_worktree_removed(&self, id: &str) -> Result<Thread, StoreError> {
        self.with_tx(TransactionBehavior::Immediate, |tx| {
            let changed = tx.execute(
                "UPDATE threads SET worktree_removed = 1, restore_turn = NULL, restore_at = NULL,
                        restore_partial = NULL
                 WHERE id = ?1 AND worktree_path IS NOT NULL",
                [id],
            )?;
            if changed == 0 {
                return Err(StoreError::NotFound("thread"));
            }
            tx.execute("DELETE FROM restore_points WHERE thread_id = ?1", [id])?;
            load_thread(tx, id)?.ok_or(StoreError::NotFound("thread"))
        })
    }

    /// Keeps `point` for its thread and turn, in place of one kept before for the same turn and
    /// kind.
    pub fn save_restore_point(&self, point: &RestorePoint) -> Result<(), StoreError> {
        self.with_tx(TransactionBehavior::Immediate, |tx| {
            ensure_thread_exists(tx, &point.thread_id)?;
            tx.execute(
                "INSERT INTO restore_points (thread_id, turn, kind, commit_id, state, at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(thread_id, turn, kind) DO UPDATE SET
                     commit_id = excluded.commit_id, state = excluded.state, at = excluded.at",
                params![
                    point.thread_id,
                    point.turn,
                    point.kind.as_str(),
                    point.commit,
                    point.state.as_str(),
                    point.at
                ],
            )?;
            Ok(())
        })
    }

    /// Thread `thread_id`'s point of `turn`, when one is kept.
    pub fn restore_point(
        &self,
        thread_id: &str,
        turn: i64,
        kind: PointKind,
    ) -> Result<Option<RestorePoint>, StoreError> {
        self.with_tx(TransactionBehavior::Deferred, |tx| {
            let mut stmt = tx.prepare(
                "SELECT thread_id, turn, kind, commit_id, state, at FROM restore_points
                 WHERE thread_id = ?1 AND turn = ?2 AND kind = ?3",
            )?;
            let mut rows = stmt.query(params![thread_id, turn, kind.as_str()])?;
            match rows.next()? {
                Some(row) => Ok(Some(row_to_restore_point(row)?)),
                None => Ok(None),
            }
        })
    }

    /// Every point kept of thread `thread_id`, by turn, each turn's start first.
    pub fn restore_points(&self, thread_id: &str) -> Result<Vec<RestorePoint>, StoreError> {
        self.with_tx(TransactionBehavior::Deferred, |tx| {
            let mut stmt = tx.prepare(
                "SELECT thread_id, turn, kind, commit_id, state, at FROM restore_points
                 WHERE thread_id = ?1
                 ORDER BY turn, CASE kind WHEN 'start' THEN 0 ELSE 1 END",
            )?;
            let mut rows = stmt.query([thread_id])?;
            let mut out = Vec::new();
            while let Some(row) = rows.next()? {
                out.push(row_to_restore_point(row)?);
            }
            Ok(out)
        })
    }

    /// Lets go of thread `thread_id`'s points of every turn up to `upto` (their refs were deleted)
    /// and remembers that turns up to it had theirs let go of when they got old
    /// ([`Store::restore_dropped`]); how many were let go of.
    pub fn drop_restore_points(&self, thread_id: &str, upto: i64) -> Result<usize, StoreError> {
        self.with_tx(TransactionBehavior::Immediate, |tx| {
            ensure_thread_exists(tx, thread_id)?;
            let dropped = tx.execute(
                "DELETE FROM restore_points WHERE thread_id = ?1 AND turn <= ?2",
                params![thread_id, upto],
            )?;
            tx.execute(
                "UPDATE threads SET restore_dropped = MAX(COALESCE(restore_dropped, 0), ?2)
                 WHERE id = ?1",
                params![thread_id, upto],
            )?;
            Ok(dropped)
        })
    }

    /// The newest turn of thread `thread_id` whose points were let go of when they got old; 0
    /// when none were.
    pub fn restore_dropped(&self, thread_id: &str) -> Result<i64, StoreError> {
        self.with_tx(TransactionBehavior::Deferred, |tx| {
            tx.query_row(
                "SELECT COALESCE(restore_dropped, 0) FROM threads WHERE id = ?1",
                [thread_id],
                |row| row.get::<_, i64>(0),
            )
            .optional()?
            .ok_or(StoreError::NotFound("thread"))
        })
    }

    /// Keeps the restore of thread `id`'s working copy that can be undone ([`Thread::restore`]);
    /// `None` clears it. Nothing else of the thread changes; [`Store::save_thread`] never changes
    /// it, and the start of the thread's next turn clears it ([`Store::start_turn`]).
    pub fn set_thread_restore(
        &self,
        id: &str,
        restore: Option<ThreadRestore>,
    ) -> Result<Thread, StoreError> {
        self.with_tx(TransactionBehavior::Immediate, |tx| {
            let changed = tx.execute(
                "UPDATE threads SET restore_turn = ?2, restore_at = ?3, restore_partial = ?4
                 WHERE id = ?1",
                params![
                    id,
                    restore.map(|r| r.turn),
                    restore.map(|r| r.at),
                    restore.map(|r| r.partial)
                ],
            )?;
            if changed == 0 {
                return Err(StoreError::NotFound("thread"));
            }
            load_thread(tx, id)?.ok_or(StoreError::NotFound("thread"))
        })
    }

    /// The thread that carries the conversation `native_id` of `agent` (of `account_id` for an
    /// agent with accounts), if one does.
    pub fn thread_for_native(
        &self,
        agent: Agent,
        native_id: &str,
        account_id: Option<&str>,
    ) -> Result<Option<String>, StoreError> {
        self.with_tx(TransactionBehavior::Deferred, |tx| {
            thread_for_native_tx(tx, agent, native_id, account_id)
        })
    }

    /// Creates a thread for a conversation started elsewhere, with its earlier messages and a
    /// notice as completed items of turn 0, in one transaction. Unless a thread already carries
    /// that conversation (its agent, native id and account, as [`Store::thread_for_native`]
    /// reads them in the same transaction): then nothing is written and that thread's id comes
    /// back. The new thread starts "not for phones" ([`Thread::not_for_phones`]).
    pub fn import_thread(
        &self,
        new_thread: NewThread,
        items: Vec<ItemKind>,
    ) -> Result<Imported, StoreError> {
        if new_thread.native_id.as_deref().is_none_or(str::is_empty) {
            return Err(StoreError::Corrupt(
                "an imported thread needs its native id".to_owned(),
            ));
        }
        let now = (self.clock)();
        let items = items.into_iter().map(|kind| (kind, now)).collect();
        self.with_tx(TransactionBehavior::Immediate, |tx| {
            import_tx(tx, (now, now), new_thread, items)
        })
    }

    /// [`Store::import_thread`] with the conversation's own times: the thread was created at
    /// `times.0` and last active at `times.1`, and each item was written at the time beside it
    /// (all Unix ms).
    pub fn import_thread_at(
        &self,
        new_thread: NewThread,
        times: (i64, i64),
        items: Vec<(ItemKind, i64)>,
    ) -> Result<Imported, StoreError> {
        if new_thread.native_id.as_deref().is_none_or(str::is_empty) {
            return Err(StoreError::Corrupt(
                "an imported thread needs its native id".to_owned(),
            ));
        }
        self.with_tx(TransactionBehavior::Immediate, |tx| {
            import_tx(tx, times, new_thread, items)
        })
    }

    /// Brings session `old_id` of the old `relay remote` server in as [`Store::import_thread_at`]
    /// does, and records `old_id` in the same transaction, so it is never brought in twice:
    /// `None` when it was recorded before (nothing is written). Its native id may be missing (the
    /// old session never finished a turn); with one, a thread that already carries that
    /// conversation is recorded for it instead of a new one. The new thread starts "not for
    /// phones", also in a project open to them.
    pub fn import_old_remote_session(
        &self,
        old_id: &str,
        new_thread: NewThread,
        times: (i64, i64),
        items: Vec<(ItemKind, i64)>,
    ) -> Result<Option<Imported>, StoreError> {
        self.with_tx(TransactionBehavior::Immediate, |tx| {
            if old_remote_thread_tx(tx, old_id)?.is_some() {
                return Ok(None);
            }
            let imported = import_tx(tx, times, new_thread, items)?;
            let thread_id = match &imported {
                Imported::Created { thread, .. } => thread.id.as_str(),
                Imported::Exists(id) => id.as_str(),
            };
            tx.execute(
                "INSERT INTO old_remote_sessions (old_id, thread_id, imported_at)
                 VALUES (?1, ?2, ?3)",
                params![old_id, thread_id, (self.clock)()],
            )?;
            Ok(Some(imported))
        })
    }

    /// The thread session `old_id` of the old `relay remote` server was brought in as, when it
    /// was (that thread may have been removed since).
    pub fn old_remote_thread(&self, old_id: &str) -> Result<Option<String>, StoreError> {
        self.with_tx(TransactionBehavior::Deferred, |tx| {
            old_remote_thread_tx(tx, old_id)
        })
    }

    pub fn thread(&self, id: &str) -> Result<Option<Thread>, StoreError> {
        self.with_tx(TransactionBehavior::Deferred, |tx| load_thread(tx, id))
    }

    pub fn threads(&self, include_archived: bool) -> Result<Vec<Thread>, StoreError> {
        self.with_tx(TransactionBehavior::Deferred, |tx| {
            let mut stmt = tx.prepare(
                "SELECT id, project_id, agent, account_id, account_name, native_id,
                        title, model, effort, access, state, unread, pinned, archived,
                        error_json, turn, created_at, updated_at, not_for_phones,
                        background_commands, continue_at, worktree_path, worktree_branch,
                        worktree_base, worktree_removed, restore_turn, restore_at,
                        restore_partial, parent_id
                 FROM threads
                 WHERE (?1 = 1 OR archived = 0)
                 ORDER BY updated_at DESC, rowid DESC",
            )?;
            let mut rows = stmt.query([i64::from(include_archived)])?;
            let mut out = Vec::new();
            while let Some(row) = rows.next()? {
                out.push(row_to_thread(row)?);
            }
            Ok(out)
        })
    }

    pub fn save_thread(&self, thread: &Thread) -> Result<Thread, StoreError> {
        self.with_tx(TransactionBehavior::Immediate, |tx| {
            save_thread_tx(tx, thread)
        })
    }

    /// Keeps how many commands thread `id`'s last turn left running ([`Thread::background_commands`]),
    /// and nothing else of it. [`Store::save_thread`] never changes it.
    pub fn set_background_commands(&self, id: &str, count: u32) -> Result<Thread, StoreError> {
        self.with_tx(TransactionBehavior::Immediate, |tx| {
            let changed = tx.execute(
                "UPDATE threads SET background_commands = ?2 WHERE id = ?1",
                params![id, i64::from(count)],
            )?;
            if changed == 0 {
                return Err(StoreError::NotFound("thread"));
            }
            load_thread(tx, id)?.ok_or(StoreError::NotFound("thread"))
        })
    }

    /// Thread `id` continues by itself as `continuation` says (its `thread_id` is not looked at);
    /// with `None`, it does not ([`Thread::continue_at`]). Nothing else of it changes.
    /// [`Store::save_thread`] never changes it.
    pub fn set_continuation(
        &self,
        id: &str,
        continuation: Option<&Continuation>,
    ) -> Result<Thread, StoreError> {
        let (at, by, message, retry, full) = match continuation {
            Some(c) => {
                let (message, retry) = match &c.target {
                    ContinueTarget::Waiting(message) => (message.as_str(), false),
                    ContinueTarget::Retry(message) => (message.as_str(), true),
                };
                (
                    Some(c.at),
                    c.by.as_deref(),
                    Some(message),
                    Some(retry),
                    Some(c.full),
                )
            }
            None => (None, None, None, None, None),
        };
        self.with_tx(TransactionBehavior::Immediate, |tx| {
            let changed = tx.execute(
                "UPDATE threads
                 SET continue_at = ?2, continue_by = ?3, continue_message = ?4,
                     continue_retry = ?5, continue_full = ?6
                 WHERE id = ?1",
                params![id, at, by, message, retry, full],
            )?;
            if changed == 0 {
                return Err(StoreError::NotFound("thread"));
            }
            load_thread(tx, id)?.ok_or(StoreError::NotFound("thread"))
        })
    }

    /// Every thread that continues by itself, the earliest first.
    pub fn continuations(&self) -> Result<Vec<Continuation>, StoreError> {
        self.with_tx(TransactionBehavior::Deferred, |tx| {
            let mut stmt = tx.prepare(
                "SELECT id, continue_at, continue_by, continue_message, continue_retry,
                        continue_full
                 FROM threads
                 WHERE continue_at IS NOT NULL AND continue_message IS NOT NULL
                 ORDER BY continue_at ASC, rowid ASC",
            )?;
            let rows = stmt.query_map([], row_to_continuation)?;
            Ok(rows.collect::<Result<Vec<_>, _>>()?)
        })
    }

    /// Thread `id`'s continuation, when it has one.
    pub fn continuation(&self, id: &str) -> Result<Option<Continuation>, StoreError> {
        self.with_tx(TransactionBehavior::Deferred, |tx| continuation_tx(tx, id))
    }

    /// The continuation of thread `thread_id` that sends message `failed` again takes its run, in
    /// one transaction: only while it is still the one due at `at` that sends `failed` again,
    /// `message` is queued and the continuation runs it from then on (its time and who asked
    /// kept), so a restart after this runs that message once, and never sends `failed` again.
    /// `None` when the continuation is no longer that one (nothing is written).
    pub fn take_retry_continuation(
        &self,
        thread_id: &str,
        at: i64,
        failed: &str,
        message: Message,
    ) -> Result<Option<Message>, StoreError> {
        self.with_tx(TransactionBehavior::Immediate, |tx| {
            let due = continuation_tx(tx, thread_id)?.is_some_and(|c| {
                c.at == at && c.target == ContinueTarget::Retry(failed.to_owned())
            });
            if !due {
                return Ok(None);
            }
            let (queued, _) = enqueue_tx(tx, message)?;
            self.step_faults.check()?;
            tx.execute(
                "UPDATE threads SET continue_message = ?2, continue_retry = 0 WHERE id = ?1",
                params![thread_id, queued.id],
            )?;
            self.step_faults.check()?;
            Ok(Some(queued))
        })
    }
}

/// See [`Store::enqueue`]: a message whose id is known already is not queued again; that one
/// comes back, with `false`.
fn enqueue_tx(tx: &Transaction<'_>, message: Message) -> Result<(Message, bool), StoreError> {
    if let Some(existing) = load_message(tx, &message.id)? {
        return Ok((existing, false));
    }
    ensure_thread_exists(tx, &message.thread_id)?;
    let queue_pos: i64 = tx.query_row(
        "SELECT COALESCE(MAX(queue_pos), 0) + 1 FROM messages WHERE thread_id = ?1",
        [&message.thread_id],
        |row| row.get(0),
    )?;
    let attachments_json = serde_json::to_string(&message.attachments)?;
    let options_json = serde_json::to_string(&message.options)?;
    tx.execute(
        "INSERT INTO messages (
            id, thread_id, queue_pos, text, attachments_json, options_json,
            state, item_id, device, created_at, started_at, ended_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
        params![
            message.id,
            message.thread_id,
            queue_pos,
            message.text,
            attachments_json,
            options_json,
            message.state.as_str(),
            message.item_id,
            message.device,
            message.created_at,
            message.started_at,
            message.ended_at,
        ],
    )?;
    // The message carries its attachments from now on, in the same transaction.
    for attachment_id in &message.attachments {
        tx.execute(
            "INSERT OR IGNORE INTO message_attachments (message_id, attachment_id)
             VALUES (?1, ?2)",
            params![message.id, attachment_id],
        )?;
    }
    Ok((message, true))
}

/// See [`Store::continuation`].
fn continuation_tx(tx: &Transaction<'_>, id: &str) -> Result<Option<Continuation>, StoreError> {
    Ok(tx
        .query_row(
            "SELECT id, continue_at, continue_by, continue_message, continue_retry, continue_full
             FROM threads
             WHERE id = ?1 AND continue_at IS NOT NULL AND continue_message IS NOT NULL",
            [id],
            row_to_continuation,
        )
        .optional()?)
}

/// A thread's continuation from its row (`continue_at` and `continue_message` set).
fn row_to_continuation(row: &Row<'_>) -> rusqlite::Result<Continuation> {
    let message: String = row.get(3)?;
    Ok(Continuation {
        thread_id: row.get(0)?,
        at: row.get(1)?,
        by: row.get(2)?,
        target: if row.get::<_, Option<bool>>(4)?.unwrap_or(false) {
            ContinueTarget::Retry(message)
        } else {
            ContinueTarget::Waiting(message)
        },
        full: row.get::<_, Option<bool>>(5)?.unwrap_or(false),
    })
}

/// See [`Store::thread_for_native`].
fn thread_for_native_tx(
    tx: &Transaction<'_>,
    agent: Agent,
    native_id: &str,
    account_id: Option<&str>,
) -> Result<Option<String>, StoreError> {
    tx.query_row(
        "SELECT id FROM threads
         WHERE agent = ?1 AND native_id = ?2 AND account_id IS ?3
         ORDER BY created_at ASC, rowid ASC
         LIMIT 1",
        params![agent.as_str(), native_id, account_id],
        |row| row.get::<_, String>(0),
    )
    .optional()
    .map_err(StoreError::Sql)
}

/// See [`Store::import_thread`]: with a native id that a thread already carries, nothing is
/// written and that thread's id comes back.
fn import_tx(
    tx: &Transaction<'_>,
    times: (i64, i64),
    new_thread: NewThread,
    items: Vec<(ItemKind, i64)>,
) -> Result<Imported, StoreError> {
    if let Some(native_id) = new_thread.native_id.as_deref().filter(|id| !id.is_empty())
        && let Some(existing) = thread_for_native_tx(
            tx,
            new_thread.agent,
            native_id,
            new_thread.account_id.as_deref(),
        )?
    {
        return Ok(Imported::Exists(existing));
    }
    // A conversation brought in from elsewhere is not shared with phones because its project is:
    // the owner opens it to them.
    let thread = insert_thread_tx(tx, times, new_thread, true)?;
    let mut saved = Vec::with_capacity(items.len());
    for (kind, at) in items {
        saved.push(append_item_tx(
            tx,
            at,
            &thread.id,
            0,
            kind,
            ItemStatus::Completed,
        )?);
    }
    Ok(Imported::Created {
        thread: Box::new(thread),
        items: saved,
    })
}

/// Where `meta` keeps [`Store::default_model`].
fn default_model_key(agent: Agent, account_id: Option<&str>) -> String {
    format!(
        "default_model/{}/{}",
        agent.as_str(),
        account_id.unwrap_or_default()
    )
}

/// See [`Store::default_model`].
fn default_model_tx(tx: &Transaction<'_>, key: &str) -> Result<Option<String>, StoreError> {
    tx.query_row("SELECT value FROM meta WHERE key = ?1", [key], |row| {
        row.get::<_, String>(0)
    })
    .optional()
    .map_err(StoreError::Sql)
}

/// See [`Store::old_remote_thread`].
fn old_remote_thread_tx(tx: &Transaction<'_>, old_id: &str) -> Result<Option<String>, StoreError> {
    tx.query_row(
        "SELECT thread_id FROM old_remote_sessions WHERE old_id = ?1",
        [old_id],
        |row| row.get::<_, String>(0),
    )
    .optional()
    .map_err(StoreError::Sql)
}

/// Inserts a new idle thread at turn 0, created at `created_at` and last active at `updated_at`.
fn insert_thread_tx(
    tx: &Transaction<'_>,
    (created_at, updated_at): (i64, i64),
    new_thread: NewThread,
    not_for_phones: bool,
) -> Result<Thread, StoreError> {
    ensure_project_exists(tx, &new_thread.project_id)?;
    let thread = Thread {
        id: new_id(),
        project_id: new_thread.project_id,
        agent: new_thread.agent,
        account_id: new_thread.account_id,
        account_name: new_thread.account_name,
        native_id: new_thread.native_id,
        title: new_thread.title,
        model: new_thread.model,
        effort: new_thread.effort,
        access: new_thread.access,
        state: ThreadState::Idle,
        unread: false,
        pinned: false,
        archived: false,
        error: None,
        turn: 0,
        created_at,
        updated_at,
        not_for_phones,
        background_commands: 0,
        continue_at: None,
        worktree: None,
        restore: None,
        parent_id: None,
    };
    tx.execute(
        "INSERT INTO threads (
            id, project_id, agent, account_id, account_name, native_id,
            title, model, effort, access, state, unread, pinned, archived,
            error_json, turn, created_at, updated_at, title_search, not_for_phones
         ) VALUES (
            ?1, ?2, ?3, ?4, ?5, ?6,
            ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14,
            ?15, ?16, ?17, ?18, ?19, ?20
         )",
        params![
            thread.id,
            thread.project_id,
            thread.agent.as_str(),
            thread.account_id,
            thread.account_name,
            thread.native_id,
            thread.title,
            thread.model,
            thread.effort,
            thread.access.as_str(),
            thread.state.as_str(),
            thread.unread,
            thread.pinned,
            thread.archived,
            Option::<String>::None,
            thread.turn,
            thread.created_at,
            thread.updated_at,
            searchable(&thread.title),
            thread.not_for_phones,
        ],
    )?;
    Ok(thread)
}

impl Store {
    /// Starts the turn of a waiting message, in one transaction: the thread as given (running,
    /// with its new turn number and settings), the owner's message as a completed item of that
    /// turn, and the message as started with that item. Either all of it is saved or nothing.
    pub fn start_turn(
        &self,
        thread: &Thread,
        message_id: &str,
        user_message: ItemKind,
    ) -> Result<StartedTurn, StoreError> {
        self.with_tx(TransactionBehavior::Immediate, |tx| {
            // A turn that starts ends what waited for the thread: a continuation it had, the
            // count of the commands the last turn left (read again when this one ends), and the
            // undo of the last restore of its working copy.
            tx.execute(
                "UPDATE threads
                 SET continue_at = NULL, continue_by = NULL, continue_message = NULL,
                     continue_retry = NULL, continue_full = NULL, background_commands = 0,
                     restore_turn = NULL, restore_at = NULL, restore_partial = NULL
                 WHERE id = ?1",
                [&thread.id],
            )?;
            let thread = save_thread_tx(tx, thread)?;
            self.step_faults.check()?;
            let item = append_item_tx(
                tx,
                (self.clock)(),
                &thread.id,
                thread.turn,
                user_message,
                ItemStatus::Completed,
            )?;
            self.step_faults.check()?;
            let message = mark_started_tx(tx, (self.clock)(), message_id, &item.id)?;
            self.step_faults.check()?;
            Ok(StartedTurn {
                thread,
                item,
                message,
            })
        })
    }

    /// Ends a turn, in one transaction: the items still to be saved, the new items (its summary
    /// and notices), the message's end state and the thread. Either all of it is saved or
    /// nothing.
    pub fn end_turn(&self, ending: TurnEnding<'_>) -> Result<EndedTurn, StoreError> {
        self.with_tx(TransactionBehavior::Immediate, |tx| {
            let now = (self.clock)();
            let mut items = Vec::with_capacity(ending.items.len());
            for item in ending.items {
                items.push(save_item_tx(tx, now, item)?);
                self.step_faults.check()?;
            }
            let mut appended = Vec::with_capacity(ending.appended.len());
            for kind in ending.appended {
                appended.push(append_item_tx(
                    tx,
                    now,
                    &ending.thread.id,
                    ending.turn,
                    kind,
                    ItemStatus::Completed,
                )?);
                self.step_faults.check()?;
            }
            let message = mark_ended_tx(tx, now, ending.message_id, ending.message_state)?;
            self.step_faults.check()?;
            let thread = save_thread_tx(tx, ending.thread)?;
            self.step_faults.check()?;
            Ok(EndedTurn {
                items,
                appended,
                message,
                thread,
            })
        })
    }

    /// Removes a thread. Once its rows are gone the removal stands: a folder of images it could
    /// not delete then comes back as a [`Leftover`], not as an error.
    pub fn remove_thread(&self, id: &str) -> Result<Vec<Leftover>, StoreError> {
        self.check_write_failure()?;
        let mut conn = self.lock_conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let changed = tx.execute("DELETE FROM threads WHERE id = ?1", [id])?;
        if changed == 0 {
            return Err(StoreError::NotFound("thread"));
        }
        tx.commit()?;
        Ok(remove_dir_if_present(&self.thread_attachments_dir(id))
            .into_iter()
            .collect())
    }

    pub fn append_item(
        &self,
        thread_id: &str,
        turn: i64,
        kind: ItemKind,
        status: ItemStatus,
    ) -> Result<Item, StoreError> {
        self.with_tx(TransactionBehavior::Immediate, |tx| {
            append_item_tx(tx, (self.clock)(), thread_id, turn, kind, status)
        })
    }

    pub fn save_item(&self, item: &Item) -> Result<Item, StoreError> {
        self.with_tx(TransactionBehavior::Immediate, |tx| {
            save_item_tx(tx, (self.clock)(), item)
        })
    }

    pub fn item(&self, id: &str) -> Result<Option<Item>, StoreError> {
        self.with_tx(TransactionBehavior::Deferred, |tx| load_item(tx, id))
    }

    pub fn items(
        &self,
        thread_id: &str,
        before: Option<i64>,
        limit: usize,
    ) -> Result<Vec<Item>, StoreError> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        self.with_tx(TransactionBehavior::Deferred, |tx| {
            let mut items = Vec::new();
            match before {
                Some(seq_before) => {
                    let mut stmt = tx.prepare(
                        "SELECT id, thread_id, seq, turn, status, kind_json, created_at, updated_at
                         FROM items
                         WHERE thread_id = ?1 AND seq < ?2
                         ORDER BY seq DESC
                         LIMIT ?3",
                    )?;
                    let mut rows = stmt.query(params![thread_id, seq_before, limit])?;
                    while let Some(row) = rows.next()? {
                        items.push(row_to_item(row)?);
                    }
                }
                None => {
                    let mut stmt = tx.prepare(
                        "SELECT id, thread_id, seq, turn, status, kind_json, created_at, updated_at
                         FROM items
                         WHERE thread_id = ?1
                         ORDER BY seq DESC
                         LIMIT ?2",
                    )?;
                    let mut rows = stmt.query(params![thread_id, limit])?;
                    while let Some(row) = rows.next()? {
                        items.push(row_to_item(row)?);
                    }
                }
            }
            items.reverse();
            Ok(items)
        })
    }

    pub fn enqueue(&self, message: Message) -> Result<(Message, bool), StoreError> {
        self.with_tx(TransactionBehavior::Immediate, |tx| enqueue_tx(tx, message))
    }

    /// [`Store::enqueue`] for work another thread's agent gives: [`Store::recover`] takes it out
    /// of the queue again when it never started.
    pub fn enqueue_work(&self, message: Message) -> Result<Message, StoreError> {
        self.with_tx(TransactionBehavior::Immediate, |tx| {
            let (message, _) = enqueue_tx(tx, message)?;
            tx.execute("UPDATE messages SET given = 1 WHERE id = ?1", [&message.id])?;
            Ok(message)
        })
    }

    pub fn queued(&self, thread_id: &str) -> Result<Vec<Message>, StoreError> {
        self.with_tx(TransactionBehavior::Deferred, |tx| {
            let mut stmt = tx.prepare(
                "SELECT id, thread_id, text, attachments_json, options_json,
                        state, item_id, device, created_at, started_at, ended_at
                 FROM messages
                 WHERE thread_id = ?1 AND state = 'queued'
                 ORDER BY queue_pos ASC",
            )?;
            let mut rows = stmt.query([thread_id])?;
            let mut out = Vec::new();
            while let Some(row) = rows.next()? {
                out.push(row_to_message(row)?);
            }
            Ok(out)
        })
    }

    pub fn message(&self, id: &str) -> Result<Option<Message>, StoreError> {
        self.with_tx(TransactionBehavior::Deferred, |tx| load_message(tx, id))
    }

    /// The message of thread `thread_id` that started last: the one of its latest turn.
    pub fn last_started(&self, thread_id: &str) -> Result<Option<Message>, StoreError> {
        self.with_tx(TransactionBehavior::Deferred, |tx| {
            let id: Option<String> = tx
                .query_row(
                    "SELECT id FROM messages
                     WHERE thread_id = ?1 AND started_at IS NOT NULL
                     ORDER BY started_at DESC, queue_pos DESC
                     LIMIT 1",
                    [thread_id],
                    |row| row.get(0),
                )
                .optional()?;
            match id {
                Some(id) => load_message(tx, &id),
                None => Ok(None),
            }
        })
    }

    pub fn mark_started(&self, id: &str, item_id: &str) -> Result<Message, StoreError> {
        self.with_tx(TransactionBehavior::Immediate, |tx| {
            mark_started_tx(tx, (self.clock)(), id, item_id)
        })
    }

    pub fn mark_ended(&self, id: &str, state: MessageState) -> Result<Message, StoreError> {
        self.with_tx(TransactionBehavior::Immediate, |tx| {
            mark_ended_tx(tx, (self.clock)(), id, state)
        })
    }

    /// Takes a queued message out of the queue. Its row stays, in state `removed`, so the same
    /// id is never queued again. It no longer carries its attachments; one that no other message
    /// carries is unsent again.
    pub fn remove_queued(&self, thread_id: &str, message_id: &str) -> Result<(), StoreError> {
        self.with_tx(TransactionBehavior::Immediate, |tx| {
            let now = (self.clock)();
            let changed = tx.execute(
                "UPDATE messages
                 SET state = 'removed', ended_at = ?3
                 WHERE id = ?1 AND thread_id = ?2 AND state = 'queued'",
                params![message_id, thread_id, now],
            )?;
            if changed == 0 {
                return Err(StoreError::NotFound("message"));
            }
            tx.execute(
                "DELETE FROM message_attachments WHERE message_id = ?1",
                [message_id],
            )?;
            Ok(())
        })
    }

    /// The provider's own record kept with a thread's native session, if it left one.
    pub fn native_record(&self, thread_id: &str) -> Result<Option<String>, StoreError> {
        self.with_tx(TransactionBehavior::Deferred, |tx| {
            tx.query_row(
                "SELECT native_record FROM threads WHERE id = ?1",
                [thread_id],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()?
            .ok_or(StoreError::NotFound("thread"))
        })
    }

    /// Keeps the provider's own record with a thread's native session.
    pub fn set_native_record(&self, thread_id: &str, record: &str) -> Result<(), StoreError> {
        self.with_tx(TransactionBehavior::Immediate, |tx| {
            let changed = tx.execute(
                "UPDATE threads SET native_record = ?2 WHERE id = ?1",
                params![thread_id, record],
            )?;
            if changed == 0 {
                return Err(StoreError::NotFound("thread"));
            }
            Ok(())
        })
    }

    /// The model `agent` last chose by itself for a new session, for `account_id` where the agent
    /// runs as one.
    pub fn default_model(
        &self,
        agent: Agent,
        account_id: Option<&str>,
    ) -> Result<Option<String>, StoreError> {
        self.with_tx(TransactionBehavior::Deferred, |tx| {
            default_model_tx(tx, &default_model_key(agent, account_id))
        })
    }

    /// Keeps `model` as what [`Store::default_model`] answers; whether that changed anything.
    pub fn keep_default_model(
        &self,
        agent: Agent,
        account_id: Option<&str>,
        model: &str,
    ) -> Result<bool, StoreError> {
        let key = default_model_key(agent, account_id);
        self.with_tx(TransactionBehavior::Immediate, |tx| {
            if default_model_tx(tx, &key)?.as_deref() == Some(model) {
                return Ok(false);
            }
            tx.execute(
                "INSERT INTO meta (key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![key, model],
            )?;
            Ok(true)
        })
    }

    pub fn add_attachment(
        &self,
        thread_id: &str,
        name: &str,
        mime: &str,
        bytes: &[u8],
    ) -> Result<Attachment, StoreError> {
        let byte_len = i64::try_from(bytes.len())
            .map_err(|_| StoreError::Corrupt("attachment exceeds i64 byte length".to_owned()))?;

        self.check_write_failure()?;
        let mut conn = self.lock_conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure_thread_exists(&tx, thread_id)?;

        let id = new_id();
        let attachments_root = self.dir.join("attachments");
        create_private_dir_all(&attachments_root)?;
        set_mode(&attachments_root, 0o700)?;

        let thread_dir = attachments_root.join(thread_id);
        create_private_dir_all(&thread_dir)?;
        set_mode(&thread_dir, 0o700)?;

        let file_path = thread_dir.join(&id);
        let mut file = create_new_private(&file_path)?;
        if let Err(err) = file.write_all(bytes).and_then(|()| file.sync_all()) {
            drop(file);
            let _ = fs::remove_file(&file_path);
            return Err(StoreError::Io(err));
        }
        drop(file);
        set_mode(&file_path, 0o600)?;

        let insert = tx.execute(
            "INSERT INTO attachments (id, thread_id, name, mime, bytes, created_at, device)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL)",
            params![id, thread_id, name, mime, byte_len, (self.clock)()],
        );
        if let Err(err) = insert {
            let _ = fs::remove_file(&file_path);
            return Err(StoreError::Sql(err));
        }
        if let Err(err) = tx.commit() {
            let _ = fs::remove_file(&file_path);
            return Err(StoreError::Sql(err));
        }

        Ok(Attachment {
            id,
            thread_id: thread_id.to_owned(),
            name: name.to_owned(),
            mime: mime.to_owned(),
            bytes: byte_len,
        })
    }

    /// Who added attachment `id` (the paired device, `None` for the desktop) and whether a
    /// message carries it; `None` when there is no such attachment.
    pub fn attachment_owner(&self, id: &str) -> Result<Option<(Option<String>, bool)>, StoreError> {
        self.with_tx(TransactionBehavior::Deferred, |tx| {
            let device = tx
                .query_row(
                    "SELECT device FROM attachments WHERE id = ?1",
                    [id],
                    |row| row.get::<_, Option<String>>(0),
                )
                .optional()?;
            match device {
                Some(device) => Ok(Some((device, !attachment_unsent_tx(tx, id)?))),
                None => Ok(None),
            }
        })
    }

    pub fn attachment(&self, id: &str) -> Result<Option<Attachment>, StoreError> {
        self.with_tx(TransactionBehavior::Deferred, |tx| {
            tx.query_row(
                "SELECT id, thread_id, name, mime, bytes FROM attachments WHERE id = ?1",
                [id],
                |row| {
                    Ok(Attachment {
                        id: row.get(0)?,
                        thread_id: row.get(1)?,
                        name: row.get(2)?,
                        mime: row.get(3)?,
                        bytes: row.get(4)?,
                    })
                },
            )
            .optional()
            .map_err(StoreError::Sql)
        })
    }

    /// Where the file of attachment `id` of `thread_id` is kept: named by its id alone.
    pub fn attachment_file(&self, thread_id: &str, id: &str) -> PathBuf {
        self.thread_attachments_dir(thread_id).join(id)
    }

    /// Writes an attachment's file at `path` (from [`Store::attachment_file`]), private to the
    /// owner, before its row exists. Needs no transaction, so a caller may write it without
    /// holding anything that guards the store. An existing file is never overwritten.
    pub fn write_attachment_file(path: &Path, bytes: &[u8]) -> Result<(), StoreError> {
        let thread_dir = path
            .parent()
            .ok_or_else(|| StoreError::Corrupt("attachment path has no folder".to_owned()))?;
        if let Some(root) = thread_dir.parent() {
            create_private_dir_all(root)?;
            set_mode(root, 0o700)?;
        }
        create_private_dir_all(thread_dir)?;
        set_mode(thread_dir, 0o700)?;
        let mut file = create_new_private(path)?;
        if let Err(err) = file.write_all(bytes).and_then(|()| file.sync_all()) {
            drop(file);
            let _ = fs::remove_file(path);
            return Err(StoreError::Io(err));
        }
        drop(file);
        set_mode(path, 0o600)?;
        Ok(())
    }

    /// Saves the row of an attachment whose file is already written, unsent, when it stays within
    /// `budgets` (counted over unsent attachments only). Over a budget nothing is saved and
    /// nothing is removed to make room.
    pub fn insert_attachment(
        &self,
        new: &NewAttachment<'_>,
        budgets: &AttachmentBudgets,
    ) -> Result<Attachment, StoreError> {
        self.with_tx(TransactionBehavior::Immediate, |tx| {
            ensure_thread_exists(tx, new.thread_id)?;
            let in_thread: i64 = tx.query_row(
                &format!("SELECT COUNT(*) FROM attachments a WHERE a.thread_id = ?1 AND {UNSENT}"),
                [new.thread_id],
                |row| row.get(0),
            )?;
            if in_thread + 1 > budgets.per_thread {
                return Err(StoreError::OverBudget(Budget::Thread));
            }
            let in_store: i64 = tx.query_row(
                &format!("SELECT COALESCE(SUM(a.bytes), 0) FROM attachments a WHERE {UNSENT}"),
                [],
                |row| row.get(0),
            )?;
            if in_store.saturating_add(new.bytes) > budgets.total_bytes {
                return Err(StoreError::OverBudget(Budget::Store));
            }
            if let Some(device) = new.device {
                let by_device: i64 = tx.query_row(
                    &format!(
                        "SELECT COALESCE(SUM(a.bytes), 0) FROM attachments a
                         WHERE a.device = ?1 AND {UNSENT}"
                    ),
                    [device],
                    |row| row.get(0),
                )?;
                if by_device.saturating_add(new.bytes) > budgets.per_device_bytes {
                    return Err(StoreError::OverBudget(Budget::Device));
                }
            }
            tx.execute(
                "INSERT INTO attachments (id, thread_id, name, mime, bytes, created_at, device)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    new.id,
                    new.thread_id,
                    new.name,
                    new.mime,
                    new.bytes,
                    (self.clock)(),
                    new.device
                ],
            )?;
            Ok(Attachment {
                id: new.id.to_owned(),
                thread_id: new.thread_id.to_owned(),
                name: new.name.to_owned(),
                mime: new.mime.to_owned(),
                bytes: new.bytes,
            })
        })
    }

    /// Whether no message carries attachment `id`.
    pub fn attachment_unsent(&self, id: &str) -> Result<bool, StoreError> {
        self.with_tx(TransactionBehavior::Deferred, |tx| {
            ensure_attachment_exists(tx, id)?;
            attachment_unsent_tx(tx, id)
        })
    }

    /// Removes the row of an unsent attachment and answers where its file is; the caller removes
    /// the file. One that a message carries is refused with [`StoreError::Owned`].
    pub fn remove_attachment(&self, id: &str) -> Result<PathBuf, StoreError> {
        self.with_tx(TransactionBehavior::Immediate, |tx| {
            let thread_id: String = tx
                .query_row(
                    "SELECT thread_id FROM attachments WHERE id = ?1",
                    [id],
                    |row| row.get(0),
                )
                .optional()?
                .ok_or(StoreError::NotFound("attachment"))?;
            if !attachment_unsent_tx(tx, id)? {
                return Err(StoreError::Owned);
            }
            tx.execute("DELETE FROM attachments WHERE id = ?1", [id])?;
            Ok(self.attachment_file(&thread_id, id))
        })
    }

    /// Removes the rows of unsent attachments added before `cutoff` (store clock, milliseconds)
    /// and answers where their files are; the caller removes the files.
    pub fn sweep_unsent(&self, cutoff: i64) -> Result<Vec<PathBuf>, StoreError> {
        self.with_tx(TransactionBehavior::Immediate, |tx| {
            let stale = {
                let mut stmt = tx.prepare(&format!(
                    "SELECT a.id, a.thread_id FROM attachments a
                     WHERE a.created_at < ?1 AND {UNSENT}"
                ))?;
                let rows = stmt.query_map([cutoff], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })?;
                rows.collect::<Result<Vec<_>, _>>()?
            };
            let mut paths = Vec::with_capacity(stale.len());
            for (id, thread_id) in stale {
                tx.execute("DELETE FROM attachments WHERE id = ?1", [&id])?;
                paths.push(self.attachment_file(&thread_id, &id));
            }
            Ok(paths)
        })
    }

    /// Removes every attachment row whose file is gone, and every file under the attachments
    /// folder that no row names (and the thread folders that leaves empty). Only safe while
    /// nothing adds attachments: the engine calls it once, before it serves anyone.
    pub fn sweep_orphans(&self) -> Result<OrphanSweep, StoreError> {
        let mut sweep = OrphanSweep::default();
        let rows: Vec<(String, String)> = self.with_tx(TransactionBehavior::Deferred, |tx| {
            let mut stmt = tx.prepare("SELECT id, thread_id FROM attachments")?;
            let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
            rows.collect::<Result<Vec<_>, _>>().map_err(StoreError::Sql)
        })?;
        let missing: Vec<&str> = rows
            .iter()
            .filter(|(id, thread_id)| {
                !fs::symlink_metadata(self.attachment_file(thread_id, id))
                    .is_ok_and(|meta| meta.is_file())
            })
            .map(|(id, _)| id.as_str())
            .collect();
        if !missing.is_empty() {
            sweep.rows = self.with_tx(TransactionBehavior::Immediate, |tx| {
                let mut removed = 0;
                for id in &missing {
                    removed += tx.execute("DELETE FROM attachments WHERE id = ?1", [id])?;
                }
                Ok(removed)
            })?;
        }

        let known: HashSet<(&str, &str)> = rows
            .iter()
            .map(|(id, thread_id)| (thread_id.as_str(), id.as_str()))
            .collect();
        let root = self.dir.join("attachments");
        let thread_dirs = match fs::read_dir(&root) {
            Ok(entries) => entries,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(sweep),
            Err(err) => return Err(StoreError::Io(err)),
        };
        for thread_dir in thread_dirs {
            let path = thread_dir?.path();
            let Some(thread_name) = path.file_name().map(|n| n.to_string_lossy().into_owned())
            else {
                continue;
            };
            if !fs::symlink_metadata(&path)?.is_dir() {
                // Only thread folders belong here.
                fs::remove_file(&path)?;
                sweep.files += 1;
                continue;
            }
            for entry in fs::read_dir(&path)? {
                let entry_path = entry?.path();
                if fs::symlink_metadata(&entry_path)?.is_dir() {
                    continue;
                }
                let name = entry_path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                if !known.contains(&(thread_name.as_str(), name.as_str())) {
                    fs::remove_file(&entry_path)?;
                    sweep.files += 1;
                }
            }
            // A thread folder left empty goes too (a later add makes it again).
            if fs::read_dir(&path)?.next().is_none() {
                let _ = fs::remove_dir(&path);
            }
        }
        Ok(sweep)
    }

    pub fn attachment_path(&self, id: &str) -> Result<PathBuf, StoreError> {
        let thread_id = self.with_tx(TransactionBehavior::Deferred, |tx| {
            tx.query_row(
                "SELECT thread_id FROM attachments WHERE id = ?1",
                [id],
                |row| row.get::<_, String>(0),
            )
            .optional()?
            .ok_or(StoreError::NotFound("attachment"))
        })?;
        Ok(self.thread_attachments_dir(&thread_id).join(id))
    }

    pub fn recover(&self) -> Result<Vec<String>, StoreError> {
        self.with_tx(TransactionBehavior::Immediate, |tx| {
            let now = (self.clock)();
            let changed_threads = {
                let mut stmt = tx.prepare(
                    "SELECT id FROM threads
                     WHERE state IN ('queued', 'running', 'waiting-approval', 'waiting-input')
                     ORDER BY updated_at DESC, rowid DESC",
                )?;
                let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
                rows.collect::<Result<Vec<_>, _>>()?
            };
            tx.execute(
                "UPDATE threads
                 SET state = 'interrupted'
                 WHERE state IN ('queued', 'running', 'waiting-approval', 'waiting-input')",
                [],
            )?;
            tx.execute(
                "UPDATE messages
                 SET state = 'interrupted', ended_at = ?1
                 WHERE state = 'started'",
                [now],
            )?;
            tx.execute(
                "UPDATE items
                 SET status = 'cancelled', updated_at = ?1
                 WHERE status = 'in-progress'",
                [now],
            )?;
            // Nobody waits any more for work that had not started.
            tx.execute(
                "UPDATE messages
                 SET state = 'removed', ended_at = ?1
                 WHERE state = 'queued' AND given = 1",
                [now],
            )?;
            // What ran in the background ended with the agents' processes.
            tx.execute(
                "UPDATE threads SET background_commands = 0 WHERE background_commands != 0",
                [],
            )?;
            Ok(changed_threads)
        })
    }

    /// The `seq` of item `item_id` of thread `thread_id`, if the thread holds it.
    pub fn item_seq(&self, thread_id: &str, item_id: &str) -> Result<Option<i64>, StoreError> {
        self.with_tx(TransactionBehavior::Deferred, |tx| {
            tx.query_row(
                "SELECT seq FROM items WHERE thread_id = ?1 AND id = ?2",
                [thread_id, item_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(StoreError::Sql)
        })
    }

    /// Up to `limit` items of thread `thread_id` from `seq` `from` on (that one included), oldest
    /// first.
    pub fn items_from(
        &self,
        thread_id: &str,
        from: i64,
        limit: usize,
    ) -> Result<Vec<Item>, StoreError> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        self.with_tx(TransactionBehavior::Deferred, |tx| {
            let mut stmt = tx.prepare(
                "SELECT id, thread_id, seq, turn, status, kind_json, created_at, updated_at
                 FROM items
                 WHERE thread_id = ?1 AND seq >= ?2
                 ORDER BY seq ASC
                 LIMIT ?3",
            )?;
            let mut rows = stmt.query(params![thread_id, from, limit])?;
            let mut items = Vec::new();
            while let Some(row) = rows.next()? {
                items.push(row_to_item(row)?);
            }
            Ok(items)
        })
    }

    /// Whether thread `thread_id` holds an item before `seq`.
    pub fn has_items_before(&self, thread_id: &str, seq: i64) -> Result<bool, StoreError> {
        self.with_tx(TransactionBehavior::Deferred, |tx| {
            tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM items WHERE thread_id = ?1 AND seq < ?2)",
                params![thread_id, seq],
                |row| row.get(0),
            )
            .map_err(StoreError::Sql)
        })
    }

    /// The titles and the user and assistant messages that hold `query` (see [`crate::search`]),
    /// newest first, at most `limit` of each. What the asker may not see is left out in the query
    /// itself, before the order, the limit and the snippets: with `only`, every thread it does
    /// not name, and always the threads in `hidden`. A query under three characters searches
    /// titles only.
    pub fn search(
        &self,
        query: &str,
        limit: usize,
        only: Option<&[String]>,
        hidden: &[String],
    ) -> Result<SearchHits, StoreError> {
        self.searcher.search(query, limit, only, hidden)
    }

    /// The read-only connection `search` runs on, to search without holding the store: a
    /// search that is under way when the store closes still ends normally.
    pub fn searcher(&self) -> Searcher {
        self.searcher.clone()
    }

    fn thread_attachments_dir(&self, thread_id: &str) -> PathBuf {
        self.dir.join("attachments").join(thread_id)
    }
}

/// The body of [`Store::search`], in the transaction `tx` (deferred, so it only reads).
fn search_in(
    tx: &Transaction<'_>,
    query: &str,
    limit: usize,
    only: Option<&[String]>,
    hidden: &[String],
) -> Result<SearchHits, StoreError> {
    let needle = searchable(query);
    if needle.is_empty() || limit == 0 {
        return Ok(SearchHits::default());
    }
    let limit = i64::try_from(limit).unwrap_or(i64::MAX);
    let hidden = serde_json::to_string(hidden)?;
    // `NULL`: every thread; otherwise the JSON list of the only threads the asker may see.
    let only = only.map(serde_json::to_string).transpose()?;
    let threads = {
        let mut stmt = tx.prepare(
            "SELECT t.id
             FROM threads t
             WHERE instr(t.title_search, ?1) > 0
               AND (?2 IS NULL OR t.id IN (SELECT value FROM json_each(?2)))
               AND t.id NOT IN (SELECT value FROM json_each(?3))
             ORDER BY t.updated_at DESC, t.rowid DESC
             LIMIT ?4",
        )?;
        let rows = stmt.query_map(params![needle, only, hidden, limit], |row| {
            row.get::<_, String>(0)
        })?;
        rows.collect::<Result<Vec<_>, _>>()?
    };
    if needle.chars().count() < MIN_MESSAGE_QUERY_CHARS {
        return Ok(SearchHits {
            threads,
            messages: Vec::new(),
        });
    }
    // The threads the asker may see are read once; each match is checked against them
    // by its row number's thread alone, and only the answered items are read.
    let mut stmt = tx.prepare(
        "SELECT i.thread_id, i.id, i.kind_json, i.created_at
         FROM search_text s
         JOIN search_items m ON m.id = s.rowid
         JOIN items i ON i.id = m.item_id
         WHERE search_text MATCH ?1
           AND m.thread_id IN (
               SELECT t.id
               FROM threads t
               WHERE (?2 IS NULL OR t.id IN (SELECT value FROM json_each(?2)))
                 AND t.id NOT IN (SELECT value FROM json_each(?3))
           )
         ORDER BY s.rowid DESC
         LIMIT ?4",
    )?;
    let mut rows = stmt.query(params![fts_phrase(&needle), only, hidden, limit])?;
    let mut messages = Vec::new();
    while let Some(row) = rows.next()? {
        let kind_json: String = row.get(2)?;
        let kind: ItemKind = serde_json::from_str(&kind_json)?;
        messages.push(MessageHit {
            thread_id: row.get(0)?,
            item_id: row.get(1)?,
            snippet: snippet_around(item_text(&kind).unwrap_or_default(), &needle),
            at: row.get(3)?,
        });
    }
    Ok(SearchHits { threads, messages })
}

fn migrate(conn: &mut Connection, now: i64) -> Result<(), StoreError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let has_meta = tx
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'meta'",
            [],
            |_| Ok(()),
        )
        .optional()?
        .is_some();

    let mut current: i64 = if has_meta {
        match tx
            .query_row(
                "SELECT value FROM meta WHERE key = 'schema_version'",
                [],
                |row| row.get::<_, String>(0),
            )
            .optional()?
        {
            Some(raw) => {
                let version = raw
                    .parse::<i64>()
                    .map_err(|_| StoreError::Corrupt(format!("invalid schema_version: {raw}")))?;
                if version > SCHEMA_VERSION {
                    return Err(StoreError::Newer {
                        found: version,
                        supported: SCHEMA_VERSION,
                    });
                }
                version
            }
            None => 0,
        }
    } else {
        0
    };

    for &(version, step) in MIGRATIONS {
        if version > current {
            step(&tx, now)?;
            tx.execute(
                "INSERT INTO meta (key, value) VALUES ('schema_version', ?1)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                [version.to_string()],
            )?;
            current = version;
        }
    }

    tx.commit()?;
    Ok(())
}

fn migrate_v1(tx: &Transaction<'_>, _now: i64) -> Result<(), StoreError> {
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS meta (
             key   TEXT PRIMARY KEY,
             value TEXT NOT NULL
         );

         CREATE TABLE projects (
             id         TEXT PRIMARY KEY,
             path       TEXT NOT NULL UNIQUE,
             name       TEXT NOT NULL,
             phone      INTEGER NOT NULL DEFAULT 0,
             created_at INTEGER NOT NULL
         );

         CREATE TABLE threads (
             id           TEXT PRIMARY KEY,
             project_id   TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
             agent        TEXT NOT NULL,
             account_id   TEXT,
             account_name TEXT,
             native_id    TEXT,
             title        TEXT NOT NULL,
             model        TEXT,
             effort       TEXT,
             access       TEXT NOT NULL,
             state        TEXT NOT NULL,
             unread       INTEGER NOT NULL DEFAULT 0,
             pinned       INTEGER NOT NULL DEFAULT 0,
             archived     INTEGER NOT NULL DEFAULT 0,
             error_json   TEXT,
             turn         INTEGER NOT NULL DEFAULT 0,
             created_at   INTEGER NOT NULL,
             updated_at   INTEGER NOT NULL
         );
         CREATE INDEX idx_threads_project ON threads(project_id);
         CREATE INDEX idx_threads_updated ON threads(updated_at DESC);

         CREATE TABLE items (
             thread_id  TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
             seq        INTEGER NOT NULL,
             id         TEXT NOT NULL UNIQUE,
             turn       INTEGER NOT NULL,
             status     TEXT NOT NULL,
             kind_type  TEXT NOT NULL,
             kind_json  TEXT NOT NULL,
             created_at INTEGER NOT NULL,
             updated_at INTEGER NOT NULL,
             PRIMARY KEY (thread_id, seq)
         );

         CREATE TABLE messages (
             id               TEXT PRIMARY KEY,
             thread_id        TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
             queue_pos        INTEGER NOT NULL,
             text             TEXT NOT NULL,
             attachments_json TEXT NOT NULL,
             options_json     TEXT NOT NULL,
             state            TEXT NOT NULL,
             item_id          TEXT,
             device           TEXT,
             created_at       INTEGER NOT NULL,
             started_at       INTEGER,
             ended_at         INTEGER
         );
         CREATE INDEX idx_messages_thread_queue ON messages(thread_id, queue_pos);

         CREATE TABLE attachments (
             id        TEXT PRIMARY KEY,
             thread_id TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
             name      TEXT NOT NULL,
             mime      TEXT NOT NULL,
             bytes     INTEGER NOT NULL
         );
         CREATE INDEX idx_attachments_thread ON attachments(thread_id);",
    )?;
    Ok(())
}

/// Version 2: messages may be `removed` (no change to the table: `state` is free text), and a
/// thread keeps its provider's own record beside its native id.
fn migrate_v2(tx: &Transaction<'_>, _now: i64) -> Result<(), StoreError> {
    tx.execute_batch("ALTER TABLE threads ADD COLUMN native_record TEXT;")?;
    Ok(())
}

/// Version 3: an attachment has an age and the device that added it, and the messages that carry
/// it are kept in a link table (a failed message sent again carries the same attachments). An
/// attachment no message carries is unsent. The messages of an earlier store keep theirs; every
/// earlier attachment is dated to the migration, so none is swept before a day has passed.
fn migrate_v3(tx: &Transaction<'_>, now: i64) -> Result<(), StoreError> {
    tx.execute_batch(
        "ALTER TABLE attachments ADD COLUMN created_at INTEGER NOT NULL DEFAULT 0;
         ALTER TABLE attachments ADD COLUMN device TEXT;
         CREATE TABLE message_attachments (
             message_id    TEXT NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
             attachment_id TEXT NOT NULL REFERENCES attachments(id) ON DELETE CASCADE,
             PRIMARY KEY (message_id, attachment_id)
         );
         CREATE INDEX idx_message_attachments_attachment
             ON message_attachments(attachment_id);
         INSERT OR IGNORE INTO message_attachments (message_id, attachment_id)
             SELECT m.id, j.value
             FROM messages m, json_each(m.attachments_json) j
             WHERE m.state != 'removed'
               AND j.value IN (SELECT a.id FROM attachments a WHERE a.thread_id = m.thread_id);",
    )?;
    tx.execute("UPDATE attachments SET created_at = ?1", [now])?;
    Ok(())
}

/// Version 4: `search` (see [`crate::search`]). A thread keeps its title lower-cased beside it,
/// scanned with `instr`; user and assistant messages are kept lower-cased in an FTS5 index with
/// the `trigram` tokenizer (case-sensitive, since the text is lower-cased already). Its rows are
/// numbered in `search_items` in the order the items were first written, so the newest come first
/// by row number, each with its item's thread, so what an asker may see is checked without reading
/// the items. The index keeps no copy of the text (`content=''`); a row goes with its item,
/// also when the item goes with its thread or project. Every earlier title and message is indexed
/// here, oldest first.
fn migrate_v4(tx: &Transaction<'_>, _now: i64) -> Result<(), StoreError> {
    tx.execute_batch(
        "ALTER TABLE threads ADD COLUMN title_search TEXT NOT NULL DEFAULT '';
         CREATE TABLE search_items (
             id        INTEGER PRIMARY KEY,
             item_id   TEXT NOT NULL UNIQUE,
             thread_id TEXT NOT NULL
         );
         CREATE VIRTUAL TABLE search_text USING fts5(
             body,
             tokenize = 'trigram case_sensitive 1',
             content = '',
             contentless_delete = 1
         );
         CREATE TRIGGER items_search_gone AFTER DELETE ON items BEGIN
             DELETE FROM search_text
                 WHERE rowid IN (SELECT id FROM search_items WHERE item_id = old.id);
             DELETE FROM search_items WHERE item_id = old.id;
         END;",
    )?;
    let titles: Vec<(String, String)> = {
        let mut stmt = tx.prepare("SELECT id, title FROM threads")?;
        let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        rows.collect::<Result<_, _>>()?
    };
    for (id, title) in titles {
        tx.execute(
            "UPDATE threads SET title_search = ?2 WHERE id = ?1",
            params![id, searchable(&title)],
        )?;
    }
    let mut stmt = tx.prepare(
        "SELECT id, thread_id, kind_json FROM items
         WHERE kind_type IN ('user-message', 'assistant-message')
         ORDER BY created_at ASC, rowid ASC",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        let thread_id: String = row.get(1)?;
        let kind_json: String = row.get(2)?;
        let kind: ItemKind = serde_json::from_str(&kind_json)?;
        index_item_tx(tx, &id, &thread_id, &kind, false)?;
    }
    Ok(())
}

/// Version 5: a thread may be kept from paired phones (`not_for_phones`, off for every earlier
/// thread), and a project keeps the folder its path led to when it was added (`real_path`), so a
/// turn can tell when a link in it was moved. An earlier project gets it now when its folder
/// resolves; one that does not resolve gets it the first time it is used.
fn migrate_v5(tx: &Transaction<'_>, _now: i64) -> Result<(), StoreError> {
    tx.execute_batch(
        "ALTER TABLE threads ADD COLUMN not_for_phones INTEGER NOT NULL DEFAULT 0;
         ALTER TABLE projects ADD COLUMN real_path TEXT;",
    )?;
    let projects: Vec<(String, String)> = {
        let mut stmt = tx.prepare("SELECT id, path FROM projects")?;
        let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        rows.collect::<Result<_, _>>()?
    };
    for (id, path) in projects {
        if let Some(real) = real_folder(Path::new(&path)) {
            tx.execute(
                "UPDATE projects SET real_path = ?2 WHERE id = ?1",
                params![id, real],
            )?;
        }
    }
    Ok(())
}

/// Version 6: the sessions of the old `relay remote` server that were brought in, each by its old
/// id with the thread it became, so none is brought in twice. A record stays when its thread is
/// removed: the owner removed it.
fn migrate_v6(tx: &Transaction<'_>, _now: i64) -> Result<(), StoreError> {
    tx.execute_batch(
        "CREATE TABLE old_remote_sessions (
             old_id      TEXT PRIMARY KEY,
             thread_id   TEXT NOT NULL,
             imported_at INTEGER NOT NULL
         );",
    )?;
    Ok(())
}

/// Version 7: titles and messages are kept for searching folded by the one rule of
/// [`searchable`] (which now also drops the combining dot above and reads the dotless i as `i`):
/// every earlier title and message is folded again, each message keeping its row number.
fn migrate_v7(tx: &Transaction<'_>, _now: i64) -> Result<(), StoreError> {
    let titles: Vec<(String, String)> = {
        let mut stmt = tx.prepare("SELECT id, title FROM threads")?;
        let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        rows.collect::<Result<_, _>>()?
    };
    for (id, title) in titles {
        tx.execute(
            "UPDATE threads SET title_search = ?2 WHERE id = ?1",
            params![id, searchable(&title)],
        )?;
    }
    let indexed: Vec<(String, String, String)> = {
        let mut stmt = tx.prepare(
            "SELECT i.id, i.thread_id, i.kind_json
             FROM search_items m JOIN items i ON i.id = m.item_id
             ORDER BY m.id ASC",
        )?;
        let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
        rows.collect::<Result<_, _>>()?
    };
    for (id, thread_id, kind_json) in indexed {
        let kind: ItemKind = serde_json::from_str(&kind_json)?;
        index_item_tx(tx, &id, &thread_id, &kind, true)?;
    }
    Ok(())
}

/// Version 8: a thread keeps how many commands its last turn left running in the background
/// (`background_commands`, 0 for every earlier thread), and when it continues by itself after a
/// usage limit renews (`continue_at`, Unix ms) with the paired device that asked for it
/// (`continue_by`, none for the desktop); no earlier thread continues by itself.
fn migrate_v8(tx: &Transaction<'_>, _now: i64) -> Result<(), StoreError> {
    // A column already there (a store moved back to an earlier version number) is kept as it is.
    let known: HashSet<String> = {
        let mut stmt = tx.prepare("SELECT name FROM pragma_table_info('threads')")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        rows.collect::<Result<_, _>>()?
    };
    for (name, kind) in [
        ("background_commands", "INTEGER NOT NULL DEFAULT 0"),
        ("continue_at", "INTEGER"),
        ("continue_by", "TEXT"),
    ] {
        if !known.contains(name) {
            tx.execute_batch(&format!("ALTER TABLE threads ADD COLUMN {name} {kind};"))?;
        }
    }
    Ok(())
}

/// Version 9: a thread's continuation keeps exactly what it runs at its time
/// (`continue_message`, with `continue_retry` set when that is the failed message sent again)
/// and whether full access was confirmed for it when it was asked for (`continue_full`). One
/// kept before does not say what it runs: it is taken away, and runs nothing.
fn migrate_v9(tx: &Transaction<'_>, _now: i64) -> Result<(), StoreError> {
    // A column already there (a store moved back to an earlier version number) is kept as it is.
    let known: HashSet<String> = {
        let mut stmt = tx.prepare("SELECT name FROM pragma_table_info('threads')")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        rows.collect::<Result<_, _>>()?
    };
    for (name, kind) in [
        ("continue_message", "TEXT"),
        ("continue_retry", "INTEGER"),
        ("continue_full", "INTEGER"),
    ] {
        if !known.contains(name) {
            tx.execute_batch(&format!("ALTER TABLE threads ADD COLUMN {name} {kind};"))?;
        }
    }
    tx.execute(
        "UPDATE threads SET continue_at = NULL, continue_by = NULL
         WHERE continue_at IS NOT NULL AND continue_message IS NULL",
        [],
    )?;
    Ok(())
}

/// Version 10: a thread may run in a working copy Relay made for it: its folder as made
/// (`worktree_path`), its branch and base commit, whether Relay deleted it (`worktree_removed`),
/// and where its folder resolved once made (`worktree_real_path`, never sent). No earlier thread
/// has one; every row is kept.
fn migrate_v10(tx: &Transaction<'_>, _now: i64) -> Result<(), StoreError> {
    // A column already there (a store moved back to an earlier version number) is kept as it is.
    let known: HashSet<String> = {
        let mut stmt = tx.prepare("SELECT name FROM pragma_table_info('threads')")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        rows.collect::<Result<_, _>>()?
    };
    for (name, kind) in [
        ("worktree_path", "TEXT"),
        ("worktree_branch", "TEXT"),
        ("worktree_base", "TEXT"),
        ("worktree_removed", "INTEGER NOT NULL DEFAULT 0"),
        ("worktree_real_path", "TEXT"),
    ] {
        if !known.contains(name) {
            tx.execute_batch(&format!("ALTER TABLE threads ADD COLUMN {name} {kind};"))?;
        }
    }
    Ok(())
}

/// Version 11: restore points of a thread's working copy (`restore_points`: thread, turn, start
/// or end, the commit when made, what became of it, and when), deleted with their thread; and on
/// the thread, the restore that can be undone (`restore_turn`, `restore_at`, and
/// `restore_partial` when it stopped part way) and the newest turn
/// whose points were let go of when they got old (`restore_dropped`). No earlier thread has any;
/// every row is kept.
fn migrate_v11(tx: &Transaction<'_>, _now: i64) -> Result<(), StoreError> {
    // A column already there (a store moved back to an earlier version number) is kept as it is.
    let known: HashSet<String> = {
        let mut stmt = tx.prepare("SELECT name FROM pragma_table_info('threads')")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        rows.collect::<Result<_, _>>()?
    };
    for (name, kind) in [
        ("restore_turn", "INTEGER"),
        ("restore_at", "INTEGER"),
        ("restore_partial", "INTEGER"),
        ("restore_dropped", "INTEGER"),
    ] {
        if !known.contains(name) {
            tx.execute_batch(&format!("ALTER TABLE threads ADD COLUMN {name} {kind};"))?;
        }
    }
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS restore_points (
             thread_id TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
             turn      INTEGER NOT NULL,
             kind      TEXT NOT NULL,
             commit_id TEXT,
             state     TEXT NOT NULL,
             at        INTEGER NOT NULL,
             PRIMARY KEY (thread_id, turn, kind)
         );",
    )?;
    Ok(())
}

/// Version 12: the folder of git's record of a thread's working copy (`worktree_record`, never
/// sent), by which the copy is known from another working copy at its place. For a copy made
/// before, it is filled where it can be found again: the copy was not deleted, its folder still
/// resolves where it resolved when made, and its pointer and git's record lead to each other;
/// Relay's mark is then left in that record, as for a copy made now
/// ([`crate::worktrees::RECORD_MARK`]). Any other copy keeps none, and is no longer taken for the
/// session's copy. Every row is kept.
fn migrate_v12(tx: &Transaction<'_>, _now: i64) -> Result<(), StoreError> {
    let known: HashSet<String> = {
        let mut stmt = tx.prepare("SELECT name FROM pragma_table_info('threads')")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        rows.collect::<Result<_, _>>()?
    };
    if !known.contains("worktree_record") {
        tx.execute_batch("ALTER TABLE threads ADD COLUMN worktree_record TEXT;")?;
    }
    let copies: Vec<(String, String, String)> = {
        let mut stmt = tx.prepare(
            "SELECT id, worktree_path, worktree_real_path FROM threads
             WHERE worktree_path IS NOT NULL AND worktree_real_path IS NOT NULL
               AND worktree_removed = 0 AND worktree_record IS NULL",
        )?;
        let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
        rows.collect::<Result<_, _>>()?
    };
    for (id, path, real) in copies {
        if real_folder(Path::new(&path)).as_deref() != Some(real.as_str()) {
            continue;
        }
        if let Some(record) = crate::worktrees::record_of(Path::new(&real))
            && crate::worktrees::mark_record(&record)
        {
            tx.execute(
                "UPDATE threads SET worktree_record = ?2 WHERE id = ?1",
                params![id, record.to_string_lossy()],
            )?;
        }
    }
    Ok(())
}

/// Version 13: a sub-session names the thread whose agent gave it its work (`parent_id`), and
/// goes with it; a message that carries such work says so (`given`). Every row is kept.
fn migrate_v13(tx: &Transaction<'_>, _now: i64) -> Result<(), StoreError> {
    let knows = |table: &str, column: &str| {
        tx.prepare("SELECT 1 FROM pragma_table_info(?1) WHERE name = ?2")?
            .exists([table, column])
    };
    if !knows("threads", "parent_id")? {
        tx.execute_batch(
            "ALTER TABLE threads
                 ADD COLUMN parent_id TEXT REFERENCES threads(id) ON DELETE CASCADE;",
        )?;
    }
    if !knows("messages", "given")? {
        tx.execute_batch("ALTER TABLE messages ADD COLUMN given INTEGER NOT NULL DEFAULT 0;")?;
    }
    tx.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_threads_parent ON threads(parent_id)
             WHERE parent_id IS NOT NULL;",
    )?;
    Ok(())
}

/// The folder `path` leads to now, every link followed, written as git and the agents' CLIs take it
/// ([`relay_core::fs_util::real_path`]); `None` when it does not resolve to a folder.
pub fn real_folder(path: &Path) -> Option<String> {
    let real = relay_core::fs_util::real_path(path).ok()?;
    real.is_dir().then(|| real.to_string_lossy().into_owned())
}

/// Keeps the message index in step with item `item_id` of thread `thread_id`: its lower-cased
/// text when it is a user or assistant message with text. `replace`: the item may be indexed
/// already (its text changed); it keeps its row number.
fn index_item_tx(
    tx: &Transaction<'_>,
    item_id: &str,
    thread_id: &str,
    kind: &ItemKind,
    replace: bool,
) -> Result<(), StoreError> {
    let known: Option<i64> = if replace {
        tx.query_row(
            "SELECT id FROM search_items WHERE item_id = ?1",
            [item_id],
            |row| row.get(0),
        )
        .optional()?
    } else {
        None
    };
    if let Some(rowid) = known {
        tx.execute("DELETE FROM search_text WHERE rowid = ?1", [rowid])?;
    }
    let Some(text) = item_text(kind).filter(|text| !text.is_empty()) else {
        if known.is_some() {
            tx.execute("DELETE FROM search_items WHERE item_id = ?1", [item_id])?;
        }
        return Ok(());
    };
    let rowid = match known {
        Some(rowid) => rowid,
        None => {
            tx.execute(
                "INSERT INTO search_items (item_id, thread_id) VALUES (?1, ?2)",
                [item_id, thread_id],
            )?;
            tx.last_insert_rowid()
        }
    };
    tx.execute(
        "INSERT INTO search_text (rowid, body) VALUES (?1, ?2)",
        params![rowid, searchable(text)],
    )?;
    Ok(())
}

fn tighten_sqlite_sidecars(db_path: &Path) -> Result<(), StoreError> {
    for suffix in ["-wal", "-shm"] {
        let mut os = OsString::from(db_path.as_os_str());
        os.push(suffix);
        let sidecar = PathBuf::from(os);
        if sidecar.exists() {
            set_mode(&sidecar, 0o600)?;
        }
    }
    Ok(())
}

/// Removes `path` with all it holds; one already gone is fine. What could not be removed comes
/// back.
fn remove_dir_if_present(path: &Path) -> Option<Leftover> {
    match fs::remove_dir_all(path) {
        Ok(()) => None,
        Err(err) if err.kind() == io::ErrorKind::NotFound => None,
        Err(error) => Some(Leftover {
            path: path.to_path_buf(),
            error,
        }),
    }
}

fn normalize_project_path(path: &Path) -> (String, String) {
    let raw = path.to_string_lossy();
    let trimmed = trim_trailing_seps(&raw);
    let name = Path::new(trimmed)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| trimmed.to_owned());
    (trimmed.to_owned(), name)
}

fn trim_trailing_seps(raw: &str) -> &str {
    let mut s = raw;
    while s.len() > 1 && (s.ends_with('/') || s.ends_with('\\')) {
        if s.len() == 3 && s.as_bytes()[1] == b':' {
            break;
        }
        s = &s[..s.len() - 1];
    }
    s
}

fn ensure_project_exists(tx: &Transaction<'_>, id: &str) -> Result<(), StoreError> {
    tx.query_row("SELECT 1 FROM projects WHERE id = ?1", [id], |_| Ok(()))
        .optional()?
        .ok_or(StoreError::NotFound("project"))
}

/// The SQL condition, over `attachments a`, that no message carries the attachment.
const UNSENT: &str =
    "NOT EXISTS (SELECT 1 FROM message_attachments l WHERE l.attachment_id = a.id)";

fn ensure_attachment_exists(tx: &Transaction<'_>, id: &str) -> Result<(), StoreError> {
    tx.query_row("SELECT 1 FROM attachments WHERE id = ?1", [id], |_| Ok(()))
        .optional()?
        .ok_or(StoreError::NotFound("attachment"))
}

fn attachment_unsent_tx(tx: &Transaction<'_>, id: &str) -> Result<bool, StoreError> {
    let carried = tx
        .query_row(
            "SELECT 1 FROM message_attachments WHERE attachment_id = ?1 LIMIT 1",
            [id],
            |_| Ok(()),
        )
        .optional()?
        .is_some();
    Ok(!carried)
}

fn ensure_thread_exists(tx: &Transaction<'_>, id: &str) -> Result<(), StoreError> {
    tx.query_row("SELECT 1 FROM threads WHERE id = ?1", [id], |_| Ok(()))
        .optional()?
        .ok_or(StoreError::NotFound("thread"))
}

fn save_thread_tx(tx: &Transaction<'_>, thread: &Thread) -> Result<Thread, StoreError> {
    let error_json = thread
        .error
        .as_ref()
        .map(serde_json::to_string)
        .transpose()?;
    let changed = tx.execute(
        "UPDATE threads SET
            project_id = ?2,
            agent = ?3,
            account_id = ?4,
            account_name = ?5,
            native_id = ?6,
            title = ?7,
            model = ?8,
            effort = ?9,
            access = ?10,
            state = ?11,
            unread = ?12,
            pinned = ?13,
            archived = ?14,
            error_json = ?15,
            turn = ?16,
            updated_at = ?17,
            title_search = ?18,
            not_for_phones = ?19
         WHERE id = ?1",
        params![
            thread.id,
            thread.project_id,
            thread.agent.as_str(),
            thread.account_id,
            thread.account_name,
            thread.native_id,
            thread.title,
            thread.model,
            thread.effort,
            thread.access.as_str(),
            thread.state.as_str(),
            thread.unread,
            thread.pinned,
            thread.archived,
            error_json,
            thread.turn,
            thread.updated_at,
            searchable(&thread.title),
            thread.not_for_phones,
        ],
    )?;
    if changed == 0 {
        return Err(StoreError::NotFound("thread"));
    }
    load_thread(tx, &thread.id)?.ok_or(StoreError::NotFound("thread"))
}

fn append_item_tx(
    tx: &Transaction<'_>,
    now: i64,
    thread_id: &str,
    turn: i64,
    kind: ItemKind,
    status: ItemStatus,
) -> Result<Item, StoreError> {
    ensure_thread_exists(tx, thread_id)?;
    let seq: i64 = tx.query_row(
        "SELECT COALESCE(MAX(seq), 0) + 1 FROM items WHERE thread_id = ?1",
        [thread_id],
        |row| row.get(0),
    )?;
    let kind_type = kind.tag();
    let kind_json = serde_json::to_string(&kind)?;
    let item = Item {
        id: new_id(),
        thread_id: thread_id.to_owned(),
        seq,
        turn,
        status,
        kind,
        created_at: now,
        updated_at: now,
    };
    tx.execute(
        "INSERT INTO items (
            thread_id, seq, id, turn, status, kind_type, kind_json, created_at, updated_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            item.thread_id,
            item.seq,
            item.id,
            item.turn,
            item.status.as_str(),
            kind_type,
            kind_json,
            item.created_at,
            item.updated_at,
        ],
    )?;
    index_item_tx(tx, &item.id, &item.thread_id, &item.kind, false)?;
    Ok(item)
}

fn save_item_tx(tx: &Transaction<'_>, now: i64, item: &Item) -> Result<Item, StoreError> {
    let kind_type = item.kind.tag();
    let kind_json = serde_json::to_string(&item.kind)?;
    let changed = tx.execute(
        "UPDATE items SET
            turn = ?2,
            status = ?3,
            kind_type = ?4,
            kind_json = ?5,
            updated_at = ?6
         WHERE id = ?1",
        params![
            item.id,
            item.turn,
            item.status.as_str(),
            kind_type,
            kind_json,
            now,
        ],
    )?;
    if changed == 0 {
        return Err(StoreError::NotFound("item"));
    }
    index_item_tx(tx, &item.id, &item.thread_id, &item.kind, true)?;
    load_item(tx, &item.id)?.ok_or(StoreError::NotFound("item"))
}

fn mark_started_tx(
    tx: &Transaction<'_>,
    now: i64,
    id: &str,
    item_id: &str,
) -> Result<Message, StoreError> {
    let changed = tx.execute(
        "UPDATE messages
         SET state = 'started', item_id = ?2, started_at = ?3
         WHERE id = ?1",
        params![id, item_id, now],
    )?;
    if changed == 0 {
        return Err(StoreError::NotFound("message"));
    }
    load_message(tx, id)?.ok_or(StoreError::NotFound("message"))
}

fn mark_ended_tx(
    tx: &Transaction<'_>,
    now: i64,
    id: &str,
    state: MessageState,
) -> Result<Message, StoreError> {
    let changed = tx.execute(
        "UPDATE messages
         SET state = ?2, ended_at = ?3
         WHERE id = ?1",
        params![id, state.as_str(), now],
    )?;
    if changed == 0 {
        return Err(StoreError::NotFound("message"));
    }
    // A message that ends without ever showing the owner's item (refused or failed while it
    // waited) will never run: its images are let go, unsent again unless another message
    // carries them, and the sweep takes them in time.
    tx.execute(
        "DELETE FROM message_attachments
         WHERE message_id = ?1
           AND EXISTS (SELECT 1 FROM messages WHERE id = ?1 AND item_id IS NULL)",
        [id],
    )?;
    load_message(tx, id)?.ok_or(StoreError::NotFound("message"))
}

fn parse_agent(value: &str) -> Result<Agent, StoreError> {
    match value {
        "claude" => Ok(Agent::Claude),
        "codex" => Ok(Agent::Codex),
        "antigravity" => Ok(Agent::Antigravity),
        other => Err(StoreError::Corrupt(format!("unknown agent: {other}"))),
    }
}

fn row_to_project(row: &Row<'_>) -> rusqlite::Result<Project> {
    Ok(Project {
        id: row.get(0)?,
        path: row.get(1)?,
        name: row.get(2)?,
        phone: row.get(3)?,
        created_at: row.get(4)?,
        missing: false,
    })
}

fn load_thread(tx: &Transaction<'_>, id: &str) -> Result<Option<Thread>, StoreError> {
    let mut stmt = tx.prepare(
        "SELECT id, project_id, agent, account_id, account_name, native_id,
                title, model, effort, access, state, unread, pinned, archived,
                error_json, turn, created_at, updated_at, not_for_phones,
                background_commands, continue_at, worktree_path, worktree_branch,
                worktree_base, worktree_removed, restore_turn, restore_at, restore_partial,
                parent_id
         FROM threads
         WHERE id = ?1",
    )?;
    let mut rows = stmt.query([id])?;
    match rows.next()? {
        Some(row) => Ok(Some(row_to_thread(row)?)),
        None => Ok(None),
    }
}

fn row_to_thread(row: &Row<'_>) -> Result<Thread, StoreError> {
    let agent_str: String = row.get(2)?;
    let access_str: String = row.get(9)?;
    let state_str: String = row.get(10)?;
    let error_json: Option<String> = row.get(14)?;

    let agent = parse_agent(&agent_str)?;
    let access = AccessMode::parse(&access_str)
        .ok_or_else(|| StoreError::Corrupt(format!("unknown access mode: {access_str}")))?;
    let state = ThreadState::parse(&state_str)
        .ok_or_else(|| StoreError::Corrupt(format!("unknown thread state: {state_str}")))?;
    let error: Option<Failure> = error_json
        .as_deref()
        .map(serde_json::from_str)
        .transpose()?;
    // A thread has a working copy when its folder is kept; the other three come with it.
    let worktree = match row.get::<_, Option<String>>(21)? {
        Some(path) => Some(ThreadWorktree {
            path,
            branch: row.get::<_, Option<String>>(22)?.unwrap_or_default(),
            base: row.get::<_, Option<String>>(23)?.unwrap_or_default(),
            removed: row.get(24)?,
        }),
        None => None,
    };
    let restore = match (
        row.get::<_, Option<i64>>(25)?,
        row.get::<_, Option<i64>>(26)?,
    ) {
        (Some(turn), Some(at)) => Some(ThreadRestore {
            turn,
            at,
            partial: row.get::<_, Option<bool>>(27)?.unwrap_or(false),
        }),
        _ => None,
    };

    Ok(Thread {
        id: row.get(0)?,
        project_id: row.get(1)?,
        agent,
        account_id: row.get(3)?,
        account_name: row.get(4)?,
        native_id: row.get(5)?,
        title: row.get(6)?,
        model: row.get(7)?,
        effort: row.get(8)?,
        access,
        state,
        unread: row.get(11)?,
        pinned: row.get(12)?,
        archived: row.get(13)?,
        error,
        turn: row.get(15)?,
        created_at: row.get(16)?,
        updated_at: row.get(17)?,
        not_for_phones: row.get(18)?,
        background_commands: u32::try_from(row.get::<_, i64>(19)?.max(0)).unwrap_or(u32::MAX),
        continue_at: row.get(20)?,
        worktree,
        restore,
        parent_id: row.get(28)?,
    })
}

fn row_to_restore_point(row: &Row<'_>) -> Result<RestorePoint, StoreError> {
    let kind: String = row.get(2)?;
    let state: String = row.get(4)?;
    Ok(RestorePoint {
        thread_id: row.get(0)?,
        turn: row.get(1)?,
        kind: PointKind::parse(&kind)
            .ok_or_else(|| StoreError::Corrupt(format!("unknown restore point kind: {kind}")))?,
        commit: row.get(3)?,
        state: PointState::parse(&state)
            .ok_or_else(|| StoreError::Corrupt(format!("unknown restore point state: {state}")))?,
        at: row.get(5)?,
    })
}

fn load_item(tx: &Transaction<'_>, id: &str) -> Result<Option<Item>, StoreError> {
    let mut stmt = tx.prepare(
        "SELECT id, thread_id, seq, turn, status, kind_json, created_at, updated_at
         FROM items
         WHERE id = ?1",
    )?;
    let mut rows = stmt.query([id])?;
    match rows.next()? {
        Some(row) => Ok(Some(row_to_item(row)?)),
        None => Ok(None),
    }
}

fn row_to_item(row: &Row<'_>) -> Result<Item, StoreError> {
    let status_str: String = row.get(4)?;
    let kind_json: String = row.get(5)?;
    let status = ItemStatus::parse(&status_str)
        .ok_or_else(|| StoreError::Corrupt(format!("unknown item status: {status_str}")))?;
    let kind: ItemKind = serde_json::from_str(&kind_json)?;

    Ok(Item {
        id: row.get(0)?,
        thread_id: row.get(1)?,
        seq: row.get(2)?,
        turn: row.get(3)?,
        status,
        kind,
        created_at: row.get(6)?,
        updated_at: row.get(7)?,
    })
}

fn load_message(tx: &Transaction<'_>, id: &str) -> Result<Option<Message>, StoreError> {
    let mut stmt = tx.prepare(
        "SELECT id, thread_id, text, attachments_json, options_json,
                state, item_id, device, created_at, started_at, ended_at
         FROM messages
         WHERE id = ?1",
    )?;
    let mut rows = stmt.query([id])?;
    match rows.next()? {
        Some(row) => Ok(Some(row_to_message(row)?)),
        None => Ok(None),
    }
}

fn row_to_message(row: &Row<'_>) -> Result<Message, StoreError> {
    let attachments_json: String = row.get(3)?;
    let options_json: String = row.get(4)?;
    let state_str: String = row.get(5)?;

    let attachments: Vec<String> = serde_json::from_str(&attachments_json)?;
    let options: TurnOptions = serde_json::from_str(&options_json)?;
    let state = MessageState::parse(&state_str)
        .ok_or_else(|| StoreError::Corrupt(format!("unknown message state: {state_str}")))?;

    Ok(Message {
        id: row.get(0)?,
        thread_id: row.get(1)?,
        text: row.get(2)?,
        attachments,
        options,
        state,
        item_id: row.get(6)?,
        device: row.get(7)?,
        created_at: row.get(8)?,
        started_at: row.get(9)?,
        ended_at: row.get(10)?,
    })
}
