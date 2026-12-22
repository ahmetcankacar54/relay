//! Port of `tests/process-lock.test.ts`, plus the cross-language lock file checks.

mod lock_child;

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use lock_child::hold_in_child;
use relay_core::clock::now_ms;
use relay_core::fs_util::{iso_timestamp, parse_iso_ms};
use relay_core::process_lock::{
    LockBy, LockCall, LockDeps, ProcessLock, ProcessLockError, RacePoint, holder_alive,
    process_started_at,
};

/// A lock file in a fresh temporary folder, the folder removed when the guard drops.
fn temp_lock() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::Builder::new()
        .prefix("relay-lock-")
        .tempdir()
        .unwrap();
    let file = dir.path().join("vault").join("operation.lock");
    (dir, file)
}

/// A pid no process has: far above macOS's pid range.
const DEAD_PID: i64 = 999_999;

/// This process's parent, which runs for the whole test.
fn parent_pid() -> i64 {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
    let me = Pid::from_u32(std::process::id());
    let mut system = System::new();
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[me]),
        true,
        ProcessRefreshKind::nothing(),
    );
    i64::from(system.process(me).unwrap().parent().unwrap().as_u32())
}

fn write_lock(file: &std::path::Path, json: &str) {
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, json).unwrap();
}

fn busy(result: Result<(), ProcessLockError>) -> relay_core::process_lock::LockInfo {
    match result {
        Err(ProcessLockError::Busy(e)) => e.holder,
        other => panic!("expected LockBusyError, got {other:?}"),
    }
}

#[test]
fn a_live_holder_in_another_process_makes_try_acquire_throw_lock_busy_error_naming_it() {
    let (_dir, file) = temp_lock();
    let child = hold_in_child(&file, "switch", "cli", 0);
    let holder = busy(ProcessLock::new(&file, LockBy::App).try_acquire("switch"));
    assert_eq!(holder.by, LockBy::Cli);
    assert_eq!(holder.kind, "switch");
    assert_eq!(holder.pid, child.pid());
    assert_eq!(
        ProcessLock::new(&file, LockBy::App).holder().map(|h| h.pid),
        Some(child.pid())
    );
}

#[test]
fn a_dead_holders_lock_is_swept_and_taken() {
    let (_dir, file) = temp_lock();
    write_lock(
        &file,
        &format!(
            r#"{{"pid":{DEAD_PID},"token":"x","by":"cli","kind":"switch","startedAt":"{}"}}"#,
            iso_timestamp(now_ms())
        ),
    );
    let lock = ProcessLock::new(&file, LockBy::App);
    assert_eq!(lock.holder(), None);
    lock.try_acquire("merge").unwrap();
    let written: serde_json::Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    assert_eq!(written["pid"], i64::from(std::process::id()));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    lock.release();
    assert!(!file.exists());
}

#[test]
fn a_pid_reused_by_a_newer_process_counts_as_stale() {
    let (_dir, file) = temp_lock();
    write_lock(
        &file,
        &format!(
            r#"{{"pid":{},"token":"x","by":"app","kind":"switch","startedAt":"2026-01-01T00:00:00.000Z"}}"#,
            parent_pid()
        ),
    );
    let lock = ProcessLock::with_deps(
        &file,
        LockBy::Cli,
        LockDeps {
            started_at: Some(Box::new(|_| parse_iso_ms("2026-06-01T00:00:00.000Z"))),
            ..LockDeps::default()
        },
    );
    lock.try_acquire("switch").unwrap();
    assert!(lock.held());
    lock.release();
}

#[test]
fn reentrant_within_one_instance_two_acquires_need_two_releases() {
    let (_dir, file) = temp_lock();
    let lock = ProcessLock::new(&file, LockBy::App);
    lock.try_acquire("operation").unwrap();
    lock.try_acquire("switch").unwrap();
    lock.release();
    assert!(file.exists());
    assert!(lock.held());
    lock.release();
    assert!(!file.exists());
    assert!(!lock.held());
}

#[test]
fn acquire_sync_waits_for_a_short_holder_and_gives_up_after_wait_ms() {
    let (_dir, file) = temp_lock();
    let short = hold_in_child(&file, "state", "cli", 150);
    let lock = ProcessLock::new(&file, LockBy::App);
    // The child releases after 150 ms; the wait must outlast it.
    lock.acquire("state", Duration::from_millis(3000)).unwrap();
    assert!(lock.held());
    lock.release();
    short.exited();
    let _held = hold_in_child(&file, "state", "cli", 0);
    let started = Instant::now();
    busy(ProcessLock::new(&file, LockBy::App).acquire("state", Duration::from_millis(200)));
    assert!(started.elapsed() >= Duration::from_millis(200));
}

