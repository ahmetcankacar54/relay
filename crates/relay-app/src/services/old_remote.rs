//! The old phone server retired (C3). Before the app served phones, the CLI did: `relay remote
//! start` served its own page, `relay remote install` made a launch agent that started it at login
//! and again whenever it stopped, and its sessions lived in `remote/sessions.json` in Relay's data
//! folder. At the app's first start after the update, once:
//!
//! 1. The launch agent, when its file is there, is stopped (`launchctl bootout`), checked to be
//!    gone, and then its file is removed. It would only start a command that no longer exists.
//!    Each `launchctl` call is ended after [`LAUNCHCTL_WAIT`]; one that did not finish counts as
//!    "not stopped", never as "absent".
//! 2. Nothing may answer on the address the old server wrote in `remote/serving` (one started by
//!    hand has no launch agent): while something does, nothing is brought in, the next start
//!    tries again, and Settings says so once.
//! 3. The old sessions are brought into the sessions engine
//!    ([`Engine::import_old_remote_sessions`]): kept from phones, each old id recorded with its
//!    thread so nothing comes in twice.
//! 4. What was done is recorded in `remote/old-server.json`, and only then is the old file moved
//!    aside (renamed `sessions.json.imported`); a move that fails leaves it where it is, logged,
//!    and the record keeps it from being read again. Settings → Phone access shows the record
//!    once (through [`note`]), during the run of the app in which it is first asked for.
//!
//! When the launch agent cannot be stopped, the old server still answers, or the sessions cannot
//! be brought in now (no engine, a file that cannot be read, a store that fails, a record that
//! cannot be written), nothing is recorded as done and the next start tries again; a record that
//! says so (`waiting`, `pending`) keeps that the launch agent was removed, which the next start
//! can no longer see, so Settings still says it. `launchctl` is only run when the launch agent's
//! file exists; tests give a stand-in for it.

use std::fs;
use std::io::{self, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use relay_agents::engine::Engine;
use relay_core::fs_util::{create_new_private, create_private_dir_all};
use serde::{Deserialize, Serialize};

use crate::state::STATE;

/// The label of the launch agent `relay remote install` made.
pub const AGENT_LABEL: &str = "app.relay.remote";
/// The real `launchctl`, used by the app at run time only.
#[cfg(target_os = "macos")]
const LAUNCHCTL: &str = "/bin/launchctl";
/// What was done, in Relay's `remote` folder.
pub const RECORD_FILE: &str = "old-server.json";
/// The old server's sessions, in Relay's `remote` folder.
pub const SESSIONS_FILE: &str = "sessions.json";
/// The name the old sessions file is kept under once brought in.
pub const IMPORTED_FILE: &str = "sessions.json.imported";
/// Where the old server wrote the address it answered on (`host:port`), in Relay's `remote`
/// folder.
pub const SERVING_FILE: &str = "serving";
/// How many times, a quarter second apart, a stopped launch agent is looked for again.
const GONE_CHECKS: u32 = 8;
/// How long one `launchctl` call may take before it is ended.
pub const LAUNCHCTL_WAIT: Duration = Duration::from_secs(5);
/// How long a connection to the old server's address is tried.
const PROBE_WAIT: Duration = Duration::from_secs(1);

/// The old server's launch agent: its file and where launchd keeps it.
pub struct LaunchAgent {
    /// The `launchctl` to run (the real one in the app, a stand-in in tests).
    pub launchctl: PathBuf,
    /// `~/Library/LaunchAgents/app.relay.remote.plist`.
    pub file: PathBuf,
    /// The launchd domain it was started in (`gui/<uid>`).
    pub domain: String,
    /// How long one `launchctl` call may take ([`LAUNCHCTL_WAIT`] in the app).
    pub wait: Duration,
}

/// What became of the launch agent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentOutcome {
    /// There was none.
    Absent,
    /// It was stopped (when it ran) and its file removed.
    Removed,
    /// It still runs after `bootout`, or its file could not be removed; it is left as it is.
    Failed,
}

impl LaunchAgent {
    fn target(&self) -> String {
        format!("{}/{AGENT_LABEL}", self.domain)
    }

    /// Whether `launchctl <args>` succeeded; `None` when it could not be started or did not
    /// finish within [`LaunchAgent::wait`] (it is ended then).
    fn launchctl(&self, args: &[&str]) -> Option<bool> {
        let mut child = Command::new(&self.launchctl)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let deadline = Instant::now() + self.wait;
        loop {
            match child.try_wait() {
                Ok(Some(status)) => return Some(status.success()),
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
            }
        }
    }

    /// Whether launchd has the job loaded (`launchctl print` answers for it); `None` when that
    /// could not be told.
    fn loaded(&self) -> Option<bool> {
        self.launchctl(&["print", &self.target()])
    }

