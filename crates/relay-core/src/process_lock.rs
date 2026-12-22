//! Port of `electron/core/process-lock.ts`: the lock file Relay's processes share, the menu-bar
//! app and the CLI.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::clock::now_ms;
use crate::continuation_journal::{PrivateJsonError, read_private_json};
use crate::fs_util::{
    FileId, create_new_private, create_private_dir_all, dirname, iso_timestamp, mtime_ms,
    parse_iso_ms, safe_integer, sync_directory,
};

/// Which side holds a lock. A holder whose file cannot be read is `Unknown`; it is never written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LockBy {
    App,
    Cli,
    Unknown,
}

/// Who holds a lock: the file's JSON, keys in this order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LockInfo {
    pub pid: i64,
    pub token: String,
    pub by: LockBy,
    pub kind: String,
    /// ISO 8601, `Date#toISOString`.
    pub started_at: String,
}

/// The lock is held by a live holder.
#[derive(Debug, Clone, thiserror::Error)]
#[error("{}", busy_message(.holder.by))]
pub struct LockBusyError {
    pub holder: LockInfo,
}

// Fixed sentences, so the app can show them translated (src/messages.ts); the relay CLI
// describes the holder itself.
fn busy_message(by: LockBy) -> &'static str {
    match by {
        LockBy::App => "Relay.app is using Claude Desktop. Try again when it ends.",
        LockBy::Cli => {
            "A relay command in a terminal is using Claude Desktop. Try again when it ends."
        }
        LockBy::Unknown => "Another Relay process is using Claude Desktop. Try again when it ends.",
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ProcessLockError {
    #[error(transparent)]
    Busy(#[from] LockBusyError),
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// A point in `try_acquire` where another process may act; tests use it to stage races.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RacePoint {
    /// The create failed because the file exists; before the first look at it.
    CreateFailed,
    /// Right after that first look (`lstat`), before the file is read.
    Looked,
}

/// A call on the lock file; tests use it to say which one to refuse.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockCall {
    /// The create that takes the lock.
    Create,
    /// A look at the file (`lstat`).
    Look,
    /// The read that names its holder.
    Read,
    /// The delete, of a stale lock or by the holder that gives it back.
    Remove,
}

type StartedAt = dyn Fn(i64) -> Option<i64> + Send + Sync;
type Refuse = dyn Fn(LockCall) -> Option<io::Error> + Send + Sync;

/// Seams for tests; the defaults read the system.
#[derive(Default)]
pub struct LockDeps {
    /// When `pid` started, epoch ms, or None when it cannot be read.
    pub started_at: Option<Box<StartedAt>>,
    /// The time written into a new lock, epoch ms.
    pub now: Option<Box<dyn Fn() -> i64 + Send + Sync>>,
    #[doc(hidden)]
    pub race: Option<Box<dyn Fn(RacePoint) + Send + Sync>>,
    /// Refuses a call on the lock file with this error instead of making it, as Windows does
    /// while the file is being deleted.
    #[doc(hidden)]
    pub refuse: Option<Box<Refuse>>,
}

/// When `pid` started, epoch ms at 1 s resolution (as `ps -o lstart=` gives it), or None when no
/// such process runs or its start cannot be read.
pub fn process_started_at(pid: i64) -> Option<i64> {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
    let number = u32::try_from(pid).ok()?;
    let pid = Pid::from_u32(number);
    let mut system = System::new();
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        true,
        ProcessRefreshKind::nothing(),
    );
    let seconds = system
        .process(pid)
        .map(|process| process.start_time() as i64)
        .filter(|&seconds| seconds > 0);
    #[cfg(target_os = "macos")]
    let seconds = seconds.or_else(|| kernel_start_time(number));
    Some(seconds?.saturating_mul(1000))
}