#[test]
fn release_never_removes_a_lock_whose_token_is_not_ours() {
    let (_dir, file) = temp_lock();
    let lock = ProcessLock::new(&file, LockBy::App);
    lock.try_acquire("switch").unwrap();
    let other = format!(
        r#"{{"pid":{},"token":"someone-else","by":"cli","kind":"switch","startedAt":"{}"}}"#,
        std::process::id(),
        iso_timestamp(now_ms())
    );
    fs::write(&file, other).unwrap();
    lock.release();
    let written: serde_json::Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    assert_eq!(written["token"], "someone-else");
}

// The TS skips this on Windows (it asks /bin/ps); the Rust port reads start times everywhere.
#[test]
fn process_started_at_reads_this_processs_start_before_now() {
    let started = process_started_at(i64::from(std::process::id()));
    assert!(started.is_some_and(|s| s <= now_ms()));
    assert_eq!(process_started_at(DEAD_PID), None);
}

#[test]
fn a_live_pid_whose_start_time_cannot_be_read_still_counts_as_holding_the_lock() {
    let unknown = LockDeps {
        started_at: Some(Box::new(|_| None)),
        ..LockDeps::default()
    };
    let now = iso_timestamp(now_ms());
    assert!(holder_alive(parent_pid(), &now, &unknown));
    assert!(!holder_alive(DEAD_PID, &now, &unknown));
}

/// A lock held by the live parent process, then the race hook removes it at `point`.
fn vanishing_lock(by: &str, point: RacePoint, take_as: LockBy) {
    let (_dir, file) = temp_lock();
    write_lock(
        &file,
        &format!(
            r#"{{"pid":{},"token":"x","by":"{by}","kind":"switch","startedAt":"{}"}}"#,
            parent_pid(),
            iso_timestamp(now_ms())
        ),
    );
    let vanished = std::sync::Arc::new(Mutex::new(false));
    let seen = vanished.clone();
    let target = file.clone();
    let lock = ProcessLock::with_deps(
        &file,
        take_as,
        LockDeps {
            race: Some(Box::new(move |at| {
                let mut done = seen.lock().unwrap();
                if at == point && !*done {
                    *done = true;
                    fs::remove_file(&target).unwrap();
                }
            })),
            ..LockDeps::default()
        },
    );
    lock.try_acquire("state").unwrap();
    assert!(*vanished.lock().unwrap());
    assert!(lock.held());
    lock.release();
}

#[test]
fn a_holder_that_lets_go_between_the_failed_create_and_the_look_at_its_file_is_retried_not_an_error()
 {
    vanishing_lock("cli", RacePoint::CreateFailed, LockBy::App);
}

#[test]
fn a_lock_that_vanishes_while_it_is_being_read_is_retried_not_reported_busy() {
    vanishing_lock("app", RacePoint::Looked, LockBy::Cli);
}

// The TS skips this on Windows (it reads start times through /bin/ps); sysinfo reads them there.
#[test]
fn a_lock_this_pid_wrote_before_this_process_started_is_stale() {
    let me = i64::from(std::process::id());
    let deps = LockDeps::default();
    assert!(!holder_alive(me, "2000-01-01T00:00:00.000Z", &deps));
    assert!(holder_alive(me, &iso_timestamp(now_ms()), &deps));
}

/// When pid 1 started, epoch ms, as 0.28.0 read it: `ps -o lstart=`, in local time.
#[cfg(target_os = "macos")]
fn start_of_pid_1_by_ps() -> i64 {
    use chrono::TimeZone;
    let output = std::process::Command::new("/bin/ps")
        .args(["-o", "lstart=", "-p", "1"])
        .env("LC_ALL", "C")
        .output()
        .unwrap();
    let text = String::from_utf8(output.stdout).unwrap();
    let local = chrono::NaiveDateTime::parse_from_str(text.trim(), "%a %b %e %H:%M:%S %Y").unwrap();
    // Not `single`: an hour that a clock change repeats has two, and the first is as good.
    let began = chrono::Local.from_local_datetime(&local).earliest();
    began.unwrap().timestamp_millis()
}

