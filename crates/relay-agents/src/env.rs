use std::collections::BTreeMap;

use relay_core::environment::profile_environment;

/// The process environment as the CLI sees it (`NodeJS.ProcessEnv`).
pub type Env = BTreeMap<String, String>;

/// `env[name]`; Windows names compare without case, as `process.env` there.
pub fn env_get<'a>(env: &'a Env, name: &str) -> Option<&'a str> {
    if cfg!(windows) {
        env.iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    } else {
        env.get(name).map(String::as_str)
    }
}

/// The environment for the official Claude Code CLI: the account's isolated profile, without
/// inherited credentials or routing (`profile_environment`), and with the caller's own `TERM`
/// and `COLORTERM` preserved when set (`profile_environment` sets those for the app's xterm.js
/// terminals).
pub fn cli_environment(profile: &str, env: &Env) -> Env {
    let source = env.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    let mut result: Env = profile_environment(profile, &source).into_iter().collect();
    result.remove("TERM");
    result.remove("COLORTERM");
    for name in ["TERM", "COLORTERM"] {
        if let Some(value) = env_get(env, name).filter(|v| !v.is_empty()) {
            result.insert(name.to_owned(), value.to_owned());
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_environment_sets_profile_strips_inherited_keys_and_preserves_caller_term() {
        let base = Env::from([
            ("HOME".to_owned(), "/Users/tester".to_owned()),
            ("PATH".to_owned(), "/usr/bin:/bin".to_owned()),
            ("ANTHROPIC_API_KEY".to_owned(), "secret".to_owned()),
            ("CLAUDECODE".to_owned(), "1".to_owned()),
            ("RELAY_TEST".to_owned(), "drop".to_owned()),
            (
                "CLAUDE_CODE_GIT_BASH_PATH".to_owned(),
                "C:\\bash.exe".to_owned(),
            ),
            ("TERM".to_owned(), "screen-256color".to_owned()),
            ("COLORTERM".to_owned(), String::new()),
            ("KEEP".to_owned(), "ok".to_owned()),
        ]);

        let built = cli_environment("/profiles/acct-1", &base);
        assert_eq!(
            built.get("CLAUDE_CONFIG_DIR").map(String::as_str),
            Some("/profiles/acct-1")
        );
        assert!(!built.contains_key("ANTHROPIC_API_KEY"));
        assert!(!built.contains_key("CLAUDECODE"));
        assert!(!built.contains_key("RELAY_TEST"));
        assert_eq!(
            built.get("CLAUDE_CODE_GIT_BASH_PATH").map(String::as_str),
            Some("C:\\bash.exe")
        );
        assert_eq!(
            built.get("TERM").map(String::as_str),
            Some("screen-256color")
        );
        assert!(!built.contains_key("COLORTERM"));
        assert_eq!(built.get("KEEP").map(String::as_str), Some("ok"));
    }
}
