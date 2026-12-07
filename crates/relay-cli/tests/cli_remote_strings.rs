//! The words of the page `relay remote` serves: every language has all of them, a regional tag
//! reads as its language, and the page and the catalogs name the same strings.

use std::collections::BTreeSet;

use relay_cli::remote_strings::strings;
use serde_json::{Map, Value};

const PAGE: &str = include_str!("../src/remote.html");
const LOCALES: [&str; 15] = [
    "en", "tr", "de", "fr", "es", "pt-BR", "it", "ja", "ko", "zh-Hans", "zh-Hant", "ru", "uk",
    "pl", "nl",
];

fn read(locale: &str) -> Map<String, Value> {
    serde_json::from_str(&strings(locale)).expect("the strings are a JSON object")
}

fn keys(strings: &Map<String, Value>) -> BTreeSet<String> {
    strings.keys().cloned().collect()
}

/// One string of `locale`.
fn word(locale: &str, key: &str) -> String {
    read(locale)[key].as_str().unwrap_or_default().to_string()
}

/// The `{placeholders}` of a message, sorted.
fn placeholders(message: &str) -> BTreeSet<String> {
    message
        .split('{')
        .skip(1)
        .filter_map(|rest| rest.split_once('}'))
        .map(|(name, _)| name.to_string())
        .collect()
}

/// Every `L.<key>` the page's script reads.
fn used_by_the_page() -> BTreeSet<String> {
    let bytes = PAGE.as_bytes();
    let word = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b == b'$';
    let mut used = BTreeSet::new();
    for (at, _) in PAGE.match_indices("L.") {
        if at > 0 && (word(bytes[at - 1]) || bytes[at - 1] == b'.') {
            continue;
        }
        let key: String = PAGE[at + 2..]
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        if !key.is_empty() {
            used.insert(key);
        }
    }
    used
}

#[test]
fn every_language_has_every_string() {
    let english = read("en");
    assert!(english.len() > 40, "the page's strings are in the catalog");
    for locale in LOCALES {
        let own = read(locale);
        assert_eq!(keys(&own), keys(&english), "{locale}");
        assert_eq!(own["lang"], locale, "{locale}");
        for (key, value) in &own {
            let text = value.as_str().unwrap_or_default();
            assert!(!text.trim().is_empty(), "{locale}: {key} is empty");
            assert_eq!(
                placeholders(text),
                placeholders(english[key].as_str().unwrap_or_default()),
                "{locale}: {key}"
            );
            // The page fills placeholders itself and does not read ICU quoting.
            assert!(!text.contains('\''), "{locale}: {key} has an ICU quote");
        }
    }
}

#[test]
fn a_regional_or_unknown_tag_falls_back() {
    for (tag, locale) in [
        ("tr-TR", "tr"),
        ("pt", "pt-BR"),
        ("pt-PT", "pt-BR"),
        ("zh-TW", "zh-Hant"),
        ("zh-HK", "zh-Hant"),
        ("zh", "zh-Hans"),
        ("zh-CN", "zh-Hans"),
        ("de-AT", "de"),
        ("en-US", "en"),
        ("xx", "en"),
        ("", "en"),
        ("../../etc/passwd", "en"),
    ] {
        assert_eq!(strings(tag), strings(locale), "{tag}");
        assert_eq!(read(tag)["lang"], locale, "{tag}");
    }
}

#[test]
fn a_language_answers_in_its_own_words() {
    assert_eq!(word("en", "sessions"), "Sessions");
    assert_eq!(word("tr", "sessions"), "Oturumlar");
    assert_eq!(word("ja", "sessions"), "セッション");
    assert_eq!(word("en", "percent"), "{n}%");
    assert_eq!(word("tr", "percent"), "%{n}");
}

#[test]
fn the_page_and_the_strings_name_the_same_keys() {
    let used = used_by_the_page();
    let known = keys(&read("en"));
    let missing: Vec<&String> = used.difference(&known).collect();
    let unused: Vec<&String> = known.difference(&used).collect();
    assert!(
        missing.is_empty(),
        "the page reads strings that do not exist: {missing:?}"
    );
    assert!(
        unused.is_empty(),
        "strings the page never reads: {unused:?}"
    );
}

#[test]
fn the_page_keeps_no_words_of_its_own() {
    for gone in [
        "const TR",
        "const EN",
        "TURKISH",
        "Oturumlar",
        "\"Sessions\"",
    ] {
        assert!(!PAGE.contains(gone), "{gone} is still in the page");
    }
    assert!(PAGE.contains("\"/strings/\""));
}