// Pid 1 is root's, which `proc_pidinfo` (sysinfo's way) refuses to describe to another user.
#[test]
#[cfg(target_os = "macos")]
fn the_start_of_roots_process_is_known_and_is_what_ps_says() {
    assert_eq!(process_started_at(1), Some(start_of_pid_1_by_ps()));
}

#[test]
#[cfg(target_os = "macos")]
fn a_lock_from_before_the_mac_started_whose_pid_root_has_now_is_stale_and_can_be_taken() {
    let (_dir, file) = temp_lock();
    let written_at = |ms: i64| {
        let at = iso_timestamp(ms);
        write_lock(
            &file,
            &format!(
                r#"{{"pid":1,"token":"theirs","by":"app","kind":"switch","startedAt":"{at}"}}"#
            ),
        );
    };
    let lock = ProcessLock::new(&file, LockBy::Cli);
    let began = start_of_pid_1_by_ps();

    // Written after that process started: it may be the holder.
    written_at(began + 1000);
    assert_eq!(lock.holder().unwrap().pid, 1);
    assert_eq!(busy(lock.try_acquire("switch")).token, "theirs");

    written_at(began - 1000);
    assert!(lock.holder().is_none());
    lock.try_acquire("switch").unwrap();
    assert_eq!(lock.holder().unwrap().pid, i64::from(std::process::id()));
    lock.release();
}

// Cross-language: the file the TS ProcessLock writes (`JSON.stringify(info)`) is read by the
// Rust one, and the Rust one writes the same shape.

#[test]
fn a_lock_file_written_by_the_ts_process_lock_is_read_as_its_holder() {
    let (_dir, file) = temp_lock();
    let child = hold_in_child(&file, "probe", "cli", 0);
    // Replace the child's file with the exact bytes Node writes for the same holder.
    let started = iso_timestamp(now_ms());
    let ts = format!(
        r#"{{"pid":{},"token":"4f0c1f7e-2b8a-4c5e-9d3f-6a7b8c9d0e1f","by":"app","kind":"switch","startedAt":"{started}"}}"#,
        child.pid()
    );
    fs::write(&file, &ts).unwrap();
    let holder = ProcessLock::new(&file, LockBy::Cli).holder().unwrap();
    assert_eq!(holder.pid, child.pid());
    assert_eq!(holder.token, "4f0c1f7e-2b8a-4c5e-9d3f-6a7b8c9d0e1f");
    assert_eq!(holder.by, LockBy::App);
    assert_eq!(holder.kind, "switch");
    assert_eq!(holder.started_at, started);
    let busy = busy(ProcessLock::new(&file, LockBy::Cli).try_acquire("switch"));
    assert_eq!(busy.pid, child.pid());
    // The same holder, but written before the pid's process began: a reused pid, stale.
    let reused = ts.replace(&started, "2000-01-01T00:00:00.000Z");
    fs::write(&file, reused).unwrap();
    assert_eq!(ProcessLock::new(&file, LockBy::Cli).holder(), None);
}

#[test]
fn the_rust_lock_file_has_the_ts_shape_and_key_order() {
    let (_dir, file) = temp_lock();
    let lock = ProcessLock::with_deps(
        &file,
        LockBy::Cli,
        LockDeps {
            now: Some(Box::new(|| {
                parse_iso_ms("2026-11-26T10:20:30.456Z").unwrap()
            })),
            ..LockDeps::default()
        },
    );
    lock.try_acquire("state").unwrap();
    let text = fs::read_to_string(&file).unwrap();
    let token = serde_json::from_str::<serde_json::Value>(&text).unwrap()["token"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(uuid::Uuid::parse_str(&token).is_ok());
    assert_eq!(
        text,
        format!(
            r#"{{"pid":{},"token":"{token}","by":"cli","kind":"state","startedAt":"2026-11-26T10:20:30.456Z"}}"#,
            std::process::id()
        )
    );
    lock.release();
}

#[test]
fn an_unreadable_lock_is_busy_while_fresh_and_swept_when_old() {
    let (_dir, file) = temp_lock();
    write_lock(&file, "{");
    let holder = busy(ProcessLock::new(&file, LockBy::App).try_acquire("state"));
    assert_eq!(holder.by, LockBy::Unknown);
    assert_eq!(holder.pid, 0);
    let old = std::time::SystemTime::now() - Duration::from_secs(60);
    relay_core::fs_util::set_times(&file, old).unwrap();
    let lock = ProcessLock::new(&file, LockBy::App);
    lock.try_acquire("state").unwrap();
    lock.release();
    assert!(!file.exists());
}

#[test]
fn busy_messages_name_the_holders_side() {
    let (_dir, file) = temp_lock();
    let _child = hold_in_child(&file, "switch", "app", 0);
    let error = ProcessLock::new(&file, LockBy::Cli)
        .try_acquire("switch")
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "Relay.app is using Claude Desktop. Try again when it ends."
    );
}

