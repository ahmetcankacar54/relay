//! The old phone server retired (C3). Before the app served phones, the CLI did: `relay remote
//! start` served its own page, `relay remote install` made a launch agent that started it at login
//! and again whenever it stopped, and its sessions lived in `remote/sessions.json` in Relay's data
//! folder. At the app's first start after the update, once:
//!
//! 1. The launch agent, when its file is there, is stopped (`launchctl bootout`), checked to be
//!    gone, and then its file is removed. It would only start a command that no longer exists.
//! 2. The old sessions are brought into the sessions engine
//!    ([`Engine::import_old_remote_sessions`]): kept from phones, each old id recorded with its
//!    thread so nothing comes in twice. The file is kept, renamed `sessions.json.imported`.
//! 3. What was done is recorded in `remote/old-server.json`; Settings → Phone access shows it once
//!    (through [`note`]), during the run of the app in which it is first asked for.
//!
//! When the launch agent cannot be stopped, or the sessions cannot be brought in now (no engine,
//! a file that cannot be read, a store that fails), nothing is recorded and the next start tries
//! again; the old server could still be writing its file meanwhile. `launchctl` is only run when
//! the launch agent's file exists; tests give a stand-in for it.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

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
/// How many times, a quarter second apart, a stopped launch agent is looked for again.
const GONE_CHECKS: u32 = 8;

/// The old server's launch agent: its file and where launchd keeps it.
pub struct LaunchAgent {
    /// The `launchctl` to run (the real one in the app, a stand-in in tests).
    pub launchctl: PathBuf,
    /// `~/Library/LaunchAgents/app.relay.remote.plist`.
    pub file: PathBuf,
    /// The launchd domain it was started in (`gui/<uid>`).
    pub domain: String,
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

    fn launchctl(&self, args: &[&str]) -> bool {
        Command::new(&self.launchctl)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    }

    /// Whether launchd has the job loaded (`launchctl print` answers for it).
    fn loaded(&self) -> bool {
        self.launchctl(&["print", &self.target()])
    }

