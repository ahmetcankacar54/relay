//! Agent provider implementations and shared provider discovery / child environment helpers.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::delegate::{Agent, child_env, fallback_dirs, find_executable};
use crate::env::{Env, env_get};
use crate::provider::Provider;

pub mod antigravity;
pub mod codex;
pub mod fake;
pub mod rpc;

/// Builds the environment for a provider's child CLI process: drops keys meant for other agents
/// (as [`child_env`] does) and prepends the executable's own folder and the usual CLI folders to
/// `PATH` before the inherited `PATH` (without duplicating any folder). Never starts a login shell.
pub fn provider_env(env: &Env, exe: &Path) -> Env {
    let mut out = child_env(env);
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
    for dir in fallback_dirs(env) {
        if dir.is_absolute() {
            push(dir);
        }
    }
    if let Some(inherited) = env_get(env, "PATH") {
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

    out
}

/// Returns a provider for every agent whose CLI is found on this computer.
/// Finding a CLI only checks the filesystem and starts no child processes.
pub fn installed(env: &Env) -> HashMap<Agent, Arc<dyn Provider>> {
    let mut providers: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
    if let Some(exe) = find_executable(env, Agent::Codex.binary()) {
        let child = provider_env(env, &exe);
        providers.insert(
            Agent::Codex,
            Arc::new(codex::CodexProvider::new(exe, child)),
        );
    }
    if let Some(exe) = find_executable(env, Agent::Antigravity.binary()) {
        let child = provider_env(env, &exe);
        providers.insert(
            Agent::Antigravity,
            Arc::new(antigravity::AntigravityProvider::new(exe, child)),
        );
    }
    providers
}

#[cfg(test)]
mod tests {
    use super::*;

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
            ("KEEP_ME".to_owned(), "yes".to_owned()),
        ]);
        let exe = PathBuf::from("/custom/bin/codex");
        let built = provider_env(&env, &exe);

        assert!(!built.contains_key("ANTHROPIC_API_KEY"));
        assert!(!built.contains_key("OPENAI_API_KEY"));
        assert!(!built.contains_key("GEMINI_API_KEY"));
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
}