// A lock file Windows refuses for a moment, because it is being deleted or another program has
// it open. The seam refuses the calls everywhere; the last tests do it for real on Windows.

const CALLS: [LockCall; 4] = [
    LockCall::Create,
    LockCall::Look,
    LockCall::Read,
    LockCall::Remove,
];

/// A lock whose first `times` calls of `at` are refused, and the count of those calls.
fn refusing(file: &Path, at: LockCall, times: usize) -> (ProcessLock, Arc<AtomicUsize>) {
    let asked = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&asked);
    let deps = LockDeps {
        refuse: Some(Box::new(move |call| {
            let refused = call == at && count.fetch_add(1, Ordering::SeqCst) < times;
            refused.then(|| io::ErrorKind::PermissionDenied.into())
        })),
        ..LockDeps::default()
    };
    (ProcessLock::with_deps(file, LockBy::App, deps), asked)
}

/// A lock file its dead holder left: taking it makes every one of the `CALLS`.
fn stale_lock(file: &Path) {
    write_lock(
        file,
        &format!(
            r#"{{"pid":{DEAD_PID},"token":"x","by":"cli","kind":"switch","startedAt":"{}"}}"#,
            iso_timestamp(now_ms())
        ),
    );
}

fn refused(result: Result<(), ProcessLockError>) -> bool {
    matches!(result, Err(ProcessLockError::Io(e)) if e.kind() == io::ErrorKind::PermissionDenied)
}

#[test]
fn a_lock_file_refused_for_a_moment_is_tried_again_and_taken() {
    for at in CALLS {
        let (_dir, file) = temp_lock();
        stale_lock(&file);
        let (lock, asked) = refusing(&file, at, 3);
        lock.acquire("state", Duration::from_secs(5)).unwrap();
        assert!(asked.load(Ordering::SeqCst) > 3, "{at:?}");
        assert!(lock.held());
        lock.release();
        assert!(!file.exists());
        // A caller that does not wait for a busy lock gets past a refusal too.
        stale_lock(&file);
        let (lock, asked) = refusing(&file, at, 1);
        lock.try_acquire("state").unwrap();
        assert!(asked.load(Ordering::SeqCst) > 1, "{at:?}");
        lock.release();
        assert!(!file.exists());
    }
}

#[test]
fn a_refusal_that_lasts_is_the_error_it_names_once_the_wait_is_over() {
    const WAIT: Duration = Duration::from_millis(1300);
    // Side by side: each waits for a second or more.
    std::thread::scope(|threads| {
        for at in CALLS {
            for wait in [WAIT, Duration::ZERO] {
                threads.spawn(move || {
                    let (_dir, file) = temp_lock();
                    stale_lock(&file);
                    let (lock, _) = refusing(&file, at, usize::MAX);
                    let started = Instant::now();
                    assert!(refused(lock.acquire("state", wait)), "{at:?}, {wait:?}");
                    // Without a wait it still had a second to pass.
                    let waited = started.elapsed();
                    assert!(waited >= wait.max(Duration::from_secs(1)), "{waited:?}");
                    assert!(waited < Duration::from_secs(10), "{waited:?}");
                    assert!(!lock.held());
                });
            }
        }
    });
}

#[test]
fn a_lock_whose_file_is_refused_for_a_moment_is_still_given_back() {
    for at in [LockCall::Read, LockCall::Remove] {
        let (_dir, file) = temp_lock();
        let (lock, asked) = refusing(&file, at, 1);
        lock.try_acquire("state").unwrap();
        lock.release();
        assert!(asked.load(Ordering::SeqCst) > 1, "{at:?}");
        assert!(!file.exists(), "{at:?}");
    }
}