    /// Stops the job when it is loaded, checks that it is gone, then removes its file.
    pub fn retire(&self, pause: Duration) -> AgentOutcome {
        if fs::symlink_metadata(&self.file).is_err() {
            return AgentOutcome::Absent;
        }
        if self.loaded() {
            self.launchctl(&["bootout", &self.target()]);
            let mut gone = !self.loaded();
            for _ in 1..GONE_CHECKS {
                if gone {
                    break;
                }
                std::thread::sleep(pause);
                gone = !self.loaded();
            }
            if !gone {
                return AgentOutcome::Failed;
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
}

/// What Settings → Phone access says once about the old server.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OldServerNote {
    pub launch_agent_removed: bool,
    pub imported: usize,
    pub skipped: usize,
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

/// Retires the old server once, as the module says. `remote` is Relay's `remote` folder; `agent`
/// is the launch agent to look for (none off macOS). The record when it was done now or before;
/// an error when it is to be tried again at the next start.
pub fn retire(
    remote: &Path,
    agent: Option<&LaunchAgent>,
    engine: Option<&Engine>,
    now: i64,
    pause: Duration,
) -> Result<Retired, String> {
    if let Some(record) = read_record(remote) {
        return Ok(record);
    }
    // First the server goes, so it no longer writes the file brought in below.
    let launch_agent_removed = match agent.map(|agent| agent.retire(pause)) {
        Some(AgentOutcome::Failed) => {
            return Err("The old phone server's login item could not be stopped.".to_owned());
        }
        Some(AgentOutcome::Removed) => true,
        Some(AgentOutcome::Absent) | None => false,
    };
    let file = remote.join(SESSIONS_FILE);
    let (imported, skipped) = match fs::read_to_string(&file) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => (0, 0),
        Err(error) => return Err(format!("The old sessions could not be read: {error}")),
        Ok(text) => {
            let engine = engine.ok_or("The sessions engine is not running.")?;
            let done = engine
                .import_old_remote_sessions(&text)
                .map_err(|error| error.to_string())?;
            // Kept as it is (the owner's copy), under a name nothing reads; never over another.
            let kept = remote.join(IMPORTED_FILE);
            if fs::symlink_metadata(&kept).is_err() {
                let _ = fs::rename(&file, &kept);
            }
            (done.imported, done.skipped)
        }
    };
    let record = Retired {
        at: now,
        launch_agent_removed,
        imported,
        skipped,
        shown: false,
    };
    write_record(remote, &record).map_err(|error| error.to_string())?;
    Ok(record)
}

/// What Settings says about the old server: something to say that it has not shown before, or
/// that it first showed during this run of the app (`shown_this_run`). The first time it is
/// answered it is recorded as shown.
pub fn note_in(remote: &Path, shown_this_run: &AtomicBool) -> Option<OldServerNote> {
    let mut record = read_record(remote)?;
    if !record.launch_agent_removed && record.imported == 0 && record.skipped == 0 {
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
            let done = retire(
                &remote_dir(),
                agent.as_ref(),
                engine.as_deref(),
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

    /// A stand-in `launchctl` beside its own state: it logs each call to `calls`; `print` answers
    /// while `loaded` exists; `bootout` removes `loaded` unless `stubborn` exists.
    fn stand_in(dir: &Path) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let script = dir.join("launchctl");
        fs::write(
            &script,
            "#!/bin/sh\nhere=$(dirname \"$0\")\necho \"$*\" >> \"$here/calls\"\ncase \"$1\" in\n  print) [ -f \"$here/loaded\" ] ;;\n  bootout) [ -f \"$here/stubborn\" ] || rm -f \"$here/loaded\" ;;\n  *) exit 64 ;;\nesac\n",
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
        };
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

        let done = retire(&rig.remote, Some(&rig.agent), Some(&rig.engine), 7, PAUSE).unwrap();
        assert_eq!(
            done,
            Retired {
                at: 7,
                launch_agent_removed: true,
                imported: 1,
                skipped: 1,
                shown: false,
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
        let again = retire(&rig.remote, Some(&rig.agent), Some(&rig.engine), 9, PAUSE).unwrap();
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

        assert!(retire(&rig.remote, Some(&rig.agent), Some(&rig.engine), 7, PAUSE).is_err());
        assert!(rig.agent.file.exists());
        assert!(rig.remote.join(SESSIONS_FILE).exists());
        assert!(!rig.remote.join(RECORD_FILE).exists());
        let checks = calls(&rig.bin);
        assert_eq!(checks[1], "bootout gui/501/app.relay.remote");
        assert_eq!(checks.len(), 2 + GONE_CHECKS as usize);

        // Next start it stops: done then.
        fs::remove_file(rig.bin.join("stubborn")).unwrap();
        let done = retire(&rig.remote, Some(&rig.agent), Some(&rig.engine), 8, PAUSE).unwrap();
        assert!(done.launch_agent_removed);
        assert_eq!(done.imported, 1);
        rig.engine.shutdown();
    }

    #[test]
    fn without_a_launch_agent_file_launchctl_is_never_run() {
        let rig = rig();
        // Loaded or not, no file means no old login item of Relay's to remove.
        fs::write(rig.bin.join("loaded"), "").unwrap();
        let done = retire(&rig.remote, Some(&rig.agent), Some(&rig.engine), 7, PAUSE).unwrap();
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
        let done = retire(&rig.remote, Some(&rig.agent), None, 7, PAUSE).unwrap();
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
        assert!(retire(&rig.remote, None, None, 7, PAUSE).is_err());
        assert!(rig.remote.join(SESSIONS_FILE).exists());
        let done = retire(&rig.remote, None, Some(&rig.engine), 8, PAUSE).unwrap();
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
            },
        )
        .unwrap();
        let note = OldServerNote {
            launch_agent_removed: true,
            imported: 3,
            skipped: 1,
        };
        assert_eq!(note_in(&remote, &run), Some(note.clone()));
        assert!(read_record(&remote).unwrap().shown);
        // Asked again in the same run (the page read again, or opened again): still there.
        assert_eq!(note_in(&remote, &run), Some(note));
        // In a later run of the app: gone.
        assert_eq!(note_in(&remote, &AtomicBool::new(false)), None);
    }
}