    /// Stops the job when it is loaded, checks that it is gone, then removes its file. A
    /// `launchctl` call that did not finish leaves everything as it is ([`AgentOutcome::Failed`]).
    pub fn retire(&self, pause: Duration) -> AgentOutcome {
        if fs::symlink_metadata(&self.file).is_err() {
            return AgentOutcome::Absent;
        }
        match self.loaded() {
            None => return AgentOutcome::Failed,
            Some(false) => {}
            Some(true) => {
                if self.launchctl(&["bootout", &self.target()]).is_none() {
                    return AgentOutcome::Failed;
                }
                let mut checks = 0;
                loop {
                    checks += 1;
                    match self.loaded() {
                        Some(false) => break,
                        Some(true) if checks < GONE_CHECKS => std::thread::sleep(pause),
                        _ => return AgentOutcome::Failed,
                    }
                }
            }
        }
        match fs::remove_file(&self.file) {
            Ok(()) => AgentOutcome::Removed,
            Err(error) if error.kind() == io::ErrorKind::NotFound => AgentOutcome::Removed,
            Err(_) => AgentOutcome::Failed,
        }
    }
}

/// What was done, as `old-server.json` keeps it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Retired {
    /// When (epoch ms).
    pub at: i64,
    /// The launch agent was stopped and its file removed.
    pub launch_agent_removed: bool,
    /// Old sessions that became threads.
    pub imported: usize,
    /// Old sessions that could not be read, left out.
    pub skipped: usize,
    /// Settings has shown it.
    #[serde(default)]
    pub shown: bool,
    /// Not done yet: the old server still answered at its address, so nothing was brought in;
    /// the next start tries again. Settings says so once (`shown` carries over to each retry).
    #[serde(default)]
    pub waiting: bool,
    /// Not done yet for another reason (no engine, the sessions could not be read or brought
    /// in, the record could not be written): the next start tries again. Kept so Settings says
    /// the launch agent was removed.
    #[serde(default)]
    pub pending: bool,
}

/// What Settings → Phone access says once about the old server.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OldServerNote {
    pub launch_agent_removed: bool,
    pub imported: usize,
    pub skipped: usize,
    /// The old server still answers: its sessions come in at a later start, once it stopped.
    pub still_running: bool,
}

/// The addresses to look at for what the old server wrote (`127.0.0.1:8318`, `[::1]:8318`,
/// `localhost:8318`, a tailnet address): both loopback addresses for `localhost`, the loopback one
/// for an unspecified address; none for anything else.
fn serving_addresses(text: &str) -> Vec<SocketAddr> {
    let Some((host, port)) = text.trim().rsplit_once(':') else {
        return Vec::new();
    };
    let Ok(port) = port.parse::<u16>() else {
        return Vec::new();
    };
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let ips: Vec<IpAddr> = if host.eq_ignore_ascii_case("localhost") {
        vec![Ipv4Addr::LOCALHOST.into(), Ipv6Addr::LOCALHOST.into()]
    } else {
        match host.parse::<IpAddr>() {
            Ok(IpAddr::V4(ip)) if ip.is_unspecified() => vec![Ipv4Addr::LOCALHOST.into()],
            Ok(IpAddr::V6(ip)) if ip.is_unspecified() => vec![Ipv6Addr::LOCALHOST.into()],
            Ok(ip) => vec![ip],
            Err(_) => Vec::new(),
        }
    };
    ips.into_iter()
        .map(|ip| SocketAddr::new(ip, port))
        .collect()
}

/// Whether something answers on the address the old server wrote in `remote/serving`. This app's
/// own phone server (`own`, on loopback) is not it: the old one cannot listen on the same address
/// and port. An address that is not this computer's (a tailnet address it no longer has) cannot be
/// listened on here. A connection that neither opens nor is refused in time counts as answering.
pub fn old_server_answers(remote: &Path, own: Option<SocketAddr>) -> bool {
    let Ok(text) = fs::read_to_string(remote.join(SERVING_FILE)) else {
        return false;
    };
    serving_addresses(&text).into_iter().any(|address| {
        if Some(address) == own {
            return false;
        }
        let here =
            address.ip().is_loopback() || UdpSocket::bind(SocketAddr::new(address.ip(), 0)).is_ok();
        if !here {
            return false;
        }
        match TcpStream::connect_timeout(&address, PROBE_WAIT) {
            Ok(_) => true,
            Err(error) => matches!(
                error.kind(),
                io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
            ),
        }
    })
}

/// The record of a step that is to be tried again at the next start (`pending`), with what was
/// done so far.
fn pending(now: i64, launch_agent_removed: bool, before: Option<&Retired>) -> Retired {
    Retired {
        at: now,
        launch_agent_removed,
        shown: before.is_some_and(|record| record.shown),
        pending: true,
        ..Retired::default()
    }
}

fn read_record(remote: &Path) -> Option<Retired> {
    serde_json::from_slice(&fs::read(remote.join(RECORD_FILE)).ok()?).ok()
}

/// Writes the record whole, readable by this user only.
fn write_record(remote: &Path, record: &Retired) -> io::Result<()> {
    create_private_dir_all(remote)?;
    let temp = remote.join(format!(".{RECORD_FILE}.{}", uuid::Uuid::new_v4().simple()));
    let written = (|| {
        let mut file = create_new_private(&temp)?;
        file.write_all(&serde_json::to_vec_pretty(record).map_err(io::Error::other)?)?;
        file.sync_all()?;
        fs::rename(&temp, remote.join(RECORD_FILE))
    })();
    if written.is_err() {
        let _ = fs::remove_file(&temp);
    }
    written
}

