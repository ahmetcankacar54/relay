//! A CLI path the owner chose, checked before it is kept, the version a CLI reports, and what a
//! short command of a CLI prints.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use crate::delegate::end;
use crate::env::Env;
use crate::provider::Stop;

/// How long `<cli> --version` may take before it is ended.
pub const VERSION_WAIT: Duration = Duration::from_secs(5);
/// How often a running command looks at its stop flag.
const STOP_POLL: Duration = Duration::from_millis(50);
/// The most of a version line that is kept, in characters.
pub const VERSION_MAX_CHARS: usize = 80;
/// The most of a version command's output that is read.
const VERSION_MAX_BYTES: u64 = 16 * 1024;

/// Why a chosen CLI path is refused. The page words it; no sentence is built from the path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CliPathRefusal {
    /// Not an absolute path, or nothing is there.
    NotFound,
    /// A folder (an app bundle included) or anything else that is not a regular file.
    NotAFile,
    /// A file this computer would not run.
    NotRunnable,
}

impl CliPathRefusal {
    /// The code the page words: `not-found`, `not-a-file` or `not-runnable`.
    pub const fn code(self) -> &'static str {
        match self {
            CliPathRefusal::NotFound => "not-found",
            CliPathRefusal::NotAFile => "not-a-file",
            CliPathRefusal::NotRunnable => "not-runnable",
        }
    }
}

/// `path` when it is absolute, there, a regular file (a link to one counts) and can be run.
pub fn check_cli_path(path: &Path) -> Result<PathBuf, CliPathRefusal> {
    if !path.is_absolute() {
        return Err(CliPathRefusal::NotFound);
    }
    let meta = std::fs::metadata(path).map_err(|_| CliPathRefusal::NotFound)?;
    if !meta.is_file() {
        return Err(CliPathRefusal::NotAFile);
    }
    if !runnable(path) {
        return Err(CliPathRefusal::NotRunnable);
    }
    Ok(path.to_path_buf())
}

#[cfg(unix)]
fn runnable(path: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(text) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: a NUL-terminated path, read during the call only.
    unsafe { libc::access(text.as_ptr(), libc::X_OK) == 0 }
}

#[cfg(not(unix))]
fn runnable(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            ["exe", "cmd", "bat", "com"]
                .iter()
                .any(|known| ext.eq_ignore_ascii_case(known))
        })
}

/// Ends the command and everything it started unless it has finished on its own.
struct VersionChild {
    child: Child,
    finished: bool,
}

impl Drop for VersionChild {
    fn drop(&mut self) {
        if !self.finished {
            end(&mut self.child);
        }
    }
}

/// What `<exe> --version` prints first, run with `env` (the provider's child environment) and
/// ended after `wait`: its first non-empty line, at most [`VERSION_MAX_CHARS`] characters, with
/// every character that could hide or reorder text written out ([`crate::approval::visible`]).
/// `None` when it cannot be started, fails, prints nothing or does not end in time.
pub fn cli_version(exe: &Path, env: &Env, wait: Duration) -> Option<String> {
    let output = cli_output(
        exe,
        &["--version"],
        None,
        env,
        wait,
        VERSION_MAX_BYTES,
        None,
    )?;
    version_line(&output)
}

/// What `<exe> <args>` prints, run in `cwd` (else Relay's own) with `env` and nothing on its
/// input: at most `max_bytes` of its output, once it has ended well. It is ended, with everything
/// it started, after `wait`, or as soon as `stop` is set. `None` when it cannot be started, fails
/// or does not end in time.
pub fn cli_output(
    exe: &Path,
    args: &[&str],
    cwd: Option<&Path>,
    env: &Env,
    wait: Duration,
    max_bytes: u64,
    stop: Option<&Stop>,
) -> Option<String> {
    let deadline = Instant::now() + wait;
    let mut command = Command::new(exe);
    command
        .args(args)
        .env_clear()
        .envs(env)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    if let Some(cwd) = cwd {
        command.current_dir(cwd);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let mut child = VersionChild {
        child: command.spawn().ok()?,
        finished: false,
    };
    let stdout = child.child.stdout.take()?;
    let (sent, output) = mpsc::channel::<Vec<u8>>();
    let reader = std::thread::Builder::new()
        .name("relay-cli-output".to_owned())
        .spawn(move || {
            let mut bytes = Vec::new();
            let _ = stdout.take(max_bytes).read_to_end(&mut bytes);
            let _ = sent.send(bytes);
        })
        .ok()?;
    let stopped = || stop.is_some_and(Stop::is_set);
    // Its output ends when it and everything it started closed the pipe; it must also exit.
    let bytes = loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() || stopped() {
            break None;
        }
        match output.recv_timeout(left.min(STOP_POLL)) {
            Ok(bytes) => break Some(bytes),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break None,
        }
    };
    let status = bytes.as_ref().and_then(|_| {
        loop {
            match child.child.try_wait() {
                Ok(Some(status)) => break Some(status),
                Ok(None) if Instant::now() < deadline && !stopped() => {
                    std::thread::sleep(Duration::from_millis(5))
                }
                _ => break None,
            }
        }
    });
    child.finished = status.is_some();
    drop(child);
    super::join_until([reader], Instant::now() + super::READER_WAIT);
    if !status?.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&bytes?).into_owned())
}