#[test]
fn a_live_holders_old_lock_is_not_swept_because_its_file_cannot_be_read_for_a_moment() {
    let (_dir, file) = temp_lock();
    let child = hold_in_child(&file, "switch", "cli", 0);
    let old = std::time::SystemTime::now() - Duration::from_secs(60);
    relay_core::fs_util::set_times(&file, old).unwrap();
    let (lock, _) = refusing(&file, LockCall::Read, 1);
    assert_eq!(busy(lock.try_acquire("switch")).pid, child.pid());
    let (lock, _) = refusing(&file, LockCall::Read, usize::MAX);
    assert!(refused(lock.try_acquire("switch")));
    let holder = ProcessLock::new(&file, LockBy::App).holder().unwrap();
    assert_eq!(holder.pid, child.pid());
}

/// Only Windows refuses a call for a moment: elsewhere waiting would gain nothing.
#[cfg(unix)]
#[test]
fn a_permission_problem_outside_windows_is_reported_at_once() {
    use std::os::unix::fs::PermissionsExt;
    // SAFETY: geteuid has no preconditions.
    if unsafe { libc::geteuid() } == 0 {
        return; // root writes to a read-only folder
    }
    let (_dir, file) = temp_lock();
    let folder = file.parent().unwrap();
    fs::create_dir_all(folder).unwrap();
    fs::set_permissions(folder, fs::Permissions::from_mode(0o500)).unwrap();
    let started = Instant::now();
    let lock = ProcessLock::new(&file, LockBy::App);
    assert!(refused(lock.acquire("state", Duration::from_secs(5))));
    assert!(refused(lock.try_acquire("state")));
    // Waiting would take 5 s for the first and 1 s for the second.
    assert!(started.elapsed() < Duration::from_secs(1));
}

#[cfg(windows)]
mod refused_by_windows {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;

    use relay_core::fs_util::create_new_private;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{
        DELETE, FILE_DISPOSITION_INFO, FILE_SHARE_READ, FILE_SHARE_WRITE, FileDispositionInfo,
        SetFileInformationByHandle,
    };

    use super::*;

    /// Lets go of `handle` in 100 ms.
    fn close_soon(handle: fs::File) -> std::thread::JoinHandle<()> {
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            drop(handle);
        })
    }

    /// Marks `file` for deletion, as `DeleteFile` does: it is gone once the handle closes.
    fn being_deleted(file: &Path) -> fs::File {
        let handle = fs::OpenOptions::new()
            .access_mode(DELETE.0)
            .open(file)
            .unwrap();
        let info = FILE_DISPOSITION_INFO { DeleteFile: true };
        // SAFETY: the handle is open, and `info` is what `FileDispositionInfo` reads.
        unsafe {
            SetFileInformationByHandle(
                HANDLE(handle.as_raw_handle()),
                FileDispositionInfo,
                (&raw const info).cast(),
                size_of_val(&info) as u32,
            )
        }
        .unwrap();
        handle
    }

    #[test]
    fn a_lock_file_being_deleted_answers_access_denied_to_a_create_and_is_waited_for() {
        for wait in [Duration::from_secs(5), Duration::ZERO] {
            let (_dir, file) = temp_lock();
            stale_lock(&file);
            let deleting = being_deleted(&file);
            let error = create_new_private(&file).unwrap_err();
            assert_eq!(error.raw_os_error(), Some(5), "{error}");
            let closed = close_soon(deleting);
            let lock = ProcessLock::new(&file, LockBy::App);
            lock.acquire("state", wait).unwrap();
            closed.join().unwrap();
            assert!(file.exists());
            lock.release();
            assert!(!file.exists());
        }
    }

    #[test]
    fn a_lock_file_another_program_has_open_is_deleted_once_that_lets_go() {
        // Not sharing the deletion: the file cannot be deleted while this is open.
        let open = |file: &Path| {
            let handle = fs::OpenOptions::new()
                .read(true)
                .share_mode((FILE_SHARE_READ | FILE_SHARE_WRITE).0)
                .open(file)
                .unwrap();
            let error = fs::remove_file(file).unwrap_err();
            assert_eq!(error.raw_os_error(), Some(32), "{error}");
            handle
        };
        let (_dir, file) = temp_lock();
        stale_lock(&file);
        let closed = close_soon(open(&file));
        let lock = ProcessLock::new(&file, LockBy::App);
        lock.try_acquire("state").unwrap();
        closed.join().unwrap();
        let closed = close_soon(open(&file));
        lock.release();
        assert!(!file.exists());
        closed.join().unwrap();
    }
}
