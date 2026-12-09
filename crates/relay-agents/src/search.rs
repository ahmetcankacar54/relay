//! What `search` matches and how a match is shown: the query and the text are compared after
//! Unicode lower-casing (Rust's `to_lowercase`), as a plain substring, with no word boundaries and
//! no stemming. The store keeps the lower-cased text of titles and messages and finds messages
//! through an FTS5 index with the `trigram` tokenizer, which matches exactly such substrings of
//! three characters or more.

use crate::model::ItemKind;

/// At most this many titles and this many messages are answered.
pub const SEARCH_LIMIT: usize = 50;
/// The longest query, in characters.
pub const MAX_QUERY_CHARS: usize = 200;
/// A shorter query searches titles only: the index matches three characters or more.
pub const MIN_MESSAGE_QUERY_CHARS: usize = 3;
/// A snippet holds at most this many characters.
pub const SNIPPET_CHARS: usize = 160;

/// A title or a message as the store keeps it for searching.
pub fn searchable(text: &str) -> String {
    text.to_lowercase()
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
    // Lower-casing may turn one character into several: each byte of the lowered text knows the
    // character it came from.
    let mut lowered = String::with_capacity(chars.len());
    let mut origin: Vec<usize> = Vec::with_capacity(chars.len());
    for (index, ch) in chars.iter().enumerate() {
        for lower in ch.to_lowercase() {
            lowered.push(lower);
            origin.extend(std::iter::repeat_n(index, lower.len_utf8()));
        }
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
    fn the_phrase_doubles_quotes_and_keeps_everything_else() {
        assert_eq!(fts_phrase("a\"b"), "\"a\"\"b\"");
        assert_eq!(fts_phrase("50% _x_ OR NEAR(*)"), "\"50% _x_ OR NEAR(*)\"");
    }
}