/// The first non-empty line of `text`, cut to [`VERSION_MAX_CHARS`] characters, made visible.
fn version_line(text: &str) -> Option<String> {
    let line = text.lines().map(str::trim).find(|line| !line.is_empty())?;
    let cut: String = line.chars().take(VERSION_MAX_CHARS).collect();
    Some(crate::approval::visible(&cut))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_line_takes_the_first_line_cut_and_visible() {
        assert_eq!(
            version_line("\n  codex-cli 0.63.0  \nmore\n"),
            Some("codex-cli 0.63.0".to_owned())
        );
        assert_eq!(version_line("\n \n"), None);
        let long = "v".repeat(VERSION_MAX_CHARS + 20);
        assert_eq!(
            version_line(&long).map(|l| l.chars().count()),
            Some(VERSION_MAX_CHARS)
        );
        assert_eq!(
            version_line("agy 1.0\u{202e}evil"),
            Some("agy 1.0\\u{202E}evil".to_owned())
        );
    }

    #[cfg(unix)]
    fn stand_in(dir: &Path, name: &str, script: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    /// Ends the processes a stand-in wrote to `pids` when a test fails before the code under test
    /// ended them.
    #[cfg(unix)]
    struct PidsGuard(PathBuf);

    #[cfg(unix)]
    impl PidsGuard {
        fn pids(&self) -> Vec<libc::pid_t> {
            std::fs::read_to_string(&self.0)
                .unwrap_or_default()
                .split_whitespace()
                .filter_map(|pid| pid.parse().ok())
                .collect()
        }
    }

    #[cfg(unix)]
    impl Drop for PidsGuard {
        fn drop(&mut self) {
            for pid in self.pids() {
                // SAFETY: only sends a signal to a process this test started.
                unsafe { libc::kill(pid, libc::SIGKILL) };
            }
        }
    }

    #[cfg(unix)]
    fn alive(pid: libc::pid_t) -> bool {
        // SAFETY: signal 0 only checks that the process exists.
        unsafe { libc::kill(pid, 0) == 0 }
    }

    #[cfg(unix)]
    #[test]
    fn a_chosen_path_is_checked_and_each_refusal_has_its_code() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let good = stand_in(dir.path(), "codex", "echo codex-cli 1.0");
        assert_eq!(check_cli_path(&good), Ok(good.clone()));
        let link = dir.path().join("codex-link");
        std::os::unix::fs::symlink(&good, &link).unwrap();
        assert_eq!(check_cli_path(&link), Ok(link.clone()));

        assert_eq!(
            check_cli_path(Path::new("codex")),
            Err(CliPathRefusal::NotFound)
        );
        assert_eq!(
            check_cli_path(&dir.path().join("missing")),
            Err(CliPathRefusal::NotFound)
        );
        assert_eq!(check_cli_path(dir.path()), Err(CliPathRefusal::NotAFile));
        let bundle = dir.path().join("Codex.app");
        std::fs::create_dir_all(bundle.join("Contents/MacOS")).unwrap();
        assert_eq!(check_cli_path(&bundle), Err(CliPathRefusal::NotAFile));
        let plain = dir.path().join("notes.txt");
        std::fs::write(&plain, "text").unwrap();
        std::fs::set_permissions(&plain, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(check_cli_path(&plain), Err(CliPathRefusal::NotRunnable));
    }

    #[cfg(unix)]
    #[test]
    fn the_version_is_the_first_line_read_with_the_given_environment() {
        let dir = tempfile::tempdir().unwrap();
        let exe = stand_in(
            dir.path(),
            "agy",
            "test \"$1\" = --version || exit 3\necho \"agy $RELAY_TEST_MARK\"\necho second",
        );
        let env = Env::from([("RELAY_TEST_MARK".to_owned(), "1.5.26".to_owned())]);
        assert_eq!(
            cli_version(&exe, &env, VERSION_WAIT),
            Some("agy 1.5.26".to_owned())
        );
        let failing = stand_in(dir.path(), "failing", "echo oops\nexit 2");
        assert_eq!(cli_version(&failing, &env, VERSION_WAIT), None);
        let silent = stand_in(dir.path(), "silent", "exit 0");
        assert_eq!(cli_version(&silent, &env, VERSION_WAIT), None);
        assert_eq!(
            cli_version(&dir.path().join("missing"), &env, VERSION_WAIT),
            None
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_version_command_that_hangs_is_ended_with_what_it_started_at_five_seconds() {
        assert_eq!(VERSION_WAIT, Duration::from_secs(5));
        let dir = tempfile::tempdir().unwrap();
        let pids = PidsGuard(dir.path().join("pids"));
        let exe = stand_in(
            dir.path(),
            "codex",
            &format!(
                "sleep 60 &\necho $$ $! > '{}'\nwait",
                pids.0.to_string_lossy()
            ),
        );
        let started = Instant::now();
        let env = Env::from([("PATH".to_owned(), "/bin:/usr/bin".to_owned())]);
        assert_eq!(cli_version(&exe, &env, VERSION_WAIT), None);
        let took = started.elapsed();
        assert!(took >= VERSION_WAIT, "{took:?}");
        assert!(took < VERSION_WAIT + Duration::from_secs(4), "{took:?}");
        let started_pids = pids.pids();
        assert_eq!(started_pids.len(), 2, "{started_pids:?}");
        for pid in started_pids {
            assert!(!alive(pid), "process {pid} outlived the version read");
        }
    }

    #[test]
    fn refusal_codes_are_the_ones_the_page_words() {
        assert_eq!(CliPathRefusal::NotFound.code(), "not-found");
        assert_eq!(CliPathRefusal::NotAFile.code(), "not-a-file");
        assert_eq!(CliPathRefusal::NotRunnable.code(), "not-runnable");
    }
}