/// When `pid` started, epoch seconds, from the kernel's process table. macOS tells it for every
/// process there, as `ps` does; what sysinfo asks is refused for another user's.
#[cfg(target_os = "macos")]
fn kernel_start_time(pid: u32) -> Option<i64> {
    /// `struct kinfo_proc` of <sys/sysctl.h>, 648 bytes, which libc does not have: it starts
    /// with `kp_proc.p_starttime`.
    #[repr(C)]
    struct KinfoProc {
        started: libc::timeval,
        _rest: [u8; 632],
    }
    let mut query = [
        libc::CTL_KERN,
        libc::KERN_PROC,
        libc::KERN_PROC_PID,
        libc::c_int::try_from(pid).ok()?,
    ];
    let mut found = std::mem::MaybeUninit::<KinfoProc>::zeroed();
    let mut size = size_of::<KinfoProc>();
    // SAFETY: the kernel writes at most `size` bytes into `found`, and `size` is its size.
    let answer = unsafe {
        libc::sysctl(
            query.as_mut_ptr(),
            query.len() as libc::c_uint,
            found.as_mut_ptr().cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    // No such process answers with nothing written, and no error.
    if answer != 0 || size != size_of::<KinfoProc>() {
        return None;
    }
    // SAFETY: plain numbers, for which any bytes are valid, zeroed and then filled whole.
    let seconds = unsafe { found.assume_init() }.started.tv_sec;
    (seconds > 0).then_some(seconds)
}

/// Whether `pid` is gone for sure (`kill(pid, 0)` says ESRCH).
fn pid_gone(pid: i64) -> bool {
    #[cfg(unix)]
    {
        // A pid beyond pid_t makes Node's process.kill throw a type error, which is not ESRCH.
        let Ok(pid) = libc::pid_t::try_from(pid) else {
            return false;
        };
        // SAFETY: signal 0 only checks that the process exists.
        if unsafe { libc::kill(pid, 0) } == 0 {
            return false;
        }
        io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
    }
    #[cfg(not(unix))]
    {
        use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
        let Ok(pid) = u32::try_from(pid) else {
            return false;
        };
        let pid = Pid::from_u32(pid);
        let mut system = System::new();
        system.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[pid]),
            true,
            ProcessRefreshKind::nothing(),
        );
        system.process(pid).is_none()
    }
}

/// Whether the process that wrote a lock at `started_at` still holds it: its pid runs, and that
/// pid's process did not start after the lock was written (a reused pid). A running pid whose
/// start cannot be read is the holder until shown otherwise.
pub fn holder_alive(pid: i64, started_at: &str, deps: &LockDeps) -> bool {
    if pid <= 0 || pid > (1 << 53) - 1 {
        return false;
    }
    if pid_gone(pid) {
        return false;
    }
    let began = match &deps.started_at {
        Some(f) => f(pid),
        None => process_started_at(pid),
    };
    let Some(began) = began else {
        return true;
    };
    !matches!(parse_iso_ms(started_at), Some(written) if began > written)
}

fn valid_info(value: &Value) -> Option<LockInfo> {
    let v = value.as_object()?;
    let pid = safe_integer(v.get("pid")?)?;
    let by = match v.get("by")?.as_str()? {
        "app" => LockBy::App,
        "cli" => LockBy::Cli,
        _ => return None,
    };
    Some(LockInfo {
        pid,
        token: v.get("token")?.as_str()?.to_owned(),
        by,
        kind: v.get("kind")?.as_str()?.to_owned(),
        started_at: v.get("startedAt")?.as_str()?.to_owned(),
    })
}

fn unknown_holder(meta: Option<&fs::Metadata>) -> LockInfo {
    let at = meta
        .and_then(|m| mtime_ms(m).ok())
        .map(|ms| ms as i64)
        .unwrap_or_else(now_ms);
    LockInfo {
        pid: 0,
        token: String::new(),
        by: LockBy::Unknown,
        kind: "unknown".to_owned(),
        started_at: iso_timestamp(at),
    }
}

fn is_not_found(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::NotFound
}

/// How long Windows may go on refusing the lock file before the refusal is taken for the
/// permission problem its error names.
const REFUSED_FOR: Duration = Duration::from_secs(1);

/// Whether Windows may have refused a call on the lock file only for a moment. While a file is
/// being deleted, opening it or creating it anew answers `ERROR_ACCESS_DENIED` (5), neither that
/// it exists nor that it is gone; and a file that another program has open without sharing its
/// deletion cannot be deleted, `ERROR_SHARING_VIOLATION` (32). A permission problem that lasts
/// has the same codes, so only time tells the two apart. Elsewhere an error is what it says.
fn refused_for_now(e: &io::Error) -> bool {
    cfg!(windows) && matches!(e.raw_os_error(), Some(5 | 32))
}

