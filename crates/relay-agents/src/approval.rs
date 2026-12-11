//! A permission question from a running turn, and its answer, as two files in the turn's folder:
//! both `relay remote` and the sessions engine show the question to the owner and write the
//! answer; whoever asked waits here for it.

use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::json;

pub use crate::engine::MAX_APPROVAL_SHOWN;
use crate::model::FileDiff;

/// How long a question waits for the owner before the answer is no.
pub const ANSWER_TIMEOUT: Duration = Duration::from_secs(600);
/// The longest action a question of the old `relay remote` page ([`ask`]) can show. A longer one
/// is refused unasked: the owner must never allow something whose end they could not read. The
/// sessions engine uses [`MAX_APPROVAL_SHOWN`] instead.
pub const MAX_DETAIL: usize = 8000;

/// Answer written by the sessions engine for a host-mode permission question.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    Allow,
    Deny,
    Unshown,
}

fn is_hidden(c: char) -> bool {
    (c.is_control() && c != '\n')
        || matches!(
            c,
            '\u{200B}'..='\u{200F}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2066}'..='\u{2069}'
                | '\u{061C}'
                | '\u{FEFF}'
        )
}

/// How a tab inside an action is shown, so two actions that differ only in tabs never look the
/// same. Tabs at either end are trimmed like other surrounding whitespace.
const TAB_MARK: char = '⇥';

/// Whether `c` (not a tab) is written out as its code point: a hidden character, and
/// [`TAB_MARK`] itself, so that a mark always stands for a tab.
fn written_out(c: char) -> bool {
    c != '\t' && (c == TAB_MARK || is_hidden(c))
}

/// How a character is written out: `\u{` and its code point in hexadecimal and `}`.
fn escape(c: char) -> String {
    format!("\\u{{{:04X}}}", c as u32)
}

/// For a run of backslashes at the start of `rest`: its length in bytes, and whether each of
/// them is written twice. They are when what follows them would read as an escape: `u{`, or a
/// character that is written out as one.
fn backslash_run(rest: &str) -> (usize, bool) {
    let after = rest.trim_start_matches('\\');
    let doubled = after.starts_with("u{") || after.starts_with(written_out);
    (rest.len() - after.len(), doubled)
}

/// Writes `text` out as the owner must see it, whole (see [`visible`]).
fn write_visible(text: &str, out: &mut String) {
    // The bytes left of the current run of backslashes, and whether they are written twice.
    let mut run = (0usize, false);
    for (at, c) in text.char_indices() {
        match c {
            '\\' => {
                if run.0 == 0 {
                    run = backslash_run(&text[at..]);
                }
                run.0 -= 1;
                out.push('\\');
                if run.1 {
                    out.push('\\');
                }
            }
            '\t' => out.push(TAB_MARK),
            c if written_out(c) => out.push_str(&escape(c)),
            c => out.push(c),
        }
    }
}

/// The text as the owner must see it: every character that could hide or reorder what
/// follows (control characters, direction marks) is written out as its code point (`\u{7}` as
/// `\u{0007}`), and a tab as [`TAB_MARK`]. The written-out form reads back to one text only: the
/// mark itself, typed in the text, is written out like a hidden character, and a run of
/// backslashes that would read as the start of an escape (before `u{`, or before a character
/// written out) is written with each backslash twice. So `n` backslashes and then `u{` stand for
/// `n / 2` backslashes and, when `n` is odd, an escape; any other backslash for itself.
pub fn visible(text: &str) -> String {
    let edge = |c: char| c == '\t' || (c.is_whitespace() && !is_hidden(c));
    let text = text.trim_matches(edge);
    let mut out = String::with_capacity(text.len());
    write_visible(text, &mut out);
    out
}

/// Like [`visible`], but keeps the whitespace at either end: for a diff's path and patch, whose
/// every byte counts (a patch's last line may be an added line of spaces, a file name may start
/// with one).
pub fn visible_whole(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    write_visible(text, &mut out);
    out
}

