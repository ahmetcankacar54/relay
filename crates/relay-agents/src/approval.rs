//! A permission question from a running turn, and its answer, as two files in the turn's folder:
//! both `relay remote` and the sessions engine show the question to the owner and write the
//! answer; whoever asked waits here for it.

use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::json;

/// How long a question waits for the owner before the answer is no.
pub const ANSWER_TIMEOUT: Duration = Duration::from_secs(600);
/// The longest action a question can show. A longer one is refused unasked: the owner must
/// never allow something whose end they could not read.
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

/// The text as the owner must see it: every character that could hide or reorder what
/// follows (control characters, direction marks) is written out as its code point, and a tab
/// as [`TAB_MARK`].
pub fn visible(text: &str) -> String {
    let edge = |c: char| c == '\t' || (c.is_whitespace() && !is_hidden(c));
    let text = text.trim_matches(edge);
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\t' => out.push(TAB_MARK),
            c if is_hidden(c) => out.push_str(&format!("\\u{{{:04X}}}", c as u32)),
            c => out.push(c),
        }
    }
    out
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

    for c in text.chars() {
        match c {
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
            c if is_hidden(c) => {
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
                let escaped = format!("\\u{{{:04X}}}", c as u32);
                for ec in escaped.chars() {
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
    std::fs::write(&request, question.to_string()).ok()?;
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

/// Host-mode counterpart to [`ask`] used when the sessions engine owns the turn.
///
/// Always writes `<id>.request.json`—even when `detail` is empty or longer than [`MAX_DETAIL`]—so
/// the engine can refuse unshowable actions itself and show the owner why. Actions longer than
/// [`MAX_DETAIL`] are cut to `MAX_DETAIL + 1` visible characters before being written.
pub fn ask_host(
    dir: &Path,
    tool: &str,
    detail: &str,
    timeout: Duration,
    stopped: &dyn Fn() -> bool,
) -> Option<Answer> {
    if !dir.is_dir() {
        return None;
    }
    let detail = visible_capped(detail, MAX_DETAIL + 1);
    let id = uuid::Uuid::new_v4().simple().to_string();
    let (request, decision) = (
        dir.join(format!("{id}.request.json")),
        dir.join(format!("{id}.decision")),
    );
    let question = json!({ "tool": visible(tool), "detail": detail });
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
