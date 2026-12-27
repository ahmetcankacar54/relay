//! Agent provider implementations and shared provider discovery / child environment helpers.

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::delegate::{Agent, child_env, fallback_dirs, find_executable};
use crate::env::{Env, cli_environment, env_get};
use crate::provider::{Accounts, NoAccounts, Provider};

mod agy_usage;
pub mod antigravity;
pub mod claude;
mod claude_catalog;
pub mod cli;
pub mod codex;
pub mod diff;
pub mod fake;
pub mod rpc;

/// How long the threads reading a child's pipes are waited for once the child's process group
/// has ended. A reader still blocked after that is left behind: a process outside the group holds
/// its pipe, and the reader ends when that pipe closes.
pub(crate) const READER_WAIT: Duration = Duration::from_secs(5);

/// Joins `handles` until `deadline`; the ones still running then are left behind.
pub(crate) fn join_until(handles: impl IntoIterator<Item = JoinHandle<()>>, deadline: Instant) {
    for handle in handles {
        while !handle.is_finished() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        if handle.is_finished() {
            let _ = handle.join();
        }
    }
}

/// The bytes of the messages a reader has handed to a turn and the turn has not taken yet, held
/// to a budget: past it, the reader waits (which holds the CLI back through its pipe) until the
/// turn takes some, or the turn is over. One message larger than the budget still goes when
/// nothing else is held.
#[derive(Clone, Default)]
pub(crate) struct HeldBytes(Arc<HeldInner>);

#[derive(Default)]
struct HeldInner {
    held: std::sync::atomic::AtomicUsize,
    /// The turn takes nothing more: a reader waiting for room gives up.
    closed: std::sync::atomic::AtomicBool,
}