/// The probe of the old server's address, given this app's own phone address (if it listens).
pub type OwnProbe<'a> = &'a dyn Fn(Option<SocketAddr>) -> bool;

/// Where [`retire`] looks and what it is given.
pub struct Retiring<'a> {
    /// Relay's `remote` folder.
    pub remote: &'a Path,
    /// The launch agent to look for (none off macOS).
    pub agent: Option<&'a LaunchAgent>,
    pub engine: Option<&'a Engine>,
    /// Runs the probe it is given with the address this app's own phone server listens on, if it
    /// does, read when the probe runs; the server neither starts nor stops until it returns.
    pub with_own: &'a dyn Fn(OwnProbe<'_>) -> bool,
    /// Takes what went wrong without stopping the retirement (a move that failed).
    pub log: &'a dyn Fn(&str),
}

/// Retires the old server once, as the module says. The record when it was done now or before;
/// an error when it is to be tried again at the next start.
pub fn retire(at: &Retiring<'_>, now: i64, pause: Duration) -> Result<Retired, String> {
    let remote = at.remote;
    let before = read_record(remote);
    if let Some(record) = before
        .as_ref()
        .filter(|record| !record.waiting && !record.pending)
    {
        return Ok(record.clone());
    }
    // First the server goes, so it no longer writes the file brought in below.
    let launch_agent_removed = match at.agent.map(|agent| agent.retire(pause)) {
        Some(AgentOutcome::Failed) => {
            return Err("The old phone server's login item could not be stopped.".to_owned());
        }
        Some(AgentOutcome::Removed) => true,
        Some(AgentOutcome::Absent) | None => false,
    } || before
        .as_ref()
        .is_some_and(|record| record.launch_agent_removed);
    // One started by hand has no launch agent: while it answers, it may still write the file.
    // This app's own address is read as the probe runs: its server may have started since.
    if (at.with_own)(&|own| old_server_answers(remote, own)) {
        let waiting = Retired {
            at: now,
            launch_agent_removed,
            imported: 0,
            skipped: 0,
            // Said once, however many starts it takes.
            shown: before.as_ref().is_some_and(|record| record.shown),
            waiting: true,
            pending: false,
        };
        write_record(remote, &waiting).map_err(|error| error.to_string())?;
        return Err(
            "The old phone server still answers at its address: its sessions are brought in at a later start."
                .to_owned(),
        );
    }
    // Tried again at the next start, with the launch agent's removal kept (the next start finds
    // its file gone); a record that cannot be written is logged.
    let again = |why: String| -> Result<Retired, String> {
        if let Err(error) =
            write_record(remote, &pending(now, launch_agent_removed, before.as_ref()))
        {
            (at.log)(&format!(
                "The old server's record could not be written: {error}"
            ));
        }
        Err(why)
    };
    let file = remote.join(SESSIONS_FILE);
    let (imported, skipped, read) = match fs::read_to_string(&file) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => (0, 0, false),
        Err(error) => return again(format!("The old sessions could not be read: {error}")),
        Ok(text) => {
            let Some(engine) = at.engine else {
                return again("The sessions engine is not running.".to_owned());
            };
            match engine.import_old_remote_sessions(&text) {
                Ok(done) => (done.imported, done.skipped, true),
                Err(error) => return again(error.to_string()),
            }
        }
    };
    let record = Retired {
        at: now,
        launch_agent_removed,
        imported,
        skipped,
        shown: false,
        waiting: false,
        pending: false,
    };
    // Recorded before the file is moved: once recorded, nothing reads the file again, wherever
    // it is; a record that could not be written leaves the file for the next start.
    if let Err(error) = write_record(remote, &record) {
        return again(error.to_string());
    }
    if read {
        move_aside(remote, &file, at.log);
    }
    Ok(record)
}

/// Keeps the old sessions file as it is (the owner's copy) under a name nothing reads, never over
/// another; when it cannot be moved it stays where it is, and that is logged.
fn move_aside(remote: &Path, file: &Path, log: &dyn Fn(&str)) {
    let kept = remote.join(IMPORTED_FILE);
    if fs::symlink_metadata(&kept).is_ok() {
        log(&format!(
            "The old sessions file stays as it is: {IMPORTED_FILE} is already there."
        ));
        return;
    }
    if let Err(error) = fs::rename(file, &kept) {
        log(&format!(
            "The old sessions file could not be renamed and stays as it is: {error}"
        ));
    }
}