/// Why one try did not get through.
#[derive(Debug, thiserror::Error)]
enum Miss {
    /// The lock has a live holder.
    #[error(transparent)]
    Busy(#[from] LockBusyError),
    /// Windows refuses a call on the file, maybe only for a moment ([`refused_for_now`]).
    #[error(transparent)]
    Refused(io::Error),
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// Runs `attempt` every 10 ms until it gets through: past a busy lock for up to `wait`, and past
/// refusals as long, or until they went on for `REFUSED_FOR` when that is later.
fn retry<T>(wait: Duration, attempt: impl Fn() -> Result<T, Miss>) -> Result<T, ProcessLockError> {
    let until = Instant::now() + wait;
    let mut refused_since: Option<Instant> = None;
    loop {
        let (end, error) = match attempt() {
            Ok(done) => return Ok(done),
            Err(Miss::Io(e)) => return Err(e.into()),
            Err(Miss::Busy(busy)) => {
                refused_since = None;
                (until, busy.into())
            }
            Err(Miss::Refused(e)) => {
                let since = *refused_since.get_or_insert_with(Instant::now);
                (until.max(since + REFUSED_FOR), e.into())
            }
        };
        if Instant::now() >= end {
            return Err(error);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[derive(Default)]
struct Held {
    depth: u32,
    token: Option<String>,
}

/// A lock file shared by Relay's processes, the menu-bar app and the CLI. It holds the owner's
/// pid, a token, which side it is, what it does and when it began. Taking it is reentrant
/// within one instance. A lock whose holder has gone, or whose pid now belongs to a newer
/// process, is stale and is swept once, if it is still the same file.
pub struct ProcessLock {
    file: PathBuf,
    by: LockBy,
    deps: LockDeps,
    held: Mutex<Held>,
}

impl ProcessLock {
    /// A lock at `file` taken as `by`, which is `LockBy::App` or `LockBy::Cli`.
    pub fn new(file: impl Into<PathBuf>, by: LockBy) -> ProcessLock {
        ProcessLock::with_deps(file, by, LockDeps::default())
    }

    pub fn with_deps(file: impl Into<PathBuf>, by: LockBy, deps: LockDeps) -> ProcessLock {
        assert!(
            by != LockBy::Unknown,
            "a lock is taken by the app or the CLI"
        );
        ProcessLock {
            file: file.into(),
            by,
            deps,
            held: Mutex::new(Held::default()),
        }
    }

    pub fn file(&self) -> &Path {
        &self.file
    }

    fn state(&self) -> std::sync::MutexGuard<'_, Held> {
        self.held.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Whether this instance holds the lock.
    pub fn held(&self) -> bool {
        self.state().depth > 0
    }

    /// The live holder, or None when the lock is free or stale. Changes nothing.
    pub fn holder(&self) -> Option<LockInfo> {
        let info = self.read().unwrap_or_else(|_| self.unknown())?;
        if info.by == LockBy::Unknown || holder_alive(info.pid, &info.started_at, &self.deps) {
            Some(info)
        } else {
            None
        }
    }

    fn race(&self, point: RacePoint) {
        if let Some(f) = &self.deps.race {
            f(point);
        }
    }

    /// Makes a call on the lock file; the test seam may refuse it.
    fn call<T>(&self, at: LockCall, run: impl FnOnce() -> io::Result<T>) -> Result<T, Miss> {
        if let Some(e) = self.deps.refuse.as_ref().and_then(|refuse| refuse(at)) {
            return Err(Miss::Refused(e));
        }
        run().map_err(|e| {
            if refused_for_now(&e) {
                Miss::Refused(e)
            } else {
                Miss::Io(e)
            }
        })
    }

    /// The file as it is now (`lstat`), None when it is gone.
    fn look(&self) -> Result<Option<fs::Metadata>, Miss> {
        match self.call(LockCall::Look, || fs::symlink_metadata(&self.file)) {
            Ok(meta) => Ok(Some(meta)),
            Err(Miss::Io(e)) if is_not_found(&e) => Ok(None),
            Err(miss) => Err(miss),
        }
    }

    /// Deletes the file; already gone is fine.
    fn remove(&self) -> Result<(), Miss> {
        match self.call(LockCall::Remove, || fs::remove_file(&self.file)) {
            Err(Miss::Io(e)) if is_not_found(&e) => Ok(()),
            result => result,
        }
    }

    /// Takes the lock at once, or fails with `LockBusyError` naming its holder. Only a file
    /// Windows refuses for a moment is tried again, for up to `REFUSED_FOR`.
    pub fn try_acquire(&self, kind: &str) -> Result<(), ProcessLockError> {
        self.acquire(kind, Duration::ZERO)
    }

    /// One try at taking the lock.
    fn attempt(&self, kind: &str) -> Result<(), Miss> {
        let mut held = self.state();
        if held.depth > 0 {
            held.depth += 1;
            return Ok(());
        }
        let dir = dirname(&self.file);
        create_private_dir_all(dir)?;
        let mut last: Option<LockInfo> = None;
        for _attempt in 0..2 {
            let token = uuid::Uuid::new_v4().to_string();
            match self.call(LockCall::Create, || create_new_private(&self.file)) {
                Ok(mut fd) => {
                    let info = LockInfo {
                        pid: i64::from(std::process::id()),
                        token: token.clone(),
                        by: self.by,
                        kind: kind.to_owned(),
                        started_at: iso_timestamp(
                            self.deps.now.as_ref().map_or_else(now_ms, |f| f()),
                        ),
                    };
                    fd.write_all(&serde_json::to_vec(&info).map_err(io::Error::other)?)?;
                    fd.sync_all()?;
                    drop(fd);
                    sync_directory(dir)?;
                    held.token = Some(token);
                    held.depth = 1;
                    return Ok(());
                }
                Err(Miss::Io(e)) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(miss) => return Err(miss),
            }
            self.race(RacePoint::CreateFailed);
            // Released between the create and this look: try to create it again.
            let Some(before) = self.look()? else {
                continue;
            };
            let before_id = FileId::of_path(&self.file);
            self.race(RacePoint::Looked);
            last = self.read()?;
            // Released between the create and this read: try to create it again.
            if last.is_none() && !self.file.exists() {
                continue;
            }
            if last.is_none() {
                // Another process may be writing it this instant: look once more.
                std::thread::sleep(Duration::from_millis(20));
                last = self.read()?;
                if last.is_none() && !self.file.exists() {
                    continue;
                }
            }
            match &last {
                Some(info) if info.by != LockBy::Unknown => {
                    if holder_alive(info.pid, &info.started_at, &self.deps) {
                        return Err(LockBusyError {
                            holder: info.clone(),
                        }
                        .into());
                    }
                }
                _ => {
                    // Still unreadable: a writer that died mid-write long ago is stale.
                    if (now_ms() as f64) - mtime_ms(&before)? < 10_000.0 {
                        let holder = last
                            .clone()
                            .unwrap_or_else(|| unknown_holder(Some(&before)));
                        return Err(LockBusyError { holder }.into());
                    }
                }
            }
            let Some(current) = self.look()? else {
                continue;
            };
            let same = match (&before_id, FileId::of_path(&self.file)) {
                (Ok(a), Ok(b)) => *a == b,
                _ => false,
            };
            if current.is_symlink() || !same {
                let holder = last
                    .clone()
                    .unwrap_or_else(|| unknown_holder(Some(&current)));
                return Err(LockBusyError { holder }.into());
            }
            self.remove()?;
            sync_directory(dir)?;
        }
        // Gone again: the caller's retry will take it.
        let final_meta = fs::symlink_metadata(&self.file).ok();
        let holder = last.unwrap_or_else(|| unknown_holder(final_meta.as_ref()));
        Err(LockBusyError { holder }.into())
    }

    /// Takes the lock, retrying every 10 ms for up to `wait`; only for very short holds. On
    /// Windows a refusal near the end of `wait` still gets its `REFUSED_FOR`.
    pub fn acquire(&self, kind: &str, wait: Duration) -> Result<(), ProcessLockError> {
        retry(wait, || self.attempt(kind))
    }

    /// Gives one level back; the file goes with the last one, and only while it is ours.
    pub fn release(&self) {
        let mut held = self.state();
        if held.depth == 0 {
            return;
        }
        held.depth -= 1;
        if held.depth > 0 {
            return;
        }
        let token = held.token.take();
        // Tried again while Windows refuses it, up to `REFUSED_FOR`: a file left behind names
        // this live process, and keeps everyone out until it ends.
        let _ = retry(Duration::ZERO, || match self.read()? {
            Some(info) if Some(&info.token) == token.as_ref() => self.remove(),
            _ => Ok(()),
        });
    }

    /// The holder named in the file: None when there is no file, an `Unknown` holder when it
    /// cannot be read or is not a lock. A refused read says nothing about the holder.
    fn read(&self) -> Result<Option<LockInfo>, Miss> {
        let named = self.call(LockCall::Read, || {
            match read_private_json(&self.file, 4096) {
                Ok(raw) => Ok(valid_info(&raw)),
                Err(PrivateJsonError::Io(e)) => Err(e),
                Err(_) => Ok(None),
            }
        });
        match named {
            Ok(Some(info)) => Ok(Some(info)),
            Err(Miss::Io(e)) if is_not_found(&e) => Ok(None),
            Err(Miss::Refused(e)) => Err(Miss::Refused(e)),
            _ => Ok(self.unknown()),
        }
    }

    /// The holder of a file that names none; None when the file is gone: nobody holds it.
    fn unknown(&self) -> Option<LockInfo> {
        let meta = fs::symlink_metadata(&self.file).ok()?;
        Some(unknown_holder(Some(&meta)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // On unix 5 and 32 are EIO and EPIPE, which no wait gets past.
    #[test]
    fn a_refusal_passes_only_on_windows_and_only_with_its_two_codes() {
        let passes = |code| refused_for_now(&io::Error::from_raw_os_error(code));
        assert_eq!(passes(5), cfg!(windows));
        assert_eq!(passes(32), cfg!(windows));
        // Not found; EACCES and EEXIST; ERROR_FILE_EXISTS.
        for code in [2, 13, 17, 80] {
            assert!(!passes(code), "{code}");
        }
    }
}