impl HeldBytes {
    /// Waits until `size` more bytes fit in `budget`, then counts them. False, counting nothing,
    /// when the turn is over ([`HeldBytes::close`]) or `give_up` says so first.
    pub(crate) fn reserve(&self, size: usize, budget: usize, give_up: impl Fn() -> bool) -> bool {
        use std::sync::atomic::Ordering;
        loop {
            if self.0.closed.load(Ordering::Acquire) || give_up() {
                return false;
            }
            let held = self.0.held.load(Ordering::Acquire);
            if held == 0 || held.saturating_add(size) <= budget {
                self.0.held.fetch_add(size, Ordering::AcqRel);
                return true;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// The turn took `size` bytes.
    pub(crate) fn release(&self, size: usize) {
        use std::sync::atomic::Ordering;
        let _ = self
            .0
            .held
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |held| {
                Some(held.saturating_sub(size))
            });
    }

    /// The turn takes nothing more.
    pub(crate) fn close(&self) {
        self.0
            .closed
            .store(true, std::sync::atomic::Ordering::Release);
    }

    /// The bytes held now.
    #[cfg(test)]
    fn held(&self) -> usize {
        self.0.held.load(std::sync::atomic::Ordering::Acquire)
    }
}

/// Appends `chunk` to a provider's own copy of streamed text, kept only up to `max` bytes (what
/// the engine keeps of an item): `cut` is set once something was left out.
pub(crate) fn push_kept(buf: &mut String, cut: &mut bool, chunk: &str, max: usize) {
    if *cut {
        return;
    }
    let room = max.saturating_sub(buf.len());
    if chunk.len() <= room {
        buf.push_str(chunk);
    } else {
        buf.push_str(&crate::model::capped(chunk, room).0);
        *cut = true;
    }
}
fn apply_cli_path(out: &mut Env, base_env: &Env, exe: &Path) {
    let mut ordered: Vec<PathBuf> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    let mut push = |dir: PathBuf| {
        if dir.as_os_str().is_empty() {
            return;
        }
        let key = if cfg!(windows) {
            dir.to_string_lossy().to_ascii_lowercase()
        } else {
            dir.to_string_lossy().into_owned()
        };
        if seen.insert(key) {
            ordered.push(dir);
        }
    };

    if let Some(parent) = exe.parent()
        && !parent.as_os_str().is_empty()
    {
        push(parent.to_path_buf());
    }
    for dir in fallback_dirs(base_env) {
        if dir.is_absolute() {
            push(dir);
        }
    }
    if let Some(inherited) = env_get(base_env, "PATH") {
        for dir in std::env::split_paths(inherited) {
            push(dir);
        }
    }

    if let Ok(joined) = std::env::join_paths(&ordered) {
        let path_key = if cfg!(windows) {
            out.keys()
                .find(|k| k.eq_ignore_ascii_case("PATH"))
                .cloned()
                .unwrap_or_else(|| "PATH".to_owned())
        } else {
            "PATH".to_owned()
        };
        out.insert(path_key, joined.to_string_lossy().into_owned());
    }
}

/// Builds the environment for a provider's child CLI process: drops keys meant for other agents
/// (as [`child_env`] does) and prepends the executable's own folder and the usual CLI folders to
/// `PATH` before the inherited `PATH` (without duplicating any folder). Never starts a login shell.
pub fn provider_env(env: &Env, exe: &Path) -> Env {
    let mut out = child_env(env);
    apply_cli_path(&mut out, env, exe);
    out
}

/// Builds the environment for a Claude Code turn in `profile`: `cli_environment` (the account's
/// isolated profile with caller `TERM`/`COLORTERM`) plus the A5 `PATH` rule (the executable's own
/// folder and the usual CLI folders before inherited `PATH`, deduplicated).
pub fn claude_env(profile: &Path, env: &Env, exe: &Path) -> Env {
    let mut out = cli_environment(&profile.to_string_lossy(), env);
    apply_cli_path(&mut out, env, exe);
    out
}

/// Finds the Claude Code CLI: the owner's chosen path first (ignoring Claude Desktop), else
/// `~/.local/bin/claude`, `PATH` in `env`, the usual install folders, or Claude Desktop's
/// verified bundled Claude Code where there is no other or it is a later version: the app keeps
/// its own copy current, while the one in a terminal is updated by being used there, and a new
/// model asks for a new Claude Code. Checks the filesystem only and starts no child processes.
pub fn find_claude_executable(env: &Env, chosen: Option<&str>) -> Option<PathBuf> {
    let explicit = chosen.filter(|c| {
        !c.is_empty()
            && !relay_core::environment::is_claude_desktop_executable(
                c,
                &relay_core::environment::DesktopExecutableOptions::default(),
            )
    });
    let name = if cfg!(windows) {
        "claude.exe"
    } else {
        "claude"
    };
    let home = env_get(env, "HOME")
        .or_else(|| env_get(env, "USERPROFILE"))
        .filter(|h| !h.is_empty())
        .map(PathBuf::from);
    let candidates: Vec<PathBuf> = match explicit {
        Some(path) => vec![PathBuf::from(path)],
        None => {
            let mut out = Vec::new();
            if let Some(h) = &home {
                out.push(h.join(".local").join("bin").join(name));
            }
            if let Some(path) = env_get(env, "PATH") {
                for dir in std::env::split_paths(path) {
                    if !dir.as_os_str().is_empty() {
                        out.push(relay_core::fs_util::resolve(&dir.join(name)));
                    }
                }
            }
            if cfg!(windows) {
                if let Some(h) = &home {
                    out.push(h.join(".claude").join("local").join(name));
                }
            } else {
                out.push(PathBuf::from("/opt/homebrew/bin/claude"));
                out.push(PathBuf::from("/usr/local/bin/claude"));
            }
            out
        }
    };
    let found = candidates.into_iter().find(|candidate| {
        let text = candidate.to_string_lossy();
        relay_core::environment::usable_file(&text)
    });
    if explicit.is_some() {
        return found;
    }
    let bundled = home.and_then(|home| {
        relay_core::environment::desktop_bundled_claude(
            &home,
            relay_core::relay_paths::Platform::current(),
            &relay_core::environment::usable_file,
            &|k| env_get(env, k).map(OsString::from),
        )
        .map(PathBuf::from)
    });
    match (found, bundled) {
        (Some(found), Some(bundled)) => {
            let known = claude_version_in(&found);
            let later = known.is_some() && claude_version_in(&bundled) > known;
            Some(if later { bundled } else { found })
        }
        (found, bundled) => found.or(bundled),
    }
}

/// The version in the path a Claude Code executable leads to: its installer keeps it as
/// `versions/<version>`, Claude Desktop in `claude-code/<version>/`. `None` for one installed
/// another way.
fn claude_version_in(exe: &Path) -> Option<Vec<u32>> {
    let real = relay_core::fs_util::real_path(exe).unwrap_or_else(|_| exe.to_path_buf());
    let mut parts = real.components().rev();
    parts.find_map(|part| {
        claude_catalog::version(part.as_os_str().to_str()?).filter(|numbers| numbers.len() == 3)
    })
}

/// Host dependencies needed by [`installed`] to construct providers (in particular Claude Code).
pub struct InstalledOptions {
    /// The host's accounts seam, used by Claude Code to read per-account model lists.
    pub accounts: Arc<dyn Accounts>,
    /// Path to the `relay` executable used as `--mcp-config` approver (`relay __approver`).
    /// When `None`, the Claude provider still registers if `claude` is found, but every Claude
    /// turn fails with a sentence saying the approver is missing.
    pub approver: Option<PathBuf>,
    /// The owner's explicitly chosen `claude` executable path, checked first.
    pub claude_executable: Option<String>,
    /// The owner's chosen `codex` executable: when set, the only one tried.
    pub codex_executable: Option<String>,
    /// The owner's chosen `agy` executable: when set, the only one tried.
    pub antigravity_executable: Option<String>,
}

impl Default for InstalledOptions {
    fn default() -> Self {
        Self {
            accounts: Arc::new(NoAccounts),
            approver: None,
            claude_executable: None,
            codex_executable: None,
            antigravity_executable: None,
        }
    }
}

impl InstalledOptions {
    /// The owner's chosen executable for `agent`, if any (an empty one counts as none).
    pub fn chosen(&self, agent: Agent) -> Option<&str> {
        match agent {
            Agent::Claude => self.claude_executable.as_deref(),
            Agent::Codex => self.codex_executable.as_deref(),
            Agent::Antigravity => self.antigravity_executable.as_deref(),
        }
        .filter(|path| !path.is_empty())
    }
}

/// Finds `agent`'s CLI. Claude Code as [`find_claude_executable`] finds it. For Codex and
/// Antigravity the owner's chosen path, when there is one, is the only candidate: when it is not a
/// file that can be run ([`cli::check_cli_path`]) the agent has none, and no other copy is tried.
/// Without one, `PATH` in `env`, then the usual install folders. Checks the filesystem only.
pub fn find_agent_executable(env: &Env, agent: Agent, chosen: Option<&str>) -> Option<PathBuf> {
    let chosen = chosen.filter(|path| !path.is_empty());
    match agent {
        Agent::Claude => find_claude_executable(env, chosen),
        Agent::Codex | Agent::Antigravity => match chosen {
            Some(path) => cli::check_cli_path(Path::new(path)).ok(),
            None => find_executable(env, agent.binary()),
        },
    }
}

/// The provider for `agent` when its CLI is found on this computer (see
/// [`find_agent_executable`]), its child environment built from the found file's folder.
/// Starts no child process.
pub fn installed_agent(
    env: &Env,
    agent: Agent,
    options: &InstalledOptions,
) -> Option<Arc<dyn Provider>> {
    let exe = find_agent_executable(env, agent, options.chosen(agent))?;
    let provider: Arc<dyn Provider> = match agent {
        Agent::Claude => Arc::new(claude::ClaudeProvider::new(
            exe,
            env.clone(),
            options.approver.clone(),
            Arc::clone(&options.accounts),
        )),
        Agent::Codex => {
            let child = provider_env(env, &exe);
            Arc::new(codex::CodexProvider::new(exe, child))
        }
        Agent::Antigravity => {
            let child = provider_env(env, &exe);
            Arc::new(antigravity::AntigravityProvider::new(exe, child))
        }
    };
    Some(provider)
}

/// Returns the scripted fake provider for all three agents with `step` delay between steps.
pub fn fake(step: Duration) -> HashMap<Agent, Arc<dyn Provider>> {
    let mut providers: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
    for agent in [Agent::Claude, Agent::Codex, Agent::Antigravity] {
        providers.insert(agent, Arc::new(fake::FakeProvider::for_agent(agent, step)));
    }
    providers
}

/// Returns a provider for every agent whose CLI is found on this computer.
/// Finding a CLI only checks the filesystem and starts no child processes.
pub fn installed(env: &Env, options: InstalledOptions) -> HashMap<Agent, Arc<dyn Provider>> {
    [Agent::Claude, Agent::Codex, Agent::Antigravity]
        .into_iter()
        .filter_map(|agent| Some((agent, installed_agent(env, agent, &options)?)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn held_bytes_wait_for_room_and_give_up_when_the_turn_is_over() {
        let held = HeldBytes::default();
        // Nothing held: even a message over the budget goes.
        assert!(held.reserve(30, 20, || false));
        held.release(30);
        assert!(held.reserve(15, 20, || false));
        assert_eq!(held.held(), 15);

        // Past the budget, the reader waits until the turn takes some.
        let reader = {
            let held = held.clone();
            std::thread::spawn(move || held.reserve(10, 20, || false))
        };
        std::thread::sleep(Duration::from_millis(50));
        assert!(!reader.is_finished(), "the reader did not wait");
        held.release(15);
        assert!(reader.join().unwrap());
        assert_eq!(held.held(), 10);

        // A reader waiting when the turn is over gives up, counting nothing.
        let reader = {
            let held = held.clone();
            std::thread::spawn(move || held.reserve(15, 20, || false))
        };
        std::thread::sleep(Duration::from_millis(50));
        assert!(!reader.is_finished());
        held.close();
        assert!(!reader.join().unwrap());
        assert_eq!(held.held(), 10);
        assert!(!held.reserve(1, 20, || false));
        assert!(!HeldBytes::default().reserve(1, 20, || true));
    }

    // The macOS and Linux rule: a `:`-separated `PATH` and the usual Unix folders (none of them
    // is absolute on Windows, which has its own test below).
    #[cfg(unix)]
    #[test]
    fn provider_env_prepends_exe_dir_and_usual_places_deduplicated_and_drops_foreign_keys() {
        let env = Env::from([
            ("HOME".to_owned(), "/Users/tester".to_owned()),
            (
                "PATH".to_owned(),
                "/usr/local/bin:/usr/bin:/bin:/custom/bin".to_owned(),
            ),
            ("ANTHROPIC_API_KEY".to_owned(), "secret".to_owned()),
            ("OPENAI_API_KEY".to_owned(), "secret".to_owned()),
            ("GEMINI_API_KEY".to_owned(), "secret".to_owned()),
            // What `relay proxy env` exports to route a client through Relay's gateway.
            (
                "ANTHROPIC_BASE_URL".to_owned(),
                "http://127.0.0.1:8317".to_owned(),
            ),
            ("ANTHROPIC_AUTH_TOKEN".to_owned(), "relay-key".to_owned()),
            ("CLAUDE_CODE_PROMPT_CACHE_TTL".to_owned(), "1h".to_owned()),
            (
                "OPENAI_BASE_URL".to_owned(),
                "http://127.0.0.1:8317/v1".to_owned(),
            ),
            ("KEEP_ME".to_owned(), "yes".to_owned()),
        ]);
        let exe = PathBuf::from("/custom/bin/codex");
        let built = provider_env(&env, &exe);

        assert!(!built.contains_key("ANTHROPIC_API_KEY"));
        assert!(!built.contains_key("OPENAI_API_KEY"));
        assert!(!built.contains_key("GEMINI_API_KEY"));
        for routed in [
            "ANTHROPIC_BASE_URL",
            "ANTHROPIC_AUTH_TOKEN",
            "CLAUDE_CODE_PROMPT_CACHE_TTL",
            "OPENAI_BASE_URL",
        ] {
            assert!(!built.contains_key(routed), "{routed}");
        }
        assert_eq!(built.get("KEEP_ME").map(String::as_str), Some("yes"));

        let parts: Vec<PathBuf> = std::env::split_paths(built.get("PATH").unwrap()).collect();
        assert_eq!(
            parts,
            vec![
                PathBuf::from("/custom/bin"),
                PathBuf::from("/Users/tester/.local/bin"),
                PathBuf::from("/opt/homebrew/bin"),
                PathBuf::from("/usr/local/bin"),
                PathBuf::from("/usr/bin"),
                PathBuf::from("/bin"),
            ]
        );
    }

    // The `PATH` it expects is the macOS and Linux rule, as above.
    #[cfg(unix)]
    #[test]
    fn claude_env_combines_cli_environment_with_path_rule() {
        let env = Env::from([
            ("HOME".to_owned(), "/Users/tester".to_owned()),
            (
                "PATH".to_owned(),
                "/usr/local/bin:/usr/bin:/bin:/custom/claude-bin".to_owned(),
            ),
            ("ANTHROPIC_API_KEY".to_owned(), "secret".to_owned()),
            ("CLAUDECODE".to_owned(), "1".to_owned()),
            ("RELAY_FOO".to_owned(), "bar".to_owned()),
            ("TERM".to_owned(), "tmux-256color".to_owned()),
            ("KEEP_ME".to_owned(), "yes".to_owned()),
        ]);
        let exe = PathBuf::from("/custom/claude-bin/claude");
        let built = claude_env(Path::new("/profiles/work"), &env, &exe);

        assert_eq!(
            built.get("CLAUDE_CONFIG_DIR").map(String::as_str),
            Some("/profiles/work")
        );
        assert!(!built.contains_key("ANTHROPIC_API_KEY"));
        assert!(!built.contains_key("CLAUDECODE"));
        assert!(!built.contains_key("RELAY_FOO"));
        assert_eq!(built.get("TERM").map(String::as_str), Some("tmux-256color"));
        assert_eq!(built.get("KEEP_ME").map(String::as_str), Some("yes"));

        let parts: Vec<PathBuf> = std::env::split_paths(built.get("PATH").unwrap()).collect();
        assert_eq!(
            parts,
            vec![
                PathBuf::from("/custom/claude-bin"),
                PathBuf::from("/Users/tester/.local/bin"),
                PathBuf::from("/opt/homebrew/bin"),
                PathBuf::from("/usr/local/bin"),
                PathBuf::from("/usr/bin"),
                PathBuf::from("/bin"),
            ]
        );
    }

    // The Windows rule: a `;`-separated `Path` read in any case and written back under the
    // name it had, the home from `USERPROFILE`, npm's folder in `APPDATA`, folders compared in
    // any case, and the Unix folders left out (none is absolute here).
    #[cfg(windows)]
    #[test]
    fn provider_env_on_windows_adds_the_home_and_npm_folders_and_keeps_the_path_variable_s_name() {
        let env = Env::from([
            ("USERPROFILE".to_owned(), r"C:\Users\tester".to_owned()),
            (
                "APPDATA".to_owned(),
                r"C:\Users\tester\AppData\Roaming".to_owned(),
            ),
            (
                "Path".to_owned(),
                r"C:\Windows\system32;c:\tools\codex".to_owned(),
            ),
            ("OPENAI_API_KEY".to_owned(), "secret".to_owned()),
            ("KEEP_ME".to_owned(), "yes".to_owned()),
        ]);
        let exe = PathBuf::from(r"C:\Tools\Codex\codex.exe");
        let built = provider_env(&env, &exe);

        assert!(!built.contains_key("OPENAI_API_KEY"));
        assert_eq!(built.get("KEEP_ME").map(String::as_str), Some("yes"));
        let names: Vec<&str> = built
            .keys()
            .filter(|name| name.eq_ignore_ascii_case("PATH"))
            .map(String::as_str)
            .collect();
        assert_eq!(names, ["Path"]);
        let parts: Vec<PathBuf> = std::env::split_paths(&built["Path"]).collect();
        assert_eq!(
            parts,
            vec![
                PathBuf::from(r"C:\Tools\Codex"),
                PathBuf::from(r"C:\Users\tester").join(".local/bin"),
                PathBuf::from(r"C:\Users\tester\AppData\Roaming\npm"),
                PathBuf::from(r"C:\Windows\system32"),
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn find_claude_executable_prefers_chosen_and_ignores_claude_desktop() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let path_bin = dir.path().join("path-bin");
        let chosen_bin = dir.path().join("chosen-bin");
        let local_bin = home.join(".local/bin");
        std::fs::create_dir_all(&path_bin).unwrap();
        std::fs::create_dir_all(&chosen_bin).unwrap();
        std::fs::create_dir_all(&local_bin).unwrap();

        let make_exec = |p: &Path| {
            std::fs::write(p, "#!/bin/sh\nexit 0\n").unwrap();
            std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
        };

        let on_path = path_bin.join("claude");
        let chosen = chosen_bin.join("claude");
        make_exec(&on_path);
        make_exec(&chosen);

        let env = Env::from([
            ("HOME".to_owned(), home.to_string_lossy().into_owned()),
            ("PATH".to_owned(), path_bin.to_string_lossy().into_owned()),
        ]);

        // Chosen path takes priority over PATH.
        assert_eq!(
            find_claude_executable(&env, Some(&chosen.to_string_lossy())),
            Some(chosen.clone())
        );

        // Claude Desktop chosen path is ignored and falls back to PATH.
        assert_eq!(
            find_claude_executable(&env, Some("/Applications/Claude.app/Contents/MacOS/Claude")),
            Some(on_path.clone())
        );

        // ~/.local/bin/claude takes priority over PATH when no chosen path is set.
        let in_local = local_bin.join("claude");
        make_exec(&in_local);
        assert_eq!(find_claude_executable(&env, None), Some(in_local));
    }

    /// Where Claude Desktop keeps Claude Code differs by system; on Windows it is not looked for.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_later_of_the_terminals_claude_code_and_the_apps_own_is_run() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let env = Env::from([("HOME".to_owned(), home.to_string_lossy().into_owned())]);
        let make_exec = |p: &Path| {
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, "#!/bin/sh\nexit 0\n").unwrap();
            std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        let in_app = |version: &str| {
            let folder = home
                .join("Library/Application Support/Claude/claude-code")
                .join(version)
                .join("abc123");
            let exe = folder.join("claude.app/Contents/MacOS/claude");
            make_exec(&exe);
            std::fs::write(folder.join(".verified"), "").unwrap();
            exe
        };
        let app = in_app("2.1.354");
        let in_terminal = home.join(".local/bin/claude");
        let install = |version: &str| {
            let exe = home.join(".local/share/claude/versions").join(version);
            make_exec(&exe);
            let _ = std::fs::remove_file(&in_terminal);
            std::fs::create_dir_all(in_terminal.parent().unwrap()).unwrap();
            std::os::unix::fs::symlink(&exe, &in_terminal).unwrap();
        };
        // As numbers: 2.1.99 is before 2.1.354.
        for (version, runs) in [
            ("2.1.353", &app),
            ("2.1.99", &app),
            ("2.1.354", &in_terminal),
            ("2.1.1000", &in_terminal),
        ] {
            install(version);
            assert_eq!(find_claude_executable(&env, None).as_ref(), Some(runs));
        }
        // One whose path says no version is the owner's own: it stays.
        std::fs::remove_file(&in_terminal).unwrap();
        make_exec(&in_terminal);
        assert_eq!(
            find_claude_executable(&env, None),
            Some(in_terminal.clone())
        );
        // A chosen one is never replaced.
        install("2.1.353");
        assert_eq!(
            find_claude_executable(&env, Some(&in_terminal.to_string_lossy())),
            Some(in_terminal)
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_chosen_codex_or_agy_is_the_only_candidate_and_its_folder_leads_the_child_path() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let path_bin = dir.path().join("path-bin");
        let chosen_bin = dir.path().join("chosen bin");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&path_bin).unwrap();
        std::fs::create_dir_all(&chosen_bin).unwrap();
        let make_exec = |p: &Path| {
            // Never run: finding a CLI only looks at the filesystem.
            std::fs::write(p, "#!/bin/sh\nexit 1\n").unwrap();
            std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        for name in ["codex", "agy"] {
            make_exec(&path_bin.join(name));
            make_exec(&chosen_bin.join(name));
        }
        let env = Env::from([
            ("HOME".to_owned(), home.to_string_lossy().into_owned()),
            ("PATH".to_owned(), path_bin.to_string_lossy().into_owned()),
        ]);
        let chosen = |name: &str| Some(chosen_bin.join(name).to_string_lossy().into_owned());

        for (agent, name) in [(Agent::Codex, "codex"), (Agent::Antigravity, "agy")] {
            // Without a choice, the one on PATH.
            assert_eq!(
                find_agent_executable(&env, agent, None),
                Some(path_bin.join(name))
            );
            assert_eq!(
                find_agent_executable(&env, agent, Some("")),
                Some(path_bin.join(name))
            );
            // A good choice is used.
            assert_eq!(
                find_agent_executable(&env, agent, chosen(name).as_deref()),
                Some(chosen_bin.join(name))
            );
            // A choice that is not there, not a file or not runnable gives none: no fall back.
            let missing = chosen_bin.join("gone").to_string_lossy().into_owned();
            assert_eq!(find_agent_executable(&env, agent, Some(&missing)), None);
            let folder = chosen_bin.to_string_lossy().into_owned();
            assert_eq!(find_agent_executable(&env, agent, Some(&folder)), None);
            assert_eq!(find_agent_executable(&env, agent, Some(name)), None);
        }

        let plain = chosen_bin.join("plain");
        std::fs::write(&plain, "not a program").unwrap();
        std::fs::set_permissions(&plain, std::fs::Permissions::from_mode(0o644)).unwrap();
        let plain = plain.to_string_lossy().into_owned();
        assert_eq!(
            find_agent_executable(&env, Agent::Codex, Some(&plain)),
            None
        );

        // installed(): the chosen ones register, a missing choice leaves its agent out.
        let found = installed(
            &env,
            InstalledOptions {
                codex_executable: chosen("codex"),
                antigravity_executable: Some(
                    chosen_bin
                        .join("missing-agy")
                        .to_string_lossy()
                        .into_owned(),
                ),
                ..InstalledOptions::default()
            },
        );
        assert!(found.contains_key(&Agent::Codex));
        assert!(!found.contains_key(&Agent::Antigravity));
        assert!(!found.contains_key(&Agent::Claude));
        let options = InstalledOptions {
            antigravity_executable: chosen("agy"),
            ..InstalledOptions::default()
        };
        assert_eq!(options.chosen(Agent::Antigravity), chosen("agy").as_deref());
        assert_eq!(options.chosen(Agent::Codex), None);
        assert!(installed_agent(&env, Agent::Antigravity, &options).is_some());

        // The child environment starts with the chosen file's folder.
        let exe = find_agent_executable(&env, Agent::Codex, chosen("codex").as_deref()).unwrap();
        let child = provider_env(&env, &exe);
        let first = std::env::split_paths(child.get("PATH").unwrap()).next();
        assert_eq!(first, Some(chosen_bin.clone()));
    }
}
