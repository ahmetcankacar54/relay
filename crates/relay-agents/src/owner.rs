//! The owner's own git settings that Relay's git takes over.
//!
//! Every git call of Relay's runs without the system and the global configuration
//! ([`crate::changes::git_env`]), so that no program named there ever runs. The settings that say
//! how the owner's git reads and writes the files of a work tree ([`FILES`]) are read first, by a
//! `git config` call that runs nothing, and passed on, on the command line, to the calls that look
//! at files. Without them Relay would call files changed that the owner's git does not: Git for
//! Windows is installed with `core.autocrlf=true`, so a text file has CRLF line endings on disk
//! there and LF ones in the repository.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::env::{Env, env_get};

/// The settings for the files of a work tree: their line endings, paths longer than Windows takes
/// by itself, and what the owner ignores and says about files. None of them runs a program: an
/// attributes file only names filters and diff commands, and none is set for the call.
pub(crate) const FILES: [&str; 6] = [
    "core.autocrlf",
    "core.eol",
    "core.safecrlf",
    "core.longpaths",
    "core.excludesfile",
    "core.attributesfile",
];
/// [`FILES`], for `git config --get-regexp`.
pub(crate) const FILES_PATTERN: &str =
    r"^core\.(autocrlf|eol|safecrlf|longpaths|excludesfile|attributesfile)$";
/// [`FILES`] by kind: those that name no file, and each that does.
pub(crate) const NO_FILE_PATTERN: &str = r"^core\.(autocrlf|eol|safecrlf|longpaths)$";
pub(crate) const FILE_PATTERNS: [&str; 2] = [r"^core\.excludesfile$", r"^core\.attributesfile$"];

/// Settings by their names (section and key in lower case): each key's last value, the one that
/// counts, and `None` for a key set without one.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Settings(pub(crate) BTreeMap<String, Option<String>>);

impl Settings {
    /// From `git config -z --get-regexp`: `key\nvalue\0`, or `key\0` for a key with no value.
    pub(crate) fn parse(bytes: &[u8]) -> Settings {
        let mut out = BTreeMap::new();
        let mut entries: Vec<&[u8]> = bytes.split(|b| *b == 0).collect();
        entries.pop();
        for entry in entries {
            let entry = String::from_utf8_lossy(entry);
            match entry.split_once('\n') {
                Some((key, value)) => out.insert(key.to_owned(), Some(value.to_owned())),
                None => out.insert(entry.into_owned(), None),
            };
        }
        Settings(out)
    }

    pub(crate) fn get(&self, key: &str) -> Option<Option<&str>> {
        self.0.get(key).map(Option::as_deref)
    }

    /// A key set to text that is not empty.
    pub(crate) fn text(&self, key: &str) -> Option<&str> {
        self.get(key).flatten().filter(|value| !value.is_empty())
    }

    /// Those of `keys` that are set, to be passed on.
    pub(crate) fn of<'a>(&'a self, keys: &[&'a str]) -> Vec<(&'a str, Option<&'a str>)> {
        keys.iter()
            .filter_map(|key| Some((*key, self.get(key)?)))
            .collect()
    }

    /// With no attributes file named: git's own place for one ([`default_attributes`]), for a
    /// runner whose calls turn that off.
    pub(crate) fn name_default_attributes(&mut self, env: &Env) {
        const KEY: &str = "core.attributesfile";
        if self.get(KEY).is_none()
            && let Some(path) = default_attributes(env)
        {
            self.0.insert(KEY.to_owned(), Some(path));
        }
    }

    /// Leaves out what git ends with an error on: a value it cannot read as it reads that key.
    pub(crate) fn drop_unreadable(&mut self) {
        self.0.retain(|key, value| {
            let word = match key.as_str() {
                "core.autocrlf" => "input",
                "core.safecrlf" => "warn",
                "core.longpaths" => "",
                _ => return true,
            };
            let value = value.as_deref();
            git_bool(value).is_some() || value.is_some_and(|value| value.eq_ignore_ascii_case(word))
        });
    }
}