/// The diffs as the owner must see them: each path and patch through [`visible_whole`].
pub fn visible_diffs(diffs: Vec<FileDiff>) -> Vec<FileDiff> {
    diffs
        .into_iter()
        .map(|diff| FileDiff {
            path: visible_whole(&diff.path),
            patch: visible_whole(&diff.patch),
            ..diff
        })
        .collect()
}

/// Why an approval cannot be shown whole.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unshowable {
    /// It has nothing to show.
    Nothing,
    /// It is longer than [`MAX_APPROVAL_SHOWN`].
    TooLarge,
}

/// Why an approval whose `detail` and `diffs` are already visible ([`visible`],
/// [`visible_diffs`]) cannot be shown whole, or `None` when it can: something to show, and no more
/// than [`MAX_APPROVAL_SHOWN`] bytes of it.
pub fn unshowable(detail: &str, diffs: &[FileDiff]) -> Option<Unshowable> {
    let empty = detail.is_empty()
        && diffs
            .iter()
            .all(|diff| diff.path.is_empty() && diff.patch.is_empty());
    let size = diffs.iter().fold(detail.len(), |size, diff| {
        size.saturating_add(diff.path.len())
            .saturating_add(diff.patch.len())
    });
    if empty {
        Some(Unshowable::Nothing)
    } else if size > MAX_APPROVAL_SHOWN {
        Some(Unshowable::TooLarge)
    } else {
        None
    }
}

/// Whether an approval whose `detail` and `diffs` are already visible can be shown whole
/// ([`unshowable`] has nothing against it).
pub fn shown_whole(detail: &str, diffs: &[FileDiff]) -> bool {
    unshowable(detail, diffs).is_none()
}

/// Like [`visible`], but stops once `max_chars` visible characters have been accumulated so a huge
/// input is never copied whole. When the trimmed visible text is longer than `max_chars`, the
/// returned string has exactly `max_chars` characters and never ends in whitespace (so re-running
/// [`visible`] on it cannot trim it back under the limit).
fn visible_capped(text: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut out = String::new();
    let mut out_len = 0usize;
    let mut pending_ws = String::new();
    let mut pending_ws_stored = 0usize;
    let mut pending_ws_total = 0usize;
    // The bytes left of the current run of backslashes, and whether they are written twice.
    let mut run = (0usize, false);

    for (at, c) in text.char_indices() {
        match c {
            '\\' => {
                if flush_pending_ws(
                    &mut out,
                    &mut out_len,
                    &mut pending_ws,
                    &mut pending_ws_stored,
                    &mut pending_ws_total,
                    max_chars,
                ) {
                    return out;
                }
                if run.0 == 0 {
                    run = backslash_run(&text[at..]);
                }
                run.0 -= 1;
                for _ in 0..if run.1 { 2 } else { 1 } {
                    out.push('\\');
                    out_len += 1;
                    if out_len == max_chars {
                        return out;
                    }
                }
            }
            // Kept with the surrounding whitespace so a tab at either end is trimmed, but shown
            // as `TAB_MARK` once something follows it.
            '\t' => {
                if out_len > 0 {
                    pending_ws_total += 1;
                    if out_len + pending_ws_stored < max_chars {
                        pending_ws.push(TAB_MARK);
                        pending_ws_stored += 1;
                    }
                }
            }
            c if written_out(c) => {
                if flush_pending_ws(
                    &mut out,
                    &mut out_len,
                    &mut pending_ws,
                    &mut pending_ws_stored,
                    &mut pending_ws_total,
                    max_chars,
                ) {
                    return out;
                }
                for ec in escape(c).chars() {
                    out.push(ec);
                    out_len += 1;
                    if out_len == max_chars {
                        return out;
                    }
                }
            }
            c if c.is_whitespace() => {
                if out_len > 0 {
                    pending_ws_total += 1;
                    if out_len + pending_ws_stored < max_chars {
                        pending_ws.push(c);
                        pending_ws_stored += 1;
                    }
                }
            }
            c => {
                if flush_pending_ws(
                    &mut out,
                    &mut out_len,
                    &mut pending_ws,
                    &mut pending_ws_stored,
                    &mut pending_ws_total,
                    max_chars,
                ) {
                    return out;
                }
                out.push(c);
                out_len += 1;
                if out_len == max_chars {
                    return out;
                }
            }
        }
    }
    out
}

