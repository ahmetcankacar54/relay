use std::collections::BTreeMap;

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