/// git's own place for the owner's attributes file when `core.attributesFile` is not set:
/// `$XDG_CONFIG_HOME/git/attributes`, or `$HOME/.config/git/attributes` without one; only when a
/// file is there.
fn default_attributes(env: &Env) -> Option<String> {
    let base = match env_get(env, "XDG_CONFIG_HOME").filter(|xdg| !xdg.is_empty()) {
        Some(xdg) => PathBuf::from(xdg),
        None => Path::new(env_get(env, "HOME").filter(|home| !home.is_empty())?).join(".config"),
    };
    let path = base.join("git").join("attributes");
    std::fs::metadata(&path)
        .ok()
        .filter(std::fs::Metadata::is_file)?;
    path.to_str().map(str::to_owned)
}

/// Reads git's boolean as git does: no value, `true`, `yes`, `on` or a number other than 0 is
/// true; an empty one, `false`, `no`, `off` or 0 is false. `None` for a value git ends with an
/// error on, and for a number spelled as nobody does (`0x1`).
pub(crate) fn git_bool(value: Option<&str>) -> Option<bool> {
    let Some(value) = value else {
        return Some(true);
    };
    match value.to_ascii_lowercase().as_str() {
        "true" | "yes" | "on" => Some(true),
        "" | "false" | "no" | "off" => Some(false),
        number => {
            let (digits, unit) = match number.as_bytes().last()? {
                b'k' => (&number[..number.len() - 1], 1 << 10),
                b'm' => (&number[..number.len() - 1], 1 << 20),
                b'g' => (&number[..number.len() - 1], 1 << 30),
                _ => (number, 1),
            };
            let number = digits.parse::<i64>().ok()?.checked_mul(unit)?;
            // What git has room for.
            i32::try_from(number).ok().map(|number| number != 0)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(bytes: &[u8]) -> Settings {
        Settings::parse(bytes)
    }

    #[test]
    fn booleans_are_read_as_git_reads_them() {
        for value in [
            None,
            Some("true"),
            Some("YES"),
            Some("on"),
            Some("1"),
            Some("2k"),
            Some("-1"),
        ] {
            assert_eq!(git_bool(value), Some(true), "{value:?}");
        }
        for value in [
            Some("false"),
            Some("No"),
            Some("off"),
            Some("0"),
            Some("00"),
            Some(""),
        ] {
            assert_eq!(git_bool(value), Some(false), "{value:?}");
        }
        for value in ["x", "input", "k", "-", "true ", "3g", "99999999999"].map(Some) {
            assert_eq!(git_bool(value), None, "{value:?}");
        }
    }

    #[test]
    fn the_last_value_of_a_key_counts_and_one_without_a_value_is_passed_on_so() {
        let settings = settings(
            b"core.autocrlf\ntrue\0core.eol\nlf\0core.autocrlf\0core.excludesfile\n\0user.name\nx\0",
        );
        assert_eq!(
            settings.of(&FILES),
            [
                ("core.autocrlf", None),
                ("core.eol", Some("lf")),
                ("core.excludesfile", Some("")),
            ]
        );
        assert_eq!(settings.text("core.excludesfile"), None);
        assert_eq!(settings.of(&["core.longpaths"]), []);
    }

    #[test]
    fn what_git_would_end_with_an_error_on_is_left_out() {
        let mut bad = settings(
            b"core.autocrlf\nmaybe\0core.safecrlf\nx\0core.longpaths\nx\0core.eol\nx\0core.excludesfile\n/x\0",
        );
        bad.drop_unreadable();
        assert_eq!(
            bad.of(&FILES),
            [("core.eol", Some("x")), ("core.excludesfile", Some("/x"))]
        );
        let mut good = settings(b"core.autocrlf\nInput\0core.safecrlf\nwarn\0core.longpaths\0");
        let before = good.clone();
        good.drop_unreadable();
        assert_eq!(good, before);
    }
}