/// Flushes buffered interior whitespace before a non-whitespace character. Returns `true` if `out`
/// has already reached `max_chars` (capped with a trailing non-whitespace `'…'` so trimming cannot
/// shorten it back below `max_chars`).
fn flush_pending_ws(
    out: &mut String,
    out_len: &mut usize,
    pending_ws: &mut String,
    pending_ws_stored: &mut usize,
    pending_ws_total: &mut usize,
    max_chars: usize,
) -> bool {
    if *pending_ws_total == 0 {
        return false;
    }
    if *out_len + *pending_ws_total >= max_chars {
        let keep_ws = max_chars.saturating_sub(1).saturating_sub(*out_len);
        for wc in pending_ws.chars().take(keep_ws) {
            out.push(wc);
            *out_len += 1;
        }
        out.push('…');
        *out_len += 1;
        pending_ws.clear();
        *pending_ws_stored = 0;
        *pending_ws_total = 0;
        return true;
    }
    out.push_str(pending_ws);
    *out_len += *pending_ws_total;
    pending_ws.clear();
    *pending_ws_stored = 0;
    *pending_ws_total = 0;
    false
}

/// Whether `detail` (once hidden characters are made visible) can be shown whole to the owner.
pub fn showable(detail: &str) -> bool {
    let shown = visible_capped(detail, MAX_DETAIL + 1);
    !shown.is_empty() && shown.chars().count() <= MAX_DETAIL
}

/// Asks whether `tool` may do `detail`. `Some(true)` is yes, `Some(false)` no, and `None`
/// that nobody answered: the time ran out, the turn's folder is gone, `stopped` said so, or
/// the question could not be put honestly (nothing to show, or too long to show whole).
pub fn ask(
    dir: &Path,
    tool: &str,
    detail: &str,
    timeout: Duration,
    stopped: &dyn Fn() -> bool,
) -> Option<bool> {
    let detail = visible(detail);
    if !dir.is_dir() || detail.is_empty() || detail.chars().count() > MAX_DETAIL {
        return None;
    }
    let id = uuid::Uuid::new_v4().simple().to_string();
    let (request, decision) = (
        dir.join(format!("{id}.request.json")),
        dir.join(format!("{id}.decision")),
    );
    let question = json!({ "tool": visible(tool), "detail": detail });
    // Written whole or not at all: whoever polls the folder never reads half a question.
    let temp = dir.join(format!(".{id}.request.tmp"));
    let written =
        std::fs::write(&temp, question.to_string()).and_then(|()| std::fs::rename(&temp, &request));
    if written.is_err() {
        let _ = std::fs::remove_file(&temp);
        return None;
    }
    let deadline = Instant::now() + timeout;
    let answer = loop {
        if let Ok(text) = std::fs::read_to_string(&decision) {
            break Some(text.trim() == "allow");
        }
        // The turn ended or was stopped: its folder is gone.
        if Instant::now() >= deadline || !dir.is_dir() || stopped() {
            break None;
        }
        std::thread::sleep(Duration::from_millis(250));
    };
    let _ = std::fs::remove_file(&request);
    let _ = std::fs::remove_file(&decision);
    answer
}

/// `input` cut just past [`MAX_APPROVAL_SHOWN`] bytes, on a character boundary, so whoever reads
/// it can still tell that it was longer than an approval may show.
pub fn cut_input(input: &str) -> &str {
    if input.len() <= MAX_APPROVAL_SHOWN + 1 {
        return input;
    }
    let mut end = MAX_APPROVAL_SHOWN + 1;
    while !input.is_char_boundary(end) {
        end += 1;
    }
    &input[..end]
}

