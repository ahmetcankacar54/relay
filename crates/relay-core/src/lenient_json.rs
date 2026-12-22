//! JSON a JavaScript program wrote (Claude, Claude Code, Relay up to 0.28), read as `JSON.parse`
//! reads it. A JavaScript string cut at a length may end in half an emoji; `JSON.stringify`
//! writes that half as an unpaired escape (`"\ud83d"`), which serde_json refuses.

use serde::de::DeserializeOwned;
use serde_json::Result;

/// `serde_json::from_str`, with unpaired surrogate escapes read as U+FFFD.
pub fn from_str<T: DeserializeOwned>(text: &str) -> Result<T> {
    serde_json::from_str(text).or_else(|error| again(text.as_bytes(), error))
}

/// `serde_json::from_slice`, with unpaired surrogate escapes read as U+FFFD.
pub fn from_slice<T: DeserializeOwned>(data: &[u8]) -> Result<T> {
    serde_json::from_slice(data).or_else(|error| again(data, error))
}

/// The second reading; whatever else is wrong with the text, the first error is the answer.
fn again<T: DeserializeOwned>(data: &[u8], first: serde_json::Error) -> Result<T> {
    paired(data)
        .and_then(|mended| serde_json::from_slice(&mended).ok())
        .ok_or(first)
}

/// `data` with every unpaired surrogate escape replaced by `\uFFFD` and nothing else changed;
/// None when it has none.
fn paired(data: &[u8]) -> Option<Vec<u8>> {
    let mut mended: Option<Vec<u8>> = None;
    let mut at = 0;
    while let Some(found) = memchr::memchr(b'\\', &data[at..]) {
        let escape = at + found;
        at = match escaped_unit(data, escape) {
            Some(0xD800..=0xDBFF)
                if matches!(escaped_unit(data, escape + 6), Some(0xDC00..=0xDFFF)) =>
            {
                escape + 12
            }
            Some(0xD800..=0xDFFF) => {
                mended.get_or_insert_with(|| data.to_vec())[escape..escape + 6]
                    .copy_from_slice(b"\\uFFFD");
                escape + 6
            }
            // Any other escape, `\\` among them: what follows it is not part of an escape.
            _ => (escape + 2).min(data.len()),
        };
    }
    mended
}

/// The UTF-16 unit of the `\uXXXX` escape at `at`, if there is one.
fn escaped_unit(data: &[u8], at: usize) -> Option<u16> {
    let digits = data.get(at..at + 6)?.strip_prefix(b"\\u")?;
    digits.iter().try_fold(0, |unit, digit| {
        Some(unit << 4 | char::from(*digit).to_digit(16)? as u16)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn read(text: &str) -> Value {
        let value: Value = from_str(text).unwrap();
        assert_eq!(from_slice::<Value>(text.as_bytes()).unwrap(), value);
        value
    }

    #[test]
    fn half_an_emoji_is_read_as_the_replacement_character() {
        for (text, wanted) in [
            // Unpaired: the first half, the second half, in both cases of the digits.
            (r#""a\ud83d""#, "a\u{fffd}"),
            (r#""\uD83Db""#, "\u{fffd}b"),
            (r#""\ude00""#, "\u{fffd}"),
            (r#""\uDE00 \uDbFf""#, "\u{fffd} \u{fffd}"),
            // The two halves the wrong way round, and the same half twice.
            (r#""\ude00\ud83d""#, "\u{fffd}\u{fffd}"),
            (r#""\ud83d\ud83d""#, "\u{fffd}\u{fffd}"),
            // A half before a whole one, and before another escape.
            (r#""\ud83d\ud83d\ude00""#, "\u{fffd}😀"),
            (r#""\ud83d\u0041\n""#, "\u{fffd}A\n"),
        ] {
            assert!(serde_json::from_str::<Value>(text).is_err(), "{text}");
            assert_eq!(read(text), json!(wanted), "{text}");
        }
    }

    #[test]
    fn whole_emoji_and_escaped_backslashes_beside_it_stay_as_they_are() {
        assert_eq!(
            read(
                r#"{"\ud83d":"\ud83d\ude00 😀 \\ud83d \\\ud83d \\\\ude00 \"\\","n":[1.50,"\u00e9"]}"#
            ),
            json!({
                "\u{fffd}": "😀 😀 \\ud83d \\\u{fffd} \\\\ude00 \"\\",
                "n": [1.5, "é"],
            })
        );
        assert_eq!(paired(br#""\ud83d\ude00 \\ud83d \u00e9""#), None);
    }

    #[test]
    fn text_that_is_no_json_either_way_gives_the_first_error() {
        for text in [
            r#"{"a":"\ud83d","b":}"#,
            r#"{"b":,"a":"\ud83d"}"#,
            r#""\ud83d"#,
            r#""\ud83"#,
            r#""\ud83g""#,
            r#""\"#,
            r"\",
            "",
        ] {
            let first = serde_json::from_str::<Value>(text).unwrap_err().to_string();
            let error = from_str::<Value>(text).unwrap_err().to_string();
            assert_eq!(error, first, "{text}");
            let first = serde_json::from_slice::<Value>(text.as_bytes())
                .unwrap_err()
                .to_string();
            let error = from_slice::<Value>(text.as_bytes()).unwrap_err();
            assert_eq!(error.to_string(), first, "{text}");
        }
        // Bytes that are not UTF-8 are not this module's to mend.
        assert!(from_slice::<Value>(b"\"\\ud83d\xff\"").is_err());
    }
}
