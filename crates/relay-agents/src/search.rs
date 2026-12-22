//! What `search` matches and how a match is shown: the query and the text are compared once
//! folded ([`searchable`]: Unicode lower case, without the combining dot above, the dotless i as
//! `i`), as a plain substring, with no word boundaries and no stemming. The store keeps the folded
//! text of titles and messages and finds messages through an FTS5 index with the `trigram`
//! tokenizer, which matches exactly such substrings of three characters or more; the SQL compares
//! only text folded here, never folds itself.

use crate::model::ItemKind;

/// At most this many titles and this many messages are answered.
pub const SEARCH_LIMIT: usize = 50;
/// The longest query, in characters.
pub const MAX_QUERY_CHARS: usize = 200;
/// A shorter query searches titles only: the index matches three characters or more.
pub const MIN_MESSAGE_QUERY_CHARS: usize = 3;
/// A snippet holds at most this many characters.
pub const SNIPPET_CHARS: usize = 160;

/// A title, a message or a query folded for matching, by the one rule every match of the engine
/// follows (the store keeps titles and messages so, and the page folds its text the same way):
/// Unicode lower case without a locale (Rust's `to_lowercase`), then without U+0307 (combining
/// dot above), then with U+0131 (dotless i) as `i`. So "Image", "IMAGE", "ımage" and "İmage" all
/// fold to "image", and "IŞIK" and "ışık" to "işik".
pub fn searchable(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .filter_map(fold_lowered)
        .collect()
}

/// The last two steps of the rule, for one lower-cased character.
fn fold_lowered(lower: char) -> Option<char> {
    match lower {
        '\u{307}' => None,
        '\u{131}' => Some('i'),
        other => Some(other),
    }
}

/// `chars` folded as [`searchable`] folds them, each folded character with the index of the
/// character it came from. The text is lower-cased whole, as there (a final sigma depends on
/// what is around it); every character but a capital sigma lower-cases to what it does alone,
/// and a capital sigma to one character either way.
fn fold_indexed(chars: &[char]) -> Vec<(usize, char)> {
    let whole = chars.iter().collect::<String>().to_lowercase();
    let mut lowered = whole.chars();
    let mut folded = Vec::with_capacity(chars.len());
    for (index, ch) in chars.iter().enumerate() {
        for _ in 0..ch.to_lowercase().len() {
            if let Some(lower) = lowered.next().and_then(fold_lowered) {
                folded.push((index, lower));
            }
        }
    }
    folded
}

/// The text of an item that `search` looks in: user and assistant messages only.
pub fn item_text(kind: &ItemKind) -> Option<&str> {
    match kind {
        ItemKind::UserMessage { text, .. } | ItemKind::AssistantMessage { text, .. } => {
            Some(text.as_str())
        }
        _ => None,
    }
}

/// The FTS5 query for the lower-cased `needle`: one quoted string, so nothing in it is query
/// syntax (a quote inside is doubled, as FTS5 reads it).
pub fn fts_phrase(needle: &str) -> String {
    format!("\"{}\"", needle.replace('"', "\"\""))
}

/// Up to [`SNIPPET_CHARS`] characters of `text` around the first place the lower-cased `needle`
/// is, on one line: every run of whitespace becomes one space. Counted in characters, so a
/// character is never cut in half. Without a match, the start of the text.
pub fn snippet(text: &str, needle: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let (at, len) = find_lowered(&chars, needle).unwrap_or((0, 0));
    let room = SNIPPET_CHARS.saturating_sub(len);
    let mut start = at.saturating_sub(room / 2);
    let end = chars.len().min(start + SNIPPET_CHARS);
    start = end.saturating_sub(SNIPPET_CHARS).min(start);
    one_line(&chars[start..end])
}