/// What Settings says about the old server: something to say that it has not shown before, or
/// that it first showed during this run of the app (`shown_this_run`). The first time it is
/// answered it is recorded as shown.
pub fn note_in(remote: &Path, shown_this_run: &AtomicBool) -> Option<OldServerNote> {
    let mut record = read_record(remote)?;
    if !record.waiting
        && !record.launch_agent_removed
        && record.imported == 0
        && record.skipped == 0
    {
        return None;
    }
    if record.shown && !shown_this_run.load(Ordering::Acquire) {
        return None;
    }
    if !record.shown {
        record.shown = true;
        // Not recorded: shown again at the next start rather than never.
        if write_record(remote, &record).is_ok() {
            shown_this_run.store(true, Ordering::Release);
        }
    }
    Some(OldServerNote {
        launch_agent_removed: record.launch_agent_removed,
        imported: record.imported,
        skipped: record.skipped,
        still_running: record.waiting,
    })
}

static SHOWN_THIS_RUN: AtomicBool = AtomicBool::new(false);

fn remote_dir() -> PathBuf {
    STATE.paths().data_dir().join("remote")
}

/// The launch agent `relay remote install` made, in this user's own launchd domain (the owner of
/// its file, who bootstrapped it there).
#[cfg(target_os = "macos")]
fn real_agent() -> Option<LaunchAgent> {
    use std::os::unix::fs::MetadataExt;
    let file = relay_core::relay_paths::home_dir()
        .join("Library/LaunchAgents")
        .join(format!("{AGENT_LABEL}.plist"));
    let uid = fs::symlink_metadata(&file).ok()?.uid();
    Some(LaunchAgent {
        launchctl: PathBuf::from(LAUNCHCTL),
        file,
        domain: format!("gui/{uid}"),
        wait: LAUNCHCTL_WAIT,
    })
}

#[cfg(not(target_os = "macos"))]
fn real_agent() -> Option<LaunchAgent> {
    None
}

/// At boot, after the sessions engine started: retires the old server off the caller's thread.
pub fn start() {
    let spawned = std::thread::Builder::new()
        .name("relay-old-remote".into())
        .spawn(|| {
            let engine = crate::services::sessions::engine();
            let agent = real_agent();
            let remote = remote_dir();
            let log = |line: &str| crate::services::errors::record_main_error("old-remote", line);
            let done = retire(
                &Retiring {
                    remote: &remote,
                    agent: agent.as_ref(),
                    engine: engine.as_deref(),
                    with_own: &|probe| crate::services::phone::with_listening_address(probe),
                    log: &log,
                },
                relay_core::clock::now_ms(),
                Duration::from_millis(250),
            );
            if let Err(error) = done {
                crate::services::errors::record_main_error("old-remote", &error);
            }
        });
    if let Err(error) = spawned {
        crate::services::errors::record_main_error("old-remote", &error.to_string());
    }
}

/// See [`note_in`]: for `phone:status`.
pub fn note() -> Option<OldServerNote> {
    note_in(&remote_dir(), &SHOWN_THIS_RUN)
}

// The stand-in `launchctl` is a shell script.
#[cfg(all(test, unix))]
mod tests {
    use std::collections::HashMap;
    use std::sync::Arc;

    use relay_agents::model::Agent;
    use relay_agents::provider::Provider;
    use relay_agents::providers::fake::FakeProvider;
    use relay_agents::store::Store;
    use relay_core::process_lock::LockBy;
    use serde_json::json;

    use super::*;

    const PAUSE: Duration = Duration::from_millis(1);
    /// A stand-in's wait where the test is not about the wait: long, so a busy computer never
    /// ends a call that would finish.
    const TEST_WAIT: Duration = Duration::from_secs(30);

    /// A stand-in `launchctl` beside its own state: it logs each call to `calls`; `print` answers
    /// while `loaded` exists, and never while `hang` exists (it becomes a long `sleep`, which
    /// ending the call ends); `bootout` removes `loaded` unless `stubborn` exists.
    fn stand_in(dir: &Path) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let script = dir.join("launchctl");
        fs::write(
            &script,
            "#!/bin/sh\nhere=$(dirname \"$0\")\necho \"$*\" >> \"$here/calls\"\ncase \"$1\" in\n  print) [ -f \"$here/hang\" ] && exec sleep 30; [ -f \"$here/loaded\" ] ;;\n  bootout) [ -f \"$here/stubborn\" ] || rm -f \"$here/loaded\" ;;\n  *) exit 64 ;;\nesac\n",
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        script
    }