/// Host-mode counterpart to [`ask`] used when the sessions engine owns the turn.
///
/// Writes `<id>.request.json` with the tool's name and its raw input (`input`, JSON text) and
/// decides nothing about what to show: the engine turns the input into the approval's text and
/// diffs, and refuses unasked what it cannot show whole. An input longer than
/// [`MAX_APPROVAL_SHOWN`] bytes is written cut just past it ([`cut_input`]); it can never be shown.
pub fn ask_host(
    dir: &Path,
    tool: &str,
    input: &str,
    timeout: Duration,
    stopped: &dyn Fn() -> bool,
) -> Option<Answer> {
    if !dir.is_dir() {
        return None;
    }
    let id = uuid::Uuid::new_v4().simple().to_string();
    let (request, decision) = (
        dir.join(format!("{id}.request.json")),
        dir.join(format!("{id}.decision")),
    );
    // The tool's name as it is: whoever shows it writes hidden characters out, once.
    let question = json!({ "tool": tool, "input": cut_input(input) });
    let temp = dir.join(format!(".{id}.request.tmp"));
    let written =
        std::fs::write(&temp, question.to_string()).and_then(|()| std::fs::rename(&temp, &request));
    if written.is_err() {
        let _ = std::fs::remove_file(&temp);
        return None;
    }
    let deadline = Instant::now() + timeout;
    let answer = loop {
        if let Ok(text) = std::fs::read_to_string(&decision) {
            break Some(match text.trim() {
                "allow" => Answer::Allow,
                "unshown" => Answer::Unshown,
                _ => Answer::Deny,
            });
        }
        // The turn ended or was stopped: its folder is gone.
        let now = Instant::now();
        if now >= deadline || !dir.is_dir() || stopped() {
            break None;
        }
        let sleep_for = deadline
            .saturating_duration_since(now)
            .min(Duration::from_millis(250));
        std::thread::sleep(sleep_for);
    };
    let _ = std::fs::remove_file(&request);
    let _ = std::fs::remove_file(&decision);
    answer
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reads a text written out by [`visible_whole`] back, by the rule [`visible`] gives.
    fn read_back(shown: &str) -> String {
        let mut out = String::new();
        let mut rest = shown;
        while let Some(c) = rest.chars().next() {
            if c == TAB_MARK {
                out.push('\t');
                rest = &rest[c.len_utf8()..];
                continue;
            }
            if c != '\\' {
                out.push(c);
                rest = &rest[c.len_utf8()..];
                continue;
            }
            let after = rest.trim_start_matches('\\');
            let run = rest.len() - after.len();
            if let Some(hex) = after.strip_prefix("u{") {
                out.extend(std::iter::repeat_n('\\', run / 2));
                if run % 2 == 1 {
                    let (code, tail) = hex.split_once('}').expect("a whole escape");
                    out.push(char::from_u32(u32::from_str_radix(code, 16).unwrap()).unwrap());
                    rest = tail;
                } else {
                    rest = after;
                }
            } else {
                out.extend(std::iter::repeat_n('\\', run));
                rest = after;
            }
        }
        out
    }

    #[test]
    fn a_written_out_text_reads_back_to_itself_and_to_nothing_else() {
        // A hidden character, and the very text it is written out as, look different.
        assert_eq!(visible("a\u{9}b"), "a⇥b");
        assert_eq!(visible("echo \u{7}"), "echo \\u{0007}");
        assert_eq!(visible("echo \\u{0007}"), "echo \\\\u{0007}");
        assert_ne!(visible("echo \u{7}"), visible("echo \\u{0007}"));
        assert_eq!(visible("say \\u{9}"), "say \\\\u{9}");
        assert_eq!(visible("say \\\\u{9}"), "say \\\\\\\\u{9}");
        // A backslash right before a hidden character is doubled; one before anything else not.
        assert_eq!(visible("a\\\u{7}"), "a\\\\\\u{0007}");
        assert_eq!(visible(r"C:\Users\me\notes.txt"), r"C:\Users\me\notes.txt");
        assert_eq!(visible(r"echo \n \\ \u"), r"echo \n \\ \u");
        // A typed tab mark is not a tab.
        assert_eq!(visible("a⇥b"), "a\\u{21E5}b");
        assert_ne!(visible("a⇥b"), visible("a\tb"));

        for sample in [
            "plain",
            "a\tb",
            "a⇥b",
            "\u{7}",
            "\\u{0007}",
            "\\\u{7}",
            "\\\\u{9}",
            "\\\\\\u{202E}x",
            "x\\",
            "\\u{",
            "\\u{zz}",
            "rm -rf \u{202E}fdp.exe \\u{202E}",
            " lead and trail\t ",
            "\\⇥\\\t\\",
        ] {
            assert_eq!(read_back(&visible_whole(sample)), sample, "{sample:?}");
            assert_eq!(
                visible_capped(sample, MAX_DETAIL + 1),
                visible(sample),
                "{sample:?}"
            );
        }
        // Two different texts are never written out the same.
        let texts = [
            "\u{7}",
            "\\u{0007}",
            "\\\u{7}",
            "\\\\u{0007}",
            "⇥",
            "\t",
            "\\⇥",
        ];
        for (i, a) in texts.iter().enumerate() {
            for b in &texts[i + 1..] {
                assert_ne!(visible_whole(a), visible_whole(b), "{a:?} {b:?}");
            }
        }
    }

    #[test]
    fn a_tab_inside_an_action_is_shown_and_never_looks_like_a_space() {
        assert_eq!(visible("rm\t-rf\tbuild"), "rm⇥-rf⇥build");
        assert_ne!(visible("echo a\tb"), visible("echo a b"));
        // Tabs at either end are trimmed with the other surrounding whitespace.
        assert_eq!(visible("\t echo ok \t\n"), "echo ok");
        assert_eq!(visible(" \t \n"), "");
        for sample in ["rm\t-rf\tbuild", "\t echo ok \t\n", "a \t b", "\t\t"] {
            assert_eq!(visible_capped(sample, MAX_DETAIL + 1), visible(sample));
        }
    }

    #[test]
    fn showable_and_visible_capped_match_visible_and_handle_whitespace_boundary() {
        assert!(!showable(""));
        assert!(!showable("   \t\n  "));
        assert!(showable("echo ok"));
        assert!(showable(&"a".repeat(MAX_DETAIL)));
        assert!(showable(&format!("{}   \t\n", "a".repeat(MAX_DETAIL))));
        assert!(!showable(&"a".repeat(MAX_DETAIL + 1)));

        // Action whose character at MAX_DETAIL + 1 is whitespace followed by more text must stay
        // unshowable after capping and re-running visible().
        let boundary = format!("{} rm -rf /", "a".repeat(MAX_DETAIL));
        assert!(!showable(&boundary));
        let capped = visible_capped(&boundary, MAX_DETAIL + 1);
        assert_eq!(capped.chars().count(), MAX_DETAIL + 1);
        assert!(!showable(&capped));
        assert_eq!(visible(&capped).chars().count(), MAX_DETAIL + 1);

        // Multi-space gap crossing MAX_DETAIL also stays unshowable.
        let gap = format!("{}{}rm -rf /", "a".repeat(MAX_DETAIL - 5), " ".repeat(10));
        let capped_gap = visible_capped(&gap, MAX_DETAIL + 1);
        assert_eq!(capped_gap.chars().count(), MAX_DETAIL + 1);
        assert!(!showable(&capped_gap));

        // Escaped control chars count toward MAX_DETAIL.
        let ctrl_edge = format!("{}\u{0007}", "a".repeat(MAX_DETAIL - 1));
        assert!(!showable(&ctrl_edge));
        let capped_ctrl = visible_capped(&ctrl_edge, MAX_DETAIL + 1);
        assert_eq!(capped_ctrl.chars().count(), MAX_DETAIL + 1);
        assert!(!showable(&capped_ctrl));

        // Normal strings match `visible` identically.
        for sample in [
            "",
            "  \t\n ",
            "\rhello\r",
            "ls\u{202E}gnp.exe\u{0007}\n\tok",
            &"x".repeat(MAX_DETAIL),
        ] {
            assert_eq!(visible_capped(sample, MAX_DETAIL + 1), visible(sample));
        }
    }
}