/// Where the lower-cased `needle` first is in `chars` once they are lower-cased: the index of the
/// first character it covers and how many characters it covers.
fn find_lowered(chars: &[char], needle: &str) -> Option<(usize, usize)> {
    if needle.is_empty() {
        return None;
    }
    // Folding may turn one character into several, or into none: each byte of the folded text
    // knows the character it came from.
    let mut lowered = String::with_capacity(chars.len());
    let mut origin: Vec<usize> = Vec::with_capacity(chars.len());
    for (index, lower) in fold_indexed(chars) {
        lowered.push(lower);
        origin.extend(std::iter::repeat_n(index, lower.len_utf8()));
    }
    let byte = lowered.find(needle)?;
    let first = origin[byte];
    let last = origin[byte + needle.len() - 1];
    Some((first, last + 1 - first))
}

/// `chars` with every run of whitespace as one space, trimmed.
fn one_line(chars: &[char]) -> String {
    let mut out = String::with_capacity(chars.len());
    let mut space = false;
    for &ch in chars {
        if ch.is_whitespace() || ch.is_control() {
            space = !out.is_empty();
        } else {
            if space {
                out.push(' ');
                space = false;
            }
            out.push(ch);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snippet_centres_the_first_match_on_one_line() {
        let text = format!(
            "{}\nThe NEEDLE\tis here.\n{}",
            "a ".repeat(200),
            "b ".repeat(200)
        );
        let cut = snippet(&text, "needle");
        assert!(cut.chars().count() <= SNIPPET_CHARS);
        assert!(cut.contains("The NEEDLE is here."), "{cut}");
        assert!(!cut.contains('\n') && !cut.contains('\t'));
        let at = cut.find("NEEDLE").unwrap();
        assert!(at > 40, "the match should sit near the middle: {cut}");
    }

    #[test]
    fn snippet_counts_characters_and_maps_lowered_text_back() {
        // A dotted capital I (U+0130) lowers to two characters: the match after it is still
        // found where it is.
        let dotted = '\u{130}';
        let text = format!(
            "{}{dotted} needle 🧵{}",
            "\u{e9}".repeat(300),
            "\u{fc}".repeat(300)
        );
        let cut = snippet(&text, "needle 🧵");
        assert_eq!(cut.chars().count(), SNIPPET_CHARS);
        assert!(cut.contains(&format!("{dotted} needle 🧵")), "{cut}");
        assert_eq!(snippet("short text", "absent"), "short text");
        assert_eq!(snippet("  a\n\n b  ", "a"), "a b");
    }

    #[test]
    fn every_way_to_write_a_word_with_i_folds_to_one() {
        for word in ["Image", "IMAGE", "ımage", "İmage", "image"] {
            assert_eq!(searchable(word), "image", "{word}");
        }
        assert_eq!(searchable("IŞIK"), "işik");
        assert_eq!(searchable("ışık"), "işik");
        // Lower case as Rust's `to_lowercase` (a final sigma included), with no locale.
        assert_eq!(searchable("ΟΔΟΣ ΟΔΟΣ"), "οδος οδος");
        assert_eq!(searchable("Straße"), "straße");
    }

    #[test]
    fn a_snippet_finds_its_match_by_the_same_rule() {
        let text = format!(
            "{} Bir IŞIK yandı: İmage {}",
            "a ".repeat(100),
            "b ".repeat(100)
        );
        for needle in ["işik", "image"] {
            let cut = snippet(&text, &searchable(needle));
            assert!(cut.contains("Bir IŞIK yandı: İmage"), "{needle}: {cut}");
        }
        // A final sigma is found where it is.
        let greek = format!("{}ΟΔΟΣ", "x".repeat(300));
        assert!(snippet(&greek, &searchable("οδος")).ends_with("ΟΔΟΣ"));
    }

    #[test]
    fn the_phrase_doubles_quotes_and_keeps_everything_else() {
        assert_eq!(fts_phrase("a\"b"), "\"a\"\"b\"");
        assert_eq!(fts_phrase("50% _x_ OR NEAR(*)"), "\"50% _x_ OR NEAR(*)\"");
    }
}