    fn calls(dir: &Path) -> Vec<String> {
        fs::read_to_string(dir.join("calls"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    struct Rig {
        _temp: tempfile::TempDir,
        bin: PathBuf,
        remote: PathBuf,
        project: PathBuf,
        agent: LaunchAgent,
        engine: Arc<Engine>,
    }

    fn rig() -> Rig {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let bin = root.join("bin");
        let agents = root.join("LaunchAgents");
        let remote = root.join("Relay").join("remote");
        let project = root.join("project");
        for dir in [&bin, &agents, &remote, &project] {
            fs::create_dir_all(dir).unwrap();
        }
        let agent = LaunchAgent {
            launchctl: stand_in(&bin),
            file: agents.join(format!("{AGENT_LABEL}.plist")),
            domain: "gui/501".to_owned(),
            wait: TEST_WAIT,
        };
        // Run once before the test: macOS may check a new program at its first start, which can
        // take seconds on a busy computer.
        let _ = Command::new(&agent.launchctl).arg("warm").status();
        let _ = fs::remove_file(bin.join("calls"));
        let mut providers: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
        providers.insert(
            Agent::Codex,
            Arc::new(FakeProvider::for_agent(Agent::Codex, PAUSE)),
        );
        let store = Store::open(&root.join("Relay").join("sessions"), LockBy::App).unwrap();
        let engine = Engine::new(store, providers).unwrap();
        engine.set_data_folder(&root.join("Relay"));
        Rig {
            _temp: temp,
            bin,
            remote,
            project,
            agent,
            engine,
        }
    }

    impl Rig {
        fn retire(
            &self,
            agent: Option<&LaunchAgent>,
            engine: Option<&Engine>,
            now: i64,
        ) -> Result<Retired, String> {
            self.retire_with(agent, engine, None, now, &|_| {})
        }

        fn retire_with(
            &self,
            agent: Option<&LaunchAgent>,
            engine: Option<&Engine>,
            own: Option<SocketAddr>,
            now: i64,
            log: &dyn Fn(&str),
        ) -> Result<Retired, String> {
            let at = Retiring {
                remote: &self.remote,
                agent,
                engine,
                with_own: &|probe| probe(own),
                log,
            };
            retire(&at, now, PAUSE)
        }

        fn threads(&self) -> usize {
            self.engine
                .call(
                    &relay_agents::model::Caller::Desktop,
                    "state.get",
                    json!({}),
                )
                .unwrap()["threads"]
                .as_array()
                .unwrap()
                .len()
        }
    }

    fn old_sessions(project: &Path) -> String {
        json!([
            {
                "id": "old-1", "agent": "codex", "folder": project, "read_only": false,
                "title": "Old work", "updated_at": 1,
                "messages": [{ "role": "user", "text": "Hello", "at": 1 }],
            },
            { "id": "old-2" },
        ])
        .to_string()
    }

    #[test]
    fn the_launch_agent_is_stopped_checked_gone_and_removed_then_the_sessions_come_in_once() {
        let rig = rig();
        fs::write(&rig.agent.file, "<plist/>").unwrap();
        fs::write(rig.bin.join("loaded"), "").unwrap();
        let text = old_sessions(&rig.project);
        fs::write(rig.remote.join(SESSIONS_FILE), &text).unwrap();

        let done = rig.retire(Some(&rig.agent), Some(&rig.engine), 7).unwrap();
        assert_eq!(
            done,
            Retired {
                at: 7,
                launch_agent_removed: true,
                imported: 1,
                skipped: 1,
                shown: false,
                waiting: false,
                pending: false,
            }
        );
        // Stopped, then looked for, before its file went.
        assert_eq!(
            calls(&rig.bin),
            [
                "print gui/501/app.relay.remote",
                "bootout gui/501/app.relay.remote",
                "print gui/501/app.relay.remote",
            ]
        );
        assert!(!rig.agent.file.exists());
        // The old file is kept as it was, under its new name.
        assert!(!rig.remote.join(SESSIONS_FILE).exists());
        assert_eq!(
            fs::read_to_string(rig.remote.join(IMPORTED_FILE)).unwrap(),
            text
        );
        let threads = rig.engine.call(
            &relay_agents::model::Caller::Desktop,
            "state.get",
            json!({}),
        );
        let threads = threads.unwrap()["threads"].clone();
        assert_eq!(threads.as_array().unwrap().len(), 1);
        assert_eq!(threads[0]["notForPhones"], true);

        // Recorded once: a second start runs nothing and brings nothing in, even from a file
        // that came back.
        fs::write(&rig.agent.file, "<plist/>").unwrap();
        fs::write(rig.remote.join(SESSIONS_FILE), &text).unwrap();
        let again = rig.retire(Some(&rig.agent), Some(&rig.engine), 9).unwrap();
        assert_eq!(again, done);
        assert_eq!(calls(&rig.bin).len(), 3);
        assert!(rig.agent.file.exists());
        let threads = rig
            .engine
            .call(
                &relay_agents::model::Caller::Desktop,
                "state.get",
                json!({}),
            )
            .unwrap();
        assert_eq!(threads["threads"].as_array().unwrap().len(), 1);
        rig.engine.shutdown();
    }

    #[test]
    fn a_launch_agent_that_does_not_stop_is_left_and_nothing_is_recorded() {
        let rig = rig();
        fs::write(&rig.agent.file, "<plist/>").unwrap();
        fs::write(rig.bin.join("loaded"), "").unwrap();
        fs::write(rig.bin.join("stubborn"), "").unwrap();
        fs::write(rig.remote.join(SESSIONS_FILE), old_sessions(&rig.project)).unwrap();

        assert!(rig.retire(Some(&rig.agent), Some(&rig.engine), 7).is_err());
        assert!(rig.agent.file.exists());
        assert!(rig.remote.join(SESSIONS_FILE).exists());
        assert!(!rig.remote.join(RECORD_FILE).exists());
        let checks = calls(&rig.bin);
        assert_eq!(checks[1], "bootout gui/501/app.relay.remote");
        assert_eq!(checks.len(), 2 + GONE_CHECKS as usize);

        // Next start it stops: done then.
        fs::remove_file(rig.bin.join("stubborn")).unwrap();
        let done = rig.retire(Some(&rig.agent), Some(&rig.engine), 8).unwrap();
        assert!(done.launch_agent_removed);
        assert_eq!(done.imported, 1);
        rig.engine.shutdown();
    }

    #[test]
    fn without_a_launch_agent_file_launchctl_is_never_run() {
        let rig = rig();
        // Loaded or not, no file means no old login item of Relay's to remove.
        fs::write(rig.bin.join("loaded"), "").unwrap();
        let done = rig.retire(Some(&rig.agent), Some(&rig.engine), 7).unwrap();
        assert_eq!(
            done,
            Retired {
                at: 7,
                ..Retired::default()
            }
        );
        assert!(calls(&rig.bin).is_empty());
        rig.engine.shutdown();

        // A launch agent that is not loaded only loses its file.
        let rig = self::rig();
        fs::write(&rig.agent.file, "<plist/>").unwrap();
        let done = rig.retire(Some(&rig.agent), None, 7).unwrap();
        assert!(done.launch_agent_removed);
        assert_eq!(calls(&rig.bin), ["print gui/501/app.relay.remote"]);
        assert!(!rig.agent.file.exists());
        rig.engine.shutdown();
    }

    #[test]
    fn sessions_wait_for_the_engine_and_a_file_without_sessions_still_counts() {
        let rig = rig();
        fs::write(rig.remote.join(SESSIONS_FILE), "not json").unwrap();
        // No engine: tried again next start, the file untouched.
        assert!(rig.retire(None, None, 7).is_err());
        assert!(rig.remote.join(SESSIONS_FILE).exists());
        let done = rig.retire(None, Some(&rig.engine), 8).unwrap();
        assert_eq!((done.imported, done.skipped), (0, 1));
        assert!(rig.remote.join(IMPORTED_FILE).exists());
        rig.engine.shutdown();
    }

    #[test]
    fn settings_shows_the_note_during_one_run_only() {
        let temp = tempfile::tempdir().unwrap();
        let remote = temp.path().join("remote");
        let run = AtomicBool::new(false);
        assert_eq!(note_in(&remote, &run), None);
        // Nothing to say: no note.
        write_record(
            &remote,
            &Retired {
                at: 1,
                ..Retired::default()
            },
        )
        .unwrap();
        assert_eq!(note_in(&remote, &run), None);

        write_record(
            &remote,
            &Retired {
                at: 1,
                launch_agent_removed: true,
                imported: 3,
                skipped: 1,
                shown: false,
                waiting: false,
                pending: false,
            },
        )
        .unwrap();
        let note = OldServerNote {
            launch_agent_removed: true,
            imported: 3,
            skipped: 1,
            still_running: false,
        };
        assert_eq!(note_in(&remote, &run), Some(note.clone()));
        assert!(read_record(&remote).unwrap().shown);
        // Asked again in the same run (the page read again, or opened again): still there.
        assert_eq!(note_in(&remote, &run), Some(note));
        // In a later run of the app: gone.
        assert_eq!(note_in(&remote, &AtomicBool::new(false)), None);
    }

    /// An old server started by hand has no launch agent: while something answers on the address
    /// it wrote, nothing is brought in, the next start tries again, and Settings says so once
    /// however many starts it takes. This app's own phone server on that address is not it.
    #[test]
    fn an_old_server_still_answering_puts_the_import_off_and_settings_says_so_once() {
        let rig = rig();
        let text = old_sessions(&rig.project);
        fs::write(rig.remote.join(SESSIONS_FILE), &text).unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        fs::write(rig.remote.join(SERVING_FILE), address.to_string()).unwrap();
        // The launch agent goes first, and that is kept for the note that comes later.
        fs::write(&rig.agent.file, "<plist/>").unwrap();

        let refused = rig.retire(Some(&rig.agent), Some(&rig.engine), 7);
        assert!(refused.unwrap_err().contains("still answers"));
        assert_eq!(rig.threads(), 0);
        assert!(rig.remote.join(SESSIONS_FILE).exists());
        assert!(!rig.remote.join(IMPORTED_FILE).exists());
        assert!(!rig.agent.file.exists());
        let run = AtomicBool::new(false);
        let waiting = OldServerNote {
            launch_agent_removed: true,
            imported: 0,
            skipped: 0,
            still_running: true,
        };
        assert_eq!(note_in(&rig.remote, &run), Some(waiting.clone()));
        assert_eq!(note_in(&rig.remote, &run), Some(waiting));
        // A later start, still answering: tried again, not said again.
        assert!(rig.retire(Some(&rig.agent), Some(&rig.engine), 8).is_err());
        assert_eq!(rig.threads(), 0);
        assert_eq!(note_in(&rig.remote, &AtomicBool::new(false)), None);

        // This app's own phone server answering there is not the old one.
        let own = rig.retire_with(None, Some(&rig.engine), Some(address), 9, &|_| {});
        assert_eq!(own.unwrap().imported, 1);
        rig.engine.shutdown();

        // Once it stopped: brought in, recorded, said once (the launch agent's removal too).
        let rig = self::rig();
        fs::write(rig.remote.join(SESSIONS_FILE), &text).unwrap();
        fs::write(rig.remote.join(SERVING_FILE), address.to_string()).unwrap();
        fs::write(&rig.agent.file, "<plist/>").unwrap();
        let refused = rig.retire(Some(&rig.agent), Some(&rig.engine), 7);
        assert!(refused.unwrap_err().contains("still answers"));
        assert!(note_in(&rig.remote, &AtomicBool::new(false)).is_some());
        drop(listener);
        // Stopped: nothing answers at the recorded address. A port just freed can be taken at
        // once by another test's listener, so the record names one no test can bind (port 1).
        fs::write(rig.remote.join(SERVING_FILE), "127.0.0.1:1").unwrap();
        let done = rig.retire(Some(&rig.agent), Some(&rig.engine), 8).unwrap();
        assert_eq!((done.imported, done.waiting), (1, false));
        assert!(done.launch_agent_removed);
        assert_eq!(rig.threads(), 1);
        let note = note_in(&rig.remote, &AtomicBool::new(false)).unwrap();
        assert_eq!((note.imported, note.still_running), (1, false));
        rig.engine.shutdown();
    }

    #[test]
    fn the_old_servers_address_is_read_as_it_wrote_it() {
        let v4 = |port| SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        let v6 = |port| SocketAddr::from((Ipv6Addr::LOCALHOST, port));
        assert_eq!(serving_addresses("127.0.0.1:8318\n"), [v4(8318)]);
        assert_eq!(serving_addresses("[::1]:9000"), [v6(9000)]);
        assert_eq!(serving_addresses("localhost:8318"), [v4(8318), v6(8318)]);
        assert_eq!(serving_addresses("0.0.0.0:8318"), [v4(8318)]);
        assert_eq!(
            serving_addresses("100.101.102.103:8318"),
            [SocketAddr::from(([100, 101, 102, 103], 8318))]
        );
        for nothing in ["", "8318", "127.0.0.1", "127.0.0.1:x", "host.example:8318"] {
            assert!(serving_addresses(nothing).is_empty(), "{nothing}");
        }
        // Nothing listens there, or the address is not this computer's: nothing answers.
        let temp = tempfile::tempdir().unwrap();
        // A port held by a connection's own end, where nothing listens and no other test binds.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let held = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let free = held.local_addr().unwrap();
        for text in [free.to_string(), "192.0.2.1:8318".to_owned()] {
            fs::write(temp.path().join(SERVING_FILE), &text).unwrap();
            assert!(!old_server_answers(temp.path(), None), "{text}");
        }
        assert!(!old_server_answers(&temp.path().join("none"), None));
    }

    /// A `launchctl` call that does not finish is ended after its wait and counts as "not
    /// stopped": nothing is removed, imported or recorded, and the next start tries again. One
    /// that cannot be started counts the same, never as "absent".
    #[test]
    fn a_launchctl_call_that_does_not_finish_counts_as_not_stopped() {
        let mut rig = rig();
        rig.agent.wait = Duration::from_millis(200);
        fs::write(&rig.agent.file, "<plist/>").unwrap();
        fs::write(rig.bin.join("loaded"), "").unwrap();
        fs::write(rig.bin.join("hang"), "").unwrap();
        fs::write(rig.remote.join(SESSIONS_FILE), old_sessions(&rig.project)).unwrap();
        let started = Instant::now();
        assert!(rig.retire(Some(&rig.agent), Some(&rig.engine), 7).is_err());
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(rig.agent.file.exists());
        assert!(rig.remote.join(SESSIONS_FILE).exists());
        assert!(!rig.remote.join(RECORD_FILE).exists());
        assert_eq!(rig.threads(), 0);

        let missing = LaunchAgent {
            launchctl: rig.bin.join("no-launchctl"),
            file: rig.agent.file.clone(),
            domain: rig.agent.domain.clone(),
            wait: rig.agent.wait,
        };
        assert_eq!(missing.retire(PAUSE), AgentOutcome::Failed);
        assert!(rig.agent.file.exists());

        // Answering again: done then.
        fs::remove_file(rig.bin.join("hang")).unwrap();
        rig.agent.wait = TEST_WAIT;
        let done = rig.retire(Some(&rig.agent), Some(&rig.engine), 8).unwrap();
        assert!(done.launch_agent_removed);
        assert_eq!(done.imported, 1);
        rig.engine.shutdown();
    }

    /// This app's own phone server may start after the retirement began (while the launch agent
    /// is stopped): its address is read when the probe runs, after the launch agent's steps, so
    /// its listener on the old server's address is not taken for the old server.
    #[test]
    fn the_apps_own_address_is_read_when_the_probe_runs() {
        let rig = rig();
        fs::write(rig.remote.join(SESSIONS_FILE), old_sessions(&rig.project)).unwrap();
        fs::write(&rig.agent.file, "<plist/>").unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        fs::write(rig.remote.join(SERVING_FILE), address.to_string()).unwrap();
        let asked = std::cell::Cell::new(0);
        let with_own = |probe: OwnProbe<'_>| {
            asked.set(asked.get() + 1);
            // The launch agent's steps are over by then.
            assert!(!rig.agent.file.exists());
            probe(Some(address))
        };
        let done = retire(
            &Retiring {
                remote: &rig.remote,
                agent: Some(&rig.agent),
                engine: Some(&rig.engine),
                with_own: &with_own,
                log: &|_| {},
            },
            7,
            PAUSE,
        )
        .unwrap();
        assert_eq!(asked.get(), 1);
        assert_eq!((done.imported, done.waiting), (1, false));
        assert!(done.launch_agent_removed);
        drop(listener);
        rig.engine.shutdown();
    }

    /// A start that removed the launch agent but could not bring the sessions in (no engine, a
    /// file it cannot read, a record it cannot write) records that, so the next start, which finds
    /// the file gone, still says the login item was removed, and tries the sessions again.
    #[test]
    fn a_removed_launch_agent_is_recorded_when_the_sessions_must_wait() {
        let rig = rig();
        let text = old_sessions(&rig.project);
        fs::write(rig.remote.join(SESSIONS_FILE), &text).unwrap();
        fs::write(&rig.agent.file, "<plist/>").unwrap();

        // No engine yet.
        let refused = rig.retire(Some(&rig.agent), None, 7).unwrap_err();
        assert!(refused.contains("not running"), "{refused}");
        assert!(!rig.agent.file.exists());
        let record = read_record(&rig.remote).unwrap();
        assert!(record.pending && record.launch_agent_removed && !record.waiting);
        let run = AtomicBool::new(false);
        assert_eq!(
            note_in(&rig.remote, &run),
            Some(OldServerNote {
                launch_agent_removed: true,
                imported: 0,
                skipped: 0,
                still_running: false,
            })
        );

        // A file that cannot be read: still pending, the removal still kept.
        fs::remove_file(rig.remote.join(SESSIONS_FILE)).unwrap();
        fs::create_dir(rig.remote.join(SESSIONS_FILE)).unwrap();
        assert!(rig.retire(Some(&rig.agent), Some(&rig.engine), 8).is_err());
        let record = read_record(&rig.remote).unwrap();
        assert!(record.pending && record.launch_agent_removed && record.shown);
        fs::remove_dir(rig.remote.join(SESSIONS_FILE)).unwrap();
        fs::write(rig.remote.join(SESSIONS_FILE), &text).unwrap();

        // The next start brings them in, and the removal is said with them.
        let done = rig.retire(Some(&rig.agent), Some(&rig.engine), 9).unwrap();
        assert!(done.launch_agent_removed && !done.pending);
        assert_eq!(done.imported, 1);
        let note = note_in(&rig.remote, &AtomicBool::new(false)).unwrap();
        assert!(note.launch_agent_removed);
        assert_eq!(note.imported, 1);
        rig.engine.shutdown();
    }

    /// The record is written before the file is moved: a record that cannot be written leaves
    /// the file where it was for the next start, and a move that fails leaves it where it is,
    /// logged, never read again.
    #[test]
    fn the_record_is_written_before_the_old_file_is_moved() {
        let rig = rig();
        let text = old_sessions(&rig.project);
        fs::write(rig.remote.join(SESSIONS_FILE), &text).unwrap();
        // A folder where the record goes: it cannot be written.
        fs::create_dir(rig.remote.join(RECORD_FILE)).unwrap();
        assert!(rig.retire(None, Some(&rig.engine), 7).is_err());
        assert_eq!(
            fs::read_to_string(rig.remote.join(SESSIONS_FILE)).unwrap(),
            text
        );
        assert!(!rig.remote.join(IMPORTED_FILE).exists());
        fs::remove_dir(rig.remote.join(RECORD_FILE)).unwrap();

        // A file already under the kept name: the old one stays where it is, and that is logged.
        fs::write(rig.remote.join(IMPORTED_FILE), "someone else's").unwrap();
        let logged = std::cell::RefCell::new(Vec::<String>::new());
        let log = |line: &str| logged.borrow_mut().push(line.to_owned());
        let done = rig
            .retire_with(None, Some(&rig.engine), None, 8, &log)
            .unwrap();
        assert_eq!(read_record(&rig.remote), Some(done.clone()));
        assert_eq!(
            fs::read_to_string(rig.remote.join(SESSIONS_FILE)).unwrap(),
            text
        );
        assert_eq!(
            fs::read_to_string(rig.remote.join(IMPORTED_FILE)).unwrap(),
            "someone else's"
        );
        assert_eq!(logged.borrow().len(), 1, "{:?}", logged.borrow());
        // Recorded: the next start reads nothing.
        let again = rig.retire_with(None, None, None, 9, &log).unwrap();
        assert_eq!(again, done);
        assert_eq!(logged.borrow().len(), 1);
        assert_eq!(rig.threads(), 1);
        rig.engine.shutdown();
    }
}
